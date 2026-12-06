//! The Texture Synth editor's derived text (#778): every line the panel writes from the parameters,
//! worded from the synth's own rules (`transit_texture::view`, which reads the synth's code) and
//! checked against them in `text_tests.rs`.
//!
//! - **Bank:** the bank FEEDBACK selects, 1-based; on the line between two banks the synth's
//!   quantizer keeps the bank it came from (a fresh instance comes from below), so the text names
//!   both (`Bank 3 or 4`).
//! - **Sub-labels:** Time's wave (`wave 7.0`: 1 plus 15 times Time, the position across the 16
//!   waves), how long a grain sounds (Size with Shape: the envelope's own length), Shape's hold or
//!   rise share, what MIDI 48 plays at the current Pitch (`C3 = 130.8 Hz`), each Random's kind
//!   (`spread` right of center, `jumps` left of it, `off`; Pitch's with its reach in semitones),
//!   Density's stream.
//! - **Streams:** the hero's one-line description and the grain lane's readouts.

use transit_dsp::plugins::texture_synth::view::{self, Stream};

/// The qualities' resolution tags, in the `quality` choices' order (the synth's oscillator and
/// grain resolutions, `Synth::render_block`: 4 and 4 bits, 16 and 6, 7 and 7, 16 and 16).
pub const QUALITY_TAGS: [&str; 4] = ["4-BIT", "16/6-BIT", "7-BIT", "16-BIT"];

/// The banks Bank `percent` (0 to 100) selects, 0-based: from below and from above.
pub fn banks(percent: f32) -> (usize, usize) {
    view::banks(percent / 100.0)
}

/// The Bank parameter's value at bank `k`'s center (0-based), percent: what the picker writes.
pub fn bank_center(k: usize) -> f32 {
    (k.min(view::BANKS - 1) as f32 + 0.5) / view::BANKS as f32 * 100.0
}

/// `Bank 3`, or `Bank 3 or 4` on the line between two banks.
pub fn bank_text(percent: f32) -> String {
    match banks(percent) {
        (a, b) if a == b => format!("Bank {}", a + 1),
        (a, b) => format!("Bank {} or {}", a + 1, b + 1),
    }
}

/// The wave Time `percent` reads, 1 to 16 (1 plus 15 times Time).
pub fn wave_number(percent: f32) -> f32 {
    1.0 + (percent / 100.0).clamp(0.0, 1.0) * (view::WAVES_PER_BANK - 1) as f32
}

/// Time's sub-label: `wave 7.0`.
pub fn time_sub(time: f32) -> String {
    format!("wave {:.1}", wave_number(time))
}

/// A length in seconds as the panel prints it: `949 ms`, `53.4 ms`, `7.81 ms`, `1.20 s`.
pub fn seconds_text(s: f32) -> String {
    let ms = s * 1000.0;
    if s >= 1.0 {
        format!("{s:.2} s")
    } else if ms >= 99.95 {
        format!("{ms:.0} ms")
    } else if ms >= 9.995 {
        format!("{ms:.1} ms")
    } else {
        format!("{ms:.2} ms")
    }
}

/// Size's sub-label: how long a grain sounds at Size and Shape (percent).
pub fn size_sub(size: f32, shape: f32) -> String {
    seconds_text(view::grain_seconds(size / 100.0, shape / 100.0))
}

/// Shape's sub-label: the hold share below a third, else the rise share (`hold 55%`, `rise 26%`).
pub fn shape_sub(shape: f32) -> String {
    let s = view::shares(shape / 100.0);
    if s.hold >= 0.005 { format!("hold {:.0}%", s.hold * 100.0) } else { format!("rise {:.0}%", s.rise * 100.0) }
}

/// A frequency as the panel prints it: `130.8 Hz`.
pub fn hz_text(hz: f32) -> String {
    format!("{hz:.1} Hz")
}

/// What MIDI 48 plays at Pitch `semitones` (the oscillator's root, 130.81 Hz at 0).
pub fn root_hz(semitones: f32) -> f32 {
    view::ROOT_HZ * 2f32.powf(semitones / 12.0)
}

/// Pitch's sub-label: `C3 = 130.8 Hz` (MIDI 48 named in the Middle C setting).
pub fn pitch_sub(semitones: f32, middle_c: transit_midi::MiddleC) -> String {
    format!("{} = {}", transit_midi::note_name(48, middle_c), hz_text(root_hz(semitones)))
}

/// A Random knob's sub-label (`amount` in percent, -100 to 100): `spread` right of center (each
/// grain an even pick in a window), `jumps` left of it (each grain a random part of the way to a
/// random value), `off` at the center; Pitch's adds how far it reaches (`spread ±2.4 st`).
pub fn random_sub(param: &str, amount: f32) -> String {
    let kind = if amount > 0.0 {
        "spread"
    } else if amount < 0.0 {
        "jumps"
    } else {
        return "off".to_string();
    };
    if param == "pitch_random" { format!("{kind} ±{:.1} st", view::pitch_spread(amount / 100.0)) } else { kind.to_string() }
}

/// A rate as the panel prints it: one decimal under 100 (`14.2`), whole above (`131`).
pub fn rate_text(per_second: f32) -> String {
    if per_second < 99.95 { format!("{per_second:.1}") } else { format!("{per_second:.0}") }
}

/// An ordinal: `2nd`, `3rd`, `6th`, `12th`.
pub fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// `every note`, `every 6th note`, or on a boundary `every 3rd/4th note`.
fn every(a: u32, b: u32) -> String {
    let one = |n: u32| if n == 1 { "every note".to_string() } else { format!("every {} note", ordinal(n)) };
    if a == b { one(a) } else { format!("every {}/{} note", ordinal(a.min(b)), ordinal(a.max(b))) }
}

/// Density's stream at `density` (percent), latched or not.
pub fn stream(density: f32, latched: bool) -> Stream {
    view::stream(density / 100.0, latched)
}

/// Density's sub-label: `regular · 14.2/s`, `one per note`, `random · ≈8.1/s`, `every 6th note`
/// (on a boundary `every 3rd/4th`, short enough for the knob's slot), `no grains`, `15% of notes`.
pub fn density_sub(s: Stream) -> String {
    match s {
        Stream::Regular { per_second } => format!("regular · {}/s", rate_text(per_second)),
        Stream::OnePerNote => "one per note".to_string(),
        Stream::Random { per_second } => format!("random · ≈{}/s", rate_text(per_second)),
        Stream::EveryNth { from_below, from_above } if from_below != from_above => {
            format!("every {}/{}", ordinal(from_below.min(from_above)), ordinal(from_below.max(from_above)))
        }
        Stream::EveryNth { from_below, from_above } => every(from_below, from_above),
        Stream::NoGrains => "no grains".to_string(),
        Stream::Chance { probability } if probability >= 1.0 => "every note".to_string(),
        Stream::Chance { probability } => format!("{:.0}% of notes", probability * 100.0),
    }
}

/// The hero's description: `Wavetable grains · ` and what the gate does (`seed`: the Seed button
/// is held, so the gate is up whatever the keys do).
pub fn description(s: Stream, seed: bool) -> String {
    let who = if seed { "Seed is held" } else { "a key is held" };
    let what = match s {
        Stream::Regular { per_second } => format!("a regular stream while {who}, {} grains/s", rate_text(per_second)),
        Stream::OnePerNote if seed => "pressing Seed starts one grain".to_string(),
        Stream::OnePerNote => "each note starts one grain".to_string(),
        Stream::Random { per_second } => format!("grains at random while {who}, about {} per second", rate_text(per_second)),
        Stream::EveryNth { from_below, from_above } => format!("notes clock the grains, {} starts one", every(from_below, from_above)),
        Stream::NoGrains => "notes clock the grains; at the center none start".to_string(),
        Stream::Chance { probability } if probability >= 1.0 => "notes clock the grains, every note starts one".to_string(),
        Stream::Chance { probability } => format!("notes clock the grains, each starts one with a {:.0}% chance", probability * 100.0),
    };
    format!("Wavetable grains · {what}")
}

/// The grain lane's left readout.
pub fn lane_left(s: Stream) -> String {
    match s {
        Stream::Regular { per_second } => format!("GRAINS · REGULAR · {} /s", rate_text(per_second)),
        Stream::OnePerNote => "GRAINS · ONE PER NOTE".to_string(),
        Stream::Random { per_second } => format!("GRAINS · RANDOM · ≈{} /s", rate_text(per_second)),
        Stream::EveryNth { from_below, from_above } if from_below == from_above => format!("GRAINS · CLOCKED BY NOTES · ÷{from_below}"),
        Stream::EveryNth { from_below, from_above } => {
            format!("GRAINS · CLOCKED BY NOTES · ÷{}/{}", from_below.min(from_above), from_below.max(from_above))
        }
        Stream::NoGrains => "GRAINS · CLOCKED BY NOTES · NONE".to_string(),
        Stream::Chance { probability } => format!("GRAINS · CLOCKED BY NOTES · {:.0}%", probability.min(1.0) * 100.0),
    }
}

/// The grain lane's right readout: how long each grain sounds, and for a stream how many overlap;
/// frozen, what Freeze does.
pub fn lane_right(s: Stream, seconds: f32, frozen: bool) -> String {
    if frozen {
        return "FROZEN · no new grains, levels hold".to_string();
    }
    let each = format!("{} each", seconds_text(seconds));
    match s {
        Stream::Regular { per_second } | Stream::Random { per_second } => {
            let n = (seconds * per_second).round() as usize;
            if n <= view::GRAINS {
                format!("{each} · ≈{n} overlap of {}", view::GRAINS)
            } else {
                format!("{each} · pool of {} full", view::GRAINS)
            }
        }
        _ => each,
    }
}

/// The latched lane's axis line: what the note ticks mean (`None` for a free stream, whose axis is
/// seconds).
pub fn lane_axis(s: Stream) -> Option<String> {
    Some(match s {
        Stream::EveryNth { from_below, from_above } => format!("each tick a note · a grain on {}", every(from_below, from_above)),
        Stream::NoGrains => "each tick a note · no grain at the center".to_string(),
        Stream::Chance { probability } if probability >= 1.0 => "each tick a note · a grain on every note".to_string(),
        Stream::Chance { probability } => format!("each tick a note · about {:.0}% get one (one draw)", probability * 100.0),
        _ => return None,
    })
}

/// The range of waves the grains read (1 to 16) at Time and its Random (percent).
pub fn wave_range(time: f32, random: f32) -> (f32, f32) {
    let (lo, hi) = view::spread(time / 100.0, random / 100.0);
    let w = (view::WAVES_PER_BANK - 1) as f32;
    (1.0 + lo * w, 1.0 + hi * w)
}

/// The wave well's right readout: `grains read waves 5.2–9.7` (or one wave).
pub fn wave_right(time: f32, random: f32) -> String {
    let (lo, hi) = wave_range(time, random);
    if (hi - lo).abs() < 0.05 { format!("grains read wave {lo:.1}") } else { format!("grains read waves {lo:.1}–{hi:.1}") }
}

/// The wave well's left readout: `WAVE · BANK 3 · 7.0 / 16` (`BANK 3 OR 4` on a boundary).
pub fn wave_left(bank: f32, time: f32) -> String {
    format!("WAVE · {} · {:.1} / {}", bank_text(bank).to_uppercase(), wave_number(time), view::WAVES_PER_BANK)
}

/// The envelope well's right readout: Shape's share (`rise 26%`, `hold 55%`).
pub fn envelope_right(shape: f32) -> String {
    shape_sub(shape)
}
