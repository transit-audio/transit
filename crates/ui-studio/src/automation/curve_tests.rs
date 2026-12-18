//! Curve protection (#614, the bounded design's C3 and the curve ruling): a write pass changes a
//! lane's curve only inside the stretches it wrote. Every test compares the lane with an
//! independent reference built from the lane as it stood when the pass began: its points outside
//! the written stretches, the pass's own points inside them, and a correctly rounded guard at each
//! stretch's adjacent samples (the original evaluator's value there, rounded once to the stored
//! `f32`), except where the original lane is empty, already has a point there, or the sample lies
//! in another written stretch. Every sample outside the written stretches must evaluate to the
//! reference bit for bit (`f64`), stepped samples exactly, and the original points outside them
//! must be kept with their order (duplicate-time groups included), after thinning.
//!
//! The deviation from the literal original line that a guard's rounding leaves is measured and
//! printed (`MEASURED`), never asserted: it is a format limit, not a tolerance.
//!
//! The reports come through the test seam (`Stamps::deliver`), as a Player's would.

use super::*;
use crate::automation::stamps::STOP_WAIT_FRAMES;
use transit_mix::{SourceOrd, StampKind, StampLane, WriteStamp};
use transit_model::AutomationLane;

/// A Write track whose lanes hold `original` (param id, position, value, in order) before the pass,
/// playing from 0 with its stamped lanes written from reports; thinning after the pass when `thin`.
fn scene(t: &mut T, original: &[(&str, i64, f32)], thin: bool) -> TrackId {
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = thin;
    let a = t.with_lane();
    t.click(mid(t.row(a).mode_chip));
    t.menu("Write");
    for (param, at, v) in original {
        let p = AutoParam::parse(param).unwrap();
        // Set directly so a duplicate-time group keeps its order exactly as given.
        t.app.engine.session_mut().track_mut(a).unwrap().lane_mut(&p).points.push(transit_model::AutomationPoint { at: *at, value: *v });
    }
    t.app.run("transport.locate", json!({"at": 0})).unwrap();
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    a
}

/// A report of `kind` of `lane` at `at` under the step in force.
fn deliver(t: &mut T, a: TrackId, lane: StampLane, kind: StampKind, at: i64) {
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver_hand(WriteStamp::new(kind, serial, a, lane, at, SourceOrd::new(0)));
    t.held(1);
}

/// One run of Volume: each `(at, dB)` a fader move (the mixer's merged value path, so it joins the
/// pass's undo step as a drag does) reported where it was heard, then the run's End at `end` (a cut:
/// the reads after it were never heard).
fn ride(t: &mut T, a: TrackId, moves: &[(i64, f32)], end: i64) {
    for (at, db) in moves {
        t.app.set_value_merged(crate::fine::Target::Fader(a), *db, None).unwrap();
        t.held(2);
        deliver(t, a, StampLane::Volume, StampKind::Applied, *at);
    }
    deliver(t, a, StampLane::Volume, StampKind::End, end);
}

/// Stop, and the pass's end (thinning, if on).
fn stop(t: &mut T) {
    t.app.run("transport.stop", json!({})).unwrap();
    t.held(STOP_WAIT_FRAMES as usize + 2);
}

fn lane_of(t: &T, a: TrackId, p: &AutoParam) -> AutomationLane {
    t.app.engine.session().track(a).unwrap().lane(p).cloned().unwrap_or_else(|| AutomationLane::new(p.clone()))
}

fn inside(spans: &[(i64, i64)], x: i64) -> bool {
    spans.iter().any(|&(a, b)| x >= a && x <= b)
}

/// The original evaluator's value at `x`, rounded once to `f32` (written out here, not through the
/// guard function under test).
fn rounded(original: &AutomationLane, x: i64) -> f32 {
    if original.param.is_mixer_gain() { original.gain_value_at(x, 0.0) as f32 } else { original.device_value_at(x, 0.0) }
}

/// The reference lane: `original`'s points outside `spans`, `written`'s points inside them, and a
/// correctly rounded guard beside each span (before its first sample, after its last) where the
/// original has points, none at that sample, and the sample is in no span.
pub(crate) fn reference(original: &AutomationLane, written: &AutomationLane, spans: &[(i64, i64)]) -> AutomationLane {
    let mut pts: Vec<transit_model::AutomationPoint> = original.points.iter().copied().filter(|p| !inside(spans, p.at)).collect();
    pts.extend(written.points.iter().copied().filter(|p| inside(spans, p.at)));
    if !original.points.is_empty() {
        for &(a, b) in spans {
            for x in [a - 1, b + 1] {
                if x >= 0 && !inside(spans, x) && !original.points.iter().any(|p| p.at == x) && !pts.iter().any(|p| p.at == x) {
                    pts.push(transit_model::AutomationPoint { at: x, value: rounded(original, x) });
                }
            }
        }
    }
    // Stable: a duplicate-time group keeps its order.
    pts.sort_by_key(|p| p.at);
    AutomationLane { points: pts, ..original.clone() }
}

/// `lane` against `reference` outside `spans`: every sample of `range` evaluates bit for bit the
/// same, and the points outside the spans are the same points in the same order.
pub(crate) fn assert_outside_matches(
    lane: &AutomationLane,
    reference: &AutomationLane,
    spans: &[(i64, i64)],
    range: std::ops::Range<i64>,
    what: &str,
) {
    for x in range.filter(|x| !inside(spans, *x)) {
        let (got, want) = (lane.gain_value_at(x, 0.0), reference.gain_value_at(x, 0.0));
        assert_eq!(got.to_bits(), want.to_bits(), "{what}: sample {x}: {got} against the reference's {want}");
    }
    let outside = |l: &AutomationLane| l.points.iter().filter(|p| !inside(spans, p.at)).map(|p| (p.at, p.value.to_bits())).collect::<Vec<_>>();
    assert_eq!(outside(lane), outside(reference), "{what}: the points outside the written stretches");
}

/// The largest deviation of `lane` from the literal `original` outside `spans` over `range`, in dB
/// and in linear gain (a measurement, printed, never asserted).
pub(crate) fn measure_deviation(
    lane: &AutomationLane,
    original: &AutomationLane,
    spans: &[(i64, i64)],
    range: std::ops::Range<i64>,
    what: &str,
) -> (f64, f64) {
    let (mut db, mut gain) = (0.0f64, 0.0f64);
    for x in range.filter(|x| !inside(spans, *x)) {
        let (a, b) = (lane.gain_value_at(x, 0.0), original.gain_value_at(x, 0.0));
        db = db.max((a - b).abs());
        gain = gain.max((10f64.powf(a / 20.0) - 10f64.powf(b / 20.0)).abs());
    }
    eprintln!("MEASURED {what}: largest deviation from the literal original outside the written stretches: {db:e} dB, {gain:e} linear gain");
    (db, gain)
}

/// The curve ruling's example: a ramp from (0, -1) to (6, +1) and a write ending at 1 (here 10,000
/// samples later, where the pass is running: the arithmetic depends only on the offsets). The guard
/// at 2 holds the ramp's value there rounded to `f32`; sample 3, exactly 0 on the literal ramp, follows
/// the guard (the ruling: about -7.45e-9). The lane equals the reference at every sample.
/// Negative controls: no guard; the guard valued from the lane as written (not as the pass began);
/// a second construction of the guard's value (the `f32` device evaluator).
#[test]
fn the_rulings_example_keeps_the_ramp_beyond_the_end_as_the_reference() {
    const P: i64 = 10_000;
    let mut t = T::new();
    let a = scene(&mut t, &[("volume", P, -1.0), ("volume", P + 6, 1.0)], false);
    let original = lane_of(&t, a, &AutoParam::Volume);
    ride(&mut t, a, &[(P, -3.0)], P + 1);
    stop(&mut t);
    let lane = lane_of(&t, a, &AutoParam::Volume);
    let spans = [(P, P + 1)];
    let want = reference(&original, &lane, &spans);
    assert_eq!(want.points.iter().map(|p| p.at).collect::<Vec<_>>(), vec![P - 1, P, P + 1, P + 2, P + 6], "the reference: {want:?}");
    assert_outside_matches(&lane, &want, &spans, 0..P + 20, "the ruling's example");
    let three = lane.gain_value_at(P + 3, 0.0);
    eprintln!("MEASURED the ruling's example: sample 3 is {three:e} dB (the literal ramp: 0)");
    measure_deviation(&lane, &original, &spans, 0..P + 20, "the ruling's example");
}

/// A long ramp (0 to 10,000), dense points and a duplicate-time group: a ride inside the ramp and one
/// across the dense points (two passes, thinned after each) leave every sample outside what they
/// wrote as the reference, and every original point outside them in its order.
/// Negative controls: no guard; the guard from the lane as written.
#[test]
fn a_ride_inside_a_long_ramp_or_across_dense_points_keeps_every_outside_sample() {
    let mut original: Vec<(&str, i64, f32)> = vec![("volume", 0, -40.0), ("volume", 10_000, 0.0)];
    for i in 0..10 {
        original.push(("volume", 20_000 + 10 * i, if i % 2 == 0 { -6.0 } else { -12.5 }));
    }
    original.extend([("volume", 25_000, -3.0), ("volume", 25_000, -9.0), ("volume", 25_000, -1.0), ("volume", 30_000, -20.0)]);
    let rides: [(&[(i64, f32)], i64); 2] =
        [(&[(3_000, -10.0), (3_500, -12.0), (4_000, -12.01), (4_500, -18.0)], 5_000), (&[(20_031, -2.0), (20_045, -4.0)], 20_062)];
    for (moves, end) in rides {
        let mut t = T::new();
        let a = scene(&mut t, &original, true);
        let before = lane_of(&t, a, &AutoParam::Volume);
        ride(&mut t, a, moves, end);
        stop(&mut t);
        let lane = lane_of(&t, a, &AutoParam::Volume);
        let spans = [(moves[0].0, end)];
        assert_outside_matches(&lane, &reference(&before, &lane, &spans), &spans, 0..31_000, &format!("the ride ending at {end}"));
        measure_deviation(&lane, &before, &spans, 0..31_000, &format!("the ride ending at {end}"));
    }
}

/// Mute steps: a ride of Mute inside a muted stretch keeps the steps outside it exactly (guards at
/// its adjacent samples hold the old step).
/// Negative control: no guard.
#[test]
fn a_mute_ride_keeps_the_steps_outside_it_exactly() {
    let mut t = T::new();
    let a = scene(&mut t, &[("mute", 0, 0.0), ("mute", 8_000, 1.0), ("mute", 12_000, 0.0)], false);
    let original = lane_of(&t, a, &AutoParam::Mute);
    t.app.run("mix.mute", json!({"tracks": [a.0], "value": false})).unwrap();
    t.app.auto.stamps.seam_touch.push((a, Lane::Mute));
    t.held(1);
    deliver(&mut t, a, StampLane::Mute, StampKind::Applied, 9_000);
    deliver(&mut t, a, StampLane::Mute, StampKind::End, 10_000);
    stop(&mut t);
    let lane = lane_of(&t, a, &AutoParam::Mute);
    let spans = [(9_000, 10_000)];
    let want = reference(&original, &lane, &spans);
    assert_eq!(
        want.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(),
        vec![(0, 0.0), (8_000, 1.0), (8_999, 1.0), (9_000, 0.0), (10_000, 0.0), (10_001, 1.0), (12_000, 0.0)]
    );
    assert_outside_matches(&lane, &want, &spans, 0..14_000, "Mute");
    for x in (0..14_000).filter(|x| !inside(&spans, *x)) {
        assert_eq!(lane.gain_value_at(x, 0.0), original.gain_value_at(x, 0.0), "Mute at {x}: the old step exactly");
    }
}

/// N passes writing the same stretch with the same values leave the lane exactly as one pass does
/// (each pass's guards come from the lane as that pass began, which already holds the first pass's
/// guards there), and equal to the reference from the lane before the first pass.
/// Negative control: the guard from the lane as written.
#[test]
fn writing_the_same_stretch_again_accumulates_nothing() {
    let mut t = T::new();
    let a = scene(&mut t, &[("volume", 0, -30.0), ("volume", 60_000, 0.0)], false);
    let original = lane_of(&t, a, &AutoParam::Volume);
    let spans = [(10_000, 20_000)];
    let mut first: Option<AutomationLane> = None;
    for pass in 0..3 {
        if pass > 0 {
            t.app.run("transport.locate", json!({"at": 0})).unwrap();
            t.frames(2);
            t.key("Space");
        }
        ride(&mut t, a, &[(10_000, -10.0), (15_000, -12.0)], 20_000);
        stop(&mut t);
        let lane = lane_of(&t, a, &AutoParam::Volume);
        assert_outside_matches(&lane, &reference(&original, &lane, &spans), &spans, 0..61_000, &format!("pass {}", pass + 1));
        match &first {
            None => first = Some(lane),
            Some(f) => assert_eq!(&lane, f, "pass {}: the lane as one pass left it", pass + 1),
        }
    }
}

/// A run that ends just before a stretch this pass wrote earlier never puts a guard into it: the
/// performed point there is kept.
/// Negative control: the guard placed inside a written stretch (the performed point at 10,100
/// replaced by the old curve's value).
#[test]
fn a_guard_never_goes_inside_a_stretch_the_pass_wrote() {
    let mut t = T::new();
    let a = scene(&mut t, &[("volume", 0, -20.0), ("volume", 11_000, 0.0)], false);
    ride(&mut t, a, &[(10_100, -5.0)], 10_200);
    // The reads jumped back (a Locate): a new run from 10,050 to 10,099.
    t.app.run("mix.volume", json!({"tracks": [a.0], "db": -7.0})).unwrap();
    t.held(2);
    deliver(&mut t, a, StampLane::Volume, StampKind::Start, 10_050);
    deliver(&mut t, a, StampLane::Volume, StampKind::End, 10_099);
    stop(&mut t);
    let pts = t.points(a, &AutoParam::Volume);
    assert!(pts.contains(&(10_100, -5.0)), "the performed point at 10,100 is kept: {pts:?}");
}

/// One Undo after a pass gives back the lane exactly as it was before the pass (guards and all in
/// one step); Redo gives back the written lane.
/// Negative control: a guard sent outside the pass's undo merge (two steps).
#[test]
fn one_undo_restores_the_lane_as_it_was_before_the_pass() {
    let mut t = T::new();
    let a = scene(&mut t, &[("volume", 0, -30.0), ("volume", 60_000, 0.0)], true);
    let original = lane_of(&t, a, &AutoParam::Volume);
    ride(&mut t, a, &[(10_000, -10.0), (15_000, -12.0)], 20_000);
    stop(&mut t);
    let written = lane_of(&t, a, &AutoParam::Volume);
    assert_ne!(written, original);
    t.app.run("edit.undo", json!({})).unwrap();
    t.held(1);
    assert_eq!(lane_of(&t, a, &AutoParam::Volume), original, "one Undo: the lane before the pass");
    t.app.run("edit.redo", json!({})).unwrap();
    t.held(1);
    assert_eq!(lane_of(&t, a, &AutoParam::Volume), written, "Redo: the written lane");
}

/// A tempo edit after the pass on a bar-timebase track moves the guards with every other point: the
/// lane after the edit equals the reference given the same edit, at every sample.
/// Negative control: no guard.
#[test]
fn a_tempo_edit_after_the_pass_keeps_the_lane_equal_to_the_reference() {
    let setup = |t: &mut T| {
        t.app.engine.session_mut().tempo = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
    };
    let mut t = T::new();
    setup(&mut t);
    let a = scene(&mut t, &[("volume", 0, -30.0), ("volume", 60_000, 0.0)], true);
    t.app.engine.session_mut().track_mut(a).unwrap().ticks_timebase = true;
    let original = lane_of(&t, a, &AutoParam::Volume);
    ride(&mut t, a, &[(10_000, -10.0), (15_000, -12.0)], 20_000);
    stop(&mut t);
    let spans = [(10_000, 20_000)];
    let want = reference(&original, &lane_of(&t, a, &AutoParam::Volume), &spans);
    t.app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
    t.held(1);
    // The reference in a session of its own, given the same edit.
    let mut r = T::new();
    setup(&mut r);
    let b = r.with_lane();
    {
        let tr = r.app.engine.session_mut().track_mut(b).unwrap();
        tr.ticks_timebase = true;
        *tr.lane_mut(&AutoParam::Volume) = want;
    }
    r.app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
    let (lane, want) = (lane_of(&t, a, &AutoParam::Volume), lane_of(&r, b, &AutoParam::Volume));
    assert_eq!(lane.points.iter().map(|p| p.at).collect::<Vec<_>>(), want.points.iter().map(|p| p.at).collect::<Vec<_>>(), "the points moved alike");
    assert_outside_matches(&lane, &want, &[(20_000, 40_000)], 0..122_000, "after the tempo edit");
}
