#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The `midi.sync` command family in installments 1e and 1f (ADR 0043 amendment 2026-12-07 (2), item 4 and
//! item 8, Commands and Resync admission): every refusal in its order, also where conditions
//! overlap, with the stored preferences (what `ui.json` is saved from) unchanged; the replies and
//! their fields; setters naming only a port; port matching; the not-exclusive reason by cause; the
//! Resync checks and each Player admission outcome. Runtime facts are injected.
use super::tests::{hosted, port, record, sending, status, with, world};
use super::*;
use transit_playback::player::SyncResyncAdmission;

fn p(name: &str) -> Value {
    json!({"backend": "fake", "name": name})
}

/// Run `id` and assert it is refused with exactly `text`, leaving the stored preferences and the
/// saved FILE byte-identical: the app gets a settings folder for the call, whose `ui.json` holds
/// the state saved by the app's own immediate sync writer, and its bytes are compared.
fn refused(app: &mut StudioApp, id: &str, params: Value, text: &str) {
    let dir = transit_test_support::TestDir::created("sync-refused");
    let kept = app.autosave_dir.replace(dir.join("Autosave"));
    let path = dir.join("ui.json");
    crate::prefs_file::merge_known(&path, &app.ui, "midi_sync", "midi_sync").unwrap();
    let file = std::fs::read(&path).unwrap();
    let before = serde_json::to_vec(&app.ui).unwrap();
    assert_eq!(app.run(id, params.clone()).unwrap_err(), text, "{id} {params}");
    assert_eq!(serde_json::to_vec(&app.ui).unwrap(), before, "{id} {params}: nothing changed");
    assert_eq!(std::fs::read(&path).unwrap(), file, "{id} {params}: ui.json byte-identical");
    app.autosave_dir = kept;
}

/// The simulated transport playing: not `exclusive_ok`.
fn playing(app: &mut StudioApp) {
    app.engine.transport.playing = true;
    assert!(!app.host_capabilities().exclusive_ok);
}

// A default-build fact (Transport and Clock refused); a rig build offers it (app_follow_rig_tests).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn setter_refusals_come_in_their_order_and_change_nothing() {
    let mut app = with(json!({"inputs": [{"port": p("In"), "mode": "transport"}]}), world(&["Out"], status(vec![], vec![])));
    let bad = |id: &str, msg: &str| format!("bad parameters for `{id}`: {msg}");
    // 1. Malformed, before everything else (also before an unknown port).
    refused(
        &mut app,
        "midi.sync_output",
        json!({"port": p("Nowhere"), "transport": "yes"}),
        &bad("midi.sync_output", "`transport` must be a boolean"),
    );
    refused(&mut app, "midi.sync_output", json!({"transport": true}), &bad("midi.sync_output", "`port` must be a port object"));
    refused(
        &mut app,
        "midi.sync_input",
        json!({"port": p("In"), "mode": "sideways"}),
        &bad("midi.sync_input", "`mode` must be off, transport or transport_and_clock"),
    );
    refused(&mut app, "midi.sync_follow", json!({"value": "on"}), &bad("midi.sync_follow", "`value` must be a boolean"));
    // 2. Port not matched.
    refused(&mut app, "midi.sync_output", json!({"port": p("Nowhere"), "transport": true}), "No MIDI output \"Nowhere\" is connected or saved.");
    refused(&mut app, "midi.sync_input", json!({"port": p("Nowhere"), "mode": "off"}), "No MIDI input \"Nowhere\" is connected or saved.");
    // 3. Unavailable in this build, in field order, before exclusive_ok (also overlapping it).
    playing(&mut app);
    refused(
        &mut app,
        "midi.sync_input",
        json!({"port": p("In"), "mode": "transport_and_clock"}),
        "Transport and Clock is not available in this build.",
    );
    refused(&mut app, "midi.sync_input", json!({"port": p("In"), "delay_ms": 3.0}), "Input delay is not available in this build.");
    refused(
        &mut app,
        "midi.sync_input",
        json!({"port": p("In"), "mode": "transport", "delay_ms": 3.0}),
        "Input delay is not available in this build.",
    );
    // 6. Not exclusive_ok, the stop sentence (Off is never refused as unavailable; Transport and
    // following are available from installment 1f, Clock and Idle clock from slice 2).
    let stop = "Stop the transport and finish pending work before changing sync settings.";
    refused(&mut app, "midi.sync_output", json!({"port": p("Out"), "clock": false}), stop);
    refused(&mut app, "midi.sync_output", json!({"port": p("Out"), "idle_clock": true}), stop);
    refused(&mut app, "midi.sync_input", json!({"port": p("In"), "mode": "transport"}), stop);
    refused(&mut app, "midi.sync_follow", json!({}), stop);
    refused(&mut app, "midi.sync_output", json!({"port": p("Out"), "transport": true}), stop);
    refused(&mut app, "midi.sync_input", json!({"port": p("In"), "mode": "off"}), stop);
    refused(&mut app, "midi.sync_output", json!({"port": p("Out"), "delay_ms": 0.0}), stop);
    // 5. Capacity, before exclusive_ok: sixteen sending, a seventeenth refused while playing.
    let names: Vec<String> = (0..17).map(|i| format!("O{i:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut full = with(sending(&refs[..16]), world(&refs, status(vec![], vec![])));
    playing(&mut full);
    refused(
        &mut full,
        "midi.sync_output",
        json!({"port": p("O16"), "transport": true}),
        "Sync can be set for at most 16 MIDI outputs. Turn one off first.",
    );
    full.engine.transport.playing = false;
    refused(
        &mut full,
        "midi.sync_output",
        json!({"port": p("O16"), "transport": true}),
        "Sync can be set for at most 16 MIDI outputs. Turn one off first.",
    );
    // Clock alone makes a sending output too (slice 2).
    refused(
        &mut full,
        "midi.sync_output",
        json!({"port": p("O16"), "clock": true}),
        "Sync can be set for at most 16 MIDI outputs. Turn one off first.",
    );
}

#[test]
fn a_setter_naming_only_its_port_answers_without_exclusive_ok_and_follow_is_refused() {
    let mut app = with(json!({}), world(&["Out"], status(vec![], vec![])));
    playing(&mut app);
    let state = app.run("midi.sync_output", json!({"port": p("Out")})).unwrap();
    assert_eq!(state["exclusive_ok"], false);
    assert_eq!(state["not_exclusive_reason"], "Stop the transport and finish pending work before changing sync settings.");
    assert!(app.run("midi.sync_output", json!({"port": p("Away")})).is_err(), "an unmatched port is still refused");
    assert!(app.run("midi.sync", json!({})).is_ok(), "read-only, never refused");
    // A setter whose fields equal the stored values is still a transaction.
    assert!(app.run("midi.sync_output", json!({"port": p("Out"), "transport": false})).is_err());
}

#[test]
fn a_successful_change_answers_the_state_with_every_field() {
    let mut app = with(json!({}), world(&["Out"], status(vec![hosted("Out", Status::GuardPending, Some(SyncOpenState::Open))], vec![])));
    let state = app.run("midi.sync_output", json!({"port": p("Out"), "transport": true, "song_position": false, "delay_ms": 900.0})).unwrap();
    let out = &state["outputs"][0];
    assert_eq!(out["port"], json!({"backend": "fake", "name": "Out", "ordinal": 0, "id": ""}));
    assert_eq!((out["connected"].clone(), out["transport"].clone(), out["song_position"].clone()), (json!(true), json!(true), json!(false)));
    assert_eq!((out["clock"].clone(), out["idle_clock"].clone()), (json!(false), json!(true)));
    assert_eq!(out["delay_ms"], 500.0, "sanitized to the range, never refused for its size");
    assert_eq!(out["effective"], json!({"transport": true, "song_position": false, "clock": false, "idle_clock": false}));
    assert_eq!((out["sending"].clone(), out["served"].clone(), out["hosted"].clone()), (json!(true), json!(true), json!(true)));
    assert_eq!((out["open"].clone(), out["suspended"].clone()), (json!("open"), json!(false)));
    assert_eq!(out["status"], CAPTION_PREPARING);
    assert_eq!((out["fault"].clone(), out["resync_ready"].clone(), out["last_resync"].clone()), (Value::Null, json!(false), Value::Null));
    assert_eq!(
        state["follow"],
        json!({"available": true, "state": "none", "effective": false, "source": null, "mode": "off", "following": false, "route": null})
    );
    assert_eq!(state["exclusive_ok"], true);
    assert_eq!(state["not_exclusive_reason"], Value::Null);
    let state = app.run("midi.sync_output", json!({"port": p("Out"), "delay_ms": -9000.0})).unwrap();
    assert_eq!(state["outputs"][0]["delay_ms"], -500.0);
    assert_eq!(app.ui.midi_sync.output(&port("Out")).map(|o| o.output_delay_ms), Some(-500.0));
}

/// `mode: "off"` is accepted in every installment and clears a stored request (and the following
/// stored for it); restored unavailable inputs answer `unavailable` or `ambiguous` with their
/// route, and every input is listed.
// A default-build fact (a stored Transport and Clock is unavailable); a rig build follows it.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn mode_off_clears_a_stored_request_and_inputs_report_their_state() {
    let stored = json!({"inputs": [{"port": p("In"), "mode": "transport_and_clock"}], "following": "transport_and_clock"});
    let mut w = world(&[], status(vec![], vec![]));
    w.inputs = vec![port("In")];
    let mut app = with(stored, w);
    let state = app.run("midi.sync", json!({})).unwrap();
    assert_eq!(state["follow"]["state"], "unavailable");
    assert_eq!(state["follow"]["source"], json!({"backend": "fake", "name": "In", "ordinal": 0, "id": ""}));
    assert_eq!((state["follow"]["mode"].clone(), state["follow"]["following"].clone()), (json!("transport_and_clock"), json!(true)));
    assert_eq!((state["follow"]["effective"].clone(), state["follow"]["route"].clone()), (json!(false), json!("buttons")));
    assert_eq!(
        state["inputs"][0],
        json!({"port": {"backend": "fake", "name": "In", "ordinal": 0, "id": ""}, "connected": true, "mode": "transport_and_clock",
               "delay_ms": 0.0, "requested": true, "entries": 1, "route": "buttons"})
    );
    let state = app.run("midi.sync_input", json!({"port": p("In"), "mode": "off"})).unwrap();
    assert_eq!(state["follow"]["state"], "none");
    assert!(app.ui.midi_sync.is_empty(), "the request and its following are gone: {:?}", app.ui.midi_sync);
    // Two requests: ambiguous, no source.
    let mut app = with(json!({"inputs": [{"port": p("A"), "mode": "transport"}, {"port": p("B"), "mode": "transport"}]}), world(&[], Read::NoPlayer));
    let state = app.run("midi.sync", json!({})).unwrap();
    assert_eq!((state["follow"]["state"].clone(), state["follow"]["source"].clone()), (json!("ambiguous"), Value::Null));
}

/// Ports match by the installment 1b identity among the connected ports and the stored entries of
/// any backend; an identified port never matches an anonymous one; a change to a port named by
/// duplicate entries collapses them to the first.
#[test]
fn ports_match_by_identity_among_connected_and_stored_ports() {
    let stored = json!({"outputs": [
        {"port": {"backend": "fake", "name": "Saved", "id": "x1"}, "transport": false, "output_delay_ms": 2.0},
        {"port": {"backend": "other", "name": "Far"}, "output_delay_ms": 1.0},
        {"port": p("Dup"), "output_delay_ms": 3.0},
        {"port": p("Dup"), "output_delay_ms": 4.0},
    ]});
    let mut app = with(stored, world(&["Live"], status(vec![], vec![])));
    assert!(app.run("midi.sync_output", json!({"port": p("Live"), "song_position": false})).is_ok(), "a connected port");
    assert!(
        app.run("midi.sync_output", json!({"port": {"backend": "fake", "name": "Other name", "id": "x1"}, "delay_ms": 5.0})).is_ok(),
        "a stored port by id"
    );
    assert_eq!(app.ui.midi_sync.output(&SyncPort { id: "x1".into(), ..port("Saved") }).map(|o| o.output_delay_ms), Some(5.0));
    assert_eq!(
        app.run("midi.sync_output", json!({"port": p("Saved"), "delay_ms": 5.0})).unwrap_err(),
        "No MIDI output \"Saved\" is connected or saved.",
        "an anonymous port never matches an identified one"
    );
    assert!(
        app.run("midi.sync_output", json!({"port": {"backend": "other", "name": "Far"}, "delay_ms": 7.0})).is_ok(),
        "another backend's stored port"
    );
    let state = app.run("midi.sync_output", json!({"port": p("Dup")})).unwrap();
    let dup = state["outputs"].as_array().unwrap().iter().find(|o| o["port"]["name"] == "Dup").unwrap().clone();
    assert_eq!(dup["delay_ms"], 3.0, "a read uses the first entry");
    app.run("midi.sync_output", json!({"port": p("Dup"), "song_position": false})).unwrap();
    assert_eq!(app.ui.midi_sync.outputs.iter().filter(|o| o.port.name == "Dup").count(), 1, "an output change collapses the duplicates");
}

/// The not-exclusive reason by cause: Rendering before the host's fault refusal before the stop
/// sentence; the reason is the refusal of a setter in each state.
#[test]
fn the_not_exclusive_reason_names_its_cause_in_order() {
    let mut rig = crate::host::testing::device_free_app();
    rig.app.midi_sync.world = Some(world(&["Out"], Read::NoMidi));
    assert_eq!(rig.app.sync_not_exclusive(), None, "stopped with nothing outstanding");
    rig.app.lifecycle.faulted = true;
    assert_eq!(rig.app.sync_not_exclusive().as_deref(), Some("audio runtime is faulted; reopen it before submitting work"));
    let before = serde_json::to_vec(&rig.app.ui).unwrap();
    assert_eq!(
        rig.app.run("midi.sync_output", json!({"port": p("Out"), "transport": true})).unwrap_err(),
        "audio runtime is faulted; reopen it before submitting work"
    );
    assert_eq!(serde_json::to_vec(&rig.app.ui).unwrap(), before);
    rig.app.lifecycle.phase = crate::host::lifecycle::TransportPhase::Rendering { job: crate::host::lifecycle::RenderJob::Live };
    assert_eq!(rig.app.sync_not_exclusive().as_deref(), Some("Rendering in real time: cancel the render first"), "Rendering first");
    let mut sim = with(json!({}), world(&["Out"], Read::NoPlayer));
    playing(&mut sim);
    assert_eq!(sim.sync_not_exclusive().as_deref(), Some("Stop the transport and finish pending work before changing sync settings."));
}

/// `midi.sync_resync`: the checks in order (each text exact, nothing requested), then each Player
/// admission outcome; success answers the state with `resync: "requested"`.
#[test]
fn resync_is_requested_only_when_every_check_passes_and_reports_each_admission_outcome() {
    let faulted = || status(vec![hosted("Out", Status::Fault, Some(SyncOpenState::Open))], vec![record("Out", 2, true)]);
    let mut app = with(sending(&["Out"]), world(&["Out"], faulted()));
    app.midi_sync.resync = Some((SyncResyncAdmission::Admitted, Vec::new()));
    refused(&mut app, "midi.sync_resync", json!({}), "bad parameters for `midi.sync_resync`: `port` must be a port object");
    refused(&mut app, "midi.sync_resync", json!({"port": p("Away")}), "No MIDI output \"Away\" is connected or saved.");
    // Allowed while playing (no exclusive_ok needed).
    playing(&mut app);
    let state = app.run("midi.sync_resync", json!({"port": p("Out")})).unwrap();
    assert_eq!(state["resync"], "requested");
    assert_eq!(state["outputs"][0]["fault"], json!({"worker": 7, "count": 2}));
    assert_eq!(app.midi_sync.resync.as_ref().unwrap().1, [(out_port(&port("Out")), 7, 2)], "the identity read in checks 6 and 9");
    for (outcome, text) in [
        (SyncResyncAdmission::NoMidi, "Resync could not be requested: MIDI output is not running."),
        (SyncResyncAdmission::NotServed, "Resync could not be requested: Out is not sending yet. Try again."),
        (SyncResyncAdmission::Busy, "Resync could not be requested. Try again."),
        (SyncResyncAdmission::MailboxFull, "Resync could not be requested. Try again."),
    ] {
        app.midi_sync.resync = Some((outcome, Vec::new()));
        refused(&mut app, "midi.sync_resync", json!({"port": p("Out")}), text);
    }
    // A check that fails requests nothing.
    let mut clean = with(sending(&["Out"]), world(&["Out"], status(vec![hosted("Out", Status::Stopped, Some(SyncOpenState::Open))], vec![])));
    clean.midi_sync.resync = Some((SyncResyncAdmission::Admitted, Vec::new()));
    refused(&mut clean, "midi.sync_resync", json!({"port": p("Out")}), "There is no sync fault on Out.");
    assert!(clean.midi_sync.resync.as_ref().unwrap().1.is_empty());
}

/// Unreachable behavior: a restored file setting every unavailable value (input modes, following,
/// input delays) follows nothing, and every command setting one refuses (`mode: "off"` excepted);
/// its restored Clock and Idle clock act from slice 2 (a Clock-only output is served).
// A default-build fact (a restored Transport and Clock is unavailable); a rig build follows it.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn restored_unavailable_values_act_on_nothing_and_their_commands_refuse() {
    let stored = json!({
        "inputs": [{"port": p("In"), "mode": "transport_and_clock", "input_delay_ms": 20.0}],
        "outputs": [{"port": p("Out"), "clock": true, "idle_clock": true, "transport": false}],
        "following": "transport_and_clock",
    });
    let mut w = world(&["Out"], status(vec![], vec![]));
    w.inputs = vec![port("In")];
    let mut app = with(stored, w);
    let state = app.run("midi.sync", json!({})).unwrap();
    assert_eq!(state["outputs"][0]["effective"], json!({"transport": false, "song_position": false, "clock": true, "idle_clock": true}));
    assert_eq!(state["outputs"][0]["sending"], true, "Clock alone is configured sending");
    assert_eq!((state["follow"]["effective"].clone(), state["follow"]["state"].clone()), (json!(false), json!("unavailable")));
    let served = app.served_sync_outputs(&app.sync_world()).unwrap();
    assert_eq!(served.len(), 1, "served for its clock");
    assert_eq!((served[0].config.transport, served[0].config.clock, served[0].config.idle_clock), (false, true, true));
    assert!(app.ui.midi_sync.effective_source().is_none());
    refused(
        &mut app,
        "midi.sync_input",
        json!({"port": p("In"), "mode": "transport_and_clock"}),
        "Transport and Clock is not available in this build.",
    );
    refused(&mut app, "midi.sync_input", json!({"port": p("In"), "delay_ms": 0.0}), "Input delay is not available in this build.");
    refused(&mut app, "midi.sync_follow", json!({"value": false}), "Transport and Clock is not available in this build.");
    assert!(app.run("midi.sync_output", json!({"port": p("Out"), "clock": false})).is_ok(), "Clock is available");
    assert!(app.run("midi.sync_input", json!({"port": p("In"), "mode": "off"})).is_ok());
}

/// The rig-build counterpart of the test above: a Transport and Clock preference chosen through the
/// command and saved is followed after a restart. The saved preferences are restored into a fresh
/// app on a fresh Player (the stored preferences set from their saved JSON, as the tests above
/// restore them); the app's own frame loop hands the restored source over, the follow view reaches
/// `following` with Transport and Clock for that input, and the followed port is opened.
#[cfg(feature = "clock-follow-rig")]
#[test]
fn a_restored_transport_and_clock_is_followed_after_a_restart() {
    use super::app_sync_tests::{Rig, port_json_of};
    use transit_midi_io::fake::Fake;
    use transit_model::midi_sync::SyncMode;
    const { assert!(transit_model::midi_sync::RIG_BUILD, "the rig feature turns on the model's rig build") };
    // Before the restart: chosen through the command, as the Follow row does.
    let saved = {
        let fake = Fake::default();
        let drum = fake.add_input("Drum");
        let mut r = Rig::new(fake, "rig-follow-restore-before");
        r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
        r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
        assert_eq!(r.app.ui.midi_sync.requested_source().map(|i| i.mode), Some(SyncMode::TransportAndClock));
        assert!(r.app.ui.midi_sync.following_on(), "a new choice is followed");
        serde_json::to_value(&r.app.ui.midi_sync).unwrap()
    };
    // After the restart: a fresh app and Player, the same device, the saved preferences restored.
    let fake = Fake::default();
    fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-restore-after");
    r.app.ui.midi_sync = serde_json::from_value(saved.clone()).unwrap();
    r.until("the restored source is followed", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    let view = r.app.follow_view(&r.app.sync_world());
    assert_eq!(view.mode, SyncMode::TransportAndClock, "restored {saved}");
    assert_eq!(view.source.as_ref().map(|s| s.name.as_str()), Some("Drum"));
    assert!(view.following && view.effective(), "restored {saved}");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    // The command reply agrees.
    let state = r.run("midi.sync", json!({})).unwrap();
    assert_eq!(state["follow"]["state"], "following");
    assert_eq!((state["follow"]["mode"].clone(), state["follow"]["effective"].clone()), (json!("transport_and_clock"), json!(true)));
}
