//! ADR 0073 step S1: the pure placement arithmetic, with nonzero shifts injected here only.
#![allow(clippy::unwrap_used)]

use super::*;

/// A plan written before S1 has no placement and places as today; a latched shift is applied; a
/// placement latched without its shift recovers with 0 and is missing (rule 3.12). Negative
/// control: `shift_of` returning `missing: false` for `shift: None` fails the third case.
#[test]
fn the_shift_of_a_take_by_what_its_plan_wrote() {
    assert_eq!(shift_of(None), Shift { samples: 0, missing: false }, "a plan written before S1");
    let latched = ResolvedPlacement { reference: Some(Reference::Heard), shift: Some(2_400) };
    assert_eq!(shift_of(Some(&latched)), Shift { samples: 2_400, missing: false });
    let unlatched = ResolvedPlacement { reference: Some(Reference::Heard), shift: None };
    assert_eq!(shift_of(Some(&unlatched)), Shift { samples: 0, missing: true }, "recovered without its shift");
    assert_eq!(shift_of(Some(&ResolvedPlacement::ZERO)), Shift { samples: 0, missing: false }, "S1's zero");
    let damaged = ResolvedPlacement { reference: None, shift: Some(-5) };
    assert_eq!(shift_of(Some(&damaged)).samples, 0, "a negative shift is never applied");
}

/// `audio_lead = L_s + L_p + s` (rule 3.3), the press lead the sum of its pieces, and a take's end
/// from its origin on. Negative control: `audio_lead` leaving out `shift` gives 1,100.
#[test]
fn the_origin_is_the_count_in_the_press_lead_and_the_shift() {
    let press = [LeadPiece { at: 95_000, len: 1_000 }, LeadPiece { at: 48_000, len: 100 }];
    assert_eq!(press_lead(&press), 1_100, "rule 3.13's wrap example");
    assert_eq!(audio_lead(0, press_lead(&press), 2_400), 3_500);
    assert_eq!(audio_lead(96_000, 0, 2_400), 98_400);
    assert_eq!(audio_lead(0, 0, 0), 0, "every term zero: today's origin");
    assert_eq!(take_end(48_000, 2_400), 45_600);
    assert_eq!(take_end(1_000, 2_400), 0, "a file holding only lead is empty");
}

/// The journal's per-track shifts: none written (an older journal) places every track at 0 and
/// nothing is missing; written, a track it names has its shift and one it lacks is missing.
#[test]
fn a_journals_shifts_by_track() {
    let (a, b) = (TrackId(1), TrackId(2));
    assert_eq!(Shifts(&[]).of(a), Shift::default());
    let written = [TrackShift { track: a, shift: 2_400 }];
    assert_eq!(Shifts(&written).of(a), Shift { samples: 2_400, missing: false });
    assert_eq!(Shifts(&written).of(b), Shift { samples: 0, missing: true });
    assert!(Shifts(&written).any_missing(&[a, b]) && !Shifts(&written).any_missing(&[a]) && !Shifts(&[]).any_missing(&[a, b]));
}

/// The plan's new fields are absent when unset and read back as written; a reader that predates
/// them (the struct as it was: track, path, channels) reads a plan carrying them, ignoring them.
/// Negative control: `deny_unknown_fields` on the old shape refuses the plan.
#[test]
fn the_take_fields_round_trip_and_an_older_reader_ignores_them() {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct BaseTake {
        track: TrackId,
        path: std::path::PathBuf,
        channels: usize,
    }
    let plain = crate::io::Take::new(TrackId(3), "a.wav".into(), 2);
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("placement") && !text.contains("press_lead"), "{text}");
    let mut placed = plain.clone();
    placed.placement = Some(ResolvedPlacement::ZERO);
    placed.press_lead = vec![LeadPiece { at: 10, len: 20 }];
    let text = serde_json::to_string(&placed).unwrap();
    assert_eq!(serde_json::from_str::<crate::io::Take>(&text).unwrap(), placed);
    let base: BaseTake = serde_json::from_str(&text).unwrap();
    assert_eq!(base, BaseTake { track: TrackId(3), path: "a.wav".into(), channels: 2 });
    assert_eq!(placed.audio_lead(), 20, "the press lead with a zero shift");
}

/// Landing condition L2: rule 3.3's notice keeps the record's words exactly, and the host can tell
/// it from every other message (part 5's recovery message included) to carry it to the status line.
#[test]
fn the_lead_only_notice_keeps_the_rules_words_and_is_recognized() {
    let note = lead_only_note("Vox", 0.5, "1.1.1");
    assert_eq!(note, "The take on Vox contains only 0.50 s of material placed before the record start. It was kept at 1.1.1.");
    assert!(is_lead_only_note(&note));
    assert!(!is_lead_only_note(&recovered_lead_note(0.5, true)));
    assert!(!is_lead_only_note("The take on Vox was kept."));
}
