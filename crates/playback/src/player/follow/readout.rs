//! The per-port readout to control (ADR 0043 amendment 2026-12-10 (2), item 1.5): "a single-slot
//! latest value, release and acquire". The ingress worker is the only writer and never waits; a
//! control-thread reader retries a bounded number of times when it meets a write in progress and
//! otherwise reports nothing for that frame. Safe Rust: every word is an atomic.

use super::display::DisplayState;
use super::estimator::{Lock, Restarts, Snapshot};
use super::fit::Fit;
use std::sync::atomic::{AtomicU64, Ordering, fence};

const WORDS: usize = 19;
/// Reads a control thread tries before it gives up for this frame.
const TRIES: usize = 16;
const PRESENT: u64 = 1 << 63;

/// One port's latest [`Snapshot`].
#[derive(Default)]
pub struct Slot {
    /// Even when stable, odd while the writer is in the middle of a publication.
    seq: AtomicU64,
    words: [AtomicU64; WORDS],
}

fn lock_bits(lock: Lock) -> u64 {
    match lock {
        Lock::Waiting => 0,
        Lock::Acquiring => 1,
        Lock::Locked => 2,
    }
}

fn display_bits(state: DisplayState) -> u64 {
    match state {
        DisplayState::Waiting => 0,
        DisplayState::Measuring => 1,
        DisplayState::Steady => 2,
        DisplayState::Tracking => 3,
    }
}

fn encode(s: &Snapshot) -> [u64; WORDS] {
    let fit = s.fit.unwrap_or_default();
    let flags = PRESENT
        | u64::from(s.fit.is_some())
        | u64::from(s.provisional_b.is_some()) << 1
        | u64::from(s.uncertain) << 2
        | u64::from(s.shown.is_some()) << 3
        | lock_bits(s.lock) << 4
        | display_bits(s.display) << 8;
    [
        flags,
        s.opening,
        s.epoch,
        s.revision,
        fit.c_ref as u64,
        fit.a.to_bits(),
        fit.b.to_bits(),
        fit.k.to_bits(),
        s.provisional_b.unwrap_or(0.0).to_bits(),
        s.first_count as u64,
        s.first_stamp,
        s.count as u64,
        s.received,
        s.last_stamp,
        u64::from(s.accepted),
        s.rms_ns.to_bits(),
        u64::from(s.restarts.step) | u64::from(s.restarts.latency) << 32,
        u64::from(s.restarts.drift) | u64::from(s.restarts.corrections) << 32,
        s.shown.unwrap_or(0.0).to_bits(),
    ]
}

fn decode(w: [u64; WORDS]) -> Option<Snapshot> {
    let flags = w[0];
    if flags & PRESENT == 0 {
        return None;
    }
    let bit = |n: u32| flags >> n & 1 == 1;
    let lock = match flags >> 4 & 3 {
        2 => Lock::Locked,
        1 => Lock::Acquiring,
        _ => Lock::Waiting,
    };
    let display = match flags >> 8 & 3 {
        1 => DisplayState::Measuring,
        2 => DisplayState::Steady,
        3 => DisplayState::Tracking,
        _ => DisplayState::Waiting,
    };
    let fit = Fit { c_ref: w[4] as i64, a: f64::from_bits(w[5]), b: f64::from_bits(w[6]), k: f64::from_bits(w[7]) };
    Some(Snapshot {
        opening: w[1],
        epoch: w[2],
        revision: w[3],
        fit: bit(0).then_some(fit),
        provisional_b: bit(1).then(|| f64::from_bits(w[8])),
        first_count: w[9] as i64,
        first_stamp: w[10],
        count: w[11] as i64,
        received: w[12],
        last_stamp: w[13],
        accepted: w[14] as u32,
        rms_ns: f64::from_bits(w[15]),
        lock,
        uncertain: bit(2),
        restarts: Restarts { step: w[16] as u32, latency: (w[16] >> 32) as u32, drift: w[17] as u32, corrections: (w[17] >> 32) as u32 },
        shown: bit(3).then(|| f64::from_bits(w[18])),
        display,
    })
}

impl Slot {
    fn write(&self, words: [u64; WORDS]) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        for (slot, word) in self.words.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// Publishes `snapshot`. Wait-free and allocation-free; only the ingress worker calls it.
    pub fn publish(&self, snapshot: &Snapshot) {
        self.write(encode(snapshot));
    }

    /// Empties the slot (the port's slot is released). Only the ingress worker calls it.
    pub fn clear(&self) {
        self.write([0; WORDS]);
    }

    /// The latest snapshot, or `None` when the slot is empty or a publication kept overlapping the
    /// read (then the next frame reads it).
    #[must_use]
    pub fn read(&self) -> Option<Snapshot> {
        for _ in 0..TRIES {
            let before = self.seq.load(Ordering::Acquire);
            if before % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let words: [u64; WORDS] = std::array::from_fn(|i| self.words.get(i).map_or(0, |w| w.load(Ordering::Relaxed)));
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == before {
                return decode(words);
            }
        }
        None
    }
}
