#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The sync derivation (ADR 0043 amendment 2026-12-07 (2), installment 1e, item 8): every output
//! caption row in its order from injected worker statuses, the fault card and Resync readiness,
//! capacity, duplicates and other backends, the input routes from the guard in force, and the
//! status line once per fault identity. Runtime facts are injected; no device is opened.
use super::*;
use crate::{Services, StudioApp};
use transit_playback::player::midi_out::sync::{Counts, Message};
use transit_playback::player::{SyncPortStatus, SyncRecord};

pub(super) fn port(name: &str) -> SyncPort {
    SyncPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

pub(super) fn app() -> StudioApp {
    StudioApp::new(transit_engine::Engine::default(), None, Services::default())
}

/// An app whose stored sync preferences are `stored` (JSON) and whose runtime facts are `world`.
pub(super) fn with(stored: Value, world: World) -> StudioApp {
    let mut app = app();
    app.ui.midi_sync = serde_json::from_value(stored).unwrap();
    app.midi_sync.world = Some(world);
    app
}

pub(super) fn hosted(name: &str, status: Status, open: Option<SyncOpenState>) -> SyncPortStatus {
    SyncPortStatus { port: out_port(&port(name)), status, label: None, bar_target: None, counts: Counts::default(), open }
}

pub(super) fn record(name: &str, faults: u64, unresolved: bool) -> SyncRecord {
    SyncRecord { port: out_port(&port(name)), faults, unresolved, last_resync: None, last_sent: Some(Message::Stop) }
}

pub(super) fn status(ports: Vec<SyncPortStatus>, records: Vec<SyncRecord>) -> Read {
    Read::Status(SyncStatus { instance: 7, ports, records, ..SyncStatus::default() })
}

pub(super) fn world(outputs: &[&str], read: Read) -> World {
    World {
        backend: Some("fake".into()),
        outputs: Some(outputs.iter().map(|n| port(n)).collect()),
        inputs: Vec::new(),
        inputs_known: true,
        read,
        guard: None,
        worker: None,
    }
}

pub(super) fn sending(names: &[&str]) -> Value {
    json!({"outputs": names.iter().map(|n| json!({"port": {"backend": "fake", "name": n}, "transport": true})).collect::<Vec<_>>()})
}

fn view_of(app: &StudioApp) -> SyncView {
    let world = app.sync_world();
    app.sync_view(&world)
}

fn caption_of(app: &StudioApp, name: &str) -> Option<Caption> {
    view_of(app).outputs.into_iter().find(|o| o.port.same_port(&port(name))).unwrap().caption
}

/// Item 5's output caption table, each row in its order, from injected statuses: the first that
/// applies shows; the fault card replaces only the rows after it.
#[test]
fn every_output_caption_row_shows_in_its_order() {
    let t = |c: &'static str| Some(Caption::Text(c));
    let faulted = || vec![record("Out", 1, true)];
    let cases: Vec<(&str, World, Option<Caption>)> = vec![
        ("disconnected", world(&[], status(vec![hosted("Out", Status::Fault, None)], faulted())), t(CAPTION_DISCONNECTED)),
        ("no player", world(&["Out"], Read::NoPlayer), t(CAPTION_NOT_RUNNING)),
        ("no MIDI output worker", world(&["Out"], Read::NoMidi), t(CAPTION_NOT_RUNNING)),
        ("busy: merely no status", world(&["Out"], Read::Busy), t(CAPTION_WAITING)),
        ("not hosted (waiting for a slot)", world(&["Out"], status(vec![], vec![])), t(CAPTION_WAITING)),
        (
            "a retired worker's status, however much it lists",
            World { worker: Some(8), ..world(&["Out"], status(vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))], faulted())) },
            t(CAPTION_WAITING),
        ),
        (
            "open failed, before GuardPending and a fault",
            world(&["Out"], status(vec![hosted("Out", Status::GuardPending, Some(SyncOpenState::Failed))], faulted())),
            t(CAPTION_OPEN_FAILED),
        ),
        ("guard pending, before the card", world(&["Out"], status(vec![hosted("Out", Status::GuardPending, None)], faulted())), t(CAPTION_PREPARING)),
        (
            "the fault card",
            world(&["Out"], status(vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))], faulted())),
            Some(Caption::FaultCard),
        ),
        (
            "no presentation",
            world(&["Out"], status(vec![hosted("Out", Status::NoPresentation, Some(SyncOpenState::Open))], vec![])),
            t(CAPTION_NO_TIMING),
        ),
        (
            "outside the range",
            world(&["Out"], status(vec![hosted("Out", Status::OutsideSppRange, Some(SyncOpenState::Open))], vec![])),
            t(CAPTION_OUTSIDE),
        ),
        (
            "next sixteenth",
            world(&["Out"], status(vec![hosted("Out", Status::WaitingForSixteenth, Some(SyncOpenState::Open))], vec![])),
            t(CAPTION_SIXTEENTH),
        ),
        (
            "next bar line, after the sixteenth row",
            world(&["Out"], status(vec![hosted("Out", Status::WaitingForBar, Some(SyncOpenState::Open))], vec![])),
            t(CAPTION_BAR),
        ),
        ("running with song position", world(&["Out"], status(vec![hosted("Out", Status::Running, Some(SyncOpenState::Open))], vec![])), None),
    ];
    for (what, w, expected) in cases {
        let app = with(sending(&["Out"]), w);
        assert_eq!(caption_of(&app, "Out"), expected, "{what}");
    }
    // Song Position on locate off (Pattern): no caption of its own under any other status (the
    // old Pattern restart row is gone, ADR 0043 amendment 2026-12-09 (2), item 6); its wait for the
    // bar line has the row above.
    let pattern = json!({"outputs": [{"port": {"backend": "fake", "name": "Out"}, "transport": true, "song_position": false}]});
    for s in [Status::Stopped, Status::Running, Status::Starting] {
        let app = with(pattern.clone(), world(&["Out"], status(vec![hosted("Out", s, Some(SyncOpenState::Open))], vec![])));
        assert_eq!(caption_of(&app, "Out"), None, "{s:?}");
    }
    let app = with(pattern, world(&["Out"], status(vec![hosted("Out", Status::WaitingForBar, Some(SyncOpenState::Open))], vec![])));
    assert_eq!(caption_of(&app, "Out"), t(CAPTION_BAR));
    // The exact texts.
    assert_eq!(
        CAPTION_DISCONNECTED,
        "Not connected. Your settings are kept. When it returns it stays stopped until transit starts, or until you press Resync if a sync fault shows."
    );
    assert_eq!(CAPTION_BEYOND_LIMIT, "Not sending: sync can be set for at most 16 MIDI outputs.");
    assert_eq!(CAPTION_NOT_RUNNING, "Not sending: MIDI output is not running.");
    assert_eq!(CAPTION_WAITING, "Not sending: waiting for MIDI output.");
    assert_eq!(CAPTION_OPEN_FAILED, "Not sending: could not open this port.");
    assert_eq!(CAPTION_PREPARING, "Not sending yet: transit is preparing this output.");
    assert_eq!(CAPTION_NO_TIMING, "Waiting for audio timing: the device stays stopped until transit's audio timing is available.");
    assert_eq!(CAPTION_OUTSIDE, "Device held stopped: this position is before bar 1 or beyond MIDI Song Position's range.");
    assert_eq!(CAPTION_SIXTEENTH, "Waiting for the next sixteenth-note position");
    assert_eq!(CAPTION_BAR, "Waiting for the next bar line");
    // Song Position on locate's help until the Mode menu (ADR 0043 amendment 2026-12-09 (2), item 9,
    // M1): it says what the switch does now, on and off.
    assert_eq!(
        crate::help::entry(crate::help::Id::SyncOutSongPosition).map(|e| e.text.as_str()),
        Some(
            "Sends song position when transit starts away from the top and at cycle jumps or locates while playing. Turn it off for a pattern device: it starts on the next bar line, and its pattern plays on through cycle jumps and locates."
        )
    );
    assert_eq!(SYNC_FAULT, "MIDI sync fault: resync required");
    assert_eq!(CARD_UNCERTAIN, "Resync did not run: transit's position is not certain yet. Start the transport, or press Resync again.");
    assert_eq!(BUTTONS_SUSPENDED, "Transport buttons suspended: sending transport to this device");
}

/// Nothing shows under a port that is not configured sending, even with a kept fault; switched on
/// again, its card is back with the same identity and the status line does not show it twice.
#[test]
fn a_kept_fault_shows_only_while_served_and_is_announced_once_per_identity() {
    let off = || serde_json::from_value(json!({"outputs": [{"port": {"backend": "fake", "name": "Out"}, "transport": false}]})).unwrap();
    let faulted = status(vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))], vec![record("Out", 3, true)]);
    let mut app = with(json!({}), world(&["Out"], faulted));
    app.ui.midi_sync = off();
    let view = view_of(&app);
    assert_eq!((view.outputs[0].caption, view.outputs[0].fault), (None, None), "Transport off: no caption, no card, no fault reported");
    app.announce_sync_faults(&view);
    assert_eq!(app.status.shown(), "", "nothing announced for a port that is not served");
    app.ui.midi_sync = serde_json::from_value(sending(&["Out"])).unwrap();
    let view = view_of(&app);
    assert_eq!((view.outputs[0].caption, view.outputs[0].fault), (Some(Caption::FaultCard), Some((7, 3))));
    app.announce_sync_faults(&view);
    assert_eq!(app.status.shown(), "Out: MIDI sync fault: resync required");
    app.status.set("something else");
    app.ui.midi_sync = off();
    let view = view_of(&app);
    app.announce_sync_faults(&view);
    app.ui.midi_sync = serde_json::from_value(sending(&["Out"])).unwrap();
    let view = view_of(&app);
    app.announce_sync_faults(&view);
    assert_eq!(app.status.shown(), "something else", "the same identity is not announced again");
    // A new fault identity is, once the device's throttle second has passed.
    app.host_now = std::time::Duration::from_secs(1);
    app.midi_sync.world = Some(world(&["Out"], status(vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))], vec![record("Out", 4, true)])));
    let view = view_of(&app);
    app.announce_sync_faults(&view);
    assert_eq!(app.status.shown(), "Out: MIDI sync fault: resync required");
}

/// The fault line goes through the message channel's per-device throttle (item 5; ADR 0043's
/// status rules: the first eligible line, then nothing for that device until an arrival at least
/// 1 s after its last emitted line; suppressed lines are never delayed): repeated new faults of
/// one device within a second replace no status message, another device's new fault is its own
/// first line, and after the second a new identity shows again.
#[test]
fn fault_lines_take_the_per_device_throttle() {
    let faults = |out: u64, pads: u64| {
        let mut records = vec![record("Out", out, true)];
        let mut ports = vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))];
        if pads > 0 {
            records.push(record("Pads", pads, true));
            ports.push(hosted("Pads", Status::Fault, Some(SyncOpenState::Open)));
        }
        world(&["Out", "Pads"], status(ports, records))
    };
    let mut app = with(sending(&["Out", "Pads"]), faults(1, 0));
    let at = |app: &mut StudioApp, ms: u64, w: World| {
        app.host_now = std::time::Duration::from_millis(ms);
        app.midi_sync.world = Some(w);
        let view = view_of(app);
        app.announce_sync_faults(&view);
    };
    at(&mut app, 5_000, faults(1, 0));
    assert_eq!(app.status.shown(), "Out: MIDI sync fault: resync required");
    app.status.set("Playing");
    at(&mut app, 5_400, faults(2, 0));
    assert_eq!(app.status.shown(), "Playing", "a new fault of the same device within the second: suppressed");
    at(&mut app, 5_999, faults(3, 0));
    assert_eq!(app.status.shown(), "Playing", "still within the second of the last EMITTED line");
    at(&mut app, 6_000, faults(3, 1));
    assert_eq!(
        app.status.shown(),
        "Pads: MIDI sync fault: resync required",
        "another device's first line; Out's suppressed identity never comes back"
    );
    app.status.set("Playing");
    at(&mut app, 6_000, faults(4, 1));
    assert_eq!(app.status.shown(), "Out: MIDI sync fault: resync required", "a second after Out's last line, a new identity shows");
}

/// A restored file with seventeen configured sending outputs keeps the first sixteen in stored
/// order within the limit (also when some are disconnected and none sends), and the seventeenth
/// shows the limit's caption and is not served.
#[test]
fn a_restored_seventeenth_sending_output_is_beyond_the_limit() {
    let names: Vec<String> = (0..17).map(|i| format!("O{i:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    // Only the last two are connected; nothing sends.
    let app = with(sending(&refs), world(&["O15", "O16"], status(vec![], vec![])));
    let view = view_of(&app);
    let find = |n: &str| view.outputs.iter().find(|o| o.port.name == n).unwrap().clone();
    assert_eq!(find("O16").caption, Some(Caption::Text(CAPTION_BEYOND_LIMIT)));
    assert!(!find("O16").served && find("O15").served);
    assert_eq!(find("O00").caption, Some(Caption::Text(CAPTION_DISCONNECTED)), "within the limit though disconnected");
    let served = app.served_sync_outputs(&app.sync_world()).unwrap();
    assert_eq!(served.iter().map(|s| s.port.name.as_str()).collect::<Vec<_>>(), ["O15"]);
}

/// Resync readiness agrees with checks 3 to 9, each with its exact text, in its order.
#[test]
fn resync_readiness_follows_checks_three_to_nine_in_order() {
    let ready = |app: &StudioApp| view_of(app).outputs[0].resync_block.clone();
    let faulted = || status(vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))], vec![record("Out", 1, true)]);
    let off = json!({"outputs": [{"port": {"backend": "fake", "name": "Out"}, "transport": false}]});
    assert_eq!(ready(&with(off, world(&["Out"], faulted()))).as_deref(), Some("Transport is off for Out: there is nothing to resync."));
    assert_eq!(ready(&with(sending(&["Out"]), world(&[], faulted()))).as_deref(), Some("Out is not connected. Resync after it returns."));
    assert_eq!(
        ready(&with(sending(&["Out"]), world(&["Out"], Read::NoMidi))).as_deref(),
        Some("Resync could not be requested: MIDI output is not running.")
    );
    assert_eq!(
        ready(&with(sending(&["Out"]), world(&["Out"], Read::Busy))).as_deref(),
        Some("Resync is not ready yet: waiting for MIDI output status.")
    );
    assert_eq!(
        ready(&with(sending(&["Out"]), world(&["Out"], status(vec![], vec![])))).as_deref(),
        Some("Resync is not ready yet: waiting for MIDI output status.")
    );
    assert_eq!(
        ready(&with(sending(&["Out"]), World { worker: Some(8), ..world(&["Out"], faulted()) })).as_deref(),
        Some("Resync is not ready yet: waiting for MIDI output status."),
        "a retired worker's status listing the faulted port counts as none"
    );
    let failed = status(vec![hosted("Out", Status::GuardPending, Some(SyncOpenState::Failed))], vec![]);
    assert_eq!(ready(&with(sending(&["Out"]), world(&["Out"], failed))).as_deref(), Some("Out could not be opened: there is nothing to resync yet."));
    let pending = status(vec![hosted("Out", Status::GuardPending, None)], vec![record("Out", 1, true)]);
    assert_eq!(
        ready(&with(sending(&["Out"]), world(&["Out"], pending))).as_deref(),
        Some("Resync is not ready yet: transit is preparing this output.")
    );
    let clean = status(vec![hosted("Out", Status::Stopped, Some(SyncOpenState::Open))], vec![record("Out", 1, false)]);
    assert_eq!(ready(&with(sending(&["Out"]), world(&["Out"], clean))).as_deref(), Some("There is no sync fault on Out."));
    assert_eq!(ready(&with(sending(&["Out"]), world(&["Out"], faulted()))), None, "ready");
    let names: Vec<String> = (0..17).map(|i| format!("O{i:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let app = with(sending(&refs), world(&refs, status(vec![], vec![])));
    let view = view_of(&app);
    assert_eq!(view.outputs[16].resync_block.as_deref(), Some("O16 is not sending: sync can be set for at most 16 MIDI outputs."));
    // Rendering first: the device-free host in its Rendering phase.
    let mut rig = crate::host::testing::device_free_app();
    rig.app.ui.midi_sync = serde_json::from_value(sending(&["Out"])).unwrap();
    rig.app.midi_sync.world = Some(world(&["Out"], faulted()));
    rig.app.lifecycle.phase = crate::host::lifecycle::TransportPhase::Rendering { job: crate::host::lifecycle::RenderJob::Live };
    assert_eq!(ready(&rig.app).as_deref(), Some("Rendering in real time: cancel the render first"));
}

/// Two ports with one name read `<name> · port <n>`; a port named by duplicate stored entries is
/// one row from its first entry; a stored output of another backend is listed for the commands.
#[test]
fn ports_are_listed_once_with_their_display_names() {
    let stored = json!({"outputs": [
        {"port": {"backend": "fake", "name": "Keys"}, "transport": true, "output_delay_ms": 3.0},
        {"port": {"backend": "fake", "name": "Keys"}, "transport": false, "output_delay_ms": 9.0},
        {"port": {"backend": "other", "name": "Far"}, "transport": true},
    ]});
    let mut w = world(&["Keys"], status(vec![], vec![]));
    if let Some(outputs) = w.outputs.as_mut() {
        outputs.push(SyncPort { ordinal: 1, ..port("Keys") });
    }
    let app = with(stored, w);
    let view = view_of(&app);
    let names: Vec<(&str, u32, &str, f32)> =
        view.outputs.iter().map(|o| (o.port.name.as_str(), o.port.ordinal, o.display.as_str(), o.entry.output_delay_ms())).collect();
    assert_eq!(names, [("Keys", 0, "Keys · port 1", 3.0), ("Keys", 1, "Keys · port 2", 0.0), ("Far", 0, "Far", 0.0)]);
    assert!(!view.outputs[2].connected && !view.outputs[2].served, "another backend's port is never connected or served");
}

/// Input routes in 1e from the guard view: disconnected, ignored (buttons off), blocked (an
/// unresolved transition moved it), suspended (an output of its device in force) or buttons.
#[test]
fn input_routes_follow_the_guard_in_force_and_the_buttons_switch() {
    let mut profiles = TransportProfiles::default();
    let keys = port("Keys");
    let out = out_port(&port("Keys"));
    let key = transit_midi_io::PortKey { backend: transit_midi_io::BackendId::Fake, name: "Keys".into(), ordinal: 0, id: String::new() };
    let in_force = MidiGuardView { in_force: vec![out.clone()], ..MidiGuardView::default() };
    let moving = MidiGuardView { in_force: vec![out], affected: vec![key], unresolved: true, ..MidiGuardView::default() };
    assert_eq!(input_route(&keys, false, &profiles, Some(&in_force)), "disconnected");
    assert_eq!(input_route(&keys, true, &profiles, None), "buttons");
    assert_eq!(input_route(&keys, true, &profiles, Some(&in_force)), "suspended");
    assert_eq!(input_route(&keys, true, &profiles, Some(&moving)), "blocked");
    assert_eq!(input_route(&port("Pads"), true, &profiles, Some(&moving)), "buttons");
    profiles.entry("Keys".into()).or_default().transport_buttons = false;
    assert_eq!(input_route(&keys, true, &profiles, Some(&moving)), "ignored", "the switch gates both paths first");
}

/// Slice 2: idle clock's tempo is the session tempo at the retained (published stopped) position,
/// so a stopped locate into another tempo hands the worker that tempo; a cursor move alone does not.
#[test]
fn the_idle_tempo_is_the_session_tempo_at_the_stopped_position() {
    let mut app = app();
    let quarter = transit_time::TICKS_PER_QUARTER;
    app.engine.session_mut().tempo.set_tempo(8 * quarter, 90.0).unwrap();
    assert_eq!(app.sync_idle_tempo(), 120.0, "bar 1");
    let bar3 = {
        let s = app.engine.session();
        s.tempo.tick_to_samples(8 * quarter, s.sample_rate)
    };
    app.set_cursor(bar3, None);
    assert_eq!(app.sync_idle_tempo(), 120.0, "a cursor move does not move the stopped position");
    app.retain(bar3);
    assert_eq!(app.sync_idle_tempo(), 90.0, "a stopped locate into the new tempo");
    app.retain(bar3 - 1);
    assert_eq!(app.sync_idle_tempo(), 120.0, "one sample before the change");
}
