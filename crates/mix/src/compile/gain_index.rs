//! Group indexes for every mixer gain lane and clip gain envelope a plan reads (ADR 0058, decision 2
//! and decision 16, slice G1a): counted in [`super::measure`] before anything is allocated, built off
//! the audio thread after the plan is admitted, and held in the plan. The indexes change the cost of
//! crossing a group of breakpoints sharing a time, never a value.
//!
//! From slice G1 the fader stage reads the lane indexes through [`TrackGain`]: each track's Volume
//! and trim lanes and its VCA, resolved once per plan against the plan's own session (by the lane's
//! position in its track's `automation` and the VCA's track index), so the audio thread looks a
//! strip's lanes up by its track index and never searches. The active plan holds the table beside its
//! session and the two are swapped together at adoption. Clip envelope indexes are read from G3 on.

use super::mute_lanes::{MergedMute, MuteLanes};
use super::*;
use transit_model::gain_lane::{fill_group_index, group_index_bytes};
use transit_model::{AutomationLane, ClipId};

/// What a group index belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexOwner {
    /// The lane at this position in its track's `automation`.
    Lane(usize),
    /// This clip's gain envelope.
    Envelope(ClipId),
}

/// One index: its owner and its place in [`GainIndexes::data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IndexEntry {
    pub(crate) track: TrackId,
    pub(crate) owner: IndexOwner,
    pub(crate) start: usize,
    pub(crate) len: usize,
}

/// A mixer gain lane a fader reads, resolved against the plan's session: its position in its track's
/// `automation`, and its group index's place in [`GainIndexes::data`] (`None` when the lane has no
/// index, which changes the cost of crossing a group, never a value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LaneIx {
    pub(crate) lane: usize,
    pub(crate) index: Option<(usize, usize)>,
}

/// What one track's gain path reads (ADR 0058, decisions 4, 6, 10 and 11): the track's Volume lane and
/// trim lane, its Mute lane, its two Pan lanes and each send's SendLevel, SendPan and SendMute lanes
/// when each has points (the first lane of each, as `Track::lane` finds it), the index of its VCA
/// track in the plan's session, and whether implied solo hears it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TrackGain {
    pub(crate) volume: Option<LaneIx>,
    pub(crate) trim: Option<LaneIx>,
    pub(crate) vca: Option<usize>,
    pub(crate) mute: Option<LaneIx>,
    /// The Mute lanes that reach the track, merged, when any is not its own (#818): the gate reads it
    /// in place of [`Self::mute`].
    pub(crate) merged_mute: Option<MergedMute>,
    pub(crate) pan: [Option<LaneIx>; 2],
    pub(crate) sends: [SendLanes; SEND_SLOTS],
    /// Implied solo (ADR 0058 decision 6, amended 2026-12-10 for #658 and 2026-12-13 for #818): the
    /// track sits inside an active soloed routing folder, is on an active soloed VCA, or lies on the downstream audio path of an
    /// active soloed track or of such a folder's or VCA's member, or is solo-safe, sits inside an active
    /// solo-safe folder, or lies on the output path of such a track (amended 2026-12-22), so solo does
    /// not close its gate. The fader's gate reads it; see [`implied_solo`] for the rule.
    pub(crate) implied_solo: bool,
    /// The track sits inside a muted routing folder, by the folder's own Mute or its active VCA's
    /// (`Session::inside_muted_folder`): its gate is closed whatever its routing, its Solo and its
    /// solo-safe (ADR 0058 decision 6, amended 2026-12-22).
    pub(crate) folder_muted: bool,
}

/// One send's resolved lanes (ADR 0058, decision 11).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SendLanes {
    pub(crate) level: Option<LaneIx>,
    pub(crate) pan: Option<LaneIx>,
    pub(crate) mute: Option<LaneIx>,
}

/// Every group index of a plan, in one table (one `u32` per point, offsets within each lane), and
/// each track's resolved fader lanes, by the track's index in the plan's session.
#[derive(Debug, Default)]
pub(crate) struct GainIndexes {
    pub(crate) data: Box<[u32]>,
    pub(crate) entries: Box<[IndexEntry]>,
    pub(crate) tracks: Box<[TrackGain]>,
    /// The merged Mute lanes [`TrackGain::merged_mute`] names.
    pub(crate) mutes: MuteLanes,
    /// The generation of the plan the table belongs to (0 before the first plan): a strip's hand ramps
    /// (ADR 0058, decision 7) look for a changed target only when it differs from the one they last
    /// rendered with, since every published snapshot is compiled into a plan of its own.
    pub(crate) snapshot: u64,
}

impl GainIndexes {
    fn find(&self, track: TrackId, owner: IndexOwner) -> Option<&[u32]> {
        let e = self.entries.iter().find(|e| e.track == track && e.owner == owner)?;
        self.data.get(e.start..e.start.checked_add(e.len)?)
    }

    /// The index of the lane at `lane` in `track`'s automation.
    #[cfg_attr(not(test), allow(dead_code))] // Read from slice G1 on (ADR 0058).
    pub(crate) fn lane(&self, track: TrackId, lane: usize) -> Option<&[u32]> {
        self.find(track, IndexOwner::Lane(lane))
    }

    /// The fader lanes of the track at `track` in the plan's session (`None` past the table: the
    /// reader then finds the lanes itself, without an index).
    pub(crate) fn track(&self, track: usize) -> Option<&TrackGain> {
        self.tracks.get(track)
    }

    /// The group index of a resolved lane.
    pub(crate) fn index(&self, lane: &LaneIx) -> Option<&[u32]> {
        let (start, len) = lane.index?;
        self.data.get(start..start.checked_add(len)?)
    }

    /// The index of `clip`'s gain envelope on `track`.
    #[cfg_attr(not(test), allow(dead_code))] // Read from slice G3 on (ADR 0058).
    pub(crate) fn envelope(&self, track: TrackId, clip: ClipId) -> Option<&[u32]> {
        self.find(track, IndexOwner::Envelope(clip))
    }
}

/// The lanes of `t` that get an index: every mixer gain lane with points.
fn lanes(t: &Track) -> impl Iterator<Item = (usize, &AutomationLane)> {
    t.automation.iter().enumerate().filter(|(_, l)| l.param.is_mixer_gain() && !l.points.is_empty())
}

/// The clip envelopes of `t` that get an index: every audio clip's non-empty envelope on an audio track
/// (the clips the mixer renders).
fn envelopes(t: &Track) -> impl Iterator<Item = &Clip> {
    let audio = t.kind == TrackKind::Audio;
    t.clips().iter().filter(move |c| audio && c.is_audio() && !c.gain_env.is_empty())
}

fn too_many(what: &'static str, need: usize) -> CompileError {
    CompileError::ResourceLimit { what, need, limit: usize::try_from(u64::from(u32::MAX) + 1).unwrap_or(usize::MAX) }
}

fn overflow() -> CompileError {
    CompileError::ResourceLimit { what: "prepared_bytes", need: usize::MAX, limit: usize::MAX }
}

/// The bytes `s`'s group indexes take (the table and its entries), with checked arithmetic.
/// Allocates nothing. A lane or envelope with more points than a `u32` can index refuses the plan.
pub(super) fn bytes(s: &Session) -> Result<usize, CompileError> {
    let mut points = 0usize;
    let mut entries = 0usize;
    let mut count = |n: usize| -> Result<(), CompileError> {
        group_index_bytes(n).ok_or_else(|| too_many("gain_index_points", n))?;
        points = points.checked_add(n).ok_or_else(overflow)?;
        entries = entries.checked_add(1).ok_or_else(overflow)?;
        Ok(())
    };
    for t in &s.tracks {
        for (_, l) in lanes(t) {
            count(l.points.len())?;
        }
        for c in envelopes(t) {
            count(c.gain_env.len())?;
        }
    }
    let table = points.checked_mul(size_of::<u32>()).ok_or_else(overflow)?;
    entries.checked_mul(size_of::<IndexEntry>()).and_then(|e| e.checked_add(table)).ok_or_else(overflow)
}

/// The bytes of the per-track fader table ([`TrackGain`], one per track) and the shared header the
/// active plan holds the indexes in, with checked arithmetic. Allocates nothing.
pub(super) fn track_bytes(s: &Session) -> Result<usize, CompileError> {
    s.tracks.len().checked_mul(size_of::<TrackGain>()).and_then(|b| b.checked_add(2 * size_of::<usize>())).ok_or_else(overflow)
}

/// The position of `t`'s first lane that `is` picks, when that lane has points (as the mixer's readers
/// find it: `Track::lane` takes the first, and an empty lane does not rule).
fn first_lane(t: &Track, is: impl Fn(&AutoParam) -> bool) -> Option<usize> {
    let i = t.automation.iter().position(|l| is(&l.param))?;
    t.automation.get(i).filter(|l| !l.points.is_empty()).map(|_| i)
}

/// Builds `s`'s group indexes. Call only after [`bytes`] (through `measure`) admitted them: the two
/// walk the same lanes and envelopes, so what is allocated is at most what was counted. A clip envelope
/// that is not sorted by time (a file can hold one; `Session::sanitize` sorts lanes, not envelopes) gets
/// no index rather than a meaningless one: the plan still compiles and plays exactly as before.
pub(super) fn build(s: &Session) -> GainIndexes {
    let total: usize =
        s.tracks.iter().map(|t| lanes(t).map(|(_, l)| l.points.len()).sum::<usize>() + envelopes(t).map(|c| c.gain_env.len()).sum::<usize>()).sum();
    let mut data = vec![0u32; total];
    let mut entries = Vec::with_capacity(s.tracks.iter().map(|t| lanes(t).count() + envelopes(t).count()).sum());
    let mut tracks = Vec::with_capacity(s.tracks.len());
    let mut start = 0usize;
    let implied = implied_solo(s);
    let (mutes, merged) = super::mute_lanes::build(s);
    for (ti, t) in s.tracks.iter().enumerate() {
        let first_entry = entries.len();
        for (i, l) in lanes(t) {
            if data.get_mut(start..).is_some_and(|out| fill_group_index(&l.points, out)) {
                entries.push(IndexEntry { track: t.id, owner: IndexOwner::Lane(i), start, len: l.points.len() });
                start += l.points.len();
            }
        }
        for c in envelopes(t) {
            if data.get_mut(start..).is_some_and(|out| fill_group_index(&c.gain_env, out)) {
                entries.push(IndexEntry { track: t.id, owner: IndexOwner::Envelope(c.id), start, len: c.gain_env.len() });
                start += c.gain_env.len();
            }
        }
        let resolve = |lane: usize| LaneIx {
            lane,
            index: entries.get(first_entry..).unwrap_or_default().iter().find(|e| e.owner == IndexOwner::Lane(lane)).map(|e| (e.start, e.len)),
        };
        // Only an active VCA controls its members (ADR 0058 decision 6, amended 2026-12-14): an
        // inactive one adds no level and no mute; its assignment stays in the session.
        let vca = t.mixer.vca.and_then(|vid| s.tracks.iter().position(|x| x.id.0 == vid && x.kind == TrackKind::Vca && !x.inactive));
        let of = |param: AutoParam| first_lane(t, |p| *p == param).map(resolve);
        let mut sends = [SendLanes::default(); SEND_SLOTS];
        for (i, x) in sends.iter_mut().enumerate() {
            let i = u8::try_from(i).unwrap_or(u8::MAX);
            *x = SendLanes { level: of(AutoParam::SendLevel(i)), pan: of(AutoParam::SendPan(i)), mute: of(AutoParam::SendMute(i)) };
        }
        tracks.push(TrackGain {
            volume: of(AutoParam::Volume),
            trim: first_lane(t, AutoParam::is_trim_lane).map(resolve),
            vca,
            mute: of(AutoParam::Mute),
            merged_mute: merged.get(ti).copied().flatten(),
            pan: [of(AutoParam::Pan(0)), of(AutoParam::Pan(1))],
            sends,
            implied_solo: implied.get(ti).copied().unwrap_or(false),
            folder_muted: s.inside_muted_folder(t),
        });
    }
    GainIndexes { data: data.into_boxed_slice(), entries: entries.into_boxed_slice(), tracks: tracks.into_boxed_slice(), mutes, snapshot: 0 }
}

/// Per track of `s`: whether implied solo hears it. The solo rule (ADR 0058 decision 6, as amended
/// 2026-12-10 for #658 and 2026-12-13 for #818): while any active track is soloed, a strip is heard
/// when it is soloed, is solo-safe, sits inside an active soloed routing folder (a group or a rack,
/// at any depth: `Session::inside_soloed_folder`), is assigned to an active soloed VCA Master (one
/// level: `Session::on_soloed_vca`; a group on such a VCA is soloed by it), or lies on the
/// downstream audio path of an active track that is soloed, inside such a folder or on such a VCA:
/// every aux and routing folder that track's
/// audio reaches by its output and its sends (pre- and post-fader), through bus inputs, at any
/// depth, as the render plays it (`RouteGraph::downstream`: keys and MIDI routes carry no audio,
/// loop edges the render drops are skipped, the walk ends at an inactive track). Every other strip
/// is soloed out. A folder's solo opens the tracks inside it because they are its members; an aux
/// has sources, not members, so implied solo runs downstream only from an aux: a soloed aux does
/// not open its sources. A solo-safe track is protected from the solo of another (the maintainer's
/// ruling of 2026-12-22), so the strips its main output runs through stay open for it
/// (`RouteGraph::output_path`: every aux and routing folder on the way to the main mix, no send, no
/// instrument output); every other source of those strips has its own gate, so nothing else is heard
/// through them. A solo-safe group or rack protects every track inside it the same way, while it is
/// active and at any depth (`Session::inside_solo_safe_folder`). Solo-safe solos nothing, a solo-safe
/// aux opens no source, and no send inherits it: a return keeps its own solo-safe. A mute beats solo
/// and solo-safe (the gate closes on a mute whatever this says). No member's own solo is read or written for this.
///
/// Computed once per plan on the control thread, from the plan's own session, and read per block
/// from [`TrackGain`]; the audio thread never walks the graph.
pub(crate) fn implied_solo(s: &Session) -> Vec<bool> {
    let active_solo = |i: usize| s.tracks.get(i).is_some_and(|t| t.mixer.solo && !t.inactive);
    if !s.tracks.iter().enumerate().any(|(i, _)| active_solo(i)) {
        return vec![false; s.tracks.len()];
    }
    let inside: Vec<bool> = s.tracks.iter().map(|t| !t.inactive && (s.inside_soloed_folder(t) || s.on_soloed_vca(t))).collect();
    let from = |i: usize| active_solo(i) || inside.get(i).copied().unwrap_or(false);
    let active = |i: usize| s.tracks.get(i).is_some_and(|t| !t.inactive);
    let graph = s.route_graph();
    let mut heard = graph.downstream(from, active);
    let protected: Vec<bool> = s.tracks.iter().map(|t| !t.inactive && (t.mixer.solo_safe || s.inside_solo_safe_folder(t))).collect();
    let safe_path = graph.output_path(|i| protected.get(i).copied().unwrap_or(false), active);
    for (((h, i), p), path) in heard.iter_mut().zip(&inside).zip(&protected).zip(&safe_path) {
        *h |= *i || *p || *path;
    }
    heard
}

#[cfg(test)]
#[path = "gain_index_tests.rs"]
mod tests;
