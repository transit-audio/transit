//! The integration path (ADR 0062 S2d), unit-tested apart from the app: sequences of commands,
//! receipts, frontiers, stages and faults through [`Lifecycle`] with a fake [`Port`] that records
//! every call in the order it happened, with the ledger's state at host calls. The record's named
//! S2d gates run on the device-free Player through the attached host (`host/gates_tests.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::host::lifecycle::{
    AfterStop, CancelReason, DEFERRED_LIMIT, Disposition, Message, OWED_STOP_DEADLINE, ParkEnd, RecordPrep, Refusal, RenderJob,
};
use std::collections::VecDeque;
use transit_playback::CountIn;
use transit_playback::timeline_map::Position;

/// One call the adapter made, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Submit(Submission, Submitted<u64>),
    /// A host effect, and whether the ledger was idle when it ran.
    Host(Effect, bool),
    Finish {
        faulted: bool,
    },
    RecordRefused,
    AdmitHeld(Held),
}

/// A Player that tracks every submission under the next sequence unless a scripted answer says
/// otherwise; a finalization submits its record-off the same way; a render cancel returns the
/// scripted render Stops.
#[derive(Default)]
struct FakePort {
    next: u64,
    script: VecDeque<Submitted<u64>>,
    render_stops: Vec<Submitted<u64>>,
    calls: Vec<Call>,
    /// The ledger at each host call: the effect, the tracked requests, the owed Stop.
    snapshots: Vec<(Effect, crate::host::lifecycle::Tracked, Option<Duration>)>,
}

impl FakePort {
    fn answer(&mut self) -> Submitted<u64> {
        self.script.pop_front().unwrap_or_else(|| {
            self.next += 1;
            Submitted::Tracked(self.next)
        })
    }

    fn last(&self) -> u64 {
        self.next
    }

    fn hosts(&self) -> Vec<Effect> {
        self.calls.iter().filter_map(|c| if let Call::Host(e, _) = c { Some(*e) } else { None }).collect()
    }

    fn position(&self, want: &Call) -> usize {
        self.calls.iter().position(|c| c == want).unwrap_or_else(|| panic!("{want:?} not in {:?}", self.calls))
    }

    fn submitted(&self) -> usize {
        self.calls.iter().filter(|c| matches!(c, Call::Submit(..))).count()
    }
}

impl Port<u64> for FakePort {
    fn submit(&mut self, submission: Submission) -> Submitted<u64> {
        let answer = self.answer();
        self.calls.push(Call::Submit(submission, answer.clone()));
        answer
    }

    fn host(&mut self, effect: Effect, requests: &Ledger<u64>) -> Vec<Submitted<u64>> {
        self.calls.push(Call::Host(effect, requests.idle()));
        self.snapshots.push((effect, requests.tracked(), requests.owed_since()));
        if matches!(effect, Effect::CancelRender(_) | Effect::TrackRenderObligations) { std::mem::take(&mut self.render_stops) } else { Vec::new() }
    }

    fn finish_pass(&mut self, faulted: bool, _count_in: Option<CountIn>) -> Option<Submitted<u64>> {
        self.calls.push(Call::Finish { faulted });
        let answer = self.answer();
        self.calls.push(Call::Submit(Submission::RecordOff, answer.clone()));
        Some(answer)
    }

    fn record_refused(&mut self, _start: RecordStart) {
        self.calls.push(Call::RecordRefused);
    }

    fn admit_held(&mut self, held: Held) {
        self.calls.push(Call::AdmitHeld(held));
    }
}

type L = Lifecycle<u64, &'static str>;

const PLAN: CountIn = CountIn { frames: 96_000, beat: 24_000, per_bar: 4 };
const PARK: TransportPhase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } };

fn ticket() -> Ticket {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    control.prepare().unwrap().ticket()
}

fn latch() -> Point {
    Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } }
}

/// Admit `event` with observation `o` and apply it.
fn admit(l: &mut L, port: &mut FakePort, event: Event, o: Observed) -> Applied<&'static str> {
    l.admit(cmd(event), o, None, Duration::ZERO, port)
}

/// Deliver a drained event and apply it.
fn deliver(l: &mut L, port: &mut FakePort, tagged: Tagged<Event>, o: Observed) -> Applied<&'static str> {
    l.deliver(tagged, o, Duration::ZERO, port).expect("current runtime")
}

/// A host event (commands, observations, timers): the only kind `next` takes.
fn cmd(event: Event) -> HostEvent {
    HostEvent::new(event).expect("a host event, not one drained from a Player")
}

fn playing() -> Observed {
    Observed { playing: true, ..Observed::default() }
}

fn recording() -> TransportPhase {
    TransportPhase::Recording { latch: latch(), count_in: None }
}

#[test]
fn play_a_then_record_retires_a_without_a_phase_change() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let a = port.last();
    let t = ticket();
    admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: None })), Observed::default());
    let rp = l.phase;
    assert!(matches!(rp, TransportPhase::RecordPending { .. }), "{rp:?}");
    let receipt = l.receipt(0, a, ReceiptKind::Applied).unwrap();
    assert_eq!(receipt.event(), Event::PlayApplied(PlayOf::Group { current: true, newest: false }));
    assert_eq!(l.requests.tracked().starts, 0, "retired before the reducer runs");
    deliver(&mut l, &mut port, receipt, Observed::default());
    assert_eq!(l.phase, rp);
    assert!(l.requests.record_tracked(t));
}

#[test]
fn a_stage_before_the_record_receipt_moves_the_phase_and_started_never_regresses() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    let t = ticket();
    admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: Some(PLAN) })), Observed::default());
    let record = port.last();
    let counting = l.stage(0, t, Stage::CountingIn).unwrap();
    deliver(&mut l, &mut port, counting, Observed::default());
    assert!(matches!(l.phase, TransportPhase::CountIn { .. }), "{:?}", l.phase);
    assert!(l.requests.record_tracked(t));
    let started = l.stage(0, t, Stage::Started(latch())).unwrap();
    deliver(&mut l, &mut port, started, playing());
    assert!(matches!(l.phase, TransportPhase::Recording { count_in: Some(_), .. }), "B10: the plan rides in the phase: {:?}", l.phase);
    assert!(l.requests.record_tracked(t), "Started does not retire Record");
    let receipt = l.receipt(0, record, ReceiptKind::Applied).unwrap();
    assert_eq!(receipt.event(), Event::RecordAdmitted(t));
    let before = l.phase;
    deliver(&mut l, &mut port, receipt, playing());
    assert_eq!(l.phase, before);
    assert!(!l.requests.record_tracked(t));
}

#[test]
fn a_failed_start_retires_record_finalizes_and_goes_where_the_transport_is() {
    for is_playing in [false, true] {
        let (mut l, mut port) = (L::default(), FakePort::default());
        let o = Observed { playing: is_playing, ..Observed::default() };
        let t = ticket();
        let from = if is_playing { None } else { Some(0) };
        admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: t, from, count_in: None })), o);
        let failed = l.stage(0, t, Stage::Failed(StartFailure::Clock)).unwrap();
        assert!(!l.requests.record_tracked(t), "the Failed stage retires Record before the reducer");
        deliver(&mut l, &mut port, failed, o);
        assert_eq!(l.phase, if is_playing { TransportPhase::Playing } else { TransportPhase::Stopped });
        assert!(port.calls.contains(&Call::Finish { faulted: false }));
        assert!(port.hosts().contains(&Effect::Message(Message::StageFailure(StartFailure::Clock))));
        assert!(l.requests.tracked().record_off, "the finalization's record-off is tracked");
    }
}

#[test]
fn half_speed_is_set_on_the_player_before_the_start_is_submitted() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::HalfSpeed, Observed::default());
    let speed = port.position(&Call::Host(Effect::SetSpeed(Speed::Half), true));
    let start = port.calls.iter().position(|c| matches!(c, Call::Submit(Submission::Start(StartCommand::HalfSpeed), _))).unwrap();
    assert!(speed < start, "{:?}", port.calls);
}

#[test]
fn a_pass_ending_stop_is_submitted_before_finalization_and_its_record_off() {
    for event in [Event::Stop, Event::Locate(48_000)] {
        let (mut l, mut port) = (L::default(), FakePort::default());
        l.phase = recording();
        admit(&mut l, &mut port, event, playing());
        let stop = port.calls.iter().position(|c| matches!(c, Call::Submit(Submission::Stop, _))).unwrap();
        let finish = port.position(&Call::Finish { faulted: false });
        let record_off = port.calls.iter().position(|c| matches!(c, Call::Submit(Submission::RecordOff, _))).unwrap();
        assert!(stop < finish && finish < record_off, "{event:?}: {:?}", port.calls);
    }
}

#[test]
fn a_refused_stop_out_of_a_pass_stays_owed_and_finalization_still_runs() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = recording();
    port.script.push_back(Submitted::Refused("refused".into()));
    let step = l.next(&cmd(Event::Stop), playing());
    let applied = l.apply(step, None, Duration::from_millis(5), &mut port);
    assert_eq!(applied.refused, vec![Submission::Stop]);
    assert_eq!(l.requests.owed_since(), Some(Duration::from_millis(5)));
    assert!(port.calls.contains(&Call::Finish { faulted: false }), "finalization is not skipped");
    assert!(l.requests.tracked().record_off);
    assert_eq!(l.phase, PARK);
}

#[test]
fn a_faulted_stop_out_of_a_pass_enters_r13_cleanup_without_new_facts() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = recording();
    port.script.push_back(Submitted::Faulted);
    let applied = admit(&mut l, &mut port, Event::Stop, playing());
    assert!(applied.faulted);
    assert!(l.requests.idle(), "no fact and no owed Stop");
    assert_eq!(l.phase, recording(), "the phase the transition began in, for R13 to clean up");
    assert!(!port.calls.iter().any(|c| matches!(c, Call::Finish { .. })), "nothing after the Faulted refusal");
    admit(&mut l, &mut port, Event::PlayerFaulted, playing());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(port.calls.contains(&Call::Finish { faulted: true }), "R13 finalizes with Player errors ignored");
    assert!(l.faulted && l.requests.idle(), "its record-off creates no fact");
}

#[test]
fn a_locally_refused_start_keeps_the_phase_and_applies_nothing_after_it() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    port.script.push_back(Submitted::Refused("refused".into()));
    let applied = admit(&mut l, &mut port, Event::Play, Observed::default());
    assert_eq!(applied.refused, vec![Submission::Start(StartCommand::Play)]);
    assert_eq!(l.phase, TransportPhase::Stopped, "no StartPending without a request that could resolve it");
    assert_eq!(l.requests.group().members, 0);
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Playing;
    port.script.push_back(Submitted::Refused("refused".into()));
    admit(&mut l, &mut port, Event::PlayExact(700), playing());
    assert_eq!(l.phase, TransportPhase::Playing);
    // Section 9 while `pass_guards=false`: the attempted PlayExact wrote retained := at before its
    // submission, which refused locally; nothing after the refusal was applied.
    assert_eq!(port.hosts(), vec![Effect::SetRetained(700)], "retained written before the refused submission, nothing after it");
    // With the final cells (S2e) the cell's retained write follows the submission, so a refused
    // submission leaves the retained position alone.
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.selectors = crate::host::lifecycle::Selectors::FINAL;
    l.phase = TransportPhase::Playing;
    port.script.push_back(Submitted::Refused("refused".into()));
    admit(&mut l, &mut port, Event::PlayExact(700), playing());
    assert!(!port.hosts().contains(&Effect::SetRetained(700)), "the final cell writes retained only after its submission");
}

#[test]
fn a_locally_refused_record_keeps_the_phase_and_cleans_up_its_preparation() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    let t = ticket();
    port.script.push_back(Submitted::Refused("refused".into()));
    let applied =
        admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: None })), Observed::default());
    assert!(matches!(applied.refused[..], [Submission::Record(_)]));
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(!l.requests.record_tracked(t));
    assert!(port.calls.contains(&Call::RecordRefused));
}

#[test]
fn a_multi_request_command_keeps_its_first_request_when_the_second_is_refused() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Locate(48_000), Observed::default());
    port.script.push_back(Submitted::Refused("refused".into()));
    let applied = admit(&mut l, &mut port, Event::Play, Observed { cursor: 48_000, ..Observed::default() });
    assert_eq!(applied.refused, vec![Submission::Start(StartCommand::Play)]);
    assert!(port.hosts().contains(&Effect::SetCursor(48_000)) && port.hosts().contains(&Effect::SetRetained(48_000)));
    assert_eq!(l.phase, TransportPhase::Stopped);
}

#[test]
fn a_fault_retires_every_request_and_faulted_submissions_create_nothing() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    admit(&mut l, &mut port, Event::AllNotesOff, Observed::default());
    assert!(!l.requests.idle());
    admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(l.faulted && l.requests.idle());
    for event in [Event::Stop, Event::AllNotesOff] {
        port.script.push_back(Submitted::Faulted);
        let applied = admit(&mut l, &mut port, event, Observed::default());
        assert!(applied.faulted, "{event:?}");
        assert!(l.requests.idle(), "{event:?}: no fact, no owed Stop");
        admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
    }
    assert_eq!(l.next(&cmd(Event::Play), Observed::default()).result, Err(Refusal::Faulted));
}

#[test]
fn the_deadline_calls_fault_runtime_before_cleanup() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let first = Duration::from_millis(100);
    port.script.push_back(Submitted::Refused("refused".into()));
    let stop = l.next(&cmd(Event::Stop), Observed::default());
    l.apply(stop, None, first, &mut port);
    assert_eq!(l.phase, PARK);
    assert_eq!(l.requests.owed_since(), Some(first));
    port.script.push_back(Submitted::Refused("refused".into()));
    let retry = l.next(&cmd(Event::OwedStop { now: first + Duration::from_secs(1) }), Observed::default());
    l.apply(retry, None, first + Duration::from_secs(1), &mut port);
    assert_eq!(l.requests.owed_since(), Some(first), "the earliest unsent deadline is kept");
    // At the deadline playback may still read as playing (the next audio callback stops it).
    let at = first + OWED_STOP_DEADLINE;
    let deadline = l.next(&cmd(Event::OwedStop { now: at }), playing());
    l.apply(deadline, None, at, &mut port);
    // fault_runtime() ran while the facts were still there; the retirement ran after it (its host
    // part sees the facts it retires, the ledger is empty right after).
    let fault = port.position(&Call::Host(Effect::FaultRuntime, false));
    let retire = port.position(&Call::Host(Effect::RetireAll, false));
    assert!(fault < retire, "{:?}", port.calls);
    assert!(l.faulted && l.requests.idle());
    assert_eq!(l.phase, TransportPhase::Stopped);
}

#[test]
fn a_render_cancel_runs_before_the_retirement_that_covers_its_stops() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.selectors = crate::host::lifecycle::Selectors::FINAL;
    l.phase = TransportPhase::Rendering { job: RenderJob::Live };
    port.render_stops = vec![Submitted::Tracked(42), Submitted::Refused("refused".into())];
    admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
    let cancel = port.position(&Call::Host(Effect::CancelRender(CancelReason::Fault), true));
    let retire = port.position(&Call::Host(Effect::RetireAll, false));
    assert!(cancel < retire);
    // Between them the cancel's Stops were booked: one tracked, one owed; the retirement then
    // covered them.
    let (_, tracked, owed) = port.snapshots.iter().find(|(e, ..)| *e == Effect::RetireAll).copied().unwrap();
    assert_eq!((tracked.render_stops, owed), (1, Some(Duration::ZERO)));
    assert!(l.requests.idle(), "neither tracked nor owed after the retirement");
    assert_eq!(l.phase, TransportPhase::Stopped);
}

#[test]
fn a_faulted_render_stop_from_a_cancel_or_a_poll_requests_r13() {
    for event in [Event::RenderCancel(CancelReason::Dialog), Event::RenderPoll] {
        let (mut l, mut port) = (L::default(), FakePort::default());
        l.selectors = crate::host::lifecycle::Selectors::FINAL;
        l.phase = TransportPhase::Rendering { job: RenderJob::Live };
        port.render_stops = vec![Submitted::Tracked(7), Submitted::Faulted, Submitted::Refused("refused".into())];
        let applied = admit(&mut l, &mut port, event, Observed::default());
        assert!(applied.faulted, "{event:?}: the host feeds R13 next");
        assert_eq!(l.phase, TransportPhase::Rendering { job: RenderJob::Live }, "{event:?}: the phase the transition began in");
        // The bookkeeping of the other returned Stops is kept; the Faulted one is no fact.
        assert_eq!(l.requests.tracked().render_stops, 1, "{event:?}");
        assert_eq!(l.requests.owed_since(), Some(Duration::ZERO), "{event:?}");
        admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
        assert!(l.faulted && l.requests.idle());
        assert_eq!(l.phase, TransportPhase::Stopped);
    }
}

#[test]
fn a_successful_retry_tracks_the_stop_and_clears_the_obligation() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    port.script.push_back(Submitted::Refused("refused".into()));
    admit(&mut l, &mut port, Event::Stop, Observed::default());
    let retry = l.next(&cmd(Event::OwedStop { now: Duration::from_millis(10) }), Observed::default());
    l.apply(retry, None, Duration::from_millis(10), &mut port);
    assert_eq!(l.requests.owed_since(), None);
    assert_eq!(l.requests.tracked().stops, 1);
}

#[test]
fn stale_runtime_work_never_acts_on_the_replacement() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let old_runtime = l.requests.runtime();
    let old_play = port.last();
    l.player_retired();
    admit(&mut l, &mut port, Event::OldPlayerRetired, Observed::default());
    let mut new_port = FakePort::default();
    admit(&mut l, &mut new_port, Event::Play, Observed::default());
    assert_eq!(new_port.last(), old_play, "the new lane reuses the sequence");
    assert_eq!(l.receipt(old_runtime, old_play, ReceiptKind::Refused { newest: false }), None);
    assert!(l.frontiers(old_runtime, 99, 99).is_empty());
    assert_eq!(l.stage(old_runtime, ticket(), Stage::Cancelled), None);
    assert_eq!(l.requests.tracked().starts, 1);
}

#[test]
fn an_event_built_before_a_replacement_is_not_delivered_after_it() {
    // Review counterexample: the old Play's applied receipt is drained and queued, the Player is
    // replaced, a new Play is submitted, then the queued event is delivered.
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let queued = l.receipt(0, port.last(), ReceiptKind::Applied).unwrap();
    assert_eq!(queued.event(), Event::PlayApplied(PlayOf::Group { current: true, newest: false }));
    l.player_retired();
    admit(&mut l, &mut port, Event::OldPlayerRetired, Observed::default());
    let mut new_port = FakePort::default();
    admit(&mut l, &mut new_port, Event::Play, Observed::default());
    assert_eq!(l.deliver(queued, Observed::default(), Duration::ZERO, &mut new_port), None, "rejected at delivery: nothing applied");
    assert!(!l.requests.group().applied, "the new group's applied bit is untouched");
    let refused = l.receipt(l.requests.runtime(), new_port.last(), ReceiptKind::Refused { newest: false }).unwrap();
    deliver(&mut l, &mut new_port, refused, Observed::default());
    assert_eq!(l.phase, TransportPhase::Stopped, "nothing applied, no playback: Stopped");
}

#[test]
fn a_compatibility_start_joins_the_group_of_a_tracked_play() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    assert_eq!(l.selectors, crate::host::lifecycle::Selectors::S2D);
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let a = port.last();
    admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: ticket(), from: Some(0), count_in: None })), Observed::default());
    let applied = admit(&mut l, &mut port, Event::PlayExact(500), Observed::default());
    assert_eq!(applied.step.result, Ok(Disposition::Submitted));
    assert_eq!(l.requests.group().members, 2);
    assert_eq!(l.receipt(0, a, ReceiptKind::Applied).map(|t| t.event()), Some(Event::PlayApplied(PlayOf::Group { current: true, newest: false })));
}

#[test]
fn a_newer_start_replaces_the_held_one_and_is_released_at_completion() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let receipt = l.receipt(0, port.last(), ReceiptKind::Applied).unwrap();
    deliver(&mut l, &mut port, receipt, playing());
    admit(&mut l, &mut port, Event::Stop, playing());
    let stop = port.last();
    assert_eq!(admit(&mut l, &mut port, Event::Play, Observed::default()).step.result, Ok(Disposition::Held));
    assert_eq!(admit(&mut l, &mut port, Event::TogglePlay, Observed::default()).step.result, Ok(Disposition::Held));
    assert_eq!(l.held.get(), Some(Held { start: StartCommand::TogglePlay, generation: 0 }));
    assert_eq!(port.calls.iter().filter(|c| matches!(c, Call::Submit(Submission::Start(_), _))).count(), 1, "D4: nothing submitted beside the Stop");
    let frontier = l.frontiers(0, stop, 0);
    assert_eq!(frontier.len(), 1);
    deliver(&mut l, &mut port, frontier[0], Observed::default());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(port.calls.contains(&Call::AdmitHeld(Held { start: StartCommand::TogglePlay, generation: 0 })));
    assert_eq!(l.held.get(), None);
}

#[test]
fn park_target_and_return_to_zero_follow_the_last_command() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Playing;
    admit(&mut l, &mut port, Event::Stop, playing());
    let stop = port.last();
    admit(&mut l, &mut port, Event::Stop, playing());
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::ReturnToZero } });
    let submitted = port.submitted();
    admit(&mut l, &mut port, Event::Locate(4_800), playing());
    admit(&mut l, &mut port, Event::LoopChanged, playing());
    assert_eq!(port.submitted(), submitted, "D5: nothing sent to a stopping Player");
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::Target(4_800) } });
    let frontier = l.frontiers(0, stop, 0);
    deliver(&mut l, &mut port, frontier[0], Observed::default());
    assert!(port.hosts().contains(&Effect::SetRetained(4_800)) && port.hosts().contains(&Effect::SetCursor(4_800)));
    assert!(!port.hosts().contains(&Effect::ReturnToZero));
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Playing;
    admit(&mut l, &mut port, Event::Stop, playing());
    let stop = port.last();
    admit(&mut l, &mut port, Event::Locate(4_800), playing());
    admit(&mut l, &mut port, Event::Stop, playing());
    let frontier = l.frontiers(0, stop, 0);
    deliver(&mut l, &mut port, frontier[0], Observed::default());
    assert!(port.hosts().contains(&Effect::ReturnToZero), "D9: the second Stop after the Locate returns to zero");
}

#[test]
fn resume_retargets_defers_up_to_thirty_two_and_record_discards_them() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = recording();
    admit(&mut l, &mut port, Event::Locate(48_000), playing());
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Resume(48_000) });
    let submitted = port.submitted();
    admit(&mut l, &mut port, Event::Locate(96_000), Observed::default());
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) }, "D10: retargeted directly");
    assert_eq!(port.submitted(), submitted);
    for _ in 0..DEFERRED_LIMIT {
        let step = l.next(&cmd(Event::Play), Observed::default());
        assert_eq!(step.result, Ok(Disposition::Deferred));
        l.apply(step, Some("play"), Duration::ZERO, &mut port);
    }
    assert_eq!(l.deferred.len(), DEFERRED_LIMIT);
    assert_eq!(l.next(&cmd(Event::Play), Observed::default()).result, Err(Refusal::DeferredFull));
    let applied = admit(&mut l, &mut port, Event::Record(RecordPrep::NoArmedTrack), Observed::default());
    assert_eq!(l.phase, PARK);
    assert!(l.deferred.is_empty() && applied.released.is_empty());
    assert!(matches!(port.calls.last(), Some(Call::Submit(Submission::Stop, _))));
}

#[test]
fn a_record_off_is_tracked_separately_from_the_record() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    let t = ticket();
    admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: None })), Observed::default());
    admit(&mut l, &mut port, Event::ResetSession, Observed::default());
    assert!(port.calls.contains(&Call::Finish { faulted: false }));
    let tracked = l.requests.tracked();
    assert!(tracked.record && tracked.record_off && tracked.stops == 1);
}

/// Refusal destinations (the record per cell): the Resume's restart refused at submission (H2)
/// completes the Resume: Stopped, the deferred commands released, the preparation cleaned up.
/// Distinct from a refused preparation, which the reducer's own H2 cell handles.
#[test]
fn a_resume_restart_refused_at_submission_completes_the_resume() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::StopPending { then: AfterStop::Resume(48_000) };
    for c in ["locate", "play"] {
        l.deferred.defer(c, 0).unwrap();
    }
    port.script.push_back(Submitted::Refused("refused".into()));
    let start = RecordStart { ticket: ticket(), from: Some(48_000), count_in: None };
    let applied = admit(&mut l, &mut port, Event::ResumeCheck(RecordPrep::Ready(start)), Observed::default());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert_eq!(applied.released, vec!["locate", "play"]);
    assert!(l.deferred.is_empty());
    assert!(port.calls.contains(&Call::RecordRefused));
    assert!(!l.requests.record_tracked(start.ticket));
}

/// Refusal destinations: a Record punched in from Playing keeps Playing; a compatibility start in
/// a clock wait keeps the clock wait (the phase the transition began in).
#[test]
fn a_refused_punch_or_compatibility_start_keeps_the_phase_it_began_in() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Playing;
    port.script.push_back(Submitted::Refused("refused".into()));
    admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: ticket(), from: None, count_in: None })), playing());
    assert_eq!(l.phase, TransportPhase::Playing);
    let (mut l, mut port) = (L::default(), FakePort::default());
    let wait = TransportPhase::WaitingForClock { ticket: ticket(), from: Some(0), count_in: None };
    l.phase = wait;
    port.script.push_back(Submitted::Refused("refused".into()));
    let applied = admit(&mut l, &mut port, Event::Play, Observed::default());
    assert_eq!(applied.refused, vec![Submission::Start(StartCommand::Play)]);
    assert_eq!(l.phase, wait);
    assert_eq!(l.requests.group().members, 0);
}

#[test]
fn drained_events_are_refused_as_host_events() {
    let t = ticket();
    for event in [
        Event::PlayApplied(PlayOf::Group { current: true, newest: false }),
        Event::StopFrontier,
        Event::StageCancelled(t),
        Event::RecordAdmitted(t),
        Event::SessionRejected,
    ] {
        assert_eq!(HostEvent::new(event), None, "{event:?}");
    }
    assert!(HostEvent::new(Event::Stop).is_some() && HostEvent::new(Event::ResumeCheck(RecordPrep::NoArmedTrack)).is_some());
    // The test-only constructor reaches delivery, which checks the runtime.
    let mut l = L::default();
    let stale = Tagged::for_test(l.requests.runtime() + 1, Event::StopFrontier);
    assert!(l.deliver(stale, Observed::default(), Duration::ZERO, &mut FakePort::default()).is_none());
}

/// R13 from Rendering with the render live: the cancel's Stop comes back Faulted (a faulted Player
/// refuses it), and the fault cleanup still completes: every fact, the held start and the
/// deferred commands retired, `faulted` set, Stopped.
#[test]
fn r13_completes_despite_a_faulted_cancel_stop() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.selectors = crate::host::lifecycle::Selectors::FINAL;
    l.phase = TransportPhase::Rendering { job: RenderJob::Live };
    l.requests.locate(9);
    l.held.hold(Held { start: StartCommand::Play, generation: 0 });
    l.deferred.defer("play", 0).unwrap();
    port.render_stops = vec![Submitted::Faulted, Submitted::Tracked(11)];
    let applied = admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
    assert!(!applied.faulted, "already the fault path: nothing more to request");
    assert!(l.faulted && l.requests.idle() && l.held.get().is_none() && l.deferred.is_empty());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(port.hosts().contains(&Effect::RetireAll));
}

/// The owed-Stop deadline with a render live: fault_runtime(), the render's cancel (whose Stop
/// comes back Faulted), then the retirement, all completed.
#[test]
fn the_deadline_with_a_live_render_completes_its_fault_cleanup() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.selectors = crate::host::lifecycle::Selectors::FINAL;
    l.phase = TransportPhase::Rendering { job: RenderJob::Live };
    l.requests.owe_stop(Duration::ZERO);
    port.render_stops = vec![Submitted::Faulted];
    let step = l.next(&cmd(Event::OwedStop { now: OWED_STOP_DEADLINE }), Observed::default());
    let applied = l.apply(step, None, OWED_STOP_DEADLINE, &mut port);
    assert!(!applied.faulted);
    let fault = port.position(&Call::Host(Effect::FaultRuntime, false));
    let cancel = port.calls.iter().position(|c| matches!(c, Call::Host(Effect::CancelRender(_), _))).unwrap();
    let retire = port.calls.iter().position(|c| matches!(c, Call::Host(Effect::RetireAll, _))).unwrap();
    assert!(fault < cancel && cancel < retire, "{:?}", port.calls);
    assert!(l.faulted && l.requests.idle());
    assert_eq!(l.phase, TransportPhase::Stopped);
}

/// A driver reset (V3) in Rendering whose cancel Stop comes back Faulted: the retirement completes
/// (V3 does not fault), and R13 is requested once it is done.
#[test]
fn a_driver_reset_completes_and_then_requests_r13_after_a_faulted_cancel_stop() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.selectors = crate::host::lifecycle::Selectors::FINAL;
    l.phase = TransportPhase::Rendering { job: RenderJob::Live };
    l.requests.locate(9);
    port.render_stops = vec![Submitted::Faulted];
    let applied = admit(&mut l, &mut port, Event::DriverReset, Observed::default());
    assert!(applied.faulted, "the Faulted cleanup call requests R13 afterwards");
    assert!(l.requests.idle() && !l.faulted);
    assert_eq!(l.phase, TransportPhase::Stopped);
}

/// Section 7: the command answers its first constituent refusal; a later refusal in the same
/// transition never replaces it (a Stop refused, then the finalization's record-off refused).
#[test]
fn the_first_refusal_text_survives_a_later_refusal() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = recording();
    port.script.push_back(Submitted::Refused("first: the Stop".into()));
    port.script.push_back(Submitted::Refused("second: the record-off".into()));
    let applied = admit(&mut l, &mut port, Event::Stop, playing());
    assert_eq!(applied.refused, vec![Submission::Stop, Submission::RecordOff]);
    assert_eq!(applied.first_refusal.as_deref(), Some("first: the Stop"));
}
