//! ADR 0069 installment U1b: controller state at the punch edges (section 4.3, S1 to S3), placed
//! through the recording path and then heard through the mix: a fake instrument logs every
//! message it receives with its session sample, and the state per kind at a position is compared
//! with the state the player performed (or the old material's, outside the take). At 120 BPM and
//! 48 kHz a tick is 25 samples.
#![allow(clippy::unwrap_used)]

use crate::Engine;
use crate::io::{MidiPass, Recording, place_pass};
use crate::midi_take::{Held, Msg, RecEvent};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{Clip, ClipContent, ClipId, Insert, Session, TrackId};
use transit_time::Samples;

const TICK: i64 = 25;

// ---- the ears: what playback sends the instrument ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    On(u8),
    Off(u8),
    Msg([u8; 3]),
}

type Log = Arc<Mutex<Vec<(i64, Heard)>>>;

/// An instrument that logs every note and message at its frame, stable by offset in a block.
struct Ears {
    inner: Box<dyn transit_dsp::Plugin>,
    log: Log,
    pending: Vec<(usize, Heard)>,
    rendered: i64,
}

impl transit_dsp::Plugin for Ears {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.pending.sort_by_key(|(o, _)| *o);
        let mut log = self.log.lock().unwrap();
        for (o, h) in self.pending.drain(..) {
            log.push((self.rendered + o as i64, h));
        }
        self.rendered += frames as i64;
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, _velocity: u8) {
        self.pending.push((offset, Heard::On(note)));
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.pending.push((offset, Heard::Off(note)));
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.pending.push((offset, Heard::Msg(msg)));
    }
}

/// Plays `s` from `from` to `to` in blocks of `block`: every message the instrument on `t` heard,
/// at its session sample, without the reset-all-controllers the start sends.
fn hear(s: &Session, t: TrackId, from: i64, to: i64, block: usize) -> Vec<(i64, Heard)> {
    use transit_mix::{DeviceGeneration, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget};
    let log: Log = Arc::default();
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: block as u32, out_channels: 0, in_channels: 0 };
    let mut eng = MixEngine::realtime(target);
    let mut comp = PlanCompiler::new(target, PlanLimits::default());
    let mut ears = Some(Ears { inner: transit_dsp::create("gain").unwrap(), log: Arc::clone(&log), pending: Vec::with_capacity(4096), rendered: 0 });
    let mut make = |spec: &transit_mix::InstanceSpec, _: transit_mix::SlotGen| {
        (spec.track == t && spec.slot == transit_mix::INSTRUMENT_SLOT)
            .then(|| ears.take())
            .flatten()
            .map(|e| NewInstance { plugin: Box::new(e), refused_state: false })
    };
    let mut env = comp.compile(Arc::new(s.clone()), comp.active(), PlanGeneration::from_raw(1), &mut make).unwrap();
    assert_eq!(eng.adopt_plan(&mut env), transit_mix::Adoption::Adopted);
    comp.reclaim(env);
    let mut out = vec![vec![0.0f32; block]; eng.main_channels().max(2)];
    let mut pos = from;
    while pos < to {
        eng.render_active(pos, block, &mut out);
        pos += block as i64;
    }
    let got = log.lock().unwrap().clone();
    got.into_iter().map(|(f, h)| (from + f, h)).filter(|(_, h)| *h != Heard::Msg([0xB0, 121, 0])).collect()
}

/// The controller state the instrument holds once it has heard everything up to and including
/// sample `at`: the last value per (status, controller) heard, pedals included.
fn state(heard: &[(i64, Heard)], at: i64) -> BTreeMap<(u8, u8), u8> {
    let mut s = BTreeMap::new();
    for (_, h) in heard.iter().filter(|(f, _)| *f <= at) {
        if let Heard::Msg([status, a, b]) = *h {
            match status & 0xF0 {
                0xB0 => s.insert((0xB0, a), b),
                0xE0 => s.insert((0xE0, 0), b),
                0xC0 => s.insert((0xC0, 0), a),
                0xD0 => s.insert((0xD0, 0), a),
                _ => None,
            };
        }
    }
    s
}

fn pedal_at(heard: &[(i64, Heard)], at: i64) -> u8 {
    state(heard, at).get(&(0xB0, 64)).copied().unwrap_or(0)
}

// ---- the session and the pass ----

/// An instrument track with the fake instrument.
fn engine() -> (Engine, TrackId) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    e.session_mut().track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears"));
    (e, t)
}

fn cc(tick: i64, cc: u8, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(cc), value }
}

/// An existing clip at `[start, start + length)` with `notes` and `ctrls`, placed directly.
fn old_clip(e: &mut Engine, t: TrackId, start: i64, length: i64, notes: Vec<Note>, ctrls: Vec<CtrlEvent>) -> ClipId {
    let s = e.session_mut();
    let id = s.new_clip_id();
    let mut seq = Sequence { notes, ctrls };
    seq.sort();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "old", start, length, seq));
    s.track_mut(t).unwrap().playlist_mut().unwrap().sort();
    id
}

fn ev(t: TrackId, offset: i64, msg: Msg) -> RecEvent {
    RecEvent { track: t, channel: 0, offset, msg }
}

fn on(t: TrackId, offset: i64, pitch: u8) -> RecEvent {
    ev(t, offset, Msg::NoteOn { pitch, velocity: 90 })
}

fn off(t: TrackId, offset: i64, pitch: u8) -> RecEvent {
    ev(t, offset, Msg::NoteOff { pitch, velocity: 0 })
}

fn held(t: TrackId, order: u64, msg: Msg) -> Held {
    Held { track: t, channel: 0, msg, order }
}

/// A punch-in while playing latched at `b` and punched out at `e` (`e - b` since the latch).
fn punch(b: Samples, e: Samples) -> Recording {
    Recording { rate: 48_000, count_in: Some(0), end: Some(e - b), punch_in: true, ..Recording::new(b) }
}

/// Places the pass as the host does: one "Record" undo step.
fn record(e: &mut Engine, plan: &Recording, events: &[RecEvent], snapshot: &[Held]) -> Vec<ClipId> {
    let stop = plan.end.unwrap_or(0);
    let placed = place_pass(e, plan, Vec::new(), false, Some(MidiPass { plan, events, stop, wrap: None, held: snapshot }));
    match placed.midi {
        crate::io::MidiOutcome::Placed(ids) => ids,
        other => panic!("not placed: {other:?}"),
    }
}

fn ctrls(e: &Engine, id: ClipId) -> Vec<CtrlEvent> {
    let clip = e.session().find_clip(id).unwrap().1;
    let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
    sequence.ctrls.clone()
}

// ---- S1 and S2: the entry ----

/// The pedal held from before Record: the take starts with it down, so the notes played inside
/// sustain as they were played. Base: no pedal-down in the take. Control: `entry` not called in
/// `midi_take::prepare`.
#[test]
fn punch_snapshot_carries_a_pedal_held_before_record() {
    let (mut e, t) = engine();
    let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 127 })];
    let ids = record(&mut e, &punch(48_000, 96_000), &[on(t, 12_000, 60), off(t, 13_000, 60)], &snapshot);
    assert_eq!(ctrls(&e, ids[0]).first(), Some(&cc(0, 64, 127)), "a pedal-down at the take's first tick");
    let heard = hear(e.session(), t, 0, 120_000, 256);
    assert_eq!(pedal_at(&heard, 59_999), 127, "held while the note is played");
    assert_eq!(pedal_at(&heard, 61_000), 127, "and while it rings after its key is released");
    assert_eq!(pedal_at(&heard, 96_000), 0, "the take's clip end releases it");
}

/// An old clip holds the pedal at 127; the live input pressed 100 and released before `b`: the
/// table keeps the live input's own values, so its last is up and no entry pedal is written.
/// Base: (with a combined maximum) an entry pedal at 127. Control: `entry` keeping the highest
/// value instead of the last.
#[test]
fn punch_snapshot_keeps_the_live_holder_value_not_the_combined_maximum() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 24_000, vec![], vec![cc(0, 64, 127)]);
    let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 100 })];
    let events = [ev(t, -10, Msg::Cc { cc: 64, value: 0 }), on(t, 1_000, 62), off(t, 2_000, 62)];
    let ids = record(&mut e, &punch(48_000, 72_000), &events, &snapshot);
    assert!(!ctrls(&e, ids[0]).iter().any(|c| c.kind == CtrlKind::Cc(64)), "{:?}", ctrls(&e, ids[0]));
}

/// ADR 0071 C1: the entry events precede the first note at `b`, also a note played on `b` itself.
/// Control: the entry events appended after the take's own instead of before.
#[test]
fn punch_entry_events_precede_the_first_note_at_b() {
    let (mut e, t) = engine();
    let snapshot = [held(t, 1, Msg::Cc { cc: 1, value: 40 }), held(t, 2, Msg::PitchBend { value: 8_192 + 300 }), held(t, 3, Msg::Cc { cc: 64, value: 127 })];
    record(&mut e, &punch(48_000, 72_000), &[on(t, 0, 60), off(t, 6_000, 60)], &snapshot);
    let heard = hear(e.session(), t, 0, 72_000, 512);
    let at: Vec<Heard> = heard.iter().filter(|(f, _)| *f == 48_000).map(|(_, h)| *h).collect();
    assert_eq!(at.last(), Some(&Heard::On(60)), "{at:?}");
    assert!(at.contains(&Heard::Msg([0xB0, 64, 127])) && at.contains(&Heard::Msg([0xB0, 1, 40])) && at.contains(&Heard::Msg([0xE0, 44, 66])), "{at:?}");
}

/// A recording from a stop has no punch edge: nothing of the snapshot is placed, and no
/// controller-only clip appears, also when the device runs at 96 kHz under a 48 kHz session (a
/// timed event one frame early would have become offset 0). Control: `edge` true for every pass.
#[test]
fn a_recording_from_stopped_places_nothing_from_the_snapshot_with_a_96k_device_and_a_48k_session() {
    let (mut e, t) = engine();
    let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::Cc { cc: 1, value: 90 })];
    let plan = Recording { rate: 96_000, count_in: Some(0), end: Some(24_000), ..Recording::new(0) };
    let placed = place_pass(&mut e, &plan, Vec::new(), false, Some(MidiPass { plan: &plan, events: &[], stop: 24_000, wrap: None, held: &snapshot }));
    assert_eq!(placed.midi, crate::io::MidiOutcome::Empty, "no clip of controllers only");
    let ids = record(&mut e, &plan, &[on(t, 100, 60), off(t, 200, 60)], &snapshot);
    assert!(ctrls(&e, ids[0]).is_empty(), "{:?}", ctrls(&e, ids[0]));
}

/// No parameter-number or channel mode controller is written at an edge, whatever the snapshot
/// holds. Control: `carried` true for every controller.
#[test]
fn punch_writes_no_parameter_number_controller_at_an_edge() {
    let (mut e, t) = engine();
    let snapshot: Vec<Held> = [6u8, 38, 96, 101, 120, 123, 7].iter().enumerate().map(|(k, &n)| held(t, k as u64 + 1, Msg::Cc { cc: n, value: 50 })).collect();
    let ids = record(&mut e, &punch(48_000, 72_000), &[on(t, 0, 60), off(t, 100, 60)], &snapshot);
    assert_eq!(ctrls(&e, ids[0]), vec![cc(0, 7, 50)]);
}

/// Crash recovery places the same controller state: the journal carries the snapshot record and
/// `punch_in`. Control: `read_pass` dropping the snapshot.
#[test]
fn recovered_punch_places_the_same_controller_state() {
    use crate::midi_journal::{Header, Latch, Record, Writer, recover};
    let (mut e, t) = engine();
    let snapshot = vec![held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::Cc { cc: 1, value: 33 })];
    let plan = Recording { end: None, ..punch(48_000, 72_000) };
    let latch = Latch { output_frame: 1_000, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let header = Header::new(latch, &plan, None, vec![t]);
    let path = transit_test_support::TestDir::file("punch-recover", "midijournal");
    let mut writer = Writer::new(path.to_path_buf());
    writer.snapshot(&header, &snapshot).unwrap();
    let records = [
        Record { frame: 2_000, track: t, channel: 0, approximate: false, msg: Msg::NoteOn { pitch: 60, velocity: 90 } },
        Record { frame: 3_000, track: t, channel: 0, approximate: false, msg: Msg::NoteOff { pitch: 60, velocity: 0 } },
    ];
    writer.append(&header, &records, records.len()).unwrap();
    writer.flush().unwrap();
    let ids = recover(&mut e, &path).unwrap();
    writer.discard();
    let first: Vec<CtrlEvent> = ctrls(&e, ids[0]).into_iter().filter(|c| c.tick == 0).collect();
    assert_eq!(first, vec![cc(0, 64, 127), cc(0, 1, 33)]);
}

#[test]
fn ticks_are_25_samples_here() {
    let s = Session::default();
    assert_eq!(s.tempo.tick_to_samples(1, s.sample_rate), TICK);
}
