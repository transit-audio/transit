//! The oracle validated against execution (#614 design j.1, "Validated against execution"): on
//! decodable fixtures (each Main sample carries at most one application; ramp material whose
//! value names its source position exactly; pure delays standing in for latent inserts) the real
//! engine's rendered Main output, decoded back to source positions, must equal the model's tags
//! at every output ordinal: the tag `r` the model puts at output ordinal `q` names the source
//! position `k = r - Δ(r)` the engine played there, and where the model puts no tag the engine
//! plays silence. The decoding uses the material only (its value at position `p` is
//! `(p + 1) / 2^20`, exact in `f32`), never the writer or anything of the implementation.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::tests::PlanRig;
use crate::{Arc, Plugin, Session};
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Insert, Route, SendSlot, SourceAudio, SourceId, TrackId, TrackKind};

const BLOCK: usize = 512;
const SCALE: f32 = 1_048_576.0;

/// A pure delay of `n` samples that reports `n` as its latency (a latent insert whose latency is
/// exactly what it does to the samples).
struct Delay {
    n: usize,
    ring: Vec<Vec<f32>>,
    at: usize,
}

impl Delay {
    /// The fixture hands the instance over unprepared, so its storage is made here.
    fn boxed(n: usize) -> Box<dyn Plugin> {
        Box::new(Delay { n, ring: vec![vec![0.0; n.max(1)]; 8], at: 0 })
    }
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {
        self.reset();
    }
    fn reset(&mut self) {
        self.ring.iter_mut().for_each(|r| r.fill(0.0));
        self.at = 0;
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if self.n == 0 {
            return;
        }
        for i in 0..frames {
            for (c, ch) in io.iter_mut().enumerate() {
                let (Some(r), Some(x)) = (self.ring.get_mut(c), ch.get_mut(i)) else { continue };
                std::mem::swap(&mut r[self.at], x);
            }
            self.at = (self.at + 1) % self.n;
        }
    }
    fn latency(&self) -> usize {
        self.n
    }
}

/// A fixture's session under construction and its fakes.
pub(super) struct Fixture {
    pub(super) s: Session,
    pub(super) fakes: Vec<(TrackId, usize, Box<dyn Plugin>)>,
}

impl Fixture {
    pub(super) fn new(compensation: bool, frames: usize) -> Fixture {
        let mut s = Session::default();
        s.edit.click = false;
        s.edit.delay_compensation = compensation;
        let ramp: Vec<f32> = (0..frames).map(|p| (p + 1) as f32 / SCALE).collect();
        s.pool.insert(SourceId(931), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
        Fixture { s, fakes: Vec::new() }
    }

    /// A mono track panned hard left; with `ramp`, it plays the ramp from position 0.
    pub(super) fn track(&mut self, kind: TrackKind, ramp: bool, frames: usize) -> TrackId {
        let t = self.s.add_track(kind, ChannelFormat::Mono, None);
        let id = self.s.new_clip_id();
        let tr = self.s.track_mut(t).unwrap();
        tr.mixer.pan = vec![-1.0];
        if ramp {
            tr.playlist_mut().unwrap().clips.push(transit_model::Clip::audio(id, "ramp", SourceId(931), 0, 0, frames as i64));
        }
        t
    }

    /// A pure delay of `n` samples in track `t`'s first insert slot.
    pub(super) fn delay(&mut self, t: TrackId, n: usize) {
        self.s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        self.fakes.push((t, 0, Delay::boxed(n)));
    }

    /// Renders `blocks` blocks from position 0: Main's left channel per render ordinal.
    fn render(self, blocks: usize) -> Vec<f32> {
        self.render_muting(blocks, None, &[])
    }

    /// [`Self::render`], with track `t`'s hand mute switched at block starts: `(render ordinal,
    /// muted)`, each published (a session-only change, the instances kept) before that block.
    fn render_muting(self, blocks: usize, t: Option<TrackId>, hand: &[(i64, bool)]) -> Vec<f32> {
        assert!(hand.iter().all(|e| e.0 % BLOCK as i64 == 0), "hand moves at block starts");
        self.render_with(BLOCK, blocks, |_, s, pos| match (t, hand.iter().find(|e| e.0 == pos)) {
            (Some(t), Some(&(_, muted))) => {
                s.track_mut(t).unwrap().mixer.mute = muted;
                true
            }
            _ => false,
        })
    }

    /// Renders blocks of the given sizes (each at most `max`) from position 0: Main's left channel
    /// per render ordinal. Before each block `before(rig, pos)` runs.
    pub(super) fn render_sizes(self, max: usize, sizes: &[usize], mut before: impl FnMut(&mut PlanRig, i64)) -> Vec<f32> {
        let mut rig = PlanRig::new(max);
        rig.fakes = self.fakes;
        rig.publish(&self.s);
        let mut out = Vec::new();
        let mut pos = 0i64;
        for &n in sizes {
            before(&mut rig, pos);
            let mut buf = vec![vec![0.0f32; n]; rig.eng.main_channels().max(2)];
            rig.eng.render_active(pos, n, &mut buf);
            out.extend_from_slice(&buf[0]);
            pos += n as i64;
        }
        out
    }

    /// Renders `blocks` blocks of `block` frames from position 0: Main's left channel per render
    /// ordinal. Before each block `before(rig, session, pos)` runs; when it returns true the
    /// session it changed is published there.
    fn render_with(self, block: usize, blocks: usize, mut before: impl FnMut(&mut PlanRig, &mut Session, i64) -> bool) -> Vec<f32> {
        let mut rig = PlanRig::new(block);
        rig.fakes = self.fakes;
        let mut s = self.s;
        rig.publish(&s);
        let mut out = Vec::new();
        for b in 0..blocks {
            let pos = (b * block) as i64;
            if before(&mut rig, &mut s, pos) {
                rig.publish(&s);
            }
            out.extend_from_slice(&rig.render(pos)[0]);
        }
        out
    }
}

/// Compares the engine's Main output with the model's tags at every output ordinal: the number of
/// samples that carried one application (decoded and equal). The path's constant gain (pan laws)
/// is measured from the engine alone: the step between its first two consecutive nonzero samples
/// is one material step.
fn compare(engine: &[f32], s: &Scenario) -> usize {
    let first = engine.iter().position(|&v| v != 0.0).expect("the engine plays the material");
    let gain = f64::from(engine[first + 1] - engine[first]) * f64::from(SCALE);
    assert!(gain > 0.1, "a material step at {first}: {gain}");
    let apps = run(s);
    let mut at: Vec<Vec<&App>> = vec![Vec::new(); engine.len()];
    for a in &apps {
        for &(to, q) in &a.reached {
            if to == To::Main && (q as usize) < engine.len() {
                at[q as usize].push(a);
            }
        }
    }
    let mut decoded = 0;
    for (q, (&v, tags)) in engine.iter().zip(&at).enumerate() {
        match tags.as_slice() {
            [] => assert_eq!(v, 0.0, "output ordinal {q}: the model carries nothing, the engine plays {v}"),
            [a] if a.k < 0 => assert_eq!(v, 0.0, "output ordinal {q}: application {} reads before the material", a.r),
            [a] => {
                let p = f64::from(v) * f64::from(SCALE) / gain - 1.0;
                assert!((p - p.round()).abs() < 0.01, "output ordinal {q}: {v} is not a material value ({p})");
                let p = p.round() as i64;
                assert_eq!(p, a.k, "output ordinal {q}: the engine played position {p}, the model application {} (k {})", a.r, a.k);
                decoded += 1;
            }
            _ => {}
        }
    }
    decoded
}

/// Delay compensation off, the writing fader 100 samples behind its material (an insert), its
/// output into Main: each output ordinal plays the material of the application rendered there.
#[test]
fn the_model_matches_the_engine_on_a_direct_main_path() {
    let mut f = Fixture::new(false, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    f.delay(t, 100);
    let engine = f.render(8);
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, 0)])], 4_096, 4_096);
    s.delta = vec![(0, 100)];
    assert_eq!(compare(&engine, &s), 4_096 - 100);
}

/// Compensation on: another track's 960-sample insert sets the plan's compensation, so the writing
/// fader's output edge into Main is delayed 960 - 100 samples.
#[test]
fn the_model_matches_the_engine_on_a_compensated_main_path() {
    let mut f = Fixture::new(true, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    f.delay(t, 100);
    let held = f.track(TrackKind::Audio, false, 8_000);
    f.delay(held, 960);
    let engine = f.render(8);
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Main, 860)])], 4_096, 4_096);
    s.delta = vec![(0, 100)];
    assert_eq!(compare(&engine, &s), 4_096 - 960);
}

/// Compensation off: the writer's output into a bus read by an aux holding a 300-sample insert,
/// whose output reaches Main: the aux's latency is the path's delay.
#[test]
fn the_model_matches_the_engine_through_a_latent_aux() {
    let mut f = Fixture::new(false, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    let bus = f.s.add_bus("b", ChannelFormat::Mono);
    f.s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    let aux = f.track(TrackKind::Aux, false, 8_000);
    f.s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    f.delay(aux, 300);
    let engine = f.render(8);
    let s =
        Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), Node::new(Some(0), 300, vec![Edge::out(To::Main, 0)])], 4_096, 4_096);
    assert_eq!(compare(&engine, &s), 4_096 - 300);
}

/// Compensation on, the writer reaching Main only through a post-fader send (its output goes
/// nowhere) into a bus read by a 300-sample aux; another track's 960 sets Main's arrival, so the
/// aux's output edge waits 660.
#[test]
fn the_model_matches_the_engine_through_a_post_fader_send() {
    let mut f = Fixture::new(true, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    let bus = f.s.add_bus("b", ChannelFormat::Mono);
    {
        let m = &mut f.s.track_mut(t).unwrap().mixer;
        m.output = Route::None;
        let mut send = SendSlot::new(Route::Bus(bus));
        send.level_db = 0.0;
        m.sends = vec![Some(send)];
    }
    let aux = f.track(TrackKind::Aux, false, 8_000);
    f.s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    f.delay(aux, 300);
    let held = f.track(TrackKind::Audio, false, 8_000);
    f.delay(held, 960);
    let engine = f.render(8);
    let s = Scenario::new(
        vec![Node::new(None, 0, vec![Edge::send(To::Bus(0), 0, false)]), Node::new(Some(0), 300, vec![Edge::out(To::Main, 660)])],
        4_096,
        4_096,
    );
    assert_eq!(compare(&engine, &s), 4_096 - 960);
}

/// The Mute stage's switch ramp at 48 kHz (5 ms, ADR 0058 decision 9), the fixtures' own figure.
const SWITCH: i64 = 240;
/// How far a gate table reaches beyond the applications rendered, each way.
const OFF: i64 = 3_000;

/// What drives a writing track's Mute stage in a gate fixture: its hand mute, switched at block
/// starts (`(render ordinal, muted)`), or its Mute lane in Read mode (`(position, muted)` steps).
#[derive(Clone, Copy, Debug)]
enum Drive {
    Hand(&'static [(i64, bool)]),
    Lane(&'static [(i64, bool)]),
}

/// The gate value each application `r` of the fader's gate stage applies (index `r + OFF`), as the
/// stage's definition gives it, never read from the engine: a hand counter steps once per sample
/// toward 0 (muted) or [`SWITCH`] (open) before the sample uses it; a lane gate counts the audible
/// positions in `[k - SWITCH + 1, k]` at the stage's read `k = r - Δ`.
fn gate_table(drive: Drive, delta: i64, len: i64) -> Vec<f64> {
    let muted = |steps: &[(i64, bool)], x: i64| steps.iter().rev().find(|m| m.0 <= x).is_some_and(|m| m.1);
    match drive {
        Drive::Hand(moves) => {
            let mut h = SWITCH;
            (-OFF..len + OFF)
                .map(|n| {
                    h += ((if muted(moves, n) { 0 } else { SWITCH }) - h).signum();
                    h as f64 / SWITCH as f64
                })
                .collect()
        }
        Drive::Lane(steps) => {
            let audible: Vec<i64> = (-OFF - SWITCH - delta..len + OFF).map(|x| i64::from(!muted(steps, x))).collect();
            let at = |x: i64| audible[(x + OFF + SWITCH + delta) as usize];
            (-OFF..len + OFF).map(|r| ((r - delta - SWITCH + 1)..=r - delta).map(at).sum::<i64>() as f64 / SWITCH as f64).collect()
        }
    }
}

/// A gate fixture's rendered Main output read against the oracle: the oracle's one application at
/// each output ordinal (`app`), the material position the engine plays there (`q - lag`, ramp
/// material) and the path's constant gain, measured from the engine alone (the step between its
/// first two nonzero samples, which the fixture keeps open).
struct Gated {
    y: Vec<f32>,
    app: Vec<Option<i64>>,
    lag: i64,
    gain: f64,
}

impl Gated {
    fn new(engine: Vec<f32>, s: &Scenario, lag: i64) -> Gated {
        let first = engine.iter().position(|&v| v != 0.0).expect("the engine plays the material");
        let gain = f64::from(engine[first + 1] - engine[first]) * f64::from(SCALE);
        assert!(gain > 0.1, "a material step at {first}: {gain}");
        assert_eq!(first as i64, lag, "the material's first sample");
        let mut app = vec![None; engine.len()];
        for a in run(s) {
            for &(to, q) in &a.reached {
                if to == To::Main && (q as usize) < engine.len() {
                    assert!(app[q as usize].replace(a.r).is_none(), "output ordinal {q}: one application");
                }
            }
        }
        Gated { y: engine, app, lag, gain }
    }

    /// The first output ordinal where the engine is not the material at `q - lag` gated by the
    /// value of application `app(q) + o` (`None`: every sample agrees). Where the oracle carries no
    /// application, the engine must be silent.
    fn first_miss(&self, gate: &[f64], o: i64) -> Option<usize> {
        (0..self.y.len()).find(|&q| {
            let m = q as i64 - self.lag;
            let want = match self.app[q] {
                Some(r) if m >= 0 => self.gain * (m + 1) as f64 / f64::from(SCALE) * gate[(r + o + OFF) as usize],
                _ => 0.0,
            };
            let y = f64::from(self.y[q]);
            if want == 0.0 { y != 0.0 } else { (y - want).abs() > 1e-5 * want }
        })
    }

    /// Every offset `o` in `-1500..=1500` applications for which the whole output agrees.
    fn offsets(&self, gate: &[f64]) -> Vec<i64> {
        (-1_500..=1_500).filter(|&o| self.first_miss(gate, o).is_none()).collect()
    }
}

/// The writing track's strip offset in the pre-fader-send fixture (its 480-sample insert).
const STRIP: i64 = 480;
/// The silent track's insert, which sets the cue bus's and Main's arrival.
const PAD: i64 = 1_200;
const HAND: &[(i64, bool)] = &[(1_536, true), (2_560, false), (3_584, true), (4_096, false)];
const LANE: &[(i64, bool)] = &[(1_300, true), (1_700, false), (2_450, true), (2_533, false), (3_100, true), (4_000, false)];

/// The pre-fader-send fixture (review of #614 paths, before the pivot): delay compensation on; the
/// writing track plays ramp material through a 480-sample insert (its strip offset `Δ = 480`); a
/// silent track with a 1,200-sample insert feeds the cue bus, so the bus waits 1,200 and the
/// writer's edges into it wait 720 (a send delay apart from the strip offset); an aux reads the cue
/// bus onto Main (its edge waits 0). With `pre` the writer reaches Main only through a pre-fader
/// send at 0 dB into the cue bus (the send's strip gate, applied after the send's delayed read),
/// else only through its output (the fader's gate; its edge waits 1,200 - 480). Either way Main
/// plays material position `q - 1,200` at output ordinal `q`. Mute is driven by `drive`.
/// Returns the rendered Main output and the oracle's scenario of the gate stage.
fn pre_send_fixture(pre: bool, drive: Drive) -> (Vec<f32>, Scenario) {
    let mut f = Fixture::new(true, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    f.delay(t, STRIP as usize);
    let bus = f.s.add_bus("cue", ChannelFormat::Mono);
    let pad = f.track(TrackKind::Audio, false, 8_000);
    f.delay(pad, PAD as usize);
    f.s.track_mut(pad).unwrap().mixer.output = Route::Bus(bus);
    let aux = f.track(TrackKind::Aux, false, 8_000);
    f.s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    if pre {
        let m = &mut f.s.track_mut(t).unwrap().mixer;
        m.output = Route::None;
        m.sends = vec![Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(bus)) })];
    }
    if let Drive::Lane(steps) = drive {
        let mut points = vec![(0, 0.0)];
        points.extend(steps.iter().map(|&(at, m)| (at, if m { 1.0 } else { 0.0 })));
        f.s.track_mut(t).unwrap().automation.push(crate::fader_tests::lane(transit_model::AutoParam::Mute, &points));
    }
    let hand = if let Drive::Hand(moves) = drive { moves } else { &[] };
    let engine = f.render_muting(12, Some(t), hand);
    let nodes = if pre {
        vec![Node::new(None, 0, vec![Edge::send(To::Bus(0), PAD - STRIP, true)]), Node::new(Some(0), 0, vec![Edge::out(To::Main, 0)])]
    } else {
        vec![Node::new(None, 0, vec![Edge::out(To::Main, PAD - STRIP)])]
    };
    let len = engine.len() as i64;
    let mut s = Scenario::new(nodes, len, len);
    s.stage = Stage::Gate;
    s.delta = vec![(0, STRIP)];
    (engine, s)
}

/// Which application's value gates each output sample on the pre-fader send, against the fader,
/// with a strip offset of 480 and a send delay of 720 (review of #614 paths: "establish with an engine fixture whether the
/// pre-fader send's Mute gate reads the same application as the fader when the strip offset is
/// nonzero"). Each of the four renders is compared with the oracle at every output ordinal (the
/// material and the gate value), and the offsets (in applications) at which the whole output
/// agrees are measured by search:
/// - the hand mute (what a pass writes): the fader's gate and the send's strip gate both apply the
///   application in force at their own render sample, offset 0, as the oracle tags them (the
///   send's after its delayed read: a gate applied before the 720-sample delay would be -720);
/// - the Mute lane in Read mode (replay of a written lane): the fader's gate reads application
///   `r`'s value at `r - Δ` (offset 0), but the send's strip gate reads the lane at the render
///   position, the value application `n + 480` applies: offset `Δ` = 480, the documented limit
///   "replays early by the strip offset through that send" (design b.2, l.1 item 6).
#[test]
fn the_pre_fader_sends_mute_gate_reads_the_hand_at_r_and_the_lane_early_by_the_strip_offset() {
    let mut found = Vec::new();
    for (pre, drive) in [(false, Drive::Hand(HAND)), (true, Drive::Hand(HAND)), (false, Drive::Lane(LANE)), (true, Drive::Lane(LANE))] {
        let (engine, s) = pre_send_fixture(pre, drive);
        let gated = Gated::new(engine, &s, PAD);
        let gate = gate_table(drive, STRIP, s.len);
        if !pre {
            let apps = run(&s);
            assert!((PAD..s.len).all(|q| gated.app[q as usize].is_some_and(|r| apps[r as usize].k == q - PAD)), "the fader's k is the material");
        }
        found.push((pre, gated.offsets(&gate), gated.first_miss(&gate, 0)));
    }
    let (fader_hand, send_hand, fader_lane, send_lane) = (&found[0], &found[1], &found[2], &found[3]);
    assert_eq!(*fader_hand, (false, vec![0], None), "the fader's gate: the hand application at its render sample");
    assert_eq!(*send_hand, (true, vec![0], None), "the pre-fader send's strip gate: the same hand application as the fader");
    assert_eq!(*fader_lane, (false, vec![0], None), "the fader's gate reads the lane at k = r - Δ");
    assert_eq!(send_lane.1, vec![STRIP], "the send's strip gate reads the lane Δ = 480 applications early");
    assert_eq!(
        send_lane.2,
        Some(1_300),
        "the first output ordinal the oracle's application would get wrong: the lane's first mute, read at the render position"
    );
}

/// The writing track's strip offset in the post-fader fixture (its 300-sample insert), the aux's
/// insert and the silent track's that sets the bus's arrival.
const POST_STRIP: i64 = 300;
const POST_AUX: i64 = 200;
const POST_PAD: i64 = 900;

/// The gate stage on an ordinary post-fader path: delay compensation on; the writing track plays
/// ramp material through a 300-sample insert (`Δ = 300`) and reaches Main only through a
/// post-fader send at 0 dB into a bus that a silent 900-sample track also feeds (the send waits
/// 600); an aux with a 200-sample insert reads the bus onto Main (its edge waits 0). Main plays
/// material position `q - 1,100` at output ordinal `q`. Mute is driven by `drive`. Returns the
/// rendered Main output and the oracle's scenario of the gate stage.
fn post_send_fixture(drive: Drive) -> (Vec<f32>, Scenario) {
    let mut f = Fixture::new(true, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    f.delay(t, POST_STRIP as usize);
    let bus = f.s.add_bus("b", ChannelFormat::Mono);
    {
        let m = &mut f.s.track_mut(t).unwrap().mixer;
        m.output = Route::None;
        m.sends = vec![Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(bus)) })];
    }
    let pad = f.track(TrackKind::Audio, false, 8_000);
    f.delay(pad, POST_PAD as usize);
    f.s.track_mut(pad).unwrap().mixer.output = Route::Bus(bus);
    let aux = f.track(TrackKind::Aux, false, 8_000);
    f.s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    f.delay(aux, POST_AUX as usize);
    if let Drive::Lane(steps) = drive {
        let mut points = vec![(0, 0.0)];
        points.extend(steps.iter().map(|&(at, m)| (at, if m { 1.0 } else { 0.0 })));
        f.s.track_mut(t).unwrap().automation.push(crate::fader_tests::lane(transit_model::AutoParam::Mute, &points));
    }
    let hand = if let Drive::Hand(moves) = drive { moves } else { &[] };
    let engine = f.render_muting(12, Some(t), hand);
    let nodes = vec![
        Node::new(None, 0, vec![Edge::send(To::Bus(0), POST_PAD - POST_STRIP, false)]),
        Node::new(Some(0), POST_AUX, vec![Edge::out(To::Main, 0)]),
    ];
    let len = engine.len() as i64;
    let mut s = Scenario::new(nodes, len, len);
    s.stage = Stage::Gate;
    s.delta = vec![(0, POST_STRIP)];
    (engine, s)
}

/// The gate stage (Mute) on an ordinary post-fader path, apart from the fader's Volume and Trim
/// stage (review of #614 paths, before the pivot: no engine fixture covered the gate stage): the
/// fader's gate multiplies the fader, so the gate's application `r` rides the post-fader line with
/// the material it gates, through the send's 600-sample delay and the aux's 200-sample insert. At
/// every output ordinal the engine plays the material of the oracle's application (`k = r - Δ`)
/// gated by that same application's value, for the hand mute and for the Mute lane: the only
/// offset at which the whole output agrees is 0. The oracle tags the gate stage on this path
/// exactly as the fader stage.
#[test]
fn the_gate_stage_on_a_post_fader_path_is_the_application_that_rides_its_material() {
    for drive in [Drive::Hand(HAND), Drive::Lane(LANE)] {
        let (engine, s) = post_send_fixture(drive);
        let lag = POST_PAD + POST_AUX;
        let gated = Gated::new(engine, &s, lag);
        let apps = run(&s);
        assert!(
            (lag..s.len).all(|q| gated.app[q as usize].is_some_and(|r| apps[r as usize].k == q - lag)),
            "{drive:?}: the gate's k is the material"
        );
        let gate = gate_table(drive, POST_STRIP, s.len);
        assert_eq!((gated.offsets(&gate), gated.first_miss(&gate, 0)), (vec![0], None), "{drive:?}");
        let mut fader = s.clone();
        fader.stage = Stage::Fader;
        assert_eq!(run(&fader), apps, "{drive:?}: on a post-fader path the gate stage's applications travel as the fader stage's");
    }
}

/// The block of the crossfade, idle and freeze fixtures: not a divisor of the crossfade's 256
/// samples, so a crossfade ends inside a block.
const XBLOCK: usize = 96;

/// Compares the engine's Main output with the oracle's tags at every output ordinal, crossfades
/// included: where the oracle carries no application, silence; one, the material of its `k`; two
/// (a crossfade carrying both taps), the mix of both materials whose weight on the tap the
/// crossfade goes to is `j / XFADE` at the crossfade's `j`-th two-tap sample (the oracle's sample
/// of done 0 carries the old tap alone; a crossfade interrupted by a freeze goes on counting where
/// it stopped; the tap the crossfade leaves is the one that sample carries). Material values are
/// predicted from the path's constant gain, measured from the engine at its first two nonzero samples (one
/// application each). Returns the number of output ordinals with no, one and two applications.
pub(super) fn compare_every(engine: &[f32], s: &Scenario) -> [usize; 3] {
    let first = engine.iter().position(|&v| v != 0.0).expect("the engine plays the material");
    let gain = f64::from(engine[first + 1] - engine[first]) * f64::from(SCALE);
    assert!(gain > 0.1, "a material step at {first}: {gain}");
    let material = |k: i64| if k < 0 { 0.0 } else { gain * (k + 1) as f64 / f64::from(SCALE) };
    let apps = run(s);
    let mut at: Vec<Vec<&App>> = vec![Vec::new(); engine.len()];
    for a in &apps {
        for &(to, q) in &a.reached {
            if to == To::Main && (q as usize) < engine.len() {
                at[q as usize].push(a);
            }
        }
    }
    let mut seen = [0usize; 3];
    // The crossfade in progress: whether the tap it goes to carries the later application (fixed
    // at its first two-tap sample from the sample before, which carries the old tap alone; a
    // freeze delays both taps alike, so the order holds) and the two-tap samples it has carried.
    let (mut later, mut j) = (None::<bool>, 0usize);
    for q in 0..engine.len() {
        let y = f64::from(engine[q]);
        match at[q].as_slice() {
            [] => assert_eq!(y, 0.0, "output ordinal {q}: the oracle carries nothing, the engine plays {y}"),
            [a] => {
                later = None;
                let want = material(a.k);
                assert!(
                    (y - want).abs() <= 1e-5 * want,
                    "output ordinal {q}: the engine plays {y}, the oracle application {} (k {}) {want}",
                    a.r,
                    a.k
                );
            }
            [a, b] => {
                let goes_later = *later.get_or_insert_with(|| {
                    let [prev] = at[q - 1].as_slice() else { panic!("output ordinal {q}: a crossfade starts after a one-tap sample") };
                    let old_delay = q as i64 - 1 - prev.r;
                    let old = if q as i64 - a.r == old_delay { a } else { b };
                    assert_eq!(q as i64 - old.r, old_delay, "output ordinal {q}: one of the two taps is the one the crossfade leaves");
                    old.r < a.r.max(b.r)
                });
                j = if j > 0 && at[q - 1].len() != 1 { j + 1 } else { 1 };
                let (new, old) = if (a.r > b.r) == goes_later { (a, b) } else { (b, a) };
                let (mn, mo) = (material(new.k), material(old.k));
                assert!((mn - mo).abs() > 1e-9, "output ordinal {q}: two different materials");
                let weight = (y - mo) / (mn - mo);
                assert!(
                    (weight - j as f64 / XFADE as f64).abs() <= 1e-4,
                    "output ordinal {q}: the crossfade's weight on application {} is {weight}, the oracle's two-tap sample {j} of the crossfade",
                    new.r
                );
            }
            more => panic!("output ordinal {q}: {} applications", more.len()),
        }
        seen[at[q].len().min(2)] += 1;
    }
    seen
}

/// A crossfade or idle fixture: delay compensation on; the writing track (no insert, `Δ = 0`)
/// plays ramp material onto Main; a silent track holding a latent insert reports `moves`'
/// figures (each set before the block starting at its render ordinal), so Main's arrival, and the
/// writer's output edge, follow them. Renders `blocks` blocks of [`XBLOCK`]. Returns the rendered
/// Main output and the oracle's scenario (the edge's delay scheduled at the same ordinals, the
/// render's block).
fn moving_fixture(moves: &[(i64, usize)], blocks: usize) -> (Vec<f32>, Scenario) {
    let mut f = Fixture::new(true, 8_000);
    f.track(TrackKind::Audio, true, 8_000);
    let pad = f.track(TrackKind::Audio, false, 8_000);
    let figure = Arc::new(std::sync::atomic::AtomicUsize::new(moves[0].1));
    f.s.track_mut(pad).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    f.fakes.push((pad, 0, Box::new(crate::heard_tests::Latent(Arc::clone(&figure)))));
    let engine = f.render_with(XBLOCK, blocks, |_, _, pos| {
        if let Some(&(_, n)) = moves.iter().find(|m| m.0 == pos) {
            figure.store(n, std::sync::atomic::Ordering::Relaxed);
        }
        false
    });
    let mut out = Edge::out(To::Main, 0);
    out.delay = moves.iter().map(|&(at, n)| (at, n as i64)).collect();
    let len = engine.len() as i64;
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![out])], len, len);
    s.blocks = Blocks::Every(XBLOCK as i64);
    (engine, s)
}

/// The render ordinal each block of `sizes` starts at.
pub(super) fn starts_of(sizes: &[usize]) -> Vec<i64> {
    sizes
        .iter()
        .scan(0i64, |p, &n| {
            let at = *p;
            *p += n as i64;
            Some(at)
        })
        .collect()
}

/// Irregular blocks (review of #614 paths, step 4.0: the engine's sub-blocks are not a constant
/// period, so the oracle takes a schedule of block starts): the crossfade fixture of
/// [`a_crossfade_starts_at_a_block_start_and_carries_both_taps`] rendered in blocks of 96, 17,
/// 200, 64, 128, 256, 33 and 160 samples in turn. The writer's edge waits 960, falls to 300 at the
/// first block start at or after 1,900 and is asked for 700 at the next block start, while that
/// crossfade runs. Both crossfades start at block starts of the irregular schedule (the second at
/// the first start after the first ended), and at every output ordinal the engine plays what the
/// oracle carries there.
/// Negative control: the oracle given a regular 96-sample schedule disagrees with the engine.
#[test]
fn a_crossfade_starts_at_an_irregular_block_start() {
    let sizes: Vec<usize> = [96, 17, 200, 64, 128, 256, 33, 160].iter().copied().cycle().take(40).collect();
    let starts = starts_of(&sizes);
    let i = starts.iter().position(|&a| a >= 1_900).unwrap();
    let moves = [(0, 960usize), (starts[i], 300), (starts[i + 1], 700)];
    let mut f = Fixture::new(true, 8_000);
    f.track(TrackKind::Audio, true, 8_000);
    let pad = f.track(TrackKind::Audio, false, 8_000);
    let figure = Arc::new(std::sync::atomic::AtomicUsize::new(960));
    f.s.track_mut(pad).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    f.fakes.push((pad, 0, Box::new(crate::heard_tests::Latent(Arc::clone(&figure)))));
    let engine = f.render_sizes(256, &sizes, |_, pos| {
        if let Some(&(_, n)) = moves.iter().find(|m| m.0 == pos) {
            figure.store(n, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let mut out = Edge::out(To::Main, 0);
    out.delay = moves.iter().map(|&(at, n)| (at, n as i64)).collect();
    let len = engine.len() as i64;
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![out])], len, len);
    s.blocks = Blocks::At(starts.clone());
    let [_, _, two] = compare_every(&engine, &s);
    assert_eq!(two, 2 * (XFADE as usize - 1), "two crossfades, each 255 samples carrying both taps");
    let apps = run(&s);
    let mut count = vec![0usize; engine.len()];
    for a in &apps {
        for &(_, q) in &a.reached {
            count[q as usize] += 1;
        }
    }
    let begun: Vec<i64> = (0..engine.len() - 1).filter(|&q| count[q] == 1 && count[q + 1] == 2).map(|q| q as i64).collect();
    assert_eq!(begun.len(), 2, "{begun:?}");
    assert!(begun.iter().all(|q| starts.contains(q)), "each crossfade starts at a block start: {begun:?}");
    assert!(begun[1] > begun[0] + XFADE, "the second waits for the first to end: {begun:?}");
}

/// A crossfade (review of #614 paths, before the pivot: "the oracle starts crossfades at block
/// starts"): the writer's edge waits 960, falls to 300 at 1,920 (a crossfade over 256 samples,
/// through the 96-sample blocks at 1,920, 2,016 and 2,112) and is asked for 700 at 2,016, while
/// that crossfade runs. The render starts the second crossfade at the first block start after the
/// first one ended (2,208; `left == 0` only at a block's start), not at the sample it ends (2,176).
/// At every output ordinal the engine plays what the oracle carries there, the crossfades' mixes
/// included, sample for sample.
#[test]
fn a_crossfade_starts_at_a_block_start_and_carries_both_taps() {
    let (engine, s) = moving_fixture(&[(0, 960), (1_920, 300), (2_016, 700)], 40);
    let [none, one, two] = compare_every(&engine, &s);
    assert_eq!(two, 2 * (XFADE as usize - 1), "two crossfades, each 255 samples carrying both taps");
    assert_eq!(none + one + two, 40 * XBLOCK);
    let apps = run(&s);
    let both = |q: i64| apps.iter().filter(|a| a.reached.contains(&(To::Main, q))).count();
    assert_eq!((both(2_208), both(2_209)), (1, 2), "the second crossfade starts at the block start 2,208");
}

/// An idle restart (review of #614 paths, before the pivot: "a line that goes idle is zeroed and
/// its taps restart with no crossfade"): the writer's edge waits 960 and falls to 0 at 1,920 (its
/// crossfade ends at 2,176, inside the block at 2,112).
/// (a) Asked for 600 at 2,880, after whole blocks in which nothing asked the line for a delay: the
/// render idled the line at the block start 2,208 and zeroes it when it is written again, so the
/// edge restarts at 600 from silence with no crossfade: Main is silent from 2,880 to 3,479.
/// (b) Asked for 600 at 2,208, the first block start after that crossfade ended: the line was
/// written in the block before (at that block's start its tap still held 960), so it is live, not
/// idle, at 2,208: the edge crossfades from 0 to 600 over the line's history, with no silence.
/// The render decides a line's liveness at a block's start, not at the sample a crossfade ends.
/// At every output ordinal the engine plays what the oracle carries there.
#[test]
fn an_idle_line_restarts_from_silence_and_a_line_live_at_the_block_start_crossfades() {
    let (engine, s) = moving_fixture(&[(0, 960), (1_920, 0), (2_880, 600)], 40);
    let [none, _, two] = compare_every(&engine, &s);
    assert!(engine[2_880..3_480].iter().all(|&v| v == 0.0) && engine[3_480] != 0.0, "restarted from silence");
    assert_eq!((none, two), (960 + 600, XFADE as usize - 1), "silent before the material arrives and while the restarted tap reads the zeroed line");
    let (engine, s) = moving_fixture(&[(0, 960), (1_920, 0), (2_208, 600)], 40);
    let [none, _, two] = compare_every(&engine, &s);
    assert_eq!((none, two), (960, 2 * (XFADE as usize - 1)), "no silence: a crossfade from 0 to 600");
}

/// The aux's pure delay in the freeze fixture.
const FROZEN_AUX: i64 = 300;

/// A freeze fixture: delay compensation on; the writer (no insert, `Δ = 0`) plays ramp material
/// into a bus read by an aux holding a 300-sample pure delay, whose output reaches Main; a silent
/// track holding a latent insert reports `moves`' figures (each set before the block at its render
/// ordinal), so the aux's output edge waits the figure less 300 (at least 0). The aux is left out
/// of (not rendered in) the blocks starting in `skipped`, by the scheduling seam's skip, as
/// recovery and the pool skip a strip. Renders `blocks` blocks of [`XBLOCK`]. Returns the rendered
/// Main output and the oracle's scenario (the aux frozen over the same blocks).
fn frozen_fixture(moves: &[(i64, usize)], skipped: (i64, i64), blocks: usize) -> (Vec<f32>, Scenario) {
    let mut f = Fixture::new(true, 8_000);
    let t = f.track(TrackKind::Audio, true, 8_000);
    let bus = f.s.add_bus("b", ChannelFormat::Mono);
    f.s.track_mut(t).unwrap().mixer.output = Route::Bus(bus);
    let aux = f.track(TrackKind::Aux, false, 8_000);
    f.s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    f.delay(aux, FROZEN_AUX as usize);
    let pad = f.track(TrackKind::Audio, false, 8_000);
    let figure = Arc::new(std::sync::atomic::AtomicUsize::new(moves[0].1));
    f.s.track_mut(pad).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    f.fakes.push((pad, 0, Box::new(crate::heard_tests::Latent(Arc::clone(&figure)))));
    let engine = f.render_with(XBLOCK, blocks, |rig, _, pos| {
        if let Some(&(_, n)) = moves.iter().find(|m| m.0 == pos) {
            figure.store(n, std::sync::atomic::Ordering::Relaxed);
        }
        if skipped.0 <= pos && pos < skipped.1 {
            let i = rig.eng.plan.as_deref().unwrap().tables.strip_of(aux).unwrap();
            rig.eng.mute_next_block(&[(i, crate::sched_seam::Mute::Skip)]);
        } else {
            rig.eng.mutes.clear();
        }
        false
    });
    let mut out = Edge::out(To::Main, 0);
    out.delay = moves.iter().map(|&(at, n)| (at, (n as i64 - FROZEN_AUX).max(0))).collect();
    let mut reader = Node::new(Some(0), FROZEN_AUX, vec![out]);
    reader.frozen = vec![skipped];
    let len = engine.len() as i64;
    let mut s = Scenario::new(vec![Node::new(None, 0, vec![Edge::out(To::Bus(0), 0)]), reader], len, len);
    s.blocks = Blocks::Every(XBLOCK as i64);
    (engine, s)
}

/// A freeze (review of #614 paths, before the pivot: "a skipped node keeps what it holds; counted
/// in samples the node actually ran"): the aux is skipped for two blocks.
/// (a) Its output edge steady (Main waits only for the aux): what its insert held when it stopped
/// emerges when it runs again (applications 1,620 to 1,919 at 2,112 to 2,411), what reached its
/// bus while it was skipped is never played (1,920 to 2,111), and Main is silent while it is.
/// (b) Its output edge crossfading (Main's arrival falls 960 to 400 at 1,920, the edge 660 to 100)
/// when the skip starts at 2,016: the render's crossfade stops with the aux and goes on where it
/// stopped when the aux runs again (96 samples done; 160 more from 2,112, to 2,271), counted in
/// samples the aux ran, not in render ordinals (which would end it at 2,175).
/// At every output ordinal the engine plays what the oracle carries there.
#[test]
fn a_frozen_node_keeps_what_it_holds_and_its_crossfade_resumes() {
    let (engine, s) = frozen_fixture(&[(0, 0)], (1_920, 2_112), 40);
    let [none, _, two] = compare_every(&engine, &s);
    assert!(engine[1_920..2_112].iter().all(|&v| v == 0.0), "silent while skipped");
    assert_eq!((none, two), (300 + 192, 0));
    let apps = run(&s);
    assert_eq!((apps[1_620].reached.clone(), apps[1_919].reached.clone()), (vec![(To::Main, 2_112)], vec![(To::Main, 2_411)]));
    assert!(apps[1_920..2_112].iter().all(|a| a.reached.is_empty()), "never played");
    let (engine, s) = frozen_fixture(&[(0, 960), (1_920, 400)], (2_016, 2_112), 40);
    let [_, _, two] = compare_every(&engine, &s);
    assert_eq!(two, XFADE as usize - 1, "one crossfade, interrupted: 95 two-tap samples before the skip and 160 after");
    let apps = run(&s);
    let taps = |q: i64| apps.iter().filter(|a| a.reached.contains(&(To::Main, q))).count();
    assert_eq!((taps(2_015), taps(2_112), taps(2_271), taps(2_272)), (2, 2, 2, 1), "the crossfade resumes at 2,112 and ends at 2,271");
}
