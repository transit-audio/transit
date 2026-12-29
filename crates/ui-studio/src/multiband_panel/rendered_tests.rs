//! The meters end to end (#448): a tone rendered through a real strip with the device, its scope hub
//! read by the panel as the running app reads the player's. A stereo and a mono track show each
//! band's reduction and levels and each channel of In and Out; a bypassed device shows nothing in
//! the panel or the title bar.

use super::test_rig::{SLOT, T};
use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, SlotGen, create_instance,
};
use transit_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackId};

const SR: u32 = 48_000;
const BLOCK: usize = 256;

/// The app's session with a tone on the device's track, and the engine that renders it.
struct Rendered {
    /// The tone is a square wave: every frame peaks alike.
    square: bool,
    mix: MixEngine,
    plans: PlanCompiler,
    generation: PlanGeneration,
    pos: i64,
}

impl Rendered {
    fn new(t: &mut T) -> Rendered {
        let target = RenderTarget { device: DeviceGeneration(3), sample_rate: SR, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 };
        MixEngine::force_serial(true);
        let r = Rendered {
            mix: MixEngine::realtime(target),
            plans: PlanCompiler::new(target, PlanLimits::default()),
            generation: PlanGeneration::EMPTY,
            pos: 0,
            square: false,
        };
        t.app.builtin_editor.hub = Some(r.plans.scope_hub());
        r
    }

    /// Adopts a plan of the app's session as it is now: `tr` in `format` with ten seconds of a
    /// 1 kHz tone, peaking at 0.5 on the left and 0.25 on the right (absent in mono).
    fn adopt(&mut self, t: &T, tr: TrackId, format: ChannelFormat) {
        let mut s = (*t.app.engine.session_arc()).clone();
        assert_eq!(s.sample_rate.as_f64(), f64::from(SR));
        let len = SR as usize * 10;
        let wave = |n: usize| (std::f32::consts::TAU * 1000.0 * n as f32 / SR as f32).sin();
        let square = |n: usize| if (n / 24).is_multiple_of(2) { 1.0 } else { -1.0 };
        let tone = |peak: f32| (0..len).map(|n| peak * if self.square { square(n) } else { wave(n) }).collect::<Vec<f32>>();
        let channels = if format == ChannelFormat::Mono { vec![tone(0.5)] } else { vec![tone(0.5), tone(0.25)] };
        s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels })));
        let id = s.new_clip_id();
        let track = s.track_mut(tr).unwrap();
        track.format = format;
        track.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(1), 0, 0, len as i64));
        self.generation = self.generation.checked_next().unwrap();
        let mut make = |spec: &InstanceSpec, _: SlotGen| create_instance(&spec.id, spec.state.as_deref(), SR as f32, BLOCK, spec.ch);
        let mut env = self.plans.compile(Arc::new(s), self.plans.active(), self.generation, &mut make).unwrap();
        assert_eq!(self.mix.adopt_plan(&mut env), Adoption::Adopted);
        self.plans.reclaim(env);
    }

    /// `n` frames of the app, each after three blocks of audio (16 ms).
    fn play(&mut self, t: &mut T, n: usize) {
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        for _ in 0..n {
            for _ in 0..3 {
                self.mix.render_active(self.pos, BLOCK, &mut out);
                self.pos += BLOCK as i64;
            }
            t.frames(1);
        }
    }
}

/// The level in dB a bar with its top at `top` shows in `well` on the threshold meter's scale.
fn level(well: [f32; 4], top: f32) -> f32 {
    let [lo, hi] = crate::tokens::multiband::TM_RANGE_DB;
    lo + (well[3] - top) / (well[3] - well[1]) * (hi - lo)
}

/// A device that turns the tone down: 8:1 above -16 dB in Mid at full Depth, so the left's -6 dB is
/// 10 dB over and comes down by 8.75.
fn compressing(format: ChannelFormat) -> (T, TrackId, Rendered) {
    let (mut t, tr) = T::open();
    let mut r = Rendered::new(&mut t);
    for (id, v) in [("depth", 100.0), ("mid_thr_down", -16.0), ("mid_ratio_down", 8.0)] {
        t.set(tr, id, v);
    }
    r.adopt(&t, tr, format);
    t.frames(2); // the open window switches the tap on
    r.play(&mut t, 150); // the smoothed total takes the longest to settle
    (t, tr, r)
}

#[test]
fn a_rendered_tone_moves_every_meter_it_should_on_a_stereo_and_a_mono_track() {
    for format in [ChannelFormat::Stereo, ChannelFormat::Mono] {
        let (t, tr, _r) = compressing(format);
        let p = t.panel(tr);
        let near = |got: f32, want: f32, within: f32, what: &str| assert!((got - want).abs() <= within, "{format:?}, {what}: {got}, want {want}");
        let midband = &p.bands[1];
        let shown: f32 = midband.gain.readouts[1].0.trim_start_matches('\u{2212}').parse().unwrap();
        near(shown, 8.75, 0.5, "Mid's reduction as printed");
        assert_eq!(midband.gain.readouts[0].0, "0.0", "{format:?}: no upward ratio, no boost");
        let input = level(midband.threshold, midband.level.input.unwrap()[1]);
        let output = level(midband.threshold, midband.level.output.unwrap()[1]);
        near(input, -6.0, 0.5, "Mid's input");
        near(output, -14.75, 0.75, "Mid's output under it by the reduction");
        let side = |io: usize, c: usize| level(p.io[io].wells[c], p.io[io].levels[c].unwrap()[1]);
        let right = if format == ChannelFormat::Mono { -6.0 } else { -12.0 };
        near(side(0, 0), -6.0, 0.3, "In left");
        near(side(0, 1), right, 0.3, "In right");
        near(side(1, 0), -14.75, 0.75, "Out left");
        near(side(1, 1), right - 8.75, 0.75, "Out right");
        let total: f32 = p.total.as_ref().unwrap().0.trim_start_matches("\u{394} \u{2212}").trim_end_matches(" dB").parse().unwrap();
        near(total, 8.75, 0.75, "the total gain change");
        assert!(p.bands[0].gain.fills[1].is_none(), "{format:?}: Low is not compressed");
    }
}

#[test]
fn a_bypassed_device_shows_nothing_in_the_panel_or_the_title_bar_while_the_tone_plays() {
    for by_mode in [false, true] {
        let (mut t, tr, mut r) = compressing(ChannelFormat::Stereo);
        let bar = |t: &T| t.panel(tr).title.meter_fill[2] - t.panel(tr).title.meter_fill[0];
        assert!(bar(&t) > 20.0 && t.panel(tr).wells.iter().any(|w| w.fills > 0), "negative control: the meters run");
        if by_mode {
            t.low_latency = vec![t.window(tr).uid];
        } else {
            t.app.toggle_bypass(tr, SLOT).unwrap();
            r.adopt(&t, tr, ChannelFormat::Stereo);
        }
        // A bypassed insert writes nothing more: its tap keeps the last block it played, which the
        // title bar's meter went on showing.
        for frame in 0..30 {
            t.frames(1);
            let p = t.panel(tr);
            assert!(p.wells.iter().all(|w| w.fills == 0), "Low Latency: {by_mode}, frame {frame}: {:?}", p.wells);
            assert_eq!((bar(&t), p.title.readout.as_str()), (0.0, "-inf dB"), "Low Latency: {by_mode}, frame {frame}");
        }
    }
}

/// A square wave's blocks are all alike, so only the count of frames written tells a new one from
/// the last one before the bypass.
#[test]
fn a_released_bypass_leaves_the_title_bars_meter_empty_until_the_device_plays_again() {
    for by_mode in [false, true] {
        let (mut t, tr) = T::open();
        let mut r = Rendered::new(&mut t);
        r.square = true;
        r.adopt(&t, tr, ChannelFormat::Mono);
        t.frames(2); // the open window switches the tap on
        r.play(&mut t, 30);
        let shown = |t: &T| t.panel(tr).title.readout.clone();
        assert_eq!(shown(&t), "-6.0 dB", "negative control: the meter runs");
        for _ in 0..2 {
            if by_mode {
                t.low_latency = if t.low_latency.is_empty() { vec![t.window(tr).uid] } else { Vec::new() };
            } else {
                t.app.toggle_bypass(tr, SLOT).unwrap();
            }
            for frame in 0..30 {
                t.frames(1);
                assert_eq!(shown(&t), "-inf dB", "Low Latency: {by_mode}, bypassed or released, frame {frame}");
            }
        }
        r.adopt(&t, tr, ChannelFormat::Mono);
        r.play(&mut t, 1);
        assert_eq!(shown(&t), "-6.0 dB", "the first new block shows (Low Latency: {by_mode})");
    }
}
