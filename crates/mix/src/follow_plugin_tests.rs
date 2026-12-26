//! What hosted plug-ins are told while transit follows an external clock (ADR 0043, clock follow
//! slice 2): the followed tempo (the block's own rate), the musical position from the followed
//! position, and playing. Driven directly: the engine renders blocks whose musical span
//! (`follow_span`) is the followed tempo's share of the saved one; an instrument records every
//! transport it is given.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::tests::PlanRig;
use std::sync::Mutex;
use transit_model::Insert;
use transit_time::TempoMap;

const BLOCK: usize = 256;

/// An insert that passes audio through and records each transport it is told.
struct Recorder(Arc<Mutex<Vec<Transport>>>);

impl Plugin for Recorder {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(0.0)
    }
    fn set_transport(&mut self, t: &Transport) {
        if let Ok(mut seen) = self.0.try_lock() {
            seen.push(*t);
        }
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    // Never suspended on a silent block: told the transport every block.
    fn process_status(&self) -> ProcessStatus {
        ProcessStatus::Continue
    }
}

/// The transports the instrument of an instrument track of a 120 BPM session is told over `blocks` blocks
/// from session sample `from`, each covering `span` session samples (`None`: not following).
fn told(from: Samples, span: Option<i64>, blocks: usize) -> Vec<Transport> {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    // The instrument slot: the track's inserts and MIDI effect stages are given the same transport.
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("macro_oscillator"));
    let seen = Arc::new(Mutex::new(Vec::with_capacity(blocks + 4)));
    let mut rig = PlanRig::new(BLOCK).fake(t, INSTRUMENT_SLOT, Recorder(Arc::clone(&seen)));
    rig.publish(&s);
    let mut pos = from;
    for _ in 0..blocks {
        rig.eng.follow_span = span;
        rig.render(pos);
        pos += span.unwrap_or(BLOCK as i64);
    }
    let seen = seen.lock().unwrap().clone();
    assert!(seen.len() >= blocks, "the insert was told {} transports in {blocks} blocks", seen.len());
    seen[seen.len() - blocks..].to_vec()
}

/// Followed at 180 and at 60 against the saved 120, from bar 3 and from inside a beat: every block
/// tells the plug-in the followed tempo, the musical position of its first frame (the followed
/// position in quarters, its bar and bar start) and playing; and the position a plug-in computes by
/// advancing a block at that tempo is the next block's position, so a tempo-synced delay, LFO or
/// arpeggiator runs on without a jump. Not following (the control): the saved tempo, 120.
#[test]
fn plugins_are_told_the_followed_tempo_and_position_with_no_jump_between_blocks() {
    let plain = told(0, None, 8);
    assert!(plain.iter().all(|t| t.playing && t.tempo == 120.0), "not following: the saved tempo");
    for (what, span, bpm) in [("180", BLOCK as i64 * 3 / 2, 180.0), ("60", BLOCK as i64 / 2, 60.0)] {
        for from in [2 * 96_000, 2 * 96_000 + 7_777] {
            let seen = told(from, Some(span), 400);
            for (k, t) in seen.iter().enumerate() {
                let pos = from + k as i64 * span;
                assert!(t.playing, "{what}: block {k} not playing");
                assert!((t.tempo - bpm).abs() < 1e-9, "{what}: block {k} told {} BPM", t.tempo);
                assert!(
                    (t.quarters - pos as f64 / 24_000.0).abs() < 1e-9,
                    "{what}: block {k} at {} quarters, the followed position is {}",
                    t.quarters,
                    pos as f64 / 24_000.0
                );
                let bar = pos / 96_000;
                assert_eq!((t.bar, t.bar_start), (bar, bar as f64 * 4.0), "{what}: block {k}'s bar");
            }
            for (k, w) in seen.windows(2).enumerate() {
                let next = w[0].advanced(BLOCK, 48_000.0);
                assert!(
                    (next.quarters - w[1].quarters).abs() < 1e-9,
                    "{what}: from block {k} the plug-in's beat jumps by {}",
                    w[1].quarters - next.quarters
                );
                assert_eq!(next.bar, w[1].bar, "{what}: block {k}'s advanced bar");
            }
        }
    }
}

/// An insert that reports `latency` samples of processing latency and passes audio through.
struct Latent(usize);

impl Plugin for Latent {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        Some(0.0)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn latency(&self) -> usize {
        self.0
    }
    fn process_status(&self) -> ProcessStatus {
        ProcessStatus::Continue
    }
}

/// A tempo-synced insert after a latent one (#866) is told the transport of the audio it receives:
/// the block's position less the latency upstream, not the block's position. The audio after a
/// 480-sample latent insert is 480 samples behind the block, so a tempo-synced effect there must
/// not run ahead by that much. Not following: the saved tempo, so only the position is shifted.
#[test]
fn an_insert_after_a_latent_insert_is_told_the_transport_of_the_audio_it_gets() {
    const LATENCY: usize = 480;
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("macro_oscillator"));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("compressor"));
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("compressor"));
    let seen = Arc::new(Mutex::new(Vec::with_capacity(64)));
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, Latent(LATENCY)).fake(t, 1, Recorder(Arc::clone(&seen)));
    rig.publish(&s);
    let mut pos: i64 = 2 * 96_000;
    for _ in 0..40 {
        rig.render(pos);
        pos += BLOCK as i64;
    }
    let seen = seen.lock().unwrap().clone();
    let last = seen.last().copied().expect("the insert after the latent one was never told a transport");
    let block = pos - BLOCK as i64;
    assert_eq!(
        last.samples,
        block - LATENCY as i64,
        "the insert after the latent one is told sample {}, the audio it gets is at {}",
        last.samples,
        block - LATENCY as i64
    );
    assert!((last.quarters - (block - LATENCY as i64) as f64 / 24_000.0).abs() < 1e-9, "quarters {}", last.quarters);
}

/// A bypassed latent insert passes its audio through undelayed (its latency is not counted), so the
/// insert after it is told the block's own transport: bypassing the latent insert removes the shift (#866).
#[test]
fn a_bypassed_latent_insert_adds_no_shift_to_the_transport_after_it() {
    const LATENCY: usize = 480;
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("macro_oscillator"));
    let mut latent = Insert::new("compressor");
    latent.bypass = true;
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(latent);
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("compressor"));
    let seen = Arc::new(Mutex::new(Vec::with_capacity(64)));
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, Latent(LATENCY)).fake(t, 1, Recorder(Arc::clone(&seen)));
    rig.publish(&s);
    let mut pos: i64 = 2 * 96_000;
    for _ in 0..40 {
        rig.render(pos);
        pos += BLOCK as i64;
    }
    let seen = seen.lock().unwrap().clone();
    let last = seen.last().copied().expect("the insert after the bypassed one was never told a transport");
    let block = pos - BLOCK as i64;
    assert_eq!(last.samples, block, "a bypassed latent insert shifted the transport: told sample {}", last.samples);
}
