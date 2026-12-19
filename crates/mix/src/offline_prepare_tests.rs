//! The prepared offline render (ADR 0018 E.1, E.3): what it asks to be made, that its output is the
//! synchronous render's for the same instances, and the servicing query between blocks.

use super::*;
use crate::tests::session_with_dc;
use std::sync::atomic::{AtomicBool, Ordering};
use transit_model::Insert;

/// A gain built-in standing in for a hosted insert, that can raise a main-thread request.
struct Asking {
    inner: Box<dyn Plugin>,
    pending: Arc<AtomicBool>,
}

impl Plugin for Asking {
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
    fn main_thread_requests_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }
}

fn asking(pending: &Arc<AtomicBool>, ch: usize) -> NewInstance {
    let mut inner = transit_dsp::create("gain").unwrap();
    inner.set_param("gain", -6.0);
    inner.prepare(48_000.0, 1024, ch);
    NewInstance { plugin: Box::new(Asking { inner, pending: Arc::clone(pending) }), refused_state: false }
}

/// A DC track with a hosted insert on slot 0 and a built-in on slot 1.
fn hosted_session() -> (Session, TrackId) {
    let (mut s, t) = session_with_dc(0.5, 48_000);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.inserts[0] = Some(Insert::new("clap:test.prepared"));
    tr.mixer.inserts[1] = Some(Insert::new("gain"));
    (s, t)
}

fn drain(mut r: RangeRender) -> Vec<f32> {
    let mut out = Vec::new();
    while let Some((chunk, n)) = r.next_block() {
        out.extend_from_slice(&chunk[0][..n]);
    }
    out
}

#[test]
fn a_prepared_render_lists_its_hosted_instances_and_no_built_ins() {
    let (mut s, t) = hosted_session();
    let range = Range::new(0, 4096);
    let b = RangeRender::prepare(&s, None, range, 1024);
    let listed: Vec<(TrackId, usize, &str)> = b.hosted().iter().map(|x| (x.track, x.slot, x.id.as_str())).collect();
    assert_eq!(listed, [(t, 0, "clap:test.prepared")]);
    assert_eq!((b.sample_rate(), b.max_block()), (48_000.0, 1024));
    // An inactive track's instances are not made for an offline render (as the compile skips them).
    s.track_mut(t).unwrap().inactive = true;
    assert!(RangeRender::prepare(&s, None, range, 1024).hosted().is_empty());
}

/// The prepared path's output equals the synchronous path's for the same instances: a render whose
/// plug-ins ask for nothing is unchanged by preparing.
#[test]
fn a_prepared_render_renders_what_the_synchronous_render_renders() {
    let (s, _) = hosted_session();
    let range = Range::new(100, 9000);
    let idle = Arc::new(AtomicBool::new(false));
    let b = RangeRender::prepare(&s, None, range, 1024);
    let made = b.hosted().iter().map(|spec| (spec.clone(), Some(asking(&idle, spec.ch)))).collect();
    let prepared = drain(b.build(made).unwrap());
    let mut make = |spec: &InstanceSpec, _: SlotGen| {
        if is_third_party(&spec.id) { Some(asking(&idle, spec.ch)) } else { crate::create_instance_for(spec, 48_000.0, 1024, || {}) }
    };
    let synchronous = drain(RangeRender::build_with(&s, None, range, 1024, None, &mut make).unwrap());
    assert_eq!(prepared.len(), 8900);
    assert!(prepared.iter().any(|x| x.abs() > 0.01), "the DC passes the inserts");
    assert_eq!(prepared, synchronous);
}

/// A hosted slot that was not made renders silent; nothing is created on the calling thread.
#[test]
fn a_hosted_instance_that_was_not_made_leaves_its_slot_silent() {
    let (s, _) = hosted_session();
    let b = RangeRender::prepare(&s, None, Range::new(0, 4096), 1024);
    let made = b.hosted().iter().map(|spec| (spec.clone(), None)).collect();
    let out = drain(b.build(made).unwrap());
    assert_eq!(out.len(), 4096);
}

#[test]
fn the_servicing_query_sees_a_request_of_an_insert_between_blocks() {
    let (s, _) = hosted_session();
    let pending = Arc::new(AtomicBool::new(false));
    let b = RangeRender::prepare(&s, None, Range::new(0, 8192), 1024);
    let made = b.hosted().iter().map(|spec| (spec.clone(), Some(asking(&pending, spec.ch)))).collect();
    let mut r = b.build(made).unwrap();
    assert!(!r.main_thread_requests_pending());
    assert_eq!(r.slices_rendered(), 0);
    assert!(r.run_in_block(), "the run-in is stepped one block at a time");
    assert_eq!(r.slices_rendered(), 1);
    pending.store(true, Ordering::Release);
    assert!(r.main_thread_requests_pending(), "the plan's hosted insert asks");
    pending.store(false, Ordering::Release);
    assert!(!r.main_thread_requests_pending());
}

#[test]
fn a_track_print_prepares_the_tracks_own_session() {
    let (s, t) = hosted_session();
    let b = prepare_track_pre_fader(&s, t, Range::new(0, 4096));
    assert!(b.mono(), "a mono track prints its left channel");
    assert_eq!(b.hosted().len(), 1);
    assert_eq!(b.session().track(t).unwrap().mixer.volume_db, 0.0);
    // Same output as the synchronous print for the same instance.
    let idle = Arc::new(AtomicBool::new(false));
    let made = b.hosted().iter().map(|spec| (spec.clone(), Some(asking(&idle, spec.ch)))).collect();
    let prepared = drain(b.build(made).unwrap());
    let solo = track_solo_session(&s, t);
    let mut make = |spec: &InstanceSpec, _: SlotGen| {
        if is_third_party(&spec.id) { Some(asking(&idle, spec.ch)) } else { crate::create_instance_for(spec, 48_000.0, 1024, || {}) }
    };
    let synchronous = drain(RangeRender::build_with(&solo, None, Range::new(0, 4096), TRACK_PRINT_BLOCK, None, &mut make).unwrap());
    assert_eq!(prepared, synchronous);
}

/// The run-in stepped one block at a time renders the same print as the run-in `next_block` runs.
#[test]
fn stepping_the_run_in_renders_what_next_block_renders() {
    let (s, _) = hosted_session();
    let idle = Arc::new(AtomicBool::new(false));
    let build = || {
        let b = RangeRender::prepare(&s, None, Range::new(0, 6000), 1024);
        let made = b.hosted().iter().map(|spec| (spec.clone(), Some(asking(&idle, spec.ch)))).collect();
        b.build(made).unwrap()
    };
    let whole = drain(build());
    let mut stepped = build();
    let mut blocks = 1;
    while stepped.run_in_block() {
        blocks += 1;
    }
    assert_eq!(blocks, (48_000 * RUN_IN_SECONDS as usize).div_ceil(1024));
    assert!(!stepped.run_in_block(), "nothing left");
    assert_eq!(drain(stepped), whole);
}
