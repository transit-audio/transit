//! DAWproject import, slice 3 (issue #261): the arrangement's audio clips, with the audio files the
//! archive holds.
//!
//! An audio clip is a `Clip` whose content is an `Audio` file (or a `Warps` around one). Its `time`
//! and `duration` are in its lane's unit (beats through the imported tempo map, or seconds), and
//! `playStart` (`playStop`, `loopStart`, `loopEnd`) in its `contentTimeUnit`. The content's zero is
//! the file's start, heard `playStart` before the clip's `time`: in seconds that is plain time; in
//! beats it is a position on the tempo map, so the file offset is the real time between the two.
//! `playStop` ends the sound inside a longer window. Every audio clip with a valid window covers
//! what it overlaps, its window built before its content is looked at: one whose content plays
//! nothing, or whose content cannot be imported (counted, and the report says where it left silence
//! over another clip), covers as silence, and so does a linked audio clip (a `reference` to an
//! audio timeline elsewhere in the file), counted as a linked clip and not played. A `Warps` whose
//! mapping, extrapolation included, stays within one sample of one shift over the whole played
//! interval (points rising strictly in both times, no tempo change inside a clip timed in beats) is
//! that offset; any other warp is left out, so an imported clip departs from its warp by at most
//! one sample over the length it plays.
//!
//! Each file is read once, out of the archive only, and decoded as the ordinary audio import
//! decodes it (at the session's rate) into the session's pool as an unsaved source, the way audio
//! enters any untitled session: the first save writes it into the new session's `Audio Files`. The
//! clip plays the file's samples with no gain, fade or stretch. Channels play as an ordinary import
//! onto the track plays them (a stereo file on a mono track as the average of its sides, reported);
//! counts that differ beyond mono and stereo are never folded: the clip is counted.
//!
//! The archive is hostile input. Zip entry names are only looked up, never used as file paths
//! (sources are named after their track); a path that is external, absolute, has a drive, a
//! backslash or a `..` is never followed. The number of files, each file's size and the total are
//! capped by the bytes actually read, not the sizes the archive claims, so a zip bomb stops at the
//! cap; the decoded audio is held to a budget (samples, a conversion's copy and the waveform
//! overview) checked from each file's header before anything proportional to it is decoded, a
//! decode stops at the budget whatever the header claimed, and what each source keeps (capacity
//! included) is counted after: decoders grow their vectors with the audio (up to twice the
//! decoded samples while growing), and what they decoded is kept without spare room and checked
//! against the budget again, refused when over. Before the header check the import holds the
//! entry's bytes and, while probing: for native WAV and AIFF nothing more; for formats decoded by
//! symphonia, up to two decoder copies of the entry's bytes (an unsized probe keeps its first
//! reader while a counting decode opens another); for Opus, one Ogg page (at most 64 KiB), the
//! packet being reassembled and the first packet (the OpusHead, kept whole whatever its size),
//! each in a vector that may hold spare capacity (together at most twice the entry's size). A missing, damaged, oversized or
//! undecodable file skips its clips with a counted line. The passes over the clips are linear or
//! log-linear; registering a source scans the sources before it (quadratic in the files, which are
//! capped at 1,000), and the zip reader parses the archive's whole directory before any of these
//! caps applies.

use super::*;
use std::collections::BTreeSet;
use transit_time::to_samples;

/// The caps on audio files read from one archive (hostile input, [`CAPS`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct Caps {
    /// Distinct files read.
    pub files: usize,
    /// Bytes read from one file.
    pub file_bytes: u64,
    /// Bytes read from all files together.
    pub total_bytes: u64,
    /// Bytes of decoded audio held by all files together (32-bit samples at the session's rate),
    /// checked from each file's header before it is decoded, a rate conversion's copy included.
    pub decoded_bytes: u64,
}

#[cfg(test)]
thread_local! {
    /// Files this thread started to decode: a test shows a file over the budget never was.
    pub(super) static DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Bytes this thread read out of audio entries: a test shows what a refusal read.
    pub(super) static ENTRY_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// One file per track at the track cap (1,000). Each file up to 4 GiB, the ordinary import's own
/// limit for a float file (`MAX_IMPORT_SAMPLES` 32-bit samples): an hour of 32-bit stereo at
/// 48 kHz is 1.4 GB. 16 GiB in all, a long multitrack session of float stems; the audio is held in
/// memory as it is for any import, and the cap stops an archive that expands without bound. The
/// decoded audio itself is held to 8 GiB (the tree has no way to learn the machine's memory without
/// a new dependency): a small archive of 8-bit or compressed files can decode to many times its size.
pub(super) const CAPS: Caps = Caps { files: 1_000, file_bytes: 4 << 30, total_bytes: 16 << 30, decoded_bytes: 8 << 30 };

const OUTSIDE: &str = "audio files outside the project file";
const MISSING: &str = "audio files missing from the project file";
const DAMAGED: &str = "audio files damaged or cut short in the project file";
const UNDECODABLE: &str = "audio files transit cannot decode";
const TOO_LARGE: &str = "audio files over the size limit";
const PAST_TOTAL: &str = "audio files past the total size limit";
const PAST_COUNT: &str = "audio files past the limit";

/// What kinds of clips a track's arrangement lanes hold, before anything is read ([`held`]).
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Held {
    pub audio: bool,
    pub notes: bool,
}

/// An audio clip of the arrangement on an imported track, in a lane timed in `seconds` or beats.
pub(super) struct Ref<'a, 'i> {
    pub track: TrackId,
    pub clip: Node<'a, 'i>,
    pub seconds: bool,
}

/// The audio clips found in the arrangement, and the imported tracks that hold note clips.
#[derive(Default)]
pub(super) struct Refs<'a, 'i> {
    pub notes: BTreeSet<TrackId>,
    pub clips: Vec<Ref<'a, 'i>>,
    /// The ids of the document's audio timelines ([`audio_ids`]).
    pub audio_ids: BTreeSet<&'a str>,
}

/// Whether clip `k`'s content is audio.
/// Whether clip `k`'s content is audio: an `Audio` or `Warps` timeline of its own, or a
/// `reference` to one elsewhere in the file (`audio_ids`, [`audio_ids`]). A reference to anything
/// else (a note timeline) is not.
pub(super) fn is_audio(k: Node, audio_ids: &BTreeSet<&str>) -> bool {
    k.children().any(|c| c.has_tag_name("Audio") || c.has_tag_name("Warps")) || k.attribute("reference").is_some_and(|r| audio_ids.contains(r))
}

/// The `id` of every `Audio` and `Warps` timeline in the document, so a linked clip's kind is
/// known without supporting its playback. One pass.
pub(super) fn audio_ids<'a>(root: Node<'a, '_>) -> BTreeSet<&'a str> {
    root.descendants().filter(|n| n.has_tag_name("Audio") || n.has_tag_name("Warps")).filter_map(|n| n.attribute("id")).collect()
}

/// Per track `id`, whether its arrangement lanes hold audio clips and note clips the import reads
/// (a note clip timed in seconds is left out, so it does not count). One pass over the lanes.
pub(super) fn held<'a>(lanes: Option<Node<'a, '_>>, audio_ids: &BTreeSet<&str>) -> BTreeMap<&'a str, Held> {
    fn walk<'a>(l: Node<'a, '_>, track: Option<&'a str>, secs: bool, audio_ids: &BTreeSet<&str>, out: &mut BTreeMap<&'a str, Held>) {
        let (here, secs) = (l.attribute("track").or(track), unit_seconds(l, secs));
        for c in l.children().filter(Node::is_element) {
            match c.tag_name().name() {
                "Lanes" => walk(c, here, secs, audio_ids, out),
                "Clips" => {
                    let Some(t) = here else { continue };
                    let secs = unit_seconds(c, secs);
                    for k in kids(c, "Clip") {
                        let h = out.entry(t).or_default();
                        if is_audio(k, audio_ids) {
                            h.audio = true;
                        } else if !secs && k.attribute("contentTimeUnit") != Some("seconds") {
                            h.notes = true; // pitch: kept a flag, not a note list
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = BTreeMap::new();
    if let Some(l) = lanes {
        walk(l, None, false, audio_ids, &mut out);
    }
    out
}

/// The audio clips of `refs` onto their tracks, their files read from `z`. A track that also holds
/// note clips keeps the notes and its audio clips are counted (it is an instrument track, which
/// plays no audio clips).
pub(super) fn import<R: std::io::Read + std::io::Seek>(
    cx: &mut Cx,
    s: &mut Session,
    refs: Refs<'_, '_>,
    z: &mut zip::ZipArchive<R>,
    caps: Caps,
) -> Result<()> {
    let tempo = Conductor::of(s);
    let mut files = Files { caps, read: 0, bytes: 0, decoded: 0, got: BTreeMap::new() };
    let mut placed: BTreeMap<TrackId, Vec<Placed>> = BTreeMap::new();
    for r in &refs.clips {
        if refs.notes.contains(&r.track) {
            cx.skip("audio clips on tracks that also hold notes (the notes are kept)", 1);
            continue;
        }
        let Some(track) = s.track(r.track).filter(|t| t.kind == TrackKind::Audio) else {
            cx.skip("audio clips on tracks that cannot hold audio", 1);
            continue;
        };
        let (track_name, width) = (track.name.clone(), track.channels());
        let Some(c) = clip(cx, s, &tempo, r)? else { continue };
        // A clip with a valid window always covers what it overlaps. One whose content plays
        // nothing has no file read; one whose content cannot be imported (a refused loop or warp,
        // a file that is outside, missing, damaged, undecodable or over a limit, channels that do
        // not fit) is counted and covers as silence, never uncovering the clip under it.
        let source = if c.refused || c.from >= c.stop {
            None
        } else {
            c.file.and_then(|file| files.source(cx, s, z, file, &track_name)).filter(|&source| {
                // The channels play as an ordinary import onto such a track plays them: mono and
                // stereo either way (a mono file on both sides of a stereo track; a stereo file on
                // a mono track as the average of its sides, said in the report). Wider layouts
                // are never folded.
                let file = s.source(source).map_or(0, |x| usize::from(x.channels));
                if file != width && (file > 2 || width > 2) {
                    cx.skip("audio clips whose channels do not match their track (more than two on either side)", 1);
                    return false;
                }
                if file == 2 && width == 1 {
                    cx.change(
                        "stereo audio clips on mono tracks, which play the average of both sides (a one-sided or uncorrelated signal is quieter)",
                    );
                }
                true
            })
        };
        let failed = source.is_none() && (c.refused || c.from < c.stop);
        placed.entry(r.track).or_default().push(Placed {
            start: c.start,
            len: c.len,
            from: c.from,
            stop: c.stop,
            offset: c.offset,
            source,
            failed,
            name: c.name,
            muted: c.muted,
        });
    }
    for (tid, mut cs) in placed {
        cs.sort_by_key(|c| c.start);
        let mut end = i64::MIN;
        for c in &cs {
            if c.start < end {
                cx.skip("overlapping clips (the later one covers the earlier)", 1);
                if c.failed {
                    cx.change("audio clips that could not be imported leave silence where they covered other clips");
                }
            }
            end = end.max(c.start.saturating_add(c.len));
        }
        let parts = visible_parts(cs.iter().map(|c| (c.start, c.len)));
        let fallback = s.track(tid).map(|t| t.name.clone()).unwrap_or_default();
        for (i, a, b) in parts {
            let Some(c) = cs.get(i) else { continue };
            // The arrangement window resolved the overlaps; the clip sounds only where its content
            // does: from the file's start (`from`) until the content stops (`playStop`), silence
            // around that.
            let (a, b) = (a.max(c.from), b.min(c.stop));
            let Some(source) = c.source.filter(|_| b > a) else { continue };
            let id = s.new_clip_id();
            let name = if c.name.is_empty() { fallback.clone() } else { c.name.clone() };
            let mut clip = Clip::audio(id, name, source, c.offset.saturating_add(a - c.start), a, b - a);
            clip.muted = c.muted;
            if let Some(pl) = s.track_mut(tid).and_then(|t| t.playlist_mut()) {
                pl.clips.push(clip);
            }
        }
        if let Some(pl) = s.track_mut(tid).and_then(|t| t.playlist_mut()) {
            pl.sort();
        }
    }
    // A file decoded for clips that all turned out not to fit leaves no source behind (a save
    // would write it).
    let used: BTreeSet<SourceId> = s.tracks.iter().flat_map(|t| t.clips()).filter_map(Clip::source).collect();
    let unused: Vec<SourceId> = s.sources.iter().map(|x| x.id).filter(|id| !used.contains(id)).collect();
    for id in unused {
        s.sources.retain(|x| x.id != id);
        s.pool.remove(id);
    }
    Ok(())
}

/// An audio clip ready to place, in samples.
struct Placed {
    start: Samples,
    len: Samples,
    /// Where its content starts sounding: the file's start when that comes after `start`.
    from: Samples,
    /// Where its content stops sounding (`playStop`), at or before `start + len`.
    stop: Samples,
    /// The file position heard at `start` (negative: the file starts later).
    offset: Samples,
    /// None for a clip whose content plays nothing: it only covers.
    source: Option<SourceId>,
    /// Its content could not be imported (counted already): where it covers another clip, the
    /// report says silence was left there.
    failed: bool,
    name: String,
    muted: bool,
}

/// An audio clip read from the arrangement: where it plays, from where in which archive entry.
struct AudioIn<'a> {
    /// Its content cannot be played (linked, no file, a loop or a warp): it only covers.
    refused: bool,
    start: Samples,
    len: Samples,
    from: Samples,
    stop: Samples,
    offset: Samples,
    name: String,
    muted: bool,
    /// None when its content names no file in this clip (linked, or an `Audio` without one).
    file: Option<FileRef<'a>>,
}

/// The `File` an audio clip names.
#[derive(Clone, Copy)]
struct FileRef<'a> {
    path: &'a str,
    external: bool,
}

/// The session's tempo map with each segment's start in samples summed once, so every conversion
/// is a binary search. The arithmetic is `TempoMap::tick_to_samples`'s, step for step, so a time on
/// a whole tick lands on the sample a note clip at that time does.
struct Conductor {
    rate: f64,
    /// `(tick, samples before it, bpm)`, the first at tick 0.
    segs: Vec<(i64, f64, f64)>,
}

impl Conductor {
    fn of(s: &Session) -> Self {
        let rate = s.sample_rate.as_f64();
        let tempos = s.tempo.tempos();
        let mut bpm = tempos.first().map_or(120.0, |e| e.bpm);
        let mut segs = vec![(0, 0.0, bpm)];
        let (mut acc, mut seg_tick) = (0.0, 0i64);
        for e in tempos.iter().skip(1) {
            acc += (e.tick - seg_tick) as f64 * Self::per_tick(rate, bpm);
            (seg_tick, bpm) = (e.tick, e.bpm);
            segs.push((seg_tick, acc, bpm));
        }
        Self { rate, segs }
    }

    fn per_tick(rate: f64, bpm: f64) -> f64 {
        rate * 60.0 / (bpm * f64::from(PPQ))
    }

    /// Beats (quarter notes, fractional) to samples, unrounded.
    fn samples(&self, beats: f64) -> f64 {
        let tick = beats * f64::from(PPQ);
        // The last segment starting before `tick`; the first always applies.
        let i = self.segs.partition_point(|seg| (seg.0 as f64) < tick).saturating_sub(1);
        let (seg_tick, acc, bpm) = self.segs.get(i).copied().unwrap_or((0, 0.0, 120.0));
        acc + (tick - seg_tick as f64) * Self::per_tick(self.rate, bpm)
    }

    /// Samples (fractional) to beats.
    fn beats(&self, samples: f64) -> f64 {
        let i = self.segs.partition_point(|seg| seg.1 <= samples).saturating_sub(1);
        let (seg_tick, acc, bpm) = self.segs.get(i).copied().unwrap_or((0, 0.0, 120.0));
        (seg_tick as f64 + (samples - acc) / Self::per_tick(self.rate, bpm)) / f64::from(PPQ)
    }
}

/// Where a clip's content positions are heard: content position `c` (in the content's unit) plays
/// at arrangement sample `at(c)`. The clip's `time` (`start`, in samples and beats) hears
/// `playStart` (`play`).
struct Window<'t> {
    tempo: &'t Conductor,
    start: f64,
    start_beats: f64,
    play: f64,
    secs: bool,
}

impl Window<'_> {
    fn at(&self, c: f64) -> f64 {
        if self.secs { self.start + (c - self.play) * self.tempo.rate } else { self.tempo.samples(self.start_beats - self.play + c) }
    }

    /// The content position heard at arrangement sample `at` (the inverse of [`Window::at`]).
    fn content(&self, at: f64) -> f64 {
        if self.secs { self.play + (at - self.start) / self.tempo.rate } else { self.tempo.beats(at) - (self.start_beats - self.play) }
    }
}

/// One audio clip's placement: its window on its lane, its file offset and its file, or None
/// (counted) when it is left out.
fn clip<'a>(cx: &mut Cx, s: &Session, tempo: &Conductor, r: &Ref<'a, '_>) -> Result<Option<AudioIn<'a>>> {
    let k = r.clip;
    let secs = match k.attribute("contentTimeUnit") {
        Some("seconds") => true,
        Some("beats") => false,
        _ => r.seconds,
    };
    let Some(time) = beats(k, "time") else {
        cx.skip("clips without a valid time or length", 1);
        return Ok(None);
    };
    let (start, start_beats) = if r.seconds { (time * tempo.rate, tempo.beats(time * tempo.rate)) } else { (tempo.samples(time), time) };
    let w = Window { tempo, start, start_beats, play: beats(k, "playStart").unwrap_or(0.0), secs };
    // The arrangement window (`duration`) and the content window (`playStart` to `playStop`) are
    // separate: content that stops before the window ends leaves silence after it.
    let stop = beats(k, "playStop").map(|stop| w.at(stop));
    let end = match beats(k, "duration") {
        Some(d) if r.seconds => Some((time + d) * tempo.rate),
        Some(d) => Some(tempo.samples(time + d)),
        None => stop,
    };
    let Some(end) = end.filter(|e| *e > start) else {
        cx.skip("clips without a valid time or length", 1);
        return Ok(None);
    };
    // An empty content window (`playStop` at or before `playStart`) plays nothing but still covers.
    let stop = stop.map_or(end, |p| p.min(end)).max(start);
    // The window stands; now the content. A linked clip (its timeline elsewhere in the file) and an
    // `Audio` without a file are counted and cover as silence, as does a loop or a warp transit
    // does not play.
    let mut refused = false;
    let content = k.children().find(|c| c.has_tag_name("Audio") || c.has_tag_name("Warps"));
    let warps = content.filter(|c| c.has_tag_name("Warps"));
    let audio = if warps.is_some() { warps.and_then(|w| child(w, "Audio")) } else { content };
    let file = audio.and_then(|a| child(a, "File"));
    let file = match (k.attribute("reference"), file.and_then(|f| f.attribute("path").map(|p| (p, f)))) {
        (Some(_), _) => {
            cx.skip("linked clips", 1);
            None
        }
        (None, Some((path, f))) => Some(FileRef { path, external: boolean(f.attribute("external")) == Some(true) }),
        (None, None) => {
            cx.skip("audio clips", 1);
            None
        }
    };
    refused |= file.is_none();
    if let (false, Some(ls), Some(le)) = (refused, beats(k, "loopStart"), beats(k, "loopEnd"))
        && le > ls
        && to_samples(stop) > to_samples(w.at(le))
    {
        cx.skip("looped audio clips", 1);
        refused = true;
    }
    let shift = match warps.filter(|_| !refused) {
        None => 0.0,
        Some(wp) => warp_shift(&w, wp, stop).unwrap_or_else(|| {
            cx.skip("warped audio clips", 1);
            refused = true;
            0.0
        }),
    };
    // A negative fade-in is how the format writes a crossfade: counted with the fades.
    if !refused && (num(k, "fadeInTime").is_some_and(|f| f != 0.0) || num(k, "fadeOutTime").is_some_and(|f| f != 0.0)) {
        cx.skip("fades and crossfades on audio clips (the clips play without them)", 1);
    }
    let (mut start_s, end_s, stop_s) = (to_samples(start), to_samples(end), to_samples(stop));
    let mut offset = to_samples(start - w.at(0.0) + shift);
    let mut len = end_s - start_s;
    // What plays before the arrangement's start is cut, as a note clip's is; what would play
    // before the file's start is silence, so the clip starts where the file does.
    if start_s < 0 {
        (offset, len, start_s) = (offset.saturating_sub(start_s), len.saturating_add(start_s), 0);
        if len <= 0 {
            cx.skip("clips before the start of the arrangement", 1);
            return Ok(None);
        }
    }
    // Before the file's start the clip is silent, and its window still covers.
    let from = if offset < 0 { start_s.saturating_sub(offset) } else { start_s };
    let mut name = k.attribute("name").unwrap_or("").to_string();
    transit_model::truncate_chars(&mut name, transit_model::MAX_NAME_CHARS);
    if end_s > s.sample_rate.samples(86_400.0) {
        return Err(crate::cmd::bad(CMD, format!("DAWproject: clip {name:?} ends after 24 hours")));
    }
    Ok(Some(AudioIn { refused, start: start_s, len, from, stop: stop_s, offset, name, muted: boolean(k.attribute("enable")) == Some(false), file }))
}

/// The file offset (samples) a `Warps` adds when it provably only moves the file. The format maps
/// a content time to a file time by linear interpolation between the points, and past the outer
/// points along the outer segments; the warp is a move when that mapping, over the whole interval
/// the clip plays (`playStart` to the content's end at `stop`), stays within one sample of the
/// unwarped playback plus one shift. Both are linear between the points inside the interval (the
/// unwarped side only where the tempo is constant: a warp timed in beats with a tempo change inside
/// the clip is not proven), so the difference is checked at those points and the interval's ends.
/// None for anything else: a stretch, fewer than two points, points that do not rise strictly in
/// both times, or units that are not the clip's content unit over a file timed in seconds.
fn warp_shift(w: &Window, wp: Node, stop: f64) -> Option<f64> {
    if unit_seconds(wp, w.secs) != w.secs || wp.attribute("contentTimeUnit").is_some_and(|u| u != "seconds") {
        return None;
    }
    let mut points: Vec<(f64, f64)> = Vec::new();
    for p in kids(wp, "Warp") {
        let point = (beats(p, "time")?, beats(p, "contentTime")?);
        if points.last().is_some_and(|last| point.0 <= last.0 || point.1 <= last.1) {
            return None;
        }
        points.push(point);
    }
    let (first, second) = (*points.first()?, *points.get(1)?);
    let (before_last, last) = (*points.get(points.len().saturating_sub(2))?, *points.last()?);
    // The file time (seconds) the warp gives content time `t`.
    let file = |t: f64| {
        let i = points.partition_point(|p| p.0 <= t);
        let (a, b) = match i {
            0 => (first, second),
            i if i >= points.len() => (before_last, last),
            i => (points.get(i - 1).copied().unwrap_or(first), points.get(i).copied().unwrap_or(last)),
        };
        a.1 + (t - a.0) * (b.1 - a.1) / (b.0 - a.0)
    };
    // Timed in seconds, both sides are linear in real time; timed in beats, only between tempo changes.
    if !w.secs && tempo_inside(w.tempo, w.start, stop) {
        return None;
    }
    let zero = w.at(0.0);
    let (lo, hi) = (w.play, w.content(stop));
    let off = |t: f64| file(t) * w.tempo.rate - (w.at(t) - zero);
    let shift = off(lo);
    let inside = points.iter().map(|p| p.0).filter(|t| *t > lo && *t < hi);
    inside.chain([hi]).all(|t| (off(t) - shift).abs() <= 1.0).then_some(shift)
}

/// Whether a tempo change falls strictly inside `lo..hi` (samples).
fn tempo_inside(tempo: &Conductor, lo: f64, hi: f64) -> bool {
    // The segment starts ascend: the first one after `lo` decides.
    let first = tempo.segs.partition_point(|seg| seg.1 <= lo).max(1);
    tempo.segs.get(first).is_some_and(|seg| seg.1 < hi)
}

/// Whether `path` names an entry inside the archive in the form the format uses (`audio/x.wav`):
/// relative, forward slashes, no empty, `.` or `..` part, no drive or scheme.
fn inside(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':', '\0'])
        && !path.starts_with('/')
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

/// The audio files read so far, each once, under the caps.
struct Files<'a> {
    caps: Caps,
    read: usize,
    bytes: u64,
    /// Bytes of decoded audio the imported sources hold.
    decoded: u64,
    /// Per path (and whether it is marked external), its source, or None when it was left out
    /// (counted once).
    got: BTreeMap<(&'a str, bool), Option<SourceId>>,
}

impl<'a> Files<'a> {
    /// The source for `file`, read and decoded the first time it is named; None (counted once per
    /// file) when it cannot be.
    fn source<R: std::io::Read + std::io::Seek>(
        &mut self,
        cx: &mut Cx,
        s: &mut Session,
        z: &mut zip::ZipArchive<R>,
        file: FileRef<'a>,
        track: &str,
    ) -> Option<SourceId> {
        if let Some(got) = self.got.get(&(file.path, file.external)) {
            return *got;
        }
        let got = self.load(s, z, file, track);
        if let Err(why) = got {
            cx.skip(why, 1);
        }
        self.got.insert((file.path, file.external), got.ok());
        got.ok()
    }

    fn load<R: std::io::Read + std::io::Seek>(
        &mut self,
        s: &mut Session,
        z: &mut zip::ZipArchive<R>,
        file: FileRef<'a>,
        track: &str,
    ) -> std::result::Result<SourceId, &'static str> {
        use std::io::Read as _;
        if file.external || !inside(file.path) {
            return Err(OUTSIDE);
        }
        if self.read >= self.caps.files {
            return Err(PAST_COUNT);
        }
        if self.bytes >= self.caps.total_bytes {
            return Err(PAST_TOTAL);
        }
        self.read += 1;
        let mut f = match z.by_name(file.path) {
            Ok(f) => f,
            Err(zip::result::ZipError::FileNotFound) => return Err(MISSING),
            Err(_) => return Err(DAMAGED),
        };
        // An honest size over the cap is refused unread; a dishonest one is caught by the read.
        if f.size() > self.caps.file_bytes {
            return Err(TOO_LARGE);
        }
        let room = (self.caps.total_bytes - self.bytes).min(self.caps.file_bytes);
        let mut bytes = Vec::new();
        let read = f.by_ref().take(room.saturating_add(1)).read_to_end(&mut bytes);
        self.bytes = self.bytes.saturating_add(bytes.len() as u64);
        #[cfg(test)]
        ENTRY_BYTES.with(|n| n.set(n.get() + bytes.len() as u64));
        if bytes.len() as u64 > room {
            return Err(if room == self.caps.file_bytes { TOO_LARGE } else { PAST_TOTAL });
        }
        // The zip reader checks the entry's checksum at its end: a damaged or cut entry fails here.
        if read.is_err() {
            return Err(DAMAGED);
        }
        // Named after its track, never after the entry: the entry name is only looked up.
        let ext = Path::new(file.path)
            .extension()
            .and_then(|x| x.to_str())
            .filter(|x| x.len() <= 8 && x.chars().all(|c| c.is_ascii_alphanumeric()))
            .map(str::to_ascii_lowercase);
        let label = format!("{}.{}", sanitize_name(track), ext.as_deref().unwrap_or("wav"));
        // The memory the file takes decoded, from its header, before anything is decoded: its
        // samples as 32-bit floats, and during a rate conversion the converted copy beside them.
        let info = transit_audio_io::probe(&bytes, ext.as_deref()).map_err(|_| UNDECODABLE)?;
        let rate = s.sample_rate.hz();
        let channels = u64::from(info.channels.max(1));
        let samples = info.frames.saturating_mul(channels);
        let kept_frames: u64 = if info.sample_rate != rate && info.sample_rate > 0 {
            (u128::from(info.frames) * u128::from(rate)).div_ceil(u128::from(info.sample_rate)).try_into().unwrap_or(u64::MAX)
        } else {
            info.frames
        };
        let converted = if kept_frames == info.frames && info.sample_rate == rate { 0 } else { kept_frames.saturating_mul(channels) };
        // The waveform overview the source keeps, per channel (an eighth of the samples' bytes).
        let peaks = (transit_audio_io::peaks::Peaks::bytes_for(usize::try_from(kept_frames).unwrap_or(usize::MAX)) as u64).saturating_mul(channels);
        let need = samples.saturating_add(converted).saturating_mul(4).saturating_add(peaks);
        if self.decoded.saturating_add(need) > self.caps.decoded_bytes {
            return Err(PAST_TOTAL);
        }
        #[cfg(test)]
        DECODES.with(|n| n.set(n.get() + 1));
        // A file longer than its header said is refused before more than the budgeted samples
        // are held.
        let (info, mut buf) = transit_audio_io::decode_limited(&bytes, ext.as_deref(), samples).map_err(|err| match err {
            transit_audio_io::AudioError::TooLarge(_) => DAMAGED,
            _ => UNDECODABLE,
        })?;
        drop(bytes);
        // The decoders grow their vectors with the audio (never from a header's claim): what they
        // decoded is kept without spare room, and checked again against the budget as it actually
        // is (its own channel count and length), refused when over.
        for c in &mut buf.channels {
            c.shrink_to_fit();
        }
        let (frames, channels) = (buf.frames() as u64, buf.num_channels() as u64);
        let kept_frames: u64 = if buf.sample_rate != rate && buf.sample_rate > 0 {
            (u128::from(frames) * u128::from(rate)).div_ceil(u128::from(buf.sample_rate)).try_into().unwrap_or(u64::MAX)
        } else {
            frames
        };
        let held_now: u64 = buf.channels.iter().map(|c| c.capacity() as u64 * 4).sum();
        let converted = if buf.sample_rate == rate { 0 } else { kept_frames.saturating_mul(channels).saturating_mul(4) };
        let overview =
            (transit_audio_io::peaks::Peaks::bytes_for(usize::try_from(kept_frames).unwrap_or(usize::MAX)) as u64).saturating_mul(channels);
        if self.decoded.saturating_add(held_now).saturating_add(converted).saturating_add(overview) > self.caps.decoded_bytes {
            return Err(PAST_TOTAL);
        }
        let prepared = prepare_decoded(&label, info, buf, None, ImportRate::Session(rate), &mut |_| true).map_err(|_| UNDECODABLE)?;
        // What the source actually keeps: its sample vectors' capacity and its overview.
        let audio = &prepared.audio;
        let samples_held: usize = audio.buffer.channels.iter().map(|c| c.capacity() * 4).sum();
        let held = (samples_held + audio.peaks.iter().map(transit_audio_io::peaks::Peaks::heap_bytes).sum::<usize>()) as u64;
        self.decoded = self.decoded.saturating_add(held);
        Ok(add_prepared(s, prepared, &label))
    }
}
