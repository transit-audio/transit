//! The parameter set, the used crossovers and the spacing check (decisions 2.4, 5 and 9), and the
//! processor's state from its parameters: exact values (plain comparisons and min/max, no
//! transcendental function).

use super::{fingerprint, noise, prepared, run};
use crate::{BAND_DEFAULTS, BANDS, BandControl, Control, F2_MAX_HZ, SpacingError, check_spacing, used_crossovers};
use alloc::vec::Vec;

#[test]
fn thirty_five_parameters_in_table_order_with_defaults_in_range() {
    assert_eq!(Control::COUNT, 35);
    assert_eq!(
        &Control::ALL[..8],
        &[Control::Depth, Control::Time, Control::Downward, Control::Upward, Control::Input, Control::Output, Control::XoverLow, Control::XoverHigh]
    );
    for b in 0..BANDS {
        for (i, c) in BandControl::ALL.iter().enumerate() {
            assert_eq!(Control::ALL[8 + 9 * b + i], Control::Band(b, *c));
        }
    }
    for c in Control::ALL {
        let r = c.range();
        let d = c.default_value();
        assert!(r.min < r.max && (r.min..=r.max).contains(&d), "{c:?}: {d} in {r:?}");
        assert_eq!(r.clamp(f32::NAN, d), d);
        assert_eq!(r.clamp(f32::INFINITY, d), r.max);
        assert_eq!(r.clamp(f32::NEG_INFINITY, d), r.min);
    }
}

/// A new instance is neutral, not the factory preset (#816; the maintainer, 2026-12-13: "Approve
/// neutral defaults for Multiband Dynamics. A freshly inserted instance should produce no audible
/// change until the musician adjusts a control or deliberately selects a preset. Keep Over the top as
/// a named preset, but tune and qualify it before release."). The values are the neutral state of the
/// #816 engineering recommendation (section 1.2): Depth 0 %, Downward and Upward 100 %, Time x1.00,
/// every gain 0 dB, the crossovers 90 Hz and 2.5 kHz, the thresholds and times of decision 9, gentle
/// ratios (2:1 down, 1:1 up) so the first move of Depth is a useful one, every band on, none soloed.
/// This replaces the earlier pin of decision 9's 8:1 and 3:1 ratios and Depth 100 % as the defaults.
#[test]
fn a_new_instance_is_at_the_neutral_settings() {
    let global =
        [Control::Depth, Control::Time, Control::Downward, Control::Upward, Control::Input, Control::Output, Control::XoverLow, Control::XoverHigh];
    assert_eq!(global.map(Control::default_value), [0.0, 1.0, 100.0, 100.0, 0.0, 0.0, 90.0, 2_500.0]);
    assert_eq!(BAND_DEFAULTS.map(|b| (b.down_threshold_db, b.up_threshold_db)), [(-20.0, -40.0), (-16.0, -34.0), (-24.0, -46.0)]);
    assert_eq!(BAND_DEFAULTS.map(|b| (b.attack_ms, b.release_ms)), [(35.0, 120.0), (15.0, 80.0), (5.0, 40.0)]);
    assert_eq!(BAND_DEFAULTS.map(|b| (b.down_ratio, b.up_ratio)), [(2.0, 1.0); BANDS]);
    for b in 0..BANDS {
        let v = |c| Control::Band(b, c).default_value();
        assert_eq!((v(BandControl::Gain), v(BandControl::Solo), v(BandControl::On)), (0.0, 0.0, 1.0), "band {b}");
    }
    // Every default reaches the processor: a new one holds the same state as one set to them.
    let mut set = crate::MultibandDynamics::new();
    for c in Control::ALL {
        set.set(c, c.default_value());
    }
    set.reset();
    assert_eq!(fingerprint(&crate::MultibandDynamics::new()), fingerprint(&set));
    // "Over the top" is apart from the defaults: it differs in Depth and in every band's ratios.
    let differs: Vec<Control> = Control::ALL.iter().zip(super::OVER_THE_TOP).filter(|(c, v)| c.default_value() != *v).map(|(c, _)| *c).collect();
    let mut want = alloc::vec![Control::Depth];
    for b in 0..BANDS {
        want.extend([Control::Band(b, BandControl::DownRatio), Control::Band(b, BandControl::UpRatio)]);
    }
    assert_eq!(differs, want);
}

#[test]
fn the_used_pair_keeps_an_octave_and_stays_below_the_rate_limit() {
    // In range and spaced: unchanged.
    assert_eq!(used_crossovers(90.0, 2_500.0, 48_000.0), (90.0, 2_500.0));
    // Mid · High below the octave rises to it.
    assert_eq!(used_crossovers(1_500.0, 2_000.0, 48_000.0), (1_500.0, 3_000.0));
    assert_eq!(used_crossovers(2_000.0, 200.0, 48_000.0), (2_000.0, 4_000.0));
    // The 16 kHz cap, and 0.49 of the rate below 32,653 Hz.
    assert_eq!(used_crossovers(30.0, 16_000.0, 44_100.0), (30.0, 16_000.0));
    assert_eq!(used_crossovers(30.0, 16_000.0, 32_000.0), (30.0, 0.49 * 32_000.0));
    // At 8 kHz F2_MAX is 3,920 Hz: Low · Mid at most 1,960 Hz.
    assert_eq!(used_crossovers(2_000.0, 16_000.0, 8_000.0), (1_960.0, 3_920.0));
    // Out-of-range and NaN stored values are clamped first (NaN reads as the default).
    assert_eq!(used_crossovers(1.0, 99_000.0, 96_000.0), (30.0, F2_MAX_HZ));
    assert_eq!(used_crossovers(f32::NAN, f32::NAN, 48_000.0), (90.0, 2_500.0));
    // Every pair over a grid keeps the spacing and the cap.
    for sr in [1_000.0f32, 8_000.0, 22_050.0, 44_100.0, 48_000.0, 192_000.0] {
        for low in [30.0f32, 61.0, 250.0, 999.0, 2_000.0] {
            for high in [200.0f32, 333.0, 4_100.0, 16_000.0] {
                let (f1, f2) = used_crossovers(low, high, sr);
                assert!(f2 >= 2.0 * f1 && f2 <= F2_MAX_HZ.min(0.49 * sr), "{sr} {low} {high}: {f1} {f2}");
            }
        }
    }
}

#[test]
fn a_crossover_that_breaks_the_spacing_is_refused_naming_its_limit() {
    assert_eq!(check_spacing(Control::XoverHigh, 1_000.0, 2_000.0), Ok(()));
    assert_eq!(check_spacing(Control::XoverHigh, 1_000.0, 1_999.0), Err(SpacingError::HighBelow(2_000.0)));
    assert_eq!(check_spacing(Control::XoverLow, 1_500.0, 2_000.0), Err(SpacingError::LowAbove(1_000.0)));
    assert_eq!(check_spacing(Control::Depth, 1_500.0, 2_000.0), Ok(()));
}

#[test]
fn the_same_parameter_values_give_the_same_state_and_render() {
    // A host restoring a saved device sets the stored values on a fresh processor (at the 48 kHz it is
    // made at) and then prepares it at the session's rate: the same state and output as a processor
    // prepared first and set after. Mid · High at 16 kHz is above 0.49·fs at 22.05 kHz, so `prepare`
    // must re-derive the used crossovers for its rate.
    let mut values: Vec<(Control, f32)> = Control::ALL
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let r = c.range();
            (*c, r.min + (r.max - r.min) * ((i * 7 % 11) as f32 / 10.0))
        })
        .collect();
    values.push((Control::XoverHigh, 16_000.0));
    for sr in [22_050.0f32, 44_100.0, 96_000.0] {
        let mut a = prepared(sr, 2);
        for &(c, v) in &values {
            a.set(c, v);
        }
        a.reset();
        let mut b = crate::MultibandDynamics::new();
        for &(c, v) in &values {
            b.set(c, v);
        }
        b.prepare(sr, 2);
        assert_eq!(fingerprint(&a), fingerprint(&b), "{sr} Hz");
        let mut io_a = alloc::vec![noise(1, 5_000, 0.5), noise(2, 5_000, 0.5)];
        let mut io_b = io_a.clone();
        run(&mut a, &mut io_a, 100);
        run(&mut b, &mut io_b, 100);
        assert_eq!(io_a, io_b, "{sr} Hz");
        assert_eq!(a.latency(), 0);
    }
}
