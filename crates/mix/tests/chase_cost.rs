//! The cost of the external controller chase (ADR 0071 C2) on the audio thread. The chase reads at
//! most [`CHASE_SCAN_PER_BLOCK`] a block (controller events, clips and tracks, a track scan's setup
//! counted as [`SCAN_COST`]) and continues in the following blocks from where it stopped; its start
//! and every block allocate and free nothing. Worst case: 64 tracks, each on its own port (the
//! chase's port limit), each with a dense clip of controller writes before the jump.
//!
//! The binary installs `transit_rt::testing::CountingAlloc` and counts the test thread only. The
//! wall times printed are measured, not asserted (a loaded workstation; release figures are in the
//! record).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_midi::{CtrlEvent, CtrlKind, Sequence};
use transit_mix::{CHASE_PORTS, CHASE_SCAN_PER_BLOCK, ExternalChase, ExternalOwnership, Jump, Restore, SCAN_COST, chase_scanned_events};
use transit_model::{ChannelFormat, Clip, MidiOutChannel, MidiOutPort, MidiOutput, Session, TrackId, TrackKind};
use transit_rt::testing::{AllocStats, CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

/// Controller numbers written on every track: ten plain values (no bank pair, pedal or parameter
/// number), so every port restores ten messages.
const NUMBERS: [u8; 10] = [1, 2, 4, 7, 10, 11, 71, 74, 91, 93];
const BLOCK: usize = 128;
/// The jump lands after every write.
const AT: i64 = 480_000;
/// The 64-port worst case restores within this many blocks (its reading: each port's landing
/// writes, then its values, about 128,000 event reads, over the per-block budget).
const WORST_BLOCKS: usize = 12;

/// `ports` ports, `tracks_per_port` tracks on each, each track with `writes` writes of each of
/// [`NUMBERS`] before [`AT`].
fn session(ports: usize, tracks_per_port: usize, writes: usize) -> Session {
    let mut s = Session::default();
    for i in 0..ports {
        for _ in 0..tracks_per_port {
            let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            let mut ctrls = Vec::with_capacity(NUMBERS.len() * writes);
            for w in 0..writes {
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
    }
    s
}

/// What a chase of `s` from [`AT`] did, block by block.
struct Run {
    /// Event reads per block.
    reads: Vec<u64>,
    /// Messages pushed: (block, track, bytes).
    pushed: Vec<(usize, TrackId, [u8; 3])>,
    longest_ms: f64,
    allocs: AllocStats,
}

fn run(s: &Session) -> Run {
    let mut chase = ExternalChase::new();
    let mut own = ExternalOwnership::none();
    let mut reads = Vec::with_capacity(256);
    let mut pushed = Vec::with_capacity(4096);
    let mut longest = std::time::Duration::ZERO;
    let ((), allocs) = measure(|| {
        chase.start(s, Jump::Locate, AT);
        let mut pos = AT;
        while chase.pending() {
            let block = reads.len();
            let before = chase_scanned_events();
            let one = std::time::Instant::now();
            chase.block(s, &mut own, pos, BLOCK, |t, _, r| {
                if let Restore::Message(m) = r {
                    pushed.push((block, t.id, m.bytes));
                }
                true
            });
            longest = longest.max(one.elapsed());
            reads.push(chase_scanned_events() - before);
            pos += BLOCK as i64;
            assert!(reads.len() < 256, "the chase ends");
        }
    });
    Run { reads, pushed, longest_ms: longest.as_secs_f64() * 1e3, allocs }
}

/// The 64-port worst case: no block reads more than the budget, the restoration completes within
/// [`WORST_BLOCKS`], every port restores its ten values once with the value in force, and nothing
/// allocates. Control: with the budget removed (`CHASE_SCAN_PER_BLOCK` = `usize::MAX`) the landing
/// block reads every event of the session and the per-block assertion fails.
#[test]
fn the_chase_of_64_dense_ports_reads_at_most_its_budget_a_block_and_allocates_nothing() {
    let s = session(CHASE_PORTS, 1, 100);
    let r = run(&s);
    assert_eq!(r.allocs, AllocStats::default(), "the chase's start and blocks allocate nothing: {:?}", r.allocs);
    let worst = r.reads.iter().copied().max().unwrap_or(0);
    println!(
        "64 ports x {} events: {} blocks of {BLOCK} frames, reads per block at most {worst} (budget {CHASE_SCAN_PER_BLOCK}), longest block {:.3} ms (not asserted)",
        NUMBERS.len() * 100,
        r.reads.len(),
        r.longest_ms
    );
    assert!(worst <= CHASE_SCAN_PER_BLOCK as u64, "no block reads more than the budget: {:?}", r.reads);
    assert!(r.reads.len() <= WORST_BLOCKS, "restored within {WORST_BLOCKS} blocks: {}", r.reads.len());
    assert_eq!(r.pushed.len(), CHASE_PORTS * NUMBERS.len(), "each port restores its ten values once");
    let mut sorted = NUMBERS.to_vec();
    sorted.sort_unstable();
    for t in &s.tracks {
        let mine: Vec<[u8; 3]> = r.pushed.iter().filter(|(_, id, _)| *id == t.id).map(|&(_, _, b)| b).collect();
        let numbers: Vec<u8> = mine.iter().map(|b| b[1]).collect();
        assert_eq!(numbers, sorted, "track {:?}: its ten values in the chase's order", t.id);
        for b in &mine {
            // The last write of each number is w = 99.
            let k = NUMBERS.iter().position(|&n| n == b[1]).unwrap();
            assert_eq!(usize::from(b[2]), (99 + k) % 128, "track {:?}: the value in force", t.id);
        }
    }
}

/// A small session (4 ports, 50 writes of ten numbers on each: 2,000 writes) restores in one block,
/// as before the budget.
#[test]
fn a_small_session_restores_in_one_block() {
    let s = session(4, 1, 50);
    let r = run(&s);
    assert_eq!(r.reads.len(), 1, "one block: {:?}", r.reads);
    assert_eq!(r.pushed.len(), 4 * NUMBERS.len());
}

/// Calibration, printed only: the longest block of three shapes at the budget (dense events on one
/// track a port; many tracks of few events, where track visits and scan setups dominate; one track
/// of many events).
#[test]
fn the_longest_block_of_each_shape_is_printed() {
    for (name, ports, per_port, writes) in [
        ("64 ports x 1,000 events", 64, 1, 100),
        ("64 ports x 8 tracks x 10 events", 64, 8, 1),
        ("1 port x 64,000 events", 1, 1, 6_400),
        ("1 port x 512 tracks x 10 events", 1, 512, 1),
    ] {
        let s = session(ports, per_port, writes);
        let r = run(&s);
        let worst = r.reads.iter().copied().max().unwrap_or(0);
        println!("{name}: {} blocks, reads per block at most {worst}, longest block {:.3} ms (scan cost {SCAN_COST})", r.reads.len(), r.longest_ms);
        assert!(worst <= CHASE_SCAN_PER_BLOCK as u64);
    }
}
