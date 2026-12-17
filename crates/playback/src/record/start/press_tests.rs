//! The press of a punch in on the fly on the record-start state (ADR 0073 definition 1.6, rule
//! 3.13): it travels with its ticket, from Main's preparation to the writer and the audio thread.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

const PRESS: Press = Press { host_ns: 5_000_000, fallback: Some(PressFallback { generation: 7, frame: 99 }) };

#[test]
fn a_press_travels_with_its_ticket_and_no_other_ticket_has_it() {
    let (mut control, publisher) = pair(EngineEpoch(1));
    let pressed = control.prepare_pressed(PRESS).unwrap();
    assert_eq!(pressed.press(), Some(PRESS));
    assert_eq!(publisher.pending_press(), Some((pressed.ticket(), PRESS.host_ns)), "the audio thread sees the pending press");
    // A later ticket without a press: the old reader no longer names a press, the new one has none.
    let plain = control.prepare().unwrap();
    assert_eq!(pressed.press(), None, "a superseded ticket's press is gone");
    assert_eq!(plain.press(), None);
    assert_eq!(publisher.pending_press(), None);
}

/// T2 (a), the pass owns its press state (review delta3 item 5): the audio thread checks A's ticket
/// in `mark_press_lost`, Main supersedes A with B before the mark is stored, and the mark lands. It
/// is A's: B never reads it as its own loss; B's own mark still reads, and A's never does again.
#[test]
fn a_loss_mark_belongs_to_its_ticket_and_never_reads_as_the_next_ones() {
    let (mut control, publisher) = pair(EngineEpoch(1));
    let a = control.prepare_pressed(PRESS).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut main = Some(control);
    *publisher.lost_hook.lock().unwrap() = Some(Box::new(move || {
        if let Some(mut control) = main.take() {
            tx.send((control.prepare_pressed(PRESS).unwrap(), control)).unwrap();
        }
    }));
    publisher.mark_press_lost(a.ticket());
    let (b, _control) = rx.try_recv().expect("Main prepared B between the check and the store");
    *publisher.lost_hook.lock().unwrap() = None;
    assert!(!b.press_lost(), "A's stale mark is not B's loss");
    assert!(!a.press_lost(), "A is superseded");
    publisher.mark_press_lost(b.ticket());
    assert!(b.press_lost(), "B's own mark reads");
    publisher.mark_press_lost(a.ticket());
    assert!(b.press_lost(), "a stale mark of A changes nothing of B's");
}

#[test]
fn the_press_stays_with_a_started_pass_and_is_pending_only_before_its_latch() {
    let (mut control, mut publisher) = pair(EngineEpoch(1));
    let reader = control.prepare_pressed(Press { host_ns: 42, fallback: None }).unwrap();
    assert!(publisher.waiting(reader.ticket()));
    assert_eq!(publisher.pending_press(), Some((reader.ticket(), 42)), "a start waiting for the clock still has its press pending");
    let point = Point { host_ns: 1, output_frame: 2, position: crate::timeline_map::Position { sample: 3, fraction: 0, denominator: 1 } };
    assert!(publisher.start(reader.ticket(), point));
    assert_eq!(publisher.pending_press(), None, "latched: no longer pending");
    assert_eq!(reader.press(), Some(Press { host_ns: 42, fallback: None }), "the writer reads it after the latch");
}

#[test]
fn reading_a_pending_press_allocates_nothing() {
    let (mut control, publisher) = pair(EngineEpoch(1));
    let _reader = control.prepare_pressed(PRESS).unwrap();
    let (seen, heap) = transit_rt::testing::measure(|| publisher.pending_press());
    assert!(heap.is_zero(), "{heap:?}");
    assert!(seen.is_some());
}

/// Review N4: `pending_press` never pairs one ticket's state with another ticket's press. Main
/// prepares pressed tickets back to back (each its own press time) while another thread reads the
/// pending press; every (ticket, press) it sees is one Main prepared. On x86 the loads stay in
/// order, so the mutation that removes the fence between the press load and the state recheck
/// (`--cfg transit_history_mutation="press_fence"`) can only fail this test on a weakly ordered
/// CPU (arm64); the count of reads that saw a press is printed as evidence the race ran.
#[test]
fn a_pending_press_is_never_paired_with_another_tickets_press() {
    const MOST: u64 = 2_000_000;
    let press_of = |i: u64| 1_000 + i * 7;
    const READS: usize = 1_000;
    const TICKETS: u64 = 500_000;
    let (mut control, publisher) = pair(EngineEpoch(1));
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (done, reads, started) = (std::sync::Arc::clone(&done), std::sync::Arc::clone(&reads), std::sync::Arc::clone(&started));
        std::thread::spawn(move || {
            // Ticket `i` (from 0) has sequence `(i + 1) * (FLAGS + 1)` and press `press_of(i)`.
            let (mut seen, mut wrong) = (0usize, Vec::new());
            started.store(true, Ordering::Release);
            while !done.load(Ordering::Acquire) {
                if let Some((ticket, ns)) = publisher.pending_press() {
                    seen += 1;
                    let expected = (ticket.sequence / (FLAGS + 1)).checked_sub(1).map(press_of);
                    if expected != Some(ns) && wrong.len() < 5 {
                        wrong.push((ticket, ns));
                    }
                    reads.store(seen, Ordering::Release);
                }
                std::hint::spin_loop();
            }
            (seen, wrong)
        })
    };
    // The reader runs before Main prepares anything: a handshake, not a wait on the clock.
    while !started.load(Ordering::Acquire) {
        std::hint::spin_loop();
    }
    let mut tickets = 0;
    for i in 0..MOST {
        if i >= TICKETS && reads.load(Ordering::Acquire) >= READS {
            break;
        }
        tickets = i + 1;
        let r = control.prepare_pressed(Press { host_ns: press_of(i), fallback: None }).unwrap();
        assert_eq!(r.ticket().sequence, (i + 1) * (FLAGS + 1), "the sequence stride the reader checks by");
    }
    done.store(true, Ordering::Release);
    let (seen, wrong) = reader.join().unwrap();
    println!("pending press stress: {seen} reads saw a pending press over {tickets} tickets");
    assert!(wrong.is_empty(), "a ticket paired with another ticket's press: {wrong:?}");
}

/// Review N2: `Reader::press` never pairs its ticket's state with another ticket's press. Main
/// prepares pressed tickets back to back (each its own press time, fallback generation and frame)
/// while `readers` reading threads each hold a Reader of the pending ticket and call `press()` on it
/// back to back until a later ticket supersedes it (the coordinator's R2, 2026-12-16: no channel
/// poll between reads, so the first state check, the three field loads and the recheck of one read
/// run while Main rewrites the fields). Every press read is that Reader's own ticket's, or None. On
/// x86 the loads stay in order, so the mutation that removes the fence between the field loads and
/// the state recheck (`--cfg transit_history_mutation="reader_press_fence"`) can only fail this
/// test on a weakly ordered CPU (arm64). Printed as evidence the race window ran: the reads that
/// saw a press, and the reads that met a superseding preparation (the first check passed, the
/// recheck failed: Main's preparation of the next ticket fell between them). Qualified at 1, 2, 4
/// and 8 reading threads.
///
/// STATUS: the fence and this stress test are in; the mutation `reader_press_fence` does NOT bite
/// on x86 (loads stay in order there). Its control runs on arm64 (`.github/workflows/arm64-fences.yml`).
#[test]
fn a_readers_press_is_never_paired_with_another_tickets_press() {
    for readers in [1usize, 2, 4, 8] {
        reader_press_stress(readers);
    }
}

fn reader_press_stress(readers: usize) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
    const MOST: u64 = 4_000_000;
    const TICKETS: u64 = 2_000_000;
    // Reads that met a superseding preparation, per reading thread, before Main may stop.
    const MET: u64 = 10_000;
    // Ticket `i` (from 0) has sequence `(i + 1) * (FLAGS + 1)` and this press.
    let press_of = |i: u64| Press { host_ns: 1_000 + i * 7, fallback: Some(PressFallback { generation: i + 3, frame: i * 5 + 11 }) };
    let (mut control, _publisher) = pair(EngineEpoch(1));
    let shared = Arc::clone(&control.shared);
    let done = Arc::new(AtomicBool::new(false));
    let met = Arc::new(AtomicU64::new(0));
    let ready = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::new();
    for _ in 0..readers {
        let (shared, done, met, ready) = (Arc::clone(&shared), Arc::clone(&done), Arc::clone(&met), Arc::clone(&ready));
        threads.push(std::thread::spawn(move || {
            let (mut seen, mut wrong) = (0u64, Vec::new());
            // One Reader, pointed at each pending ticket in turn: what Main hands out for it (its
            // fields are published before the PENDING store, a release, read here by an acquire).
            let mut r = Reader { shared: Arc::clone(&shared), ticket: Ticket { engine: shared.engine, sequence: 0 } };
            ready.fetch_add(1, Ordering::AcqRel);
            while !done.load(Ordering::Acquire) {
                let state = shared.state.load(Ordering::Acquire);
                if state & FLAGS != PENDING || state & !FLAGS == r.ticket.sequence {
                    std::hint::spin_loop();
                    continue;
                }
                r.ticket.sequence = state & !FLAGS;
                let before = recheck_misses();
                // Back to back until a later ticket supersedes it.
                while let Some(press) = r.press() {
                    seen += 1;
                    let expected = (r.ticket.sequence / (FLAGS + 1)).checked_sub(1).map(press_of);
                    if expected != Some(press) && wrong.len() < 5 {
                        wrong.push((r.ticket, press));
                    }
                }
                met.fetch_add(recheck_misses() - before, Ordering::AcqRel);
            }
            (seen, recheck_misses(), wrong)
        }));
    }
    // Every reading thread runs before Main prepares anything: a handshake, not a wait on the clock.
    while ready.load(Ordering::Acquire) < readers {
        std::hint::spin_loop();
    }
    let mut tickets = 0;
    for i in 0..MOST {
        if i >= TICKETS && met.load(Ordering::Acquire) >= MET * readers as u64 {
            break;
        }
        tickets = i + 1;
        let r = control.prepare_pressed(press_of(i)).unwrap();
        assert_eq!(r.ticket().sequence, (i + 1) * (FLAGS + 1), "the sequence stride the readers check by");
    }
    done.store(true, Ordering::Release);
    // A last ticket without a press supersedes the one a reader may still be reading back to back.
    let _ = control.prepare().unwrap();
    for (k, t) in threads.into_iter().enumerate() {
        let (seen, misses, wrong) = t.join().unwrap();
        println!(
            "reader press stress, {readers} readers, reader {k}: {seen} reads saw a press; {misses} reads met a superseding preparation over {tickets} tickets"
        );
        assert!(wrong.is_empty(), "{readers} readers: a Reader's press paired with another ticket's: {wrong:?}");
    }
}
