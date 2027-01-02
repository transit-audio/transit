#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The MIDI output thread against the fake backend. No hardware MIDI is ever opened.
use super::stepped::{MidiClock, install};
use super::*;
use transit_midi_io::fake::{Fake, FakeSend};

/// The stepped clock's start: the output thread's "now" until a test steps it.
const T0: u64 = 1_000_000_000;
const MS: u64 = 1_000_000;

// A wait for a real thread: success needs the named state; the shared stall bound is only a
// deadlock guard (E49).
use transit_rt::testing::stall::until;

fn port_of(key: &PortKey) -> MidiOutPort {
    MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() }
}

fn destination(track: u64, key: &PortKey, channel: MidiOutChannel, offset_ms: i64) -> Destination {
    Destination { track: TrackId(track), port: port_of(key), channel, offset_ns: offset_ms * 1_000_000, echo: true, silent: false, device: false }
}

fn message(track: u64, at_ns: u64, bytes: [u8; 3]) -> OutEvent {
    OutEvent { kind: Kind::Message, track, at_ns, bytes, len: 3, delay_ns: 0 }
}

/// The output thread on a fake port, on a clock the test steps (`stepped`): from `T0`, its time
/// moves only when the test steps it, so an event goes out when the test reaches its instant and
/// never because a real instant arrived or the thread ran late.
struct Rig {
    fake: Fake,
    key: PortKey,
    clock: MidiClock,
    out: Out,
    playback: Producer,
    echo: Producer,
}

impl Rig {
    fn new(destinations: impl FnOnce(&PortKey) -> Vec<Destination>) -> Self {
        let fake = Fake::default();
        let key = fake.add_output("Synth OUT");
        let clock = MidiClock::new(T0);
        let (mut out, playback, echo) = Out::new();
        {
            let _stepped = install(&clock);
            out.start(fake.io(), HostOrigin::default()).unwrap();
        }
        let destinations = destinations(&key);
        let count = destinations.len();
        out.configure(destinations);
        let rig = Self { fake, key, clock, out, playback, echo };
        rig.settle_connected(count);
        rig
    }

    /// Waits until the thread serves the `count` destinations configured last, each on an open port.
    /// A pass takes the control queue before the rings, so an event pushed while the pass that
    /// missed the table still runs is of a track the thread does not know, and is not sent. The
    /// status cannot tell that: before the table is taken it lists no track, or the old ones.
    fn settle_connected(&self, count: usize) {
        self.clock.settle();
        let states: Vec<_> = self.out.status().tracks.into_iter().map(|t| t.state).collect();
        assert_eq!(states, vec![DestinationState::Connected; count], "every destination is served and its port is open");
    }

    fn now(&self) -> u64 {
        self.clock.now_ns()
    }

    /// What the thread has sent, each message with the stepped instant it went out at.
    fn log(&self) -> Vec<(u64, Vec<u8>)> {
        self.clock.sent()
    }

    fn sent(&self) -> Vec<Vec<u8>> {
        self.fake.sent(&self.key)
    }

    fn wait_sent(&self, count: usize) -> Vec<FakeSend> {
        until(&format!("{count} sends"), || self.fake.sends(&self.key).len() >= count);
        self.fake.sends(&self.key)
    }
}

/// Each event goes out exactly when the stepped clock reaches its instant plus the destination's
/// 15 ms offset: not at one stepped nanosecond before, and in push order at equal instants. The
/// earlier form compared real send times against a 250 ms stall bound, which a loaded host
/// tripped at 251.6 ms (E81).
#[test]
fn events_go_out_in_order_at_their_instant_plus_the_offset_and_never_from_the_audio_thread() {
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 15)]);
    let base = rig.now() + 20 * MS;
    // The producer runs on a thread marked as the audio thread, as the callback is.
    transit_mix::mark_audio_thread();
    let audio = std::thread::current().id();
    let (pushed, stats) = transit_rt::testing::measure(|| {
        [
            message(1, base, [0x90, 60, 100]),
            message(1, base + 5_000_000, [0x90, 64, 100]),
            message(1, base + 10_000_000, [0x80, 60, 64]),
            message(1, base + 10_000_000, [0x80, 64, 64]),
        ]
        .into_iter()
        .all(|e| rig.playback.push(e))
    });
    transit_mix::unmark_audio_thread();
    assert!(pushed);
    assert!(stats.is_zero(), "pushing allocated: {stats:?}");
    // The thread has taken all four off the ring at T0 and holds them.
    rig.clock.settle();
    assert_eq!(rig.log(), [], "nothing is due before its instant plus the offset");
    let (c_on, e_on, c_off, e_off) = (vec![0x90, 60, 100], vec![0x90, 64, 100], vec![0x80, 60, 64], vec![0x80, 64, 64]);
    let mut expect: Vec<(u64, Vec<u8>)> = Vec::new();
    for (due, group) in [(base + 15 * MS, vec![c_on]), (base + 20 * MS, vec![e_on]), (base + 25 * MS, vec![c_off, e_off])] {
        rig.clock.step_to(due - 1);
        assert_eq!(rig.log(), expect, "sent before its instant {due} plus the offset");
        rig.clock.step_to(due);
        expect.extend(group.into_iter().map(|m| (due, m)));
        assert_eq!(rig.log(), expect, "at {due}: due events go out at their instant plus the offset, in push order");
    }
    let sends = rig.fake.sends(&rig.key);
    assert_eq!(sends.iter().map(|s| s.message.clone()).collect::<Vec<_>>(), expect.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>());
    for send in &sends {
        assert_ne!(send.thread, audio, "a send ran on the audio thread");
        assert_ne!(send.thread, std::thread::current().id());
    }
    let status = rig.out.status();
    assert_eq!(status.audio_thread_sends, 0);
    assert_eq!(status.sent, 4);
    // Every send left at its exact deadline: none late, and the worst lateness is zero.
    assert_eq!((status.late, status.max_late_ns), (0, 0), "{status:?}");
    assert_eq!((status.dropped, status.unsent), (0, 0), "{status:?}");
}

#[test]
fn stop_drops_scheduled_playback_and_releases_held_notes_and_pedals() {
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::Channel(3), 0)]);
    assert!(rig.playback.push(message(1, 0, [0x93, 60, 100])));
    assert!(rig.playback.push(message(1, 0, [0xB3, 64, 127])));
    rig.clock.settle();
    assert_eq!(rig.sent(), [vec![0x93, 60, 100], vec![0xB3, 64, 127]]);
    // A note scheduled a second ahead belongs to audio that Stop discards. The clock stands still,
    // so the note cannot fall due before the Stop is taken, however the threads are scheduled.
    assert!(rig.playback.push(message(1, rig.now() + 1_000 * MS, [0x93, 72, 100])));
    assert!(rig.playback.push(OutEvent { kind: Kind::Stop, ..OutEvent::default() }));
    rig.clock.settle();
    // The held note's off and the pedal it held up, then Sustain off and All Notes Off on the
    // channel the port was used on.
    let tail: Vec<_> = rig.sent().into_iter().skip(2).collect();
    assert_eq!(tail, [vec![0x83, 60, 64], vec![0xB3, 64, 0], vec![0xB3, 64, 0], vec![0xB3, 123, 0]]);
    // Past the dropped note's instant: it never goes out.
    rig.clock.step_to(T0 + 1_000 * MS);
    rig.clock.step_to(T0 + 10_000 * MS);
    assert_eq!(rig.sent().len(), 6, "a note scheduled past Stop was sent: {:x?}", rig.sent());
}

/// The output thread's scheduler without its thread, on a fake port, at a clock the test sets:
/// what goes out when is decided by the stamps and the instants the test steps through, never by
/// the host's scheduling or the wall clock (#423, E49).
struct Scheduler {
    fake: Fake,
    key: PortKey,
    worker: Worker,
    clock: MidiClock,
    playback: Producer,
    echo: Producer,
}

impl Scheduler {
    fn new(destinations: impl FnOnce(&PortKey) -> Vec<Destination>) -> Self {
        let fake = Fake::default();
        let key = fake.add_output("Synth OUT");
        let (playback, receive_playback) = test_ring(QUEUE);
        let (echo, receive_echo) = test_ring(QUEUE);
        let (_control, receive) = mpsc::sync_channel(1);
        let mut worker = Worker::new(fake.io(), HostOrigin::default(), receive, receive_playback, receive_echo, Arc::default(), Arc::default());
        let clock = MidiClock::new(0);
        worker.clock = Some(clock.clone());
        worker.set_destinations(destinations(&key));
        Self { fake, key, worker, clock, playback, echo }
    }

    /// What the worker holds as last successfully sent to the port `key`.
    fn state(&self, key: &PortKey) -> Option<&transit_mix::SentState> {
        self.worker.ports.iter().find(|p| p.key == *key).map(|p| &p.sent)
    }

    /// Whether the worker holds `message` as the value last sent to the port `key`.
    fn holds(&self, key: &PortKey, message: &[u8]) -> bool {
        self.state(key).is_some_and(|s| s.holds(message))
    }

    /// One pass of the thread's loop at host time `now`: drain the ring, send what is due. What
    /// the port has received so far.
    fn at(&mut self, now: u64) -> Vec<Vec<u8>> {
        self.clock.set(now);
        self.worker.drain();
        self.worker.send_due();
        self.fake.sent(&self.key)
    }
}

/// A wrap ends the held note exactly at its instant, the next lap's restart follows the release,
/// and a note rendered ahead past the wrap and discarded by it never sounds, wherever the output
/// thread's drains fall between the audio thread's pushes. The scheduler runs on a clock the test
/// steps, so nothing here waits on a thread or a deadline: the earlier end-to-end form waited for a
/// wrap 300 ms ahead of the real clock, and a starved output thread drained the held note only after
/// that wrap (the third case below), so the four sends it waited for never came (#423). That sends
/// leave from the output thread, never the audio thread, is
/// `events_go_out_in_order_at_their_instant_plus_the_offset_and_never_from_the_audio_thread`.
#[test]
fn a_wrap_ends_held_notes_at_the_wrap_instant_and_drops_discarded_playback() {
    const T0: u64 = 1_000_000_000;
    const WRAP: u64 = T0 + 300_000_000;
    const NEXT: u64 = WRAP + 50_000_000;
    let events = [
        // Held across the wrap; stamped "now".
        message(1, 0, [0x90, 60, 100]),
        // Rendered ahead past the wrap, then discarded by it: must never sound.
        message(1, WRAP + 5_000_000, [0x90, 61, 100]),
        OutEvent { kind: Kind::Release, at_ns: WRAP, ..OutEvent::default() },
        // The next lap restarts the note (the mix side chases it) at the wrap instant.
        message(1, WRAP, [0x90, 60, 100]),
        // A later note of the next lap.
        message(1, NEXT, [0x90, 62, 100]),
    ];
    let (on, off, next) = (vec![0x90, 60, 100], vec![0x80, 60, 64], vec![0x90, 62, 100]);
    // The thread drains after every push, or once after all of them (late, but before the wrap).
    for drain_each in [true, false] {
        let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
        for e in events {
            assert!(s.playback.push(e));
            if drain_each {
                s.at(T0);
            }
        }
        assert_eq!(s.at(T0), std::slice::from_ref(&on), "drained per push {drain_each}: only the held note before the wrap");
        assert_eq!(s.at(WRAP - 1), std::slice::from_ref(&on), "drained per push {drain_each}: nothing ends before the wrap");
        let wrapped = [on.clone(), off.clone(), on.clone()];
        assert_eq!(s.at(WRAP), wrapped, "drained per push {drain_each}: the release at the wrap instant, then the restart");
        assert_eq!(s.at(NEXT - 1), wrapped, "drained per push {drain_each}: the discarded note is not sent");
        assert_eq!(s.at(NEXT), [on.clone(), off.clone(), on.clone(), next.clone()], "drained per push {drain_each}");
        assert!(s.worker.pending.is_empty(), "drained per push {drain_each}: the discarded note was dropped, not left due");
        assert_eq!(s.at(u64::MAX).len(), 4, "drained per push {drain_each}: the discarded note never sounds");
    }
    // A thread starved past the wrap drains everything at once: the held note, stamped "now", now
    // falls after its lap's release, so it is dropped with the discarded playback rather than sent
    // after the release, where it would hang; the restart sounds the note of the next lap.
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    for e in events {
        assert!(s.playback.push(e));
    }
    assert_eq!(s.at(WRAP + 10_000_000), std::slice::from_ref(&on), "starved: the release ends nothing it never sent, then the restart");
    assert_eq!(s.at(NEXT), [on, next], "starved: no note-off for a note never sent, the discarded note never sounds");
    assert!(s.worker.pending.is_empty());
}

/// #292: two overlapping notes on one key (two clip notes, or a clip and a live note) count as two
/// open notes. The first off closes one; a release before the second off still ends the key, at
/// the release instant. A key with any note-on open gets one off; none when all are closed.
#[test]
fn a_release_after_an_overlapping_same_key_off_still_ends_the_open_note() {
    const T0: u64 = 1_000_000_000;
    const MS: u64 = 1_000_000;
    let (on, off) = (vec![0x90, 60, 100], vec![0x80, 60, 64]);
    for (ons, offs, released) in [(2usize, 1usize, 1usize), (2, 0, 1), (1, 0, 1), (2, 2, 0)] {
        let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
        for k in 0..ons {
            assert!(s.playback.push(message(1, T0 + k as u64 * MS, [0x90, 60, 100])));
        }
        for k in 0..offs {
            assert!(s.playback.push(message(1, T0 + (2 + k as u64) * MS, [0x80, 60, 64])));
        }
        assert!(s.playback.push(OutEvent { kind: Kind::Release, at_ns: T0 + 5 * MS, ..OutEvent::default() }));
        let mut expect = vec![on.clone(); ons];
        expect.extend(std::iter::repeat_n(off.clone(), offs + released));
        assert_eq!(s.at(T0 + 5 * MS), expect, "{ons} ons, {offs} offs: {released} released");
        assert_eq!(s.at(u64::MAX), expect, "{ons} ons, {offs} offs: nothing more");
    }
}

#[test]
fn a_destination_change_releases_on_the_old_port_only_on_the_tracks_channels() {
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0), destination(2, key, MidiOutChannel::Channel(1), 0)]);
    let other = rig.fake.add_output("Other OUT");
    assert!(rig.playback.push(message(1, 0, [0x90, 60, 100])));
    assert!(rig.playback.push(message(2, 0, [0x91, 62, 100])));
    rig.wait_sent(2);
    rig.out.configure(vec![destination(1, &other, MidiOutChannel::Channel(0), 0), destination(2, &rig.key, MidiOutChannel::Channel(1), 0)]);
    let sends = rig.wait_sent(5);
    assert_eq!(sends.iter().skip(2).map(|s| s.message.clone()).collect::<Vec<_>>(), [vec![0x80, 60, 64], vec![0xB0, 64, 0], vec![0xB0, 123, 0]]);
    rig.settle_connected(2);
    assert!(rig.playback.push(message(1, 0, [0x90, 67, 100])));
    until("the new port receives", || rig.fake.sent(&other).contains(&vec![0x90, 67, 100]));
    assert!(!rig.sent().iter().any(|m| m[0] & 0x0F == 1 && m[0] & 0xF0 != 0x90), "track 2 on the old port kept its note");
}

#[test]
fn device_loss_marks_the_destination_missing_and_the_returning_port_reconnects() {
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    assert!(rig.playback.push(message(1, 0, [0x90, 60, 100])));
    rig.wait_sent(1);
    let (name, id) = (rig.key.name.clone(), rig.key.id.clone());
    rig.fake.remove_output(&rig.key);
    until("the destination is missing", || rig.out.status().track(TrackId(1)) == Some(&DestinationState::Missing));
    assert!(rig.playback.push(message(1, 0, [0x90, 62, 100])));
    until("the event is counted unsent", || rig.out.status().unsent >= 1);
    let key = rig.fake.add_output_with_id(&name, &id);
    until("the destination reconnects", || rig.out.status().track(TrackId(1)) == Some(&DestinationState::Connected));
    // A reconnect starts clean on the channels the port was used on.
    until("the reconnect resets", || rig.fake.sent(&key).len() >= 2);
    assert_eq!(rig.fake.sent(&key), [vec![0xB0, 64, 0], vec![0xB0, 123, 0]]);
    assert!(rig.playback.push(message(1, 0, [0x90, 64, 100])));
    until("the reconnected port receives", || rig.fake.sent(&key).contains(&vec![0x90, 64, 100]));
}

#[test]
fn a_port_absent_at_load_is_missing_and_sends_nothing_until_it_appears() {
    let fake = Fake::default();
    let origin = HostOrigin::default();
    let (mut out, mut playback, _echo) = Out::new();
    out.start(fake.io(), origin).unwrap();
    let absent = MidiOutPort { backend: "fake".into(), name: "Synth OUT".into(), ordinal: 0, id: "usb-synth".into() };
    let foreign = MidiOutPort { backend: "coremidi".into(), name: "Synth OUT".into(), ordinal: 0, id: String::new() };
    out.configure(vec![
        Destination { track: TrackId(1), port: absent, channel: MidiOutChannel::AsRecorded, offset_ns: 0, echo: true, silent: false, device: false },
        Destination { track: TrackId(2), port: foreign, channel: MidiOutChannel::AsRecorded, offset_ns: 0, echo: true, silent: false, device: false },
    ]);
    until("both are missing", || {
        let s = out.status();
        s.track(TrackId(1)) == Some(&DestinationState::Missing) && s.track(TrackId(2)) == Some(&DestinationState::Missing)
    });
    assert!(playback.push(message(1, 0, [0x90, 60, 100])));
    until("unsent", || out.status().unsent >= 1);
    let key = fake.add_output_with_id("Synth OUT", "usb-synth");
    until("it opens when it appears", || out.status().track(TrackId(1)) == Some(&DestinationState::Connected));
    assert_eq!(out.status().track(TrackId(2)), Some(&DestinationState::Missing), "a port of another backend never opens");
    assert!(playback.push(message(1, 0, [0x90, 61, 100])));
    until("sent", || fake.sent(&key).contains(&vec![0x90, 61, 100]));
    assert!(!fake.sent(&key).contains(&vec![0x90, 60, 100]));
    assert!(out.status().ports.iter().any(|p| p.key == key), "the picker lists the output");
}

/// Echo goes out at the stepped instant it was taken, with no step of the clock: it ignores the
/// destination's 250 ms offset and waits for nothing. The earlier form bounded the real time from
/// push to send at 200 ms, which a loaded host tripped at 286 ms (E81).
#[test]
fn echo_goes_out_at_once_on_the_destination_channel_with_bounded_latency() {
    let mut rig = Rig::new(|key| vec![destination(5, key, MidiOutChannel::Channel(9), 250)]);
    // Echo ignores the offset: live playing is never delayed for alignment.
    assert!(rig.echo.push(message(5, rig.now(), [0x90, 60, 100])));
    rig.clock.settle();
    assert_eq!(rig.log(), [(T0, vec![0x99, 60, 100])], "the echo goes out at once, without a step and without the offset");
    assert_eq!(rig.clock.next_due(), None, "nothing is held back for a later instant");
    // Stop ends notes that live input holds too.
    assert!(rig.playback.push(OutEvent { kind: Kind::Stop, ..OutEvent::default() }));
    rig.clock.settle();
    assert_eq!(rig.log().into_iter().skip(1).collect::<Vec<_>>(), [(T0, vec![0x89, 60, 64]), (T0, vec![0xB9, 64, 0]), (T0, vec![0xB9, 123, 0])]);
}

#[test]
fn exit_releases_every_held_note_and_the_panic_releases_now() {
    let fake = Fake::default();
    let key = fake.add_output("Synth OUT");
    let clock = MidiClock::new(T0);
    let (mut out, mut playback, _echo) = Out::new();
    {
        let _stepped = install(&clock);
        out.start(fake.io(), HostOrigin::default()).unwrap();
    }
    out.configure(vec![destination(1, &key, MidiOutChannel::AsRecorded, 0)]);
    // The thread has the destination before the note is pushed (`Rig::settle_connected`).
    clock.settle();
    assert!(playback.push(message(1, 0, [0x92, 60, 100])));
    clock.settle();
    assert_eq!(fake.sent(&key), [vec![0x92, 60, 100]]);
    out.panic();
    clock.settle();
    assert_eq!(fake.sent(&key)[1..], [vec![0x82, 60, 64], vec![0xB2, 64, 0], vec![0xB2, 123, 0]]);
    assert!(playback.push(message(1, 0, [0x92, 62, 100])));
    clock.settle();
    assert_eq!(fake.sent(&key).len(), 5);
    // The drop waits only briefly for the thread (it never joins a stuck driver), so the exit is
    // read from the thread's own signal, not from the drop's 500 ms bound: a thread descheduled
    // past that bound still releases, and the test waits for it.
    let shared = Arc::clone(&out.shared);
    drop(out);
    until("the thread exits after its final releases", || shared.finished.load(Ordering::Acquire));
    assert_eq!(fake.sent(&key)[5..], [vec![0x82, 62, 64], vec![0xB2, 64, 0], vec![0xB2, 123, 0]]);
}

#[test]
fn a_full_ring_keeps_room_for_releases() {
    let (out, mut playback, _echo) = Out::new();
    let mut accepted = 0;
    while playback.push(message(1, 0, [0x90, 60, 100])) {
        accepted += 1;
    }
    assert_eq!(accepted, QUEUE - RELEASE_RESERVE);
    assert!(playback.push(message(1, 0, [0x80, 60, 0])));
    assert!(playback.push(OutEvent { kind: Kind::Stop, ..OutEvent::default() }));
    assert_eq!(out.status().dropped, 1);
    assert_eq!(out.status().dropped_releases, 0);
}

#[test]
fn disarming_ends_what_the_echo_holds_and_a_late_echo_cannot_start_a_note() {
    // Refutation B1: the key-up and pedal-up of an echo cannot arrive after the route goes.
    let mut rig = Rig::new(|key| vec![destination(3, key, MidiOutChannel::AsRecorded, 0)]);
    assert!(rig.echo.push(message(3, 0, [0x90, 60, 100])));
    assert!(rig.echo.push(message(3, 0, [0xB0, 64, 127])));
    rig.clock.settle();
    assert_eq!(rig.sent(), [vec![0x90, 60, 100], vec![0xB0, 64, 127]]);
    let disarmed = |key: &PortKey| vec![Destination { echo: false, ..destination(3, key, MidiOutChannel::AsRecorded, 0) }];
    rig.out.configure(disarmed(&rig.key));
    rig.clock.settle();
    assert_eq!(rig.sent()[2..], [vec![0x80, 60, 64], vec![0xB0, 64, 0]]);
    // An echo still in flight from the revoked route may end things but not start them. After a
    // whole pass the thread has taken both from the ring: what it sends of them is final.
    assert!(rig.echo.push(message(3, 0, [0x90, 62, 100])));
    assert!(rig.echo.push(message(3, 0, [0x80, 60, 0])));
    rig.clock.settle();
    assert_eq!(rig.sent()[4..], [vec![0x80, 60, 0]], "a late echo started a note: {:x?}", rig.sent());
}

/// Live input follows a Mute lane as it follows the button (the maintainer's ruling of 2026-12-22,
/// #818): the destination is silent while the lane of the track's group, or its own, is muted at the
/// playhead, and not before or after.
#[test]
fn live_input_is_silent_while_a_groups_or_its_own_mute_lane_is_muted_at_the_playhead() {
    use transit_model::{AutoParam, AutomationLane, AutomationPoint, ChannelFormat, MidiOutput, TrackKind};
    let mut s = Session::default();
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("G"));
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Hardware"));
    let track = s.track_mut(t).unwrap();
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    track.folder = Some(g);
    let mut lane = AutomationLane::new(AutoParam::Mute);
    lane.points = [(0, 0.0), (1000, 1.0), (3000, 0.0)].map(|(at, value)| AutomationPoint { at, value }).to_vec();
    for on in [g, t] {
        let mut s = s.clone();
        s.track_mut(on).unwrap().automation.push(lane.clone());
        let silent = |at: i64| Destination::of_session(&s, at)[0].silent;
        assert_eq!([0, 999, 1000, 2999, 3000].map(silent), [false, false, true, true, false], "the lane on {on:?}");
    }
}

/// Track mute and solo silence the port for live input too (ADR 0022 decision 2; the rule of
/// ADR 0058 decision 6): a monitored track that is muted, in a muted group, on a muted VCA or soloed
/// out echoes no new note and no controller; what it held before ends by its own key-up and
/// pedal-up, and it echoes again once it is heard. A soloed group's member still echoes.
#[test]
fn live_input_on_a_muted_or_soloed_out_track_is_not_echoed_and_its_releases_pass() {
    use transit_model::{ChannelFormat, MidiOutput, TrackKind};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Hardware"));
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Other"));
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("G"));
    let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("V"));
    let mut rig = Rig::new(|key| {
        let track = s.track_mut(t).unwrap();
        track.midi_output = MidiOutput::External { port: port_of(key), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
        track.mixer.input_monitor = true;
        track.mixer.vca = Some(v.0);
        track.folder = Some(g);
        Destination::of_session(&s, 0)
    });
    type Edit = fn(&mut Session, [TrackId; 4]);
    let silenced: [(&str, Edit); 4] = [
        ("muted", |s, [t, ..]| s.track_mut(t).unwrap().mixer.mute = true),
        ("its group muted", |s, [_, _, g, _]| s.track_mut(g).unwrap().mixer.mute = true),
        ("its VCA muted", |s, [.., v]| s.track_mut(v).unwrap().mixer.mute = true),
        ("another track soloed", |s, [_, other, ..]| s.track_mut(other).unwrap().mixer.solo = true),
    ];
    for (what, silence) in silenced {
        // A key and the pedal go down while the track is heard.
        let n = rig.sent().len();
        assert!(rig.echo.push(message(t.0, 0, [0x90, 60, 100])));
        assert!(rig.echo.push(message(t.0, 0, [0xB0, 64, 127])));
        rig.clock.settle();
        assert_eq!(rig.sent()[n..], [vec![0x90, 60, 100], vec![0xB0, 64, 127]], "{what}: heard before");
        let mut quiet = s.clone();
        silence(&mut quiet, [t, other, g, v]);
        rig.out.configure(Destination::of_session(&quiet, 0));
        rig.clock.settle();
        rig.clock.step_to(rig.now() + 100 * MS);
        let n = rig.sent().len();
        assert!(rig.echo.push(message(t.0, 0, [0x90, 62, 100])));
        assert!(rig.echo.push(message(t.0, 0, [0xB0, 1, 90])));
        assert!(rig.echo.push(message(t.0, 0, [0x80, 60, 0])));
        assert!(rig.echo.push(message(t.0, 0, [0xB0, 64, 0])));
        rig.clock.settle();
        assert_eq!(rig.sent()[n..], [vec![0x80, 60, 0], vec![0xB0, 64, 0]], "{what}: only the releases pass");
        rig.clock.step_to(rig.now() + 100 * MS);
        // Heard again: the next key goes out.
        rig.out.configure(Destination::of_session(&s, 0));
        rig.clock.settle();
        let n = rig.sent().len();
        assert!(rig.echo.push(message(t.0, 0, [0x90, 64, 100])));
        assert!(rig.echo.push(message(t.0, 0, [0x80, 64, 0])));
        rig.clock.settle();
        assert_eq!(rig.sent()[n..], [vec![0x90, 64, 100], vec![0x80, 64, 0]], "{what}: heard after");
        rig.clock.step_to(rig.now() + 100 * MS);
    }
    // Its group soloed: the member is heard, so it echoes.
    let mut soloed = s.clone();
    soloed.track_mut(g).unwrap().mixer.solo = true;
    rig.out.configure(Destination::of_session(&soloed, 0));
    rig.clock.settle();
    let n = rig.sent().len();
    assert!(rig.echo.push(message(t.0, 0, [0x90, 65, 100])));
    rig.clock.settle();
    assert_eq!(rig.sent()[n..], [vec![0x90, 65, 100]], "its group soloed");
}

/// A controller held while the track is silenced can still come home: its resting value (pitch bend
/// at center, mod wheel, channel and poly pressure at 0) passes, as a pedal-up does, so the device is
/// not left bent or modulated. Every other value is held back, before and after.
#[test]
fn a_silenced_tracks_controllers_can_return_to_rest_and_not_leave_it() {
    let silenced = |key: &PortKey| vec![Destination { silent: true, ..destination(1, key, MidiOutChannel::AsRecorded, 0) }];
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let pressure = |value: u8| OutEvent { len: 2, ..message(1, 0, [0xD0, value, 0]) };
    let away =
        [message(1, 0, [0xE0, 0, 96]), message(1, 0, [0xB0, 1, 90]), pressure(70), message(1, 0, [0xA0, 60, 50]), message(1, 0, [0xB0, 66, 127])];
    for event in away {
        assert!(rig.echo.push(event));
    }
    rig.clock.settle();
    assert_eq!(rig.sent().len(), away.len(), "heard: every controller is echoed");
    rig.out.configure(silenced(&rig.key));
    rig.clock.settle();
    rig.clock.step_to(rig.now() + 100 * MS);
    let n = rig.sent().len();
    // On the way back: a half-returned bend and wheel are not sent; the resting values are.
    let home = [message(1, 0, [0xE0, 0, 64]), message(1, 0, [0xB0, 1, 0]), pressure(0), message(1, 0, [0xA0, 60, 0]), message(1, 0, [0xB0, 66, 0])];
    for event in [message(1, 0, [0xE0, 0, 80]), message(1, 0, [0xE0, 1, 64]), message(1, 0, [0xB0, 1, 45])].into_iter().chain(home).chain(away) {
        assert!(rig.echo.push(event));
    }
    rig.clock.settle();
    let want = [vec![0xE0, 0, 64], vec![0xB0, 1, 0], vec![0xD0, 0], vec![0xA0, 60, 0], vec![0xB0, 66, 0]];
    assert_eq!(rig.sent()[n..], want, "silenced: only the returns to rest pass");
}

#[test]
fn a_revoked_echo_route_releases_its_notes_and_pedal_even_when_the_destination_is_unchanged() {
    // Input change, channel filter change or the controller unplugged: still armed.
    let mut rig = Rig::new(|key| vec![destination(4, key, MidiOutChannel::Channel(2), 0)]);
    assert!(rig.echo.push(message(4, 0, [0x90, 60, 100])));
    assert!(rig.echo.push(message(4, 0, [0xB0, 64, 127])));
    rig.out.release_echo(TrackId(4));
    // The note-on pushed before the release goes out before it, never after.
    let sends = rig.wait_sent(4);
    assert_eq!(
        sends.iter().map(|s| s.message.clone()).collect::<Vec<_>>(),
        [vec![0x92, 60, 100], vec![0xB2, 64, 127], vec![0x82, 60, 64], vec![0xB2, 64, 0]]
    );
}

#[test]
fn an_external_instrument_tracks_destination_has_no_offset() {
    use transit_model::{ChannelFormat, Insert, MidiOutput, Session, TrackKind};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(t).unwrap();
    // A hand-edited file with an offset beside the device: the device's latency is the one knob.
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 12.0 };
    assert_eq!(Destination::of_session(&s, 0)[0].offset_ns, 12_000_000);
    s.track_mut(t).unwrap().instrument = Some(Insert::external("In 1"));
    assert_eq!(Destination::of_session(&s, 0)[0].offset_ns, 0, "ADR 0020: the offset is held at 0");
}

/// B2 of the ADR 0020 slice 1 review: the plan latency A drops mid-note (a latent insert
/// removed, a manual latency lowered, another External Instrument's port lost). The note-on was
/// stamped P(R) + A_old, the note-off P(R + len) + A_new; for len < A_old - A_new the off would
/// fall due first and the synth would hold the note. A track's deadlines never go backwards, so
/// the off waits for its on and follows it.
#[test]
fn a_note_off_stamped_before_its_note_on_after_a_drops_still_follows_it() {
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let base = rig.now() + 20 * MS;
    let a_old = 22 * MS; // C = 1061 frames at 48 kHz, about 22 ms
    let len = 5 * MS;
    assert!(rig.playback.push(message(1, base + a_old, [0x90, 60, 100])));
    assert!(rig.playback.push(message(1, base + len, [0x80, 60, 64]))); // A_new = 0
    rig.clock.settle();
    rig.clock.step_to(base + len);
    assert_eq!(rig.log(), [], "the off went out at its own stamp, ahead of its on");
    rig.clock.step_to(base + a_old - 1);
    assert_eq!(rig.log(), [], "the off went out before its on's instant");
    rig.clock.step_to(base + a_old);
    let due = base + a_old;
    assert_eq!(rig.log(), [(due, vec![0x90, 60, 100]), (due, vec![0x80, 60, 64])], "the off overtook its on: the note would hang");
    rig.clock.step_to(T0 + 10_000 * MS);
    assert_eq!(rig.sent().len(), 2);
}

/// ADR 0020 decision 2: a bare MIDI-out destination's notes carry the mix's delay A, an External
/// Instrument's do not, so a wrap releases each on its own clock. The device's next lap, which
/// starts before the bare track's release instant, keeps its note.
#[test]
fn a_wrap_releases_a_device_track_without_the_mixs_delay_and_a_bare_track_with_it() {
    let mut rig = Rig::new(|key| {
        vec![destination(1, key, MidiOutChannel::AsRecorded, 0), Destination { device: true, ..destination(2, key, MidiOutChannel::AsRecorded, 0) }]
    });
    let wrap = rig.now() + 20 * MS;
    let delay = 30 * MS;
    assert!(rig.playback.push(message(1, 0, [0x90, 60, 100])));
    assert!(rig.playback.push(message(2, 0, [0x91, 62, 100])));
    rig.clock.settle();
    let mut expect = vec![(T0, vec![0x90, 60, 100]), (T0, vec![0x91, 62, 100])];
    assert_eq!(rig.log(), expect);
    assert!(rig.playback.push(OutEvent { kind: Kind::Release, at_ns: wrap, delay_ns: delay, ..OutEvent::default() }));
    // The device's next lap restarts its note at the wrap; the bare track's at the wrap plus A.
    assert!(rig.playback.push(message(2, wrap, [0x91, 62, 100])));
    assert!(rig.playback.push(message(1, wrap + delay, [0x90, 60, 100])));
    rig.clock.settle();
    rig.clock.step_to(wrap - 1);
    assert_eq!(rig.log(), expect, "the device ended before the wrap");
    rig.clock.step_to(wrap);
    expect.extend([(wrap, vec![0x81, 62, 64]), (wrap, vec![0x91, 62, 100])]);
    assert_eq!(rig.log(), expect, "the device releases at the wrap, without the mix's delay, then restarts");
    rig.clock.step_to(wrap + delay - 1);
    assert_eq!(rig.log(), expect, "the bare track ended before its notes do");
    rig.clock.step_to(wrap + delay);
    expect.extend([(wrap + delay, vec![0x80, 60, 64]), (wrap + delay, vec![0x90, 60, 100])]);
    assert_eq!(rig.log(), expect, "the bare track releases at the wrap plus A, then restarts");
    rig.clock.step_to(T0 + 10_000 * MS);
    assert_eq!(rig.sent().len(), 6, "the device's restarted note was released with the bare track");
}

/// A locate backwards while A has dropped: the release (at P(R) + A_new) drops the old lap's
/// pending note and resets the track's deadline clamp to the release instant, so the next lap
/// goes out on time and is not held to the old lap's deadline.
#[test]
fn a_locate_with_a_lower_a_resets_the_deadline_clamp_so_the_next_lap_is_on_time() {
    // The clamp state, on the real scheduler run synchronously: the next lap's deadline is its own
    // stamp, not the old lap's, and the old lap's note is gone. This replaces a 100 ms bound on how
    // late the send was, which an output thread descheduled for 100 ms failed (E49, #226).
    let fake = Fake::default();
    let key = fake.add_output("Synth OUT");
    let (mut playback, receive_playback) = test_ring(QUEUE);
    let (_echo, receive_echo) = test_ring(QUEUE);
    let (_control, receive) = mpsc::sync_channel(1);
    let origin = HostOrigin::default();
    let mut worker = Worker::new(fake.io(), origin, receive, receive_playback, receive_echo, Arc::default(), Arc::default());
    worker.set_destinations(vec![destination(1, &key, MidiOutChannel::AsRecorded, 0)]);
    let base = origin.now_ns().unwrap() + 30_000_000;
    assert!(playback.push(message(1, base + 200_000_000, [0x90, 60, 100]))); // the old lap, A_old large
    assert!(playback.push(OutEvent { kind: Kind::Release, at_ns: base, delay_ns: 0, ..OutEvent::default() }));
    assert!(playback.push(message(1, base + 1_000_000, [0x90, 62, 100])));
    worker.drain();
    let pending: Vec<_> = worker.pending.iter().map(|p| (p.event.kind, p.event.bytes, p.deadline)).collect();
    assert_eq!(
        pending,
        [(Kind::Release, OutEvent::default().bytes, base), (Kind::Message, [0x90, 62, 100], base + 1_000_000)],
        "the old lap's note was dropped and the next lap keeps its own instant, not the old lap's deadline"
    );

    // End to end on the output thread: the order, and the discarded note never goes out.
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let base = rig.now() + 30 * MS;
    assert!(rig.playback.push(message(1, 0, [0x90, 50, 100])));
    rig.clock.settle();
    let mut expect = vec![(T0, vec![0x90, 50, 100])];
    assert_eq!(rig.log(), expect);
    assert!(rig.playback.push(message(1, base + 200 * MS, [0x90, 60, 100]))); // the old lap, A_old large
    assert!(rig.playback.push(OutEvent { kind: Kind::Release, at_ns: base, delay_ns: 0, ..OutEvent::default() }));
    assert!(rig.playback.push(message(1, base + MS, [0x90, 62, 100])));
    rig.clock.settle();
    rig.clock.step_to(base - 1);
    assert_eq!(rig.log(), expect, "released before the locate's instant");
    rig.clock.step_to(base);
    expect.push((base, vec![0x80, 50, 64]));
    assert_eq!(rig.log(), expect, "the release at the locate's instant");
    rig.clock.step_to(base + MS - 1);
    assert_eq!(rig.log(), expect, "the next lap went out before its instant");
    rig.clock.step_to(base + MS);
    expect.push((base + MS, vec![0x90, 62, 100]));
    assert_eq!(rig.log(), expect, "the next lap goes out at its own instant, not the old lap's deadline");
    // Past the discarded note's instant: it never goes out.
    rig.clock.step_to(base + 200 * MS);
    rig.clock.step_to(T0 + 10_000 * MS);
    assert_eq!(rig.log(), expect, "the discarded old-lap note went out");
}

/// One bogus far-future stamp does not stall the track: the clamp holds an event at most
/// `CLAMP_CAP_NS` past now.
#[test]
fn the_deadline_clamp_is_capped_so_a_far_future_stamp_cannot_stall_a_track() {
    let fake = Fake::default();
    let key = fake.add_output("Synth OUT");
    let (mut playback, receive_playback) = test_ring(QUEUE);
    let (mut echo, receive_echo) = test_ring(QUEUE);
    let (_control, receive) = mpsc::sync_channel(1);
    let mut worker = Worker::new(fake.io(), HostOrigin::default(), receive, receive_playback, receive_echo, Arc::default(), Arc::default());
    worker.set_destinations(vec![destination(1, &key, MidiOutChannel::AsRecorded, 0)]);
    // Run the real scheduler synchronously. The echo records the very same `now` that drain
    // uses for its clamp, so preemption between test statements cannot change the assertion.
    assert!(playback.push(message(1, u64::MAX, [0x90, 60, 100])));
    assert!(playback.push(message(1, 1, [0x90, 62, 100])));
    assert!(echo.push(message(1, 0, [0x90, 64, 100])));
    worker.drain();
    assert_eq!(worker.pending.len(), 3);
    let pending = &worker.pending;
    assert_eq!(pending[0].event.bytes, [0x90, 64, 100]);
    assert_eq!(pending[1].event.bytes, [0x90, 62, 100]);
    assert_eq!(pending[2].event.bytes, [0x90, 60, 100]);
    assert_eq!(pending[1].deadline, pending[0].deadline.saturating_add(CLAMP_CAP_NS), "the following note is held exactly to the cap");
    assert_eq!(pending[2].deadline, u64::MAX, "the original future stamp is preserved");

    // End to end on the output thread: the following note goes out exactly at the cap past the
    // instant the thread took it, and the far-future one never within the test.
    let mut rig = Rig::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    assert!(rig.playback.push(message(1, u64::MAX, [0x90, 60, 100])));
    assert!(rig.playback.push(message(1, 1, [0x90, 62, 100])));
    rig.clock.settle();
    assert_eq!(rig.clock.next_due(), Some(T0 + CLAMP_CAP_NS));
    rig.clock.step_to(T0 + CLAMP_CAP_NS - 1);
    assert_eq!(rig.log(), [], "the held note went out before the cap");
    rig.clock.step_to(T0 + CLAMP_CAP_NS);
    assert_eq!(rig.log(), [(T0 + CLAMP_CAP_NS, vec![0x90, 62, 100])]);
    assert_eq!(rig.clock.next_due(), Some(u64::MAX), "the far-future stamp is kept");
}

fn stall(rig: &Rig) {
    rig.out.shared.stall.store(true, Ordering::Release);
    until("the thread is held", || rig.out.shared.stalled.load(Ordering::Acquire));
}

fn unstall(rig: &Rig) {
    rig.out.shared.stall.store(false, Ordering::Release);
}

/// Fills the 64-slot control queue with harmless releases of a track nobody has.
fn fill_control_queue(rig: &Rig) {
    while rig.out.control.try_send(Control::ReleaseEcho { track: TrackId(99), generation: 1 }).is_ok() {}
}

#[test]
fn a_stale_echo_note_on_after_the_release_is_dropped_and_no_note_hangs() {
    // #69 item 2: the ingress worker checks the route, is preempted, Main revokes it (disarm) and
    // the release goes out, then the push lands. The key-up never comes: without the generation
    // the note would hang.
    let mut rig = Rig::new(|key| vec![destination(6, key, MidiOutChannel::AsRecorded, 0)]);
    assert!(rig.echo.push(message(6, 0, [0x90, 60, 100])));
    rig.wait_sent(1);
    let checked = rig.echo.echo_generation(); // the route check of the late note-on
    rig.out.release_echo(TrackId(6)); // Main revokes the route
    let sends = rig.wait_sent(2);
    assert_eq!(sends[1].message, vec![0x80, 60, 64]);
    // The preempted push lands after the release.
    assert!(rig.echo.push(OutEvent { delay_ns: checked, ..message(6, 0, [0x90, 62, 100]) }));
    until("the stale event is dropped", || rig.out.status().stale_echo == 1);
    // An event whose route check came after the revocation still goes out.
    let fresh = rig.echo.echo_generation();
    assert!(fresh > checked);
    assert!(rig.echo.push(OutEvent { delay_ns: fresh, ..message(6, 0, [0x90, 64, 100]) }));
    rig.wait_sent(3);
    // Nothing of the stale note: the later panic ends only the fresh one.
    rig.out.panic();
    let sent = rig.wait_sent(5);
    assert!(!sent.iter().any(|s| s.message == vec![0x90, 62, 100] || s.message == vec![0x80, 62, 64]));
    assert!(sent.iter().any(|s| s.message == vec![0x80, 64, 64]));
}

#[test]
fn a_release_survives_a_full_control_queue_and_runs_when_the_thread_drains() {
    // #69 item 3: the thread is stuck in a driver; the release must not be skipped.
    let mut rig = Rig::new(|key| vec![destination(5, key, MidiOutChannel::AsRecorded, 0)]);
    assert!(rig.echo.push(message(5, 0, [0x90, 60, 100])));
    assert!(rig.echo.push(message(5, 0, [0xB0, 64, 127])));
    rig.wait_sent(2);
    stall(&rig);
    fill_control_queue(&rig);
    rig.out.release_echo(TrackId(5)); // queue full: pending, not skipped
    assert_eq!(rig.sent().len(), 2, "the stuck thread has sent nothing");
    unstall(&rig);
    let sends = rig.wait_sent(4);
    assert_eq!(sends[2].message, vec![0x80, 60, 64]);
    assert_eq!(sends[3].message, vec![0xB0, 64, 0]);
}

#[test]
fn a_track_release_survives_a_full_control_queue_and_runs_when_the_thread_drains() {
    // N2 of the slice review: a Measure's release after a device loss is never skipped.
    let mut rig = Rig::new(|key| vec![destination(5, key, MidiOutChannel::Channel(3), 0)]);
    assert!(rig.echo.push(message(5, 0, [0x90, 60, 100])));
    rig.wait_sent(1);
    stall(&rig);
    fill_control_queue(&rig);
    rig.out.release_track(TrackId(5)); // queue full: pending, not skipped
    rig.out.release_track(TrackId(5)); // one entry per track
    assert_eq!(rig.out.shared.track_releases.lock().unwrap().len(), 1);
    assert_eq!(rig.sent().len(), 1, "the stuck thread has sent nothing");
    unstall(&rig);
    let sends = rig.wait_sent(3);
    let sent: Vec<_> = sends.iter().map(|s| s.message.clone()).collect();
    assert!(sent.contains(&vec![0x83, 60, 64]), "{sent:?}");
    assert!(sent.contains(&vec![0xB3, 123, 0]), "{sent:?}");
}

#[test]
fn a_panic_survives_a_full_control_queue_and_runs_when_the_thread_drains() {
    let mut rig = Rig::new(|key| vec![destination(5, key, MidiOutChannel::Channel(3), 0)]);
    assert!(rig.echo.push(message(5, 0, [0x90, 60, 100])));
    rig.wait_sent(1);
    stall(&rig);
    fill_control_queue(&rig);
    rig.out.panic();
    unstall(&rig);
    let sends = rig.wait_sent(4);
    let sent: Vec<_> = sends.iter().map(|s| s.message.clone()).collect();
    assert!(sent.contains(&vec![0x83, 60, 64]), "{sent:?}");
    assert!(sent.contains(&vec![0xB3, 123, 0]), "{sent:?}");
}

#[test]
fn pending_releases_keep_the_newest_generation_per_track_without_growing() {
    let rig = Rig::new(|key| vec![destination(5, key, MidiOutChannel::AsRecorded, 0)]);
    stall(&rig);
    fill_control_queue(&rig);
    let capacity = rig.out.shared.releases.lock().unwrap().capacity();
    for _ in 0..1000 {
        rig.out.release_echo(TrackId(5));
        rig.out.panic();
    }
    let pending = rig.out.shared.releases.lock().unwrap().clone();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(rig.out.shared.releases.lock().unwrap().capacity(), capacity);
    unstall(&rig);
}

/// The MIDI Monitor's output tap lists a sent Clock only with "Show clock pulses" on, as the input
/// tap does (the monitor contract: Clock is never an event unless asked for). A sync output sends
/// Clock 24 times a beat; listed regardless, it buried every other row and the checkbox did
/// nothing. Start and the notes are listed either way; the port still gets every Clock.
#[test]
fn the_monitor_lists_a_sent_clock_only_with_clock_pulses_shown() {
    use crate::player::monitor::Hub;
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let (hub, _input_tap, output_tap) = Hub::new();
    s.worker.monitor = Some(output_tap);
    hub.set_enabled(true);
    hub.set_show_clock(false);
    for message in [&[0xFA][..], &[0xF8], &[0x90, 60, 100], &[0xF8]] {
        assert!(s.worker.send(0, message), "{message:?}");
    }
    hub.set_show_clock(true);
    assert!(s.worker.send(0, &[0xF8]));
    let mut events = Vec::new();
    hub.drain(&mut events, 100);
    let statuses: Vec<u8> = events.iter().map(|e| e.status).collect();
    assert_eq!(statuses, [0xFA, 0x90, 0xF8], "only the Clock sent with the option on is listed");
    assert!(events.iter().all(|e| e.dir == Dir::Out));
    assert_eq!(s.fake.sent(&s.key).iter().filter(|m| m.as_slice() == [0xF8]).count(), 3, "the port gets every Clock");
}

#[path = "sent_tests.rs"]
mod sent_tests;

#[path = "chase_wire_tests.rs"]
mod chase_wire_tests;

#[path = "opening_tests.rs"]
mod opening_tests;

#[path = "refused_tests.rs"]
mod refused_tests;

#[path = "leaving_tests.rs"]
mod leaving_tests;
#[path = "live_tests.rs"]
mod live_tests;

#[path = "chase_order_tests.rs"]
mod chase_order_tests;

/// While a plan plays, a Mute (the button, or a lane at the playhead) reaches live input when control
/// says so, with no plan in between, and a plan adopted meanwhile does not undo it (#818, #888).
#[test]
fn live_input_follows_control_into_and_out_of_a_silence_while_a_plan_plays() {
    let place = |key: &PortKey| destination(1, key, MidiOutChannel::AsRecorded, 0);
    let mut s = Scheduler::new(|key| vec![place(key)]);
    let (heard, silent) = (vec![place(&s.key)], vec![Destination { silent: true, ..place(&s.key) }]);
    let book = Arc::new(crate::plan_bridge::MapBook::default());
    let plan = transit_mix::PlanGeneration::from_raw;
    // A plan is issued with no playhead: its table never says the track is silent.
    (1..=2).for_each(|n| book.issue_destinations(plan(n), heard.clone()));
    s.worker.sync.set_book(book);
    let mut at = 1_000_000_000;
    let mut key = |s: &mut Scheduler, k: u8| -> Vec<Vec<u8>> {
        let n = s.fake.sent(&s.key).len();
        assert!(s.echo.push(message(1, 0, [0x90, k, 100])));
        at += 100 * MS;
        s.at(at).split_off(n)
    };
    s.worker.request(heard.clone());
    assert!(s.playback.push(OutEvent { kind: Kind::Plan(plan(1)), at_ns: 1, ..OutEvent::default() }));
    assert_eq!(key(&mut s, 60), [vec![0x90, 60, 100]], "heard");
    s.worker.request(silent);
    assert!(key(&mut s, 61).is_empty(), "silent from control's word on");
    assert!(s.playback.push(OutEvent { kind: Kind::Plan(plan(2)), at_ns: 1, ..OutEvent::default() }));
    assert!(key(&mut s, 62).is_empty(), "still, in the next plan");
    s.worker.request(heard);
    assert_eq!(key(&mut s, 63), [vec![0x90, 63, 100]], "heard again");
}
