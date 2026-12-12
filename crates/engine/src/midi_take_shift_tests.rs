//! ADR 0073 rule 3.5 at the unit level (step S1): MIDI events placed at `o - s` with what is kept,
//! dropped or a pickup decided on `o` unshifted. The shifts are injected here only; every pass
//! records with shift 0 until activation.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::take_placement::TrackShift;

const T: TrackId = TrackId(1);

// The default session: 120 bpm at 48 kHz, so a tick is 25 samples (a quarter, 24,000, is 960).
fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOff { pitch, velocity: 0 })
}
/// [`build_takes`] with no session and each track's shift, as [`build_laps`] returns it.
fn build_shifted(
    tempo: &TempoMap,
    sr: SampleRate,
    events: &[RecEvent],
    cut: &Cut,
    wrap: Option<Range>,
    end: Samples,
    shifts: Shifts<'_>,
) -> (Vec<Built>, i64) {
    let (built, merged, _) = build_takes(tempo, sr, events, cut, wrap, end, None, shifts);
    (built.into_iter().map(|(b, _)| b).collect(), merged)
}
fn tempo() -> (TempoMap, SampleRate) {
    let s = transit_model::Session::default();
    (s.tempo.clone(), s.sample_rate)
}
fn cut(start: Samples, stop: Samples, count_in: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(count_in) }
}
fn build_with(events: &[RecEvent], cut: &Cut, wrap: Option<Range>, shift: Samples) -> Vec<Built> {
    let (tempo, sr) = tempo();
    let shifts = [TrackShift { track: T, shift }];
    build_shifted(&tempo, sr, events, cut, wrap, events_end(events, cut.stop), Shifts(&shifts)).0
}
fn notes(b: &Built) -> Vec<(u8, i64, i64)> {
    b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()
}

/// The record's example: with a shift of 2,400, a note at `o` = 1,400 is placed at -1,000, before
/// the clip's start: kept as hidden lead, never dropped; the clip starts at the latch and a later
/// note lands 2,400 early. Negative control: classifying on `o - s` (the bounds on placed
/// offsets: `taken` over the shifted events) drops the note at 1,400.
#[test]
fn an_event_inside_the_shift_is_kept_as_hidden_lead() {
    let events = [on(1_400, 60), off(1_900, 60), on(10_000, 64), off(12_000, 64)];
    let built = build_with(&events, &cut(96_000, 48_000, 0), None, 2_400);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(96_000, 96_000 + 48_000 - 2_400), "from the latch to Stop where heard");
    // -1,000 samples is -40 ticks, 500 samples 20 ticks; 7,600 is tick 304, 2,000 is 80 ticks.
    assert_eq!(notes(&built[0]), vec![(60, -40, 20), (64, 304, 80)]);
}

/// A note played across the latch inside the shift starts hidden and sounds from the clip's
/// start, as a note held across a start trim does; a controller inside the shift is hidden at its
/// placed tick. Negative control: dropping the hidden notes (`hidden` without note pairing) loses
/// pitch 62.
#[test]
fn a_note_held_from_inside_the_shift_across_the_latch_is_kept() {
    let cc = ev(2_000, Msg::Cc { cc: 1, value: 50 });
    let events = [on(1_400, 62), cc, off(4_400, 62)];
    let built = build_with(&events, &cut(96_000, 48_000, 0), None, 2_400);
    assert_eq!(notes(&built[0]), vec![(62, -40, 120)], "from -1,000 to 2,000 since the latch");
    let ctrls: Vec<i64> = built[0].sequence.ctrls.iter().map(|c| c.tick).collect();
    assert_eq!(ctrls, vec![-16], "the controller at -400 samples, hidden");
}

/// With a pickup the first stretch opens to the count-in start where it is placed, and the events
/// inside the shift are visible: a pickup at `o` = -100 lands 2,400 earlier. Negative control:
/// the lead left at the unshifted count-in start puts the clip's start 2,400 late.
#[test]
fn a_pickup_opens_the_clip_to_the_count_in_start_where_heard() {
    let events = [on(-100, 60), off(500, 60), on(1_000, 64), off(2_000, 64)];
    let built = build_with(&events, &cut(96_000, 24_000, 24_000), None, 2_400);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range.start, 96_000 - 24_000 - 2_400);
    // Ticks from the clip's start at 69,600: the pickup at 93,500 (956 ticks), the next at 94,600.
    assert_eq!(notes(&built[0]), vec![(60, 956, 24), (64, 1_000, 40)]);
}

/// Laps where heard: a loop recording of 48,000-sample laps; a note played 1,000 after the second
/// lap's start in device time is heard 2,400 earlier, in the first lap, near its end. Negative
/// control: shift 0 puts it in the second lap at 1,000.
#[test]
fn midi_laps_are_cut_where_heard() {
    let c = Cut { pass: Some(48_000), ..cut(96_000, 0, 0) };
    let events = [on(49_000, 60), off(49_200, 60)];
    let shifted = build_with(&events, &c, None, 2_400);
    assert_eq!(shifted.iter().map(|b| b.pass).collect::<Vec<_>>(), vec![0]);
    assert_eq!(notes(&shifted[0]), vec![(60, 46_600 / 25, 8)]);
    let today = build_with(&events, &c, None, 0);
    assert_eq!(today.iter().map(|b| (b.pass, notes(b))).collect::<Vec<_>>(), vec![(1, vec![(60, 40, 8)])]);
}

/// A shift of 0, written in the header or not, builds exactly what the base (b28e7d87, before S1)
/// built, pinned as literals the base printed for these four passes (its `build_wrapping`, run on a
/// `git archive` copy): a count-in pickup, a hidden count-in controller, a punch and a wrapped
/// pass. Negative control: `before` clamping its sample to the clip's start puts the hidden
/// count-in controller at tick -1, not the base's -12.
#[test]
fn a_written_zero_shift_builds_as_the_base() {
    let (tempo, sr) = tempo();
    let cc = ev(-300, Msg::Cc { cc: 64, value: 127 });
    let passes = [
        (vec![on(-100, 60), off(500, 60), on(30_000, 62), off(31_000, 62)], cut(96_000, 48_000, 24_000), None),
        (vec![cc, on(1_000, 60), off(2_000, 60)], cut(96_000, 48_000, 24_000), None),
        (
            vec![on(-50, 60), on(10_000, 61), off(20_000, 61), off(30_000, 60)],
            Cut { punch: Some(Range::new(100_000, 130_000)), ..cut(96_000, 48_000, 0) },
            None,
        ),
        (vec![on(40_000, 60), off(60_000, 60), on(100_000, 62)], cut(72_000, 120_000, 0), Some(Range::new(48_000, 96_000))),
    ];
    type Seen = (usize, i64, i64, Vec<(u8, i64, i64)>, Vec<(i64, i32)>);
    // The base's output, pass by pass: (lap, range start, range end, notes, controllers).
    let base: [Vec<Seen>; 4] = [
        vec![(0, 72_000, 144_000, vec![(60, 956, 24), (62, 2_160, 40)], vec![])],
        vec![(0, 96_000, 144_000, vec![(60, 40, 40)], vec![(-12, 127)])],
        vec![(0, 100_000, 130_000, vec![(61, 240, 400)], vec![])],
        vec![(1, 48_000, 96_000, vec![(60, 640, 800)], vec![]), (2, 48_000, 96_000, vec![(62, 1_120, 800)], vec![])],
    ];
    let seen = |built: Vec<Built>| -> Vec<Seen> {
        built
            .into_iter()
            .map(|b| {
                let notes = b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
                let ctrls = b.sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect();
                (b.pass, b.range.start, b.range.end, notes, ctrls)
            })
            .collect()
    };
    for ((events, c, wrap), want) in passes.into_iter().zip(base) {
        let end = events_end(&events, c.stop);
        let written = [TrackShift { track: T, shift: 0 }];
        assert_eq!(seen(build_shifted(&tempo, sr, &events, &c, wrap, end, Shifts(&written)).0), want, "written zero {c:?}");
        assert_eq!(seen(build_shifted(&tempo, sr, &events, &c, wrap, end, Shifts::default()).0), want, "no shifts {c:?}");
    }
}
