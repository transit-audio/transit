//! ADR 0062 section 4, request ownership: the ledger's retirement rules, with plain numbers for
//! sequences.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::host::lifecycle::OWED_STOP_DEADLINE;

fn tickets() -> (Ticket, Ticket) {
    let (mut control, _publisher) = transit_playback::record::start::pair(transit_mix::EngineEpoch::FIRST);
    let older = control.prepare().unwrap().ticket();
    (control.prepare().unwrap().ticket(), older)
}

#[test]
fn a_receipt_retires_only_its_own_fact() {
    let (t, _) = tickets();
    let mut l = Ledger::<u64>::default();
    // Play A, then Record: Record is tracked beside A; A's receipt retires A alone.
    l.start(1);
    l.record(2, t);
    assert_eq!(l.receipt(0, 1), Retired::Start { current: true });
    assert!(l.record_tracked(t));
    assert_eq!(l.tracked().starts, 0);
    assert_eq!(l.receipt(0, 2), Retired::Record(t));
    // A receipt with no live fact has no lifecycle effect, also a second time.
    assert_eq!(l.receipt(0, 2), Retired::Nothing);
    assert!(l.idle());
}

#[test]
fn a_record_off_never_takes_a_tracked_records_place() {
    // Found while building S1: a reset's record-off overwrote a still-tracked Record in the one
    // recording slot, so the Record's later receipt matched nothing.
    let (t, _) = tickets();
    let mut l = Ledger::<u64>::default();
    l.record(5, t);
    l.record_off(6);
    let tracked = l.tracked();
    assert!(tracked.record && tracked.record_off);
    assert_eq!(l.receipt(0, 5), Retired::Record(t));
    assert_eq!(l.receipt(0, 6), Retired::RecordOff);
    assert!(l.idle());
}

#[test]
fn a_closed_group_lends_the_next_neither_members_nor_its_applied_bit() {
    let mut l = Ledger::<u64>::default();
    l.start(1);
    l.start(2);
    l.group_applied();
    // A Stop closes the group: its members stay tracked until their receipts.
    l.close_group();
    assert_eq!(l.group(), StartGroup { members: 0, applied: false });
    assert_eq!(l.tracked().starts, 2);
    l.new_group();
    l.start(3);
    assert_eq!(l.group(), StartGroup { members: 1, applied: false });
    assert_eq!(l.receipt(0, 1), Retired::Start { current: false });
    assert_eq!(l.receipt(0, 3), Retired::Start { current: true });
    assert_eq!(l.group(), StartGroup { members: 0, applied: false });
    assert_eq!(l.tracked().starts, 1);
}

#[test]
fn frontiers_retire_every_stop_and_release_up_to_them() {
    let mut l = Ledger::<u64>::default();
    l.stop(3);
    l.stop(7);
    l.render_stop(9);
    l.release(4);
    let r = l.frontiers(0, 7, 0);
    assert_eq!(r, FrontierRetired { stops: true, release: false });
    let t = l.tracked();
    assert_eq!((t.stops, t.render_stops, t.release), (0, 1, true));
    // A frontier that reaches nothing new retires nothing.
    assert_eq!(l.frontiers(0, 7, 0), FrontierRetired::default());
    assert_eq!(l.frontiers(0, 9, 4), FrontierRetired { stops: true, release: true });
    assert!(l.idle());
}

#[test]
fn an_owed_stop_keeps_the_earliest_deadline_until_a_stop_is_sent() {
    let mut l = Ledger::<u64>::default();
    l.owe_stop(Duration::from_millis(100));
    // A repeated stop requirement keeps the earliest unsent deadline.
    l.owe_stop(Duration::from_millis(1500));
    assert_eq!(l.owed_since(), Some(Duration::from_millis(100)));
    assert!(!l.owed_deadline_passed(Duration::from_millis(100) + OWED_STOP_DEADLINE - Duration::from_nanos(1)));
    assert!(l.owed_deadline_passed(Duration::from_millis(100) + OWED_STOP_DEADLINE));
    assert!(l.sync_blocked());
    // A successful submission satisfies the coalesced requirement and is tracked.
    l.stop(1);
    assert_eq!(l.owed_since(), None);
    assert_eq!(l.tracked().stops, 1);
    assert!(!l.owed_deadline_passed(Duration::from_secs(60)));
}

#[test]
fn only_a_tickets_own_terminal_stage_retires_its_record() {
    let (t, older) = tickets();
    let mut l = Ledger::<u64>::default();
    l.record(1, older);
    l.record(2, t);
    assert!(l.terminal_stage(0, older));
    assert!(!l.record_tracked(older) && l.record_tracked(t));
    // The older Record's later refusal receipt finds nothing.
    assert_eq!(l.receipt(0, 1), Retired::Nothing);
    assert!(!l.terminal_stage(0, older));
}

#[test]
fn every_locate_is_tracked_separately() {
    let mut l = Ledger::<u64>::default();
    l.locate(1, 48_000);
    l.locate(2, 96_000);
    assert_eq!(l.tracked().locates, 2);
    // Record section 14, requirement 3: each keeps its sequence and target, in submission order.
    assert_eq!(l.locates(), &[(1, 48_000), (2, 96_000)]);
    assert_eq!(l.receipt(0, 1), Retired::Locate);
    assert_eq!(l.tracked().locates, 1);
    assert_eq!(l.locates(), &[(2, 96_000)]);
    assert!(l.sync_blocked());
    assert_eq!(l.receipt(0, 2), Retired::Locate);
    assert!(!l.sync_blocked());
}

#[test]
fn retiring_everything_leaves_nothing_tracked_or_owed() {
    let (t, _) = tickets();
    let mut l = Ledger::<u64>::default();
    l.start(1);
    l.group_applied();
    l.record(2, t);
    l.record_off(3);
    l.locate(4, 0);
    l.release(5);
    l.set_loop(6);
    l.render_play(7);
    l.render_stop(8);
    l.stop(9);
    l.owe_stop(Duration::from_secs(1));
    l.retire_all();
    assert!(l.idle());
    assert_eq!(l.group(), StartGroup::default());
    assert_eq!(l, Ledger::default());
}

#[test]
fn stop_and_release_do_not_block_session_sync() {
    let mut l = Ledger::<u64>::default();
    l.stop(1);
    l.release(2);
    l.set_loop(3);
    assert!(!l.sync_blocked());
    l.record_off(4);
    assert!(l.sync_blocked());
}

/// Sequences are Player-local: after the old Player's retirement the new Player's lane numbers
/// its requests from the start again. A receipt, frontier or stage drained from the old Player
/// (applied late, say from an effect queued before the replacement) retires nothing of the new.
#[test]
fn an_old_players_receipts_never_retire_the_new_players_facts() {
    let (t, _) = tickets();
    let mut l = Ledger::<u64>::default();
    l.start(1);
    l.stop(2);
    l.record(3, t);
    let old = l.runtime();
    l.retire_runtime();
    assert!(l.idle());
    assert_ne!(l.runtime(), old);
    // The new Player reuses the same sequences.
    l.start(1);
    l.stop(2);
    l.record(3, t);
    let before = l.clone();
    assert_eq!(l.receipt(old, 1), Retired::Nothing);
    assert_eq!(l.frontiers(old, 2, 2), FrontierRetired::default());
    assert!(!l.terminal_stage(old, t));
    assert_eq!(l, before, "nothing of the new Player retired");
    // The new Player's own receipts and frontiers retire as usual.
    let new = l.runtime();
    assert_eq!(l.receipt(new, 1), Retired::Start { current: true });
    assert!(l.frontiers(new, 2, 0).stops);
    assert!(l.terminal_stage(new, t));
    assert!(l.idle());
}

/// A fault retires every fact on the same Player: its runtime number stays, so its own later
/// receipts are still recognized (and find nothing).
#[test]
fn a_fault_retires_every_fact_and_keeps_the_runtime() {
    let mut l = Ledger::<u64>::default();
    l.start(1);
    let runtime = l.runtime();
    l.retire_all();
    assert_eq!(l.runtime(), runtime);
    assert_eq!(l.receipt(runtime, 1), Retired::Nothing);
    l.start(2);
    assert_eq!(l.receipt(runtime, 2), Retired::Start { current: true });
}

/// A reset generation change on the same Player is not request retirement. Driven from the
/// reducer's own effects, applied in order: Play A (StartPending), Record while A is pending
/// (RecordPending, A's group stays current), then the session is replaced (C12 in RecordPending:
/// the reset's Stop is submitted first, then the pass is finished, which submits its record-off,
/// and the Stop closes the current start group). Closing a group is not retiring its requests: A stays tracked
/// as a closed group's member, the Record and record-off stay tracked, the runtime stays, and each
/// request retires on its own receipt or frontier.
#[test]
fn a_reset_on_the_same_player_keeps_every_request_fact() {
    use super::super::effects_testing::Applied;
    use crate::host::lifecycle::{Effect, Event, Facts, RecordPrep, RecordStart, StartGroup, TransportPhase, next};
    let (t, _) = tickets();
    let mut a = Applied::default();
    let facts = |a: &Applied| Facts { tracked: a.ledger.tracked(), group: a.ledger.group(), reset_generation: 1, ..Facts::default() };
    let play = next(&TransportPhase::Stopped, &Event::Play, &facts(&a));
    let [start] = a.apply(&play.effects)[..] else { panic!("{:?}", play.effects) };
    let prep = RecordPrep::Ready(RecordStart { ticket: t, from: Some(0), count_in: None });
    let record = next(&play.phase, &Event::Record(prep), &facts(&a));
    let [rec] = a.apply(&record.effects)[..] else { panic!("{:?}", record.effects) };
    assert!(matches!(record.phase, TransportPhase::RecordPending { .. }));
    assert_eq!(a.ledger.group(), StartGroup { members: 1, applied: false });
    let runtime = a.ledger.runtime();
    let reset = next(&record.phase, &Event::ResetSession, &facts(&a));
    assert_eq!(reset.phase, TransportPhase::StopPending { then: crate::host::lifecycle::AfterStop::Reset });
    assert!(!reset.effects.contains(&Effect::RetireAll), "{:?}", reset.effects);
    assert!(reset.effects.contains(&Effect::CloseGroup), "{:?}", reset.effects);
    let [stop, record_off] = a.apply(&reset.effects)[..] else { panic!("{:?}", reset.effects) };
    let l = &mut a.ledger;
    assert_eq!(l.runtime(), runtime);
    let tracked = l.tracked();
    assert_eq!((tracked.starts, tracked.record, tracked.record_off, tracked.stops), (1, true, true, 1));
    assert_eq!(l.group(), StartGroup::default(), "the Stop closed the current group");
    assert_eq!(l.receipt(runtime, rec), Retired::Record(t));
    assert_eq!(l.receipt(runtime, start), Retired::Start { current: false }, "a closed group's member, still tracked until its receipt");
    assert_eq!(l.receipt(runtime, record_off), Retired::RecordOff);
    assert!(l.frontiers(runtime, stop, 0).stops);
    assert!(l.idle());
}
