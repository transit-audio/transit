//! A start held from an unsettled record, through the real callback (ADR 0043 section 5,
//! installment 1d; the round 3 review's retained integration cases): the callback adopts a plan
//! and applies a Play before any block renders under it, so the Start is unsettled and held; a
//! second command applied before that render changes what the hold becomes. A Stop cancels it
//! (nothing is ever sent, the port is stopped, not starting); a changed speed (a Rate record) and
//! changed loop bounds (a Loop record) replace its anchor, so the settled Basis schedules a
//! recovery from that record (Song Position and Continue at one prepared sixteenth), never the
//! fresh Start from the Play's record. Every record comes from the callback and is fed to the
//! real transport sender; nothing opens a device.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill, latent_session, player};
use super::*;
use crate::action_lane;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, Status, Wire};
use std::sync::atomic::Ordering;
use transit_time::TempoMap;

/// Session samples per sixteenth at 120 BPM and 48 kHz.
const SIXTEENTH: i64 = 6_000;

type Ctl = crate::player::Control<Command, crate::player::audio::ActionResult>;

/// A sender with one active Song Position port, bound to `consumer`'s runtime.
fn sender_for(consumer: &Consumer) -> Sender {
    let mut sender = Sender::new(1, 16);
    let port = sender.add_port().unwrap();
    sender.configure(port, PortConfig { transport: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(consumer.runtime(), consumer.watch());
    sender
}

/// Observe `events` one by one at `now`, dispatching everything due by `until` after each.
fn observe(sender: &mut Sender, events: &[AppliedEvent], now: u64, until: u64) -> Vec<Wire> {
    let map = TempoMap::default();
    let mut sent = Vec::new();
    for e in events {
        sender.observe(e, &map, e.plan, now);
        sender.dispatch(until, &mut |w| {
            sent.push(*w);
            Outcome::Sent
        });
    }
    sent
}

/// The callback's action service alone (no render): `command` is applied under the plan active now.
fn apply(control: &mut Ctl, audio: &mut Audio, command: Command) {
    control.send_action(command, true).unwrap();
    audio.service_actions(&mut action_lane::callback_scope());
}

struct Held {
    control: Ctl,
    audio: Audio,
    shared: Arc<crate::Shared>,
    consumer: Consumer,
    sender: Sender,
    /// The held Start's record and the time the sender observed it.
    start: AppliedEvent,
    now: u64,
}

/// Stopped, the callback adopts a latent plan and applies a Play from 0 before any block renders
/// under it: the unsettled Start is held (nothing sent, the port Starting).
fn held() -> Held {
    let (mut control, mut audio, shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    fill(&mut audio, 64);
    drained(&mut consumer);
    let mut sender = sender_for(&consumer);
    control.request(latent_session(), None).unwrap();
    control.service(&mut super::super::tests::make);
    let _ = audio.plans.service(&mut crate::plan_bridge::callback_scope(), true);
    apply(&mut control, &mut audio, Command::Play { from: 0, end: None, looped: None });
    let records = drained(&mut consumer);
    assert_eq!(records.iter().map(|e| (e.kind, e.settled)).collect::<Vec<_>>(), [(AppliedKind::Start, false)], "{records:?}");
    let start = records[0];
    let now = start.host_ns.expect("a presented start") - 1_000_000_000;
    assert!(observe(&mut sender, &records, now, u64::MAX).is_empty());
    assert_eq!(sender.status(0, now), Status::Starting, "held");
    Held { control, audio, shared, consumer, sender, start, now }
}

/// Render under the adopted plan until its settled Basis is observed, dispatching nothing due
/// before `now`; returns the records.
fn settle(h: &mut Held) -> Vec<AppliedEvent> {
    let mut records = Vec::new();
    for _ in 0..2 {
        fill(&mut h.audio, 64);
        let more = drained(&mut h.consumer);
        assert!(observe(&mut h.sender, &more, h.now, h.now).is_empty(), "nothing due yet: {more:?}");
        records.extend(more);
    }
    records
}

/// The held work, as scheduled: (message, deadline).
fn scheduled(sender: &Sender) -> Vec<(Message, u64)> {
    sender.scheduled().iter().map(|w| (w.message, w.deadline_ns)).collect()
}

/// A recovery at one prepared sixteenth from `anchor` (at or after its position), never a Start.
fn assert_recovery_from(sender: &Sender, anchor: &AppliedEvent) {
    let at = scheduled(sender);
    let [(Message::SongPosition(n), spp), (Message::Continue, cont)] = at.as_slice() else {
        panic!("a recovery (SPP, Continue), not the Play's Start: {at:?}");
    };
    assert_eq!(spp, cont, "one prepared sixteenth");
    assert!(i64::from(*n) * SIXTEENTH >= anchor.position.sample, "from the anchor's position on: SPP {n} for {anchor:?}");
}

/// Stop while the start is held: the Stop record cancels it. The basis settles with nothing owed
/// (stopped, so no Basis is published), nothing is ever sent, and the port is stopped.
#[test]
fn a_stop_while_a_start_is_held_cancels_it() {
    let mut h = held();
    h.control.stop().unwrap();
    h.audio.service_actions(&mut action_lane::callback_scope());
    let stop = drained(&mut h.consumer);
    assert_eq!(stop.iter().map(|e| (e.kind, e.playing, e.settled)).collect::<Vec<_>>(), [(AppliedKind::Stop, false, false)], "{stop:?}");
    assert!(observe(&mut h.sender, &stop, h.now, u64::MAX).is_empty(), "the receiver never ran: no Stop either");
    let records = settle(&mut h);
    assert!(records.is_empty(), "stopped: no basis is published: {records:?}");
    assert!(observe(&mut h.sender, &[], h.now, u64::MAX).is_empty() && h.sender.scheduled().is_empty());
    assert_eq!(h.sender.status(0, h.now), Status::Stopped, "canceled, not still starting");
    h.control.retire(h.audio.plans, h.audio.actions);
}

/// A changed speed while the start is held: the Rate record (unsettled) replaces the anchor, so the
/// settled Basis schedules a recovery from the Rate's record, not the Play's Start.
#[test]
fn a_changed_speed_while_a_start_is_held_replaces_its_anchor() {
    let mut h = held();
    h.shared.speed.store(500, Ordering::Relaxed);
    // The speed is applied before the next command (a recording flag change publishes nothing).
    apply(&mut h.control, &mut h.audio, Command::Recording(false));
    let rate = drained(&mut h.consumer);
    assert_eq!(rate.iter().map(|e| (e.kind, e.speed, e.settled)).collect::<Vec<_>>(), [(AppliedKind::Rate, 500, false)], "{rate:?}");
    assert!(observe(&mut h.sender, &rate, h.now, u64::MAX).is_empty(), "still held");
    let records = settle(&mut h);
    assert!(records.iter().any(|e| e.kind == AppliedKind::Basis && e.settled), "{records:?}");
    assert_recovery_from(&h.sender, &rate[0]);
    assert!(h.start.position.sample <= rate[0].position.sample);
    h.control.retire(h.audio.plans, h.audio.actions);
}

/// Changed loop bounds while the start is held: the Loop record (unsettled) replaces the anchor, so
/// the settled Basis schedules a recovery from the Loop's record, not the Play's Start.
#[test]
fn changed_loop_bounds_while_a_start_is_held_replace_its_anchor() {
    let mut h = held();
    apply(&mut h.control, &mut h.audio, Command::SetLoop(Some(transit_time::Range::new(0, 96_000))));
    let looped = drained(&mut h.consumer);
    assert_eq!(looped.iter().map(|e| (e.kind, e.looped.is_some(), e.settled)).collect::<Vec<_>>(), [(AppliedKind::Loop, true, false)], "{looped:?}");
    assert!(observe(&mut h.sender, &looped, h.now, u64::MAX).is_empty(), "still held");
    let records = settle(&mut h);
    assert!(records.iter().any(|e| e.kind == AppliedKind::Basis && e.settled), "{records:?}");
    assert_recovery_from(&h.sender, &looped[0]);
    h.control.retire(h.audio.plans, h.audio.actions);
}
