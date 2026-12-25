//! The audio thread's budget: a device's block, parameter change and reset allocate and free nothing.

mod builtin_ledger_alloc;
mod live_loudness;
mod macro_osc_release_alloc;
mod modal_voice_alloc;
mod modulator_alloc;
mod multiband_dynamics_alloc;
mod resonator_alloc;
mod sampler_core_alloc;
mod sampler_full_load;
mod texture_alloc;
mod texture_synth_alloc;
mod time_stretcher_alloc;

/// Counts only on the threads a test measures, so the tests of one process do not see each other.
#[global_allocator]
static ALLOC: transit_rt::testing::CountingAlloc = transit_rt::testing::CountingAlloc;
