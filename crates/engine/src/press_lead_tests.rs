//! ADR 0073 rules 3.3 and 3.13: the press lead is visible, and a piece of it the history put in the
//! lap before is a take of its own before lap 0's.

use super::*;

fn piece(offset: Samples, at: Samples, len: Samples, lap: i64) -> Piece {
    Piece { offset, at, len, lap }
}

fn lead(at: Samples, len: Samples) -> LeadPiece {
    LeadPiece { at, len }
}

/// A punch pressed 1,000 samples before its latch at 48,000, no loop: the take's clip starts at the
/// press, from the file's first sample; nothing of the lead is hidden.
#[test]
fn the_press_lead_is_visible_and_the_clip_starts_at_the_press() {
    let clips = visible(vec![piece(1_000, 48_000, 5_000, 0)], &[lead(47_000, 1_000)], 0);
    assert_eq!(clips, vec![piece(0, 47_000, 6_000, 0)]);
}

/// Rule 3.13's wrap: loop [48,000, 96,000), press at 95,000, latch at 48,100. The 1,000 samples of
/// the lap before are a take of their own, first in number and kept though shorter than an eighth
/// of the loop; the 100 samples at 48,000 join lap 0's clip; every lap moves up one. Lap 0's take
/// and the lead's are different takes, so the lead never overlaps lap 0's clip.
#[test]
fn a_press_lead_piece_in_the_lap_before_is_its_own_take_before_lap_0() {
    let laps = vec![piece(1_100, 48_100, 47_900, 0), piece(49_000, 48_000, 48_000, 1)];
    let clips = visible(laps, &[lead(95_000, 1_000), lead(48_000, 100)], 0);
    assert_eq!(clips, vec![piece(0, 95_000, 1_000, 0), piece(1_000, 48_000, 48_000, 1), piece(49_000, 48_000, 48_000, 2)]);
}

/// With a shift (injected; S6 latches it): the lead's last piece ends `s` before the take's first
/// clip, the shift's stretch of the file between them; the clip's edge is the press less `s` and
/// the whole file from its first sample is visible (the one start rule).
#[test]
fn with_a_shift_the_edge_is_the_press_less_the_shift() {
    let (s, lp) = (2_400, 1_000);
    let clips = visible(vec![piece(lp + s, 48_000, 5_000, 0)], &[lead(48_000 - s - lp, lp)], s);
    assert_eq!(clips, vec![piece(0, 48_000 - s - lp, 5_000 + lp + s, 0)]);
}

/// Without a press lead nothing changes.
#[test]
fn without_a_press_lead_the_clips_are_unchanged() {
    let laps = vec![piece(0, 48_000, 100, 0), piece(100, 0, 48_000, 1)];
    assert_eq!(visible(laps.clone(), &[], 0), laps);
}

/// N7 ruling 1 (shared lap identities), the judgment's counterexample: loop [48,000, 96,000),
/// press at 95,000, latch at 48,100, the audio history reaching back only 100 samples. The pass's
/// common mapping (the MIDI press interval) has a piece at 95,000 in the lap before, a take of its
/// own numbered 0; the shortened audio take holds only the 100 samples at 48,000, joined to its
/// latch lap, which keeps the pass's number 1, never its own surviving count's 0. A take whose lead
/// is the whole common one numbers as before.
#[test]
fn a_shortened_audio_lead_keeps_the_passs_lap_numbers() {
    let common = [lead(95_000, 1_000), lead(48_000, 100)];
    let laps = vec![piece(100, 48_100, 47_900, 0)];
    let clips = visible_common(laps, &[lead(48_000, 100)], &common, 0, Samples::MAX);
    assert_eq!(clips, vec![piece(0, 48_000, 48_000, 1)], "the latch lap is the pass's lap 1");
    let laps = vec![piece(1_100, 48_100, 47_900, 0)];
    let full = visible_common(laps, &common, &common, 0, Samples::MAX);
    assert_eq!(full, vec![piece(0, 95_000, 1_000, 0), piece(1_000, 48_000, 48_000, 1)], "the whole lead: unchanged numbering");
}
