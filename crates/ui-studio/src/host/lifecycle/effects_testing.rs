//! Test only: applies a reducer step's effects to a request ledger in order, as the host will,
//! so a test that names a sequence of transitions cannot hand-pick a subset of what the reducer
//! emitted. Every effect that submits a request tracks it under the next sequence; group effects
//! and retirement apply to the ledger; effects with no ledger meaning are ignored.

use super::{Effect, Ledger};

/// The ledger and the next sequence the device would give a submitted request.
pub(super) struct Applied {
    pub(super) ledger: Ledger<u64>,
    pub(super) next_sequence: u64,
}

impl Default for Applied {
    fn default() -> Self {
        Self { ledger: Ledger::default(), next_sequence: 1 }
    }
}

impl Applied {
    fn submit(&mut self) -> u64 {
        let s = self.next_sequence;
        self.next_sequence += 1;
        s
    }

    /// Apply `effects` in order; returns the sequences the submissions took, in order.
    pub(super) fn apply(&mut self, effects: &[Effect]) -> Vec<u64> {
        let mut submitted = Vec::new();
        for effect in effects {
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
                // `finish_recording` submits the record-off (with a Player).
                Effect::FinishPass => {
                    let s = self.submit();
                    self.ledger.record_off(s);
                    submitted.push(s);
                }
                Effect::SubmitStop => {
                    let s = self.submit();
                    self.ledger.stop(s);
                    submitted.push(s);
                }
                Effect::SubmitLocate(_) => {
                    let s = self.submit();
                    self.ledger.locate(s);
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
                _ => {}
            }
        }
        submitted
    }
}
