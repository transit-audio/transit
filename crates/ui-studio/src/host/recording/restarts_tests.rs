#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What is said of a recording kept over its followed master's restarts (#940), in each of its forms. The
//! recordings themselves: `midi_sync/app_follow_restart_tests.rs`.
use super::*;
use transit_engine::midi_take::Msg;
use transit_model::parts_file::Line;

const KEYS: TrackId = TrackId(7);
const OTHER: TrackId = TrackId(8);

/// A pass of `parts` parts, each a second long and a second apart, over a clock at the session's rate.
fn pass(parts: u16) -> KeptPass {
    let mut pass = KeptPass::default();
    assert!(pass.heard.add(Line::Start(pass_start())));
    for part in 0..parts {
        let frame = 1_000 + u64::from(part) * 96_000;
        assert!(pass.heard.add(Line::Begin { part, frame, position: 0, seen: None }));
        assert!(pass.heard.add(Line::End { part, frame: frame + 48_000, position: 48_000, seen: None }));
    }
    pass
}

fn pass_start() -> transit_model::parts_file::Start {
    transit_model::parts_file::Start {
        version: transit_model::parts_file::VERSION,
        rate: 48_000,
        session_rate: 48_000,
        output_rate: 48_000,
        ..Default::default()
    }
}

fn note(part: u16, at: Samples) -> PartEvent {
    PartEvent { track: KEYS, channel: 0, msg: Msg::NoteOn { pitch: 60, velocity: 90 }, instant: 0, place: Some(Place { part, at }) }
}

fn said(pass: &KeptPass) -> Vec<String> {
    pass.outcomes(&[KEYS], |at| format!("[{at}]")).iter().map(|s| s.reason.text()).collect()
}

/// One line for each way a recording can end, the report of its takes in it.
#[test]
fn each_way_it_ends_is_one_line() {
    let line = |parts, over| {
        let mut pass = pass(parts);
        pass.over = over;
        (pass.ended("Recorded 2 takes on Vox"), pass.ended_alone())
    };
    use RecordingOver as O;
    assert_eq!(line(1, Some(O::Asked)), ("Recorded 2 takes on Vox".into(), None), "no restart: as any recording");
    let asked = |parts| line(parts, Some(O::Asked)).0;
    assert_eq!(asked(2), "Recorded 2 takes on Vox. The master restarted once during the recording.");
    assert_eq!(asked(3), "Recorded 2 takes on Vox. The master restarted twice during the recording.");
    assert_eq!(asked(4), "Recorded 2 takes on Vox. The master restarted 3 times during the recording.");
    assert_eq!(line(2, Some(O::Fault)).1, None, "the output says that it failed");
    let (all, first) = line(1, Some(O::SourceWithdrawn));
    assert_eq!(first.as_deref(), Some("Recording ended: the clock is no longer followed."));
    assert_eq!(all, "Recording ended: the clock is no longer followed. Recorded 2 takes on Vox. Press Record to record again.");
    let (all, first) = line(256, Some(O::TooManyParts));
    let first = first.unwrap();
    assert_eq!(first, "Recording ended at the 256th restart of the master. Everything before it is kept.");
    assert_eq!(all, format!("{first} Recorded 2 takes on Vox. Playback goes on. Press Record to record again."));
    assert_eq!(KeptPass { over: Some(O::NotContinued), ..KeptPass::default() }.ended("Recorded"), "Recorded", "it has no parts");
}

/// What is not in the takes, or lies before its clip, is said of its track: notes only, one text for each kind.
#[test]
fn what_is_not_in_the_takes_is_said_of_the_track() {
    let mut pass = pass(2);
    assert!(said(&pass).is_empty());
    let of = |track: TrackId, instant: i64| PartEvent { track, instant, place: None, ..note(0, 0) };
    for track in [KEYS, OTHER] {
        pass.take_in(KeptNews { given_up: vec![track], ..KeptNews::default() }, Vec::new());
    }
    // A second of playback from 1,000 on, a pause, a second from 97,000 on, and there the recording ended.
    pass.over_at = Some(145_000);
    pass.events = [999, 49_000, 60_000, 96_999, 97_000, 145_000, 145_100].map(|instant| of(KEYS, instant)).to_vec();
    pass.lost_from = Some(1_000 + 96_000 + 24_000);
    let lost = "Too many events. Notes and controllers after [24000] may be missing.";
    assert_eq!(
        said(&pass),
        [format!(
            "1 note played before the recording began was not recorded. 3 notes played while the master was stopped were not recorded. \
             1 note played just as the master restarted was not recorded. 2 notes played just as the recording ended were not recorded. \
             1 note played as the audio output failed was not recorded. {lost}"
        )]
    );
    // The master had stopped for good when the recording ended.
    pass.over_at = Some(241_000);
    pass.events.retain(|e| e.instant >= 145_000);
    (pass.given_up, pass.lost_from) = (Vec::new(), None);
    assert_eq!(said(&pass), ["2 notes played while the master was stopped were not recorded."]);
    // Each track is told of its own notes.
    pass.events.push(of(OTHER, 60_000));
    let each: Vec<_> = pass.outcomes(&[KEYS, OTHER, TrackId(9)], |_| String::new()).into_iter().map(|s| (s.track, s.reason.text())).collect();
    let text = |n| format!("{n} played while the master was stopped");
    assert_eq!(each, [(KEYS, format!("{} were not recorded.", text("2 notes"))), (OTHER, format!("{} was not recorded.", text("1 note")))]);
    pass.events.clear();
    // After the end of a part nothing is recorded: the end is what is left.
    pass.lost_from = Some(1_000 + 90_000);
    assert_eq!(said(&pass), ["Too many events. Notes and controllers after [48000] may be missing."]);
    pass.lost_from = None;
    // Before the first take is before Record: that is no pickup of a restart. Neither is a controller or a note's end.
    let mut other = note(1, -10);
    other.msg = Msg::Cc { cc: 1, value: 2 };
    let mut off = note(1, -10);
    off.msg = Msg::NoteOff { pitch: 60, velocity: 0 };
    pass.events = vec![note(0, -10), note(1, 0), other, off, PartEvent { place: None, ..other }, PartEvent { place: None, ..off }];
    assert!(said(&pass).is_empty());
    pass.events.push(note(1, -10));
    assert_eq!(said(&pass), ["1 note played just before the restarted take is kept before the clip's start."]);
    pass.events.push(note(1, -5));
    assert_eq!(said(&pass), ["2 notes played just before a restarted take are kept before the clip's start."]);
}

/// What is read goes to the journal once and in its order: a boundary, from where events may be missing, the events.
#[test]
fn what_is_read_is_written_once_and_boundaries_come_first() {
    let mut pass = KeptPass::default();
    assert!(!pass.undecided(), "no recording is kept over restarts");
    pass.take_in(KeptNews::default(), Vec::new());
    assert!(pass.undecided() && pass.take_unwritten().is_empty());
    let start = Line::Start(pass_start());
    let begin = Line::Begin { part: 0, frame: 1_000, position: 0, seen: None };
    let news = KeptNews { lines: vec![start, begin, begin], lost_from: Some(2_000), latched: true, ..KeptNews::default() };
    pass.take_in(news.clone(), vec![note(0, 10)]);
    assert!(!pass.undecided() && pass.has_parts());
    let written = [PartsLine::Boundary(start), PartsLine::Boundary(begin), PartsLine::LostFrom(2_000), PartsLine::Event(note(0, 10))];
    assert_eq!(pass.take_unwritten(), written, "a line that does not follow is left out");
    pass.take_in(KeptNews { lines: Vec::new(), ..news }, vec![note(0, 20)]);
    assert_eq!(pass.take_unwritten(), [PartsLine::Event(note(0, 20))]);
}

/// The takes of a pass with parts are made from its rings, so what the queue beside them lost is not said.
#[test]
fn what_the_other_queue_lost_is_said_only_of_a_pass_without_parts() {
    let take = |dropped| transit_playback::MidiTake {
        tracks: vec![KEYS],
        start: None,
        events: Vec::new(),
        dropped,
        device_rate: 48_000,
        snapshot: Vec::new(),
    };
    assert_eq!(pass(1).without_queue_losses(take(3)).dropped, 0);
    assert_eq!(KeptPass::default().without_queue_losses(take(3)).dropped, 3);
}
