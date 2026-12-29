//! ADR 0069 section 9 (installment U1): the RecordEnding phase amending ADR 0062. Its column of the
//! matrix pinned cell by cell in the notation of `grid_tests.rs` (V4a included), the changed C7
//! cell of Recording, the record-off receipts it reads, two deferred Records cancelling each other,
//! the status text while commands wait, its capabilities, and the integration path: the record-off
//! submitted and tracked on entry, a refused one handled as R8, the take placed once by R7 without
//! a second record-off, and the deferred commands released in order in the phase it leaves to.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::grid_tests::{column_phase, render, row_event, row_facts};
use super::*;
use std::time::Duration;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, Ticket};
use transit_playback::timeline_map::Position;

fn latch() -> Point {
    Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } }
}

const PLAN: CountIn = CountIn { frames: 96_000, beat: 24_000, per_bar: 4 };

fn ending() -> TransportPhase {
    TransportPhase::RecordEnding { latch: latch(), count_in: Some(PLAN) }
}

/// The RE column of ADR 0069 section 9.6 (the cells the record names, and "as the R column" for
/// the rows it says so of), in `grid_tests.rs`'s notation. R7 and R8 are pinned with the receipt
/// of the record-off that ends the pass.
#[rustfmt::skip]
const RE: [(Row, &str); 50] = [
    (Row::C1, "RE: def"),
    (Row::C2, "RE: def"),
    (Row::C3, "RE: def"),
    (Row::C4, "STp: Stop, !, deferred discarded"),
    (Row::C5, "STp: Stop, !, deferred discarded"),
    (Row::C6, "STp: Stop, !, deferred discarded"),
    (Row::C7, "RE: def record"),
    (Row::C8, "RE: def"),
    (Row::C9, "Th"),
    (Row::C10, "RE: position:at"),
    (Row::C11, "RE: release"),
    (Row::C12, "STz: Stop, !"),
    (Row::C13, "RE: def"),
    (Row::R1, "—"),
    (Row::R2, "RE: Tp"),
    (Row::R3, "—"),
    (Row::R4, "—"),
    (Row::R5, "—"),
    (Row::R6, "—"),
    (Row::R7, "S: !, \"Stopped\", deferred released"),
    (Row::R8, "STp: Stop, !, Tp, deferred discarded"),
    (Row::R9, "RE: Tp"),
    (Row::R10, "RE: \"All MIDI notes off\""),
    (Row::R11, "RE: msg"),
    (Row::R12, "RE: Tp"),
    (Row::R13, "S: retire all, faulted, !, msg"),
    (Row::O1, "—"),
    (Row::O2, "—"),
    (Row::O3, "—"),
    (Row::O4, "—"),
    (Row::O5, "—"),
    (Row::O6, "S: retained:pos, !, deferred released"),
    (Row::O7, "—"),
    (Row::O8, "S: !, \"Stopped\", deferred released"),
    (Row::E1, "Tx"),
    (Row::E2, "—"),
    (Row::E3a, "—"),
    (Row::E3, "—"),
    (Row::E5, "—"),
    (Row::W1, "—"),
    (Row::V1, "STp: Stop, !, deferred discarded, msg"),
    (Row::V2, "STp: Stop, !, deferred discarded, msg"),
    (Row::V3, "S: retire all, !, msg"),
    (Row::V4a, "Td"),
    (Row::V4b, "S: retire all, fault cleared"),
    (Row::V5, "STp: offers cancelled, held dropped, deferred discarded, recovering, msg, Stop, !"),
    (Row::V6, "RE: msg"),
    (Row::L1, "RE: keep loop"),
    (Row::T1, "—"),
    (Row::H2, "—"),
];

/// The event each row is pinned with in RE: the grid's, except R7 and R8, which act there only for
/// the receipt of the record-off that ends the pass.
fn re_event(row: Row) -> Event {
    match row {
        Row::R7 => Event::EndingRecordOffApplied,
        Row::R8 => Event::EndingRecordOffRefused,
        row => row_event(row, Col::Re),
    }
}

#[test]
fn the_record_ending_column_cell_by_cell() {
    let mut wrong = Vec::new();
    for (row, want) in RE {
        let before = column_phase(Col::Re, row);
        assert_eq!(before, ending());
        let step = next(&before, &re_event(row), &row_facts(row));
        let got = render(&before, &step);
        if got != want {
            wrong.push(format!("{row:?} RE: want {want}, got {got}"));
        }
    }
    assert!(wrong.is_empty(), "{} cells differ:\n{}", wrong.len(), wrong.join("\n"));
    assert_eq!(RE.map(|(row, _)| row), Row::ALL, "the column has every row, in tables.md order");
}

/// C7 in Recording, changed by section 9.6: RE, record-off submitted and tracked, the payload
/// carried unchanged, no Stop, no finalization yet.
#[test]
fn record_while_recording_enters_record_ending_and_submits_the_record_off() {
    let recording = TransportPhase::Recording { latch: latch(), count_in: Some(PLAN) };
    let step = next(&recording, &row_event(Row::C7, Col::R), &row_facts(Row::C7));
    assert_eq!(step.phase, ending());
    assert_eq!(step.effects, vec![Effect::SubmitRecordOff]);
    assert_eq!(step.result, Ok(Disposition::Submitted));
}

/// R7 with fresh playback observed: the take is placed and the transport plays on, "Playing"
/// (section 9.4), the deferred commands released once in Playing.
#[test]
fn the_ending_record_offs_receipt_places_the_take_and_plays_on() {
    let facts = Facts { playing: true, ..row_facts(Row::R7) };
    let step = next(&ending(), &Event::EndingRecordOffApplied, &facts);
    assert_eq!(step.phase, TransportPhase::Playing);
    assert_eq!(step.effects, vec![Effect::FinishPass, Effect::Outcome(Outcome::Playing), Effect::ReleaseDeferred]);
}

/// Another record-off's receipt (an older pass's, a Stop's finalization) is not this pass's end:
/// in RE it changes nothing.
#[test]
fn only_the_ending_record_offs_receipt_acts_in_record_ending() {
    for event in [Event::RecordOffApplied, Event::RecordOffRefused] {
        for playing in [false, true] {
            let step = next(&ending(), &event, &Facts { playing, ..Facts::default() });
            assert_eq!((step.phase, step.effects.len()), (ending(), 0), "{event:?} playing {playing}");
        }
    }
}

/// Section 9.5: a Record arriving while a Record is deferred removes both, with "Record cancelled";
/// the deferred list's bound and the fault refuse it as every deferred start.
#[test]
fn a_second_record_while_one_is_deferred_cancels_both() {
    let record = row_event(Row::C7, Col::Re);
    let first = next(&ending(), &record, &Facts::default());
    assert_eq!((first.effects.clone(), first.result), (vec![Effect::DeferRecord], Ok(Disposition::Deferred)));
    let second = next(&ending(), &record, &Facts { deferred: 1, record_deferred: true, ..Facts::default() });
    assert_eq!(second.phase, ending());
    assert_eq!(second.effects, vec![Effect::CancelDeferredRecord, Effect::Message(Message::RecordCancelled)]);
    assert_eq!(second.result, Ok(Disposition::NoEffect));
    let full = next(&ending(), &record, &Facts { deferred: DEFERRED_LIMIT, ..Facts::default() });
    assert_eq!(full.result, Err(Refusal::DeferredFull));
    let faulted = next(&ending(), &record, &Facts { faulted: true, ..Facts::default() });
    assert_eq!(faulted.result, Err(Refusal::Faulted));
}

/// Section 9.3 and 9.5: RecordEnding engages recording (tempo edits stay refused) and finalizes;
/// it is not exclusive; its own state text is none, and "Finishing the take" shows while commands
/// wait, with the count when more than one does.
#[test]
fn record_ending_capabilities_and_the_waiting_text() {
    let mut requests: Ledger<u64> = Ledger::default();
    requests.ending_record_off(7);
    let caps = capabilities(&ending(), &requests, Beside::default());
    assert!(caps.record_engaged && caps.finalizing && caps.work_outstanding && !caps.exclusive_ok, "{caps:?}");
    assert!(record_engaged(&ending()) && running(&ending()) && transport_active(&ending()));
    assert_eq!(state_text(&ending(), false), None);
    assert_eq!(finishing_text(0), None);
    assert_eq!(finishing_text(1), Some("Finishing the take"));
    assert_eq!(finishing_text(2), Some("Finishing the take: 2 commands waiting"));
    assert_eq!(finishing_text(DEFERRED_LIMIT), Some("Finishing the take: 32 commands waiting"));
}

// ---- the integration path ----

/// One call the adapter made, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Submit(Submission),
    /// The finalization, and whether it was told the pass's record-off was already sent.
    Finish {
        record_off_sent: bool,
    },
}

/// A Player that tracks every submission under the next sequence, or refuses the record-off that
/// ends a pass when `refuse_ending` says so; a finalization submits its record-off only when the
/// pass's was not sent already.
#[derive(Default)]
struct Port2 {
    next: u64,
    refuse_ending: bool,
    calls: Vec<Call>,
}

impl Port<u64> for Port2 {
    fn submit(&mut self, submission: Submission) -> Submitted<u64> {
        self.calls.push(Call::Submit(submission));
        if self.refuse_ending && submission == Submission::EndingRecordOff {
            return Submitted::Refused("busy".into());
        }
        self.next += 1;
        Submitted::Tracked(self.next)
    }

    fn host(&mut self, _effect: Effect, _requests: &Ledger<u64>) -> Vec<Submitted<u64>> {
        Vec::new()
    }

    fn finish_pass(&mut self, _faulted: bool, _count_in: Option<CountIn>, record_off_sent: bool) -> Option<Submitted<u64>> {
        self.calls.push(Call::Finish { record_off_sent });
        if record_off_sent {
            return None;
        }
        self.next += 1;
        Some(Submitted::Tracked(self.next))
    }

    fn record_refused(&mut self, _start: RecordStart) {}

    fn admit_held(&mut self, _held: Held) {}
}

type L = Lifecycle<u64, &'static str>;

fn admit(l: &mut L, port: &mut Port2, event: Event, command: Option<&'static str>, o: Observed) -> Applied<&'static str> {
    l.admit(HostEvent::new(event).unwrap(), o, command, Duration::ZERO, port)
}

fn record_prep() -> RecordPrep {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let ticket: Ticket = control.prepare().unwrap().ticket();
    RecordPrep::Ready(RecordStart { ticket, from: None, count_in: None })
}

fn playing() -> Observed {
    Observed { playing: true, ..Observed::default() }
}

/// Record while recording: RE, the record-off submitted and tracked as the pass's; PlayExact and a
/// ruler click arriving meanwhile are deferred in order; the record-off's receipt places the take
/// once, with no second record-off, and the transport plays on with the two released in order.
#[test]
fn deferred_commands_are_released_in_order_after_the_take_is_placed() {
    let (mut l, mut port) = (L::default(), Port2::default());
    l.phase = TransportPhase::Recording { latch: latch(), count_in: None };
    admit(&mut l, &mut port, Event::Record(record_prep()), Some("record"), playing());
    assert!(matches!(l.phase, TransportPhase::RecordEnding { .. }), "{:?}", l.phase);
    assert_eq!(port.calls, vec![Call::Submit(Submission::EndingRecordOff)]);
    let record_off = port.next;
    assert!(l.requests.ending_tracked() && l.requests.tracked().record_off);
    assert_eq!(admit(&mut l, &mut port, Event::PlayExact(48_000), Some("play exact"), playing()).step.result, Ok(Disposition::Deferred));
    assert_eq!(admit(&mut l, &mut port, Event::RulerClick(96_000), Some("ruler click"), playing()).step.result, Ok(Disposition::Deferred));
    assert_eq!(l.deferred.commands().copied().collect::<Vec<_>>(), vec!["play exact", "ruler click"]);
    let runtime = l.requests.runtime();
    let receipt = l.receipt(runtime, record_off, ReceiptKind::Applied).unwrap();
    assert_eq!(receipt.event(), Event::EndingRecordOffApplied);
    let applied = l.deliver(receipt, playing(), Duration::ZERO, &mut port).unwrap();
    assert_eq!(l.phase, TransportPhase::Playing);
    assert_eq!(applied.released, vec!["play exact", "ruler click"], "released once, in order, in Playing");
    assert_eq!(port.calls.iter().filter(|c| matches!(c, Call::Finish { .. })).count(), 1, "placed once");
    assert_eq!(port.calls.last(), Some(&Call::Finish { record_off_sent: true }), "no second record-off");
    assert!(l.deferred.is_empty() && !l.requests.tracked().record_off);
}

/// Playback ended by itself before the record-off's receipt (O6 in RE): Stopped, the take placed
/// without a second record-off, the deferred commands released in Stopped; a Stop in RE instead
/// discards them and does not submit the record-off again.
#[test]
fn deferred_work_is_released_in_stopped_after_a_natural_end_and_discarded_after_stop() {
    for natural_end in [true, false] {
        let (mut l, mut port) = (L::default(), Port2::default());
        l.phase = TransportPhase::Recording { latch: latch(), count_in: None };
        admit(&mut l, &mut port, Event::Record(record_prep()), Some("record"), playing());
        admit(&mut l, &mut port, Event::Play, Some("play"), playing());
        let applied = if natural_end {
            admit(&mut l, &mut port, Event::StoppedByItself, None, Observed::default())
        } else {
            admit(&mut l, &mut port, Event::Stop, Some("stop"), playing())
        };
        assert_eq!(port.calls.iter().filter(|c| matches!(c, Call::Submit(Submission::EndingRecordOff | Submission::RecordOff))).count(), 1);
        assert!(port.calls.contains(&Call::Finish { record_off_sent: true }), "natural end {natural_end}");
        if natural_end {
            assert_eq!(l.phase, TransportPhase::Stopped);
            assert_eq!(applied.released, vec!["play"], "released in Stopped");
        } else {
            assert!(matches!(l.phase, TransportPhase::StopPending { .. }), "{:?}", l.phase);
            assert!(applied.released.is_empty() && l.deferred.is_empty(), "discarded");
        }
    }
}

/// MIDI transport lost while the take finishes (V5 in RE, section 9.5's discard list): the row's
/// every-column header discards the deferred commands, so a ruler click waiting there is never
/// replayed into a later pass (where C8 in Recording would end that take at its latch). Control:
/// `DiscardDeferred` removed from V5's header in `matrix::header`.
#[test]
fn midi_transport_lost_while_the_take_finishes_discards_the_deferred_commands() {
    let (mut l, mut port) = (L::default(), Port2::default());
    l.phase = TransportPhase::Recording { latch: latch(), count_in: None };
    admit(&mut l, &mut port, Event::Record(record_prep()), Some("record"), playing());
    admit(&mut l, &mut port, Event::RulerClick(96_000), Some("ruler click"), playing());
    assert_eq!(l.deferred.commands().copied().collect::<Vec<_>>(), vec!["ruler click"]);
    let applied = admit(&mut l, &mut port, Event::MidiTransportLost, None, playing());
    assert!(matches!(l.phase, TransportPhase::StopPending { .. }), "{:?}", l.phase);
    assert!(applied.released.is_empty() && l.deferred.is_empty(), "discarded, not kept for a later release");
    assert!(port.calls.contains(&Call::Finish { record_off_sent: true }), "the pass finalized without a second record-off");
}

/// A record-off submission refused without a fault is handled as R8 (section 9.2): StopPending
/// Park, its Stop submitted before the finalization, the deferred commands discarded.
#[test]
fn a_refused_ending_record_off_is_handled_as_r8() {
    let (mut l, mut port) = (L::default(), Port2 { refuse_ending: true, ..Port2::default() });
    l.phase = TransportPhase::Recording { latch: latch(), count_in: None };
    let applied = admit(&mut l, &mut port, Event::Record(record_prep()), Some("record"), playing());
    assert!(matches!(l.phase, TransportPhase::StopPending { then: AfterStop::Park { .. } }), "{:?}", l.phase);
    assert_eq!(applied.first_refusal.as_deref(), Some("busy"), "the command answers the refusal");
    assert_eq!(
        port.calls,
        vec![Call::Submit(Submission::EndingRecordOff), Call::Submit(Submission::Stop), Call::Finish { record_off_sent: true }],
        "the Stop first, then the finalization; the refused record-off is not tried again"
    );
    assert_eq!(l.requests.tracked().stops, 1);
    assert!(!l.requests.ending_tracked());
}

/// Two Records through the adapter: the first is deferred as a Record, the second removes it and
/// says so; what else waits stays, in order.
#[test]
fn two_deferred_records_cancel_each_other_through_the_adapter() {
    let (mut l, mut port) = (L::default(), Port2::default());
    l.phase = TransportPhase::Recording { latch: latch(), count_in: None };
    admit(&mut l, &mut port, Event::Record(record_prep()), Some("record"), playing());
    admit(&mut l, &mut port, Event::Play, Some("play"), playing());
    admit(&mut l, &mut port, Event::Record(record_prep()), Some("record again"), playing());
    assert!(l.deferred.has_record());
    let cancelled = admit(&mut l, &mut port, Event::Record(record_prep()), Some("record a third time"), playing());
    assert!(cancelled.step.effects.contains(&Effect::Message(Message::RecordCancelled)));
    assert!(!l.deferred.has_record());
    assert_eq!(l.deferred.commands().copied().collect::<Vec<_>>(), vec!["play"]);
}
