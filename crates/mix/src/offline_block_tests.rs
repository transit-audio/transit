//! An offline render (bounce, export, freeze) prepares its instances for its own block
//! ([`RangeRender::build`] hands `target.block()` to `create_instance_for`) and never hands one a
//! longer call, a tempo change only cutting calls shorter.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_model::{ChannelFormat, Insert, TrackKind};

/// Records the longest call it was handed.
struct Longest {
    inner: Box<dyn Plugin>,
    longest: Arc<AtomicUsize>,
}

impl Plugin for Longest {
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
        self.longest.fetch_max(frames, Ordering::Relaxed);
        self.inner.process(io, frames);
    }
}

#[test]
fn an_offline_render_prepares_for_its_block_and_hands_no_longer_call() {
    let mut s = Session::default();
    s.tempo.set_tempo(transit_time::TICKS_PER_QUARTER, 97.0).unwrap();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.longest"));
    for block in [64, 128, 1024, 2048] {
        assert_eq!(RangeRender::target_for(&s, block, 0).block(), block, "what `build` prepares hosted instances for");
        let longest = Arc::new(AtomicUsize::new(0));
        let mut make = |spec: &InstanceSpec, _: SlotGen| {
            let mut inner = transit_dsp::create("gain")?;
            inner.prepare(48_000.0, block, spec.ch);
            Some(NewInstance { plugin: Box::new(Longest { inner, longest: Arc::clone(&longest) }), refused_state: false })
        };
        let mut r = RangeRender::build_with(&s, None, Range::new(0, 60_000), block, None, &mut make).unwrap();
        while r.next_block().is_some() {}
        drop(r);
        assert_eq!(longest.load(Ordering::Relaxed), block, "{block}: full calls, none longer");
    }
}
