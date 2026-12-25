//! What a hardware track that becomes heard while playing (#888) costs the tracks beside it, in time on
//! the wire of a DIN port (31.25 kbaud, 320 us a byte): each neighbor's message starts at its own
//! instant, or behind the one message already leaving. The opened track pays: its notes wait for its
//! state within [`RESTORE_BOUND_NS`], or are withheld and reported. No hardware MIDI is opened.
use super::chase_wire_tests::{Content, burst, note_on};
use super::*;

pub(super) const B: u64 = 1_000 * MS;
const BYTE_NS: u64 = 320_000;
/// The longest channel message: what a neighbor may have ahead of it.
const MESSAGE_NS: u64 = 3 * BYTE_NS;

/// The opened track, and one beside it.
pub(super) const OPENED: u64 = 1;
pub(super) const BESIDE: u64 = 2;
/// One on a channel of its own.
const APART: u64 = 3;

/// A third one on the channel of the other two.
const THIRD: u64 = 4;

/// `ids` on one DIN port, on the channels their events carry.
fn tracks<const N: usize>(ids: [u64; N]) -> Scheduler {
    Scheduler::new(|key| ids.map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec())
}

/// Every note-on of `wire` on `channel`: its key, the program in force, and the bank that was latched
/// when that was selected.
pub(super) fn patches(wire: &[(u64, Vec<u8>)], channel: u8) -> Vec<(u8, Option<u8>, [Option<u8>; 2])> {
    let (mut bank, mut patch, mut out) = ([None; 2], (None, [None; 2]), Vec::new());
    for (_, m) in wire.iter().filter(|(_, m)| m[0] & 0x0F == channel) {
        match (m[0] & 0xF0, m[1]) {
            (0xB0, 0) => bank[0] = Some(m[2]),
            (0xB0, 32) => bank[1] = Some(m[2]),
            (0xC0, program) => patch = (Some(program), bank),
            (0x90, key) => out.push((key, patch.0, patch.1)),
            _ => {}
        }
    }
    out
}

/// Both tracks on one DIN port.
fn port() -> Scheduler {
    Scheduler::new(|key| [OPENED, BESIDE].map(|t| destination(t, key, MidiOutChannel::AsRecorded, 0)).to_vec())
}

/// The state of `channels` channels of `content` for the opened track at `at_ns`, as the audio side
/// pushes it for a track that became heard, and the marker behind it.
pub(super) fn opening(at_ns: u64, channels: u8, content: Content) -> Vec<OutEvent> {
    let mut out: Vec<OutEvent> = burst(OPENED, at_ns, channels, content).into_iter().map(|e| OutEvent { delay_ns: YIELDS, ..e }).collect();
    out.push(OutEvent { kind: Kind::Opened, track: OPENED, ..OutEvent::default() });
    out
}

pub(super) fn push(s: &mut Scheduler, events: impl IntoIterator<Item = OutEvent>) {
    for e in events {
        assert!(s.playback.push(e));
    }
}

/// The worker's passes from `from` to `until`, each at the instant it asks to be woken.
pub(super) fn run(s: &mut Scheduler, from: u64, until: u64) {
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
pub(super) fn on_wire(s: &Scheduler) -> Vec<(u64, Vec<u8>)> {
    let mut free = 0;
    let start = |(at, m): (u64, Vec<u8>)| {
        let start = at.max(free);
        free = start + m.len() as u64 * BYTE_NS;
        (start, m)
    };
    s.clock.sent_to("Synth OUT").into_iter().map(start).collect()
}

pub(super) fn withheld(s: &Scheduler) -> u64 {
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

/// The most a neighbor's bank select or program waits for an opening on its channel whose bank and
/// program group is the usual 8 bytes: a message on the wire and that group, 3.52 ms.
const GROUP_WAIT_NS: u64 = MESSAGE_NS + (3 + 3 + 2) * BYTE_NS;

/// A program of the track beside the opened one.
fn program(at_ns: u64, channel: u8) -> OutEvent {
    OutEvent { len: 2, ..message(BESIDE, at_ns, [0xC0 | channel, 40, 0]) }
}

/// A neighbor's program on the opened track's channel, at every tenth of a millisecond of the
/// opening's state (of one channel and of three): the opening's bank and program leave whole, on one
/// side of it, so neither program lands on the other's bank. It waits for no more than the message on
/// the wire and that group (and what comes due meanwhile on other channels), its note goes right behind
/// it, the notes of a third track on that channel behind it too (at its very instant and just after),
/// and a track on another channel, with notes due while the program waits, never has more than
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
            // Live input arrives behind what playback has scheduled for its instant.
            let third = [note_on(THIRD, at + u64::from(live), channel, 90), note_on(THIRD, at + 100_000, channel, 91)];
            let apart: Vec<OutEvent> = (1..=busy).map(|k| note_on(APART, at + k * MESSAGE_NS + k, 9, 80 + k as u8)).collect();
            let played = |opens: bool| {
                let mut s = tracks([OPENED, BESIDE, APART, THIRD]);
                push(&mut s, opening(B, channels, Content::Full).into_iter().filter(|_| opens));
                push(&mut s, beside.into_iter().filter(|_| !live));
                push(&mut s, third);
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
            assert!([90, 91].iter().all(|&key| place(&[0x90 | channel, key, 100]) > own), "a third track's notes too, {case}");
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

/// Two neighbors on the opened track's channel, each with a bank, a program and a note, the second's at
/// every tenth of a millisecond after the first's: each program lands on its own bank and each note on
/// its own program, also when the first's bank has gone and its program waits for a free wire.
#[test]
fn two_neighbors_banks_and_programs_never_mix_behind_an_openings_group() {
    let of = |track, at, value: u8| {
        let program = OutEvent { len: 2, ..message(track, at, [0xC0, 40 + value, 0]) };
        [message(track, at, [0xB0, 0, value]), message(track, at, [0xB0, 32, value]), program, note_on(track, at, 0, 70 + value)]
    };
    for tenth in 0..100u64 {
        let mut s = tracks([OPENED, BESIDE, THIRD]);
        push(&mut s, opening(B, 1, Content::Full));
        push(&mut s, of(BESIDE, B + MS / 2, 7));
        push(&mut s, of(THIRD, B + MS / 2 + tenth * MS / 10, 9));
        run(&mut s, B, B + 50 * MS);
        let wire = on_wire(&s);
        let expected = [(77, Some(47), [Some(7), Some(7)]), (79, Some(49), [Some(9), Some(9)])];
        assert_eq!(patches(&wire, 0), expected, "the second at {tenth}: {wire:x?}");
        assert_eq!(withheld(&s), 0);
    }
}

/// The opened track's note waits for its controllers when its program has gone and a neighbor's comes,
/// at every tenth of a millisecond: the note plays on its own program or is withheld, never on the
/// neighbor's.
#[test]
fn a_neighbors_program_does_not_pass_a_note_that_waits_for_the_rest_of_its_state() {
    let mut plays = 0;
    for (content, tenth) in [Content::Small, Content::Full].into_iter().flat_map(|c| (1..80u64).map(move |t| (c, t))) {
        let mut s = port();
        push(&mut s, opening(B, 1, content));
        push(&mut s, [note_on(OPENED, B, 0, 60)]);
        push(&mut s, [program(B + tenth * MS / 10, 0), note_on(BESIDE, B + tenth * MS / 10, 0, 70)]);
        run(&mut s, B, B + 50 * MS);
        let wire = on_wire(&s);
        let notes = patches(&wire, 0);
        let own: Vec<_> = notes.iter().filter(|n| n.0 == 60).collect();
        assert!(own.iter().all(|n| n.1 == Some(5)), "the program {tenth} after the note: {wire:x?}");
        assert_eq!(own.len() as u64 + withheld(&s), 1, "played or reported: {wire:x?}");
        assert!(notes.iter().any(|n| (n.0, n.1) == (70, Some(40))), "the neighbor's on its own: {wire:x?}");
        plays += own.len();
    }
    assert!(plays > 0, "the note plays somewhere");
}

/// A group of five messages (the bank latched since the program is another): 14 bytes.
const FULL_GROUP: transit_mix::BankProgram = transit_mix::BankProgram { selecting: [Some(1), Some(2)], program: Some(5), latch: [Some(3), Some(4)] };

/// A track heard on channel 1 from `at_ns` on: a pedal up (with `pedal`), and the group, of `program`.
fn full_group(track: u64, at_ns: u64, program: u8, pedal: bool) -> Vec<OutEvent> {
    let restore = |kind, bytes| OutEvent { kind, delay_ns: YIELDS, ..message(track, at_ns, bytes) };
    let up = pedal.then(|| restore(Kind::Restore { quiet: false }, [0xB0, 64, 0]));
    let group = transit_mix::BankProgram { program: Some(program), ..FULL_GROUP };
    let patch = restore(Kind::RestorePatch { quiet: false, group }, [0xB0, 0, 0]);
    up.into_iter().chain([patch, OutEvent { kind: Kind::Opened, track, ..OutEvent::default() }]).collect()
}

/// How long a neighbor's program waits for an opening on its channel, on a DIN port: exactly for what
/// was due ahead of it there. The message on the wire (a pedal), each group owed (one, or two tracks'
/// opened one after the other), and the opened track's own notes that were due before the program and
/// need the first group; one of these that would start more than the bound late is withheld and adds
/// nothing. The program itself is never withheld, so it can be later than that bound. Nothing due after
/// it on its channel leaves before it, and nothing at all with no other channel busy; another channel's
/// notes keep their time all along, and each that comes meanwhile adds its own.
#[test]
fn a_neighbors_program_waits_for_full_groups_and_no_one_else_does() {
    let bytes = |messages: &[usize]| messages.iter().sum::<usize>() as u64 * BYTE_NS;
    let group: Vec<usize> = FULL_GROUP.messages(0, None).into_iter().flatten().map(|(_, len)| usize::from(len)).collect();
    // The groups, the opened track's notes and when they are due, how many of them play, and when the
    // program leaves after the opening.
    let cases = [
        (1, 0, 0, 0, 5_440_000),
        (1, 1, 0, 1, 6_400_000),
        // A chord with the opening: its second note would start 6.4 ms late.
        (1, 3, 0, 1, 6_400_000),
        (1, 3, 2 * MS, 3, 8_320_000),
        (2, 1, 0, 1, 10_880_000),
    ];
    for (groups, chord, due, plays, figure) in cases {
        // The figure from the bytes alone: the pedal, the first group, its notes, the other group.
        let mut ahead = bytes(&[3]) + bytes(&group);
        let first = (0..chord).filter(|_| {
            let in_time = ahead - due <= RESTORE_BOUND_NS;
            ahead += if in_time { bytes(&[3]) } else { 0 };
            in_time
        });
        assert_eq!(first.count(), plays);
        ahead += (groups - 1) * bytes(&group);
        assert_eq!(ahead, figure, "{groups} groups, {chord} notes");
        for (at, busy) in (1..40u64).map(|tenth| B + tenth * MS / 10).filter(|&at| at > B + due).flat_map(|at| [(at, false), (at, true)]) {
            let mut s = tracks([OPENED, BESIDE, APART, THIRD]);
            push(&mut s, full_group(OPENED, B, 5, true));
            push(&mut s, (0..chord).map(|k| note_on(OPENED, B + due, 0, 60 + k)));
            if groups == 2 {
                push(&mut s, full_group(THIRD, B + 10_000, 6, false));
            }
            push(&mut s, [program(at, 0), note_on(BESIDE, at, 0, 70)]);
            let after = [message(BESIDE, at + 1, [0xB0, 11, 55]), note_on(BESIDE, at + 1, 0, 75)];
            push(&mut s, after);
            let apart: Vec<OutEvent> = (0..6 * u64::from(busy)).map(|k| note_on(APART, at + 1 + k * 2 * MS, 9, 80 + k as u8)).collect();
            push(&mut s, apart.clone());
            run(&mut s, B, B + 100 * MS);
            let wire = on_wire(&s);
            let case = format!("{groups} groups, {chord} notes, program {} ns after the opening, others {busy}: {wire:x?}", at - B);
            on_time(&wire, &apart);
            let own = wire.iter().position(|(_, m)| m[..] == [0xC0, 40]).unwrap_or_else(|| panic!("the program is missing, {case}"));
            let meanwhile = wire[..own].iter().filter(|(_, m)| m[0] & 0x0F == 9).count() as u64;
            let leaves = wire[own].0 - B;
            assert!(!wire[..own].iter().any(|(_, m)| after.iter().any(|e| m == e.message()) || m[..] == [0x90, 70, 100]), "due after it, {case}");
            let notes = patches(&wire, 0);
            let on_the_first = |n: &&(u8, Option<u8>, [Option<u8>; 2])| (60..63).contains(&n.0) && (n.1, n.2) == (Some(5), [Some(1), Some(2)]);
            let on_the_program = [70, 75].map(|key| (key, Some(40), [Some(3), Some(4)]));
            let own_notes = notes.iter().filter(on_the_first).count();
            assert_eq!(notes[own_notes..], on_the_program, "the notes after it on its program, {case}");
            if busy {
                assert!(leaves <= ahead + meanwhile * MESSAGE_NS, "{leaves} ns after the opening, {case}");
            } else {
                assert_eq!(leaves, ahead, "{case}");
                assert_eq!((own_notes, withheld(&s)), (plays, chord as u64 - plays as u64), "{case}");
            }
        }
    }
}

/// A recording latch's state for a channel where a neighbor's program and a note wait: they go ahead of
/// it, on the opening's group, and none of them is lost.
#[test]
fn a_latch_sends_what_queued_before_it_first() {
    let mut s = tracks([OPENED, BESIDE, THIRD]);
    push(&mut s, opening(B, 1, Content::Full));
    let at = B + MS / 2;
    push(&mut s, [program(at, 0), note_on(THIRD, at, 0, 70)]);
    push(&mut s, [OutEvent { kind: Kind::Restore { quiet: false }, ..message(OPENED, B + MS, [0xB0, 74, 11]) }]);
    run(&mut s, B, B + 50 * MS);
    let wire = on_wire(&s);
    let place = |m: &[u8]| wire.iter().position(|(_, w)| w == m).unwrap_or_else(|| panic!("{m:x?} is missing: {wire:x?}"));
    assert!(place(&[0xC0, 5]) < place(&[0xC0, 40]) && place(&[0xC0, 40]) < place(&[0x90, 70, 100]), "{wire:x?}");
    assert!(place(&[0x90, 70, 100]) < place(&[0xB0, 74, 11]), "{wire:x?}");
    assert_eq!(withheld(&s), 0);
}

/// The track that leaves owes the state of two channels, and the other opened one can play only the
/// first: it is handed nothing for the second.
#[test]
fn a_track_is_handed_no_state_for_a_channel_it_does_not_play() {
    let mut s = Scheduler::new(|key| {
        [(OPENED, MidiOutChannel::AsRecorded), (BESIDE, MidiOutChannel::Channel(0))].map(|(t, c)| destination(t, key, c, 0)).to_vec()
    });
    push(&mut s, opening(B, 2, Content::Small));
    push(&mut s, [OutEvent { kind: Kind::Opened, track: BESIDE, ..OutEvent::default() }, note_on(BESIDE, B, 0, 60)]);
    run(&mut s, B, B);
    let i = s.worker.tracks.iter().position(|t| t.key == OPENED).unwrap();
    s.worker.leave(i, &OutEvent { at_ns: B, ..OutEvent::default() });
    run(&mut s, B, B + 50 * MS);
    let wire = on_wire(&s);
    assert!(wire.iter().all(|(_, m)| m[0] & 0x0F == 0), "channel 2 is nobody's: {wire:x?}");
    assert_eq!(patches(&wire, 0), [(60, Some(5), [None, None])], "{wire:x?}");
}

/// A track leaves the port while its program waits for an opening's group, a third track's note behind
/// it: the program still goes, and the note sounds on it.
#[test]
fn a_track_that_leaves_still_sends_the_program_others_wait_behind() {
    let mut s = tracks([OPENED, BESIDE, THIRD]);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [program(B + MS, 0), note_on(THIRD, B + MS, 0, 70)]);
    run(&mut s, B, B + MS);
    let i = s.worker.tracks.iter().position(|t| t.key == BESIDE).unwrap();
    s.worker.leave(i, &OutEvent { at_ns: B + MS + 1, ..OutEvent::default() });
    run(&mut s, B + MS + 1, B + 50 * MS);
    let wire = on_wire(&s);
    assert_eq!(patches(&wire, 0), [(70, Some(40), [Some(1), Some(2)])], "{wire:x?}");
    assert!(!s.worker.tracks.iter().any(Track::left), "it left");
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
        // The pedal is the first one's: up at the end, whether it had put it down or not.
        let pedal = wire.iter().rfind(|(_, m)| m[..2] == [0xB0, 64]).map(|(_, m)| m[2]);
        assert!(pedal.is_none_or(|v| v == 0), "a pedal nobody lifts, {half}: {wire:x?}");
        // After the note only that pedal going up, when it was down.
        assert!(wire[own + 1..].iter().all(|(_, m)| m[0] & 0x0F != 0 || m[..] == [0xB0, 64, 0]), "{half}: {wire:x?}");
        assert!(wire[..own].iter().any(|(_, m)| m[..] == [0xB0, 74, 90]), "behind the state, {half}: {wire:x?}");
        assert_eq!(withheld(&s), 0);
    }
}

/// A route that ends while its live program waits for an opening's group: the program is not lost, and
/// the note behind it, which nothing would end, does not sound.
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
    assert!(place(&[0xC0, 5]) < place(&[0xC0, 40]), "{wire:x?}");
    assert!(!wire.iter().any(|m| m[0] == 0x90), "{wire:x?}");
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

/// A track silenced and heard again every block (5 ms), with another filter value each time, on a wire
/// that takes 100 ms for its state of 16 channels: each value of each channel is owed once at any time,
/// however often it toggles, and with a note on channel 1 at each opening once more there for each note
/// still waiting for the older one. The last values stand at the end.
#[test]
fn a_track_toggled_every_block_owes_each_value_once() {
    for (toggles, notes) in [(40u64, false), (200, false), (200, true)] {
        let mut s = port();
        let block = 5 * MS;
        let filter = |k: u64| (k % 100) as u8;
        for k in 0..toggles {
            let at = B + k * block;
            let state = opening(at, 16, Content::Full).into_iter().map(|mut e| {
                if e.kind != Kind::Opened && e.bytes[0] & 0xF0 == 0xB0 && e.bytes[1] == 74 {
                    e.bytes[2] = filter(k);
                }
                e
            });
            push(&mut s, state);
            push(&mut s, notes.then(|| note_on(OPENED, at, 0, 60)));
            for until in [at, at + block - 1] {
                run(&mut s, at, until);
                let waiting = s.worker.waiting.len();
                for ((_, kind), n) in s.worker.owed_each() {
                    let needed = if kind.0 == 0 { waiting } else { 0 };
                    assert!(n <= 1 + needed, "{toggles} toggles, notes {notes}, at {k}: {kind:x?} is owed {n} times, {waiting} waiting");
                }
            }
        }
        run(&mut s, B + toggles * block, B + 2_000 * MS);
        let wire = on_wire(&s);
        for c in 0..16u8 {
            let last = wire.iter().rfind(|(_, m)| m[..2] == [0xB0 | c, 74]).unwrap_or_else(|| panic!("no filter on channel {c}"));
            assert_eq!(last.1[2], filter(toggles - 1), "channel {c}");
        }
        assert_eq!(s.worker.counters.dropped.load(Ordering::Relaxed), 0);
    }
}

/// The same all at one instant, with a note on every channel between, so that every older value is
/// needed: past [`opening::MAX_OWED`] those notes are withheld and reported, and one state is owed.
#[test]
fn more_owed_than_a_port_may_owe_withholds_the_notes_that_keep_it() {
    let mut s = port();
    let mut most = 0;
    for _ in 0..60 {
        push(&mut s, opening(B, 16, Content::Full));
        push(&mut s, (0..16).map(|c| note_on(OPENED, B, c, 60)));
        s.at(B);
        assert!(s.worker.owed.len() <= opening::MAX_OWED, "{} owed", s.worker.owed.len());
        most = most.max(s.worker.owed.len());
    }
    assert!(most > opening::MAX_OWED - 16 * 5, "the bound is met: {most}");
    assert!(withheld(&s) >= 16 * 50, "{} withheld", withheld(&s));
    assert_eq!(s.worker.counters.dropped.load(Ordering::Relaxed), 0, "no value was lost");
}

/// Two tracks heard at once share one state; the first is silenced and heard again, with a newer value,
/// before it has gone: the second's note waits for the newer value too.
#[test]
fn a_newer_state_is_waited_for_by_every_track_that_waited_for_the_older() {
    let mut s = port();
    push(&mut s, opening(B, 1, Content::Small));
    push(&mut s, [OutEvent { kind: Kind::Opened, track: BESIDE, ..OutEvent::default() }]);
    s.at(B);
    push(
        &mut s,
        opening(B, 1, Content::Small).into_iter().map(|mut e| {
            if e.bytes[..2] == [0xB0, 74] {
                e.bytes[2] = 20;
            }
            e
        }),
    );
    push(&mut s, [note_on(BESIDE, B, 0, 60)]);
    run(&mut s, B + 1, B + 50 * MS);
    let wire = on_wire(&s);
    let place = |m: &[u8]| wire.iter().position(|(_, w)| w == m).unwrap_or_else(|| panic!("{m:x?} is missing: {wire:x?}"));
    assert!(place(&[0xB0, 74, 20]) < place(&[0x90, 60, 100]), "{wire:x?}");
    assert!(!wire.iter().any(|(_, m)| m[..] == [0xB0, 74, 90]), "the older one is not sent: {wire:x?}");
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

/// The same bound with a neighbor's program behind the first opening's group on channel 1, and every
/// later opening there on another bank: the program was written on the first one's bank, and its note
/// sounds on that patch, also once more is owed than the port may owe.
#[test]
fn more_owed_than_a_port_may_owe_never_puts_a_neighbors_program_on_the_wrong_bank() {
    for openings in [1, 60] {
        let mut s = tracks([OPENED, BESIDE, APART]);
        // A note on another channel keeps the wire busy, so nothing of the state has begun to leave.
        push(&mut s, [note_on(APART, B, 9, 80)]);
        push(&mut s, opening(B, 16, Content::Full));
        push(&mut s, [program(B, 0), note_on(BESIDE, B, 0, 70)]);
        for _ in 0..openings {
            let other_bank = opening(B, 16, Content::Full).into_iter().map(|mut e| {
                if let Kind::RestorePatch { group, .. } = &mut e.kind {
                    (group.selecting, group.latch) = ([Some(3), Some(4)], [Some(3), Some(4)]);
                }
                e
            });
            push(&mut s, other_bank);
            push(&mut s, (0..16).map(|c| note_on(OPENED, B, c, 60)));
            s.at(B);
        }
        run(&mut s, B, B + 2_000 * MS);
        let wire = on_wire(&s);
        let beside: Vec<_> = patches(&wire, 0).into_iter().filter(|n| n.0 == 70).collect();
        assert_eq!(beside, [(70, Some(40), [Some(1), Some(2)])], "{openings} later openings: the neighbor's program and the bank it selects from");
    }
}

/// More bank and program groups than a port may owe, a neighbor's program and note behind each: the
/// bound holds, the oldest programs are withheld and reported with their notes, and every other one
/// selects from its own bank. A note on another channel is not held up meanwhile.
#[test]
fn more_programs_waiting_than_a_port_may_owe_groups_are_withheld_never_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [note_on(APART, B, 9, 80)]);
    let over = 104;
    let bank = |k: usize| [Some((k / 100) as u8), Some((k % 100) as u8)];
    for k in 0..opening::MAX_OWED + over {
        let group = transit_mix::BankProgram { selecting: bank(k), program: Some(5), latch: bank(k) };
        let state = OutEvent { kind: Kind::RestorePatch { quiet: false, group }, delay_ns: YIELDS, ..message(OPENED, B, [0xB0, 0, 0]) };
        push(&mut s, [state, program(B, 0), note_on(BESIDE, B, 0, 70)]);
        if k % 1_000 == 999 {
            s.at(B);
        }
    }
    s.at(B);
    assert_eq!(s.worker.owed.len(), opening::MAX_OWED);
    assert_eq!(withheld(&s), 2 * over as u64, "a program and its note each");
    assert_eq!(s.worker.withheld_on, [(1, BESIDE, 0, WithheldWhy::Restoring)]);
    let apart = note_on(APART, B + 50 * MS, 9, 81);
    push(&mut s, [apart]);
    run(&mut s, B, B + 100 * MS);
    let wire = on_wire(&s);
    on_time(&wire, &[apart]);
    let notes = patches(&wire, 0);
    assert!(notes.len() >= 5, "{notes:?}");
    for (k, note) in notes.iter().enumerate() {
        assert_eq!(*note, (70, Some(40), bank(over + k)), "note {k} on the wire");
    }
    assert_eq!(s.worker.counters.dropped.load(Ordering::Relaxed), 0);
}

/// The opened track's state is due 10 ms after a neighbor's program that arrived behind it (the two are
/// stamped with different delays): the program and its note wait for the group.
#[test]
fn a_neighbors_program_waits_for_a_group_due_after_it() {
    let mut s = port();
    push(&mut s, opening(B + 10 * MS, 1, Content::Full));
    push(&mut s, [program(B, 0), note_on(BESIDE, B, 0, 70)]);
    run(&mut s, B, B + 100 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(70, Some(40), [Some(1), Some(2)])]);
}

/// A program that waited for a group before it came keeps that one, though a newer group with another
/// bank arrives before any of it has left; one that arrived between the two groups has it too.
#[test]
fn a_program_that_waited_for_a_group_to_come_keeps_that_one() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [note_on(APART, B, 9, 80)]);
    let banks = |channels| OutEvent { kind: Kind::Banks { port: 7, clips: channels, live: channels }, track: OPENED, ..OutEvent::default() };
    push(&mut s, [banks(1), program(B, 0), note_on(BESIDE, B, 0, 70)]);
    s.at(B);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [banks(0), program(B, 0), note_on(BESIDE, B, 0, 71)]);
    s.at(B);
    push(
        &mut s,
        opening(B, 1, Content::Full).into_iter().map(|mut e| {
            if let Kind::RestorePatch { group, .. } = &mut e.kind {
                (group.selecting, group.latch) = ([Some(3), Some(4)], [Some(3), Some(4)]);
            }
            e
        }),
    );
    push(&mut s, [program(B, 0), note_on(BESIDE, B, 0, 72)]);
    run(&mut s, B, B + 200 * MS);
    let on = |bank| (Some(40), bank);
    let got: Vec<_> = patches(&on_wire(&s), 0).into_iter().map(|n| (n.0, (n.1, n.2))).collect();
    let (first, second) = ([Some(1), Some(2)], [Some(3), Some(4)]);
    assert_eq!(got, [(70, on(first)), (71, on(first)), (72, on(second))]);
}

/// The group a program waited for is a locate's too (it does not yield), and both are due in one late
/// pass, the program first: it still goes behind the group.
#[test]
fn a_program_and_the_group_it_waited_for_in_one_late_pass_keep_their_order() {
    let mut s = port();
    let banks = |channels| OutEvent { kind: Kind::Banks { port: 7, clips: channels, live: channels }, track: OPENED, ..OutEvent::default() };
    let bank = [Some(1), Some(2)];
    let group = transit_mix::BankProgram { selecting: bank, program: Some(5), latch: bank };
    let state = OutEvent { kind: Kind::RestorePatch { quiet: false, group }, ..message(OPENED, B + MS, [0xB0, 0, 0]) };
    push(&mut s, [banks(1), program(B, 0), state, banks(0), note_on(BESIDE, B + 20 * MS, 0, 70)]);
    s.at(B + 2 * MS);
    run(&mut s, B + 2 * MS, B + 100 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(70, Some(40), bank)]);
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
#[ignore = "fails today: the wait ends although the group was dropped (#888)"]
fn a_group_refused_at_the_schedule_limit_puts_no_waiting_program_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    let banks = |channels| OutEvent { kind: Kind::Banks { port: 7, clips: channels, live: channels }, track: OPENED, ..OutEvent::default() };
    push(&mut s, [banks(1), program(B, 0), note_on(BESIDE, B, 0, 70)]);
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
#[ignore = "fails today: the output does not remember that it dropped the group (#888)"]
fn a_program_after_a_group_refused_at_the_schedule_limit_is_not_sent_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    fill_schedule(&mut s);
    push(&mut s, opening(B, 1, Content::Full));
    s.at(B);
    s.at(B + 1_000 * MS);
    push(&mut s, [program(B + 1_100 * MS, 0), note_on(BESIDE, B + 1_100 * MS, 0, 70)]);
    s.at(B + 1_100 * MS);
    run(&mut s, B + 1_100 * MS, B + 9_000 * MS);
    let got = patches(&on_wire(&s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(1), Some(2)])], "{got:?}");
}

/// The same limit, a track's own bank select.
#[test]
#[ignore = "fails today: the output does not remember that it dropped the bank select (#888)"]
fn a_program_after_a_bank_select_refused_at_the_schedule_limit_is_not_sent_on_another_bank() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    fill_schedule(&mut s);
    push(&mut s, [message(BESIDE, B, [0xB0, 0, 5]), message(BESIDE, B, [0xB0, 32, 6])]);
    s.at(B);
    s.at(B + 1_000 * MS);
    push(&mut s, [program(B + 1_100 * MS, 0), note_on(BESIDE, B + 1_100 * MS, 0, 70)]);
    s.at(B + 1_100 * MS);
    run(&mut s, B + 1_100 * MS, B + 9_000 * MS);
    let got = patches(&on_wire(&s), 0);
    assert!(got.is_empty() || got == [(70, Some(40), [Some(5), Some(6)])], "{got:?}");
}

/// A locate's group due 10 ms after a neighbor's program that arrived behind it.
#[test]
#[ignore = "fails today: with different track delays a locate restores the bank after the program, not before it (#888)"]
fn a_locates_group_due_after_a_neighbors_program_goes_first() {
    let mut s = port();
    push(&mut s, burst(OPENED, B + 10 * MS, 1, Content::Full));
    push(&mut s, [program(B, 0), note_on(BESIDE, B, 0, 70)]);
    run(&mut s, B, B + 100 * MS);
    let programs: Vec<_> = on_wire(&s).into_iter().map(|(_, m)| m).filter(|m| m[0] == 0xC0 || m[0] == 0xB0 && [0, 32].contains(&m[1])).collect();
    assert_eq!(programs.iter().position(|m| m[..] == [0xC0, 40]), Some(programs.len() - 1), "{programs:x?}");
}

/// Past the 4,096 limit a live program and its note are withheld; the key is let go while a clip holds that pitch.
#[test]
fn the_key_up_of_a_live_note_withheld_at_the_limit_does_not_end_a_clips_note() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    // The clip's note of the pitch sounds first.
    push(&mut s, [note_on(BESIDE, B, 0, 70)]);
    s.at(B);
    push(&mut s, [note_on(APART, B, 9, 80)]);
    let bank = |k: usize| [Some((k / 100) as u8), Some((k % 100) as u8)];
    let state = |k: usize| {
        let group = transit_mix::BankProgram { selecting: bank(k), program: Some(5), latch: bank(k) };
        OutEvent { kind: Kind::RestorePatch { quiet: false, group }, delay_ns: YIELDS, ..message(OPENED, B, [0xB0, 0, 0]) }
    };
    push(&mut s, [state(0)]);
    s.at(B);
    assert!(s.echo.push(OutEvent { len: 2, ..message(BESIDE, 0, [0xC0, 41, 0]) }));
    assert!(s.echo.push(message(BESIDE, 0, [0x90, 70, 101])));
    s.at(B);
    for k in 1..opening::MAX_OWED + 10 {
        push(&mut s, [state(k), program(B, 0)]);
        if k % 1_000 == 999 {
            s.at(B);
        }
    }
    s.at(B);
    assert!(!s.worker.waiting.iter_mut().any(|w| w.item_mut().origin == Origin::Echo), "the live ones no longer wait");
    assert!(s.echo.push(message(BESIDE, 0, [0x80, 70, 64])));
    run(&mut s, B, B + 200 * MS);
    let log = on_wire(&s);
    assert!(!log.iter().any(|(_, m)| m[..] == [0x90, 70, 101] || m[..] == [0xC0, 41]), "withheld");
    let offs = log.iter().filter(|(_, m)| m[0] == 0x80 && m[1] == 70).count();
    assert_eq!(offs, 0, "the clip's note goes on");
}

/// As `a_program_that_waited_for_a_group_to_come_keeps_that_one`, with nothing between the two groups that needs the first.
#[test]
fn a_program_that_waited_keeps_its_group_when_a_newer_one_follows_at_once() {
    let mut s = tracks([OPENED, BESIDE, APART]);
    push(&mut s, [note_on(APART, B, 9, 80)]);
    let banks = |channels| OutEvent { kind: Kind::Banks { port: 7, clips: channels, live: channels }, track: OPENED, ..OutEvent::default() };
    push(&mut s, [banks(1), program(B, 0), note_on(BESIDE, B, 0, 70)]);
    s.at(B);
    push(&mut s, opening(B, 1, Content::Full));
    push(&mut s, [banks(0)]);
    push(
        &mut s,
        opening(B, 1, Content::Full).into_iter().map(|mut e| {
            if let Kind::RestorePatch { group, .. } = &mut e.kind {
                (group.selecting, group.latch) = ([Some(3), Some(4)], [Some(3), Some(4)]);
            }
            e
        }),
    );
    run(&mut s, B, B + 200 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(70, Some(40), [Some(1), Some(2)])]);
}

/// The bank and program groups of channel 1 are to come for live input alone, as after a jump, or not.
fn live_banks(live: u16) -> OutEvent {
    OutEvent { kind: Kind::Banks { port: 7, clips: 0, live }, track: OPENED, ..OutEvent::default() }
}

/// A locate's bank and program group for channel 1: bank `bank`, program 5.
fn located(at_ns: u64, bank: [u8; 2]) -> OutEvent {
    let bank = bank.map(Some);
    let group = transit_mix::BankProgram { selecting: bank, program: Some(5), latch: bank };
    OutEvent { kind: Kind::RestorePatch { quiet: false, group }, ..message(OPENED, at_ns, [0xB0, 0, 0]) }
}

fn by_hand(s: &mut Scheduler, program: u8, key: u8) {
    assert!(s.echo.push(OutEvent { len: 2, ..message(BESIDE, 0, [0xC0, program, 0]) }));
    assert!(s.echo.push(message(BESIDE, 0, [0x90, key, 101])));
}

/// The audio side no longer names the channel, but the clip's own bank select that takes the group's place
/// is not due yet: live input played meanwhile does not go on the bank before it.
#[test]
fn live_input_waits_until_the_clips_own_bank_has_gone() {
    let mut s = port();
    push(&mut s, [live_banks(1), message(BESIDE, B + 10 * MS, [0xB0, 0, 9]), live_banks(0)]);
    s.at(B);
    by_hand(&mut s, 40, 70);
    run(&mut s, B, B + 5 * MS);
    assert_eq!(on_wire(&s), []);
    run(&mut s, B + 5 * MS, B + 20 * MS);
    by_hand(&mut s, 41, 71);
    run(&mut s, B + 20 * MS, B + 50 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(71, Some(41), [Some(9), None])]);
    assert_eq!(withheld(&s), 2);
}

/// A locate drops the block rendered ahead, and with it the group live input waited for: it waits on for
/// the one the locate restores.
#[test]
fn a_group_a_jump_takes_back_is_waited_for_still() {
    let mut s = port();
    push(&mut s, [live_banks(1)]);
    s.at(B);
    by_hand(&mut s, 40, 70);
    push(&mut s, [located(B + 10 * MS, [1, 2]), live_banks(0)]);
    s.at(B);
    push(&mut s, [OutEvent { kind: Kind::Release, at_ns: B + 5 * MS, ..OutEvent::default() }]);
    run(&mut s, B, B + 20 * MS);
    assert_eq!(on_wire(&s), [], "neither bank has come");
    push(&mut s, [live_banks(1), located(B + 30 * MS, [3, 4]), live_banks(0)]);
    run(&mut s, B + 20 * MS, B + 60 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(70, Some(40), [Some(3), Some(4)])]);
}

/// The live route ends while a program played by hand waits for a jump's bank: it goes behind that bank.
#[test]
fn a_program_whose_live_route_ended_waits_on_for_the_bank() {
    let mut s = port();
    push(&mut s, [live_banks(1)]);
    s.at(B);
    by_hand(&mut s, 40, 70);
    s.at(B);
    let i = s.worker.tracks.iter().position(|t| t.key == BESIDE).unwrap();
    s.worker.set_echo(i, false);
    run(&mut s, B, B + 10 * MS);
    assert_eq!(on_wire(&s), []);
    push(&mut s, [located(B + 20 * MS, [3, 4]), live_banks(0), note_on(BESIDE, B + 25 * MS, 0, 71)]);
    run(&mut s, B + 10 * MS, B + 60 * MS);
    assert_eq!(patches(&on_wire(&s), 0), [(71, Some(40), [Some(3), Some(4)])]);
}
