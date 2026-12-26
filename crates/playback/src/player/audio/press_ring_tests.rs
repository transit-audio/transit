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
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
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
    assert_eq!(ring.begin(publisher.pending_press(), &publisher, false, Some(&mut sink)), Some(PRESS), "the press window opens");
    let again = ring.work;
    ring.begin(publisher.pending_press(), &publisher, false, Some(&mut sink));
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
    ring.begin(publisher.pending_press(), &publisher, false, Some(&mut sink));
    assert!(first.press_lost(), "the first press lost an eligible entry");
    // The first punch is cancelled; nothing captures; three events are serviced; a second press.
    control.cancel();
    ring.begin(publisher.pending_press(), &publisher, false, None);
    for k in 0..3 {
        ring.remember(PRESS + 100, event(10_000 + k));
    }
    let second = control.prepare_pressed(start::Press { host_ns: PRESS + 50, fallback: None }).unwrap();
    capture.begin_pass(&[1]);
    ring.begin(publisher.pending_press(), &publisher, false, Some(&mut sink));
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

/// G8 as amended 2026-12-16 (N7(b)), at the ring: a stream's controller writes kept with their
/// prior entries, then the press first seen and the capture started in the same service.
mod at_press {
    use super::*;
    use crate::live_controllers::Stream;

    const KEYS: Stream = Stream { slot: 0, id: 1 };

    fn pedal(value: u8) -> Message {
        Message::Control { cc: 64, value }
    }

    struct Ring {
        ring: PressMidi,
        sink: crate::midi_capture::Sink,
        capture: crate::midi_capture::Capture,
    }

    impl Ring {
        fn new() -> Self {
            let (mut capture, sink) = crate::midi_capture::pair(4 * RECENT);
            capture.begin_pass(&[KEYS.id]);
            Ring { ring: PressMidi::new(), sink, capture }
        }

        /// A live `message` serviced while no press is open: observed by the table, kept by the
        /// ring as an admitted event (`admitted`) or for its prior entry only.
        fn service(&mut self, arrival: u64, frame: u64, message: Message, admitted: bool) {
            let write = self.sink.observe_at(KEYS, 0, &message, arrival);
            self.ring.keep(arrival, CapturedEvent { message, ..event(frame) }, admitted, write);
        }

        /// The press first seen, the capture started with it: (the snapshot's pedal entries, the
        /// replayed controller events as (frame, message), whether the press says MIDI may be lost).
        fn press(mut self) -> (Vec<Message>, Vec<(u64, Message)>, bool) {
            let (mut control, publisher) = start::pair(EngineEpoch(1));
            let reader = control.prepare_pressed(start::Press { host_ns: PRESS, fallback: None }).unwrap();
            self.ring.begin(publisher.pending_press(), &publisher, false, Some(&mut self.sink));
            self.sink.follow_capture_at(Some(reader.ticket().sequence()), Some(self.ring.at_press()));
            self.ring.retire();
            self.capture.poll();
            let entries = self.capture.snapshot().iter().map(|e| e.message).collect();
            let events = self.capture.events().iter().filter(|e| crate::live_controllers::held(&e.message)).map(|e| (e.frame, e.message)).collect();
            (entries, events, reader.press_lost())
        }
    }

    /// Writes the table observed without admitting them (a rejected packet, a rack's input) in the
    /// press window: the state at the press is the value before them; they are never replayed.
    /// Control: the ring not keeping an observation-only write (only admitted events kept): the
    /// admitted change's prior entry is then the observation-only value, written after the press:
    /// the slot's history is exhausted and the snapshot holds the live value.
    #[test]
    fn observation_only_writes_in_the_window_leave_the_state_at_the_press_intact() {
        let mut r = Ring::new();
        r.service(PRESS - 10, 1, pedal(127), true);
        r.service(PRESS + 10, 2, pedal(0), false);
        r.service(PRESS + 20, 3, pedal(64), true);
        let (entries, events, lost) = r.press();
        assert_eq!(entries, vec![pedal(127)], "the pedal's state at the press, once");
        assert_eq!(events, vec![(3, pedal(64))], "the admitted change after the press, timed; the observed-only one never replayed");
        assert!(!lost, "nothing was lost");
        // Only observation-only writes after the press.
        let mut r = Ring::new();
        r.service(PRESS - 10, 1, pedal(127), true);
        r.service(PRESS + 10, 2, pedal(0), false);
        let (entries, events, lost) = r.press();
        assert_eq!((entries, events, lost), (vec![pedal(127)], vec![], false));
    }

    /// A slot whose history before the press was evicted: its first kept write after the press has
    /// a prior entry written after the press too, so the state at the press is not known. Nothing
    /// is invented: the slot keeps the live entry and its kept changes are not replayed (as before
    /// the amendment), and the press says MIDI may be missing; another slot is still exact.
    /// Control: the exhausted check removed (the evicted change's value would be the "state at the
    /// press").
    #[test]
    fn a_slot_whose_history_before_the_press_was_evicted_is_reported_and_keeps_the_live_entry() {
        let mut r = Ring::new();
        r.service(PRESS - 10, 1, pedal(127), true);
        r.service(PRESS - 5, 2, Message::Control { cc: 1, value: 10 }, true);
        // After the press: the pedal half lifted, then a full ring of notes evicts that change.
        r.service(PRESS + 10, 3, pedal(30), true);
        for k in 0..RECENT as u64 - 3 {
            r.ring.keep(PRESS + 20, event(100 + k), true, None);
        }
        r.service(PRESS + 30, 4, Message::Control { cc: 1, value: 90 }, true);
        r.service(PRESS + 40, 5, pedal(127), true);
        r.service(PRESS + 50, 6, pedal(0), true);
        let (entries, events, lost) = r.press();
        assert!(lost, "the press says MIDI may be missing");
        let pedals: Vec<Message> = entries.iter().copied().filter(|m| matches!(m, Message::Control { cc: 64, .. })).collect();
        assert_eq!(pedals, vec![pedal(0)], "the live entry, as before the amendment: never a guessed state at the press");
        assert!(entries.contains(&Message::Control { cc: 1, value: 10 }), "the wheel is exact: its state at the press");
        assert_eq!(events, vec![(4, Message::Control { cc: 1, value: 90 })], "the exhausted pedal's kept changes are not replayed; the wheel's are");
    }
}
