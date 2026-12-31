//! Multiband Dynamics' meter values reach the scope hub from a rendered strip (#448, ADR 0053
//! decision 6.2): an ordinary track, stereo and mono, and the master publish them (the two places
//! the renderer pushes a tap), and a bypassed insert publishes nothing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::float_cmp)]

use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_dsp::BandMeters;
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, SlotGen, create_instance,
    mark_audio_thread,
};
use transit_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};

const SR: u32 = 48_000;
const BLOCK: usize = 256;

/// A 1 kHz tone at a peak of 0.5 (left) and 0.25 (right, absent in mono) through the device, on
/// the track or on the master behind it: what the hub reads after half a second.
fn published(format: ChannelFormat, on_master: bool, bypass: bool) -> BandMeters {
    let target = RenderTarget { device: DeviceGeneration(3), sample_rate: SR, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, format, Some("Tone"));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let len = SR as usize * 2;
    let tone = |peak: f32| (0..len).map(|n| peak * (std::f32::consts::TAU * 1000.0 * n as f32 / SR as f32).sin()).collect::<Vec<f32>>();
    let channels = if format == ChannelFormat::Mono { vec![tone(0.5)] } else { vec![tone(0.5), tone(0.25)] };
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels })));
    let id = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(1), 0, 0, len as i64));
    let mut device = Insert::new("multiband_dynamics");
    device.bypass = bypass;
    // 8:1 above -16 dB: the tone's -6 dB is 10 dB over, so 8.75 dB of reduction in Mid.
    for (id, v) in [("depth", 100.0), ("mid_thr_down", -16.0), ("mid_ratio_down", 8.0)] {
        device.params.insert(id.into(), v);
    }
    let uid = device.uid.get();
    let at = if on_master { master } else { track };
    s.track_mut(at).unwrap().mixer.inserts[0] = Some(device);
    mark_audio_thread();
    MixEngine::force_serial(true);
    let mut mix = MixEngine::realtime(target);
    let mut pc = PlanCompiler::new(target, PlanLimits::default());
    let mut make = |spec: &InstanceSpec, _: SlotGen| create_instance(&spec.id, spec.state.as_deref(), SR as f32, BLOCK, spec.ch);
    let mut env = pc.compile(Arc::new(s), pc.active(), PlanGeneration::EMPTY.checked_next().unwrap(), &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    let hub = pc.scope_hub();
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    assert!(hub.set_enabled(at, uid, true));
    let mut pos = 0i64;
    // Half a second to settle, a read that clears the cells, then the blocks of one display frame.
    for blocks in [94, 4] {
        hub.band_meters(at, uid).expect("the insert has a tap");
        for _ in 0..blocks {
            mix.render_active(pos, BLOCK, &mut out);
            pos += BLOCK as i64;
        }
    }
    hub.band_meters(at, uid).expect("the insert has a tap")
}

fn near(got: f32, want: f32, within: f32, what: &str) {
    assert!((got - want).abs() <= within, "{what}: {got}, want {want}");
}

#[test]
fn a_rendered_strip_publishes_the_band_meters() {
    for (format, on_master) in [(ChannelFormat::Stereo, false), (ChannelFormat::Mono, false), (ChannelFormat::Stereo, true)] {
        let what = format!("{format:?}, on the master: {on_master}");
        let m = published(format, on_master, false);
        let right = if format == ChannelFormat::Mono { 0.5 } else { 0.25 };
        near(m.io[0][0], 0.5, 0.01, &format!("{what}: In left"));
        near(m.io[0][1], right, 0.01, &format!("{what}: In right"));
        let [boost, reduction, input, output] = m.bands[1];
        assert_eq!(boost, 0.0, "{what}: no upward ratio, no boost");
        near(reduction, 8.75, 0.5, &format!("{what}: Mid's reduction"));
        near(input, 0.5, 0.02, &format!("{what}: Mid's input"));
        near(20.0 * (input / output).log10(), 8.75, 0.75, &format!("{what}: Mid's output sits under its input by the reduction"));
        assert!(m.io[1][0] < 0.3, "{what}: Out left is turned down: {}", m.io[1][0]);
        assert!(m.bands[0][2] < 0.05 && m.bands[2][2] < 0.1, "{what}: the tone is in Mid: {:?}", m.bands);
    }
}

#[test]
fn a_bypassed_insert_publishes_no_band_meters() {
    for on_master in [false, true] {
        assert_eq!(published(ChannelFormat::Stereo, on_master, true), BandMeters::default(), "on the master: {on_master}");
    }
}
