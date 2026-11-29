//! Test-only (feature `testing`): a latent effect, the fixture of the latency slice's tests (ADR
//! 0057, decision 7, slice P4). Not in the registry and never in the app.
//!
//! It reports its `latency` parameter (in samples) as its latency, and moves every event later
//! by the latency the adopted plan provisions for it (`set_provisioned_latency`), never by the one
//! it reports: the shape of centered Humanize with every shift 0 (it delays each note by `T` and
//! reports `T`), so a compensated render with it equals one without it, and a figure no plan has
//! compensated never reaches its timing (deferred activation). Between blocks the same, at the
//! provisioned delay (no clock moves: the host carries the event to its due frame).

use super::{MidiEffect, MidiOut, TimedEvent};
use crate::params::lin;
use crate::{Category, ParamInfo, PluginInfo, Unit};

static LATENT_PARAMS: [ParamInfo; 1] = [lin("latency", "Latency", 0.0, 96_000.0, 0.0, Unit::None)];

pub static LATENT_INFO: PluginInfo = PluginInfo {
    id: "midi_test_latent",
    name: "Test Latent",
    short_name: "Latent",
    category: Category::Other,
    params: &LATENT_PARAMS,
    is_instrument: false,
    audiosuite: false,
    pages: &[],
};

#[derive(Clone, Debug, Default)]
pub struct Latent {
    /// The latency it reports (its parameter).
    latency: u32,
    /// The latency the adopted plan compensates: what it delays by.
    provisioned: u32,
}

impl Latent {
    /// The delay it plays with now.
    #[must_use]
    pub fn provisioned(&self) -> usize {
        self.provisioned as usize
    }
}

impl MidiEffect for Latent {
    fn info(&self) -> &'static PluginInfo {
        &LATENT_INFO
    }

    /// Nothing to forget: it holds no note (the host carries what it moved). The provisioned
    /// figure is the plan's, not state of the effect's, so a reset keeps it.
    fn reset(&mut self) {}

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(p) = LATENT_INFO.param(id) else { return false };
        self.latency = p.clamp(value).round() as u32;
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        (id == "latency").then_some(self.latency as f32)
    }

    fn latency(&self) -> usize {
        self.latency as usize
    }

    fn set_provisioned_latency(&mut self, samples: usize) {
        self.provisioned = u32::try_from(samples).unwrap_or(u32::MAX);
    }

    fn process(&mut self, input: &[TimedEvent], out: &mut MidiOut<'_>, _frames: u32) {
        for e in input {
            out.push(TimedEvent { offset: e.offset.saturating_add(self.provisioned), event: e.event });
        }
    }

    /// No clock: one frame is no time (a delayed event is due after the next block's start).
    fn process_between(&mut self, input: &[TimedEvent], out: &mut MidiOut<'_>) {
        self.process(input, out, 1);
    }

    /// Its two fields (#742: the test fixture's writer).
    fn fingerprint(&self, w: &mut transit_state_record::Writer<'_>) {
        let Latent { latency, provisioned } = self;
        w.u32(*latency);
        w.u32(*provisioned);
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{on, run};
    use super::*;

    #[test]
    fn it_reports_its_parameter_and_delays_by_the_provisioned_figure() {
        let mut fx = Latent::default();
        assert_eq!(fx.latency(), 0, "none until its parameter is set");
        assert!(fx.set_param("latency", 960.0));
        assert_eq!(fx.latency(), 960);
        assert_eq!(run(&mut fx, &[on(10, 1, 60, 100)])[0].offset, 10, "no plan compensates 960 yet: it plays with 0");
        fx.set_provisioned_latency(480);
        assert_eq!(fx.latency(), 960, "the reported figure is its parameter's");
        assert_eq!(run(&mut fx, &[on(10, 1, 60, 100)])[0].offset, 490, "it plays with the provisioned 480");
    }
}
