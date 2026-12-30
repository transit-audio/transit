//! Monitor this input under the Input list, and the badge of a track on an input that is not
//! monitored, driven like a user over scripted JACK clients whose Player and input are open.

use super::*;
use crate::audio_devices::input_monitoring::{MANAGED_NOTE, MONITOR_INPUT, ON_NOTE, OWN_OUTPUT_HOVER, OWN_OUTPUT_LISTENING, OWN_OUTPUT_NOTE};
use transit_playback::system_audio::Monitoring;

/// The app with `input` of a client playing to `output` open, and an armed track on it.
fn open_on(input: &str, output: &str) -> (T, transit_model::TrackId) {
    let mut t = T::new();
    let client = client(&["output_FL", "output_FR"])
        .named("JACK", output)
        .with_channel_names(vec!["monitor_FL".into(), "monitor_FR".into()], Vec::new())
        .with_virtual_device("Built-in Audio", &["monitor_FL", "monitor_FR"]);
    let reply = t.app.run("track.new", json!({"kind": "audio", "name": "Take", "format": "stereo"})).unwrap();
    let id = transit_model::TrackId(reply["tracks"][0].as_u64().unwrap());
    t.app.engine.session_mut().track_mut(id).unwrap().mixer.record_arm = true;
    t.control("audio.fake_devices", jack_listing()).unwrap();
    let cfg = AudioConfig { output: Some(output.into()), ..jack_cfg(input) };
    reopen_on(&mut t, &client, &cfg);
    open_input(&mut t);
    (t, id)
}

/// The input of the open Player, as the app opens it for an armed track.
fn open_input(t: &mut T) {
    let fake = t.app.audio_devices.fake.take();
    t.app.ensure_input();
    t.app.audio_devices.fake = fake;
    assert!(t.app.recorder.is_some(), "{:?}", t.app.input_failure);
}

/// The rows under the Input list: the checkbox's text and the line.
fn rows(t: &T) -> (String, String) {
    (control_text(t, "monitor_input"), control_text(t, "input_monitoring"))
}

fn state(t: &T) -> Option<Monitoring> {
    t.app.input_monitoring().map(|now| now.state)
}

/// What track `id` says about its input, as its three input-monitor controls and badges ask.
fn tip(t: &T, id: transit_model::TrackId) -> Option<&'static str> {
    crate::system_audio_monitor::tip(&t.app, t.app.engine.session().track(id).unwrap())
}

#[test]
fn monitor_this_input_is_off_until_it_is_ticked_and_changes_nothing_else() {
    let (mut t, id) = open_on("Firefox", "Headset");
    t.open_window();
    assert_eq!(rows(&t), (MONITOR_INPUT.into(), MANAGED_NOTE.into()));
    assert_eq!((state(&t), tip(&t, id)), (Some(Monitoring::Unknown), Some(MANAGED_NOTE)));
    let (list, tick, line) = (t.control_rect("input"), t.control_rect("monitor_input"), t.control_rect("input_monitoring"));
    assert!(tick[1] >= list[3] - 0.5 && line[1] >= tick[3] - 0.5, "under the Input list: {list:?} {tick:?} {line:?}");
    let before = (serde_json::to_value(&t.app.ui).unwrap(), t.app.engine.session_arc(), t.app.engine.io_map().clone());
    t.click(mid(t.control_rect("monitor_input")));
    assert_eq!((state(&t), tip(&t, id)), (Some(Monitoring::Heard), None));
    t.frames(1);
    assert_eq!(rows(&t), (MONITOR_INPUT.into(), ON_NOTE.into()));
    assert!(t.layout()["pending"].is_null(), "not a pending change");
    assert!(t.reopened().is_empty(), "nothing reopened");
    assert_eq!(serde_json::to_value(&t.app.ui).unwrap(), before.0, "nothing kept in the preferences");
    assert!(*t.app.engine.session_arc() == *before.1 && *t.app.engine.io_map() == before.2, "nor in the session or its paths");
    t.click(mid(t.control_rect("monitor_input")));
    assert_eq!(state(&t), Some(Monitoring::Unknown), "unticked");
}

/// The next open of the same input asks again, and an answer given for the open before is not
/// taken for it.
#[test]
fn the_next_open_asks_again() {
    let (mut t, id) = open_on("Firefox", "Headset");
    t.open_window();
    t.click(mid(t.control_rect("monitor_input")));
    let earlier = t.app.input_monitoring().unwrap();
    assert_eq!(earlier.state, Monitoring::Heard);
    t.app.close_input();
    t.frames(1);
    assert_eq!(rows(&t), (String::new(), String::new()), "no input is open");
    assert_eq!(tip(&t, id), None);
    open_input(&mut t);
    t.frames(1);
    assert_eq!((state(&t), rows(&t).1.as_str()), (Some(Monitoring::Unknown), MANAGED_NOTE));
    t.app.monitor_open_input(earlier.connection, true);
    assert_eq!(state(&t), Some(Monitoring::Unknown), "asked for the open before");
    assert!(t.app.status.contains("The input was opened again"), "{}", t.app.status);
}

#[test]
fn the_monitor_of_the_sessions_own_output_has_no_choice_and_says_why() {
    let (mut t, id) = open_on("Built-in Audio", "Built-in Audio");
    t.open_window();
    assert_eq!(rows(&t), (String::new(), OWN_OUTPUT_NOTE.into()));
    assert_eq!((state(&t), tip(&t, id)), (Some(Monitoring::OwnOutput), Some(OWN_OUTPUT_HOVER)));
    // A track that only listens records nothing, and is not told so.
    let m = &mut t.app.engine.session_mut().track_mut(id).unwrap().mixer;
    (m.record_arm, m.input_monitor) = (false, true);
    assert_eq!(tip(&t, id), Some(OWN_OUTPUT_LISTENING));
}

/// A hardware input shows no rows and its tracks no badge; nor do the rows stay while another
/// input is chosen in the window and not applied.
#[test]
fn the_rows_are_for_the_open_input_that_needs_them_only() {
    let (mut t, id) = open_on("Mic", "Headset");
    t.open_window();
    assert_eq!((rows(&t), state(&t), tip(&t, id)), ((String::new(), String::new()), None, None));

    let (mut t, _) = open_on("Firefox", "Headset");
    t.open_window();
    assert_eq!(rows(&t).0, MONITOR_INPUT);
    t.app.audio_devices.draft.input = Some("Mic".into());
    t.frames(1);
    assert_eq!(rows(&t), (String::new(), String::new()), "another input is chosen");
    t.app.audio_devices.draft.input = Some("Firefox".into());
    t.app.audio_devices.draft.output = Some("Built-in Audio".into());
    t.frames(1);
    assert_eq!(rows(&t), (String::new(), String::new()), "another output is chosen");
}

/// The badge is for a track that would be heard: audio, monitoring or armed while armed tracks are
/// monitored, from the device.
#[test]
fn only_a_track_that_would_be_heard_from_the_input_says_why_it_is_not() {
    let (mut t, id) = open_on("Firefox", "Headset");
    let mut with = |arm: bool, monitor: bool, input: transit_model::Route| {
        let m = &mut t.app.engine.session_mut().track_mut(id).unwrap().mixer;
        (m.record_arm, m.input_monitor, m.input) = (arm, monitor, input);
        tip(&t, id)
    };
    let path = || transit_model::Route::Hardware("In 1-2".into());
    assert_eq!(with(true, false, path()), Some(MANAGED_NOTE));
    assert_eq!(with(false, true, path()), Some(MANAGED_NOTE));
    assert_eq!(with(true, false, transit_model::Route::None), Some(MANAGED_NOTE), "no path chosen reads the input too");
    assert_eq!(with(false, false, path()), None);
    assert_eq!(with(true, true, transit_model::Route::Bus(transit_model::BusId(7))), None, "a bus");
    t.app.ui.monitor_armed = false;
    let mut with = |arm: bool, monitor: bool| {
        let m = &mut t.app.engine.session_mut().track_mut(id).unwrap().mixer;
        (m.record_arm, m.input_monitor, m.input) = (arm, monitor, path());
        tip(&t, id)
    };
    assert_eq!(with(true, false), None, "armed tracks are not monitored: no input is heard on it");
    assert_eq!(with(true, true), Some(MANAGED_NOTE));
}

/// The app of [`open_on`] with an External Instrument on "In 1" and an aux track with a hardware
/// insert returning on the same input, the instrument's card in the Devices pane. The tracks.
fn hardware_on(input: &str) -> (T, transit_model::TrackId, transit_model::TrackId) {
    let (mut t, _) = open_on(input, "Headset");
    let mut track = |params: Value| transit_model::TrackId(t.app.run("track.new", params).unwrap()["tracks"][0].as_u64().unwrap());
    let (synth, aux) = (track(json!({"kind": "instrument", "name": "Model D"})), track(json!({"kind": "aux", "name": "Outboard"})));
    let port = json!({"backend": "winmm", "name": "MODEL D"});
    t.app.run("instrument.external", json!({"track": synth.0, "port": port, "return": "In 1", "manual_ms": 20.0})).unwrap();
    t.app.run("mix.insert", json!({"track": aux.0, "slot": 0, "hardware": {"send": "Out 1-2", "return": "In 1-2"}})).unwrap();
    // The MIDI port as a device with it reports it; the card is not about a missing port.
    t.app.external_measure.fake = Some(Default::default());
    t.app.ui.show_devices = true;
    show(&mut t, synth);
    (t, synth, aux)
}

fn show(t: &mut T, id: transit_model::TrackId) {
    t.app.focus(id);
    t.frames(4);
}

/// Hardware that returns on an input that is not monitored is silent, and its card gives the
/// input's reason; once the input is on, the card says what it says on any input.
#[test]
fn hardware_that_returns_on_an_input_that_is_not_monitored_says_why_it_is_silent() {
    let (mut t, synth, aux) = hardware_on("Firefox");
    let card = |t: &T| t.app.mixer.devices.cards.first().cloned().expect("a card");
    let external = |t: &T| card(t).external.map(|v| (v.status, v.status_hover)).expect("the External Instrument's view");
    assert_eq!(external(&t), ("Silent: the input is not monitored".into(), MANAGED_NOTE.into()));
    assert_eq!(card(&t).external_severity, Some(crate::chrome::Severity::Error));
    show(&mut t, aux);
    assert_eq!(card(&t).hardware_state, "Not monitored");
    let now = t.app.input_monitoring().unwrap();
    t.app.monitor_open_input(now.connection, true);
    show(&mut t, aux);
    assert_eq!(card(&t).hardware_state, "Unmeasured");
    show(&mut t, synth);
    assert!(external(&t).0.starts_with("Manual"), "{:?}", external(&t));
    // A hardware input never says it.
    let (t, ..) = hardware_on("Mic");
    assert!(external(&t).0.starts_with("Manual"), "{:?}", external(&t));
}

/// What is refused for hardware on "Firefox" until it is on.
const UNHEARD: &str = "Input \"Firefox\" is not monitored, so hardware that returns on it is silent. Tick Monitor this input in Audio Devices, or choose the sound card by its name.";

/// A real-time render plays the hardware and writes what comes back, so it does not start while the
/// input it comes back on is not heard: no file with the synth missing.
#[test]
fn a_real_time_render_is_refused_while_the_hardwares_input_is_not_monitored() {
    let (mut t, synth, _) = hardware_on("Firefox");
    t.app.run("midi.new_clip", json!({"tracks": [synth.0], "start": 0, "end": 48_000})).unwrap();
    t.app.finish.realtime.fake = Some(Default::default());
    let dir = transit_test_support::TestDir::new("unheard-render");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mix.wav");
    let render = json!({"path": path.to_string_lossy(), "mode": "realtime", "start": 0, "end": 48_000, "stems": true});
    assert_eq!(t.app.realtime_blocker(&render).as_deref(), Some(UNHEARD), "said in the question before it starts");
    let refused = t.app.run("file.bounce_mix", render.clone()).unwrap_err().to_string();
    assert!(refused.contains(UNHEARD), "{refused}");
    assert_eq!(t.app.status, UNHEARD);
    assert!(t.app.finish.realtime.fake.as_ref().unwrap().started.is_empty(), "nothing was started");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nor written");
    let now = t.app.input_monitoring().unwrap();
    t.app.monitor_open_input(now.connection, true);
    assert_eq!(t.app.realtime_blocker(&render), None, "the input is on");
    let (t, ..) = hardware_on("Mic");
    assert_eq!(t.app.unheard_return(), None, "a hardware input");
}

/// Neither Measure starts on an input nothing comes back from; each says so instead of blaming the
/// cable or the synth.
#[test]
fn measuring_is_refused_while_the_input_is_not_monitored() {
    let (mut t, synth, _) = hardware_on("Firefox");
    // A probe that answers at once: a measurement that did start would end, with another reason.
    let silence = transit_playback::hardware_probe::ProbeError::NoSignal { found: 0, sent: 8 };
    t.app.audio_devices.fake_probe = Some(crate::hardware_measure::FakeProbe { result: Some(Err(silence)), ..Default::default() });
    assert_eq!(t.app.external_measure_blocker(synth).as_deref(), Some(UNHEARD));
    assert_eq!(t.app.mixer.devices.cards[0].external_measure_blocked, UNHEARD, "on the button");
    assert_eq!(t.app.start_external_measure(synth).unwrap_err(), UNHEARD);
    assert_eq!(t.app.measure_blocker().as_deref(), Some(UNHEARD));
    let insert = json!({"send": "Out 1-2", "return": "In 1-2"});
    assert_eq!(t.app.measure_hardware_latency(&insert).unwrap_err(), UNHEARD, "the command says it too");
    assert!(t.app.external_measure.fake.as_ref().unwrap().started.is_empty());
    assert!(t.app.audio_devices.fake_probe.as_ref().unwrap().started.is_empty(), "no click was sent");
    let now = t.app.input_monitoring().unwrap();
    t.app.monitor_open_input(now.connection, true);
    assert_eq!((t.app.external_measure_blocker(synth), t.app.measure_blocker()), (None, None), "the input is on");
}

#[test]
fn the_monitor_of_the_sessions_own_output_is_refused_without_a_choice() {
    let (t, _) = open_on("Built-in Audio", "Built-in Audio");
    assert_eq!(
        t.app.unheard_return().as_deref(),
        Some("Input \"Built-in Audio\" is not monitored: it carries the output this session plays to. Choose another input in Audio Devices.")
    );
}

#[test]
fn the_words_are_the_documented_ones() {
    assert_eq!(
        MANAGED_NOTE,
        "transit cannot rule out that this input carries the computer's own playback. Monitoring it is off until you turn on Monitor this input in Audio Devices."
    );
    assert_eq!(OWN_OUTPUT_HOVER, "This input is recorded but not monitored: it carries the output this session plays to.");
    assert_eq!(OWN_OUTPUT_LISTENING, "This input is not monitored: it carries the output this session plays to.");
    assert!(OWN_OUTPUT_NOTE.starts_with("Recorded but not monitored: this input carries the output the session plays to"));
}

/// At a display scale of 150 percent the checkbox and its line stay inside the window, clear of
/// each other and of the rows around them.
#[test]
fn the_rows_fit_the_window_at_150_percent() {
    let (mut t, _) = open_on("Firefox", "Headset");
    t.ctx.set_pixels_per_point(1.5);
    t.open_window();
    t.frames(2);
    assert_eq!(t.ctx.pixels_per_point(), 1.5);
    let window = t.layout()["window"].clone();
    let (left, right) = (window[0].as_f64().unwrap() as f32, window[2].as_f64().unwrap() as f32);
    let rows = ["input", "jack_timing_warning", "monitor_input", "input_monitoring", "rate"].map(|key| t.control_rect(key));
    for pair in rows.windows(2) {
        assert!(pair[1][1] >= pair[0][3] - 0.5, "one under the other: {rows:?}");
    }
    assert!(rows.iter().all(|r| r[0] >= left && r[2] <= right), "inside {left}..{right}: {rows:?}");
}
