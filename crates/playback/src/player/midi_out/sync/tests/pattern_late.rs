//! A Pattern start from stopped whose bar line is too close for the preparation lead (ADR 0043
//! amendment 2026-12-09 (2), item 4: "When the bar line is too close for the lead ... the Start goes
//! at once, in order and late, and its run catches up, so step 1 stays on that bar line"): the
//! bar line's own crossing is the device's step 1, so it is the first Clock AFTER the Start, never
//! a Clock of the running clock the device waited with, sent before it. Found by the app's record
//! sweep test, whose Record start landed on a block presented exactly when the output worker read
//! it. The fixture of `tests.rs` (48 kHz, 120 BPM, every record, time and outcome injected).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::run_stamped;
use super::*;

/// Play from song zero (bar 1's line) presented at frame `frame`, the Start record read `read`
/// ns relative to that presentation; Pattern mode, Clock on, Idle clock off. The wires sent with
/// their send times, for half a second.
fn late_on_its_bar_line(frame: u64, read: i64) -> Vec<(u64, Wire)> {
    let mut rig = Rig::new(PortConfig { song_position: false, ..clocked() });
    let now = at(frame).saturating_add_signed(read);
    rig.feed(record(0, AppliedKind::Start, 0, true, frame), now);
    run_stamped(&mut rig.sender, now, now + 500_000_000)
}

/// Read anywhere from a whole lead before its bar line's presentation (on time) to one 512-frame
/// block after it (the device-free rig's latest read), the Start goes first and the first Clock
/// after it is the bar line's crossing (its deadline the bar line's presentation), at least the
/// minimum preparation lead after the Start; no Clock goes before the Start. Base failure: a read
/// at the bar line's presentation, or after it, sends the bar line's crossing BEFORE the Start (the
/// waiting clock's crossing within its slack of the Start's deadline), so the device counts the
/// next crossing as step 1, a tick late. Control: the fix reverted.
#[test]
fn a_pattern_start_too_close_to_its_bar_line_sends_start_before_the_bar_lines_first_clock() {
    let lead = LEAD as i64;
    for frame in [3_072u64, 2_559, 48_000] {
        for read in [-lead, -lead / 2, -1_000_000, -1, 0, 1, 1_000_000, 10_666_667] {
            let what = format!("bar line at frame {frame}, Start record read {:.3} ms from its presentation", read as f64 / 1e6);
            let wires = late_on_its_bar_line(frame, read);
            let start = wires.iter().position(|(_, w)| w.message == Message::Start).unwrap_or_else(|| panic!("{what}: a Start: {wires:?}"));
            assert!(wires[..start].iter().all(|(_, w)| w.message != Message::Clock), "{what}: no Clock before the Start: {:?}", &wires[..=start]);
            let (clock_sent, clock) = wires[start..].iter().find(|(_, w)| w.message == Message::Clock).unwrap();
            assert_eq!(clock.deadline_ns, at(frame), "{what}: the first Clock is the bar line's crossing");
            assert!(*clock_sent >= wires[start].0 + 5_000_000, "{what}: the first Clock a preparation lead after the Start");
        }
    }
}
