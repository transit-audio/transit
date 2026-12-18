//! The gate (ADR 0058 slice G2, decision 6) and the summing rule (decision 5): the lane gate's exact
//! values against counts computed here from the Mute lane, the hand gate's ramp for a mute, a solo and
//! a VCA mute (turning back at the same slope, kept through a reused plan, at its target in a rebuilt
//! strip), a muted strip's `+0.0`, the summing rule on the constant and the moving path, and what a
//! mute does to the audio behind a strip's delay compensation (record tests 5, 7 and 7a).

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::fader_tests::{lane, render_parts, render_parts_at, stereo_dc, stereo_dc_at};
use crate::send_tests::send_scene;
use crate::tests::PlanRig;
use transit_model::{AutomationMode, Insert, SendSlot};

/// `c` as an integer numerator over 2^64 (`c` zero or a normal `f32` of at least 2^-64).
fn scaled(c: f32) -> u128 {
    if c == 0.0 {
        return 0;
    }
    let b = c.to_bits();
    let (e, m) = (i32::try_from((b >> 23) & 0xff).unwrap(), u128::from((b & 0x7f_ffff) | 0x80_0000));
    let k = e - 150 + 64;
    assert!(e > 0 && k >= 0, "{c:e} outside the test's range");
    m << k
}

/// The correctly rounded `f32` of `p / q` (ties to even), decided in integers.
pub(crate) fn rounded_ratio(p: u64, q: u64) -> f32 {
    if p == 0 {
        return 0.0;
    }
    let target = u128::from(p) << 65; // 2·p/q against (a + b) with both sides times q·2^64
    let q = u128::from(q);
    let mut c = (p as f64 / q as f64) as f32;
    loop {
        let (up, dn) = (c.next_up(), c.next_down());
        let even = c.to_bits().is_multiple_of(2);
        let mid_up = q * (scaled(c) + scaled(up));
        let mid_dn = q * (scaled(c) + scaled(dn));
        if target > mid_up || (target == mid_up && !even) {
            c = up;
        } else if target < mid_dn || (target == mid_dn && !even) {
            c = dn;
        } else {
            return c;
        }
    }
}

/// The lane gate's count at `n` (decision 6) from a Mute lane's points, by its definition.
fn count(points: &[(Samples, f32)], n: Samples, ns: i64) -> i64 {
    let value = |k: Samples| match points.iter().position(|p| p.0 >= k) {
        Some(i) if points[i].0 == k => points[i].1,
        Some(0) => points[0].1,
        Some(i) => points[i - 1].1,
        None => points.last().unwrap().1,
    };
    (n - ns + 1..=n).filter(|&k| value(k) < 0.5).count() as i64
}

/// A track at 0 dB playing 1.0 with a Mute lane, on a session at `rate` Hz.
fn mute_scene(rate: u32, mute: &[(Samples, f32)]) -> Session {
    let mut s = Session { sample_rate: transit_time::SampleRate::new(rate).unwrap(), ..Session::default() };
    let t = stereo_dc_at(&mut s, rate, 1.0, 24_000, 941);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Mute, mute));
    s
}

/// Every sample of `out` (each channel) is the correctly rounded `c_h · c_a / N_s²` with `c_h` at
/// `N_s` and `c_a` counted from `mute`, at every block size.
fn assert_lane_gate(what: &str, s: &Session, rate: u32, mute: &[(Samples, f32)], total: usize) {
    let ns = i64::from(crate::monitor_gate::switch_samples(rate));
    let nn = u64::try_from(ns * ns).unwrap();
    let counts: Vec<i64> = (0..total as i64).map(|n| count(mute, n, ns)).collect();
    let wants: Vec<f32> = counts.iter().map(|&ca| rounded_ratio(u64::try_from(ns * ca).unwrap(), nn)).collect();
    let mut first = None;
    for b in [1usize, 7, 64, 100, 256, 1024] {
        let out = render_parts_at(s, rate, 1024, &[(0, total)], &[b]);
        for c in &out {
            assert_eq!(c.len(), total, "{what}, block {b}: rendered length");
            for (n, &g) in c.iter().enumerate() {
                assert_eq!(g.to_bits(), wants[n].to_bits(), "{what}, block {b}, sample {n}: c_a {}", counts[n]);
            }
        }
        let bits = crate::fader_tests::bits(&out);
        assert_eq!(first.get_or_insert(bits.clone()), &bits, "{what}: block {b} renders as the first");
    }
}

#[test]
fn the_lane_gate_ramps_over_5_ms_from_its_breakpoint_with_exact_values() {
    let mute = [(0, 0.0), (1_000, 1.0)];
    let s = mute_scene(48_000, &mute);
    assert_lane_gate("a mute at 1000", &s, 48_000, &mute, 2_048);
    let out = render_parts(&s, 1024, &[(0, 2_048)], &[256]);
    assert!(out[0][..1_000].iter().all(|&x| x == 1.0), "exactly 1.0 before the breakpoint");
    for j in 0..240usize {
        assert_eq!(out[0][1_000 + j].to_bits(), rounded_ratio(239 - j as u64, 240).to_bits(), "1000 + {j}");
    }
    assert!(out[0][1_239..].iter().all(|x| x.to_bits() == 0), "exactly +0.0 from 1239");
    let unmute = [(0, 1.0), (1_000, 0.0)];
    let s = mute_scene(48_000, &unmute);
    assert_lane_gate("an unmute at 1000", &s, 48_000, &unmute, 2_048);
    let out = render_parts(&s, 1024, &[(0, 2_048)], &[256]);
    assert!(out[0][..1_000].iter().all(|x| x.to_bits() == 0));
    for j in 0..240usize {
        assert_eq!(out[0][1_000 + j].to_bits(), rounded_ratio(j as u64 + 1, 240).to_bits(), "1000 + {j}");
    }
    // Twelve toggles 50 samples apart: the count moves by at most one per sample.
    let mut toggles = vec![(0, 0.0f32)];
    toggles.extend((0..12).map(|k| (1_000 + 50 * k, if k % 2 == 0 { 1.0 } else { 0.0 })));
    let s = mute_scene(48_000, &toggles);
    for n in 1..2_048i64 {
        assert!((count(&toggles, n, 240) - count(&toggles, n - 1, 240)).abs() <= 1);
    }
    assert_lane_gate("twelve toggles", &s, 48_000, &toggles, 2_048);
    // At 44.1 kHz the ramp is 221 samples.
    let s = mute_scene(44_100, &mute);
    assert_lane_gate("a mute at 44.1 kHz", &s, 44_100, &mute, 2_048);
    let out = render_parts_at(&s, 44_100, 1024, &[(0, 2_048)], &[64]);
    assert_eq!(out[0][1_219].to_bits(), rounded_ratio(1, 221).to_bits());
    assert_eq!(out[0][1_220].to_bits(), 0, "0 at the 221st sample");
}

#[test]
fn the_lane_gate_is_exact_at_96_and_192_khz() {
    // The same lanes as at 48 kHz, with ramps of 480 and 960 samples (decision 9).
    let mute = [(0, 0.0), (1_000, 1.0)];
    let unmute = [(0, 1.0), (1_000, 0.0)];
    let mut toggles = vec![(0, 0.0f32)];
    toggles.extend((0..12).map(|k| (1_000 + 50 * k, if k % 2 == 0 { 1.0 } else { 0.0 })));
    for (rate, ns) in [(96_000u32, 480usize), (192_000, 960)] {
        assert_eq!(crate::monitor_gate::switch_samples(rate) as usize, ns);
        for (what, points) in [("a mute at 1000", &mute[..]), ("an unmute at 1000", &unmute[..]), ("twelve toggles", &toggles[..])] {
            let s = mute_scene(rate, points);
            assert_lane_gate(&format!("{what} at {rate} Hz"), &s, rate, points, 4_096);
        }
        // The mute's ramp: 1 before the breakpoint, its last nonzero value 1/N_s, exactly +0.0 from the
        // N_s-th sample.
        let s = mute_scene(rate, &mute);
        let out = render_parts_at(&s, rate, 1024, &[(0, 4_096)], &[256]);
        assert!(out[0][..1_000].iter().all(|&x| x == 1.0), "{rate} Hz: exactly 1.0 before the breakpoint");
        assert_eq!(out[0][1_000 + ns - 2].to_bits(), rounded_ratio(1, ns as u64).to_bits(), "{rate} Hz: the ramp's last nonzero sample");
        assert!(out[0][1_000 + ns - 1..].iter().all(|x| x.to_bits() == 0), "{rate} Hz: exactly +0.0 from the N_s-th sample");
    }
}

#[test]
fn a_gate_counted_in_a_ramp_of_zero_samples_is_exactly_zero_never_nan() {
    // A strip's gain state before its first render holds `n` 0 and hand runs at 0. No path routes a
    // strip that has not rendered in the block; were one to, its gates must be exactly 0, not 0 / 0.
    let st = crate::gate::StripGains::default();
    assert_eq!(st.n, 0);
    let mute = lane(AutoParam::Mute, &[(0, 0.0), (10, 1.0), (40, 0.0)]);
    let lanes = [crate::gate::StepLane::default(), crate::gate::StepLane { points: &mute.points, index: None }];
    for (k, step) in lanes.into_iter().enumerate() {
        for hand in [st.block, st.send_block[0]] {
            for pos in [-100i64, 0, 5, 1_000] {
                for stopped in [false, true] {
                    let what = format!("lane {k}, pos {pos}, stopped {stopped}");
                    let mut g = crate::gate::GateRun::new(hand, step, st.n, pos, 64, stopped);
                    if let Some(v) = g.constant() {
                        assert_eq!(v.to_bits(), 0, "{what}: the block's one value");
                    }
                    let (mut h, mut whole) = ([1.0f64; 64], g);
                    whole.mul(&mut h);
                    assert!(h.iter().all(|x| x.to_bits() == 0), "{what}: mul gives +0.0");
                    assert!((0..64).all(|_| g.next().to_bits() == 0), "{what}: every sample +0.0");
                }
            }
        }
    }
}

/// Renders `s` at 48 kHz from 0 to `total` in blocks cycling through `sizes` (cut at each edit),
/// publishing `edits[k].1` before the sample `edits[k].0`; `read` sees the rig and each block's main
/// mix with its length.
fn render_edited(s: &Session, total: usize, sizes: &[usize], edits: &[(usize, Session)], mut read: impl FnMut(&PlanRig, &[Vec<f32>], usize)) {
    let max = 1024;
    let mut rig = PlanRig::new(max);
    rig.eng.serial = true;
    rig.publish(s);
    let mut buf = vec![vec![0.0f32; max]; rig.eng.main_channels().max(2)];
    let (mut done, mut k) = (0usize, 0usize);
    while done < total {
        if let Some((_, e)) = edits.iter().find(|(at, _)| *at == done) {
            rig.publish(e);
        }
        let next_edit = edits.iter().map(|(at, _)| *at).filter(|&at| at > done).min().unwrap_or(total);
        let n = sizes[k % sizes.len()].min(next_edit.min(total) - done).min(max);
        k += 1;
        rig.eng.render_active(done as i64, n, &mut buf);
        read(&rig, &buf, n);
        done += n;
    }
}

const PARTITIONS: [&[usize]; 7] = [&[1], &[7], &[64], &[100], &[256], &[1024], &[3, 250, 64]];

#[test]
fn a_hand_send_mute_ramps_over_5_ms_and_turns_back_at_the_same_slope_at_every_partition() {
    // Send 0 at 0 dB of a stereo track playing 1.0, into a bus read by an aux that passes it bit for
    // bit: the main mix is the send's gain, `c_h / N_s` correctly rounded once (`c_a` at `N_s`).
    let (s, t) = send_scene(48_000, false, false, Vec::new());
    let mut muted = s.clone();
    muted.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    let scenes: [(&str, Vec<(usize, Session)>, fn(usize) -> u64); 2] = [
        // Muted at 640 (exactly 0 from 640 + 239), unmuted at 1,200 (exactly 1 from 1,200 + 239).
        ("mute, unmute", vec![(640, muted.clone()), (1_200, s.clone())], |n| match n {
            0..640 => 240,
            640..1_200 => 239u64.saturating_sub(n as u64 - 640),
            _ => (n as u64 - 1_199).min(240),
        }),
        // Unmuted 128 samples into the ramp: c_h turns back from 112 at the same slope.
        ("turn back", vec![(640, muted.clone()), (768, s.clone())], |n| match n {
            0..640 => 240,
            640..768 => 239 - (n as u64 - 640),
            _ => (112 + (n as u64 - 767)).min(240),
        }),
    ];
    for (what, edits, ch) in &scenes {
        let mut first = None;
        for sizes in PARTITIONS {
            let mut out = vec![Vec::new(); 2];
            render_edited(&s, 1_536, sizes, edits, |_, b, n| {
                for (o, c) in out.iter_mut().zip(b) {
                    o.extend_from_slice(&c[..n]);
                }
            });
            for c in &out {
                for (n, &g) in c.iter().enumerate() {
                    let h = ch(n);
                    assert_eq!(g.to_bits(), rounded_ratio(h, 240).to_bits(), "{what}, blocks {sizes:?}, sample {n}: c_h {h}");
                }
            }
            let bits = crate::fader_tests::bits(&out);
            assert_eq!(first.get_or_insert(bits.clone()), &bits, "{what}: blocks {sizes:?} render as the first");
        }
    }
    // The first scene's shape, spelled out: 239/240 on the mute's first sample, 1/240 on its 239th,
    // exact silence from its 240th until the unmute, 1/240 on the unmute's first sample.
    let mut out = Vec::new();
    render_edited(&s, 1_536, &[64], &scenes[0].1, |_, b, n| out.extend_from_slice(&b[0][..n]));
    assert_eq!((out[639], out[640], out[878]), (1.0, rounded_ratio(239, 240), rounded_ratio(1, 240)));
    assert!(out[879..1_200].iter().all(|x| x.to_bits() == 0), "exact silence from the ramp's end");
    assert_eq!((out[1_200], out[1_438], out[1_439]), (rounded_ratio(1, 240), rounded_ratio(239, 240), 1.0));
}

#[test]
fn a_send_hand_gate_starts_at_its_target_when_the_send_changes_destination() {
    // Send 0 of a stereo track playing 1.0 feeds bus A; at 640 the same slot is pointed at bus B
    // (decision 15: a send's hand gate is kept only while its slot and its target are unchanged).
    let (mut s, t) = send_scene(48_000, false, false, Vec::new());
    let b = s.add_bus("Other", ChannelFormat::Stereo);
    let Route::Bus(a) = s.track(t).unwrap().mixer.sends[0].as_ref().unwrap().target else {
        panic!("the scene's send feeds a bus");
    };
    let edit = |s: &Session, mute: bool, to: BusId| {
        let mut x = s.clone();
        let snd = x.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap();
        (snd.mute, snd.target) = (mute, Route::Bus(to));
        x
    };
    let muted_a = edit(&s, true, a);
    // (start, edit at 640, want on A, want on B): an open send muted as it moves is silent on B at
    // once; a muted send unmuted as it moves plays B at full level at once (no ramp from either side).
    let cases = [
        ("open on A, muted onto B", s.clone(), edit(&s, true, b), [1.0f32, 0.0], [0.0f32, 0.0]),
        ("muted on A, unmuted onto B", muted_a.clone(), edit(&s, false, b), [0.0, 0.0], [0.0, 1.0]),
    ];
    for (what, start, moved, on_a, on_b) in &cases {
        for sizes in [&[64usize][..], &[100], &[7]] {
            let (mut ya, mut yb) = (Vec::new(), Vec::new());
            render_edited(start, 1_280, sizes, &[(640, moved.clone())], |rig, _, n| {
                let tables = &rig.eng.plan.as_deref().unwrap().tables;
                ya.extend_from_slice(&tables.busses.bus(a).unwrap().buf[0][..n]);
                yb.extend_from_slice(&tables.busses.bus(b).unwrap().buf[0][..n]);
            });
            for (bus, y, want) in [("A", &ya, on_a), ("B", &yb, on_b)] {
                assert!(y[..640].iter().all(|v| v.to_bits() == want[0].to_bits()), "{what}, blocks {sizes:?}: bus {bus} before the move");
                assert!(y[640..].iter().all(|v| v.to_bits() == want[1].to_bits()), "{what}, blocks {sizes:?}: bus {bus} from the move");
            }
        }
    }
}

/// Renders blocks of 64 from 0 to `total` on one engine, publishing `edits[k].1` before the block at
/// `edits[k].0`; channel 0 of the main mix.
fn render_with_edits(s: &Session, total: usize, edits: &[(usize, Session)]) -> Vec<f32> {
    let mut rig = PlanRig::new(64);
    rig.eng.serial = true;
    rig.publish(s);
    let mut out = Vec::new();
    for pos in (0..total).step_by(64) {
        if let Some((_, e)) = edits.iter().find(|(at, _)| *at == pos) {
            rig.publish(e);
        }
        out.extend_from_slice(&rig.render(pos as i64)[0]);
    }
    out
}

#[test]
fn the_hand_gate_ramps_a_mute_a_solo_and_a_vca_mute_and_turns_back_at_the_same_slope() {
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 24_000, 942);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.vca = Some(vca.0);
    let with = |f: &dyn Fn(&mut Session)| {
        let mut x = s.clone();
        f(&mut x);
        x
    };
    let muted = with(&|x| x.track_mut(t).unwrap().mixer.mute = true);
    let soloed_out = with(&|x| x.track_mut(other).unwrap().mixer.solo = true);
    let vca_muted = with(&|x| x.track_mut(vca).unwrap().mixer.mute = true);
    for (what, closed) in [("mute", &muted), ("solo", &soloed_out), ("VCA mute", &vca_muted)] {
        // Closed at 640, opened again 128 samples later: c_h steps down then back up from 112.
        let out = render_with_edits(&s, 1_280, &[(640, closed.clone()), (768, s.clone())]);
        for (n, &g) in out.iter().enumerate() {
            let ch: u64 = match n {
                0..640 => 240,
                640..768 => 239 - (n as u64 - 640),
                _ => (112 + (n as u64 - 767)).min(240),
            };
            assert_eq!(g.to_bits(), rounded_ratio(ch, 240).to_bits(), "{what}, sample {n}: c_h {ch}");
        }
        // Closed for good: exactly 0 on the ramp's last sample, 640 + 239.
        let out = render_with_edits(&s, 1_280, &[(640, closed.clone())]);
        assert_eq!(out[878], 1.0 / 240.0);
        assert!(out[879..].iter().all(|x| x.to_bits() == 0), "{what}: closed from the 240th sample");
    }
    // A reused-plan adoption mid-ramp (a structural edit in the same publish) keeps the counter.
    let mut muted_and_more = muted.clone();
    muted_and_more.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let a = render_with_edits(&s, 1_280, &[(640, muted.clone())]);
    let b = render_with_edits(&s, 1_280, &[(640, muted.clone()), (704, muted_and_more)]);
    assert_eq!(a.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), b.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), "kept through the adoption");
    // A rebuilt strip (a new channel count) takes its target at once.
    let mut rebuilt = muted.clone();
    rebuilt.track_mut(t).unwrap().format = ChannelFormat::Mono;
    let out = render_with_edits(&s, 1_280, &[(640, rebuilt)]);
    assert!(out[640..].iter().all(|x| x.to_bits() == 0), "a rebuilt strip is at its target at once");
}

#[test]
fn a_muted_strip_writes_positive_zero_for_any_input() {
    // The strip's own buffer after the fader, with the live input monitored (copied bit for bit; the
    // device output puts out no NaN or infinity).
    let render = |s: &Session, x: f32| {
        let mut rig = PlanRig::new(256);
        rig.eng.serial = true;
        rig.publish(s);
        rig.eng.input = vec![vec![x; 256]; 2];
        let mut out = Vec::new();
        for pos in (0..1_024).step_by(256) {
            rig.render(pos);
            let st = &rig.eng.plan.as_deref().unwrap().tables.strips[0];
            out.extend_from_slice(&st.buf[0][..256]);
        }
        out
    };
    for x in [-1.0f32, -0.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.mixer.input_monitor = true;
        tr.mixer.mute = true;
        assert!(render(&s, x).iter().all(|y| y.to_bits() == 0), "input {x}: +0.0 from a strip muted from its first block");
        // The lane gate closed: the same once its ramp has ended, and the input heard before it.
        let tr = s.track_mut(t).unwrap();
        tr.mixer.mute = false;
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (100, 1.0)]));
        let out = render(&s, x);
        assert_eq!(out[50].to_bits(), x.to_bits(), "input {x}: bit for bit at unity before the mute");
        assert!(out[339..].iter().all(|y| y.to_bits() == 0), "input {x}: +0.0 from the ramp's end");
    }
}

/// Sends a stereo `src` of `frames` into a destination of `-0.0` through send 0 of a track with
/// `lanes`, as the routing does: per-sample summing with the send's gain and pan.
fn summed(lanes: Vec<transit_model::AutomationLane>, mono: bool, src: f32, frames: usize) -> Vec<Vec<f32>> {
    let (s, t) = send_scene(48_000, mono, false, lanes);
    let tr = s.track(t).unwrap();
    let gains = crate::compile::GainIndexes::default();
    let ramps = TouchRamps::default();
    let snd = tr.mixer.sends[0].as_ref().unwrap();
    let level = crate::fader::send::SendLevel::new(
        tr,
        crate::fader::mixer_lane(tr, &gains, 0, crate::fader::MixerLane::SendLevel(0)),
        0,
        snd.level_db,
        &ramps,
    );
    let mute = crate::gate::step_lane(tr, crate::fader::mixer_lane(tr, &gains, 0, crate::fader::MixerLane::SendMute(0)), &AutoParam::SendMute(0));
    let mut gain = crate::summing::StageGain::Send {
        level: level.run(0, frames, false, crate::hand::RampRun::NONE),
        gate: crate::gate::GateRun::new(crate::gate::HandRun { h0: 240, target: 240 }, mute, 240, 0, frames, false),
        strip: crate::gate::GateRun::fixed(1.0),
        witness: None,
    };
    let ch = if mono { 1 } else { 2 };
    let src = vec![vec![src; frames]; ch];
    let mut dst = vec![vec![-0.0f32; frames]; 2];
    let pans = if mono {
        let lane = crate::fader::mixer_lane(tr, &gains, 0, crate::fader::MixerLane::SendPan(0));
        [crate::fader::pan::PanTerm::new(tr, lane, &AutoParam::SendPan(0), snd.pan, &ramps), crate::fader::pan::PanTerm::fixed(0.0)]
    } else {
        [crate::fader::pan::PanTerm::fixed(-1.0), crate::fader::pan::PanTerm::fixed(1.0)]
    };
    let fmt = if mono { ChannelFormat::Mono } else { ChannelFormat::Stereo };
    let stage = crate::summing::Stage {
        src: &src,
        src_fmt: fmt,
        dst: &mut dst,
        dst_fmt: ChannelFormat::Stereo,
        law: PanLaw::Minus3,
        surround: None,
        pans,
        rows: usize::from(mono),
    };
    let mut rows = Default::default();
    let hand = crate::summing::Hand { rows: &mut rows, snapshot: 0, nc: 960, key: 0 };
    crate::summing::sum_into(stage, &mut gain, 0, frames, false, &mut crate::matrix::Chunk::new(), hand);
    dst
}

const NEG0: u32 = 0x8000_0000;

#[test]
fn the_summing_rule_leaves_a_destination_untouched_where_no_term_contributes() {
    let sp = |pts: &[(Samples, f32)]| lane(AutoParam::SendPan(0), pts);
    let sm = |pts: &[(Samples, f32)]| lane(AutoParam::SendMute(0), pts);
    let sl = |pts: &[(Samples, f32)]| lane(AutoParam::SendLevel(0), pts);
    for x in [0.5f32, -0.0, f32::NAN] {
        // A muted send: constant (muted throughout) and moving (muted over part of the block).
        let constant = summed(vec![sm(&[(0, 1.0)])], false, x, 512);
        assert!(constant.iter().flatten().all(|y| y.to_bits() == NEG0), "{x}: a muted send leaves -0.0");
        let moving = summed(vec![sm(&[(0, 0.0), (100, 1.0), (400, 0.0)])], false, x, 512);
        for c in &moving {
            assert!(c[339..400].iter().all(|y| y.to_bits() == NEG0), "{x}: untouched while the send gate is closed");
            if x.is_nan() {
                assert!(c[..339].iter().all(|y| y.is_nan()), "{x}: a NaN stays a NaN where the send is open");
            }
        }
        // A zero pan coefficient: a mono send hard left leaves the right channel untouched, constant
        // and moving (the coefficient moves from 0 inside the block).
        let left = summed(vec![sp(&[(0, -1.0)])], true, x, 512);
        assert!(left[1].iter().all(|y| y.to_bits() == NEG0), "{x}: a zero coefficient leaves -0.0");
        let sweep = summed(vec![sp(&[(0, -1.0), (256, -1.0), (512, 1.0)])], true, x, 512);
        assert!(sweep[1][..=256].iter().all(|y| y.to_bits() == NEG0), "{x}: untouched while the coefficient is 0");
        assert!(sweep[1][257..].iter().all(|y| y.to_bits() != NEG0), "{x}: applied per sample once it moves from 0");
        // Every tap of a moving matrix zero at some samples: a stereo send muted mid-block.
        if !x.is_nan() {
            // The constant path and the moving path give the same bits: a flat level drawn as -0.0 to
            // +0.0 dB is the moving path at exactly 0 dB.
            let flat = summed(vec![sl(&[(0, 0.0)])], false, x, 512);
            let drawn = summed(vec![sl(&[(0, -0.0), (300, 0.0)])], false, x, 512);
            assert_eq!(crate::fader_tests::bits(&flat), crate::fader_tests::bits(&drawn), "{x}: constant and moving paths");
        }
    }
    // Hard pan is exactly (1, 0).
    let left = summed(vec![sp(&[(0, -1.0), (100, -1.0)])], true, 1.0, 256);
    assert!(left[0].iter().all(|&y| y == 1.0) && left[1].iter().all(|y| y.to_bits() == NEG0));
}

#[test]
fn a_mute_silences_the_pre_fader_send_at_the_gate_and_what_follows_the_delay_line_that_much_later() {
    // Track A monitors a live input of 1.0 with a NaN at 2,100 (the live input reaches the strip bit
    // for bit; the device output and the clip reader put out no NaN, so the summing points are read
    // in the plan's own buffers) and has a Mute lane closing at 2,000 (0 from 2,239). Its output, a
    // pre-fader and a post-fader send go to three busses; track L has a latent insert and feeds the
    // same busses, so A's edges wait its latency `d`.
    let lat = {
        let mut p = transit_dsp::create("compressor").unwrap();
        p.set_param("lookahead", 10.0);
        p.prepare(48_000.0, 256, 1);
        p.latency()
    };
    assert!(lat > 240, "the delay must outlast the gate ramp: {lat}");
    let mut s = Session::default();
    let busses = [s.add_bus("Out", ChannelFormat::Stereo), s.add_bus("Pre", ChannelFormat::Stereo), s.add_bus("Post", ChannelFormat::Stereo)];
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let l = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 10.0);
    let tr = s.track_mut(l).unwrap();
    tr.mixer.inserts[0] = Some(comp);
    for (k, bus) in busses.into_iter().enumerate() {
        tr.mixer.sends[k] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(bus)) });
    }
    let tr = s.track_mut(a).unwrap();
    tr.mixer.input_monitor = true;
    tr.mixer.output = Route::Bus(busses[0]);
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (2_000, 1.0)]));
    tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(busses[1])) });
    tr.mixer.sends[1] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(busses[2])) });
    let mut rig = PlanRig::new(256);
    rig.eng.serial = true;
    rig.publish(&s);
    let (mut fader, mut out, mut pre, mut post) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut peaks = Vec::new();
    for pos in (0..4_096usize).step_by(256) {
        rig.eng.input = vec![(pos..pos + 256).map(|n| if n == 2_100 { f32::NAN } else { 1.0 }).collect()];
        rig.render(pos as i64);
        let tables = &rig.eng.plan.as_deref().unwrap().tables;
        let bus = |b: BusId| tables.busses.bus(b).unwrap().buf[0].clone();
        out.extend(bus(busses[0]));
        pre.extend(bus(busses[1]));
        post.extend(bus(busses[2]));
        let st = tables.strips.iter().find(|st| st.id == a).unwrap();
        fader.extend_from_slice(&st.buf[0][..256]);
        peaks.push(st.meter.peak);
    }
    let gate_end = 2_239usize;
    // The fader output and the meter input are +0.0 from the gate's end; the NaN went in before it.
    assert!(fader[2_100].is_nan(), "the NaN reaches the fader inside the ramp");
    assert!(fader[gate_end..].iter().all(|y| y.to_bits() == 0), "the fader output is +0.0 from the gate's end");
    assert_eq!(peaks[9], [0.0, 0.0], "A's meter over the block [2304, 2560), after the gate's end");
    // The pre-fader send carries the gate in its own gain: silent from the gate's end, and the NaN
    // (which reaches it `d` samples later, behind the line) never arrives.
    assert!(pre[..gate_end].iter().any(|&y| y > 0.0), "the pre-fader send plays before the mute");
    assert!(pre.iter().all(|y| !y.is_nan()), "the NaN never reaches the pre-fader send");
    assert!(pre[gate_end..].iter().all(|y| y.to_bits() == 0), "the pre-fader send is silent from the gate's end");
    // The output and the post-fader send play the delay line's earlier contents for exactly `d`
    // samples, the NaN included, then +0.0.
    for (what, y) in [("output", &out), ("post-fader send", &post)] {
        assert!(y[2_100 + lat].is_nan(), "{what}: the NaN, `d` samples late");
        assert!(y[gate_end + lat - 1] > 0.0, "{what}: the last ramp sample, `d` samples late");
        assert!(y[gate_end + lat..].iter().all(|v| v.to_bits() == 0), "{what}: +0.0 from the gate's end plus `d`");
        assert!(y[gate_end..gate_end + lat].iter().any(|&v| v > 0.0), "{what}: still playing after the gate's end");
    }
}
