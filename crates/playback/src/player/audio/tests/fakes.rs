//! Fake plug-ins the fixture's factory makes (test code only): `clap:test.latent` (and
//! `clap:test.lat.<n>`, reporting `n`), a gain that
//! reports [`LATENT`] samples of latency, so a plan holding it on one track has delay compensation
//! above zero and every other track is held that long in its delay line; and `clap:test.impulse`,
//! an instrument that writes a unit sample at each note-on's frame and nothing else, so where a
//! note sounds in the rendered output can be read back.
use transit_mix::{InstanceSpec, NewInstance};

/// The latency `clap:test.latent` reports, in samples (20 ms at 48 kHz).
pub(in crate::player::audio) const LATENT: usize = 960;

struct Latent {
    inner: Box<dyn transit_dsp::Plugin>,
    figure: usize,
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
        self.figure
    }
}

/// The latency `clap:test.varlat` reports, set by the test between callbacks (one test uses it).
pub(in crate::player::audio) static VARLAT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The same for `clap:test.varlat2` (another test's, so the two never share a figure).
pub(in crate::player::audio) static VARLAT2: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The same for `clap:test.varlat3` (a reporting-only fake, another test's).
pub(in crate::player::audio) static VARLAT3: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The same for `clap:test.varlat4` (a delaying fake, another test's).
pub(in crate::player::audio) static VARLAT4: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct Varlat {
    inner: Box<dyn transit_dsp::Plugin>,
    figure: &'static std::sync::atomic::AtomicUsize,
}

impl transit_dsp::Plugin for Varlat {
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
        self.figure.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// While set, `clap:test.failswitch` puts out NaN (one test uses it).
pub(in crate::player::audio) static FAILSWITCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A fake that passes its input, or fills the block with NaN while [`FAILSWITCH`] is set.
struct FailSwitch(Box<dyn transit_dsp::Plugin>);

impl transit_dsp::Plugin for FailSwitch {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if FAILSWITCH.load(std::sync::atomic::Ordering::Relaxed) {
            io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
        }
    }
}

/// Samples of history a delaying fake keeps.
const RING: usize = 8_192;

/// A fake that delays its input by the latency it reports (`clap:test.delay`: 960;
/// `clap:test.varlat2`: [`VARLAT2`], read each block), keeping its history across a change of the
/// figure, as a real plug-in's delay line would: the audio after it is exactly its figure old.
struct Delaying {
    fixed: Option<usize>,
    figure: &'static std::sync::atomic::AtomicUsize,
    ring: Vec<Vec<f32>>,
    at: usize,
}

impl Delaying {
    fn new(fixed: Option<usize>, figure: &'static std::sync::atomic::AtomicUsize) -> Self {
        Delaying { fixed, figure, ring: vec![vec![0.0; RING]; 8], at: 0 }
    }

    fn figure(&self) -> usize {
        self.fixed.unwrap_or_else(|| self.figure.load(std::sync::atomic::Ordering::Relaxed)).min(RING - 1)
    }
}

impl transit_dsp::Plugin for Delaying {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.ring.iter_mut().for_each(|c| c.fill(0.0));
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let d = self.figure();
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(ring) = self.ring.get_mut(c) else { continue };
            for (i, x) in ch.iter_mut().take(frames).enumerate() {
                let w = (self.at + i) % RING;
                ring[w] = *x;
                *x = ring[(w + RING - d) % RING];
            }
        }
        self.at = (self.at + frames) % RING;
    }
    fn latency(&self) -> usize {
        self.figure()
    }
    /// Its history must advance every block, as a real delay's does: never suspended for silence.
    fn process_status(&self) -> transit_dsp::ProcessStatus {
        transit_dsp::ProcessStatus::Continue
    }
}

/// What `clap:test.seen` was handed, call by call: the transport and the call's frames (one test
/// reads it, under its own lock).
pub(in crate::player::audio) static SEEN: std::sync::Mutex<Vec<(transit_dsp::Transport, usize)>> = std::sync::Mutex::new(Vec::new());

/// `clap:test.seen`: [`Delaying`] by [`LATENT`] (a latent instrument) that records the transport of
/// each call in [`SEEN`].
struct Seen {
    inner: Delaying,
    last: Option<transit_dsp::Transport>,
}

impl transit_dsp::Plugin for Seen {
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
    fn set_transport(&mut self, t: &transit_dsp::Transport) {
        self.last = Some(*t);
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if let Some(t) = self.last {
            SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((t, frames));
        }
        self.inner.process(io, frames);
    }
    fn latency(&self) -> usize {
        self.inner.latency()
    }
    fn process_status(&self) -> transit_dsp::ProcessStatus {
        transit_dsp::ProcessStatus::Continue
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
        "clap:test.latent" => Box::new(Latent { inner: transit_dsp::create("gain")?, figure: LATENT }),
        // `clap:test.lat.<n>`: a reporting-only fake of `n` samples (the should-be-written group).
        id if id.starts_with("clap:test.lat.") => {
            Box::new(Latent { inner: transit_dsp::create("gain")?, figure: id["clap:test.lat.".len()..].parse().ok()? })
        }
        "clap:test.failswitch" => Box::new(FailSwitch(transit_dsp::create("gain")?)),
        "clap:test.varlat" => Box::new(Varlat { inner: transit_dsp::create("gain")?, figure: &VARLAT }),
        // The factory's instances are not prepared by the plan: the history is made here, on the
        // control thread, for up to eight channels.
        "clap:test.varlat2" => Box::new(Delaying::new(None, &VARLAT2)),
        "clap:test.varlat4" => Box::new(Delaying::new(None, &VARLAT4)),
        "clap:test.delay" => Box::new(Delaying::new(Some(LATENT), &VARLAT2)),
        "clap:test.varlat3" => Box::new(Varlat { inner: transit_dsp::create("gain")?, figure: &VARLAT3 }),
        "clap:test.impulse" => Box::new(Impulse { inner: transit_dsp::create("gain")?, pending: [0; HELD], count: 0 }),
        // `clap:test.delay.<n>`: a delay of exactly `n` samples that reports `n` (the click
        // alignment matrix's paths).
        "clap:test.seen" => Box::new(Seen { inner: Delaying::new(Some(LATENT), &VARLAT2), last: None }),
        id if id.starts_with("clap:test.delay.") => Box::new(Delaying::new(Some(id["clap:test.delay.".len()..].parse().ok()?), &VARLAT2)),
        _ => return None,
    };
    Some(NewInstance { plugin, refused_state: false })
}
