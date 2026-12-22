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

/// A neighbor's program on the opened track's channel falls between the messages of the opening's bank
/// and program: these go first, whole, so neither program lands on the other's bank; its note follows.
#[test]
fn a_neighbors_program_never_splits_an_openings_bank_and_program() {
    let mut s = port();
    push(&mut s, opening(B, 1, Content::Full));
    // The pedal leaves at B, the bank's first half from B + 0.96 ms.
    let at = B + MS;
    push(
        &mut s,
        [message(BESIDE, at, [0xC0, 40, 0]), note_on(BESIDE, at, 0, 70)].map(|e| if e.bytes[0] == 0xC0 { OutEvent { len: 2, ..e } } else { e }),
    );
    run(&mut s, B, B + 50 * MS);
    let wire: Vec<Vec<u8>> = on_wire(&s).into_iter().map(|(_, m)| m).collect();
    let group = [vec![0xB0, 0, 1], vec![0xB0, 32, 2], vec![0xC0, 5]];
    let from = wire.iter().position(|m| *m == group[0]).unwrap();
    assert_eq!(wire[from..from + 5], [&group[..], &[vec![0xC0, 40], vec![0x90, 70, 100]]].concat(), "{wire:x?}");
    assert_eq!(withheld(&s), 0);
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
