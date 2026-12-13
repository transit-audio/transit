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
    let mut inactive = soloed.clone();
    inactive.track_mut(g).unwrap().inactive = true;
    inactive.track_mut(outside).unwrap().mixer.solo = true;
    assert_eq!(sent(&inactive), [outside.0], "an inactive group's solo solos nothing");
}
