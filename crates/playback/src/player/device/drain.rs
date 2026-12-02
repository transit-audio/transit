//! The Player's receipts and acknowledgment frontiers as the host drains them (moved from
//! `device.rs`; with `test-hooks` off they behave exactly as before, though the text gained the
//! hook branches), and, with the `test-hooks` feature only, a delivery seam that holds either back
//! and releases it, so a host test can deliver a Stop's frontier before a record-off's receipt (or
//! the reverse) deterministically (ADR 0062 S2d). The seam runs on the main thread only: the audio
//! path is untouched. Enabling `test-hooks` explicitly compiles the seam into a non-test library
//! build too (it is off by default; only test builds of dependent crates turn it on).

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
            return Ok(0);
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
