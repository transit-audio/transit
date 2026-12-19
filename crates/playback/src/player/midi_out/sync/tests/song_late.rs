//! The sibling check of the Pattern late-start fix (review of the sweep fix, item 7): a Song-mode
//! start from stopped sent "at once, late" (its lead no longer fits when its record is read) never
//! has a Clock on the wrong side of its transport bytes: from song zero, Start first and the start
//! position's crossing as the first Clock after it; from a later sixteenth, Song Position then
//! Continue, nothing between, and the sixteenth's crossing as the first Clock after the Continue;
//! in both, crossings k to k + 3 after the start byte, none skipped, none before it. The fixture
//! of `tests.rs` (48 kHz, 120 BPM; Idle clock off).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::run_stamped;
use super::*;

/// Play from `position` presented at frame `frame`, the record read `read` ns from that
/// presentation, on a Song port with Clock on. The wires sent, for half a second.
fn song_start(position: i64, frame: u64, read: i64) -> Vec<(u64, Wire)> {
    let mut rig = Rig::new(clocked());
    let now = at(frame).saturating_add_signed(read);
    rig.feed(record(0, AppliedKind::Start, position, true, frame), now);
    run_stamped(&mut rig.sender, now, now + 500_000_000)
}

/// Read anywhere from a lead early to 50 ms late, from song zero and from sixteenth 4 (sample
/// 24 000): the start byte (Start, or Continue after its Song Position) goes before every Clock,
/// and the Clocks after it are the start position's crossing and the next three. Base: holds (a
/// guard: Song starts take no waiting clock, so no crossing can be moved before their byte).
#[test]
fn a_song_start_sent_late_has_no_clock_before_its_start_byte() {
    let lead = LEAD as i64;
    for (position, byte) in [(0i64, Message::Start), (4 * SIXTEENTH, Message::Continue)] {
        for read in [-lead, -lead / 2, -1_000_000, -1, 0, 1, 1_000_000, 10_666_667, 50_000_000] {
            let frame = 48_000;
            let what = format!("from {position}, read {:.3} ms from its presentation", read as f64 / 1e6);
            let wires = song_start(position, frame, read);
            let i = wires.iter().position(|(_, w)| w.message == byte).unwrap_or_else(|| panic!("{what}: a {byte:?}: {wires:?}"));
            assert!(wires[..i].iter().all(|(_, w)| w.message != Message::Clock), "{what}: no Clock before the {byte:?}: {:?}", &wires[..=i]);
            if byte == Message::Continue {
                assert_eq!(wires[i - 1].1.message, Message::SongPosition(4), "{what}: Song Position just before the Continue");
            }
            let after: Vec<u64> = wires[i..].iter().filter(|(_, w)| w.message == Message::Clock).map(|(_, w)| w.deadline_ns).take(4).collect();
            assert_eq!(after, (0..4).map(|j| at(frame + 1_000 * j)).collect::<Vec<_>>(), "{what}: the start position's crossing and the next three");
        }
    }
}
