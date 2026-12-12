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
    f.settle_out_guard();
    f.native.configure_buttons(Default::default());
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

/// ADR 0043 section 5 (installment 1d): the hosted sender's first guard request (revision 0,
/// nothing sending) is published by the output thread on its own schedule, and control settles it
/// at its next service as the guard's authority. Published only after a direct guard update (the
/// output thread starved under load), it replaces that update: a new acknowledged revision with
/// nothing sending, so the sending device is no longer suppressed and the test's next update is the
/// third. A test that writes the guard directly settles the sender's first request first.
#[test]
fn the_senders_first_request_published_after_a_direct_update_replaces_it() {
    let fake = Fake::default();
    let _keys = fake.add_input("Keys");
    let mut f = Fixture::out_held(Session::default(), fake.io());
    f.native.configure_buttons(Default::default());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 1
    });
    let sending = MidiOutPort { backend: "fake".into(), name: "Keys".into(), ..Default::default() };
    assert!(matches!(f.native.update_guard(vec![sending.clone()]), GuardUpdate::Acknowledged { revision: 1, .. }));
    f.tick();
    assert_eq!(f.native.guard_view().settled, 0, "the output thread is held: no request read yet");
    assert_eq!(f.native.guard_sending(), vec![sending.clone()], "nothing published: the direct update stands");
    f.native.out.stall(false);
    until(|| {
        f.tick();
        f.native.guard_view().settled >= 1
    });
    assert_eq!(f.native.guard_sending(), Vec::<MidiOutPort>::new(), "the sender's first request replaced the direct update");
    let update = f.native.update_guard(vec![sending]);
    assert!(matches!(update, GuardUpdate::Acknowledged { revision: 3, .. }), "the unchanged update is not the second: {update:?}");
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
    f.settle_out_guard();
    f.native.configure_buttons(Default::default());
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

/// ADR 0043 section 5 (installment 1c part 2), with the transport sender: while its port's guard
/// update is pending (the worker refused it) the sender sends nothing, and the device stays
/// suppressed on the control side while its input boundary still offers transport. A button event
/// queued in that window must not be admitted once Transport is switched off again: the
/// deactivation's guard update takes its cutoffs first. A fresh event after it is admitted.
#[test]
fn a_pending_sender_sends_nothing_and_its_deactivation_cuts_off_what_was_queued_meanwhile() {
    use crate::player::applied::{AppliedEvent, AppliedKind, LossWatch};
    use crate::player::midi_out::sync::{Outcome, PortConfig, Sender, Status};
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let pads = fake.add_input("Pads");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.settle_out_guard();
    f.native.configure_buttons(Default::default());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 2
    });
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfa]));
        assert!(fake.input_port(&pads).unwrap().deliver(0, &[0xfa]));
        f.native.sync_buttons();
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys") && got.iter().any(|e| e.device == "Pads")
    });

    // Transport on for the Keys output; the worker refuses the guard update: pending.
    let mut sender = Sender::new(1, 8);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    let on = PortConfig { transport: true, ..PortConfig::default() };
    sender.configure(port, on);
    let request = sender.guard_request();
    let keys_out = MidiOutPort { backend: "fake".into(), name: "Keys".into(), ..Default::default() };
    f.native.worker.refuse_buttons(true);
    let update = f.native.update_guard(request.sending.iter().map(|_| keys_out.clone()).collect());
    assert_eq!(update, GuardUpdate::Pending(GuardPending::Refused));
    sender.guard_settled(request.revision, &update);
    assert_eq!(sender.status(port, 0), Status::GuardPending);
    sender.bind(1, LossWatch::detached(1));
    let start = AppliedEvent {
        runtime: 1,
        publication: 0,
        action: None,
        kind: AppliedKind::Start,
        epoch: 1,
        position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 },
        playing: true,
        output_frame: 48_000,
        host_ns: Some(2_000_000_000),
        frame_fs: 0,
        span_frames: 0,
        sample_rate: 48_000,
        device_rate: 48_000,
        speed: 1000,
        looped: None,
        plan: transit_mix::PlanGeneration::EMPTY,
        compensation: 0,
        settled: true,
    };
    sender.observe(&start, &std::sync::Arc::new(transit_time::TempoMap::default()), transit_mix::PlanGeneration::EMPTY, 1_000_000_000);
    let mut sends = 0;
    sender.dispatch(3_000_000_000, &mut |_| {
        sends += 1;
        Outcome::Sent
    });
    assert_eq!(sends, 0, "a pending guard update prevents the first send");

    // A Start from Keys is offered while it is suppressed and stays queued (nothing takes it yet).
    assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfa]), "the boundary still offers transport");

    // Transport off again; this guard update is accepted, its cutoffs taken first.
    sender.configure(port, PortConfig { transport: false, ..on });
    let request = sender.guard_request();
    assert!(request.sending.is_empty());
    f.native.worker.refuse_buttons(false);
    let update = f.native.update_guard(Vec::new());
    assert!(matches!(update, GuardUpdate::Acknowledged { .. }), "{update:?}");
    sender.guard_settled(request.revision, &update);
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &[0xfb]));
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys")
    });
    let keys_events: Vec<_> = got.iter().filter(|e| e.device == "Keys").map(|e| e.raw.bytes[0]).collect();
    assert!(keys_events.iter().all(|&b| b == 0xfb), "the Start queued while suppressed was cut off: {keys_events:x?}");
    f.finish();
}

/// Issue 733 (loop-start hunt): a step sequencer that receives transit's Transport answers each
/// start and stop with an MMC echo of its own (all-call Play `F0 7F 7F 06 02 F7`, Pause
/// `F0 7F 7F 06 09 F7`). Before the guard update that echo reaches the button path like any MMC
/// command; once the update naming that device is acknowledged, neither echo is admitted from it,
/// while another device's MMC still is. (The button path decodes all-call MMC Play as Play, so an
/// unguarded echo would act on the transport.)
#[test]
fn the_sending_devices_mmc_echo_is_suppressed_by_the_acknowledged_guard() {
    const PLAY: [u8; 6] = [0xf0, 0x7f, 0x7f, 0x06, 0x02, 0xf7];
    const PAUSE: [u8; 6] = [0xf0, 0x7f, 0x7f, 0x06, 0x09, 0xf7];
    let fake = Fake::default();
    let keys = fake.add_input("Keys");
    let pads = fake.add_input("Pads");
    let mut f = Fixture::new(Session::default(), fake.io());
    f.settle_out_guard();
    f.native.configure_buttons(Default::default());
    until(|| {
        f.native.sync_buttons();
        f.tick();
        f.native.status().open_inputs == 2
    });
    let mut got = Vec::new();
    until(|| {
        assert!(fake.input_port(&keys).unwrap().deliver(0, &PLAY));
        f.native.sync_buttons();
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Keys")
    });
    assert!(got.iter().any(|e| e.device == "Keys" && e.raw.message() == PLAY), "unguarded, the echo reaches the button path: {got:?}");
    let sending = MidiOutPort { backend: "fake".into(), name: "Keys".into(), ..Default::default() };
    assert!(matches!(f.native.update_guard(vec![sending]), GuardUpdate::Acknowledged { .. }));
    let mut got = Vec::new();
    until(|| {
        // The suppressed device's port may already be closed (nothing else wants it open).
        let _ = fake.input_port(&keys).unwrap().deliver(0, &PLAY);
        let _ = fake.input_port(&keys).unwrap().deliver(0, &PAUSE);
        assert!(fake.input_port(&pads).unwrap().deliver(0, &PLAY));
        f.native.sync_buttons();
        f.tick();
        got.extend(f.native.take_buttons().1);
        got.iter().any(|e| e.device == "Pads")
    });
    assert!(got.iter().all(|e| e.device == "Pads"), "the sending device's MMC echo is suppressed: {got:?}");
    f.finish();
}
