//! Input following on screen (ADR 0043 amendment 2026-12-07 (2), item 8, 1f: Settings and EXT):
//! the inputs listed (connected ports, profiles, stored sync entries, another backend's stored
//! request set Off from its row), the Follow rows and their captions, the sync source line and its
//! warning card, the rows disabled while the transport runs; EXT's looks, its click and refusal,
//! its right-click, its hover pane, its fixed width and the transport bar's layout at 1.0, 1.5 and
//! 2.0 pixels per point. Runtime facts are injected; no device is listed or opened.
use super::*;
#[cfg(not(feature = "clock-follow-rig"))]
use crate::midi_sync::follow::{CAPTION_FOLLOWING, CAPTION_OFF};
use crate::midi_sync::follow::{CAPTION_IN_DISCONNECTED, CAPTION_SET_NOT_FOLLOWED, WARNING_AMBIGUOUS};
use crate::midi_sync::{Read, World};
#[cfg(not(feature = "clock-follow-rig"))]
use transit_model::midi_sync::SyncMode;
use transit_model::midi_sync::SyncPort;
use transit_playback::player::{MidiGuardView, SyncStatus};

fn port(name: &str) -> SyncPort {
    SyncPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

fn entry(name: &str, mode: &str) -> Value {
    json!({"port": {"backend": "fake", "name": name}, "mode": mode})
}

fn facts(inputs: &[&str]) -> World {
    World {
        backend: Some("fake".into()),
        outputs: Some(Vec::new()),
        inputs: inputs.iter().map(|n| port(n)).collect(),
        inputs_known: true,
        read: Read::Status(SyncStatus::default()),
        guard: Some(MidiGuardView::default()),
        worker: None,
    }
}

/// `stored` and `inputs`, the effective source handed over and (when `following`) in force.
fn app_with(t: &mut T, stored: Value, inputs: &[&str], following: bool) {
    t.app.ui.midi_sync = serde_json::from_value(stored).unwrap();
    let mut world = facts(inputs);
    t.app.push_sync_source(&world);
    if following {
        world.guard =
            Some(MidiGuardView { source: t.app.midi_sync.follow.current.clone(), source_opening: Some((1, 0)), ..MidiGuardView::default() });
    }
    t.app.midi_sync.world = Some(world);
    t.frames(3);
}

fn midi(stored: Value, inputs: &[&str]) -> T {
    let mut t = T::new();
    app_with(&mut t, stored, inputs, false);
    t.open_window();
    t.section("section_midi");
    t
}

fn all(t: &T, key: &str) -> Vec<(String, [f32; 4])> {
    t.layout()["controls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["value"] == key)
        .map(|c| (c["label"].as_str().unwrap_or_default().to_owned(), serde_json::from_value(c["rect"].clone()).unwrap()))
        .collect()
}

/// The segment `i` (0 Off, 1 Transport) of a Follow track.
fn segment(track: [f32; 4], i: usize) -> (f32, f32) {
    let w = (track[2] - track[0]) / 2.0;
    (track[0] + w * (i as f32 + 0.5), (track[1] + track[3]) / 2.0)
}

// A default-build fact (the row offers no Transport and Clock); a rig build offers the third segment.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn inputs_are_listed_with_a_follow_row_per_port_and_another_backends_request_can_be_set_off() {
    let stored = json!({"inputs": [entry("Stored", "off"), {"port": {"backend": "other", "name": "Far"}, "mode": "transport"}]});
    let mut t = T::new();
    t.app.ui.midi_transport.insert("Profiled".into(), Default::default());
    app_with(&mut t, stored, &["Drum"], false);
    t.open_window();
    t.section("section_midi");
    let rows: Vec<String> = all(&t, "sync_follow").into_iter().map(|(l, _)| l).collect();
    assert_eq!(rows, ["Drum", "Stored", "Far"], "connected, stored for this backend, then another backend's request (a profile alone has no port)");
    assert_eq!(all(&t, "sync_other_block")[0].0, "Far · other (disconnected)");
    assert_eq!(all(&t, "sync_source_line")[0].0, "Sync source: Far (disconnected) · Transport · following off");
    let far = all(&t, "sync_follow")[2].1;
    t.click(segment(far, 0));
    assert!(t.app.ui.midi_sync.requested_source().is_none(), "set Off from its row");
    assert_eq!(all(&t, "sync_source_line")[0].0, "Sync source: none");
}

// A default-build fact (the click lands on Transport, the last of two segments); a rig build has three.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn a_follow_click_chooses_the_source_and_its_caption_line_and_ext_follow() {
    let mut t = midi(json!({}), &["Drum", "Keys"]);
    assert!(!t.app.arrange.layout.transport.contains_key("ext"), "no request: no EXT");
    let drum = all(&t, "sync_follow")[0].1;
    t.click(segment(drum, 1));
    assert_eq!(t.app.ui.midi_sync.requested_source().map(|i| (i.port.name.clone(), i.mode)), Some(("Drum".into(), SyncMode::Transport)));
    assert!(t.app.ui.midi_sync.following_on(), "a new choice is followed");
    assert!(t.app.arrange.layout.transport.contains_key("ext"));
    // In force (the MIDI side acknowledged): following.
    let current = t.app.midi_sync.follow.current.clone();
    if let Some(w) = &mut t.app.midi_sync.world {
        w.guard = Some(MidiGuardView { source: current, source_opening: Some((1, 0)), ..MidiGuardView::default() });
    }
    t.frames(3);
    assert_eq!(all(&t, "sync_source_line")[0].0, "Sync source: Drum · Transport · following");
    assert_eq!(all(&t, "sync_follow_caption").into_iter().map(|(l, _)| l).collect::<Vec<_>>(), [CAPTION_FOLLOWING]);
    // EXT off from the transport bar: the caption of state off.
    let ext = t.app.arrange.layout.transport["ext"];
    t.click(mid(ext));
    assert!(!t.app.ui.midi_sync.following_on());
    assert_eq!(all(&t, "sync_follow_caption").into_iter().map(|(l, _)| l).collect::<Vec<_>>(), [CAPTION_OFF]);
    // Clicking the selected segment again is an explicit choice: it repairs duplicate entries and
    // keeps following as it was.
    t.app.ui.midi_sync.inputs.push(serde_json::from_value(entry("Drum", "off")).unwrap());
    t.frames(2);
    let drum = all(&t, "sync_follow")[0].1;
    t.click(segment(drum, 1));
    assert_eq!(t.app.ui.midi_sync.inputs.len(), 1, "repaired");
    assert!(!t.app.ui.midi_sync.following_on(), "re-choosing the displayed mode keeps following off");
}

/// The rig-build counterpart of the two tests above: the Follow row offers a third segment,
/// Transport and Clock (the drawn track is exactly as wide as the three segments' texts with their
/// padding, which two segments are not), and a click on it chooses Transport and Clock for that
/// port, followed, through the same `midi.sync_input` path.
#[cfg(feature = "clock-follow-rig")]
#[test]
fn a_rig_builds_follow_row_offers_transport_and_clock_and_a_click_on_it_chooses_it() {
    use crate::widgets::segmented::{PADDING, SEGMENT_PAD};
    use transit_model::midi_sync::SyncMode;
    assert!(transit_model::midi_sync::clock_follow_available(), "a rig build offers Transport and Clock");
    let mut t = midi(json!({}), &["Drum"]);
    let drum = all(&t, "sync_follow")[0].1;
    let painter = egui::Painter::new(t.ctx.clone(), egui::LayerId::background(), egui::Rect::EVERYTHING);
    let natural = |s: &str| crate::widgets::role_size(&painter, &crate::tokens::VALUE, s).x + 2.0 * SEGMENT_PAD;
    let [off, transport, clock] = ["Off", "Transport", "Transport and Clock"].map(natural);
    let width = drum[2] - drum[0];
    assert!((width - (off + transport + clock + 2.0 * PADDING)).abs() < 1.0, "three segments: track {width}, segments {off} {transport} {clock}");
    assert!((width - (off + transport + 2.0 * PADDING)).abs() > clock / 2.0, "not two segments: track {width}");
    // The third segment's center: the track's right edge less its padding and half the segment.
    t.click((drum[2] - PADDING - clock / 2.0, (drum[1] + drum[3]) / 2.0));
    assert_eq!(t.app.midi_sync.error, None, "the click's command was refused");
    assert_eq!(
        t.app.ui.midi_sync.requested_source().map(|i| (i.port.name.clone(), i.mode)),
        Some(("Drum".into(), SyncMode::TransportAndClock))
    );
    assert!(t.app.ui.midi_sync.following_on(), "a new choice is followed");
    // The Transport segment still chooses Transport (the second of three).
    let drum = all(&t, "sync_follow")[0].1;
    t.click((drum[0] + PADDING + off + transport / 2.0, (drum[1] + drum[3]) / 2.0));
    assert_eq!(t.app.ui.midi_sync.requested_source().map(|i| i.mode), Some(SyncMode::Transport));
}

#[test]
fn an_ambiguous_request_shows_the_warning_card_and_each_rows_caption() {
    let t = midi(
        json!({"inputs": [entry("Drum", "transport"), entry("Keys", "transport"), entry("Gone", "transport")], "following": "transport"}),
        &["Drum", "Keys"],
    );
    assert_eq!(all(&t, "sync_source_line")[0].0, "Sync source: none");
    assert_eq!(all(&t, "sync_source_warning")[0].0, WARNING_AMBIGUOUS);
    let captions: Vec<String> = all(&t, "sync_follow_caption").into_iter().map(|(l, _)| l).collect();
    assert_eq!(captions, [CAPTION_SET_NOT_FOLLOWED, CAPTION_IN_DISCONNECTED, CAPTION_SET_NOT_FOLLOWED], "Drum, Gone (disconnected first), Keys");
    let line = all(&t, "sync_source_line")[0].1;
    let card = all(&t, "sync_source_warning")[0].1;
    assert!(card[1] >= line[3] - 0.5 && card[3] <= all(&t, "midi_transport_buttons")[0].1[1] + 0.5, "under the line, above the blocks");
}

#[test]
fn while_the_transport_runs_the_follow_rows_are_disabled_with_the_reason() {
    let mut t = midi(json!({"inputs": [entry("Drum", "transport")]}), &["Drum"]);
    t.app.engine.transport.playing = true;
    t.frames(3);
    let before = t.app.ui.midi_sync.clone();
    let drum = all(&t, "sync_follow")[0].1;
    t.click(segment(drum, 0));
    assert_eq!(t.app.ui.midi_sync, before, "disabled: nothing ran");
    assert_eq!(all(&t, "sync_follow_hover")[0].0, "Stop the transport and finish pending work before changing sync settings.");
    // EXT's click while running: refused with the reason on the status line, nothing changed.
    let ext = t.app.arrange.layout.transport["ext"];
    t.click(mid(ext));
    assert_eq!(t.app.ui.midi_sync, before);
    assert_eq!(t.app.status.shown(), "Stop the transport and finish pending work before changing sync settings.");
}

#[test]
fn ext_shows_each_look_at_one_width_refuses_ambiguity_and_opens_midi_on_right_click() {
    use crate::theme::TOKENS;
    let mut t = T::new();
    let mut seen = Vec::new();
    let looks: Vec<(Value, &[&str], bool, (egui::Color32, egui::Color32))> = vec![
        (json!({"inputs": [entry("Drum", "transport")]}), &["Drum"], false, (TOKENS.surface_raised, TOKENS.line)),
        (json!({"inputs": [entry("Drum", "transport")], "following": "transport"}), &["Drum"], true, (TOKENS.toggle_option_fill, TOKENS.signal)),
        (json!({"inputs": [entry("Drum", "transport")], "following": "transport"}), &[], false, (TOKENS.toggle_option_fill, TOKENS.signal)),
        (json!({"inputs": [entry("Drum", "transport"), entry("Keys", "transport")]}), &["Drum"], false, (TOKENS.surface_raised, TOKENS.line)),
    ];
    for (stored, inputs, following, (fill, border)) in looks {
        app_with(&mut t, stored, inputs, following);
        let drawn = t.app.arrange.layout.transport["ext"];
        seen.push(drawn[2] - drawn[0]);
        let view = t.app.follow_view(&t.app.sync_world());
        let (f, _, b) = crate::widgets::toggle::colors(crate::widgets::toggle::Role::Option, view.ext_look().unwrap().lit, true);
        assert_eq!((f, b), (fill, border), "{}", view.state);
    }
    assert!(seen.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01), "one width for every look: {seen:?}");
    // Ambiguous: the click is refused with its text.
    let ext = t.app.arrange.layout.transport["ext"];
    t.click(mid(ext));
    assert_eq!(t.app.status.shown(), "More than one input is set to follow sync. Choose one in Audio Devices > MIDI.");
    // Right-click opens Audio Devices on MIDI, also while playing.
    t.app.engine.transport.playing = true;
    t.frames(2);
    t.control("ui.click", json!({"x": mid(ext).0, "y": mid(ext).1, "button": "secondary"})).unwrap();
    t.frames(5);
    assert_eq!((t.layout()["open"].clone(), t.app.ui.audio_devices_section.as_str()), (json!(true), "section_midi"));
}

#[test]
fn the_hover_pane_shows_after_the_delay_below_ext_and_the_bar_layout_holds_at_each_zoom() {
    for zoom in [1.0_f32, 1.5, 2.0] {
        let mut t = T::new();
        t.app.ui.ui_zoom = zoom;
        t.screen = egui::vec2(1920.0, 1080.0) / zoom;
        t.frames(3);
        app_with(&mut t, json!({"inputs": [entry("Drum", "transport")], "following": "transport"}), &["Drum"], true);
        let ext = t.app.arrange.layout.transport["ext"];
        let at = egui::pos2(mid(ext).0, mid(ext).1);
        t.events.push(egui::Event::PointerMoved(at));
        t.frames(1);
        // The neighbors: nothing in the bar overlaps EXT.
        for (name, r) in &t.app.arrange.layout.transport {
            if name != "ext" {
                assert!(r[2] <= ext[0] + 0.5 || r[0] >= ext[2] - 0.5, "{zoom} ppp: {name} {r:?} overlaps EXT {ext:?}");
            }
        }
        assert!((ext[3] - ext[1] - 28.0).abs() < 0.5, "{zoom} ppp: the bar's button height");
        // After the tooltip delay, the pane under EXT with its rows.
        t.frames(40);
        let shown = t.app.midi_sync.ext_drawn.clone().and_then(|d| d.pane).expect("the pane after the delay");
        let (rect, pane) = shown;
        // 4 below EXT, from its left edge, or kept inside the window where EXT is near the right.
        assert!((rect.min.y - ext[3] - 4.0).abs() < 1.0, "{zoom} ppp: 4 below EXT: {rect:?} {ext:?}");
        assert!((rect.min.x - ext[0]).abs() < 1.0 || (rect.max.x <= t.screen.x + 0.5 && rect.min.x < ext[0]), "{zoom} ppp: {rect:?} {ext:?}");
        assert!((rect.width() - 300.0).abs() < 1.5, "{zoom} ppp: 300 wide: {rect:?}");
        assert_eq!(pane.title, "Following transport");
        assert_eq!(pane.rows[0], ("Source", "Drum".to_owned()));
    }
}
