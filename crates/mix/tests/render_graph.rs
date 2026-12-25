//! The task graph of a plan with sidechain keys through the render workers (issue #174, ADR 0029
//! amendment section 8), on the live engine path (`render_active` on a thread marked as the audio
//! thread, blocks rendered back to back: the device clock is the test's):
//!
//! - equivalence: serial and graph renders are bit-exact for the keyed sessions of
//!   `sidechain.rs` (track keys pre and post fader, either declaration order, a bus key onto an
//!   aux, a chain of two keys, latency on either side of a key) and for the corpus sessions, as
//!   saved and with a key edge added; through two workers, and through none (every strip
//!   rendered inline by the callback);
//! - the opt-out (`TRANSIT_RENDER_GRAPH=0`, the graph switch off with the workers on): a keyed
//!   plan never reaches the pool and renders bit-exact to the serial path;
//! - sidechain impulse alignment: an early key, a late key and latency on either side give the
//!   duck's onset on the same sample under the graph as serially;
//! - the allocation-armed callback over a keyed plan with worker stalls, upstream-missed skips and
//!   inline renders;
//! - continuity: zero stuck notes and every hole in an instrument's time a counted overrun or
//!   upstream-missed skip, across skips, from the first block (two held workers make the skips
//!   before an instrument's first render happen by construction); and, deterministically (a key source held on the one
//!   worker, released by the test), a skipped dependent's MIDI held and delivered at its next
//!   processed block.
//!
//! The graph's switch and the serial switch are process-wide, so the tests take turns. A far
//! strips' deadline (60 s) makes the equivalence renders wait for every worker: their outcome
//! never depends on scheduling (E49).
// Its own test binary: it switches the process-wide render paths, and the gates document runs it by name.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)]
mod common;

use common::workers::{Player, Rig, Rng, assert_time_covered, become_callback, expect_from_the_start};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use transit_audio_io::AudioBuffer;
use transit_dsp::Plugin;
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, StripFaults,
    create_instance,
};
use transit_model::{Bus, BusId, ChannelFormat, Clip, Insert, KeyFrom, KeySource, Route, Session, SourceAudio, SourceId, Tap, TrackId, TrackKind};
use transit_rt::testing::measure;
use transit_rt::worker_set::figures::StripFigures;
use transit_rt::worker_set::{Outcome, OverrunCause};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const SR: u32 = 48_000;
const BLOCK: usize = 256;
const LEN: usize = 24_000;
const KICKS: [usize; 3] = [3_000, 10_000, 17_000];
const BURST: usize = 600;
const BASS: f32 = 0.05;
/// A strips' deadline no render reaches: `finish` waits for every worker.
const FAR: Duration = Duration::from_secs(60);

// ---- Sessions (as in `sidechain.rs`) ----

fn session() -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s
}

fn audio(s: &mut Session, name: &str, sig: Vec<f32>, output: Route) -> TrackId {
    let src = SourceId(s.next_id + 10_000);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![sig.clone(), sig] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let cid = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "c", src, 0, 0, LEN as i64));
    tr.mixer.pan = vec![-1.0, 1.0];
    tr.mixer.output = output;
    t
}

fn kick_signal() -> Vec<f32> {
    let mut v = vec![0.0; LEN];
    for k in KICKS {
        v[k..k + BURST].fill(0.9);
    }
    v
}

fn bass_signal() -> Vec<f32> {
    (0..LEN).map(|i| BASS * (0.2 + 0.8 * (i as f32 * 0.0131).sin().abs())).collect()
}

fn ducker(key: Option<KeySource>) -> Insert {
    let mut c = Insert::new("compressor");
    for p in transit_dsp::plugin_info("compressor").unwrap().params {
        c.params.insert(p.id.to_string(), p.default);
    }
    for (k, v) in [("threshold", -20.0), ("ratio", 20.0), ("attack", 0.5), ("release", 10.0), ("knee", 0.0)] {
        c.params.insert(k.into(), v);
    }
    c.key = key;
    c
}

fn key_from(t: TrackId, tap: Tap) -> Option<KeySource> {
    Some(KeySource { from: KeyFrom::Track(t), tap })
}

fn bus(s: &mut Session, name: &str) -> BusId {
    let id = BusId(s.alloc());
    s.busses.push(Bus { id, name: name.into(), format: ChannelFormat::Stereo });
    id
}

/// Four quiet tracks, so phase 1 is wide enough for the render workers (to `output`).
fn fillers(s: &mut Session, output: Route) {
    for i in 0..4 {
        let sig: Vec<f32> = (0..LEN).map(|k| 0.01 * ((k + 97 * i) as f32 * 0.003).sin()).collect();
        audio(s, &format!("Filler {i}"), sig, output.clone());
    }
}

fn kick_to_bass(bass_first: bool, tap: Tap) -> Session {
    let mut s = session();
    fillers(&mut s, Route::Main);
    let (bass, kick);
    if bass_first {
        bass = audio(&mut s, "Bass", bass_signal(), Route::Main);
        kick = audio(&mut s, "Kick", kick_signal(), Route::None);
    } else {
        kick = audio(&mut s, "Kick", kick_signal(), Route::None);
        bass = audio(&mut s, "Bass", bass_signal(), Route::Main);
    }
    s.track_mut(bass).unwrap().mixer.inserts[0] = Some(ducker(key_from(kick, tap)));
    s
}

/// Kick keys Bass, and Bass keys Pad: a chain of two edges.
fn chain() -> Session {
    let mut s = kick_to_bass(false, Tap::Post);
    let bass = s.tracks.iter().find(|t| t.name == "Bass").unwrap().id;
    let pad = audio(&mut s, "Pad", bass_signal(), Route::Main);
    s.track_mut(pad).unwrap().mixer.inserts[0] = Some(ducker(key_from(bass, Tap::Pre)));
    s
}

fn bus_key_onto_an_aux() -> Session {
    let mut s = session();
    fillers(&mut s, Route::Main);
    let (kbus, bbus) = (bus(&mut s, "Kick Bus"), bus(&mut s, "Bass Bus"));
    audio(&mut s, "Kick", kick_signal(), Route::Bus(kbus));
    audio(&mut s, "Bass", bass_signal(), Route::Bus(bbus));
    let a = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Bass Aux"));
    let t = s.track_mut(a).unwrap();
    t.mixer.input = Route::Bus(bbus);
    t.mixer.output = Route::Main;
    t.mixer.pan = vec![-1.0, 1.0];
    t.mixer.inserts[0] = Some(ducker(Some(KeySource { from: KeyFrom::Bus(kbus), tap: Tap::Post })));
    s
}

/// A pure delay of `n` samples reporting `n` as its latency (as in `sidechain.rs`).
struct Delay {
    n: usize,
    ring: Vec<Vec<f32>>,
    w: usize,
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _sr: f32, _mb: usize, ch: usize) {
        self.ring = vec![vec![0.0; self.n.max(1)]; ch.max(2)];
        self.w = 0;
    }
    fn reset(&mut self) {
        self.ring.iter_mut().for_each(|r| r.fill(0.0));
    }
    fn set_param(&mut self, _id: &str, _v: f32) -> bool {
        true
    }
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if self.n == 0 {
            return;
        }
        let w0 = self.w;
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(r) = self.ring.get_mut(c) else { continue };
            let mut w = w0;
            for x in ch.iter_mut().take(frames) {
                std::mem::swap(&mut r[w], x);
                w = (w + 1) % self.n;
            }
        }
        self.w = (w0 + frames) % self.n;
    }
    fn latency(&self) -> usize {
        self.n
    }
}

fn delay(n: usize) -> Option<Insert> {
    let mut i = Insert::new("gain");
    i.preset = format!("delay:{n}");
    Some(i)
}

/// A kick outside the mix (`kick` samples of latency) keying a compressor on a steady bass:
/// `before` samples of latency ahead of the compressor, `after` behind it; with fillers outside
/// the mix (so the bass alone is heard).
fn latent_kick_to_bass(kick: usize, before: usize, after: usize) -> Session {
    let mut s = session();
    fillers(&mut s, Route::None);
    let k = audio(&mut s, "Kick", kick_signal(), Route::None);
    let b = audio(&mut s, "Bass", vec![BASS; LEN], Route::Main);
    if kick > 0 {
        s.track_mut(k).unwrap().mixer.inserts[0] = delay(kick);
    }
    let bt = s.track_mut(b).unwrap();
    if before > 0 {
        bt.mixer.inserts[0] = delay(before);
    }
    bt.mixer.inserts[1] = Some(ducker(key_from(k, Tap::Post)));
    if after > 0 {
        bt.mixer.inserts[2] = delay(after);
    }
    s
}

fn make(s: &Session, spec: &InstanceSpec) -> Option<NewInstance> {
    let n = s.track(spec.track).and_then(|t| t.mixer.inserts.get(spec.slot)?.as_ref()).and_then(|i| i.preset.strip_prefix("delay:")?.parse().ok());
    match n {
        Some(n) => {
            let mut d = Delay { n, ring: Vec::new(), w: 0 };
            d.prepare(SR as f32, BLOCK, spec.ch);
            Some(NewInstance { plugin: Box::new(d), refused_state: false })
        }
        None => create_instance(&spec.id, spec.state.as_deref(), SR as f32, BLOCK, spec.ch)
            .map(|n| NewInstance { plugin: n.plugin, refused_state: false }),
    }
}

// ---- The render ----

#[derive(Clone, Copy, Debug)]
enum Path {
    /// The serial path (render workers off).
    Serial,
    /// The task graph through this many workers (0: the callback renders every strip inline).
    Graph(usize),
    /// The opt-out (`TRANSIT_RENDER_GRAPH=0`): this many render workers started and on, the task
    /// graph off, so a keyed plan renders serially on the audio thread.
    OptedOut(usize),
}

struct Rendered {
    /// Every output channel of every block, in order.
    all: Vec<f32>,
    /// Main's left channel.
    left: Vec<f32>,
    latency: usize,
    faults: Option<StripFaults>,
}

fn target(out: u16) -> RenderTarget {
    RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: BLOCK as u32, out_channels: out, in_channels: 0 }
}

/// `blocks` blocks of `s` through the live engine path (`render_active` on a thread marked as the
/// audio thread) along `path`.
fn render(s: &Session, path: Path, blocks: usize) -> Rendered {
    let main = transit_mix::main_channels(s).max(2);
    let t = target(0);
    let mut mix = MixEngine::realtime(t);
    let mut compiler = PlanCompiler::new(t, PlanLimits::default());
    let shared = s.clone();
    let mut maker = |spec: &InstanceSpec, _: transit_mix::SlotGen| make(&shared, spec);
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
    if let Path::Graph(w) | Path::OptedOut(w) = path {
        assert_eq!(mix.start_render_workers_with(64, w), w);
        if w == 0 {
            // A cost history for every strip, so the callback renders each inline (#168).
            mix.seed_strip_costs(Duration::from_nanos(1));
        }
        mix.set_strip_deadline(Some(FAR));
    }
    MixEngine::force_serial(matches!(path, Path::Serial));
    MixEngine::force_graph(matches!(path, Path::Graph(_)));
    let (mix, all, left) = std::thread::spawn(move || {
        transit_mix::mark_audio_thread();
        let mut out = vec![vec![0.0f32; BLOCK]; main];
        let (mut all, mut left) = (Vec::with_capacity(blocks * BLOCK * main), Vec::with_capacity(blocks * BLOCK));
        for b in 0..blocks {
            mix.render_active((b * BLOCK) as i64, BLOCK, &mut out);
            for c in &out {
                all.extend_from_slice(c);
            }
            left.extend_from_slice(&out[0]);
        }
        transit_mix::unmark_audio_thread();
        (mix, all, left)
    })
    .join()
    .unwrap();
    MixEngine::force_graph(false);
    MixEngine::force_serial(true);
    let faults = mix.strip_faults().map(|r| r.snapshot());
    let latency = mix.latency;
    drop(mix.into_retired());
    Rendered { all, left, latency, faults }
}

fn bit_exact(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// Serial against the graph (two workers, and none), bit for bit; the graph path ran with no
/// overrun, skip or protocol fault. `pooled`: phase 1 is wide enough for the pool.
#[track_caller]
fn assert_equivalent(name: &str, s: &Session, blocks: usize, pooled: bool) {
    let serial = render(s, Path::Serial, blocks);
    assert!(serial.faults.is_none());
    for workers in [2, 0] {
        let graph = render(s, Path::Graph(workers), blocks);
        let f = graph.faults.unwrap();
        if pooled {
            assert_eq!(f.blocks, blocks as u64, "{name}: every block through the pool ({workers} workers)");
        }
        assert_eq!((f.overruns(), f.upstream_missed, f.conflicts, f.faulted), (0, 0, 0, 0), "{name}, {workers} workers: {f:?}");
        assert_eq!(graph.latency, serial.latency, "{name}: the device latency");
        assert!(bit_exact(&graph.all, &serial.all), "{name}: the graph ({workers} workers) and serial renders are bit-exact");
    }
}

/// The opt-out against serial, bit for bit: with the render workers on and the task graph off
/// (`TRANSIT_RENDER_GRAPH=0`), a keyed plan never reaches the pool (no block, no strip render on
/// the workers or inline) and renders exactly as the serial path.
#[track_caller]
fn assert_opt_out_is_serial(name: &str, s: &Session, blocks: usize) {
    let serial = render(s, Path::Serial, blocks);
    let opted_out = render(s, Path::OptedOut(2), blocks);
    let f = opted_out.faults.unwrap();
    assert_eq!(f.workers, 2, "{name}: the workers are on");
    assert_eq!((f.blocks, f.inline_renders, f.callback_renders, f.upstream_missed), (0, 0, 0, 0), "{name}: {f:?}");
    assert_eq!(opted_out.latency, serial.latency, "{name}: the device latency");
    assert!(bit_exact(&opted_out.all, &serial.all), "{name}: the opt-out and serial renders are bit-exact");
}

fn the_key_holds(s: &Session) -> bool {
    s.tracks.iter().any(|t| t.mixer.inserts.iter().flatten().any(|i| i.key.is_some()))
}

/// Gate (equivalence): the keyed sessions of `sidechain.rs`.
#[test]
fn serial_and_graph_renders_of_the_keyed_sessions_are_bit_exact() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let blocks = LEN / BLOCK;
    for (name, s) in [
        ("kick to bass, post", kick_to_bass(false, Tap::Post)),
        ("kick to bass, pre, bass first", kick_to_bass(true, Tap::Pre)),
        ("a chain of two keys", chain()),
        ("a bus key onto an aux", bus_key_onto_an_aux()),
        ("a late key", latent_kick_to_bass(128, 0, 0)),
        ("an early key", latent_kick_to_bass(0, 128, 0)),
        ("latency behind the keyed insert", latent_kick_to_bass(0, 0, 128)),
        ("both latent, the key early", latent_kick_to_bass(64, 128, 0)),
        ("both latent, the key late", latent_kick_to_bass(192, 128, 32)),
    ] {
        assert!(the_key_holds(&s), "{name}");
        assert_equivalent(name, &s, blocks, true);
    }
}

/// #174: the task graph is the default for keyed plans; `TRANSIT_RENDER_GRAPH=0` (the graph
/// switch off) keeps today's keyed fallback, serial on the audio thread with the workers idle,
/// for every keyed session of `sidechain.rs`.
#[test]
fn the_opt_out_renders_the_keyed_sessions_serially_with_the_workers_on() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let blocks = LEN / BLOCK;
    for (name, s) in [
        ("kick to bass, post", kick_to_bass(false, Tap::Post)),
        ("kick to bass, pre, bass first", kick_to_bass(true, Tap::Pre)),
        ("a chain of two keys", chain()),
        ("a bus key onto an aux", bus_key_onto_an_aux()),
        ("a late key", latent_kick_to_bass(128, 0, 0)),
        ("both latent, the key late", latent_kick_to_bass(192, 128, 32)),
    ] {
        assert!(the_key_holds(&s), "{name}");
        assert_opt_out_is_serial(name, &s, blocks);
    }
}

/// The corpus sessions with a key edge added: a compressor on the last audio or instrument track,
/// keyed from the first.
fn with_a_key(mut s: Session) -> Session {
    let live: Vec<TrackId> =
        s.tracks.iter().filter(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Instrument) && !t.inactive).map(|t| t.id).collect();
    if let (Some(&from), Some(&to)) = (live.first(), live.last())
        && from != to
        && let Some(slot) = s.track_mut(to).unwrap().mixer.inserts.iter_mut().find(|x| x.is_none())
    {
        *slot = Some(ducker(key_from(from, Tap::Post)));
    }
    s
}

/// Gate (equivalence): the corpus sessions, as saved (no key: the plain pool path) and with a key
/// edge added (the graph path).
#[test]
fn serial_and_graph_renders_of_the_corpus_sessions_are_bit_exact() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../model/tests/corpus");
    let mut files: Vec<_> =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "transit")).collect();
    files.sort();
    assert!(files.len() >= 4, "{files:?}");
    let mut keyed = 0;
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let s = Session::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let wide = s.tracks.iter().filter(|t| matches!(t.kind, TrackKind::Audio | TrackKind::Instrument) && !t.inactive).count() >= 4;
        assert_equivalent(&name, &s, 200, wide);
        let k = with_a_key(s);
        if the_key_holds(&k) {
            keyed += 1;
            assert_equivalent(&format!("{name} with a key"), &k, 200, wide);
        }
    }
    assert!(keyed >= 4, "a key edge in every released session");
}

/// The duck's onset: the first sample after the latency (plus a margin) where the bass fell
/// below half.
fn onset(out: &[f32], latency: usize) -> usize {
    let from = latency + 1_000;
    out[from..].iter().position(|v| v.abs() < BASS * 0.5).expect("the bass ducks") + from - latency
}

/// Gate (sidechain impulse alignment): a late key, an early key, and latency on either side of
/// the keyed insert give the duck on the kick's own sample under the graph, as serially.
#[test]
fn the_key_meets_its_signal_on_the_same_sample_under_the_graph() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let blocks = LEN / BLOCK;
    let reference = render(&latent_kick_to_bass(0, 0, 0), Path::Graph(2), blocks);
    let want = onset(&reference.left, reference.latency);
    assert!((KICKS[0]..KICKS[0] + 200).contains(&want), "the reference ducks right at the kick: {want}");
    for (kick, before, after, device) in [(128, 0, 0, 128), (0, 128, 0, 128), (0, 0, 128, 128), (64, 128, 0, 128), (192, 128, 32, 224)] {
        let s = latent_kick_to_bass(kick, before, after);
        let serial = render(&s, Path::Serial, blocks);
        let graph = render(&s, Path::Graph(2), blocks);
        assert_eq!((graph.latency, serial.latency), (device, device), "{kick}/{before}/{after}: the device latency");
        assert_eq!(onset(&graph.left, graph.latency), want, "{kick}/{before}/{after}: the duck starts on the kick's own sample");
        assert_eq!(onset(&serial.left, serial.latency), want);
        assert!(bit_exact(&graph.left, &serial.left), "{kick}/{before}/{after}");
    }
}

// ---- Through the continuity instruments ----

const FRAMES: usize = 128;
const INSTRUMENTS: usize = 6;

/// Six continuity instruments; 1 and 2 keyed from 0, 4 keyed from 3 (compressors on their first
/// insert); 5 unrelated.
fn keyed_rig(workers: Option<usize>, deadline: Duration) -> Option<Rig> {
    let (mut s, ids) = common::workers::session(INSTRUMENTS, 0);
    for (to, from) in [(1, 0), (2, 0), (4, 3)] {
        s.track_mut(ids[to]).unwrap().mixer.inserts[0] = Some(ducker(key_from(ids[from], Tap::Post)));
    }
    let mut rig = Rig::with_session(s, ids, FRAMES, |_| None);
    let started = match workers {
        Some(w) => rig.mix.start_render_workers_with(64, w),
        None => rig.mix.start_render_workers(64),
    };
    if started == 0 && workers != Some(0) {
        return None;
    }
    // The process's `TRANSIT_RENDER_GRAPH` is read at its first worker start; this rig is for the
    // graph path, so a developer's `=0` must not put it on the serial path (#174 review).
    MixEngine::force_graph(true);
    rig.mix.set_strip_deadline(Some(deadline));
    Some(rig)
}

fn settle(rig: &mut Rig) {
    let start = Instant::now();
    while !rig.mix.render_workers_settled() {
        assert!(start.elapsed() < Duration::from_secs(10), "a worker never returned");
        // timing: sleep-ok paces the blocks while a stalled worker finishes; measures nothing
        std::thread::sleep(Duration::from_millis(1));
        rig.block();
    }
    for _ in 0..8 {
        rig.block();
    }
}

fn graph_on() {
    MixEngine::force_serial(false);
    MixEngine::force_graph(true);
}

fn graph_off() {
    MixEngine::force_graph(false);
    MixEngine::force_serial(true);
}

/// Gate 4 through the graph: live notes and pedals on six instruments, worker stalls on the key
/// sources and elsewhere. No note or pedal is left stuck; every hole in an instrument's time is a
/// counted busy or unstarted overrun or an upstream-missed skip; the take journal counts only the
/// strips' own overruns. Which strips the free stalls make miss is the host's: a stall is taken only
/// by a worker render, and a loaded host's callback renders the sources inline. So the skip paths
/// are also forced (`FORCED_MISSES`): a key source held on a worker under the deterministic
/// deadline is late and its dependents skip, whatever the host's speed (#436, E72).
// timing: explicit-deadline injected 2-8 ms stalls against an explicit 1.5 ms deadline make the free overruns and skips;
// the assertions are accounting identities over 1500 blocks, the forced misses are held workers under the
// deterministic deadline, and the closing blocks run at a far deadline
#[test]
fn continuity_across_upstream_missed_skips() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    graph_on();
    let Some(rig) = keyed_rig(None, Duration::from_micros(1500)) else {
        graph_off();
        return;
    };
    // A strip taken back unstarted, or skipped for a missed key, before its instrument's first
    // render is a hole like any later one (E49 recurrence 2026-10-31, macOS: a slow first wake).
    expect_from_the_start(&rig);
    let rig = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, 174);
        let mut rng = Rng::new(174 ^ 0x5eed);
        let period = Duration::from_nanos(FRAMES as u64 * 1_000_000_000 / u64::from(common::workers::SR));
        let first = Instant::now();
        for b in 0..1500u64 {
            if let Some(wait) = (first + period * u32::try_from(b).unwrap()).checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            player.play(&mut rig, b);
            if rng.below(25) == 0 {
                // The key sources twice as often as the rest.
                let k = [0, 3, 0, 3, 1, 2, 4, 5][usize::try_from(rng.below(8)).unwrap()];
                rig.shared[k].stall_ns.store(2_000_000 + rng.below(6_000_000), Ordering::Relaxed);
            }
            match FORCED_MISSES.iter().find(|m| m.0 == b) {
                Some(&(_, source, dependents)) => forced_miss(&mut rig, b, source, dependents),
                None => rig.block(),
            }
        }
        for s in &rig.shared {
            s.stall_ns.store(0, Ordering::Relaxed);
        }
        player.release_all(&mut rig);
        // The closing blocks wait for every strip (a far deadline): the releases are delivered and
        // no hole is left open in the last block, whatever the host's speed (E49, #226).
        rig.mix.set_strip_deadline(Some(FAR));
        settle(&mut rig);
        transit_mix::unmark_audio_thread();
        rig
    })
    .join()
    .unwrap();
    graph_off();
    let f = rig.mix.strip_faults().unwrap().snapshot();
    println!("{f:?}");
    let reports: Vec<_> = rig.shared.iter().map(|s| s.report()).collect();
    assert_time_covered(&rig);
    for (k, (r, s)) in reports.iter().zip(&rig.shared).enumerate() {
        assert_eq!((r.stuck_notes, r.stuck_pedals), (0, 0), "instrument {k}: {r:?}");
        let x = r.faults;
        assert_eq!((x.orphan_offs, x.overlaps, x.unsorted, x.out_of_block, x.restrikes, x.zero_length), (0, 0, 0, 0, 0, 0), "instrument {k}: {r:?}");
        assert_eq!(s.reentries.load(Ordering::Relaxed), 0, "instrument {k}");
    }
    assert_eq!(f.conflicts, 0, "{f:?}");
    // The skip paths ran: by construction on the forced blocks (each checked where it is rendered),
    // whatever the free stalls did.
    assert!(f.overruns_late > 0 && f.upstream_missed > 0, "the forced misses overran and skipped dependents: {f:?}");
    let hole_samples: u64 = reports.iter().map(|r| r.hole_samples).sum();
    assert_eq!(
        hole_samples,
        (f.overruns_busy + f.overruns_unstarted + f.upstream_missed) * FRAMES as u64,
        "every hole is a counted busy or unstarted overrun or an upstream-missed skip: {f:?}"
    );
    assert_eq!(rig.marked, f.overrun_blocks, "the take journal marks the blocks with an overrun of a strip's own");
    // This rig has no keyed aux: every skip is a phase-1 strip's, so each has a per-strip row
    // (an aux's tail skip counts in `upstream_missed` but has none).
    let listed: u64 = f.top_strips.iter().flatten().map(|s| s.upstream_missed).sum();
    assert_eq!(listed, f.upstream_missed, "every skip is listed with its strip: {:?}", f.top_strips);
    assert!(
        f.top_strips.iter().flatten().filter(|s| s.upstream_missed > 0).all(|s| [0, 3].contains(&s.upstream_origin)),
        "named with their origin, a key source: {:?}",
        f.top_strips
    );
    let retired = rig.mix.into_retired();
    assert_eq!(retired.instances().len(), INSTRUMENTS + 3, "every strip came home (the instruments and the three compressors)");
}

/// The blocks of `continuity_across_upstream_missed_skips` where a key source misses by
/// construction: (block, the source's instrument, the instruments keyed from it).
const FORCED_MISSES: [(u64, usize, &[usize]); 4] = [(300, 0, &[1, 2]), (600, 3, &[4]), (900, 0, &[1, 2]), (1200, 3, &[4])];

/// Waits until no worker holds a strip (between blocks; a hang guard only).
fn wait_all_home(rig: &Rig) {
    let phase1 = rig.mix.strip_phases().0;
    let t0 = Instant::now();
    while (0..phase1).any(|i| rig.mix.strip_claimed(i)) {
        assert!(t0.elapsed() < common::stall::HANG, "a worker never returned");
        std::thread::yield_now();
    }
}

/// Renders block `b` with instrument `source`'s strip held on a worker under the deterministic
/// deadline (no clock ends the block; it ends once the held strip is the only one left and a worker
/// has claimed it): the source is late and each of `dependents` skips for its missed key. A calm
/// window comes first ([`begin_calm`], `CALM_BLOCKS`), so every other strip can be rendered by
/// the callback when the only worker is the held one. Then the hold ends, the strip comes home
/// and the clock deadline is back.
fn forced_miss(rig: &mut Rig, b: u64, source: usize, dependents: &[usize]) {
    let calm = begin_calm(rig);
    for _ in 0..CALM_BLOCKS {
        rig.block();
    }
    assert_admissible(rig, b, source, &calm);
    let held = arm_forced_miss(rig, source);
    rig.block();
    end_forced_miss(rig, b, source, dependents);
    drop(held);
}

/// Starts a calm window (between blocks): every strip home, then the deterministic deadline with
/// nothing held, so each following block waits for every strip and none overruns. Every strip's
/// figures as the window starts (for [`assert_admissible`]).
fn begin_calm(rig: &mut Rig) -> Vec<StripFigures> {
    wait_all_home(rig);
    rig.mix.hold_until_alone(&[]);
    rig.mix.strip_counts()
}

/// Before a forced miss of `source` in block `b`, `CALM_BLOCKS` blocks after [`begin_calm`]
/// returned `calm`: every other strip can be rendered inline by the callback in a block that
/// waits for it, as it must be when the one worker is the held one. Admission needs a cost history
/// (a known worst render time; the deterministic deadline leaves any worst case room) and no busy
/// or late overrun in the last `OVERRUN_BAR_BLOCKS` (8) blocks. The window started with every
/// strip home and waits for every strip, so none can be busy or late in it; checked here, so a
/// breach is a failed assertion with the figures, never a block that does not end (a slow CI host: a strip
/// away when the window began was busy in it, barred, and the one-worker block waited for it
/// forever).
fn assert_admissible(rig: &Rig, b: u64, source: usize, calm: &[StripFigures]) {
    let s = instrument_strip(rig, source);
    let now = rig.mix.strip_counts();
    for (i, (was, is)) in calm.iter().zip(&now).enumerate().filter(|&(i, _)| i != s) {
        assert!(
            is.worst_ns > 0 && (is.overruns_busy, is.overruns_late) == (was.overruns_busy, was.overruns_late),
            "block {b}: strip {i} is not admitted inline (no history, or busy or late in the calm window): {was:?} -> {is:?}"
        );
    }
}

/// Clears an instrument's hold when dropped: a failed assertion while a worker is held releases it
/// (the unwinding test thread is the only one that can).
struct Held(Arc<common::workers::Shared>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.hold.store(false, Ordering::Release);
    }
}

/// Instrument `k`'s strip (table index).
fn instrument_strip(rig: &Rig, k: usize) -> usize {
    rig.mix.strip_index(rig.bindings[k].0).expect("an instrument strip")
}

/// The setup of [`forced_miss`], before its block: every strip home, instrument `source` held on
/// a worker, with a cost history no deadline fits, under the deterministic deadline. The guard
/// releases the hold if the test fails while it is held.
fn arm_forced_miss(rig: &mut Rig, source: usize) -> Held {
    let s = instrument_strip(rig, source);
    wait_all_home(rig);
    rig.shared[source].hold.store(true, Ordering::Release);
    // A cost history no deadline fits: the callback never renders the held strip inline.
    rig.mix.set_strip_cost(s, Duration::MAX);
    rig.mix.hold_until_alone(&[s]);
    Held(Arc::clone(&rig.shared[source]))
}

/// The checks and the release of [`forced_miss`], after its block `b`.
fn end_forced_miss(rig: &mut Rig, b: u64, source: usize, dependents: &[usize]) {
    check_forced_miss(rig, b, source, dependents, OverrunCause::Late);
    release_forced_miss(rig, source);
}

/// After block `b` of a forced miss: the held source overran for `cause` (`Late` in the block its
/// worker took it, `Busy` in a block it is still held through) and each of `dependents` skipped
/// for its missed key.
fn check_forced_miss(rig: &Rig, b: u64, source: usize, dependents: &[usize], cause: OverrunCause) {
    let s = instrument_strip(rig, source);
    let outcomes = rig.mix.strip_outcomes();
    assert_eq!(outcomes[s], Some(Outcome::Overrun(cause)), "block {b}: the held source {source}: {outcomes:?}");
    for &d in dependents {
        let i = instrument_strip(rig, d);
        assert_eq!(outcomes[i], Some(Outcome::Overrun(OverrunCause::UpstreamMissed)), "block {b}: instrument {d} keyed from {source}: {outcomes:?}");
    }
}

/// Ends a forced miss: the hold ends, every strip comes home, the source's cost history is
/// ordinary again and the clock deadline is back.
fn release_forced_miss(rig: &mut Rig, source: usize) {
    let s = instrument_strip(rig, source);
    rig.shared[source].hold.store(false, Ordering::Release);
    wait_all_home(rig);
    rig.mix.set_strip_cost(s, Duration::from_nanos(1));
    rig.mix.clock_deadline();
}

/// The continuity accounting from the first block on the graph (E49 recurrence 2026-10-31, the
/// render_workers twin of 2026-10-30): both workers are held inside the first strip each takes,
/// so the other strips (no cost history, never admitted inline) are taken back unstarted, or
/// skipped for a missed key, on every block until the holds end, before their instruments have
/// rendered anything. Each of those blocks is a hole like any later one.
// timing: held-worker both workers are held inside the first strip each takes;
// the other four strips never render while held, whichever were taken, and no assertion needs to know which
#[test]
fn skips_before_an_instrument_s_first_render_are_holes_too() {
    let (_one, rig, f) = hold_the_first_strips();
    // At most two strips are taken (one per worker, held); the other four never render while held.
    assert!(f.overruns_unstarted + f.upstream_missed >= 4 * 16, "the strips no worker took were taken back or skipped: {f:?}");
    let hole_samples: u64 = rig.shared.iter().map(|s| s.report().hole_samples).sum();
    assert_eq!(
        hole_samples,
        (f.overruns_busy + f.overruns_unstarted + f.upstream_missed) * FRAMES as u64,
        "every busy or unstarted overrun and every upstream-missed skip is a hole, before an instrument's first render too: {f:?}"
    );
    assert_time_covered(&rig);
    drop(rig.mix.into_retired());
}

/// #256: the per-strip rows keep what a strip was counted before its first admission. With both
/// workers held inside the first strips they take, the dependents are skipped for their missed
/// key on every held block before any of them is ever sent to a worker; each of those skips is
/// listed in its strip's row, with a key source as its origin, as are the overruns.
// timing: held-worker both workers are held inside the first strip each takes;
// the assertions compare the per-strip rows with the totals, whichever strips were taken
#[test]
fn skips_before_a_dependent_s_first_admission_are_listed_with_its_strip() {
    let (_one, rig, f) = hold_the_first_strips();
    assert!(f.upstream_missed > 0, "the held key sources skipped their dependents: {f:?}");
    // Six strips, at most eight rows: every strip with a count has its row.
    let rows = || f.top_strips.iter().flatten();
    assert_eq!(rows().map(|s| s.upstream_missed).sum::<u64>(), f.upstream_missed, "every skip is listed with its strip: {:?}", f.top_strips);
    assert!(
        rows().filter(|s| s.upstream_missed > 0).all(|s| [0, 3].contains(&s.upstream_origin)),
        "named with their origin, a key source: {:?}",
        f.top_strips
    );
    assert_eq!(
        (
            rows().map(|s| s.overruns_busy).sum::<u64>(),
            rows().map(|s| s.overruns_late).sum::<u64>(),
            rows().map(|s| s.overruns_unstarted).sum::<u64>()
        ),
        (f.overruns_busy, f.overruns_late, f.overruns_unstarted),
        "every overrun is listed with its strip: {:?}",
        f.top_strips
    );
    drop(rig.mix.into_retired());
}

/// The provocation of both tests above (E49 recurrence 2026-10-31): both workers held inside the
/// first strip each takes for 16 blocks at a 500 us deadline, then a far deadline until settled.
fn hold_the_first_strips() -> (std::sync::MutexGuard<'static, ()>, Rig, StripFaults) {
    let one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    graph_on();
    let mut rig = keyed_rig(Some(2), Duration::from_micros(500)).expect("two workers");
    expect_from_the_start(&rig);
    for s in &rig.shared {
        s.hold.store(true, Ordering::Release);
    }
    become_callback();
    for _ in 0..16 {
        rig.block();
    }
    for s in &rig.shared {
        s.hold.store(false, Ordering::Release);
    }
    // The closing blocks wait for every strip (a far deadline): every hole is closed by a later
    // render and no worker still holds a block when the reports are read.
    rig.mix.set_strip_deadline(Some(FAR));
    settle(&mut rig);
    transit_mix::unmark_audio_thread();
    graph_off();
    let f = rig.mix.strip_faults().unwrap().snapshot();
    println!("{f:?}");
    (one, rig, f)
}

/// Gate 3 through the graph: the callback allocates and frees nothing over a keyed plan with
/// stalls, overruns, upstream-missed skips, inline renders and live MIDI. Which strips the free
/// stalls make miss is the host's (a stall is taken only by a worker render; a loaded host's
/// callback takes the stalled strips back unstarted first), so the paths the gate needs are also
/// forced (`ALLOC_FORCED_MISSES`): a key source held on a worker under the deterministic deadline
/// is late and then busy for two blocks, its dependents skip as upstream-missed in both, and a
/// note queued for the held source is deferred, whatever the host's speed and the worker count.
// timing: explicit-deadline injected stalls against an explicit 0.8 ms deadline make the free overruns and skips;
// the forced misses are held workers under the deterministic deadline; the allocation count does not depend on which strip misses
#[test]
fn the_callback_allocates_nothing_through_the_graph() {
    callback_allocates_nothing(None);
}

// timing: explicit-deadline as above, at one worker: the forced misses are a held worker under the deterministic deadline
#[test]
fn the_callback_allocates_nothing_through_the_graph_1_worker() {
    callback_allocates_nothing(Some(1));
}

// timing: explicit-deadline as above, at two workers: the forced misses are a held worker under the deterministic deadline
#[test]
fn the_callback_allocates_nothing_through_the_graph_2_workers() {
    callback_allocates_nothing(Some(2));
}

// timing: explicit-deadline as above, at four workers: the forced misses are a held worker under the deterministic deadline
#[test]
fn the_callback_allocates_nothing_through_the_graph_4_workers() {
    callback_allocates_nothing(Some(4));
}

// timing: explicit-deadline as above, at eight workers: the forced misses are a held worker under the deterministic deadline
#[test]
fn the_callback_allocates_nothing_through_the_graph_8_workers() {
    callback_allocates_nothing(Some(8));
}

/// The blocks of the allocation gate where a key source misses by construction: (block, the
/// source's instrument, the instruments keyed from it).
const ALLOC_FORCED_MISSES: [(u64, usize, &[usize]); 4] = [(400, 0, &[1, 2]), (700, 3, &[4]), (1000, 0, &[1, 2]), (1300, 3, &[4])];
/// Blocks before each forced miss that wait for every strip (the deterministic deadline, nothing
/// held), starting with every strip home ([`begin_calm`]): no strip overruns in them, so none is
/// still barred from inline renders (`OVERRUN_BAR_BLOCKS`, 8) when the forced block comes. With one
/// worker, held on the source, the callback renders every other strip inline, which needs them
/// admitted ([`assert_admissible`]).
const CALM_BLOCKS: u64 = 9;
/// A key `Player` never strikes (it plays 36 to 90): the note a forced miss defers.
const DEFERRED_KEY: u8 = 100;

/// The allocation gate at `workers` render workers (`None`: the host's count). The callback's
/// blocks are measured one by one; the forced misses' setup and checks run between them, outside
/// the counter (they are the test's, not the callback's).
fn callback_allocates_nothing(workers: Option<usize>) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    graph_on();
    let Some(rig) = keyed_rig(workers, Duration::from_micros(800)) else {
        graph_off();
        return;
    };
    let (stats, f) = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        let mut player = Player::new(INSTRUMENTS, 9);
        let mut rng = Rng::new(99);
        for b in 0..200 {
            player.play(&mut rig, b);
            rig.block();
        }
        let mut stats = transit_rt::testing::AllocStats::default();
        let mut add = |s: transit_rt::testing::AllocStats| {
            stats.allocs += s.allocs;
            stats.frees += s.frees;
            stats.bytes += s.bytes;
        };
        // The dependent whose deferred note is released in the block after a forced miss.
        let mut release: Option<usize> = None;
        // Every strip's figures as the current calm window began.
        let mut calm = Vec::new();
        for b in 200..1400u64 {
            if ALLOC_FORCED_MISSES.iter().any(|m| m.0 + 1 == b) {
                continue; // Rendered with its forced miss.
            }
            if rng.below(15) == 0 {
                let k = [0, 3, 1, 5][usize::try_from(rng.below(4)).unwrap()];
                rig.shared[k].stall_ns.store(1_000_000 + rng.below(3_000_000), Ordering::Relaxed);
            }
            if ALLOC_FORCED_MISSES.iter().any(|m| m.0 - CALM_BLOCKS == b) {
                calm = begin_calm(&mut rig);
            }
            let forced = ALLOC_FORCED_MISSES.iter().find(|m| m.0 == b);
            let Some(&(_, source, dependents)) = forced else {
                let ((), s) = measure(|| {
                    player.play(&mut rig, b);
                    if let Some(k) = release.take() {
                        rig.note_off(k, 0, DEFERRED_KEY);
                    }
                    rig.block();
                });
                add(s);
                if b % 3 == 0 {
                    // timing: sleep-ok gives a stalled worker room; measures nothing
                    std::thread::sleep(Duration::from_micros(500));
                }
                continue;
            };
            // Block b: the source is held on a worker (late), its dependents skip.
            assert_admissible(&rig, b, source, &calm);
            let held = arm_forced_miss(&mut rig, source);
            let ((), s) = measure(|| {
                player.play(&mut rig, b);
                rig.block();
            });
            add(s);
            check_forced_miss(&rig, b, source, dependents, OverrunCause::Late);
            assert_admissible(&rig, b + 1, source, &calm);
            // Block b + 1, the source still held (busy): a note queued for it while it is away is
            // parked, and deferred to its next processed block when the block skips it.
            let deferred = rig.mix.strip_faults().unwrap().snapshot().midi_deferred;
            let ((), s) = measure(|| {
                rig.note_on(source, 0, DEFERRED_KEY);
                player.play(&mut rig, b + 1);
                rig.block();
            });
            add(s);
            check_forced_miss(&rig, b + 1, source, dependents, OverrunCause::Busy);
            let now = rig.mix.strip_faults().unwrap().snapshot().midi_deferred;
            assert!(now > deferred, "block {}: the held instrument {source}'s note was deferred ({deferred} -> {now})", b + 1);
            release_forced_miss(&mut rig, source);
            drop(held);
            release = Some(source);
        }
        for s in &rig.shared {
            s.stall_ns.store(0, Ordering::Relaxed);
        }
        player.release_all(&mut rig);
        settle(&mut rig);
        transit_mix::unmark_audio_thread();
        let f = rig.mix.strip_faults().unwrap().snapshot();
        drop(rig.mix.into_retired());
        (stats, f)
    })
    .join()
    .unwrap();
    graph_off();
    println!("{workers:?} workers: {f:?}");
    // The paths ran under the allocation counter: by construction on the forced blocks (each
    // checked where it is rendered), whatever the free stalls did.
    assert!(f.overruns() > 0 && f.upstream_missed > 0 && f.midi_deferred + f.inline_renders > 0, "the paths ran: {f:?}");
    let forced = ALLOC_FORCED_MISSES.len() as u64;
    let skips: u64 = ALLOC_FORCED_MISSES.iter().map(|m| 2 * m.2.len() as u64).sum();
    assert!(
        f.overruns_late >= forced && f.overruns_busy >= forced && f.upstream_missed >= skips && f.midi_deferred >= forced,
        "at least the forced misses' late and busy sources, skips and deferred notes: {f:?}"
    );
    assert!(stats.is_zero(), "the callback allocated or freed: {stats:?}");
}

std::thread_local! {
    /// Set on the test's callback thread: a hold applies only on a render worker.
    static ON_CALLBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A gain stage that, armed, holds a render worker inside `process` until released; and, as the
/// pinned strip's insert, waits on the callback until the hold is entered (when asked) and the
/// block's deadline has passed.
struct Gate {
    inner: Box<dyn Plugin>,
    holds: bool,
    hold: Arc<AtomicBool>,
    entered: Arc<AtomicBool>,
    wait: Arc<Mutex<Option<(Instant, bool)>>>,
}

impl Plugin for Gate {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let t0 = Instant::now();
        if self.holds && self.hold.load(Ordering::Acquire) && !ON_CALLBACK.get() {
            self.entered.store(true, Ordering::Release);
            while self.hold.load(Ordering::Acquire) {
                assert!(t0.elapsed() < Duration::from_secs(60), "never released");
                // timing: sleep-ok paces a wait for a release flag, measures nothing
                std::thread::sleep(Duration::from_millis(1));
            }
            self.entered.store(false, Ordering::Release);
        }
        if !self.holds
            && let Some((deadline, need_entered)) = *self.wait.lock().unwrap()
        {
            while (need_entered && !self.entered.load(Ordering::Acquire)) || Instant::now() < deadline {
                assert!(t0.elapsed() < Duration::from_secs(60), "the hold was never entered");
                std::hint::spin_loop();
            }
        }
        self.inner.process(io, frames);
    }
}

/// Gate (deterministic late workers, deferred MIDI): instrument 1 is keyed from instrument 0,
/// whose insert holds the one render worker; a monitored audio track (pinned to the callback)
/// waits until the hold is entered and the deadline has passed. A note-on for instrument 1 in the
/// late block and its note-off in the busy block are held (instrument 1 is skipped twice, its
/// time has two holes) and delivered at its next processed block, the on at offset 0 and the off
/// one sample later; nothing is stuck.
#[test]
fn a_skipped_dependent_s_midi_is_held_and_delivered() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, ids) = common::workers::session(3, 1);
    s.track_mut(ids[0]).unwrap().mixer.inserts[0] = Some({
        let mut g = Insert::new("gain");
        g.preset = "hold".into();
        g
    });
    s.track_mut(ids[1]).unwrap().mixer.inserts[0] = Some(ducker(key_from(ids[0], Tap::Post)));
    let pad = s.tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().id;
    let p = s.track_mut(pad).unwrap();
    p.mixer.input_monitor = true;
    p.mixer.inserts[0] = Some({
        let mut g = Insert::new("gain");
        g.preset = "wait".into();
        g
    });
    let (hold, entered, wait) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    let (h, e, w) = (Arc::clone(&hold), Arc::clone(&entered), Arc::clone(&wait));
    let gates = s.clone();
    let rig = Rig::with_session(s, ids, FRAMES, move |spec| {
        let preset = gates.track(spec.track)?.mixer.inserts.get(spec.slot)?.as_ref()?.preset.clone();
        let holds = match preset.as_str() {
            "hold" => true,
            "wait" => false,
            _ => return None,
        };
        let inner = create_instance("gain", None, common::workers::SR as f32, FRAMES, spec.ch)?.plugin;
        let gate = Gate { inner, holds, hold: Arc::clone(&h), entered: Arc::clone(&e), wait: Arc::clone(&w) };
        Some(NewInstance { plugin: Box::new(gate), refused_state: false })
    });
    graph_on();
    let mut rig = rig;
    expect_from_the_start(&rig);
    assert_eq!(rig.mix.start_render_workers_with(16, 1), 1);
    // Again after the first worker start, where `TRANSIT_RENDER_GRAPH` is read (#174 review).
    graph_on();
    let (rig, (on_block, heard)) = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        ON_CALLBACK.set(true);
        rig.mix.set_strip_deadline(Some(FAR));
        for _ in 0..10 {
            rig.block();
        }
        let heard = rig.shared[1].inst.lock().unwrap().trace().len();
        let deadline_block = |rig: &mut Rig, need_entered: bool| {
            let d = Instant::now() + Duration::from_millis(5);
            *wait.lock().unwrap() = Some((d, need_entered));
            rig.mix.set_strip_deadline(None);
            rig.mix.set_block_deadline(Some(d));
            rig.block();
            *wait.lock().unwrap() = None;
        };
        hold.store(true, Ordering::Release);
        assert!(rig.note_on(1, 10, 60).accepted());
        deadline_block(&mut rig, true);
        assert!(rig.note_off(1, 20, 60).accepted());
        deadline_block(&mut rig, false);
        let f = rig.mix.strip_faults().unwrap().snapshot();
        assert_eq!((f.overruns_late, f.overruns_busy, f.upstream_missed), (1, 1, 2), "{f:?}");
        assert_eq!(rig.shared[1].inst.lock().unwrap().trace().len(), heard, "nothing delivered to the skipped instrument yet");
        hold.store(false, Ordering::Release);
        let t0 = Instant::now();
        while !rig.mix.render_workers_settled() {
            assert!(t0.elapsed() < Duration::from_secs(60), "the worker never returned");
            std::thread::yield_now();
        }
        rig.mix.set_block_deadline(None);
        rig.mix.set_strip_deadline(Some(FAR));
        let on_block = u64::try_from(rig.pos).unwrap();
        rig.block();
        transit_mix::unmark_audio_thread();
        (rig, (on_block, heard))
    })
    .join()
    .unwrap();
    graph_off();
    let inst = rig.shared[1].inst.lock().unwrap();
    let trace: Vec<(u64, u8, u8)> = inst.trace()[heard..].iter().map(|l| (l.sample, l.event.status & 0xF0, l.event.data1)).collect();
    assert_eq!(trace, [(on_block, 0x90, 60), (on_block + 1, 0x80, 60)], "held, then delivered at offset 0, the off one sample later");
    let r = inst.report();
    assert_eq!((r.holes, r.hole_samples, r.stuck_notes, r.faults.zero_length), (1, 2 * FRAMES as u64, 0, 0), "{r:?}");
    drop(inst);
    let f = rig.mix.strip_faults().unwrap().snapshot();
    assert_eq!(f.conflicts, 0);
    drop(rig.mix.into_retired());
}

/// #213 on the task-graph path (every keyed session renders through it): instrument 1 is keyed
/// from instrument 0, whose insert holds the one render worker until the test releases it. The
/// held strip is reported by track id after the limit's blocks, only that track, and no longer
/// once the worker is back. Independent of wall time: the hold lasts as long as the test wants.
#[test]
fn a_hung_worker_in_a_keyed_session_is_reported_held_on_the_graph_path() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut s, ids) = common::workers::session(6, 0);
    s.track_mut(ids[0]).unwrap().mixer.inserts[0] = Some({
        let mut g = Insert::new("gain");
        g.preset = "hold".into();
        g
    });
    s.track_mut(ids[1]).unwrap().mixer.inserts[0] = Some(ducker(key_from(ids[0], Tap::Post)));
    let (hold, entered, wait) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    let (h, e, w) = (Arc::clone(&hold), Arc::clone(&entered), Arc::clone(&wait));
    let gates = s.clone();
    let held_id = ids[0];
    let rig = Rig::with_session(s, ids, FRAMES, move |spec| {
        let preset = gates.track(spec.track)?.mixer.inserts.get(spec.slot)?.as_ref()?.preset.clone();
        if preset != "hold" {
            return None;
        }
        let inner = create_instance("gain", None, common::workers::SR as f32, FRAMES, spec.ch)?.plugin;
        Some(NewInstance {
            plugin: Box::new(Gate { inner, holds: true, hold: Arc::clone(&h), entered: Arc::clone(&e), wait: Arc::clone(&w) }),
            refused_state: false,
        })
    });
    graph_on();
    let mut rig = rig;
    expect_from_the_start(&rig);
    assert_eq!(rig.mix.start_render_workers_with(16, 1), 1);
    graph_on();
    let rig = std::thread::spawn(move || {
        let mut rig = rig;
        become_callback();
        ON_CALLBACK.set(true);
        rig.mix.set_strip_deadline(Some(Duration::from_micros(500)));
        let reader = rig.mix.strip_faults().unwrap();
        assert!(reader.held_tracks().is_empty(), "nothing held while every strip is home");
        // Held from the first block: a strip with no cost history is never rendered inline, so
        // the worker takes it (and holds it) rather than the callback.
        hold.store(true, Ordering::Release);
        let mut blocks = 0u32;
        while reader.held_tracks().is_empty() {
            blocks += 1;
            assert!(blocks < 20_000, "the held strip was never reported on the graph path: {:?}", reader.snapshot());
            rig.block();
        }
        assert_eq!(reader.held_tracks(), [held_id.0], "only the track the worker holds");
        hold.store(false, Ordering::Release);
        let t0 = Instant::now();
        // timing: stall-bound waits for the released worker; its only exit budget is the 60 s bound
        while !rig.mix.render_workers_settled() {
            assert!(t0.elapsed() < Duration::from_secs(60), "the worker never returned");
            std::thread::yield_now();
        }
        rig.block();
        assert!(reader.held_tracks().is_empty(), "back home: no longer held");
        transit_mix::unmark_audio_thread();
        rig
    })
    .join()
    .unwrap();
    graph_off();
    drop(rig.mix.into_retired());
}
