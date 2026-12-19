//! RIG FINDING 2 (2026-12-17, the maintainer on the e70b2fa6 rig build): "when i stop the digitakt
//! and its on an audio sample waveform i get a BUZZZZ like its looping real fast on a small section
//! of audio". Through the real callback (the slice 1 harness) on the three device conditions of
//! `follow_join_tests` (48 kHz/256 map; 44.1 kHz nominal, true 45,115 Hz, 128-frame callbacks, map
//! AND entry): a 120 BPM session with a two-bar audio clip at bar 2, followed at 120; the master's
//! Stop lands while the followed position is inside the clip, on a block boundary and mid-block.
//! After the Stop the output is what a local Stop at the same block renders, then silence.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_join_tests::DEVICES;
use super::follow_tests::{BASE, Ev, Run};
use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};

type Device = (u32, usize, f64, Presentation);

const SOURCE: SourceId = SourceId(734);
const BAR: i64 = 96_000;
const PERIOD: f64 = 60e9 / (24.0 * 120.0);

/// A 120 BPM session, click off, one mono audio track with a two-bar clip at bar 2 whose samples
/// are all nonzero (a slow ramp from 0.25).
fn session() -> Session {
    let mut s = Session { tempo: transit_time::TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ramp = (0..2 * BAR).map(|i| 0.25 + (i as f32) / (8.0 * BAR as f32)).collect();
    s.pool.insert(SOURCE, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "loop", SOURCE, 0, BAR, 2 * BAR));
    s
}

fn run_on(device: Device) -> Run {
    let (rate, callback, actual, clock) = device;
    let mut run = Run::with_device(clock, session(), rate);
    run.callback = callback;
    super::external::FRAME_NS.set(Some(1e9 / actual));
    run
}

/// The master at 120: Clocks from `BASE`, its Start 1 ms before the Clock at 0.5 s, the `events`
/// (seconds from `BASE`), Clocks for 7 s.
fn master(events: &[(f64, Ev)]) -> Vec<(u64, Ev)> {
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + 7e9 {
        if !started && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += PERIOD;
    }
    out.extend(events.iter().map(|&(s, e)| (BASE + (s * 1e9) as u64, e)));
    out.sort_by_key(|(at, _)| *at);
    out
}

/// Renders `script` until 1.5 s after `stop` (host time); with `local`, transit's own Stop at the
/// first block presented at or after `stop`. Returns the run and the output frame of the first block
/// rendered stopped.
fn stopped_by(device: Device, script: &[(u64, Ev)], stop: u64, local: bool) -> (Run, usize) {
    let mut run = run_on(device);
    let mut first = None;
    let mut asked = false;
    while run.presented_at(run.next_frame()) < stop + 1_500_000_000 {
        if local && !asked && run.presented_at(run.next_frame()) >= stop {
            run.control.stop().unwrap();
            asked = true;
        }
        let before = run.left.len();
        let was = run.audio.transport.playing;
        run.block(script, false);
        if first.is_none() && was && !run.audio.transport.playing {
            first = Some(before);
        }
    }
    (run, first.expect("never stopped"))
}

/// The master's Stop inside the clip: from the block it stopped in, the output is exactly what a
/// local Stop at that block renders, and silent 0.1 s later.
#[test]
fn a_masters_stop_inside_an_audio_clip_renders_what_a_local_stop_does_then_silence() {
    for device in DEVICES {
        let block_ns = device.1 as f64 * 1e9 / device.2;
        // Inside the clip (bar 2 is 2 s after the Start at 120): on a block boundary and mid-block.
        for offset in [0.0, 0.5] {
            let stop = BASE + 3_200_000_000 + (offset * block_ns) as u64;
            let what = format!("{device:?}, Stop {offset} block into a block");
            let script = master(&[]);
            let mut with_stop = script.clone();
            with_stop.push((stop, Ev::Stop));
            with_stop.sort_by_key(|(at, _)| *at);
            let (followed, from) = stopped_by(device, &with_stop, stop, false);
            let quiet = from + (0.1 * device.0 as f64) as usize;
            let loud: Vec<usize> = (quiet..followed.left.len()).filter(|&f| followed.left[f] != 0.0).collect();
            assert!(
                loud.is_empty(),
                "{what}: {} nonzero frames after the master's Stop, the first {:?} (values {:?})",
                loud.len(),
                &loud[..loud.len().min(4)],
                loud.iter().take(4).map(|&f| followed.left[f]).collect::<Vec<_>>()
            );
            // The same block stopped by transit's own Stop (the master runs on).
            let (local, from_local) = stopped_by(device, &script, followed.presented_at(from as u64), true);
            assert_eq!(from_local, from, "{what}: the local Stop's block");
            let n = (followed.left.len() - from).min(local.left.len() - from);
            let differ = (from..from + n).find(|&f| followed.left[f] != local.left[f]);
            assert!(
                differ.is_none(),
                "{what}: the followed Stop renders {:?} where a local Stop renders {:?}",
                differ.map(|f| followed.left[f]),
                differ.map(|f| local.left[f])
            );
        }
    }
    super::external::FRAME_NS.set(None);
}
