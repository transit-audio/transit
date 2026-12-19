//! Control-side Low Latency selection. No session flags are changed.
use crate::*;
use std::collections::{BTreeMap, BTreeSet};
use transit_model::{EdgeKind, RouteNode};

/// `tracks`: the adopted plan's session's tracks (the strips' `track` indices point into them).
/// The same loop gathers each strip's observation for the heard position into `heard` (ADR 0072
/// rule 2.2: one OR and one addition per strip).
pub(crate) fn observe_raw<'a>(
    strips: impl Iterator<Item = &'a mut Strip>,
    tracks: &[Track],
    status: &mut PlanStatus,
    heard: &mut crate::heard::HeardSum,
) {
    use std::sync::atomic::Ordering;
    for st in strips {
        heard.add(st.heard.take());
        guarded(st, |st| {
            // A hosted MIDI effect stage's instance too: a restart that changes its latency asks for
            // a plan that requests the new figure (ADR 0064, 10.1).
            for slot in st.instrument.iter().chain(st.plugins.iter().flatten()).chain(st.midi_fx.iter().flatten()) {
                let raw = if slot.failed { 0 } else { slot.plugin.latency() };
                if slot.raw_latency.swap(raw, Ordering::AcqRel) != raw {
                    status.raw_latency_revision = status.raw_latency_revision.saturating_add(1);
                }
            }
            // The first observation since an adoption: a hosted MIDI effect stage the adopted plan
            // counts whose observed figure differs from what the plan provisions for it asks for a
            // plan again. A change observed while another plan was pending bumped that plan's
            // revision, which the adoption cleared, and its cell's figure stays observed, so no
            // later swap would ask (ADR 0064 HM6). A plan that provisions the observed figure asks
            // nothing. Which stages the plan counts is a function of the adopted session and the
            // cells the plan holds, exactly as the compiler decided it (`latency::requested`: a
            // hosted stage of the track's own chain, not bypassed, whose cell is held, on a strip
            // whose instrument cell is held), read here from the adopted session, never from the
            // instrument's cached chain; a Session-only plan carries it in its session. A stage the
            // plan does not count (bypassed, absent, no instrument) is not compared.
            if !std::mem::replace(&mut st.midi_checked, true) && st.instrument.is_some() && !st.midi_fx.is_empty() {
                let effects = tracks.get(usize::from(st.track)).map_or(&[][..], |t| &t.midi_effects[..]);
                let counted =
                    |uid: u64| effects.iter().take(transit_model::MAX_MIDI_EFFECTS).any(|w| w.uid.get() == uid && w.is_hosted() && !w.bypass);
                let stale = st.midi_fx.iter().flatten().any(|c| {
                    c.midi_stage.as_ref().is_some_and(|m| {
                        counted(m.uid) && c.raw_latency.load(Ordering::Acquire) != crate::midi_fx::latency::of(&st.midi_provision, m.uid)
                    })
                });
                if stale {
                    status.raw_latency_revision = status.raw_latency_revision.saturating_add(1);
                }
            }
            // A MIDI effect whose reported latency changed asks for a plan that provisions it
            // (ADR 0057, decision 7: deferred activation).
            if let Some(e) = st.instrument.as_mut().and_then(|i| i.events.as_deref_mut())
                && e.fx.observe_latency()
            {
                status.raw_latency_revision = status.raw_latency_revision.saturating_add(1);
            }
        });
    }
}

/// Raw, available instrument/insert latencies, keyed by track and slot.
pub type SlotLatencies = BTreeMap<(TrackId, usize), usize>;

/// The machine limit in frames; invalid preferences use the zero-latency default.
#[must_use]
pub fn low_latency_frames(limit_ms: f64, rate: u32) -> usize {
    if !limit_ms.is_finite() || limit_ms < 0.0 {
        return 0;
    }
    (limit_ms * f64::from(rate) / 1000.0).floor().min(MAX_LATENCY as f64) as usize
}

/// Select only available software audio inserts on over-budget live audio paths.
/// Longest prefixes/suffixes identify the union of over-budget paths without enumerating
/// exponentially many paths through a branching bus graph. Each iteration removes one slot.
#[must_use]
pub fn low_latency_bypass(
    s: &Session,
    io: &transit_model::IoMap,
    target: RenderTarget,
    raw: &SlotLatencies,
    limit_ms: f64,
    monitor_armed: bool,
) -> BTreeSet<u64> {
    let graph = Paths::new(s, io, target, monitor_armed);
    let limit = low_latency_frames(limit_ms, target.sample_rate);
    let head = graph.heads(s, raw);
    let mut selected = BTreeSet::new();
    loop {
        let own = graph.costs(s, io, target, raw, &selected, false);
        let (prefix, suffix) = graph.walk(&own, &head, &graph.seeds);
        let mut best: Option<(usize, u64, u64)> = None;
        for (ti, t) in s.tracks.iter().enumerate().filter(|(_, t)| !t.inactive && t.freeze.is_none()) {
            let node = if t.kind == TrackKind::Master { graph.main } else { ti };
            let (Some(pre), Some(post)) = (prefix[node], suffix[node]) else { continue };
            if pre.saturating_sub(own[node]).saturating_add(post) <= limit {
                continue;
            }
            for (i, ins) in t.mixer.inserts.iter().enumerate().filter_map(|(i, x)| x.as_ref().map(|x| (i, x))) {
                if !ins.active || ins.bypass || ins.hardware.is_some() || selected.contains(&ins.uid.get()) {
                    continue;
                }
                let latency = raw.get(&(t.id, i)).copied().unwrap_or(0);
                if latency == 0 {
                    continue;
                }
                let candidate = (latency, t.id.0, ins.uid.get());
                if best.is_none_or(|b| latency > b.0 || (latency == b.0 && (candidate.1, candidate.2) < (b.1, b.2))) {
                    best = Some(candidate);
                }
            }
        }
        let Some((_, _, uid)) = best else { break };
        selected.insert(uid);
    }
    selected
}

/// The longest live route from `track` to a terminal (Main, which counts the master chain, or an
/// output path), the track's own cost included, by the walk [`low_latency_bypass`] uses, with the
/// `selected` slots left out (ADR 0073 rule 3.1's own path to Main). 0 for a track the session
/// does not hold or whose route reaches no terminal.
pub(crate) fn route_latency(
    s: &Session,
    io: &transit_model::IoMap,
    target: RenderTarget,
    raw: &SlotLatencies,
    selected: &BTreeSet<u64>,
    track: TrackId,
) -> usize {
    let Some((i, t)) = s.tracks.iter().enumerate().find(|(_, t)| t.id == track) else { return 0 };
    let graph = Paths::new(s, io, target, true);
    let own = graph.costs(s, io, target, raw, selected, false);
    let (_, suffix) = graph.walk(&own, &graph.heads(s, raw), &graph.seeds);
    let node = if t.kind == TrackKind::Master { graph.main } else { i };
    suffix.get(node).copied().flatten().unwrap_or(0)
}

fn hardware_cost(t: &Track, io: &transit_model::IoMap, target: RenderTarget, sinks: &[SinkSpec]) -> usize {
    hardware::specs_of(t, io, sinks, target.in_channels, target.sample_rate)
        .iter()
        .filter(|h| h.runs() && t.mixer.inserts.get(usize::from(h.slot)).and_then(Option::as_ref).is_some_and(|i| i.active && !i.bypass))
        .fold(0usize, |sum, h| sum.saturating_add(h.latency as usize))
}

/// The heard delay for the same raw snapshot (ADR 0072's `A(f)`): [`shared_latency`] with Delay
/// Compensation on, the master chain's latency with it off. Used only on control.
pub(crate) fn heard_latency(s: &Session, io: &transit_model::IoMap, target: RenderTarget, raw: &SlotLatencies, selected: &BTreeSet<u64>) -> usize {
    if s.edit.delay_compensation {
        return shared_latency(s, io, target, raw, selected);
    }
    Paths::new(s, io, target, true).costs(s, io, target, raw, selected, true).last().copied().unwrap_or(0)
}

/// Shared latency for the same raw snapshot, including key alignment. Used only on
/// control; the readout's actual L and M always come from the audio status.
pub(crate) fn shared_latency(s: &Session, io: &transit_model::IoMap, target: RenderTarget, raw: &SlotLatencies, selected: &BTreeSet<u64>) -> usize {
    if !s.edit.delay_compensation {
        return 0;
    }
    let (main, other) = walk_ages(s, io, target, raw, selected, &mut |_, _, _| {});
    let costs = Paths::new(s, io, target, true).costs(s, io, target, raw, selected, true);
    let master = costs.last().copied().unwrap_or(0);
    main.saturating_add(master).max(other)
}

/// The age of the audio a hardware insert at slot `slot` of `track` sends, as the plan's
/// compensation plays it (ADR 0073 rule 2.3's SENT shift): the strip's input arrival (an aux's bus
/// arrival, so upstream track and bus latency), its instrument and MIDI effect chain, and its
/// running slots before `slot`, each with any keyed pre-slot delay. None when the slot holds no
/// running insert.
pub(crate) fn send_age(
    s: &Session,
    io: &transit_model::IoMap,
    target: RenderTarget,
    raw: &SlotLatencies,
    selected: &BTreeSet<u64>,
    track: TrackId,
    slot: usize,
) -> Option<usize> {
    let mut age = None;
    walk_ages(s, io, target, raw, selected, &mut |t, k, a| {
        if t == track && k == slot {
            age = Some(a);
        }
    });
    age
}

/// The walk [`shared_latency`] counts: every live strip in render order, its arrival and its slots;
/// `at_slot(track, k, age)` for each running insert slot with the age of the audio it reads. Returns
/// the latest arrival at Main (before the master chain) and at an output path.
fn walk_ages(
    s: &Session,
    io: &transit_model::IoMap,
    target: RenderTarget,
    raw: &SlotLatencies,
    selected: &BTreeSet<u64>,
    at_slot: &mut dyn FnMut(TrackId, usize, usize),
) -> (usize, usize) {
    let mut graph = RouteScratch::new();
    graph.reserve(s);
    graph.layer(s);
    let cut: Vec<_> = graph.dropped().copied().collect();
    let mut tracks = vec![0usize; s.tracks.len()];
    // Where each track's instrument slot ends: what its taken outputs' receiving tracks arrive at.
    let mut heads = vec![0usize; s.tracks.len()];
    let mut buses = vec![0usize; s.busses.len()];
    let sinks = plan_sinks(s, io, target.out_channels).sinks;
    let mut main = 0usize;
    let mut other = 0usize;
    for &ti in graph.order() {
        let Some(t) = s.tracks.get(ti).filter(|t| live(t)) else { continue };
        // A receiving track arrives at its source's instrument slot, before the source's inserts
        // (ADR 0068 decision 2.5), as the mix's delay compensation plays it.
        let arrive = graph
            .edges()
            .iter()
            .filter(|e| e.to == RouteNode::Track(ti) && !cut.contains(e))
            .filter_map(|e| match (e.kind, e.from) {
                (EdgeKind::Input, RouteNode::Bus(i)) => buses.get(i).copied(),
                (EdgeKind::InstrumentOutput, RouteNode::Track(i)) => heads.get(i).copied(),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        // A frozen track's render holds its MIDI effect chain's latency; a live one's chain counts
        // like its instrument (ADR 0057, decision 7).
        let mut own = t.freeze.as_ref().map_or_else(
            || raw.get(&(t.id, INSTRUMENT_SLOT)).copied().unwrap_or(0).saturating_add(raw.get(&(t.id, MIDI_CHAIN_SLOT)).copied().unwrap_or(0)),
            |f| f.latency as usize,
        );
        heads[ti] = arrive.saturating_add(own.min(MAX_LATENCY));
        let hw = hardware::specs_of(t, io, &sinks, target.in_channels, target.sample_rate);
        for (k, ins) in t.mixer.inserts.iter().enumerate().filter_map(|(k, i)| i.as_ref().map(|i| (k, i))) {
            if !ins.active || ins.bypass || selected.contains(&ins.uid.get()) {
                continue;
            }
            if ins.hardware.is_some() {
                // A hardware slot sends only when the renderer runs it (its sink, return and a live
                // input resolved): one that does not delays nothing it would have sent.
                if target.in_channels > 0
                    && let Some(h) = hw.iter().find(|h| usize::from(h.slot) == k && h.runs())
                {
                    at_slot(t.id, k, arrive.saturating_add(own.min(MAX_LATENCY)));
                    own = own.saturating_add(h.latency as usize);
                }
                continue;
            }
            at_slot(t.id, k, arrive.saturating_add(own.min(MAX_LATENCY)));
            if t.freeze.is_some() {
                continue;
            }
            let Some(raw) = raw.get(&(t.id, k)) else { continue };
            for e in graph
                .edges()
                .iter()
                .filter(|e| e.to == RouteNode::Track(ti) && matches!(e.kind, EdgeKind::Key { slot, .. } if slot == k) && !cut.contains(e))
            {
                let key = match e.from {
                    RouteNode::Track(i) => tracks[i],
                    RouteNode::Bus(i) => buses[i],
                    RouteNode::Main => 0,
                }
                .min(MAX_LATENCY);
                own = own.max(key.saturating_sub(arrive));
            }
            own = own.saturating_add(*raw);
        }
        let end = arrive.saturating_add(own.min(MAX_LATENCY));
        tracks[ti] = end;
        for e in graph.edges().iter().filter(|e| e.from == RouteNode::Track(ti) && !matches!(e.kind, EdgeKind::Key { .. }) && !cut.contains(e)) {
            match e.to {
                RouteNode::Bus(i) => buses[i] = buses[i].max(end),
                RouteNode::Main => main = main.max(end),
                _ => {}
            }
        }
        if sink::sink_routes(t, &sinks).iter().any(Option::is_some) {
            other = other.max(end);
        }
    }
    (main, other)
}

struct Paths {
    main: usize,
    edges: Vec<(usize, usize)>,
    /// Instrument output edges (ADR 0068): from a source track to its receiving track, leaving the
    /// source at its instrument slot, before its inserts (decision 2.5).
    taps: Vec<(usize, usize)>,
    order: Vec<usize>,
    seeds: Vec<bool>,
    terminal: Vec<bool>,
    sinks: Vec<SinkSpec>,
}

impl Paths {
    /// `monitor_armed` is Options > Monitor Armed Tracks: off, a record-armed audio track is not a
    /// live path unless Input Monitoring is on (instrument and MIDI tracks stay seeds). A frozen
    /// track is never a seed: it monitors nothing.
    fn new(s: &Session, io: &transit_model::IoMap, target: RenderTarget, monitor_armed: bool) -> Self {
        let main = s.tracks.len() + s.busses.len();
        let mut route = RouteScratch::new();
        route.reserve(s);
        route.layer(s);
        let index = |node| match node {
            RouteNode::Track(i) => i,
            RouteNode::Bus(i) => s.tracks.len() + i,
            RouteNode::Main => main,
        };
        let dropped: Vec<_> = route.dropped().copied().collect();
        let all: Vec<_> = route
            .edges()
            .iter()
            // Keys and MIDI routes (ADR 0065) carry no audio: neither is a live audio path.
            .filter(|e| !matches!(e.kind, EdgeKind::Key { .. } | EdgeKind::Midi) && !dropped.contains(e))
            .filter(|e| {
                [e.from, e.to].iter().all(|n| match n {
                    RouteNode::Track(i) => s.tracks.get(*i).is_some_and(|t| !t.inactive),
                    _ => true,
                })
            })
            .map(|e| (index(e.from), index(e.to), e.kind == EdgeKind::InstrumentOutput))
            .collect();
        let mut priority = route.order().to_vec();
        priority.extend(s.tracks.len()..=main);
        let mut order = Vec::with_capacity(main + 1);
        let mut degree = vec![0usize; main + 1];
        for &(_, to, _) in &all {
            degree[to] += 1;
        }
        while let Some(&node) = priority.iter().find(|&&i| degree[i] == 0 && !order.contains(&i)) {
            order.push(node);
            for &(_, to, _) in all.iter().filter(|(from, _, _)| *from == node) {
                degree[to] = degree[to].saturating_sub(1);
            }
        }
        let edges = all.iter().filter(|e| !e.2).map(|&(from, to, _)| (from, to)).collect();
        let taps = all.iter().filter(|e| e.2).map(|&(from, to, _)| (from, to)).collect();
        let sinks = plan_sinks(s, io, target.out_channels).sinks;
        let mut terminal = vec![false; main + 1];
        terminal[main] = true;
        let mut seeds = vec![false; main + 1];
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| !t.inactive) {
            if t.kind == TrackKind::Master {
                seeds[main] = true;
                continue;
            }
            // A frozen track plays its render, never its input, armed or not (#730).
            seeds[i] = t.freeze.is_none() && (t.mixer.input_monitor || (t.mixer.record_arm && (monitor_armed || t.kind != TrackKind::Audio)));
            terminal[i] = sink::sink_routes(t, &sinks).iter().any(Option::is_some);
        }
        Self { main, edges, taps, order, seeds, terminal, sinks }
    }

    /// Each node's instrument-slot cost (its instrument and MIDI effect chain, or a frozen track's
    /// render), the part of its own cost a taken output's receiving track waits for.
    fn heads(&self, s: &Session, raw: &SlotLatencies) -> Vec<usize> {
        let mut head = vec![0usize; self.main + 1];
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| !t.inactive && t.kind != TrackKind::Master) {
            head[i] = t.freeze.as_ref().map_or_else(
                || raw.get(&(t.id, INSTRUMENT_SLOT)).copied().unwrap_or(0).saturating_add(raw.get(&(t.id, MIDI_CHAIN_SLOT)).copied().unwrap_or(0)),
                |f| f.latency as usize,
            );
        }
        head
    }

    fn costs(
        &self,
        s: &Session,
        io: &transit_model::IoMap,
        target: RenderTarget,
        raw: &SlotLatencies,
        selected: &BTreeSet<u64>,
        clamp: bool,
    ) -> Vec<usize> {
        let mut cost = vec![0usize; self.main + 1];
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| !t.inactive) {
            let mut n = t.freeze.as_ref().map_or(0, |f| f.latency as usize);
            if t.freeze.is_none() {
                n = n.saturating_add(raw.get(&(t.id, INSTRUMENT_SLOT)).copied().unwrap_or(0));
                // The MIDI effect chain counts on the path and is never selected (ADR 0057, decision 7).
                n = n.saturating_add(raw.get(&(t.id, MIDI_CHAIN_SLOT)).copied().unwrap_or(0));
                for (k, ins) in t.mixer.inserts.iter().enumerate().filter_map(|(k, x)| x.as_ref().map(|x| (k, x))) {
                    if ins.active && !ins.bypass && !selected.contains(&ins.uid.get()) {
                        n = n.saturating_add(raw.get(&(t.id, k)).copied().unwrap_or(0));
                    }
                }
            }
            // Match the renderer: software instances disappear when frozen, but a stored
            // hardware slot can still run through the live duplex input.
            if target.in_channels > 0 {
                n = n.saturating_add(hardware_cost(t, io, target, &self.sinks));
            }
            let at = if t.kind == TrackKind::Master { self.main } else { i };
            cost[at] = cost[at].saturating_add(if clamp { n.min(MAX_LATENCY) } else { n });
        }
        cost
    }

    /// The longest live path cost ending at each node (`prefix`, from a seed) and starting at it
    /// (`suffix`, to a terminal), each counting the node's own cost. An instrument output edge
    /// leaves its source at the source's instrument slot (`head`): the receiving track's prefix
    /// counts the source's head, not its inserts, and the source's suffix does not follow the edge,
    /// so the source's inserts are never on a receiving track's path. (A source reads no bus and
    /// takes no output, ADR 0068 M1 to M5, so nothing upstream of its head loses a path.)
    fn walk(&self, own: &[usize], head: &[usize], seeds: &[bool]) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
        let mut prefix: Vec<Option<usize>> = seeds.iter().zip(own).map(|(seed, n)| seed.then_some(*n)).collect();
        for &node in &self.order {
            if let Some(n) = prefix[node] {
                for &(_, to) in self.edges.iter().filter(|(from, _)| *from == node) {
                    let value = n.saturating_add(own[to]);
                    prefix[to] = Some(prefix[to].unwrap_or(0).max(value));
                }
                let at_head = n.saturating_sub(own[node]).saturating_add(head[node]);
                for &(_, to) in self.taps.iter().filter(|(from, _)| *from == node) {
                    let value = at_head.saturating_add(own[to]);
                    prefix[to] = Some(prefix[to].unwrap_or(0).max(value));
                }
            }
        }
        let mut suffix: Vec<Option<usize>> = self.terminal.iter().zip(own).map(|(end, n)| end.then_some(*n)).collect();
        for &node in self.order.iter().rev() {
            for &(_, to) in self.edges.iter().filter(|(from, _)| *from == node) {
                if let Some(n) = suffix[to] {
                    suffix[node] = Some(suffix[node].unwrap_or(0).max(n.saturating_add(own[node])));
                }
            }
        }
        (prefix, suffix)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn frozen_and_inactive_chains_do_not_inflate_the_shared_latency_savings() {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        let frozen = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let inactive = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let t = s.track_mut(frozen).unwrap();
        t.mixer.input_monitor = true;
        t.mixer.output = Route::Hardware("Out 5-6".into());
        t.mixer.inserts[0] = Some(transit_model::Insert::hardware("Out 3-4", "In 3-4"));
        t.mixer.inserts[1] = Some(transit_model::Insert::new("gain"));
        t.freeze = Some(transit_model::Frozen { source: transit_model::SourceId(1), start: 0, length: 1000, hash: 0, revision: 0, latency: 100 });
        let t = s.track_mut(inactive).unwrap();
        t.inactive = true;
        t.mixer.record_arm = true;
        t.mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
        let ins = transit_model::Insert::new("gain");
        let uid = ins.uid.get();
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(ins);
        let mut io = transit_model::IoMap::for_device("test", "duplex", 4, 6);
        io.set_hardware_latency(transit_model::HardwareLatency {
            send: "Out 3-4".into(),
            ret: "In 3-4".into(),
            round_trip_frames: 700,
            rate: 48_000,
            measured_at: 1,
            input_device: String::new(),
            input_ports: Vec::new(),
            device_rate: 0,
            normalized_frames: None,
        });
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 64, out_channels: 6, in_channels: 4 };
        let raw = SlotLatencies::from([((frozen, 1), 192), ((inactive, 0), 999), ((master, 0), 300)]);
        let set = low_latency_bypass(&s, &io, target, &raw, 0.0, true);
        assert_eq!(set, BTreeSet::from([uid]));
        assert_eq!(shared_latency(&s, &io, target, &raw, &BTreeSet::new()), 800);
        assert_eq!(shared_latency(&s, &io, target, &raw, &set), 800);
        s.track_mut(frozen).unwrap().mixer.inserts[0] = None;
        assert_eq!(shared_latency(&s, &io, target, &raw, &BTreeSet::new()), 300);
        assert_eq!(shared_latency(&s, &io, target, &raw, &set), 100);
    }

    #[test]
    fn an_armed_audio_track_seeds_the_path_only_while_armed_tracks_are_monitored() {
        let mut s = Session::default();
        let audio = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let monitored = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        s.track_mut(audio).unwrap().mixer.record_arm = true;
        s.track_mut(monitored).unwrap().mixer.record_arm = true;
        s.track_mut(monitored).unwrap().mixer.input_monitor = true;
        s.track_mut(synth).unwrap().mixer.record_arm = true;
        let io = transit_model::IoMap::for_device("test", "duplex", 2, 2);
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 64, out_channels: 2, in_channels: 2 };
        assert_eq!(&Paths::new(&s, &io, target, true).seeds[..3], [true, true, true]);
        assert_eq!(
            &Paths::new(&s, &io, target, false).seeds[..3],
            [false, true, true],
            "armed audio drops out; input monitoring and instruments stay"
        );
    }

    #[test]
    fn a_frozen_track_never_seeds_a_live_path() {
        let mut s = Session::default();
        let armed = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let monitored = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let frozen = transit_model::Frozen { source: transit_model::SourceId(1), start: 0, length: 1000, hash: 0, revision: 0, latency: 0 };
        for t in [armed, monitored, synth] {
            let t = s.track_mut(t).unwrap();
            t.mixer.record_arm = true;
            t.freeze = Some(frozen.clone());
        }
        s.track_mut(monitored).unwrap().mixer.input_monitor = true;
        let io = transit_model::IoMap::for_device("test", "duplex", 2, 2);
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 64, out_channels: 2, in_channels: 2 };
        assert_eq!(&Paths::new(&s, &io, target, true).seeds[..3], [false, false, false], "frozen: armed, monitored and instrument alike");
    }

    /// ADR 0065: a MIDI route is no audio path. Adding one (Listen off, the destination neither
    /// armed nor monitored) leaves Low Latency's bypass selection as it was.
    #[test]
    fn a_midi_route_does_not_make_its_destination_a_live_audio_path() {
        let mut s = Session::default();
        let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let bass = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Bass"));
        s.track_mut(keys).unwrap().mixer.record_arm = true;
        let on_keys = transit_model::Insert::new("gain");
        let keys_uid = on_keys.uid.get();
        s.track_mut(keys).unwrap().mixer.inserts[0] = Some(on_keys);
        s.track_mut(bass).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
        let io = transit_model::IoMap::for_device("test", "duplex", 2, 2);
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 64, out_channels: 2, in_channels: 2 };
        let raw = SlotLatencies::from([((keys, 0), 300), ((bass, 0), 500)]);
        let before = low_latency_bypass(&s, &io, target, &raw, 0.0, true);
        assert_eq!(before, BTreeSet::from([keys_uid]), "only the armed track is a live path");
        s.track_mut(bass).unwrap().midi_from = Some(transit_model::MidiFrom { track: keys, listen: false });
        assert!(s.route_graph().edges().iter().any(|e| e.kind == EdgeKind::Midi), "the route is in force");
        assert_eq!(low_latency_bypass(&s, &io, target, &raw, 0.0, true), before, "Bass's insert is not selected");
    }

    /// ADR 0068 decision 2.5: a receiving track arrives at its source's instrument slot (100), not
    /// at 0 and not after the source's inserts (500), in the shared latency and in the bypass
    /// selection: with the source's main output routed nowhere, only the receiver's own insert is
    /// on a live path to Main, so it alone is selected.
    #[test]
    fn a_receiving_track_waits_for_its_source_instrument_and_not_its_inserts() {
        const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
        let snare = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drums Snare"));
        let on_drums = transit_model::Insert::new("gain");
        let on_snare = transit_model::Insert::new("gain");
        let snare_uid = on_snare.uid.get();
        {
            let t = s.track_mut(drums).unwrap();
            t.instrument = Some(transit_model::Insert::new(PLUGIN));
            t.mixer.record_arm = true;
            t.mixer.output = Route::None;
            t.mixer.inserts[0] = Some(on_drums);
        }
        {
            let t = s.track_mut(snare).unwrap();
            t.mixer.input = Route::None;
            t.mixer.output = Route::Main;
            t.mixer.inserts[0] = Some(on_snare);
            t.audio_from = Some(transit_model::AudioFrom {
                track: drums,
                slot: transit_model::SourceSlot::Instrument,
                plugin: PLUGIN.into(),
                plugin_name: String::new(),
                output: transit_model::OutputKey { index: 1, id: Some(2), name: "Snare".into(), channels: 2 },
                parked: false,
            });
        }
        assert!(s.route_graph().edges().iter().any(|e| e.kind == EdgeKind::InstrumentOutput), "the route is connected");
        let io = transit_model::IoMap::for_device("test", "duplex", 2, 2);
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 64, out_channels: 2, in_channels: 2 };
        let raw = SlotLatencies::from([((drums, INSTRUMENT_SLOT), 100), ((drums, 0), 500), ((snare, 0), 200)]);
        assert_eq!(shared_latency(&s, &io, target, &raw, &BTreeSet::new()), 300, "the instrument's 100, then the receiver's 200");
        assert_eq!(low_latency_bypass(&s, &io, target, &raw, 0.0, true), BTreeSet::from([snare_uid]), "the source's insert is on no live path");
    }

    /// ADR 0068 decision 2.5 in the bypass selection's budget: the receiving track's live path is the
    /// source's instrument (100) and its own insert (200), 300 frames, never the source's inserts
    /// (500). Within a 480-frame limit (10 ms at 48 kHz) nothing is bypassed: the receiver keeps its
    /// insert. Below 300 frames (5 ms, 240) the receiver's insert is selected.
    #[test]
    fn a_receiving_track_within_the_limit_keeps_its_insert_whatever_the_source_inserts_cost() {
        const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";
        let mut s = Session::default();
        let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
        let snare = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drums Snare"));
        let on_snare = transit_model::Insert::new("gain");
        let snare_uid = on_snare.uid.get();
        {
            let t = s.track_mut(drums).unwrap();
            t.instrument = Some(transit_model::Insert::new(PLUGIN));
            t.mixer.record_arm = true;
            t.mixer.output = Route::None;
            t.mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
        }
        {
            let t = s.track_mut(snare).unwrap();
            t.mixer.input = Route::None;
            t.mixer.output = Route::Main;
            t.mixer.inserts[0] = Some(on_snare);
            t.audio_from = Some(transit_model::AudioFrom {
                track: drums,
                slot: transit_model::SourceSlot::Instrument,
                plugin: PLUGIN.into(),
                plugin_name: String::new(),
                output: transit_model::OutputKey { index: 1, id: Some(2), name: "Snare".into(), channels: 2 },
                parked: false,
            });
        }
        let io = transit_model::IoMap::for_device("test", "duplex", 2, 2);
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 64, out_channels: 2, in_channels: 2 };
        let raw = SlotLatencies::from([((drums, INSTRUMENT_SLOT), 100), ((drums, 0), 500), ((snare, 0), 200)]);
        assert_eq!(low_latency_bypass(&s, &io, target, &raw, 10.0, true), BTreeSet::new(), "300 frames fit a 480-frame limit");
        assert_eq!(low_latency_bypass(&s, &io, target, &raw, 5.0, true), BTreeSet::from([snare_uid]), "300 frames exceed a 240-frame limit");
    }
}
