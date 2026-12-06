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

    /// The strings a voice plays at `polyphony` (`2 * kMaxPolyphony / polyphony` in `part.cc`).
    fn strings(polyphony: usize) -> usize {
        2 * crate::MAX_POLYPHONY / polyphony
    }

    /// A row's first `n` offsets rounded to whole semitones (the slight detunings, -0.01, 6.99,
    /// 11.99 and so on, read as the interval they detune).
    fn rounded(row: &[f32; 8], n: usize) -> Vec<i32> {
        row[..n].iter().map(|x| x.round() as i32).collect()
    }

    /// The pitch classes over the note (0 to 11) of `offsets`, sorted, without repeats.
    fn classes(offsets: &[i32]) -> Vec<i32> {
        let mut c: Vec<i32> = offsets.iter().map(|x| x.rem_euclid(12)).collect();
        c.sort_unstable();
        c.dedup();
        c
    }

    /// The expected name and the voicing a voice's strings play, for every row at every polyphony,
    /// written out independently of the tables: the name's chord tones as pitch classes (one voice,
    /// eight strings), the four strings at polyphony 2, the two strings at polyphony 3 and 4.
    #[test]
    fn every_row_has_its_expected_name_and_voicing() {
        // (name, chord tones as pitch classes, the eight strings at polyphony 1, the four at 2).
        let chords: [(&str, &[i32], [i32; 8], [i32; 4]); 11] = [
            ("Octave", &[0], [-12, 0, 0, 0, 0, 12, 12, 12], [-12, 0, 0, 12]),
            ("5", &[0, 7], [-12, -5, 0, 7, 7, 12, 12, 19], [-12, 7, 7, 12]),
            ("sus4", &[0, 5, 7], [-12, -5, 0, 5, 7, 12, 12, 17], [-12, 5, 7, 12]),
            ("m", &[0, 3, 7], [-12, -5, 0, 3, 7, 3, 12, 19], [-12, 3, 12, 12]),
            ("m7", &[0, 3, 7, 10], [-12, -5, 0, 3, 7, 3, 10, 19], [-12, 3, 10, 12]),
            ("m9", &[0, 2, 3, 7, 10], [-12, -5, 0, 3, 14, 3, 10, 19], [-12, 3, 10, 14]),
            ("m11", &[0, 3, 5, 7, 10], [-12, -5, 0, 3, 7, 3, 10, 17], [-12, 3, 10, 17]),
            ("6/9", &[0, 2, 4, 7, 9], [-12, -5, 0, 2, 7, 9, 16, 19], [-12, 2, 9, 16]),
            ("maj9", &[0, 2, 4, 7, 11], [-12, -5, 0, 4, 7, 11, 14, 19], [-12, 4, 11, 14]),
            ("maj7", &[0, 4, 7, 11], [-12, -5, 0, 4, 7, 11, 11, 19], [-12, 4, 7, 11]),
            ("maj", &[0, 4, 7], [-12, -5, 0, 4, 7, 12, 12, 19], [-12, 4, 7, 12]),
        ];
        // (name, the two strings at polyphony 3 and 4: the note and the interval over it).
        let intervals: [(&str, [i32; 2]); 11] = [
            ("Octave down", [0, -12]),
            ("Major 2nd", [0, 2]),
            ("Minor 3rd", [0, 3]),
            ("Major 3rd", [0, 4]),
            ("4th", [0, 5]),
            ("5th", [0, 7]),
            ("Major 6th", [0, 9]),
            ("Minor 7th", [0, 10]),
            ("Major 7th", [0, 11]),
            ("Octave", [0, 12]),
            ("Octaves", [-12, 12]),
        ];
        assert_eq!([strings(1), strings(2), strings(3), strings(4)], [8, 4, 2, 2]);
        for (i, (name, tones, eight, four)) in chords.iter().enumerate() {
            let chord = i32::try_from(i).unwrap();
            for polyphony in [1, 2] {
                assert_eq!(chord_name(polyphony, chord), *name, "row {i} at polyphony {polyphony}");
            }
            let one = rounded(&CHORDS[0][i], strings(1));
            assert_eq!(one, eight, "{name}: the eight strings at polyphony 1");
            assert_eq!(classes(&one), *tones, "{name}: the chord tones at polyphony 1");
            let two = rounded(&CHORDS[1][i], strings(2));
            assert_eq!(two, four, "{name}: the four strings at polyphony 2");
            assert!(classes(&two).iter().all(|c| tones.contains(c)), "{name} at polyphony 2 plays only its chord's tones: {two:?}");
        }
        for (i, (name, pair)) in intervals.iter().enumerate() {
            let chord = i32::try_from(i).unwrap();
            for polyphony in [3, 4] {
                assert_eq!(chord_name(polyphony, chord), *name, "row {i} at polyphony {polyphony}");
                assert_eq!(rounded(&CHORDS[polyphony - 1][i], strings(polyphony)), pair, "{name} at polyphony {polyphony}");
            }
        }
        // The detunings are slight: no offset sits more than 0.02 semitones off its whole interval.
        for row in CHORDS.iter().flatten() {
            assert!(row.iter().all(|x| (x - x.round()).abs() <= 0.02 + 1e-6), "{row:?}");
        }
        // Negative control: a wrong name fails the comparison (m7's row is not called m).
        assert_ne!(chord_name(1, 4), chords[3].0);
        assert_ne!(classes(&rounded(&CHORDS[0][4], 8)), chords[3].1);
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
