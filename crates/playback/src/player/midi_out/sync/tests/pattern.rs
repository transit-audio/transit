//! Pattern mode in the sender (ADR 0043 amendment 2026-12-09 (2), item 4), with every record, time
//! and outcome injected (the fixture of `tests.rs`: 48 kHz, 120 BPM in 4/4, a bar is 96 000 samples):
//! the wait for the bar line and its caption, and a Loop record arriving while a start is unsent
//! (the loop-start review's remaining gap, N1). The end-to-end cases run through the real callback
//! in `audio/applied_pattern_trace_tests.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::at;
use super::*;

fn pattern() -> PortConfig {
    PortConfig { song_position: false, ..song() }
}

/// A Pattern start waits for its bar line with **Waiting for the next bar line**
/// ([`Status::WaitingForBar`]), never the sixteenth wait's status or caption, until its Start is
/// sent; a Song Position port's wait for a sixteenth keeps its own.
#[test]
fn pattern_waiting_for_the_bar_caption_is_not_the_sixteenth_wait() {
    assert_eq!(WAITING_FOR_BAR, "Waiting for the next bar line");
    assert_ne!(WAITING_FOR_BAR, WAITING_FOR_SIXTEENTH);
    let mut rig = Rig::new(pattern());
    rig.feed(record(0, AppliedKind::Start, SIXTEENTH + 1, true, 48_000), H0);
    assert_eq!(rig.sender.status(0, H0), Status::WaitingForBar);
    assert_eq!(rig.sender.label(0, H0), Some(WAITING_FOR_BAR));
    let start = rig.sender.scheduled()[0];
    assert_eq!(start.message, Message::Start);
    assert_eq!(rig.sender.label(0, start.deadline_ns - 1), Some(WAITING_FOR_BAR), "until the Start goes");
    assert_eq!(sent(&rig.run(H0, start.deadline_ns)), [(Message::Start, start.deadline_ns)]);
    assert_eq!((rig.sender.status(0, start.deadline_ns), rig.sender.label(0, start.deadline_ns)), (Status::Running, None));

    let mut song_rig = Rig::new(song());
    song_rig.feed(record(0, AppliedKind::Start, SIXTEENTH + 1, true, 48_000), H0);
    assert_eq!(song_rig.sender.status(0, H0), Status::WaitingForSixteenth);
    assert_eq!(song_rig.sender.label(0, H0), Some(WAITING_FOR_SIXTEENTH));
}

/// A Loop record (a cycle switched on) while a Pattern start waits for bar 2, observed by a late
/// worker after that Start's deadline passed but before it went: the start is replanned from the
/// Start record it was planned from, with the Loop record's loop, as the same kind of start (an
/// initial one), so it stays on bar 2, sent at once and late, its first Clock bar 2's crossing; a
/// recovery from the Loop record's own position would have moved it to bar 3. Clock on and off.
#[test]
fn a_loop_record_while_a_pattern_start_waits_replans_it_from_its_start_record() {
    for config in [pattern(), PortConfig { clock: true, ..pattern() }] {
        let mut rig = Rig::new(config);
        rig.feed(record(0, AppliedKind::Start, SIXTEENTH, true, 48_000), H0);
        // Bar 2 (sample 96 000) is presented at frame 138 000.
        let deadline = host(138_000) - LEAD;
        assert_eq!(sent(&rig.sender.scheduled()), [(Message::Start, deadline)]);
        // Everything due before the Start's deadline went; the Loop record is taken 1 ms after it,
        // before the Start went (the worker woke late).
        rig.run_all(H0, deadline - 1);
        let now = deadline + 1_000_000;
        let cycle = Range { start: 0, end: 4 * 96_000 };
        rig.feed(looped(record(1, AppliedKind::Loop, 90_000, true, 132_000), cycle), now);
        let wires = rig.run_all(now, host(240_000));
        let transport: Vec<&Wire> = wires.iter().filter(|w| w.message != Message::Clock).collect();
        assert_eq!(transport.len(), 1, "clock {}: {transport:?}", config.clock);
        assert!(transport[0].message == Message::Start && transport[0].late && transport[0].deadline_ns == now, "at once, late: {:?}", transport[0]);
        if config.clock {
            let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
            let first = wires[start..].iter().find(|w| w.message == Message::Clock).unwrap();
            assert_eq!(first.deadline_ns, at(138_000), "the first Clock is bar 2's crossing");
        }
    }
}

/// A Loop record while a Song Position start is still unsent (Play on sixteenth 8, a cycle switched on
/// a block later): the start keeps its sixteenth and its deadline, replanned from the Start record
/// under the Loop record's loop, instead of moving to a later sixteenth from the Loop record's own
/// position as a recovery (with a counted gap).
#[test]
fn a_loop_record_while_a_song_position_start_is_unsent_keeps_its_sixteenth() {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 8 * SIXTEENTH, true, 48_000), H0);
    let at = host(48_000) - LEAD;
    assert_eq!(sent(&rig.sender.scheduled()), [(Message::SongPosition(8), at), (Message::Continue, at)]);
    let cycle = Range { start: 0, end: 4 * 96_000 };
    rig.feed(looped(record(1, AppliedKind::Loop, 8 * SIXTEENTH + 384, true, 48_384), cycle), H0 + 1);
    assert_eq!(sent(&rig.sender.scheduled()), [(Message::SongPosition(8), at), (Message::Continue, at)]);
    assert_eq!(rig.sender.counts(0).gaps, 0);
    assert_eq!(sent(&rig.run(H0 + 1, at)), [(Message::SongPosition(8), at), (Message::Continue, at)]);
}

/// The running clock a waiting Pattern device receives (Clock on) begins at the start position's
/// crossing, as a Clock-only port's does, and sends no crossing after the Start: the last one before
/// it is the bar's previous crossing, then the Start, then the bar's own crossing at least the
/// minimum preparation lead after the Start.
#[test]
fn a_waiting_pattern_device_gets_running_clock_up_to_its_start() {
    let mut rig = Rig::new(PortConfig { clock: true, ..pattern() });
    rig.feed(record(0, AppliedKind::Start, 3 * 24_000, true, 48_000), H0);
    let wires = rig.run_all(H0, at(48_000 + 30_000));
    // Bar 2 (sample 96 000) is 24 000 frames after the start position, at frame 72 000.
    let start = wires.iter().position(|w| w.message == Message::Start).unwrap();
    let before: Vec<u64> = wires[..start].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    // The bar's previous crossing lies a nanosecond after the Start's deadline (each rounded on its
    // own): it goes at the Start's deadline, just before it.
    let expected: Vec<u64> = (0..24).map(|k| at(48_000 + 1_000 * k).min(host(72_000) - LEAD)).collect();
    assert_eq!(before, expected, "every crossing from the start position to the bar's previous one");
    assert_eq!(wires[start].deadline_ns, host(72_000) - LEAD);
    let after: Vec<u64> = wires[start..].iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).take(3).collect();
    assert_eq!(after, [at(72_000), at(73_000), at(74_000)]);
}

/// Judging round 1 of the M1 code, finding 5 (amendment 2026-12-10, point 3): a Loop record while an
/// UNALIGNED Song Position start is unsent keeps the sixteenth that start chose. Play from sample
/// 1 000, presented at "0 ms": Song Position 1 and Continue are due at 83.3 ms, the first Clock at
/// 104.2 ms (sixteenth 1). A Loop record (a cycle switched on) is observed at 90 ms, before those
/// went: they go at once and late at 90 ms, still Song Position 1, never Song Position 2 and
/// Continue at 208.3 ms (a search from the Loop record's time). Clock on and off; with Clock on the
/// first Clock is sixteenth 1's crossing.
#[test]
fn a_loop_record_while_an_unaligned_song_position_start_is_unsent_keeps_its_sixteenth_and_sends_it_late() {
    for config in [song(), PortConfig { clock: true, ..song() }] {
        let mut rig = Rig::new(config);
        rig.feed(record(0, AppliedKind::Start, 1_000, true, 48_000), H0);
        let due = rig.sender.scheduled().iter().find(|w| w.message == Message::Continue).unwrap().deadline_ns;
        assert!(due.abs_diff(host(48_000) + 83_333_333) <= 1, "clock {}: due at 83.3 ms: {due}", config.clock);
        let mut wires = rig.run_all(H0, due - 1);
        let now = host(48_000) + 90_000_000;
        let cycle = Range { start: 0, end: 4 * 96_000 };
        rig.feed(looped(record(1, AppliedKind::Loop, 5_800, true, 52_800), cycle), now);
        wires.extend(rig.run_all(now, host(96_000)));
        let transport: Vec<(Message, u64, bool)> =
            wires.iter().filter(|w| w.message != Message::Clock).map(|w| (w.message, w.deadline_ns, w.late)).collect();
        assert_eq!(transport, [(Message::SongPosition(1), now, true), (Message::Continue, now, true)], "clock {}", config.clock);
        assert_eq!(rig.sender.counts(0).gaps, 0, "clock {}", config.clock);
        if config.clock {
            let first = wires.iter().skip_while(|w| w.message != Message::Continue).find(|w| w.message == Message::Clock).unwrap();
            assert_eq!(first.deadline_ns, at(53_000), "the first Clock is sixteenth 1's crossing");
        }
    }
}

/// Amendment 2026-12-10, point 5 (judging round 1 of the M1 code, note): the exception to "the
/// device misses no Clock" every Pattern Start has. The waiting clock sends no crossing more than
/// one millisecond after the Start's deadline and the Start's run begins at the bar line's crossing,
/// so a crossing between the two is not sent: at 1000 BPM (a period of 2.5 ms, 120 frames; the lead
/// is the 5 ms minimum) the crossing 2.5 ms before the bar line is left out, and only that one; at
/// 600 BPM (a period of 4.17 ms, 200 frames) every crossing is sent, the one before the bar line at
/// the Start's deadline, just before it.
#[test]
fn a_crossing_inside_the_start_lead_is_left_out_only_above_625_bpm() {
    for (bpm, period) in [(1000.0, 120u64), (600.0, 200)] {
        let mut rig = Rig::new(PortConfig { clock: true, ..pattern() });
        rig.map = Arc::new(TempoMap::new(bpm, 4, 4).unwrap());
        // Mid-bar, on a crossing: bar 2 lies half a bar (48 periods) after the start position.
        let bar_frame = 48_000 + 48 * period;
        rig.feed(record(0, AppliedKind::Start, (48 * period) as i64, true, 48_000), H0);
        let wires = rig.run_all(H0, at(bar_frame + 2 * period) + 2);
        let start = wires.iter().find(|w| w.message == Message::Start).unwrap().deadline_ns;
        assert!(start.abs_diff(at(bar_frame) - 5_000_000) <= 1, "{bpm} BPM: the Start 5 ms before the bar line");
        let ticks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
        let left_out: Vec<u64> = if bpm > 625.0 { vec![bar_frame - period] } else { Vec::new() };
        let expected: Vec<u64> = (0..=50)
            .map(|k| 48_000 + k * period)
            .filter(|f| !left_out.contains(f))
            .map(|f| if f < bar_frame { at(f).min(start) } else { at(f) })
            .collect();
        assert_eq!(ticks, expected, "{bpm} BPM");
    }
}
