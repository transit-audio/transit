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
    locate.locate(1);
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
        Beside { render: true, ..Beside::default() },
    ] {
        assert!(blocked(&idle, b), "{b:?}");
    }
}

#[test]
fn a_tracked_record_off_keeps_finalizing_and_exclusive_ok_false() {
    let mut l = Ledger::<u64>::default();
    l.record_off(1);
    let c = capabilities(&TransportPhase::Stopped, &l, Beside::default());
    assert!(c.finalizing && c.work_outstanding && !c.exclusive_ok);
    assert_eq!(l.receipt(1), super::super::ledger::Retired::RecordOff);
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
    assert!(sync_allowed(&TransportPhase::Playing, &idle, false));
    assert!(!sync_allowed(&TransportPhase::Stopped, &idle, true));
    assert!(!sync_allowed(&TransportPhase::Rendering { job: RenderJob::Live }, &idle, false));
    let mut start = Ledger::<u64>::default();
    start.start(1);
    assert!(!sync_allowed(&TransportPhase::StartPending, &start, false));
}
