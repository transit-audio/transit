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
fn host_gains(r: &Rig) {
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

/// The line about the device goes when the device is back; what became of a recording stays.
#[test]
fn a_reconnect_takes_the_remedy_off_the_line() {
    for death in [Death::Playback, Death::Recording, Death::AfterInput] {
        let mut r = died(death, "reconnected");
        let before = r.t.app.status.shown().to_string();
        assert!(before.contains("Reconnect Device"), "{death:?}: {before:?}");
        r.t.app.reconnect_with_player(true).unwrap();
        pump(&mut r, 2);
        let line = r.t.app.status.shown().to_string();
        assert!(!line.contains("Reconnect Device") && line.contains("Audio device reconnected."), "{death:?}: {line:?}");
        if death != Death::Playback {
            let (file, _) = listed(&r);
            assert!(line.starts_with("Recording stopped: ") && line.contains(&*file.file_name().unwrap().to_string_lossy()), "{line:?}");
        }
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
