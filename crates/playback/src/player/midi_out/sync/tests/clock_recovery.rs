//! ADR 0066 section 6 (revisions 8 to 10): the clock recovery after a Tempo record, measured on
//! the sends. The judge's 120 to 250 BPM case and its extended case (a second rise to 600 BPM inside
//! the recovery), and a stalled worker inside the recovery and on its grid. The fixture of
//! `tests.rs`: 48 kHz, every record, time and outcome injected; a stall is a dispatch held past its
//! deadline.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::receive;
use super::*;

/// The judge's record lead (17 ms).
const LEAD_NS: u64 = 17_000_000;
/// The boundary B: old position 96 000 at 120 BPM (crossing 96), output frame 144 000.
const EDIT: u64 = 144_000;
/// B's position under 250 BPM: 96 000 x 120 / 250, crossing 96 again.
const MOVED: i64 = 46_080;

fn delayed(ms: f64) -> PortConfig {
    PortConfig { output_delay_ms: ms, ..clocked() }
}

/// 250 BPM, rising to 600 BPM at tick 4001 (B's tick 3840 plus 161) when `rise`.
fn new_map(rise: bool) -> Arc<TempoMap> {
    let mut m = TempoMap::new(250.0, 4, 4).unwrap();
    if rise {
        m.set_tempo(3_840 + 161, 600.0).unwrap();
    }
    Arc::new(m)
}

/// Like `run_stamped`, but the first dispatch due after host time `stall_after` is held `stall` ns
/// past its deadline (a worker stalled there); `stall` 0 holds nothing.
fn run_stalled(sender: &mut Sender, from: u64, until: u64, stall_after: u64, stall: u64) -> Vec<(u64, Wire)> {
    let mut out = Vec::new();
    let (mut now, mut stalled, mut passes) = (from, stall == 0, 0u32);
    while let Some(due) = sender.next_deadline().filter(|&d| d <= until) {
        let due = if !stalled && due > stall_after {
            stalled = true;
            due + stall
        } else {
            due
        };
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

/// The judge's case at Delay -100 ms with the 17 ms lead: play from song zero at frame 48 000 at
/// 120 BPM; at B the tempo becomes 250 BPM (with the rise when `rise`), the Tempo record read one
/// lead ahead of B. Returns the rig and every wire with its send time.
fn judge_case(rise: bool, stall_after: u64, stall: u64) -> (Rig, Vec<(u64, Wire)>) {
    let mut rig = Rig::new(delayed(-100.0));
    rig.map = Arc::new(TempoMap::new(120.0, 4, 4).unwrap());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let observed = host(EDIT) - LEAD_NS;
    let mut stamped = run_stalled(&mut rig.sender, H0, observed, u64::MAX, 0);
    rig.map = new_map(rise);
    rig.feed(record(1, AppliedKind::Tempo, MOVED, true, EDIT), observed);
    stamped.extend(run_stalled(&mut rig.sender, observed, observed + 2_000_000_000, stall_after, stall));
    (rig, stamped)
}

/// Each running Clock's crossing number and its send time in ms after B's wire time (B presented
/// less the 100 ms Delay), and the count checked: every Clock once, in order.
fn sends(stamped: &[(u64, Wire)]) -> Vec<(i64, f64)> {
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    for (n, &(k, _)) in receive(&wires).iter().enumerate() {
        assert_eq!(k, n as i64, "every Clock once, in order");
    }
    let b = at(EDIT) as f64 - 100e6;
    let (mut n, mut running, mut out) = (-1i64, false, Vec::new());
    for (t, w) in stamped {
        match w.message {
            Message::Start => (running, n) = (true, -1),
            Message::Clock if running => {
                n += 1;
                out.push((n, (*t as f64 - b) / 1e6));
            }
            _ => {}
        }
    }
    out
}

fn send(sends: &[(i64, f64)], k: i64) -> f64 {
    sends.iter().find(|s| s.0 == k).unwrap_or_else(|| panic!("crossing {k} sent")).1
}

/// Revision 9, the judge's case (120 to 250 BPM, Delay -100 ms, 17 ms lead; the record's crossing
/// k is crossing 96 + k here, and its time T after B is T + 100 ms after B's wire time). Crossing 3
/// went at B - 37.5 ms; crossing 4 goes when the record is read, B - 17 ms (43 ms behind its grid),
/// then every 5 ms: crossing 10 at B + 13 ms raises no fault (revision 7 faulted there), crossing 12
/// at B + 23 ms, and crossing 13 at its grid deadline B + 30 ms ends the recovery; then one every
/// 10 ms on the beat. Base: holds (a regression guard for the recovery the first pass built).
/// Control: `send_tick`'s lateness measured from the grid deadline during a recovery (the
/// mandated deadline ignored), which faults at crossing 10.
#[test]
fn a_recovery_ends_on_the_sends_not_the_deadlines() {
    let (rig, stamped) = judge_case(false, u64::MAX, 0);
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault in the recovery");
    let s = sends(&stamped);
    for (k, ms) in [(99, 62.5), (100, 83.0), (106, 113.0), (108, 123.0), (109, 130.0), (110, 140.0), (111, 150.0)] {
        let got = send(&s, k);
        assert!((got - ms).abs() < 0.03, "crossing {k} sent {got} ms after B's wire time, not {ms}");
    }
    for k in 101..=108 {
        let gap = send(&s, k) - send(&s, k - 1);
        assert!((gap - 5.0).abs() < 0.03, "crossing {k} {gap} ms after the one before, not 5");
    }
}

/// Revision 9, the judge's extended case: the same with the tempo rising to 600 BPM at tick 161
/// after B. Crossing 4 goes at B - 17 ms and each later one 2.08 ms after the one before: crossing
/// 21 at B + 18.4 ms, 7.4 ms after its grid deadline but on its recovery deadline, no fault
/// (revision 8's count guard faulted here); crossing 25's grid deadline, B + 27.65 ms, is its
/// mandated deadline (its recovery deadline B + 26.75 ms is earlier), and sending it there ends the
/// recovery; then one every 4.17 ms. Base: holds (guard). Control: as above.
#[test]
fn a_recovery_through_a_second_tempo_rise_keeps_its_pace_without_a_fault() {
    let (rig, stamped) = judge_case(true, u64::MAX, 0);
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault in the recovery");
    let s = sends(&stamped);
    let h = 60_000.0 / (600.0 * 24.0) / 2.0;
    for j in 0..=20 {
        let (k, ms) = (100 + j, 83.0 + h * j as f64);
        let got = send(&s, k);
        assert!((got - ms).abs() < 0.03, "crossing {k} sent {got} ms after B's wire time, not {ms}");
    }
    assert!((send(&s, 117) - 118.42).abs() < 0.03, "crossing 21 on its recovery deadline");
    assert!((send(&s, 121) - 127.65).abs() < 0.03, "crossing 25 on its grid deadline: {}", send(&s, 121));
    for k in 122..140 {
        let gap = send(&s, k) - send(&s, k - 1);
        assert!((gap - 2.0 * h).abs() < 0.03, "crossing {k} on the 600 BPM grid: {gap} ms after the one before");
    }
}

/// Revision 10: a worker held inside the recovery is measured against each crossing's mandated
/// deadline. Held 20 ms before crossing 15 of the extended case (mandated deadline B + 5.9 ms, its
/// recovery deadline), that crossing goes 20 ms late, more than its 4.17 ms period, and the port
/// faults as today; held 3 ms it goes 3 ms late, does not fault, and the next crossing keeps the
/// pace from its actual send; and crossing 25, sent 3.5 ms after its grid deadline (its mandated
/// deadline), raises no fault and still ends the recovery. Base: holds (guard). Controls: the
/// lateness of a crossing in recovery never counted (the 20 ms stall does not fault); lateness
/// measured from the recovery deadline alone (the crossing 25 stall faults).
#[test]
fn a_stalled_worker_in_recovery_faults_against_its_mandated_deadline() {
    let b = at(EDIT) - 100_000_000;
    // Crossing 14 goes at B + 3.83 ms, crossing 15 is due at B + 5.92 ms.
    let before_15 = b + 104_900_000;
    let (rig, _) = judge_case(true, before_15, 20_000_000);
    assert!(rig.sender.counts(0).faults >= 1, "a 20 ms stall faults the port");
    let (rig, stamped) = judge_case(true, before_15, 3_000_000);
    assert_eq!(rig.sender.counts(0).faults, 0, "a 3 ms stall does not");
    let s = sends(&stamped);
    assert!((send(&s, 111) - 108.92).abs() < 0.03, "crossing 15 sent 3 ms late: {}", send(&s, 111));
    let gap = send(&s, 112) - send(&s, 111);
    assert!((gap - 2.083).abs() < 0.03, "crossing 16 keeps the pace from the actual send: {gap} ms");
    // Crossing 24 goes at B + 24.67 ms, crossing 25 is due at B + 27.65 ms.
    let (rig, stamped) = judge_case(true, b + 126_000_000, 3_500_000);
    assert_eq!(rig.sender.counts(0).faults, 0, "crossing 25 sent 3.5 ms late does not fault");
    let s = sends(&stamped);
    assert!((send(&s, 121) - 131.15).abs() < 0.03, "crossing 25 sent at {}", send(&s, 121));
    // The recovery ended there: from the next crossings on, each goes on its grid deadline once the
    // actual-send hold allows (B + 31.82 ms and every 4.17 ms after).
    for k in 124..140 {
        let grid = 127.65 + (k - 121) as f64 * 4.1667;
        assert!((send(&s, k) - grid).abs() < 0.03, "crossing {k} on its grid: {} against {grid}", send(&s, k));
    }
}

/// Section 6: a run on its grid (no recovery: the judge's case after its recovery ended at
/// crossing 13) still faults on lateness as today: a worker held 15 ms before crossing 20 (period
/// 10 ms) faults the port; held 5 ms it does not. Base: holds (guard). Control: lateness never
/// counted after a Tempo record (the recovery flag left set).
#[test]
fn a_stalled_worker_on_its_grid_still_faults_on_lateness() {
    let b = at(EDIT) - 100_000_000;
    // Crossing 19 goes at B + 90 ms, crossing 20 at B + 100 ms, both on the grid.
    let before_20 = b + 195_000_000;
    let (rig, _) = judge_case(false, before_20, 15_000_000);
    assert!(rig.sender.counts(0).faults >= 1, "a 15 ms stall on the grid faults the port");
    let (rig, stamped) = judge_case(false, before_20, 5_000_000);
    assert_eq!(rig.sender.counts(0).faults, 0, "a 5 ms stall does not");
    assert!((send(&sends(&stamped), 116) - 205.0).abs() < 0.03, "crossing 20 sent 5 ms late");
}
