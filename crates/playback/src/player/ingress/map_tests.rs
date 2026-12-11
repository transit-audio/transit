#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! MIDI Learn on the ingress worker (ADR 0028), through the fake backend and the real pump.
use super::*;
use crate::plan_bridge;
use crate::player::midi_map::{MapSpec, Wanted};
use transit_midi_io::fake::FakeInputPort;
use transit_midi_io::{InputConfig, fake::Fake};
use transit_mix::{DeviceGeneration, PlanLimits, RenderTarget};
use transit_model::{Control, ControlTarget, MapMode, Mapping, MappingSet, MidiSource, Scope, SourceKind, Strip, TrackId, resolve};
use transit_rt::testing::measure;

const PORT: u64 = 3;

struct Rig {
    worker: Pump,
    send: SyncSender<Update>,
    events: rtrb::Consumer<MapEvent>,
    port: FakeInputPort,
    wanted: Wanted,
    fake: Fake,
    key: transit_midi_io::PortKey,
    _handle: transit_midi_io::InputHandle,
    /// Keeps the registry, plan bridge and action lane alive for the routed rig.
    _keep: Box<dyn std::any::Any>,
}

fn rig() -> Rig {
    build(false)
}

/// `routed`: the port also feeds a track (a route that admits), as when the track is armed.
fn build(routed: bool) -> Rig {
    let (control, plans) = plan_bridge::pair(
        RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 },
        PlanLimits::default(),
    );
    let (lane, audio) = action_lane::pair_with_result(&control);
    let (send, mut worker) = super::tests::pump(lane);
    let (out, events) = rtrb::RingBuffer::new(64);
    worker.map_out = out;
    let fake = Fake::default();
    let key = fake.add_input("KeyStep");
    let (handle, consumer) = fake.io().open_input(&key, InputConfig::default()).unwrap();
    let (mut registry, sources) = sources::pair(&control).unwrap();
    let routes = if routed {
        let token = registry.register(4).unwrap();
        vec![(registry.permit(token).unwrap(), super::tests::route())]
    } else {
        Vec::new()
    };
    send.send(Update::Input(Box::new(Input {
        stream: 0,
        buttons: Vec::new(),
        boundary: consumer.boundary(),
        id: PORT,
        mon: Mon::default(),
        guard: storm::Guard::default(),
        live: false,
        consumer,
        routes,
    })))
    .ok()
    .unwrap();
    worker.step();
    let port = fake.input_port(&key).unwrap();
    Rig { worker, send, events, port, wanted: Wanted::new(), fake, key, _handle: handle, _keep: Box::new((registry, sources, control, audio, plans)) }
}

impl Rig {
    /// Queue these mappings for the worker as Main does, with "KeyStep" open as input `PORT`: a
    /// mapping new to the port matches from the port's cutoff now. The worker applies them at its
    /// next step. An equal list queues nothing, as on Main.
    fn queue_maps(&mut self, specs: Vec<MapSpec>) {
        self.wanted.set(specs);
        let cutoff = self._handle.boundary().cutoff();
        if let Some(snapshot) = self.wanted.rebuild(vec![Some(PORT); self.wanted.len()], |_| cutoff) {
            self.send.send(Update::Maps(snapshot)).ok().unwrap();
        }
    }

    /// Hand the worker these mappings, with "KeyStep" open as input `PORT`.
    fn map(&mut self, specs: Vec<MapSpec>) {
        self.queue_maps(specs);
        self.worker.step();
    }
    /// Deliver a CC and step; the continuous values Main would apply.
    fn cc(&mut self, cc: u8, value: u8) -> Vec<f32> {
        self.port.deliver(0, &[0xB0, cc, value]);
        self.worker.step();
        self.moves()
    }
    fn moves(&self) -> Vec<f32> {
        self.wanted.take_moves().into_iter().map(|(_, v, _)| v).collect()
    }
    fn note(&mut self, on: bool, key: u8) -> Vec<MapEvent> {
        self.port.deliver(0, &[if on { 0x90 } else { 0x80 }, key, 100]);
        self.worker.step();
        self.drain()
    }
    fn drain(&mut self) -> Vec<MapEvent> {
        let mut v = Vec::new();
        while let Ok(e) = self.events.pop() {
            v.push(e);
        }
        v
    }
    /// What Main reports for control 0: the value, and the publish count it has applied.
    fn control_is(&self, value: f32, applied: u32) {
        self.wanted.set_values(&[(value, applied)]);
    }
    fn admitted(&self) -> u64 {
        self.worker.shared.admitted.load(Ordering::Relaxed)
    }
}

fn spec(kind: SourceKind, number: u8, mode: MapMode, button: bool) -> MapSpec {
    MapSpec {
        port: "KeyStep".into(),
        channel: Some(0),
        kind,
        number,
        mode,
        min: 0.0,
        max: 1.0,
        toggle: true,
        button,
        pass_through: false,
        target: None,
    }
}

#[test]
fn a_cc_moves_a_fader_with_pickup_and_not_before() {
    let mut rig = rig();
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Pickup, false)]);
    rig.control_is(0.8, 0);
    assert!(rig.cc(7, 0).is_empty(), "the knob is far below the fader: the fader does not jump");
    assert!(rig.cc(7, 60).is_empty(), "still below");
    assert!(rig.cc(7, 90).is_empty(), "still below 0.8 (101/127)");
    let caught = rig.cc(7, 110);
    assert_eq!(caught.len(), 1, "crossing the fader picks it up");
    assert!((caught[0] - 110.0 / 127.0).abs() < 1e-6);
    assert_eq!(rig.cc(7, 100).len(), 1, "then it follows");
    assert!(rig.cc(8, 100).is_empty(), "another CC is not mapped");
}

#[test]
fn jump_mode_moves_the_fader_to_the_knob_at_once() {
    let mut rig = rig();
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    rig.control_is(0.8, 0);
    assert_eq!(rig.cc(7, 0), vec![0.0]);
    assert_eq!(rig.cc(7, 127), vec![1.0]);
}

#[test]
fn a_note_toggles_mute_on_note_on_only() {
    let mut rig = rig();
    rig.map(vec![spec(SourceKind::Note, 36, MapMode::Pickup, true)]);
    assert_eq!(rig.note(true, 36), vec![MapEvent::Press { epoch: rig.wanted.epoch(), index: 0, set: None }]);
    assert!(rig.note(false, 36).is_empty(), "note-off does nothing");
    assert!(rig.note(true, 37).is_empty(), "another key");
}

fn src(cc: u8) -> MidiSource {
    MidiSource { port: "KeyStep".into(), channel: Some(0), kind: SourceKind::Cc, number: cc }
}

#[test]
fn the_session_mapping_wins_a_conflict_with_the_controller_profile() {
    let tracks = [TrackId(10), TrackId(11)];
    let mut session = MappingSet::default();
    let mut profile = MappingSet::default();
    // The profile says CC 74 is strip 1's volume; this session says CC 74 is track 11's pan.
    profile.set(Mapping::new(src(74), ControlTarget { strip: Strip::Position(1), control: Control::Volume })).unwrap();
    session.set(Mapping::new(src(74), ControlTarget { strip: Strip::Track(TrackId(11)), control: Control::Pan })).unwrap();
    let resolved = resolve(&tracks, &session, &profile);
    let active: Vec<_> = resolved.iter().filter(|r| !r.overridden).collect();
    assert_eq!(active.len(), 1);
    assert_eq!((active[0].scope, active[0].track, active[0].control.clone()), (Scope::Session, TrackId(11), Control::Pan));
    let mut rig = rig();
    let mut specs: Vec<MapSpec> = active.iter().map(|r| MapSpec::from_resolved(r)).collect();
    specs[0].mode = MapMode::Jump;
    rig.map(specs);
    assert_eq!(rig.cc(74, 127), vec![1.0], "only the session's mapping answers CC 74");
}

#[test]
fn a_plug_in_parameter_target_matches_like_any_continuous_control_and_is_consumed() {
    use transit_model::AutoParam;
    let tracks = [TrackId(10)];
    let mut session = MappingSet::default();
    let mut profile = MappingSet::default();
    let gain = Control::Plugin { slot: 0, param: "mid_gain".into() };
    session.set(Mapping::new(src(74), ControlTarget { strip: Strip::Track(TrackId(10)), control: gain.clone() })).unwrap();
    // The controller profile addresses the instrument's parameter by strip position.
    let inst = Control::Plugin { slot: AutoParam::INSTRUMENT_SLOT, param: "cutoff".into() };
    profile.set(Mapping::new(src(75), ControlTarget { strip: Strip::Position(1), control: inst.clone() })).unwrap();
    let resolved = resolve(&tracks, &session, &profile);
    assert_eq!(resolved.iter().map(|r| r.control.clone()).collect::<Vec<_>>(), vec![gain, inst]);
    let mut specs: Vec<MapSpec> = resolved.iter().map(MapSpec::from_resolved).collect();
    assert!(specs.iter().all(|s| !s.button), "a plug-in parameter is continuous");
    specs.iter_mut().for_each(|s| s.mode = MapMode::Jump);
    let mut rig = build(true);
    rig.map(specs);
    // The worker publishes the knob position (0..1); Main maps it onto the parameter's own range.
    assert_eq!(rig.cc(74, 127), vec![1.0]);
    assert_eq!(rig.cc(75, 0), vec![0.0]);
    assert_eq!(rig.admitted(), 0, "mapped parameters are consumed like mapped faders");
}

#[test]
fn without_mappings_or_a_learn_the_worker_does_no_mapping_work() {
    let mut rig = rig();
    for n in 0..20 {
        rig.port.deliver(0, &[0xB0, 7, n]);
    }
    let (_, heap) = measure(|| rig.worker.step());
    assert!(heap.is_zero(), "{heap:?}");
    assert_eq!(rig.worker.inputs[0].mon.map_next, 0, "nothing was matched or even looked at");
    assert!(rig.drain().is_empty());
}

#[test]
fn matching_and_publishing_cost_the_worker_no_heap_work() {
    let mut rig = rig();
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false), spec(SourceKind::Note, 36, MapMode::Pickup, true)]);
    for n in 0..30 {
        rig.port.deliver(0, &[0xB0, 7, n]);
        rig.port.deliver(0, &[0x90, 36, 100]);
    }
    let (_, heap) = measure(|| rig.worker.step());
    assert!(heap.is_zero(), "{heap:?}");
    assert_eq!(rig.moves().len(), 1, "the sweep is coalesced into its newest value");
    assert_eq!(rig.drain().len(), 30);
}

#[test]
fn an_unrouted_port_maps_without_being_popped() {
    let mut rig = rig();
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    rig.port.deliver(0, &[0xB0, 7, 100]);
    rig.worker.step();
    assert_eq!(rig.moves().len(), 1);
    assert_eq!(rig.worker.inputs[0].consumer.len(), 1, "a route attached later still finds its backlog");
    rig.worker.step();
    assert!(rig.moves().is_empty(), "and the message is not matched twice");
}

#[test]
fn learn_forwards_exactly_the_next_candidate_once() {
    let mut rig = rig();
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    // Armed: the first message is the candidate; the worker disarms itself and forwards no more.
    rig.worker.shared.learn.store(true, Ordering::Release);
    rig.port.deliver(0, &[0xB0, 21, 5]);
    rig.port.deliver(0, &[0xB0, 22, 6]);
    rig.port.deliver(0, &[0x90, 40, 100]);
    rig.worker.step();
    let events = rig.drain();
    assert_eq!(events, vec![MapEvent::Candidate { port: PORT, channel: 0, kind: SourceKind::Cc, number: 21 }], "the first message only");
    assert!(!rig.worker.shared.learn.load(Ordering::Acquire), "the worker disarms itself");
    rig.worker.step();
    assert!(rig.drain().is_empty(), "nothing more is forwarded");
    // Re-armed: a note is the candidate; non-candidates (pitch bend, CC 123) are skipped over.
    rig.worker.shared.learn.store(true, Ordering::Release);
    rig.port.deliver(0, &[0xE0, 0, 64]);
    rig.port.deliver(0, &[0xB0, 123, 0]);
    rig.worker.step();
    assert!(rig.drain().is_empty());
    rig.port.deliver(0, &[0x93, 50, 90]);
    rig.worker.step();
    assert_eq!(rig.drain(), vec![MapEvent::Candidate { port: PORT, channel: 3, kind: SourceKind::Note, number: 50 }]);
    // A candidate does not also move the mapped control.
    rig.worker.shared.learn.store(true, Ordering::Release);
    assert!(rig.cc(7, 99).is_empty());
    assert!(matches!(rig.drain()[..], [MapEvent::Candidate { .. }]));
}

#[test]
fn ordinary_learn_keeps_the_candidate_note_for_routing_but_transport_learn_consumes_it() {
    for transport in [false, true] {
        let mut rig = build(true);
        rig.worker.shared.learn_transport.store(transport, Ordering::Release);
        rig.worker.shared.learn.store(true, Ordering::Release);
        rig.port.deliver_at(0, 0, &[0x90, 60, 100, 0x80, 60, 0]);
        rig.worker.step();
        assert_eq!(rig.drain(), [MapEvent::Candidate { port: PORT, channel: 0, kind: SourceKind::Note, number: 60 }]);
        assert_eq!(rig.admitted(), if transport { 0 } else { 2 }, "ordinary learning must preserve a played/recorded note");
    }
}

/// #160: Main arms the learn, the learn opens the port, and the port's first message lands before
/// the worker steps once. The worker then sees the attach, the armed learn and the message in one
/// step; the first-step skip of "what was already pending" must not swallow a port it never had
/// before, whose whole backlog arrived after the arm. A port it already held keeps the skip.
#[test]
fn a_port_the_armed_learn_opens_keeps_its_first_message_when_the_worker_sees_both_in_one_step() {
    let mut rig = rig();
    // A port the worker already held while the matcher was off: its backlog predates the arm.
    rig.port.deliver(0, &[0xB0, 21, 5]);
    rig.worker.step();
    let pads = rig.fake.add_input("Pads");
    rig.worker.shared.learn.store(true, Ordering::Release);
    let (_pads_handle, consumer) = rig.fake.io().open_input(&pads, InputConfig::default()).unwrap();
    rig.send
        .send(Update::Input(Box::new(Input {
            stream: 0,
            buttons: Vec::new(),
            boundary: consumer.boundary(),
            id: PORT + 1,
            mon: Mon::default(),
            guard: storm::Guard::default(),
            live: false,
            consumer,
            routes: Vec::new(),
        })))
        .ok()
        .unwrap();
    assert!(rig.fake.input_port(&pads).unwrap().deliver(0, &[0x92, 36, 100]));
    assert!(rig.fake.input_port(&pads).unwrap().deliver(0, &[0x92, 37, 100]));
    rig.worker.step();
    assert_eq!(
        rig.drain(),
        vec![MapEvent::Candidate { port: PORT + 1, channel: 2, kind: SourceKind::Note, number: 36 }],
        "the new port's first message is the candidate, the known port's stale CC is not"
    );
    assert!(!rig.worker.shared.learn.load(Ordering::Acquire), "once");
}

// ---- consume by default (ADR 0028) ----

#[test]
fn a_mapped_cc_moves_the_fader_and_is_not_delivered_to_the_track() {
    let mut rig = build(true);
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    assert_eq!(rig.cc(7, 100).len(), 1, "the fader moves");
    assert_eq!(rig.admitted(), 0, "and the track's route never sees it");
    // Another CC on the same port still reaches the track.
    rig.port.deliver(0, &[0xB0, 74, 20]);
    rig.worker.step();
    assert_eq!(rig.admitted(), 1);
}

#[test]
fn with_pass_through_a_mapped_cc_does_both() {
    let mut rig = build(true);
    let mut sp = spec(SourceKind::Cc, 7, MapMode::Jump, false);
    sp.pass_through = true;
    rig.map(vec![sp]);
    assert_eq!(rig.cc(7, 100).len(), 1);
    assert_eq!(rig.admitted(), 1, "the track gets it too");
}

#[test]
fn a_note_mapped_to_mute_toggles_and_does_not_sound_and_its_note_off_goes_with_it() {
    let mut rig = build(true);
    rig.map(vec![spec(SourceKind::Note, 36, MapMode::Pickup, true)]);
    assert_eq!(rig.note(true, 36).len(), 1, "the press toggles mute");
    rig.note(false, 36);
    assert_eq!(rig.admitted(), 0, "neither the note-on nor its note-off reaches the track");
    rig.note(true, 37);
    assert_eq!(rig.admitted(), 1, "an unmapped key still plays");
}

#[test]
fn a_note_held_while_a_mapping_is_added_still_gets_its_note_off_through() {
    let mut rig = build(true);
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    // The note-on arrives before the mapping of key 36 exists, so it plays.
    rig.note(true, 36);
    assert_eq!(rig.admitted(), 1);
    rig.map(vec![spec(SourceKind::Note, 36, MapMode::Pickup, true)]);
    rig.note(false, 36);
    assert_eq!(rig.admitted(), 2, "the note-off is not swallowed: the note would hang");
}

#[test]
fn a_mapping_removed_while_its_note_is_held_still_consumes_that_note_off() {
    let mut rig = build(true);
    rig.map(vec![spec(SourceKind::Note, 36, MapMode::Pickup, true)]);
    rig.note(true, 36);
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    rig.note(false, 36);
    assert_eq!(rig.admitted(), 0, "the track never heard the note-on, so it does not get the note-off");
}

#[test]
fn a_mapped_message_arriving_between_the_scan_and_the_pop_is_still_matched() {
    // CC 74 is unmapped and routed; CC 7 arrives after this step's completed-publication scan.
    // It must remain queued until the next scan considers its Learn/transport disposition.
    let mut rig = build(true);
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    let late = rig.fake.input_port(&rig.key).unwrap();
    let mut once = Some(());
    rig.worker.between_check_and_push = Some(Box::new(move || {
        if once.take().is_some() {
            late.deliver(0, &[0xB0, 7, 99]);
        }
    }));
    rig.port.deliver(0, &[0xB0, 74, 1]);
    rig.worker.step();
    assert!(rig.moves().is_empty(), "a message newer than the scan stays queued");
    rig.worker.step();
    assert_eq!(rig.moves(), vec![99.0 / 127.0], "the late message moved the fader");
    assert_eq!(rig.admitted(), 1, "only CC 74 reached the track");
}

// ---- a slow UI loses nothing (B2) ----

#[test]
fn a_thousand_ccs_a_second_on_two_ports_against_a_sixty_hertz_apply_loop_lose_no_final_value() {
    let mut rig = rig();
    let fake2 = Fake::default();
    let key2 = fake2.add_input("Second");
    let (_h2, consumer2) = fake2.io().open_input(&key2, InputConfig::default()).unwrap();
    rig.send
        .send(Update::Input(Box::new(Input {
            stream: 0,
            buttons: Vec::new(),
            boundary: consumer2.boundary(),
            id: PORT + 1,
            mon: Mon::default(),
            guard: storm::Guard::default(),
            live: false,
            consumer: consumer2,
            routes: Vec::new(),
        })))
        .ok()
        .unwrap();
    rig.worker.step();
    let port2 = fake2.input_port(&key2).unwrap();
    let mut s2 = spec(SourceKind::Cc, 9, MapMode::Jump, false);
    s2.port = "Second".into();
    rig.wanted.set(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false), s2]);
    let (a, b) = (rig._handle.boundary().cutoff(), _h2.boundary().cutoff());
    let snapshot = rig.wanted.rebuild(vec![Some(PORT), Some(PORT + 1)], |id| if id == PORT { a } else { b }).unwrap();
    rig.send.send(Update::Maps(snapshot)).ok().unwrap();
    rig.worker.step();
    // One second of simulated time: 1000 messages per port per second, the UI applies at 60 Hz.
    let (mut last_a, mut last_b) = (0.0f32, 0.0f32);
    let mut applied = Vec::new();
    for frame in 0..60u32 {
        for n in 0..17u32 {
            let tick = frame * 17 + n;
            let (a, b) = ((tick % 128) as u8, ((tick * 3) % 128) as u8);
            rig.port.deliver(0, &[0xB0, 7, a]);
            port2.deliver(0, &[0xB0, 9, b]);
            (last_a, last_b) = (f32::from(a) / 127.0, f32::from(b) / 127.0);
        }
        rig.worker.step();
        applied.extend(rig.wanted.take_moves());
    }
    let newest = |i: u32| applied.iter().rev().find(|m| m.0 == i).map(|m| m.1);
    assert_eq!(newest(0), Some(last_a), "the fader lands where the knob stopped");
    assert_eq!(newest(1), Some(last_b));
    assert_eq!(rig.worker.shared.map_dropped.load(Ordering::Relaxed), 0);
}

#[test]
fn presses_that_overflow_the_ring_are_counted_not_silent() {
    let mut rig = rig();
    let (out, events) = rtrb::RingBuffer::new(4);
    rig.worker.map_out = out;
    rig.events = events;
    rig.map(vec![spec(SourceKind::Note, 36, MapMode::Pickup, true)]);
    for _ in 0..10 {
        rig.port.deliver(0, &[0x90, 36, 100]);
        rig.port.deliver(0, &[0x80, 36, 0]);
    }
    rig.worker.step();
    assert_eq!(rig.drain().len(), 4);
    assert_eq!(rig.worker.shared.map_dropped.load(Ordering::Relaxed), 6, "the six that did not fit are counted");
    assert_eq!(rig.worker.shared.map_dropped.load(Ordering::Relaxed), 6);
}

// ---- each mapping matches only what arrived after it was first queued (#760) ----

/// The first move of a mapped control right after the mapping was created. The matcher was off
/// (no mapping, no learn) and the port had a backlog on the other control; Main queues the mappings,
/// then a control moves before the worker applies them. Only the later move drives a control.
#[test]
fn the_first_move_after_a_mapping_is_queued_is_matched_and_the_older_backlog_is_not() {
    let mut rig = rig();
    rig.port.deliver(0, &[0xB0, 8, 10]);
    rig.worker.step();
    rig.queue_maps(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false), spec(SourceKind::Cc, 8, MapMode::Jump, false)]);
    rig.port.deliver(0, &[0xB0, 7, 127]);
    rig.worker.step();
    assert_eq!(rig.moves(), vec![1.0], "the move after the mappings were queued, and only it");
}

/// Two mapping updates queued before the worker applies either: CC7 is mapped, CC7 moves, then
/// CC8 is added. The unchanged CC7 mapping keeps the start it was first queued with, so that move
/// drives its control; the new CC8 mapping starts at the second update.
#[test]
fn an_unchanged_mapping_keeps_its_start_across_a_later_update() {
    let mut rig = rig();
    rig.queue_maps(vec![aimed(cc(7), 1)]);
    rig.port.deliver(0, &[0xB0, 7, 127]);
    rig.queue_maps(vec![aimed(cc(7), 1), aimed(cc(8), 2)]);
    rig.worker.step();
    assert_eq!(rig.moves(), vec![1.0], "the CC7 move after its mapping was queued");
}

/// A Jump CC mapping on "KeyStep" over 0..1.
fn cc(number: u8) -> MapSpec {
    spec(SourceKind::Cc, number, MapMode::Jump, false)
}

/// `spec` driving track `track`'s volume.
fn aimed(spec: MapSpec, track: u64) -> MapSpec {
    MapSpec { target: Some((TrackId(track), Control::Volume)), ..spec }
}

/// Review of the mapped-control fix: CC7 is mapped to track 1's volume and moves before the worker
/// applies the mapping; then CC7 is retargeted to track 2's volume, with the same source, range and
/// flags. The retarget is a new mapping: the move from before it does not reach track 2 (no value
/// for the new list), and the next move does.
#[test]
fn a_value_from_before_a_retarget_never_reaches_the_new_target() {
    let mut rig = rig();
    rig.queue_maps(vec![aimed(cc(7), 1)]);
    let first = rig.wanted.epoch();
    rig.port.deliver(0, &[0xB0, 7, 127]);
    rig.queue_maps(vec![aimed(cc(7), 2)]);
    assert_ne!(rig.wanted.epoch(), first, "a retarget is a new list: its events carry a new epoch");
    rig.worker.step();
    assert!(rig.moves().is_empty(), "the value from before the retarget reached the new target");
    assert_eq!(rig.cc(7, 127), vec![1.0]);
}

/// The same retarget with another mapping added in the one update: the retargeted mapping does not
/// carry the old start along.
#[test]
fn a_retarget_with_an_added_mapping_takes_a_new_start() {
    let mut rig = rig();
    rig.queue_maps(vec![aimed(cc(7), 1)]);
    rig.port.deliver(0, &[0xB0, 7, 127]);
    rig.queue_maps(vec![aimed(cc(7), 2), aimed(cc(8), 3)]);
    rig.worker.step();
    assert!(rig.moves().is_empty(), "the retargeted mapping kept its old start");
    assert_eq!(rig.cc(7, 127), vec![1.0]);
}

/// A range-only change is a changed mapping too: the move from before it is not scaled into the new
/// range; the next move is.
#[test]
fn a_range_change_takes_a_new_start() {
    let mut rig = rig();
    rig.queue_maps(vec![aimed(cc(7), 1)]);
    rig.port.deliver(0, &[0xB0, 7, 127]);
    rig.queue_maps(vec![MapSpec { max: 0.5, ..aimed(cc(7), 1) }]);
    rig.worker.step();
    assert!(rig.moves().is_empty(), "the value from before the range change was applied");
    assert_eq!(rig.cc(7, 127), vec![0.5]);
}

/// An input attached in the same worker step as the mappings: a value it received before the
/// mapping for it was queued does not drive the newly mapped control; a later one does.
#[test]
fn an_input_attached_with_the_mappings_in_one_step_skips_what_preceded_its_mapping() {
    let mut rig = rig();
    let fake2 = Fake::default();
    let key2 = fake2.add_input("Second");
    let (h2, consumer2) = fake2.io().open_input(&key2, InputConfig::default()).unwrap();
    let port2 = fake2.input_port(&key2).unwrap();
    rig.send
        .send(Update::Input(Box::new(Input {
            stream: 0,
            buttons: Vec::new(),
            boundary: consumer2.boundary(),
            id: PORT + 1,
            mon: Mon::default(),
            guard: storm::Guard::default(),
            live: false,
            consumer: consumer2,
            routes: Vec::new(),
        })))
        .ok()
        .unwrap();
    assert!(port2.deliver(0, &[0xB0, 9, 10]), "before the mapping");
    let mut second = spec(SourceKind::Cc, 9, MapMode::Jump, false);
    second.port = "Second".into();
    rig.wanted.set(vec![second]);
    let cutoff = h2.boundary().cutoff();
    let snapshot = rig.wanted.rebuild(vec![Some(PORT + 1)], |_| cutoff).unwrap();
    rig.send.send(Update::Maps(snapshot)).ok().unwrap();
    rig.worker.step();
    assert!(rig.moves().is_empty(), "the value from before the mapping drove it");
    assert!(port2.deliver(0, &[0xB0, 9, 127]));
    rig.worker.step();
    assert_eq!(rig.moves(), vec![1.0]);
}

/// A value from before a mapping existed, on a port already open, never moves the parameter the
/// new mapping drives; the next move does.
#[test]
fn a_stale_value_from_before_a_mapping_existed_does_not_move_the_newly_mapped_control() {
    let mut rig = rig();
    rig.port.deliver(0, &[0xB0, 8, 10]);
    rig.worker.step();
    rig.map(vec![spec(SourceKind::Cc, 8, MapMode::Jump, false)]);
    assert!(rig.moves().is_empty(), "the stale value drove the new mapping");
    assert_eq!(rig.cc(8, 127), vec![1.0]);
}

/// MIDI Learn armed: the learned message is the candidate, and the mapping made from it does not
/// take that same message as a move; the next move drives the control.
#[test]
fn a_learned_message_does_not_move_the_mapping_made_from_it() {
    let mut rig = rig();
    rig.worker.shared.learn.store(true, Ordering::Release);
    rig.port.deliver(0, &[0xB0, 7, 100]);
    rig.worker.step();
    assert!(matches!(rig.drain()[..], [MapEvent::Candidate { number: 7, .. }]));
    rig.map(vec![spec(SourceKind::Cc, 7, MapMode::Jump, false)]);
    assert!(rig.moves().is_empty(), "the learned message moved the mapping made from it");
    assert_eq!(rig.cc(7, 127), vec![1.0]);
}
