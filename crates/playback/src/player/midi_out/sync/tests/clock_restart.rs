//! A loop wrap with Clock on (review round 3, ruling 3): the transport bytes at each wrap are those
//! of Clock off (Song Position: Stop at the boundary, then Song Position and Continue a lead before
//! the earliest sixteenth that leaves room; Pattern: nothing, ADR 0043 amendment 2026-12-09 (2),
//! item 4), every crossing of the old lap goes before the Stop, and the new lap's first Clock goes at
//! its own crossing but at least 5 ms after the Continue. A pattern-style receiver counts on through
//! every wrap, each lap's crossings on that lap's own deadlines. 133 BPM at 44.1 kHz: crossing `k` is at session sample `k * 2646000 /
//! 3192`, so crossings 0, 19, 38 ... fall on whole samples and the rest between them.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::clock_late::receive_pattern;
use super::clock_review::{receive, run_stamped};
use super::*;

/// How far ahead of its presentation a record is observed (the output latency).
const LATENCY: u64 = 10_000_000;
/// Wraps after the initial start.
const WRAPS: u64 = 4;
/// The frame the initial start's position is presented at.
const START: u64 = 44_100;

/// The host time presenting output frame `frame` at 44.1 kHz from `H0`, rounded up.
fn at44(frame: u64) -> u64 {
    H0 + (frame * 1_000_000_000).div_ceil(44_100)
}

/// The first crossing at or after session sample `s`.
fn first_crossing(s: i64) -> i64 {
    (s * 3_192 + 2_645_999).div_euclid(2_646_000)
}

/// The deadline of crossing `k` in the lap anchored at `frame` (presenting `range.start`): its
/// first device frame at or after the exact one, timed from the anchor's host time.
fn deadline(frame: u64, range: Range, k: i64) -> u64 {
    let frames = u64::try_from(k * 2_646_000 - range.start * 3_192).unwrap().div_ceil(3_192);
    at44(frame) + (frames * 1_000_000_000).div_ceil(44_100)
}

/// The frame anchoring lap `n` (0: the initial start).
fn lap(range: Range, n: u64) -> u64 {
    START + n * u64::try_from(range.end - range.start).unwrap()
}

/// The initial start and `WRAPS` wraps of `range` at 133 BPM, each observed one latency ahead, on
/// a port with `config`: every wire with its send stamp, and the rig.
fn laps(config: PortConfig, range: Range) -> (Rig, Vec<(u64, Wire)>, u64) {
    let mut map = TempoMap::default();
    map.set_tempo(0, 133.0).unwrap();
    let mut rig = Rig::new(config);
    rig.map = Arc::new(map);
    let mut stamped = Vec::new();
    let mut now = H0;
    for n in 0..=WRAPS {
        let kind = if n == 0 { AppliedKind::Start } else { AppliedKind::Wrap };
        let frame = lap(range, n);
        let mut e = looped(record(n, kind, range.start, true, 0), range);
        e.sample_rate = 44_100;
        e.device_rate = 44_100;
        e.output_frame = frame;
        e.host_ns = Some(at44(frame));
        let observed = at44(frame) - LATENCY;
        stamped.extend(run_stamped(&mut rig.sender, now, observed));
        now = now.max(observed);
        rig.feed(e, now);
    }
    let until = at44(lap(range, WRAPS + 1)) - LATENCY;
    stamped.extend(run_stamped(&mut rig.sender, now, until));
    (rig, stamped, until)
}

/// Ruling 3: a loop whose wrap lands on a crossing ([0, 78750): crossing 0 starts each lap, crossing
/// 95 is the loop end) and one whose wrap lands between crossings ([415, 79165)), four wraps each, on
/// a Song Position port (song-style receiver), and the first on a Pattern port (pattern-style
/// receiver; the second holds no bar line, so a Pattern device never starts there: the cycle case of
/// `audio/applied_pattern_trace_tests.rs`). This test asserted the Pattern restart at every wrap
/// that the sync output modes replace with a continuation.
#[test]
fn a_loop_wrap_with_clock_on_sends_the_clock_off_bytes_and_each_laps_first_clock_at_its_own_crossing() {
    for range in [Range::new(0, 78_750), Range::new(415, 79_165)] {
        for song in [false, true] {
            if !song && range.start != 0 {
                continue;
            }
            let what = format!("loop {}..{}, song {song}", range.start, range.end);
            let config = PortConfig { song_position: song, ..clocked() };
            let (rig, stamped, until) = laps(config, range);
            let (_, plain, _) = laps(PortConfig { clock: false, ..config }, range);
            let transport = |s: &[(u64, Wire)]| -> Vec<(Message, u64, bool)> {
                s.iter().filter(|(_, w)| w.message != Message::Clock).map(|(_, w)| (w.message, w.deadline_ns, w.late)).collect()
            };
            assert_eq!(transport(&stamped), transport(&plain), "{what}: the transport bytes of Clock off");
            let stops = if song { WRAPS } else { 0 };
            assert_eq!(transport(&plain).iter().filter(|(m, ..)| *m == Message::Stop).count() as u64, stops, "{what}");

            // Each Start or Continue: its next Clock at least 5 ms after it by send stamp.
            for (i, (sent, w)) in stamped.iter().enumerate() {
                if matches!(w.message, Message::Start | Message::Continue) {
                    let next = stamped[i..].iter().find(|(_, w)| w.message == Message::Clock).unwrap().0;
                    assert!(next >= sent + 5_000_000, "{what}: {:?} sent at {sent}, the next Clock at {next}", w.message);
                }
            }
            // No lap cut short: the Clock before each wrap's Stop is the old lap's last crossing.
            let last = first_crossing(range.end) - 1;
            if !song {
                assert_eq!(transport(&plain).iter().map(|t| t.0).collect::<Vec<_>>(), [Message::Start], "{what}: nothing at a wrap");
            }
            let stops: Vec<usize> = stamped.iter().enumerate().filter(|(_, (_, w))| w.message == Message::Stop).map(|(i, _)| i).collect();
            for (n, &stop) in (1..=WRAPS).zip(&stops) {
                let clock = stamped[..stop].iter().rfind(|(_, w)| w.message == Message::Clock).unwrap();
                assert_eq!(clock.1.deadline_ns, deadline(lap(range, n - 1), range, last), "{what}: lap {} ends on its last crossing", n - 1);
            }

            let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
            let lap_of = |d: u64| (0..=WRAPS).rev().find(|&n| d >= at44(lap(range, n))).unwrap();
            if song {
                // Every counted Clock is the crossing of the song position the receiver counts it as.
                let counted = receive(&wires);
                assert!(counted.len() > 300, "{what}: {} counted", counted.len());
                for &(q, d) in &counted {
                    assert_eq!(d, deadline(lap(range, lap_of(d)), range, q), "{what}: song position {q} counted at {d}");
                }
            } else {
                // Every lap's crossings, first to last, on that lap's deadlines, the count running on
                // across the wraps.
                let first = first_crossing(range.start);
                let expected: Vec<(i64, u64)> = (0..=WRAPS)
                    .flat_map(|n| (first..=last).map(move |k| deadline(lap(range, n), range, k)))
                    .enumerate()
                    .map(|(count, d)| (count as i64, d))
                    .collect();
                let counted = receive_pattern(&wires);
                assert!(counted.len() > 4 * 95, "{what}: {} counted", counted.len());
                assert_eq!(counted[..], expected[..counted.len()], "{what}");
            }
            assert_eq!(rig.sender.counts(0).faults, 0, "{what}");
            assert_eq!(rig.sender.status(0, until), Status::Running, "{what}");
        }
    }
}
