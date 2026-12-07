//! ADR 0043 section 5 (installment 1c): the acknowledged guard-and-cutoff update on the native layer
//! and the fake backend. Before it, the device's own Start arrives; once acknowledged, the sending
//! device's buttons are suppressed, another device's are not, and nothing offered before the update
//! is admitted.
use super::*;
use transit_model::MidiOutPort;

#[test]
fn an_acknowledged_guard_update_suppresses_the_sending_devices_buttons() {
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let pads = fake.add_input("Pads");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default(), Vec::new());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 2
    });
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfa]));
        f.native.sync_buttons();
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys")
    });
    // Offers still queued from before the update must not be admitted after it.
    assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfb]));
    let sending = MidiOutPort { backend: "fake".into(), name: "Keys".into(), ..Default::default() };
    let GuardUpdate::Acknowledged { revision, cutoffs } = f.native.update_guard(vec![sending.clone()]) else {
        panic!("the worker's queue accepted the configuration")
    };
    assert_eq!((revision, cutoffs.len()), (1, 2), "both openings were cut off first");
    let mut got = Vec::new();
    until(|| {
        // The suppressed device's port may already be closed (nothing else wants it open).
        let _ = fake.input_port(&keys).unwrap().deliver(0, &[0xfa]);
        assert!(fake.input_port(&pads).unwrap().deliver(0, &[0xfa]));
        f.native.sync_buttons();
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Pads")
    });
    assert!(got.iter().all(|e| e.device == "Pads"), "the sending device's buttons are suppressed: {got:?}");
    // An unchanged update is acknowledged again.
    assert!(matches!(f.native.update_guard(vec![sending]), GuardUpdate::Acknowledged { revision: 2, .. }));
    f.finish();
}

/// ADR 0043 section 5 (installment 1c part 2): a guard update the ingress worker refuses (injected,
/// not by saturating its queue) is never acknowledged: it stays pending, the worker's configuration
/// is not recorded as sent, and the control side fails closed, suppressing the requested sending
/// device's buttons anyway. The next accepted update is the first acknowledgment (revision 1).
#[test]
fn a_refused_guard_update_stays_pending_and_fails_closed() {
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let pads = fake.add_input("Pads");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.native.configure_buttons(Default::default(), Vec::new());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 2
    });
    // The worker holds the initial configuration: both devices' buttons arrive.
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfa]));
        assert!(fake.input_port(&pads).unwrap().deliver(0, &[0xfa]));
        f.native.sync_buttons();
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys") && got.iter().any(|e| e.device == "Pads")
    });
    let configured = f.native.buttons.sent.clone();
    let sending = MidiOutPort { backend: "fake".into(), name: "Keys".into(), ..Default::default() };
    f.native.worker.refuse_buttons(true);
    let refused = f.native.update_guard(vec![sending.clone()]);
    assert_eq!(refused, GuardUpdate::Pending(GuardPending::Refused), "a refused update is never acknowledged");
    assert_eq!(f.native.buttons.sent, configured, "the refused configuration is not recorded as the worker's");
    let mut got = Vec::new();
    until(|| {
        let _ = fake.input_port(&keys).unwrap().deliver(0, &[0xfa]);
        assert!(fake.input_port(&pads).unwrap().deliver(0, &[0xfa]));
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Pads")
    });
    assert!(got.iter().all(|e| e.device == "Pads"), "fails closed: the requested sending device is suppressed: {got:?}");
    // Refused again: still pending, still no acknowledgment counted.
    assert_eq!(f.native.update_guard(vec![sending.clone()]), GuardUpdate::Pending(GuardPending::Refused));
    f.native.worker.refuse_buttons(false);
    assert!(
        matches!(f.native.update_guard(vec![sending]), GuardUpdate::Acknowledged { revision: 1, .. }),
        "the first accepted update is the first acknowledgment"
    );
    assert_ne!(f.native.buttons.sent, configured, "accepted: the worker's configuration is recorded");
    f.finish();
}
