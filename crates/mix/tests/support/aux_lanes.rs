//! Scenes and their closed-form oracle for the fader reads of auxes and groups (ADR 0058,
//! amendment 2026-12-10, #614, P.5: `Δ_f = in + L`, the `in` term being the arrival of the aux's or
//! the group's input bus). Each scene plays impulse trains through a send to an aux, a group, a
//! latent aux or two auxes in a row; the faders on the way carry a Volume step and a mute. The
//! expected output is computed from the fixtures' known delays only, never from the code under test:
//!
//! - an impulse from source position `q` leaves the main mix at render position `q + M` with delay
//!   compensation on (`M` the longest path's delay, every path aligned to it), at `q + D` with it
//!   off (`D` its own path's delay: nothing is aligned);
//! - each fader on its path scales it by its lanes' value at the source position `q` with
//!   compensation on (the audio it was drawn against), and at the render position the impulse
//!   reaches that fader with it off (`q` plus the delay before that fader; limit L1: offset 0);
//! - every other sample is silence.
//!
//! The static level of each path (pan and send laws) is taken from its first impulse, which every
//! lane reads before its first step.
#![allow(dead_code)]

use crate::fixture::*;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use transit_model::{AutoParam, Insert, Route, Session, TrackId, TrackKind};

/// The impulse train of the first source: every [`EVERY`] samples from [`FIRST`], before [`END`].
pub const FIRST: i64 = 1_000;
/// The second source's (a group member without latency) train, between the first's impulses.
pub const FIRST_B: i64 = 1_250;
pub const EVERY: i64 = 500;
pub const END: i64 = 9_000;
/// Rendered samples: past the last impulse behind the longest delay.
pub const LEN: usize = 11_500;
/// The mute's ramps (both ways) last this many samples; impulses never fall inside one.
const RAMP: i64 = 240;

/// One fader's lanes: Volume steps by `db` after `step`; Mute over `[mute.0, mute.1)`.
#[derive(Clone, Copy, Debug)]
pub struct Fader {
    pub step: i64,
    pub db: f64,
    pub mute: Option<(i64, i64)>,
}

impl Fader {
    /// The lanes' gain at position `x` (the Volume step's dB, times the gate: 0 from the mute's
    /// start until its release ramp has ended).
    pub fn gain(&self, x: i64) -> f64 {
        if self.mute.is_some_and(|(a, b)| x >= a && x < b + RAMP) {
            return 0.0;
        }
        if x > self.step { 10f64.powf(self.db / 20.0) } else { 1.0 }
    }

    fn draw(&self, s: &mut Session, t: TrackId) {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.automation_mode = transit_model::AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (self.step, 0.0), (self.step, self.db as f32)]));
        if let Some((a, b)) = self.mute {
            tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (a, 1.0), (b, 0.0)]));
        }
    }
}

/// One source's way to the main mix: its first impulse, the faders with lanes it crosses (each
/// with the physical delay the audio has when it reaches that fader) and the path's whole delay.
#[derive(Clone, Debug)]
pub struct Path {
    pub first: i64,
    pub faders: Vec<(Fader, i64)>,
    pub delay: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A latent track (`L`) sends post-fader to an aux; only the aux reaches the main mix.
    SendToAux,
    /// A latent member (`L`) and a member without latency into one group (a Folder).
    Group,
    /// A track with [`FEED`] samples of latency sends to an aux carrying the latent insert (`L`).
    LatentAux,
    /// A latent track (`L`) sends to an aux with 53 samples of latency, which feeds a second aux.
    Nested,
}

pub const KINDS: [Kind; 4] = [Kind::SendToAux, Kind::Group, Kind::LatentAux, Kind::Nested];

pub struct Scene {
    pub session: Session,
    pub paths: Vec<Path>,
}

/// The lanes' steps and mute edges sit where no impulse of the scene is read, so no impulse meets a
/// step's own sample or a mute ramp: 255 past a multiple of 500 (the impulses are read at 0, 37, 53,
/// 90, 100, 153 and 250 past one), and for the latent aux 40 past one (read at 0, 311, 348 and 411
/// past one). Each scene's input arrival is large enough, at some latency of the matrix, to carry an
/// impulse across an edge, so a read that leaves the arrival out fails every scene.
const STEP_A: Fader = Fader { step: 3_255, db: -6.0, mute: Some((6_255, 7_255)) };
const STEP_B: Fader = Fader { step: 4_255, db: -12.0, mute: None };
const STEP_L: Fader = Fader { step: 3_040, db: -6.0, mute: Some((6_040, 7_040)) };
/// The latency of the track feeding the latent aux (its aux's input arrival).
const FEED: usize = 311;

fn source(s: &mut Session, name: &str, first: i64, inserts: &[Insert], output: Route) -> TrackId {
    let t = audio_track(s, name, &impulses(END as usize, first as usize, EVERY as usize, 0.5));
    let tr = s.track_mut(t).unwrap();
    for (i, ins) in inserts.iter().enumerate() {
        tr.mixer.inserts[i] = Some(ins.clone());
    }
    tr.mixer.output = output;
    t
}

/// The scene `kind` with the latent insert of `latency` samples.
pub fn scene(kind: Kind, latency: usize, compensation: bool) -> Scene {
    let mut s = session(compensation);
    let l = latency as i64;
    let paths = match kind {
        Kind::SendToAux => {
            let b = bus(&mut s, "Send");
            let a = source(&mut s, "A", FIRST, &[delay(latency)], Route::None);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b);
            let x = summing(&mut s, TrackKind::Aux, "Aux", b, Vec::new());
            STEP_A.draw(&mut s, x);
            vec![Path { first: FIRST, faders: vec![(STEP_A, l)], delay: l }]
        }
        Kind::Group => {
            let g = bus(&mut s, "Group");
            source(&mut s, "A", FIRST, &[delay(latency)], Route::Bus(g));
            source(&mut s, "B", FIRST_B, &[], Route::Bus(g));
            let grp = summing(&mut s, TrackKind::Folder, "Group", g, Vec::new());
            STEP_A.draw(&mut s, grp);
            vec![Path { first: FIRST, faders: vec![(STEP_A, l)], delay: l }, Path { first: FIRST_B, faders: vec![(STEP_A, 0)], delay: 0 }]
        }
        Kind::LatentAux => {
            let b = bus(&mut s, "Send");
            let a = source(&mut s, "A", FIRST, &[delay(FEED)], Route::None);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b);
            let x = summing(&mut s, TrackKind::Aux, "Aux", b, vec![delay(latency)]);
            STEP_L.draw(&mut s, x);
            let d = FEED as i64 + l;
            vec![Path { first: FIRST, faders: vec![(STEP_L, d)], delay: d }]
        }
        Kind::Nested => {
            let b1 = bus(&mut s, "Send");
            let b2 = bus(&mut s, "Inner");
            let a = source(&mut s, "A", FIRST, &[delay(latency)], Route::None);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b1);
            let x1 = summing(&mut s, TrackKind::Aux, "Aux 1", b1, vec![delay(53)]);
            s.track_mut(x1).unwrap().mixer.output = Route::Bus(b2);
            STEP_B.draw(&mut s, x1);
            let x2 = summing(&mut s, TrackKind::Aux, "Aux 2", b2, Vec::new());
            STEP_A.draw(&mut s, x2);
            vec![Path { first: FIRST, faders: vec![(STEP_B, l + 53), (STEP_A, l + 53)], delay: l + 53 }]
        }
    };
    Scene { session: s, paths }
}

impl Scene {
    /// The main mix's latency with delay compensation on: the longest path's delay.
    pub fn latency(&self) -> i64 {
        self.paths.iter().map(|p| p.delay).max().unwrap_or(0)
    }

    /// Checks `out` (the main mix's first channel by render position from 0) against the oracle.
    /// `what` names the case in the message.
    pub fn check(&self, out: &[f32], compensation: bool, what: &str) {
        let mut expected: Vec<Option<f64>> = vec![Some(0.0); out.len()];
        let m = self.latency();
        for path in &self.paths {
            let at = |q: i64| usize::try_from(q + if compensation { m } else { path.delay }).unwrap();
            let gain = |q: i64| path.faders.iter().map(|(f, d)| f.gain(if compensation { q } else { q + d })).product::<f64>();
            let level = f64::from(out[at(path.first)]) / gain(path.first);
            assert!(level.abs() > 0.05, "{what}: the path from {} is heard ({level})", path.first);
            let mut q = path.first;
            while q < END {
                expected[at(q)] = if q == path.first { None } else { Some(level * gain(q)) };
                q += EVERY;
            }
        }
        for (r, (&y, want)) in out.iter().zip(&expected).enumerate() {
            if let Some(want) = want {
                assert!((f64::from(y) - want).abs() <= 1e-6, "{what}: render position {r} is {y}, the lanes at its source give {want}");
            }
        }
    }
}

/// Live playback of `s` from 0 in blocks of `block` after the offline run-in: the main mix's first
/// channel by render position, [`LEN`] samples, and the engine's latency.
pub fn played(s: &Session, block: usize) -> (Vec<f32>, i64) {
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, _compiler) = engine(s, block, &shared);
    let ch = transit_mix::main_channels(s);
    run_in(&mut mix, 0, ch);
    let mut out = vec![vec![0.0f32; block]; ch];
    let mut got = Vec::with_capacity(LEN + block);
    while got.len() < LEN {
        mix.render_active(got.len() as i64, block, &mut out);
        got.extend_from_slice(&out[0]);
    }
    got.truncate(LEN);
    (got, mix.latency as i64)
}
