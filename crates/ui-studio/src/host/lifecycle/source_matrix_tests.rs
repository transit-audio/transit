//! ADR 0043 slice 1 groundwork: every cell of the selected-source matrix pinned in full. `GRID`
//! and `FAULTED` are written by hand from ADR 0043 section 2 (the slice-1 selected-source matrix,
//! "selected-source Stop while a Stop is pending" and "SPP in each phase"), with the C5 and C8
//! cells the record refers to spelled out from ADR 0062 tables.md section A, independently of
//! `source_row()`; `selected_source_matrix` renders what `resolve` gives for each cell in the same
//! notation and compares the two.
//!
//! Notation: a refusal is its code (`Tn`, `Faulted`); `—` is no effect; `start Start`,
//! `start Continue` the source-aware exact start; `hold Start`, `hold Continue` Park's held-start
//! slot; otherwise the main matrix's ops in order, by name.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::matrix::{Col, Op, Refusal, Row, row};
use super::super::phase::{AfterStop, ParkEnd, RenderJob, RenderOutcome, TransportPhase};
use super::super::source::{SongPosition, SourceMessage};
use super::*;

const TAKE_SAFE: &str = "Finish TakeSafe Retained";
const PASS_STOP: &str = "Finish Park DiscardDeferred";

/// Columns S, SP, P, RP, CI, W, R, STp, STr, STz, RND, RE (ADR 0069: as Recording, a source Stop is a
/// Stop; RecordEnding's C8 defers).
#[rustfmt::skip]
const GRID: [(SourceRow, [&str; 12]); 4] = [
    (SourceRow::Start,        ["start Start",              "—",               "—",                            "—",       "—",       "—",       "—",       "hold Start",       "—",                 "—",          "Tn", "—"]),
    (SourceRow::Continue,     ["start Continue",           "—",               "—",                            "—",       "—",       "—",       "—",       "hold Continue",    "—",                 "—",          "Tn", "—"]),
    (SourceRow::Stop,         ["—",                        "Park CloseGroup", "Park",                         PASS_STOP, PASS_STOP, PASS_STOP, PASS_STOP, "DropHeld",         "Park",              "ResendStop", "Tn", PASS_STOP]),
    (SourceRow::SongPosition, ["Cursor Position Retained", "Cursor Retained", "LocatePlayer Cursor Retained", TAKE_SAFE, TAKE_SAFE, TAKE_SAFE, TAKE_SAFE, "EndTarget Cursor", "Retarget Retained", "—",          "Tn", "Defer"]),
];

/// The same with `faulted`, from "A fault refuses every start with the existing fault text" and
/// the precedence (Rendering's Tn first, then the fault, then the phase cells): every Start and
/// Continue outside Rendering refuses with the fault, in Reset and in the phases whose cell is no
/// effect too; Stop and Song Position are unchanged.
#[rustfmt::skip]
const FAULTED: [(SourceRow, [&str; 12]); 4] = [
    (SourceRow::Start,        ["Faulted",                  "Faulted",         "Faulted",                      "Faulted", "Faulted", "Faulted", "Faulted", "Faulted",          "Faulted",           "Faulted",    "Tn", "Faulted"]),
    (SourceRow::Continue,     ["Faulted",                  "Faulted",         "Faulted",                      "Faulted", "Faulted", "Faulted", "Faulted", "Faulted",          "Faulted",           "Faulted",    "Tn", "Faulted"]),
    (SourceRow::Stop,         ["—",                        "Park CloseGroup", "Park",                         PASS_STOP, PASS_STOP, PASS_STOP, PASS_STOP, "DropHeld",         "Park",              "ResendStop", "Tn", PASS_STOP]),
    (SourceRow::SongPosition, ["Cursor Position Retained", "Cursor Retained", "LocatePlayer Cursor Retained", TAKE_SAFE, TAKE_SAFE, TAKE_SAFE, TAKE_SAFE, "EndTarget Cursor", "Retarget Retained", "—",          "Tn", "Defer"]),
];

fn render(resolved: Resolved) -> String {
    match resolved {
        Resolved::Refused(refusal) => format!("{refusal:?}"),
        Resolved::Ops([Op::Dash]) => "—".into(),
        Resolved::Ops(ops) => ops.iter().map(|op| format!("{op:?}")).collect::<Vec<_>>().join(" "),
        Resolved::ExactStart(kind) => format!("start {kind:?}"),
        Resolved::Hold(kind) => format!("hold {kind:?}"),
    }
}

#[test]
fn selected_source_matrix() {
    for (faulted, grid) in [(false, GRID), (true, FAULTED)] {
        assert_eq!(grid.map(|(row, _)| row), SourceRow::ALL, "one line per row, in order");
        for (row, cells) in grid {
            for col in Col::ALL {
                assert_eq!(render(resolve(row, col, faulted)), cells[col.index()], "{row:?} in {col:?}, faulted {faulted}");
            }
        }
    }
}

/// Every phase the lifecycle defines (Park with each end, Rendering live and retired) and every
/// message reaches a cell; the Park ends share one column.
#[test]
fn every_phase_and_message_has_a_cell() {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let ticket = control.prepare().unwrap().ticket();
    let park = |end| TransportPhase::StopPending { then: AfterStop::Park { end } };
    let phases = [
        TransportPhase::Stopped,
        TransportPhase::StartPending,
        TransportPhase::Playing,
        TransportPhase::RecordPending { ticket, from: Some(0), count_in: None },
        TransportPhase::CountIn { ticket, from: 0, plan: transit_playback::CountIn { frames: 96_000, beat: 24_000, per_bar: 4 } },
        TransportPhase::WaitingForClock { ticket, from: None, count_in: None },
        TransportPhase::Recording {
            latch: transit_playback::record::start::Point {
                host_ns: 1,
                output_frame: 2,
                position: transit_playback::timeline_map::Position { sample: 3, fraction: 0, denominator: 1 },
            },
            count_in: None,
        },
        TransportPhase::RecordEnding {
            latch: transit_playback::record::start::Point {
                host_ns: 1,
                output_frame: 2,
                position: transit_playback::timeline_map::Position { sample: 3, fraction: 0, denominator: 1 },
            },
            count_in: None,
        },
        park(ParkEnd::AtCursor),
        park(ParkEnd::Target(500)),
        park(ParkEnd::ReturnToZero),
        park(ParkEnd::Kept),
        TransportPhase::StopPending { then: AfterStop::Resume(500) },
        TransportPhase::StopPending { then: AfterStop::Reset },
        TransportPhase::Rendering { job: RenderJob::Live },
        TransportPhase::Rendering { job: RenderJob::Retired { result: Some(RenderOutcome::Completed), reason: None, then_reset: false } },
    ];
    let cols: std::collections::HashSet<Col> = phases.iter().map(Col::of).collect();
    assert_eq!(cols, Col::ALL.into_iter().collect(), "every column is reached by a phase");
    let messages = [SourceMessage::Start, SourceMessage::Continue, SourceMessage::Stop, SourceMessage::SongPosition(SongPosition::new(16).unwrap())];
    for phase in &phases {
        for message in &messages {
            for faulted in [false, true] {
                let resolved = resolve(SourceRow::of(message), Col::of(phase), faulted);
                assert!(!matches!(resolved, Resolved::Ops([])), "{message:?} in {phase:?} has an empty cell");
            }
        }
    }
    assert_eq!(messages.iter().map(SourceRow::of).collect::<Vec<_>>(), SourceRow::ALL);
}

/// Record section 2's precedence: Rendering's refusal first, then the fault's refusal of every
/// start (Reset included), then the phase cells (Reset's among them), all before duplicate
/// filtering.
#[test]
fn rendering_then_fault_then_phase_cells() {
    for row in SourceRow::ALL {
        for faulted in [false, true] {
            assert_eq!(resolve(row, Col::Rnd, faulted), Resolved::Refused(Refusal::Tn), "{row:?}: Rendering refuses with Tn, even faulted");
        }
    }
    for row in [SourceRow::Start, SourceRow::Continue] {
        assert_eq!(resolve(row, Col::Stz, false), Resolved::Ops(&[Op::Dash]), "{row:?}: Reset ignores it");
        assert_eq!(resolve(row, Col::Stz, true), Resolved::Refused(Refusal::Faulted), "{row:?}: the fault refuses it in Reset");
    }
    for faulted in [false, true] {
        assert_eq!(resolve(SourceRow::SongPosition, Col::Stz, faulted), Resolved::Ops(&[Op::Dash]), "Reset ignores Song Position, faulted {faulted}");
        assert_eq!(resolve(SourceRow::Stop, Col::Stz, faulted), Resolved::Ops(&[Op::ResendStop]), "Reset re-sends Stop, faulted {faulted}");
    }
    for col in Col::ALL {
        let eligible = !matches!(col, Col::Stz | Col::Rnd);
        assert_eq!(spp_suppression_eligible(col, false), eligible, "{col:?}");
        assert!(!spp_suppression_eligible(col, true), "{col:?}: count uncertainty prevents suppression");
    }
}

/// A selected-source message is not mapped onto the host's ordinary commands: Start and Continue
/// never become ordinary Play (no new group, join or Return to Zero), and Stop never invokes the
/// second-Stop or stopped Return to Zero. Stop differs from C5 only in Stopped and Park; Song
/// Position is C8 in every column.
#[test]
fn source_messages_are_source_aware() {
    for col in Col::ALL {
        for row in SourceRow::ALL {
            if let Resolved::Ops(ops) = resolve(row, col, false) {
                for op in ops {
                    assert!(!matches!(op, Op::Sp | Op::Join | Op::NewGroup | Op::ParkRtz | Op::EndRtz | Op::Hold), "{row:?} in {col:?}: {op:?}");
                }
            }
        }
        let c5 = Resolved::Ops(row(Row::C5)[col.index()]);
        let c5 = if col == Col::Rnd { Resolved::Refused(Refusal::Tn) } else { c5 };
        let differs = resolve(SourceRow::Stop, col, false) != c5;
        assert_eq!(differs, matches!(col, Col::S | Col::Stp), "{col:?}");
        let c8 = if col == Col::Rnd { Resolved::Refused(Refusal::Tn) } else { Resolved::Ops(row(Row::C8)[col.index()]) };
        assert_eq!(resolve(SourceRow::SongPosition, col, false), c8, "{col:?}");
    }
}
