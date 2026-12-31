#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::device_clock::{ClockFitter, ClockKey, Direction, Observer, Quality, Reader, Stamp, observation_lane};
use std::sync::mpsc;
use transit_rt::testing::measure;

fn fixture() -> (Observer, Pump, SnapshotReader, SnapshotReader) {
    let (observer, reader) = raw_fixture();
    let (pump, ui, audio, _) = prepare(reader);
    (observer, pump, ui, audio)
}

fn raw_fixture() -> (Observer, ClockReader) {
    let key = ClockKey { generation: 7, domain: 9, direction: Direction::Output };
    let (observer, observations) = observation_lane(key, 48_000);
    let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
    (observer, reader)
}

fn offer(observer: &mut Observer) -> u64 {
    let host = 1_000_000_000 + observer.next_frame() * 1_000_000_000 / 48_000;
    assert!(observer.record(
        240,
        Stamp {
            host_callback_ns: host,
            backend_callback_ns: host as i64,
            backend_frame_ns: host as i64,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        },
    ));
    host
}

#[test]
fn input_placement_is_latched_independently_of_ui_and_disk_progress() {
    let key = ClockKey { generation: 71, domain: 90, direction: Direction::Input };
    let (mut observer, observations) = observation_lane(key, 48_000);
    let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
    let (mut pump, ui, _, mut placements) = prepare(reader);
    let ui = Mutex::new(ui);
    let _held_ui = ui.lock().unwrap();
    let mut now = 0;
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
    }
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(1));
    let start = control.prepare().unwrap();
    let (placement, input) = mapping::pair(start.clone(), key);
    let input = input.with_lifetime(Arc::clone(&pump.state.finished));
    placements.push(placement).ok().unwrap();
    pump.step(|| Some(now));
    assert_eq!(input.frame(), Ok(None));
    let point = start::Point {
        host_ns: 1_100_000_000,
        output_frame: 22,
        position: crate::timeline_map::Position { sample: 100, fraction: 0, denominator: 1 },
    };
    assert!(publisher.start(start.ticket(), point));
    control.cancel(); // Stop before the mapping acknowledgment must preserve it.
    pump.step(|| Some(now)); // No new input callback is needed.
    assert_eq!(input.frame(), Ok(Some(4800)));
    pump.step(|| Some(now + 10_000_000_000)); // All current clock maps have expired.
    drop(pump);
    assert_eq!(input.frame(), Ok(Some(4800)), "a disk stall cannot erase the latched input origin");
}

#[test]
fn clock_worker_shutdown_rejects_both_queued_and_active_record_placements() {
    for queued in [false, true] {
        let (_, reader) = raw_fixture();
        let key = reader.key();
        let (mut pump, _, _, mut placements) = prepare(reader);
        let (mut control, _) = start::pair(transit_mix::EngineEpoch(1));
        let (placement, input) = mapping::pair(control.prepare().unwrap(), key);
        placements.push(placement).ok().unwrap();
        if !queued {
            pump.step(|| Some(0));
        }
        assert_eq!(input.frame(), Ok(None));
        drop(pump);
        assert!(input.frame().is_err(), "teardown must not strand a finalizing writer");
    }
}

#[test]
fn a_submission_racing_past_the_final_worker_drain_cannot_strand_its_reader() {
    let (_, reader) = raw_fixture();
    let key = reader.key();
    let (pump, _, _, mut placements) = prepare(reader);
    let finished = Arc::clone(&pump.state.finished);
    let (mut control, _) = start::pair(transit_mix::EngineEpoch(1));
    let (placement, input) = mapping::pair(control.prepare().unwrap(), key);
    let input = input.with_lifetime(finished);
    drop(pump);
    // Model Main being preempted after its preflight, then publishing after
    // the consumer's last drain. rtrb keeps this unread owner until Main drops.
    placements.push(placement).ok().unwrap();
    assert!(input.frame().is_err());
    assert!(!placements.is_full());
}

#[test]
fn ui_can_remain_locked_while_worker_fits_and_audio_places_events() {
    let (mut observer, mut pump, ui, mut audio) = fixture();
    let ui = Mutex::new(ui);
    let mut held_ui = ui.lock().unwrap();
    let (step, work) = mpsc::sync_channel::<()>(0);
    let (done, ready) = mpsc::sync_channel(0);
    let worker = std::thread::spawn(move || {
        for _ in work {
            let now = offer(&mut observer);
            assert!(pump.step(|| Some(now)));
            done.send((now, observer.next_frame() - 240)).unwrap();
        }
        pump
    });
    assert_ne!(worker.thread().id(), std::thread::current().id());
    let mut latest = 0;
    for index in 0..256 {
        step.send(()).unwrap();
        let (now, frame) = ready.recv().unwrap();
        latest = now;
        let (report, allocations) = measure(|| audio.poll_with(|| Some(now)));
        assert!(allocations.is_zero(), "{allocations:?}");
        if index >= 24 {
            let map = report.map.unwrap();
            assert_eq!(map.host_to_frame(map.key, now, now).unwrap(), frame);
            assert_eq!(map.quality, Quality::BackendEstimate);
            assert_eq!(map.offset_uncertainty_ns, None);
        }
        assert_eq!(report.publication.dropped, 0);
    }
    assert!(held_ui.poll_with(|| Some(latest)).map.is_some(), "a stalled UI receives the latest publication on its first read");
    step.send(()).unwrap();
    let (now, _) = ready.recv().unwrap();
    assert!(held_ui.poll_with(|| Some(now)).map.is_some(), "UI catches up after releasing its queue credit");
    drop(step);
    drop(worker.join().unwrap());
}

#[test]
fn an_unread_valid_snapshot_is_replaced_by_new_invalid_observations() {
    let (mut observer, mut pump, mut ui, mut audio) = fixture();
    let mut now = 0;
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
        audio.poll_with(|| Some(now));
        ui.poll_with(|| Some(now));
    }
    assert!(audio.poll_with(|| Some(now)).map.is_some());
    // Leave audio unread across many still-valid maps while UI continues reading.
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
        assert!(ui.poll_with(|| Some(now)).map.is_some());
    }
    assert!(observer.record(
        240,
        Stamp {
            host_callback_ns: now + 5_000_000,
            backend_callback_ns: 0,
            backend_frame_ns: 0,
            quality: Quality::Invalid,
            offset_uncertainty_ns: None,
            discontinuity: false,
        },
    ));
    assert!(pump.step(|| Some(now + 5_000_000)));
    assert!(ui.poll_with(|| Some(now + 5_000_000)).map.is_none());
    let (report, allocations) = measure(|| audio.poll_with(|| Some(now + 5_000_000)));
    assert!(allocations.is_zero());
    assert!(report.map.is_none(), "the latest invalid report replaces pre-discontinuity reports even before their time horizon");
    // Repeated reads retain the latest invalid report, never resurrect an old map.
    assert!(pump.step(|| Some(now + 10_000_000)));
    assert_eq!(audio.poll_with(|| Some(now + 10_000_000)).fitting.invalid, 1);
}

#[test]
fn cached_map_expires_without_another_worker_tick_or_valid_host_clock() {
    let (mut observer, mut pump, _, mut audio) = fixture();
    let mut now = 0;
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
        audio.poll_with(|| Some(now));
    }
    assert!(audio.poll_with(|| Some(now)).map.is_some());
    assert!(audio.poll_with(|| None).map.is_none());
    assert!(audio.poll_with(|| Some(now + 100_000_001)).map.is_none());
}

#[test]
fn stopped_or_finished_workers_never_leave_a_usable_cached_fit() {
    for mode in 0..2 {
        let (mut observer, mut pump, _, mut audio) = fixture();
        let mut now = 0;
        for _ in 0..32 {
            now = offer(&mut observer);
            assert!(pump.step(|| Some(now)));
            audio.poll_with(|| Some(now));
        }
        assert!(audio.poll_with(|| Some(now)).map.is_some());
        if mode == 0 {
            pump.state.stop.store(true, Ordering::Release);
            assert!(!pump.step(|| Some(now)));
            assert!(audio.poll_with(|| Some(now)).map.is_none(), "stop must invalidate before worker destruction");
        }
        drop(pump);
        assert!(audio.poll_with(|| Some(now)).map.is_none());
    }
}

#[test]
fn native_service_can_stop_with_no_ui_pump_and_wakes_its_worker() {
    let (_, reader) = crate::device_clock::stream_clock(Direction::Output, 48_000).unwrap();
    let mut service = ClockService::start(reader).unwrap();
    let mut audio = service.take_audio_reader().unwrap();
    assert!(service.take_audio_reader().is_none());
    service.request_stop();
    assert!(audio.poll().map.is_none());
    transit_rt::testing::stall::until("the stopped clock worker finishing", || service.is_finished());
    assert!(service.report().map.is_none());
}

/// A clock worker held still by the test gate (a worker the scheduler does not run): the lane
/// keeps the oldest [`OBSERVATIONS`] observations and refuses the newest, nothing is published
/// meanwhile, and after the release the worker takes exactly the kept ones, then reads what comes
/// next with no further loss. Control: the same offers to a worker never held lose nothing.
#[test]
fn a_held_worker_overflows_its_lane_and_drains_what_was_kept_after_the_release() {
    use crate::device_clock::{OBSERVATIONS, held};
    let kept = OBSERVATIONS as u64;
    for hold in [true, false] {
        let gate = held::WorkerGate::default();
        let _installed = held::install(&gate);
        let (callback, reader) = crate::device_clock::stream_clock(Direction::Input, 48_000).unwrap();
        let mut observer = callback.observer;
        let service = ClockService::start(reader).unwrap();
        // Invalid stamps: each observation the worker takes is counted once.
        let taken = |n: u64| {
            transit_rt::testing::stall::until("the worker took the observations", || service.report().fitting.invalid == n);
        };
        let held = hold.then(|| gate.hold());
        for n in 1..=kept + 5 {
            assert_eq!(observer.record(64, Stamp::INVALID), !hold || n <= kept, "observation {n}, held {hold}");
            if !hold && n.is_multiple_of(kept / 4) {
                taken(n);
            }
        }
        if hold {
            assert_eq!(service.report().fitting.invalid, 0, "a held worker publishes nothing");
        }
        drop(held);
        let lost = if hold { 5 } else { 0 };
        taken(kept + 5 - lost);
        assert!(observer.record(64, Stamp::INVALID), "the drained lane takes the next observation");
        taken(kept + 6 - lost);
        assert_eq!(service.report().publication.dropped, lost, "held {hold}");
    }
}

#[test]
fn dropping_service_does_not_join_a_worker_paused_by_the_scheduler() {
    let (_, pump, ui, audio) = fixture();
    let state = Arc::clone(&pump.state);
    let (release, held) = mpsc::sync_channel::<()>(0);
    let worker = std::thread::spawn(move || {
        held.recv().unwrap();
        drop(pump);
    });
    let (placements, _) = rtrb::RingBuffer::new(8);
    let service = ClockService {
        ui: Mutex::new(ui),
        audio: Some(audio),
        state: Arc::clone(&state),
        worker,
        placements,
        key: ClockKey { generation: 7, domain: 9, direction: Direction::Output },
    };
    let (done, returned) = mpsc::sync_channel(1);
    let owner = std::thread::spawn(move || {
        drop(service);
        done.send(()).unwrap();
    });
    let completed = returned.recv_timeout(transit_rt::testing::stall::bound());
    release.send(()).unwrap(); // Always release, including a mutation that joins.
    owner.join().unwrap();
    assert!(completed.is_ok(), "control waited for the clock worker during drop");
    assert!(state.stop.load(Ordering::Acquire));
}

#[test]
fn callbacks_slower_than_four_worker_periods_still_get_recent_maps() {
    let (mut observer, mut pump, mut ui, mut audio) = fixture();
    let mut placed = 0;
    let mut now = 0;
    // Real device ordinals at 2048 / 48 kHz, maintenance at 5 ms. UI is left
    // completely unread; audio reads only once per device callback.
    for tick in 0..400_u64 {
        now = 1_000_000_000 + tick * 5_000_000;
        let callback_at = 1_000_000_000 + observer.next_frame() * 1_000_000_000 / 48_000;
        let callback = now >= callback_at;
        if callback {
            assert!(observer.record(
                2048,
                Stamp {
                    host_callback_ns: callback_at,
                    backend_callback_ns: callback_at as i64,
                    backend_frame_ns: callback_at as i64,
                    quality: Quality::BackendEstimate,
                    offset_uncertainty_ns: None,
                    discontinuity: false,
                }
            ));
        }
        assert!(pump.step(|| Some(now)));
        if callback {
            let (report, heap) = measure(|| audio.poll_with(|| Some(now)));
            assert!(heap.is_zero());
            assert_eq!(report.publication.dropped, 0);
            if tick >= 40 {
                let map = report.map.unwrap();
                let expected = (now - 1_000_000_000) * 48_000 / 1_000_000_000;
                assert!(map.host_to_frame(map.key, now, now).unwrap().abs_diff(expected) <= 1);
                placed += 1;
            }
        }
    }
    assert!(placed >= 39);
    // First UI read after two seconds still sees the current valid estimate.
    assert!(ui.poll_with(|| Some(now)).map.is_some());
}

#[test]
fn native_worker_fits_without_ui_and_stop_wakes_a_long_park() {
    let (mut observer, reader) = raw_fixture();
    let mut now = 0;
    for _ in 0..32 {
        now = offer(&mut observer);
    }
    // Same native loop as start(), with a deterministic clock and a deliberately
    // long park. Removing fitting or unpark must fail without a timing race over
    // the normal 5 ms timeout. The watchdog is only a test deadlock guard.
    let mut service = ClockService::start_with(reader, move || Some(now), Duration::from_secs(3600)).unwrap();
    let mut audio = service.take_audio_reader().unwrap();
    let held_ui = service.ui.lock().unwrap();
    // Far below the 3600 s park, so a worker that only the park timeout wakes cannot pass.
    let deadline = transit_rt::testing::stall::deadline();
    let mut fitted = false;
    while std::time::Instant::now() < deadline && !service.is_finished() {
        let (report, heap) = measure(|| audio.poll_with(|| Some(now)));
        assert!(heap.is_zero());
        if report.map.is_some() {
            fitted = true;
            break;
        }
        std::thread::yield_now();
    }
    service.request_stop();
    let deadline = transit_rt::testing::stall::deadline();
    while !service.is_finished() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    let woke = service.is_finished();
    service.worker.thread().unpark(); // Cleanup even for the removed-unpark mutant.
    drop(held_ui);
    assert!(fitted, "the actual native worker must maintain fits with no UI polling");
    assert!(woke, "stop must wake the parked native worker");
    assert!(audio.poll_with(|| Some(now)).map.is_none());
}

mod contract;
mod contract_counterexamples;
mod contract_displaced;
mod contract_dropouts;
mod contract_duplex;
mod contract_excursion;
mod contract_observed;
mod contract_pending;
mod contract_pinning;
mod contract_startup;
mod contract_three_outcomes;
mod displaced;
mod displaced_census;
mod displaced_rig_tests;
mod displaced_stream;
mod displaced_sweep;
mod displaced_widened;
mod displaced_witness;
mod observed_compare;
mod observed_decide;
mod observed_duty;
mod observed_feed;
mod observed_history;
mod observed_intervals;
mod observed_trace;
mod output_unchanged;
mod placement_isolation;
mod starvation_report;

/// The Measure again flicker (External Instrument card, Focusrite USB ASIO at 64 frames): a steady
/// device must give every UI frame the same answer. The fitter rejects single fits when bunched
/// arrivals put a callback more than 2 ms off the line, and its map comes and goes with them; that
/// is not evidence of a changed clock (no invalid stamp, no discontinuity), so settled holds.
#[test]
fn a_steady_device_reports_one_settled_answer_at_every_ui_rate() {
    let mut map_flips_seen = 0;
    for service_ns in [0, 1_000_000, 2_000_000, 3_000_000] {
        for jitter_ns in [100_000, 400_000] {
            let stream = super::testing::steady_asio_stream(service_ns, jitter_ns, service_ns ^ jitter_ns ^ 0x9e37_79b9, 12);
            for ui_hz in [60, 144] {
                for phase_ns in [0, 1_700_000, 4_100_000, 11_300_000] {
                    let reports = super::testing::ui_reports(&stream, ui_hz, phase_ns);
                    let last = *reports.last().unwrap();
                    let reads: Vec<(bool, bool)> = reports.iter().map(|r| (r.settled, r.map.is_some())).collect();
                    let case = format!("service {service_ns} ns, jitter {jitter_ns} ns, UI {ui_hz} Hz, phase {phase_ns} ns");
                    assert_eq!(last.fitting.invalidations(), 0, "{case}: a steady stream has no invalidation");
                    let unsettled = reads.iter().filter(|(settled, _)| !settled).count();
                    let flips = reads.windows(2).filter(|w| w[0].0 != w[1].0).count();
                    assert_eq!((unsettled, flips), (0, 0), "{case}: of {} UI frames, unsettled in {unsettled}, flipped {flips} times", reads.len());
                    map_flips_seen += reads.windows(2).filter(|w| w[0].1 != w[1].1).count();
                }
            }
        }
    }
    assert!(map_flips_seen > 0, "the bunched 3 ms cadence must still make the fitter's map come and go (the case the card flickered on)");
}

/// Settled goes on evidence, at once: an invalid stamp (and comes back only after a second with
/// no other), silence longer than the stated bound, the worker stopping.
#[test]
fn settled_goes_on_an_invalid_stamp_on_silence_and_on_stop() {
    let (mut observer, mut pump, mut ui, _audio) = fixture();
    let mut now = 0;
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
    }
    assert!(ui.poll_with(|| Some(now)).settled, "a fitted steady stream is settled");
    assert!(observer.record(
        240,
        Stamp {
            host_callback_ns: now + 1,
            backend_callback_ns: 0,
            backend_frame_ns: 0,
            quality: Quality::Invalid,
            offset_uncertainty_ns: None,
            discontinuity: false
        },
    ));
    assert!(pump.step(|| Some(now + 1)));
    assert!(!ui.poll_with(|| Some(now + 1)).settled, "an invalid stamp unsettles at once");
    let invalid_at = now + 1;
    let mut settled_again = None;
    for _ in 0..400 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
        let report = ui.poll_with(|| Some(now));
        if report.settled && settled_again.is_none() {
            assert!(report.map.is_some());
            settled_again = Some(now);
        }
    }
    let settled_again = settled_again.expect("a steady stream settles again");
    assert!(settled_again - invalid_at >= SETTLE_QUIET_NS, "not before a quiet second: {} ns", settled_again - invalid_at);
    assert!(settled_again - invalid_at <= SETTLE_QUIET_NS + 10_000_000, "and at it: {} ns", settled_again - invalid_at);
    // Silence: callbacks stop, the worker goes on.
    let last = now;
    let mut unsettled_after = None;
    for step in 1..200 {
        let at = last + step * 5_000_000;
        assert!(pump.step(|| Some(at)));
        if !ui.poll_with(|| Some(at)).settled {
            unsettled_after = Some(at - last);
            break;
        }
    }
    let unsettled_after = unsettled_after.expect("silence unsettles");
    assert!(unsettled_after <= 100_000_000 + SETTLE_GAP_NS + 5_000_000, "within the stated bound: {unsettled_after} ns");
    // Stop.
    let (mut observer, mut pump, mut ui, _audio) = fixture();
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
    }
    assert!(ui.poll_with(|| Some(now)).settled);
    pump.state.stop.store(true, Ordering::Release);
    assert!(!ui.poll_with(|| Some(now)).settled, "a stopped worker is never settled");
    // A stalled worker: its last judgment ages out after the gap.
    drop(pump);
    let (mut observer, mut pump, mut ui, _audio) = fixture();
    for _ in 0..32 {
        now = offer(&mut observer);
        assert!(pump.step(|| Some(now)));
    }
    assert!(ui.poll_with(|| Some(now + SETTLE_GAP_NS)).settled);
    assert!(!ui.poll_with(|| Some(now + SETTLE_GAP_NS + 1)).settled, "a judgment older than the gap is not taken");
    drop(pump);
}

/// The worker answers for the boundaries of a recording long after its start was placed, and gives them up when
/// it ends.
#[test]
fn the_worker_places_the_boundaries_of_a_recording_after_its_start() {
    let key = ClockKey { generation: 73, domain: 90, direction: Direction::Input };
    let (mut observer, observations) = observation_lane(key, 48_000);
    let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
    let (mut pump, _, _, mut placements) = prepare(reader);
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(1));
    let start = control.prepare().unwrap();
    let (placement, input) = mapping::pair(start.clone(), key);
    let (timer, mut asker) = edges::pair(key, 8, Arc::clone(&pump.state.finished));
    placements.push(placement.with_edges(timer)).ok().unwrap();
    let mut now = 0;
    let mut run = |pump: &mut Pump, blocks: usize| {
        for _ in 0..blocks {
            now = offer(&mut observer);
            assert!(pump.step(|| Some(now)));
        }
    };
    run(&mut pump, 32);
    let position = crate::timeline_map::Position { sample: 100, fraction: 0, denominator: 1 };
    assert!(publisher.start(start.ticket(), start::Point { host_ns: 1_100_000_000, output_frame: 22, position }));
    run(&mut pump, 1_000);
    assert_eq!(input.frame(), Ok(Some(4_800)));
    let end = edges::Edge { part: 0, end: true };
    assert_eq!(asker.ask(end, Some(5_000_000_000)), None);
    run(&mut pump, 400);
    assert_eq!(asker.answers(), [edges::Heard { edge: end, input: Some(192_000), estimated: false }]);
    asker.ask(edges::Edge { part: 1, end: false }, Some(100_000_000_000));
    run(&mut pump, 1);
    drop(pump);
    assert_eq!(asker.answers().iter().map(|heard| heard.input).collect::<Vec<_>>(), [None]);
}
