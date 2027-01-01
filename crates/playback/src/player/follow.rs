//! Clock follow (ADR 0043 amendment 2026-12-10 (2), "slice 3 clock follow"), installment 3a: the
//! receive path for MIDI Clock and the tempo estimator, seen only in the MIDI Monitor.
//!
//! - `estimator`: item 2 (the fit, its restart rules, uncertainty, lock, the displayed tempo) and
//!   item 1.6's counting runs, epochs and revisions; item 1.4's cold-start provisional timeline and
//!   re-anchor after a source Stop as API for installment 3b.
//! - `port`: one attached port's follower on the ingress worker (items 1.2 and 1.3).
//! - `readout`: the per-port single-slot readout to control (item 1.5).
//! - `bounded`: the one bounded read of a published snapshot, for the callback slot and the display.
//! - `received`: received-pulse following (the maintainer's decision of 2026-12-15), a pure unit
//!   beside the 3a estimator, which it does not read.
//! - `publish`: the received unit's state for readers (slice 1), and the display rule.
//! - `shown`: the shown tempo (the last second's Clocks, refreshed four times a second; display only).
//!
//! Nothing here changes what transit plays: transport and playback follow from installment 3b.

pub(in crate::player) mod bounded;
mod display;
mod estimator;
mod fit;
mod port;
pub mod publish;
mod readout;
pub mod received;
pub(crate) mod shown;

pub use display::{DISPLAY_POINTS, DISPLAY_SPAN_NS, DisplayState, UPDATE_NS};
pub use estimator::{Estimator, Lock, Policy, Restarts, Rule, Snapshot, WINDOW};
pub use fit::{Fit, bpm_of};
pub use port::PortFollow;
pub use readout::Slot;

#[cfg(test)]
mod baseline_pause_tests;
#[cfg(test)]
mod baseline_replay_tests;
#[cfg(test)]
mod baseline_step_tests;
#[cfg(test)]
mod baseline_unit;
#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod received_expiry_tests;
#[cfg(test)]
mod received_fixtures;
#[cfg(test)]
mod received_property_tests;
#[cfg(test)]
mod received_tests;
#[cfg(test)]
mod received_timing_tests;
#[cfg(test)]
mod received_view_tests;
#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod tests;
