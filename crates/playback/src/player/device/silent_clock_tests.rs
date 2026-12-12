#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The silent clock (no audio device opened) renders as a device callback does: its pass marks
//! the thread as the audio thread, so a session of four or more strips renders them in turn on
//! that thread, not on the shared offline pool, and no pass allocates.
use super::*;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
use transit_rt::testing::measure;

/// Four stereo audio tracks, each playing a constant 0.25 for a second.
fn four_strips() -> Session {
    let mut s = Session::default();
    s.edit.click = false;
    for k in 0..4u64 {
        let src = SourceId(100 + k);
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]; 2] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "dc", src, 0, 0, 48_000));
    }
    s
}

#[test]
fn a_silent_clock_pass_renders_four_strips_as_the_audio_thread_without_allocating() {
    let (player, access, _clock) = Player::prepare(Arc::new(four_strips()), 48_000, transit_model::IoMap::default()).unwrap();
    let mut callback = DeviceOutput::new(access, &player, 2);
    // The test thread starts unmarked, as the silent clock's thread does.
    transit_mix::unmark_audio_thread();
    let mut data = [0.0f32; 2 * 512];
    let mut heard = false;
    for pass in 0..100 {
        if pass == 1 {
            player.service().unwrap();
            player.play(0, None, None).unwrap();
        }
        let ((), heap) = measure(|| callback.silent_block(&mut data));
        if !heap.is_zero() {
            transit_mix::unmark_audio_thread();
            panic!("silent clock pass {pass} allocated or freed: {heap:?}");
        }
        heard |= data.iter().any(|x| x.abs() > 0.1);
    }
    assert!(crate::on_audio_thread(), "the silent clock's thread is the audio thread");
    transit_mix::unmark_audio_thread();
    assert!(heard, "the four strips rendered");
}
