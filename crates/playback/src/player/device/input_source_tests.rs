//! A live input that may carry the computer's own playback, beside a whole fake device: the
//! input callback, the take, the armed track's meter and the Player's output, through every event
//! that ends what the user turned on for the open input.

use super::tests::fake_factory;
use super::*;
use crate::monitor_path::MonitorSettings;
use crate::record::Recorder;
use crate::system_audio::Monitoring;
use ab::fake::{FakeBackend, SliceSink, SliceSource};
use transit_model::{ChannelFormat, TrackId, TrackKind};

const BLOCK: usize = 480;

fn stereo() -> ab::Format {
    ab::Format::new(48_000, 2, ab::SampleFormat::F32)
}

/// The device `name` of ALSA: a stereo output, and a stereo input that opens on its own.
fn alsa(name: &str) -> FakeBackend {
    FakeBackend::new(stereo()).named("ALSA", name).with_capture(2, false)
}

/// An armed stereo track with no input chosen (it reads the open input from its first channel),
/// playing to Main at `fader_db`.
fn session(fader_db: f32) -> (Arc<Session>, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Take"));
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.record_arm, m.volume_db) = (true, fader_db);
    (Arc::new(s), t)
}

/// A Player on `output` as a system without a native backend opens it.
fn player_on(output: &FakeBackend, session: &Arc<Session>) -> Player {
    Player::open_with(Arc::clone(session), &AudioConfig::default(), output, &MonitorSettings::default(), super::open::SystemMidi::Never).unwrap()
}

/// The input of `device`, open and handed to `player`.
fn input_on(device: &FakeBackend, player: &Player) -> Recorder {
    let recorder = Recorder::open_through(&AudioConfig::default(), device).unwrap();
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    recorder
}

/// One input block of `captured` (interleaved stereo), one render block of `output`, one service
/// step. The render block, interleaved stereo.
fn block(input: &FakeBackend, output: &FakeBackend, player: &Player, captured: &[f32]) -> Vec<f32> {
    assert!(input.pump_capture(BLOCK, ab::Stamp::INVALID, stereo(), &mut SliceSource { data: captured, channels: 2 }));
    let mut out = vec![0.0f32; BLOCK * 2];
    assert!(output.pump_render(BLOCK, ab::Stamp::INVALID, &mut SliceSink { data: &mut out, channels: 2 }));
    player.service().unwrap();
    out
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, x| m.max(x.abs()))
}

/// The output's peak in each of `blocks` blocks while everything it plays comes back as the
/// next input block, beside a quiet sound of the computer's own.
fn looped(device: &FakeBackend, player: &Player, blocks: usize) -> Vec<f32> {
    let mut back = vec![0.0f32; BLOCK * 2];
    (0..blocks)
        .map(|_| {
            let captured: Vec<f32> = back.iter().map(|x| x + 0.05).collect();
            back = block(device, device, player, &captured);
            peak(&back)
        })
        .collect()
}

/// The direct loop: ALSA's default input is whatever the sound server feeds it, which can be the
/// output the session plays to. An armed track on it plays nothing.
#[test]
fn the_output_never_comes_back_through_an_input_the_sound_server_feeds() {
    for name in ["default", "pipewire", "pulse", "sysdefault:CARD=PCH"] {
        let device = alsa(name);
        let (s, _) = session(6.0);
        let player = player_on(&device, &s);
        let _recorder = input_on(&device, &player);
        let peaks = looped(&device, &player, 60);
        assert!(peaks.iter().all(|p| *p == 0.0), "{name}: the output stays silent: loudest {}", peak(&peaks));
    }
}

/// The loudest output sample over `blocks` blocks of a steady `level` on the input.
fn loudest(input: &FakeBackend, output: &FakeBackend, player: &Player, level: f32, blocks: usize) -> f32 {
    let captured = vec![level; BLOCK * 2];
    (0..blocks).fold(0.0, |m, _| m.max(peak(&block(input, output, player, &captured))))
}

/// The user turns `recorder`'s input on, as it is open now. The connection it was for.
fn turn_on(recorder: &Recorder) -> u64 {
    let now = recorder.input_monitoring().expect("an input that may carry playback");
    assert_eq!(now.state, Monitoring::Unknown, "off until asked for");
    assert!(recorder.monitor_input(now.connection, true));
    assert_eq!(recorder.input_monitoring().unwrap().state, Monitoring::Heard);
    now.connection
}

/// The input is off again: the choice made for `earlier` is over and cannot be made again for
/// it, no sample captured from here on (0.25) is played, and once what was rendered before
/// (0.5) has played out there is silence. Turning it on anew is heard.
fn off_again(recorder: &Recorder, input: &FakeBackend, output: &FakeBackend, player: &Player, earlier: u64, what: &str) {
    let now = recorder.input_monitoring().unwrap();
    assert_eq!(now.state, Monitoring::Unknown, "{what}");
    assert_ne!(now.connection, earlier, "{what}: another connection");
    assert!(!recorder.monitor_input(earlier, true), "{what}: a choice made for the connection before is refused");
    let captured = vec![0.25f32; BLOCK * 2];
    let blocks: Vec<Vec<f32>> = (0..40).map(|_| block(input, output, player, &captured)).collect();
    assert!(blocks.iter().flatten().all(|x| *x == 0.0 || *x > 0.3), "{what}: nothing captured since is played");
    assert!(blocks[10..].iter().flatten().all(|x| *x == 0.0), "{what}: silence");
    turn_on(recorder);
    assert!(loudest(input, output, player, 0.5, 40) > 0.3, "{what}: turned on anew it is heard");
}

/// A card, positively a hardware input, is monitored as ever and has nothing to turn on; the
/// inputs beside it stay off until asked for, and off again when the user says so.
#[test]
fn a_card_is_monitored_as_ever_and_another_input_once_the_user_turns_it_on() {
    let (card, server) = (alsa("Scarlett 2i2 USB"), alsa("default"));
    let (s, t) = session(0.0);
    let player = player_on(&card, &s);
    let recorder = input_on(&card, &player);
    assert_eq!(recorder.input_monitoring(), None);
    assert!(loudest(&card, &card, &player, 0.5, 40) > 0.3);
    drop((player, recorder));

    let player = player_on(&server, &s);
    let recorder = input_on(&server, &player);
    assert_eq!(loudest(&server, &server, &player, 0.5, 40), 0.0, "off before it is asked for");
    let connection = turn_on(&recorder);
    assert!(loudest(&server, &server, &player, 0.5, 40) > 0.3, "heard once it is");
    assert!(recorder.monitor_input(connection, false));
    loudest(&server, &server, &player, 0.5, 10);
    assert_eq!(loudest(&server, &server, &player, 0.5, 40), 0.0, "and off again");
    // Nothing else changed: the track as the user left it.
    let m = &s.track(t).unwrap().mixer;
    assert!(player.requested_monitor_armed() && m.record_arm && m.input == transit_model::Route::None);
}

/// An input not yet handed to an output is not heard, whatever holds its ring.
#[test]
fn an_input_no_output_has_judged_is_not_heard() {
    for name in ["default", "Scarlett 2i2 USB"] {
        let recorder = Recorder::open_through(&AudioConfig::default(), &alsa(name)).unwrap();
        assert_eq!(recorder.monitor.withheld_channels(), Some((0, 2)), "{name}");
        assert!(!recorder.monitor_input(0, true), "{name}: no connection to turn on");
    }
}

#[test]
fn handing_the_input_over_again_turns_it_off() {
    let device = alsa("pulse");
    let player = player_on(&device, &session(0.0).0);
    let recorder = input_on(&device, &player);
    let earlier = turn_on(&recorder);
    assert!(loudest(&device, &device, &player, 0.5, 40) > 0.3);
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    off_again(&recorder, &device, &device, &player, earlier, "handed over again");
}

/// Closing the input: the plan in use still holds its ring until the next one is adopted, and not
/// one sample still queued in it is played on the choice that ended.
#[test]
fn closing_the_input_turns_it_off_and_the_next_open_asks_again() {
    let device = alsa("pipewire");
    let player = player_on(&device, &session(0.0).0);
    let recorder = input_on(&device, &player);
    let earlier = turn_on(&recorder);
    assert!(loudest(&device, &device, &player, 0.5, 40) > 0.3);
    let ring = Arc::clone(&recorder.monitor);
    let mut slot = Some(recorder);
    player.close_input(&mut slot).unwrap();
    assert!(slot.is_none());
    assert_eq!(ring.withheld_channels(), Some((0, 2)), "closed");
    let recorder = input_on(&device, &player);
    off_again(&recorder, &device, &device, &player, earlier, "opened again");
    // An input that only goes away, without a close.
    let ring = Arc::clone(&recorder.monitor);
    drop(recorder);
    assert_eq!(ring.withheld_channels(), Some((0, 2)), "gone");
}

/// Another input device: what was turned on for the first says nothing about it.
#[test]
fn another_input_device_is_not_heard_on_the_choice_for_the_first() {
    let (first, second) = (alsa("pulse"), alsa("pipewire"));
    let player = player_on(&first, &session(0.0).0);
    let recorder = input_on(&first, &player);
    let earlier = turn_on(&recorder);
    assert!(loudest(&first, &first, &player, 0.5, 40) > 0.3);
    drop(recorder);
    let recorder = input_on(&second, &player);
    off_again(&recorder, &second, &first, &player, earlier, "another input");
}

/// The other side: the output reopens (another device, or the same one after a stop of the
/// engine) while the input stays open.
#[test]
fn an_output_that_opens_again_turns_the_open_input_off() {
    let (input, headset) = (alsa("default"), alsa("Headset"));
    let (s, _) = session(0.0);
    let player = player_on(&input, &s);
    let recorder = input_on(&input, &player);
    let mut earlier = turn_on(&recorder);
    drop(player);
    for (output, what) in [(&headset, "another output"), (&headset, "the same output again")] {
        let player = player_on(output, &s);
        player.set_input(Arc::clone(&recorder.monitor)).unwrap();
        off_again(&recorder, &input, output, &player, earlier, what);
        earlier = recorder.input_monitoring().unwrap().connection;
    }
}

#[test]
fn opening_a_session_turns_the_input_off() {
    let device = alsa("default");
    let player = player_on(&device, &session(0.0).0);
    let recorder = input_on(&device, &player);
    let earlier = turn_on(&recorder);
    // An edit of the open session is not another session.
    player.update_session(session(-1.0).0).unwrap();
    assert!(loudest(&device, &device, &player, 0.5, 40) > 0.3);
    assert_eq!(recorder.input_monitoring().unwrap().connection, earlier);
    player.replace_session(session(0.0).0).unwrap();
    off_again(&recorder, &device, &device, &player, earlier, "another session");
}

/// A JACK client whose output group is `output`: the virtual device "Firefox" and the monitor
/// ports of "Built-in Audio".
fn jack(output: &str) -> FakeBackend {
    fake_factory(false)
        .named("JACK", output)
        .with_capture(2, true)
        .with_virtual_device("Firefox", &["output_FL", "output_FR"])
        .with_virtual_device("Built-in Audio", &["monitor_FL", "monitor_FR"])
}

fn jack_player(client: &FakeBackend, input: Option<&str>) -> Player {
    let cfg = AudioConfig { input: input.map(str::to_owned), ..Default::default() };
    Player::open_native_kind(session(0.0).0, &cfg, client, &fake_factory(false), NativeKind::Jack).unwrap()
}

/// The duplex input of `player`, taken and handed to it as the app does.
fn taken(player: &Player) -> Recorder {
    let recorder = player.open_input(&AudioConfig::default()).unwrap();
    player.set_input(Arc::clone(&recorder.monitor)).unwrap();
    recorder
}

/// On JACK the device stays open with the output: giving the input back and taking it again is a
/// close and an open all the same.
#[test]
fn a_jack_input_given_back_and_taken_again_asks_again() {
    let client = jack("Headset");
    let player = jack_player(&client, Some("Firefox"));
    let recorder = taken(&player);
    let earlier = turn_on(&recorder);
    let ring = Arc::clone(&recorder.monitor);
    let mut slot = Some(recorder);
    player.close_input(&mut slot).unwrap();
    assert!(slot.is_none());
    assert_eq!(ring.withheld_channels(), Some((0, 2)), "given back");
    let idle = ring.input_monitoring().unwrap().connection;
    let recorder = player.open_input(&AudioConfig::default()).unwrap();
    assert_eq!(recorder.monitor.withheld_channels(), Some((0, 2)), "taken again, before the hand-over");
    let now = recorder.input_monitoring().unwrap();
    assert!(now.state == Monitoring::Unknown && now.connection != earlier && now.connection != idle);
    assert!(!recorder.monitor_input(earlier, true));
}

/// JACK as its device list has it: a hardware group is monitored as ever, the monitor of the
/// session's own output never is, the monitor of another output is the user's to turn on.
#[test]
fn a_jack_input_is_judged_by_its_group_and_the_sessions_output() {
    let hardware = jack_player(&jack("Headset"), None);
    let recorder = taken(&hardware);
    assert_eq!((recorder.input_monitoring(), recorder.monitor.withheld_channels()), (None, None));
    drop((recorder, hardware));

    let monitor = jack("Built-in Audio").with_channel_names(vec!["monitor_FL".into(), "monitor_FR".into()], Vec::new());
    let own = jack_player(&monitor, Some("Built-in Audio"));
    let recorder = taken(&own);
    let now = recorder.input_monitoring().unwrap();
    assert_eq!(now.state, Monitoring::OwnOutput);
    assert!(!recorder.monitor_input(now.connection, true), "not the user's to turn on");
    assert_eq!(recorder.monitor.withheld_channels(), Some((0, 2)));
    drop((recorder, own));

    let other = jack_player(&jack("Headset"), Some("Built-in Audio"));
    let recorder = taken(&other);
    turn_on(&recorder);
    assert_eq!(recorder.monitor.withheld_channels(), None);
}

/// A ramp that never repeats or touches zero, exact in a take file (left; right its negative).
fn ramp(from: usize) -> Vec<f32> {
    (from..from + BLOCK).flat_map(|n| [(n + 1) as f32 / 65_536.0, -((n + 1) as f32) / 65_536.0]).collect()
}

/// A pass of 40 blocks of the ramp recorded by the armed track, the input turned on first or
/// not: the take's channels, the loudest output sample, the armed track's meter peak.
fn recorded(on: bool) -> (Vec<Vec<f32>>, f32, f32) {
    let device = alsa("default");
    let (s, t) = session(0.0);
    let player = player_on(&device, &s);
    let mut recorder = input_on(&device, &player);
    if on {
        turn_on(&recorder);
    }
    let dir = transit_test_support::TestDir::new(&format!("managed-input-{on}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    recorder.arm(vec![(t, vec![0, 1], dir.join("take.wav"))]).unwrap();
    let (mut loud, mut meter) = (0.0f32, 0.0f32);
    for k in 0..40 {
        loud = loud.max(peak(&block(&device, &device, &player, &ramp(k * BLOCK))));
        meter = meter.max(player.meters().unwrap().tracks.get(&t).map_or(0.0, |m| m.peak[0].min(m.peak[1])));
    }
    let (takes, problem) = recorder.finish();
    assert_eq!(problem, None);
    let take = transit_audio_io::decode(&std::fs::read(&takes[0].1).unwrap(), None).unwrap().1.channels;
    let _ = std::fs::remove_dir_all(&dir);
    (take, loud, meter)
}

#[test]
fn an_input_that_is_not_heard_is_recorded_sample_for_sample_and_metered() {
    let (take, loud, meter) = recorded(false);
    assert_eq!(loud, 0.0);
    assert!(meter > 0.05, "both channels of the armed track's meter show the input: {meter}");
    let first = take[0].iter().position(|x| *x != 0.0).expect("the take holds the input");
    let kept = &take[0][first..];
    assert!(kept.len() >= 30 * BLOCK, "{} frames", kept.len());
    let start = (kept[0] * 65_536.0) as usize;
    for (i, (left, right)) in kept.iter().zip(&take[1][first..]).enumerate() {
        let expected = (start + i) as f32 / 65_536.0;
        assert!(*left == expected && *right == -expected, "take frame {i}: ({left}, {right}), captured {expected}");
    }
    let (heard_take, heard_loud, _) = recorded(true);
    assert!(heard_loud > 0.05, "{heard_loud}");
    assert_eq!(take, heard_take, "the same samples whether it is heard or not");
}

/// Opening another session leaves the monitor of the session's own output what it is: not
/// monitored, for the same reason, with no choice to make.
#[test]
fn the_sessions_own_output_stays_its_own_output_when_a_session_is_opened() {
    let client = jack("Built-in Audio").with_channel_names(vec!["monitor_FL".into(), "monitor_FR".into()], Vec::new());
    let player = jack_player(&client, Some("Built-in Audio"));
    let recorder = taken(&player);
    let before = recorder.input_monitoring().unwrap();
    assert_eq!(before.state, Monitoring::OwnOutput);
    player.replace_session(session(0.0).0).unwrap();
    let now = recorder.input_monitoring().unwrap();
    assert_eq!(now.state, Monitoring::OwnOutput);
    assert_ne!(now.connection, before.connection, "another connection");
    assert!(!recorder.monitor_input(now.connection, true), "nothing the user says changes it");
}

/// Two connected cards of one name: the open cannot say which one it has, so the input has no
/// identity and is off until asked for, like any other that is not known to be a card's own.
#[test]
fn one_of_two_cards_of_the_same_name_is_not_heard_until_it_is_turned_on() {
    let card = |id: &str| alsa("USB Audio").with_endpoint_id(id);
    let output = alsa("Headset");
    let player = player_on(&output, &session(0.0).0);
    let one = input_on(&card("USB Audio"), &player);
    assert_eq!((one.input_monitoring(), one.monitor.withheld_channels()), (None, None), "the only card of its name");
    drop(one);
    let twin = card("");
    let recorder = input_on(&twin, &player);
    assert_eq!(recorder.monitor.withheld_channels(), Some((0, 2)));
    assert_eq!(loudest(&twin, &output, &player, 0.5, 30), 0.0);
    turn_on(&recorder);
    assert!(loudest(&twin, &output, &player, 0.5, 30) > 0.1);
}
