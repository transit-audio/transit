//! #846: work goes on when the audio output is dead. The session saves and autosaves, and each command
//! the audio side would have to carry out says which device is gone and what to do, however long ago the
//! line about it aged out.
use super::*;

/// How the output died.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Death {
    /// It stopped asking for audio in plain playback.
    Playback,
    /// The same while a take was counted in, which ended the recording.
    Recording,
    /// The input's failure ended the recording, and the output is reported gone while that line shows.
    AfterInput,
}

/// A host whose output is dead, with the line about it on screen.
pub(super) fn died(death: Death, tag: &str) -> Rig {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("dead-output-{tag}-{death:?}"));
    r.t.app.test_watch.get_or_insert_with(Default::default);
    r.t.app.status_age = crate::status::StatusAge::default();
    match death {
        Death::Playback => {
            pump(&mut r, 10);
            r.cmd("transport.play", json!({}));
            pump(&mut r, 20);
            assert!(r.t.app.is_playing());
            r.t.frames(WATCHDOG);
        }
        Death::Recording => {
            counting_in(&mut r, 20);
            pump_input(&mut r, WATCHDOG);
        }
        Death::AfterInput => {
            counting_in(&mut r, 20);
            assert!(inject(&r.driver, ab::Direction::Input, ab::StreamError::DeviceNotAvailable));
            pump(&mut r, 40);
            assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
            r.t.frames(1);
        }
    }
    assert!(r.t.app.take_plan.is_none(), "{death:?}");
    r
}

/// The same, after that line has aged out.
pub(super) fn dead(death: Death, tag: &str) -> Rig {
    let mut r = died(death, tag);
    r.t.frames(600);
    assert_eq!(r.t.app.status.shown(), "", "{death:?}: aged out");
    r
}

/// What the line shows after a frame names the device and the remedy, and no internal state.
fn names_the_device(r: &mut Rig, what: &str) {
    r.t.frames(1);
    let line = r.t.app.status.shown();
    assert!(line.contains("stopped asking for audio") || line.contains("was disconnected"), "{what}: {line:?}");
    assert!(line.contains("Reconnect Device") && !line.contains("faulted"), "{what}: {line:?}");
}

/// Stop, Play, Play/Stop, Record, All MIDI Notes Off, a bounce and a freeze are refused with the device's
/// name and the remedy; so is the first of them after each kind of death.
#[test]
fn a_command_a_dead_output_cannot_carry_out_says_which_device_and_what_to_do() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        for command in
            ["transport.play", "transport.stop", "transport.toggle", "transport.record", "event.all_notes_off", "file.bounce", "track.freeze"]
        {
            let mut r = dead(death, "refused");
            let params = match command {
                "file.bounce" => json!({"path": r.dir.join("Mix.wav").to_string_lossy()}),
                "track.freeze" => json!({"track": r.take.0}),
                _ => json!({}),
            };
            let error = r.t.app.run(command, params).expect_err(command);
            assert!(error.contains("Reconnect Device"), "{death:?} {command}: {error}");
            names_the_device(&mut r, &format!("{death:?} {command}"));
            assert!(!r.dir.join("Mix.wav").exists());
        }
    }
}

/// The click is a setting: it turns, and the line says why nothing is heard of it. A note played on the
/// screen says the same.
#[test]
fn the_click_and_an_auditioned_note_on_a_dead_output_say_why_nothing_sounds() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = dead(death, "click");
        let on = r.t.app.engine.session().edit.click;
        r.cmd("options.click", json!({"value": !on}));
        assert_eq!(r.t.app.engine.session().edit.click, !on, "{death:?}");
        names_the_device(&mut r, &format!("{death:?} click"));
        let mut r = dead(death, "note");
        r.t.app.ui.keys.audition = true;
        let track = r.take;
        r.t.app.audition_for_test(track, 60);
        names_the_device(&mut r, &format!("{death:?} note"));
    }
}

/// The session's own text in the file at `path`, read back as a session.
fn track_names(path: &Path) -> Vec<String> {
    let mut engine = transit_engine::Engine::default();
    engine.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    engine.session().tracks.iter().map(|t| t.name.clone()).collect()
}

/// Save needs no audio: an edit made on a dead output is in the file, the session is saved, and no other
/// file is left beside it. A second save, with no edit in between, saves too.
#[test]
fn a_session_edited_on_a_dead_output_is_saved_whole() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = dead(death, "save");
        let folder = r.dir.join("Session");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("Saved.transit");
        for name in ["Before", "After"] {
            r.cmd("track.new", json!({"kind": "audio", "name": name}));
            assert!(r.t.app.engine.is_dirty());
            r.t.frames(1);
            if name == "Before" {
                r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
            } else {
                assert!(r.t.app.save(), "{death:?}: {}", r.t.app.status.last_text());
            }
            assert!(!r.t.app.engine.is_dirty(), "{death:?}");
            assert!(track_names(&path).contains(&name.to_string()), "{death:?}: {:?}", track_names(&path));
            let saved = std::fs::read(&path).unwrap();
            assert!(r.t.app.save(), "{death:?}: again");
            assert_eq!(track_names(&path).len(), r.t.app.engine.session().tracks.len());
            assert!(!saved.is_empty());
        }
        let files: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().filter(|f| f.path().is_file()).map(|f| f.file_name()).collect();
        assert_eq!(files, ["Saved.transit"], "{death:?}");
    }
}

/// Autosave goes on: an edit made on a dead output is in the recovery folder, and closing the window
/// keeps what no frame had written yet.
#[test]
fn a_session_edited_on_a_dead_output_is_autosaved() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = dead(death, "autosave");
        let root = r.t.app.autosave_dir.clone().unwrap();
        let autosaved = || -> String {
            let folders = std::fs::read_dir(&root).into_iter().flatten().flatten();
            folders.map(|d| std::fs::read_to_string(d.path().join("session.transit")).unwrap_or_default()).collect()
        };
        r.cmd("track.new", json!({"kind": "audio", "name": "Edited after"}));
        r.t.frames(2);
        r.t.app.autosaver.as_ref().unwrap().flush().unwrap();
        assert!(autosaved().contains("Edited after"), "{death:?}");
        r.t.app.engine.execute("track.new", &json!({"kind": "audio", "name": "Edited last"})).unwrap();
        assert!(r.t.app.close_autosave(), "{death:?}: the close writes what no frame had written yet");
        assert!(autosaved().contains("Edited last"), "{death:?}");
    }
}

/// Playback that a silent output ended is over in every readout: Play is not lit, and the position is the
/// cursor's.
#[test]
fn playback_a_silent_output_ended_is_not_shown_as_playing() {
    let r = dead(Death::Playback, "readout");
    assert!(!r.t.app.is_playing(), "the published state");
    assert_eq!(r.t.app.position(), r.t.app.cursor());
}
