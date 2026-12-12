//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::tests::PlanRig;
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
