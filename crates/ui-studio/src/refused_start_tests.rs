//! A refused recording start through the host (option (b), the maintainer's ruling of 2026-12-15):
//! the kept audio is listed unplaced and the pass's report says once, last, what is true now. The
//! recorder's side is exercised in `transit-playback`; here its finished result stands in for it.

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_mix::{Message, NoteId};
use transit_model::TrackId;
use transit_playback::MidiTake;
use transit_playback::midi_capture::CapturedEvent;
use transit_playback::record::Unplaced;
use transit_playback::record::start::Point;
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
/// and listed, never placed, and the refusal is said once, after the MIDI report (which would
/// otherwise rewrite it), with the reason's own words and the kept take's name.
#[test]
fn a_refused_audio_start_beside_a_placed_midi_pass_is_said_once_after_the_midi_report() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let vox = track(&mut app, "audio", "Vox");
    let keys = track(&mut app, "midi", "Keys");
    let kept = transit_test_support::TestDir::file("host-refused", "wav").with_file_name("Vox_01 unplaced.wav");
    let unplaced = Unplaced { reason: REASON.into(), kept: vec![(vox, kept.clone())], ..Unplaced::default() };
    record(&mut app, (Vec::new(), None), Some(unplaced), Some(midi(keys)));
    assert_eq!(
        app.status,
        format!(
            "Recorded 1 MIDI clip (1 note) on Keys. Recording stopped: {REASON}. The captured audio was kept as the unplaced take \
             Vox_01 unplaced.wav; it was not placed. Press Record again."
        )
    );
    assert_eq!(app.status.matches("Recording stopped").count(), 1, "said once");
    assert!(!app.status.contains("nothing was recorded") && !app.status.contains("kept up to there") && !app.status.contains("disk"));
    let s = app.engine.session();
    assert_eq!(s.track(keys).unwrap().clips().len(), 1, "the MIDI of the pass is placed");
    assert!(s.track(vox).unwrap().clips().is_empty(), "the refused audio is never placed");
    let listed = transit_model::UnplacedTake::new(kept.display().to_string(), transit_engine::io::refused_start_reason(REASON), None, false);
    assert_eq!(s.unplaced_takes, vec![listed], "listed once, never retried, with the reason");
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
        assert!(app.status.contains(&format!("Vox_0{n} unplaced.wav; it was not placed")), "take {n}: {}", app.status);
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
    assert_eq!(
        app.status,
        format!("Recording stopped. Its start could not be placed: {REASON}. No audio had been captured for the take. Press Record again.")
    );
    assert!(app.engine.session().unplaced_takes.is_empty(), "no file, no entry");
    let lost = Unplaced { reason: REASON.into(), lost: vec![(vox, "Vox_02 unplaced.wav: the disk is full".into())], ..Unplaced::default() };
    record(&mut app, (Vec::new(), None), Some(lost), None);
    assert_eq!(
        app.status,
        format!("Recording stopped: {REASON}. Captured audio could not be kept: Vox_02 unplaced.wav: the disk is full. Press Record again.")
    );
    assert!(app.engine.session().unplaced_takes.is_empty());
}

/// The audio's problem (a take file that failed to write, input lost) is no longer rewritten by the
/// MIDI report of the same pass: it follows it.
#[test]
fn an_audio_problem_survives_the_midi_report_of_its_pass() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let _vox = track(&mut app, "audio", "Vox");
    let keys = track(&mut app, "midi", "Keys");
    record(&mut app, (Vec::new(), Some("Vox_01.wav: the disk is full".into())), None, Some(midi(keys)));
    assert_eq!(app.status, "Recorded 1 MIDI clip (1 note) on Keys (Vox_01.wav: the disk is full)");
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
