//! `MixEngine::session` on an engine with a plan returns the plan's Session without building the
//! lazily built fallback, so its first call in a process allocates nothing (it is called inside a
//! plan adoption on the audio thread). Its own test binary: no other test can have built the
//! fallback first.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use transit_mix::{DeviceGeneration, MixEngine, RenderTarget};
use transit_rt::testing::{CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

#[test]
fn the_first_session_call_with_a_plan_allocates_nothing() {
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 };
    let engine = MixEngine::realtime(target);
    let (ptr, stats) = measure(|| Arc::as_ptr(engine.session()));
    assert!(stats.is_zero(), "the first call allocated: {stats:?}");
    assert!(!ptr.is_null());
}
