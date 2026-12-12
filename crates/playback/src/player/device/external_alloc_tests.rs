#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The external MIDI sender (#61, `External::block_owned`) on the audio thread allocates nothing in
//! any callback while its clips send notes and controllers: a bare MIDI-out track and an External
//! Instrument track, through the real Player's callback, across a Locate and loop wraps. The clips
//! are dense enough that every playing callback has events due (a controller every 375 samples, a
//! callback is 512 frames); what is asserted is each callback's zero allocation and the totals
//! sent, not each callback's sends. The output thread runs on a stepped clock; the callbacks are
//! stamped by frame.
use super::*;
use crate::player::midi_out::stepped::{self, MidiClock};
use transit_midi_io::fake::Fake;
use transit_model::{ChannelFormat, Clip, ClipId, Insert, MidiOutChannel, MidiOutPort, MidiOutput, TrackKind};
use transit_rt::testing::measure;

const QUARTER: i64 = 24_000;
const T0: u64 = 1_000_000_000;
/// Interleaved stereo: 512 frames a callback.
const FRAMES: usize = 512;

/// A clip of four quarters: a note every eighth (a sixteenth long) and a controller every 1/64
/// (375 samples, less than a callback), so every playing callback has events due.
fn dense_clip(id: u64, channel: u8) -> Clip {
    let ppq = transit_time::TICKS_PER_QUARTER;
    let notes: Vec<_> = (0..8i64)
        .map(|k| serde_json::json!({"pitch": 60 + k, "velocity": 100, "release_velocity": 64, "channel": channel, "start": k * ppq / 2, "length": ppq / 4}))
        .collect();
    let ctrls: Vec<_> =
        (0..4 * 64i64).map(|k| serde_json::json!({"tick": k * ppq / 64, "channel": channel, "kind": {"Cc": 1}, "value": k % 128})).collect();
    // Playback does not depend on the sequence crate; the clip's sequence comes from its JSON.
    let seq = serde_json::from_value(serde_json::json!({"notes": notes, "ctrls": ctrls})).unwrap();
    Clip::midi(ClipId(id), "dense", 0, 4 * QUARTER, seq)
}

fn session(fake: &Fake) -> (Session, [TrackId; 2]) {
    let key = fake.add_output("Synth OUT");
    let port = MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() };
    let mut s = Session::default();
    s.edit.click = false;
    let bare = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let device = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    for (k, t) in [bare, device].into_iter().enumerate() {
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(dense_clip(k as u64 + 1, k as u8));
        track.midi_output = MidiOutput::External { port: port.clone(), channel: MidiOutChannel::Channel(k as u8), offset_ms: 0.0 };
    }
    s.track_mut(device).unwrap().instrument = Some(Insert::external("In 1-2"));
    (s, [bare, device])
}

#[test]
fn the_external_midi_sender_allocates_nothing_while_dense_clips_send_across_a_locate_and_loop_wraps() {
    let fake = Fake::default();
    let (s, tracks) = session(&fake);
    let (mut player, access, _clock) = Player::prepare(Arc::new(s), 48_000, transit_model::IoMap::default()).unwrap();
    let clock = MidiClock::new(T0);
    let _stepped = stepped::install(&clock);
    player.midi.get_mut().as_mut().unwrap().enable(fake.io());
    let mut callback = DeviceOutput::new(access, &player, 2);
    transit_rt::testing::stall::until("the destinations open", || {
        player.service().unwrap();
        let status = player.midi_status().unwrap().output;
        tracks.iter().all(|t| status.track(*t) == Some(&crate::player::midi_out::DestinationState::Connected))
    });
    crate::mark_audio_thread();
    crate::player::audio::FRAME_CLOCK_BASE.set(Some(T0));
    let mut block = [0.0f32; 2 * FRAMES];
    let mut played = 0u64;
    let mut run = |phase: &str, n: usize, callback: &mut DeviceOutput| {
        for k in 0..n {
            let ((), heap) = measure(|| callback.fill_f32(&mut block));
            if !heap.is_zero() {
                transit_mix::unmark_audio_thread();
                panic!("callback {k} ({phase}) allocated or freed while sending external MIDI: {heap:?}");
            }
            played += FRAMES as u64;
            // The output thread sends what is due by now (off the audio thread).
            clock.step_to(T0 + played * 1_000_000_000 / 48_000);
        }
    };
    run("stopped", 2, &mut callback);
    // A one-beat loop over the first quarter: a wrap about every 47 callbacks.
    player.play(0, None, Some(transit_time::Range { start: 0, end: QUARTER })).unwrap();
    run("looping", 150, &mut callback);
    player.play(QUARTER, None, None).unwrap();
    run("playing from the second beat", 20, &mut callback);
    player.locate(QUARTER / 3).unwrap();
    run("after a locate", 60, &mut callback);
    player.stop().unwrap();
    run("stopping", 4, &mut callback);
    crate::player::audio::FRAME_CLOCK_BASE.set(None);
    transit_mix::unmark_audio_thread();
    clock.settle();
    let sent = clock.sent();
    for channel in 0..2u8 {
        let ons = sent.iter().filter(|(_, m)| m[0] == 0x90 | channel).count();
        let ccs = sent.iter().filter(|(_, m)| m[0] == 0xB0 | channel && m[1] == 1).count();
        // About 232 callbacks of 512 frames played, a controller every 375 samples.
        assert!(ons >= 8 && ccs >= 200, "channel {channel}: {ons} notes and {ccs} controllers went out");
    }
    assert_eq!(player.midi_status().unwrap().output.dropped, 0, "nothing dropped: every event reached the ring");
}
