//! Whether a device is known to deliver blocks right now, from the host's looks at its count of them.
//! Main only: a device's callback does nothing but count.

use std::time::{Duration, Instant};

/// How long ago the last block of a device that delivers may lie; four of its blocks when those are
/// longer.
const DELIVERS: Duration = Duration::from_millis(100);

/// The host's last look at how many blocks a device has called back with.
#[derive(Clone, Copy)]
pub(crate) struct Delivered {
    beats: u64,
    looked: Instant,
    /// The look that saw the last new block. None: none was seen to come.
    since: Option<Instant>,
    /// That block came at any time in a gap of [`crate::STALL`] or more between two looks, in which a
    /// device may have died unseen.
    unconfirmed: bool,
}

/// What the looks say of a device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Delivery {
    Runs,
    /// No block came lately, or none was seen to come.
    Silent,
    /// The host did not look for so long that it cannot tell.
    Unconfirmed,
}

impl Delivered {
    /// The look at `now`, after `last`. A new block counts from this look and not from the one before:
    /// a frame looks first and handles the musician's keys after that, so when a frame took long, all
    /// that is known of a healthy device is that its count moved. The block may be older by as much as
    /// lay between the two looks: when that is as long as a stall, it says nothing of the device now,
    /// and only the next new block does.
    pub(crate) fn seen(last: Option<Delivered>, beats: u64, now: Instant) -> Delivered {
        let (since, unconfirmed) = match last {
            None => (None, false),
            Some(last) if last.beats == beats => (last.since, last.unconfirmed),
            Some(last) => (Some(now), now.saturating_duration_since(last.looked) >= crate::STALL),
        };
        Delivered { beats, looked: now, since, unconfirmed }
    }

    /// Does the device deliver at `now`, `beats` being its count now? A block since the last look says
    /// so, unless that look is as long ago as a stall: a slow screen is no silent device. Without one,
    /// the look that saw the last block may be no older than [`DELIVERS`], or four blocks of `frames`
    /// at `rate`. A device the host has not seen to deliver is not known to.
    pub(crate) fn delivery(last: Option<Delivered>, beats: u64, now: Instant, frames: u64, rate: u32) -> Delivery {
        let allowed = DELIVERS.max(Duration::from_millis(frames.saturating_mul(4_000) / u64::from(rate.max(1))));
        let Some(last) = last else { return Delivery::Silent };
        let unconfirmed = if last.beats != beats {
            now.saturating_duration_since(last.looked) >= crate::STALL
        } else if last.since.is_some_and(|at| now.saturating_duration_since(at) <= allowed) {
            last.unconfirmed
        } else {
            return Delivery::Silent;
        };
        if unconfirmed { Delivery::Unconfirmed } else { Delivery::Runs }
    }
}
