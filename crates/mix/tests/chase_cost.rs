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

use transit_midi::Note;
use transit_midi::{CtrlEvent, CtrlKind, Sequence};
use transit_mix::{
    CHASE_PER_BLOCK, CHASE_PORTS, CHASE_SCAN_PER_BLOCK, ExternalChase, ExternalOwnership, HISTORY_LOOKS, Jump, PASSES_PER_UNIT, Restore, SCAN_COST,
    chase_history_clips, chase_passed_events, chase_scanned_events,
};
use transit_model::{ChannelFormat, Clip, ClipLoop, MidiOutChannel, MidiOutPort, MidiOutput, Session, TrackId, TrackKind};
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

/// Tracks that become heard while playing (#888), eight in each of the eight parts a block is played in,
/// every one on a port of its own: the parts read and send within the one block's allowance, nothing
/// allocates, and each port restores its values once.
#[test]
fn openings_in_every_part_of_a_block_share_its_budget_and_allocate_nothing() {
    const PARTS: usize = 8;
    let s = session(CHASE_PORTS, 1, 100);
    let mut chase = ExternalChase::new();
    let mut own = ExternalOwnership::none();
    let mut blocks: Vec<(u64, usize)> = Vec::with_capacity(256);
    let mut pushed = 0;
    let ((), allocs) = measure(|| {
        let mut pos = AT;
        while blocks.is_empty() || chase.pending() {
            let (before, sent) = (chase_scanned_events(), pushed);
            chase.next_block();
            for part in 0..PARTS {
                let at = pos + (part * BLOCK / PARTS) as i64;
                if blocks.is_empty() {
                    for (index, t) in (0u32..).zip(&s.tracks).skip(part * CHASE_PORTS / PARTS).take(CHASE_PORTS / PARTS) {
                        chase.start_heard(index, t, at);
                    }
                }
                chase.part(&s, &mut own, at, BLOCK / PARTS, |_, _, r| {
                    pushed += usize::from(matches!(r, Restore::Message(_)));
                    true
                });
            }
            blocks.push((chase_scanned_events() - before, pushed - sent));
            pos += BLOCK as i64;
            assert!(blocks.len() < 256, "the chase ends");
        }
    });
    assert_eq!(allocs, AllocStats::default(), "nothing allocates: {allocs:?}");
    assert!(blocks.iter().all(|b| b.0 <= CHASE_SCAN_PER_BLOCK as u64 && b.1 <= CHASE_PER_BLOCK), "{blocks:?}");
    assert_eq!(pushed, CHASE_PORTS * NUMBERS.len(), "each port restores its ten values once");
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

/// 25 samples a tick (48 kHz, 120 BPM, 960 PPQ).
const TICK: i64 = 25;
/// A 64-frame block at 48 kHz, in milliseconds.
const BLOCK_64_MS: f64 = 64.0 / 48.0;

fn external(track: &mut transit_model::Track, name: &str) {
    let port = MidiOutPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() };
    track.midi_output = MidiOutput::External { port, channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
}

/// One track on one port: a looped clip from 0 whose `future` controller writes all lie after [`AT`]
/// (a Play there passes every one of them).
fn looped_future(future: usize) -> Session {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let first = AT / TICK + 100;
    let ctrls =
        (0..future).map(|k| CtrlEvent { tick: first + (k / 8) as i64, channel: 0, kind: CtrlKind::Cc(74), value: (k % 128) as i32 }).collect();
    let length = (first + (future / 8) as i64 + 1_000) * TICK;
    let cid = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    let mut clip = Clip::midi(cid, "looped", 0, length, Sequence { notes: Vec::new().into(), ctrls });
    clip.looping = Some(ClipLoop { start: 0, end: length });
    track.playlist_mut().unwrap().clips.push(clip);
    external(track, "Synth");
    s
}

/// `ports` tracks, each on its own port, `clips` MIDI clips in all before [`AT`]: each holds one
/// note, and only each track's last clip a controller write (the history look's worst case).
fn many_clips(ports: usize, clips: usize) -> Session {
    let mut s = Session::default();
    for i in 0..ports {
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
        let mine = clips / ports + usize::from(i < clips % ports);
        let mut list = Vec::with_capacity(mine);
        for k in 0..mine {
            let ctrls = if k + 1 == mine { vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(74), value: 64 }] } else { Vec::new() };
            let notes = vec![Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 10 }];
            list.push(Clip::midi(s.new_clip_id(), "c", (k as i64) * 3_000, 3_000, Sequence { notes: notes.into(), ctrls }));
        }
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.extend(list);
        external(track, &format!("Port {i}"));
    }
    s
}

/// One jump's chase with the jump block's `start` timed with that block's reading: per block, the
/// wall time (the jump block includes `start`), the events read, the events passed by tick and the
/// clips looked at for history.
struct Jumped {
    ms: Vec<f64>,
    read: Vec<u64>,
    passed: Vec<u64>,
    looked: Vec<u64>,
    /// `start` alone, in the jump block.
    start_ms: f64,
    /// Messages pushed.
    pushed: usize,
}

fn jump(s: &Session, kind: Jump, frames: usize) -> Jumped {
    let mut chase = ExternalChase::new();
    let mut own = ExternalOwnership::none();
    let mut j = Jumped {
        ms: Vec::with_capacity(256),
        read: Vec::with_capacity(256),
        passed: Vec::with_capacity(256),
        looked: Vec::with_capacity(256),
        start_ms: 0.0,
        pushed: 0,
    };
    let mut pos = AT;
    let mut first = true;
    loop {
        let (r0, p0, h0) = (chase_scanned_events(), chase_passed_events(), chase_history_clips());
        let one = std::time::Instant::now();
        if first {
            chase.start(s, kind, AT);
            j.start_ms = one.elapsed().as_secs_f64() * 1e3;
        }
        if chase.pending() {
            chase.block(s, &mut own, pos, frames, |_, _, r| {
                j.pushed += usize::from(matches!(r, Restore::Message(_)));
                true
            });
        }
        j.ms.push(one.elapsed().as_secs_f64() * 1e3);
        j.read.push(chase_scanned_events() - r0);
        j.passed.push(chase_passed_events() - p0);
        j.looked.push(chase_history_clips() - h0);
        first = false;
        pos += frames as i64;
        if !chase.pending() {
            return j;
        }
        assert!(j.ms.len() < 256, "the chase ends");
    }
}

/// B3's measurement, printed only (wall clock is never asserted): the worst single block of a jump
/// INCLUDING `start`, the events passed by tick and the clips looked at for history, against a
/// 64-frame block at 48 kHz. Seven runs a shape; min and max of the worst block. For context, the
/// same block of playback's own walk of the looped clip (`external_midi_events`).
#[test]
fn the_jump_block_including_start_and_the_passes_is_printed() {
    let shapes: [(&str, Session); 4] = [
        ("looped clip, 9,000 future writes", looped_future(9_000)),
        ("looped clip, 90,000 future writes", looped_future(90_000)),
        ("looped clip, 900,000 future writes", looped_future(900_000)),
        ("64 ports, 2,000 MIDI clips", many_clips(CHASE_PORTS, 2_000)),
    ];
    for (name, s) in &shapes {
        let mut worst = Vec::with_capacity(7);
        let mut start = f64::MAX;
        let mut last = None;
        for _ in 0..7 {
            let j = jump(s, Jump::Start, 64);
            worst.push(j.ms.iter().copied().fold(0.0, f64::max));
            start = start.min(j.start_ms);
            last = Some(j);
        }
        let j = last.unwrap();
        let (lo, hi) = (worst.iter().copied().fold(f64::MAX, f64::min), worst.iter().copied().fold(0.0, f64::max));
        let max_of = |v: &[u64]| v.iter().copied().max().unwrap_or(0);
        println!(
            "B3 {name}: {} blocks; worst block (start included) {lo:.3} to {hi:.3} ms over 7 runs ({:.0}% to {:.0}% of a 64-frame block); per block at most: read {}, passed {}, history clips {}",
            j.ms.len(),
            100.0 * lo / BLOCK_64_MS,
            100.0 * hi / BLOCK_64_MS,
            max_of(&j.read),
            max_of(&j.passed),
            max_of(&j.looked)
        );
        println!("    start alone, min of 7: {start:.3} ms; jump block of the last run {:.3} ms", j.ms.first().copied().unwrap_or(0.0));
        if let Some(t) = s.tracks.first() {
            let mut best = f64::MAX;
            for _ in 0..7 {
                let one = std::time::Instant::now();
                transit_mix::external_midi_events(s, t, AT, 64, false, |_| {});
                best = best.min(one.elapsed().as_secs_f64() * 1e3);
            }
            println!("    context: playback's own walk of the first track at the same block, min of 7: {best:.3} ms");
        }
    }
}

/// B3, count-based (never wall clock): what a jump block does beyond its reads is charged to the
/// same budget. A looped clip of 900,000 writes after the position: the events passed by tick cost
/// one unit for [`PASSES_PER_UNIT`], so no block passes more than the budget allows and the reading
/// continues in the following blocks. 64 ports with 10,000 MIDI clips (only each track's last clip
/// writes a controller): the history look stops at [`HISTORY_LOOKS`] clips, the tracks it did not
/// finish count their channel as having history, and every port still restores its value. In each
/// block, reads + passes / [`PASSES_PER_UNIT`] + clips looked at stays within the budget. Control:
/// with the passes uncharged (or the looks unbounded) the jump block passes 1,800,000 events (looks
/// at 10,000 clips) and the per-block assertion fails.
#[test]
fn passing_future_writes_and_looking_for_history_are_charged_to_the_reading_budget() {
    let within = |j: &Jumped, name: &str| {
        for (b, ((&read, &passed), &looked)) in j.read.iter().zip(&j.passed).zip(&j.looked).enumerate() {
            let units = read + passed.div_ceil(u64::from(PASSES_PER_UNIT)) + looked;
            assert!(
                units <= CHASE_SCAN_PER_BLOCK as u64,
                "{name}, block {b}: {read} read + {passed} passed + {looked} clips looked at is {units} units, over the budget {CHASE_SCAN_PER_BLOCK}"
            );
        }
    };
    let s = looped_future(900_000);
    let j = jump(&s, Jump::Start, 64);
    within(&j, "900,000 future writes");
    let passed: u64 = j.passed.iter().sum();
    assert!(passed >= 900_000, "the value scan passes every future write: {passed}");
    assert!(j.read.len() > 1, "the passing continues over blocks: {:?}", j.passed);
    let s = many_clips(CHASE_PORTS, 10_000);
    let j = jump(&s, Jump::Start, 64);
    within(&j, "10,000 clips");
    assert!(j.looked.iter().copied().max().unwrap_or(0) <= HISTORY_LOOKS as u64, "the history look stops at its bound: {:?}", j.looked);
    assert_eq!(j.pushed, CHASE_PORTS, "every port restores its one value, looked at or not");
}
