//! Where a captured MIDI event is placed while a clock is followed: what was heard and when the event
//! arrived are looked up by the frames that were rendered, so the ingress lookahead and the heard delay
//! are right at any tempo, across a change of it, and at a device rate other than the session's. The
//! callback plays a scripted master block by block; the truth is the position each block says it
//! rendered, kept here, and every stamp is compared with it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{Placed, Presentation};
use super::follow_tests::{Ev, Run, script_at};
use super::*;
use transit_mix::EngineEpoch;

/// The ingress lookahead, in output frames, and the heard delay, in session samples.
const LEAD: u32 = 128;
const DELAY: Samples = 2_400;
/// Samples per Clock tick of the session (120 BPM at 48 kHz).
const TICK: f64 = 1_000.0;

/// One event's stamps and where the truth is looked up: the session-rate positions, in frames rendered,
/// of its delivery and its arrival.
struct Event {
    delivered: f64,
    arrived: f64,
    /// Delivered at the next frame to be rendered.
    next: bool,
    placed: Placed,
    /// The rate (session samples per frame) when it was stamped.
    rate: f64,
}

struct Pass {
    events: Vec<Event>,
    /// Every block played: its first frame rendered since the start, its position and rate in session
    /// samples, one block a row.
    blocks: Vec<(i64, f64, f64)>,
    latch: (u64, Samples),
    device_rate: u32,
}

impl Pass {
    /// The session sample that was played at frame `rendered`.
    fn played(&self, rendered: f64) -> f64 {
        let n = self.blocks.partition_point(|b| b.0 as f64 <= rendered).max(1) - 1;
        let (from, at, rate) = self.blocks[n];
        at + rate * (rendered - from as f64)
    }

    /// The session sample an event stamped `frame` lies at.
    fn at(&self, frame: u64) -> f64 {
        self.latch.1 as f64 + (frame as f64 - self.latch.0 as f64) * 48_000.0 / f64::from(self.device_rate)
    }
}

/// Follows `script` from its Start; from a latch half a second in, stamps an event delivered at three
/// frames of every block about to be rendered.
fn pass(script: &[(u64, Ev)], device_rate: u32) -> Pass {
    let session = transit_model::Session::default();
    let mut s = session.clone();
    s.edit.click = false;
    let mut run = Run::with_device(Presentation::Map, s, device_rate);
    let (mut start, _publisher) = start::pair(EngineEpoch(1));
    let ticket = start.prepare().unwrap().ticket();
    let mut pass = Pass { events: Vec::new(), blocks: Vec::new(), latch: (0, 0), device_rate };
    // An output frame and its unit-rate position: every other one is on this line at the device's rate.
    let mut line = None;
    let last = script.last().unwrap().0;
    while run.presented_at(run.next_frame()) < last {
        run.block(script, false);
        if !run.audio.transport.playing {
            continue;
        }
        let (from, frame, q, v) = run.audio.follow.playhead_block().unwrap();
        pass.blocks.push((frame, q * TICK, v * TICK));
        let next = run.next_frame();
        let position = run.audio.transport.timeline.position().unwrap().sample;
        let (output0, position0) = *line.get_or_insert((next, position));
        let rendered = |output: u64| (position0 - from) as f64 + (output - output0) as f64 * 48_000.0 / f64::from(device_rate);
        if pass.blocks.len() < 100 {
            continue;
        }
        if pass.latch.0 == 0 {
            pass.latch = (next, pass.played(rendered(next)).round() as Samples);
        }
        let (latch, sample) = pass.latch;
        let t = &mut run.audio.transport;
        let was = (t.recording, t.pass);
        (t.recording, t.pass) = (true, Some(ticket));
        t.follow_pass = Some((ticket.sequence(), latch, sample));
        t.heard_delay = Some((ticket.sequence(), DELAY));
        let stamp = run.audio.follow_stamp().unwrap();
        for ahead in [0, 64, 127] {
            let output = next + ahead;
            if output < latch + u64::from(LEAD) {
                continue;
            }
            let place = || stamp.place((output, LEAD, false), &run.audio.follow, &session.tempo, session.sample_rate);
            let (placed, heap) = transit_rt::testing::measure(place);
            assert!(heap.is_zero(), "a stamp allocates nothing: {heap:?}");
            let (delivered, arrived) = (rendered(output), rendered(output - u64::from(LEAD)));
            pass.events.push(Event { delivered, arrived, next: ahead == 0, placed: placed.unwrap(), rate: v * TICK });
        }
        let t = &mut run.audio.transport;
        (t.recording, t.pass, t.follow_pass, t.heard_delay) = (was.0, was.1, None, None);
    }
    assert!(pass.events.len() > 600, "{} events", pass.events.len());
    pass
}

/// Every event's three positions against what was played there: where it was heard (its track's shift and
/// its tempo shift taken off), where it arrived, and, in the first frame of the block about to be
/// rendered, where it was delivered. At the session's rate within one sample: the latch and the stamp are
/// each rounded to a whole one. On a device at another rate the transport's position of a frame is a whole
/// sample too, at this test's origin, at the callback and at the event (half a sample each, times the
/// followed rate, 1.25 at most), and the stamp is a whole device frame: 2.5.
fn assert_placed(pass: &Pass, case: &str) {
    let mut worst = [0.0f64; 3];
    for e in &pass.events {
        let (at, lead) = (e.placed.frame, u64::from(e.placed.lead));
        let arrived = pass.at(at - lead);
        let offset = crate::player::device::latch_offset(at - lead, pass.latch.0, pass.device_rate, 48_000).unwrap();
        let heard = (pass.latch.1 + offset - DELAY - Samples::from(e.placed.tempo_shift)) as f64;
        let off = [heard - pass.played(e.arrived - DELAY as f64), arrived - pass.played(e.arrived), pass.at(at) - pass.played(e.delivered)];
        // The later frames of the block to come are read at the last one's rate.
        for (n, off) in off.iter().enumerate().filter(|(n, _)| *n < 2 || e.next) {
            worst[n] = worst[n].max(off.abs());
        }
    }
    eprintln!(
        "{case}: {} events; furthest off where heard {:.2}, arrived {:.2}, delivered {:.2} samples",
        pass.events.len(),
        worst[0],
        worst[1],
        worst[2]
    );
    let bound = if pass.device_rate == 48_000 { 1.0 } else { 2.5 };
    assert!(worst.iter().all(|w| *w <= bound), "{case}: {worst:?}");
}

/// A master at one tempo, equal to the session's 120 BPM or not, on a device at the session's rate and
/// not. Controls: a lead of 128 device frames whatever the tempo puts the arrival 32 samples late at 150;
/// no tempo shift puts what was heard 600 late.
#[test]
fn an_event_lies_where_it_was_heard_and_where_it_arrived_at_any_steady_tempo_and_device_rate() {
    for (bpm, device_rate) in [(120.0, 48_000), (150.0, 48_000), (75.0, 48_000), (150.0, 44_100), (90.0, 96_000)] {
        let (script, _) = script_at((bpm, 10), (bpm, 0), 0, false);
        assert_placed(&pass(&script, device_rate), &format!("{bpm} BPM, device at {device_rate} Hz"));
    }
}

/// The master's tempo changes from 120 to 150 BPM, and from 150 to 75, while events are played: an event
/// just after the change was heard and arrived before it, at the old rate, and lies there. Control:
/// carrying the position back from the delivery at the rate playback has now misplaces what was heard by
/// the delay times the change.
#[test]
fn an_event_whose_delay_spans_a_tempo_change_lies_where_it_was_heard() {
    for (a, b, device_rate) in [(120.0, 150.0, 48_000), (150.0, 75.0, 48_000), (120.0, 150.0, 44_100)] {
        let (script, _) = script_at((a, 8), (b, 8), 200_000, false);
        let pass = pass(&script, device_rate);
        let rate_at = |frame: f64| pass.blocks[pass.blocks.partition_point(|b| b.0 as f64 <= frame).max(1) - 1].2;
        let spans = pass.events.iter().filter(|e| (rate_at(e.arrived - DELAY as f64) - e.rate).abs() > 0.05).count();
        assert!(spans >= 3, "{spans} events whose delay spans the change");
        assert_placed(&pass, &format!("{a} to {b} BPM, device at {device_rate} Hz"));
    }
}

/// A Record held for the master's Start: what was heard as it latched is published by the block that start
/// renders, in the same callback, so every event taken live after the latch knows the delay. Control:
/// leaving it to the next block's render finds none.
#[test]
fn a_followed_start_knows_the_heard_delay_before_the_next_midi_is_taken() {
    for device_rate in [48_000, 44_100, 96_000] {
        let mut s = transit_model::Session::default();
        s.edit.click = false;
        let (script, _) = script_at((150.0, 2), (150.0, 0), 0, false);
        let mut run = Run::with_device(Presentation::Map, s, device_rate);
        let (mut start, publisher) = start::pair(EngineEpoch(1));
        run.audio.transport.record_start = publisher;
        let ticket = start.prepare().unwrap().ticket();
        while !run.audio.follow.active() {
            run.block(&script, false);
        }
        run.control.send_action(Command::Record { ticket, from: Some(0), end: None, looped: None, count_in: None }, true).unwrap();
        while run.audio.transport.follow_pass.is_none() {
            assert!(run.presented_at(run.next_frame()) < script.last().unwrap().0, "{device_rate} Hz: the pass latched");
            run.block(&script, false);
        }
        let published = run.audio.transport.heard_delay.map(|(pass, _)| pass);
        assert_eq!(published, Some(ticket.sequence()), "{device_rate} Hz: known at the end of the latching callback");
    }
}

/// At the session's own tempo nothing changed: the lead is the 128 frames it was and there is no tempo
/// shift, so every placement is the sample it was before the tempo was read.
#[test]
fn at_the_sessions_tempo_the_stamps_are_the_plain_lead_and_no_tempo_shift() {
    let (script, _) = script_at((120.0, 10), (120.0, 0), 0, false);
    let pass = pass(&script, 48_000);
    let other: Vec<_> = pass.events.iter().map(|e| (e.placed.lead, e.placed.tempo_shift)).filter(|p| *p != (LEAD, 0)).collect();
    assert!(other.is_empty(), "{} of {}: {:?}", other.len(), pass.events.len(), &other[..other.len().min(8)]);
}
