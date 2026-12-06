//! One take number per recording pass (ADR 0039, amendment of 2026-12-06, section B).
//!
//! A pass is prepared before anything is placed: every accepted audio and MIDI piece with its
//! track, its final timeline range and its original lap index, and every MIDI merge destination
//! ([`Description`]). [`number`] is a pure function of the session before placement and that
//! description: lap `k` of the pass gets `first + k` on every track, so tracks recorded together
//! carry one number for one performance. Live placement, audio recovery, MIDI recovery and Slice to
//! MIDI all number through it.

use transit_model::{ClipId, Session, TrackId};
use transit_time::Range;

/// The reason a pass is kept but not placed when its numbers would pass `u32::MAX` (B.4).
pub const EXHAUSTED: &str = "take numbers are exhausted";

/// What the status line and the log say when a pass is kept but not placed (A.4).
pub fn refused_note(reason: &str) -> String {
    format!("Recording kept but not placed: {reason}")
}

/// One new clip of a pass, as it will be placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub track: TrackId,
    /// Where the clip lies on the timeline once placed (punch applied).
    pub range: Range,
    /// The lap it was cut from ([`crate::take_laps::Lap::index`]; 0 for a pass not cut into laps).
    pub lap: i64,
}

/// A prepared pass: everything it will place, before any of it is placed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Description {
    pub pieces: Vec<Piece>,
    /// MIDI overdubs: the new material joins this existing clip on the track (no new take).
    pub merges: Vec<(TrackId, ClipId)>,
    /// Tracks whose takes cover active material: that material is the baseline take, whether the
    /// placement keeps it on a copy of the playlist (Stop) or not (crash recovery, whose playlists
    /// are not copied; B.5: recovery numbers as Stop does).
    pub preserving: Vec<TrackId>,
}

impl Description {
    /// Both descriptions as one pass.
    pub fn join(mut self, other: Description) -> Description {
        self.pieces.extend(other.pieces);
        self.merges.extend(other.merges);
        self.preserving.extend(other.preserving);
        self
    }

    /// The tracks with new pieces, in pass order.
    fn tracks(&self) -> Vec<TrackId> {
        let mut out: Vec<TrackId> = Vec::new();
        for p in &self.pieces {
            if !out.contains(&p.track) {
                out.push(p.track);
            }
        }
        out
    }
}

/// The numbers of a prepared pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Numbers {
    /// The number of lap 0; `None` for a first recording over nothing (no stack, no number).
    pub first: Option<u32>,
    /// The number each preserving track gives the unnumbered active material it covers.
    pub baselines: Vec<(TrackId, u32)>,
}

impl Numbers {
    /// The number of lap `lap`'s new clips. [`number`] checked the whole range, so this never
    /// wraps; a lap outside it gets none.
    pub fn take(&self, lap: i64) -> Option<u32> {
        let first = self.first?;
        first.checked_add(u32::try_from(lap).ok()?)
    }

    /// The baseline number of `track`'s covered material, if it has unnumbered material there.
    pub fn baseline(&self, track: TrackId) -> Option<u32> {
        self.baselines.iter().find(|(t, _)| *t == track).map(|(_, n)| *n)
    }
}

/// The take numbers already on `track` within `coverage`: explicit numbers of clips there, and the
/// derived numbers of unnumbered takes of stacks that overlap it (as [`super::materialize`] would
/// write them before the clips move). Also returns whether active material there is unnumbered
/// and in no stack (a take only once this pass keeps it as the previous take).
fn identities(track: &transit_model::Track, coverage: &[Range]) -> (Vec<u32>, bool) {
    let over = |r: Range| coverage.iter().any(|c| c.overlaps(&r));
    let stacks = track.take_stacks();
    let mut used = Vec::new();
    let mut stacked: Vec<ClipId> = Vec::new();
    for st in stacks.iter().filter(|st| over(st.range)) {
        for take in &st.takes {
            for (pl, id) in &take.clips {
                stacked.push(*id);
                if track.playlists.get(*pl).and_then(|p| p.clip(*id)).is_some_and(|c| over(c.range())) {
                    used.push(take.number);
                }
            }
        }
    }
    used.extend(track.playlists.iter().flat_map(|p| p.clips.iter()).filter(|c| over(c.range())).filter_map(|c| c.take));
    let bare = track.clips().iter().any(|c| c.take.is_none() && over(c.range()) && !stacked.contains(&c.id));
    (used, bare)
}

/// Number a prepared pass from the session before it is placed (B.3, B.4).
///
/// Each track's coverage is the union of its new pieces' ranges. Unnumbered active material a
/// preserving track covers becomes the baseline take: the lowest positive number its coverage does
/// not use yet. H is the highest existing or baseline number in any track's coverage (0 when
/// none); lap `k` gets `H + 1 + k`. A pass with every piece on lap 0, one piece per track and no
/// take or baseline material under any of them numbers nothing. MIDI merges make no new take and
/// take no part. Refused with [`EXHAUSTED`] when a number would pass `u32::MAX`.
pub fn number(s: &Session, d: &Description) -> Result<Numbers, String> {
    let tracks = d.tracks();
    let mut high: u32 = 0;
    let mut existing = false;
    let mut baselines = Vec::new();
    for id in &tracks {
        let Some(track) = s.track(*id) else { continue };
        let coverage: Vec<Range> = d.pieces.iter().filter(|p| p.track == *id && !p.range.is_empty()).map(|p| p.range).collect();
        let (used, bare) = identities(track, &coverage);
        if let Some(max) = used.iter().copied().max() {
            existing = true;
            high = high.max(max);
        }
        if bare && d.preserving.contains(id) {
            // The lowest positive number the coverage does not use (`number_covered`'s rule).
            let free = (1..=u32::MAX).find(|n| !used.contains(n)).ok_or_else(|| EXHAUSTED.to_string())?;
            baselines.push((*id, free));
            existing = true;
            high = high.max(free);
        }
    }
    let one_each = tracks.iter().all(|t| d.pieces.iter().filter(|p| p.track == *t).count() == 1);
    if d.pieces.iter().all(|p| p.lap == 0) && one_each && !existing {
        return Ok(Numbers { first: None, baselines });
    }
    let first = high.checked_add(1).ok_or_else(|| EXHAUSTED.to_string())?;
    for p in &d.pieces {
        let lap = u32::try_from(p.lap).map_err(|_| EXHAUSTED.to_string())?;
        first.checked_add(lap).ok_or_else(|| EXHAUSTED.to_string())?;
    }
    Ok(Numbers { first: Some(first), baselines })
}

/// How many takes a pass placed: the distinct original lap indices of its newly placed take
/// clips (B.7). A successful unnumbered lap-0 placement counts one; nothing placed counts zero.
pub fn takes_placed(laps: impl IntoIterator<Item = i64>) -> usize {
    let mut seen: Vec<i64> = laps.into_iter().collect();
    seen.sort_unstable();
    seen.dedup();
    seen.len()
}
