//! Applied transport evidence (ADR 0043 section 5, installment 1c): the bounded ring and its sticky
//! loss, what the callback publishes for each applied change, that publishing allocates nothing on
//! the callback, and that a callback with a publisher behaves exactly like one without.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::tests::{fixture_session, make};
use super::*;
use crate::action_lane;
use crate::player::audio::{ActionResult, Audio, Command};
use crate::player::{Control, Notice};
use std::sync::atomic::Ordering;
use transit_model::Session;
use transit_rt::testing::measure;

fn draft(epoch: u64) -> Draft {
    Draft {
        action: None,
        kind: AppliedKind::Locate,
        epoch,
        position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 },
        playing: false,
        output_frame: 0,
        host_ns: None,
        frame_fs: 0,
        span_frames: 0,
        sample_rate: 48_000,
        device_rate: 48_000,
        speed: 1000,
        looped: None,
    }
}

#[test]
fn the_ring_holds_2048_records_and_an_overflow_is_a_sticky_loss_without_allocating() {
    let (mut publisher, mut consumer) = channel(7);
    let ((), heap) = measure(|| {
        for epoch in 0..=CAPACITY as u64 {
            publisher.publish(draft(epoch));
        }
    });
    assert!(heap.is_zero(), "publishing and overflowing allocate nothing: {heap:?}");
    let mut out = Vec::new();
    assert!(consumer.drain(&mut out), "the record past 2048 was dropped: the loss is reported");
    assert_eq!(out.len(), CAPACITY);
    assert!(out.iter().enumerate().all(|(i, e)| e.publication == i as u64 && e.epoch == i as u64 && e.runtime == 7), "ordered ids, oldest first");
    assert_eq!(consumer.dropped(), 1);
    // Space again: later records arrive, the dropped one leaves its gap, and the loss stays.
    publisher.publish(draft(5000));
    out.clear();
    assert!(consumer.drain(&mut out), "the loss is sticky for the runtime");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].publication, CAPACITY as u64 + 1, "the dropped record's id is a gap");
    assert!(consumer.lost());
}

#[test]
fn a_ring_without_overflow_reports_no_loss() {
    let (mut publisher, mut consumer) = channel(3);
    publisher.publish(draft(1));
    publisher.publish(draft(2));
    let mut out = Vec::new();
    assert!(!consumer.drain(&mut out));
    assert_eq!(out.iter().map(|e| e.publication).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(consumer.runtime(), 3);
}

/// A fixture whose callback has a publisher when `publish` is true.
pub(super) fn player(publish: bool) -> (Control<Command, ActionResult>, Audio, Arc<crate::Shared>, Option<Consumer>) {
    let (mut control, mut audio, shared) = fixture_session(48_000, Arc::new(Session::default()));
    let consumer = publish.then(|| {
        let (publisher, consumer) = channel(1);
        audio.set_applied(publisher);
        consumer
    });
    fill(&mut audio, 4);
    control.service(&mut make);
    (control, audio, shared, consumer)
}

pub(super) fn fill(audio: &mut Audio, frames: usize) {
    let mut out = vec![0.0; frames * 2];
    audio.fill(&mut out, 2, &mut crate::plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
}

/// The receipts the control side reclaims now (the lane's credits renew), as (sequence, result).
pub(super) fn receipts(control: &mut Control<Command, ActionResult>) -> Vec<(action_lane::Sequence, Option<ActionResult>)> {
    let mut notices = [None; 16];
    let n = control.poll_notices(&mut notices);
    notices[..n]
        .iter()
        .flatten()
        .filter_map(|n| match n {
            Notice::Action(r) => Some((r.sequence, r.handler_result)),
            Notice::Session(_) => None,
        })
        .collect()
}

pub(super) fn drained(consumer: &mut Consumer) -> Vec<AppliedEvent> {
    let mut out = Vec::new();
    assert!(!consumer.drain(&mut out), "nothing was lost");
    out
}

#[test]
fn each_applied_change_is_published_with_its_cause_epoch_and_anchor() {
    let (mut control, mut audio, shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    assert!(drained(&mut consumer).is_empty(), "nothing applied, nothing published");

    // Play: a start caused by its command, under the epoch the transport now has.
    let play = control.send_action(Command::Play { from: 1_000, end: None, looped: None }, true).unwrap();
    let ((), heap) = measure(|| super::super::tests::fill(&mut audio, &mut [0.0; 8]));
    assert!(heap.is_zero(), "publishing on the callback allocates nothing: {heap:?}");
    let events = drained(&mut consumer);
    assert_eq!(events.len(), 1, "{events:?}");
    let e = events[0];
    assert_eq!((e.kind, e.action, e.playing), (AppliedKind::Start, Some(play), true));
    assert_eq!(e.epoch, audio.transport.epoch);
    assert_eq!(e.position.sample, 1_000);
    assert_eq!((e.sample_rate, e.device_rate, e.speed, e.looped), (48_000, 48_000, 1000, None));
    assert_eq!(e.plan, audio.plans.engine().active().generation);
    assert!(e.host_ns.is_none(), "no valid device clock in this fixture: no presentation host time");
    receipts(&mut control);

    // A punch-in recording flag and an All Notes Off change no transport: nothing is published.
    control.send_action(Command::Recording(true), false).unwrap();
    control.all_notes_off().unwrap();
    fill(&mut audio, 4);
    assert!(drained(&mut consumer).is_empty(), "no applied transport change");
    receipts(&mut control);

    // A running Locate: its own cause, a new epoch, anchored where it is presented.
    let locate = control.send_action(Command::Locate(9_600), true).unwrap();
    fill(&mut audio, 4);
    let events = drained(&mut consumer);
    assert_eq!(events.len(), 1, "{events:?}");
    let l = events[0];
    assert_eq!((l.kind, l.action, l.playing, l.position.sample), (AppliedKind::Locate, Some(locate), true, 9_600));
    assert!(l.epoch > e.epoch && l.publication == e.publication + 1);
    receipts(&mut control);

    // A loop set while running, then the autonomous wrap it causes: the wrap names no action.
    let looped = transit_time::Range::new(9_600, 10_600);
    let set = control.send_action(Command::SetLoop(Some(looped), crate::player::audio::next_loop_revision()), true).unwrap();
    for _ in 0..4 {
        fill(&mut audio, 512);
    }
    let events = drained(&mut consumer);
    let set_loop = events.iter().find(|e| e.kind == AppliedKind::Loop).unwrap();
    assert_eq!((set_loop.action, set_loop.looped), (Some(set), Some(looped)));
    let wrap = events.iter().find(|e| e.kind == AppliedKind::Wrap).expect("a cycle wrap was applied");
    assert_eq!(wrap.action, None, "an autonomous wrap carries no invented action");
    assert!(wrap.epoch > set_loop.epoch && wrap.playing);
    assert!(looped.start <= wrap.position.sample && wrap.position.sample < looped.end, "anchored after the wrap: {wrap:?}");
    assert!(events.windows(2).all(|w| w[0].publication < w[1].publication), "ordered");
    receipts(&mut control);

    // A speed change is autonomous too.
    shared.speed.store(500, Ordering::Relaxed);
    fill(&mut audio, 4);
    let events = drained(&mut consumer);
    let rate = events.iter().find(|e| e.kind == AppliedKind::Rate).unwrap();
    assert_eq!((rate.action, rate.speed), (None, 500));
    shared.speed.store(1000, Ordering::Relaxed);
    fill(&mut audio, 4);
    drained(&mut consumer);

    // Stop: caused, not playing.
    let stop = control.stop().unwrap();
    fill(&mut audio, 4);
    let events = drained(&mut consumer);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!((events[0].kind, events[0].action, events[0].playing), (AppliedKind::Stop, Some(stop), false));
    receipts(&mut control);

    // A start with an end: the natural end is autonomous.
    let bounded = control.send_action(Command::Play { from: 0, end: Some(1_500), looped: None }, true).unwrap();
    for _ in 0..8 {
        fill(&mut audio, 512);
    }
    let events = drained(&mut consumer);
    assert_eq!(events.iter().map(|e| (e.kind, e.action)).collect::<Vec<_>>(), [(AppliedKind::Start, Some(bounded)), (AppliedKind::End, None)]);
    assert_eq!((events[1].position.sample, events[1].playing), (1_500, false));
    assert!(!shared.playing.load(Ordering::Relaxed));
    control.retire(audio.plans, audio.actions);
}

#[test]
fn a_record_start_and_a_count_in_are_published_with_the_record_command() {
    use crate::record::start;
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    let (mut starts, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    let reader = starts.prepare().unwrap();
    let plan = crate::player::CountIn { frames: 1_000, beat: 250, per_bar: 4 };
    let record = control
        .send_action(Command::Record { ticket: reader.ticket(), from: Some(4_800), end: None, looped: None, count_in: Some(plan) }, true)
        .unwrap();
    for _ in 0..6 {
        fill(&mut audio, 256);
    }
    let start::Status::Started(point) = reader.status() else { panic!("the count-in did not end in a start: {:?}", reader.status()) };
    let events = drained(&mut consumer);
    // The device clock observation published stopped before the Record (installment 2b), then the
    // count-in and its Start.
    assert_eq!(
        events.iter().map(|e| (e.kind, e.action)).collect::<Vec<_>>(),
        [(AppliedKind::Span, None), (AppliedKind::CountIn, Some(record)), (AppliedKind::Start, Some(record))]
    );
    let events = &events[1..];
    assert!(!events[0].playing && events[0].position.sample == 4_800);
    assert_eq!((events[1].output_frame, events[1].position.sample, events[1].playing), (point.output_frame, 4_800, true));
    assert_eq!(events[1].host_ns, Some(point.host_ns), "the presentation host time is the latch's");
    starts.cancel();
    control.retire(audio.plans, audio.actions);
}

/// Preservation: a callback with a publisher behaves exactly like one without, over one script of
/// every change the publisher reports.
#[test]
fn a_publisher_changes_nothing_the_callback_does() {
    let run = |publish: bool| {
        let (mut control, mut audio, shared, _consumer) = player(publish);
        let mut seen = Vec::new();
        let mut step = |control: &mut Control<Command, ActionResult>, audio: &mut Audio, frames: usize| {
            fill(audio, frames);
            let t = &audio.transport;
            seen.push((
                shared.position.load(Ordering::Relaxed),
                shared.output_frame.load(Ordering::Relaxed),
                shared.playing.load(Ordering::Relaxed),
                t.epoch,
                t.render_position,
                t.playing,
                t.loop_engaged,
                receipts(control),
            ));
        };
        control.send_action(Command::Play { from: 1_000, end: None, looped: Some(transit_time::Range::new(0, 3_000)) }, true).unwrap();
        for _ in 0..12 {
            step(&mut control, &mut audio, 512);
        }
        control.send_action(Command::Locate(200), true).unwrap();
        step(&mut control, &mut audio, 300);
        control.send_action(Command::SetLoop(None, crate::player::audio::next_loop_revision()), true).unwrap();
        step(&mut control, &mut audio, 300);
        shared.speed.store(500, Ordering::Relaxed);
        step(&mut control, &mut audio, 700);
        shared.speed.store(1000, Ordering::Relaxed);
        step(&mut control, &mut audio, 700);
        control.stop().unwrap();
        step(&mut control, &mut audio, 64);
        control.send_action(Command::Play { from: 0, end: Some(900), looped: None }, true).unwrap();
        for _ in 0..4 {
            step(&mut control, &mut audio, 512);
        }
        control.retire(audio.plans, audio.actions);
        seen
    };
    assert_eq!(run(true), run(false));
}

/// A session whose plan has a latent insert, so Main's delay compensation A is not zero.
pub(super) fn latent_session() -> Arc<Session> {
    use transit_model::{ChannelFormat, Insert, TrackKind};
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some({
        let mut ins = Insert::new("compressor");
        ins.params.insert("lookahead".into(), 5.0);
        ins
    });
    Arc::new(s)
}

/// ADR 0043 section 5 (installment 1c part 2): while playing, a change of the scheduling basis with
/// no transport change is published: the presentation mapping becoming valid, and a new plan with a
/// new delay compensation A. Every record carries A. While stopped nothing is published for it, and
/// the next start carries the latest basis.
#[test]
fn a_basis_change_while_playing_is_published_and_a_stopped_one_is_not() {
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    fill(&mut audio, 64);
    let start = drained(&mut consumer);
    assert_eq!(start.iter().map(|e| (e.kind, e.compensation, e.host_ns)).collect::<Vec<_>>(), [(AppliedKind::Start, 0, None)]);
    fill(&mut audio, 64);
    assert!(drained(&mut consumer).is_empty(), "an unchanged basis publishes nothing");
    receipts(&mut control);

    // The presentation mapping becomes valid with no transport event.
    super::super::tests::recording_clock(&mut audio, 48_000);
    let ((), heap) = measure(|| super::super::tests::fill(&mut audio, &mut [0.0; 128]));
    assert!(heap.is_zero(), "a basis record allocates nothing on the callback: {heap:?}");
    let valid = drained(&mut consumer);
    assert_eq!(valid.len(), 1, "{valid:?}");
    let v = valid[0];
    assert_eq!((v.kind, v.action, v.playing, v.epoch), (AppliedKind::Basis, None, true, start[0].epoch));
    assert!(v.host_ns.is_some(), "the record carries the now valid presentation: {v:?}");
    fill(&mut audio, 64);
    assert!(drained(&mut consumer).is_empty());

    // A new plan with a latent insert, adopted while playing: one basis record with its A.
    let old = audio.plans.engine().active().generation;
    control.request(latent_session(), None).unwrap();
    control.service(&mut make);
    let mut events = Vec::new();
    for _ in 0..8 {
        fill(&mut audio, 64);
        control.service(&mut make);
        events.extend(drained(&mut consumer));
    }
    let now = audio.plans.engine().active().generation;
    assert!(now > old, "the new plan was adopted");
    let a = audio.plans.engine().latency as u64;
    assert!(a > 0, "the latent insert gives A > 0");
    // The plan and its latency may be adopted in more than one step, and the fixed test clock may
    // stop presenting: each step is one autonomous basis record, never a repeated basis.
    assert!(!events.is_empty() && events.iter().all(|e| (e.kind, e.action, e.playing) == (AppliedKind::Basis, None, true)), "{events:?}");
    let basis = |e: &AppliedEvent| (e.plan, e.compensation, e.host_ns.is_some());
    assert!(events.windows(2).all(|w| basis(&w[0]) != basis(&w[1])), "no basis is published twice: {events:?}");
    let last = events.last().unwrap();
    assert_eq!((last.plan, last.compensation), (now, a), "the last record carries the new plan and its A: {events:?}");

    // Stopped: a further plan change publishes nothing; the next start carries it.
    let stop = control.stop().unwrap();
    fill(&mut audio, 64);
    assert_eq!(drained(&mut consumer).iter().map(|e| (e.kind, e.action)).collect::<Vec<_>>(), [(AppliedKind::Stop, Some(stop))]);
    receipts(&mut control);
    control.request(Arc::new(Session::default()), None).unwrap();
    control.service(&mut make);
    for _ in 0..8 {
        fill(&mut audio, 64);
        control.service(&mut make);
    }
    assert!(audio.plans.engine().active().generation > now);
    assert!(drained(&mut consumer).is_empty(), "no basis record while stopped");
    let play = control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    fill(&mut audio, 64);
    let again = drained(&mut consumer);
    assert_eq!(again.len(), 1, "{again:?}");
    assert_eq!((again[0].kind, again[0].action), (AppliedKind::Start, Some(play)));
    assert_eq!((again[0].plan, again[0].compensation), (audio.plans.engine().active().generation, 0));
    control.retire(audio.plans, audio.actions);
}

/// ADR 0043 section 5 (installment 1c part 2): a fault on the render path (here a cycle wrap whose
/// epoch cannot advance), outside any command, is converted into the sticky loss exactly once, and a
/// watch taken before the fault sees it.
#[test]
fn a_render_fault_is_converted_into_the_sticky_loss_once() {
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    let watch = consumer.watch();
    control.send_action(Command::Play { from: 0, end: None, looped: Some(transit_time::Range::new(0, 600)) }, true).unwrap();
    fill(&mut audio, 64);
    assert_eq!(drained(&mut consumer).len(), 1);
    assert!(!watch.lost());
    audio.transport.epoch = u64::MAX;
    let mut result = Ok(());
    for _ in 0..8 {
        let mut out = vec![0.0; 256 * 2];
        result = audio.fill(&mut out, 2, &mut crate::plan_bridge::callback_scope(), &mut action_lane::callback_scope());
        if result.is_err() {
            break;
        }
    }
    assert_eq!(result, Err(super::super::RenderError::Timeline(crate::timeline_map::MapError::Arithmetic)), "the wrap faulted the render");
    assert!(watch.lost() && consumer.lost(), "the runtime fault is a sticky loss");
    assert_eq!((watch.dropped(), watch.runtime()), (1, 1));
    for _ in 0..3 {
        let mut out = vec![0.0; 64 * 2];
        let _ = audio.fill(&mut out, 2, &mut crate::plan_bridge::callback_scope(), &mut action_lane::callback_scope());
    }
    assert_eq!(watch.dropped(), 1, "converted once, not on every faulted callback");
    let mut out = Vec::new();
    assert!(consumer.drain(&mut out) && out.is_empty(), "a faulted runtime publishes nothing more");
    control.retire(audio.plans, audio.actions);
}

/// ADR 0043 section 5 (installment 1c part 2): the sender is an independent consumer. A Record with
/// a count-in returns its receipt before its Start is published (the receipt is reclaimed here while
/// only the count-in's record exists); the sender still accepts that later Start and schedules the
/// receiver's start from the callback's own records.
#[test]
fn the_sender_accepts_a_count_in_start_published_after_its_record_retired() {
    use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender};
    use crate::record::start;
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    let (mut starts, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    let reader = starts.prepare().unwrap();
    let plan = crate::player::CountIn { frames: 1_000, beat: 250, per_bar: 4 };
    let record = control
        .send_action(Command::Record { ticket: reader.ticket(), from: Some(12_000), end: None, looped: None, count_in: Some(plan) }, true)
        .unwrap();
    fill(&mut audio, 256);
    assert!(receipts(&mut control).iter().any(|(sequence, _)| *sequence == record), "the Record's receipt is reclaimed: it retired");
    let mut events = drained(&mut consumer);
    // The device clock observation published stopped before the Record (installment 2b).
    assert_eq!(events.iter().map(|e| e.kind).collect::<Vec<_>>(), [AppliedKind::Span, AppliedKind::CountIn], "its Start is not published yet");
    for _ in 0..6 {
        fill(&mut audio, 256);
    }
    events.extend(drained(&mut consumer));
    assert_eq!(
        events.iter().map(|e| (e.kind, e.action)).collect::<Vec<_>>(),
        [(AppliedKind::Span, None), (AppliedKind::CountIn, Some(record)), (AppliedKind::Start, Some(record))]
    );

    let mut sender = Sender::new(1, 8);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, PortConfig { transport: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &crate::player::MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(1, consumer.watch());
    let map = transit_time::TempoMap::default();
    let start_host = events[2].host_ns.expect("the latch's presentation host time");
    for e in &events {
        sender.observe(e, &std::sync::Arc::new(map.clone()), e.plan, start_host - 100_000_000);
    }
    let mut out = Vec::new();
    sender.dispatch(start_host + 1_000_000_000, &mut |w| {
        out.push(w.message);
        Outcome::Sent
    });
    assert_eq!(out, [Message::SongPosition(2), Message::Continue], "sample 12000 is sixteenth 2 at 120 BPM");
    assert_eq!(sender.stale(), 0);
    starts.cancel();
    control.retire(audio.plans, audio.actions);
}

/// ADR 0043 section 5 (installment 1d, review round 2 of 1c part 2; contract revised by the part 1
/// review's finding 4): adopting a latent plan while playing publishes truthful evidence. Main's
/// compensation is measured by rendering, so before a block rendered under the new plan its A is
/// unknown: the records of that window name the new plan and are unsettled. Exactly one settled
/// record carries the new plan, a Basis with its own A, and exactly one unsettled record (the
/// adoption's) precedes it; no settled record pairs the new plan with another A. A sender fed the records one by one, dispatching between successive publications,
/// sees a single compensation change: it faults its sending port once (ruling 11) and never
/// schedules from an unsettled record.
#[test]
fn a_latent_plan_adoption_publishes_one_coherent_basis() {
    use crate::player::midi_out::sync::{Outcome, PortConfig, Sender, Status};
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    fill(&mut audio, 64);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    fill(&mut audio, 64);
    let mut events = drained(&mut consumer);
    receipts(&mut control);
    let old = audio.plans.engine().active().generation;
    control.request(latent_session(), None).unwrap();
    control.service(&mut make);
    let mut sender = Sender::new(1, 8);
    let port = sender.add_port().unwrap();
    sender.set_open(port, true);
    sender.configure(port, PortConfig { transport: true, ..PortConfig::default() });
    let request = sender.guard_request();
    sender.guard_settled(request.revision, &crate::player::MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
    sender.bind(1, consumer.watch());
    let map = transit_time::TempoMap::default();
    let mut sent = Vec::new();
    let mut observe = |events: &[AppliedEvent], sender: &mut Sender| {
        for e in events {
            let now = e.host_ns.unwrap_or(0);
            sender.observe(e, &std::sync::Arc::new(map.clone()), e.plan, now);
            // Dispatch between successive publications.
            sender.dispatch(now + 2_000_000_000, &mut |w| {
                sent.push(w.message);
                Outcome::Sent
            });
        }
    };
    observe(&events, &mut sender);
    assert_eq!(sender.status(port, u64::MAX), Status::Running, "the receiver runs before the adoption");
    let before = events.len();
    for _ in 0..8 {
        fill(&mut audio, 64);
        control.service(&mut make);
        let more = drained(&mut consumer);
        observe(&more, &mut sender);
        events.extend(more);
    }
    let new = audio.plans.engine().active().generation;
    let a = audio.plans.engine().latency as u64;
    assert!(new > old && a > 0, "the latent plan was adopted with A > 0");
    let adopted: Vec<_> = events[before..].iter().filter(|e| e.plan == new).collect();
    let settled: Vec<_> = adopted.iter().filter(|e| e.settled).collect();
    assert_eq!(settled.len(), 1, "one settled record carries the new plan: {events:?}");
    assert_eq!((settled[0].kind, settled[0].compensation), (AppliedKind::Basis, a));
    assert!(!adopted[0].settled && adopted[0].kind == AppliedKind::Basis, "the adoption itself is published, unsettled: {events:?}");
    assert_eq!(adopted.iter().filter(|e| !e.settled).count(), 1, "exactly one unsettled record, no duplicate: {events:?}");
    assert!(
        events.iter().all(|e| !e.settled || e.plan != new || e.compensation == a),
        "no settled record pairs the new plan with another A: {events:?}"
    );
    assert!(events.iter().all(|e| e.plan != old || e.compensation == 0), "nor the old plan with the new A: {events:?}");
    assert_eq!(sender.counts(port).faults, 1, "one compensation change while sending: one fault");
    control.retire(audio.plans, audio.actions);
}
