//! The one bounded read of a published snapshot. Every reader of a publication in this crate
//! takes its single attempts through [`read`], with its own budget and its own three answers, so
//! the rule for a publication met on the way is written once.

use transit_realtime_publish::Observation;

/// What a bounded read came to.
pub(in crate::player) enum Outcome<'a, const N: usize> {
    /// The published words.
    Value(&'a [u64; N]),
    /// Nothing is published.
    Empty,
    /// Every attempt met a publication: neither of the two could be read this time.
    GivenUp,
}

/// Reads a publication by single attempts, at most `tries` of them, and gives `answer` what they
/// came to. The first whole observation ends the read. An attempt that met a publication under
/// way pauses before the next one; an attempt overtaken by a whole publication tries again at
/// once, since there is nothing to wait for then. The pause after the last attempt gains nothing
/// and costs one pause in a read that is given up. Bounded by `tries`: no allocation, no lock.
#[inline]
pub(in crate::player) fn read<const N: usize, T>(
    tries: usize,
    mut attempt: impl FnMut() -> Observation<N>,
    mut pause: impl FnMut(),
    answer: impl Fn(Outcome<'_, N>) -> T,
) -> T {
    for _ in 0..tries {
        match attempt() {
            Observation::Value(words, _) => return answer(Outcome::Value(&words)),
            Observation::Empty(_) => return answer(Outcome::Empty),
            Observation::Busy => pause(),
            Observation::Changed => {}
        }
    }
    answer(Outcome::GivenUp)
}
