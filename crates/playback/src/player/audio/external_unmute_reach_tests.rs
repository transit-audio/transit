//! A hardware track that becomes heard at the edges of what the output serves (#888): more tracks and
//! ports than it has room for, and a track moved to another port or channel while it plays.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_tests::*;
use super::*;
use transit_midi::CtrlKind;
use transit_model::{MidiOutChannel, MidiOutPort, TrackId};

const CH1: MidiOutChannel = MidiOutChannel::Channel(0);

/// `count` hardware tracks, each on a port of its own, channel 1: a patch at bar 1, another at bar 3
/// and a note on every beat from bar 3 on.
fn each_on_its_port(count: usize) -> (Session, Vec<(TrackId, MidiOutPort)>) {
    let mut s = Session::default();
    let tracks = (0..count)
        .map(|k| {
            let port = port(&format!("P{k}"));
            let ctrls = vec![ctrl(0, 0, CtrlKind::Program, 1), ctrl(2 * BAR_T, 0, CtrlKind::Program, 9)];
            let notes = (0..12).map(|b| note(60 + b as u8, 0, 2 * BAR_T + b * 960 + 10, 480)).collect();
            (add_track(&mut s, &port, CH1, ctrls, notes), port)
        })
        .collect();
    (s, tracks)
}

/// The real worker with every port of `tracks`, each track on its own.
fn served(s: Session, tracks: &[(TrackId, MidiOutPort)]) -> Rig {
    let mut rig = Rig::new(s, 512);
    let routes: Vec<_> = tracks
        .iter()
        .take(MAX_DESTINATIONS)
        .map(|(t, p)| {
            rig.wire.add_port(&p.name);
            (t.0, p.clone(), CH1)
        })
        .collect();
    rig.wire.route(&routes);
    rig
}

/// More ports than are chased at once, all opened by one edit, by Play and by a loop wrap: on every
/// port each note goes on its patch, or is withheld and reported; the ports beyond the room follow.
#[test]
fn a_port_beyond_those_chased_at_once_never_plays_a_note_on_the_wrong_state() {
    for cause in ["unmute", "play", "wrap"] {
        let (mut s, tracks) = each_on_its_port(transit_mix::CHASE_PORTS + 20);
        let silent = |s: &mut Session, on: bool| tracks.iter().for_each(|(t, _)| mute(s, *t, on));
        silent(&mut s, cause == "unmute");
        let mut rig = served(s, &tracks);
        rig.pos = if cause == "wrap" { 4 * BAR } else { 2 * BAR + BAR / 2 };
        if cause == "wrap" {
            rig.play(5 * BAR);
            rig.wrap(2 * BAR + BAR / 2, 5 * BAR);
        }
        let before: Vec<usize> = tracks.iter().map(|(_, p)| rig.wire.received_on(p).len()).collect();
        if cause == "unmute" {
            rig.play(2 * BAR + BAR / 2 + 512);
            rig.edit(|s| silent(s, false));
        }
        rig.play(4 * BAR);
        rig.received();
        for (k, (_, p)) in tracks.iter().enumerate() {
            let got = attacks(&rig.wire.received_on(p), 0);
            let new = attacks(&rig.wire.received_on(p)[if cause == "wrap" { before[k] } else { 0 }..], 0).len();
            assert!(new >= 3, "{cause}, port {k}: only the notes at the start may be withheld: {new}");
            assert!(
                got.iter().all(|(_, d)| d.program == Some(9)),
                "{cause}, port {k}: {:?}",
                got.iter().map(|g| (g.0, g.1.program)).collect::<Vec<_>>()
            );
        }
    }
}

/// More hardware tracks than the output serves: a track past them sends nothing, and its notes are
/// counted and said; its later patch is not taken for a served track of its channel; it plays, on its
/// state, once a track before it leaves room.
#[test]
fn a_track_beyond_those_served_sends_nothing_and_says_so_until_there_is_room() {
    let (mut s, mut tracks) = each_on_its_port(MAX_DESTINATIONS);
    let notes = vec![note(90, 0, 2 * BAR_T + 2_000, 480), note(91, 0, 4 * BAR_T, 480)];
    let last = add_track(&mut s, &tracks[0].1, CH1, vec![ctrl(2 * BAR_T + 5, 0, CtrlKind::Program, 77)], notes);
    let mut rig = served(s, &tracks);
    rig.pos = 2 * BAR + BAR / 4;
    rig.play(3 * BAR + BAR / 2);
    rig.received();
    let first = attacks(&rig.wire.received_on(&tracks[0].1), 0);
    assert!(first.iter().all(|(key, d)| *key < 90 && d.program == Some(9)), "the served track on its own patch: {first:?}");
    assert!(!first.is_empty());
    let said = rig.wire.withheld_on();
    assert!(said.iter().any(|w| w.track == last && w.label.is_empty()), "the unserved track is reported: {said:?}");
    // Track 2 goes: the last one has room, on the port it shares with the first.
    let gone = tracks.remove(1).0;
    rig.edit(|s| s.track_mut(gone).unwrap().inactive = true);
    let mut routes: Vec<_> = tracks.iter().map(|(t, p)| (t.0, p.clone(), CH1)).collect();
    routes.push((last.0, tracks[0].1.clone(), CH1));
    rig.wire.route(&routes);
    rig.play(4 * BAR + BAR / 4);
    rig.received();
    let after = attacks(&rig.wire.received_on(&tracks[0].1), 0);
    let own = after.iter().find(|a| a.0 == 91).unwrap();
    assert_eq!(own.1.program, Some(77), "its own patch, before its first note");
}

/// The hardware track moved, while it plays, to `to`: the output's destinations change `table` blocks
/// and the plan `plan` blocks after bar 4. Its notes from there on at the new place, each with the
/// state there.
fn moved(to: (&str, u8), table: i64, plan: i64) -> Vec<(u8, Device)> {
    let notes = (0..12).map(|k| note(70 + k, 0, 3 * BAR_T + i64::from(k) * 41, 20)).collect();
    let (s, on) = sequences(notes);
    let mut rig = Rig::new(s, 512);
    let (port, channel) = (port(to.0), MidiOutChannel::Channel(to.1));
    if to.0 != "Synth" {
        rig.wire.add_port(to.0);
    }
    rig.play(3 * BAR);
    let mut changes = [(table, true), (plan, false)];
    changes.sort_unstable();
    for (at, is_table) in changes {
        rig.play(3 * BAR + at * 512);
        if is_table {
            rig.wire.route(&[(on.hardware.0, port.clone(), channel)]);
        } else {
            rig.edit(|s| s.track_mut(on.hardware).unwrap().midi_output = MidiOutput::External { port: port.clone(), channel, offset_ms: 0.0 });
        }
    }
    rig.play(4 * BAR + BAR / 4);
    rig.received();
    attacks(&rig.wire.received_on(&port), to.1)
}

/// Whatever is played at the new place is on the state written before it.
fn on_its_state(to: (&str, u8), table: i64, plan: i64) {
    let got = moved(to, table, plan);
    assert!(got.iter().any(|a| a.0 == 64), "the bar-5 note plays: {:?}", got.iter().map(|a| a.0).collect::<Vec<_>>());
    for (key, d) in &got {
        assert_eq!((d.program, d.bank), (Some(9), [Some(1), Some(2)]), "{to:?}, table {table}, plan {plan}: note {key}");
        from_bar_3(d);
    }
}

#[test]
fn a_track_moved_to_another_port_while_playing_gets_its_state_there() {
    on_its_state(("Drums", 0), 0, 0);
}

#[test]
fn a_track_moved_to_another_channel_while_playing_gets_its_state_there() {
    on_its_state(("Synth", 4), 0, 0);
}

/// The output's destinations change before the plan does: the old plan's notes go to the new port.
/// Known defect: the output thread takes its destinations from control apart from the plan the audio
/// thread adopts, and an event names no port, so nothing tells whose port it was meant for.
#[test]
#[ignore = "known defect (#888): destinations and plan change at different instants"]
fn a_moved_track_plays_nothing_on_the_new_port_before_its_state() {
    on_its_state(("Drums", 0), 0, 8);
}

/// The plan changes before the output's destinations do: the chase goes while the old port is served.
/// Known defect, as the one above.
#[test]
#[ignore = "known defect (#888): destinations and plan change at different instants"]
fn a_track_moved_by_the_plan_first_still_gets_its_state_on_the_new_port() {
    on_its_state(("Drums", 0), 8, 0);
}

/// As the two above, for a channel of the same port.
#[test]
fn a_track_moved_to_another_channel_in_either_order_gets_its_state_there() {
    on_its_state(("Synth", 4), 0, 8);
    on_its_state(("Synth", 4), 8, 0);
}
