//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::tests::{PlanRig, add_dc_track};
use super::*;

// Audit 2026-12-12 A3-F1. The multi-output fake instrument (outputs Snare, Hat, Tom at levels
// 0.25, 0.375, 0.5, each times the shape 1 + n % 5), 48 kHz, 64-frame blocks, zero latency. Only
// Hat (index 2) is taken, by a stereo receiver R routed to Main. After frame 64, R's input changes
// directly from Hat to Tom (index 3, the same width). From the next block R must carry Tom's
// samples (frame 65: 0.5, not Hat's 0.375), as a fresh compilation of that session does; then back
// to Hat.
#[test]
#[ignore = "audit 2026-12-12 A3-F1: reproduces a defect; unignore with the fix"]
fn changing_a_receiver_between_two_same_width_outputs_plays_the_new_output() {
    use crate::outputs_tests::{LEVELS, MultiOut, Seen, scene};
    let (mut s, src, rs) = scene();
    s.track_mut(rs[0]).unwrap().audio_from = None;
    s.track_mut(rs[2]).unwrap().audio_from = None;
    let r = rs[1];
    s.track_mut(r).unwrap().mixer.output = Route::Main;
    let mut rig = PlanRig::new(64).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default()));
    rig.publish(&s);
    let shape = |k: usize, from: u64| -> Vec<f32> { (from..from + 64).map(|n| LEVELS[k] * (1 + n % 5) as f32).collect() };
    let hat = rig.render(0)[0].clone();
    assert_eq!(hat, shape(1, 0), "Hat before the change");
    let key = |s: &Session, k: usize| {
        let mut out = s.track(r).unwrap().audio_from.clone().unwrap().output;
        out.index = k as u32 + 1;
        out.id = Some(100 + k as u32 + 1);
        out.name = ["Snare", "Hat", "Tom"][k].into();
        out
    };
    let mut tom = s.clone();
    tom.track_mut(r).unwrap().audio_from.as_mut().unwrap().output = key(&s, 2);
    rig.publish(&tom);
    let after = rig.render(64)[0].clone();
    rig.publish(&s);
    let back = rig.render(128)[0].clone();
    eprintln!(
        "A3-F1 observed: frames 64..69 after the change to Tom {:?} (Tom {:?}, Hat {:?}); back to Hat {:?}",
        &after[..5],
        &shape(2, 64)[..5],
        &shape(1, 64)[..5],
        &back[..5]
    );
    assert_eq!(after, shape(2, 64), "Tom from the block after the change");
    assert_eq!(back, shape(1, 128), "Hat again after switching back");
}

/// The control for the A3-F1 reproduction: the session with R taking Tom, compiled fresh, plays
/// Tom's samples from its first block.
#[test]
fn a_receiver_taking_tom_from_the_first_plan_plays_tom() {
    use crate::outputs_tests::{LEVELS, MultiOut, Seen, scene};
    let (mut s, src, rs) = scene();
    s.track_mut(rs[0]).unwrap().audio_from = None;
    s.track_mut(rs[2]).unwrap().audio_from = None;
    let r = rs[1];
    s.track_mut(r).unwrap().mixer.output = Route::Main;
    let output = &mut s.track_mut(r).unwrap().audio_from.as_mut().unwrap().output;
    output.index = 3;
    output.id = Some(103);
    output.name = "Tom".into();
    let mut rig = PlanRig::new(64).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default()));
    rig.publish(&s);
    let want: Vec<f32> = (0..64u64).map(|n| LEVELS[2] * (1 + n % 5) as f32).collect();
    assert_eq!(rig.render(0)[0], want);
}

/// A pure 64-sample delay that reports its latency (channels up to two).
struct Delay64 {
    info: &'static transit_dsp::PluginInfo,
    ring: [[f32; 64]; 2],
    at: usize,
}

impl Plugin for Delay64 {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.info
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.ring = [[0.0; 64]; 2];
        self.at = 0;
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn latency(&self) -> usize {
        64
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for i in 0..frames {
            for (c, ch) in io.iter_mut().enumerate().take(2) {
                let out = self.ring[c][self.at];
                self.ring[c][self.at] = ch[i];
                ch[i] = out;
            }
            self.at = (self.at + 1) % 64;
        }
    }
}

/// Where a keyed insert first saw its own input and its key above one half, in frames it processed.
#[derive(Default)]
struct Arrivals {
    main: std::sync::atomic::AtomicI64,
    key: std::sync::atomic::AtomicI64,
}

/// A keyed insert that records the frames its input and its key carry an impulse, passing its input.
struct Coincidence {
    info: &'static transit_dsp::PluginInfo,
    frame: i64,
    seen: Arc<Arrivals>,
}

impl Plugin for Coincidence {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.info
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], frames: usize) {
        self.frame += frames as i64;
    }
    fn process_with_key(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        use std::sync::atomic::Ordering::Relaxed;
        for i in 0..frames {
            let at = self.frame + i as i64;
            if io.first().is_some_and(|c| c[i] > 0.5) && self.seen.main.load(Relaxed) < 0 {
                self.seen.main.store(at, Relaxed);
            }
            if key.first().is_some_and(|c| c[i] > 0.5) && self.seen.key.load(Relaxed) < 0 {
                self.seen.key.store(at, Relaxed);
            }
        }
        self.frame += frames as i64;
    }
}

/// A mono audio track playing one impulse of 1.0 at frame 496, from its own source `id`.
fn impulse_track(s: &mut Session, id: u64, name: &str) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let mut ch = vec![0.0f32; 4_096];
    ch[496] = 1.0;
    s.pool.insert(
        transit_model::SourceId(id),
        Arc::new(transit_model::SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![ch] })),
    );
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, transit_model::SourceId(id), 0, 0, 4_096));
    t
}

/// Render frames 0 to 639 in 64-frame blocks of the Kick/Bass scene; with `edit`, an unrelated
/// empty bus and aux are published at frame 512. Where the keyed insert saw (its input, its key).
fn keyed_run(edit: bool) -> (i64, i64) {
    use transit_model::{KeyFrom, KeySource, Tap};
    let mut s = Session::default();
    s.edit.click = false;
    s.edit.delay_compensation = true;
    let kick = impulse_track(&mut s, 901, "Kick");
    s.track_mut(kick).unwrap().mixer.output = Route::None;
    let bass = impulse_track(&mut s, 902, "Bass");
    {
        let t = s.track_mut(bass).unwrap();
        t.mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
        let mut keyed = transit_model::Insert::new("gain");
        keyed.key = Some(KeySource { from: KeyFrom::Track(kick), tap: Tap::Post });
        t.mixer.inserts[1] = Some(keyed);
    }
    let seen = Arc::new(Arrivals::default());
    seen.main.store(-1, std::sync::atomic::Ordering::Relaxed);
    seen.key.store(-1, std::sync::atomic::Ordering::Relaxed);
    let info = transit_dsp::create("gain").unwrap().info();
    let mut rig = PlanRig::new(64).fake(bass, 0, Delay64 { info, ring: [[0.0; 64]; 2], at: 0 }).fake(
        bass,
        1,
        Coincidence { info, frame: 0, seen: Arc::clone(&seen) },
    );
    rig.publish(&s);
    for b in 0..10i64 {
        if edit && b == 8 {
            let mut more = s.clone();
            let bus = more.add_bus("Unrelated", ChannelFormat::Stereo);
            let aux = more.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Unrelated aux"));
            more.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
            rig.publish(&more);
        }
        let _ = rig.render(b * 64);
    }
    let at = |a: &std::sync::atomic::AtomicI64| a.load(std::sync::atomic::Ordering::Relaxed);
    (at(&seen.main), at(&seen.key))
}

// Audit 2026-12-12 A3-F3. 48 kHz, 64-frame blocks, PDC on. Bass carries a 64-sample delay before a
// keyed insert; Kick (zero latency) keys it; both play an impulse at frame 496, so the keyed
// insert sees both at frame 560. An unrelated empty bus and aux published at frame 512 (new plan
// tables, Bass and Kick unchanged) must not lose the key's pending impulse: the insert still sees
// both at 560, as in the uninterrupted run.
#[test]
#[ignore = "audit 2026-12-12 A3-F3: reproduces a defect; unignore with the fix"]
fn an_unrelated_structural_edit_keeps_a_pending_early_key_aligned_with_its_audio() {
    let reference = keyed_run(false);
    let edited = keyed_run(true);
    eprintln!("A3-F3 observed: (input, key) arrival frames: uninterrupted {reference:?}, with the edit at 512 {edited:?}");
    assert_eq!(reference, (560, 560), "the fixture: both impulses meet at 560 without the edit");
    assert_eq!(edited, (560, 560), "the edit at 512 keeps the key's impulse at 560");
}

/// The control for the A3-F3 reproduction: without the edit, the delayed input and the
/// compensated key meet at frame 560.
#[test]
fn an_uninterrupted_keyed_run_meets_its_key_at_the_delayed_frame() {
    assert_eq!(keyed_run(false), (560, 560));
}

/// Main's gain on a mono track (center pan, -3 dB law).
const PAN: f32 = 0.707_945_8;

// Audit 2026-12-12 A5-F1. Playing, 48 kHz, 512-frame blocks, four audio strips each with a 0.5
// clip; track A is unarmed with Input Monitoring on and a live input of 0.25. After A's gate rests
// on its input, Input Monitoring off is published together with a new silent track (structural
// adoption). The transition block must crossfade from the input to the clip over 240 samples on
// the render workers exactly as on the serial path: its first sample has A at
// 0.25 * 239/240 + 0.5 * 1/240 = 0.2510417 (plus the three other clips). Worker counts 0 (the pool
// path inline), 1, 2, 4 and 8; the plain pool and the task graph.
#[test]
#[ignore = "audit 2026-12-12 A5-F1: reproduces a defect; unignore with the fix"]
fn input_monitoring_off_crossfades_the_live_input_on_render_workers_as_on_the_serial_path() {
    let _switch = crate::strip_pool::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut s = Session::default();
    s.edit.click = false;
    let tracks: Vec<TrackId> = (0..4).map(|_| add_dc_track(&mut s, 0.5, 48_000)).collect();
    let a = tracks[0];
    s.track_mut(a).unwrap().mixer.input_monitor = true;
    let mut off = s.clone();
    off.track_mut(a).unwrap().mixer.input_monitor = false;
    off.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let a_first = 0.25 * 239.0 / 240.0 + 0.5 / 240.0;
    let want_first = (3.0 * 0.5 + a_first) * PAN;
    let mut failures = Vec::new();
    for graph in [false, true] {
        for workers in [0usize, 1, 2, 4, 8] {
            let what = format!("graph {graph}, {workers} workers");
            let mut reference = PlanRig::new(512);
            let mut rig = PlanRig::new(512);
            for r in [&mut reference, &mut rig] {
                r.publish(&s);
                r.eng.input = vec![vec![0.25; 512]];
            }
            rig.eng.start_render_workers_with(64, workers);
            rig.eng.seed_strip_costs(std::time::Duration::from_nanos(1));
            rig.eng.set_strip_deadline(Some(std::time::Duration::from_secs(60)));
            let block = |rig: &mut PlanRig, reference: &mut PlanRig, pos: i64| {
                MixEngine::force_graph(graph);
                MixEngine::force_tail(false);
                MixEngine::force_serial(false);
                crate::render_pool::mark_audio_thread();
                let out = rig.render(pos);
                crate::render_pool::unmark_audio_thread();
                MixEngine::force_serial(true);
                let serial = reference.render(pos);
                (out, serial, rig.eng.block_overruns())
            };
            for pos in [0, 512, 1024] {
                let _ = block(&mut rig, &mut reference, pos);
            }
            for r in [&mut reference, &mut rig] {
                r.publish(&off);
            }
            rig.eng.seed_strip_costs(std::time::Duration::from_nanos(1));
            let (out, serial, overruns) = block(&mut rig, &mut reference, 1536);
            MixEngine::force_graph(false);
            eprintln!("A5-F1 observed, {what}: first sample workers {} serial {} want {want_first}; overruns {overruns}", out[0][0], serial[0][0]);
            if (serial[0][0] - want_first).abs() > 1e-5 {
                failures.push(format!("{what}: the serial path's first sample {} is not {want_first}", serial[0][0]));
            }
            if out != serial {
                let first_diff = out[0].iter().zip(&serial[0]).position(|(x, y)| x != y);
                failures.push(format!("{what}: workers differ from serial from sample {first_diff:?}: {} vs {}", out[0][0], serial[0][0]));
            }
            if overruns != 0 {
                failures.push(format!("{what}: {overruns} overruns"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
