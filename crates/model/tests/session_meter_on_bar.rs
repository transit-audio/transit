//! A session file's meter change off the bar line moves to the bar line at or before it on load (issue #877).

use transit_model::Session;
use transit_model::time::{MeterEvent, TempoMap};

#[test]
fn sanitize_moves_a_meter_change_off_the_bar_line_to_the_bar_at_or_before() {
    // 3/4 at tick 5760: beat 3 of bar 2 of a 4/4 session, where bar 2 starts at 3840.
    let tempo: TempoMap = serde_json::from_str(
        r#"{"tempos":[{"tick":0,"bpm":120.0}],"meters":[{"tick":0,"numerator":4,"denominator":4},{"tick":5760,"numerator":3,"denominator":4}]}"#,
    )
    .unwrap();
    let mut session = Session { tempo, ..Session::default() };
    session.sanitize();
    let expected = [MeterEvent { tick: 0, numerator: 4, denominator: 4 }, MeterEvent { tick: 3840, numerator: 3, denominator: 4 }];
    assert_eq!(session.tempo.meters(), expected);
    assert_eq!(session.load_notes, ["the 3/4 meter change at tick 5760 moved to the bar line at tick 3840"]);
}
