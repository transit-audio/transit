//! ADR 0062: the cells the compatibility selectors of slice S2d once covered (the record's Slices,
//! S2d's activation). The selectors are gone: S2e set `pass_guards` and `render_as_phase` for good
//! and S2g `speed_invariant` and `pause_noop`, each removed with its compatibility code. Their
//! final cells (D1, D2, the render rows, B7, D6) apply with no exception, tested here against what
//! S2d did; the whole matrix stays pinned by `transport_phase_matrix`.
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

fn facts() -> Facts {
    Facts { position: 70, cursor: 40, ..Facts::default() }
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
    let base = facts();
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
    let on = facts();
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
    let on = facts();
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

/// D6 (S2g): Pause while stopped has no effect, whatever the facts (S2d's compatibility cell
/// entered StopPending Park with `end` AtCursor and submitted a Stop).
#[test]
fn d6_a_stopped_pause_has_no_effect() {
    for f in fact_variants(facts()).into_iter().flat_map(|f| [f, Facts { faulted: true, ..f }]) {
        let f = Facts { speed: Speed::Normal, group: StartGroup::default(), ..f };
        let s = step(TransportPhase::Stopped, Event::Pause, f);
        assert_eq!((s.phase, s.effects, s.result), (TransportPhase::Stopped, vec![], Ok(Disposition::NoEffect)), "{f:?}");
    }
    // Pause elsewhere still stops: Playing parks at the cursor with its Stop.
    let s = step(TransportPhase::Playing, Event::Pause, facts());
    assert_eq!(s.phase, PARK);
    assert!(s.effects.contains(&Effect::SubmitStop));
}

/// B7 (S2g): the speed invariant. Leaving StartPending or Playing sets speed Normal first, with
/// or without a Stop (a refused Play, a fault, a natural end); a Stop out of a pass sets no speed
/// (it is already normal there; S2d set normal speed before every Stop); HalfSpeed sets half
/// speed first and only on its way into StartPending; the half-speed Record refusal stays.
#[test]
fn b7_leaving_start_pending_or_playing_sets_normal_speed_first() {
    let normal = Effect::SetSpeed(Speed::Normal);
    let half = Facts { speed: Speed::Half, ..facts() };
    for phase in [TransportPhase::Playing, TransportPhase::StartPending] {
        let s = step(phase, Event::Stop, half);
        assert_eq!(s.effects.first(), Some(&normal), "{phase:?}: {:?}", s.effects);
        assert!(s.effects.contains(&Effect::SubmitStop), "{phase:?}");
        let s = step(phase, Event::PlayerFaulted, half);
        assert_eq!((s.phase, s.effects.first()), (TransportPhase::Stopped, Some(&normal)), "{phase:?}");
    }
    let t = ticket();
    for phase in [pass(Col::R, t), pass(Col::Ci, t)] {
        let s = step(phase, Event::Stop, facts());
        assert!(s.effects.contains(&Effect::SubmitStop) && !s.effects.iter().any(|e| matches!(e, Effect::SetSpeed(_))), "{phase:?}: {:?}", s.effects);
    }
    let refused = step(TransportPhase::StartPending, Event::PlayRefused(PlayOf::Group { current: true }), half);
    assert_eq!(refused.phase, TransportPhase::Stopped);
    assert!(refused.effects.contains(&normal), "{:?}", refused.effects);
    let ended = step(TransportPhase::Playing, Event::StoppedByItself, half);
    assert_eq!(ended.phase, TransportPhase::Stopped);
    assert_eq!(ended.effects.iter().filter(|e| **e == normal).count(), 1, "{:?}", ended.effects);
    let s = step(TransportPhase::Stopped, Event::HalfSpeed, facts());
    assert_eq!((s.phase, s.effects[0]), (TransportPhase::StartPending, Effect::SetSpeed(Speed::Half)));
    let prep = RecordPrep::Ready(RecordStart { ticket: t, from: None, count_in: None });
    for phase in [TransportPhase::StartPending, TransportPhase::Playing] {
        assert_eq!(step(phase, Event::Record(prep), half).result, Err(Refusal::Ts), "{phase:?}");
    }
}

/// S2e: the render rows act on the phase (the render-running interlock is gone): a render start
/// from Stopped enters Rendering and submits the render Play; a cancel retires the live job.
#[test]
fn the_render_rows_act_on_the_phase() {
    let on = facts();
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
    let s = step(pass(Col::Ci, t), Event::StageFailed { ticket: t, failure: StartFailure::Timeline }, facts());
    assert!(s.effects.contains(&Effect::Message(Message::StageFailure(StartFailure::Timeline))));
    assert!(s.effects.contains(&Effect::FinishPass));
}

/// Review regression (section 4), with the final D2 cell: Play A, then Record, then PlayExact B
/// while A is still tracked. B is ignored (nothing submitted, no retained write); A stays the one
/// current member, so its receipt is classified current.
#[test]
fn play_exact_during_a_pass_leaves_a_tracked_plays_group_alone() {
    use super::effects_testing::Applied;
    let t = ticket();
    let mut a = Applied::default();
    let f = |a: &Applied| Facts { group: a.ledger.group(), tracked: a.ledger.tracked(), ..facts() };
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

/// B7 over the whole grid: from every cell under every fact variant whose speed keeps the
/// invariant (half only in StartPending or Playing), the speed after the step's `SetSpeed` effects
/// is half only when the step's phase is StartPending or Playing; a transition that leaves those two
/// phases sets normal speed before any submission; half speed is set only by HalfSpeed (C9).
#[test]
fn every_cell_keeps_the_speed_invariant() {
    let in_start_or_play = |p: &TransportPhase| matches!(p, TransportPhase::StartPending | TransportPhase::Playing);
    let mut left = 0;
    for row in Row::ALL {
        for col in Col::ALL {
            let phase = column_phase(col, row);
            let event = row_event(row, col);
            for base in fact_variants(row_facts(row)) {
                let speed = if in_start_or_play(&phase) { base.speed } else { Speed::Normal };
                let got = next(&phase, &event, &Facts { speed, ..base });
                let at = format!("{row:?} {col:?} {base:?}: {:?}", got.effects);
                let after = got.effects.iter().fold(speed, |s, e| if let Effect::SetSpeed(to) = e { *to } else { s });
                assert!(after == Speed::Normal || in_start_or_play(&got.phase), "{at}");
                if got.effects.contains(&Effect::SetSpeed(Speed::Half)) {
                    assert_eq!(row, Row::C9, "{at}");
                }
                if in_start_or_play(&phase) && !in_start_or_play(&got.phase) && got.result.is_ok() {
                    let normal = got.effects.iter().position(|e| *e == Effect::SetSpeed(Speed::Normal));
                    let submitted = got.effects.iter().position(|e| {
                        matches!(
                            e,
                            Effect::SubmitStart(_)
                                | Effect::SubmitStop
                                | Effect::SubmitRecord(_)
                                | Effect::SubmitLocate(_)
                                | Effect::SubmitRelease
                                | Effect::SubmitSetLoop
                                | Effect::SubmitRenderPlay
                                | Effect::RetryOwedStop
                        )
                    });
                    assert!(normal.is_some_and(|n| submitted.is_none_or(|s| n < s)), "{at}");
                    left += 1;
                }
            }
        }
    }
    assert!(left > 0);
}

/// The Stop-first ruling (tables A legend, `!`): in every cell of the grid, in every fact
/// variant, a transition that both submits a Stop and finishes the pass
/// submits the Stop first, with the finalization right after it.
#[test]
fn every_pass_ending_stop_submits_the_stop_before_finalizing() {
    let mut cells = 0;
    for row in Row::ALL {
        for col in Col::ALL {
            for base in fact_variants(row_facts(row)) {
                let step = next(&column_phase(col, row), &row_event(row, col), &base);
                let stop = step.effects.iter().position(|e| *e == Effect::SubmitStop);
                let finish = step.effects.iter().position(|e| *e == Effect::FinishPass);
                if let (Some(stop), Some(finish)) = (stop, finish) {
                    assert_eq!(finish, stop + 1, "{row:?} {col:?}: {:?}", step.effects);
                    cells += 1;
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
    let f = Facts { deferred: 1, ..facts() };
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
    let f = Facts { deferred: 1, ..facts() };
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
    let f = facts();
    let s = step(w, Event::StoppedByItself, f);
    assert_eq!((s.phase, s.effects), (TransportPhase::Stopped, vec![Effect::SetRetained(f.position), Effect::FinishPass, Effect::ReleaseDeferred]));
}
