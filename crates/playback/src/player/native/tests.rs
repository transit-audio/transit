#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::player::monitor;
use crate::{action_lane, plan_bridge, player::AudioPorts};
use transit_midi_io::{BackendId, fake::Fake};
use transit_mix::{DeviceGeneration, PlanLimits, RenderTarget};
use transit_model::{ChannelFormat, Insert, Session, TrackId, TrackKind};

const EPOCH: EngineEpoch = EngineEpoch(41);

// Success always requires a published state, received packet, source acknowledgment, or the
// device owner's completion flag; the wall clock decides nothing on a healthy run, however starved.
// The shared stall bound is only a deadlock guard (minutes, not seconds: a fixed 10 s guard here
// failed a healthy run under heavy load, E49), and it names the waiting caller's line (E73).
#[track_caller]
fn until(ready: impl FnMut() -> bool) {
    transit_rt::testing::stall::until("the native MIDI worker reaching the required state", ready);
}

fn track(session: &mut Session, selection: MidiInput) -> TrackId {
    let id = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = session.track_mut(id).unwrap();
    track.instrument = Some(Insert::new("macro_oscillator"));
    track.mixer.record_arm = true;
    track.midi_input = selection;
    id
}

fn selected(key: &PortKey, channel: Option<u8>) -> MidiInput {
    MidiInput {
        port: MidiPort::Device { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() },
        channel,
    }
}

struct Fixture {
    native: Native,
    owner: Owner,
    ports: AudioPorts<Command, ActionResult>,
    midi: action_lane::Audio<ingress::Packet, ActionResult>,
    epoch: EngineEpoch,
}

impl Fixture {
    fn new(session: Session, io: MidiIo) -> Self {
        Self::with_idle(session, io, ingress::IDLE)
    }

    /// A fixture whose worker parks for `idle` between wakes: far above any bound, only a wake on
    /// data can make it pop in time.
    fn with_idle(session: Session, io: MidiIo, idle: Duration) -> Self {
        Self::on(session, io, idle, EPOCH, |native| native)
    }

    /// A fixture of engine `epoch` whose enabled, not yet serviced Native goes through `install`
    /// first (a replacement Player adopting the MIDI side of the one it replaced, #760).
    fn on(session: Session, io: MidiIo, idle: Duration, epoch: EngineEpoch, install: impl FnOnce(Native) -> Native) -> Self {
        Self::starting(session, io, idle, epoch, false, install)
    }

    /// A fixture whose output thread is held from its start, before it publishes anything (its
    /// hosted sender's first guard request included), until the test lets it go
    /// (`native.out.stall(false)`).
    fn out_held(session: Session, io: MidiIo) -> Self {
        Self::starting(session, io, ingress::IDLE, EPOCH, true, |native| native)
    }

    fn starting(session: Session, io: MidiIo, idle: Duration, epoch: EngineEpoch, hold_out: bool, install: impl FnOnce(Native) -> Native) -> Self {
        let target = RenderTarget { device: DeviceGeneration(epoch.0), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 };
        let (owner, ports) = Owner::new(Arc::new(session), None, target, PlanLimits::default()).unwrap();
        let (lane, midi) = owner.midi_lane().unwrap();
        let mut native = Native::new_with_idle(lane, HostOrigin::default(), idle).unwrap();
        if hold_out {
            native.out.stall(true);
        }
        native.enable(io);
        Self { native: install(native), owner, ports, midi, epoch }
    }

    /// The output thread's hosted sender publishes its first guard request (revision 0, nothing
    /// sending) on its own schedule, and control settles it at its next service as the guard's
    /// authority (ADR 0043 section 5, installment 1d). A test that writes the guard directly
    /// ([`Native::update_guard`]) waits here first: once that request is read and in force, it
    /// cannot replace the test's update later, however late the output thread runs under load.
    #[track_caller]
    fn settle_out_guard(&mut self) {
        until(|| {
            self.tick();
            self.native.guard_view().settled >= 1
        });
    }

    fn tick(&mut self) {
        self.owner.service();
        self.ports.plans.service(&mut plan_bridge::callback_scope(), true);
        self.owner.service();
        self.native.service(&mut self.owner, self.epoch, 0);
    }

    #[track_caller]
    fn ready(&mut self, open: usize, routes: usize) {
        until(|| {
            self.tick();
            let status = self.native.status();
            assert!(status.error.is_none(), "{status:?}");
            status.open_inputs == open && status.routes == routes
        });
    }

    #[track_caller]
    fn packets(&mut self, count: usize) -> Vec<ingress::Packet> {
        let mut packets = Vec::new();
        until(|| {
            self.midi.service(&mut action_lane::callback_scope(), &mut self.ports.plans, &mut |event, _| {
                let action_lane::Event::Action { payload, .. } = event else { panic!("unexpected MIDI recovery") };
                packets.push(payload);
                ActionResult::MidiBuffered
            });
            packets.len() >= count
        });
        assert_eq!(packets.len(), count);
        packets
    }

    fn release_sources(&mut self) -> Vec<(u16, u64)> {
        let mut released = Vec::new();
        for _ in 0..sources::PORTS {
            self.ports.sources.service(&mut action_lane::callback_scope(), &mut self.ports.plans, &mut |port, generation, _| {
                released.push((port, generation));
                Ok(())
            });
        }
        released
    }

    #[track_caller]
    fn finish(self) {
        let Self { native, owner, ports, midi, .. } = self;
        let finished = Arc::clone(&native.io.as_ref().unwrap().finished);
        drop(native);
        until(|| finished.load(Ordering::Acquire));
        drop(midi);
        owner.retire(ports);
    }
}

#[test]
fn one_physical_open_fans_out_and_route_edits_preserve_its_sequence() {
    let fake = Fake::default();
    let key = fake.add_input("Shared keys");
    let mut session = Session::default();
    let first = track(&mut session, MidiInput::default());
    let second = track(&mut session, selected(&key, None));
    let mut f = Fixture::new(session.clone(), fake.io());
    f.ready(1, 2);
    let input_id = f.native.inputs[0].id;
    let attached_id = f.native.inputs[0].attached.as_ref().unwrap().0;
    let boundary = f.native.inputs[0].attached.as_ref().unwrap().1.clone();
    let backend = fake.input_port(&key).unwrap();
    assert!(backend.deliver(10_000, &[0x90, 60, 100]));
    let packets = f.packets(2);
    assert_eq!(packets.iter().map(|p| p.target.0).collect::<Vec<_>>(), [first, second]);
    assert_eq!(packets[0].raw, packets[1].raw);
    assert_ne!(packets[0].source.port, packets[1].source.port);
    assert_eq!(boundary.cutoff(), 1);

    let old_second = f.native.inputs[0].routes[1].port.permit();
    session.track_mut(second).unwrap().midi_input.channel = Some(1);
    f.owner.update_session(Arc::new(session.clone())).unwrap();
    f.ready(1, 2);
    assert!(!old_second.admits(), "a changed channel must retire the old route");
    let changed = f.native.inputs[0].routes.iter().find(|binding| binding.route.target.0 == second).unwrap().port.permit();
    assert!(!changed.admits_sequence(0), "the new route must reject offers preceding its physical boundary");
    assert!(changed.admits_sequence(1));
    assert_eq!(f.native.inputs[0].id, input_id);
    assert_eq!(f.native.inputs[0].attached.as_ref().unwrap().0, attached_id);
    assert!(backend.deliver(20_000, &[0x91, 61, 100]));
    let packets = f.packets(2);
    assert!(packets.iter().all(|p| p.raw.seq == 1 && p.raw.backend_time_us == 20_000));
    assert_eq!(boundary.cutoff(), 2, "reopening resets the physical sequence and fails this oracle");

    session.track_mut(second).unwrap().midi_input.port = MidiPort::None;
    f.owner.update_session(Arc::new(session)).unwrap();
    f.ready(1, 1);
    assert_eq!(f.native.inputs[0].id, input_id);
    assert!(backend.deliver(30_000, &[0x92, 62, 100]));
    let packets = f.packets(1);
    assert_eq!((packets[0].target.0, packets[0].raw.seq), (first, 2));
    assert_eq!(f.native.next_id, 1);
    f.finish();
}

#[test]
fn selections_channels_monitoring_and_disabled_tracks_are_independent() {
    let fake = Fake::default();
    let a = fake.add_input("Keys A");
    let b = fake.add_input("Keys B");
    fake.add_output("Output only");
    let mut session = Session::default();
    let a_track = track(&mut session, selected(&a, Some(0)));
    let b_track = track(&mut session, selected(&b, Some(1)));
    let monitor = session.track_mut(b_track).unwrap();
    monitor.mixer.record_arm = false;
    monitor.mixer.input_monitor = true;
    track(&mut session, MidiInput { port: MidiPort::None, channel: None });
    track(&mut session, MidiInput { port: MidiPort::All, channel: Some(16) });
    let inactive = track(&mut session, MidiInput::default());
    session.track_mut(inactive).unwrap().inactive = true;
    let unarmed = track(&mut session, MidiInput::default());
    session.track_mut(unarmed).unwrap().mixer.record_arm = false;
    let mut f = Fixture::new(session, fake.io());
    f.ready(2, 2);
    assert_eq!(f.native.status().inputs.len(), 2);
    assert!(fake.input_port(&a).unwrap().deliver(1_000, &[0x90, 60, 100, 0x91, 61, 100]));
    assert!(fake.input_port(&b).unwrap().deliver(2_000, &[0x90, 62, 100, 0x91, 63, 100]));
    let mut packets = f.packets(2);
    packets.sort_by_key(|packet| packet.target.0);
    assert_eq!(packets.iter().map(|p| (p.target.0, p.source.channel, p.raw.seq)).collect::<Vec<_>>(), [(a_track, 0, 0), (b_track, 1, 1)]);
    until(|| f.native.status().counts.offered == 4 && f.native.status().counts.filtered == 2);
    assert_eq!(f.native.status().counts.admitted, 2);
    f.finish();
}

/// #62: an idle worker wakes on the input callback instead of polling on a park timeout, which
/// Windows rounds to the ~15.6 ms system tick. Proven by a handshake, not a latency ceiling (E49):
/// each event is delivered only once the worker is parked on an idle timeout far above the stall
/// bound, so only the input callback's wake can make it pop before the bound runs out. The
/// wake-on-data latency claim is the ignored `idle_wake_latency_median_is_far_below_the_timer_tick`.
#[test]
fn an_idle_ingress_worker_wakes_on_the_input_callback_not_on_a_timer() {
    idle_wake_ages();
}

/// The #62 latency claim, run by hand on a quiet machine (`cargo test -p transit-playback -- --ignored
/// idle_wake`): a median over 25 wakes stays far below the timer tick. It is a measurement of the
/// host, so it lives outside the gated unit tests (E49, #110).
#[test]
#[ignore = "hardware-timing measurement; run on a quiet machine"]
fn idle_wake_latency_median_is_far_below_the_timer_tick() {
    let (median, max) = idle_wake_ages();
    eprintln!("ingress wake latency: median {median:?}, max {max:?}");
    let bound = if cfg!(windows) { Duration::from_millis(2) } else { Duration::from_millis(5) };
    assert!(median < bound, "median wake latency {median:?} (max {max:?}); a timer poll would show ~15 ms on Windows");
}

/// The idle park timeout of the wake tests: far above the shared stall bound, so a worker that
/// waited on the timer instead of the input callback could not pop in time (E49, #110).
const WAKE_ONLY_IDLE: Duration = Duration::from_secs(24 * 60 * 60);

/// Waits until the worker is parked on its idle timeout: from then on only a wake (the input
/// callback's, or an attach) makes it run.
#[track_caller]
fn parked_idle(f: &Fixture) {
    until(|| f.native.worker.parked_idle());
}

fn idle_wake_ages() -> (Duration, Duration) {
    let fake = Fake::default();
    let key = fake.add_input("Wake keys");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut f = Fixture::with_idle(session, fake.io(), WAKE_ONLY_IDLE);
    f.ready(1, 1);
    let backend = fake.input_port(&key).unwrap();
    let mut ages = Vec::new();
    for n in 0..25u64 {
        // The worker has left its post-work stepping and parked idle: the handshake, not a sleep.
        parked_idle(&f);
        assert!(backend.deliver(n * 1_000, &[0x90, 60, 100]));
        until(|| f.native.status().counts.offered == n + 1);
        ages.push(f.native.status().counts.latency_last_ns);
        // Drain the lane so credits never run out.
        f.packets(1);
        f.tick();
    }
    ages.sort_unstable();
    let (median, max) = (Duration::from_nanos(ages[ages.len() / 2]), Duration::from_nanos(ages[ages.len() - 1]));
    assert_eq!(f.native.status().counts.latency_max_ns, ages[ages.len() - 1]);
    f.finish();
    (median, max)
}

#[test]
fn idle_worker_taps_step_pedal_and_learnable_actions_without_delaying_routes() {
    // Correctness (every round delivered the tap in order and left the routed packets alone) is
    // asserted in the rounds, each delivered to a worker parked idle (the wake handshake above).
    // The wake latency is a host measurement, kept in the ignored test below (E49, #110).
    step_tap_rounds();
}

/// The wake-on-data claim with the step tap active, run by hand on a quiet machine (E49, #110).
#[test]
#[ignore = "hardware-timing measurement; run on a quiet machine"]
fn step_tap_idle_wake_latency_median_is_far_below_the_timer_tick() {
    let median = step_tap_rounds();
    eprintln!("step tap idle wake latency median {median:?}");
    let bound = if cfg!(windows) { Duration::from_millis(2) } else { Duration::from_millis(5) };
    assert!(median < bound, "idle input must wake promptly with the tap active: {median:?}");
}

/// Delivers the step-control burst fifteen times to an idle worker, asserting the tap and the routed
/// packets each round; returns the median of the worker's own callback-to-pop ages.
fn step_tap_rounds() -> Duration {
    use crate::player::{PlayedMidi, PlayedNote};
    let fake = Fake::default();
    let key = fake.add_input("Step controls");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut f = Fixture::with_idle(session, fake.io(), WAKE_ONLY_IDLE);
    f.ready(1, 1);
    let backend = fake.input_port(&key).unwrap();
    let expected = vec![
        PlayedMidi::Control { cc: 64, value: 127 },
        PlayedMidi::Note(PlayedNote { pitch: 21, velocity: 100, on: true }),
        PlayedMidi::Note(PlayedNote { pitch: 21, velocity: 0, on: false }),
        PlayedMidi::Control { cc: 65, value: 127 },
        PlayedMidi::Control { cc: 64, value: 0 },
    ];
    let mut ages = Vec::new();
    for n in 0..15u64 {
        parked_idle(&f);
        assert!(backend.deliver(n * 1000, &[0xb0, 64, 127, 0x90, 21, 100, 0x80, 21, 0, 0xb0, 65, 127, 0xb0, 64, 0]));
        let mut received = Vec::new();
        until(|| {
            received.extend(f.native.take_midi());
            received.len() >= expected.len()
        });
        assert_eq!(received, expected);
        ages.push(f.native.status().counts.latency_last_ns);
        assert_eq!(f.packets(5).len(), 5, "the tap does not consume routed packets");
        f.tick();
    }
    ages.sort_unstable();
    let median = Duration::from_nanos(ages[ages.len() / 2]);
    f.finish();
    median
}

/// Drains the monitor until `ready` holds for what was collected.
#[track_caller]
fn monitored(
    f: &mut Fixture,
    mut ready: impl FnMut(&[monitor::MonitorEvent], &monitor::Report) -> bool,
) -> (Vec<monitor::MonitorEvent>, monitor::Report) {
    let mut events = Vec::new();
    let mut last = monitor::Report::default();
    until(|| {
        f.tick();
        last = f.native.take_monitor(&mut events, 1000);
        ready(&events, &last)
    });
    (events, last)
}

/// [`monitored`] reading at the injected host time `now` rather than the real clock, for tests that
/// stamp their own pulses.
#[track_caller]
fn monitored_at(
    f: &mut Fixture,
    now: u64,
    mut ready: impl FnMut(&[monitor::MonitorEvent], &monitor::Report) -> bool,
) -> (Vec<monitor::MonitorEvent>, monitor::Report) {
    let mut events = Vec::new();
    let mut last = monitor::Report::default();
    until(|| {
        f.tick();
        last = f.native.take_monitor_at(&mut events, 1000, now);
        ready(&events, &last)
    });
    (events, last)
}

fn port_id(report: &monitor::Report, name: &str) -> u16 {
    report.ports.iter().find(|p| p.dir == monitor::Dir::In && p.name == name).unwrap().id
}

#[test]
fn monitor_shows_an_unrouted_port_and_leaves_routing_alone() {
    let fake = Fake::default();
    let routed = fake.add_input("Routed keys");
    let unrouted = fake.add_input("Unrouted pads");
    let mut session = Session::default();
    track(&mut session, selected(&routed, Some(0)));
    let mut f = Fixture::new(session, fake.io());
    f.native.set_monitor(true, false);
    // Monitoring opens every present input; only the selected one has a route.
    f.ready(2, 1);
    assert!(fake.input_port(&unrouted).unwrap().deliver(1_000, &[0x99, 36, 90]));
    assert!(fake.input_port(&routed).unwrap().deliver(2_000, &[0x92, 40, 80]));
    assert!(fake.input_port(&routed).unwrap().deliver(3_000, &[0x90, 61, 70]));
    let (events, report) = monitored(&mut f, |events, _| events.len() >= 3);
    let (unrouted_id, routed_id) = (port_id(&report, "Unrouted pads"), port_id(&report, "Routed keys"));
    let has = |port: u16, status: u8, data1: u8| {
        events.iter().any(|e| e.dir == monitor::Dir::In && e.port == port && e.status == status && e.data1 == data1)
    };
    assert!(has(unrouted_id, 0x99, 36), "{events:?}");
    assert!(has(routed_id, 0x92, 40), "a message the route filters out is shown: {events:?}");
    assert!(has(routed_id, 0x90, 61), "{events:?}");
    assert_eq!(f.native.monitor_activity().0.count, 3, "every message of every open port is activity");
    assert_eq!(report.ports.iter().find(|p| p.name == "Routed keys").unwrap().tracks.len(), 1);
    assert!(report.ports.iter().find(|p| p.name == "Unrouted pads").unwrap().tracks.is_empty());
    // Only the channel-1 note reached the lane: routing is as without the monitor.
    assert_eq!(f.packets(1)[0].raw.bytes, [0x90, 61, 70]);
    assert_eq!(f.native.status().counts.admitted, 1);
    // With the monitor off the extra port closes again.
    f.native.set_monitor(false, false);
    f.ready(1, 1);
    f.finish();
}

#[test]
fn monitor_counts_clock_instead_of_listing_it_and_notes_realtime_and_sysex() {
    let fake = Fake::default();
    let key = fake.add_input("Transport keys");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session, fake.io());
    f.native.set_monitor(true, false);
    f.ready(1, 1);
    let backend = fake.input_port(&key).unwrap();
    // Eleven pulses stamped 20 ms apart (125 BPM at 24 ppqn), Start, Active Sensing, a SysEx and
    // Stop. The stamps are injected, never paced with sleeps, so a slow runner cannot skew them. They
    // are on the native player's host origin (audio-backend's), not midi-io's own default origin:
    // the two are fixed at separate first uses and can differ by seconds in a test process. Active
    // Sensing is stamped the same way (the ring records a filtered FE's own arrival, #170). The
    // readout is taken at the last stamp, so the freshness check never reads the real clock.
    assert!(backend.deliver(0, &[0xFA]));
    let base = HostOrigin::default().now_ns().unwrap();
    let read_at = base + 10 * 20_000_000;
    for n in 0..11 {
        assert!(backend.deliver_at(n, base + n * 20_000_000, &[0xF8]));
    }
    assert!(backend.deliver_at(0, read_at, &[0xFE]));
    assert!(backend.deliver(0, &[0xF0, 1, 2, 3, 0xF7]));
    assert!(backend.deliver(0, &[0xFC]));
    // The SysEx note is raised after the batch's messages, so wait for both ends. The worker reads
    // the filtered-sensing stamp once per step, before it drains the ring, so a step can show Stop
    // and the SysEx while the FE delivered ahead of them is published only in the next step: wait
    // for sensing too rather than assume it rode along (E59).
    let (events, report) = monitored_at(&mut f, read_at, |events, report| {
        events.iter().any(|e| e.status == 0xFC)
            && events.iter().any(|e| e.status == 0xF0)
            && report.ports.iter().any(|p| p.name == "Transport keys" && p.sensing)
    });
    let status: Vec<u8> = events.iter().map(|e| e.status).collect();
    assert!(!status.contains(&0xF8) && !status.contains(&0xFE), "{status:x?}");
    assert!(status.contains(&0xFA));
    let sysex = events.iter().find(|e| e.status == 0xF0).unwrap();
    assert_eq!(sysex.sysex_len, 5);
    let port = report.ports.iter().find(|p| p.name == "Transport keys").unwrap();
    // The clock follower's readout (ADR 0043 amendment 2026-12-10 (2), installment 3a): a valid fit
    // from the third pulse, shown from the control window's line while the display window is short.
    let clock = port.clock.expect("a readout from eleven pulses");
    assert_eq!((clock.lock, clock.bpm, clock.measuring), (crate::player::follow::Lock::Acquiring, Some(125.0), true), "{clock:?}");
    assert!(port.sensing, "{report:?}");
    // The header LED counts Start and Stop, not the eleven Clock pulses or Active Sensing.
    let (activity, name) = f.native.monitor_activity();
    assert_eq!((activity.count, activity.bytes[0], name.as_str()), (2, 0xFC, "Transport keys"));
    // The toggle lists the pulses.
    f.native.set_monitor(true, true);
    assert!(backend.deliver(0, &[0xF8]));
    monitored(&mut f, |events, _| events.iter().any(|e| e.status == 0xF8));
    f.finish();
}

#[test]
fn step_tap_overflow_resets_the_ui_then_accepts_new_input() {
    use crate::player::PlayedMidi;
    let fake = Fake::default();
    let key = fake.add_input("Step overflow");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session, fake.io());
    f.ready(1, 1);
    let backend = fake.input_port(&key).unwrap();
    for n in 0..6 {
        for i in 0..64 {
            assert!(backend.deliver(n * 64 + i, &[0xb0, 64, 127]));
        }
        f.packets(64);
        f.tick();
    }
    assert_eq!(f.native.take_midi(), vec![PlayedMidi::Reset]);
    assert!(backend.deliver(1000, &[0xb0, 64, 0]));
    let mut messages = Vec::new();
    until(|| {
        messages.extend(f.native.take_midi());
        !messages.is_empty()
    });
    assert_eq!(messages, vec![PlayedMidi::Control { cc: 64, value: 0 }]);
    f.packets(1);
    f.finish();
}

#[test]
fn native_stop_cutoff_covers_every_route_and_retains_future_input() {
    let fake = Fake::default();
    let key = fake.add_input("Stop boundary");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session, fake.io());
    f.ready(1, 2);
    let backend = fake.input_port(&key).unwrap();
    let permits: Vec<_> = f.native.inputs[0].routes.iter().map(|b| b.port.permit()).collect();
    backend.deliver(1_000, &[0x80, 60, 0]);
    until(|| f.native.status().counts.admitted == 2); // drained by ingress, stalled before audio
    f.native.cutoff(&mut f.owner).unwrap();
    f.owner.stop().unwrap();
    for permit in &permits {
        assert!(!permit.admits_sequence(0));
        assert!(permit.admits_sequence(1));
    }
    backend.deliver(2_000, &[0x90, 64, 100]);
    let packets = f.packets(4);
    for packet in &packets {
        assert_eq!(f.ports.sources.permits_sequence(packet.source.port, packet.source.generation, packet.raw.seq), packet.raw.seq == 1);
    }
    assert_eq!(packets.iter().filter(|p| p.raw.seq == 0).count(), 2);
    assert_eq!(packets.iter().filter(|p| p.raw.seq == 1).count(), 2);
    assert!(permits.iter().all(sources::Permit::admits));
    f.finish();
}

#[test]
fn removed_and_replaced_routes_release_old_generations_and_can_rearm() {
    let fake = Fake::default();
    let key = fake.add_input("Rearm");
    let mut session = Session::default();
    let keep = track(&mut session, MidiInput::default());
    let edit = track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session.clone(), fake.io());
    f.ready(1, 2);
    let old = f.native.inputs[0].routes.iter().find(|b| b.route.target.0 == edit).unwrap().port.permit();
    let old_target = f.owner.binding(edit, INSTRUMENT_SLOT).unwrap();
    // With its instrument removed the armed track keeps its input through a capture-only route (#760:
    // input ownership follows the selection; this test expected the route gone until 2026-12-12).
    // The instrument's route is still replaced and its old generation released.
    session.track_mut(edit).unwrap().instrument = None;
    f.owner.update_session(Arc::new(session.clone())).unwrap();
    until(|| {
        f.tick();
        f.native.inputs[0].routes.iter().any(|b| b.route.target == (edit, INSTRUMENT_SLOT, SlotGen::VACANT))
    });
    f.ready(1, 2);
    let capture = f.native.inputs[0].routes.iter().find(|b| b.route.target.0 == edit).unwrap();
    assert!(!capture.route.deliver, "capture only: nothing is delivered to an instrument");
    let capture = capture.port.permit();
    assert!(f.native.inputs[0].routes.iter().any(|b| b.route.target.0 == keep));
    assert!(!old.admits());
    assert!(f.release_sources().contains(&(old.token().port(), old.token().generation())));
    f.tick();
    assert!(f.native.retired.is_empty());

    session.track_mut(edit).unwrap().instrument = Some(Insert::new("macro_oscillator"));
    f.owner.update_session(Arc::new(session.clone())).unwrap();
    f.ready(1, 2);
    let replacement = f.native.inputs[0].routes.iter().find(|b| b.route.target.0 == edit).unwrap();
    assert_ne!(replacement.route.target, old_target);
    assert_ne!(replacement.port.token(), old.token());
    // The capture-only route the instrument's return replaced is released too.
    assert!(!capture.admits());
    assert!(f.release_sources().contains(&(capture.token().port(), capture.token().generation())));
    fake.input_port(&key).unwrap().deliver(1_000, &[0x90, 60, 100]);
    let packets = f.packets(2);
    assert!(packets.iter().all(|p| p.target != old_target));

    for id in [keep, edit] {
        session.track_mut(id).unwrap().mixer.record_arm = false;
    }
    f.owner.update_session(Arc::new(session.clone())).unwrap();
    f.ready(0, 0);
    until(|| !fake.input_port(&key).unwrap().deliver(0, &[]));
    assert_eq!(f.release_sources().len(), 2);
    f.tick();
    session.track_mut(edit).unwrap().mixer.record_arm = true;
    f.owner.update_session(Arc::new(session)).unwrap();
    f.ready(1, 1);
    assert_eq!(f.native.inputs[0].routes[0].route.target.0, edit);
    assert!(f.native.inputs[0].routes[0].port.admitted());
    f.finish();
}

#[test]
fn disconnect_revokes_all_fanout_permits_without_servicing_main() {
    let fake = Fake::default();
    let key = fake.add_input("Unplug while Main is stalled");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session, fake.io());
    f.ready(1, 2);
    let permits: Vec<_> = f.native.inputs[0].routes.iter().map(|b| b.port.permit()).collect();
    // First packet confirms the routes reached ingress before stopping Main service.
    fake.input_port(&key).unwrap().deliver(0, &[0x90, 60, 100]);
    f.packets(2);
    fake.remove_input(&key);
    until(|| permits.iter().all(|permit| !permit.admits()));
    assert_eq!(f.native.status().routes, 2, "Main has not reconciled its stale routing list");
    let released = f.release_sources();
    for permit in permits {
        assert!(released.contains(&(permit.token().port(), permit.token().generation())));
    }
    f.ready(0, 0);
    let replacement = fake.add_input("Unplug while Main is stalled");
    assert_ne!(replacement.id, key.id);
    f.ready(1, 2);
    fake.input_port(&replacement).unwrap().deliver(0, &[0x90, 64, 100]);
    assert_eq!(f.packets(2).len(), 2);
    f.finish();
}

#[test]
fn shutdown_invalidates_immediately_and_device_owner_closes_the_connection() {
    let fake = Fake::default();
    let key = fake.add_input("Async close");
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session, fake.io());
    f.ready(1, 1);
    let permit = f.native.inputs[0].routes[0].port.permit();
    let backend = fake.input_port(&key).unwrap();
    assert!(backend.deliver(0, &[]));
    let io = f.native.io.as_ref().unwrap();
    assert_ne!(io.thread.thread().id(), std::thread::current().id());
    let finished = Arc::clone(&io.finished);
    let Fixture { native, owner, ports, midi, .. } = f;
    drop(native); // does not join: device handles are lexical locals of IoThread's closure
    assert!(!permit.admits());
    until(|| finished.load(Ordering::Acquire));
    assert!(!backend.deliver(0, &[]));
    drop(midi);
    owner.retire(ports);
}

#[test]
fn failed_open_is_visible_without_retries_until_reconnect() {
    let fake = Fake::default();
    let key = fake.add_input("Busy input");
    let io = fake.io();
    let (occupied, consumer) = io.open_input(&key, InputConfig::default()).unwrap();
    let mut session = Session::default();
    track(&mut session, MidiInput::default());
    let mut f = Fixture::new(session.clone(), io.clone());
    until(|| {
        f.tick();
        f.native.inputs.iter().any(|input| input.failed)
    });
    assert_eq!(f.native.status().open_inputs, 0);
    assert_eq!(f.native.status().routes, 0);
    assert!(f.native.status().error.as_deref().unwrap().contains("already open"));
    let id = f.native.inputs[0].id;
    drop(occupied);
    drop(consumer);
    for _ in 0..128 {
        f.tick();
    }
    assert_eq!(f.native.next_id, id);
    assert!(f.native.inputs[0].failed && f.native.inputs[0].closed);
    assert!(!fake.input_port(&key).unwrap().deliver(0, &[]));
    f.finish();
    let mut reopened = Fixture::new(session, io);
    reopened.ready(1, 1);
    assert!(fake.input_port(&key).unwrap().deliver(0, &[0x90, 60, 100]));
    assert_eq!(reopened.packets(1)[0].raw.seq, 0);
    reopened.finish();
}

#[test]
fn enumerated_identity_and_anonymous_fallback_match_midi_io_resolution() {
    let fake = Fake::default();
    let identified = fake.add_input("Same name");
    let another = fake.add_input("Same name");
    let io = fake.io();
    let listed = io.list_inputs().unwrap();
    let mut legacy = selected(&Fake::key("Same name", 1), None);
    assert!(accepts_port(&legacy, &another, &listed));
    let mut renamed = identified.clone();
    renamed.name = "New display name".into();
    renamed.ordinal = 99;
    assert!(accepts_port(&selected(&identified, None), &renamed, &listed));
    assert!(same_port(&identified, &renamed));
    assert!(!same_port(&identified, &another));
    renamed.backend = BackendId::WinMm;
    assert!(!accepts_port(&selected(&identified, None), &renamed, &listed));
    assert!(!same_port(&identified, &renamed));

    let anonymous = fake.add_input_anonymous("Same name");
    let listed = io.list_inputs().unwrap();
    assert!(!accepts_port(&legacy, &another, &listed), "anonymous miss must not fall through to identified ordinal 1");
    assert!(io.open_input(&Fake::key("Same name", 1), InputConfig::default()).is_err());
    legacy = selected(&Fake::key("Same name", 0), None);
    assert!(accepts_port(&legacy, &anonymous, &listed));
    assert!(!accepts_port(&legacy, &identified, &listed));
    assert!(!same_port(&identified, &anonymous));
    let (handle, _consumer) = io.open_input(&Fake::key("Same name", 0), InputConfig::default()).unwrap();
    assert_eq!(handle.key(), &anonymous);
}

#[test]
fn the_timing_label_names_the_calibration_bound_only_for_a_measured_clock() {
    use crate::device_clock::Quality;
    let label =
        |quality, uncertainty_ns| Status { timing_quality: quality, timing_uncertainty_ns: uncertainty_ns, ..Status::default() }.timing_label();
    assert_eq!(label(Some(Quality::Measured), Some(520_833)), "calibrated (\u{b1}0.5 ms)");
    assert_eq!(label(Some(Quality::Measured), None), "calibrated");
    assert_eq!(label(Some(Quality::BackendEstimate), None), "estimated device clock");
    assert_eq!(label(None, None), "approximate (callback scheduling)");
}

mod button_config_cuts;
mod feedback;
mod guard;
mod handoff;
mod handoff_boundary;
mod handoff_round3;
mod stream_slots;
mod sync_guard;
mod sync_guard_revisions;
mod sync_ingress_flags;
mod sync_source_revisions;
