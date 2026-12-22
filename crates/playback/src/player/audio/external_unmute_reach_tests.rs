//! A hardware track that becomes heard at the edges of what the output serves (#888): more tracks and
//! ports than it has room for.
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

/// Every port chased at once is taken by a jump; one port more holds a muted track with controllers
/// and a heard one with none. The heard one plays as soon as there is room, though it has nothing of
/// its own to restore.
#[test]
fn a_track_with_no_controllers_on_a_refused_port_plays_once_there_is_room() {
    let (mut s, mut tracks) = each_on_its_port(transit_mix::CHASE_PORTS + 1);
    let (muted, last) = tracks.last().unwrap().clone();
    mute(&mut s, muted, true);
    let notes = (0..12).map(|b| note(80 + b as u8, 0, 2 * BAR_T + b * 960 + 10, 480)).collect();
    let plain = add_track(&mut s, &last, CH1, Vec::new(), notes);
    let mut rig = served(s, &tracks);
    tracks.push((plain, last.clone()));
    rig.wire.route(&tracks.iter().map(|(t, p)| (t.0, p.clone(), CH1)).collect::<Vec<_>>());
    rig.pos = 2 * BAR + BAR / 2;
    rig.play(4 * BAR);
    rig.received();
    let got: Vec<u8> = attacks(&rig.wire.received_on(&last), 0).iter().map(|a| a.0).collect();
    assert!(got.ends_with(&[83, 84, 85, 86, 87]), "only the notes at the start may be withheld: {got:?}");
}

/// A track moved to a port that has no room to be chased yet: a note sounding at the move ended at the
/// old port and does not start at the new one when room is found; the next note plays on its state.
#[test]
fn a_note_sounding_at_a_move_to_a_refused_port_is_not_struck_when_there_is_room() {
    let (mut s, mut tracks) = each_on_its_port(transit_mix::CHASE_PORTS);
    tracks.iter().for_each(|(t, _)| mute(&mut s, *t, true));
    let ctrls = vec![ctrl(0, 0, CtrlKind::Program, 9)];
    let notes = vec![note(48, 0, 2 * BAR_T + 100, 3 * BAR_T), note(50, 0, 3 * BAR_T, 480)];
    let (old, new) = (port("Old"), port("New"));
    let track = add_track(&mut s, &old, CH1, ctrls, notes);
    tracks.push((track, old.clone()));
    let mut rig = served(s, &tracks);
    rig.wire.add_port("New");
    rig.pos = 2 * BAR;
    rig.play(2 * BAR + BAR / 2);
    tracks.last_mut().unwrap().1 = new.clone();
    rig.edit(|s| {
        s.tracks.iter_mut().for_each(|t| t.mixer.mute = false);
        s.track_mut(track).unwrap().midi_output = MidiOutput::External { port: new.clone(), channel: CH1, offset_ms: 0.0 };
    });
    rig.wire.route(&tracks.iter().map(|(t, p)| (t.0, p.clone(), CH1)).collect::<Vec<_>>());
    rig.play(4 * BAR);
    rig.received();
    let got: Vec<(u8, Option<u8>)> = attacks(&rig.wire.received_on(&new), 0).iter().map(|a| (a.0, a.1.program)).collect();
    assert_eq!(got, [(50, Some(9))]);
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
