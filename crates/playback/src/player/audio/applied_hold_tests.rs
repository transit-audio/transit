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

pub(super) type Ctl = crate::player::Control<Command, crate::player::audio::ActionResult>;

/// A sender with one active Song Position port, bound to `consumer`'s runtime.
pub(super) fn sender_for(consumer: &Consumer) -> Sender {
    let mut sender = Sender::new(1, 16);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, PortConfig { transport: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(consumer.runtime(), consumer.watch());
    sender
}

/// Observe `events` one by one at `now`, dispatching everything due by `until` after each.
pub(super) fn observe(sender: &mut Sender, events: &[AppliedEvent], now: u64, until: u64) -> Vec<Wire> {
    let map = TempoMap::default();
    let mut sent = Vec::new();
    for e in events {
        sender.observe(e, &std::sync::Arc::new(map.clone()), e.plan, now);
        sender.dispatch(until, &mut |w| {
            sent.push(*w);
            Outcome::Sent
        });
    }
    sent
}

/// The callback's action service alone (no render): `command` is applied under the plan active now.
pub(super) fn apply(control: &mut Ctl, audio: &mut Audio, command: Command) {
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
    held_from(0)
}

/// [`held`], with the Play from `from`.
fn held_from(from: i64) -> Held {
    let (mut control, mut audio, shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    let mut sender = sender_for(&consumer);
    fill(&mut audio, 64);
    // Stopped, the callback publishes its device clock observation (installment 2b): the sender
    // takes it and sends nothing.
    let observed = drained(&mut consumer);
    assert_eq!(observed.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Span, false)], "{observed:?}");
    assert!(observe(&mut sender, &observed, 0, u64::MAX).is_empty());
    control.request(latent_session(), None).unwrap();
    control.service(&mut super::super::tests::make);
    let _ = audio.plans.service(&mut crate::plan_bridge::callback_scope(), true);
    apply(&mut control, &mut audio, Command::Play { from, end: None, looped: None });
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
pub(super) fn scheduled(sender: &Sender) -> Vec<(Message, u64)> {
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
    let compensation = settled_compensation(&records);
    assert_recovery_from(&h.sender, &rate[0]);
    // Exact (round 4 review): the anchor is the Rate's record at half speed, so the lead is two tick
    // periods at 120 BPM (41 666 667 ns) and A is twice as long in time; the Play's record would
    // have given a Start one tick period (20 833 334 ns) ahead at full speed.
    assert_eq!((rate[0].position.sample, rate[0].position.fraction), (0, 0));
    let at = recovery_deadline(&rate[0], compensation, 0, 41_666_667);
    assert_eq!(scheduled(&h.sender), [(Message::SongPosition(0), at), (Message::Continue, at)]);
    let old = recovery_deadline(&h.start, compensation, 0, 20_833_334);
    assert_ne!(at, old, "the replacement anchor's deadline differs from the old anchor's");
    h.control.retire(h.audio.plans, h.audio.actions);
}

/// Changed loop bounds while the start is held: the Loop record (unsettled) replaces the anchor, so
/// the settled Basis schedules a recovery from the Loop's record, not the Play's Start. Exact
/// (round 4 review): the Play is from 1000 (unaligned) and the new loop ends at 4000, before the
/// next sixteenth (6000). From the Loop's anchor this lap has no qualifying sixteenth, so nothing
/// is scheduled; from the Play's anchor (no loop) it would have been Song Position 1 and Continue.
/// The cycle then wraps to 0: the Wrap's record recovers at Song Position 0, one tick period ahead
/// of the Wrap's presentation plus A.
#[test]
fn changed_loop_bounds_while_a_start_is_held_replace_its_anchor() {
    let mut h = held_from(1_000);
    apply(&mut h.control, &mut h.audio, Command::SetLoop(Some(transit_time::Range::new(0, 4_000)), crate::player::audio::next_loop_revision()));
    let looped = drained(&mut h.consumer);
    assert_eq!(looped.iter().map(|e| (e.kind, e.looped.is_some(), e.settled)).collect::<Vec<_>>(), [(AppliedKind::Loop, true, false)], "{looped:?}");
    assert_eq!(looped[0].position.sample, 1_000);
    assert!(observe(&mut h.sender, &looped, h.now, u64::MAX).is_empty(), "still held");
    let records = settle(&mut h);
    let compensation = settled_compensation(&records);
    assert!(h.sender.scheduled().is_empty(), "no qualifying sixteenth before the loop end: {:?}", scheduled(&h.sender));
    assert_ne!(h.sender.status(0, h.now), Status::Starting, "no longer held");
    // Render to the wrap; nothing is due before it.
    let mut wrap = None;
    for _ in 0..200 {
        fill(&mut h.audio, 64);
        let more = drained(&mut h.consumer);
        assert!(observe(&mut h.sender, &more, h.now, h.now).is_empty(), "nothing due yet: {more:?}");
        if let Some(w) = more.iter().find(|e| e.kind == AppliedKind::Wrap) {
            wrap = Some(*w);
            break;
        }
    }
    let wrap = wrap.expect("the cycle wraps");
    assert_eq!((wrap.position.sample, wrap.compensation, wrap.settled), (0, compensation, true));
    let at = recovery_deadline(&wrap, compensation, 0, 20_833_334);
    assert_eq!(scheduled(&h.sender), [(Message::SongPosition(0), at), (Message::Continue, at)]);
    h.control.retire(h.audio.plans, h.audio.actions);
}

/// The compensation of the settled Basis among `records`.
fn settled_compensation(records: &[AppliedEvent]) -> u64 {
    let basis = records.iter().find(|e| e.kind == AppliedKind::Basis && e.settled);
    basis.unwrap_or_else(|| panic!("a settled Basis: {records:?}")).compensation
}

/// The recovery deadline of position `position` (a sixteenth at or after `anchor`'s position, at
/// zero output delay) under compensation `compensation`, with the preparation lead `lead_ns`:
/// the presentation of `position` from the anchor, plus A as time at the anchor's speed (rounded
/// up), minus the lead. The arithmetic of `sync/timing.rs`, written out for these anchors.
pub(super) fn recovery_deadline(anchor: &AppliedEvent, compensation: u64, position: i64, lead_ns: u64) -> u64 {
    let rate_milli = i128::from(anchor.sample_rate) * i128::from(anchor.speed);
    let frames = i128::from(position - anchor.position.sample) * i128::from(anchor.device_rate) * 1000;
    let frames = (frames + rate_milli - 1) / rate_milli;
    let dr = i128::from(anchor.device_rate);
    let presented = i128::from(anchor.host_ns.unwrap()) + (frames * 1_000_000_000 + dr - 1) / dr;
    let a = (i128::from(compensation) * 1_000_000_000 * 1000 + rate_milli - 1) / rate_milli;
    u64::try_from(presented + a).unwrap() - lead_ns
}
