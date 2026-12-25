//! A bank select or program on the channel of a hardware track that just became heard, while that track's
//! state is still being read from the session (#888): no program leaves for a bank that is not in force.
//! It waits for the restored bank, late, and nothing beside it does.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_rule_tests::long_history;
use super::unmute_tests::*;
use super::*;
use crate::player::midi_out::Destination;
use transit_midi::{CtrlEvent, CtrlKind, Sequence};
use transit_model::{MidiOutChannel, TrackId};

const CH1: MidiOutChannel = MidiOutChannel::Channel(0);

/// The unmute, at bar 3, and its tick.
const OPENS: i64 = 2 * BAR;
const OPENS_T: i64 = 2 * BAR_T;

fn program(tick: i64, channel: u8, value: i32) -> CtrlEvent {
    ctrl(tick, channel, CtrlKind::Program, value)
}

/// Bank 1/2 and program 9 at the clip's start on channel 1, with `long` more writes than two blocks read.
fn patch(long: bool) -> Vec<CtrlEvent> {
    let mut ctrls = vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(0, 0, CtrlKind::Cc(32), 2), program(0, 0, 9)];
    if long {
        ctrls.extend(long_history(0));
    }
    ctrls
}

/// The muted track with that patch, and one beside it on its channel that changes to program 40 and
/// plays note 70 within the block of the unmute, and note 71 a beat later.
fn beside(long: bool) -> (Session, TrackId, TrackId) {
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), CH1, patch(long), Vec::new());
    let notes = vec![note(70, 0, OPENS_T + 15, 240), note(71, 0, OPENS_T + 960, 240)];
    let b = add_track(&mut s, &port("Synth"), CH1, vec![program(OPENS_T + 10, 0, 40)], notes);
    mute(&mut s, a, true);
    (s, a, b)
}

/// What the one clip of `t` holds.
fn clip(s: &mut Session, t: TrackId) -> &mut Sequence {
    let clip = s.track_mut(t).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
    let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
    sequence
}

/// Every program `received` holds on zero-based `channel`, with the bank it selected from.
fn programs(received: &[Vec<u8>], channel: u8) -> Vec<(u8, [Option<u8>; 2])> {
    let (mut bank, mut out) = ([None; 2], Vec::new());
    for m in received.iter().filter(|m| m[0] & 0x0F == channel) {
        match m[..] {
            [status, 0, v] if status & 0xF0 == 0xB0 => bank[0] = Some(v),
            [status, 32, v] if status & 0xF0 == 0xB0 => bank[1] = Some(v),
            [status, p] if status & 0xF0 == 0xC0 => out.push((p, bank)),
            _ => {}
        }
    }
    out
}

/// The notes on channel 1 with their program and bank.
fn notes(received: &[Vec<u8>]) -> Vec<(u8, Option<u8>, [Option<u8>; 2])> {
    attacks(received, 0).into_iter().map(|(key, d)| (key, d.program, d.bank)).collect()
}

const RESTORED: [Option<u8>; 2] = [Some(1), Some(2)];

/// The second track armed, its clip empty: a program and a note played by hand a block after the unmute.
fn live(long: bool) -> (Rig, TrackId, TrackId) {
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), CH1, patch(long), Vec::new());
    let b = add_track(&mut s, &port("Synth"), CH1, Vec::new(), Vec::new());
    s.track_mut(b).unwrap().mixer.record_arm = true;
    mute(&mut s, a, true);
    let mut rig = Rig::planned(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.wire.request(Destination::of_session(&rig.s, rig.pos));
    rig.play(OPENS + 512);
    assert_eq!(rig.external.chase.pending(), long, "still being read");
    rig.wire.live(b.0, [0xC0, 40, 0]);
    rig.wire.live(b.0, [0x90, 70, 100]);
    (rig, a, b)
}

#[test]
fn a_program_played_live_while_the_state_is_read_selects_from_the_restored_bank() {
    for long in [false, true] {
        let (mut rig, _, _) = live(long);
        rig.play(3 * BAR);
        assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED)], "long {long}");
        assert_eq!(programs(&rig.received(), 0), [(9, RESTORED), (40, RESTORED)], "long {long}");
    }
}

/// Beside the one that waits: the same channel's note ahead of it, a program and notes on another
/// channel, and the same on another port, all at the times they have when the first track stays muted.
#[test]
fn a_program_that_waits_for_its_bank_holds_up_no_other_channel_and_no_other_port() {
    let run = |unmute: bool| {
        let (mut s, a, b) = beside(true);
        clip(&mut s, b).notes = vec![note(69, 0, OPENS_T + 5, 2_000), note(70, 0, OPENS_T + 15, 240)].into();
        let steps = |channel: u8, key: u8| (0..8).map(|k| note(key, channel, OPENS_T + 12 + 40 * k, 20)).collect();
        let c = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(5), vec![program(OPENS_T + 10, 5, 41)], steps(5, 80));
        let d = add_track(&mut s, &port("Drums"), CH1, vec![program(OPENS_T + 10, 0, 42)], steps(0, 90));
        let mut rig = Rig::new(s, 512);
        let drums = rig.wire.add_port("Drums");
        let synth = port("Synth");
        rig.wire.route(&[(a.0, synth.clone(), CH1), (b.0, synth.clone(), CH1), (c.0, synth, MidiOutChannel::Channel(5)), (d.0, drums, CH1)]);
        rig.pos = BAR;
        rig.play(OPENS);
        if unmute {
            rig.edit(|s| mute(s, a, false));
        }
        rig.play(3 * BAR);
        rig.received();
        let at = |m: &[u8]| rig.wire.log().iter().find(|(_, got)| got == m).unwrap().0;
        let waits = [at(&[0xC0, 40]), at(&[0x90, 70, 100])];
        let free = |m: &[u8]| m[0] & 0x0F == 5 || m[..] == [0xC0, 42] || m[0] & 0x0F == 0 && m[0] & 0xE0 == 0x80 && [69, 90].contains(&m[1]);
        let others: Vec<_> = rig.wire.log().into_iter().filter(|(_, m)| free(m)).collect();
        (waits, others)
    };
    let ((muted, want), (opened, got)) = (run(false), run(true));
    assert_eq!(want.len(), 2 * (1 + 16) + 2);
    assert_eq!(got, want);
    assert!(opened[0] > muted[0] && opened[1] > muted[1], "the program and its note wait: {opened:?}, else {muted:?}");
}

/// What waited goes once nothing it needs is to come: the first track is silenced again while it is read,
/// or it holds no bank and no program at all.
#[test]
fn a_program_that_waited_goes_when_no_bank_is_to_come() {
    for silenced in [true, false] {
        let (mut s, a, _) = beside(true);
        if !silenced {
            clip(&mut s, a).ctrls = long_history(0);
        }
        let mut rig = Rig::new(s, 512);
        rig.pos = BAR;
        rig.play(OPENS);
        rig.edit(|s| mute(s, a, false));
        rig.play(OPENS + 1024);
        assert_eq!(notes(&rig.received()), [], "silenced {silenced}: it waits");
        rig.edit(|s| mute(s, a, silenced));
        rig.play(3 * BAR);
        assert_eq!(notes(&rig.received()), [(70, Some(40), [None; 2]), (71, Some(40), [None; 2])], "silenced {silenced}");
    }
}

/// Stop while a program played by hand waits: it goes, for nothing is restored any more, and one played
/// after it goes at once.
#[test]
fn a_stop_ends_the_wait_for_a_bank() {
    let (mut rig, _, b) = live(true);
    rig.play(OPENS + 1024);
    assert_eq!(programs(&rig.received(), 0), []);
    rig.stop();
    assert_eq!(programs(&rig.received(), 0), [(40, [None; 2])]);
    // The note played behind it has left too.
    rig.stop();
    assert_eq!(notes(&rig.received()), [(70, Some(40), [None; 2])]);
    rig.wire.live(b.0, [0xC0, 41, 0]);
    assert_eq!(programs(&rig.received(), 0), [(40, [None; 2]), (41, [None; 2])]);
}

/// A locate while they wait. What the clip played before it ends with it; what was played by hand waits
/// on for the bank the locate restores.
#[test]
fn a_locate_during_the_wait_puts_no_program_on_another_bank() {
    let (mut rig, _, _) = live(true);
    rig.play(OPENS + 1024);
    rig.pos = 5 * BAR;
    rig.play(6 * BAR);
    assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED)], "by hand");
    let (s, a, _) = beside(true);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.play(OPENS + 512);
    rig.pos = OPENS + BAR / 8;
    rig.play(3 * BAR);
    assert_eq!(notes(&rig.received()), [(71, Some(40), RESTORED)], "from the clip");
    assert_eq!(rig.wire.withheld(), 1, "the note that waited is reported");
    assert!(programs(&rig.received(), 0).iter().all(|p| p.1 == RESTORED));
}

/// The unmute comes while a locate's chase, which owes this channel its state too, is still reading: the
/// chase keeps the program and sends it with the bank, as at any locate.
#[test]
fn a_program_beside_an_opening_that_takes_a_locates_chase_over_waits_for_the_bank() {
    let (mut s, a, _) = beside(false);
    add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(1), long_history(1), Vec::new());
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(BAR + 512);
    rig.pos = OPENS - 512;
    rig.play(OPENS);
    assert!(rig.external.chase.pending(), "the locate's state is still being read");
    rig.edit(|s| mute(s, a, false));
    rig.play(3 * BAR);
    let got = rig.received();
    assert_eq!(programs(&got, 0), [(40, RESTORED)]);
    assert_eq!(notes(&got), [(71, Some(40), RESTORED)]);
    assert_eq!(rig.wire.withheld(), 1, "note 70, later than the bound behind a locate's state, is reported");
}

/// The unmute comes while a locate's chase is still sending other channels their state, this one's part
/// of it done: the opening's bank is read for after that, and the program waits for it.
#[test]
fn a_program_waits_for_an_openings_bank_while_a_locates_chase_goes_on_elsewhere() {
    let (mut s, a, b) = beside(true);
    clip(&mut s, b).notes = vec![note(70, 0, OPENS_T + 15, 240), note(72, 0, 5 * BAR_T, 240)].into();
    // More values than one block's allowance, on channels 2 to 16.
    let ctrls = (7..26u8).flat_map(|n| (1..16).map(move |c| ctrl(0, c, CtrlKind::Cc(n), 9))).collect();
    add_track(&mut s, &port("Synth"), MidiOutChannel::AsRecorded, ctrls, Vec::new());
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(BAR + 512);
    rig.pos = OPENS - 512;
    rig.play(OPENS);
    let key = transit_mix::port_key(&rig.s.track(a).unwrap().midi_output).unwrap();
    assert!(rig.external.chase.continuing(key, 5) && !rig.external.chase.continuing(key, 0));
    rig.edit(|s| mute(s, a, false));
    rig.play(OPENS + 512);
    assert_eq!(programs(&rig.received(), 0), [], "still being read");
    rig.play(6 * BAR);
    let got = rig.received();
    assert_eq!(programs(&got, 0), [(9, RESTORED), (40, RESTORED)]);
    // A locate's state costs every note behind it more than the bound here: note 70 is reported.
    assert_eq!((notes(&got), rig.wire.withheld()), (vec![(72, Some(40), RESTORED)], 1));
}

/// The ring to the output refuses the group, then has room again for the neighbor's program: that waits
/// until the state is chased again.
#[test]
fn a_program_waits_for_a_group_the_ring_refused() {
    let (s, a, _) = beside(false);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.external.out.refuse = 1;
    rig.play(3 * BAR);
    assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED), (71, Some(40), RESTORED)]);
}

/// The ring is full when the wait would begin, so the output is not told of it: the tracks on that
/// channel are held back and opened again, and no program goes on another bank.
#[test]
fn a_wait_the_ring_had_no_room_for_holds_the_program_back() {
    let (s, a, _) = beside(true);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    // Ends of notes on a track the output does not know: they take the reserve too, and no wire time.
    let off = OutEvent { track: u64::MAX, at_ns: 1, bytes: [0x8F, 0, 64], len: 3, ..OutEvent::default() };
    while rig.external.out.push(off) {}
    rig.play(3 * BAR);
    let got = rig.received();
    assert_eq!(notes(&got), [(71, Some(40), RESTORED)]);
    assert!(programs(&got, 0).iter().all(|p| p.1 == RESTORED), "{:?}", programs(&got, 0));
}

/// Ordinary room in the ring used up by events of a track the output does not know.
fn fill_ring(rig: &mut Rig, reserve_too: bool) {
    let cc = OutEvent { track: u64::MAX, at_ns: 1, bytes: [0xBF, 7, 0], len: 3, ..OutEvent::default() };
    while rig.external.out.push(cc) {}
    if reserve_too {
        let off = OutEvent { track: u64::MAX, at_ns: 1, bytes: [0x8F, 0, 64], len: 3, ..OutEvent::default() };
        while rig.external.out.push(off) {}
    }
}

/// Two tracks on one channel, both heard throughout; the ring has no ordinary room in the block with the second one's
/// bank select, and has room again for its program.
#[test]
fn a_program_after_a_bank_select_the_ring_refused_is_not_sent_on_another_bank() {
    let mut s = Session::default();
    add_track(&mut s, &port("Synth"), CH1, patch(false), Vec::new());
    let ctrls = vec![ctrl(OPENS_T + 2, 0, CtrlKind::Cc(0), 5), ctrl(OPENS_T + 2, 0, CtrlKind::Cc(32), 6), program(OPENS_T + 960, 0, 40)];
    add_track(&mut s, &port("Synth"), CH1, ctrls, vec![note(70, 0, OPENS_T + 970, 240)]);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    fill_ring(&mut rig, false);
    rig.play(3 * BAR);
    let got = notes(&rig.received());
    assert!(got.is_empty() || got == [(70, Some(40), [Some(5), Some(6)])], "{got:?}");
}

/// The marker finds the ring full to the last slot, and the program is played by hand.
#[test]
#[ignore = "known defect (#931): live input is not held back when the ring to the output is full to its last slot, so the output cannot be told that a bank is to come"]
fn a_live_program_when_the_ring_had_no_room_to_say_a_bank_is_to_come() {
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), CH1, patch(true), Vec::new());
    let b = add_track(&mut s, &port("Synth"), CH1, Vec::new(), Vec::new());
    s.track_mut(b).unwrap().mixer.record_arm = true;
    mute(&mut s, a, true);
    let mut rig = Rig::planned(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.wire.request(Destination::of_session(&rig.s, rig.pos));
    // The plan is taken; then the ring is full when the marker is pushed: the plan's block is played with one slot left.
    let off = OutEvent { track: u64::MAX, at_ns: 1, bytes: [0x8F, 0, 64], len: 3, ..OutEvent::default() };
    for _ in 0..4_095 {
        assert!(rig.external.out.push(off));
    }
    rig.wire.live(b.0, [0xC0, 40, 0]);
    rig.wire.live(b.0, [0x90, 70, 100]);
    rig.play(3 * BAR);
    let got = notes(&rig.received());
    assert_eq!(got, [(70, Some(40), RESTORED)]);
}

/// A program played by hand while a locate's own state is being read, with nothing silenced or opened.
#[test]
fn a_live_program_during_a_locates_reading_waits_for_the_bank() {
    let mut s = Session::default();
    add_track(&mut s, &port("Synth"), CH1, patch(true), Vec::new());
    let b = add_track(&mut s, &port("Synth"), CH1, Vec::new(), Vec::new());
    s.track_mut(b).unwrap().mixer.record_arm = true;
    let mut rig = Rig::planned(s, 512);
    rig.pos = OPENS;
    rig.play(OPENS + 512);
    assert!(rig.external.chase.pending());
    rig.wire.live(b.0, [0xC0, 40, 0]);
    rig.wire.live(b.0, [0x90, 70, 100]);
    rig.play(3 * BAR);
    assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED)]);
}

/// The loop is left behind twice before the state is read once: what was played by hand is late, on the
/// restored bank, and later notes are not held up.
#[test]
fn a_loop_shorter_than_the_reading_does_not_keep_live_input_waiting() {
    for frames in [512, 1024] {
        let (mut rig, _, b) = live(true);
        rig.play(OPENS + 1024);
        rig.pos = OPENS + frames;
        let lap = |rig: &mut Rig| {
            rig.wrap(OPENS, OPENS + frames);
            rig.play(OPENS + frames);
        };
        (0..12).for_each(|_| lap(&mut rig));
        assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED)], "a loop of {frames} samples");
        rig.wire.live(b.0, [0xC0, 41, 0]);
        rig.wire.live(b.0, [0x90, 71, 100]);
        (0..12).for_each(|_| lap(&mut rig));
        assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED), (71, Some(41), RESTORED)], "a loop of {frames} samples");
    }
}

/// The opened track is deleted, moved to another port, or made inactive while its state is read.
#[test]
fn a_live_program_goes_when_the_opened_track_goes_away_while_it_is_read() {
    for how in 0..3 {
        let (mut rig, a, _) = live(true);
        let other = rig.wire.add_port("Other");
        rig.edit(|s| match how {
            0 => s.tracks.retain(|t| t.id != a),
            1 => {
                s.track_mut(a).unwrap().midi_output =
                    transit_model::MidiOutput::External { port: other.clone(), channel: CH1, offset_ms: Default::default() }
            }
            _ => s.track_mut(a).unwrap().inactive = true,
        });
        rig.wire.request(Destination::of_session(&rig.s, rig.pos));
        rig.play(3 * BAR);
        assert_eq!(notes(&rig.received()).len(), 1, "how {how}");
    }
}

/// The track that holds the program is muted while it waits, and heard again after.
#[test]
fn a_neighbor_muted_while_its_program_waits_ends_every_note_it_starts() {
    let (s, a, b) = beside(true);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.play(OPENS + 512);
    rig.edit(|s| mute(s, b, true));
    rig.play(OPENS + 8 * 512);
    rig.edit(|s| mute(s, b, false));
    rig.play(3 * BAR);
    let got = rig.received();
    assert!(programs(&got, 0).iter().all(|p| p.1 == RESTORED));
    let (on, off) = (got.iter().filter(|m| m[0] == 0x90).count(), got.iter().filter(|m| m[0] == 0x80).count());
    assert_eq!(on, off);
}

/// The unmute comes while a locate's chase is still being read, and the program is played by hand on the opened
/// track's channel after the unmute.
#[test]
fn a_live_program_at_an_unmute_during_a_locates_reading_waits_for_the_bank() {
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), CH1, patch(false), Vec::new());
    let b = add_track(&mut s, &port("Synth"), CH1, Vec::new(), Vec::new());
    add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(1), long_history(1), Vec::new());
    s.track_mut(b).unwrap().mixer.record_arm = true;
    mute(&mut s, a, true);
    let mut rig = Rig::planned(s, 512);
    rig.pos = BAR;
    rig.play(BAR + 512);
    rig.pos = OPENS - 512;
    rig.play(OPENS);
    assert!(rig.external.chase.pending(), "the locate's state is still being read");
    rig.edit(|s| mute(s, a, false));
    rig.wire.request(Destination::of_session(&rig.s, rig.pos));
    rig.play(OPENS + 512);
    assert!(rig.external.chase.pending(), "still being read after the unmute");
    rig.wire.live(b.0, [0xC0, 40, 0]);
    rig.wire.live(b.0, [0x90, 70, 100]);
    rig.play(3 * BAR);
    assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED)]);
}

/// Stop while a clip's program and note wait for the reading: the note is not sent, and is reported.
#[test]
fn a_note_that_waited_for_a_bank_at_a_stop_is_reported() {
    let (s, a, _) = beside(true);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.play(OPENS + 1024);
    rig.stop();
    rig.stop();
    assert_eq!((notes(&rig.received()), rig.wire.withheld()), (Vec::new(), 1));
}

/// Unmuted, Stop while the state is read, muted, played again and unmuted again: the wait is told anew.
#[test]
fn a_wait_begun_after_a_stop_holds_as_the_first() {
    let (s, a, _) = beside(true);
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(BAR + 512);
    rig.edit(|s| mute(s, a, false));
    rig.play(BAR + 1024);
    rig.stop();
    rig.edit(|s| mute(s, a, true));
    rig.play(OPENS);
    let before = rig.received().len();
    rig.edit(|s| mute(s, a, false));
    rig.play(3 * BAR);
    let got = rig.received();
    assert_eq!(notes(&got)[0], (70, Some(40), RESTORED), "{before} {:?}", programs(&got, 0));
}

/// The clip of the armed second track selects bank 5/6 and program 40 just after a locate whose state is
/// still being read, and plays note 71 a beat later: the track that wrote bank 1/2, the armed one, and the
/// output.
fn locate_beside_a_selecting_clip() -> (Rig, TrackId) {
    let mut s = Session::default();
    add_track(&mut s, &port("Synth"), CH1, patch(true), Vec::new());
    let at = OPENS_T + 10;
    let ctrls = vec![ctrl(at, 0, CtrlKind::Cc(0), 5), ctrl(at, 0, CtrlKind::Cc(32), 6), program(at, 0, 40)];
    let b = add_track(&mut s, &port("Synth"), CH1, ctrls, vec![note(71, 0, OPENS_T + 960, 240)]);
    s.track_mut(b).unwrap().mixer.record_arm = true;
    let mut rig = Rig::planned(s, 512);
    rig.ahead = 1024;
    (rig, b)
}

/// The clip's own bank takes the place of the restored one, at its time. What was played by hand before
/// it has no bank to go on any more: it is reported. What is played after it goes on the clip's bank.
#[test]
fn a_clip_that_selects_a_bank_while_live_input_waits_keeps_its_time() {
    let run = |by_hand: bool| {
        let (mut rig, b) = locate_beside_a_selecting_clip();
        rig.pos = OPENS;
        rig.play(OPENS + 512);
        if by_hand {
            rig.wire.live(b.0, [0xC0, 50, 0]);
            rig.wire.live(b.0, [0x90, 60, 100]);
        }
        rig.play(OPENS + 4 * 512);
        if by_hand {
            rig.wire.live(b.0, [0xC0, 51, 0]);
            rig.wire.live(b.0, [0x90, 61, 100]);
        }
        rig.play(OPENS + 8 * 512);
        rig.wire.live(b.0, [0xC0, 40, 0]);
        rig.play(3 * BAR);
        let got = rig.received();
        let clips: Vec<_> = rig.wire.log().into_iter().filter(|(_, m)| [&[0xB0, 0, 5][..], &[0xB0, 32, 6]].contains(&&m[..])).collect();
        (notes(&got), programs(&got, 0), clips, rig.wire.withheld())
    };
    let own = [Some(5), Some(6)];
    let (free, waited) = (run(false), run(true));
    assert_eq!(free.0, [(71, Some(40), own)]);
    assert_eq!((free.2.len(), free.3), (2, 0));
    assert_eq!(waited.0, [(61, Some(51), own), (71, Some(40), own)]);
    assert!(waited.1.iter().all(|p| p.1 == own), "{:?}", waited.1);
    assert_eq!(waited.2, free.2, "the clip's bank keeps its time");
    assert_eq!(waited.3, 2, "program 50 and its note are reported");
}

/// Playback jumps again right after the clip's own bank went out: that bank is not the one in force where
/// it lands, and live input waits for the restored one again.
#[test]
fn live_input_waits_again_after_a_second_locate() {
    let (mut rig, b) = locate_beside_a_selecting_clip();
    rig.ahead = 0;
    rig.pos = OPENS;
    rig.play(OPENS + 512);
    rig.pos = BAR;
    rig.play(BAR + 1024);
    assert!(rig.external.chase.pending(), "still being read");
    assert_eq!(programs(&rig.received(), 0), [(40, [Some(5), Some(6)])]);
    rig.wire.live(b.0, [0xC0, 50, 0]);
    rig.wire.live(b.0, [0x90, 60, 100]);
    rig.play(BAR + BAR / 2);
    assert_eq!(notes(&rig.received()), [(60, Some(50), RESTORED)]);
}

/// A track whose bank select the ring refuses, and one behind it on the same channel with a program of its
/// own: neither program goes on another bank, both tracks' notes that would have needed them are missing,
/// and what follows is right. A track on another channel plays on.
#[test]
fn a_bank_select_the_ring_refused_holds_back_what_depends_on_it_on_its_channel_alone() {
    let mut s = Session::default();
    let bank = [ctrl(OPENS_T + 2, 0, CtrlKind::Cc(0), 5), ctrl(OPENS_T + 2, 0, CtrlKind::Cc(32), 6)];
    add_track(&mut s, &port("Synth"), CH1, [patch(false), bank.to_vec()].concat(), Vec::new());
    let notes_at = |key| vec![note(key, 0, OPENS_T + 6, 240), note(key + 1, 0, OPENS_T + 960, 240)];
    add_track(&mut s, &port("Synth"), CH1, vec![program(OPENS_T + 4, 0, 40)], notes_at(70));
    let ctrls = vec![ctrl(0, 1, CtrlKind::Cc(0), 3), program(OPENS_T + 4, 1, 41)];
    add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(1), ctrls, notes_at(80));
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    // One bank select is refused, then there is room again in the same block.
    rig.external.out.refuse_bank = true;
    rig.play(3 * BAR);
    let got = rig.received();
    assert_eq!(notes(&got), [(71, Some(40), [Some(5), Some(6)])]);
    assert_eq!(attacks(&got, 1).iter().map(|(key, d)| (*key, d.program)).collect::<Vec<_>>(), [(80, Some(41)), (81, Some(41))]);
    assert_eq!(rig.wire.withheld(), 1, "note 70 is reported");
    assert!(rig.wire.withheld_on().iter().all(|w| w.why == WithheldWhy::Busy));
}

/// Two tracks on one channel, the later one in the session with the bank select: when the ring refuses it,
/// the program of the first one, due behind it in the same block, was taken already.
#[test]
#[ignore = "known defect (#931): a block's events are handed over track by track, so a program of a track before it in the session may be in the ring already when a bank select due ahead of it is refused"]
fn a_program_handed_over_before_the_bank_select_the_ring_refused() {
    let mut s = Session::default();
    add_track(&mut s, &port("Synth"), CH1, vec![program(OPENS_T + 4, 0, 40)], vec![note(70, 0, OPENS_T + 6, 240)]);
    add_track(&mut s, &port("Synth"), CH1, vec![ctrl(OPENS_T + 2, 0, CtrlKind::Cc(0), 5)], Vec::new());
    let mut rig = Rig::new(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.external.out.refuse_bank = true;
    rig.play(3 * BAR);
    assert_eq!(programs(&rig.received(), 0).first().map(|p| p.1), Some([Some(5), None]));
}

/// The news that a bank is to come takes the room kept for releases: with every other place taken, the
/// output still learns of it, and a program played by hand waits.
#[test]
fn the_wait_is_told_with_no_ordinary_room_in_the_ring() {
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), CH1, patch(true), Vec::new());
    let b = add_track(&mut s, &port("Synth"), CH1, Vec::new(), Vec::new());
    s.track_mut(b).unwrap().mixer.record_arm = true;
    mute(&mut s, a, true);
    let mut rig = Rig::planned(s, 512);
    rig.pos = BAR;
    rig.play(OPENS);
    rig.edit(|s| mute(s, a, false));
    rig.wire.request(Destination::of_session(&rig.s, rig.pos));
    fill_ring(&mut rig, false);
    rig.play(OPENS + 512);
    rig.wire.live(b.0, [0xC0, 40, 0]);
    rig.wire.live(b.0, [0x90, 70, 100]);
    assert_eq!(notes(&rig.received()), [], "it waits");
    rig.play(3 * BAR);
    assert_eq!(notes(&rig.received()), [(70, Some(40), RESTORED)]);
}
