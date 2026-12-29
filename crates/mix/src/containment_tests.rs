use super::*;
use crate::tests::{PlanRig, add_dc_track, render_block, session_with_dc, synth_session};
use transit_model::Insert;

struct Nan(Box<dyn Plugin>);

impl Plugin for Nan {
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
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
    }
}

#[test]
fn an_insert_that_puts_out_nan_is_taken_out_until_the_next_reset() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    let b = add_dc_track(&mut s, 0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[2] = Some(Insert::new("clap:test.nan"));
    // Without the instance the slot passes audio through.
    let mut dry = PlanRig::new(512);
    dry.publish(&s);
    let both = render_block(&mut dry, 0);
    let mut rig = PlanRig::new(512).fake(a, 2, Nan(transit_dsp::create("gain").unwrap()));
    rig.publish(&s);
    let only_b = render_block(&mut rig, 512);
    assert!(only_b > 0.3 && (only_b - both / 2.0).abs() < 1e-6, "{only_b} vs {both}");
    let failures = |rig: &PlanRig, t: TrackId| rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap();
    assert_eq!(failures(&rig, a), PluginFailures { count: 1, last: 2, ..PluginFailures::default() });
    assert_eq!(failures(&rig, b), PluginFailures::default());
    assert_eq!(render_block(&mut rig, 1024), both);
    rig.eng.reset();
    assert_eq!(render_block(&mut rig, 1536), only_b);
    assert_eq!(failures(&rig, a).count, 2);
}

#[test]
fn nan_from_an_instrument_or_a_master_insert_is_contained() {
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.nan"));
    let b = add_dc_track(&mut s, 0.5, 48_000);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.nan"));
    let mut rig = PlanRig::new(512).fake(synth, INSTRUMENT_SLOT, Nan(transit_dsp::create("gain").unwrap()));
    // The master insert is absent in the first plan.
    let mut without = s.clone();
    without.track_mut(m).unwrap().mixer.inserts[0] = None;
    rig.publish(&without);
    let failures = |rig: &PlanRig, t: TrackId| rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap();
    let only_b = render_block(&mut rig, 0);
    assert!(only_b > 0.3, "{only_b}");
    assert_eq!(failures(&rig, synth), PluginFailures { count: 1, last: INSTRUMENT_SLOT, ..PluginFailures::default() });
    assert_eq!(failures(&rig, b), PluginFailures::default());
    rig.fakes.push((m, 0, Box::new(Nan(transit_dsp::create("gain").unwrap()))));
    rig.publish(&s);
    assert_eq!(render_block(&mut rig, 512), 0.0);
    assert_eq!(failures(&rig, m), PluginFailures { count: 1, last: 0, ..PluginFailures::default() });
    assert_eq!(render_block(&mut rig, 1024), only_b);
}

/// Reports a processing error on each of its first `failing` blocks, as a CLAP host does
/// for `CLAP_PROCESS_ERROR` (its host already put the block out as silence).
struct Erring {
    inner: Box<dyn Plugin>,
    failing: u64,
    errors: u64,
}

impl Plugin for Erring {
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
        if self.failing > 0 {
            self.failing -= 1;
            self.errors += 1;
        }
    }
    fn process_errors(&self) -> u64 {
        self.errors
    }
}

/// #284: a plug-in-reported processing error reaches the strip's meter (the status line reads
/// it), and the plug-in stays in the signal path, unlike one that puts out NaN.
#[test]
fn a_reported_processing_error_is_counted_and_leaves_the_plugin_in() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[1] = Some(Insert::new("clap:test.erring"));
    let mut rig = PlanRig::new(512).fake(a, 1, Erring { inner: transit_dsp::create("gain").unwrap(), failing: 2, errors: 0 });
    rig.publish(&s);
    let failures = |rig: &PlanRig| rig.eng.meters().find(|(id, _)| *id == a).map(|(_, m)| m.plugin_failures).unwrap();
    let first = render_block(&mut rig, 0);
    assert_eq!(failures(&rig), PluginFailures { errors: 1, error_slot: 1, ..PluginFailures::default() });
    assert_eq!(render_block(&mut rig, 512), first);
    assert_eq!(failures(&rig).errors, 2);
    assert_eq!(render_block(&mut rig, 1024), first, "the plug-in stays in after its error");
    assert_eq!(failures(&rig), PluginFailures { errors: 2, error_slot: 1, ..PluginFailures::default() }, "no new error, nothing taken out");
}
