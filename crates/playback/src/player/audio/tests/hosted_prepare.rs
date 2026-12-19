//! A device's hosted block reaches the hosted instances its Player makes (`Handles::service`'s
//! factory, through `prepared_block`), and the latency they report at that size drives the plan's
//! delay compensation.
use super::hosted_block::{ID, plain};
use super::*;
use crate::player::hosted_block;

/// A hosted instance whose latency is twice the maximum it was prepared for, as a plug-in that
/// sizes its internal buffering from the host's maximum reports.
struct Told {
    inner: Box<dyn transit_dsp::Plugin>,
    told: usize,
}

impl transit_dsp::Plugin for Told {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.told = mb;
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
        2 * self.told
    }
}

/// A buffer-size change opens the device again, and that Player's hosted instances are made and
/// prepared for its hosted block (`Handles::service`'s factory, through `prepared_block`): the
/// latency they report there, and so the plan's delay compensation, follow the device. On the
/// base both devices prepared for 512 and compensated 1,024 samples.
#[test]
fn a_new_device_size_prepares_hosted_instances_for_it_and_the_compensation_follows() {
    for (buffer, compensation) in [(128u32, 256usize), (256, 512), (1024, 1024)] {
        let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(Session::default()));
        control.request(Arc::new(plain()), None).unwrap();
        control.sessions.bridge.set_hosted_block(hosted_block::bound(buffer, 48_000, 48_000, 512));
        let (target, hosted) = (control.sessions.target, control.sessions.bridge.hosted_block());
        let mut factory = |spec: &InstanceSpec, generation: SlotGen| {
            if spec.id == ID {
                let mut plugin = Told { inner: transit_dsp::create("gain")?, told: 0 };
                transit_dsp::Plugin::prepare(&mut plugin, 48_000.0, crate::player::handles::prepared_block(&spec.id, target, hosted), spec.ch);
                Some(NewInstance { plugin: Box::new(plugin), refused_state: false })
            } else {
                make(spec, generation)
            }
        };
        control.service(&mut factory);
        let mut out = vec![0.0f32; buffer as usize * 2];
        for _ in 0..4 {
            fill(&mut audio, &mut out);
            control.service(&mut factory);
        }
        assert_eq!(audio.plans.engine().latency, compensation, "{buffer} frames: the plan's compensation");
        control.retire(audio.plans, audio.actions);
    }
}

/// Which instances take the hosted block: hosted (third-party) plug-ins once it is known; built-ins
/// always, and hosted ones before it, the engine's buffers.
#[test]
fn only_hosted_instances_are_prepared_for_the_hosted_block() {
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 };
    let prepared = crate::player::handles::prepared_block;
    assert_eq!(prepared("vst3:00112233445566778899AABBCCDDEEFF", target, Some(128)), 128);
    assert_eq!(prepared("clap:test.blocks", target, Some(128)), 128);
    assert_eq!(prepared("gain", target, Some(128)), 512, "a built-in keeps the engine's buffers");
    assert_eq!(prepared("clap:test.blocks", target, None), 512, "before the device's buffer is known");
    assert_eq!(prepared("clap:test.blocks", target, Some(4096)), 512, "never past the engine's buffers");
}
