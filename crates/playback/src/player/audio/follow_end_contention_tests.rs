//! Where a recording ends when the publication that ends it overlaps the callback's read
//! (`follow_slot_gate`): the harness of `follow_end_tests`, with the follower on a second thread. A
//! writer that finishes within the read's attempts changes nothing. One that does not ends the
//! recording one block later, or, when it was the last Clock that was missed, where the Clock before
//! it says.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_end_tests::{EVENT, Recorded, master};
use super::follow_slot_gate::hold;
use super::follow_tests::{BASE, BLOCK, Ev};
use super::start::{EndCause, PassEnd};
use super::tests::make;
use super::*;
use crate::player::follow::publish::ReadoutWriter;
use crate::player::ingress::follow_source::FollowSource;

/// The attempts of one read.
const BUDGET: usize = 16;

/// Records up to the first callback that has a message from `at` (ns after `BASE`) in it, holds what
/// `write` publishes in the callbacks after that until the read's attempt `let_go` (none: until the
/// recording has ended or `held` callbacks ran), and says where the recording ended.
fn ends(script: Vec<(u64, Ev)>, at: u64, collision: Option<(Option<usize>, usize)>, write: fn(&mut FollowSource, &mut ReadoutWriter)) -> PassEnd {
    let mut it = Recorded::new(Presentation::Map, 48_000, script);
    while !it.run.arrives(BASE + at) {
        it.run.block(&it.script, false);
    }
    it.run.offer(&it.script);
    if let Some((let_go, held)) = collision {
        let before = it.run.slot.rendered().missed;
        let (run, reader) = (&mut it.run, &it.reader);
        let (source, display, audio, control) = (&mut run.source, &mut run.display, &mut run.audio, &mut run.control);
        let reads = || {
            let mut out = [0.0; BLOCK * 2];
            for _ in 0..held {
                audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
                control.service(&mut make);
                if reader.ended().is_some() {
                    break;
                }
            }
        };
        let ((), attempts) = hold(&run.slot, let_go, || write(source, display), reads);
        let missed = run.slot.rendered().missed - before;
        match let_go {
            Some(_) => assert_eq!(missed, 0, "let go within the read"),
            None => assert_eq!((missed > 0, missed as usize * BUDGET), (true, attempts), "every read held was given up, and counted"),
        }
    } else {
        write(&mut it.run.source, &mut it.run.display);
    }
    for _ in 0..400 {
        if let Some(end) = it.reader.ended() {
            return end;
        }
        it.run.block(&it.script, false);
    }
    panic!("the recording never ended");
}

/// The same end, `blocks` callbacks later and as far on as the playhead went in them (the master is at
/// the session's own tempo: a sample per frame, but for the correction's one percent).
fn later(end: PassEnd, than: PassEnd, blocks: usize) {
    let frames = (blocks * BLOCK) as u64;
    assert_eq!((end.cause, end.output_frame), (than.cause, than.output_frame + frames));
    let went = (end.sample - than.sample) as f64;
    assert!((went - frames as f64).abs() <= 0.01 * frames as f64 + 1.0, "{went} samples in {frames} frames");
}

#[test]
fn a_recording_ended_by_a_stop_ends_at_the_block_that_reads_it() {
    let script = || master(120.0, u64::MAX, &[(EVENT, Ev::Stop)]);
    let alone = ends(script(), EVENT, None, FollowSource::apply);
    assert_eq!(alone.cause, EndCause::Stopped);
    for at in [2, BUDGET] {
        assert_eq!(ends(script(), EVENT, Some((Some(at), 1)), FollowSource::apply), alone, "let go at attempt {at}");
    }
    later(ends(script(), EVENT, Some((None, 1)), FollowSource::apply), alone, 1);
}

#[test]
fn a_recording_whose_source_goes_away_ends_at_the_block_that_reads_it() {
    let script = || master(120.0, EVENT - 10_000_000, &[]);
    let gone = |source: &mut FollowSource, _: &mut ReadoutWriter| drop(source.withdraw());
    let alone = ends(script(), EVENT, None, gone);
    assert_eq!(alone.cause, EndCause::SourceGone);
    for at in [2, BUDGET] {
        assert_eq!(ends(script(), EVENT, Some((Some(at), 1)), gone), alone, "let go at attempt {at}");
    }
    later(ends(script(), EVENT, Some((None, 1)), gone), alone, 1);
}

/// The last Clock before a silence. Read within the budget, the recording ends as Clock Lost a beat
/// after it. Held for good, the callback hears of it no more than if it had never come, and the
/// recording ends a beat after the Clock before it.
#[test]
fn a_recording_ended_by_clock_lost_ends_a_beat_after_the_last_clock_read() {
    let script = || master(120.0, EVENT + 10_000_000, &[]);
    let last = script().last().unwrap().0 - BASE;
    let alone = ends(script(), last, None, FollowSource::apply);
    assert_eq!(alone.cause, EndCause::ClockLost);
    for at in [2, BUDGET] {
        assert_eq!(ends(script(), last, Some((Some(at), 1)), FollowSource::apply), alone, "let go at attempt {at}");
    }
    let mut without = script();
    without.pop();
    let before = ends(without, last, None, |_, _| {});
    assert_eq!(before.cause, EndCause::ClockLost);
    assert!(before.output_frame < alone.output_frame, "{before:?} {alone:?}");
    assert_eq!(ends(script(), last, Some((None, 400)), FollowSource::apply), before, "held for good");
}
