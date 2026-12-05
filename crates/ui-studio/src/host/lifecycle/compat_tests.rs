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
        assert_eq!(s.effects, vec![Effect::SetRetained(500), Effect::SubmitStart(StartCommand::PlayExact(500))], "{col:?}");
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
    // Every start refuses while faulted; a reopen refuses with Tr. The attempted PlayExact still
    // wrote retained := at before those preconditions (section 9 while `pass_guards=false`).
    let faulted = step(pass(Col::W, t), Event::PlayExact(500), Facts { faulted: true, ..off });
    assert_eq!((faulted.result, faulted.effects), (Err(Refusal::Faulted), vec![Effect::SetRetained(500)]));
    let reopen = step(pass(Col::R, t), Event::PlayExact(500), Facts { reopen_pending: true, ..off });
    assert_eq!((reopen.result, reopen.effects), (Err(Refusal::Tr), vec![Effect::SetRetained(500)]));
    assert_eq!(step(pass(Col::W, t), Event::PlaySelection, Facts { reopen_pending: true, ..off }).result, Err(Refusal::Tr));
    // The final cells: ignored, except PlayExact in a count-in, which cancels (D2).
    let on = facts(Selectors::FINAL);
    for col in [Col::Rp, Col::W, Col::R] {
        assert_eq!(step(pass(col, t), Event::PlayExact(500), on).result, Ok(Disposition::NoEffect), "{col:?}");
        assert_eq!(step(pass(col, t), Event::PlaySelection, on).result, Ok(Disposition::NoEffect), "{col:?}");
    }
    assert_eq!(step(pass(Col::Ci, t), Event::PlayExact(500), on).phase, PARK);
}

/// Section 9 while `pass_guards=false`: a PlayExact that is attempted (S, SP, P and the pass
/// columns) writes retained := at first, before its start preconditions and submission, and keeps
/// that write when a precondition refuses (faulted, Tr); held (STp) and deferred (STr) PlayExact
/// commands and the no-effect and refusing cells (STz, RND) write nothing. With the final cells the
/// retained write follows the submission and a refusal writes nothing.
#[test]
fn an_attempted_play_exact_writes_retained_before_its_preconditions_until_s2e() {
    let off = facts(Selectors::S2D);
    let retained = Effect::SetRetained(500);
    for col in [Col::S, Col::Sp, Col::P, Col::Rp, Col::Ci, Col::W, Col::R] {
        let phase = column_phase(col, Row::C2);
        let s = step(phase, Event::PlayExact(500), off);
        assert_eq!(s.effects.first(), Some(&retained), "{col:?}: {:?}", s.effects);
        assert_eq!(s.effects.iter().filter(|e| **e == retained).count(), 1, "{col:?}");
        assert!(s.effects.contains(&Effect::SubmitStart(StartCommand::PlayExact(500))), "{col:?}");
        let faulted = step(phase, Event::PlayExact(500), Facts { faulted: true, ..off });
        assert_eq!((faulted.phase, faulted.result, faulted.effects), (phase, Err(Refusal::Faulted), vec![retained]), "{col:?}");
    }
    let reopen = step(TransportPhase::Stopped, Event::PlayExact(500), Facts { reopen_pending: true, ..off });
    assert_eq!((reopen.result, reopen.effects), (Err(Refusal::Tr), vec![retained]));
    // Held and deferred: written only when admitted again; no-effect and refusing cells: never.
    let held = step(column_phase(Col::Stp, Row::C2), Event::PlayExact(500), off);
    assert!(held.effects.iter().any(|e| matches!(e, Effect::Hold(_))) && !held.effects.contains(&retained), "{:?}", held.effects);
    let deferred = step(column_phase(Col::Str, Row::C2), Event::PlayExact(500), off);
    assert_eq!(deferred.effects, vec![Effect::Defer]);
    for faulted in [false, true] {
        let f = Facts { faulted, ..off };
        assert!(!step(column_phase(Col::Stp, Row::C2), Event::PlayExact(500), f).effects.contains(&retained), "faulted {faulted}");
        assert!(!step(column_phase(Col::Str, Row::C2), Event::PlayExact(500), f).effects.contains(&retained), "faulted {faulted}");
        let reset = step(column_phase(Col::Stz, Row::C2), Event::PlayExact(500), f);
        assert_eq!((reset.result, reset.effects), (Ok(Disposition::NoEffect), vec![]), "faulted {faulted}");
        let render = step(column_phase(Col::Rnd, Row::C2), Event::PlayExact(500), f);
        assert_eq!(render.effects, vec![], "faulted {faulted}");
    }
    // The final cells: after the submission, and nothing on a refusal.
    let on = facts(Selectors::FINAL);
    let s = step(TransportPhase::Stopped, Event::PlayExact(500), on);
    assert_eq!(s.effects.last(), Some(&retained), "{:?}", s.effects);
    for (phase, f) in [
        (TransportPhase::Stopped, Facts { faulted: true, ..on }),
        (TransportPhase::Stopped, Facts { reopen_pending: true, ..on }),
        (TransportPhase::Playing, Facts { faulted: true, ..on }),
    ] {
        let s = step(phase, Event::PlayExact(500), f);
        assert!(s.result.is_err() && s.effects.is_empty(), "{phase:?}: {s:?}");
    }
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
    let refused = step(TransportPhase::StartPending, Event::PlayRefused(PlayOf::Group { current: true, newest: false }), off);
    assert_eq!(refused.phase, TransportPhase::Stopped);
    assert!(!refused.effects.contains(&normal));
    assert!(step(TransportPhase::StartPending, Event::PlayRefused(PlayOf::Group { current: true, newest: false }), on).effects.contains(&normal));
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
            // C2 in S, SP and P: the retained write before the start's preconditions (section 9).
            matches!(
                (row, col),
                (Row::C1 | Row::C4, Col::W)
                    | (Row::C2, Col::S | Col::Sp | Col::P | Col::Rp | Col::Ci | Col::W | Col::R)
                    | (Row::C3, Col::Rp | Col::W | Col::R)
            )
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
    assert_eq!(b.effects, vec![Effect::SetRetained(500), Effect::SubmitStart(StartCommand::PlayExact(500))]);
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
                            Event::PlayExact(at) => vec![Effect::SetRetained(at), Effect::SubmitStart(StartCommand::PlayExact(at))],
                            Event::Play => vec![Effect::SubmitStart(StartCommand::Play)],
                            Event::TogglePlay => vec![Effect::SubmitStart(StartCommand::TogglePlay)],
                            Event::PlaySelection => vec![Effect::SubmitStart(StartCommand::PlaySelection)],
                            _ => panic!("{at}"),
                        };
                        let disposition = if want.is_empty() { Disposition::NoEffect } else { Disposition::Submitted };
                        assert_eq!((got.effects, got.result), (want, Ok(disposition)), "{at}");
                        continue;
                    }
                    // C2 in S, SP and P with pass_guards=false: the final cell with its retained
                    // write moved before the start's preconditions (section 9).
                    if let (false, Row::C2, Col::S | Col::Sp | Col::P, Event::PlayExact(to)) = (selectors.pass_guards, row, col, event) {
                        let retained = Effect::SetRetained(to);
                        let mut want = vec![retained];
                        want.extend(final_step.effects.iter().copied().filter(|e| *e != retained));
                        assert!(final_step.effects.contains(&retained), "{at}");
                        assert_eq!((got.phase, got.effects, got.result), (final_step.phase, want, final_step.result), "{at}");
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

/// S2d's activation rule for a clock wait an admitted compatibility start cancelled: with
/// `pass_guards=false` its matching `Cancelled` stage keeps the pass (no phase change, no
/// finalization, no deferred release), repeated observations alike; an unmarked ticket, another
/// ticket and a `Failed` stage keep O5/O4; with `pass_guards=true` the final O5 cell finalizes.
#[test]
fn a_compatibility_cancellation_of_a_clock_wait_keeps_the_pass_until_s2e() {
    // Two passes' tickets of one record start.
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let other = control.prepare().unwrap().ticket();
    let t = control.prepare().unwrap().ticket();
    assert_ne!(t, other);
    let w = pass(Col::W, t);
    let marked = Facts { compat_cancel: Some(t), deferred: 1, ..facts(Selectors::S2D) };
    for _ in 0..2 {
        let s = step(w, Event::StageCancelled(t), marked);
        assert_eq!((s.phase, s.effects.as_slice()), (w, &[][..]), "the pass is kept, repeated observations alike");
    }
    let finalizes = |s: &Step| s.effects.contains(&Effect::FinishPass) && s.effects.contains(&Effect::ReleaseDeferred) && s.phase != w;
    assert!(finalizes(&step(w, Event::StageCancelled(t), Facts { compat_cancel: None, ..marked })), "unmarked: O5");
    assert!(finalizes(&step(pass(Col::W, other), Event::StageCancelled(other), marked)), "another pass's ticket: O5");
    let failed = step(w, Event::StageFailed { ticket: t, failure: StartFailure::Clock }, marked);
    assert!(finalizes(&failed), "a Failed stage is not suppressed");
    let started = step(w, Event::StageStarted { ticket: t, latch: point() }, marked);
    assert!(matches!(started.phase, TransportPhase::Recording { .. }), "Started wins: {:?}", started.phase);
    let stale = step(w, Event::StageCancelled(other), marked);
    assert_eq!((stale.phase, stale.effects.as_slice()), (w, &[][..]), "a stale ticket changes nothing");
    // The final cells (pass_guards=true, S2e): O5 finalizes, Play is ignored, Toggle cancels.
    let final_facts = Facts { selectors: Selectors::FINAL, ..marked };
    assert!(finalizes(&step(w, Event::StageCancelled(t), final_facts)), "final O5");
    assert_eq!(step(w, Event::Play, final_facts).result, Ok(Disposition::NoEffect));
    assert_eq!(step(w, Event::TogglePlay, final_facts).phase, PARK);
}

/// S2d's activation rule for a refused compatibility start: with `pass_guards=false`, the refusal
/// of the newest start (the host's Play slot) in each pass phase ends the pass as today's code
/// collected its take: finalized, by 4 (StartPending with another member outstanding, Playing with
/// playback observed, else Stopped), Tp, deferred released once. Another start's refusal, one with
/// a Stop tracked, and one while `faulted` keep R2's Tp only; with `pass_guards=true` the final R2
/// cell applies.
#[test]
fn the_newest_compatibility_starts_refusal_ends_the_pass_until_s2e() {
    let t = ticket();
    let newest = Event::PlayRefused(PlayOf::Group { current: true, newest: true });
    let other = Event::PlayRefused(PlayOf::Group { current: true, newest: false });
    let off = Facts { deferred: 1, ..facts(Selectors::S2D) };
    let ends = vec![Effect::FinishPass, Effect::Message(Message::PlayerRefusal), Effect::ReleaseDeferred];
    let tp = vec![Effect::Message(Message::PlayerRefusal)];
    for col in [Col::Rp, Col::Ci, Col::W, Col::R] {
        let phase = pass(col, t);
        for (f, to) in [
            (off, TransportPhase::Stopped),
            (Facts { playing: true, ..off }, TransportPhase::Playing),
            (Facts { group: StartGroup { members: 1, applied: false }, playing: true, ..off }, TransportPhase::StartPending),
        ] {
            let s = step(phase, newest, f);
            assert_eq!((s.phase, &s.effects, s.result), (to, &ends, Ok(Disposition::NoEffect)), "{col:?} {f:?}");
        }
        for (f, why) in [
            (off, "another start"),
            (Facts { tracked: Tracked { stops: 1, ..Tracked::default() }, ..off }, "a Stop tracked"),
            (Facts { faulted: true, ..off }, "faulted"),
        ] {
            let event = if why == "another start" { other } else { newest };
            let s = step(phase, event, f);
            assert_eq!((s.phase, &s.effects), (phase, &tp), "{col:?}: {why}");
        }
        let s = step(phase, newest, Facts { selectors: Selectors::FINAL, ..off });
        assert_eq!((s.phase, &s.effects), (phase, &tp), "{col:?}: the final R2 cell");
    } // Outside a pass the newest start's refusal is R2's own cell, whatever the facts.
    for (phase, f) in [
        (TransportPhase::Stopped, off),
        (TransportPhase::StartPending, off),
        (TransportPhase::StartPending, Facts { group: StartGroup { members: 0, applied: true }, ..off }),
        (TransportPhase::Playing, Facts { playing: true, ..off }),
        (PARK, off),
    ] {
        assert_eq!(step(phase, newest, f), step(phase, other, f), "{phase:?}");
    }
}

/// A clock wait kept by a compatibility start's cancellation needs no exception of its own when
/// that start's playback ends by itself: O6's cell ends every clock wait at a natural end (the
/// observed position retained, finalized once, by 4, deferred released), marked or not, another
/// pass's mark, and the final cells alike.
#[test]
fn a_kept_clock_wait_ends_at_its_starts_natural_end_by_o6s_cell() {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let other = control.prepare().unwrap().ticket();
    let t = control.prepare().unwrap().ticket();
    let w = pass(Col::W, t);
    let marked = Facts { compat_cancel: Some(t), ..facts(Selectors::S2D) };
    for f in [
        marked,
        Facts { compat_cancel: None, ..marked },
        Facts { compat_cancel: Some(other), ..marked },
        Facts { selectors: Selectors::FINAL, ..marked },
    ] {
        let s = step(w, Event::StoppedByItself, f);
        assert_eq!(
            (s.phase, s.effects),
            (TransportPhase::Stopped, vec![Effect::SetRetained(marked.position), Effect::FinishPass, Effect::ReleaseDeferred]),
            "{f:?}"
        );
    }
}
