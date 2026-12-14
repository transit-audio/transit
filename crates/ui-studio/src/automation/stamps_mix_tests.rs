//! The write pass's stamped lanes driven by a real mix (ADR 0058 P.8 and P.9; ADR 0073 rule 3.10 as
//! amended, item 5; review B1 and defect A's interface half): a `MixEngine` renders the session the
//! interface publishes, block by block, and every report it makes goes into the interface's stamps
//! consumer through the test seam, as a Player's would. No device: the blocks are rendered by the
//! test, one per frame, with the interface's clock held.
#![allow(clippy::unwrap_used)]

use super::*;
use std::sync::Arc;
use transit_mix::{
    DeviceGeneration, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, StampKind, WriteStamp, WriteStamps, create_instance,
};
use transit_model::{Session, TrackKind};

const BLOCK: usize = 512;
/// The heard sample where the pass begins: its position and render ordinal (inside the second
/// block, so the floor crossing falls inside a block).
const FLOOR: i64 = 1_000;
const LOOP: i64 = 8_192;
/// The render ordinal of the Locate, and where it goes.
const JUMP_AT: i64 = 20_480;
const JUMP_TO: i64 = 50_000;
/// An old point's value (the pass writes 0 dB).
const OLD: f32 = -20.0;

/// A real mix fed the interface's published session.
struct Mix {
    eng: MixEngine,
    comp: PlanCompiler,
    issued: u64,
    rx: WriteStamps,
    published: Option<Arc<Session>>,
    /// The render ordinal of the next block.
    k: i64,
    /// Every report delivered, in order.
    got: Vec<WriteStamp>,
    /// Per rendered block: its first position and whether each track was named in it.
    blocks: Vec<(i64, Vec<(TrackId, bool)>)>,
}

impl Mix {
    fn new() -> Mix {
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
        // The ring before the first plan, as a Player makes it: the first adoption's step is due.
        let mut eng = MixEngine::realtime(target);
        let rx = eng.write_stamps();
        Mix { eng, comp: PlanCompiler::new(target, PlanLimits::default()), issued: 0, rx, published: None, k: 0, got: Vec::new(), blocks: Vec::new() }
    }

    /// Compiles and adopts `s` when it is not the session last adopted.
    fn publish(&mut self, s: Arc<Session>) {
        if self.published.as_ref().is_some_and(|p| Arc::ptr_eq(p, &s)) {
            return;
        }
        self.issued += 1;
        let sr = s.sample_rate.as_f64() as f32;
        let mut make =
            |spec: &transit_mix::InstanceSpec, _: transit_mix::SlotGen| create_instance(&spec.id, spec.state.as_deref(), sr, BLOCK, spec.ch);
        let mut env = self.comp.compile(Arc::clone(&s), self.comp.active(), PlanGeneration::from_raw(self.issued), &mut make).unwrap();
        assert_eq!(self.eng.adopt_plan(&mut env), transit_mix::Adoption::Adopted);
        self.comp.reclaim(env);
        self.published = Some(s);
    }

    /// The position the block at render ordinal `k` plays: a loop of [`LOOP`] from 0, then a
    /// Locate to [`JUMP_TO`] at render ordinal [`JUMP_AT`].
    fn pos(k: i64) -> i64 {
        if k < JUMP_AT { k % LOOP } else { JUMP_TO + (k - JUMP_AT) }
    }

    /// One block of the interface's session (playing, or stopped), its reports delivered to the
    /// interface, and one frame for the interface to take them.
    fn block(&mut self, t: &mut T, stopped: bool) {
        let s = t.app.engine.session_arc();
        self.publish(Arc::clone(&s));
        self.eng.monitor_only = stopped;
        let mut out = vec![vec![0.0f32; BLOCK]; self.eng.main_channels().max(2)];
        let pos = Mix::pos(self.k);
        self.eng.render_active(pos, BLOCK, &mut out);
        if !stopped {
            self.blocks.push((pos, s.tracks.iter().map(|t| (t.id, !t.mixer.writing.is_empty())).collect()));
            self.k += BLOCK as i64;
        }
        let mut v = Vec::new();
        self.rx.drain(&mut v);
        assert_eq!(self.rx.dropped(), 0, "nothing dropped");
        for x in v {
            self.got.push(x);
            t.app.auto.stamps.deliver(x);
        }
        t.still(1);
    }

    /// Blocks until the next one starts at render ordinal `k`.
    fn run_to(&mut self, t: &mut T, k: i64) {
        while self.k < k {
            self.block(t, false);
        }
    }

    /// `track`'s reports, without Stopped.
    fn of(&self, track: TrackId) -> Vec<WriteStamp> {
        self.got.iter().copied().filter(|x| x.track == track && x.kind != StampKind::Stopped).collect()
    }
}

impl T {
    /// `n` frames in which no time passes (no write step falls in them).
    fn still(&mut self, n: usize) {
        for _ in 0..n {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            self.shapes = out.shapes;
        }
    }
}

fn mode(t: &mut T, tracks: &[TrackId], m: &str) {
    let ids: Vec<u64> = tracks.iter().map(|x| x.0).collect();
    t.app.run("mix.automation_mode", json!({"tracks": ids, "mode": m})).unwrap();
}

/// Old points at 37 + 500 j over the loop and the region after the Locate.
fn old_points() -> Vec<i64> {
    (0..17).map(|j| 37 + 500 * j).chain((0..64).map(|j| JUMP_TO + 37 + 500 * j)).collect()
}

/// The written runs of `v` (one track's reports, one lane): from a report that writes a run's first
/// point (an Applied or a Start at or above the floor) to the End that closes it, by position.
fn runs(v: &[WriteStamp]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut open: Option<i64> = None;
    for x in v.iter().filter(|x| !x.lead_in) {
        match x.kind {
            StampKind::Applied | StampKind::Start if open.is_none() => open = Some(x.at),
            StampKind::End => {
                if let Some(a) = open.take() {
                    out.push((a, x.at));
                }
            }
            _ => {}
        }
    }
    out
}

/// Review B1 and defect A, the interface's half, with a real mix: the master and one VCA (and the
/// master and two) write their Volume in a pass played from the heard sample at ordinal 1,000 (the
/// floor, crossed inside the second block), over a loop of 8,192 that wraps twice, then a Locate
/// to 50,000; the first VCA leaves Write for 20 blocks after the Locate and comes back. For every
/// bus track:
/// - its run changes only at its own Starts (never at another track's), so the interface never
///   cuts a run the mix did not cut;
/// - every End the mix reports above the floor is written (a point at its position);
/// - every old point strictly inside a written run is gone;
/// - the first VCA's gap (the blocks rendered while it was not named) keeps its old points: the
///   interface leaves the unwritten interval intact.
///
/// Negative control: one run shared by every Master and VCA track (`report`'s bus loop): a VCA's
/// End arrives under another track's run, the interface cuts its run first and does not write it.
#[test]
fn bus_tracks_written_through_a_real_mix_keep_their_runs_and_their_gaps() {
    for vcas in [1usize, 2] {
        let mut t = T::new();
        t.app.auto.stamps.seam = true;
        t.app.ui.thin_after_write = false;
        if !t.app.engine.session().tracks.iter().any(|x| x.kind == TrackKind::Master) {
            t.track("master", "Master");
        }
        let master = t.app.engine.session().tracks.iter().find(|x| x.kind == TrackKind::Master).unwrap().id;
        let mut buses = vec![master];
        for j in 0..vcas {
            buses.push(t.track("vca", &format!("V{j}")));
        }
        let v1 = buses[1];
        for b in &buses {
            for at in old_points() {
                set_point(&mut t, *b, at, OLD);
            }
        }
        t.app.heard.seam =
            Some(crate::host::heard::Heard { position: FLOOR, time: FLOOR, approximate: false, playing: true, generation: 1, ordinal: Some(FLOOR) });
        mode(&mut t, &buses, "write");
        t.frames(2);
        t.key("Space");
        assert!(t.app.is_playing());
        t.still(1);
        assert_eq!(t.app.engine.session().write_floor, FLOOR);
        let mut mix = Mix::new();
        mix.run_to(&mut t, 30_208);
        mode(&mut t, &[v1], "read");
        mix.run_to(&mut t, 30_208 + 20 * BLOCK as i64);
        mode(&mut t, &[v1], "write");
        mix.run_to(&mut t, 51_200);
        // The Stop reaches the mix at its next block (a Player renders stopped blocks at once).
        t.app.run("transport.stop", json!({})).unwrap();
        mix.block(&mut t, true);
        t.still(STOP_FRAMES);
        assert!(!t.app.is_playing());
        for b in &buses {
            let v = mix.of(*b);
            assert!(v.iter().filter(|x| x.kind == StampKind::Start && !x.lead_in).count() >= 3, "{vcas}: {b:?}: the crossing, the wraps, the Locate");
            let points = t.points(*b, &AutoParam::Volume);
            let has = |at: i64| points.iter().any(|p| p.0 == at && p.1 == 0.0);
            for x in v.iter().filter(|x| x.kind == StampKind::End && !x.lead_in) {
                let tail: Vec<_> = v.iter().filter(|y| y.at >= JUMP_TO).map(|y| (y.kind, y.at, y.run, y.serial)).collect();
                let placed: Vec<_> =
                    t.app.auto.stamps.placed.iter().filter(|(y, _)| y.track == *b && y.at >= JUMP_TO).map(|(y, p)| (y.kind, *p)).collect();
                assert!(has(x.at), "{vcas}: {b:?}: the End at {} is written: {points:?}; reports {tail:?}; placed {placed:?}", x.at);
            }
            let written = runs(&v);
            assert!(written.len() >= 4, "{vcas}: {b:?}: runs {written:?}");
            for (a, e) in &written {
                let left: Vec<_> = points.iter().filter(|p| p.0 > *a && p.0 < *e && p.1 == OLD).collect();
                assert!(left.is_empty(), "{vcas}: {b:?}: old points inside the run [{a}, {e}]: {left:?}");
            }
            // What the interface wrote follows from the runs the mix reported: each changes only at
            // its own track's Starts.
            for w in v.windows(2) {
                assert_eq!(w[1].run != w[0].run, w[1].kind == StampKind::Start, "{vcas}: {b:?}: {:?} after {:?}", w[1], w[0]);
            }
        }
        // The blocks rendered while the first VCA was not named: its reads did not write there.
        let gap: Vec<i64> = mix.blocks.iter().filter(|(_, n)| n.iter().any(|(id, w)| *id == v1 && !w)).map(|(p, _)| *p).collect();
        assert!(gap.len() >= 10, "{vcas}: the VCA left Write for a while: {gap:?}");
        let (g0, g1) = (gap[0], *gap.last().unwrap() + BLOCK as i64);
        let points = t.points(v1, &AutoParam::Volume);
        let kept: Vec<i64> = old_points().into_iter().filter(|p| *p > g0 && *p < g1).collect();
        assert!(!kept.is_empty());
        for p in kept {
            assert!(points.contains(&(p, OLD)), "{vcas}: the old point at {p} in the gap [{g0}, {g1}) is kept: {points:?}");
        }
    }
}

/// Frames a stopped pass is given to take the mix's last reports.
const STOP_FRAMES: usize = 3;
