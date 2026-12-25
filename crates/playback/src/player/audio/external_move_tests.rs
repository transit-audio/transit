//! A hardware track that gets another destination while it plays (#888): moved to another port or
//! channel, activated, or given a hardware output. No note reaches the new place before its state,
//! and none is lost on the way, whichever comes first.
//!
//! Two things change with such an edit, at different instants. Control hands the output thread the
//! destinations of the session just requested, at its next service (`Native::service`). The audio
//! thread adopts the plan compiled from that session later, or earlier when control is late:
//!
//! * destinations first: the old plan still plays, and its notes go to the new port, on no state;
//! * plan first: the chase of the new place goes to the old port (or, for a track the output does not
//!   know yet, nowhere), and the notes after the change play on the new port on no state.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_rule_tests::long_history;
use super::unmute_tests::*;
use super::*;
use crate::player::midi_out::Destination;
use std::collections::BTreeSet;
use transit_midi::{CtrlKind, Note};
use transit_model::MidiOutChannel;

/// The blocks after bar 4 at which control's destinations and the plan change: together, and each
/// first by 1, 8 and 64 blocks.
const ORDERS: [(i64, i64); 7] = [(0, 0), (0, 1), (1, 0), (0, 8), (8, 0), (0, 64), (64, 0)];

/// Forty short notes from bar 4 on, one every 41 ticks (about two blocks), keys 70 to 109.
fn phrase() -> Vec<Note> {
    (0..40).map(|k| note(70 + k, 0, 3 * BAR_T + i64::from(k) * 41, 20)).collect()
}

fn to(port_name: &str, channel: u8) -> MidiOutput {
    MidiOutput::External { port: port(port_name), channel: MidiOutChannel::Channel(channel), offset_ms: 0.0 }
}

/// `s` played from `start` past the bar-5 note, `edit` made at bar 4: its destinations requested
/// `order.0` blocks and its plan adopted `order.1` blocks after it. Each block is rendered `ahead`
/// samples before it is presented.
fn played(s: &Session, start: i64, order: (i64, i64), ahead: u64, edit: impl Fn(&mut Session)) -> Rig {
    let mut rig = Rig::planned(s.clone(), 512);
    rig.wire.add_port("Drums");
    rig.wire.poll();
    (rig.pos, rig.ahead) = (start, ahead);
    rig.play(3 * BAR);
    let mut next = s.clone();
    edit(&mut next);
    let mut changes = [(order.0, true), (order.1, false)];
    changes.sort_unstable();
    for (at, requested) in changes {
        rig.play(3 * BAR + at * 512);
        if requested {
            rig.wire.request(Destination::of_session(&next, rig.pos));
        } else {
            rig.edit(|s| *s = next.clone());
        }
    }
    rig.play(4 * BAR + BAR / 4);
    rig.received();
    rig
}

/// The phrase's and the bar-5 note's attacks on `port_name`, channel `channel`.
fn attacks_on(rig: &Rig, port_name: &str, channel: u8) -> Vec<(u8, Device)> {
    attacks(&rig.wire.received_on(&port(port_name)), channel).into_iter().filter(|a| a.0 >= 64).collect()
}

fn keys(attacks: &[(u8, Device)]) -> Vec<u8> {
    attacks.iter().map(|a| a.0).collect()
}

/// Every note `attacks` holds on `port_name` and `channel` was ended there, once.
fn each_ends_once(rig: &Rig, port_name: &str, channel: u8, attacks: &[(u8, Device)]) {
    let received = rig.wire.received_on(&port(port_name));
    for (key, _) in attacks {
        let ends = received.iter().filter(|m| m[0] == 0x80 | channel && m[1] == *key).count();
        assert_eq!(ends, 1, "{port_name}, channel {channel}: note {key} ends once");
    }
}

/// The track moved from `Synth`, channel 1, to `place`, in every order, rendered at the instant it is
/// presented and three blocks ahead: each note plays once, the old plan's at the old place and the new
/// plan's at the new one, there on its state; nothing is withheld.
fn moves_to(place: (&str, u8)) {
    let (s, on) = sequences(phrase());
    for ahead in [0, 1_536] {
        for order in ORDERS {
            let rig = played(&s, 0, order, ahead, |s| s.track_mut(on.hardware).unwrap().midi_output = to(place.0, place.1));
            let (old, new) = (attacks_on(&rig, "Synth", 0), attacks_on(&rig, place.0, place.1));
            let what = format!("to {place:?}, (destinations, plan) at {order:?}, {ahead} samples ahead");
            for (key, d) in old.iter().chain(&new) {
                assert_eq!((d.program, d.bank), (Some(9), [Some(1), Some(2)]), "{what}: note {key}");
                from_bar_3(d);
            }
            let want: Vec<u8> = (70..110).chain([64]).collect();
            assert_eq!([keys(&old), keys(&new)].concat(), want, "{what}: each note once, the old place's first");
            // Two blocks a note: the plan's change is where the notes change place.
            assert_eq!(old.len() as i64, (order.1 * 512 + 41 * TICK - 1) / (41 * TICK), "{what}: the plan says where a note goes");
            assert_eq!(rig.wire.withheld(), 0, "{what}");
            each_ends_once(&rig, "Synth", 0, &old);
            each_ends_once(&rig, place.0, place.1, &new);
        }
    }
}

#[test]
fn a_track_moved_to_another_port_while_playing_plays_every_note_on_its_state() {
    moves_to(("Drums", 0));
}

#[test]
fn a_track_moved_to_another_channel_while_playing_plays_every_note_on_its_state() {
    moves_to(("Synth", 4));
}

/// A track that starts to reach `Synth` with an edit made while playing: from the plan's change on
/// every note plays there, on its state, whenever control names the destination.
fn begins(silent: &Session, edit: impl Fn(&mut Session)) {
    for order in ORDERS {
        let rig = played(silent, 0, order, 0, &edit);
        let got = attacks_on(&rig, "Synth", 0);
        for (key, d) in &got {
            assert_eq!(d.program, Some(9), "(destinations, plan) at {order:?}: note {key}");
            from_bar_3(d);
        }
        let first = got.first().unwrap().0;
        assert_eq!(keys(&got), (first..110).chain([64]).collect::<Vec<_>>(), "{order:?}: every note from there on");
        // The first one whose onset is not before the change: a note under way there stays silent.
        let at = 3 * BAR + order.1 * 512;
        let due = (0..40).find(|k| 3 * BAR + k * 41 * TICK >= at).unwrap();
        assert_eq!(i64::from(first), 70 + due, "{order:?}: from the plan's change on");
        assert_eq!(rig.wire.withheld(), 0, "{order:?}");
    }
}

#[test]
fn a_track_activated_while_playing_plays_every_note_on_its_state() {
    let (mut s, on) = sequences(phrase());
    s.track_mut(on.hardware).unwrap().inactive = true;
    begins(&s, |s| s.track_mut(on.hardware).unwrap().inactive = false);
}

#[test]
fn a_track_given_a_hardware_output_while_playing_plays_every_note_on_its_state() {
    let (mut s, on) = sequences(phrase());
    s.track_mut(on.hardware).unwrap().midi_output = MidiOutput::Internal;
    begins(&s, |s| s.track_mut(on.hardware).unwrap().midi_output = to("Synth", 0));
}

/// A note held across the move ends at the old place, once, and is not struck again at the new one.
#[test]
fn a_note_held_across_a_move_ends_at_the_old_place_and_does_not_start_at_the_new_one() {
    let (s, on) = sequences(vec![note(48, 0, 2 * BAR_T + 960, 2 * BAR_T)]);
    for order in ORDERS {
        let rig = played(&s, 0, order, 1_536, |s| s.track_mut(on.hardware).unwrap().midi_output = to("Drums", 0));
        let of = |name: &str, status: u8| rig.wire.received_on(&port(name)).iter().filter(|m| m[0] == status && m[1] == 48).count();
        assert_eq!((of("Synth", 0x90), of("Synth", 0x80)), (1, 1), "{order:?}: the old place");
        assert_eq!((of("Drums", 0x90), of("Drums", 0x80)), (0, 0), "{order:?}: the new place");
    }
}

/// The moved track's state takes several blocks to read: the notes meanwhile are withheld and
/// reported on the new port, and the rest play on the state.
#[test]
fn a_move_whose_state_spans_blocks_withholds_and_reports_until_it_is_there() {
    let (mut s, on) = sequences(phrase());
    let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
    let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
    sequence.ctrls.splice(5..5, long_history(0));
    for order in ORDERS {
        // From bar 2, so the long history is read, not played.
        let mut rig = played(&s, BAR, order, 0, |s| s.track_mut(on.hardware).unwrap().midi_output = to("Drums", 0));
        let (old, new) = (attacks_on(&rig, "Synth", 0), attacks_on(&rig, "Drums", 0));
        old.iter().chain(&new).for_each(|(_, d)| from_bar_3(d));
        let played: BTreeSet<u8> = keys(&old).into_iter().chain(keys(&new)).collect();
        assert_eq!(played.len(), old.len() + new.len(), "{order:?}: no note twice");
        let missing = 41 - played.len() as u64;
        assert!((1..=3).contains(&missing), "{order:?}: only while the state is read: {missing}");
        assert_eq!(rig.wire.withheld(), missing, "{order:?}: each missing note is counted");
        let said = rig.wire.withheld_on();
        assert!(said.iter().all(|w| w.track == on.hardware && w.label == "Drums") && said.len() == 1, "{order:?}: {said:?}");
    }
}

/// Two tracks share a port and channel and one of them, holding a note, moves to another port: its
/// state goes there, and the old port gets the end of its note and nothing else of it, so the one that
/// stays keeps its own patch.
#[test]
fn a_move_sends_the_old_port_only_the_note_offs_it_is_owed() {
    let (mut s, on) = sequences(vec![note(48, 0, 2 * BAR_T + 960, BAR_T + 2_880)]);
    let notes = (0..18).map(|k| note(10 + k, 0, i64::from(k) * 960 + 7, 900)).collect();
    let stays = vec![ctrl(0, 0, CtrlKind::Program, 2), ctrl(2 * BAR_T + 1_900, 0, CtrlKind::Program, 3)];
    add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), stays, notes);
    for ahead in [0, 1_536] {
        for order in ORDERS {
            let before = played(&s, 0, order, ahead, |_| {});
            let rig = played(&s, 0, order, ahead, |s| s.track_mut(on.hardware).unwrap().midi_output = to("Drums", 0));
            let (old, unmoved) = (rig.wire.received_on(&port("Synth")), before.wire.received_on(&port("Synth")));
            // With nothing moved the same messages go there, and the moved track's bar-5 note.
            let sorted = |mut m: Vec<Vec<u8>>| {
                m.sort_unstable();
                m
            };
            let want = unmoved.into_iter().filter(|m| m[0] & 0xE0 != 0x80 || m[1] != 64).collect();
            assert_eq!(sorted(old.clone()), sorted(want), "{order:?}, {ahead} ahead");
            assert!(attacks(&old, 0).iter().filter(|a| a.0 > 22 && a.0 < 28).all(|a| a.1.program == Some(3)), "{order:?}: its own patch");
            assert_eq!(attacks_on(&rig, "Drums", 0).iter().map(|a| (a.0, a.1.program)).collect::<Vec<_>>(), [(64, Some(9))], "{order:?}");
        }
    }
}

/// Beside the moved track: on the old port and channel, on another channel of the old port, and on
/// another channel of the new port. What those tracks send is the same, at the same times, as when
/// nothing moves, and no reset reaches the old port.
#[test]
fn a_move_leaves_the_other_tracks_of_both_ports_alone() {
    let (mut s, on) = sequences(phrase());
    for (name, channel, base) in [("Synth", 0, 10), ("Synth", 2, 20), ("Drums", 3, 40)] {
        let notes = (0..18).map(|k| note(base + k, channel, i64::from(k) * 960 + 7, 900)).collect();
        let ctrls = vec![ctrl(0, channel, CtrlKind::Cc(11), 100), ctrl(3 * BAR_T + 200, channel, CtrlKind::Cc(11), 50)];
        add_track(&mut s, &port(name), MidiOutChannel::Channel(channel), ctrls, notes);
    }
    let beside = |rig: &Rig| -> Vec<Vec<(u64, Vec<u8>)>> {
        let log = rig.wire.log();
        let of = |keep: &dyn Fn(&[u8]) -> bool| log.iter().filter(|(_, m)| keep(m)).cloned().collect::<Vec<_>>();
        vec![of(&|m| m[0] & 0xEF == 0x80 && (10..28).contains(&m[1])), of(&|m| m[0] & 0x0F == 2), of(&|m| m[0] & 0x0F == 3)]
    };
    for order in ORDERS {
        let still = beside(&played(&s, 0, order, 1_536, |_| {}));
        assert!(still.iter().all(|t| t.len() > 30), "the tracks beside it play");
        let rig = played(&s, 0, order, 1_536, |s| s.track_mut(on.hardware).unwrap().midi_output = to("Drums", 0));
        assert_eq!(beside(&rig), still, "{order:?}");
        assert!(!rig.wire.received_on(&port("Synth")).contains(&vec![0xB0, 123, 0]), "{order:?}: no All Notes Off on the shared channel");
    }
}
