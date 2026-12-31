//! What the serial plan renderer puts out: the pinned goldens, and the same samples whatever the
//! block size, the edit sequence or the way the session was prepared.

#[path = "../common/tempo_scene.rs"]
mod tempo_scene;

mod clip_width;
mod compressor_detector;
mod filter_zero_latency_golden;
mod multiband_meters;
mod offline_goldens;
mod plan_parity;
mod prepared_params;
mod sampler_full_load;
mod sidechain;
mod tempo_goldens;
mod tempo_split;

/// Counts only on the threads a test marks or measures, so the tests of one process do not see each other.
#[global_allocator]
static ALLOC: transit_rt::testing::CountingAlloc = transit_rt::testing::CountingAlloc;
