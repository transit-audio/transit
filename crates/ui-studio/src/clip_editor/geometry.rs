//! The audio editor's geometry, free of egui so it is tested as numbers (ADR 0067 decisions 4.2,
//! 4.5, 4.6 and 6.2): the stack's strips and the channel lanes at a pane height, the narrow
//! header's order of giving way, and the status tags' fold.

use crate::tokens::clip_editor as ce;

/// The header band at the top of the pane (the piano roll's, `keys::HEADER_BAND_H`).
pub const HEADER: f32 = crate::keys::HEADER_BAND_H;
/// The most lanes drawn one per channel; a wider source draws one overlaid lane (decision 4.5).
pub const MAX_LANES: usize = 8;

/// One channel lane: its allocation in the well (the separator above it and its midline are
/// painted inside it), whether its label is drawn, and its names.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Lane {
    pub top: f32,
    pub height: f32,
    /// The label drawn 6 in from the lane's top left (`L`, `R` or the channel number), when the
    /// lane is tall enough and the source is not mono.
    pub label: Option<String>,
    /// The channel's name for the tooltip and the accessible name (`Channel 3 of 8`).
    pub name: String,
}

/// The stack under the header, top to bottom, as offsets from the pane's top edge.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Stack {
    pub brace: (f32, f32),
    pub ruler: (f32, f32),
    /// The cue strip, when it shows.
    pub cue: Option<(f32, f32)>,
    /// The source has cue points and the strip is hidden because the pane is too short.
    pub cue_hidden: bool,
    pub region: (f32, f32),
    pub well: (f32, f32),
    pub source: (f32, f32),
    pub lanes: Vec<Lane>,
    /// More than eight channels: one overlaid lane (and the `N ch` tag).
    pub overlaid: bool,
}

/// The stack of a pane `pane` points tall for a source of `channels` channels; `cues` when the
/// source has cue points (slice 9 reads them; until then no source has any).
pub fn stack(pane: f32, channels: usize, cues: bool) -> Stack {
    let channels = channels.max(1);
    let overlaid = channels > MAX_LANES;
    let n = if overlaid { 1 } else { channels };
    let brace = (HEADER, HEADER + ce::BRACE_STRIP_HEIGHT);
    let ruler = (brace.1, brace.1 + ce::BAR_RULER_HEIGHT);
    let fixed = HEADER + ce::BRACE_STRIP_HEIGHT + ce::BAR_RULER_HEIGHT + ce::REGION_STRIP_HEIGHT + ce::SOURCE_RULER_HEIGHT;
    // The cue strip shows only while the well keeps at least max(24, 8 × lanes) after it.
    let keep = (ce::LANE_MIN_HEIGHT * n as f32).max(24.0);
    let room = pane - fixed - ce::CUE_STRIP_HEIGHT >= keep;
    let cue = (cues && room).then_some((ruler.1, ruler.1 + ce::CUE_STRIP_HEIGHT));
    let region_top = cue.map_or(ruler.1, |c| c.1);
    let region = (region_top, region_top + ce::REGION_STRIP_HEIGHT);
    let source = (pane - ce::SOURCE_RULER_HEIGHT, pane);
    let well = (region.1, source.0.max(region.1));
    let h = (well.1 - well.0) / n as f32;
    let labels = n > 1 && h >= ce::LANE_LABEL_MIN_HEIGHT;
    let lanes = (0..n)
        .map(|k| Lane {
            top: well.0 + h * k as f32,
            height: h,
            label: labels.then(|| lane_label(k, n)),
            name: lane_name(k, n, overlaid.then_some(channels)),
        })
        .collect();
    Stack { brace, ruler, cue, cue_hidden: cues && !room, region, well, source, lanes, overlaid }
}

/// `L` and `R` for a stereo source, else the channel's number from 1.
pub fn lane_label(k: usize, n: usize) -> String {
    match (n, k) {
        (2, 0) => "L".into(),
        (2, _) => "R".into(),
        _ => (k + 1).to_string(),
    }
}

/// The lane's tooltip and accessible name.
pub fn lane_name(k: usize, n: usize, overlaid: Option<usize>) -> String {
    match (overlaid, n, k) {
        (Some(c), ..) => format!("All {c} channels, overlaid"),
        (None, 2, 0) => "Channel 1 of 2, left".into(),
        (None, 2, _) => "Channel 2 of 2, right".into(),
        (None, n, k) => format!("Channel {} of {n}", k + 1),
    }
}

/// What the header shows after its chip, once the narrow-header rule has run (decision 4.2).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct HeaderFit {
    /// The clip name as drawn (elided), empty when only the chip is left.
    pub name: String,
    /// The file line as drawn (elided), `None` when it has disappeared.
    pub file: Option<String>,
    /// The Zoom to Clip button is shown.
    pub zoom: bool,
}

/// The ellipsis every elided text ends in.
pub const ELLIPSIS: char = '…';

/// The first `k` characters of `s` and an ellipsis (`s` itself when it has `k` or fewer).
pub fn first_chars(s: &str, k: usize) -> String {
    if s.chars().count() <= k { s.to_string() } else { s.chars().take(k).chain(std::iter::once(ELLIPSIS)).collect() }
}

/// Fits the header's name, file line and Zoom to Clip into `room` points (from the chip's right
/// to the Snap menu's left; `gap` between items, `zoom_w` the button's width), in the order of
/// decision 4.2, each step fully before the next: the file line elides from its file name, then
/// from its format, then disappears; the name elides to its first 12 characters; Zoom to Clip
/// hides; the name elides further, down to nothing. `name_w` and `line_w` give the width of a
/// name and of a file line in their own type roles. With no file name there is no file line.
#[allow(clippy::too_many_arguments)]
pub fn fit_header(
    room: f32,
    gap: f32,
    zoom_w: f32,
    name: &str,
    file_name: &str,
    rest: &str,
    name_w: &dyn Fn(&str) -> f32,
    line_w: &dyn Fn(&str) -> f32,
) -> HeaderFit {
    let fits = |name: &str, file: Option<&str>, zoom: bool| {
        let mut w = name_w(name);
        if let Some(f) = file {
            w += gap + line_w(f);
        }
        if zoom {
            w += gap + zoom_w;
        }
        w <= room
    };
    let done = |name: &str, file: Option<String>, zoom: bool| HeaderFit { name: name.to_string(), file, zoom };
    let line = |f: &str| if rest.is_empty() { f.to_string() } else { format!("{f} · {rest}") };
    // The file line, its file name eliding a character at a time down to the ellipsis alone.
    let n = file_name.chars().count();
    let lines = if file_name.is_empty() { 0 } else { n + 1 };
    for k in (0..lines).rev() {
        let f = if k == n { file_name.to_string() } else { first_chars(file_name, k) };
        let f = if k == 0 { ELLIPSIS.to_string() } else { f };
        let text = line(&f);
        if fits(name, Some(&text), true) {
            return done(name, Some(text), true);
        }
    }
    // Then from its format: the rest elides from its end.
    let tail = line(&ELLIPSIS.to_string());
    let m = if file_name.is_empty() { 0 } else { tail.chars().count() };
    for k in (2..m).rev() {
        let text = first_chars(&tail, k);
        if fits(name, Some(&text), true) {
            return done(name, Some(text), true);
        }
    }
    // The file line is gone; the name, whole, then at its first 12 characters.
    if fits(name, None, true) {
        return done(name, None, true);
    }
    let twelve = first_chars(name, 12);
    if fits(&twelve, None, true) {
        return done(&twelve, None, true);
    }
    // Zoom to Clip hides (Z still zooms to the clip).
    if fits(&twelve, None, false) {
        return done(&twelve, None, false);
    }
    // The name elides further, down to the chip alone.
    for k in (1..12.min(name.chars().count())).rev() {
        let short = first_chars(name, k);
        if fits(&short, None, false) {
            return done(&short, None, false);
        }
    }
    done("", None, false)
}

/// Which status tags are drawn and which fold into `+n` (decision 6.2): `tags` in priority order,
/// highest first; as many as fit in `half` (half the well's width) are drawn, at most three, the
/// highest rightmost; the rest fold. `width` gives a tag's drawn width and `gap` sits between tags.
pub fn fold_tags<'a>(tags: &'a [String], half: f32, gap: f32, width: &dyn Fn(&str) -> f32) -> (&'a [String], &'a [String]) {
    let mut used = 0.0;
    let mut shown = 0;
    for t in tags.iter().take(3) {
        let w = width(t) + if shown > 0 { gap } else { 0.0 };
        if used + w > half {
            break;
        }
        used += w;
        shown += 1;
    }
    tags.split_at(shown)
}
