//! A realtime engine's side of the plan contract: [`MixEngine::adopt_plan`] (validate, then swap)
//! and [`MixEngine::render_active`] (render the active plan's tables). Neither allocates, frees,
//! locks, makes a system call, waits or calls a plug-in lifecycle function.

use super::plan::{ActivePlan, Attach, CellKind, CellLoc, PlanTables, Shape};
use super::tail::{DeviceLatency, RenderPhases, TailCtx, fold_latency};
use super::*;
use transit_rt::phase_marker::Phase;

/// The keys a pool block hands its plain path when the graph path fills the plan's own.
static NO_KEYS: KeyBank = KeyBank::EMPTY;

/// The main meter and the Session of an engine without a plan. Both initializations allocate (the
/// Session about 23 times), so neither may be first used on the audio thread. Today neither is: a
/// realtime engine is given a plan when it is made ([`MixEngine::realtime`]) and keeps one until
/// [`MixEngine::into_retired`] consumes it (on the control thread), so the audio thread's reads
/// (`session`, `active_main_meter`, `external_midi`, from playback's callback) always find the
/// plan's own and these fallbacks are never initialized there. A change that lets a live engine be
/// without a plan while the callback runs would make the callback their first user (#874; the
/// knowledge card "First use allocates on macOS").
static NO_METER: std::sync::LazyLock<StripMeter> = std::sync::LazyLock::new(StripMeter::default);
static NO_SESSION: std::sync::LazyLock<Arc<Session>> = std::sync::LazyLock::new(|| Arc::new(Session::default()));

/// The Session of an engine without a plan.
pub(crate) fn no_session() -> &'static Session {
    &NO_SESSION
}

/// The identity of an engine without a plan.
const NO_PLAN: PlanIdentity = PlanIdentity {
    generation: PlanGeneration::EMPTY,
    base: PlanGeneration::EMPTY,
    target: RenderTarget { device: DeviceGeneration(0), sample_rate: 0, max_block: 0, out_channels: 0, in_channels: 0 },
};

#[cfg(test)]
std::thread_local! {
    /// Test hook: the commit step at which an adoption unwinds (0: never).
    pub(crate) static FAULT_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test hook: unwind at commit step `step` when a test asked for it.
#[cfg(test)]
#[allow(clippy::panic)]
fn fault_point(step: usize) {
    if FAULT_AT.get() == step {
        panic!("injected fault at commit step {step}");
    }
}

#[cfg(not(test))]
fn fault_point(_step: usize) {}

/// The shape of a live strip's state, `None` when it holds none.
fn strip_shape(st: &Strip) -> Option<Shape> {
    (st.generation != SlotGen::VACANT).then(|| Shape {
        kind: CellKind::Strip,
        ch: u16::try_from(st.buf.len()).unwrap_or(u16::MAX),
        layout: st.layout,
    })
}

fn slot_shape(kind: CellKind, s: &PluginSlot) -> Shape {
    Shape { kind, ch: u16::try_from(s.ch).unwrap_or(u16::MAX), layout: s.layout }
}

/// Moves a strip's running state into a new strip shell: note chasing, the gain live state, gain
/// reduction, the monitoring gate, latency, failures, meter, and its delay lines whole (with their contents and
/// capacity) where the shell holds placeholders for them. A shell with real (larger) lines keeps
/// them. Only swaps and copies; what the shell had goes back with the old strip.
fn move_strip(old: &mut Strip, new: &mut Strip) {
    new.chase = old.chase;
    // The boundary ownership goes on (ADR 0066 section 3); the adopted plan's shell then takes it.
    std::mem::swap(&mut old.own, &mut new.own);
    // So does the audio continuation (ADR 0066 section 7); the adopted plan's suppression shell
    // then takes its flags.
    std::mem::swap(&mut old.cont, &mut new.cont);
    // The hand gates go on: a mute, a solo or a send mute in the same publish ramps from where the
    // old strip's counters were (ADR 0058, decision 15).
    new.gains = old.gains;
    // The hand ramps go on too (decision 15), by swapping their allocations: the shell's fresh one
    // goes back with the old strip.
    std::mem::swap(&mut new.ramps, &mut old.ramps);
    new.gr = old.gr;
    new.latency = old.latency;
    // The strip's own latency terms go on with it (ADR 0072 definition 4 (c)); a slot's go with
    // its instance, a hardware insert's and an External Instrument's are rebuilt with the plan.
    new.frozen_term = old.frozen_term;
    new.midi_term = old.midi_term;
    new.failures = old.failures;
    for (a, b) in [(&mut old.tap, &mut new.tap), (&mut old.tap_pre, &mut new.tap_pre)] {
        if b.is_placeholder() {
            std::mem::swap(a, b);
        } else {
            // Longer lines prepared by the plan: the delay continues from the old line's history.
            b.take_history(a);
        }
    }
    new.edges = old.edges;
    // What the strip executed goes on with it (#614 observation), by swapping the allocations.
    std::mem::swap(&mut new.obs_route, &mut old.obs_route);
    std::mem::swap(&mut new.obs_proc, &mut old.obs_proc);
    // A press or release can come with new tables (an edit in the same publish): the held and
    // returning parameters go on (#188).
    new.touch = old.touch;
    // A monitoring switch in the same publish ramps from where the old strip's gate was (#730).
    new.monitor = old.monitor;
    // A relative grab's origin goes on through the gesture, including across a delayed snapshot's
    // adoption (ADR 0058 grab rule, as amended): a fresh state would take a second origin from the
    // lane further on.
    new.grab = old.grab;
    // And the write pass's run (ADR 0073 rule 3.10 as amended, item 5): an adoption is no cut.
    new.stamp_run = old.stamp_run;
    // The delays before keyed inserts continue from the old lines' history, insert by insert.
    for k in new.key_in.iter_mut() {
        if let Some(o) = old.key_in.iter().find(|o| o.slot == k.slot) {
            k.line.take_history(&o.line);
        }
    }
    if old.meter.peaks.len() == new.meter.peaks.len() {
        std::mem::swap(&mut old.meter, &mut new.meter);
    }
    new.generation = old.generation;
    old.generation = SlotGen::VACANT;
}

/// Validates `plan` against the active plan without changing either (beyond the plan's claim
/// scratch).
fn validate(active: &ActivePlan, plan: &mut PreparedPlan) -> Result<(), RejectReason> {
    if plan.id.base != active.id.generation || plan.id.generation <= active.id.generation {
        return Err(RejectReason::BaseMismatch);
    }
    if plan.id.target != active.id.target {
        return Err(RejectReason::TargetMismatch);
    }
    let old = &active.tables;
    let Some(new) = plan.tables.as_ref() else {
        if !plan.moves.is_empty() {
            return Err(RejectReason::MoveOutOfRange);
        }
        if !plan.attach.is_empty() {
            return Err(RejectReason::AttachInvalid);
        }
        return Ok(());
    };
    if plan.src_claimed.len() != old.cells.len() || plan.dst_claimed.len() != new.cells.len() {
        return Err(RejectReason::MoveOutOfRange);
    }
    for mv in &plan.moves {
        let (from, to) = (usize::from(mv.from), usize::from(mv.to));
        let (Some(src), Some(dst)) = (old.cells.get(from), new.cells.get(to)) else { return Err(RejectReason::MoveOutOfRange) };
        let (Some(sc), Some(dc)) = (plan.src_claimed.get(from).copied(), plan.dst_claimed.get(to).copied()) else {
            return Err(RejectReason::MoveOutOfRange);
        };
        if sc {
            return Err(RejectReason::DuplicateSource);
        }
        if dc {
            return Err(RejectReason::DuplicateDestination);
        }
        if let (Some(s), Some(d)) = (plan.src_claimed.get_mut(from), plan.dst_claimed.get_mut(to)) {
            *s = true;
            *d = true;
        }
        if src.shape.kind != mv.kind || dst.shape.kind != mv.kind {
            return Err(RejectReason::ShapeMismatch);
        }
        let (live, vacant) = if mv.kind == CellKind::Strip {
            let s = old.strips.get(usize::from(src.strip)).filter(|_| usize::from(src.strip) == from);
            let d = new.strips.get(usize::from(dst.strip)).filter(|_| usize::from(dst.strip) == to);
            let (Some(s), Some(d)) = (s, d) else { return Err(RejectReason::MoveOutOfRange) };
            let shell = Shape { kind: CellKind::Strip, ch: u16::try_from(d.buf.len()).unwrap_or(u16::MAX), layout: d.layout };
            if shell != dst.shape {
                return Err(RejectReason::ShapeMismatch);
            }
            (strip_shape(s).map(|sh| (sh, s.generation)), d.generation == SlotGen::VACANT)
        } else {
            let (Some(s), Some(d)) = (old.slot(src), new.slot(dst)) else { return Err(RejectReason::MoveOutOfRange) };
            (s.as_ref().map(|s| (slot_shape(mv.kind, s), s.generation)), d.is_none())
        };
        let Some((shape, generation)) = live else { return Err(RejectReason::SourceNotLive) };
        if generation != mv.expect {
            return Err(RejectReason::SlotGenMismatch);
        }
        if !vacant {
            return Err(RejectReason::DestinationNotVacant);
        }
        if shape != dst.shape {
            return Err(RejectReason::ShapeMismatch);
        }
    }
    for a in &plan.attach {
        let Attach::Applied { cell, from_move, storage } = a;
        if !plan::needs_storage(storage.len()) {
            return Err(RejectReason::AttachInvalid);
        }
        let (cell, from_move) = (*cell, *from_move);
        let Some(loc) = new.cells.get(usize::from(cell)) else { return Err(RejectReason::AttachInvalid) };
        if !matches!(loc.shape.kind, CellKind::Insert | CellKind::Instrument) {
            return Err(RejectReason::AttachInvalid);
        }
        // The slot that will be live there after the moves: the one its move brings (named by
        // index, O(1)), or the fresh one already in the new tables.
        let moved = plan.dst_claimed.get(usize::from(cell)).copied().unwrap_or(false);
        let slot = match (moved, from_move) {
            (true, Some(i)) => plan
                .moves
                .get(usize::from(i))
                .filter(|m| m.to == cell)
                .and_then(|m| old.cells.get(usize::from(m.from)))
                .and_then(|l| old.slot(l))
                .and_then(Option::as_ref),
            (false, None) => new.slot(loc).and_then(Option::as_ref),
            _ => None,
        };
        let Some(slot) = slot else { return Err(RejectReason::AttachInvalid) };
        if slot_shape(loc.shape.kind, slot) != loc.shape {
            return Err(RejectReason::AttachInvalid);
        }
    }
    Ok(())
}

/// Swaps the cell `src` of `old` with the cell `dst` of `new`.
fn swap_cells(kind: CellKind, old: &mut PlanTables, src: &CellLoc, new: &mut PlanTables, dst: &CellLoc) {
    if kind == CellKind::Strip {
        if let (Some(a), Some(b)) = (old.strips.get_mut(usize::from(src.strip)), new.strips.get_mut(usize::from(dst.strip))) {
            move_strip(a, b);
        }
    } else if let (Some(a), Some(b)) = (old.slot_mut(src), new.slot_mut(dst)) {
        std::mem::swap(a, b);
    }
}

impl MixEngine {
    /// A realtime engine for `target` (control thread). It renders plans adopted with
    /// [`MixEngine::adopt_plan`] through [`MixEngine::render_active`]; its generation starts at
    /// [`PlanGeneration::EMPTY`] with nothing to render.
    #[must_use]
    pub fn realtime(target: RenderTarget) -> Self {
        let target = target.normalized();
        let mut eng = MixEngine::new(target.block());
        eng.plan = Some(Box::new(ActivePlan {
            id: PlanIdentity { generation: PlanGeneration::EMPTY, base: PlanGeneration::EMPTY, target },
            session: Arc::new(Session::default()),
            gain_indexes: Arc::default(),
            tables: PlanTables::default(),
            external: Box::new([]),
            status: PlanStatus::default(),
            faulted: false,
        }));
        eng
    }

    /// Audio thread: adopts the plan in `env` in place, at most once per envelope. It validates
    /// first and changes nothing when it refuses (the envelope keeps its entire input); then it
    /// only swaps values between the engine and the envelope, which afterwards holds everything
    /// the plan displaced. No allocation, free, lock, system call or lifecycle call; the work is
    /// bounded by the cells of the old and the new plan.
    pub fn adopt_plan(&mut self, env: &mut PlanEnvelope) -> Adoption {
        if env.state != EnvelopeState::Pending {
            return Adoption::AlreadyServiced;
        }
        let Some(active) = self.plan.as_deref_mut() else {
            env.state = EnvelopeState::Rejected { reason: RejectReason::TargetMismatch, active: PlanGeneration::EMPTY };
            return Adoption::Rejected(RejectReason::TargetMismatch);
        };
        let reject = |env: &mut PlanEnvelope, reason, active: &ActivePlan| {
            env.state = EnvelopeState::Rejected { reason, active: active.id.generation };
            Adoption::Rejected(reason)
        };
        if active.faulted {
            return reject(env, RejectReason::Faulted, active);
        }
        // Every strip must be home: a strip a render worker holds cannot move (ADR 0029). Playback
        // defers adoption until then ([`MixEngine::render_workers_settled`]).
        if let Some(pool) = self.pool.as_mut()
            && !pool.settle(
                &mut active.tables.strips,
                &mut active.tables.keys,
                &mut active.tables.inputs,
                &mut self.events,
                &active.session,
                self.max_block,
            )
        {
            return reject(env, RejectReason::StripsInFlight, active);
        }
        #[cfg(feature = "testing")]
        crate::sched_seam::observe_checkpoint(2);
        crate::render_pool::panic_checkpoint(&mut active.tables.strips, self.pool.as_ref());
        if let Some(pool) = self.pool.as_mut() {
            // Deferred MIDI goes into the instances now, so it moves with them.
            pool.flush_parked(&mut active.tables.strips, &mut self.events, &active.session, self.max_block);
        }
        if let Err(reason) = validate(active, &mut env.plan) {
            return reject(env, reason, active);
        }
        // Commit. Every step is a complete swap; the plan never leaves its envelope, so an unwind
        // at any point leaves each owner either here or there. `faulted` stays set if one does.
        active.faulted = true;
        env.committing = true;
        let replaced = active.id.generation;
        let plan = &mut env.plan;
        // A structural plan's first sub-block is a change (ADR 0072 definition 4 (e)).
        let structural = plan.tables.is_some();
        if let Some(new) = plan.tables.as_mut() {
            for mv in plan.moves.iter() {
                let (Some(src), Some(dst)) = (active.tables.cells.get(usize::from(mv.from)).copied(), new.cells.get(usize::from(mv.to)).copied())
                else {
                    continue;
                };
                swap_cells(mv.kind, &mut active.tables, &src, new, &dst);
                #[cfg(feature = "testing")]
                crate::sched_seam::observe_checkpoint(4);
                fault_point(1);
            }
            for a in plan.attach.iter_mut() {
                let Attach::Applied { cell, storage, .. } = a;
                let Some(loc) = new.cells.get(usize::from(*cell)).copied() else { continue };
                let Some(Some(slot)) = new.slot_mut(&loc) else { continue };
                std::mem::swap(&mut slot.applied.heap, storage);
                // The next block treats the map as new: every value is pushed again.
                slot.applied.len = usize::MAX;
                fault_point(2);
                #[cfg(feature = "testing")]
                crate::sched_seam::observe_checkpoint(5);
            }
            fault_point(3);
            std::mem::swap(&mut active.tables, new);
            // Clicks already on their way to Main still sound where they were put (#801).
            active.tables.click.take_pending(&new.click);
            // The displaced instruments' queued events retire with them (F10).
            MixEngine::retire_events(&mut self.events.status, &mut new.strips);
        }
        std::mem::swap(&mut active.session, &mut plan.session);
        // The boundary ownership of MIDI clip events goes into the adopted plan's shells, sized by
        // its own session, cursors carried by clip identity (ADR 0066 section 3); the displaced
        // shells return in the envelope.
        plan.ownership.adopt(&mut active.tables.strips, &mut active.external, &plan.session, &active.session, self.last_end);
        // The audio continuation's suppression flags likewise, carried by clip identity; the entries
        // are checked against the adopted plan from where the next block continues (ADR 0066
        // section 7).
        plan.continuation.adopt(&mut active.tables.strips, &plan.session, &active.session, self.last_end);
        // The session's group indexes and resolved fader lanes go with it (ADR 0058 G1), so the
        // displaced table returns in the envelope and is freed off the audio thread.
        std::mem::swap(&mut active.gain_indexes, &mut plan.gain_indexes);
        // The write stamps' Master and VCA storage likewise.
        if let Some(w) = self.stamps.as_mut() {
            w.adopt_buses(&mut plan.bus_runs);
        }
        fault_point(4);
        // An instrument on a track that became inactive keeps no pending events (F10).
        MixEngine::void_silent_instruments(active);
        // The commit's last point: the tables and the session are swapped and the silent
        // instruments voided, before the slots' parameter passes are reset.
        fault_point(5);
        for st in &mut active.tables.strips {
            for slot in st.plugins.iter_mut().flatten().chain(st.instrument.iter_mut()).chain(st.midi_fx.iter_mut().flatten()) {
                slot.parameter_pass = false;
            }
            // The clips may have changed under a sounding note (#556).
            st.edited = true;
            // The adopted plan's provisioning is checked against what was observed (ADR 0064 HM6).
            st.midi_checked = false;
        }
        active.id = plan.id;
        active.status = PlanStatus::default();
        active.faulted = false;
        env.state = EnvelopeState::Returned { replaced };
        if structural {
            self.heard.structural();
        }
        // A write pass step's snapshot reports where its named lanes took effect (#614, P.8).
        if let Some(w) = self.stamps.as_mut() {
            w.adopted(active.session.write_serial);
        }
        Adoption::Adopted
    }

    /// The active plan's identity ([`PlanGeneration::EMPTY`] before the first adoption).
    #[must_use]
    pub fn active(&self) -> &PlanIdentity {
        self.plan.as_deref().map_or(&NO_PLAN, |p| &p.id)
    }

    /// Delay compensation of `bus` in the active plan, as of the last block (0 for an unknown bus).
    #[must_use]
    pub fn bus_latency_active(&self, bus: BusId) -> usize {
        self.plan.as_deref().and_then(|p| p.tables.busses.bus(bus)).map_or(0, |b| b.arrival)
    }

    /// Copies the first `frames` of `bus` as the active plan rendered them into `out` (non-finite
    /// samples become silence; an unknown bus stays silent). No allocation.
    pub fn copy_bus_active(&self, bus: BusId, frames: usize, out: &mut [Vec<f32>]) {
        for o in out.iter_mut() {
            o.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        let Some(src) = self.plan.as_deref().and_then(|p| p.tables.busses.bus(bus)) else { return };
        for (o, c) in out.iter_mut().zip(src.host_buf.iter()) {
            for (d, v) in o.iter_mut().zip(c.iter()).take(frames) {
                *d = if v.is_finite() { *v } else { 0.0 };
            }
        }
    }

    /// The active plan's Session. With a plan this never touches the lazily built fallback (an
    /// eager `map_or` default built it on the first call, 23 allocations, wherever that call ran,
    /// the audio thread included).
    #[must_use]
    pub fn session(&self) -> &Arc<Session> {
        match self.plan.as_deref() {
            Some(p) => &p.session,
            None => &NO_SESSION,
        }
    }

    /// Each strip's meter in the active plan, by track.
    pub fn meters(&self) -> impl Iterator<Item = (TrackId, &StripMeter)> {
        self.plan.as_deref().into_iter().flat_map(|p| p.tables.strips.iter().map(|st| (st.id, &st.meter)))
    }

    /// The main mix's meter in the active plan.
    #[must_use]
    pub fn active_main_meter(&self) -> &StripMeter {
        self.plan.as_deref().map_or(&*NO_METER, |p| &p.tables.main_meter)
    }

    /// What the last host block observed for the heard position (ADR 0072 definition 4, rule
    /// 2.2): whether it was a change, its `S` and its compensation `A`. Read by the audio thread
    /// after [`MixEngine::render_active`].
    #[must_use]
    pub fn heard_block(&self) -> crate::HeardBlock {
        self.heard.block()
    }

    /// What the audio thread noticed since the last adoption, in fixed storage.
    #[must_use]
    pub fn status(&self) -> PlanStatus {
        let Some(p) = self.plan.as_deref() else { return PlanStatus::default() };
        let mismatch = p.tables.plugins().fold(0u32, |n, s| n.saturating_add(s.applied.mismatch));
        PlanStatus {
            applied_mismatch: mismatch,
            low_latency: p.tables.low_latency,
            saved_latency: p.tables.saved_latency.min(u32::MAX as usize) as u32,
            ..p.status
        }
    }

    /// True after an adoption unwound: the engine may be half-adopted, renders silence and
    /// adopts nothing. Tear it down with [`MixEngine::into_retired`].
    #[must_use]
    pub fn faulted(&self) -> bool {
        self.plan.as_deref().is_some_and(|p| p.faulted)
    }

    /// Control thread, after the audio side is quiescent (also after a fault): everything the
    /// engine owns, to drop there.
    pub fn into_retired(mut self) -> Retired {
        // The render workers stop here, off the audio thread, and every strip comes home.
        if let Some(pool) = self.pool.take() {
            match self.plan.as_deref_mut() {
                Some(p) => pool.retire(&mut p.tables.strips, &mut p.tables.keys, &mut p.tables.inputs, &p.session),
                None => pool.retire(&mut [], &mut KeyBank::default(), &mut crate::graph::snapshots::Snapshots::default(), &Session::default()),
            }
        }
        match self.plan.take() {
            Some(p) => {
                let p = *p;
                Retired { session: Some(p.session), tables: Some(p.tables), _attach: Box::new([]) }
            }
            None => Retired { session: None, tables: None, _attach: Box::new([]) },
        }
    }

    /// Audio thread: renders `frames` (≤ max block) samples of the active plan starting at `pos`
    /// into `out`. Silence before the first adoption and after a fault.
    pub(crate) fn render_sub_block(&mut self, pos: Samples, frames: usize, out: &mut [Vec<f32>], offset: usize) {
        // The block's start, which the render workers' deadline is measured from (ADR 0029).
        let start = self.pool.is_some().then(std::time::Instant::now);
        let callback_deadline = self.block_deadline.take();
        let frames = frames.min(self.max_block);
        // The sub-block's number: the delay elements observe themselves against it (ADR 0072
        // definition 4).
        let sub = self.heard.next_sub();
        // The render ordinal of the block's first sample; a jump starts a new piece (#614, P.4).
        let ordinal = self.history.begin(pos, frames, !self.monitor_only);
        if offset == 0 {
            // The host block's first sample, for the heard record's ordinal (ADR 0072 rule 2.12).
            self.heard.first(ordinal, pos, !self.monitor_only);
        }
        let Some(plan) = self.plan.as_deref_mut().filter(|p| !p.faulted) else {
            self.events.next_frame = self.events.next_frame.saturating_add(frames as u64);
            for o in out.iter_mut() {
                o.iter_mut().skip(offset).take(frames).for_each(|x| *x = 0.0);
            }
            return;
        };
        crate::render_pool::panic_checkpoint(&mut plan.tables.strips, self.pool.as_ref());
        let ActivePlan { id, session, gain_indexes, tables, status, .. } = plan;
        let sample_rate = id.target.sample_rate;
        let s: &Session = session;
        // Clock follow: the session samples this block covers; its frames otherwise.
        let follow_span = self.follow_span.filter(|_| !self.monitor_only);
        // A seek or loop wrap releases what the clips play; live sources keep sounding (F10).
        if pos != self.last_end && !self.monitor_only {
            for st in tables.strips.iter_mut() {
                if let Some(i) = &mut st.instrument {
                    match i.events.as_deref_mut() {
                        Some(e) => e.release_clips(&mut *i.plugin),
                        None => i.plugin.all_notes_off(),
                    }
                }
                st.chase = true;
                // A jump clears the boundary ownership and the audio continuation (ADR 0066
                // section 7), and the clips sounding by following (clock follow slice 2).
                st.own.clear();
                st.cont.clear();
                st.follow.clear();
            }
            if let Some(pool) = self.pool.as_mut() {
                pool.mark_away(strip_pool::PENDING_SEEK);
            }
        }
        let frame = self.events.next_frame;
        let host_frame = frame.saturating_sub(offset as u64);
        self.events.next_frame = frame.saturating_add(frames as u64);
        self.last_end = pos.saturating_add(follow_span.unwrap_or(frames as i64));
        if let Some(m) = self.marker.as_deref() {
            m.enter(Phase::Mixdown, None);
        }
        tables.clear_block(frames);
        tables.keys.sub = sub;
        tables.graph.recovery_skipped.fill(false);
        let tail_eligible = self.pool.as_ref().is_some_and(|pool| {
            (tables.phase1..tables.aux_end).any(|i| pool.is_away(i))
                || (on_audio_thread()
                    && !self.serial
                    && !MixEngine::serial_forced()
                    && MixEngine::tail_enabled()
                    && tables.aux_end <= pool.capacity()
                    && tables.phase1
                        + tables.strips[tables.phase1..tables.aux_end]
                            .iter()
                            .filter(|st| s.tracks.get(usize::from(st.track)).is_some_and(live))
                            .count()
                        >= PARALLEL_STRIPS)
        });
        // #174: why a block with the tail switch on did not take the tail graph, for the report.
        let tail_reason = match self.pool.as_ref() {
            Some(pool) if !tail_eligible && on_audio_thread() && MixEngine::tail_enabled() => crate::render_path::tail_reason(
                self.serial || MixEngine::serial_forced(),
                tables.aux_end > pool.capacity(),
                tables.phase1
                    + tables.strips[tables.phase1..tables.aux_end].iter().filter(|st| s.tracks.get(usize::from(st.track)).is_some_and(live)).count(),
            ),
            _ => 0,
        };
        if !tail_eligible {
            tables.prepare_block(s, pos, frames, sample_rate, !self.input.is_empty(), self.input_aligned, status, self.pool.as_ref());
        }

        let any_solo = s.tracks.iter().any(|t| t.mixer.solo && !t.inactive);
        let track = |st: &Strip| s.tracks.get(usize::from(st.track));
        let live_in = LiveInput {
            input: &self.input,
            input_offset: offset,
            withheld: &self.withheld,
            monitor_only: self.monitor_only,
            follow_span,
            recording: self.recording,
            monitor_armed: self.monitor_armed,
            no_suspend: self.no_suspend,
            frame,
            sub,
            marker: self.marker.as_deref(),
            aligned: self.input_aligned,
            gains: gain_indexes,
            history: &self.history,
            ordinal,
        };
        let mark = |phase: Phase, strip: Option<u32>| {
            if let Some(m) = live_in.marker {
                m.enter(phase, strip);
            }
        };
        let tail_latency = if tail_eligible {
            let empty = BusTable::default();
            let block = strip_pool::PoolBlock {
                session: &*session,
                busses: &empty,
                keys: &NO_KEYS,
                live: &live_in,
                pos,
                frames,
                any_solo,
                sample_rate,
                start: start.unwrap_or_else(std::time::Instant::now),
                budget: None,
                deadline: callback_deadline,
            };
            self.pool.as_mut().and_then(|pool| pool.render_tail(&block, tables, &mut self.events, status, self.pan_law, host_frame))
        } else {
            None
        };
        let tail_done = tail_latency.is_some();
        if tail_eligible && !tail_done {
            tables.prepare_block(s, pos, frames, sample_rate, !self.input.is_empty(), self.input_aligned, status, self.pool.as_ref());
        }
        let PlanTables { strips, phase1, aux_end, layers, keys, graph, busses, main, main_fmt, main_meter, sinks, pre_click, clicked, click, .. } =
            tables;
        let (phase1, aux_end) = (*phase1, *aux_end);
        let main_fmt = *main_fmt;
        let n_strips = strips.len();
        let (p1, rest) = strips.split_at_mut(phase1.min(n_strips));
        let (auxes, others) = rest.split_at_mut(aux_end.saturating_sub(phase1).min(rest.len()));
        // Phase 1: independent strips. They stay in the table; nothing to restore on an unwind.
        // A strip's panic is kept in the strip (`guarded`); the first one unwinds out of here, the
        // others stay in the table and go back to the control side with it.
        //
        // With render workers (the default, ADR 0029) and no sidechain key, the strips go through the
        // worker set instead, under the block's deadline; a strip a worker still holds comes back
        // that way whatever the switches say. A plan with keys goes through them as a task graph
        // (#174, the default) while the graph switch is on ([`MixEngine::force_graph`];
        // `TRANSIT_RENDER_GRAPH=0` turns it off) and no more phase-1 strips than the pool has
        // cells; else serially, as before.
        let keyed = !keys.is_empty();
        let pooled = tail_done
            || match (self.pool.as_mut(), start) {
                (Some(pool), Some(start))
                    if !tail_eligible
                        && on_audio_thread()
                        && (!keyed || p1.len() <= pool.capacity())
                        && (pool.any_away()
                            || (!self.serial
                                && !MixEngine::serial_forced()
                                && (!keyed || (MixEngine::graph_enabled() && p1.len() <= pool.capacity()))
                                && p1.len() >= PARALLEL_STRIPS)) =>
                {
                    let block = strip_pool::PoolBlock {
                        session: &*session,
                        busses: &*busses,
                        // The plain path runs only for a plan without keys; the graph path fills and
                        // reads the plan's own.
                        keys: &NO_KEYS,
                        live: &live_in,
                        pos,
                        frames,
                        any_solo,
                        sample_rate,
                        start,
                        budget: None,
                        deadline: callback_deadline,
                    };
                    if keyed {
                        pool.render_graph(&block, p1, &mut self.events, keys, graph);
                    } else {
                        pool.render(&block, p1, &mut self.events);
                    }
                    true
                }
                _ => false,
            };
        let recovery = !pooled && self.pool.as_ref().is_some_and(|p| p.any_away() || tail_eligible || (keyed && p1.len() > p.capacity()));
        if let Some(pool) = self.pool.as_ref() {
            use crate::render_path::{PATH_GRAPH, PATH_RECOVERY, PATH_SERIAL, PATH_TAIL, PATH_WORKERS, encode};
            let path = match (tail_done, pooled, keyed, recovery) {
                (true, ..) => PATH_TAIL,
                (false, true, true, _) => PATH_GRAPH,
                (false, true, false, _) => PATH_WORKERS,
                (false, false, _, true) => PATH_RECOVERY,
                _ => PATH_SERIAL,
            };
            pool.note_render_path(encode(path, tail_reason));
        }
        if recovery && let Some(pool) = self.pool.as_mut() {
            pool.deliver_home(p1, &mut self.events, s, frame, frames);
            let block = strip_pool::PoolBlock {
                session: &*session,
                busses,
                keys: &NO_KEYS,
                live: &live_in,
                pos,
                frames,
                any_solo,
                sample_rate,
                start: start.unwrap_or_else(std::time::Instant::now),
                budget: None,
                deadline: callback_deadline,
            };
            pool.recover_phase1(&block, p1, keys, graph);
        }
        if !pooled && !recovery {
            // Whatever is still parked for a home strip is delivered now, as the pool path does.
            if let Some(pool) = self.pool.as_mut() {
                pool.deliver_home(p1, &mut self.events, s, frame, frames);
            }
            let busses: &BusTable = busses;
            #[cfg(feature = "testing")]
            let muted = self.mutes.any();
            // One `run_strips` per layer: a strip keyed from another renders after it, and its key
            // is copied from the finished source first. Without keys this is the one call.
            let mut from = 0;
            for end in layers.iter().map(|&e| usize::from(e)).chain(std::iter::once(p1.len())) {
                let end = end.min(p1.len());
                if end <= from {
                    continue;
                }
                crate::render_pool::panic_checkpoint(p1, self.pool.as_ref());
                let (done, cur) = p1.split_at_mut(from);
                // Test seam (issue #210): a muted serial block, strip by strip; a skipped strip's
                // keys are not filled and it does not render.
                #[cfg(feature = "testing")]
                if muted {
                    for (k, st) in cur.iter_mut().take(end - from).enumerate() {
                        if self.mutes.skips(from + k) {
                            continue;
                        }
                        keys.fill(from + k..from + k + 1, |i| done.get(i), busses, frames);
                        let keys: &KeyBank = keys;
                        if let Some(t) = track(st).filter(|t| live(t) && !is_aux(t)) {
                            guarded(st, |st| process_strip(t, st, &StripRender { s, busses, live: &live_in, pos, frames, any_solo, keys }));
                        }
                    }
                    from = end;
                    continue;
                }
                keys.fill(from..end, |i| done.get(i), busses, frames);
                let keys: &KeyBank = keys;
                run_strips(cur.get_mut(..end - from).unwrap_or(&mut []), !self.serial, |st| {
                    if let Some(t) = track(st).filter(|t| live(t) && !is_aux(t)) {
                        guarded(st, |st| process_strip(t, st, &StripRender { s, busses, live: &live_in, pos, frames, any_solo, keys }));
                    }
                });
                from = end;
            }
        }
        if let Some(panic) = p1.iter_mut().find_map(|st| st.panic.take()) {
            std::panic::resume_unwind(panic);
        }
        mark(Phase::Mixdown, None);
        let DeviceLatency { main: main_arrival, device, heard: heard_latency, .. } = tail_latency.unwrap_or_else(|| {
            fold_latency(s, RenderPhases { p1, auxes, others, phase1 }, busses, sinks, pos, (!self.input.is_empty(), self.input_aligned), &|i| {
                self.pool.as_ref().is_some_and(|p| p.preparation_blocked(i))
            })
        });
        for st in p1.iter_mut().chain(auxes.iter_mut()).chain(others.iter_mut()) {
            if let Some(payload) = st.panic.take() {
                std::panic::resume_unwind(payload);
            }
        }
        self.main_arrival = main_arrival;
        self.latency = device;
        status.engine_latency = u32::try_from(device).unwrap_or(u32::MAX);
        status.master_latency = u32::try_from(device.saturating_sub(main_arrival)).unwrap_or(u32::MAX);
        status.aligned = s.edit.delay_compensation;
        let law = self.pan_law;
        let pool = if pooled || recovery { self.pool.as_ref() } else { None };
        if !tail_done {
            TailCtx {
                s,
                p1,
                auxes,
                phase1,
                keys,
                graph,
                busses,
                main,
                main_fmt,
                sinks,
                pos,
                frames,
                host_frame,
                any_solo,
                live_in: &live_in,
                law,
                main_arrival,
                status,
                pool,
                #[cfg(feature = "testing")]
                mutes: &self.mutes,
            }
            .render();
        }
        // Master faders process the main mix, in track order.
        let transport = crate::automation::transport_of(s, pos, frames, &live_in);
        for st in others.iter_mut() {
            let Some(t) = track(st).filter(|t| t.kind == TrackKind::Master && !t.inactive) else { continue };
            mark(Phase::Masters, Some(u32::from(st.track)));
            let material = st.cont.material(pos);
            process_master(t, st, main, material, frames, &transport, &live_in, s.sample_rate.hz());
            for h in &st.hw {
                h.flush(sinks, frames);
            }
            st.meter.measure(main, frames, 0.0, host_frame);
            st.meter.plugin_failures = st.failures;
            st.meter.contained = st.contained;
        }
        mark(Phase::Mixdown, None);
        let ticking = self.metronome && !self.monitor_only && s.edit.click && (!s.edit.flag("click.only_during_record") || self.recording);
        // The program before the click, kept for the live loudness: this sub-block's span of Main
        // copied into a buffer sized with Main, at the offset it has in the callback, on every
        // sub-block (a click may start part way through a callback). `clicked` accumulates over the
        // callback; `render_active` clears it first.
        *clicked |= ticking || self.count_in.is_some() || click.sounding();
        for (to, from) in pre_click.iter_mut().zip(main.iter()) {
            let n = frames.min(from.len()).min(to.len().saturating_sub(offset));
            if let Some(dst) = to.get_mut(offset..offset + n) {
                dst.copy_from_slice(&from[..n]);
            }
        }
        // The click is heard with the music of its beat (#801): each beat's blip goes into the click
        // line `D(f)` after its frame, and the line plays into Main as the output reaches it. `D(f)` is
        // the heard delay of ADR 0072 (H1's `heard`): the plan's delay compensation `device` with it
        // on, the master chain's latency `M` with it off, the one delay HEARD placement subtracts
        // (ADR 0073 rule 3.9). The click reads this block's value; a take's shift is fixed at its latch.
        let mut short = 0;
        if ticking {
            short = click::render(s, pos, frames, follow_span, click, heard_latency, &mut self.click_follow);
        } else {
            self.click_follow = click::Follow::default();
        }
        if let Some(c) = self.count_in {
            short = short.max(click::render_count_in(s, c, frames, click, heard_latency));
        }
        if short > 0 {
            status.capacity_exceeded = status.capacity_exceeded.saturating_add(1);
            status.required_latency = status.required_latency.max(u32::try_from(short).unwrap_or(u32::MAX));
        }
        click.play(main, frames, self.metronome_gain);
        mark(Phase::Output, None);
        for (c, o) in out.iter_mut().enumerate() {
            let src = main.get(c);
            for i in 0..frames {
                let v = src.and_then(|m| m.get(i)).copied().unwrap_or(0.0);
                if let Some(d) = o.get_mut(offset + i) {
                    *d = if v.is_finite() { v } else { 0.0 };
                }
            }
        }
        // The sinks' channels follow Main's, in table order: the device callback plays each on its
        // path's device channels (`plan_sinks` gives the layout both sides share).
        let mut at = main.len();
        for k in sinks.iter() {
            for src in &k.buf {
                if let Some(o) = out.get_mut(at) {
                    for (d, v) in o.iter_mut().skip(offset).zip(src.iter()).take(frames) {
                        *d = if v.is_finite() { *v } else { 0.0 };
                    }
                }
                at += 1;
            }
        }
        main_meter.measure(main, frames, 0.0, host_frame);
        // The strips' and key lines' observations, gathered in the same loop (ADR 0072 rule 2.2).
        let mut heard = crate::heard::HeardSum::default();
        crate::low_latency::observe_raw(p1.iter_mut().chain(auxes.iter_mut()).chain(others.iter_mut()), &session.tracks, status, &mut heard);
        keys.gather_heard(&mut heard);
        self.heard.end_sub(heard, heard_latency, s.edit.delay_compensation);
        for (_, bus) in &mut busses.0 {
            for (dst, src) in bus.host_buf.iter_mut().zip(&bus.buf) {
                for (d, v) in dst.iter_mut().skip(offset).zip(src).take(frames) {
                    *d = *v;
                }
            }
        }
        // A write pass's named lanes report their read positions (#614, P.8): where a step's value
        // took effect, where the reads jump, and where they ended at a stop, from the quantities
        // this block's stages used.
        if let Some(w) = self.stamps.as_mut() {
            let at = crate::write_stamp::ReportAt {
                session: s,
                busses,
                history: &self.history,
                ordinal: crate::stamp_ord::AppliedOrd::new(ordinal),
                pos,
                frames,
                stopped: self.monitor_only,
                latency: heard_latency,
                main_arrival,
            };
            w.report(at, p1.iter_mut().chain(auxes.iter_mut()).chain(others.iter_mut()));
        }
    }
}

impl PlanTables {
    fn clear_block(&mut self, frames: usize) {
        let PlanTables { busses, main, sinks, .. } = self;
        for (_, b) in busses.0.iter_mut() {
            b.clear(frames);
        }
        for c in main.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        for k in sinks.iter_mut() {
            k.clear(frames);
        }
    }
}

impl PlanStatus {
    pub(super) fn note_capacity(&mut self, need: usize, st: &Strip) {
        if need > 0 {
            self.capacity_exceeded = self.capacity_exceeded.saturating_add(1);
            self.required_latency = self.required_latency.max(u32::try_from(need).unwrap_or(u32::MAX));
            self.affected = Some((st.id, st.generation));
        }
    }
}

/// The render workers (issue #124, ADR 0029): the default, started by the live engine's owner.
impl MixEngine {
    /// Control thread: starts this engine's render workers (cores minus one, at most
    /// [`MAX_RENDER_WORKERS`], each promoted once at start unless [`RENDER_NO_PRIORITY_ENV`] is
    /// set) with a cell for each of the first `strips` strips (at most 256; strips past them
    /// render on the callback). Returns how many workers run (0: none, the strips render
    /// serially: one core, the OS refused a thread, or the audio thread called). The workers
    /// render only while [`MixEngine::serial_forced`] is off, and stop at
    /// [`MixEngine::into_retired`]; never drop an engine with workers on the audio thread.
    pub fn start_render_workers(&mut self, strips: usize) -> usize {
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let workers = cores.saturating_sub(1).min(MAX_RENDER_WORKERS);
        if workers == 0 {
            return self.render_workers();
        }
        self.start_render_workers_with(strips, workers)
    }

    /// [`MixEngine::start_render_workers`] with exactly `workers` threads; 0 makes the pool path
    /// with no worker at all, where the callback renders inline every strip the admission rule
    /// lets it (a strip needs a cost history first: [`MixEngine::seed_strip_costs`]), so a test
    /// can force an outcome by construction, never by scheduling. For tests.
    #[doc(hidden)]
    pub fn start_render_workers_with(&mut self, strips: usize, workers: usize) -> usize {
        if self.pool.is_none() && !on_audio_thread() {
            // The task graph's switch is read here too, once per process (#174).
            crate::graph::init_graph_switch();
            let promote = !render_pool::env_flag(RENDER_NO_PRIORITY_ENV);
            // The environment is read here, once per process (never on the audio thread). The
            // device's callback is not known yet: the engine's largest block at its plan's rate
            // stands in until playback hands the device's (`set_device_block`, #172).
            let overridden = render_pool::strip_deadline_override();
            let (frames, rate) = self.stand_in_block();
            match strip_pool::StripPool::new(
                workers.min(MAX_RENDER_WORKERS),
                strips.clamp(1, strip_pool::POOL_STRIPS),
                promote,
                overridden,
                frames,
                rate,
            ) {
                Ok(pool) => {
                    log::info!(
                        "mix: {workers} render workers ({}); strip deadline {}{}; task graph for keyed plans {}; bus tail graph {} ({})",
                        if promote { "promoted" } else { "default priority" },
                        strip_deadline_text(u64::from(pool.deadline_percent()), u64::from(frames), u64::from(rate), overridden.is_some()),
                        if overridden.is_some() { "" } else { ", until the device's buffer size is known" },
                        if MixEngine::graph_enabled() { "on" } else { "off" },
                        if MixEngine::tail_enabled() { "on" } else { "off" },
                        MixEngine::tail_why().text(),
                    );
                    self.pool = Some(pool);
                }
                Err(e) => log::warn!("mix: no render workers ({e}); the audio thread renders strips itself"),
            }
        }
        self.render_workers()
    }

    /// Seeds every pool strip's cost history (its estimate and its worst case) with `cost`, as if
    /// each had been rendered once in that time; zero clears it (ADR 0029, deviation 16: a strip
    /// with no history is never rendered inline). A strip whose chain changes afterwards (a plug-in
    /// loaded or replaced, a track moved) starts again with none. Between blocks; nothing without
    /// a pool (a pool with zero workers is one). For tests and the bench.
    #[doc(hidden)]
    pub fn seed_strip_costs(&mut self, cost: std::time::Duration) {
        if let Some(pool) = self.pool.as_mut() {
            pool.seed_costs(cost);
        }
    }

    /// Render worker threads (0: none).
    #[must_use]
    pub fn render_workers(&self) -> usize {
        self.pool.as_ref().map_or(0, strip_pool::StripPool::workers)
    }

    /// The strips' deadline, percent of the block period (#172): the render workers' share, the
    /// [`STRIP_DEADLINE_PERCENT_ENV`] override they were started with, else
    /// [`default_strip_deadline_percent`] of the device's callback
    /// ([`MixEngine::set_device_block`]; the engine's largest block at its plan's rate before it).
    /// Without workers, the rule at that stand-in (it then decides nothing). Playback computes
    /// [`MixEngine::set_block_deadline`] with it. Allocation-free; any thread.
    #[must_use]
    pub fn strip_deadline_percent(&self) -> u32 {
        self.pool.as_ref().map_or_else(
            || {
                let (frames, rate) = self.stand_in_block();
                default_strip_deadline_percent(frames, rate)
            },
            strip_pool::StripPool::deadline_percent,
        )
    }

    /// The device callback the share stands in with before the device's first: the engine's
    /// largest block at its plan's rate (48 kHz without one).
    fn stand_in_block(&self) -> (u32, u32) {
        let rate = self.plan.as_ref().map_or(0, |p| p.id.target.sample_rate);
        (u32::try_from(self.max_block).unwrap_or(u32::MAX), if rate == 0 { 48_000 } else { rate })
    }

    /// Replaces the render workers' [`STRIP_DEADLINE_PERCENT_ENV`] override (`None`: the rule
    /// decides) and resolves the share again for the device's callback, so a test's expectation
    /// does not depend on the process environment. Nothing without workers. For tests.
    #[doc(hidden)]
    pub fn set_strip_deadline_override(&mut self, overridden: Option<u32>) {
        if let Some(pool) = self.pool.as_mut() {
            pool.set_deadline_override(overridden);
        }
    }

    /// Audio thread (or any owner), before a block: the device's callback is `frames` long at
    /// `rate` Hz. The render workers' share follows its period ([`default_strip_deadline_percent`]:
    /// 150% at 1.5 ms and below, 100% above) unless [`STRIP_DEADLINE_PERCENT_ENV`] overrode it; a
    /// new length or rate resolves the share again, the same pair costs one compare.
    /// Allocation-free, no environment or clock read. Nothing without workers; zero is ignored.
    pub fn set_device_block(&mut self, frames: u32, rate: u32) {
        if let Some(pool) = self.pool.as_mut() {
            pool.set_device_block(frames, rate);
        }
    }

    /// What each render worker's promotion achieved, by worker (`None` before it ran, or with
    /// promotion off). For diagnostics and tests; allocates.
    #[must_use]
    pub fn render_worker_promotions(&self) -> Vec<Option<transit_rt::Promotion>> {
        self.pool.as_ref().map(strip_pool::StripPool::promotions).unwrap_or_default()
    }

    /// A reader of the render workers' stream faults (overruns by cause, late results, deferred
    /// MIDI overflows and silences, suspect strips), for the diagnostics report; `None` without
    /// workers. Take it off the audio thread.
    #[must_use]
    pub fn strip_faults(&self) -> Option<StripFaultsReader> {
        self.pool.as_ref().map(strip_pool::StripPool::reader)
    }

    /// Audio thread, between blocks: brings home every strip whose render worker is done, and
    /// returns whether every strip is home. A plan is adopted only then (a strip a worker holds
    /// cannot move); playback defers the adoption while this is false. Always true without
    /// workers. Allocation-free and non-blocking.
    pub fn render_workers_settled(&mut self) -> bool {
        match (self.pool.as_mut(), self.plan.as_deref_mut()) {
            (Some(pool), Some(p)) => {
                pool.settle(&mut p.tables.strips, &mut p.tables.keys, &mut p.tables.inputs, &mut self.events, &p.session, self.max_block)
            }
            _ => true,
        }
    }

    /// Strips that were silence in the last block because of an overrun (0 without workers): the
    /// take journal marks the block when this is not zero.
    #[must_use]
    pub fn block_overruns(&self) -> u32 {
        self.pool.as_ref().map_or(0, strip_pool::StripPool::last_overruns)
    }

    /// Overrides the strips' deadline, measured from the block's start (default: the pool's share
    /// of the block's period, [`MixEngine::strip_deadline_percent`]). For tests and the bench: a
    /// long budget makes the pool path wait for every worker, a short one forces overruns.
    #[doc(hidden)]
    pub fn set_strip_deadline(&mut self, budget: Option<std::time::Duration>) {
        self.strip_deadline = budget;
    }

    /// Audio thread, before a block: the strips' deadline for the next `render_active`, measured
    /// from the device callback's entry (playback passes callback entry + (blocks rendered in
    /// this callback + 1) x block period x [`MixEngine::strip_deadline_percent`] / 100, through
    /// [`strip_deadline_share`]). A late wake or the callback's own work before the render then
    /// shortens the strips' budget instead of moving the deadline. Without it
    /// the deadline is measured from `render_active`'s entry. Taken by that one block.
    pub fn set_block_deadline(&mut self, deadline: Option<std::time::Instant>) {
        self.block_deadline = deadline;
    }
}
