//! ADR 0058's grab rule as amended ("Preserve the acquired origin throughout the relative gesture,
//! including delayed snapshot adoption"): a structural plan adoption mid-gesture.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::heard_tests::Latent;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_model::{AutomationMode, Grab, Insert, SendSlot};

const BLOCK: usize = 512;

/// A Touch grab of a track's Volume over a falling lane (0 dB to -48 dB over 192,000 samples), held
/// while a structural plan is adopted twice (an insert added, a send added: a routing change) and the insert's
/// latency changes from 960 to 1,200 samples. The origin is taken once, where the stage took the
/// control over, and the stage then holds it: the gain heard (the track's output level, a steady
/// source) does not step at any adoption, and the stamps carry one Took for the gesture.
/// Negative control: `move_strip` without `new.grab = old.grab`: each adoption takes the origin
/// again from the lane further on, so the gain steps down at each (a Took per adoption).
#[test]
fn a_grab_held_across_adoptions_and_a_latency_change_keeps_its_origin() {
    let latency = Arc::new(AtomicUsize::new(960));
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let t = add_dc_track(&mut s, 0.5, 400_000);
    let mut rig = PlanRig::new(BLOCK);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.inserts[0] = Some(Insert::new("gain"));
    tr.automation.push(crate::fader_tests::lane(AutoParam::Volume, &[(0, 0.0), (192_000, -48.0)]));
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.mixer.writing = vec![AutoParam::Volume];
    rig.fakes.push((t, 0, Box::new(Latent(Arc::clone(&latency)))));
    s.write_serial = 1;
    rig.publish(&s);
    let mut rx = rig.eng.write_stamps();
    let mut pos = 0i64;
    let mut heard = Vec::new();
    let run_to = |rig: &mut PlanRig, to: i64, pos: &mut i64, heard: &mut Vec<(i64, f32)>| {
        while *pos < to {
            let out = rig.render(*pos);
            heard.push((*pos, out[0].iter().fold(0.0f32, |m, x| m.max(x.abs()))));
            *pos += BLOCK as i64;
        }
    };
    run_to(&mut rig, 8_192, &mut pos, &mut heard);
    // The grab: the control held, its gesture shown at -2 dB.
    let m = &mut s.track_mut(t).unwrap().mixer;
    m.touched = vec![AutoParam::Volume];
    m.grab = Some(Grab { id: 1, shown_db: -2.0 });
    s.write_serial += 1;
    rig.publish(&s);
    run_to(&mut rig, 12_288, &mut pos, &mut heard);
    let first_held = heard.len();
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("gain"));
    s.write_serial += 1;
    rig.publish(&s);
    run_to(&mut rig, 16_384, &mut pos, &mut heard);
    let bus = s.add_bus("b", transit_model::ChannelFormat::Mono);
    s.track_mut(t).unwrap().mixer.sends[0] = Some(SendSlot::new(transit_model::Route::Bus(bus)));
    s.write_serial += 1;
    rig.publish(&s);
    run_to(&mut rig, 20_480, &mut pos, &mut heard);
    latency.store(1_200, Ordering::Relaxed);
    run_to(&mut rig, 24_576, &mut pos, &mut heard);
    let mut got = Vec::new();
    rx.drain(&mut got);
    let took: Vec<(u64, i64, f32)> = got.iter().filter(|x| x.kind == StampKind::Took).map(|x| (x.grab, x.at, x.origin_db)).collect();
    // The gain heard: steady from the first block after the first adoption on (the first blocks
    // carry the takeover itself).
    let held = &heard[first_held + 1..];
    let (lo, hi) = held.iter().fold((f32::MAX, 0.0f32), |(lo, hi), (_, v)| (lo.min(*v), hi.max(*v)));
    assert!(hi > 0.0 && (hi - lo) / hi < 1e-3, "the gain heard steps across the adoptions: {lo}..{hi} in {held:?}");
    assert_eq!(took.len(), 1, "one origin for the gesture: {took:?}");
}
