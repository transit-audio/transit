//! ADR 0066 installment T2 through the real callback: a tempo change during play keeps the beat
//! (rules 1.1 to 1.9), the loop travels with the plan and the newest loop revision wins (section
//! 4), and a plan adopted against the admission fence does not re-anchor (section 5). Device-free:
//! the fixture's callback is driven by hand, time is output frames.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::applied::{AppliedEvent, AppliedKind, Consumer, channel};
use super::super::tests::{fixture_session, make};
use super::*;
use std::sync::Arc;
use transit_model::Session;
use transit_time::{Range, SampleRate, TICKS_PER_QUARTER as Q, TempoMap};

const SR: SampleRate = SampleRate::HZ_48000;

/// A Player fixture at device rate `device_rate` playing `session`, publishing applied records.
struct Rig {
    control: Control<Command, ActionResult>,
    audio: Audio,
    shared: Arc<crate::Shared>,
    session: Session,
    consumer: Consumer,
    records: Vec<AppliedEvent>,
}

impl Rig {
    fn new(session: Session, device_rate: u32) -> Self {
        let (control, mut audio, shared) = fixture_session(device_rate, Arc::new(session.clone()));
        let (publisher, consumer) = channel(1);
        audio.set_applied(publisher);
        let mut rig = Self { control, audio, shared, session, consumer, records: Vec::new() };
        rig.fill(4);
        rig
    }

    /// One device callback of `frames` output frames, then the control side's service.
    fn fill(&mut self, frames: usize) {
        let mut out = vec![0.0; frames * 2];
        self.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        self.control.service(&mut make);
        // Collect the control side's notices, so session requests and actions get their credits.
        let mut notices = [None; 16];
        while self.control.poll_notices(&mut notices) > 0 {}
        let mut drained = Vec::new();
        assert!(!self.consumer.drain(&mut drained), "nothing was lost");
        self.records.extend(drained.into_iter().filter(|e| e.kind != AppliedKind::Span));
    }

    fn play(&mut self, from: Samples, looped: Option<Range>) {
        self.control.note_loop(looped);
        self.control.send_action(Command::Play { from, end: None, looped }, true).unwrap();
    }

    /// A document edit while playing: the session's tempo map replaced by `map`, the loop the plan
    /// carries set first when `looped` says (as the host does when a retime moved the cycle).
    fn tempo(&mut self, map: TempoMap, looped: Option<Option<Range>>) {
        self.session.tempo = map;
        if let Some(looped) = looped {
            self.control.plan_loop(looped);
        }
        self.control.request(Arc::new(self.session.clone()), None).unwrap();
        self.control.service(&mut make);
    }

    fn set_loop(&mut self, looped: Option<Range>) {
        let revision = self.control.note_loop(looped);
        self.control.send_action(Command::SetLoop(looped, revision), false).unwrap();
    }

    /// The fractional tick the timeline presents at the next output frame, under the active map.
    fn tick(&self) -> f64 {
        let p = self.audio.transport.timeline.position().unwrap();
        let exact = p.sample as f64 + p.fraction as f64 / p.denominator as f64;
        self.audio.plans.engine().session().tempo.samples_f_to_ticks_f(exact, SR)
    }

    fn kinds(&self) -> Vec<AppliedKind> {
        self.records.iter().map(|e| e.kind).collect()
    }
}

/// One map with a single tempo.
fn map(bpm: f64) -> TempoMap {
    TempoMap::new(bpm, 4, 4).unwrap()
}

fn session(bpm: f64) -> Session {
    Session { tempo: map(bpm), ..Session::default() }
}

/// Ticks per output frame at `bpm` (equal rates, speed 1).
fn tps(bpm: f64) -> f64 {
    bpm * Q as f64 / (60.0 * 48_000.0)
}

#[test]
fn a_tempo_edit_before_the_playhead_keeps_its_tick() {
    let mut rig = Rig::new(session(60.0), 48_000);
    // Bar 3 beat 1 at 60 BPM.
    let bar3 = map(60.0).tick_to_samples(8 * Q, SR);
    rig.play(bar3, None);
    rig.fill(128);
    let before = rig.tick();
    rig.tempo(map(120.0), None);
    rig.fill(128);
    // The callback adopted the plan at the boundary, then rendered 128 frames at 120 BPM.
    let after = rig.tick();
    assert!((after - (before + 128.0 * tps(120.0))).abs() < tps(120.0), "tick {before} then {after}");
    assert!(after < (9 * Q) as f64, "still in bar 3 beat 1 to 2, not bar 5: {after}");
    let kinds = rig.kinds();
    let tempo = kinds.iter().position(|k| *k == AppliedKind::Tempo).expect("a Tempo record");
    assert!(!kinds[tempo..].contains(&AppliedKind::Locate) && !kinds[tempo..].contains(&AppliedKind::Stop), "{kinds:?}");
    let record = rig.records[tempo];
    assert_eq!(record.plan, rig.audio.plans.engine().active().generation, "it names the new plan");
    assert_eq!(record.position.sample, map(120.0).tick_to_samples(8 * Q, SR) + 64, "bar 3 beat 1 plus one block at 60 BPM");
}

#[test]
fn a_tempo_edit_after_the_playhead_moves_nothing() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.play(96_000, None);
    rig.fill(128);
    let at = rig.audio.transport.render_position;
    let mut later = map(120.0);
    later.set_tempo(16 * Q, 90.0).unwrap();
    rig.tempo(later, None);
    rig.fill(128);
    assert_eq!(rig.audio.transport.render_position, at + 128, "the playhead's sample did not move");
    assert_eq!(rig.audio.transport.remainder, 0.0);
    assert!(rig.kinds().contains(&AppliedKind::Tempo), "a Tempo record still names the new map: {:?}", rig.kinds());
}

#[test]
fn several_tempo_events_re_anchor_through_both_maps() {
    let mut old = map(120.0);
    old.set_tempo(4 * Q, 90.0).unwrap();
    old.set_tempo(12 * Q, 150.0).unwrap();
    let mut rig = Rig::new(Session { tempo: old.clone(), ..Session::default() }, 48_000);
    let from = old.tick_to_samples(14 * Q + 100, SR);
    rig.play(from, None);
    rig.fill(128);
    let before = rig.tick();
    let mut new = map(100.0);
    new.set_tempo(8 * Q, 140.0).unwrap();
    new.set_tempo(13 * Q, 70.0).unwrap();
    rig.tempo(new.clone(), None);
    rig.fill(128);
    let after = rig.tick();
    assert!((after - (before + 128.0 * tps(70.0))).abs() < tps(70.0), "{before} -> {after}");
}

#[test]
fn undo_and_redo_during_play_return_the_playhead_to_its_tick() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.play(4 * 96_000 + 1_000, None);
    rig.fill(128);
    let mut expected = rig.tick();
    for bpm in [80.0, 120.0, 80.0, 120.0] {
        rig.tempo(map(bpm), None);
        rig.fill(128);
        expected += 128.0 * tps(bpm);
        assert!((rig.tick() - expected).abs() < tps(bpm), "after {bpm}: {} vs {expected}", rig.tick());
    }
}

#[test]
fn a_tempo_edit_in_the_pre_count_zone_keeps_its_tick() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.play(-60_000, None);
    rig.fill(128);
    let before = rig.tick();
    assert!(before < 0.0);
    rig.tempo(map(75.0), None);
    rig.fill(128);
    let after = rig.tick();
    assert!(after < 0.0 && (after - (before + 128.0 * tps(75.0))).abs() < tps(75.0), "{before} -> {after}");
}

/// The measured property of rule 1.1: across any number of adoptions the presented tick stays
/// within one sample's worth of the tick integrated block by block, at every callback size.
#[test]
fn a_sweep_of_two_hundred_steps_stays_within_one_sample_of_its_tick() {
    for frames in [1usize, 32, 97, 512, 1024] {
        let mut rig = Rig::new(session(50.0), 48_000);
        rig.play(2 * 96_000, None);
        rig.fill(frames);
        let mut expected = rig.tick();
        let mut worst = 0.0f64;
        for step in 0..200 {
            rig.tempo(map(50.0 + f64::from(step)), None);
            rig.fill(frames);
            // The map in force for this callback: the plan adopted at its first boundary (a plan
            // the callback had no boundary for is skipped and the next one adopted instead).
            let bpm = rig.audio.plans.engine().session().tempo.tempo_at_tick(0);
            expected += frames as f64 * tps(bpm);
            worst = worst.max((rig.tick() - expected).abs() / tps(bpm));
        }
        assert!(worst < 1.0, "callbacks of {frames}: off by {worst} samples' worth of ticks");
        assert!(rig.kinds().iter().filter(|k| **k == AppliedKind::Tempo).count() >= 190, "callbacks of {frames}: {:?}", rig.kinds());
    }
}

/// The sweep's map-book clause (section 8: "no Tempo record's map evicted from the book"): the 200
/// steps through the real callback with the control side writing each plan's map into a map book
/// and one reader (an output worker) holding a watermark from before the sweep that consumes the
/// records only every 20 steps, so it lags 20 plan issues behind, more than the eight newest maps
/// the book keeps by issue order: every Tempo record's plan still has its map in the book when the
/// reader reads it. Base failure: none since the watermark (the fourth pass); before it, the
/// records 9 or more issues old named evicted maps. Control: `MapBook::issue` ignores the
/// watermarks (`low` set to `NO_MARK`).
#[test]
fn a_sweep_of_two_hundred_steps_evicts_no_tempo_records_map_from_the_book() {
    let book = Arc::new(plan_bridge::MapBook::default());
    let mut rig = Rig::new(session(50.0), 48_000);
    rig.control.sessions.bridge.set_map_book(Arc::clone(&book));
    let reader = book.watch().expect("a reader slot");
    rig.play(2 * 96_000, None);
    rig.fill(512);
    let mut read = rig.records.len();
    let mut tempo_records = 0;
    for step in 0..200 {
        rig.tempo(map(51.0 + f64::from(step)), None);
        rig.fill(512);
        if step % 20 == 19 || step == 199 {
            for e in &rig.records[read..] {
                if e.kind == AppliedKind::Tempo {
                    assert!(book.get(e.plan).is_some(), "step {step}: the map of the Tempo record's plan {:?} is kept", e.plan);
                    tempo_records += 1;
                }
                reader.consumed(e.plan);
            }
            read = rig.records.len();
        }
    }
    assert!(tempo_records >= 190, "{tempo_records} Tempo records read");
}

#[test]
fn a_tempo_edit_keeps_the_pending_block_and_resets_nothing() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.play(96_000, None);
    rig.fill(128);
    let epoch = rig.audio.transport.epoch;
    let speed = rig.audio.transport.speed;
    rig.tempo(map(100.0), None);
    rig.fill(128);
    let t = &rig.audio.transport;
    assert_eq!(t.epoch, epoch + 1, "a new transport identity");
    assert!(t.playing && !t.discard_pending && t.hold.is_none() && t.speed == speed);
    let kinds = rig.kinds();
    let tempo = kinds.iter().position(|k| *k == AppliedKind::Tempo).unwrap();
    assert!(kinds[tempo..].iter().all(|k| matches!(k, AppliedKind::Tempo | AppliedKind::Basis)), "nothing but the settling Basis: {kinds:?}");
}

/// Rule 1.4 at a converted device rate (and at half speed, where the converter runs too): the
/// Tempo record is published at the frame presenting the first block rendered under the new plan,
/// the timeline presents the re-anchored position exactly there, and that position is the tick the
/// old plan's render position stood at.
fn converter_case(device_rate: u32, speed: u32, bpm: f64) {
    let mut rig = Rig::new(session(120.0), device_rate);
    rig.shared.speed.store(speed, std::sync::atomic::Ordering::Relaxed);
    rig.play(96_000, None);
    for _ in 0..8 {
        rig.fill(128);
    }
    let r = rig.audio.transport.render_position;
    rig.tempo(map(bpm), None);
    rig.fill(128);
    let record = *rig.records.iter().find(|e| e.kind == AppliedKind::Tempo).expect("a Tempo record");
    let tick = map(120.0).samples_to_ticks_f(r, SR);
    let moved = map(bpm).samples_to_ticks_f(record.position.sample, SR);
    assert!((moved - tick).abs() < tps(bpm), "the render position's tick {tick} kept: {moved}");
    for _ in 0..8 {
        rig.fill(128);
    }
    let key = rig.audio.transport.clock_key;
    let (presented, _) = rig.audio.transport.history.locate(key, record.epoch, record.output_frame).unwrap();
    assert_eq!((presented.sample, presented.fraction), (record.position.sample, 0), "device {device_rate}, speed {speed}");
}

#[test]
fn a_tempo_edit_at_a_converted_device_rate_presents_its_tick_at_the_frame_presenting_the_new_block() {
    converter_case(44_100, 1000, 90.0);
    converter_case(44_100, 1000, 150.0);
}

#[test]
fn a_tempo_edit_at_half_speed_keeps_its_tick() {
    converter_case(48_000, 500, 140.0);
    converter_case(48_000, 500, 70.0);
}

/// Section 5, step 3: a plan with another tempo map adopted while a take records (the fence
/// bypassed) leaves the transport on its linear sample clock.
#[test]
fn a_plan_with_another_tempo_map_adopted_while_a_take_records_does_not_re_anchor() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.play(96_000, None);
    rig.fill(128);
    rig.control.send_action(Command::Recording(true), false).unwrap();
    rig.fill(128);
    let at = rig.audio.transport.render_position;
    let breaches = FENCE_BREACHES.load(std::sync::atomic::Ordering::Relaxed);
    rig.tempo(map(60.0), None);
    rig.fill(128);
    assert_eq!(rig.audio.transport.render_position, at + 128, "the take's clock runs on in samples");
    assert!(!rig.kinds().contains(&AppliedKind::Tempo));
    assert!(FENCE_BREACHES.load(std::sync::atomic::Ordering::Relaxed) > breaches, "the defect path is counted");
}

/// Four bars at 60 BPM.
fn four_bars(bpm: f64) -> Range {
    Range { start: 0, end: map(bpm).tick_to_samples(16 * Q, SR) }
}

/// Today's failing case: 60 to 120 BPM at bar 3 beat 1 in a four-bar loop. The loop travels with
/// the plan, so the playhead stays in bar 3 and wraps at the new loop end every lap.
#[test]
fn a_sweep_inside_a_loop_wraps_at_the_loop_end_every_lap() {
    let mut rig = Rig::new(session(60.0), 48_000);
    let bar3 = map(60.0).tick_to_samples(8 * Q, SR);
    rig.play(bar3, Some(four_bars(60.0)));
    rig.fill(128);
    let mut bpm = 60.0;
    while bpm < 120.0 {
        bpm += 1.0;
        rig.tempo(map(bpm), Some(Some(four_bars(bpm))));
        rig.fill(128);
        let t = &rig.audio.transport;
        assert_eq!(t.looped, Some(four_bars(bpm)), "the callback's loop is the document's");
        assert!(t.loop_engaged && t.render_position < four_bars(bpm).end, "engaged and inside at {bpm}");
    }
    let tick = rig.tick();
    assert!(tick > (8 * Q) as f64 && tick < (12 * Q) as f64, "still in bar 3: {tick}");
    // Three laps at 120 BPM: a wrap at each loop end, never a play past it.
    let laps = rig.kinds().iter().filter(|k| **k == AppliedKind::Wrap).count();
    for _ in 0..(3 * 4 * 96_000 / 128) {
        rig.fill(128);
        assert!(rig.audio.transport.render_position <= four_bars(120.0).end);
    }
    assert_eq!(rig.kinds().iter().filter(|k| **k == AppliedKind::Wrap).count(), laps + 3);
}

#[test]
fn the_loop_arrives_with_the_plan_and_no_set_loop_follows() {
    let mut rig = Rig::new(session(60.0), 48_000);
    rig.play(96_000, Some(four_bars(60.0)));
    rig.fill(128);
    rig.tempo(map(100.0), Some(Some(four_bars(100.0))));
    rig.fill(128);
    let kinds = rig.kinds();
    assert!(!kinds.contains(&AppliedKind::Loop), "no Loop record: {kinds:?}");
    let record = rig.records.iter().find(|e| e.kind == AppliedKind::Tempo).unwrap();
    assert_eq!(record.looped, Some(four_bars(100.0)), "the Tempo record carries the plan's loop");
}

/// The finding's case: plan A carries loop L1 at revision 5, then Cycle goes off (SetLoop(None) at
/// revision 6). Either delivery order ends with no loop and no wrap.
#[test]
fn a_set_loop_after_a_tempo_plan_wins_in_either_delivery_order() {
    for set_loop_first in [true, false] {
        let mut rig = Rig::new(session(60.0), 48_000);
        rig.play(96_000, Some(four_bars(60.0)));
        rig.fill(128);
        rig.tempo(map(90.0), Some(Some(four_bars(90.0))));
        if set_loop_first {
            rig.set_loop(None);
            rig.fill(128);
        } else {
            rig.fill(128);
            rig.set_loop(None);
            rig.fill(128);
        }
        assert_eq!(rig.audio.transport.looped, None, "set_loop_first {set_loop_first}");
        let laps = rig.kinds().iter().filter(|k| **k == AppliedKind::Wrap).count();
        for _ in 0..(5 * 96_000 / 128) {
            rig.fill(128);
        }
        assert_eq!(rig.kinds().iter().filter(|k| **k == AppliedKind::Wrap).count(), laps, "no wrap");
    }
}

#[test]
fn an_older_set_loop_after_a_newer_plan_changes_nothing_and_publishes_nothing() {
    let mut rig = Rig::new(session(60.0), 48_000);
    rig.play(96_000, Some(four_bars(60.0)));
    rig.fill(128);
    let stale = rig.control.note_loop(None);
    rig.tempo(map(90.0), Some(Some(four_bars(90.0))));
    rig.fill(128);
    let records = rig.records.len();
    rig.control.send_action(Command::SetLoop(None, stale), false).unwrap();
    rig.fill(128);
    assert_eq!(rig.audio.transport.looped, Some(four_bars(90.0)));
    assert!(rig.records[records..].iter().all(|e| e.kind != AppliedKind::Loop), "nothing published for it");
}

#[test]
fn a_plan_adopted_after_a_skipped_one_carries_its_loop() {
    let mut rig = Rig::new(session(60.0), 48_000);
    rig.play(96_000, Some(four_bars(60.0)));
    rig.fill(128);
    // Two edits before the callback adopts anything: the first plan is skipped.
    rig.tempo(map(80.0), Some(Some(four_bars(80.0))));
    rig.tempo(map(100.0), Some(Some(four_bars(100.0))));
    rig.fill(128);
    rig.fill(128);
    assert_eq!(rig.audio.transport.looped, Some(four_bars(100.0)));
}

#[test]
fn a_newer_loop_on_a_plan_that_does_not_re_anchor_publishes_one_loop_record() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.play(96_000, None);
    rig.fill(128);
    let records = rig.records.len();
    let looped = Some(Range { start: 0, end: 8 * 96_000 });
    rig.control.plan_loop(looped);
    rig.session.name = "edited".into();
    rig.control.request(Arc::new(rig.session.clone()), None).unwrap();
    rig.control.service(&mut make);
    rig.fill(128);
    rig.fill(128);
    let loops = rig.records[records..].iter().filter(|e| e.kind == AppliedKind::Loop).count();
    assert_eq!(loops, 1, "{:?}", rig.kinds());
    assert_eq!(rig.audio.transport.looped, looped);
}

/// Loop [4 s, 8 s) and blocks of 128 frames: the 1500th block ends exactly on the seam.
fn at_the_seam(bpm: f64, held: Option<Range>) -> Rig {
    let mut rig = Rig::new(session(bpm), 48_000);
    rig.play(192_000, held);
    for _ in 0..1500 {
        rig.fill(128);
    }
    assert_eq!(rig.audio.transport.render_position, 384_000, "rendered up to the seam");
    rig
}

/// The finding's case: [4 s, 8 s) held at revision 6, engaged at its seam, when a delayed tempo
/// plan carrying [0 s, 16 s) at revision 5 is adopted: the newer loop wins, the wrap goes to 4 s,
/// and the Wrap record carries 4 s.
#[test]
fn a_newer_set_loop_decides_the_wrap_at_a_re_anchoring_seam() {
    let held = Range { start: 192_000, end: 384_000 };
    let mut rig = at_the_seam(120.0, Some(held));
    // Revision 5: the plan's loop; revision 6: the SetLoop sent after it, applied first.
    let mut slower = rig.session.clone();
    slower.tempo = map(60.0);
    rig.control.plan_loop(Some(Range { start: 0, end: 768_000 }));
    let records = rig.records.len();
    rig.session = slower;
    rig.control.request(Arc::new(rig.session.clone()), None).unwrap();
    rig.control.service(&mut make);
    rig.set_loop(Some(held));
    rig.fill(128);
    let new: Vec<_> = rig.records[records..].iter().filter(|e| e.kind != AppliedKind::Basis).collect();
    let wrap = new.iter().find(|e| e.kind == AppliedKind::Wrap).expect("a Wrap at the seam");
    assert_eq!(wrap.position.sample, 192_000);
    assert_eq!(wrap.looped, Some(held));
    assert!(!new.iter().any(|e| e.kind == AppliedKind::Tempo), "no Tempo record at a wrap boundary: {new:?}");
    assert_eq!(rig.audio.transport.render_position, 192_000 + 128);
}

/// The no-loop case: [4 s, 8 s) held, engaged, at R = 8 s; a slowdown plan (R' = 16 s) carrying no
/// loop at a newer revision: no wrap, a Tempo record with no loop, playback on from 16 s.
#[test]
fn a_newer_plan_without_a_loop_at_the_seam_does_not_wrap_and_publishes_a_tempo_record() {
    let held = Range { start: 192_000, end: 384_000 };
    let mut rig = at_the_seam(120.0, Some(held));
    let records = rig.records.len();
    rig.tempo(map(60.0), Some(None));
    rig.fill(128);
    let new: Vec<_> = rig.records[records..].iter().filter(|e| e.kind != AppliedKind::Basis).collect();
    assert_eq!(new.iter().map(|e| e.kind).collect::<Vec<_>>(), [AppliedKind::Tempo], "{new:?}");
    assert_eq!(new[0].position.sample, 768_000);
    assert_eq!(new[0].looped, None);
    assert_eq!(rig.audio.transport.render_position, 768_000 + 128);
}

/// A plan whose loop a newer intention lengthened (its seam not near the converted playhead): no
/// wrap at the old seam; an ordinary re-anchor inside the new loop.
#[test]
fn a_plan_loop_lengthened_by_a_newer_intention_does_not_wrap_at_the_old_seam() {
    let held = Range { start: 192_000, end: 384_000 };
    let mut rig = at_the_seam(120.0, Some(held));
    let longer = Range { start: 0, end: 4 * 384_000 };
    rig.tempo(map(60.0), Some(Some(longer)));
    rig.fill(128);
    let t = &rig.audio.transport;
    assert_eq!((t.render_position, t.looped, t.loop_engaged), (768_000 + 128, Some(longer), true));
}

/// The plan's loop is the held one retimed and the converted playhead lands on its end: the wrap
/// happens at the re-anchor, to the plan's loop start.
#[test]
fn a_retimed_loop_at_its_seam_wraps_once_to_its_start() {
    let held = Range { start: 192_000, end: 384_000 };
    let mut rig = at_the_seam(120.0, Some(held));
    let retimed = Range { start: 384_000, end: 768_000 };
    let records = rig.records.len();
    rig.tempo(map(60.0), Some(Some(retimed)));
    rig.fill(128);
    let new: Vec<_> = rig.records[records..].iter().filter(|e| e.kind != AppliedKind::Basis).collect();
    assert_eq!(new.iter().map(|e| e.kind).collect::<Vec<_>>(), [AppliedKind::Wrap], "{new:?}");
    assert_eq!(new[0].position.sample, 384_000);
    assert_eq!(rig.audio.transport.render_position, 384_000 + 128);
}

/// Rule 1.9 in the callback: a parked Player's position keeps its beat; nothing is published.
#[test]
fn a_tempo_edit_while_stopped_re_anchors_the_parked_position() {
    let mut rig = Rig::new(session(120.0), 48_000);
    rig.control.send_action(Command::Locate(96_000), true).unwrap();
    rig.fill(128);
    let records = rig.records.len();
    rig.tempo(map(60.0), None);
    rig.fill(128);
    assert_eq!(rig.audio.transport.render_position, 192_000);
    assert!(rig.records[records..].is_empty(), "nothing published: {:?}", &rig.records[records..]);
}

/// ADR 0066 rule 1.4, the lead the timeline cannot represent (D13 (l)): at a 44.1 kHz device under
/// a 48 kHz session the converter's lead is a few output frames, and the timeline leads in by it
/// (`Timeline::lead_in`). It cannot when the re-anchored position lies within that lead of the
/// earliest representable position, -2^40 samples (`transit_time::MAX_POSITION`, about 265 days
/// before bar 1 at 48 kHz): only then. The record names the change on the next frame there (no
/// hold); the converter must then restart, as a start's does, or the first block rendered under the
/// new plan is presented the lead later than the record says. Pinned: the same play and edit
/// (120 to 60 BPM, which doubles the render position) once near song zero and once ending two
/// samples after -2^40: the record's frame differs by exactly the lead (printed), and only the
/// edge case restarts the converter. Base failure: the edge case does not restart it (the error is
/// the lead). Control: the fallback without the restart. The heard plan from the record's frame on
/// is the new one, exact, in both cases (R2 T1); control: the edge case's heard plan entry from the
/// applied frame plus the lead, which names the old plan there.
#[test]
fn a_re_anchor_whose_lead_the_timeline_cannot_represent_restarts_the_converter() {
    let run = |from: Samples| {
        let mut rig = Rig::new(session(120.0), 44_100);
        rig.play(from, None);
        for _ in 0..8 {
            rig.fill(128);
        }
        let r = rig.audio.transport.render_position;
        let restarts = rig.audio.restarts;
        rig.tempo(map(60.0), None);
        rig.fill(128);
        let record = *rig.records.iter().find(|e| e.kind == AppliedKind::Tempo).expect("a Tempo record");
        // ADR 0072 rule 2.10 (R2 T1): from the record's frame on, through one converter lead, a
        // heard record names the new plan, exact; a record naming the old plan there would convert
        // the position with the old tempo map.
        let plan = rig.audio.plans.engine().active().generation.get();
        for g in record.output_frame..record.output_frame + 16 {
            assert_eq!(rig.audio.transport.heard.plan_at(g), Some((plan, false)), "the heard plan at frame {g}");
        }
        (r - from, record, rig.audio.restarts - restarts)
    };
    let (delta, near_zero, restarts) = run(96_000);
    assert_eq!(restarts, 0, "a representable lead: the converter runs on");
    // Two samples after the earliest position once doubled.
    let from = (-transit_time::MAX_POSITION + 2) / 2 - delta;
    let (_, edge, restarts) = run(from);
    assert_eq!(edge.position.sample, -transit_time::MAX_POSITION + 2, "the edge case's target");
    let lead = near_zero.output_frame - edge.output_frame;
    eprintln!("the converter's lead at 44.1 kHz under 48 kHz: {lead} output frames");
    assert!(lead > 0, "the edge case's record names the next frame, the lead earlier");
    assert_eq!(restarts, 1, "the edge case restarts the converter, so its new block is presented there");
}
