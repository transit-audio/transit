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
#[test]
fn transport_and_clock_without_exclusive_ok_reports_the_unavailability() {
    let before = configured();
    let mut p = before.clone();
    let refusal = p.transact(&[mode("B", SyncMode::TransportAndClock)], false).unwrap_err();
    assert_eq!(refusal, SyncRefusal::ClockFollowUnavailable);
    assert_eq!(refusal.text(), "Transport and Clock is not available in this build.");
    assert_eq!(p, before);
}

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

#[test]
fn the_effective_accessors_are_off_whatever_is_stored() {
    // Before the activation of slice 1, a restored nonempty configuration activates nothing.
    let p = configured();
    assert!(p.requested_source().is_some() && p.output(&port("Out")).is_some_and(|o| o.clock && o.transport));
    assert!(p.effective_source().is_none());
    assert_eq!(p.effective_output(&port("Out")), EffectiveOutput::OFF);
    let restored: SyncPrefs = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    assert!(restored.effective_source().is_none());
    assert_eq!(restored.effective_output(&port("Out")), EffectiveOutput::OFF);
}

#[test]
fn evidence_is_wanted_for_a_selected_source_with_every_output_off_and_never_before_activation() {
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
    // Before the activation both effective accessors are Off, so a restored configuration that
    // requests a source and sending outputs wants nothing.
    let p = configured();
    assert!(p.requested_source().is_some());
    assert!(!p.evidence_wanted());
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
