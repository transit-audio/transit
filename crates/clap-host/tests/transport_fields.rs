//! ADR 0073 Part 3.1 (the maintainer: "Leave the plugin transport unchanged.") through the CLAP
//! host and a real plug-in: the fixture generator ("Fixture Notes") reporting a latency `L` of
//! 2,112 samples is handed, call by call, the transports the mixer hands a latent instrument (the
//! render position of each call: `click_alignment.rs`, `a_latent_instrument_is_handed_the_render_position`),
//! and its own log reads what arrived in `clap_event_transport`: `song_pos_seconds` is that position
//! and `song_pos_beats` its quarter notes, in CLAP's fixed point (2^31 per unit), never moved by `L`. Starts from 0 and 48,000; blocks of 32,
//! 128 and 512; a loop whose last call is cut short and that wraps; a running Locate. The
//! transport-driven half: a note the fixture writes where the transport it is handed holds a
//! timeline position (`TAT`) comes out in the call holding that position, at its offset (once); the
//! note-driven half: an input note is echoed at its own offset whatever the transport.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::event::{Message, NoteId, PluginEvent};
use transit_dsp::{Plugin, Transport};

mod common;

/// The latency the fixture reports.
const L: u32 = 2_112;

fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn generator(max_block: usize) -> Box<dyn Plugin> {
    let dir = common::notes_fixture_dir();
    let id = transit_clap_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Notes").unwrap().id;
    let mut p = transit_clap_host::create(&id).unwrap();
    p.collect_note_output(true);
    p.prepare(48_000.0, max_block, 2);
    p
}

fn cmd(p: &mut Box<dyn Plugin>, text: &str) {
    assert!(p.load_state(text.as_bytes()), "{text}");
}

fn log(p: &mut Box<dyn Plugin>) -> Vec<String> {
    String::from_utf8(p.save_state().unwrap()).unwrap().lines().map(str::to_string).collect()
}

/// The note outputs since the last read: (offset, key).
fn outputs(p: &mut Box<dyn Plugin>) -> Vec<(u32, i16)> {
    let mut v = Vec::new();
    p.take_note_output(&mut |e| {
        v.push((e.offset, e.key));
        true
    });
    v
}

/// The transport at timeline sample `pos`: 120 BPM, 4/4, 48 kHz, playing.
fn transport(pos: i64) -> Transport {
    let quarters = pos as f64 / 24_000.0;
    let bar = (quarters / 4.0).floor();
    Transport {
        playing: true,
        recording: false,
        tempo: 120.0,
        numerator: 4,
        denominator: 4,
        samples: pos,
        seconds: pos as f64 / 48_000.0,
        quarters,
        bar_start: bar * 4.0,
        bar: bar as i64,
    }
}

/// The calls the mixer makes in `a_latent_instrument_is_handed_the_render_position`: a loop
/// `[start, start + 3,017)` whose last call is cut at its end and which wraps to its start, with a
/// running Locate to `start + 1,234` before the fourth call: (position, frames).
fn calls(block: usize, start: i64) -> Vec<(i64, usize)> {
    let (lo, hi) = (start, start + 3_017);
    let mut pos = lo;
    let mut out = Vec::new();
    for i in 0..(3 * 3_017 / block + 3) {
        if i == 3 {
            pos = lo + 1_234;
        }
        let n = (block as i64).min(hi - pos) as usize;
        out.push((pos, n));
        pos += n as i64;
        if pos == hi {
            pos = lo;
        }
    }
    out
}

/// CLAP's fixed point: 2^31 per second or beat.
const FIXED: f64 = 2_147_483_648.0;

/// The fields CLAP carries for `pos`: (song_pos_seconds, song_pos_beats).
fn fixed(pos: i64) -> (i64, i64) {
    let t = transport(pos);
    ((t.seconds * FIXED).round() as i64, (t.quarters * FIXED).round() as i64)
}

/// The `process` lines of the fixture's log: (frames, song_pos_seconds, song_pos_beats).
fn processed(log: &[String]) -> Vec<(usize, i64, i64)> {
    log.iter()
        .filter(|l| l.starts_with("process "))
        .map(|l| {
            let field = |k: &str| l.split_whitespace().find_map(|w| w.strip_prefix(k)).unwrap().to_string();
            (field("n=").parse().unwrap(), field("secs=").parse().unwrap(), field("beats=").parse().unwrap())
        })
        .collect()
}

#[test]
fn a_latent_clap_plug_in_reads_the_render_position_in_its_transport_event() {
    let _serial = serial();
    let mut wrong = Vec::new();
    for block in [32usize, 128, 512] {
        for start in [0i64, 48_000] {
            let mut p = generator(block);
            cmd(&mut p, &format!("LATENCY {L}"));
            transit_clap_host::service_requests();
            assert_eq!(p.latency(), L as usize, "the fixture is latent");
            // A note written where the transport holds `start + 1,500`; an input note echoed.
            let at = start + 1_500;
            // FRESH, not CLEAR: it keeps the activation's rate, which the timeline script reads.
            cmd(&mut p, &format!("FRESH;TAT {at} on 0 0 84 1 0.5;ECHO 12"));
            log(&mut p);
            let mut io = vec![vec![0.0f32; block]; 2];
            let mut written = None;
            let mut echoed = Vec::new();
            let want = calls(block, start);
            for (k, &(pos, n)) in want.iter().enumerate() {
                p.set_transport(&transport(pos));
                if k == 1 {
                    assert!(p.event(
                        5,
                        &PluginEvent {
                            channel: 0,
                            note_id: PluginEvent::NO_ID,
                            message: Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }
                        }
                    ));
                }
                p.process(&mut io, n);
                for (offset, key) in outputs(&mut p) {
                    match key {
                        84 if written.is_none() => written = Some((pos + i64::from(offset), k)),
                        84 => {}
                        _ => echoed.push((k, offset, key)),
                    }
                }
            }
            let rec = log(&mut p);
            let got = processed(&rec);
            let expected: Vec<(usize, i64, i64)> = want.iter().map(|&(pos, n)| (n, fixed(pos).0, fixed(pos).1)).collect();
            if got != expected {
                let first = got.iter().zip(&expected).position(|(a, b)| a != b);
                wrong.push(format!(
                    "block {block} start {start}: first difference at call {first:?}: {:?} against {:?}",
                    first.map(|i| got[i]),
                    first.map(|i| expected[i])
                ));
            }
            let holder = want.iter().position(|&(pos, n)| pos <= at && at < pos + n as i64).unwrap();
            if written.map(|w| w.0) != Some(at) || written.map(|w| w.1) != Some(holder) {
                let wrote: Vec<&String> = rec.iter().filter(|l| l.starts_with("wrote")).collect();
                wrong.push(format!(
                    "block {block} start {start}: the transport-driven note at {written:?}, want {at} in call {holder} (the fixture: {wrote:?})"
                ));
            }
            if echoed != [(1, 5, 72)] {
                wrong.push(format!("block {block} start {start}: the echoed input note {echoed:?}, want call 1 offset 5"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
