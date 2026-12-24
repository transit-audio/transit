//! ADR 0064 slice HM3 through the engine (the plan compiler and a realtime mix engine) with the real
//! VST3 and CLAP adapters and their fixture generators in the MIDI effect slot: a hosted stage's
//! state and parameters survive a save and a reopen (8.1), its parameter lanes reach the plug-in at
//! their sample offsets (8.3), a lane naming a parameter the slot's plug-in lacks is inert and works
//! again when the plug-in returns (8.4), and a stage whose plug-in is not installed is silent, bypass
//! passes the track's notes, and an offline render reports the stage (7.3, 7.5).
//!
//! Each instance for the slot is made by the production factory path (`create_instance_for`:
//! collection enabled, the slot's stored state restored, then `prepare`); the instrument is a
//! recording fake. The fixtures' own records (their state, read through the instance's state reader)
//! show what reached them. Expected values are written from the record.
// Its own test binary: it registers plug-in fixtures in the process-wide host registry (`add_search_dir`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use transit_dsp::event::{Message, PluginEvent};
use transit_dsp::{Plugin, PluginStateReader};
use transit_mix::{
    Adoption, CompileMode, DeviceGeneration, EngineEpoch, EventLimits, INSTRUMENT_SLOT, InstanceSpec, MixEngine, NewInstance, PlanCompiler,
    PlanGeneration, PlanLimits, RangeRender, RenderTarget, SilentStage, SlotGen, StageSilence, midi_fx_of_slot,
};
use transit_model::{AutoParam, AutomationLane, ChannelFormat, Insert, MidiEffectSlot, Session, TrackId, TrackKind};
use transit_time::Range;

const SR: u32 = 48_000;
const MAX_BLOCK: usize = 512;
const END: u64 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Vst3,
    Clap,
}

const FORMATS: [Format; 2] = [Format::Vst3, Format::Clap];

fn tmp() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

/// Installs the "notes" fixture build of `format` once per binary (built `--locked`) and returns
/// the "Fixture Notes" class id.
fn generator(format: Format) -> String {
    static CACHE: OnceLock<Mutex<Vec<(Format, String)>>> = OnceLock::new();
    let mut c = CACHE.get_or_init(Mutex::default).lock().unwrap();
    if let Some((_, id)) = c.iter().find(|(f, _)| *f == format) {
        return id.clone();
    }
    let dir: PathBuf = tmp().join(format!("hm3-{format:?}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let args = ["--locked", "--features", "notes"];
    let found: Vec<(String, String)> = match format {
        Format::Vst3 => {
            transit_test_support::fixtures::install_vst3_named(tmp(), &args, "hm3-vst3-notes-target", &dir, "Fixture");
            // Registered first: an id the registry does not know would make `create` scan the machine.
            assert!(transit_vst3_host::add_search_dir(&dir) > 0);
            transit_vst3_host::scan_paths(&[dir]).into_iter().map(|d| (d.name, d.id)).collect()
        }
        Format::Clap => {
            transit_clap_host::set_scan_extra_dirs_only(true);
            transit_test_support::fixtures::install_clap_named(tmp(), &args, "hm3-clap-notes-target", &dir, "Notes");
            assert!(transit_clap_host::add_search_dir(&dir) > 0);
            transit_clap_host::scan_paths(&[dir]).into_iter().map(|d| (d.name, d.id)).collect()
        }
    };
    let id = found.into_iter().find(|(n, _)| n == "Fixture Notes").unwrap_or_else(|| panic!("{format:?} Fixture Notes")).1;
    c.push((format, id.clone()));
    id
}

/// The fixture generator's one parameter as the host's registry table names it: VST3 "Level",
/// CLAP "Probe" (0 to 1, default 0).
fn parameter(format: Format) -> String {
    let id = generator(format);
    let info = match format {
        Format::Vst3 => transit_vst3_host::plugin_info(&id),
        Format::Clap => transit_clap_host::plugin_info(&id),
    }
    .unwrap();
    let name = if format == Format::Vst3 { "Level" } else { "Probe" };
    let p = info.params.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{format:?}: {name} in {:?}", info.params));
    assert_eq!((p.min, p.max, p.default), (0.0, 1.0, 0.0), "{format:?}");
    p.id.to_string()
}

/// The tests of this binary run one at a time (the hosts' registries and instances are shared).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

type Heard = Arc<Mutex<Vec<(u64, PluginEvent)>>>;
type Readers = Arc<Mutex<Vec<Box<dyn PluginStateReader>>>>;

/// The instrument: writes down every event at its place on the timeline (the transport's position
/// at its block's start plus its offset), so a print after an offline render's stopped run-in and
/// playback from the start compare frame by frame.
struct Recorder {
    pos: i64,
    heard: Heard,
}

impl Plugin for Recorder {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn set_transport(&mut self, t: &transit_dsp::Transport) {
        self.pos = t.samples;
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.heard.lock().unwrap().push((u64::try_from(self.pos).unwrap() + u64::from(offset), *ev));
        true
    }
}

/// The plan's factory: a MIDI effect stage through the production path (collection on, the slot's
/// stored state restored, prepared), its state reader kept; the instrument a recorder.
fn factory(heard: &Heard, readers: &Readers) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> + use<> {
    let (heard, readers) = (Arc::clone(heard), Arc::clone(readers));
    move |spec: &InstanceSpec, _| {
        if midi_fx_of_slot(spec.slot).is_some() {
            let mut n = transit_mix::create_instance_for(spec, SR as f32, MAX_BLOCK, || {})?;
            assert!(!n.refused_state, "{}: the stored state was refused", spec.id);
            if let Some(r) = n.plugin.state_reader() {
                readers.lock().unwrap().push(r);
            }
            Some(n)
        } else if spec.slot == INSTRUMENT_SLOT {
            Some(NewInstance { plugin: Box::new(Recorder { pos: 0, heard: Arc::clone(&heard) }), refused_state: false })
        } else {
            None
        }
    }
}

fn notes(heard: &Heard) -> Vec<(u64, &'static str, u8, u8, u8, i32)> {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(f, e)| match e.message {
            Message::NoteOn { key, velocity, .. } => Some((*f, "on", e.channel, key, velocity, e.note_id)),
            Message::NoteOff { key, velocity, .. } => Some((*f, "off", e.channel, key, velocity, e.note_id)),
            _ => None,
        })
        .collect()
}

/// A realtime engine playing a session from frame 0.
struct Rig {
    mix: MixEngine,
    heard: Heard,
    readers: Readers,
    pos: i64,
    out: Vec<Vec<f32>>,
}

impl Rig {
    fn new(s: &Session) -> Rig {
        let target = RenderTarget { device: DeviceGeneration(6), sample_rate: SR, max_block: MAX_BLOCK as u32, out_channels: 0, in_channels: 0 };
        let mut mix = MixEngine::realtime_with_events(target, EngineEpoch::FIRST, EventLimits::default());
        let mut comp = PlanCompiler::new(target, PlanLimits::default());
        let (heard, readers): (Heard, Readers) = (Arc::default(), Arc::default());
        let mut make = factory(&heard, &readers);
        let next = PlanGeneration::EMPTY.checked_next().unwrap();
        let mut env = comp.compile_with_mode(Arc::new(s.clone()), comp.active(), next, CompileMode::Update, &mut make).unwrap();
        assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
        comp.reclaim(env);
        Rig { mix, heard, readers, pos: 0, out: vec![vec![0.0; MAX_BLOCK]; 2] }
    }

    /// Renders blocks of `size` (the last one shorter) until `end`.
    fn run_until(&mut self, end: u64, size: usize) {
        while (self.pos as u64) < end {
            let n = usize::try_from(end - self.pos as u64).unwrap().min(size);
            self.mix.render_active(self.pos, n, &mut self.out);
            self.pos += n as i64;
        }
    }

    /// The live state of the slot's instance, as a save reads it (the state reader).
    fn state(&self) -> Vec<u8> {
        self.readers.lock().unwrap()[0].save_state().unwrap()
    }
}

/// An offline render of `s` over `0..END` in blocks of 512 with the recorder: what it heard, and the
/// stages the render reports silent.
fn offline(s: &Session) -> (Vec<(u64, &'static str, u8, u8, u8, i32)>, Vec<SilentStage>, Readers) {
    let (heard, readers): (Heard, Readers) = (Arc::default(), Arc::default());
    let mut make = factory(&heard, &readers);
    let mut render = RangeRender::with_factory(s, Range::new(0, END as i64), 512, &mut make).unwrap();
    while render.next_block().is_some() {}
    (notes(&heard), render.silent_midi_effects(), readers)
}

fn keys() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    s.track_mut(t).unwrap().instrument = Some(Insert::new("macro_oscillator"));
    (s, t)
}

/// A fixture record as text: the CLAP state, or the VST3 component state of the container.
fn text(format: Format, blob: &[u8]) -> String {
    let bytes = match format {
        Format::Vst3 => transit_vst3_host::preset::split_state(blob).unwrap().0.to_vec(),
        Format::Clap => blob.to_vec(),
    };
    String::from_utf8(bytes).unwrap()
}

/// The script the generator keeps as its state: four notes on the timeline (written while the
/// transport plays), their velocities from its parameter.
fn kept_script(format: Format) -> &'static str {
    match format {
        Format::Vst3 => "KEEP;VELPARAM;TAT 100 on 0 0 60 11 0.2;TAT 400 on 0 1 64 12 0.2;TAT 900 off 0 0 60 11 0;TAT 1500 off 0 1 64 12 0",
        // The CLAP generator's readable output is port 1.
        Format::Clap => "KEEP;VELPARAM;TAT 100 on 1 0 60 11 0.2;TAT 400 on 1 1 64 12 0.2;TAT 900 off 1 0 60 11 0;TAT 1500 off 1 1 64 12 0",
    }
}

#[test]
fn a_hosted_stage_with_a_parameter_and_state_saves_reopens_and_gives_the_same_events() {
    let _s = serial();
    // Decision 3 after the ledger: host ids from 0; the note-ons' velocity is the stored parameter's
    // 0.75 as round(127 x 0.75) = 95 (with the parameter lost it would be 1, with the state lost
    // nothing would play).
    let want = vec![(100, "on", 0, 60, 95, 0), (400, "on", 1, 64, 95, 1), (900, "off", 0, 60, 0, 0), (1500, "off", 1, 64, 0, 1)];
    for format in FORMATS {
        let (mut s, t) = keys();
        let mut fx = MidiEffectSlot::new(generator(format));
        fx.params.insert(parameter(format), 0.75);
        fx.set_state_bytes(kept_script(format).as_bytes());
        s.track_mut(t).unwrap().midi_effects.push(fx);
        for size in [64usize, 512] {
            // Before the save: the session as it was opened.
            let mut before = Rig::new(&s);
            before.run_until(END, size);
            assert_eq!(notes(&before.heard), want, "{format:?} block {size}: before the save");
            // The save: the live state through the state reader onto the slot, as the state jobs
            // store it; then the file's text and a reopen of it.
            let live = before.state();
            assert_eq!(text(format, &live), kept_script(format), "{format:?}: the fixture's state is its kept script");
            let mut saved = s.clone();
            saved.track_mut(t).unwrap().midi_effects[0].set_state_bytes(&live);
            let file = saved.to_json().unwrap();
            let reopened = Session::from_json(&file).unwrap();
            let slot = &reopened.track(t).unwrap().midi_effects[0];
            assert_eq!(slot.state_bytes().as_deref(), Some(&live[..]), "{format:?}");
            assert_eq!(slot.params.get(&parameter(format)), Some(&0.75), "{format:?}");
            let mut after = Rig::new(&reopened);
            after.run_until(END, size);
            assert_eq!(notes(&after.heard), want, "{format:?} block {size}: reopened");
            // An offline render of the reopened session.
            let (heard, silent, _) = offline(&reopened);
            assert_eq!(heard, want, "{format:?}: offline render of the reopened session");
            assert!(silent.is_empty(), "{format:?}: {silent:?}");
        }
    }
}

/// The parameter's value as the fixture received it, change by change: (instance frame, value x
/// 1e6), consecutive equal values folded, from its record of `process` lines (frames per call) and
/// parameter lines (VST3 `point <id> <offset> <v>`, CLAP `in param <time> <id> <v>`).
fn received(format: Format, record: &str, param: &str) -> Vec<(u64, i64)> {
    let mut frame = 0u64;
    let mut call_start = 0u64;
    let mut out: Vec<(u64, i64)> = Vec::new();
    for line in record.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.first() == Some(&"process") {
            call_start = frame;
            frame += w.iter().find_map(|x| x.strip_prefix("n=")).unwrap().parse::<u64>().unwrap();
            continue;
        }
        let point = match (format, w.as_slice()) {
            (Format::Vst3, ["point", id, at, v]) if *id == param => Some((at.parse::<u64>().unwrap(), v.parse::<i64>().unwrap())),
            (Format::Clap, ["in", "param", at, id, v]) if *id == param => Some((at.parse::<u64>().unwrap(), v.parse::<i64>().unwrap())),
            _ => None,
        };
        if let Some((at, v)) = point
            && out.last().is_none_or(|l| l.1 != v)
        {
            out.push((call_start + at, v));
        }
    }
    out
}

fn lane(index: usize, param: &str, points: &[(i64, f32)]) -> AutomationLane {
    let mut l = AutomationLane::new(AutoParam::Plugin { slot: AutoParam::midi_effect_slot(index).unwrap(), param: param.into() });
    for &(at, v) in points {
        l.set_point(at, v);
    }
    l
}

#[test]
fn hosted_parameter_lanes_reach_the_plug_in_at_their_sample_offsets_at_every_block_size() {
    let _s = serial();
    // Steps of one frame: 0.25 until 700, 0.75 from 701, 0.5 from 1301 (and an unrelated lane of
    // an insert slot, which never reaches the stage).
    let points = [(0, 0.25), (700, 0.25), (701, 0.75), (1300, 0.75), (1301, 0.5)];
    let want = vec![(0, 250_000), (701, 750_000), (1301, 500_000)];
    for format in FORMATS {
        let param = parameter(format);
        let (mut s, t) = keys();
        let tr = s.track_mut(t).unwrap();
        tr.midi_effects.push(MidiEffectSlot::new(generator(format)));
        tr.automation.push(lane(0, &param, &points));
        tr.automation.push(AutomationLane::new(AutoParam::Plugin { slot: 0, param: param.clone() }));
        tr.automation.last_mut().unwrap().set_point(0, 1.0);
        for size in [1usize, 7, 64, 512] {
            let mut r = Rig::new(&s);
            r.run_until(END, size);
            let record = text(format, &r.state());
            assert_eq!(received(format, &record, &param), want, "{format:?} block {size}: {record}");
        }
    }
}

#[test]
fn a_lane_naming_a_parameter_the_slots_plug_in_lacks_is_inert_and_works_again_when_it_returns() {
    let _s = serial();
    let vst3 = parameter(Format::Vst3);
    assert_ne!(vst3, parameter(Format::Clap), "the two generators' parameters differ");
    let (mut s, t) = keys();
    let tr = s.track_mut(t).unwrap();
    tr.midi_effects.push(MidiEffectSlot::new(generator(Format::Vst3)));
    tr.automation.push(lane(0, &vst3, &[(0, 0.25), (500, 0.25), (501, 0.75)]));
    let mut r = Rig::new(&s);
    r.run_until(1024, 64);
    assert_eq!(received(Format::Vst3, &text(Format::Vst3, &r.state()), &vst3), vec![(0, 250_000), (501, 750_000)]);
    // Replaced by the CLAP generator: the lane stays and names a parameter it lacks; nothing
    // reaches the plug-in, and the stage plays its script.
    let mut replaced = s.clone();
    let script = "TAT 100 on 1 0 60 5 1.0;TAT 200 off 1 0 60 5 0";
    let mut clap = MidiEffectSlot::new(generator(Format::Clap));
    clap.set_state_bytes(script.as_bytes());
    let old = replaced.track_mut(t).unwrap().replace_midi_effect(0, clap).unwrap();
    assert_eq!(replaced.track(t).unwrap().automation.len(), 1, "the lane stays");
    let mut r = Rig::new(&replaced);
    r.run_until(1024, 64);
    let record = text(Format::Clap, &r.state());
    assert!(!record.lines().any(|l| l.starts_with("in param")), "the lane is inert: {record}");
    assert!(record.lines().any(|l| l.starts_with("process")), "the plug-in ran: {record}");
    assert_eq!(notes(&r.heard), vec![(100, "on", 0, 60, 127, 0), (200, "off", 0, 60, 0, 0)]);
    // Replaced back: the lane drives the plug-in again.
    let mut back = replaced.clone();
    back.track_mut(t).unwrap().replace_midi_effect(0, old);
    let mut r = Rig::new(&back);
    r.run_until(1024, 64);
    assert_eq!(received(Format::Vst3, &text(Format::Vst3, &r.state()), &vst3), vec![(0, 250_000), (501, 750_000)], "the lane works again");
}

/// A CLAP id no scan lists (the CLAP registry scans only the test's folders): its creation returns
/// nothing, as for a plug-in that is not installed.
const MISSING: &str = "clap:com.transit.test.not.installed";

fn with_clip(s: &mut Session, t: TrackId) {
    let mut seq = transit_midi::Sequence::default();
    // Ticks of 960 a quarter at 120 BPM: 25 frames a tick at 48 kHz.
    for (pitch, start, length) in [(60u8, 4i64, 20i64), (64, 30, 10)] {
        seq.notes.push(transit_midi::Note { pitch, velocity: 100, release_velocity: 0, channel: 0, start, length });
    }
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::midi(cid, "notes", 0, 48_000, seq));
}

#[test]
fn a_stage_whose_plug_in_is_not_installed_is_silent_reported_and_bypass_passes_the_notes() {
    let _s = serial();
    let _ = generator(Format::Clap);
    let (mut plain, t) = keys();
    with_clip(&mut plain, t);
    // The track's own notes with no chain.
    let (clip_notes, none, _) = offline(&plain);
    assert_eq!(clip_notes.iter().filter(|n| n.1 == "on").map(|n| (n.0, n.3)).collect::<Vec<_>>(), vec![(100, 60), (750, 64)]);
    assert!(none.is_empty());
    let mut s = plain.clone();
    let mut fx = MidiEffectSlot::new(MISSING);
    fx.params.insert("3".into(), 0.5);
    fx.set_state_bytes(b"opaque");
    s.track_mut(t).unwrap().midi_effects.push(fx);
    // Offline: nothing from the track reaches the instrument, and the render names the stage.
    let (heard, silent, _) = offline(&s);
    assert_eq!(heard, vec![], "silent");
    assert_eq!(silent, vec![SilentStage { track: t, index: 0, plugin: MISSING.into(), silence: StageSilence::NoInstance }]);
    // Playback likewise.
    let mut r = Rig::new(&s);
    r.run_until(END, 512);
    assert_eq!(notes(&r.heard), vec![], "silent in playback");
    // Bypassed: the track's notes pass, and nothing is reported.
    s.track_mut(t).unwrap().midi_effects[0].bypass = true;
    let (heard, silent, _) = offline(&s);
    assert_eq!(heard, clip_notes, "bypass passes the track's notes");
    assert!(silent.is_empty(), "a bypassed stage is not reported: {silent:?}");
    // The slot is written back as it was read.
    assert_eq!(s.track(t).unwrap().midi_effects[0].state_bytes().as_deref(), Some(&b"opaque"[..]));
}
