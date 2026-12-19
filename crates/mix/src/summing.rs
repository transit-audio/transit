//! The summing stages of a strip's routing (ADR 0058, decisions 5, 10 and 11): a send's gain and the
//! pan matrix of a send or of the strip's output, per sample.
//!
//! - **The gain** of a send is `s_i(n) = H_i(n) · sendgate64_i(n) · g_strip(n)` in `f64`, left to
//!   right, rounded once: its level (stepped where the amendment allows, else per sample), its own
//!   gate (SendMute lane and the send's hand gate) and, for a pre-fader send, the strip's gate (a
//!   post-fader send reads the already gated signal, so its factor is 1). The output stage's gain is 1.
//! - **The matrix**: rows a pan lane may drive (the first one or two of a mono or stereo source)
//!   follow their knots per sample (`fader::pan`); every other row is constant.
//! - **The rule**: when the gain and every row are constant over the block, today's arithmetic over
//!   the whole block (skipped when the gain is exactly 0); otherwise the per-sample summing rule
//!   ([`apply_matrix_moving`]), which touches and skips the same destination samples.
//! - **Hand ramps** (decision 7, slice G4): the first two rows of a mono or stereo source's matrix
//!   glide to a target a new snapshot changed, each row on its own state ([`Hand`]); the rows' state
//!   advances in a block whose gain is exactly 0 too, so it never depends on the block partition.

use super::*;
use crate::fader::pan::{PanTerm, Row};
use crate::fader::send::LevelRun;
use crate::gate::GateRun;
use crate::hand::RowRamp;
use crate::matrix::{CHUNK, Chunk, Matrix, apply_matrix_moving, pan_row};

/// A summing stage's gain over one block. A stack value for one stage (boxing would allocate on the
/// audio thread), so the size of its larger variant is accepted.
#[allow(clippy::large_enum_variant)]
pub(crate) enum StageGain<'a> {
    /// Exactly 1 at every sample (the output matrix).
    One,
    /// A send's level, its own gate and the strip factor (decision 11), and where the send's own
    /// factor (level times gate, never the strip factor) is observed per sample while it moves
    /// (#614 design a.8; observation only).
    Send { level: LevelRun<'a>, gate: GateRun<'a>, strip: GateRun<'a>, witness: Option<&'a mut crate::write_observe::EdgeLog> },
}

impl StageGain<'_> {
    /// True when the gain is exactly 0 at every sample of the block.
    pub(crate) fn is_zero(&self) -> bool {
        self.constant() == Some(0.0)
    }

    /// `Some(gain)` when the gain is one value over the block, rounded once.
    fn constant(&self) -> Option<f32> {
        match self {
            StageGain::One => Some(1.0),
            StageGain::Send { level, gate, strip, .. } => Some(((level.constant()? * gate.constant()?) * strip.constant()?) as f32),
        }
    }

    /// A send's own factor when it is one value over the block (#614 design a.8): `Some(true)` when
    /// `(level × gate) as f32` is exactly 0 (Closed), `Some(false)` when it is not (Open), whatever
    /// the strip factor. `None` for the output stage or a factor that moves within the block.
    pub(crate) fn own_closed(&self) -> Option<bool> {
        match self {
            StageGain::One => None,
            StageGain::Send { level, gate, .. } => Some((level.constant()? * gate.constant()?) as f32 == 0.0),
        }
    }

    /// The gains at the next `out.len()` samples (at most [`CHUNK`]), each rounded once.
    fn fill(&mut self, out: &mut [f32]) {
        match self {
            StageGain::One => out.fill(1.0),
            StageGain::Send { level, gate, strip, witness } => {
                let mut h = [0.0f64; CHUNK];
                let h = h.get_mut(..out.len()).unwrap_or_default();
                level.fill(h);
                gate.mul(h);
                // The send's own factor, before the strip factor joins it (#614 design a.8).
                if let Some(log) = witness.as_deref_mut() {
                    for x in h.iter() {
                        log.run(1, *x as f32 == 0.0);
                    }
                }
                strip.mul(h);
                for (o, x) in out.iter_mut().zip(h.iter()) {
                    *o = *x as f32;
                }
            }
        }
    }
}

/// Where a summing stage reads and writes, and how it pans.
pub(crate) struct Stage<'s, 'a> {
    pub(crate) src: &'s [Vec<f32>],
    pub(crate) src_fmt: ChannelFormat,
    pub(crate) dst: &'s mut [Vec<f32>],
    pub(crate) dst_fmt: ChannelFormat,
    pub(crate) law: PanLaw,
    pub(crate) surround: Option<&'a SurroundPan>,
    /// The pan term of each of the first two rows (a fixed value where no lane drives the row).
    pub(crate) pans: [PanTerm<'a>; 2],
    /// How many leading rows a lane may drive (0 to 2).
    pub(crate) rows: usize,
}

/// The pan law of row `r` of the stage's matrix, as a function of the row's pan position.
fn row_law(
    src_fmt: ChannelFormat,
    ns: usize,
    dst_fmt: ChannelFormat,
    nd: usize,
    stereo: [f32; 2],
    r: usize,
    surround: Option<&SurroundPan>,
    law: PanLaw,
) -> impl Fn(f32) -> Row + '_ {
    move |v| pan_row(src_fmt, ns, dst_fmt, nd, stereo, r, v, surround, law)
}

/// A summing stage's hand state for the first two rows of its matrix (decision 7): the rows' state,
/// the snapshot rendered, the ramp length `N_c` and the key of what the state counts for (its
/// destination and shape: another starts fresh).
pub(crate) struct Hand<'r> {
    pub(crate) rows: &'r mut [RowRamp; 2],
    pub(crate) snapshot: u64,
    pub(crate) nc: u32,
    pub(crate) key: u64,
}

/// Sums `stage.src` into `stage.dst` over the block of `frames` from `pos` (`stopped`: every sample
/// at `pos`) with `gain` and the stage's matrix, by decision 5's summing rule, the first two rows
/// smoothed by their hand ramps (`hand`, decision 7). `chunk` is scratch.
pub(crate) fn sum_into(
    stage: Stage<'_, '_>,
    gain: &mut StageGain<'_>,
    pos: Samples,
    frames: usize,
    pace: impl Into<crate::pace::Pace>,
    chunk: &mut Chunk,
    hand: Hand<'_>,
) {
    let pace: crate::pace::Pace = pace.into();
    let stopped = pace.stopped();
    let Stage { src, src_fmt, dst, dst_fmt, law, surround, pans, rows } = stage;
    let (ns, nd) = (src.len().min(MAX_CHANNELS), dst.len().min(MAX_CHANNELS));
    let stereo = [pans[0].base(), pans[1].base()];
    let mut m: Matrix = build_matrix(src_fmt, ns, dst_fmt, nd, &PanSpec { stereo, surround }, law);
    let rows = rows.min(ns).min(2);
    // Rows a hand move can change: those of a mono or stereo source (its pans and its surround puck).
    let hand_rows = if ns <= 2 { ns } else { 0 };
    let key = hand.key ^ ((ns as u64) << 40 | (nd as u64) << 32);
    let Hand { rows: states, snapshot, nc, .. } = hand;
    let laws = [row_law(src_fmt, ns, dst_fmt, nd, stereo, 0, surround, law), row_law(src_fmt, ns, dst_fmt, nd, stereo, 1, surround, law)];
    let [l0, l1] = &laws;
    let mut runs = [None, None];
    for (r, ((state, run), law)) in states.iter_mut().zip(runs.iter_mut()).zip([l0, l1]).enumerate() {
        if r >= hand_rows {
            state.clear();
            continue;
        }
        // A row no lane drives is the law of its static value: `m`'s row already.
        let term = if r < rows { pans[r] } else { PanTerm::fixed(stereo[r]) };
        let row = m.get(r).copied().unwrap_or([0.0; MAX_CHANNELS]);
        let ramp = state.begin(snapshot, nc, key, |st| {
            let (p, was_stopped, touch, held) = st.at();
            let term = term.with_touch(touch);
            term.run(law, p, 1, was_stopped, held, Some(row), crate::hand::RowRampRun::NONE).target_at(0)
        });
        let held = state.held(term.returning(), || law(term.base()));
        *run = Some(term.run(law, pos, frames, pace, held, Some(row), ramp));
    }
    let mut moving = 0;
    for (r, run) in runs.iter().enumerate() {
        match (run.as_ref().map(|x| x.constant().copied()), m.get_mut(r)) {
            (Some(Some(c)), Some(dst)) => *dst = c,
            (Some(None), _) => moving = r + 1,
            _ => {}
        }
    }
    let fixed = gain.constant();
    if moving == 0
        && let Some(g) = fixed
    {
        // Constant over the block: a zero gain contributes nothing anywhere.
        if g != 0.0 {
            apply_matrix(src, frames, dst, &m, g);
        }
    } else if fixed == Some(0.0) {
        // Exactly 0 at every sample: nothing contributes; the rows' state still advances.
    } else {
        chunk.moving = moving;
        let mut start = 0;
        while start < frames {
            let n = CHUNK.min(frames - start);
            let Chunk { gains, rows, .. } = &mut *chunk;
            gain.fill(gains.get_mut(..n).unwrap_or_default());
            let [a, b] = rows;
            for (r, (run, x)) in runs.iter_mut().zip([a, b]).enumerate().take(moving) {
                match run {
                    Some(run) => run.fill(x, n, nd),
                    None => {
                        for (o, &c) in x.iter_mut().zip(m.get(r).unwrap_or(&[0.0; MAX_CHANNELS])).take(nd) {
                            o.iter_mut().take(n).for_each(|v| *v = c);
                        }
                    }
                }
            }
            apply_matrix_moving(src, start, n, dst, &m, chunk);
            start += n;
        }
    }
    let li = frames.saturating_sub(1);
    let last = pace.at(pos, li);
    for (r, (state, run)) in states.iter_mut().zip(runs.iter_mut()).enumerate() {
        if let Some(run) = run {
            let term = if r < rows { pans[r] } else { PanTerm::fixed(stereo[r]) };
            state.rendered(snapshot, frames, last, run.end(frames), stopped, term.touch_at(li));
        }
    }
}

/// Forgets a summing stage's hand state for a block in which it reaches no destination: when it
/// does again, its first block applies its targets at once.
pub(crate) fn forget(rows: &mut [RowRamp; 2]) {
    rows.iter_mut().for_each(RowRamp::clear);
}
