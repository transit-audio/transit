//! Meter values (decisions 6.1, 6.3 and 14): a tone in one band shows in that band's input peak and far
//! less in the others; a level above the upper threshold reports the computed reduction and no boost,
//! one below the lower threshold the boost and no reduction; Depth 0 reports neither; a band switched
//! off reports no gain change and a running output peak; the device's In and Out peaks per channel,
//! mono in both wells and more channels folded even/odd.

use super::{over_the_top_bands, prepared, run, sine};
use crate::curves::{boost_target_db, downward_db};
use crate::{BandControl, Control, Meters, MultibandDynamics};

const SR: f32 = 48_000.0;

/// Half a second of a 1 kHz tone (the mid band) at amplitude `amp`; the meters of the last 1024-frame
/// block.
fn tone_meters(p: &mut MultibandDynamics, amp: f32) -> Meters {
    let n = 24_576;
    let mut io = alloc::vec![sine(1_000.0, amp, f64::from(SR), n)];
    run(p, &mut io, 1_024);
    *p.meters()
}

fn db(x: f32) -> f32 {
    20.0 * x.log10()
}

#[test]
fn a_tone_in_one_band_shows_there_with_its_reduction_or_its_boost() {
    let mid = over_the_top_bands()[1];
    // Loud: -6 dBFS, 10 dB over the mid band's upper threshold.
    let mut p = prepared(SR, 1);
    let m = tone_meters(&mut p, 0.5);
    let band_in = m.bands[1][Meters::BAND_IN];
    // The mid band's own Linkwitz-Riley response at 1 kHz: HP4(90 Hz)·LP4(2.5 kHz), each the
    // Butterworth magnitude squared (-0.22 dB from the low pass).
    let (r1, r2) = ((1_000.0f32 / 90.0).powi(4), (1_000.0f32 / 2_500.0).powi(4));
    let expected = 0.5 * r1 / (1.0 + r1) / (1.0 + r2);
    assert!((db(band_in) - db(expected)).abs() < 0.05, "mid band input peak {band_in}, expected {expected}");
    assert!(db(m.bands[0][Meters::BAND_IN]) < db(band_in) - 30.0, "low band input {}", m.bands[0][Meters::BAND_IN]);
    assert!(db(m.bands[2][Meters::BAND_IN]) < db(band_in) - 20.0, "high band input {}", m.bands[2][Meters::BAND_IN]);
    let want = downward_db(db(band_in), mid.down_threshold_db, mid.down_ratio);
    let got = m.bands[1][Meters::REDUCTION];
    assert!((got - want).abs() < 0.3, "reduction {got} dB, computed {want} dB");
    // The start-up boost (the envelope starts at the floor) has released to nothing.
    assert!(m.bands[1][Meters::BOOST] < 1e-6, "boost {}", m.bands[1][Meters::BOOST]);
    assert_eq!(m.max_reduction_db(), m.bands.iter().map(|b| b[Meters::REDUCTION]).fold(0.0, f32::max));
    // The band output peak is the input peak times the band's gain.
    let out = m.bands[1][Meters::BAND_OUT];
    assert!(out < band_in && db(out) > db(band_in) - got - 0.5, "band output {out}");
    // Quiet: -60 dBFS, 26 dB under the mid band's lower threshold.
    let mut p = prepared(SR, 1);
    let m = tone_meters(&mut p, 0.001);
    let band_in = m.bands[1][Meters::BAND_IN];
    let want = boost_target_db(db(band_in), mid.up_threshold_db, mid.up_ratio);
    let got = m.bands[1][Meters::BOOST];
    assert!((got - want).abs() < 1.5, "boost {got} dB, computed {want} dB");
    assert_eq!(m.bands[1][Meters::REDUCTION], 0.0);
}

#[test]
fn depth_zero_reports_no_gain_change_and_a_band_off_none_with_its_level_running() {
    // The processed path held: Depth 0 alone selects the dry path (#816), where the readings are 0 by
    // construction; this keeps the processed branch's own zero readings at Depth 0 under test.
    let mut p = prepared(SR, 1);
    p.set(Control::Depth, 0.0);
    p.hold_split(true);
    p.reset();
    let m = tone_meters(&mut p, 0.5);
    assert!(m.bands.iter().all(|b| b[Meters::BOOST] == 0.0 && b[Meters::REDUCTION] == 0.0), "{m:?}");
    let mut p = prepared(SR, 1);
    p.set(Control::Band(1, BandControl::On), 0.0);
    p.reset();
    let m = tone_meters(&mut p, 0.5);
    assert_eq!(m.bands[1][Meters::BOOST], 0.0);
    assert_eq!(m.bands[1][Meters::REDUCTION], 0.0);
    assert_eq!(m.bands[1][Meters::BAND_OUT], m.bands[1][Meters::BAND_IN]);
    assert!(m.bands[1][Meters::BAND_OUT] > 0.4);
}

#[test]
fn in_and_out_peaks_per_channel_with_mono_in_both_wells_and_more_channels_folded() {
    // Stereo: channel 0 at 0.5, channel 1 at 0.25; Input -6 dB does not change the In reading.
    let mut p = prepared(SR, 2);
    p.set(Control::Input, -6.0);
    p.set(Control::Depth, 0.0);
    p.reset();
    let mut io = alloc::vec![sine(1_000.0, 0.5, 48_000.0, 4_800), sine(1_000.0, 0.25, 48_000.0, 4_800)];
    run(&mut p, &mut io, 4_800);
    let m = *p.meters();
    assert!((m.io[0][0] - 0.5).abs() < 1e-3 && (m.io[0][1] - 0.25).abs() < 1e-3, "{:?}", m.io);
    assert_eq!(m.io[1][0], io[0].iter().fold(0.0f32, |a, x| a.max(x.abs())));
    assert_eq!(m.io[1][1], io[1].iter().fold(0.0f32, |a, x| a.max(x.abs())));
    // Mono: the one channel in both wells.
    let mut p = prepared(SR, 1);
    let mut io = alloc::vec![sine(1_000.0, 0.5, 48_000.0, 4_800)];
    run(&mut p, &mut io, 4_800);
    let m = *p.meters();
    assert_eq!(m.io[0][0], m.io[0][1]);
    assert_eq!(m.io[1][0], m.io[1][1]);
    // Four channels: even ones on the left, odd ones on the right.
    let mut p = prepared(SR, 4);
    let amps = [0.1f32, 0.2, 0.7, 0.05];
    let mut io: alloc::vec::Vec<_> = amps.iter().map(|&a| alloc::vec![a; 64]).collect();
    run(&mut p, &mut io, 64);
    let m = *p.meters();
    assert_eq!(m.io[0], [0.7, 0.2]);
    // Every value finite and non-negative.
    assert!(m.bands.iter().flatten().chain(m.io.iter().flatten()).all(|x| x.is_finite() && *x >= 0.0));
}
