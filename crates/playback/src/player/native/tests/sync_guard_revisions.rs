//! ADR 0043 amendment 2026-12-07 (2), item 3, rule 2, in installment 1e (no effective source): the
//! guard revisions control reads from the output worker, the configuration in force, the affected
//! inputs and the routes they give, with the ingress worker refusing each guard-and-cutoff update
//! until released (a delayed acknowledgment). Fake backend only.
use super::*;
use crate::player::midi_out::sync::{PortConfig, Status};
use crate::player::{MidiGuardView, SyncOutput};
use transit_model::MidiOutPort;

/// The route item 3's table gives the input `key` in 1e, from the guard view.
fn route(view: &MidiGuardView, key: &PortKey) -> &'static str {
    if view.unresolved && view.affected.contains(key) {
        "blocked"
    } else if view.in_force.iter().any(|out| transit_model::same_midi_device(key.backend.as_str(), &key.name, &key.id, out)) {
        "suspended"
    } else {
        "buttons"
    }
}

fn opened(fake: &Fake) -> (PortKey, PortKey, MidiOutPort, Fixture) {
    let keys = fake.add_input("Keys");
    let pads = fake.add_input("Pads");
    let out = fake.add_output("Keys");
    let port = MidiOutPort { backend: out.backend.as_str().into(), name: out.name.clone(), ordinal: out.ordinal, id: out.id.clone() };
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default());
    // The MIDI Monitor keeps every input open, so a suppressed device's input stays attached and
    // each guard change is a change of the ingress worker's configuration (which the fake refuses).
    f.native.set_monitor(true, false);
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 2
    });
    (keys, pads, port, f)
}

fn transport(port: &MidiOutPort, on: bool) -> Vec<SyncOutput> {
    if on { vec![SyncOutput { port: port.clone(), config: PortConfig { transport: true, ..PortConfig::default() } }] } else { Vec::new() }
}

/// An output switched on: its device's input keeps its route until the worker's guard request
/// holding the output, is `blocked` from that request until its acknowledgment, then `suspended`.
/// Switched off with nothing owed: `blocked` from the request without it until that request's
/// acknowledgment, then `buttons`; a Start offered while blocked is never admitted.
#[test]
fn an_output_switched_on_and_off_moves_its_devices_input_through_blocked() {
    let fake = Fake::default();
    let (keys, pads, port, mut f) = opened(&fake);
    f.tick();
    assert_eq!(route(&f.native.guard_view(), &keys), "buttons");
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync(transport(&port, true));
    until(|| {
        f.tick();
        f.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.len() == 1)
    });
    f.tick();
    let view = f.native.guard_view();
    assert_eq!((route(&view, &keys), route(&view, &pads)), ("blocked", "buttons"), "{view:?}");
    assert_eq!(f.native.sync_status().ports[0].status, Status::GuardPending, "nothing sends before the acknowledgment");
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    assert_eq!(route(&f.native.guard_view(), &keys), "suspended");
    until(|| {
        f.tick();
        f.native.sync_status().ports.first().is_some_and(|p| p.status == Status::Stopped)
    });
    // Off: blocked until the request without it is acknowledged, then buttons.
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync(transport(&port, false));
    until(|| {
        f.tick();
        f.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.is_empty())
    });
    f.tick();
    assert_eq!(route(&f.native.guard_view(), &keys), "blocked");
    // Its port may be closed while suppressed (nothing else wants it open).
    let _ = fake.input_port(&keys).unwrap().deliver(0, &[0xfa]);
    f.tick();
    assert!(f.native.take_buttons().1.iter().all(|e| e.device != "Keys"), "blocked: discarded");
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    assert_eq!(route(&f.native.guard_view(), &keys), "buttons");
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfb]));
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys")
    });
    assert!(got.iter().filter(|e| e.device == "Keys").all(|e| e.raw.message() == [0xfb]), "the Start offered while blocked never: {got:?}");
    f.finish();
}

/// Delayed acknowledgment with contents equal to the configuration in force: the output switched
/// on and off again before the first acknowledgment. The input stays `blocked` from the request
/// holding the output until the latest revision is acknowledged (although the latest request's
/// outputs equal the guard in force), that acknowledgment takes the cutoffs, and nothing the input
/// offered before it is admitted; a superseded revision's acknowledgment delivered late activates
/// no port and moves no route.
#[test]
fn on_and_off_before_the_first_acknowledgment_stays_blocked_until_the_latest_revision_is_acknowledged() {
    let fake = Fake::default();
    let (keys, _pads, port, mut f) = opened(&fake);
    f.tick();
    f.native.worker.refuse_buttons(true);
    f.native.configure_sync(transport(&port, true));
    until(|| {
        f.tick();
        f.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.len() == 1)
    });
    f.tick();
    let (first_instance, first_revision) = f.native.out.sync_status().guard.map(|(r, _)| (f.native.out.sync_instance(), r)).unwrap();
    f.native.configure_sync(transport(&port, false));
    until(|| {
        f.tick();
        f.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.is_empty())
    });
    f.tick();
    let view = f.native.guard_view();
    assert!(view.in_force.is_empty(), "the configuration in force is the empty one: equal contents");
    assert_eq!(route(&view, &keys), "blocked", "still unresolved: {view:?}");
    let _ = fake.input_port(&keys).unwrap().deliver(0, &[0xfa]);
    f.tick();
    assert!(f.native.take_buttons().1.iter().all(|e| e.device != "Keys"));
    // The superseded revision's acknowledgment, delivered late: settles nothing.
    assert!(f.native.out.sync_guard(first_instance, first_revision, GuardUpdate::Acknowledged { revision: 9, cutoffs: Vec::new() }));
    f.tick();
    assert_eq!(route(&f.native.guard_view(), &keys), "blocked");
    assert!(f.native.sync_status().ports.iter().all(|p| p.status != Status::Stopped), "no port activated");
    f.native.worker.refuse_buttons(false);
    until(|| {
        f.tick();
        !f.native.guard_view().unresolved
    });
    assert_eq!(route(&f.native.guard_view(), &keys), "buttons");
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfb]));
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys")
    });
    assert!(got.iter().filter(|e| e.device == "Keys").all(|e| e.raw.message() == [0xfb]), "nothing offered before the cutoff: {got:?}");
    f.finish();
}

/// Worker replacement between a guard request and its acknowledgment (item 8, "Worker replacement,
/// deterministic"; review r1, must-fix 3): the guard worker's request holding an output of an
/// input's device is unacknowledged (the fake ingress refusing every guard-and-cutoff update) when
/// an audio reopen replaces the output worker (#760 adoption). The affected input stays `blocked`
/// across the replacement; the retired worker's acknowledgment, delivered late with the very
/// revision number the new worker's request has (each worker numbers from the start), settles
/// nothing and activates no port; only the acknowledgment of the request the new worker made ends
/// the transition and activates the port.
#[test]
fn a_worker_replaced_between_its_guard_request_and_the_acknowledgment_needs_its_own_acknowledgment() {
    let fake = Fake::default();
    let (keys, _pads, port, mut old) = opened(&fake);
    let key = PortKey { backend: transit_midi_io::BackendId::Fake, name: port.name.clone(), ordinal: port.ordinal, id: port.id.clone() };
    old.tick();
    old.native.worker.refuse_buttons(true);
    old.native.configure_sync(transport(&port, true));
    until(|| {
        old.tick();
        old.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.len() == 1)
    });
    old.tick();
    let old_instance = old.native.out.sync_instance();
    let (old_revision, _) = old.native.out.sync_status().guard.unwrap();
    let view = old.native.guard_view();
    assert!(view.unresolved && route(&view, &keys) == "blocked", "unacknowledged before the replacement: {view:?}");
    // The audio reopen: the replacement Player adopts the MIDI side with a fresh output worker.
    let carried = old.hand_over();
    let mut new = Fixture::on(Session::default(), fake.io(), ingress::IDLE, EngineEpoch(EPOCH.0 + 1), |fresh| Native::adopt(fresh, carried));
    new.native.configure_sync(transport(&port, true));
    until(|| {
        new.tick();
        new.native.out.sync_status().guard.is_some_and(|(_, sending)| sending.len() == 1)
    });
    new.tick();
    let new_instance = new.native.out.sync_instance();
    let (new_revision, _) = new.native.out.sync_status().guard.unwrap();
    assert_ne!(new_instance, old_instance, "a fresh worker");
    assert_eq!(new_revision, old_revision, "the new worker numbers its request as the retired one did");
    let view = new.native.guard_view();
    assert!(view.unresolved && route(&view, &keys) == "blocked", "the affected input survives the replacement: {view:?}");
    assert_eq!(new.native.sync_status().ports[0].status, Status::GuardPending);
    // The retired worker's acknowledgment, delivered late: refused, settles nothing.
    assert!(!new.native.out.sync_guard(old_instance, old_revision, GuardUpdate::Acknowledged { revision: 9, cutoffs: Vec::new() }));
    for _ in 0..3 {
        new.tick();
    }
    let status = new.native.sync_status();
    assert_eq!(status.ports[0].status, Status::GuardPending, "no port activated by another worker's acknowledgment");
    let view = new.native.guard_view();
    assert!(view.unresolved && route(&view, &keys) == "blocked", "no route moved: {view:?}");
    assert!(fake.sent(&key).is_empty(), "nothing sent before the new worker's own acknowledgment");
    // The new worker's own acknowledgment ends it.
    new.native.worker.refuse_buttons(false);
    until(|| {
        new.tick();
        !new.native.guard_view().unresolved
    });
    assert_eq!(new.native.sync_guard, Some((new_instance, new_revision)), "acknowledged for the new worker");
    assert_eq!(route(&new.native.guard_view(), &keys), "suspended");
    until(|| {
        new.tick();
        new.native.sync_status().ports.first().is_some_and(|p| p.status == Status::Stopped)
    });
    new.finish();
}
