//! The piano roll (key editor, plan 06 slice 3): a MIDI clip opened by a double-click in the
//! arrangement, shown in the bottom pane instead of the mixer and device chain (Ableton's clip
//! view). A tab strip in its header switches back; Ctrl+Alt+K toggles it; Escape closes it.
//!
//! No draw tool (Ableton): a double-click on empty grid adds a note. With one clip open, a
//! double-click on a note deletes it; with several, it focuses that note's clip. A click selects,
//! Shift-click adds, a drag on empty grid selects with a rubber band;
//! dragging notes moves them (Ctrl copies, Alt+Shift moves without snap), either edge resizes (Alt:
//! without snap), Alt+drag on a body or the velocity lane sets velocity. Every edit is a `midi.*` / `event.*` command, one undo step per gesture.
//! Notes are addressed by index and indices shift after each edit (plan 06, section 1), so the
//! selection is kept as note values and resolved to indices again before each command.
//! Zoom, scroll, snap, pane height, new-note velocity and the audition switch are view state: [`KeysPrefs`] in
//! [`crate::UiState`] and [`KeysState`] here, never the document.
//!
//! Several clips (#329): with more than one MIDI clip selected, opening one opens the first 16 in
//! track then time order; the status line reports any left out. The one opened is the foreground
//! clip when admitted: the roll's ticks are its ticks (so a single clip is exactly as
//! before), the others sit at their offsets from it, and a click on another clip's note makes that
//! clip the foreground. Edits across clips are one command per clip under one undo step; new notes
//! go to the clip whose span they are drawn in, the foreground first, and outside every clip they are
//! refused. Step entry, the controller lane, the loop ghosts and the clip-end handle are the
//! foreground's. N toggles Focus Mode (hold for momentary): the other clips dim and only the
//! foreground is edited.

pub(crate) mod view;
pub use view::{pane, switcher_panel};

mod also;
mod cc;
mod cc_entry;
pub use cc::LaneKind;
mod edit;
mod multi;
use multi::{Composite, Part};
mod pitch;
mod quantize;
pub use quantize::QuantizePrefs;
#[cfg(test)]
mod pitch_mode_tests;
mod rows;
mod scale;
#[cfg(test)]
mod scale_tests;
mod step;
pub use step::StepState;

use crate::StudioApp;
use crate::arrange::R4;
use crate::grid::{self, GridMode, GridView};
use crate::mixer::MenuItem;
use crate::theme::{self, TOKENS};
use egui::{Align2, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use transit_midi::Note;
use transit_model::{ClipContent, ClipId, Session, TrackId};
use transit_time::{Samples, TICKS_PER_QUARTER as PPQ};

/// Width of the keyboard column, heights of the pane's rows (points).
pub const KEY_W: f32 = 52.0;
/// The drag strip on the pane's top edge: it overlays the header band, above its controls.
const HANDLE_H: f32 = 4.0;
/// The header's painted band, from the pane's top line to the line under it. Every control in it
/// is centered on this band (#412); the drag strip sits over its top [`HANDLE_H`].
pub(crate) const HEADER_BAND_H: f32 = 33.0;
pub(crate) const HEADER_H: f32 = 28.0;
const RULER_H: f32 = 20.0;
const VEL_H: f32 = 52.0;
/// How close (points) to either note edge a press resizes instead of moving.
const EDGE: f32 = 6.0;
/// Pane height limits.
const MIN_H: f32 = 160.0;

/// The Grid menu's entries. Each one sets the piano roll's [`GridView`]: "Adaptive" follows the
/// zoom, the note values pin [`GridMode::Fixed`] (triplets also turn the triplet scaling on),
/// "Off" switches snapping off. Ctrl+1 and Ctrl+2 can pin divisions the menu does not list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Adaptive,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
    EighthTriplet,
    SixteenthTriplet,
    Off,
}

impl Snap {
    pub const ALL: [Snap; 8] =
        [Snap::Adaptive, Snap::Quarter, Snap::Eighth, Snap::Sixteenth, Snap::ThirtySecond, Snap::EighthTriplet, Snap::SixteenthTriplet, Snap::Off];

    pub fn label(self) -> &'static str {
        match self {
            Snap::Adaptive => "Adaptive",
            Snap::Quarter => "1/4",
            Snap::Eighth => "1/8",
            Snap::Sixteenth => "1/16",
            Snap::ThirtySecond => "1/32",
            Snap::EighthTriplet => "1/8T",
            Snap::SixteenthTriplet => "1/16T",
            Snap::Off => "Off",
        }
    }

    /// The pinned division (before the triplet scaling) and whether it is a triplet; `None` for
    /// the entries that are not a note value.
    fn fixed(self) -> Option<(i64, bool)> {
        match self {
            Snap::Quarter => Some((PPQ, false)),
            Snap::Eighth => Some((PPQ / 2, false)),
            Snap::Sixteenth => Some((PPQ / 4, false)),
            Snap::ThirtySecond => Some((PPQ / 8, false)),
            Snap::EighthTriplet => Some((PPQ / 2, true)),
            Snap::SixteenthTriplet => Some((PPQ / 4, true)),
            Snap::Adaptive | Snap::Off => None,
        }
    }

    /// Choose this entry on the piano roll's grid.
    pub fn apply(self, g: &mut GridView) {
        match (self, self.fixed()) {
            (Snap::Off, _) => g.snap_enabled = false,
            (_, Some((base, triplet))) => *g = GridView { mode: GridMode::Fixed(base), triplet, snap_enabled: true },
            _ => *g = GridView::default(),
        }
    }

    /// The entry that matches `g`, when there is one (a division pinned by Ctrl+1 may have none).
    pub fn of(g: &GridView) -> Option<Snap> {
        if !g.snap_enabled {
            return Some(Snap::Off);
        }
        match g.mode {
            GridMode::Adaptive if !g.triplet => Some(Snap::Adaptive),
            GridMode::Adaptive => None,
            GridMode::Fixed(t) => Snap::ALL.into_iter().find(|s| s.fixed() == Some((t, g.triplet))),
        }
    }
}

/// Points per tick at the piano roll's horizontal zoom (the lines, the snap and the step length all ask this).
fn keys_ppt(prefs: &KeysPrefs) -> f64 {
    f64::from(prefs.px_per_quarter.clamp(8.0, 800.0)) / PPQ as f64
}

/// The piano roll's grid step in ticks at its zoom: what the lines are drawn at, what notes snap
/// to (when snapping is on), and the length of a new or step-entered note.
pub fn keys_grid_step(s: &Session, prefs: &KeysPrefs) -> i64 {
    crate::grid::ticks(keys_ppt(prefs), crate::grid::bar_ticks(s), &prefs.grid)
}

/// The piano roll's view preferences (saved with the UI state; never in the document).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct KeysPrefs {
    /// The piano roll replaces the mixer and device chain panes (when a clip is open).
    pub show: bool,
    /// Pane height in points.
    pub height: f32,
    /// Horizontal zoom: points per quarter note (60 = a 4/4 bar in 240 points).
    pub px_per_quarter: f32,
    /// Vertical zoom: key row height in points.
    pub key_h: f32,
    /// Play notes on the clip's instrument as they are placed, clicked or dragged.
    pub audition: bool,
    /// The grid: adaptive to the zoom or pinned, triplets, snap on or off (the arrangement has its own).
    pub grid: GridView,
    /// Step entry: enter every note at `step_velocity` instead of the velocity it was played at.
    pub step_fixed: bool,
    /// The velocity of step-entered notes when `step_fixed`.
    #[serde(deserialize_with = "read_velocity")]
    pub step_velocity: u8,
    /// Hold threshold and repeat floor for step entry.
    pub step_hold: transit_engine::step_input::HoldPrefs,
    /// Opt-in Space binding, scoped to the focused piano roll in step mode.
    pub step_tie_rest_space: bool,
    pub step_bindings: transit_engine::step_input::StepBindings,
    /// Legacy UI preference retained for settings compatibility. Editing uses the clip's key.
    pub key_scale: transit_midi::scale::KeyScale,
    pub quantize: QuantizePrefs,
    /// Explicit velocity for new notes and audition; note edits never change it.
    #[serde(deserialize_with = "read_velocity")]
    pub velocity: u8,
}

fn read_velocity<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let value: i64 = serde::Deserialize::deserialize(d)?;
    Ok(value.clamp(1, 127) as u8)
}

impl Default for KeysPrefs {
    fn default() -> Self {
        KeysPrefs {
            show: false,
            height: 340.0,
            px_per_quarter: 60.0,
            key_h: 16.0,
            audition: true,
            grid: GridView::default(),
            step_fixed: false,
            step_velocity: 100,
            step_hold: transit_engine::step_input::HoldPrefs::default(),
            step_tie_rest_space: false,
            step_bindings: transit_engine::step_input::StepBindings::default(),
            key_scale: transit_midi::scale::KeyScale::default(),
            quantize: QuantizePrefs::default(),
            velocity: 100,
        }
    }
}

/// What a drag on notes does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum NoteDrag {
    Move,
    Resize,
    ResizeStart,
    /// Alt+drag on a note body: velocity by vertical distance.
    Velocity,
    /// A drag in the velocity lane: velocity from the pointer's height.
    Lane,
}

/// A gesture in progress in the pane.
#[derive(Debug, Clone)]
pub enum KeysGesture {
    Notes {
        kind: NoteDrag,
        anchor: Note,
        press: Pos2,
        copy: bool,
        sounding: u8,
        /// The track the dragged note sounds on (its own clip's, #329).
        track: Option<TrackId>,
    },
    Band {
        press: Pos2,
        additive: bool,
    },
    Height {
        start: f32,
        press: Pos2,
    },
    Ruler {
        ppq: f32,
        anchor: f64,
        press: Pos2,
    },
    Keyboard {
        key_h: f32,
        anchor: f32,
        press: Pos2,
    },
    /// Dragging the clip's end in the ruler (slice 6).
    ClipEnd,
}

mod inspect;
pub use inspect::*;

#[derive(Debug)]
pub struct KeysState {
    pub cc: cc::State,
    pub quantize_open: bool,
    /// The clip being edited: the foreground clip when several are open.
    pub clip: Option<ClipId>,
    /// The other clips open with it (#329), in track-then-time order.
    pub others: Vec<ClipId>,
    /// Focus Mode: edits are scoped to the foreground clip (#329 slice 2).
    pub focus: bool,
    /// N's press time and the mode it found, for momentary Focus Mode.
    focus_down: Option<(f64, bool)>,
    /// The track of every audition, in order (tests check a note sounds on its own clip's track).
    #[cfg(test)]
    pub audition_tracks: Vec<TrackId>,
    /// The selection of several clips that the last click on one of them replaced, and whether
    /// one more click may keep it: a double-click there opens them all ([`crate::StudioApp::click_clip`]).
    pub reopen: Option<(Vec<ClipId>, bool)>,
    /// Last empty-grid click in clip-relative ticks; the next Step entry start, never the playhead.
    pub click_tick: Option<i64>,
    /// Selected notes, by value (indices shift after every edit).
    pub selection: Vec<Note>,
    pub gesture: Option<KeysGesture>,
    /// The row map held from a press in the pane's body to its release (#421).
    rows_held: Option<scale::Rows>,
    /// Left edge of the grid in ticks from the clip start.
    pub scroll: f64,
    /// The pitch whose row is at the grid's top edge (fractional when scrolled).
    pub top: f32,
    /// Center the rows on the notes on the next frame (after opening a clip; `reveal` does the time).
    fit: bool,
    /// Bring the open clips back into view on the next frame, zoom and pitch kept (a double-click
    /// on the clip already open, #785).
    reveal: bool,
    pub active: bool,
    /// Auditioned notes still sounding: (track, pitch, earliest release time).
    held: Vec<(TrackId, u8, f64)>,
    pub auditions: u64,
    pub last_audition: Option<(u8, u8)>,
    /// Step entry (session state, never saved).
    pub step: StepState,
    /// The moment the last blocking OS dialog was answered (`os_dialog`, #817): what was played
    /// up to then reaches the held-keys display and never the clip.
    pub(crate) os_dialog_until: Option<std::time::Instant>,
    /// Tests pin the step clock here (milliseconds); `None` reads the real clock. Kept outside
    /// `StepState`, which turning Step on or off replaces, so no toggle unpins it.
    #[cfg(test)]
    pub(crate) step_pin: Option<u64>,
    /// What a test "played" while a stubbed OS dialog blocked, as (message, step-clock ms); the
    /// next step poll drains it like the player's queue.
    #[cfg(test)]
    pub(crate) step_test_played: Vec<(transit_playback::PlayedMidi, u64)>,
    /// Fractional velocity carried between frames of a drag on the step velocity control.
    step_vel_drag: f32,
    length_edit: Option<(Note, String)>,
    /// Velocity per pitch of the keys held on an armed MIDI input (0 = up). Session state.
    pub live: [u8; 128],
    /// The tracks' MIDI inputs as last seen: a change lets go of every live key.
    live_inputs: Vec<transit_model::MidiInput>,
    serial: u64,
    /// The last click on the grid (time, position), for double-clicks.
    last_click: Option<(f64, Pos2)>,
    pub layout: KeysLayout,
    /// The Editor / Mixer / Devices switcher as last drawn above the mixer or device panes.
    pub switcher: [R4; 3],
}

impl Default for KeysState {
    fn default() -> Self {
        KeysState {
            cc: cc::State::default(),
            quantize_open: false,
            clip: None,
            others: Vec::new(),
            focus: false,
            focus_down: None,
            #[cfg(test)]
            audition_tracks: Vec::new(),
            reopen: None,
            click_tick: None,
            selection: Vec::new(),
            gesture: None,
            rows_held: None,
            scroll: 0.0,
            top: 0.0,
            fit: false,
            reveal: false,
            active: false,
            held: Vec::new(),
            auditions: 0,
            last_audition: None,
            step: StepState::default(),
            os_dialog_until: None,
            #[cfg(test)]
            step_pin: None,
            #[cfg(test)]
            step_test_played: Vec::new(),
            step_vel_drag: 0.0,
            length_edit: None,
            live: [0; 128],
            live_inputs: Vec::new(),
            serial: 0,
            last_click: None,
            switcher: Default::default(),
            layout: KeysLayout::default(),
        }
    }
}

fn r4(r: Rect) -> R4 {
    [r.min.x, r.min.y, r.max.x, r.max.y]
}

fn is_black(p: u8) -> bool {
    matches!(p % 12, 1 | 3 | 6 | 8 | 10)
}

/// The clip's track, start tick, length in ticks, notes and name. The notes and controllers are
/// the ones the roll may show and edit: an unlooped clip's events before its left edge (a stored
/// tick before 0) are hidden (ADR 0052 decision 17) and left out, so a view index is not the
/// sequence index note commands address; `note_src` and `ctrl_src` map one to the other.
struct ClipView {
    track: TrackId,
    c0: i64,
    /// The span the roll edits: the arrangement length, or the first pass `0..loop.end` of a looped clip.
    len: i64,
    /// The arrangement length in ticks (equal to `len` unless looped).
    full: i64,
    /// The loop cycle `(start, end)` in ticks from the clip start, when the clip has a valid loop.
    cycle: Option<(i64, i64)>,
    /// How early an event may be put: 0, or the cycle's start before it ([`transit_mix::first_tick`]).
    first: i64,
    notes: Vec<Note>,
    /// The sequence index of each of `notes`.
    note_src: Vec<usize>,
    ctrls: Vec<transit_midi::CtrlEvent>,
    /// The sequence index of each of `ctrls`.
    ctrl_src: Vec<usize>,
    /// How many of the clip's notes its left edge hides (not in `notes`).
    hidden_notes: usize,
    name: String,
}

fn clip_view(s: &Session, clip: ClipId) -> Option<ClipView> {
    let (track, c) = s.find_clip(clip)?;
    let ClipContent::Midi { sequence } = &c.content else { return None };
    let c0 = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let full = s.tempo.samples_to_ticks(c.end(), s.sample_rate) - c0;
    // A valid loop: the roll edits the first pass and the cycle (the tick frame playback and the arranger use).
    let cycle = c
        .looping
        .filter(|l| l.is_valid())
        .map(|l| {
            let frame = transit_mix::loop_frame(s, c.start, l);
            let (origin, f) = (frame.origin, frame.range);
            let o = s.tempo.samples_to_ticks(origin, s.sample_rate);
            let tick = |x: i64| s.tempo.samples_to_ticks(origin.saturating_add(x), s.sample_rate) - o;
            (tick(f.start), tick(f.end))
        })
        .filter(|(a, b)| b > a && *b > 0);
    let len = cycle.map_or(full, |(_, end)| end.min(full));
    let shown = |tick: i64| !transit_mix::left_hidden(c, tick);
    let (note_src, notes): (Vec<usize>, Vec<Note>) = sequence.notes.iter().enumerate().filter(|(_, n)| shown(n.start)).map(|(i, n)| (i, *n)).unzip();
    let (ctrl_src, ctrls) = sequence.ctrls.iter().enumerate().filter(|(_, e)| shown(e.tick)).map(|(i, e)| (i, *e)).unzip();
    let hidden_notes = sequence.notes.len() - note_src.len();
    Some(ClipView {
        track,
        c0,
        len,
        full,
        cycle,
        first: transit_mix::first_tick(s, c),
        notes,
        note_src,
        ctrls,
        ctrl_src,
        hidden_notes,
        name: c.name.clone(),
    })
}

/// Most ghost notes drawn for a clip's repeats (a degenerate cycle could ask for millions).
const MAX_GHOSTS: usize = 4096;
/// Most repeat cycles one frame walks for the ghosts.
const MAX_GHOST_CYCLES: usize = 4096;
/// A ghost repeat is a faint fill with a thin outline. The arranger's `GHOST_ALPHA` reads dim over a dark clip
/// body but near full over the grid (a real note is never fainter than 0.45), so the roll uses its own.
const GHOST_FILL_ALPHA: f32 = 0.16;
const GHOST_LINE_ALPHA: f32 = 0.5;
/// The faintest fill a real note draws with (velocity 0 in `paint_notes`).
const NOTE_MIN_ALPHA: f32 = 0.45;

/// The fill and outline of a ghost repeat.
pub(crate) fn ghost_colors() -> (egui::Color32, egui::Color32) {
    (TOKENS.accent.gamma_multiply(GHOST_FILL_ALPHA), TOKENS.accent.gamma_multiply(GHOST_LINE_ALPHA))
}

impl ClipView {
    /// The sequence indices of `want` (each note matched once): the indices note commands address.
    fn sources(&self, want: &[Note]) -> Vec<usize> {
        resolve(&self.notes, want).into_iter().map(|i| self.note_src[i]).collect()
    }

    /// The controller at sequence index `index`, when the view shows it.
    fn ctrl_at(&self, index: usize) -> Option<&transit_midi::CtrlEvent> {
        self.ctrl_src.iter().position(|i| *i == index).map(|k| &self.ctrls[k])
    }

    /// Which repeat of the loop cycle plays at `tick`: repeat `k` covers `end + (k - 1) * cycle ..
    /// end + k * cycle` up to the arrangement length and sounds the cycle's content `k` cycles later.
    /// 0 where no repeat plays: in the first pass, outside the clip, and for an unlooped clip.
    fn repeat_at(&self, tick: i64) -> i64 {
        match self.cycle {
            Some((start, end)) if tick >= end && tick < self.full => (tick - end) / (end - start) + 1,
            _ => 0,
        }
    }

    /// `tick` folded into the editable cycle: in a repeat, the tick whose content it plays (the
    /// inverse of the shift [`ClipView::ghosts`] draws it with); anywhere else `tick` itself.
    fn folded(&self, tick: i64) -> i64 {
        tick - self.repeat_at(tick) * self.cycle.map_or(0, |(start, end)| end - start)
    }

    /// The editable part of a clip with repeats (#966): from the clip's start, or the cycle's when a
    /// split or a start trim left that earlier, to the loop's end. `None` with no repeats.
    fn editable_cycle(&self) -> Option<(i64, i64)> {
        self.cycle.filter(|&(_, end)| end < self.full).map(|(start, end)| (start.min(0), end))
    }

    /// What following keeps to while the playhead at `tick` is inside a clip with repeats (#966).
    fn follow_cycle(&self, tick: i64) -> Option<crate::follow::Cycle> {
        let (lo, end) = self.editable_cycle()?;
        (tick >= 0 && tick < self.full).then(|| crate::follow::Cycle { at: self.folded(tick) as f64, lo: lo as f64, end: end as f64 })
    }

    /// The repeats of a looped clip's cycle from `loop.end` to the arrangement length (ADR 0019): the
    /// notes that start inside the cycle, shifted one cycle per repeat, each cut at its seam and at the end.
    /// Only the repeats that touch the view `view.0..view.1` (ticks) are built, at most `MAX_GHOST_CYCLES`
    /// cycles and `MAX_GHOSTS` notes; the second value is the number of cycles walked.
    fn ghosts(&self, view: (i64, i64)) -> (Vec<GhostNote>, usize) {
        let Some((start, end)) = self.cycle else { return (Vec::new(), 0) };
        let cycle = end - start;
        let (lo, hi) = (view.0.max(end), view.1.min(self.full));
        if lo >= hi {
            return (Vec::new(), 0);
        }
        let cycle_notes: Vec<&Note> = self.notes.iter().filter(|n| n.start >= start && n.start < end).collect();
        let mut out = Vec::new();
        // Start at the first repeat in view.
        let first = self.repeat_at(lo);
        let mut walked = 0;
        for k in first.. {
            if end + (k - 1) * cycle >= hi || walked >= MAX_GHOST_CYCLES {
                break;
            }
            walked += 1;
            for n in &cycle_notes {
                let at = n.start + k * cycle;
                if at >= self.full {
                    continue;
                }
                let seam = end + k * cycle;
                out.push(GhostNote { pitch: n.pitch, start: at, length: n.length.min(seam - at).min(self.full - at).max(1) });
                if out.len() >= MAX_GHOSTS {
                    return (out, walked);
                }
            }
        }
        (out, walked)
    }
}

/// The clip-length readout: "Clip length 1.00 bars", and for a looped clip ", looped to 4.00".
pub fn clip_length_text(len_ticks: i64, looped_to: Option<i64>) -> String {
    let bars = |t: i64| t as f64 / (PPQ * 4) as f64;
    match looped_to {
        Some(full) if full != len_ticks => format!("Clip length {:.2} bars, looped to {:.2}", bars(len_ticks), bars(full)),
        _ => format!("Clip length {:.2} bars", bars(len_ticks)),
    }
}

/// Indices of `want` in `notes`, each note matched once (identical notes are interchangeable).
pub fn resolve(notes: &[Note], want: &[Note]) -> Vec<usize> {
    let mut used = vec![false; notes.len()];
    let mut out = Vec::new();
    for w in want {
        if let Some(i) = (0..notes.len()).find(|i| !used[*i] && notes[*i] == *w) {
            used[i] = true;
            out.push(i);
        }
    }
    out
}

/// Grid mapping for one frame.
#[derive(Clone, Copy)]
struct Map {
    gx0: f32,
    gy0: f32,
    ppt: f64,
    scroll: f64,
    top: f32,
    kh: f32,
    c0: i64,
    /// The snap step: `None` when snapping is off.
    grid: Option<i64>,
    /// The grid step in force whether or not it snaps: the lines, new-note and nudge length.
    step: i64,
    rows: scale::Rows,
    scale: transit_midi::scale::ScaleMode,
}

impl Map {
    fn x(&self, t: i64) -> f32 {
        self.gx0 + ((t as f64 - self.scroll) * self.ppt) as f32
    }
    fn tick(&self, x: f32) -> f64 {
        self.scroll + f64::from(x - self.gx0) / self.ppt
    }
    fn y(&self, p: u8) -> f32 {
        self.gy0 + (self.rows.rank(self.top) - self.rows.rank(f32::from(p))) * self.kh
    }
    fn pitch(&self, y: f32) -> i32 {
        self.rows.pitch((self.rows.rank(self.top) - (y - self.gy0) / self.kh).ceil()) as i32
    }
    /// The grid line at or before `rel` (ticks from the clip start; the grid is the session's).
    fn floor(&self, rel: f64) -> i64 {
        match self.grid {
            Some(g) => ((self.c0 as f64 + rel) / g as f64).floor() as i64 * g - self.c0,
            None => rel.floor() as i64,
        }
    }
    /// The nearest grid line.
    fn round(&self, rel: f64) -> i64 {
        match self.grid {
            Some(g) => ((self.c0 as f64 + rel) / g as f64).round() as i64 * g - self.c0,
            None => rel.round() as i64,
        }
    }
    fn note_rect(&self, n: &Note) -> Rect {
        let x0 = self.x(n.start);
        let y = self.y(n.pitch);
        Rect::from_min_max(pos2(x0, y + 1.0), pos2(self.x(n.end()).max(x0 + 3.0), y + self.kh - 1.0))
    }
}

impl KeysState {
    /// Pitches of auditioned notes still held.
    #[cfg(test)]
    pub fn held_pitches(&self) -> Vec<u8> {
        self.held.iter().map(|h| h.1).collect()
    }
}

impl StudioApp {
    /// The piano roll is on screen.
    pub fn keys_shown(&self) -> bool {
        self.ui.keys.show && self.keys.clip.is_some() && !self.ui.mixer_full
    }

    /// Open `clip` in the piano roll (MIDI clips only). With it among several selected MIDI clips,
    /// up to 16 open in track/time order, `clip` in the foreground when admitted (#329). View state only.
    pub fn open_keys(&mut self, clip: ClipId) -> bool {
        let s = self.engine.session();
        if clip_view(s, clip).is_none() {
            return false;
        }
        let (clip, others, omitted) = multi::open_set(s, clip);
        if self.keys.clip != Some(clip) || self.keys.others != others {
            self.keys.others = others;
            self.keys.click_tick = None;
            self.keys.quantize_open = false;
            self.keys.selection.clear();
            self.keys.fit = true;
            self.keys.step = StepState::default();
            self.keys.focus = false;
            self.keys.focus_down = None;
        }
        // Opening always shows the clip, even the one already open that the view has left (#785).
        self.keys.reveal = true;
        self.keys.cc.cancel();
        self.keys.length_edit = None;
        self.keys.clip = Some(clip);
        self.keys.gesture = None;
        self.keys.active = true;
        self.ui.keys.show = true;
        if omitted > 0 {
            self.status.set(format!("Piano roll: 16-clip limit; {omitted} {} left out.", if omitted == 1 { "clip" } else { "clips" }));
        }
        true
    }

    /// Ctrl+Alt+K: show or hide the piano roll; with no clip open, open the selected MIDI clip.
    pub fn toggle_keys(&mut self) {
        if self.keys_shown() {
            self.close_keys();
            return;
        }
        let s = self.engine.session();
        let open = self.keys.clip.filter(|c| clip_view(s, *c).is_some());
        let selected: Vec<ClipId> = s.edit.selected_clips.iter().copied().filter(|c| clip_view(s, *c).is_some()).collect();
        // A selection opens up to 16 (#329), the open clip in front when it is admitted.
        let several = (selected.len() > 1).then(|| open.filter(|c| selected.contains(c)).or(selected.first().copied())).flatten();
        let pick = several.or(open).or_else(|| selected.first().copied());
        match pick {
            Some(c) => {
                self.open_keys(c);
            }
            None => self.status.set("Piano roll: double-click a MIDI clip to edit it."),
        }
    }

    /// Hide the piano roll; the panes shown before it come back.
    pub fn close_keys(&mut self) {
        self.keys.cc.cancel();
        self.keys.length_edit = None;
        self.live_clear();
        self.ui.keys.show = false;
        self.keys.gesture = None;
        self.keys.active = false;
        self.keys.focus = false;
        self.keys.focus_down = None;
        self.release_auditions(f64::INFINITY, false);
    }

    fn keys_track(&self) -> Option<TrackId> {
        self.engine.session().find_clip(self.keys.clip?).map(|(t, _)| t)
    }

    /// Start a gesture's undo step: a key of its own, so it never merges with the one before.
    fn keys_merge_key(&mut self) -> String {
        self.engine.end_merge();
        self.keys.serial += 1;
        format!("keys:{}", self.keys.serial)
    }

    /// The grid step in ticks at the piano roll's zoom ([`keys_grid_step`], whether or not it snaps).
    pub fn keys_step(&self) -> i64 {
        keys_grid_step(self.engine.session(), &self.ui.keys)
    }

    fn keys_exec(&mut self, id: &str, params: Value, key: &str) -> Result<Value, String> {
        self.execute_ui_merged(id, &params, key).map_err(|e| {
            self.status.set(e.to_string());
            e.to_string()
        })
    }

    /// The foreground clip's notes (step entry, the controller lane and the clip-end handle are its own).
    fn keys_notes(&self) -> Vec<Note> {
        self.keys.clip.and_then(|c| clip_view(self.engine.session(), c)).map(|v| v.notes).unwrap_or_default()
    }

    /// The sequence indices of `want` in the foreground clip (each note matched once).
    fn keys_sources(&self, want: &[Note]) -> Vec<usize> {
        self.keys.clip.and_then(|c| clip_view(self.engine.session(), c)).map(|v| v.sources(want)).unwrap_or_default()
    }

    /// Play `pitch` at the toolbar velocity (when the audition switch is on).
    pub fn audition(&mut self, pitch: u8, now: f64) {
        if let Some(track) = self.keys_track() {
            self.audition_on(track, pitch, now);
        }
    }

    /// [`StudioApp::audition`] on `track`: a note of another open clip plays on its own track.
    fn audition_on(&mut self, track: TrackId, pitch: u8, now: f64) {
        if !self.ui.keys.audition {
            return;
        }
        #[cfg(test)]
        self.keys.audition_tracks.push(track);
        let velocity = self.ui.keys.velocity.clamp(1, 127);
        self.keys.auditions += 1;
        self.keys.last_audition = Some((pitch, velocity));
        if let Some(p) = &self.player
            && self.player_requests.result(&mut self.status, p.note(track, pitch, velocity)).is_none()
        {
            self.say_dead_output();
            return;
        }
        self.keys.held.push((track, pitch, now + 0.15));
    }

    /// Tests: [`Self::audition_on`], as a note drawn or pressed in the editor plays it.
    #[cfg(test)]
    pub(crate) fn audition_for_test(&mut self, track: TrackId, pitch: u8) {
        self.audition_on(track, pitch, 0.0);
    }

    /// Release auditioned notes that have sounded long enough, once the pointer is up.
    fn release_auditions(&mut self, now: f64, pointer_down: bool) {
        let mut keep = Vec::new();
        for (t, pitch, at) in std::mem::take(&mut self.keys.held) {
            if pointer_down || now < at {
                keep.push((t, pitch, at));
            } else if let Some(p) = &self.player
                && self.player_requests.result(&mut self.status, p.note(t, pitch, 0)).is_none()
            {
                keep.push((t, pitch, at));
            }
        }
        self.keys.held = keep;
    }

    /// `event.*` commands need a selection to be enabled; the clip being edited is it.
    fn ensure_clip_selected(&mut self, clip: ClipId) {
        let s = self.engine.session();
        if s.edit.selected_clips.is_empty() && s.edit.selected_tracks.is_empty() {
            let _ = self.execute_ui("edit.select", &json!({"clips": [clip.0]}));
        }
    }
}

/// `n` moved; the caller has clamped the move ([`clamp_move`]), so it stays in its clip (the roll's
/// ticks of another open clip's notes can be negative).
fn shifted(n: &Note, dt: i64, ds: i64) -> Note {
    Note { start: n.start + dt, pitch: (i64::from(n.pitch) + ds).clamp(0, 127) as u8, ..*n }
}

/// Clamp a move so no note goes further left than its clip allows (`room` ticks,
/// [`Composite::room`]) and every pitch stays inside 0..=127. A move that asks for no time change
/// gets none.
fn clamp_move(sel: &[Note], room: i64, dt: i64, ds: i64) -> (i64, i64) {
    let lo = sel.iter().map(|n| i64::from(n.pitch)).min().unwrap_or(0);
    let hi = sel.iter().map(|n| i64::from(n.pitch)).max().unwrap_or(127);
    (dt.max(-room), ds.clamp(-lo, 127 - hi))
}

/// The piano roll's keys. Runs before the arrangement's shortcuts, so Delete, Ctrl+A/D, the
/// arrows and Escape go to the notes while the pane has the keyboard.
pub fn shortcuts(app: &mut StudioApp, ctx: &egui::Context) {
    use crate::shortcuts::{Action as A, edges, pressed};
    if !app.step_active() || !app.keys.active || ctx.egui_wants_keyboard_input() || app.dialog.is_some() {
        app.step_keyboard_cancel();
    }
    if ctx.egui_wants_keyboard_input() || app.dialog.is_some() {
        app.keys_focus_cancel();
        return;
    }
    // A controller point's value being typed owns Escape: egui lets go of the field's keyboard on
    // Escape before these keys run, and the piano roll must not close under it.
    if app.keys.cc.entry.is_some() && pressed(ctx, A::ReadoutCancel) {
        app.keys.cc.entry = None;
        return;
    }
    if pressed(ctx, A::ToggleEditor) {
        app.toggle_clip_editor();
    }
    if !app.keys_shown() || !app.keys.active {
        app.keys_focus_cancel();
        return;
    }
    for down in edges(ctx, A::NotesFocus) {
        app.keys_focus_edge(down, ctx.input(|i| i.time));
    }
    if pressed(ctx, A::NotesClose) {
        // Escape first cancels a gesture: a note gesture, or a controller-lane drag (nothing commits).
        if app.keys.gesture.take().is_none() && !app.keys.cc.cancel_drag() {
            app.close_keys();
        }
        return;
    }
    // The grid (Ableton's Ctrl+1 to 4, as in the arrangement; the piano roll has its own view).
    let (finer, wider) = (pressed(ctx, A::NotesGridNarrow), pressed(ctx, A::NotesGridWiden));
    if finer || wider {
        let (ppt, bar) = (keys_ppt(&app.ui.keys), grid::bar_ticks(app.engine.session()));
        grid::step(&mut app.ui.keys.grid, ppt, bar, finer);
    }
    if pressed(ctx, A::NotesGridTriplet) {
        app.ui.keys.grid.triplet = !app.ui.keys.grid.triplet;
    }
    if pressed(ctx, A::NotesFold) {
        app.keys_fold_toggle();
    }
    if pressed(ctx, A::NotesGridSnap) {
        app.ui.keys.grid.snap_enabled = !app.ui.keys.grid.snap_enabled;
    }
    if pressed(ctx, A::StepToggle) {
        app.step_toggle();
    }
    if app.step_active() {
        for down in crate::shortcuts::step_control_edges(ctx, A::StepTieRest, app.ui.keys.step_tie_rest_space) {
            app.step_keyboard_control(down);
        }
        if pressed(ctx, A::StepBack) {
            app.step_back();
            return;
        }
        if pressed(ctx, A::StepRest) {
            app.step_rest();
        }
        if pressed(ctx, A::StepCursorLeft) {
            app.step_move(-1);
        }
        if pressed(ctx, A::StepCursorRight) {
            app.step_move(1);
        }
        if pressed(ctx, A::StepHome) {
            app.step_home();
        }
        if pressed(ctx, A::StepEnd) {
            app.step_end();
        }
        for (action, ticks) in [
            (A::StepWhole, PPQ * 4),
            (A::StepHalf, PPQ * 2),
            (A::StepQuarter, PPQ),
            (A::StepEighth, PPQ / 2),
            (A::StepSixteenth, PPQ / 4),
            (A::StepThirtySecond, PPQ / 8),
        ] {
            if pressed(ctx, action) {
                app.step_set_len(ticks);
            }
        }
    }
    if pressed(ctx, A::NotesSelectAll) {
        app.keys.selection = app.keys_all().map(|all| all.notes).unwrap_or_default();
    }
    if pressed(ctx, A::NotesDuplicate) {
        let _ = app.keys_duplicate();
    }
    if pressed(ctx, A::NotesQuantize) {
        let _ = app.keys_quantize();
    }
    if pressed(ctx, A::NotesTransposeUp) {
        let _ = app.keys_transpose(12);
    }
    if pressed(ctx, A::NotesTransposeDown) {
        let _ = app.keys_transpose(-12);
    }
    let step = app.keys_step();
    let nudges = [
        (A::NotesOctaveUp, 0, 12),
        (A::NotesOctaveDown, 0, -12),
        (A::NotesUp, 0, 1),
        (A::NotesDown, 0, -1),
        (A::NotesEarlier, -step, 0),
        (A::NotesLater, step, 0),
    ];
    for (action, dt, ds) in nudges {
        if pressed(ctx, action) {
            let _ = app.keys_move(dt, ds);
        }
    }
    if pressed(ctx, A::NotesDelete) {
        let _ = app.keys_delete();
    }
}

/// Where the notes of the gesture in progress would land: (old, new) pairs, and whether they are copies.
fn preview(app: &StudioApp, ui: &Ui, map: &Map, vel: Rect, all: &Composite) -> Option<(Vec<(Note, Note)>, bool)> {
    let Some(KeysGesture::Notes { kind, anchor, press, copy, .. }) = app.keys.gesture.clone() else { return None };
    let pos = ui.input(|i| i.pointer.latest_pos())?;
    let notes = &all.notes;
    let sel: Vec<Note> = resolve(notes, &app.keys.selection).into_iter().map(|i| notes[i]).collect();
    let raw = f64::from(pos.x - press.x) / map.ppt;
    let mods = ui.input(|i| i.modifiers);
    // Edges: Alt alone frees the snap. Body moves: Alt+Shift (Alt alone is velocity).
    let free = if kind == NoteDrag::Move { mods.alt && mods.shift } else { mods.alt };
    let round = |tick: f64| if free { tick.round() as i64 } else { map.round(tick) };
    let pairs = match kind {
        NoteDrag::Move => {
            let dt = round(anchor.start as f64 + raw) - anchor.start;
            let (dt, _) = clamp_move(&sel, all.room(&sel), dt, 0);
            let pitches: Vec<u8> = sel.iter().map(|n| n.pitch).collect();
            let moved = rows::drag_pitches(map, &pitches, anchor.pitch, pos.y);
            sel.iter().zip(moved).map(|(n, pitch)| (*n, Note { pitch, ..shifted(n, dt, 0) })).collect()
        }
        NoteDrag::Resize => {
            let min = if free { 1 } else { map.grid.unwrap_or(1).max(1) };
            let dl = round(anchor.end() as f64 + raw).saturating_sub(anchor.end());
            sel.iter().map(|n| (*n, Note { length: n.length.saturating_add(dl).max(min), ..*n })).collect()
        }
        NoteDrag::ResizeStart => {
            let min = if free { 1 } else { map.grid.unwrap_or(1).max(1) };
            let dt = round(anchor.start as f64 + raw).saturating_sub(anchor.start);
            // Each note stops where its own clip's material starts.
            sel.iter()
                .zip(all.earliest(&sel))
                .map(|(n, first)| {
                    let start = n.start.saturating_add(dt).clamp(first, n.end().saturating_sub(min).max(first));
                    (*n, Note { start, length: n.end().saturating_sub(start).max(min), ..*n })
                })
                .collect()
        }
        NoteDrag::Velocity | NoteDrag::Lane => {
            let target = if kind == NoteDrag::Lane {
                ((vel.max.y - pos.y) / (vel.height() - 6.0) * 127.0).round() as i64
            } else {
                i64::from(anchor.velocity) + ((press.y - pos.y) / 1.5).round() as i64
            };
            let dv = target.clamp(1, 127) - i64::from(anchor.velocity);
            sel.iter().map(|n| (*n, Note { velocity: (i64::from(n.velocity) + dv).clamp(1, 127) as u8, ..*n })).collect()
        }
    };
    Some((pairs, copy && kind == NoteDrag::Move))
}

/// The note under `pos`, with separate edge zones and a body even for short notes.
fn hit(layout: &KeysLayout, pos: Pos2) -> Option<(usize, NoteDrag)> {
    layout.notes.iter().rev().find(|n| pos.x >= n.rect[0] && pos.x <= n.rect[2] && pos.y >= n.rect[1] && pos.y <= n.rect[3]).map(|n| {
        let w = n.rect[2] - n.rect[0];
        let edge = EDGE.min(w / 3.0);
        let kind = if n.rect[2] - pos.x <= edge {
            NoteDrag::Resize
        } else if pos.x - n.rect[0] <= edge {
            NoteDrag::ResizeStart
        } else {
            NoteDrag::Move
        };
        (n.index, kind)
    })
}

/// A note that Focus Mode allows an edit gesture to start on.
fn hit_editable(layout: &KeysLayout, pos: Pos2) -> Option<(usize, NoteDrag)> {
    hit(layout, pos).filter(|(i, _)| layout.notes.get(*i).is_some_and(|n| n.dimmed != Some(true)))
}

#[allow(clippy::too_many_arguments)]
fn grid_input(app: &mut StudioApp, ui: &mut Ui, map: &Map, grid: Rect, vel: Rect, cv: &ClipView, all: &Composite, now: f64, layout: &mut KeysLayout) {
    let resp = ui.interact(grid, ui.id().with("keys_grid"), Sense::click_and_drag());
    let mods = ui.input(|i| i.modifiers);
    if let Some(pos) = resp.hover_pos()
        && app.keys.gesture.is_none()
    {
        match hit(layout, pos) {
            Some((_, NoteDrag::Resize | NoteDrag::ResizeStart)) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            Some(_) if mods.alt && !mods.shift => ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical),
            Some(_) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
            None => {}
        }
    }
    let notes = &all.notes;
    let track_of = |i: usize| all.locate(i).map_or(cv.track, |(p, _)| p.track);
    // Identical notes stacked in two clips: the one the selection resolves to (the first), so the
    // note grabbed is the note that moves and sounds.
    let first = |i: usize| notes.iter().position(|x| x == &notes[i]).unwrap_or(i);
    // Our own double-click: egui counts a quick second double-click elsewhere as a triple click.
    let click = resp.clicked().then(|| resp.interact_pointer_pos()).flatten();
    let double = click.is_some_and(|pos| {
        let d = app.keys.last_click.is_some_and(|(t, p)| now - t < 0.35 && p.distance(pos) < 6.0);
        app.keys.last_click = if d { None } else { Some((now, pos)) };
        d
    });
    if double && let Some(pos) = click {
        match hit(layout, pos) {
            Some((i, _)) if all.several() => {
                // Several clips: double-click a note to focus its clip (#329 slice 2).
                app.keys.selection = vec![notes[i]];
                if let Some((part, _)) = all.locate(i) {
                    app.keys_foreground(part.clip);
                }
                app.keys_focus_set(true);
            }
            // One clip: double-click a note deletes it (Ableton).
            Some((i, _)) => {
                app.keys.selection = vec![notes[i]];
                let _ = app.keys_delete();
            }
            // Double-click empty grid: a note in that cell, one grid long, at the toolbar velocity.
            None => {
                let pitch = map.pitch(pos.y);
                let start = map.floor(map.tick(pos.x));
                if app.keys.focus && all.target(start).is_none_or(|part| part.clip != all.parts[0].clip) {
                    app.status.set("Outside the focused clip: draw inside it");
                } else if !all.several() && start >= cv.len {
                    app.status.set("Outside the clip: drag the clip end to extend");
                } else if all.several() && all.target(start).is_none() {
                    app.status.set("Outside the open clips: draw inside one of them");
                } else if (0..=127).contains(&pitch) && (start >= 0 || all.several()) {
                    let n = Note {
                        pitch: rows::entry_pitch(map, pitch as u8),
                        velocity: app.ui.keys.velocity.clamp(1, 127),
                        release_velocity: 64,
                        channel: 0,
                        start,
                        length: map.step,
                    };
                    let track = all.target(start).map_or(cv.track, |p| p.track);
                    if let Ok(sel) = app.keys_add(&[n]) {
                        app.keys.selection = sel;
                        app.audition_on(track, n.pitch, now);
                    }
                }
            }
        }
    } else if let Some(pos) = click {
        match hit(layout, pos).map(|(i, k)| (first(i), k)) {
            Some((i, _)) => {
                let n = notes[i];
                if mods.shift {
                    if let Some(k) = app.keys.selection.iter().position(|x| *x == n) {
                        app.keys.selection.remove(k);
                    } else {
                        app.keys.selection.push(n);
                    }
                } else {
                    app.keys.selection = vec![n];
                }
                app.audition_on(track_of(i), n.pitch, now);
                // A click on another clip's note brings that clip to the foreground (#329).
                if let Some((part, _)) = all.locate(i) {
                    app.keys_foreground(part.clip);
                }
            }
            None => {
                if !mods.shift {
                    app.keys.selection.clear();
                }
                // Remember the Step entry start without moving the cursor or transport. With several
                // clips open, only inside the foreground's span: step entry never runs into another's.
                let at = map.tick(pos.x).round().max(-(cv.c0 as f64)) as i64;
                app.keys.click_tick = (!all.several() || (0..cv.len).contains(&at)).then_some(at);
            }
        }
    }
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        match hit_editable(layout, press).map(|(i, k)| (first(i), k)) {
            Some((i, edge)) => {
                let n = notes[i];
                if !app.keys.selection.contains(&n) {
                    if mods.shift {
                        app.keys.selection.push(n);
                    } else {
                        app.keys.selection = vec![n];
                    }
                }
                let kind = if mods.alt && !mods.shift && edge == NoteDrag::Move { NoteDrag::Velocity } else { edge };
                if kind == NoteDrag::Move {
                    app.audition_on(track_of(i), n.pitch, now);
                }
                app.keys.gesture =
                    Some(KeysGesture::Notes { kind, anchor: n, press, copy: mods.command, sounding: n.pitch, track: Some(track_of(i)) });
            }
            None => app.keys.gesture = Some(KeysGesture::Band { press, additive: mods.shift }),
        }
    }
    if resp.dragged() {
        drag_update(app, ui, map, now);
    }
    if resp.drag_stopped() {
        finish(app, ui, map, vel, all, layout);
    }
    resp.on_hover_text("Drag notes to move (Ctrl: copy), either edge to resize. Alt on an edge: resize without snap. Alt+Shift on the body: move without snap. Alt on the body: velocity.");
}

/// While dragging notes: Ctrl makes a copy; a pitch change auditions the new pitch.
fn drag_update(app: &mut StudioApp, ui: &Ui, map: &Map, now: f64) {
    let mods = ui.input(|i| i.modifiers);
    let pos = ui.input(|i| i.pointer.latest_pos());
    let mut play = None;
    let notes = app.keys_all().map(|a| a.notes).unwrap_or_default();
    let app_sel: Vec<Note> = resolve(&notes, &app.keys.selection).into_iter().map(|i| notes[i]).collect();
    let mut dragged_track = None;
    if let Some(KeysGesture::Notes { kind, anchor, copy, sounding, track, .. }) = &mut app.keys.gesture
        && *kind == NoteDrag::Move
    {
        *copy = mods.command;
        dragged_track = *track;
        ui.ctx().set_cursor_icon(if *copy { CursorIcon::Copy } else { CursorIcon::Grabbing });
        if let Some(pos) = pos {
            // Same rule as the applied move, so the audition matches the result.
            let sel: Vec<u8> = app_sel.iter().map(|n| n.pitch).collect();
            let at = sel.iter().position(|&p| p == anchor.pitch);
            let pitch = at.and_then(|at| rows::drag_pitches(map, &sel, anchor.pitch, pos.y).get(at).copied()).unwrap_or(anchor.pitch);
            if pitch != *sounding {
                play = Some((*sounding, pitch));
                *sounding = pitch;
            }
        }
    }
    if let Some((old, new)) = play {
        // The dragged note sounds on its own clip's track, which need not be the foreground's.
        let track = dragged_track.or_else(|| app.keys_track());
        if let (Some(p), Some(t)) = (&app.player, track) {
            app.player_requests.result(&mut app.status, p.note(t, old, 0));
        }
        app.keys.held.retain(|h| !(Some(h.0) == track && h.1 == old));
        if let Some(t) = track {
            app.audition_on(t, new, now);
        }
    }
}

/// The end of a drag on notes or a rubber band: one command (or one merged step).
fn finish(app: &mut StudioApp, ui: &Ui, map: &Map, vel: Rect, all: &Composite, layout: &KeysLayout) {
    let preview = preview(app, ui, map, vel, all);
    let notes = &all.notes;
    let Some(g) = app.keys.gesture.take() else { return };
    match g {
        KeysGesture::Notes { kind, .. } => {
            let Some((pairs, copy)) = preview else { return };
            match kind {
                NoteDrag::Move => {
                    if pairs.iter().all(|(a, b)| a == b) {
                        return;
                    }
                    if copy {
                        if let Ok(sel) = app.keys_add_copies(&pairs) {
                            app.keys.selection = sel;
                        }
                    } else if let Ok(sel) = app.scale_apply_move(&pairs) {
                        app.keys.selection = sel;
                    }
                }
                NoteDrag::Resize | NoteDrag::ResizeStart | NoteDrag::Velocity | NoteDrag::Lane => {
                    if let Ok(sel) = app.keys_edit(&pairs) {
                        app.keys.selection = sel;
                    }
                }
            }
        }
        KeysGesture::Band { press, additive } => {
            let Some(pos) = ui.input(|i| i.pointer.latest_pos()) else { return };
            let band = Rect::from_two_pos(press, pos);
            let inside: Vec<Note> = layout
                .notes
                .iter()
                .filter(|n| n.dimmed != Some(true))
                .filter(|n| band.intersects(Rect::from_min_max(pos2(n.rect[0], n.rect[1]), pos2(n.rect[2], n.rect[3]))))
                .map(|n| notes[n.index])
                .collect();
            if !additive {
                app.keys.selection.clear();
            }
            // With several clips open, as many copies of a value as the band holds (identical notes
            // in two clips are two notes); with one, each value once, as before #329.
            let several = !app.keys.others.is_empty();
            for n in &inside {
                let need = if several { inside.iter().filter(|x| *x == n).count() } else { 1 };
                if app.keys.selection.iter().filter(|x| *x == n).count() < need {
                    app.keys.selection.push(*n);
                }
            }
        }
        _ => {}
    }
}

/// The velocity lane: drag a note's stem (or click at a height) to set its velocity.
fn lane_input(app: &mut StudioApp, ui: &mut Ui, map: &Map, vel: Rect, all: &Composite, layout: &KeysLayout) {
    let resp = ui.interact(vel, ui.id().with("keys_vel"), Sense::click_and_drag());
    if cc::velocity_ramp(app, ui, vel, all, layout, &resp) {
        return;
    }
    let notes = &all.notes;
    // The note whose stem is nearest the press (within 6 points).
    let near = |x: f32| -> Option<usize> {
        layout
            .notes
            .iter()
            .filter(|n| n.dimmed != Some(true))
            .map(|n| (n.index, (n.vel_rect[0] + 1.5 - x).abs()))
            .filter(|(_, d)| *d <= 6.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let begin = |app: &mut StudioApp, press: Pos2| -> bool {
        let Some(i) = near(press.x) else { return false };
        let n = notes[i];
        if !app.keys.selection.contains(&n) {
            app.keys.selection = vec![n];
        }
        app.keys.gesture = Some(KeysGesture::Notes { kind: NoteDrag::Lane, anchor: n, press, copy: false, sounding: n.pitch, track: None });
        true
    };
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        begin(app, press);
    }
    if resp.drag_stopped() && matches!(app.keys.gesture, Some(KeysGesture::Notes { kind: NoteDrag::Lane, .. })) {
        finish(app, ui, map, vel, all, layout);
    }
    if resp.clicked()
        && let Some(pos) = resp.interact_pointer_pos()
        && begin(app, pos)
    {
        finish(app, ui, map, vel, all, layout);
    }
    resp.on_hover_text(
        "Drag a note's stem, or click at a height, to set its velocity; Shift-drag across empty space draws a velocity ramp over the notes it spans.",
    );
}

/// The keyboard column: a press plays the key; dragging sideways zooms the rows, up and down scrolls.
fn keyboard_input(app: &mut StudioApp, ui: &mut Ui, map: &Map, kb: Rect, now: f64) {
    let resp = ui.interact(kb, ui.id().with("keys_keyboard"), Sense::click_and_drag());
    if resp.contains_pointer()
        && ui.input(|i| i.pointer.primary_pressed())
        && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
    {
        let pitch = map.pitch(pos.y);
        if (0..=127).contains(&pitch) {
            // Played even with the audition switch off: the keyboard is an instrument.
            let on = app.ui.keys.audition;
            app.ui.keys.audition = true;
            app.audition(pitch as u8, now);
            app.ui.keys.audition = on;
        }
    }
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        let anchor = map.rows.rank(map.top) - (press.y - map.gy0) / map.kh;
        app.keys.gesture = Some(KeysGesture::Keyboard { key_h: app.ui.keys.key_h, anchor, press });
    }
    if resp.dragged()
        && let Some(KeysGesture::Keyboard { key_h, anchor, press }) = app.keys.gesture.clone()
        && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
    {
        let kh = (key_h * ((pos.x - press.x) * 0.01).exp()).clamp(6.0, 40.0);
        app.ui.keys.key_h = kh;
        // The pitch grabbed stays under the pointer.
        app.keys.top = map.rows.pitch(anchor + (pos.y - map.gy0) / kh);
    }
    if resp.drag_stopped() {
        app.keys.gesture = None;
    }
}

/// Slice 6: the clip's end as a handle in the ruler. Dragging it moves the end, snapped to the
/// grid (one grid step at least); on release the clip is trimmed or extended there
/// (`edit.trim_clip`, one undo step), so notes placed past the old end now sound.
#[allow(clippy::too_many_arguments)]
fn clip_end_handle(app: &mut StudioApp, ui: &mut Ui, map: &Map, ruler: Rect, grid: Rect, cv: &ClipView, clip: ClipId, layout: &mut KeysLayout) {
    // A looped clip's handle sits at its arrangement end: dragging it changes the length, not the cycle.
    let x = map.x(cv.full);
    let h = Rect::from_min_max(pos2(x - 5.0, ruler.min.y), pos2(x + 5.0, ruler.max.y));
    layout.end_handle = r4(h);
    if h.max.x < ruler.min.x || h.min.x > ruler.max.x {
        return;
    }
    let resp = ui.interact(h.intersect(ruler), ui.id().with("keys_clip_end"), Sense::click_and_drag());
    let dragging = matches!(app.keys.gesture, Some(KeysGesture::ClipEnd));
    let step = map.step.max(1);
    let target = ui.input(|i| i.pointer.latest_pos()).map(|p| map.round(map.tick(p.x)).max(step));
    let p = ui.painter().with_clip_rect(Rect::from_min_max(ruler.min, grid.max));
    let ink = if resp.hovered() || dragging { TOKENS.accent } else { TOKENS.text_dim };
    p.add(egui::Shape::convex_polygon(
        vec![pos2(x - 5.0, ruler.min.y + 4.0), pos2(x + 1.0, ruler.min.y + 4.0), pos2(x + 1.0, ruler.max.y), pos2(x - 5.0, ruler.max.y)],
        ink,
        Stroke::NONE,
    ));
    if resp.hovered() || dragging {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if resp.drag_started() {
        app.keys.gesture = Some(KeysGesture::ClipEnd);
    }
    if dragging && let Some(t) = target {
        let tx = map.x(t);
        p.line_segment([pos2(tx, ruler.min.y), pos2(tx, grid.max.y)], Stroke::new(2.0, TOKENS.accent));
    }
    let resp = resp.on_hover_text("Drag to change the clip's length");
    if resp.drag_stopped() && dragging {
        app.keys.gesture = None;
        if let Some(t) = target
            && t != cv.full
        {
            let s = app.engine.session();
            let end = s.tempo.tick_to_samples(cv.c0 + t, s.sample_rate);
            if app.trim_clip(clip, false, end).is_ok() {
                app.status.set(clip_length_text(cv.cycle.map_or(t, |(_, e)| e.min(t)), cv.cycle.map(|_| t)));
            }
        }
    }
}

/// Wheel: scroll pitch (Shift: time); Ctrl+wheel zooms time, Ctrl+Shift+wheel or Alt+wheel zooms keys.
fn wheel(app: &mut StudioApp, ui: &Ui, map: &Map, body: Rect) {
    let Some(pos) = ui.input(|i| i.pointer.hover_pos()) else { return };
    // The layer check: a dialog or its scrim over the view takes the wheel (#244).
    if !body.contains(pos) || !ui.rect_contains_pointer(body) {
        return;
    }
    // The wheel event's own modifiers when there is one (synthetic input sends no key changes).
    let wheel_mods = |i: &egui::InputState| {
        i.events
            .iter()
            .rev()
            .find_map(|e| if let egui::Event::MouseWheel { modifiers, .. } = e { Some(*modifiers) } else { None })
            .unwrap_or(i.modifiers)
    };
    let (delta, zoom, mods) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), wheel_mods(i)));
    let zoom_keys = |app: &mut StudioApp, f: f32| {
        let anchor = map.rows.rank(map.top) - (pos.y - map.gy0) / map.kh;
        let kh = (app.ui.keys.key_h * f).clamp(6.0, 40.0);
        app.ui.keys.key_h = kh;
        app.keys.top = map.rows.pitch(anchor + (pos.y - map.gy0) / kh);
    };
    if (zoom - 1.0).abs() > 1e-4 {
        if mods.shift {
            zoom_keys(app, zoom);
        } else {
            let anchor = map.tick(pos.x);
            let z = (app.ui.keys.px_per_quarter * zoom).clamp(8.0, 800.0);
            app.ui.keys.px_per_quarter = z;
            app.keys.scroll = anchor - f64::from(pos.x - map.gx0) / (f64::from(z) / PPQ as f64);
        }
        return;
    }
    if mods.alt || (mods.command && mods.shift) {
        let d = if delta.y.abs() > delta.x.abs() { delta.y } else { delta.x };
        if d.abs() > 0.1 {
            zoom_keys(app, (d * 0.005).exp());
        }
        return;
    }
    // Shift+vertical arrives as a horizontal delta already (see `arrange::wheel_pan`).
    if delta.x.abs() > 0.1 {
        app.keys.scroll -= crate::arrange::wheel_pan(ui, delta.x) * f64::from(body.max.x - map.gx0) / map.ppt;
    }
    if delta.y.abs() > 0.1 {
        app.keys.top = map.rows.pitch(map.rows.rank(app.keys.top) + delta.y / map.kh);
    }
}

/// The arrangement's empty-lane hint: instrument and MIDI tracks with no clip say how to make one.
pub fn lane_hints(app: &mut StudioApp, ui: &Ui, tl: Rect, tracks: &[crate::arrange::TrackRow]) {
    let s = app.engine.session_arc();
    let mut ids = Vec::new();
    for row in tracks {
        let Some(t) = s.track(TrackId(row.id)) else { continue };
        if !t.kind.is_midi() || !t.clips().is_empty() {
            continue;
        }
        ids.push(row.id);
        let lane = Rect::from_min_max(pos2(row.lane[0], row.lane[1]), pos2(row.lane[2], row.lane[3])).intersect(tl);
        if lane.height() > 12.0 {
            ui.painter().with_clip_rect(tl).text(
                pos2(lane.min.x + 12.0, lane.center().y),
                Align2::LEFT_CENTER,
                "Double-click a lane to create a MIDI clip",
                FontId::proportional(11.5),
                TOKENS.text_dim,
            );
        }
    }
    app.keys.layout.hint_tracks = ids;
}

#[cfg(test)]
mod ghost_tests {
    use super::*;

    #[test]
    fn a_degenerate_cycle_on_a_long_clip_walks_a_bounded_number_of_cycles() {
        let bar = PPQ * 4;
        let notes: Vec<Note> =
            (0..500).map(|i| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: i % 4, length: 1 }).collect();
        let cv = ClipView {
            track: TrackId(1),
            c0: 0,
            len: 4,
            full: 600 * bar,
            cycle: Some((0, 4)),
            first: 0,
            note_src: (0..notes.len()).collect(),
            notes,
            ctrls: Vec::new(),
            ctrl_src: Vec::new(),
            hidden_notes: 0,
            name: String::new(),
        };
        let (ghosts, walked) = cv.ghosts((0, 600 * bar));
        assert!(walked <= MAX_GHOST_CYCLES, "walked {walked} cycles");
        assert!(ghosts.len() <= MAX_GHOSTS);
        // Off screen (before the repeats or past the end): nothing is built.
        assert_eq!(cv.ghosts((0, 4)), (Vec::new(), 0));
        assert_eq!(cv.ghosts((600 * bar, 601 * bar)), (Vec::new(), 0));
    }
}

#[cfg(test)]
mod ghost_style_tests {
    use super::*;

    #[test]
    fn a_ghost_paints_fainter_and_outlined_next_to_the_faintest_real_note() {
        let (fill, line) = ghost_colors();
        let faintest_note = TOKENS.accent.gamma_multiply(NOTE_MIN_ALPHA);
        assert_ne!(fill, faintest_note);
        assert!(u32::from(fill.a()) * 2 < u32::from(faintest_note.a()), "the ghost fill is well under any real note's");
        assert!(line.a() > fill.a(), "outlined, so the repeat stays legible");
    }
}
