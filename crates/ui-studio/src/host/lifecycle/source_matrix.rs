//! ADR 0043 slice 1 groundwork: the slice-1 selected-source matrix (record section 2, amended
//! 2026-12-05) as a literal table, read by the host's admission of the followed source from
//! installment 1f.
//!
//! [`source_row`] has one line per selected-source message (Start, Continue, Stop, Song Position)
//! and twelve cells per line in the column order of ADR 0062's matrix ([`Col`]): S, SP, P, RP, CI,
//! W, R, STp, STr, STz, RND, and RE (ADR 0069's RecordEnding). A cell either names ops of ADR 0062's matrix literally
//! ([`SourceCell::Ops`]), refers to that matrix's C5 or C8 cell of the same column as the record
//! does ("uses the corresponding C5 stopping and finalization behavior", "SPP uses C8's effects in
//! every phase"), or is one of the two source-aware starts the main matrix has no op for.
//!
//! The cells, from the record's text:
//! - Start and Continue: in Stopped, one source-aware exact playback start; in StartPending,
//!   Playing, RecordPending, CountIn, WaitingForClock and Recording no effect; in Park the one
//!   held-start slot, keeping the message kind and generations, its target resolved only when Park
//!   completes; in Resume no effect (no deferred slot); Reset ignores them; Rendering refuses (Tn).
//! - Stop: in Stopped a no-op (never the host's Return to Zero); from StartPending through
//!   Recording C5 (Park with `end` AtCursor); in Park the held start dropped, the destination kept,
//!   no further Stop; in Resume and Reset C5 (Park AtCursor with a new Stop; Stop re-sent);
//!   Rendering refuses (Tn).
//! - Song Position: C8 in every column (Reset: no effect; Rendering: Tn).
//!
//! Precedence (record section 2: "Rendering refusals, faulted-start refusals and Reset's cells take
//! precedence" over duplicate filtering), applied by [`resolve`] after ingress validation and the
//! cancellation supersession of admission step 1: Rendering's cells are its refusal (Tn) first;
//! then, while `faulted`, every selected-source Start or Continue refuses with the fault's text in
//! every other phase ("A fault refuses every start"), including the phases whose cell is no effect
//! and Reset; only then do the phase cells apply, so Reset's cells are no effect or the re-sent
//! Stop. The fault changes no Stop or Song Position cell. Duplicate filtering follows, and only a
//! Song Position in a column where it is eligible can be suppressed ([`spp_suppression_eligible`]).

use super::matrix::{self, Col, Op, Refusal, Row};
use super::source::SourceMessage;

/// A row of the selected-source matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceRow {
    Start,
    Continue,
    Stop,
    SongPosition,
}

impl SourceRow {
    /// Every row, in the record's order.
    pub const ALL: [SourceRow; 4] = [SourceRow::Start, SourceRow::Continue, SourceRow::Stop, SourceRow::SongPosition];

    /// The row a message reads.
    pub fn of(message: &SourceMessage) -> SourceRow {
        match message {
            SourceMessage::Start => SourceRow::Start,
            SourceMessage::Continue => SourceRow::Continue,
            SourceMessage::Stop => SourceRow::Stop,
            SourceMessage::SongPosition(_) => SourceRow::SongPosition,
        }
    }
}

/// Which source start a start cell or a held start carries; its target is resolved at admission
/// (Start: `followed_start_target`; Continue: `continue_target`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartKind {
    Start,
    Continue,
}

/// One cell of the selected-source matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceCell {
    /// Ops of ADR 0062's matrix, named literally (`—`, Tn, `held start dropped`).
    Ops(&'static [Op]),
    /// ADR 0062's C5 (Stop) cell of the same column.
    AsC5,
    /// ADR 0062's C8 (Locate) cell of the same column, at the Song Position's target.
    AsC8,
    /// One source-aware exact playback start at the kind's target: never ordinary cursor Play,
    /// which substitutes the cycle start or pre-roll.
    ExactStart,
    /// Park's one held-start slot: the message kind and its source, port and reset generations,
    /// replacing an older held start; the target is resolved only when Park completes and the
    /// held request is admitted.
    Hold,
}

use SourceCell::{AsC5, AsC8, ExactStart, Hold};

const D: SourceCell = SourceCell::Ops(&[Op::Dash]);
const TN: SourceCell = SourceCell::Ops(&[Op::Refuse(Refusal::Tn)]);
const DROP_HELD: SourceCell = SourceCell::Ops(&[Op::DropHeld]);

/// The cells of one selected-source row, in column order S, SP, P, RP, CI, W, R, STp, STr, STz, RND,
/// RE. RecordEnding (ADR 0069 section 9.7: hardware sync adds no cell there, a selected source's
/// Stop is a Stop) reads as Recording does: Start and Continue no effect, Stop C5, Song Position
/// C8 (RecordEnding's C8 defers; a source message carries no command to defer, so it is dropped).
#[rustfmt::skip]
pub fn source_row(row: SourceRow) -> [SourceCell; 12] {
    match row {
        //                          S           SP    P     RP    CI    W     R     STp        STr   STz   RND   RE
        SourceRow::Start        => [ExactStart, D,    D,    D,    D,    D,    D,    Hold,      D,    D,    TN,   D],
        SourceRow::Continue     => [ExactStart, D,    D,    D,    D,    D,    D,    Hold,      D,    D,    TN,   D],
        SourceRow::Stop         => [D,          AsC5, AsC5, AsC5, AsC5, AsC5, AsC5, DROP_HELD, AsC5, AsC5, TN,   AsC5],
        SourceRow::SongPosition => [AsC8,       AsC8, AsC8, AsC8, AsC8, AsC8, AsC8, AsC8,      AsC8, AsC8, AsC8, AsC8],
    }
}

/// What a selected-source message does in a column, after precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved {
    /// Refused: the phase is kept, the text goes to the status line.
    Refused(Refusal),
    /// The ops of ADR 0062's matrix to apply (`[Dash]` is no effect).
    Ops(&'static [Op]),
    /// One source-aware exact playback start of this kind.
    ExactStart(StartKind),
    /// Held in Park's one held-start slot.
    Hold(StartKind),
}

/// The selected-source cell of `row` in `col`, resolved with the record's precedence: Rendering's
/// Tn, then the fault's refusal of every Start and Continue, then the phase cell. `faulted` is the
/// lifecycle's fault fact.
pub fn resolve(row: SourceRow, col: Col, faulted: bool) -> Resolved {
    let kind = match row {
        SourceRow::Continue => StartKind::Continue,
        _ => StartKind::Start,
    };
    let ops = |ops: &'static [Op]| match ops {
        [Op::Refuse(refusal)] => Resolved::Refused(*refusal),
        _ => Resolved::Ops(ops),
    };
    let cell = match source_row(row)[col.index()] {
        SourceCell::Ops(cell) => ops(cell),
        AsC5 => ops(matrix::row(Row::C5)[col.index()]),
        AsC8 => ops(matrix::row(Row::C8)[col.index()]),
        ExactStart => Resolved::ExactStart(kind),
        Hold => Resolved::Hold(kind),
    };
    // Rendering's cells (its Tn refusal) come first, even when faulted.
    if col == Col::Rnd {
        return cell;
    }
    // Then the fault refuses every start: Start and Continue in every other phase, including the
    // ones whose cell is no effect and Reset. Stop and Song Position keep their cells.
    if faulted && matches!(row, SourceRow::Start | SourceRow::Continue) {
        return Resolved::Refused(Refusal::Faulted);
    }
    cell
}

/// A Song Position in `col` may be compared with the pending position intentions and the current
/// position for duplicate suppression: never in Reset (no effect) or Rendering (refused), whose
/// cells take precedence, and never while the tick count is uncertain (record section 2: count
/// uncertainty prevents duplicate suppression even at the same numerical position).
pub fn spp_suppression_eligible(col: Col, count_uncertain: bool) -> bool {
    !count_uncertain && !matches!(col, Col::Stz | Col::Rnd)
}

#[cfg(test)]
#[path = "source_matrix_tests.rs"]
mod source_matrix_tests;
