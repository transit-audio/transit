//! ADR 0062 slice S2d: the four compatibility selectors (the record's Slices, S2d's activation).
//! Each selector off keeps today's behavior by its literal rule in its own cells and nowhere else;
//! the final cells stay pinned by `transport_phase_matrix` with every selector set.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::grid_tests::{column_phase, row_event, row_facts};
use super::*;
use transit_playback::CountIn;
use transit_playback::record::start::{Point, StartFailure, Ticket};
use transit_playback::timeline_map::Position;

const PLAN: CountIn = CountIn { frames: 96_000, beat: 24_000, per_bar: 4 };

fn ticket() -> Ticket {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    control.prepare().unwrap().ticket()
}

fn point() -> Point {
    Point { host_ns: 1, output_frame: 2, position: Position { sample: 3, fraction: 0, denominator: 1 } }
}

fn facts(selectors: Selectors) -> Facts {
    Facts { position: 70, cursor: 40, selectors, ..Facts::default() }
}

fn step(phase: TransportPhase, event: Event, facts: Facts) -> Step {
    next(&phase, &event, &facts)
}

const PARK: TransportPhase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } };

/// The pass phases with a stopped start, by column.
fn pass(col: Col, t: Ticket) -> TransportPhase {
    match col {
        Col::Rp => TransportPhase::RecordPending { ticket: t, from: Some(0), count_in: Some(PLAN) },
        Col::Ci => TransportPhase::CountIn { ticket: t, from: 0, plan: PLAN },
        Col::W => TransportPhase::WaitingForClock { ticket: t, from: Some(0), count_in: None },
        Col::R => TransportPhase::Recording { latch: point(), count_in: Some(PLAN) },
        _ => panic!("not a pass column"),
    }
}

#[test]
fn pass_guards_off_keeps_todays_play_and_toggle_in_a_clock_wait() {
    let t = ticket();
    let w = pass(Col::W, t);
    let off = facts(Selectors::S2D);
    // Stopped clock wait, nothing pending: today's Play and Toggle start playback (D1 until S2e);
    // the Play is tracked in a new group and the pass phase is kept.
    for event in [Event::Play, Event::TogglePlay] {
        let s = step(w, event, off);
        let start = if event == Event::Play { StartCommand::Play } else { StartCommand::TogglePlay };
        assert_eq!(s.phase, w, "{event:?}");
        assert_eq!(s.effects, vec![Effect::NewGroup, Effect::SubmitStart(start)], "{event:?}");
        assert_eq!(s.result, Ok(Disposition::Submitted));
    }
    // A pending start or observed playback: Play has no effect, Toggle stops the pass as the
    // final cell does.
    for running in [Facts { playing: true, ..off }, Facts { group: StartGroup { members: 1, applied: false }, ..off }] {
        let s = step(w, Event::Play, running);
        assert_eq!((s.phase, s.result), (w, Ok(Disposition::NoEffect)));
        let toggled = step(w, Event::TogglePlay, running);
        let final_cell = step(w, Event::TogglePlay, Facts { selectors: Selectors::FINAL, ..running });
        assert_eq!(toggled.phase, PARK);
        assert!(toggled.effects.contains(&Effect::FinishPass) && toggled.effects.contains(&Effect::SubmitStop));
        assert_eq!((toggled.phase, toggled.result), (final_cell.phase, final_cell.result));
    }
    // The final cells: Play ignored, Toggle cancels.
    let on = facts(Selectors::FINAL);
    assert_eq!(step(w, Event::Play, on).result, Ok(Disposition::NoEffect));
    assert_eq!(step(w, Event::TogglePlay, on).phase, PARK);
}

#[test]
fn pass_guards_off_play_exact_and_play_selection_keep_the_pass() {
    let t = ticket();
    let off = facts(Selectors::S2D);
    for col in [Col::Rp, Col::Ci, Col::W, Col::R] {
        let phase = pass(col, t);
        let s = step(phase, Event::PlayExact(500), off);
        assert_eq!(s.phase, phase, "{col:?}");
        assert_eq!(s.effects, vec![Effect::NewGroup, Effect::SubmitStart(StartCommand::PlayExact(500)), Effect::SetRetained(500)], "{col:?}");
        let s = step(phase, Event::PlaySelection, off);
        if col == Col::Ci {
            // PlaySelection still cancels a count-in.
            assert_eq!(s.phase, PARK);
            assert!(s.effects.contains(&Effect::FinishPass));
        } else {
            assert_eq!(s.phase, phase, "{col:?}");
            assert_eq!(s.effects, vec![Effect::NewGroup, Effect::SubmitStart(StartCommand::PlaySelection)], "{col:?}");
        }
    }
    // A member of the current group: the group is closed before the new one opens.
    let pending = Facts { group: StartGroup { members: 1, applied: true }, ..off };
    let s = step(pass(Col::R, t), Event::PlayExact(500), pending);
    assert_eq!(s.effects[..2], [Effect::CloseGroup, Effect::NewGroup]);
    // Every start refuses while faulted; a reopen refuses with Tr.
    assert_eq!(step(pass(Col::W, t), Event::PlayExact(500), Facts { faulted: true, ..off }).result, Err(Refusal::Faulted));
    assert_eq!(step(pass(Col::W, t), Event::PlaySelection, Facts { reopen_pending: true, ..off }).result, Err(Refusal::Tr));
    // The final cells: ignored, except PlayExact in a count-in, which cancels (D2).
    let on = facts(Selectors::FINAL);
    for col in [Col::Rp, Col::W, Col::R] {
        assert_eq!(step(pass(col, t), Event::PlayExact(500), on).result, Ok(Disposition::NoEffect), "{col:?}");
        assert_eq!(step(pass(col, t), Event::PlaySelection, on).result, Ok(Disposition::NoEffect), "{col:?}");
    }
    assert_eq!(step(pass(Col::Ci, t), Event::PlayExact(500), on).phase, PARK);
}

#[test]
fn pause_noop_off_parks_a_stopped_pause() {
    let s = step(TransportPhase::Stopped, Event::Pause, facts(Selectors::S2D));
    assert_eq!(s.phase, PARK);
    assert_eq!(s.effects, vec![Effect::SetSpeed(Speed::Normal), Effect::SubmitStop]);
    assert_eq!(s.result, Ok(Disposition::Submitted));
    // It completes by R6 like any Park.
    let done = step(PARK, Event::StopFrontier, facts(Selectors::S2D));
    assert_eq!(done.phase, TransportPhase::Stopped);
    // The final cell: no effect (D6).
    let s = step(TransportPhase::Stopped, Event::Pause, facts(Selectors::FINAL));
    assert_eq!((s.phase, s.effects, s.result), (TransportPhase::Stopped, vec![], Ok(Disposition::NoEffect)));
}

#[test]
fn speed_invariant_off_keeps_todays_speed_changes() {
    let off = facts(Selectors::S2D);
    let on = facts(Selectors::FINAL);
    let normal = Effect::SetSpeed(Speed::Normal);
    // Every Stop stores normal speed before it is sent, as `stop_play` does, from any phase.
    let t = ticket();
    for phase in [TransportPhase::Playing, TransportPhase::StartPending, pass(Col::R, t), pass(Col::Ci, t)] {
        let s = step(phase, Event::Stop, off);
        let stop = s.effects.iter().position(|e| *e == Effect::SubmitStop).unwrap();
        assert_eq!(s.effects.iter().position(|e| *e == normal), Some(stop - 1), "{phase:?}");
    }
    // A refused Play leaves the speed alone today (B7 in S2g).
    let refused = step(TransportPhase::StartPending, Event::PlayRefused(PlayOf::Group { current: true }), off);
    assert_eq!(refused.phase, TransportPhase::Stopped);
    assert!(!refused.effects.contains(&normal));
    assert!(step(TransportPhase::StartPending, Event::PlayRefused(PlayOf::Group { current: true }), on).effects.contains(&normal));
    // Leaving Playing without a Stop (a fault) does not touch the speed today.
    assert!(!step(TransportPhase::Playing, Event::PlayerFaulted, off).effects.contains(&normal));
    assert!(step(TransportPhase::Playing, Event::PlayerFaulted, on).effects.contains(&normal));
    // A natural end stores normal speed today and in the final cell; HalfSpeed sets half.
    assert!(step(TransportPhase::Playing, Event::StoppedByItself, off).effects.contains(&normal));
    assert_eq!(step(TransportPhase::Stopped, Event::HalfSpeed, off).effects[0], Effect::SetSpeed(Speed::Half));
}

#[test]
fn render_as_phase_off_leaves_the_render_rows_without_effect() {
    for event in [
        Event::RenderStart,
        Event::RenderCancel(CancelReason::Dialog),
        Event::RenderPoll,
        Event::RenderResult(RenderOutcome::Completed),
        Event::RenderSettled,
    ] {
        let s = step(TransportPhase::Stopped, event, facts(Selectors::S2D));
        assert_eq!((s.phase, s.effects, s.result), (TransportPhase::Stopped, vec![], Ok(Disposition::NoEffect)), "{event:?}");
    }
    let s = step(TransportPhase::Stopped, Event::RenderStart, facts(Selectors::FINAL));
    assert_eq!(s.phase, TransportPhase::Rendering { job: RenderJob::Live });
}

#[test]
fn a_stage_failure_carries_its_reason() {
    let t = ticket();
    let s = step(pass(Col::Ci, t), Event::StageFailed { ticket: t, failure: StartFailure::Timeline }, facts(Selectors::S2D));
    assert!(s.effects.contains(&Effect::Message(Message::StageFailure(StartFailure::Timeline))));
    assert!(s.effects.contains(&Effect::FinishPass));
}

/// Each selector off on its own changes only its own cells: every other cell of the matrix, in the
/// grid's pinned phase and facts, is the final one. For `speed_invariant` only the speed effects
/// may differ.
#[test]
fn each_selector_changes_only_its_own_cells() {
    let own = |selector: &str, row: Row, col: Col| match selector {
        "pass_guards" => {
            matches!((row, col), (Row::C1 | Row::C4, Col::W) | (Row::C2, Col::Rp | Col::Ci | Col::W | Col::R) | (Row::C3, Col::Rp | Col::W | Col::R))
        }
        "pause_noop" => (row, col) == (Row::C6, Col::S),
        "render_as_phase" => matches!(row, Row::E1 | Row::E2 | Row::E3a | Row::E3 | Row::E5),
        _ => false,
    };
    let cases = [
        ("pass_guards", Selectors { pass_guards: false, ..Selectors::FINAL }),
        ("speed_invariant", Selectors { speed_invariant: false, ..Selectors::FINAL }),
        ("pause_noop", Selectors { pause_noop: false, ..Selectors::FINAL }),
        ("render_as_phase", Selectors { render_as_phase: false, ..Selectors::FINAL }),
    ];
    let without_speed = |s: &Step| s.effects.iter().copied().filter(|e| !matches!(e, Effect::SetSpeed(_))).collect::<Vec<_>>();
    let mut changed = std::collections::HashMap::<&str, usize>::new();
    for (name, selectors) in cases {
        for row in Row::ALL {
            for col in Col::ALL {
                let (phase, event) = (column_phase(col, row), row_event(row, col));
                let final_step = next(&phase, &event, &row_facts(row));
                let compat = next(&phase, &event, &Facts { selectors, ..row_facts(row) });
                if own(name, row, col) {
                    if compat != final_step {
                        *changed.entry(name).or_default() += 1;
                    }
                    continue;
                }
                if name == "speed_invariant" {
                    assert_eq!(
                        (compat.phase, compat.result, without_speed(&compat)),
                        (final_step.phase, final_step.result, without_speed(&final_step)),
                        "{name} {row:?} {col:?}"
                    );
                    if compat != final_step {
                        *changed.entry(name).or_default() += 1;
                    }
                } else {
                    assert_eq!(compat, final_step, "{name} {row:?} {col:?}");
                }
            }
        }
    }
    // Every selector is live somewhere in the grid.
    for (name, _) in cases {
        assert!(changed.get(name).copied().unwrap_or(0) > 0, "{name} changed nothing");
    }
}
