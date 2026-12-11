//! Fake plug-ins the fixture's factory makes (test code only): `clap:test.latent`, a gain that
//! reports [`LATENT`] samples of latency, so a plan holding it on one track has delay compensation
//! above zero and every other track is held that long in its delay line; and `clap:test.impulse`,
//! an instrument that writes a unit sample at each note-on's frame and nothing else, so where a
//! note sounds in the rendered output can be read back.
use transit_mix::{InstanceSpec, NewInstance};

/// The latency `clap:test.latent` reports, in samples (20 ms at 48 kHz).
pub(in crate::player::audio) const LATENT: usize = 960;

struct Latent {
    inner: Box<dyn transit_dsp::Plugin>,
}

impl transit_dsp::Plugin for Latent {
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
    }
    fn latency(&self) -> usize {
        LATENT
    }
}

/// Note-ons a block can hold.
const HELD: usize = 64;

struct Impulse {
    inner: Box<dyn transit_dsp::Plugin>,
    pending: [usize; HELD],
    count: usize,
}

impl transit_dsp::Plugin for Impulse {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
        self.count = 0;
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for ch in io.iter_mut() {
            for x in ch.iter_mut().take(frames) {
                *x = 0.0;
            }
            for &at in self.pending.iter().take(self.count) {
                if let Some(x) = ch.get_mut(at) {
                    *x = 1.0;
                }
            }
        }
        self.count = 0;
    }
    fn note_on(&mut self, offset: usize, _note: u8, _velocity: u8) {
        if let Some(slot) = self.pending.get_mut(self.count) {
            *slot = offset;
            self.count += 1;
        }
    }
}

/// The fake for `spec`, or `None` when it names none.
pub(in crate::player::audio) fn make(spec: &InstanceSpec) -> Option<NewInstance> {
    let plugin: Box<dyn transit_dsp::Plugin> = match spec.id.as_str() {
        "clap:test.latent" => Box::new(Latent { inner: transit_dsp::create("gain")? }),
        "clap:test.impulse" => Box::new(Impulse { inner: transit_dsp::create("gain")?, pending: [0; HELD], count: 0 }),
        _ => return None,
    };
    Some(NewInstance { plugin, refused_state: false })
}
