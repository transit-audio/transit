//! ADR 0064 slice HM6 through the plan compiler and a realtime mix engine with the real VST3 and
//! CLAP adapters and their fixture generators ("Fixture Notes") in the MIDI effect slot: a hosted
//! stage's reported latency enters the track's MIDI effect latency `L_midi` (decision 10.1), a
//! forced latency change restarts the plug-in, runs a barrier and moves the compensation target at
//! the adoption of the next plan, and a bypassed or removed stage reports nothing.
//!
//! The fixtures report a latency the test chooses: their `LATENCY <n>` command asks for a restart
//! (VST3 `restartComponent(kLatencyChanged)`, CLAP `request_restart`) that takes `n` from the
//! next activation. The adapters perform it in their main-thread service, which this test calls
//! itself (`service_requests`, the call the studio makes every UI frame) at chosen frames: a VST3
//! instance restarts in that call; a CLAP instance that is processing takes two calls, the first
//! asking the audio side to park it (one block, skipped), the second restarting it.
//!
//! The fixtures do not delay their notes; the generator writes its notes on the timeline (`TAT`)
//! where the test puts them. The instruments are click instruments: 0.5 on both channels at each
//! note-on's offset. Track A holds the stage; track B is the peer path, held back by delay
//! compensation by A's latency, so a click of B meets one of A only when the compensation is
//! exactly the figure the test expects (1.0 where they meet).
// Its own test binary: it registers plug-in fixtures in the process-wide host registry (`add_search_dir`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use transit_dsp::{Plugin, PluginStateReader};
use transit_mix::{
    Adoption, Arrival, DeviceGeneration, Due, EngineEpoch, EventLimits, EventOutcome, INSTRUMENT_SLOT, InstanceSpec, InstrumentEvent, Message,
    MixEngine, NewInstance, NoteId, PlanCompiler, PlanEnvelope, PlanGeneration, PlanLimits, PluginEvent, RangeRender, RenderFrame, RenderTarget,
    SlotGen, Source, midi_fx_of_slot,
};
use transit_model::{ChannelFormat, Clip, Insert, MidiEffectSlot, Session, TrackId, TrackKind};
use transit_time::{Range, SampleRate};

const BLOCK: usize = 256;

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
    let dir: PathBuf = tmp().join(format!("hm6-{format:?}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let args = ["--locked", "--features", "notes"];
    let found: Vec<(String, String)> = match format {
        Format::Vst3 => {
            transit_test_support::fixtures::install_vst3_named(tmp(), &args, "hm6-vst3-notes-target", &dir, "Fixture");
            // Registered first: an id the registry does not know would make `create` scan the machine.
            assert!(transit_vst3_host::add_search_dir(&dir) > 0);
            transit_vst3_host::scan_paths(&[dir]).into_iter().map(|d| (d.name, d.id)).collect()
        }
        Format::Clap => {
            transit_clap_host::set_scan_extra_dirs_only(true);
            transit_test_support::fixtures::install_clap_named(tmp(), &args, "hm6-clap-notes-target", &dir, "Notes");
            assert!(transit_clap_host::add_search_dir(&dir) > 0);
            transit_clap_host::scan_paths(&[dir]).into_iter().map(|d| (d.name, d.id)).collect()
        }
    };
    let id = found.into_iter().find(|(n, _)| n == "Fixture Notes").unwrap_or_else(|| panic!("{format:?} Fixture Notes")).1;
    c.push((format, id.clone()));
    id
}

/// The tests of this binary run one at a time: the hosts' registries are shared, and the
/// main-thread service serves every live instance of the process.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What one round of both hosts' main-thread service did: restarts performed, restarts waiting
/// for the audio side to park an instance, and restarts done without an audio block (never
/// expected here: that path waits for a wall-clock deadline).
#[derive(Debug, PartialEq, Eq)]
struct Serviced {
    restarted: usize,
    waiting: usize,
    without_audio: usize,
}

fn service() -> Serviced {
    let v = transit_vst3_host::service_requests();
    let c = transit_clap_host::service_requests();
    Serviced { restarted: v.restarted + c.restarted, waiting: v.restarts_waiting + c.restarts_waiting, without_audio: c.restarted_without_audio }
}

/// What an instrument received: (its id, absolute render frame, event).
type Heard = Arc<Mutex<Vec<(&'static str, u64, PluginEvent)>>>;
type Readers = Arc<Mutex<Vec<Box<dyn PluginStateReader>>>>;

const CLICKS: &str = "clap:test.clicks";
const CLICKS_B: &str = "clap:test.clicks.b";

/// A click instrument: writes down every event at its absolute render frame and plays 0.5 on both
/// channels at each note-on's offset.
struct Clicks {
    id: &'static str,
    heard: Heard,
    pending: Vec<(u32, PluginEvent)>,
    rendered: u64,
    /// While set, the instrument writes NaN: the mix takes it out until the next reset (A only).
    nan: Option<Arc<AtomicBool>>,
}

impl Plugin for Clicks {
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
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let nan = self.nan.as_ref().is_some_and(|n| n.load(Ordering::Relaxed));
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = if nan { f32::NAN } else { 0.0 });
        }
        let mut heard = self.heard.lock().unwrap();
        for (o, e) in self.pending.drain(..) {
            heard.push((self.id, self.rendered + u64::from(o), e));
            if matches!(e.message, Message::NoteOn { .. }) {
                for c in io.iter_mut() {
                    if let Some(x) = c.get_mut(o as usize) {
                        *x = 0.5;
                    }
                }
            }
        }
        self.rendered += frames as u64;
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.pending.push((offset, *ev));
        true
    }
}

/// How the stage's instance is made: its script, the latency it is restarted to before the plan
/// reads it (none: it reports 0), and a latency whose restart it then asks for and the test's
/// service performs; while `fail` is set, the factory makes no stage instance (a replacement that
/// cannot be made); `nan` fails A's instrument.
#[derive(Clone, Default)]
struct StageSetup {
    script: String,
    initial: Option<u32>,
    pending: Option<u32>,
    fail: Arc<AtomicBool>,
    /// While set, A's instrument writes NaN (a failed instrument).
    nan: Arc<AtomicBool>,
}

fn create(id: &str) -> Box<dyn Plugin> {
    if id.starts_with(transit_vst3_host::ID_PREFIX) { transit_vst3_host::create(id) } else { transit_clap_host::create(id) }.unwrap()
}

/// The plan's factory: the stage's instance with note-output collection enabled before
/// `prepare` (as the production path does), scripted through its state, its state reader kept;
/// the click instruments by id.
fn factory(rate: u32, heard: &Heard, readers: &Readers, setup: &StageSetup) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> + use<> {
    let (heard, readers, setup) = (Arc::clone(heard), Arc::clone(readers), setup.clone());
    move |spec: &InstanceSpec, _| {
        let plugin: Box<dyn Plugin> = if midi_fx_of_slot(spec.slot).is_some() {
            if setup.fail.load(Ordering::Relaxed) {
                return None;
            }
            let mut p = create(&spec.id);
            p.collect_note_output(true);
            p.prepare(rate as f32, BLOCK, spec.ch);
            assert!(p.load_state(setup.script.as_bytes()), "{}", setup.script);
            if let Some(l) = setup.initial {
                assert!(p.load_state(format!("LATENCY {l}").as_bytes()));
                // Not processing yet: both adapters restart it in one call.
                assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "{}: the initial restart", spec.id);
                assert_eq!(p.latency(), l as usize, "{}: the reported latency after the restart", spec.id);
            }
            if let Some(l) = setup.pending {
                assert!(p.load_state(format!("LATENCY {l}").as_bytes()));
            }
            // The fixture's log since its creation, read and dropped.
            let _ = p.save_state();
            if let Some(r) = p.state_reader() {
                readers.lock().unwrap().push(r);
            }
            p
        } else {
            let id = [CLICKS, CLICKS_B].into_iter().find(|id| *id == spec.id)?;
            let nan = (id == CLICKS).then(|| Arc::clone(&setup.nan));
            Box::new(Clicks { id, heard: Arc::clone(&heard), pending: Vec::with_capacity(4096), rendered: 0, nan })
        };
        Some(NewInstance { plugin, refused_state: false })
    }
}

/// A session at `rate` with delay compensation on and no click.
fn session(rate: u32) -> Session {
    let mut s = Session { sample_rate: SampleRate::new(rate).unwrap(), ..Session::default() };
    s.edit.click = false;
    s.edit.delay_compensation = true;
    s
}

/// An instrument track on `instrument`, hard-panned at unity, with the hosted `stage` if any.
fn track(s: &mut Session, instrument: &str, stage: Option<&str>) -> TrackId {
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new(instrument));
    tr.mixer.pan = vec![-1.0, 1.0];
    if let Some(id) = stage {
        tr.midi_effects.push(MidiEffectSlot::new(id));
    }
    t
}

/// The generator's script: each (frame, key, id) a note-on on the timeline with its note-off 50
/// frames later, on the read output (VST3 bus 0, CLAP port 1); `held` notes have their note-off
/// at the frame given.
fn tat_script(format: Format, notes: &[(u64, u8, i32)], held: &[(u64, u64, u8, i32)]) -> String {
    let port = if format == Format::Vst3 { 0 } else { 1 };
    // (No `CLEAR`: a fresh instance has no script, and the CLAP fixture's `CLEAR` also forgets the
    // activation's rate its timeline script needs.)
    let mut out = Vec::new();
    for &(f, key, id) in notes {
        out.push(format!("TAT {f} on {port} 0 {key} {id} 1.0"));
        out.push(format!("TAT {} off {port} 0 {key} {id} 0", f + 50));
    }
    for &(on, off, key, id) in held {
        out.push(format!("TAT {on} on {port} 0 {key} {id} 1.0"));
        out.push(format!("TAT {off} off {port} 0 {key} {id} 0"));
    }
    out.join(";")
}

/// A realtime engine with its compiler, fed the way playback feeds it.
struct Rig {
    format: Format,
    rate: u32,
    setup: StageSetup,
    mix: MixEngine,
    comp: PlanCompiler,
    heard: Heard,
    readers: Readers,
    issued: u64,
    pos: i64,
    io: Vec<Vec<f32>>,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Rig {
    fn new(format: Format, rate: u32, setup: StageSetup) -> Rig {
        let target = RenderTarget { device: DeviceGeneration(7), sample_rate: rate, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
        Rig {
            format,
            rate,
            setup,
            mix: MixEngine::realtime_with_events(target, EngineEpoch::FIRST, EventLimits::default()),
            comp: PlanCompiler::new(target, PlanLimits::default()),
            heard: Arc::default(),
            readers: Arc::default(),
            issued: 0,
            pos: 0,
            io: vec![vec![0.0; BLOCK]; 2],
            left: Vec::with_capacity(1 << 16),
            right: Vec::with_capacity(1 << 16),
        }
    }

    /// Compiles `s` (control thread) without adopting it.
    fn compile(&mut self, s: &Session) -> PlanEnvelope {
        self.issued += 1;
        let mut make = factory(self.rate, &self.heard, &self.readers, &self.setup);
        self.comp.compile(Arc::new(s.clone()), self.comp.active(), PlanGeneration::from_raw(self.issued), &mut make).unwrap()
    }

    fn adopt(&mut self, mut env: PlanEnvelope) {
        assert_eq!(self.mix.adopt_plan(&mut env), Adoption::Adopted);
        self.comp.reclaim(env);
    }

    fn publish(&mut self, s: &Session) {
        let env = self.compile(s);
        self.adopt(env);
    }

    /// One block; returns the engine's latency and whether a delay line clamped in it.
    fn block(&mut self) -> (usize, bool) {
        self.mix.render_active(self.pos, BLOCK, &mut self.io);
        self.left.extend_from_slice(&self.io[0]);
        self.right.extend_from_slice(&self.io[1]);
        self.pos += BLOCK as i64;
        (self.mix.latency, self.mix.status().capacity_exceeded > 0)
    }

    /// Performs the stage's pending restart through the main-thread service: a VST3 instance at
    /// once; a processing CLAP instance after one parked block, rendered here (its latency checked).
    fn restart(&mut self) {
        match self.format {
            Format::Vst3 => assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "the VST3 restart"),
            Format::Clap => {
                assert_eq!(service(), Serviced { restarted: 0, waiting: 1, without_audio: 0 }, "the CLAP park asked");
                let latency = self.mix.latency;
                assert_eq!(self.block(), (latency, false), "the parked block");
                assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "the CLAP restart");
            }
        }
    }

    fn revision(&self) -> u64 {
        self.mix.status().raw_latency_revision
    }

    /// Queues a live note-on for `track`'s instrument at render frame `at` (from the first block).
    fn send(&mut self, base: u64, track: TrackId, at: u64, key: u8) {
        let target = self.comp.active_bindings().into_iter().find(|b| b.0 == track && b.1 == INSTRUMENT_SLOT).unwrap();
        let ev = InstrumentEvent {
            engine: EngineEpoch::FIRST,
            target,
            due: Due::Frame(RenderFrame(base + at)),
            transport: None,
            source: Source { port: 1, channel: 0, generation: 1 },
            message: Message::NoteOn { key, velocity: 100, id: NoteId::NONE },
            arrival: Arrival { host_ns: 0, sequence: 0 },
        };
        assert_eq!(self.mix.queue_event(&ev), EventOutcome::Queued, "{key} at {at}");
    }

    /// The notes instrument `id` received: (frame, "on" or "off", key).
    fn notes(&self, id: &str) -> Vec<(u64, &'static str, u8)> {
        notes_of(&self.heard, id)
    }

    /// The fixture's record since the last read (its state through its reader).
    fn log(&self) -> Vec<String> {
        let blob = self.readers.lock().unwrap()[0].save_state().unwrap_or_default();
        let text = match self.format {
            Format::Vst3 => transit_vst3_host::preset::split_state(&blob).unwrap().0.to_vec(),
            Format::Clap => blob,
        };
        String::from_utf8(text).unwrap().lines().map(str::to_string).collect()
    }
}

fn notes_of(heard: &Heard, id: &str) -> Vec<(u64, &'static str, u8)> {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter(|(i, ..)| *i == id)
        .filter_map(|(_, f, e)| match e.message {
            Message::NoteOn { key, .. } => Some((*f, "on", key)),
            Message::NoteOff { key, .. } => Some((*f, "off", key)),
            _ => None,
        })
        .collect()
}

/// Every nonzero sample of `x`: (frame, value).
fn nonzero(x: &[f32]) -> Vec<(usize, f32)> {
    x.iter().enumerate().filter(|(_, v)| **v != 0.0).map(|(i, v)| (i, *v)).collect()
}

/// 120 BPM at 48 kHz: 25 frames a tick; B's clip notes at 1,000, 5,000 and 10,000.
const CLIP_TICKS: [i64; 3] = [40, 200, 400];
const CLIP_FRAMES: [u64; 3] = [1_000, 5_000, 10_000];

#[test]
fn a_hosted_stage_reporting_480_shifts_its_tracks_compensation_by_exactly_480_from_the_first_plan() {
    let _s = serial();
    for format in FORMATS {
        let id = generator(format);
        // The generator writes its notes 480 after the clip's (as a plug-in reporting 480 may write
        // a note up to 480 after its cause); track B plays the clip with no chain.
        let script = tat_script(format, &CLIP_FRAMES.map(|f| (f + 480, 60, (f / 1000) as i32)), &[]);
        let mut s = session(48_000);
        track(&mut s, CLICKS, Some(&id));
        let b = track(&mut s, CLICKS_B, None);
        let mut seq = transit_midi::Sequence::default();
        for start in CLIP_TICKS {
            seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 0, channel: 0, start, length: 10 });
        }
        let cid = s.new_clip_id();
        s.track_mut(b).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "notes", 0, 2_000_000, seq));
        let run = |initial: Option<u32>| {
            let setup = StageSetup { script: script.clone(), initial, ..StageSetup::default() };
            // A fresh engine and compiler: the first plan, with a fresh instance of the stage.
            let mut rig = Rig::new(format, 48_000, setup.clone());
            rig.publish(&s);
            let per_block: Vec<(usize, bool)> = (0..48).map(|_| rig.block()).collect();
            let revision = rig.revision();
            let a_notes = rig.notes(CLICKS);
            let (left, right) = (std::mem::take(&mut rig.left), std::mem::take(&mut rig.right));
            drop(rig);
            // The offline render of the same session, through its own compiler and instance.
            let (heard, readers): (Heard, Readers) = (Arc::default(), Arc::default());
            let mut make = factory(48_000, &heard, &readers, &setup);
            let mut render = RangeRender::with_factory(&s, Range::new(0, 12_000), BLOCK, &mut make).unwrap();
            let mut offline = Vec::new();
            while let Some((chunk, n)) = render.next_block() {
                offline.extend_from_slice(&chunk[0][..n]);
            }
            (left, right, per_block, revision, a_notes, offline)
        };
        let (zero, zero_r, zero_blocks, _, _, zero_offline) = run(None);
        assert!(zero_blocks.iter().all(|b| *b == (0, false)), "{format:?}: a stage reporting 0 adds nothing: {zero_blocks:?}");
        assert_eq!(zero, zero_r);
        let apart = vec![(1_000, 0.5), (1_480, 0.5), (5_000, 0.5), (5_480, 0.5), (10_000, 0.5), (10_480, 0.5)];
        assert_eq!(nonzero(&zero), apart, "{format:?}: uncompensated, A's notes 480 after B's");
        assert_eq!(nonzero(&zero_offline), apart, "{format:?}: the offline render likewise");

        let (fx, fx_r, fx_blocks, revision, a_notes, fx_offline) = run(Some(480));
        assert!(fx_blocks.iter().all(|b| *b == (480, false)), "{format:?}: 480 compensated, unclamped, from the first block: {fx_blocks:?}");
        assert_eq!(revision, 0, "{format:?}: the first plan read the instance's figure: no later plan was asked for");
        assert_eq!(fx, fx_r);
        let want_a: Vec<(u64, &str, u8)> = CLIP_FRAMES.iter().flat_map(|f| [(f + 480, "on", 60), (f + 530, "off", 60)]).collect();
        assert_eq!(a_notes, want_a, "{format:?}: the generator's notes at their frames");
        assert_eq!(nonzero(&fx), [(1_480, 1.0), (5_480, 1.0), (10_480, 1.0)], "{format:?}: B held back by exactly 480 meets A");
        // B's path alone (A's clicks taken out), sample for sample: the uncompensated one, 480 later.
        let without_a = |x: &[f32]| -> Vec<f32> {
            x.iter().enumerate().map(|(t, v)| if CLIP_FRAMES.iter().any(|f| (f + 480) as usize == t) { v - 0.5 } else { *v }).collect()
        };
        let (b0, b480) = (without_a(&zero), without_a(&fx));
        assert!(b480[..480].iter().all(|x| *x == 0.0));
        assert_eq!(b480[480..], b0[..b0.len() - 480], "{format:?}: playback: B's path exactly 480 later");
        assert_eq!(nonzero(&fx_offline), [(1_000, 1.0), (5_000, 1.0), (10_000, 1.0)], "{format:?}: the offline render, compensated by 480");
    }
}

/// The forced-change test's frames (96 kHz, 256-frame blocks): the main-thread service runs at
/// `RESTART`, the plan that requests the new figure is adopted at `ADOPT`.
const RESTART: u64 = 64 * BLOCK as u64;
const ADOPT: u64 = RESTART + 16 * BLOCK as u64;
const END: u64 = ADOPT + 48 * BLOCK as u64;
const OLD: u64 = 960;
const NEW: u64 = 9_600;
/// The first plan's delay lines at 96 kHz with a 960 chain (ADR 0057 decision 7's table).
const LINES: u64 = 8_192;
const XFADE: u64 = 256;

/// ADR 0057 decision 7's tap-transition bound for an increase `l0` -> `l1` of a full line of
/// capacity `c` (history `H = C + B`): the crossfade's start `W`, `Ttap` and `Tblock`.
fn bound(l0: u64, l1: u64, c: u64, b: u64) -> (u64, u64, u64) {
    let h = c + b;
    let w = if l1 > l0 { b * l1.saturating_sub(h).div_ceil(b) } else { 0 };
    (w, w + XFADE, w + b * XFADE.div_ceil(b))
}

/// The engine's crossfade from `a` to `b`, `j` samples in (`old + (new − old) × min(j / 256, 1)`),
/// in the same `f32` operations.
fn blend(a: f32, b: f32, j: u64) -> f32 {
    let g = (j as f32 / XFADE as f32).min(1.0);
    a + (b - a) * g
}

#[test]
fn a_forced_latency_change_restarts_the_plug_in_runs_a_barrier_and_moves_compensation_at_the_next_plans_adoption() {
    let _s = serial();
    let (w, t_tap, t_block) = bound(OLD, NEW, LINES, BLOCK as u64);
    assert_eq!((w, t_tap, t_block), (1_280, 1_536, 1_536), "the record's table for 960 -> 9,600");
    for format in FORMATS {
        let id = generator(format);
        // A VST3 instance restarts in the service at RESTART: the barrier runs in the block at
        // RESTART. A CLAP instance parks in that block (its calls skipped) and restarts in the
        // service at RESTART + 256: the barrier runs in that block.
        let barrier = if format == Format::Vst3 { RESTART } else { RESTART + BLOCK as u64 };
        // A's notes (the generator, on the timeline; A is never delayed) paired with B's (live, its
        // path delayed by A's compensation): (A's frame, B's delay). Before the restart; between
        // the restart and the adoption (compensated for the old figure); read by the old delay in
        // the history fill after the adoption (the second one's B note enters after it); settled
        // under the new figure.
        let pairs = [
            (10_000, OLD),
            (RESTART + 1_500, OLD),
            (ADOPT - 600, OLD),
            (ADOPT + 128, OLD),
            (ADOPT + 1_000, OLD),
            (ADOPT + 4_000, NEW),
            (ADOPT + 8_000, NEW),
        ];
        // A note of A's sounding across the restart: on before it, its scripted note-off after
        // the barrier.
        let held = (RESTART - 3_000, RESTART + 1_000, 62u8, 50i32);
        let notes: Vec<(u64, u8, i32)> = pairs.iter().enumerate().map(|(k, (f, _))| (*f, 60, k as i32 + 1)).collect();
        let script = tat_script(format, &notes, &[held]);
        // B's notes: the pairs' and the crossfade's probes: the old delay's contribution at
        // offsets 0 and 128, the new one's at 1, 255 and 256, and a note the old delay would read
        // just after it (it does not).
        let fade = ADOPT + w;
        let mut b_frames: Vec<u64> = pairs.iter().map(|(f, d)| f - d).collect();
        b_frames.extend([fade - OLD, fade + 128 - OLD, fade + 1 - NEW, fade + 255 - NEW, fade + 256 - NEW, fade + XFADE - OLD]);
        b_frames.sort_unstable();

        let mut s = session(96_000);
        track(&mut s, CLICKS, Some(&id));
        let b = track(&mut s, CLICKS_B, None);
        let mut rig = Rig::new(format, 96_000, StageSetup { script, initial: Some(OLD as u32), pending: Some(NEW as u32), ..StageSetup::default() });
        rig.publish(&s);
        let base = rig.mix.next_frame().0;
        let mut pending = None;
        let mut restart_log = Vec::new();
        while (rig.pos as u64) < END {
            let pos = rig.pos as u64;
            if pos == RESTART {
                let _ = rig.log();
                let want = if format == Format::Vst3 {
                    Serviced { restarted: 1, waiting: 0, without_audio: 0 }
                } else {
                    Serviced { restarted: 0, waiting: 1, without_audio: 0 }
                };
                assert_eq!(service(), want, "{format:?}: the service at the restart");
            } else if format == Format::Clap && pos == RESTART + BLOCK as u64 {
                assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "the CLAP instance parked: restarted");
            } else if pos == ADOPT {
                rig.adopt(pending.take().expect("the replan"));
            }
            for &q in b_frames.iter().filter(|q| (pos..pos + BLOCK as u64).contains(*q)) {
                rig.send(base, b, q, 60);
            }
            let got = rig.block();
            let want = if pos < ADOPT { OLD as usize } else { NEW as usize };
            assert_eq!(got, (want, false), "{format:?}: block at {pos}: the provisioned target, never clamped");
            // The restart's new figure is observed after the barrier block, once (the status counts
            // from the last adoption).
            assert_eq!(rig.revision(), u64::from((barrier..ADOPT).contains(&pos)), "{format:?}: the observation after the block at {pos}");
            if pos == barrier {
                restart_log = rig.log();
                // The runtime's replan, made now and adopted later: it requests the new figure.
                pending = Some(rig.compile(&s));
            }
        }
        assert_eq!(rig.readers.lock().unwrap().len(), 1, "{format:?}: one instance throughout: the stage moved with its plans");
        assert_eq!(rig.left, rig.right);

        // The restart (deactivated and activated again), then, before the stage's next call, CLAP's
        // stage reset (`reset`, the barrier's new epoch). For VST3 the reset after a restart is
        // `setProcessing(1)` alone (the processor left the processing state), the same line the
        // adapter's own start writes, so only the order is checked; the barrier itself is pinned
        // by the note-off below.
        let at = |p: &dyn Fn(&String) -> bool| restart_log.iter().position(p);
        let (activated, reset) = match format {
            Format::Vst3 => (at(&|l| l == "setActive 1 -> 1"), at(&|l| l.starts_with("setProcessing 1"))),
            Format::Clap => (at(&|l| l == "activate -> 1"), at(&|l| l == "reset")),
        };
        let first_call = activated.and_then(|i| restart_log.iter().skip(i).position(|l| l.starts_with("process")).map(|k| k + i));
        assert!(activated.is_some() && reset > activated && first_call > reset, "{format:?}: restart, reset, then the next call: {restart_log:?}");

        // The barrier: the held note ends at offset 0 of the barrier block; its scripted note-off,
        // which the plug-in writes after the barrier, is consumed.
        let mut want_a: Vec<(u64, &str, u8)> = notes.iter().flat_map(|(f, k, _)| [(*f, "on", *k), (f + 50, "off", *k)]).collect();
        want_a.extend([(held.0, "on", held.2), (barrier, "off", held.2)]);
        want_a.sort_by_key(|n| (n.0, n.1 == "on"));
        assert_eq!(rig.notes(CLICKS), want_a, "{format:?}: A's notes, the barrier's note-off at its block's offset 0");
        // (B's notes are never released: the mix ends a held key before striking it again.)
        let want_b: Vec<(u64, &str, u8)> = b_frames.iter().map(|f| (*f, "on", 60)).collect();
        let b_on: Vec<(u64, &str, u8)> = rig.notes(CLICKS_B).into_iter().filter(|n| n.1 == "on").collect();
        assert_eq!(b_on, want_b, "{format:?}: B's notes at their frames");

        // Every output sample against an independent oracle: A's clicks plus B's path, 960 late
        // until the crossfade (through the restart-to-adoption interval and the history fill),
        // the blend over [ADOPT + W, ADOPT + Ttap), then 9,600 late.
        let clicks_a = |t: u64| if notes.iter().any(|n| n.0 == t) || held.0 == t { 0.5f32 } else { 0.0 };
        let x = |n: i64| if n >= 0 && b_frames.contains(&(n as u64)) { 0.5f32 } else { 0.0 };
        let peer = |t: u64| {
            let late = |d: u64| x(t as i64 - d as i64);
            if t < ADOPT + w {
                late(OLD)
            } else if t < ADOPT + t_tap {
                blend(late(OLD), late(NEW), t - ADOPT - w)
            } else {
                late(NEW)
            }
        };
        let expect: Vec<f32> = (0..END).map(|t| clicks_a(t) + peer(t)).collect();
        let first = rig.left.iter().zip(&expect).position(|(g, e)| g.to_bits() != e.to_bits());
        assert_eq!(first.map(|t| (t, rig.left[t], expect[t])), None, "{format:?}: (frame, engine, oracle) of the first differing sample");

        // The probes, by hand.
        let at = |t: u64| rig.left[t as usize];
        assert_eq!(at(10_000), 1.0, "{format:?}: before the restart, compensated for 960");
        assert_eq!(
            (at(RESTART + 1_500), at(ADOPT - 600)),
            (1.0, 1.0),
            "{format:?}: between the restart and the adoption the track stays compensated for the old figure"
        );
        assert_eq!((at(ADOPT + 128), at(ADOPT + 1_000)), (1.0, 1.0), "{format:?}: the history fill reads the old delay");
        assert_eq!(
            [at(fade), at(fade + 1), at(fade + 128), at(fade + 255), at(fade + 256)],
            [0.5, 0.5 / 256.0, 0.25, 0.5 * 255.0 / 256.0, 0.5],
            "{format:?}: the crossfade, old 0.5 x (1 - j/256) and new 0.5 x j/256; the new delay alone from Ttap"
        );
        assert_eq!((at(ADOPT + 4_000), at(ADOPT + 8_000)), (1.0, 1.0), "{format:?}: settled: compensated for exactly 9,600");
        // Settled from Tblock on: every sample is A's clicks plus B 9,600 late.
        for t in ADOPT + t_block..END {
            assert_eq!(at(t), clicks_a(t) + x(t as i64 - NEW as i64), "{format:?}: frame {t}: the new figure alone");
        }
    }
}

#[test]
fn a_bypassed_stage_reports_nothing_and_its_restart_runs_no_barrier() {
    let _s = serial();
    // The stage is bypassed from the start, its instance restarted to 480 before the plan reads it
    // and asking for a restart to 960. Bypassed from the start, it never processed, so both
    // adapters restart it in one service call.
    let (restart, unbypass, rebypass, end) = (4_096u64, 8_192u64, 12_288u64, 16_384u64);
    for format in FORMATS {
        let id = generator(format);
        let mut s = session(48_000);
        let a = track(&mut s, CLICKS, Some(&id));
        track(&mut s, CLICKS_B, None);
        s.track_mut(a).unwrap().midi_effects[0].bypass = true;
        let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), initial: Some(480), pending: Some(960), ..StageSetup::default() });
        rig.publish(&s);
        let base = rig.mix.next_frame().0;
        // A live note through the bypassed stage, held.
        rig.send(base, a, 1_000, 50);
        let mut on = s.clone();
        on.track_mut(a).unwrap().midi_effects[0].bypass = false;
        while (rig.pos as u64) < end {
            let pos = rig.pos as u64;
            if pos == restart {
                assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "{format:?}: restarted while bypassed");
            } else if pos == restart + BLOCK as u64 {
                // The runtime's replan after the observation: the bypassed stage still asks for nothing.
                rig.publish(&s);
            } else if pos == unbypass {
                rig.publish(&on);
            } else if pos == rebypass {
                rig.publish(&s);
            }
            let got = rig.block();
            let want = if (unbypass..rebypass).contains(&pos) { 960 } else { 0 };
            assert_eq!(got, (want, false), "{format:?}: block at {pos}: a bypassed stage reports nothing");
            // A bypassed cell is observed as any instance (its figure is current when it returns);
            // the status counts from the last adoption.
            assert_eq!(rig.revision(), u64::from(pos == restart), "{format:?}: the observation after the block at {pos}");
        }
        // The restart while bypassed ended nothing: the held note ends at the un-bypass (an edit).
        assert_eq!(rig.notes(CLICKS), [(1_000, "on", 50), (unbypass, "off", 50)], "{format:?}");
    }
}

#[test]
fn a_removed_stage_reports_nothing() {
    let _s = serial();
    for format in FORMATS {
        let id = generator(format);
        let mut s = session(48_000);
        let a = track(&mut s, CLICKS, Some(&id));
        track(&mut s, CLICKS_B, None);
        let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), initial: Some(960), ..StageSetup::default() });
        rig.publish(&s);
        let removed_at = 4_096u64;
        let mut removed = s.clone();
        removed.track_mut(a).unwrap().midi_effects.clear();
        while (rig.pos as u64) < 8_192 {
            let pos = rig.pos as u64;
            if pos == removed_at {
                rig.publish(&removed);
            }
            let got = rig.block();
            let want = if pos < removed_at { 960 } else { 0 };
            assert_eq!(got, (want, false), "{format:?}: block at {pos}: the stage reports 960, then nothing once removed");
        }
        assert_eq!(rig.revision(), 0, "{format:?}");
    }
}

/// The two-track session of the pending-plan tests (48 kHz): A holds the stage, B is the peer.
fn pending_session(id: &str) -> (Session, TrackId, TrackId) {
    let mut s = session(48_000);
    let a = track(&mut s, CLICKS, Some(id));
    let b = track(&mut s, CLICKS_B, None);
    (s, a, b)
}

#[test]
fn a_restart_observed_while_an_unrelated_plan_is_pending_still_gets_its_plan() {
    let _s = serial();
    for format in FORMATS {
        let (s, _, b) = pending_session(&generator(format));
        let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), initial: Some(480), pending: Some(960), ..StageSetup::default() });
        rig.publish(&s);
        for _ in 0..8 {
            assert_eq!(rig.block(), (480, false));
        }
        assert_eq!(rig.revision(), 0);
        // An unrelated edit (B's name) is compiled while 480 is what the stage reports.
        let mut edited = s.clone();
        edited.track_mut(b).unwrap().name = "renamed".into();
        let edit = rig.compile(&edited);
        // The stage restarts to 960 and a block observes it before the edit's plan is adopted.
        rig.restart();
        assert_eq!(rig.block(), (480, false), "{format:?}: compensated for the provisioned old figure");
        assert_eq!(rig.revision(), 1, "{format:?}: observed on the plan in force");
        // The edit's plan clears that plan's status and provisions the old figure: the first
        // observation after it asks again.
        rig.adopt(edit);
        assert_eq!(rig.block(), (480, false), "{format:?}: the edit's plan provisions 480");
        assert_eq!(rig.revision(), 1, "{format:?}: the outstanding refresh is asked for again after the adoption");
        // The runtime's corrective plan provisions 960, and asks for nothing more.
        rig.publish(&edited);
        for k in 0..16 {
            assert_eq!(rig.block(), (960, false), "{format:?}: block {k} after the corrective plan");
            assert_eq!(rig.revision(), 0, "{format:?}: block {k}: nothing more asked");
        }
    }
}

#[test]
fn a_second_restart_while_a_latency_plan_is_pending_still_gets_its_plan() {
    let _s = serial();
    for format in FORMATS {
        let (s, _, _) = pending_session(&generator(format));
        let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), initial: Some(480), pending: Some(960), ..StageSetup::default() });
        rig.publish(&s);
        for _ in 0..8 {
            assert_eq!(rig.block(), (480, false));
        }
        rig.restart();
        assert_eq!(rig.block(), (480, false));
        assert_eq!(rig.revision(), 1, "{format:?}: the first restart observed");
        // The plan for 960 is compiled; before its adoption the stage restarts again, to 1,920 (the
        // command through its state reader, then the service).
        let latency_plan = rig.compile(&s);
        assert!(rig.readers.lock().unwrap()[0].load_state(b"LATENCY 1920").is_some());
        rig.restart();
        assert_eq!(rig.block(), (480, false));
        assert_eq!(rig.revision(), 2, "{format:?}: the second restart observed");
        rig.adopt(latency_plan);
        assert_eq!(rig.block(), (960, false), "{format:?}: the adopted plan provisions 960");
        assert_eq!(rig.revision(), 1, "{format:?}: 1,920 is asked for again after the adoption");
        rig.publish(&s);
        for k in 0..16 {
            assert_eq!(rig.block(), (1_920, false), "{format:?}: block {k} after the corrective plan");
            assert_eq!(rig.revision(), 0, "{format:?}: block {k}: nothing more asked");
        }
    }
}

#[test]
fn an_adoption_that_provisions_the_observed_figure_asks_for_nothing_more_nor_does_a_bypassed_stage() {
    let _s = serial();
    for format in FORMATS {
        let (s, a, b) = pending_session(&generator(format));
        let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), initial: Some(480), pending: Some(960), ..StageSetup::default() });
        rig.publish(&s);
        rig.block();
        rig.restart();
        rig.block();
        assert_eq!(rig.revision(), 1);
        rig.publish(&s);
        // Plans adopted after the one that provisions 960: the same session, an unrelated edit.
        let mut edited = s.clone();
        edited.track_mut(b).unwrap().name = "renamed".into();
        for (k, next) in [&s, &edited, &s].into_iter().enumerate() {
            for j in 0..8 {
                assert_eq!(rig.block(), (960, false), "{format:?}: plan {k} block {j}");
                assert_eq!(rig.revision(), 0, "{format:?}: plan {k} block {j}: nothing asked");
            }
            rig.publish(next);
        }
        // Bypassed, the stage asks for nothing though its instance reports 960: no plan asks again,
        // through further adoptions.
        let mut bypassed = edited.clone();
        bypassed.track_mut(a).unwrap().midi_effects[0].bypass = true;
        rig.publish(&bypassed);
        let mut renamed = bypassed.clone();
        renamed.track_mut(b).unwrap().name = "again".into();
        for (k, next) in [&renamed, &bypassed].into_iter().enumerate() {
            for j in 0..8 {
                assert_eq!(rig.block(), (0, false), "{format:?}: bypassed plan {k} block {j}");
                assert_eq!(rig.revision(), 0, "{format:?}: bypassed plan {k} block {j}: nothing asked");
            }
            rig.publish(next);
        }
    }
}

#[test]
fn a_failed_replacement_provisions_nothing_and_a_made_one_keeps_its_figure() {
    let _s = serial();
    for format in FORMATS {
        for made in [false, true] {
            let (s, a, _) = pending_session(&generator(format));
            let setup = StageSetup { script: "NOP".into(), initial: Some(480), ..StageSetup::default() };
            let fail = Arc::clone(&setup.fail);
            let mut rig = Rig::new(format, 48_000, setup);
            rig.publish(&s);
            for _ in 0..8 {
                assert_eq!(rig.block(), (480, false));
            }
            // A's layout changes: its instrument and its stage are made again; the stage's
            // replacement cannot be made unless `made`.
            fail.store(!made, Ordering::Relaxed);
            // (Quad: an instrument strip renders at least stereo, so a mono format would keep it.)
            // The layout change makes the instrument again as well as the stage: this covers a
            // stale figure for a stage the plan cannot make, with the instrument recreated, not an
            // instrument instance that survives while only the stage's replacement fails (a stage
            // cell's layout is its strip's, so no session edit replaces the one without the other).
            let mut quad = s.clone();
            quad.track_mut(a).unwrap().format = ChannelFormat::Quad;
            rig.publish(&quad);
            let want = if made { 480 } else { 0 };
            for k in 0..16 {
                assert_eq!(rig.block(), (want, false), "{format:?} made {made}: block {k} after the layout change");
            }
            assert_eq!(rig.readers.lock().unwrap().len(), if made { 2 } else { 1 }, "{format:?} made {made}: stage instances made");
            assert_eq!(rig.revision(), 0, "{format:?} made {made}");
        }
    }
}

#[test]
fn a_forced_latency_decrease_keeps_the_old_figure_until_adoption_then_crossfades_at_once() {
    let _s = serial();
    // ADR 0057 decision 7's bound for a decrease: no history fill (W = 0, whatever the history),
    // the crossfade over [ADOPT, ADOPT + 256), settled from the first block after it. (This
    // fixture's first plan is sized for 9,600, so its lines hold at least that, not the increase
    // fixture's 8,192: no block below is clamped. The capacity does not enter a decrease's bound.)
    let (w, t_tap, t_block) = bound(NEW, OLD, NEW, BLOCK as u64);
    assert_eq!((w, t_tap, t_block), (0, 256, 256), "the record's table for 9,600 -> 960");
    for format in FORMATS {
        let id = generator(format);
        let barrier = if format == Format::Vst3 { RESTART } else { RESTART + BLOCK as u64 };
        // (A's frame, B's delay): before the restart, between it and the adoption (the old figure),
        // and settled under the new one.
        let pairs = [(12_000, NEW), (RESTART + 1_500, NEW), (ADOPT - 600, NEW), (ADOPT + 1_000, OLD), (ADOPT + 4_000, OLD)];
        let held = (RESTART - 3_000, RESTART + 1_000, 62u8, 50i32);
        let notes: Vec<(u64, u8, i32)> = pairs.iter().enumerate().map(|(k, (f, _))| (*f, 60, k as i32 + 1)).collect();
        let script = tat_script(format, &notes, &[held]);
        // B's crossfade probes: the old delay's contribution at offsets 0, 1, 128 and 255, the new
        // one's at 64, 200 and 256.
        let mut b_frames: Vec<u64> = pairs.iter().map(|(f, d)| f - d).collect();
        b_frames.extend([0, 1, 128, 255].map(|j| ADOPT + j - NEW));
        b_frames.extend([64, 200, 256].map(|j| ADOPT + j - OLD));
        b_frames.sort_unstable();

        let mut s = session(96_000);
        track(&mut s, CLICKS, Some(&id));
        let b = track(&mut s, CLICKS_B, None);
        let mut rig = Rig::new(format, 96_000, StageSetup { script, initial: Some(NEW as u32), pending: Some(OLD as u32), ..StageSetup::default() });
        rig.publish(&s);
        let base = rig.mix.next_frame().0;
        let mut pending = None;
        while (rig.pos as u64) < END {
            let pos = rig.pos as u64;
            if pos == RESTART {
                let want = if format == Format::Vst3 {
                    Serviced { restarted: 1, waiting: 0, without_audio: 0 }
                } else {
                    Serviced { restarted: 0, waiting: 1, without_audio: 0 }
                };
                assert_eq!(service(), want, "{format:?}: the service at the restart");
            } else if format == Format::Clap && pos == RESTART + BLOCK as u64 {
                assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "the CLAP instance parked: restarted");
            } else if pos == ADOPT {
                rig.adopt(pending.take().expect("the replan"));
            }
            for &q in b_frames.iter().filter(|q| (pos..pos + BLOCK as u64).contains(*q)) {
                rig.send(base, b, q, 60);
            }
            let got = rig.block();
            let want = if pos < ADOPT { NEW as usize } else { OLD as usize };
            assert_eq!(got, (want, false), "{format:?}: block at {pos}: the provisioned target, never clamped");
            assert_eq!(rig.revision(), u64::from((barrier..ADOPT).contains(&pos)), "{format:?}: the observation after the block at {pos}");
            if pos == barrier {
                pending = Some(rig.compile(&s));
            }
        }
        assert_eq!(rig.left, rig.right);
        let mut want_a: Vec<(u64, &str, u8)> = notes.iter().flat_map(|(f, k, _)| [(*f, "on", *k), (f + 50, "off", *k)]).collect();
        want_a.extend([(held.0, "on", held.2), (barrier, "off", held.2)]);
        want_a.sort_by_key(|n| (n.0, n.1 == "on"));
        assert_eq!(rig.notes(CLICKS), want_a, "{format:?}: A's notes, the barrier's note-off at its block's offset 0");

        // Every output sample against the oracle: B 9,600 late until the adoption (through the
        // restart-to-adoption interval), the blend over [ADOPT, ADOPT + Ttap), then 960 late.
        let clicks_a = |t: u64| if notes.iter().any(|n| n.0 == t) || held.0 == t { 0.5f32 } else { 0.0 };
        let x = |n: i64| if n >= 0 && b_frames.contains(&(n as u64)) { 0.5f32 } else { 0.0 };
        let peer = |t: u64| {
            let late = |d: u64| x(t as i64 - d as i64);
            if t < ADOPT + w {
                late(NEW)
            } else if t < ADOPT + t_tap {
                blend(late(NEW), late(OLD), t - ADOPT - w)
            } else {
                late(OLD)
            }
        };
        let expect: Vec<f32> = (0..END).map(|t| clicks_a(t) + peer(t)).collect();
        let first = rig.left.iter().zip(&expect).position(|(g, e)| g.to_bits() != e.to_bits());
        assert_eq!(first.map(|t| (t, rig.left[t], expect[t])), None, "{format:?}: (frame, engine, oracle) of the first differing sample");

        let at = |t: u64| rig.left[t as usize];
        assert_eq!(at(12_000), 1.0, "{format:?}: before the restart, compensated for 9,600");
        assert_eq!(
            (at(RESTART + 1_500), at(ADOPT - 600)),
            (1.0, 1.0),
            "{format:?}: between the restart and the adoption the track stays compensated for the old figure"
        );
        assert_eq!(
            [at(ADOPT), at(ADOPT + 1), at(ADOPT + 128), at(ADOPT + 255)],
            [0.5, 0.5 * 255.0 / 256.0, 0.25, 0.5 / 256.0],
            "{format:?}: the old contributions fade out"
        );
        assert_eq!([at(ADOPT + 64), at(ADOPT + 200), at(ADOPT + 256)], [0.125, 0.5 * 200.0 / 256.0, 0.5], "{format:?}: the new ones fade in");
        assert_eq!((at(ADOPT + 1_000), at(ADOPT + 4_000)), (1.0, 1.0), "{format:?}: settled: compensated for exactly 960");
        for t in ADOPT + t_block..END {
            assert_eq!(at(t), clicks_a(t) + x(t as i64 - OLD as i64), "{format:?}: frame {t}: the new figure alone");
        }
    }
}

/// After the plan that settles the stage, adoptions of `plans` in turn: each followed by eight
/// blocks in which no further plan is asked for.
fn assert_no_further_plan(rig: &mut Rig, plans: &[&Session], what: &str) {
    for (k, next) in plans.iter().enumerate() {
        rig.publish(next);
        for j in 0..8 {
            rig.block();
            assert_eq!(rig.revision(), 0, "{what}: adoption {k} block {j}: no further plan is asked for");
        }
    }
}

#[test]
fn a_stage_bypassed_while_its_track_is_inactive_asks_for_no_plan_after_any_adoption() {
    let _s = serial();
    for format in FORMATS {
        let (s, a, b) = pending_session(&generator(format));
        let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), initial: Some(480), ..StageSetup::default() });
        rig.publish(&s);
        for _ in 0..8 {
            assert_eq!(rig.block(), (480, false));
        }
        // The track goes inactive (its instances kept), then its stage is bypassed while it does
        // not render: its chain never sees the bypass, the plans count nothing for the stage.
        let mut inactive = s.clone();
        inactive.track_mut(a).unwrap().inactive = true;
        assert_no_further_plan(&mut rig, &[&inactive], &format!("{format:?} inactive"));
        let mut bypassed = inactive.clone();
        bypassed.track_mut(a).unwrap().midi_effects[0].bypass = true;
        let mut renamed = bypassed.clone();
        renamed.track_mut(b).unwrap().name = "renamed".into();
        assert_no_further_plan(&mut rig, &[&bypassed, &renamed, &bypassed, &renamed], &format!("{format:?} bypassed while inactive"));
        // Active and unbypassed again: the same instance, counted and compensated.
        rig.publish(&s);
        for _ in 0..8 {
            assert_eq!(rig.block(), (480, false), "{format:?}: the kept instance counted again");
        }
        assert_eq!(rig.revision(), 0);
        assert_eq!(rig.readers.lock().unwrap().len(), 1, "{format:?}: the instance was kept throughout");
    }
}

#[test]
fn a_stage_bypassed_while_its_instrument_is_failed_asks_for_no_plan_after_any_adoption() {
    let _s = serial();
    for format in FORMATS {
        let (s, a, b) = pending_session(&generator(format));
        let setup = StageSetup { script: "NOP".into(), initial: Some(480), ..StageSetup::default() };
        let nan = Arc::clone(&setup.nan);
        let mut rig = Rig::new(format, 48_000, setup);
        rig.publish(&s);
        for _ in 0..8 {
            assert_eq!(rig.block(), (480, false));
        }
        // A's instrument writes NaN for one block: the mix takes it out until the next reset, and
        // its chain no longer runs.
        nan.store(true, Ordering::Relaxed);
        rig.block();
        nan.store(false, Ordering::Relaxed);
        for _ in 0..4 {
            rig.block();
        }
        assert_eq!(rig.revision(), 0);
        let mut bypassed = s.clone();
        bypassed.track_mut(a).unwrap().midi_effects[0].bypass = true;
        let mut renamed = bypassed.clone();
        renamed.track_mut(b).unwrap().name = "renamed".into();
        assert_no_further_plan(&mut rig, &[&bypassed, &renamed, &bypassed, &renamed], &format!("{format:?} bypassed while failed"));
    }
}

#[test]
fn a_stage_bypassed_at_zero_that_restarts_to_480_asks_for_nothing_until_un_bypassed() {
    let _s = serial();
    // VST3 only: a CLAP instance that has processed and is then bypassed can only restart through
    // the adapter's wall-clock park deadline (no block parks a bypassed stage); the eligibility this
    // test pins is the mix's, not the adapter's.
    let format = Format::Vst3;
    let (s, a, b) = pending_session(&generator(format));
    let mut rig = Rig::new(format, 48_000, StageSetup { script: "NOP".into(), pending: Some(480), ..StageSetup::default() });
    rig.publish(&s);
    for _ in 0..8 {
        assert_eq!(rig.block(), (0, false), "the stage reports 0");
    }
    assert_eq!(rig.revision(), 0);
    // Bypassed while it reports 0 (no figure changes: a Session-only plan), then restarted to 480.
    let mut bypassed = s.clone();
    bypassed.track_mut(a).unwrap().midi_effects[0].bypass = true;
    assert_no_further_plan(&mut rig, &[&bypassed], "bypassed at 0");
    assert_eq!(service(), Serviced { restarted: 1, waiting: 0, without_audio: 0 }, "restarted while bypassed");
    assert_eq!(rig.block(), (0, false));
    // The bypassed cell's new report is observed once (its figure stays current for an
    // un-bypass); the runtime's replan and every adoption after it ask for nothing.
    assert_eq!(rig.revision(), 1, "the bypassed cell's report observed");
    let mut renamed = bypassed.clone();
    renamed.track_mut(b).unwrap().name = "renamed".into();
    assert_no_further_plan(&mut rig, &[&bypassed, &renamed, &bypassed, &renamed], "bypassed at 480");
    for _ in 0..8 {
        assert_eq!(rig.block(), (0, false), "a bypassed stage reports nothing");
    }
    // Un-bypassed: 480 (a changed figure, so new tables), and nothing more asked.
    rig.publish(&s);
    for k in 0..16 {
        assert_eq!(rig.block(), (480, false), "block {k} after the un-bypass");
        assert_eq!(rig.revision(), 0, "block {k}: nothing more asked");
    }
}
