//! Test only: applies a reducer step's effects to a request ledger in order, as the host will.
//!
//! Every effect kind is classified, with no catch-all, so a new effect does not compile until it
//! is classified here:
//! - **modeled**: each submission is tracked under the next sequence (Start, Record, the
//!   record-off `FinishPass` submits, Locate, release, SetLoop, render Play); a Stop and a retried
//!   owed Stop are tracked, or owed from [`Applied::now`] when [`Applied::refuse_stops`] says the
//!   Player refuses them without faulting; the group effects and `RetireAll` apply to the ledger;
//! - **the fault** (record sections 3 and 4): `FaultRuntime` and `SetFaulted` put the helper in a
//!   faulted state and retire nothing themselves (the retirement is R13's own `RetireAll`, which
//!   the reducer emits after `FaultRuntime` and before `SetFaulted`: the deadline path is
//!   `FaultRuntime`, `RetireAll`, `SetFaulted`, and an ordinary R13 is `RetireAll`, `SetFaulted`);
//!   while faulted, a submission panics naming the effect (cleanup
//!   submits no new tracked work), and `FinishPass` finalizes without tracking a record-off (a
//!   cleanup call on a faulted runtime fails and creates no fact). Only `ClearFaulted`, which the
//!   reducer emits when the old Player is retired and a new one installed (V4b), ends it;
//! - **no ledger meaning** (positions, speed, held and deferred bookkeeping that submits nothing,
//!   messages, outcomes, MIDI ingress flags, the Resume check's scheduling, a refused render Play's
//!   disposal): nothing;
//! - **needs host context the helper does not have** (the render's obligations and cancel, the
//!   held start's nested admission, the deferred commands' release, Return to Zero's nested
//!   Locate, the Reset continuation): the helper panics naming the effect, never ignores it.

use super::{Effect, Ledger};
use std::time::Duration;

/// The ledger and the next sequence the device would give a submitted request.
pub(super) struct Applied {
    pub(super) ledger: Ledger<u64>,
    pub(super) next_sequence: u64,
    /// The Player refuses Stop submissions without faulting (`Busy`): they are owed instead.
    pub(super) refuse_stops: bool,
    /// The monotonic time an owed Stop is first owed at.
    pub(super) now: Duration,
    /// The runtime faulted (`FaultRuntime`, `SetFaulted`) and no new Player was installed since
    /// (`ClearFaulted`).
    pub(super) faulted: bool,
    /// RecordEnding submitted the pass's record-off (ADR 0069 section 9.2): the pass's
    /// finalization submits none again.
    pub(super) record_off_sent: bool,
}

impl Default for Applied {
    fn default() -> Self {
        Self { ledger: Ledger::default(), next_sequence: 1, refuse_stops: false, now: Duration::ZERO, faulted: false, record_off_sent: false }
    }
}

impl Applied {
    fn submit(&mut self) -> u64 {
        let s = self.next_sequence;
        self.next_sequence += 1;
        s
    }

    /// Apply `effects` in order; returns the sequences the tracked submissions took, in order.
    pub(super) fn apply(&mut self, effects: &[Effect]) -> Vec<u64> {
        let mut submitted = Vec::new();
        for effect in effects {
            let submission = matches!(
                effect,
                Effect::SubmitStart(_)
                    | Effect::SubmitRecord(_)
                    | Effect::SubmitRecordOff
                    | Effect::SubmitStop
                    | Effect::RetryOwedStop
                    | Effect::SubmitLocate(_)
                    | Effect::SubmitRelease
                    | Effect::SubmitSetLoop
                    | Effect::SubmitRenderPlay
            );
            if self.faulted && submission {
                panic!("effects_testing: {effect:?} after a fault: a faulted runtime takes no new tracked work");
            }
            match *effect {
                Effect::SubmitStart(_) => {
                    let s = self.submit();
                    self.ledger.start(s);
                    submitted.push(s);
                }
                Effect::SubmitRecord(start) => {
                    let s = self.submit();
                    self.ledger.record(s, start.ticket);
                    submitted.push(s);
                }
                // `finish_recording` submits the record-off (with a Player); on a faulted runtime
                // that cleanup call fails and creates no fact.
                Effect::FinishPass => {
                    if !self.faulted && !std::mem::take(&mut self.record_off_sent) {
                        let s = self.submit();
                        self.ledger.record_off(s);
                        submitted.push(s);
                    }
                }
                Effect::SubmitRecordOff => {
                    let s = self.submit();
                    self.ledger.ending_record_off(s);
                    self.record_off_sent = true;
                    submitted.push(s);
                }
                Effect::SubmitStop | Effect::RetryOwedStop => {
                    if self.refuse_stops {
                        self.ledger.owe_stop(self.now);
                    } else {
                        let s = self.submit();
                        self.ledger.stop(s);
                        submitted.push(s);
                    }
                }
                Effect::SubmitLocate(at) => {
                    let s = self.submit();
                    self.ledger.locate(s, at);
                    submitted.push(s);
                }
                Effect::SubmitRelease => {
                    let s = self.submit();
                    self.ledger.release(s);
                    submitted.push(s);
                }
                Effect::SubmitSetLoop => {
                    let s = self.submit();
                    self.ledger.set_loop(s);
                    submitted.push(s);
                }
                Effect::SubmitRenderPlay => {
                    let s = self.submit();
                    self.ledger.render_play(s);
                    submitted.push(s);
                }
                Effect::NewGroup => self.ledger.new_group(),
                Effect::CloseGroup => self.ledger.close_group(),
                Effect::GroupApplied => self.ledger.group_applied(),
                Effect::RetireAll => self.ledger.retire_all(),
                Effect::FaultRuntime | Effect::SetFaulted => self.faulted = true,
                Effect::ClearFaulted => self.faulted = false,
                // No ledger meaning.
                Effect::SetSpeed(_)
                | Effect::SetRetained(_)
                | Effect::SetCursor(_)
                | Effect::SetPosition(_)
                | Effect::Hold(_)
                | Effect::DropHeld
                | Effect::Defer
                | Effect::DeferRecord
                | Effect::CancelDeferredRecord
                | Effect::DiscardDeferred
                | Effect::MarkLoopSeen
                | Effect::KeepWantedLoop
                | Effect::DisposeRenderWithoutStop
                | Effect::ResumeCheck
                | Effect::CancelOffers
                | Effect::SetRecovering
                | Effect::LogAdopted
                | Effect::Message(_)
                | Effect::Outcome(_) => {}
                // Host context the helper does not have.
                Effect::TrackRenderObligations
                | Effect::CancelRender(_)
                | Effect::AdmitHeld
                | Effect::ReleaseDeferred
                | Effect::ReturnToZero
                | Effect::ResetContinuation => {
                    panic!(
                        "effects_testing cannot apply {effect:?}: it needs host context (a render report, a nested admission or released commands)"
                    )
                }
            }
        }
        submitted
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use crate::host::lifecycle::{AfterStop, Event, Facts, OWED_STOP_DEADLINE, ParkEnd, TransportPhase, next};

    const PARK: TransportPhase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } };

    /// Section 4: an owed Stop retried before its deadline; sent, it is tracked and the obligation
    /// cleared; refused again, the obligation stays with its first stamp.
    #[test]
    fn a_retried_owed_stop_is_tracked_when_sent_and_keeps_its_first_stamp_when_refused() {
        let first = Duration::from_millis(100);
        let retry_at = first + OWED_STOP_DEADLINE / 2;
        for refused in [false, true] {
            let mut a = Applied { refuse_stops: true, now: first, ..Applied::default() };
            // A Stop the Player refused without faulting: owed from `first`.
            let stop = next(&TransportPhase::Playing, &Event::Stop, &Facts::default());
            assert_eq!(a.apply(&stop.effects), Vec::<u64>::new());
            assert_eq!(a.ledger.owed_since(), Some(first));
            // W1 before the deadline: a retry.
            let facts = Facts { tracked: a.ledger.tracked(), owed_stop_since: a.ledger.owed_since(), ..Facts::default() };
            let retry = next(&stop.phase, &Event::OwedStop { now: retry_at }, &facts);
            assert_eq!((retry.phase, retry.effects.clone()), (PARK, vec![Effect::RetryOwedStop]));
            a.refuse_stops = refused;
            a.now = retry_at;
            let sent = a.apply(&retry.effects);
            if refused {
                assert!(sent.is_empty());
                assert_eq!(a.ledger.owed_since(), Some(first), "the earliest unsent deadline is kept");
                assert_eq!(a.ledger.tracked().stops, 0);
            } else {
                assert_eq!(sent.len(), 1);
                assert_eq!(a.ledger.owed_since(), None, "the submission satisfies the obligation");
                assert_eq!(a.ledger.tracked().stops, 1);
            }
        }
    }

    /// No effect the helper cannot model is ignored: each one panics, naming itself.
    #[test]
    fn every_effect_needing_host_context_panics() {
        use crate::host::lifecycle::CancelReason;
        for effect in [
            Effect::TrackRenderObligations,
            Effect::CancelRender(CancelReason::Dialog),
            Effect::AdmitHeld,
            Effect::ReleaseDeferred,
            Effect::ReturnToZero,
            Effect::ResetContinuation,
        ] {
            let panicked = std::panic::catch_unwind(|| Applied::default().apply(&[effect]));
            let message = panicked.expect_err("panics").downcast::<String>().map(|m| *m).unwrap_or_default();
            assert!(message.contains(&format!("{effect:?}")), "{effect:?}: {message}");
        }
    }

    /// Every modeled effect changes the ledger: none is silently a no-op.
    #[test]
    fn every_modeled_effect_changes_the_ledger() {
        use crate::host::lifecycle::{RecordStart, StartCommand};
        let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
        let ticket = control.prepare().unwrap().ticket();
        let record = RecordStart { ticket, from: None, count_in: None };
        for effect in [
            Effect::SubmitStart(StartCommand::Play),
            Effect::SubmitRecord(record),
            Effect::FinishPass,
            Effect::SubmitStop,
            Effect::RetryOwedStop,
            Effect::SubmitLocate(1),
            Effect::SubmitRelease,
            Effect::SubmitSetLoop,
            Effect::SubmitRenderPlay,
        ] {
            let mut a = Applied::default();
            a.apply(&[effect]);
            assert!(!a.ledger.idle(), "{effect:?} tracked nothing");
        }
        // The group effects and retirement.
        let mut a = Applied::default();
        a.apply(&[Effect::SubmitStart(StartCommand::Play), Effect::GroupApplied]);
        assert!(a.ledger.group().applied);
        a.apply(&[Effect::CloseGroup]);
        assert_eq!(a.ledger.group().members, 0);
        a.apply(&[Effect::SubmitStart(StartCommand::Play), Effect::NewGroup]);
        assert_eq!((a.ledger.group().members, a.ledger.tracked().starts), (0, 2));
        a.apply(&[Effect::RetireAll]);
        assert!(a.ledger.idle());
    }

    /// Section 4: after the runtime faults, cleanup submits no new tracked work.
    #[test]
    #[should_panic(expected = "SubmitStop after a fault")]
    fn a_submission_after_fault_runtime_panics() {
        Applied::default().apply(&[Effect::FaultRuntime, Effect::SubmitStop]);
    }

    /// The owed-Stop deadline end to end: the reducer emits `fault_runtime()`, then R13's own
    /// retirement; applied, every fact and the owed Stop are retired and the helper stays faulted
    /// (a later submission panics) until a new Player is installed (V4b's `ClearFaulted`).
    #[test]
    fn the_deadline_faults_then_retires_and_takes_no_new_work_until_a_new_player() {
        use crate::host::lifecycle::StartCommand;
        let mut a = Applied { refuse_stops: true, ..Applied::default() };
        let stop = next(&TransportPhase::Playing, &Event::Stop, &Facts::default());
        a.apply(&stop.effects);
        a.refuse_stops = false;
        a.apply(&[Effect::SubmitLocate(5)]);
        assert!(a.ledger.owed_since().is_some() && a.ledger.tracked().locates == 1);
        let facts = Facts { tracked: a.ledger.tracked(), owed_stop_since: a.ledger.owed_since(), ..Facts::default() };
        let deadline = next(&stop.phase, &Event::OwedStop { now: OWED_STOP_DEADLINE }, &facts);
        // The reducer itself emits the retirement after the fault.
        let fault = deadline.effects.iter().position(|e| *e == Effect::FaultRuntime).unwrap();
        let retire = deadline.effects.iter().position(|e| *e == Effect::RetireAll).unwrap();
        assert!(fault < retire, "{:?}", deadline.effects);
        assert_eq!(deadline.phase, TransportPhase::Stopped);
        a.apply(&deadline.effects);
        assert!(a.faulted && a.ledger.idle());
        // A finalization while faulted tracks no record-off.
        assert!(a.apply(&[Effect::FinishPass]).is_empty() && a.ledger.idle());
        let late = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut copy = Applied { faulted: true, ..Applied::default() };
            copy.apply(&[Effect::SubmitStart(StartCommand::Play)]);
        }));
        assert!(late.is_err(), "a start after the fault must not be tracked");
        // The new Player (V4b) clears the fault.
        let new_player = next(&TransportPhase::Stopped, &Event::OldPlayerRetired, &Facts { faulted: true, ..Facts::default() });
        assert!(new_player.effects.contains(&Effect::ClearFaulted));
        a.apply(&new_player.effects);
        assert!(!a.faulted);
        assert_eq!(a.apply(&[Effect::SubmitStart(StartCommand::Play)]).len(), 1);
    }
}
