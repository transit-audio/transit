//! What depends on a bank select, a program or a group of them that one of the output's limits refused
//! (#888): it is withheld and reported, never sent on another bank, until the channel is put right.
use super::chase_wire_tests::{Content, note_on};
use super::opening_tests::*;
use super::*;

/// A track's message or note on zero-based channel 0.
fn cc(at_ns: u64, number: u8, value: u8) -> OutEvent {
    message(BESIDE, at_ns, [0xB0, number, value])
}

fn program(at_ns: u64, value: u8) -> OutEvent {
    OutEvent { len: 2, ..message(BESIDE, at_ns, [0xC0, value, 0]) }
}

const LATER: u64 = B + 1_100 * MS;

/// `events` find the schedule full; then it has room again, at [`LATER`].
fn refused(events: impl IntoIterator<Item = OutEvent>) -> Scheduler {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [cc(B, 0, 1), cc(B, 32, 2), program(B, 7)]);
    s.at(B);
    fill_schedule(&mut s);
    push(&mut s, events);
    s.at(B);
    s.at(B + 1_000 * MS);
    s
}

/// Schedules events of another channel far ahead until no more may be scheduled.
fn fill_schedule(s: &mut Scheduler) {
    while s.worker.pending.len() < PENDING {
        let n = (PENDING - s.worker.pending.len()).min(3_000);
        push(s, (0..n).map(|k| message(APART, B + 1_000 * MS, [0xB9, 7, (k % 128) as u8])));
        s.at(B);
    }
}

/// The group a neighbor's program waits for arrives when 16,384 events are scheduled already.
#[test]
fn a_group_refused_at_the_schedule_limit_puts_no_waiting_program_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    let banks = |channels| OutEvent { kind: Kind::Banks { port: 7, clips: channels, live: channels }, track: OPENED, ..OutEvent::default() };
    push(&mut s, [banks(1), program(B, 40), note_on(BESIDE, B, 0, 70)]);
    s.at(B);
    fill_schedule(&mut s);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [banks(0)]);
    run(&mut s, B, B + 900 * MS);
    let got = patches(&on_wire(&s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(1), Some(2)])], "{got:?}");
}

/// The same limit, the opening's group whole before any program: a program that comes after there is room again.
#[test]
fn a_program_after_a_group_refused_at_the_schedule_limit_is_not_sent_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    fill_schedule(&mut s);
    push(&mut s, opening(B, 1, Content::Full));
    s.at(B);
    s.at(B + 1_000 * MS);
    push(&mut s, [program(B + 1_100 * MS, 40), note_on(BESIDE, B + 1_100 * MS, 0, 70)]);
    s.at(B + 1_100 * MS);
    run(&mut s, B + 1_100 * MS, B + 9_000 * MS);
    let got = patches(&on_wire(&s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(1), Some(2)])], "{got:?}");
}

/// The same limit, a track's own bank select.
#[test]
fn a_program_after_a_bank_select_refused_at_the_schedule_limit_is_not_sent_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    fill_schedule(&mut s);
    push(&mut s, [message(BESIDE, B, [0xB0, 0, 5]), message(BESIDE, B, [0xB0, 32, 6])]);
    s.at(B);
    s.at(B + 1_000 * MS);
    push(&mut s, [program(B + 1_100 * MS, 40), note_on(BESIDE, B + 1_100 * MS, 0, 70)]);
    s.at(B + 1_100 * MS);
    run(&mut s, B + 1_100 * MS, B + 9_000 * MS);
    let got = patches(&on_wire(&s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(5), Some(6)])], "{got:?}");
}

/// The program without its bank and its note are reported, another channel's program goes, and the
/// channel's next bank select puts it right.
#[test]
fn what_a_refused_bank_select_leaves_without_a_bank_is_reported_until_the_next_one() {
    let mut s = refused([cc(B, 0, 5)]);
    push(&mut s, [note_on(BESIDE, LATER, 0, 69), program(LATER, 40), note_on(BESIDE, LATER, 0, 70)]);
    push(&mut s, [OutEvent { len: 2, ..message(APART, LATER, [0xC9, 3, 0]) }, note_on(APART, LATER, 9, 80)]);
    push(&mut s, [cc(LATER + MS, 32, 6), program(LATER + MS, 41), note_on(BESIDE, LATER + MS, 0, 71)]);
    push(&mut s, [cc(LATER + 2 * MS, 0, 5), note_on(BESIDE, LATER + 2 * MS, 0, 72)]);
    push(&mut s, [program(LATER + 3 * MS, 42), note_on(BESIDE, LATER + 3 * MS, 0, 73)]);
    run(&mut s, LATER, LATER + 9_000 * MS);
    let wire = on_wire(&s);
    assert_eq!(patches(&wire, 0), [(69, Some(7), [Some(1), Some(2)]), (73, Some(42), [Some(5), Some(6)])]);
    assert_eq!(patches(&wire, 9), [(80, Some(3), [None; 2])]);
    assert_eq!(withheld(&s), 5, "programs 40 and 41, notes 70, 71 and 72");
}

/// A program or a group with one refused: the notes after it would sound on the program before.
#[test]
fn the_notes_after_a_refused_program_are_reported_until_the_next_one() {
    for event in [program(B, 40), located(B, [1, 2])] {
        let mut s = refused([event]);
        push(&mut s, [note_on(BESIDE, LATER, 0, 70), cc(LATER + MS, 0, 5), cc(LATER + MS, 32, 6)]);
        push(&mut s, [program(LATER + 2 * MS, 41), note_on(BESIDE, LATER + 2 * MS, 0, 71)]);
        run(&mut s, LATER, LATER + 9_000 * MS);
        assert_eq!(patches(&on_wire(&s), 0), [(71, Some(41), [Some(5), Some(6)])]);
        assert_eq!(withheld(&s), 1);
    }
}

/// A jump sends the state in force where it lands anew: what comes after it lacks nothing, what was
/// still to go before it does.
#[test]
fn a_jump_ends_what_a_refused_bank_select_left_open() {
    let mut s = refused([cc(B, 0, 5)]);
    push(&mut s, [program(LATER, 40), note_on(BESIDE, LATER, 0, 70)]);
    push(&mut s, [OutEvent { kind: Kind::Release, at_ns: LATER + 5 * MS, ..OutEvent::default() }]);
    push(&mut s, [program(LATER + 6 * MS, 41), note_on(BESIDE, LATER + 6 * MS, 0, 71)]);
    run(&mut s, LATER, LATER + 9_000 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(71, Some(41), [Some(1), Some(2)])]);
    assert_eq!(withheld(&s), 2);
}

/// A clip's own bank select, in the place of the group live input waited for, is refused: neither bank
/// comes.
#[test]
fn live_input_whose_clips_bank_was_refused_is_reported() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [live_banks(1)]);
    s.at(B);
    by_hand(&mut s, 40, 70);
    s.at(B);
    fill_schedule(&mut s);
    push(&mut s, [cc(B + MS, 0, 5), live_banks(0)]);
    run(&mut s, B, B + 9_000 * MS);
    assert_eq!(patches(&on_wire(&s), 0), []);
    assert_eq!(withheld(&s), 2);
}

/// The limit on what waits: a bank select refused there is lacked as one refused at the schedule's.
#[test]
fn a_program_after_a_bank_select_refused_among_what_waits_is_not_sent_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    let banks = |channels| OutEvent { kind: Kind::Banks { port: 7, clips: channels, live: channels }, track: OPENED, ..OutEvent::default() };
    push(&mut s, [banks(1), program(B, 40)]);
    s.at(B);
    while s.worker.waiting.len() < PENDING {
        let n = (PENDING - s.worker.waiting.len()).min(3_000);
        push(&mut s, (0..n).map(|k| cc(B, 7, (k % 128) as u8)));
        s.at(B);
    }
    push(&mut s, [cc(B, 0, 5), banks(0)]);
    s.at(B);
    push(&mut s, [program(B + 60_000 * MS, 41), note_on(BESIDE, B + 60_000 * MS, 0, 71)]);
    run(&mut s, B, B + 70_000 * MS);
    assert_eq!(patches(&on_wire(&s), 0), []);
    assert_eq!(withheld(&s), 2);
}

/// A bank and program group that goes out puts right what was refused before it.
#[test]
fn a_restored_group_puts_a_refused_bank_select_right() {
    let mut s = refused([cc(B, 0, 5)]);
    // The line is free again: 16,384 messages take it 16 seconds.
    let free = LATER + 20_000 * MS;
    push(&mut s, [program(LATER, 40), located(free, [8, 9])]);
    push(&mut s, [note_on(BESIDE, free + 20 * MS, 0, 70), program(free + 30 * MS, 41), note_on(BESIDE, free + 30 * MS, 0, 71)]);
    run(&mut s, LATER, free + 9_000 * MS);
    let bank = [Some(8), Some(9)];
    assert_eq!(patches(&on_wire(&s), 0), [(70, Some(5), bank), (71, Some(41), bank)]);
    assert_eq!(withheld(&s), 1, "program 40");
}

/// The report names the lost bank or program change, which lasts, also where the track and port were
/// reported for another reason before: one entry for each. The report takes no way through a ring.
#[test]
fn the_report_says_that_a_bank_or_program_change_was_lost() {
    let mut s = refused([cc(B, 0, 5)]);
    let place = s.worker.tracks.iter().position(|t| t.key == BESIDE).unwrap();
    s.worker.withhold(place, WithheldWhy::Restoring);
    for (k, waits) in [program(LATER, 40), note_on(BESIDE, LATER, 0, 70)].into_iter().enumerate() {
        s.worker.withheld_on.iter_mut().for_each(|w| w.3 = WithheldWhy::Restoring);
        push(&mut s, [waits]);
        s.at(LATER + k as u64);
        s.worker.withhold(place, WithheldWhy::Busy);
        assert_eq!(s.worker.withheld_on, [(s.worker.run, BESIDE, 0, WithheldWhy::PatchRefused)]);
    }
}

/// What is refused on one port holds nothing back on the same channel of another.
#[test]
fn a_bank_select_refused_on_one_port_holds_back_nothing_on_another() {
    let mut s = Scheduler::new(|key| [BESIDE, APART].map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec());
    let other = s.fake.add_output("Other OUT");
    s.worker.set_destinations(vec![
        destination(BESIDE, &s.key, MidiOutChannel::AsRecorded, 0),
        destination(APART, &other, MidiOutChannel::AsRecorded, 0),
    ]);
    fill_schedule(&mut s);
    push(&mut s, [cc(B, 0, 5)]);
    s.at(B);
    s.at(B + 1_000 * MS);
    let there = |bytes: [u8; 3], len| OutEvent { len, ..message(APART, LATER, bytes) };
    push(&mut s, [program(LATER, 40), note_on(BESIDE, LATER, 0, 70), there([0xC0, 41, 0], 2), there([0x90, 71, 100], 3)]);
    run(&mut s, LATER, LATER + 9_000 * MS);
    assert_eq!(patches(&on_wire(&s), 0), []);
    assert_eq!(withheld(&s), 2);
    let sent: Vec<_> = s.clock.sent_to("Other OUT").into_iter().map(|(_, m)| m).filter(|m| m[0] & 0x0F == 0).collect();
    assert_eq!(sent, [vec![0xC0, 41], vec![0x90, 71, 100]]);
}

/// The player's bank select finds the schedule full; what a hand plays 20 seconds later, on a free line and
/// with `then` between the two, sounds on that bank or is withheld.
fn live_bank_refused(then: &[OutEvent]) {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [cc(B, 0, 1), cc(B, 32, 2), program(B, 7)]);
    s.at(B);
    fill_schedule(&mut s);
    for bank in [[0xB0, 0, 5], [0xB0, 32, 6]] {
        assert!(s.echo.push(message(BESIDE, 0, bank)));
    }
    s.at(B);
    s.at(B + 1_000 * MS);
    push(&mut s, then.iter().copied());
    s.at(LATER);
    plays_on_its_bank(&mut s);
}

fn plays_on_its_bank(s: &mut Scheduler) {
    let free = LATER + 20_000 * MS;
    run(s, LATER, free);
    by_hand(s, 40, 70);
    run(s, free, free + 1_000 * MS);
    let got = patches(&on_wire(s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(5), Some(6)])], "{got:?}");
}

#[test]
fn a_program_played_after_a_live_bank_select_the_output_refused_is_not_sent_on_another_bank() {
    live_bank_refused(&[]);
}

#[test]
#[ignore = "known defect (#931): a jump ends the output's memory of a live bank select it refused, and no chase sends that again, so the next live program goes out on the bank before"]
fn a_live_bank_select_the_output_refused_is_not_forgotten_at_a_jump() {
    live_bank_refused(&[OutEvent { kind: Kind::Release, at_ns: LATER, ..OutEvent::default() }]);
}

#[test]
#[ignore = "known defect (#931): Stop clears the output's memory of a live bank select it refused, so the next live program goes out on the bank before"]
fn a_live_bank_select_the_output_refused_is_not_forgotten_at_a_stop() {
    live_bank_refused(&[OutEvent { kind: Kind::Stop, ..OutEvent::default() }]);
}

#[test]
#[ignore = "known defect (#931): when live input's own ring to the output refuses a live bank select, nobody remembers it, so the next live program goes out on the bank before"]
fn a_live_bank_select_its_own_ring_refused_puts_no_program_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [cc(B, 0, 1), cc(B, 32, 2), program(B, 7)]);
    s.at(B);
    while s.echo.push(message(BESIDE, 0, [0xB0, 1, 3])) {}
    for bank in [[0xB0, 0, 5], [0xB0, 32, 6]] {
        assert!(!s.echo.push(message(BESIDE, 0, bank)));
    }
    s.at(B + MS);
    plays_on_its_bank(&mut s);
}

/// The player's bank and program, or a clip's, find the schedule full, and a note by hand is reported for
/// it: the notice is up. Then `then`, and a note by hand after it.
fn after_the_notice(by_hand: bool, then: &[OutEvent]) -> (Scheduler, u64) {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [cc(B, 0, 1), cc(B, 32, 2), program(B, 7)]);
    s.at(B);
    fill_schedule(&mut s);
    let refused = [cc(B, 0, 5), cc(B, 32, 6), program(B, 40)];
    if by_hand {
        refused.into_iter().for_each(|e| assert!(s.echo.push(OutEvent { at_ns: 0, ..e })));
    } else {
        push(&mut s, refused);
    }
    s.at(B);
    s.at(B + 1_000 * MS);
    let free = LATER + 20_000 * MS;
    run(&mut s, LATER, free);
    assert!(s.echo.push(message(BESIDE, 0, [0x90, 69, 100])));
    s.at(free);
    assert_eq!(s.worker.withheld_on, [(s.worker.run, BESIDE, 0, WithheldWhy::PatchRefused)]);
    push(&mut s, then.iter().copied());
    s.at(free + MS);
    (s, free + 2 * MS)
}

const STOP: OutEvent = OutEvent { kind: Kind::Stop, track: 0, at_ns: 0, bytes: [0; 3], len: 0, delay_ns: 0 };

fn hand_plays_on_the_lost_patch(by_hand: bool) {
    let (mut s, at) = after_the_notice(by_hand, &[STOP]);
    assert!(s.echo.push(message(BESIDE, 0, [0x90, 70, 100])));
    run(&mut s, at, at + 100 * MS);
    let got = patches(&on_wire(&s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(5), Some(6)])], "{got:?}");
}

#[test]
#[ignore = "known defect (#931): Stop clears the output's memory of a live program it refused, so notes played after it sound on the program before; the notice for it warns of that"]
fn after_a_stop_hand_playing_is_not_on_the_patch_before_a_refused_live_one() {
    hand_plays_on_the_lost_patch(true);
}

#[test]
#[ignore = "known defect (#931): Stop clears the output's memory of a clip's program it refused, so notes played before the next start sound on the program before; the notice for it warns of that"]
fn after_a_stop_hand_playing_is_not_on_the_patch_before_a_clips_refused_one() {
    hand_plays_on_the_lost_patch(false);
}

/// What the notice asks for: with bank and program selected again the notes sound on them, at once and
/// after a jump or a Stop.
#[test]
fn a_lost_patch_selected_again_is_right_also_after_a_jump_or_a_stop() {
    let jump = OutEvent { kind: Kind::Release, at_ns: LATER + 20_000 * MS, ..OutEvent::default() };
    for then in [&[][..], &[jump], &[STOP]] {
        let (mut s, at) = after_the_notice(true, then);
        for e in [cc(0, 0, 5), cc(0, 32, 6)] {
            assert!(s.echo.push(e));
        }
        by_hand(&mut s, 40, 70);
        run(&mut s, at, at + 100 * MS);
        assert_eq!(patches(&on_wire(&s), 0), [(70, Some(40), [Some(5), Some(6)])]);
    }
}
