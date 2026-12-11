//! ADR 0066 section 6, the run limit: when a record would make a ninth run, the newest queued run
//! is dropped but its clocks are not. The crossings it would still have sent before the incoming
//! record's frame (counted under its own progression), with any bridge it carried, are sent as a
//! bridge before the incoming run's own crossings, evenly spaced from its first unsent crossing to
//! the incoming record's boundary, so the receiver's count is kept whatever kind of run was
//! dropped. A positive output Delay keeps runs queued long enough to fill the queue. The fixture of
//! `tests.rs`: 48 kHz, 120 BPM (one clock period is 1000 samples), every record, time and outcome
//! injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::receive;
use super::*;
use transit_time::Range;

/// How far ahead of its frame a record is observed (the record lead).
const LEAD_NS: u64 = 10_000_000;

pub(super) fn delayed(config: PortConfig, ms: f64) -> PortConfig {
    PortConfig { output_delay_ms: ms, ..config }
}

/// A play from song zero (frame 48 000) with every wire sent so far and the worker's readout.
pub(super) struct Play {
    pub rig: Rig,
    pub wires: Vec<Wire>,
    pub now: u64,
}

impl Play {
    pub fn new(config: PortConfig, cycle: Option<Range>) -> Self {
        let mut rig = Rig::new(config);
        let mut start = record(0, AppliedKind::Start, 0, true, 48_000);
        start.looped = cycle;
        rig.feed(start, H0);
        Self { rig, wires: Vec::new(), now: H0 }
    }

    /// Dispatch up to the time `event` is observed (one lead before its frame), then observe it.
    pub fn feed(&mut self, event: AppliedEvent) {
        let observed = host(event.output_frame) - LEAD_NS;
        self.run_to(observed);
        self.rig.feed(event, observed);
    }

    pub fn run_to(&mut self, until: u64) {
        assert!(until >= self.now);
        self.wires.extend(self.rig.run_all(self.now, until));
        self.now = until;
    }

    /// Like [`Self::run_to`], but the first dispatch due at or after `due` goes `late` ns after its
    /// deadline: a worker that woke late there.
    pub fn run_to_late(&mut self, until: u64, due: u64, late: u64) {
        assert!(until >= self.now);
        let (mut now, mut held, mut passes) = (self.now, false, 0u32);
        while let Some(next) = self.rig.sender.next_deadline().filter(|&d| d <= until) {
            let next = if !held && next >= due {
                held = true;
                next + late
            } else {
                next
            };
            now = now.max(next);
            let wires = &mut self.wires;
            self.rig.sender.dispatch(now, &mut |w| {
                wires.push(*w);
                Outcome::Sent
            });
            passes += 1;
            assert!(passes < 2_000_000, "dispatch did not settle");
        }
        self.now = until;
    }

    /// The deadline of the device frame `frame` with the port's Delay.
    pub fn due(&self, frame: u64, delay_ms: f64) -> u64 {
        at(frame) + (delay_ms * 1e6) as u64
    }
}

/// Basis records (the same 120 BPM map) at frames `96 600 + 999 j`, publications from `first`:
/// each run spans one crossing (or none), so `n` of them fill the queue behind the Start's run
/// within a 300 ms Delay.
pub(super) fn bases(play: &mut Play, first: u64, n: u64, cycle: Option<Range>) {
    for j in 0..n {
        let frame = 96_600 + 999 * j;
        let mut e = record(first + j, AppliedKind::Basis, frame as i64 - 48_000, true, frame);
        e.looped = cycle;
        play.feed(e);
    }
}

/// The index of the counted Clock whose deadline is `due` (within the rounding of an evenly spaced
/// or a frame-rounded deadline).
fn counted_at(counted: &[(i64, u64)], due: u64) -> usize {
    counted.iter().position(|&(_, t)| t.abs_diff(due) <= 2).unwrap_or_else(|| panic!("no counted Clock at {due}: {counted:?}"))
}

/// The finding's straight case: the run before at 120 BPM, a dropped Tempo run at 240 BPM spanning
/// four crossings (55 to 58), then the record that dropped it (a Basis record at 240 BPM): a bridge
/// of four clocks, evenly spaced from the dropped run's first crossing to the record's boundary,
/// and the record's run continues with crossing 59, counted as the receiver's 59th. No gap, no
/// fault. Delay +200 ms (the records ten to forty milliseconds apart stay queued).
#[test]
fn a_ninth_record_in_a_sweep_bridges_the_dropped_interval_with_its_crossing_count() {
    let delay = 200.0;
    let mut play = Play::new(delayed(clocked(), delay), None);
    play.run_to(host(96_000));
    // Six Basis runs (crossings 49 to 54) behind the Start's run.
    bases(&mut play, 1, 6, None);
    // R7: 240 BPM from tick 0 at frame 102 600, the same beat (position 54 600 under 120 BPM is
    // 27 300 under 240); its first crossing is 55 (at 27 500, frame 102 800).
    play.rig.map = Arc::new(TempoMap::new(240.0, 4, 4).unwrap());
    play.feed(record(7, AppliedKind::Tempo, 27_300, true, 102_600));
    // R8 at frame 104 400 (position 29 100): the ninth run; R7 is dropped after crossings 55 to 58.
    play.feed(record(8, AppliedKind::Basis, 29_100, true, 104_400));
    play.run_to(host(104_400) + 1_000_000_000);
    let counts = play.rig.sender.counts(0);
    assert_eq!((counts.faults, counts.gaps), (0, 0), "no fault, no gap");
    let counted = receive(&play.wires);
    // R8's first own crossing, 59 (29 500 under 240 BPM: frame 104 800).
    let first = counted_at(&counted, play.due(104_800, delay));
    assert_eq!(counted[first].0, 59, "the receiver's count equals transit's at R8's first crossing");
    // The bridge: four clocks 400 frames apart from frame 102 800 (R7's crossing 55) toward R8's
    // boundary at frame 104 400.
    for j in 0..4u64 {
        let (n, t) = counted[first - 4 + j as usize];
        assert_eq!(n, 55 + j as i64);
        let want = play.due(102_800 + 400 * j, delay);
        assert!(t.abs_diff(want) <= 2, "bridge clock {j} due {t}, not {want}");
    }
    // Before them, crossing 54 of R6 on its 120 BPM grid.
    assert_eq!(counted[first - 5].0, 54);
    assert!(counted[first - 5].1.abs_diff(play.due(102_000, delay)) <= 2);
    // After it, R8's crossings on the 240 BPM grid.
    assert!(counted[first + 1].1.abs_diff(play.due(105_300, delay)) <= 2, "crossing 60 at 30 000: frame 105 300");
}

/// Repeated drops in a sweep (a Basis record every 999 frames for two and a half seconds at Delay
/// +300 ms, about fourteen records per run lifetime against eight runs): each drop folds the dropped
/// run's crossings and the bridge it carried into the incoming run's bridge, and no clock is lost.
/// Every Clock on the 120 BPM grid is counted as its own crossing number, the last one included.
#[test]
fn repeated_drops_in_a_full_queue_lose_no_clock() {
    let delay = 300.0;
    let mut play = Play::new(delayed(clocked(), delay), None);
    play.run_to(host(96_000));
    bases(&mut play, 1, 120, None);
    let end = host(96_600 + 999 * 120) + 2_000_000_000;
    play.run_to(end);
    let counts = play.rig.sender.counts(0);
    assert_eq!((counts.faults, counts.gaps), (0, 0), "no fault, no gap");
    let counted = receive(&play.wires);
    let mut on_grid = 0;
    for (n, t) in &counted {
        if let Some(k) = (0..400u64).find(|k| t.abs_diff(play.due(48_000 + 1000 * k, delay)) <= 2) {
            assert_eq!(*n, k as i64, "the Clock at crossing {k}'s deadline is counted as {n}");
            on_grid += 1;
        }
    }
    let (last, t) = *counted.last().unwrap();
    assert!(t.abs_diff(play.due(48_000 + 1000 * last as u64, delay)) <= 2, "the last Clock, {last}, is on its grid");
    assert!(on_grid > 100, "{on_grid} Clocks on the grid");
    assert_eq!(counted.len() as i64, last + 1, "every crossing counted once");
}

/// The finding's wrap case on a Pattern port (the device runs, so the wrap sends nothing and the
/// clock is carried into the new lap): the newest queued run is the wrap's (the new lap from
/// crossing 0), and a Tempo record arrives 1500 samples into the lap. The wrap's own progression
/// counts crossings 0 and 1: a bridge of two clocks, then the Tempo run continues at crossing 2 of
/// the new lap; the device counts 96 clocks of the old lap, the two bridge clocks, then crossing 2
/// as its 99th.
#[test]
fn a_dropped_wrap_run_is_bridged_by_its_own_count() {
    let delay = 300.0;
    let cycle = Range::new(0, 96_000);
    let config = PortConfig { song_position: false, idle_clock: false, ..delayed(clocked(), delay) };
    let mut play = Play::new(config, Some(cycle));
    play.run_to(host(138_000));
    // Six Basis runs near the lap's end (crossings 91 to 95), then the wrap at frame 144 000.
    for j in 0..6u64 {
        let frame = 138_600 + 999 * j;
        play.feed(looped(record(1 + j, AppliedKind::Basis, frame as i64 - 48_000, true, frame), cycle));
    }
    play.feed(looped(record(7, AppliedKind::Wrap, 0, true, 144_000), cycle));
    play.feed(looped(record(8, AppliedKind::Tempo, 1_500, true, 145_500), cycle));
    play.run_to(host(145_500) + 1_000_000_000);
    let counts = play.rig.sender.counts(0);
    assert_eq!((counts.faults, counts.gaps), (0, 0), "no fault, no gap");
    assert_eq!(play.wires.iter().filter(|w| w.message != Message::Clock).count(), 1, "one Start, nothing at the wrap: {:?}", sent(&play.wires));
    let counted = receive(&play.wires);
    // The Tempo run's crossing 2 of the new lap (position 2000: frame 146 000).
    let first = counted_at(&counted, play.due(146_000, delay));
    assert_eq!(counted[first].0, 98, "96 clocks of the old lap, then crossings 0, 1 and 2 of the new one");
    assert!(counted[first - 2].1.abs_diff(play.due(144_000, delay)) <= 2, "bridge clock 0 at the wrap's crossing 0");
    assert!(counted[first - 1].1.abs_diff(play.due(144_750, delay)) <= 2, "bridge clock 1 half way to the Tempo record's boundary");
    assert!(counted[first - 3].1.abs_diff(play.due(143_000, delay)) <= 2, "crossing 95 of the old lap before them");
}

/// The finding's locate case on a Song Position port: a continuing run C from crossing 55 is
/// dropped by a playing Locate whose frame C would reach at crossing 59. C's own progression counts
/// crossings 55 to 58: a bridge of four clocks, sent before the Locate's Stop (the receiver counts
/// crossings 0 to 58 while it runs), and the locate's own sequence follows as ADR 0043 says.
#[test]
fn a_dropped_run_before_a_locate_is_bridged_by_its_own_count() {
    let delay = 300.0;
    let mut play = Play::new(delayed(clocked(), delay), None);
    play.run_to(host(96_000));
    bases(&mut play, 1, 6, None);
    // C: a seventh Basis run at frame 102 600 (position 54 600), from crossing 55.
    play.feed(record(7, AppliedKind::Basis, 54_600, true, 102_600));
    // The Locate at frame 106 800 (C at position 58 800, so crossings 55 to 58 are C's).
    play.feed(record(8, AppliedKind::Locate, 4 * SIXTEENTH, true, 106_800));
    play.run_to(host(106_800) + 1_000_000_000);
    let counts = play.rig.sender.counts(0);
    assert_eq!(counts.faults, 0, "no fault");
    let stop = play.wires.iter().position(|w| w.message == Message::Stop).expect("the Locate's Stop");
    assert_eq!(play.wires[stop].deadline_ns, host(106_800) + (delay * 1e6) as u64, "the Stop at the Locate's boundary");
    let before = receive(&play.wires[..stop]);
    assert_eq!(before.len(), 59, "crossings 0 to 58 counted before the Stop");
    // The bridge: C's four crossings evenly spaced from frame 103 000 to the boundary (950 frames).
    for j in 0..4u64 {
        let (n, t) = before[55 + j as usize];
        assert_eq!(n, 55 + j as i64);
        let (from, to) = (play.due(103_000, delay), host(106_800) + (delay * 1e6) as u64);
        let want = from + (to - from) * j / 4;
        assert!(t.abs_diff(want) <= 2, "bridge clock {j} due {t}, not {want}");
    }
    assert!(play.wires[stop..].iter().any(|w| w.message == Message::Continue), "the locate's sequence follows");
}

/// Review r2, B1: a dropped run that owes one crossing just before the incoming record's boundary
/// makes a lone bridge clock whose span is about half a millisecond. Its lateness is judged against
/// the dropped run's own period, not that span: sent 2 ms late (a worker that woke late), it goes,
/// reported late, and the port does not fault (on a Transport port a fault sends the device a Stop
/// in the middle of a drag). Before the fix its period was the 0.48 ms span and the port faulted.
#[test]
fn a_lone_bridge_clock_sent_late_does_not_fault_the_port() {
    let delay = 200.0;
    let mut play = Play::new(delayed(clocked(), delay), None);
    play.run_to(host(96_000));
    bases(&mut play, 1, 6, None);
    // R7 from crossing 55 (position 55 000: frame 103 000).
    play.feed(record(7, AppliedKind::Basis, 54_600, true, 102_600));
    // R8 23 frames (0.48 ms) after crossing 55: R7 is dropped owing that one crossing.
    play.feed(record(8, AppliedKind::Basis, 55_023, true, 103_023));
    let bridge = play.due(103_000, delay);
    play.run_to_late(host(103_023) + 1_000_000_000, bridge - 1_000, 2_000_000);
    let counts = play.rig.sender.counts(0);
    assert_eq!((counts.faults, counts.missed, counts.gaps), (0, 0, 0), "no fault, nothing missed, no gap");
    assert_eq!(counts.bridged, 1, "R7 was dropped and bridged");
    assert!(counts.ticks_late >= 1, "the bridge clock went late");
    let counted = receive(&play.wires);
    for (n, &(k, _)) in counted.iter().enumerate() {
        assert_eq!(k, n as i64, "every Clock once, in order");
    }
    let lone = counted_at(&counted, bridge);
    assert_eq!(counted[lone].0, 55, "the bridge clock is crossing 55");
    assert!(play.wires.iter().any(|w| w.message == Message::Clock && w.late && w.deadline_ns.abs_diff(bridge) <= 2), "sent late, reported late");
    // R8's own crossings follow on their grid.
    assert!(counted[lone + 1].1.abs_diff(play.due(104_000, delay)) <= 2, "crossing 56 on its grid");
    // Run on for a second less the 200 ms Delay: 38 more crossings.
    assert!(counted.len() > lone + 30, "the clock runs on");
}
