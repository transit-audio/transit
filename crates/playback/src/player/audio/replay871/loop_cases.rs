//! A Record latch at a loop wrap (required before device clock adoption): a 24,000-sample loop
//! (48000..72000, half a second) plays and Record is punched so that the latch falls in the output
//! block before the one whose frames reach the loop end, in the block that contains the wrap, and
//! in the first block after it; and a punch whose press is presented at the loop end. The latch's
//! session sample tells the lap apart (before the wrap it lies near the loop end, after it near the
//! loop start); the transport publishes no lap count with the latch.
use super::placement_cases::{Placement, SETTLE, callback_at};
use super::synth::{DAW, MS, OPENED};
use super::witness;

/// Play is sent here, applied at the next render.
const PLAY: u64 = OPENED + 200 * MS;

/// A host time between output callbacks `k - 1` and `k`: a Record sent then applies at render `k`.
fn before_render(p: &Placement, k: u64) -> u64 {
    (p.o.callback(k - 1).0 + p.o.callback(k).0) / 2
}

/// A punch while a loop plays, applied at render `wrap_block + offset`, where `wrap_block` is the
/// render whose frames reach the loop end (Play applies at the first render after `PLAY`).
fn loop_punch(name: &'static str, note: &str, offset: i64, press_at_end: bool) {
    let mut p = Placement::new(name, note);
    let r0 = callback_at(&p.o, PLAY);
    let wrap_block = r0 + 24_000 / 1_024;
    let k = u64::try_from(i128::from(wrap_block) + i128::from(offset)).unwrap();
    p.record = before_render(&p, k);
    p.until = p.record + SETTLE;
    p.from = "punch";
    if press_at_end {
        // The host time presenting the output frame that reaches the loop end: its device time, the
        // callback's wake and the 2 ms presentation.
        let frame = r0 * 1_024 + 24_000;
        p.press = Some(p.o.device(frame) + p.o.wake + 2_000_000);
    }
    witness(&p.build(false, "", |s| s.at(PLAY, DAW, "daw.play from=48000 loop=48000..72000".to_string())));
}

#[test]
fn replay871_loop_latch_in_the_block_before_the_wrap() {
    loop_punch(
        "replay871_loop_latch_in_the_block_before_the_wrap",
        "loop 48000..72000; punch latched in the output block before the wrap's",
        -1,
        false,
    );
}

#[test]
fn replay871_loop_latch_in_the_block_with_the_wrap() {
    loop_punch(
        "replay871_loop_latch_in_the_block_with_the_wrap",
        "loop 48000..72000; punch latched in the output block that contains the wrap",
        0,
        false,
    );
}

#[test]
fn replay871_loop_latch_in_the_block_after_the_wrap() {
    loop_punch(
        "replay871_loop_latch_in_the_block_after_the_wrap",
        "loop 48000..72000; punch latched in the first output block after the wrap",
        1,
        false,
    );
}

#[test]
fn replay871_loop_press_at_the_loop_end() {
    loop_punch(
        "replay871_loop_press_at_the_loop_end",
        "loop 48000..72000; the press presented at the loop end; punch latched in the next block",
        1,
        true,
    );
}
