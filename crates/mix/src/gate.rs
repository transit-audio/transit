//! The gate (ADR 0058, decision 6): mute and solo as the ratio of two integer counts, exactly 0 and
//! exactly 1 at rest, with a ramp of `N_s` samples (5 ms, [`switch_samples`]) between.
//!
//! - **The lane gate** `c_a(n)` counts the samples `k` in `[n - N_s + 1, n]` at which a step lane
//!   (Mute, SendMute) reads audible (value below 0.5; without a ruling lane every sample is audible).
//!   It is a function of the lane and `n` alone: at a block's first sample the window is counted by
//!   walking the lane's steps inside it, then each sample adds the one entering and drops the one
//!   leaving. The ramp is anchored at the breakpoint: an isolated mute at `p` gives
//!   `c_a(p + j) = N_s - 1 - j`, whatever the block size or the start position.
//! - **The hand gate** `c_h` is a counter kept with the strip (or the send), stepping by one per
//!   rendered sample toward its target: 0 while muted by hand, soloed out or behind a muted VCA (a
//!   send: muted by hand), else `N_s`. A strip or send without state yet takes its target at once.
//! - **The glide** ([`GateGlide`]): the lane gate is a function of the lane, so a new plan in which the
//!   lanes that rule are others (a group or VCA deactivated, its automation Off, its Mute held in
//!   Touch, a lane edited under the playhead) would move it in one sample. When the lane count at the
//!   last sample rendered differs under the new plan, the gate glides from the value it had there to
//!   its new value over `N_s` samples, and the hand gate, its change included, is at its target at
//!   once: one move, so a Mute handed from the lane to the button lets nothing through.
//! - **The value** `gate64(n) = (c_h · c_a) as f64 / (N_s · N_s) as f64`, never rounded on its way:
//!   the fader stage multiplies its level by it, a pre-fader send multiplies its gain by it.
//!
//! Allocation-free; per block one walk of at most `N_s` lane steps, per sample two cursor steps.

use super::*;
use crate::hand::{Ramp, RampRun};
use transit_model::gain_lane::GainCursor;
use transit_model::{AutomationLane, AutomationPoint};

/// A step lane's audibility at `k` for a cursor at or before `k`: below 0.5 is audible.
#[inline]
fn audible(points: &[AutomationPoint], index: Option<&[u32]>, cursor: &mut GainCursor, k: Samples) -> bool {
    cursor.advance(points, index, k);
    cursor.value(points, k, true).is_none_or(|v| v < 0.5)
}

/// A step lane's audibility at `k` and the first sample after `k` at which it may change, for a cursor
/// at or before `k` (a group's own sample is a run of its own).
fn run_at(points: &[AutomationPoint], index: Option<&[u32]>, cursor: &mut GainCursor, k: Samples) -> (bool, Samples) {
    let aud = audible(points, index, cursor, k);
    let until = match cursor.piece(points, index, k) {
        Some(q) if q.prev == Some(k) => k.saturating_add(1),
        Some(q) => q.next.unwrap_or(Samples::MAX),
        None => Samples::MAX,
    };
    (aud, until)
}

/// Walks the steps of a step lane over `[from, to]`: calls `each(audible, samples)` for each run of
/// samples with one value. A group's own sample is a run of its own (its first value); between groups
/// the lane holds the last value of the group before.
fn runs(points: &[AutomationPoint], index: Option<&[u32]>, from: Samples, to: Samples, mut each: impl FnMut(bool, u64)) {
    let mut c = GainCursor::seek(points, from);
    let mut p = from;
    while p <= to {
        let aud = audible(points, index, &mut c, p);
        let end = match c.piece(points, index, p) {
            Some(q) if q.prev == Some(p) => p,
            Some(q) => q.next.map_or(to, |b| b.saturating_sub(1).min(to)),
            None => to,
        };
        each(aud, u64::try_from(end.saturating_sub(p)).unwrap_or(0).saturating_add(1));
        if end >= to {
            break;
        }
        p = end + 1;
    }
}

/// The audible samples of a step lane in `[from, to]` (0 when `to < from`).
fn audible_in(points: &[AutomationPoint], index: Option<&[u32]>, from: Samples, to: Samples) -> u32 {
    let mut count = 0u64;
    runs(points, index, from, to, |aud, n| {
        if aud {
            count = count.saturating_add(n);
        }
    });
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// `Some(audible)` when a step lane reads one audibility over all of `[from, to]`.
fn uniform(points: &[AutomationPoint], index: Option<&[u32]>, from: Samples, to: Samples) -> Option<bool> {
    let mut seen: Option<bool> = None;
    let mut mixed = false;
    runs(points, index, from, to, |aud, _| {
        if seen.is_some_and(|s| s != aud) {
            mixed = true;
        }
        seen = Some(aud);
    });
    if mixed { None } else { seen }
}

/// A ruling step lane (its points and group index), or none: every sample audible.
#[derive(Clone, Copy, Default)]
pub(crate) struct StepLane<'a> {
    pub(crate) points: &'a [AutomationPoint],
    pub(crate) index: Option<&'a [u32]>,
}

/// `c_a(at)`: the audible samples of `lane` in the window of `n` that ends at `at` (`n` with no lane).
fn count_at(lane: StepLane<'_>, n: u32, at: Samples) -> u32 {
    if lane.points.is_empty() { n } else { audible_in(lane.points, lane.index, at.saturating_sub(Samples::from(n).saturating_sub(1)), at) }
}

/// The lane gate over one block, sample by sample (see the module docs).
#[derive(Clone, Copy)]
pub(crate) struct LaneGate<'a> {
    lane: StepLane<'a>,
    n: u32,
    /// `c_a` at the sample before `next`.
    count: u32,
    enter: GainCursor,
    leave: GainCursor,
    /// The audibility of the sample entering (leaving) the window and the first sample at which it
    /// may change: the cursors move only where the lane can change.
    enter_run: (bool, Samples),
    leave_run: (bool, Samples),
    next: Samples,
    stopped: bool,
    /// The block's start and pace, and the frames counted so far: frame `i` brings the window to
    /// session sample `pace.at(pos, i)` (one sample a frame while playing; while following, the
    /// samples of its musical span, so a mute lands at its musical place).
    pos: Samples,
    pace: crate::pace::Pace,
    i: usize,
    /// Following (decided once per block): only then does a frame move the window by other than
    /// one session sample.
    follow: bool,
}

impl<'a> LaneGate<'a> {
    /// The lane gate of `lane` for a block starting at `pos` (every sample at `pos` when stopped).
    pub(crate) fn new(lane: StepLane<'a>, n: u32, pos: Samples, pace: impl Into<crate::pace::Pace>) -> Self {
        let pace = pace.into();
        let stopped = pace.stopped();
        let w = Samples::from(n);
        let (points, index) = (lane.points, lane.index);
        if points.is_empty() {
            let run = (true, Samples::MIN);
            return LaneGate {
                lane,
                n,
                count: n,
                enter: GainCursor::default(),
                leave: GainCursor::default(),
                enter_run: run,
                leave_run: run,
                next: pos,
                stopped,
                pos,
                pace,
                i: 0,
                follow: !stopped && !pace.unit(),
            };
        }
        // Stopped: `c_a(pos)` at every sample. Playing: `c_a(pos - 1)`, and each sample moves on.
        let last = if stopped { pos } else { pos.saturating_sub(1) };
        let count = audible_in(points, index, last.saturating_sub(w - 1), last);
        let run = (true, Samples::MIN);
        LaneGate {
            lane,
            n,
            count,
            enter: GainCursor::seek(points, pos),
            leave: GainCursor::seek(points, pos.saturating_sub(w)),
            enter_run: run,
            leave_run: run,
            next: pos,
            stopped,
            pos,
            pace,
            i: 0,
            follow: !stopped && !pace.unit(),
        }
    }

    /// `Some(c_a)` when the count is one value over the block of `frames` from `pos`.
    pub(crate) fn constant(lane: StepLane<'_>, n: u32, pos: Samples, frames: usize, pace: impl Into<crate::pace::Pace>) -> Option<u32> {
        if lane.points.is_empty() {
            return Some(n);
        }
        let w = Samples::from(n);
        let last = pace.into().at(pos, frames.saturating_sub(1));
        uniform(lane.points, lane.index, pos.saturating_sub(w - 1), last).map(|aud| if aud { n } else { 0 })
    }

    /// `c_a` at the next sample of the block.
    #[inline]
    pub(crate) fn next(&mut self) -> u32 {
        if self.lane.points.is_empty() || self.stopped {
            return self.count;
        }
        // One session sample a frame: the window moves on by one.
        if !self.follow {
            self.step();
            return self.count;
        }
        // The window moves through every session sample up to this frame's (one while playing;
        // none, one or more while following).
        let to = self.pace.at(self.pos, self.i);
        self.i += 1;
        while self.next <= to {
            self.step();
        }
        self.count
    }

    /// Moves the window on by one session sample.
    #[inline]
    fn step(&mut self) {
        let p = self.next;
        self.next = p.saturating_add(1);
        let (points, index) = (self.lane.points, self.lane.index);
        if p >= self.enter_run.1 {
            self.enter_run = run_at(points, index, &mut self.enter, p);
        }
        let q = p.saturating_sub(Samples::from(self.n));
        if q >= self.leave_run.1 {
            self.leave_run = run_at(points, index, &mut self.leave, q);
        }
        let (into, out) = (self.enter_run.0, self.leave_run.0);
        self.count = (self.count + u32::from(into)).saturating_sub(u32::from(out)).min(self.n);
    }
}

/// A hand-gate counter (strip or send): `c_h`, the ramp length it counts in, and whether it has a
/// value yet (a rebuilt strip or a new send takes its target at once).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct HandGate {
    h: u32,
    n: u32,
    valid: bool,
}

/// One block's hand gate: the counter at the block's start and its target.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct HandRun {
    pub(crate) h0: u32,
    pub(crate) target: u32,
}

impl HandRun {
    /// `c_h` at sample `i` of the block (the counter steps before each sample is used).
    #[inline]
    pub(crate) fn at(self, i: usize) -> u32 {
        let k = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
        if self.h0 < self.target { self.h0.saturating_add(k).min(self.target) } else { self.h0.saturating_sub(k).max(self.target) }
    }

    /// True when the counter is at its target (it does not move in the block).
    pub(crate) fn at_rest(self) -> bool {
        self.h0 == self.target
    }
}

impl HandGate {
    /// The block's run toward `target` (`open`: `n`, else 0) in a ramp of `n` samples; a counter
    /// without a value, or counted in another length, takes the target at once.
    pub(crate) fn begin(&mut self, open: bool, n: u32) -> HandRun {
        let target = if open { n } else { 0 };
        if !self.valid || self.n != n {
            *self = HandGate { h: target, n, valid: true };
        }
        HandRun { h0: self.h, target }
    }

    /// The strip (or send) rendered `frames` samples of `run`.
    pub(crate) fn rendered(&mut self, run: HandRun, frames: usize) {
        if frames > 0 {
            self.h = run.at(frames - 1);
        }
    }

    /// Puts the counter at `run`'s target for the whole block (a [`GateGlide`] takes the move over);
    /// returns the block's run at rest there.
    pub(crate) fn land(&mut self, run: HandRun) -> HandRun {
        self.h = run.target;
        HandRun { h0: run.target, target: run.target }
    }

    /// Forgets the counter: the next block takes its target at once.
    pub(crate) fn clear(&mut self) {
        *self = HandGate::default();
    }

    /// Test seam (#742's state record).
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        w.u32(self.h);
        w.u32(self.n);
        w.bool(self.valid);
    }
}

/// The live state of one gate that a new plan's lanes cannot step (see the module docs): what it read
/// and gave at the last sample it rendered, and the glide that runs. A gate without state has none: its
/// first block applies its value. Only a new plan starts one: a jump of the read position (a Locate, a
/// loop wrap) takes the lane's value there at once, as a lane read there always did, and a glide that
/// runs goes on across it toward the value there. Allocation-free.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct GateGlide {
    valid: bool,
    /// The plan it last rendered with, and the ramp length it counts in.
    snapshot: u64,
    n: u32,
    /// The last sample's read position, with the lane and hand counts there and the value used.
    p: Samples,
    count: u32,
    hand: u32,
    value: f64,
    run: RampRun,
}

impl GateGlide {
    /// Whether `lane`, under the new plan `snapshot`, reads otherwise at the last rendered sample.
    pub(crate) fn moved(&self, lane: StepLane<'_>, snapshot: u64, n: u32) -> bool {
        self.valid && self.n == n && self.snapshot != snapshot && count_at(lane, n, self.p) != self.count
    }

    /// The block's glide for a hand gate at `h0` before its first sample and the ruling `lane`: a new
    /// one when the plan `snapshot` changes the gate at the last rendered sample.
    pub(crate) fn begin(&mut self, h0: u32, lane: StepLane<'_>, snapshot: u64, n: u32) -> RampRun {
        if !self.valid || self.n != n {
            *self = GateGlide::default();
            return RampRun::NONE;
        }
        let product = |h: u32, c: u32| u64::from(h) * u64::from(c);
        if self.snapshot != snapshot && product(h0, count_at(lane, n, self.p)) != product(self.hand, self.count) {
            self.run = RampRun { from: self.value, ramp: Ramp::start(n) };
        }
        self.run
    }

    /// After (or before) the render of `frames` samples with `hand` and `lane`, the last read at `p`.
    pub(crate) fn rendered(&mut self, hand: HandRun, lane: StepLane<'_>, snapshot: u64, n: u32, frames: usize, p: Samples) {
        let Some(last) = frames.checked_sub(1) else { return };
        let (h, count) = (hand.at(last), count_at(lane, n, p));
        let t = f64::from(h * count) / (f64::from(n.max(1)) * f64::from(n.max(1)));
        *self = GateGlide { valid: true, snapshot, n, p, count, hand: h, value: self.run.at(last, t), run: self.run.after(frames) };
    }

    /// Test seam (#742's state record).
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        w.bool(self.valid);
        w.u64(self.snapshot);
        w.u32(self.n);
        w.i64(self.p);
        w.u32(self.count);
        w.u32(self.hand);
        w.f64(self.value);
        self.run.record(w);
    }
}

/// A gate over one block: its hand run and its lane gate, `gate64` sample by sample, from the value it
/// glides from while a [`GateGlide`] runs.
#[derive(Clone, Copy)]
pub(crate) struct GateRun<'a> {
    hand: HandRun,
    lane: LaneGate<'a>,
    /// `Some(value)` when the gate is one value over the block.
    fixed: Option<f64>,
    nn: f64,
    i: usize,
    glide: RampRun,
}

impl<'a> GateRun<'a> {
    /// A gate that is `value` at every sample (the master's 1.0, a post-fader send's strip factor).
    pub(crate) fn fixed(value: f64) -> Self {
        GateRun {
            hand: HandRun::default(),
            lane: LaneGate::new(StepLane::default(), 1, 0, true),
            fixed: Some(value),
            nn: 1.0,
            i: 0,
            glide: RampRun::NONE,
        }
    }

    /// The gate of `hand` and `lane` over the block of `frames` from `pos` (`stopped`: every sample at
    /// `pos`), counted in ramps of `n` samples. A ramp of 0 samples (a strip's state before its first
    /// render, `StripGains::default()`) counts as 1, so the ratio is never `0 / 0`: its hand run is
    /// then at 0 and the gate is exactly 0, never NaN.
    pub(crate) fn new(hand: HandRun, lane: StepLane<'a>, n: u32, pos: Samples, frames: usize, pace: impl Into<crate::pace::Pace>) -> Self {
        let pace: crate::pace::Pace = pace.into();
        let n = n.max(1);
        let nn = f64::from(n) * f64::from(n);
        let fixed = if hand.at_rest() { LaneGate::constant(lane, n, pos, frames, pace).map(|c| f64::from(hand.h0 * c) / nn) } else { None };
        // `c_h · c_a` stays below 2^53 through 768 kHz (`N_s` 3,840), so the ratio is one division.
        GateRun { hand, lane: LaneGate::new(lane, n, pos, pace), fixed, nn, i: 0, glide: RampRun::NONE }
    }

    /// The gate gliding with `glide` ([`GateGlide::begin`]): moving while it runs.
    pub(crate) fn gliding(mut self, glide: RampRun) -> Self {
        if !glide.ramp.idle() {
            self.fixed = None;
        }
        self.glide = glide;
        self
    }

    /// The gate of a block whose read positions jump inside it (a piece boundary, #614 P.6): one
    /// value over the block only when the lane gate cannot move (no ruling lane).
    pub(crate) fn across_pieces(mut self) -> Self {
        if !self.lane.lane.points.is_empty() {
            self.fixed = None;
        }
        self
    }

    /// A piece boundary at the next sample (#614, P.6): the lane gate's window is counted again at
    /// the new read position `x`, as at a block's first sample; the hand gate goes on.
    pub(crate) fn seek(&mut self, x: Samples) {
        if self.fixed.is_none() {
            self.lane = LaneGate::new(self.lane.lane, self.lane.n, x, self.lane.stopped);
        }
    }

    /// `Some(value)` when the gate is one value over the whole block.
    pub(crate) fn constant(&self) -> Option<f64> {
        self.fixed
    }

    /// Multiplies each of `h` by the gate at the next samples of the block, in order (one value:
    /// exactly 1 leaves `h` as it is, which is what the product gives).
    pub(crate) fn mul(&mut self, h: &mut [f64]) {
        match self.fixed {
            Some(1.0) => {}
            Some(v) => h.iter_mut().for_each(|x| *x *= v),
            None => h.iter_mut().for_each(|x| *x *= self.next()),
        }
    }

    /// `gate64` at the next sample of the block.
    #[inline]
    pub(crate) fn next(&mut self) -> f64 {
        if let Some(v) = self.fixed {
            return v;
        }
        let ca = self.lane.next();
        let i = self.i;
        self.i += 1;
        self.glide.at(i, f64::from(self.hand.at(i) * ca) / self.nn)
    }
}

/// A strip's gain live state beyond the fader's (ADR 0058 G2, decision 15's table): its hand gate,
/// each send's hand gate with the target it counts for, and this block's gate (read by the strip's
/// own routing after its render).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct StripGains {
    pub(crate) hand: HandGate,
    pub(crate) sends: [SendGate; SEND_SLOTS],
    /// The block's strip gate as the fader used it: its hand run and whether it was stopped, and each
    /// send's hand run. Written by every render before the routing that reads it.
    pub(crate) block: HandRun,
    pub(crate) send_block: [HandRun; SEND_SLOTS],
    pub(crate) stopped: bool,
    /// The block's pace (stopped, playing, or following), for the routing's lanes.
    pub(crate) pace: crate::pace::Pace,
    /// The block's switch ramp length `N_s` (decision 9).
    pub(crate) n: u32,
    /// The block's continuous-control ramp length `N_c` (decision 9), for the routing's hand ramps.
    pub(crate) nc: u32,
}

/// One send's hand gate and the destination it counts for: a send whose destination changes starts
/// fresh (decision 15: kept when the send slot and its target are unchanged).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct SendGate {
    pub(crate) hand: HandGate,
    pub(crate) route: u64,
}

impl SendGate {
    /// The block's run of this send's hand gate toward `open`, for a send to the route keyed `route`.
    pub(crate) fn begin(&mut self, route: u64, open: bool, n: u32) -> HandRun {
        if self.route != route {
            self.hand.clear();
            self.route = route;
        }
        self.hand.begin(open, n)
    }
}

impl StripGains {
    /// Starts the block's hand gates (decision 6): the strip's toward `open` and each send's toward
    /// its own target, each counting the `frames` samples the strip renders, in ramps of `n` samples.
    /// A send whose slot is empty forgets its counter.
    pub(crate) fn begin(&mut self, t: &Track, open: bool, n: u32, frames: usize, stopped: bool) -> HandRun {
        let hand = self.hand.begin(open, n);
        self.hand.rendered(hand, frames);
        (self.block, self.stopped, self.n) = (hand, stopped, n);
        for ((snd, state), run) in t.mixer.sends.iter().zip(self.sends.iter_mut()).zip(self.send_block.iter_mut()) {
            *run = match snd {
                Some(snd) => {
                    let r = state.begin(route_key(&snd.target), !snd.mute, n);
                    state.hand.rendered(r, frames);
                    r
                }
                None => {
                    *state = SendGate::default();
                    HandRun::default()
                }
            };
        }
        hand
    }

    /// The strip's hand gate at its target for the whole block ([`HandGate::land`]).
    pub(crate) fn land(&mut self) -> HandRun {
        self.block = self.hand.land(self.block);
        self.block
    }

    /// Test seam (#742's state record): the counters and each send's destination key. The block's
    /// runs are not state: every render writes them before its routing reads them.
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        self.hand.record(w);
        for s in &self.sends {
            s.hand.record(w);
            w.u64(s.route);
        }
    }
}

/// A stable, allocation-free key of a send's destination (FNV-1a over its kind and id or name); never 0.
pub(crate) fn route_key(r: &Route) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    match r {
        Route::Bus(b) => {
            eat(&[1]);
            eat(&b.0.to_le_bytes());
        }
        Route::Hardware(name) => {
            eat(&[2]);
            eat(name.as_bytes());
        }
        Route::Main => eat(&[3]),
        Route::None => eat(&[4]),
    }
    h.max(1)
}

/// The lane a strip's gate reads for `t` (the track at `track` in the plan's session): the Mute lanes
/// that reach it from its VCA and the groups around it, merged with its own when the plan holds that
/// (`compile::mute_lanes`), else its own. The fader and the pre-fader sends both read it here.
pub(crate) fn mute_lane<'a>(t: &'a Track, gains: &'a crate::compile::GainIndexes, track: usize) -> StepLane<'a> {
    match gains.track(track).and_then(|e| e.merged_mute) {
        Some(at) => gains.mutes.get(at),
        None => step_lane(t, crate::fader::mixer_lane(t, gains, track, crate::fader::MixerLane::Mute), &AutoParam::Mute),
    }
}

/// The ruling step lane of `param` on `t` (Mute or SendMute): the track reads automation, the lane has
/// points and the control is not held in Touch (decision 2); else none.
pub(crate) fn step_lane<'a>(t: &'a Track, lane: Option<(&'a AutomationLane, Option<&'a [u32]>)>, param: &AutoParam) -> StepLane<'a> {
    match lane {
        Some((l, index)) if t.mixer.automation_mode.reads() && !l.points.is_empty() && !crate::touch::held(t, |p| p == param) => {
            StepLane { points: &l.points, index }
        }
        _ => StepLane::default(),
    }
}
