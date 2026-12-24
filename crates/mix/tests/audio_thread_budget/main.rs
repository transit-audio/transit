//! The audio thread's budget: no allocation, no free and a bounded amount of reading per block.

mod chase_cost;
mod event_alloc_probe;
mod macro_osc_alloc_probe;
mod plan_alloc_probe;

/// Counts only on the threads a test marks or measures, so the tests of one process do not see each other.
#[global_allocator]
static ALLOC: transit_rt::testing::CountingAlloc = transit_rt::testing::CountingAlloc;
