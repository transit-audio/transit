//! The clip gain path per sample (ADR 0058, slice G3; issue #517): fades and envelopes anchored to the
//! clip's own first sample, so the rendered gain does not depend on how the timeline is cut into
//! blocks and a bounce equals playback; a fade-out ending at exactly zero; a clip at 0 dB with no fade
//! and no envelope passing its source; a group of breakpoints sharing a time crossed in one step.
//! Expected values come from the closed fade law's definition (exact rationals), from
//! `transit_math`'s conversion of a stored value, or from another render of the same session; nothing
//! is captured from the code under test.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::fader_tests::{bits, render_parts, stereo_dc};
use transit_audio_io::AudioBuffer;
use transit_math::gain::{CLIP_CAP_DB, db_to_gain_f64};
use transit_model::{ClipId, Fade, FadeShape, SourceAudio, SourceId};

/// The first clip of track `t`.
fn first_clip(s: &mut Session, t: TrackId) -> &mut Clip {
    &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0]
}

/// #517's minimal case: a clip of constant 1.0 starting at sample 100 (not a multiple of 32) with a
/// linear fade-in over its first 4,800 samples.
fn case_517() -> Session {
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 9_600, 517);
    let c = first_clip(&mut s, t);
    c.start = 100;
    c.fade_in = Fade { len: 4_800, shape: FadeShape::Linear, curvature: 0.0 };
    s
}

#[test]
fn the_517_case_renders_identically_at_every_block_size_live_and_offline() {
    let s = case_517();
    let len = 100 + 9_600 + 200;
    let mut renders: Vec<(String, Vec<Vec<f32>>)> = Vec::new();
    for b in [64usize, 100, 256, 1024] {
        renders.push((format!("live at {b}"), render_parts(&s, 1024, &[(0, len)], &[b])));
        renders.push((format!("offline at {b}"), render_range(&s, Range::new(0, len as Samples), b)));
    }
    for (what, out) in &renders {
        for c in out {
            assert!(c[..100].iter().all(|&x| x == 0.0), "{what}: silent before the clip");
            // The closed law: clip sample k of the fade-in is k/4799, from exactly 0 to exactly 1.
            for k in 0..4_800usize {
                assert_eq!(c[100 + k].to_bits(), ((k as f64 / 4_799.0) as f32).to_bits(), "{what}: clip sample {k}");
            }
            assert!(c[100 + 4_800..100 + 9_600].iter().all(|&x| x == 1.0), "{what}: exactly 1.0 after the fade");
            assert!(c[100 + 9_600..].iter().all(|&x| x == 0.0), "{what}: silent after the clip");
        }
    }
    let first = bits(&renders[0].1);
    for (what, out) in &renders {
        assert_eq!(bits(out), first, "{what} renders as live at 64");
    }
}

#[test]
fn a_fade_out_ends_at_exactly_zero_at_every_block_size() {
    for shape in FadeShape::ALL {
        for curvature in [0.0, 0.5, -0.75] {
            let mut s = Session::default();
            let t = stereo_dc(&mut s, 1.0, 6_000, 518);
            let c = first_clip(&mut s, t);
            c.start = 77;
            c.gain_db = 3.5;
            c.fade_out = Fade { len: 4_800, shape, curvature };
            let end = 77 + 6_000;
            for b in [1usize, 64, 100, 256, 1024] {
                for out in [render_parts(&s, 1024, &[(0, end + 64)], &[b]), render_range(&s, Range::new(0, end as Samples + 64), b)] {
                    for c in &out {
                        assert_eq!(c[end - 1].to_bits(), 0, "{shape:?} {curvature}, block {b}: the last sample is exactly +0.0");
                        assert!(c[end - 2] > 0.0, "{shape:?} {curvature}, block {b}: the one before is not");
                        assert_eq!(c[77 + 6_000 - 4_800].to_bits(), db_to_gain_f64(3.5, CLIP_CAP_DB).to_bits(), "the fade-out's first sample is 1");
                    }
                }
            }
        }
    }
}

/// `n` frames of integer noise per channel, from a fixed seed.
fn noise(channels: usize, n: usize, seed: u32) -> Vec<Vec<f32>> {
    let mut x = seed;
    (0..channels)
        .map(|_| {
            (0..n)
                .map(|_| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (x >> 8) as f32 / (1u32 << 23) as f32 - 1.0
                })
                .collect()
        })
        .collect()
}

/// A track holding clips of `src` (inserted as source `id`), each `(start, length)` from source frame 0.
fn clips_track(s: &mut Session, src: Vec<Vec<f32>>, id: u64, clips: &[(Samples, Samples)]) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.pool.insert(SourceId(id), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: src })));
    for &(start, length) in clips {
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "n", SourceId(id), 0, start, length));
    }
    t
}

/// Clips with curved fades of every shape overlapping one another, static gains, envelopes with
/// groups sharing a time, stretches at the floor and past the cap, a one-sample fade and a looped clip.
fn partition_scene() -> Session {
    let mut s = Session::default();
    let a = clips_track(&mut s, noise(2, 12_000, 0x0517), 951, &[(37, 5_000), (4_100, 6_000), (9_999, 1)]);
    let b = clips_track(&mut s, noise(1, 8_000, 0x0518), 952, &[(301, 7_000)]);
    let shapes = FadeShape::ALL;
    let clips = &mut s.track_mut(a).unwrap().playlist_mut().unwrap().clips;
    clips[0].gain_db = -4.5;
    clips[0].fade_in = Fade { len: 700, shape: shapes[2], curvature: 0.4 };
    clips[0].fade_out = Fade { len: 900, shape: shapes[3], curvature: -0.3 };
    clips[0].gain_env = vec![(0, -150.0), (311, -138.0), (311, 6.0), (311, -20.0), (1_200, 60.0), (2_000, -144.0), (2_001, 0.0), (4_000, -9.0)];
    clips[1].fade_in = Fade { len: 900, shape: shapes[4], curvature: 0.0 };
    clips[1].fade_out = Fade { len: 6_000, shape: shapes[1], curvature: 0.263_2 };
    clips[1].gain_env = vec![(500, 0.0), (500, -30.0), (3_000, 12.0)];
    clips[1].looping = Some(transit_model::ClipLoop { start: 200, end: 2_500 });
    clips[2].fade_in = Fade { len: 1, shape: shapes[0], curvature: 0.0 };
    let clips = &mut s.track_mut(b).unwrap().playlist_mut().unwrap().clips;
    clips[0].gain_db = 7.0;
    clips[0].fade_in = Fade { len: 2_500, shape: shapes[0], curvature: -1.0 };
    clips[0].fade_out = Fade { len: 4_000, shape: shapes[2], curvature: 1.0 };
    clips[0].gain_env = vec![(0, 0.0), (3_333, -24.0), (6_999, 0.0)];
    s
}

#[test]
fn the_clip_gain_path_is_block_partition_invariant() {
    let s = partition_scene();
    let segments: [(Samples, usize); 3] = [(0, 10_400), (3_001, 1_700), (9_990, 30)];
    let partitions: [&[usize]; 6] = [&[1], &[32], &[97], &[512], &[1024], &[5, 300, 1, 1024, 77, 31, 2, 640]];
    let reference = bits(&render_parts(&s, 1024, &segments, partitions[0]));
    assert!(reference[0].iter().any(|&x| f32::from_bits(x).abs() > 0.1), "the scene sounds");
    for p in &partitions[1..] {
        assert_eq!(bits(&render_parts(&s, 1024, &segments, p)), reference, "partition {p:?}");
    }
    // Equal to a bounce: the offline render at 1024 and at 97, against the plan path at 1 and at 256.
    let live = bits(&render_parts(&s, 1024, &[(0, 10_400)], &[1]));
    assert_eq!(bits(&render_parts(&s, 256, &[(0, 10_400)], &[256])), live, "live at 256");
    for b in [1024usize, 97] {
        assert_eq!(bits(&render_range(&s, Range::new(0, 10_400), b)), live, "the bounce at {b} equals playback");
    }
}

#[test]
fn unity_gain_and_no_fades_pass_the_source_bit_for_bit() {
    // Noise with the values that do not survive arithmetic: -0.0, +-0.0 neighbours, subnormals,
    // infinities, the largest finite values and NaNs (quiet and signaling, both signs).
    let mut src = noise(3, 2_000, 0x0519);
    let special = [
        -0.0,
        0.0,
        f32::from_bits(1),
        -f32::from_bits(1),
        f32::MIN_POSITIVE,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        -f32::NAN,
        f32::from_bits(0x7fa0_0001),
        f32::from_bits(0xffa0_0001),
    ];
    for (c, ch) in src.iter_mut().enumerate() {
        for (i, x) in ch.iter_mut().enumerate().skip(c) {
            if i % 41 == 0 {
                *x = special[(i / 41) % special.len()];
            }
        }
    }
    let mut s = Session::default();
    s.pool.insert(SourceId(953), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: src.clone() })));
    let clip = Clip::audio(ClipId(1), "u", SourceId(953), 0, 0, 2_000);
    for frames in [1usize, 97, 512, 2_000] {
        let mut out = vec![vec![0.0f32; 2_000]; 3];
        let mut done = 0;
        while done < 2_000 {
            let n = frames.min(2_000 - done);
            let mut buf = vec![vec![0.0f32; n]; 3];
            render_clip(&s, &clip, done as Samples, n, &mut buf);
            for (o, b) in out.iter_mut().zip(&buf) {
                o[done..done + n].copy_from_slice(b);
            }
            done += n;
        }
        for (c, (o, v)) in out.iter().zip(&src).enumerate() {
            for (i, (&got, &want)) in o.iter().zip(v).enumerate() {
                if want.is_nan() {
                    assert!(got.is_nan(), "block {frames}, channel {c}, sample {i}: a NaN stays a NaN");
                } else if want.to_bits() == (-0.0f32).to_bits() {
                    assert_eq!(got.to_bits(), 0, "block {frames}, channel {c}, sample {i}: -0.0 lands as +0.0");
                } else {
                    assert_eq!(got.to_bits(), want.to_bits(), "block {frames}, channel {c}, sample {i}: the source bit for bit");
                }
            }
        }
    }
}

#[test]
fn a_group_of_100_000_breakpoints_in_a_clip_envelope_is_crossed_in_one_step() {
    let group = |all: bool| {
        let mut env = vec![(0, 0.0), (300, -6.0)];
        if all {
            env.extend((1..99_999).map(|i| (300, -6.0 - (i % 17) as f32)));
        }
        env.extend([(300, -12.0), (600, 0.0)]);
        let mut s = Session::default();
        let t = stereo_dc(&mut s, 1.0, 4_096, 954);
        first_clip(&mut s, t).gain_env = env;
        s
    };
    crate::clips::MOST_CLIP_STEPS.with(|m| m.set(0));
    let full = render_parts(&group(true), 1024, &[(0, 1024)], &[1024]);
    let steps = crate::clips::MOST_CLIP_STEPS.with(std::cell::Cell::get);
    assert_eq!(steps, 1, "one group crossing per sample at most");
    assert_eq!(bits(&full), bits(&render_parts(&group(false), 1024, &[(0, 1024)], &[1024])), "the same as the group's first and last");
    assert_eq!(full[0][300].to_bits(), db_to_gain_f64(-6.0, CLIP_CAP_DB).to_bits(), "the group's first value at its time");
    assert_eq!(full[0][301].to_bits(), db_to_gain_f64(-12.0 + 12.0 * (1.0 / 300.0), CLIP_CAP_DB).to_bits(), "its last value after");
    // At every partition, including block edges on the group's sample and on the sample after it.
    for p in [&[300usize][..], &[301], &[1], &[299, 2, 723]] {
        assert_eq!(bits(&render_parts(&group(true), 1024, &[(0, 1024)], p)), bits(&full), "partition {p:?}");
    }
}
