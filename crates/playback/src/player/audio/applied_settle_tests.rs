//! Settlement (ADR 0043 section 5; installment 1d part 2, the part 1 review's finding 4): no
//! transport is dispatched from an obsolete or unmeasured adoption basis. The callback adopts a
//! plan in its plan service and then services the action lane before rendering under it, so a
//! command that arrives between the callback's first action service and its plan service is
//! applied under a plan whose compensation A is not yet measured. These tests drive exactly that
//! order (the plan service, then the action service, as `fill_inner` runs them) and feed the real
//! records to the real transport sender, dispatching between successive publications.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill, latent_session, player};
use super::*;
use crate::action_lane;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, Status, Wire};
use transit_time::TempoMap;

/// The preparation lead at 120 BPM: one tick period, rounded up.
const LEAD: u64 = 20_833_334;

/// A sender with one active Song Position port, bound to `consumer`'s runtime.
fn sender_for(consumer: &Consumer) -> Sender {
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
fn observe(sender: &mut Sender, events: &[AppliedEvent], now: u64, until: u64) -> Vec<Wire> {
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

/// A compensation of `a` session samples at 48 kHz as time, rounded up (the sender's arithmetic).
fn compensation_ns(a: u64) -> u64 {
    (a * 1_000_000_000).div_ceil(48_000)
}

/// The callback adopts a latent plan (its plan service), then applies a command that reached the
/// lane after its first action service, before any block renders under the plan.
fn adopt_then_apply(control: &mut crate::player::Control<Command, crate::player::audio::ActionResult>, audio: &mut Audio, command: Command) {
    control.request(latent_session(), None).unwrap();
    control.service(&mut super::super::tests::make);
    let old = audio.plans.engine().active().generation;
    let _ = audio.plans.service(&mut crate::plan_bridge::callback_scope(), true);
    assert!(audio.plans.engine().active().generation > old, "the plan service adopted the latent plan");
    control.send_action(command, true).unwrap();
    let mut budget = action_lane::callback_scope();
    let ((), heap) = transit_rt::testing::measure(|| audio.service_actions(&mut budget));
    assert!(heap.is_zero(), "applying and publishing unsettled allocates nothing on the callback: {heap:?}");
}

/// The review's sequence with a Start: the Start applied after the adoption names the adopted plan
/// and is unsettled (its A is the previous plan's); the sender sends nothing from it however late
/// it dispatches. The block rendered under the plan settles it: the settled Basis carries the
/// measured A, and the held Start is scheduled from its own anchor with that A, never with the old.
#[test]
fn a_start_applied_between_an_adoption_and_its_first_render_waits_for_the_measured_compensation() {
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    let mut sender = sender_for(&consumer);
    fill(&mut audio, 64);
    // Stopped: nothing but the device clock observation (installment 2b), which the sender takes
    // without sending anything.
    let observed = drained(&mut consumer);
    assert_eq!(observed.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Span, false)], "stopped: {observed:?}");
    assert!(observe(&mut sender, &observed, 0, u64::MAX).is_empty());

    adopt_then_apply(&mut control, &mut audio, Command::Play { from: 0, end: None, looped: None });
    let new = audio.plans.engine().active().generation;
    let held = drained(&mut consumer);
    assert_eq!(held.iter().map(|e| (e.kind, e.plan, e.settled)).collect::<Vec<_>>(), [(AppliedKind::Start, new, false)], "{held:?}");
    let start_host = held[0].host_ns.expect("a presented start");
    let now = start_host - 1_000_000_000;
    assert!(observe(&mut sender, &held, now, u64::MAX).is_empty(), "nothing is dispatched from an unsettled start, however late");
    assert!(sender.scheduled().is_empty());
    assert_eq!(sender.status(0, now), Status::Starting, "the start is owed, held");

    // The callback renders under the plan, then settles the basis at the next boundary.
    let mut settled = Vec::new();
    for _ in 0..2 {
        fill(&mut audio, 64);
        let more = drained(&mut consumer);
        assert!(observe(&mut sender, &more, now, now).is_empty());
        settled.extend(more);
    }
    let a = audio.plans.engine().latency as u64;
    assert!(a > 0, "the latent plan's A is measured");
    assert_eq!(
        settled.iter().map(|e| (e.kind, e.plan, e.compensation, e.settled)).collect::<Vec<_>>(),
        [(AppliedKind::Basis, new, a, true)],
        "{settled:?}"
    );
    let scheduled: Vec<_> = sender.scheduled().iter().map(|w| (w.message, w.deadline_ns)).collect();
    assert_eq!(scheduled, [(Message::Start, start_host + compensation_ns(a) - LEAD)], "the held Start, with the measured A");
    assert!(held[0].compensation != a, "the unsettled record's A was another plan's");
    control.retire(audio.plans, audio.actions);
}

/// The review's sequence with a playing Locate: the receiver runs under the first plan; the Locate
/// applied after the adoption owes the boundary Stop, which goes at once (its boundary is not known
/// without the measured A); the SPP and Continue wait for the settled Basis and carry its A.
#[test]
fn a_playing_locate_applied_between_an_adoption_and_its_first_render_sends_only_its_stop() {
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    fill(&mut audio, 64);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    fill(&mut audio, 64);
    let mut sender = sender_for(&consumer);
    let start = drained(&mut consumer);
    assert!(start.iter().all(|e| e.settled), "the first plan is rendered: {start:?}");
    let first = start[0].host_ns.unwrap();
    let sent = observe(&mut sender, &start, first - 1_000_000_000, first);
    assert_eq!(sent.iter().map(|w| w.message).collect::<Vec<_>>(), [Message::Start]);

    // Sixteenth 8 at 120 BPM. The adoption itself publishes an unsettled Basis while playing.
    adopt_then_apply(&mut control, &mut audio, Command::Locate(48_000));
    let new = audio.plans.engine().active().generation;
    let held = drained(&mut consumer);
    assert!(held.iter().all(|e| !e.settled && e.plan == new), "the adopted plan, unsettled: {held:?}");
    assert_eq!(held.last().map(|e| (e.kind, e.playing)), Some((AppliedKind::Locate, true)), "{held:?}");
    let locate_host = held.last().unwrap().host_ns.unwrap();
    let now = locate_host - 1_000_000_000;
    let sent = observe(&mut sender, &held, now, u64::MAX);
    assert_eq!(sent.iter().map(|w| (w.message, w.deadline_ns)).collect::<Vec<_>>(), [(Message::Stop, now)], "only the Stop, at once");
    assert!(sender.scheduled().is_empty(), "no SPP or Continue from the unsettled record");

    let mut settled = Vec::new();
    for _ in 0..2 {
        fill(&mut audio, 64);
        let more = drained(&mut consumer);
        assert!(observe(&mut sender, &more, now, now).is_empty());
        settled.extend(more);
    }
    let a = audio.plans.engine().latency as u64;
    assert!(settled.iter().any(|e| e.settled && e.compensation == a && e.kind == AppliedKind::Basis), "{settled:?}");
    let at = locate_host + compensation_ns(a) - LEAD;
    let scheduled: Vec<_> = sender.scheduled().iter().map(|w| (w.message, w.deadline_ns)).collect();
    assert_eq!(scheduled, [(Message::SongPosition(8), at), (Message::Continue, at)], "recovery with the measured A");
    assert_eq!(sender.counts(0).faults, 0, "the Stop had gone: no port was sending when A changed");
    control.retire(audio.plans, audio.actions);
}

/// The first plan of a runtime before its first render has no measured A either (the part 1
/// exception): a Start applied before any block rendered is unsettled and held; the first rendered
/// block settles it.
#[test]
fn a_start_before_a_runtimes_first_render_is_unsettled_and_held() {
    let (mut control, mut audio, _shared) = super::super::tests::fixture_session(48_000, Arc::new(transit_model::Session::default()));
    let (publisher, mut consumer) = channel(1);
    audio.set_applied(publisher);
    super::super::tests::recording_clock(&mut audio, 48_000);
    let mut sender = sender_for(&consumer);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    // The Start is applied before the callback's first render; the render that follows in the same
    // callback settles the basis.
    fill(&mut audio, 64);
    let records = drained(&mut consumer);
    let (held, settled) = records.split_at(records.iter().position(|e| e.settled).unwrap_or(records.len()));
    // The device clock observation published stopped, before the Start (installment 2b), then the
    // unsettled Start.
    assert_eq!(
        held.iter().map(|e| (e.kind, e.settled)).collect::<Vec<_>>(),
        [(AppliedKind::Span, false), (AppliedKind::Start, false)],
        "{records:?}"
    );
    assert!(!held[0].playing);
    let start_host = held[1].host_ns.unwrap();
    let now = start_host - 1_000_000_000;
    assert!(observe(&mut sender, held, now, u64::MAX).is_empty(), "nothing from the unmeasured first plan, however late");
    assert!(sender.scheduled().is_empty());
    assert_eq!(settled.iter().map(|e| (e.kind, e.settled)).collect::<Vec<_>>(), [(AppliedKind::Basis, true)], "{records:?}");
    observe(&mut sender, settled, now, now);
    let a = settled[0].compensation;
    let scheduled: Vec<_> = sender.scheduled().iter().map(|w| (w.message, w.deadline_ns)).collect();
    assert_eq!(scheduled, [(Message::Start, start_host + compensation_ns(a) - LEAD)]);
    control.retire(audio.plans, audio.actions);
}
