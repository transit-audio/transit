//! Hand moves of continuous controls (ADR 0058, decision 7, slice G4): a fader, the master, the static
//! trim (with its phase invert), a send level or a pan row changed by a new snapshot glides to its new
//! target instead of stepping at the next block.
//!
//! - **Detection.** Only when a stage is valid and the block's snapshot is not the one it last
//!   rendered with: the target at `p`, the last sample the stage rendered, is computed under the new
//!   snapshot with each term's Touch state at `p` held fixed (a term held at `p` and released now
//!   gives its static value). A bitwise change starts a ramp from `h_last`, the smoothed value the
//!   stage used at `p`; anything else changes nothing, bit for bit.
//! - **The ramp.** At each sample `k += 1`; while `k < N`, `H = from + (T - from) · (k / N)` in `f64`,
//!   `T` the stage's unrounded target at that sample (it may move); at `k = N`, `H = T`, selected, and
//!   the ramp ends. `N` is `N_c` (20 ms, [`control_samples`]); a phase invert toggle ramps over `N_s`
//!   (5 ms). A new move mid-ramp restarts from the smoothed value with the full length.
//! - **State** lives with the strip ([`HandRamps`], one allocation made with the strip on the control
//!   thread and swapped into a reused strip): kept across Stop, panic, seeks, loop wraps and plan
//!   adoption; a rebuilt strip, a stage counted at another rate, a send pointed somewhere else or an
//!   output whose destination changed starts invalid, and its first block applies the target.
//!
//! Allocation-free; per block one target evaluation per stage on a new snapshot, per sample one
//! multiply-add per ramping value.

use super::*;
use crate::fader::pan::Row;

/// The continuous-control ramp length `N_c` in samples at `rate` Hz: 20 ms rounded half up, in
/// integers (decision 9), at least 1.
pub(crate) fn control_samples(rate: u32) -> u32 {
    let n = (u64::from(rate) * 20 + 500) / 1000;
    u32::try_from(n).unwrap_or(u32::MAX).max(1)
}

/// A term's Touch state at a stage's last rendered sample, which detection holds fixed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TouchAt {
    /// The snapshot decides (its lane, or its static value): not held and not returning.
    #[default]
    Read,
    /// Held in Touch: the static value.
    Held,
    /// Returning: samples left at that sample and the return's length.
    Return(u32, u32),
}

impl TouchAt {
    /// The state `offset` samples into a block of a term held (`held`) or returning with `ret` at the
    /// block's first sample.
    pub(crate) fn of(held: bool, ret: Option<(u32, u32)>, offset: usize) -> Self {
        if held {
            return TouchAt::Held;
        }
        match ret {
            Some((left, len)) => match left.saturating_sub(u32::try_from(offset).unwrap_or(u32::MAX)) {
                0 => TouchAt::Read,
                l => TouchAt::Return(l, len),
            },
            None => TouchAt::Read,
        }
    }

    /// The return this state gives a term that reads its lane: `None` unless returning.
    pub(crate) fn ret(self) -> Option<(u32, u32)> {
        match self {
            TouchAt::Return(l, n) => Some((l, n)),
            _ => None,
        }
    }
}

/// A ramp's count over one block: the counter before the block's first sample and the length (0: no
/// ramp runs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ramp {
    k0: u32,
    n: u32,
}

impl Ramp {
    /// No ramp.
    pub(crate) const NONE: Self = Ramp { k0: 0, n: 0 };

    /// A ramp of `n` samples (at least 1) that starts at the block's first sample.
    pub(crate) fn start(n: u32) -> Self {
        Ramp { k0: 0, n: n.max(1) }
    }

    /// True when no ramp runs in the block.
    pub(crate) fn idle(self) -> bool {
        self.n == 0
    }

    /// True when the ramp starts at the block's first sample.
    pub(crate) fn starts(self) -> bool {
        self.n > 0 && self.k0 == 0
    }

    /// The samples from the block's first during which the ramp runs, its last sample (where it
    /// lands on the target) included.
    pub(crate) fn running_for(self) -> usize {
        usize::try_from(self.n.saturating_sub(self.k0)).unwrap_or(usize::MAX)
    }

    /// `k / N` at sample `i` of the block while `k < N`; `None` from `k = N` on (the target itself).
    #[inline]
    pub(crate) fn frac(self, i: usize) -> Option<f64> {
        if self.n == 0 {
            return None;
        }
        let k = u64::from(self.k0).saturating_add(i as u64).saturating_add(1);
        (k < u64::from(self.n)).then(|| k as f64 / f64::from(self.n))
    }

    /// The counter after `frames` more samples, and the length left running (0 once it landed).
    fn after(self, frames: usize) -> Ramp {
        if self.n == 0 {
            return Ramp::NONE;
        }
        let k = u64::from(self.k0).saturating_add(frames as u64);
        if k >= u64::from(self.n) { Ramp::NONE } else { Ramp { k0: u32::try_from(k).unwrap_or(u32::MAX), n: self.n } }
    }
}

/// `from + (t - from) · f` while the ramp runs, else `t` (selected).
#[inline]
pub(crate) fn smooth(from: f64, t: f64, f: Option<f64>) -> f64 {
    match f {
        Some(f) => from + (t - from) * f,
        None => t,
    }
}

/// A scalar stage's ramp over one block: its start value and its count.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RampRun {
    pub(crate) from: f64,
    pub(crate) ramp: Ramp,
}

impl RampRun {
    /// No ramp.
    pub(crate) const NONE: Self = RampRun { from: 0.0, ramp: Ramp::NONE };

    /// `H` at sample `i` of the block for the target `t` there.
    #[inline]
    pub(crate) fn at(self, i: usize, t: f64) -> f64 {
        smooth(self.from, t, self.ramp.frac(i))
    }

    /// The run after `frames` more samples.
    pub(crate) fn after(self, frames: usize) -> Self {
        RampRun { from: self.from, ramp: self.ramp.after(frames) }
    }

    /// Test seam (#742's state record).
    #[cfg(feature = "testing")]
    pub(crate) fn record(self, w: &mut transit_state_record::Writer<'_>) {
        w.f64(self.from);
        w.u32(self.ramp.k0);
        w.u32(self.ramp.n);
    }

    /// `H` at the sample before the block (the ramp's start value when it starts here) for the
    /// target `t`.
    pub(crate) fn before(self, t: f64) -> f64 {
        if self.ramp.n == 0 { t } else { smooth(self.from, t, Some(f64::from(self.ramp.k0) / f64::from(self.ramp.n))) }
    }
}

/// One scalar stage's hand state (decision 7): a fader stage, the master's level, the static trim or
/// a send level.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HandRamp {
    valid: bool,
    /// The snapshot (plan generation) the stage last rendered with.
    snapshot: u64,
    /// The `N_c` it counts in: a stage counted at another rate starts fresh.
    nc: u32,
    /// The timeline position of the last sample it rendered (the parked position when stopped).
    p: Samples,
    /// The unrounded target it computed there, and whether the per-sample rule was forced there
    /// (stopped, a Touch return or a hand ramp running; otherwise the stepping where eligible).
    t_last: f64,
    exact: bool,
    /// The smoothed value it used there.
    h_last: f64,
    /// The Touch state there of each term that can return (a fader's Volume and trim lane terms; a
    /// send's level term first).
    touch: [TouchAt; 2],
    from: f64,
    ramp: Ramp,
}

impl HandRamp {
    /// The block's ramp. A stage without state, or counted in another `nc`, has none: its first block
    /// applies the target. On a new `snapshot`, `target` gives `T'(p)` and the ramp length to use if it
    /// differs bitwise from the last target.
    pub(crate) fn begin(&mut self, snapshot: u64, nc: u32, target: impl FnOnce(&Self) -> (f64, u32)) -> RampRun {
        if !self.valid || self.nc != nc {
            *self = HandRamp { nc, ..HandRamp::default() };
            return RampRun::NONE;
        }
        if self.snapshot != snapshot {
            let (t, n) = target(self);
            if t.to_bits() != self.t_last.to_bits() {
                (self.from, self.ramp) = (self.h_last, Ramp { k0: 0, n: n.max(1) });
            }
        }
        RampRun { from: self.from, ramp: self.ramp }
    }

    /// After the block: the stage rendered `frames` samples with the snapshot `snapshot`, the last at
    /// `p` with the target `t` there, the per-sample rule forced there when `exact` (a running ramp makes it so),
    /// and its terms' Touch states there.
    pub(crate) fn rendered(&mut self, snapshot: u64, frames: usize, p: Samples, t: f64, exact: bool, touch: [TouchAt; 2]) {
        if frames == 0 {
            return;
        }
        let last = frames - 1;
        let run = RampRun { from: self.from, ramp: self.ramp };
        let exact = exact || run.ramp.running_for() > last;
        *self = HandRamp {
            valid: true,
            snapshot,
            nc: self.nc,
            p,
            t_last: t,
            exact,
            h_last: run.at(last, t),
            touch,
            from: self.from,
            ramp: self.ramp.after(frames),
        };
    }

    /// Where detection evaluates the new target: the last rendered position, the terms' Touch states
    /// there, and whether the target there was evaluated per sample.
    pub(crate) fn at(&self) -> (Samples, [TouchAt; 2], bool) {
        (self.p, self.touch, self.exact)
    }

    /// The last target (detection of a trim compares its sign).
    pub(crate) fn last_target(&self) -> f64 {
        self.t_last
    }

    /// Test seam (#742's state record).
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        w.bool(self.valid);
        w.u64(self.snapshot);
        w.u32(self.nc);
        w.i64(self.p);
        w.f64(self.t_last);
        w.bool(self.exact);
        w.f64(self.h_last);
        self.touch.iter().for_each(|t| touch_record(*t, w));
        w.f64(self.from);
        w.u32(self.ramp.k0);
        w.u32(self.ramp.n);
    }
}

/// A row's coefficients in `f64`.
pub(crate) type Row64 = [f64; MAX_CHANNELS];

/// A pan row's ramp over one block: each coefficient's start value and the count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowRampRun {
    pub(crate) from: Row64,
    pub(crate) ramp: Ramp,
}

impl RowRampRun {
    /// No ramp.
    pub(crate) const NONE: Self = RowRampRun { from: [0.0; MAX_CHANNELS], ramp: Ramp::NONE };
}

/// One pan row's hand state (decision 7, per row; decision 8's held row for a running return).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RowRamp {
    valid: bool,
    snapshot: u64,
    nc: u32,
    /// The stage's destination and shape the state counts for: another starts fresh.
    key: u64,
    p: Samples,
    /// The row's target there, unrounded, and whether the transport was stopped (every knot at `p`).
    t_last: Row64,
    stopped: bool,
    /// The Touch state there of the row's pan parameter.
    touch: TouchAt,
    from: Row64,
    ramp: Ramp,
    /// `H_r`: the row at the parameter's static value, captured at its release (decision 8), while
    /// its return runs.
    held: Option<Row>,
}

impl RowRamp {
    /// The block's ramp of a row whose state counts for `key` in `nc`; on a new `snapshot`, `target`
    /// gives the row at `p` under it (decision 7's detection), compared coefficient by coefficient.
    pub(crate) fn begin(&mut self, snapshot: u64, nc: u32, key: u64, target: impl FnOnce(&Self) -> Row64) -> RowRampRun {
        if !self.valid || self.nc != nc || self.key != key {
            *self = RowRamp { nc, key, ..RowRamp::default() };
            return RowRampRun::NONE;
        }
        if self.snapshot != snapshot {
            let t = target(self);
            if t.iter().zip(&self.t_last).any(|(a, b)| a.to_bits() != b.to_bits()) {
                // `H` at `p`: the ramp's formula there while it ran on, else the target itself.
                let f = (self.ramp.n > 0).then(|| f64::from(self.ramp.k0) / f64::from(self.ramp.n));
                let mut from = [0.0; MAX_CHANNELS];
                for ((o, &a), &t) in from.iter_mut().zip(&self.from).zip(&self.t_last) {
                    *o = smooth(a, t, f);
                }
                (self.from, self.ramp) = (from, Ramp { k0: 0, n: nc });
            }
        }
        RowRampRun { from: self.from, ramp: self.ramp }
    }

    /// The held row for a block in which the row's parameter returns (`returning`): the one captured
    /// at its release, or `law`'s row at the static value when the return starts now; `None` (and
    /// forgotten) while it does not return.
    pub(crate) fn held(&mut self, returning: bool, law: impl FnOnce() -> Row) -> Option<Row> {
        if returning {
            Some(*self.held.get_or_insert_with(law))
        } else {
            self.held = None;
            None
        }
    }

    /// After the block: the row rendered `frames` samples with `snapshot`, the last at `p` with the
    /// target `t` there (`stopped`: at the parked position), its parameter's Touch state there.
    pub(crate) fn rendered(&mut self, snapshot: u64, frames: usize, p: Samples, t: Row64, stopped: bool, touch: TouchAt) {
        if frames == 0 {
            return;
        }
        (self.valid, self.snapshot, self.p, self.t_last, self.stopped, self.touch) = (true, snapshot, p, t, stopped, touch);
        self.ramp = self.ramp.after(frames);
    }

    /// Forgets the state: the next block applies its target at once (a state never begun is left as
    /// it is, so a row that stays unused costs nothing per block).
    pub(crate) fn clear(&mut self) {
        if self.nc != 0 {
            *self = RowRamp::default();
        }
    }

    /// Where detection evaluates the new row: the last rendered position, whether it was stopped, the
    /// parameter's Touch state there and the held row.
    pub(crate) fn at(&self) -> (Samples, bool, TouchAt, Option<Row>) {
        (self.p, self.stopped, self.touch, self.held)
    }

    /// Test seam (#742's state record).
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        w.bool(self.valid);
        w.u64(self.snapshot);
        w.u32(self.nc);
        w.u64(self.key);
        w.i64(self.p);
        self.t_last.iter().for_each(|x| w.f64(*x));
        w.bool(self.stopped);
        touch_record(self.touch, w);
        self.from.iter().for_each(|x| w.f64(*x));
        w.u32(self.ramp.k0);
        w.u32(self.ramp.n);
        w.present(self.held, |w, r| w.f32s(&r));
    }
}

#[cfg(feature = "testing")]
fn touch_record(t: TouchAt, w: &mut transit_state_record::Writer<'_>) {
    match t {
        TouchAt::Read => w.u32(0),
        TouchAt::Held => w.u32(1),
        TouchAt::Return(l, n) => {
            w.u32(2);
            w.u32(l);
            w.u32(n);
        }
    }
}

/// One send's hand state: its level, its matrix's first two rows, and the destination they count for
/// (decision 15: kept while the send slot and its target are unchanged).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SendRamps {
    pub(crate) route: u64,
    /// The glides of the send's own gate and, for a pre-fader send, of the strip's gate as it reads it.
    pub(crate) gate: crate::gate::GateGlide,
    pub(crate) strip_gate: crate::gate::GateGlide,
    pub(crate) level: HandRamp,
    pub(crate) rows: [RowRamp; 2],
}

impl SendRamps {
    /// The send's state for the destination keyed `route`: forgotten when it changed.
    pub(crate) fn to(&mut self, route: u64) -> &mut Self {
        if self.route != route {
            *self = SendRamps { route, ..SendRamps::default() };
        }
        self
    }

    /// Forgets the send's state for a block in which it reaches no destination: when it does again,
    /// its first block applies its targets at once.
    pub(crate) fn forget(&mut self) {
        if self.level.nc != 0 || self.rows.iter().any(|r| r.nc != 0) {
            *self = SendRamps { route: self.route, ..SendRamps::default() };
        }
    }

    /// Forgets the send's state for an empty slot (a slot that never held one is left as it is).
    pub(crate) fn empty(&mut self) {
        if self.route != 0 {
            *self = SendRamps::default();
        }
    }
}

/// A strip's hand state (decision 15's table): its fader stage (or the master's level) and that
/// stage's gate, its static trim, its output matrix's first two rows and each send's.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HandRamps {
    pub(crate) fader: HandRamp,
    /// The glide of the fader stage's gate.
    pub(crate) gate: crate::gate::GateGlide,
    /// The fader stage's ramp over its last block (the write stamps report where a glide stood and
    /// where it landed, #614 P.8).
    pub(crate) fader_last: RampRun,
    pub(crate) trim: HandRamp,
    pub(crate) out: [RowRamp; 2],
    pub(crate) sends: [SendRamps; SEND_SLOTS],
}

impl HandRamps {
    /// Test seam (feature `testing`, #742's omission controls): the fader's ramp mid-flight, or one
    /// sample further into it when it already runs.
    #[cfg(feature = "testing")]
    pub(crate) fn nudge(&mut self) {
        let r = &mut self.fader.ramp;
        *r = if r.n == 0 { Ramp { k0: 1, n: 960 } } else { Ramp { k0: (r.k0 + 1) % r.n, n: r.n } };
    }

    /// Test seam (#742's state record).
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        self.fader.record(w);
        self.gate.record(w);
        self.trim.record(w);
        self.out.iter().for_each(|r| r.record(w));
        for s in &self.sends {
            w.u64(s.route);
            s.gate.record(w);
            s.strip_gate.record(w);
            s.level.record(w);
            s.rows.iter().for_each(|r| r.record(w));
        }
    }
}

#[cfg(test)]
#[path = "hand_tests.rs"]
mod tests;
