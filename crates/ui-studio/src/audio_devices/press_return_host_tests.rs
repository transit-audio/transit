//! An ordinary take recorded beside an External Instrument's return keeps its own crash recovery
//! (ADR 0073 amendment 2026-12-16; ordinary takes keep their placement): each take's press lead
//! pieces go into the plan as soon as that take's own shift is known (an ordinary take's is zero
//! from its preparation), so a return whose shift is still unknown never holds back another
//! take's pieces. A child of the placement harness, for its rig.
//!
//! The return's round trip is withheld (`test_round_trip`), as for an input opened on another
//! device than the output: its shift stays unknown until Stop. The punch crosses the loop's wrap,
//! so a take without its pieces would recover linearly, at the wrong position.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

/// The loop the punch crosses: 30 blocks.
const LOOP_END: i64 = 7_680;

/// "Other"'s recovered clips (start, length, source offset) after a crash a few blocks past the
/// writer's decision in a punch whose lead crosses the loop's wrap, with "Take" (the return of
/// "Synth") armed beside it or not; and the plan's pieces for "Other" when the crash came.
fn crashed(with_return: bool) -> (Vec<(i64, i64, i64)>, usize) {
    let tag = if with_return { "press-return-mixed" } else { "press-return-alone" };
    let mut r = rig(Reference::Sent, false, Clock::Degraded, tag);
    let other = new_track(&mut r.t, "audio", "Other", None);
    r.t.app.run("track.input", json!({"tracks": [other.0], "input": "In 2"})).unwrap();
    r.t.app.run("mix.record_arm", json!({"tracks": [other.0], "value": true})).unwrap();
    // As monitored: its shift is 0 from its preparation (unmonitored on Auto it would be HEARD, its
    // shift `D_L` latched only after the start).
    r.t.app.run("mix.placement", json!({"track": other.0, "value": "monitored"})).unwrap();
    if !with_return {
        r.t.app.run("mix.record_arm", json!({"tracks": [r.take.0], "value": false})).unwrap();
    }
    r.t.app.test_round_trip = Some(None);
    r.run(10);
    r.cmd("transport.loop", json!({"start": 0, "end": LOOP_END, "enabled": true}));
    r.cmd("transport.play", json!({"from": LOOP_END - 3 * 256}));
    r.run(2);
    r.cmd("transport.record", json!({}));
    // A fixed number of blocks, so the take file holds the same audio in both passes; then host
    // frames only (no more input) until the writer's decision is in the plan and on disk. The
    // writer is a thread: the wait decides only when, never what.
    r.run(8);
    let decided = |r: &Rig| r.t.app.take_plan.as_ref().is_some_and(|p| p.latch_id.is_some());
    transit_rt::testing::stall::until("the writer's decision reaches the plan", || {
        r.t.frames(1);
        decided(&r)
    });
    r.t.frames(2);
    r.observe();
    let plan = r.t.app.take_plan.clone().expect("recording");
    let pieces = plan.takes.iter().find(|t| t.track == other).map_or(0, |t| t.press_lead.len());
    if with_return {
        let ret = plan.takes.iter().find(|t| t.track == r.take).expect("the return take");
        assert_eq!(ret.placement.and_then(|p| p.shift), None, "{tag}: the return's shift is still unknown");
    }
    if let Some(rec) = r.t.app.recorder.as_mut() {
        rec.kill_writer_for_test();
    }
    drop(r.t.app.autosaver.take());
    r.observe();
    let left = transit_engine::autosave::leftovers(&r.dir.join("Autosave"));
    assert_eq!(left.len(), 1, "{tag}: one interrupted session");
    let mut e = transit_engine::Engine::default();
    let rec = transit_engine::autosave::recover(&mut e, &left[0]).unwrap_or_else(|err| panic!("{tag}: {err}"));
    assert!(rec.refused.is_none(), "{tag}: nothing refused");
    let track = e.session().tracks.iter().find(|t| t.name == "Other").expect("Other recovered");
    let mut clips: Vec<(i64, i64, i64)> =
        track.playlists.iter().flat_map(|p| p.clips.iter()).map(|c| (c.start, c.length, c.source_offset())).collect();
    clips.sort_unstable();
    (clips, pieces)
}

/// The same history with and without the return armed beside the ordinary take: the ordinary
/// take's pieces are in the plan at the crash and it recovers exactly as it does alone: its lead
/// up to the loop's end, the take from the loop's start. Negative control: pieces held back while any shift is unknown leave
/// the ordinary take placed linearly from its latch.
#[test]
fn an_ordinary_take_beside_a_return_whose_shift_is_unknown_recovers_as_it_does_alone() {
    let (alone, alone_pieces) = crashed(false);
    assert!(alone_pieces > 0, "the reference's lead has its pieces: {alone:?}");
    // The lead is placed up to the loop's end and the take continues from its start: without its
    // pieces it would be placed linearly before the latch instead.
    assert!(alone.iter().any(|c| c.0 + c.1 == LOOP_END) && alone.iter().any(|c| c.0 == 0), "the reference crosses the wrap: {alone:?}");
    let (mixed, mixed_pieces) = crashed(true);
    assert_eq!(mixed_pieces, alone_pieces, "the ordinary take's pieces are in the plan beside the return");
    assert_eq!(mixed, alone, "the ordinary take recovers exactly as it does alone");
}
