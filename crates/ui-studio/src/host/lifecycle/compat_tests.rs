//! ADR 0062: the compatibility selectors (the record's Slices, S2d's activation). Each selector
//! still off (`speed_invariant`, `pause_noop`, until S2g) keeps today's behavior by its literal rule
//! in its own cells and nowhere else; the final cells stay pinned by `transport_phase_matrix` with
//! every selector set. Slice S2e set `pass_guards` and `render_as_phase` for good: their final
//! cells (D1, D2, the render rows) apply with no exception, tested here against what S2d did.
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

/// D1 (S2e): in a clock wait Play is ignored and Toggle cancels the pass, whatever playback or a
/// pending start says (S2d submitted a start for both while nothing ran).
#[test]
fn d1_in_a_clock_wait_play_is_ignored_and_toggle_cancels() {
    let t = ticket();
    let w = pass(Col::W, t);
    let base = facts(Selectors::S2E);
    for f in [base, Facts { playing: true, ..base }, Facts { group: StartGroup { members: 1, applied: false }, ..base }] {
        let s = step(w, Event::Play, f);
        assert_eq!((s.phase, s.effects, s.result), (w, vec![], Ok(Disposition::NoEffect)), "{f:?}");
        let toggled = step(w, Event::TogglePlay, f);
        assert_eq!(toggled.phase, PARK, "{f:?}");
        assert!(toggled.effects.contains(&Effect::FinishPass) && toggled.effects.contains(&Effect::SubmitStop), "{f:?}");
        assert!(!toggled.effects.iter().any(|e| matches!(e, Effect::SubmitStart(_))), "{f:?}");
    }
}

/// D2 (S2e): PlayExact and PlaySelection are ignored during RecordPending, WaitingForClock and
/// Recording (no start, no retained write); PlayExact in a count-in cancels it, as PlaySelection
/// already did. A refusal (a fault, a reopen) writes nothing either.
#[test]
fn d2_play_exact_and_play_selection_have_their_pass_guards() {
    let t = ticket();
    let on = facts(Selectors::S2E);
    for col in [Col::Rp, Col::W, Col::R] {
        let phase = pass(col, t);
        for event in [Event::PlayExact(500), Event::PlaySelection] {
            let s = step(phase, event, on);
            assert_eq!((s.phase, s.effects, s.result), (phase, vec![], Ok(Disposition::NoEffect)), "{col:?} {event:?}");
        }
    }
    for event in [Event::PlayExact(500), Event::PlaySelection] {
        let s = step(pass(Col::Ci, t), event, on);
        assert_eq!(s.phase, PARK, "{event:?}");
        assert!(s.effects.contains(&Effect::FinishPass) && s.effects.contains(&Effect::DiscardDeferred), "{event:?}");
        assert!(!s.effects.iter().any(|e| matches!(e, Effect::SubmitStart(_) | Effect::SetRetained(_))), "{event:?}: {:?}", s.effects);
    }
    for f in [Facts { faulted: true, ..on }, Facts { reopen_pending: true, ..on }] {
        for col in [Col::Rp, Col::W, Col::R] {
            assert!(step(pass(col, t), Event::PlayExact(500), f).effects.is_empty(), "{col:?} {f:?}");
        }
    }
}

/// Section 9 (S2e): PlayExact writes retained when admitted as a start in S, SP or P, after its
/// submission; a refused PlayExact (faulted, Tr) writes nothing; held (STp) and deferred (STr)
/// PlayExact commands write when admitted again; the no-effect and refusing cells never write.
#[test]
fn play_exact_writes_retained_only_when_admitted_as_a_start() {
    let on = facts(Selectors::S2E);
    let retained = Effect::SetRetained(500);
    for col in [Col::S, Col::Sp, Col::P] {
        let phase = column_phase(col, Row::C2);
        let s = step(phase, Event::PlayExact(500), on);
        assert_eq!(s.effects.last(), Some(&retained), "{col:?}: {:?}", s.effects);
        let start = s.effects.iter().position(|e| *e == Effect::SubmitStart(StartCommand::PlayExact(500))).unwrap();
        assert!(start < s.effects.len() - 1, "{col:?}: after the submission");
        let faulted = step(phase, Event::PlayExact(500), Facts { faulted: true, ..on });
        assert_eq!((faulted.phase, faulted.result, faulted.effects), (phase, Err(Refusal::Faulted), vec![]), "{col:?}");
    }
    let reopen = step(TransportPhase::Stopped, Event::PlayExact(500), Facts { reopen_pending: true, ..on });
    assert_eq!((reopen.result, reopen.effects), (Err(Refusal::Tr), vec![]));
    let held = step(column_phase(Col::Stp, Row::C2), Event::PlayExact(500), on);
    assert!(held.effects.iter().any(|e| matches!(e, Effect::Hold(_))) && !held.effects.contains(&retained), "{:?}", held.effects);
    assert_eq!(step(column_phase(Col::Str, Row::C2), Event::PlayExact(500), on).effects, vec![Effect::Defer]);
    assert!(step(column_phase(Col::Stz, Row::C2), Event::PlayExact(500), on).effects.is_empty());
    assert!(step(column_phase(Col::Rnd, Row::C2), Event::PlayExact(500), on).effects.is_empty());
}

#[test]
fn pause_noop_off_parks_a_stopped_pause() {
    let s = step(TransportPhase::Stopped, Event::Pause, facts(Selectors::S2E));
    assert_eq!(s.phase, PARK);
    assert_eq!(s.effects, vec![Effect::SetSpeed(Speed::Normal), Effect::SubmitStop]);
    assert_eq!(s.result, Ok(Disposition::Submitted));
    // It completes by R6 like any Park.
    let done = step(PARK, Event::StopFrontier, facts(Selectors::S2E));
    assert_eq!(done.phase, TransportPhase::Stopped);
    // The final cell: no effect (D6).
    let s = step(TransportPhase::Stopped, Event::Pause, facts(Selectors::FINAL));
    assert_eq!((s.phase, s.effects, s.result), (TransportPhase::Stopped, vec![], Ok(Disposition::NoEffect)));
}

#[test]
fn speed_invariant_off_keeps_todays_speed_changes() {
    let off = facts(Selectors::S2E);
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

/// S2e: the render rows act on the phase (the render-running interlock is gone): a render start
/// from Stopped enters Rendering and submits the render Play; a cancel retires the live job.
#[test]
fn the_render_rows_act_on_the_phase() {
    let on = facts(Selectors::S2E);
    let s = step(TransportPhase::Stopped, Event::RenderStart, on);
    assert_eq!(
        (s.phase, s.effects, s.result),
        (TransportPhase::Rendering { job: RenderJob::Live }, vec![Effect::SubmitRenderPlay], Ok(Disposition::Submitted))
    );
    let live = TransportPhase::Rendering { job: RenderJob::Live };
    let s = step(live, Event::RenderCancel(CancelReason::Dialog), on);
    assert_eq!(
        s.phase,
        TransportPhase::Rendering { job: RenderJob::Retired { result: None, reason: Some(CancelReason::Dialog), then_reset: false } }
    );
    assert_eq!(s.effects, vec![Effect::CancelRender(CancelReason::Dialog)]);
}

#[test]
fn a_stage_failure_carries_its_reason() {
    let t = ticket();
    let s = step(pass(Col::Ci, t), Event::StageFailed { ticket: t, failure: StartFailure::Timeline }, facts(Selectors::S2E));
    assert!(s.effects.contains(&Effect::Message(Message::StageFailure(StartFailure::Timeline))));
    assert!(s.effects.contains(&Effect::FinishPass));
}

/// Each selector off on its own changes only its own cells: every other cell of the matrix, in the
/// grid's pinned phase and facts, is the final one. For `speed_invariant` only the speed effects
/// may differ.
#[test]
fn each_selector_changes_only_its_own_cells() {
    let own = |selector: &str, row: Row, col: Col| match selector {
        "pause_noop" => (row, col) == (Row::C6, Col::S),
        _ => false,
    };
    let cases = [
        ("speed_invariant", Selectors { speed_invariant: false, ..Selectors::FINAL }),
        ("pause_noop", Selectors { pause_noop: false, ..Selectors::FINAL }),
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

/// Review regression (section 4), with the final D2 cell: Play A, then Record, then PlayExact B
/// while A is still tracked. B is ignored (nothing submitted, no retained write); A stays the one
/// current member, so its receipt is classified current.
#[test]
fn play_exact_during_a_pass_leaves_a_tracked_plays_group_alone() {
    use super::effects_testing::Applied;
    let t = ticket();
    let mut a = Applied::default();
    let f = |a: &Applied| Facts { group: a.ledger.group(), tracked: a.ledger.tracked(), ..facts(Selectors::S2E) };
    let play = step(TransportPhase::Stopped, Event::Play, f(&a));
    let [first] = a.apply(&play.effects)[..] else { panic!("{:?}", play.effects) };
    let start = RecordStart { ticket: t, from: Some(0), count_in: None };
    let r = step(play.phase, Event::Record(RecordPrep::Ready(start)), f(&a));
    a.apply(&r.effects);
    assert!(matches!(r.phase, TransportPhase::RecordPending { .. }), "{:?}", r.phase);
    let b = step(r.phase, Event::PlayExact(500), f(&a));
    assert_eq!((b.phase, b.effects, b.result), (r.phase, vec![], Ok(Disposition::NoEffect)));
    assert_eq!(a.ledger.group().members, 1);
    assert_eq!(a.ledger.receipt(a.ledger.runtime(), first), Retired::Start { current: true });
}

/// The selector configurations that can exist on main (record, Slices): S2e set `pass_guards` and
/// `render_as_phase`; S2g sets `speed_invariant` and `pause_noop`; S2f sets none. So main holds S2E
/// until S2g, then FINAL.
const REACHABLE: [(&str, Selectors); 2] = [("S2E", Selectors::S2E), ("FINAL", Selectors::FINAL)];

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

/// S2e: the matching `Cancelled` stage of a clock wait always ends the pass by O5 (S2d's
/// exception for a wait a compatibility start cancelled is gone, since no start is submitted in a
/// clock wait any more); an older pass's ticket changes nothing.
#[test]
fn a_cancelled_clock_wait_always_ends_the_pass() {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let other = control.prepare().unwrap().ticket();
    let t = control.prepare().unwrap().ticket();
    let w = pass(Col::W, t);
    let f = Facts { deferred: 1, ..facts(Selectors::S2E) };
    let s = step(w, Event::StageCancelled(t), f);
    assert_eq!((s.phase, s.effects), (TransportPhase::Stopped, vec![Effect::FinishPass, Effect::ReleaseDeferred]));
    let stale = step(w, Event::StageCancelled(other), f);
    assert_eq!((stale.phase, stale.effects.as_slice()), (w, &[][..]), "a stale ticket changes nothing");
}

/// S2e: a refused start during a pass is R2's Tp only (S2d's rule that ended the pass on the
/// newest start's refusal is gone); outside a pass R2's own cell.
#[test]
fn a_refused_start_during_a_pass_keeps_the_pass() {
    let t = ticket();
    let refused = Event::PlayRefused(PlayOf::Group { current: true });
    let f = Facts { deferred: 1, ..facts(Selectors::S2E) };
    for col in [Col::Rp, Col::Ci, Col::W, Col::R] {
        let phase = pass(col, t);
        for f in [f, Facts { playing: true, ..f }, Facts { group: StartGroup { members: 1, applied: false }, playing: true, ..f }] {
            let s = step(phase, refused, f);
            assert_eq!((s.phase, s.effects), (phase, vec![Effect::Message(Message::PlayerRefusal)]), "{col:?} {f:?}");
        }
    }
}

/// O6 ends every clock wait at a natural end: the observed position retained, finalized once,
/// by 4, deferred released.
#[test]
fn a_clock_wait_ends_at_a_natural_end_by_o6s_cell() {
    let t = ticket();
    let w = pass(Col::W, t);
    let f = facts(Selectors::S2E);
    let s = step(w, Event::StoppedByItself, f);
    assert_eq!((s.phase, s.effects), (TransportPhase::Stopped, vec![Effect::SetRetained(f.position), Effect::FinishPass, Effect::ReleaseDeferred]));
}
