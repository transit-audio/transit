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
