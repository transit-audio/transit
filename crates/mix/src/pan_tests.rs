//! Pan per matrix row (ADR 0058 slice G2, decisions 8 and 10): each row is exactly its pan law at its
//! knots (every multiple of 64 and every group time of its lane, incoming at the knot and outgoing
//! after it) and interpolated in `f64` between, the same at every partition; a Touch return blends
//! per row in coefficient space from the law of the held value, each parameter on its own weight; and
//! each row depends on its own pan parameter alone (record tests 3a and 10's pan part). Expected
//! coefficients come from the law (the intentional `f32` input) and the record's formulas here.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::fader_tests::{bits, lane, render_parts};
use crate::send_tests::lane_value;
use crate::tests::PlanRig;
use transit_audio_io::AudioBuffer;
use transit_model::{AutomationMode, SourceAudio, SourceId};

#[test]
fn every_lane_driven_row_depends_on_its_own_pan_alone() {
    let sur = SurroundPan { x: 0.3, y: -0.4, lfe_db: -6.0, ..SurroundPan::default() };
    let formats = [
        ChannelFormat::Mono,
        ChannelFormat::Stereo,
        ChannelFormat::Surround51,
        ChannelFormat::Surround71,
        ChannelFormat::for_channels(4),
        ChannelFormat::for_channels(16),
    ];
    let values = [-1.0f32, -0.75, -0.3, -0.0, 0.0, 0.1, 0.5, 0.999, 1.0];
    for src in [ChannelFormat::Mono, ChannelFormat::Stereo] {
        let ns = src.channels();
        for dst in formats {
            let nd = dst.channels().min(MAX_CHANNELS);
            for law in [PanLaw::Minus3, PanLaw::Zero, PanLaw::Minus6] {
                for surround in [None, Some(&sur)] {
                    for r in 0..ns {
                        for &v in &values {
                            for &other in &values {
                                let mut st = [other, other];
                                st[r] = v;
                                let m = build_matrix(src, ns, dst, nd, &PanSpec { stereo: st, surround }, law);
                                let row = crate::matrix::pan_row(src, ns, dst, nd, [other, other], r, v, surround, law);
                                assert_eq!(
                                    row.map(f32::to_bits),
                                    m[r].map(f32::to_bits),
                                    "{src:?} to {dst:?}, {law:?}, row {r} at {v} beside {other}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The incoming value at `n` (a group's first) and the outgoing one (its last) of a lane.
fn values_at(points: &[(Samples, f32)], n: Samples) -> (f64, f64) {
    let vin = lane_value(points, n);
    let vout = points.iter().rev().find(|p| p.0 == n).map_or(vin, |p| f64::from(p.1));
    (vin, vout)
}

/// Decision 10's row at `n` for `points`, with `law` the row's pan law: the incoming law at a knot,
/// else the outgoing law at the knot before interpolated to the incoming law at the knot after.
fn knot_row(points: &[(Samples, f32)], n: Samples, law: &dyn Fn(f32) -> [f32; 2]) -> [f64; 2] {
    let grid = n - n.rem_euclid(64);
    let groups: Vec<Samples> = points.iter().map(|p| p.0).collect();
    if n == grid || groups.contains(&n) {
        return law(values_at(points, n).0 as f32).map(f64::from);
    }
    let a = groups.iter().copied().filter(|&g| g < n).max().map_or(grid, |g| g.max(grid));
    let b = groups.iter().copied().filter(|&g| g > n).min().map_or(grid + 64, |g| g.min(grid + 64));
    let lo = law(values_at(points, a).1 as f32).map(f64::from);
    let hi = law(values_at(points, b).0 as f32).map(f64::from);
    let f = (n - a) as f64 / (b - a) as f64;
    [lo[0] + (hi[0] - lo[0]) * f, lo[1] + (hi[1] - lo[1]) * f]
}

fn minus3(v: f32) -> [f32; 2] {
    let (l, r) = gains(v, PanLaw::Minus3);
    [l, r]
}

fn balance(v: f32) -> [f32; 2] {
    let (l, r) = gains(v, PanLaw::Zero);
    [l, r]
}

/// A track playing `levels` (one per channel) from sample 0, mono or stereo by their count.
fn dc_track(s: &mut Session, levels: &[f32], src: u64) -> TrackId {
    let fmt = if levels.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
    let t = s.add_track(TrackKind::Audio, fmt, None);
    let buf = AudioBuffer { sample_rate: 48_000, channels: levels.iter().map(|&x| vec![x; 24_000]).collect() };
    s.pool.insert(SourceId(src), Arc::new(SourceAudio::new(buf)));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(src), 0, 0, 24_000));
    t
}

#[test]
fn a_pan_row_is_its_law_at_every_knot_and_steps_on_the_sample_after_a_group() {
    // Groups first in the lane, in its interior (the record's example: -1 then +1 at 64) and last.
    let pts: [(Samples, f32); 9] = [(0, -0.5), (0, 0.5), (64, -1.0), (64, 1.0), (128, 1.0), (300, 0.2), (300, -0.6), (700, 0.4), (700, -0.2)];
    let mut s = Session::default();
    let t = dc_track(&mut s, &[1.0], 951);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Pan(0), &pts));
    let partitions: [&[usize]; 9] = [&[1], &[7], &[63], &[64], &[65], &[256], &[1024], &[64, 1, 235, 1024], &[65, 1, 300, 2]];
    let mut first = None;
    for sizes in partitions {
        let out = render_parts(&s, 1024, &[(0, 1_024)], sizes);
        for (n, (l, r)) in out[0].iter().zip(&out[1]).enumerate() {
            let want = knot_row(&pts, n as i64, &minus3).map(|c| c as f32);
            assert_eq!([l.to_bits(), r.to_bits()], want.map(f32::to_bits), "{sizes:?}, sample {n}");
        }
        let b = bits(&out);
        assert_eq!(first.get_or_insert(b.clone()), &b, "{sizes:?} renders as the first");
    }
    let out = render_parts(&s, 1024, &[(0, 1_024)], &[64]);
    assert_eq!((out[0][64], out[1][64]), (1.0, 0.0), "hard left at 64");
    assert_eq!((out[0][65], out[1][65]), (0.0, 1.0), "hard right from 65");
    assert_eq!([out[0][0], out[1][0]], minus3(-0.5), "the first group's first value at its sample");
    assert_eq!([out[0][300], out[1][300]], minus3(0.2), "an interior group's first value at its sample");
    assert_eq!([out[0][800], out[1][800]], minus3(-0.2), "after the last group: its last value");
}

/// The stereo track of [`pan_returns_run_per_parameter_and_row`] playing `levels`: Touch, both pans on
/// lanes, held at their static values when touched.
fn touch_session(levels: [f32; 2]) -> (Session, TrackId) {
    let mut s = Session::default();
    let t = dc_track(&mut s, &levels, 952);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.mixer.pan = vec![-0.6, 0.8];
    tr.automation.push(lane(AutoParam::Pan(0), &P0));
    tr.automation.push(lane(AutoParam::Pan(1), &P1));
    (s, t)
}

const P0: [(Samples, f32); 2] = [(0, -1.0), (16_000, 0.0)];
const P1: [(Samples, f32); 2] = [(0, 1.0), (16_000, -0.2)];

/// Renders the track in blocks of `b`, publishing each event's `touched` set and static pans at its
/// sample; returns rows 0 and 1 as (L, R) coefficient pairs (the source plays 1.0 on that row's
/// channel only, so the main mix is the row).
fn touch_render(b: usize, total: usize, events: &[(usize, Vec<AutoParam>, [f32; 2])]) -> [Vec<[f32; 2]>; 2] {
    let mut rows = [Vec::new(), Vec::new()];
    for (r, levels) in [[1.0f32, 0.0], [0.0, 1.0]].into_iter().enumerate() {
        let (mut cur, t) = touch_session(levels);
        let mut rig = PlanRig::new(1024);
        rig.eng.serial = true;
        rig.publish(&cur);
        let mut buf = vec![vec![0.0f32; 1024]; 2];
        let mut pos = 0usize;
        while pos < total {
            if let Some((_, touched, pan)) = events.iter().find(|e| e.0 == pos) {
                let tr = cur.track_mut(t).unwrap();
                tr.mixer.touched.clone_from(touched);
                tr.mixer.pan = pan.to_vec();
                rig.publish(&cur);
            }
            let n = b.min(total - pos);
            rig.eng.render_active(pos as i64, n, &mut buf);
            rows[r].extend((0..n).map(|k| [buf[0][k], buf[1][k]]));
            pos += n;
        }
    }
    rows
}

#[test]
fn pan_returns_run_per_parameter_and_row() {
    let (p0, p1) = (P0, P1);
    let len = crate::touch::return_samples(48_000) as usize;
    let total = 3_072 + len + 1_024;
    let held = [-0.6f32, 0.8];
    // Pan(0) held from the start; Pan(1) held at 1024; Pan(0) released at 2048, Pan(1) at 3072.
    let both = vec![
        (0usize, vec![AutoParam::Pan(0)], held),
        (1_024, vec![AutoParam::Pan(0), AutoParam::Pan(1)], held),
        (2_048, vec![AutoParam::Pan(1)], held),
        (3_072, vec![], held),
    ];
    let only0 = vec![(0usize, vec![AutoParam::Pan(0)], held), (2_048, vec![], held)];
    let only1 = vec![(0usize, vec![], held), (1_024, vec![AutoParam::Pan(1)], held), (3_072, vec![], held)];
    let none = vec![(0usize, vec![], held)];
    let partitions = [1usize, 64, 256, 1024];
    let w = |n: usize, release: usize| {
        let left = len - (n - release);
        1.0 - left as f64 / len as f64
    };
    for b in partitions {
        let [r0, r1] = touch_render(b, total, &both);
        // Each row follows its own lane, hold and weight.
        for n in 0..total {
            for (r, (row, lane_pts, hold, release)) in [(&r0, &p0[..], 0usize, 2_048usize), (&r1, &p1[..], 1_024, 3_072)].into_iter().enumerate() {
                let k = knot_row(lane_pts, n as i64, &balance);
                let h = balance(held[r]).map(f64::from);
                // Pan(1)'s press at 1,024 is a hand move (ADR 0058, decision 8): the row glides from
                // its knot row there to the held row over 20 ms (960 samples).
                let glide = (r == 1 && n >= hold && n < hold + 960).then(|| {
                    let (from, x) = (knot_row(lane_pts, hold as i64 - 1, &balance), (n - hold + 1) as f64 / 960.0);
                    [(from[0] + (h[0] - from[0]) * x) as f32, (from[1] + (h[1] - from[1]) * x) as f32]
                });
                let want: [f32; 2] = if let Some(g) = glide {
                    g
                } else if n < hold && r == 1 {
                    k.map(|c| c as f32)
                } else if n < release {
                    balance(held[r])
                } else if n - release < len {
                    let x = w(n, release);
                    [(h[0] + (k[0] - h[0]) * x) as f32, (h[1] + (k[1] - h[1]) * x) as f32]
                } else {
                    k.map(|c| c as f32)
                };
                assert_eq!(row[n].map(f32::to_bits), want.map(f32::to_bits), "block {b}, row {r}, sample {n}");
            }
        }
        // Each row is the same as with only its own parameter's events.
        let [a0, _] = touch_render(b, total, &only0);
        let [_, a1] = touch_render(b, total, &only1);
        assert_eq!(r0, a0, "block {b}: row 0 does not see Pan(1)'s hold and release");
        assert_eq!(r1, a1, "block {b}: row 1 does not see Pan(0)'s hold and release");
        let [_, n1] = touch_render(b, total, &none);
        let [_, x1] = touch_render(b, total, &only0);
        assert_eq!(x1, n1, "block {b}: row 1 bit-identical to the render without Pan(0)'s hold");
        // A move of Pan(0)'s static value mid-return leaves both rows bit-identical: the return
        // blends from the held row captured at the release (ADR 0058, decision 8; slice G4), and the
        // other row never sees it.
        let mut moved = both.clone();
        moved.push((4_096, vec![], [0.25, 0.8]));
        let [m0, m1] = touch_render(b, total, &moved);
        assert_eq!(m1, r1, "block {b}: row 1 unchanged by a move of Pan(0)");
        assert_eq!(m0, r0, "block {b}: row 0 returns from the row captured at the release");
        // Before the release the same move is a hand move of row 0 alone: it glides, row 1 is unchanged.
        let mut early = both.clone();
        early.iter_mut().skip(1).for_each(|e| e.2 = [0.25, 0.8]);
        let [e0, e1] = touch_render(b, total, &early);
        assert_eq!(e1, r1, "block {b}: row 1 unchanged by a held move of Pan(0)");
        assert_ne!(e0, r0, "block {b}: the held move reached row 0");
    }
}
