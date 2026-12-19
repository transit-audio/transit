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
    let c = crashed_as(with_return, "monitored");
    (c.clips, c.pieces)
}

/// What a crash left of "Other" (see [`crashed`]), recorded with `placement`.
struct Crashed {
    clips: Vec<(i64, i64, i64)>,
    pieces: usize,
    /// "Other"'s shift in the plan when the crash came.
    shift: Option<transit_time::Samples>,
    /// Every status message the recovering engine said.
    said: Vec<String>,
}

/// [`crashed`] with "Other"'s recording timing set to `placement`.
fn crashed_as(with_return: bool, placement: &str) -> Crashed {
    let tag = match (with_return, placement) {
        (true, "monitored") => "press-return-mixed".to_string(),
        (false, "monitored") => "press-return-alone".to_string(),
        (w, p) => format!("press-return-{}-{p}", if w { "mixed" } else { "alone" }),
    };
    let tag = tag.as_str();
    let mut r = rig(Reference::Sent, false, Clock::Degraded, tag);
    let other = new_track(&mut r.t, "audio", "Other", None);
    r.t.app.run("track.input", json!({"tracks": [other.0], "input": "In 2"})).unwrap();
    r.t.app.run("mix.record_arm", json!({"tracks": [other.0], "value": true})).unwrap();
    // As monitored: its shift is 0 from its preparation (unmonitored on Auto it would be HEARD, its
    // shift `D_L` latched only after the start).
    r.t.app.run("mix.placement", json!({"track": other.0, "value": placement})).unwrap();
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
    let shift = plan.takes.iter().find(|t| t.track == other).and_then(|t| t.placement).and_then(|p| p.shift);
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
    Crashed { clips, pieces, shift, said: e.messages_since(0).to_vec() }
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

/// An accepted limit (the coordinator's ruling on the seventh builder's finding 1; a known issue):
/// a HEARD take whose Record press comes sooner than its heard delay `D_L` after Play has no press
/// lead pieces (the lead walked back by `D_L` falls in the stopped stretch before Play, where the
/// position does not move), so a crash recovers it linearly from its latch. Pinned as it is: its
/// shift (Bed's 2,400) was latched before the crash, no pieces were made, the clips it recovers,
/// and what the recovery says of it.
#[test]
fn a_heard_press_sooner_than_its_delay_after_play_recovers_linearly() {
    let c = crashed_as(false, "auto");
    assert_eq!(c.shift, Some(2_400), "its shift was latched before the crash: {:?}", c.said);
    assert_eq!(c.pieces, 0, "no press lead pieces: the walk lands before Play");
    assert_eq!(c.clips, [(4_767, 2_049, 0)], "recovered linearly from its latch, no lead piece before the loop's end");
    let said = [
        "Recovered 0.04 s from the beginning of this recording. The recording ended before the punch point.",
        "Your recording was kept from the Record press. Its timing was estimated. Check the start and any loop crossings.",
    ];
    assert_eq!(c.said, said, "what the recovery says of it");
    // Its shift was latched and applied, so it does not say it was recovered without its plug-in
    // delay (that sentence is for a shift never written, rule 3.12).
    assert!(!c.said.iter().any(|m| m == transit_engine::take_placement::MISSING_SHIFT_NOTE));
    let monitored = crashed_as(false, "monitored");
    assert!(monitored.pieces > 0, "control: the same press As monitored has its pieces");
}
