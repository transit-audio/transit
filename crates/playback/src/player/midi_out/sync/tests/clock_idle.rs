//! Idle clock (ADR 0043 section 5, slice 2): the shared grid in host nanoseconds, each deadline
//! rounded up once with nothing accumulated, the next-tick tempo latch, Start after idle ticks,
//! ports joining with their own delays, closure, reconnection, Clock and Idle clock off, faults and
//! a stopped Resync, the Clock-only guard, and no allocation. At 120 BPM a period is `1e9 / 48` ns,
//! so grid tick `j` seeded at `H0` falls at output frame `1000 j` of the fixture.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clock_only, clock_only_rig, clocked, clocks};
use super::*;

/// `H0 + ceil(j * 1e9 / 48)`: grid tick `j` at 120 BPM seeded at `H0`.
fn grid(j: u64) -> u64 {
    H0 + (j * 1_000_000_000).div_ceil(48)
}

/// Stopped idle output at 120 BPM for one synthetic hour: tick `j` at exactly `H0 + ceil(j * 1e9 /
/// 48)` (each crossing rounded up once, the first one period after the seed); at a fractional tempo
/// every tick is at most 1 ns before its exact instant's ceiling, never after it.
#[test]
fn idle_ticks_fall_on_the_exact_grid_for_an_hour_rounded_once() {
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    let ticks = clocks(&rig.run_all(H0, H0 + 3_600_000_000_000));
    assert_eq!(ticks.len(), 172_800);
    for (i, &deadline) in ticks.iter().enumerate() {
        assert_eq!(deadline, grid(i as u64 + 1), "tick {}", i + 1);
    }

    let micro: i128 = 133_330_000;
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(133.33, H0);
    let ticks = clocks(&rig.run_all(H0, H0 + 3_600_000_000_000));
    assert_eq!(ticks.len(), 191_995, "an hour at 133.33 BPM");
    for (i, &deadline) in ticks.iter().enumerate() {
        let j = i as i128 + 1;
        let (num, den) = (j * 60_000_000_000 * 1_000_000, 24 * micro);
        let exact = i128::from(H0) + (num + den - 1) / den;
        let got = i128::from(deadline);
        assert!(got <= exact && got >= exact - 1, "tick {j}: {got} against {exact}");
    }
}

/// A tempo adopted between two ticks takes effect at the next one: it keeps its deadline, then the
/// new period applies (120 to 60 BPM between ticks 2 and 3: ticks at 1000, 2000, 3000, 5000, 7000
/// frames).
#[test]
fn a_new_idle_tempo_latches_at_the_next_tick_keeping_its_deadline() {
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    let mut ticks = clocks(&rig.run_all(H0, grid(2)));
    rig.sender.set_idle_tempo(60.0, H0 + 50_000_000);
    ticks.extend(clocks(&rig.run_all(grid(2) + 1, at(7000))));
    assert_eq!(ticks, [at(1000), at(2000), at(3000), at(5000), at(7000)]);
}

/// Start after N idle ticks (0, 1, 37, 192): the idle ticks end before Start, which goes a lead
/// before the first running Clock at q=0, then q=1/24 one period later, whatever N was: no idle tick
/// becomes a song offset and none falls between Start and the first running Clock.
#[test]
fn start_after_n_idle_ticks_puts_q0_on_the_first_running_clock_whatever_n() {
    for n in [0u64, 1, 37, 192] {
        let mut rig = Rig::new(clocked());
        rig.sender.set_idle_tempo(120.0, H0);
        let idle = clocks(&rig.run_all(H0, grid(n)));
        assert_eq!(idle.len() as u64, n);
        let frame = (500..503).map(|r| 1000 * (n + 2) + r).find(|f| f % 3 == 0).unwrap();
        rig.feed(record(0, AppliedKind::Start, 0, true, frame), grid(n));
        let wires = rig.run_all(grid(n) + 1, at(frame + 1000));
        assert_eq!(
            sent(&wires),
            [(Message::Clock, grid(n + 1)), (Message::Start, host(frame) - LEAD), (Message::Clock, host(frame)), (Message::Clock, at(frame + 1000))],
            "after {n} idle ticks"
        );
    }
}

/// Ports share one grid and apply their own delays; a port enabled later joins the grid's next
/// future crossing without moving the others.
#[test]
fn ports_share_the_grid_with_their_own_delays_and_a_later_port_joins_the_next_crossing() {
    let mut sender = Sender::new(3, 16);
    for delay in [0.0, 5.0, -5.0] {
        let port = sender.add_port().unwrap();
        sender.set_open(port, true);
        sender.configure(port, PortConfig { output_delay_ms: delay, ..clock_only() });
    }
    // The third port is switched on later.
    sender.configure(2, PortConfig { clock: false, ..clock_only() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.set_idle_tempo(120.0, H0);
    let mut out: Vec<Wire> = Vec::new();
    let run = |sender: &mut Sender, from: u64, until: u64, out: &mut Vec<Wire>| {
        let mut now = from;
        while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
            now = now.max(due);
            sender.dispatch(now, &mut |w| {
                out.push(*w);
                Outcome::Sent
            });
        }
    };
    run(&mut sender, H0, grid(3) + 5_000_000, &mut out);
    let of = |out: &[Wire], port: usize| out.iter().filter(|w| w.port == port).map(|w| w.deadline_ns).collect::<Vec<_>>();
    assert_eq!(of(&out, 0), [grid(1), grid(2), grid(3)]);
    assert_eq!(of(&out, 1), [grid(1) + 5_000_000, grid(2) + 5_000_000, grid(3) + 5_000_000]);
    assert_eq!(of(&out, 2), Vec::<u64>::new());
    sender.configure(2, PortConfig { output_delay_ms: -5.0, ..clock_only() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 2, cutoffs: Vec::new() });
    out.clear();
    run(&mut sender, grid(3) + 5_000_001, grid(5) + 5_000_000, &mut out);
    assert_eq!(of(&out, 0), [grid(4), grid(5)]);
    assert_eq!(of(&out, 1), [grid(4) + 5_000_000, grid(5) + 5_000_000]);
    assert_eq!(of(&out, 2), [grid(4) - 5_000_000, grid(5) - 5_000_000], "joined at the next future crossing");
}

/// Closing the port stops its idle clock; reopened (a reconnection) it stays silent until a fresh
/// start, after which running ticks go and idle clock resumes at the next Stop.
#[test]
fn a_reconnected_port_stays_silent_until_a_fresh_start() {
    let mut rig = clock_only_rig(clock_only());
    rig.sender.set_idle_tempo(120.0, H0);
    assert_eq!(clocks(&rig.run_all(H0, grid(2))), [grid(1), grid(2)]);
    rig.sender.set_open(0, false);
    assert!(rig.run_all(grid(2) + 1, grid(10)).is_empty(), "closed");
    rig.sender.set_open(0, true);
    let request = rig.sender.guard_request();
    rig.sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 2, cutoffs: Vec::new() });
    assert!(rig.run_all(grid(10) + 1, grid(20)).is_empty(), "reconnected: held until a fresh start");
    rig.feed(record(0, AppliedKind::Start, 0, true, 21_000), grid(20));
    assert_eq!(clocks(&rig.run_all(grid(20) + 1, at(23_000))), [at(21_000), at(22_000), at(23_000)]);
    rig.feed(record(1, AppliedKind::Stop, 2_502, false, 23_502), at(23_000) + 1);
    assert_eq!(clocks(&rig.run_all(at(23_000) + 1, at(25_000))), [at(24_000), at(25_000)], "idle again after the Stop");
}

/// Clock off cancels every tick at once; Idle clock off sends nothing while stopped but leaves
/// running ticks.
#[test]
fn clock_off_cancels_and_idle_clock_off_sends_nothing_while_stopped() {
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    assert_eq!(clocks(&rig.run_all(H0, grid(1))), [grid(1)]);
    rig.sender.configure(0, PortConfig { clock: false, ..clocked() });
    assert!(rig.run_all(grid(1) + 1, grid(10)).is_empty());

    let mut rig = Rig::new(PortConfig { idle_clock: false, ..clocked() });
    rig.sender.set_idle_tempo(120.0, H0);
    assert!(rig.run_all(H0, grid(10)).is_empty(), "no idle clock");
    rig.feed(record(0, AppliedKind::Start, 0, true, 12_000), grid(10));
    let wires = rig.run_all(grid(10) + 1, at(13_000));
    assert_eq!(sent(&wires), [(Message::Start, host(12_000) - LEAD), (Message::Clock, at(12_000)), (Message::Clock, at(13_000))]);
}

/// A failed idle send faults the port: no Stop goes (the receiver had no Start: ADR 0043 amendment
/// 2026-12-10, point 10), idle stays silent; a Resync while stopped sends
/// no Start or Continue and resumes idle ticks at a newly prepared crossing of the same grid.
#[test]
fn an_idle_fault_silences_idle_until_a_stopped_resync_resumes_it_on_the_grid() {
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    rig.run_all(H0, grid(2));
    let mut out = Vec::new();
    rig.sender.dispatch(grid(3), &mut |w| {
        out.push(*w);
        if w.message == Message::Clock { Outcome::Failed } else { Outcome::Sent }
    });
    assert_eq!(out.iter().map(|w| w.message).collect::<Vec<_>>(), [Message::Clock], "the failed tick, and no Stop to a receiver never started");
    assert_eq!(rig.sender.status(0, grid(3)), Status::Fault);
    assert!(rig.run_all(grid(3) + 1, grid(10)).is_empty());
    let now = grid(10);
    assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now), ResyncOutcome::Recovered);
    let wires = rig.run_all(now, grid(13));
    // The first crossing at least a lead after the request is tick 12.
    assert_eq!(sent(&wires), [(Message::Clock, grid(12)), (Message::Clock, grid(13))]);
}

/// At a Stop after half-speed playback the idle clock follows one nominal idle period after the
/// last running crossing.
#[test]
fn the_handoff_after_half_speed_follows_one_idle_period_after_the_last_crossing() {
    let mut rig = Rig::new(clocked());
    let mut start = record(0, AppliedKind::Start, 0, true, 48_000);
    start.speed = 500;
    rig.feed(start, H0);
    rig.run_all(H0, at(52_000));
    rig.sender.set_idle_tempo(120.0, at(52_000));
    let mut stop = record(1, AppliedKind::Stop, 2_250, false, 52_500);
    stop.speed = 500;
    rig.feed(stop, at(52_000) + 1);
    let wires = rig.run_all(at(52_000) + 1, at(55_000));
    assert_eq!(
        sent(&wires),
        [(Message::Stop, host(52_500)), (Message::Clock, at(53_000)), (Message::Clock, at(54_000)), (Message::Clock, at(55_000))]
    );
}

/// A Clock-only port sends nothing before the acknowledgment of the guard revision issued for it; an
/// acknowledgment of an older revision activates nothing.
#[test]
fn a_clock_only_port_waits_for_the_acknowledgment_of_its_own_guard_revision() {
    let mut sender = Sender::new(1, 4);
    let port = sender.add_port().unwrap();
    let before = sender.guard_revision();
    sender.set_open(port, true);
    sender.configure(port, clock_only());
    assert!(sender.guard_revision() > before, "a new revision for the Clock-only port");
    assert_eq!(sender.status(port, H0), Status::GuardPending);
    sender.set_idle_tempo(120.0, H0);
    sender.guard_settled(before, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    let mut out = Vec::new();
    sender.dispatch(grid(5), &mut |w| {
        out.push(*w);
        Outcome::Sent
    });
    assert!(out.is_empty(), "a stale acknowledgment activates nothing");
    assert_eq!(sender.status(port, grid(5)), Status::GuardPending);
    sender.guard_settled(sender.guard_revision(), &MidiGuardUpdate::Acknowledged { revision: 2, cutoffs: Vec::new() });
    assert_eq!(sender.status(port, grid(5)), Status::Stopped);
}

/// Running ticks, the handoff, idle ticks, a tempo latch and a fault allocate nothing.
#[test]
fn clock_ticks_running_and_idle_allocate_nothing() {
    let mut rig = Rig::new(clocked());
    let records = [record(0, AppliedKind::Start, 0, true, 48_000), record(1, AppliedKind::Stop, 10_500, false, 58_500)];
    rig.sender.set_idle_tempo(120.0, H0);
    let Rig { sender, map, watch } = &mut rig;
    let mut n = 0usize;
    let mut send = |_: &Wire| {
        n += 1;
        Outcome::Sent
    };
    let ((), heap) = transit_rt::testing::measure(|| {
        sender.observe(&records[0], map, PlanGeneration::EMPTY, H0);
        let mut now = H0;
        while let Some(due) = sender.next_deadline().filter(|&d| d <= at(58_250)) {
            now = now.max(due);
            sender.dispatch(now, &mut send);
        }
        sender.observe(&records[1], map, PlanGeneration::EMPTY, at(58_250));
        sender.set_idle_tempo(90.0, at(58_250));
        while let Some(due) = sender.next_deadline().filter(|&d| d <= at(70_000)) {
            now = now.max(due);
            sender.dispatch(now, &mut send);
        }
        watch.lose();
        sender.dispatch(at(70_000) + 1, &mut send);
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(n > 20, "{n} sends");
    assert_eq!(sender.status(0, at(70_000) + 1), Status::Fault);
}
