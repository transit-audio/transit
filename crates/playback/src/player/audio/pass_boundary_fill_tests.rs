//! What a pass's records count for while a fill is under way, when it is over and when it fails.
use super::*;
use crate::player::audio::pass_publication::Word;

const NO_TIME: fn(f64) -> Samples = |q| (q * 1000.0).round() as Samples;

fn at(output_frame: u64) -> Moment {
    Moment { output_frame, host_ns: None }
}

fn read(reader: &mut Reader) -> (Vec<Boundary>, Known) {
    let mut out = Vec::new();
    let known = reader.read(|boundary| out.push(boundary));
    (out, known)
}

/// The callback is held after each thing it writes in a fill. A reader that looks there is given nothing of it: no
/// record, no close, no newer count of the input. When the fill is over it has all of it.
#[test]
fn nothing_written_in_a_fill_counts_before_it_is_over() {
    let input = Arc::new(InputHistory::new(48_000, 1));
    input.write(0, &[0.0; 100]);
    let (mut callback, [mut reader, _]) = pair(Some(Arc::clone(&input)));
    callback.fill_begins(at(0), &NO_TIME);
    callback.history.block(Block { first: 0, frames: 1_000, q: 0.0, v: 0.001 });
    callback.begin(Pass { ticket: 1, part: 0, from: 0, open: true }, at(0), &NO_TIME);
    assert_eq!(read(&mut reader), (vec![], Known::default()));
    callback.fill_ends(true);
    let (records, before) = read(&mut reader);
    assert_eq!((ends(&records), before), (vec![(0, "begin")], Known { input: Some(100), latched: true, ..Known::default() }));

    input.write(100, &[0.0; 100]);
    callback.fill_begins(at(256), &NO_TIME);
    callback.end(at(256), &NO_TIME, EndedBy::Closed);
    assert_eq!(read(&mut reader), (vec![], before), "an end was written");
    callback.close(at(256), &NO_TIME, ClosedBy::Stop);
    assert_eq!(read(&mut reader), (vec![], before), "and the close");
    callback.fill_ends(true);
    let (records, after) = read(&mut reader);
    assert_eq!((ends(&records), after), (vec![(0, "closed"), (0, "close")], Known { input: Some(200), closed: true, ..before }));
}

/// The rings are full as a pass closes, so its close is in neither: it is closed all the same, and marked.
#[test]
fn a_close_that_found_no_room_closes_the_pass_all_the_same() {
    let (mut callback, [mut reader, _]) = pair(None);
    for _ in 0..RECORDS / 2 {
        callback.begin(Pass { ticket: 1, part: 0, from: 0, open: true }, at(0), &NO_TIME);
        callback.end(at(0), &NO_TIME, EndedBy::MasterStop);
    }
    callback.close(at(0), &NO_TIME, ClosedBy::Stop);
    callback.fill_ends(true);
    let (records, known) = read(&mut reader);
    assert_eq!((records.len(), known.incomplete, known.closed), (RECORDS, true, true));
    assert!(!records.iter().any(|r| matches!(r.what, What::Close { .. })));
}

/// What a scenario does to a pass that plays from 500 ms on, and what is applied last.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Changed {
    Nothing,
    Stop,
    StopAndStart,
    RecordOff,
    AnotherRecord,
    /// Nothing, in the pause after a stop.
    Paused,
}

impl Changed {
    fn events(self) -> &'static [(u64, Ev)] {
        match self {
            Changed::Stop | Changed::Paused => &[(500, Ev::Start), (900, Ev::Stop)],
            Changed::StopAndStart => &[(500, Ev::Start), (900, Ev::Stop), (901, Ev::Start)],
            _ => &[(500, Ev::Start)],
        }
    }
}

/// The pass up to the fill that applies `change`, which fails if `fails`; that fill's first output frame, and
/// the ticket of the other Record.
fn changed(change: Changed, callback: usize, fails: bool, fills: usize) -> (Recorded, u64, Option<start::Ticket>) {
    let mut pass = Recorded::new(master(150.0, 1_500, change.events()), 48_000, callback, true);
    pass.until(850);
    let mut other = None;
    match change {
        Changed::RecordOff => pass.send(Command::Recording(false)),
        Changed::AnotherRecord => {
            let ticket = pass.next();
            pass.send(Command::Record { ticket, from: None, end: None, looped: None, count_in: None });
            other = Some(ticket);
        }
        _ => {}
    }
    for _ in 0..fills {
        pass.fill();
    }
    let first = pass.run.next_frame();
    pass.run.audio.fail_next_fill = fails;
    pass.fill();
    (pass, first, other)
}

/// The number of fills after 850 ms up to the one whose records a reader sees change.
fn applied_in(change: Changed, callback: usize) -> usize {
    match change {
        Changed::Nothing => 3,
        Changed::Paused => 4_800 / callback + 3,
        _ => (0..)
            .find(|n| {
                let (mut pass, ..) = changed(change, callback, false, *n);
                let ticket = pass.ticket;
                pass.records(ticket).len() > 1
            })
            .unwrap(),
    }
}

/// A fill fails: it is silence, so nothing applied in it happened. The pass that was there as it began ends at its
/// first frame, where playback was; stands where it stood if the master had stopped; and one that latched in it was never
/// heard. A part in its lead-in is empty. Whatever the size of the buffer.
#[test]
fn a_fill_that_fails_ends_the_pass_where_it_began() {
    use Changed::*;
    for callback in [64, 2_048] {
        for change in [Nothing, Stop, StopAndStart, RecordOff, AnotherRecord, Paused] {
            let what = format!("{change:?}, {callback} frames");
            let n = applied_in(change, callback);
            let (mut heard, first, _) = changed(change, callback, false, n);
            let place = heard.heard(first);
            let ticket = heard.ticket;
            let through = heard.records(ticket);
            let (mut pass, failed, other) = changed(change, callback, true, n);
            assert_eq!(failed, first, "{what}");
            let ticket = pass.ticket;
            let records = pass.records(ticket);
            let paused = change == Paused;
            let want: &[_] = if paused { &[(0, "begin"), (0, "stop"), (0, "close")] } else { &[(0, "begin"), (0, "closed"), (0, "close")] };
            assert_eq!(ends(&records), want, "{what}");
            let close = records[2];
            assert_eq!((close.output_frame, close.what), (failed, What::Close { why: ClosedBy::Fault }), "{what}");
            assert!(pass.known.closed && !pass.known.incomplete);
            if paused {
                assert_eq!(records[..2], through[..2], "{what}: its last end stands");
            } else {
                let What::End { position, .. } = records[1].what else { panic!() };
                assert_eq!(records[1].output_frame, failed, "{what}");
                // Where it was cut without the fault, if at this very frame; else where playback was.
                let cut = through.iter().find(|r| r.output_frame == failed && r.part == 0).map(|r| r.what);
                match (cut, place) {
                    (Some(What::End { position: end, .. }), _) => assert_eq!(position, end, "{what}"),
                    (_, Heard::Played { q, .. }) => assert!((q * 1000.0 - position as f64).abs() < 1.0, "{what}: {q}, {position}"),
                    other => panic!("{what}: {other:?}"),
                }
            }
            if let Some(other) = other {
                assert_eq!(pass.records(other), [], "{what}: never heard");
                assert!(pass.known.closed && !pass.known.latched, "{what}");
            }
            // Later fills are silence and change nothing.
            assert_eq!(pass.records(ticket), [], "{what}");
            let known = pass.known;
            pass.run.audio.fail_next_fill = false;
            for _ in 0..3 {
                pass.faulted_fill();
            }
            assert_eq!(pass.records(ticket), [], "{what}");
            assert_eq!(pass.known, Known { input: pass.known.input, ..known }, "{what}");
        }
    }
}

/// The start is still being led in to as the fill fails, so nothing of the part was heard: it is empty.
#[test]
fn a_part_in_its_lead_in_is_empty_when_the_fill_fails() {
    let (mut callback, [mut reader, _]) = pair(None);
    callback.fill_begins(at(0), &NO_TIME);
    callback.history.block(Block { first: 17, frames: 100, q: 7.0, v: 0.001 });
    callback.begin(Pass { ticket: 1, part: 0, from: 7_000, open: true }, at(17), &NO_TIME);
    callback.fill_ends(true);
    callback.fill_begins(at(10), &NO_TIME);
    callback.fill_ends(false);
    let (records, _) = read(&mut reader);
    let end = records[1];
    assert!(end.output_frame <= records[0].output_frame, "{records:?}");
    assert_eq!(end.what, What::End { position: 7_000, why: EndedBy::Closed });
}

/// A device's buffer is filled in pieces. The pieces before the one that failed were heard and stay in the pass.
#[test]
fn what_was_heard_before_the_piece_that_failed_stays() {
    for failing in [1, 2] {
        let mut pass = Recorded::new(master(150.0, 1_500, &[(500, Ev::Start)]), 48_000, 256, true);
        pass.until(900);
        let mut first = 0;
        for piece in 0..3 {
            if piece == failing {
                first = pass.run.next_frame();
                pass.run.audio.fail_next_fill = true;
            }
            if piece <= failing { pass.fill() } else { pass.faulted_fill() }
        }
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        assert_eq!(ends(&records), [(0, "begin"), (0, "closed"), (0, "close")]);
        assert_eq!(records[1].output_frame, first);
        assert!(matches!(pass.heard(first - 1), Heard::Played { part: Some(0), .. }));
        assert_eq!(pass.heard(first), Heard::Stopped);
    }
}

/// One Record waits with its set and another one is refused, until the callback has published what became of the first.
/// Every set comes back to Main, whatever became of its pass, and the audio thread frees none.
#[test]
fn one_set_waits_and_every_set_comes_back() {
    let (mut callback, mut staging) = boundaries();
    let shared = |([a, _b], _events): ([Reader; 2], Events)| a;
    let begin = |callback: &mut PassBoundaries, ticket| {
        callback.close(at(0), &NO_TIME, ClosedBy::AnotherRecord);
        callback.settled();
        assert!(callback.install(ticket));
        callback.begin(Pass { ticket, part: 0, from: 0, open: true }, at(0), &NO_TIME);
    };
    // Installed in a fill: the slot is taken until that fill is over.
    let mut first = shared(staging.stage(1, None).unwrap());
    assert_eq!(staging.stage(2, None).err(), Some(Busy));
    begin(&mut callback, 1);
    assert!(!staging.ready(), "latched, and not published yet");
    callback.fill_ends(true);
    let mut second = shared(staging.stage(2, None).unwrap());
    begin(&mut callback, 2);
    assert!(!read(&mut first).1.closed, "the close of the first is written and does not count yet");
    assert!(callback.leaving[0].is_some());
    callback.fill_ends(true);
    assert!(callback.leaving.iter().all(Option::is_none) && staging.back.slots() == 1);
    assert_eq!((ends(&read(&mut first).0), ends(&read(&mut second).0)), (vec![(0, "closed"), (0, "close")], vec![(0, "begin")]));
    // Main gives a Record up before it latches: the set comes back when a fill is over, and the slot is free.
    let mut third = shared(staging.stage(3, None).unwrap());
    third.withdraw();
    assert!(!staging.ready());
    callback.fill_ends(true);
    assert!(staging.ready());
    assert_eq!(read(&mut third).1, Known { closed: true, ..Known::default() });
    // A Record that latched none of its own: the next one does.
    let mut fourth = shared(staging.stage(4, None).unwrap());
    callback.close(at(0), &NO_TIME, ClosedBy::AnotherRecord);
    callback.settled();
    assert!(!callback.install(5), "nothing is staged for it");
    callback.fill_ends(true);
    assert!(staging.ready() && read(&mut fourth).1.closed && read(&mut second).1.closed);
    // A failed fill gives back what is staged, and tells its reader.
    let mut sixth = shared(staging.stage(6, None).unwrap());
    callback.fill_begins(at(0), &NO_TIME);
    callback.fill_ends(false);
    assert!(staging.ready());
    assert_eq!(read(&mut sixth), (vec![], Known { closed: true, ..Known::default() }));
}

/// Three Records around one callback, through the callback itself: the pass there, one that replaces it and one more,
/// which is refused until the second has latched. No callback allocates or frees.
#[test]
fn a_third_record_waits_for_the_second_to_latch() {
    let mut pass = Recorded::new(master(150.0, 3_000, &[(500, Ev::Start)]), 48_000, 256, true);
    pass.until(900);
    let second = pass.next();
    assert_eq!(pass.staging.as_mut().unwrap().stage(second.sequence() + 1, None).err(), Some(Busy));
    pass.send(Command::Record { ticket: second, from: None, end: None, looped: None, count_in: None });
    pass.until(950);
    let third = pass.next();
    pass.send(Command::Record { ticket: third, from: None, end: None, looped: None, count_in: None });
    pass.until(1_000);
    let first = pass.ticket;
    for (ticket, want) in [(first, 3), (second, 3), (third, 1)] {
        assert_eq!(pass.records(ticket).len(), want);
    }
    assert!(pass.run.measured().iter().all(|h| h.allocs == 0 && h.frees == 0));
}

/// The word holds its numbers apart, at their ends too.
#[test]
fn a_reader_sees_the_numbers_as_they_were_published() {
    let publication = Publication::new();
    for word in [
        Word { records: 513, events: u32::MAX, closed: false, fault: false, latched: true },
        Word { records: u16::MAX, events: 0, closed: true, fault: false, latched: true },
    ] {
        publication.publish(None, word);
        assert_eq!(publication.word(), word);
    }
    publication.fail(None);
    assert_eq!(publication.word(), Word { records: u16::MAX, events: 0, closed: true, fault: true, latched: false });
}

/// Fills one to three each publish a count, then a word. A reader loads the count, then the word. Whatever the reader
/// sees between the callback's stores, and whichever store reaches it late, a fill's count comes with at
/// least the word of the fill before it. In the model a store that is not a release may become visible after a later one;
/// with the count stored so, the third fill's count is seen with the first fill's word.
#[test]
fn a_count_is_never_two_fills_ahead_of_the_word() {
    // Which of the six stores (count and word of each fill, in turn) can have been seen, as a set of bits.
    let visible = |releases: bool| {
        (0u32..64).filter(move |seen| {
            (0..6).filter(|n| seen >> n & 1 == 1).all(|n| {
                // A store with release is seen after all before it. Another one is seen after those of its own value only.
                let needs = if releases { (1 << n) - 1 } else { (0..n).filter(|m| m % 2 == n % 2).fold(0, |bits, m| bits | 1 << m) };
                seen & needs == needs
            })
        })
    };
    let ahead = |releases: bool| {
        let newest = |seen: u32, word: u32| (0..3).rev().find(|fill| seen >> (2 * fill + word) & 1 == 1).map_or(0, |fill| fill + 1);
        let mut most = 0;
        for first in visible(releases) {
            // By the second load as much is visible, or more.
            for second in visible(releases).filter(|second| second & first == first) {
                most = most.max(newest(first, 0) as i32 - newest(second, 1) as i32);
            }
        }
        most
    };
    assert_eq!(ahead(true), 1);
    assert_eq!(ahead(false), 3);
}
