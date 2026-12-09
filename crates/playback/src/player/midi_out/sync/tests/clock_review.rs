//! MIDI clock cases of the slice 2 review (ADR 0043 section 5): the first Clock of a run never
//! precedes its start messages and an unreachable start crossing takes the recovery start; a delay
//! change while idle clock runs rejoins the grid; a Clock-only port's spacing floor counts the
//! replaced run's unsent ticks at a wrap or locate; minor lateness holds the next tick instead of
//! faulting; a canceled start cancels its run's ticks; no idle tick inside a jump's ordered
//! sequence, whatever the record's timing; a tempo edit before the playhead while playing is a
//! discontinuous mapping change. Every record, time and outcome is injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clock_only, clock_only_rig, clocked, clocks};
use super::*;

/// One clock period at 120 BPM, in nanoseconds (unrounded).
const P120: f64 = 1e9 / 48.0;

/// A MIDI clock receiver as the record's compatibility contract describes it: Start resets its song
/// position to zero, so the next Clock is position 0; Song Position (while stopped) sets the
/// position in sixteenths; Continue resumes from there with the next Clock; Stop stops counting; a
/// Clock while stopped is not counted. Returns every counted Clock: (song position in clocks,
/// deadline).
pub(super) fn receive(wires: &[Wire]) -> Vec<(i64, u64)> {
    let (mut running, mut position) = (false, 0i64);
    let mut out = Vec::new();
    for w in wires {
        match w.message {
            Message::Start => {
                running = true;
                position = 0;
            }
            Message::Continue => running = true,
            Message::SongPosition(n) => {
                if !running {
                    position = i64::from(n) * 6;
                }
            }
            Message::Stop => running = false,
            Message::Clock => {
                if running {
                    out.push((position, w.deadline_ns));
                    position += 1;
                }
            }
        }
    }
    out
}

/// Dispatch at every scheduled deadline up to `until`, all sends succeeding, returning each wire with
/// the readout it was sent at.
pub(super) fn run_stamped(sender: &mut Sender, from: u64, until: u64) -> Vec<(u64, Wire)> {
    let mut out = Vec::new();
    let mut now = from;
    let mut passes = 0u32;
    while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
        now = now.max(due);
        sender.dispatch(now, &mut |w| {
            out.push((now, *w));
            Outcome::Sent
        });
        passes += 1;
        assert!(passes < 2_000_000, "dispatch did not settle");
    }
    out
}

/// Consecutive Clocks of `stamped` are at least half of `period` apart by deadline and by send
/// stamp.
fn assert_spaced(stamped: &[(u64, Wire)], period: f64, what: &str) {
    let ticks: Vec<(u64, u64)> = stamped.iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect();
    for pair in ticks.windows(2) {
        let ((sent_a, due_a), (sent_b, due_b)) = (pair[0], pair[1]);
        assert!((due_b - due_a) as f64 >= period / 2.0, "{what}: deadlines {due_a} then {due_b}");
        assert!((sent_b - sent_a) as f64 >= period / 2.0, "{what}: sent at {sent_a} then {sent_b}");
    }
}

/// A start from song zero observed `observed_after` nanoseconds after the start's own deadline at
/// frame 48000 (negative: before it), with the port's output delay `delay_ms`: the wire carries the
/// start messages before any Clock, the receiver counts every Clock at the crossing it is due at,
/// and nothing faults.
fn start_observed_late(delay_ms: f64, observed_after: i64) {
    let mut rig = Rig::new(PortConfig { output_delay_ms: delay_ms, ..clocked() });
    let delay = (delay_ms * 1e6) as i64;
    let now = host(48_000).saturating_add_signed(observed_after);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), now);
    let wires = rig.run_all(now, host(48_000) + 400_000_000);
    let what = format!("delay {delay_ms} ms, observed {observed_after} ns after the start");
    let first_clock = wires.iter().position(|w| w.message == Message::Clock).unwrap();
    let first_start = wires.iter().position(|w| matches!(w.message, Message::Start | Message::Continue)).unwrap();
    assert!(first_start < first_clock, "{what}: the start messages go before the first Clock: {:?}", sent(&wires));
    let counted = receive(&wires);
    assert!(counted.len() >= 10, "{what}: {counted:?}");
    for &(k, deadline) in &counted {
        let expected = at(48_000 + 1000 * k as u64).saturating_add_signed(delay);
        assert_eq!(deadline, expected, "{what}: the receiver's clock {k} is due at its own crossing");
    }
    assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
    assert_eq!(rig.sender.status(0, host(48_000) + 400_000_000), Status::Running, "{what}");
}

/// Review must-fix 2: a negative Delay larger than the output latency (10 ms) puts the start's own
/// crossing in the past when its record is observed (-20 ms: the first Clock would go before Start;
/// -50 ms: a whole period late, a fault); so does a worker that drains the record late with no
/// delay. The recovery start (a later sixteenth with `earliest = now`) keeps the order and the
/// receiver's count.
#[test]
fn an_unreachable_start_crossing_takes_the_recovery_start_and_no_clock_precedes_the_start() {
    start_observed_late(-20.0, -10_000_000);
    start_observed_late(-50.0, -10_000_000);
    start_observed_late(0.0, 5_000_000);
    // Reachable: the start crossing is still ahead (or due right now), Start goes late but before
    // its first Clock.
    start_observed_late(0.0, -5_000_000);
    start_observed_late(0.0, 0);
}

/// Review must-fix 3: lowering Delay by more than half a period while idle clock runs (stopped, +50
/// to -50 ms) rejoins the grid instead of faulting; so does a small change. Spacing never falls
/// below half a period.
#[test]
fn a_delay_change_while_idle_clock_runs_rejoins_the_grid_without_a_fault() {
    for (from, to) in [(50.0, -50.0), (5.0, 3.0), (-50.0, 50.0)] {
        let mut rig = Rig::new(PortConfig { output_delay_ms: from, ..clocked() });
        rig.sender.set_idle_tempo(120.0, H0);
        let mut stamped = run_stamped(&mut rig.sender, H0, H0 + 200_000_000);
        rig.sender.configure(0, PortConfig { output_delay_ms: to, ..clocked() });
        stamped.extend(run_stamped(&mut rig.sender, H0 + 200_000_001, H0 + 600_000_000));
        let what = format!("{from} to {to} ms");
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        assert_eq!(rig.sender.status(0, H0 + 600_000_000), Status::Stopped, "{what}");
        assert!(stamped.iter().filter(|(_, w)| w.message == Message::Clock).count() > 20, "{what}: idle clock goes on");
        assert_spaced(&stamped, P120, &what);
    }
}

/// The host time presenting output frame `frame` at 44.1 kHz from `H0`, rounded up.
fn at44(frame: u64) -> u64 {
    H0 + (frame * 1_000_000_000).div_ceil(44_100)
}

/// Review must-fix 4: a Clock-only port at a loop wrap whose end rounds up past its crossing (133 BPM
/// at 44.1 kHz: crossing 96 at sample 79578.95, the loop ending at 79579) and whose start is
/// crossing 0: the old lap's last tick and the new lap's first fall on the same device frame. The
/// wrap's record arrives before the old lap's last tick is sent; the new run's spacing floor counts
/// that unsent tick, so the new lap starts at its next crossing (a preparation gap), never a fault.
#[test]
fn a_clock_only_wrap_counts_the_old_laps_unsent_tick_in_its_spacing_floor() {
    let mut map = TempoMap::default();
    map.set_tempo(0, 133.0).unwrap();
    let range = Range::new(0, 79_579);
    let mut rig = clock_only_rig(clock_only());
    rig.map = Arc::new(map);
    let lap = |publication: u64, kind: AppliedKind, frame: u64| {
        let mut e = looped(record(publication, kind, 0, true, 0), range);
        e.sample_rate = 44_100;
        e.device_rate = 44_100;
        e.output_frame = frame;
        e.host_ns = Some(at44(frame));
        e
    };
    let start = 44_100;
    let wrap = start + 79_579;
    rig.feed(lap(0, AppliedKind::Start, start), H0);
    let mut stamped = run_stamped(&mut rig.sender, H0, at44(wrap) - 10_000_000);
    rig.feed(lap(1, AppliedKind::Wrap, wrap), at44(wrap) - 10_000_000);
    stamped.extend(run_stamped(&mut rig.sender, at44(wrap) - 10_000_000, at44(wrap) + 1_000_000_000));
    assert_eq!(rig.sender.counts(0).faults, 0);
    assert_eq!(rig.sender.status(0, at44(wrap) + 1_000_000_000), Status::Running);
    assert_spaced(&stamped, 60e9 / (24.0 * 133.0), "133 BPM wrap");
    assert!(clocks(&stamped.iter().map(|(_, w)| *w).collect::<Vec<_>>()).contains(&at44(wrap)), "the old lap's last tick went");
}

/// Review must-fix 4, a playing locate: a Clock-only port whose old run's last crossing rounds up to
/// the jump's frame and whose new first crossing falls one frame later (133 BPM at 48 kHz). The
/// locate's record arrives before that old tick is sent: no fault, spacing kept.
#[test]
fn a_clock_only_locate_counts_the_old_runs_unsent_tick_in_its_spacing_floor() {
    let mut map = TempoMap::default();
    map.set_tempo(0, 133.0).unwrap();
    let mut rig = clock_only_rig(clock_only());
    rig.map = Arc::new(map);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    // Crossing 20 at sample 18045.11: the jump at frame 48000 + 18046 presents it, rounded up.
    let jump = 48_000 + 18_046;
    let mut stamped = run_stamped(&mut rig.sender, H0, at(jump) - 10_000_000);
    let mut locate = record(1, AppliedKind::Locate, 36_090, true, 0);
    locate.output_frame = jump;
    locate.host_ns = Some(at(jump));
    rig.feed(locate, at(jump) - 10_000_000);
    stamped.extend(run_stamped(&mut rig.sender, at(jump) - 10_000_000, at(jump) + 500_000_000));
    assert_eq!(rig.sender.counts(0).faults, 0);
    assert_spaced(&stamped, 60e9 / (24.0 * 133.0), "133 BPM locate");
}

/// Review item 5: a worker stall shorter than one period (15 ms at 120 BPM, 10 ms at 200 BPM) sends
/// the late tick and holds the next one until half a period after it was sent, instead of faulting
/// the port; a tick a whole period late still faults.
#[test]
fn minor_lateness_holds_the_next_tick_and_a_whole_period_late_still_faults() {
    for (bpm, stall) in [(120.0, 15_000_000u64), (200.0, 10_000_000)] {
        let mut map = TempoMap::default();
        map.set_tempo(0, bpm).unwrap();
        let mut rig = Rig::new(clocked());
        rig.map = Arc::new(map);
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
        let period = 60e9 / (24.0 * bpm);
        let mut stamped = run_stamped(&mut rig.sender, H0, host(48_000));
        let late = host(48_000) + period.ceil() as u64 + stall;
        rig.sender.dispatch(late, &mut |w| {
            stamped.push((late, *w));
            Outcome::Sent
        });
        stamped.extend(run_stamped(&mut rig.sender, late, late + 200_000_000));
        let what = format!("{bpm} BPM, {stall} ns stall");
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        assert_eq!(rig.sender.status(0, late + 200_000_000), Status::Running, "{what}");
        assert_spaced(&stamped, period, &what);
        assert!(stamped.iter().filter(|(_, w)| w.message == Message::Clock).count() > 10, "{what}");
    }
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, host(48_000));
    let mut out = Vec::new();
    rig.sender.dispatch(at(49_000) + P120.ceil() as u64, &mut |w| {
        out.push(w.message);
        Outcome::Sent
    });
    assert_eq!(out, [Message::Stop], "a whole period late: the fault's Stop, no Clock");
    assert_eq!(rig.sender.counts(0).missed, 1);
}

/// A jump caps the deadlines of the run it ends at its Stop's: the old run's last crossing (133 BPM,
/// crossing 20 at sample 18045.11) rounds up to the jump's own frame, and the jump's record maps that
/// frame one nanosecond earlier than the old anchor extrapolates (a refitted clock map): that tick
/// goes at the Stop's deadline, before the Stop, never between Stop and Continue.
#[test]
fn a_jump_caps_the_old_runs_last_tick_at_its_stop() {
    let mut map = TempoMap::default();
    map.set_tempo(0, 133.0).unwrap();
    let mut rig = Rig::new(clocked());
    rig.map = Arc::new(map);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let jump = 48_000 + 18_046;
    rig.run_all(H0, at(jump) - 10_000_000);
    let mut locate = record(1, AppliedKind::Locate, 6_000 * 20, true, 0);
    locate.output_frame = jump;
    locate.host_ns = Some(at(jump) - 1);
    rig.feed(locate, at(jump) - 10_000_000);
    let wires = rig.run_all(at(jump) - 10_000_000, at(jump) + 300_000_000);
    let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap();
    let cont = wires.iter().position(|w| w.message == Message::Continue).unwrap();
    assert_eq!(wires[stop].deadline_ns, at(jump) - 1);
    assert_eq!(wires[stop - 1].message, Message::Clock, "the old run's last tick, before the Stop: {:?}", sent(&wires));
    assert_eq!(wires[stop - 1].deadline_ns, at(jump) - 1, "capped at the Stop's deadline");
    assert!(wires[stop..cont].iter().all(|w| w.message != Message::Clock), "{:?}", sent(&wires));
}

/// Review item 7: Play then Stop before the delayed Start went out: the Start is canceled and so are
/// its run's ticks; with Idle clock off the stopped receiver gets no Clock at all.
#[test]
fn a_canceled_start_cancels_its_runs_ticks() {
    let mut rig = Rig::new(PortConfig { output_delay_ms: 50.0, idle_clock: false, ..clocked() });
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), host(48_000) - 10_000_000);
    rig.feed(record(1, AppliedKind::Stop, 2_400, false, 50_400), host(48_000));
    let wires = rig.run_all(host(48_000), host(48_000) + 1_000_000_000);
    assert!(wires.is_empty(), "nothing at all: {:?}", sent(&wires));
    assert_eq!(rig.sender.counts(0).ticks, 0);

    // With Idle clock on, the canceled run leaves nothing behind: idle ticks go on past the canceled
    // Start's deadline, through the whole second, and none is a running crossing.
    let mut rig = Rig::new(PortConfig { output_delay_ms: 50.0, ..clocked() });
    rig.sender.set_idle_tempo(120.0, H0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), host(48_000) - 10_000_000);
    rig.feed(record(1, AppliedKind::Stop, 2_400, false, 50_400), host(48_000));
    let wires = rig.run_all(host(48_000), host(48_000) + 1_000_000_000);
    assert!(wires.iter().all(|w| w.message == Message::Clock), "{:?}", sent(&wires));
    assert!(wires.len() >= 45, "idle clock goes on: {} ticks", wires.len());
    let running = |t: u64| (0..60).any(|k| t == at(48_000 + 1000 * k) + 50_000_000);
    assert!(wires.iter().all(|w| !running(w.deadline_ns)), "{:?}", sent(&wires));
}

/// Review item 9: a loop wrap whose record arrives after the old lap's last tick went (the old run
/// is already exhausted), with an idle tempo set: no idle Clock between the wrap's Stop and Continue.
#[test]
fn a_late_wrap_record_admits_no_idle_clock_inside_the_ordered_sequence() {
    let range = Range::new(0, 48_000);
    let mut rig = Rig::new(clocked());
    rig.sender.set_idle_tempo(120.0, H0);
    rig.feed(looped(record(0, AppliedKind::Start, 0, true, 48_000), range), H0);
    rig.run_all(H0, at(95_000) + 1);
    let now = at(95_000) + 1;
    rig.feed(looped(record(1, AppliedKind::Wrap, 0, true, 96_000), range), now);
    let wires = rig.run_all(now, host(96_000) + 300_000_000);
    let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap();
    let cont = wires.iter().position(|w| w.message == Message::Continue).unwrap();
    assert!(wires[stop..cont].iter().all(|w| w.message != Message::Clock), "{:?}", sent(&wires));
    assert_eq!(rig.sender.counts(0).faults, 0);
}

/// Review item 9: a playing locate and a loop wrap with an idle tempo set, the record ahead of the
/// old run's last tick, on a Transport port (no Clock between Stop and Continue) and on a Clock-only
/// port (only running crossings: the old run's up to the jump, the new run's after it).
#[test]
fn a_playing_locate_and_a_wrap_admit_no_idle_clock_on_transport_and_clock_only_ports() {
    let range = Range::new(0, 48_000);
    for jump in [AppliedKind::Locate, AppliedKind::Wrap] {
        for transport in [true, false] {
            let what = format!("{jump:?}, transport {transport}");
            let mut rig = if transport { Rig::new(clocked()) } else { clock_only_rig(clock_only()) };
            rig.sender.set_idle_tempo(120.0, H0);
            let looping = |e: AppliedEvent| if jump == AppliedKind::Wrap { looped(e, range) } else { e };
            rig.feed(looping(record(0, AppliedKind::Start, 0, true, 48_000)), H0);
            rig.run_all(H0, at(90_000));
            let now = host(96_000) - 10_000_000;
            rig.feed(looping(record(1, jump, 0, true, 96_000)), now);
            let wires = rig.run_all(at(90_000) + 1, host(96_000) + 300_000_000);
            let ticks = clocks(&wires);
            // Every Clock is a running crossing: the old run's (frames 91000 to 95000) or the new
            // run's (from frame 96000 on), never an idle grid tick.
            assert!(ticks.iter().all(|&t| (91..=400).any(|n| t == at(1000 * n))), "{what}: {:?}", sent(&wires));
            if transport {
                let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap();
                let cont = wires.iter().position(|w| w.message == Message::Continue).unwrap();
                assert!(wires[stop..cont].iter().all(|w| w.message != Message::Clock), "{what}");
            }
            assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
        }
    }
}

/// Review item 9: a Resync while transit plays is an ordered recovery sequence too: with an idle
/// tempo set, no idle Clock goes between the fault's Stop and the recovery's Continue (Transport) or
/// before the recovery's prepared crossing (Clock-only); every Clock after the Resync is a running
/// crossing of the record the recovery is scheduled from.
#[test]
fn a_resync_while_playing_admits_no_idle_clock_before_its_prepared_crossing() {
    for transport in [true, false] {
        let mut rig = if transport { Rig::new(clocked()) } else { clock_only_rig(clock_only()) };
        rig.sender.set_idle_tempo(120.0, H0 + 7_000_000);
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0 + 7_000_000);
        rig.run_all(H0, at(50_000));
        let mut basis = record(1, AppliedKind::Basis, 2_502, true, 50_502);
        basis.compensation = 480;
        rig.feed(basis, at(50_000) + 1);
        rig.run_all(at(50_000) + 1, at(60_000));
        assert_eq!(rig.sender.status(0, at(60_000)), Status::Fault);
        let now = at(60_000);
        assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, now), ResyncOutcome::Recovered);
        let wires = rig.run_all(now, now + 300_000_000);
        // The basis record's crossings: frame 50502 + 1000 k - 2502 + 480 samples of A (10 ms).
        let running = |t: u64| (0..400).any(|k| t == at(48_000 + 1000 * k) + 10_000_000);
        assert!(wires.iter().filter(|w| w.message == Message::Clock).all(|w| running(w.deadline_ns)), "transport {transport}: {:?}", sent(&wires));
        assert!(wires.iter().any(|w| w.message == Message::Clock), "transport {transport}: the recovery's clock goes");
        if transport {
            let cont = wires.iter().position(|w| w.message == Message::Continue).unwrap();
            assert!(wires[..cont].iter().all(|w| w.message != Message::Clock), "{:?}", sent(&wires));
        }
    }
}

/// Review item 10: a tempo edit before the playhead while playing moves the playhead's musical
/// position (120 to 60 BPM from bar 1 at quarter 10: now quarter 5): a discontinuous mapping change,
/// which faults the port (its Stop at once) rather than leaving the receiver running through a long
/// silence to a far crossing; an edit after the playhead continues without a fault.
#[test]
fn a_tempo_edit_before_the_playhead_while_playing_faults_and_one_after_it_continues() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(288_000));
    let mut map = TempoMap::default();
    map.set_tempo(0, 60.0).unwrap();
    rig.map = Arc::new(map);
    let now = at(288_000) + 1;
    rig.feed(record(1, AppliedKind::Basis, 240_300, true, 288_300), now);
    let wires = rig.run_all(now, now + 30_000_000_000);
    assert_eq!(rig.sender.status(0, now), Status::Fault);
    assert_eq!(sent(&wires), [(Message::Stop, now)], "its Stop at once, no Clock after the edit");

    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run_all(H0, at(288_000));
    let mut map = TempoMap::default();
    map.set_tempo(10_080, 60.0).unwrap();
    rig.map = Arc::new(map);
    rig.feed(record(1, AppliedKind::Basis, 240_300, true, 288_300), now);
    let ticks = clocks(&rig.run_all(now, at(300_000)));
    assert_eq!(ticks.first(), Some(&at(289_000)), "the next crossing, unchanged before the edit");
    assert_eq!(rig.sender.status(0, at(300_000)), Status::Running);
}
