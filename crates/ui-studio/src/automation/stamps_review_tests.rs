//! The review of #614 steps 4.2 and 4.2b, executed (coordination/codex-review-614-step-4-2.md,
//! CR1 to CR6): each counterexample as the reviewer derived it, through the real mix and the real
//! interface ([`Real`]); the second write is counted at the interface's write boundary and a lost
//! End is read as the missing point of its application and the lane's value at its position.
//!
//! All six were red at 1b7549d2 exactly as the review derived them. Form (as the oracle's property
//! tests): `#[should_panic]` with `expected` set to the failure the defect produces, prefixed
//! "RED UNTIL"; any other failure does not match and fails the test. The commit that fixes the
//! defect's class removes the attribute.

use super::*;

/// One callback of one block: ridden, rendered at `pos`, everything rendered presented, released.
fn step(m: &mut Real, t: &mut T, n: usize, pos: i64, vol: f32) {
    m.ride(t, vol, None);
    m.render(t, n, pos);
    m.present(m.k);
    m.deliver(t);
}

/// CR1: a jump at an INTERIOR floor crossing. Blocks of 512, the pass's floor at 512, W's stage
/// 480 behind (not block aligned), the material jumping at source ordinal 512 (the block at render
/// ordinal 512 plays position 5,000): the stage's block from render ordinal 512 reads source
/// ordinals 32 to 543, and both the jump and the floor crossing fall at its index 480 (render
/// ordinal 992). One point is written for that application.
#[test]
#[should_panic(expected = "RED UNTIL the producer fix of its class (r7): CR1: an application written more than once: [(Volume, 992, [5000, 5000])]")]
fn cr1_a_jump_at_an_interior_floor_crossing_writes_one_point() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 512, false);
    m.own.store(480, Ordering::Relaxed);
    for (j, pos) in [0, 5_000, 5_512, 6_024, 6_536].into_iter().enumerate() {
        step(&mut m, &mut t, 512, pos, -1.0 - j as f32);
    }
    let again = m.again(&t);
    assert!(
        again.is_empty(),
        "RED UNTIL the producer fix of its class (r7): CR1: an application written more than once: {again:?}; reports {:?}",
        m.trace()
    );
}

/// CR2: a cut before an in-block jump. Blocks of 64, W's stage 32 behind, no padding after it;
/// the material jumps at source ordinal 512 (the block at render ordinal 512 plays position 5,000,
/// so the stage meets the jump at that block's index 32). Presented through output 527, then the
/// Stop: the cut End at `r` 527 (`k` 495) closes the run before the jump. It is written, at
/// position 495, with the value performed there.
#[test]
#[should_panic(expected = "RED UNTIL the producer fix of its class (r7): CR2: the cut End of application 527 is written at 495")]
fn cr2_a_cut_before_an_interior_jump_ends_the_run_it_belongs_to() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 0, false);
    m.own.store(32, Ordering::Relaxed);
    for j in 0..8 {
        step(&mut m, &mut t, 64, 64 * j, -1.0 - (j % 4) as f32);
    }
    m.ride(&mut t, -9.0, None);
    m.render(&mut t, 64, 5_000);
    m.present(528);
    m.stop(&mut t);
    let v = m.blocks.iter().find(|b| b.k0 == 448).unwrap().vol;
    assert_eq!(m.position(&t, 495), Some(495), "the scenario: source ordinal 495 plays position 495");
    let at = m.writes(&t, StampLane::Volume, 527);
    assert_eq!(
        at,
        vec![495],
        "RED UNTIL the producer fix of its class (r7): CR2: the cut End of application 527 is written at 495; reports {:?}",
        m.trace()
    );
    assert_eq!(m.value(&t, &AutoParam::Volume, 495), Some(v), "CR2: the performed value at 495");
}

/// CR3: a cached End of one lane must not discharge another lane's. Blocks of 64, 64 samples of
/// padding after W's stage, W writing Volume and (while touched) Mute; at the first block that no
/// longer names Mute (B), the cached Mute End of the block before (A) goes out; presented through
/// A's output only, then the Stop: Volume's cut End at A's last application is written.
#[test]
#[should_panic(expected = "RED UNTIL the producer fix of its class (r7): CR3: Volume's End at A's last application 255 is written: []")]
fn cr3_one_lanes_end_never_discharges_anothers() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 0, false);
    m.other.store(64, Ordering::Relaxed);
    let mut j = 0i64;
    loop {
        assert!(j < 40, "Mute never stopped being named: {:?}", m.trace());
        let named = m.blocks.last().is_some_and(|b| b.names(m.w, &AutoParam::Mute));
        m.ride(&mut t, -1.0 - (j % 4) as f32, (j < 3).then_some(true));
        if named && !m.will_name(&t, &AutoParam::Mute) {
            break;
        }
        m.render(&mut t, 64, 64 * j);
        m.present(m.k);
        m.deliver(&mut t);
        j += 1;
    }
    // B: Volume only; presented through A's output (A's last application `r` = B's start - 1).
    let a_last = m.k - 1;
    m.render(&mut t, 64, 64 * j);
    m.present(m.k);
    m.stop(&mut t);
    let at = m.writes(&t, StampLane::Volume, a_last);
    assert_eq!(
        at.len(),
        1,
        "RED UNTIL the producer fix of its class (r7): CR3: Volume's End at A's last application {a_last} is written: {at:?}; reports {:?}",
        m.trace()
    );
}

/// CR4: a tempo re-anchor must not stand for a published End. A ticks-timebase W, 64 samples of
/// padding, blocks of 64; three blocks (the last, A, ends at render ordinal 191), then a tempo edit
/// adopted live and re-anchored at A's end; B renders on under the new map; presented through A's
/// output (frontier 256), then the Stop. A's last application (`r` 191) ends the run: written.
#[test]
#[should_panic(expected = "RED UNTIL the producer fix of its class (r7): CR4: the Stop's End at A's last application 191 is written: []")]
fn cr4_a_re_anchor_is_no_proof_of_a_published_end() {
    let mut t = T::new();
    t.app.engine.session_mut().tempo = transit_time::TempoMap::new(120.0, 4, 4).unwrap();
    let mut m = Real::new(&mut t, 0, true);
    m.other.store(64, Ordering::Relaxed);
    for j in 0..3 {
        step(&mut m, &mut t, 64, 64 * j, -1.0 - j as f32);
    }
    let at = m.tempo(&mut t, 60.0, 192);
    m.ride(&mut t, -7.0, None);
    m.render(&mut t, 64, at);
    m.present(256);
    m.stop(&mut t);
    let w = m.writes(&t, StampLane::Volume, 191);
    assert_eq!(
        w.len(),
        1,
        "RED UNTIL the producer fix of its class (r7): CR4: the Stop's End at A's last application 191 is written: {w:?}; reports {:?}",
        m.trace()
    );
}

/// CR5: two cut Starts generated independently for one application. Blocks of 512; Main's
/// padding grows 0 to 512 at render ordinal 2,048 (W's path is unproven until the block from 2,560
/// settles: its cut Start is held at output 3,072); rendered through 3,072 and presented to 3,055
/// when the converter restarts (discarding `[3,055, 3,072)`: the Locate's cut Start at output 3,072
/// is the same application); then presented on. One point for that application.
#[test]
#[should_panic(expected = "RED UNTIL the producer fix of its class (r7): CR5: an application written more than once: [(Volume, 2560, [2560, 2560])]")]
fn cr5_two_cut_starts_of_one_application_write_one_point() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 0, false);
    for j in 0..4 {
        step(&mut m, &mut t, 512, 512 * j, -1.0 - j as f32);
    }
    m.other.store(512, Ordering::Relaxed);
    step(&mut m, &mut t, 512, 2_048, -5.0);
    m.ride(&mut t, -6.0, None);
    m.render(&mut t, 512, 2_560);
    m.present(3_055);
    m.locate();
    m.deliver(&mut t);
    for j in 6..9 {
        step(&mut m, &mut t, 512, 512 * j, -1.0 - j as f32);
    }
    m.stop(&mut t);
    let again = m.again(&t);
    assert!(
        again.is_empty(),
        "RED UNTIL the producer fix of its class (r7): CR5: an application written more than once: {again:?}; reports {:?}",
        m.trace()
    );
}

/// CR6: a jump's End at the block boundary must carry its own block's output delay. Blocks of
/// 512; at render ordinal 2,048 the material jumps (position 100,000) and Main's padding grows 0
/// to 960 at once; application 2,047 (`k` 2,047, presented at output 2,047) ends the run; the next
/// block renders and the Stop comes at frontier 2,560. The End at 2,047 is written.
#[test]
#[should_panic(expected = "RED UNTIL the producer fix of its class (r7): CR6: the End of application 2,047 is written: []")]
fn cr6_a_jump_end_keeps_its_own_blocks_confirmation() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 0, false);
    for j in 0..4 {
        step(&mut m, &mut t, 512, 512 * j, -1.0 - j as f32);
    }
    m.other.store(960, Ordering::Relaxed);
    m.ride(&mut t, -5.0, None);
    m.render(&mut t, 512, 100_000);
    m.present(2_560);
    m.stop(&mut t);
    let w = m.writes(&t, StampLane::Volume, 2_047);
    assert_eq!(
        w.len(),
        1,
        "RED UNTIL the producer fix of its class (r7): CR6: the End of application 2,047 is written: {w:?}; reports {:?}",
        m.trace()
    );
}
