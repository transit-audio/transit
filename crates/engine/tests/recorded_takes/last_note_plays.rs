//! #808 (audit A2-F4, ruling N-1): the note captured last in a pass reaches the instrument. A
//! deterministic render (the Macro Oscillator, no device) of the placed take, with a render block
//! boundary on the note-off's sample, equals the render of the same one-tick note in a clip that
//! leaves it well inside, differs from the take without the note (its note-on reaches the
//! instrument) and from the note one tick longer (its note-off reaches it at the next tick).
#![allow(clippy::unwrap_used)]

use serde_json::json;
use transit_engine::Engine;
use transit_engine::io::Recording;
use transit_engine::midi_take::{Msg, RecEvent, place_midi_recording_wrapping};
use transit_midi::{Note, Sequence};
use transit_model::{Clip, TrackId};
use transit_time::Range;

/// The note-off's sample: tick 1,921 at 120 bpm, 48 kHz.
const OFF: i64 = 48_025;

fn instrument() -> (Engine, TrackId) {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "instrument", "name": "Keys", "instrument": "macro_oscillator"})).unwrap();
    (e, TrackId(r["tracks"][0].as_u64().unwrap()))
}

/// Eight 512-frame blocks before the note-off's sample and sixteen after it: a block starts on it.
fn render(e: &Engine) -> Vec<Vec<f32>> {
    transit_mix::render_range(e.session(), Range::new(OFF - 8 * 512, OFF + 16 * 512), 512)
}

/// A take recorded with a lone note-on at 48,000, the consumed Stop 64 behind it (the lookahead's
/// shape), plus an earlier note so the take never renders silent; `with_last` false leaves the last
/// note-on out.
fn recorded(with_last: bool) -> Engine {
    let (mut e, t) = instrument();
    let mut events = vec![
        RecEvent { track: t, channel: 0, offset: 40_000, tempo_shift: 0, msg: Msg::NoteOn { pitch: 48, velocity: 100 } },
        RecEvent { track: t, channel: 0, offset: 41_000, tempo_shift: 0, msg: Msg::NoteOff { pitch: 48, velocity: 0 } },
    ];
    if with_last {
        events.push(RecEvent { track: t, channel: 0, offset: 48_000, tempo_shift: 0, msg: Msg::NoteOn { pitch: 60, velocity: 100 } });
    }
    let plan = Recording { end: Some(48_001), count_in: Some(0), rate: 48_000, ..Recording::new(0) };
    assert_eq!(place_midi_recording_wrapping(&mut e, &plan, &events, 47_936, None).len(), 1);
    e
}

/// The same two notes drawn by hand in a clip two bars long, the last one `ticks` long.
fn drawn(ticks: i64) -> Engine {
    let (mut e, t) = instrument();
    let n = |pitch, start, length| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let seq = Sequence { notes: vec![n(48, 1_600, 40), n(60, 1_920, ticks)].into(), ctrls: Vec::new() };
    let s = e.session_mut();
    let id = s.new_clip_id();
    assert!(transit_engine::edit::place_clip(s, t, Clip::midi(id, "drawn", 0, 192_000, seq)));
    e
}

#[test]
fn the_last_note_of_a_pass_reaches_the_instrument_on_and_off() {
    // The fixture: the one-tick note sounds in the window, and the instrument tells its note-off
    // at the next tick from one a tick later.
    let one = render(&drawn(1));
    assert!(one.iter().flatten().any(|x| x.abs() > 1e-6), "the fixture makes sound");
    assert!(one != render(&drawn(2)), "the instrument tells a note-off at the next tick from one a tick later");
    let take = render(&recorded(true));
    assert!(take != render(&recorded(false)), "the last note-on reaches the instrument");
    assert!(take == one, "the take plays its last note on and off as a one-tick note inside a clip plays it");
}
