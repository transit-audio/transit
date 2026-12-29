//! Multiband Dynamics (`multibandDynamics` in tokens.json, #448, ADR 0053): the window, its
//! columns, the band header, the meter group, the gain change and threshold meters, the ratio
//! line, the In and Out meters, the total gain change readout, Band detail and the Devices pane
//! card. Named constants are the ones the panel draws today (the window, the main column, the band
//! columns with their headers, solo, power and Gain, the gutters, In and Out, the meters, the total
//! gain change, the Band detail bar); the rest of the block is listed by path with its value, so the drift test holds the whole file to this mirror until a later installment
//! names what it draws. Checked both ways by the drift test.

/// The window's design width.
pub const DESIGN_WIDTH: f32 = 1120.0;
/// The hero's columns: main, the gap after it, In, a band, a crossover gutter and Out (the rest).
pub const MAIN: f32 = 180.0;
pub const MAIN_GAP: f32 = 16.0;
pub const IO: f32 = 64.0;
pub const BAND: f32 = 226.0;
pub const CROSSOVER: f32 = 24.0;
pub const OUT: f32 = 70.0;
/// The main column's knob slots and their gap, and its first row's top below the column's top.
pub const MAIN_SLOT: f32 = 84.0;
pub const MAIN_SLOT_GAP: f32 = 12.0;
pub const MAIN_FIRST_ROW_TOP: f32 = 40.0;
/// The hero's label row and the room under it.
pub const LABEL_ROW: f32 = 24.0;
pub const LABEL_ROW_GAP: f32 = 6.0;
/// `Meters`' gap to the ballistics choice at the label row's right end.
pub const METERS_LABEL_GAP: f32 = 8.0;
/// A band's header row, the gap under it, and its solo and power buttons.
pub const HEADER: f32 = 24.0;
pub const HEADER_GAP: f32 = 8.0;
pub const SOLO: f32 = 24.0;
pub const POWER: f32 = 24.0;
pub const POWER_GLYPH: f32 = 12.0;
/// The frequency strip's gap to the band columns.
pub const STRIP_GAP: f32 = 10.0;
/// The meter group: its top below the header's top, the wells' height, its size, the wells' and
/// the clip cell's tops inside it; the knob row's gap under the ratio line.
pub const METER_TOP: f32 = 36.0;
pub const METER_HEIGHT: f32 = 160.0;
pub const GROUP_W: f32 = 199.0;
pub const GROUP_H: f32 = 178.0;
pub const WELL_TOP: f32 = 12.0;
pub const CLIP_TOP: f32 = 2.0;
pub const KNOB_ROW_GAP: f32 = 12.0;
/// The gain change meter: the well, its scale, grid lines and labels, the center line, its columns.
pub const GC_WIDTH: f32 = 14.0;
pub const GC_RANGE_DB: f32 = 24.0;
pub const GC_GRID_DB: [f32; 2] = [12.0, -12.0];
pub const GC_CENTER_WIDTH: f32 = 1.0;
pub const GC_CENTER_OVERHANG: f32 = 3.0;
pub const GC_LABELS: [f32; 5] = [24.0, 12.0, 0.0, -12.0, -24.0];
pub const GC_LABEL_COLUMN: f32 = 26.0;
pub const GC_LABEL_GAP: f32 = 5.0;
pub const GC_READOUT_COLUMN: f32 = 40.0;
pub const GC_GAP_TO_THRESHOLD: f32 = 8.0;
/// Its hold lines (alpha, height, time), the cap of a reading past the range, and its readouts' gap.
pub const GC_HOLD_ALPHA: f32 = 0.7;
pub const GC_HOLD_HEIGHT: f32 = 2.0;
pub const GC_HOLD_MS: f32 = 1000.0;
pub const GC_OVER_RANGE_HEIGHT: f32 = 2.0;
pub const GC_READOUT_GAP: f32 = 4.0;
/// The threshold meter: its value column and gap, the well, the scale column, range, grid and labels.
pub const TM_VALUE_COLUMN: f32 = 40.0;
pub const TM_VALUE_GAP: f32 = 4.0;
pub const TM_WIDTH: f32 = 28.0;
pub const TM_HEIGHT: f32 = 160.0;
pub const TM_SCALE_GAP: f32 = 14.0;
pub const TM_SCALE_COLUMN: f32 = 22.0;
pub const TM_RANGE_DB: [f32; 2] = [-60.0, 0.0];
pub const TM_GRID: [f32; 4] = [-12.0, -24.0, -36.0, -48.0];
pub const TM_LABELS: [f32; 6] = [0.0, -12.0, -24.0, -36.0, -48.0, -60.0];
pub const TM_RADIUS: f32 = 1.5;
pub const TM_CLIP_CELL: f32 = 4.0;
pub const TM_CLIP_GAP: f32 = 6.0;
/// Its levels: the band's input area (alpha), the output bar's width, the output's hold line.
pub const TM_INPUT_ALPHA: f32 = 0.35;
pub const TM_OUTPUT_WIDTH: f32 = 10.0;
pub const TM_HOLD_HEIGHT: f32 = 2.0;
pub const TM_HOLD_MS: f32 = 1000.0;
/// The threshold handles: the line's width at rest and under the pointer, its reach past the well,
/// the tab with its radius, the mark in it, the hit area each side, the value's baseline under the
/// line and the values' least distance.
pub const HANDLE_WIDTH: f32 = 2.0;
pub const HANDLE_HOVER_WIDTH: f32 = 3.0;
pub const HANDLE_OVERHANG: f32 = 4.0;
pub const HANDLE_TAB: [f32; 2] = [6.0, 10.0];
pub const HANDLE_TAB_RADIUS: f32 = 1.0;
pub const HANDLE_MARK: [f32; 2] = [4.0, 2.4];
pub const HANDLE_MARK_STROKE: f32 = 1.5;
pub const HANDLE_HIT: f32 = 8.0;
pub const HANDLE_VALUE_BASELINE: f32 = 4.0;
pub const HANDLE_VALUE_MIN_PITCH: f32 = 13.0;
/// How far they move: dB per point, Shift's share of a drag, a drag's step, an arrow key's step and
/// a wheel notch's, each with its fine one.
pub const HANDLE_DB_PER_POINT: f32 = 0.375;
pub const HANDLE_FINE: f32 = 0.1;
pub const HANDLE_STEP_DB: f32 = 0.1;
pub const HANDLE_KEY_DB: [f32; 2] = [1.0, 0.1];
pub const HANDLE_WHEEL_DB: [f32; 2] = [0.6, 0.06];
/// A zone's chevron: its size and stroke, its distance inside the zone from the handle, and the
/// zone's height it needs.
pub const ZONE_CHEVRON: [f32; 2] = [8.0, 4.8];
pub const ZONE_CHEVRON_STROKE: f32 = 1.5;
pub const ZONE_CHEVRON_INSET: f32 = 7.0;
pub const ZONE_CHEVRON_MIN: f32 = 14.0;
/// The ratio line's gap under the meter group and its height.
pub const RATIO_GAP: f32 = 4.0;
pub const RATIO_HEIGHT: f32 = 14.0;
/// The In and Out meters: channels, well width and gap, the labels' column and the wells' top.
pub const IO_CHANNELS: f32 = 2.0;
pub const IO_WIDTH: f32 = 10.0;
pub const IO_GAP: f32 = 3.0;
pub const IO_LABEL_COLUMN: f32 = 24.0;
pub const IO_TOP: f32 = 12.0;
/// The total gain change readout under Out: its gap below the meter group, its height, its one-pole's
/// time constant, and the In level under which it is blank.
pub const TOTAL_GAP: f32 = 2.0;
pub const TOTAL_HEIGHT: f32 = 14.0;
pub const TOTAL_SMOOTHING_MS: f32 = 300.0;
pub const TOTAL_HIDE_BELOW_DB: f32 = -60.0;
/// The gutters' dividers end this far above the panel's inner bottom.
pub const DIVIDER_BOTTOM_INSET: f32 = 4.0;
/// The band names in the frequency strip: Mono 500 10 in `text.muted`, their baseline over the
/// plot's bottom, and the least distance of a name's center from the plot's left and right edges.
pub const STRIP_NAME: super::TypeRole =
    super::TypeRole { family: super::Family::Mono, weight: 500, size: 10.0, tracking: 0.0, uppercase: false, ink: Some(super::Ink::TextMuted) };
pub const STRIP_NAME_BASELINE: f32 = 6.0;
pub const STRIP_NAME_EDGES: [f32; 2] = [18.0, 20.0];
/// A bypassed band's response: its dash.
pub const STRIP_DASH: [f32; 2] = [3.0, 3.0];
/// The words at the crossovers' spacing stop and the box knocked out behind them.
pub const STOP_LABEL: &str = "1 oct min";
pub const STOP_KNOCKOUT: [f32; 2] = [56.0, 12.0];
/// The crossovers' defaults (the frequency strip's handles).
pub const CROSSOVER_DEFAULTS: [f32; 2] = [90.0, 2500.0];
/// Band detail's panel: its padding (top, sides, bottom), its distance under the bar, the legend's
/// column under the main column, a knob's slot, and the cards with their radius, padding (top,
/// bottom), the name's inset and the gap under it.
pub const DETAIL_PADDING: [f32; 3] = [12.0, 16.0, 14.0];
pub const DETAIL_GAP: f32 = 12.0;
pub const DETAIL_LEGEND: f32 = 196.0;
pub const DETAIL_SLOT: f32 = 56.0;
pub const DETAIL_CARD_RADIUS: f32 = 6.0;
pub const DETAIL_CARD_PADDING: [f32; 2] = [8.0, 4.0];
pub const DETAIL_NAME_INSET: f32 = 10.0;
pub const DETAIL_NAME_GAP: f32 = 4.0;
/// The note row a refused edit opens under the hero.
pub const NOTE_ROW: f32 = 24.0;

/// Color names and roles the panel draws by name.
pub const HEADER_NAME: &str = "label.section";
pub const HEADER_RANGE: &str = "readout.display";
pub const GC_GRID: &str = "line.inset";
pub const GC_WELL: &str = "surface.inset";
pub const GC_WELL_LINE: &str = "line.inset";
pub const GC_CENTER: &str = "line.strong";
pub const TM_GRID_COLOR: &str = "line.inset";
pub const TM_LABEL_FONT: &str = "readout.axis";
pub const TM_WELL: &str = "surface.inset";
pub const TM_WELL_LINE: &str = "line.inset";
pub const DIVIDER: &str = "line";
pub const DETAIL_SUB_LABEL: &str = "label.caption";
pub const DIM: &str = "alpha.disabledSection";
/// The factory preset a fresh insert is and names (#816: a new instance applies no dynamics).
pub const DEFAULT_PRESET: &str = "Neutral";
/// The neutral hint in the hero's label row after `BANDS` (#816), and its gap after the label.
pub const NEUTRAL_HINT: &str = "No dynamics applied · Raise Depth to begin";
pub const NEUTRAL_HINT_GAP: f32 = 12.0;
/// The aggressive factory preset, recalled only deliberately (#816: not yet tuned or qualified).
pub const FACTORY_PRESET: &str = "Over the top";
pub const NOTE: &str = "accepted 2026-11-10; refined 2026-12-10, decided by the maintainer: the threshold meter, the crossover handles on the frequency strip with the band responses, totalGain and the Devices pane card";
/// Band detail always reserves the knobs' sub-label row (`detail/reserveSubLabel`).
pub const DETAIL_RESERVE_SUB_LABEL: bool = true;

/// Every number, by its path in `multibandDynamics`.
pub const METRICS: &[(&str, f32)] = &[
    ("designWidth", DESIGN_WIDTH),
    ("columns/main", MAIN),
    ("columns/mainGap", MAIN_GAP),
    ("columns/io", IO),
    ("columns/band", BAND),
    ("columns/crossover", CROSSOVER),
    ("columns/out", OUT),
    ("mainSlot", MAIN_SLOT),
    ("mainSlotGap", MAIN_SLOT_GAP),
    ("mainFirstRowTop", MAIN_FIRST_ROW_TOP),
    ("labelRow/height", LABEL_ROW),
    ("labelRow/gap", LABEL_ROW_GAP),
    ("labelRow/metersLabelGap", METERS_LABEL_GAP),
    ("bandHeader/height", HEADER),
    ("bandHeader/gap", HEADER_GAP),
    ("bandHeader/solo", SOLO),
    ("bandHeader/power", POWER),
    ("bandHeader/powerGlyph", POWER_GLYPH),
    ("strip/gap", STRIP_GAP),
    ("strip/bandName/font/weight", 500.0),
    ("strip/bandName/font/size", STRIP_NAME.size),
    ("strip/bandName/baselineFromBottom", STRIP_NAME_BASELINE),
    ("strip/bandName/edgeLeft", STRIP_NAME_EDGES[0]),
    ("strip/bandName/edgeRight", STRIP_NAME_EDGES[1]),
    ("strip/bypassedDash/0", STRIP_DASH[0]),
    ("strip/bypassedDash/1", STRIP_DASH[1]),
    ("strip/defaults/0", CROSSOVER_DEFAULTS[0]),
    ("strip/defaults/1", CROSSOVER_DEFAULTS[1]),
    ("strip/stopKnockout/0", STOP_KNOCKOUT[0]),
    ("strip/stopKnockout/1", STOP_KNOCKOUT[1]),
    ("meterTop", METER_TOP),
    ("meterHeight", METER_HEIGHT),
    ("meterGroup/width", GROUP_W),
    ("meterGroup/height", GROUP_H),
    ("meterGroup/wellTop", WELL_TOP),
    ("meterGroup/clipTop", CLIP_TOP),
    ("knobRowGap", KNOB_ROW_GAP),
    ("gainChange/width", GC_WIDTH),
    ("gainChange/rangeDb", GC_RANGE_DB),
    ("gainChange/gridDb/0", GC_GRID_DB[0]),
    ("gainChange/gridDb/1", GC_GRID_DB[1]),
    ("gainChange/center/width", GC_CENTER_WIDTH),
    ("gainChange/center/overhang", GC_CENTER_OVERHANG),
    ("gainChange/hold/alpha", GC_HOLD_ALPHA),
    ("gainChange/hold/height", GC_HOLD_HEIGHT),
    ("gainChange/hold/holdMs", GC_HOLD_MS),
    ("gainChange/overRange/height", GC_OVER_RANGE_HEIGHT),
    ("gainChange/labels/0", GC_LABELS[0]),
    ("gainChange/labels/1", GC_LABELS[1]),
    ("gainChange/labels/2", GC_LABELS[2]),
    ("gainChange/labels/3", GC_LABELS[3]),
    ("gainChange/labels/4", GC_LABELS[4]),
    ("gainChange/labelColumn", GC_LABEL_COLUMN),
    ("gainChange/labelGap", GC_LABEL_GAP),
    ("gainChange/readoutColumn", GC_READOUT_COLUMN),
    ("gainChange/readoutGap", GC_READOUT_GAP),
    ("gainChange/gapToThreshold", GC_GAP_TO_THRESHOLD),
    ("thresholdMeter/valueColumn", TM_VALUE_COLUMN),
    ("thresholdMeter/valueGap", TM_VALUE_GAP),
    ("thresholdMeter/width", TM_WIDTH),
    ("thresholdMeter/height", TM_HEIGHT),
    ("thresholdMeter/scaleGap", TM_SCALE_GAP),
    ("thresholdMeter/scaleColumn", TM_SCALE_COLUMN),
    ("thresholdMeter/rangeDb/0", TM_RANGE_DB[0]),
    ("thresholdMeter/rangeDb/1", TM_RANGE_DB[1]),
    ("thresholdMeter/grid/0", TM_GRID[0]),
    ("thresholdMeter/grid/1", TM_GRID[1]),
    ("thresholdMeter/grid/2", TM_GRID[2]),
    ("thresholdMeter/grid/3", TM_GRID[3]),
    ("thresholdMeter/labels/0", TM_LABELS[0]),
    ("thresholdMeter/labels/1", TM_LABELS[1]),
    ("thresholdMeter/labels/2", TM_LABELS[2]),
    ("thresholdMeter/labels/3", TM_LABELS[3]),
    ("thresholdMeter/labels/4", TM_LABELS[4]),
    ("thresholdMeter/labels/5", TM_LABELS[5]),
    ("thresholdMeter/radius", TM_RADIUS),
    ("thresholdMeter/input/alpha", TM_INPUT_ALPHA),
    ("thresholdMeter/output/width", TM_OUTPUT_WIDTH),
    ("thresholdMeter/hold/height", TM_HOLD_HEIGHT),
    ("thresholdMeter/hold/holdMs", TM_HOLD_MS),
    ("thresholdMeter/clipCell", TM_CLIP_CELL),
    ("thresholdMeter/clipGap", TM_CLIP_GAP),
    ("thresholdMeter/handle/width", HANDLE_WIDTH),
    ("thresholdMeter/handle/hoverWidth", HANDLE_HOVER_WIDTH),
    ("thresholdMeter/handle/overhang", HANDLE_OVERHANG),
    ("thresholdMeter/handle/tab/0", HANDLE_TAB[0]),
    ("thresholdMeter/handle/tab/1", HANDLE_TAB[1]),
    ("thresholdMeter/handle/tabRadius", HANDLE_TAB_RADIUS),
    ("thresholdMeter/handle/mark/size/0", HANDLE_MARK[0]),
    ("thresholdMeter/handle/mark/size/1", HANDLE_MARK[1]),
    ("thresholdMeter/handle/mark/stroke", HANDLE_MARK_STROKE),
    ("thresholdMeter/handle/hit", HANDLE_HIT),
    ("thresholdMeter/handle/valueBaseline", HANDLE_VALUE_BASELINE),
    ("thresholdMeter/handle/valueMinPitch", HANDLE_VALUE_MIN_PITCH),
    ("thresholdMeter/handle/dragDbPerPoint", HANDLE_DB_PER_POINT),
    ("thresholdMeter/handle/fine", HANDLE_FINE),
    ("thresholdMeter/handle/step", HANDLE_STEP_DB),
    ("thresholdMeter/handle/keyStepDb", HANDLE_KEY_DB[0]),
    ("thresholdMeter/handle/keyStepFineDb", HANDLE_KEY_DB[1]),
    ("thresholdMeter/handle/wheelDb", HANDLE_WHEEL_DB[0]),
    ("thresholdMeter/handle/wheelFineDb", HANDLE_WHEEL_DB[1]),
    ("thresholdMeter/chevron/size/0", ZONE_CHEVRON[0]),
    ("thresholdMeter/chevron/size/1", ZONE_CHEVRON[1]),
    ("thresholdMeter/chevron/stroke", ZONE_CHEVRON_STROKE),
    ("thresholdMeter/chevron/inset", ZONE_CHEVRON_INSET),
    ("thresholdMeter/chevron/minZone", ZONE_CHEVRON_MIN),
    ("ratioLine/gap", RATIO_GAP),
    ("ratioLine/height", RATIO_HEIGHT),
    ("ioMeter/channels", IO_CHANNELS),
    ("ioMeter/width", IO_WIDTH),
    ("ioMeter/gap", IO_GAP),
    ("ioMeter/labelColumn", IO_LABEL_COLUMN),
    ("ioMeter/top", IO_TOP),
    ("totalGain/gap", TOTAL_GAP),
    ("totalGain/height", TOTAL_HEIGHT),
    ("totalGain/smoothingMs", TOTAL_SMOOTHING_MS),
    ("totalGain/hideBelowDb", TOTAL_HIDE_BELOW_DB),
    ("crossover/dividerBottomInset", DIVIDER_BOTTOM_INSET),
    ("crossover/defaults/0", CROSSOVER_DEFAULTS[0]),
    ("crossover/defaults/1", CROSSOVER_DEFAULTS[1]),
    ("detail/knobSlot", DETAIL_SLOT),
    ("detail/legendColumn", DETAIL_LEGEND),
    ("detail/gap", DETAIL_GAP),
    ("detail/padding/0", DETAIL_PADDING[0]),
    ("detail/padding/1", DETAIL_PADDING[1]),
    ("detail/padding/2", DETAIL_PADDING[2]),
    ("detail/padding/3", DETAIL_PADDING[1]),
    ("detail/card/radius", DETAIL_CARD_RADIUS),
    ("detail/card/padding/0", DETAIL_CARD_PADDING[0]),
    ("detail/card/padding/1", 0.0),
    ("detail/card/padding/2", DETAIL_CARD_PADDING[1]),
    ("detail/card/padding/3", 0.0),
    ("detail/card/nameInset", DETAIL_NAME_INSET),
    ("detail/card/nameGap", DETAIL_NAME_GAP),
    ("noteRow", NOTE_ROW),
    ("neutralHint/gap", NEUTRAL_HINT_GAP),
    ("card/width", 268.0),
    ("card/controlColumn", 56.0),
    ("card/controlGap", 4.0),
    ("card/meterHeight", 110.0),
    ("card/meterTop", 12.0),
    ("card/meterGap", 2.0),
    ("card/readoutColumn", 30.0),
    ("card/readoutGap", 2.0),
    ("card/readoutFont/weight", 500.0),
    ("card/readoutFont/size", 9.0),
    ("card/labelColumn", 22.0),
    ("card/labelColumnOther", 4.0),
    ("card/labels/0", 24.0),
    ("card/labels/1", 0.0),
    ("card/labels/2", -24.0),
    ("card/bandLetter/font/weight", 600.0),
    ("card/bandLetter/font/size", 10.0),
    ("card/bandLetter/inset", 6.0),
    ("card/crossoverLine/gap", 4.0),
];

/// Every string, by its path in `multibandDynamics`.
pub const STRINGS: &[(&str, &str)] = &[
    ("note", NOTE),
    ("bandHeader/name", HEADER_NAME),
    ("bandHeader/range", HEADER_RANGE),
    ("strip/bandName/font/font", "mono"),
    ("strip/bandName/color", "text.muted"),
    ("strip/soloed", "text"),
    ("strip/stopLabel", STOP_LABEL),
    ("gainChange/grid", GC_GRID),
    ("gainChange/well", GC_WELL),
    ("gainChange/wellLine", GC_WELL_LINE),
    ("gainChange/center/color", GC_CENTER),
    ("gainChange/boost", "mod"),
    ("gainChange/reduction", "mod"),
    ("gainChange/hold/color", "text"),
    ("gainChange/overRange/color", "text"),
    ("gainChange/readoutIdle", "text.faint"),
    ("thresholdMeter/gridColor", TM_GRID_COLOR),
    ("thresholdMeter/labelFont", TM_LABEL_FONT),
    ("thresholdMeter/well", TM_WELL),
    ("thresholdMeter/wellLine", TM_WELL_LINE),
    ("thresholdMeter/input/fill", "ink.ghost"),
    ("thresholdMeter/output/fill", "meter.ok"),
    ("thresholdMeter/hold/color", "text"),
    ("thresholdMeter/handle/color", "signal"),
    ("thresholdMeter/handle/mark/color", "surface.inset"),
    ("thresholdMeter/handle/tieRule", "at or above the tie point: Down Threshold; below: Up Threshold"),
    ("thresholdMeter/handle/valueFont", "value"),
    ("thresholdMeter/zone/fill", "mod"),
    ("thresholdMeter/zone/alpha", "alpha.modBand"),
    ("thresholdMeter/chevron/color", "mod"),
    ("ratioLine/font", "readout.display"),
    ("ratioLine/hover", "text.muted"),
    ("totalGain/label", "label.caption"),
    ("totalGain/number", "value"),
    ("crossover/divider", DIVIDER),
    ("crossover/control", "frequencyStrip handle"),
    ("ballistics/options/0", "peak"),
    ("ballistics/options/1", "avg"),
    ("ballistics/default", "peak"),
    ("ballistics/peak", "meter.ballistics.peak_falloff"),
    ("ballistics/avg", "meter.ballistics.vu"),
    ("detail/knob", "S"),
    ("detail/card/edge", "line.inset"),
    ("detail/subLabel", DETAIL_SUB_LABEL),
    ("card/readoutFont/font", "mono"),
    ("card/ballistics", "peak"),
    ("card/bandLetter/font/font", "sans"),
    ("card/bandLetter/color", "text.muted"),
    ("card/crossoverLine/font", "readout.display"),
    ("dim", DIM),
    ("defaultPreset", DEFAULT_PRESET),
    ("neutralHint/text", NEUTRAL_HINT),
    ("neutralHint/font", "label.caption"),
    ("neutralHint/color", "text.faint"),
    ("factoryPreset", FACTORY_PRESET),
];

/// The paths in `multibandDynamics`, `frequencyAxis` and `frequencyStrip` whose string is a color
/// token of the theme (the drift test checks each names one).
pub const COLOR_PATHS: &[&str] = &[
    "neutralHint/color",
    "strip/bandName/color",
    "strip/soloed",
    "gainChange/grid",
    "gainChange/well",
    "gainChange/wellLine",
    "gainChange/center/color",
    "gainChange/boost",
    "gainChange/reduction",
    "gainChange/hold/color",
    "gainChange/overRange/color",
    "gainChange/readoutIdle",
    "thresholdMeter/gridColor",
    "thresholdMeter/well",
    "thresholdMeter/wellLine",
    "thresholdMeter/input/fill",
    "thresholdMeter/output/fill",
    "thresholdMeter/hold/color",
    "thresholdMeter/handle/color",
    "thresholdMeter/handle/mark/color",
    "thresholdMeter/zone/fill",
    "thresholdMeter/chevron/color",
    "ratioLine/hover",
    "crossover/divider",
    "detail/card/edge",
    "card/bandLetter/color",
];
