//! The audio clip editor's stack (`clipEditor` in tokens.json, ADR 0067 decisions 4.5, 4.6, 8 and
//! 13): the strips' heights, the lane minimums, the region's alphas, the open mark, the bar
//! ruler's beat ticks and the pane-resize key step. The property column's, the range's and the
//! drags' values join with the installments that build them (3b, slice 5, 3c). The drift test
//! checks these definitions against tokens.json both ways.

/// The loop brace's strip at the top of the stack, always reserved (`arrangement.loopStripHeight`).
pub const BRACE_STRIP_HEIGHT: f32 = 14.0;
/// The bar ruler under the brace strip.
pub const BAR_RULER_HEIGHT: f32 = 20.0;
/// The cue strip (slice 9), shown only while the source has cue points and the well keeps
/// `max(24, laneMinHeight × lanes)` after it.
pub const CUE_STRIP_HEIGHT: f32 = 16.0;
/// The region strip, always reserved (a display only until slice 5).
pub const REGION_STRIP_HEIGHT: f32 = 12.0;
/// The source ruler at the foot of the stack.
pub const SOURCE_RULER_HEIGHT: f32 = 16.0;
/// A channel lane's least height.
pub const LANE_MIN_HEIGHT: f32 = 8.0;
/// The least lane height that draws its label (the 10 point label, its 6 point inset and 6 of wave).
pub const LANE_LABEL_MIN_HEIGHT: f32 = 22.0;
/// The region's edges through the well: `signal` at this alpha.
pub const REGION_EDGE_ALPHA: f32 = 0.6;
/// The region strip's band: `signal` at this alpha.
pub const REGION_STRIP_ALPHA: f32 = 0.22;
/// The open mark along the inside of the open clip's bottom edge in the arrangement.
pub const OPEN_MARK_HEIGHT: f32 = 2.0;
/// The bar ruler draws beat ticks where a bar is at least this wide.
pub const BEAT_TICK_MIN_BAR_WIDTH: f32 = 64.0;
/// Alt+Shift+Up and Alt+Shift+Down resize the pane by this much.
pub const PANE_RESIZE_KEY_STEP: f32 = 20.0;

/// Every number, by its path in `clipEditor`.
pub const METRICS: &[(&str, f32)] = &[
    ("braceStripHeight", BRACE_STRIP_HEIGHT),
    ("barRulerHeight", BAR_RULER_HEIGHT),
    ("cueStripHeight", CUE_STRIP_HEIGHT),
    ("regionStripHeight", REGION_STRIP_HEIGHT),
    ("sourceRulerHeight", SOURCE_RULER_HEIGHT),
    ("laneMinHeight", LANE_MIN_HEIGHT),
    ("laneLabelMinHeight", LANE_LABEL_MIN_HEIGHT),
    ("regionEdgeAlpha", REGION_EDGE_ALPHA),
    ("regionStripAlpha", REGION_STRIP_ALPHA),
    ("openMarkHeight", OPEN_MARK_HEIGHT),
    ("beatTickMinBarWidth", BEAT_TICK_MIN_BAR_WIDTH),
    ("paneResizeKeyStep", PANE_RESIZE_KEY_STEP),
];
