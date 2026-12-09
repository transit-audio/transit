//! Audio Devices > MIDI's **Send sync to MIDI devices** group (ADR 0043 amendment 2026-12-07 (2),
//! installment 1e, item 8, UI): the rows and their captions, the fault card and Resync, the rows
//! disabled while the transport runs, the refused-race error line and its removal, one row per
//! port, the Learn block below the outputs, Clock and Idle clock (slice 2), the Clock-only card line,
//! nothing of input following drawn without a request, the input
//! block's suspended caption, the delay field committing once, and the layout at 1.0, 1.5 and 2.0
//! pixels per point. Runtime facts are injected; no device is listed or opened.
use super::*;
use crate::layout_gate;
use crate::midi_sync::{Read, World};
use transit_model::midi_sync::SyncPort;
use transit_playback::player::midi_out::sync::{Counts, Message, Status};
use transit_playback::player::{MidiGuardView, SyncOpenState, SyncPortStatus, SyncRecord, SyncResyncAdmission, SyncStatus};

fn port(name: &str) -> SyncPort {
    SyncPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

fn out(name: &str) -> transit_model::MidiOutPort {
    transit_model::MidiOutPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

fn hosted(name: &str, status: Status) -> SyncPortStatus {
    SyncPortStatus { port: out(name), status, label: None, counts: Counts::default(), open: Some(SyncOpenState::Open) }
}

fn world(outputs: &[&str], ports: Vec<SyncPortStatus>, records: Vec<SyncRecord>) -> World {
    World {
        backend: Some("fake".into()),
        outputs: Some(outputs.iter().map(|n| port(n)).collect()),
        inputs: Vec::new(),
        inputs_known: true,
        read: Read::Status(SyncStatus { instance: 3, ports, records, ..SyncStatus::default() }),
        guard: None,
        worker: None,
    }
}

/// The window on its MIDI section with `stored` sync preferences and runtime `facts`.
fn midi(stored: serde_json::Value, facts: World) -> T {
    let mut t = T::new();
    t.app.ui.midi_sync = serde_json::from_value(stored).unwrap();
    t.app.midi_sync.world = Some(facts);
    t.open_window();
    t.section("section_midi");
    t
}

fn controls(t: &T) -> Vec<(String, String, [f32; 4])> {
    t.layout()["controls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["label"].as_str().unwrap_or_default().to_owned(),
                c["value"].as_str().unwrap_or_default().to_owned(),
                serde_json::from_value(c["rect"].clone()).unwrap(),
            )
        })
        .collect()
}

fn all(t: &T, key: &str) -> Vec<(String, [f32; 4])> {
    controls(t).into_iter().filter(|(_, k, _)| k == key).map(|(l, _, r)| (l, r)).collect()
}

fn sending(entries: &[(&str, bool)]) -> serde_json::Value {
    json!({"outputs": entries.iter().map(|(n, song)| json!({"port": {"backend": "fake", "name": n}, "transport": true, "song_position": song})).collect::<Vec<_>>()})
}

#[test]
fn the_output_rows_show_their_switches_captions_and_nothing_of_following() {
    let facts = world(
        &["Drum Machine", "Sequencer", "Unused"],
        vec![hosted("Drum Machine", Status::Stopped), hosted("Sequencer", Status::GuardPending)],
        vec![],
    );
    let mut stored = sending(&[("Drum Machine", false), ("Sequencer", true)]);
    stored["outputs"].as_array_mut().unwrap().push(json!({"port": {"backend": "fake", "name": "Gone"}, "transport": true}));
    let mut t = midi(stored, facts);
    let names: Vec<String> = all(&t, "sync_name").into_iter().map(|(l, _)| l).collect();
    assert_eq!(names, ["Drum Machine", "Gone (disconnected)", "Sequencer", "Unused"], "the current backend's ports by name, one row each");
    let captions: Vec<String> = all(&t, "sync_caption").into_iter().map(|(l, _)| l).collect();
    assert_eq!(
        captions,
        [crate::midi_sync::CAPTION_PATTERN, crate::midi_sync::CAPTION_DISCONNECTED, crate::midi_sync::CAPTION_PREPARING],
        "the unused port (Transport off) shows nothing"
    );
    assert_eq!(all(&t, "sync_clock").len(), 4, "Clock in every row (slice 2)");
    assert_eq!(all(&t, "sync_transport").len(), 4);
    assert_eq!(all(&t, "sync_song_position").len(), 4);
    assert_eq!(all(&t, "sync_idle_clock").len(), 4, "Idle clock in every row (slice 2)");
    // Clock before Transport, Idle clock after Song Position on locate, then Delay.
    let order =
        ["sync_clock", "sync_transport", "sync_song_position", "sync_idle_clock", "sync_delay_label", "sync_delay"].map(|k| all(&t, k)[0].1[0]);
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    assert_eq!(all(&t, "sync_delay").len(), 4);
    assert_eq!(all(&t, "sync_heading")[0].0, "Send sync to MIDI devices");
    // Not drawn in this build: Transport and Clock; with no input and no request, no Follow row and
    // no EXT (installment 1f), and the sync source line reads none.
    for (label, _, _) in controls(&t) {
        assert!(!["Follow", "Off", "Transport and Clock"].contains(&label.as_str()), "{label}");
    }
    assert_eq!(all(&t, "sync_source_line").into_iter().map(|(l, _)| l).collect::<Vec<_>>(), ["Sync source: none"]);
    assert!(all(&t, "sync_follow").is_empty());
    assert!(!t.app.arrange.layout.transport.contains_key("ext"), "no EXT in the transport bar");
    // The Learn block sits below the output group.
    let last_row = all(&t, "sync_delay").iter().map(|(_, r)| r[3]).fold(f32::MIN, f32::max);
    let learn = t.control_rect("midi_learn");
    assert!(learn[1] >= last_row, "Learn below the outputs: {learn:?} vs {last_row}");
    let note = t.control_rect("midi_note");
    assert!(all(&t, "sync_heading")[0].1[1] > note[1], "the output group follows the inputs' note");
    // With no output port: the empty state.
    t.app.midi_sync.world = Some(world(&[], vec![], vec![]));
    t.app.ui.midi_sync = Default::default();
    t.frames(3);
    assert_eq!(all(&t, "sync_none")[0].0, "No MIDI outputs available");
}

/// Sixteen sending outputs saved under another backend (kept, not shown) fill the limit: turning
/// on Transport for this backend's port is refused by the command, and the refusal shows as the
/// error line in the command's words until the next accepted sync change.
#[test]
fn a_click_runs_the_command_and_a_refused_race_shows_the_error_line_until_the_next_accepted_change() {
    let mut stored =
        json!({"outputs": (0..16).map(|i| json!({"port": {"backend": "other", "name": format!("Far {i}")}, "transport": true})).collect::<Vec<_>>()});
    stored["outputs"].as_array_mut().unwrap().push(json!({"port": {"backend": "fake", "name": "Near"}, "song_position": false}));
    let mut t = midi(stored, world(&["Near"], vec![], vec![]));
    t.click(mid(all(&t, "sync_transport")[0].1));
    let error = all(&t, "sync_error");
    assert_eq!(error[0].0, "Sync can be set for at most 16 MIDI outputs. Turn one off first.", "the command's words");
    assert!(!t.app.ui.midi_sync.output(&port("Near")).unwrap().transport, "refused: unchanged");
    t.click(mid(all(&t, "sync_song_position")[0].1));
    assert_eq!(all(&t, "sync_error").len(), 1, "Song Position is disabled while Transport is off: nothing ran, the line stays");
    t.app.ui.midi_sync.outputs.retain(|o| o.port.backend == "fake");
    t.frames(2);
    t.click(mid(all(&t, "sync_transport")[0].1));
    assert!(t.app.ui.midi_sync.output(&port("Near")).unwrap().transport, "applied at once, without Apply");
    assert!(all(&t, "sync_error").is_empty(), "the next accepted change clears the line");
}

#[test]
fn while_the_transport_runs_the_rows_are_disabled_and_clicks_change_nothing() {
    let mut t = midi(sending(&[("Out", true)]), world(&["Out"], vec![hosted("Out", Status::Running)], vec![]));
    t.app.engine.transport.playing = true;
    t.frames(3);
    let before = t.app.ui.midi_sync.clone();
    for key in ["sync_transport", "sync_song_position"] {
        let r = all(&t, key)[0].1;
        t.click(mid(r));
    }
    assert_eq!(t.app.ui.midi_sync, before, "disabled: nothing ran");
    assert!(all(&t, "sync_error").is_empty(), "a disabled row runs no command, so nothing was refused");
}

#[test]
fn the_fault_card_carries_resync_and_its_uncertain_line() {
    let record = |last: Option<transit_playback::player::LastResync>| SyncRecord {
        port: out("Out"),
        faults: 2,
        unresolved: true,
        last_resync: last,
        last_sent: Some(Message::Stop),
    };
    let mut t = midi(sending(&[("Out", true)]), world(&["Out"], vec![hosted("Out", Status::Fault)], vec![record(None)]));
    t.app.midi_sync.resync = Some((SyncResyncAdmission::Admitted, Vec::new()));
    assert_eq!(all(&t, "sync_fault_card")[0].0, "MIDI sync fault: resync required");
    assert!(all(&t, "sync_fault_line").is_empty());
    let card = all(&t, "sync_fault_card")[0].1;
    let button = all(&t, "sync_resync")[0].1;
    assert!(button[2] <= card[2] + 0.5 && button[0] > (card[0] + card[2]) / 2.0, "Resync at the card's right edge: {button:?} in {card:?}");
    t.click(mid(button));
    assert_eq!(t.app.midi_sync.resync.as_ref().unwrap().1, [(out("Out"), 3, 2)], "Resync ran midi.sync_resync with the fault identity");
    // The last Resync for this very fault was uncertain: its line; for another fault: nothing.
    let uncertain = |count| transit_playback::player::LastResync { worker: 3, count, result: transit_playback::player::ResyncResult::Uncertain };
    t.app.midi_sync.world = Some(world(&["Out"], vec![hosted("Out", Status::Fault)], vec![record(Some(uncertain(2)))]));
    t.frames(3);
    assert_eq!(all(&t, "sync_fault_line")[0].0, crate::midi_sync::CARD_UNCERTAIN);
    t.app.midi_sync.world = Some(world(&["Out"], vec![hosted("Out", Status::Fault)], vec![record(Some(uncertain(1)))]));
    t.frames(3);
    assert!(all(&t, "sync_fault_line").is_empty(), "an outcome of an older fault decorates nothing");
    // A refused Resync shows its text in the status line.
    t.app.midi_sync.resync = Some((SyncResyncAdmission::MailboxFull, Vec::new()));
    t.click(mid(all(&t, "sync_resync")[0].1));
    assert_eq!(t.app.status.shown(), "Resync could not be requested. Try again.");
}

#[test]
fn the_input_block_says_when_sending_transport_suspends_its_buttons() {
    let mut facts = world(&["Keys"], vec![hosted("Keys", Status::Stopped)], vec![]);
    facts.inputs = vec![port("Keys"), port("Pads")];
    facts.guard = Some(MidiGuardView { in_force: vec![out("Keys")], ..MidiGuardView::default() });
    let mut t = T::new();
    t.app.ui.midi_transport.insert("Keys".into(), Default::default());
    t.app.ui.midi_transport.insert("Pads".into(), Default::default());
    t.app.ui.midi_sync = serde_json::from_value(sending(&[("Keys", true)])).unwrap();
    t.app.midi_sync.world = Some(facts);
    t.open_window();
    t.section("section_midi");
    let suspended = all(&t, "midi_suspended");
    assert_eq!(suspended.len(), 1, "only the sending device's block");
    assert_eq!(suspended[0].0, "Transport buttons suspended: sending transport to this device");
    let keys_row = all(&t, "midi_transport_buttons")[0].1;
    assert!(suspended[0].1[1] >= keys_row[3] - 0.5, "under its Transport buttons row");
}

#[test]
fn the_delay_field_commits_one_transaction_when_the_drag_ends() {
    let mut t = midi(sending(&[("Out", true)]), world(&["Out"], vec![hosted("Out", Status::Stopped)], vec![]));
    let field = all(&t, "sync_delay")[0].1;
    let (x, y) = mid(field);
    t.control("ui.drag", json!({"x": x, "y": y, "to_x": x + 50.0, "to_y": y, "steps": 10})).unwrap();
    t.frames(5);
    let stored = t.app.ui.midi_sync.output(&port("Out")).unwrap().output_delay_ms;
    assert!(stored > 1.0 && stored <= 5.5, "0.1 ms per point, committed at the drag's end: {stored}");
    assert_eq!(stored, (stored * 10.0).round() / 10.0, "one decimal");
}

/// The group's geometry at 1.0, 1.5 and 2.0 pixels per point: in each row the checkboxes, the
/// Delay label and the field share one vertical center and never overlap; captions and the fault
/// card wrap inside the pane; the section scrolls rather than clips (the dialog layout gate).
#[test]
fn the_sync_rows_lay_out_cleanly_at_each_scale() {
    for zoom in [1.0_f32, 1.5, 2.0] {
        let record = SyncRecord { port: out("Faulty Long Named Output"), faults: 1, unresolved: true, last_resync: None, last_sent: None };
        let facts = world(
            &["Faulty Long Named Output", "Pattern Box", "Waiting"],
            vec![hosted("Faulty Long Named Output", Status::Fault), hosted("Pattern Box", Status::Stopped)],
            vec![record],
        );
        let mut t = T::new();
        t.app.ui.ui_zoom = zoom;
        t.screen = egui::vec2(1920.0, 1080.0) / zoom;
        t.frames(3);
        t.app.ui.midi_sync =
            serde_json::from_value(sending(&[("Faulty Long Named Output", true), ("Pattern Box", false), ("Waiting", true)])).unwrap();
        t.app.midi_sync.world = Some(facts);
        layout_gate::watch(&t.ctx, layout_gate::window("Audio Devices"));
        t.open_window();
        t.section("section_midi");
        t.frames(2);
        assert_eq!(t.ctx.pixels_per_point(), zoom);
        let found = layout_gate::findings(&t.ctx, layout_gate::window("Audio Devices"));
        assert!(found.is_empty(), "{zoom} ppp: {found:?}");
        let rows = |key: &str| all(&t, key);
        let (clocks, checks, songs, idles) = (rows("sync_clock"), rows("sync_transport"), rows("sync_song_position"), rows("sync_idle_clock"));
        let (labels, fields) = (rows("sync_delay_label"), rows("sync_delay"));
        assert_eq!(checks.len(), 3);
        for i in 0..3 {
            let rects = [clocks[i].1, checks[i].1, songs[i].1, idles[i].1, labels[i].1, fields[i].1];
            let centers = rects.map(|r| mid(r).1);
            let spread = centers.iter().cloned().fold(f32::MIN, f32::max) - centers.iter().cloned().fold(f32::MAX, f32::min);
            assert!(spread <= 1.0, "{zoom} ppp row {i}: one vertical center: {centers:?}");
            for w in rects.windows(2) {
                assert!(w[0][2] <= w[1][0] + 0.5, "{zoom} ppp row {i}: no overlap: {rects:?}");
            }
            assert!((fields[i].1[2] - fields[i].1[0] - 76.0).abs() <= 1.0, "{zoom} ppp: the field is 76 points wide: {:?}", fields[i].1);
        }
        let pane = (t.screen.x - 40.0).clamp(480.0, 780.0) - 130.0 - 32.0;
        let left = clocks[0].1[0];
        for f in &fields {
            assert!(f.1[2] <= left + pane + 0.5, "{zoom} ppp: the row fits the pane: {:?}", f.1);
        }
        for (text, r) in rows("sync_caption").into_iter().chain(rows("sync_fault_card")) {
            assert!(r[2] <= left + pane + 0.5, "{zoom} ppp: {text} stays inside the pane: {r:?}");
        }
        assert!(rows("sync_fault_card").len() == 1 && rows("sync_caption").len() == 2, "{zoom} ppp");
        assert_eq!(
            rows("sync_caption").into_iter().map(|(l, _)| l).collect::<Vec<_>>(),
            [crate::midi_sync::CAPTION_PATTERN, crate::midi_sync::CAPTION_WAITING]
        );
    }
}

/// Each disabled control's hover (item 5, Availability) is the not-exclusive reason by its cause, in
/// its precedence (Rendering, then the host's fault, then the stop sentence), on every output
/// checkbox and delay field; Song Position on locate's own reason shows only while the host is
/// exclusive and Transport is off. The rows are drawn directly (no frame logic runs, so the host
/// state each cause sets stays as set).
#[test]
fn disabled_rows_hover_the_not_exclusive_reason_by_cause() {
    let stored = json!({"outputs": [
        {"port": {"backend": "fake", "name": "Out"}, "transport": true},
        {"port": {"backend": "fake", "name": "Quiet"}, "transport": false},
    ]});
    let prepare = |app: &mut StudioApp| {
        app.ui.midi_sync = serde_json::from_value(stored.clone()).unwrap();
        app.midi_sync.world = Some(world(&["Out", "Quiet"], vec![hosted("Out", Status::Stopped)], vec![]));
    };
    let hovers = |app: &mut StudioApp, key: &str| -> Vec<String> {
        let ctx = egui::Context::default();
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
        let mut drawn = Vec::new();
        let mut out = ctx.run_ui(raw, |ui| drawn = crate::midi_sync::rows::outputs(app, ui));
        out.textures_delta.clear();
        drawn.into_iter().filter(|(_, k, _)| *k == key).map(|(text, _, _)| text).collect()
    };
    let keys = ["sync_transport_hover", "sync_song_position_hover", "sync_delay_hover", "sync_clock_hover", "sync_idle_clock_hover"];
    let mut sim = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    prepare(&mut sim);
    assert!(
        hovers(&mut sim, keys[0]).is_empty() && hovers(&mut sim, keys[2]).is_empty() && hovers(&mut sim, keys[3]).is_empty(),
        "exclusive: enabled"
    );
    assert_eq!(hovers(&mut sim, keys[1]), [crate::midi_sync::SONG_POSITION_NEEDS_TRANSPORT], "only under Transport off");
    let idle = crate::midi_sync::IDLE_CLOCK_NEEDS_CLOCK;
    assert_eq!(idle, "Turn on Clock to send tempo while stopped.");
    assert_eq!(hovers(&mut sim, keys[4]), [idle, idle], "Idle clock disabled while Clock is off, on both rows");
    sim.engine.transport.playing = true;
    let stop = "Stop the transport and finish pending work before changing sync settings.";
    for key in keys {
        assert_eq!(hovers(&mut sim, key), [stop, stop], "{key}: the stop sentence on both rows");
    }
    let mut rig = crate::host::testing::device_free_app();
    prepare(&mut rig.app);
    rig.app.lifecycle.faulted = true;
    let faulted = "audio runtime is faulted; reopen it before submitting work";
    for key in keys {
        assert_eq!(hovers(&mut rig.app, key), [faulted, faulted], "{key}: the host's fault refusal");
    }
    rig.app.lifecycle.phase = crate::host::lifecycle::TransportPhase::Rendering { job: crate::host::lifecycle::RenderJob::Live };
    let rendering = "Rendering in real time: cancel the render first";
    for key in keys {
        assert_eq!(hovers(&mut rig.app, key), [rendering, rendering], "{key}: Rendering before the fault");
    }
}

/// Slice 2: Clock and Idle clock run `midi.sync_output` at once; a Clock-only port is configured
/// sending (its row shows its caption and card, never the Pattern caption), Idle clock is enabled
/// only with Clock, and a Clock-only fault card adds that the device's song position must be reset
/// on the device itself.
#[test]
fn clock_and_idle_clock_apply_at_once_and_a_clock_only_card_says_to_reset_the_device() {
    let stored = json!({"outputs": [{"port": {"backend": "fake", "name": "Box"}, "song_position": false}]});
    let mut t = midi(stored, world(&["Box"], vec![], vec![]));
    assert!(all(&t, "sync_caption").is_empty(), "not configured sending: nothing under the row");
    t.click(mid(all(&t, "sync_idle_clock")[0].1));
    assert!(t.app.ui.midi_sync.output(&port("Box")).unwrap().idle_clock, "Idle clock is disabled while Clock is off: unchanged");
    t.click(mid(all(&t, "sync_clock")[0].1));
    assert!(t.app.ui.midi_sync.output(&port("Box")).unwrap().clock, "applied at once, without Apply");
    t.frames(2);
    let captions: Vec<String> = all(&t, "sync_caption").into_iter().map(|(l, _)| l).collect();
    assert_eq!(captions, [crate::midi_sync::CAPTION_WAITING], "configured sending by its Clock; no Pattern caption without Transport");
    t.click(mid(all(&t, "sync_idle_clock")[0].1));
    assert!(!t.app.ui.midi_sync.output(&port("Box")).unwrap().idle_clock, "enabled with Clock on");
    // Hosted and stopped, Song Position off but Transport off: no Pattern caption (it needs Transport).
    t.app.midi_sync.world = Some(world(&["Box"], vec![hosted("Box", Status::Stopped)], vec![]));
    t.frames(3);
    assert!(all(&t, "sync_caption").is_empty(), "{:?}", all(&t, "sync_caption"));
    // A Clock-only fault: the card and its second line.
    let record = SyncRecord { port: out("Box"), faults: 1, unresolved: true, last_resync: None, last_sent: None };
    t.app.midi_sync.world = Some(world(&["Box"], vec![hosted("Box", Status::Fault)], vec![record]));
    t.frames(3);
    assert_eq!(all(&t, "sync_fault_card")[0].0, "MIDI sync fault: resync required");
    let lines: Vec<String> = all(&t, "sync_fault_line").into_iter().map(|(l, _)| l).collect();
    assert_eq!(lines, ["The device's song position must be reset on the device itself."]);
}
