//! A locked clip's mark in the arrangement (#841, `clipLock` in tokens.json): the lock glyph in
//! the clip's name strip, its size, the gap to the name and the name's floor. The drift test
//! checks these both ways.

/// The glyph's side (points): the loop corner's size, so the two marks of a strip match.
pub const SIZE: f32 = 10.0;
/// Between the glyph and the name.
pub const GAP: f32 = 3.0;
/// The glyph shows only while the name keeps at least this much room after it; narrower, the
/// glyph goes first and the name keeps the whole strip.
pub const NAME_FLOOR: f32 = 24.0;
/// The Lucide glyph.
pub const ICON: &str = "lock";
/// The glyph is drawn in the clip name's ink.
pub const INK: &str = "the name's ink";
/// The block's note.
pub const NOTE: &str = "a locked clip's mark in the arrangement (#841): one glyph for either lock, before the name in the name strip; its hover says which lock. It shows only while the name keeps at least nameFloor points after it; narrower, the glyph goes first and the name keeps the strip";

/// Every number under `clipLock` by its path.
pub const METRICS: &[(&str, f32)] = &[("size", SIZE), ("gap", GAP), ("nameFloor", NAME_FLOOR)];

/// Every string under `clipLock` by its path.
pub const STRINGS: &[(&str, &str)] = &[("icon", ICON), ("ink", INK), ("note", NOTE)];
