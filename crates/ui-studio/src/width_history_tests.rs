//! Recording and device-boundary regressions. Stand-in input counts, synthetic egui events,
//! and pure capture planning exercise the real dispatch paths without opening audio devices.

use crate::mixer::RoutingChoice;
use crate::{Services, StudioApp};
use serde_json::{Value, json};
use transit_model::{ChannelFormat, Route, TrackId};

const HISTORY_REASON: &str = "Stop recording before using Undo or Redo.";

fn app(inputs: usize) -> StudioApp {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.audio_devices.fake = crate::audio_devices::fake_from_json(&json!({"systems": [{
        "name": "Test", "is_default": true,
        "inputs": [{"name": "Synthetic input", "is_default": true, "max_channels": inputs}]
    }]}))
    .unwrap();
    assert_eq!(app.device_inputs(), inputs);
    app
}

fn track(app: &mut StudioApp, format: &str, input: &str) -> TrackId {
    let id = TrackId(app.add_audio_track(format).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("track.input", json!({"tracks": [id.0], "input": input})).unwrap();
    app.run("mix.record_arm", json!({"tracks": [id.0], "value": true})).unwrap();
    id
}

fn width(app: &mut StudioApp, ids: &[TrackId], format: &str) -> Result<Value, String> {
    app.run("track.change_width", json!({"tracks": ids.iter().map(|id| id.0).collect::<Vec<_>>(), "format": format}))
}

fn history(app: &mut StudioApp) -> Value {
    app.engine.execute("engine.history", &json!({})).unwrap()
}

fn capture_inputs(app: &StudioApp) -> Vec<Vec<usize>> {
    transit_engine::io::plan_takes(&app.engine, std::path::Path::new(env!("CARGO_MANIFEST_DIR")), app.device_inputs())
        .into_iter()
        .map(|(_, inputs, _)| inputs)
        .collect()
}

/// The input dropdown's entries for `t`, a separator as "".
fn input_labels(app: &StudioApp, t: TrackId) -> Vec<String> {
    let s = app.engine.session();
    crate::mixer::input_choices(s, s.track(t).unwrap(), app.device_inputs(), app.engine.io_map())
        .into_iter()
        .map(|choice| match choice {
            RoutingChoice::Entry { label, .. } => label,
            RoutingChoice::Separator => String::new(),
        })
        .collect()
}

/// #681: on a device with one input channel a stereo track is offered that input, reads it as
/// its default, and records it on both sides, whether it keeps the default or picks a path.
#[test]
fn a_stereo_track_on_a_one_channel_input_lists_and_records_it() {
    use transit_model::{IoDirection, IoMap, IoPath};
    let mut app = app(1);
    app.engine.set_io_map(IoMap::for_device("test", "one input", 1, 2));
    let t = TrackId(app.add_audio_track("stereo").unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    assert_eq!(input_labels(&app, t), ["In 1"]);
    assert_eq!(crate::tests::input_label(&app, t), "In 1", "the default reads as what it records, never In 1-2");
    assert_eq!(capture_inputs(&app), [vec![0, 0]]);
    let mut io = app.engine.io_map().clone();
    io.add_path(IoPath { live: false, name: "Mic".into(), direction: IoDirection::Input, channels: vec![0], format: ChannelFormat::Mono }).unwrap();
    app.engine.set_io_map(io);
    assert_eq!(input_labels(&app, t), ["In 1", "Mic (In 1)"]);
    app.set_input(t, "Mic").unwrap();
    assert_eq!(app.engine.session().track(t).unwrap().mixer.input, Route::Hardware("Mic".into()));
    assert_eq!(capture_inputs(&app), [vec![0, 0]], "the one channel on both sides");
}

/// #681: on a two-channel device a stereo track lists the stereo input, then the mono ones, and
/// a mono pick records that channel on both sides; a mono track's list is unchanged.
#[test]
fn a_stereo_track_on_two_inputs_can_pick_a_mono_input() {
    let mut app = app(2);
    app.engine.set_io_map(transit_model::IoMap::for_device("test", "two inputs", 2, 2));
    let t = track(&mut app, "stereo", "In 1-2");
    assert_eq!(input_labels(&app, t), ["In 1-2", "", "In 1", "In 2"]);
    app.set_input(t, "In 2").unwrap();
    assert_eq!(app.engine.session().track(t).unwrap().mixer.input, Route::Hardware("In 2".into()));
    assert_eq!(crate::tests::input_label(&app, t), "In 2");
    assert_eq!(capture_inputs(&app), [vec![1, 1]], "input 2 on both sides, not inputs 2 and 3");
    let mono = track(&mut app, "mono", "In 2");
    assert_eq!(input_labels(&app, mono), ["In 1", "In 2"]);
}

/// #681 is for stereo audio tracks only: a wider track and an FX channel keep the stereo inputs
/// they listed before, with no mono group.
#[test]
fn a_wider_track_and_an_fx_channel_keep_their_input_lists() {
    let mut app = app(2);
    app.engine.set_io_map(transit_model::IoMap::for_device("test", "two inputs", 2, 2));
    let quad = track(&mut app, "mono", "In 1");
    app.engine.session_mut().track_mut(quad).unwrap().format = ChannelFormat::Quad;
    assert_eq!(input_labels(&app, quad), ["In 1-2"]);
    app.new_fx_channel(None, 0.0).unwrap();
    let fx = app.engine.session().tracks.iter().find(|t| t.kind == transit_model::TrackKind::Aux).map(|t| t.id).unwrap();
    let hardware: Vec<String> = input_labels(&app, fx).into_iter().filter(|l| l.starts_with("In ") || l.is_empty()).collect();
    assert_eq!(hardware, ["In 1-2"]);
}

/// #681: Make Stereo on a mono track whose input has no pair keeps the mono input on both sides
/// instead of refusing; a numbered input with a pair still takes it, and a named mono path is
/// kept as the user named it.
#[test]
fn stereo_conversion_keeps_an_unpaired_or_named_mono_input_on_both_sides() {
    let mut one = app(1);
    let t = track(&mut one, "mono", "In 1");
    width(&mut one, &[t], "stereo").unwrap();
    let tr = one.engine.session().track(t).unwrap();
    assert_eq!((tr.channels(), tr.mixer.input.clone()), (2, Route::Hardware("In 1".into())));
    assert_eq!(capture_inputs(&one), [vec![0, 0]]);
    let mut three = app(3);
    let paired = track(&mut three, "mono", "In 1");
    let last = track(&mut three, "mono", "In 3");
    width(&mut three, &[paired, last], "stereo").unwrap();
    let input = |app: &StudioApp, t: TrackId| app.engine.session().track(t).unwrap().mixer.input.clone();
    assert_eq!(input(&three, paired), Route::Hardware("In 1-2".into()));
    assert_eq!(input(&three, last), Route::Hardware("In 3".into()));
    assert_eq!(capture_inputs(&three), [vec![0, 1], vec![2, 2]]);
    let mut app = app(4);
    let mut io = transit_model::IoMap::for_device("test", "four inputs", 4, 2);
    io.add_path(transit_model::IoPath {
        live: false,
        name: "Guitar".into(),
        direction: transit_model::IoDirection::Input,
        channels: vec![2],
        format: ChannelFormat::Mono,
    })
    .unwrap();
    app.engine.set_io_map(io);
    let named = track(&mut app, "mono", "Guitar");
    width(&mut app, &[named], "stereo").unwrap();
    assert_eq!(input(&app, named), Route::Hardware("Guitar".into()));
    assert_eq!(capture_inputs(&app), [vec![2, 2]], "Guitar on both sides, never Guitar and input 4");
}

#[test]
fn stereo_conversion_refuses_missing_inputs_atomically() {
    for (inputs, input) in [(3, 4), (2, 3), (2, 8), (0, 1), (4, 5)] {
        let mut app = app(inputs);
        // A valid track before the invalid one must not be partially converted either.
        let valid = track(&mut app, "mono", "In 1");
        let invalid = track(&mut app, "mono", &format!("In {input}"));
        let ids = if inputs >= 2 { vec![valid, invalid] } else { vec![invalid] };
        let before = app.engine.session_arc();
        let steps = history(&mut app);
        let error = width(&mut app, &ids, "stereo").unwrap_err();
        assert!(error.contains(&format!("Input {input} has no stereo pair on this device; pick a stereo input first")), "{error}");
        assert_eq!(app.status, error);
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()), "{inputs} inputs, In {input}");
        assert_eq!(history(&mut app), steps);
        if inputs >= 2 {
            app.set_input(invalid, "In 2").unwrap();
            width(&mut app, &ids, "stereo").unwrap();
            assert_eq!(app.engine.session().track(invalid).unwrap().mixer.input, Route::Hardware("In 1-2".into()));
        }
    }
}

#[test]
fn width_conversion_and_input_choices_use_only_available_channels() {
    for (inputs, first, last) in [(2, 1, 2), (3, 2, 2), (4, 3, 4), (4, 4, 4), (6, 6, 6)] {
        let mut app = app(inputs);
        let t = track(&mut app, "mono", &format!("In {first}"));
        width(&mut app, &[t], "stereo").unwrap();
        let tr = app.engine.session().track(t).unwrap();
        let mapped = format!("In {}-{last}", last - 1);
        assert_eq!(tr.mixer.input, Route::Hardware(mapped.clone()));
        assert!(
            crate::mixer::input_choices(app.engine.session(), tr, inputs, app.engine.io_map())
                .iter()
                .any(|choice| matches!(choice, RoutingChoice::Entry { value, .. } if value == &mapped))
        );
        assert_eq!(capture_inputs(&app), [vec![last - 2, last - 1]]);
    }
    for inputs in [0, 1] {
        let mut app = app(inputs);
        let t = track(&mut app, "stereo", "In 1-2");
        // No stereo pair: a stereo track is offered the mono input there is (#681), and none at 0.
        let mono: &[&str] = if inputs == 1 { &["In 1"] } else { &[] };
        assert_eq!(input_labels(&app, t), mono);
        // Default (implicit input 1) routes obey the same boundary: refused with no input, kept
        // on the one input (#681).
        app.engine.session_mut().track_mut(t).unwrap().mixer.input = Route::None;
        assert_eq!(width(&mut app, &[t], "stereo").is_err(), inputs == 0);
    }
    let mut app = app(2);
    let t = track(&mut app, "stereo", "In 3-4");
    let before = app.engine.session_arc();
    assert!(width(&mut app, &[t], "mono").unwrap_err().contains("Input 3 is unavailable on this device"));
    assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()));
}

fn history_setup(redo: bool) -> (StudioApp, TrackId) {
    let mut app = app(2);
    let t = track(&mut app, "mono", "In 2");
    width(&mut app, &[t], "stereo").unwrap();
    if redo {
        app.run("edit.undo", json!({})).unwrap();
    }
    app.tracks_selected_by_header = true;
    crate::host::testing::set_guard_recording(&mut app, true);
    (app, t)
}

#[test]
fn history_commands_and_control_refuse_recording_without_mutation() {
    for redo in [false, true] {
        let (mut app, t) = history_setup(redo);
        let command = if redo { "edit.redo" } else { "edit.undo" };
        let before = app.engine.session_arc();
        let steps = history(&mut app);
        let writer_inputs = capture_inputs(&app);
        assert_eq!(app.run(command, json!({})).unwrap_err(), HISTORY_REASON);
        for method in ["engine.execute", "command"] {
            let (req, _) = crate::ControlRequest::new(method, json!({"command": command, "params": {}}));
            let result = crate::control::handle_for_test(&mut app, &egui::Context::default(), &req).unwrap();
            assert_eq!(result, json!({"ok": false, "error": HISTORY_REASON}));
        }
        assert_eq!(app.undo_to(0), 0, "Undo History cannot bypass the guard");
        assert_eq!(app.status, HISTORY_REASON);
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()));
        assert_eq!(history(&mut app), steps, "both history stacks must be preserved");
        assert_eq!(capture_inputs(&app), writer_inputs);
        assert!(app.engine.transport.recording);
        assert!(app.tracks_selected_by_header);
        crate::host::testing::set_guard_recording(&mut app, false);
        app.run(command, json!({})).unwrap();
        let tr = app.engine.session().track(t).unwrap();
        assert_eq!(tr.format, if redo { ChannelFormat::Stereo } else { ChannelFormat::Mono });
        assert_eq!(tr.mixer.input, Route::Hardware(if redo { "In 1-2" } else { "In 2" }.into()));
    }
}

#[test]
fn history_shortcuts_are_no_ops_while_recording() {
    use crate::shortcuts::Action;
    for key in crate::shortcuts::TABLE.iter().filter(|key| matches!(key.action, Action::Undo | Action::Redo)) {
        let (mut app, _) = history_setup(key.action == Action::Redo);
        let before = app.engine.session_arc();
        let steps = history(&mut app);
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(key.mods),
                egui::Event::Key { key: key.key, physical_key: None, pressed: true, repeat: false, modifiers: key.mods },
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| crate::menus::shortcuts(&mut app, ui.ctx()));
        out.textures_delta.clear();
        assert_eq!(app.status, HISTORY_REASON, "{}", key.label);
        assert!(std::sync::Arc::ptr_eq(&before, &app.engine.session_arc()));
        assert_eq!(history(&mut app), steps);
    }
}

fn shape_has_text(shape: &egui::Shape, expected: &str) -> bool {
    match shape {
        egui::Shape::Text(text) => text.galley.text().contains(expected),
        egui::Shape::Vec(shapes) => shapes.iter().any(|s| shape_has_text(s, expected)),
        _ => false,
    }
}

/// Draw the production menu item, hover it, and check the actual rendered tooltip text.
fn disabled_tooltip(app: &mut StudioApp, reason: &str, mut item: impl FnMut(&mut StudioApp, &mut egui::Ui) -> egui::Response) {
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|s| s.interaction.tooltip_delay = 0.0);
    let mut at = egui::Pos2::ZERO;
    let mut explained = false;
    for frame in 0..5 {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700.0, 200.0))),
            time: Some(f64::from(frame)),
            events: vec![egui::Event::PointerMoved(at)],
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            let response = item(app, ui);
            assert!(!response.enabled());
            at = response.rect.center();
        });
        explained |= out.shapes.iter().any(|s| shape_has_text(&s.shape, reason));
        out.textures_delta.clear();
    }
    assert!(explained, "missing tooltip: {reason}");
}

#[test]
fn width_menu_explains_missing_stereo_pairs() {
    for (inputs, first) in [(2, 3), (0, 1)] {
        let mut app = app(inputs);
        let t = track(&mut app, "mono", &format!("In {first}"));
        let reason = format!("Input {first} has no stereo pair on this device; pick a stereo input first");
        disabled_tooltip(&mut app, &reason, |app, ui| crate::arrange::width_item(app, ui, t).unwrap());
    }
    // An input this device has, with no pair, stays mono on both sides (#681): Make Stereo is on.
    for (inputs, first) in [(3, 3), (1, 1)] {
        let mut app = app(inputs);
        let t = track(&mut app, "mono", &format!("In {first}"));
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            assert!(crate::arrange::width_item(&mut app, ui, t).unwrap().enabled(), "{inputs} inputs, In {first}");
        });
        out.textures_delta.clear();
    }
}

#[test]
fn history_menu_is_disabled_with_a_reason_and_recovers_after_recording() {
    for redo in [false, true] {
        let (mut app, _) = history_setup(redo);
        disabled_tooltip(&mut app, HISTORY_REASON, |app, ui| crate::menus::history_item(app, ui, redo));
        crate::host::testing::set_guard_recording(&mut app, false);
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            assert!(crate::menus::history_item(&mut app, ui, redo).enabled());
        });
        out.textures_delta.clear();
    }
}
