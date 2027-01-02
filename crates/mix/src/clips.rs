use super::*;
use transit_model::ClipGain;
use transit_model::disk::{Memory, StreamMap};

/// Render and sum one clip, reusing the prepared FX buffer in bounded chunks.
fn mix_clip_fx(
    frames: usize,
    out: &mut [Vec<f32>],
    clipbuf: &mut [Vec<f32>],
    fx: &mut ClipFx,
    mut render: impl FnMut(usize, usize, &mut [Vec<f32>]),
) {
    let block = clipbuf.iter().map(Vec::len).min().unwrap_or(0);
    if block == 0 || clipbuf.len() != out.len() {
        return;
    }
    let mut done = 0;
    while done < frames {
        let n = (frames - done).min(block);
        for c in clipbuf.iter_mut() {
            c.iter_mut().take(n).for_each(|x| *x = 0.0);
        }
        render(done, n, clipbuf);
        fx.process(clipbuf, n);
        for (dst, src) in out.iter_mut().zip(clipbuf.iter()) {
            for (x, y) in dst.iter_mut().skip(done).take(n).zip(src) {
                *x += *y;
            }
        }
        done += n;
    }
}

/// The audio clips of `t` for the block of `frames` at `pos`, the position the strip reads its
/// material at (the render position plus a samples-timebase track's offset, ADR 0066 section 2): the
/// clips as stored, except the ones a continuation suppresses, then the continued clips (section 7).
/// `gains` is the plan's group index table (from the same plan as `s`): a clip's envelope crosses
/// groups of breakpoints sharing a time through its index (ADR 0058, decision 13; the index changes
/// cost, never a value).
pub(crate) fn render_audio_clips(s: &Session, t: &Track, strip: &mut Strip, pos: Samples, frames: usize, gains: &crate::compile::GainIndexes) {
    let block = Range { start: pos, end: pos.saturating_add(frames as i64) };
    if on_audio_thread() {
        cue_disk_clips(s, t, block, &strip.cont);
    }
    for clip in t.clips() {
        if clip.muted || !clip.is_audio() || !clip.range().overlaps(&block) || strip.cont.suppressed.is_on(clip.id) {
            continue;
        }
        if let Some(read) = ClipRead::of(clip) {
            render_read_fx(s, strip, &read, pos, frames, envelope_index(gains, t, clip));
        }
    }
    crate::continuation::Continuation::render_entries(s, t, strip, pos, frames, gains);
}

/// The plan's group index of `clip`'s envelope on `t`, when it has an envelope.
pub(crate) fn envelope_index<'a>(gains: &'a crate::compile::GainIndexes, t: &Track, clip: &Clip) -> Option<&'a [u32]> {
    if clip.gain_env.is_empty() { None } else { gains.envelope(t.id, clip.id) }
}

/// One clip block through the clip's effects, when it has any, into `strip`'s buffer. `index` is the
/// group index of the clip's envelope, when the plan has one.
pub(crate) fn render_read_fx(s: &Session, strip: &mut Strip, read: &ClipRead<'_>, pos: Samples, frames: usize, index: Option<&[u32]>) {
    let id = read.clip.id.0;
    let mut gain_only = ClipFx::new(s.sample_rate.as_f64() as f32, strip.buf.len(), false);
    let fx = clip_fx_params(s, id).map(|params| {
        // Modules are prepared by the compiler; absent modules never instantiate here.
        let fx = strip.clip_fx.get_mut(id).unwrap_or(&mut gain_only);
        fx.configure(params);
        fx
    });
    match fx {
        None => render_read(s, read, pos, frames, &mut strip.buf, index),
        Some(fx) => mix_clip_fx(frames, &mut strip.buf, &mut strip.clipbuf, fx, |done, n, buf| {
            render_read(s, read, pos.saturating_add(done as i64), n, buf, index);
        }),
    }
}

/// Audio thread: ask the streamer for what the playhead reaches next (ADR 0035), lock-free: each
/// disk-backed clip starting within half a ring after this block, and when the block ends within
/// half a ring before the cycle's end, each clip under the cycle's start. A clip that is
/// playing asks for itself when its ring runs short ([`render_clip`]). `block` is where the strip
/// reads its material; the cycle is the render position's, which a wrap returns to the stored
/// places (`cont`'s offset and suppression go there). A suppressed clip is not cued ahead.
pub(crate) fn cue_disk_clips(s: &Session, t: &Track, block: Range, cont: &crate::continuation::Continuation) {
    if !s.pool.has_disk() {
        return;
    }
    let cycle = s.edit.cycle_range();
    let song_end = block.end.saturating_sub(cont.offset);
    let looping = s.edit.loop_playback && !cycle.is_empty() && song_end <= cycle.end;
    // No ring is longer than two seconds at the session rate, or its floor: half of that bounds the
    // lead, so only clips that close look their source up.
    let horizon = i64::from(s.sample_rate.hz()).max(1 << 13);
    let near_cycle = looping && cycle.end - song_end <= horizon;
    for clip in t.clips() {
        let ahead = clip.start >= block.end && clip.start < block.end.saturating_add(horizon) && !cont.suppressed.is_on(clip.id);
        if clip.muted || !(ahead || near_cycle && clip.range().overlaps(&Range::new(cycle.start, cycle.start.saturating_add(horizon)))) {
            continue;
        }
        let Some(d) = clip.source().and_then(|id| s.pool.get(id)).and_then(|a| a.disk.as_deref()) else { continue };
        let Some(map) = StreamMap::of(clip) else { continue };
        let lead = (d.window() / 2) as i64;
        if ahead && clip.start < block.end.saturating_add(lead) {
            d.cue(&map, 0);
        }
        if looping && cycle.end - song_end <= lead && clip.range().overlaps(&Range::new(cycle.start, cycle.start.saturating_add(lead))) {
            d.cue(&map, cycle.start.saturating_sub(clip.start).max(0));
        }
    }
}

/// Clip-effect parameters of a clip, or None when it has none or they are bypassed.
pub(crate) fn clip_fx_params(s: &Session, clip: u64) -> Option<impl Iterator<Item = (&str, f32)> + Clone> {
    if s.edit.values.is_empty() || Key::new(format_args!("clip_fx.bypass.{clip}")).is_none_or(|k| s.edit.flag(k.as_str())) {
        return None;
    }
    let pre = Key::new(format_args!("clip_fx.{clip}."))?;
    let mut params = s
        .edit
        .values
        .range::<str, _>((Bound::Included(pre.as_str()), Bound::Unbounded))
        .take_while(move |(k, _)| k.starts_with(pre.as_str()))
        .map(move |(k, v)| (k.get(pre.len..).unwrap_or(""), *v as f32))
        .peekable();
    params.peek()?;
    Some(params)
}

/// Channel-width law (shared by plan and consolidate rendering): when the
/// source is wider, destination j averages source channels j, j + destination_width, ... .
/// Mono therefore gets the mean of ALL channels, (L + R) / 2 for stereo. This is an ordinal,
/// layout-agnostic fold, not a speaker-aware surround matrix: six channels into stereo become
/// (0 + 2 + 4) / 3 and (1 + 3 + 5) / 3, including LFE if present. Nothing is discarded.
/// Equal widths map directly; narrower sources retain cyclic duplication (mono to both sides).
///
/// The clip's gain is evaluated per sample, anchored to the clip ([`Clip::gain_eval`], ADR 0058
/// decision 13), so what a sample receives does not depend on how the timeline is cut into blocks.
pub fn render_clip(s: &Session, clip: &Clip, pos: Samples, frames: usize, buf: &mut [Vec<f32>]) {
    if let Some(read) = ClipRead::of(clip) {
        render_read(s, &read, pos, frames, buf, None);
    }
}

/// How a block reads a clip: where its clip time 0 lies on the timeline, how clip time maps to its
/// source and how long it runs (the stream map), its fades, and the clip whose source, static gain
/// and gain envelope are read. [`ClipRead::of`] is the clip as stored; a continued clip (ADR 0066
/// section 7) keeps the map and fades of the plan its entry was made under.
#[derive(Clone, Copy)]
pub(crate) struct ClipRead<'a> {
    pub(crate) clip: &'a Clip,
    pub(crate) start: Samples,
    pub(crate) map: StreamMap,
    pub(crate) fade_in: transit_model::Fade,
    pub(crate) fade_out: transit_model::Fade,
    /// How much later the read's clip time is than `clip`'s at the same source position (where
    /// `clip`'s gain envelope is read); `None`: `clip`'s own gain path.
    pub(crate) env_shift: Option<Samples>,
}

impl<'a> ClipRead<'a> {
    /// `clip` as stored; `None` for a clip with no audio mapping.
    pub(crate) fn of(clip: &'a Clip) -> Option<Self> {
        let map = StreamMap::of(clip)?;
        Some(Self { clip, start: clip.start, map, fade_in: clip.fade_in, fade_out: clip.fade_out, env_shift: None })
    }

    pub(crate) fn range(&self) -> Range {
        Range { start: self.start, end: self.start.saturating_add(self.map.length) }
    }

    /// Where in the content `rel` samples of clip time play ([`Clip::content_pos`] over the map's loop).
    #[inline]
    fn content_pos(&self, rel: Samples) -> Samples {
        match self.map.looping {
            Some(l) if l.is_valid() && rel >= l.end => l.start.saturating_add((rel - l.start).rem_euclid(l.cycle())),
            _ => rel,
        }
    }

    /// The read's gain path, evaluated per sample under the closed fade law (ADR 0058 decision 13):
    /// [`Clip::gain_eval`] for a stored clip; for a continued one, `clip`'s static gain and envelope
    /// at the same source position, with the read's own fades over its own length, in the same
    /// order of operations ([`ClipGain::shifted`]).
    fn gain<'b>(&self, index: Option<&'b [u32]>) -> ClipGain<'b>
    where
        'a: 'b,
    {
        match self.env_shift {
            None => ClipGain::new(self.clip, self.clip.fade_in, self.clip.fade_out, index),
            Some(shift) => ClipGain::shifted(self.clip, self.map.length, shift, self.fade_in, self.fade_out, index),
        }
    }
}

/// [`render_clip`] through a [`ClipRead`], with the group index of the clip's envelope when the plan
/// has one.
pub(crate) fn render_read(s: &Session, read: &ClipRead<'_>, pos: Samples, frames: usize, buf: &mut [Vec<f32>], index: Option<&[u32]>) {
    let ClipContent::Audio { source, .. } = read.clip.content else { return };
    let map = read.map;
    let block = Range { start: pos, end: pos.saturating_add(frames as i64) };
    let Some(isect) = read.range().intersect(&block) else { return };
    let Some(audio) = s.pool.get(source) else { return };
    let i0 = usize::try_from(isect.start - pos).unwrap_or(0);
    let i1 = usize::try_from(isect.end - pos).unwrap_or(0).min(frames);
    // Every read of the clip's source goes through `ClipReader::read` (a stretched clip through the
    // band-limited reader, ADR 0056 decision 8; #604), except the ring, which holds its output.
    let path = match audio.disk.as_deref() {
        None => Path::Memory,
        // The audio thread (and a render worker for it) only drains the clip's ring (ADR 0035).
        Some(_) if on_audio_thread() => Path::Ring,
        // Offline (bounce, export, consolidate): the same file, read here.
        Some(_) => Path::Offline,
    };
    let lp = clip_loop(path, map.stretch == 1.0);
    let gain = read.gain(index);
    let clip = Span { read, gain: &gain, pos, i0, i1 };
    match (audio.disk.as_deref(), path) {
        (None, _) => match lp {
            Loop::Direct => mix_clip_direct(&clip, buf, &audio.buffer.channels, map.offset),
            Loop::Channels => {
                let (mut src, reader) = (Memory(&audio.buffer.channels), map.reader());
                mix_clip_channels(&clip, buf, audio.buffer.channels.len(), |c, k| read_one(&reader, &mut src, c, k));
            }
            Loop::Frames => {
                let (mut src, reader) = (Memory(&audio.buffer.channels), map.reader());
                mix_clip(&clip, buf, audio.buffer.channels.len(), |k, first, out| reader.read(k, &mut src, first, out));
            }
        },
        (Some(d), Path::Ring) => {
            let k0 = isect.start.saturating_sub(read.start);
            match d.stream(&map, k0, i1.saturating_sub(i0)) {
                Some(ring) if lp == Loop::Frames => mix_clip(&clip, buf, d.channels(), |k, first, out| {
                    for (c, o) in out.iter_mut().enumerate() {
                        *o = ring.get(first + c, k);
                    }
                }),
                Some(ring) => mix_clip_channels(&clip, buf, d.channels(), |c, k| ring.get(c, k)),
                None => d.underrun(&map, k0),
            }
        }
        (Some(d), _) => {
            let reader = map.reader();
            d.with_sync_source(|src| {
                if lp == Loop::Frames {
                    mix_clip(&clip, buf, d.channels(), |k, first, out| reader.read(k, src, first, out));
                } else {
                    mix_clip_channels(&clip, buf, d.channels(), |c, k| read_one(&reader, src, c, k));
                }
            });
        }
    }
}

/// Where a clip block's samples come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Path {
    /// The source decoded into memory.
    Memory,
    /// A disk-backed source's ring, on the audio thread (it holds the mapped samples).
    Ring,
    /// A disk-backed source's file, read offline.
    Offline,
}

/// Which loop renders a clip block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loop {
    /// [`mix_clip_direct`]: source slices, one destination channel at a time.
    Direct,
    /// [`mix_clip_channels`]: one sample per fetch, one destination channel at a time.
    Channels,
    /// [`mix_clip`]: one frame of every channel per fetch (the reader's coefficients shared).
    Frames,
}

/// The loop a clip block takes (#604, round 3): a stretch of exactly 1 keeps the pre-#604 cost, a
/// direct slice read in memory and a sample per fetch from the ring or the file; the ring holds
/// mapped samples, so a stretched clip's ring is read a sample at a time too; a stretched read from
/// memory or the file goes frame by frame through the reader. Every loop gives the same samples;
/// this decides only the cost, and `clip_loop_routing_keeps_the_common_case_on_the_cheap_loops` pins it.
pub(crate) fn clip_loop(path: Path, unstretched: bool) -> Loop {
    match (path, unstretched) {
        (Path::Memory, true) => Loop::Direct,
        (Path::Ring, _) | (Path::Offline, true) => Loop::Channels,
        (Path::Memory | Path::Offline, false) => Loop::Frames,
    }
}

/// One source channel `c` at clip time `k` through the reader.
#[inline]
fn read_one<S: transit_model::disk::ClipSource + ?Sized>(reader: &transit_model::disk::ClipReader, src: &mut S, c: usize, k: Samples) -> f32 {
    let mut one = [0.0f32];
    reader.read(k, src, c, &mut one);
    one[0]
}

/// One clip block's frames `i0..i1` of a block at `pos`, with the clip's prepared gain path.
struct Span<'a> {
    read: &'a ClipRead<'a>,
    gain: &'a ClipGain<'a>,
    pos: Samples,
    i0: usize,
    i1: usize,
}

#[cfg(test)]
std::thread_local! {
    /// Test seam: the most steps a clip envelope's cursor took for one sample on this thread (ADR
    /// 0058, decision 2's bounded traversal: at most one group crossing per sample).
    pub(crate) static MOST_CLIP_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The clip gain is computed per sample into a stack buffer this many samples at a time, once for all
/// of the clip's channels (ADR 0058, decision 13); the length changes cost, never a value.
const GAIN_CHUNK: usize = 64;

impl Span<'_> {
    /// For each run of up to [`GAIN_CHUNK`] frames in `i0..i1`: the run's first frame, its first clip
    /// time and the clip gain of each of its samples (`gains[j]` is the gain of frame `i + j`, at clip
    /// time `rel0 + j`).
    #[inline(always)]
    fn chunks(&self, mut each: impl FnMut(usize, Samples, &[f32])) {
        let mut gains = [0.0f32; GAIN_CHUNK];
        let mut i = self.i0;
        while i < self.i1 {
            let n = (self.i1 - i).min(GAIN_CHUNK);
            let rel0 = self.pos.saturating_add(i as i64).saturating_sub(self.read.start);
            let g = &mut gains[..n];
            let _steps = self.gain.fill(rel0, g);
            #[cfg(test)]
            MOST_CLIP_STEPS.with(|m| m.set(m.get().max(_steps)));
            each(i, rel0, g);
            i += n;
        }
    }
}

/// Clip time `rel0 + j`.
#[inline(always)]
fn at_rel(rel0: Samples, j: usize) -> Samples {
    rel0.saturating_add(j as i64)
}

/// [`mix_clip_channels`] for an in-memory clip with a stretch of exactly 1: source channel `c` at clip
/// time `k` is frame `offset + content_pos(k)` of `src[c]` (0 before the first frame and past the
/// last), the same samples [`transit_model::disk::ClipReader::read`] gives at q = 1 (pinned against the
/// pre-#604 loop by `clip_direct_tests`). Each channel's slice is taken once per block.
fn mix_clip_direct(span: &Span<'_>, buf: &mut [Vec<f32>], src: &[Vec<f32>], offset: Samples) {
    #[inline(always)]
    fn at(s: &[f32], offset: Samples, rel: Samples) -> f32 {
        usize::try_from(offset.saturating_add(rel)).ok().and_then(|i| s.get(i)).copied().unwrap_or(0.0)
    }
    let nsrc = src.len();
    let ndst = buf.len();
    if nsrc == 0 || ndst == 0 {
        return;
    }
    let clip = span.read;
    span.chunks(|i, rel0, gains| {
        for (ch, dst) in buf.iter_mut().enumerate() {
            let Some(dst) = dst.get_mut(i..i + gains.len()) else { continue };
            if nsrc <= ndst {
                let s = src[ch % nsrc].as_slice();
                for (j, (d, &gain)) in dst.iter_mut().zip(gains).enumerate() {
                    // The summing rule (ADR 0058, decision 5): a zero gain adds nothing.
                    if gain != 0.0 {
                        *d += at(s, offset, clip.content_pos(at_rel(rel0, j))) * gain;
                    }
                }
            } else {
                let contributors = (nsrc - 1 - ch) / ndst + 1;
                for (j, (d, &gain)) in dst.iter_mut().zip(gains).enumerate() {
                    if gain != 0.0 {
                        let rel = clip.content_pos(at_rel(rel0, j));
                        let v = (ch..nsrc).step_by(ndst).map(|c| at(&src[c], offset, rel)).sum::<f32>() / contributors as f32;
                        *d += v * gain;
                    }
                }
            }
        }
    });
}

/// Sum frames `i0..i1` of a block at `pos` of `clip` into `buf`, with its gain, reading source channel
/// `c` at clip time `k` through `fetch(c, k)` (`nsrc` channels), one destination channel at a time:
/// the loop from before #604, for reads that are one sample each (the ring, a direct offline read).
fn mix_clip_channels(span: &Span<'_>, buf: &mut [Vec<f32>], nsrc: usize, mut fetch: impl FnMut(usize, Samples) -> f32) {
    if nsrc == 0 {
        return;
    }
    let ndst = buf.len();
    span.chunks(|i, rel0, gains| {
        for (ch, dst) in buf.iter_mut().enumerate() {
            let Some(dst) = dst.get_mut(i..i + gains.len()) else { continue };
            let contributors = if nsrc > ndst { (nsrc - 1 - ch) / ndst + 1 } else { 1 };
            for (j, (d, &gain)) in dst.iter_mut().zip(gains).enumerate() {
                // The summing rule (ADR 0058, decision 5): a zero gain adds nothing.
                if gain == 0.0 {
                    continue;
                }
                let rel = at_rel(rel0, j);
                let v = if nsrc > ndst {
                    (ch..nsrc).step_by(ndst).map(|c| fetch(c, rel)).sum::<f32>() / contributors as f32
                } else {
                    fetch(ch % nsrc, rel)
                };
                *d += v * gain;
            }
        }
    });
}

/// Source channels one read of a clip fetches together (the reader then computes each tap's
/// coefficient once for all of them); a wider source reads each channel on its own, which gives the
/// same samples.
const FRAME: usize = 32;

/// Sum frames `i0..i1` of a block at `pos` of `clip` into `buf`, with its gain, reading source
/// channels `first..first + out.len()` at clip time `k` into `out` through `fetch(k, first, out)`
/// (`nsrc` channels).
fn mix_clip(span: &Span<'_>, buf: &mut [Vec<f32>], nsrc: usize, mut fetch: impl FnMut(Samples, usize, &mut [f32])) {
    if nsrc == 0 {
        return;
    }
    let ndst = buf.len();
    let mut frame = [0.0f32; FRAME];
    let whole = nsrc <= FRAME;
    span.chunks(|i, rel0, gains| {
        for (j, &gain) in gains.iter().enumerate() {
            // The summing rule (ADR 0058, decision 5): a zero gain adds nothing.
            if gain == 0.0 {
                continue;
            }
            // Clip time; a looped clip (ADR 0019) reads its content modulo the loop range.
            let rel = at_rel(rel0, j);
            let k = i + j;
            if whole {
                fetch(rel, 0, &mut frame[..nsrc]);
            }
            for (ch, dst) in buf.iter_mut().enumerate() {
                let mut get = |c: usize| {
                    if whole {
                        frame[c]
                    } else {
                        let mut one = [0.0f32];
                        fetch(rel, c, &mut one);
                        one[0]
                    }
                };
                let v = if nsrc > ndst {
                    let contributors = (nsrc - 1 - ch) / ndst + 1;
                    (ch..nsrc).step_by(ndst).map(&mut get).sum::<f32>() / contributors as f32
                } else {
                    get(ch % nsrc)
                };
                if let Some(d) = dst.get_mut(k) {
                    *d += v * gain;
                }
            }
        }
    });
}

/// Render only one track's clips (no mixer processing) — Consolidate.
pub fn render_clips(s: &Session, track: TrackId, range: Range) -> Vec<Vec<f32>> {
    let Some(t) = s.track(track) else { return Vec::new() };
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / t.channels().max(1));
    let mut out = vec![vec![0.0f32; len]; t.channels().max(1)];
    let mut clipbuf = vec![vec![0.0; len.min(4096)]; out.len()];
    for c in t.clips().iter().filter(|c| !c.muted && c.range().overlaps(&range)) {
        let mut fx = ClipFx::new(s.sample_rate.as_f64() as f32, out.len(), true);
        let fx = clip_fx_params(s, c.id.0).map(|params| {
            fx.configure(params);
            &mut fx
        });
        match fx {
            None => render_clip(s, c, range.start, len, &mut out),
            Some(fx) => {
                // The whole range first, then through the clip effect in its bounded chunks.
                let mut raw = vec![vec![0.0; len]; out.len()];
                render_clip(s, c, range.start, len, &mut raw);
                mix_clip_fx(len, &mut out, &mut clipbuf, fx, |done, n, buf| {
                    for (dst, src) in buf.iter_mut().zip(&raw) {
                        if let (Some(dst), Some(src)) = (dst.get_mut(..n), src.get(done..done + n)) {
                            dst.copy_from_slice(src);
                        }
                    }
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::session_with_dc;

    #[test]
    fn clip_effects_gain_and_trim_automation_apply() {
        let (mut s, t) = session_with_dc(0.5, 4800);
        let cid = s.track(t).unwrap().clips()[0].id.0;
        s.edit.values.insert(format!("clip_fx.{cid}.gain"), -6.0);
        let out = render_range(&s, Range::new(0, 4800), 512);
        let expect = 0.5 * std::f32::consts::FRAC_1_SQRT_2 * db_to_gain(-6.0);
        assert!((out[0][2000] - expect).abs() < 0.01, "{}", out[0][2000]);
        s.edit.set_flag(&format!("clip_fx.bypass.{cid}"), true);
        let out = render_range(&s, Range::new(0, 4800), 512);
        assert!((out[0][2000] - 0.5 * std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
        s.track_mut(t).unwrap().lane_mut(&AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }).set_point(0, -12.0);
        let out = render_range(&s, Range::new(0, 4800), 512);
        assert!(out[0][2000] < 0.2, "{}", out[0][2000]);
    }
}
