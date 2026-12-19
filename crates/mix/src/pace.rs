//! Where each frame of a block reads the arrangement's lanes (automation, mute, pan, sends): all at
//! the block's start while stopped, one session sample per frame while playing, or, while transit
//! follows an external clock (ADR 0043, clock follow slice 2), the block's musical span spread over
//! its frames, so a lane is read at its musical place: a fader move drawn at bar 3 happens when the
//! master reaches bar 3, at any followed tempo.

use transit_time::Samples;

/// How a block's frames advance through the session's samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Pace {
    /// Every frame at the block's start.
    Stopped,
    /// One session sample per frame.
    #[default]
    Unit,
    /// Following: the block's `frames` frames cover `span` session samples; frame `i` reads
    /// `pos + floor(i * span / frames)` (non-decreasing; the first frame at `pos`).
    Follow { span: i64, frames: usize },
}

impl From<bool> for Pace {
    /// `stopped`: [`Pace::Stopped`], else [`Pace::Unit`].
    fn from(stopped: bool) -> Self {
        if stopped { Pace::Stopped } else { Pace::Unit }
    }
}

impl Pace {
    /// The pace of a block of `frames` while stopped (`monitor_only`) or playing, following when
    /// `follow_span` is set and differs from the block's frames.
    pub(crate) fn of(monitor_only: bool, follow_span: Option<i64>, frames: usize) -> Self {
        match follow_span {
            _ if monitor_only => Pace::Stopped,
            Some(span) if frames > 0 && span != frames as i64 => Pace::Follow { span, frames },
            _ => Pace::Unit,
        }
    }

    /// The session sample frame `i` of a block at `pos` reads.
    #[inline]
    pub(crate) fn at(self, pos: Samples, i: usize) -> Samples {
        match self {
            Pace::Stopped => pos,
            Pace::Unit => pos.saturating_add(i as i64),
            Pace::Follow { span, frames } => {
                let d = i128::try_from(i).unwrap_or(i128::MAX) * i128::from(span) / i128::try_from(frames.max(1)).unwrap_or(1);
                pos.saturating_add(i64::try_from(d).unwrap_or(i64::MAX))
            }
        }
    }

    /// True while stopped.
    pub(crate) fn stopped(self) -> bool {
        self == Pace::Stopped
    }

    /// True when consecutive frames are consecutive session samples (the stepped evaluation of a
    /// curve, which multiplies once per sample, holds only then).
    pub(crate) fn unit(self) -> bool {
        self == Pace::Unit
    }

    /// The block's offset of session sample `at` (at or after the block's start): the first frame
    /// that reads it or a later sample; `None` past the block's last frame.
    pub(crate) fn offset_of(self, pos: Samples, at: Samples, frames: usize) -> Option<usize> {
        let d = at.checked_sub(pos).filter(|d| *d >= 0)?;
        let k = match self {
            Pace::Stopped => 0,
            Pace::Unit => usize::try_from(d).ok()?,
            // The least `i` with `floor(i * span / frames) >= d`: ceil(d * frames / span).
            Pace::Follow { span, frames: f } if span > 0 => {
                let k = (i128::from(d) * i128::try_from(f).ok()? + i128::from(span) - 1) / i128::from(span);
                usize::try_from(k).ok()?
            }
            Pace::Follow { .. } => return None,
        };
        (k < frames).then_some(k)
    }
}

/// The block a slot's automation breakpoints are sent over (`automation::apply_params`): its
/// frames (0: none, the block-start values only) and its pace, so a breakpoint goes at the frame
/// where the block reaches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timed {
    pub(crate) frames: usize,
    pub(crate) pace: Pace,
}

impl From<usize> for Timed {
    /// `frames` at one session sample a frame.
    fn from(frames: usize) -> Self {
        Timed { frames, pace: Pace::Unit }
    }
}
