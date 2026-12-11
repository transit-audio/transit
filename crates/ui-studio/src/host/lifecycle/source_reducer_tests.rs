//! ADR 0043 slice 1 (installment 1b): the source-aware lifecycle events at reducer level: the one
//! held-start slot and newer-start replacement, the exact start's retained write on admission only
//! (ruling 3) with the reopen-pending refusal (ruling 2), the inherited deferred bound, the refusal
//! texts' kinds, and Stop and Song Position through ADR 0062's C5 and C8 cells.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::host::lifecycle::{
    AfterStop, DEFERRED_LIMIT, Facts, Ledger, Lifecycle, Observed, ParkEnd, Port, RecordStart, Refusal, RenderJob, Submission, Submitted, next,
};
use std::time::Duration;
use transit_playback::CountIn;
use transit_playback::timeline_map::Position;

const PARK: TransportPhase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } };
const RESUME: TransportPhase = TransportPhase::StopPending { then: AfterStop::Resume(700) };

fn start(kind: StartKind, source_generation: u64) -> SourceAction {
    SourceAction::Start(SourceStart { kind, source_generation, port_generation: 3, seq: 0 })
}

fn targets() -> StartTargets {
    StartTargets { effective_cycle: None, session_start: -96_000, retained: 0 }
}

fn facts() -> Facts {
    Facts { reset_generation: 2, ..Facts::default() }
}

/// Every phase of the eleven columns.
fn phases() -> Vec<TransportPhase> {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let ticket = control.prepare().unwrap().ticket();
    let plan = CountIn { frames: 96_000, beat: 24_000, per_bar: 4 };
    let latch = transit_playback::record::start::Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } };
    vec![
        TransportPhase::Stopped,
        TransportPhase::StartPending,
        TransportPhase::Playing,
        TransportPhase::RecordPending { ticket, from: Some(0), count_in: Some(plan) },
        TransportPhase::CountIn { ticket, from: 0, plan },
        TransportPhase::WaitingForClock { ticket, from: Some(0), count_in: None },
        TransportPhase::Recording { latch, count_in: None },
        PARK,
        RESUME,
        TransportPhase::StopPending { then: AfterStop::Reset },
        TransportPhase::Rendering { job: RenderJob::Live },
    ]
}

/// A Player that tracks every submission and records held admissions.
#[derive(Default)]
struct Quiet {
    next: u64,
}

impl Port<u64> for Quiet {
    fn submit(&mut self, _submission: Submission) -> Submitted<u64> {
        self.next += 1;
        Submitted::Tracked(self.next)
    }
    fn host(&mut self, _effect: Effect, _requests: &Ledger<u64>) -> Vec<Submitted<u64>> {
        Vec::new()
    }
    fn finish_pass(&mut self, _faulted: bool, _count_in: Option<CountIn>, _record_off_sent: bool) -> Option<Submitted<u64>> {
        None
    }
    fn record_refused(&mut self, _start: RecordStart) {}
    fn admit_held(&mut self, _held: Held) {}
}

#[test]
fn park_has_one_held_slot_and_a_newer_start_replaces_whatever_it_holds() {
    let mut l = Lifecycle::<u64, &'static str> { phase: PARK, reset_generation: 2, ..Lifecycle::default() };
    let mut port = Quiet::default();
    let o = Observed::default();
    let admit = |l: &mut Lifecycle<u64, &'static str>, port: &mut Quiet, action| l.admit_source(action, targets(), o, Duration::ZERO, port);
    // A source Start is held with its kind and generations, no target, and writes no position.
    let held = admit(&mut l, &mut port, start(StartKind::Start, 7));
    assert_eq!(held.step.result, Ok(Disposition::Held));
    assert!(!held.step.effects.iter().any(|e| matches!(e, Effect::SetRetained(_) | Effect::SetCursor(_) | Effect::SetPosition(_))));
    let source = |kind, source_generation| Held {
        start: StartCommand::Source(SourceStart { kind, source_generation, port_generation: 3, seq: 0 }),
        generation: 2,
    };
    assert_eq!(l.held.get(), Some(source(StartKind::Start, 7)));
    assert_eq!(l.phase, PARK);
    // A newer source start replaces it.
    admit(&mut l, &mut port, start(StartKind::Continue, 8));
    assert_eq!(l.held.get(), Some(source(StartKind::Continue, 8)));
    // An ordinary held start shares the same slot and replaces it ...
    l.admit(crate::host::lifecycle::HostEvent::new(Event::Play).unwrap(), o, None, Duration::ZERO, &mut port);
    assert_eq!(l.held.get(), Some(Held { start: StartCommand::Play, generation: 2 }));
    // ... and a newer source start replaces the ordinary one.
    admit(&mut l, &mut port, start(StartKind::Start, 9));
    assert_eq!(l.held.get(), Some(source(StartKind::Start, 9)));
    // The slot counts as held work: no exclusive operation while it holds a source start.
    assert!(!l.facts(o).exclusive_ok());
    // A source Stop drops it, keeps Park's destination and submits nothing.
    let stop = admit(&mut l, &mut port, SourceAction::Stop);
    assert_eq!((stop.step.effects.as_slice(), stop.step.result), (&[Effect::DropHeld][..], Ok(Disposition::NoEffect)));
    assert_eq!((l.held.get(), l.phase), (None, PARK));
    assert_eq!(port.next, 0, "nothing was submitted");
}

#[test]
fn an_exact_start_writes_retained_to_its_floored_target_only_when_admitted() {
    let stopped = TransportPhase::Stopped;
    let exact = |action: SourceAction, targets: StartTargets, facts: &Facts| next_source(&stopped, &action, facts, &targets);
    let admitted = |at| Step {
        phase: TransportPhase::StartPending,
        effects: vec![Effect::NewGroup, Effect::SubmitStart(StartCommand::PlayExact(at)), Effect::SetRetained(at)],
        result: Ok(Disposition::Submitted),
    };
    let cycle = |start, end| StartTargets { effective_cycle: Some(transit_time::Range { start, end }), ..targets() };
    // Start: the effective cycle's start at or after bar 1, otherwise bar 1.
    assert_eq!(exact(start(StartKind::Start, 1), cycle(48_000, 96_000), &facts()), admitted(48_000));
    assert_eq!(exact(start(StartKind::Start, 1), cycle(-24_000, 96_000), &facts()), admitted(0));
    assert_eq!(exact(start(StartKind::Start, 1), targets(), &facts()), admitted(0));
    // Continue: the retained position floored at the session start, which may be before bar 1.
    let retained = |retained| StartTargets { retained, ..targets() };
    assert_eq!(exact(start(StartKind::Continue, 1), retained(-24_000), &facts()), admitted(-24_000));
    assert_eq!(exact(start(StartKind::Continue, 1), retained(-200_000), &facts()), admitted(-96_000));
    // Refused (reopen pending: Tr, ruling 2; faulted): nothing written.
    let reopen = Facts { reopen_pending: true, ..facts() };
    assert_eq!(exact(start(StartKind::Continue, 1), retained(5), &reopen), Step { phase: stopped, effects: Vec::new(), result: Err(Refusal::Tr) });
    let faulted = Facts { faulted: true, ..facts() };
    assert_eq!(exact(start(StartKind::Start, 1), targets(), &faulted).result, Err(Refusal::Faulted));
    // No effect and held cells write nothing either.
    for phase in phases().into_iter().filter(|p| *p != stopped) {
        for kind in [StartKind::Start, StartKind::Continue] {
            let step = next_source(&phase, &start(kind, 1), &facts(), &retained(5));
            assert!(!step.effects.iter().any(|e| matches!(e, Effect::SetRetained(_))), "{phase:?} {kind:?}: {step:?}");
        }
    }
}

#[test]
fn source_starts_take_no_deferred_slot_and_refuse_with_the_inherited_refusals() {
    // Resume with every deferred slot taken: a source Start or Continue is no effect, never a
    // deferral or the 33rd command's refusal; the ordinary command still meets the bound.
    let full = Facts { deferred: DEFERRED_LIMIT, ..facts() };
    for kind in [StartKind::Start, StartKind::Continue] {
        let step = next_source(&RESUME, &start(kind, 1), &full, &targets());
        assert_eq!(step, Step { phase: RESUME, effects: Vec::new(), result: Ok(Disposition::NoEffect) });
    }
    assert_eq!(next(&RESUME, &Event::Play, &full).result, Err(Refusal::DeferredFull));
    // Rendering refuses every source event with the render's refusal (Tn), even when faulted.
    let rendering = TransportPhase::Rendering { job: RenderJob::Live };
    for faulted in [false, true] {
        let f = Facts { faulted, ..facts() };
        for action in [start(StartKind::Start, 1), start(StartKind::Continue, 1), SourceAction::Stop, SourceAction::Locate(10)] {
            assert_eq!(next_source(&rendering, &action, &f, &targets()), Step { phase: rendering, effects: Vec::new(), result: Err(Refusal::Tn) });
        }
    }
    // Otherwise a fault refuses every source start with the fault's refusal, including Park's hold,
    // Reset and the no-effect cells; Stop and Song Position keep their cells.
    let faulted = Facts { faulted: true, ..facts() };
    for phase in phases().into_iter().filter(|p| *p != rendering) {
        for kind in [StartKind::Start, StartKind::Continue] {
            assert_eq!(next_source(&phase, &start(kind, 1), &faulted, &targets()).result, Err(Refusal::Faulted), "{phase:?}");
        }
        assert!(next_source(&phase, &SourceAction::Stop, &faulted, &targets()).result.is_ok(), "{phase:?}");
    }
}

#[test]
fn source_stop_and_song_position_apply_the_c5_and_c8_cells_of_their_column() {
    let at = 12_000;
    let f = Facts { group: crate::host::lifecycle::StartGroup { members: 1, applied: false }, ..facts() };
    for phase in phases() {
        let stop = next_source(&phase, &SourceAction::Stop, &f, &targets());
        let locate = next_source(&phase, &SourceAction::Locate(at), &f, &targets());
        match phase {
            TransportPhase::Rendering { .. } => {
                assert_eq!((stop.result, locate.result), (Err(Refusal::Tn), Err(Refusal::Tn)));
                continue;
            }
            // Stopped: a no-op, never the host's Return to Zero.
            TransportPhase::Stopped => assert_eq!(stop, Step { phase, effects: Vec::new(), result: Ok(Disposition::NoEffect) }),
            // Park: the held start dropped, the destination kept, no further Stop.
            _ if phase == PARK => assert_eq!(stop, Step { phase, effects: vec![Effect::DropHeld], result: Ok(Disposition::NoEffect) }),
            _ => assert_eq!(stop, next(&phase, &Event::Stop, &f), "{phase:?}"),
        }
        // Song Position: C8 at its target in every other column (Reset: no effect).
        assert_eq!(locate, next(&phase, &Event::Locate(at), &f), "{phase:?}");
    }
    // Two the record names: Playing submits a tracked Locate; Park changes Park's target.
    let playing = next_source(&TransportPhase::Playing, &SourceAction::Locate(at), &f, &targets());
    assert!(playing.effects.contains(&Effect::SubmitLocate(at)));
    let park = next_source(&PARK, &SourceAction::Locate(at), &f, &targets());
    assert_eq!(park.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::Target(at) } });
}
