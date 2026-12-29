//! #846: the musician's Stop in a count-in whose input has failed keeps the audio and names the input,
//! on a healthy output; a slow screen is no failure; and what is said after such a Stop stays true.
use super::*;
use crate::host::lifecycle::TransportPhase;
use std::time::Duration;

/// Blocks of about one second: well past any gap between two blocks, short of the 2 s watchdogs.
const A_SECOND: usize = 188;

/// One driver block with no host frame after it, of the input, the output or both.
fn block(r: &mut Rig, input: bool, output: bool) {
    let (value, block) = (signal(r.block), r.block);
    let driver = &r.driver;
    std::thread::scope(|s| {
        s.spawn(|| {
            if input {
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                assert!(driver.pump_capture(256, stamp(Clock::Degraded, block, false), format, source));
            }
            if output {
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(Clock::Degraded, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            }
        })
        .join()
        .unwrap();
    });
    r.block += 1;
    if input {
        r.input_pumped(Clock::Degraded);
    }
}

/// Everything asked of the output is answered, with both directions running.
fn settle(r: &mut Rig) {
    pump(r, 40);
    assert_eq!(r.t.app.lifecycle.phase, TransportPhase::Stopped);
    assert!(crate::host::testing::requests_idle(&r.t.app));
}

/// The input's driver has said that it is gone, or must be reset, and Stop is taken before the host has
/// looked at the input again: the audio up to there is kept, and the line names the input's failure.
#[test]
fn a_stop_that_outruns_the_hosts_look_at_a_dead_input_keeps_the_audio() {
    for (tag, error, cause) in
        [("gone", ab::StreamError::DeviceNotAvailable, "was disconnected"), ("reset", ab::StreamError::ResetRequested, "reset")]
    {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-input-{tag}"));
        let armed = counting_in(&mut r, 20);
        let end = r.block;
        assert!(inject(&r.driver, ab::Direction::Input, error), "{tag}");
        r.cmd("transport.stop", json!({}));
        assert!(r.t.app.take_plan.is_none(), "{tag}: the pass ended");
        r.t.frames(1);
        let status = r.t.app.status.last_text();
        assert!(status.starts_with("Recording ") && status.contains(cause), "{tag}: {status}");
        assert!(!status.contains("recording is complete"), "{tag}: {status}");
        holds(&r, armed, end);
    }
}

/// A separate input stops sending in the count-in and its driver says nothing, the output counts on,
/// and the musician presses Stop a second later, before the watchdog: kept, with the input named, and
/// nothing said to be complete. The same for each command that cancels.
#[test]
fn a_stop_in_a_count_in_whose_input_is_silent_keeps_the_audio_and_says_so() {
    for command in ["transport.stop", "transport.pause", "transport.toggle", "transport.record"] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-input-silent-{command}"));
        let armed = counting_in(&mut r, 20);
        let end = r.block;
        for _ in 0..A_SECOND {
            block(&mut r, false, true);
            r.t.frames(1);
        }
        assert!(r.t.app.take_plan.is_some(), "{command}: the watchdog has not fired");
        r.cmd(command, json!({}));
        assert!(r.t.app.take_plan.is_none(), "{command}: the pass ended");
        r.t.frames(1);
        let status = r.t.app.status.last_text();
        assert!(status.starts_with("Recording stopped: ") && status.contains("was sending no audio"), "{command}: {status}");
        assert!(!status.contains("recording is complete"), "{command}: {status}");
        holds(&r, armed, end);
    }
}

/// Both directions fail and only the host's clock shows it: one line, about the recording, that names
/// both and says once where the audio is.
#[test]
fn a_stop_in_a_count_in_with_both_directions_silent_names_both() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-both-silent");
    let armed = counting_in(&mut r, 20);
    let end = r.block;
    r.t.frames(A_SECOND);
    r.cmd("transport.stop", json!({}));
    r.t.frames(WATCHDOG);
    let status = r.t.app.status.last_text();
    assert!(status.contains("was sending no audio") && status.contains("stopped asking for audio"), "{status}");
    assert_eq!(status.matches("Recording stopped: ").count(), 1, "{status}");
    assert_eq!(r.t.app.lifecycle.phase, TransportPhase::Stopped);
    holds(&r, armed, end);
}

/// A frame that takes `ms` milliseconds, in which both directions deliver a block; `stop`: the Play/Stop
/// key is pressed in it. As in the window, the frame looks at the devices first and handles the key
/// after that, with no block in between.
fn slow_frame(r: &mut Rig, ms: u64, stop: bool) {
    r.t.app.test_watch.as_ref().unwrap().advance(Duration::from_millis(ms));
    block(r, true, true);
    if stop {
        play_stop_key(r);
    }
    r.t.frames(1);
}

/// The Play/Stop key is pressed: the next frame handles it, after its look at the devices.
fn play_stop_key(r: &mut Rig) {
    let (key, modifiers) = (egui::Key::Space, egui::Modifiers::NONE);
    r.t.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
}

/// Both devices are healthy, and the frame is slow: on a screen of five frames a second, in the one
/// frame that hung, and in the frame after it. The musician's Play/Stop key discards the count-in as at
/// any other rate, and nothing is said of a device.
#[test]
fn a_cancel_on_a_slow_screen_still_keeps_nothing() {
    for (tag, before, last) in [("slow", 200, 200), ("hung", 5, 400), ("after", 400, 5)] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-slow-{tag}"));
        counting_in(&mut r, 20);
        let take = r.t.app.take_plan.as_ref().unwrap().takes[0].path.clone();
        slow_frame(&mut r, before, false);
        slow_frame(&mut r, before, false);
        assert!(r.t.app.take_plan.is_some(), "{tag}: still counting in");
        slow_frame(&mut r, last, true);
        assert!(r.t.app.take_plan.is_none(), "{tag}: the key ended the pass");
        settle(&mut r);
        assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new(), "{tag}: {}", r.t.app.status.last_text());
        assert!(!transit_model::refused_start_file(&take).exists(), "{tag}: no file is left");
    }
}

/// The application hangs for ten seconds in the count-in, and the musician's Stop is the first thing it
/// handles after that. Whether the devices died meanwhile, a block after the last look at them, or run
/// as before, it cannot tell: the audio is kept, and the line says that, not that a device sent nothing.
/// By the key, which a frame handles after its look, and by a learned button, which it handles before.
/// A dead output is then found, and said after it.
#[test]
fn a_stop_after_a_hang_keeps_the_count_in_and_says_that_nothing_is_known_of_the_devices() {
    for (tag, dead, button) in [("dead", true, false), ("healthy", false, false), ("dead-button", true, true), ("healthy-button", false, true)] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-hang-{tag}"));
        count_in_stop::learn_stop(&mut r);
        let armed = counting_in(&mut r, 20);
        block(&mut r, true, true);
        r.t.app.test_watch.as_ref().unwrap().advance(Duration::from_secs(10));
        if !dead {
            block(&mut r, true, true);
        }
        let end = r.block;
        if button {
            count_in_stop::learned_stop(&mut r);
        } else {
            play_stop_key(&mut r);
        }
        r.t.frames(1);
        assert!(r.t.app.take_plan.is_none(), "{tag}: the pass ended");
        r.t.frames(1);
        holds(&r, armed, end);
        let status = r.t.app.status.last_text();
        assert!(status.starts_with("Recording kept: ") && status.contains("could not confirm that the audio device was running"), "{tag}: {status}");
        assert!(!status.contains("sending no audio") && !status.contains("recording is complete"), "{tag}: {status}");
        if dead {
            r.t.frames(WATCHDOG);
            let status = r.t.app.status.last_text();
            assert!(status.starts_with("Recording kept: ") && status.contains("stopped asking for audio"), "{tag}: {status}");
        } else {
            settle(&mut r);
            assert_eq!(r.t.app.status.last_text(), status, "{tag}: nothing is wrong");
        }
        holds(&r, armed, end);
    }
}

/// Only MIDI is armed, and Stop ends its count-in after a hang: nothing was recorded, and the line does
/// not say that a recording was kept.
#[test]
fn a_midi_count_in_stopped_after_a_hang_is_not_said_to_be_kept() {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "count-in-hang-midi");
    let (take, keys) = (r.take, r.keys.unwrap());
    r.cmd("mix.record_arm", json!({"tracks": [take.0], "value": false}));
    r.cmd("mix.record_arm", json!({"tracks": [keys.0], "value": true}));
    counting_in(&mut r, 20);
    r.t.app.test_watch.as_ref().unwrap().advance(Duration::from_secs(10));
    block(&mut r, true, true);
    play_stop_key(&mut r);
    r.t.frames(2);
    let status = r.t.app.status.last_text();
    assert!(!status.contains("Recording kept") && status.ends_with("Nothing was recorded."), "{status}");
    assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new());
}

/// After the hang the devices are seen to run, a block after the first look: a Stop from then on
/// discards the count-in as ever. When no block follows, it does not, for as long as that lasts.
#[test]
fn a_hang_is_over_with_the_first_block_after_it() {
    for (tag, runs) in [("runs", true), ("dead", false)] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-hang-over-{tag}"));
        let armed = counting_in(&mut r, 20);
        block(&mut r, true, true);
        let end = r.block;
        r.t.app.test_watch.as_ref().unwrap().advance(Duration::from_secs(10));
        r.t.frames(2);
        if runs {
            pump(&mut r, 1);
        }
        assert!(r.t.app.take_plan.is_some(), "{tag}: still counting in");
        play_stop_key(&mut r);
        r.t.frames(1);
        assert!(r.t.app.take_plan.is_none(), "{tag}: the pass ended");
        if runs {
            settle(&mut r);
            assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new(), "{}", r.t.app.status.last_text());
        } else {
            r.t.frames(1);
            holds(&r, armed, end);
        }
    }
}

/// The output is silent, the input goes, and Stop ends the count-in: the input's line says what became
/// of the recording. When another message has taken its place by the time the output's silence is a
/// stall, that is said of the output alone, never that a take is kept up to there.
#[test]
fn an_output_found_dead_after_the_inputs_line_is_gone_says_nothing_of_the_recording() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-input-then-output");
    let armed = counting_in(&mut r, 20);
    pump_input(&mut r, A_SECOND);
    let end = r.block;
    assert!(inject(&r.driver, ab::Direction::Input, ab::StreamError::DeviceNotAvailable));
    r.cmd("transport.stop", json!({}));
    r.t.frames(1);
    assert!(r.t.app.status.last_text().starts_with("Recording stopped: "), "{}", r.t.app.status.last_text());
    holds(&r, armed, end);
    r.t.app.status.set("Something else");
    r.t.frames(WATCHDOG);
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Audio output: ") && status.contains("stopped asking for audio"), "{status}");
}

/// The output dies in plain playback, with nothing recorded and no Stop on its way: the line that names
/// the device and says what to do stays. The runtime's refusal of the host's own Stop does not take it.
#[test]
fn an_output_that_dies_in_plain_playback_is_named_and_stays_named() {
    // A device the driver reports as gone is no longer playing when the host looks at it.
    for (tag, start, end) in [
        ("gone", "Audio output: ", "was disconnected. Plug it back in, then use Audio \u{203a} Reconnect Device."),
        ("stalled", "Playback stopped: ", "stopped asking for audio. Use Audio \u{203a} Reconnect Device."),
    ] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("playback-dead-output-{tag}"));
        pump(&mut r, 10);
        r.cmd("transport.play", json!({}));
        pump(&mut r, 20);
        assert!(r.t.app.engine.transport.playing, "{tag}");
        if tag == "gone" {
            assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
            r.t.frames(3);
        } else {
            r.t.frames(WATCHDOG);
        }
        let status = r.t.app.status.last_text();
        assert!(status.starts_with(start) && status.ends_with(end), "{tag}: {status}");
        assert_eq!(r.t.app.lifecycle.phase, TransportPhase::Stopped, "{tag}: playing {}", r.t.app.engine.transport.playing);
    }
}

/// An ordinary recording, a hang of the screen, and Stop before the next look: only the take writer,
/// which goes on hearing the input meanwhile, says whether the input was silent. It was not, so the
/// recording is known to be complete.
#[test]
fn a_stop_after_a_hang_in_an_ordinary_recording_leaves_it_known_to_be_complete() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "recording-hang");
    counting_in(&mut r, 20);
    pump(&mut r, WATCHDOG);
    assert!(matches!(r.t.app.lifecycle.phase, TransportPhase::Recording { .. }), "{:?}", r.t.app.lifecycle.phase);
    r.t.app.test_watch.as_ref().unwrap().advance(Duration::from_millis(500));
    r.cmd("transport.stop", json!({}));
    pump(&mut r, 10);
    assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new(), "placed");
    let files = r.t.app.recorder.as_ref().expect("the input stays open").files();
    assert!(!files.is_empty() && files.iter().all(|file| file.capture.known), "{files:?}");
}

/// A Stop that came when the output had asked for no block for a while keeps the audio, and the output
/// then takes it: nothing was wrong with it. When that output fails later, no recording is said to have stopped.
#[test]
fn a_stop_the_output_took_after_all_is_not_said_of_a_later_failure() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-late-block");
    counting_in(&mut r, 20);
    r.t.app.test_watch.as_ref().unwrap().advance(Duration::from_millis(150));
    block(&mut r, true, false);
    r.cmd("transport.stop", json!({}));
    let _ = listed(&r);
    settle(&mut r);
    r.t.app.status.set("Something else");
    assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
    r.t.frames(1);
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Audio output: ") && status.contains("was disconnected"), "{status}");
}

/// The line about a recording that has aged out is not brought back by a later failure.
#[test]
fn a_line_that_aged_out_is_not_said_again_before_a_later_failure() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-aged-line");
    r.t.app.status_age = crate::status::StatusAge::default();
    counting_in(&mut r, 20);
    assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::DeviceNotAvailable));
    r.t.frames(1);
    assert!(r.t.app.status.shown().starts_with("Recording stopped: "), "{}", r.t.app.status.shown());
    // Ten seconds of frames: the line stays eight.
    r.t.frames(600);
    assert_eq!(r.t.app.status.shown(), "");
    assert!(inject(&r.driver, ab::Direction::Input, ab::StreamError::DeviceNotAvailable));
    r.t.frames(1);
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Audio input: "), "{status}");
}

/// The sync source is followed for its transport, and its Stop ends the count-in: the audio is kept,
/// and the line that names the device still says where.
#[test]
fn a_followed_sources_stop_in_the_count_in_says_where_the_audio_is() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-followed");
    let fake = transit_midi_io::fake::Fake::default();
    let drum = fake.add_input("Drum");
    let midi = r.t.app.player.as_mut().unwrap().enable_midi_stepped_for_test(fake.io(), 1_000_000_000);
    let until = |r: &mut Rig, what: &str, done: &dyn Fn(&crate::StudioApp) -> bool| {
        transit_rt::testing::stall::until(what, || {
            pump(r, 1);
            midi.settle();
            done(&r.t.app)
        });
    };
    until(&mut r, "the input is enumerated", &|app| app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    let port = json!({"backend": drum.backend.as_str(), "name": drum.name, "ordinal": drum.ordinal, "id": drum.id});
    r.cmd("midi.sync_input", json!({"port": port, "mode": "transport"}));
    until(&mut r, "following", &|app| app.follow_view(&app.sync_world()).state == "following");
    until(&mut r, "the followed port is open", &|app| {
        app.player.as_ref().unwrap().midi_guard_view().is_some_and(|guard| guard.source_opening.is_some())
    });
    let armed = counting_in(&mut r, 20);
    let end = r.block;
    let (generation, cutoff) = r.t.app.player.as_ref().unwrap().midi_guard_view().unwrap().source_opening.unwrap();
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: 0, seq: cutoff + 1 };
    raw.bytes[0] = 0xfc;
    r.t.app.dispatch_midi_buttons(vec![transit_playback::ButtonEvent { device: "Drum".into(), generation, raw }]);
    assert!(r.t.app.take_plan.is_none(), "the pass ended: {}", r.t.app.status.last_text());
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Transport from Drum: Stop"), "{status}");
    holds(&r, armed, end);
}
