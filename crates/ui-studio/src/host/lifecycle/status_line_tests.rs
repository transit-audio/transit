//! The status line's rules (record section 12) on plain data. The app-level sequences of tables D
//! are in `host/display_tests.rs`.

use super::*;

const PLAY: Option<&str> = Some("Play pending");
const STOP: Option<&str> = Some("Stop pending");

#[test]
fn shown_is_the_message_above_the_state_else_the_state_else_the_message() {
    let mut line = StatusLine::default();
    assert_eq!(line.shown(), "");
    assert_eq!(line.shows(), Shows::Nothing);
    line.set("F");
    assert_eq!((line.shown(), line.shows()), ("F", Shows::Note));
    line.transition(PLAY, None);
    assert_eq!(line.shown(), "F", "a new state over a Note keeps revision 0: the Note stays on top");
    line.clear();
    assert_eq!((line.shown(), line.shows()), ("Play pending", Shows::State));
    line.set("G");
    assert_eq!(line.shown(), "G", "a newer message is above the state");
}

#[test]
fn rule_1_a_new_state_takes_a_fresh_revision_unless_a_note_shows() {
    let mut line = StatusLine::default();
    line.transition(PLAY, None);
    line.set("F");
    line.transition(STOP, None);
    assert_eq!(line.shown(), "F", "over a Note the new state keeps the old state's revision");
    line.clear();
    line.transition(PLAY, None);
    line.set("H");
    line.clear();
    line.transition(STOP, None);
    assert_eq!(line.shown(), "Stop pending", "over a state or nothing the new state takes a fresh revision");
}

#[test]
fn rule_2_an_outcome_is_written_only_over_a_state_or_nothing_with_no_state_after() {
    let mut line = StatusLine::default();
    line.transition(PLAY, None);
    line.transition(None, Some(Outcome::Playing));
    assert_eq!((line.shown(), line.shows()), ("Playing", Shows::Outcome));
    let mut noted = StatusLine::default();
    noted.transition(PLAY, None);
    noted.set("F");
    noted.transition(None, Some(Outcome::Playing));
    assert_eq!(noted.shown(), "F", "the line showed a Note: no outcome");
    let mut live = StatusLine::default();
    live.transition(STOP, None);
    live.transition(Some("All MIDI notes off pending"), Some(Outcome::Stopped));
    assert_eq!(live.shown(), "All MIDI notes off pending", "a state still live: no outcome");
    let mut quiet = StatusLine::default();
    quiet.transition(None, Some(Outcome::AllNotesOff));
    assert_eq!(quiet.shown(), "All MIDI notes off", "the line showed nothing");
}

#[test]
fn rule_3_a_transition_without_an_outcome_clears_an_outcome_but_not_a_note() {
    let mut line = StatusLine::default();
    line.transition(None, Some(Outcome::Playing));
    line.transition(STOP, None);
    assert_eq!(line.shown(), "Stop pending");
    line.transition(None, None);
    assert_eq!(line.shown(), "", "\"Playing\" cannot reappear after the state goes");
    line.set("F");
    line.transition(None, None);
    assert_eq!(line.shown(), "F", "a Note is not cleared");
}

#[test]
fn set_takes_a_revision_only_for_a_different_text_and_say_again_always() {
    let mut line = StatusLine::default();
    line.set("F");
    let rev = line.message_rev();
    line.set("F");
    assert_eq!(line.message_rev(), rev, "the same text shown: nothing new");
    line.say_again("F");
    assert_eq!(line.message_rev(), rev + 1);
    // A hidden message: "Playing" stays as the Outcome under a live state (rule 2 writes no
    // outcome over an Outcome, and a transition with an outcome does not clear one).
    let mut hidden = StatusLine::default();
    hidden.transition(None, Some(Outcome::Playing));
    hidden.transition(STOP, Some(Outcome::AllNotesOff));
    assert_eq!(hidden.shown(), "Stop pending");
    assert_eq!(hidden.message().map(|m| (m.text.as_str(), m.kind)), Some(("Playing", MessageKind::Outcome)), "the hidden Outcome");
    let rev = hidden.message_rev();
    hidden.set("Playing");
    assert_eq!((hidden.shown(), hidden.shows()), ("Playing", Shows::Note), "equal to the hidden message, not to the line: said as a Note");
    assert_eq!(hidden.message_rev(), rev + 1, "with a fresh message revision");
}

/// The message revision moves only with message writes: a state change leaves it (the plug-in
/// browser's comparison, tables E, relies on this; its own test is in `host/display_tests.rs`).
#[test]
fn the_message_revision_moves_only_with_message_writes() {
    let mut line = StatusLine::default();
    line.transition(PLAY, None);
    let before = line.message_rev();
    line.transition(STOP, None);
    line.transition(None, None);
    assert_eq!(line.message_rev(), before, "states only: the browser says what it added");
    line.set("The last device slot is in use");
    assert_ne!(line.message_rev(), before, "the call said something: kept");
}

#[test]
fn last_text_is_the_last_message_written_and_survives_clearing() {
    let mut line = StatusLine::default();
    line.set("Cannot record: no audio input device");
    line.transition(PLAY, None);
    assert_eq!(line.last_text(), "Cannot record: no audio input device");
    line.clear();
    assert_eq!(line.last_text(), "Cannot record: no audio input device");
}

/// #954: the kept sentence is read before the message or the state, once, and is no part of them:
/// what a writer compares or returns stays its own text, and the arbitration sees no Note in it.
#[test]
fn what_is_kept_for_the_recording_is_read_before_the_line_and_is_no_part_of_it() {
    let mut line = StatusLine::default();
    line.say_for_the_recording("Not placed.".into());
    assert_eq!((line.line().as_ref(), line.shown()), ("Not placed.", "Not placed."), "said once");
    line.set("F");
    assert_eq!((line.line().as_ref(), line.shown(), line.last_text()), ("Not placed. F", "F", "F".to_string()));
    line.clear();
    assert_eq!((line.line().as_ref(), line.shows()), ("Not placed.", Shows::Nothing));
    line.transition(STOP, None);
    assert_eq!((line.line().as_ref(), line.shows()), ("Not placed. Stop pending", Shows::State));
    line.recording_ended();
    assert_eq!(line.line(), "Stop pending");
    line.transition(None, Some(Outcome::Stopped));
    assert_eq!(line.line(), "Stopped", "the next line is the transport's own");
}

/// What ended the last recording is read first until the transport is used: neither another message, nor
/// a new recording's own end, nor a transition takes it away.
#[test]
fn what_is_kept_until_the_transport_is_used_outlives_every_other_line() {
    let mut line = StatusLine::default();
    line.keep_until_used("It restarted.".to_string());
    assert_eq!((line.line().as_ref(), line.until_used()), ("It restarted.", Some("It restarted.")), "said once");
    line.recording_ended();
    line.transition(PLAY, None);
    line.set("F");
    assert_eq!(line.line(), "It restarted. F");
    line.say_for_the_recording("G.".to_string());
    assert_eq!(line.line(), "It restarted. G.");
    line.used();
    line.set("F");
    assert_eq!((line.line().as_ref(), line.until_used()), ("G. F", None), "only its own sentence is dropped");
}
