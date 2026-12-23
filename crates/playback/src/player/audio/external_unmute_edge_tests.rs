//! A hardware track's hearing at its edges (#888): across a Stop, and when it changes more often
//! inside one block than the block is cut.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_rule_tests::long_history;
use super::unmute_tests::*;
use super::*;
use crate::player::midi_out::Destination;
use transit_midi::CtrlKind;
use transit_model::{MidiOutChannel, TrackId};

/// Stopped, moved to another channel, played, a knob turned by hand, then an edit of nothing: the
/// start chased the new channel, so the edit is no move and the knob keeps its place.
#[test]
fn an_edit_after_a_move_made_while_stopped_does_not_chase_again() {
    let (s, on) = sequences(Vec::new());
    let mut rig = Rig::planned(s, 512);
    rig.play(BAR);
    rig.stop();
    rig.edit(|s| {
        s.track_mut(on.hardware).unwrap().midi_output =
            MidiOutput::External { port: port("Synth"), channel: MidiOutChannel::Channel(4), offset_ms: 0.0 };
    });
    rig.wire.request(Destination::of_session(&rig.s, rig.pos));
    rig.stop();
    rig.pos = 3 * BAR;
    rig.play(3 * BAR + 4 * 512);
    let at_ns = H0 + rig.rendered * NS;
    assert!(rig.external.out.push(OutEvent { track: on.hardware.0, at_ns, bytes: [0xB4, 1, 99], len: 3, ..OutEvent::default() }));
    rig.edit(|_| {});
    rig.play(4 * BAR + BAR / 4);
    let got = attacks(&rig.received(), 4);
    assert_eq!(got.iter().map(|a| (a.0, a.1.cc[1])).collect::<Vec<_>>(), [(64, Some(99))]);
}

/// The ring refuses a part of a restoration and has room again for what follows, at an unmute and at a
/// locate, whichever message it is: no note plays without the refused value. Those of that block are
/// withheld and reported, and the state goes with the next.
#[test]
fn a_restoration_the_ring_refused_a_part_of_goes_before_any_note() {
    for (locate, refuse) in [(false, 1), (false, 2), (true, 1), (true, 2)] {
        let (s, on) = sequences((0..6).map(|k| note(70 + k, 0, 3 * BAR_T + 1 + i64::from(k) * 60, 20)).collect());
        let mut rig = Rig::new(s, 512);
        rig.play(BAR);
        if !locate {
            rig.edit(|s| mute(s, on.hardware, true));
            rig.play(3 * BAR);
            rig.edit(|s| mute(s, on.hardware, false));
        }
        rig.pos = 3 * BAR;
        rig.external.out.refuse = refuse;
        rig.play(4 * BAR + BAR / 4);
        assert_eq!(rig.external.out.refuse, 0, "the seam was used");
        let got: Vec<_> = attacks(&rig.received(), 0).into_iter().filter(|a| a.0 >= 64).collect();
        let case = format!("locate {locate}, {refuse} refused");
        got.iter().for_each(|(_, d)| from_bar_3(d));
        assert!((73..76).chain([64]).all(|k| got.iter().any(|a| a.0 == k)), "{case}: the later notes play: {got:?}");
        assert!(rig.wire.withheld() >= 1, "{case}: the first note is reported");
    }
}

/// One track whose silence changes at every second tick of a block of 1024 samples (40 ticks),
/// `edges` times, and heard again from tick 60 on: a note a tick long at each odd tick, a program at
/// each even one.
#[test]
fn with_more_edges_in_a_block_than_it_is_cut_at_every_heard_note_plays_on_its_state_or_is_reported() {
    for edges in [9i64, 20] {
        // Silent from tick 2, heard from 4, and so on; past the last edge its state stays.
        let silent = |tick: i64| tick < 60 && (tick / 2).min(edges) % 2 == 1;
        let mut s = Session::default();
        let ctrls = (0..40).map(|k| ctrl(2 * k, 0, CtrlKind::Program, k as i32)).collect();
        let notes = (0..40).map(|k| note(2 * k as u8 + 1, 0, 2 * k + 1, 1)).collect();
        let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), ctrls, notes);
        let ends = |k: i64| if 2 * k > edges { 60 } else { 4 * k };
        mute_lane(&mut s, a, &(1..=(edges + 1) / 2).map(|k| ((4 * k - 2) * TICK, ends(k) * TICK)).collect::<Vec<_>>());
        let mut rig = Rig::new(s, 1024);
        rig.play(8 * 1024);
        let got = attacks(&rig.received(), 0);
        for (key, d) in &got {
            assert!(!silent(i64::from(*key)), "{edges} edges: note {key} plays while silent");
            assert_eq!(d.program, Some(key / 2), "{edges} edges: note {key} on its program");
        }
        let heard = (0..40).filter(|k| !silent(2 * k + 1)).count() as u64;
        assert_eq!(got.len() as u64 + rig.wire.withheld(), heard, "{edges} edges: each heard note plays or is reported: {:?}", got.len());
        assert!(rig.wire.withheld() > 0, "{edges} edges: some come after the last cut");
        assert!((61..80).step_by(2).all(|k| got.iter().any(|a| a.0 == k)), "{edges} edges: heard again at a later block's start");
    }
}

/// Opened at the last cut of a block with its state still to be read, and silent again inside that
/// part: nothing goes on being read for it.
#[test]
fn a_track_silenced_after_the_last_cut_ends_its_chase() {
    let (mut s, on) = sequences(vec![note(100, 0, BAR_T + 17, 1)]);
    let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
    let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
    sequence.ctrls.splice(5..5, long_history(0));
    // Heard over ticks 2 to 4, 6 to 8, 10 to 12 and 14 to 16 of the block: eight edges.
    let at = |tick: i64| BAR + tick * TICK;
    let spans = [(BAR - 1024, at(2)), (at(4), at(6)), (at(8), at(10)), (at(12), at(14)), (at(16), 8 * BAR)];
    mute_lane(&mut s, on.hardware, &spans);
    let mut rig = Rig::new(s, 1024);
    // Heard first, so the start's own chase is over before the silence.
    rig.pos = BAR - 8 * 1024;
    rig.play(BAR);
    assert!(!rig.external.chase.pending());
    let before = rig.received();
    rig.play(BAR + 1024);
    assert!(rig.external.chase.pending(), "still being read");
    rig.play(BAR + 2048);
    assert!(!rig.external.chase.pending(), "nothing left to read for");
    assert_eq!(rig.received(), before);
}

/// Ten tracks whose lanes each open once in one block, at ticks of their own: the block is cut seven
/// times, for all tracks together. The tracks that open past the last cut have changed once, and their
/// notes in the block are withheld for the changes of all of them; the next block has them.
#[test]
fn the_cuts_of_a_block_are_shared_by_every_track() {
    let mut s = Session::default();
    let opens = |k: i64| 2 + 2 * k;
    let tracks: Vec<TrackId> = (0..10i64)
        .map(|k| {
            let channel = k as u8;
            let notes = vec![note(60, 0, opens(k) + 1, 1), note(61, 0, 50, 1)];
            let t = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(channel), vec![ctrl(0, 0, CtrlKind::Program, 7)], notes);
            mute_lane(&mut s, t, &[(0, opens(k) * TICK)]);
            t
        })
        .collect();
    let mut rig = Rig::new(s, 1024);
    rig.play(4 * 1024);
    let received = rig.received();
    for channel in 0..10u8 {
        let keys: Vec<u8> = attacks(&received, channel).into_iter().map(|a| a.0).collect();
        assert_eq!(keys, if channel < 7 { vec![60, 61] } else { vec![61] }, "the track opened at {channel}");
    }
    let mut reported: Vec<_> = rig.wire.withheld_on().into_iter().map(|w| (w.track, w.why)).collect();
    reported.sort_by_key(|w| w.0.0);
    assert_eq!(reported, tracks[7..].iter().map(|&t| (t, WithheldWhy::Toggled)).collect::<Vec<_>>());
}
