//! Running MIDI clock against a device clock that is not host time (ADR 0043 section 1: `C_out`
//! crossings are mapped to device frames D and then through the fitted clock map to host deadlines;
//! section 5 and slice 2: applied transport spans to the output worker; review must-fix 1). The
//! fixture owns its own device model, apart from the sender's arithmetic: output frame `f` is
//! presented at exactly `H0 + f * 1e9 / 48000 * (1 + ppm / 1e6)` ns, which the callback's fitted map
//! reports rounded to a nanosecond, with its time per frame rounded to a femtosecond. The callback
//! is modeled too: blocks of 256 frames, a running span at the first block boundary 4800 frames
//! (100 ms) or more after its last record, every record observed one output latency (10 ms) before
//! its frame is presented. 120 BPM at 48 kHz, so crossing `k` of an anchor at session position `p`
//! presented at frame `F` falls on device frame `F + 1000 k - p`.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::clock_review::receive;
use super::*;

/// Output frames between running spans (the callback's 100 ms at 48 kHz).
const SPAN: u64 = 4_800;
/// The callback's block.
const BLOCK: u64 = 256;
/// How far ahead of its presentation a record is observed.
const LATENCY: u64 = 10_000_000;

/// The device clock, `ppm` parts per million slow against host time (a frame takes longer).
#[derive(Clone, Copy)]
struct Device {
    ppm: i128,
}

impl Device {
    /// The exact presentation instant of frame `f`, as nanoseconds after `H0`: (numerator,
    /// denominator).
    fn exact(self, f: u64) -> (i128, i128) {
        (i128::from(f) * 1_000_000_000 * (1_000_000 + self.ppm), 48_000 * 1_000_000)
    }

    /// The host time the fitted map reports for frame `f` (rounded to the nearest nanosecond).
    fn host(self, f: u64) -> u64 {
        let (num, den) = self.exact(f);
        H0 + u64::try_from((2 * num + den) / (2 * den)).unwrap()
    }

    /// The fitted map's host time per frame, in femtoseconds, rounded.
    fn frame_fs(self) -> u64 {
        let (num, den) = (1_000_000_000_000_000i128 * (1_000_000 + self.ppm), 48_000 * 1_000_000);
        u64::try_from((2 * num + den) / (2 * den)).unwrap()
    }

    /// A record presenting session position `position` at frame `frame`, by this clock, from a
    /// publisher that republishes every `SPAN` frames.
    fn record(self, publication: u64, kind: AppliedKind, position: i64, frame: u64) -> AppliedEvent {
        let mut e = record(publication, kind, position, true, 0);
        e.output_frame = frame;
        e.host_ns = Some(self.host(frame));
        e.frame_fs = self.frame_fs();
        e.span_frames = SPAN as u32;
        e
    }
}

/// Feed `records` (each with the frame it is published at) in publication order, the callback's
/// running spans between them, dispatching everything due before each observation and up to
/// `until`. A span republishes the progression of the record before it (session position advancing
/// one sample per frame) at the first block boundary `SPAN` frames after the last record.
fn play(rig: &mut Rig, device: Device, records: &[(AppliedKind, i64, u64)], until: u64, spans: bool) -> Vec<Wire> {
    let mut wires = Vec::new();
    let mut publication = 0;
    let mut now = H0;
    let mut observe = |rig: &mut Rig, wires: &mut Vec<Wire>, event: AppliedEvent| {
        let at = device.host(event.output_frame) - LATENCY;
        wires.extend(rig.run_all(now, at));
        now = now.max(at);
        rig.feed(event, now);
    };
    let first_frame = records[0].2;
    for (i, &(kind, position, frame)) in records.iter().enumerate() {
        let event = device.record(publication, kind, position, frame);
        let epoch = event.epoch;
        observe(rig, &mut wires, event);
        publication += 1;
        let next = records.get(i + 1).map_or(until, |r| r.2);
        let mut last = frame;
        let mut boundary = first_frame + (frame - first_frame).div_ceil(BLOCK) * BLOCK;
        while spans && boundary < next {
            if boundary >= last + SPAN {
                let mut span = device.record(publication, AppliedKind::Span, position + i64::try_from(boundary - frame).unwrap(), boundary);
                // The same progression: the same transport epoch as the record it republishes.
                span.epoch = epoch;
                observe(rig, &mut wires, span);
                publication += 1;
                last = boundary;
            }
            boundary += BLOCK;
        }
    }
    wires.extend(rig.run_all(now, device.host(until)));
    wires
}

/// A 20-minute take at +30 and -30 ppm with a playing locate at 7 minutes and a Basis record of the
/// same map at 13 minutes: every Clock the receiver counts is within 2 ns of the exact presentation
/// instant of the device frame its crossing rounds up to (the bound against the device clock: one
/// frame's rounding up, plus the map's nanosecond and femtosecond rounding), and nothing faults.
#[test]
fn the_running_clock_tracks_the_device_clock_over_a_long_take_across_a_locate_and_a_basis() {
    for ppm in [30, -30] {
        let device = Device { ppm };
        let mut rig = Rig::new(clocked());
        let start = 48_000u64;
        // The locate at 7 minutes, to sixteenth 4000 (sample 24 000 000); the Basis at 13 minutes.
        let jump = start + 7 * 60 * 48_000 + 77;
        let target = 24_000_000i64;
        let basis = start + 13 * 60 * 48_000 + 5;
        let end = start + 20 * 60 * 48_000;
        let records = [
            (AppliedKind::Start, 0, start),
            (AppliedKind::Locate, target, jump),
            (AppliedKind::Basis, target + i64::try_from(basis - jump).unwrap(), basis),
        ];
        let wires = play(&mut rig, device, &records, end, true);
        let counted = receive(&wires);
        assert!(counted.len() > 20 * 60 * 48 - 100, "{ppm} ppm: {} ticks", counted.len());
        let mut worst = 0i128;
        for &(k, deadline) in &counted {
            let before_jump = i128::from(deadline) < i128::from(device.host(jump));
            let frame = if before_jump { start + 1000 * k as u64 } else { jump + (1000 * k as u64) - target as u64 };
            let (num, den) = device.exact(frame);
            let error = (i128::from(deadline) - i128::from(H0)) * den - num;
            worst = worst.max(error.abs());
            assert!(error.abs() <= 2 * den, "{ppm} ppm: clock {k} at {deadline}, {} ns from its device frame {frame}", error / den);
        }
        assert_eq!(rig.sender.counts(0).faults, 0, "{ppm} ppm (worst error {} ns)", worst / 48_000_000);
        let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap();
        let cont = wires.iter().position(|w| w.message == Message::Continue && w.deadline_ns > device.host(jump)).unwrap();
        assert!(wires[stop..cont].iter().all(|w| w.message != Message::Clock), "{ppm} ppm: no Clock between the locate's Stop and Continue");
    }
}

/// A required running span that never comes (the callback stopped publishing while transit plays)
/// faults the port once a running tick lies more than four span intervals past the newest record:
/// its Stop goes, no catch-up and no tick extrapolated past the evidence. With spans it runs on.
#[test]
fn a_missing_running_span_faults_the_port() {
    let device = Device { ppm: 30 };
    let mut rig = Rig::new(clocked());
    let wires = play(&mut rig, device, &[(AppliedKind::Start, 0, 48_000)], 48_000 + 48_000, false);
    let ticks: Vec<u64> = wires.iter().filter(|w| w.message == Message::Clock).map(|w| w.deadline_ns).collect();
    // Crossings 0 to 19 (frames 48000 to 67000) lie within 4 x 4800 frames (plus one) of the
    // Start's frame; crossing 20 at frame 68000 does not.
    assert_eq!(ticks.len(), 20, "{:?}", sent(&wires));
    assert_eq!(wires.last().map(|w| w.message), Some(Message::Stop));
    assert_eq!(rig.sender.status(0, device.host(96_000)), Status::Fault);

    let mut rig = Rig::new(clocked());
    let wires = play(&mut rig, device, &[(AppliedKind::Start, 0, 48_000)], 48_000 + 48_000, true);
    let ticks = wires.iter().filter(|w| w.message == Message::Clock).count();
    assert!((48..=49).contains(&ticks), "{ticks} ticks");
    assert_eq!(rig.sender.counts(0).faults, 0);
}

/// Observing running spans (each re-anchoring the run in place) and dispatching the ticks they time
/// allocate nothing.
#[test]
fn running_spans_and_their_ticks_allocate_nothing() {
    let device = Device { ppm: -30 };
    let mut rig = Rig::new(clocked());
    let mut records = [device.record(0, AppliedKind::Start, 0, 48_000); 8];
    for (n, e) in records.iter_mut().enumerate().skip(1) {
        let frame = 48_000 + SPAN * n as u64;
        *e = device.record(n as u64, AppliedKind::Span, i64::try_from(frame - 48_000).unwrap(), frame);
        e.epoch = 0;
    }
    let Rig { sender, map, .. } = &mut rig;
    let mut n = 0usize;
    let mut send = |_: &Wire| {
        n += 1;
        Outcome::Sent
    };
    let ((), heap) = transit_rt::testing::measure(|| {
        let mut now = H0;
        for e in &records {
            let at = device.host(e.output_frame) - LATENCY;
            while let Some(due) = sender.next_deadline().filter(|&d| d <= at) {
                now = now.max(due);
                sender.dispatch(now, &mut send);
            }
            now = now.max(at);
            sender.observe(e, map, PlanGeneration::EMPTY, now);
        }
    });
    assert!(heap.is_zero(), "{heap:?}");
    assert!(n > 30, "{n} sends");
    assert_eq!(sender.counts(0).faults, 0);
}
