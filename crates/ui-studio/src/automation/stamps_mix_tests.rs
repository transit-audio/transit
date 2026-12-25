//! The write pass's stamped lanes driven by a real mix (ADR 0058 P.8 and P.9; ADR 0073 rule 3.10 as
//! amended, item 5; review B1 and defect A's interface half): a `MixEngine` renders the session the
//! interface publishes, block by block, and every report it makes goes into the interface's stamps
//! consumer through the test seam, as a Player's would. No device: the blocks are rendered by the
//! test, one per frame, with the interface's clock held.
#![allow(clippy::unwrap_used)]

use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    /// The latency an insert named [`LATENT`] reports (read each block).
    latent: Arc<AtomicUsize>,
}

impl Mix {
    fn new() -> Mix {
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
        // The ring before the first plan, as a Player makes it: the first adoption's step is due.
        let mut eng = MixEngine::realtime(target);
        let rx = eng.write_stamps();
        Mix {
            eng,
            comp: PlanCompiler::new(target, PlanLimits::default()),
            issued: 0,
            rx,
            published: None,
            k: 0,
            got: Vec::new(),
            blocks: Vec::new(),
            latent: Arc::default(),
        }
    }

    /// Compiles and adopts `s` when it is not the session last adopted.
    fn publish(&mut self, s: Arc<Session>) {
        if self.published.as_ref().is_some_and(|p| Arc::ptr_eq(p, &s)) {
            return;
        }
        self.issued += 1;
        let sr = s.sample_rate.as_f64() as f32;
        let latent = Arc::clone(&self.latent);
        let mut make = |spec: &transit_mix::InstanceSpec, _: transit_mix::SlotGen| {
            if spec.id == LATENT {
                return Some(transit_mix::NewInstance { plugin: Box::new(Latent(Arc::clone(&latent))), refused_state: false });
            }
            create_instance(&spec.id, spec.state.as_deref(), sr, BLOCK, spec.ch)
        };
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

/// An insert that only reports a latency, read each block as the mix reads any insert's.
const LATENT: &str = "test.latent";

struct Latent(Arc<AtomicUsize>);

impl transit_dsp::Plugin for Latent {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn latency(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

impl Mix {
    /// One device callback of `blocks` blocks of `n` frames, as a Player renders it with
    /// presentation confirmed: `each(t, k)` runs before the block at render ordinal `k` (the
    /// interface's frame for a move, a latency change); the device takes everything rendered at the
    /// callback's end, the decided reports are released, and the interface takes them.
    fn callback(&mut self, t: &mut T, blocks: usize, n: usize, mut each: impl FnMut(&mut T, &Mix, i64)) {
        for _ in 0..blocks {
            each(t, self, self.k);
            let s = t.app.engine.session_arc();
            self.publish(Arc::clone(&s));
            let mut out = vec![vec![0.0f32; n]; self.eng.main_channels().max(2)];
            self.eng.render_active(self.k, n, &mut out);
            self.k += n as i64;
        }
        self.eng.presented_to(self.k);
        self.eng.release_write_stamps();
        let mut v = Vec::new();
        self.rx.drain(&mut v);
        assert_eq!(self.rx.dropped(), 0, "nothing dropped");
        for x in v {
            self.got.push(x);
            t.app.auto.stamps.deliver(x);
        }
        t.still(1);
    }
}

/// Review B1 of #614 paths (commits 0 to 3), end to end through the mix's confirmed writes and
/// the interface's write pass: track W rides its Volume in Write over an old curve, compensation
/// on, with a new fader value before every 128-sample block. One callback renders `[0, 1,024)`;
/// the next renders `[1,024, 3,072)` in sixteen blocks, inside which another track's insert
/// latency (Main's padding after W's fader) rises 0 to 300 at 1,152 and, once the path settled,
/// 300 to 600 at 1,792: two unproven stretches of W open in one callback. The ride heard in the
/// first callback is never edited afterward: every point it wrote up to its newest one (at 896) is
/// unchanged at the end of the pass, no point of the old curve (a guard) lies inside it, and the
/// reports of each run arrive in non-decreasing position.
/// Red before the mix's clamp: stretch 2 started at 724; its End at 723 reached the interface in the
/// first run, which wrote a point at 723 holding the value in force at 896 and a guard of the old
/// curve at 724.
/// Negative control: the mix's clamp removed: the End at 723 reaches the interface, whose defense
/// (`pass::behind`) refuses it and asserts in a debug build.
#[test]
fn two_stretches_opened_in_one_callback_never_edit_the_heard_ride() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let w = t.track("audio", "W");
    let c = t.track("audio", "C");
    {
        let s = t.app.engine.session_mut();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        s.track_mut(c).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(LATENT));
    }
    for j in 0..40 {
        set_point(&mut t, w, 37 + 100 * j, OLD);
    }
    t.app.heard.seam = Some(crate::host::heard::Heard { position: 0, time: 0, approximate: false, playing: true, generation: 1, ordinal: Some(0) });
    mode(&mut t, &[w], "write");
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    t.still(1);
    let mut mix = Mix::new();
    mix.eng.confirm_write_stamps(true);
    let ride = |t: &mut T, _: &Mix, k: i64| {
        t.app.run("mix.volume", json!({"tracks": [w.0], "db": -1.0 - (k / 128) as f32 * 0.25})).unwrap();
        t.still(1);
    };
    mix.callback(&mut t, 8, 128, ride);
    let first = t.points(w, &AutoParam::Volume);
    mix.callback(&mut t, 16, 128, |t, m, k| {
        match k {
            1_152 => m.latent.store(300, Ordering::Relaxed),
            1_792 => m.latent.store(600, Ordering::Relaxed),
            _ => {}
        }
        ride(t, m, k);
    });
    mix.callback(&mut t, 16, 128, ride);
    t.app.run("transport.stop", json!({})).unwrap();
    mix.eng.reset();
    mix.eng.release_write_stamps();
    let mut v = Vec::new();
    mix.rx.drain(&mut v);
    for x in v {
        mix.got.push(x);
        t.app.auto.stamps.deliver(x);
    }
    t.still(STOP_FRAMES);
    assert!(!t.app.is_playing());
    let reports: Vec<(StampKind, i64, u64, bool)> = mix.of(w).iter().map(|x| (x.kind, x.at, x.run, x.unheard)).collect();
    let newest = first.iter().filter(|p| p.1 != OLD).map(|p| p.0).max().unwrap();
    assert_eq!(newest, 896, "the first callback's ride wrote up to its last block: {first:?}; reports {reports:?}");
    let points = t.points(w, &AutoParam::Volume);
    let upto = |v: &[(i64, f32)]| v.iter().copied().filter(|p| p.0 <= newest).collect::<Vec<_>>();
    assert_eq!(upto(&points), upto(&first), "the ride heard in the first callback is unchanged; reports {reports:?}");
    let inside: Vec<_> = points.iter().filter(|p| p.0 >= 0 && p.0 < 1_024 && p.1 == OLD).collect();
    assert!(inside.is_empty(), "no point of the old curve inside the heard ride: {inside:?}; points {points:?}; reports {reports:?}");
    let heard: Vec<_> = mix.of(w).into_iter().filter(|x| !x.unheard).collect();
    for (i, x) in heard.iter().enumerate() {
        let top = heard[..i].iter().filter(|y| y.run == x.run).map(|y| y.at).max();
        assert!(top.is_none_or(|n| x.at >= n), "{:?} at {} below its run's {top:?}: {reports:?}", x.kind, x.at);
    }
}

/// Review B1 of #614 paths, the interface's defense on its own: a ride written at 1,000 and 2,000
/// (one run), then an End of the same run at 1,500, below the run's newest point. It writes nothing:
/// no point at 1,500 holding the value in force at 2,000, no shrunk span, no guard of the old curve
/// at 1,501 inside the ride; the lane is exactly as the ride left it.
/// Negative control: `pass::behind` never refusing: the End writes a point at 1,500 and a guard.
#[test]
fn an_end_below_the_runs_newest_point_edits_nothing() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.with_lane();
    for j in 0..40 {
        set_point(&mut t, a, 37 + 100 * j, OLD);
    }
    mode(&mut t, &[a], "write");
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    t.app.auto.stamps.seam_behind = true;
    let s1 = super::stamps_tests::move_to(&mut t, a, -3.0);
    super::stamps_tests::report(&mut t, a, s1, 1_000);
    let s2 = super::stamps_tests::move_to(&mut t, a, -6.0);
    super::stamps_tests::report(&mut t, a, s2, 2_000);
    let before = t.points(a, &AutoParam::Volume);
    assert!(before.contains(&(1_000, -3.0)) && before.contains(&(2_000, -6.0)), "the ride is written: {before:?}");
    let serial = t.app.engine.session().write_serial;
    t.app.auto.stamps.deliver_hand(WriteStamp::new(StampKind::End, serial, a, transit_mix::StampLane::Volume, 1_500, transit_mix::SourceOrd::new(0)));
    t.still(1);
    assert_eq!(t.points(a, &AutoParam::Volume), before, "an End below the run's newest point edits nothing");
    assert_eq!(t.app.auto.stamps.behind, 1, "refused once");
}

#[path = "stamps_locate_tests.rs"]
mod locate;

#[path = "stamps_latch_tests.rs"]
mod latch;

#[path = "stamps_real.rs"]
mod real;
