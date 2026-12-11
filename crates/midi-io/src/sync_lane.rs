//! The bounded sync lane (ADR 0043 section 6 and amendment 2026-12-10 (2), item 1.2): every MIDI
//! Clock (`F8`) the input callback offers is also offered to a separate preallocated lane of
//! [`SYNC_CAPACITY`] entries, so a clock flood can never spend the note-off reserve of the main
//! ring and the clock follower sees every pulse with its own arrival stamp.

/// Entries in one port's sync lane.
pub const SYNC_CAPACITY: usize = 2048;

/// One offered Clock, as the input callback stamped it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockPulse {
    /// The per-open sequence shared with every other message of the port (`InputEvent::seq`). It
    /// only orders the Clock against the transport lane's Start, Continue, Stop and Song Position:
    /// a gap in it alone is never clock loss, because notes and every other message consume it too.
    pub seq: u64,
    /// The per-port Clock ordinal: 1 for the first Clock offered since the port opened, counting
    /// every Clock offered to this lane, including one it then failed to push. A gap in the ordinals
    /// a consumer receives is exactly a lost Clock.
    pub ordinal: u64,
    /// The host arrival stamp of the callback that delivered it ([`InputEvent::host_arrival_ns`]
    /// scale). Clocks delivered in one callback share it (a burst).
    ///
    /// [`InputEvent::host_arrival_ns`]: crate::InputEvent::host_arrival_ns
    pub host_ns: u64,
}

/// The producer side, owned by the input callback's sink. Never allocates, locks or waits.
pub(crate) struct SyncProducer {
    lane: rtrb::Producer<ClockPulse>,
    ordinal: u64,
    pub(crate) published: u64,
}

impl SyncProducer {
    pub(crate) fn new() -> (Self, rtrb::Consumer<ClockPulse>) {
        let (lane, consumer) = rtrb::RingBuffer::new(SYNC_CAPACITY);
        (Self { lane, ordinal: 0, published: 0 }, consumer)
    }

    /// Offers one Clock. Returns false when the lane was full: the caller sets the port's sticky
    /// sync loss. The ordinal advances either way.
    pub(crate) fn offer(&mut self, seq: u64, host_ns: u64) -> bool {
        self.ordinal = self.ordinal.saturating_add(1);
        let pushed = self.lane.push(ClockPulse { seq, ordinal: self.ordinal, host_ns }).is_ok();
        if pushed {
            self.published = self.published.wrapping_add(1);
        }
        pushed
    }
}
