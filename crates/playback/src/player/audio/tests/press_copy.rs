//! ADR 0073 rule 3.13 through the callback: a punch's latch carries the transport history from its
//! press on (the press copy and the live history), so Main places the press lead in pieces across
//! the loop's wraps exactly where the history put those frames; the callback allocates nothing for
//! it.
use super::count_in::track_clock;
use super::*;
use crate::timeline_map::press::{Pieces, lead_pieces};
use transit_rt::testing::measure;
use transit_time::Range;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

/// One callback, its allocation measured (none), and the press work it did (section 7's
/// bounded-work probe), asserted within its per-callback bounds and returned.
fn callback(control: &mut Control<Command, ActionResult>, audio: &mut Audio) -> press::Work {
    let now = audio.transport.timeline.next_output();
    track_clock(audio, RATE, now);
    let mut out = vec![0.0f32; BLOCK * 2];
    let before = audio.transport.press.work;
    let ((), heap) = measure(|| fill(audio, &mut out));
    assert!(heap.is_zero(), "the callback allocated: {heap:?}");
    let after = audio.transport.press.work;
    control.service(&mut make);
    let work = press::Work {
        copied: after.copied - before.copied,
        pushed: after.pushed - before.pushed,
        staged: after.staged - before.staged,
        ..press::Work::default()
    };
    assert!(work.copied <= crate::timeline_map::SEGMENTS as u64, "a copy is at most the live history: {work:?}");
    // A 1,000-sample loop under 256-frame blocks: at most a wrap and a resumed segment a block.
    assert!(work.pushed <= 2, "one copied segment per segment the live history takes: {work:?}");
    assert!(work.staged <= start::LEAD_SEGMENTS as u64, "the latch stages at most its slots: {work:?}");
    work
}

/// The pieces the live history gives output frames `from..to`, frame by frame.
fn located(audio: &Audio, from: u64, to: u64) -> Vec<(i64, i64)> {
    let mut pieces: Vec<(i64, i64)> = Vec::new();
    for f in from..to {
        // Whatever transport identity the segment holds (a Play and a loop each take a new one).
        let segment = audio.transport.history.kept().find(|s| s.first_output <= f && f < s.end_output).unwrap();
        let at = segment.session_at(f).unwrap();
        match pieces.last_mut() {
            Some((start, len)) if *start + *len == at.sample => *len += 1,
            _ => pieces.push((at.sample, 1)),
        }
    }
    pieces
}

#[test]
fn a_punch_latch_carries_the_transport_history_from_its_press() {
    let mut session = Session::default();
    session.edit.click = false;
    let (mut control, mut audio, _shared) = fixture_session(RATE, Arc::new(session));
    fill(&mut audio, &mut [0.0; 8]);
    control.service(&mut make);
    let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    recording_clock(&mut audio, RATE);
    control.send_action(Command::Play { from: 0, end: None, looped: Some(Range::new(0, 1_000)) }, true).unwrap();
    for _ in 0..40 {
        callback(&mut control, &mut audio);
    }
    // The press: Main prepares the punch with it; the next block sees it pending.
    let reader = start.prepare_pressed(start::Press { host_ns: 1, fallback: None }).unwrap();
    let seen = audio.transport.timeline.next_output();
    let mut work = Vec::new();
    for _ in 0..3 {
        work.push(callback(&mut control, &mut audio));
    }
    control.send_action(Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
    work.push(callback(&mut control, &mut audio));
    work.push(callback(&mut control, &mut audio));
    let start::Status::Started(point) = reader.status() else { panic!("the punch latched: {:?}", reader.status()) };
    // The probe counts what was done, once: the copy begun in the first block that saw the press
    // and nowhere else, every segment pushed after it, and the latch's staging once.
    assert_eq!(work.iter().filter(|w| w.copied > 0).count(), 1, "the copy is begun once: {work:?}");
    assert!(work[0].copied > 0, "by the first block that sees the press: {work:?}");
    assert_eq!(work.iter().filter(|w| w.staged > 0).count(), 1, "staged once, at the latch: {work:?}");
    assert!(work.iter().map(|w| w.pushed).sum::<u64>() > 0, "the loop wrapped while the press was pending: {work:?}");
    // A lead from 100 frames before the press was seen up to the latch: across a wrap.
    let lead = point.output_frame - (seen - 100);
    let history = reader.press_history().expect("the latch carries the press's transport history");
    assert!(!history.overflowed);
    assert_eq!(work.iter().map(|w| w.staged).sum::<u64>(), history.segments.len() as u64, "what was staged is what Main reads");
    assert!(history.segments.iter().any(|s| s.first_output < seen), "the copy begun at the press holds what came before it");
    let pieces = lead_pieces(&history.segments, point.output_frame, point.position.sample, lead, 0);
    let expected = located(&audio, point.output_frame - lead, point.output_frame);
    assert!(expected.len() > 1, "the lead crosses a wrap: {expected:?}");
    assert_eq!(pieces, Pieces { pieces: expected, approximate: false });
}

/// A plain start (no press) publishes no press history.
#[test]
fn a_start_without_a_press_carries_no_press_history() {
    let mut session = Session::default();
    session.edit.click = false;
    let (mut control, mut audio, _shared) = fixture_session(RATE, Arc::new(session));
    fill(&mut audio, &mut [0.0; 8]);
    control.service(&mut make);
    let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    recording_clock(&mut audio, RATE);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for _ in 0..4 {
        callback(&mut control, &mut audio);
    }
    let reader = start.prepare().unwrap();
    control.send_action(Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
    callback(&mut control, &mut audio);
    callback(&mut control, &mut audio);
    assert!(matches!(reader.status(), start::Status::Started(_)));
    assert_eq!(reader.press_history(), None);
}
