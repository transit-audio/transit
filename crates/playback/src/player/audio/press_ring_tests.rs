//! N7 judgment section 4 (replay capacity) and ADR 0073 amendment 2026-12-13 part 7.7: the press's
//! replay ring says the press may have lost MIDI only when it actually evicted an entry that could
//! belong to the press (arrived at or after it), never because it is full, and never by the oldest
//! entry it still holds. Every case replays the eligible entries it kept once, in order.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{PressMidi, RECENT};
use crate::midi_capture::CapturedEvent;
use crate::record::start;
use transit_mix::{EngineEpoch, Message, NoteId};
use transit_model::TrackId;

/// The press's host time; arrivals are host times too.
const PRESS: u64 = 1_000_000;

fn event(frame: u64) -> CapturedEvent {
    CapturedEvent {
        frame,
        track: TrackId(1),
        channel: 0,
        message: Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE },
        approximate: false,
        lead: 0,
        unmapped: false,
        press: false,
    }
}

/// Remembers `arrivals` in order (each event's frame its index), then the press is first seen:
/// (the frames replayed into the capture, whether the press says MIDI may have been lost).
fn replay(arrivals: &[u64]) -> (Vec<u64>, bool) {
    let mut ring = PressMidi::new();
    for (k, &arrival) in arrivals.iter().enumerate() {
        ring.remember(arrival, event(k as u64));
    }
    let (mut control, publisher) = start::pair(EngineEpoch(1));
    let reader = control.prepare_pressed(start::Press { host_ns: PRESS, fallback: None }).unwrap();
    let (mut capture, mut sink) = crate::midi_capture::pair(4 * RECENT);
    capture.begin_pass(&[1]);
    assert_eq!(ring.begin(&publisher, false, Some(&mut sink)), Some(PRESS), "the press window opens");
    let again = ring.work;
    ring.begin(&publisher, false, Some(&mut sink));
    assert_eq!((ring.work.scanned, ring.work.replayed), (again.scanned, again.replayed), "never replayed twice for one ticket");
    capture.poll();
    assert!(capture.events().iter().all(|e| e.press), "every replayed event is press lead");
    (capture.events().iter().map(|e| e.frame).collect(), reader.press_lost())
}

#[test]
fn the_ring_reports_a_press_loss_only_when_it_evicted_an_eligible_entry() {
    for (n, lost) in [(RECENT - 1, false), (RECENT, false), (RECENT + 1, true)] {
        let (replayed, said) = replay(&vec![PRESS; n]);
        let kept: Vec<u64> = (n.saturating_sub(RECENT) as u64..n as u64).collect();
        assert_eq!(replayed, kept, "{n} eligible entries: the newest {RECENT} at most, once, in order");
        assert_eq!(said, lost, "{n} eligible entries: loss only past the ring's capacity");
    }
}

#[test]
fn a_full_ring_of_entries_before_the_press_evicts_without_a_loss() {
    let (replayed, said) = replay(&vec![PRESS - 1; 3 * RECENT]);
    assert!(replayed.is_empty(), "nothing before the press is replayed");
    assert!(!said, "evicting entries that precede the press loses nothing of it");
}

#[test]
fn mixed_evictions_report_a_loss_only_when_an_evicted_entry_was_eligible() {
    // 1,500 before the press, then a full ring of eligible ones: only ineligible entries evicted.
    let mut arrivals = vec![PRESS - 10; 1_500];
    arrivals.extend(std::iter::repeat_n(PRESS + 10, RECENT));
    let (replayed, said) = replay(&arrivals);
    assert_eq!(replayed.len(), RECENT, "the whole ring is eligible and replayed");
    assert!(!said, "only entries before the press were evicted");
    // One eligible more: the oldest eligible entry is evicted.
    arrivals.push(PRESS + 10);
    let (replayed, said) = replay(&arrivals);
    assert_eq!(replayed.len(), RECENT);
    assert!(said, "an eligible entry was evicted");
}

/// The judgment's capture table, "cancel, rearm and consecutive punches": a second press on the
/// same ring never inherits the first one's replay or loss.
#[test]
fn a_second_press_never_reuses_the_first_presss_replay_or_loss() {
    // The first press's entries are stamped late enough to be eligible for either press, so only
    // the ring's reset at a replay keeps them (and their eviction) from the second.
    let mut ring = PressMidi::new();
    for k in 0..=RECENT as u64 {
        ring.remember(PRESS + 60, event(k));
    }
    let (mut control, publisher) = start::pair(EngineEpoch(1));
    let (mut capture, mut sink) = crate::midi_capture::pair(4 * RECENT);
    capture.begin_pass(&[1]);
    let first = control.prepare_pressed(start::Press { host_ns: PRESS, fallback: None }).unwrap();
    ring.begin(&publisher, false, Some(&mut sink));
    assert!(first.press_lost(), "the first press lost an eligible entry");
    // The first punch is cancelled; nothing captures; three events are serviced; a second press.
    control.cancel();
    ring.begin(&publisher, false, None);
    for k in 0..3 {
        ring.remember(PRESS + 100, event(10_000 + k));
    }
    let second = control.prepare_pressed(start::Press { host_ns: PRESS + 50, fallback: None }).unwrap();
    capture.begin_pass(&[1]);
    ring.begin(&publisher, false, Some(&mut sink));
    capture.poll();
    let frames: Vec<u64> = capture.events().iter().map(|e| e.frame).collect();
    assert_eq!(frames, vec![10_000, 10_001, 10_002], "the second press replays its own entries, none of the first's");
    assert!(!second.press_lost(), "nothing eligible for the second press was evicted");
}

#[test]
fn an_eligible_entry_evicted_behind_out_of_order_arrivals_is_a_loss() {
    // An eligible arrival serviced first, then a full ring of events serviced later whose arrival
    // stamps precede the press: the oldest entry the ring still holds is older than the press, yet
    // an eligible one was evicted.
    let mut arrivals = vec![PRESS + 5];
    arrivals.extend(std::iter::repeat_n(PRESS - 5, RECENT));
    let (replayed, said) = replay(&arrivals);
    assert!(replayed.is_empty(), "no kept entry is eligible");
    assert!(said, "the evicted entry was eligible, whatever the oldest kept arrival says");
}
