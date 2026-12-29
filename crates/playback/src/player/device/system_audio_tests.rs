//! System Audio beside a whole fake device: the loopback capture, the input callback that widens
//! the device's input with its pair, the take, and the Player's output. The Player decides
//! whether the pair is heard from the render endpoint its output opened and the one the capture
//! records; these run that decision through the opens and reopens that change either.

use super::tests::fake_factory;
use super::*;
use crate::monitor_path::MonitorSettings;
use crate::record::Recorder;
use crate::system_audio::{Monitoring, open_on};
use ab::fake::{FakeBackend, SliceSink, SliceSource};
use transit_model::{ChannelFormat, Route, SYSTEM_AUDIO_PATH, TrackId, TrackKind};

const BLOCK: usize = 480;

fn stereo() -> ab::Format {
    ab::Format::new(48_000, 2, ab::SampleFormat::F32)
}

/// A shared render endpoint `name` of `system` with two inputs of its own and a loopback.
fn endpoint(system: &str, name: &str) -> FakeBackend {
    FakeBackend::new(stereo()).named(system, name).with_capture(2, false).with_loopback(stereo())
}

/// An armed stereo track recording System Audio at `fader_db`, playing to Main.
fn session(fader_db: f32) -> (Arc<Session>, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Sampled"));
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.record_arm, m.input, m.volume_db) = (true, Route::Hardware(SYSTEM_AUDIO_PATH.into()), fader_db);
    (Arc::new(s), t)
}

fn player_on(device: &FakeBackend, session: &Arc<Session>, kind: NativeKind) -> Player {
    Player::open_native_kind(Arc::clone(session), &AudioConfig::default(), device, &fake_factory(false), kind).unwrap()
}

/// The input of `device`, started, with System Audio capturing `output` (`None`: the default
/// output of this moment) through `device`'s audio system.
fn input_of(device: &FakeBackend, output: Option<&str>) -> Recorder {
    let plan = ab::Backend::plan_capture(device, &ab::InputWish::default()).unwrap();
    let mut recorder = Recorder::build(device, &plan.endpoint, &plan.attempts[0], None, None, true).unwrap();
    recorder.start().unwrap();
    recorder.attach_system_audio(open_on(device, output));
    recorder
}

/// One loopback packet of `pair` (interleaved stereo) into `input`'s capture, one input block
/// of silence on the device's own inputs, one render block of `output`, one service step. The
/// render block, interleaved stereo.
fn block(input: &FakeBackend, output: &FakeBackend, player: &Player, pair: &[f32]) -> Vec<f32> {
    assert!(input.pump_loopback(BLOCK, &mut SliceSource { data: pair, channels: 2 }));
    let own = vec![0.0f32; BLOCK * 2];
    assert!(input.pump_capture(BLOCK, ab::Stamp::INVALID, stereo(), &mut SliceSource { data: &own, channels: 2 }));
    let mut out = vec![0.0f32; BLOCK * 2];
    assert!(output.pump_render(BLOCK, ab::Stamp::INVALID, &mut SliceSink { data: &mut out, channels: 2 }));
    player.service().unwrap();
    out
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}

/// The loudest output sample over `blocks` blocks of a steady 0.5 on the pair.
fn loudest(input: &FakeBackend, output: &FakeBackend, player: &Player, blocks: usize) -> f32 {
    let pair = vec![0.5f32; BLOCK * 2];
    (0..blocks).fold(0.0, |m, _| m.max(peak(&block(input, output, player, &pair))))
}

/// The pair's scripted samples from frame `from`: a ramp that never repeats or touches zero,
/// exact in a take file (left; right is its negative).
fn ramp(from: usize) -> Vec<f32> {
    (from..from + BLOCK).flat_map(|n| [(n + 1) as f32 / 65_536.0, -((n + 1) as f32) / 65_536.0]).collect()
}

/// A pass of 40 blocks of the ramp on the pair, recorded by the armed track, on a session
/// playing to "Speakers" while the system's default output is `default_output`. The take's
/// channels, the loudest output sample, the armed track's meter peak and what the input says.
fn recorded(default_output: &str) -> (Vec<Vec<f32>>, f32, f32, Option<Monitoring>) {
    let device = endpoint("WASAPI", "Speakers");
    device.set_default_output(default_output, default_output);
    let (s, t) = session(0.0);
    let player = player_on(&device, &s, NativeKind::Wasapi);
    let mut recorder = input_of(&device, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    let dir = transit_test_support::TestDir::new(&format!("system-audio-own-output-{default_output}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    recorder.arm(vec![(t, vec![2, 3], dir.join("take.wav"))]).unwrap();
    let (mut loud, mut meter) = (0.0f32, 0.0f32);
    for k in 0..40 {
        loud = loud.max(peak(&block(&device, &device, &player, &ramp(k * BLOCK))));
        meter = meter.max(player.meters().unwrap().tracks.get(&t).map_or(0.0, |m| m.peak[0]));
    }
    let said = recorder.system_audio_monitoring();
    assert_eq!(recorder.system_audio_report().monitoring, said.unwrap(), "Audio Devices reads the same answer");
    let (takes, problem) = recorder.finish();
    assert_eq!(problem, None);
    let take = transit_audio_io::decode(&std::fs::read(&takes[0].1).unwrap(), None).unwrap().1.channels;
    let _ = std::fs::remove_dir_all(&dir);
    (take, loud, meter, said)
}

/// The requirement in one pass: System Audio of the session's own output is recorded sample for
/// sample and metered on its track while the output stays silent; the same pass with the capture
/// on another output is heard and leaves the same take.
#[test]
fn system_audio_of_the_sessions_own_output_is_recorded_and_metered_but_never_heard() {
    let (own, own_loud, own_meter, own_said) = recorded("Speakers");
    assert_eq!(own_said, Some(Monitoring::OwnOutput));
    assert_eq!(own_loud, 0.0, "not one sample of the pair reaches the output it records");
    assert!(own_meter > 0.05, "the armed track's meter shows the input it records: {own_meter}");
    // The take holds the scripted samples, in order, unchanged.
    let first = own[0].iter().position(|x| *x != 0.0).expect("the take holds the pair");
    let kept = &own[0][first..];
    assert!(kept.len() >= 30 * BLOCK, "the take holds the pass: {} frames", kept.len());
    let start = (kept[0] * 65_536.0) as usize;
    assert!(start >= 1 && kept[0] == start as f32 / 65_536.0, "a scripted sample: {}", kept[0]);
    for (i, (left, right)) in kept.iter().zip(&own[1][first..]).enumerate() {
        let expected = (start + i) as f32 / 65_536.0;
        assert!(*left == expected && *right == -expected, "take frame {i}: ({left}, {right}), captured ({expected}, {})", -expected);
    }
    let (other, other_loud, _, other_said) = recorded("Headphones");
    assert_eq!(other_said, Some(Monitoring::Heard));
    assert!(other_loud > 0.05, "a capture of another output is monitored as any input: {other_loud}");
    assert_eq!(own, other, "the take is the same samples whether the pair is heard or not");
}

/// The loop itself, through the loopback capture's own path: every render block comes back as
/// the next loopback packet beside what the computer plays, the armed track's fader at +6 dB.
/// `default_output` is where the system's default output is when the capture opens.
fn looped(default_output: &str, blocks: usize) -> Vec<f32> {
    let device = endpoint("WASAPI", "Speakers");
    device.set_default_output(default_output, default_output);
    let (s, _) = session(6.0);
    let player = player_on(&device, &s, NativeKind::Wasapi);
    let recorder = input_of(&device, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    let mut back = vec![0.0f32; BLOCK * 2];
    let mut peaks = Vec::with_capacity(blocks);
    for _ in 0..blocks {
        let pair: Vec<f32> = back.iter().map(|x| x + 0.05).collect();
        back = block(&device, &device, &player, &pair);
        peaks.push(peak(&back));
    }
    peaks
}

#[test]
fn the_output_never_comes_back_through_system_audio_of_itself() {
    let own = looped("Speakers", 400);
    assert!(own.iter().all(|p| *p == 0.0), "the session's output stays silent: loudest {}", peak(&own));
    // The same harness with the capture judged to record another output: the loop closes and
    // the output climbs to full scale and stays there. This is what the rule prevents.
    let other = looped("Headphones", 400);
    assert!(other[396..].iter().all(|p| *p >= 1.0), "heard, the returned output reaches full scale: {:?}", &other[396..]);
}

/// Each stream resolves the default output when it opens and stays on that endpoint. The answer
/// is made again whenever an input is handed to an output, from what each resolved.
#[test]
fn a_changed_default_output_is_judged_at_every_open_of_either_side() {
    let speakers = endpoint("WASAPI", "Speakers");
    let (s, _) = session(0.0);
    let player = player_on(&speakers, &s, NativeKind::Wasapi);
    // Both follow the default, which is Speakers: the capture records the session's output.
    let recorder = input_of(&speakers, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    assert_eq!(loudest(&speakers, &speakers, &player, 40), 0.0);
    // The default moves to the headphones. Neither stream moves with it: still the own output.
    speakers.set_default_output("Headphones", "Headphones");
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    assert_eq!(loudest(&speakers, &speakers, &player, 40), 0.0, "the open capture still records Speakers");
    drop(recorder);
    // The input reopens: its capture now records the headphones, the session still plays to Speakers.
    let recorder = input_of(&speakers, None);
    assert_eq!(recorder.monitor.withheld_system_channels(), Some((2, 2)), "not heard before the output judged it");
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::Heard));
    assert!(loudest(&speakers, &speakers, &player, 40) > 0.1, "a capture of another output is heard");
    // The default moves back while that capture runs: it still records the headphones.
    speakers.set_default_output("Speakers", "Speakers");
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::Heard));
    drop(recorder);
    // Reopened once more it records Speakers again. Not one sample of this capture (0.25 here)
    // is played; what the plan still held of the headphones' capture (0.5) plays out, then silence.
    let recorder = input_of(&speakers, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    let pair = vec![0.25f32; BLOCK * 2];
    let blocks: Vec<Vec<f32>> = (0..40).map(|_| block(&speakers, &speakers, &player, &pair)).collect();
    assert!(blocks.iter().flatten().all(|x| *x == 0.0 || *x > 0.3), "nothing of the capture of Speakers is played");
    assert!(blocks[10..].iter().flatten().all(|x| *x == 0.0), "silence once the earlier capture's queue has played out");
}

/// The other side: the session's output reopens on another endpoint while the capture stays.
#[test]
fn an_output_reopened_on_another_endpoint_judges_the_open_capture_again() {
    let (speakers, headphones) = (endpoint("WASAPI", "Speakers"), endpoint("WASAPI", "Headphones"));
    let (s, _) = session(0.0);
    // The capture records Speakers throughout.
    let recorder = input_of(&speakers, None);
    let on_speakers = player_on(&speakers, &s, NativeKind::Wasapi);
    on_speakers.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    assert_eq!(loudest(&speakers, &speakers, &on_speakers, 40), 0.0);
    drop(on_speakers);
    let on_headphones = player_on(&headphones, &s, NativeKind::Wasapi);
    on_headphones.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::Heard), "the session now plays to another output than the capture records");
    assert!(loudest(&speakers, &headphones, &on_headphones, 40) > 0.1);
    drop(on_headphones);
    let back = player_on(&speakers, &s, NativeKind::Wasapi);
    back.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    assert_eq!(loudest(&speakers, &speakers, &back, 40), 0.0, "silent from the first block on the captured output");
}

/// A capture of a named output: the session's own by name is not heard, another one is.
#[test]
fn a_named_capture_is_judged_by_the_endpoint_it_names() {
    for (named, expected) in [("Speakers", Monitoring::OwnOutput), ("Headphones", Monitoring::Heard)] {
        let speakers = endpoint("WASAPI", "Speakers");
        // Wherever the default is.
        speakers.set_default_output("Monitor", "Monitor");
        let (s, _) = session(0.0);
        let player = player_on(&speakers, &s, NativeKind::Wasapi);
        let recorder = input_of(&speakers, Some(named));
        player.set_input(Arc::clone(&recorder.monitor)).unwrap();
        assert_eq!(recorder.system_audio_monitoring(), Some(expected), "{named}");
        let loud = loudest(&speakers, &speakers, &player, 40);
        assert_eq!(loud > 0.1, expected.heard(), "{named}: {loud}");
        assert!(expected.heard() || loud == 0.0, "{named}: {loud}");
    }
}

/// Whenever the two endpoints cannot be told apart for certain the pair is not heard.
#[test]
fn an_endpoint_that_cannot_be_identified_is_treated_as_the_sessions_own() {
    let (s, _) = session(0.0);
    // The capture's stream does not say which endpoint it records.
    let speakers = endpoint("WASAPI", "Speakers");
    speakers.set_default_output("Headphones", "Headphones");
    speakers.hide_loopback_endpoint();
    let player = player_on(&speakers, &s, NativeKind::Wasapi);
    let recorder = input_of(&speakers, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::Unknown));
    assert_eq!(loudest(&speakers, &speakers, &player, 40), 0.0, "an unnamed capture is not heard");
    drop((player, recorder));
    // The session plays through an ASIO driver, the capture records an output of the system's
    // mixer: the driver may play to any output, the captured one included, and that is the
    // reason given.
    let (driver, mixer) = (endpoint("ASIO", "Interface Driver"), endpoint("WASAPI", "Speakers"));
    let player = player_on(&driver, &s, NativeKind::Asio);
    let recorder = input_of(&mixer, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::AsioSession));
    assert_eq!(loudest(&mixer, &driver, &player, 40), 0.0, "an output of another audio system is not known to differ");
    drop((player, recorder));
    // No output is open at all: the session runs on the silent clock.
    let silent = Player::silent_runtime(Arc::clone(&s), "no device".into());
    let recorder = input_of(&mixer, None);
    silent.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::NoOutput));
    assert_eq!(recorder.monitor.withheld_system_channels(), Some((2, 2)));
    drop((silent, recorder));
    // The session's output is open through a backend that names devices by display name: its
    // name says nothing about which endpoint it is, even beside a capture of another name.
    let by_name = endpoint("WASAPI", "Speakers (USB Audio)");
    let player =
        Player::open_with(Arc::clone(&s), &AudioConfig::default(), &by_name, &MonitorSettings::default(), super::open::SystemMidi::Never).unwrap();
    assert_eq!(player.output_endpoint, None);
    let recorder = input_of(&mixer, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::Unknown));
    assert_eq!(loudest(&mixer, &by_name, &player, 40), 0.0, "an output known only by name is not known to differ");
    drop((player, recorder));
    // An input nobody handed to an output yet.
    let recorder = input_of(&mixer, None);
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::NotChecked));
    assert_eq!(recorder.monitor.withheld_system_channels(), Some((2, 2)));
    // A capture that did not open carries nothing and says nothing.
    mixer.fail_next_loopback(ab::OpenError::InUse("held exclusively".into()));
    let refused = input_of(&mixer, None);
    assert_eq!(refused.system_audio_monitoring(), None);
    assert_eq!(refused.monitor.withheld_system_channels(), Some((2, 2)), "its silent pair stays out of the mix all the same");
}

/// Nothing the user set is changed: the track stays armed, Monitor Armed Tracks stays on.
#[test]
fn no_setting_is_changed_to_keep_the_pair_out() {
    let speakers = endpoint("WASAPI", "Speakers");
    let (s, t) = session(0.0);
    let player = player_on(&speakers, &s, NativeKind::Wasapi);
    let recorder = input_of(&speakers, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(loudest(&speakers, &speakers, &player, 20), 0.0);
    assert!(player.requested_monitor_armed(), "Monitor Armed Tracks is as the user left it");
    // The session is the one handed in, and the engine published no other.
    let m = &s.track(t).unwrap().mixer;
    assert!(m.record_arm && m.input == Route::Hardware(SYSTEM_AUDIO_PATH.into()) && m.output == Route::Main);
}

/// A capture whose output went away records nothing any more: it says nothing of monitoring
/// (so no track is told its input "is recorded"), and its silent pair stays out of the mix.
#[test]
fn a_capture_that_has_stopped_says_nothing_of_monitoring() {
    let speakers = endpoint("WASAPI", "Speakers");
    let (s, _) = session(0.0);
    let player = player_on(&speakers, &s, NativeKind::Wasapi);
    let recorder = input_of(&speakers, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    assert_eq!(recorder.system_audio_report().state, "running");
    assert!(speakers.inject_loopback_error(ab::StreamError::DeviceNotAvailable));
    assert_eq!(recorder.system_audio_report().state, "stopped");
    assert_eq!(recorder.system_audio_monitoring(), None);
    assert_eq!(recorder.monitor.withheld_system_channels(), Some((2, 2)));
    assert_eq!(loudest(&speakers, &speakers, &player, 10), 0.0);
}

/// An endpoint's identifier decides, never the name the user reads. One endpoint under two
/// names (the session's output lists it as "Speakers", the capture's side as "Speakers (USB
/// Audio)") is the session's own output: comparing either side's name would call it another
/// output and play it back into itself.
#[test]
fn one_endpoint_under_two_names_is_the_sessions_own_output() {
    let speakers = endpoint("WASAPI", "Speakers").with_endpoint_id("{0.0.0.00000000}.{a1}");
    speakers.set_default_output("{0.0.0.00000000}.{a1}", "Speakers (USB Audio)");
    let (s, _) = session(0.0);
    let player = player_on(&speakers, &s, NativeKind::Wasapi);
    let output = player.output_endpoint.clone().expect("a native open names its endpoint");
    assert_eq!((output.system.as_str(), output.id.as_str()), ("WASAPI", "{0.0.0.00000000}.{a1}"), "the output side holds the identifier");
    let recorder = input_of(&speakers, None);
    let captured = recorder.monitor.system_capture().expect("the capture says what it records");
    assert_eq!(captured.id, "{0.0.0.00000000}.{a1}", "the capture side holds the identifier");
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::OwnOutput));
    assert_eq!(loudest(&speakers, &speakers, &player, 40), 0.0, "one identifier, two names: never played back");
}

/// The other way round: two endpoints the user reads under one name are two outputs, and a
/// capture of the other one is monitored.
#[test]
fn two_endpoints_under_one_name_are_two_outputs() {
    let speakers = endpoint("WASAPI", "Speakers").with_endpoint_id("{0.0.0.00000000}.{a1}");
    speakers.set_default_output("{0.0.0.00000000}.{b2}", "Speakers");
    let (s, _) = session(0.0);
    let player = player_on(&speakers, &s, NativeKind::Wasapi);
    let recorder = input_of(&speakers, None);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    assert_eq!(recorder.system_audio_monitoring(), Some(Monitoring::Heard));
    assert!(loudest(&speakers, &speakers, &player, 40) > 0.1, "one name, two identifiers: another output, monitored");
}
