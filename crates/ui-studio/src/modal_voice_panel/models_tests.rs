//! The Modal Voice's per-model text and region sub-labels (#778) against an independent table: each
//! entry written by hand from the voice's code (the claim and its place are in the comments), with a
//! wrong-name negative control for each table.

use super::models::*;
use transit_dsp::plugins::modal_voice::MODELS;

#[test]
fn the_model_table_is_the_hand_written_one() {
    // (name, short, description, labels, sub-labels), from the code:
    // - Modal: `ModalResonator` with `set_resolution(52)` (`Voice::reset_resonator`); Geometry the
    //   stiffness (`compute_filters`: `LUT_STIFFNESS`), Brightness the high modes' Q loss, Damping
    //   the Q (ring time), Position the amplitudes' cosine comb (`process`).
    // - String: `KarplusString` with dispersion (`set_dispersion`: a curved bridge below 0.24,
    //   stiffness above 0.26), Brightness its damping filter's brightness and cutoff, Damping its
    //   rt60, Position its pickup tap (the center is out minus aux).
    // - Chord Strings: five strings (`NUM_STRINGS`) from `CHORDS`, picked by Geometry.
    // - FM Pair (`fm_pair.rs`): two oscillators through a filter swept by the envelope; Geometry
    //   `process_multimode`'s mode (low-pass at 0, high-pass at 0.5, band-pass at 1) and the Q bump,
    //   Brightness the cutoff, Damping `filter_env_amount`, Position the spatializer's rotation and
    //   distance.
    let want: [(&str, &str, &str, [&str; 4], [&str; 4]); 4] = [
        (
            "Modal",
            "Modal",
            "A bank of 52 tuned modes, like a bar, a plate or a bell",
            ["Geometry", "Brightness", "Damping", "Position"],
            ["Stiffness", "High modes", "Ring time", "Pickup comb"],
        ),
        (
            "String",
            "String",
            "One string with stiffness or a buzzing bridge",
            ["Geometry", "Brightness", "Damping", "Position"],
            ["Dispersion", "High partials", "Ring time", "Pickup comb"],
        ),
        (
            "Chord Strings",
            "Chords",
            "Five strings tuned to a chord",
            ["Geometry", "Brightness", "Damping", "Position"],
            ["Chord", "High partials", "Ring time", "Pickup comb"],
        ),
        (
            "FM Pair",
            "FM Pair",
            "Two FM oscillators through a swept filter",
            ["Shape · Res", "Cutoff", "Env depth", "Rotation"],
            ["LP → HP → BP", "Filter", "Filter env", "Stereo motion"],
        ),
    ];
    assert_eq!(MODEL_TEXT.len(), MODELS.len());
    for (m, (name, short, description, labels, subs)) in want.iter().enumerate() {
        let t = model_text(m);
        assert_eq!((t.name, t.short, t.description, t.labels, t.subs), (*name, *short, *description, *labels, *subs), "model {m}");
        assert_eq!(t.name, MODELS[m], "the parameter's choice");
        assert!(t.short.chars().count() <= 12);
        assert_eq!(MODEL_TEXT.iter().filter(|o| o.short == t.short).count(), 1, "{}: unique", t.short);
        assert_eq!(picker_name(m), (*short, *name));
    }
    // Negative control: the mockup's order of the FM Pair's shapes is not the code's.
    assert_ne!(model_text(FM_PAIR).subs[0], "LP → BP → HP");
}

#[test]
fn the_fm_pairs_filter_runs_low_high_then_band_as_its_sub_label_says() {
    // `ProcessMultimode`'s gains at Geometry 0, 50% and 100%: low-pass alone, (inverted) high-pass
    // alone, band-pass alone.
    use transit_dsp::plugins::modal_voice::display::fm_filter;
    for (geometry, want) in [(0.0, [1.0, 0.0, 0.0]), (0.5, [0.0, 0.0, -1.0]), (0.9995, [0.0, 0.999, -0.001])] {
        let g = fm_filter(60.0, geometry, 0.4, 0.0, 0.0).gains;
        for (a, b) in g.iter().zip(want) {
            assert!((a - b).abs() < 2e-3, "geometry {geometry}: {g:?}");
        }
    }
}

#[test]
fn the_section_titles_and_exciter_labels_follow_the_model() {
    assert_eq!(section_titles(0), [("Resonator", ""), ("Bow", ""), ("Blow", ""), ("Strike", "")]);
    assert_eq!(
        section_titles(FM_PAIR),
        [("Filter · Motion", ""), ("Pair", "bow controls"), ("Osc 1", "blow controls"), ("Osc 2", "strike controls")]
    );
    assert_eq!(exciter_labels(1), ["Level", "Timbre", "Level", "Flow", "Timbre", "Level", "Mallet", "Timbre"]);
    // The FM pair: Bow Level detunes the second oscillator, Bow Timbre the feedback; Blow is the
    // first oscillator (level, ratio from Flow, FM amount from Timbre), Strike the second.
    assert_eq!(exciter_labels(FM_PAIR), ["Detune", "Feedback", "Level", "Ratio", "FM amount", "Level", "Ratio", "FM amount"]);
}

#[test]
fn the_region_sub_labels_change_where_the_code_does() {
    // (knob percent, region), on both sides of each boundary.
    // Contour: `contour_adsr` (both voices): < 0.4 percussive, < 0.6 the sustain rises, else held.
    for (pct, want) in
        [(0.0, "Percussive"), (39.9, "Percussive"), (40.0, "Partial sustain"), (59.9, "Partial sustain"), (60.0, "Sustained"), (100.0, "Sustained")]
    {
        assert_eq!(contour_region(pct), want, "contour {pct}");
    }
    // Blow: `blow_level * 1.5 > 1` brings the tube in (2/3 of the travel).
    for (pct, want) in [(0.0, "Breath"), (66.6, "Breath"), (66.7, "Breath + reed"), (100.0, "Breath + reed")] {
        assert_eq!(blow_region(pct), want, "blow {pct}");
    }
    // Strike: `strike_level * 1.25 > 1` bleeds the raw strike (past 80%).
    for (pct, want) in [(0.0, "Hit"), (80.0, "Hit"), (80.1, "Hit + bleed"), (100.0, "Hit + bleed")] {
        assert_eq!(strike_region(pct), want, "strike {pct}");
    }
    // Mallet: `set_meta` over the sample player, mallet, plectrum and particles of the remapped
    // control (`0.625 m` to 40%, then `1.25 m - 0.25`): 40, 60, 80.
    for (pct, want) in [
        (0.0, "Samples"),
        (39.9, "Samples"),
        (40.0, "Mallet"),
        (59.9, "Mallet"),
        (60.0, "Plectrum"),
        (79.9, "Plectrum"),
        (80.0, "Particles"),
        (100.0, "Particles"),
    ] {
        assert_eq!(mallet_region(pct), want, "mallet {pct}");
    }
    // The range map's shares are the same ranges.
    assert_eq!(MALLET_ZONES.map(|z| z.1), [40.0, 20.0, 20.0, 20.0]);
    // Space (`ModalVoice::process`): the dry exciter on the left below 10%, the spread, a reverb from
    // past 60%, frozen from 175%.
    for (pct, want) in
        [(0.0, "Dry"), (9.9, "Dry"), (10.0, "Spread"), (60.0, "Spread"), (60.1, "Reverb"), (174.9, "Reverb"), (175.0, "Freeze"), (200.0, "Freeze")]
    {
        assert_eq!(space_region(pct), want, "space {pct}");
    }
    // Negative control: a wrong boundary is caught.
    assert_ne!(mallet_region(45.0), "Samples");
}

#[test]
fn chord_strings_names_its_chord_in_geometrys_sub_label() {
    // Geometry · 10 rounded picks the chord (the knob's 0..100, the part's ceiling 0.9995).
    for (pct, want) in [(0.0, "Chord Octave"), (10.0, "Chord m7"), (20.0, "Chord m"), (50.0, "Chord 5"), (80.0, "Chord maj"), (100.0, "Chord sus4")] {
        assert_eq!(geometry_sub(CHORD_STRINGS, pct), want, "geometry {pct}");
    }
    assert_eq!(geometry_sub(0, 50.0), "Stiffness");
    assert_eq!(geometry_sub(1, 50.0), "Dispersion");
    assert_ne!(geometry_sub(CHORD_STRINGS, 10.0), "Chord m", "negative control");
}

#[test]
fn the_ratio_knobs_print_the_quantized_ratio() {
    // Plateaus of the quantizer table: an octave down at 0, unison near 23.4%, the octave near
    // 46.9%, the twelfth near 64.8%, two octaves at 75%, three at the top.
    for (pct, want) in [(0.0, "0.50:1"), (23.4, "1.00:1"), (46.9, "2.00:1"), (64.8, "3.00:1"), (75.0, "4.00:1"), (100.0, "8.00:1")] {
        assert_eq!(ratio_text(pct), want, "{pct}%");
    }
    assert_ne!(ratio_text(50.0), "2.00:1", "negative control: between plateaus the ratio glides");
}
