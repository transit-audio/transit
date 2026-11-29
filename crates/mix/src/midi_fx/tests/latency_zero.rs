//! A chain whose effects all report no latency plans, compensates, renders offline and plays
//! exactly as it did before MIDI effects could report one (ADR 0057, decision 7, slice P4: "P4
//! leaves every track's latency unchanged while no MIDI effect reports one").
//!
//! Three sessions, each with an instrument track and an audio track whose insert reports 64
//! samples (so delay compensation holds the instrument track back): built-in MIDI effects
//! (Transpose, Velocity, the Random Sequencer), no MIDI effects, and a hosted stage (HM2's fake
//! note plug-in echoing its input). For each, through the plan compiler and the engine: every
//! block's latency and plan status, every strip's latency and delay capacity, whether a later edit
//! of a parameter and a later added stage each brought new tables, the events the instrument
//! received with their frames and the main mix's samples, in playback and in an offline render. The values are exact (unity gains,
//! hard pans, dyadic samples, integer frames), and their digests were taken by this same test at
//! the commit before the slice; each must be unchanged.

use super::hosted_fake::Fake;
use super::*;
use crate::offline::RangeRender;
use crate::{Adoption, DeviceGeneration, InstanceSpec, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, SlotGen};
use std::sync::{Arc, Mutex};
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use transit_time::Range;

const SR: u32 = 48_000;
const BLOCK: usize = 256;
const LEN: i64 = 24_000;

/// What the instrument received: (timeline position plus offset, transport playing, event).
type Heard = Arc<Mutex<Vec<(i64, bool, PluginEvent)>>>;

/// The instrument: writes down every event, and plays 0.5 on both channels at each note-on's offset.
struct Clicks {
    pos: i64,
    playing: bool,
    heard: Heard,
    ons: Vec<u32>,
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
    fn set_transport(&mut self, t: &transit_dsp::Transport) {
        (self.pos, self.playing) = (t.samples, t.playing);
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            for &o in &self.ons {
                if let Some(x) = c.get_mut(o as usize).filter(|_| (o as usize) < frames) {
                    *x = 0.5;
                }
            }
        }
        self.ons.clear();
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.heard.lock().unwrap().push((self.pos + i64::from(offset), self.playing, *ev));
        if matches!(ev.message, Message::NoteOn { .. }) {
            self.ons.push(offset);
        }
        true
    }
}

/// An insert that passes its audio and reports 64 samples of latency.
struct Reports64;

impl Plugin for Reports64 {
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
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn latency(&self) -> usize {
        64
    }
}

fn factory(heard: Heard) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> {
    move |spec: &InstanceSpec, _| {
        let plugin: Box<dyn Plugin> = if crate::midi_fx_of_slot(spec.slot).is_some() {
            let (mut f, h) = Fake::new(BLOCK);
            f.prepare(SR as f32, BLOCK, spec.ch);
            h.lock().echo = Some(5);
            Box::new(f)
        } else if spec.id == "clap:test.reports64" {
            Box::new(Reports64)
        } else {
            Box::new(Clicks { pos: 0, playing: false, heard: Arc::clone(&heard), ons: Vec::with_capacity(256) })
        };
        Some(NewInstance { plugin, refused_state: false })
    }
}

/// The instrument track with `chain` and a clip of notes, and an audio track with two impulses and
/// the insert reporting 64; delay compensation on, both tracks hard-panned at unity.
fn session(chain: &[(&str, &[(&str, f32)])]) -> Session {
    let mut s = Session::default();
    s.edit.click = false;
    s.edit.delay_compensation = true;
    let a = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let b = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut seq = transit_midi::Sequence::default();
    for (pitch, start, length) in [(60u8, 40i64, 10i64), (64, 41, 300), (67, 200, 3), (72, 610, 40)] {
        seq.notes.push(transit_midi::Note { pitch, velocity: 100, release_velocity: 0, channel: 0, start, length });
    }
    let cid = s.new_clip_id();
    let tr = s.track_mut(a).unwrap();
    tr.instrument = Some(Insert::new("clap:test.clicks"));
    tr.mixer.pan = vec![-1.0, 1.0];
    tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "notes", 0, LEN, seq));
    for (id, params) in chain {
        let mut fx = MidiEffectSlot::new(*id);
        for (k, v) in *params {
            fx.params.insert((*k).into(), *v);
        }
        tr.midi_effects.push(fx);
    }
    let mut imp = vec![0.0f32; LEN as usize];
    imp[3_000] = 0.25;
    imp[15_000] = 0.25;
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![imp.clone(), imp] })));
    let cid = s.new_clip_id();
    let tr = s.track_mut(b).unwrap();
    tr.mixer.pan = vec![-1.0, 1.0];
    tr.mixer.inserts[0] = Some(Insert::new("clap:test.reports64"));
    tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "imp", SourceId(77), 0, 0, LEN));
    s
}

/// FNV-1a over 64-bit words.
#[derive(Clone, Copy)]
struct Digest(u64);

impl Digest {
    fn new() -> Self {
        Digest(0xcbf2_9ce4_8422_2325)
    }
    fn word(&mut self, x: u64) {
        for b in x.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

fn heard_into(d: &mut Digest, heard: &Heard) {
    let notes = heard.lock().unwrap().iter().filter(|(_, playing, e)| *playing && matches!(e.message, Message::NoteOn { .. })).count();
    assert!(notes >= 4, "the instrument heard the clip's notes: {notes}");
    for (at, playing, e) in heard.lock().unwrap().iter() {
        let (kind, key, value) = match e.message {
            Message::NoteOn { key, velocity, .. } => (1, key, velocity),
            Message::NoteOff { key, velocity, .. } => (2, key, velocity),
            Message::Control { cc, value } => (3, cc, value),
            _ => (4, 0, 0),
        };
        for x in [*at as u64, u64::from(*playing), kind, u64::from(e.channel), u64::from(key), u64::from(value), e.note_id as u64] {
            d.word(x);
        }
    }
}

/// The digests of `chain`'s session: (playback with its plan figures, offline render).
fn digests(chain: &[(&str, &[(&str, f32)])], edit: (usize, &str, f32)) -> (u64, u64) {
    let s = session(chain);
    let target = RenderTarget { device: DeviceGeneration(4), sample_rate: SR, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
    // Playback.
    let heard: Heard = Arc::default();
    let mut d = Digest::new();
    let mut mix = MixEngine::realtime(target);
    let mut comp = PlanCompiler::new(target, PlanLimits::default());
    let mut make = factory(Arc::clone(&heard));
    let first = PlanGeneration::EMPTY.checked_next().unwrap();
    let mut env = comp.compile(Arc::new(s.clone()), PlanGeneration::EMPTY, first, &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    comp.reclaim(env);
    let mut io = vec![vec![0.0; BLOCK]; 2];
    let mut pos = 0i64;
    let mut io_seen = false;
    let mut edited = s.clone();
    while pos < LEN {
        if pos == 40 * BLOCK as i64 || pos == 60 * BLOCK as i64 {
            // Later edits, and whether each brings new tables: an effect's parameter (else the
            // track's name), then a stage added to the chain (a Transpose at its end).
            let (index, id, value) = edit;
            if pos == 40 * BLOCK as i64 {
                match edited.tracks[0].midi_effects.get_mut(index) {
                    Some(fx) => _ = fx.params.insert(id.into(), value),
                    None => edited.tracks[0].name = "Renamed".into(),
                }
            } else {
                edited.tracks[0].midi_effects.push(MidiEffectSlot::new("midi_transpose"));
            }
            let mut env = comp.compile(Arc::new(edited.clone()), comp.active(), comp.active().checked_next().unwrap(), &mut make).unwrap();
            d.word(u64::from(env.plan.tables.is_some()));
            assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
            comp.reclaim(env);
        }
        mix.render_active(pos, BLOCK, &mut io);
        let st = mix.status();
        for x in [mix.latency as u64, u64::from(st.capacity_exceeded), u64::from(st.required_latency), st.raw_latency_revision] {
            d.word(x);
        }
        for strip in &mix.plan.as_deref().unwrap().tables.strips {
            d.word(strip.latency as u64);
            d.word(strip.tap.len as u64);
        }
        for c in &io {
            c.iter().for_each(|x| d.word(u64::from(x.to_bits())));
            io_seen |= c.contains(&0.5);
        }
        pos += BLOCK as i64;
    }
    assert_eq!(mix.latency, 64, "the audio track's insert holds the instrument track back");
    assert!(io_seen, "the main mix played the clicks");
    heard_into(&mut d, &heard);
    let live = d.0;
    // The offline render.
    let heard: Heard = Arc::default();
    let mut d = Digest::new();
    let mut make = factory(Arc::clone(&heard));
    let mut render = RangeRender::build_with(&s, None, Range::new(0, LEN), BLOCK, None, &mut make).unwrap();
    while let Some((chunk, n)) = render.next_block() {
        for c in chunk {
            c.iter().take(n).for_each(|x| d.word(u64::from(x.to_bits())));
        }
    }
    heard_into(&mut d, &heard);
    (live, d.0)
}

#[test]
fn chains_that_report_no_latency_plan_and_render_exactly_as_before() {
    let builtins: &[(&str, &[(&str, f32)])] =
        &[("midi_transpose", &[("semitones", 7.0)]), ("midi_velocity", &[("scale", 50.0)]), ("random_sequencer", &[])];
    let got =
        [digests(builtins, (1, "scale", 75.0)), digests(&[], (usize::MAX, "", 0.0)), digests(&[("clap:test.notes", &[])], (usize::MAX, "", 0.0))];
    // Taken by this test at the commit before the slice (be821462).
    let before = [
        (1_449_033_483_116_784_446, 17_526_386_894_213_093_555),
        (16_244_192_548_878_869_878, 1_939_395_319_251_888_869),
        (10_124_780_621_840_888_741, 9_418_666_225_813_592_642),
    ];
    assert_eq!(got, before, "built-in MIDI effects, no MIDI effects, a hosted stage: (playback, offline)");
}

/// ADR 0064 HM6: bypassing and un-bypassing a hosted stage that reports no latency change no
/// figure, so each plan stays Session-only (no new tables), as before the slice. Checked with this
/// same test at the slice's base (23578ae8).
#[test]
fn a_hosted_stage_reporting_none_bypassed_and_un_bypassed_keeps_session_only_plans() {
    let s = session(&[("clap:test.notes", &[])]);
    let target = RenderTarget { device: DeviceGeneration(4), sample_rate: SR, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
    let mut mix = MixEngine::realtime(target);
    let mut comp = PlanCompiler::new(target, PlanLimits::default());
    let mut make = factory(Arc::default());
    let mut io = vec![vec![0.0; BLOCK]; 2];
    let mut pos = 0i64;
    let mut tables = Vec::new();
    let mut bypassed = s.clone();
    bypassed.tracks[0].midi_effects[0].bypass = true;
    for next in [&s, &bypassed, &s, &bypassed, &s] {
        let mut env = comp.compile(Arc::new(next.clone()), comp.active(), comp.active().checked_next().unwrap(), &mut make).unwrap();
        tables.push(env.plan.tables.is_some());
        assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
        comp.reclaim(env);
        for _ in 0..8 {
            mix.render_active(pos, BLOCK, &mut io);
            pos += BLOCK as i64;
        }
        assert_eq!(mix.status().raw_latency_revision, 0);
    }
    assert_eq!(tables, [true, false, false, false, false], "the first plan builds tables; each bypass and un-bypass is Session-only");
}
