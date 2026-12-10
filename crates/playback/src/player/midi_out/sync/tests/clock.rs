//! Running MIDI clock (ADR 0043 section 5, slice 2): crossings of the applied progression under the
//! session tempo map, each within one device frame of its exact instant with nothing accumulated,
//! wire order against transport messages, Clock-only output, Pattern restarts, continuations,
//! spacing and lateness faults. Every record, time and outcome is injected (the fixture of
//! `tests.rs`: 48 kHz, 120 BPM, one clock period is 1000 samples).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;

/// The host time presenting output frame `frame` at 48 kHz from `H0`, rounded up to a nanosecond.
pub(super) fn at(frame: u64) -> u64 {
    H0 + (frame * 62_500).div_ceil(3)
}

pub(super) fn clocked() -> PortConfig {
    PortConfig { clock: true, ..song() }
}

pub(super) fn clock_only() -> PortConfig {
    PortConfig { clock: true, transport: false, ..PortConfig::default() }
}

/// A rig whose one port is Clock-only: outside the guard set, activated by the acknowledgment of
/// the guard revision issued once it was open.
pub(super) fn clock_only_rig(config: PortConfig) -> Rig {
    let mut sender = Sender::new(2, 16);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, config);
    let request = sender.guard_request();
    assert!(request.sending.is_empty(), "Clock-only output suppresses no buttons");
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    assert!(sender.wants(port));
    let watch = LossWatch::detached(1);
    sender.bind(1, watch.clone());
    Rig { sender, map: Arc::new(TempoMap::default()), watch }
}

pub(super) fn clocks(wires: &[Wire]) -> Vec<u64> {
    wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect()
}

/// Start at song zero sends Start a preparation lead ahead, then the first Clock at q=0 (the start's
/// own deadline) and one Clock per crossing after it, 1000 frames apart.
#[test]
fn start_sends_start_then_the_first_clock_at_q0_and_one_per_crossing() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let wires = rig.run_all(H0, at(48_000 + 20_000));
    assert_eq!(wires[0].message, Message::Start);
    assert_eq!(wires[0].deadline_ns, host(48_000) - LEAD);
    let expected: Vec<u64> = (0..=20).map(|k| at(48_000 + 1000 * k)).collect();
    assert_eq!(clocks(&wires), expected);
    assert_eq!(wires.len(), 22, "nothing else");
    assert!(wires.iter().all(|w| !w.late));
    assert_eq!(rig.sender.counts(0).ticks, 21);
    assert_eq!(rig.sender.counts(0).sent, 1, "ticks are not counted with transport messages");
}

/// The exact instant of crossing `k` under 120 BPM to quarter 2.5 then 90 BPM, for an anchor at
/// position 0 presented at `H0 + 1 s`, as a fraction `(num, den)` of nanoseconds after `H0 + 1 s`
/// (independent of the session and device rates: rate conversion cancels in time).
fn truth(k: i64) -> (i128, i128) {
    let k = i128::from(k);
    if k <= 60 { (k * 1_000_000_000, 48) } else { (1_250_000_000 * 1440 + (40 * k - 2400) * 1_000_000_000, 1440) }
}

/// A tempo map with a change at quarter 2.5 (mid-bar), at 48/44.1, 44.1/48 and 96/96 kHz session and
/// device rates, for one synthetic hour: every Clock is at or after its exact crossing instant and
/// less than one device frame (plus 1 ns of rounding) after it, at every tick, so nothing
/// accumulates; crossings fall at model ticks 40 k (the change is crossing 60).
#[test]
fn every_clock_is_within_one_device_frame_of_its_exact_crossing_for_an_hour_across_rates_and_a_mid_bar_change() {
    for (sr, dr) in [(48_000u32, 44_100u32), (44_100, 48_000), (96_000, 96_000)] {
        let mut map = TempoMap::default();
        map.set_tempo(2400, 90.0).unwrap();
        let mut rig = Rig::new(clocked());
        rig.map = Arc::new(map);
        let mut start = record(0, AppliedKind::Start, 0, true, u64::from(dr));
        start.sample_rate = sr;
        start.device_rate = dr;
        start.host_ns = Some(H0 + 1_000_000_000);
        rig.feed(start, H0);
        let hour = H0 + 1_000_000_000 + 3_600_000_000_000;
        let wires = rig.run_all(H0, hour);
        let ticks = clocks(&wires);
        assert_eq!(ticks.len(), 129_616, "{sr}/{dr}: crossings 0..=60 in the first 1.25 s, then 36 a second to the hour");
        for (k, &deadline) in ticks.iter().enumerate() {
            let (num, den) = truth(k as i64);
            let after = (i128::from(deadline) - i128::from(H0) - 1_000_000_000) * den * i128::from(dr);
            assert!(after >= num * i128::from(dr), "{sr}/{dr}: crossing {k} at {deadline} is before its exact instant");
            assert!(after < num * i128::from(dr) + (1_000_000_000 + i128::from(dr)) * den, "{sr}/{dr}: crossing {k} at {deadline} is a frame late");
        }
        assert_eq!(rig.sender.status(0, hour), Status::Running, "{sr}/{dr}: no fault");
    }
}

/// A Stop ends the running ticks at its boundary (the last one before it), sends Stop there, and
/// with Idle clock the next tick follows one idle period after the last running crossing, then on
/// the idle grid; with Idle clock off nothing follows.
#[test]
fn a_stop_ends_the_ticks_at_its_boundary_and_idle_clock_takes_over_the_next_crossing() {
    for idle in [true, false] {
        let mut rig = Rig::new(PortConfig { idle_clock: idle, ..clocked() });
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
        rig.run_all(H0, at(58_250));
        rig.sender.set_idle_tempo(120.0, at(58_250));
        rig.feed(record(1, AppliedKind::Stop, 10_500, false, 58_500), at(58_250));
        let wires = rig.run_all(at(58_250), at(64_000));
        let mut expected = vec![(Message::Stop, host(58_500))];
        if idle {
            expected.extend((59..=64).map(|t| (Message::Clock, at(1000 * t))));
        }
        assert_eq!(sent(&wires), expected, "idle clock {idle}");
    }
}

/// A playing locate: the old lap's ticks up to the jump, Stop at the boundary, Song Position and
/// Continue, then the first Clock at the chosen sixteenth's crossing a lead later; no Clock between
/// Stop and Continue.
#[test]
fn a_playing_locate_sends_no_clock_between_stop_and_continue() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(60_000));
    let now = host(96_000) - 100_000_000;
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), now);
    let wires = rig.run_all(at(60_000) + 1, at(103_000));
    let first = host(102_000);
    let mut expected: Vec<(Message, u64)> = (61..=95).map(|t| (Message::Clock, at(1000 * t))).collect();
    expected.extend([(Message::Stop, host(96_000)), (Message::SongPosition(11), first - LEAD), (Message::Continue, first - LEAD)]);
    expected.extend((0..=1).map(|m| (Message::Clock, at(102_000 + 1000 * m))));
    assert_eq!(sent(&wires), expected);
}

/// A Basis record of the same map continues the ticks with nothing doubled or skipped; one whose
/// presentation mapping moves the next crossing too close to the last tick (a revision of the device
/// clock fit 15 ms earlier: crossing 11 due 5.8 ms after crossing 10, half a period being 10.4 ms)
/// has that crossing held at the spacing limit, half a period after the last tick, and the next one
/// back on the revised grid, with no fault (ADR 0066 section 6: the clamp on every crossing of a
/// run that continues the run before it; before it this faulted the port). A tempo edit takes the
/// next-tick rule (the next crossing keeps its deadline, the new period applies from it) without a
/// fault.
#[test]
fn a_continuation_keeps_every_crossing_and_holds_a_too_close_one_at_the_spacing_limit() {
    let start = |rig: &mut Rig| {
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
        rig.run_all(H0, at(58_000));
    };
    let mut rig = Rig::new(clocked());
    start(&mut rig);
    rig.feed(record(1, AppliedKind::Basis, 10_101, true, 58_101), at(58_000) + 1);
    let expected: Vec<u64> = (59..=70).map(|t| at(1000 * t)).collect();
    assert_eq!(clocks(&rig.run_all(at(58_000) + 1, at(70_000))), expected, "the same map: every crossing once");

    let revised = || {
        let mut basis = record(1, AppliedKind::Basis, 10_101, true, 58_101);
        basis.host_ns = Some(host(58_101) - 15_000_000);
        basis
    };
    let mut close = Rig::new(clocked());
    start(&mut close);
    close.feed(revised(), at(58_000) + 1);
    let wires = close.run_all(at(58_000) + 1, at(70_000));
    let held = at(58_000) + 10_416_667;
    let mut expected = vec![(Message::Clock, held)];
    expected.extend((60..=70).map(|t| (Message::Clock, at(1000 * t) - 15_000_000)));
    assert_eq!(sent(&wires), expected, "held at the spacing limit, then the revised grid");
    assert_eq!(close.sender.status(0, at(70_000)), Status::Running);
    assert_eq!(close.sender.counts(0).faults, 0);
    // The same too-close crossing dispatched 600 frames after the last tick goes at once: its
    // clamped deadline has passed by less than a period.
    let mut late = Rig::new(clocked());
    start(&mut late);
    late.feed(revised(), at(58_000) + 1);
    let mut out = Vec::new();
    late.sender.dispatch(at(58_600), &mut |w| {
        out.push(*w);
        Outcome::Sent
    });
    assert_eq!(sent(&out), [(Message::Clock, held)], "sent at once, no fault");

    // 125 BPM from bar 1: crossing 11 keeps its deadline (sample 11000), crossing 12 follows one
    // 125 BPM period (960 samples) later: continues.
    let mut kept = Rig::new(clocked());
    start(&mut kept);
    let mut map = TempoMap::default();
    map.set_tempo(0, 125.0).unwrap();
    kept.map = Arc::new(map);
    kept.feed(record(1, AppliedKind::Basis, 10_101, true, 58_101), at(58_000) + 1);
    let ticks = clocks(&kept.run_all(at(58_000) + 1, at(60_000)));
    assert_eq!(ticks, [at(59_000), at(59_960)]);
    assert_eq!(kept.sender.status(0, at(60_000)), Status::Running);
}

/// A tick a whole period late faults the port (missed ticks counted); a tick due less than half a
/// period after the last one's late send is held until half a period after it (ADR 0043 section 5:
/// minor lateness must not bunch otherwise ordered deadlines), never sent closer, and nothing faults.
#[test]
fn a_tick_a_period_late_faults_the_port_and_one_bunched_by_its_send_time_is_held() {
    let period = 20_833_334;
    let mut late = Rig::new(clocked());
    late.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    late.run_all(H0, at(48_000));
    let mut out = Vec::new();
    late.sender.dispatch(at(49_000) + period, &mut |w| {
        out.push(*w);
        Outcome::Sent
    });
    assert_eq!(out.iter().map(|w| w.message).collect::<Vec<_>>(), [Message::Stop], "the sticky Stop, no catch-up Clock");
    assert_eq!(late.sender.counts(0).missed, 1);
    assert_eq!(late.sender.status(0, at(49_000) + period), Status::Fault);

    let mut bunched = Rig::new(clocked());
    bunched.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    bunched.run_all(H0, at(48_000));
    let mut out = Vec::new();
    let mut dispatch = |sender: &mut Sender, now: u64| {
        sender.dispatch(now, &mut |w| {
            out.push((w.message, w.deadline_ns));
            Outcome::Sent
        });
        out.clone()
    };
    let late = at(49_000) + period * 6 / 10;
    dispatch(&mut bunched.sender, late);
    let wires = dispatch(&mut bunched.sender, at(50_000));
    assert_eq!(wires, [(Message::Clock, at(49_000))], "the late tick went; the next is held");
    assert_eq!(bunched.sender.next_deadline(), Some(late + period / 2), "held until half a period after the late send");
    let wires = dispatch(&mut bunched.sender, late + period / 2);
    assert_eq!(wires, [(Message::Clock, at(49_000)), (Message::Clock, at(50_000))]);
    assert_eq!(bunched.sender.status(0, at(51_000)), Status::Running);
}

/// A change of Main's compensation while the clock runs faults the port: its ticks stop, its Stop
/// goes; a fresh applied start recovers it with Start and the first Clock at q=0.
#[test]
fn a_compensation_change_while_clocking_faults_and_a_fresh_start_recovers() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(50_000));
    let mut basis = record(1, AppliedKind::Basis, 2_502, true, 50_502);
    basis.compensation = 480;
    rig.feed(basis, at(50_000) + 1);
    assert_eq!(rig.sender.status(0, at(50_000) + 1), Status::Fault);
    let wires = rig.run_all(at(50_000) + 1, at(60_000));
    assert_eq!(sent(&wires), [(Message::Stop, at(50_000) + 1)]);
    rig.feed(record(2, AppliedKind::Stop, 3_000, false, 51_000), at(60_000));
    let mut restart = record(3, AppliedKind::Start, 0, true, 96_000);
    restart.compensation = 480;
    rig.feed(restart, at(60_000));
    let wires = rig.run_all(at(60_000), host(96_000) + 10_000_000 + 1);
    assert_eq!(sent(&wires), [(Message::Start, host(96_000) + 10_000_000 - LEAD), (Message::Clock, host(96_000) + 10_000_000)]);
}

/// Clock-only output: Clock at every crossing and never a transport byte, through a start, a locate
/// (its first crossing after the jump, skipping one closer than half a period to the last tick, a
/// preparation gap) and a Stop.
#[test]
fn clock_only_output_sends_ticks_and_never_a_transport_byte() {
    let mut rig = clock_only_rig(clock_only());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let wires = rig.run_all(H0, at(52_000));
    assert_eq!(clocks(&wires), (48..=52).map(|t| at(1000 * t)).collect::<Vec<_>>());
    assert_eq!(wires.len(), 5);
    // A locate whose first crossing is 300 frames after the last tick: the next one is taken.
    rig.feed(record(1, AppliedKind::Locate, 60_900, true, 52_200), at(52_000) + 1);
    let wires = rig.run_all(at(52_000) + 1, at(55_300));
    assert_eq!(clocks(&wires), [at(53_300), at(54_300), at(55_300)]);
    assert_eq!(wires.len(), 3);
    assert_eq!(rig.sender.counts(0).gaps, 1);
    rig.feed(record(2, AppliedKind::Stop, 64_101, false, 55_401), at(55_300) + 1);
    assert!(rig.run_all(at(55_300) + 1, at(70_000)).is_empty(), "no Stop, no idle without an idle tempo");
    assert_eq!(rig.sender.counts(0).sent, 0, "no transport byte at all");
}

/// A Clock-only fault sends no Stop; Resync while transit plays resumes the ticks at a newly
/// prepared crossing (a preparation lead after the request), still with no transport byte.
#[test]
fn a_clock_only_fault_sends_no_stop_and_resync_resumes_at_a_prepared_crossing() {
    let mut rig = clock_only_rig(clock_only());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(50_000));
    let mut basis = record(1, AppliedKind::Basis, 2_502, true, 50_502);
    basis.compensation = 480;
    rig.feed(basis, at(50_000) + 1);
    assert_eq!(rig.sender.label(0, at(50_000) + 1), Some(SYNC_FAULT));
    assert!(rig.run_all(at(50_000) + 1, at(60_000)).is_empty(), "no Stop for Clock-only");
    let now = at(60_000);
    assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now), ResyncOutcome::Recovered);
    // Crossing 13 (sample 13000, frame 61000 under the basis anchor, plus A = 10 ms) is the first a
    // lead after the request.
    let wires = rig.run_all(now, at(62_000) + 10_000_000);
    assert_eq!(clocks(&wires), [at(61_000) + 10_000_000, at(62_000) + 10_000_000]);
    assert_eq!(wires.len(), 2);
    assert_eq!(rig.sender.counts(0).sent, 0);
}

/// Pattern mode with Clock (ADR 0043 amendment 2026-12-09 (2), item 4): from the top, Start a lead
/// ahead and the first Clock at crossing 0; a playing locate sends no Stop and no Start (this test
/// asserted the Stop and Start of the restart the amendment replaces): the clock continues from the
/// located crossing, one period after the last crossing before the jump.
#[test]
fn pattern_mode_with_clock_sends_nothing_at_a_playing_locate_and_clocks_on_from_the_located_crossing() {
    let mut rig = Rig::new(PortConfig { song_position: false, ..clocked() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let wires = rig.run_all(H0, at(48_000));
    assert_eq!(sent(&wires), [(Message::Start, host(48_000) - LEAD), (Message::Clock, at(48_000))]);
    rig.run_all(at(48_000) + 1, host(96_000) - 100_000_000);
    rig.feed(record(1, AppliedKind::Locate, 5 * SIXTEENTH, true, 96_000), host(96_000) - 100_000_000);
    let stamped = super::clock_review::run_stamped(&mut rig.sender, host(96_000) - 100_000_000 + 1, at(98_000));
    let tail: Vec<_> = stamped.iter().filter(|(_, w)| w.message != Message::Clock || w.deadline_ns >= at(95_000)).collect();
    // The last crossing before the jump (frame 95 000), then crossing 30 at the jump itself.
    let expected = [
        (at(95_000), Message::Clock, at(95_000)),
        (host(96_000), Message::Clock, host(96_000)),
        (at(97_000), Message::Clock, at(97_000)),
        (at(98_000), Message::Clock, at(98_000)),
    ];
    assert_eq!(tail.iter().map(|(t, w)| (*t, w.message, w.deadline_ns)).collect::<Vec<_>>(), expected);
    assert_eq!(rig.sender.status(0, at(98_000)), Status::Running);
}

/// Before bar 1 with Song Position on: the receiver is held stopped and gets no Clock until its
/// recovery's Continue; Clock-only output conveys tempo there (negative crossings).
#[test]
fn before_bar_one_a_song_position_port_sends_no_clock_but_clock_only_does() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, -2 * SIXTEENTH, true, 48_000), H0);
    let wires = rig.run_all(H0, host(48_000) + 375_000_000 + 1);
    // Bar 1 at frame 60000; sixteenth 1 (frame 66000) is the first whose lead fits after it.
    assert_eq!(
        sent(&wires),
        [(Message::SongPosition(1), host(66_000) - LEAD), (Message::Continue, host(66_000) - LEAD), (Message::Clock, host(66_000))]
    );

    let mut only = clock_only_rig(clock_only());
    only.feed(record(0, AppliedKind::Start, -2 * SIXTEENTH, true, 48_000), H0);
    assert_eq!(clocks(&only.run_all(H0, at(50_000))), [at(48_000), at(49_000), at(50_000)]);
}

/// Half speed: crossings fall twice as far apart in time.
#[test]
fn at_half_speed_the_crossings_are_twice_as_far_apart() {
    let mut rig = Rig::new(clocked());
    let mut start = record(0, AppliedKind::Start, 0, true, 48_000);
    start.speed = 500;
    rig.feed(start, H0);
    let wires = rig.run_all(H0, at(52_000));
    assert_eq!(clocks(&wires), [at(48_000), at(50_000), at(52_000)]);
}

/// Output delay moves every tick; Main's compensation A moves every tick.
#[test]
fn output_delay_and_compensation_move_every_tick() {
    let ticks = |delay: f64, compensation: u64| {
        let mut rig = Rig::new(PortConfig { output_delay_ms: delay, ..clocked() });
        let mut e = record(0, AppliedKind::Start, 0, true, 48_000);
        e.compensation = compensation;
        rig.feed(e, 0);
        clocks(&rig.run_all(0, at(50_000) + 600_000_000))
    };
    let base = [at(48_000), at(49_000), at(50_000)];
    assert_eq!(ticks(0.0, 0)[..3], base[..]);
    assert_eq!(ticks(10.0, 0)[..3], base.iter().map(|t| t + 10_000_000).collect::<Vec<_>>()[..]);
    assert_eq!(ticks(-10.0, 0)[..3], base.iter().map(|t| t - 10_000_000).collect::<Vec<_>>()[..]);
    assert_eq!(ticks(0.0, 480)[..3], base.iter().map(|t| t + 10_000_000).collect::<Vec<_>>()[..]);
}
