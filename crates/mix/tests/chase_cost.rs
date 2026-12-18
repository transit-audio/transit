//! The cost of the external controller chase (ADR 0071 C2) on the audio thread for a 64-track
//! session at its worst: 64 tracks, each on its own port (the chase's port limit), each with a
//! dense clip of controller writes before the jump. The chase's start and every block it takes
//! allocate and free nothing, and each controller event of the session is read a bounded number of
//! times per block the chase is pending (counted by the chase's test counter).
//!
//! The binary installs `transit_rt::testing::CountingAlloc` and counts the test thread only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_midi::{CtrlEvent, CtrlKind, Sequence};
use transit_mix::{CHASE_PER_BLOCK, CHASE_PORTS, ExternalChase, ExternalOwnership, Jump, chase_scanned_events};
use transit_model::{ChannelFormat, Clip, MidiOutChannel, MidiOutPort, MidiOutput, Session, TrackKind};
use transit_rt::testing::{AllocStats, CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

/// Controller numbers written on every track: ten plain values (no bank pair, pedal or parameter
/// number), so every port restores ten messages and 64 ports need more than two blocks' allowance.
const NUMBERS: [u8; 10] = [1, 2, 4, 7, 10, 11, 71, 74, 91, 93];
/// Writes of each number on each track, one tick apart in turn.
const WRITES: usize = 100;
const BLOCK: usize = 512;

fn session() -> Session {
    let mut s = Session::default();
    for i in 0..CHASE_PORTS {
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
        let mut ctrls = Vec::with_capacity(NUMBERS.len() * WRITES);
        for w in 0..WRITES {
            for (k, &n) in NUMBERS.iter().enumerate() {
                let tick = (w * NUMBERS.len() + k) as i64;
                ctrls.push(CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(n), value: ((w + k) % 128) as i32 });
            }
        }
        let cid = s.new_clip_id();
        let seq = Sequence { notes: Vec::new().into(), ctrls };
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(Clip::midi(cid, "dense", 0, 960_000, seq));
        let port = MidiOutPort { backend: "fake".into(), name: format!("Port {i}"), ordinal: 0, id: String::new() };
        track.midi_output = MidiOutput::External { port, channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
    }
    s
}

#[test]
fn the_chase_of_64_ports_allocates_nothing_and_reads_each_event_a_bounded_number_of_times() {
    let s = session();
    let events = (CHASE_PORTS * NUMBERS.len() * WRITES) as u64;
    // The jump lands after every write.
    let at = 480_000;
    let mut chase = ExternalChase::new();
    let mut own = ExternalOwnership::none();
    let scanned_before = chase_scanned_events();
    let mut blocks = 0usize;
    let mut pushed = 0usize;
    let started = std::time::Instant::now();
    let mut longest = std::time::Duration::ZERO;
    let ((), stats) = measure(|| {
        chase.start(&s, Jump::Locate, at);
        let mut pos = at;
        while chase.pending() {
            let one = std::time::Instant::now();
            chase.block(&s, &mut own, pos, BLOCK, |_, _, _| {
                pushed += 1;
                true
            });
            longest = longest.max(one.elapsed());
            blocks += 1;
            pos += BLOCK as i64;
            assert!(blocks < 64, "the chase ends");
        }
    });
    let elapsed = started.elapsed();
    assert_eq!(stats, AllocStats::default(), "the chase's start and blocks allocate nothing: {stats:?}");
    assert_eq!(pushed, CHASE_PORTS * NUMBERS.len(), "each port restores its ten values once");
    assert_eq!(blocks, (CHASE_PORTS * NUMBERS.len()).div_ceil(CHASE_PER_BLOCK), "within the allowance per block");
    let scanned = chase_scanned_events() - scanned_before;
    // Per block, every pending port reads its own tracks' events: each port's tracks are read once
    // to find the values in force and once for the banks at the programs.
    let per_event = scanned as f64 / events as f64;
    let per_event_block = per_event / blocks as f64;
    println!(
        "64 ports x {} events: {blocks} blocks, {scanned} event reads ({per_event:.2} per event, {per_event_block:.2} per event per block), {:.3} ms in all, the longest block {:.3} ms, on this machine (test profile; not asserted)",
        NUMBERS.len() * WRITES,
        elapsed.as_secs_f64() * 1e3,
        longest.as_secs_f64() * 1e3
    );
    assert!(per_event_block <= 2.0, "at most two reads of each event per block: {per_event_block:.2}");
}
