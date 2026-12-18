//! Fixtures for the latency-compensated automation tests (ADR 0058, amendment 2026-12-10, #614):
//! a pure delay insert with a declared latency (changeable through a shared handle), session
//! builders, and the two renders the maintainer's gate compares (P.17): live playback of an adopted
//! plan started at the range start, and the offline render.
//!
//! The delay stand-in duplicates `path_pdc.rs`'s `Delay` (fixed latency) and the tempo branch's
//! latent playback fixture (not on main when this was written); it adds a latency that a test can
//! change between blocks, for the latency-change cases.
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_audio_io::AudioBuffer;
use transit_dsp::Plugin;
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RUN_IN_SECONDS, RangeRender,
    RenderTarget, SlotGen, create_instance,
};
use transit_model::{
    AutoParam, AutomationLane, AutomationMode, AutomationPoint, Bus, BusId, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio,
    SourceId, TrackId, TrackKind,
};
use transit_time::Range;

pub const SR: u32 = 48_000;
/// Ring capacity of the variable delay: above every latency and block the tests use.
const CAP: usize = 1 << 18;

/// A pure delay that reports its delay as its latency. `n` is shared, so a test can change the
/// latency between blocks (the audio follows at the next sample, the readout at the next block).
pub struct Delay {
    n: Arc<AtomicUsize>,
    ring: Vec<Vec<f32>>,
    w: usize,
}

impl Delay {
    /// A delay of `n` samples in a ring of `cap` (more than any `n` it will be given).
    pub fn new(n: Arc<AtomicUsize>, ch: usize, cap: usize) -> Self {
        Delay { n, ring: vec![vec![0.0; cap.max(1)]; ch.max(2)], w: 0 }
    }
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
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
        let n = self.n.load(Ordering::Relaxed);
        if n == 0 {
            return;
        }
        let cap = self.ring.first().map_or(1, Vec::len);
        assert!(n < cap, "the delay holds {cap} samples");
        let w0 = self.w;
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(r) = self.ring.get_mut(c) else { continue };
            let mut w = w0;
            for x in ch.iter_mut().take(frames) {
                r[w] = *x;
                *x = r[(w + cap - n) % cap];
                w = (w + 1) % cap;
            }
        }
        self.w = (w0 + frames) % cap;
    }
    fn latency(&self) -> usize {
        self.n.load(Ordering::Relaxed)
    }
}

/// An insert the factory replaces with a [`Delay`] of `n` samples.
pub fn delay(n: usize) -> Insert {
    let mut i = Insert::new("gain");
    i.preset = format!("delay:{n}");
    i
}

/// An insert the factory replaces with a [`Delay`] whose latency is the rig's shared handle.
pub fn shared_delay() -> Insert {
    let mut i = Insert::new("gain");
    i.preset = "delay:shared".into();
    i
}

/// The plug-in for one slot: the delay stand-ins by preset, built-ins otherwise. `shared` is the
/// latency of every `delay:shared` insert.
pub fn instance(s: &Session, spec: &InstanceSpec, shared: &Arc<AtomicUsize>) -> Option<NewInstance> {
    let t = s.track(spec.track)?;
    let ins = if spec.slot == transit_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(spec.slot)?.as_ref() };
    let preset = ins.map(|i| i.preset.as_str()).unwrap_or("");
    if preset == "delay:shared" {
        return Some(NewInstance { plugin: Box::new(Delay::new(Arc::clone(shared), spec.ch, CAP)), refused_state: false });
    }
    if let Some(n) = preset.strip_prefix("delay:") {
        let n: usize = n.parse().unwrap();
        return Some(NewInstance { plugin: Box::new(Delay::new(Arc::new(AtomicUsize::new(n)), spec.ch, n + 1)), refused_state: false });
    }
    create_instance(&spec.id, spec.state.as_deref(), SR as f32, 1024, spec.ch)
}

pub fn session(compensation: bool) -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = compensation;
    s.edit.click = false;
    s
}

/// A stereo audio track playing `data` on both channels from timeline 0, hard-panned so the main
/// mix carries it unscaled, reading its automation.
pub fn audio_track(s: &mut Session, name: &str, data: &[f32]) -> TrackId {
    let src = SourceId(s.next_id + 10_000);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![data.to_vec(), data.to_vec()] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let cid = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, name, src, 0, 0, data.len() as i64));
    tr.mixer.pan = vec![-1.0, 1.0];
    tr.mixer.automation_mode = AutomationMode::Read;
    t
}

/// Dense, changing audio (every sample distinct in sign pattern and size), `len` samples.
pub fn dense(len: usize, seed: usize) -> Vec<f32> {
    (0..len).map(|i| (((i * 17 + seed * 31) % 127) as f32 - 63.0) / 1024.0).collect()
}

/// An impulse of `level` every `every` samples from `first`, `len` samples.
pub fn impulses(len: usize, first: usize, every: usize, level: f32) -> Vec<f32> {
    (0..len).map(|i| if i >= first && (i - first).is_multiple_of(every) { level } else { 0.0 }).collect()
}

pub fn bus(s: &mut Session, name: &str) -> BusId {
    let id = BusId(s.alloc());
    s.busses.push(Bus { id, name: name.into(), format: ChannelFormat::Stereo });
    id
}

/// An aux (or a group, `kind` Folder) reading `input`, carrying `inserts`, out to the main mix.
pub fn summing(s: &mut Session, kind: TrackKind, name: &str, input: BusId, inserts: Vec<Insert>) -> TrackId {
    let a = s.add_track(kind, ChannelFormat::Stereo, Some(name));
    let t = s.track_mut(a).unwrap();
    t.mixer.input = Route::Bus(input);
    t.mixer.output = Route::Main;
    t.mixer.pan = vec![-1.0, 1.0];
    t.mixer.automation_mode = AutomationMode::Read;
    for (i, ins) in inserts.into_iter().enumerate() {
        t.mixer.inserts[i] = Some(ins);
    }
    a
}

pub fn send(to: BusId) -> Option<SendSlot> {
    Some(SendSlot { target: Route::Bus(to), level_db: 0.0, pan: 0.0, mute: false, pre_fader: false, follow_main_pan: true, surround: None })
}

pub fn lane(param: AutoParam, points: &[(i64, f32)]) -> AutomationLane {
    let mut l = AutomationLane::new(param);
    l.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
    l
}

/// The trim lane's parameter.
pub fn trim() -> AutoParam {
    AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }
}

pub fn target(block: usize) -> RenderTarget {
    RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: block as u32, out_channels: 0, in_channels: 0 }
}

/// A realtime engine for `s` at `block`, its plan adopted (serial: the tests' seams and fakes run
/// on the calling thread).
pub fn engine(s: &Session, block: usize, shared: &Arc<AtomicUsize>) -> (MixEngine, PlanCompiler) {
    MixEngine::force_serial(true);
    let mut mix = MixEngine::realtime(target(block));
    let mut compiler = PlanCompiler::new(target(block), PlanLimits::default());
    let mut make = |spec: &InstanceSpec, _: SlotGen| instance(s, spec, shared);
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
    (mix, compiler)
}

/// The offline render's run-in, as live play from a stop at `pos` has it: the transport stopped
/// for [`RUN_IN_SECONDS`] in blocks of the engine's largest block, every insert processing.
pub fn run_in(mix: &mut MixEngine, pos: i64, channels: usize) {
    let block = mix.max_block();
    let mut out = vec![vec![0.0f32; block]; channels];
    let total = SR as usize * RUN_IN_SECONDS as usize;
    mix.monitor_only = true;
    mix.no_suspend = true;
    let mut done = 0;
    while done < total {
        let n = block.min(total - done);
        mix.render_active(pos, n, &mut out);
        done += n;
    }
    mix.monitor_only = false;
    mix.no_suspend = false;
}

/// Live playback of `s` over `range` in blocks of `block`, started from a stop at the range start:
/// the main mix with its latency removed (index 0 is the range start), the latency settled. Each
/// output sample at render position `p` is the timeline position `p - latency`.
pub fn live(s: &Session, range: Range, block: usize, shared: &Arc<AtomicUsize>) -> Vec<Vec<f32>> {
    let (mut mix, _compiler) = engine(s, block, shared);
    let ch = transit_mix::main_channels(s);
    run_in(&mut mix, range.start, ch);
    let len = usize::try_from(range.len()).unwrap();
    let mut aligned = vec![vec![0.0f32; len]; ch];
    let mut out = vec![vec![0.0f32; block]; ch];
    let mut pos = range.start;
    loop {
        mix.render_active(pos, block, &mut out);
        let latency = mix.latency as i64;
        for i in 0..block {
            let at = pos + i as i64 - latency - range.start;
            if let Ok(at) = usize::try_from(at)
                && at < len
            {
                for (a, c) in aligned.iter_mut().zip(&out) {
                    a[at] = c[i];
                }
            }
        }
        pos += block as i64;
        if pos - latency >= range.end {
            break;
        }
    }
    aligned
}

/// The offline render of `s` over `range` at `block` (the bounce path, [`RangeRender`]).
pub fn offline(s: &Session, range: Range, block: usize, shared: &Arc<AtomicUsize>) -> Vec<Vec<f32>> {
    let mut make = |spec: &InstanceSpec, _: SlotGen| instance(s, spec, shared);
    let mut render = RangeRender::with_factory(s, range, block, &mut make).unwrap();
    let ch = transit_mix::main_channels(s);
    let mut out = vec![Vec::new(); ch];
    while let Some((chunk, n)) = render.next_block() {
        for (o, c) in out.iter_mut().zip(chunk) {
            o.extend_from_slice(&c[..n]);
        }
    }
    out
}

/// The first sample at which `a` and `b` differ bit for bit, with its channel.
pub fn first_difference(a: &[Vec<f32>], b: &[Vec<f32>]) -> Option<(usize, usize, f32, f32)> {
    assert_eq!(a.len(), b.len(), "channels");
    for (c, (x, y)) in a.iter().zip(b).enumerate() {
        assert_eq!(x.len(), y.len(), "channel {c}: lengths");
        if let Some(i) = x.iter().zip(y).position(|(p, q)| p.to_bits() != q.to_bits()) {
            return Some((c, i, x[i], y[i]));
        }
    }
    None
}
