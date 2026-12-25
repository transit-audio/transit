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
