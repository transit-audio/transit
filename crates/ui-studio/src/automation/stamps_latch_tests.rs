//! #847 with a real mix: a Latch track that leaves and returns in one pass. The lanes the mix reports
//! are written where they are named to it, so what counts is that the returned track's lane is not
//! named again before a new touch.

use super::*;

/// Volume is latched, its track goes to Read and back to Latch in a pass that another track keeps
/// going, and 20 blocks later the control is touched again. The lane is named to the mix before it
/// left and after the new touch, and in no block between; there its old points stay, bit for bit, and
/// after the touch they are replaced.
///
/// Expected failure before the fix: the lane is named again in the first block after the return, and
/// the old points from there on are gone.
#[test]
fn a_latched_lane_is_named_again_only_after_a_new_touch() {
    let mut t = T::new();
    t.app.auto.stamps.seam = true;
    t.app.ui.thin_after_write = false;
    let a = t.track("audio", "A");
    let b = t.track("audio", "B");
    for at in old_points() {
        set_point(&mut t, a, at, OLD);
    }
    t.app.heard.seam =
        Some(crate::host::heard::Heard { position: FLOOR, time: FLOOR, approximate: false, playing: true, generation: 1, ordinal: Some(FLOOR) });
    mode(&mut t, &[a], "latch");
    mode(&mut t, &[b], "write");
    t.frames(2);
    t.key("Space");
    assert!(t.app.is_playing());
    let touch = |t: &mut T| {
        t.app.auto.stamps.seam_touch.push((a, Lane::Volume));
        t.still(1);
    };
    touch(&mut t);
    let named = |mix: &Mix, i: usize| mix.blocks[i].1.iter().any(|(id, w)| *id == a && *w);
    let mut mix = Mix::new();
    mix.run_to(&mut t, 30_208);
    let left = mix.blocks.len();
    assert!(named(&mix, left - 1), "latched");
    mode(&mut t, &[a], "read");
    mix.run_to(&mut t, 30_208 + 20 * BLOCK as i64);
    mode(&mut t, &[a], "latch");
    let back = mix.blocks.len();
    mix.run_to(&mut t, 30_208 + 40 * BLOCK as i64);
    let again = mix.blocks.len();
    assert!((back..again).all(|i| !named(&mix, i)), "back in Latch, the lane waits for a touch");
    touch(&mut t);
    mix.run_to(&mut t, 30_208 + 56 * BLOCK as i64);
    let end = mix.blocks.last().unwrap().0;
    assert!((again + 1..mix.blocks.len()).all(|i| named(&mix, i)), "and goes on after it");
    t.app.run("transport.stop", json!({})).unwrap();
    mix.block(&mut t, true);
    t.still(STOP_FRAMES);
    let points = t.points(a, &AutoParam::Volume);
    let first = (left..again).find(|i| !named(&mix, *i)).unwrap();
    let (g0, g1) = (mix.blocks[first].0, mix.blocks[again].0);
    let kept: Vec<i64> = old_points().into_iter().filter(|p| *p > g0 && *p < g1).collect();
    assert!(kept.len() >= 30, "old points while it was away and while it waited: {kept:?}");
    for p in kept {
        assert!(points.contains(&(p, OLD)), "the old point at {p} in [{g0}, {g1}) is kept: {points:?}");
    }
    let from = mix.blocks[again + 2].0;
    let replaced: Vec<i64> = old_points().into_iter().filter(|p| *p > from && *p < end).collect();
    assert!(replaced.len() >= 5, "{replaced:?}");
    assert!(replaced.iter().all(|p| !points.contains(&(*p, OLD))), "written on after the new touch, from {from} to {end}: {points:?}");
}
