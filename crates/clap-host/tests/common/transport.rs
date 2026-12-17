//! What the "Fixture Notes" generator logs of the transport it was handed (#820): a generator
//! prepared for a given maximum block, its commands, its log, and the `process` lines of the log.
#![allow(dead_code)]

use transit_dsp::{Plugin, Transport};

/// "Fixture Notes", collecting its note output, prepared at 48 kHz for `max_block` frames a call.
pub fn generator(max_block: usize) -> Box<dyn Plugin> {
    let dir = super::notes_fixture_dir();
    let id = transit_clap_host::scan_paths(&[dir.to_path_buf()]).into_iter().find(|d| d.name == "Fixture Notes").unwrap().id;
    let mut p = transit_clap_host::create(&id).unwrap();
    p.collect_note_output(true);
    p.prepare(48_000.0, max_block, 2);
    p
}

/// Sends commands to the fixture (its state).
pub fn cmd(p: &mut Box<dyn Plugin>, text: &str) {
    assert!(p.load_state(text.as_bytes()), "{text}");
}

/// The fixture's log since the last read.
pub fn log(p: &mut Box<dyn Plugin>) -> Vec<String> {
    String::from_utf8(p.save_state().unwrap()).unwrap().lines().map(str::to_string).collect()
}

/// The transport at timeline sample `pos`: 120 BPM, 4/4, 48 kHz, playing.
pub fn transport(pos: i64) -> Transport {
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

/// CLAP's fixed point: 2^31 per second or beat.
pub const FIXED: f64 = 2_147_483_648.0;

/// The fields CLAP carries for `pos`: (song_pos_seconds, song_pos_beats).
pub fn fixed(pos: i64) -> (i64, i64) {
    let t = transport(pos);
    ((t.seconds * FIXED).round() as i64, (t.quarters * FIXED).round() as i64)
}

/// The `process` lines of the fixture's log: (frames, song_pos_seconds, song_pos_beats).
pub fn processed(log: &[String]) -> Vec<(usize, i64, i64)> {
    log.iter()
        .filter(|l| l.starts_with("process "))
        .map(|l| {
            let field = |k: &str| l.split_whitespace().find_map(|w| w.strip_prefix(k)).unwrap().to_string();
            (field("n=").parse().unwrap(), field("secs=").parse().unwrap(), field("beats=").parse().unwrap())
        })
        .collect()
}
