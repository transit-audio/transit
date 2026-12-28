#![allow(clippy::unwrap_used)]

use super::*;
use crate::context_menu_tests::{T, find};
use crate::layout_gate;

/// Every row of the window by name, with its control's rect and whether it takes input.
fn row_of(t: &T, name: &str) -> (R4, bool) {
    let rows = &t.app.settings_window.layout.rows;
    let (_, rect, on) = rows.iter().find(|r| r.0 == name).unwrap_or_else(|| panic!("no row {name:?} in {rows:?}"));
    (*rect, *on)
}

fn names(t: &T) -> Vec<&'static str> {
    t.app.settings_window.layout.rows.iter().map(|r| r.0).collect()
}

fn show(t: &mut T, category: Category) {
    let rect = t.app.settings_window.layout.categories.iter().find(|c| c.0 == category.label()).unwrap().1;
    t.click(rect, "primary");
    assert_eq!(t.app.settings_window.layout.category, Some(category.label()));
}

fn use_row(t: &mut T, name: &str) {
    let (rect, enabled) = row_of(t, name);
    assert!(enabled, "{name} takes input");
    t.click(rect, "primary");
}

fn key(t: &mut T, key: &str) {
    t.input("ui.key", json!({"key": key}));
}

/// Opened from Options > Settings…, as a user does.
fn opened() -> T {
    let mut t = T::new();
    let options = find(&t.app.arrange.bar_menu, "Options").rect;
    t.click(options, "primary");
    let item = find(&t.app.arrange.bar_menu, "Settings…").rect;
    t.click(item, "primary");
    assert!(t.app.settings_window.layout.open, "Options > Settings… opens the window");
    t
}

#[test]
fn every_setting_has_a_category_and_the_search_finds_it_by_other_words() {
    assert_eq!(matching(""), Setting::ALL, "no query, every setting");
    let order: Vec<_> = Setting::ALL.iter().map(|s| Category::ALL.iter().position(|c| *c == s.text().category).unwrap()).collect();
    assert!(order.is_sorted(), "the settings are listed in the categories' order: {order:?}");
    assert!(Category::ALL.iter().all(|c| Setting::ALL.iter().any(|s| s.text().category == *c)), "no empty category");
    assert_eq!(matching("buffer size"), [Setting::AudioDevices]);
    assert_eq!(matching("  THEME "), [Setting::Appearance]);
    assert_eq!(matching("click"), [Setting::CountIn]);
    assert_eq!(matching("automation session"), [Setting::TouchReturn], "every word must match, in any order");
    assert!(matching("no such setting").is_empty());
}

#[test]
fn typing_searches_at_once_and_escape_clears_then_closes() {
    let mut t = opened();
    assert_eq!(t.app.settings_window.layout.category, Some("General"));
    t.input("ui.text", json!({"text": "zoom"}));
    assert_eq!(names(&t), ["Interface zoom"], "the keyboard is in the search field from the start");
    assert_eq!(t.app.settings_window.layout.category, None, "no category is marked while results show");
    key(&mut t, "Escape");
    assert!(t.app.settings_window.layout.open);
    assert_eq!(names(&t), ["Plug-in Windows Follow transit", "Middle C", "Check for New Versions on Launch"], "back to the category");
    t.input("ui.text", json!({"text": "armed"}));
    assert_eq!(names(&t), ["Low Latency", "Monitor Armed Tracks"], "the field kept the keyboard");
    show(&mut t, Category::Recording);
    assert_eq!(names(&t), ["Count-in", "Thin after write"], "a category leaves the search");
    let search = t.app.settings_window.layout.search;
    t.click(search, "primary");
    key(&mut t, "Escape");
    assert!(!t.app.settings_window.layout.open, "Escape with nothing typed closes");
}

#[test]
fn a_row_changes_the_value_its_menu_item_shows() {
    let mut t = opened();
    let session = (t.app.engine.is_dirty(), t.app.engine.revision);
    let before = (t.app.ui.editors_follow, t.app.ui.monitor_armed, t.app.ui.low_latency, t.app.ui.count_in, t.app.ui.thin_after_write);
    use_row(&mut t, "Plug-in Windows Follow transit");
    show(&mut t, Category::Audio);
    use_row(&mut t, "Monitor Armed Tracks");
    use_row(&mut t, "Low Latency");
    show(&mut t, Category::Recording);
    use_row(&mut t, "Count-in");
    use_row(&mut t, "Thin after write");
    let after = (t.app.ui.editors_follow, t.app.ui.monitor_armed, t.app.ui.low_latency, t.app.ui.count_in, t.app.ui.thin_after_write);
    assert_eq!(after, (!before.0, !before.1, !before.2, !before.3, !before.4));
    assert_eq!((t.app.engine.is_dirty(), t.app.engine.revision), session, "this computer's settings never touch the session");
}

#[test]
fn a_list_picks_middle_c_and_the_interface_zoom() {
    let mut t = opened();
    let pick = |t: &mut T, name: &str, text: &str| {
        use_row(t, name);
        let face = row_of(t, name).0;
        let at = crate::menu_padding_tests::texts(&t.shapes, text).into_iter().find(|r| r.min.y > face[3]).unwrap_or_else(|| panic!("no {text:?}"));
        t.click(r4(at), "primary");
    };
    pick(&mut t, "Middle C", "C4");
    assert_eq!(t.app.ui.middle_c.label(), "C4");
    show(&mut t, Category::Appearance);
    let appearance = t.app.ui.appearance;
    pick(&mut t, "Appearance", "Light");
    assert_eq!(t.app.ui.appearance, appearance, "Light is listed and cannot be picked yet");
    key(&mut t, "Escape");
    pick(&mut t, "Interface zoom", "125%");
    assert!((t.app.ui.ui_zoom - 1.25).abs() < 0.001, "{}", t.app.ui.ui_zoom);
}

#[test]
fn a_setting_that_cannot_change_is_disabled_and_says_why() {
    let t = opened();
    assert!(!row_of(&t, "Check for New Versions on Launch").1, "this app has no update check");
    let why = t.app.update_check_unavailable().unwrap();
    assert!(!crate::menu_padding_tests::texts(&t.shapes, why).is_empty(), "{why:?} shows in the row");
}

#[test]
fn low_latency_cannot_change_during_a_take_and_the_search_shows_why() {
    let dir = transit_test_support::TestDir::new("settings-recording");
    let mut t = opened();
    t.app.autosave_dir = Some(dir.join("Autosave"));
    t.app.player = Some(transit_playback::Player::prepare_device_free(t.app.engine.session_arc()).unwrap());
    let track = t.track("midi", "Keys");
    t.app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
    t.app.settings_window.query = "low latency".into();
    t.frames(2);
    assert!(row_of(&t, "Low Latency").1, "it can change before the take");
    t.app.ui.count_in = true;
    t.app.run("transport.record", json!({})).unwrap();
    assert!(t.app.record_engaged(), "{}", t.app.status);
    t.app.settings_window.query = "low latency".into();
    window_frame(&mut t);
    let (rect, enabled) = row_of(&t, "Low Latency");
    assert!(!enabled && rect[2] > rect[0]);
}

/// Draws the window alone, so nothing else in the frame moves the take on.
fn window_frame(t: &mut T) {
    let app = &mut t.app;
    let mut out = t.ctx.run_ui(egui::RawInput::default(), |ui| window(app, ui.ctx()));
    out.textures_delta.clear();
    t.shapes = out.shapes;
    assert!(!crate::menu_padding_tests::texts(&t.shapes, crate::low_latency::REFUSED_RECORDING).is_empty(), "the row says why");
}

#[test]
fn the_session_setting_edits_the_session_and_can_be_undone() {
    let mut t = opened();
    show(&mut t, Category::Session);
    let before = t.app.engine.session().touch_return_ms;
    // The slider's rail is the right part of the control, after its value.
    let r = row_of(&t, "Touch return ramp").0;
    t.click([r[2] - 20.0, r[1], r[2] - 10.0, r[3]], "primary");
    assert_ne!(t.app.engine.session().touch_return_ms, before);
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.app.engine.session().touch_return_ms, before);
}

/// Whether the window titled `front` is above the one titled `back`.
fn above(t: &T, front: &str, back: &str) -> bool {
    let order: Vec<_> = t.ctx.memory(|m| m.layer_ids().collect());
    let at = |title: &str| order.iter().position(|l| *l == layout_gate::window(title)).unwrap_or_else(|| panic!("{title} is not shown"));
    at(front) > at(back)
}

#[test]
fn the_key_and_the_audio_devices_row_bring_an_open_window_to_the_front() {
    let mut t = T::new();
    t.input("ui.key", json!({"key": "Comma", "cmd": true}));
    assert!(t.app.settings_window.layout.open, "Ctrl+, opens the window");
    show(&mut t, Category::Audio);
    use_row(&mut t, "Audio Devices");
    assert!(t.app.audio_devices.open);
    assert!(above(&t, "Audio Devices", TITLE));
    t.app.run("window.settings", json!({"value": true})).unwrap();
    t.frames(3);
    assert!(above(&t, TITLE, "Audio Devices"), "asked for again, it comes back to the front");
    // A change that waits for Apply survives the row's button.
    t.app.audio_devices.draft.buffer_size = Some(512);
    use_row(&mut t, "Audio Devices");
    assert!(above(&t, "Audio Devices", TITLE), "open already, it comes to the front");
    assert_eq!(t.app.audio_devices.draft.buffer_size, Some(512));
}

#[test]
fn the_keyboard_row_opens_the_shortcuts_window() {
    let mut t = opened();
    show(&mut t, Category::Keyboard);
    use_row(&mut t, "Keyboard Shortcuts");
    assert!(t.app.ui.show_shortcuts);
}

#[test]
fn the_command_flips_the_window_and_starts_a_new_search() {
    let mut t = opened();
    t.input("ui.text", json!({"text": "zoom"}));
    assert_eq!(t.app.run("window.settings", json!({"value": true})).unwrap()["open"], true);
    t.frames(2);
    assert_eq!(t.app.settings_window.layout.category, Some("General"));
    assert_eq!(t.app.run("window.settings", json!({})).unwrap()["open"], false, "without value it flips");
    t.frames(2);
    assert!(!t.app.settings_window.layout.open);
}

#[test]
fn no_button_overlaps_text_or_leaves_the_window_in_any_category_or_search() {
    for zoom in layout_gate::SCALES {
        let mut t = opened();
        t.app.ui.ui_zoom = zoom;
        let layer = layout_gate::window(TITLE);
        layout_gate::watch(&t.ctx, layer);
        t.frames(4);
        let mut sizes = Vec::new();
        for c in Category::ALL {
            show(&mut t, c);
            layout_gate::assert_clean(&t.ctx, layer);
            // The title bar spans the window: its close icon sits at the window's right edge.
            let window = t.app.settings_window.layout.window;
            let icons = crate::title_bar::painted(&t.ctx, layer);
            assert!(icons.len() == 1 && window[2] - icons[0].center.x < 24.0, "{icons:?} in {window:?}");
            // The gate leaves sliders out: no control may reach over its row's description.
            for (name, r, _) in &t.app.settings_window.layout.rows {
                assert!(r[2] - r[0] <= CONTROL_WIDTH, "{name} is wider than the controls' column: {r:?}");
            }
            sizes.push(t.app.settings_window.layout.window);
        }
        t.app.settings_window.query = "e".into();
        t.frames(3);
        assert!(names(&t).len() > 6, "a long list of results");
        layout_gate::assert_clean(&t.ctx, layer);
        sizes.push(t.app.settings_window.layout.window);
        assert!(sizes.iter().all(|s| *s == sizes[0]), "the window keeps its size and place: {sizes:?}");
    }
}

/// 1024 by 768 at 300% interface zoom is 341 by 256 points: every control stays on the screen, so
/// the zoom can be set back from here.
#[test]
fn on_a_small_or_enlarged_screen_every_control_stays_reachable() {
    let frames = |app: &mut StudioApp, ctx: &egui::Context, screen: egui::Vec2| {
        for _ in 0..4 {
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)), ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| window(app, ui.ctx()));
            out.textures_delta.clear();
        }
    };
    for (screen, columns) in [(egui::vec2(341.0, 256.0), false), (egui::vec2(480.0, 300.0), false), (egui::vec2(700.0, 500.0), true)] {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default());
        let ctx = egui::Context::default();
        crate::theme::apply_pinned(&ctx, egui::Theme::Dark);
        app.toggle_settings(Some(true));
        // Open at full size first, as when the zoom changes while the window is open.
        frames(&mut app, &ctx, egui::vec2(1400.0, 800.0));
        for c in Category::ALL {
            app.settings_window.category = c;
            frames(&mut app, &ctx, screen);
            let lay = &app.settings_window.layout;
            // egui rounds a window it moves back onto the screen, by less than a point.
            let on_screen = lay.window[0] >= 0.0 && lay.window[2] < screen.x + 1.0 && lay.window[3] < screen.y + 1.0;
            assert!(on_screen, "{screen}: {:?}", lay.window);
            for (name, r, _) in &lay.rows {
                assert!(r[0] >= lay.window[0] && r[2] <= lay.window[2], "{screen}: {name} at {r:?} in {:?}", lay.window);
            }
            let beside = lay.categories[0].1[0] == lay.categories[1].1[0];
            assert_eq!(beside, columns, "{screen}: one column of categories only where there is room");
        }
    }
}

#[test]
fn the_zoom_list_marks_a_step_only_where_the_menu_does() {
    let mut t = opened();
    t.app.ui.ui_zoom = 0.75 * 1.1 * 1.1 * 1.1;
    show(&mut t, Category::Appearance);
    use_row(&mut t, "Interface zoom");
    let face = row_of(&t, "Interface zoom").0;
    let checks = |t: &T| {
        let below = |b: egui::Rect| b.min.y > face[3] && b.min.x >= face[0] - 1.0 && b.max.x < face[2];
        t.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Mesh(m) if m.calc_bounds().width() > 0.0 && below(m.calc_bounds()))).count()
    };
    assert_eq!(checks(&t), 0, "99.8% is not the 100% step");
    t.app.ui.ui_zoom = 1.0;
    t.frames(3);
    assert_eq!(checks(&t), 1, "100% is");
}
