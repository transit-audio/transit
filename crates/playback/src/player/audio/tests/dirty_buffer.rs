//! The harness's dirty output buffers: a real driver hands the callback the memory it played
//! before, never zeros, so every harness block starts dirty.

/// A value no render produces (every written sample is clamped to [-1, 1]).
pub(in crate::player::audio) fn sentinel(i: usize) -> f32 {
    2.0 + (i % 61) as f32 * 0.25
}
/// Fills `out` with the sentinel pattern, as a driver's reused buffer.
pub(in crate::player::audio) fn dirty(out: &mut [f32]) {
    for (i, x) in out.iter_mut().enumerate() {
        *x = sentinel(i);
    }
}
/// The callback owns the whole buffer (`Audio::fill` zeroes it first): no sentinel survives it.
pub(in crate::player::audio) fn assert_overwritten(out: &[f32]) {
    if let Some(i) = out.iter().enumerate().position(|(i, x)| x.to_bits() == sentinel(i).to_bits()) {
        panic!("the callback left sample {i} of {} unwritten (the driver's previous block would play again)", out.len());
    }
}
