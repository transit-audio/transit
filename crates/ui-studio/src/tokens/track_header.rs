//! The arrangement's track header column (#516): its width range (`arrangement.headerWidth` in
//! tokens.json), the automation mode chip on the header (`modeChip`) and the column resize edge
//! between the headers and the timeline (`resizeEdge`). The drift test checks these both ways.

use super::{Family, TypeRole, role};

/// The header column's narrowest width (points): nothing narrower is legible.
pub const WIDTH_MIN: f32 = 236.0;
/// The width a new machine starts with, and a double-click on the edge resets to.
pub const WIDTH_DEFAULT: f32 = 236.0;
/// The widest the column can be dragged.
pub const WIDTH_MAX: f32 = 480.0;

/// The mode chip with the mode's word: one width for every mode, so the name's room does not
/// change with the mode.
pub const CHIP_WIDTH: f32 = 44.0;
/// The chip's height: the header toggles' height.
pub const CHIP_HEIGHT: f32 = 16.0;
/// The chip's corner radius: the header toggles'.
pub const CHIP_RADIUS: f32 = 2.0;
/// Between the chip and A: the toggles' own gap.
pub const CHIP_GAP: f32 = 3.0;
/// The chip's top, from the header's top: level with the toggles.
pub const CHIP_TOP: f32 = 5.0;
/// The name's room ends this far before the next control on its line.
pub const NAME_GAP: f32 = 6.0;
/// A writing mode takes a narrower form where the word would leave the name less than this.
pub const NAME_FLOOR: f32 = 40.0;
/// The narrow form: the mode's first letter (T, L, W) in a toggle-sized chip.
pub const LETTER_WIDTH: f32 = 19.0;
/// The narrowest form: a filled dot on A's top-right corner ...
pub const DOT: f32 = 7.0;
/// ... ringed in the header's color so it stays clear of A.
pub const DOT_RING: f32 = 1.5;
/// Under 24 points a compact header has no toggles and no room for the letter chip: a writing
/// mode is the mini letter tile right of the name, this wide ...
pub const MINI_WIDTH: f32 = 12.0;
/// ... this tall (it fits the 12-point content of a 16-point row) ...
pub const MINI_HEIGHT: f32 = 11.0;
/// ... with this corner radius, in the Record arm fill with the letter chip's ink ...
pub const MINI_RADIUS: f32 = 2.0;
/// ... this far left of the status dot's place, and the name's room ends this far before it. The
/// status dot (arm, monitor or a hang) stays its own mark beside the tile; the two never nest.
pub const MINI_GAP: f32 = 3.0;
/// The chip's word: Sans 500 10.5.
pub const CHIP_FONT: TypeRole = role(Family::Sans, 500, 10.5, 0.0, false, None);
/// The mini tile's letter: Sans 500 9.
pub const MINI_FONT: TypeRole = role(Family::Sans, 500, 9.0, 0.0, false, None);

/// The resize edge's hit band, on the headers' side of the edge (it ends on the line where the
/// column meets the timeline, which stays the timeline's).
pub const EDGE_HIT: f32 = 6.0;
/// The line drawn along the edge on hover and while dragging (`signal`).
pub const EDGE_LINE: f32 = 2.0;

/// Every number under `arrangement/headerWidth`, `modeChip` and `resizeEdge` by its path.
pub const METRICS: &[(&str, f32)] = &[
    ("arrangement/headerWidth/min", WIDTH_MIN),
    ("arrangement/headerWidth/default", WIDTH_DEFAULT),
    ("arrangement/headerWidth/max", WIDTH_MAX),
    ("modeChip/width", CHIP_WIDTH),
    ("modeChip/height", CHIP_HEIGHT),
    ("modeChip/radius", CHIP_RADIUS),
    ("modeChip/gap", CHIP_GAP),
    ("modeChip/top", CHIP_TOP),
    ("modeChip/nameGap", NAME_GAP),
    ("modeChip/nameFloor", NAME_FLOOR),
    ("modeChip/letterWidth", LETTER_WIDTH),
    ("modeChip/dot", DOT),
    ("modeChip/dotRing", DOT_RING),
    ("modeChip/miniLetter/width", MINI_WIDTH),
    ("modeChip/miniLetter/height", MINI_HEIGHT),
    ("modeChip/miniLetter/radius", MINI_RADIUS),
    ("modeChip/miniLetter/gap", MINI_GAP),
    ("modeChip/miniLetter/font/weight", MINI_FONT.weight as f32),
    ("modeChip/miniLetter/font/size", MINI_FONT.size),
    ("modeChip/font/weight", CHIP_FONT.weight as f32),
    ("modeChip/font/size", CHIP_FONT.size),
    ("resizeEdge/hit", EDGE_HIT),
    ("resizeEdge/line", EDGE_LINE),
];

/// The modes that write: they show at all times, in the Record arm fill.
pub const WRITING_MODES: [&str; 3] = ["Touch", "Latch", "Write"];
/// The mode menu's note line.
pub const MENU_NOTE: &str = "For every lane on this track";

/// Every string under `modeChip` and `resizeEdge` by its path (color names, the font, the words).
pub const STRINGS: &[(&str, &str)] = &[
    ("modeChip/font/font", "sans"),
    ("modeChip/writing/fill", "record"),
    ("modeChip/writing/ink", "ink.dark"),
    ("modeChip/writing/inkLight", "ink.light"),
    ("modeChip/writing/modes/0", WRITING_MODES[0]),
    ("modeChip/writing/modes/1", WRITING_MODES[1]),
    ("modeChip/writing/modes/2", WRITING_MODES[2]),
    ("modeChip/off/fill", "surface.raised"),
    ("modeChip/off/ink", "text.faint"),
    ("modeChip/read/fill", "surface.raised"),
    ("modeChip/read/ink", "text.muted"),
    ("modeChip/hover", "button.hover"),
    ("modeChip/open", "surface.selected"),
    ("modeChip/miniLetter/font/font", "sans"),
    ("modeChip/miniLetter/fill", "record"),
    ("modeChip/miniLetter/ink", "ink.dark"),
    ("modeChip/miniLetter/inkLight", "ink.light"),
    ("modeChip/menuNote", MENU_NOTE),
    ("modeChip/note", "never a red edge (the error look); the writing modes share the Record arm fill and differ by the word"),
    ("resizeEdge/color", "signal"),
];
