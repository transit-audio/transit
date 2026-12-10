//! The bounded catch-up of a late start (ADR 0043 section 5: "A late backlog never bursts an
//! unbounded train of catch-up ticks"; review round 3, ruling 2): a run catches up with at most six
//! compressed ticks (one sixteenth); lateness beyond what they absorb stays with the run as a
//! constant lateness, its ticks spaced normally and reported late, through every span re-anchor and
//! continuation; the same rule for a playing locate whose first tick is out of reach. Every record,
//! time and outcome is injected (the fixture of `tests.rs`: 48 kHz, 120 BPM, one clock period is 1000
//! samples).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::clock_late::receive_pattern;
use super::clock_review::{receive, run_stamped};
use super::*;

/// One clock period at 120 BPM, in nanoseconds (unrounded).
const P120: f64 = 1e9 / 48.0;
/// How far ahead of its presentation a record is observed (the output latency).
const LATENCY: u64 = 10_000_000;
/// Output frames between running spans.
const SPAN: u64 = 4_800;

/// A playing record of transport epoch `epoch` at `frame` with the span interval, its host time
/// `skew` ns off the fixture's perfect map (a refitted device clock map).
fn rec(publication: u64, epoch: u64, kind: AppliedKind, position: i64, frame: u64, skew: i64) -> AppliedEvent {
    let mut e = record(publication, kind, position, true, frame);
    e.epoch = epoch;
    e.span_frames = SPAN as u32;
    e.host_ns = Some(host(frame).saturating_add_signed(skew));
    e
}

/// Feed `records` to `config`'s port, each observed one latency before its frame, dispatching in
/// between; returns every wire with its send stamp.
fn play(config: PortConfig, records: &[AppliedEvent], until: u64) -> (Rig, Vec<(u64, Wire)>) {
    let mut rig = Rig::new(config);
    let mut stamped = Vec::new();
    let mut now = H0;
    for e in records {
        let at = host(e.output_frame) - LATENCY;
        stamped.extend(run_stamped(&mut rig.sender, now, at));
        now = now.max(at);
        rig.feed(*e, now);
    }
    stamped.extend(run_stamped(&mut rig.sender, now, until));
    (rig, stamped)
}

/// The transport messages of `stamped`: message, deadline, late flag.
fn transport(stamped: &[(u64, Wire)]) -> Vec<(Message, u64, bool)> {
    stamped.iter().filter(|(_, w)| w.message != Message::Clock).map(|(_, w)| (w.message, w.deadline_ns, w.late)).collect()
}

/// The Clocks of `stamped` from index `from`: (send stamp, deadline).
fn ticks(stamped: &[(u64, Wire)], from: usize) -> Vec<(u64, u64)> {
    stamped[from..].iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect()
}

/// Ticks sent closer to the one before than their deadlines are (the catch-up's compressed ticks:
/// each makes up lateness; a span's refit moves deadline and send alike).
fn compressed(ticks: &[(u64, u64)]) -> usize {
    ticks.windows(2).filter(|pair| pair[1].0 - pair[0].0 < pair[1].1 - pair[0].1).count()
}

/// The constant lateness a run keeps when its first tick is `late` ns late: what six compressed
/// ticks (each held half a period, rounded up, after the one before) cannot absorb.
fn remainder(late: u64) -> u64 {
    let absorbed = 6.0 * (P120 - (P120 / 2.0).ceil());
    (late as f64 - absorbed).max(0.0).ceil() as u64
}

/// The run's ticks from the start message at `start` on: the first goes at least 5 ms after that
/// message's send, at most six are compressed, and from the seventh on each is sent exactly `offset`
/// after its deadline (the deadlines spaced normally). Returns the first tick's lateness.
fn assert_bounded(stamped: &[(u64, Wire)], start: usize, offset: u64, what: &str) -> u64 {
    let run = ticks(stamped, start);
    let start_sent = stamped[start].0;
    assert!(run[0].0 >= start_sent + 5_000_000, "{what}: the start message sent at {start_sent}, the first Clock at {}", run[0].0);
    assert!(compressed(&run) <= 6, "{what}: {} compressed ticks", compressed(&run));
    for (j, &(sent, deadline)) in run.iter().enumerate().skip(7) {
        assert_eq!(sent - deadline, offset, "{what}: tick {j} sent {sent}, due {deadline}");
    }
    run[0].0 - run[0].1
}

/// Play from song zero at frame 48000 with Delay `delay_ms` (its own crossing 490 ms past when its
/// record is observed at -500 ms): spans every 100 ms whose fitted host times wander by a few
/// microseconds, and a Basis continuation (the same tempo) at frame 105600, for three seconds.
fn long_negative_delay(song: bool, delay_ms: f64) -> (Rig, Vec<(u64, Wire)>, Rig, Vec<(u64, Wire)>) {
    let config = PortConfig { output_delay_ms: delay_ms, song_position: song, ..clocked() };
    let mut records = vec![rec(0, 0, AppliedKind::Start, 0, 48_000, 0)];
    for n in 1..30u64 {
        let frame = 48_000 + n * SPAN;
        let kind = if n == 12 { AppliedKind::Basis } else { AppliedKind::Span };
        let skew = [3_000, -2_000, 1_000][(n % 3) as usize];
        records.push(rec(n, 0, kind, (n * SPAN) as i64, frame, skew));
    }
    let until = host(48_000 + 30 * SPAN);
    let (on, stamped) = play(config, &records, until);
    let (off, plain) = play(PortConfig { clock: false, ..config }, &records, until);
    (on, stamped, off, plain)
}

/// Ruling 2: Delay -500 ms at 120 BPM with 10 ms of output latency, pattern-style and song-style:
/// the transport bytes are those of Clock off; the receiver counts every crossing from q=0 in order;
/// the first Clock goes 5 ms after Start; at most six ticks are compressed, and the run then keeps
/// the lateness they could not absorb as a constant offset, through every span (refitted host
/// times) and the continuation, with every tick reported late. Nothing faults.
#[test]
fn a_large_negative_delay_catches_up_at_most_a_sixteenth_and_keeps_the_rest_as_a_constant_lateness() {
    for song in [false, true] {
        let what = format!("song {song}, Delay -500 ms");
        let (on, stamped, _off, plain) = long_negative_delay(song, -500.0);
        assert_eq!(transport(&stamped), transport(&plain), "{what}");
        let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
        let counted = if song { receive(&wires) } else { receive_pattern(&wires) };
        assert!(counted.len() > 100, "{what}: {} counted", counted.len());
        for (n, &(q, _)) in counted.iter().enumerate() {
            assert_eq!(q, n as i64, "{what}: counted in order from q=0");
        }
        let perfect = |q: i64| super::clock::at(48_000 + 1_000 * q as u64) - 500_000_000;
        assert!(counted.iter().any(|&(q, d)| d != perfect(q)), "{what}: the spans re-anchored the deadlines");
        let start = stamped.iter().position(|(_, w)| w.message == Message::Start).unwrap();
        let run = ticks(&stamped, start);
        let late = run[0].0 - run[0].1;
        let offset = remainder(late);
        assert!(offset > 400_000_000, "{what}: the first tick {late} ns late leaves {offset} ns");
        assert_eq!(assert_bounded(&stamped, start, offset, &what), late);
        assert_eq!(on.sender.counts(0).ticks_late, run.len() as u64, "{what}: every tick reported late");
        assert_eq!((on.sender.counts(0).late_runs, on.sender.counts(0).late_run_ns), (1, offset), "{what}: reported with the amount");
        assert_eq!(on.sender.counts(0).faults, 0, "{what}");
        assert_eq!(on.sender.status(0, host(48_000 + 30 * SPAN)), Status::Running, "{what}");
    }
}

/// A playing locate (to sixteenth 20 at frame 120000) with a negative Delay, after a start that
/// caught up. Song-style: the recovery picks a sixteenth whose lead fits after the Stop (a counted
/// gap), so its first tick is on time; unchanged by the rule. Pattern-style (ADR 0043 amendment
/// 2026-12-09 (2), item 3: this case asserted the restart that amendment replaces): nothing is sent
/// at the locate; the located crossing is already past when its record is observed, so the run's
/// constant lateness grows once there, and no compressed Clock follows; the receiver counts on from
/// its Start, in order.
#[test]
fn a_playing_locate_with_a_negative_delay_catches_up_by_the_same_bound() {
    for (song, delay_ms) in [(false, -50.0), (false, -500.0), (true, -50.0), (true, -500.0)] {
        let what = format!("song {song}, Delay {delay_ms} ms");
        let config = PortConfig { output_delay_ms: delay_ms, song_position: song, ..clocked() };
        // No spans here: the records promise none.
        let records = [rec(0, 0, AppliedKind::Start, 0, 48_000, 0), rec(1, 1, AppliedKind::Locate, 20 * SIXTEENTH, 120_000, 0)]
            .map(|e| AppliedEvent { span_frames: 0, ..e });
        let until = host(120_000) + 2_000_000_000;
        let (on, stamped) = play(config, &records, until);
        let (_off, plain) = play(PortConfig { clock: false, ..config }, &records, until);
        assert_eq!(transport(&stamped), transport(&plain), "{what}");
        let restart = stamped.iter().rposition(|(_, w)| matches!(w.message, Message::Start | Message::Continue)).unwrap();
        let run = ticks(&stamped, restart);
        let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
        if song {
            // SPP and Continue a lead before a reachable sixteenth: its first tick on time.
            let counted = receive(&wires[restart..]);
            assert_eq!(counted[0].0 % 6, 0, "{what}: the recovery starts on a sixteenth: {counted:?}");
            for pair in counted.windows(2) {
                assert_eq!(pair[1].0, pair[0].0 + 1, "{what}: counted in order");
            }
            assert!(run[0].0 <= run[0].1, "{what}: the recovery's first tick on time");
            assert!(on.sender.counts(0).gaps >= 1, "{what}");
        } else {
            assert_eq!(transport(&plain).iter().map(|t| t.0).collect::<Vec<_>>(), [Message::Start], "{what}: nothing at the locate");
            let counted = receive_pattern(&wires);
            for (n, &(q, _)) in counted.iter().enumerate() {
                assert_eq!(q, n as i64, "{what}: counted on, in order");
            }
            let located = host(120_000).saturating_add_signed((delay_ms * 1e6) as i64);
            // With a Delay beyond the record lead the old run has already sent its crossings up to the
            // located one's deadline when the locate is observed (the old progression ran on); the
            // located crossing of the continued run is the last tick of that deadline.
            let at = run.iter().rposition(|&(_, d)| d == located).expect("the located crossing");
            assert!(run[at].0 > run[at].1, "{what}: the located crossing goes late");
            assert_eq!(compressed(&run[at..]), 0, "{what}: no compressed Clock after the locate");
            let offset = run[at].0 - run[at].1;
            assert!(run[at..].iter().all(|&(sent, deadline)| sent - deadline == offset), "{what}: one constant lateness from the locate on");
            let runs = if delay_ms < -100.0 { 2 } else { 1 };
            assert_eq!(on.sender.counts(0).late_runs, runs, "{what}: the locate's growth counted (and the start's lateness at -500 ms)");
        }
        assert_eq!(on.sender.counts(0).faults, 0, "{what}");
        assert_eq!(on.sender.status(0, until), Status::Running, "{what}");
    }
}

/// Ruling 2 at a Stop: a run that kept a constant lateness (Delay -500 ms) hands over to idle clock
/// from its last tick as sent (ADR 0043 section 5: "the next idle tick follows one idle period
/// after it"): the first idle tick one period after it, then the idle grid on time;
/// no two ticks closer than half a period by send stamp, no compressed train after the Stop, and no
/// fault.
#[test]
fn a_stop_after_a_constant_lateness_hands_over_to_idle_clock_from_the_last_tick_sent() {
    let config = PortConfig { output_delay_ms: -500.0, ..clocked() };
    let records = [rec(0, 0, AppliedKind::Start, 0, 48_000, 0), AppliedEvent { epoch: 1, ..record(1, AppliedKind::Stop, 96_000, false, 144_000) }];
    let until = host(144_000) + 1_000_000_000;
    let mut rig = Rig::new(config);
    rig.sender.set_idle_tempo(120.0, H0);
    let mut stamped = Vec::new();
    let mut now = H0;
    for e in records.map(|e| AppliedEvent { span_frames: 0, ..e }) {
        let at = host(e.output_frame) - LATENCY;
        stamped.extend(run_stamped(&mut rig.sender, now, at));
        now = now.max(at);
        rig.feed(e, now);
    }
    stamped.extend(run_stamped(&mut rig.sender, now, until));
    assert_eq!(rig.sender.counts(0).faults, 0);
    assert_eq!(rig.sender.status(0, until), Status::Stopped);
    let stop = stamped.iter().position(|(_, w)| w.message == Message::Stop).unwrap();
    let start = stamped.iter().position(|(_, w)| w.message == Message::Start).unwrap();
    let running = ticks(&stamped[..stop], start);
    let idle = ticks(&stamped, stop);
    assert!(idle.len() >= 40, "idle clock goes on: {} ticks", idle.len());
    let last = running.last().unwrap().0;
    // One idle period after the last running tick as it was sent (its run's constant lateness
    // included): the idle grid is anchored in device frames (installment 2b), so the tick goes at the
    // first device frame at or after that instant (within one frame, 20 833 ns, and on a frame).
    let gap = (idle[0].0 - last) as f64;
    assert!((P120 - 1.0..=P120 + 20_834.0).contains(&gap), "the first idle tick a period after the last running one: {last} then {}", idle[0].0);
    assert!((0..1_000_000u64).any(|f| super::clock::at(f) == idle[0].0), "the first idle tick on a device frame: {}", idle[0].0);
    assert!(idle.iter().all(|&(sent, deadline)| sent == deadline), "idle ticks on their grid");
    let all = ticks(&stamped, start);
    for pair in all.windows(2) {
        assert!(((pair[1].0 - pair[0].0) as f64) >= P120 / 2.0, "sent at {} then {}", pair[0].0, pair[1].0);
    }
    // A perfect map: every tick but a compressed one goes at least a period after the one before.
    let short = all.windows(2).filter(|pair| ((pair[1].0 - pair[0].0) as f64) < P120 - 1.0).count();
    assert!(short <= 6, "{short} compressed ticks");
}
