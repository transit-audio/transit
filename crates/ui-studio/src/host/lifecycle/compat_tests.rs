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
    // the Play joins the current group and the pass phase is kept.
    for event in [Event::Play, Event::TogglePlay] {
        let s = step(w, event, off);
        let start = if event == Event::Play { StartCommand::Play } else { StartCommand::TogglePlay };
        assert_eq!(s.phase, w, "{event:?}");
        assert_eq!(s.effects, vec![Effect::SubmitStart(start)], "{event:?}");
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
        assert_eq!(s.effects, vec![Effect::SubmitStart(StartCommand::PlayExact(500)), Effect::SetRetained(500)], "{col:?}");
        let s = step(phase, Event::PlaySelection, off);
        if col == Col::Ci {
            // PlaySelection still cancels a count-in.
            assert_eq!(s.phase, PARK);
            assert!(s.effects.contains(&Effect::FinishPass));
        } else {
            assert_eq!(s.phase, phase, "{col:?}");
            assert_eq!(s.effects, vec![Effect::SubmitStart(StartCommand::PlaySelection)], "{col:?}");
        }
    }
    // A member of the current group: the start joins it; no group is closed or opened.
    let pending = Facts { group: StartGroup { members: 1, applied: true }, ..off };
    let s = step(pass(Col::R, t), Event::PlayExact(500), pending);
    assert!(!s.effects.iter().any(|e| matches!(e, Effect::CloseGroup | Effect::NewGroup)), "{:?}", s.effects);
    // Every start refuses while faulted; a reopen refuses with Tr. A refused PlayExact writes no
    // retained position (section 9: refused cells do not write retained).
    let faulted = step(pass(Col::W, t), Event::PlayExact(500), Facts { faulted: true, ..off });
    assert_eq!((faulted.result, faulted.effects), (Err(Refusal::Faulted), vec![]));
    let reopen = step(pass(Col::R, t), Event::PlayExact(500), Facts { reopen_pending: true, ..off });
    assert_eq!((reopen.result, reopen.effects), (Err(Refusal::Tr), vec![]));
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

/// Review regression (section 4): Play A, then Record, then PlayExact B while A is still tracked.
/// B joins A's group; A stays a current member, so its receipt is classified current and the
/// group's `applied` bit is kept.
#[test]
fn a_compatibility_start_joins_the_group_a_tracked_play_is_in() {
    use super::effects_testing::Applied;
    let t = ticket();
    let mut a = Applied::default();
    let f = |a: &Applied| Facts { group: a.ledger.group(), tracked: a.ledger.tracked(), ..facts(Selectors::S2D) };
    // Play A from stopped: StartPending, A in a new group.
    let play = step(TransportPhase::Stopped, Event::Play, f(&a));
    let [first] = a.apply(&play.effects)[..] else { panic!("{:?}", play.effects) };
    assert_eq!(play.phase, TransportPhase::StartPending);
    // Record while A is pending: RecordPending, the group stays tracked.
    let start = RecordStart { ticket: t, from: Some(0), count_in: None };
    let r = step(play.phase, Event::Record(RecordPrep::Ready(start)), f(&a));
    a.apply(&r.effects);
    assert!(matches!(r.phase, TransportPhase::RecordPending { .. }), "{:?}", r.phase);
    assert_eq!(a.ledger.group().members, 1);
    // PlayExact B under pass_guards=false: submitted, the pass phase kept, B joins A's group.
    let b = step(r.phase, Event::PlayExact(500), f(&a));
    let [second] = a.apply(&b.effects)[..] else { panic!("{:?}", b.effects) };
    assert_eq!(b.phase, r.phase);
    assert_eq!(b.effects, vec![Effect::SubmitStart(StartCommand::PlayExact(500)), Effect::SetRetained(500)]);
    assert_eq!(a.ledger.group().members, 2);
    // A's receipt is a current-group member's, not a closed group's.
    let runtime = a.ledger.runtime();
    assert_eq!(a.ledger.receipt(runtime, first), Retired::Start { current: true });
    assert_eq!(a.ledger.receipt(runtime, second), Retired::Start { current: true });
}

/// The selector configurations that can exist on main (record, Slices): S2d sets none; S2e sets
/// `pass_guards` and `render_as_phase`; S2g sets `speed_invariant` and `pause_noop`; S2f sets
/// none. S2e and S2g both follow S2d in either order, so main can hold S2D, S2D plus S2e, S2D
/// plus S2g, and FINAL (S2f leaves whichever of these it lands on unchanged).
const REACHABLE: [(&str, Selectors); 4] = [
    ("S2D", Selectors::S2D),
    ("S2e", Selectors { pass_guards: true, render_as_phase: true, ..Selectors::S2D }),
    ("S2g", Selectors { speed_invariant: true, pause_noop: true, ..Selectors::S2D }),
    ("FINAL", Selectors::FINAL),
];

/// Fact combinations the start cells read: observed playback, a pending start (with and without
/// `applied`), half speed.
fn fact_variants(base: Facts) -> Vec<Facts> {
    let mut out = Vec::new();
    for playing in [false, true] {
        for (members, applied) in [(0, false), (0, true), (1, false), (1, true)] {
            for speed in [Speed::Normal, Speed::Half] {
                out.push(Facts { playing, group: StartGroup { members, applied }, speed, ..base });
            }
        }
    }
    out
}

/// In each reachable configuration, every cell of the grid under every fact variant is: the final
/// cell where its selector is set; the literal compatibility rule where it is not; and, with
/// `speed_invariant=false`, the final cell's phase and result with today's speed effects (normal
/// speed exactly before a submitted Stop, at a natural end in Playing, half speed by HalfSpeed,
/// and nowhere else).
#[test]
fn every_reachable_configuration_follows_its_selectors() {
    let normal = Effect::SetSpeed(Speed::Normal);
    for (name, selectors) in REACHABLE {
        for row in Row::ALL {
            for col in Col::ALL {
                let phase = column_phase(col, row);
                let event = row_event(row, col);
                for base in fact_variants(row_facts(row)) {
                    let final_step = next(&phase, &event, &Facts { selectors: Selectors::FINAL, ..base });
                    let got = next(&phase, &event, &Facts { selectors, ..base });
                    let at = format!("{name} {row:?} {col:?} {base:?}");
                    let running = base.playing || base.group.members > 0;
                    // The literal compatibility cells of the selectors that are off.
                    let pass_cell = !selectors.pass_guards
                        && match (row, col) {
                            (Row::C1, Col::W) => true,
                            (Row::C4, Col::W) => !running,
                            (Row::C2, Col::Rp | Col::Ci | Col::W | Col::R) => true,
                            (Row::C3, Col::Rp | Col::W | Col::R) => true,
                            _ => false,
                        };
                    if pass_cell {
                        assert_eq!(got.phase, phase, "{at}: the pass phase is kept");
                        let want = match event {
                            Event::Play if running => vec![],
                            Event::PlayExact(at) => vec![Effect::SubmitStart(StartCommand::PlayExact(at)), Effect::SetRetained(at)],
                            Event::Play => vec![Effect::SubmitStart(StartCommand::Play)],
                            Event::TogglePlay => vec![Effect::SubmitStart(StartCommand::TogglePlay)],
                            Event::PlaySelection => vec![Effect::SubmitStart(StartCommand::PlaySelection)],
                            _ => panic!("{at}"),
                        };
                        let disposition = if want.is_empty() { Disposition::NoEffect } else { Disposition::Submitted };
                        assert_eq!((got.effects, got.result), (want, Ok(disposition)), "{at}");
                        continue;
                    }
                    if !selectors.render_as_phase && matches!(row, Row::E1 | Row::E2 | Row::E3a | Row::E3 | Row::E5) {
                        assert_eq!((got.phase, got.effects, got.result), (phase, vec![], Ok(Disposition::NoEffect)), "{at}");
                        continue;
                    }
                    // Pause in Stopped under pause_noop=false enters Park and submits its Stop; the
                    // final cell is no effect. Otherwise the final cell's phase and result.
                    if !selectors.pause_noop && (row, col) == (Row::C6, Col::S) {
                        assert_eq!(got.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } }, "{at}");
                        assert_eq!(got.result, Ok(Disposition::Submitted), "{at}");
                        assert!(got.effects.contains(&Effect::SubmitStop), "{at}");
                    } else {
                        assert_eq!((got.phase, got.result), (final_step.phase, final_step.result), "{at}");
                    }
                    if selectors.speed_invariant {
                        // Only S2g and FINAL set it, and both set pause_noop with it.
                        assert!(selectors.pause_noop, "{at}");
                        assert_eq!(got.effects, final_step.effects, "{at}");
                        continue;
                    }
                    // speed_invariant=false: the effects are the final cell's (or the stopped
                    // Pause's) apart from today's speed effects.
                    let others = |e: &[Effect]| e.iter().copied().filter(|e| *e != normal).collect::<Vec<_>>();
                    if selectors.pause_noop || (row, col) != (Row::C6, Col::S) {
                        assert_eq!(others(&got.effects), others(&final_step.effects), "{at}");
                    }
                    let normals = got.effects.iter().filter(|e| **e == normal).count();
                    match got.effects.iter().position(|e| *e == Effect::SubmitStop) {
                        Some(stop) => {
                            assert_eq!(normals, 1, "{at}");
                            assert_eq!(got.effects.get(stop.wrapping_sub(1)), Some(&normal), "{at}: normal speed right before the Stop");
                        }
                        None => {
                            let natural_end = row == Row::O6 && col == Col::P && got.phase == TransportPhase::Stopped;
                            assert_eq!(normals, usize::from(natural_end), "{at}: {:?}", got.effects);
                        }
                    }
                }
            }
        }
    }
}

/// The Stop-first ruling (tables A legend, `!`): in every cell of the grid, in every reachable
/// configuration and fact variant, a transition that both submits a Stop and finishes the pass
/// submits the Stop first, with the finalization right after it.
#[test]
fn every_pass_ending_stop_submits_the_stop_before_finalizing() {
    let mut cells = 0;
    for (name, selectors) in REACHABLE {
        for row in Row::ALL {
            for col in Col::ALL {
                for base in fact_variants(row_facts(row)) {
                    let step = next(&column_phase(col, row), &row_event(row, col), &Facts { selectors, ..base });
                    let stop = step.effects.iter().position(|e| *e == Effect::SubmitStop);
                    let finish = step.effects.iter().position(|e| *e == Effect::FinishPass);
                    if let (Some(stop), Some(finish)) = (stop, finish) {
                        assert_eq!(finish, stop + 1, "{name} {row:?} {col:?}: {:?}", step.effects);
                        cells += 1;
                    }
                }
            }
        }
    }
    assert!(cells > 0);
}
