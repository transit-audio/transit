//! #846: what is said around a dead output. A save that succeeded says nothing false after it, on an
//! output that died at rest too; a real-time bounce, a measurement and the sync settings name the device;
//! nothing says "Reconnect" once it is reconnected.
use super::dead_output::{Death, dead, died};
use super::*;

/// The internal texts that no line may show the musician.
fn no_internal_text(line: &str, what: &str) {
    assert!(!line.contains("updating") && !line.contains("faulted") && !line.contains("Stop the transport"), "{what}: {line:?}");
}

/// Every hosted plug-in a gain without a state, made on this thread.
pub(super) fn host_gains(r: &Rig) {
    use transit_plugin_host::{Config, Host};
    let now = std::time::Instant::now();
    r.t.app.player.as_ref().unwrap().set_plugin_test_hooks(transit_playback::PluginTestHooks {
        host: Host::new(Config { inline: true, ..Config::default() }),
        factory: std::sync::Arc::new(|spec: &transit_mix::InstanceSpec| transit_mix::create_instance("gain", None, 48_000.0, 512, spec.ch)),
        deferred: std::sync::Arc::new(|id: &str| id.starts_with("clap:")),
        clock: std::sync::Arc::new(move || now),
        slow_after: std::time::Duration::from_secs(10),
    });
}

/// At rest nothing looks for the output's blocks, so an output that dies there is not called dead. A
/// session edited then is saved, and no line after it says that it was not, or to save again.
#[test]
fn a_save_on_an_output_that_died_at_rest_says_nothing_false() {
    for hosted in [false, true] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("dead-at-rest-{hosted}"));
        r.t.app.status_age = crate::status::StatusAge::default();
        if hosted {
            host_gains(&r);
            let insert = transit_model::Insert::new("clap:test.dead846");
            r.t.app.engine.session_mut().track_mut(r.take).unwrap().mixer.inserts[0] = Some(insert);
        }
        pump(&mut r, 40);
        r.t.frames(WATCHDOG);
        assert!(!r.t.app.lifecycle.faulted, "nothing calls it dead");
        let path = r.dir.join("Rest.transit");
        for name in ["First", "Second"] {
            r.cmd("track.new", json!({"kind": "audio", "name": name}));
            r.t.frames(1);
            r.t.app.player_requests.clear_error();
            r.t.app.status.clear();
            r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
            assert!(!r.t.app.engine.is_dirty());
            assert!(std::fs::read_to_string(&path).unwrap().contains(name));
            for frame in 0..3 {
                let line = r.t.app.status.shown().to_string();
                no_internal_text(&line, &format!("hosted {hosted}, {name}, frame {frame}"));
                assert_eq!(line.contains(crate::host::SAVED_WITH_STORED_STATES), hosted, "{line:?}");
                r.t.frames(1);
            }
        }
        // An error of something else, met before the save in the same frame, is not lost.
        r.cmd("track.new", json!({"kind": "audio", "name": "Third"}));
        r.t.app.player_requests.fail(&mut r.t.app.status, "Something else went wrong".into());
        assert!(r.t.app.save());
        r.t.frames(1);
        let line = r.t.app.status.shown().to_string();
        assert!(line.contains("Something else went wrong"), "{line:?}");
        no_internal_text(&line, "beside an earlier error");
    }
}

/// A real-time bounce, every Measure and the sync settings need the transport stopped, and it is: what
/// is in the way is the device.
#[test]
fn what_needs_the_device_for_itself_names_a_dead_output() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = dead(death, "exclusive");
        let path = r.dir.join("Mix.wav");
        let said = |what: &str, text: Option<String>| {
            let text = text.unwrap_or_default();
            no_internal_text(&text, &format!("{death:?} {what}"));
            assert!(text.contains("Reconnect Device"), "{death:?} {what}: {text:?}");
        };
        let bounce = r.t.app.run("file.bounce_mix", json!({"path": path.to_string_lossy(), "mode": "realtime"}));
        said("bounce", bounce.err());
        r.t.frames(1);
        said("bounce line", Some(r.t.app.status.shown().to_string()));
        assert!(!path.exists());
        let params = json!({"path": path.to_string_lossy(), "mode": "realtime"});
        said("bounce dialog", r.t.app.realtime_blocker(&params));
        said("insert measure", r.t.app.measure_blocker());
        said("insert measure started", r.t.app.start_measure("Out 1-2", "In 1-2").err());
        said("loop measure started", r.t.app.start_loop_measure("Out 1-2", "In 1-2").err());
        said("external measure", r.t.app.external_measure_blocker(r.take));
        let track = r.take;
        said("external measure started", r.t.app.start_external_measure(track).err());
        let draft = r.t.app.ui.audio.clone();
        said("calibration", r.t.app.calibration_blocker(&draft));
        // An output reported gone while nothing ran ends nothing: the sync settings are taken then.
        match r.t.app.sync_not_exclusive() {
            None => assert_eq!(death, Death::AfterInput),
            refused => said("sync settings", refused),
        }
    }
}

/// A silent output ends playback where it stopped: MIDI Continue goes on from there once the device is
/// back, not from where an earlier playback had stopped.
#[test]
fn continue_after_a_reconnect_goes_on_where_the_silent_output_ended_the_playback() {
    let mut r = dead(Death::Playback, "continue");
    let ended = r.t.app.player.as_ref().unwrap().position();
    assert!(ended > 0);
    assert_eq!(r.t.app.retained(), ended);
    r.t.app.reconnect_with_player(true).unwrap();
    pump(&mut r, 5);
    assert_eq!(r.t.app.retained(), ended, "the reconnect keeps it");
    let from = r.t.app.retained();
    r.cmd("transport.play", json!({"from": from}));
    pump(&mut r, 20);
    assert!(r.t.app.is_playing() && r.t.app.position() > ended, "{} from {ended}", r.t.app.position());
}

/// The device's own remedies, which no line shows once it is back.
fn no_remedy(line: &str, what: &str) {
    assert!(!line.contains("Reconnect Device") && !line.contains("Plug it back") && !line.contains("Reopening the device"), "{what}: {line:?}");
}

/// Reconnect, as both of its buttons run it: the line about the device goes, the device that opened is
/// named, and what became of a recording stays before it.
#[test]
fn a_reconnect_names_the_device_that_opened_and_keeps_what_became_of_the_recording() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = died(death, "reconnected");
        let before = r.t.app.status.shown().to_string();
        assert!(before.contains("Reconnect Device"), "{death:?}: {before:?}");
        r.t.app.reconnect_audio_devices();
        pump(&mut r, 2);
        let line = r.t.app.status.shown().to_string();
        no_remedy(&line, &format!("{death:?}"));
        assert!(line.contains("Audio devices reopened: Focusrite USB ASIO."), "{death:?}: {line:?}");
        if death == Death::Playback {
            assert!(line.starts_with("Audio devices reopened"), "{line:?}");
        } else {
            let (file, _) = listed(&r);
            assert!(line.starts_with("Recording stopped: ") && line.contains(&*file.file_name().unwrap().to_string_lossy()), "{line:?}");
        }
    }
}

/// A reopen that a command needed, which says nothing of its own: the same, the device named.
#[test]
fn a_reopen_nobody_asked_for_names_the_device_that_opened() {
    for death in [Death::Playback, Death::Recording] {
        let mut r = died(death, "reopened");
        r.t.app.reconnect_with_player(false).unwrap();
        pump(&mut r, 2);
        let line = r.t.app.status.shown().to_string();
        no_remedy(&line, &format!("{death:?}"));
        assert!(line.contains("Audio device open: Focusrite USB ASIO.") && !line.contains("reconnected"), "{death:?}: {line:?}");
        assert_eq!(line.starts_with("Recording stopped: "), death == Death::Recording, "{line:?}");
    }
}

/// The reopen after a driver reset that ended a recording: what became of it stays through the reopen.
#[test]
fn the_reopen_after_a_driver_reset_keeps_what_became_of_the_recording() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "dead-reset-recording");
    r.t.app.status_age = crate::status::StatusAge::default();
    counting_in(&mut r, 20);
    assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::ResetRequested));
    r.t.frames(1);
    let line = r.t.app.status.shown().to_string();
    let (file, _) = listed(&r);
    let file = file.file_name().unwrap().to_string_lossy().into_owned();
    assert!(line.contains(&file) && line.contains("Reopening the device."), "{line:?}");
    for _ in 0..120 {
        pump(&mut r, 1);
        if r.t.app.reopen.reopened() > 0 {
            break;
        }
    }
    let line = r.t.app.status.shown().to_string();
    no_remedy(&line, "reopened");
    assert!(line.contains(&file) && line.contains("“Focusrite USB ASIO” reopened after the driver reset."), "{line:?}");
}

/// Reconnect on an output that died at rest, which nothing calls dead, with an edit the audio side never
/// took: the device is reopened, and nothing says that the session is still updating.
#[test]
fn a_reconnect_works_on_an_output_that_died_at_rest_after_an_edit() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "reconnect-at-rest");
    r.t.app.status_age = crate::status::StatusAge::default();
    pump(&mut r, 40);
    r.t.frames(WATCHDOG);
    r.cmd("track.new", json!({"kind": "audio", "name": "Edited"}));
    r.t.frames(2);
    assert!(!r.t.app.lifecycle.faulted, "nothing calls it dead");
    let opens = r.driver.opens().len();
    r.t.app.reconnect_audio_devices();
    assert!(r.driver.opens().len() > opens, "reopened: {}", r.t.app.status);
    pump(&mut r, 5);
    let line = r.t.app.status.shown().to_string();
    no_internal_text(&line, "reconnected");
    assert!(line.contains("Audio devices reopened"), "{line:?}");
    r.cmd("transport.play", json!({}));
    pump(&mut r, 20);
    assert!(r.t.app.is_playing(), "{}", r.t.app.status);
}

/// Use the current ports waits for a stopped transport; on a dead output it is the device that is named,
/// on the button and by the command.
#[test]
fn use_the_current_ports_names_a_dead_output() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = dead(death, "ports");
        let blocker = r.t.app.use_ports_blocker().unwrap_or_default();
        let error = r.t.app.run("setup.io_map", json!({"action": "use_current_ports"})).unwrap_err();
        for text in [&blocker, &error] {
            no_internal_text(text, &format!("{death:?}"));
            assert!(text.contains("Reconnect Device"), "{death:?}: {text:?}");
        }
        // The rest of the page is the document's and this machine's: it goes on.
        r.cmd("setup.io_map", json!({"action": "rename_path", "name": "Out 1-2", "direction": "output", "new_name": "Mains"}));
    }
}

/// What a save with something to say of its own says on a dead output: that the session is saved first.
#[test]
fn a_save_with_notes_on_a_dead_output_still_says_that_the_session_is_saved() {
    let ruled = "Session saved. The audio device has stopped. Recent changes to plug-in settings may not have been saved.";
    assert_eq!(crate::host::saved_with_stored_states(None), ruled);
    for note in ["Take 2 stays where it was", "Take 2 stays where it was."] {
        let line = crate::host::saved_with_stored_states(Some(note));
        assert_eq!(line, ruled.replacen("saved. ", "saved. Take 2 stays where it was. ", 1));
    }
}

/// The save question of Quit, New and Open says that plug-in settings may be missing from the save exactly
/// when the save would say so after it: the device has stopped and what the plug-ins have now cannot be
/// read. Not while the output works, not while the plug-ins still belong to the document, and not of a
/// session without any.
#[test]
fn the_save_question_says_when_plugin_settings_may_not_be_saved() {
    const PLAIN: &str = "Your changes are lost if you don't save them.";
    const WARNS: &str =
        "Your changes are lost if you don't save them. The audio device has stopped. Recent changes to plug-in settings may not be saved.";
    for command in ["app.quit", "session.new", "session.open"] {
        for (hosted, dies, edited, detail) in
            [(true, true, true, WARNS), (true, true, false, PLAIN), (true, false, true, PLAIN), (false, true, true, PLAIN)]
        {
            let what = format!("{command}: hosted {hosted}, dies {dies}, edited after {edited}");
            let mut r = rig(Reference::Heard, false, Clock::Degraded, "asks-dead");
            if hosted {
                host_gains(&r);
                let insert = transit_model::Insert::new("clap:test.dead846");
                r.t.app.engine.session_mut().track_mut(r.take).unwrap().mixer.inserts[0] = Some(insert);
            }
            r.cmd("track.new", json!({"kind": "audio", "name": "Before"}));
            pump(&mut r, 40);
            r.cmd("transport.play", json!({}));
            pump(&mut r, 20);
            if dies {
                r.t.frames(WATCHDOG);
                assert!(r.t.app.lifecycle.faulted, "{what}");
            }
            if edited {
                r.cmd("track.new", json!({"kind": "audio", "name": "After"}));
            }
            r.t.app.run_or_ask(command, json!({"path": "none"}));
            r.t.frames(2);
            assert!(matches!(r.t.app.dialog, Some(crate::Dialog::SaveChanges { .. })), "{what}");
            let layout = crate::chrome::modal_layout(&r.t.ctx, egui::Id::new("save_changes")).unwrap();
            assert_eq!(layout.detail_text.as_deref(), Some(detail), "{what}");
            // What the save then says agrees with it. A working output takes the edit first.
            if !dies {
                pump(&mut r, 2);
            }
            let path = r.dir.join("Asked.transit");
            r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
            assert_eq!(r.t.app.status.last_text().contains(crate::host::SAVED_WITH_STORED_STATES), detail == WARNS, "{what}");
        }
    }
}

/// Save chosen in the question before New or Open: the note of the save is on the line after the other
/// session is there, and the log has it.
#[test]
fn a_save_before_new_or_open_says_its_note_after_it() {
    for command in ["session.new", "session.open"] {
        let mut r = dead(Death::Playback, &format!("asked-{command}"));
        let mut insert = transit_model::Insert::new("clap:test.dead846");
        insert.set_state_bytes(b"stored");
        let other = r.dir.join("Other.transit");
        transit_engine::Engine::default().execute("session.save_as", &json!({"path": other.to_string_lossy()})).unwrap();
        r.t.app.engine.session_mut().track_mut(r.take).unwrap().mixer.inserts[0] = Some(insert);
        let path = r.dir.join("Asked.transit");
        r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
        r.cmd("track.new", json!({"kind": "audio", "name": "Edited"}));
        r.t.frames(1);
        crate::editors::tests::capture_log();
        let params = if command == "session.open" { json!({"path": other.to_string_lossy()}) } else { json!({}) };
        r.t.app.save_then(command, params);
        r.t.frames(1);
        assert_ne!(r.t.app.engine.path.as_deref(), Some(&*path.to_string_lossy()), "{command}: the other session is there");
        assert!(std::fs::read_to_string(&path).unwrap().contains("Edited"));
        let line = r.t.app.status.shown().to_string();
        assert!(line.contains("Session saved. ") && line.contains(crate::host::SAVED_WITH_STORED_STATES), "{command}: {line:?}");
        assert_eq!(line.matches("Session saved").count(), 1, "{line:?}");
        let logged = crate::editors::tests::logged();
        assert!(logged.iter().any(|l| l.contains("plug-in states stored last")), "{logged:?}");
    }
}

/// While the device waits to be reopened after a driver reset, what cannot be done says that.
#[test]
fn a_command_during_the_reopen_says_that_the_device_is_reopening() {
    for command in ["event.all_notes_off", "file.bounce", "note"] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, "dead-reopening");
        pump(&mut r, 10);
        assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::ResetRequested));
        r.t.frames(1);
        r.t.app.status.clear();
        if command == "note" {
            r.t.app.ui.keys.audition = true;
            let track = r.take;
            r.t.app.audition_for_test(track, 60);
        } else {
            let path = r.dir.join("Mix.wav");
            r.t.app.run(command, json!({"path": path.to_string_lossy()})).unwrap_err();
        }
        r.t.app.player_requests.show_error(&mut r.t.app.status);
        let line = r.t.app.status.shown().to_string();
        assert!(line.contains("is reopening after the driver reset"), "{command}: {line:?}");
    }
}

/// The recording inside a frozen Texture is the callback's: a save on a dead output keeps the one stored
/// last and says so, with an edit since and without.
#[test]
fn a_frozen_texture_is_saved_as_stored_and_the_line_says_so() {
    for edited in [false, true] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("dead-texture-{edited}"));
        let mut texture = transit_model::Insert::new("texture");
        texture.params.insert("freeze".into(), 1.0);
        r.t.app.engine.session_mut().track_mut(r.take).unwrap().mixer.inserts[0] = Some(texture);
        pump(&mut r, 20);
        r.cmd("transport.play", json!({}));
        pump(&mut r, 20);
        r.t.frames(WATCHDOG);
        assert!(r.t.app.lifecycle.faulted);
        if edited {
            r.cmd("track.new", json!({"kind": "audio", "name": "Edited"}));
        }
        let path = r.dir.join("Texture.transit");
        r.cmd("session.save_as", json!({"path": path.to_string_lossy(), "replace": true}));
        r.t.frames(1);
        let line = r.t.app.status.shown().to_string();
        let said = if edited { crate::host::SAVED_WITH_STORED_STATES } else { "stored state kept" };
        assert!(line.contains(said), "{edited}: {line:?}");
    }
}
