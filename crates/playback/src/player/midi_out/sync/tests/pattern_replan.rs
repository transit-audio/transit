//! Pattern mode in the sender: what replans a waiting Start (ADR 0043 amendment 2026-12-10, points 2,
//! 4 and 6; review r1 of installment M1, N5 to N7), with every record, time and outcome injected (the
//! fixture of `tests.rs`: 48 kHz, 120 BPM in 4/4, a bar is 96 000 samples and a clock period 1000).
//! A tempo edit while the Start waits or is held, a Rate record while it waits, Stop then Play before
//! the queued Stop went, and the caption.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;

fn pattern(clock: bool) -> PortConfig {
    PortConfig { song_position: false, clock, ..song() }
}

/// A record reaches the sender this long before the frame it describes is presented.
const LATENCY: u64 = 10_000_000;

/// 200 BPM from the top: a bar is 57 600 samples (bar 2 at 57 600, bar 3 at 115 200), a clock
/// period 12.5 ms, which is the preparation lead.
fn map_200() -> Arc<TempoMap> {
    let mut map = TempoMap::default();
    map.set_tempo(0, 200.0).unwrap();
    Arc::new(map)
}

const LEAD_200: u64 = 12_500_000;

/// The transport messages of `wires` with their deadlines and lateness.
fn transport(wires: &[Wire]) -> Vec<(Message, u64, bool)> {
    wires.iter().filter(|w| w.message != Message::Clock).map(|w| (w.message, w.deadline_ns, w.late)).collect()
}

/// The deadline of the first Clock sent after the `n`-th Start.
fn first_clock_after_start(wires: &[Wire], n: usize) -> u64 {
    let start = wires.iter().enumerate().filter(|(_, w)| w.message == Message::Start).nth(n).unwrap().0;
    wires[start..].iter().find(|w| w.message == Message::Clock).unwrap().deadline_ns
}

/// Point 2. Play from bar 1 beat 3 (sample 48 000): the Start waits for bar 2 (96 000).
/// (a) A tempo edit before the playhead (200 BPM from the top) whose Basis record is at sample
/// 60 000: under the new map bar 2 is at 57 600, a bar line playback already played as no bar line,
/// and the planned bar line (96 000) is no bar line any more, so the Start goes one lead before the
/// new map's bar 3 (115 200), on time, never late on 57 600. (b) A tempo edit after the planned bar
/// line (200 BPM from bar 3), its Basis record at 99 000 observed after the Start's deadline but
/// before it went: the planned bar line is where it was, so the Start stays on it, at once and late,
/// its first Clock bar 2's crossing, never moved to bar 3. Clock on and off, the same transport bytes.
#[test]
fn a_tempo_edit_while_a_pattern_start_waits_keeps_the_planned_bar_line_by_position_and_never_sends_a_played_one() {
    for clock in [true, false] {
        let mut rig = Rig::new(pattern(clock));
        rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
        let now = host(60_000) - LATENCY;
        let mut wires = rig.run_all(H0, now);
        rig.map = map_200();
        rig.feed(record(1, AppliedKind::Basis, 60_000, true, 60_000), now);
        wires.extend(rig.run_all(now, host(201_000)));
        assert_eq!(transport(&wires), [(Message::Start, host(115_200) - LEAD_200, false)], "clock {clock}: (a) on the new map's bar 3");
        if clock {
            assert_eq!(first_clock_after_start(&wires, 0), host(115_200), "(a) its first Clock on bar 3");
        }

        let mut rig = Rig::new(pattern(clock));
        rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
        let deadline = host(96_000) - LEAD;
        let mut wires = rig.run_all(H0, deadline - 1);
        let mut map = TempoMap::default();
        map.set_tempo(2 * 4 * transit_time::TICKS_PER_QUARTER, 200.0).unwrap();
        rig.map = Arc::new(map);
        let now = deadline + 1_000_000;
        rig.feed(record(1, AppliedKind::Basis, 99_000, true, 99_000), now);
        wires.extend(rig.run_all(now, host(201_000)));
        assert_eq!(transport(&wires), [(Message::Start, now, true)], "clock {clock}: (b) at once and late, on bar 2");
        if clock {
            assert_eq!(first_clock_after_start(&wires, 0), host(96_000), "(b) its first Clock on bar 2");
        }
    }
}

/// Review N5: a tempo edit while a Pattern start is held unsettled takes point 2's rule too. (a) The
/// Start record itself is unsettled (held at once, bar 2 at 96 000 its planned bar line); the
/// settling Basis record, at sample 60 000, brings 200 BPM from the top. (b) The Start was planned,
/// an unsettled Basis (sample 54 000, same map) held it, and the settling Basis at 60 000 brings 200
/// BPM. Either way the new map's bar 2 (57 600) was played before it was a bar line and the planned
/// one is gone: the Start goes one lead before bar 3 (115 200), on time, never late on 57 600.
#[test]
fn a_tempo_edit_during_an_unsettled_hold_never_sends_a_bar_line_already_played() {
    for held_at_once in [true, false] {
        let mut rig = Rig::new(pattern(true));
        let mut start = record(0, AppliedKind::Start, 48_000, true, 48_000);
        start.settled = !held_at_once;
        rig.feed(start, H0);
        let mut now = H0;
        let mut wires = Vec::new();
        if !held_at_once {
            now = host(54_000) - LATENCY;
            wires.extend(rig.run_all(H0, now));
            let mut hold = record(1, AppliedKind::Basis, 54_000, true, 54_000);
            hold.settled = false;
            rig.feed(hold, now);
        }
        let held = (rig.sender.status(0, now), rig.sender.label(0, now));
        let later = host(60_000) - LATENCY;
        wires.extend(rig.run_all(now, later));
        rig.map = map_200();
        rig.feed(record(if held_at_once { 1 } else { 2 }, AppliedKind::Basis, 60_000, true, 60_000), later);
        wires.extend(rig.run_all(later, host(201_000)));
        assert_eq!(transport(&wires), [(Message::Start, host(115_200) - LEAD_200, false)], "held at once {held_at_once}: on bar 3, on time");
        assert_eq!(first_clock_after_start(&wires, 0), host(115_200), "held at once {held_at_once}");
        assert_eq!(held, (Status::WaitingForBar, Some(WAITING_FOR_BAR)), "held at once {held_at_once}: the caption while held (N7)");
    }
}

/// Point 9 (judging round 2 of amendment 2026-12-10): the bar-line search counts its 64 bars from
/// the position bar lines are counted from (the replanning record's), not from the record the start
/// was planned from. Play from sample 48 000 with the Start record unsettled, so the start is held
/// (bar 2 at 96 000 its planned bar line), with no cycle; the settling Basis record comes 70.5 bars
/// later, mid-bar (sample 6 768 000). (a) It brings 200 BPM from the top: the planned bar line is no bar line
/// any more, every bar line before the record was played before it was one, and the Start goes one
/// lead before the new map's first bar line after the record (bar 119, 6 796 800), on time; it is
/// never lost because more than 63 bars lie between the two records. (b) The map is unchanged: the
/// planned bar line, 70 bars back, is checked on its own and kept, so the Start goes at once and
/// late on bar 2, as a held start whose settlement changes nothing does, never on time on the next
/// bar line after the record (bar 72). Clock on and off.
#[test]
fn a_replan_more_than_64_bars_after_the_start_record_still_finds_its_bar_line() {
    const SETTLED_AT: u64 = 6_768_000;
    for clock in [true, false] {
        for tempo_edit in [true, false] {
            let what = format!("clock {clock}, tempo edit {tempo_edit}");
            let mut rig = Rig::new(pattern(clock));
            let mut start = record(0, AppliedKind::Start, 48_000, true, 48_000);
            start.settled = false;
            rig.feed(start, H0);
            let now = host(SETTLED_AT) - LATENCY;
            let mut wires = rig.run_all(H0, now);
            if tempo_edit {
                rig.map = map_200();
            }
            rig.feed(record(1, AppliedKind::Basis, SETTLED_AT as i64, true, SETTLED_AT), now);
            wires.extend(rig.run_all(now, host(SETTLED_AT + 192_000)));
            let expected = if tempo_edit { (Message::Start, host(6_796_800) - LEAD_200, false) } else { (Message::Start, now, true) };
            assert_eq!(transport(&wires), [expected], "{what}");
            if clock && tempo_edit {
                assert_eq!(first_clock_after_start(&wires, 0), host(6_796_800), "{what}: its first Clock on bar 119");
            }
        }
    }
}

/// Review N6 (amendment 2026-12-10, point 2): a Rate record (1.25 times speed, at sample 95 400)
/// while a Pattern start waits for bar 2, observed after the Start's deadline under the new speed
/// (bar 2 is 480 frames after the Rate record's) but before the Start went. The Start is replanned
/// from the Rate record as the initial start it was, so it stays on bar 2, at once and late, its
/// first Clock bar 2's crossing under the new speed; a recovery would have moved it to bar 3. Clock
/// on and off.
#[test]
fn a_rate_record_while_a_pattern_start_waits_replans_it_as_the_same_kind_of_start() {
    for clock in [true, false] {
        let mut rig = Rig::new(pattern(clock));
        rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
        let mut wires = rig.run_all(H0, host(96_000) - LEAD - 1);
        let now = host(95_220);
        let mut rate = record(1, AppliedKind::Rate, 95_400, true, 95_400);
        rate.speed = 1250;
        rig.feed(rate, now);
        wires.extend(rig.run_all(now, host(201_000)));
        assert_eq!(transport(&wires), [(Message::Start, now, true)], "clock {clock}: at once and late, on bar 2");
        if clock {
            assert_eq!(first_clock_after_start(&wires, 0), host(95_880), "its first Clock is bar 2's crossing");
        }
    }
}

/// Point 4: Play from the top, Stop at sample 30 000 (its Stop queued at its boundary), then Play
/// again before that Stop went. (a) From sample 150 000: the Stop goes, then the start from stopped,
/// one lead before bar 3 (192 000), with transit's running clock from the new start position's
/// crossing in between, none of it before the Stop. (b) From 191 700, 300 samples before bar 3: the
/// Start's own deadline lies before the queued Stop, so it goes right after the Stop, never before
/// it, and the first Clock is bar 3's crossing. Clock off: the same transport bytes.
#[test]
fn stop_then_play_before_the_stop_went_starts_from_stopped_after_that_stop() {
    for (from, start_at, first) in [(150_000, host(120_384) - LEAD, host(78_384)), (191_700, host(78_000), host(78_684))] {
        let mut bytes = Vec::new();
        for clock in [true, false] {
            let what = format!("from {from}, clock {clock}");
            let mut rig = Rig::new(pattern(clock));
            rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
            let stop_seen = host(78_000) - LATENCY;
            let mut wires = rig.run_all(H0, stop_seen);
            rig.feed(record(1, AppliedKind::Stop, 30_000, false, 78_000), stop_seen);
            let play_seen = host(78_384) - LATENCY;
            wires.extend(rig.run_all(stop_seen, play_seen));
            assert!(wires.iter().all(|w| w.message != Message::Stop), "{what}: the Stop is still queued");
            rig.feed(record(2, AppliedKind::Start, from, true, 78_384), play_seen);
            wires.extend(rig.run_all(play_seen, host(240_000)));
            let sent = transport(&wires);
            assert_eq!(
                sent,
                [(Message::Start, host(48_000) - LEAD, false), (Message::Stop, host(78_000), false), (Message::Start, start_at, false)],
                "{what}"
            );
            if clock {
                let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap();
                assert!(wires[..stop].iter().all(|w| w.deadline_ns <= host(78_000)), "{what}: no Clock of the new start before the Stop");
                let after_stop = wires[stop..].iter().find(|w| w.message == Message::Clock).unwrap();
                assert_eq!(after_stop.deadline_ns, first, "{what}: the first Clock after the Stop");
                assert_eq!(first_clock_after_start(&wires, 1), host(78_384 + 192_000 - from as u64), "{what}: the run's first Clock on bar 3");
            }
            bytes.push(sent);
        }
        assert_eq!(bytes[0], bytes[1], "from {from}: Clock off, the same transport bytes");
    }
}

/// Point 6 (review N7): **Waiting for the next bar line** shows only while a Pattern start waits for
/// a bar line after its start position, planned or held unsettled. Play from the top or from a bar
/// line (bar 2): the Start waits out its lead with no caption (Starting). Play mid-bar: the caption,
/// also while the start is held because its record's compensation is not measured yet; held at the
/// top, none.
#[test]
fn the_bar_line_caption_shows_only_while_the_bar_line_lies_after_the_start_position() {
    for (position, settled, status) in [
        (0, true, Status::Starting),
        (96_000, true, Status::Starting),
        (48_000, true, Status::WaitingForBar),
        (48_000, false, Status::WaitingForBar),
        (0, false, Status::Starting),
    ] {
        let mut rig = Rig::new(pattern(true));
        let mut start = record(0, AppliedKind::Start, position, true, 48_000);
        start.settled = settled;
        rig.feed(start, H0);
        let label = (status == Status::WaitingForBar).then_some(WAITING_FOR_BAR);
        let what = format!("from {position}, settled {settled}");
        assert_eq!((rig.sender.status(0, H0), rig.sender.label(0, H0)), (status, label), "{what}");
        if settled {
            let start = rig.sender.scheduled().into_iter().find(|w| w.message == Message::Start).unwrap();
            assert_eq!(rig.sender.status(0, start.deadline_ns - 1), status, "{what}: until the Start goes");
            rig.run_all(H0, start.deadline_ns);
            assert_eq!((rig.sender.status(0, start.deadline_ns), rig.sender.label(0, start.deadline_ns)), (Status::Running, None), "{what}");
        }
    }
}

/// Judging round 1 of the M1 code, finding 4: a fault's Stop follows the user's Stop rule, so no
/// Stop goes to a port that has had no Start since its last Stop (or since it was opened). Play
/// mid-bar (the Start waits for bar 2), then a publication is lost 100 ms later, before the Start
/// went: the port faults and nothing more is sent, no Stop (with Clock on, the waiting clock's
/// Clocks before the loss and nothing after it). The opposite case: lost 100 ms after the Start
/// went, the fault's Stop goes at once.
#[test]
fn a_fault_before_a_pattern_start_went_sends_no_stop_and_one_after_it_does() {
    for clock in [false, true] {
        let mut rig = Rig::new(pattern(clock));
        rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
        let lost = host(48_000) + 100_000_000;
        let before = rig.run_all(H0, lost);
        assert!(before.iter().all(|w| w.message == Message::Clock), "clock {clock}: {before:?}");
        rig.watch.lose();
        let after = rig.run_all(lost, 4 * H0);
        assert!(after.is_empty(), "clock {clock}: nothing after the loss, no Stop: {after:?}");
        assert_eq!(rig.sender.status(0, 4 * H0), Status::Fault, "clock {clock}");

        let mut rig = Rig::new(pattern(clock));
        rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
        let lost = host(96_000) + 100_000_000;
        let before = rig.run_all(H0, lost);
        assert_eq!(transport(&before), [(Message::Start, host(96_000) - LEAD, false)], "clock {clock}");
        rig.watch.lose();
        let after = rig.run_all(lost, 4 * H0);
        assert_eq!(transport(&after), [(Message::Stop, lost, false)], "clock {clock}: the fault's Stop to the started device");
        assert!(after.iter().all(|w| w.message != Message::Clock), "clock {clock}: no Clock after the fault");
    }
}

/// Judging round 1 of the M1 code, finding 7 (amendment 2026-12-10, point 2): a replan keeps the
/// start's kind, so a recovery's unsent Start needs a fully prepared bar line again. A compensation
/// change faults the running port; a Resync while playing plans a recovery whose Start waits for
/// bar 2 (presented at "2000 ms", its Start due one lead before). A Basis record (nothing changed but
/// the record) is observed at "1990 ms", after that Start's deadline but before it went: as a
/// recovery the Start moves to bar 3, on time ("3979.167 ms"), never sent late at 1990 ms on bar 2 as
/// an initial start would be. Clock on and off, the same transport bytes; the first Clock after the
/// Start is bar 3's crossing.
#[test]
fn a_basis_record_while_a_pattern_recovery_waits_replans_it_as_a_recovery() {
    const COMPENSATION: u64 = 10_000_000;
    let mut bytes = Vec::new();
    for clock in [true, false] {
        let mut rig = Rig::new(pattern(clock));
        rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
        let seen = host(50_400) - LATENCY;
        rig.run_all(H0, seen);
        let mut changed = record(1, AppliedKind::Basis, 2_400, true, 50_400);
        changed.compensation = 480;
        rig.feed(changed, seen);
        rig.run_all(seen, host(55_200));
        assert_eq!(rig.sender.status(0, host(55_200)), Status::Fault, "clock {clock}");
        let request = host(55_200);
        assert_eq!(rig.sender.resync(0, rig.sender.counts(0).faults, &rig.map, PlanGeneration::EMPTY, request), ResyncOutcome::Recovered);
        let bar2 = host(144_000) + COMPENSATION;
        assert_eq!(transport(&rig.sender.scheduled()), [(Message::Start, bar2 - LEAD, false)], "clock {clock}: the recovery waits for bar 2");
        let mut wires = rig.run_all(request, bar2 - LEAD - 1);
        let now = bar2 - COMPENSATION;
        let mut basis = record(2, AppliedKind::Basis, 96_480, true, 144_480);
        basis.compensation = 480;
        rig.feed(basis, now);
        wires.extend(rig.run_all(now, host(288_000)));
        let bar3 = host(240_000) + COMPENSATION;
        assert_eq!(transport(&wires), [(Message::Start, bar3 - LEAD, false)], "clock {clock}: on bar 3, on time");
        if clock {
            assert_eq!(first_clock_after_start(&wires, 0), bar3, "its first Clock on bar 3");
        }
        bytes.push(transport(&wires));
    }
    assert_eq!(bytes[0], bytes[1]);
}

/// Characterization (judging round 1 of the M1 code, finding 3; amendment 2026-12-10, known limits,
/// for the maintainer's acceptance): the behavior as built in the window after a Pattern Start went
/// and before its first Clock (one lead). Play mid-bar 2000 frames before bar 2: the Start goes at
/// "0 ms", bar 2's crossing is 20.8 ms later. A record observed 1 ms after the Start, presented at
/// 11 ms: (a) a playing locate onto bar 1 beat 2 replaces the outstanding first Clock: the first
/// Clock after the Start is the locate target's crossing at 11 ms, so the device's step 1 lands off
/// the bar line; (b) a Basis record continues by the running next-tick rule: the first Clock is still
/// bar 2's crossing; (c) a Stop cancels the crossings at or after its boundary and sends Stop, though
/// no Clock followed the Start. This test documents the current choice, so a later change is
/// deliberate.
#[test]
fn characterization_a_record_between_a_pattern_start_and_its_first_clock() {
    use super::clock::at;
    let start = at(50_000) - LEAD;
    for kind in [AppliedKind::Locate, AppliedKind::Basis, AppliedKind::Stop] {
        let mut rig = Rig::new(pattern(true));
        rig.feed(record(0, AppliedKind::Start, 94_000, true, 48_000), H0);
        let mut wires = rig.run_all(H0, start);
        assert_eq!(transport(&wires), [(Message::Start, start, false)], "{kind:?}");
        let (position, playing) = match kind {
            AppliedKind::Locate => (24_000, true),
            AppliedKind::Basis => (95_528, true),
            _ => (95_528, false),
        };
        let mut e = record(1, kind, position, playing, 0);
        e.output_frame = 49_528;
        e.host_ns = Some(at(49_528));
        rig.feed(e, start + 1_000_000);
        wires.extend(rig.run_all(start + 1_000_000, at(53_000)));
        let after: Vec<&Wire> = wires.iter().skip_while(|w| w.message != Message::Start).skip(1).collect();
        match kind {
            AppliedKind::Locate => {
                let clocks: Vec<u64> = after.iter().map(|w| w.deadline_ns).collect();
                assert!(after.iter().all(|w| w.message == Message::Clock), "{kind:?}: no transport byte: {after:?}");
                // The carried run's deadlines count from the locate record's own (rounded) host time.
                let carried: Vec<u64> = (0..3u64).map(|k| at(49_528) + (k * 1000 * 62_500).div_ceil(3)).collect();
                assert_eq!(clocks[..3], carried, "{kind:?}: the first Clock is the locate target's, at 11 ms");
            }
            AppliedKind::Basis => {
                assert!(after.iter().all(|w| w.message == Message::Clock), "{kind:?}: no transport byte: {after:?}");
                // Bar 2's crossing, timed from the Basis record (472 frames after it).
                let bar = at(49_528) + (472 * 62_500u64).div_ceil(3);
                assert_eq!(after[0].deadline_ns, bar, "{kind:?}: the first Clock is still bar 2's crossing");
            }
            _ => {
                let sent: Vec<(Message, u64)> = after.iter().map(|w| (w.message, w.deadline_ns)).collect();
                assert_eq!(sent, [(Message::Stop, at(49_528))], "{kind:?}: Stop at its boundary, no Clock after the Start");
            }
        }
    }
}

/// ADR 0066 section 6, a run settled in place, keeps ADR 0043's settlement rule (installment 1d):
/// work held from an unsettled record is scheduled by the settling record, never settled away.
/// Play from bar 1 beat 3 (sample 48 000) with Clock on: the device runs on the waiting clock and
/// its Start waits for bar 2 (96 000). An unsettled Tempo record at 60 000 (a tempo plan adopted,
/// its compensation not yet measured) replans the Start and holds it, and continues the waiting
/// clock in a run of its own; the settling Basis record one block later repeats that run's
/// progression exactly (the same epoch, plan and compensation), which alone would settle the run
/// in place. Because a start is held, it takes the replan path instead: nothing goes before it,
/// and the held Start then goes on bar 2, on time, with the waiting clock unbroken up to it.
/// Control: drop the `holds` test from `clock_settles` (the Start is never sent).
#[test]
fn a_held_start_is_scheduled_by_the_settling_record_not_settled_in_place() {
    let mut rig = Rig::new(pattern(true));
    rig.feed(record(0, AppliedKind::Start, 48_000, true, 48_000), H0);
    let read = host(60_000) - LATENCY;
    let mut wires = rig.run_all(H0, read);
    let mut tempo = record(1, AppliedKind::Tempo, 60_000, true, 60_000);
    tempo.settled = false;
    rig.feed(tempo, read);
    let settling = host(60_129) - LATENCY;
    wires.extend(rig.run_all(read, settling));
    assert!(transport(&wires).is_empty(), "held: no Start from an unsettled record");
    let mut basis = record(2, AppliedKind::Basis, 60_129, true, 60_129);
    basis.epoch = tempo.epoch;
    rig.feed(basis, settling);
    wires.extend(rig.run_all(settling, host(144_000)));
    assert_eq!(transport(&wires), [(Message::Start, host(96_000) - LEAD, false)], "the held Start on bar 2, on time");
    assert_eq!(first_clock_after_start(&wires, 0), host(96_000), "its first Clock on bar 2");
    let counts = rig.sender.counts(0);
    assert_eq!((counts.faults, counts.bridged), (0, 0), "no fault, nothing dropped");
    // The waiting clock up to the Start: every crossing from the start position (48) to bar 2 (96)
    // once, on its 120 BPM grid.
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    let waiting: Vec<u64> = wires[..start].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    // Crossing 95 lands on the Start's deadline (one lead before bar 2, rounded down), which caps it.
    let start_at = host(96_000) - LEAD;
    let grid: Vec<u64> = (48..96u64).map(|k| super::clock::at(48_000 + 1_000 * (k - 48)).min(start_at)).collect();
    assert_eq!(waiting, grid, "the waiting clock, every crossing once up to the Start");
}
