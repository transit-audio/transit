//! A real-time render's transport on the wire (ADR 0043 section 4 as amended 2026-12-05, section 5;
//! the slice-1 gate "render Stop, settlement and output order"), through the real callback with the
//! render tap armed and the real transport sender: the render's Play from its pre-roll recovers the
//! receiver at the first prepared sixteenth (Song Position, then Continue, at one deadline); the
//! render's Stop is no wire transition while it is only submitted, and once the callback applies
//! it the wire Stop goes out at that record's boundary, after the start sequence, with nothing
//! after it; a render canceled before its prepared sixteenth sends nothing at all. Every expected
//! deadline is written out from the record it is scheduled from. The Rendering phase's settlement
//! is the host's (`ui-studio` `render_settle_tests`): it follows the applied Stop and never waits
//! for, or produces, a wire message. Nothing opens a device.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::hold_tests::{Ctl, apply, observe, recovery_deadline, scheduled, sender_for};
use super::tests::{drained, fill, player};
use super::*;
use crate::action_lane;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Sender, Status, Wire};
use crate::realtime_render::RenderTap;

/// The render range's first sample and the pre-roll the Play starts at (as `RealtimeSpec` gives
/// them in the Player's render tests: 4800 and 960 frames).
const START: i64 = 4_800;
const PREROLL: i64 = 960;
/// One tick period at 120 BPM, rounded up: the preparation lead.
const LEAD: u64 = 20_833_334;

struct Render {
    control: Ctl,
    audio: Audio,
    consumer: Consumer,
    sender: Sender,
    /// The render Play's record and the time the sender observed it.
    play: AppliedEvent,
    now: u64,
    /// The start sequence's deadline.
    at: u64,
}

/// A render armed on the tap and its Play from the pre-roll applied by the callback: the sender
/// schedules Song Position 1 and Continue at the first sixteenth (6000) the lead leaves room for.
fn rendering() -> Render {
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    let mut sender = sender_for(&consumer);
    fill(&mut audio, 64);
    // Stopped, the callback publishes its device clock observation (installment 2b): the sender
    // takes it and sends nothing.
    let observed = drained(&mut consumer);
    assert_eq!(observed.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Span, false)], "{observed:?}");
    assert!(observe(&mut sender, &observed, 0, 0).is_empty());
    let tap = Arc::new(RenderTap::with_capacity(1 << 16));
    assert!(tap.arm(START, 9_600, 0, 2, &[]), "the render's capture is armed");
    audio.set_render_tap(Arc::clone(&tap));
    apply(&mut control, &mut audio, Command::Play { from: START - PREROLL, end: None, looped: None });
    let records = drained(&mut consumer);
    assert_eq!(
        records.iter().map(|e| (e.kind, e.playing, e.settled, e.position.sample)).collect::<Vec<_>>(),
        [(AppliedKind::Start, true, true, START - PREROLL)],
        "{records:?}"
    );
    let play = records[0];
    let now = play.host_ns.expect("a presented start") - 1_000_000_000;
    assert!(observe(&mut sender, &records, now, now).is_empty());
    let at = recovery_deadline(&play, play.compensation, 6_000, LEAD);
    assert_eq!(scheduled(&sender), [(Message::SongPosition(1), at), (Message::Continue, at)], "unaligned pre-roll: the next sixteenth");
    Render { control, audio, consumer, sender, play, now, at }
}

/// Dispatch everything due at `now`.
fn dispatch(sender: &mut Sender, now: u64) -> Vec<Wire> {
    let mut sent = Vec::new();
    sender.dispatch(now, &mut |w| {
        sent.push(*w);
        crate::player::midi_out::sync::Outcome::Sent
    });
    sent
}

fn wire(sent: &[Wire]) -> Vec<(Message, u64, bool)> {
    sent.iter().map(|w| (w.message, w.deadline_ns, w.late)).collect()
}

/// Render completion: the start sequence goes out at its deadline while the render plays; the
/// render's Stop, submitted and not yet applied, schedules nothing (a submitted Stop is not a wire
/// transition); applied, it queues the wire Stop at its record's boundary; the wire order is Song
/// Position, Continue, Stop, and nothing follows.
#[test]
fn a_renders_transport_reaches_the_wire_in_order_and_its_stop_at_the_applied_boundary() {
    let mut r = rendering();
    let mut sent = Vec::new();
    for _ in 0..120 {
        fill(&mut r.audio, 64);
        let more = drained(&mut r.consumer);
        assert!(observe(&mut r.sender, &more, r.now, r.now).is_empty(), "nothing due yet: {more:?}");
    }
    sent.extend(dispatch(&mut r.sender, r.at));
    assert_eq!(wire(&sent), [(Message::SongPosition(1), r.at, false), (Message::Continue, r.at, false)]);
    assert_eq!(r.sender.status(0, r.at), Status::Running);

    // The render's Stop, submitted: no record yet, nothing scheduled, the receiver still runs.
    r.control.stop().unwrap();
    assert!(drained(&mut r.consumer).is_empty());
    assert!(r.sender.scheduled().is_empty() && dispatch(&mut r.sender, u64::MAX - 1).is_empty(), "a submitted Stop sends nothing");
    assert_eq!(r.sender.status(0, r.at), Status::Running);

    // Applied by the callback: the wire Stop at that record's boundary.
    r.audio.service_actions(&mut action_lane::callback_scope());
    let stop = drained(&mut r.consumer);
    assert_eq!(stop.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Stop, false)], "{stop:?}");
    assert!(stop[0].position.sample > 6_000, "the render played past the recovery sixteenth");
    let boundary = recovery_deadline(&stop[0], stop[0].compensation, stop[0].position.sample, 0);
    assert!(observe(&mut r.sender, &stop, r.at, r.at).is_empty());
    assert_eq!(scheduled(&r.sender), [(Message::Stop, boundary)]);
    sent.extend(dispatch(&mut r.sender, boundary));
    assert_eq!(
        wire(&sent),
        [(Message::SongPosition(1), r.at, false), (Message::Continue, r.at, false), (Message::Stop, boundary, false)],
        "the render's wire order, from its Play's record and its Stop's record ({:?})",
        r.play
    );
    for _ in 0..8 {
        fill(&mut r.audio, 64);
        let more = drained(&mut r.consumer);
        assert!(more.is_empty() && observe(&mut r.sender, &more, boundary, u64::MAX - 1).is_empty(), "nothing after the Stop: {more:?}");
    }
    assert_eq!(r.sender.status(0, boundary), Status::Stopped);
    r.control.retire(r.audio.plans, r.audio.actions);
}

/// A render canceled before its prepared sixteenth: the canceled render's Stop, applied before the
/// start sequence's deadline, cancels that sequence; the receiver never ran, so no Stop is owed and
/// nothing reaches the wire, then or later.
#[test]
fn a_render_canceled_before_its_prepared_sixteenth_sends_nothing() {
    let mut r = rendering();
    fill(&mut r.audio, 64);
    let more = drained(&mut r.consumer);
    assert!(observe(&mut r.sender, &more, r.now, r.now).is_empty());
    r.control.stop().unwrap();
    r.audio.service_actions(&mut action_lane::callback_scope());
    let stop = drained(&mut r.consumer);
    assert_eq!(stop.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Stop, false)], "{stop:?}");
    assert!(observe(&mut r.sender, &stop, r.now, r.now).is_empty());
    assert!(r.sender.scheduled().is_empty(), "the start sequence is canceled: {:?}", scheduled(&r.sender));
    assert!(dispatch(&mut r.sender, u64::MAX - 1).is_empty(), "nothing, ever");
    assert_eq!(r.sender.status(0, r.at), Status::Stopped);
    r.control.retire(r.audio.plans, r.audio.actions);
}

/// A real-time render starting mid-bar on a Pattern port (ADR 0043 amendment 2026-12-09 (2), item 3,
/// "Real-time render"): the render's Play from its pre-roll is a start from stopped away from the
/// top, so the Start waits for the first bar line playback reaches (bar 2, sample 96 000), the port
/// showing the wait; the render ends before it, and its Stop cancels the Start: the device never
/// started, so nothing at all reaches the wire (the captured audio lacks it: the record's known cost).
#[test]
fn a_pattern_render_starting_mid_bar_waits_for_the_bar_line_and_its_stop_before_it_sends_nothing() {
    let (mut control, mut audio, _shared, consumer) = player(true);
    let mut consumer = consumer.unwrap();
    super::super::tests::recording_clock(&mut audio, 48_000);
    let mut sender = sender_for(&consumer);
    sender.configure(0, crate::player::midi_out::sync::PortConfig { transport: true, song_position: false, ..Default::default() });
    fill(&mut audio, 64);
    let observed = drained(&mut consumer);
    assert!(observe(&mut sender, &observed, 0, 0).is_empty());
    let tap = Arc::new(RenderTap::with_capacity(1 << 16));
    assert!(tap.arm(START, 9_600, 0, 2, &[]), "the render's capture is armed");
    audio.set_render_tap(Arc::clone(&tap));
    apply(&mut control, &mut audio, Command::Play { from: START - PREROLL, end: None, looped: None });
    let records = drained(&mut consumer);
    assert_eq!(records.iter().map(|e| (e.kind, e.position.sample)).collect::<Vec<_>>(), [(AppliedKind::Start, START - PREROLL)]);
    let play = records[0];
    let now = play.host_ns.expect("a presented start") - 1_000_000_000;
    assert!(observe(&mut sender, &records, now, now).is_empty());
    let at = recovery_deadline(&play, play.compensation, 96_000, LEAD);
    assert_eq!(scheduled(&sender), [(Message::Start, at)], "Start one lead before bar 2");
    assert_eq!(sender.status(0, now), Status::WaitingForBar);
    for _ in 0..120 {
        fill(&mut audio, 64);
        let more = drained(&mut consumer);
        assert!(observe(&mut sender, &more, now, now).is_empty(), "{more:?}");
    }
    control.stop().unwrap();
    audio.service_actions(&mut action_lane::callback_scope());
    let stop = drained(&mut consumer);
    assert_eq!(stop.iter().map(|e| (e.kind, e.playing)).collect::<Vec<_>>(), [(AppliedKind::Stop, false)], "{stop:?}");
    assert!(stop[0].position.sample < 96_000, "the render stopped before bar 2");
    assert!(observe(&mut sender, &stop, now, now).is_empty());
    assert!(sender.scheduled().is_empty(), "the Start is canceled: {:?}", scheduled(&sender));
    assert!(dispatch(&mut sender, u64::MAX - 1).is_empty(), "no Start and no Stop, ever");
    assert_eq!(sender.status(0, now), Status::Stopped);
    control.retire(audio.plans, audio.actions);
}
