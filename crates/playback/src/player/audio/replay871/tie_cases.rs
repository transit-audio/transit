//! Take-level sensitivity: placements built to sit exactly at a frame tie, and 1 ns either side, so
//! a change in the fit's numerics or its rounding moves a frozen take line. Both streams at 32 kHz,
//! 128-frame blocks every 4 ms exactly: the fits are exact in binary once their windows hold 64
//! points (a frame is 31,250 ns, half a frame 15,625 ns). The output presents frame `f` at
//! `OPENED + 2.5 ms + f / 32 kHz` exactly; the input's capture level is its stream's start, so a
//! latch at host time `T` is placed at `(T - start) / 31,250` input frames, rounded half away from
//! zero. Plus one case at mixed rates (every other placement case is 48 kHz on both sides).
use super::placement_cases::Placement;
use super::synth::{DAW, MS, OPENED};
use super::witness;

fn tie(name: &'static str, note: &str) -> Placement {
    let mut p = Placement::bare(name, note);
    p.s.note("o and i: 32 kHz, 128-frame blocks every 4 ms; o presented 2 ms after its callback; session at 32 kHz");
    p.o.rate = 32_000;
    p.o.frames = 128;
    p.i.rate = 32_000;
    p.i.frames = 128;
    p.from = "32000";
    p.until = OPENED + 2_400 * MS;
    p
}

/// The latch at exactly half an input frame: the input stream starts `15,625 + d` ns before the
/// output, so `(T - start) / 31,250` is `x.5` for `d = 0`, just below for `d = -1`, just above for
/// `d = +1`.
fn latch_at_half(name: &'static str, d: i64) {
    let mut p = tie(name, &format!("the input starts 15625 {d:+} ns before the output: the latch lies at x.5 input frames {d:+} ns"));
    p.i.start = u64::try_from(i128::from(OPENED) - 15_625 - i128::from(d)).unwrap();
    witness(&p.build(false, "session.rate=32000", |_| {}));
}

#[test]
fn replay871_tie_latch_one_ns_before_a_half_input_frame() {
    latch_at_half("replay871_tie_latch_one_ns_before_a_half_input_frame", -1);
}

#[test]
fn replay871_tie_latch_at_a_half_input_frame() {
    latch_at_half("replay871_tie_latch_at_a_half_input_frame", 0);
}

#[test]
fn replay871_tie_latch_one_ns_after_a_half_input_frame() {
    latch_at_half("replay871_tie_latch_one_ns_after_a_half_input_frame", 1);
}

/// A punch's press at exactly half an output frame (and, the input starting with the output, half
/// an input frame on the latch's line), and 1 ns either side: playing from 0, press near 2.2 s,
/// punch Record 10 ms later.
fn press_at_half(name: &'static str, d: i64) {
    let mut p = tie(name, &format!("Play from 0 at 200 ms; the press {d:+} ns from output frame 38320.5; punch Record 10 ms later"));
    let press = u64::try_from(i128::from(OPENED + 2_500_000 + 38_320 * 31_250 + 15_625) + i128::from(d)).unwrap();
    p.press = Some(press);
    p.record = press + 10 * MS;
    p.from = "punch";
    witness(&p.build(false, "session.rate=32000", |s| s.at(OPENED + 200 * MS, DAW, "daw.play from=0".to_string())));
}

#[test]
fn replay871_tie_press_one_ns_before_a_half_frame() {
    press_at_half("replay871_tie_press_one_ns_before_a_half_frame", -1);
}

#[test]
fn replay871_tie_press_at_a_half_frame() {
    press_at_half("replay871_tie_press_at_a_half_frame", 0);
}

#[test]
fn replay871_tie_press_one_ns_after_a_half_frame() {
    press_at_half("replay871_tie_press_one_ns_after_a_half_frame", 1);
}

/// Mixed rates: a 44.1 kHz output (1024-frame callbacks) with a 48 kHz input (512-frame), the
/// session at 48 kHz, so the transport renders through its rate converter.
#[test]
fn replay871_mixed_rates_output_44100_input_48000() {
    let mut p = Placement::new("replay871_mixed_rates_output_44100_input_48000", "the output at 44.1 kHz, the input and the session at 48 kHz");
    p.o.rate = 44_100;
    witness(&p.build(false, "", |_| {}));
}
