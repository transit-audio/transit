//! A refused pass leaves no trace of the placement it abandoned (#25): no lap outcome said
//! (a short last lap), no short lap counted, and no command of it (a playlist
//! copy, a punch trim) left in the command journal; the refusal itself is said. Take files are
//! written to temporary folders; nothing opens a device.

use super::*;
use crate::take_laps::SHORT_LAP_NOTE;

/// What the engine said since `mark`.
fn said(e: &Engine, mark: u64) -> Vec<String> {
    e.messages_since(mark).to_vec()
}

/// A's take over its earlier clip in two laps, the last one short, recorded from before bar 1 (so
/// its placement copies A's playlist and says a short lap), then B's
/// take, whose clip does not land (B's active playlist names no playlist): the whole pass is
/// refused, and nothing A's placement said or logged remains.
#[test]
fn a_pass_refused_after_a_take_was_placed_says_and_logs_nothing_of_it() {
    let dir = transit_test_support::TestDir::new("refusal-boundary-audio");
    let mut e = Engine::default();
    let (a, b) = (track(&mut e, "A", "audio"), track(&mut e, "B", "audio"));
    stack(&mut e, a, &[None], false);
    e.session_mut().track_mut(b).unwrap().active_playlist = 9;
    let frames = L + L / 16;
    let p = Recording { start: -1_000, ..plan(0, Some(L), frames - 1_000) };
    let (fa, fb) = (take(&dir, a, 1, frames), take(&dir, b, 1, frames));
    let (mark, laps, logged) = (e.message_pushes(), e.short_laps(), e.journal.len());
    let placed = place_pass(&mut e, &p, vec![fa, fb], true, None);
    let why = "the audio clip could not be placed on B";
    assert_eq!(placed.refused.as_deref(), Some(why));
    let said = said(&e, mark);
    assert!(said.iter().any(|m| *m == format!("Recording kept but not placed: {why}.")), "the refusal is said: {said:?}");
    assert!(!said.iter().any(|m| m.starts_with(SHORT_LAP_NOTE)), "no short lap said: {said:?}");
    assert_eq!(e.short_laps(), laps, "no short lap counted");
    assert_eq!(e.journal.len(), logged, "no playlist copy left in the journal: {:?}", &e.journal[logged.min(e.journal.len())..]);
}

/// The same pass placed whole says its short lap, counts it and logs its playlist copy: the
/// boundary drops only what a refusal abandoned.
#[test]
fn a_placed_pass_still_says_counts_and_logs_its_outcome() {
    let dir = transit_test_support::TestDir::new("refusal-boundary-placed");
    let mut e = Engine::default();
    let a = track(&mut e, "A", "audio");
    stack(&mut e, a, &[None], false);
    let frames = L + L / 16;
    let p = Recording { start: -1_000, ..plan(0, Some(L), frames - 1_000) };
    let (mark, laps, logged) = (e.message_pushes(), e.short_laps(), e.journal.len());
    let placed = place_pass(&mut e, &p, vec![take(&dir, a, 1, frames)], true, None);
    assert_eq!(placed.refused, None);
    let said = said(&e, mark);
    assert!(said.iter().any(|m| m.starts_with(SHORT_LAP_NOTE)), "{said:?}");
    assert_eq!(e.short_laps(), laps + 1);
    assert!(e.journal[logged..].iter().any(|(id, _)| id == "track.playlist_duplicate"), "{:?}", &e.journal[logged..]);
}

/// A take placed over A's clip with its punch trim folded in, then MIDI whose clip does not land
/// (M's active playlist names no playlist): the refused pass leaves neither the playlist copy nor
/// the trim in the command journal.
#[test]
fn a_pass_refused_by_its_midi_leaves_no_copy_or_trim_in_the_journal() {
    let dir = transit_test_support::TestDir::new("refusal-boundary-midi");
    let mut e = Engine::default();
    let (a, m) = (track(&mut e, "A", "audio"), track(&mut e, "M", "midi"));
    stack(&mut e, a, &[None], false);
    e.session_mut().track_mut(m).unwrap().active_playlist = 9;
    let p = Recording { punch: Some(Range::new(L / 4, 3 * L / 4)), ..plan(0, None, L) };
    // Played inside the punch, so the pass has a MIDI clip to place.
    let events = notes(m, &[0], L / 2);
    let logged = e.journal.len();
    let placed = place_pass(
        &mut e,
        &p,
        vec![take(&dir, a, 1, L)],
        true,
        Some(MidiPass { shifts: Default::default(), plan: &p, events: &events, stop: L, wrap: None, held: &[] }),
    );
    assert_eq!(placed.refused.as_deref(), Some("the MIDI clip could not be placed on M"));
    assert_eq!(e.journal.len(), logged, "nothing of the abandoned placement logged: {:?}", &e.journal[logged.min(e.journal.len())..]);
}

/// Review delta2 section 1 (D: a refusal never swallows a prepared loss notice): a mixed pass whose
/// press lost MIDI on Keys (the replay ring evicted it), refused because its audio track was deleted
/// while it recorded, still says the loss on Keys, once: when Keys' only surviving event is a release
/// (the MIDI side builds no clip) and when Keys built a clip. Base: the refusal returned no notices.
#[test]
fn a_refused_pass_still_says_the_midi_press_loss_it_prepared() {
    use crate::recording_notice::MIDI_PRESS_LOST;
    use crate::take_placement::{LeadPiece, PassPress, Shifts, TrackShift};
    for keys_built in [false, true] {
        let dir = transit_test_support::TestDir::new(&format!("refusal-boundary-press-loss-{keys_built}"));
        let mut e = Engine::default();
        let (a, keys) = (track(&mut e, "A", "audio"), track(&mut e, "Keys", "midi"));
        let fa = take(&dir, a, 1, L);
        e.execute("track.delete", &json!({"tracks": [a.0]})).unwrap();
        let press = PassPress { press_lost: true, ..PassPress::new(vec![LeadPiece { at: -1_000, len: 1_000 }]) };
        let p = Recording { press: Some(press), ..plan(0, None, L) };
        let events = if keys_built {
            notes(keys, &[0], L / 2)
        } else {
            vec![RecEvent { track: keys, channel: 0, offset: L / 2, tempo_shift: 0, msg: Msg::NoteOff { pitch: 60, velocity: 0 } }]
        };
        let shifts = [TrackShift { track: keys, shift: 0 }];
        let from = e.notices().mark();
        let placed = place_pass(
            &mut e,
            &p,
            vec![fa],
            true,
            Some(MidiPass { shifts: Shifts(&shifts), plan: &p, events: &events, stop: L, wrap: None, held: &[] }),
        );
        assert!(placed.refused.is_some(), "keys built {keys_built}: refused");
        let lost: Vec<String> =
            e.notices().since(from).filter(|ev| ev.class.id == MIDI_PRESS_LOST.id).map(|ev| ev.subject.name().to_string()).collect();
        assert_eq!(lost, vec!["Keys".to_string()], "keys built {keys_built}: the prepared loss said once on Keys");
    }
}

/// R2 (a refusal adds to the report and never replaces it), the pass kept unplaced for its start
/// (#846): a mixed pass whose press lost MIDI on Keys and whose plan is marked unplaced is kept
/// whole, nothing placed, and still says the loss on Keys, once. Base: the mark's early return
/// prepared no MIDI notices.
#[test]
fn a_pass_kept_unplaced_for_its_start_still_says_the_midi_press_loss_it_prepared() {
    use crate::recording_notice::MIDI_PRESS_LOST;
    use crate::take_placement::{LeadPiece, PassPress, Shifts, TrackShift};
    let dir = transit_test_support::TestDir::new("refusal-boundary-unplaced-press-loss");
    let mut e = Engine::default();
    let (a, keys) = (track(&mut e, "A", "audio"), track(&mut e, "Keys", "midi"));
    let fa = take(&dir, a, 1, L);
    let press = PassPress { press_lost: true, ..PassPress::new(vec![LeadPiece { at: -1_000, len: 1_000 }]) };
    let p = Recording { press: Some(press), unplaced: Some("recording start fell outside retained input history".into()), ..plan(0, None, L) };
    let events = notes(keys, &[0], L / 2);
    let shifts = [TrackShift { track: keys, shift: 0 }];
    let from = e.notices().mark();
    let placed =
        place_pass(&mut e, &p, vec![fa], true, Some(MidiPass { shifts: Shifts(&shifts), plan: &p, events: &events, stop: L, wrap: None, held: &[] }));
    assert!(placed.refused.is_some(), "kept, not placed");
    assert!(e.session().tracks.iter().all(|t| t.clips().is_empty()), "nothing placed");
    let lost: Vec<String> = e.notices().since(from).filter(|ev| ev.class.id == MIDI_PRESS_LOST.id).map(|ev| ev.subject.name().to_string()).collect();
    assert_eq!(lost, vec!["Keys".to_string()], "the prepared loss said once on Keys");
}
