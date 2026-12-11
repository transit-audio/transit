//! Request ownership (ADR 0062 section 4): every Player request the host submits is a tracked fact
//! until its own receipt, its frontier, an early terminal stage (Record only), a fault or the old
//! Player's retirement retires it; and the owed Stop, a Stop the Player refused without faulting,
//! with the monotonic time it was first owed. Each request is tracked separately: a record-off
//! never takes a Record's place, and every Stop and Locate is its own fact; a Locate keeps its
//! target with its sequence, in submission order (record section 14, requirement 3).
//!
//! Plain data, generic over the request's sequence so it is tested without a Player; the host
//! uses `transit_playback::action_lane::Sequence`. Retirement is independent of the phase: the
//! ledger says which fact a receipt retired, and the matrix (`super::next`) says what that changes.
//!
//! Two adapter contracts, both tested here:
//! - **Sequences are Player-local.** Each Player's action lane numbers its requests from zero, so a
//!   sequence means nothing without the Player it came from. The ledger keeps a runtime number:
//!   the host reads it ([`Ledger::runtime`]) when it drains a Player and passes it back with every
//!   receipt, frontier and stage it applies, including those it queued for after the refresh. At
//!   the old Player's actual retirement the host calls [`Ledger::retire_runtime`], which retires
//!   every fact and moves to a new runtime number, so an old Player's drained notice, queued effect
//!   or frontier can never retire a fact of the new Player, even with an equal sequence. The
//!   contract the host's adapter must meet for that to hold: the originating runtime is preserved
//!   through every drain and every queued effect; stale work is rejected before it reaches the
//!   lifecycle (the reducer never sees it); the number advances at the old Player's actual
//!   retirement, never earlier or later; and queued work never takes the runtime current at the
//!   time it is applied, only the one it was drained under.
//! - **A reset generation is not request retirement.** A session replaced on the same Player
//!   changes the host's reset generation (held and deferred work, copies and editor edits), never
//!   the ledger: every request fact stays tracked until its own receipt, frontier or stage, a
//!   fault, or the Player's retirement. Nothing here reads the reset generation. The reset's Stop
//!   does close the current start group, as every Stop does; closing a group retires none of its
//!   members.

use super::intent::{AppliedEvidence, ContinuationKind, EvidenceOutcome, Intentions, PendingPosition, PositionOrigin, PositionTarget};
use super::types::{OWED_STOP_DEADLINE, StartGroup, Tracked};
use std::time::Duration;
use transit_playback::record::start::Ticket;
use transit_time::Samples;

/// The tracked requests and the owed Stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger<S> {
    /// The runtime number of the Player whose requests these are; moved by
    /// [`Ledger::retire_runtime`].
    runtime: u64,
    /// The current start group's tracked members and its `applied` bit.
    members: Vec<S>,
    applied: bool,
    /// Members of closed groups still tracked: they retire on their receipts and lend the current
    /// group nothing.
    closed: Vec<S>,
    /// Record requests, each with its ticket (an older pass's Record can still be tracked).
    records: Vec<(S, Ticket)>,
    record_offs: Vec<S>,
    /// The record-off RecordEnding submitted to end the current pass (ADR 0069 section 9.2),
    /// tracked among `record_offs`: its receipt alone is R7 or R8 in RecordEnding.
    ending: Option<S>,
    stops: Vec<S>,
    /// Each tracked Locate with its target, oldest first.
    locates: Vec<(S, Samples)>,
    releases: Vec<S>,
    set_loops: Vec<S>,
    render_play: Option<S>,
    render_stops: Vec<S>,
    /// When the owed Stop was first owed; repeated stop requirements keep the earliest.
    owed_since: Option<Duration>,
    /// ADR 0043 slice 1: the pending position intentions, observational only (`super::intent`).
    /// Nothing that submits, retires, counts or blocks reads them.
    intentions: Intentions<S>,
    /// Tests: the newest Stop (ordinary or the render's) ever submitted to this runtime, kept after
    /// it retires, so the invariant check can tell an executable Record from a cancelled one.
    #[cfg(test)]
    newest_submitted_stop: Option<S>,
    /// Tests: the newest record-off ever submitted to this runtime, kept after it retires (it
    /// cancels the record start before it is sent, as a Stop does).
    #[cfg(test)]
    newest_submitted_record_off: Option<S>,
}

impl<S> Default for Ledger<S> {
    fn default() -> Self {
        Self {
            runtime: 0,
            members: Vec::new(),
            applied: false,
            closed: Vec::new(),
            records: Vec::new(),
            record_offs: Vec::new(),
            ending: None,
            stops: Vec::new(),
            locates: Vec::new(),
            releases: Vec::new(),
            set_loops: Vec::new(),
            render_play: None,
            render_stops: Vec::new(),
            owed_since: None,
            intentions: Intentions::default(),
            #[cfg(test)]
            newest_submitted_stop: None,
            #[cfg(test)]
            newest_submitted_record_off: None,
        }
    }
}

/// Which fact an action receipt retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retired {
    /// A Play-family start; `current` when it was a member of the current group.
    Start {
        current: bool,
    },
    /// A Record, with its ticket.
    Record(Ticket),
    RecordOff,
    /// The record-off RecordEnding submitted to end the current pass (ADR 0069 section 9.2).
    EndingRecordOff,
    Locate,
    SetLoop,
    RenderPlay,
    /// No live fact: the receipt has no lifecycle effect (its refusal text is still shown once).
    Nothing,
}

/// What the acknowledgment frontiers retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrontierRetired {
    /// At least one Stop (ordinary or the render's) retired.
    pub stops: bool,
    /// At least one release retired.
    pub release: bool,
}

/// Remove `s` from `v`; true when it was there.
fn take<S: PartialEq>(v: &mut Vec<S>, s: &S) -> bool {
    match v.iter().position(|x| x == s) {
        Some(i) => {
            v.remove(i);
            true
        }
        None => false,
    }
}

impl<S: Copy + Ord> Ledger<S> {
    /// A Play-family start joins the current group.
    pub fn start(&mut self, s: S) {
        self.members.push(s);
    }

    /// The current group is closed: its members stay tracked, its `applied` bit is dropped.
    pub fn close_group(&mut self) {
        self.closed.append(&mut self.members);
        self.applied = false;
    }

    /// A new current group (the old one closed first).
    pub fn new_group(&mut self) {
        self.close_group();
    }

    /// R1 in StartPending: a member of the current group applied.
    pub fn group_applied(&mut self) {
        self.applied = true;
    }

    pub fn record(&mut self, s: S, ticket: Ticket) {
        self.records.push((s, ticket));
    }

    pub fn record_off(&mut self, s: S) {
        self.record_offs.push(s);
        #[cfg(test)]
        {
            self.newest_submitted_record_off = self.newest_submitted_record_off.max(Some(s));
        }
    }

    /// The record-off entering RecordEnding submitted is tracked as the one that ends the current
    /// pass (ADR 0069 section 9.2), replacing any earlier one so marked.
    pub fn ending_record_off(&mut self, s: S) {
        self.record_off(s);
        self.ending = Some(s);
    }

    /// The record-off that ends the current pass is still tracked.
    pub fn ending_tracked(&self) -> bool {
        self.ending.is_some()
    }

    /// A submitted Locate is tracked with its target (a local one of reset generation zero; the
    /// host's adapter uses [`Ledger::locate_from`]).
    pub fn locate(&mut self, s: S, at: Samples) {
        self.locate_from(s, at, PositionOrigin::default());
    }

    /// A submitted Locate is tracked with its target; its position intention is kept with
    /// `origin`, its runtime and an unresolved applied epoch (observational).
    pub fn locate_from(&mut self, s: S, at: Samples, origin: PositionOrigin) {
        self.locates.push((s, at));
        self.intentions.locate(self.runtime, s, at, origin);
    }

    pub fn release(&mut self, s: S) {
        self.releases.push(s);
    }

    pub fn set_loop(&mut self, s: S) {
        self.set_loops.push(s);
    }

    pub fn render_play(&mut self, s: S) {
        self.render_play = Some(s);
    }

    /// A submitted Stop is tracked; it satisfies the coalesced owed Stop.
    pub fn stop(&mut self, s: S) {
        self.stops.push(s);
        self.owed_since = None;
        #[cfg(test)]
        {
            self.newest_submitted_stop = self.newest_submitted_stop.max(Some(s));
        }
    }

    /// A render Stop is tracked; it satisfies the coalesced owed Stop.
    pub fn render_stop(&mut self, s: S) {
        self.render_stops.push(s);
        self.owed_since = None;
        #[cfg(test)]
        {
            self.newest_submitted_stop = self.newest_submitted_stop.max(Some(s));
        }
    }

    /// A Stop the Player refused without faulting is owed from `now`; an earlier unsent deadline
    /// is kept.
    pub fn owe_stop(&mut self, now: Duration) {
        self.owed_since.get_or_insert(now);
    }

    /// The owed Stop's deadline has passed at `now` (checked before a retry).
    pub fn owed_deadline_passed(&self, now: Duration) -> bool {
        self.owed_since.is_some_and(|since| now.saturating_sub(since) >= OWED_STOP_DEADLINE)
    }

    /// The runtime number the host tags what it drains from the current Player with.
    pub fn runtime(&self) -> u64 {
        self.runtime
    }

    /// Retire the fact an action receipt with sequence `s`, drained from the Player of `runtime`,
    /// acknowledges. A receipt of another runtime (a retired Player's) retires nothing.
    pub fn receipt(&mut self, runtime: u64, s: S) -> Retired {
        if runtime != self.runtime {
            return Retired::Nothing;
        }
        if take(&mut self.members, &s) {
            return Retired::Start { current: true };
        }
        if take(&mut self.closed, &s) {
            return Retired::Start { current: false };
        }
        if let Some(i) = self.records.iter().position(|(x, _)| *x == s) {
            return Retired::Record(self.records.remove(i).1);
        }
        if take(&mut self.record_offs, &s) {
            if self.ending == Some(s) {
                self.ending = None;
                return Retired::EndingRecordOff;
            }
            return Retired::RecordOff;
        }
        if let Some(i) = self.locates.iter().position(|(x, _)| *x == s) {
            self.locates.remove(i);
            self.intentions.retire_locate(runtime, s);
            return Retired::Locate;
        }
        if take(&mut self.set_loops, &s) {
            return Retired::SetLoop;
        }
        if self.render_play == Some(s) {
            self.render_play = None;
            return Retired::RenderPlay;
        }
        Retired::Nothing
    }

    /// A Failed or Cancelled stage of `ticket`, read from the Player of `runtime`, retires its
    /// Record early; true when one was tracked.
    pub fn terminal_stage(&mut self, runtime: u64, ticket: Ticket) -> bool {
        if runtime != self.runtime {
            return false;
        }
        let before = self.records.len();
        self.records.retain(|(_, t)| *t != ticket);
        self.records.len() != before
    }

    /// The acknowledgment frontiers (stop, release) of the Player of `runtime` retire every Stop
    /// and release at or before them. Another runtime's frontiers retire nothing.
    pub fn frontiers(&mut self, runtime: u64, stop: S, release: S) -> FrontierRetired {
        if runtime != self.runtime {
            return FrontierRetired::default();
        }
        let (stops, renders, releases) = (self.stops.len(), self.render_stops.len(), self.releases.len());
        self.stops.retain(|s| *s > stop);
        self.render_stops.retain(|s| *s > stop);
        self.releases.retain(|s| *s > release);
        FrontierRetired { stops: self.stops.len() != stops || self.render_stops.len() != renders, release: self.releases.len() != releases }
    }

    /// A fault or shutdown: every fact and the owed Stop retired, every group closed. The Player
    /// (and so the runtime number) stays.
    pub fn retire_all(&mut self) {
        *self = Self { runtime: self.runtime, ..Self::default() };
    }

    /// The old Player's actual retirement: every fact retired and a new runtime number, so nothing
    /// drained from the old Player can act on the new one's requests.
    pub fn retire_runtime(&mut self) {
        *self = Self { runtime: self.runtime.wrapping_add(1), ..Self::default() };
    }

    /// Observational: the continuation the phase carries after a transition
    /// ([`super::intent::continuation_of`]), with the reset and source generations it was admitted
    /// under. Changes nothing the ledger submits, retires, counts or blocks on.
    pub fn observe_continuation(
        &mut self,
        continuation: Option<(ContinuationKind, PositionTarget)>,
        reset_generation: u64,
        source_generation: Option<u64>,
    ) {
        self.intentions.observe(continuation, reset_generation, source_generation);
    }

    /// Application evidence (ruling 7): the matching live Locate's applied epoch is filled from
    /// it; evidence of another runtime or of a retired Locate creates nothing.
    pub fn applied_evidence(&mut self, evidence: &AppliedEvidence<S>) -> EvidenceOutcome {
        self.intentions.applied(evidence)
    }

    /// The host's evidence lane of `runtime` lost records: the live Locates of that runtime still
    /// unresolved are marked [`super::intent::AppliedEpoch::Lost`]. Returns how many.
    pub fn evidence_lost(&mut self, runtime: u64) -> usize {
        if runtime != self.runtime {
            return 0;
        }
        self.intentions.evidence_lost(runtime)
    }

    /// The effective latest position intention (record section 2, pending-locate equivalence):
    /// the live position operation admitted last, a tracked Locate or Park's or Resume's
    /// continuation. An older outstanding operation to the same position is not it.
    pub fn effective_position_intention(&self) -> Option<&PendingPosition<S>> {
        self.intentions.effective()
    }

    /// Every live position operation: the tracked Locates oldest first, then the continuation.
    pub fn pending_positions(&self) -> impl Iterator<Item = &PendingPosition<S>> {
        self.intentions.pending()
    }

    /// The tracked requests, counted, as the matrix reads them.
    pub fn tracked(&self) -> Tracked {
        let n = |v: &Vec<S>| u32::try_from(v.len()).unwrap_or(u32::MAX);
        Tracked {
            starts: n(&self.members).saturating_add(n(&self.closed)),
            record: !self.records.is_empty(),
            record_off: !self.record_offs.is_empty(),
            stops: n(&self.stops),
            locates: u32::try_from(self.locates.len()).unwrap_or(u32::MAX),
            release: !self.releases.is_empty(),
            set_loop: !self.set_loops.is_empty(),
            render_play: self.render_play.is_some(),
            render_stops: n(&self.render_stops),
        }
    }

    /// Tests: each tracked Locate's sequence and target, oldest first (record section 14,
    /// requirement 3: a tracked Locate keeps its sequence and target).
    #[cfg(test)]
    pub fn locates(&self) -> &[(S, Samples)] {
        &self.locates
    }

    /// Tests: forget every position intention (the observational-invariant test compares a ledger
    /// that keeps them with one that does not).
    #[cfg(test)]
    pub fn forget_intentions(&mut self) {
        self.intentions = Intentions::default();
    }

    /// Tests: the tickets of the tracked Records, oldest first.
    #[cfg(test)]
    pub fn record_tickets(&self) -> Vec<Ticket> {
        self.records.iter().map(|(_, ticket)| *ticket).collect()
    }

    /// Tests: a tracked Record that can still execute, one submitted after the newest Stop and the
    /// newest record-off this runtime was sent. A Record submitted before a Stop never executes:
    /// `Player::stop` cancels the record start before it submits, and the lane refuses every action
    /// before the Stop. A Record submitted before a record-off never starts either:
    /// `Player::set_recording(false)` cancels the record start before it submits, so the Record's
    /// handler refuses it (a pass finalized before the audio side took its Record). Such a Record
    /// may still await its receipt.
    #[cfg(test)]
    pub fn executable_record(&self) -> bool {
        let cancelled_after = |s: &S| self.newest_submitted_stop.max(self.newest_submitted_record_off).is_some_and(|newest| newest > *s);
        self.records.iter().any(|(s, _)| !cancelled_after(s))
    }

    /// The current start group.
    pub fn group(&self) -> StartGroup {
        StartGroup { members: u32::try_from(self.members.len()).unwrap_or(u32::MAX), applied: self.applied }
    }

    pub fn owed_since(&self) -> Option<Duration> {
        self.owed_since
    }

    /// The Play-family start `s` is still tracked (in the current group or a closed one).
    pub fn start_tracked(&self, s: S) -> bool {
        self.members.contains(&s) || self.closed.contains(&s)
    }

    /// The newest tracked Stop (the highest sequence), if any.
    pub fn newest_stop(&self) -> Option<S> {
        self.stops.iter().copied().max()
    }

    /// The Stop `s` is still tracked.
    pub fn stop_tracked(&self, s: S) -> bool {
        self.stops.contains(&s)
    }

    /// A Record of `ticket` is tracked.
    pub fn record_tracked(&self, ticket: Ticket) -> bool {
        self.records.iter().any(|(_, t)| *t == ticket)
    }

    /// Nothing is tracked and no Stop is owed.
    pub fn idle(&self) -> bool {
        self.tracked().none() && self.owed_since.is_none()
    }

    /// What `sync_allowed()` reads from the requests (record section 8): no start, Locate, Record
    /// or record-off tracked and no owed Stop. Stop and release do not block.
    pub fn sync_blocked(&self) -> bool {
        let t = self.tracked();
        t.starts > 0 || t.locates > 0 || t.record || t.record_off || self.owed_since.is_some()
    }
}

#[cfg(test)]
#[path = "ledger_tests.rs"]
mod ledger_tests;
