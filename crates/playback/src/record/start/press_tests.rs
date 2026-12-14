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
