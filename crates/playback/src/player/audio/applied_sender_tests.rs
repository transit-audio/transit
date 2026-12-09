//! The callback's applied records through the real transport sender (ADR 0043 section 5; slice 1,
//! installment 1d part 3, the remaining integrated cases): the presentation mapping going from
//! valid to invalid while the receiver runs, a nonconstant session tempo map, a converted device
//! rate with its one rounding to the device frame, and a natural end before a prepared sixteenth.
//! Every record comes from the real callback (`fill`), every time is injected, and nothing opens a
//! device: the sender's sends are collected by the test.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::tests::{drained, fill};
use super::*;
use crate::player::MidiGuardUpdate;
use crate::player::audio::{Audio, Command};
use crate::player::midi_out::sync::{Message, Outcome, PortConfig, Sender, Status, Wire};
use transit_model::Session;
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

/// Observe `events` with `map` at `now`, then dispatch everything due by `until`.
fn feed(sender: &mut Sender, map: &TempoMap, events: &[AppliedEvent], now: u64, until: u64) -> Vec<Wire> {
    for e in events {
        sender.observe(e, &std::sync::Arc::new(map.clone()), e.plan, now);
    }
    let mut sent = Vec::new();
    sender.dispatch(until, &mut |w| {
        sent.push(*w);
        Outcome::Sent
    });
    sent
}

fn messages(wires: &[Wire]) -> Vec<(Message, u64)> {
    wires.iter().map(|w| (w.message, w.deadline_ns)).collect()
}

/// A Player on `session` with the device at `device_rate`, publishing, its clock valid.
fn player_on(device_rate: u32, session: Session) -> (crate::player::Control<Command, crate::player::audio::ActionResult>, Audio, Consumer) {
    let (control, mut audio, _shared) = super::super::tests::fixture_session(device_rate, Arc::new(session));
    let (publisher, consumer) = channel(1);
    audio.set_applied(publisher);
    super::super::tests::recording_clock(&mut audio, device_rate);
    fill(&mut audio, 64);
    let mut control = control;
    control.service(&mut super::super::tests::make);
    (control, audio, consumer)
}

/// Fill until a record of `kind` is published (at most `blocks` blocks), returning every record.
fn until_kind(audio: &mut Audio, consumer: &mut Consumer, kind: AppliedKind, blocks: usize) -> Vec<AppliedEvent> {
    let mut out = Vec::new();
    for _ in 0..blocks {
        fill(audio, 64);
        out.extend(drained(consumer));
        if out.iter().any(|e| e.kind == kind) {
            return out;
        }
    }
    panic!("no {kind:?} record within {blocks} blocks: {out:?}");
}

/// Valid to invalid: the receiver runs from a presented start; the device clock map is lost (a
/// Basis without presentation: nothing changes on the wire, no fault); a playing Locate while it is
/// invalid sends only its Stop, at once, and holds the recovery (no presentation: timing would be
/// approximate); the map coming back replans the recovery from the Locate's anchor, never with an
/// invented deadline.
#[test]
fn a_presentation_lost_while_running_holds_the_locates_recovery_until_it_is_valid_again() {
    let (mut control, mut audio, mut consumer) = player_on(48_000, Session::default());
    let map = TempoMap::default();
    let mut sender = sender_for(&consumer);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let start = until_kind(&mut audio, &mut consumer, AppliedKind::Start, 4);
    let start_host = start.iter().find(|e| e.kind == AppliedKind::Start).and_then(|e| e.host_ns).expect("presented");
    let early = start_host - 1_000_000_000;
    assert_eq!(messages(&feed(&mut sender, &map, &start, early, start_host)), [(Message::Start, start_host - LEAD)]);

    audio.transport.clock_map = None;
    fill(&mut audio, 64);
    let invalid = drained(&mut consumer);
    assert_eq!(invalid.iter().map(|e| (e.kind, e.host_ns.is_some())).collect::<Vec<_>>(), [(AppliedKind::Basis, false)], "{invalid:?}");
    assert!(feed(&mut sender, &map, &invalid, start_host, start_host).is_empty(), "nothing on the wire for the lost mapping alone");
    assert_eq!(sender.status(0, start_host), Status::Running);

    control.send_action(Command::Locate(48_000), true).unwrap();
    let located = until_kind(&mut audio, &mut consumer, AppliedKind::Locate, 4);
    let locate = *located.iter().find(|e| e.kind == AppliedKind::Locate).unwrap();
    assert!(locate.host_ns.is_none(), "applied while the mapping is invalid");
    assert!(located.iter().all(|e| e.host_ns.is_none()), "{located:?}");
    let now = start_host + 1_000_000_000;
    assert_eq!(messages(&feed(&mut sender, &map, &located, now, u64::MAX)), [(Message::Stop, now)], "only the Stop, at once");
    assert_eq!(sender.status(0, now), Status::NoPresentation, "the recovery waits for a valid mapping");
    assert!(sender.scheduled().is_empty());

    super::super::tests::recording_clock(&mut audio, 48_000);
    let valid = until_kind(&mut audio, &mut consumer, AppliedKind::Basis, 4);
    let basis = *valid.iter().find(|e| e.kind == AppliedKind::Basis).unwrap();
    assert!(basis.host_ns.is_some(), "{valid:?}");
    feed(&mut sender, &map, &valid, now, now);
    let scheduled = sender.scheduled();
    assert!(
        matches!(scheduled.as_slice(), [spp, cont] if matches!(spp.message, Message::SongPosition(n) if n >= 8) && cont.message == Message::Continue && spp.deadline_ns == cont.deadline_ns),
        "SPP then Continue at one prepared sixteenth: {scheduled:?}"
    );
    assert!(scheduled.iter().all(|w| w.deadline_ns >= now), "never before the kept Stop");
    control.retire(audio.plans, audio.actions);
}

/// A nonconstant session tempo map: 120 BPM in bar 1, 60 BPM from bar 2. A start at sixteenth 20
/// (four sixteenths into bar 2, sample 144 000) sends SPP 20, not the constant map's 24, a
/// preparation lead at 60 BPM before it (one tick period there: 41 666 667 ns).
#[test]
fn a_start_under_a_nonconstant_tempo_map_uses_that_maps_sixteenth_and_lead() {
    let mut session = Session::default();
    session.tempo.set_tempo(3_840, 60.0).unwrap();
    let map = session.tempo.clone();
    let rate = session.sample_rate;
    let from = map.tick_to_samples(20 * 240, rate);
    assert_eq!(from, 144_000, "bar 2 at sample 96 000, then 12 000 samples a sixteenth");
    let (mut control, mut audio, mut consumer) = player_on(48_000, session);
    let mut sender = sender_for(&consumer);
    control.send_action(Command::Play { from, end: None, looped: None }, true).unwrap();
    let start = until_kind(&mut audio, &mut consumer, AppliedKind::Start, 4);
    let at = start.iter().find(|e| e.kind == AppliedKind::Start).and_then(|e| e.host_ns).unwrap();
    let wires = feed(&mut sender, &map, &start, at - 1_000_000_000, at);
    let lead = 41_666_667;
    assert_eq!(messages(&wires), [(Message::SongPosition(20), at - lead), (Message::Continue, at - lead)]);
    control.retire(audio.plans, audio.actions);
}

/// A converted device rate (session 48 kHz, device 44.1 kHz): a playing Locate to sixteenth 8 keeps
/// its Stop at the jump and prepares the next sixteenth whose lead fits after it. Its deadline is
/// the record's presentation plus the session span converted to device frames and rounded up once
/// to a whole frame (6000 session samples are 5512.5 device frames: 5513), never a sum of rounded
/// steps, timed through the fitted device clock map's host time per frame that the record carries
/// (ADR 0043 section 1; the fixture's fit is a few parts per billion off the nominal rate); the
/// record's position may carry the converter's fraction, which shifts that span.
#[test]
fn a_playing_locate_at_a_converted_rate_rounds_once_to_the_device_frame() {
    let (mut control, mut audio, mut consumer) = player_on(44_100, Session::default());
    let map = TempoMap::default();
    let mut sender = sender_for(&consumer);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let start = until_kind(&mut audio, &mut consumer, AppliedKind::Start, 4);
    let first = start.iter().find(|e| e.kind == AppliedKind::Start).unwrap();
    assert_eq!((first.sample_rate, first.device_rate), (48_000, 44_100));
    let start_host = first.host_ns.unwrap();
    assert_eq!(feed(&mut sender, &map, &start, start_host - 1_000_000_000, start_host).len(), 1);
    // The converter has run on: the Locate's own presentation, from a fresh fit.
    super::super::tests::recording_clock(&mut audio, 44_100);
    control.send_action(Command::Locate(48_000), true).unwrap();
    let located = until_kind(&mut audio, &mut consumer, AppliedKind::Locate, 4);
    let locate = *located.iter().find(|e| e.kind == AppliedKind::Locate).unwrap();
    let host = locate.host_ns.unwrap();
    let fs = locate.frame_fs;
    assert!(fs.abs_diff(22_675_736_961) < 100_000, "the fitted map's time per frame at 44.1 kHz: {fs} fs");
    feed(&mut sender, &map, &located, start_host, start_host);
    let origin = locate.position.sample as f64
        + if locate.position.denominator == 0 { 0.0 } else { locate.position.fraction as f64 / locate.position.denominator as f64 };
    // The first sixteenth at or after the Locate whose lead fits after the Stop at `host`.
    let n = (9u16..20).find(|&n| {
        let frames = ((f64::from(n) * 6_000.0 - origin) * 44_100.0 / 48_000.0).ceil() as u64;
        host + (frames * fs).div_ceil(1_000_000) - LEAD >= host
    });
    let n = n.unwrap();
    let frames = ((f64::from(n) * 6_000.0 - origin) * 44_100.0 / 48_000.0).ceil() as u64;
    let at = host + (frames * fs).div_ceil(1_000_000) - LEAD;
    let scheduled: Vec<_> = sender.scheduled().iter().map(|w| (w.message, w.deadline_ns)).collect();
    assert_eq!(scheduled, [(Message::Stop, host), (Message::SongPosition(n), at), (Message::Continue, at)], "origin {origin}");
    control.retire(audio.plans, audio.actions);
}

/// A natural end during preparation: playback starts off a sixteenth (sample 48 100), so the
/// receiver waits for sixteenth 9 (sample 54 000); the end at 51 000 comes first. The End record
/// cancels the prepared SPP and Continue, and the receiver, never started, is sent nothing at all.
#[test]
fn a_natural_end_before_the_prepared_sixteenth_cancels_it_and_sends_nothing() {
    let (mut control, mut audio, mut consumer) = player_on(48_000, Session::default());
    let map = TempoMap::default();
    let mut sender = sender_for(&consumer);
    control.send_action(Command::Play { from: 48_100, end: Some(51_000), looped: None }, true).unwrap();
    let start = until_kind(&mut audio, &mut consumer, AppliedKind::Start, 4);
    let start_host = start.iter().find(|e| e.kind == AppliedKind::Start).and_then(|e| e.host_ns).unwrap();
    let now = start_host - 1_000_000_000;
    assert!(feed(&mut sender, &map, &start, now, now).is_empty());
    assert_eq!(sender.status(0, now), Status::WaitingForSixteenth);
    let prepared: Vec<_> = sender.scheduled().iter().map(|w| w.message).collect();
    assert_eq!(prepared, [Message::SongPosition(9), Message::Continue]);
    let ended = until_kind(&mut audio, &mut consumer, AppliedKind::End, 80);
    assert!(feed(&mut sender, &map, &ended, now, u64::MAX).is_empty(), "nothing: the end came before the prepared sixteenth");
    assert!(sender.scheduled().is_empty());
    assert_eq!(sender.status(0, now), Status::Stopped);
    control.retire(audio.plans, audio.actions);
}
