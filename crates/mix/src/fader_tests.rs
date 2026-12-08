//! The fader stage per sample (ADR 0058, slice G1): #501's case against the closed form, block-partition
//! invariance and live against bounce for a fixed snapshot, the in-place zero and unity rule on the
//! constant and the moving path, the trim lane and VCA summed in dB, a Touch return per sample, groups
//! of breakpoints sharing a time crossed in one step, and the master's cap. Expected values come from
//! the lane's points by an independent formula (exact rational positions), or through `transit_math`'s
//! conversion; nothing is captured from the code under test.

#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::tests::PlanRig;
use transit_audio_io::AudioBuffer;
use transit_math::gain::{FADER_CAP_DB, db_to_gain_f64};
use transit_model::{AutomationLane, AutomationMode, AutomationPoint, SourceAudio, SourceId};

#[path = "fader_device_tests.rs"]
mod device;

/// A stereo audio track playing a constant `level` on both channels from sample 0 (source `src`).
pub(crate) fn stereo_dc(s: &mut Session, level: f32, frames: usize, src: u64) -> TrackId {
    stereo_dc_at(s, 48_000, level, frames, src)
}

/// [`stereo_dc`] with its source at `rate` Hz.
pub(crate) fn stereo_dc_at(s: &mut Session, rate: u32, level: f32, frames: usize, src: u64) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![level; frames]; 2] };
    s.pool.insert(SourceId(src), Arc::new(SourceAudio::new(buf)));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(src), 0, 0, frames as i64));
    t
}

/// A lane holding `points` exactly as given (duplicates and values past the setter's clamp kept, as a
/// loaded file can hold them).
pub(crate) fn lane(param: AutoParam, points: &[(Samples, f32)]) -> AutomationLane {
    let mut l = AutomationLane::new(param);
    l.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
    l
}

fn trim_param() -> AutoParam {
    AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }
}

/// Renders `s` over `segments` (start, length) in blocks whose sizes cycle through `sizes` (each cut
/// at its segment's end), on an engine whose largest block is `max`; channel-major output.
pub(crate) fn render_parts(s: &Session, max: usize, segments: &[(Samples, usize)], sizes: &[usize]) -> Vec<Vec<f32>> {
    render_parts_at(s, 48_000, max, segments, sizes)
}

/// [`render_parts`] on a device at `rate` Hz.
pub(crate) fn render_parts_at(s: &Session, rate: u32, max: usize, segments: &[(Samples, usize)], sizes: &[usize]) -> Vec<Vec<f32>> {
    let mut rig = PlanRig::at_rate(max, rate);
    rig.eng.serial = true;
    rig.publish(s);
    let ch = rig.eng.main_channels().max(2);
    let mut out = vec![Vec::new(); ch];
    let mut buf = vec![vec![0.0f32; max]; ch];
    let mut k = 0usize;
    for &(start, len) in segments {
        let mut done = 0usize;
        while done < len {
            let n = sizes[k % sizes.len()].min(len - done).min(max);
            k += 1;
            rig.eng.render_active(start + done as i64, n, &mut buf);
            for (o, b) in out.iter_mut().zip(&buf) {
                o.extend_from_slice(&b[..n]);
            }
            done += n;
        }
    }
    out
}

pub(crate) fn bits(out: &[Vec<f32>]) -> Vec<Vec<u32>> {
    out.iter().map(|c| c.iter().map(|x| x.to_bits()).collect()).collect()
}

/// #501's lane, linear in dB: 0 dB to sample 100, -24 dB at 356 and after.
const CASE: [(Samples, f32); 3] = [(0, 0.0), (100, 0.0), (356, -24.0)];

/// The case's lane value at `n` from its points, with the exact rational position.
fn case_db(n: i64) -> f64 {
    if n <= 100 {
        0.0
    } else if n >= 356 {
        -24.0
    } else {
        -24.0 * ((n - 100) as f64 / 256.0)
    }
}

/// True when `g` is one of the two `f32` values bracketing `exact` (within one `f32` step).
pub(crate) fn faithful(g: f32, exact: f64) -> bool {
    let near = exact as f32;
    let (lo, hi) = if f64::from(near) <= exact { (near, near.next_up()) } else { (near.next_down(), near) };
    g == lo || g == hi
}

const SIZES: [usize; 7] = [1, 7, 64, 100, 256, 1024, 2048];

#[test]
fn the_501_case_follows_the_closed_form_at_every_block_size_and_in_a_bounce_on_a_track_and_the_master() {
    for on_master in [false, true] {
        let mut s = Session::default();
        let t = stereo_dc(&mut s, 1.0, 8192, 901);
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let tr = s.track_mut(if on_master { m } else { t }).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Volume, &CASE));
        let mut renders: Vec<(String, Vec<Vec<f32>>)> =
            SIZES.iter().map(|&b| (format!("block {b}"), render_parts(&s, 2048, &[(0, 4096)], &[b]))).collect();
        renders.push(("bounce".into(), render_range(&s, Range::new(0, 4096), 1024)));
        for (what, out) in &renders {
            for c in out {
                for (n, &g) in c.iter().enumerate() {
                    let exact = 10f64.powf(case_db(n as i64) / 20.0);
                    assert!(faithful(g, exact), "master {on_master}, {what}, sample {n}: {g:e} against {exact:e}");
                }
                assert_eq!(c[100], 1.0, "master {on_master}, {what}: exactly 1.0 at sample 100");
                assert_eq!(c[228].to_bits(), db_to_gain_f64(-12.0, FADER_CAP_DB).to_bits(), "master {on_master}, {what}: -12 dB at 228");
                for (n, &g) in c.iter().enumerate().skip(356) {
                    assert_eq!(g.to_bits(), db_to_gain_f64(-24.0, FADER_CAP_DB).to_bits(), "master {on_master}, {what}: -24 dB at {n}");
                }
            }
        }
        let first = bits(&renders[0].1);
        for (what, out) in &renders {
            assert_eq!(bits(out), first, "master {on_master}: {what} renders as the first");
        }
    }
}

#[test]
fn a_one_sample_dip_to_the_floor_is_exactly_zero_at_every_block_size() {
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 4096, 902);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (1000, 0.0), (1001, -144.0), (1002, 0.0)]));
    for b in SIZES {
        let out = render_parts(&s, 2048, &[(0, 2048)], &[b]);
        for c in &out {
            assert_eq!((c[1000], c[1001].to_bits(), c[1002]), (1.0, 0.0f32.to_bits(), 1.0), "block {b}");
        }
    }
}

/// The scene of the partition test: two tracks with Volume lanes (a group of breakpoints sharing a
/// time, a stretch at the floor, a value past the +12 dB cap), trim lanes (one holding a static +9 dB
/// fader over the cap), a VCA with its own lane, a master lane, and two tempo changes, so the render
/// splits blocks.
fn partition_scene() -> Session {
    let mut s = Session::default();
    s.tempo.set_tempo(960 * 3, 97.0).unwrap();
    s.tempo.set_tempo(960 * 7, 133.0).unwrap();
    let a = stereo_dc(&mut s, 0.75, 40_000, 903);
    let b = stereo_dc(&mut s, -0.5, 40_000, 904);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let vid = vca.0;
    let tr = s.track_mut(a).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.vca = Some(vid);
    tr.automation.push(lane(
        AutoParam::Volume,
        &[(0, -3.0), (777, -20.0), (777, 4.0), (777, -9.0), (2_000, -144.0), (2_600, -144.0), (3_100, 0.0), (5_000, 20.0), (9_000, 6.0)],
    ));
    tr.automation.push(lane(trim_param(), &[(0, 0.0), (1_500, 9.0), (4_000, -6.0)]));
    let tr = s.track_mut(b).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.volume_db = 9.0;
    tr.automation.push(lane(trim_param(), &[(0, 6.0), (6_000, 6.0), (8_000, -30.0)]));
    let tr = s.track_mut(vca).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (3_333, -12.0), (7_000, 3.0)]));
    let tr = s.track_mut(m).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Volume, &[(0, 2.0), (4_444, 2.0), (4_445, -18.0), (10_000, 0.0)]));
    s
}

/// Played through, a locate forward, a loop wrap back and a stretch inside the loop again.
const SEGMENTS: [(Samples, usize); 4] = [(0, 6_000), (9_100, 1_500), (2_500, 3_000), (700, 900)];

#[test]
fn the_same_session_renders_bit_identically_at_every_partition_and_in_a_bounce() {
    let s = partition_scene();
    let partitions: [&[usize]; 6] = [&[1], &[7], &[64], &[480], &[4096], &[5, 300, 1, 4096, 77, 1024, 2, 640]];
    let reference = bits(&render_parts(&s, 4096, &SEGMENTS, partitions[0]));
    assert!(reference[0].iter().any(|&x| f32::from_bits(x).abs() > 0.1), "the scene sounds");
    for p in &partitions[1..] {
        assert_eq!(bits(&render_parts(&s, 4096, &SEGMENTS, p)), reference, "partition {p:?}");
    }
    // Live against bounce for the fixed snapshot: the plan path at 256 against the offline render at 1024.
    let live = render_parts(&s, 256, &[(0, 12_000)], &[256]);
    let bounce = render_range(&s, Range::new(0, 12_000), 1024);
    assert_eq!(bits(&live), bits(&bounce), "live at 256 equals the bounce at 1024");
}

#[test]
fn stopped_every_sample_is_at_the_parked_position() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.input_monitor = true;
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (1_000, -40.0)]));
    let mut rig = PlanRig::new(512);
    rig.eng.serial = true;
    rig.publish(&s);
    rig.eng.monitor_only = true;
    rig.eng.input = vec![vec![1.0f32; 512]; 2];
    let want = db_to_gain_f64(-40.0 * (300.0 / 1000.0), FADER_CAP_DB);
    for _ in 0..3 {
        let out = rig.render(300);
        for (i, x) in out[0].iter().enumerate() {
            assert_eq!(x.to_bits(), want.to_bits(), "stopped at 300, sample {i}");
        }
    }
}

/// Bit patterns the in-place rule must handle: signs of zero, subnormals, infinities, NaNs (quiet,
/// signaling, negative), and an ordinary value.
const SPECIAL: [u32; 12] = [
    0xbf80_0000,
    0x8000_0000,
    0x0000_0000,
    0x0000_0001,
    0x8000_0001,
    0x007f_ffff,
    0x7f80_0000,
    0xff80_0000,
    0x7fc0_0000,
    0x7f80_0001,
    0xffc0_0001,
    0x3e80_0000,
];

#[test]
fn unity_keeps_the_input_bits_and_zero_writes_positive_zero_on_both_paths() {
    use crate::fader::Gain;
    let input: Vec<f32> = SPECIAL.iter().map(|&b| f32::from_bits(b)).collect();
    let n = input.len();
    let run = |g: &Gain<'_>| {
        let mut buf = vec![input.clone(); 2];
        g.apply_in_place(&mut buf, n);
        let mut into = vec![vec![7.0f32; n]; 2];
        g.apply_into(&[input.clone(), input.clone()], &mut into, n);
        assert_eq!(bits(&buf), bits(&into), "in place and into the main mix agree");
        buf.swap_remove(0)
    };
    let ones = vec![1.0f64; n];
    let zeros = vec![0.0f64; n];
    let halves = vec![0.5f64; n];
    for (what, out) in [("constant", run(&Gain::Constant(1.0))), ("moving", run(&Gain::Moving { start: 0, level: &ones, gate: &ones }))] {
        let got: Vec<u32> = out.iter().map(|x| x.to_bits()).collect();
        assert_eq!(got, SPECIAL, "{what}: unity keeps every input bit, a signaling NaN's included");
    }
    for (what, out) in [
        ("constant", run(&Gain::Constant(0.0))),
        ("moving, gate closed", run(&Gain::Moving { start: 0, level: &ones, gate: &zeros })),
        ("moving, level at the floor", run(&Gain::Moving { start: 0, level: &zeros, gate: &ones })),
    ] {
        assert!(out.iter().all(|x| x.to_bits() == 0), "{what}: +0.0 whatever the input: {out:?}");
    }
    let (c, m) = (run(&Gain::Constant(0.5)), run(&Gain::Moving { start: 0, level: &halves, gate: &ones }));
    for (k, (a, b)) in c.iter().zip(&m).enumerate() {
        if input[k].is_nan() {
            assert!(a.is_nan() && b.is_nan(), "a NaN stays a NaN on both paths");
        } else {
            assert_eq!(a.to_bits(), b.to_bits(), "input {:#x}: the constant and moving paths agree", SPECIAL[k]);
        }
    }
}

/// The strip's buffer after the fader, with the live input monitored (copied bit for bit).
fn fader_output(s: &Session, input: &[f32], pos: i64) -> Vec<u32> {
    let mut rig = PlanRig::new(input.len());
    rig.eng.serial = true;
    rig.publish(s);
    rig.eng.input = vec![input.to_vec(); 2];
    rig.render(pos);
    let plan = rig.eng.plan.as_deref().unwrap();
    plan.tables.strips.iter().find(|st| st.id == s.tracks[0].id).unwrap().buf[0].iter().map(|x| x.to_bits()).collect()
}

#[test]
fn a_fader_at_unity_passes_its_input_bit_for_bit_and_a_muted_one_writes_positive_zero() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.input_monitor = true;
    let mut input: Vec<f32> = SPECIAL.iter().map(|&b| f32::from_bits(b)).collect();
    input.resize(64, f32::from_bits(0x7f80_0001));
    let want: Vec<u32> = input.iter().map(|x| x.to_bits()).collect();
    assert_eq!(fader_output(&s, &input, 0), want, "constant path at 0 dB");
    // A moving block whose gain reaches exactly 1.0 at sample 32 and holds it.
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Volume, &[(0, -6.0), (32, 0.0)]));
    let got = fader_output(&s, &input, 0);
    assert_eq!(got[32..], want[32..], "moving block, from the sample the gain reaches exactly 1.0");
    assert_ne!(got[..1], want[..1], "the block does move");
    // A muted strip: +0.0 for every input, NaN and infinities included, moving and constant.
    for automated in [true, false] {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.mute = true;
        if !automated {
            tr.automation.clear();
        }
        assert!(fader_output(&s, &input, 0).iter().all(|&b| b == 0), "muted (lane {automated}): +0.0");
    }
}

#[test]
fn the_trim_lane_and_a_static_vca_sum_in_db_before_one_conversion() {
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 4096, 906);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(vca).unwrap().mixer.volume_db = -6.0;
    let tr = s.track_mut(t).unwrap();
    tr.mixer.vca = Some(vca.0);
    tr.automation.push(lane(trim_param(), &[(0, 0.0), (512, -24.0)]));
    let out = render_parts(&s, 1024, &[(0, 1024)], &[1024]);
    for (n, &g) in out[0].iter().enumerate() {
        let trim = if n >= 512 { -24.0 } else { -24.0 * (n as f64 / 512.0) };
        let exact = 10f64.powf((trim - 6.0) / 20.0);
        assert!(faithful(g, exact), "sample {n}: {g:e} against {exact:e}");
        // The record's order: volume + trim lane + VCA, in f64, one conversion; at an anchor of the
        // stepping (decision 17) the level is the per-sample value itself, elsewhere within one step.
        if n % 64 == 0 {
            assert_eq!(g.to_bits(), db_to_gain_f64((0.0 + trim) + -6.0, FADER_CAP_DB).to_bits(), "sample {n}");
        }
    }
}

#[test]
fn static_levels_take_the_exact_conversion_the_vca_sums_in_f64_and_the_master_is_capped() {
    let level = |s: &Session| render_parts(s, 64, &[(0, 64)], &[64])[0][10];
    // A static VCA composed with a member (decision 4's example): summed in f64, not f32.
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 4096, 907);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    s.track_mut(vca).unwrap().mixer.volume_db = -1e-6;
    s.track_mut(t).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(t).unwrap().mixer.volume_db = -24.0;
    assert_eq!(level(&s), db_to_gain_f64(-24.0 + f64::from(-1e-6f32), FADER_CAP_DB));
    assert_eq!(f64::from(level(&s)), 0.063_095_726_072_788_24, "the record's value, not the f32 sum's 0.06309571862220764");
    // A master stored above +12 dB plays at +12.
    let mut s = Session::default();
    stereo_dc(&mut s, 0.25, 4096, 908);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.volume_db = 20.0;
    assert_eq!(level(&s), 0.25 * db_to_gain_f64(12.0, FADER_CAP_DB));
    // A static trim within f32::EPSILON of unity is applied; a trim of exactly 0 dB keeps the bits.
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 0.75, 4096, 909);
    s.track_mut(t).unwrap().mixer.trim_db = 1e-6;
    let g = db_to_gain_f64(f64::from(1e-6f32), transit_math::gain::TRIM_CAP_DB);
    assert_eq!(f64::from(g), 1.000_000_119_209_289_6);
    assert_eq!(level(&s), 0.75 * g);
    s.track_mut(t).unwrap().mixer.trim_db = 0.0;
    assert_eq!(level(&s), 0.75);
}

#[test]
fn a_touch_return_blends_per_sample_and_renders_alike_at_every_partition() {
    // A flat lane (every value exact) and a sloped one (stepped after the return, decision 17).
    for end in [-20.0f32, -30.0] {
        touch_return_case(end);
    }
}

fn touch_return_case(end: f32) {
    let lane_db = |k: usize| -20.0 + (f64::from(end) - -20.0) * (k as f64 / 40_000.0);
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 48_000, 910);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Touch;
    tr.mixer.volume_db = -6.0;
    tr.mixer.touched = vec![AutoParam::Volume];
    tr.automation.push(lane(AutoParam::Volume, &[(0, -20.0), (40_000, end)]));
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
        if k >= release && k - release >= len && end != -20.0 {
            // After the return a sloped lane is stepped: within one step of its closed form.
            let exact = 10f64.powf(lane_db(k) / 20.0);
            assert!(faithful(g, exact), "lane to {end}, sample {k}: {g:e} against {exact:e}");
            continue;
        }
        let want = if k < release {
            db_to_gain_f64(-6.0, FADER_CAP_DB)
        } else if k - release >= len {
            db_to_gain_f64(-20.0, FADER_CAP_DB)
        } else {
            let left = (len - (k - release)) as f64;
            db_to_gain_f64(-6.0 + (lane_db(k) - -6.0) * (1.0 - left / len as f64), FADER_CAP_DB)
        };
        assert_eq!(g.to_bits(), want.to_bits(), "lane to {end}, sample {k}");
    }
    let first: Vec<u32> = first.iter().map(|x| x.to_bits()).collect();
    for (b, out) in &renders {
        assert_eq!(out.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), first, "lane to {end}, block {b}");
    }
}

#[test]
fn a_group_of_100_000_points_sharing_a_time_is_crossed_in_one_step() {
    let group = |all: bool| {
        let mut pts = vec![(0, 0.0), (300, -6.0)];
        if all {
            pts.extend((1..99_999).map(|i| (300, -6.0 - (i % 17) as f32)));
        }
        pts.push((300, -12.0));
        pts.push((600, 0.0));
        let mut s = Session::default();
        let t = stereo_dc(&mut s, 1.0, 4096, 911);
        let tr = s.track_mut(t).unwrap();
        tr.mixer.automation_mode = AutomationMode::Read;
        tr.automation.push(lane(AutoParam::Volume, &pts));
        s
    };
    crate::fader::MOST_STEPS.with(|m| m.set(0));
    let full = render_parts(&group(true), 1024, &[(0, 1024)], &[1024]);
    let steps = crate::fader::MOST_STEPS.with(std::cell::Cell::get);
    assert_eq!(steps, 1, "one group crossing per sample at most");
    assert_eq!(bits(&full), bits(&render_parts(&group(false), 1024, &[(0, 1024)], &[1024])), "the same as the group's first and last");
    assert_eq!(full[0][300], db_to_gain_f64(-6.0, FADER_CAP_DB), "the group's first value at its time");
    assert_eq!(full[0][301], db_to_gain_f64(-12.0 + (0.0 - -12.0) * (1.0 / 300.0), FADER_CAP_DB), "its last value after");
}

/// A scene of pseudo-random Volume, trim and VCA lanes (groups sharing a time, stretches past the cap
/// and at the floor), from a fixed seed: what the stepping must follow. Also returns every lane's
/// group times (unsorted; [`check_stepping`] sorts them).
fn random_scene(seed: u64) -> (Session, Vec<Samples>) {
    let mut x = seed;
    let mut next = move |m: u64| {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (x >> 33) % m
    };
    let mut times = Vec::new();
    let mut points = |next: &mut dyn FnMut(u64) -> u64, lo: i64, span: u64| {
        let mut at = 0i64;
        let mut pts = Vec::new();
        while at < 20_000 {
            let v = if next(23) == 0 { -144.0 } else { lo as f32 + next(span) as f32 * 0.37 };
            pts.push((at, v));
            times.push(at);
            // Mostly a step forward; sometimes a second point at the same time (a group).
            at += if next(9) == 0 { 0 } else { 1 + next(700) as i64 };
        }
        pts
    };
    let (vol, trim, vca_pts) = (points(&mut next, -60, 190), points(&mut next, -12, 60), points(&mut next, -9, 40));
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 24_000, 912);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.vca = Some(vca.0);
    tr.automation.push(lane(AutoParam::Volume, &vol));
    tr.automation.push(lane(trim_param(), &trim));
    let tr = s.track_mut(vca).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(AutoParam::Volume, &vca_pts));
    (s, times)
}

/// The stepping (decision 17) over `0..total` of `s` on a device at `rate` Hz, against the
/// per-sample rule (the `PER_SAMPLE` seam): bit-equal at every anchor (multiples of 64 and the lanes'
/// group times `times`, in any order), within one `f32` step with the same sign everywhere (so
/// exactly `+0.0` wherever the per-sample rule is: the floor), bit-identical at every partition and
/// in the bounce. Returns the samples the stepping produced in the one-sample-block render, and how
/// many differ from the per-sample rule.
fn check_stepping(what: &str, s: &Session, rate: u32, total: usize, mut times: Vec<Samples>) -> (usize, usize) {
    times.sort_unstable();
    times.dedup();
    let run = |on: bool, sizes: &[usize]| {
        crate::fader::PER_SAMPLE.with(|p| p.set(on));
        let out = render_parts_at(s, rate, 4096, &[(0, total)], sizes);
        crate::fader::PER_SAMPLE.with(|p| p.set(false));
        out
    };
    let reference = run(true, &[4096]);
    crate::fader::STEPPED.with(|c| c.set(0));
    let stepped = run(false, &[1]);
    let count = crate::fader::STEPPED.with(std::cell::Cell::get);
    let mut differ = 0usize;
    for (n, (&g, &r)) in stepped[0].iter().zip(&reference[0]).enumerate() {
        if n % 64 == 0 || times.binary_search(&(n as i64)).is_ok() {
            assert_eq!(g.to_bits(), r.to_bits(), "{what}, anchor {n}: the per-sample value itself");
        }
        assert!(g.to_bits().abs_diff(r.to_bits()) <= 1 && g.is_sign_positive() == r.is_sign_positive(), "{what}, sample {n}: {g:e} against {r:e}");
        differ += usize::from(g != r);
    }
    let first = bits(&stepped);
    for sizes in [&[7usize][..], &[64], &[100], &[256], &[1024], &[2048], &[5, 300, 1, 4096, 77, 1024, 2, 640]] {
        assert_eq!(bits(&run(false, sizes)), first, "{what}, partition {sizes:?}");
    }
    let bounce = render_range(s, Range::new(0, total as i64), 1024);
    assert_eq!(bits(&bounce), first, "{what}: the bounce");
    (count, differ)
}

#[test]
fn the_stepping_is_partition_invariant_exact_at_its_anchors_and_within_one_step_of_the_per_sample_rule() {
    for seed in [1u64, 2, 3] {
        let (s, times) = random_scene(seed);
        let (count, differ) = check_stepping(&format!("seed {seed}"), &s, 48_000, 21_000, times);
        assert!(count > 10_000, "seed {seed}: the stepping runs");
        println!("seed {seed}: {differ} of 21000 samples one step from the per-sample rule");
    }
}

/// A track playing 1.0 at `rate` Hz (and monitoring its input, for the stopped renders) with a
/// Volume lane, a trim lane and a VCA, either with a lane or a static level.
fn lanes_scene(rate: u32, vol: &[(Samples, f32)], trim: &[(Samples, f32)], vca: Result<&[(Samples, f32)], f32>) -> Session {
    let mut s = Session { sample_rate: transit_time::SampleRate::new(rate).unwrap(), ..Session::default() };
    let t = stereo_dc_at(&mut s, rate, 1.0, 24_000, 913);
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.input_monitor = true;
    tr.mixer.vca = Some(v.0);
    if !vol.is_empty() {
        tr.automation.push(lane(AutoParam::Volume, vol));
    }
    if !trim.is_empty() {
        tr.automation.push(lane(trim_param(), trim));
    }
    let tr = s.track_mut(v).unwrap();
    match vca {
        Ok(pts) => {
            tr.mixer.automation_mode = AutomationMode::Read;
            tr.automation.push(lane(AutoParam::Volume, pts));
        }
        Err(db) => tr.mixer.volume_db = db,
    }
    s
}

/// Every group time of `lanes`.
fn times_of(lanes: &[&[(Samples, f32)]]) -> Vec<Samples> {
    lanes.iter().flat_map(|l| l.iter().map(|p| p.0)).collect()
}

/// The review's reproduction of a stepped interval past the floor: Volume from -56 dB at 0 to -144 dB
/// at 766 under a static -44 dB VCA. Over the interval [320, 384) the level summed at the interval's
/// line end, -136.76... + slope * 63, is -143.99999999999997, but the lane's own value at 383 is
/// exactly -100, so `D(383)` is exactly -144: the floor, gain `+0.0`.
const FLOOR_VOL: [(Samples, f32); 2] = [(0, -56.0), (766, -144.0)];
/// The mirror at the cap: Volume from -32 dB at 0 to +10 dB at 98 over a trim lane holding +17 dB.
/// Over [0, 64) the line's end is exactly +12, but `D(63)` is 12.000000000000004, above the cap.
const CAP_VOL: [(Samples, f32); 2] = [(0, -32.0), (98, 10.0)];
const CAP_TRIM: [(Samples, f32); 1] = [(0, 17.0)];

/// The level of `s` stopped at `pos` (every sample of the block there), from its monitored input.
fn stopped_level(s: &Session, pos: i64) -> f32 {
    let mut rig = PlanRig::new(64);
    rig.eng.serial = true;
    rig.publish(s);
    rig.eng.monitor_only = true;
    rig.eng.input = vec![vec![1.0f32; 64]; 2];
    let mut out = rig.render(pos);
    for _ in 0..2 {
        out = rig.render(pos);
    }
    assert!(out[0].iter().all(|x| x.to_bits() == out[0][0].to_bits()), "stopped at {pos}: one value");
    out[0][0]
}

#[test]
fn a_stepped_interval_never_crosses_the_floor() {
    let s = lanes_scene(48_000, &FLOOR_VOL, &[], Err(-44.0));
    for b in SIZES {
        let out = render_parts(&s, 2048, &[(0, 1024)], &[b]);
        for c in &out {
            assert_eq!(c[383].to_bits(), 0, "block {b}: D(383) is exactly the floor, so +0.0 (got {:e})", c[383]);
            assert!(c[320..383].iter().all(|&x| x > 0.0), "block {b}: above the floor before it");
            assert!(c[383..].iter().all(|&x| x.to_bits() == 0), "block {b}: at or below the floor from it on");
        }
    }
    assert_eq!(stopped_level(&s, 383).to_bits(), render_parts(&s, 2048, &[(0, 1024)], &[1024])[0][383].to_bits(), "stopped at 383 as played");
    check_stepping("the floor", &s, 48_000, 2048, times_of(&[&FLOOR_VOL[..]]));
}

#[test]
fn a_stepped_interval_never_crosses_the_cap() {
    let s = lanes_scene(48_000, &CAP_VOL, &CAP_TRIM, Err(0.0));
    crate::fader::STEPPED.with(|c| c.set(0));
    let out = render_parts(&s, 64, &[(0, 64)], &[64]);
    assert_eq!(crate::fader::STEPPED.with(std::cell::Cell::get), 0, "D(63) is above the cap: [0, 64) is not stepped");
    let cap = db_to_gain_f64(12.0, FADER_CAP_DB);
    assert_eq!(out[0][63].to_bits(), cap.to_bits(), "at the cap at 63");
    assert_eq!(stopped_level(&s, 63).to_bits(), cap.to_bits(), "stopped at 63 as played");
    check_stepping("the cap", &s, 48_000, 2048, times_of(&[&CAP_VOL[..], &CAP_TRIM[..]]));
}

#[test]
fn the_stepping_follows_the_per_sample_rule_in_explicit_scenes_at_48_and_192_khz() {
    type Pts = &'static [(Samples, f32)];
    let cases: [(&str, Pts, Pts, Pts); 4] = [
        (
            "coincident groups across the three lanes",
            &[(0, -10.0), (1_000, -20.0), (1_000, -3.0), (3_000, -30.0)],
            &[(0, 0.0), (1_000, 2.0), (1_000, -1.0), (2_500, 4.0)],
            &[(0, 0.0), (1_000, -6.0), (1_000, 0.0), (2_800, -9.0)],
        ),
        (
            "adjacent groups across the three lanes",
            &[(0, -10.0), (2_000, -4.0), (2_001, -8.0), (4_000, 0.0)],
            &[(0, 0.0), (2_001, 3.0), (2_002, -3.0), (4_000, 0.0)],
            &[(0, 0.0), (1_999, -2.0), (2_000, -5.0), (4_000, -1.0)],
        ),
        ("points at 64k - 1", &[(0, -30.0), (4_095, -2.0), (8_191, -40.0)], &[(127, 0.0), (127, 5.0), (6_143, -5.0)], &[(63, -3.0), (12_287, 3.0)]),
        ("lanes starting after the first blocks", &[(5_000, -20.0), (7_000, 0.0)], &[(9_000, -3.0), (9_500, 3.0)], &[(6_000, 0.0), (11_000, -12.0)]),
    ];
    for rate in [48_000u32, 192_000] {
        for (what, vol, trim, vca) in cases {
            let s = lanes_scene(rate, vol, trim, Ok(vca));
            let (count, _) = check_stepping(&format!("{what} at {rate} Hz"), &s, rate, 13_000, times_of(&[vol, trim, vca]));
            assert!(count > 1_000, "{what} at {rate} Hz: the stepping runs");
        }
        let floor = lanes_scene(rate, &FLOOR_VOL, &[], Err(-44.0));
        check_stepping(&format!("the floor at {rate} Hz"), &floor, rate, 2048, times_of(&[&FLOOR_VOL[..]]));
        let cap = lanes_scene(rate, &CAP_VOL, &CAP_TRIM, Err(0.0));
        check_stepping(&format!("the cap at {rate} Hz"), &cap, rate, 2048, times_of(&[&CAP_VOL[..], &CAP_TRIM[..]]));
    }
}

#[test]
fn a_constant_block_on_a_group_of_100_000_equal_points_reads_a_bounded_number_of_points() {
    let mut pts = vec![(0, -6.0f32)];
    pts.extend((0..100_000).map(|_| (300, -6.0f32)));
    pts.push((600, -6.0));
    let mut s = Session::default();
    let t = stereo_dc(&mut s, 1.0, 4096, 914);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.mixer.input_monitor = true;
    tr.automation.push(lane(AutoParam::Volume, &pts));
    let want = db_to_gain_f64(-6.0, FADER_CAP_DB);
    // Playing through the group in one 256-sample block, then stopped on it for three blocks.
    crate::fader::CONSTANT_READS.with(|c| c.set(0));
    let out = render_parts(&s, 256, &[(200, 256)], &[256]);
    let played = crate::fader::CONSTANT_READS.with(std::cell::Cell::get);
    assert!(out[0].iter().all(|x| x.to_bits() == want.to_bits()), "a constant -6 dB");
    assert!(played <= 8, "a block over the group reads its first and last points, not all of them: {played}");
    crate::fader::CONSTANT_READS.with(|c| c.set(0));
    assert_eq!(stopped_level(&s, 300).to_bits(), want.to_bits());
    let stopped = crate::fader::CONSTANT_READS.with(std::cell::Cell::get);
    assert!(stopped <= 3 * 8, "three stopped blocks on the group: {stopped}");
}

/// Decision 2's operation order, independently evaluated for a two-point fixture's interior.
fn bound_fixture_db(points: &[(Samples, f32); 2], n: Samples) -> f64 {
    let [(p, u), (q, w)] = *points;
    assert!(p < n && n < q);
    let (u, w) = (f64::from(u), f64::from(w));
    u + (w - u) * ((n - p) as f64 / (q - p) as f64)
}

/// The existing monitored-input rig can render a distant interval without a source that long.
/// Read the strip immediately after its fader, avoiding another stage's rounding.
fn bound_fixture_output(s: &Session, anchor: Samples, per_sample: bool) -> (Vec<u32>, usize) {
    crate::fader::PER_SAMPLE.with(|p| p.set(per_sample));
    crate::fader::STEPPED.with(|c| c.set(0));
    let out = fader_output(s, &[1.0; 64], anchor);
    let count = crate::fader::STEPPED.with(std::cell::Cell::get);
    crate::fader::PER_SAMPLE.with(|p| p.set(false));
    (out, count)
}

fn check_unbounded_fixture(s: &Session, anchor: Samples, db: impl Fn(Samples) -> f64) {
    let (out, count) = bound_fixture_output(s, anchor, false);
    let (reference, _) = bound_fixture_output(s, anchor, true);
    assert_eq!(count, 0, "condition (e): the entire interval is evaluated per sample");
    assert_eq!(out, reference, "every sample is bit-equal to the per-sample seam");
    for (k, &g) in out.iter().enumerate() {
        let n = anchor + k as i64;
        let d = db(n);
        assert!(d > -144.0 && d <= 12.0, "the fixture stays inside the floor and cap at {n}");
        let want = 10f64.powf(d / 20.0) as f32;
        assert_eq!(g, want.to_bits(), "sample {n}: independently computed f64 oracle, rounded once");
    }
}

#[test]
fn a_volume_piece_outside_the_numerical_bound_is_evaluated_per_sample() {
    let vol = [(0, -109_106_274_304.0f32), (692_067_905_911, 105_980_485_632.0f32)];
    let s = lanes_scene(48_000, &vol, &[], Err(0.0));
    check_unbounded_fixture(&s, 351_062_756_224, |n| bound_fixture_db(&vol, n));
}

#[test]
fn opposing_volume_and_trim_pieces_outside_the_numerical_bound_are_evaluated_per_sample() {
    let magnitude = (1u64 << 36) as f32;
    let vol = [(0, -magnitude), (549_755_826_233, magnitude)];
    let trim = [(0, magnitude), (549_755_826_234, -magnitude)];
    let s = lanes_scene(48_000, &vol, &trim, Err(-6.0));
    check_unbounded_fixture(&s, 527_913_745_408, |n| (bound_fixture_db(&vol, n) + bound_fixture_db(&trim, n)) + -6.0);
}

#[test]
fn piece_endpoints_at_the_numerical_bound_still_step_in_both_directions() {
    let magnitude = (1u64 << 20) as f32;
    let anchor = 1i64 << 39;
    for (from, to) in [(-magnitude, magnitude), (magnitude, -magnitude)] {
        let vol = [(0, from), ((1i64 << 40) - 1, to)];
        let s = lanes_scene(48_000, &vol, &[], Err(0.0));
        let (out, count) = bound_fixture_output(&s, anchor, false);
        let (reference, _) = bound_fixture_output(&s, anchor, true);
        assert!(count > 0, "endpoints exactly at the bound remain eligible: {from} to {to}");
        for (k, (&g, &r)) in out.iter().zip(&reference).enumerate() {
            let n = anchor + k as i64;
            let exact = 10f64.powf(bound_fixture_db(&vol, n) / 20.0);
            let rounded = exact as f32;
            assert!(faithful(f32::from_bits(g), exact), "{from} to {to}, sample {n}: brackets the oracle");
            assert!(g.abs_diff(rounded.to_bits()) <= 1, "sample {n}: within one step of the rounded oracle");
            assert!(g.abs_diff(r) <= 1, "sample {n}: within one step of the per-sample seam");
            if k == 0 {
                assert_eq!(g, r, "the anchor is exact");
            }
        }
    }
}

#[test]
fn a_group_with_equal_ends_and_different_inner_values_keeps_the_block_constant() {
    let vol = [(0, -6.0), (300, -6.0), (300, 9.0), (300, -144.0), (300, -6.0), (600, -6.0)];
    let s = lanes_scene(48_000, &vol, &[], Err(0.0));
    crate::fader::STEPPED.with(|c| c.set(0));
    crate::fader::CONSTANT_READS.with(|c| c.set(0));
    let out = render_parts(&s, 256, &[(200, 256)], &[256]);
    let count = crate::fader::STEPPED.with(std::cell::Cell::get);
    let reads = crate::fader::CONSTANT_READS.with(std::cell::Cell::get);
    assert_eq!(count, 0, "the constant block bypasses stepping, including across the group");
    assert_eq!(reads, 4, "only the preceding, following, first and last values are read");
    let want = 10f64.powf(-6.0 / 20.0) as f32;
    for c in &out {
        assert!(c.iter().all(|x| x.to_bits() == want.to_bits()), "inner group values never affect the output");
    }
}
