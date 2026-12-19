//! A hosted plug-in is never handed more frames per call than the device's hosted block
//! (`player::hosted_block`): the render is capped there whatever the speed, the rates, a loop wrap
//! or a tempo change do, and at speed 1 the converter never needs more than the derived bound.
use super::*;
use crate::player::hosted_block;
use transit_model::{ChannelFormat, Insert, TrackKind};
use transit_time::{Range, TICKS_PER_QUARTER, TempoMap};

pub(super) const ID: &str = "clap:test.blocks";

/// What the recording instrument saw: every `process` call's frames.
#[derive(Default)]
struct Seen {
    calls: usize,
    largest: usize,
    smaller: usize,
    full: usize,
}

struct Blocks {
    inner: Box<dyn transit_dsp::Plugin>,
    told: usize,
    seen: Arc<Mutex<Seen>>,
}

impl transit_dsp::Plugin for Blocks {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
        let mut seen = self.seen.lock().unwrap();
        seen.calls += 1;
        seen.largest = seen.largest.max(frames);
        if frames < self.told {
            seen.smaller += 1;
        } else if frames == self.told {
            seen.full += 1;
        }
    }
}

fn session(tempo: TempoMap) -> Session {
    let mut s = Session { tempo, ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new(ID));
    s
}

/// One run: a device at `device_rate` with the hosted block `hosted` (`None`: never set, the
/// engine's 512), speed `speed` (x 1000), playing `session` from 0 (`looped`: over that range) in
/// callbacks of `callback` frames for about `frames` output frames. The recording instrument is
/// told `told`.
struct Run {
    device_rate: u32,
    hosted: Option<usize>,
    speed: u32,
    session: Session,
    looped: Option<Range>,
    callback: usize,
    frames: usize,
    told: usize,
}

impl Run {
    fn at(device_rate: u32, callback: usize, hosted: Option<usize>, told: usize) -> Run {
        Run { device_rate, hosted, speed: 1000, session: plain(), looped: None, callback, frames: 48_000, told }
    }

    fn seen(self) -> Seen {
        let seen = Arc::new(Mutex::new(Seen::default()));
        // The fixture's plan is made without the instrument (its own factory makes no hosted
        // plug-in); the session is asked for again so this factory makes it.
        let (mut control, mut audio, shared) = fixture_session(self.device_rate, Arc::new(Session::default()));
        control.request(Arc::new(self.session), None).unwrap();
        if let Some(frames) = self.hosted {
            control.sessions.bridge.set_hosted_block(frames);
        }
        let told = self.told;
        let mut factory = |spec: &InstanceSpec, generation: SlotGen| {
            if spec.id == ID {
                let mut inner = transit_dsp::create("gain")?;
                inner.prepare(48_000.0, told, spec.ch);
                Some(NewInstance { plugin: Box::new(Blocks { inner, told, seen: Arc::clone(&seen) }), refused_state: false })
            } else {
                make(spec, generation)
            }
        };
        control.service(&mut factory);
        let mut out = vec![0.0f32; self.callback * 2];
        fill(&mut audio, &mut out);
        control.service(&mut factory);
        shared.speed.store(self.speed, Ordering::Relaxed);
        control.send_action(Command::Play { from: 0, end: None, looped: self.looped }, true).unwrap();
        for _ in 0..self.frames.div_ceil(self.callback) {
            fill(&mut audio, &mut out);
            control.service(&mut factory);
        }
        // Stop and play again: a stop restarts the converter, so the first block after it reads
        // from a fresh position (the case where the reader's reach adds most to a block).
        control.stop().unwrap();
        for _ in 0..4 {
            fill(&mut audio, &mut out);
            control.service(&mut factory);
        }
        control.send_action(Command::Play { from: 0, end: None, looped: self.looped }, true).unwrap();
        for _ in 0..8 {
            fill(&mut audio, &mut out);
            control.service(&mut factory);
        }
        control.retire(audio.plans, audio.actions);
        let seen = std::mem::take(&mut *seen.lock().unwrap());
        assert!(seen.calls > 0, "the instrument was processed");
        seen
    }
}

pub(super) fn plain() -> Session {
    session(TempoMap::new(120.0, 4, 4).unwrap())
}

/// Equal rates at every device buffer: the plug-in gets the device buffer per call (the engine's
/// 512 for a larger buffer), never more.
#[test]
fn at_equal_rates_every_call_is_the_device_buffer_or_the_engine_maximum() {
    for buffer in [64, 128, 256, 512, 1024, 2048] {
        let hosted = hosted_block::bound(buffer as u32, 48_000, 48_000, 512);
        let seen = Run::at(48_000, buffer, Some(hosted), hosted).seen();
        assert_eq!(seen.largest, buffer.min(512), "{buffer} frames: the largest call");
        assert!(seen.full > 0, "{buffer} frames: calls at the full hosted block");
    }
}

/// 4x speed at a 128-frame device reads four times the frames per callback: before the cap the
/// converter rendered them as one 512-frame block, past the 128 the plug-in was told.
#[test]
fn a_faster_speed_renders_more_blocks_never_longer_ones() {
    for speed in [2000, 4000] {
        let seen = Run { speed, frames: 24_000, ..Run::at(48_000, 128, Some(128), 128) }.seen();
        assert_eq!(seen.largest, 128, "speed {speed}: no call past the hosted block");
    }
}

/// A device at another rate than the session: the converter's reach of a whole callback is the
/// bound; at speed 1 it is never exceeded even with the cap off, and with it on no call is longer.
#[test]
fn at_unequal_rates_the_derived_bound_covers_every_block() {
    for (device, buffer) in [(44_100u32, 128usize), (96_000, 128), (44_100, 256), (88_200, 64)] {
        let bound = hosted_block::bound(buffer as u32, 48_000, device, 512);
        let uncapped = Run::at(device, buffer, None, bound).seen();
        assert!(uncapped.largest <= bound, "{device} Hz, {buffer} frames: {} past the derived {bound}", uncapped.largest);
        let capped = Run { speed: 4000, frames: 24_000, ..Run::at(device, buffer, Some(bound), bound) }.seen();
        assert!(capped.largest <= bound, "{device} Hz, {buffer} frames at 4x: {} past {bound}", capped.largest);
    }
}

/// A loop wrap inside a callback and a tempo change cut a block short; nothing makes one longer.
#[test]
fn a_loop_wrap_and_a_tempo_change_give_shorter_calls_never_longer_ones() {
    let mut tempo = TempoMap::new(120.0, 4, 4).unwrap();
    tempo.set_tempo(TICKS_PER_QUARTER, 97.0).unwrap();
    // A 30,001-frame loop does not divide by 128: the wrap falls inside a callback.
    let looped = Some(Range::new(0, 30_001));
    let mut s = session(tempo);
    s.edit.loop_playback = true;
    s.edit.loop_range = Range::new(0, 30_001);
    let seen = Run { session: s, looped, frames: 96_000, ..Run::at(48_000, 128, Some(128), 128) }.seen();
    assert_eq!(seen.largest, 128);
    assert!(seen.smaller > 0, "the wrap and the tempo change cut calls short");
}
