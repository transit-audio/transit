//! Reset and layout-change parity (#869): `reset()` and `set_channels` on the shipping [`LiveLoudness`]
//! against the frozen pre-#869 meter driven by the same calls, compared after every `process` call, and a
//! reset meter against a fresh one fed the same continuation. Child module of the parity gate; reuses its
//! signals and helpers. The parent module's note on the base-10 logarithm applies here too: equal bits are
//! what these tests verify, not what the construction guarantees. Summary rows print as `RESET|...` and
//! `SETCH|...`. Test only.

use super::*;

fn sub_len(sr: u32) -> usize {
    secs(sr, 0.1)
}

/// Program A: loud noise, a quieter sine, quiet noise (9 s), so the histogram holds several bins.
fn program_a(sr: u32, ch: usize, len: usize) -> Planar {
    let full = cat(&[
        noise(61, ch, dbfs(-14.0), secs(sr, 3.0)),
        sine(sr, ch, 1000.0, dbfs(-30.0), secs(sr, 3.0)),
        noise(62, ch, dbfs(-45.0), secs(sr, 3.0)),
    ]);
    truncate(&full, len)
}

/// Program B: a different level history, 4.5 s.
fn program_b(sr: u32, ch: usize) -> Planar {
    cat(&[noise(71, ch, dbfs(-23.0), secs(sr, 1.5)), sine(sr, ch, 440.0, dbfs(-50.0), secs(sr, 2.0)), noise(72, ch, dbfs(-18.0), secs(sr, 1.0))])
}

type PosFn = fn(usize) -> usize;

/// Feeds A up to each position, resets `resets` times, feeds B: in lockstep with the frozen meter, and equal
/// to a fresh meter fed only B.
fn run_positions(group: &str, positions: &[(&str, PosFn)], resets: usize) {
    for sr in [44_100u32, 48_000, 96_000] {
        for ch in [1usize, 2, 6] {
            let b = program_b(sr, ch);
            for (name, at) in positions {
                let a = program_a(sr, ch, at(sub_len(sr)));
                let blocks: &[usize] = if sr == 48_000 { &[512, 333] } else { &[512] };
                for &blk in blocks {
                    let label = format!("{group} {name} {sr} {ch}ch");
                    let (mut live, mut old) = (LiveLoudness::new(sr as f32, ch), Legacy::new(sr as f32, ch));
                    lockstep(&label, &mut live, &mut old, &a, blk);
                    for _ in 0..resets {
                        live.reset();
                        old.reset();
                        assert_eq!(live_out(&live), (None, 0), "{label}: reset clears the reading");
                        assert_eq!(live_out(&live), legacy_out(&old), "{label}");
                    }
                    let after = lockstep(&label, &mut live, &mut old, &b, blk);
                    let (mut fresh, mut fresh_old) = (LiveLoudness::new(sr as f32, ch), Legacy::new(sr as f32, ch));
                    assert_eq!(after, lockstep(&label, &mut fresh, &mut fresh_old, &b, blk), "{label} block {blk}: reset against fresh");
                }
                println!("RESET|{group}|{name}|{sr}|{ch}ch|reset at frame {}|bit-identical to the pre-#869 meter and to a fresh meter", a[0].len());
            }
        }
    }
}

#[test]
fn reset_at_window_boundaries() {
    run_positions(
        "boundary",
        &[
            ("first window complete", |s| 4 * s),
            ("populated 9 steps", |s| 9 * s),
            ("populated 80 steps", |s| 80 * s),
            ("one frame before a boundary", |s| 9 * s - 1),
            ("one frame after a boundary", |s| 9 * s + 1),
        ],
        1,
    );
}

#[test]
fn reset_mid_step() {
    run_positions(
        "mid step",
        &[("partial, no block", |s| 3 * s + 17), ("populated, half a step", |s| 12 * s + s / 2), ("populated, a third", |s| 55 * s + s / 3)],
        1,
    );
}

#[test]
fn reset_empty_repeated_and_long_history() {
    run_positions("empty and double", &[("empty", |_| 0), ("double, populated", |s| 30 * s + 11)], 2);
    run_positions("long history", &[("populated 89 steps", |s| 89 * s + 7)], 1);
}

/// A sequence of `(requested count, frames as a function of the step length)` segments. Before each segment
/// after the first, both meters get `set_channels(requested)`, whatever the count was; a request that lands
/// on the current count (directly or clamped) must change nothing, a different one must clear the reading.
fn sequence(name: &str, segs: &[(usize, PosFn)]) {
    for sr in [44_100u32, 48_000, 96_000] {
        let sub = sub_len(sr);
        let (mut live, mut old) = (LiveLoudness::new(sr as f32, segs[0].0), Legacy::new(sr as f32, segs[0].0));
        for (i, (request, len)) in segs.iter().enumerate() {
            let label = format!("{name} {sr} step {i} request {request}");
            if i > 0 {
                let (before, width) = (live_out(&live), live.channels());
                live.set_channels(*request);
                old.set_channels(*request);
                if live.channels() == width {
                    assert_eq!(live_out(&live), before, "{label}: same count changed the reading");
                } else {
                    assert_eq!(live_out(&live), (None, 0), "{label}: a new layout starts empty");
                }
            }
            assert_eq!(live.channels(), (*request).clamp(1, crate::loudness::CHANNELS), "{label}");
            let ch = live.channels();
            let seg = noise(100 + i as u64, ch, dbfs(-18.0 - 6.0 * i as f64), len(sub));
            let out = lockstep(&label, &mut live, &mut old, &seg, 512);
            println!("SETCH|{name}|{sr}|step {i} {ch}ch|{out:?}");
        }
    }
}

#[test]
fn set_channels_two_six_two_mid_step() {
    sequence("2-6-2 mid step", &[(2, |s| 55 * s + s / 3), (6, |s| 40 * s + s / 2 + 7), (2, |s| 12 * s + 1)]);
}

#[test]
fn set_channels_two_six_two_at_boundaries() {
    sequence("2-6-2 at boundaries", &[(2, |s| 9 * s), (6, |s| 8 * s), (2, |s| 4 * s)]);
}

#[test]
fn set_channels_weights_follow_the_new_count() {
    sequence("6-8-6-1-16", &[(6, |s| 20 * s + 5), (8, |s| 20 * s + 5), (6, |s| 20 * s + 5), (1, |s| 10 * s), (16, |s| 10 * s + 3)]);
}

#[test]
fn set_channels_same_count_continues() {
    sequence("2-2-2", &[(2, |s| 20 * s + 3), (2, |s| 20 * s + 3), (2, |s| 7 * s)]);
    sequence("1-0-1 clamped", &[(1, |s| 20 * s + 3), (0, |s| 20 * s + 3), (1, |s| 7 * s)]);
    sequence("16-99-16 clamped", &[(16, |s| 12 * s + 3), (99, |s| 12 * s + 3), (16, |s| 7 * s)]);
    sequence("6-6 mid step", &[(6, |s| 20 * s + s / 2), (6, |s| 20 * s)]);
}

/// Layout changes that move the last weighted lane up and back down (a library that skips trailing zero-weight
/// lanes recomputes where it stops at each weight reset).
#[test]
fn set_channels_last_weighted_lane_up_and_down() {
    sequence("2-16-2", &[(2, |s| 20 * s + 7), (16, |s| 12 * s + s / 2), (2, |s| 12 * s + 3)]);
    sequence("6-8-6-1", &[(6, |s| 20 * s + 5), (8, |s| 12 * s + 1), (6, |s| 12 * s + s / 3), (1, |s| 10 * s)]);
}
