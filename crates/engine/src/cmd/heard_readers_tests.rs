//! The engine's commands that act at the playhead while playing read the drawn playhead, the heard
//! position the host publishes (ADR 0072 section 3), and the render position when there is none.
//! Base: `TransportStatus` has no heard position; each test's negative control is its command
//! reading `e.transport.position` again (then the "heard" assertions fail by the 5,000 samples
//! the render position leads).

use crate::{Engine, TransportStatus};
use serde_json::json;
use transit_time::Range;

/// Playing, the render position 5,000 samples ahead of the heard one (compensation plus output
/// delay), with no selection.
fn playing(heard: Option<i64>) -> Engine {
    let mut e = Engine::default();
    e.session_mut().edit.selection = Range::default();
    e.transport = TransportStatus { playing: true, position: 101_000, heard, ..TransportStatus::default() };
    e
}

#[test]
fn rewind_and_fast_forward_move_from_the_heard_position() {
    let mut e = playing(Some(96_000));
    let second = e.session().sample_rate.samples(1.0);
    assert_eq!(e.execute("transport.fast_forward", &json!({})).unwrap()["at"], json!(96_000 + second));
    assert_eq!(e.execute("transport.rewind", &json!({})).unwrap()["at"], json!(96_000 - second));
    // No heard record (the simulated transport): the render position, as before.
    let mut e = playing(None);
    assert_eq!(e.execute("transport.fast_forward", &json!({})).unwrap()["at"], json!(101_000 + second));
}

#[test]
fn a_marker_added_while_playing_lands_at_the_heard_position() {
    let mut e = playing(Some(96_000));
    e.execute("markers.add", &json!({})).unwrap();
    let m = e.session().markers.last().unwrap();
    assert_eq!((m.start, m.end), (96_000, 96_000), "under the drawn playhead");
    let mut e = playing(None);
    e.execute("markers.add", &json!({})).unwrap();
    assert_eq!(e.session().markers.last().unwrap().start, 101_000);
}

#[test]
fn cycle_on_while_playing_makes_its_region_at_the_heard_position() {
    // The bar the drawn playhead is in, not the bar the render position has reached: the heard
    // position is 2,000 samples before bar 3 (a sample within a tick of the bar line reads as the
    // next bar: positions round to the nearest tick), the render position is in bar 3.
    let mut e = playing(None);
    let (tempo, sr) = (e.session().tempo.clone(), e.session().sample_rate);
    let bar = |n: i64| tempo.tick_to_samples(tempo.bar_start_tick(n), sr);
    e.transport = TransportStatus { playing: true, position: bar(3) + 2_000, heard: Some(bar(3) - 2_000), ..TransportStatus::default() };
    e.execute("options.loop_playback", &json!({"value": true})).unwrap();
    assert_eq!(e.session().edit.loop_range, Range::new(bar(2), bar(6)), "four bars from the bar the playhead is drawn in");
}
