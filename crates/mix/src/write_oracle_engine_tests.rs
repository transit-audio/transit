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
struct Fixture {
    s: Session,
    fakes: Vec<(TrackId, usize, Box<dyn Plugin>)>,
}

impl Fixture {
    fn new(compensation: bool, frames: usize) -> Fixture {
        let mut s = Session::default();
        s.edit.click = false;
        s.edit.delay_compensation = compensation;
        let ramp: Vec<f32> = (0..frames).map(|p| (p + 1) as f32 / SCALE).collect();
        s.pool.insert(SourceId(931), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
        Fixture { s, fakes: Vec::new() }
    }

    /// A mono track panned hard left; with `ramp`, it plays the ramp from position 0.
    fn track(&mut self, kind: TrackKind, ramp: bool, frames: usize) -> TrackId {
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
    fn delay(&mut self, t: TrackId, n: usize) {
        self.s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        self.fakes.push((t, 0, Delay::boxed(n)));
    }

    /// Renders `blocks` blocks from position 0: Main's left channel per render ordinal.
    fn render(self, blocks: usize) -> Vec<f32> {
        let mut rig = PlanRig::new(BLOCK);
        rig.fakes = self.fakes;
        rig.publish(&self.s);
        let mut out = Vec::new();
        for b in 0..blocks {
            out.extend_from_slice(&rig.render((b * BLOCK) as i64)[0]);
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
