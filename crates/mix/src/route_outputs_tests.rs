//! ADR 0068 installment M3 in the mix: the outputs a host keeps active follow the routes (decision
//! 4.1). The instrument is handed the session's routed outputs at the start of every block it
//! renders, whatever the receiving tracks' state (a muted receiver's output stays routed), and the
//! set follows a route made, cleared and made again across plans on the same instance; the instance
//! spec carries the same set, so a new instance is prepared with it (decision 4.5). The source muted
//! while an output is routed keeps its instrument processing (5.1).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::outputs_tests::{MultiOut, Seen, scene};
use crate::tests::PlanRig;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_dsp::OutputSet;

/// The fake multi-output instrument, recording every set it is handed.
pub(crate) struct Routed {
    inner: MultiOut,
    sets: Arc<Mutex<Vec<OutputSet>>>,
    calls: Arc<AtomicUsize>,
}

impl Plugin for Routed {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, block: usize, ch: usize) {
        self.inner.prepare(sr, block, ch);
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
    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        self.inner.outputs()
    }
    fn route_outputs(&mut self, outputs: OutputSet) {
        // Allocation-free when unchanged (the audio thread calls it every block).
        let mut sets = self.sets.lock().unwrap();
        if sets.last() != Some(&outputs) {
            sets.push(outputs);
        }
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.process(io, frames);
    }
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.process_outputs(io, taps, frames);
    }
}

pub(crate) fn routed_fake() -> (Routed, Arc<Mutex<Vec<OutputSet>>>, Arc<AtomicUsize>) {
    let sets = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    (Routed { inner: MultiOut::new(0, None, Seen::default()), sets: Arc::clone(&sets), calls: Arc::clone(&calls) }, sets, calls)
}

fn set(indices: &[u32]) -> OutputSet {
    OutputSet::from_indices(indices.iter().copied())
}

/// Decision 4.1: a route made, cleared and made again, each a new plan on the same instance: the
/// instrument is handed each set in turn, and a muted or inactive receiver's output stays in it.
#[test]
fn the_routed_set_follows_a_route_taken_released_and_taken_again() {
    let (mut s, src, rs) = scene();
    let (fake, sets, _) = routed_fake();
    let mut rig = PlanRig::new(64).fake(src, INSTRUMENT_SLOT, fake);
    s.track_mut(rs[0]).unwrap().mixer.mute = true;
    s.track_mut(rs[1]).unwrap().inactive = true;
    rig.publish(&s);
    rig.render(0);
    let from = s.track(rs[2]).unwrap().audio_from.clone();
    s.track_mut(rs[2]).unwrap().audio_from = None;
    rig.publish(&s);
    rig.render(64);
    s.track_mut(rs[2]).unwrap().audio_from = from;
    rig.publish(&s);
    rig.render(128);
    assert_eq!(*sets.lock().unwrap(), vec![set(&[1, 2, 3]), set(&[1, 2]), set(&[1, 2, 3])], "taken, released, taken again");
}

/// Decision 4.5: the spec a new instance is made from carries the same set, so it is prepared with
/// it (`create_instance_for` hands it over before `prepare`); every other slot carries none.
#[test]
fn the_instrument_spec_carries_the_routed_outputs() {
    let (mut s, src, rs) = scene();
    s.track_mut(rs[1]).unwrap().audio_from.as_mut().unwrap().parked = true;
    let specs = realtime_instance_specs(&s);
    let of = |track: TrackId, slot: usize| specs.iter().find(|x| x.track == track && x.slot == slot).map(|x| x.outputs);
    assert_eq!(of(src, INSTRUMENT_SLOT), Some(set(&[1, 3])), "a parked route activates nothing");
    s.track_mut(rs[0]).unwrap().audio_from = None;
    s.track_mut(rs[2]).unwrap().audio_from = None;
    let specs = realtime_instance_specs(&s);
    assert_eq!(specs.iter().find(|x| x.track == src).map(|x| x.outputs), Some(OutputSet::NONE));
}

/// Decision 5.1 with the host's activation: the source muted while its outputs are routed is still
/// handed its routed set and processed every block, and its receiving track keeps its samples.
#[test]
fn a_muted_source_with_a_routed_output_keeps_processing() {
    let (mut s, src, rs) = scene();
    s.track_mut(rs[1]).unwrap().mixer.output = Route::Main;
    s.track_mut(src).unwrap().mixer.mute = true;
    let (fake, sets, calls) = routed_fake();
    let mut rig = PlanRig::new(32).fake(src, INSTRUMENT_SLOT, fake);
    rig.publish(&s);
    let mut out = Vec::new();
    for b in 0..20 {
        out.extend_from_slice(&rig.render(b * 32)[0]);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 20, "one call per block");
    assert_eq!(*sets.lock().unwrap(), vec![set(&[1, 2, 3])]);
    let want: Vec<f32> = (0..640u64).map(|i| crate::outputs_tests::LEVELS[1] * (1 + i % 5) as f32).collect();
    assert_eq!(out, want, "the Hat track plays its output with the source muted");
}
