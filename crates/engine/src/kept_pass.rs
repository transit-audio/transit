//! Recordings kept but not placed, identified as passes (ADR 0039 amendment, A.4): the opaque
//! identity of a refused pass and its mint.

use crate::{Engine, EngineError, Result};
use transit_model::PassId;

/// A new pass identity: 128 bits from the operating system's random source. A collision with an
/// identity already kept is checked when the pass is retained, not here.
pub fn mint() -> Result<PassId> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| EngineError::Io(format!("no random bytes for a recording pass identity: {err}")))?;
    Ok(PassId::from_bits(u128::from_le_bytes(bytes)))
}

impl Engine {
    /// A new pass identity ([`mint`]); in tests, the next one injected first.
    pub fn new_pass_id(&mut self) -> Result<PassId> {
        match self.pass_ids.pop_front() {
            Some(id) => Ok(id),
            None => mint(),
        }
    }
}

#[cfg(test)]
#[path = "tests_kept_pass.rs"]
mod tests;
