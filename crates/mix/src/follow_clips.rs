//! Audio clips while transit follows an external clock (ADR 0043 item 4.3; clock follow slice 2).
//!
//! While following, a block covers the session samples of its musical span (`follow_span`), not its
//! frames, so material read at the render position would be stretched. Audio clips are therefore
//! placed by their musical address and played at unit speed (decided by the maintainer,
//! 2026-12-10: "every clip starts on its bar"; no varispeed, no stretch, ADR 0043:2411):
//!
//! - a clip starts at the first output frame whose musical position reaches its start (the block's
//!   frames map its ticks linearly, as its click onsets and MIDI events are placed);
//! - it then reads one content sample per output frame, from a point fixed in output frames, so
//!   neither the followed rate nor its correction moves it;
//! - it ends when its content ends, when the next clip of its playlist starts, or at a Start, Stop,
//!   Continue or Locate (the mix's seek branch clears every sounding clip);
//! - a block that enters the arrangement (the first while following plays, or one after a jump)
//!   enters each clip under its first frame at the time it would have played since its start at the
//!   block's followed tempo: (position - start) in ticks over the block's ticks per frame.
//!
//! Real-time: no allocation, no lock; the work per block is one pass over the track's clips and
//! [`SOUNDING`] slots. Clips beyond the free slots are not started (none in an ordinary playlist:
//! one clip sounds at a time, two only inside the block where one cuts the other).

use super::*;
use crate::clips::ClipRead;
use crate::continuation::ClipFinder;
use transit_model::ClipId;

/// The clips one strip can sound at once while following.
pub(crate) const SOUNDING: usize = 8;

/// One clip sounding while following.
#[derive(Clone, Copy, Debug)]
struct Sounding {
    id: ClipId,
    /// Its index in the playlist where it was last found (a hint for the next find).
    index: usize,
    /// The output frame (the mix's frame count) its clip time 0 plays at.
    start: i64,
    /// The output frame the next clip of its playlist starts at (it stops there).
    until: i64,
}

/// A strip's clips sounding while following (moved with the strip across plans).
#[derive(Debug, Default)]
pub(crate) struct FollowClips {
    sounding: [Option<Sounding>; SOUNDING],
    /// The render position the next block continues from (none: the next block enters).
    next: Option<Samples>,
}

impl FollowClips {
    /// A jump, a stop, or following ends: nothing sounds; the next block enters.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The block's musical frame of session sample `x`: the frames after the block's first at which its
/// musical position reaches `x` (fractional; negative before the block).
fn frame_of(s: &Session, x: Samples, ticks0: f64, ticks_per_frame: f64) -> f64 {
    (s.tempo.samples_to_ticks_f(x, s.sample_rate) - ticks0) / ticks_per_frame
}

/// The audio clips of `t` for one block while following: the block starts at render position `pos`
/// and covers `span` session samples in `frames` output frames, the first of which is the mix's
/// output frame `frame`; `clip_frames` of them carry the clips (the monitoring gate's share). A clip
/// with a gain envelope reads it through `gains`' group index, at its own clip time (unit speed).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render(
    s: &Session,
    t: &Track,
    strip: &mut Strip,
    pos: Samples,
    span: i64,
    frames: usize,
    clip_frames: usize,
    frame: u64,
    gains: &crate::compile::GainIndexes,
) {
    let f0 = i64::try_from(frame).unwrap_or(i64::MAX);
    let entering = strip.follow.next != Some(pos);
    strip.follow.next = Some(pos.saturating_add(span));
    let ticks0 = s.tempo.samples_to_ticks_f(pos, s.sample_rate);
    let ticks_per_frame = (s.tempo.samples_to_ticks_f(pos.saturating_add(span), s.sample_rate) - ticks0) / frames.max(1) as f64;
    if ticks_per_frame > 0.0 {
        start_clips(s, t, &mut strip.follow, pos, span, entering, f0, ticks0, ticks_per_frame);
    }
    if on_audio_thread() {
        crate::clips::cue_disk_clips(s, t, Range { start: pos, end: pos.saturating_add(span) }, &strip.cont);
    }
    for i in 0..SOUNDING {
        let Some(e) = strip.follow.sounding.get(i).copied().flatten() else { continue };
        let found = ClipFinder::default().find(t.clips(), e.index, e.id);
        let Some((index, clip)) = found.filter(|(_, c)| !c.muted) else {
            if let Some(slot) = strip.follow.sounding.get_mut(i) {
                *slot = None;
            }
            continue;
        };
        let Some(mut read) = ClipRead::of(clip) else { continue };
        read.start = e.start;
        let end = e.start.saturating_add(read.map.length).min(e.until);
        if f0 >= end {
            if let Some(slot) = strip.follow.sounding.get_mut(i) {
                *slot = None;
            }
            continue;
        }
        if let Some(Some(slot)) = strip.follow.sounding.get_mut(i) {
            slot.index = index;
        }
        let n = usize::try_from(end.saturating_sub(f0)).unwrap_or(clip_frames).min(clip_frames);
        crate::clips::render_read_fx(s, strip, &read, f0, n, crate::clips::envelope_index(gains, t, clip));
    }
}

/// Starts the clips whose start the block reaches, and on an entering block the clips under its
/// first frame. A clip that starts ends the clips sounding before it at its first frame.
#[allow(clippy::too_many_arguments)]
fn start_clips(
    s: &Session,
    t: &Track,
    follow: &mut FollowClips,
    pos: Samples,
    span: i64,
    entering: bool,
    f0: i64,
    ticks0: f64,
    ticks_per_frame: f64,
) {
    let end = pos.saturating_add(span);
    for (index, clip) in t.clips().iter().enumerate() {
        if clip.muted || !clip.is_audio() || follow.sounding.iter().flatten().any(|e| e.id == clip.id) {
            continue;
        }
        let start = if (pos..end).contains(&clip.start) {
            // The first frame whose musical position reaches the clip's start.
            f0.saturating_add(frame_of(s, clip.start, ticks0, ticks_per_frame).ceil().max(0.0) as i64)
        } else if entering && clip.start < pos && pos < clip.end() {
            // Entered in its middle: the content it would have played since its start at this
            // block's followed tempo, clamped to the clip.
            let elapsed = (-frame_of(s, clip.start, ticks0, ticks_per_frame)).round() as i64;
            if elapsed >= clip.length {
                continue;
            }
            f0.saturating_sub(elapsed)
        } else {
            continue;
        };
        let at = start.max(f0);
        for e in follow.sounding.iter_mut().flatten() {
            e.until = e.until.min(at);
        }
        if let Some(slot) = follow.sounding.iter_mut().find(|e| e.is_none()) {
            *slot = Some(Sounding { id: clip.id, index, start, until: i64::MAX });
        }
    }
}
