//! What plays at a session sample in a looped MIDI clip ([`LoopFrame::content_at`]) against what
//! playback sounds: at every note-on the engine sends, the content is that note's stored tick, on the
//! grid and in ADR 0019's two exceptions, a first pass of no ticks and a cycle too short for the grid.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_midi::{Note, Sequence};
use transit_model::{ChannelFormat, Clip, ClipLoop, TrackKind};
use transit_time::{SampleRate, Samples};

const Q: i64 = transit_time::TICKS_PER_QUARTER;

/// A clip at `start` looping `looping` out to `length`, a note of its own pitch at each of `ticks`.
fn clip(s: &mut Session, start: Samples, length: Samples, looping: ClipLoop, ticks: &[i64]) -> (TrackId, Clip) {
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let mut seq = Sequence::default();
    for (i, tick) in ticks.iter().enumerate() {
        seq.notes.push(Note { pitch: 40 + i as u8, velocity: 100, release_velocity: 64, channel: 0, start: *tick, length: 1 });
    }
    seq.sort();
    let mut c = Clip::midi(s.new_clip_id(), "loop", start, length, seq);
    c.looping = Some(looping);
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c.clone());
    (t, c)
}

/// Every note-on of the clip: its content tick and its repeat's tick against [`LoopFrame`]'s.
/// Returns how many sounded in a repeat.
fn agrees(s: &Session, t: TrackId, c: &Clip, ticks: &[i64], what: &str) -> usize {
    let frame = loop_frame(s, c.start, c.looping.unwrap());
    let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let ons = clip_note_ons(s, t, c.start - 1_000, c.length as usize + 1_000);
    let mut repeats = 0;
    for (at, pitch) in &ons {
        let stored = ticks[usize::from(*pitch) - 40];
        let (k, tick) = frame.content_at(s, *at);
        assert_eq!(tick, stored, "{what}: key {pitch} at sample {at}, repeat {k}");
        if k > 0 {
            repeats += 1;
            assert!(frame.repeats(s, stored), "{what}: {stored} is in the cycle");
            assert_eq!(frame.repeat_tick(s, stored, k), s.tempo.samples_to_ticks(*at, s.sample_rate) - base, "{what}: repeat {k} of {stored}");
        }
    }
    repeats
}

#[test]
fn the_content_at_every_note_on_is_the_note_that_sounds() {
    for (hz, bpm, change) in [(48_000, 120.0, None), (44_100, 102.5, None), (48_000, 93.7, None), (44_100, 127.3, Some((7 * Q, 171.0)))] {
        let mut s = Session { sample_rate: SampleRate::new(hz).unwrap(), ..Session::default() };
        s.tempo.set_tempo(0, bpm).unwrap();
        if let Some((tick, bpm)) = change {
            s.tempo.set_tempo(tick, bpm).unwrap();
        }
        let sr = s.sample_rate;
        // The start on a tick and between two; a lead-in before the loop.
        for start in [0, s.tempo.tick_to_samples(4 * Q, sr), s.tempo.tick_to_samples(4 * Q, sr) + 9] {
            let ticks = [0, Q / 2, Q, 2 * Q + 1, 4 * Q - 1];
            let looping = ClipLoop { start: s.tempo.tick_to_samples(Q, sr), end: s.tempo.tick_to_samples(4 * Q, sr) };
            let (t, c) = clip(&mut s, start, 40 * looping.end, looping, &ticks);
            let n = agrees(&s, t, &c, &ticks, &format!("{hz} Hz {bpm} BPM from {start}"));
            assert!(n > 100, "{n} repeats");
        }
    }
}

/// `{-103,258, 1}`, a split on a bar line at 44.1 kHz and 102.5 BPM: the loop's end rounds to the
/// clip's first tick, and the clip is in its first repeat from its first sample.
#[test]
fn with_no_first_pass_the_first_repeat_begins_at_the_clip_start() {
    let mut s = Session { sample_rate: SampleRate::new(44_100).unwrap(), ..Session::default() };
    s.tempo.set_tempo(0, 102.5).unwrap();
    let start = s.tempo.tick_to_samples(8 * Q, s.sample_rate);
    let ticks = [-4 * Q, -2 * Q, -1];
    let looping = ClipLoop { start: -103_258, end: 1 };
    let (t, c) = clip(&mut s, start, 8 * 103_259, looping, &ticks);
    let frame = loop_frame(&s, c.start, looping);
    assert_eq!(frame.cycle_ticks(&s), (-4 * Q, 0));
    assert_eq!(frame.content_at(&s, c.start), (1, -4 * Q));
    assert!(agrees(&s, t, &c, &ticks, "no first pass") >= 23);
    // A start up to half a tick before its tick: still the first repeat, never a first pass there is
    // none of.
    for early in 1..=3 {
        let start = start - early;
        let frame = loop_frame(&s, start, looping);
        assert_eq!(frame.cycle_ticks(&s), (-4 * Q, 0));
        assert_eq!(frame.content_at(&s, start), (1, -4 * Q), "{early} samples before the tick");
    }
}

/// Cycles whose edges round to under 64 samples repeat by samples: a tick count of cycles drifts
/// from what sounds with every repeat, and the edges' ticks do not name the notes the cycle holds.
#[test]
fn a_cycle_off_the_grid_repeats_by_samples() {
    // 25 samples a tick: 64 samples, two ticks by their edges, three notes inside.
    let mut s = Session::default();
    s.tempo.set_tempo(0, 120.0).unwrap();
    let ticks = [0, 1, 2, 3];
    let looping = ClipLoop { start: 13, end: 77 };
    let (t, c) = clip(&mut s, 96_000, 50_000, looping, &ticks);
    let frame = loop_frame(&s, c.start, looping);
    assert_eq!((frame.origin, frame.range, frame.cycle_ticks(&s)), (96_000, looping, (1, 3)));
    assert_eq!([0, 1, 2, 3].map(|tick| frame.repeats(&s, tick)), [false, true, true, true]);
    assert!(agrees(&s, t, &c, &ticks, "64 samples") > 2_000);
    assert_eq!(frame.content_at(&s, 96_000 + 76).0, 0);
    assert_eq!(frame.content_at(&s, 96_000 + 77).0, 1);
    assert_eq!(frame.content_at(&s, 96_000 + 77 + 64 * 100 - 1).0, 100);
    // 100 samples a tick: both edges on one tick.
    s.tempo.set_tempo(0, 30.0).unwrap();
    let looping = ClipLoop { start: 51, end: 149 };
    let (t, c) = clip(&mut s, 200_000, 50_000, looping, &[1]);
    assert_eq!(loop_frame(&s, c.start, looping).cycle_ticks(&s), (1, 1));
    assert!(agrees(&s, t, &c, &[1], "one tick") > 400);
}

/// The last tick of the cycle is the last one a note-on comes from: on the grid, with no first pass
/// and in a cycle that repeats by samples. With no loop there is none.
#[test]
fn the_last_tick_of_the_cycle_is_the_last_one_that_sounds() {
    let mut s = Session::default();
    s.tempo.set_tempo(0, 120.0).unwrap();
    // 25 samples a tick.
    for (looping, last) in [
        (ClipLoop { start: 0, end: 96_000 }, 4 * Q - 1),
        (ClipLoop { start: -96_000, end: 1 }, -1),
        (ClipLoop { start: 13, end: 77 }, 3),
        (ClipLoop { start: 10, end: 75 }, 2),
    ] {
        let ticks = [last, last + 1];
        let (t, c) = clip(&mut s, 192_000, 400_000, looping, &ticks);
        assert_eq!(last_tick(&s, &c), Some(last), "{looping:?}");
        let ons = |key: u8| clip_note_ons(&s, t, c.start + 100, 300_000).iter().filter(|(_, k)| *k == key).count();
        assert!(ons(40) >= 3, "{looping:?}: the last tick sounds in the repeats");
        assert_eq!(ons(41), 0, "{looping:?}: the next one does not");
    }
    let (_, mut c) = clip(&mut s, 0, 96_000, ClipLoop { start: 0, end: 96_000 }, &[0]);
    c.looping = None;
    assert_eq!(last_tick(&s, &c), None);
}
