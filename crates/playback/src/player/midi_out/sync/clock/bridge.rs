//! The clocks of a span whose run was dropped at the run limit ([`super`], ADR 0066 section 6).

/// ADR 0066 section 6, the run limit: the clocks of a span whose run was dropped at the [`RUNS`](super::RUNS)
/// limit, sent before the crossings of the run that carries them (the one whose record dropped
/// it), so the receiver's count is kept. Their deadlines are evenly spaced from `from` (the
/// dropped run's first unsent crossing, or the next clock of a bridge it carried) to `to` (the
/// carrier's record boundary), each then clamped as any running crossing. They belong to the span
/// before the carrier: no unsent start of the carrier holds them, and a transport byte waits behind
/// them ([`PortClock::current_ended`](super::PortClock::current_ended)).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Bridge {
    pub(super) count: i64,
    pub(super) sent: i64,
    pub(super) from: f64,
    pub(super) to: f64,
    /// The local period the spacing clamps take for each clock: the dropped run's own local period
    /// at its first unsent crossing (or the period of the bridge it carried), kept between the
    /// spacing (the dropped span's mean period) and, for two or more clocks, twice the spacing; the
    /// deadlines keep the spacing ([`Run::bridge_into`](super::Run::bridge_into)). Spacing only: never the lateness
    /// tolerance, which is the represented crossing's own period ([`Self::tolerance`]).
    pub(super) period: f64,
    /// The local periods of the first and the last crossing the bridge represents (ruled
    /// 2026-12-12, D11: a clock's lateness tolerance is the local period of the crossing it stands
    /// for, as an ordinary clock's is, whatever queue overflow changed its representation). Clock
    /// `j` takes the period interpolated between them: exact at one tempo; across a tempo change
    /// inside a merged span, between its ends' periods. Two values whatever the merges: a merge
    /// keeps the carried bridge's first period and takes the dropped run's last.
    pub(super) first_period: f64,
    pub(super) last_period: f64,
    /// The worker's readout when the run was dropped: no clock of the bridge is due before it.
    pub(super) read_ns: u64,
}

impl Bridge {
    /// Clocks still to send.
    pub(super) fn left(&self) -> i64 {
        self.count - self.sent
    }

    /// The lateness tolerance of clock `j` (0-based): the local period of the crossing it stands for.
    pub(super) fn tolerance(&self, j: i64) -> f64 {
        if self.count <= 1 {
            return self.first_period;
        }
        self.first_period + (self.last_period - self.first_period) * j as f64 / (self.count - 1) as f64
    }

    /// The grid deadline of clock `j` (0-based).
    pub(super) fn deadline(&self, j: i64) -> f64 {
        self.from + (self.to - self.from) * j as f64 / self.count as f64
    }
}
