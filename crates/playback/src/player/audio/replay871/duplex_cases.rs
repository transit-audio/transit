//! The single duplex interface, the commonest rig: one driver callback delivers the capture block
//! and asks for the render block, both streams 1024 frames at 48 kHz on one cadence, valid stamps on
//! both, so the latch has a fitted output map AND the duplex input frame (and, with a monitor
//! reader, the strip's read frame).
use super::placement_cases::{DEADLINE, Placement, callback_at};
use super::synth::Mod;
use super::witness;

fn duplex(name: &'static str, note: &str) -> Placement {
    let mut p = Placement::bare(name, note);
    p.s.note("o and i: one duplex driver at 48 kHz, 1024-frame blocks, one callback per block: capture delivered, then render");
    p.s.note("o: presentation 2 ms after the callback; i: capture of a block's first frame stamped; workers every 20 ms (o) and 10 ms (i)");
    p.o.frames = 1_024;
    p.o.after_block = true;
    p.shared = true;
    p.duplex = true;
    p
}

/// A duplex interface with valid stamps on both streams and a fitted output map: the latch's basis
/// carries the duplex input frame beside `T`; the observed placement wins over the ordinal.
#[test]
fn replay871_duplex_shared_callback_valid_stamps() {
    let p = duplex("replay871_duplex_shared_callback_valid_stamps", "a duplex interface, valid stamps, a fitted output map");
    witness(&p.build(false, "", |_| {}));
}

/// The same with the monitor reader publishing the frame it reads next, so the latch carries the
/// strip's read frame and the latch round trip (ADR 0073, amendment 2026-12-16: the placed input
/// frame less the strip's read frame) is a real, exact figure.
#[test]
fn replay871_duplex_with_monitor_reader_round_trip() {
    let mut p = duplex("replay871_duplex_with_monitor_reader_round_trip", "a duplex interface with the monitor reader's position published");
    p.read_progress = true;
    witness(&p.build(false, "", |_| {}));
}

/// The duplex interface with undeclared invalid input stamps at the latch (four callbacks from the
/// one before Record): the observed decision has no basis there, and the placement takes the duplex ordinal while
/// the output map is valid.
#[test]
fn replay871_duplex_invalid_input_at_the_latch() {
    let mut p = duplex(
        "replay871_duplex_invalid_input_at_the_latch",
        "a duplex interface; four input callbacks from the one before Record Invalid without a declaration",
    );
    p.read_progress = true;
    let k = callback_at(&p.i, p.record) - 1;
    p.i.mods = (k..k + 4).map(|k| (k, Mod::Invalid { zero: false, disc: false })).collect();
    p.until = p.record + DEADLINE;
    witness(&p.build(false, "", |_| {}));
}
