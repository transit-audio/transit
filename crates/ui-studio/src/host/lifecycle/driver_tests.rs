//! The unattached integration path (ADR 0062 S2d): sequences of commands, receipts, frontiers,
//! stages and faults through [`Lifecycle`] with a fake [`Port`]. These are unit tests of the path;
//! the record's named S2d gates run on the device-free Player once the path is attached.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::host::lifecycle::{AfterStop, DEFERRED_LIMIT, Disposition, Held, Message, OWED_STOP_DEADLINE, ParkEnd, RecordPrep, Refusal};
use std::collections::VecDeque;
use transit_playback::CountIn;
use transit_playback::timeline_map::Position;

/// A Player that tracks every submission under the next sequence, unless a scripted answer says
/// otherwise; it records what was submitted.
#[derive(Default)]
struct FakePort {
    next: u64,
    script: VecDeque<Submitted<u64>>,
    sent: Vec<(Submission, Submitted<u64>)>,
}

impl Port<u64> for FakePort {
    fn submit(&mut self, submission: Submission) -> Submitted<u64> {
        let answer = self.script.pop_front().unwrap_or_else(|| {
            self.next += 1;
            Submitted::Tracked(self.next)
        });
        self.sent.push((submission, answer));
        answer
    }
}

impl FakePort {
    fn last(&self) -> u64 {
        self.next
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
    let step = l.next(&event, o);
    l.apply(step, None, Duration::ZERO, port)
}

#[test]
fn play_a_then_record_retires_a_without_a_phase_change() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let a = port.last();
    let t = ticket();
    let prep = RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: None });
    admit(&mut l, &mut port, Event::Record(prep), Observed::default());
    let rp = l.phase;
    assert!(matches!(rp, TransportPhase::RecordPending { .. }), "{rp:?}");
    // A's receipt retires A first; the event changes nothing in RecordPending.
    let event = l.receipt(0, a, ReceiptKind::Applied).unwrap();
    assert_eq!(event, Event::PlayApplied(PlayOf::Group { current: true }));
    assert_eq!(l.requests.tracked().starts, 0, "retired before the reducer runs");
    let applied = admit(&mut l, &mut port, event, Observed::default());
    assert_eq!(l.phase, rp);
    assert!(applied.host.is_empty());
    assert!(l.requests.record_tracked(t));
}

#[test]
fn a_stage_before_the_record_receipt_moves_the_phase_and_started_never_regresses() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    let t = ticket();
    let prep = RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: Some(PLAN) });
    admit(&mut l, &mut port, Event::Record(prep), Observed::default());
    let record = port.last();
    // The stage arrives before the receipt: CountIn, the Record still tracked.
    let counting = l.stage(0, t, Stage::CountingIn).unwrap();
    admit(&mut l, &mut port, counting, Observed::default());
    assert!(matches!(l.phase, TransportPhase::CountIn { .. }), "{:?}", l.phase);
    assert!(l.requests.record_tracked(t));
    // Started latches; it does not retire the Record.
    let started = l.stage(0, t, Stage::Started(latch())).unwrap();
    admit(&mut l, &mut port, started, Observed { playing: true, ..Observed::default() });
    assert!(matches!(l.phase, TransportPhase::Recording { count_in: Some(_), .. }), "B10: the plan rides in the phase: {:?}", l.phase);
    assert!(l.requests.record_tracked(t), "Started does not retire Record");
    // The later receipt retires it and never moves the phase back.
    let receipt = l.receipt(0, record, ReceiptKind::Applied).unwrap();
    assert_eq!(receipt, Event::RecordAdmitted(t));
    let before = l.phase;
    admit(&mut l, &mut port, receipt, Observed { playing: true, ..Observed::default() });
    assert_eq!(l.phase, before);
    assert!(!l.requests.record_tracked(t));
}

#[test]
fn a_failed_start_retires_record_finalizes_and_goes_where_the_transport_is() {
    for playing in [false, true] {
        let (mut l, mut port) = (L::default(), FakePort::default());
        let t = ticket();
        let from = if playing { None } else { Some(0) };
        let prep = RecordPrep::Ready(RecordStart { ticket: t, from, count_in: None });
        admit(&mut l, &mut port, Event::Record(prep), Observed { playing, ..Observed::default() });
        let failed = l.stage(0, t, Stage::Failed(StartFailure::Clock)).unwrap();
        assert!(!l.requests.record_tracked(t), "the Failed stage retires Record before the reducer");
        let applied = admit(&mut l, &mut port, failed, Observed { playing, ..Observed::default() });
        assert_eq!(l.phase, if playing { TransportPhase::Playing } else { TransportPhase::Stopped });
        assert!(applied.host.contains(&Effect::FinishPass));
        assert!(applied.host.contains(&Effect::Message(Message::StageFailure(StartFailure::Clock))));
        assert!(l.requests.tracked().record_off, "the finalization's record-off is tracked");
    }
}

#[test]
fn a_fault_retires_every_request_and_faulted_submissions_create_nothing() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    admit(&mut l, &mut port, Event::AllNotesOff, Observed::default());
    assert!(!l.requests.idle());
    let applied = admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(l.faulted && l.requests.idle());
    assert!(applied.host.contains(&Effect::RetireAll));
    // While faulted, a Stop and an All Notes Off still reach the Player (only starts refuse); it
    // refuses with Faulted: no fact and no owed Stop (E-4), and R13 follows.
    for event in [Event::Stop, Event::AllNotesOff] {
        port.script.push_back(Submitted::Faulted);
        let applied = admit(&mut l, &mut port, event, Observed::default());
        assert!(applied.faulted, "{event:?}");
        assert!(l.requests.idle(), "{event:?}: no fact, no owed Stop");
        assert_eq!(l.requests.owed_since(), None);
        admit(&mut l, &mut port, Event::PlayerFaulted, Observed::default());
    }
    // Every start refuses while faulted.
    assert_eq!(l.next(&Event::Play, Observed::default()).result, Err(Refusal::Faulted));
}

#[test]
fn an_owed_stop_is_retried_keeps_the_earliest_deadline_then_faults_before_cleanup() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let first = Duration::from_millis(100);
    port.script.push_back(Submitted::Refused);
    let stop = l.next(&Event::Stop, Observed::default());
    let applied = l.apply(stop, None, first, &mut port);
    assert_eq!(applied.refused, vec![Submission::Stop]);
    assert_eq!(l.phase, PARK, "StopPending stays StopPending with the Stop owed");
    assert_eq!(l.requests.owed_since(), Some(first));
    assert!(!crate::host::lifecycle::capabilities(&l.phase, &l.requests, Default::default()).exclusive_ok);
    // A retry refused again keeps the first stamp.
    port.script.push_back(Submitted::Refused);
    let retry = l.next(&Event::OwedStop { now: first + Duration::from_secs(1) }, Observed::default());
    l.apply(retry, None, first + Duration::from_secs(1), &mut port);
    assert_eq!(l.requests.owed_since(), Some(first));
    // At the deadline: fault_runtime() first, then R13's retirement; playback may still read as
    // playing (the next audio callback stops it), so the observation says so.
    let at = first + OWED_STOP_DEADLINE;
    let deadline = l.next(&Event::OwedStop { now: at }, Observed { playing: true, ..Observed::default() });
    let applied = l.apply(deadline, None, at, &mut port);
    let fault = applied.host.iter().position(|e| *e == Effect::FaultRuntime).unwrap();
    let retire = applied.host.iter().position(|e| *e == Effect::RetireAll).unwrap();
    assert!(fault < retire, "{:?}", applied.host);
    assert!(l.faulted && l.requests.idle());
    assert_eq!(l.phase, TransportPhase::Stopped);
}

#[test]
fn a_successful_retry_tracks_the_stop_and_clears_the_obligation() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    port.script.push_back(Submitted::Refused);
    admit(&mut l, &mut port, Event::Stop, Observed::default());
    let retry = l.next(&Event::OwedStop { now: Duration::from_millis(10) }, Observed::default());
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
    assert_eq!(l.phase, TransportPhase::Stopped);
    // The new Player's lane reuses the sequence.
    let mut new_port = FakePort::default();
    admit(&mut l, &mut new_port, Event::Play, Observed::default());
    assert_eq!(new_port.last(), old_play);
    assert_eq!(l.receipt(old_runtime, old_play, ReceiptKind::Refused), None);
    assert!(l.frontiers(old_runtime, 99, 99).is_empty());
    assert_eq!(l.stage(old_runtime, ticket(), Stage::Cancelled), None);
    assert_eq!(l.requests.tracked().starts, 1, "the new Player's start is untouched");
    let event = l.receipt(l.requests.runtime(), old_play, ReceiptKind::Applied).unwrap();
    admit(&mut l, &mut new_port, event, Observed::default());
    assert_eq!(l.phase, TransportPhase::Playing);
}

#[test]
fn a_compatibility_start_joins_the_group_of_a_tracked_play() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    assert_eq!(l.selectors, crate::host::lifecycle::Selectors::S2D);
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let a = port.last();
    let prep = RecordPrep::Ready(RecordStart { ticket: ticket(), from: Some(0), count_in: None });
    admit(&mut l, &mut port, Event::Record(prep), Observed::default());
    let applied = admit(&mut l, &mut port, Event::PlayExact(500), Observed::default());
    assert_eq!(applied.step.result, Ok(Disposition::Submitted));
    assert_eq!(l.requests.group().members, 2);
    assert_eq!(l.receipt(0, a, ReceiptKind::Applied), Some(Event::PlayApplied(PlayOf::Group { current: true })));
}

#[test]
fn a_newer_start_replaces_the_held_one_and_is_released_at_completion() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    admit(&mut l, &mut port, Event::Play, Observed::default());
    let event = l.receipt(0, port.last(), ReceiptKind::Applied).unwrap();
    admit(&mut l, &mut port, event, Observed { playing: true, ..Observed::default() });
    admit(&mut l, &mut port, Event::Stop, Observed { playing: true, ..Observed::default() });
    let stop = port.last();
    // D4: starts during Stop pending are held, one at most, a newer replacing it.
    assert_eq!(admit(&mut l, &mut port, Event::Play, Observed::default()).step.result, Ok(Disposition::Held));
    assert_eq!(admit(&mut l, &mut port, Event::TogglePlay, Observed::default()).step.result, Ok(Disposition::Held));
    assert_eq!(l.held.get(), Some(Held { start: StartCommand::TogglePlay, generation: 0 }));
    assert_eq!(port.sent.iter().filter(|(s, _)| matches!(s, Submission::Start(_))).count(), 1, "nothing submitted beside the Stop");
    // Completion releases it for the host to admit.
    let frontier = l.frontiers(0, stop, 0);
    assert_eq!(frontier, vec![Event::StopFrontier]);
    let applied = admit(&mut l, &mut port, Event::StopFrontier, Observed::default());
    assert_eq!(l.phase, TransportPhase::Stopped);
    assert!(applied.host.contains(&Effect::Hold(Held { start: StartCommand::TogglePlay, generation: 0 })));
    assert!(applied.host.contains(&Effect::AdmitHeld));
    assert_eq!(l.held.get(), None);
}

#[test]
fn park_target_and_return_to_zero_follow_the_last_command() {
    // D9 and D5: a second Stop sets return to zero; a later Locate sets the target and sends
    // nothing; the last command wins at completion.
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Playing;
    admit(&mut l, &mut port, Event::Stop, Observed { playing: true, ..Observed::default() });
    let stop = port.last();
    admit(&mut l, &mut port, Event::Stop, Observed { playing: true, ..Observed::default() });
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::ReturnToZero } });
    let sent = port.sent.len();
    admit(&mut l, &mut port, Event::Locate(4_800), Observed { playing: true, ..Observed::default() });
    admit(&mut l, &mut port, Event::LoopChanged, Observed { playing: true, ..Observed::default() });
    assert_eq!(port.sent.len(), sent, "D5: nothing sent to a stopping Player");
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::Target(4_800) } });
    l.frontiers(0, stop, 0);
    let applied = admit(&mut l, &mut port, Event::StopFrontier, Observed::default());
    assert!(applied.host.contains(&Effect::SetRetained(4_800)) && applied.host.contains(&Effect::SetCursor(4_800)));
    assert!(!applied.host.contains(&Effect::ReturnToZero));
    // The other order: Locate, then the second Stop: return to zero.
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Playing;
    admit(&mut l, &mut port, Event::Stop, Observed { playing: true, ..Observed::default() });
    let stop = port.last();
    admit(&mut l, &mut port, Event::Locate(4_800), Observed { playing: true, ..Observed::default() });
    admit(&mut l, &mut port, Event::Stop, Observed { playing: true, ..Observed::default() });
    l.frontiers(0, stop, 0);
    let applied = admit(&mut l, &mut port, Event::StopFrontier, Observed::default());
    assert!(applied.host.contains(&Effect::ReturnToZero));
}

#[test]
fn resume_retargets_defers_up_to_thirty_two_and_record_discards_them() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    l.phase = TransportPhase::Recording { latch: latch(), count_in: None };
    admit(&mut l, &mut port, Event::Locate(48_000), Observed { playing: true, ..Observed::default() });
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Resume(48_000) });
    // D10: a Locate retargets the pending Resume; nothing is sent.
    let sent = port.sent.len();
    admit(&mut l, &mut port, Event::Locate(96_000), Observed::default());
    assert_eq!(l.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
    assert_eq!(port.sent.len(), sent);
    // Deferred commands, the 33rd refused.
    for _ in 0..DEFERRED_LIMIT {
        let step = l.next(&Event::Play, Observed::default());
        assert_eq!(step.result, Ok(Disposition::Deferred));
        l.apply(step, Some("play"), Duration::ZERO, &mut port);
    }
    assert_eq!(l.deferred.len(), DEFERRED_LIMIT);
    assert_eq!(l.next(&Event::Play, Observed::default()).result, Err(Refusal::DeferredFull));
    // Record during Resume: Park, the deferred commands discarded, a new Stop submitted.
    let applied = admit(&mut l, &mut port, Event::Record(RecordPrep::NoArmedTrack), Observed::default());
    assert_eq!(l.phase, PARK);
    assert!(l.deferred.is_empty() && applied.released.is_empty());
    assert!(matches!(port.sent.last(), Some((Submission::Stop, _))));
}

#[test]
fn a_record_off_is_tracked_separately_from_the_record() {
    let (mut l, mut port) = (L::default(), FakePort::default());
    let t = ticket();
    admit(&mut l, &mut port, Event::Record(RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: None })), Observed::default());
    // A session reset while the Record is tracked: its record-off does not overwrite it.
    let applied = admit(&mut l, &mut port, Event::ResetSession, Observed::default());
    assert!(applied.host.contains(&Effect::FinishPass));
    let tracked = l.requests.tracked();
    assert!(tracked.record && tracked.record_off && tracked.stops == 1);
}
