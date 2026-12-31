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
    let mut seq = Sequence { notes: notes.into(), ctrls };
    seq.sort();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "old", start, length, seq));
    s.track_mut(t).unwrap().playlist_mut().unwrap().sort();
    id
}

fn note(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }
}

fn ev(t: TrackId, offset: i64, msg: Msg) -> RecEvent {
    RecEvent { track: t, channel: 0, offset, tempo_shift: 0, msg }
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
    let placed =
        place_pass(e, plan, Vec::new(), false, Some(MidiPass { shifts: Default::default(), plan, events, stop, wrap: None, held: snapshot }));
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
    let snapshot =
        [held(t, 1, Msg::Cc { cc: 1, value: 40 }), held(t, 2, Msg::PitchBend { value: 8_192 + 300 }), held(t, 3, Msg::Cc { cc: 64, value: 127 })];
    record(&mut e, &punch(48_000, 72_000), &[on(t, 0, 60), off(t, 6_000, 60)], &snapshot);
    let heard = hear(e.session(), t, 0, 72_000, 512);
    let at: Vec<Heard> = heard.iter().filter(|(f, _)| *f == 48_000).map(|(_, h)| *h).collect();
    assert_eq!(at.last(), Some(&Heard::On(60)), "{at:?}");
    assert!(
        at.contains(&Heard::Msg([0xB0, 64, 127])) && at.contains(&Heard::Msg([0xB0, 1, 40])) && at.contains(&Heard::Msg([0xE0, 44, 66])),
        "{at:?}"
    );
}

/// A recording from a stop has no punch edge: nothing of the snapshot is placed, and no
/// controller-only clip appears, also when the device runs at 96 kHz under a 48 kHz session (a
/// timed event one frame early would have become offset 0). Control: `edge` true for every pass.
#[test]
fn a_recording_from_stopped_places_nothing_from_the_snapshot_with_a_96k_device_and_a_48k_session() {
    let (mut e, t) = engine();
    let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::Cc { cc: 1, value: 90 })];
    let plan = Recording { rate: 96_000, count_in: Some(0), end: Some(24_000), ..Recording::new(0) };
    let placed = place_pass(
        &mut e,
        &plan,
        Vec::new(),
        false,
        Some(MidiPass { shifts: Default::default(), plan: &plan, events: &[], stop: 24_000, wrap: None, held: &snapshot }),
    );
    assert_eq!(placed.midi, crate::io::MidiOutcome::Empty, "no clip of controllers only");
    let ids = record(&mut e, &plan, &[on(t, 100, 60), off(t, 200, 60)], &snapshot);
    assert!(ctrls(&e, ids[0]).is_empty(), "{:?}", ctrls(&e, ids[0]));
}

/// No parameter-number or channel mode controller is written at an edge, whatever the snapshot
/// holds. Control: `carried` true for every controller.
#[test]
fn punch_writes_no_parameter_number_controller_at_an_edge() {
    let (mut e, t) = engine();
    let snapshot: Vec<Held> =
        [6u8, 38, 96, 101, 120, 123, 7].iter().enumerate().map(|(k, &n)| held(t, k as u64 + 1, Msg::Cc { cc: n, value: 50 })).collect();
    let ids = record(&mut e, &punch(48_000, 72_000), &[on(t, 0, 60), off(t, 100, 60)], &snapshot);
    assert_eq!(ctrls(&e, ids[0]), vec![cc(0, 7, 50)]);
}

/// Record pressed while a loop plays, sustain and a bend held from before (the review's N2): the
/// first lap starts with the pedal down and the bend where it was, ahead of its first note; the
/// second lap is as before (no entry events: a later lap's entry is U3's, S4). Both shapes of a
/// cycle punch-in: pressed inside the loop (laps cut at the loop's wraps) and pressed on the loop
/// start (laps of the loop's length). Base: the loop-start shape's first lap had no entry.
/// Control: `edge` returning `None` for every pass with laps.
#[test]
fn a_cycle_punch_in_starts_its_first_lap_with_the_held_pedal_and_bend_and_leaves_later_laps_alone() {
    const L: i64 = 96_000;
    let cycle = transit_time::Range::new(0, L);
    for latch in [48_000, 0] {
        let (mut e, t) = engine();
        let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::PitchBend { value: 8_192 + 300 })];
        let pass = (latch == 0).then_some(L);
        let first = L - latch;
        let plan = Recording { pass, cycle: Some(cycle), end: None, ..punch(latch, latch + 1) };
        // One note in the first lap, one in the second; the pass stops inside the second lap.
        let events = [on(t, 2_000, 60), off(t, 3_000, 60), on(t, first + 10_000, 62), off(t, first + 11_000, 62)];
        let stop = first + 20_000;
        let placed = place_pass(
            &mut e,
            &plan,
            Vec::new(),
            false,
            Some(MidiPass { shifts: Default::default(), plan: &plan, events: &events, stop, wrap: Some(cycle), held: &snapshot }),
        );
        let crate::io::MidiOutcome::Placed(ids) = placed.midi else { panic!("not placed: {:?}", placed.midi) };
        // Laps after the first go on playlists of their own: looked up on every playlist.
        let lap = |pitch: u8| {
            e.session()
                .all_clips()
                .filter(|c| ids.contains(&c.id))
                .find_map(|c| match &c.content {
                    ClipContent::Midi { sequence } if sequence.notes.iter().any(|n| n.pitch == pitch) => Some((c.id, sequence.ctrls.clone())),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("latch {latch}: no lap holds pitch {pitch}"))
        };
        let ((lap0, first_ctrls), (lap1, second_ctrls)) = (lap(60), lap(62));
        assert_ne!(lap0, lap1, "latch {latch}: two laps");
        let at_b: Vec<CtrlEvent> = first_ctrls.into_iter().filter(|c| c.tick == 0).collect();
        let bend = CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::PitchBend, value: 300 };
        assert_eq!(at_b, vec![cc(0, 64, 127), bend], "latch {latch}: the first lap starts with the pedal and the bend");
        assert!(second_ctrls.is_empty(), "latch {latch}: the second lap as before: {second_ctrls:?}");
    }
}

// ---- S3: the exit ----

/// The worked example of section 4.3: old clip `[0, 192000)` holding its pedal from 24,000 to
/// 144,000, an earlier clip setting modulation 90 at 0, a second clip at `[60000, 64000)` so the
/// take is a clip of its own; the player holds the pedal from before, moves the wheel to 20 in the
/// lead-in, plays a note from 60,000 to 70,000 and releases the pedal at 80,000; punch-in at
/// 48,000, punch-out at 96,000. Played from 0, from 72,000 and from 120,000, the old material
/// sustains from 96,000 to 144,000 with modulation 90. Control: `exit` not called for a clip of
/// its own.
#[test]
fn punch_controller_state_matches_the_performance_from_before_inside_and_after_the_range() {
    let (mut e, t) = engine();
    // The earlier clip writes modulation 90 at -24,000 (its tick 1,920 would be its end, hidden).
    old_clip(&mut e, t, -48_000, 48_000, vec![], vec![cc(960, 1, 90)]);
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 3_000, 2_000)], vec![cc(960, 64, 127), cc(5_760, 64, 0)]);
    old_clip(&mut e, t, 60_000, 4_000, vec![note(50, 0, 40)], vec![]);
    let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::Cc { cc: 1, value: 20 })];
    let events = [on(t, 12_000, 72), off(t, 22_000, 72), ev(t, 32_000, Msg::Cc { cc: 64, value: 0 })];
    record(&mut e, &punch(48_000, 96_000), &events, &snapshot);
    let full = hear(e.session(), t, 0, 160_000, 256);
    let expect = |heard: &[(i64, Heard)], at: i64, pedal: u8, modulation: u8, why: &str| {
        let s = state(heard, at);
        assert_eq!((s.get(&(0xB0, 64)).copied().unwrap_or(0), s.get(&(0xB0, 1)).copied()), (pedal, Some(modulation)), "{why} at {at}");
    };
    expect(&full, 47_999, 127, 90, "the old material before the punch");
    expect(&full, 48_000, 127, 20, "the player's state at b");
    expect(&full, 75_000, 127, 20, "inside, as played");
    expect(&full, 80_000, 0, 20, "the player's pedal-up");
    expect(&full, 96_000, 127, 90, "the old material resumes");
    expect(&full, 143_999, 127, 90, "sustained to the old pedal-up");
    expect(&full, 144_000, 0, 90, "the old pedal-up");
    for from in [72_000, 120_000] {
        let part = hear(e.session(), t, from, 160_000, 256);
        if from == 120_000 {
            expect(&part, 120_000, 127, 90, "played from after e (the chase)");
        } else {
            expect(&part, 96_000, 127, 90, "played from inside");
        }
        expect(&part, 144_000, 0, 90, "the old pedal-up");
    }
}

/// The worked example's modulation, alone: the old value comes from an earlier clip, the clip
/// under the punch never wrote one. Control: `state_at` reading only the clip under the punch.
#[test]
fn punch_restores_modulation_inherited_from_an_earlier_clip() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 24_000, vec![], vec![cc(0, 1, 90)]);
    old_clip(&mut e, t, 24_000, 120_000, vec![note(48, 0, 40)], vec![]);
    let ids = record(&mut e, &punch(48_000, 96_000), &[ev(t, 1_000, Msg::Cc { cc: 1, value: 20 }), on(t, 2_000, 60), off(t, 3_000, 60)], &[]);
    let heard = hear(e.session(), t, 0, 120_000, 256);
    assert_eq!(state(&heard, 60_000).get(&(0xB0, 1)), Some(&20));
    assert_eq!(state(&heard, 96_000).get(&(0xB0, 1)), Some(&90), "{:?}", ctrls(&e, ids[0]));
}

/// A merged take presses the pedal and the old clip has no pedal event: released at `e`
/// (example 1). Control: the pedal branch of `restores` skipped.
#[test]
fn punch_releases_a_new_merged_pedal_with_no_old_pedal_event() {
    let (mut e, t) = engine();
    let id = old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 960)], vec![]);
    let ids = record(&mut e, &punch(48_000, 96_000), &[ev(t, 12_000, Msg::Cc { cc: 64, value: 127 }), on(t, 24_000, 67)], &[]);
    assert_eq!(ids, vec![id], "merged");
    let heard = hear(e.session(), t, 0, 120_000, 256);
    assert_eq!(pedal_at(&heard, 95_999), 127);
    assert_eq!(pedal_at(&heard, 96_000), 0);
}

/// An old clip's held pedal, which the split at `b` released, is pressed again at `e` though the
/// player never touched sustain. Control: `exit`'s target search skipped for a clip of its own.
#[test]
fn punch_restores_an_old_held_pedal_the_player_never_touched() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 64, 127), cc(7_000, 64, 0)]);
    old_clip(&mut e, t, 60_000, 4_000, vec![note(50, 0, 40)], vec![]);
    record(&mut e, &punch(48_000, 96_000), &[on(t, 2_000, 60), off(t, 3_000, 60)], &[]);
    let heard = hear(e.session(), t, 0, 192_000, 256);
    assert_eq!(pedal_at(&heard, 50_000), 0, "the player's state inside: up");
    assert_eq!(pedal_at(&heard, 96_000), 127, "the old pedal again from e");
    assert_eq!(pedal_at(&heard, 175_000), 0, "until its own pedal-up (tick 7,000)");
}

/// No pedal is left held after the take's range by anything the take wrote. Control: the
/// merged-down, own-up restore skipped.
#[test]
fn punch_leaves_no_pedal_held_after_the_range() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![]);
    let snapshot =
        [held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::Cc { cc: 66, value: 127 }), held(t, 3, Msg::Cc { cc: 67, value: 127 })];
    record(&mut e, &punch(48_000, 96_000), &[on(t, 2_000, 60), off(t, 3_000, 60)], &snapshot);
    let heard = hear(e.session(), t, 0, 192_000, 256);
    let s = state(&heard, 96_000);
    for n in [64, 66, 67] {
        assert_eq!(s.get(&(0xB0, n)).copied().unwrap_or(0), 0, "CC {n} up after the range");
    }
}

/// `e` = 96,010 at 120 BPM: a clip of its own releases its pedal at 96,010 and the old pedal is
/// restored at 96,025 (the next tick); merged, the punched pedal rings at most one tick past `e`.
/// Control: pedal restores at the nearest tick instead of the first at or after `e`.
#[test]
fn punch_off_grid_end_restores_the_pedal_at_the_next_tick_after_the_take_release() {
    for merged in [false, true] {
        let (mut e, t) = engine();
        old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 64, 127), cc(7_000, 64, 0)]);
        if !merged {
            old_clip(&mut e, t, 60_000, 4_000, vec![note(50, 0, 40)], vec![]);
        }
        let events = [ev(t, 1_000, Msg::Cc { cc: 64, value: 0 }), on(t, 2_000, 60), ev(t, 3_000, Msg::Cc { cc: 64, value: 127 }), off(t, 4_000, 60)];
        record(&mut e, &punch(48_000, 96_010), &events, &[]);
        let heard = hear(e.session(), t, 0, 120_000, 1);
        let pedals: Vec<(i64, Heard)> =
            heard.iter().filter(|(f, h)| (95_990..96_050).contains(f) && matches!(h, Heard::Msg([0xB0, 64, _]))).copied().collect();
        if merged {
            assert_eq!(pedals, vec![], "merged: old and new both down, nothing restored");
        } else {
            assert_eq!(pedals, vec![(96_010, Heard::Msg([0xB0, 64, 0])), (96_025, Heard::Msg([0xB0, 64, 127]))]);
        }
    }
}

/// An old note at tick 3,840 attacks at 96,000 with the old program and bend although `e` is
/// 96,010. Control: non-pedal restores at the first tick at or after `e`.
#[test]
fn punch_restores_program_and_bend_before_a_resumed_old_note_at_an_off_grid_end() {
    let (mut e, t) = engine();
    let bend = CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::PitchBend, value: 500 };
    let program = CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Program, value: 9 };
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 3_840, 40)], vec![program, bend]);
    old_clip(&mut e, t, 60_000, 4_000, vec![note(50, 0, 40)], vec![]);
    let events = [ev(t, 0, Msg::Program { program: 3 }), ev(t, 0, Msg::PitchBend { value: 8_192 }), on(t, 1_000, 60), off(t, 2_000, 60)];
    record(&mut e, &punch(48_000, 96_010), &events, &[]);
    let heard = hear(e.session(), t, 0, 100_000, 97);
    let at: Vec<Heard> = heard.iter().filter(|(f, _)| *f == 96_000).map(|(_, h)| *h).collect();
    let note_at = at.iter().position(|h| *h == Heard::On(48)).unwrap();
    let program_at = at.iter().position(|h| *h == Heard::Msg([0xC0, 9, 0])).unwrap();
    let bend_at = at.iter().position(|h| *h == Heard::Msg([0xE0, (8_692 & 127) as u8, (8_692 >> 7) as u8])).unwrap();
    assert!(program_at < note_at && bend_at < note_at, "{at:?}");
}

/// Bank select and program are one group: a take that changed only the bank still restores the
/// old bank and program, bank first. Control: the group loop skipped.
#[test]
fn punch_restores_bank_and_program_together() {
    let (mut e, t) = engine();
    let program = CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Program, value: 9 };
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 0, 1), cc(0, 32, 2), program]);
    let ids = record(&mut e, &punch(48_000, 96_000), &[ev(t, 0, Msg::Cc { cc: 0, value: 5 }), on(t, 1_000, 60), off(t, 2_000, 60)], &[]);
    let at_e: Vec<(CtrlKind, i32)> = ctrls(&e, ids[0]).iter().filter(|c| c.tick == 3_840).map(|c| (c.kind, c.value)).collect();
    assert_eq!(at_e, vec![(CtrlKind::Cc(0), 1), (CtrlKind::Cc(32), 2), (CtrlKind::Program, 9)]);
}

/// Restores follow channel resolution: old bend +100 on channel 1 then +200 on channel 2, the
/// take's +300 on channel 1; the internal instrument hears every channel as one, so it hears +200
/// after `e`. Control: `destination` returning the recorded channel.
#[test]
fn punch_restore_follows_channel_resolution() {
    let (mut e, t) = engine();
    let bend = |tick, channel, value| CtrlEvent { tick, channel, kind: CtrlKind::PitchBend, value };
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![bend(0, 0, 100), bend(10, 1, 200)]);
    let ids = record(&mut e, &punch(48_000, 96_000), &[ev(t, 0, Msg::PitchBend { value: 8_192 + 300 }), on(t, 1_000, 60), off(t, 2_000, 60)], &[]);
    let heard = hear(e.session(), t, 0, 100_000, 256);
    let b = 8_192 + 200;
    assert_eq!(state(&heard, 96_000).get(&(0xE0, 0)), Some(&((b >> 7) as u8)), "{:?}", ctrls(&e, ids[0]));
    let restore: Vec<CtrlEvent> = ctrls(&e, ids[0]).into_iter().filter(|c| c.tick == 3_840 && c.kind == CtrlKind::PitchBend).collect();
    assert_eq!(restore.iter().map(|c| (c.channel, c.value)).collect::<Vec<_>>(), vec![(1, 200)], "on the channel of the old write");
}

/// A half-pedal value is restored as written. Control: restore the pedal at 127.
#[test]
fn punch_half_pedal_value_is_restored_as_written() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 64, 90)]);
    let ids = record(&mut e, &punch(48_000, 96_000), &[ev(t, 100, Msg::Cc { cc: 64, value: 0 }), on(t, 1_000, 60), off(t, 2_000, 60)], &[]);
    assert!(ctrls(&e, ids[0]).contains(&cc(3_840, 64, 90)), "{:?}", ctrls(&e, ids[0]));
}

/// Several restores at one tick keep the order of the writes they stand for. Control: restores
/// in kind order.
#[test]
fn punch_restored_values_at_one_tick_keep_their_write_order() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 74, 10), cc(5, 1, 20), cc(9, 11, 30)]);
    let events = [
        ev(t, 0, Msg::Cc { cc: 1, value: 0 }),
        ev(t, 0, Msg::Cc { cc: 11, value: 0 }),
        ev(t, 0, Msg::Cc { cc: 74, value: 0 }),
        on(t, 100, 60),
        off(t, 200, 60),
    ];
    let ids = record(&mut e, &punch(48_000, 96_000), &events, &[]);
    let at_e: Vec<u8> =
        ctrls(&e, ids[0]).iter().filter(|c| c.tick == 3_840).filter_map(|c| if let CtrlKind::Cc(n) = c.kind { Some(n) } else { None }).collect();
    assert_eq!(at_e, vec![74, 1, 11]);
}

/// The state heard is the same at every block size. Control: none needed beyond the others (the
/// edges are events on the tick grid; this guards the render path).
#[test]
fn punch_controller_state_is_identical_at_block_sizes_1_32_97_512_1024() {
    let (mut e, t) = engine();
    old_clip(&mut e, t, 0, 192_000, vec![note(48, 3_840, 40)], vec![cc(0, 64, 127), cc(0, 1, 90)]);
    old_clip(&mut e, t, 60_000, 4_000, vec![note(50, 0, 40)], vec![]);
    let snapshot = [held(t, 1, Msg::Cc { cc: 1, value: 20 })];
    record(&mut e, &punch(48_000, 96_010), &[on(t, 2_000, 60), off(t, 3_000, 60)], &snapshot);
    let reference = hear(e.session(), t, 0, 110_000, 1);
    for block in [32, 97, 512, 1024] {
        let heard = hear(e.session(), t, 0, 110_000, block);
        let cut = |h: &[(i64, Heard)]| h.iter().filter(|(f, _)| *f < 109_000).copied().collect::<Vec<_>>();
        assert_eq!(cut(&heard), cut(&reference), "block {block}");
    }
}

/// One undo step takes the take and every edge event away. Control: the restore written outside
/// the pass's undo step (none today: `exit` runs inside `commit`).
#[test]
fn punch_undo_removes_the_take_and_its_edge_events_in_one_step() {
    let (mut e, t) = engine();
    let id = old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 64, 127)]);
    let before = e.session().find_clip(id).unwrap().1.clone();
    let snapshot = [held(t, 1, Msg::Cc { cc: 1, value: 20 })];
    record(&mut e, &punch(48_000, 96_000), &[ev(t, 0, Msg::Cc { cc: 64, value: 0 }), on(t, 1_000, 60), off(t, 2_000, 60)], &snapshot);
    assert_ne!(e.session().find_clip(id).unwrap().1, &before);
    e.undo();
    assert_eq!(e.session().find_clip(id).unwrap().1, &before);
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
        Record {
            frame: 2_000,
            track: t,
            channel: 0,
            approximate: false,
            msg: Msg::NoteOn { pitch: 60, velocity: 90 },
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
        },
        Record {
            frame: 3_000,
            track: t,
            channel: 0,
            approximate: false,
            msg: Msg::NoteOff { pitch: 60, velocity: 0 },
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
        },
    ];
    writer.append(&header, &records, records.len()).unwrap();
    writer.flush().unwrap();
    let ids = recover(&mut e, &path).unwrap();
    writer.discard();
    let first: Vec<CtrlEvent> = ctrls(&e, ids[0]).into_iter().filter(|c| c.tick == 0).collect();
    assert_eq!(first, vec![cc(0, 64, 127), cc(0, 1, 33)]);
}

// ---- U1's pedal rule at the effective end, kept through S3 ----

/// The clip's sustain events: (tick, value).
fn sustain(e: &Engine, id: ClipId) -> Vec<(i64, i32)> {
    ctrls(e, id).iter().filter(|c| c.kind == CtrlKind::Cc(64)).map(|c| (c.tick, c.value)).collect()
}

/// The existing clip `[0, 192,000)` with one note and the pedal events `pedals` (sample, value).
fn existing(e: &mut Engine, t: TrackId, pedals: &[(i64, i32)]) -> ClipId {
    old_clip(e, t, 0, 192_000, vec![note(48, 480, 960)], pedals.iter().map(|&(at, v)| cc(at / TICK, 64, v)).collect())
}

/// Example 2 without a range: punched in at 48,000 (not on the fly: no entry), the pedal pressed
/// at 60,000, a note from 72,000, punched out by hand at 80,000.
fn punched_out_take(e: &mut Engine, t: TrackId) -> Vec<ClipId> {
    let take = [ev(t, 12_000, Msg::Cc { cc: 64, value: 127 }), ev(t, 24_000, Msg::NoteOn { pitch: 67, velocity: 90 })];
    let plan = Recording { rate: 48_000, count_in: Some(0), end: Some(32_000), ..Recording::new(48_000) };
    record(e, &plan, &take, &[])
}

/// U1's test (ADR 0069 section 4.3, example 2 without a range): a merged MIDI pass punched out
/// by hand at 80,000 gets its pedal-up at 80,000, and its held note ends there. Control: `exit`
/// not called for a merged take.
#[test]
fn a_merged_pass_punched_out_at_80000_gets_its_pedal_up_at_80000() {
    let (mut e, t) = engine();
    let id = existing(&mut e, t, &[]);
    assert_eq!(punched_out_take(&mut e, t), vec![id], "merged into the clip under it");
    assert_eq!(sustain(&e, id), vec![(2_400, 127), (3_200, 0)], "down at 60,000, up at 80,000");
    let clip = e.session().find_clip(id).unwrap().1;
    let ClipContent::Midi { sequence } = &clip.content else { panic!() };
    let punched: Vec<_> = sequence.notes.iter().filter(|n| n.pitch == 67).map(|n| (n.start, n.length)).collect();
    assert_eq!(punched, vec![(2_880, 320)], "the held note ends at the punch-out");
}

/// Example 3's ending: the existing clip holds its own pedal from 24,000 to 144,000, so at the
/// punch-out both are down and nothing is written; the existing pedal-up at 144,000 releases both.
#[test]
fn a_merged_pass_over_a_held_existing_pedal_writes_nothing_at_its_end() {
    let (mut e, t) = engine();
    let id = existing(&mut e, t, &[(24_000, 127), (144_000, 0)]);
    punched_out_take(&mut e, t);
    assert_eq!(sustain(&e, id), vec![(960, 127), (2_400, 127), (5_760, 0)]);
}

/// A take recorded over a later repeat of a looped MIDI clip (loop of 48,000, the clip 192,000
/// long, the take from 120,000 to 150,000) is heard where it was played, and the looped clip still
/// plays before it: a looped clip is never merged into (section 4.1, "over a loop, the take is a
/// clip of its own"), so its loop neither hides the take's events past the loop's end nor repeats
/// them. Base (main and this branch before the fix): merged into the looped clip, and the take's
/// note is never heard. Control: the looped-clip exclusion removed from `prepare`'s merge choice.
#[test]
fn a_take_over_a_later_repeat_of_a_looped_clip_is_a_clip_of_its_own_and_heard() {
    let (mut e, t) = engine();
    let id = old_clip(&mut e, t, 0, 192_000, vec![note(48, 0, 40)], vec![]);
    e.session_mut().find_clip_mut(id).unwrap().set_loop(Some(transit_model::ClipLoop { start: 0, end: 48_000 }));
    let ids = record(&mut e, &punch(120_000, 150_000), &[on(t, 2_000, 60), off(t, 3_000, 60)], &[]);
    let heard = hear(e.session(), t, 0, 192_000, 256);
    let ons = |pitch: u8| heard.iter().filter(|(_, h)| *h == Heard::On(pitch)).map(|(f, _)| *f).collect::<Vec<_>>();
    assert_eq!(ons(60), vec![122_000], "the take's note, once, where it was played (merged: {})", ids == vec![id]);
    assert_eq!(ons(48), vec![0, 48_000, 96_000], "the loop's repeats before the take");
    assert_ne!(ids, vec![id], "not merged into the looped clip");
}

/// After a take over a looped clip, the old loop resumes on its own phase (the review's N-E): the
/// clip runs to 240,000, the take from 120,000 to 150,000; the loop plays at 0, 48,000 and 96,000,
/// the repeat at 144,000 is under the take, and the next is heard at 192,000, not at the take's
/// end. Pins the split's behavior; no U1b code decides it.
#[test]
fn the_loop_resumes_on_its_phase_after_a_take_over_a_looped_clip() {
    let (mut e, t) = engine();
    let id = old_clip(&mut e, t, 0, 240_000, vec![note(48, 0, 40)], vec![]);
    e.session_mut().find_clip_mut(id).unwrap().set_loop(Some(transit_model::ClipLoop { start: 0, end: 48_000 }));
    record(&mut e, &punch(120_000, 150_000), &[on(t, 2_000, 60), off(t, 3_000, 60)], &[]);
    let heard = hear(e.session(), t, 0, 240_000, 256);
    let ons: Vec<i64> = heard.iter().filter(|(_, h)| *h == Heard::On(48)).map(|(f, _)| *f).collect();
    assert_eq!(ons, vec![0, 48_000, 96_000, 192_000]);
}

// ---- the record's remaining U1b tests ----

/// An old note sounding across `b` (25,000 to 75,000): in a take of its own the split at `b` ends
/// it there; merged it sounds on to its own end (today's behavior, which U1b leaves alone).
/// Control: none in U1b's code (the split and the merge decide it); the test pins the behavior
/// the record names.
#[test]
fn punch_old_note_across_b_ends_at_b_in_a_clip_of_its_own_and_sounds_on_when_merged() {
    for own in [true, false] {
        let (mut e, t) = engine();
        old_clip(&mut e, t, 0, 192_000, vec![note(48, 1_000, 2_000)], vec![]);
        if own {
            old_clip(&mut e, t, 60_000, 4_000, vec![note(50, 0, 40)], vec![]);
        }
        record(&mut e, &punch(48_000, 96_000), &[on(t, 2_000, 60), off(t, 3_000, 60)], &[]);
        let heard = hear(e.session(), t, 0, 120_000, 256);
        let at = |h: Heard| heard.iter().find(|(_, x)| *x == h).map(|(f, _)| *f);
        assert_eq!(at(Heard::On(48)), Some(25_000), "own {own}");
        assert_eq!(at(Heard::Off(48)), Some(if own { 48_000 } else { 75_000 }), "own {own}");
    }
}

/// The continuous-play half of the record's external-destination test: a merged take on a track
/// that sends on channel 4 of an external port; played from before `b` through `e` in one run,
/// the port receives the player's state at `b` (pedal down, wheel 20) and the old material's at
/// `e` (pedal up, wheel 90), on the resolved channel. (The locate half needs ADR 0071 C2.)
/// Control: `entry` not called in `prepare` (no pedal or wheel 20 at `b`).
#[test]
fn punch_state_reaches_an_external_destination_in_continuous_play() {
    use transit_model::{MidiOutChannel, MidiOutPort, MidiOutput};
    let (mut e, t) = engine();
    let out = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(3), offset_ms: 0.0 };
    e.session_mut().track_mut(t).unwrap().midi_output = out;
    let id = old_clip(&mut e, t, 0, 192_000, vec![note(48, 480, 40)], vec![cc(0, 1, 90)]);
    let snapshot = [held(t, 1, Msg::Cc { cc: 64, value: 127 }), held(t, 2, Msg::Cc { cc: 1, value: 20 })];
    assert_eq!(record(&mut e, &punch(48_000, 96_000), &[on(t, 2_000, 60), off(t, 3_000, 60)], &snapshot), vec![id], "merged");
    let s = e.session();
    let mut got: Vec<(i64, Vec<u8>)> = Vec::new();
    transit_mix::external_midi_events(s, s.track(t).unwrap(), 0, 120_000, false, |m| {
        got.push((i64::try_from(m.offset).unwrap(), m.message().to_vec()))
    });
    let at = |pos: i64, number: u8| got.iter().rfind(|(f, m)| *f <= pos && m[0] == 0xB3 && m[1] == number).map(|(_, m)| m[2]);
    assert!(got.iter().all(|(_, m)| m[0] & 0x0F == 3), "every message on channel 4: {got:?}");
    assert_eq!((at(47_999, 64), at(47_999, 1)), (None, Some(90)), "the old material before b");
    assert_eq!((at(48_000, 64), at(48_000, 1)), (Some(127), Some(20)), "the player's state at b");
    assert_eq!((at(96_000, 64), at(96_000, 1)), (Some(0), Some(90)), "the old material's state at e");
}

#[test]
fn ticks_are_25_samples_here() {
    let s = Session::default();
    assert_eq!(s.tempo.tick_to_samples(1, s.sample_rate), TICK);
}
