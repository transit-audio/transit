//! ADR 0043 slice 1 (installment 1b): the MIDI sync preferences, their defaults and persistence,
//! the single-source transaction and its refusals, and the effective accessors forced Off.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use serde_json::json;

fn port(name: &str) -> SyncPort {
    SyncPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

fn mode(name: &str, mode: SyncMode) -> SyncChange {
    SyncChange::InputMode { port: port(name), mode }
}

/// A configuration with something in every field: two inputs (one requesting a source), an
/// output with every switch changed and both delays.
fn configured() -> SyncPrefs {
    let mut p = SyncPrefs::default();
    p.transact(
        &[
            mode("A", SyncMode::Transport),
            SyncChange::InputDelay { port: port("B"), ms: -12.5 },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Clock, on: true },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Transport, on: true },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::SongPosition, on: false },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::IdleClock, on: false },
            SyncChange::OutputDelay { port: port("Out"), ms: 7.0 },
        ],
        true,
    )
    .unwrap();
    p
}

#[test]
fn sync_preference_defaults_and_an_empty_configuration_writes_nothing() {
    let none = SyncPrefs::default();
    assert!(none.is_empty());
    assert_eq!(serde_json::to_value(&none).unwrap(), json!({}), "nothing stored writes nothing");
    assert_eq!(serde_json::from_value::<SyncPrefs>(json!({})).unwrap(), none);
    // Absent fields of an entry take the record's defaults: mode Off, delays zero, Clock and
    // Transport off, Song Position and Idle clock on.
    let read: SyncPrefs = serde_json::from_value(json!({
        "inputs": [{"port": {"backend": "fake", "name": "A"}}],
        "outputs": [{"port": {"backend": "fake", "name": "Out"}}],
    }))
    .unwrap();
    let (input, output) = (&read.inputs[0], &read.outputs[0]);
    assert_eq!((input.mode, input.input_delay_ms), (SyncMode::Off, 0.0));
    assert_eq!((output.clock, output.transport, output.song_position, output.idle_clock, output.output_delay_ms), (false, false, true, true, 0.0));
    // Every value back at its default: the entries go, and the preferences write nothing again.
    let mut p = configured();
    p.transact(
        &[
            mode("A", SyncMode::Off),
            SyncChange::InputDelay { port: port("B"), ms: 0.0 },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Clock, on: false },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Transport, on: false },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::SongPosition, on: true },
            SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::IdleClock, on: true },
            SyncChange::OutputDelay { port: port("Out"), ms: 0.0 },
        ],
        true,
    )
    .unwrap();
    assert_eq!(serde_json::to_value(&p).unwrap(), json!({}));
}

#[test]
fn sync_preferences_persist_and_hostile_delays_read_in_range() {
    let p = configured();
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(
        saved,
        json!({
            "inputs": [
                {"port": {"backend": "fake", "name": "A", "ordinal": 0, "id": ""}, "mode": "transport", "input_delay_ms": 0.0},
                {"port": {"backend": "fake", "name": "B", "ordinal": 0, "id": ""}, "mode": "off", "input_delay_ms": -12.5},
            ],
            "outputs": [
                {"port": {"backend": "fake", "name": "Out", "ordinal": 0, "id": ""}, "clock": true, "transport": true,
                 "song_position": false, "idle_clock": false, "output_delay_ms": 7.0},
            ],
            // Choosing A's mode explicitly made it the request, followed (ADR 0043 amendment
            // 2026-12-07 (2), item 3, rule 4).
            "following": "transport",
        })
    );
    assert_eq!(serde_json::from_value::<SyncPrefs>(saved).unwrap(), p, "the preferences round trip");
    // A hand-edited file: the stored value is kept as read, the app reads it in range.
    let hostile: SyncPrefs = serde_json::from_value(json!({
        "inputs": [{"port": {"backend": "fake", "name": "A"}, "input_delay_ms": 9000.0}],
        "outputs": [{"port": {"backend": "fake", "name": "Out"}, "output_delay_ms": -9000.0}],
    }))
    .unwrap();
    assert_eq!((hostile.inputs[0].input_delay_ms(), hostile.outputs[0].output_delay_ms()), (MAX_SYNC_DELAY_MS, -MAX_SYNC_DELAY_MS));
    // A change stores a finite in-range value, so a save never writes a non-number.
    let mut p = SyncPrefs::default();
    p.transact(&[SyncChange::InputDelay { port: port("A"), ms: f32::NAN }, SyncChange::OutputDelay { port: port("Out"), ms: 600.0 }], true).unwrap();
    assert_eq!(p.outputs[0].output_delay_ms, MAX_SYNC_DELAY_MS);
    assert!(p.input(&port("A")).is_none(), "a NaN delay is stored as the default zero");
}

#[test]
fn a_transaction_without_exclusive_ok_changes_nothing() {
    let before = configured();
    let mut p = before.clone();
    let changes = [
        mode("B", SyncMode::Transport),
        SyncChange::InputDelay { port: port("A"), ms: 3.0 },
        SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Clock, on: false },
        SyncChange::OutputDelay { port: port("Other"), ms: 1.0 },
    ];
    assert_eq!(p.transact(&changes, false), Err(SyncRefusal::NotExclusive));
    assert_eq!(p, before, "the entire transaction is left unchanged");
    assert_eq!(SyncRefusal::NotExclusive.text(), "Stop the transport and finish pending work before changing sync settings.");
    // Each single change is refused alike.
    for change in &changes {
        assert_eq!(p.transact(std::slice::from_ref(change), false), Err(SyncRefusal::NotExclusive));
        assert_eq!(p, before);
    }
}

/// An attempted Transport and Clock activation while not `exclusive_ok` reports the unavailability
/// text: no host state makes it available, so it is tested first (ADR 0043 slice 1, refusal
/// order).
// Asserts the default build's refusal of Transport and Clock (a rig build admits it: see
// `a_rig_build_admits_transport_and_clock_and_follows_a_stored_request`).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn transport_and_clock_without_exclusive_ok_reports_the_unavailability() {
    let before = configured();
    let mut p = before.clone();
    let refusal = p.transact(&[mode("B", SyncMode::TransportAndClock)], false).unwrap_err();
    assert_eq!(refusal, SyncRefusal::ClockFollowUnavailable);
    assert_eq!(refusal.text(), "Transport and Clock is not available in this build.");
    assert_eq!(p, before);
}

// Asserts the default build's refusal of Transport and Clock (a rig build admits it: see
// `a_rig_build_admits_transport_and_clock_and_follows_a_stored_request`).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn transport_and_clock_is_refused_and_a_stored_request_stays_inactive() {
    // An attempted activation is refused, even with exclusive_ok and beside valid changes.
    let before = configured();
    let mut p = before.clone();
    let attempt = [SyncChange::InputDelay { port: port("A"), ms: 2.0 }, mode("B", SyncMode::TransportAndClock)];
    assert_eq!(p.transact(&attempt, true), Err(SyncRefusal::ClockFollowUnavailable));
    assert_eq!(p, before);
    assert_eq!(SyncRefusal::ClockFollowUnavailable.text(), "Transport and Clock is not available in this build.");
    // A restored request stays stored: it occupies the requested-source slot, contributes no
    // effective source, and saving writes it back unchanged (never silently Transport-only).
    let restored: SyncPrefs =
        serde_json::from_value(json!({"inputs": [{"port": {"backend": "fake", "name": "C"}, "mode": "transport_and_clock"}]})).unwrap();
    assert_eq!(restored.requested_source().map(|i| (i.port.name.as_str(), i.mode)), Some(("C", SyncMode::TransportAndClock)));
    assert!(restored.effective_source().is_none());
    assert_eq!(serde_json::to_value(&restored).unwrap()["inputs"][0]["mode"], json!("transport_and_clock"));
    // Changing something else keeps it stored.
    let mut kept = restored.clone();
    kept.transact(&[SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Clock, on: true }], true).unwrap();
    assert_eq!(kept.input(&port("C")).map(|i| i.mode), Some(SyncMode::TransportAndClock));
}

#[test]
fn choosing_a_source_turns_every_other_input_off() {
    let mut p: SyncPrefs =
        serde_json::from_value(json!({"inputs": [{"port": {"backend": "fake", "name": "C"}, "mode": "transport_and_clock", "input_delay_ms": 4.0}]}))
            .unwrap();
    // Another port's available mode replaces the stored inactive request in the same transaction.
    p.transact(&[mode("A", SyncMode::Transport)], true).unwrap();
    assert_eq!(p.input(&port("C")).map(|i| (i.mode, i.input_delay_ms)), Some((SyncMode::Off, 4.0)), "turned Off, its delay kept");
    assert_eq!(p.requested_source().map(|i| i.port.name.as_str()), Some("A"));
    p.transact(&[mode("B", SyncMode::Transport)], true).unwrap();
    assert!(p.input(&port("A")).is_none(), "A turned Off (and, all default, no longer stored)");
    assert_eq!(p.requested_source().map(|i| i.port.name.as_str()), Some("B"));
    // Off on the source leaves no source.
    p.transact(&[mode("B", SyncMode::Off)], true).unwrap();
    assert!(p.requested_source().is_none());
    // Two non-Off inputs in a hand-edited file request nothing until one is chosen.
    let mut two: SyncPrefs = serde_json::from_value(json!({"inputs": [
        {"port": {"backend": "fake", "name": "A"}, "mode": "transport"},
        {"port": {"backend": "fake", "name": "B"}, "mode": "transport"},
    ]}))
    .unwrap();
    assert!(two.requested_source().is_none());
    two.transact(&[mode("B", SyncMode::Transport)], true).unwrap();
    assert_eq!(two.requested_source().map(|i| i.port.name.as_str()), Some("B"));
    // Identity: an id names the port whatever its name; without an id, name plus ordinal.
    let with_id = SyncPort { id: "usb#1".into(), ..port("Renamed") };
    assert!(with_id.same_port(&SyncPort { id: "usb#1".into(), ..port("A") }));
    assert!(!with_id.same_port(&port("Renamed")), "an identified port is not an anonymous one");
    assert!(!port("A").same_port(&SyncPort { ordinal: 1, ..port("A") }));
    assert!(!port("A").same_port(&SyncPort { backend: "alsa".into(), ..port("A") }));
}

#[test]
fn an_explicit_idle_clock_off_survives_clock_off_and_on() {
    let mut p = SyncPrefs::default();
    let out = port("Out");
    let switch = |switch, on| SyncChange::OutputSwitch { port: out.clone(), switch, on };
    p.transact(&[switch(SyncSwitch::Clock, true), switch(SyncSwitch::IdleClock, false)], true).unwrap();
    p.transact(&[switch(SyncSwitch::Clock, false)], true).unwrap();
    assert_eq!(p.output(&out).map(|o| (o.clock, o.idle_clock)), Some((false, false)), "kept while Clock is off");
    p.transact(&[switch(SyncSwitch::Clock, true)], true).unwrap();
    assert_eq!(p.output(&out).map(|o| (o.clock, o.idle_clock)), Some((true, false)));
}

/// Installment 1e and slice 2 (ADR 0043 amendment 2026-12-07 (2), item 8, Model): `effective_output`
/// for every stored combination of the four switches answers its Transport, Song Position on locate
/// only with Transport, Clock, and Idle clock only with Clock. Installment 1f: `effective_source` is the one available request
/// whose stored following names its mode, and nothing for every other restored input preference.
// Asserts the default build's refusal of Transport and Clock (a rig build admits it: see
// `a_rig_build_admits_transport_and_clock_and_follows_a_stored_request`).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn effective_outputs_follow_transport_and_song_position_and_only_a_followed_transport_request_is_a_source() {
    for bits in 0..16u8 {
        let (clock, transport, song_position, idle_clock) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
        let p: SyncPrefs = serde_json::from_value(json!({"outputs": [{"port": {"backend": "fake", "name": "Out"},
            "clock": clock, "transport": transport, "song_position": song_position, "idle_clock": idle_clock}]}))
        .unwrap();
        let expected = EffectiveOutput { clock, transport, song_position: transport && song_position, idle_clock: clock && idle_clock };
        assert_eq!(p.effective_output(&port("Out")), expected, "clock {clock}, transport {transport}, song {song_position}, idle {idle_clock}");
        assert_eq!(p.evidence_wanted(), transport || clock, "evidence for a sending Transport or Clock output");
    }
    assert_eq!(SyncPrefs::default().effective_output(&port("Out")), EffectiveOutput::OFF, "no entry: Off");
    let entry = |name: &str, mode: &str| json!({"port": {"backend": "fake", "name": name}, "mode": mode});
    for (inputs, following, effective) in [
        (vec![entry("A", "transport")], None, false),
        (vec![entry("A", "transport")], Some(json!("transport")), true),
        (vec![entry("A", "transport")], Some(json!("transport_and_clock")), false),
        (vec![entry("A", "transport")], Some(json!(true)), false),
        (vec![entry("A", "transport_and_clock")], Some(json!("transport_and_clock")), false),
        (vec![entry("A", "transport"), entry("B", "transport")], Some(json!("transport")), false),
        (vec![entry("A", "transport"), entry("A", "transport")], Some(json!("transport")), false),
    ] {
        let mut value = json!({"inputs": inputs});
        if let Some(f) = following {
            value["following"] = f;
        }
        let p: SyncPrefs = serde_json::from_value(value).unwrap();
        assert_eq!(p.effective_source().map(|i| i.port.name.as_str()), effective.then_some("A"), "{p:?}");
        assert_eq!(p.evidence_wanted(), effective, "a source wants evidence with every output off: {p:?}");
    }
}

/// Item 3, rules 2 and 3 (installment 1f): the stored half of the state derivation, and
/// `set_following` with its refusals in item 4's order (no source, ambiguous, unavailable, then
/// `exclusive_ok`), each leaving the preferences unchanged; on writes the requested mode, off
/// removes the key, omitted flips, and a value equal to the stored one is still a transaction.
// Asserts the default build's refusal of Transport and Clock (a rig build admits it: see
// `a_rig_build_admits_transport_and_clock_and_follows_a_stored_request`).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn following_is_set_only_for_one_available_request_and_refusals_come_before_exclusive_ok() {
    use super::RequestState;
    let entry = |name: &str, mode: &str| json!({"port": {"backend": "fake", "name": name}, "mode": mode});
    let prefs = |inputs: Vec<serde_json::Value>| -> SyncPrefs { serde_json::from_value(json!({"inputs": inputs})).unwrap() };
    for (mut p, refusal) in [
        (SyncPrefs::default(), SyncRefusal::NoSource),
        (prefs(vec![entry("A", "transport"), entry("B", "transport")]), SyncRefusal::Ambiguous),
        (prefs(vec![entry("A", "transport"), entry("A", "transport")]), SyncRefusal::Ambiguous),
        (prefs(vec![entry("A", "transport_and_clock")]), SyncRefusal::ClockFollowUnavailable),
    ] {
        let before = p.clone();
        for exclusive_ok in [true, false] {
            for value in [None, Some(true), Some(false)] {
                assert_eq!(p.set_following(value, exclusive_ok), Err(refusal), "{p:?}");
                assert_eq!(p, before);
            }
        }
    }
    assert_eq!(SyncRefusal::NoSource.text(), "No sync source is chosen. Choose one in Audio Devices > MIDI.");
    assert_eq!(SyncRefusal::Ambiguous.text(), "More than one input is set to follow sync. Choose one in Audio Devices > MIDI.");
    let mut p = prefs(vec![entry("A", "transport"), entry("B", "off")]);
    assert!(matches!(p.request_state(), RequestState::Off(i) if i.port.name == "A"));
    assert_eq!(p.set_following(Some(true), false), Err(SyncRefusal::NotExclusive), "an available request, not exclusive_ok");
    assert_eq!(p.set_following(Some(false), false), Err(SyncRefusal::NotExclusive), "equal to the stored value: still refused");
    assert_eq!(p.following, None);
    p.set_following(None, true).unwrap();
    assert_eq!(p.following, Some(json!("transport")), "flipped on: the requested mode");
    assert!(matches!(p.request_state(), RequestState::Effective(i) if i.port.name == "A"));
    p.set_following(Some(true), true).unwrap();
    assert_eq!(p.following, Some(json!("transport")), "equal: unchanged");
    p.set_following(None, true).unwrap();
    assert_eq!(p.following, None, "flipped off: the key removed");
    assert_eq!(serde_json::to_value(&p).unwrap().get("following"), None);
}

#[test]
fn evidence_is_wanted_for_a_selected_source_with_every_output_off_and_for_a_sending_output() {
    let off = EffectiveOutput::OFF;
    let transport = EffectiveOutput { transport: true, ..off };
    let clock = EffectiveOutput { clock: true, ..off };
    // A selected input with every output disabled still needs application identity (ADR 0043
    // section 5, installment 1c): evidence is not tied to an output that sends.
    assert!(SyncPrefs::wants_evidence(true, [off, off]));
    assert!(SyncPrefs::wants_evidence(true, []));
    assert!(SyncPrefs::wants_evidence(false, [off, transport]));
    assert!(SyncPrefs::wants_evidence(false, [clock]));
    assert!(!SyncPrefs::wants_evidence(false, [off, EffectiveOutput { song_position: true, idle_clock: true, ..off }]));
    // The configured output sends Transport: wanted; the requested source contributes nothing.
    assert!(configured().evidence_wanted());
}

/// ADR 0043 amendment 2026-12-06 (installment 1b ruling 4, the activation prerequisite): a
/// hand-edited file naming one logical port in several entries is repaired by an explicit mode
/// choice for that port, or by an output change. An explicit non-Off choice leaves exactly one entry and one requested source; turning
/// that port Off can never leave a later duplicate requesting it; output duplicates collapse the
/// same way, keeping the first entry's other values (the ones every reader already used).
#[test]
fn a_change_to_a_port_named_by_duplicate_entries_leaves_one_entry() {
    let dup = |first: &str, second: &str| -> SyncPrefs {
        serde_json::from_value(json!({"inputs": [
            {"port": {"backend": "fake", "name": "A"}, "mode": first, "input_delay_ms": 3.0},
            {"port": {"backend": "fake", "name": "A", "ordinal": 0, "id": ""}, "mode": second, "input_delay_ms": 9.0},
            {"port": {"backend": "fake", "name": "B"}, "mode": "off", "input_delay_ms": 1.0},
        ]}))
        .unwrap()
    };
    // An explicit choice of the duplicated port.
    let mut p = dup("off", "transport_and_clock");
    assert!(p.requested_source().is_some_and(|i| i.mode == SyncMode::TransportAndClock), "the stored inactive request");
    p.transact(&[mode("A", SyncMode::Transport)], true).unwrap();
    assert_eq!(p.inputs.iter().filter(|i| i.port.same_port(&port("A"))).count(), 1, "one entry for the port");
    assert_eq!(p.requested_source().map(|i| (i.port.name.as_str(), i.mode, i.input_delay_ms)), Some(("A", SyncMode::Transport, 3.0)));
    // Both duplicates requesting it: ambiguous until chosen, then one entry.
    let mut p = dup("transport", "transport");
    assert!(p.requested_source().is_none(), "two non-Off entries select nothing");
    p.transact(&[mode("A", SyncMode::Transport)], true).unwrap();
    assert_eq!(p.inputs.iter().filter(|i| i.port.same_port(&port("A"))).count(), 1);
    assert_eq!(p.requested_source().map(|i| i.port.name.as_str()), Some("A"));
    // Off on a duplicated port never activates the duplicate it leaves behind.
    let mut p = dup("transport", "transport");
    p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
    assert!(p.requested_source().is_none());
    assert!(p.inputs.iter().all(|i| i.mode == SyncMode::Off));
    // Another port's delay is not a change to A: its entries stay as stored.
    let mut p = dup("off", "transport");
    p.transact(&[SyncChange::InputDelay { port: port("B"), ms: 2.0 }], true).unwrap();
    assert_eq!(p.inputs.iter().filter(|i| i.port.same_port(&port("A"))).count(), 2);
    // Outputs.
    let mut o: SyncPrefs = serde_json::from_value(json!({"outputs": [
        {"port": {"backend": "fake", "name": "Out"}, "transport": true, "output_delay_ms": 4.0},
        {"port": {"backend": "fake", "name": "Out"}, "clock": true},
    ]}))
    .unwrap();
    o.transact(&[SyncChange::OutputSwitch { port: port("Out"), switch: SyncSwitch::Transport, on: false }], true).unwrap();
    assert_eq!(o.outputs.len(), 1, "one entry for the port");
    assert_eq!(o.output(&port("Out")).map(|e| (e.clock, e.transport, e.output_delay_ms)), Some((false, false, 4.0)));
}

/// Inputs `A` named by two entries with the modes `first` and `second` (delays 3 and 9), and `B`.
fn duplicated(first: &str, second: &str) -> SyncPrefs {
    serde_json::from_value(json!({"inputs": [
        {"port": {"backend": "fake", "name": "A"}, "mode": first, "input_delay_ms": 3.0},
        {"port": {"backend": "fake", "name": "A", "ordinal": 0, "id": ""}, "mode": second, "input_delay_ms": 9.0},
        {"port": {"backend": "fake", "name": "B"}, "mode": "off", "input_delay_ms": 1.0},
    ]}))
    .unwrap()
}

/// A delay edit is not a selection (round 3 review finding 5): on a port named by duplicate
/// entries it changes every entry's delay and removes none, so the requested source stays what it
/// was: none for two non-Off entries (ambiguous), the one non-Off entry otherwise. An explicit Off
/// then disables the logical port (one entry left, Off), whichever entry requested it.
#[test]
fn a_delay_edit_never_changes_which_input_requests_a_source() {
    for (first, second) in [("transport", "transport"), ("off", "transport"), ("transport", "off")] {
        let mut p = duplicated(first, second);
        let requested = |p: &SyncPrefs| p.requested_source().map(|i| (i.mode, i.input_delay_ms));
        let before = requested(&p).map(|(mode, _)| mode);
        p.transact(&[SyncChange::InputDelay { port: port("A"), ms: 5.0 }], true).unwrap();
        let entries: Vec<_> = p.inputs.iter().filter(|i| i.port.same_port(&port("A"))).map(|i| i.input_delay_ms).collect();
        assert_eq!(entries, [5.0, 5.0], "{first}/{second}: both entries kept, both take the delay");
        assert_eq!(requested(&p).map(|(mode, _)| mode), before, "{first}/{second}: the requested source is unchanged");
        if first == second {
            assert!(requested(&p).is_none(), "ambiguous stays ambiguous");
        }
        p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
        assert!(requested(&p).is_none(), "{first}/{second}: explicit Off disables the port");
        assert_eq!(
            p.inputs.iter().filter(|i| i.port.same_port(&port("A"))).map(|i| (i.mode, i.input_delay_ms)).collect::<Vec<_>>(),
            [(SyncMode::Off, 5.0)]
        );
    }
    // A delay edit of a port with no entry adds one, Off.
    let mut p = duplicated("transport", "transport");
    p.transact(&[SyncChange::InputDelay { port: port("C"), ms: 2.0 }], true).unwrap();
    assert_eq!(p.input(&port("C")).map(|i| (i.mode, i.input_delay_ms)), Some((SyncMode::Off, 2.0)));
    assert!(p.requested_source().is_none());
}

/// A delay edit to zero on a duplicated port (round 4 review): the entry it leaves at its defaults
/// (Off, 0 ms) stays while another entry names the same port, so the edit removes no entry and the
/// requested source is unchanged; another port's edit removes none of them either. An explicit
/// mode choice then repairs the port, and an entry back at its defaults with no duplicate is
/// dropped as before.
#[test]
fn a_delay_edit_to_zero_removes_no_duplicate_entry() {
    let mut p = duplicated("off", "transport");
    p.transact(&[SyncChange::InputDelay { port: port("A"), ms: 0.0 }], true).unwrap();
    let a = |p: &SyncPrefs| p.inputs.iter().filter(|i| i.port.same_port(&port("A"))).map(|i| (i.mode, i.input_delay_ms)).collect::<Vec<_>>();
    assert_eq!(a(&p), [(SyncMode::Off, 0.0), (SyncMode::Transport, 0.0)], "the defaulted duplicate stays, in place");
    assert_eq!(p.requested_source().map(|i| i.mode), Some(SyncMode::Transport));
    p.transact(&[SyncChange::InputDelay { port: port("B"), ms: 0.0 }], true).unwrap();
    assert_eq!(a(&p), [(SyncMode::Off, 0.0), (SyncMode::Transport, 0.0)], "another port's edit removes none of them");
    assert!(p.input(&port("B")).is_none(), "B back at its defaults, not duplicated: dropped");
    p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
    assert!(a(&p).is_empty(), "the explicit choice keeps the first entry, which is at its defaults: dropped");
}

/// Effective outputs keep the first matching entry (round 4 review): a later entry naming the same
/// port is never served, so one port is configured once, with the first entry's values.
#[test]
fn output_ports_are_the_first_entry_of_each_port() {
    let p: SyncPrefs = serde_json::from_value(json!({"outputs": [
        {"port": {"backend": "fake", "name": "Out"}, "transport": true, "output_delay_ms": 4.0},
        {"port": {"backend": "fake", "name": "Other"}, "transport": true},
        {"port": {"backend": "fake", "name": "Out", "ordinal": 0, "id": ""}, "clock": true, "output_delay_ms": 9.0},
    ]}))
    .unwrap();
    let served: Vec<_> = p.output_ports().map(|o| (o.port.name.as_str(), o.transport, o.clock, o.output_delay_ms)).collect();
    assert_eq!(served, [("Out", true, false, 4.0), ("Other", true, false, 0.0)]);
}

fn out_switch(name: &str, switch: SyncSwitch, on: bool) -> SyncChange {
    SyncChange::OutputSwitch { port: port(name), switch, on }
}

/// ADR 0043 amendment 2026-12-07 (2), item 3, rule 1: `following` is kept exactly as read, whatever
/// it is, through a reload and an unrelated transaction; it reads on only when it names the
/// requested source's stored mode.
#[test]
fn a_stored_following_value_is_kept_exactly_and_reads_on_only_for_the_requested_mode() {
    for value in [json!("transport"), json!("transport_and_clock"), json!("sideways"), json!(7), json!({"a": [1, null]}), json!(true)] {
        let stored = json!({"inputs": [{"port": {"backend": "fake", "name": "A"}, "mode": "transport"}], "following": value});
        let mut p: SyncPrefs = serde_json::from_value(stored).unwrap();
        assert_eq!(serde_json::to_value(&p).unwrap()["following"], value, "{value}: read and written back unchanged");
        assert_eq!(p.following_on(), value == json!("transport"), "{value}");
        p.transact(&[out_switch("Out", SyncSwitch::Transport, true), SyncChange::OutputDelay { port: port("Out"), ms: 3.0 }], true).unwrap();
        assert_eq!(p.following, Some(value.clone()), "{value}: an output change never touches it (rule 5)");
        p.transact(&[SyncChange::InputDelay { port: port("A"), ms: 2.0 }], true).unwrap();
        assert_eq!(p.following, Some(value.clone()), "{value}: an input delay edit is not a selection");
    }
    // Following alone is not empty: it is written back.
    let only: SyncPrefs = serde_json::from_value(json!({"following": "transport"})).unwrap();
    assert!(!only.is_empty());
    assert!(!only.following_on(), "no request: off");
}

/// Rule 1, "any JSON value kept exactly": an explicit `null` is a stored value, kept apart from the
/// absent key: read as a value, written back as `null`, inert (off), and removed like any other
/// value by a transaction that clears following; the absent key stays absent.
#[test]
fn an_explicit_null_following_is_kept_apart_from_an_absent_one() {
    let request = json!([{"port": {"backend": "fake", "name": "A"}, "mode": "transport"}]);
    let null: SyncPrefs = serde_json::from_value(json!({"inputs": request, "following": null})).unwrap();
    assert_eq!(null.following, Some(serde_json::Value::Null), "an explicit null is a stored value");
    let written = serde_json::to_value(&null).unwrap();
    assert!(written.as_object().unwrap().contains_key("following") && written["following"].is_null(), "written back as null: {written}");
    assert!(!null.following_on(), "inert");
    assert!(!null.is_empty());
    let absent: SyncPrefs = serde_json::from_value(json!({"inputs": request})).unwrap();
    assert_eq!(absent.following, None, "the absent key is not a value");
    assert!(serde_json::to_value(&absent).unwrap().get("following").is_none(), "and stays absent");
    assert_ne!(null, absent);
    let mut cleared = null;
    cleared.transact(&[SyncChange::InputMode { port: port("A"), mode: SyncMode::Off }], true).unwrap();
    assert_eq!(cleared.following, None, "clearing the request removes the null value too (rule 4)");
    let only_null: SyncPrefs = serde_json::from_value(json!({"following": null})).unwrap();
    assert!(!only_null.is_empty(), "a stored null alone is written back");
}

/// Item 3, rule 4 (the only input mode choice installment 1e accepts is Off): an explicit choice
/// compares the requested-source slot before and after.
#[test]
fn an_explicit_input_mode_choice_updates_following_by_the_request_before_and_after() {
    let read = |v: serde_json::Value| -> SyncPrefs { serde_json::from_value(v).unwrap() };
    let entry = |name: &str, mode: &str| json!({"port": {"backend": "fake", "name": name}, "mode": mode});
    // One request cleared: no request after it, following removed.
    let mut p = read(json!({"inputs": [entry("A", "transport")], "following": "transport"}));
    p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
    assert_eq!((p.following.clone(), p.requested_source().is_none()), (None, true));
    // Off of one of two (ambiguous to one): the survivor requests, following removed.
    let mut p = read(json!({"inputs": [entry("A", "transport"), entry("B", "transport")], "following": "transport"}));
    p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
    assert_eq!(p.requested_source().map(|i| i.port.name.as_str()), Some("B"));
    assert_eq!(p.following, None, "the survivor was not chosen in this transaction");
    // Off of one of three: still ambiguous, following unchanged (and inert).
    let mut p = read(json!({"inputs": [entry("A", "transport"), entry("B", "transport"), entry("C", "transport_and_clock")], "following": "x"}));
    p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
    assert_eq!(p.following, Some(json!("x")));
    // Off of another port: the same single request as before, following unchanged.
    let mut p = read(json!({"inputs": [entry("A", "transport")], "following": "transport"}));
    p.transact(&[mode("B", SyncMode::Off)], true).unwrap();
    assert!(p.following_on(), "the same request keeps following on");
    // Re-choosing the displayed mode keeps it as it was, on or off; a new choice sets it.
    let mut p = read(json!({"inputs": [entry("A", "transport")]}));
    p.transact(&[mode("A", SyncMode::Transport)], true).unwrap();
    assert!(!p.following_on(), "re-choosing the displayed mode does not start following");
    p.transact(&[mode("B", SyncMode::Transport)], true).unwrap();
    assert_eq!(p.following, Some(json!("transport")), "a new request chosen explicitly is followed");
    // A request that differs and was not named by the choice: removed.
    let mut p = read(json!({"inputs": [entry("A", "transport"), entry("A", "transport")], "following": "transport"}));
    p.transact(&[mode("B", SyncMode::Off)], true).unwrap();
    assert_eq!(p.following, Some(json!("transport")), "still ambiguous by duplicates: unchanged");
    p.transact(&[mode("A", SyncMode::Off)], true).unwrap();
    assert_eq!(p.following, None);
    // A refused transaction changes nothing.
    let mut p = read(json!({"inputs": [entry("A", "transport")], "following": "transport"}));
    let before = p.clone();
    assert_eq!(p.transact(&[mode("A", SyncMode::Off)], false), Err(SyncRefusal::NotExclusive));
    assert_eq!(p, before);
}

/// Item 4: the refusals before `exclusive_ok`, in field order, then the capacity; Off is never
/// refused; the texts are exact.
// Asserts the default build's refusal of Transport and Clock (a rig build admits it: see
// `a_rig_build_admits_transport_and_clock_and_follows_a_stored_request`).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn unavailable_fields_and_the_capacity_are_refused_in_order_before_exclusive_ok() {
    let p = SyncPrefs::default();
    assert_eq!(p.admissible(&[mode("A", SyncMode::Off)]), Ok(()));
    assert_eq!(p.admissible(&[mode("A", SyncMode::Transport)]), Ok(()), "Transport following is available (installment 1f)");
    assert_eq!(p.admissible(&[mode("A", SyncMode::TransportAndClock)]), Err(SyncRefusal::ClockFollowUnavailable));
    assert_eq!(p.admissible(&[SyncChange::InputDelay { port: port("A"), ms: 0.0 }]), Err(SyncRefusal::InputDelayUnavailable));
    assert_eq!(
        p.admissible(&[SyncChange::InputDelay { port: port("A"), ms: 1.0 }, mode("A", SyncMode::TransportAndClock)]),
        Err(SyncRefusal::ClockFollowUnavailable),
        "the mode comes before the delay"
    );
    assert_eq!(p.admissible(&[out_switch("O", SyncSwitch::Clock, true)]), Ok(()), "Clock output is available (slice 2)");
    assert_eq!(p.admissible(&[out_switch("O", SyncSwitch::IdleClock, false)]), Ok(()));
    assert_eq!(p.admissible(&[out_switch("O", SyncSwitch::Transport, true), out_switch("O", SyncSwitch::SongPosition, false)]), Ok(()));
    let mut q = SyncPrefs::default();
    assert_eq!(
        q.transact_admissible(&[mode("A", SyncMode::TransportAndClock)], false),
        Err(SyncRefusal::ClockFollowUnavailable),
        "before exclusive_ok"
    );
    assert_eq!(q.transact_admissible(&[mode("A", SyncMode::Transport)], false), Err(SyncRefusal::NotExclusive), "available: exclusive_ok decides");
    assert_eq!(q.transact_admissible(&[out_switch("O", SyncSwitch::Transport, true)], false), Err(SyncRefusal::NotExclusive));
    assert_eq!(SyncRefusal::FollowUnavailable.text(), "Following a MIDI input is not available in this build.");
    assert_eq!(SyncRefusal::InputDelayUnavailable.text(), "Input delay is not available in this build.");
    assert_eq!(SyncRefusal::ClockOutputUnavailable.text(), "Clock output is not available in this build.");
    assert_eq!(SyncRefusal::Capacity.text(), "Sync can be set for at most 16 MIDI outputs. Turn one off first.");
    // Sixteen sending outputs: a seventeenth is refused (also while not exclusive_ok: capacity first).
    let mut full = SyncPrefs::default();
    let on: Vec<SyncChange> = (0..16).map(|i| out_switch(&format!("O{i}"), SyncSwitch::Transport, true)).collect();
    full.transact_admissible(&on, true).unwrap();
    let before = full.clone();
    assert_eq!(full.transact_admissible(&[out_switch("O16", SyncSwitch::Transport, true)], false), Err(SyncRefusal::Capacity));
    assert_eq!(full.transact_admissible(&[out_switch("O16", SyncSwitch::Transport, true)], true), Err(SyncRefusal::Capacity));
    assert_eq!(full, before);
    // A Clock-only output is a sending output too (slice 2): a seventeenth is refused.
    assert_eq!(full.transact_admissible(&[out_switch("O16", SyncSwitch::Clock, true)], true), Err(SyncRefusal::Capacity));
    // Clock added to an output already sending Transport is not a seventeenth.
    full.transact_admissible(&[out_switch("O1", SyncSwitch::Clock, true)], true).unwrap();
    // Swapping one for another in one transaction is not a seventeenth; neither is a delay edit.
    full.transact_admissible(&[out_switch("O0", SyncSwitch::Transport, false), out_switch("O16", SyncSwitch::Transport, true)], true).unwrap();
    full.transact_admissible(&[SyncChange::OutputDelay { port: port("O3"), ms: 4.0 }], true).unwrap();
}

/// Item 2, rule 6: a restored file with more configured sending outputs than the limit keeps the
/// first sixteen in stored order (connected or not); the others keep their switches, are beyond the
/// limit, send nothing, and can still be edited or switched off.
#[test]
fn restored_sending_outputs_beyond_the_limit_keep_their_switches_and_send_nothing() {
    let outputs: Vec<serde_json::Value> =
        (0..18).map(|i| json!({"port": {"backend": "fake", "name": format!("O{i}")}, "transport": true, "song_position": i % 2 == 0})).collect();
    let mut p: SyncPrefs = serde_json::from_value(json!({"outputs": outputs})).unwrap();
    for i in 0..18 {
        let name = format!("O{i}");
        assert_eq!(p.beyond_limit(&port(&name)), i >= 16, "{name}");
        let s = p.sending_switches(&port(&name));
        assert_eq!((s.transport, s.song_position, s.clock, s.idle_clock), (i < 16, i < 16 && i % 2 == 0, false, false), "{name}");
    }
    p.transact_admissible(&[SyncChange::OutputDelay { port: port("O17"), ms: 2.0 }], true).unwrap();
    p.transact_admissible(&[out_switch("O17", SyncSwitch::Transport, false)], true).unwrap();
    assert!(p.beyond_limit(&port("O16")));
    p.transact_admissible(&[out_switch("O3", SyncSwitch::Transport, false)], true).unwrap();
    assert!(!p.beyond_limit(&port("O16")), "a slot within the limit freed: the next in stored order acts");
    // A Clock-only output acts (slice 2) and counts toward the limit.
    let clocked: SyncPrefs =
        serde_json::from_value(json!({"outputs": [{"port": {"backend": "fake", "name": "C"}, "clock": true, "idle_clock": true}]})).unwrap();
    assert_eq!(clocked.sending_switches(&port("C")), EffectiveOutput { clock: true, transport: false, song_position: false, idle_clock: true });
    assert_eq!(clocked.configured_sending().count(), 1);
}

/// ADR 0043 amendment 2026-12-09, item 8: the configured sending outputs (effective Transport or
/// Clock) whose device is not connected, by their identity, in stored order; a connected one, and
/// one with both switches off, are not listed.
#[test]
fn the_absent_outputs_are_the_configured_sending_ones_not_connected() {
    let mut p = SyncPrefs::default();
    p.transact(
        &[
            SyncChange::OutputSwitch { port: port("Gone clock"), switch: SyncSwitch::Clock, on: true },
            SyncChange::OutputSwitch { port: port("Here"), switch: SyncSwitch::Transport, on: true },
            SyncChange::OutputSwitch { port: port("Gone transport"), switch: SyncSwitch::Transport, on: true },
            SyncChange::OutputDelay { port: port("Gone quiet"), ms: 5.0 },
        ],
        true,
    )
    .unwrap();
    let absent = p.absent_outputs(&[port("Here")]);
    let names: Vec<&str> = absent.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["Gone clock", "Gone transport"]);
    assert_eq!(absent[0], port("Gone clock").out_port());
    assert!(p.absent_outputs(&[port("Here"), port("Gone clock"), port("Gone transport")]).is_empty());
}

/// Clock follow slice 1's rig switch leaves the default build as it was: Transport and Clock is
/// refused in its admission check, in the checked and the plain transaction (with and without the
/// exclusive capability) and as a stored request, leaving nothing changed; input delay too.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn the_default_build_still_refuses_transport_and_clock() {
    const { assert!(!CLOCK_FOLLOW_AVAILABLE && !RIG_BUILD) };
    assert!(!clock_follow_available() && !mode_available(SyncMode::TransportAndClock));
    let mut p = SyncPrefs::default();
    assert_eq!(p.admissible(&[mode("A", SyncMode::TransportAndClock)]), Err(SyncRefusal::ClockFollowUnavailable));
    assert_eq!(p.transact(&[mode("A", SyncMode::TransportAndClock)], true), Err(SyncRefusal::ClockFollowUnavailable));
    assert_eq!(p, SyncPrefs::default(), "a refused transaction changes nothing");
    assert_eq!(p.admissible(&[SyncChange::InputDelay { port: port("A"), ms: 1.0 }]), Err(SyncRefusal::InputDelayUnavailable));
    let before = configured();
    for exclusive_ok in [false, true] {
        let mut p = before.clone();
        assert_eq!(p.transact(&[mode("B", SyncMode::TransportAndClock)], exclusive_ok), Err(SyncRefusal::ClockFollowUnavailable));
        assert_eq!(p.transact_admissible(&[mode("B", SyncMode::TransportAndClock)], exclusive_ok), Err(SyncRefusal::ClockFollowUnavailable));
        assert_eq!(p, before);
    }
}

/// The rig build's counterpart of the default-build refusal tests above: Transport and Clock is
/// admitted, `exclusive_ok` still decides, a stored request with its following is the effective
/// source and `set_following` writes its mode; input delay stays refused (slice 1 does not build
/// it).
#[cfg(feature = "clock-follow-rig")]
#[test]
fn a_rig_build_admits_transport_and_clock_and_follows_a_stored_request() {
    use super::RequestState;
    const { assert!(!CLOCK_FOLLOW_AVAILABLE && RIG_BUILD) };
    assert!(clock_follow_available() && mode_available(SyncMode::TransportAndClock));
    let p = SyncPrefs::default();
    assert_eq!(p.admissible(&[mode("A", SyncMode::TransportAndClock)]), Ok(()));
    assert_eq!(p.admissible(&[SyncChange::InputDelay { port: port("A"), ms: 1.0 }]), Err(SyncRefusal::InputDelayUnavailable));
    let before = configured();
    let mut q = before.clone();
    assert_eq!(q.transact(&[mode("B", SyncMode::TransportAndClock)], false), Err(SyncRefusal::NotExclusive));
    assert_eq!(q, before, "a refused transaction changes nothing");
    q.transact(&[mode("B", SyncMode::TransportAndClock)], true).unwrap();
    assert_eq!(q.requested_source().map(|i| (i.port.name.as_str(), i.mode)), Some(("B", SyncMode::TransportAndClock)));
    let entry = |name: &str, mode: &str| json!({"port": {"backend": "fake", "name": name}, "mode": mode});
    let followed: SyncPrefs =
        serde_json::from_value(json!({"inputs": [entry("A", "transport_and_clock")], "following": "transport_and_clock"})).unwrap();
    assert_eq!(followed.effective_source().map(|i| (i.port.name.as_str(), i.mode)), Some(("A", SyncMode::TransportAndClock)));
    let mut off: SyncPrefs = serde_json::from_value(json!({"inputs": [entry("A", "transport_and_clock")]})).unwrap();
    assert!(matches!(off.request_state(), RequestState::Off(i) if i.port.name == "A"));
    assert_eq!(off.set_following(Some(true), false), Err(SyncRefusal::NotExclusive));
    off.set_following(Some(true), true).unwrap();
    assert_eq!(off.following, Some(json!("transport_and_clock")), "on: the requested mode");
    assert!(matches!(off.request_state(), RequestState::Effective(i) if i.port.name == "A"));
}

/// The output's wire (ADR 0071 C2): an older `ui.json` entry without one loads as DIN, `"usb"`
/// loads as USB, anything else as DIN; a USB entry is kept (not a default) and listed in the wire
/// rates, a DIN one is not.
#[test]
fn an_outputs_wire_loads_din_unless_usb_and_only_usb_is_listed() {
    let read: SyncPrefs = serde_json::from_value(json!({"outputs": [
        {"port": {"backend": "fake", "name": "Old"}, "transport": true},
        {"port": {"backend": "fake", "name": "Fast"}, "wire": "usb"},
        {"port": {"backend": "fake", "name": "Odd"}, "wire": "fiber"},
    ]}))
    .unwrap();
    let wires: Vec<OutputWire> = read.outputs.iter().map(|o| o.wire).collect();
    assert_eq!(wires, [OutputWire::Din, OutputWire::Usb, OutputWire::Din]);
    assert_eq!(read.wire_rates(), [(port("Fast").out_port(), OutputWire::Usb)]);
    let mut p = SyncPrefs::default();
    p.transact(&[SyncChange::OutputWire { port: port("Fast"), wire: OutputWire::Usb }], true).unwrap();
    assert_eq!(serde_json::to_value(&p).unwrap()["outputs"][0]["wire"], json!("usb"), "a USB entry is saved");
    p.transact(&[SyncChange::OutputWire { port: port("Fast"), wire: OutputWire::Din }], true).unwrap();
    assert!(p.outputs.is_empty(), "back at its defaults, the entry goes");
    assert!(p.wire_rates().is_empty());
}
