//! The pass's boundary in the MIDI take builder (#808): every event the capture admitted belongs to
//! the take, the last sample of the pass included, in unlooped and looped passes alike.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_time::TICKS_PER_QUARTER;

const T: TrackId = TrackId(1);

fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOff { pitch, velocity: 0 })
}
fn cc(offset: Samples, value: u8) -> RecEvent {
    ev(offset, Msg::Cc { cc: 1, value })
}
/// The default session's tempo map: 120 bpm, 48 kHz, 25 samples a tick.
fn tempo() -> (TempoMap, SampleRate) {
    let s = transit_model::Session::default();
    (s.tempo.clone(), s.sample_rate)
}
/// An unlooped pass latched at `start`, Stop `stop` samples after the latch, no count-in.
fn cut(start: Samples, stop: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(0) }
}
/// Every note of `b` as (pitch, start tick, length) and every controller as (tick, value).
#[allow(clippy::type_complexity)]
fn content(b: &Built) -> (Vec<(u8, i64, i64)>, Vec<(i64, i32)>) {
    (b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect(), b.sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect())
}

/// A live event stamped 64 samples past the consumed endpoint (its lookahead): Stop at 47,936,
/// the last event at 48,000, the last sample of the pass.
const STOP: Samples = 47_936;
const LAST: Samples = 48_000;

#[test]
fn a_note_on_at_the_last_sample_of_a_pass_gets_a_clip_and_a_positive_length() {
    let (tempo, sr) = tempo();
    for stop in [STOP, LAST] {
        let built = build(&tempo, sr, &[on(LAST, 60)], &cut(0, stop));
        assert_eq!(built.len(), 1, "stop {stop}");
        assert_eq!(built[0].range, Range::new(0, LAST + 1), "the clip holds its last sample, stop {stop}");
        // Held at the end of the pass, it ends there: one sample, a tick at least.
        assert_eq!(content(&built[0]).0, vec![(60, 2 * TICKS_PER_QUARTER, 1)], "stop {stop}");
    }
}

#[test]
fn a_note_on_and_its_release_both_at_the_last_sample_make_one_note() {
    let (tempo, sr) = tempo();
    let built = build(&tempo, sr, &[on(1_000, 50), off(2_000, 50), on(LAST, 60), off(LAST, 60)], &cut(0, STOP));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, LAST + 1));
    assert_eq!(content(&built[0]).0, vec![(50, 40, 40), (60, 2 * TICKS_PER_QUARTER, 1)]);
    assert_eq!(built[0].sequence.notes[1].release_velocity, 64);
}

#[test]
fn a_controller_or_pitch_bend_at_the_last_sample_is_kept() {
    let (tempo, sr) = tempo();
    for msg in [Msg::Cc { cc: 1, value: 64 }, Msg::PitchBend { value: 8192 + 100 }, Msg::ChannelPressure { value: 9 }] {
        let built = build(&tempo, sr, &[ev(LAST, msg)], &cut(0, STOP));
        assert_eq!(built.len(), 1, "{msg:?}");
        assert_eq!(built[0].range, Range::new(0, LAST + 1), "{msg:?}");
        assert_eq!(built[0].sequence.ctrls.len(), 1, "{msg:?}");
        assert_eq!(built[0].sequence.ctrls[0].tick, 2 * TICKS_PER_QUARTER, "{msg:?}");
    }
}

/// A tempo change at bar 2 (90 bpm from tick 3,840): the last event sits one tick past it, on the
/// sample the tempo map gives that tick, and keeps that tick.
#[test]
fn the_last_sample_on_a_tempo_map_tick_boundary_is_kept_at_its_tick() {
    let (mut tempo, sr) = tempo();
    tempo.set_tempo(3_840, 90.0).unwrap();
    let tick = 3_841;
    let last = tempo.tick_to_samples(tick, sr);
    assert_eq!(tempo.samples_to_ticks(last, sr), tick);
    let events = [on(0, 48), off(100, 48), on(last, 60), cc(last, 7)];
    let built = build(&tempo, sr, &events, &cut(0, last - 64));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, last + 1));
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(48, 0), (60, tick)]);
    assert!(notes[1].2 >= 1, "{notes:?}");
    assert_eq!(ctrls, vec![(tick, 7)]);
}

/// A record start in the pre-count zone (the latch at -24,000, a one-beat count-in with a pickup):
/// the clip opens at the count-in start, before bar 1, and still holds its last sample.
#[test]
fn the_last_sample_of_a_pass_started_in_the_pre_count_zone_is_kept() {
    let (tempo, sr) = tempo();
    let c = Cut { count_in: Some(24_000), ..cut(-24_000, 29_936) };
    let events = [on(-12_000, 59), off(-6_000, 59), on(30_000, 60), cc(30_000, 5)];
    let built = build(&tempo, sr, &events, &c);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(-48_000, -24_000 + 30_001));
    let base = tempo.samples_to_ticks(-48_000, sr);
    let at = tempo.samples_to_ticks(-24_000 + 30_000, sr) - base;
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes, vec![(59, tempo.samples_to_ticks(-36_000, sr) - base, 240), (60, at, 1)]);
    assert_eq!(ctrls, vec![(at, 5)]);
}

/// Loop recording in two-beat laps from 96,000 and the same loop as transport wraps: an event on a
/// lap's last sample is that lap's, an event on the next sample opens the next lap, and an event on
/// the final lap's last sample is that lap's. Each appears once.
#[test]
fn a_laps_last_sample_belongs_to_that_lap_and_the_next_sample_to_the_next() {
    let (tempo, sr) = tempo();
    let lap = Range::new(96_000, 144_000);
    let events = [on(47_999, 60), cc(47_999, 1), on(48_000, 62), off(48_010, 62), cc(48_000, 2), on(95_999, 64), cc(95_999, 3)];
    for pass in [Some(48_000), None] {
        let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: Some(0) };
        let built = build_wrapping(&tempo, sr, &events, &c, Some(lap));
        assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, lap), (1, lap)], "{pass:?}");
        let end = tempo.samples_to_ticks(lap.end - 1, sr) - tempo.samples_to_ticks(lap.start, sr);
        let (first, first_ctrls) = content(&built[0]);
        assert_eq!(first, vec![(60, end, 1)], "{pass:?}");
        assert_eq!(first_ctrls, vec![(end, 1)], "{pass:?}");
        // The note held at the first lap's end resumes at zero in the next lap, as any held note.
        let (second, second_ctrls) = content(&built[1]);
        assert_eq!(second, vec![(60, 0, 2 * TICKS_PER_QUARTER), (62, 0, 1), (64, end, 1)], "{pass:?}");
        assert_eq!(second_ctrls, vec![(0, 2), (end, 3)], "{pass:?}");
    }
}
