//! ADR 0066 section 6, "A jump never cancels clocks of a played span": a Start, Locate, Wrap or
//! Stop record ends every run at its frame, whether or not the run has sent a tick; the ended run's
//! bridge clocks and its own crossings before the record's frame are sent first, and the record's
//! Stop waits behind them. Only a run whose transport start is unsent is canceled whole, and a
//! bridge it carries (clocks of the span before it) is kept. On a Song Position port with Clock on
//! and a positive Delay, so the runs stay queued. The fixture of `tests.rs`: 48 kHz, 120 BPM,
//! every record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::clocked;
use super::clock_bridge::{Play, bases, delayed};
use super::clock_review::receive;
use super::*;

/// The run limit's straight case at Delay +200 ms (as in `clock_bridge.rs`): six Basis runs
/// (crossings 49 to 54), a Tempo run at 240 BPM from crossing 55 dropped by a Basis record at
/// 240 BPM (frame 104 400), whose run R8 carries a bridge of four clocks (frames 102 800 to
/// 104 000) and then its own crossings from 59 (every 500 frames from 104 800). Dispatched until
/// R6's last crossing went (frame 102 000, due at frame 111 600 with the Delay) and R8 was
/// promoted: the current run is R8, which has sent nothing, its first bridge clock due at frame
/// 112 400.
fn unsent_carrier() -> Play {
    let mut play = Play::new(delayed(clocked(), 200.0), None);
    play.run_to(host(96_000));
    bases(&mut play, 1, 6, None);
    play.rig.map = Arc::new(TempoMap::new(240.0, 4, 4).unwrap());
    play.feed(record(7, AppliedKind::Tempo, 27_300, true, 102_600));
    play.feed(record(8, AppliedKind::Basis, 29_100, true, 104_400));
    play
}

/// The clocks the receiver counts before the first Stop sent, and that Stop's index.
fn counted_before_stop(play: &Play) -> (usize, usize) {
    let stop = play.wires.iter().position(|w| w.message == Message::Stop).unwrap_or_else(|| panic!("a Stop: {:?}", sent(&play.wires)));
    (receive(&play.wires[..stop]).len(), stop)
}

/// The judge's case (revision 8): an unsent carrier owes four bridge clocks, and a playing Locate
/// is read before the first of them is due. Its run is ended at the Locate's frame, not superseded:
/// the four bridge clocks and its own crossings 59 to 73 (before the Locate's frame 112 200,
/// position 36 900 under 240 BPM) go at their deadlines, then the Stop and the locate's own
/// sequence. The receiver counts crossings 0 to 73 before the Stop (expected on the base: 55, the
/// carrier canceled whole; negative control: the `(jump && !front.started)` cancel restored in
/// `clock_record`, or the unstarted-front clear restored in `clock_begin`).
#[test]
fn a_locate_superseding_an_unstarted_run_sends_its_bridge_and_own_crossings_first() {
    let mut play = unsent_carrier();
    play.feed(record(9, AppliedKind::Locate, 4 * SIXTEENTH, true, 112_200));
    play.run_to(host(112_200) + 1_000_000_000);
    assert_eq!(play.rig.sender.counts(0).faults, 0, "no fault");
    let (counted, stop) = counted_before_stop(&play);
    assert_eq!(counted, 74, "crossings 0 to 73 before the Stop: {:?}", sent(&play.wires));
    assert_eq!(play.wires[stop].deadline_ns, host(112_200) + 200_000_000, "the Stop at the Locate's boundary");
    let resume = play.wires[stop..].iter().position(|w| w.message == Message::Continue).expect("the locate's sequence follows") + stop;
    assert!(play.wires[stop..resume].iter().all(|w| w.message != Message::Clock), "no Clock between the Stop and the Continue");
}

/// The same carrier ended by a Stop record: its bridge clocks and own crossings before the Stop's
/// frame go first, the Stop after them (expected on the base: 70, the bridge's four clocks lost at
/// the run limit; negative control: `clock_record` cancels a current run that has sent nothing at a
/// stop as well).
#[test]
fn a_stop_superseding_an_unstarted_run_sends_its_owed_clocks_before_the_stop() {
    let mut play = unsent_carrier();
    play.feed(record(9, AppliedKind::Stop, 36_900, false, 112_200));
    play.run_to(host(112_200) + 1_000_000_000);
    assert_eq!(play.rig.sender.counts(0).faults, 0, "no fault");
    let (counted, stop) = counted_before_stop(&play);
    assert_eq!(counted, 74, "crossings 0 to 73 before the Stop: {:?}", sent(&play.wires));
    assert!(play.wires[stop + 1..].iter().all(|w| w.message == Message::Clock), "nothing but idle clock after the Stop");
}

/// A run whose transport start is unsent is still canceled whole, but not the bridge it carries:
/// the playing Locate of `clock_bridge.rs`'s locate case (its run carries the four clocks of the
/// dropped run C) is followed, before its Continue and before any bridge clock went, by a Stop
/// record. The Locate's start is canceled (no Continue), and the four bridge clocks still go before
/// the Locate's Stop: the receiver counts crossings 0 to 58 (expected on the base: 55; negative
/// control: `Run::into_bridge` returns `None`).
#[test]
fn an_unsent_start_canceled_keeps_the_bridge_it_carries() {
    let mut play = Play::new(delayed(clocked(), 300.0), None);
    play.run_to(host(96_000));
    bases(&mut play, 1, 6, None);
    play.feed(record(7, AppliedKind::Basis, 54_600, true, 102_600));
    play.feed(record(8, AppliedKind::Locate, 4 * SIXTEENTH, true, 106_800));
    play.feed(record(9, AppliedKind::Stop, 4 * SIXTEENTH + 600, false, 107_400));
    play.run_to(host(107_400) + 1_000_000_000);
    assert_eq!(play.rig.sender.counts(0).faults, 0, "no fault");
    let (counted, stop) = counted_before_stop(&play);
    assert_eq!(counted, 59, "crossings 0 to 58 before the Stop: {:?}", sent(&play.wires));
    assert_eq!(play.wires.iter().filter(|w| w.message == Message::Stop).count(), 1, "one Stop");
    assert!(play.wires.iter().all(|w| !matches!(w.message, Message::Continue | Message::SongPosition(_))), "the canceled start sends nothing");
    assert!(play.wires[stop + 1..].iter().all(|w| w.message == Message::Clock), "nothing but idle clock after the Stop");
}
