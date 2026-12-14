//! #818 on the external MIDI path: a track inside a soloed group sends its clip notes, as a track
//! inside a soloed group is heard in the mix; a track outside the group is soloed out; a mute
//! beats the group's solo; an inactive group's solo solos nothing. The members' own solo buttons
//! are never set.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_model::{ChannelFormat, Clip, ClipId, MidiOutChannel, MidiOutPort, TrackId, TrackKind};

/// A group `G` holding the bare MIDI-out track `In`, and `Out` outside it; each track has a note
/// at frame 0 for its own port channel.
fn session() -> (Session, TrackId, TrackId, TrackId) {
    let mut s = Session::default();
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("G"));
    let mut add = |name: &str, channel: u8, clip: u64| {
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some(name));
        // Playback does not depend on the sequence crate; the clip's sequence comes from its JSON.
        let seq = serde_json::from_value(serde_json::json!({"notes": [
            {"pitch": 60, "velocity": 100, "release_velocity": 64, "channel": 0, "start": 0, "length": transit_time::TICKS_PER_QUARTER},
        ], "ctrls": []}))
        .unwrap();
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(clip), "phrase", 0, 4 * 24_000, seq));
        track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::Channel(channel), offset_ms: 0.0 };
        t
    };
    let inside = add("In", 0, 1);
    let outside = add("Out", 1, 2);
    s.track_mut(inside).unwrap().folder = Some(g);
    (s, g, inside, outside)
}

/// The tracks whose note-on went out in the first block.
fn sent(s: &Session) -> Vec<u64> {
    let (out, mut rx) = crate::player::midi_out::test_ring(1024);
    let mut external = External::new(out);
    let block = Block {
        playing: true,
        position: 0,
        frames: 64,
        host_ns: Some(1_000_000_000),
        delay_ns: 0,
        ns_per_frame: 1e9 / 48_000.0,
        plan: PlanGeneration::from_raw(1),
    };
    external.block(s, block);
    let mut ons = Vec::new();
    while let Ok(e) = rx.pop() {
        if e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90 {
            ons.push(e.track);
        }
    }
    ons.sort_unstable();
    ons
}

#[test]
fn a_track_inside_a_soloed_group_sends_and_one_outside_does_not() {
    let (s, g, inside, outside) = session();
    assert_eq!(sent(&s), [inside.0, outside.0], "nothing soloed: both play");
    let mut soloed = s.clone();
    soloed.track_mut(g).unwrap().mixer.solo = true;
    assert_eq!(sent(&soloed), [inside.0], "G soloed: its member plays, the track outside is soloed out");
    assert!(!soloed.track(inside).unwrap().mixer.solo, "the member's own solo is not set");
    let mut muted = soloed.clone();
    muted.track_mut(inside).unwrap().mixer.mute = true;
    assert!(sent(&muted).is_empty(), "a mute beats the group's solo");
    // An inactive group's solo solos nothing: with nothing else soloed both play, as in the mix,
    // which counts only active tracks' solos.
    let mut inactive = soloed.clone();
    inactive.track_mut(g).unwrap().inactive = true;
    assert_eq!(sent(&inactive), [inside.0, outside.0], "an inactive group's solo solos nothing");
    // With another track soloed as well, the inactive group's member stays soloed out.
    inactive.track_mut(outside).unwrap().mixer.solo = true;
    assert_eq!(sent(&inactive), [outside.0], "an inactive group's solo does not open its member");
    // An inactive soloed track that is not a group: the same.
    let mut gone = s.clone();
    gone.track_mut(g).unwrap().folder = None;
    gone.track_mut(g).unwrap().kind = TrackKind::Audio;
    gone.track_mut(g).unwrap().mixer.solo = true;
    gone.track_mut(g).unwrap().inactive = true;
    assert_eq!(sent(&gone), [inside.0, outside.0], "an inactive soloed track solos nothing");
}

/// A mute beats solo on the external MIDI path as in the mix: the member's own mute, a muted group
/// around it at any depth, and its VCA's mute each silence its hardware notes, whether or not the
/// group is soloed. A muted group does not reach a track outside it.
#[test]
fn a_member_mute_a_group_mute_at_any_depth_and_a_vca_mute_silence_the_hardware_member() {
    let (mut s, g, inside, outside) = session();
    // An outer group around G: the member sits two folders down.
    let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Outer"));
    s.track_mut(g).unwrap().folder = Some(outer);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(inside).unwrap().mixer.vca = Some(vca.0);
    type Edit = fn(&mut Session, [TrackId; 4]);
    let mutes: [(&str, Edit); 3] = [
        ("G muted", |s, [g, ..]| s.track_mut(g).unwrap().mixer.mute = true),
        ("the outer group muted", |s, [_, outer, ..]| s.track_mut(outer).unwrap().mixer.mute = true),
        ("its VCA muted", |s, [.., vca, _]| s.track_mut(vca).unwrap().mixer.mute = true),
    ];
    for (what, mute) in mutes {
        for solo in [false, true] {
            let mut x = s.clone();
            mute(&mut x, [g, outer, vca, inside]);
            x.track_mut(g).unwrap().mixer.solo = solo;
            let want: &[u64] = if solo { &[] } else { &[outside.0] };
            assert_eq!(sent(&x), want, "{what}, G soloed: {solo}");
        }
    }
}

/// A VCA's Solo plays its assigned tracks on the external MIDI path too, without writing their own
/// solos; a mute still beats it; an inactive VCA's solo solos nothing; a group on a soloed VCA plays
/// its members.
#[test]
fn a_track_on_a_soloed_vca_sends_and_one_off_it_does_not() {
    let (mut s, g, inside, outside) = session();
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(outside).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().mixer.solo = true;
    assert_eq!(sent(&s), [outside.0], "the VCA's track plays, the other is soloed out");
    assert!(!s.track(outside).unwrap().mixer.solo, "its own solo is not set");
    let mut muted = s.clone();
    muted.track_mut(outside).unwrap().mixer.mute = true;
    assert!(sent(&muted).is_empty(), "its own mute beats the VCA's solo");
    let mut off = s.clone();
    off.track_mut(vca).unwrap().inactive = true;
    assert_eq!(sent(&off), [inside.0, outside.0], "an inactive VCA's solo solos nothing");
    let mut on_group = s.clone();
    on_group.track_mut(outside).unwrap().mixer.vca = None;
    on_group.track_mut(g).unwrap().mixer.vca = Some(vca.0);
    assert_eq!(sent(&on_group), [inside.0], "a group on the soloed VCA plays its member");
}

/// Ruling under #818: a muted VCA assigned to a group also silences the group's hardware members
/// (the member itself is on no VCA), soloed or not, so a VCA that is both soloed and muted cannot
/// open hardware through the very folder it silences. A track outside the group is not reached.
#[test]
fn a_muted_vca_on_a_group_silences_the_groups_hardware_members() {
    let (mut s, g, inside, outside) = session();
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    s.track_mut(g).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(vca).unwrap().mixer.mute = true;
    assert_eq!(sent(&s), [outside.0], "the group's VCA muted: its member is silent, the track outside plays");
    s.track_mut(vca).unwrap().mixer.solo = true;
    assert!(sent(&s).is_empty(), "the VCA soloed and muted: its group's member stays silent, the outside track is soloed out");
    s.track_mut(vca).unwrap().inactive = true;
    s.track_mut(vca).unwrap().mixer.solo = false;
    assert_eq!(sent(&s), [outside.0], "an inactive VCA's stored mute still applies");
}
