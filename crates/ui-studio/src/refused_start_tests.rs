//! A refused recording start through the host (option (b), the maintainer's ruling of 2026-12-15):
//! the kept audio is listed unplaced, and the pass's report says it in the landed refused-pass shape
//! (the recording-start merge ruling of 2026-12-17, one outcome, one report): the refusal first,
//! each kept file's path once (its recording notice), every warning prepared for the pass after.
//! The recorder's side is exercised in `transit-playback`; here its finished result stands in.

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_mix::{Message, NoteId};
use transit_model::TrackId;
use transit_playback::MidiTake;
use transit_playback::midi_capture::CapturedEvent;
use transit_playback::record::start::Point;
use transit_playback::record::{RecordedFile, Unplaced};
use transit_playback::timeline_map::Position;

const REASON: &str = "the audio input's timing was unstable at the start";

fn track(app: &mut StudioApp, kind: &str, name: &str) -> TrackId {
    let t = TrackId(app.run("track.new", json!({"kind": kind, "name": name})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    t
}

fn midi(t: TrackId) -> MidiTake {
    let on = CapturedEvent {
        frame: 10_000,
        track: t,
        channel: 0,
        message: Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE },
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    };
    let off = CapturedEvent { frame: 22_000, message: Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }, ..on };
    let start = Some(Point { host_ns: 0, output_frame: 10_000, position: Position { sample: 0, fraction: 0, denominator: 1 } });
    MidiTake { tracks: vec![t], start, events: vec![on, off], dropped: 0, device_rate: 48_000, snapshot: Vec::new() }
}

/// Record a pass and Stop it, with `takes`, `unplaced` and `midi` as what the devices finished.
fn record(app: &mut StudioApp, takes: transit_playback::record::Takes, unplaced: Option<Unplaced>, midi: Option<MidiTake>) {
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording { rate: 48_000, count_in: Some(0), ..transit_engine::io::Recording::new(0) });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(96_000, None, None);
    app.finished_test_takes = Some(takes);
    app.finished_test_refused = unplaced;
    app.finished_test_midi = midi;
    app.stop_play();
}

/// A mixed pass whose audio start was refused: the MIDI is placed and reported, the audio is kept
/// and listed, never placed. The refusal is said once, FIRST, saying that it is the AUDIO that was
/// not placed, then the kept file's path once (its notice), then the MIDI report.
#[test]
fn a_refused_audio_start_beside_a_placed_midi_pass_says_the_audio_was_not_placed_first() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let keys = track(&mut app, "midi", "Keys");
    let kept = transit_test_support::TestDir::file("host-refused", "wav").with_file_name("Vox_01 unplaced.wav");
    let unplaced = Unplaced { reason: REASON.into(), kept: vec![(vox, kept.clone())], ..Unplaced::default() };
    record(&mut app, (Vec::new(), None), Some(unplaced), Some(midi(keys)));
    assert_eq!(
        app.status,
        format!(
            "Audio kept but not placed: {REASON}. The MIDI was placed. A recording could not be placed automatically. Its file was kept at \
             {}. Track: Vox. Recorded 1 MIDI clip (1 note) on Keys",
            kept.display()
        )
    );
    assert_eq!(app.status.matches("not placed:").count(), 1, "said once");
    assert_eq!(app.status.matches(&kept.display().to_string()).count(), 1, "the path once");
    assert!(!app.status.contains("nothing was recorded") && !app.status.contains("kept up to there") && !app.status.contains("disk"));
    let s = app.engine.session();
    assert_eq!(s.track(keys).unwrap().clips().len(), 1, "the MIDI of the pass is placed");
    assert!(s.track(vox).unwrap().clips().is_empty(), "the refused audio is never placed");
    let listed = transit_model::UnplacedTake::new(kept.display().to_string(), transit_engine::io::refused_start_reason(REASON), None, false);
    assert_eq!(s.unplaced_takes, vec![listed], "listed once, never retried, with the reason");
}

/// The kept file of `track` as its writer closed it: 4,800 mono frames at 48 kHz holding `capture`.
fn recorded(track: TrackId, path: &std::path::Path, capture: transit_model::Capture) -> RecordedFile {
    RecordedFile { path: path.to_path_buf(), track, frames: 4_800, channels: 1, rate: 48_000, from_latch: None, capture }
}

/// Not placed and complete are two facts (#846): the report and the listing say both. Without
/// evidence it is not known, and that is said too.
#[test]
fn an_unplaced_recording_says_apart_whether_it_is_complete() {
    use transit_model::{Capture, Completeness};
    let held = Capture { rate: 48_000, known: true, ..Capture::default() };
    for (held, completeness, said) in [
        (held, Completeness::Complete, "the recording is complete"),
        (Capture { gaps: 480, ..held }, Completeness::Missing, "it holds silence for 480 frames (10 ms) of lost input"),
        (Capture { known: false, ..held }, Completeness::NotKnown, "whether it is complete is not known"),
        (Capture::default(), Completeness::NotKnown, "whether it is complete is not known"),
    ] {
        let mut app = StudioApp::new(Engine::default(), None, Services::default());
        let vox = track(&mut app, "audio", "Vox");
        let kept = transit_test_support::TestDir::file("host-refused-capture", "wav").with_file_name("Vox_01 unplaced.wav");
        let files = vec![recorded(vox, &kept, held)];
        let unplaced = Unplaced { reason: REASON.into(), kept: vec![(vox, kept)], files, ..Unplaced::default() };
        record(&mut app, (Vec::new(), None), Some(unplaced), None);
        assert!(app.status.to_lowercase().contains(said), "{}", app.status);
        let entry = &app.engine.session().unplaced_takes[0];
        assert_eq!(entry.completeness(), completeness);
        let listed = entry.to_string();
        assert!(listed.contains(REASON) && listed.contains(said), "{listed}");
    }
}

/// A punch that is not placed says how much of its file may be from before Record was pressed, in the
/// report, the listing and the session's own record; and the facts a list of kept takes shows are
/// stored apart from the words.
#[test]
fn an_unplaced_punch_discloses_audio_from_before_the_press_and_its_facts_are_stored() {
    use transit_model::{Capture, KeptFor, TakePlacement};
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let kept = transit_test_support::TestDir::file("host-refused-before", "wav").with_file_name("Vox_01 unplaced.wav");
    let held = Capture { rate: 48_000, known: true, before_press: 4_320, ..Capture::default() };
    let (files, cause) = (vec![recorded(vox, &kept, held)], Some(KeptFor::StartFailed));
    let unplaced = Unplaced { reason: REASON.into(), kept: vec![(vox, kept)], cause, files, ..Unplaced::default() };
    record(&mut app, (Vec::new(), None), Some(unplaced), None);
    let said = "up to its first 4320 frames (90 ms) may be from before Record was pressed";
    assert!(app.status.contains(said), "{}", app.status);
    let entry = &app.engine.session().unplaced_takes[0];
    assert!(entry.to_string().contains(said), "{entry}");
    assert_eq!(entry.capture(), Some(held));
    let facts = entry.audio().expect("stored");
    assert_eq!((facts.cause, &facts.placement, facts.track), (Some(KeptFor::StartFailed), &TakePlacement::NotPlaced, Some(vox)));
    assert_eq!((facts.rate, facts.channels, facts.frames, facts.position), (48_000, 1, 4_800, None));
}

/// Ruling R-C: an unplaced start says its loss every time, on the same opened input too (unlike
/// an estimated one), and each is recorded.
#[test]
fn an_unplaced_start_is_said_every_time_on_one_opened_input() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    app.test_input_opening = Some(3);
    for n in 1..=2 {
        let kept = transit_test_support::TestDir::file(&format!("host-refused-every-{n}"), "wav").with_file_name(format!("Vox_0{n} unplaced.wav"));
        let unplaced = Unplaced { reason: REASON.into(), kept: vec![(vox, kept)], ..Unplaced::default() };
        record(&mut app, (Vec::new(), None), Some(unplaced), None);
        assert!(app.status.starts_with(&format!("Recording kept but not placed: {REASON}.")), "take {n}: {}", app.status);
        assert!(app.status.contains(&format!("Vox_0{n} unplaced.wav. Track: Vox")), "take {n}: {}", app.status);
    }
    assert_eq!(app.start_outcomes, [format!("Unplaced: {REASON}"), format!("Unplaced: {REASON}")]);
}

/// Refused at Stop with nothing captured: no entry, and still told; refused with the disk failing:
/// what could not be kept is said, and nothing is claimed kept.
#[test]
fn a_refusal_with_nothing_kept_says_what_happened() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let empty = Unplaced { reason: REASON.into(), at_stop: true, ..Unplaced::default() };
    record(&mut app, (Vec::new(), None), Some(empty), None);
    assert_eq!(app.status, format!("Recording not placed: {REASON}. No audio had been captured for the take."));
    assert!(app.engine.session().unplaced_takes.is_empty(), "no file, no entry");
    let lost = Unplaced { reason: REASON.into(), lost: vec![(vox, "Vox_02 unplaced.wav: the disk is full".into())], ..Unplaced::default() };
    record(&mut app, (Vec::new(), None), Some(lost), None);
    assert_eq!(app.status, format!("Recording not placed: {REASON}. Captured audio could not be kept: Vox_02 unplaced.wav: the disk is full."));
    assert!(app.engine.session().unplaced_takes.is_empty());
}

/// The review of the recording-start merge, finding 3: a refused start's kept file that received
/// the history and then failed a later write, as the take writer itself returns it (its failure
/// injected at the file): one statement for the one file, kept but incomplete, its path once,
/// never also "could not be kept".
#[test]
fn a_partially_written_kept_file_is_said_once_as_kept_but_incomplete() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let take = transit_test_support::TestDir::file("host-refused-partial", "wav");
    let unplaced = transit_playback::record::partially_kept_for_test(&take, vox, REASON, 32);
    let kept = transit_model::refused_start_file(&take);
    record(&mut app, (Vec::new(), None), Some(unplaced), None);
    let s = app.status.to_string();
    assert!(s.starts_with(&format!("Recording kept but not placed: {REASON}. ")), "the refusal first: {s}");
    assert_eq!(s.matches(&kept.display().to_string()).count(), 1, "the path once: {s}");
    assert!(s.contains("but incomplete: the last part could not be written"), "what is missing, said: {s}");
    assert!(!s.contains("could not be kept"), "never also said as not kept: {s}");
    let _ = std::fs::remove_file(kept);
}

/// One outcome, one report: an observed Unplaced start in a pass with other warnings prepared (MIDI
/// events lost to a full capture queue, the audio's partial-write loss): the refusal first, each
/// kept path once, every warning after the refusal. Control: the refusal said last (the report
/// before the ruling) fails the first assertion.
#[test]
fn an_unplaced_start_with_warnings_says_the_refusal_first_each_path_once_and_every_warning_after() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let bass = track(&mut app, "audio", "Bass");
    let keys = track(&mut app, "midi", "Keys");
    let dir = transit_test_support::TestDir::file("host-refused-warnings", "wav");
    let (v, b) = (dir.with_file_name("Vox_03 unplaced.wav"), dir.with_file_name("Bass_03 unplaced.wav"));
    let unplaced = Unplaced { reason: REASON.into(), kept: vec![(vox, v.clone()), (bass, b.clone())], ..Unplaced::default() };
    let mut m = midi(keys);
    m.dropped = 2;
    record(&mut app, (Vec::new(), Some("Vox_03 unplaced.wav: 12 ms of input lost".into())), Some(unplaced), Some(m));
    let s = app.status.to_string();
    assert!(s.starts_with(&format!("Audio kept but not placed: {REASON}. The MIDI was placed. ")), "the refusal first: {s}");
    for path in [&v, &b] {
        assert_eq!(s.matches(&path.display().to_string()).count(), 1, "each kept path once: {s}");
    }
    let at = |what: &str| s.find(what).unwrap_or_else(|| panic!("{what:?} said: {s}"));
    let refusal = at("Audio kept but not placed");
    assert!(at("2 events lost") > refusal, "{s}");
    assert!(at("(Vox_03 unplaced.wav: 12 ms of input lost)") > refusal, "{s}");
    assert_eq!(s.matches("12 ms of input lost").count(), 1, "the loss once: {s}");
}

/// The audio's problem (a take file that failed to write, input lost) is no longer rewritten by the
/// MIDI report of the same pass: it stays in the audio sentence, before the MIDI report (main's
/// mixed-pass report, which appends the MIDI sentence).
#[test]
fn an_audio_problem_survives_the_midi_report_of_its_pass() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let _vox = track(&mut app, "audio", "Vox");
    let keys = track(&mut app, "midi", "Keys");
    record(&mut app, (Vec::new(), Some("Vox_01.wav: the disk is full".into())), None, Some(midi(keys)));
    assert_eq!(app.status, "No audio clips placed (Vox_01.wav: the disk is full). Recorded 1 MIDI clip (1 note) on Keys");
}

/// Design commit 14: once a started audio pass's placement has been pending for 300 ms the status
/// line says so; the notice goes when the placement is decided, and only if nothing else has been
/// said since. A placement decided before 300 ms says nothing; no notice while not recording.
#[test]
fn a_placement_pending_for_300_ms_says_so_until_it_is_decided() {
    use crate::host::{PLACEMENT_PENDING, PLACEMENT_PENDING_AFTER};
    use std::time::Duration;
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let ms = |n: u64| Duration::from_millis(n);
    let t0 = std::time::Instant::now();
    app.test_placement_pending = Some(true);
    app.watch_placement(false, t0);
    app.watch_placement(false, t0 + ms(400));
    assert_ne!(app.status.shown(), PLACEMENT_PENDING, "not while no record operation is under way");
    app.watch_placement(true, t0);
    app.watch_placement(true, t0 + PLACEMENT_PENDING_AFTER - ms(1));
    assert_ne!(app.status.shown(), PLACEMENT_PENDING, "not before 300 ms");
    app.watch_placement(true, t0 + PLACEMENT_PENDING_AFTER);
    assert_eq!(app.status.shown(), PLACEMENT_PENDING, "said at 300 ms");
    app.test_placement_pending = Some(false);
    app.watch_placement(true, t0 + ms(500));
    assert_ne!(app.status.shown(), PLACEMENT_PENDING, "gone when decided");
    // Decided before 300 ms: nothing said, and the next pending wait counts from its own start.
    let t1 = t0 + ms(1_000);
    app.test_placement_pending = Some(true);
    app.watch_placement(true, t1);
    app.test_placement_pending = Some(false);
    app.watch_placement(true, t1 + ms(200));
    app.test_placement_pending = Some(true);
    app.watch_placement(true, t1 + ms(250));
    app.watch_placement(true, t1 + ms(500));
    assert_ne!(app.status.shown(), PLACEMENT_PENDING, "a new wait counts from its own start");
    app.watch_placement(true, t1 + ms(550));
    assert_eq!(app.status.shown(), PLACEMENT_PENDING);
    // Something said since the notice stays when the placement is decided.
    app.status.set("Something else");
    app.test_placement_pending = Some(false);
    app.watch_placement(true, t1 + ms(600));
    assert_eq!(app.status.shown(), "Something else");
}

/// Another session was opened while the pass counted in: its first track has the number of the one
/// that recorded, and another rate. The kept file is listed and said by the name and the rate it was
/// recorded with, and nothing names the unrelated track.
#[test]
fn a_kept_file_of_a_replaced_session_keeps_the_name_and_rate_it_was_recorded_with() {
    use transit_model::{Capture, ChannelFormat, Session, TrackKind};
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let kept = transit_test_support::TestDir::file("host-refused-replaced", "wav").with_file_name("Vox_01 unplaced.wav");
    let held = Capture { rate: 48_000, known: false, ..Capture::default() };
    let (files, reason) = (vec![RecordedFile { from_latch: Some(0), ..recorded(vox, &kept, held) }], REASON.to_string());
    let unplaced = Unplaced { reason, kept: vec![(vox, kept.clone())], files, ..Unplaced::default() };
    app.note_pass_document();
    let mut other = Session::new("Other", transit_time::SampleRate::new(44_100).unwrap());
    while other.track(vox).is_none() {
        other.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Unrelated"));
    }
    app.engine.replace_session(other);
    record(&mut app, (Vec::new(), None), Some(unplaced), None);
    let entry = &app.engine.session().unplaced_takes[0];
    let facts = entry.audio().expect("stored");
    assert_eq!((facts.track, facts.track_name.as_deref(), facts.session_rate, facts.position), (None, Some("Vox"), 48_000, None));
    let names: Vec<&str> = app.engine.notices().events().map(|event| event.subject.name()).collect();
    assert_eq!(names, ["Vox (Vox_01 unplaced.wav)"]);
    assert!(app.status.contains(&kept.display().to_string()) && !app.status.contains("Unrelated"), "{}", app.status);
}

/// The same session still open: the track is named by its number and the name it has now.
#[test]
fn a_kept_file_of_the_open_session_is_said_of_its_track() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let kept = transit_test_support::TestDir::file("host-refused-same", "wav").with_file_name("Vox_01 unplaced.wav");
    let files = vec![recorded(vox, &kept, transit_model::Capture::default())];
    app.note_pass_document();
    record(&mut app, (Vec::new(), None), Some(Unplaced { reason: REASON.into(), kept: vec![(vox, kept)], files, ..Unplaced::default() }), None);
    let facts = app.engine.session().unplaced_takes[0].audio().expect("stored");
    assert_eq!((facts.track, facts.track_name.as_deref(), facts.session_rate), (Some(vox), Some("Vox"), 48_000));
    assert!(app.engine.notices().events().all(|event| event.subject.name() == "Vox"));
}
