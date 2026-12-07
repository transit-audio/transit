//! The audio layout limits both hosts enforce before a plug-in is activated, and the fallible
//! allocation of its planar buffers (#298).
//!
//! A plug-in whose layout passes these checks gets a descriptor and a channel pointer for every
//! port or bus and channel it reports; one that does not is refused whole, never truncated. The
//! buffers are allocated while the instance is prepared or reactivated, never on the audio
//! thread, and an allocation failure is returned instead of aborting the process.

use std::collections::TryReserveError;

/// Most audio channels allocated per direction, summed over every port or bus (#298). Keeps the
/// sample-storage ceiling where it was with 16 ports of 64 channels while allowing 64 stereo
/// ports or buses.
pub const MAX_CHANNELS_PER_DIRECTION: u32 = 1024;

/// The channels of one direction summed with checked arithmetic: the total, or why the layout is
/// refused (the total, or its overflow, is over [`MAX_CHANNELS_PER_DIRECTION`]). `dir` is
/// "input" or "output" and goes into the reason.
pub fn channel_budget(dir: &str, channels: &[u32]) -> Result<u32, String> {
    match channels.iter().try_fold(0u32, |sum, &c| sum.checked_add(c)) {
        Some(total) if total <= MAX_CHANNELS_PER_DIRECTION => Ok(total),
        Some(total) => Err(format!("declares {total} audio {dir} channels in all; at most {MAX_CHANNELS_PER_DIRECTION} per direction are supported")),
        None => Err(format!(
            "declares more than {} audio {dir} channels in all; at most {MAX_CHANNELS_PER_DIRECTION} per direction are supported",
            u32::MAX
        )),
    }
}

/// The reason given when the buffers for a layout could not be allocated.
pub fn allocation_failure(dir: &str, channels: u32, frames: usize) -> String {
    format!("could not allocate buffers for its {channels} audio {dir} channels of {frames} frames")
}

/// Reserves exactly `n` more entries, or reports the failure (and, in a test-hooks build, fails
/// when the [`hooks`] seam says so).
pub fn try_reserve<T>(v: &mut Vec<T>, n: usize) -> Result<(), TryReserveError> {
    #[cfg(feature = "test-hooks")]
    if hooks::fail_now() {
        // A request no allocator can grant: a real `TryReserveError`, and nothing is allocated.
        return Vec::<u8>::new().try_reserve_exact(usize::MAX);
    }
    v.try_reserve_exact(n)
}

/// `n` entries made by `f`, in one fallible reservation.
pub fn try_collect<T>(n: usize, mut f: impl FnMut(usize) -> T) -> Result<Vec<T>, TryReserveError> {
    let mut v = Vec::new();
    try_reserve(&mut v, n)?;
    v.extend((0..n).map(&mut f));
    Ok(v)
}

/// One entry per item of `src`, made by `f`, in one fallible reservation (a list whose length a
/// plug-in declared).
pub fn try_map<T, U>(src: &[T], f: impl FnMut(&T) -> U) -> Result<Vec<U>, TryReserveError> {
    let mut v = Vec::new();
    try_reserve(&mut v, src.len())?;
    v.extend(src.iter().map(f));
    Ok(v)
}

/// Zeroed planar buffers: `channels[p]` channels of `frames` samples for each port or bus `p`,
/// every reservation fallible.
pub fn try_planar(channels: &[u32], frames: usize) -> Result<Vec<Vec<Vec<f32>>>, TryReserveError> {
    let mut ports = Vec::new();
    try_reserve(&mut ports, channels.len())?;
    for &c in channels {
        let c = usize::try_from(c).unwrap_or(usize::MAX);
        let mut port = Vec::new();
        try_reserve(&mut port, c)?;
        for _ in 0..c {
            let mut samples = Vec::new();
            try_reserve(&mut samples, frames)?;
            samples.resize(frames, 0.0);
            port.push(samples);
        }
        ports.push(port);
    }
    Ok(ports)
}

/// Test seam: makes a chosen reservation of [`try_reserve`] on this thread fail, as an allocator
/// out of memory would. Off in every normal build.
#[cfg(feature = "test-hooks")]
pub mod hooks {
    use std::cell::Cell;

    thread_local! { static FAIL_AFTER: Cell<Option<usize>> = const { Cell::new(None) }; }

    /// `Some(n)`: the reservation after the next `n` on this thread fails (once); `None` clears it.
    pub fn fail_reservation_after(n: Option<usize>) {
        FAIL_AFTER.with(|f| f.set(n));
    }

    pub(super) fn fail_now() -> bool {
        FAIL_AFTER.with(|f| match f.get() {
            Some(0) => {
                f.set(None);
                true
            }
            Some(n) => {
                f.set(Some(n - 1));
                false
            }
            None => false,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_admits_exactly_its_channels_per_direction() {
        assert_eq!(channel_budget("output", &[64; 16]), Ok(1024));
        assert_eq!(channel_budget("input", &[2; 64]), Ok(128));
        assert_eq!(channel_budget("output", &[]), Ok(0));
        let mut over = vec![64; 16];
        over.push(1);
        assert_eq!(
            channel_budget("output", &over),
            Err("declares 1025 audio output channels in all; at most 1024 per direction are supported".into())
        );
    }

    #[test]
    fn an_overflowing_sum_is_refused_not_wrapped() {
        assert_eq!(
            channel_budget("input", &[u32::MAX, 2]),
            Err(format!("declares more than {} audio input channels in all; at most 1024 per direction are supported", u32::MAX))
        );
    }

    #[test]
    fn planar_buffers_have_every_channel_zeroed_at_full_length() {
        let p = try_planar(&[2, 0, 3], 5).unwrap();
        assert_eq!(p.iter().map(Vec::len).collect::<Vec<_>>(), [2, 0, 3]);
        assert!(p.iter().flatten().all(|ch| ch.len() == 5 && ch.iter().all(|&x| x == 0.0)));
        assert_eq!(try_collect(3, |i| i * 2).unwrap(), [0, 2, 4]);
        assert_eq!(try_map(&[1u32, 2, 3], |&c| c + 1).unwrap(), [2, 3, 4]);
    }
}
