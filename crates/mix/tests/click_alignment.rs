//! The maintainer's acceptance (ADR 0073 amendment A2.1, as the judge revised it): with delay
//! compensation ON, the metronome's click, a dry on-grid audio impulse and a hosted instrument's
//! note-driven impulse (an instrument that reports latency `L` and truly delays by `L`) leave Main
//! together for every beat `B`, at `B + A`, `A` being the plan's compensation (the same `A` the
//! running MIDI clock's deadline adds, ADR 0043 section 5; that half is pinned in playback). Cases:
//! `A` of 0, 128, 2,112 and 4,096 (where `A` is greater than the instrument's `L` because a slower
//! track sets it), latencies off the block grid (37, 1,501), and a latent master insert. Device
//! blocks of 32, 128 and 512 frames. Each render-worker count is its own test (1, 2, 4, 8 and the
//! host's default) and every one also runs the serial path's case for comparison.
//!
//! With compensation OFF there is no common timeline (judge 2.1): the click and the dry track
//! follow the master chain's `M`, the latent instrument is `L + M` late, and no four-way
//! coincidence is promised; `compensation_off_*` pins exactly that.
//!
//! Termination is bounded by construction: a fixed number of blocks, no held strip, no stall; the
//! strips' deadline is long (60 s) so a block waits for its workers rather than dropping a strip
//! (an overrun fails the test as silence, never hangs it).
// timing: the 60 s strip deadline is a stall bound only; nothing waits on time to pass.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transit_audio_io::AudioBuffer;
use transit_dsp::{
    Plugin, Transport,
    event::{Message, PluginEvent},
};
use transit_midi::{Note, Sequence};
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, SlotGen, render_range,
};
use transit_model::{ChannelFormat, Clip, Insert, IoMap, Route, Session, SourceAudio, SourceId, TrackKind};

const SR: u32 = 48_000;
/// Samples per beat at the default 120 BPM.
const BEAT: usize = 24_000;
const BEATS: usize = 3;
/// Rendered: the last beat plus the longest compensation plus a blip.
const LEN: usize = (BEATS - 1) * BEAT + 8_192 + 2_048;
const RING: usize = 16_384;
const STRIP_DEADLINE: Duration = Duration::from_secs(60);

/// The render switches (`MixEngine::force_serial`, `force_graph`) are process-wide: one render at a
/// time, as the repository's other worker tests do (`render_workers.rs`, `render_graph.rs`), so a
/// worker-count test never renders serially because another test switched the path.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Strip renders the test plug-ins did on a thread other than the render's callback thread, in the
/// render under way (one at a time, above).
static ON_WORKER: AtomicU64 = AtomicU64::new(0);

std::thread_local! {
    /// Set on the thread that plays the callback.
    static CALLBACK: Cell<bool> = const { Cell::new(false) };
}

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A plug-in that delays by exactly what it reports. As an instrument it sounds a unit impulse at
/// each note-on's frame, `lat` later; as an insert it delays its input on every channel.
struct Delay {
    lat: usize,
    instrument: bool,
    clock: usize,
    rings: Vec<Vec<f32>>,
    ons: Vec<usize>,
    /// The transports it was handed, with the length of the call that followed (T5).
    seen: Option<Arc<Mutex<Vec<(Transport, usize)>>>>,
    last: Option<Transport>,
    /// Transport-driven: sounds an impulse wherever the transport it is handed crosses a beat (a
    /// sequencer following the host's transport), then delays it by `lat`.
    driven: bool,
}

impl Delay {
    fn new(lat: usize, instrument: bool) -> Self {
        Delay { lat, instrument, clock: 0, rings: vec![vec![0.0; RING]; 2], ons: Vec::with_capacity(64), seen: None, last: None, driven: false }
    }
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.rings.iter_mut().for_each(|r| r.fill(0.0));
        self.ons.clear();
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn latency(&self) -> usize {
        self.lat
    }
    fn set_transport(&mut self, t: &Transport) {
        self.last = Some(*t);
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        if self.instrument && matches!(ev.message, Message::NoteOn { .. }) && self.ons.len() < self.ons.capacity() {
            self.ons.push(self.clock + offset as usize);
        }
        true
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if !CALLBACK.get() {
            ON_WORKER.fetch_add(1, Ordering::Relaxed);
        }
        let from = self.last.filter(|t| t.playing).map(|t| t.samples);
        if let (Some(seen), Some(t)) = (&self.seen, self.last.take()) {
            seen.lock().unwrap().push((t, frames));
        }
        for i in 0..frames {
            let at = self.clock + i;
            for (c, ring) in self.rings.iter_mut().enumerate() {
                let beat = from.is_some_and(|p| (p + i as i64).rem_euclid(BEAT as i64) == 0);
                let x = if self.driven {
                    f32::from(beat)
                } else if self.instrument {
                    f32::from(self.ons.contains(&at))
                } else {
                    io.get(c).map_or(0.0, |ch| ch[i])
                };
                ring[at % RING] = x;
                let y = ring[(at + RING - self.lat) % RING];
                if let Some(ch) = io.get_mut(c) {
                    ch[i] = y;
                }
            }
        }
        self.clock += frames;
        self.ons.retain(|&f| f >= self.clock);
    }
}

/// One alignment case: the instrument's `L`, a slower track's latency (0: none) and the master
/// insert's `M` (0: none).
#[derive(Clone, Copy, Debug)]
struct Case {
    l: usize,
    slower: usize,
    m: usize,
}

impl Case {
    /// The plan's compensation with delay compensation on.
    fn a(self) -> usize {
        self.l.max(self.slower) + self.m
    }
}

const CASES: [Case; 7] = [
    Case { l: 0, slower: 0, m: 0 },
    Case { l: 128, slower: 0, m: 0 },
    Case { l: 2_112, slower: 0, m: 0 },
    Case { l: 2_112, slower: 4_096, m: 0 },
    Case { l: 37, slower: 0, m: 0 },
    Case { l: 1_501, slower: 0, m: 0 },
    Case { l: 2_112, slower: 0, m: 960 },
];

/// Delay presets: "delay:<n>" on an insert, "inst:<n>" on the instrument.
fn preset(id: &str, n: usize) -> Insert {
    let mut i = Insert::new(id);
    i.preset = format!("{n}");
    i
}

/// Instrument track: notes on beats 0, 1, 2 when `notes`. Dry track: unit impulses on the same
/// beats when `dry`. Both tracks are always there (their latencies count either way), so one
/// signal is measured at a time. A slower track (silent) with its insert when `slower` > 0; a master
/// insert when `m` > 0. The click on.
fn session(c: Case, pdc: bool, notes: bool, dry: bool) -> Session {
    let mut s = Session::default();
    s.edit.click = true;
    s.edit.delay_compensation = pdc;
    let mut src = vec![0.0f32; BEATS * BEAT + 1];
    for b in 0..BEATS {
        src[b * BEAT] = 1.0;
    }
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![src.clone()] })));
    s.pool.insert(SourceId(2), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![vec![0.0; src.len()]] })));
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Mono, Some("Instrument"));
    let notes: Vec<Note> = (0..BEATS)
        .filter(|_| notes)
        .map(|b| Note { pitch: 60, velocity: 127, release_velocity: 0, channel: 0, start: (b * 960) as i64, length: 4 })
        .collect();
    let seq = Sequence { notes: notes.into(), ..Default::default() };
    let cid = s.new_clip_id();
    let tr = s.track_mut(inst).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "notes", 0, src.len() as i64, seq));
    tr.instrument = Some(preset("clap:test.inst", c.l));
    let dry_track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Dry"));
    let cid = s.new_clip_id();
    let source = if dry { SourceId(1) } else { SourceId(2) };
    s.track_mut(dry_track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "beats", source, 0, 0, src.len() as i64));
    // Silent fillers: the parallel paths take a block only with at least four live strips
    // (`PARALLEL_STRIPS`), so the worker-count tests render through the pool (review C-B1).
    for k in 0..3 {
        let filler = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(&format!("Filler {k}")));
        let cid = s.new_clip_id();
        let tr = s.track_mut(filler).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "silence", SourceId(2), 0, 0, src.len() as i64));
        // A zero-latency test plug-in: its renders are what the worker count counts.
        tr.mixer.inserts[0] = Some(preset("clap:test.delay", 0));
    }
    if c.slower > 0 {
        let slow = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Slower"));
        let cid = s.new_clip_id();
        let tr = s.track_mut(slow).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "silence", SourceId(2), 0, 0, src.len() as i64));
        tr.mixer.inserts[0] = Some(preset("clap:test.delay", c.slower));
    }
    if c.m > 0 {
        let existing = s.master().map(|t| t.id);
        let master = existing.unwrap_or_else(|| s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master")));
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(preset("clap:test.delay", c.m));
    }
    s
}

fn make(spec: &InstanceSpec, s: &Session) -> Option<NewInstance> {
    let insert = if spec.slot == transit_mix::INSTRUMENT_SLOT {
        s.track(spec.track)?.instrument.as_ref()?
    } else {
        s.track(spec.track)?.mixer.inserts.get(spec.slot)?.as_ref()?
    };
    let n: usize = insert.preset.parse().ok()?;
    let mut d = Delay::new(n, spec.id.ends_with("inst"));
    d.driven = spec.id.ends_with("tdriven");
    Some(NewInstance { plugin: Box::new(d), refused_state: false })
}

/// How the strips render: serially, or through this many render workers (`None`: the host's
/// default count).
#[derive(Clone, Copy, Debug)]
enum Path {
    Serial,
    Workers(Option<usize>),
}

/// Main's two channels over `LEN` samples of `s` in `block`-frame blocks, the metronome on or off.
fn render(s: &Session, block: usize, path: Path, click: bool) -> ([Vec<f32>; 2], usize) {
    let _one = one_at_a_time();
    ON_WORKER.store(0, Ordering::Relaxed);
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: block as u32, out_channels: 0, in_channels: 0 };
    let mut mix = MixEngine::realtime(target);
    let mut compiler = PlanCompiler::new(target, PlanLimits::default());
    let shared = s.clone();
    let mut maker = |spec: &InstanceSpec, _: SlotGen| make(spec, &shared);
    let mut plan = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
    assert_eq!(mix.adopt_plan(&mut plan), Adoption::Adopted);
    compiler.reclaim(plan);
    mix.metronome = click;
    mix.metronome_gain = if click { 1.0 } else { 0.0 };
    MixEngine::force_serial(matches!(path, Path::Serial));
    MixEngine::force_graph(matches!(path, Path::Workers(_)));
    // How many render workers run: the host's default count is the available parallelism less
    // one, so a one-CPU host (a one-vCPU runner, `taskset -c 0`, a one-CPU container) has none
    // and renders serially (review D-B1; as `render_pool.rs` guards the same call).
    let mut workers = 0;
    if let Path::Workers(n) = path {
        workers = match n {
            Some(n) => {
                assert_eq!(mix.start_render_workers_with(64, n), n, "exactly {n} workers");
                n
            }
            None => mix.start_render_workers(64),
        };
        mix.set_strip_deadline(Some(STRIP_DEADLINE));
    }
    let (mix, out) = std::thread::spawn(move || {
        let mut mix = mix;
        transit_mix::mark_audio_thread();
        CALLBACK.set(true);
        let mut buf = vec![vec![0.0f32; block]; 2];
        let mut out = [vec![0.0f32; LEN], vec![0.0f32; LEN]];
        let mut done = 0;
        while done < LEN {
            let n = (LEN - done).min(block);
            mix.render_active(done as i64, n, &mut buf);
            for (o, b) in out.iter_mut().zip(&buf) {
                o[done..done + n].copy_from_slice(&b[..n]);
            }
            done += n;
        }
        transit_mix::unmark_audio_thread();
        CALLBACK.set(false);
        (mix, out)
    })
    .join()
    .unwrap();
    MixEngine::force_graph(false);
    MixEngine::force_serial(true);
    assert_eq!(mix.status().capacity_exceeded, 0, "the click line and the delay lines hold every delay");
    // The path the test names is the path that rendered (review C-B1): serially no strip leaves the
    // callback; through workers the pool rendered strips.
    let on_worker = ON_WORKER.load(Ordering::Relaxed);
    match path {
        Path::Serial => assert_eq!(on_worker, 0, "serial: every strip on the callback"),
        Path::Workers(None) if workers == 0 => assert_eq!(on_worker, 0, "no render worker on this host: serial"),
        Path::Workers(n) => assert!(on_worker > 0, "{n:?} workers: the pool rendered no strip"),
    }
    let latency = mix.latency;
    drop(mix.into_retired());
    (out, latency)
}

fn impulses(ch: &[f32]) -> Vec<usize> {
    ch.iter().enumerate().filter(|(_, v)| v.abs() > 0.5).map(|(i, _)| i).collect()
}

/// The click's onsets in `diff` (Main with the click less Main without): the sample before the
/// first nonzero one after at least 64 silent samples (a blip's first sample is sin 0 = 0).
fn onsets(diff: &[f32]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut quiet = usize::MAX;
    for (i, v) in diff.iter().enumerate() {
        if *v != 0.0 {
            if quiet >= 64 && i > 0 {
                out.push(i - 1);
            }
            quiet = 0;
        } else {
            quiet = quiet.saturating_add(1);
        }
    }
    out
}

/// (click onsets, instrument impulses, dry impulses, plan latency).
fn measure(c: Case, pdc: bool, block: usize, path: Path) -> (Vec<usize>, Vec<usize>, Vec<usize>, usize) {
    let all = session(c, pdc, true, true);
    let (with, latency) = render(&all, block, path, true);
    let (without, _) = render(&all, block, path, false);
    let diff: Vec<f32> = with[0].iter().zip(&without[0]).map(|(a, b)| a - b).collect();
    let (inst, _) = render(&session(c, pdc, true, false), block, path, false);
    let (dry, _) = render(&session(c, pdc, false, true), block, path, false);
    (onsets(&diff), impulses(&inst[0]), impulses(&dry[0]), latency)
}

fn beats_at(offset: usize) -> Vec<usize> {
    (0..BEATS).map(|b| b * BEAT + offset).collect()
}

/// Every case and block size through `path`; every disagreement collected, then reported.
fn compensated(path: Path) {
    let mut wrong = Vec::new();
    for c in CASES {
        for block in [32usize, 128, 512] {
            let (click, inst, dry, latency) = measure(c, true, block, path);
            let want = beats_at(c.a());
            let row = format!("{path:?} {c:?} block {block}: A {latency} click {click:?} instrument {inst:?} dry {dry:?}");
            if latency != c.a() || click != want || inst != want || dry != want {
                wrong.push(row);
            }
        }
    }
    assert!(wrong.is_empty(), "the click, the instrument and the dry track do not leave Main together at B + A:\n{}", wrong.join("\n"));
}

#[test]
fn the_click_a_dry_track_and_a_latent_instrument_coincide_serially() {
    compensated(Path::Serial);
}

#[test]
fn the_click_a_dry_track_and_a_latent_instrument_coincide_with_1_worker() {
    compensated(Path::Workers(Some(1)));
}

#[test]
fn the_click_a_dry_track_and_a_latent_instrument_coincide_with_2_workers() {
    compensated(Path::Workers(Some(2)));
}

#[test]
fn the_click_a_dry_track_and_a_latent_instrument_coincide_with_4_workers() {
    compensated(Path::Workers(Some(4)));
}

#[test]
fn the_click_a_dry_track_and_a_latent_instrument_coincide_with_8_workers() {
    compensated(Path::Workers(Some(8)));
}

/// The host's default worker count: the available parallelism less one, so on a one-CPU host
/// (a one-vCPU runner, `taskset -c 0`, a one-CPU container) there is no pool and this case
/// asserts the serial path instead (review D-B1).
#[test]
fn the_click_a_dry_track_and_a_latent_instrument_coincide_with_the_hosts_worker_count() {
    compensated(Path::Workers(None));
}

/// Compensation off (judge 2.1): no common timeline. The click and the dry track sit at `B + M`
/// (the master chain still delays all of Main; ADR 0073 rule 3.9 delays the click by `M`), the
/// latent instrument at `B + L + M`, and the plan's compensation `A` (what the MIDI clock's
/// deadline adds) is 0: the clock is `M` earlier than the click when `M` > 0, as the record rules
/// (ADR 0073 section 5, the ADR 0043 bullet: "At zero port delay the clock precedes the click by
/// `M`. No universal coincidence is promised in that mode.").
#[test]
fn compensation_off_the_click_follows_the_master_chain_and_nothing_else_is_aligned() {
    let mut wrong = Vec::new();
    for c in CASES {
        for block in [32usize, 128, 512] {
            let (click, inst, dry, latency) = measure(c, false, block, Path::Serial);
            let row = format!("{c:?} block {block}: A {latency} click {click:?} instrument {inst:?} dry {dry:?}");
            let slower_sink = 0; // the slower track pads nothing with compensation off.
            if latency != slower_sink || click != beats_at(c.m) || dry != beats_at(c.m) || inst != beats_at(c.l + c.m) {
                wrong.push(row);
            }
        }
    }
    assert!(wrong.is_empty(), "compensation off:\n{}", wrong.join("\n"));
}

/// ADR 0073 amendment A3.1 (the maintainer: "Leave the plugin transport unchanged."): a latent
/// instrument is handed the render position of the block it processes, whatever its latency `L`:
/// the first call of a start from 0 and from 48,000 says `playing` at exactly that position; every
/// later call is at the previous call's end; across a loop wrap it jumps back to the loop start and
/// across a running Locate to the Locate's position;
/// shortened blocks (the wrap's cut) included; blocks of 32, 128 and 512. The VST3 and CLAP hosts
/// hand this `Transport` on unchanged (`the_transport_fills_the_process_context`,
/// `the_transport_reaches_clap_in_fixed_point`). Control: a transport advanced by `L` fails.
#[test]
fn a_latent_instrument_is_handed_the_render_position() {
    let _one = one_at_a_time();
    CALLBACK.set(true);
    for l in [0usize, 2_112] {
        for block in [32usize, 128, 512] {
            for start in [0i64, 48_000] {
                let c = Case { l, slower: 0, m: 0 };
                let s = session(c, true, true, true);
                let seen = Arc::new(Mutex::new(Vec::new()));
                let target = RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: block as u32, out_channels: 0, in_channels: 0 };
                let mut mix = MixEngine::realtime(target);
                let mut compiler = PlanCompiler::new(target, PlanLimits::default());
                let shared = s.clone();
                let mut maker = |spec: &InstanceSpec, _: SlotGen| {
                    let mut n = make(spec, &shared)?;
                    if spec.id.ends_with("inst") {
                        let mut d = Delay::new(l, true);
                        d.seen = Some(Arc::clone(&seen));
                        n.plugin = Box::new(d);
                    }
                    Some(n)
                };
                let mut plan = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
                assert_eq!(mix.adopt_plan(&mut plan), Adoption::Adopted);
                compiler.reclaim(plan);
                MixEngine::force_serial(true);
                // A loop [start, start + 3 * 1,000 + 17): the block that reaches its end is cut there
                // and the next starts at the loop start, as playback renders a wrap.
                let (lo, hi) = (start, start + 3_017);
                let mut buf = vec![vec![0.0f32; block]; 2];
                let mut pos = lo;
                let mut want = Vec::new();
                for i in 0..(3 * 3_017 / block + 3) {
                    // A running Locate to the middle of the loop after a few blocks.
                    if i == 3 {
                        pos = lo + 1_234;
                    }
                    let n = (block as i64).min(hi - pos) as usize;
                    mix.render_active(pos, n, &mut buf);
                    want.push((pos, n));
                    pos += n as i64;
                    if pos == hi {
                        pos = lo;
                    }
                }
                let seen = seen.lock().unwrap();
                let got: Vec<(i64, usize)> = seen.iter().map(|(t, n)| (t.samples, *n)).collect();
                assert_eq!(got, want, "L {l} block {block} start {start}: the transport is the render position of each call");
                assert!(seen.iter().all(|(t, _)| t.playing), "L {l} block {block} start {start}: playing from the first call");
            }
        }
    }
}

/// T4 (A2.4): the click stays out of what is measured and bounced. (a) A bounce (`render_range`) of
/// a session with the click on is bit-exact the bounce with it off (offline the test plug-ins are
/// absent, so this is the dry track's bounce). (b) The live program loudness reads `program_before_click` when a click sounded:
/// at every block it is bit-exact Main rendered with the metronome off, also while a click written
/// `A` ahead plays out after the metronome is switched off (blocks of 32, 128 and 512). Device capture
/// cannot hear the click (it is mixed into Main only); the placement harness's count-in fixtures
/// compare their take files byte for byte with the click on. Controls: the offline engine with the
/// metronome on fails (a); `clicked` not set while the delayed line sounds fails (b).
#[test]
fn the_click_stays_out_of_a_bounce_and_the_program_loudness() {
    let _one = one_at_a_time();
    CALLBACK.set(true);
    let c = Case { l: 2_112, slower: 4_096, m: 960 };
    let on = session(c, true, true, true);
    let mut off = on.clone();
    off.edit.click = false;
    let range = transit_time::Range::new(0, LEN as i64);
    let (a, b) = (render_range(&on, range, 512), render_range(&off, range, 512));
    let same = |x: &[f32], y: &[f32]| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| p.to_bits() == q.to_bits());
    assert!(a.iter().zip(&b).all(|(x, y)| same(x, y)), "the bounce holds no click");
    for block in [32usize, 128, 512] {
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: block as u32, out_channels: 0, in_channels: 0 };
        let engine = |click: bool| {
            let mut mix = MixEngine::realtime(target);
            let mut compiler = PlanCompiler::new(target, PlanLimits::default());
            let shared = on.clone();
            let mut maker = |spec: &InstanceSpec, _: SlotGen| make(spec, &shared);
            let mut plan = compiler.compile(Arc::new(on.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
            assert_eq!(mix.adopt_plan(&mut plan), Adoption::Adopted);
            compiler.reclaim(plan);
            mix.metronome = click;
            mix.metronome_gain = if click { 1.0 } else { 0.0 };
            mix
        };
        MixEngine::force_serial(true);
        let (mut with, mut without) = (engine(true), engine(false));
        let (mut a, mut b) = (vec![vec![0.0f32; block]; 2], vec![vec![0.0f32; block]; 2]);
        let mut done = 0;
        let mut clicked_blocks = 0;
        while done < LEN {
            let n = (LEN - done).min(block);
            // The metronome switched off right after beat 0 is rendered: its click, written `A`
            // ahead, still plays out while nothing ticks.
            if done >= 1_024 {
                with.metronome = false;
            }
            with.render_active(done as i64, n, &mut a);
            without.render_active(done as i64, n, &mut b);
            let program: Vec<Vec<f32>> = match with.program_before_click() {
                Some(p) => {
                    clicked_blocks += 1;
                    p.iter().map(|ch| ch[..n].to_vec()).collect()
                }
                None => a.iter().map(|ch| ch[..n].to_vec()).collect(),
            };
            for (p, q) in program.iter().zip(&b) {
                assert!(same(p, &q[..n]), "block {block} at {done}: the loudness reads the program without the click");
            }
            done += n;
        }
        assert!(clicked_blocks > 0, "block {block}: the click sounded");
    }
}

/// Part 3.1 (the judge's clarification): a transport-driven latent instrument (it sounds where the
/// transport it is handed crosses a beat, as a sequencer following the host does) leaves Main with
/// the dry track at `B + A`, beside the note-driven one of T1: the transport at the render position
/// and the delay compensation agree. `L` 0, 37 and 2,112; blocks 32, 128 and 512. Control: a
/// transport advanced by `L` puts it `L` early (c4).
#[test]
fn a_transport_driven_latent_instrument_sounds_with_the_music() {
    for l in [0usize, 37, 2_112] {
        for block in [32usize, 128, 512] {
            let c = Case { l, slower: 0, m: 0 };
            let driven = |dry: bool| {
                let mut s = session(c, true, false, dry);
                let inst = s.tracks.iter().find(|t| t.kind == TrackKind::Instrument).unwrap().id;
                s.track_mut(inst).unwrap().instrument = Some(preset("clap:test.tdriven", l));
                s
            };
            let (alone, _) = render(&driven(false), block, Path::Serial, false);
            let dry_session = session(c, true, false, true);
            let (dry, latency) = render(&dry_session, block, Path::Serial, false);
            assert_eq!(latency, l, "L {l} block {block}");
            assert_eq!(impulses(&alone[0]), beats_at(l), "L {l} block {block}: the transport-driven instrument at B + A");
            assert_eq!(impulses(&dry[0]), beats_at(l), "L {l} block {block}: the dry track at B + A");
        }
    }
}

/// Part 2.1's slower compensated hardware output: a track routed to a hardware output path through
/// a 300-sample insert makes that sink the slowest path, so Main waits for it (ADR 0015 section 6:
/// one device latency for every sink); the click, written `D(f)` = the device latency after its
/// beat, stays on Main's dry music and on the sink's. Blocks 32, 128 and 512. Control: the click at
/// its render frame (c1) puts it 300 early.
#[test]
fn the_click_follows_a_hardware_output_slower_than_main() {
    for block in [32usize, 128, 512] {
        let mut s = session(Case { l: 0, slower: 0, m: 0 }, true, false, true);
        let slow = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Slow out"));
        let cid = s.new_clip_id();
        let tr = s.track_mut(slow).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "beats", SourceId(1), 0, 0, (BEATS * BEAT + 1) as i64));
        tr.mixer.output = Route::Hardware("Out 5-6".into());
        tr.mixer.inserts[0] = Some(preset("clap:test.delay", 300));
        let io = IoMap::for_device("test", "test", 2, 10);
        let run = |click: bool| {
            let _one = one_at_a_time();
            let target =
                RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: block as u32, out_channels: io.outputs, in_channels: 0 };
            let mut mix = MixEngine::realtime(target);
            let mut compiler = PlanCompiler::new(target, PlanLimits::default());
            compiler.set_io(Arc::new(io.clone()));
            let shared = s.clone();
            let mut maker = |spec: &InstanceSpec, _: SlotGen| make(spec, &shared);
            let mut plan = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
            assert_eq!(mix.adopt_plan(&mut plan), Adoption::Adopted);
            compiler.reclaim(plan);
            mix.metronome = click;
            mix.metronome_gain = if click { 1.0 } else { 0.0 };
            MixEngine::force_serial(true);
            let main = transit_mix::main_channels(&s);
            let width = main + transit_mix::plan_sinks(&s, &io, io.outputs).channels();
            let mut buf = vec![vec![0.0f32; block]; width];
            let mut out = vec![Vec::new(); width];
            let mut done = 0;
            while done < LEN {
                let n = (LEN - done).min(block);
                mix.render_active(done as i64, n, &mut buf);
                for (o, b) in out.iter_mut().zip(&buf) {
                    o.extend_from_slice(&b[..n]);
                }
                done += n;
            }
            assert_eq!(mix.status().capacity_exceeded, 0);
            (out, mix.latency, main)
        };
        let (with, latency, main) = run(true);
        let (without, _, _) = run(false);
        assert_eq!(latency, 300, "block {block}: the slow output sets the device latency");
        let diff: Vec<f32> = with[0].iter().zip(&without[0]).map(|(a, b)| a - b).collect();
        assert_eq!(onsets(&diff), beats_at(300), "block {block}: the click with the music");
        assert_eq!(impulses(&without[0]), beats_at(300), "block {block}: Main's dry track waits for the slow output");
        assert_eq!(impulses(&without[main]), beats_at(300), "block {block}: the slow output itself");
    }
}
