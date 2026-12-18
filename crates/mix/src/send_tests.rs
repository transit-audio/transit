//! A send's gain per sample (ADR 0058 slice G2: decision 11 and the amendment of 2026-12-08): the
//! send level by anchored stepping where eligible, exactly the per-sample rule at the floor, at the
//! cap, during a Touch return and stopped; partition invariance; within one `f32` step of the oracle
//! (decision 2's lane value, `10^(x/20)` with the floor and the cap, times the exact gate ratios) with
//! the per-sample evaluator (the `SEND_PER_SAMPLE` seam) as a second comparison; the numerical bound
//! (e); and the SendMute and SendPan lanes read. Expected values are computed here from the points.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::fader::send::{MOST_REPLAY, SEND_PER_SAMPLE, SEND_STEPPED};
use crate::fader_tests::{bits, faithful, lane};
use crate::tests::PlanRig;
use transit_audio_io::AudioBuffer;
use transit_math::gain::{FADER_CAP_DB, db_to_gain_f64};
use transit_model::{AutomationLane, AutomationMode, SendSlot, SourceAudio, SourceId};

/// A track playing 1.0 (stereo, or mono when `mono`) whose own output goes nowhere and whose send 0,
/// stored at 0 dB, feeds a stereo bus read by a stereo aux into the main mix. The aux at 0 dB with its
/// hard-left and hard-right balance pans passes the bus bit for bit, so the main mix is the send's
/// gain times its pan coefficient at each sample. `lanes` go on the track, which reads in Read and
/// monitors its input (for the live renders that use it).
pub(crate) fn send_scene(rate: u32, mono: bool, pre_fader: bool, lanes: Vec<AutomationLane>) -> (Session, TrackId) {
    let mut s = Session { sample_rate: transit_time::SampleRate::new(rate).unwrap(), ..Session::default() };
    let (fmt, ch) = if mono { (ChannelFormat::Mono, 1) } else { (ChannelFormat::Stereo, 2) };
    let t = s.add_track(TrackKind::Audio, fmt, None);
    let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![1.0f32; 24_000]; ch] };
    s.pool.insert(SourceId(931), Arc::new(SourceAudio::new(buf)));
    let id = s.new_clip_id();
    let bus = s.add_bus("Send", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(931), 0, 0, 24_000));
    tr.mixer.output = Route::None;
    tr.mixer.automation_mode = AutomationMode::Read;
    let mut snd = SendSlot::new(Route::Bus(bus));
    snd.level_db = 0.0;
    snd.pre_fader = pre_fader;
    tr.mixer.sends[0] = Some(snd);
    tr.automation = lanes;
    (s, t)
}

/// Renders `s` from `start` for `len` samples in blocks cycling through `sizes`, on a device at `rate`
/// Hz whose largest block is `max`; with `input`, the live input is 1.0 on two channels (a monitoring
/// track hears it). Channel-major main mix.
pub(crate) fn render_live(s: &Session, rate: u32, max: usize, start: Samples, len: usize, sizes: &[usize], input: bool) -> Vec<Vec<f32>> {
    let mut rig = PlanRig::at_rate(max, rate);
    rig.eng.serial = true;
    rig.publish(s);
    if input {
        rig.eng.input = vec![vec![1.0f32; max]; 2];
    }
    let ch = rig.eng.main_channels().max(2);
    let mut out = vec![Vec::new(); ch];
    let mut buf = vec![vec![0.0f32; max]; ch];
    let (mut done, mut k) = (0usize, 0usize);
    while done < len {
        let n = sizes[k % sizes.len()].min(len - done).min(max);
        k += 1;
        rig.eng.render_active(start + done as i64, n, &mut buf);
        for (o, b) in out.iter_mut().zip(&buf) {
            o.extend_from_slice(&b[..n]);
        }
        done += n;
    }
    out
}

/// The main mix of `s` stopped at `pos` (every sample there), from its monitored input.
fn stopped_at(s: &Session, pos: i64) -> Vec<Vec<f32>> {
    let mut rig = PlanRig::new(64);
    rig.eng.serial = true;
    rig.publish(s);
    rig.eng.monitor_only = true;
    rig.eng.input = vec![vec![1.0f32; 64]; 2];
    let mut out = rig.render(pos);
    for _ in 0..2 {
        out = rig.render(pos);
    }
    out
}

/// Decision 2's value of a linear lane at `n`, computed from its points in the record's operation order.
pub(crate) fn lane_value(points: &[(Samples, f32)], n: Samples) -> f64 {
    let first = points.iter().position(|p| p.0 >= n);
    match first {
        None => f64::from(points.last().unwrap().1),
        Some(i) if points[i].0 == n => f64::from(points[i].1),
        Some(0) => f64::from(points[0].1),
        Some(i) => {
            let (a, u) = (points[i - 1].0, f64::from(points[i - 1].1));
            let (b, w) = (points[i].0, f64::from(points[i].1));
            u + (w - u) * ((n - a) as f64 / (b - a) as f64)
        }
    }
}

/// Decision 2's value of a step lane at `n` (the last value at or before `n`, a group's first at its time).
fn step_value(points: &[(Samples, f32)], n: Samples) -> f64 {
    match points.iter().position(|p| p.0 >= n) {
        Some(i) if points[i].0 == n => f64::from(points[i].1),
        Some(0) => f64::from(points[0].1),
        Some(i) => f64::from(points[i - 1].1),
        None => f64::from(points.last().unwrap().1),
    }
}

/// The level the oracle prescribes for a dB input (decision 3 before its rounding).
fn lev(x: f64) -> f64 {
    if x <= -144.0 { 0.0 } else { 10f64.powf(x.min(12.0) / 20.0) }
}

/// The lane gate's count at `n` from a Mute lane's points over a window of `ns` samples (decision 6).
fn lane_count(points: &[(Samples, f32)], n: Samples, ns: i64) -> i64 {
    if points.is_empty() {
        return ns;
    }
    (n - ns + 1..=n).filter(|&k| step_value(points, k) < 0.5).count() as i64
}

/// The oracle of the amendment's section 3 for a send with its hand gates open: `lev(L(n))` times the
/// strip's lane-gate ratio (pre-fader) at `n`, with `mute` the track's Mute lane.
fn send_oracle(level: &[(Samples, f32)], mute: &[(Samples, f32)], ns: i64, n: Samples) -> f64 {
    let x = if level.is_empty() { 0.0 } else { lane_value(level, n) };
    lev(x) * (lane_count(mute, n, ns) as f64 / ns as f64)
}

/// The send stepping over `len` samples of `s` from `start` on a device at `rate` Hz (live input when
/// `input`), against the per-sample send level (the `SEND_PER_SAMPLE` seam): bit-equal at every
/// anchor (multiples of 64 and the lane's group times `times`), within one `f32` step with the same
/// zero set everywhere, bit-identical at every partition and (without input) in the bounce. Returns
/// the stepped samples of the one-sample-block render, how many differ from the per-sample rule, and
/// that render.
pub(crate) fn check_send(
    what: &str,
    s: &Session,
    rate: u32,
    start: Samples,
    len: usize,
    mut times: Vec<Samples>,
    input: bool,
) -> (usize, usize, Vec<Vec<f32>>) {
    times.sort_unstable();
    times.dedup();
    let run = |on: bool, sizes: &[usize]| {
        SEND_PER_SAMPLE.with(|p| p.set(on));
        let out = render_live(s, rate, 4096, start, len, sizes, input);
        SEND_PER_SAMPLE.with(|p| p.set(false));
        out
    };
    let reference = run(true, &[4096]);
    SEND_STEPPED.with(|c| c.set(0));
    let stepped = run(false, &[1]);
    let count = SEND_STEPPED.with(std::cell::Cell::get);
    let mut differ = 0usize;
    for (c, (sc, rc)) in stepped.iter().zip(&reference).enumerate() {
        for (k, (&g, &r)) in sc.iter().zip(rc).enumerate() {
            let n = start + k as i64;
            if n.rem_euclid(64) == 0 || times.binary_search(&n).is_ok() {
                assert_eq!(g.to_bits(), r.to_bits(), "{what}, channel {c}, anchor {n}: the per-sample value itself");
            }
            assert!(g.to_bits().abs_diff(r.to_bits()) <= 1 && (g == 0.0) == (r == 0.0), "{what}, channel {c}, sample {n}: {g:e} against {r:e}");
            differ += usize::from(g != r);
        }
    }
    let first = bits(&stepped);
    for sizes in [&[7usize][..], &[64], &[100], &[256], &[1024], &[2048], &[5, 300, 1, 4096, 77, 1024, 2, 640]] {
        assert_eq!(bits(&run(false, sizes)), first, "{what}, partition {sizes:?}");
    }
    if !input {
        let bounce = render_range(s, Range::new(start, start + len as i64), 1024);
        assert_eq!(bits(&bounce), first, "{what}: the bounce");
    }
    (count, differ, stepped)
}

/// Amendment test 1's lane: from 0 dB at 0 to -288 dB at 254 (file values), so `L(127)` is exactly
/// -144 (127/254 is one half): the interval [64, 128) is above the floor at every sample but its last.
const FLOOR: [(Samples, f32); 2] = [(0, 0.0), (254, -288.0)];
/// Amendment test 2's lane: from 0 dB at 0 to +24 dB at 100 (file values): `L(50)` is exactly +12, so
/// the interval [0, 64) passes the cap from sample 51 on.
const CAP: [(Samples, f32); 2] = [(0, 0.0), (100, 24.0)];

#[test]
fn a_send_level_at_the_floor_inside_an_interval_is_exactly_zero_and_leaves_the_destination_untouched() {
    for rate in [48_000u32, 192_000] {
        let (s, _) = send_scene(rate, false, false, vec![lane(AutoParam::SendLevel(0), &FLOOR)]);
        for b in [1usize, 7, 64, 100, 256, 1024] {
            let out = render_live(&s, rate, 1024, 0, 512, &[b], false);
            for c in &out {
                assert_eq!(c[127].to_bits(), 0, "{rate} Hz, block {b}: L(127) is exactly the floor (got {:e})", c[127]);
                assert!(c[64..127].iter().all(|&x| x > 0.0), "{rate} Hz, block {b}: above the floor before it");
                assert!(c[127..].iter().all(|&x| x.to_bits() == 0), "{rate} Hz, block {b}: at or below the floor from it on");
            }
        }
        check_send(&format!("the floor at {rate} Hz"), &s, rate, 0, 1024, vec![0, 254], false);
    }
    // The destination sample is not touched: a -0.0 bus sample stays -0.0 where the gain is 0.
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Main) });
    tr.automation.push(lane(AutoParam::SendLevel(0), &FLOOR));
    let dst = stage_send(s.track(t).unwrap(), &vec![vec![1.0f32; 192]; 2], -0.0, 0, 192, &[64, 64, 64]);
    for c in &dst {
        assert!(c[64..127].iter().all(|&x| x > 0.0));
        assert_eq!(c[127].to_bits(), (-0.0f32).to_bits(), "untouched at the floor sample");
        assert!(c[128..].iter().all(|&x| x.to_bits() == (-0.0f32).to_bits()), "untouched below the floor");
    }
}

#[test]
fn a_send_level_past_the_cap_inside_an_interval_is_not_stepped_and_carries_the_cap() {
    let cap = db_to_gain_f64(12.0, FADER_CAP_DB);
    for rate in [48_000u32, 192_000] {
        let (s, _) = send_scene(rate, false, false, vec![lane(AutoParam::SendLevel(0), &CAP)]);
        SEND_STEPPED.with(|c| c.set(0));
        let out = render_live(&s, rate, 64, 0, 64, &[64], false);
        assert_eq!(SEND_STEPPED.with(std::cell::Cell::get), 0, "{rate} Hz: L(63) is above the cap, so [0, 64) is not stepped");
        for c in &out {
            for (n, g) in c.iter().enumerate().skip(51) {
                assert_eq!(g.to_bits(), cap.to_bits(), "{rate} Hz, sample {n}: the cap's value");
            }
            for (n, &g) in c.iter().enumerate().take(51) {
                assert_eq!(
                    g.to_bits(),
                    db_to_gain_f64(lane_value(&CAP, n as i64), FADER_CAP_DB).to_bits(),
                    "{rate} Hz, sample {n}: the per-sample rule"
                );
            }
        }
        SEND_STEPPED.with(|c| c.set(0));
        render_live(&s, rate, 64, 128, 64, &[64], false);
        assert!(SEND_STEPPED.with(std::cell::Cell::get) == 0, "{rate} Hz: flat at +24 dB after the lane: constant, not stepped");
        check_send(&format!("the cap at {rate} Hz"), &s, rate, 0, 1024, vec![0, 100], false);
    }
}

#[test]
fn a_send_stopped_at_the_floor_or_the_cap_renders_as_played_through() {
    for (what, pts, at) in [("the floor", FLOOR, 127i64), ("the cap", CAP, 60)] {
        let (mut s, t) = send_scene(48_000, false, false, vec![lane(AutoParam::SendLevel(0), &pts)]);
        s.track_mut(t).unwrap().mixer.input_monitor = true;
        let played = render_live(&s, 48_000, 1024, 0, 256, &[256], true);
        let stopped = stopped_at(&s, at);
        for (c, (p, q)) in played.iter().zip(&stopped).enumerate() {
            assert!(q.iter().all(|x| x.to_bits() == q[0].to_bits()), "{what}, channel {c}: one value while stopped");
            assert_eq!(q[0].to_bits(), p[at as usize].to_bits(), "{what}, channel {c}: stopped at {at} as played");
        }
    }
}

/// Sends `src` through send 0 of `t` (as the routing does, with the strip gate open) into a stereo
/// destination filled with `fill`, over `frames` from `pos` in blocks of `sizes`.
fn stage_send(t: &Track, src: &[Vec<f32>], fill: f32, pos: Samples, frames: usize, sizes: &[usize]) -> Vec<Vec<f32>> {
    let gains = crate::compile::GainIndexes::default();
    let ramps = TouchRamps::default();
    let snd = t.mixer.sends[0].as_ref().unwrap();
    let mut dst = vec![vec![fill; frames]; 2];
    let mut chunk = crate::matrix::Chunk::new();
    let n_s = crate::monitor_gate::switch_samples(48_000);
    let (mut done, mut k) = (0usize, 0usize);
    while done < frames {
        let n = sizes[k % sizes.len()].min(frames - done);
        k += 1;
        let at = pos + done as i64;
        let level = crate::fader::send::SendLevel::new(
            t,
            crate::fader::mixer_lane(t, &gains, 0, crate::fader::MixerLane::SendLevel(0)),
            0,
            snd.level_db,
            &ramps,
        );
        let mute = crate::gate::step_lane(t, crate::fader::mixer_lane(t, &gains, 0, crate::fader::MixerLane::SendMute(0)), &AutoParam::SendMute(0));
        let hand = crate::gate::HandRun { h0: n_s, target: n_s };
        let mut gain = crate::summing::StageGain::Send {
            level: level.run(at, n, false, crate::hand::RampRun::NONE),
            gate: crate::gate::GateRun::new(hand, mute, n_s, at, n, false),
            strip: crate::gate::GateRun::fixed(1.0),
            witness: None,
        };
        let pans = if src.len() == 1 {
            let lane = crate::fader::mixer_lane(t, &gains, 0, crate::fader::MixerLane::SendPan(0));
            [crate::fader::pan::PanTerm::new(t, lane, &AutoParam::SendPan(0), snd.pan, &ramps), crate::fader::pan::PanTerm::fixed(0.0)]
        } else {
            [crate::fader::pan::PanTerm::fixed(-1.0), crate::fader::pan::PanTerm::fixed(1.0)]
        };
        let fmt = if src.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let shifted: Vec<Vec<f32>> = src.iter().map(|c| c[done..done + n].to_vec()).collect();
        let mut out: Vec<Vec<f32>> = dst.iter().map(|c| c[done..done + n].to_vec()).collect();
        let stage = crate::summing::Stage {
            src: &shifted,
            src_fmt: fmt,
            dst: &mut out,
            dst_fmt: ChannelFormat::Stereo,
            law: PanLaw::Minus3,
            surround: None,
            pans,
            rows: usize::from(src.len() == 1),
        };
        let mut rows = Default::default();
        let hand = crate::summing::Hand { rows: &mut rows, snapshot: 0, nc: 960, key: 0 };
        crate::summing::sum_into(stage, &mut gain, at, n, false, &mut chunk, hand);
        for (d, o) in dst.iter_mut().zip(&out) {
            d[done..done + n].copy_from_slice(o);
        }
        done += n;
    }
    dst
}

#[test]
fn the_send_stepping_is_partition_invariant_and_within_one_step_of_the_oracle_and_the_per_sample_rule() {
    type Pts = &'static [(Samples, f32)];
    let explicit: [(&str, Pts); 4] = [
        ("groups at one time", &[(0, -10.0), (1_000, -20.0), (1_000, -3.0), (1_000, -7.0), (3_000, -30.0)]),
        ("adjacent groups", &[(0, -10.0), (2_000, -4.0), (2_001, -8.0), (2_002, -1.0), (4_000, 0.0)]),
        ("points at 64k - 1", &[(0, -30.0), (4_095, -2.0), (8_191, -40.0), (12_287, -6.0)]),
        ("a lane starting after the first blocks", &[(5_000, -20.0), (7_000, 0.0), (9_000, -12.0)]),
    ];
    for rate in [48_000u32, 192_000] {
        let ns = i64::from(crate::monitor_gate::switch_samples(rate));
        for (what, pts) in explicit {
            let (s, _) = send_scene(rate, false, false, vec![lane(AutoParam::SendLevel(0), pts)]);
            let (count, _, out) = check_send(&format!("{what} at {rate} Hz"), &s, rate, 0, 13_000, pts.iter().map(|p| p.0).collect(), false);
            assert!(count > 1_000, "{what} at {rate} Hz: the stepping runs ({count})");
            oracle_check(what, &out, pts, &[], ns, 0);
        }
        // A pre-fader send under a moving strip gate: the track's Mute lane toggles.
        let level: Pts = &[(0, -3.0), (6_000, -40.0), (6_000, -10.0), (12_000, 6.0)];
        let mute: Pts = &[(0, 0.0), (1_000, 1.0), (1_150, 0.0), (3_001, 1.0), (3_700, 0.0), (8_191, 1.0), (8_192, 0.0)];
        let (s, _) = send_scene(rate, false, true, vec![lane(AutoParam::SendLevel(0), level), lane(AutoParam::Mute, mute)]);
        let (count, _, out) =
            check_send(&format!("pre-fader under a moving gate at {rate} Hz"), &s, rate, 0, 13_000, level.iter().map(|p| p.0).collect(), false);
        assert!(count > 1_000);
        oracle_check("pre-fader under a moving gate", &out, level, mute, ns, 0);
        // A post-fader send behind a stepped fader: the send's own stepping against its per-sample
        // rule, the fader stepped in both (two stages in sequence, each rounded once).
        let vol: Pts = &[(0, -20.0), (5_000, 0.0), (9_000, -30.0)];
        let (s, _) = send_scene(rate, false, false, vec![lane(AutoParam::SendLevel(0), level), lane(AutoParam::Volume, vol)]);
        let (count, _, _) =
            check_send(&format!("post-fader behind a stepped fader at {rate} Hz"), &s, rate, 0, 13_000, level.iter().map(|p| p.0).collect(), false);
        assert!(count > 1_000);
        // A scene beginning at a negative position (the pre-count zone), on the live input.
        let neg: Pts = &[(-5_000, -30.0), (-1_000, -6.0), (2_000, -18.0)];
        let (mut s, t) = send_scene(rate, false, false, vec![lane(AutoParam::SendLevel(0), neg)]);
        s.track_mut(t).unwrap().mixer.input_monitor = true;
        let (count, _, out) = check_send(&format!("a negative start at {rate} Hz"), &s, rate, -4_000, 8_000, neg.iter().map(|p| p.0).collect(), true);
        assert!(count > 1_000);
        oracle_check("a negative start", &out, neg, &[], ns, -4_000);
        // Random lanes (groups, values past the cap and at the floor).
        for seed in [1u64, 2, 3] {
            let pts = random_points(seed);
            let (s, _) = send_scene(rate, false, false, vec![lane(AutoParam::SendLevel(0), &pts)]);
            let (count, differ, out) =
                check_send(&format!("seed {seed} at {rate} Hz"), &s, rate, 0, 21_000, pts.iter().map(|p| p.0).collect(), false);
            assert!(count > 5_000, "seed {seed}: the stepping runs");
            oracle_check(&format!("seed {seed}"), &out, &pts, &[], ns, 0);
            println!("seed {seed} at {rate} Hz: {differ} of 21000 samples one step from the per-sample rule");
        }
    }
}

/// Every sample of `out` (channel 0, from `start`) within one `f32` step of the oracle where both are
/// nonzero, and zero exactly where the oracle is.
fn oracle_check(what: &str, out: &[Vec<f32>], level: &[(Samples, f32)], mute: &[(Samples, f32)], ns: i64, start: Samples) {
    for (k, &g) in out[0].iter().enumerate() {
        let n = start + k as i64;
        let x = send_oracle(level, mute, ns, n);
        if x == 0.0 {
            assert_eq!(g.to_bits(), 0, "{what}, sample {n}: the oracle is 0");
        } else {
            assert!(faithful(g, x), "{what}, sample {n}: {g:e} against {x:e}");
        }
    }
}

/// A seeded SendLevel lane over 20,000 samples: values from -60 to +14 dB, sometimes the floor, and
/// sometimes a second point at the same time (a group).
fn random_points(seed: u64) -> Vec<(Samples, f32)> {
    let mut x = seed;
    let mut next = move |m: u64| {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (x >> 33) % m
    };
    let mut at = 0i64;
    let mut pts = Vec::new();
    while at < 20_000 {
        let v = if next(23) == 0 { -144.0 } else { -60.0 + next(200) as f32 * 0.37 };
        pts.push((at, v));
        at += if next(9) == 0 { 0 } else { 1 + next(700) as i64 };
    }
    pts
}

/// Amendment test 8's lane: points (0, -109106274304 dB) and (692067905911, +105980485632 dB), both
/// exact `f32` values, rendered over the interval from anchor 351062756224, where the lane is in range
/// at its first and last samples.
const ADVERSARIAL: [(Samples, f32); 2] = [(0, -109_106_274_304.0), (692_067_905_911, 105_980_485_632.0)];
const ADVERSARIAL_ANCHOR: Samples = 351_062_756_224;

#[test]
fn a_lane_past_the_numerical_bound_is_evaluated_per_sample() {
    assert_eq!(f64::from(ADVERSARIAL[0].1), -109_106_274_304.0);
    assert_eq!(f64::from(ADVERSARIAL[1].1), 105_980_485_632.0);
    let (mut s, t) = send_scene(48_000, false, false, vec![lane(AutoParam::SendLevel(0), &ADVERSARIAL)]);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    let (l0, l1) = (lane_value(&ADVERSARIAL, ADVERSARIAL_ANCHOR), lane_value(&ADVERSARIAL, ADVERSARIAL_ANCHOR + 63));
    assert!(l0 > -144.0 && l0 <= 12.0 && l1 > -144.0 && l1 <= 12.0, "in range at both ends: {l0} {l1}");
    SEND_STEPPED.with(|c| c.set(0));
    let (count, differ, out) = check_send("the adversarial lane", &s, 48_000, ADVERSARIAL_ANCHOR, 64, vec![], true);
    assert_eq!(count, 0, "outside the bound: not stepped");
    assert_eq!(differ, 0, "every sample is the per-sample rule");
    for (k, &g) in out[0].iter().enumerate() {
        let n = ADVERSARIAL_ANCHOR + k as i64;
        let want = db_to_gain_f64(lane_value(&ADVERSARIAL, n), FADER_CAP_DB);
        assert_eq!(g.to_bits(), want.to_bits(), "sample {n}: the per-sample rule");
    }
    // At the edge: points at exactly -2^20 and +2^20 dB over a span of 2^40 - 1 samples, ascending and
    // exchanged, on an in-range interval from anchor 2^39: stepped, within one step of the oracle.
    let b = 1_048_576.0f32;
    let span = (1i64 << 40) - 1;
    for pts in [[(0, -b), (span, b)], [(0, b), (span, -b)]] {
        let (mut s, t) = send_scene(48_000, false, false, vec![lane(AutoParam::SendLevel(0), &pts)]);
        s.track_mut(t).unwrap().mixer.input_monitor = true;
        let anchor = 1i64 << 39;
        let (count, _, out) = check_send("at the bound", &s, 48_000, anchor, 64, vec![], true);
        assert!(count > 0, "at the bound: stepped");
        oracle_check("at the bound", &out, &pts, &[], 240, anchor);
    }
}

#[test]
fn a_send_level_touch_return_is_per_sample_then_stepped_alike_at_every_partition() {
    let end = -30.0f32;
    let lane_db = |k: usize| -20.0 + (f64::from(end) - -20.0) * (k as f64 / 40_000.0);
    let (mut s, t) = send_scene(48_000, false, false, vec![lane(AutoParam::SendLevel(0), &[(0, -20.0), (40_000, end)])]);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.mixer.sends[0].as_mut().unwrap().level_db = -6.0;
    tr.mixer.touched = vec![AutoParam::SendLevel(0)];
    let len = crate::touch::return_samples(48_000) as usize;
    let release = 2_048usize;
    let total = release + len + 2_048;
    let mut renders = Vec::new();
    for b in [1usize, 64, 256, 1024] {
        let mut rig = PlanRig::new(1024);
        rig.eng.serial = true;
        rig.publish(&s);
        let mut out = Vec::new();
        let mut buf = vec![vec![0.0f32; 1024]; 2];
        let mut pos = 0usize;
        while pos < total {
            if pos == release {
                let mut released = s.clone();
                released.track_mut(t).unwrap().mixer.touched.clear();
                rig.publish(&released);
            }
            let n = b.min(total - pos);
            rig.eng.render_active(pos as i64, n, &mut buf);
            out.extend_from_slice(&buf[0][..n]);
            pos += n;
        }
        renders.push((b, out));
    }
    let (_, first) = &renders[0];
    for (k, &g) in first.iter().enumerate() {
        if k >= release && k - release >= len {
            let exact = 10f64.powf(lane_db(k) / 20.0);
            assert!(faithful(g, exact), "sample {k}: {g:e} against {exact:e}");
            continue;
        }
        let want = if k < release {
            db_to_gain_f64(-6.0, FADER_CAP_DB)
        } else {
            let left = (len - (k - release)) as f64;
            db_to_gain_f64(-6.0 + (lane_db(k) - -6.0) * (1.0 - left / len as f64), FADER_CAP_DB)
        };
        assert_eq!(g.to_bits(), want.to_bits(), "sample {k}: the prescribed per-sample expression");
    }
    let first: Vec<u32> = first.iter().map(|x| x.to_bits()).collect();
    for (b, out) in &renders {
        assert_eq!(out.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), first, "block {b}");
    }
}

#[test]
fn a_send_level_does_bounded_work_per_block() {
    // A constant block over a group of 100,000 equal points reads a bounded number of points.
    let mut pts = vec![(0, -6.0f32)];
    pts.extend((0..100_000).map(|_| (300, -6.0f32)));
    pts.push((600, -6.0));
    let (s, _) = send_scene(48_000, false, false, vec![lane(AutoParam::SendLevel(0), &pts)]);
    crate::fader::CONSTANT_READS.with(|c| c.set(0));
    let out = render_live(&s, 48_000, 256, 200, 256, &[256], false);
    let reads = crate::fader::CONSTANT_READS.with(std::cell::Cell::get);
    let want = db_to_gain_f64(-6.0, FADER_CAP_DB);
    assert!(out[0].iter().all(|x| x.to_bits() == want.to_bits()), "a constant -6 dB");
    assert!(reads <= 8, "the send's constant-block decision reads its first and last points: {reads}");
    // A moving lane through a 100,000-point group: one group crossing per sample, and a replay of at
    // most 63 multiplies at a block start.
    let mut pts = vec![(0, -30.0f32)];
    pts.extend((0..100_000).map(|i| (300, -20.0 + (i % 7) as f32)));
    pts.push((900, -3.0));
    let (s, _) = send_scene(48_000, false, false, vec![lane(AutoParam::SendLevel(0), &pts)]);
    crate::fader::MOST_STEPS.with(|c| c.set(0));
    MOST_REPLAY.with(|c| c.set(0));
    for b in [1usize, 7, 100, 256] {
        render_live(&s, 48_000, 256, 0, 1_200, &[b], false);
    }
    let steps = crate::fader::MOST_STEPS.with(std::cell::Cell::get);
    let replay = MOST_REPLAY.with(std::cell::Cell::get);
    assert!(steps <= 1, "one group crossing per sample: {steps}");
    assert!((1..=63).contains(&replay), "a replay from the anchor: {replay}");
}

#[test]
fn send_mute_and_send_pan_lanes_are_read() {
    // A SendMute lane closes the send over the 5 ms gate ramp from its breakpoint.
    let mute: [(Samples, f32); 3] = [(0, 0.0), (1_000, 1.0), (3_000, 0.0)];
    let (s, _) = send_scene(48_000, false, false, vec![lane(AutoParam::SendMute(0), &mute)]);
    let out = render_live(&s, 48_000, 1024, 0, 4_096, &[256], false);
    for (n, &g) in out[0].iter().enumerate() {
        let want = (lane_count(&mute, n as i64, 240) as f64 / 240.0) as f32;
        assert_eq!(g.to_bits(), want.to_bits(), "send mute, sample {n}");
    }
    assert_eq!(out[0][999], 1.0);
    assert_eq!(out[0][1000], 239.0 / 240.0);
    assert_eq!(out[0][1239].to_bits(), 0);
    assert_eq!(out[0][3239], 1.0);
    // A SendPan lane moves a mono send between the channels, with the law's exact values at its
    // breakpoints: hard left at 0, the centre at 2,000, hard right from 4,000.
    let pan: [(Samples, f32); 3] = [(0, -1.0), (2_000, 0.0), (4_000, 1.0)];
    let (s, _) = send_scene(48_000, true, false, vec![lane(AutoParam::SendPan(0), &pan)]);
    let out = render_live(&s, 48_000, 1024, 0, 4_096, &[100], false);
    for (n, want) in [
        (0usize, gains(-1.0, PanLaw::Minus3)),
        (2_000, gains(0.0, PanLaw::Minus3)),
        (4_000, gains(1.0, PanLaw::Minus3)),
        (4_095, gains(1.0, PanLaw::Minus3)),
    ] {
        assert_eq!((out[0][n].to_bits(), out[1][n].to_bits()), (want.0.to_bits(), want.1.to_bits()), "send pan at {n}");
    }
    assert_eq!((out[0][0], out[1][0]), (1.0, 0.0), "hard left is exactly (1, 0)");
    assert!(out[1][1] > 0.0 && out[1][1] < out[1][1_000] && out[1][1_000] < out[1][1_999], "moving right between knots");
}
