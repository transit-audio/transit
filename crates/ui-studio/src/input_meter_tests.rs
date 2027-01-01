//! The input picker's live meters: while a track's input menu is open, every input of the open
//! device shows its level beside its name, routed or not, and the menu names the input device.
//! The levels come from a stand-in input (`audio.fake_devices {input_levels}`).

use crate::tests::*;

/// One stand-in eight-channel input, with `levels` as each channel's peak.
fn eight_inputs(app: &mut StudioApp, levels: Value) {
    app.audio_devices.fake = crate::audio_devices::fake_from_json(&json!({
        "systems": [{
            "name": "Test", "is_default": true,
            "outputs": [{"name": "Speakers", "is_default": true}],
            "inputs": [{"name": "Interface 8in", "is_default": true, "max_channels": 8}]
        }],
        "input_levels": levels
    }))
    .unwrap();
    app.engine.set_io_map(transit_model::IoMap::for_device("Test", "Interface 8in", 8, 2));
    app.ui.input_levels = true;
}

/// Off by default, a menu is a menu: no levels, no heading, no note, and the input is never asked.
#[test]
fn the_levels_are_off_until_the_option_turns_them_on() {
    assert!(!crate::UiState::default().input_levels, "off for a new user");
    assert!(!serde_json::from_str::<crate::UiState>(r#"{"unrelated":42}"#).unwrap().input_levels, "and for one with an older file");
    let (mut app, ctx, mut time, t) = mixer_app();
    eight_inputs(&mut app, json!([0.5]));
    app.ui.input_levels = false;
    let mut look = |app: &mut StudioApp, playing: bool| {
        app.engine.transport.playing = playing;
        frames(app, &ctx, 3, &mut time);
        let at = mid(strip(app, t).input);
        click(app, at);
        frames(app, &ctx, 6, &mut time);
        assert!(!app.mixer.layout.menu.is_empty(), "the menu is open");
        let mixer = inspect(app, &ctx);
        let noted = !text_inks(&frame_shapes(app, &ctx, &mut time), crate::mixer::INPUT_LEVELS_WAIT).is_empty();
        let seen = (is_open(app), tries(app), !mixer["input_device"].is_null(), noted);
        key(app, "Escape");
        frames(app, &ctx, 3, &mut time);
        seen
    };
    assert_eq!(look(&mut app, false), (false, 0, false, false));
    assert_eq!(look(&mut app, true), (false, 0, false, false), "nor does it say why there are none");
    let before = app.engine.session_arc();
    assert_eq!(app.run("options.input_levels", json!({})).unwrap(), json!({"value": true}), "omitted: toggles");
    assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "never a session edit");
    assert_eq!(look(&mut app, false), (true, 1, true, false), "on: from the first look");
    assert!(app.run("options.input_levels", json!({"value": "yes"})).is_err());
}

fn inspect(app: &StudioApp, ctx: &egui::Context) -> Value {
    app.inspect(ctx)["mixer"].clone()
}

fn meter<'a>(mixer: &'a Value, value: &str) -> &'a Value {
    mixer["input_meters"].as_array().and_then(|m| m.iter().find(|m| m["value"] == value)).unwrap_or_else(|| panic!("no meter for {value}: {mixer:#}"))
}

fn db(m: &Value, k: usize) -> f64 {
    m["levels_db"][k].as_f64().unwrap()
}

fn fill_width(m: &Value, k: usize) -> f64 {
    let f = &m["fills"][k];
    f[2].as_f64().unwrap() - f[0].as_f64().unwrap()
}

/// The use case: a signal on input 6 alone (nothing routed from it) shows on input 6's entries
/// and on no other, and the heading names the device the inputs belong to.
#[test]
fn an_open_input_menu_shows_which_input_has_signal() {
    let (mut app, ctx, mut time, t) = mixer_app();
    eight_inputs(&mut app, json!([0.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0]));
    frames(&mut app, &ctx, 3, &mut time);
    assert!(inspect(&app, &ctx)["input_meters"].as_array().is_none_or(Vec::is_empty), "no meters while the menu is closed");
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 6, &mut time);
    let mixer = inspect(&app, &ctx);
    assert_eq!(mixer["input_device"], "Interface 8in", "the heading names the input device");
    let pair = meter(&mixer, "In 5-6");
    assert_eq!(pair["channels"], json!([4, 5]), "a stereo pair has a bar per channel");
    assert!((db(pair, 1) - -6.02).abs() < 0.05 && db(pair, 0) <= -90.0, "{pair:#}");
    assert!(fill_width(pair, 1) > 0.0 && fill_width(pair, 0) == 0.0, "{pair:#}");
    let mono = meter(&mixer, "In 6");
    assert_eq!(mono["channels"], json!([5]));
    assert!((db(mono, 0) - -6.02).abs() < 0.05, "{mono:#}");
    assert!(mono["holds"][0].is_array(), "the peak-hold mark is drawn: {mono:#}");
    for silent in ["In 1", "In 1-2", "In 5", "In 8", "In 7-8"] {
        let m = meter(&mixer, silent);
        assert!(fill_width(m, 0) == 0.0 && m["holds"][0].is_null(), "{silent} is silent: {m:#}");
    }
    // Every mono and stereo input has its meter, on its own row, right of the row's start.
    let rows = &app.mixer.layout.menu;
    let metered = mixer["input_meters"].as_array().unwrap();
    assert_eq!(metered.len(), 12, "In 1-2 .. In 7-8 and In 1 .. In 8");
    for m in metered {
        let row = rows.iter().find(|r| r.value == m["value"]).unwrap();
        let rect: Vec<f32> = m["rect"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect();
        assert!(rect[0] > row.rect[0] + 40.0 && rect[2] <= row.rect[2] && rect[1] >= row.rect[1] && rect[3] <= row.rect[3], "{m} in {row:?}");
    }
    // Closed again: no meters, no heading.
    key(&mut app, "Escape");
    frames(&mut app, &ctx, 3, &mut time);
    let mixer = inspect(&app, &ctx);
    assert!(mixer["input_meters"].as_array().is_none_or(Vec::is_empty) && mixer["input_device"].is_null(), "{mixer:#}");
}

/// A bus has no meter; without an input to read (no device, no levels) the menu is as before.
#[test]
fn only_inputs_are_metered_and_only_with_an_input_to_read() {
    let (mut app, ctx, mut time, t) = mixer_app();
    app.add_fx_channel().unwrap();
    app.engine.set_io_map(transit_model::IoMap::for_device("Test", "Interface 8in", 8, 2));
    frames(&mut app, &ctx, 3, &mut time);
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 6, &mut time);
    let mixer = inspect(&app, &ctx);
    assert!(mixer["input_meters"].as_array().is_none_or(Vec::is_empty) && mixer["input_device"].is_null(), "nothing to read: {mixer:#}");
    key(&mut app, "Escape");
    frames(&mut app, &ctx, 3, &mut time);
    eight_inputs(&mut app, json!(vec![0.25; 8]));
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 6, &mut time);
    let mixer = inspect(&app, &ctx);
    let labels: Vec<&str> = app.mixer.layout.menu.iter().map(|m| m.label.as_str()).collect();
    assert!(labels.contains(&"Bus: FX 1"), "{labels:?}");
    let values: Vec<&str> = mixer["input_meters"].as_array().into_iter().flatten().filter_map(|m| m["value"].as_str()).collect();
    assert!(!values.contains(&"FX 1") && values.contains(&"In 1-2"), "{values:?}");
}

/// The meters need the input open: opening the input menu opens the configured input when nothing
/// has yet (no track armed or monitoring), as arming a track does.
#[test]
fn opening_the_input_menu_opens_the_input() {
    let (mut app, ctx, mut time, t) = mixer_app();
    eight_inputs(&mut app, json!([]));
    frames(&mut app, &ctx, 3, &mut time);
    let opened = |app: &StudioApp| app.audio_devices.fake.as_ref().is_some_and(|f| f.input.is_some());
    assert!(!opened(&app), "nothing needs the input yet");
    let at = mid(strip(&app, t).output);
    click(&mut app, at);
    frames(&mut app, &ctx, 3, &mut time);
    assert!(!opened(&app), "the output menu leaves the input closed");
    key(&mut app, "Escape");
    frames(&mut app, &ctx, 3, &mut time);
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 3, &mut time);
    assert!(opened(&app), "the input menu opened the input");
}

fn is_open(app: &StudioApp) -> bool {
    app.audio_devices.fake.as_ref().is_some_and(|f| f.input.is_some())
}

/// Times the input was opened, or tried to be.
fn tries(app: &StudioApp) -> usize {
    app.audio_devices.fake.as_ref().unwrap().trace.borrow().iter().filter(|e| **e == "open input").count()
}

/// The mixer with a closed stand-in input of eight channels, and its track's input menu opened.
fn menu_opened(prepare: impl FnOnce(&mut StudioApp)) -> (StudioApp, egui::Context, f64, TrackId) {
    let (mut app, ctx, mut time, t) = mixer_app();
    eight_inputs(&mut app, json!([0.5]));
    prepare(&mut app);
    frames(&mut app, &ctx, 3, &mut time);
    assert!(!is_open(&app), "nothing needs the input yet");
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 6, &mut time);
    (app, ctx, time, t)
}

/// Looking at a menu leaves nothing running: the input it opened closes with it.
#[test]
fn an_input_the_menu_opened_is_closed_with_the_menu() {
    let (mut app, ctx, mut time, t) = menu_opened(|_| {});
    assert!(is_open(&app) && inspect(&app, &ctx)["input_device"] == "Interface 8in");
    frames(&mut app, &ctx, 30, &mut time);
    assert!(is_open(&app), "it stays while somebody looks");
    key(&mut app, "Escape");
    frames(&mut app, &ctx, 3, &mut time);
    assert!(!is_open(&app), "closed with the menu");
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 3, &mut time);
    assert!(is_open(&app) && tries(&app) == 2, "and opened again with it");
}

/// Armed while the menu is open, the track has the input: it stays when the menu closes.
#[test]
fn an_input_taken_by_a_track_stays_when_the_menu_closes() {
    let (mut app, ctx, mut time, t) = menu_opened(|_| {});
    app.engine.session_mut().track_mut(t).unwrap().mixer.record_arm = true;
    frames(&mut app, &ctx, 2, &mut time);
    key(&mut app, "Escape");
    frames(&mut app, &ctx, 5, &mut time);
    assert!(is_open(&app), "the armed track needs it");
    assert_eq!(tries(&app), 1, "the same open input");
}

/// An input that was open before is none of the menu's: nothing changes.
#[test]
fn an_input_that_was_open_stays_open_when_the_menu_closes() {
    let (mut app, ctx, mut time, t) = mixer_app();
    eight_inputs(&mut app, json!([0.5]));
    app.ensure_input();
    frames(&mut app, &ctx, 3, &mut time);
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 3, &mut time);
    key(&mut app, "Escape");
    frames(&mut app, &ctx, 5, &mut time);
    assert!(is_open(&app) && tries(&app) == 1);
}

/// An input that does not open is said once and asked for once, however long the menu is open.
#[test]
fn an_input_that_does_not_open_is_tried_once() {
    let (mut app, ctx, mut time, _) = menu_opened(|app| {
        app.audio_devices.fake.as_mut().and_then(|f| f.connection.as_mut()).unwrap().input_error = Some("the device is busy".into());
    });
    assert_eq!(app.status.last_text(), "No audio input: the device is busy");
    app.status.set("something else");
    frames(&mut app, &ctx, 60, &mut time);
    assert_eq!((tries(&app), app.status.last_text().as_str()), (1, "something else"));
    assert!(inspect(&app, &ctx)["input_device"].is_null(), "and the menu shows no meters");
}

/// While the transport runs the menu opens no device, and says why there are no levels.
#[test]
fn while_the_transport_runs_the_menu_leaves_a_closed_input_closed_and_says_why() {
    let (mut app, ctx, mut time, _) = menu_opened(|app| app.engine.transport.playing = true);
    assert!(!is_open(&app) && tries(&app) == 0);
    let shows = |app: &mut StudioApp, time: &mut f64| !text_inks(&frame_shapes(app, &ctx, time), crate::mixer::INPUT_LEVELS_WAIT).is_empty();
    assert!(shows(&mut app, &mut time));
    app.engine.transport.playing = false;
    frames(&mut app, &ctx, 3, &mut time);
    assert!(is_open(&app) && !shows(&mut app, &mut time), "stopped: the levels come");
}

/// On the no-hardware device (`--null-audio`) there is no input to open: the input menu opens
/// without trying, so browsing it reports no input failure.
#[test]
fn the_input_menu_leaves_the_no_hardware_device_alone() {
    use transit_playback::backend::null::{PaceClock, StepClock};
    let engine = transit_engine::Engine::default();
    let clock = StepClock::new();
    let player =
        transit_playback::Player::with_null_device_clock(engine.session_arc(), std::sync::Arc::clone(&clock) as std::sync::Arc<dyn PaceClock>);
    clock.settle();
    let mut app = StudioApp::new(engine, Some(player), crate::Services::default());
    app.null_audio = true;
    let r = app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": "Gtr"})).unwrap();
    let t = TrackId(r["tracks"][0].as_u64().unwrap());
    app.ui.show_mixer = true;
    let ctx = egui::Context::default();
    let mut time = 0.0;
    frames(&mut app, &ctx, 3, &mut time);
    let at = mid(strip(&app, t).input);
    click(&mut app, at);
    frames(&mut app, &ctx, 3, &mut time);
    assert!(app.player.as_ref().is_some_and(|p| p.null_device()), "the no-hardware device plays");
    assert_eq!(app.input_failure, None, "no input was tried");
    assert!(app.recorder.is_none());
}
