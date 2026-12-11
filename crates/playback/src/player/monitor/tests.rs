#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

fn note(n: u8) -> MonitorEvent {
    MonitorEvent::message(Dir::In, 1, u64::from(n), &[0x90, n, 100])
}

#[test]
fn ring_push_drain_and_drop_counting() {
    let (hub, mut tap_in, mut tap_out) = Hub::new();
    for i in 0..RING {
        tap_in.push(note((i % 100) as u8));
    }
    assert_eq!(hub.dropped(), (0, 0));
    tap_in.push(note(1));
    tap_in.push(note(2));
    tap_out.push(MonitorEvent::message(Dir::Out, 0, 5, &[0x80, 60, 0]));
    assert_eq!(hub.dropped(), (2, 0), "a full ring drops and counts per direction");
    let mut out = Vec::new();
    hub.drain(&mut out, 10);
    assert_eq!(out.len(), 11, "max per ring");
    hub.drain(&mut out, RING * 2);
    assert_eq!(out.len(), RING + 1, "the rest, none of the dropped");
    let mut again = Vec::new();
    hub.drain(&mut again, 10);
    assert!(again.is_empty());
    tap_in.push(note(3));
    assert_eq!(hub.dropped(), (2, 0), "space is free again");
}

#[test]
fn element_layout() {
    assert_eq!(std::mem::size_of::<MonitorEvent>(), 24);
    let e = MonitorEvent::message(Dir::In, 7, 9, &[0xB3, 64, 127]);
    assert_eq!((e.channel, e.status, e.data1, e.data2, e.port, e.host_ns), (3, 0xB3, 64, 127, 7, 9));
    assert_eq!(MonitorEvent::message(Dir::In, 0, 0, &[0xF8]).channel, NO_CHANNEL);
    assert_eq!(MonitorEvent::sysex(Dir::In, 0, 0, 300).sysex_len, 300);
}

/// A snapshot of a port that has a valid fit at 120 BPM, its last pulse at `last`.
fn snapshot(id: u64, last: u64, lock: Lock) -> Snapshot {
    let b = 60e9 / (24.0 * 120.0);
    Snapshot {
        opening: id,
        epoch: 1,
        revision: 40,
        fit: Some(follow::Fit { c_ref: 40, a: last as f64, b, k: 0.0 }),
        count: 40,
        received: 40,
        last_stamp: last,
        accepted: 25,
        lock,
        shown: Some(120.0),
        display: DisplayState::Steady,
        ..Snapshot::default()
    }
}

/// The readout (ADR 0043 amendment 2026-12-10 (2), item 1.5): a slot publishes the follower's
/// snapshot; the view is Waiting with the last measured tempo once more than one beat has passed
/// since the last pulse (item 3.2), and a released slot shows nothing.
#[test]
fn slots_publish_the_clock_readout_and_judge_it_at_the_reading_time() {
    let (hub, tap, _out) = Hub::new();
    let shared = tap.shared();
    let slot = shared.claim(5).unwrap();
    assert_ne!(shared.claim(6).unwrap(), slot, "claims take different slots");
    assert_eq!(hub.input_rate(5, 2_000), (None, false), "no Clock yet");
    let last = 1_000_000;
    let locked = snapshot(5, last, Lock::Locked);
    shared.publish_clock(slot, &locked);
    shared.publish_sensing(slot, 1_000);
    let expiry = locked.expires_at().unwrap();
    assert_eq!(expiry, last + 500_000_000, "one beat at 120 BPM");
    let live = ClockView { lock: Lock::Locked, bpm: Some(120.0), measuring: false };
    assert_eq!(hub.input_rate(5, expiry), (Some(live), true), "exactly one beat after the last pulse");
    let lost = ClockView { lock: Lock::Waiting, ..live };
    assert_eq!(hub.input_rate(5, expiry + 1).0, Some(lost), "just past one beat: Waiting, last measured held");
    assert!(!hub.input_rate(5, 1_000 + SENSING_TIMEOUT_NS + 1).1);
    // A snapshot of another opening in the slot is not this input's.
    shared.publish_clock(slot, &snapshot(9, last, Lock::Locked));
    assert_eq!(hub.input_rate(5, last).0, None);
    shared.publish_clock(slot, &snapshot(5, last, Lock::Acquiring));
    shared.release(slot);
    assert_eq!(hub.input_rate(5, last), (None, false));
}

#[test]
fn the_view_says_measuring_only_while_acquiring_on_the_short_line() {
    let mut s = snapshot(5, 0, Lock::Acquiring);
    s.display = DisplayState::Measuring;
    assert!(ClockView::of(&s, 0).unwrap().measuring);
    s.lock = Lock::Locked;
    assert!(!ClockView::of(&s, 0).unwrap().measuring);
    s.received = 0;
    assert_eq!(ClockView::of(&s, 0), None, "no Clock received: no view");
}

#[test]
fn sysex_prefixes_follow_bounded_drains_without_allocating_on_producers() {
    let (hub, mut input, mut output) = Hub::new();
    let bytes = [0x31; 100];
    let ((), allocations) = transit_rt::testing::measure(|| {
        input.push_sysex(7, 10, 100, &bytes);
        input.push_sysex(7, 11, 2, &[0xF0, 0xF7]);
        output.push_sysex(1, 12, 3, &[0xF0, 1, 0xF7]);
    });
    assert!(allocations.is_zero(), "{allocations:?}");
    let mut events = Vec::new();
    hub.drain(&mut events, 1);
    let captured = hub.take_sysex();
    assert_eq!(events.len(), 2);
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0].len, 64);
    assert_eq!(captured[0].bytes, [0x31; 64]);
    assert_eq!(events[0].sysex_len, 100);
    assert_eq!((captured[0].dir, captured[0].id), (events[0].dir, events[0].sysex_id));
    assert_eq!(captured[1].dir, Dir::Out);
    assert!(hub.take_sysex().is_empty());
    events.clear();
    hub.drain(&mut events, 1);
    let captured = hub.take_sysex();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].len, 2);
    assert_eq!(&captured[0].bytes[..2], &[0xF0, 0xF7]);
    assert_eq!(captured[0].id, events[0].sysex_id);
    assert_ne!(captured[0].id, 1);
}

#[test]
fn mixed_notes_and_sysex_keep_every_payload_with_its_event_under_a_bounded_drain() {
    let (hub, mut input, _output) = Hub::new();
    // Pattern: note, note, sysex, note, sysex, sysex, note ... so a bounded drain splits runs.
    let mut expected = Vec::new();
    for i in 0..30u8 {
        let host = u64::from(i) * 10;
        if matches!(i % 7, 2 | 4 | 5) {
            input.push_sysex(1, host, 3, &[0xF0, i, 0xF7]);
            expected.push(i);
        } else {
            input.push(MonitorEvent::message(Dir::In, 1, host, &[0x90, 60, 100]));
        }
    }
    let mut seen = Vec::new();
    let mut total_events = 0;
    loop {
        let mut events = Vec::new();
        hub.drain(&mut events, 3);
        if events.is_empty() {
            break;
        }
        total_events += events.len();
        let payloads = hub.take_sysex();
        let with_id: Vec<_> = events.iter().filter(|e| e.sysex_id != 0).collect();
        assert_eq!(with_id.len(), payloads.len(), "no payload lost or taken by a non-SysEx event");
        for (event, payload) in with_id.iter().zip(&payloads) {
            assert_eq!(event.sysex_id, payload.id);
            assert_eq!((payload.bytes[0], payload.len), (0xF0, 3));
            assert_eq!(u64::from(payload.bytes[1]) * 10, event.host_ns, "payload belongs to its event");
            seen.push(payload.bytes[1]);
        }
    }
    assert_eq!(total_events, 30);
    assert_eq!(seen, expected);
}

#[test]
fn sysex_full_ring_drops_both_halves_and_recovers_without_payload_mismatch() {
    let (hub, mut input, _output) = Hub::new();
    for _ in 0..RING {
        input.push(note(1));
    }
    input.push_sysex(1, 1, 3, &[0xF0, 5, 0xF7]);
    assert_eq!(hub.dropped(), (1, 0));
    let mut events = Vec::new();
    hub.drain(&mut events, RING);
    assert!(hub.take_sysex().is_empty());
    for i in 0..RING {
        input.push_sysex(1, i as u64, 3, &[0xF0, (i % 128) as u8, 0xF7]);
    }
    input.push_sysex(1, 1, 3, &[0xF0, 5, 0xF7]);
    assert_eq!(hub.dropped(), (2, 0));
    events.clear();
    hub.drain(&mut events, RING);
    let captured = hub.take_sysex();
    assert_eq!(captured.len(), RING);
    for (i, (event, payload)) in events.iter().zip(captured.iter()).enumerate() {
        assert_eq!(event.sysex_id, payload.id);
        assert_eq!(payload.bytes[1], (i % 128) as u8);
    }
    input.push_sysex(1, 2, 2, &[0xF0, 0xF7]);
    events.clear();
    hub.drain(&mut events, 1);
    assert_eq!(hub.take_sysex()[0].id, events[0].sysex_id);
}
