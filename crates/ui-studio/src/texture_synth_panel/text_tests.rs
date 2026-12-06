//! The editor's derived text against hand-written tables (each worked from the synth's code, the
//! claim table in the result note), with a wrong-text control in each; and the help entries the
//! panel's texts lean on, read from the help file.

use super::hero::{BANK_BUTTONS, QUALITY_BUTTONS, bank_states};
use super::pickers::ButtonState;
use super::sections::{ZONES, seed_line};
use super::text::*;
use transit_dsp::plugins::texture_synth::view::Stream;
use transit_midi::MiddleC;

#[test]
fn the_bank_text_names_the_bank_or_both_on_a_line() {
    // Hand-written: the default 25% is on the line between banks 3 and 4; the centers are one bank.
    assert_eq!(bank_text(25.0), "Bank 3 or 4");
    assert_eq!(bank_text(0.0), "Bank 1");
    assert_eq!(bank_text(100.0), "Bank 12");
    assert_eq!(bank_text(50.0), "Bank 6 or 7");
    for k in 0..12 {
        assert_eq!(bank_text(bank_center(k)), format!("Bank {}", k + 1), "center {k}");
    }
    assert!((bank_center(0) - 100.0 / 24.0).abs() < 1e-4 && (bank_center(11) - 2300.0 / 24.0).abs() < 1e-4);
    assert_ne!(bank_text(bank_center(2)), "Bank 4", "negative control");
    // The picker: one lit at a center, both of a line marked, none lit on a line.
    let s = bank_states(25.0);
    assert_eq!((s[2], s[3]), (ButtonState::Either, ButtonState::Either));
    assert_eq!(s.iter().filter(|x| **x == ButtonState::Off).count(), 10);
    let s = bank_states(bank_center(6));
    assert_eq!(s[6], ButtonState::On);
    assert_eq!(s.iter().filter(|x| **x == ButtonState::Off).count(), 11);
    // Twelve number-only buttons.
    let names: Vec<&str> = BANK_BUTTONS.iter().map(|b| b.1).collect();
    assert_eq!(names, ["01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12"]);
    assert!(BANK_BUTTONS.iter().all(|b| b.0.is_empty()));
}

#[test]
fn the_quality_tags_are_the_synths_resolutions() {
    // Hand-written from `Synth::render_block` (oscillator 4, 16, 7, 16 bits; grains 4, 6, 7, 16)
    // in the `quality` choices' order.
    let want = [("4-BIT", "Dirty Tape"), ("16/6-BIT", "Clean Tape"), ("7-BIT", "Vintage Digital"), ("16-BIT", "Digital")];
    let got: Vec<(&str, &str)> = QUALITY_BUTTONS.iter().map(|b| (b.0, b.1)).collect();
    assert_eq!(got, want);
    let choices = super::test_rig::info().param("quality").unwrap();
    for (i, (_, name)) in want.iter().enumerate() {
        assert_eq!(choices.format(i as f32), *name, "choice {i}");
    }
    assert_ne!(QUALITY_TAGS[1], "6-BIT", "negative control: Clean Tape's oscillator is 16-bit");
}

#[test]
fn the_sub_labels_follow_the_synths_rules() {
    // Time: 1 + 15 x Time.
    for (v, s) in [(40.0, "wave 7.0"), (60.0, "wave 10.0"), (0.0, "wave 1.0"), (100.0, "wave 16.0"), (50.0, "wave 8.5")] {
        assert_eq!(time_sub(v), s);
    }
    // Size with Shape: the envelope's own length (the mockup's 949 ms; at Shape 20% the hold's
    // minimum rise of 0.5 ms x 2.2 lengthens 53.4 ms to 54.5 ms; the default is 364 ms; the
    // shortest, a decay at a third, 10.5 ms).
    for (size, shape, s) in [(85.0, 60.0, "949 ms"), (55.0, 20.0, "54.5 ms"), (75.0, 50.0, "364 ms"), (100.0 / 3.0, 100.0 / 3.0, "10.5 ms")] {
        assert_eq!(size_sub(super::wells::compute(size, shape, 25.0, false).seconds), s, "{size} {shape}");
    }
    // Shape: the hold share below a third, then the rise share.
    for (v, s) in
        [(60.0, "rise 26%"), (15.0, "hold 55%"), (0.0, "hold 100%"), (100.0, "rise 100%"), (100.0 / 3.0, "rise 0%"), (200.0 / 3.0, "rise 50%")]
    {
        assert_eq!(shape_sub(v), s, "{v}");
    }
    // Pitch: what MIDI 48 plays, named in the Middle C setting (C2 under C3, C3 under C4).
    assert_eq!(pitch_sub(0.0, MiddleC::C3), "C2 = 130.8 Hz");
    assert_eq!(pitch_sub(0.0, MiddleC::C4), "C3 = 130.8 Hz");
    assert_eq!(pitch_sub(12.0, MiddleC::C3), "C2 = 261.6 Hz");
    assert_eq!(pitch_sub(-24.0, MiddleC::C3), "C2 = 32.7 Hz");
    assert_eq!(pitch_sub(24.0, MiddleC::C3), "C2 = 523.2 Hz");
    // Random: the kind, and Pitch's reach.
    for (p, v, s) in [
        ("time_random", 30.0, "spread"),
        ("time_random", -40.0, "jumps"),
        ("size_random", 0.0, "off"),
        ("pitch_random", 10.0, "spread ±2.4 st"),
        ("pitch_random", -10.0, "jumps ±7.2 st"),
        ("pitch_random", -50.0, "jumps ±24.0 st"),
        ("pitch_random", 100.0, "spread ±24.0 st"),
    ] {
        assert_eq!(random_sub(p, v), s, "{p} {v}");
    }
    assert_ne!(random_sub("time_random", 30.0), "smooth", "negative control: grains do not drift");
}

#[test]
fn the_streams_read_as_the_trigger_generator_runs() {
    // Density's sub-label, free and latched.
    for (d, latched, s) in [
        (20.0, false, "regular · 14.2/s"),
        (25.0, false, "regular · 8.2/s"),
        (0.0, false, "regular · 131/s"),
        (50.0, false, "one per note"),
        (80.0, false, "random · ≈8.1/s"),
        (100.0, false, "random · ≈74.1/s"),
        (28.0, true, "every 6th note"),
        (0.0, true, "every note"),
        (300.0 / 17.2, true, "every 3rd/4th"),
        (50.0, true, "no grains"),
        (70.0, true, "15% of notes"),
        (100.0, true, "every note"),
    ] {
        assert_eq!(density_sub(stream(d, latched)), s, "{d} {latched}");
    }
    assert_ne!(density_sub(stream(28.0, true)), "every 4th note", "negative control");
    // The hero's description.
    assert_eq!(description(stream(20.0, false), false), "Wavetable grains · a regular stream while a key is held, 14.2 grains/s");
    assert_eq!(description(stream(20.0, false), true), "Wavetable grains · a regular stream while Seed is held, 14.2 grains/s");
    assert_eq!(description(stream(28.0, true), false), "Wavetable grains · notes clock the grains, every 6th note starts one");
    assert_eq!(description(stream(50.0, false), false), "Wavetable grains · each note starts one grain");
    assert_eq!(description(stream(50.0, false), true), "Wavetable grains · pressing Seed starts one grain");
    assert_eq!(description(stream(80.0, false), false), "Wavetable grains · grains at random while a key is held, about 8.1 per second");
    assert_eq!(description(stream(50.0, true), false), "Wavetable grains · notes clock the grains; at the center none start");
    assert_eq!(description(stream(70.0, true), false), "Wavetable grains · notes clock the grains, each starts one with a 15% chance");
    assert_eq!(description(stream(300.0 / 17.2, true), false), "Wavetable grains · notes clock the grains, every 3rd/4th note starts one");
    // The lane's readouts.
    assert_eq!(lane_left(stream(20.0, false)), "GRAINS · REGULAR · 14.2 /s");
    assert_eq!(lane_left(stream(28.0, true)), "GRAINS · CLOCKED BY NOTES · ÷6");
    assert_eq!(lane_left(stream(300.0 / 17.2, true)), "GRAINS · CLOCKED BY NOTES · ÷3/4");
    assert_eq!(lane_left(stream(50.0, false)), "GRAINS · ONE PER NOTE");
    // 0.949 s at 14.23 per second: 13.5 overlapping, the mockup's "≈14 overlap of 32".
    assert_eq!(lane_right(stream(20.0, false), 0.9494, false), "949 ms each · ≈14 overlap of 32");
    assert_eq!(lane_right(stream(0.0, false), 4.0, false), "4.00 s each · nominal overlap exceeds 32");
    assert_eq!(lane_right(stream(20.0, false), 0.9494, true), "FROZEN · no new grains, levels hold");
    assert_eq!(lane_right(stream(50.0, false), 0.9494, false), "949 ms each");
    assert_eq!(lane_axis(stream(28.0, true)).as_deref(), Some("each tick a note · a grain on every 6th note"));
    assert_eq!(lane_axis(stream(20.0, false)), None);
    // Seed's line.
    assert_eq!(seed_line(stream(20.0, false), false), "held: grains flow");
    assert_eq!(seed_line(stream(50.0, false), false), "press: one grain");
    assert_eq!(seed_line(stream(20.0, true), true), "no effect with Latch on");
    // Density's zone marks are the trigger generator's two edges.
    assert_eq!(ZONES, [0.48, 0.52]);
    assert!(matches!(stream(47.9, false), Stream::Regular { .. }));
    assert_eq!(stream(48.0, false), Stream::OnePerNote);
    assert!(matches!(stream(52.1, false), Stream::Random { .. }));
}

#[test]
fn the_wave_readouts_and_lengths_print_as_drawn() {
    assert_eq!(wave_left(25.0, 40.0), "WAVE · BANK 3 OR 4 · 7.0 / 16");
    assert_eq!(wave_left(bank_center(6), 60.0), "WAVE · BANK 7 · 10.0 / 16");
    assert_eq!(wave_right(40.0, 30.0), "grains read waves 5.2–9.7");
    assert_eq!(wave_right(40.0, 0.0), "grains read wave 7.0");
    assert_eq!(wave_right(60.0, -40.0), "grains read waves 1.0–16.0");
    for (s, t) in [(0.9494, "949 ms"), (0.0534, "53.4 ms"), (0.007812, "7.81 ms"), (4.007, "4.01 s"), (0.09996, "100 ms")] {
        assert_eq!(seconds_text(s), t, "{s}");
    }
    for (n, t) in [(1, "1st"), (2, "2nd"), (3, "3rd"), (4, "4th"), (11, "11th"), (12, "12th"), (16, "16th")] {
        assert_eq!(ordinal(n), t);
    }
}

#[test]
fn the_help_says_what_the_synth_does() {
    let help = include_str!("../../../../docs/help/texture-synth.toml");
    let entry = |id: &str| -> String {
        let at = help.find(&format!("id = \"{id}\"")).unwrap_or_else(|| panic!("{id}"));
        let text = &help[at..];
        let t = text.find("text = \"").unwrap() + 8;
        text[t..t + text[t..].find('"').unwrap()].to_string()
    };
    // Size: no reversed grains (wavetable grains have no direction), longer again below a third.
    let size = entry("texture_synth.size");
    assert!(!size.contains("backward"), "{size}");
    assert!(size.contains("about 4 seconds at both ends") && size.contains("longer again below"), "{size}");
    // Random: an even spread right of center, jumps left of it, the oscillator's wander on Time.
    let random = entry("texture_synth.random");
    assert!(random.contains("evenly") && random.contains("three times the amount") && random.contains("16 times slower"), "{random}");
    // Latch and Density: the center starts nothing with Latch on.
    assert!(entry("texture_synth.seed_latch").contains("at the center none"), "latch");
    assert!(entry("texture_synth.density").contains("at the center none"), "density");
    // Seed does nothing with Latch on.
    assert!(entry("texture_synth.seed").contains("With Latch on it does nothing"));
    // Bank: the picker writes centers; a line between two banks keeps the one it came from.
    let bank = entry("texture_synth.bank");
    assert!(bank.contains("center") && bank.contains("a fresh instance plays the lower"), "{bank}");
    for id in ["texture_synth.pad", "texture_synth.wave_well", "texture_synth.grain_lane", "texture_synth.envelope_well"] {
        assert!(!entry(id).is_empty(), "{id}");
    }
}
