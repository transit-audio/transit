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
//! lane reads before its first edge.
//!
//! The lanes' edges sit one sample from the reads of chosen impulses of the scene's first path,
//! drawn for the reads the scene must give: a Volume step down at an impulse's read (a read one
//! sample later already takes it), a step back up one sample before another's (a read one sample
//! earlier still takes the old value), and a mute whose closing and opening ramps (decision 6's
//! count over 240 samples) hold two impulses' reads, where every sample of error changes the gain by
//! 1/240. So a read wrong by one sample in either direction fails, at every latency.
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
/// The gate's ramp at 48 kHz (decision 6, `N_s`).
const RAMP: i64 = 240;

/// The `i`-th impulse of the first source.
fn impulse(i: i64) -> i64 {
    FIRST + i * EVERY
}

/// One fader's lanes: Volume 0 dB, down by `db` after `down` (the value at `down` itself is the
/// first point's, 0 dB), back to 0 dB after `up`; Mute over `[mute.0, mute.1)` with the gate's ramps.
#[derive(Clone, Copy, Debug)]
pub struct Fader {
    pub down: i64,
    pub up: i64,
    pub db: f64,
    pub mute: (i64, i64),
}

impl Fader {
    /// Edges one sample from the reads `read(q)` of impulses 3 and 6 (Volume) and inside the ramps
    /// at impulses 9 and 11 (Mute), offset by `shift` impulses for a second fader on the same path.
    fn at(read: impl Fn(i64) -> i64, db: f64, shift: i64) -> Fader {
        let r = |i: i64| read(impulse(i + shift));
        Fader { down: r(3), up: r(6) - 1, db, mute: (r(9) - 100, r(11) - 50) }
    }

    /// The lanes' gain at position `x`: the Volume value (two points at one time give the first's
    /// value there) times the gate, the audible share of the lane positions `[x - 239, x]`.
    pub fn gain(&self, x: i64) -> f64 {
        let db = if x > self.down && x <= self.up { self.db } else { 0.0 };
        let (a, b) = self.mute;
        let muted = (x - RAMP + 1..=x).filter(|y| *y >= a && *y < b).count() as f64;
        10f64.powf(db / 20.0) * (RAMP as f64 - muted) / RAMP as f64
    }

    fn draw(&self, s: &mut Session, t: TrackId) {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.automation_mode = transit_model::AutomationMode::Read;
        let db = self.db as f32;
        tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (self.down, 0.0), (self.down, db), (self.up, db), (self.up, 0.0)]));
        let (a, b) = self.mute;
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (a, 1.0), (b, 0.0)]));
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
    // Where a fader `d` samples down the path reads an impulse from `q`: its source position with
    // compensation on, the render position it reaches the fader at with it off (L1).
    let read = |d: i64| move |q: i64| if compensation { q } else { q + d };
    let paths = match kind {
        Kind::SendToAux => {
            let b = bus(&mut s, "Send");
            let a = source(&mut s, "A", FIRST, &[delay(latency)], Route::None);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b);
            let x = summing(&mut s, TrackKind::Aux, "Aux", b, Vec::new());
            let f = Fader::at(read(l), -6.0, 0);
            f.draw(&mut s, x);
            vec![Path { first: FIRST, faders: vec![(f, l)], delay: l }]
        }
        Kind::Group => {
            let g = bus(&mut s, "Group");
            source(&mut s, "A", FIRST, &[delay(latency)], Route::Bus(g));
            source(&mut s, "B", FIRST_B, &[], Route::Bus(g));
            let grp = summing(&mut s, TrackKind::Folder, "Group", g, Vec::new());
            let f = Fader::at(read(l), -6.0, 0);
            f.draw(&mut s, grp);
            vec![Path { first: FIRST, faders: vec![(f, l)], delay: l }, Path { first: FIRST_B, faders: vec![(f, 0)], delay: 0 }]
        }
        Kind::LatentAux => {
            let b = bus(&mut s, "Send");
            let a = source(&mut s, "A", FIRST, &[delay(FEED)], Route::None);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b);
            let x = summing(&mut s, TrackKind::Aux, "Aux", b, vec![delay(latency)]);
            let d = FEED as i64 + l;
            let f = Fader::at(read(d), -6.0, 0);
            f.draw(&mut s, x);
            vec![Path { first: FIRST, faders: vec![(f, d)], delay: d }]
        }
        Kind::Nested => {
            let b1 = bus(&mut s, "Send");
            let b2 = bus(&mut s, "Inner");
            let a = source(&mut s, "A", FIRST, &[delay(latency)], Route::None);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b1);
            let x1 = summing(&mut s, TrackKind::Aux, "Aux 1", b1, vec![delay(53)]);
            s.track_mut(x1).unwrap().mixer.output = Route::Bus(b2);
            let d = l + 53;
            let inner = Fader::at(read(d), -12.0, 1);
            inner.draw(&mut s, x1);
            let x2 = summing(&mut s, TrackKind::Aux, "Aux 2", b2, Vec::new());
            let outer = Fader::at(read(d), -6.0, 0);
            outer.draw(&mut s, x2);
            vec![Path { first: FIRST, faders: vec![(inner, d), (outer, d)], delay: d }]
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
