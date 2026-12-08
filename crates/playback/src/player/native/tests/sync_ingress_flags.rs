//! Which configuration judges a transport message on its way to control (ADR 0043 amendment
//! 2026-12-07 (2), item 3, rules 2, 6 and 10; section 2's transport buttons): whether a port's
//! buttons are enabled is control's flag, read by the input callback and the ingress worker for
//! every message, so a Start sent once a port is reported as followed (or its buttons switched on)
//! reaches control even while the worker's queued configuration is refused or not yet applied;
//! and a cutoff control takes covers a port whose open reply it has not consumed yet. The ingress
//! worker's scan is held with its test hook to open each window deterministically. Fake backend
//! only.
use super::*;
use crate::player::MidiGuardSource;
use transit_model::midi_sync::SyncPort;

fn source(key: &PortKey, generation: u64) -> Option<MidiGuardSource> {
    let port = SyncPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() };
    Some(MidiGuardSource { port, generation })
}

/// Two inputs, opened (the Monitor keeps them open whatever their buttons), buttons configured.
fn opened(fake: &Fake) -> (PortKey, PortKey, Fixture) {
    let a = fake.add_input("Drum A");
    let b = fake.add_input("Drum B");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default());
    f.native.set_monitor(true, false);
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 2
    });
    f.tick();
    (a, b, f)
}

/// Buttons off for `key`.
fn off(key: &PortKey) -> transit_model::TransportProfiles {
    let mut off = transit_model::TransportProfiles::default();
    off.entry(key.name.clone()).or_default().transport_buttons = false;
    off
}

/// Two whole ingress passes with no control-side service between them.
fn scanned(f: &Fixture) {
    for _ in 0..2 {
        f.native.worker.hold_scan(true);
        until(|| f.native.worker.scan_held());
        f.native.worker.hold_scan(false);
    }
}

/// The ingress worker held before its transport scan, after it took its queued updates.
fn hold(f: &Fixture) {
    f.native.worker.hold_scan(true);
    until(|| f.native.worker.scan_held());
}

/// `byte`, delivered once by `key`, reaches control (waited for; a message consumed on the way
/// never arrives and the wait fails). Returns everything `key` sent that control took meanwhile.
fn once(f: &mut Fixture, fake: &Fake, key: &PortKey, byte: u8) -> Vec<ButtonEvent> {
    assert!(fake.input_port(key).unwrap().deliver(0, &[byte]));
    let mut got = Vec::new();
    until(|| {
        f.tick();
        got.extend(f.native.take_buttons().1.into_iter().filter(|e| e.device == key.name));
        got.iter().any(|e| e.raw.message() == [byte])
    });
    got
}

/// Item 1 of the round: the followed port's Transport buttons are switched off (applied), then on
/// while the ingress worker's configuration queue refuses every update. Control's flag is what the
/// callback and the worker read, so the port is followed at once and a single Start it sends
/// reaches control: the view never reports a source whose Start the worker would consume.
#[test]
fn a_refused_enabling_configuration_never_reports_a_followed_source_that_drops_its_start() {
    let fake = Fake::default();
    let (a, _b, mut f) = opened(&fake);
    f.native.configure_buttons(off(&a));
    f.native.sync_buttons();
    f.native.configure_sync_source(source(&a, 1));
    until(|| {
        f.tick();
        let view = f.native.guard_view();
        !view.unresolved && view.source_opening.is_some()
    });
    scanned(&f);
    f.native.worker.refuse_buttons(true);
    f.native.configure_buttons(Default::default());
    f.native.sync_buttons();
    f.tick();
    let view = f.native.guard_view();
    assert!(view.source_opening.is_some(), "buttons on: followed {view:?}");
    let got = once(&mut f, &fake, &a, 0xfa);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(Some(got[0].generation), view.source_opening.map(|(opening, _)| opening));
    f.native.worker.refuse_buttons(false);
    f.finish();
}

/// The source's buttons switched on while the worker holds a pass that took its updates before the
/// switch: the source is followed at once, and a Start it sends before that pass scans reaches
/// control once.
#[test]
fn a_source_switched_on_during_a_stale_ingress_pass_forwards_its_next_start() {
    let fake = Fake::default();
    let (a, _b, mut f) = opened(&fake);
    f.native.configure_buttons(off(&a));
    f.native.sync_buttons();
    f.native.configure_sync_source(source(&a, 1));
    until(|| {
        f.tick();
        let view = f.native.guard_view();
        !view.unresolved && view.source_opening.is_some()
    });
    scanned(&f);
    hold(&f);
    f.native.configure_buttons(Default::default());
    f.native.sync_buttons();
    f.tick();
    let view = f.native.guard_view();
    assert!(view.source_opening.is_some(), "followed at once: {view:?}");
    assert!(fake.input_port(&a).unwrap().deliver(0, &[0xfa]));
    f.native.worker.hold_scan(false);
    let mut got = Vec::new();
    until(|| {
        f.tick();
        got.extend(f.native.take_buttons().1);
        !got.is_empty()
    });
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((Some(got[0].generation), got[0].raw.message()), (view.source_opening.map(|(id, _)| id), &[0xfa][..]));
    f.finish();
}

/// Item 5 of the round, the button path: a port that is not the source has its Transport buttons
/// switched on while the worker holds a pass that took its updates before the switch; the Start
/// it sends then is not consumed by that pass.
#[test]
fn a_button_port_switched_on_during_a_stale_ingress_pass_forwards_its_next_start() {
    let fake = Fake::default();
    let (_a, b, mut f) = opened(&fake);
    f.native.configure_buttons(off(&b));
    f.native.sync_buttons();
    f.tick();
    scanned(&f);
    hold(&f);
    f.native.configure_buttons(Default::default());
    f.native.sync_buttons();
    assert!(fake.input_port(&b).unwrap().deliver(0, &[0xfa]));
    f.native.worker.hold_scan(false);
    let mut got = Vec::new();
    until(|| {
        f.tick();
        got.extend(f.native.take_buttons().1.into_iter().filter(|e| e.device == b.name));
        !got.is_empty()
    });
    assert_eq!(got.iter().map(|e| e.raw.message().to_vec()).collect::<Vec<_>>(), [vec![0xfa]]);
    f.finish();
}

/// Item 6 of the round: a port attached while no button configuration names it yet (control
/// queues none after the attachment here; in the app the next frame's configuration follows, and
/// the worker applies it at a later pass): the Stop it sends in that window reaches control.
#[test]
fn a_port_attached_before_any_configuration_names_it_forwards_its_stop() {
    let fake = Fake::default();
    let (_a, _b, mut f) = opened(&fake);
    let late = fake.add_input("Drum C");
    until(|| {
        f.tick();
        f.native.status().open_input_ports.contains(&late)
    });
    scanned(&f);
    let got = once(&mut f, &fake, &late, 0xfc);
    assert_eq!(got.iter().map(|e| e.raw.message().to_vec()).collect::<Vec<_>>(), [vec![0xfc]]);
    f.finish();
}

/// Item 3 of the round: a retained-Player reset (control's cutoff on every input) while an input's
/// open is physically complete but its reply not yet consumed: the Start that port offered before
/// the reset never reaches control once the reply attaches it; a fresh message does.
#[test]
fn a_reset_cuts_off_an_input_whose_open_reply_control_has_not_consumed() {
    let fake = Fake::default();
    let key = fake.add_input("Keys");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default());
    f.native.set_monitor(true, false);
    let stall = Arc::clone(&f.native.io.as_ref().unwrap().stall);
    stall.store(true, Ordering::Release);
    until(|| {
        f.tick();
        !f.native.inputs.is_empty()
    });
    assert!(f.native.inputs[0].attached.is_none(), "the open is in flight");
    stall.store(false, Ordering::Release);
    until(|| fake.input_opens(&key) == 1);
    let port = fake.input_port(&key).unwrap();
    assert!(port.deliver(0, &[0xfa]), "open on the device thread: the old session's Start");
    assert!(f.native.inputs[0].attached.is_none(), "its reply not consumed yet");
    f.native.cancel_buttons();
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.inputs[0].attached.is_some()
    });
    let got = once(&mut f, &fake, &key, 0xfb);
    assert!(got.iter().all(|e| e.raw.message() == [0xfb]), "the Start offered before the reset never: {got:?}");
    f.finish();
}
