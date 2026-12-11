//! Where the write pass puts a point of a lane the mix stamps (ADR 0058, amendment 2026-12-10,
//! #614, section P.8).
//!
//! The lanes installment A1 moved (Volume, the trim lane, Mute; `transit_mix::StampLane`) are not
//! given a position by the interface while a Player is open. A pass step keeps each such point
//! **pending** with its value and names the lane in the snapshot it publishes
//! (`Engine::set_writing`, under a new step number). The mix reports, at the first sample it renders
//! under that snapshot, the lane's read position there; [`receive`] writes each pending point at
//! its report. Rules:
//!
//! - **Superseded.** The ring keeps the mix's order, so a report for a later step means every
//!   earlier step still pending, of any lane, was replaced before it rendered (its value never took
//!   effect): those points are not written, and a Touch lane released while one of them was
//!   pending ends its run there.
//! - **Dropped.** A report the mix's ring could not hold is never written; the first drop in a pass
//!   puts "Some automation points could not be written" on the status line, once (limit L9).
//! - **Tempo.** A report belongs to its snapshot's tempo map. If the document's map has changed
//!   since (a tempo edit while writing), the point on a bar-timebase track is moved by the same
//!   retime the edit applied to the lane's points (`retime::Conversion`, the old map's tick at the
//!   new map's sample); a samples-timebase track's point keeps its sample.
//! - **Before the pass start** (the drawn playhead where the pass began, at least 0), during the
//!   pass's lead-in only: a point reported before the start while the stage still reads the audio
//!   from before Play is not written, and the first point of that lane at or after the start is
//!   also written once at the start, so the ride begins exactly there. The lead-in of a lane ends
//!   at its first report at or after the start, or at a report behind its previous one (the stage
//!   reached a loop wrap or a Locate); a lane with no report before the transport first jumped back
//!   has none. After that every report is written where it falls: after a wrap or a Locate the
//!   reads give the true source positions, so a report before the start is audio that played.
//! - **Still.** A step whose value has not changed since the step that last named the lane
//!   publishes nothing: its point rides on that step and is placed at that step's report plus the
//!   transport's advance between the two steps (a held control writes it, a still one only marks
//!   how far the hold ran, as for every other lane). A transport jump makes the next step name the
//!   lane again. Only the newest still point waiting for a report is kept: it carries the same
//!   value as the ones before it.
//! - **Stop.** When the pass stops, it waits for the reports of the blocks the mix played before
//!   the Stop reached it: until the engine counts the stop (every such report is then in the
//!   ring) or for at most [`STOP_WAIT_FRAMES`] frames, whichever comes first, and writes them.
//! - **Runs.** A report behind the lane's previous one (a loop wrap or a Locate reaching the
//!   stage) starts a new run, and one more than [`super::WRITE_GAP_STEPS`] write steps ahead
//!   starts a new segment, as the transport's jumps do for the lanes stamped by the interface.
//!
//! With no Player (the simulated clock, which renders nothing) the pass stamps these lanes as it
//! stamps every other lane: at the transport position of the step.

use super::*;
use std::collections::HashSet;
use std::sync::Arc;
use transit_mix::{StampLane, WriteStamp};
use transit_time::TempoMap;

/// The pass's status line when its ring dropped a report (P.8, L9).
pub(crate) const DROPPED_NOTE: &str = "Some automation points could not be written";

/// One point waiting for the mix's report.
#[derive(Debug, Clone)]
struct Pending {
    serial: u64,
    track: TrackId,
    stamp: StampLane,
    lane: Lane,
    value: f32,
    /// The control was held at the step (a held control writes even when still).
    held: bool,
    /// The tempo map of the snapshot that carries the step.
    tempo: Arc<TempoMap>,
    /// Transport samples from the step that named the lane under `serial` to this point's step: 0
    /// for the naming point, more for a still step riding on it.
    offset: Samples,
}

/// The stamping state of a write pass.
#[derive(Debug, Default)]
pub(crate) struct Stamps {
    /// The last step number given (never reset, so a late report of an earlier pass matches
    /// nothing).
    serial: u64,
    pending: Vec<Pending>,
    /// Per lane: the value the last step named, so a frame between write steps names a lane only
    /// when its value changed.
    named: HashMap<(TrackId, String), f32>,
    /// Per lane: the step number and transport position of the step that last named it (cleared at
    /// a transport jump, so the next step names the lane again).
    named_at: HashMap<(TrackId, String), (u64, Samples)>,
    /// Per lane: the newest still point waiting for its step's report.
    still: HashMap<(TrackId, String), Pending>,
    /// Per lane: the last report (step number, position), so a still point after it goes in at once.
    anchor: HashMap<(TrackId, String), (u64, Samples)>,
    /// Per lane: the position of the last report written, for its runs.
    last_x: HashMap<(TrackId, String), Samples>,
    /// Lanes released in Touch while points were pending: the run ends after this step's point.
    release_after: HashMap<(TrackId, String), u64>,
    /// The pass start, while a pass runs.
    start: Option<Samples>,
    /// Lanes that had a point before the pass start, waiting for their first point at or after it.
    before_start: HashSet<(TrackId, String)>,
    /// Per lane: the last report kept back during the lead-in; the lanes whose lead-in has ended.
    lead_last: HashMap<(TrackId, String), Samples>,
    led: HashSet<(TrackId, String)>,
    /// The transport jumped back (a loop wrap or a Locate) during the pass.
    jumped: bool,
    /// The ring's dropped count when the pass began, and whether the pass said so.
    dropped_at_start: u64,
    said: bool,
    /// The engine's stop count when the pass began, and, once the pass has stopped, the frames it
    /// may still wait for reports.
    stops_at_start: u64,
    waiting: Option<u32>,
    tempo: Option<Arc<TempoMap>>,
    inbox: Vec<WriteStamp>,
    /// Test seam: the reports come from [`Stamps::deliver`], as if a Player were open, and the
    /// ring's dropped count is `seam_dropped`.
    #[cfg(test)]
    pub(crate) seam: bool,
    #[cfg(test)]
    pub(crate) seam_dropped: u64,
    #[cfg(test)]
    pub(crate) seam_stops: u64,
}

/// The most frames a stopped pass waits for the reports of the blocks played before the Stop
/// reached the mix (one audio callback and a frame, normally; the engine's stop count ends the wait
/// as soon as they are all in).
pub(crate) const STOP_WAIT_FRAMES: u32 = 15;

impl Stamps {
    /// Whether the lane `key` is written from reports (its runs follow the reports, not the
    /// transport).
    pub(super) fn stamped(&self, key: &(TrackId, String)) -> bool {
        self.last_x.contains_key(key) || self.named.contains_key(key)
    }

    /// The stamped lanes the pass has named.
    pub(super) fn named_keys(&self) -> impl Iterator<Item = (TrackId, String)> + '_ {
        self.named.keys().cloned()
    }

    /// Test seam: reports as the mix would send them.
    #[cfg(test)]
    pub(crate) fn deliver(&mut self, x: WriteStamp) {
        self.inbox.push(x);
    }

    /// The step numbers of the pending points, oldest first (tests).
    #[cfg(test)]
    pub(crate) fn pending_serials(&self) -> Vec<u64> {
        self.pending.iter().map(|p| p.serial).collect()
    }

    /// The running pass's start (tests).
    #[cfg(test)]
    pub(crate) fn pass_start(&self) -> Option<Samples> {
        self.start
    }

    /// The step numbers of `track`'s pending points, oldest first (tests).
    #[cfg(test)]
    pub(crate) fn pending_for(&self, track: TrackId) -> Vec<u64> {
        self.pending.iter().filter(|p| p.track == track).map(|p| p.serial).collect()
    }

    /// The newest naming step: its number and its transport position (tests).
    #[cfg(test)]
    pub(crate) fn last_named(&self) -> Option<(u64, Samples)> {
        self.named_at.values().copied().max()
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
    app.auto.stamps.start = Some(app.engine.transport.position.max(0));
    app.auto.stamps.dropped_at_start = dropped(app);
    app.auto.stamps.stops_at_start = stops(app);
    app.auto.stamps.said = false;
    app.auto.stamps.jumped = false;
}

/// The transport jumped (`back`: a loop wrap or a backward Locate): a still step can no longer
/// ride on a step before the jump, so the next step names its lanes again; and a lane whose first
/// report comes after a backward jump has no lead-in.
pub(super) fn jump(app: &mut StudioApp, back: bool) {
    let st = &mut app.auto.stamps;
    st.named_at.clear();
    st.anchor.clear();
    st.jumped |= back;
}

/// The pass stopped (or its last writing track left its mode): whether it waits this frame for
/// reports still on their way (writing those that arrive). It waits while points are pending,
/// until the engine has counted the stop (then every report is in the ring, taken here once more)
/// or for at most [`STOP_WAIT_FRAMES`] frames.
pub(super) fn wait_for_stop(app: &mut StudioApp) -> bool {
    let open = |st: &Stamps| st.start.is_some() && !(st.pending.is_empty() && st.still.is_empty());
    if !reporting(app) || !open(&app.auto.stamps) {
        app.auto.stamps.waiting = None;
        return false;
    }
    // The count first: every report pushed before it moved is then in the ring for this drain.
    let settled = stops(app) > app.auto.stamps.stops_at_start;
    receive(app);
    let st = &mut app.auto.stamps;
    let left = st.waiting.unwrap_or(STOP_WAIT_FRAMES);
    if settled || left == 0 || !open(st) {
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

/// The pass ended: points still pending are not written, nothing stays named.
pub(super) fn end(app: &mut StudioApp) {
    let st = &mut app.auto.stamps;
    st.pending.clear();
    st.named.clear();
    st.named_at.clear();
    st.still.clear();
    st.anchor.clear();
    st.last_x.clear();
    st.release_after.clear();
    st.before_start.clear();
    st.lead_last.clear();
    st.led.clear();
    st.jumped = false;
    st.waiting = None;
    st.start = None;
    app.engine.set_writing(0, &[]);
}

fn stops(app: &StudioApp) -> u64 {
    #[cfg(test)]
    if app.auto.stamps.seam {
        return app.auto.stamps.seam_stops;
    }
    app.player.as_ref().map_or(0, |p| p.write_stamp_stops())
}

fn dropped(app: &StudioApp) -> u64 {
    #[cfg(test)]
    if app.auto.stamps.seam {
        return app.auto.stamps.seam_dropped;
    }
    app.player.as_ref().map_or(0, |p| p.write_stamps_dropped())
}

/// The document's tempo map, shared by the points kept under it.
fn tempo(app: &mut StudioApp) -> Arc<TempoMap> {
    match &app.auto.stamps.tempo {
        Some(m) if **m == app.engine.session().tempo => Arc::clone(m),
        _ => {
            let m = Arc::new(app.engine.session().tempo.clone());
            app.auto.stamps.tempo = Some(Arc::clone(&m));
            m
        }
    }
}

/// Keeps a point of `lane` (value `value`, at the step at transport position `pos`) pending and
/// returns the parameter to name for it.
pub(super) fn keep(app: &mut StudioApp, t: &Track, stamp: StampLane, lane: &Lane, value: f32, held: bool, pos: Samples) -> AutoParam {
    let tempo = tempo(app);
    let st = &mut app.auto.stamps;
    let serial = st.serial.wrapping_add(1);
    let key = (t.id, lane.id());
    st.named.insert(key.clone(), value);
    st.named_at.insert(key, (serial, pos));
    st.pending.push(Pending { serial, track: t.id, stamp, lane: lane.clone(), value, held, tempo, offset: 0 });
    stamp.param()
}

/// A step (at transport position `pos`) found `lane` at the value its last naming step carried:
/// nothing is published, and its point rides on that step (written at once when that step's report
/// is in). False when no step has named the lane since the last transport jump: the step must name
/// it again.
pub(super) fn still(app: &mut StudioApp, t: &Track, stamp: StampLane, lane: &Lane, value: f32, held: bool, pos: Samples) -> bool {
    let key = (t.id, lane.id());
    let Some(&(serial, from)) = app.auto.stamps.named_at.get(&key) else { return false };
    let tempo = tempo(app);
    let p = Pending { serial, track: t.id, stamp, lane: lane.clone(), value, held, tempo, offset: pos - from };
    match app.auto.stamps.anchor.get(&key) {
        Some(&(s, x)) if s == serial => put(app, p, x),
        _ => {
            app.auto.stamps.still.insert(key, p);
        }
    }
    true
}

/// The value the last step named for `key`.
pub(super) fn named(app: &StudioApp, key: &(TrackId, String)) -> Option<f32> {
    app.auto.stamps.named.get(key).copied()
}

/// Publishes this step's names under a new step number (nothing when `names` is empty).
pub(super) fn name(app: &mut StudioApp, names: &[(TrackId, Vec<AutoParam>)]) {
    if names.is_empty() {
        return;
    }
    app.auto.stamps.serial = app.auto.stamps.serial.wrapping_add(1);
    app.engine.set_writing(app.auto.stamps.serial, names);
}

/// A lane released in Touch: its run ends after its pending points are written (now, when none is
/// pending). Returns true when it ended now.
pub(super) fn release(app: &mut StudioApp, key: &(TrackId, String)) -> bool {
    let st = &mut app.auto.stamps;
    st.named.remove(key);
    st.named_at.remove(key);
    match st.pending.iter().filter(|p| p.track == key.0 && p.lane.id() == key.1).map(|p| p.serial).max() {
        Some(s) => {
            st.release_after.insert(key.clone(), s);
            false
        }
        None => {
            st.last_x.remove(key);
            true
        }
    }
}

/// Writes every pending point the mix has reported since the last frame, and says once per pass
/// when the ring dropped a report.
pub(super) fn receive(app: &mut StudioApp) {
    let mut inbox = std::mem::take(&mut app.auto.stamps.inbox);
    if let Some(p) = &app.player {
        p.take_write_stamps(&mut inbox);
    }
    for x in inbox.drain(..) {
        place(app, x);
    }
    app.auto.stamps.inbox = inbox;
    if app.auto.stamps.start.is_some() && !app.auto.stamps.said && dropped(app) > app.auto.stamps.dropped_at_start {
        app.auto.stamps.said = true;
        app.status.set(DROPPED_NOTE);
    }
}

/// One report: the pending point of its step is written at its position, and the still point
/// riding on that step after it (P.8's rules above).
fn place(app: &mut StudioApp, x: WriteStamp) {
    let st = &mut app.auto.stamps;
    // The ring keeps the mix's order: every earlier step that rendered has reported already, so the
    // points of earlier steps still pending (any lane) never took effect: their snapshots were
    // replaced unrendered.
    st.pending.retain(|p| p.serial >= x.serial);
    st.still.retain(|_, p| p.serial >= x.serial);
    settle_releases(app);
    let st = &mut app.auto.stamps;
    let Some(i) = st.pending.iter().position(|p| p.track == x.track && p.stamp == x.lane && p.serial == x.serial) else { return };
    let p = st.pending.remove(i);
    let key = (p.track, p.lane.id());
    st.anchor.insert(key.clone(), (x.serial, x.at));
    let still = if st.still.get(&key).is_some_and(|s| s.serial == x.serial) { st.still.remove(&key) } else { None };
    put(app, p, x.at);
    if let Some(s) = still {
        put(app, s, x.at);
    }
    if app.auto.stamps.release_after.get(&key).is_some_and(|s| *s <= x.serial) {
        end_run(app, &key);
    }
}

/// A Touch lane released while its points were pending whose points are all gone (written, or
/// dropped with a step that never took effect): its run ends now, so a new touch starts a new one.
fn settle_releases(app: &mut StudioApp) {
    let st = &app.auto.stamps;
    let done: Vec<(TrackId, String)> = st
        .release_after
        .keys()
        .filter(|k| !st.pending.iter().any(|p| p.track == k.0 && p.lane.id() == k.1) && !st.still.contains_key(*k))
        .cloned()
        .collect();
    for k in done {
        end_run(app, &k);
    }
}

fn end_run(app: &mut StudioApp, key: &(TrackId, String)) {
    app.auto.stamps.release_after.remove(key);
    app.auto.stamps.last_x.remove(key);
    forget_run(app, key);
}

/// Writes point `p` of a report at `x` (its position `x` plus its offset), under the lead-in, run
/// and tempo rules.
fn put(app: &mut StudioApp, p: Pending, x: Samples) {
    let s = app.engine.session_arc();
    let Some(t) = s.track(p.track) else { return };
    if !p.lane.valid(t) {
        return;
    }
    let key = (p.track, p.lane.id());
    let mut at = x + p.offset;
    if *p.tempo != s.tempo && t.ticks_timebase {
        at = transit_engine::retime::Conversion::new(&p.tempo, &s.tempo, s.sample_rate).at(at);
    }
    let step = s.sample_rate.samples(WRITE_STEP_S);
    let start = app.auto.stamps.start.unwrap_or(0);
    if lead_in(&mut app.auto.stamps, &key, at, start) {
        app.auto.stamps.before_start.insert(key);
        return;
    }
    let first = app.auto.stamps.before_start.remove(&key) && at >= start;
    if first {
        // The ride begins exactly at the pass start, holding the value of its first point there.
        forget_run(app, &key);
        super::pass::write_point(app, &s, p.track, &p.lane, start, p.value, true);
        app.auto.stamps.last_x.insert(key.clone(), start);
    }
    // A still point rides on its naming step with no jump between (a jump names the lane again),
    // so only a point behind the last starts a new run there, however far its step ran on.
    let gap = p.offset == 0 && app.auto.stamps.last_x.get(&key).is_some_and(|last| at - last > step * WRITE_GAP_STEPS);
    match app.auto.stamps.last_x.get(&key).copied() {
        Some(last) if at < last || gap => forget_run(app, &key),
        _ => {}
    }
    app.auto.stamps.last_x.insert(key.clone(), at);
    // The first point after the start is written too, even at the start's value.
    super::pass::write_point(app, &s, p.track, &p.lane, at, p.value, p.held || first);
}

/// Whether a report of lane `key` at `at` falls in the pass's lead-in, before the pass start while
/// the stage still reads the audio from before Play (kept back, not written). The lead-in ends at
/// the lane's first report at or after the start, or at a report behind its previous one (the
/// stage reached a wrap or a Locate); a lane whose first report comes after the transport jumped
/// back has none.
fn lead_in(st: &mut Stamps, key: &(TrackId, String), at: Samples, start: Samples) -> bool {
    if at >= start || st.led.contains(key) {
        st.led.insert(key.clone());
        return false;
    }
    match st.lead_last.get(key).copied() {
        Some(prev) if at < prev => {}
        None if st.jumped => {}
        _ => {
            st.lead_last.insert(key.clone(), at);
            return true;
        }
    }
    st.led.insert(key.clone());
    false
}

/// The lane's next point starts a new run: nothing between its last point and the next is cleared.
fn forget_run(app: &mut StudioApp, key: &(TrackId, String)) {
    app.auto.last.remove(key);
    app.auto.last_v.remove(key);
    app.auto.skipped.remove(key);
}
