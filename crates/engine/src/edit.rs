//! Editing algorithms on playlists, independent of the command layer.
//!
//! Model rules: clips on a playlist are sorted and do not overlap, except where two clips
//! overlap exactly over a crossfade (the earlier clip fades out while the later fades in).
//! Placing a clip overwrites whatever is under it (like the incumbent's Slip mode); Shuffle
//! mode also ripples later clips.

use std::collections::{HashMap, HashSet};
use transit_model::{AutoParam, AutomationPoint, Clip, ClipContent, ClipId, Fade, FadeShape, Session, Track, TrackId};
use transit_time::{Range, SampleRate, Samples, TempoMap};

/// Edit-state flag: the Edit cursor and selections snap to the grid in Shuffle, Slip and Spot.
pub const SNAP_TO_GRID: &str = "edit.snap_to_grid";
/// Edit-state flag: Shuffle mode can't be chosen.
pub const SHUFFLE_LOCK: &str = "edit.shuffle_lock";
/// Edit-state flag: the Grid mode last used was Relative, so choosing Grid again picks it.
pub const RELATIVE_GRID: &str = "edit.relative_grid";

/// Context needed to split MIDI clips in musical time.
#[derive(Clone, Copy)]
pub struct TimeCtx<'a> {
    pub tempo: &'a TempoMap,
    pub sr: SampleRate,
}

impl<'a> TimeCtx<'a> {
    pub fn of(s: &'a Session) -> Self {
        TimeCtx { tempo: &s.tempo, sr: s.sample_rate }
    }
    fn ticks(&self, s: Samples) -> i64 {
        self.tempo.samples_to_ticks(s, self.sr)
    }
}

/// Split `clip` at absolute position `at` (strictly inside). Returns (left, right) where right gets `new_id`.
pub fn split_clip(clip: &Clip, at: Samples, new_id: ClipId, t: TimeCtx<'_>) -> Option<(Clip, Clip)> {
    if at <= clip.start || at >= clip.end() {
        return None;
    }
    let mut left = clip.clone();
    let mut right = clip.clone();
    right.id = new_id;
    left.trim_end_to(at);
    // A looped MIDI clip keeps every note on both halves and cuts at the cycle phase (ADR 0019).
    // "Looped" is a valid loop, the test playback and the left-edge rule use
    // ([`transit_mix::left_edge_hides`]): an invalid loop is no loop, so its clip is partitioned.
    let looped = clip.looping.is_some_and(|l| l.is_valid());
    if looped {
        trim_start(&mut right, at, t);
    } else {
        right.trim_start_to(at);
    }
    left.fade_out = Fade::default();
    right.fade_in = Fade::default();
    if !looped && let (ClipContent::Midi { sequence: ls }, ClipContent::Midi { sequence: rs }) = (&mut left.content, &mut right.content) {
        let boundary = t.ticks(at) - t.ticks(clip.start);
        ls.notes.retain(|n| n.start < boundary);
        ls.ctrls.retain(|c| c.tick < boundary);
        rs.notes.retain(|n| n.start >= boundary);
        rs.ctrls.retain(|c| c.tick >= boundary);
        rs.retime(|start, length| (start - boundary, length), |tick| tick - boundary);
    }
    Some((left, right))
}

/// Move a clip's start edge to `to`: the ONE start-trim for every path (trim drag, Trim to
/// Selection, Trim Start to Insertion, copy of a time range, retime, split). Audio clips
/// advance into the file at the cycle phase (the model does that). A MIDI clip re-anchors its
/// notes and controllers by the phase's ticks and moves its loop with them. Nothing the trim cuts
/// off is dropped: it stays at negative ticks, where a looped clip's later cycles play it (ADR 0019)
/// and an unlooped clip's left edge hides it (ADR 0052 decision 17), so a trim back (a start moved
/// earlier, which shifts every event later by the same ticks) brings it back where it was. A copy
/// is a cut, not a trim: [`copy_range`] drops what this leaves hidden. A looped MIDI clip on the tick grid takes the cut's cycle phase in ticks, from the
/// frame playback uses ([`transit_mix::LoopFrame::trim_to`]), never as a sample modulo of the stored
/// range: a stored cycle is a rounded sample count, so that phase drifted a tick per few dozen
/// cycles and ignored tempo changes inside the clip.
pub(crate) fn trim_start(clip: &mut Clip, to: Samples, t: TimeCtx<'_>) {
    let old = clip.start;
    let delta = to.min(clip.end() - 1) - old;
    let grid = match (&clip.content, clip.looping.filter(|l| l.is_valid())) {
        (ClipContent::Midi { .. }, Some(l)) if delta != 0 => transit_mix::loop_frame_in(t.tempo, t.sr, old, l).trim_to(t.tempo, t.sr, old + delta),
        _ => None,
    };
    let phase = if delta > 0 { clip.content_pos(delta) } else { delta };
    clip.trim_start_to(to);
    if let ClipContent::Midi { sequence } = &mut clip.content {
        let shift = grid.map_or_else(|| t.ticks(old.saturating_add(phase)) - t.ticks(old), |(ticks, _)| ticks);
        if shift != 0 {
            sequence.retime(|start, length| (start - shift, length), |tick| tick - shift);
        }
        match grid {
            Some((_, l)) => clip.looping = Some(l).filter(|l| l.is_valid()),
            None => clip.shift_loop(phase),
        }
    }
}

/// Split every clip on a track's active playlist that spans `at`.
pub fn separate_at(s: &mut Session, track: TrackId, at: Samples) -> usize {
    let tc_tempo = s.tempo.clone();
    let sr = s.sample_rate;
    let t = TimeCtx { tempo: &tc_tempo, sr };
    let mut ids = Vec::new();
    let n_split = s.track(track).map_or(0, |tr| tr.clips().iter().filter(|c| at > c.start && at < c.end()).count());
    for _ in 0..n_split {
        ids.push(s.new_clip_id());
    }
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    let mut out = Vec::with_capacity(pl.clips.len() + ids.len());
    let mut count = 0;
    for c in pl.clips.drain(..) {
        if at > c.start
            && at < c.end()
            && let Some(id) = ids.pop()
            && let Some((l, r)) = split_clip(&c, at, id, t)
        {
            out.push(l);
            out.push(r);
            count += 1;
            continue;
        }
        out.push(c);
    }
    pl.clips = out;
    pl.sort();
    count
}

/// Remove material inside `range` on a track. In Shuffle mode later clips move left, up to the
/// first locked clip (see [`ripple`]). Returns the removed material as clips positioned relative
/// to `range.start`.
pub fn clear_range(s: &mut Session, track: TrackId, range: Range, shuffle: bool) -> Vec<Clip> {
    if range.is_empty() {
        return Vec::new();
    }
    separate_at(s, track, range.start);
    separate_at(s, track, range.end);
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return Vec::new() };
    let mut removed = Vec::new();
    pl.clips.retain(|c| {
        if c.start >= range.start && c.end() <= range.end {
            let mut r = c.clone();
            r.start -= range.start;
            removed.push(r);
            false
        } else {
            true
        }
    });
    if shuffle {
        let moved = ripple(s, track, range.end, -range.len());
        follow_automation(s, track, range.end, moved);
    }
    removed
}

/// Copy the material inside `range` (clips trimmed to the range), relative to `range.start`.
pub fn copy_range(s: &Session, track: TrackId, range: Range) -> Vec<Clip> {
    let t = TimeCtx::of(s);
    let Some(tr) = s.track(track) else { return Vec::new() };
    let mut out = Vec::new();
    for c in tr.clips() {
        let Some(isect) = c.range().intersect(&range) else { continue };
        let mut part = c.clone();
        if isect.start > part.start {
            trim_start(&mut part, isect.start, t);
        }
        if isect.end < part.end() {
            part.trim_end_to(isect.end);
        }
        // A copy is a cut, not a trim: it never carries what the left edge hides (ADR 0052
        // decision 17.10), whether the clip hid it already or the trim above cut it off.
        drop_left_hidden(&mut part);
        part.start -= range.start;
        out.push(part);
    }
    out
}

/// Drop the events `clip`'s left edge hides ([`transit_mix::left_hidden`]): what a copy of the
/// clip leaves behind (ADR 0052 decision 17.10). A looped clip keeps its negative ticks: later
/// cycles play them.
pub fn drop_left_hidden(clip: &mut Clip) {
    if !transit_mix::left_edge_hides(clip) {
        return;
    }
    if let ClipContent::Midi { sequence } = &mut clip.content {
        sequence.notes.retain(|n| n.start >= 0);
        sequence.ctrls.retain(|c| c.tick >= 0);
    }
}

/// Merge the MIDI inside `range` into one clip covering the whole range, gaps included, as it
/// sounds (muted clips stay silent). Returns false for tracks that aren't MIDI or instrument tracks.
/// Refused, with nothing changed, when a locked clip lies in the range ([`locked_destination`]).
pub fn consolidate_midi(s: &mut Session, track: TrackId, range: Range) -> Result<bool, LockedDestination> {
    let Some(name) = s.track(track).filter(|t| t.kind.is_midi()).map(|t| t.name.clone()) else { return Ok(false) };
    if let Some(why) = locked_destination(s, [(track, range)]) {
        return Err(why);
    }
    let mut merged = transit_midi::Sequence::default();
    {
        let t = TimeCtx::of(s);
        let base = t.ticks(range.start);
        for mut part in copy_range(s, track, range).into_iter().filter(|c| !c.muted) {
            // A looped clip is written out cycle by cycle, as it sounds (ADR 0019).
            if part.looping.is_some() {
                let mut abs = part.clone();
                abs.start = range.start.saturating_add(part.start);
                let Some(seq) = transit_mix::unroll_midi_loop(s, &abs) else { return Ok(false) };
                part.content = ClipContent::Midi { sequence: seq };
                part.looping = None;
            }
            let at = t.ticks(range.start.saturating_add(part.start)).saturating_sub(base);
            let len = t.ticks(range.start.saturating_add(part.end())).saturating_sub(base).saturating_sub(at);
            let ClipContent::Midi { sequence } = part.content else { continue };
            for mut n in sequence.notes.into_iter().filter(|n| (0..len).contains(&n.start)) {
                n.length = n.length.min(len - n.start);
                n.start += at;
                merged.notes.push(n);
            }
            for mut c in sequence.ctrls.into_iter().filter(|c| (0..len).contains(&c.tick)) {
                c.tick += at;
                merged.ctrls.push(c);
            }
        }
    }
    merged.sort();
    let id = s.new_clip_id();
    overwrite(s, track, Clip::midi(id, name, range.start, range.len(), merged));
    Ok(true)
}

/// Why [`paste`] placed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteRefused {
    /// Shuffle mode could not make room ([`make_room`]'s reason).
    Shuffle(&'static str),
    /// A locked clip lies where a pasted clip would land.
    Locked(LockedDestination),
}

impl std::fmt::Display for PasteRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PasteRefused::Shuffle(why) => f.write_str(why),
            PasteRefused::Locked(why) => why.fmt(f),
        }
    }
}

/// Insert `clips` (positions relative to 0) at `at`. Overwrites what's underneath unless
/// `shuffle`, which first makes room for `length` (see [`make_room`], whose refusal it returns).
/// Refused whole, with nothing placed, when a locked clip lies under any of them
/// ([`locked_destination`]); in Shuffle the room made never holds one.
pub fn paste(s: &mut Session, track: TrackId, at: Samples, clips: &[Clip], length: Samples, shuffle: bool) -> Result<Vec<ClipId>, PasteRefused> {
    let length = length.max(clips.iter().map(Clip::end).max().unwrap_or(0));
    if shuffle {
        make_room(s, track, at, length).map_err(PasteRefused::Shuffle)?;
    }
    if let Some(why) = locked_destination(s, clips.iter().map(|c| (track, c.range().shifted(at)))) {
        return Err(PasteRefused::Locked(why));
    }
    let mut ids = Vec::new();
    for c in clips {
        let mut nc = c.clone();
        nc.id = s.new_clip_id();
        nc.start += at;
        ids.push(nc.id);
        overwrite(s, track, nc);
    }
    Ok(ids)
}

/// Place one clip, overwriting whatever it covers; refused, with nothing changed, when a locked
/// clip lies under it ([`locked_destination`]).
pub fn try_place_clip(s: &mut Session, track: TrackId, clip: Clip) -> Result<(), LockedDestination> {
    if let Some(why) = locked_destination(s, [(track, clip.range())]) {
        return Err(why);
    }
    overwrite(s, track, clip);
    Ok(())
}

/// [`try_place_clip`] for a caller with no refusal to report (a fresh track, a fixture): whether
/// the clip was placed. A command reports the refusal through [`try_place_clip`] instead.
#[must_use = "a placement over a locked clip is refused: check it, or use try_place_clip and report it"]
pub fn place_clip(s: &mut Session, track: TrackId, clip: Clip) -> bool {
    try_place_clip(s, track, clip).is_ok()
}

/// Place `clips` in order, each overwriting what it covers, after one check of them all: refused
/// whole, with none placed, when a locked clip lies under any of them. A clip placed earlier in
/// the list is not a destination for the check, as it is not for the overwrite of today's order.
pub fn place_all(s: &mut Session, clips: Vec<(TrackId, Clip)>) -> Result<(), LockedDestination> {
    if let Some(why) = locked_destination(s, clips.iter().map(|(t, c)| (*t, c.range()))) {
        return Err(why);
    }
    for (t, c) in clips {
        overwrite(s, t, c);
    }
    Ok(())
}

/// The overwrite every placement runs once [`locked_destination`] has passed it.
fn overwrite(s: &mut Session, track: TrackId, clip: Clip) {
    clear_range(s, track, clip.range(), false);
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips.push(clip);
        pl.sort();
    }
}

/// Insert silence: shift material at/after `range.start` right by the range length (Insert Time;
/// Shuffle mode edits use [`make_room`]).
pub fn insert_silence(s: &mut Session, track: TrackId, range: Range) {
    if range.is_empty() {
        return;
    }
    separate_at(s, track, range.start);
    shift_from(s, track, range.start, range.len());
}

/// Move every clip that starts at or after `from` by `by`, locked or not.
pub fn shift_from(s: &mut Session, track: TrackId, from: Samples, by: Samples) {
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        for c in pl.clips.iter_mut().filter(|c| c.start >= from) {
            c.start = c.start.saturating_add(by);
        }
    }
}

/// Time- or edit-locked: the clip doesn't move, and Shuffle stops at it.
pub fn locked(c: &Clip) -> bool {
    c.time_locked || c.edit_locked
}

/// Why a placement was refused (#819): a time- or edit-locked clip lies where material would land.
/// A move, copy or paste never cuts, splits or removes a locked clip, and never places around one:
/// the whole operation is refused, with nothing changed. Both locks protect a clip as a
/// destination alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedDestination {
    pub track: TrackId,
    /// The track's name when the placement was refused, for the notice.
    pub track_name: String,
    /// The locked clip in the way.
    pub clip: ClipId,
}

impl std::fmt::Display for LockedDestination {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} has a locked clip where this would land", self.track_name)
    }
}

/// The one check every placement runs before it changes anything (#819): the first locked clip
/// on a destination track's active playlist that a destination range overlaps. Touching edges do
/// not overlap, and an empty range covers nothing.
pub fn locked_destination(s: &Session, placed: impl IntoIterator<Item = (TrackId, Range)>) -> Option<LockedDestination> {
    placed.into_iter().filter(|(_, r)| !r.is_empty()).find_map(|(t, r)| {
        let tr = s.track(t)?;
        let c = tr.clips().iter().find(|c| locked(c) && c.range().overlaps(&r))?;
        Some(LockedDestination { track: t, track_name: tr.name.clone(), clip: c.id })
    })
}

/// A clip's place on its track, for working out Shuffle layouts without touching the clips.
#[derive(Clone, Copy)]
struct Span {
    id: ClipId,
    start: Samples,
    end: Samples,
    locked: bool,
    /// Its [`start_floor`]: where a ripple to the left stops.
    floor: Samples,
}

/// The spans of `clips`, with the session start `zone` for their floors.
fn spans(clips: &[Clip], zone: Samples) -> Vec<Span> {
    clips.iter().map(|c| Span { id: c.id, start: c.start, end: c.end(), locked: locked(c), floor: start_floor(c, zone) }).collect()
}

/// Shuffle mode's ripple: the spans from `from` on move by `by`, up to the first locked one, which
/// stays put with everything after it. A move left stops where the first of them reaches its
/// floor (ADR 0052 decisions 7 and 18.1: the session start, for audio and MIDI alike), keeping their
/// spacing. Returns how far they moved and where the lock is (`Samples::MAX` when none).
fn ripple_spans(spans: &mut [Span], from: Samples, by: Samples) -> (Samples, Samples) {
    let lock = spans.iter().filter(|c| c.locked && c.start >= from).map(|c| c.start).min().unwrap_or(Samples::MAX);
    let moves = |c: &Span| c.start >= from && c.start < lock;
    let lowest = spans.iter().filter(|c| moves(c)).map(|c| c.floor.saturating_sub(c.start)).max().unwrap_or(0).min(0);
    let by = by.max(lowest);
    for c in spans.iter_mut().filter(|c| moves(c)) {
        c.start = c.start.saturating_add(by);
        c.end = c.end.saturating_add(by);
    }
    (by, lock)
}

/// [`ripple_spans`] on a track's clips.
fn ripple(s: &mut Session, track: TrackId, from: Samples, by: Samples) -> (Samples, Samples) {
    let zone = s.start();
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return (0, Samples::MAX) };
    let mut sp = spans(&pl.clips, zone);
    let moved = ripple_spans(&mut sp, from, by);
    for (c, n) in pl.clips.iter_mut().zip(&sp) {
        c.start = n.start;
    }
    pl.sort();
    moved
}

/// Automation Follows Edit for a Shuffle ripple (`moved` from [`ripple`]): the points from `from`
/// up to the lock move with the clips, and when material closes up the points in the span that
/// goes away go too.
fn follow_automation(s: &mut Session, track: TrackId, from: Samples, (by, lock): (Samples, Samples)) {
    if !s.edit.automation_follows_edit || by == 0 {
        return;
    }
    let Some(t) = s.track_mut(track) else { return };
    for l in &mut t.automation {
        if by < 0 {
            l.clear_range(from.saturating_add(by), from);
        }
        l.shift_range(from, lock, by);
    }
}

/// With Automation Follows Edit, take the points in `[start, end)` off a track, timed from `origin`.
fn take_automation(s: &mut Session, track: TrackId, start: Samples, end: Samples, origin: Samples) -> Vec<(AutoParam, AutomationPoint)> {
    let mut out = Vec::new();
    if !s.edit.automation_follows_edit || end <= start {
        return out;
    }
    let Some(t) = s.track_mut(track) else { return out };
    for l in &mut t.automation {
        let taken = l.points.iter().filter(|p| p.at >= start && p.at < end);
        out.extend(taken.map(|p| (l.param.clone(), AutomationPoint { at: p.at.saturating_sub(origin), value: p.value })));
        l.clear_range(start, end);
    }
    out
}

fn put_automation(s: &mut Session, track: TrackId, origin: Samples, points: &[(AutoParam, AutomationPoint)]) {
    let Some(t) = s.track_mut(track) else { return };
    // `take_automation` lists each lane's points together, in order.
    for lane in points.chunk_by(|a, b| a.0 == b.0) {
        let Some((param, _)) = lane.first() else { continue };
        t.lane_mut(param).insert_points(lane.iter().map(|(_, p)| AutomationPoint { at: origin.saturating_add(p.at), value: p.value }));
    }
}

/// How far Shuffle mode can push the material from `at` on before it runs into a locked clip
/// (`Samples::MAX` when none follows).
pub fn shuffle_room(s: &Session, track: TrackId, at: Samples) -> Samples {
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    let Some(lock) = clips.iter().filter(|c| locked(c) && c.end() > at).map(|c| c.start).min() else { return Samples::MAX };
    let end = clips.iter().filter(|c| c.end() > at && c.start < lock).map(Clip::end).fold(at, Samples::max);
    lock.saturating_sub(end)
}

/// Why Shuffle can't make room: a locked clip follows too closely.
pub const NO_ROOM: &str = "not enough room before a locked clip";
/// Why Shuffle can't make room: the point is inside a crossfade, which can't be pulled apart.
pub const IN_CROSSFADE: &str = "can't make room inside a crossfade";

/// Shuffle mode's room for `len` at `at`: later clips (and with Automation Follows Edit their
/// automation) move right. Refused, with nothing changed, when a locked clip is in the way or
/// `at` is inside a crossfade.
pub fn make_room(s: &mut Session, track: TrackId, at: Samples, len: Samples) -> Result<(), &'static str> {
    if len <= 0 {
        return Ok(());
    }
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    if clips.iter().filter(|c| c.start <= at && at < c.end()).count() > 1 {
        return Err(IN_CROSSFADE);
    }
    if shuffle_room(s, track, at) < len {
        return Err(NO_ROOM);
    }
    separate_at(s, track, at);
    let moved = ripple(s, track, at, len);
    follow_automation(s, track, at, moved);
    Ok(())
}

/// Trim clips to keep only material inside `range`.
pub fn trim_to(s: &mut Session, track: TrackId, range: Range) -> usize {
    let tempo = s.tempo.clone();
    let tc = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    let mut n = 0;
    for c in &mut pl.clips {
        if let Some(i) = c.range().intersect(&range)
            && i != c.range()
        {
            trim_start(c, i.start, tc);
            c.trim_end_to(i.end);
            n += 1;
        }
    }
    pl.sort();
    n
}

/// Trim the start of clips under `at` to `at` (Trim Start to Insertion).
pub fn trim_start_to(s: &mut Session, track: TrackId, at: Samples) -> usize {
    let tempo = s.tempo.clone();
    let tc = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    let mut n = 0;
    for c in &mut pl.clips {
        if c.range().contains(at) && at > c.start {
            trim_start(c, at, tc);
            n += 1;
        }
    }
    n
}

pub fn trim_end_to(s: &mut Session, track: TrackId, at: Samples) -> usize {
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    let mut n = 0;
    for c in &mut pl.clips {
        if at > c.start && at < c.end() {
            c.trim_end_to(at);
            n += 1;
        }
    }
    n
}

/// Heal separations inside `range`: merge neighbouring audio clips that continue the same file.
///
/// Two touching pieces continue each other when splitting the merged clip at the seam gives the
/// later piece's mapping back, compared in canonical form (ADR 0056 decision 5.4): the same source
/// and stretch, and the later piece reading at every sample the position the earlier piece would
/// read there. At rate 1 that is today's offset continuity; at any other rate it is the anchor's.
///
/// Refused (`Err` with the track's name, the playlist left part way for the command to roll back)
/// when a pair it would join has different time locks: joining would drop the lock from one
/// piece's material or spread it over the other's (#819 ruling 7g).
pub fn heal(s: &mut Session, track: TrackId, range: Range) -> Result<usize, String> {
    let Some(t) = s.track_mut(track) else { return Ok(0) };
    let name = t.name.clone();
    let Some(pl) = t.playlist_mut() else { return Ok(0) };
    pl.sort();
    let mut out: Vec<Clip> = Vec::with_capacity(pl.clips.len());
    let mut healed = 0;
    for c in pl.clips.drain(..) {
        if let Some(prev) = out.last_mut() {
            let contiguous = prev.end() == c.start && c.start >= range.start && c.start <= range.end;
            let same = prev.is_audio() && c.is_audio() && continues(prev, &c);
            if contiguous && same && prev.looping.is_none() && c.looping.is_none() && (prev.gain_db - c.gain_db).abs() < 1e-6 {
                if prev.time_locked != c.time_locked {
                    return Err(name);
                }
                prev.length += c.length;
                prev.fade_out = c.fade_out;
                healed += 1;
                continue;
            }
        }
        out.push(c);
    }
    pl.clips = out;
    Ok(healed)
}

/// Whether `next`, touching `prev`'s end, is what a split of the two merged at the seam gives back
/// (both unlooped audio clips): the same source and stretch and, in canonical form, the same mapping
/// as `prev` start-trimmed to the seam.
fn continues(prev: &Clip, next: &Clip) -> bool {
    if prev.stretch.to_bits() != next.stretch.to_bits() {
        return false;
    }
    let mut probe = prev.clone();
    probe.length = probe.length.saturating_add(next.length);
    probe.trim_start_to(next.start);
    probe.canonical().content == next.canonical().content
}

/// Move clips by `delta`, overwriting what they land on; `dest` sends whole tracks of them
/// elsewhere (see [`destinations`]). Locked clips among `ids` stay. Refused whole, with nothing
/// moved, when any clip would land on a locked clip ([`move_refusal`]).
pub fn try_move_clips(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> Result<usize, LockedDestination> {
    let placed = move_plan(s, ids, delta, dest);
    if let Some(why) = locked_destination(s, placed.iter().map(|(t, c)| (*t, c.range()))) {
        return Err(why);
    }
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    for t in &mut s.tracks {
        if let Some(pl) = t.playlist_mut() {
            pl.clips.retain(|c| !(ids.contains(&c.id) && !locked(c)));
        }
    }
    let n = placed.len();
    put_clips(s, placed);
    Ok(n)
}

/// [`try_move_clips`] for a caller with no refusal to report: how many clips moved (none when
/// refused).
pub fn move_clips(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> usize {
    try_move_clips(s, ids, delta, dest).unwrap_or(0)
}

/// Why [`try_move_clips`] with these arguments would be refused, without moving anything: the
/// check the arrangement's drag preview shows before the drop.
pub fn move_refusal(s: &Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> Option<LockedDestination> {
    locked_destination(s, move_plan(s, ids, delta, dest).iter().map(|(t, c)| (*t, c.range())))
}

/// Where [`try_move_clips`] puts each movable clip of `ids`: its destination track and the clip
/// at its new start, in track order and then playlist order.
fn move_plan(s: &Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> Vec<(TrackId, Clip)> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let moving: Vec<(TrackId, Clip)> =
        s.tracks.iter().flat_map(|t| t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)).map(move |c| (t.id, c.clone()))).collect();
    // The clips stop together where the first one reaches its floor, keeping their spacing (ADR
    // 0052 decision 7). A clip already before its floor (only from a hand-edited file) does not
    // hold the others; it is lifted to its floor on its own, as every clip was before.
    let zone = s.start().min(moving.iter().map(|(_, c)| c.start).min().unwrap_or(0));
    let floor = |c: &Clip| start_floor(c, zone);
    let delta = delta.max(lowest_delta(moving.iter().map(|(_, c)| c).filter(|c| c.start >= floor(c)), zone));
    moving
        .into_iter()
        .map(|(tid, mut c)| {
            c.start = c.start.saturating_add(delta).max(floor(&c));
            (lands(dest, tid), c)
        })
        .collect()
}

/// The earliest start a clip may be moved, pasted or copied to (ADR 0052 decisions 7 and 18.1):
/// the session start `zone`, for an audio clip as for a MIDI clip. A move never grows the zone.
pub fn start_floor(_c: &Clip, zone: Samples) -> Samples {
    zone
}

/// The earliest position a start trim may move `c`'s start edge to (ADR 0052 decision 7), shared
/// by `edit.trim_clip` and the arranger's start-trim drag and preview so the three agree. An audio
/// clip floors at the earlier of the session start and its file start (decision 18.1): the file
/// start is [`file_span`]'s, the bound [`trim_bounds`] applies, so the floor and that bound agree
/// and a trim reveals the audio the file holds before the clip, into the pre-count zone too. A
/// MIDI clip floors at the session start, or earlier at its own hidden content: for a clip whose left edge hides
/// ([`transit_mix::left_edge_hides`]), the position of its earliest event before tick 0, found as
/// a tick (the clip start's tick plus the event's) and converted once, so a tempo change inside the
/// clip moves it with the music. A looped clip's negative ticks are loop material, not hidden, so
/// its floor is the session start. Only captured content can be revealed: a trim to this floor
/// grows the zone to it and no further.
pub fn start_trim_floor(s: &Session, c: &Clip) -> Samples {
    let zone = s.start();
    if c.is_audio() {
        let file = file_span(s, c).map_or_else(|| c.start.saturating_sub(c.source_offset()), |(f, _)| f);
        return file.min(zone).max(-transit_time::MAX_POSITION);
    }
    hidden_from(s, c).map_or(zone, |h| h.min(zone))
}

/// The position of the earliest event `c`'s left edge hides (the rule of [`start_trim_floor`]), or
/// None when it hides nothing: an audio clip, a validly looped clip, or no event before tick 0.
fn hidden_from(s: &Session, c: &Clip) -> Option<Samples> {
    let ClipContent::Midi { sequence } = &c.content else { return None };
    if !transit_mix::left_edge_hides(c) {
        return None;
    }
    let h = sequence.notes.iter().map(|n| n.start).chain(sequence.ctrls.iter().map(|e| e.tick)).filter(|&t| t < 0).min()?;
    let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    Some(s.tempo.tick_to_samples(base.saturating_add(h), s.sample_rate).max(-transit_time::MAX_POSITION))
}

/// The start-trim floor in Shuffle, where the start edge stays put and the material slides under
/// it: a trim back reveals at most what the left edge hides, so the floor is the hidden content's
/// position relative to the kept start (from the same rule as [`start_trim_floor`]), and a clip
/// that hides nothing does not gain empty leading space. A looped MIDI clip reveals earlier
/// cycles, which are material, so it keeps the absolute floor.
pub fn shuffle_trim_floor(s: &Session, c: &Clip) -> Samples {
    if transit_mix::left_edge_hides(c) { hidden_from(s, c).map_or(c.start, |h| h.min(c.start)) } else { start_trim_floor(s, c) }
}

/// Where a trim of `c` stops (ADR 0052 decision 7 for the start floor), shared by `edit.trim_clip`
/// and the arranger's trim preview so the preview shows where the drop lands: the earliest start
/// and the latest end, from the neighboring clips (Shuffle: the room before a locked clip), the
/// start floor, and an audio clip's file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimBounds {
    pub start: Samples,
    pub end: Samples,
    /// The end bound before the file applies, for an end trim after a start trim moved the file.
    room_end: Samples,
}

pub fn trim_bounds(s: &Session, c: &Clip, shuffle: bool) -> TrimBounds {
    let (mut lo, mut hi) = (Samples::MIN, Samples::MAX);
    if shuffle {
        let track = s.find_clip(c.id).map(|(t, _)| t);
        let room = track.map_or(Samples::MAX, |t| shuffle_room(s, t, c.end())).max(0);
        lo = c.start.saturating_sub(room);
        hi = c.end().saturating_add(room);
    } else {
        let clips = s.find_clip(c.id).and_then(|(t, _)| s.track(t)).map(|t| t.clips()).unwrap_or_default();
        let others = clips.iter().filter(|o| o.id != c.id);
        if let Some(prev) = others.clone().filter(|o| o.start < c.start).map(Clip::end).max() {
            lo = lo.max(prev.min(c.start));
        }
        if let Some(next) = others.filter(|o| o.start > c.start).map(|o| o.start).min() {
            hi = hi.min(next.max(c.end()));
        }
    }
    // The start floor in every mode; an audio clip in Shuffle keeps only its file start as
    // before, since its start edge does not move there.
    if !(shuffle && c.is_audio()) {
        lo = lo.max(if shuffle { shuffle_trim_floor(s, c) } else { start_trim_floor(s, c) });
    }
    let start = file_span(s, c).map_or(lo, |(f, _)| lo.max(f));
    TrimBounds { start, end: end_limit(s, c, hi), room_end: hi }
}

/// The span of the file under a clip, as timeline positions (None for MIDI): the clip times whose
/// positions lie in the file through the clip's mapping (ADR 0056 decisions 5.5 and 5.6), widened to
/// the clip's own edges, so a clip partly outside its file may only move its edges toward it.
fn file_span(s: &Session, c: &Clip) -> Option<(Samples, Samples)> {
    let span = c.clip_span_in_file(source_frames(s, c)?);
    if span.is_empty() {
        return Some((c.start, c.end()));
    }
    Some((c.start.saturating_add(span.start).min(c.start), c.start.saturating_add(span.end).max(c.end())))
}

/// The latest end of `c` under the end bound `hi`: a looped clip repeats, so its file does not
/// bound it.
fn end_limit(s: &Session, c: &Clip, hi: Samples) -> Samples {
    if c.looping.is_some() { hi } else { file_span(s, c).map_or(hi, |(_, f)| hi.min(f)) }
}

/// The least delta that keeps every one of `clips` at or after its [`start_floor`], so a group
/// moved, pasted or copied by at least this stops together, keeping its spacing (`Samples::MIN`
/// for no clips).
pub fn lowest_delta<'a>(clips: impl IntoIterator<Item = &'a Clip>, zone: Samples) -> Samples {
    clips.into_iter().map(|c| start_floor(c, zone).saturating_sub(c.start)).max().unwrap_or(Samples::MIN)
}

/// Place moved clips, overwriting what they cover but not each other, so a crossfaded pair
/// moved together stays a crossfade. [`try_move_clips`] has run [`locked_destination`] on them.
fn put_clips(s: &mut Session, placed: Vec<(TrackId, Clip)>) {
    for (t, c) in &placed {
        clear_range(s, *t, c.range(), false);
    }
    for (t, c) in placed {
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips.push(c);
            pl.sort();
        }
    }
}

/// Whether the Edit window shows track `t`: not hidden, and not inside a closed folder at any level.
pub fn shown(s: &Session, t: &Track) -> bool {
    !t.hidden && !folder_collapsed(s, t)
}

/// Hidden because a folder at any level above this track is closed.
fn folder_collapsed(s: &Session, track: &Track) -> bool {
    let mut current = track.folder;
    for _ in 0..64 {
        let Some(folder) = current.and_then(|folder| s.track(folder)) else { return false };
        if !folder.folder_open {
            return true;
        }
        current = folder.folder;
    }
    false
}

/// Where the tracks of clips `ids` go when track `from` goes to `to`: each keeps its distance
/// from it among the tracks the Edit window shows, or among all tracks when a hidden one is
/// involved. None when one would land past either end, or on a track that can't hold its clips.
pub fn destinations(s: &Session, ids: &[ClipId], from: TrackId, to: TrackId) -> Option<Vec<(TrackId, TrackId)>> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let holds = |t: &Track| t.clips().iter().any(|c| ids.contains(&c.id));
    let visible = s.tracks.iter().filter(|t| t.id == from || t.id == to || holds(t)).all(|t| shown(s, t));
    let rows: Vec<&Track> = s.tracks.iter().filter(|t| !visible || shown(s, t)).collect();
    let row = |id: TrackId| rows.iter().position(|t| t.id == id).and_then(|i| isize::try_from(i).ok());
    let shift = row(to)? - row(from)?;
    s.tracks
        .iter()
        .filter(|t| holds(t))
        .map(|t| {
            let d = rows.get(usize::try_from(row(t.id)? + shift).ok()?)?;
            (d.kind.has_playlist() && (d.kind == t.kind || d.kind.is_midi() && t.kind.is_midi())).then_some((t.id, d.id))
        })
        .collect()
}

/// The track that clips on `t` land on under a [`destinations`] map.
pub fn lands(dest: &[(TrackId, TrackId)], t: TrackId) -> TrackId {
    dest.iter().find(|(from, _)| *from == t).map_or(t, |(_, d)| *d)
}

/// The earliest of clips `ids` that can move (neither time- nor edit-locked).
pub fn first_movable<'a>(s: &'a Session, ids: &[ClipId]) -> Option<&'a Clip> {
    ids.iter().filter_map(|id| s.find_clip(*id)).map(|(_, c)| c).filter(|c| !locked(c)).min_by_key(|c| c.start)
}

/// One Shuffle lift: where the hole the clip leaves starts and how long it is, how far the clips
/// after it actually close up (none past a lock, none before the session start) and where the
/// first locked clip after it is.
#[derive(Clone, Copy)]
struct Lift {
    id: ClipId,
    start: Samples,
    from: Samples,
    shift: Samples,
    by: Samples,
    lock: Samples,
}

/// Lifting the movable `moving` clips off a track's `spans` the Shuffle way, right to left, in
/// one pass: the lifts in that order, and the spans that stay at the starts they close up to.
/// A hole starts where the clips before it end (a crossfade partner keeps its material) and
/// closes up to the next clip, so silence after the lifted clip stays. Clips are ordered by
/// start, then id, so of two stacked clips the later one counts as after the other.
fn lift_plan(mut sp: Vec<Span>, moving: &HashSet<ClipId>) -> (Vec<Lift>, Vec<Span>) {
    sp.sort_by_key(|c| (c.start, c.id));
    let lifted = |c: &Span| !c.locked && moving.contains(&c.id);
    let reach: Vec<Samples> = std::iter::once(Samples::MIN)
        .chain(sp.iter().scan(Samples::MIN, |far, c| {
            *far = (*far).max(c.end);
            Some(*far)
        }))
        .collect();
    let mut lifts = Vec::new();
    let (mut next, mut next_moves, mut lock) = (None, false, Samples::MAX);
    for (i, c) in sp.iter().enumerate().rev() {
        if !lifted(c) {
            (next, next_moves) = (Some(c.start), !c.locked);
            if c.locked {
                lock = c.start;
            }
            continue;
        }
        let from = reach.get(i).map_or(c.start, |far| c.start.max(*far));
        let shift = next.unwrap_or(c.end).min(c.end).saturating_sub(from).max(0);
        let by = if next_moves { -shift.min(next.unwrap_or(0).max(0)) } else { 0 };
        next = next.map(|n| n.saturating_add(by));
        lifts.push(Lift { id: c.id, start: c.start, from, shift, by, lock });
    }
    let (mut by, mut pending) = (0, lifts.iter().rev());
    let mut staying = Vec::with_capacity(sp.len() - lifts.len());
    for c in sp {
        if lifted(&c) {
            by += pending.next().map_or(0, |l| l.by);
        } else if c.locked {
            by = 0;
            staying.push(c);
        } else {
            staying.push(Span { start: c.start.saturating_add(by), end: c.end.saturating_add(by), ..c });
        }
    }
    (lifts, staying)
}

/// Where Shuffle can land material on `track` once the movable `moving` clips have left it (later
/// clips close each gap): the clip boundaries, never inside a clip or a crossfade, sorted. Empty
/// for an empty track.
pub fn shuffle_slots(s: &Session, track: TrackId, moving: &[ClipId]) -> Vec<Samples> {
    let clips = s.track(track).map(|t| t.clips()).unwrap_or_default();
    let (_, mut sp) = lift_plan(spans(clips, s.start()), &moving.iter().copied().collect());
    sp.sort_by_key(|c| c.start);
    let reach: Vec<Samples> = sp
        .iter()
        .scan(Samples::MIN, |far, c| {
            *far = (*far).max(c.end);
            Some(*far)
        })
        .collect();
    let inside = |b: Samples| reach.get(sp.partition_point(|c| c.start < b).wrapping_sub(1)).is_some_and(|far| *far > b);
    let mut slots: Vec<Samples> = sp.iter().flat_map(|c| [c.start, c.end]).filter(|b| !inside(*b)).collect();
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// The slot nearest `at` (the earlier one on a tie), or the session start when there are none.
pub fn nearest_slot(slots: &[Samples], at: Samples) -> Samples {
    let i = slots.partition_point(|b| *b < at);
    [i.checked_sub(1), Some(i)].into_iter().flatten().filter_map(|i| slots.get(i)).copied().min_by_key(|b| b.abs_diff(at)).unwrap_or(0)
}

/// Where Shuffle mode lands material dropped at `at` on `track` (see [`shuffle_slots`]).
pub fn shuffle_slot(s: &Session, track: TrackId, at: Samples, moving: &[ClipId]) -> Samples {
    nearest_slot(&shuffle_slots(s, track, moving), at)
}

/// Lift the movable `moving` clips off a track the Shuffle way (see [`lift_plan`]); with
/// Automation Follows Edit their automation leaves with them. Returns the clips, each with that
/// automation timed from its start.
fn lift_all(s: &mut Session, track: TrackId, moving: &HashSet<ClipId>) -> Vec<(Clip, Vec<(AutoParam, AutomationPoint)>)> {
    let zone = s.start();
    let Some(clips) = s.track(track).map(|t| spans(t.clips(), zone)) else { return Vec::new() };
    let (lifts, staying) = lift_plan(clips, moving);
    let mut points: HashMap<ClipId, Vec<(AutoParam, AutomationPoint)>> = HashMap::new();
    for l in &lifts {
        points.insert(l.id, take_automation(s, track, l.from, l.from.saturating_add(l.shift), l.start));
        follow_automation(s, track, l.from.saturating_add(l.shift), (l.by, l.lock));
    }
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return Vec::new() };
    let starts: HashMap<ClipId, Samples> = staying.iter().map(|c| (c.id, c.start)).collect();
    let (out, kept): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut pl.clips).into_iter().partition(|c| points.contains_key(&c.id));
    pl.clips = kept;
    for c in &mut pl.clips {
        if let Some(start) = starts.get(&c.id) {
            c.start = *start;
        }
    }
    pl.sort();
    out.into_iter()
        .map(|c| {
            let p = points.remove(&c.id).unwrap_or_default();
            (c, p)
        })
        .collect()
}

/// The movable clips `ids` grouped by the track they land on (per `dest`): each destination and
/// the start of its earliest clip, which Shuffle lands on a slot; the others keep their distance.
pub fn shuffle_groups(s: &Session, ids: &[ClipId], dest: &[(TrackId, TrackId)]) -> Vec<(TrackId, Samples)> {
    let ids: HashSet<ClipId> = ids.iter().copied().collect();
    let mut groups: Vec<(TrackId, Samples)> = Vec::new();
    for t in &s.tracks {
        for c in t.clips().iter().filter(|c| ids.contains(&c.id) && !locked(c)) {
            let d = lands(dest, t.id);
            match groups.iter_mut().find(|g| g.0 == d) {
                Some(g) => g.1 = g.1.min(c.start),
                None => groups.push((d, c.start)),
            }
        }
    }
    groups
}

/// Move clips in Shuffle mode: each leaves its track (later clips close the gap, see
/// [`lift_plan`]), and the clips bound for each track land together, the earliest on the
/// [`shuffle_slot`] nearest `delta` away, pushing later clips right. With Automation Follows Edit
/// their automation travels with them. Refused, with the reason, when a locked clip or a
/// crossfade leaves no room.
pub fn shuffle_clips(s: &mut Session, ids: &[ClipId], delta: Samples, dest: &[(TrackId, TrackId)]) -> Result<usize, &'static str> {
    let groups: Vec<(TrackId, Samples, Samples)> =
        shuffle_groups(s, ids, dest).into_iter().map(|(d, first)| (d, first, shuffle_slot(s, d, first.saturating_add(delta), ids))).collect();
    let moving: HashSet<ClipId> = ids.iter().copied().collect();
    let sources: Vec<TrackId> = s.tracks.iter().filter(|t| t.clips().iter().any(|c| moving.contains(&c.id) && !locked(c))).map(|t| t.id).collect();
    let mut lifted = Vec::new();
    for t in sources {
        lifted.extend(lift_all(s, t, &moving).into_iter().map(|(c, points)| (lands(dest, t), c, points)));
    }
    for (d, first, at) in groups {
        let block: Vec<&(TrackId, Clip, Vec<(AutoParam, AutomationPoint)>)> = lifted.iter().filter(|l| l.0 == d).collect();
        let len = block.iter().map(|l| l.1.end()).max().unwrap_or(first).saturating_sub(first);
        make_room(s, d, at, len)?;
        let mut placed = Vec::new();
        for (_, c, points) in block {
            let mut c = c.clone();
            c.start = at.saturating_add(c.start.saturating_sub(first));
            put_automation(s, d, c.start, points);
            placed.push(c);
        }
        if let Some(pl) = s.track_mut(d).and_then(|t| t.playlist_mut()) {
            pl.clips.extend(placed);
            pl.sort();
        }
    }
    Ok(lifted.len())
}

/// How far a Grabber drag by `raw` moves `clip` in Grid mode: Absolute puts its sync point (its
/// start when it has none inside the clip) on the nearest grid line; Relative moves it by whole
/// grid steps, keeping its offset from the grid.
pub fn grid_delta(s: &Session, clip: &Clip, raw: Samples, relative: bool) -> Samples {
    let (g, sr, map, rate) = (&s.edit.grid, s.sample_rate, &s.tempo, s.frame_rate);
    let sync = if (0..clip.length).contains(&clip.sync_point) { clip.sync_point } else { 0 };
    let anchor = clip.start.saturating_add(sync);
    let from = if relative { g.line_at_or_before(anchor, sr, map, rate) } else { anchor };
    g.snap(from.saturating_add(raw), sr, map, rate).saturating_sub(from)
}

/// Trim a clip's edges to `start` and/or `end` like the Trim tool, never past its file. In
/// Shuffle mode the start stays put (the material slides under it) and later clips follow the
/// change, up to a locked clip; otherwise a trim stops at the neighbouring clips.
pub fn trim_clip(s: &mut Session, id: ClipId, start: Option<Samples>, end: Option<Samples>, shuffle: bool) -> Option<Clip> {
    let (track, old) = s.find_clip(id).filter(|(_, c)| !c.edit_locked).map(|(t, c)| (t, c.clone()))?;
    let bounds = trim_bounds(s, &old, shuffle);
    let t = TimeCtx::of(s);
    let mut c = old.clone();
    if let Some(at) = start {
        trim_start(&mut c, at.max(bounds.start), t);
        if shuffle {
            c.start = old.start;
        }
    }
    if let Some(at) = end {
        // After a start trim the file sits elsewhere under the clip (Shuffle keeps the start).
        let limit = if start.is_some() { end_limit(s, &c, bounds.room_end) } else { bounds.end };
        c.trim_end_to(at.min(limit));
    }
    let pl = s.track_mut(track).and_then(|t| t.playlist_mut())?;
    *pl.clip_mut(id)? = c.clone();
    pl.sort();
    if shuffle {
        let moved = ripple(s, track, old.start.saturating_add(1), c.end().saturating_sub(old.end()));
        follow_automation(s, track, old.end(), moved);
    }
    Some(c)
}

/// Frames of the file under a clip (the stored source record, known while the file is missing);
/// None for MIDI, which has no end.
fn source_frames(s: &Session, c: &Clip) -> Option<u64> {
    match c.content {
        ClipContent::Audio { source, .. } => s.source(source).map(|src| src.frames),
        ClipContent::Midi { .. } => None,
    }
}

/// How far `c` can extend past its end and before its start and still read inside its file, through
/// its mapping (ADR 0056 decision 5.5): its crossfade handles. 0 for MIDI and where nothing is left.
fn handles(s: &Session, c: &Clip) -> (Samples, Samples) {
    let Some(span) = source_frames(s, c).map(|f| c.clip_span_in_file(f)).filter(|r| !r.is_empty()) else { return (0, 0) };
    (span.end.saturating_sub(c.length).max(0), span.start.saturating_neg().max(0))
}

/// Create fades from a selection (the incumbent's Edit › Fades › Create semantics):
/// a range across a clip boundary makes a crossfade; at a clip start a fade-in; at its end a fade-out.
pub fn create_fades(s: &mut Session, track: TrackId, range: Range, shape: FadeShape) -> usize {
    if range.is_empty() {
        return 0;
    }
    let handles: Vec<(ClipId, (Samples, Samples))> = {
        let Some(tr) = s.track(track) else { return 0 };
        tr.clips().iter().map(|c| (c.id, handles(s, c))).collect()
    };
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    pl.sort();
    let mut made = 0;
    let mut xfaded: Vec<ClipId> = Vec::new();
    let n = pl.clips.len();
    // Crossfades between adjacent clips whose boundary is inside the range.
    for i in 0..n.saturating_sub(1) {
        let (Some(a), Some(b)) = (pl.clips.get(i).cloned(), pl.clips.get(i + 1).cloned()) else { continue };
        let boundary = a.end();
        if b.start == boundary && range.start < boundary && range.end > boundary {
            let before = boundary - range.start.max(a.start);
            let after = range.end.min(b.end()) - boundary;
            let a_handle = handles.iter().find(|h| h.0 == a.id).map_or(0, |h| h.1.0);
            let b_handle = handles.iter().find(|h| h.0 == b.id).map_or(0, |h| h.1.1);
            // Extend each clip into the other's territory using its handles.
            let ext_a = after.min(a_handle).max(0);
            let ext_b = before.min(b_handle).max(0);
            if let Some(ca) = pl.clips.get_mut(i) {
                ca.length += ext_a;
                ca.fade_out = Fade { len: (ext_a + before).min(ca.length), shape, curvature: 0.0 };
            }
            if let Some(cb) = pl.clips.get_mut(i + 1) {
                let old = cb.start;
                cb.trim_start_to(old - ext_b);
                cb.fade_in = Fade { len: (ext_b + after).min(cb.length), shape, curvature: 0.0 };
            }
            made += 1;
            xfaded.push(a.id);
            xfaded.push(b.id);
        }
    }
    for c in pl.clips.iter_mut().filter(|c| !xfaded.contains(&c.id)) {
        if range.start <= c.start && range.end > c.start && range.end < c.end() {
            c.fade_in = Fade { len: range.end - c.start, shape, curvature: 0.0 };
            made += 1;
        } else if range.end >= c.end() && range.start > c.start && range.start < c.end() {
            c.fade_out = Fade { len: c.end() - range.start, shape, curvature: 0.0 };
            made += 1;
        }
    }
    // Crossfade handles pull clip starts earlier, which can pass a neighbour's start.
    pl.sort();
    made
}

/// Remove fades on clips touching `range`.
pub fn delete_fades(s: &mut Session, track: TrackId, range: Range) -> usize {
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return 0 };
    let mut n = 0;
    for c in &mut pl.clips {
        if c.range().overlaps(&range) || (range.is_empty() && c.range().contains(range.start)) {
            if c.fade_in.len > 0 || c.fade_out.len > 0 {
                n += 1;
            }
            c.fade_in = Fade::default();
            c.fade_out = Fade::default();
        }
    }
    // Overlapping (crossfaded) neighbours are trimmed back to the midpoint.
    pl.sort();
    for i in 0..pl.clips.len().saturating_sub(1) {
        let (Some(a_end), Some(b_start)) = (pl.clips.get(i).map(Clip::end), pl.clips.get(i + 1).map(|c| c.start)) else { continue };
        if a_end > b_start {
            let mid = b_start + (a_end - b_start) / 2;
            if let Some(a) = pl.clips.get_mut(i) {
                a.trim_end_to(mid);
            }
            if let Some(b) = pl.clips.get_mut(i + 1) {
                b.trim_start_to(mid);
            }
        }
    }
    // Trimming a chain of overlaps can move a start past its successor's.
    pl.sort();
    n
}

#[cfg(test)]
// The #819 regression test places a copy and then checks the locked clip itself; it stays as it
// was written, so `place_clip`'s result may go unused here.
#[allow(unused_must_use)]
mod tests {
    use super::*;
    use transit_model::{ChannelFormat, Source, SourceId, TrackKind};

    fn session_with_clip() -> (Session, TrackId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.sources.push(Source {
            id: SourceId(500),
            name: "src".into(),
            path: "src.wav".into(),
            channels: 1,
            frames: 10_000,
            sample_rate: 48_000,
            format: transit_audio_io::FileFormat::Wav,
            time_reference: 0,
            unsaved: false,
            disk: false,
        });
        let id = s.new_clip_id();
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips.push(Clip::audio(id, "a", SourceId(500), 1000, 1000, 4000));
        }
        (s, t)
    }

    fn clips(s: &Session, t: TrackId) -> Vec<(Samples, Samples, Samples)> {
        s.track(t).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect()
    }

    #[test]
    fn separate_splits_and_heal_rejoins() {
        let (mut s, t) = session_with_clip();
        assert_eq!(separate_at(&mut s, t, 3000), 1);
        assert_eq!(clips(&s, t), vec![(1000, 2000, 1000), (3000, 2000, 3000)]);
        assert_eq!(separate_at(&mut s, t, 1000), 0);
        assert_eq!(heal(&mut s, t, Range::new(0, 10_000)), Ok(1));
        assert_eq!(clips(&s, t), vec![(1000, 4000, 1000)]);
    }

    #[test]
    fn clear_slip_and_shuffle() {
        let (mut s, t) = session_with_clip();
        let removed = clear_range(&mut s, t, Range::new(2000, 3000), false);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].start, 0);
        assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (3000, 2000, 3000)]);
        let (mut s, t) = session_with_clip();
        clear_range(&mut s, t, Range::new(2000, 3000), true);
        assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (2000, 2000, 3000)]);
    }

    #[test]
    fn copy_paste_overwrites() {
        let (mut s, t) = session_with_clip();
        let copied = copy_range(&s, t, Range::new(1500, 2500));
        assert_eq!(copied.len(), 1);
        assert_eq!((copied[0].start, copied[0].length, copied[0].source_offset()), (0, 1000, 1500));
        paste(&mut s, t, 4000, &copied, 1000, false).unwrap();
        assert_eq!(clips(&s, t), vec![(1000, 3000, 1000), (4000, 1000, 1500)]);
    }

    #[test]
    fn paste_shuffle_ripples() {
        let (mut s, t) = session_with_clip();
        let copied = copy_range(&s, t, Range::new(1000, 2000));
        paste(&mut s, t, 1000, &copied, 1000, true).unwrap();
        assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (2000, 4000, 1000)]);
    }

    #[test]
    fn insert_silence_and_trim() {
        let (mut s, t) = session_with_clip();
        insert_silence(&mut s, t, Range::new(2000, 2500));
        assert_eq!(clips(&s, t), vec![(1000, 1000, 1000), (2500, 3000, 2000)]);
        let (mut s, t) = session_with_clip();
        trim_to(&mut s, t, Range::new(1500, 2000));
        assert_eq!(clips(&s, t), vec![(1500, 500, 1500)]);
    }

    #[test]
    fn fades_and_crossfades() {
        let (mut s, t) = session_with_clip();
        assert_eq!(create_fades(&mut s, t, Range::new(500, 1500), FadeShape::Linear), 1);
        assert_eq!(s.track(t).unwrap().clips()[0].fade_in.len, 500);
        let (mut s, t) = session_with_clip();
        separate_at(&mut s, t, 3000);
        assert_eq!(create_fades(&mut s, t, Range::new(2900, 3100), FadeShape::EqualPower), 1);
        let c = s.track(t).unwrap().clips();
        assert_eq!(c[0].end(), 3100);
        assert_eq!(c[1].start, 2900);
        assert_eq!(c[0].fade_out.len, 200);
        assert_eq!(c[1].fade_in.len, 200);
        delete_fades(&mut s, t, Range::new(2900, 3100));
        let c = s.track(t).unwrap().clips();
        assert_eq!((c[0].end(), c[1].start), (3000, 3000));
    }

    fn three_clips() -> (Session, TrackId, [ClipId; 3]) {
        let (mut s, t) = session_with_clip();
        let ids = [s.new_clip_id(), s.new_clip_id(), s.new_clip_id()];
        if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
            pl.clips = vec![
                Clip::audio(ids[0], "a", SourceId(500), 0, 0, 1000),
                Clip::audio(ids[1], "b", SourceId(500), 1000, 1000, 2000),
                Clip::audio(ids[2], "c", SourceId(500), 3000, 5000, 1000),
            ];
        }
        (s, t, ids)
    }

    #[test]
    fn shuffle_moves_reorder_clips_and_keep_the_silence() {
        let (mut s, t, [_, b, _]) = three_clips();
        assert_eq!(shuffle_clips(&mut s, &[b], -900, &[]), Ok(1));
        assert_eq!(clips(&s, t), vec![(0, 2000, 1000), (2000, 1000, 0), (5000, 1000, 3000)]);
        let (mut s, t, [a, ..]) = three_clips();
        assert_eq!(shuffle_slot(&s, t, 900, &[a]), 0);
        assert_eq!(shuffle_slot(&s, t, 1100, &[a]), 2000);
        shuffle_clips(&mut s, &[a], 2500, &[]).unwrap();
        assert_eq!(clips(&s, t), vec![(0, 2000, 1000), (2000, 1000, 0), (5000, 1000, 3000)]);
    }

    #[test]
    fn shuffling_onto_an_empty_track_starts_it_at_zero() {
        let (mut s, t, [_, _, c]) = three_clips();
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        shuffle_clips(&mut s, &[c], 40_000, &[(t, other)]).unwrap();
        assert_eq!(clips(&s, other), vec![(0, 1000, 3000)]);
        assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 2000, 1000)]);
    }

    #[test]
    fn shuffle_trims_move_later_clips_and_slip_trims_stop_at_neighbours() {
        let (mut s, t, [a, b, c]) = three_clips();
        trim_clip(&mut s, b, None, Some(2500), true);
        trim_clip(&mut s, b, Some(1500), None, true);
        assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 1000, 1500), (4000, 1000, 3000)]);
        let (mut s, t, _) = three_clips();
        trim_clip(&mut s, a, None, Some(2500), false);
        trim_clip(&mut s, c, Some(2000), None, false);
        assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 2000, 1000), (3000, 3000, 1000)]);
        trim_clip(&mut s, c, None, Some(99_999), false);
        assert_eq!(clips(&s, t)[2], (3000, 9000, 1000));
    }

    #[test]
    fn shuffle_leaves_locked_clips_and_what_follows_them_in_place() {
        let (mut s, t, [a, b, c]) = three_clips();
        s.find_clip_mut(c).unwrap().time_locked = true;
        clear_range(&mut s, t, Range::new(1000, 3000), true);
        assert_eq!(clips(&s, t), vec![(0, 1000, 0), (5000, 1000, 3000)]);
        let (mut s, t, [a2, ..]) = three_clips();
        s.find_clip_mut(c).unwrap().edit_locked = true;
        assert_eq!(shuffle_room(&s, t, 0), 2000);
        assert_eq!(make_room(&mut s, t, 0, 2500), Err(NO_ROOM));
        assert_eq!(make_room(&mut s, t, 0, 2000), Ok(()));
        assert_eq!(clips(&s, t), vec![(2000, 1000, 0), (3000, 2000, 1000), (5000, 1000, 3000)]);
        assert_eq!(shuffle_clips(&mut s, &[a2], 2500, &[]), Ok(1));
        assert_eq!(clips(&s, t)[2], (5000, 1000, 3000));
        let (mut s, t, _) = three_clips();
        s.find_clip_mut(c).unwrap().time_locked = true;
        trim_clip(&mut s, b, None, Some(9000), true);
        assert_eq!(clips(&s, t), vec![(0, 1000, 0), (1000, 4000, 1000), (5000, 1000, 3000)]);
        assert_eq!(shuffle_slot(&s, t, 4000, &[a]), 4000);
    }

    #[test]
    fn multi_track_moves_keep_the_tracks_apart() {
        let (mut s, t1, [a, ..]) = three_clips();
        let t2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t3 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let m = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let d = s.new_clip_id();
        s.track_mut(t2).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(d, "d", SourceId(500), 0, 0, 500));
        let dest = destinations(&s, &[a, d], t1, t2);
        assert_eq!(dest, Some(vec![(t1, t2), (t2, t3)]));
        assert_eq!(destinations(&s, &[a, d], t1, m), None);
        assert_eq!(destinations(&s, &[a], t1, m), None);
        assert_eq!(move_clips(&mut s, &[a, d], 0, &dest.unwrap()), 2);
        assert_eq!(clips(&s, t2), vec![(0, 1000, 0)]);
        assert_eq!(clips(&s, t3), vec![(0, 500, 0)]);
    }

    #[test]
    fn grid_moves_snap_the_clip_start_or_keep_its_offset() {
        let (s, t) = session_with_clip();
        let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
        let c = s.track(t).unwrap().clips()[0].clone();
        assert_eq!(c.start + grid_delta(&s, &c, step + 200, false), step);
        assert_eq!(c.start + grid_delta(&s, &c, step + 200, true), step + 1000);
        assert_eq!(grid_delta(&s, &c, step / 3, true), 0);
    }

    #[test]
    fn moves_overwrite_and_respect_locks() {
        let (mut s, t) = session_with_clip();
        let id = s.track(t).unwrap().clips()[0].id;
        assert_eq!(move_clips(&mut s, &[id], 500, &[]), 1);
        assert_eq!(clips(&s, t), vec![(1500, 4000, 1000)]);
        s.find_clip_mut(id).unwrap().time_locked = true;
        assert_eq!(move_clips(&mut s, &[id], 500, &[]), 0);
    }
    /// A locked clip is protected material: placing, moving or copying another clip over it must
    /// leave its range and content as they were. Each case runs on a fresh session and records
    /// what the command returned; every violation is collected so one run shows them all.
    #[test]
    fn placement_over_a_locked_destination_leaves_it_untouched() {
        // A locked clip [1000, 5000) reading the source from offset 1000, and a free clip [6000, 7000).
        fn setup(edit_lock: bool) -> (Session, TrackId, ClipId, ClipId, ClipId) {
            let (mut s, t) = session_with_clip();
            let locked_id = s.track(t).unwrap().clips()[0].id;
            let (a, b) = (s.new_clip_id(), s.new_clip_id());
            if let Some(pl) = s.track_mut(t).and_then(|t| t.playlist_mut()) {
                pl.clips.push(Clip::audio(a, "m", SourceId(500), 0, 6000, 1000));
                pl.clips.push(Clip::audio(b, "n", SourceId(500), 0, 8000, 1000));
                pl.sort();
            }
            let c = s.find_clip_mut(locked_id).unwrap();
            if edit_lock {
                c.edit_locked = true;
            } else {
                c.time_locked = true;
            }
            (s, t, locked_id, a, b)
        }
        let intact =
            |s: &Session, t: TrackId| s.track(t).unwrap().clips().iter().any(|c| (c.start, c.length, c.source_offset()) == (1000, 4000, 1000));
        let mut report = Vec::new();
        for edit_lock in [false, true] {
            let kind = if edit_lock { "edit-locked" } else { "time-locked" };
            // Move: the free clip lands over the tail of the locked one ([4000, 5000)).
            let (mut s, t, _, a, _) = setup(edit_lock);
            let r = move_clips(&mut s, &[a], -2000, &[]);
            report.push(format!("{kind} move: returned {r}, clips {:?}, locked intact {}", clips(&s, t), intact(&s, t)));
            // Move over the head of the locked clip, from the left ([0, 2000) onto [1000, ...)).
            let (mut s, t, _, a, _) = setup(edit_lock);
            let r = move_clips(&mut s, &[a], -5500, &[]);
            report.push(format!("{kind} move over head: returned {r}, clips {:?}, locked intact {}", clips(&s, t), intact(&s, t)));
            // Copy: a clone of the free clip placed (as edit.copy_clips does) over the middle.
            let (mut s, t, _, a, _) = setup(edit_lock);
            let mut copy = s.find_clip(a).unwrap().1.clone();
            copy.id = s.new_clip_id();
            copy.start = 2000;
            place_clip(&mut s, t, copy);
            report.push(format!("{kind} copy (place_clip): clips {:?}, locked intact {}", clips(&s, t), intact(&s, t)));
            // Paste over it.
            let (mut s, t, _, a, _) = setup(edit_lock);
            let src = s.find_clip(a).unwrap().1.clone();
            let r = paste(&mut s, t, 4500, &[Clip { start: 0, ..src }], 1000, false);
            report.push(format!("{kind} paste: returned {r:?}, clips {:?}, locked intact {}", clips(&s, t), intact(&s, t)));
            // Multi-clip move: both free clips shift left together, the first over the locked tail.
            let (mut s, t, _, a, b) = setup(edit_lock);
            let r = move_clips(&mut s, &[a, b], -2500, &[]);
            report.push(format!("{kind} multi move: returned {r}, clips {:?}, locked intact {}", clips(&s, t), intact(&s, t)));
        }
        let violated = report.iter().any(|l| l.ends_with("locked intact false"));
        for l in &report {
            eprintln!("{l}");
        }
        assert!(
            !violated,
            "a locked destination clip was cut or removed:
{}",
            report.join(
                "
"
            )
        );
    }
}
