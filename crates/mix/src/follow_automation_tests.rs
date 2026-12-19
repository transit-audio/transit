//! Automation while transit follows an external clock (ADR 0043, clock follow slice 2): each lane is
//! read at its musical place, so a move drawn at bar 3 happens when the master reaches bar 3 at any
//! followed tempo. Driven directly: the engine renders blocks whose musical span (`follow_span`) is
//! the followed tempo's share of the saved one. Writing automation while following is not in this
//! slice (recording and writing are slice 7's).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::Mutex;
use transit_model::{AutomationMode, Insert};
use transit_time::TempoMap;

const BLOCK: usize = 256;
/// One bar at 120 BPM in 4/4 at 48 kHz.
const BAR: Samples = 96_000;

/// The session sample frame `f` of a run of blocks from 0 each covering `span` reads.
fn place(f: usize, span: i64) -> i64 {
    (f / BLOCK) as i64 * span + ((f % BLOCK) as i64 * span) / BLOCK as i64
}

/// A 120 BPM session with a DC audio track whose fader is automated: 0 dB to bar 3, a ramp to
/// -30 dB at bar 4; its pan from hard left at bar 2 to 0.5 right at bar 4; its Mute lane on over
/// bar 5 and off again at bar 6.
fn faded() -> Session {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    // Long enough to sound through the run at 60: while following a clip plays at unit speed.
    let t = add_dc_track(&mut s, 0.5, 16 * BAR as usize);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    let volume = tr.lane_mut(&AutoParam::Volume);
    for (at, db) in [(0, 0.0), (2 * BAR, 0.0), (3 * BAR, -30.0)] {
        volume.set_point(at, db);
    }
    let pan = tr.lane_mut(&AutoParam::Pan(0));
    for (at, x) in [(0, -1.0), (BAR, -1.0), (3 * BAR, 0.5)] {
        pan.set_point(at, x);
    }
    let mute = tr.lane_mut(&AutoParam::Mute);
    for (at, on) in [(0, 0.0), (4 * BAR, 1.0), (5 * BAR, 0.0)] {
        mute.set_point(at, on);
    }
    s
}

/// `frames` output frames of `s` from 0, blocks covering `span` session samples (`None`: not
/// following); the first output channel.
fn render(s: &Session, frames: usize, span: Option<i64>) -> Vec<f32> {
    let mut rig = PlanRig::new(BLOCK);
    rig.publish(s);
    rig.render(-10_000_000);
    let (mut out, mut pos) = (Vec::with_capacity(frames + BLOCK), 0);
    while out.len() < frames {
        rig.eng.follow_span = span;
        out.extend_from_slice(&rig.render(pos)[0]);
        pos += span.unwrap_or(BLOCK as i64);
    }
    out.truncate(frames);
    out
}

/// Followed at 180 and at 60 against the saved 120: at every output frame the fader's ramp, the
/// pan and the Mute lane's gate are what the session plays, not following, at the session sample that frame
/// has reached musically; so the ramp starts on bar 3, the mute falls on bar 5 and lifts on bar 6
/// at the followed tempo (the reference evaluates the same lanes one sample per frame).
#[test]
fn fader_and_mute_lanes_are_read_at_their_musical_place_while_following() {
    let s = faded();
    let plain = render(&s, 6 * BAR as usize, None);
    assert!(plain[2 * BAR as usize] > plain[3 * BAR as usize] * 10.0, "the reference ramp does not fall");
    assert!(plain[4 * BAR as usize + 1_000] == 0.0 && plain[5 * BAR as usize + 1_000] != 0.0, "the reference mute");
    for (what, span) in [("180", BLOCK as i64 * 3 / 2), ("60", BLOCK as i64 / 2)] {
        let frames = (6 * BAR * BLOCK as i64 / span) as usize - BLOCK;
        let got = render(&s, frames, Some(span));
        for (f, &x) in got.iter().enumerate() {
            let p = place(f, span) as usize;
            let want = plain[p];
            assert!(
                (x - want).abs() <= want.abs() * 1e-6 + 1e-9,
                "{what} against 120: frame {f} (session sample {p}) plays {x}, the lanes there give {want}"
            );
        }
    }
}

/// An instrument that records each timed parameter breakpoint (block number, offset, value).
struct Points {
    seen: Arc<Mutex<Vec<(usize, u32, f32)>>>,
    block: usize,
}

impl Plugin for Points {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn set_param_at(&mut self, offset: u32, _: &str, value: f32) -> bool {
        if let Ok(mut seen) = self.seen.try_lock() {
            seen.push((self.block, offset, value));
        }
        true
    }
    fn sample_accurate_params(&self) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(0.0)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
        self.block += 1;
    }
    fn process_status(&self) -> ProcessStatus {
        ProcessStatus::Continue
    }
}

/// The breakpoints a hosted plug-in is sent for its lane with a point at `at` (block, offset).
fn breakpoints(at: Samples, span: Option<i64>, blocks: usize) -> Vec<(usize, u32)> {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    let mut inst = Insert::new("macro_oscillator");
    inst.params.insert("gain".into(), 0.0);
    tr.instrument = Some(inst);
    tr.mixer.automation_mode = AutomationMode::Read;
    let lane = tr.lane_mut(&AutoParam::Plugin { slot: AutoParam::INSTRUMENT_SLOT, param: "gain".into() });
    lane.set_point(0, 0.0);
    lane.set_point(at, 1.0);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut rig = PlanRig::new(BLOCK).fake(t, INSTRUMENT_SLOT, Points { seen: Arc::clone(&seen), block: 0 });
    rig.publish(&s);
    let mut pos = 0;
    for _ in 0..blocks {
        rig.eng.follow_span = span;
        rig.render(pos);
        pos += span.unwrap_or(BLOCK as i64);
    }
    let seen = seen.lock().unwrap();
    seen.iter().filter(|(_, _, v)| *v == 1.0).map(|&(b, o, _)| (b, o)).collect()
}

/// A plug-in parameter's breakpoint 100 samples after bar 3 reaches a sample-accurate plug-in once,
/// at the frame where the followed block reaches it: at 180 against 120 frame 128,067 (block 500,
/// offset 67), at 60 frame 384,200 (block 1,500, offset 200); not following (the control) at
/// 192,100 (block 750, offset 100). Block numbers count the plug-in's process calls from the first.
#[test]
fn a_plugin_breakpoint_arrives_at_the_frame_its_musical_place_is_reached_while_following() {
    let at = 2 * BAR + 100;
    assert_eq!(breakpoints(at, None, 800), [(750, 100)], "not following");
    assert_eq!(breakpoints(at, Some(BLOCK as i64 * 3 / 2), 520), [(500, 67)], "180 against 120");
    assert_eq!(breakpoints(at, Some(BLOCK as i64 / 2), 1_520), [(1_500, 200)], "60 against 120");
}
