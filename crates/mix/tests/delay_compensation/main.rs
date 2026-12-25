//! Delay compensation: material placed at one timeline position leaves every output at one sample,
//! whatever path it takes (inserts, sends, sinks, hardware returns), live and offline.

mod bus_aux_interval;
mod external_instrument;
mod hardware_insert;
mod master_insert_latency;
mod midi_fx_latency;
mod offline_latency;
mod output_sinks;
mod path_pdc;
mod unavailable_return;

/// Counts only on the threads a test marks or measures, so the tests of one process do not see each other.
#[global_allocator]
static ALLOC: transit_rt::testing::CountingAlloc = transit_rt::testing::CountingAlloc;
