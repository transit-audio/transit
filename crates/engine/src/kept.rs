//! Placing a kept recording again (ADR 0039 amendment, A.4): the narrow public facade over the
//! private placement transaction of a kept pass. It is not an engine command and is not in the
//! command table: a host calls it with the pass, the kept index it built and the target. It
//! refuses unless the engine may take an exclusive operation, checks the pass again (offered in the
//! open document, its folder valid and unchanged since the index was built, its audio readable),
//! and places it whole as one undo step, or changes nothing.

use crate::Engine;
use crate::kept_pass::KeptIndex;
use std::path::Path;
use transit_model::PassId;

pub use crate::kept_pass::place::{NOT_AVAILABLE, NOT_EXCLUSIVE, Placed, Refusal, STEP, Target};

/// Place the kept pass `pass` from its folder in `index` (built under the autosave `root`) as
/// `target` says; see the module documentation. A refusal changed nothing.
pub fn place(e: &mut Engine, root: &Path, index: &KeptIndex, pass: PassId, target: Target) -> Result<Placed, Refusal> {
    crate::kept_pass::place::place(e, root, index, pass, target)
}
