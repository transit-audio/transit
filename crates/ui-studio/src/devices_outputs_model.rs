//! The hosted instrument's Outputs button without a window (ADR 0068 decision 7, #365; design
//! language: Device chain › Outputs button, Application chrome › Buttons › Menu button, Menus and
//! popups › Direction from the bottom pane): what its face and its hover say in each state, where
//! its list opens and how many output rows it shows, and how the arrow keys move in that list.
//! Pure functions, so every state and every geometry is tested without drawing.

use egui::{Rect, pos2, vec2};

/// The most output rows the list shows before it scrolls.
pub(crate) const MAX_ROWS: usize = 12;

/// The fewest output rows the room above the button must hold; with less the list opens below.
pub(crate) const MIN_ROWS_ABOVE: usize = 3;

/// The margin the list keeps from the window content's top (and bottom, when it opens below).
pub(crate) const WINDOW_MARGIN: f32 = 4.0;

/// The list's width (as built).
pub(crate) const LIST_WIDTH: f32 = 260.0;

/// What the button says and whether it opens its list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Face {
    /// The text on the button's face.
    pub text: String,
    /// Its hover: what it offers, or why it is unavailable.
    pub hover: String,
    /// It opens its list. Unavailable: the unavailable look, the reason on hover, no list.
    pub available: bool,
}

/// What the instrument and its outputs are now.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Outputs<'a> {
    /// The plug-in's name ("Drum Machine").
    pub plugin: &'a str,
    /// The source track's name ("Drums").
    pub source: &'a str,
    /// The extra outputs the live instance declares (0 when the host reports none).
    pub total: usize,
    /// The tracks that take one of those outputs, in output order.
    pub takers: &'a [String],
    /// The source track is frozen: it plays its render and the plug-in is off.
    pub frozen: bool,
    /// The tracks whose route still names this source's outputs, for a plug-in that declares
    /// none now (missing, failed or refused): they wait for it.
    pub receivers: &'a [String],
}

/// "outputs" or "output".
fn outputs_noun(n: usize) -> &'static str {
    if n == 1 { "output" } else { "outputs" }
}

/// Up to three names as a list ("A, B, C"); more: the first two, then "and N more".
fn taken_list(names: &[String]) -> String {
    if names.len() > 3 { format!("{}, {} and {} more", names[0], names[1], names.len() - 2) } else { names.join(", ") }
}

/// Names joined as a sentence ("A", "A and B", "A, B and C"); more than three: the first two,
/// then "and N more".
fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        _ if names.len() > 3 => taken_list(names),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The button's face and hover for `o`, or `None` when the card has no button (the plug-in
/// declares no extra output and no track waits for one).
pub(crate) fn face(o: &Outputs<'_>) -> Option<Face> {
    let (plugin, source, total) = (o.plugin, o.source, o.total);
    if total == 0 {
        if o.receivers.is_empty() {
            return None;
        }
        let n = o.receivers.len();
        let (waits, plays) = if n == 1 { ("waits", "plays") } else { ("wait", "play") };
        return Some(Face {
            text: format!("Feeds {n} {}", if n == 1 { "track" } else { "tracks" }),
            hover: format!(
                "{plugin} is not loaded, so its outputs are silent. {} {waits} for it and {plays} again when it loads.",
                and_list(o.receivers)
            ),
            available: false,
        });
    }
    let free_text = format!("{total} extra {}", outputs_noun(total));
    if o.frozen {
        return Some(Face {
            text: free_text,
            hover: format!("{source} is frozen: it plays its render and {plugin} is off. Unfreeze it to give an output its own track."),
            available: false,
        });
    }
    let taken = o.takers.len();
    let (text, hover) = if taken == 0 {
        let hover = if total == 1 {
            format!("{plugin} has 1 output besides its main one. Give it its own track: a new aux track after {source} takes it.")
        } else {
            format!(
                "{plugin} has {total} outputs besides its main one. Choose one to give it its own track: a new aux track after {source} takes it."
            )
        };
        (free_text, hover)
    } else if taken >= total {
        let text = if total == 1 { "Extra output in use".to_string() } else { format!("All {total} outputs in use") };
        (text, format!("Every extra output of {plugin} has its own track. The list shows which track takes each."))
    } else {
        let have = if taken == 1 { "has its own track" } else { "have their own tracks" };
        (
            format!("{} of {total} outputs free", total - taken),
            format!("{taken} of {plugin}'s {total} extra outputs {have}: {}. Choose a free one to give it a track.", taken_list(o.takers)),
        )
    };
    Some(Face { text, hover, available: true })
}

/// Where the list opens and how many output rows it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ListPlace {
    /// It opens upward (its bottom edge the gap above the button's top); else below the button.
    pub above: bool,
    /// The output rows shown at once; the rest scroll.
    pub rows: usize,
    /// The list's rectangle (its frame included).
    pub rect: Rect,
}

/// The list's own measures: what a row and the parts around the rows take.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ListMetrics {
    /// One output row's height.
    pub row: f32,
    /// The space between two rows, and between the note line and the first row.
    pub spacing: f32,
    /// The note line's height.
    pub note: f32,
    /// The popup's padding and its edge, on one side.
    pub frame: f32,
    /// The gap between the button and the list.
    pub gap: f32,
    /// The list's width.
    pub width: f32,
}

impl ListMetrics {
    /// The height of the list showing `rows` output rows.
    pub(crate) fn height(&self, rows: usize) -> f32 {
        let rows_h = if rows == 0 { 0.0 } else { rows as f32 * self.row + (rows - 1) as f32 * self.spacing };
        2.0 * self.frame + self.note + self.spacing + rows_h
    }

    /// How many output rows fit in `room` (at most `outputs` and [`MAX_ROWS`]).
    fn rows_in(&self, room: f32, outputs: usize) -> usize {
        let fixed = 2.0 * self.frame + self.note + self.spacing;
        let fit = ((room - fixed + self.spacing) / (self.row + self.spacing)).floor().max(0.0) as usize;
        fit.min(outputs).min(MAX_ROWS)
    }
}

/// The list of `outputs` rows opened from `button` in a window whose content is `window`, drawn at
/// `ppp` pixels per point: upward, its bottom-left corner the gap above the button's top-left,
/// showing as many rows as fit above (at most [`MAX_ROWS`]); below the button only when fewer than
/// [`MIN_ROWS_ABOVE`] rows (or all the outputs, when there are fewer) fit above. The edge that faces
/// the button sits on the first whole pixel at least the gap away from it (the popup is drawn on
/// whole pixels, and a button on a half pixel must not narrow the gap).
pub(crate) fn list_place(button: Rect, window: Rect, outputs: usize, m: &ListMetrics, ppp: f32) -> ListPlace {
    let bottom = ((button.min.y - m.gap) * ppp).floor() / ppp;
    let room_above = bottom - window.min.y - WINDOW_MARGIN;
    let above = m.rows_in(room_above, outputs);
    if above >= MIN_ROWS_ABOVE.min(outputs) {
        let h = m.height(above);
        let rect = Rect::from_min_size(pos2(button.min.x, bottom - h), vec2(m.width, h));
        return ListPlace { above: true, rows: above, rect };
    }
    let top = ((button.max.y + m.gap) * ppp).ceil() / ppp;
    let rows = m.rows_in(window.max.y - WINDOW_MARGIN - top, outputs);
    let rect = Rect::from_min_size(pos2(button.min.x, top), vec2(m.width, m.height(rows)));
    ListPlace { above: false, rows, rect }
}

/// The row the keyboard lands on from `current` with an arrow key (`down` or up), among the rows
/// `free` says can be picked: the next free one that way, staying at the last one at either end.
/// From no row: Down lands on the first free row, Up on the last. `None` when no row is free.
pub(crate) fn key_step(free: &[bool], current: Option<usize>, down: bool) -> Option<usize> {
    let picks: Vec<usize> = free.iter().enumerate().filter(|(_, f)| **f).map(|(i, _)| i).collect();
    let (first, last) = (*picks.first()?, *picks.last()?);
    let Some(at) = current else { return Some(if down { first } else { last }) };
    let next = if down { picks.iter().copied().find(|&i| i > at) } else { picks.iter().rev().copied().find(|&i| i < at) };
    Some(next.unwrap_or(if picks.contains(&at) {
        at
    } else if down {
        last
    } else {
        first
    }))
}

/// The row the keyboard starts on when the list opens from the keyboard: the first free one.
pub(crate) fn key_start(free: &[bool]) -> Option<usize> {
    free.iter().position(|f| *f)
}
