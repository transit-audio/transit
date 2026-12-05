//! ADR 0062 slice S1: the derived transport phase. The derivation precedence on plain
//! observations and the state texts. (The S1 adapter that derived the phase from the legacy
//! request slots, and its agreement tests, went with those slots at S2d: the phase is the
//! lifecycle's own.)
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, Ticket};
use transit_playback::timeline_map::Position;

const PLAN: CountIn = CountIn { frames: 96_000, beat: 24_000, per_bar: 4 };

fn ticket() -> Ticket {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    control.prepare().unwrap().ticket()
}

fn point() -> Point {
    Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } }
}

fn pass(latch: Option<Point>, admission_pending: bool, count_in: Option<CountIn>) -> PassObservation {
    PassObservation { ticket: ticket(), from: Some(0), count_in, latch, admission_pending }
}

fn derive(o: Observation) -> TransportPhase {
    TransportPhase::derive(&o)
}

#[test]
fn derived_phase_puts_an_active_render_first() {
    let everything = Observation {
        render_active: true,
        stop_tracked: true,
        stop_reason: StopReason::Reset,
        resume_at: Some(5),
        pass: Some(pass(Some(point()), true, Some(PLAN))),
        record_off_tracked: true,
        count_in_observed: true,
        play_start_tracked: true,
        playing: true,
    };
    assert_eq!(derive(everything), TransportPhase::Rendering { job: RenderJob::Live });
    let o = Observation { render_active: false, ..everything };
    assert_eq!(derive(o), TransportPhase::StopPending { then: AfterStop::Reset }, "a pending Stop comes next");
}

#[test]
fn derived_phase_never_reads_a_pending_reset_as_park() {
    let stop = |reason, resume_at| derive(Observation { stop_tracked: true, stop_reason: reason, resume_at, playing: true, ..Default::default() });
    assert_eq!(stop(StopReason::Reset, None), TransportPhase::StopPending { then: AfterStop::Reset });
    assert_eq!(stop(StopReason::Reset, Some(7)), TransportPhase::StopPending { then: AfterStop::Reset }, "Reset supersedes Resume");
    assert_eq!(stop(StopReason::Locate, Some(7)), TransportPhase::StopPending { then: AfterStop::Resume(7) });
    assert_eq!(stop(StopReason::User, None), TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
    // A take-safe locate whose resume Stop was dropped (Stop or Record cleared it) parks.
    assert_eq!(stop(StopReason::Locate, None), TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
    // The resume is still owed after its Stop retired, until the pass restarts.
    let owed = derive(Observation { stop_reason: StopReason::Locate, resume_at: Some(7), ..Default::default() });
    assert_eq!(owed, TransportPhase::StopPending { then: AfterStop::Resume(7) });
}

#[test]
fn derived_phase_orders_the_pass_by_latch_count_in_admission_then_clock_wait() {
    let o =
        |pass, count_in_observed| Observation { pass: Some(pass), count_in_observed, play_start_tracked: true, playing: true, ..Default::default() };
    let p = pass(Some(point()), true, Some(PLAN));
    assert_eq!(derive(o(p, true)), TransportPhase::Recording { latch: point(), count_in: Some(PLAN) }, "the Started latch first");
    let p = pass(None, true, Some(PLAN));
    assert_eq!(derive(o(p, true)), TransportPhase::CountIn { ticket: p.ticket, from: 0, plan: PLAN }, "then an observed count-in");
    assert_eq!(derive(o(p, false)), TransportPhase::RecordPending { ticket: p.ticket, from: Some(0), count_in: Some(PLAN) });
    let p = pass(None, false, None);
    assert_eq!(derive(o(p, false)), TransportPhase::WaitingForClock { ticket: p.ticket, from: Some(0), count_in: None });
    // An observed count-in the pass did not send (no plan) is no count-in phase.
    assert_eq!(derive(o(p, true)), TransportPhase::WaitingForClock { ticket: p.ticket, from: Some(0), count_in: None });
}

#[test]
fn derived_phase_record_off_alone_is_not_a_pass() {
    let off = Observation { record_off_tracked: true, ..Default::default() };
    assert_eq!(derive(off), TransportPhase::Stopped);
    assert_eq!(derive(Observation { playing: true, ..off }), TransportPhase::Playing);
}

#[test]
fn derived_phase_takes_a_play_group_then_playback_then_stopped() {
    let o = Observation { play_start_tracked: true, playing: true, ..Default::default() };
    assert_eq!(derive(o), TransportPhase::StartPending);
    assert_eq!(derive(Observation { play_start_tracked: false, ..o }), TransportPhase::Playing);
    assert_eq!(derive(Observation::default()), TransportPhase::Stopped);
}

#[test]
fn state_text_names_the_waits() {
    let t = ticket();
    let text = |phase| state_text(&phase, false);
    assert_eq!(text(TransportPhase::StartPending), Some("Play pending"));
    assert_eq!(text(TransportPhase::RecordPending { ticket: t, from: Some(0), count_in: Some(PLAN) }), Some("Count-in"));
    assert_eq!(text(TransportPhase::RecordPending { ticket: t, from: None, count_in: None }), Some("Record pending"));
    assert_eq!(text(TransportPhase::CountIn { ticket: t, from: 0, plan: PLAN }), Some("Count-in"));
    assert_eq!(text(TransportPhase::WaitingForClock { ticket: t, from: None, count_in: None }), Some("Record pending"));
    assert_eq!(text(TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } }), Some("Stop pending"));
    assert_eq!(text(TransportPhase::StopPending { then: AfterStop::Resume(3) }), Some("Stop pending"));
    for quiet in [
        TransportPhase::Stopped,
        TransportPhase::Playing,
        TransportPhase::Recording { latch: point(), count_in: None },
        TransportPhase::StopPending { then: AfterStop::Reset },
        TransportPhase::Rendering { job: RenderJob::Live },
    ] {
        assert_eq!(text(quiet), None, "{quiet:?}");
        assert_eq!(state_text(&quiet, true), Some("All MIDI notes off pending"), "{quiet:?}");
    }
    assert_eq!(state_text(&TransportPhase::StartPending, true), Some("Play pending"), "the phase's text outranks the release");
}
