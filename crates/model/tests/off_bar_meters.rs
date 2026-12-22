//! A session file with a meter change that is not on a bar line (#877): what loads, what the
//! musician is told, and what the loaded session is compared with.

use serde_json::{Value, json};
use transit_model::Session;

/// The text of a session file whose meter changes are `meters`, each (tick, numerator, denominator).
fn file(meters: &[(i64, u32, u32)]) -> String {
    let mut v: Value = serde_json::from_str(&Session::default().to_json().unwrap()).unwrap();
    v["tempo"]["meters"] = meters.iter().map(|(t, n, d)| json!({"tick": t, "numerator": n, "denominator": d})).collect();
    v.to_string()
}

fn meters(s: &Session) -> Vec<(i64, u32, u32)> {
    s.tempo.meters().iter().map(|m| (m.tick, m.numerator, m.denominator)).collect()
}

/// What a load of `written` says: every change by its tick, one note each, and the note shown.
fn notes(written: &[(i64, u32, u32)]) -> (Vec<String>, String) {
    let mut said = Session::from_json(&file(written)).unwrap().load_notes;
    let shown = said.pop().unwrap();
    (said, shown)
}

/// The note shown of a load that corrected `n` changes: it first says how many and where they all are.
fn led(n: usize, all: &str) -> String {
    format!("{n} meter changes corrected; the log lists every one. {all}")
}

const WHY: &str = "A meter change starts on a bar line, and each bar line holds one.";

#[test]
fn a_moved_change_is_named_with_where_it_was_and_where_it_went() {
    let (every, shown) = notes(&[(0, 4, 4), (4800, 3, 4)]);
    assert_eq!(every, ["the 3/4 meter change at tick 4800 moved to the bar line at tick 3840"]);
    assert_eq!(shown, format!("Meter change moved to a bar line: 3/4 from bar 2, beat 2 to the start of bar 2. {WHY}"));
    // Between two beats, the tick is said too. A 6/8 bar has six beats.
    assert_eq!(
        notes(&[(0, 6, 8), (2880 + 4 * 480 + 30, 7, 8)]).1,
        format!("Meter change moved to a bar line: 7/8 from bar 2, beat 5, tick 30 to the start of bar 2. {WHY}")
    );
    // The bars are the loaded session's: 5/4 is judged by the 3/4 that now starts bar 2.
    let (every, shown) = notes(&[(0, 4, 4), (4800, 3, 4), (7680, 5, 4)]);
    assert_eq!(
        every,
        [
            "the 3/4 meter change at tick 4800 moved to the bar line at tick 3840",
            "the 5/4 meter change at tick 7680 moved to the bar line at tick 6720"
        ]
    );
    assert_eq!(
        shown,
        led(
            2,
            &format!(
                "Meter changes moved to bar lines (2): 3/4 from bar 2, beat 2 to the start of bar 2; 5/4 from bar 3, beat 2 to the start of bar 3. {WHY}"
            )
        )
    );
}

#[test]
fn a_change_not_applied_is_named_with_the_one_that_stays() {
    let (every, shown) = notes(&[(0, 4, 4), (1920, 3, 4)]);
    assert_eq!(every, ["the 3/4 meter change at tick 1920 collides with the meter change at tick 0 and was dropped"]);
    assert_eq!(shown, format!("Meter change not applied: 3/4 at bar 1, beat 3 (4/4 stays at the start of bar 1). {WHY}"));
    // What was lost is shown before what was moved.
    let (every, shown) = notes(&[(0, 4, 4), (4800, 3, 4), (5760, 5, 4)]);
    assert_eq!(
        every,
        [
            "the 3/4 meter change at tick 4800 moved to the bar line at tick 3840",
            "the 5/4 meter change at tick 5760 collides with the meter change at tick 3840 and was dropped"
        ]
    );
    assert_eq!(
        shown,
        led(
            2,
            &format!(
                "Meter change not applied: 5/4 at bar 2, beat 3 (3/4 stays at the start of bar 2). \
                 Meter change moved to a bar line: 3/4 from bar 2, beat 2 to the start of bar 2. {WHY}"
            )
        )
    );
}

/// Two changes written at one tick, on a bar line: the second is lost, and said to be.
#[test]
fn a_second_change_at_one_tick_is_named_with_the_one_that_stays() {
    let (every, shown) = notes(&[(0, 4, 4), (3840, 3, 4), (3840, 5, 4)]);
    assert_eq!(every, ["the 5/4 meter change at tick 3840 collides with the meter change at tick 3840 and was dropped"]);
    assert_eq!(shown, format!("Meter change not applied: 5/4 at bar 2, beat 1 (3/4 stays at the start of bar 2). {WHY}"));
}

/// Few enough of each outcome to be named, but a long line together: what was moved can be cut off
/// after what was not applied, so the count and the log come first.
#[test]
fn three_of_each_outcome_say_first_that_there_are_six() {
    let mut written = vec![(0, 4, 4)];
    for i in 1..=3 {
        written.extend([(i * 7680 + 960, 4, 4), (i * 7680 + 1920, 3, 4)]);
    }
    assert_eq!(
        notes(&written).1,
        led(
            6,
            &format!(
                "Meter changes not applied (3): 3/4 at bar 3, beat 3 (4/4 stays at the start of bar 3); \
                 3/4 at bar 5, beat 3 (4/4 stays at the start of bar 5); 3/4 at bar 7, beat 3 (4/4 stays at the start of bar 7). \
                 Meter changes moved to bar lines (3): 4/4 from bar 3, beat 2 to the start of bar 3; \
                 4/4 from bar 5, beat 2 to the start of bar 5; 4/4 from bar 7, beat 2 to the start of bar 7. {WHY}"
            )
        )
    );
}

#[test]
fn many_changes_are_shown_as_their_count_and_two_of_each_after_the_full_list() {
    // Ten moved, one at beat 2 of each second bar; five not applied.
    let mut written = vec![(0, 4, 4)];
    for i in 1..=10 {
        written.push((i * 7680 + 960, 4, 4));
        if i % 2 == 0 {
            written.push((i * 7680 + 1920, 3, 4));
        }
    }
    let (every, shown) = notes(&written);
    assert_eq!(every.len(), 15, "{every:?}");
    assert_eq!(
        shown,
        format!(
            "15 meter changes corrected; the log lists every one. \
             Meter changes not applied (5): 3/4 at bar 5, beat 3 (4/4 stays at the start of bar 5); \
             3/4 at bar 9, beat 3 (4/4 stays at the start of bar 9) and 3 more. \
             Meter changes moved to bar lines (10): 4/4 from bar 3, beat 2 to the start of bar 3; \
             4/4 from bar 5, beat 2 to the start of bar 5 and 8 more. {WHY}"
        )
    );
    for i in 1..=10 {
        let line = i * 7680;
        assert!(every.contains(&format!("the 4/4 meter change at tick {} moved to the bar line at tick {line}", line + 960)), "{every:?}");
        let dropped = format!("the 3/4 meter change at tick {} collides with the meter change at tick {line} and was dropped", line + 1920);
        assert_eq!(every.contains(&dropped), i % 2 == 0, "{every:?}");
    }
}

#[test]
fn a_session_on_its_bar_lines_says_nothing_and_loads_as_saved() {
    let text = file(&[(0, 4, 4), (3840, 3, 4), (6720, 6, 8)]);
    let (s, stored) = Session::from_json_as_saved(&text).unwrap();
    assert_eq!(meters(&s), [(0, 4, 4), (3840, 3, 4), (6720, 6, 8)]);
    assert!(s.load_notes.is_empty(), "{:?}", s.load_notes);
    assert!(stored.is_none());
}

#[test]
fn a_corrected_session_reads_as_changed_and_saves_corrected() {
    let written = [(0, 4, 4), (4800, 3, 4), (5760, 5, 4)];
    let (s, stored) = Session::from_json_as_saved(&file(&written)).unwrap();
    assert_eq!(meters(&s), [(0, 4, 4), (3840, 3, 4)]);
    let stored = stored.expect("the file differs from the loaded session");
    assert_eq!(meters(&stored), written, "the state to compare with is the file's");
    let (again, stored) = Session::from_json_as_saved(&s.to_json().unwrap()).unwrap();
    assert_eq!(meters(&again), [(0, 4, 4), (3840, 3, 4)]);
    assert!(again.load_notes.is_empty() && stored.is_none(), "said once: {:?}", again.load_notes);
}
