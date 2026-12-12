#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The silent clock (no audio device opened) renders as a device callback does: its pass marks
//! the thread as the audio thread, so a session of four or more strips renders on the strip pool
//! (or in turn on that thread without render workers), not on the shared offline pool, and no
//! pass allocates.
use super::*;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
use transit_rt::testing::{count_this_thread, measure, thread_stats};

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

/// The real no-device path: `start_silent` runs its loop on a thread this test spawns, which is
/// counted from the start. After 100 passes over four strips the thread is marked as the audio
/// thread and allocated only the loop's own buffer, before its first pass. Passes are waited for
/// by count (`Fault::beats`), never by time.
#[test]
fn the_silent_clock_thread_is_the_audio_thread_and_allocates_only_its_buffer() {
    let (mut player, access, _clock) = Player::prepare(Arc::new(four_strips()), 48_000, transit_model::IoMap::default()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    player.start_silent(access, move |task| {
        std::thread::Builder::new().name("silent clock under test".into()).spawn(move || {
            count_this_thread(true);
            let before = thread_stats();
            task();
            let heap = thread_stats().since(before);
            let marked = crate::on_audio_thread();
            count_this_thread(false);
            let _ = tx.send((heap, marked));
        })
    });
    assert!(player.silent_worker.is_some(), "the silent clock started");
    let beats = Arc::clone(&player.fault);
    transit_rt::testing::stall::until("100 silent clock passes", || beats.beats.load(Ordering::Relaxed) >= 100);
    player.silent_stop.store(true, Ordering::Release);
    let worker = player.silent_worker.take().unwrap();
    worker.thread().unpark();
    worker.join().unwrap();
    let (heap, marked) = rx.recv().unwrap();
    assert!(marked, "the silent clock's passes mark their thread as the audio thread");
    assert_eq!((heap.allocs, heap.bytes), (1, 16_384 * 4), "only the loop's buffer was allocated on the silent clock: {heap:?}");
}

/// A panic in the silent clock's loop outside the render (the render catches its own) fails the
/// output as a render panic does: the Player reports a bug, playback stops, and the thread ends
/// cleanly instead of dying unseen (its thread is the audio thread, whose panics the engine's hook
/// only counts).
#[test]
fn a_panic_in_the_silent_clock_loop_fails_the_output_and_ends_the_thread_cleanly() {
    let (mut player, access, _clock) = Player::prepare(Arc::new(four_strips()), 48_000, transit_model::IoMap::default()).unwrap();
    player.start_silent(access, |task| std::thread::Builder::new().name("silent clock under test".into()).spawn(task));
    let fault = Arc::clone(&player.fault);
    transit_rt::testing::stall::until("the silent clock runs", || fault.beats.load(Ordering::Relaxed) >= 5);
    player.service().unwrap();
    player.play(0, None, None).unwrap();
    transit_rt::testing::stall::until("playing", || player.is_playing());
    assert_eq!(player.trouble(), None);
    fault.panic_in_silent_loop.store(true, Ordering::Release);
    let worker = player.silent_worker.take().unwrap();
    assert!(worker.join().is_ok(), "the silent clock's thread ends cleanly");
    assert!(!player.is_playing(), "playback stopped");
    assert_eq!(player.trouble(), Some(crate::OutputTrouble::Bug), "the Player reports the failure");
}
