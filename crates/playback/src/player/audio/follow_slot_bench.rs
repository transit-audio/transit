//! What the callback's follow slot costs: publishing and reading it, alone and against the other
//! side. A recorded wall-clock measurement, not a gate: nothing is asserted about any time.
//!
//! It reads the slot's private sequence, so it is a test that measures only when `TRANSIT_SLOT_BENCH`
//! is set, in an optimized build, where the slot is the shipped one (the test gate of
//! `follow_slot_gate` is not compiled in):
//! `cargo test --release -p transit-playback --lib follow_slot::bench -- --nocapture --test-threads=1`.
//!
//! Two kinds of figure, never mixed: SINGLE operations, each between two clock reads (the clock's own
//! step and cost are printed; on Windows the step is 100 ns, longer than most of these operations),
//! and the average of BATCHES. A high percentile of batch averages says nothing about the tail of one
//! operation.

use super::{ClockDomain, FollowSlot, FollowSnapshot, FollowWriter, MasterPosition, MasterTransport, TRIES, WORDS, decode};
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering, fence};
use std::time::Instant;

const ROUNDS: usize = 12;
const SINGLES: usize = 100_000;
const BATCHES: usize = 1_000;
const BATCH: usize = 256;

fn snapshot(n: u64) -> FollowSnapshot {
    FollowSnapshot {
        generation: 1,
        clock: ClockDomain { ticks: Some(n), newest_ns: Some(n), period_ns: Some(20e6) },
        transport: MasterTransport::Running,
        master: MasterPosition {
            origin: Some(0),
            start_seq: Some(1),
            continue_seq: None,
            anchor: Some(1),
            song_position: None,
            first_clock_ns: Some(1),
        },
    }
}

/// [`FollowSlot::read`]'s loop with a whole publication's sequence step put between the copy and the
/// second look, on this thread: every attempt copies the words and is rejected. A copy of the loop,
/// because the reader itself offers no such place; the injected store is part of what is timed.
fn read_changed(slot: &FollowSlot) -> Result<Option<FollowSnapshot>, ()> {
    for _ in 0..TRIES {
        let before = slot.seq.load(Ordering::Acquire);
        if before % 2 == 1 {
            std::hint::spin_loop();
            continue;
        }
        let words: [u64; WORDS] = std::array::from_fn(|i| slot.words.get(i).map_or(0, |w| w.load(Ordering::Relaxed)));
        fence(Ordering::Acquire);
        slot.seq.store(before.wrapping_add(2), Ordering::Release);
        if slot.seq.load(Ordering::Relaxed) == before {
            return Ok(decode(&words));
        }
        black_box(&words);
    }
    Err(())
}

#[derive(Default)]
struct Samples {
    single: Vec<u64>,
    batch: Vec<f64>,
    /// Reads that returned a value and reads that gave up.
    read: u64,
    missed: u64,
}

impl Samples {
    fn measure(&mut self, mut op: impl FnMut() -> bool) {
        // Warm-up, not recorded.
        for _ in 0..BATCH * 16 {
            black_box(op());
        }
        for _ in 0..SINGLES {
            let from = Instant::now();
            let ok = black_box(op());
            self.single.push(from.elapsed().as_nanos() as u64);
            if ok {
                self.read += 1;
            } else {
                self.missed += 1;
            }
        }
        for _ in 0..BATCHES {
            let from = Instant::now();
            for _ in 0..BATCH {
                black_box(op());
            }
            self.batch.push(from.elapsed().as_nanos() as f64 / BATCH as f64);
        }
    }

    fn print(&mut self, name: &str) {
        self.single.sort_unstable();
        self.batch.sort_by(f64::total_cmp);
        let (s, b) = (&self.single, &self.batch);
        let at = |n: usize, q: f64| ((n - 1) as f64 * q).round() as usize;
        println!(
            "{name:<34} single n={} median {} p99 {} p99.9 {} max {} | batches n={} of {BATCH}: median {:.1} p99 {:.1} max {:.1} | returned {} gave up {}",
            s.len(),
            s[at(s.len(), 0.5)],
            s[at(s.len(), 0.99)],
            s[at(s.len(), 0.999)],
            s[s.len() - 1],
            b.len(),
            b[at(b.len(), 0.5)],
            b[at(b.len(), 0.99)],
            b[b.len() - 1],
            self.read,
            self.missed,
        );
    }
}

/// Runs `measure` while another thread repeats `other` without a pause.
fn against(mut other: impl FnMut(u64) + Send, measure: impl FnOnce()) {
    let (running, done) = (AtomicBool::new(false), AtomicBool::new(false));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut n = 0;
            while !done.load(Ordering::Relaxed) {
                other(n);
                n += 1;
                running.store(true, Ordering::Release);
            }
        });
        while !running.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        measure();
        done.store(true, Ordering::Relaxed);
    });
}

const CASES: [&str; 8] = [
    "one read of the clock",
    "publish, no reader",
    "publish, a reader without pause",
    "read, no writer",
    "read, writer held (odd, 16 tries)",
    "read, overtaken (changed, 16 tries)",
    "read, a writer without pause",
    "read, nothing followed",
];

fn case(i: usize, slot: &FollowSlot, writer: &mut FollowWriter, out: &mut Samples) {
    if i == 7 {
        writer.clear();
        return out.measure(|| black_box(slot.read()).is_ok());
    }
    let mut publish = |n: u64| writer.publish(&black_box(snapshot(n)));
    // The decoded snapshot is wanted, not only whether there was one.
    let read = || black_box(slot.read()).is_ok();
    publish(0);
    let mut n = 0;
    match i {
        0 => out.measure(|| {
            black_box(Instant::now());
            true
        }),
        1 | 2 => {
            let publishing = || {
                n += 1;
                publish(n);
                true
            };
            if i == 1 { out.measure(publishing) } else { against(|_| _ = black_box(slot.read()), || out.measure(publishing)) }
        }
        3 => out.measure(read),
        4 => {
            let seq = slot.seq.load(Ordering::Relaxed);
            slot.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
            out.measure(read);
            slot.seq.store(seq.wrapping_add(2), Ordering::Release);
        }
        5 => out.measure(|| black_box(read_changed(slot)).is_ok()),
        _ => against(publish, || out.measure(read)),
    }
}

#[test]
fn the_slots_cost_is_printed_when_asked_for() {
    if std::env::var_os("TRANSIT_SLOT_BENCH").is_none() {
        println!("TRANSIT_SLOT_BENCH is not set: nothing measured");
        return;
    }
    if cfg!(debug_assertions) {
        println!("this build is not optimized: nothing measured");
        return;
    }
    let slot = Arc::new(FollowSlot::default());
    let mut writer = FollowSlot::writer(&slot).expect("a new slot has no writer");
    let mut samples: [Samples; CASES.len()] = std::array::from_fn(|_| Samples::default());
    for round in 0..ROUNDS {
        // Interleaved, in the other direction every second round.
        for k in 0..CASES.len() {
            let i = if round % 2 == 0 { k } else { CASES.len() - 1 - k };
            case(i, &slot, &mut writer, &mut samples[i]);
        }
    }
    println!(
        "nanoseconds; {ROUNDS} interleaved rounds of {SINGLES} single operations and {BATCHES} batches; the clock's cost is included in every single figure"
    );
    for (name, s) in CASES.iter().zip(&mut samples) {
        s.print(name);
    }
}
