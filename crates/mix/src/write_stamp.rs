//! Write stamps: where a written automation point goes (ADR 0058, amendment 2026-12-10, #614,
//! section P.8).
//!
//! A write pass does not give its points a position. The snapshot that carries a hand value also
//! names the lanes the pass is writing (`Mixer::writing`) under a step number
//! (`Session::write_serial`). When the mix adopts a snapshot with a new number, the first block it
//! renders while playing reports, for each named lane, **the read position of that lane's stage at
//! the block's first sample** (the sample where the new value took effect) through one ring of
//! [`WRITE_STAMPS`] reports. The interface writes each point at its report; a report that does not
//! fit is dropped and counted, and its point is not written (limit L9).
//!
//! Installment A1 reports the lanes whose reads it moved: Volume, the trim lane and Mute. The
//! fader stage reads them `Δ_f` behind ([`crate::strip::fader_offset`], recomputed here from the
//! same per-block quantities the stage used: the strip's latency this block and its input bus's
//! arrival); a master's level stage and a VCA's own lanes read at offset 0 (a VCA's lane is a
//! shared control, stamped with no offset, P.9). Every other lane kind keeps the interface's stamp
//! until its installment moves its reads.
//!
//! Threads. The ring is made on the control thread ([`MixEngine::write_stamps`]); the audio thread
//! (the thread that calls [`MixEngine::render_active`]) is its only producer, and pushes without
//! waiting, allocating or locking; the render workers never touch it. The consumer, [`WriteStamps`],
//! belongs to the control or interface thread. The dropped count is one relaxed atomic.
//!
//! Holds, jumps and Stop (review of A1). Every lane a snapshot names reports at each new step,
//! moved or not, so a lane held still is reported wherever another lane moves. Wherever a named
//! lane's reads jump (a loop wrap or a Locate reaching its stage), it reports where its reads ended
//! ([`StampKind::End`]) and where they go on ([`StampKind::Start`]); at the first stopped block after
//! playing, where they ended, then one [`StampKind::Stopped`] carrying the step in force. So the
//! interface writes a hold's end at a real read, never at a guessed one. A read below the pass's
//! floor (`Session::write_floor`: the render ordinal of the heard sample where the pass began, ADR
//! 0072 section 4.2; 0 before the heard position) is flagged `lead_in`.

use super::*;
use crate::stamp_ord::{AppliedOrd, OutputOrd, SourceOrd};
use std::sync::atomic::{AtomicU64, Ordering};

/// The reports the ring holds before the interface reads them (P.8).
pub const WRITE_STAMPS: usize = 1024;

/// A lane installment A1 stamps at application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StampLane {
    Volume,
    /// The track trim lane (`AutoParam::Plugin { slot: 255, param: "trim" }`).
    Trim,
    Mute,
}

impl StampLane {
    /// The lane `p` names, when the mix stamps it at application.
    #[must_use]
    pub fn of(p: &AutoParam) -> Option<StampLane> {
        match p {
            AutoParam::Volume => Some(StampLane::Volume),
            AutoParam::Mute => Some(StampLane::Mute),
            p if p.is_trim_lane() => Some(StampLane::Trim),
            _ => None,
        }
    }

    /// The lane's parameter.
    #[must_use]
    pub fn param(self) -> AutoParam {
        match self {
            StampLane::Volume => AutoParam::Volume,
            StampLane::Mute => AutoParam::Mute,
            StampLane::Trim => AutoParam::Plugin { slot: u8::MAX, param: "trim".into() },
        }
    }
}

/// What a report says (P.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampKind {
    /// The lane first took the value of the snapshot of step `serial` at `at` (the first sample
    /// rendered under it). Every lane the snapshot names reports, moved or not.
    Applied,
    /// The lane's stage read `at` last before a jump reached it (a loop wrap or a Locate) or before
    /// the mix stopped: the value in force there held through `at`.
    End,
    /// The lane's stage reads on from `at` with the value in force: after a jump, and at its first
    /// read at the pass's floor (render ordinal `Session::write_floor`) when its earlier reads lay
    /// below it.
    Start,
    /// The hand glide of the fader stage (decision 7) landed on its target at `at`: the stage holds
    /// the new value from there.
    GlideEnd,
    /// The mix stopped playing under the snapshot of step `serial` (`track`, `lane` and `at` carry
    /// nothing). Every report of the play is in the ring before it.
    Stopped,
    /// A relative grab of the Volume control (`grab`) took effect at `at` (ADR 0058 P.8 and P.11,
    /// the grab rule): its origin, the Volume in force at the stage there, is `origin_db`.
    Took,
}

/// The stage of a track a stamped lane acts at (#614 paths, design b.3): Volume and the trim lane
/// at the fader stage, Mute at the gate stage. A master's level stage and a VCA's own lanes are
/// their own tracks' stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Fader,
    Gate,
}

impl Stage {
    /// The stage `lane` acts at.
    #[must_use]
    pub fn of(lane: StampLane) -> Stage {
        if lane == StampLane::Mute { Stage::Gate } else { Stage::Fader }
    }

    /// Its place in a track's [`Runs`].
    fn index(self) -> usize {
        match self {
            Stage::Fader => 0,
            Stage::Gate => 1,
        }
    }
}

/// A track's runs, one per stage (design b.5, "Runs per `(track, stage)`"): the fader stage's
/// (Volume, the trim lane) and the gate stage's (Mute). A boundary renews only the runs of the
/// stages it reaches; a report carries its own stage's run.
pub(crate) type Runs = [u64; 2];

/// The run `lane`'s stage is in.
fn stage_run(runs: &mut Runs, lane: StampLane) -> &mut u64 {
    &mut runs[Stage::of(lane).index()]
}

/// The block of evidence an application was made in (#614 paths, design b.3, `AppId.ev`): its
/// slot in the writer's evidence ring and its generation (the block's sequence number, which no
/// later block in that slot repeats). [`EvRef::NONE`] when the writer keeps no evidence for it
/// (no Player confirms presentation, a report made without a block, Took and Stopped).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EvRef {
    pub slot: u32,
    pub generation: u64,
}

impl EvRef {
    pub const NONE: EvRef = EvRef { slot: u32::MAX, generation: 0 };
}

/// The identity of one application of a written lane (#614 paths, design b.3, `AppId`): the play,
/// the render ordinal `r` where its stage applied it, the stage, the lane and the evidence block
/// that produced it. Two applications reading the same source ordinal (a stage offset increase
/// reads it again) have different `r`; a cut made from evidence names that evidence's application,
/// never a later block's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AppId {
    /// The writer's play identity (raised at the first playing block after a stopped one).
    pub play: u64,
    pub r: i64,
    pub stage: Stage,
    pub lane: StampLane,
    pub ev: EvRef,
}

/// One report of the lane `lane` of `track`, named by the snapshot of step `serial`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WriteStamp {
    pub serial: u64,
    pub track: TrackId,
    pub lane: StampLane,
    pub at: Samples,
    pub kind: StampKind,
    /// The read lies below the pass's floor (`ordinal < Session::write_floor`, ADR 0072 section
    /// 4.2): before the heard sample where the pass began, or, with no heard position, before the
    /// first sample played since Play (the backward extension of the first piece, P.4).
    pub lead_in: bool,
    /// The render ordinal of the audio read at `at` (P.4's `k` less the stage's offset; 0 is the
    /// first sample rendered since Play).
    pub ordinal: SourceOrd,
    /// Where the fader stage's hand glide stood at `at`, in dB from its target (0 when no glide
    /// runs; for an Applied report that starts a glide, the value just before it: the glide's
    /// start). Fader stage lanes only; 0 for Mute, a master and a VCA.
    pub glide_db: f32,
    /// The identity of the tempo map the mix rendered the report under (`TempoMap::fingerprint` of
    /// the map in force at the block, ADR 0066 T2), so the interface converts the position from
    /// that map for every report kind (`stamps::report_position`). 0 for a report made without a
    /// block (tests, the Stopped report).
    pub map: u64,
    /// A [`StampKind::Took`] report's grab and origin (dB); 0 otherwise.
    pub grab: u64,
    pub origin_db: f32,
    /// The run of reads the report belongs to (ADR 0073 rule 3.10 as amended, item 5: "a persistent
    /// run identity"). Reports of one track with equal `run` are one unbroken run of its stage's
    /// reads. The mix changes it wherever a run begins (a jump's Start, the floor crossing, a new
    /// play), after a report of the track it could not deliver, and when told so from outside
    /// ([`MixEngine::break_write_runs`]). A lane whose report carries another `run` than its last
    /// one is broken before anything later is written, whether or not the cut's End and Start
    /// arrived. 0 for a report made without a block (tests, Took, Stopped).
    pub run: u64,
    /// The application was never presented (the converter discarded its output occurrence, or a
    /// Stop cleared it before it was heard): the report carries governing state only. The interface
    /// keeps its value, glide and release bookkeeping and writes no point for it; a cut End before
    /// it and a Start after it, at real reads, bound the unheard stretch, which keeps its previous
    /// automation. False for every report a Player confirmed and for a report made without one.
    pub unheard: bool,
    /// An End closing, or a Start opening, a write segment at a timing discontinuity of a live path
    /// (an unproven stretch's cut, the segment rule): the applications between it and its pair were
    /// rendered on a path whose presentation could not be established, not discarded by a Locate
    /// or a Stop. The interface bridges such a gap in Write mode (a straight line between the two
    /// confirmed values, the maintainer's ruling of 2026-12-17); nothing inside it is confirmed.
    pub segment: bool,
    /// The Main output render ordinal `q` that carries the application's effect (`k` plus the
    /// delay after the stage on its applicable path): the converter's consumption is judged there
    /// ([`confirm`]). Equal to `ordinal` for a report made without a block.
    pub output: OutputOrd,
    /// The last report of its point group (#614 paths, design b.5): the reports of one track, stage,
    /// lane and application published together, which the interface turns into one lane point,
    /// written once at this report. While a Player confirms presentation, the release marks each
    /// group's last report and the ring takes a group whole or not at all (step 4.3); a report made
    /// without one is a group of one (true).
    pub group_end: bool,
    /// The application the report is about ([`AppId`]). A report made without a block carries
    /// play 0, `r` equal to its ordinal and no evidence.
    pub app: AppId,
}

/// What a track's last playing block reported last: the read itself and what it was made under,
/// so a mapping that changes at a block boundary (a stage offset change: a latency change reads
/// samples again or skips them) ends the old run at the read actually reported, with the old run's
/// evidence, not the next block's.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LastRead {
    /// The play it was reported in ([`StampWriter`]'s play identity).
    play: u64,
    at: Samples,
    ordinal: SourceOrd,
    /// The render ordinal just after its block: the next block continues the render when it starts
    /// there.
    next: AppliedOrd,
    /// The step in force, the tempo map's identity, where the fader stage's glide stood (dB from
    /// its target then), and the lanes the run wrote, in order.
    serial: u64,
    map: u64,
    glide_db: f32,
    lanes: Lanes,
    /// The delay from source to Main output the read was made under.
    after: i64,
    /// The read's application: the render ordinal where its stage applied it, and the evidence
    /// block that made it (its `AppId`, with the play and the lane).
    r: i64,
    ev: EvRef,
}

/// The stamped lanes a track names, in order (at most one of each).
type Lanes = [Option<StampLane>; 3];

/// The stamped lanes `t` names, in its order.
fn named_lanes(t: &Track) -> Lanes {
    let mut v = [None; 3];
    for (slot, lane) in v.iter_mut().zip(t.mixer.writing.iter().filter_map(StampLane::of)) {
        *slot = Some(lane);
    }
    v
}

/// A track's report state across blocks (rule 3.10 as amended, item 5): the run each of its stages'
/// reports belong to and its last read. Kept in the strip (it goes on across plan adoptions with
/// it).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct StripRun {
    run: Runs,
    last: Option<LastRead>,
    /// A step became due in a block the strip did not process (skipped: recovery, the pool): its
    /// fader applied nothing then, so the step's Applied is reported at the strip's next processed
    /// block, where the stage applied it and its glide began (review of #614 r8, (c)).
    due: bool,
}

impl WriteStamp {
    /// A report of `kind` with no glide, `lead_in` from `ordinal`.
    #[must_use]
    pub fn new(kind: StampKind, serial: u64, track: TrackId, lane: StampLane, at: Samples, ordinal: SourceOrd) -> WriteStamp {
        WriteStamp {
            serial,
            track,
            lane,
            at,
            kind,
            lead_in: ordinal < SourceOrd::PLAY_START,
            ordinal,
            glide_db: 0.0,
            map: 0,
            grab: 0,
            origin_db: 0.0,
            run: 0,
            unheard: false,
            segment: false,
            output: OutputOrd::new(ordinal.get()),
            group_end: true,
            app: AppId { play: 0, r: ordinal.get(), stage: Stage::of(lane), lane, ev: EvRef::NONE },
        }
    }

    /// The same report about the application of play `play` applied at render ordinal `r`, made
    /// in the evidence block `ev`.
    #[must_use]
    pub fn of_application(self, play: u64, r: i64, ev: EvRef) -> WriteStamp {
        WriteStamp { app: AppId { play, r, ev, ..self.app }, ..self }
    }

    /// An [`StampKind::Applied`] report outside the lead-in.
    #[must_use]
    pub fn applied(serial: u64, track: TrackId, lane: StampLane, at: Samples) -> WriteStamp {
        WriteStamp::new(StampKind::Applied, serial, track, lane, at, SourceOrd::PLAY_START)
    }

    /// The same report flagged against the pass's floor ordinal `floor` (ADR 0072 section 4.2): a
    /// read below it is `lead_in` (never written).
    #[must_use]
    pub fn floored(self, floor: SourceOrd) -> WriteStamp {
        WriteStamp { lead_in: self.ordinal < floor, ..self }
    }

    /// The same report rendered under the tempo map whose fingerprint is `map`.
    #[must_use]
    pub fn mapped(self, map: u64) -> WriteStamp {
        WriteStamp { map, ..self }
    }

    /// The same report with the stage's glide at `at`.
    #[must_use]
    pub fn with_glide(self, glide_db: f32) -> WriteStamp {
        WriteStamp { glide_db, ..self }
    }

    /// The same report whose effect reaches Main `after` samples after its source ordinal.
    #[must_use]
    pub fn reaching(self, after: i64) -> WriteStamp {
        WriteStamp { output: OutputOrd::new(self.ordinal.get().saturating_add(after)), ..self }
    }
}

/// The write reports an engine omitted so far, by reason (each count never reset): their presentation
/// could not be established (a failed fill, a store full, evidence no longer kept); a writing
/// track's path to Main changed or had not settled (one per unproven stretch); a writing track's
/// output does not reach Main (one per play).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteOmissions {
    pub unconfirmed: u64,
    pub unsettled: u64,
    pub unrouted: u64,
}

/// The consumer of an engine's write stamps (control or interface thread).
pub struct WriteStamps {
    rx: rtrb::Consumer<WriteStamp>,
    dropped: Arc<AtomicU64>,
    omitted: Arc<AtomicU64>,
    unsettled: Arc<AtomicU64>,
    unrouted: Arc<AtomicU64>,
}

impl WriteStamps {
    /// Moves every report that has arrived into `out`, oldest first.
    pub fn drain(&mut self, out: &mut Vec<WriteStamp>) {
        while let Ok(x) = self.rx.pop() {
            out.push(x);
        }
    }

    /// Reports dropped so far because the ring was full (never reset).
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Reports omitted so far because their presentation could not be established (a failed fill,
    /// [`confirm`]); never reset.
    #[must_use]
    pub fn omitted(&self) -> u64 {
        self.omitted.load(Ordering::Relaxed)
    }

    /// Omissions so far because a writing track's path to Main changed or had not settled
    /// ([`confirm`]: one per unproven stretch); never reset.
    #[must_use]
    pub fn unsettled(&self) -> u64 {
        self.unsettled.load(Ordering::Relaxed)
    }

    /// Omissions so far because a writing track's output does not reach Main (one per play);
    /// never reset.
    #[must_use]
    pub fn unrouted(&self) -> u64 {
        self.unrouted.load(Ordering::Relaxed)
    }

    /// Every omission count, by reason.
    #[must_use]
    pub fn omissions(&self) -> WriteOmissions {
        WriteOmissions { unconfirmed: self.omitted(), unsettled: self.unsettled(), unrouted: self.unrouted() }
    }
}

/// The producer side, kept by the engine.
pub(crate) struct StampWriter {
    tx: rtrb::Producer<WriteStamp>,
    dropped: Arc<AtomicU64>,
    /// The last block rendered was playing.
    playing: bool,
    /// The step number of the last adopted snapshot.
    serial: u64,
    /// A snapshot with a new step number was adopted and has not rendered a playing block yet.
    due: bool,
    /// The last playing block's last read of every named lane: its [`StampKind::End`] reports if the
    /// next block is stopped (preallocated; the history is gone by then).
    ends: Vec<WriteStamp>,
    /// The playing block before that one's last reads: a lane it names that the next block does not
    /// ends at its entry here (preallocated; swapped with `ends` each block).
    prev: Vec<WriteStamp>,
    /// The last playing block's End reports that did not fit `ends`: counted as dropped at Stop,
    /// where they would have gone (item 5: "overflow of A1's Stop-end storage").
    ends_missed: u64,
    /// The last run identity given (ids only grow, so no run is ever named twice).
    next: u64,
    /// The run every track's reports carry at least: raised at a new play and when every run is
    /// broken from outside ([`MixEngine::break_write_runs`]).
    epoch: u64,
    /// The play identity: raised at the first playing block after a stopped one.
    play: u64,
    /// The report state of each Master and VCA track (they have no strip): its own run, by track
    /// (review B1 of S4: a run shared between them let one track's Start cut another's run). One
    /// entry per Master and VCA track of the active plan's session, made with the plan off the
    /// audio thread and swapped in at its adoption ([`BusRuns`]); the runs begin again at a new
    /// play.
    buses: BusRuns,
    /// The tracks whose runs were broken from outside ([`MixEngine::break_track_runs`]) and have
    /// not reported since: each one's next report begins a new run. Fixed storage, cleared at a new
    /// play (which breaks every run).
    breaks: [Option<TrackId>; TRACK_BREAKS],
    /// The reports held until their presentation is confirmed ([`confirm`]).
    confirm: confirm::Confirm,
}

/// Tracks whose runs can be broken one by one between two of their reports (fixed storage in the
/// writer). A break past them breaks every track's run instead: more is cut, nothing continues.
pub const TRACK_BREAKS: usize = 64;

/// The report state of every Master and VCA track of a session, in the session's order (as many as
/// the session has, never a fixed number). Made on the control thread with each plan
/// ([`BusRuns::prepare`]); the audio thread carries the runs over at adoption and swaps the storage
/// in, and the displaced storage returns in the plan's envelope to be freed off it. Beside each
/// entry, the block's delay from its stage to Main output (`D_after`): a master's from the inserts
/// of the masters after it, a VCA's through its least delayed member (rewritten every block). Last,
/// every track's path state ([`settle`]), by its index in the session.
#[derive(Default)]
pub(crate) struct BusRuns(
    Box<[(TrackId, StripRun)]>,
    Box<[i64]>,
    Box<[settle::Path]>,
    /// The plan's write path table (#614 design d.1); its first reader is the pivot (design k,
    /// commit 4), so nothing reads it yet.
    #[cfg_attr(not(test), allow(dead_code))]
    Box<crate::write_paths::WritePaths>,
);

impl BusRuns {
    /// Control thread (allocates): one entry per Master and VCA track of `s`, in order.
    pub(crate) fn prepare(s: &Session) -> BusRuns {
        let runs: Box<[(TrackId, StripRun)]> =
            s.tracks.iter().filter(|t| matches!(t.kind, TrackKind::Master | TrackKind::Vca)).map(|t| (t.id, StripRun::default())).collect();
        let after = vec![0; runs.len()].into_boxed_slice();
        let paths = s.tracks.iter().map(|t| settle::Path::of(t.id)).collect();
        BusRuns(runs, after, paths, Box::default())
    }

    /// Control thread: with the plan's write path table.
    pub(crate) fn with_paths(mut self, table: crate::write_paths::WritePaths) -> BusRuns {
        self.3 = Box::new(table);
        self
    }

    /// Audio thread: the delay after the stage of `track` this block, from its current figure
    /// (`i64::MAX`: none yet); nothing for a track it has no entry for.
    fn set_after(&mut self, track: TrackId, f: impl FnOnce(i64) -> i64) {
        if let Some(j) = self.0.iter().position(|(id, _)| *id == track)
            && let Some(a) = self.1.get_mut(j)
        {
            *a = f(*a);
        }
    }

    /// Audio thread, at adoption: each track's state from `old` (by track; bounded by the two
    /// plans' bus counts, no allocation).
    fn carry_from(&mut self, old: &BusRuns) {
        for (id, sr) in self.0.iter_mut() {
            if let Some((_, o)) = old.0.iter().find(|(o, _)| o == id) {
                *sr = *o;
            }
        }
        for p in self.2.iter_mut() {
            if let Some(o) = old.2.iter().find(|o| o.id == p.id) {
                *p = *o;
            }
        }
    }
}

impl StampWriter {
    /// The ring and its consumer (control thread: allocates).
    pub(crate) fn new() -> (StampWriter, WriteStamps) {
        let (tx, rx) = rtrb::RingBuffer::new(WRITE_STAMPS);
        let dropped = Arc::new(AtomicU64::new(0));
        let omitted = Arc::new(AtomicU64::new(0));
        let (unsettled, unrouted) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let writer = StampWriter {
            tx,
            dropped: Arc::clone(&dropped),
            playing: false,
            serial: 0,
            due: false,
            ends: Vec::with_capacity(WRITE_STAMPS),
            prev: Vec::with_capacity(WRITE_STAMPS),
            ends_missed: 0,
            next: 0,
            epoch: 0,
            play: 0,
            buses: BusRuns::default(),
            breaks: [None; TRACK_BREAKS],
            confirm: confirm::Confirm::new(Arc::clone(&omitted), Arc::clone(&unsettled), Arc::clone(&unrouted)),
        };
        (writer, WriteStamps { rx, dropped, omitted, unsettled, unrouted })
    }

    /// Audio thread, at adoption: the adopted snapshot's step number. A new nonzero number is due a
    /// report at its first rendered block; a snapshot replaced before rendering a sample took no
    /// effect and reports nothing.
    pub(crate) fn adopted(&mut self, serial: u64) {
        if serial != self.serial {
            self.serial = serial;
            self.due = serial != 0;
        }
    }

    /// Pushes `x` (into the held store while a Player confirms presentation, [`confirm`]); a report
    /// the ring or the store cannot hold is counted (P.8, L9). Whether it went.
    fn push(&mut self, x: WriteStamp) -> bool {
        let ok = if self.confirm.on { self.confirm.hold(x) } else { self.tx.push(x).is_ok() };
        // An End at a kept block's last application records that block's boundary as the writer's
        // own (CR4) when the ring accepts its group, not here ([`confirm`], step 4.3).
        if !ok {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    /// A new run identity, above every one given.
    fn fresh(&mut self) -> u64 {
        self.next = self.next.wrapping_add(1);
        self.next
    }

    /// The one place a track's report leaves (rule 3.10 as amended, item 5): it carries the track's
    /// run (`run`); a report the ring cannot hold is counted and breaks the run, so no later report
    /// of the track continues it.
    fn emit(&mut self, run: &mut u64, x: WriteStamp) {
        if !self.push(WriteStamp { run: (*run).max(self.epoch), ..x }) {
            *run = self.fresh();
        }
    }

    /// Keeps `x` (of the run `run`) as a lane's End report for a Stop at the next block; one that
    /// does not fit is counted as dropped if the Stop comes.
    fn cache_end(&mut self, run: u64, x: WriteStamp) {
        if self.ends.len() < self.ends.capacity() {
            let x = WriteStamp { run: run.max(self.epoch), ..x };
            self.ends.push(x);
        } else {
            self.ends_missed += 1;
        }
    }

    /// A stopped block, or a reset that ends the play ([`MixEngine::reset`]): at the first after
    /// playing, the last playing block's Ends and one Stopped; the next playing block begins a new
    /// play.
    pub(crate) fn stopped(&mut self) {
        self.due = false;
        if std::mem::replace(&mut self.playing, false) {
            for k in 0..self.ends.len() {
                let x = self.ends[k];
                self.push(x);
            }
            self.ends.clear();
            self.prev.clear();
            // The Ends that did not fit are reports lost here (item 5).
            self.dropped.fetch_add(std::mem::take(&mut self.ends_missed), Ordering::Relaxed);
            self.push(WriteStamp::new(StampKind::Stopped, self.serial, TrackId(0), StampLane::Volume, 0, SourceOrd::PLAY_START));
        }
    }

    /// Audio thread: every track's run is broken; the next report of every lane begins a new run
    /// (rule 3.10 as amended, item 5). Nothing is reported.
    pub(crate) fn break_runs(&mut self) {
        self.epoch = self.fresh();
    }

    /// Audio thread: `track`'s run is broken; its next report begins a new run, and no other
    /// track's run changes. With no room left to remember it, every track's run is broken.
    pub(crate) fn break_track(&mut self, track: TrackId) {
        if self.breaks.contains(&Some(track)) {
            return;
        }
        match self.breaks.iter_mut().find(|b| b.is_none()) {
            Some(b) => *b = Some(track),
            None => self.break_runs(),
        }
    }

    /// Whether `track`'s run was broken from outside since its last report (the mark is taken).
    fn take_break(&mut self, track: TrackId) -> bool {
        match self.breaks.iter_mut().find(|b| **b == Some(track)) {
            Some(b) => {
                *b = None;
                true
            }
            None => false,
        }
    }

    /// Audio thread, after every block of `frames` at render position `pos` (first ordinal
    /// `ordinal`) rendered `strips`. For each lane the snapshot names, at its stage's read
    /// positions: the [`StampKind::Applied`] report at the block's first sample when a new step is
    /// due, and an [`StampKind::End`] and [`StampKind::Start`] pair wherever the reads jump. At the
    /// first stopped block after playing, the last reads of the last playing block as
    /// [`StampKind::End`] and one [`StampKind::Stopped`]. Stopped otherwise, nothing (P.8:
    /// "Stopped, nothing is written").
    pub(crate) fn report<'a>(&mut self, at: ReportAt<'_>, strips: impl Iterator<Item = &'a mut Strip>) {
        if at.frames == 0 {
            return;
        }
        if at.stopped {
            self.stopped();
            return;
        }
        if !std::mem::replace(&mut self.playing, true) {
            // A new play: every run begins again, and no read of an earlier play is a last read.
            self.break_runs();
            self.play = self.epoch;
            for (_, sr) in self.buses.0.iter_mut() {
                *sr = StripRun::default();
            }
            self.breaks = [None; TRACK_BREAKS];
        }
        let due = std::mem::replace(&mut self.due, false);
        std::mem::swap(&mut self.ends, &mut self.prev);
        self.ends.clear();
        self.ends_missed = 0;
        let s = at.session;
        // The map the block was rendered under (ADR 0066 T2): every report carries its identity,
        // hashed at most once per block, at the first writing track (none when no track writes).
        let mut map = None;
        #[cfg(test)]
        let rows0 = general::ROWS.with(|r| r.borrow().len());
        // The delays after the Master and VCA stages (`D_after`, the #614 judgment's C3): a
        // master's chain and a VCA's least delayed member, gathered over the strips (bounded by
        // the strips and the session's Master and VCA tracks; no allocation).
        self.buses.1.fill(i64::MAX);
        self.buses.begin_paths(self.play);
        let mut chains = 0i64;
        for st in strips {
            let i = usize::from(st.track);
            let Some(t) = s.tracks.get(i) else { continue };
            match t.kind {
                TrackKind::Master => {
                    if !t.inactive {
                        let c = i64::try_from(st.master_chain).unwrap_or(i64::MAX);
                        chains = chains.saturating_add(c);
                        self.buses.set_after(t.id, |_| c);
                    }
                    continue;
                }
                TrackKind::Vca => continue,
                _ => {}
            }
            // Its output edge as the routing pass left it, and its fader offset (a VCA member's lane
            // acts at its fader, which reaches Main `A − Δ` later): settled after the pass.
            if !t.inactive {
                let delta = crate::strip::fader_offset(t, st, at.busses, s, false);
                self.buses.note_edge(i, t, st, &at, delta);
            }
            // A relative grab took its origin in this block: the interface rebases the gesture on it.
            if st.grab.id != 0 && st.grab.ordinal == at.ordinal.get() {
                let delta = crate::strip::fader_offset(t, st, at.busses, s, false);
                let k = SourceOrd::at_stage(at.ordinal, delta);
                // Its application: the block's first sample at the fader stage; a Took is never
                // cut, so it names no evidence.
                let x = WriteStamp::new(StampKind::Took, self.serial, t.id, StampLane::Volume, st.grab.at, k).floored(floor_of(s)).of_application(
                    self.play,
                    at.ordinal.get(),
                    EvRef::NONE,
                );
                self.push(WriteStamp { grab: st.grab.id, origin_db: st.grab.origin as f32, ..x }.reaching(main_after(&at)));
            }
            if t.mixer.writing.is_empty() {
                // Not named in this block: it keeps no last read, so a later resume is never cut
                // from a stale one.
                st.stamp_run.last = None;
                continue;
            }
            // The strip did not process this block (a skip): its stages applied nothing and its
            // glide state is the last processed block's, so nothing is reported from it; a step due
            // now is applied, and reported, at its next processed block (review of #614 r8, (c):
            // written is what was applied and heard).
            if st.obs_proc.processed_at == 0 || st.obs_proc.processed_ord != at.ordinal.get() {
                st.stamp_run.due |= due;
                continue;
            }
            let due = due || std::mem::take(&mut st.stamp_run.due);
            let glide = Glide { run: st.ramps.fader_last, target: st.ramps.fader.last_target() };
            let map = *map.get_or_insert_with(|| s.tempo.fingerprint());
            if self.take_break(t.id) {
                st.stamp_run.run = [self.fresh(), self.fresh()];
            }
            let delta = crate::strip::fader_offset(t, st, at.busses, s, false);
            #[cfg(test)]
            general::note(t, st, &at, delta, main_after(&at));
            self.lanes(&at, t, (delta, main_after(&at)), (st.cont.src.history(), st.cont.offset), due, glide, map, &mut st.stamp_run);
            // The segment rule: the block's first APPLICATION (render ordinal at the stage).
            self.buses.note_writing(i, t.id, at.ordinal.get());
        }
        // Each VCA through its steady members, then each writing strip's path decides its unproven
        // stretches (every strip's edge is known now).
        self.settle_vcas(s, main_after(&at));
        self.settle_strips(s, main_after(&at));
        // A master's level stage and a VCA's own lanes read at offset 0 (P.9); their glides are not
        // reported (A2). Each one's run is kept by track: its entry is its place among the
        // session's Master and VCA tracks (the storage was made from this session).
        // The inserts of the masters up to and including the one at hand (masters process Main in
        // track order; a master's level stage follows its own inserts).
        let mut through = 0i64;
        for (j, (i, t)) in s.tracks.iter().enumerate().filter(|(_, t)| matches!(t.kind, TrackKind::Master | TrackKind::Vca)).enumerate() {
            let figure = self.buses.1.get(j).copied().filter(|a| *a != i64::MAX && self.buses.0.get(j).is_some_and(|e| e.0 == t.id));
            let after = if t.kind == TrackKind::Master {
                through = through.saturating_add(figure.unwrap_or(0));
                chains.saturating_sub(through)
            } else {
                // No member, or no storage for this session: no member path; its own position.
                figure.unwrap_or(0)
            };
            if t.mixer.writing.is_empty() {
                // Not named in this block: it keeps no last read, as a strip.
                if let Some(e) = self.buses.0.get_mut(j).filter(|e| e.0 == t.id) {
                    e.1.last = None;
                }
                continue;
            }
            let map = *map.get_or_insert_with(|| s.tempo.fingerprint());
            match self.buses.0.get(j).copied().filter(|(id, _)| *id == t.id) {
                Some((id, mut sr)) => {
                    if self.take_break(t.id) {
                        sr.run = [self.fresh(), self.fresh()];
                    }
                    self.lanes(&at, t, (0, after), (at.history, 0), due, Glide::NONE, map, &mut sr);
                    self.buses.0[j] = (id, sr);
                    self.settle_bus(i, t, figure.is_some(), at.ordinal.get(), after);
                }
                None => {
                    // Not the storage of this session (no plan adopted since the ring was made):
                    // the track keeps no state, and its reports begin a new run at every block
                    // (more is cut, nothing continues across a cut it did not see).
                    let mut sr = StripRun { run: [self.fresh(), self.fresh()], last: None, due: false };
                    self.lanes(&at, t, (0, 0), (at.history, 0), due, Glide::NONE, map, &mut sr);
                }
            }
        }
        #[cfg(test)]
        general::add_chains(rows0, chains);
        self.end_unnamed();
        self.confirm.rendered_to(at.ordinal.plus(i64::try_from(at.frames).unwrap_or(i64::MAX)).get());
    }

    /// Audio thread, at a plan's adoption: its Master and VCA storage (`next`, made from its
    /// session) takes each track's state from the current one and replaces it; the displaced
    /// storage goes back in `next` (freed off the audio thread).
    pub(crate) fn adopt_buses(&mut self, next: &mut BusRuns) {
        next.carry_from(&self.buses);
        std::mem::swap(&mut self.buses, next);
    }

    /// A lane the last playing block named and this one does not (a Write track that leaves its mode,
    /// a lane a track stops writing, a released Touch lane that has reported its release) ends where
    /// its last read was: its cached End goes out now, once, since the cache is replaced by this
    /// block's. The interface closes the lane's hold there, so what the lane's old automation holds
    /// in the interval it is not named in survives, and a later write begins a new run (#826).
    /// Each End carries the run it closes (cached with it). A full cache names nothing reliably, and
    /// an End the ring cannot hold is lost: every run is broken then, so nothing written later
    /// continues a run across a cut that was not delivered (item 5). No allocation: the two caches
    /// are preallocated and swapped; the work is bounded by the cache's size.
    fn end_unnamed(&mut self) {
        if self.ends.len() >= self.ends.capacity() {
            self.break_runs();
            return;
        }
        for i in 0..self.prev.len() {
            let x = self.prev[i];
            if !self.ends.iter().any(|y| y.track == x.track && y.lane == x.lane) && !self.push(x) {
                self.break_runs();
            }
        }
    }

    /// One track's named lanes over the block, its stage `delta` behind, its fader stage's glide
    /// `glide`. Reports go in sample order: at a jump End then Start; at the first sample the Applied
    /// report of a due step; where the reads cross from lead-in to ordinal 0, Start; where the glide
    /// lands, GlideEnd.
    #[allow(clippy::too_many_arguments)]
    fn lanes(
        &mut self,
        at: &ReportAt<'_>,
        t: &Track,
        (delta, after): (usize, i64),
        src: (&crate::read_pos::History, Samples),
        due: bool,
        glide: Glide,
        map: u64,
        sr: &mut StripRun,
    ) {
        use crate::read_pos::Reads;
        // The stage's reads of the source positions (`src`: a strip's own history and its
        // continuation offset; the mix's render positions for the master and a VCA), as the fader
        // read them.
        let (history, offset) = src;
        let pos = at.pos.saturating_add(offset);
        // The render ordinal the history and its readers take (they count render samples without
        // naming the coordinate).
        let r0 = at.ordinal.get();
        let reads = Reads::new(history, r0, pos, delta, false);
        let k = SourceOrd::at_stage(at.ordinal, delta);
        let ord = |i: usize| k.plus(i64::try_from(i).unwrap_or(i64::MAX));
        // The read just before the block, for a jump at its first sample.
        let before = Reads::new(history, r0, pos, delta.saturating_add(1), false).at(0);
        // The pass's floor: the render ordinal of the heard sample where the pass began (ADR 0072
        // section 4.2; 0, the first sample rendered since Play, before the heard position). A read
        // below it is flagged; the lane's first read at it is reported (P.8: "the lane's first read
        // of played audio (render ordinal 0; with H2, the floor's ordinal)").
        let floor = floor_of(at.session);
        // The read at the floor, when the block's reads reach it from below. (At the block's first
        // sample only when there were reads below it before: a stage behind latency, or a floor on
        // a block boundary after earlier blocks of the play, render ordinal 0 being its first.)
        let first = k > SourceOrd::PLAY_START;
        let cross = ((k < floor && k.plus(i64::try_from(at.frames).unwrap_or(i64::MAX)) > floor) || (k == floor && (delta > 0 || first)))
            .then(|| usize::try_from(floor.since(k)).unwrap_or(usize::MAX));
        let land = glide.lands(at.frames);
        let serial = self.serial;
        // Each report's application (#614 paths, design b.3, `AppId`): the render ordinal where the
        // stage applied the read (`o + Δ`) and the evidence block that made it: this block's (kept
        // after its reports, [`confirm::Confirm::next_ref`]), or, for a jump's End at the read just
        // before the block, the block that read it (the track's last block, when it continued the
        // render here; none otherwise).
        let delta_i = i64::try_from(delta).unwrap_or(i64::MAX);
        let this_ev = self.confirm.next_ref();
        let last_ev = sr.last.filter(|l| l.play == self.play && l.next == at.ordinal).map_or(EvRef::NONE, |l| l.ev);
        // Every report through the shared path (item 5); a Start begins a new run of each stage it
        // reaches, once per stage (its lanes of one stage share it).
        let push = |w: &mut Self, run: &mut Runs, kind: StampKind, x: Samples, o: SourceOrd, g: f32| {
            if kind == StampKind::Start {
                let mut renewed = [false; 2];
                for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
                    let s = Stage::of(lane).index();
                    if !std::mem::replace(&mut renewed[s], true) {
                        run[s] = w.fresh();
                    }
                }
            }
            let ev = if o < k { last_ev } else { this_ev };
            for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
                let g = if lane == StampLane::Mute { 0.0 } else { g };
                let x = WriteStamp::new(kind, serial, t.id, lane, x, o).with_glide(g).floored(floor).mapped(map).reaching(after);
                w.emit(stage_run(run, lane), x.of_application(w.play, o.get().saturating_add(delta_i), ev));
            }
        };
        let mut run = sr.run;
        let mut i = 0;
        let mut prev = before;
        // The placement-mapping break (beside P.8's material jumps): where the render goes on but
        // the stage's source ordinals do not continue from the read its last block reported (a
        // stage offset change reads samples again or skips them), the old run ends at that read,
        // with the old run's evidence, and the new one starts at its first read, or at the floor
        // crossing where its first read lies below the floor (one Start on the floor, not two).
        if let Some(l) = sr.last.filter(|l| l.play == self.play && l.next == at.ordinal && l.ordinal.plus(1) != k) {
            self.end_last(&mut run, t, l, floor, false);
            let x0 = reads.at(0);
            let crossing = k == floor && (delta > 0 || first);
            if !crossing && k >= floor {
                push(self, &mut run, StampKind::Start, x0, k, glide.db(0));
            }
            prev = x0.saturating_sub(1);
        }
        // The block's read segments: the evidence a cut at any of its samples is made from.
        let mut segs = confirm::Segments::default();
        // The runs at the block's first read (after a mapping break's Start); each Start inside the
        // block notes where it renewed them, so a cut at any sample carries that sample's run.
        let run0 = run.map(|r| r.max(self.epoch));
        loop {
            let (x, end) = reads.segment(i, at.frames);
            segs.note(i, x);
            let jumped = x != prev.saturating_add(1);
            if jumped {
                match i.checked_sub(1) {
                    Some(j) => push(self, &mut run, StampKind::End, prev, ord(i).plus(-1), glide.db(j)),
                    // At the block's first sample the End is the previous block's last application:
                    // made from that block's own report (its step, map, glide and output delay, and
                    // only for the lanes it named), never this block's (review of steps 4.2 and
                    // 4.2b, CR6). A lane this block names and the previous did not has no
                    // application there to end; one it no longer names is ended by its cached End
                    // ([`Self::end_unnamed`]). With no last read kept (a track whose state is not
                    // kept, a lane not named before), the End is made from the read before the
                    // block, as it was.
                    None => match sr.last.filter(|l| l.play == self.play && l.next == at.ordinal) {
                        Some(l) => self.end_last(&mut run, t, l, floor, true),
                        None => push(self, &mut run, StampKind::End, prev, ord(0).plus(-1), glide.before_db()),
                    },
                }
                push(self, &mut run, StampKind::Start, x, ord(i), glide.db(i));
                segs.renew(i, run.map(|r| r.max(self.epoch)));
            }
            // A crossing at the block's first sample comes before a due step's Applied, so the
            // Applied is the new run's (its value took effect at the run's first read), never a
            // point of the run the crossing closes. Where the reads also jump at that sample, the
            // jump's Start above already begins the run there: one Start per application (I3).
            if i == 0 && cross == Some(0) && !jumped {
                push(self, &mut run, StampKind::Start, x, ord(0), glide.db(0));
                segs.renew(0, run.map(|r| r.max(self.epoch)));
            }
            if i == 0 && due {
                push(self, &mut run, StampKind::Applied, x, ord(0), glide.start_db());
            }
            // The crossing and the landing inside this segment, in sample order. A crossing at the
            // segment's first read where the reads jump is the jump's Start already (I3, at any
            // sample of the block: review of steps 4.2 and 4.2b, CR1).
            let mut inside = [
                cross.filter(|c| *c > 0 && (i..end).contains(c) && !(jumped && *c == i)).map(|c| (c, StampKind::Start)),
                land.filter(|l| (i..end).contains(l)).map(|l| (l, StampKind::GlideEnd)),
            ];
            // Two at most: one compare puts them in order (a crossing first when both fall at once).
            if let [Some((a, _)), Some((b, _))] = inside
                && b < a
            {
                inside.swap(0, 1);
            }
            for (c, kind) in inside.into_iter().flatten() {
                push(self, &mut run, kind, reads.at(c), ord(c), if kind == StampKind::GlideEnd { 0.0 } else { glide.db(c) });
                if kind == StampKind::Start {
                    segs.renew(c, run.map(|r| r.max(self.epoch)));
                }
            }
            if end >= at.frames {
                break;
            }
            prev = reads.at(end - 1);
            i = end;
        }
        let li = at.frames - 1;
        let last = reads.at(li);
        let r_last = r0.saturating_add(i64::try_from(li).unwrap_or(i64::MAX));
        for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
            let g = if lane == StampLane::Mute { 0.0 } else { glide.db(li) };
            let x = WriteStamp::new(StampKind::End, serial, t.id, lane, last, ord(li)).with_glide(g).floored(floor).mapped(map).reaching(after);
            self.cache_end(*stage_run(&mut run, lane), x.of_application(self.play, r_last, this_ev));
        }
        sr.run = run;
        let next = at.ordinal.plus(i64::try_from(at.frames).unwrap_or(i64::MAX));
        sr.last = Some(LastRead {
            play: self.play,
            at: last,
            ordinal: ord(li),
            next,
            serial,
            map,
            glide_db: glide.db(li),
            lanes: named_lanes(t),
            after,
            r: r_last,
            ev: this_ev,
        });
        let ev = confirm::Evidence {
            play: 0,
            track: t.id,
            k0: k,
            after,
            frames: at.frames,
            segs,
            glide,
            serial,
            map,
            floor,
            run: run0,
            lanes: named_lanes(t),
            seq: 0,
            r0,
            app_play: self.play,
            slot: 0,
            ended: 0,
            cut: [[0; 2]; 3],
        };
        self.confirm.note(ev);
    }

    /// The End of every lane the old run of `t` wrote at the read its last block reported last
    /// (`l`), in the run `run`: where a mapping that changed at a block boundary ended. It carries
    /// the old block's step, map and glide, never the new block's.
    /// With `still`, only the lanes `t` names now (one it no longer names is ended by its cached
    /// End, [`Self::end_unnamed`]).
    fn end_last(&mut self, run: &mut Runs, t: &Track, l: LastRead, floor: SourceOrd, still: bool) {
        for lane in l.lanes.into_iter().flatten() {
            if still && !t.mixer.writing.iter().filter_map(StampLane::of).any(|x| x == lane) {
                continue;
            }
            let g = if lane == StampLane::Mute { 0.0 } else { l.glide_db };
            let x =
                WriteStamp::new(StampKind::End, l.serial, t.id, lane, l.at, l.ordinal).with_glide(g).floored(floor).mapped(l.map).reaching(l.after);
            // The old block's application, never the new block's.
            self.emit(stage_run(run, lane), x.of_application(l.play, l.r, l.ev));
        }
    }
}

/// A fader stage's hand glide over the block just rendered: its run and its target (the target at
/// the block's last sample, which the glide is measured against).
#[derive(Clone, Copy)]
struct Glide {
    run: crate::hand::RampRun,
    target: f64,
}

impl Glide {
    const NONE: Glide = Glide { run: crate::hand::RampRun::NONE, target: 0.0 };

    /// Where the glide stands at sample `i`, in dB from its target (0 when none runs).
    fn db(self, i: usize) -> f32 {
        if self.run.ramp.idle() {
            return 0.0;
        }
        ratio_db(self.run.at(i, self.target), self.target)
    }

    /// Where the glide stood at the sample before the block.
    fn before_db(self) -> f32 {
        ratio_db(self.run.before(self.target), self.target)
    }

    /// For an Applied report: where a glide starting in this block starts (the value before its
    /// first sample), else where it stands at the first sample.
    fn start_db(self) -> f32 {
        if self.run.ramp.starts() { self.before_db() } else { self.db(0) }
    }

    /// The sample of the block where the glide lands on its target, if it lands inside it.
    fn lands(self, frames: usize) -> Option<usize> {
        let r = self.run.ramp.running_for();
        (!self.run.ramp.idle() && r >= 1 && r <= frames).then(|| r - 1)
    }
}

/// `h` against `t` in dB; 0 when either is not a positive gain (a fader at -inf steps, it does not
/// glide in dB).
fn ratio_db(h: f64, t: f64) -> f32 {
    if h > 0.0 && t > 0.0 { (20.0 * (h / t).log10()) as f32 } else { 0.0 }
}

/// The delay from a strip's source ordinal to Main output on a settled Main path: the plan's
/// compensation `A` (`q = r + D_after = (k + Δ) + (A − Δ) = k + A`); with delay compensation off,
/// nothing is offset (`Δ = 0`) and Main is delayed by the master chain alone, `M` (ADR 0072 rule
/// 2.16): `ReportAt::latency` carries whichever is in force.
fn main_after(at: &ReportAt<'_>) -> i64 {
    i64::try_from(at.latency).unwrap_or(i64::MAX)
}

/// The pass's floor (`Session::write_floor`, ADR 0072 section 4.2): the render ordinal of the heard
/// sample where the pass began, which a report's source ordinal is compared with (no take shift
/// moves a report on this path).
fn floor_of(s: &Session) -> SourceOrd {
    SourceOrd::new(s.write_floor)
}

/// What a report reads of the block just rendered.
pub(crate) struct ReportAt<'a> {
    pub(crate) session: &'a Session,
    pub(crate) busses: &'a BusTable,
    pub(crate) history: &'a crate::read_pos::History,
    /// The render ordinal of the block's first sample: where its stages applied their values.
    pub(crate) ordinal: AppliedOrd,
    pub(crate) pos: Samples,
    pub(crate) frames: usize,
    pub(crate) stopped: bool,
    /// Main's compensation for the heard position this block (`HeardBlock::latency`): the plan's
    /// compensation `A` (Main's arrival plus the master inserts) with delay compensation on, the
    /// master chain's latency `M` with it off (ADR 0072 rule 2.16).
    pub(crate) latency: usize,
    /// Main's arrival this block: what a strip's output edge into Main is delayed to (less the
    /// strip's own latency) once it has settled.
    pub(crate) main_arrival: usize,
}

impl MixEngine {
    /// Audio thread: breaks every track's write pass run (rule 3.10 as amended, item 5): the next
    /// report of every lane begins a new run, so nothing written after it continues a run across
    /// a discontinuity the mix did not render (the Player discarding rendered samples). Nothing is
    /// reported.
    pub fn break_write_runs(&mut self) {
        if let Some(w) = self.stamps.as_mut() {
            w.break_runs();
        }
    }

    /// Audio thread: breaks `track`'s write pass run alone (rule 3.10 as amended, item 5): the next
    /// report of each of its lanes begins a new run; every other track's run goes on. Nothing is
    /// reported. (The per-track form of [`MixEngine::break_write_runs`], for a discontinuity that
    /// only one track's reports crossed.)
    pub fn break_track_runs(&mut self, track: TrackId) {
        if let Some(w) = self.stamps.as_mut() {
            w.break_track(track);
        }
    }

    /// The consumer of this engine's write stamps (P.8), made on the control thread before the
    /// engine goes to the audio thread. A second call replaces the ring: the earlier consumer
    /// receives nothing more.
    pub fn write_stamps(&mut self) -> WriteStamps {
        let (mut writer, reader) = StampWriter::new();
        if let Some(p) = self.plan.as_deref() {
            writer.buses = BusRuns::prepare(&p.session);
        }
        self.stamps = Some(writer);
        reader
    }
}

/// Test only: for each writing strip routed to Main and each block, the output ordinal of its first
/// sample by the ordinary-track shortcut (`q = k + A`, what its reports carry) and by the general
/// calculation from the executed routing state (`q = r + D_after`: the render ordinal where its
/// fader applied, the delay its output edge into Main reads at, every active master's inserts).
#[cfg(test)]
pub(crate) mod general {
    use super::*;

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Row {
        pub(crate) track: TrackId,
        pub(crate) k0: i64,
        pub(crate) shortcut: i64,
        pub(crate) general: i64,
    }

    thread_local! {
        pub(super) static ROWS: std::cell::RefCell<Vec<Row>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// The rows kept so far (taken).
    pub(crate) fn take() -> Vec<Row> {
        ROWS.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }

    pub(super) fn note(t: &Track, st: &Strip, at: &ReportAt<'_>, delta: usize, after: i64) {
        if t.mixer.output != Route::Main {
            return;
        }
        let r0 = at.ordinal.get();
        let k0 = r0 - i64::try_from(delta).unwrap_or(i64::MAX);
        let edge = i64::try_from(st.edges.first().map_or(0, |e| e.eff)).unwrap_or(i64::MAX);
        ROWS.with(|r| r.borrow_mut().push(Row { track: t.id, k0, shortcut: k0 + after, general: r0 + edge }));
    }

    /// The masters' inserts, after every strip's fader, added to the block's rows.
    pub(super) fn add_chains(from: usize, chains: i64) {
        ROWS.with(|r| r.borrow_mut().iter_mut().skip(from).for_each(|g| g.general += chains));
    }
}

#[path = "write_confirm.rs"]
pub(crate) mod confirm;

#[path = "write_settle.rs"]
pub(crate) mod settle;

#[cfg(test)]
#[path = "write_stamp_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stamp_rig.rs"]
mod stamp_rig;

#[cfg(test)]
#[path = "stamp_run_tests.rs"]
mod stamp_run_tests;

#[cfg(test)]
#[path = "latency_break_tests.rs"]
mod latency_break_tests;

#[cfg(test)]
#[path = "write_after_tests.rs"]
mod write_after_tests;

#[cfg(test)]
#[path = "write_settle_tests.rs"]
mod write_settle_tests;

#[cfg(test)]
#[path = "write_confirm_tests.rs"]
mod write_confirm_tests;
