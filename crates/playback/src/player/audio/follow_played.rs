//! Where playback was while it follows a clock: the musical position and rate of every stretch it
//! rendered lately, so a position some frames back is read where it was played, never carried back at
//! the rate playback has now. Allocated when the callback's state is made; a block adds at most one entry
//! and a lookup is a binary search, so the audio thread neither allocates nor does unbounded work.

/// The stretches kept. The rate changes with each Clock received (120 a second at 300 BPM: over eight
/// seconds of them) or, while a Clock is late, with each block (0.68 s of 32-frame blocks at 48 kHz, and
/// a master a beat late is lost).
pub(super) const KEPT: usize = 1024;

/// One stretch played at one rate, up to the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Stretch {
    /// Its first frame, in frames rendered since the start.
    pub(super) from: i64,
    /// The musical position there in Clock ticks, counted on through the cycle's wraps.
    pub(super) q: f64,
    /// Clock ticks per frame.
    pub(super) v: f64,
    /// The Clock ticks the wraps before it took off `q`.
    pub(super) shift: f64,
}

impl Stretch {
    fn at(&self, frame: i64) -> f64 {
        self.q + self.v * frame.saturating_sub(self.from) as f64
    }
}

/// The newest [`KEPT`] stretches since playback started, a ring.
#[derive(Clone, Debug)]
pub(super) struct Played {
    ring: Box<[Stretch]>,
    len: usize,
    /// The slot the next one goes to.
    next: usize,
}

impl Default for Played {
    fn default() -> Self {
        Self { ring: vec![Stretch::default(); KEPT].into_boxed_slice(), len: 0, next: 0 }
    }
}

impl Played {
    /// Playback starts: nothing was played before it.
    pub(super) fn start(&mut self) {
        (self.len, self.next) = (0, 0);
    }

    /// A block begins. One that only continues the last stretch adds nothing.
    pub(super) fn push(&mut self, block: Stretch) {
        if let Some(last) = self.nth(self.len.wrapping_sub(1))
            && last.v == block.v
            && last.shift == block.shift
            && (last.at(block.from) - block.q).abs() < 1e-7
        {
            return;
        }
        if let Some(slot) = self.ring.get_mut(self.next) {
            *slot = block;
        }
        self.next = (self.next + 1) % KEPT;
        self.len = (self.len + 1).min(KEPT);
    }

    /// The `n`th stretch kept, the oldest first.
    fn nth(&self, n: usize) -> Option<&Stretch> {
        if n >= self.len {
            return None;
        }
        self.ring.get((self.next + KEPT - self.len + n) % KEPT)
    }

    /// The musical position played at `frame` (frames rendered since the start), counted on through the
    /// wraps, and what the wraps before it took off. A frame older than every stretch kept is read at the
    /// oldest one's rate; none before anything was played.
    pub(super) fn at(&self, frame: i64) -> Option<(f64, f64)> {
        let (mut low, mut high) = (0, self.len);
        while low < high {
            let mid = usize::midpoint(low, high);
            if self.nth(mid)?.from <= frame { low = mid + 1 } else { high = mid }
        }
        let stretch = self.nth(low.saturating_sub(1))?;
        Some((stretch.at(frame), stretch.shift))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// Twice the kept stretches, each of 10 frames at a rate of its own: every frame of the kept half is
    /// read where it was played, an older one at the oldest kept rate (so it is off by the rates' change
    /// over the frames that are gone, and by nothing else). A block that continues the last stretch adds
    /// none, a start forgets them all.
    #[test]
    fn every_frame_of_the_stretches_kept_is_read_where_it_was_played() {
        let mut played = Played::default();
        assert_eq!(played.at(0), None, "nothing played");
        let rate = |n: i64| if n % 3 == 0 { 0.001 } else { 0.001_25 };
        let (mut q, mut at) = (24.0, Vec::new());
        let n = 2 * i64::try_from(KEPT).unwrap();
        for k in 0..n {
            // Two halves of one stretch: the second only continues it.
            played.push(Stretch { from: k * 10, q, v: rate(k), shift: 0.0 });
            played.push(Stretch { from: k * 10 + 5, q: q + rate(k) * 5.0, v: rate(k), shift: 0.0 });
            at.extend((0..10).map(|f| q + rate(k) * f64::from(f)));
            q += rate(k) * 10.0;
        }
        // Neighbors of one rate are one stretch: two of every three pushed are kept.
        let oldest = (0..n * 10).find(|&f| (played.at(f).unwrap().0 - at[usize::try_from(f).unwrap()]).abs() < 1e-9).unwrap();
        assert!(n * 10 - oldest >= 10 * i64::try_from(KEPT).unwrap(), "at least {KEPT} stretches: from frame {oldest}");
        let first = *played.nth(0).unwrap();
        for f in 0..n * 10 {
            let (got, want) = (played.at(f).unwrap().0, at[usize::try_from(f).unwrap()]);
            if f >= first.from {
                assert!((got - want).abs() < 1e-9, "frame {f}: {got} where {want} was played");
            } else {
                assert!((got - first.at(f)).abs() < 1e-12, "frame {f}, older than what is kept: the oldest rate");
            }
        }
        played.start();
        assert_eq!(played.at(5), None, "a new start");
    }
}
