//! A punch's press lead while following a master at a tempo other than the session's (rig builds).
//! The latch is the followed position (S7 B1); the press lead is placed back from the latch
//! through the transport history the latch stages. While following, that history's unit-rate
//! timeline runs from the followed start at one session sample per frame, so its positions are
//! elapsed time, not the followed position: unadjusted, the lead lands seconds away from the latch.
//! The accepted limit (B5): the lead's LENGTH is staged at unit rate, off by the lead times (rate -
//! 1), 25 ms for a 100 ms lead at 150 against 120; its end is adjacent to the latch, exactly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use super::*;
use crate::record::start;
use crate::timeline_map::press::lead_pieces;
use transit_model::Session;

/// A steady master at `bpm`: Clocks from `BASE`, the Start 1 ms before the Clock half a second in,
/// running for `seconds`.
fn steady(bpm: f64, seconds: f64) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        if !started && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

/// A 100 ms press lead (4,800 frames at 48 kHz) of a punch pressed about eight seconds after the
/// master's Start, following `bpm` against the 120 BPM session: the lead's pieces end exactly at the
/// latch (adjacent), and the lead starts no further back than its length at the followed rate plus
/// the accepted 25 ms (the limit is on its length only).
fn lead_at(bpm: f64) {
    const LEAD: u64 = 4_800;
    const BOUND: i64 = 1_200;
    let script = steady(bpm, 12.0);
    let mut s = Session::default();
    s.edit.click = false;
    let mut run = Run::with_session(Presentation::Map, s);
    let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
    run.audio.transport.record_start = publisher;
    while run.presented_at(run.next_frame()) < BASE + 8_500_000_000 {
        run.block(&script, false);
    }
    assert!(run.audio.follow.active() && run.audio.transport.playing, "following plays");
    // The press: Main prepares the punch with it; the next blocks see it pending.
    let reader = start.prepare_pressed(start::Press { host_ns: run.presented_at(run.next_frame()), fallback: None }).unwrap();
    for _ in 0..3 {
        run.block(&script, false);
    }
    run.control.send_action(Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
    for _ in 0..2 {
        run.block(&script, false);
    }
    let start::Status::Started(point) = reader.status() else { panic!("the punch latched: {:?}", reader.status()) };
    let history = reader.press_history().expect("the latch carries the press's transport history");
    let pieces = lead_pieces(&history.segments, point.output_frame, point.position.sample, LEAD, 0);
    let first = pieces.pieces.first().map(|(at, _)| *at).unwrap();
    let end = pieces.pieces.last().map(|(at, len)| at + len).unwrap();
    let latch = point.position.sample;
    let longest = (LEAD as f64 * bpm / 120.0).round() as i64;
    eprintln!("{bpm} BPM: latch {latch}, lead pieces {:?} (end {end}, {} from the latch)", pieces.pieces, end - latch);
    assert_eq!(end, latch, "{bpm} BPM: the lead ends at {end}, {} samples from its latch {latch} (adjacent: at it)", end - latch);
    assert!(first >= latch - longest - BOUND && first < latch, "{bpm} BPM: the lead starts at {first}, latch {latch}");
}

#[test]
fn a_press_lead_while_following_another_tempo_ends_at_its_latch() {
    lead_at(150.0);
    lead_at(100.0);
}
