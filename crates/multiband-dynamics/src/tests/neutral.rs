//! Neutral insertion (#816; ADR 0053 amendment 2026-12-13, M1): a new instance passes every finite
//! sample bit for bit with zero latency, at every rate and block size, while the split, detectors and
//! meters keep running; which settings keep the dry path and which need the split; the dry path's
//! numerical containment; a return with residual gain states; a reset mid-transition. In-process
//! negative controls: the former default ("Over the top") and the active unity split (magnitude-flat
//! only) are not null.

use super::{fresh, kick, noise, over_the_top, run, sine};
use crate::{BANDS, BandControl, Control, Meters, MultibandDynamics, selects_dry_path};
use alloc::vec;
use alloc::vec::Vec;

const RATES: [f32; 3] = [44_100.0, 48_000.0, 96_000.0];
const BLOCKS: [usize; 5] = [1, 32, 128, 512, 1024];
/// An irregular sequence of block sizes, repeated.
const IRREGULAR: [usize; 10] = [1, 7, 300, 64, 1024, 3, 513, 128, 2, 999];

/// The four signals at `sr`, `n` frames, as a stereo pair each (the right channel a different
/// signal, so the linked detector sees two).
fn signals(sr: f32, n: usize) -> Vec<(&'static str, Vec<Vec<f32>>)> {
    let srd = f64::from(sr);
    let mut k = vec![0.0f32; n / 4];
    k.extend(kick(sr, -6.0, 0.5));
    k.resize(n, 0.0);
    vec![
        ("silence", vec![vec![0.0; n], vec![-0.0; n]]),
        ("sine", vec![sine(1_000.0, 0.5, srd, n), sine(90.0, 0.25, srd, n)]),
        ("noise", vec![noise(3, n, 0.9), noise(4, n, 0.001)]),
        ("kick", vec![k.clone(), k.iter().map(|v| -v).collect()]),
    ]
}

/// Processes `io` in blocks taken in turn from `sizes` (cycled), checking after each block that the
/// device reports no latency and, when `neutral`, no applied boost or reduction and equal In and Out
/// peaks.
fn run_sizes(p: &mut MultibandDynamics, io: &mut [Vec<f32>], sizes: &[usize], neutral: bool) {
    let frames = io[0].len();
    let (mut at, mut i) = (0, 0);
    while at < frames {
        let n = sizes[i % sizes.len()].min(frames - at);
        i += 1;
        let mut views: Vec<&mut [f32]> = io.iter_mut().map(|c| &mut c[at..at + n]).collect();
        p.process(&mut views, n);
        assert_eq!(p.latency(), 0);
        if neutral {
            let m = p.meters();
            for b in &m.bands {
                assert_eq!((b[Meters::BOOST].to_bits(), b[Meters::REDUCTION].to_bits()), (0, 0), "no gain change read");
            }
            assert_eq!(m.io[0], m.io[1], "In and Out read the same");
        }
        at += n;
    }
}

fn bits(x: &[Vec<f32>]) -> Vec<Vec<u32>> {
    x.iter().map(|c| c.iter().map(|v| v.to_bits()).collect()).collect()
}

#[test]
fn a_new_instance_passes_every_sample_bit_for_bit_at_every_rate_and_block_size() {
    for sr in RATES {
        let n = (sr * 0.25) as usize;
        for (name, input) in signals(sr, n) {
            let mut sizes: Vec<Vec<usize>> = BLOCKS.iter().map(|&b| vec![b]).collect();
            sizes.push(IRREGULAR.to_vec());
            for s in sizes {
                let mut p = fresh(sr, 2);
                let mut io = input.clone();
                run_sizes(&mut p, &mut io, &s, true);
                assert!(bits(&io) == bits(&input), "{sr} Hz {name} blocks {s:?}: the output is not the input");
                assert_eq!(p.processed_weight(), 0.0);
            }
        }
    }
}

#[test]
fn the_band_meters_keep_running_while_neutral() {
    let mut p = fresh(48_000.0, 1);
    let mut io = vec![sine(1_000.0, 0.5, 48_000.0, 24_576)];
    run(&mut p, &mut io, 1_024);
    let m = *p.meters();
    assert!(m.bands[1][Meters::BAND_IN] > 0.4, "the mid band's level runs: {:?}", m.bands[1]);
    assert!(m.io[0][0] > 0.49 && m.io[0] == m.io[1]);
}

#[test]
fn negative_controls_the_former_default_and_the_unity_split_are_not_null() {
    let sr = 48_000.0;
    let n = 12_000;
    for (name, input) in signals(sr, n).into_iter().skip(1) {
        // The former default: "Over the top" as a new instance was.
        let mut p = fresh(sr, 2);
        over_the_top(&mut p);
        let mut io = input.clone();
        run(&mut p, &mut io, 128);
        assert!(bits(&io) != bits(&input), "{name}: Over the top passed the input unchanged");
        // The active unity split at Depth 0: magnitude-flat, not the waveform.
        let mut p = fresh(sr, 2);
        p.hold_split(true);
        p.reset();
        let mut io = input.clone();
        run(&mut p, &mut io, 128);
        let diff = io[0].iter().zip(&input[0]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        let peak = input[0].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(diff > 0.05 * peak, "{name}: the unity split differs from the input by only {diff} (peak {peak})");
    }
}

#[test]
fn the_dry_path_keeps_signed_zeros_and_subnormals_and_contains_hostile_input() {
    let x = [0.0f32, -0.0, f32::MIN_POSITIVE / 8.0, -f32::MIN_POSITIVE / 8.0, 1.0e30, -1.0e30, 0.25, -0.25];
    let mut p = fresh(48_000.0, 1);
    let mut io = vec![x.to_vec()];
    run(&mut p, &mut io, 3);
    assert_eq!(io[0].iter().map(|v| v.to_bits()).collect::<Vec<_>>(), x.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    // Decision 10's containment applies first: non-finite reads as +0.0, beyond ±1e30 clamps.
    let hostile = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -f32::MAX];
    let mut io = vec![hostile.to_vec()];
    run(&mut p, &mut io, 5);
    assert_eq!(io[0].iter().map(|v| v.to_bits()).collect::<Vec<_>>(), [0.0f32, 0.0, 0.0, 1.0e30, -1.0e30].map(f32::to_bits).to_vec());
}

/// The settings `edit` applies to a new instance, settled by `reset`: whether the processor holds
/// the dry path, checked against [`selects_dry_path`] on the same values.
fn dry_after(edit: &[(Control, f32)]) -> bool {
    let mut p = fresh(48_000.0, 2);
    for &(c, v) in edit {
        p.set(c, v);
    }
    p.reset();
    let dry = !p.wants_split();
    let value = |c: Control| edit.iter().rev().find(|(e, _)| *e == c).map_or(c.default_value(), |(_, v)| *v);
    assert_eq!(dry, selects_dry_path(value), "{edit:?}: the processor and the control-side test disagree");
    assert_eq!(p.processed_weight(), if dry { 0.0 } else { 1.0 }, "{edit:?}: reset selects the endpoint at once");
    dry
}

#[test]
fn which_settings_keep_the_dry_path() {
    let band = |b: usize, c: BandControl| Control::Band(b, c);
    let all_off: Vec<(Control, f32)> = (0..BANDS).map(|b| (band(b, BandControl::On), 0.0)).collect();
    let all_solo: Vec<(Control, f32)> = (0..BANDS).map(|b| (band(b, BandControl::Solo), 1.0)).collect();
    let ratios_one: Vec<(Control, f32)> = (0..BANDS)
        .flat_map(|b| [(band(b, BandControl::DownRatio), 1.0), (band(b, BandControl::UpRatio), 1.0)])
        .chain([(Control::Depth, 100.0)])
        .collect();
    let mut off_gain = all_off.clone();
    off_gain.extend([(Control::Depth, 100.0), (band(0, BandControl::Gain), 6.0)]);
    let dry: [(&str, Vec<(Control, f32)>); 10] = [
        ("defaults", vec![]),
        ("Input and Output trims", vec![(Control::Input, 6.0), (Control::Output, -3.0)]),
        ("thresholds, times and crossovers", vec![(band(1, BandControl::DownThreshold), -50.0), (Control::Time, 4.0), (Control::XoverLow, 300.0)]),
        ("every band soloed", all_solo.clone()),
        ("every band off at Depth 100 %, an off band's Gain", off_gain),
        ("both amounts 0 % at Depth 100 %", vec![(Control::Depth, 100.0), (Control::Downward, 0.0), (Control::Upward, 0.0)]),
        ("every ratio 1:1 at Depth 100 %", ratios_one),
        (
            "Upward 0 % with up ratios 3:1 but down 1:1",
            (0..BANDS)
                .flat_map(|b| [(band(b, BandControl::DownRatio), 1.0), (band(b, BandControl::UpRatio), 3.0)])
                .chain([(Control::Depth, 50.0), (Control::Upward, 0.0)])
                .collect(),
        ),
        ("the default ratios with Depth back at 0 %", vec![(Control::Depth, 30.0), (Control::Depth, 0.0)]),
        // A Gain this small is exactly 1 as a linear factor: the processor's test and the control-side
        // test compare the same quantity (#816 review).
        ("a band Gain of 1e-7 dB", vec![(band(1, BandControl::Gain), 1.0e-7)]),
    ];
    for (name, edit) in dry {
        assert!(dry_after(&edit), "{name}: the dry path should hold");
    }
    let split: [(&str, Vec<(Control, f32)>); 5] = [
        ("Depth 1 %", vec![(Control::Depth, 1.0)]),
        ("a band Gain of 0.1 dB", vec![(band(2, BandControl::Gain), 0.1)]),
        ("one band soloed", vec![(band(0, BandControl::Solo), 1.0)]),
        ("two bands soloed", vec![(band(0, BandControl::Solo), 1.0), (band(2, BandControl::Solo), 1.0)]),
        ("Upward 0 % but the down ratios 2:1 at Depth 100 %", vec![(Control::Depth, 100.0), (Control::Upward, 0.0)]),
    ];
    for (name, edit) in split {
        assert!(!dry_after(&edit), "{name}: the split should be selected");
    }
}

#[test]
fn global_trims_alone_stay_on_the_dry_path_as_a_plain_gain() {
    let (sr, n) = (48_000.0f32, 9_600);
    let input = vec![noise(9, n, 0.5), noise(10, n, 0.5)];
    let mut p = fresh(sr, 2);
    p.set(Control::Input, 6.0);
    p.set(Control::Output, -6.0);
    p.reset();
    let mut io = input.clone();
    run(&mut p, &mut io, 64);
    let (gin, gout) = (crate::math::db_to_gain(6.0), crate::math::db_to_gain(-6.0));
    for (x, y) in input.iter().flatten().zip(io.iter().flatten()) {
        assert_eq!(((x * gin) * gout).to_bits(), y.to_bits());
    }
    assert_eq!(p.processed_weight(), 0.0);
}

/// A return to neutral while the gain states still hold a value (the ratios set to 1:1 after
/// processing a quiet tone at the former default): the dry path is selected, the output is the input
/// bit for bit once the transition is over, and the applied boost and reduction read exactly 0 even
/// though the boost state has not decayed.
#[test]
fn a_return_with_residual_gain_states_is_exactly_dry_and_reads_no_gain_change() {
    let sr = 48_000.0f32;
    let mut p = fresh(sr, 1);
    over_the_top(&mut p);
    let mut quiet = vec![sine(1_000.0, 0.001, f64::from(sr), 24_000)];
    run(&mut p, &mut quiet, 256);
    assert!(p.bands[1].b > 10.0, "the boost state is charged: {}", p.bands[1].b);
    for b in 0..BANDS {
        p.set(Control::Band(b, BandControl::DownRatio), 1.0);
        p.set(Control::Band(b, BandControl::UpRatio), 1.0);
    }
    // Time x10 slows the release, so the boost state is still well above zero when the dry path is
    // selected (Time never enters the path's test).
    p.set(Control::Time, 10.0);
    // The ratios glide (20 ms smoothing) to exactly 1:1, then the 3 ms transition runs.
    let input = sine(1_000.0, 0.001, f64::from(sr), 48_000);
    let mut io = [input.clone()];
    let mut at = 0;
    while p.processed_weight() != 0.0 {
        let mut views = [&mut io[0][at..at + 32]];
        p.process(&mut views, 32);
        at += 32;
    }
    std::eprintln!("dry path selected {:.1} ms after the ratios were set, the mid boost state at {:.3} dB", at as f32 / sr * 1000.0, p.bands[1].b);
    // One more block wholly on the dry path: the boost state is still above zero, the readings are 0.
    let from = at;
    for _ in 0..2 {
        let mut views = [&mut io[0][at..at + 32]];
        p.process(&mut views, 32);
        at += 32;
    }
    assert!(p.bands[1].b > 1.0, "the boost state still holds {} dB", p.bands[1].b);
    let m = p.meters();
    assert!(m.bands.iter().all(|b| b[Meters::BOOST] == 0.0 && b[Meters::REDUCTION] == 0.0), "{:?}", m.bands);
    assert!(m.bands[1][Meters::BAND_IN] > 0.0, "the band level keeps running");
    assert!(io[0][from..at].iter().zip(&input[from..at]).all(|(a, b)| a.to_bits() == b.to_bits()), "the dry blocks are the input");
}

#[test]
fn a_reset_in_the_middle_of_a_transition_selects_the_endpoint_at_once() {
    for (hold, want) in [(true, 1.0f32), (false, 0.0)] {
        let mut p = fresh(48_000.0, 1);
        p.hold_split(!hold);
        p.reset();
        p.hold_split(hold);
        let mut io = vec![noise(1, 40, 0.5)];
        run(&mut p, &mut io, 40);
        let w = p.processed_weight();
        assert!(w > 0.0 && w < 1.0, "in the middle of the transition: {w}");
        p.reset();
        assert_eq!(p.processed_weight(), want);
        assert_eq!(p.path.len, 0, "nothing in flight");
        assert_eq!(p.path.hold_until, 0, "no hold");
    }
}
