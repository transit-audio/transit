//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands. Through the attached host on the
//! device-free Player, with the helpers of `gates_tests.rs`.
use super::*;
use transit_model::TrackId;

fn note(frame: u64, track: TrackId, key: u8, on: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent { frame, track, channel: 0, message, approximate: false }
}

/// The pitches of every note on `t`, over all its MIDI clips, sorted.
fn pitches(app: &StudioApp, t: TrackId) -> Vec<u8> {
    let mut out: Vec<u8> = app
        .engine
        .session()
        .track(t)
        .map(|track| {
            track
                .clips()
                .iter()
                .flat_map(|c| match &c.content {
                    transit_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(),
                    _ => Vec::new(),
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_unstable();
    out
}

/// Inject one note `key` 100 frames after the current MIDI latch, released 2,000 frames after it.
fn play_note(app: &mut StudioApp, t: TrackId, key: u8) {
    let latch = player(app).midi_recording_latch().unwrap().output_frame;
    player(app).inject_midi_capture(note(latch + 100, t, key, true));
    player(app).inject_midi_capture(note(latch + 2_000, t, key, false));
    steps(app, 8);
}

/// An autosave writer whose writes never reach the disk: its root is a file, so no folder can be
/// made. Stands in for a writer that lags behind the host until the process dies.
fn stalled_autosaver(dir: &std::path::Path) -> transit_engine::autosave::Autosaver {
    let blocked = dir.join("not-a-folder");
    std::fs::write(&blocked, b"x").unwrap();
    transit_engine::autosave::Autosaver::new(blocked)
}

// Audit 2026-12-12 A6-F1. Two consecutive MIDI passes are recorded and both placed, while the
// autosave writer has not put any snapshot after pass A's recording-time autosave on disk. The
// second placement's journal handoff must not delete pass A's journal while the last durable
// autosave still names it: recovery after a crash at that point has pass A's note exactly once.
#[test]
#[ignore = "audit 2026-12-12 A6-F1: reproduces a defect; unignore with the fix"]
fn a_second_placed_pass_keeps_the_first_passs_journal_until_its_clip_is_durable() {
    let (mut app, dir) = recording();
    let t = app.engine.session().tracks[0].id;
    play_note(&mut app, t, 60);
    let journal_a = app.midi_journal.as_ref().unwrap().path().to_path_buf();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    // Pass A's recording-time autosave lands: the session without the clip, the plan naming the
    // journal unplaced.
    assert!(app.write_autosave(), "the plan alone, while recording");
    assert!(journal_a.is_file(), "journaled while recording");
    // From here on nothing the writer is handed reaches the disk (the crash comes first).
    let old = app.autosaver.replace(stalled_autosaver(&dir));
    drop(old);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    steps(&mut app, 5);
    assert_eq!(pitches(&app, t), vec![60], "pass A placed in memory");
    // Pass B, recorded and placed successfully.
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 5);
    play_note(&mut app, t, 64);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(pitches(&app, t), vec![60, 64], "both passes placed in memory");
    let journal_a_left = journal_a.exists();
    // The crash.
    drop(app);
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "one leftover autosave");
    let names_a = left[0].midi_journal.as_deref() == Some(journal_a.as_path());
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(dir.join("Autosave"));
    next.recover(&left[0]);
    let recovered = pitches(&next, t);
    eprintln!(
        "A6-F1 observed: leftover names journal A {names_a}, placed {:?}; journal A on disk at the crash {journal_a_left}; recovered pitches {recovered:?}; status {:?}",
        left[0].midi_placed,
        next.status.shown()
    );
    assert_eq!(recovered.iter().filter(|&&p| p == 60).count(), 1, "pass A's C4 recovered exactly once; recovered {recovered:?}");
}
