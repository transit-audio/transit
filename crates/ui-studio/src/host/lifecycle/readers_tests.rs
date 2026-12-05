//! ADR 0062 section 8: the capabilities with a host, phase by phase.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::host::lifecycle::{ParkEnd, RenderJob};
use std::time::Duration;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, Ticket};
use transit_playback::timeline_map::Position;

const PLAN: CountIn = CountIn { frames: 96_000, beat: 24_000, per_bar: 4 };

fn ticket() -> Ticket {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    control.prepare().unwrap().ticket()
}

fn every_phase() -> Vec<TransportPhase> {
    let t = ticket();
    let latch = Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } };
    vec![
        TransportPhase::Stopped,
        TransportPhase::StartPending,
        TransportPhase::Playing,
        TransportPhase::RecordPending { ticket: t, from: Some(0), count_in: Some(PLAN) },
        TransportPhase::CountIn { ticket: t, from: 0, plan: PLAN },
        TransportPhase::WaitingForClock { ticket: t, from: None, count_in: None },
        TransportPhase::Recording { latch, count_in: None },
        TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } },
        TransportPhase::StopPending { then: AfterStop::Resume(10) },
        TransportPhase::StopPending { then: AfterStop::Reset },
        TransportPhase::Rendering { job: RenderJob::Live },
    ]
}

#[test]
fn record_engaged_from_record_pending_through_resume_and_never_while_parking_or_resetting() {
    for phase in every_phase() {
        let want = matches!(
            phase,
            TransportPhase::RecordPending { .. }
                | TransportPhase::CountIn { .. }
                | TransportPhase::WaitingForClock { .. }
                | TransportPhase::Recording { .. }
                | TransportPhase::StopPending { then: AfterStop::Resume(_) }
        );
        assert_eq!(capabilities(&phase, &Ledger::<u64>::default(), Beside::default()).record_engaged, want, "{phase:?}");
    }
}

#[test]
fn exclusive_ok_only_when_stopped_with_nothing_outstanding() {
    let idle = Ledger::<u64>::default();
    for phase in every_phase() {
        assert_eq!(capabilities(&phase, &idle, Beside::default()).exclusive_ok, phase == TransportPhase::Stopped, "{phase:?}");
    }
    let stopped = TransportPhase::Stopped;
    let blocked = |l: &Ledger<u64>, b: Beside| !capabilities(&stopped, l, b).exclusive_ok;
    // Anything tracked (a Locate, a release), an owed Stop, held or deferred work, a take to
    // finalize, a fault or a render keeps it false.
    let mut locate = Ledger::<u64>::default();
    locate.locate(1, 0);
    let mut release = Ledger::<u64>::default();
    release.release(1);
    let mut owed = Ledger::<u64>::default();
    owed.owe_stop(Duration::ZERO);
    assert!(blocked(&locate, Beside::default()));
    assert!(blocked(&release, Beside::default()));
    assert!(blocked(&owed, Beside::default()));
    for b in [
        Beside { held: true, ..Beside::default() },
        Beside { deferred: 1, ..Beside::default() },
        Beside { take_resources: true, ..Beside::default() },
        Beside { faulted: true, ..Beside::default() },
    ] {
        assert!(blocked(&idle, b), "{b:?}");
    }
    // A render blocks through its phase (S2e: the render-running interlock is gone).
    assert!(!capabilities(&TransportPhase::Rendering { job: RenderJob::Live }, &idle, Beside::default()).exclusive_ok);
}

#[test]
fn a_tracked_record_off_keeps_finalizing_and_exclusive_ok_false() {
    let mut l = Ledger::<u64>::default();
    l.record_off(1);
    let c = capabilities(&TransportPhase::Stopped, &l, Beside::default());
    assert!(c.finalizing && c.work_outstanding && !c.exclusive_ok);
    assert_eq!(l.receipt(0, 1), super::super::ledger::Retired::RecordOff);
    let c = capabilities(&TransportPhase::Stopped, &l, Beside::default());
    assert!(!c.finalizing && !c.work_outstanding && c.exclusive_ok);
}

#[test]
fn the_host_predicates_follow_the_phase() {
    for phase in every_phase() {
        let parked = matches!(phase, TransportPhase::StopPending { then: AfterStop::Park { .. } | AfterStop::Reset });
        assert_eq!(running(&phase), phase != TransportPhase::Stopped && !parked, "{phase:?}");
        assert_eq!(transport_active(&phase), phase != TransportPhase::Stopped, "{phase:?}");
    }
    let idle = Ledger::<u64>::default();
    assert!(sync_allowed(&TransportPhase::Playing, &idle));
    assert!(sync_allowed(&TransportPhase::Stopped, &idle));
    assert!(!sync_allowed(&TransportPhase::Rendering { job: RenderJob::Live }, &idle));
    let mut start = Ledger::<u64>::default();
    start.start(1);
    assert!(!sync_allowed(&TransportPhase::StartPending, &start));
}

/// Owed by S1 (#739): a Resume whose Stop has retired while its record-off has not still reads as
/// stopping to resume: the Stop frontier only schedules the Resume check, the check does not hold
/// while the record-off is tracked, and the pass stays record-engaged and finalizing.
#[test]
fn a_resume_whose_stop_retired_before_its_record_off_still_reads_as_stopping_to_resume() {
    use super::super::effects_testing::Applied;
    use crate::host::lifecycle::{Effect, Event, Facts, RecordPrep, RecordStart, next};
    let resume = TransportPhase::StopPending { then: AfterStop::Resume(48_000) };
    // A take-safe locate during a recording, from the reducer's own effects: Stop first, then the
    // pass finalization with its record-off (tables A legend, `!`).
    let latch = Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } };
    let recording = TransportPhase::Recording { latch, count_in: None };
    let locate = next(&recording, &Event::Locate(48_000), &Facts::default());
    assert_eq!(locate.phase, resume);
    let mut applied = Applied::default();
    let [stop, record_off] = applied.apply(&locate.effects)[..] else { panic!("{:?}", locate.effects) };
    let requests = &mut applied.ledger;
    // The Stop's frontier arrives first; the record-off's receipt has not.
    assert!(requests.frontiers(0, stop, 0).stops);
    let facts = Facts { tracked: requests.tracked(), position: 10, cursor: 10, ..Facts::default() };
    let frontier = next(&resume, &Event::StopFrontier, &facts);
    assert_eq!(frontier.phase, resume);
    assert_eq!(frontier.effects, vec![Effect::ResumeCheck]);
    let start = RecordStart { ticket: ticket(), from: Some(48_000), count_in: None };
    let check = next(&resume, &Event::ResumeCheck(RecordPrep::Ready(start)), &facts);
    assert_eq!((check.phase, check.effects.len()), (resume, 0), "no Record start while the record-off is tracked");
    let c = capabilities(&resume, requests, Beside::default());
    assert!(c.record_engaged && c.finalizing && c.work_outstanding && !c.exclusive_ok);
    // Its receipt retires it; the check then holds and submits the full Record start at the target.
    assert_eq!(requests.receipt(0, record_off), super::super::ledger::Retired::RecordOff);
    let facts = Facts { tracked: requests.tracked(), ..facts };
    let check = next(&resume, &Event::ResumeCheck(RecordPrep::Ready(start)), &facts);
    assert_eq!(check.effects, vec![Effect::SubmitRecord(start)]);
    assert!(matches!(check.phase, TransportPhase::RecordPending { from: Some(48_000), .. }));
}
