#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::plan_bridge;
use crate::player::monitor;
use transit_midi_io::{InputConfig, fake::Fake};
use transit_mix::{DeviceGeneration, PlanLimits, RenderTarget, SlotGen};
use transit_model::TrackId;
use transit_rt::testing::measure;

#[test]
fn monitor_sysex_capture_reaches_unrouted_monitor_with_loss_counts_and_no_ingress_allocations() {
    let (control, _plans) = bridge();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (hub, tap, _out) = monitor::Hub::new();
    hub.set_enabled(true);
    send.send(Update::Monitor(tap)).ok().unwrap();
    let fake = Fake::default();
    let key = fake.add_input("SysEx capture");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 3,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    worker.step();
    let port = fake.input_port(&key).unwrap();
    let mut bytes = [9; 100];
    bytes[0] = 0xF0;
    bytes[99] = 0xF7;
    for _ in 0..65 {
        port.deliver(0, &bytes);
    }
    let (_, stats) = measure(|| worker.step());
    assert!(stats.is_zero(), "{stats:?}");
    let mut events = Vec::new();
    hub.drain(&mut events, 100);
    let payloads = hub.take_sysex();
    assert_eq!(events.len(), 64);
    assert_eq!(payloads.len(), 64);
    for (event, payload) in events.iter().zip(&payloads) {
        assert_eq!((event.port, event.sysex_len, event.sysex_id), (3, 100, payload.id));
        assert_eq!(payload.bytes, bytes[..64]);
    }
    assert_eq!(hub.dropped(), (1, 0));
    assert_eq!(hub.sysex_truncated(), 65);
    worker.step();
    assert_eq!(hub.dropped(), (1, 0), "counts are accumulated once");
    assert_eq!(hub.sysex_truncated(), 65);
    hub.set_enabled(false);
    port.deliver(0, &[0xF0, 1, 0xF7]);
    worker.step();
    hub.set_enabled(true);
    worker.step();
    events.clear();
    hub.drain(&mut events, 100);
    assert!(events.is_empty(), "closed-window captures are discarded");
}

/// E73: on a port opened while the monitor is on, a SysEx sent once the port's routes are
/// acknowledged is captured. The hook delivers it the moment the worker publishes `applied`, as a
/// thread that waited for the acknowledgment and was scheduled before the rest of the step can.
#[test]
fn sysex_sent_once_the_routes_are_acknowledged_reaches_the_monitor() {
    let (control, _plans) = bridge();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (hub, tap, _out) = monitor::Hub::new();
    hub.set_enabled(true);
    send.send(Update::Monitor(tap)).ok().unwrap();
    let fake = Fake::default();
    let key = fake.add_input("Acknowledged");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 3,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    let applied = Arc::new(AtomicBool::new(false));
    send.send(Update::Routes { id: 3, routes: Vec::new(), applied: Arc::clone(&applied) }).ok().unwrap();
    let port = fake.input_port(&key).unwrap();
    worker.after_routes_applied = Some(Box::new(move || assert!(port.deliver(0, &[0xF0, 1, 2, 3, 0xF7]))));
    worker.step();
    assert!(applied.load(Ordering::Acquire));
    worker.step();
    let mut events = Vec::new();
    hub.drain(&mut events, 100);
    assert!(events.iter().any(|e| e.status == 0xF0 && e.sysex_len == 5), "the SysEx was not captured: {events:?}");
}

/// E73: a port attached while the monitor is off, the monitor switched on, then the port's routes
/// acknowledged in a later step: a SysEx sent once the acknowledgment is stored is captured.
#[test]
fn sysex_sent_once_the_routes_are_acknowledged_reaches_a_monitor_switched_on_between_the_attach_and_the_routes() {
    let (control, _plans) = bridge();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (hub, tap, _out) = monitor::Hub::new();
    send.send(Update::Monitor(tap)).ok().unwrap();
    let fake = Fake::default();
    let key = fake.add_input("Switched on later");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 3,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    worker.step();
    hub.set_enabled(true);
    let applied = Arc::new(AtomicBool::new(false));
    send.send(Update::Routes { id: 3, routes: Vec::new(), applied: Arc::clone(&applied) }).ok().unwrap();
    let port = fake.input_port(&key).unwrap();
    worker.after_routes_applied = Some(Box::new(move || assert!(port.deliver(0, &[0xF0, 1, 2, 3, 0xF7]))));
    worker.step();
    assert!(applied.load(Ordering::Acquire));
    worker.step();
    let mut events = Vec::new();
    hub.drain(&mut events, 100);
    assert!(events.iter().any(|e| e.status == 0xF0 && e.sysex_len == 5), "the SysEx was not captured: {events:?}");
}

fn monitored(enabled: bool) -> (monitor::Hub, Pump, Fake, transit_midi_io::PortKey, impl Sized) {
    monitored_with(enabled, InputConfig::default())
}

fn monitored_with(enabled: bool, config: InputConfig) -> (monitor::Hub, Pump, Fake, transit_midi_io::PortKey, impl Sized) {
    let (control, _plans) = bridge();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (hub, tap, _out) = monitor::Hub::new();
    hub.set_enabled(enabled);
    send.send(Update::Monitor(tap)).ok().unwrap();
    let fake = Fake::default();
    let key = fake.add_input("Zero cost");
    let (handle, consumer) = fake.io().open_input(&key, config).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 3,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    worker.step();
    (hub, worker, fake, key, (handle, send))
}

#[test]
fn monitor_off_costs_the_worker_and_the_callback_nothing() {
    let (hub, mut worker, fake, key, _keep) = monitored(false);
    let port = fake.input_port(&key).unwrap();
    let mut bytes = [9; 100];
    bytes[0] = 0xF0;
    bytes[99] = 0xF7;
    for _ in 0..70 {
        port.deliver(0, &bytes);
    }
    port.deliver_at(0, 5_000_000_000, &[0xFE]);
    worker.step();
    let input = &mut worker.inputs[0];
    assert!(input.consumer.pop_sysex().is_none(), "no capture push while off");
    let counters = input.consumer.counters();
    assert_eq!((counters.sysex_capture_dropped, counters.sysex_truncated), (0, 0));
    assert_eq!(counters.sysex_dropped, 70, "main's per-message counter still runs");
    assert!(counters.filtered > 0);
    assert_eq!(counters.sensing_host_ns, 5_000_000_000, "the ring records the filtered FE's stamp");
    assert_eq!(input.mon.sensing, 0, "Mon::watch must not run while the monitor is off");
    assert_eq!(hub.dropped(), (0, 0));
    // On: the capture appears.
    hub.set_enabled(true);
    worker.step();
    port.deliver(0, &[0xF0, 1, 0xF7]);
    worker.step();
    assert_eq!(worker.inputs[0].mon.sensing, 5_000_000_000, "the FE seen while off is published with its own stamp");
    assert!(hub.input_rate(3, 6_000_000_000).1, "1 s after its arrival");
    assert!(!hub.input_rate(3, 8_000_000_000).1, "3 s after its arrival, whenever the worker looked");
    let mut events = Vec::new();
    hub.drain(&mut events, 100);
    assert_eq!(events.len(), 1);
    assert_eq!(hub.take_sysex().len(), 1);
}

#[test]
fn monitor_turned_on_mid_stream_starts_from_clean_baselines() {
    let (hub, mut worker, fake, key, _keep) = monitored(true);
    let port = fake.input_port(&key).unwrap();
    let mut bytes = [9; 100];
    bytes[0] = 0xF0;
    bytes[99] = 0xF7;
    hub.set_enabled(false);
    // The callback has not seen the switch yet: it captures and overflows.
    for _ in 0..70 {
        port.deliver(0, &bytes);
    }
    worker.step();
    hub.set_enabled(true);
    worker.step();
    let mut events = Vec::new();
    hub.drain(&mut events, 100);
    assert!(events.is_empty(), "stale captures are discarded");
    assert!(hub.take_sysex().is_empty());
    assert_eq!((hub.dropped(), hub.sysex_truncated()), ((0, 0), 0));
    port.deliver(0, &bytes);
    worker.step();
    hub.drain(&mut events, 100);
    assert_eq!(events.len(), 1);
    assert_eq!(hub.sysex_truncated(), 1);
}

/// A filtered Active Sensing reads by its own arrival stamp, not by when the worker noticed the
/// filtered count: every stamp and readout here is injected, none reads a clock (#170, E59).
#[test]
fn filtered_active_sensing_is_judged_by_its_arrival_stamp() {
    let (hub, mut worker, fake, key, _keep) = monitored(true);
    let port = fake.input_port(&key).unwrap();
    assert!(!hub.input_rate(3, 10_000_000_000).1, "no FE yet");
    let read_at = 10_000_000_000;
    assert!(port.deliver_at(0, read_at - 1_000_000_000, &[0xFE]));
    worker.step();
    assert!(hub.input_rate(3, read_at).1, "stamped 1 s before the readout");
    let read_at = 20_000_000_000;
    assert!(port.deliver_at(0, read_at - 3_000_000_000, &[0xFE]));
    worker.step();
    assert_eq!(worker.inputs[0].consumer.counters().filtered, 2);
    assert!(!hub.input_rate(3, read_at).1, "stamped 3 s before the readout");
}

/// An Active Sensing passed into the ring (`pass_active_sensing`) is published with its event
/// stamp by the tap, and the filtered stamp stays unset.
#[test]
fn passed_active_sensing_is_judged_by_its_event_stamp() {
    let (hub, mut worker, fake, key, _keep) = monitored_with(true, InputConfig { pass_active_sensing: true, ..InputConfig::default() });
    let port = fake.input_port(&key).unwrap();
    let read_at = 10_000_000_000;
    assert!(port.deliver_at(0, read_at - 1_000_000_000, &[0xFE]));
    worker.step();
    let counters = worker.inputs[0].consumer.counters();
    assert_eq!((counters.filtered, counters.sensing_host_ns), (0, 0));
    assert!(hub.input_rate(3, read_at).1, "stamped 1 s before the readout");
    assert!(!hub.input_rate(3, read_at + 2_000_000_000).1, "3 s after its stamp");
}

/// ADR 0043 amendment 2026-12-10 (2), installment 3a: every attached port's Clock reaches the clock
/// follower through the sync lane whether or not the monitor is open; the worker's step allocates
/// nothing for it; the readout shows the tempo and the lock at the fourth beat, and Waiting with the
/// last measured tempo once more than a beat has passed. Every stamp and reading time is given.
#[test]
fn the_clock_follower_reads_every_port_with_the_monitor_closed_and_allocates_nothing() {
    let (hub, mut worker, fake, key, _keep) = monitored(false);
    let port = fake.input_port(&key).unwrap();
    let period = 20_833_333;
    let start = 2_000_000_000;
    for n in 0..60 {
        assert!(port.deliver_at(0, start + n * period, &[0xF8]));
    }
    let (_, stats) = measure(|| worker.step());
    assert!(stats.is_zero(), "{stats:?}");
    for n in 60..120 {
        assert!(port.deliver_at(0, start + n * period, &[0xF8]));
    }
    worker.step();
    let last = start + 119 * period;
    let clock = hub.input_rate(3, last).0.expect("a readout");
    assert_eq!((clock.lock, clock.bpm, clock.measuring), (crate::player::follow::Lock::Locked, Some(120.0), false));
    let lost = hub.input_rate(3, last + 600_000_000).0.unwrap();
    assert_eq!((lost.lock, lost.bpm), (crate::player::follow::Lock::Waiting, Some(120.0)), "clock lost while stopped: Waiting, last measured");
    let mut events = Vec::new();
    hub.drain(&mut events, 1000);
    assert!(events.is_empty(), "the monitor is closed: no events");
}

pub(super) fn route() -> Route {
    Route {
        engine: EngineEpoch(1),
        target: (TrackId(7), transit_mix::INSTRUMENT_SLOT, SlotGen::VACANT),
        channels: u16::MAX,
        lookahead: 128,
        deliver: true,
        echo: false,
        self_echo: false,
    }
}
pub(super) fn bridge() -> (plan_bridge::Control, plan_bridge::Audio) {
    plan_bridge::pair(
        RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 },
        PlanLimits::default(),
    )
}
pub(super) fn pump(lane: action_lane::Control<Packet, ActionResult>) -> (SyncSender<Update>, Pump) {
    let (send, receive) = mpsc::sync_channel(sources::PORTS);
    let (tap, _) = rtrb::RingBuffer::new(TAP_CAPACITY);
    (
        send,
        Pump {
            transport_out: transport::pair().0,
            lane: Some(lane),
            receive,
            inputs: Vec::with_capacity(sources::PORTS),
            cursor: 0,
            shared: Arc::default(),
            echo: None,
            tap,
            monitor: None,
            maps: None,
            map_out: rtrb::RingBuffer::new(MAP_CAPACITY).0,
            resumed: 0,
            follow: None,
            follow_writer: None,
            follow_display: Readout::default().writer().expect("a new readout has no writer yet"),
            between_check_and_push: None,
            after_routes_applied: None,
        },
    )
}
fn input(consumer: InputConsumer, permit: sources::Permit) -> Update {
    Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: vec![(permit, route())],
    }))
}

#[test]
fn step_tap_delivers_controls_and_notes_in_order_without_worker_heap_work() {
    let (control, _) = bridge();
    let (lane, _) = action_lane::pair_with_result(&control);
    let (_, mut worker) = pump(lane);
    let (tap, mut received) = rtrb::RingBuffer::new(TAP_CAPACITY);
    worker.tap = tap;
    let (_, heap) = measure(|| {
        worker.tap(Message::Control { cc: 64, value: 127 });
        worker.tap(Message::NoteOn { key: 21, velocity: 100, id: NoteId::NONE });
        worker.tap(Message::NoteOff { key: 21, velocity: 64, id: NoteId::NONE });
        worker.tap(Message::Control { cc: 65, value: 127 });
        worker.tap(Message::Control { cc: 64, value: 0 });
    });
    assert!(heap.is_zero(), "tap producer must not allocate or free: {heap:?}");
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Control { cc: 64, value: 127 });
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Note(PlayedNote { pitch: 21, velocity: 100, on: true }));
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Note(PlayedNote { pitch: 21, velocity: 0, on: false }));
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Control { cc: 65, value: 127 });
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Control { cc: 64, value: 0 });
    assert!(received.pop().is_err());
}

#[test]
fn step_tap_overflow_suppresses_writes_until_the_ui_resets() {
    let (control, _) = bridge();
    let (lane, _) = action_lane::pair_with_result(&control);
    let (_, mut worker) = pump(lane);
    let (tap, mut received) = rtrb::RingBuffer::new(1);
    worker.tap = tap;
    worker.tap(Message::Control { cc: 64, value: 127 });
    worker.tap(Message::Control { cc: 64, value: 0 });
    assert!(worker.shared.tap_lost.load(Ordering::Acquire));
    received.pop().unwrap();
    worker.tap(Message::Control { cc: 65, value: 127 });
    assert!(received.pop().is_err(), "suppress events while the incomplete batch is being discarded");
    worker.shared.tap_lost.store(false, Ordering::Release);
    worker.tap(Message::Control { cc: 65, value: 0 });
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Control { cc: 65, value: 0 });
}

#[test]
fn step_tap_sees_a_pedal_up_the_lane_sheds_under_zero_credits() {
    let (control, _plans) = bridge();
    let (mut registry, _sources) = sources::pair(&control).unwrap();
    let token = registry.register(4).unwrap();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (tap, mut received) = rtrb::RingBuffer::new(1024);
    worker.tap = tap;
    let fake = Fake::default();
    let key = fake.add_input("Pedal");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig { capacity: 1024, ..Default::default() }).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    let port = fake.input_port(&key).unwrap();
    port.deliver(0, &[0xb0, 64, 127]);
    worker.step();
    assert_eq!(received.pop().unwrap().0, PlayedMidi::Control { cc: 64, value: 127 }, "pedal-down is admitted");
    for _ in 0..300 {
        port.deliver(0, &[0x90, 60, 100]);
    }
    worker.step();
    worker.step();
    for _ in 0..32 {
        port.deliver(0, &[0x80, 60, 0]);
    }
    worker.step();
    assert_eq!(worker.lane.as_ref().unwrap().note_credits(), 0);
    let shed = worker.shared.shed.load(Ordering::Relaxed);
    port.deliver(0, &[0xb0, 64, 0]);
    worker.step();
    assert_eq!(worker.shared.shed.load(Ordering::Relaxed), shed + 1, "the lane shed the pedal-up");
    let mut last = None;
    while let Ok(message) = received.pop() {
        last = Some(message.0);
    }
    assert_eq!(last, Some(PlayedMidi::Control { cc: 64, value: 0 }), "the step tap still sees the pedal-up");
}

#[test]
fn a_shed_release_invalidating_the_permit_sends_the_step_editor_a_reset() {
    let (control, _plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let token = registry.register(4).unwrap();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (tap, mut received) = rtrb::RingBuffer::new(1024);
    worker.tap = tap;
    let fake = Fake::default();
    let key = fake.add_input("Pedal");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig { capacity: 1024, ..Default::default() }).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    let port = fake.input_port(&key).unwrap();
    port.deliver(0, &[0xb0, 64, 127]);
    for _ in 0..300 {
        port.deliver(0, &[0x90, 60, 100]);
    }
    worker.step();
    worker.step();
    for _ in 0..33 {
        port.deliver(0, &[0x80, 60, 0]);
    }
    worker.step();
    assert!(!sources.permits(4, token.generation()), "the 33rd release was shed and revoked the route");
    assert!(worker.shared.tap_lost.load(Ordering::Acquire), "the step editor must be told to reset");
    port.deliver(0, &[0xb0, 64, 0]);
    worker.step();
    assert!(worker.shared.tap_lost.load(Ordering::Acquire));
    while received.pop().is_ok() {}
}

#[test]
fn approximate_audio_receipts_are_counted_without_refusing_or_revoking_releases() {
    let (control, mut plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let token = registry.register(4).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Unmapped");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    fake.input_port(&key).unwrap().deliver(0, &[0x90, 60, 100, 0x80, 60, 0]);
    worker.step();
    audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |_, _| ActionResult::MidiBufferedApproximate);
    worker.step();
    assert_eq!(worker.shared.approximate.load(Ordering::Relaxed), 2);
    assert_eq!(worker.shared.refused.load(Ordering::Relaxed), 0);
    assert!(sources.permits(4, token.generation()));
    assert_eq!(worker.lane.as_ref().unwrap().note_credits(), action_lane::NOTE_CAPACITY);
}

#[test]
fn channel_messages_decode_without_losing_channel_or_release_semantics() {
    for channel in 0..16 {
        let raw = |status, a, b, len| InputEvent { bytes: [status | channel, a, b], len, ..Default::default() };
        for (status, a, b, len, expected) in [
            (0x80, 60, 64, 3, Message::NoteOff { key: 60, velocity: 64, id: NoteId::NONE }),
            (0x90, 60, 0, 3, Message::NoteOff { key: 60, velocity: 0, id: NoteId::NONE }),
            (0x90, 60, 1, 3, Message::NoteOn { key: 60, velocity: 1, id: NoteId::NONE }),
            (0xa0, 60, 85, 3, Message::PolyPressure { key: 60, value: 85, id: NoteId::NONE }),
            (0xb0, 64, 0, 3, Message::Control { cc: 64, value: 0 }),
            (0xc0, 9, 0, 2, Message::Program { program: 9 }),
            (0xd0, 85, 0, 2, Message::ChannelPressure { value: 85 }),
            (0xe0, 127, 127, 3, Message::PitchBend { value: 16383 }),
        ] {
            assert_eq!(decode(raw(status, a, b, len)), Some((channel, expected)));
        }
        for event in [raw(0x90, 60, 128, 3), raw(0x90, 128, 64, 3), raw(0x90, 60, 64, 2), raw(0xc0, 5, 0, 3), raw(0xf0, 0, 0, 1)] {
            assert_eq!(decode(event), None);
        }
    }
}

#[test]
fn fake_backend_preserves_raw_time_and_sequence_through_the_real_action_lane() {
    let (control, mut plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let token = registry.register(4).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Keys");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let port = fake.input_port(&key).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    port.deliver(123_000, &[0x95, 60, 100, 0x95, 60, 0]);
    worker.step();
    let mut packets = [None; 2];
    let mut index = 0;
    let (_, heap) = measure(|| {
        audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |event, _| {
            let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected recovery") };
            assert!(sources.permits_sequence(payload.source.port, payload.source.generation, payload.raw.seq));
            packets[index] = Some(payload);
            index += 1;
            ActionResult::Event(EventOutcome::Queued)
        });
    });
    assert!(heap.is_zero(), "{heap:?}");
    let (on, off) = (packets[0].unwrap(), packets[1].unwrap());
    assert_eq!((on.source.port, on.source.channel, on.source.generation), (4, 5, token.generation()));
    assert_eq!((on.raw.seq, off.raw.seq), (0, 1));
    assert_eq!((on.raw.backend_time_us, off.raw.backend_time_us), (123_000, 123_000));
    assert_eq!(on.raw.host_arrival_ns, off.raw.host_arrival_ns);
    assert!(matches!(off.message, Message::NoteOff { .. }));
    assert_eq!(on.lookahead, 128);
    worker.step();
    assert_eq!(worker.lane.as_ref().unwrap().note_credits(), 256);
}

#[test]
fn release_reserve_and_generation_recovery_survive_a_stalled_audio_consumer() {
    let (control, mut plans) = bridge();
    let (mut registry, mut sources) = sources::pair(&control).unwrap();
    let token = registry.register(4).unwrap();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Flood");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig { capacity: 1024, ..Default::default() }).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    let port = fake.input_port(&key).unwrap();
    for _ in 0..300 {
        port.deliver(0, &[0x90, 60, 100]);
    }
    worker.step();
    worker.step();
    assert_eq!(worker.lane.as_ref().unwrap().note_credits(), 32, "ordinary messages cannot consume the release reserve");
    for _ in 0..32 {
        port.deliver(0, &[0x80, 60, 0]);
    }
    worker.step();
    assert_eq!(worker.lane.as_ref().unwrap().note_credits(), 0);
    assert!(sources.permits(4, token.generation()));
    port.deliver(0, &[0xb0, 64, 0]);
    worker.step();
    assert!(!sources.permits(4, token.generation()));
    let mut released = None;
    let (_, heap) = measure(|| {
        sources.service(&mut action_lane::callback_scope(), &mut plans, &mut |port, generation, _| {
            released = Some((port, generation));
            Ok(())
        });
    });
    assert!(heap.is_zero());
    assert_eq!(released, Some((4, token.generation())));
}

#[test]
fn raw_overflow_and_disconnect_revoke_without_a_ui_poll() {
    for disconnect in [false, true] {
        let (control, _plans) = bridge();
        let (mut registry, audio_sources) = sources::pair(&control).unwrap();
        let token = registry.register(2).unwrap();
        let (lane, _audio) = action_lane::pair_with_result(&control);
        let (send, mut worker) = pump(lane);
        let fake = Fake::default();
        let key = fake.add_input("Unplug");
        let io = fake.io();
        let (_handle, consumer) = io.open_input(&key, InputConfig { capacity: 1, release_reserve: 0, ..Default::default() }).unwrap();
        send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
        worker.step();
        if disconnect {
            let mut watcher = io.watcher().unwrap();
            fake.remove_input(&key);
            watcher.poll().unwrap();
        } else {
            let port = fake.input_port(&key).unwrap();
            port.deliver(0, &[0x90, 60, 100]);
            port.deliver(0, &[0x80, 60, 0]);
        }
        worker.step();
        assert!(!audio_sources.permits(2, token.generation()));
        assert!(worker.inputs.is_empty());
    }
}

#[test]
fn shared_note_budget_is_not_renewed_for_ingress_or_scratch_chunks() {
    let (control, mut plans) = bridge();
    let (mut registry, _sources) = sources::pair(&control).unwrap();
    let token = registry.register(0).unwrap();
    let (lane, mut midi_audio) = action_lane::pair_with_result(&control);
    let (mut ui, mut ui_audio) = action_lane::pair_with_result::<(), ()>(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Busy");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    for _ in 0..64 {
        fake.input_port(&key).unwrap().deliver(0, &[0x90, 60, 100]);
        ui.send_note((), NoteKind::On).unwrap();
    }
    worker.step();
    let mut budget = action_lane::callback_scope();
    let mut count = 0;
    let (_, heap) = measure(|| {
        for _ in 0..8 {
            midi_audio.service(&mut budget, &mut plans, &mut |_, _| {
                count += 1;
                ActionResult::Event(EventOutcome::Queued)
            });
            ui_audio.service(&mut budget, &mut plans, &mut |_, _| count += 1);
        }
    });
    assert!(heap.is_zero());
    assert_eq!(count, 32);
}

#[test]
fn stop_cutoff_rejects_already_drained_raw_events_and_preserves_later_input() {
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 };
    let (mut owner, mut ports) =
        RuntimeControl::<(), ()>::new(Arc::new(transit_model::Session::default()), None, target, PlanLimits::default()).unwrap();
    let token = owner.register_source(3).unwrap();
    let (lane, mut audio) = owner.midi_lane().unwrap();
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Stop race");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let permit = owner.source_permit(token).unwrap();
    let main_port = Port { permit: permit.clone(), boundary: consumer.boundary() };
    send.send(input(consumer, permit)).ok().unwrap();
    let backend = fake.input_port(&key).unwrap();
    backend.deliver(1_000, &[0x80, 60, 0]);
    worker.step(); // already drained from the raw queue, not dispatched to audio
    main_port.cancel_before_stop(&mut owner).unwrap();
    owner.stop().unwrap();
    backend.deliver(2_000, &[0x90, 64, 100]);
    worker.step();
    let mut seen = [None; 2];
    let mut index = 0;
    audio.service(&mut action_lane::callback_scope(), &mut ports.plans, &mut |event, _| {
        let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected recovery") };
        let admitted = ports.sources.permits_sequence(payload.source.port, payload.source.generation, payload.raw.seq);
        seen[index] = Some((payload.raw.seq, admitted));
        index += 1;
        ActionResult::Event(if admitted { EventOutcome::Queued } else { EventOutcome::RevokedSource })
    });
    assert_eq!(seen, [Some((0, false)), Some((1, true))]);
    worker.step(); // intentional cancellation of an old release must not close the port
    assert!(main_port.admitted(), "Stop cancels old raw offers without revoking future live input");
}

#[test]
fn a_refused_release_closes_only_its_source_generation() {
    let (control, mut plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let token = registry.register(1).unwrap();
    let other = registry.register(2).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Refused release");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    fake.input_port(&key).unwrap().deliver(0, &[0x80, 60, 0]);
    worker.step();
    audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |_, _| ActionResult::Event(EventOutcome::StaleBinding));
    worker.step();
    assert!(!sources.permits(1, token.generation()));
    assert!(sources.permits(2, other.generation()));
}

#[test]
fn a_refused_pedal_up_receipt_invalidating_the_permit_sends_the_step_editor_a_reset() {
    let (control, mut plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let token = registry.register(1).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (tap, mut received) = rtrb::RingBuffer::new(16);
    worker.tap = tap;
    let fake = Fake::default();
    let key = fake.add_input("Refused pedal");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    let port = fake.input_port(&key).unwrap();
    port.deliver(0, &[0xb0, 64, 127]);
    port.deliver(0, &[0xb0, 64, 0]);
    worker.step();
    assert!(!worker.shared.tap_lost.load(Ordering::Acquire));
    audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |_, _| ActionResult::Event(EventOutcome::StaleBinding));
    worker.step();
    assert!(!sources.permits(1, token.generation()));
    assert!(worker.shared.tap_lost.load(Ordering::Acquire), "the step editor must be told to reset");
    while received.pop().is_ok() {}
}

#[test]
fn destroying_a_delayed_worker_cannot_close_a_reopened_port() {
    let (control, mut plans) = bridge();
    let (mut registry, mut sources) = sources::pair(&control).unwrap();
    let old = registry.register(5).unwrap();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Reopen");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(input(consumer, registry.permit(old).unwrap())).ok().unwrap();
    worker.step();
    let revoke = registry.revoke(old).unwrap();
    sources.service(&mut action_lane::callback_scope(), &mut plans, &mut |_, _, _| Ok(()));
    registry.release(revoke).unwrap();
    let new = registry.register(5).unwrap();
    assert_ne!(old.generation(), new.generation());
    drop(worker); // its stale permit closes only old.generation()
    assert!(registry.admits(new));
    assert!(sources.permits(5, new.generation()));
}

#[test]
fn native_worker_ingests_and_shutdown_invalidates_while_main_does_not_service() {
    let (control, mut plans) = bridge();
    let (mut registry, audio_sources) = sources::pair(&control).unwrap();
    let token = registry.register(0).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let mut worker = Worker::start(lane).unwrap();
    let fake = Fake::default();
    let key = fake.add_input("Thread");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let _port = worker.attach(consumer, registry.permit(token).unwrap(), route()).unwrap();
    fake.input_port(&key).unwrap().deliver(55_000, &[0x90, 60, 100]);
    let mut observed = None;
    transit_rt::testing::stall::until("the worker thread publishing the packet", || {
        audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |event, _| {
            if let action_lane::Event::Action { payload, .. } = event {
                observed = Some(payload);
            }
            ActionResult::Event(EventOutcome::Queued)
        });
        observed.is_some()
    });
    assert_eq!(observed.unwrap().raw.backend_time_us, 55_000);
    drop(worker);
    assert!(!audio_sources.permits(0, token.generation()), "shutdown closes admission synchronously without joining");
}

#[test]
fn one_raw_consumer_fans_out_with_independent_channels_and_identical_timestamps() {
    let (control, mut plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let first = registry.register(0).unwrap();
    let second = registry.register(1).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Fanout");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let a = route();
    let b = Route { target: (TrackId(8), transit_mix::INSTRUMENT_SLOT, SlotGen::VACANT), channels: 1 << 1, ..a };
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: vec![(registry.permit(first).unwrap(), a), (registry.permit(second).unwrap(), b)],
    })))
    .ok()
    .unwrap();
    fake.input_port(&key).unwrap().deliver(77_000, &[0x90, 60, 100, 0x91, 61, 100, 0x92, 62, 100]);
    worker.step();
    let mut packets = [None; 4];
    let mut count = 0;
    let (_, heap) = measure(|| {
        audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |event, _| {
            let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected recovery") };
            assert!(sources.permits_sequence(payload.source.port, payload.source.generation, payload.raw.seq));
            packets[count] = Some(payload);
            count += 1;
            ActionResult::MidiBuffered
        });
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert_eq!(count, 4);
    let packets = packets.map(Option::unwrap);
    assert_eq!(
        packets.map(|p| (p.target.0, p.source.port, p.source.channel, p.raw.seq)),
        [(TrackId(7), 0, 0, 0), (TrackId(7), 0, 1, 1), (TrackId(8), 1, 1, 1), (TrackId(7), 0, 2, 2),]
    );
    assert_eq!(packets[1].raw, packets[2].raw);
    assert!(packets.iter().all(|packet| packet.raw.backend_time_us == 77_000));
    worker.step();
    assert_eq!(worker.lane.as_ref().unwrap().note_credits(), action_lane::NOTE_CAPACITY);
}

#[test]
fn reconfiguration_retires_only_removed_routes_and_new_routes_skip_old_raw_offers() {
    let (control, mut plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let removed = registry.register(0).unwrap();
    let retained = registry.register(1).unwrap();
    let replacement = registry.register(2).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Reconfigure pending raw input");
    let (handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let target = route();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: vec![(registry.permit(removed).unwrap(), target), (registry.permit(retained).unwrap(), target)],
    })))
    .ok()
    .unwrap();
    worker.step();
    let port = fake.input_port(&key).unwrap();
    port.deliver(1_000, &[0x80, 60, 0]); // offered before the new route, still in the raw ring
    registry.cancel_before(replacement, handle.boundary().cutoff()).unwrap();
    let next_target = Route { target: (TrackId(9), transit_mix::INSTRUMENT_SLOT, SlotGen::VACANT), ..target };
    let applied = Arc::new(AtomicBool::new(false));
    send.send(Update::Routes {
        id: 1,
        routes: vec![(registry.permit(retained).unwrap(), target), (registry.permit(replacement).unwrap(), next_target)],
        applied: Arc::clone(&applied),
    })
    .ok()
    .unwrap();
    assert!(!applied.load(Ordering::Acquire), "enqueuing a route is not applying it");
    port.deliver(2_000, &[0x90, 64, 100]);
    worker.step();
    assert!(applied.load(Ordering::Acquire));
    assert!(!sources.permits(removed.port(), removed.generation()));
    assert!(sources.permits(retained.port(), retained.generation()));
    assert!(sources.permits(replacement.port(), replacement.generation()));
    let mut observed = Vec::new();
    audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |event, _| {
        let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected recovery") };
        observed.push((payload.target.0, payload.source.port, payload.raw.seq));
        ActionResult::MidiBuffered
    });
    assert_eq!(observed, [(TrackId(7), 1, 0), (TrackId(7), 1, 1), (TrackId(9), 2, 1)]);
    worker.step();
    assert!(registry.admits(retained));
    assert!(registry.admits(replacement));
    assert_eq!(handle.boundary().cutoff(), 2);
}

#[test]
fn pending_initial_route_preserves_post_boundary_input_until_acknowledged() {
    let (control, mut plans) = bridge();
    let (mut registry, _sources) = sources::pair(&control).unwrap();
    let token = registry.register(0).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Initial route pending");
    let (handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    worker.step();
    let port = fake.input_port(&key).unwrap();
    port.deliver(1_000, &[0x90, 60, 100]);
    registry.cancel_before(token, handle.boundary().cutoff()).unwrap();
    port.deliver(2_000, &[0x90, 64, 100]);
    worker.step(); // native input is attached, but its routing update has not arrived
    assert_eq!(worker.shared.offered.load(Ordering::Relaxed), 0, "pending routing must not discard post-cutoff input");
    let applied = Arc::new(AtomicBool::new(false));
    send.send(Update::Routes { id: 1, routes: vec![(registry.permit(token).unwrap(), route())], applied: Arc::clone(&applied) }).ok().unwrap();
    assert!(!applied.load(Ordering::Acquire));
    worker.step();
    assert!(applied.load(Ordering::Acquire));
    let mut observed = Vec::new();
    audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |event, _| {
        let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected recovery") };
        observed.push((payload.raw.seq, payload.raw.backend_time_us));
        ActionResult::MidiBuffered
    });
    assert_eq!(observed, [(1, 2_000)]);
    assert_eq!(worker.shared.cancelled.load(Ordering::Relaxed), 1);
}

#[test]
fn monitor_on_a_route_attached_later_keeps_its_backlog_and_the_monitor_sees_each_message_once() {
    let (control, mut plans) = bridge();
    let (mut registry, _sources) = sources::pair(&control).unwrap();
    let token = registry.register(0).unwrap();
    let (lane, mut audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (hub, tap_in, _tap_out) = monitor::Hub::new();
    hub.set_enabled(true);
    send.send(Update::Monitor(tap_in)).ok().unwrap();
    let fake = Fake::default();
    let key = fake.add_input("Monitored, route pending");
    let (handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    worker.step();
    let port = fake.input_port(&key).unwrap();
    port.deliver(1_000, &[0x90, 60, 100]);
    registry.cancel_before(token, handle.boundary().cutoff()).unwrap();
    port.deliver(2_000, &[0x90, 64, 100]);
    worker.step(); // no admitting route: the monitor peeks, nothing is popped
    worker.step();
    let seen = |hub: &monitor::Hub| {
        let mut events = Vec::new();
        hub.drain(&mut events, 100);
        events.iter().map(|e| e.data1).collect::<Vec<_>>()
    };
    assert_eq!(seen(&hub), [60, 64], "each message once, though two steps peeked at it");
    assert_eq!(worker.shared.offered.load(Ordering::Relaxed), 0);
    let applied = Arc::new(AtomicBool::new(false));
    send.send(Update::Routes { id: 1, routes: vec![(registry.permit(token).unwrap(), route())], applied: Arc::clone(&applied) }).ok().unwrap();
    worker.step();
    assert!(applied.load(Ordering::Acquire));
    let mut observed = Vec::new();
    audio.service(&mut action_lane::callback_scope(), &mut plans, &mut |event, _| {
        let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected recovery") };
        observed.push((payload.raw.seq, payload.raw.backend_time_us));
        ActionResult::MidiBuffered
    });
    assert_eq!(observed, [(1, 2_000)], "the post-boundary message is delivered to the late route");
    assert!(seen(&hub).is_empty(), "popping it did not show it again");
}

#[test]
fn monitor_on_a_port_without_an_admitting_route_is_trimmed_past_512_pending() {
    let (control, _plans) = bridge();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let (hub, tap_in, _tap_out) = monitor::Hub::new();
    hub.set_enabled(true);
    send.send(Update::Monitor(tap_in)).ok().unwrap();
    let fake = Fake::default();
    let key = fake.add_input("Unrouted flood");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: Vec::new(),
    })))
    .ok()
    .unwrap();
    worker.step();
    let port = fake.input_port(&key).unwrap();
    for n in 0..600u64 {
        port.deliver(n, &[0xB0, 1, (n % 100) as u8]);
    }
    worker.step();
    assert_eq!(worker.inputs[0].consumer.len(), MONITOR_TRIM / 2);
    let mut events = Vec::new();
    hub.drain(&mut events, 1000);
    assert_eq!(events.len(), 600, "everything trimmed had already been shown");
}

#[test]
fn a_preempted_echo_push_after_a_revocation_is_dropped_by_route_generation() {
    // #69 item 2 through the real ingress worker: the hook runs between the route check and the
    // echo push, where the revocation and its release land.
    use crate::device_clock::HostOrigin;
    use std::sync::Mutex;
    use transit_model::{MidiOutChannel, MidiOutPort};
    let (control, _plans) = bridge();
    let (mut registry, _sources) = sources::pair(&control).unwrap();
    let token = registry.register(2).unwrap();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let out_fake = Fake::default();
    let out_key = out_fake.add_output("Synth OUT");
    let (mut out, _playback, echo) = super::super::midi_out::Out::new();
    out.start(out_fake.io(), HostOrigin::default()).unwrap();
    out.configure(vec![super::super::midi_out::Destination {
        track: TrackId(7),
        port: MidiOutPort { backend: out_key.backend.as_str().into(), name: out_key.name.clone(), ordinal: out_key.ordinal, id: out_key.id.clone() },
        channel: MidiOutChannel::AsRecorded,
        offset_ns: 0,
        echo: true,
        silent: false,
        device: false,
    }]);
    transit_rt::testing::stall::until("the output thread connecting the destination", || {
        out.status().tracks.iter().all(|t| t.state == super::super::midi_out::DestinationState::Connected) && !out.status().tracks.is_empty()
    });
    worker.echo = Some(echo);
    // A note held by the live route before the revocation (untagged).
    assert!(worker.echo.as_mut().unwrap().push(super::super::midi_out::OutEvent {
        kind: super::super::midi_out::Kind::Message,
        track: 7,
        at_ns: 0,
        bytes: [0x90, 61, 100],
        len: 3,
        delay_ns: 0,
    }));
    transit_rt::testing::stall::until("the output thread sending the held note", || !out_fake.sent(&out_key).is_empty());
    let out = Arc::new(Mutex::new(out));
    let revoker = Arc::clone(&out);
    let observer = out_fake.clone();
    let observed = out_key.clone();
    worker.between_check_and_push = Some(Box::new(move || {
        revoker.lock().unwrap().release_echo(TrackId(7));
        // The preemption lasts until the output thread has ended the held note.
        transit_rt::testing::stall::until("the output thread processing the release", || observer.sent(&observed).len() >= 2);
    }));

    let fake = Fake::default();
    let key = fake.add_input("Keys");
    let (_handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let echoing = Route { echo: true, ..route() };
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: 1,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes: vec![(registry.permit(token).unwrap(), echoing)],
    })))
    .ok()
    .unwrap();
    fake.input_port(&key).unwrap().deliver(1_000, &[0x90, 60, 100]);
    worker.step();

    transit_rt::testing::stall::until("the output thread dropping the stale note-on", || out.lock().unwrap().status().stale_echo > 0);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(out_fake.sent(&out_key), [vec![0x90, 61, 100], vec![0x80, 61, 64]], "no note-on after the release");
}

/// A pump with one admitting route and a pedal held down, plus what the tests revoke it with.
fn pedal_held()
-> (Pump, SyncSender<Update>, sources::Control, sources::Token, Fake, transit_midi_io::PortKey, (impl Sized, impl Sized, transit_midi_io::MidiIo)) {
    let (control, _plans) = bridge();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let token = registry.register(4).unwrap();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let fake = Fake::default();
    let key = fake.add_input("Pedal");
    let io = fake.io();
    let (_handle, consumer) = io.open_input(&key, InputConfig::default()).unwrap();
    send.send(input(consumer, registry.permit(token).unwrap())).ok().unwrap();
    fake.input_port(&key).unwrap().deliver(0, &[0xb0, 64, 127]);
    worker.step();
    assert!(!worker.shared.tap_lost.load(Ordering::Acquire), "a pedal held is not a loss");
    (worker, send, registry, token, fake, key, (sources, _handle, io))
}

fn reset_sent(worker: &Pump) -> bool {
    worker.shared.tap_lost.load(Ordering::Acquire)
}

#[test]
fn a_port_removed_with_the_pedal_held_resets_step_entry() {
    let (mut worker, _send, _registry, _token, fake, key, keep) = pedal_held();
    let mut watcher = keep.2.watcher().unwrap();
    fake.remove_input(&key);
    watcher.poll().unwrap();
    worker.step();
    assert!(worker.inputs.is_empty());
    assert!(reset_sent(&worker));
}

#[test]
fn a_storm_mute_with_the_pedal_held_resets_step_entry() {
    let (mut worker, _send, _registry, _token, _fake, _key, _keep) = pedal_held();
    // What the detector does when it trips: mute the port and invalidate its routes.
    let input = &worker.inputs[0];
    input.guard.muted.store(true, Ordering::Release);
    for (permit, _) in &input.routes {
        permit.invalidate();
    }
    worker.step();
    assert!(reset_sent(&worker));
}

#[test]
fn a_disarm_rebuild_with_no_routes_resets_and_a_muted_rebuild_resets() {
    for muted in [false, true] {
        let (mut worker, send, registry, token, _fake, _key, _keep) = pedal_held();
        let routes = if muted {
            worker.inputs[0].guard.muted.store(true, Ordering::Release);
            vec![(registry.permit(token).unwrap(), route())]
        } else {
            Vec::new() // disarm: the track no longer listens to this port
        };
        send.send(Update::Routes { id: 1, routes, applied: Arc::new(AtomicBool::new(false)) }).ok().unwrap();
        worker.step();
        assert!(reset_sent(&worker), "muted: {muted}");
    }
}

#[test]
fn a_main_side_permit_invalidation_with_the_pedal_held_resets_step_entry() {
    let (mut worker, _send, registry, token, _fake, _key, _keep) = pedal_held();
    registry.permit(token).unwrap().invalidate();
    worker.step();
    assert!(reset_sent(&worker));
}

#[test]
fn a_channel_filter_change_through_main_resets_but_an_identical_rebuild_does_not() {
    let (mut worker, send, mut registry, token, _fake, _key, _keep) = pedal_held();
    for _ in 0..2 {
        send.send(Update::Routes { id: 1, routes: vec![(registry.permit(token).unwrap(), route())], applied: Arc::new(AtomicBool::new(false)) })
            .ok()
            .unwrap();
        worker.step();
        assert!(!reset_sent(&worker), "the same routes are not a revocation");
    }
    // What Main does for a new channel filter: the old permit is invalidated first, then a new token
    // for the port carries the narrowed route.
    registry.permit(token).unwrap().invalidate();
    let fresh = registry.register(5).unwrap();
    let narrowed = Route { channels: 1, ..route() };
    send.send(Update::Routes { id: 1, routes: vec![(registry.permit(fresh).unwrap(), narrowed)], applied: Arc::new(AtomicBool::new(false)) })
        .ok()
        .unwrap();
    worker.step();
    assert!(reset_sent(&worker));
}

#[test]
fn the_step_tap_stamps_each_event_when_the_worker_saw_it_not_when_the_ui_drains() {
    let (control, _) = bridge();
    let (lane, _) = action_lane::pair_with_result(&control);
    let (_, mut worker) = pump(lane);
    let (tap, mut received) = rtrb::RingBuffer::new(TAP_CAPACITY);
    worker.tap = tap;
    let before = std::time::Instant::now();
    worker.tap(Message::Control { cc: 64, value: 127 });
    let after = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(50));
    let (message, at) = received.pop().unwrap();
    assert_eq!(message, PlayedMidi::Control { cc: 64, value: 127 });
    assert!(at >= before && at <= after, "stamped at the push, 50 ms before this drain");
}

/// The display's readout has one writer and it stays with the worker's pass: a follower handed
/// over publishes its state through it, the follower that replaces it does too, and with no
/// follower the worker empties the readout. Nobody else can take the writer meanwhile.
#[test]
fn every_follower_publishes_through_the_workers_one_writer_and_none_empties_the_readout() {
    let (control, _plans) = bridge();
    let (lane, _audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = pump(lane);
    let readout = Readout::default();
    worker.follow_display = readout.writer().unwrap();
    let follower = |generation| {
        let config = FollowConfig { input: 3, generation, provisional_ns_per_tick: None };
        Update::Follow(Some(Box::new(FollowSource::new(config))))
    };
    let generation = |readout: &Readout| readout.read().state().map(|s| s.generation);
    assert_eq!(readout.read(), FollowRead::NothingFollowed, "before any follower");
    send.send(follower(1)).ok().unwrap();
    worker.step();
    assert_eq!(generation(&readout), Some(1), "a new follower's first pass publishes its opened state");
    send.send(follower(2)).ok().unwrap();
    worker.step();
    assert_eq!(generation(&readout), Some(2), "the follower that replaced it publishes through the same writer");
    assert!(readout.writer().is_none(), "the writer is still the worker's");
    send.send(Update::Follow(None)).ok().unwrap();
    worker.step();
    assert_eq!(readout.read(), FollowRead::NothingFollowed, "no follower: the worker emptied the readout");
    assert!(readout.writer().is_none(), "the writer is still the worker's");
}

/// A started worker's thread has the readout's writer before control can ask for it, and control
/// reads that nothing is followed until a source is handed over.
#[test]
fn a_started_worker_has_its_readouts_only_writer() {
    let worker = Worker::start_unbound(Duration::from_millis(1)).unwrap();
    assert!(worker.follow.writer().is_none(), "control could take a second writer");
    assert_eq!(worker.followed(), FollowRead::NothingFollowed);
}
