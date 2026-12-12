//! ADR 0066's known limits (b) and (f), measured: how a clock recovery after a large tempo step
//! under a negative Delay paces its clocks, and how long a transport byte (Stop, Start, Continue,
//! Song Position) of a jump waits behind the clocks the ended run still owes, with an on-time worker
//! and with one that sends every message late by just under the fault tolerance. The fixture of
//! `tests.rs`: 48 kHz, every record, time and outcome injected; the worker's sends stamped.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::at;
use super::*;

/// How far ahead of its presentation a record is observed (the record lead).
const LEAD_NS: u64 = 10_000_000;
/// Delay -100 ms.
const DELAY_MS: f64 = -100.0;
/// The tempo edit's frame B: old position 192 000 at 60 BPM (crossing 96), crossing-aligned.
const EDIT: u64 = 240_000;
/// The minimum spacing at 600 BPM (half its 4.1667 ms period), ns.
const H_600: f64 = 60e9 / (600.0 * 24.0) / 2.0;

fn map(bpm: f64) -> Arc<TempoMap> {
    Arc::new(TempoMap::new(bpm, 4, 4).unwrap())
}

/// Dispatch every scheduled deadline up to `until`, each send `late` ns after it was due (a worker
/// that wakes that late at every deadline), stamping each wire with its send time.
fn run_late(sender: &mut Sender, from: u64, until: u64, late: u64, out: &mut Vec<(u64, Wire)>) {
    let mut now = from;
    let mut passes = 0u32;
    while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
        now = now.max(due.saturating_add(late));
        sender.dispatch(now, &mut |w| {
            out.push((now, *w));
            Outcome::Sent
        });
        passes += 1;
        assert!(passes < 2_000_000, "dispatch did not settle");
    }
}

/// A jump during the 60 to 600 BPM recovery.
#[derive(Clone, Copy, Debug)]
enum Jump {
    Stop,
    Locate,
}

/// How the worker reads the jump's record.
#[derive(Clone, Copy, Debug)]
enum Read {
    /// One record lead before the jump's frame is presented, as the callback publishes it.
    OnTime,
    /// Together with the Tempo record, both at the jump's on-time read: a worker that stalled from
    /// before the Tempo record and read both records in one late pass (the Tempo record read late by
    /// the jump's distance from B).
    Together,
}

/// What one case measured: the wires with their send stamps, when the jump's record was read, and
/// the port's fault count.
struct Case {
    stamped: Vec<(u64, Wire)>,
    read: u64,
    /// How many wires had gone when the jump's record was fed.
    fed: usize,
    faults: u64,
}

/// Play from song zero (frame 48 000) at 60 BPM with Delay -100 ms; at frame [`EDIT`] the tempo
/// becomes 600 BPM (re-anchored to the same tick, read one lead ahead): crossings 96 to 98 went ahead
/// under the old map, and the run recovers at the minimum spacing (limit (b)). Then `jump` at `x`
/// frames after B, read as `read`; the worker sends every message `late` ns after it is due.
fn case(song: bool, clock: bool, jump: Jump, x: u64, read: Read, late: u64) -> Case {
    let config = PortConfig { transport: true, song_position: song, clock, idle_clock: false, output_delay_ms: DELAY_MS };
    let mut rig = Rig::new(config);
    rig.map = map(60.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let frame = EDIT + x;
    let jump_read = host(frame) - LEAD_NS;
    let tempo_read = match read {
        Read::OnTime => host(EDIT) - LEAD_NS,
        Read::Together => jump_read,
    };
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, tempo_read, late, &mut stamped);
    rig.map = map(600.0);
    rig.feed(record(1, AppliedKind::Tempo, 19_200, true, EDIT), tempo_read);
    run_late(&mut rig.sender, tempo_read, jump_read, late, &mut stamped);
    let e = match jump {
        Jump::Stop => record(2, AppliedKind::Stop, 19_200 + x as i64, false, frame),
        Jump::Locate => record(2, AppliedKind::Locate, 0, true, frame),
    };
    let fed = stamped.len();
    rig.feed(e, jump_read);
    run_late(&mut rig.sender, jump_read, jump_read + 2_000_000_000, late, &mut stamped);
    Case { stamped, read: jump_read, fed, faults: rig.sender.counts(0).faults }
}

/// One transport byte's wait: sent `wait` ns after the later of its deadline and the read of its
/// record, behind `owed` Clocks sent in that interval.
#[derive(Clone, Copy, Debug)]
struct Wait {
    message: Message,
    wait: u64,
    owed: usize,
}

/// Every transport byte sent after the jump's record was read, with its wait.
fn waits(c: &Case) -> Vec<Wait> {
    let mut out = Vec::new();
    for (i, (sent, w)) in c.stamped.iter().enumerate() {
        if w.message == Message::Clock || *sent < c.read {
            continue;
        }
        let from = w.deadline_ns.max(c.read);
        let owed = c.stamped[..i].iter().filter(|(t, x)| x.message == Message::Clock && *t >= from).count();
        out.push(Wait { message: w.message, wait: sent.saturating_sub(from), owed });
    }
    out
}

/// The receiver's count at the jump: the Clocks sent from the Start before the first transport byte
/// after the jump's record was read must be every crossing before the jump's frame, `x` frames
/// after B (crossings 0 to 95 at 60 BPM, then one every 200 frames at 600 BPM; a crossing on the
/// jump's frame belongs after it), or, when more had gone before the record was read (Delay -100
/// ms sends a crossing 100 ms before its frame, and the record arrives 10 ms ahead), those: a
/// Clock sent cannot be recalled, and none more follows. A regression that canceled owed Clocks
/// would send the byte with none to wait behind, and pass the wait bound (review of the limits,
/// the count assertion).
fn assert_count_at_the_jump(c: &Case, x: u64, what: &str) {
    let Some(byte) = c.stamped.iter().position(|(t, w)| *t >= c.read && w.message != Message::Clock) else { return };
    let start = c.stamped.iter().position(|(_, w)| w.message == Message::Start).unwrap();
    let clocks = |end: usize| c.stamped[start..end].iter().filter(|(_, w)| w.message == Message::Clock).count() as u64;
    let want = (96 + x.div_ceil(200)).max(clocks(c.fed.max(start)));
    assert_eq!(clocks(byte), want, "{what}: the receiver's count before {:?}", c.stamped[byte].1.message);
}

/// No Clock between a Stop and the Start or Continue that follows it.
fn assert_no_clock_inside_a_restart(c: &Case, what: &str) {
    let wires: Vec<Message> = c.stamped.iter().map(|(_, w)| w.message).collect();
    for (i, m) in wires.iter().enumerate() {
        if *m != Message::Stop {
            continue;
        }
        if let Some(j) = wires[i..].iter().position(|m| matches!(m, Message::Start | Message::Continue)) {
            assert!(wires[i..i + j].iter().all(|m| *m != Message::Clock), "{what}: a Clock between the Stop and the restart: {wires:?}");
        }
    }
}

/// The jump frames measured: B to B + 200 ms, every 2.5 ms (the recovery lasts about 81 ms).
fn jumps() -> impl Iterator<Item = u64> {
    (0..=80u64).map(|i| i * 120)
}

/// Limit (f), an on-time worker: in Pattern and Song modes, Clock on and off, a Stop or a playing
/// Locate (a Pattern locate whose device runs sends no byte: its clock is carried, or nothing)
/// Locate anywhere in or after the 60 to 600 BPM recovery, read on time or together with the Tempo
/// record. Every transport byte goes after the last owed Clock and at most its owed Clocks' count
/// times the minimum spacing (2.083 ms) after the later of its deadline and its record's read; with
/// Clock off it never waits; no Clock falls between a Stop and its restart; nothing faults.
/// Measured (printed): read on time no byte waits (the recovery has sent every owed clock by the
/// time a record due before its end is read); read together with the Tempo record (a worker that
/// stalled up to 200 ms and caught up), a Stop waits up to 83.33 ms behind 41 owed clocks (Song, a
/// Stop at B + 197.5 ms). Base failure: none (guard). Control: `owed_tick` returns `None` (a Stop
/// before the owed Clocks: the receiver's count falls short and Clocks follow the Stop).
#[test]
fn a_transport_byte_behind_owed_clocks_waits_at_most_their_count_times_the_minimum_spacing() {
    let mut worst = [(0u64, 0usize, String::new()), (0u64, 0usize, String::new())];
    for song in [true, false] {
        for clock in [true, false] {
            for jump in [Jump::Stop, Jump::Locate] {
                for read in [Read::OnTime, Read::Together] {
                    for x in jumps() {
                        let what = format!(
                            "{} Clock {clock} {jump:?} at B + {:.1} ms read {read:?}",
                            if song { "Song" } else { "Pattern" },
                            x as f64 / 48.0
                        );
                        let c = case(song, clock, jump, x, read, 0);
                        assert_eq!(c.faults, 0, "{what}: no fault");
                        assert_no_clock_inside_a_restart(&c, &what);
                        if clock {
                            assert_count_at_the_jump(&c, x, &what);
                        }
                        let w = waits(&c);
                        // A Pattern locate with Clock on carries the clock and sends no byte.
                        assert!(!w.is_empty() || (!song && matches!(jump, Jump::Locate)), "{what}: a transport byte");
                        for b in &w {
                            if !clock {
                                assert_eq!(b.wait, 0, "{what}: with Clock off {:?} waits {} ns", b.message, b.wait);
                            }
                            let bound = b.owed as f64 * H_600 + 1_000.0;
                            assert!(b.wait as f64 <= bound, "{what}: {:?} waits {} ns behind {} owed Clocks", b.message, b.wait, b.owed);
                            let worst = &mut worst[usize::from(matches!(read, Read::Together))];
                            if b.wait > worst.0 {
                                *worst = (b.wait, b.owed, format!("{what}: {:?}", b.message));
                            }
                        }
                    }
                }
            }
        }
    }
    for (read, w) in ["on time", "together with the Tempo record"].iter().zip(&worst) {
        eprintln!("limit (f), on-time worker, records read {read}: worst wait {:.2} ms behind {} owed clocks ({})", w.0 as f64 / 1e6, w.1, w.2);
    }
}

/// Limit (f) with a late worker: every message sent `late` ns after it was due, for `late` of 1, 2,
/// 3 and 4 ms (the tolerance at 600 BPM is 4.167 ms; a held Clock's lateness adds its hold to the
/// worker's). Later recovery deadlines follow the actual sends, so the lateness adds up along the
/// owed Clocks (the judge's point on the record's bound): each byte's wait is at most its owed
/// Clocks' count times the minimum spacing plus the lateness, per Clock and once more for the byte.
/// No Clock ever falls between a Stop and its restart. Faults counted per lateness, not asserted
/// above 2 ms (printed: the measurement the record states). Measured: 1 ms late, no fault, worst
/// wait 124.33 ms behind 41 clocks; 2 ms, no fault, 165.33 ms. At 3 and 4 ms (more than half the
/// 4.167 ms period) the worker cannot keep the 600 BPM grid: each held tick goes half a period
/// plus the lateness after the last, so an ordinary run (the carried run of a Pattern playing
/// Locate) faults on lateness within a few ticks, and a recovery faults once its lag has grown at
/// six crossings in a row (`clock_held.rs`).
#[test]
fn a_transport_byte_behind_owed_clocks_with_a_late_worker_waits_count_times_spacing_plus_lateness() {
    for late_ms in [1u64, 2, 3, 4] {
        let late = late_ms * 1_000_000;
        let mut worst = (0u64, 0usize, String::new());
        let (mut cases, mut faulted) = (0usize, Vec::new());
        for song in [true, false] {
            for jump in [Jump::Stop, Jump::Locate] {
                for read in [Read::OnTime, Read::Together] {
                    for x in jumps() {
                        let what = format!(
                            "{} {jump:?} at B + {:.1} ms read {read:?}, {late_ms} ms late",
                            if song { "Song" } else { "Pattern" },
                            x as f64 / 48.0
                        );
                        let c = case(song, true, jump, x, read, late);
                        cases += 1;
                        assert_no_clock_inside_a_restart(&c, &what);
                        if c.faults > 0 {
                            faulted.push(what);
                            continue;
                        }
                        assert_count_at_the_jump(&c, x, &what);
                        for b in waits(&c) {
                            let bound = b.owed as f64 * (H_600 + late as f64) + late as f64 + 1_000.0;
                            assert!(b.wait as f64 <= bound, "{what}: {:?} waits {} ns behind {} owed Clocks", b.message, b.wait, b.owed);
                            if b.wait > worst.0 {
                                worst = (b.wait, b.owed, format!("{what}: {:?}", b.message));
                            }
                        }
                    }
                }
            }
        }
        eprintln!(
            "limit (f), worker {late_ms} ms late at every send: {} of {cases} cases faulted (first: {:?}); worst wait {:.2} ms behind {} owed clocks ({})",
            faulted.len(),
            faulted.first(),
            worst.0 as f64 / 1e6,
            worst.1,
            worst.2
        );
        if late_ms <= 2 {
            assert!(faulted.is_empty(), "{late_ms} ms late: {faulted:?}");
        }
    }
}

/// The send times of the running Clocks the receiver counts after its Start: `(crossing, sent at)`.
fn clock_sends(stamped: &[(u64, Wire)]) -> Vec<(i64, u64)> {
    let (mut n, mut running, mut out) = (-1i64, false, Vec::new());
    for (t, w) in stamped {
        match w.message {
            Message::Start => (running, n) = (true, -1),
            Message::Clock if running => {
                n += 1;
                out.push((n, *t));
            }
            _ => {}
        }
    }
    out
}

/// Limit (b) pinned (the judge's point: the 60 to 600 BPM test checks the early gaps and the tail,
/// not the train's length): with an on-time worker and no jump, the clocks after the Tempo record go
/// 2.083 ms apart from crossing 99 (sent at once when the record is read) to crossing 136, 38
/// compressed clocks over 77.08 ms, and crossing 137 ends the recovery on its grid deadline
/// after the record was read (80.83 ms); from it, one every 4.167 ms. Base failure: none (guard). Control: the
/// recovery deadline ignores the actual send (`spacing` taken as 0 in `clamped`): the train bunches.
#[test]
fn the_60_to_600_bpm_recovery_sends_38_clocks_at_the_minimum_spacing_and_ends_81_ms_after_the_record() {
    let mut rig = Rig::new(PortConfig { output_delay_ms: DELAY_MS, ..super::clock::clocked() });
    rig.map = map(60.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let read = host(EDIT) - LEAD_NS;
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, read, 0, &mut stamped);
    rig.map = map(600.0);
    rig.feed(record(1, AppliedKind::Tempo, 19_200, true, EDIT), read);
    run_late(&mut rig.sender, read, read + 1_000_000_000, 0, &mut stamped);
    assert_eq!(rig.sender.counts(0).faults, 0);
    let s = clock_sends(&stamped);
    let sent = |k: i64| s.iter().find(|c| c.0 == k).unwrap().1;
    assert_eq!(sent(99), read, "crossing 99 sent when the record is read");
    let compressed: Vec<i64> = (100..200).filter(|&k| (sent(k) - sent(k - 1)) as f64 <= H_600 + 1.0).collect();
    let train = (sent(136) - sent(99)) as f64 / 1e6;
    let end = (sent(137) - read) as f64 / 1e6;
    eprintln!(
        "limit (b): {} compressed clocks after crossing 99 (99 to 136), train {train:.2} ms, recovery ends {end:.2} ms after the read",
        compressed.len()
    );
    assert_eq!(compressed, (100..=136).collect::<Vec<_>>(), "crossings 100 to 136 each the minimum spacing after the one before");
    assert!((train - 37.0 * H_600 / 1e6).abs() < 0.01, "the train lasts {train} ms");
    // Crossing 137 on its grid deadline: crossing k of the 600 BPM run presented 200 (k - 96)
    // frames after B, sent 100 ms ahead.
    let grid = |k: i64| at(EDIT + 200 * (k - 96) as u64) - 100_000_000;
    assert!(sent(137).abs_diff(grid(137)) <= 1, "crossing 137 ends the recovery on its grid deadline");
    assert!((end - 80.83).abs() < 0.01, "the recovery ends {end} ms after the read");
    for k in 138..160 {
        assert!(sent(k).abs_diff(grid(k)) <= 1, "crossing {k} on its grid");
    }
}

/// Limit (b) across a slowdown read late, 600 to 60 BPM, the Tempo record read 20 ms after its
/// frame was presented: the 600 BPM clocks the worker sent before reading it belong later on the 60
/// BPM grid, so the run is AHEAD of its grid and the upper clamp (twice the larger period, 83.3 ms)
/// times the next clocks (the test asserts that clamp; the lower bound across a slowdown, half the
/// NEW period, is pinned in `clock_transition.rs`). Measured (printed): 83.33 ms gaps until the
/// grid is reached. Base failure: none (guard of the upper clamp).
#[test]
fn across_a_slowdown_read_late_the_clocks_already_sent_are_ahead_and_the_upper_clamp_times_the_next() {
    let mut rig = Rig::new(PortConfig { output_delay_ms: 0.0, ..super::clock::clocked() });
    rig.map = map(600.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    // B: old position 192 000 at 600 BPM (crossing 960), frame 240 000; read 20 ms late.
    let read = host(EDIT) + 20_000_000;
    let mut stamped = Vec::new();
    run_late(&mut rig.sender, H0, read, 0, &mut stamped);
    rig.map = map(60.0);
    rig.feed(record(1, AppliedKind::Tempo, 1_920_000, true, EDIT), read);
    run_late(&mut rig.sender, read, read + 3_000_000_000, 0, &mut stamped);
    assert_eq!(rig.sender.counts(0).faults, 0);
    let s = clock_sends(&stamped);
    let first_after = s.iter().position(|c| c.1 >= read).unwrap();
    let gaps: Vec<f64> = s[first_after - 1..first_after + 3].windows(2).map(|w| (w[1].1 - w[0].1) as f64 / 1e6).collect();
    eprintln!("limit (b) across 600 to 60 BPM read 20 ms late: gaps after the last 600 BPM clock {gaps:?} ms");
    assert!(gaps.iter().all(|g| (g - 83.333).abs() < 0.01), "ahead of its grid: twice the new period: {gaps:?}");
}
