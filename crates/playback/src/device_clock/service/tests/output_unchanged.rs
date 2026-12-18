//! Output clocks keep #794's recovery (recording placement is input only): a real output fitter
//! through the worker's snapshot publication, across a forward gap and a changed presentation
//! interval, and a new stream incarnation after a device change. Applied host times and frame
//! rates (`frame_to_host`, `femtoseconds_per_frame`) are checked against the true line.
use super::*;
use crate::device_clock::{ClockFitter, ClockKey, Direction, Quality, Reader, Stamp, Unavailable, observation_lane};

const RATE: u64 = 48_000;
const PERIOD: u64 = 2_048;
const OPENED: u64 = 1_000_000_000;

/// Callback `i`'s stamps: the block's first frame is presented `presentation` ns after its callback;
/// `gap` ns of host time were lost before it (frames contiguous).
fn stamp(i: u64, gap: u64, presentation: u64) -> (u64, Stamp) {
    let callback = OPENED + i * PERIOD * 1_000_000_000 / RATE + gap;
    let stamp = Stamp {
        host_callback_ns: callback,
        backend_callback_ns: callback as i64,
        backend_frame_ns: (callback + presentation) as i64,
        quality: Quality::BackendEstimate,
        offset_uncertainty_ns: None,
        discontinuity: false,
    };
    (callback, stamp)
}

struct Output {
    observer: crate::device_clock::Observer,
    pump: Pump,
    ui: SnapshotReader,
    audio: SnapshotReader,
    key: ClockKey,
}

fn open(generation: u64) -> Output {
    let key = ClockKey { generation, domain: generation, direction: Direction::Output };
    let (observer, observations) = observation_lane(key, RATE as u32);
    let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
    let (pump, ui, audio, _) = prepare(reader);
    Output { observer, pump, ui, audio, key }
}

impl Output {
    /// Deliver callback `i` and step the worker at its host time; the published map, if any.
    fn callback(&mut self, i: u64, gap: u64, presentation: u64) -> (u64, Option<crate::device_clock::ClockMap>) {
        let (host, stamp) = stamp(i, gap, presentation);
        assert!(self.observer.record(PERIOD as usize, stamp));
        assert!(self.pump.step(|| Some(host)));
        let ui = self.ui.poll_with(|| Some(host)).map;
        let audio = self.audio.poll_with(|| Some(host)).map;
        assert_eq!(ui.map(|m| m.revision), audio.map(|m| m.revision), "both snapshots publish the same fit");
        (host, ui)
    }
}

/// Check a published map against the true line: frame `frame` presented `presentation` ns after the
/// callback that starts it, `gap` ns later than without the loss.
fn assert_true(map: &crate::device_clock::ClockMap, key: ClockKey, now: u64, frame: u64, gap: u64, presentation: u64) {
    let truth = OPENED + frame * 1_000_000_000 / RATE + gap + presentation;
    let host = map.frame_to_host(key, frame, now).unwrap();
    assert!(host.abs_diff(truth) <= 1_000, "frame {frame}: host {host}, truth {truth}");
    let fs = map.femtoseconds_per_frame();
    let nominal = 1e15 / RATE as f64;
    assert!((fs as f64 / nominal - 1.0).abs() < 1e-6, "frame_fs {fs}");
}

#[test]
fn an_output_clock_recovers_from_a_gap_and_a_presentation_change_within_four_callbacks() {
    let mut output = open(8_341);
    let key = output.key;
    for i in 0..64 {
        output.callback(i, 0, 3_000_000);
    }
    let (now, map) = output.callback(64, 0, 3_000_000);
    assert_true(&map.unwrap(), key, now, 64 * PERIOD, 0, 3_000_000);
    // 200 ms lost: the map is withheld, then republished from the newest four callbacks.
    let mut recovered = None;
    for i in 65..80 {
        let (now, map) = output.callback(i, 200_000_000, 3_000_000);
        if let Some(map) = map {
            assert_true(&map, key, now, i * PERIOD, 200_000_000, 3_000_000);
            recovered.get_or_insert(i - 64);
        }
    }
    assert_eq!(recovered, Some(4), "republished on the fourth callback after the gap");
    // The presentation interval changes by 20 ms for good (only the frame stamps move): an output
    // clock restarts on it as #794 does, four callbacks later.
    let mut recovered = None;
    for i in 80..100 {
        let (now, map) = output.callback(i, 200_000_000, 23_000_000);
        if let Some(map) = map {
            assert_true(&map, key, now, i * PERIOD, 200_000_000, 23_000_000);
            recovered.get_or_insert(i - 79);
        }
    }
    assert_eq!(recovered, Some(4), "republished on the fourth callback after the presentation change");
}

#[test]
fn a_new_output_incarnation_after_a_device_change_fits_its_own_presentation_and_refuses_the_old() {
    let mut old = open(8_342);
    let mut map_old = None;
    for i in 0..40 {
        map_old = old.callback(i, 0, 3_000_000).1.or(map_old);
    }
    let map_old = map_old.unwrap();
    // The device change: a new stream with a 10 ms presentation interval.
    let mut new = open(8_343);
    let mut first = None;
    for i in 0..40 {
        let (now, map) = new.callback(i, 0, 10_000_000);
        if let Some(map) = map {
            assert_true(&map, new.key, now, i * PERIOD, 0, 10_000_000);
            first.get_or_insert(i);
            assert_eq!(map_old.frame_to_host(new.key, i * PERIOD, now), Err(Unavailable::WrongClock));
        }
    }
    // The new stream validates on its own schedule, no probation: 100 ms span after the open.
    assert_eq!(first, Some(3));
}
