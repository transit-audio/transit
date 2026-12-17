use super::*;

impl PlanCompiler {
    pub(super) fn build(
        &mut self,
        s: &Session,
        description: Description,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
        need0: usize,
        mode: CompileMode,
    ) -> Result<BuiltPlan, CompileError> {
        let Description { mut desc, order, specs } = description;
        let RenderOrder { rows, phase1, aux_end, .. } = order;
        let block = self.target.block();
        let main_ch = main_channels(s);
        let sr = self.target.sample_rate as f32;
        // Slots first: their instances tell the delay the strips need.
        let mut per_strip: Vec<PlannedStrip> = Vec::new();
        // The factory and the instances run plug-in code that may unwind: report what was made (or
        // taken from the pool) before the unwind drops it, then let it continue.
        let planned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.plan_slots(s, &rows, &specs, make, &mut per_strip, mode)));
        match planned {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                self.release_planned(per_strip);
                return Err(e);
            }
            Err(panic) => {
                self.release_planned(per_strip);
                std::panic::resume_unwind(panic);
            }
        }
        // A hosted MIDI effect stage's figure is what this plan holds for it (ADR 0064, 10.1): a
        // fresh instance's report, known only now; the snapshot `describe` read for a moved one (so
        // planning and provisioning use one figure); none for a cell left absent (a replacement
        // the factory could not make), whatever `describe` read from the instance it replaces.
        // So whenever a cell is fresh or `describe` took a hosted figure, the chains' figures are
        // read again, in `describe`'s order, from the planned cells. (A Session-only plan never
        // gets here with a figure this would change: it is taken only when `Desc` equals the
        // active plan's, so every slot keeps its key, plug-in, uid, channels and layout and every
        // stage `describe` read is moved.)
        let hosted_figure = |t: TrackId, uid: u64| s.track(t).is_some_and(|tr| tr.midi_effects.iter().any(|w| w.uid.get() == uid && w.is_hosted()));
        let fresh = per_strip.iter().any(|(_, _, ps, _)| ps.iter().any(|p| p.kind == CellKind::MidiFx && matches!(p.plan, SlotPlan::Fresh(_))));
        if fresh || desc.midi.iter().any(|(t, f)| f.iter().any(|(uid, _)| hosted_figure(*t, *uid))) {
            desc.midi = self.hosted_figures(s, &rows, &specs, &desc.midi, &per_strip);
        }
        let latency_of = |p: &PlannedSlot, me: &Self| match &p.plan {
            SlotPlan::Move { old, .. } => me.active.slots.get(old).map_or(0, |o| o.raw_latency.load(std::sync::atomic::Ordering::Acquire)),
            SlotPlan::Fresh(_) => p.latency,
            SlotPlan::Absent => 0,
        };
        let mut raw: SlotLatencies = per_strip
            .iter()
            .flat_map(|(_, _, ps, _)| ps.iter())
            .filter(|p| matches!(p.kind, CellKind::Insert | CellKind::Instrument) && !matches!(p.plan, SlotPlan::Absent))
            .map(|p| (p.key, latency_of(p, self)))
            .collect();
        for (track, spec) in &desc.external {
            raw.insert((*track, INSTRUMENT_SLOT), if self.live_input && !spec.src.is_empty() { spec.latency as usize } else { 0 });
        }
        // Each MIDI effect chain's requested latency, on a track whose instrument this plan holds (no
        // chain runs without one): planned like the instrument's, never bypassed by Low Latency
        // (ADR 0057, decision 7). The figures are the snapshot `describe` read.
        let runs_chain = |track: TrackId| {
            per_strip.iter().any(|(ti, _, ps, _)| {
                s.tracks.get(*ti).is_some_and(|t| t.id == track)
                    && ps.iter().any(|p| p.kind == CellKind::Instrument && !matches!(p.plan, SlotPlan::Absent))
            })
        };
        let midi: HashMap<TrackId, usize> =
            desc.midi.iter().filter(|(t, _)| runs_chain(*t)).map(|(t, f)| (*t, crate::midi_fx::latency::sum(f))).collect();
        for (track, latency) in &midi {
            raw.insert((*track, crate::MIDI_CHAIN_SLOT), *latency);
        }
        let selection_target = RenderTarget { in_channels: if self.live_input { self.target.in_channels } else { 0 }, ..self.target };
        desc.bypass = self
            .low_latency_limit
            .map_or_else(|| self.bypass.clone(), |limit| low_latency_bypass(s, &self.io, selection_target, &raw, limit, self.monitor_armed));
        let baseline = crate::low_latency::shared_latency(s, &self.io, selection_target, &raw, &BTreeSet::new());
        let effective = crate::low_latency::shared_latency(s, &self.io, selection_target, &raw, &desc.bypass);
        // Each track's planned instrument and insert latency, then the slowest path (F05).
        let planned: HashMap<TrackId, usize> = per_strip
            .iter()
            .filter_map(|(ti, _, ps, _)| {
                let t = s.tracks.get(*ti)?;
                let l = ps
                    .iter()
                    .filter(|p| {
                        p.kind == CellKind::Instrument
                            || (p.kind == CellKind::Insert
                                && t.mixer
                                    .inserts
                                    .get(p.index as usize)
                                    .and_then(Option::as_ref)
                                    .is_some_and(|ins| ins.active && !ins.bypass && !desc.bypass.contains(&ins.uid.get())))
                    })
                    .fold(t.freeze.as_ref().map_or(0, |f| f.latency as usize), |a, p| a.saturating_add(latency_of(p, self)))
                    .saturating_add(midi.get(&t.id).copied().unwrap_or(0));
                let hw = crate::hardware::latency_of(t, &self.io, self.target.sample_rate);
                Some((t.id, l.saturating_add(hw).saturating_add(crate::external::latency_of(t, &self.io, self.target.sample_rate))))
            })
            .collect();
        let planned_of = |t: &Track| planned.get(&t.id).copied().unwrap_or(0);
        let need1 = path_need(s, &planned_of);
        let need = need0.max(need1);
        // The click line holds Main's whole delay (#801), as planned with the instances made now.
        let click0 = desc.click;
        desc.click = click0.max(self.click_cap(main_need(s, need1, &planned_of), true, mode));
        if need > need0 || desc.click > click0 {
            // Fresh instances need longer lines than measured before they existed: check again.
            let cap_of = |t: &Track, ch: usize| match self.strip_cap(t, ch, need, true, mode) {
                (_, true) => 0,
                (cap, false) => cap,
            };
            let key_cap = |t: &Track, ch: usize| self.strip_cap(t, ch, need, true, mode).0;
            if let Err(e) = measure(s, &self.limits, block, &cap_of, &key_cap, desc.click) {
                self.release_planned(per_strip);
                return Err(e);
            }
        }

        // Strips and cells.
        let mut tables = PlanTables {
            low_latency: desc.low_latency,
            saved_latency: baseline.saturating_sub(effective),
            phase1,
            aux_end,
            main_fmt: s.main_format(),
            layers: desc.layers.clone().into_boxed_slice(),
            ..PlanTables::default()
        };
        let mut cells: Vec<CellLoc> = Vec::new();
        let mut moves = Vec::new();
        let mut attach = Vec::new();
        let mut shadow = Shadow { desc: None, ..Shadow::default() };
        let mut strip_moves = Vec::new();
        let mut key_caps: Vec<usize> = Vec::new();
        desc.strips.clear();
        for (si, (ti, layout, planned, clips)) in per_strip.iter().enumerate() {
            let Some(t) = s.tracks.get(*ti) else { continue };
            let ch = strip_channels(t, main_ch);
            let ch16 = u16::try_from(ch).unwrap_or(u16::MAX);
            let (cap, keep) = self.strip_cap(t, ch, need, true, mode);
            let mut st = Strip::new();
            st.buf = vec![vec![0.0; block]; ch];
            st.pre = (0..ch).map(|_| Vec::with_capacity(block)).collect();
            st.scratch = vec![0.0; block];
            // The fader's per-sample level and gate curves (ADR 0058, decision 16), counted in `strip_bytes`.
            st.level = vec![0.0; block];
            st.gate = vec![0.0; block];
            // The summing stages' scratch (ADR 0058 G2), counted in `strip_bytes`.
            st.chunk = vec![crate::matrix::Chunk::new()];
            st.mode_bypass = t.mixer.inserts.iter().map(|ins| ins.as_ref().is_some_and(|ins| desc.bypass.contains(&ins.uid.get()))).collect();
            st.plugins = (0..t.mixer.inserts.len()).map(|_| None).collect();
            // A cell per chain position up to the last hosted MIDI effect stage (ADR 0064, 8.2).
            let stages = planned.iter().filter(|p| p.kind == CellKind::MidiFx).map(|p| usize::from(p.index) + 1).max().unwrap_or(0);
            st.midi_fx = (0..stages).map(|_| None).collect();
            // What this plan provisions for the chain's stages (ADR 0057, decision 7).
            st.midi_provision = desc.midi.iter().find(|(id, _)| *id == t.id).map_or_else(|| Box::new([]) as Box<[_]>, |(_, f)| f.clone());
            st.hw = desc.hardware.iter().filter(|(id, _)| *id == t.id).map(|(_, sp)| crate::hardware::HwSlot::new(sp.clone(), block)).collect();
            st.ext = desc.external.iter().find(|(id, _)| *id == t.id).map(|(_, sp)| crate::external::ExtSlot::new(sp.clone()));
            st.clipbuf = vec![vec![0.0; block]; ch];
            // The taken outputs of its instrument (ADR 0068 decision 2.2), each as wide as the bus its
            // receiving track reads in the plan's session (`Session::with_output_busses`), and the
            // routed set: as `describe` read them into the structure (`Desc::outputs`).
            if let Some((_, taps, set)) = desc.outputs.iter().find(|(id, _, _)| *id == t.id) {
                for &(index, bus) in taps {
                    let width = s.busses.iter().find(|b| b.id == bus).map_or(1, |b| b.format.channels().clamp(1, MAX_CHANNELS));
                    st.outs.push(transit_dsp::OutputTap { index, buf: vec![vec![0.0; block]; width] });
                    st.out_busses.push(bus);
                }
                st.out_set = *set;
            }
            st.sink_routes = desc.sink_routes.get(si).cloned().unwrap_or_default();
            st.input_route = desc.input_routes.get(si).cloned().flatten();
            st.key_pre = desc.keys.iter().any(|k| k.pre && k.from == KeyEnd::Strip(si as u16));
            // A line for the strip's own signal before each keyed insert, in case its key arrives late.
            st.key_in = desc.keys.iter().filter(|k| usize::from(k.keyed) == si).map(|k| KeyIn::new(k.slot, ch, cap, block)).collect();
            key_caps.push(cap);
            // A strip that keeps its live lines gets placeholders: the move brings the lines.
            let line = || if keep { DelayLine::placeholder() } else { DelayLine::with_capacity(ch, cap, block) };
            st.tap = line();
            st.tap_pre = line();
            st.outbuf = (0..ch).map(|_| Vec::with_capacity(block)).collect();
            st.track = u16::try_from(*ti).unwrap_or(u16::MAX);
            st.id = t.id;
            st.layout = *layout;
            st.meter = StripMeter::prepared(ch, self.target.sample_rate);
            st.clip_fx = ClipFxTable(clips.iter().map(|(c, _, _)| (*c, ClipFx::new(sr, ch, false))).collect());
            let generation = match self.active.movable_strip(t.id, ch16, *layout).filter(|_| mode == CompileMode::Update) {
                Some((from, old)) => {
                    strip_moves.push(CellMove { kind: CellKind::Strip, from: from as u16, to: si as u16, expect: old.generation });
                    old.generation
                }
                None => match self.fresh_gen() {
                    Ok(g) => {
                        st.generation = g;
                        g
                    }
                    Err(e) => {
                        self.release_planned(per_strip);
                        return Err(e);
                    }
                },
            };
            let region = if si < phase1 {
                0
            } else if si < aux_end {
                1
            } else {
                2
            };
            desc.strips.push((
                t.id,
                st.track,
                region,
                ch16,
                *layout,
                t.mixer.inserts.len(),
                cap,
                clips.iter().map(|(c, e, k)| (*c, e.is_some(), k.is_some())).collect(),
            ));
            cells.push(CellLoc { strip: si as u16, index: 0, shape: Shape { kind: CellKind::Strip, ch: ch16, layout: *layout } });
            shadow.strips.push(ShadowStrip { track: t.id, generation, ch: ch16, layout: *layout, cap });
            tables.strips.push(st);
        }
        tables.keys = KeyBank::new(&desc.keys, block, |keyed| key_caps.get(usize::from(keyed)).copied().unwrap_or(0));
        tables.graph = crate::graph::strip_graph(phase1, aux_end.saturating_sub(phase1), &desc.layers, &desc.keys);
        tables.graph.tail = crate::graph::tail::build(&tables.graph, &desc.tail);
        tables.inputs = crate::graph::snapshots::Snapshots::new(&desc.tail, phase1, block);
        moves.extend(strip_moves);
        for (si, (_, layout, planned, _)) in per_strip.into_iter().enumerate() {
            for p in planned {
                let cell = u16::try_from(cells.len()).unwrap_or(u16::MAX);
                let loc = CellLoc {
                    strip: si as u16,
                    index: p.index,
                    shape: Shape { kind: p.kind, ch: u16::try_from(p.spec.ch).unwrap_or(u16::MAX), layout },
                };
                cells.push(loc);
                let long = if needs_storage(p.params) { p.params } else { 0 };
                let mut sh = ShadowSlot {
                    cell,
                    generation: SlotGen::VACANT,
                    spec: p.spec,
                    kind: p.kind,
                    layout,
                    heap: long,
                    latency: 0,
                    raw_latency: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                };
                match p.plan {
                    SlotPlan::Move { old, from, generation, applied } => {
                        let old = self.active.slots.get(&old);
                        sh.generation = generation;
                        if let Some(o) = old {
                            sh.raw_latency = Arc::clone(&o.raw_latency);
                        }
                        sh.latency = old.map_or(0, |o| o.latency);
                        sh.heap = old.map_or(0, |o| o.heap);
                        let from_move = u16::try_from(moves.len()).ok();
                        moves.push(CellMove { kind: p.kind, from, to: cell, expect: generation });
                        if let Some(n) = applied {
                            attach.push(Attach::Applied { cell, from_move, storage: vec![f32::NAN; n] });
                            sh.heap = n;
                        }
                    }
                    SlotPlan::Fresh(slot) => {
                        sh.generation = slot.generation;
                        sh.raw_latency = Arc::clone(&slot.raw_latency);
                        sh.latency = p.latency;
                        sh.heap = slot.applied.heap.len();
                        if let Some(c) = tables.slot_mut(&loc) {
                            *c = Some(*slot);
                        }
                    }
                    SlotPlan::Absent => {}
                }
                shadow.slots.insert(p.key, sh);
            }
        }
        let mut tracks: Vec<(TrackId, u16)> = tables.strips.iter().enumerate().map(|(i, st)| (st.id, i as u16)).collect();
        tracks.sort_unstable();
        tables.tracks = tracks.into_boxed_slice();
        let mut busses: Vec<(BusId, BusBuf)> =
            s.busses.iter().map(|b| (b.id, BusBuf::new(b.format, vec![vec![0.0; block]; b.format.channels().clamp(1, MAX_CHANNELS)]))).collect();
        busses.sort_by_key(|(id, _)| *id);
        busses.dedup_by_key(|(id, _)| *id);
        tables.busses = BusTable(busses);
        tables.main = vec![vec![0.0; block]; main_ch];
        tables.pre_click = vec![vec![0.0; block]; main_ch];
        tables.click = crate::click::ClickLine::new(desc.click, f64::from(self.target.sample_rate), block);
        tables.sinks = desc.sinks.iter().map(|sp| Sink::new(sp, block)).collect();
        tables.io = Arc::clone(&self.io);
        tables.main_meter = StripMeter::prepared(main_ch, self.target.sample_rate);
        shadow.cells = cells.len();
        tables.cells = cells.into_boxed_slice();
        shadow.tracks = tables.tracks.clone();
        shadow.desc = Some(desc);
        Ok(BuiltPlan { tables, moves, attach, shadow })
    }

    /// Every chain's figures as `describe` reads them, with each hosted stage's figure taken from
    /// its planned cell: a fresh instance's report, a moved one's figure in `read` (the snapshot
    /// `describe` took), none for a cell left absent.
    fn hosted_figures(
        &self,
        s: &Session,
        rows: &[usize],
        specs: &HashMap<(TrackId, usize), InstanceSpec>,
        read: &[(TrackId, crate::midi_fx::latency::Figures)],
        per_strip: &[PlannedStrip],
    ) -> Vec<(TrackId, crate::midi_fx::latency::Figures)> {
        let rate = f64::from(self.target.sample_rate);
        let mut out = Vec::new();
        for t in rows.iter().filter_map(|&ti| s.tracks.get(ti)).filter(|t| specs.contains_key(&(t.id, INSTRUMENT_SLOT))) {
            let before = read.iter().find(|(id, _)| *id == t.id).map_or(&[][..], |(_, f)| &f[..]);
            let cell = |uid: u64| {
                per_strip.iter().flat_map(|(_, _, ps, _)| ps.iter()).find(|p| p.key.0 == t.id && p.kind == CellKind::MidiFx && p.spec.uid == uid)
            };
            let figures = crate::midi_fx::latency::requested(s, t, rate, &|_, uid| match cell(uid).map(|p| &p.plan) {
                Some(SlotPlan::Fresh(_)) => cell(uid).map_or(0, |p| p.latency),
                Some(SlotPlan::Move { .. }) => crate::midi_fx::latency::of(before, uid),
                Some(SlotPlan::Absent) | None => 0,
            });
            if !figures.is_empty() {
                out.push((t.id, figures));
            }
        }
        out
    }
}
