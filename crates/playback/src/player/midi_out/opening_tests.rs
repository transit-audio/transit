//! What a hardware track that becomes heard while playing (#888) costs the tracks beside it, in time on
//! the wire of a DIN port (31.25 kbaud, 320 us a byte): each neighbor's message starts at its own
//! instant, or behind the one message already leaving. The opened track pays: its notes wait for its
//! state within [`RESTORE_BOUND_NS`], or are withheld and reported. No hardware MIDI is opened.
use super::chase_wire_tests::{Content, burst, note_on};
use super::*;

const B: u64 = 1_000 * MS;
const BYTE_NS: u64 = 320_000;
/// The longest channel message: what a neighbor may have ahead of it.
const MESSAGE_NS: u64 = 3 * BYTE_NS;

/// The opened track, and one beside it.
const OPENED: u64 = 1;
const BESIDE: u64 = 2;
/// One on a channel of its own.
const APART: u64 = 3;

/// Both tracks on one DIN port.
fn port() -> Scheduler {
    Scheduler::new(|key| [OPENED, BESIDE].map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec())
}

/// The state of `channels` channels of `content` for the opened track at `at_ns`, as the audio side
/// pushes it for a track that became heard, and the marker behind it.
fn opening(at_ns: u64, channels: u8, content: Content) -> Vec<OutEvent> {
    let mut out: Vec<OutEvent> = burst(OPENED, at_ns, channels, content).into_iter().map(|e| OutEvent { delay_ns: YIELDS, ..e }).collect();
    out.push(OutEvent { kind: Kind::Opened, track: OPENED, ..OutEvent::default() });
    out
}

fn push(s: &mut Scheduler, events: impl IntoIterator<Item = OutEvent>) {
    for e in events {
        assert!(s.playback.push(e));
    }
}

/// The worker's passes from `from` to `until`, each at the instant it asks to be woken.
fn run(s: &mut Scheduler, from: u64, until: u64) {
    let mut now = from;
    loop {
        s.at(now);
        match s.worker.next_due().map(|due| due.max(now + 1)).filter(|&due| due <= until) {
            Some(due) => now = due,
            None => return,
        }
    }
}

/// Every message with the instant its first byte left: a serial line, each behind the one before.
fn on_wire(s: &Scheduler) -> Vec<(u64, Vec<u8>)> {
    let mut free = 0;
    let start = |(at, m): (u64, Vec<u8>)| {
        let start = at.max(free);
        free = start + m.len() as u64 * BYTE_NS;
        (start, m)
    };
    s.clock.sent_to("Synth OUT").into_iter().map(start).collect()
}

fn withheld(s: &Scheduler) -> u64 {
    s.worker.counters.withheld.load(Ordering::Relaxed)
}

/// The instants on the wire of `events`, each at most one message after its own; in their order.
fn on_time(wire: &[(u64, Vec<u8>)], events: &[OutEvent]) {
    let mut last = 0;
    for e in events {
        let place = wire.iter().skip(last).position(|(_, m)| m == e.message()).map(|k| last + k);
        let place = place.unwrap_or_else(|| panic!("{:x?} is missing or out of order: {wire:x?}", e.message()));
        let late = wire[place].0.checked_sub(e.at_ns).expect("never early");
        assert!(late <= MESSAGE_NS, "{:x?} is {late} ns late: {wire:x?}", e.message());
        last = place + 1;
    }
}

/// A neighbor on the opened track's own channel, and one on another channel: a note on the opening's
/// very instant, and one while the state is leaving. The opened track's note plays behind its state,
/// or (a state of 6.4 ms) is withheld.
#[test]
fn a_neighbors_notes_go_out_ahead_of_an_openings_state() {
    for channel in [0, 5] {
        for (content, plays) in [(Content::Small, true), (Content::Full, false)] {
            let mut s = port();
            let beside = [note_on(BESIDE, B, channel, 70), note_on(BESIDE, B + 2 * MS, channel, 71)];
            push(&mut s, opening(B, 1, content));
            push(&mut s, [note_on(OPENED, B, 0, 60)]);
            push(&mut s, beside);
            run(&mut s, B, B + 50 * MS);
            let wire = on_wire(&s);
            on_time(&wire, &beside);
            let own = wire.iter().position(|(_, m)| m[..] == [0x90, 60, 100]);
            let state = wire.iter().rposition(|(_, m)| m[..] == [0xB0, 74, 90]).unwrap();
            assert_eq!(own.is_some(), plays, "channel {channel}: {wire:x?}");
            if let Some(own) = own {
                assert!(state < own, "behind its state: {wire:x?}");
                assert!(wire[own].0 - B <= RESTORE_BOUND_NS);
            }
            assert_eq!(withheld(&s), u64::from(!plays));
            assert!(s.worker.withheld_on.iter().all(|w| w.1 == OPENED), "only the opened track pays");
        }
    }
}

/// A neighbor's controllers on the opened track's channel, one every 2 ms, a note after every other:
/// all in order and on time. A value it wrote after the opening stands: the older one does not follow.
#[test]
fn a_neighbors_controller_stream_keeps_its_order_and_time() {
    let mut s = port();
    push(&mut s, opening(B, 1, Content::Full));
    let beside: Vec<OutEvent> = (0..12u8)
        .map(|k| {
            let at = B + u64::from(k) * 2 * MS;
            if k % 3 == 2 { note_on(BESIDE, at, 0, 70 + k) } else { message(BESIDE, at, [0xB0, 74, k]) }
        })
        .collect();
    push(&mut s, beside.clone());
    run(&mut s, B, B + 50 * MS);
    let wire = on_wire(&s);
    on_time(&wire, &beside);
    assert!(!wire.iter().any(|(_, m)| m[..] == [0xB0, 74, 90]), "the opening's older filter value is not sent: {wire:x?}");
    assert_eq!(wire.len(), beside.len() + 6, "the rest of the state goes: {wire:x?}");
    assert_eq!(withheld(&s), 0);
}

/// The most a neighbor's bank select or program waits for an opening on its channel: a message on the
/// wire and the opening's whole bank and program group, 3.52 ms.
const GROUP_WAIT_NS: u64 = MESSAGE_NS + (3 + 3 + 2) * BYTE_NS;

/// A program of the track beside the opened one.
fn program(at_ns: u64, channel: u8) -> OutEvent {
    OutEvent { len: 2, ..message(BESIDE, at_ns, [0xC0 | channel, 40, 0]) }
}

/// A neighbor's program on the opened track's channel, at every tenth of a millisecond of the
/// opening's state (of one channel and of three): the opening's bank and program leave whole, on one
/// side of it, so neither program lands on the other's bank. It waits for no more than the message on
/// the wire and that group (and what comes due meanwhile on other channels), its note goes right behind
/// it, and a track on another channel, with notes due while the program waits, never has more than
/// one message ahead of it that would not be there without the opening.
#[test]
fn a_neighbors_program_never_splits_an_openings_bank_and_program() {
    const { assert!(GROUP_WAIT_NS == 3_520_000 && GROUP_WAIT_NS < RESTORE_BOUND_NS) };
    let mut longest = 0;
    for channels in [1, 3] {
        for (tenth, live, busy) in (0..60u64).flat_map(|t| [(t, false, 0), (t, false, 2), (t, true, 0), (t, true, 2)]) {
            let channel = channels - 1;
            let at = B + tenth * MS / 10;
            let beside = [program(at, channel), note_on(BESIDE, at, channel, 70)];
            let apart: Vec<OutEvent> = (1..=busy).map(|k| note_on(APART, at + k * MESSAGE_NS + k, 9, 80 + k as u8)).collect();
            let played = |opens: bool| {
                let mut s = Scheduler::new(|key| [OPENED, BESIDE, APART].map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec());
                push(&mut s, opening(B, channels, Content::Full).into_iter().filter(|_| opens));
                push(&mut s, beside.into_iter().filter(|_| !live));
                push(&mut s, apart.clone());
                run(&mut s, B, at - u64::from(live && at > B));
                beside.into_iter().filter(|_| live).for_each(|e| assert!(s.echo.push(e)));
                run(&mut s, at, B + 100 * MS);
                assert_eq!(withheld(&s), 0);
                on_wire(&s)
            };
            let (wire, alone) = (played(true), played(false));
            let case = format!("{channels} channels, program at {tenth}, live {live}, {busy} notes apart: {wire:x?}");
            let on: Vec<(u64, &[u8])> = wire.iter().filter(|(_, m)| m[0] & 0x0F == channel).map(|(t, m)| (*t, &m[..])).collect();
            let place = |m: &[u8]| on.iter().position(|(_, o)| *o == m).unwrap_or_else(|| panic!("{m:x?} is missing, {case}"));
            let (bank, own) = (place(&[0xB0 | channel, 0, 1]), place(&[0xC0 | channel, 40]));
            assert_eq!([on[bank + 1].1, on[bank + 2].1], [&[0xB0 | channel, 32, 2][..], &[0xC0 | channel, 5]], "whole, {case}");
            assert_eq!(on[own + 1].1, [0x90 | channel, 70, 100], "its note on its program, {case}");
            assert!(bank < own, "the older program is not the last one, {case}");
            let late = on[own].0 - at;
            assert!(late <= GROUP_WAIT_NS + busy * MESSAGE_NS, "{late} ns late, {case}");
            if busy == 0 {
                longest = longest.max(late);
            }
            for e in &apart {
                let start = |wire: &[(u64, Vec<u8>)]| wire.iter().find(|(_, m)| m[..] == *e.message()).expect("it plays").0;
                let costs = start(&wire).saturating_sub(start(&alone));
                assert!(costs <= MESSAGE_NS, "{costs} ns later on another channel than without the opening, {case}");
            }
        }
    }
    assert!(longest > GROUP_WAIT_NS - MS / 5, "the longest wait is met: {longest}");
}

/// Two tracks heard at once on one channel, their state sent once, with the first; the first leaves the
/// port at each half millisecond of it. The second's note still plays behind that whole state, and a
/// track on another channel has at most one message ahead of its notes.
#[test]
fn a_track_that_leaves_hands_the_state_another_waits_for_to_it() {
    for half in 0..8u64 {
        let mut s = Scheduler::new(|key| [OPENED, BESIDE, APART].map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec());
        push(&mut s, opening(B, 1, Content::Small));
        push(&mut s, [OutEvent { kind: Kind::Opened, track: BESIDE, ..OutEvent::default() }, note_on(BESIDE, B, 0, 60)]);
        let at = B + half * MS / 2;
        let apart = [note_on(APART, at, 9, 80), note_on(APART, at + 2 * MS, 9, 81)];
        push(&mut s, apart);
        run(&mut s, B, at);
        let i = s.worker.tracks.iter().position(|t| t.key == OPENED).unwrap();
        s.worker.leave(i, &OutEvent { at_ns: at, ..OutEvent::default() });
        run(&mut s, at, B + 50 * MS);
        let wire = on_wire(&s);
        on_time(&wire, &apart);
        let own = wire.iter().position(|(_, m)| m[..] == [0x90, 60, 100]).expect("the second track's note plays");
        assert!(!s.worker.tracks.iter().any(Track::left), "the first one left");
        // After the note only the pedal the first one had put down, which it lifts as it leaves.
        assert!(wire[own + 1..].iter().all(|(_, m)| m[0] & 0x0F != 0 || m[..] == [0xB0, 64, 0]), "{half}: {wire:x?}");
        assert!(wire[..own].iter().any(|(_, m)| m[..] == [0xB0, 74, 90]), "behind the state, {half}: {wire:x?}");
        assert_eq!(withheld(&s), 0);
    }
}

/// A route that ends while its live program waits for an opening's group: the program is not lost, and
/// nothing of the route sounds after its release.
#[test]
fn a_live_route_that_ends_while_its_program_waits_leaves_nothing_sounding() {
    let mut s = port();
    push(&mut s, opening(B, 1, Content::Full));
    run(&mut s, B, B + MS);
    for e in [program(B + MS, 0), note_on(BESIDE, B + MS, 0, 70)] {
        assert!(s.echo.push(e));
    }
    s.at(B + MS + 1);
    s.worker.release_echo(BESIDE, 1);
    run(&mut s, B + MS + 2, B + 50 * MS);
    let wire: Vec<Vec<u8>> = on_wire(&s).into_iter().map(|(_, m)| m).collect();
    let place = |m: &[u8]| wire.iter().position(|w| w == m).unwrap_or_else(|| panic!("{m:x?} is missing: {wire:x?}"));
    assert!(place(&[0xC0, 5]) < place(&[0xC0, 40]) && place(&[0x90, 70, 100]) < place(&[0x80, 70, 64]), "{wire:x?}");
}

/// The state of four channels in pieces, a block (5 ms) apart, with a neighbor's note every 3 ms on
/// each of two channels: every one on time; the opened track's note after the last piece waits for it.
#[test]
fn a_state_that_spans_blocks_costs_its_neighbors_nothing() {
    let mut s = port();
    let block = 5 * MS;
    let mut beside = Vec::new();
    for k in 0..4u64 {
        let at = B + k * block;
        let mut piece = opening(at, 4, Content::Small);
        // The k-th channel's part of it.
        piece.retain(|e| e.kind == Kind::Opened || u64::from(e.bytes[0] & 0x0F) == k);
        push(&mut s, piece);
        if k == 3 {
            push(&mut s, [note_on(OPENED, at, 3, 60)]);
        }
        let notes: Vec<OutEvent> = (0..10u64)
            .map(|n| (n, B + n * 3 * MS))
            .filter(|(_, t)| (at..at + block).contains(t))
            .map(|(n, t)| note_on(BESIDE, t, if n % 2 == 0 { 3 } else { 9 }, 70 + n as u8))
            .collect();
        push(&mut s, notes.clone());
        beside.extend(notes);
        run(&mut s, at, at + block - 1);
    }
    run(&mut s, B + 4 * block, B + 100 * MS);
    let wire = on_wire(&s);
    assert_eq!(beside.len(), 7);
    on_time(&wire, &beside);
    let own = wire.iter().position(|(_, m)| m[..] == [0x93, 60, 100]).expect("the opened track's note plays");
    assert!(wire.iter().skip(own).all(|(_, m)| m[0] & 0x0F != 3 || m[0] & 0xF0 == 0x90), "behind its whole state: {wire:x?}");
    assert_eq!(withheld(&s), 0);
}

/// Two jumps' restorations of one channel in one late pass (two recording latches), a note behind each:
/// each note goes on its own jump's state.
#[test]
fn a_channel_restored_twice_in_one_late_pass_keeps_each_note_on_its_own_state() {
    let mut s = port();
    let state = |at, value| OutEvent { kind: Kind::Restore { quiet: false }, ..message(OPENED, at, [0xB0, 74, value]) };
    push(&mut s, [state(B, 10), note_on(OPENED, B, 0, 60), state(B + MS, 20), note_on(OPENED, B + MS, 0, 61)]);
    assert_eq!(s.at(B + 2 * MS), [[0xB0, 74, 10], [0x90, 60, 100], [0xB0, 74, 20], [0x90, 61, 100]]);
}

/// A jump while an opening's state is still leaving: nothing older follows the jump's own state, and
/// the opened track's note that waited is reported.
#[test]
fn a_jump_ends_what_an_opening_still_owes() {
    let mut s = port();
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [note_on(OPENED, B, 0, 60)]);
    run(&mut s, B, B + 2 * MS);
    push(&mut s, [OutEvent { kind: Kind::Release, at_ns: B + 2 * MS, ..OutEvent::default() }]);
    let state = OutEvent { kind: Kind::Restore { quiet: false }, ..message(OPENED, B + 2 * MS, [0xB0, 74, 11]) };
    push(&mut s, [state]);
    run(&mut s, B + 2 * MS, B + 50 * MS);
    let wire = on_wire(&s);
    assert_eq!(wire.last().unwrap().1, [0xB0, 74, 11], "{wire:x?}");
    assert!(!wire.iter().any(|(_, m)| m[0] == 0x90));
    assert_eq!(withheld(&s), 1);
}
