//! The shared log frequency axis (`frequencyAxis` in tokens.json) and the frequency strip
//! (`frequencyStrip`): one axis definition for every frequency display (the Multiband Dynamics
//! strip first, #448; the Parametric EQ's display well, #233), and the strip's well, handles,
//! value tags, spacing stop and stored-value outline (README, Components > Frequency strip).
//! Checked both ways by the drift test.

/// The axis (`frequencyAxis`): 20 Hz to 20 kHz, three decades.
pub mod axis {
    pub const MIN_HZ: f32 = 20.0;
    pub const MAX_HZ: f32 = 20_000.0;
    /// The grid lines, in Hz.
    pub const LINES: [f32; 10] = [20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0];
    /// The labels under the plot: each line's frequency and its text.
    pub const LABELS: [(f32, &str); 10] = [
        (20.0, "20"),
        (50.0, "50"),
        (100.0, "100"),
        (200.0, "200"),
        (500.0, "500"),
        (1000.0, "1k"),
        (2000.0, "2k"),
        (5000.0, "5k"),
        (10_000.0, "10k"),
        (20_000.0, "20k"),
    ];
    pub const NOTE: &str = "one log frequency axis for every frequency display (the frequency strip, the Parametric EQ's display well): x = left + 1 + log10(f / 20) / 3 * (width - 2) inside the plot's 1 px edge";
    pub const GRID: &str = "grid";
    pub const LABEL_FONT: &str = "readout.axis";
    pub const ALIGN_FIRST: &str = "left";
    pub const ALIGN_LAST: &str = "right";
    pub const ALIGN_OTHERS: &str = "center";

    /// Every number, by its path in `frequencyAxis`.
    pub const METRICS: &[(&str, f32)] = &[
        ("minHz", MIN_HZ),
        ("maxHz", MAX_HZ),
        ("lines/0", LINES[0]),
        ("lines/1", LINES[1]),
        ("lines/2", LINES[2]),
        ("lines/3", LINES[3]),
        ("lines/4", LINES[4]),
        ("lines/5", LINES[5]),
        ("lines/6", LINES[6]),
        ("lines/7", LINES[7]),
        ("lines/8", LINES[8]),
        ("lines/9", LINES[9]),
        ("labels/0/0", LABELS[0].0),
        ("labels/1/0", LABELS[1].0),
        ("labels/2/0", LABELS[2].0),
        ("labels/3/0", LABELS[3].0),
        ("labels/4/0", LABELS[4].0),
        ("labels/5/0", LABELS[5].0),
        ("labels/6/0", LABELS[6].0),
        ("labels/7/0", LABELS[7].0),
        ("labels/8/0", LABELS[8].0),
        ("labels/9/0", LABELS[9].0),
    ];

    /// Every string, by its path in `frequencyAxis`.
    pub const STRINGS: &[(&str, &str)] = &[
        ("note", NOTE),
        ("grid", GRID),
        ("labels/0/1", LABELS[0].1),
        ("labels/1/1", LABELS[1].1),
        ("labels/2/1", LABELS[2].1),
        ("labels/3/1", LABELS[3].1),
        ("labels/4/1", LABELS[4].1),
        ("labels/5/1", LABELS[5].1),
        ("labels/6/1", LABELS[6].1),
        ("labels/7/1", LABELS[7].1),
        ("labels/8/1", LABELS[8].1),
        ("labels/9/1", LABELS[9].1),
        ("labelFont", LABEL_FONT),
        ("labelAlign/first", ALIGN_FIRST),
        ("labelAlign/last", ALIGN_LAST),
        ("labelAlign/others", ALIGN_OTHERS),
    ];
}

/// The strip (`frequencyStrip`): its plot and label row, the response lines, the handles, the
/// value tags, the spacing stop and the stored-value outline.
pub mod strip {
    /// The plot's height and the label row under it, the labels' baselines below the plot.
    pub const PLOT_HEIGHT: f32 = 44.0;
    pub const LABEL_ROW: f32 = 16.0;
    pub const LABEL_BASELINE: f32 = 12.0;
    pub const RADIUS: f32 = 6.0;
    /// A response line's width, its dB scale and the scale's distance inside the plot.
    pub const RESPONSE_WIDTH: f32 = 1.25;
    pub const RESPONSE_DB: [f32; 2] = [-30.0, 0.0];
    pub const RESPONSE_INSET: f32 = 6.0;
    /// A handle: its line at rest and under the pointer, its tab, the hit area each side, Shift's
    /// share of a drag, and a key's or a wheel notch's step in octaves with its fine one.
    pub const HANDLE_WIDTH: f32 = 2.0;
    pub const HANDLE_HOVER_WIDTH: f32 = 3.0;
    pub const HANDLE_TAB: [f32; 2] = [6.0, 10.0];
    pub const HANDLE_TAB_RADIUS: f32 = 1.0;
    pub const HANDLE_HIT: f32 = 8.0;
    pub const HANDLE_FINE: f32 = 0.1;
    pub const KEY_OCTAVES: [f32; 2] = [0.083333, 0.0104167];
    /// A value tag: its height, its top below the plot's, radius and side padding, its distance
    /// from the line, and what it keeps from the plot's right edge and from the next handle.
    pub const TAG_HEIGHT: f32 = 14.0;
    pub const TAG_TOP: f32 = 3.0;
    pub const TAG_RADIUS: f32 = 3.0;
    pub const TAG_PADDING: f32 = 3.0;
    pub const TAG_GAP: f32 = 6.0;
    pub const TAG_EDGE: f32 = 2.0;
    pub const TAG_NEIGHBOR: f32 = 3.0;
    /// The stop between two handles: its line, its dash, its height over the plot's bottom and its
    /// end ticks.
    pub const STOP_WIDTH: f32 = 1.0;
    pub const STOP_DASH: [f32; 2] = [3.0, 3.0];
    pub const STOP_FROM_BOTTOM: f32 = 17.0;
    pub const STOP_TICK: f32 = 6.0;
    /// The outline of a value set but not used: its stroke and its width.
    pub const GHOST_STROKE: f32 = 1.0;
    pub const GHOST_WIDTH: f32 = 3.0;
    pub const WELL: &str = "surface.inset";
    pub const WELL_LINE: &str = "line.inset";

    /// Every number, by its path in `frequencyStrip`.
    pub const METRICS: &[(&str, f32)] = &[
        ("plotHeight", PLOT_HEIGHT),
        ("labelRow", LABEL_ROW),
        ("labelBaseline", LABEL_BASELINE),
        ("radius", RADIUS),
        ("response/stroke", RESPONSE_WIDTH),
        ("response/rangeDb/0", RESPONSE_DB[0]),
        ("response/rangeDb/1", RESPONSE_DB[1]),
        ("response/inset", RESPONSE_INSET),
        ("handle/width", HANDLE_WIDTH),
        ("handle/hoverWidth", HANDLE_HOVER_WIDTH),
        ("handle/tab/0", HANDLE_TAB[0]),
        ("handle/tab/1", HANDLE_TAB[1]),
        ("handle/tabRadius", HANDLE_TAB_RADIUS),
        ("handle/hit", HANDLE_HIT),
        ("handle/fine", HANDLE_FINE),
        ("handle/keyStepOctaves", KEY_OCTAVES[0]),
        ("handle/keyStepFineOctaves", KEY_OCTAVES[1]),
        ("tag/height", TAG_HEIGHT),
        ("tag/top", TAG_TOP),
        ("tag/radius", TAG_RADIUS),
        ("tag/paddingX", TAG_PADDING),
        ("tag/gap", TAG_GAP),
        ("tag/edgeMargin", TAG_EDGE),
        ("tag/neighborMargin", TAG_NEIGHBOR),
        ("stop/width", STOP_WIDTH),
        ("stop/dash/0", STOP_DASH[0]),
        ("stop/dash/1", STOP_DASH[1]),
        ("stop/fromBottom", STOP_FROM_BOTTOM),
        ("stop/tick", STOP_TICK),
        ("stop/labelGap", 6.0),
        ("storedGhost/width", GHOST_STROKE),
        ("storedGhost/box", GHOST_WIDTH),
    ];

    /// Every string, by its path in `frequencyStrip` (color names and type roles).
    pub const STRINGS: &[(&str, &str)] = &[
        ("well", WELL),
        ("wellLine", WELL_LINE),
        ("response/color", "text.faint"),
        ("handle/color", "signal"),
        ("tag/font", "value"),
        ("tag/fill", "surface.inset"),
        ("stop/color", "text.faint"),
        ("stop/labelFont", "readout.axis"),
        ("stop/knockout", "surface.inset"),
        ("storedGhost/color", "text.faint"),
    ];
}
