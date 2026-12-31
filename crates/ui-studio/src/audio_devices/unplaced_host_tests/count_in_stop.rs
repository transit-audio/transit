//! #846: who may discard a count-in's audio, and when. Only the musician's own cancel does, and only
//! while the output is known to deliver: a count-in whose clicks stopped because the output died is no
//! count-in the musician could cancel. A device's own Stop is not the musician's either. And what is
//! said when an interface goes away with both its directions.
use super::*;
use crate::host::lifecycle::TransportPhase;

/// Blocks of about one second: well past any gap between two blocks, short of the 2 s watchdog.
const A_SECOND: usize = 188;

/// Input blocks, with no output, until the host has nothing left to wait for.
fn settle_without_output(r: &mut Rig) {
    for _ in 0..WATCHDOG {
        if r.t.app.lifecycle.phase == TransportPhase::Stopped && crate::host::testing::requests_idle(&r.t.app) {
            return;
        }
        pump_input(r, 1);
    }
    panic!("the transport is stuck in {:?}: {}", r.t.app.lifecycle.phase, r.t.app.status.last_text());
}

/// The output stops calling back in the count-in, and the musician presses Stop a second later,
/// before the watchdog has said anything: the audio is kept, the transport comes to rest, and the line
/// says what is wrong with the output and where the file is. The same for each command that cancels.
#[test]
fn a_stop_in_a_count_in_whose_output_is_dead_keeps_the_audio_and_ends() {
    for command in ["transport.stop", "transport.pause", "transport.toggle", "transport.record"] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-dead-{command}"));
        let armed = counting_in(&mut r, 20);
        pump_input(&mut r, A_SECOND);
        assert!(r.t.app.take_plan.is_some(), "{command}: the watchdog has not fired");
        let end = r.block;
        r.cmd(command, json!({}));
        assert!(r.t.app.take_plan.is_none(), "{command}: the pass ended");
        holds(&r, armed, end);
        settle_without_output(&mut r);
        holds(&r, armed, end);
        let status = r.t.app.status.last_text();
        assert!(status.starts_with("Recording stopped: ") && status.contains("stopped asking for audio"), "{command}: {status}");
        assert!(!status.contains("faulted"), "{command}: {status}");
    }
}

/// The driver has said that the output is gone, or must be reset, and Stop is taken before the host
/// has looked at the output again: kept, and said, as if the host had seen it first.
#[test]
fn a_stop_that_outruns_the_hosts_look_at_a_dead_output_keeps_the_audio() {
    for (tag, error, cause) in [
        ("gone", ab::StreamError::DeviceNotAvailable, "was disconnected"),
        ("reset", ab::StreamError::ResetRequested, "reset"),
        ("stalled", ab::StreamError::Stalled, "driver"),
    ] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-window-{tag}"));
        let armed = counting_in(&mut r, 20);
        let end = r.block;
        assert!(inject(&r.driver, ab::Direction::Output, error), "{tag}");
        let _ = r.t.app.run("transport.stop", json!({}));
        r.t.frames(1);
        assert!(r.t.app.take_plan.is_none(), "{tag}: the pass ended");
        let status = r.t.app.status.last_text();
        assert!(status.to_lowercase().contains(cause), "{tag}: {status}");
        holds(&r, armed, end);
        assert!(crate::host::testing::requests_idle(&r.t.app), "{tag}: {:?}", r.t.app.lifecycle.phase);
    }
}

/// The interface goes away while a take records, its output and its input reported together, or one
/// a few frames after the other: the line that says why the recording stopped, and what became of the
/// take, stays, whatever else is said beside it.
#[test]
fn an_interface_that_loses_both_directions_keeps_the_line_about_the_recording() {
    for (tag, first, second, apart) in [
        ("together", ab::Direction::Output, ab::Direction::Input, 0),
        ("output-first", ab::Direction::Output, ab::Direction::Input, 3),
        ("input-first", ab::Direction::Input, ab::Direction::Output, 3),
    ] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("both-gone-{tag}"));
        let armed = counting_in(&mut r, 20);
        let end = r.block;
        assert!(inject(&r.driver, first, ab::StreamError::DeviceNotAvailable), "{tag}");
        r.t.frames(apart);
        assert!(inject(&r.driver, second, ab::StreamError::DeviceNotAvailable), "{tag}");
        r.t.frames(10);
        assert!(r.t.app.take_plan.is_none(), "{tag}: the pass ended");
        let status = r.t.app.status.last_text();
        assert!(status.starts_with("Recording stopped: "), "{tag}: {status}");
        assert_eq!(status.matches("Recording stopped: ").count(), 1, "{tag}: {status}");
        assert!(!status.contains("faulted"), "{tag}: {status}");
        holds(&r, armed, end);
    }
}

/// A message of the controller "Pads", as the driver delivered it.
fn pads(r: &mut Rig, bytes: &[u8]) {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: u8::try_from(bytes.len()).unwrap(), host_arrival_ns: 0, seq: 0 };
    raw.bytes[..bytes.len()].copy_from_slice(bytes);
    r.t.app.test_midi_buttons.push(transit_playback::ButtonEvent { device: "Pads".into(), generation: 1, raw });
}

/// A drum machine that reaches its end sends Stop by itself (MIDI Stop, or MMC Stop): it is not the
/// musician who cancels the count-in, so the audio is kept. MMC Pause and Record Exit are a device's too.
#[test]
fn a_stop_from_a_device_in_the_count_in_keeps_the_audio() {
    let mmc = |command: u8| vec![0xf0, 0x7f, 0x7f, 0x06, command, 0xf7];
    let messages = [("fc", vec![0xfc]), ("mmc-stop", mmc(0x01)), ("mmc-pause", mmc(0x09)), ("mmc-record-exit", mmc(0x07))];
    for (tag, bytes) in messages {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-device-{tag}"));
        let armed = counting_in(&mut r, 20);
        let end = r.block;
        pads(&mut r, &bytes);
        pump(&mut r, 1);
        assert!(r.t.app.take_plan.is_none(), "{tag}: the pass ended");
        ended(&mut r);
        holds(&r, armed, end);
    }
}

/// A note of the controller "Pads" is taught to be the application's Stop.
pub(super) fn learn_stop(r: &mut Rig) {
    let source = transit_model::MidiSource { port: "Pads".into(), channel: None, kind: transit_model::SourceKind::Note, number: 60 };
    let mapping = transit_model::Mapping::new(source, transit_model::TransportControl::Stop.target());
    let prefs = transit_model::TransportPrefs { mappings: vec![mapping], ..Default::default() };
    r.t.app.ui.midi_transport.insert("Pads".into(), prefs);
}

/// That button is pressed: the next frame handles it, before its look at the devices.
pub(super) fn learned_stop(r: &mut Rig) {
    pads(r, &[0x90, 60, 100]);
}

/// A button the musician taught the application is pressed by hand: it cancels the count-in as the
/// Stop on the screen does, and nothing is kept.
#[test]
fn a_learned_stop_button_cancels_the_count_in_and_keeps_nothing() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-learned");
    learn_stop(&mut r);
    counting_in(&mut r, 20);
    let take = r.t.app.take_plan.as_ref().unwrap().takes[0].path.clone();
    learned_stop(&mut r);
    pump(&mut r, 1);
    assert!(r.t.app.take_plan.is_none(), "the pass ended");
    ended(&mut r);
    assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new());
    assert!(!transit_model::refused_start_file(&take).exists(), "no file is left");
}

/// A count-in of four seconds on a healthy output: the watchdog's 2 s pass in it, and nothing is said
/// or ended; the recording then begins.
#[test]
fn a_long_count_in_on_a_healthy_output_outlives_the_watchdog() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-long");
    a_long_count_in_begins_its_recording(&mut r);
    stop_places_the_take(&mut r);
}

/// The same with the input clock's worker at the scheduler's worst until the recording has begun: it
/// runs only while the rig waits for it. The recording starts about 760 blocks after the input opened,
/// and the worker's lane holds 128 observations: a rig that pumped on without waiting would lose the
/// observation of the start's own block, and the product would refuse to place that start (no usable
/// timing) and keep the take unplaced. The rig's pumps wait for the worker every few blocks, so
/// nothing is dropped, and the take is placed however the worker is scheduled.
#[test]
fn a_long_count_in_is_placed_when_the_clock_worker_runs_only_while_the_rig_waits() {
    use transit_playback::device_clock::held;
    let gate = held::WorkerGate::default();
    let _installed = held::install(&gate);
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-long-held");
    let held = crate::audio_devices_tests::placement_rig::hold_the_worker_between_waits(&gate);
    a_long_count_in_begins_its_recording(&mut r);
    drop(held);
    stop_places_the_take(&mut r);
    let report = r.t.app.recorder.as_mut().and_then(transit_playback::record::Recorder::clock_report).expect("the input's clock");
    assert_eq!(report.publication.dropped, 0, "no observation was dropped");
}

fn a_long_count_in_begins_its_recording(r: &mut Rig) {
    r.t.app.ui.count_in = true;
    r.t.app.ui.count_in_bars = 2;
    pump(r, 10);
    r.cmd("transport.record", json!({}));
    pump(r, WATCHDOG);
    assert!(r.t.app.player.as_ref().unwrap().count_in().is_some(), "still counting in after more than 2 s");
    assert!(r.t.app.take_plan.is_some(), "{}", r.t.app.status.last_text());
    pump(r, WATCHDOG);
    assert!(matches!(r.t.app.lifecycle.phase, TransportPhase::Recording { .. }), "{:?}", r.t.app.lifecycle.phase);
}

fn stop_places_the_take(r: &mut Rig) {
    r.cmd("transport.stop", json!({}));
    pump(r, 10);
    assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new(), "placed");
}

/// What is no longer said of an output whose recording ended is that output's alone: once another
/// Player is installed, a fault of that one is said as any.
#[test]
fn a_fault_of_the_player_after_a_dead_output_is_said() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "dead-output-replaced");
    let armed = counting_in(&mut r, 20);
    let end = r.block;
    for _ in 0..WATCHDOG {
        if r.t.app.take_plan.is_none() {
            break;
        }
        pump_input(&mut r, 1);
    }
    assert!(r.t.app.take_plan.is_none(), "the watchdog ended the pass");
    holds(&r, armed, end);
    r.t.app.reconnect_with_player(false).unwrap();
    r.t.frames(2);
    let fault = transit_playback::PlayerError::Faulted.to_string();
    assert!(!r.t.app.status.last_text().contains(&fault));
    r.t.app.player.as_ref().unwrap().fault_runtime();
    assert_eq!(r.t.app.run("transport.play", json!({})).unwrap_err(), fault);
    assert!(r.t.app.status.last_text().contains(&fault), "{}", r.t.app.status.last_text());
}
