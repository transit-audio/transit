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
    /// The look that saw the last new block. None: none was seen to come.
    since: Option<Instant>,
}

impl Delivered {
    /// The look at `now`, after `last`. A new block counts from this look and not from the one before:
    /// a frame looks first and handles the musician's keys after that, so when a frame took long, all
    /// that is known of a healthy device is that its count moved. The block may be older by as much as
    /// lay between the two looks.
    pub(crate) fn seen(last: Option<Delivered>, beats: u64, now: Instant) -> Delivered {
        let since = last.and_then(|last| if last.beats == beats { last.since } else { Some(now) });
        Delivered { beats, since }
    }

    /// Is the device known to deliver at `now`, `beats` being its count now? A block since the last look
    /// says so, however long ago that look was: a slow screen is no silent device. Without one, the look
    /// that saw the last block may be no older than [`DELIVERS`], or four blocks of `frames` at `rate`. A device the host
    /// has not seen to deliver is not known to.
    pub(crate) fn delivers(last: Option<Delivered>, beats: u64, now: Instant, frames: u64, rate: u32) -> bool {
        let allowed = DELIVERS.max(Duration::from_millis(frames.saturating_mul(4_000) / u64::from(rate.max(1))));
        last.is_some_and(|last| last.beats != beats || last.since.is_some_and(|at| now.saturating_duration_since(at) <= allowed))
    }
}
