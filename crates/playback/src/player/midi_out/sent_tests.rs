//! The output thread's record of what each port was last successfully sent (ADR 0071 C2, quiet
//! wraps): written only after a successful send, in the thread's own send order, whatever sent it;
//! cleared when the device's state is unknown. And the chase's restoration messages decided there,
//! at send time. The scheduler runs synchronously on a clock the test sets, on fake ports only.
use super::*;

/// A program change (two bytes) for `track` stamped `at_ns`.
fn program(track: u64, at_ns: u64, channel: u8, value: u8) -> OutEvent {
    OutEvent { kind: Kind::Message, track, at_ns, bytes: [0xC0 | channel, value, 0], len: 2, delay_ns: 0 }
}

/// A chase message for `track`, quiet (a wrap's) or not.
fn restore(track: u64, at_ns: u64, bytes: [u8; 3], quiet: bool) -> OutEvent {
    OutEvent { kind: Kind::Restore { quiet }, ..message(track, at_ns, bytes) }
}

/// A chase's bank and program group on `channel` for `track`.
fn restore_patch(track: u64, at_ns: u64, channel: u8, group: transit_mix::BankProgram, quiet: bool) -> OutEvent {
    OutEvent { kind: Kind::RestorePatch { quiet, group }, ..message(track, at_ns, [0xB0 | channel, 0, 0]) }
}

const B: u64 = 1_000 * MS;

#[test]
fn the_record_follows_the_send_order_not_the_push_order() {
    // Three tracks on one channel, equal timing, pushed track by track in one block: A writes bank 2
    // at 150 us and bank 3 at 350 us, B program 5 at 250 us, C bank 1 at 50 us. The device hears
    // bank 1, bank 2, program 5, bank 3: program 5 went out from bank 2, and 3 is latched.
    let mut s = Scheduler::new(|key| (1..=3).map(|t| destination(t, key, MidiOutChannel::Channel(0), 0)).collect());
    let us = 1_000;
    for e in [
        message(1, B + 150 * us, [0xB0, 0, 2]),
        message(1, B + 350 * us, [0xB0, 0, 3]),
        program(2, B + 250 * us, 0, 5),
        message(3, B + 50 * us, [0xB0, 0, 1]),
    ] {
        assert!(s.playback.push(e));
    }
    let wire = s.at(B + MS);
    assert_eq!(wire, [vec![0xB0, 0, 1], vec![0xB0, 0, 2], vec![0xC0, 5], vec![0xB0, 0, 3]]);
    let key = s.key.clone();
    let patch = s.state(&key).unwrap().patch(0);
    assert_eq!((patch.bank_at_program(0), patch.program(), patch.bank(0)), (Some(2), Some(5), Some(3)));
}

#[test]
fn a_value_the_deadline_clamp_holds_back_is_recorded_after_the_one_it_follows() {
    // Delay compensation drops between two writes of one track: modulation 20 stamped 22 ms ahead,
    // then 90 stamped 5 ms ahead. The thread clamps 90 behind 20 and sends both at 22 ms: the
    // device ends at 90, and so does the record.
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    assert!(s.playback.push(message(1, B + 22 * MS, [0xB0, 1, 20])));
    assert!(s.playback.push(message(1, B + 5 * MS, [0xB0, 1, 90])));
    assert_eq!(s.at(B), Vec::<Vec<u8>>::new());
    assert_eq!(s.at(B + 22 * MS), [vec![0xB0, 1, 20], vec![0xB0, 1, 90]]);
    let key = s.key.clone();
    assert!(s.holds(&key, &[0xB0, 1, 90]) && !s.holds(&key, &[0xB0, 1, 20]));
}

#[test]
fn a_zero_stamp_is_recorded_when_it_is_sent() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    assert!(s.playback.push(message(1, 0, [0xB0, 7, 100])));
    assert_eq!(s.at(B), [vec![0xB0, 7, 100]]);
    let key = s.key.clone();
    assert!(s.holds(&key, &[0xB0, 7, 100]));
}

#[test]
fn playback_a_jump_discards_is_never_recorded() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    assert!(s.playback.push(message(1, B, [0xB0, 1, 20])));
    assert!(s.playback.push(message(1, B + 5 * MS, [0xB0, 1, 90])));
    assert!(s.playback.push(OutEvent { kind: Kind::Release, at_ns: B + 2 * MS, ..OutEvent::default() }));
    assert_eq!(s.at(B + 10 * MS), [vec![0xB0, 1, 20]]);
    let key = s.key.clone();
    assert!(s.holds(&key, &[0xB0, 1, 20]), "the discarded 90 was never sent");
}

#[test]
fn echo_and_generated_releases_are_recorded_on_the_resolved_channel() {
    // Live input on channel 1 goes out on the destination's channel 4; playback presses sustain and
    // the wrap's release lifts it.
    let mut s = Scheduler::new(|key| vec![destination(4, key, MidiOutChannel::Channel(3), 0)]);
    let key = s.key.clone();
    assert!(s.playback.push(message(4, B, [0xB3, 1, 20])));
    assert!(s.playback.push(message(4, B, [0xB3, 64, 127])));
    s.at(B);
    assert!(s.echo.push(message(4, 0, [0xB0, 1, 70])));
    assert!(s.playback.push(OutEvent { kind: Kind::Release, at_ns: B + MS, ..OutEvent::default() }));
    assert_eq!(s.at(B + MS)[2..], [vec![0xB3, 64, 0], vec![0xB3, 1, 70]]);
    assert!(s.holds(&key, &[0xB3, 1, 70]), "the echo replaced playback's 20");
    assert!(!s.holds(&key, &[0xB0, 1, 70]), "on the resolved channel only");
    assert!(s.holds(&key, &[0xB3, 64, 0]), "the release's pedal-up");
}

#[test]
fn stop_forgets_every_port_and_the_panic_records_its_releases() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    let a = s.key.clone();
    let b = s.fake.add_output("Other OUT");
    s.worker.set_destinations(vec![destination(1, &a, MidiOutChannel::Channel(0), 0), destination(2, &b, MidiOutChannel::Channel(0), 0)]);
    for t in [1, 2] {
        assert!(s.playback.push(message(t, B, [0xB0, 1, 20])));
        assert!(s.playback.push(message(t, B, [0xB0, 64, 127])));
    }
    s.at(B);
    s.worker.panic_now();
    for key in [&a, &b] {
        assert!(s.holds(key, &[0xB0, 1, 20]), "the panic keeps what it does not change");
        assert!(s.holds(key, &[0xB0, 64, 0]), "the panic's pedal-up was sent");
    }
    assert!(s.playback.push(OutEvent { kind: Kind::Stop, ..OutEvent::default() }));
    s.at(B + MS);
    for key in [&a, &b] {
        assert!(!s.holds(key, &[0xB0, 1, 20]) && !s.holds(key, &[0xB0, 64, 0]), "forgotten at Stop");
    }
}

#[test]
fn a_program_change_makes_the_channels_controllers_unknown_so_a_wrap_sends_them_again() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    let key = s.key.clone();
    assert!(s.playback.push(message(1, B, [0xB0, 74, 60])));
    assert!(s.playback.push(program(1, B, 0, 7)));
    s.at(B);
    assert!(!s.holds(&key, &[0xB0, 74, 60]), "the patch may have loaded its own filter");
    assert!(s.playback.push(restore(1, B + MS, [0xB0, 74, 60], true)));
    assert_eq!(s.at(B + MS).last().unwrap(), &vec![0xB0, 74, 60], "the wrap restores it");
}

/// The port `key` in the worker's table, present or not.
fn port_state(s: &Scheduler, key: &PortKey) -> DestinationState {
    s.worker.ports.iter().find(|p| p.key == *key).map(|p| p.state.clone()).unwrap()
}

#[test]
fn a_lost_or_reopened_port_starts_unknown_and_other_ports_keep_theirs() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    let a = s.key.clone();
    let b = s.fake.add_output("Other OUT");
    s.worker.set_destinations(vec![destination(1, &a, MidiOutChannel::Channel(0), 0), destination(2, &b, MidiOutChannel::Channel(0), 0)]);
    for t in [1, 2] {
        assert!(s.playback.push(message(t, B, [0xB0, 1, 20])));
    }
    s.at(B);
    s.worker.poll_ports();
    s.fake.remove_output(&a);
    s.worker.poll_ports();
    assert_eq!(port_state(&s, &a), DestinationState::Missing);
    assert!(!s.holds(&a, &[0xB0, 1, 20]), "a lost port is unknown");
    assert!(s.holds(&b, &[0xB0, 1, 20]), "the other port keeps its record");
    // It comes back: opened again, still unknown; a wrap's chase then sends the value.
    s.fake.add_output_with_id(&a.name, &a.id);
    s.worker.poll_ports();
    assert_eq!(port_state(&s, &a), DestinationState::Connected);
    assert!(!s.holds(&a, &[0xB0, 1, 20]), "nothing from before the reopen");
    assert!(s.playback.push(restore(1, B + MS, [0xB0, 1, 20], true)));
    s.at(B + MS);
    assert!(s.holds(&a, &[0xB0, 1, 20]), "the wrap restored the reopened device");
}

#[test]
fn a_quiet_restore_is_skipped_when_the_port_has_the_value_and_a_locates_never_is() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    assert!(s.playback.push(message(1, B, [0xB0, 1, 20])));
    assert_eq!(s.at(B).len(), 1);
    assert!(s.playback.push(restore(1, B + MS, [0xB0, 1, 20], true)));
    assert!(s.playback.push(restore(1, B + MS, [0xB0, 7, 100], true)));
    assert_eq!(s.at(B + MS)[1..], [vec![0xB0, 7, 100]], "a wrap skips what the port has");
    assert!(s.playback.push(restore(1, B + 2 * MS, [0xB0, 1, 20], false)));
    assert_eq!(s.at(B + 2 * MS)[2..], [vec![0xB0, 1, 20]], "a locate sends everything");
}

#[test]
fn a_restore_is_an_ordinary_message_that_holds_the_pedal_for_the_next_release() {
    // A chased pedal-down is held state: the next wrap's release lifts it. A chased pedal-up takes
    // no release reserve.
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    assert!(s.playback.push(restore(1, B, [0xB0, 64, 127], false)));
    s.at(B);
    assert!(s.playback.push(OutEvent { kind: Kind::Release, at_ns: B + MS, ..OutEvent::default() }));
    assert_eq!(s.at(B + MS), [vec![0xB0, 64, 127], vec![0xB0, 64, 0]]);
    assert!(!restore(1, B, [0xB0, 64, 0], false).protected(), "a chased pedal-up is ordinary");
    assert!(message(1, B, [0xB0, 64, 0]).protected(), "playback's own pedal-up keeps the reserve");
}

#[test]
fn a_restored_group_reloads_only_when_the_patch_differs_and_is_decided_at_its_send_time() {
    let group = transit_mix::BankProgram { selecting: [Some(1), None], program: Some(5), latch: [Some(1), None] };
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(2), 0)]);
    // A locate's group goes whole.
    assert!(s.playback.push(restore_patch(1, B, 2, group, false)));
    assert_eq!(s.at(B), [vec![0xB2, 0, 1], vec![0xC2, 5]]);
    // A wrap with the patch sounding: nothing.
    assert!(s.playback.push(restore_patch(1, B + MS, 2, group, true)));
    assert_eq!(s.at(B + MS).len(), 2, "no reload of the patch already sounding");
    // Playback changed the latch alone, then a wrap: only the latch is restored.
    assert!(s.playback.push(message(1, B + 2 * MS, [0xB2, 0, 3])));
    assert!(s.playback.push(restore_patch(1, B + 3 * MS, 2, group, true)));
    assert_eq!(s.at(B + 3 * MS)[2..], [vec![0xB2, 0, 3], vec![0xB2, 0, 1]]);
    // Playback selected another program: the wrap reloads the whole group.
    assert!(s.playback.push(program(1, B + 4 * MS, 2, 9)));
    assert!(s.playback.push(restore_patch(1, B + 5 * MS, 2, group, true)));
    assert_eq!(s.at(B + 5 * MS)[4..], [vec![0xC2, 9], vec![0xB2, 0, 1], vec![0xC2, 5]]);
}

#[test]
fn a_track_release_drops_its_pending_restoration() {
    // Stale restoration is invalidated by a jump: a release drops pending playback at or after it,
    // the chase's included.
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::Channel(0), 0)]);
    assert!(s.playback.push(restore(1, B + 5 * MS, [0xB0, 1, 20], false)));
    assert!(s.playback.push(OutEvent { kind: Kind::Release, at_ns: B + 2 * MS, ..OutEvent::default() }));
    assert_eq!(s.at(B + 10 * MS), Vec::<Vec<u8>>::new());
}
