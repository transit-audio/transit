//! Where the write pass puts a point of a lane the mix stamps (ADR 0058, amendment 2026-12-10,
//! #614, section P.8).
//!
//! The lanes installment A1 moved (Volume, the trim lane, Mute; `transit_mix::StampLane`) are not
//! given a position by the interface while a Player is open. Every point of such a lane is written
//! at a report of the mix, never at a guessed position. Rules:
//!
//! - **Naming.** Each snapshot the pass publishes names every stamped lane the pass writes, every
//!   lane with a point still waiting for its report, and every released Touch lane closing its run
//!   (`Engine::set_writing`). A new step number (a publication) is given only when a named lane's
//!   value changed since its last naming or the set of names changed: a still hand publishes
//!   nothing.
//! - **Applied.** At the first sample the mix renders under a new step, every named lane reports
//!   its read position. A lane's report for step `s` writes its newest pending value from `s` or
//!   earlier there (the older ones were replaced before they rendered); with nothing pending it
//!   marks how far the lane's hold ran (a held control writes the point). A report of another lane
//!   never touches this lane's points.
//! - **Glides and holds.** A move's fader glide (decision 7) is written as heard, both ends at real
//!   reports: the move's report writes the value the glide starts from (after a hold, the old value:
//!   the hold ends there) and the mix's GlideEnd report writes the new value where the glide landed.
//!   A new move before it lands starts from where the glide stood (its report says) and no stale
//!   end is written. A hold also closes at the lane's End report where a loop wrap or a Locate
//!   reached its stage (the run then starts again at its Start report, as far as a running glide had
//!   taken it), and at its End report at Stop. A move the stage applied at once (no glide) closes
//!   the hold at the sample before its report.
//! - **Touch release.** A released Touch lane stays named until its own report of the release step
//!   or a later one; that report writes the run's last point whatever the value (the hold ends
//!   there). Touched again before it rendered, the release was never heard and the new touch goes
//!   on.
//! - **Trust.** After the ring dropped a report, no lane's remembered value is written (End, Start,
//!   GlideEnd, a hold mark) until its next report of a step that moved it: a dropped report can
//!   hide a value, and a stale one is never written.
//! - **Dropped.** A report the mix's ring could not hold is never written; the first drop in a pass
//!   puts "Some automation points could not be written" on the status line, once (limit L9).
//! - **Tempo.** A report belongs to its snapshot's tempo map. If the document's map has changed
//!   since (a tempo edit while writing), the point on a bar-timebase track is moved by the same
//!   retime the edit applied to the lane's points (`retime::Conversion`, the old map's tick at the
//!   new map's sample); a samples-timebase track's point keeps its sample. The runs of a
//!   bar-timebase track follow the edit too ([`follow_tempo`]): where each lane's run last wrote,
//!   where its hold ran to and the spans it wrote are moved by the same retime, so a run goes on
//!   across the edit in beats (the mix reports no jump at a bar-timebase strip's re-anchor: its
//!   reads run on in beats, P.7) and clears exactly what it ran over.
//! - **The floor** (decided by the maintainer 2026-12-12, "Keep old automation"; ADR 0072 section
//!   4.2): the pass starts at the heard position where it began, with the render ordinal of that
//!   heard sample, read from one record ([`StudioApp::pass_floor`]). A report whose ordinal lies
//!   below it (or that the mix flags so) is not written, and no point is written at the pass start:
//!   before a lane's first written point the lane keeps its existing automation (what was heard
//!   there). Every other report is written where it falls, after a wrap or a Locate too. Without a
//!   heard position the floor is ordinal 0, the first sample rendered since Play.
//! - **Lead-in crossing.** A lane whose first reports lay below the floor begins its run at the
//!   mix's Start report of its read at the floor's ordinal.
//! - **Runs.** A lane's run breaks only where the mix says its reads jumped (End, Start), where a
//!   report carries another run identity than the lane's last one (ADR 0073 rule 3.10 as amended,
//!   item 5: the mix changes it at every cut and after a report it could not deliver, so a lost End
//!   or Start never lets a later point clear across the gap) and at a Touch release; nothing is
//!   inferred from positions. A lane released again before its first
//!   release's report closes each run at its own release report, in order.
//! - **Stop.** A stopped pass waits for the reports of what the mix played before the Stop reached
//!   it: until the mix's Stopped report under a step of this pass, or for at most
//!   [`STOP_WAIT_FRAMES`] frames. Playback that starts again before the pass has ended writes
//!   nothing into it: what the mix reports after the Stopped report is not the pass's.
//!
//! With no Player (the simulated clock, which renders nothing) the pass stamps these lanes as it
//! stamps every other lane: at the transport position of the step.

use super::*;
use std::collections::HashSet;
use std::sync::Arc;
use transit_mix::{Stage, StampKind, StampLane, WriteStamp};
use transit_time::TempoMap;

/// The pass's status line when its ring dropped a report (P.8, L9).
pub(crate) const DROPPED_NOTE: &str = "Some automation points could not be written";

/// The pass's status line when the mix omitted a stretch it could not prove was heard (#614, the
/// bounded C3 design; the maintainer's concession of 2026-12-14), one line per reason, each said
/// once per pass. A warning in the words of docs/design/language "Warnings and errors" (the message
/// in `text`, no color); the status line has no severity, so it reads as `DROPPED_NOTE` does.
/// Never said for a proven discard (output a Stop or Locate discarded is correctly unwritten).
pub(crate) const UNSETTLED_NOTE: &str = "Some automation was not written while the signal path changed; the earlier automation there was kept";
pub(crate) const UNROUTED_NOTE: &str = "Automation is not written on a track whose output does not reach Main; its earlier automation was kept";
pub(crate) const UNCONFIRMED_NOTE: &str =
    "Some automation could not be confirmed as heard and was not written; the earlier automation there was kept";

/// The most frames a stopped pass waits for the reports of the blocks played before the Stop
/// reached the mix (one audio callback and a frame, normally; the mix's Stopped report ends the
/// wait as soon as they are all in).
pub(crate) const STOP_WAIT_FRAMES: u32 = 15;

type Key = (TrackId, String);

/// The identity of the one lane point an application may produce (#614 paths, design a.1 and b.5):
/// exactly `PointId = (play, stage, lane, r)` of the application every report names
/// (`WriteStamp::app`), on its track (lanes are kept per track). The evidence block the report was
/// made from (`AppId::ev`) is not part of it: two confirmations of one application are one point,
/// and an application read again (a stage offset increase rereads a source ordinal) has another
/// `r`, so it is another point. Neither the run nor the position is part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PointId {
    track: TrackId,
    play: u64,
    stage: Stage,
    lane: StampLane,
    r: i64,
}

impl PointId {
    fn of(x: &WriteStamp) -> PointId {
        PointId { track: x.track, play: x.app.play, stage: x.app.stage, lane: x.app.lane, r: x.app.r }
    }

    /// The play it belongs to (tests).
    #[cfg(test)]
    pub(crate) fn play(&self) -> u64 {
        self.play
    }

    /// Its track, lane and application render ordinal (tests).
    #[cfg(test)]
    pub(crate) fn at(&self) -> (TrackId, StampLane, i64) {
        (self.track, self.lane, self.r)
    }
}

/// One point waiting for the mix's report.
#[derive(Debug, Clone)]
struct Pending {
    serial: u64,
    key: Key,
    value: f32,
    /// The control was held at the step (a held control writes even when still).
    held: bool,
    /// The lane was still at a step before this move: its hold closes just before the report.
    after_hold: bool,
    /// The tempo map of the snapshot that carries the step.
    tempo: Arc<TempoMap>,
    /// The grab the step was taken under (the grab rule, [`super::grab`]).
    grab: Option<(u64, f32)>,
}

/// A lane the pass names.
#[derive(Debug, Clone)]
struct Named {
    stamp: StampLane,
    /// The value its last naming carried.
    value: f32,
    /// Its control was held at the last step.
    held: bool,
}

/// The stamping state of a write pass.
#[derive(Debug, Default)]
pub(crate) struct Stamps {
    /// The last step number given (never reset, so a late report of an earlier pass matches
    /// nothing).
    serial: u64,
    /// The first step number of the running pass.
    first: Option<u64>,
    pending: Vec<Pending>,
    /// The stamped lanes the pass writes.
    named: HashMap<Key, Named>,
    /// Every stamped lane the pass has named, by the mix's name for it.
    lanes: HashMap<(TrackId, StampLane), (Key, Lane)>,
    /// The names the last publication carried.
    published: Vec<(TrackId, Vec<AutoParam>)>,
    /// Per lane: the value in force at its last report.
    in_force: HashMap<Key, f32>,
    /// Lanes a step found still since their last naming (a hold is running).
    still: HashSet<Key>,
    /// Released Touch lanes, by the step that released them: each stays named until its own report
    /// of that step or a later one closes its run.
    release_after: HashMap<Key, u64>,
    /// Released Touch lanes still named, and those released at this step.
    releasing: HashMap<Key, StampLane>,
    closing: Vec<(Key, StampLane)>,
    /// Lanes touched again and released again before their first release's report: the second
    /// release's step, which closes the run after it (review 4, N10); and those released so at this
    /// step.
    release_next: HashMap<Key, u64>,
    reclosing: Vec<Key>,
    /// The document's tempo map the runs' positions are in ([`follow_tempo`]).
    run_map: Option<Arc<TempoMap>>,
    /// Lanes whose fader glide from a move is running: the move's step (its GlideEnd report writes
    /// the new value where the glide landed).
    gliding: HashMap<Key, u64>,
    /// Lanes whose value in force is known from a report since the ring last dropped one (a dropped
    /// report can hide a value: no point is written from a lane's remembered value until its next
    /// report of a step that moved it).
    trusted: HashSet<Key>,
    /// The ring's dropped count when the reports were last taken.
    dropped_seen: u64,
    /// The pass start, while a pass runs: the heard position where it began (ADR 0072 section 4.2).
    start: Option<Samples>,
    /// The pass's floor: the render ordinal of the heard sample at the start (0 without one, the
    /// first sample rendered since Play). A report whose ordinal lies below it is not written.
    floor: i64,
    /// The ring's dropped count when the pass began, and whether the pass said so.
    dropped_at_start: u64,
    said: bool,
    /// The mix's omission counts when the pass began, and which reasons the pass has said.
    omissions_at_start: transit_mix::WriteOmissions,
    said_omission: [bool; 3],
    /// The mix reported its stop under a step of this pass.
    stopped: bool,
    /// Once the pass has stopped, the frames it may still wait for reports.
    waiting: Option<u32>,
    tempo: Option<Arc<TempoMap>>,
    /// Every tempo map of the pass's snapshots and runs, by its fingerprint: the map a report names
    /// (ADR 0066 T2).
    maps: HashMap<u64, Arc<TempoMap>>,
    inbox: Vec<WriteStamp>,
    /// Per lane: the run identity of its last report (rule 3.10 as amended, item 5).
    runs: HashMap<Key, u64>,
    /// Per lane: its open point group (#614 paths, design b.5).
    groups: HashMap<Key, Group>,
    /// Per lane: the points its current run wrote (b.5 item 4).
    points: HashMap<Key, Written>,
    /// Write-mode bridging (the maintainer's ruling of 2026-12-17): per lane, the play, the tempo map
    /// the mix rendered it under and the position of the point its last segment End wrote (a timing discontinuity's, [`WriteStamp::segment`]),
    /// until the lane's next End or Start report of any kind, or a tempo edit; and, per lane, that position once the Start reopening the
    /// segment in Write mode bridges the gap (taken by the Start's point, [`Stamps::take_bridge`]).
    bridge_end: HashMap<Key, (u64, u64, Samples)>,
    bridge: HashMap<Key, Samples>,
    /// Test seam: the reports come from [`Stamps::deliver`], as if a Player were open, and the
    /// ring's dropped count is `seam_dropped`.
    #[cfg(test)]
    pub(crate) seam: bool,
    #[cfg(test)]
    pub(crate) seam_dropped: u64,
    /// Test seam: the mix's omission counts.
    #[cfg(test)]
    pub(crate) seam_omissions: transit_mix::WriteOmissions,
    /// Test seam: lanes touched for one frame (a control the interface does not write from yet, Mute
    /// among them).
    #[cfg(test)]
    pub(crate) seam_touch: Vec<(TrackId, Lane)>,
    /// Test seam: every report given a document position, in order, with that position (a test
    /// checks each against where the report says the move took effect, under its map).
    #[cfg(test)]
    pub(crate) placed: Vec<(WriteStamp, Samples)>,
    /// Test seam: every lane point the reports wrote (not its updates), with its identity and
    /// position, in order.
    #[cfg(test)]
    pub(crate) written: Vec<(PointId, Samples)>,
    /// Test seam: how many groups updated the point the lane wrote last, and how many were refused
    /// (an earlier point of the run, or the same application at another position); a test that
    /// delivers such a group on purpose sets `seam_refuse` (the refusal's debug assertion is
    /// skipped).
    #[cfg(test)]
    pub(crate) updated: usize,
    #[cfg(test)]
    pub(crate) refused: usize,
    #[cfg(test)]
    pub(crate) seam_refuse: bool,
    /// Test seam: the test delivers a report below its run's newest point on purpose (the
    /// interface's defense refuses it without its debug assertion), and how many were refused.
    #[cfg(test)]
    pub(crate) seam_behind: bool,
    #[cfg(test)]
    pub(crate) behind: usize,
    /// Test seam: a test that measures second writes of one application (#614, the real-writer
    /// property) keeps every write in `written` instead of stopping at the first second one.
    #[cfg(test)]
    pub(crate) seam_again: bool,
}

impl Stamps {
    /// Write-mode bridging: the position of the segment End a run's first point at `pos` is bridged
    /// from (taken once), if its Start bridges a gap below `pos`.
    pub(super) fn take_bridge(&mut self, key: &Key, pos: Samples) -> Option<Samples> {
        self.bridge.remove(key).filter(|e| *e < pos)
    }

    /// Whether the lane `key` is written from reports (its runs follow the reports, not the
    /// transport).
    pub(super) fn stamped(&self, key: &Key) -> bool {
        self.named.contains_key(key) || self.in_force.contains_key(key)
    }

    /// The stamped lanes the pass names.
    pub(super) fn named_keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.named.keys().cloned()
    }

    /// Test seam: reports as the mix would send them.
    #[cfg(test)]
    pub(crate) fn deliver(&mut self, x: WriteStamp) {
        self.inbox.push(x);
    }

    /// Test seam: a hand-made report (no block made it), naming its application explicitly as play
    /// 0 at its position (`r` = `at`): each position the stream reports is one application, the
    /// stream's own statement of which reports are about the same application.
    #[cfg(test)]
    pub(crate) fn deliver_hand(&mut self, x: WriteStamp) {
        self.deliver(x.of_application(0, x.at, transit_mix::EvRef::NONE));
    }

    /// The step numbers of the pending points, oldest first (tests).
    #[cfg(test)]
    pub(crate) fn pending_serials(&self) -> Vec<u64> {
        self.pending.iter().map(|p| p.serial).collect()
    }

    /// The step numbers of `track`'s pending points, oldest first (tests).
    #[cfg(test)]
    pub(crate) fn pending_for(&self, track: TrackId) -> Vec<u64> {
        self.pending.iter().filter(|p| p.key.0 == track).map(|p| p.serial).collect()
    }

    /// The running pass's start (tests).
    #[cfg(test)]
    pub(crate) fn pass_start(&self) -> Option<Samples> {
        self.start
    }

    /// The running pass's floor ordinal (tests).
    #[cfg(test)]
    pub(crate) fn pass_floor(&self) -> i64 {
        self.floor
    }

    /// A stopped pass is waiting for the mix's last reports (tests).
    #[cfg(test)]
    pub(crate) fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }
}

/// The lane the mix stamps for `lane` on `t`, if it stamps it and a Player is open to report it.
pub(super) fn stamp_lane(app: &StudioApp, t: &Track, lane: &Lane) -> Option<StampLane> {
    if !reporting(app) {
        return None;
    }
    lane.params(t).first().and_then(StampLane::of)
}

/// Whether a mix reports where the named lanes took effect: a Player is open (or, in tests, the
/// seam delivers the reports).
fn reporting(app: &StudioApp) -> bool {
    #[cfg(test)]
    if app.auto.stamps.seam {
        return true;
    }
    app.player.is_some()
}

/// A pass is running: its start (the first time) and the dropped count's base.
pub(super) fn begin(app: &mut StudioApp) {
    if app.auto.stamps.start.is_some() {
        return;
    }
    // The heard position and its ordinal from one record (ADR 0072 section 4.2), floored at the
    // session start; the mix flags and crosses at the same ordinal.
    let (start, ordinal) = app.pass_floor();
    app.auto.stamps.start = Some(start);
    app.auto.stamps.floor = ordinal.unwrap_or(0);
    app.engine.set_write_floor(app.auto.stamps.floor);
    app.auto.stamps.dropped_at_start = dropped(app);
    app.auto.stamps.dropped_seen = app.auto.stamps.dropped_at_start;
    app.auto.stamps.said = false;
    app.auto.stamps.omissions_at_start = omissions(app);
    app.auto.stamps.said_omission = [false; 3];
    app.auto.stamps.stopped = false;
    app.auto.stamps.first = None;
}

/// The pass stopped (or its last writing track left its mode): whether it waits this frame for
/// reports still on their way (writing those that arrive). A pass that published a step waits
/// until the mix reports its stop under a step of this pass, or for at most [`STOP_WAIT_FRAMES`]
/// frames.
pub(super) fn wait_for_stop(app: &mut StudioApp) -> bool {
    if !reporting(app) || app.auto.stamps.start.is_none() || app.auto.stamps.first.is_none() {
        app.auto.stamps.waiting = None;
        return false;
    }
    let st = &mut app.auto.stamps;
    let left = st.waiting.unwrap_or(STOP_WAIT_FRAMES);
    if st.stopped || left == 0 {
        st.waiting = None;
        return false;
    }
    st.waiting = Some(left - 1);
    true
}

/// A stopped pass is waiting for reports.
pub(super) fn waiting(app: &StudioApp) -> bool {
    app.auto.stamps.waiting.is_some()
}

/// A write pass is running (its start is set).
pub(super) fn passing_start(app: &StudioApp) -> bool {
    app.auto.stamps.start.is_some()
}

/// The pass ended: points still pending are not written, nothing stays named.
pub(super) fn end(app: &mut StudioApp) {
    // A group whose last report never came is written (a report confirmed it).
    let open: Vec<Key> = app.auto.stamps.groups.keys().cloned().collect();
    for k in &open {
        flush(app, k);
    }
    super::grab::pass_ended(app);
    let st = &mut app.auto.stamps;
    st.pending.clear();
    st.named.clear();
    st.lanes.clear();
    st.published.clear();
    st.in_force.clear();
    st.still.clear();
    st.release_after.clear();
    st.releasing.clear();
    st.closing.clear();
    st.release_next.clear();
    st.reclosing.clear();
    st.gliding.clear();
    st.trusted.clear();
    st.maps.clear();
    st.runs.clear();
    st.points.clear();
    st.bridge_end.clear();
    st.bridge.clear();
    st.waiting = None;
    st.start = None;
    st.floor = 0;
    st.first = None;
    app.engine.set_writing(0, &[]);
    app.engine.set_write_floor(0);
}

/// The session was replaced under the pass: as [`end`], but nothing is written, not even a group
/// some of whose reports are in. A report of the old pass that comes later finds no lane and writes
/// nothing (its step is below any the next pass publishes: the numbers go on).
pub(super) fn discard(app: &mut StudioApp) {
    app.auto.stamps.groups.clear();
    app.auto.stamps.inbox.clear();
    end(app);
    let st = &mut app.auto.stamps;
    st.stopped = false;
    st.run_map = None;
    st.tempo = None;
}

fn dropped(app: &StudioApp) -> u64 {
    #[cfg(test)]
    if app.auto.stamps.seam {
        return app.auto.stamps.seam_dropped;
    }
    app.player.as_ref().map_or(0, |p| p.write_stamps_dropped())
}

/// The mix's omission counts, by reason.
fn omissions(app: &StudioApp) -> transit_mix::WriteOmissions {
    #[cfg(test)]
    if app.auto.stamps.seam {
        return app.auto.stamps.seam_omissions;
    }
    app.player.as_ref().map_or_else(transit_mix::WriteOmissions::default, |p| p.write_stamps_omissions())
}

/// Says each omission reason whose count rose since the pass began, once per pass.
fn say_omissions(app: &mut StudioApp) {
    let (now, base) = (omissions(app), app.auto.stamps.omissions_at_start);
    let rose = [
        (now.unconfirmed > base.unconfirmed, UNCONFIRMED_NOTE),
        (now.unsettled > base.unsettled, UNSETTLED_NOTE),
        (now.unrouted > base.unrouted, UNROUTED_NOTE),
    ];
    for (i, (up, note)) in rose.into_iter().enumerate() {
        if up && !app.auto.stamps.said_omission[i] {
            app.auto.stamps.said_omission[i] = true;
            app.status.set(note);
        }
    }
}

/// The document's tempo map, shared by the points kept under it.
fn tempo(app: &mut StudioApp) -> Arc<TempoMap> {
    match &app.auto.stamps.tempo {
        Some(m) if **m == app.engine.session().tempo => Arc::clone(m),
        _ => {
            let m = Arc::new(app.engine.session().tempo.clone());
            app.auto.stamps.tempo = Some(Arc::clone(&m));
            app.auto.stamps.maps.insert(m.fingerprint(), Arc::clone(&m));
            m
        }
    }
}

/// A tempo edit while writing (review 4, C6): the edit retimed every bar-timebase lane's points
/// (`retime`), so each such lane's run state, which is in the old map's positions, is moved by the
/// same conversion: where its run last wrote (`from` for the next point), where its hold ran to,
/// and the spans the pass wrote (thinned at its end). The lane's next point then clears exactly
/// what the run ran over, in beats. Nothing else of a run is a position: pending points carry
/// their snapshot's map ([`report_position`]), glides and releases are step numbers. Called every
/// frame before the reports are taken.
pub(super) fn follow_tempo(app: &mut StudioApp) {
    let s = app.engine.session_arc();
    let old = match &app.auto.stamps.run_map {
        Some(m) if **m == s.tempo => return,
        Some(m) => Arc::clone(m),
        None => {
            let m = Arc::new(s.tempo.clone());
            app.auto.stamps.maps.insert(m.fingerprint(), Arc::clone(&m));
            app.auto.stamps.run_map = Some(m);
            return;
        }
    };
    let m = Arc::new(s.tempo.clone());
    app.auto.stamps.maps.insert(m.fingerprint(), Arc::clone(&m));
    app.auto.stamps.run_map = Some(m);
    // A Write-mode bridge is never carried through the edit (the maintainer's ruling: the bridge
    // is interpolation between confirmed values only where nothing moved positions between them):
    // a gap open across a tempo edit keeps the existing curve, as in Touch and Latch.
    app.auto.stamps.bridge_end.clear();
    app.auto.stamps.bridge.clear();
    let conv = transit_engine::retime::Conversion::new(&old, &s.tempo, s.sample_rate);
    let bars = |k: &Key| s.track(k.0).is_some_and(|t| t.ticks_timebase);
    for (k, at) in app.auto.last.iter_mut().chain(app.auto.skipped.iter_mut()) {
        if bars(k) {
            *at = conv.at(*at);
        }
    }
    for (k, segs) in app.auto.spans.iter_mut() {
        if bars(k) {
            for seg in segs.iter_mut() {
                *seg = (conv.at(seg.0), conv.at(seg.1));
            }
        }
    }
    // The lanes as the pass began, which the curve protection's guards are valued from, move with
    // the edit exactly as the document's did (the engine's own retime), so a guard written after it
    // holds the old curve at the same musical place.
    if let Some(o) = app.auto.origin.as_mut() {
        let mut moved = (**o).clone();
        if transit_engine::retime::move_material(&mut moved, &|x| conv.at(x)).is_ok() {
            *o = Arc::new(moved);
        }
    }
}

/// One stamped lane the pass writes this frame, with its value and whether its control is held.
pub(super) struct Write {
    pub(super) track: TrackId,
    pub(super) lane: Lane,
    pub(super) stamp: StampLane,
    pub(super) value: f32,
    pub(super) held: bool,
}

/// This frame's stamped lanes (`stepping`: a write step falls in it). A lane whose value changed
/// since its last naming gets a pending point; the snapshot is published under a new step number
/// only when a value changed or the names did.
pub(super) fn step(app: &mut StudioApp, writes: Vec<Write>, stepping: bool) {
    let next = app.auto.stamps.serial.wrapping_add(1);
    let mut changed = false;
    let mut now: Vec<Key> = Vec::new();
    for w in writes {
        let key = (w.track, w.lane.id());
        now.push(key.clone());
        let tempo = tempo(app);
        let st = &mut app.auto.stamps;
        st.lanes.insert((w.track, w.stamp), (key.clone(), w.lane));
        if let Some(n) = st.named.get_mut(&key)
            && n.value.to_bits() == w.value.to_bits()
        {
            n.held = w.held;
            if stepping {
                st.still.insert(key);
            }
            continue;
        }
        changed = true;
        let after_hold = st.still.remove(&key);
        let grab = super::grab::of(app, w.track, w.stamp);
        let st = &mut app.auto.stamps;
        st.pending.push(Pending { serial: next, key: key.clone(), value: w.value, held: w.held, after_hold, tempo, grab });
        st.named.insert(key, Named { stamp: w.stamp, value: w.value, held: w.held });
    }
    let st = &mut app.auto.stamps;
    // A lane no longer written (a Write track left its mode) stops being named once nothing of it
    // is pending.
    let pending = &st.pending;
    st.named.retain(|k, _| now.contains(k) || pending.iter().any(|p| &p.key == k));
    let closing = std::mem::take(&mut st.closing);
    for (k, stamp) in &closing {
        st.release_after.insert(k.clone(), next);
        st.releasing.insert(k.clone(), *stamp);
    }
    let reclosing = std::mem::take(&mut st.reclosing);
    for k in &reclosing {
        st.release_next.insert(k.clone(), next);
    }
    let mut all: Vec<(Key, StampLane)> =
        st.named.iter().map(|(k, n)| (k.clone(), n.stamp)).chain(st.releasing.iter().map(|(k, s)| (k.clone(), *s))).collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    let mut names: Vec<(TrackId, Vec<AutoParam>)> = Vec::new();
    for (k, stamp) in all {
        match names.last_mut() {
            Some((id, ps)) if *id == k.0 => {
                if !ps.contains(&stamp.param()) {
                    ps.push(stamp.param());
                }
            }
            _ => names.push((k.0, vec![stamp.param()])),
        }
    }
    if !changed && closing.is_empty() && reclosing.is_empty() && names == st.published {
        return;
    }
    st.serial = next;
    st.first.get_or_insert(next);
    st.published.clone_from(&names);
    app.engine.set_writing(next, &names);
}

/// Writing `key` is refused beside a take that may be shifted (ADR 0073 Part 4 as amended for
/// v0.8.0): its run ends where it last wrote, so the lane is forgotten here as well: nothing of it
/// is pending, named, released or grouped, and a report of it still on its way writes nothing (its
/// lane is no longer known). The next step stops naming it to the mix; a later grab names it again.
pub(super) fn forget_lane(app: &mut StudioApp, key: &Key) {
    let st = &mut app.auto.stamps;
    st.pending.retain(|p| &p.key != key);
    st.named.remove(key);
    st.lanes.retain(|_, (k, _)| k != key);
    st.still.remove(key);
    st.release_after.remove(key);
    st.releasing.remove(key);
    st.closing.retain(|(k, _)| k != key);
    st.release_next.remove(key);
    st.reclosing.retain(|k| k != key);
    st.gliding.remove(key);
    st.groups.remove(key);
    st.bridge_end.remove(key);
    st.bridge.remove(key);
    forget_run(app, key);
}

/// [`forget_lane`] for every stamped lane of track `t` (refusal begins on it: every run of it ends).
pub(super) fn forget_track(app: &mut StudioApp, t: TrackId) {
    let st = &app.auto.stamps;
    let mut keys: Vec<Key> = st.named.keys().chain(st.releasing.keys()).chain(st.lanes.values().map(|(k, _)| k)).cloned().collect();
    keys.extend(st.pending.iter().map(|p| p.key.clone()));
    keys.extend(st.closing.iter().map(|(k, _)| k.clone()));
    keys.extend(st.groups.keys().chain(st.points.keys()).cloned());
    keys.retain(|k| k.0 == t);
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        forget_lane(app, &key);
    }
}

/// A Touch lane released at this step: it is named once more, and its report there is its run's
/// last point. Returns true when the lane was not named (nothing to close: its run ends now).
pub(super) fn release(app: &mut StudioApp, key: &Key) -> bool {
    let st = &mut app.auto.stamps;
    st.still.remove(key);
    // Released already, its release report still to come: its run waits for it. Touched again
    // since and released again (N10): this release closes the run after that report.
    if st.releasing.contains_key(key) || st.closing.iter().any(|(k, _)| k == key) {
        if st.releasing.contains_key(key) && st.named.remove(key).is_some() && !st.reclosing.contains(key) {
            st.reclosing.push(key.clone());
        }
        return false;
    }
    match st.named.remove(key) {
        Some(n) => {
            st.closing.push((key.clone(), n.stamp));
            false
        }
        None => true,
    }
}

/// Writes every report the mix has sent since the last frame, and says once per pass when the ring
/// dropped a report, and once per pass and per reason when the mix omitted what it could not prove
/// was heard.
pub(super) fn receive(app: &mut StudioApp) {
    let mut inbox = std::mem::take(&mut app.auto.stamps.inbox);
    if let Some(p) = &app.player {
        p.take_write_stamps(&mut inbox);
    }
    // A report dropped since the last take may have carried any lane's value: none is trusted until
    // its next report of a step that moved it (no stale value is ever written).
    let seen = dropped(app);
    if seen > app.auto.stamps.dropped_seen {
        app.auto.stamps.dropped_seen = seen;
        app.auto.stamps.trusted.clear();
    }
    for x in inbox.drain(..) {
        place(app, x);
    }
    app.auto.stamps.inbox = inbox;
    if app.auto.stamps.start.is_some() && !app.auto.stamps.said && dropped(app) > app.auto.stamps.dropped_at_start {
        app.auto.stamps.said = true;
        app.status.set(DROPPED_NOTE);
    }
    if app.auto.stamps.start.is_some() {
        say_omissions(app);
    }
}

/// One report (P.8's rules above).
fn place(app: &mut StudioApp, x: WriteStamp) {
    if x.kind == StampKind::Stopped {
        let st = &mut app.auto.stamps;
        if st.first.is_some_and(|f| x.serial >= f) {
            st.stopped = true;
        }
        return;
    }
    if x.kind == StampKind::Took {
        // A grab's origin: the gesture is rebased on it (the grab rule).
        super::grab::took(app, &x);
        return;
    }
    if app.auto.stamps.stopped && (app.auto.stopped || waiting(app)) {
        // Playback stopped and started again before the pass ended: this report is of the new
        // playback, under the names the old pass left. The pass ended where the mix stopped (its End
        // reports come before the Stopped one).
        return;
    }
    let Some((key, lane)) = app.auto.stamps.lanes.get(&(x.track, x.lane)).cloned() else { return };
    // A report of another point while the lane's group is open (a stream that did not mark the
    // group's end): the open group is written first, so grouping never loses a point.
    if app.auto.stamps.groups.get(&key).is_some_and(|g| g.id != PointId::of(&x)) {
        flush(app, &key);
    }
    report(app, x, key.clone(), lane);
    if x.group_end {
        flush(app, &key);
    }
}

/// One lane report's rules (P.8's rules above). A report that writes a point puts it in its group's
/// pending point ([`put`]); the group's last report writes it ([`flush`]).
fn report(app: &mut StudioApp, x: WriteStamp, key: Key, lane: Lane) {
    // Another run than the lane's last report's: the mix cut the run (a jump, a report it could not
    // deliver), whether or not the cut's End and Start arrived. Broken here, before this report
    // writes: nothing written later clears across the cut (item 5).
    if app.auto.stamps.runs.insert(key.clone(), x.run).is_some_and(|r| r != x.run) {
        forget_run(app, &key);
    }
    if x.kind == StampKind::Applied {
        applied(app, x, key, lane);
        return;
    }
    if x.kind == StampKind::GlideEnd && x.unheard {
        // A landing never heard: the glide's state ends, no point is written.
        app.auto.stamps.gliding.remove(&key);
        return;
    }
    // A Write-mode bridge joins a segment End only to the very next End or Start of its lane: any
    // other boundary between them (a jump's or a loop wrap's, heard or not, written or not) means
    // the timeline was not traversed from the End to that Start, so the End is taken by every
    // boundary report, before anything below can return.
    let bridge_from = if matches!(x.kind, StampKind::End | StampKind::Start) { app.auto.stamps.bridge_end.remove(&key) } else { None };
    // End, Start and GlideEnd write the value in force, as far as the glide had taken it.
    let st = &app.auto.stamps;
    let (Some(v), true) = (st.in_force.get(&key).copied(), st.trusted.contains(&key)) else { return };
    let glide = if st.gliding.contains_key(&key) { x.glide_db } else { 0.0 };
    if below_floor(app, &x) {
        return;
    }
    let s = app.engine.session_arc();
    let Some(t) = s.track(key.0) else { return };
    let at = report_position(&app.auto.stamps.maps, &x, None, &s, t);
    #[cfg(test)]
    app.auto.stamps.placed.push((x, at));
    if matches!(x.kind, StampKind::End | StampKind::Start) && super::pass::behind(app, &key, at) {
        // A boundary below what its run already wrote (review B1): nothing is applied.
        return;
    }
    match x.kind {
        StampKind::End => {
            let ends = app.auto.last.contains_key(&key) || pending_point(app, &key);
            if ends {
                // The run (and its hold) ends where the stage last read before the jump or the stop.
                put(app, &key, &lane, &x, at, v + glide, true);
            }
            // A segment End's point is where a Write-mode bridge would start (no other End is).
            if ends && x.segment {
                app.auto.stamps.bridge_end.insert(key.clone(), (x.app.play, x.map, at));
            }
            close(app, &key);
        }
        StampKind::Start => {
            // After a jump, or at the lane's first read of audio played since Play: a run begins.
            forget_run(app, &key);
            // Write mode only (the maintainer's ruling of 2026-12-17): a segment Start after a
            // segment End of the same play, rendered under the same tempo map (a tempo edit between
            // them moved positions), bridges the gap between them: its point is written
            // with the End's point as the run's previous one, so everything between them is
            // replaced by the straight line between the two confirmed values, and no guard
            // restores the old curve there. Touch and Latch keep the existing curve in the gap.
            if x.segment
                && let Some((play, map, e)) = bridge_from
                && play == x.app.play
                && map == x.map
                && e < at
                && t.mixer.automation_mode == transit_model::AutomationMode::Write
            {
                app.auto.stamps.bridge.insert(key.clone(), e);
            }
            put(app, &key, &lane, &x, at, v + glide, true);
        }
        StampKind::GlideEnd => {
            if app.auto.stamps.gliding.remove(&key).is_some() && (app.auto.last.contains_key(&key) || pending_point(app, &key)) {
                put(app, &key, &lane, &x, at, v, true);
            }
        }
        StampKind::Applied | StampKind::Stopped | StampKind::Took => {}
    }
}

/// An Applied report of step `x.serial`: the lane's newest pending value from that step or earlier
/// is written there; with nothing pending, the lane's hold is marked there. A move whose fader
/// glide starts here writes the value the glide starts from (the old value after a hold) and leaves
/// the new value to its GlideEnd report. The report that closes a Touch release writes its point
/// whatever the value (the hold before it ends there).
fn applied(app: &mut StudioApp, x: WriteStamp, key: Key, lane: Lane) {
    let st = &mut app.auto.stamps;
    let (mine, rest): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut st.pending).into_iter().partition(|p| p.key == key && p.serial <= x.serial);
    st.pending = rest;
    // A hold before the first of the replaced steps still ends at this report.
    let after_hold = mine.iter().any(|p| p.after_hold);
    let newest = mine.into_iter().max_by_key(|p| p.serial);
    // A second release already rendered too: it is the one this report hears (N10).
    if let Some(n) = st.release_next.get(&key).copied().filter(|n| *n <= x.serial) {
        st.release_next.remove(&key);
        st.release_after.insert(key.clone(), n);
    }
    let released = st.release_after.get(&key).copied().filter(|r| *r <= x.serial);
    // Touched again after the release, both before this snapshot rendered: the release was never
    // heard, and the new touch goes on (until its own release, if it came).
    let closes = released.is_some_and(|r| !newest.as_ref().is_some_and(|p| p.serial > r));
    if released.is_some() && !closes {
        st.release_after.remove(&key);
        st.releasing.remove(&key);
        if let Some(n) = st.release_next.remove(&key) {
            st.release_after.insert(key.clone(), n);
            st.releasing.insert(key.clone(), x.lane);
        }
    }
    let moved = newest.is_some();
    let (value, held, after_hold, tempo) = match newest {
        Some(p) => (super::grab::value(&app.auto.grabs, p.grab, p.value), p.held, after_hold, Some(p.tempo)),
        None => match st.in_force.get(&key).copied().filter(|_| st.trusted.contains(&key)) {
            Some(v) => (v, st.named.get(&key).is_some_and(|n| n.held), false, None),
            None => return,
        },
    };
    st.in_force.insert(key.clone(), value);
    st.trusted.insert(key.clone());
    let glides = moved && x.glide_db != 0.0;
    if glides {
        st.gliding.insert(key.clone(), x.serial);
    } else if moved {
        st.gliding.remove(&key);
    }
    if below_floor(app, &x) {
        // A release heard in the lead-in (N13): its run ends here, with no point (nothing before the
        // first read of played audio is written).
        if closes {
            end_run(app, &key, x.lane);
        }
        return;
    }
    let s = app.engine.session_arc();
    let Some(t) = s.track(key.0) else { return };
    if !lane.valid(t) {
        return;
    }
    let at = report_position(&app.auto.stamps.maps, &x, tempo.as_deref(), &s, t);
    #[cfg(test)]
    app.auto.stamps.placed.push((x, at));
    if glides {
        // The glide starts here from where the stage stood: the hold (or the glide it interrupts)
        // ends at this report, and the new value lands at the GlideEnd report.
        put(app, &key, &lane, &x, at, value + x.glide_db, closes);
    } else {
        if moved
            && after_hold
            && let Some(last) = app.auto.last.get(&key).copied()
            && app.auto.last_v.get(&key).is_some_and(|v| v.to_bits() != value.to_bits())
            && at - 1 > last
        {
            // A move with no glide (the stage applied it at once): the old value held through the
            // sample before it took effect.
            app.auto.skipped.insert(key.clone(), at - 1);
        }
        if !moved && app.auto.stamps.gliding.contains_key(&key) && !closes {
            // Named while its glide runs: the GlideEnd report writes where it lands.
            return;
        }
        let glide = if app.auto.stamps.gliding.contains_key(&key) { x.glide_db } else { 0.0 };
        // A lane's first report always writes its point (`write_point` writes a run's first point).
        put(app, &key, &lane, &x, at, value + glide, held || closes);
    }
    if closes {
        end_run(app, &key, x.lane);
    }
}

/// A report below the pass's floor is not written (ADR 0072 section 4.2): its read's ordinal lies
/// below the heard sample's where the pass began (or the mix flagged it so). Ordinals count every
/// rendered sample across wraps and Locates, so after them every report is written where it falls.
fn below_floor(app: &StudioApp, x: &WriteStamp) -> bool {
    x.lead_in || x.unheard || x.ordinal.get() < app.auto.stamps.floor
}

/// The one place a report's position becomes a position in the document's tempo map (ADR 0058
/// P.8, the tempo-map generation, with ADR 0066 T2): on a bar-timebase track a report rendered
/// under another map than the document's is moved by the retime a tempo edit applied, from the map
/// the mix rendered it under (`x.map`, every report kind). A report without a map identity (made
/// without a block) falls back to its step's snapshot map (`snapshot`).
fn report_position(maps: &HashMap<u64, Arc<TempoMap>>, x: &WriteStamp, snapshot: Option<&TempoMap>, s: &Session, t: &Track) -> Samples {
    if !t.ticks_timebase {
        return x.at;
    }
    let from = match x.map {
        0 => snapshot,
        id => maps.get(&id).map(|m| &**m).or(snapshot),
    };
    match from.filter(|m| **m != s.tempo) {
        Some(m) => transit_engine::retime::Conversion::new(m, &s.tempo, s.sample_rate).at(x.at),
        None => x.at,
    }
}

/// A released lane's run ends at its release report. A second release waiting behind it (N10) is
/// the release of the run its re-touch starts.
fn end_run(app: &mut StudioApp, key: &Key, stamp: StampLane) {
    let st = &mut app.auto.stamps;
    st.release_after.remove(key);
    st.releasing.remove(key);
    st.gliding.remove(key);
    st.in_force.remove(key);
    st.still.remove(key);
    if let Some(next) = st.release_next.remove(key) {
        st.release_after.insert(key.clone(), next);
        st.releasing.insert(key.clone(), stamp);
    }
    close(app, key);
}

/// The lane's next point starts a new run: nothing between its last point and the next is cleared.
fn forget_run(app: &mut StudioApp, key: &Key) {
    app.auto.stamps.points.remove(key);
    app.auto.last.remove(key);
    app.auto.last_v.remove(key);
    app.auto.skipped.remove(key);
}

/// A point group being received (#614 paths, design b.5): the one point its reports write, written
/// at the group's last report.
#[derive(Debug, Clone)]
struct Group {
    id: PointId,
    lane: Lane,
    at: Samples,
    /// The position the report gave (the mix's read, before a tempo conversion).
    raw: Samples,
    /// The value the latest point-writing report of the group would write, and whether any of them
    /// writes whatever the value (a held control, a boundary).
    point: Option<(f32, bool)>,
    /// A report of the group ended the lane's run: it ends after the group's point.
    ends: bool,
}

/// Whether `key`'s open group has a point to write (an End's "the run has a last point" test sees
/// it, b.5 item 3).
fn pending_point(app: &StudioApp, key: &Key) -> bool {
    app.auto.stamps.groups.get(key).is_some_and(|g| g.point.is_some())
}

/// A report of the group writes its point: no point is written inside a group (b.5 item 2); the
/// group's point takes the value of its latest point-writing report.
fn put(app: &mut StudioApp, key: &Key, lane: &Lane, x: &WriteStamp, at: Samples, v: f32, held: bool) {
    let g = app.auto.stamps.groups.entry(key.clone()).or_insert_with(|| Group {
        id: PointId::of(x),
        lane: lane.clone(),
        at,
        raw: x.at,
        point: None,
        ends: false,
    });
    let was = g.point.is_some_and(|(_, h)| h);
    g.at = at;
    g.point = Some((v, held || was));
}

/// The lane's run ends: after its open group's point when one is pending (b.5 item 3), else now.
fn close(app: &mut StudioApp, key: &Key) {
    match app.auto.stamps.groups.get_mut(key) {
        Some(g) => g.ends = true,
        None => forget_run(app, key),
    }
}

/// The group's last report: its one point is written, with its guards; then a run it ended ends.
fn flush(app: &mut StudioApp, key: &Key) {
    let Some(g) = app.auto.stamps.groups.remove(key) else { return };
    if let Some((v, held)) = g.point {
        point(app, key, &g, v, held);
    }
    if g.ends {
        forget_run(app, key);
    }
}

/// The points of a lane's current run (b.5 item 4): its last written point (its identity and the
/// position its report gave) and every point the run wrote.
#[derive(Debug, Default)]
struct Written {
    last: Option<(PointId, Samples)>,
    all: HashSet<PointId>,
}

/// A group's one point, by its identity (b.5 item 4): a group naming the point the lane wrote last
/// updates it in place (a cached End decided in a later release, a second path's confirmation),
/// never writing a second point; a group naming an earlier point of the run, or the point the lane
/// wrote last at another position, is refused (conflicting placement: the point stays where its
/// application put it). Otherwise the point is written.
fn point(app: &mut StudioApp, key: &Key, g: &Group, v: f32, held: bool) {
    let s = app.engine.session_arc();
    let w = app.auto.stamps.points.entry(key.clone()).or_default();
    match w.last {
        Some((id, raw)) if id == g.id && raw == g.raw => {
            // Where the point is now (a tempo edit since moved it with the run).
            let at = app.auto.last.get(key).copied().unwrap_or(g.at);
            super::pass::update_point(app, &s, key.0, &g.lane, at, v, held);
            #[cfg(test)]
            {
                app.auto.stamps.updated += 1;
            }
        }
        Some((id, _)) if id == g.id => refuse(app, g, "the same application at another position"),
        _ if w.all.contains(&g.id) => refuse(app, g, "an earlier point of the run"),
        _ => {
            if super::pass::write_point(app, &s, key.0, &g.lane, g.at, v, held) {
                let w = app.auto.stamps.points.entry(key.clone()).or_default();
                w.last = Some((g.id, g.raw));
                w.all.insert(g.id);
                #[cfg(test)]
                {
                    // The write boundary's own check (review of step 4.1, C3), independent of the
                    // identity cache above (which a run's end clears): over the whole log of
                    // successful point writes, an application of a play is written at most once. (Play
                    // 0 is no play: only hand-made test streams report it, naming each application by
                    // its position, and they may name one position again in a later run, as laps do.)
                    let st = &mut app.auto.stamps;
                    let again: Vec<(PointId, Samples)> = st.written.iter().copied().filter(|(id, _)| *id == g.id && id.play != 0).collect();
                    assert!(again.is_empty() || st.seam_again, "a second point write for {:?} at {} (written before at {again:?})", g.id, g.at);
                    st.written.push((g.id, g.at));
                }
            }
        }
    }
}

/// A group that would write a second point for an application, or move its point, writes nothing.
/// The mix sends no such group (one report per application and kind, in each track's order), so a
/// debug build asserts it, unless a test delivers one on purpose.
fn refuse(app: &mut StudioApp, g: &Group, why: &str) {
    #[cfg(test)]
    let on_purpose = {
        app.auto.stamps.refused += 1;
        app.auto.stamps.seam_refuse
    };
    #[cfg(not(test))]
    let on_purpose = {
        let _ = app;
        false
    };
    debug_assert!(on_purpose, "a point group refused ({why}): {:?} at {}", g.id, g.raw);
}
