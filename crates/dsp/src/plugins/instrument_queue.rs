//! Shared plumbing for the instruments: the ADSR, and ADR 0059's ownership ledger ([`ledger`])
//! with the hosted adapters' event queue ([`delivery`]) and the built-ins' ([`builtin`]) built on
//! it.

// The envelope moved to the shared instrument primitives (ADR 0041); its old path stays.
pub use transit_instrument_core::adsr::{Adsr, AdsrRates, Stage};

pub mod builtin;
pub mod delivery;
pub mod ledger;
mod pedal_values;

#[cfg(test)]
#[path = "instrument_queue/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "instrument_queue/separation_tests.rs"]
mod separation_tests;

#[cfg(test)]
#[path = "instrument_queue/supersede_tests.rs"]
mod supersede_tests;

#[cfg(test)]
#[path = "instrument_queue/pedal_value_tests.rs"]
mod pedal_value_tests;

#[cfg(test)]
#[path = "instrument_queue/pedal_value_property_tests.rs"]
mod pedal_value_property_tests;

#[cfg(test)]
#[path = "instrument_queue/builtin_tests.rs"]
pub(crate) mod builtin_tests;
