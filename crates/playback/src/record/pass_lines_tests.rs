//! The lines of a recording as its writer makes them, round by round.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use transit_model::parts_file::{self, VERSION};

const LATCH: u64 = 1_000;
/// The input frame heard at the latch.
const HEARD: u64 = 5_000;

fn started(devices: Devices, rate: u32, output_rate: u32) -> PassLines {
    let mut lines = PassLines::new(Start { version: VERSION, pass: None, rate, output_rate, session_rate: 48_000 }, devices, LATCH);
    lines.holds(HEARD - 100, 0);
    lines
}

fn begin(part: u16, frame: u64, seen: u64) -> Line {
    Line::Begin { part, frame, position: 0, seen: Some(seen) }
}

fn end(part: u16, frame: u64, seen: u64) -> Line {
    Line::End { part, frame, position: 0, seen: Some(seen) }
}

fn seen(seen: u64) -> Published {
    Published { seen: Some(seen), closed: false }
}

fn inputs(lines: &PassLines) -> Vec<(Timing, Option<Timing>)> {
    lines.heard().parts.iter().map(|p| (p.begin.input, p.end.map(|e| e.input))).collect()
}

/// On one duplex device every boundary is a count from the latch, at any pair of rates, as soon as the latch is
/// decided. On two devices only the start's own lead is; the rest waits for the input's timing.
#[test]
fn boundaries_are_counted_on_one_device_and_timed_on_two() {
    let records = [begin(0, 1_020, 4_900), end(0, 49_000, 52_000), begin(1, 61_000, 64_000)];
    for (rate, output_rate, counted) in
        [(48_000, 48_000, [20, 48_000, 60_000]), (48_000, 96_000, [10, 24_000, 30_000]), (96_000, 48_000, [40, 96_000, 120_000])]
    {
        let at = |n: usize| Timing::At(HEARD + counted[n]);
        for devices in [Devices::Duplex, Devices::Separate] {
            let mut lines = started(devices, rate, output_rate);
            lines.round(records, seen(65_000), 65_000, 60_000);
            assert_eq!(lines.untimed().count(), 3, "the latch is not decided");
            lines.latched(Some(HEARD));
            if devices == Devices::Duplex {
                assert_eq!(inputs(&lines), [(at(0), Some(at(1))), (at(2), None)]);
            } else {
                assert_eq!(lines.untimed().collect::<Vec<_>>(), [(0, true, 49_000), (1, false, 61_000)]);
                lines.timed(0, true, Some(53_003));
                lines.timed(1, false, None);
                assert_eq!(inputs(&lines), [(at(0), Some(Timing::At(53_003))), (Timing::Refused, None)]);
            }
        }
    }
    // Where the latch was heard cannot be told: nor can anything after it.
    let mut lines = started(Devices::Separate, 48_000, 48_000);
    lines.round(records, seen(65_000), 65_000, 60_000);
    lines.latched(None);
    assert_eq!(inputs(&lines), [(Timing::Refused, Some(Timing::Refused)), (Timing::Refused, None)]);
    lines.round([], seen(200_000), 200_000, 200_000);
    assert_eq!(lines.heard().safe, None);
}

/// A master that stops and starts every 0.7 seconds, on two devices. The input's timing answers late. Whenever a
/// line says how far the file is accounted for, no boundary that comes later, and none not yet decided, lies before it.
#[test]
fn no_boundary_ever_lies_before_a_safe_line() {
    for (round, answers_after, latency) in [(480, 24_000, 700), (4_801, 60_000, 0), (129, 0, 3_000)] {
        let mut lines = started(Devices::Separate, 48_000, 48_000);
        lines.latched(Some(HEARD));
        // What is heard at an output frame is received `latency` later than the callback that presents it runs.
        let heard = |frame: u64| HEARD + (frame - LATCH);
        let edges: Vec<_> = (0..20u64).map(|n| (LATCH + n * 33_600, (n / 2) as u16, n % 2 == 1)).collect();
        let (mut next, mut decided, mut last, mut safe) = (0, 1, None, Vec::new());
        for delivered in (HEARD..HEARD + 20 * 33_600).step_by(round) {
            let mut records = Vec::new();
            // The callback that applied it began with this many received.
            while let Some(&(frame, part, ends)) = edges.get(next).filter(|e| heard(e.0) <= delivered + latency) {
                let received = heard(frame).saturating_sub(latency);
                records.push(if ends { end(part, frame, received) } else { begin(part, frame, received) });
                next += 1;
            }
            while let Some(&(frame, part, ends)) = edges[..next].get(decided).filter(|e| heard(e.0) + answers_after <= delivered) {
                // Records come first: the answer is to one already given out.
                if records.is_empty() {
                    lines.timed(part, ends, Some(heard(frame)));
                    decided += 1;
                } else {
                    break;
                }
            }
            lines.round(records, seen(delivered), delivered, delivered - HEARD + 100);
            let now = lines.heard().safe;
            if now != last {
                let first_open = edges.get(decided.min(next)).map_or(u64::MAX, |e| heard(e.0));
                let at = lines.heard().file_frames_before(first_open).unwrap();
                assert!(now.unwrap() <= at, "{now:?} is past the boundary at {at}");
                safe.push(now.unwrap());
                last = now;
            }
        }
        assert!(safe.len() >= 8 && safe.is_sorted(), "{safe:?}");
    }
}

/// Stop is applied before what was heard at it is received. The writer goes on until the file has it, and no longer
/// than a second.
#[test]
fn the_file_gets_what_was_heard_before_the_stop() {
    let mut lines = started(Devices::Duplex, 48_000, 48_000);
    lines.latched(Some(HEARD));
    let closed = Published { seen: Some(20_000), closed: true };
    // Heard at the stop: input frame 20,300. At 20,000 the file has 15,100 frames; it must have 15,400.
    let records = [begin(0, LATCH, 4_900), end(0, 16_300, 20_000), Line::Close];
    assert_eq!(lines.round(records, closed, 20_000, 15_100), Next::GoOn);
    assert_eq!(lines.round([], closed, 20_256, 15_356), Next::GoOn);
    assert_eq!(lines.round([], closed, 20_512, 15_612), Next::Closed);
    assert_eq!(lines.heard().safe, Some(15_612), "a closed recording is accounted for to its end");
    // An end the timing never decides holds nothing up for good.
    let mut lines = started(Devices::Separate, 48_000, 48_000);
    lines.latched(Some(HEARD));
    assert_eq!(lines.round(records, closed, 20_000, 15_100), Next::GoOn);
    assert_eq!(lines.round([], closed, 67_999, 63_099), Next::GoOn);
    assert_eq!(lines.round([], closed, 68_000, 63_100), Next::Closed);
    assert_eq!(lines.heard().safe, Some(15_100), "but only what was received at the end surely was before it");
}

/// The output's callbacks cease: the count of received input they publish stands, while input goes on arriving.
#[test]
fn a_pass_whose_output_ceased_ends_after_two_seconds_of_input() {
    let mut lines = started(Devices::Duplex, 48_000, 48_000);
    lines.latched(Some(HEARD));
    let mut delivered = 10_000;
    lines.round([begin(0, LATCH, 4_900)], seen(10_000), delivered, 5_100);
    for _ in 0..5 {
        delivered += 90_000;
        assert_eq!(lines.round([], seen(delivered), delivered, delivered - 4_900), Next::GoOn);
    }
    let stands = seen(delivered);
    assert_eq!(lines.round([], stands, delivered + 95_999, 1_000_000), Next::GoOn);
    assert_eq!(lines.round([], stands, delivered + 96_000, 1_000_000), Next::OutputGone);
    assert_eq!(lines.heard().safe, Some(delivered - 4_900), "nothing after the last count is accounted for");
}

/// What goes to the disk tells the same as what is kept in memory, and each line goes there once.
#[test]
fn the_lines_on_the_disk_tell_what_the_writer_knows() {
    let mut lines = started(Devices::Duplex, 48_000, 48_000);
    let mut disk = Vec::new();
    let mut save = |lines: &mut PassLines| parts_file::write(&mut disk, &lines.take_unwritten()).unwrap();
    lines.latched(Some(HEARD));
    lines.round([begin(0, LATCH, 4_900)], seen(60_000), 60_000, 40_000);
    save(&mut lines);
    // The input was cut for 1,000 frames.
    lines.holds(61_000, 55_100);
    // Not after the part it would have to follow: left out of both.
    lines.round([end(3, 2_000, 60_500)], seen(61_000), 61_000, 55_100);
    save(&mut lines);
    lines.round([end(0, 80_000, 83_000), Line::Close], Published { seen: Some(83_100), closed: true }, 90_000, 84_100);
    save(&mut lines);
    save(&mut lines);
    let read = parts_file::read(std::io::Cursor::new(disk)).unwrap();
    assert_eq!(&read, lines.heard());
    assert!(read.closed && read.parts.len() == 1);
}
