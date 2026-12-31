use super::plan::PlanTables;
use super::*;

pub(super) struct TailCtx<'a, 'b> {
    pub(super) s: &'a Session,
    pub(super) p1: &'a mut [Strip],
    pub(super) auxes: &'a mut [Strip],
    pub(super) phase1: usize,
    pub(super) keys: &'a mut KeyBank,
    pub(super) graph: &'a mut graph::StripGraph,
    pub(super) busses: &'a mut BusTable,
    pub(super) main: &'a mut [Vec<f32>],
    pub(super) main_fmt: ChannelFormat,
    pub(super) sinks: &'a mut [Sink],
    pub(super) pos: Samples,
    pub(super) frames: usize,
    pub(super) host_frame: u64,
    pub(super) any_solo: bool,
    pub(super) live_in: &'a LiveInput<'b>,
    pub(super) law: PanLaw,
    pub(super) main_arrival: usize,
    pub(super) status: &'a mut PlanStatus,
    pub(super) pool: Option<&'a strip_pool::StripPool>,
    #[cfg(feature = "testing")]
    pub(super) mutes: &'a sched_seam::Mutes,
}

impl TailCtx<'_, '_> {
    pub(super) fn render(self) {
        let Self {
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
            live_in,
            law,
            main_arrival,
            status,
            pool,
            ..
        } = self;
        let track = |st: &Strip| s.tracks.get(usize::from(st.track));
        for (i, st) in p1.iter_mut().enumerate() {
            let Some(t) = track(st).filter(|t| live(t) && !is_aux(t)) else { continue };
            // An overrun, a faulted or a suspect strip is silence for the block (ADR 0029).
            if graph.recovery_skipped.get(i) == Some(&true) || pool.is_some_and(|p| p.is_silent(i) || p.is_away(i)) {
                continue;
            }
            #[cfg(feature = "testing")]
            if self.mutes.silent(i) {
                continue;
            }
            crate::input_meter::measure_strip(t, st, live_in, frames, host_frame);
            st.meter.plugin_failures = st.failures;
            st.meter.contained = st.contained;
            let material = st.cont.material(pos);
            let need = route_into(
                t,
                st,
                material,
                frames,
                MixOut { busses, main, main_fmt, sinks, law, main_arrival, gains: live_in.gains, sub: live_in.sub, ordinal: live_in.ordinal },
            );
            status.note_capacity(need, st);
        }
        // Phase 2: auxes in dependency order (they read busses).
        for k in 0..auxes.len() {
            let (before, rest) = auxes.split_at_mut(k);
            let Some(st) = rest.first_mut() else { continue };
            let Some(t) = track(st).filter(|t| live(t)) else { continue };
            let at = phase1.saturating_add(k);
            // The graph's rule on the serial tail (#174): an aux keyed from a phase-1 strip that
            // missed this block, or from an earlier aux skipped by this rule, is skipped (silent, not
            // metered, its lines neither run nor idled). A skipped aux's buffer still holds the last
            // block it ran, so a later aux keyed from it must not run either.
            let skipped = pool.is_some_and(|p| {
                let tail = &graph.tail_skipped;
                p.preparation_blocked(at)
                    || keys.sources_of(at).any(|j| match j.checked_sub(phase1) {
                        None => p.is_silent(j) || p.is_away(j) || graph.recovery_skipped.get(j) == Some(&true),
                        Some(a) => a < k && tail.get(a).copied().unwrap_or(false),
                    })
            });
            // Test seam (issue #210): a muted serial block applies the same rule to its mutes.
            #[cfg(feature = "testing")]
            let skipped = skipped
                || self.mutes.skips(at)
                || (self.mutes.any()
                    && keys.sources_of(at).any(|j| match j.checked_sub(phase1) {
                        None => self.mutes.silent(j),
                        Some(a) => a < k && graph.tail_skipped.get(a).copied().unwrap_or(false),
                    }));
            if let Some(f) = graph.tail_skipped.get_mut(k) {
                *f = skipped;
            }
            if skipped {
                if let Some(p) = pool {
                    p.note_tail_skip();
                }
                continue;
            }
            let strip = |i: usize| match i.checked_sub(phase1) {
                None => p1.get(i),
                Some(j) => before.get(j).filter(|b| track(b).is_some_and(live)),
            };
            keys.fill(at..at + 1, strip, busses, frames);
            guarded(st, |st| process_strip(t, st, &StripRender { s, busses, live: live_in, pos, frames, any_solo, keys }));
            if let Some(payload) = st.panic.take() {
                std::panic::resume_unwind(payload);
            }
            #[cfg(feature = "testing")]
            if self.mutes.silent(at) {
                continue;
            }
            crate::input_meter::measure_strip(t, st, live_in, frames, host_frame);
            st.meter.plugin_failures = st.failures;
            st.meter.contained = st.contained;
            let material = st.cont.material(pos);
            let need = route_into(
                t,
                st,
                material,
                frames,
                MixOut { busses, main, main_fmt, sinks, law, main_arrival, gains: live_in.gains, sub: live_in.sub, ordinal: live_in.ordinal },
            );
            status.note_capacity(need, st);
        }
    }
}

impl PlanTables {
    /// Current-block preparation runs after completed tail owners are returned, never on a
    /// placeholder or a suspect processor. Key alignment therefore sees the current chain.
    /// `_frames`, the block's length, is no longer read: the Touch returns count the samples each
    /// strip rendered (ADR 0058 G1); the parameter stays so the render paths' calls are unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_block(
        &mut self,
        s: &Session,
        pos: Samples,
        _frames: usize,
        rate: u32,
        duplex: bool,
        aligned: bool,
        status: &mut PlanStatus,
        pool: Option<&strip_pool::StripPool>,
    ) {
        let ramp = touch::configured_return_samples(rate, s.touch_return_ms);
        let phase1 = self.phase1;
        for (i, st) in self.strips.iter_mut().enumerate() {
            if pool.is_some_and(|p| p.preparation_blocked(i)) || st.panic.is_some() {
                continue;
            }
            if let Some(t) = s.tracks.get(usize::from(st.track)) {
                // The returns advance by the samples the strip rendered (ADR 0058, decision 8):
                // a block that skips it here loses none of them.
                st.touch.begin(t, ramp);
                guarded(st, |st| {
                    let material = st.cont.material(pos);
                    strip::service_idle_states(s, t, st, material);
                    // A phase-1 strip's latency is its chain's before it renders (#837): a render
                    // that misses the block (unstarted, late, busy) leaves the delay walk this
                    // figure (the one a worker it is sent to keeps in the table), never 0 or a
                    // replaced chain's. A render that completes notes the same figure again. The
                    // auxes note theirs in the walk itself (`fold_latency`).
                    if i < phase1 {
                        strip::note_chain_latency(s, t, st, pos, duplex, aligned);
                    }
                });
            }
        }
        self.align_keys(s, pos, (duplex, aligned), status, &|i| pool.is_some_and(|p| p.preparation_blocked(i)));
    }
    /// `away`: the strip at that table index is held by a render worker (its keys and its
    /// chain are in its cell): its delays stay as they were until it is home. `live`: the block
    /// has live input, and it is aligned with the #709 term in force.
    pub(super) fn align_keys(&mut self, s: &Session, pos: Samples, input: (bool, bool), status: &mut PlanStatus, away: &dyn Fn(usize) -> bool) {
        let (duplex, aligned) = input;
        let PlanTables { strips, phase1, aux_end, keys, busses, sinks, .. } = self;
        let (phase1, aux_end) = (*phase1, *aux_end);
        let track = |st: &Strip| s.tracks.get(usize::from(st.track));
        // Sidechain keys (ADR 0015 section 4): a key and the signal it meets must come from the
        // same source sample time, but a strip's output latency is known only after phase 1. So
        // with keys in the plan, the latencies of this block (each strip's inserts, as the
        // forward pass below counts them) are walked once before it, in render order, to give
        // every key edge its delay (`KeyBank::align`). The busses' marks are cleared after.
        if !keys.is_empty() {
            let pdc = s.edit.delay_compensation;
            let mut walked = 0usize;
            for at in 0..aux_end.min(strips.len()) {
                let (before, rest) = strips.split_at_mut(at);
                let Some(st) = rest.first_mut() else { continue };
                let Some(t) = track(st) else { continue };
                let aux = is_aux(t);
                let alive = live(t);
                if at < phase1 && (!alive || aux) {
                    continue;
                }
                let mut arrive = 0usize;
                if aux && let Route::Bus(b) = &t.mixer.input {
                    arrive = busses.bus(*b).map_or(0, |x| x.arrival);
                }
                if alive && !away(at) && st.panic.is_none() {
                    let from = |sp: &KeySpec| match sp.from {
                        KeyEnd::Strip(j) => before.get(usize::from(j)).filter(|b| track(b).is_some_and(live)).map_or(0, |b| b.pdc_out),
                        KeyEnd::Bus(b) => {
                            if aux {
                                busses.bus(b).map_or(0, |x| x.arrival)
                            } else {
                                0
                            }
                        }
                    };
                    let mut short = 0;
                    guarded(st, |st| short = keys.align(s, t, st, key::KeyAlignment { at, arrive, pos, pdc, duplex, aligned }, &from));
                    status.note_capacity(short, st);
                }
                pdc_visit(t, st, at, alive, PdcWalk { busses, sinks, main_arrival: &mut walked, pdc });
            }
            for (_, b) in busses.0.iter_mut() {
                b.arrival = 0;
                b.reader = usize::MAX;
            }
            for k in sinks.iter_mut() {
                k.arrival = 0;
            }
        }
    }
}

pub(super) struct RenderPhases<'a> {
    pub(super) p1: &'a mut [Strip],
    pub(super) auxes: &'a mut [Strip],
    pub(super) others: &'a mut [Strip],
    pub(super) phase1: usize,
}

pub(super) struct DeviceLatency {
    pub(super) main: usize,
    pub(super) device: usize,
    /// Main's compensation for the heard position (ADR 0072): `device` with delay compensation
    /// on; with it off, the master chain's latency `M` (rule 2.16), which `device` leaves out.
    pub(super) heard: usize,
    pub(super) aborted: bool,
}

/// Walk the rendered strips and pending aux/master inserts, then align every sink to the device.
pub(super) fn fold_latency(
    s: &Session,
    phases: RenderPhases<'_>,
    busses: &mut BusTable,
    sinks: &mut [Sink],
    pos: Samples,
    input: (bool, bool),
    blocked: &dyn Fn(usize) -> bool,
) -> DeviceLatency {
    let (duplex, aligned) = input;
    let RenderPhases { p1, auxes, others, phase1 } = phases;
    let track = |st: &Strip| s.tracks.get(usize::from(st.track));
    let pdc = s.edit.delay_compensation;
    if pdc {
        for (k, st) in auxes.iter_mut().enumerate() {
            if !blocked(phase1 + k)
                && let Some(t) = track(st).filter(|t| !t.inactive)
            {
                guarded(st, |st| {
                    let material = st.cont.material(pos);
                    note_insert_latency(t, st, material, duplex, aligned);
                });
            }
        }
    }
    let mut lmax_m = 0usize;
    // With delay compensation off the master inserts still delay Main: the heard position follows
    // them alone (ADR 0072 rule 2.16). Their figure is read here without the block-start parameter
    // application and kept out of the device latency, so no audio changes.
    let mut heard_m = 0usize;
    for st in others.iter_mut() {
        if let Some(t) = track(st).filter(|t| t.kind == TrackKind::Master && !t.inactive) {
            if pdc {
                guarded(st, |st| {
                    let material = st.cont.material(pos);
                    note_insert_latency(t, st, material, duplex, aligned);
                });
                lmax_m = lmax_m.saturating_add(st.latency);
                st.master_chain = st.latency;
            } else {
                let mut m = 0;
                guarded(st, |st| m = crate::strip::master_chain_latency(t, st, duplex, aligned));
                heard_m = heard_m.saturating_add(m);
                st.master_chain = m;
            }
        }
    }
    if auxes.iter().chain(others.iter()).any(|st| st.panic.is_some()) {
        return DeviceLatency { main: 0, device: 0, heard: 0, aborted: true };
    }
    // Forward pass in render order (the table order): phase-1 strips, then the auxes.
    let mut main_arrival = 0usize;
    for (at, st) in p1.iter_mut().enumerate() {
        if let Some(t) = track(st).filter(|t| live(t) && !is_aux(t)) {
            pdc_visit(t, st, at, true, PdcWalk { busses, sinks, main_arrival: &mut main_arrival, pdc });
        }
    }
    // Inactive auxes still mark the bus they read (see `pdc_visit`).
    for (k, st) in auxes.iter_mut().enumerate() {
        if let Some(t) = track(st) {
            pdc_visit(t, st, phase1.saturating_add(k), live(t), PdcWalk { busses, sinks, main_arrival: &mut main_arrival, pdc });
        }
    }
    // One device latency for every sink (ADR 0015 section 6): Main's (its sources' arrival plus
    // the master inserts') or the slowest path's, whichever is longer. Each sink is padded to
    // it, Main to it less its inserts, so stems and cue mixes leave the device with Main. With
    // no sinks this is Main's own arrival, as before. Live cues retain their local maximum,
    // but participate in the maximum above the padding step just like every other sink.
    let device = sinks.iter().fold(main_arrival.saturating_add(lmax_m), |l, k| l.max(k.arrival));
    main_arrival = device.saturating_sub(lmax_m);
    for k in sinks.iter_mut().filter(|k| !k.live) {
        k.arrival = device;
    }
    DeviceLatency { main: main_arrival, device, heard: if pdc { device } else { heard_m.min(MAX_LATENCY) }, aborted: false }
}
