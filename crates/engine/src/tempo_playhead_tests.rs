//! ADR 0066 rule 1.9: a tempo edit while stopped keeps the stopped playhead on its beat.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::Engine;
use serde_json::json;
use transit_time::TICKS_PER_QUARTER as Q;

/// The stopped playhead's tick under the session's map.
fn tick(e: &Engine) -> f64 {
    let s = e.session();
    s.tempo.samples_to_ticks_f(s.edit.playhead, s.sample_rate)
}

#[test]
fn a_tempo_edit_while_stopped_keeps_the_stopped_playhead_on_its_beat() {
    let mut e = Engine::default();
    let sr = e.session().sample_rate;
    // Bar 3 beat 1 at 120 BPM (the default map).
    let bar3 = e.session().tempo.tick_to_samples(8 * Q, sr);
    e.execute("transport.locate", &json!({"at": bar3})).unwrap();
    assert_eq!(e.session().edit.playhead, bar3);
    e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
    assert_eq!(e.session().edit.playhead, 2 * bar3, "bar 3 beat 1 at 60 BPM lies twice as far in samples");
    assert!((tick(&e) - (8 * Q) as f64).abs() < 1e-6, "the playhead is still on bar 3 beat 1");
    // A merged gesture of many steps converts from its start each step: no drift.
    for step in 0..200 {
        let bpm = 60.0 + f64::from(step) * 0.7;
        e.execute_merged("event.tempo", &json!({"bpm": bpm}), "tempo-wheel").unwrap();
    }
    e.end_merge();
    let s = e.session();
    assert_eq!(s.edit.playhead, s.tempo.tick_to_samples(8 * Q, sr), "the gesture's end keeps bar 3 beat 1 to the sample");
    // Undo and redo return it to the same beat under each map.
    assert!(e.undo(), "one undo step");
    assert_eq!(e.session().edit.playhead, 2 * bar3);
    assert!(e.redo(), "one redo step");
    let s = e.session();
    assert_eq!(s.edit.playhead, s.tempo.tick_to_samples(8 * Q, sr));
}

#[test]
fn a_tempo_edit_after_the_stopped_playhead_does_not_move_it() {
    let mut e = Engine::default();
    let sr = e.session().sample_rate;
    let bar3 = e.session().tempo.tick_to_samples(8 * Q, sr);
    e.execute("transport.locate", &json!({"at": bar3})).unwrap();
    let bar5 = e.session().tempo.tick_to_samples(16 * Q, sr);
    e.execute("event.tempo", &json!({"bpm": 90.0, "at": bar5})).unwrap();
    assert_eq!(e.session().edit.playhead, bar3);
}
