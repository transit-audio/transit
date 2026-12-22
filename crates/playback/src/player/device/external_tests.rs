#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! External MIDI output (#61) through the real Player: the audio callback schedules a MIDI
//! track's clip into the output thread, which sends on the fake backend. No hardware MIDI.
use super::*;
use crate::player::midi_out::stepped::{self, MidiClock};
use transit_midi_io::fake::Fake;
use transit_model::{ChannelFormat, Clip, ClipId, MidiOutChannel, MidiOutPort, MidiOutput, TrackKind};
use transit_rt::testing::measure;

const QUARTER: i64 = 24_000;

// A wait for a real thread: success needs the named state; the shared stall bound is only a
// deadlock guard (E49).
use transit_rt::testing::stall::until;

/// A MIDI track (no instrument) playing to `Synth OUT`: C at 0 for an eighth, E from the eighth
/// for a quarter, so E sounds across a one-beat loop's end.
fn session(fake: &Fake) -> (Session, TrackId, transit_midi_io::PortKey) {
    let key = fake.add_output("Synth OUT");
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let ppq = transit_time::TICKS_PER_QUARTER;
    // Playback does not depend on the sequence crate; the clip's sequence comes from its JSON.
    let seq = serde_json::from_value(serde_json::json!({"notes": [
        {"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 4, "start": 0, "length": ppq / 2},
        {"pitch": 64, "velocity": 90, "release_velocity": 64, "channel": 4, "start": ppq / 2, "length": ppq},
    ], "ctrls": []}))
    .unwrap();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "phrase", 0, 4 * QUARTER, seq));
    track.midi_output = MidiOutput::External {
        port: MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() },
        channel: MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    (s, t, key)
}

/// The host time both test clocks start at: the callbacks' frame clock and the MIDI output
/// thread's stepped clock.
const T0: u64 = 1_000_000_000;

/// Stamps this thread's device callbacks from a frame-derived clock (#226): the callback-entry
/// host time of output frame `f` is `T0 + f / 48 kHz`, so the external MIDI stamps follow the
/// frames rendered and the callbacks need no real-time pacing. The output thread runs on a clock
/// the test steps from `T0` (`midi_out::stepped`, installed before `enable`), so no stamp waits for
/// a real instant: each goes out when the test steps to it ([`play_until`]).
fn frame_clock() {
    crate::player::audio::FRAME_CLOCK_BASE.set(Some(T0));
}

/// Releases the frame-derived clock on this thread.
fn real_clock() {
    crate::player::audio::FRAME_CLOCK_BASE.set(None);
}

/// Steps the output thread's clock to each pending deadline in turn until it has sent `message` `n`
/// times: everything stamped before it was sent first, and a stop after this cannot drop it as
/// scheduled playback. At one stepped nanosecond before each deadline nothing more has gone out;
/// what goes out on the step to it goes out at that instant.
fn play_until(clock: &MidiClock, message: &[u8], n: usize) {
    clock.settle();
    while clock.sent().iter().filter(|(_, m)| m.as_slice() == message).count() < n {
        let before = clock.sent();
        let due = clock.next_due().unwrap_or_else(|| panic!("nothing is pending and {message:x?} went out fewer than {n} times: {before:x?}"));
        clock.step_to(due - 1);
        assert_eq!(clock.sent(), before, "sent before its instant {due}");
        clock.step_to(due);
        let sent = clock.sent();
        assert!(sent[before.len()..].iter().all(|(at, _)| *at == due), "sent at another instant than its deadline {due}: {sent:x?}");
    }
}

/// The MIDI-enabled Player's output thread on a stepped clock from `T0`.
fn enable_stepped(player: &mut Player, fake: &Fake) -> MidiClock {
    let clock = MidiClock::new(T0);
    let _stepped = stepped::install(&clock);
    player.midi.get_mut().as_mut().unwrap().enable(fake.io());
    clock
}

#[test]
fn a_looped_midi_track_plays_its_clip_to_the_port_off_the_audio_thread_and_stop_releases() {
    let fake = Fake::default();
    let (s, track, key) = session(&fake);
    assert_eq!(s.sample_rate.hz(), 48_000);
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    let clock = enable_stepped(&mut player, &fake);
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("the destination opens", || {
        player.service().unwrap();
        player.midi_status().unwrap().output.track(track) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    // This thread plays the device callback, marked as the audio thread like a real one.
    crate::mark_audio_thread();
    let audio = std::thread::current().id();
    let mut block = [0.0f32; 1024];
    frame_clock();
    callback.fill_f32(&mut block);
    player.play(0, None, Some(transit_time::Range { start: 0, end: QUARTER })).unwrap();
    // The blocks are stamped by frame (`frame_clock`), not by when this thread runs them, so
    // they need no pacing. 80 blocks are 40 960 samples: lap 2 stops inside E.
    for _ in 0..80 {
        let ((), heap) = measure(|| callback.fill_f32(&mut block));
        assert!(heap.is_zero(), "the callback allocated while scheduling external MIDI: {heap:?}");
    }
    // Stop drops playback still scheduled; it comes once lap 2's E has gone out at its stepped
    // instant, so neither the output thread's speed nor a real instant decides whether E is held
    // at the stop.
    play_until(&clock, &[0x94, 64, 90], 2);
    player.stop().unwrap();
    for _ in 0..4 {
        callback.fill_f32(&mut block);
    }
    real_clock();
    transit_mix::unmark_audio_thread();
    // Stop releases through two paths by design, each ending in a full channel reset (Sustain
    // off, then All Notes Off): Main's panic, at once, since the audio thread may never run
    // again; and the audio thread's Stop marker, which drops playback it pushed before it saw
    // the stop and resets again. Both are queued before this pass (the panic on the control
    // queue, the marker on the ring), so one whole pass of the thread takes both: no snapshot
    // can fall between the two resets.
    clock.settle();
    let sends = fake.sends(&key);
    let messages: Vec<Vec<u8>> = sends.iter().map(|s| s.message.clone()).collect();
    // Lap 1: C, then C off and E at the eighth. The wrap ends E (it sounds across the loop end);
    // lap 2 starts C again. Stop releases what is held and resets the channel.
    let expected_start: Vec<Vec<u8>> = vec![
        vec![0x94, 60, 100],
        vec![0x84, 60, 64],
        vec![0x94, 64, 90],
        vec![0x84, 64, 64],
        vec![0x94, 60, 100],
        vec![0x84, 60, 64],
        vec![0x94, 64, 90],
    ];
    assert_eq!(messages.get(..expected_start.len()), Some(&expected_start[..]), "{messages:x?}");
    // E is held at the stop: its off comes first, then one reset from each release path. The
    // channel is not used between them, so the second repeats the first.
    let reset = [vec![0xB4, 64, 0], vec![0xB4, 123, 0]];
    let expected_stop: Vec<Vec<u8>> = [vec![vec![0x84, 64, 64]], reset.to_vec(), reset.to_vec()].concat();
    assert_eq!(messages.get(expected_start.len()..), Some(&expected_stop[..]), "{messages:x?}");
    // The stepped log is the same stream, every playback event at its stamp: a beat is 500 ms at
    // 120 BPM, so C, then C off and E an eighth (250 ms) later, the wrap and lap 2's C a beat
    // after the first C, lap 2's C off and E another eighth on. The stop's releases go out at once,
    // at the instant the clock stands at.
    let log = clock.sent();
    assert_eq!(log.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>(), messages, "the stepped log is the port's stream");
    let first = log[0].0;
    let ms: Vec<u64> = log.iter().map(|(at, _)| (at - first + 500_000) / 1_000_000).collect();
    assert_eq!(ms, [0, 250, 250, 500, 500, 750, 750, 750, 750, 750, 750, 750], "{log:?}");
    for (at, _) in &log[..7] {
        assert_eq!((at - first) % 250_000_000, 0, "a stamp off its frame's instant: {log:?}");
    }
    for send in &sends {
        assert_ne!(send.thread, audio, "a MIDI send ran on the audio thread");
    }
    let status = player.midi_status().unwrap().output;
    assert_eq!(status.audio_thread_sends, 0);
    assert_eq!(status.dropped, 0);
    // Every playback event went out at its exact deadline.
    assert_eq!((status.late, status.max_late_ns), (0, 0), "{status:?}");
}

#[test]
fn live_input_on_an_armed_external_track_is_echoed_without_an_instrument() {
    let fake = Fake::default();
    let (mut s, track, key) = session(&fake);
    let input = fake.add_input("Keys");
    s.track_mut(track).unwrap().mixer.record_arm = true;
    s.track_mut(track).unwrap().midi_output = MidiOutput::External {
        port: MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() },
        channel: MidiOutChannel::Channel(1),
        offset_ms: 100.0,
    };
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    let clock = enable_stepped(&mut player, &fake);
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("the input route and the destination are ready", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        let status = player.midi_status().unwrap();
        status.routes == 1 && status.output.track(track) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    assert!(fake.input_port(&input).unwrap().deliver(0, &[0x90, 60, 100]));
    // The ingress worker is a real thread: its hand-off is waited for under the 10 s stall bound,
    // until the output thread has taken the echo, sent or held for later.
    until("the output thread takes the echo", || {
        clock.settle();
        !clock.sent().is_empty() || clock.next_due().is_some()
    });
    // The output thread's clock never moved: the echo went out at once, without the track's
    // 100 ms offset. This replaces a 250 ms real-time bound from delivery to send. The wake-on-data
    // property of the ingress worker (#62) is asserted from the worker's own timestamps by
    // `an_idle_ingress_worker_wakes_on_the_input_callback_not_on_a_timer`.
    assert_eq!(clock.sent(), [(T0, vec![0x91, 60, 100])], "the echo waited for a step or took the offset");
    assert!(fake.input_port(&input).unwrap().deliver(1_000, &[0x80, 60, 0]));
    until("the output thread takes the echoed release", || {
        clock.settle();
        clock.sent().len() > 1 || clock.next_due().is_some()
    });
    assert_eq!(clock.sent(), [(T0, vec![0x91, 60, 100]), (T0, vec![0x81, 60, 0])]);
}

/// The MIDI Monitor through the Player (#91): input on a routed and an unrouted port, and the echo
/// as sent.
#[test]
fn the_midi_monitor_sees_input_routed_or_not_and_every_message_sent() {
    use crate::player::monitor::{Dir, MonitorEvent};
    let fake = Fake::default();
    let (mut s, track, key) = session(&fake);
    let keys = fake.add_input("Keys");
    let other = fake.add_input("Unused pads");
    s.track_mut(track).unwrap().mixer.record_arm = true;
    s.track_mut(track).unwrap().midi_input = transit_model::MidiInput {
        port: transit_model::MidiPort::Device {
            backend: keys.backend.as_str().into(),
            name: keys.name.clone(),
            ordinal: keys.ordinal,
            id: keys.id.clone(),
        },
        channel: None,
    };
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    player.midi.get_mut().as_mut().unwrap().enable(fake.io());
    player.set_midi_monitor(true, false);
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("both inputs open and the destination connects", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        let status = player.midi_status().unwrap();
        status.open_inputs == 2 && status.routes == 1 && status.output.track(track) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    assert!(fake.input_port(&keys).unwrap().deliver(0, &[0x90, 60, 100]));
    assert!(fake.input_port(&other).unwrap().deliver(0, &[0x99, 36, 90]));
    let mut events: Vec<MonitorEvent> = Vec::new();
    let mut report = Default::default();
    until("the monitor holds both inputs and the echo", || {
        player.service().unwrap();
        report = player.take_midi_monitor(&mut events, 1000);
        events.len() >= 3
    });
    let name = |e: &MonitorEvent| report.ports.iter().find(|p| p.dir == e.dir && p.id == e.port).map(|p| p.name.clone()).unwrap_or_default();
    let seen = |dir, status, data1, port: &str| events.iter().any(|e| e.dir == dir && e.status == status && e.data1 == data1 && name(e) == port);
    assert!(seen(Dir::In, 0x90, 60, "Keys"), "{events:?} {report:?}");
    assert!(seen(Dir::In, 0x99, 36, "Unused pads"), "the unrouted port is shown too: {events:?}");
    assert!(seen(Dir::Out, 0x90, 60, "Synth OUT"), "the echo is shown as sent: {events:?} {report:?}");
    assert_eq!(player.midi_status().unwrap().output.dropped, 0);
    assert_eq!((report.dropped_in, report.dropped_out), (0, 0));
    // Off: nothing is copied.
    player.set_midi_monitor(false, false);
    let before = events.len();
    assert!(fake.input_port(&keys).unwrap().deliver(0, &[0x90, 61, 100]));
    until("the echo of the second note", || fake.sent(&key).iter().any(|m| m.get(1) == Some(&61)));
    player.take_midi_monitor(&mut events, 1000);
    assert_eq!(events.len(), before);
}

/// Refutation B1, through the Player: a key and the sustain pedal held through the echo when the
/// track stops echoing (`disarm`) or its controller is unplugged (`unplug`).
fn held_echo_is_released(unplug: bool) {
    let fake = Fake::default();
    let (mut s, track, key) = session(&fake);
    let input = fake.add_input("Keys");
    s.track_mut(track).unwrap().mixer.record_arm = true;
    let (mut player, access, _clock) = Player::prepare(Arc::new(s.clone()), 48_000, transit_model::IoMap::default()).unwrap();
    player.midi.get_mut().as_mut().unwrap().enable(fake.io());
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("ready", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        let status = player.midi_status().unwrap();
        status.routes == 1 && status.output.track(track) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    assert!(fake.input_port(&input).unwrap().deliver(0, &[0x90, 60, 100, 0xB0, 64, 127]));
    until("echo", || fake.sent(&key).contains(&vec![0x90, 60, 100]) && fake.sent(&key).contains(&vec![0xB0, 64, 127]));
    if unplug {
        fake.remove_input(&input);
    } else {
        s.track_mut(track).unwrap().mixer.record_arm = false;
        player.update_session(Arc::new(s)).unwrap();
    }
    until("the held note and pedal end on the port", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        let sent = fake.sent(&key);
        sent.contains(&vec![0x80, 60, 64]) && sent.contains(&vec![0xB0, 64, 0])
    });
    assert_eq!(player.midi_status().unwrap().output.audio_thread_sends, 0);
}

#[test]
fn disarming_while_a_key_and_the_pedal_are_held_releases_them_on_the_port() {
    held_echo_is_released(false);
}

#[test]
fn unplugging_the_controller_while_a_key_and_the_pedal_are_held_releases_them_on_the_port() {
    held_echo_is_released(true);
}

/// ADR 0020 decision 6: an External Instrument whose MIDI port is missing plays silent with no
/// latency. The Player follows the output thread's view of the port and prepares a plan that
/// leaves the device out while the port is gone, and one that has it back when it returns.
#[test]
fn an_external_instruments_missing_port_takes_it_out_of_the_plan_until_the_port_returns() {
    let fake = Fake::default();
    let key = fake.add_output("MODEL D");
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Model D"));
    let track = s.track_mut(t).unwrap();
    let mut ins = transit_model::Insert::external("In 1");
    ins.external.as_mut().unwrap().manual_ms = Some(19.5);
    track.instrument = Some(ins);
    track.midi_output = MidiOutput::External {
        port: MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() },
        channel: MidiOutChannel::Channel(0),
        offset_ms: 0.0,
    };
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    player.midi.get_mut().as_mut().unwrap().enable(fake.io());
    let mut callback = DeviceOutput::new(access, &player, 2);
    let state = |player: &Player| player.midi_status().unwrap().output.track(t).cloned();
    until("the destination opens", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        state(&player) == Some(crate::player::midi_out::DestinationState::Connected)
    });
    assert!(player.external_off.borrow().is_empty(), "a present port keeps the device in the plan");
    fake.remove_output(&key);
    until("the plan leaves the device out", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        *player.external_off.borrow() == [t]
    });
    // The synth is plugged in again on the same interface path.
    fake.add_output_with_id("MODEL D", &key.id);
    until("the device is back", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        player.external_off.borrow().is_empty()
    });
}

/// M1 of the slice review: a port that is present but will not open (Failed, another program
/// holds it) takes the device out of the plan just as a missing one does; MIDI unavailable as a
/// whole does too, since no note can reach the synth. A port not looked at yet, or open, keeps it;
/// a bare MIDI-out track is never listed.
#[test]
fn a_failed_or_missing_port_or_no_midi_at_all_takes_an_external_instrument_out_of_the_plan() {
    use crate::player::midi_out::{DestinationState, OutputStatus, TrackOutput};
    let mut s = Session::default();
    let bare = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let device = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Model D"));
    s.track_mut(device).unwrap().instrument = Some(transit_model::Insert::external("In 1"));
    for t in [bare, device] {
        s.track_mut(t).unwrap().midi_output =
            MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
    }
    let status = |state: Option<DestinationState>| OutputStatus {
        tracks: state
            .map(|state| [bare, device].map(|track| TrackOutput { track, port: "MODEL D".into(), state: state.clone() }).to_vec())
            .unwrap_or_default(),
        ..OutputStatus::default()
    };
    assert_eq!(external_unavailable(&s, Some(&status(None))), [], "not looked at yet: present");
    assert_eq!(external_unavailable(&s, Some(&status(Some(DestinationState::Pending)))), []);
    assert_eq!(external_unavailable(&s, Some(&status(Some(DestinationState::Connected)))), []);
    assert_eq!(external_unavailable(&s, Some(&status(Some(DestinationState::Missing)))), [device]);
    assert_eq!(external_unavailable(&s, Some(&status(Some(DestinationState::Failed("held by another program".into()))))), [device]);
    assert_eq!(external_unavailable(&s, None), [device], "MIDI unavailable: the device cannot play");
}

/// The MIDI-unavailable edge of the slice review: with no MIDI runtime the Player still follows
/// the External Instrument and prepares a plan that leaves it out, so its C is not held in delay
/// compensation while no note can be sent.
#[test]
fn without_midi_an_external_instrument_is_left_out_of_the_plan() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Model D"));
    let track = s.track_mut(t).unwrap();
    let mut ins = transit_model::Insert::external("In 1");
    ins.external.as_mut().unwrap().manual_ms = Some(19.5);
    track.instrument = Some(ins);
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    // As when the MIDI runtime failed to start.
    drop(player.midi.get_mut().take());
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("the plan leaves the device out", || {
        player.service().unwrap();
        callback.fill_f32(&mut [0.0f32; 256]);
        *player.external_off.borrow() == [t]
    });
}

/// A track moved to another port while it plays, through the Player (#888): control hands the output
/// the new destinations while the blocks of the old plan are still on their way out. Those go to the
/// old port, the held note ends there, and the new port gets the program before its first note.
#[test]
fn a_track_moved_while_playing_keeps_each_plans_notes_on_that_plans_port() {
    use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
    let fake = Fake::default();
    let (mut s, track, key) = session(&fake);
    let drums = fake.add_output("Drums OUT");
    let ppq = transit_time::TICKS_PER_QUARTER;
    let note = |pitch, start, length| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let notes = vec![note(60, 0, ppq / 2), note(64, ppq / 2, ppq), note(67, 2 * ppq, ppq / 2)];
    let ctrls = vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Program, value: 5 }];
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips =
        vec![Clip::midi(ClipId(1), "phrase", 0, 4 * QUARTER, Sequence { notes: notes.into(), ctrls })];
    let mut moved = s.clone();
    moved.track_mut(track).unwrap().midi_output = MidiOutput::External {
        port: MidiOutPort { backend: drums.backend.as_str().into(), name: drums.name.clone(), ordinal: drums.ordinal, id: drums.id.clone() },
        channel: MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    let clock = enable_stepped(&mut player, &fake);
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("the destination opens", || {
        player.service().unwrap();
        player.midi_status().unwrap().output.track(track) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    let mut block = [0.0f32; 1024];
    frame_clock();
    callback.fill_f32(&mut block);
    player.play(0, None, None).unwrap();
    // To about 20,000: E sounds from 12,000 on. The output's clock has not moved, so all of it waits.
    for _ in 0..40 {
        callback.fill_f32(&mut block);
    }
    player.update_session(Arc::new(moved)).unwrap();
    player.service().unwrap();
    clock.settle();
    // Past G, at 48,000 to 60,000.
    for _ in 0..90 {
        callback.fill_f32(&mut block);
        player.service().unwrap();
    }
    clock.settle();
    for _ in 0..1_000 {
        let Some(due) = clock.next_due() else { break };
        clock.step_to(due.max(clock.now_ns() + 1));
    }
    real_clock();
    let old = [vec![0xC0, 5], vec![0x90, 60, 100], vec![0x80, 60, 64], vec![0x90, 64, 100], vec![0x80, 64, 64]];
    assert_eq!(fake.sent(&key), old, "the old plan's notes, and the held one's end");
    assert_eq!(fake.sent(&drums), [vec![0xC0, 5], vec![0x90, 67, 100], vec![0x80, 67, 64]], "the program, then the new plan's");
    assert_eq!(player.midi_status().unwrap().output.withheld, 0);
}

/// #81: Cycle turned on while E already sounds (no loop at Play). The wrap the new loop brings ends
/// E at the loop end and lap 2 starts C again, as a loop set before Play does: no stuck note.
#[test]
fn a_loop_set_mid_note_while_playing_ends_the_held_note_at_its_wrap() {
    let fake = Fake::default();
    let (s, track, key) = session(&fake);
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    let clock = enable_stepped(&mut player, &fake);
    let mut callback = DeviceOutput::new(access, &player, 2);
    until("the destination opens", || {
        player.service().unwrap();
        player.midi_status().unwrap().output.track(track) == Some(&crate::player::midi_out::DestinationState::Connected)
    });
    crate::mark_audio_thread();
    let mut block = [0.0f32; 1024];
    frame_clock();
    callback.fill_f32(&mut block);
    player.play(0, None, None).unwrap();
    let mut wrapped = false;
    // Stamped by frame (`frame_clock`): no pacing. The position is the callback's own count of
    // rendered samples, so the window below is decided by the block count.
    for k in 0..80 {
        callback.fill_f32(&mut block);
        // E sounds from 12 000; the loop goes on at about 15 000, ahead of its 24 000 end.
        if k == 29 {
            let at = player.position();
            assert!((QUARTER / 2..QUARTER).contains(&at), "{at}");
            player.set_loop(Some(transit_time::Range { start: 0, end: QUARTER })).unwrap();
        }
        wrapped |= k > 29 && player.position() < QUARTER / 2;
    }
    assert!(wrapped, "the transport never wrapped");
    // Lap 2's E has gone out at its stepped instant before the stop, as in the looped test.
    play_until(&clock, &[0x94, 64, 90], 2);
    player.stop().unwrap();
    for _ in 0..4 {
        callback.fill_f32(&mut block);
    }
    real_clock();
    transit_mix::unmark_audio_thread();
    // One whole pass takes Main's panic and the audio thread's Stop marker (both queued before it).
    clock.settle();
    let messages: Vec<Vec<u8>> = fake.sends(&key).iter().map(|s| s.message.clone()).collect();
    // Lap 1: C, C off, E. The wrap ends E; lap 2 starts C again.
    let expected_start: Vec<Vec<u8>> = vec![
        vec![0x94, 60, 100],
        vec![0x84, 60, 64],
        vec![0x94, 64, 90],
        vec![0x84, 64, 64],
        vec![0x94, 60, 100],
        vec![0x84, 60, 64],
        vec![0x94, 64, 90],
    ];
    assert_eq!(messages.get(..expected_start.len()), Some(&expected_start[..]), "{messages:x?}");
    // Every note-on is ended by Stop at the latest: E's off, then a reset from each release path.
    for pitch in [60u8, 64] {
        let ons = messages.iter().filter(|m| m[..2] == [0x94, pitch]).count();
        let offs = messages.iter().filter(|m| m[..2] == [0x84, pitch]).count();
        assert_eq!(ons, offs, "pitch {pitch} left sounding: {messages:x?}");
    }
    let reset = [vec![0xB4, 64, 0], vec![0xB4, 123, 0]];
    let expected_stop: Vec<Vec<u8>> = [vec![vec![0x84, 64, 64]], reset.to_vec(), reset.to_vec()].concat();
    assert_eq!(messages.get(expected_start.len()..), Some(&expected_stop[..]), "{messages:x?}");
    assert_eq!(player.midi_status().unwrap().output.late, 0, "a playback event went out after its deadline");
}
