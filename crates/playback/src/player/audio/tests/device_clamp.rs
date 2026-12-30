//! The device callback's last step: every sample handed to the device is a finite number within
//! full scale. A value that is not one can be made after the mix's own checks (Mono folding two
//! channels at the float limit overflows to infinity, and the switch's ramp then multiplies
//! infinity by zero); the clamp to full scale passes the one unchanged and makes a full-scale
//! sample of the other, so both are mapped to silence.
//! Offline: the callback fills memory, no device.
use super::*;
use transit_audio_io::AudioBuffer;
use transit_model::{ChannelFormat, Clip, Insert, IoMap, Route, SourceAudio, SourceId, TrackId, TrackKind};

const SR: usize = 48_000;
const CALLBACK: usize = 480;
const LOUD_ID: &str = "clap:test.device-clamp";

/// A plug-in that writes the largest finite sample to every channel.
struct Loud;

impl transit_dsp::Plugin for Loud {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        transit_dsp::plugin_info("gain").unwrap()
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::MAX));
    }
}

/// A stereo track playing four seconds to Main with [`Loud`] in its first slot.
fn loud_session() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let len = SR * 4;
    let src = SourceId(s.next_id + 10_000);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR as u32, channels: vec![vec![0.0; len]; 2] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", src, 0, 0, len as i64));
    track.mixer.inserts[0] = Some(Insert::new(LOUD_ID));
    (s, t)
}

/// `session` playing on a device with `channels` outputs: five callbacks, Mono switched on, five
/// more, Mono switched off, five more. Everything the callbacks wrote, interleaved.
fn through_the_mono_switch(session: Session, loud: TrackId, channels: usize) -> Vec<f32> {
    let io = IoMap::for_device("test", "test", 0, channels as u16);
    let (mut control, mut audio, shared) = fixture_on(48_000, 48_000, Arc::new(Session::default()), 1, channels as u16, Some(io));
    let mut own = |spec: &InstanceSpec, generation: SlotGen| {
        if (spec.track, spec.slot) == (loud, 0) { Some(NewInstance { plugin: Box::new(Loud), refused_state: false }) } else { make(spec, generation) }
    };
    let mut written = Vec::new();
    let callbacks = |audio: &mut Audio, n: usize, written: &mut Vec<f32>| {
        for _ in 0..n {
            // A value no callback may leave: out of range, so an unwritten sample is seen too.
            let mut out = vec![9.0f32; CALLBACK * channels];
            audio.fill(&mut out, channels, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
            written.extend_from_slice(&out);
        }
    };
    callbacks(&mut audio, 1, &mut Vec::new());
    control.service(&mut own);
    control.request(Arc::new(session), None).unwrap();
    control.service(&mut own);
    callbacks(&mut audio, 1, &mut Vec::new());
    control.service(&mut own);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    callbacks(&mut audio, 5, &mut written);
    shared.monitor.set_mono(true);
    callbacks(&mut audio, 5, &mut written);
    shared.monitor.set_mono(false);
    callbacks(&mut audio, 5, &mut written);
    control.retire(audio.plans, audio.actions);
    written
}

fn assert_device_range(written: &[f32], what: &str) {
    let not_numbers = written.iter().filter(|x| x.is_nan()).count();
    assert_eq!(not_numbers, 0, "{what}: {not_numbers} of {} samples handed to the device are not numbers", written.len());
    assert!(written.iter().all(|x| (-1.0..=1.0).contains(x)), "{what}: every sample is within full scale");
    assert!(written.iter().any(|x| x.abs() == 1.0), "{what}: the loud track reaches the device, clamped");
}

/// The device's first channel over callbacks `from..to` of what [`through_the_mono_switch`] wrote.
fn left(written: &[f32], channels: usize, from: usize, to: usize) -> Vec<f32> {
    written[from * CALLBACK * channels..to * CALLBACK * channels].chunks(channels).map(|frame| frame[0]).collect()
}

/// While Mono is on, the two channels at the float limit add up to infinity. That is silence at
/// the device, not a block of full-scale samples; with Mono off the finite samples are clamped
/// to full scale as ever. (Callbacks 0..5 stereo, 5..10 Mono, 10..15 stereo; the switch ramps
/// inside its first callback.)
fn assert_an_overflow_is_silence(written: &[f32], channels: usize, what: &str) {
    let mono = left(written, channels, 7, 10);
    let loud = mono.iter().filter(|x| **x != 0.0).count();
    assert_eq!(loud, 0, "{what}: {loud} of {} samples of the overflowing Mono sum reached the device (first {:?})", mono.len(), mono.first());
    for (from, to) in [(2, 5), (12, 15)] {
        assert!(
            left(written, channels, from, to).iter().all(|x| *x == 1.0),
            "{what}: callbacks {from}..{to}, finite samples are clamped to full scale"
        );
    }
}

/// Main alone on the device: each of Main's samples is limited as it is written.
#[test]
fn mono_switched_over_samples_at_the_float_limit_hands_the_device_only_numbers() {
    let (s, t) = loud_session();
    let written = through_the_mono_switch(s, t, 2);
    assert_device_range(&written, "Main alone");
    assert_an_overflow_is_silence(&written, 2, "Main alone");
}

/// With another output path in use the device channels are summed first and limited once after.
#[test]
fn the_same_with_a_second_output_path_summed_on_the_device() {
    let (mut s, t) = loud_session();
    let stem = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Stem"));
    s.track_mut(stem).unwrap().mixer.output = Route::Hardware("Out 3-4".into());
    let written = through_the_mono_switch(s, t, 4);
    assert_device_range(&written, "Main beside Out 3-4");
    assert_an_overflow_is_silence(&written, 4, "Main beside Out 3-4");
}

#[test]
fn the_device_limit_keeps_finite_numbers_and_silences_what_is_not_one() {
    use super::super::render::device_sample;
    assert_eq!(device_sample(f32::NAN), 0.0);
    assert_eq!(device_sample(-f32::NAN), 0.0);
    assert_eq!([device_sample(f32::INFINITY), device_sample(f32::NEG_INFINITY)], [0.0, 0.0], "an overflow is silence, not a full-scale sample");
    for v in [-1.0f32, -0.25, 0.0, 1e-30, 0.5, 1.0] {
        assert_eq!(device_sample(v).to_bits(), v.to_bits(), "{v} passes unchanged");
    }
    assert_eq!([device_sample(1.5), device_sample(-7.0), device_sample(f32::MAX)], [1.0, -1.0, 1.0]);
}
