use super::*;

/// Ceiling on one in-memory offline render (samples summed over channels): 2^29 f32 = 2 GiB, about
/// 93 minutes of stereo at 48 kHz. Longer requests are truncated rather than exhausting memory;
/// [`RangeRender`] streams any length.
pub const MAX_RENDER_SAMPLES: usize = 1 << 29;

/// Offline render of the main mix over `range` (planar, [`main_channels`] channels in SMPTE/WAV
/// order). The mix's delay-compensation latency is removed, so the result lines up with the
/// timeline.
pub fn render_range(s: &Session, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, None, range, block)
}

/// Offline render of one bus over `range` (planar, the bus format's channel count).
/// The compensation delay written onto the bus is removed (track inserts, and the aux returns
/// when an aux returns onto it), so the bus lines up with the timeline. An unknown bus is silent.
pub fn render_bus(s: &Session, bus: BusId, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory(s, Some(bus), range, block)
}

fn render_in_memory(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> Vec<Vec<f32>> {
    render_in_memory_timed(s, bus, range, block).0
}

/// [`render_in_memory`] and the mix's initial latency in samples (freeze metadata).
fn render_in_memory_timed(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> (Vec<Vec<f32>>, usize) {
    let nch = source_channels(s, bus);
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
    let mut out: Vec<Vec<f32>> = (0..nch).map(|_| Vec::with_capacity(len)).collect();
    let mut render = RangeRender::new(s, bus, Range::new(range.start, range.start + len as i64), block);
    while let Some((chunk, n)) = render.next_block() {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(c.get(..n).unwrap_or_default());
        }
    }
    (out, render.latency)
}

/// Channels of the main mix, or of `bus` (none for an unknown bus).
pub fn source_channels(s: &Session, bus: Option<BusId>) -> usize {
    match bus {
        Some(id) => s.bus(id).map_or(0, |b| b.format.channels()),
        None => main_channels(s),
    }
}

/// [`render_range`] or [`render_bus`] of any length, a block at a time.
///
/// It renders through the plan renderer, the one the live player uses: the session is compiled
/// once by a [`PlanCompiler`] for a headless [`RenderTarget`] (device generation 0), adopted by a
/// [`MixEngine::realtime`] engine and driven with [`MixEngine::render_active`], so tempo and meter
/// maps, automation, delay compensation and plug-in state behave exactly as they do live. Each
/// block is placed at its render position minus its reported latency: overlapping frames are
/// dropped on growth, and gaps are filled with silence on shrinkage. The live compensation
/// crossfade and device restart fades are retained; only this timeline splice differs. The
/// engine works on a snapshot of the session taken in [`RangeRender::try_new`]. Before the first
/// printed frame the adopted chain runs in for [`RUN_IN_SECONDS`] with the transport stopped at
/// the range start (ADR 0038, #332 amendment), so a print starts from a settled chain.
pub struct RangeRender {
    pub(crate) eng: MixEngine,
    bus: Option<BusId>,
    tmp: Vec<Vec<f32>>,
    start: Samples,
    /// Input frames rendered, independently of output frames delivered.
    done: usize,
    written: usize,
    total: usize,
    /// Initial latency, retained for the freeze metadata returned by the timed helper.
    latency: usize,
    current_latency: usize,
    /// A rendered block waiting behind a gap introduced by a latency decrease.
    pending: usize,
    gap: usize,
    silence: Vec<Vec<f32>>,
    /// The output paths this render fills after Main's channels in `tmp`, in order (empty unless
    /// built by [`RangeRender::try_new_paths`]).
    sinks: Vec<SinkSpec>,
    /// Frames of the run-in ([`RUN_IN_SECONDS`]) still to run before the first printed frame.
    run_in_left: usize,
    /// Blocks processed so far, run-in blocks included.
    slices: usize,
}

impl RangeRender {
    /// Renders the main mix over `range`, or `bus` when one is named. A session the plan compiler
    /// refuses (over its limits) renders nothing; use [`RangeRender::try_new`] to learn why.
    pub fn new(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> Self {
        Self::try_new(s, bus, range, block).unwrap_or_else(|err| {
            log::error!("offline render: the session could not be compiled: {err:?}");
            let target = Self::target(s, block);
            RangeRender {
                eng: MixEngine::realtime(target),
                bus,
                tmp: Vec::new(),
                start: range.start,
                done: 0,
                written: 0,
                total: 0,
                latency: 0,
                current_latency: 0,
                pending: 0,
                gap: 0,
                silence: Vec::new(),
                sinks: Vec::new(),
                run_in_left: 0,
                slices: 0,
            }
        })
    }

    /// The headless target an offline render compiles for: the session's rate, no device.
    fn target(s: &Session, block: usize) -> RenderTarget {
        Self::target_for(s, block, 0)
    }

    fn target_for(s: &Session, block: usize, out_channels: u16) -> RenderTarget {
        RenderTarget {
            device: DeviceGeneration(0),
            sample_rate: s.sample_rate.hz(),
            max_block: u32::try_from(block).unwrap_or(u32::MAX),
            out_channels,
            in_channels: 0,
        }
        .normalized()
    }

    /// Plan limits for an offline render: the live defaults, with track and bus counts raised to
    /// the largest the plan tables index (a bounce has no realtime budget to protect).
    fn limits() -> PlanLimits {
        PlanLimits { tracks: u16::MAX, buses: u16::MAX, ..PlanLimits::default() }
    }

    /// [`RangeRender::new`], or why the session could not be compiled into a plan.
    pub fn try_new(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> Result<Self, CompileError> {
        Self::build(s, bus, range, block, None)
    }

    /// A render of Main and every output path of `io` that `s` routes to, through the one plan
    /// renderer, with a headless target sized to `io`'s opened outputs. [`RangeRender::next_block`]
    /// returns Main's channels, then each sink's in [`RangeRender::sinks`] order. Every sink is
    /// delayed to the one device latency Main has (ADR 0015 section 6), and the latency is skipped
    /// from all of them together, so the files line up with each other and with a plain main bounce.
    pub fn try_new_paths(s: &Session, range: Range, block: usize, io: &IoMap) -> Result<Self, CompileError> {
        Self::build(s, None, range, block, Some(io))
    }

    fn build(s: &Session, bus: Option<BusId>, range: Range, block: usize, io: Option<&IoMap>) -> Result<Self, CompileError> {
        let target = Self::target_for(s, block, io.map_or(0, |m| m.outputs));
        let (sr, max_block) = (target.sample_rate as f32, target.block());
        let mut make = |spec: &InstanceSpec, _: SlotGen| crate::create_instance_for(spec, sr, max_block, || {});
        Self::build_with(s, bus, range, block, io, &mut make)
    }

    /// [`RangeRender::build`] with the plug-in factory given (tests stand in for hosted plug-ins).
    pub(crate) fn build_with(
        s: &Session,
        bus: Option<BusId>,
        range: Range,
        block: usize,
        io: Option<&IoMap>,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
    ) -> Result<Self, CompileError> {
        let offline_io = offline_io(io);
        let io = offline_io.as_ref();
        let target = Self::target_for(s, block, io.map_or(0, |m| m.outputs));
        let mut eng = MixEngine::realtime(target);
        let mut compiler = PlanCompiler::new(target, Self::limits()).skipping_inactive_instances();
        let sinks = io.map(|m| plan_sinks(s, m, target.out_channels).sinks).unwrap_or_default();
        if let Some(m) = io {
            compiler.set_io(Arc::new(m.clone()));
        }
        let next = compiler.active().checked_next().ok_or(CompileError::GenerationExhausted)?;
        // A bounce renders as if no control were held (ADR 0058, decision 15): the copy carries the
        // runtime `Mixer::touched` lists, which a fresh renderer would never release.
        let mut copy = s.clone();
        copy.tracks.iter_mut().for_each(|t| t.mixer.touched.clear());
        let mut env = compiler.compile(Arc::new(copy), compiler.active(), next, make)?;
        let adoption = eng.adopt_plan(&mut env);
        compiler.reclaim(env);
        if adoption != Adoption::Adopted {
            log::error!("offline render: the engine refused its first plan: {adoption:?}");
        }
        let nch = source_channels(s, bus);
        let width = nch + sinks.iter().map(|k| k.dest.len()).sum::<usize>();
        let tmp = vec![vec![0.0f32; eng.max_block()]; width];
        let silence = tmp.clone();
        let len = if nch == 0 || adoption != Adoption::Adopted { 0 } else { usize::try_from(range.len().max(0)).unwrap_or(0) };
        let run_in_left = if len > 0 { run_in_frames(&eng) } else { 0 };
        Ok(RangeRender {
            eng,
            bus,
            tmp,
            start: range.start,
            done: 0,
            written: 0,
            total: len,
            latency: 0,
            current_latency: 0,
            pending: 0,
            gap: 0,
            silence,
            sinks,
            run_in_left,
            slices: 0,
        })
    }

    /// The output paths after Main's channels in each block, in order (see [`RangeRender::try_new_paths`]).
    pub fn sinks(&self) -> &[SinkSpec] {
        &self.sinks
    }

    /// The hosted MIDI effect stages that have been silent in a state the user did not ask for
    /// (not installed or not created, on a rack, no readable note output, could not restart,
    /// failed) for any part of this render so far, the run-in included (ADR 0064, 7.5). A bypassed
    /// stage is never reported. Read after the last block for the whole render.
    #[must_use]
    pub fn silent_midi_effects(&self) -> Vec<SilentStage> {
        self.eng.silent_midi_effects()
    }

    /// Test seam (feature `testing`): [`RangeRender::try_new`] with the plug-in factory given, so
    /// an integration test can put a recording instrument beside the real hosted plug-ins.
    #[cfg(feature = "testing")]
    pub fn with_factory(
        s: &Session,
        range: Range,
        block: usize,
        make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>,
    ) -> Result<Self, CompileError> {
        Self::build_with(s, None, range, block, None, make)
    }

    fn render(&mut self, pos: Samples, n: usize) {
        match self.bus {
            Some(id) => {
                self.eng.render_active(pos, n, &mut []);
                self.eng.copy_bus_active(id, n, &mut self.tmp);
            }
            None => self.eng.render_active(pos, n, &mut self.tmp),
        }
    }

    /// Renders one more block of the mix and returns it as `(channels, n)`: the next `n` samples
    /// of the range lead each channel (none while the mix's latency is still being skipped).
    /// Latency changes use the same per-block readout as live PDC. Growth discards the overlap
    /// with already delivered audio; shrinkage inserts silence before the newly rendered audio,
    /// even when either adjustment spans multiple blocks. The requested length never changes.
    /// `None` once the range is done. The per-block work allocates nothing.
    pub fn next_block(&mut self) -> Option<(&[Vec<f32>], usize)> {
        while self.run_in_block() {}
        if self.written >= self.total {
            return None;
        }
        if self.pending == 0 && self.gap == 0 {
            // Preserve the original block partition for constant latency, including its tail.
            let n = self.total.saturating_add(self.current_latency).saturating_sub(self.done).min(self.eng.max_block());
            self.render(self.start.saturating_add(self.done as i64), n);
            self.slices += 1;
            self.current_latency = match self.bus {
                Some(b) => self.eng.bus_latency_active(b),
                None => self.eng.latency,
            };
            if self.done == 0 {
                self.latency = self.current_latency;
            }
            // Raw frame r belongs at r - L. Keep the first sample already emitted for an
            // overlapping position; missing positions have no sample and are explicitly silent.
            let skip = self.written.saturating_add(self.current_latency).saturating_sub(self.done).min(n);
            self.gap = self.done.saturating_sub(self.current_latency).saturating_sub(self.written);
            self.pending = n - skip;
            self.done = self.done.saturating_add(n);
            if skip > 0 && skip < n {
                for c in &mut self.tmp {
                    c.copy_within(skip..n, 0);
                }
            }
        }
        if self.gap > 0 {
            let n = self.gap.min(self.total - self.written).min(self.eng.max_block());
            self.gap -= n;
            self.written += n;
            return Some((&self.silence, n));
        }
        let n = std::mem::take(&mut self.pending).min(self.total - self.written);
        self.written += n;
        Some((&self.tmp, n))
    }
}

/// How long an offline chain runs with the transport stopped before its first printed frame
/// (#332, ADR 0038's amendment), in seconds of audio. Tests that compare a print with live play
/// run the live engine stopped for as long first: that is live play from a stop.
pub const RUN_IN_SECONDS: u32 = 4;

/// The I/O table an offline render compiles with: machine cue opt-outs never change rendered
/// deliverables or their common alignment.
fn offline_io(io: Option<&IoMap>) -> Option<IoMap> {
    io.cloned().map(|mut m| {
        m.paths.iter_mut().for_each(|p| p.live = false);
        m
    })
}

/// The sinks a render of Main and the output paths of `io` fills after Main's channels, in order
/// ([`RangeRender::sinks`] of [`RangeRender::try_new_paths`] with the same arguments).
pub(crate) fn offline_sinks(s: &Session, block: usize, io: &IoMap) -> Vec<SinkSpec> {
    let Some(io) = offline_io(Some(io)) else { return Vec::new() };
    let target = RangeRender::target_for(s, block, io.outputs);
    plan_sinks(s, &io, target.out_channels).sinks
}

/// How many frames a freshly adopted offline chain runs in for ([`RUN_IN_SECONDS`] at its rate).
fn run_in_frames(eng: &MixEngine) -> usize {
    eng.active().target.sample_rate as usize * RUN_IN_SECONDS as usize
}

impl RangeRender {
    /// Runs one block of the run-in, if any is left; true while more is left.
    ///
    /// The run-in runs a freshly adopted offline chain as the live player runs one between its
    /// creation and play: transport stopped at the range start (no clips, the lanes' values there
    /// delivered), every insert processing (none suspends, as with an editor open). A live chain
    /// has been running long before play is pressed, so whatever a plug-in does on its first
    /// blocks (an activation fade, smoothing toward the values the host delivers after its stored
    /// state, automation applied over a stored value) has settled by then; an offline chain is
    /// built for the render, and without this those first blocks are the first frames of the
    /// print. The output is discarded and the chain's delay lines hold only silence, so the print
    /// starts as live play from a stop at the range start does (its first block is a locate).
    /// [`RangeRender::next_block`] runs what is left of it first, so a caller that does not step
    /// it renders the same; a caller that services its instances between blocks (ADR 0018 E.3)
    /// steps it, one block per call. Nothing here allocates.
    pub fn run_in_block(&mut self) -> bool {
        if self.run_in_left == 0 {
            return false;
        }
        let n = self.eng.max_block().max(1).min(self.run_in_left);
        self.eng.monitor_only = true;
        self.eng.no_suspend = true;
        match self.bus {
            Some(_) => self.eng.render_active(self.start, n, &mut []),
            None => self.eng.render_active(self.start, n, &mut self.tmp),
        }
        self.run_in_left -= n;
        self.slices += 1;
        if self.run_in_left == 0 {
            self.eng.monitor_only = false;
            self.eng.no_suspend = false;
        }
        self.run_in_left > 0
    }
}

/// Render one track through its inserts (pre-fader) — Commit / Freeze.
pub fn render_track_pre_fader(s: &Session, track: TrackId, range: Range) -> Vec<Vec<f32>> {
    render_track_pre_fader_timed(s, track, range).0
}

/// [`render_track_pre_fader`], and the initial latency in samples of the track's instrument and
/// inserts. The render follows later latency changes; freeze retains this initial value as its
/// constant playback delay (the rendered audio is already placed on the timeline).
pub fn render_track_pre_fader_timed(s: &Session, track: TrackId, range: Range) -> (Vec<Vec<f32>>, usize) {
    let solo = track_solo_session(s, track);
    let (mut out, latency) = render_in_memory_timed(&solo, None, range, TRACK_PRINT_BLOCK);
    // Mono tracks: the left channel is the print (panned hard left above).
    if track_print_is_mono(s, track) {
        out.truncate(1);
    }
    (out, latency)
}

/// The block size a track print renders with.
pub(crate) const TRACK_PRINT_BLOCK: usize = 1024;

/// A mono track's print is the left channel of its render (panned hard left).
pub(crate) fn track_print_is_mono(s: &Session, track: TrackId) -> bool {
    s.track(track).is_some_and(|t| t.channels() == 1)
}

/// The session a print of `track` through its inserts (pre-fader) renders: the track alone at
/// unity into a main mix of its own format, with the tracks and busses that feed it a sidechain key
/// still running at the levels they have live, their VCAs' included, and as silent as live under the
/// Mutes of the folders around them.
pub(crate) fn track_solo_session(s: &Session, track: TrackId) -> Session {
    let mut solo = s.clone();
    // The Mutes that reach the track through the groups around it apply live to the printed audio, as
    // its own does, so printed they would hold silence (Mute follows membership, ADR 0058 decision 6).
    // What else such a group's VCA is on (a track or another group that feeds the print a key) keeps it.
    if let Some(t) = s.track(track) {
        solo.release_group_mutes(&s.enclosing_folders(t));
    }
    // Multichannel tracks render into a main mix of their own format (straight through).
    let fmt = s.track(track).map_or(ChannelFormat::Stereo, |t| if t.channels() > 2 { t.format } else { ChannelFormat::Stereo });
    solo.outputs = vec![transit_model::OutputPath { name: "Out".into(), first_channel: 0, format: fmt }];
    // The tracks and busses that feed the track a sidechain key keep running, so a keyed insert
    // detects as it does live; their audio goes nowhere else (outputs and other sends are cut).
    let (feeding_tracks, feeding_busses) = key_feeders(s, track);
    // The folders around a feeder pass their Mutes on to it (button and lane, their own and their
    // VCAs'), so they stay active, carrying nothing: only an inactive folder has no say over its members.
    let feeders = s.tracks.iter().zip(&feeding_tracks).filter(|(_, feeds)| **feeds).map(|(t, _)| t);
    let around: std::collections::BTreeSet<TrackId> = feeders.flat_map(|t| s.enclosing_folders(t)).collect();
    let feeds_bus = |r: &Route| matches!(r, Route::Bus(b) if s.busses.iter().position(|x| x.id == *b).is_some_and(|i| feeding_busses.get(i).copied().unwrap_or(false)));
    for (i, t) in solo.tracks.iter_mut().enumerate() {
        if t.id == track {
            t.mixer.volume_db = 0.0;
            t.mixer.mute = false;
            t.mixer.solo = false;
            // Its own VCA's level and Mute apply live to the printed audio, as its fader's do:
            // printed too, they would apply twice.
            t.mixer.vca = None;
            t.mixer.output = Route::Main;
            // Hard left for a mono track: the pan law gives exactly unity there, so the left
            // channel is the strip's output unchanged (#332).
            t.mixer.pan = match t.channels() {
                1 => vec![-1.0],
                _ => vec![-1.0, 1.0],
            };
            t.automation.retain(|l| matches!(l.param, AutoParam::Plugin { .. }));
            t.mixer.sends.iter_mut().for_each(|x| *x = None);
            t.mixer.surround = None;
        } else if feeding_tracks.get(i).copied().unwrap_or(false) {
            t.mixer.solo = false;
            if !feeds_bus(&t.mixer.output) {
                t.mixer.output = Route::None;
            }
            for send in &mut t.mixer.sends {
                if send.as_ref().is_some_and(|x| !feeds_bus(&x.target)) {
                    *send = None;
                }
            }
        } else if t.kind == TrackKind::Vca {
            // An active VCA controls the feeders on it, so the key is heard at its live level (an
            // inactive one controls nothing). It carries no audio, and nothing is soloed here.
            t.mixer.solo = false;
        } else if around.contains(&t.id) {
            t.mixer.solo = false;
            t.mixer.output = Route::None;
            t.mixer.sends.iter_mut().for_each(|x| *x = None);
            t.mixer.inserts.iter_mut().for_each(|x| *x = None);
        } else {
            t.inactive = true;
        }
    }
    solo
}

/// The tracks (by table index) and busses (by index in [`Session::busses`]) that must run for
/// `track` to hear its sidechain keys as it does live: the sources of its keyed inserts and,
/// transitively, whatever feeds those (a bus's writers, a keyed source's own keys). `track`
/// itself is not marked.
fn key_feeders(s: &Session, track: TrackId) -> (Vec<bool>, Vec<bool>) {
    use transit_model::{EdgeKind, RouteNode};
    let graph = s.route_graph();
    let mut tracks = vec![false; s.tracks.len()];
    let mut busses = vec![false; s.busses.len()];
    let Some(start) = s.tracks.iter().position(|t| t.id == track) else { return (tracks, busses) };
    let mut work = vec![RouteNode::Track(start)];
    while let Some(n) = work.pop() {
        for e in graph.edges().iter().filter(|e| e.to == n) {
            // The frozen track's own chain is rendered live; only its keys reach beyond it, and the
            // instrument output it takes (ADR 0068 decision 5.3: its source runs as a feeder, its
            // own strip cut, so the render holds the output's signal).
            if n == RouteNode::Track(start) && !matches!(e.kind, EdgeKind::Key { .. } | EdgeKind::InstrumentOutput) {
                continue;
            }
            let seen = match e.from {
                RouteNode::Track(i) if i != start => tracks.get_mut(i),
                RouteNode::Bus(i) => busses.get_mut(i),
                _ => None,
            };
            if let Some(seen) = seen
                && !std::mem::replace(seen, true)
            {
                work.push(e.from);
            }
        }
    }
    (tracks, busses)
}

#[path = "offline_prepare.rs"]
mod prepare;
pub use prepare::{RenderBuilder, TakenOut, prepare_track_pre_fader};

#[cfg(test)]
#[path = "offline_prime_tests.rs"]
mod prime_tests;

#[cfg(test)]
#[path = "offline_delivery_tests.rs"]
mod delivery_tests;

#[cfg(test)]
#[path = "offline_block_tests.rs"]
mod block_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use transit_audio_io::AudioBuffer;
    use transit_model::{Insert, SourceId};

    /// What a keyed track needs running: its key sources and, through them, what feeds those.
    #[test]
    fn key_feeders_follow_keys_through_busses_and_keyed_sources() {
        use transit_model::{ChannelFormat, KeyFrom, KeySource, Tap, TrackKind};
        let mut s = Session::default();
        let add = |s: &mut Session, k, n: &str| s.add_track(k, ChannelFormat::Stereo, Some(n));
        let a = add(&mut s, TrackKind::Audio, "A");
        let b = add(&mut s, TrackKind::Audio, "B");
        let c = add(&mut s, TrackKind::Audio, "C");
        let unrelated = add(&mut s, TrackKind::Audio, "U");
        let bus = s.add_bus("Drums", ChannelFormat::Stereo);
        let target = add(&mut s, TrackKind::Aux, "Target");
        let key = |from| Some(KeySource { from, tap: Tap::Post });
        for (t, slot_key) in [(target, key(KeyFrom::Bus(bus))), (c, key(KeyFrom::Track(unrelated)))] {
            let tr = s.track_mut(t).unwrap();
            let mut i = Insert::new("compressor");
            i.key = slot_key;
            tr.mixer.inserts[0] = Some(i);
        }
        s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
        s.track_mut(b).unwrap().mixer.sends[0] = Some(transit_model::SendSlot::new(Route::Bus(bus)));
        let ix: Vec<usize> = [a, b, c, unrelated, target].iter().map(|&id| s.track_index(id).unwrap()).collect();
        let idx = |id| ix[[a, b, c, unrelated, target].iter().position(|&x| x == id).unwrap()];
        let (tracks, busses) = key_feeders(&s, target);
        assert!(tracks[idx(a)] && tracks[idx(b)], "both writers of the key bus run");
        assert!(!tracks[idx(c)] && !tracks[idx(unrelated)] && !tracks[idx(target)]);
        assert_eq!(busses, vec![true]);
        // A key from a track whose own insert is keyed keeps that source too.
        let tr = s.track_mut(target).unwrap();
        tr.mixer.inserts[1] = Some({
            let mut i = Insert::new("compressor");
            i.key = key(KeyFrom::Track(c));
            i
        });
        let (tracks, _) = key_feeders(&s, target);
        assert!(tracks[idx(c)] && tracks[idx(unrelated)]);
        assert!(key_feeders(&s, unrelated).0.iter().all(|x| !x), "no keys: nothing else runs");
    }

    #[test]
    fn offline_renders_line_up_with_the_timeline_in_any_block_size() {
        let mut s = Session::default();
        let mut imp = vec![0.0f32; 48_000];
        imp[1000] = 1.0;
        s.pool.insert(SourceId(900), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
        // A mono strip carrying an instrument (the one-channel buffer is what takes the scratch path).
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let bus = s.add_bus("Stem", ChannelFormat::Stereo);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "i", SourceId(900), 0, 0, 48_000));
        tr.mixer.inserts[0] = Some({
            let mut ins = Insert::new("compressor");
            ins.params.insert("lookahead".into(), 5.0);
            ins
        });
        let mut send = transit_model::SendSlot::new(Route::Bus(bus));
        send.level_db = 0.0;
        tr.mixer.sends[0] = Some(send);
        let latency = {
            let mut p = transit_dsp::create("compressor").unwrap();
            p.set_param("lookahead", 5.0);
            p.prepare(48_000.0, 512, 1);
            p.latency()
        };
        assert!(latency > 16);
        for source in [None, Some(bus)] {
            for block in [16, 100, 512] {
                let mut got = Vec::new();
                let mut skipped = 0;
                let mut render = RangeRender::new(&s, source, Range::new(900, 2900), block);
                while let Some((chunk, n)) = render.next_block() {
                    assert!(n <= block);
                    skipped += usize::from(n == 0);
                    got.extend_from_slice(&chunk[0][..n]);
                }
                assert_eq!(got.len(), 2000, "{source:?} block {block}");
                assert_eq!(skipped, latency / block, "{source:?} block {block}");
                let peak = got.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(i, _)| i);
                assert_eq!(peak, Some(100), "{source:?} block {block}");
            }
        }
    }
}
