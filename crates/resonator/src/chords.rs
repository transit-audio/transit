//! The chord table of the quantized sympathetic strings (`chords` in `rings/dsp/part.cc`, the
//! `BRYAN_CHORDS` table the firmware compiles; "Chord table by Bryan Noll"): per polyphony, eleven
//! chords of up to eight string offsets in semitones. Rows shorter than eight are zero-padded, as the
//! C++ aggregate initialization leaves them.

#![forbid(unsafe_code)]

/// `chords[kMaxPolyphony][11][8]`.
#[rustfmt::skip]
pub(crate) const CHORDS: [[[f32; 8]; 11]; 4] = [
    [
        [-12.0, -0.01, 0.0, 0.01, 0.02, 11.98, 11.99, 12.0], // Octave
        [-12.0, -5.0, 0.0, 6.99, 7.0, 11.99, 12.0, 19.0],    // 5
        [-12.0, -5.0, 0.0, 5.0, 7.0, 11.99, 12.0, 17.0],     // sus4
        [-12.0, -5.0, 0.0, 3.0, 7.0, 3.01, 12.0, 19.0],      // m
        [-12.0, -5.0, 0.0, 3.0, 7.0, 3.01, 10.0, 19.0],      // m7
        [-12.0, -5.0, 0.0, 3.0, 14.0, 3.01, 10.0, 19.0],     // m9
        [-12.0, -5.0, 0.0, 3.0, 7.0, 3.01, 10.0, 17.0],      // m11
        [-12.0, -5.0, 0.0, 2.0, 7.0, 9.0, 16.0, 19.0],       // 69
        [-12.0, -5.0, 0.0, 4.0, 7.0, 11.0, 14.0, 19.0],      // M9
        [-12.0, -5.0, 0.0, 4.0, 7.0, 11.0, 10.99, 19.0],     // M7
        [-12.0, -5.0, 0.0, 4.0, 7.0, 11.99, 12.0, 19.0],     // M
    ],
    [
        [-12.0, 0.0, 0.01, 12.0, 0.0, 0.0, 0.0, 0.0],  // Octave
        [-12.0, 6.99, 7.0, 12.0, 0.0, 0.0, 0.0, 0.0],  // 5
        [-12.0, 5.0, 7.0, 12.0, 0.0, 0.0, 0.0, 0.0],   // sus4
        [-12.0, 3.0, 11.99, 12.0, 0.0, 0.0, 0.0, 0.0], // m
        [-12.0, 3.0, 10.0, 12.0, 0.0, 0.0, 0.0, 0.0],  // m7
        [-12.0, 3.0, 10.0, 14.0, 0.0, 0.0, 0.0, 0.0],  // m9
        [-12.0, 3.0, 10.0, 17.0, 0.0, 0.0, 0.0, 0.0],  // m11
        [-12.0, 2.0, 9.0, 16.0, 0.0, 0.0, 0.0, 0.0],   // 69
        [-12.0, 4.0, 11.0, 14.0, 0.0, 0.0, 0.0, 0.0],  // M9
        [-12.0, 4.0, 7.0, 11.0, 0.0, 0.0, 0.0, 0.0],   // M7
        [-12.0, 4.0, 7.0, 12.0, 0.0, 0.0, 0.0, 0.0],   // M
    ],
    [
        [0.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 7.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 9.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 11.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [-12.0, 12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    ],
    [
        [0.0, -12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 7.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 9.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 11.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [-12.0, 12.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    ],
];

/// transit's names of the table's chords at polyphony 1 and 2, where a voice's strings play a chord
/// over its note, in table order: worded from each row's intervals over the note (the firmware
/// names them only in comments). At polyphony 3 and 4 a voice has two strings, the note and one
/// interval, named by [`INTERVAL_NAMES`].
pub const CHORD_NAMES: [&str; 11] = ["Octave", "5", "sus4", "m", "m7", "m9", "m11", "6/9", "maj9", "maj7", "maj"];

/// transit's names of the table's rows at polyphony 3 and 4: the interval a voice's second string
/// plays over its note (the last row is an octave below and an octave above).
pub const INTERVAL_NAMES: [&str; 11] =
    ["Octave down", "Major 2nd", "Minor 3rd", "Major 3rd", "4th", "5th", "Major 6th", "Minor 7th", "Major 7th", "Octave", "Octaves"];

/// The name of chord `chord` (0 to 10, clamped) at `polyphony` (1 to 4, clamped): a chord name at
/// 1 and 2, an interval at 3 and 4.
#[must_use]
pub fn chord_name(polyphony: usize, chord: i32) -> &'static str {
    let i = usize::try_from(chord).unwrap_or(0).min(CHORD_NAMES.len() - 1);
    if polyphony.clamp(1, 4) <= 2 { CHORD_NAMES[i] } else { INTERVAL_NAMES[i] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pitch classes over the note (0 to 11) a row's strings play, the slight detunings (0.01,
    /// 11.99) read as the interval they detune.
    fn classes(row: &[f32; 8], strings: usize) -> Vec<i32> {
        let mut c: Vec<i32> = row[..strings].iter().map(|x| (x.round() as i32).rem_euclid(12)).collect();
        c.sort_unstable();
        c.dedup();
        c
    }

    #[test]
    fn every_chord_name_is_the_rows_intervals() {
        // The intervals each name says, as pitch classes over the note.
        let said: [&[i32]; 11] = [
            &[0],
            &[0, 7],
            &[0, 5, 7],
            &[0, 3, 7],
            &[0, 3, 7, 10],
            &[0, 2, 3, 7, 10],
            &[0, 3, 5, 7, 10],
            &[0, 2, 4, 7, 9],
            &[0, 2, 4, 7, 11],
            &[0, 4, 7, 11],
            &[0, 4, 7],
        ];
        for (i, name) in CHORD_NAMES.iter().enumerate() {
            // Polyphony 1: eight strings a voice; polyphony 2: four (`2 * 4 / polyphony`).
            assert_eq!(classes(&CHORDS[0][i], 8), said[i], "{name} at polyphony 1");
            let four = classes(&CHORDS[1][i], 4);
            assert!(four.iter().all(|c| said[i].contains(c)), "{name} at polyphony 2: {four:?}");
        }
        // At polyphony 3 and 4 the second string's interval, in semitones over the note.
        let intervals = [-12.0, 2.0, 3.0, 4.0, 5.0, 7.0, 9.0, 10.0, 11.0, 12.0];
        for (i, want) in intervals.iter().enumerate() {
            assert_eq!(CHORDS[3][i][..2], [0.0, *want], "{}", INTERVAL_NAMES[i]);
            assert_eq!(CHORDS[2][i], CHORDS[3][i]);
        }
        assert_eq!(CHORDS[3][10][..2], [-12.0, 12.0], "Octaves");
        // Negative control: m7's row is not the minor triad's.
        assert_ne!(classes(&CHORDS[0][4], 8), said[3]);
    }

    #[test]
    fn the_name_follows_the_polyphony_and_clamps() {
        assert_eq!(chord_name(1, 4), "m7");
        assert_eq!(chord_name(2, 4), "m7");
        assert_eq!(chord_name(4, 4), "4th");
        assert_eq!(chord_name(4, -3), "Octave down");
        assert_eq!(chord_name(1, 99), "maj");
    }
}
