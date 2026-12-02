//! The Devices pane's card row (`deviceChain` in tokens.json, ADR 0057 14.1): one card height for
//! every device card, the pane's height and padding, the card anatomy, the folded strip, the MIDI
//! FX spine and the group's "+" slot, and the per-device blocks the MIDI device panels use. The
//! card height, the pane height, the spine and the slot were decided by the maintainer on
//! 2026-12-02; the rest are the panel design hand-off's values, to be confirmed with the panel
//! images. The drift test checks these definitions against tokens.json; the existing card layouts
//! and their tests have not yet migrated to these tokens.

/// Every device card's height, whatever its type.
pub const CARD_HEIGHT: f32 = 200.0;
/// The Devices pane's height: the card and the lane padding above and below it. The row's scroll
/// bar lies in the lower padding.
pub const PANE_HEIGHT: f32 = 216.0;
/// The padding above and below the cards in the pane.
pub const LANE_PAD: f32 = 8.0;
/// A card's header: power, name, fold, menu, remove.
pub const HEADER_HEIGHT: f32 = 22.0;
/// A card body's padding: top, right, bottom, left.
pub const BODY_PADDING: [f32; 4] = [6.0, 10.0, 10.0, 10.0];
/// Between two blocks of a card's body.
pub const BLOCK_GAP: f32 = 14.0;
/// A section column's control rows: one 22-point control every 28 points.
pub const ROW_PITCH: f32 = 28.0;
/// The most control rows in one section column.
pub const MAX_ROWS: f32 = 5.0;
/// A folded card: the strip with power at the top and the name reading upward.
pub const FOLDED_WIDTH: f32 = 28.0;
/// The MIDI FX spine at the left of the MIDI effects group (a vertical section label).
pub const GROUP_SPINE_WIDTH: f32 = 18.0;
/// The group's "+" slot at its right, which adds a MIDI effect.
pub const ADD_SLOT_WIDTH: f32 = 28.0;
/// A display well's corner radius.
pub const WELL_RADIUS: f32 = 6.0;
/// A list well's row.
pub const LIST_ROW_HEIGHT: f32 = 20.0;
/// The Arpeggiator's next period in its display well.
pub const NEXT_PERIOD_ALPHA: f32 = 0.5;
/// Chord's blocks.
pub const CHORD_KEYBOARD_BLOCK: f32 = 166.0;
pub const CHORD_KEYBOARD_WELL_HEIGHT: f32 = 60.0;
pub const CHORD_KEYBOARD_OCTAVES: f32 = 3.0;
pub const CHORD_INTERVAL_COLUMN: f32 = 44.0;
pub const CHORD_STRUM_COLUMN: f32 = 124.0;
/// The Arpeggiator's blocks.
pub const ARP_WELL: f32 = 176.0;
pub const ARP_COLUMN: f32 = 176.0;
/// Humanize's blocks.
pub const HUMANIZE_WELL: f32 = 140.0;
pub const HUMANIZE_COLUMN: f32 = 160.0;

/// Every number, by its path in `deviceChain`.
pub const METRICS: &[(&str, f32)] = &[
    ("cardHeight", CARD_HEIGHT),
    ("paneHeight", PANE_HEIGHT),
    ("lanePad", LANE_PAD),
    ("headerHeight", HEADER_HEIGHT),
    ("bodyPadding/0", BODY_PADDING[0]),
    ("bodyPadding/1", BODY_PADDING[1]),
    ("bodyPadding/2", BODY_PADDING[2]),
    ("bodyPadding/3", BODY_PADDING[3]),
    ("blockGap", BLOCK_GAP),
    ("rowPitch", ROW_PITCH),
    ("maxRows", MAX_ROWS),
    ("foldedWidth", FOLDED_WIDTH),
    ("groupSpineWidth", GROUP_SPINE_WIDTH),
    ("addSlotWidth", ADD_SLOT_WIDTH),
    ("wellRadius", WELL_RADIUS),
    ("listRowHeight", LIST_ROW_HEIGHT),
    ("nextPeriodAlpha", NEXT_PERIOD_ALPHA),
    ("chord/keyboardBlock", CHORD_KEYBOARD_BLOCK),
    ("chord/keyboardWellHeight", CHORD_KEYBOARD_WELL_HEIGHT),
    ("chord/keyboardOctaves", CHORD_KEYBOARD_OCTAVES),
    ("chord/intervalColumn", CHORD_INTERVAL_COLUMN),
    ("chord/strumColumn", CHORD_STRUM_COLUMN),
    ("arp/well", ARP_WELL),
    ("arp/column", ARP_COLUMN),
    ("humanize/well", HUMANIZE_WELL),
    ("humanize/column", HUMANIZE_COLUMN),
];
