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

use super::*;
use crate::fader::pan::{PanTerm, Row};
use crate::fader::send::LevelRun;
use crate::gate::GateRun;
use crate::matrix::{CHUNK, Chunk, Matrix, apply_matrix_moving, pan_row};

/// A summing stage's gain over one block. A stack value for one stage (boxing would allocate on the
/// audio thread), so the size of its larger variant is accepted.
#[allow(clippy::large_enum_variant)]
pub(crate) enum StageGain<'a> {
    /// Exactly 1 at every sample (the output matrix).
    One,
    /// A send's level, its own gate and the strip factor (decision 11).
    Send { level: LevelRun<'a>, gate: GateRun<'a>, strip: GateRun<'a> },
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
            StageGain::Send { level, gate, strip } => Some(((level.constant()? * gate.constant()?) * strip.constant()?) as f32),
        }
    }

    /// The gains at the next `out.len()` samples (at most [`CHUNK`]), each rounded once.
    fn fill(&mut self, out: &mut [f32]) {
        match self {
            StageGain::One => out.fill(1.0),
            StageGain::Send { level, gate, strip } => {
                let mut h = [0.0f64; CHUNK];
                let h = h.get_mut(..out.len()).unwrap_or_default();
                level.fill(h);
                gate.mul(h);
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

/// Sums `stage.src` into `stage.dst` over the block of `frames` from `pos` (`stopped`: every sample
/// at `pos`) with `gain` and the stage's matrix, by decision 5's summing rule. `chunk` is scratch.
pub(crate) fn sum_into(stage: Stage<'_, '_>, mut gain: StageGain<'_>, pos: Samples, frames: usize, stopped: bool, chunk: &mut Chunk) {
    let Stage { src, src_fmt, dst, dst_fmt, law, surround, pans, rows } = stage;
    let (ns, nd) = (src.len().min(MAX_CHANNELS), dst.len().min(MAX_CHANNELS));
    let stereo = [pans[0].base(), pans[1].base()];
    let mut m: Matrix = build_matrix(src_fmt, ns, dst_fmt, nd, &PanSpec { stereo, surround }, law);
    let [p0, p1] = pans;
    let rows = rows.min(ns).min(2);
    // A row no lane drives is the law of its static value: `m`'s row already.
    let mut r0 = (rows > 0 && p0.driven()).then(|| p0.run(row_law(src_fmt, ns, dst_fmt, nd, stereo, 0, surround, law), pos, frames, stopped));
    let mut r1 = (rows > 1 && p1.driven()).then(|| p1.run(row_law(src_fmt, ns, dst_fmt, nd, stereo, 1, surround, law), pos, frames, stopped));
    let mut moving = 0;
    for (r, run) in [r0.as_ref().map(|x| x.constant().copied()), r1.as_ref().map(|x| x.constant().copied())].into_iter().enumerate() {
        match (run, m.get_mut(r)) {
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
        return;
    }
    chunk.moving = moving;
    let mut start = 0;
    while start < frames {
        let n = CHUNK.min(frames - start);
        let Chunk { gains, rows, .. } = &mut *chunk;
        gain.fill(gains.get_mut(..n).unwrap_or_default());
        let [a, b] = rows;
        for (r, (run, x)) in [(r0.as_mut(), a), (r1.as_mut(), b)].into_iter().enumerate().take(moving) {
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
