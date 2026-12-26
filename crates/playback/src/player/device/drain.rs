//! The Player's receipts and acknowledgment frontiers as the host drains them (moved from
//! `device.rs`; with `test-hooks` off they behave exactly as before, though the text gained the
//! hook branches), and, with the `test-hooks` feature only, a delivery seam that holds either back
//! and releases it, so a host test can deliver a Stop's frontier before a record-off's receipt (or
//! the reverse) deterministically (ADR 0062 S2d), seams that refuse calls with `Busy` (so a host
//! test can owe a Stop; the table's `set_io` too), and one that skips an actions service of the audio thread. These seams
//! run on the main thread only; the one exception, the skip, is a single atomic flag the audio
//! thread swaps once per `service_actions` call (that service runs several times per callback).
//! Enabling `test-hooks` explicitly compiles the seams into a non-test library build too (it is
//! off by default; only test builds of dependent crates turn it on).

use super::{Player, PlayerError, PlayerNotice};
use crate::action_lane;

impl Player {
    /// Stop / All Notes Off acknowledgments are monotonic frontiers. An admitted
    /// urgent request is applied only once its corresponding frontier reaches it.
    pub fn recovery_progress(&self) -> Result<(action_lane::Sequence, action_lane::Sequence), PlayerError> {
        let live = self.owner()?.recovery_progress();
        #[cfg(feature = "test-hooks")]
        if let Some(held) = self.delivery.borrow().frontiers {
            return Ok(held);
        }
        Ok(live)
    }

    pub fn poll_notices(&self, out: &mut [Option<PlayerNotice>]) -> Result<usize, PlayerError> {
        #[cfg(feature = "test-hooks")]
        return self.poll_held(out);
        #[cfg(not(feature = "test-hooks"))]
        Ok(self.owner()?.poll_notices(out))
    }
}

/// What the delivery seam holds back.
#[cfg(feature = "test-hooks")]
#[derive(Default)]
pub(super) struct DeliveryHold {
    /// Receipts are held: polls collect them here and deliver none.
    notices: bool,
    queue: std::collections::VecDeque<PlayerNotice>,
    /// The frontiers reported while they are held.
    frontiers: Option<(action_lane::Sequence, action_lane::Sequence)>,
    /// The calls that refuse with `Busy`, as a borrowed owner refuses them (each after what the
    /// real call does before it borrows the owner), so a host test can construct the refusal.
    refused: [bool; TestRefusal::COUNT],
    /// While receipts are held, how many of the held ones the next polls may still deliver.
    release: usize,
    /// The frames of the block to run as soon as the next `stop` is submitted.
    block_after_stop: Option<usize>,
    /// What to run as soon as the next `replace_session` is called.
    before_replacement: Option<Box<dyn FnOnce(&Player)>>,
}

/// A Player call a host test can make refuse with `Busy` (test-hooks only).
#[cfg(feature = "test-hooks")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestRefusal {
    Stop,
    RecordOff,
    Release,
    SetLoop,
    LowLatency,
    MonitorArmed,
    /// `close_editors`, the first close of a Player replacement (before the old Player is dropped).
    CloseEditors,
    /// `set_io`, the input and output table.
    SetIo,
    /// `update_session` and `replace_session`: the session's publication.
    UpdateSession,
    /// A Record's submission, its take armed.
    Record,
    /// The MIDI side of a Record's preparation, its audio take armed.
    PrepareMidi,
}

#[cfg(feature = "test-hooks")]
impl TestRefusal {
    const COUNT: usize = 11;
}

#[cfg(feature = "test-hooks")]
impl DeliveryHold {
    pub(super) fn refuses(&self, call: TestRefusal) -> bool {
        self.refused[call as usize]
    }
}

#[cfg(feature = "test-hooks")]
impl Player {
    /// `Err(Busy)` when a host test made `call` refuse.
    pub(super) fn test_refusal(&self, call: TestRefusal) -> Result<(), PlayerError> {
        if self.delivery.borrow().refuses(call) { Err(PlayerError::Busy) } else { Ok(()) }
    }
}

#[cfg(feature = "test-hooks")]
impl Player {
    /// Test seam: hold the Player's receipts back (`true`) or deliver them again (`false`). While
    /// held, `poll_notices` collects them in order and returns none; once released, the held ones
    /// come first, in order.
    pub fn hold_notices(&self, hold: bool) {
        self.delivery.borrow_mut().notices = hold;
    }

    /// Test seam: hold the acknowledgment frontiers at their current values (`true`), or report
    /// the live ones again (`false`).
    pub fn hold_frontiers(&self, hold: bool) -> Result<(), PlayerError> {
        let now = self.owner()?.recovery_progress();
        let mut d = self.delivery.borrow_mut();
        d.frontiers = if hold { Some(d.frontiers.unwrap_or(now)) } else { None };
        Ok(())
    }

    /// Test seam: `stop` refuses with `Busy` (`true`), the non-faulting refusal a borrowed owner
    /// gives, or submits again (`false`). Main thread only; the audio path is untouched.
    pub fn refuse_stops_for_test(&self, refuse: bool) {
        self.refuse_for_test(TestRefusal::Stop, refuse);
    }

    /// Test seam: `call` refuses with `Busy` (`true`) or works again (`false`). Main thread only.
    pub fn refuse_for_test(&self, call: TestRefusal, refuse: bool) {
        self.delivery.borrow_mut().refused[call as usize] = refuse;
    }

    /// Test seam: while receipts are held, let the next polls deliver `n` more of the held ones, in
    /// order (one start's receipt before another's).
    pub fn release_notices_for_test(&self, n: usize) {
        self.delivery.borrow_mut().release += n;
    }

    /// Test seam, device-free: the next `stop` runs one block of `frames` before it returns, as a real
    /// device's callback can: it applies the Stop before the host has done anything after it.
    pub fn run_block_after_next_stop_for_test(&self, frames: usize) {
        self.delivery.borrow_mut().block_after_stop = Some(frames);
    }

    /// Test seam: the next `replace_session` first does `run`, for example the blocks a real device's
    /// callback can run between the host's last look at it and the new session's handover.
    pub fn run_before_next_replacement_for_test(&self, run: impl FnOnce(&Self) + 'static) {
        self.delivery.borrow_mut().before_replacement = Some(Box::new(run));
    }

    pub(super) fn run_before_replacement(&self) {
        let run = self.delivery.borrow_mut().before_replacement.take();
        if let Some(run) = run {
            run(self);
        }
    }

    pub(super) fn run_block_after_stop(&self) {
        let frames = self.delivery.borrow_mut().block_after_stop.take();
        if let Some(frames) = frames {
            self.step_device_free_frames(frames);
        }
    }

    /// Test seam: the audio thread's next actions service (the first of the next callback) applies
    /// nothing, while that service's MIDI dispatch still runs; the one after it applies everything
    /// waiting. A host test reproduces with it a command submitted after a callback's actions
    /// service and before its MIDI service, as a real device's concurrent callback can see it. The
    /// audio thread only swaps one atomic flag; a normal build has neither the flag nor the swap.
    pub fn skip_actions_once_for_test(&self) {
        self.shared.skip_actions.store(true, std::sync::atomic::Ordering::Release);
    }

    fn poll_held(&self, out: &mut [Option<PlayerNotice>]) -> Result<usize, PlayerError> {
        let mut owner = self.owner()?;
        let mut d = self.delivery.borrow_mut();
        out.fill(None);
        if d.notices {
            let mut buffer = [None; 64];
            loop {
                let count = owner.poll_notices(&mut buffer);
                d.queue.extend(buffer.iter_mut().take(count).filter_map(Option::take));
                if count < buffer.len() {
                    break;
                }
            }
            let mut count = 0;
            for slot in out.iter_mut() {
                if d.release == 0 {
                    break;
                }
                let Some(notice) = d.queue.pop_front() else { break };
                *slot = Some(notice);
                d.release -= 1;
                count += 1;
            }
            return Ok(count);
        }
        let mut count = 0;
        for slot in out.iter_mut() {
            let Some(notice) = d.queue.pop_front() else { break };
            *slot = Some(notice);
            count += 1;
        }
        if let Some(rest) = out.get_mut(count..) {
            count += owner.poll_notices(rest);
        }
        Ok(count)
    }
}
