//! Slice 7: automation lanes under a track, the track's automation mode, and the write pass.
//!
//! The "A" toggle on a track header (Ableton's automation toggle; the A key does the same for the
//! focused track) shows the track's lanes under its row, opening Volume the first time. Each lane
//! has a header in the track list (its parameter, picked from Volume, Pan, Mute, each send's
//! level, pan and mute, and every device parameter; "+" adds a lane, "x" closes it; every lane
//! header looks the same: the track's mode, Off, Read, Touch, Latch or Write, is on the track's
//! header, left of A, #516) and draws its points on the
//! arrangement's time axis at the arrangement's zoom. Double-click adds a point (snapped to the
//! visible grid), dragging a point moves it (vertical: value, horizontal: time; Shift: ten times
//! finer and no snap), a drag on empty lane rubber-band selects, Delete removes the selected
//! points. Each gesture is one undo step. Which lanes are open and their heights are view state
//! in [`crate::UiState`], never in the document.
//!
//! While playing, tracks in Write record the fader, and tracks in Touch or Latch record the control
//! being moved (Latch keeps writing it after release until Stop or until the track leaves Latch),
//! through `automation.set_point` with `from` (the write pass `transit-ui-egui` runs, plan 06
//! section 3). A pass is one undo step. Clicking a fader, knob or send highlights its lane when that lane is open. In Touch the
//! mix does not read a held control's lane and returns to it over a short ramp on release (#188):
//! the pass tells the engine what is held every frame (`Engine::set_touched`).
//!
//! Model and engine gaps (plan 06 leaks): lanes are linear only (no curve shapes, L38); the mix
//! does not read send pan or send mute lanes (L39); hosted plug-ins list only the parameters the
//! document already holds (no Player query for a plug-in's parameters, L40). Stereo pan is two
//! panners (L10): the Pan lane is a balance lane that writes both panners' lanes.

mod identity;
mod lane;
pub(crate) mod lane_height;
pub use lane::{Lane, device_info};
pub use lane_height::{LANE_H, LANE_MAX, LANE_MIN};

pub(crate) mod grab;
mod pass;
mod shifted;
pub(crate) mod stamps;
pub(crate) use pass::{
    beside_pass, discard, hosted_touch, lane_control, note_merged, note_pass_edit, passing, question_waits, release_left_latches, run_beside_pass,
    run_in_pass, unfinished, write_pass,
};
use pass::{end_track_runs, thin_after_pass};

use crate::StudioApp;
use crate::arrange::{Map, R4, RowGeo, r4};
use crate::fine;
use crate::grid::GridView;
use crate::mixer::MenuItem;
use crate::theme::{self, TOKENS};
use egui::{Align2, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use std::collections::HashMap;
use transit_model::{AutoParam, AutomationMode, Session, Track, TrackId};
use transit_time::Samples;

/// Space above and below the curve inside a lane.
const PAD: f32 = 7.0;
/// How close (points) a press must be to a point to grab it.
const GRAB: f32 = 7.0;
/// The write pass writes a point at most this often (seconds).
const WRITE_STEP_S: f64 = 0.02;
/// A point drag moves in time only after the pointer travels this far sideways (points).
const DRAG_SLOP: f32 = 3.0;
/// A gap of more than this many write steps is a locate: the pass starts a new segment.
const WRITE_GAP_STEPS: i64 = 4;
/// The merge key of a write pass.
const PASS: &str = "automation_pass";
/// The modes the mode menu offers (Logic's terms; the engine's Touch/Latch and Trim are left out).
pub const MODES: [AutomationMode; 5] =
    [AutomationMode::Off, AutomationMode::Read, AutomationMode::Touch, AutomationMode::Latch, AutomationMode::Write];

/// An open lane: which track, which parameter (a [`Lane`] id) and how tall. View state.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LaneView {
    pub track: TrackId,
    pub lane: String,
    pub height: f32,
}

/// The flat groups of `t`, as (section, label, lane id). Both the popup and the query use this list.
fn base_choices(app: &mut StudioApp, s: &Session, t: &Track) -> Vec<(String, String, String)> {
    let mut v = Vec::new();
    for l in [Lane::Volume, Lane::Pan, Lane::Mute].into_iter().filter(|l| l.valid(t)) {
        v.push(("Mixer".to_string(), l.label(app, s, t), l.id()));
    }
    for (i, snd) in t.mixer.sends.iter().enumerate() {
        if snd.is_none() {
            continue;
        }
        let i = u8::try_from(i).unwrap_or(0);
        for l in [Lane::SendLevel(i), Lane::SendPan(i), Lane::SendMute(i)] {
            v.push(("Sends".to_string(), l.label(app, s, t), l.id()));
        }
    }
    for (index, effect) in t.midi_effects.iter().enumerate() {
        let Some(slot) = AutoParam::midi_effect_slot(index) else { break };
        // The same ParamInfo table the effect and its command use, including future registry
        // entries; a hosted stage's registry table from the hosts' cache (ADR 0064 HM3: it lists the
        // parameters of a stage the session holds, and offers no way to add one).
        let table = lane::midi_effect_info(&effect.plugin);
        let params: Vec<&str> = match table {
            Some(info) => info.params.iter().map(|p| p.id).collect(),
            None => effect.params.keys().map(String::as_str).collect(),
        };
        for param in params {
            let lane = Lane::Plugin { slot, param: param.to_string() };
            v.push(("MIDI effects".into(), lane.label(app, s, t), lane.id()));
        }
    }
    // ADR 0034: a macro lane belongs to the rack, never to its member tracks.
    if let Some(rack) = &t.rack {
        for index in 0..rack.macros.len() {
            let lane = Lane::Plugin { slot: transit_model::MACRO_SLOT, param: transit_model::macro_param(index) };
            v.push(("Macros".into(), lane.label(app, s, t), lane.id()));
        }
    }
    v
}

/// The devices of `t` (the instrument, then the inserts) as (slot, device).
pub(crate) fn devices_of(t: &Track) -> impl Iterator<Item = (u8, &transit_model::Insert)> {
    t.instrument
        .iter()
        .map(|i| (AutoParam::INSTRUMENT_SLOT, i))
        .chain(t.mixer.inserts.iter().enumerate().filter_map(|(slot, ins)| Some((u8::try_from(slot).unwrap_or(0), ins.as_ref()?))))
}

/// The lanes `t` can show, as (section, label, lane id): the mixer's, each send's, each device's.
pub fn choices(app: &mut StudioApp, s: &Session, t: &Track) -> Vec<(String, String, String)> {
    let mut v = base_choices(app, s, t);
    for (slot, ins) in devices_of(t) {
        let dev = app.plugin_name(&ins.plugin, false);
        let ids: Vec<(String, String)> = match device_info(&ins.plugin) {
            Some(info) => info.params.iter().map(|p| (p.id.to_string(), p.name.to_string())).collect(),
            // A hosted plug-in whose table is not cached yet (never loaded this run): the
            // parameters the document holds, by id.
            None => ins.params.keys().map(|k| (k.clone(), format!("param {k}"))).collect(),
        };
        for (id, name) in ids {
            v.push((dev.clone(), name, Lane::Plugin { slot, param: id }.id()));
        }
    }
    v
}

/// One device's parameter model for the picker: from the cached table (built once per table), or,
/// for a plug-in whose table is not cached yet, the parameters the document holds.
pub(crate) fn device_model(app: &mut StudioApp, ins: &transit_model::Insert) -> std::sync::Arc<crate::automation_picker::DeviceModel> {
    match device_info(&ins.plugin) {
        Some(info) => app.auto.picker.model(&ins.plugin, info),
        None => {
            let names: Vec<String> = ins.params.keys().map(|k| format!("param {k}")).collect();
            std::sync::Arc::new(crate::automation_picker::DeviceModel::build(
                ins.params.keys().zip(&names).map(|(k, n)| (k.as_str(), n.as_str(), "")),
            ))
        }
    }
}

/// The picker's popup body: the search box, the mixer and send lanes, then each device's
/// parameters grouped (or matched, with a search). Returns the chosen lane id.
fn picker_body(app: &mut StudioApp, ui: &mut Ui, s: &Session, t: &Track, current: &str, menu: &mut Vec<MenuItem>) -> Option<String> {
    use crate::automation_picker::{DeviceView, device};
    let mut query = std::mem::take(&mut app.auto.picker.query);
    let focus = std::mem::take(&mut app.auto.picker.focus);
    let te = crate::chrome::text_field(ui, egui::TextEdit::singleline(&mut query).hint_text("Search parameters").desired_width(f32::INFINITY));
    if focus {
        te.request_focus();
    }
    let enter = te.lost_focus() && crate::modal::reaches(ui) && ui.input(|i| crate::shortcuts::hit(i, crate::shortcuts::Action::PickerPickFirst));
    let searching = !query.trim().is_empty();
    let mut picked = None;
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
    let devs: Vec<_> =
        devices_of(t).map(|(slot, ins)| (slot, app.plugin_name(&ins.plugin, false), ins.plugin.clone(), device_model(app, ins))).collect();
    let base = base_choices(app, s, t);
    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
        let mut section = String::new();
        for (sec, label, id) in base {
            if searching && !words.iter().all(|w| label.to_lowercase().contains(w)) {
                continue;
            }
            if sec != section {
                ui.label(egui::RichText::new(&sec).small().color(TOKENS.text_dim));
                section = sec;
            }
            let b = crate::menus::check_button(ui, id == current, label.as_str());
            menu.push(MenuItem::at(ui, label.clone(), id.clone(), b.rect));
            if b.clicked() || (enter && searching && picked.is_none()) {
                picked = Some(id);
            }
        }
        for (slot, name, plugin, model) in &devs {
            let recent = app.auto.picker.recent.get(plugin).map_or(&[][..], Vec::as_slice);
            let v = DeviceView { name, slot: *slot, model, recent, mapped: None };
            let found = searching.then(|| model.search(&query));
            if let Some(id) = device(ui, &v, found.as_deref(), current, menu) {
                picked = picked.take().or(Some(id));
            }
            if enter
                && picked.is_none()
                && let Some(&i) = found.as_ref().and_then(|f| f.first())
            {
                picked = Some(Lane::Plugin { slot: *slot, param: model.entries[i].id.clone() }.id());
            }
        }
    });
    app.auto.picker.query = query;
    if picked.is_some() {
        ui.close();
    }
    picked
}

/// A selected point.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PointRef {
    pub track: u64,
    pub lane: String,
    pub at: Samples,
}

/// A point drag. The pressed point is the anchor; every selected point of the lane moves by the
/// anchor's delta in time (samples) and in height (the lane's 0..1 scale).
#[derive(Debug, Clone)]
pub struct PointDrag {
    pub track: TrackId,
    pub lane: String,
    pub orig_at: Samples,
    pub orig_v: f32,
    /// The anchor's current time and value, and the delta applied so far.
    pub cur_at: Samples,
    pub cur_v: f32,
    pub cur_dk: f32,
    pub press: Pos2,
    pub key: String,
    /// The moving points as they were when the drag began, by time.
    pub group: Vec<(Samples, f32)>,
    /// The lane's other points: the moving ones never cross or replace them.
    pub fixed: Vec<Samples>,
}

impl PointDrag {
    /// The time delta nearest `dt` that keeps every moving point between its fixed neighbors
    /// and at or after zero.
    fn clamp_dt(&self, dt: Samples) -> Samples {
        let (mut lo, mut hi) = (Samples::MIN, Samples::MAX);
        for (at, _) in &self.group {
            lo = lo.max(self.fixed.iter().copied().filter(|f| f < at).max().map_or(0, |f| f + 1) - at);
            hi = hi.min(self.fixed.iter().copied().filter(|f| f > at).min().map_or(Samples::MAX, |f| f - 1).saturating_sub(*at));
        }
        dt.clamp(lo, hi.max(lo))
    }

    /// The height delta nearest `dk` that keeps every moving point inside 0..1.
    fn clamp_dk(&self, dk: f32, norms: &[f32]) -> f32 {
        let lo = norms.iter().map(|k| -k).fold(f32::MIN, f32::max);
        let hi = norms.iter().map(|k| 1.0 - k).fold(f32::MAX, f32::min);
        dk.clamp(lo, hi.max(lo))
    }
}

/// A gesture on a lane.
#[derive(Debug, Clone)]
pub enum AutoGesture {
    Point(Box<PointDrag>),
    Band { track: TrackId, lane: String, press: Pos2 },
    Height { track: TrackId, lane: String, start_h: f32, press_y: f32 },
}

/// One point as last drawn.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PointRow {
    pub at: Samples,
    pub value: f32,
    pub x: f32,
    pub y: f32,
    pub selected: bool,
}

/// One lane as last drawn (for `ui.inspect`; scripts drive the lanes with these rects).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LaneRow {
    pub track: u64,
    pub lane: String,
    pub label: String,
    /// The lane's header in the track list, and its area on the timeline.
    pub header: R4,
    pub area: R4,
    /// The parameter picker, "+" (another lane), "x" (close the lane).
    pub picker: R4,
    pub add: R4,
    pub close: R4,
    /// The bottom edge of the header: drag to change the lane's height.
    pub height_handle: R4,
    pub height: f32,
    /// The value at the playhead (or cursor) in the parameter's unit, and as a number.
    pub readout: String,
    /// Where the readout was painted (zero: hidden, no room for it).
    pub readout_rect: R4,
    pub value: f32,
    /// The marker on the curve at the playhead (or cursor).
    pub marker: [f32; 2],
    pub highlighted: bool,
    pub points: Vec<PointRow>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AutoLayout {
    pub lanes: Vec<LaneRow>,
    /// The open picker's or mode menu's entries.
    pub menu: Vec<MenuItem>,
    /// The rubber band being dragged.
    pub band: Option<R4>,
    pub selected: Vec<PointRef>,
    /// A write pass is recording.
    pub writing: bool,
    pub points_written: usize,
    /// Points the last thinning removed, and whether a pass ending thins (Automation menu).
    pub thinned: usize,
    pub thin_after_write: bool,
}

/// How long after the last value a hosted editor sent its parameter counts as still held (seconds).
/// The hosts forward values only, not the plug-in's begin/end-edit gestures, so a run of changes
/// less than this far apart is one gesture.
pub const HOSTED_HOLD_S: f64 = 0.15;

/// How long a moved plug-in parameter counts as held.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hold {
    /// While the pointer is down (a built-in panel or window).
    Pointer,
    /// Until this time (a hosted editor, which egui cannot see the pointer in).
    Until(f64),
}

/// A plug-in parameter being moved: the plug-in counterpart of a mixer fader's `MixGesture`.
/// `fresh` holds until a write pass has seen it, so a click (toggle, choice, double-click reset,
/// preset recall: the pointer is already up) still writes its one point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParamTouch {
    pub track: TrackId,
    pub lane: Lane,
    hold: Hold,
    fresh: bool,
}

#[derive(Debug, Default)]
pub struct AutoState {
    pub gesture: Option<AutoGesture>,
    /// The plug-in parameters being moved (see [`StudioApp::touch_param`]).
    pub(crate) touches: Vec<ParamTouch>,
    /// The picker's grouped models, search text and recently touched parameters (#65).
    pub(crate) picker: crate::automation_picker::PickerState,
    /// Slot identities from the last UI access, for lane/point remapping after chain edits.
    midi_chains: HashMap<TrackId, Vec<u64>>,
    pub selection: Vec<PointRef>,
    /// The lane of the mixer control last clicked (the mixer link).
    pub highlight: Option<(TrackId, String)>,
    pub layout: AutoLayout,
    serial: u64,
    /// The write pass: where each lane last wrote, the playhead at the last write, the latched
    /// lanes of Latch tracks (until Stop or until the track leaves Latch), and how many points it
    /// wrote.
    pub(crate) last: HashMap<(TrackId, String), Samples>,
    last_at: Option<Samples>,
    /// Per lane: the value last written, and where a still value skipped its latest step.
    last_v: HashMap<(TrackId, String), f32>,
    pub(crate) skipped: HashMap<(TrackId, String), Samples>,
    /// Lanes whose run ended because they stopped being written: `last` still says where, and the
    /// next point starts a new run (`pass::end_runs`).
    ended: std::collections::HashSet<(TrackId, String)>,
    pub(crate) latched: Vec<(TrackId, String)>,
    /// The tracks that were in a writing mode when that was last looked at
    /// (`pass::release_left_latches`): one in Latch that is not among them came from Read or Off.
    in_writing: Vec<TrackId>,
    /// Playback stopped since the write pass last ran (`playback_stopped`).
    stopped: bool,
    pub(crate) writing: bool,
    /// How many frames a save question has waited for the running pass to end
    /// (`pass::question_waits`).
    question_wait: u32,
    pub points_written: usize,
    /// The tracks the running pass wrote to (thinned when the pass or their Write ends).
    pub(crate) passed: Vec<TrackId>,
    /// Per written lane, the time spans the pass wrote (a locate starts a new span), and the undo
    /// counter after the pass's latest write: if it still holds at the end, the pass is the newest step.
    pub(crate) spans: HashMap<(TrackId, String), Vec<(Samples, Samples)>>,
    /// The session as it stood when the running pass began: the curve every guard of its curve
    /// protection holds (`pass::guard`).
    origin: Option<std::sync::Arc<transit_model::Session>>,
    pass_mark: u64,
    /// What the last thinning removed, for `ui.inspect`.
    pub thinned: usize,
    /// The tracks the recording pass records, taken when it was prepared (what `arm_recorder`
    /// armed): the refusal beside a take that may be shifted follows these, not the live R buttons.
    pub(crate) shift_pass: Vec<TrackId>,
    /// The tracks of that pass already told that automation writing is unavailable on them (the
    /// notice is said once per track and pass, [`StudioApp::shift_notice`]).
    shift_said: Vec<TrackId>,
    /// Tests: every notice said for the first time, in order.
    #[cfg(test)]
    pub(crate) shift_notices: Vec<String>,
    /// Tests: the double of the shifted-take seam, per track ([`StudioApp::shifted_take`]).
    #[cfg(test)]
    shift_double: HashMap<TrackId, transit_engine::shifted_writing::ShiftedTake>,
    /// The points waiting for the mix's report of where their values took effect (ADR 0058 P.8).
    pub(crate) stamps: stamps::Stamps,
    /// Relative grabs of stamped controls and their origins (the grab rule, [`grab`]).
    pub(crate) grabs: grab::Grabs,
}

impl StudioApp {
    /// The track's open lanes, in order (none while its automation is hidden).
    pub fn lane_views(&self, t: &Track) -> Vec<LaneView> {
        if !self.ui.auto_shown.contains(&t.id) {
            return Vec::new();
        }
        self.ui.auto_lanes.iter().filter(|v| v.track == t.id && Lane::parse(&v.lane).is_some_and(|l| l.valid(t))).cloned().collect()
    }

    /// The value a mixer control shows while its track reads automation: the lane's value at the
    /// playhead. `None` when the track does not read (Off, Write, Trim), the lane has no points,
    /// or the user holds the control. It reads the same source as the lane readout and issues
    /// no command.
    pub fn followed(&self, t: &Track, lane: &Lane) -> Option<f32> {
        use AutomationMode as M;
        if !matches!(t.mixer.automation_mode, M::Read | M::Touch | M::Latch | M::TouchLatch) {
            return None;
        }
        if self.mixer.gesture.is_some_and(|g| Lane::of_target(g.target) == (t.id, lane.clone())) {
            return None;
        }
        if self.auto.touches.iter().any(|x| x.track == t.id && x.lane == *lane) {
            return None;
        }
        if *lane == Lane::Volume && matches!(&self.arrange.gesture, Some(crate::arrange::Gesture::Volume { track, .. }) if *track == t.id) {
            return None;
        }
        lane.params(t).first().and_then(|p| t.lane(p)).filter(|l| !l.points.is_empty())?;
        // At the drawn playhead: the value applied to the audio being heard (ADR 0072 section 3).
        Some(lane.value_at(t, self.heard_position()))
    }

    /// The value a built-in plug-in control shows while its track reads automation (see
    /// [`StudioApp::followed`]).
    pub(crate) fn followed_param(&self, key: (TrackId, usize), param: &str) -> Option<f32> {
        let (t, lane) = Lane::of_param(key.0, key.1, param)?;
        self.followed(self.engine.session().track(t)?, &lane)
    }

    /// A plug-in parameter was moved by the user: a built-in panel's knob or slider (the pointer
    /// holds it) or a hosted editor (it holds it `HOSTED_HOLD_S` after its latest value). The write
    /// pass records it in Write, Touch and Latch like a fader move; Read only shows the lane's
    /// value again afterwards.
    pub(crate) fn touch_param(&mut self, track: TrackId, slot: usize, param: &str, hosted: bool) {
        let Some((track, lane)) = Lane::of_param(track, slot, param) else { return };
        if hosted && let Some(plugin) = self.engine.session().track(track).and_then(|t| lane.device(t)).map(|i| i.plugin.clone()) {
            self.auto.picker.touched(&plugin, param);
        }
        let hold = if hosted { Hold::Until(self.last_frame.unwrap_or_default() + HOSTED_HOLD_S) } else { Hold::Pointer };
        match self.auto.touches.iter_mut().find(|x| x.track == track && x.lane == lane) {
            Some(x) => x.hold = hold,
            None => self.auto.touches.push(ParamTouch { track, lane, hold, fresh: true }),
        }
    }

    /// The A toggle: show or hide a track's lanes (Volume the first time). View state only.
    pub fn toggle_automation(&mut self, t: TrackId) {
        if let Some(i) = self.ui.auto_shown.iter().position(|x| *x == t) {
            self.ui.auto_shown.remove(i);
            self.auto.selection.retain(|p| p.track != t.0);
            return;
        }
        self.ui.auto_shown.push(t);
        let has = self.engine.session().track(t).is_some_and(|tr| !self.lane_views(tr).is_empty());
        if !has {
            self.ui.auto_lanes.push(LaneView { track: t, lane: Lane::Volume.id(), height: LANE_H });
        }
    }

    /// "+" on a lane: another lane under it, for the first parameter not open yet.
    pub fn add_lane(&mut self, t: TrackId, after: &str) {
        self.sync_midi_lanes();
        let s = self.engine.session_arc();
        let Some(tr) = s.track(t) else { return };
        let open: Vec<String> = self.ui.auto_lanes.iter().filter(|v| v.track == t).map(|v| v.lane.clone()).collect();
        let Some((_, _, id)) = choices(self, &s, tr).into_iter().find(|c| !open.contains(&c.2)) else {
            self.status.set("Every parameter of this track has a lane");
            return;
        };
        let at = self.ui.auto_lanes.iter().position(|v| v.track == t && v.lane == after).map_or(self.ui.auto_lanes.len(), |i| i + 1);
        self.ui.auto_lanes.insert(at, LaneView { track: t, lane: id, height: LANE_H });
    }

    /// "x" on a lane: close it; closing the last one hides the track's automation.
    pub fn close_lane(&mut self, t: TrackId, lane: &str) {
        self.ui.auto_lanes.retain(|v| !(v.track == t && v.lane == lane));
        self.auto.selection.retain(|p| !(p.track == t.0 && p.lane == lane));
        let s = self.engine.session_arc();
        if s.track(t).is_some_and(|tr| self.lane_views(tr).is_empty()) {
            self.ui.auto_shown.retain(|x| *x != t);
        }
    }

    /// The picker: show `to` in place of `from` (or bring an open `to` here).
    pub fn pick_lane(&mut self, t: TrackId, from: &str, to: &str) {
        self.sync_midi_lanes();
        if from == to {
            return;
        }
        self.ui.auto_lanes.retain(|v| !(v.track == t && v.lane == to));
        if let Some(v) = self.ui.auto_lanes.iter_mut().find(|v| v.track == t && v.lane == from) {
            v.lane = to.to_string();
        }
        self.auto.selection.retain(|p| !(p.track == t.0 && p.lane == from));
    }

    /// The track's automation mode (`mix.automation_mode`: a document change, one undo step).
    pub fn set_automation_mode(&mut self, t: TrackId, mode: AutomationMode) -> Result<Value, String> {
        let params = json!({"tracks": [t.0], "mode": mode.label()});
        let writes =
            |m: AutomationMode| matches!(m, AutomationMode::Write | AutomationMode::Touch | AutomationMode::Latch | AutomationMode::TouchLatch);
        if self.auto.writing && self.auto.passed.contains(&t) && !writes(mode) {
            // Leaving Write mid-pass: its runs end, what it wrote is thinned, then the mode changes,
            // all in the pass's step.
            end_track_runs(self, t);
            self.auto.passed.retain(|x| *x != t);
            thin_after_pass(self, &[t], false);
            let r = self.execute_ui_merged("mix.automation_mode", &params, PASS).map_err(|e| e.to_string());
            release_left_latches(self);
            return r;
        }
        self.run("mix.automation_mode", params)
    }

    /// Commands as one undo step of their own, or as part of the gesture `key`.
    fn auto_exec(&mut self, cmds: Vec<(&'static str, Value)>, key: Option<&str>) -> Result<(), String> {
        let own = key.is_none();
        let key = key.map_or_else(
            || {
                self.auto.serial += 1;
                format!("auto:{}", self.auto.serial)
            },
            str::to_string,
        );
        if own {
            self.end_gesture();
        }
        let mut res = Ok(());
        for (id, p) in cmds {
            if let Err(e) = self.execute_point_edit(id, &p, &key) {
                self.status.set(e.to_string());
                res = Err(e.to_string());
                break;
            }
        }
        if own {
            self.end_gesture();
        }
        res
    }

    /// Add a point (double-click on a lane): one undo step.
    pub fn add_point(&mut self, t: TrackId, lane: &str, at: Samples, v: f32) -> Result<(), String> {
        self.sync_midi_lanes();
        let s = self.engine.session_arc();
        let (Some(tr), Some(l)) = (s.track(t), Lane::parse(lane)) else { return Err("no such lane".into()) };
        let r = self.auto_exec(l.set_cmds(tr, at.max(0), v, None), None);
        if r.is_ok() {
            self.auto.selection = vec![PointRef { track: t.0, lane: lane.to_string(), at: at.max(0) }];
        }
        r
    }

    /// Delete the selected points: one undo step. Nothing selected: nothing happens.
    pub fn delete_points(&mut self) -> Result<usize, String> {
        self.sync_midi_lanes();
        let sel = std::mem::take(&mut self.auto.selection);
        let s = self.engine.session_arc();
        let mut cmds = Vec::new();
        for p in &sel {
            if let (Some(tr), Some(l)) = (s.track(TrackId(p.track)), Lane::parse(&p.lane)) {
                cmds.extend(l.clear_cmds(tr, p.at));
            }
        }
        if cmds.is_empty() {
            return Ok(0);
        }
        self.auto_exec(cmds, None)?;
        self.status.set(format!("Deleted {} automation point{}", sel.len(), if sel.len() == 1 { "" } else { "s" }));
        Ok(sel.len())
    }

    /// Clear the point selection (a click elsewhere, Escape).
    pub fn clear_points(&mut self) {
        self.auto.selection.clear();
    }

    /// Drop selected points the document no longer has (after an undo, say).
    fn prune_selection(&mut self) {
        self.sync_midi_lanes();
        let s = self.engine.session_arc();
        self.auto
            .selection
            .retain(|p| s.track(TrackId(p.track)).zip(Lane::parse(&p.lane)).is_some_and(|(t, l)| l.points(t).iter().any(|(at, _)| *at == p.at)));
    }
}

/// Keys of the lanes: A shows the focused track's lanes; with points selected, Delete removes
/// them and Escape deselects them (before the arrangement's Delete takes clips).
pub fn shortcuts(app: &mut StudioApp, ctx: &egui::Context) {
    use crate::shortcuts::{Action as A, pressed};
    app.sync_midi_lanes();
    if ctx.egui_wants_keyboard_input() || app.dialog.is_some() {
        return;
    }
    if pressed(ctx, A::ToggleAutomation)
        && let Some(t) = app.focus_track()
    {
        app.toggle_automation(t);
    }
    if app.auto.selection.is_empty() || app.mixer.hover.is_some() {
        return;
    }
    if pressed(ctx, A::DeletePoints) {
        let _ = app.delete_points();
    }
    if pressed(ctx, A::DeselectPoints) {
        app.clear_points();
    }
}

/// The lane of the control the pointer just pressed in the mixer or the device chain, or the
/// header volume being dragged: it is highlighted when open (the mixer link).
fn follow_touch(app: &mut StudioApp, ui: &Ui) {
    let pressed = ui.input(|i| i.pointer.primary_pressed() || i.pointer.primary_down());
    let target = app.mixer.gesture.map(|g| g.target).or_else(|| app.mixer.hover.filter(|_| pressed));
    if let Some(t) = target {
        let (track, lane) = Lane::of_target(t);
        app.auto.highlight = Some((track, lane.id()));
    } else if let Some(crate::arrange::Gesture::Volume { track, .. }) = &app.arrange.gesture {
        app.auto.highlight = Some((*track, Lane::Volume.id()));
    }
}

/// The grid step in force, in ticks: the arrangement's grid settings ([`crate::grid`]) at this
/// zoom. The same step the arrangement draws its lines at.
pub fn grid_ticks(s: &Session, spp: f64, g: &GridView) -> i64 {
    crate::grid::ticks(crate::grid::px_per_tick(s, spp), crate::grid::bar_ticks(s), g)
}

/// `at` snapped to the grid (unchanged when snapping is off), never before the session start:
/// bar 1 without a pre-count zone, the zone's start with one (ADR 0052 decision 4).
pub fn snap(s: &Session, spp: f64, g: &GridView, at: Samples) -> Samples {
    if !g.snap_enabled {
        return at;
    }
    snapped(s, spp, g, crate::at_or_after_start(s, at), |x| crate::at_or_after_start(s, x))
}

/// `at` snapped to the grid like [`snap`] (unchanged when snapping is off), then floored at
/// `floor`: a start trim's floor may be before the session start, at the clip's hidden content
/// (ADR 0052 decision 7). The pointer is snapped before the floor applies, so a drag past an
/// off-grid floor lands on the floor itself, never on the grid line after it.
pub fn snap_at_or_after(s: &Session, spp: f64, g: &GridView, at: Samples, floor: Samples) -> Samples {
    if !g.snap_enabled {
        return at.max(floor);
    }
    snapped(s, spp, g, at, |x| x.max(floor))
}

/// `at` on the nearest grid line, passed through `floor`.
fn snapped(s: &Session, spp: f64, g: &GridView, at: Samples, floor: impl Fn(Samples) -> Samples) -> Samples {
    let step = grid_ticks(s, spp, g).max(1);
    let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
    let line = ((tick as f64 / step as f64).round() as i64).saturating_mul(step);
    floor(s.tempo.tick_to_samples(line, s.sample_rate))
}

/// A drag of `dx` samples from `start`, quantized to the grid as a delta (Logic's relative
/// snap): a start on the grid lands on it, an off-grid start keeps its offset. Same grid as
/// [`snap`], and the same floor at the session start; unchanged when snapping is off.
pub fn snap_delta(s: &Session, spp: f64, g: &GridView, start: Samples, dx: Samples) -> Samples {
    if !g.snap_enabled {
        return dx;
    }
    let step = grid_ticks(s, spp, g).max(1);
    let t0 = s.tempo.samples_to_ticks(crate::at_or_after_start(s, start), s.sample_rate);
    let t1 = s.tempo.samples_to_ticks(crate::at_or_after_start(s, start.saturating_add(dx)), s.sample_rate);
    let q = ((t1 - t0) as f64 / step as f64).round() as i64;
    let to = crate::at_or_after_start(s, s.tempo.tick_to_samples(t0.saturating_add(q.saturating_mul(step)), s.sample_rate));
    to - s.tempo.tick_to_samples(t0, s.sample_rate)
}

/// A lane's value-to-y mapping.
#[derive(Clone, Copy)]
struct Ys {
    top: f32,
    h: f32,
}

impl Ys {
    fn y(&self, k: f32) -> f32 {
        self.top + PAD + (1.0 - k.clamp(0.0, 1.0)) * (self.h - 2.0 * PAD).max(1.0)
    }
    fn k(&self, y: f32) -> f32 {
        1.0 - (y - self.top - PAD) / (self.h - 2.0 * PAD).max(1.0)
    }
}

/// Draw every open lane (header in the track list, curve on the timeline) and take its input.
/// Called after the timeline's own input, so a lane takes the clicks inside it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn lanes(app: &mut StudioApp, ui: &mut Ui, s: &Session, map: Map, tl: Rect, list: Rect, rows: &[&Track], geo: &RowGeo, vscroll: f32) {
    follow_touch(app, ui);
    app.prune_selection();
    let mut layout = AutoLayout { menu: std::mem::take(&mut app.auto.layout.menu), ..AutoLayout::default() };
    layout.menu.clear();
    // The value marker sits on the drawn (heard) playhead (ADR 0072 section 3).
    let pos = app.heard_position();
    for (i, t) in rows.iter().enumerate() {
        let views = &geo.auto_views[i];
        if views.is_empty() {
            continue;
        }
        let mut y = tl.min.y + geo.tops[i] - vscroll + geo.main[i] + geo.take_count[i] as f32 * geo.take[i];
        // Indented by the track's group depth, as its header is, so the group bars beside the lane
        // (`arrange::tracks::group_brackets`) never cover it.
        let indent = crate::groups::depth(s, t) as f32 * crate::groups::INDENT;
        for (k, v) in views.iter().enumerate() {
            let h = geo.automation[i][k];
            let Some(lane) = Lane::parse(&v.lane) else { continue };
            let area = Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + h));
            let header = Rect::from_min_max(pos2(list.min.x + 12.0 + indent, y), pos2(list.max.x - 4.0, y + h));
            let mut row = LaneRow {
                track: t.id.0,
                lane: v.lane.clone(),
                label: lane.label(app, s, t),
                header: r4(header),
                area: r4(area),
                height: h,
                ..LaneRow::default()
            };
            row.highlighted = app.auto.highlight.as_ref().is_some_and(|(ht, hl)| *ht == t.id && *hl == v.lane);
            if area.max.y >= tl.min.y && area.min.y <= tl.max.y {
                lane_area(app, ui, s, t, &lane, map, tl, area, pos, &mut row);
                lane_header(app, ui, t, &lane, list, header, &mut row, &mut layout.menu);
            }
            layout.lanes.push(row);
            y += h;
        }
    }
    if let Some(AutoGesture::Band { press, .. }) = &app.auto.gesture
        && let Some(now) = ui.input(|i| i.pointer.latest_pos())
    {
        let r = Rect::from_two_pos(*press, now);
        let p = ui.painter().with_clip_rect(tl);
        p.rect_filled(r, 0.0, TOKENS.accent.gamma_multiply(0.15));
        p.rect_stroke(r, 0.0, Stroke::new(1.0, TOKENS.accent), StrokeKind::Inside);
        layout.band = Some(r4(r));
    }
    layout.selected = app.auto.selection.clone();
    layout.writing = app.auto.writing;
    layout.points_written = app.auto.points_written;
    layout.thinned = app.auto.thinned;
    layout.thin_after_write = app.ui.thin_after_write;
    app.auto.layout = layout;
}

/// The lane on the timeline: the curve, its points, the playhead's value marker, and the input.
#[allow(clippy::too_many_arguments)]
fn lane_area(app: &mut StudioApp, ui: &mut Ui, s: &Session, t: &Track, lane: &Lane, map: Map, tl: Rect, area: Rect, pos: Samples, row: &mut LaneRow) {
    let p = ui.painter().with_clip_rect(area.intersect(tl));
    let ys = Ys { top: area.min.y, h: area.height() };
    let color = theme::rgb(t.color);
    p.rect_filled(area, 0.0, TOKENS.bg);
    p.line_segment([area.left_top(), area.right_top()], Stroke::new(1.0, TOKENS.line));
    let pts = lane.points(t);
    let lid = lane.id();
    // The curve across the visible part: the value at each edge, the points between, and steps
    // for mute lanes.
    let x0 = tl.min.x;
    let x1 = tl.max.x;
    let at_y = |at: Samples| ys.y(lane.norm(t, lane.value_at(t, at)));
    let mut line = vec![pos2(x0, at_y(map.at(x0)))];
    let mut prev_y = line[0].y;
    for (at, v) in &pts {
        let x = map.x(*at);
        if x <= x0 || x >= x1 {
            continue;
        }
        let y = ys.y(lane.norm(t, *v));
        if lane.is_step() {
            line.push(pos2(x, prev_y));
        }
        line.push(pos2(x, y));
        prev_y = y;
    }
    line.push(pos2(x1, if lane.is_step() { prev_y } else { at_y(map.at(x1)) }));
    let ink = if pts.is_empty() { TOKENS.text_dim } else { color };
    p.add(egui::Shape::line(line, Stroke::new(if pts.is_empty() { 1.0 } else { 1.5 }, ink)));
    if pts.is_empty() {
        p.text(
            pos2(area.min.x + 8.0, area.min.y + 10.0),
            Align2::LEFT_CENTER,
            "Double-click to add a point",
            FontId::proportional(10.5),
            TOKENS.text_dim,
        );
    }
    for (at, v) in &pts {
        let c = pos2(map.x(*at), ys.y(lane.norm(t, *v)));
        let selected = app.auto.selection.iter().any(|q| q.track == t.id.0 && q.lane == lid && q.at == *at);
        row.points.push(PointRow { at: *at, value: *v, x: c.x, y: c.y, selected });
        if c.x < x0 - GRAB || c.x > x1 + GRAB {
            continue;
        }
        if selected {
            p.circle_filled(c, 4.5, TOKENS.selection_outline);
            p.circle_filled(c, 3.0, color);
        } else {
            p.circle_filled(c, 3.5, color);
            p.circle_stroke(c, 3.5, Stroke::new(1.0, TOKENS.bg));
        }
    }
    // The value at the playhead (or the cursor) follows playback.
    let v = lane.value_at(t, pos);
    let m = pos2(map.x(pos), ys.y(lane.norm(t, v)));
    row.value = v;
    row.readout = lane.text(t, v, app.ui.middle_c);
    row.marker = [m.x, m.y];
    if m.x >= x0 && m.x <= x1 {
        p.circle_stroke(m, 5.0, Stroke::new(1.5, TOKENS.accent));
    }
    if row.highlighted {
        p.rect_stroke(area.shrink(0.5), 0.0, Stroke::new(1.5, TOKENS.accent), StrokeKind::Inside);
    }
    lane_input(app, ui, s, t, lane, map, tl, area, ys, &pts);
}

/// The point under `pos` (within [`GRAB`]).
fn point_at(lane: &Lane, t: &Track, map: Map, ys: Ys, pts: &[(Samples, f32)], pos: Pos2) -> Option<(Samples, f32)> {
    pts.iter()
        .map(|(at, v)| ((*at, *v), pos2(map.x(*at), ys.y(lane.norm(t, *v))).distance(pos)))
        .filter(|(_, d)| *d <= GRAB)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(p, _)| p)
}

#[allow(clippy::too_many_arguments)]
fn lane_input(app: &mut StudioApp, ui: &mut Ui, s: &Session, t: &Track, lane: &Lane, map: Map, tl: Rect, area: Rect, ys: Ys, pts: &[(Samples, f32)]) {
    let lid = lane.id();
    let resp = ui.interact(area.intersect(tl), ui.id().with(("auto_lane", t.id.0, &lid)), Sense::click_and_drag());
    let mods = ui.input(|i| i.modifiers);
    if let Some(h) = resp.hover_pos()
        && app.auto.gesture.is_none()
        && point_at(lane, t, map, ys, pts, h).is_some()
    {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if resp.drag_started()
        && let Some(press) = ui.input(|i| i.pointer.press_origin())
    {
        match point_at(lane, t, map, ys, pts, press) {
            Some((at, v)) => {
                let me = PointRef { track: t.id.0, lane: lid.clone(), at };
                if !app.auto.selection.contains(&me) {
                    app.auto.selection = vec![me];
                }
                // Every selected point of the lane moves with the one pressed.
                let moving = |a: &Samples| app.auto.selection.iter().any(|q| q.track == t.id.0 && q.lane == lid && q.at == *a);
                let group: Vec<(Samples, f32)> = pts.iter().filter(|p| moving(&p.0)).copied().collect();
                let fixed: Vec<Samples> = pts.iter().map(|p| p.0).filter(|a| !moving(a)).collect();
                app.end_gesture();
                app.auto.serial += 1;
                let key = format!("autodrag:{}", app.auto.serial);
                app.auto.gesture = Some(AutoGesture::Point(Box::new(PointDrag {
                    track: t.id,
                    lane: lid.clone(),
                    orig_at: at,
                    orig_v: v,
                    cur_at: at,
                    cur_v: v,
                    cur_dk: 0.0,
                    press,
                    key,
                    group,
                    fixed,
                })));
            }
            None if mods.alt => {
                // Alt-drag on a segment bends it in Ableton; the model has no curve shapes (L38).
                app.status.set("Lanes are linear: curved segments need a curve shape in the model");
            }
            None => app.auto.gesture = Some(AutoGesture::Band { track: t.id, lane: lid.clone(), press }),
        }
    }
    if resp.dragged()
        && let Some(AutoGesture::Point(g)) = app.auto.gesture.clone()
        && g.track == t.id
        && g.lane == lid
        && let Some(now) = ui.input(|i| i.pointer.latest_pos())
    {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let fine_drag = mods.shift;
        let ratio = if fine_drag { fine::FINE } else { 1.0 };
        let d = now - g.press;
        // The height delta, kept so that no moving point leaves the range.
        let norms: Vec<f32> = g.group.iter().map(|(_, v)| lane.norm(t, *v)).collect();
        let dk = g.clamp_dk(-d.y / (ys.h - 2.0 * PAD).max(1.0) * ratio, &norms);
        let v = lane.denorm(t, lane.norm(t, g.orig_v) + dk);
        // A vertical drag changes the value only: off-grid points (a write pass makes them all)
        // keep their time until the pointer moves sideways past a small threshold.
        let raw = g.orig_at + (f64::from(d.x * ratio) * map.spp).round() as Samples;
        let want = if d.x.abs() < DRAG_SLOP {
            g.orig_at
        } else if fine_drag {
            raw
        } else {
            snap(s, map.spp, &map.grid, raw)
        };
        // The moving points stay between their fixed neighbors (moving past one would replace it).
        let dt = g.clamp_dt(want - g.orig_at);
        let at = g.orig_at + dt;
        let cur_dt = g.cur_at - g.orig_at;
        if dt != cur_dt || (dk - g.cur_dk).abs() > f32::EPSILON {
            let mut cmds = Vec::new();
            if dt != cur_dt {
                for (a, _) in &g.group {
                    cmds.extend(lane.clear_cmds(t, a + cur_dt));
                }
            }
            for (a, v0) in &g.group {
                // A move in time alone keeps each value as stored (a level above the lane's top,
                // pinned there, is not pulled down to it, #357).
                let v = if dk == 0.0 { *v0 } else { lane.denorm(t, lane.norm(t, *v0) + dk) };
                cmds.extend(lane.set_cmds(t, a + dt, v, None));
            }
            if app.auto_exec(cmds, Some(&g.key)).is_ok() {
                app.auto.selection.retain(|q| !(q.track == t.id.0 && q.lane == lid));
                app.auto.selection.extend(g.group.iter().map(|(a, _)| PointRef { track: t.id.0, lane: lid.clone(), at: a + dt }));
                app.auto.gesture = Some(AutoGesture::Point(Box::new(PointDrag { cur_at: at, cur_v: v, cur_dk: dk, ..*g })));
            }
        }
        // The value as the drag sets it, beside the point.
        let c = pos2(map.x(at), ys.y(lane.norm(t, v)));
        let text = format!("{} · {}", lane.text(t, v, app.ui.middle_c), s.format_position(at, s.edit.main_counter));
        let p = ui.painter().with_clip_rect(tl);
        let g = p.layout_no_wrap(text, FontId::proportional(10.5), TOKENS.text);
        let tag = Rect::from_min_size(pos2(c.x + 8.0, (c.y - 18.0).max(area.min.y)), g.size() + vec2(8.0, 4.0));
        p.rect_filled(tag, crate::theme::RADIUS_SM, TOKENS.panel_raised);
        p.galley(tag.min + vec2(4.0, 2.0), g, TOKENS.text);
    }
    if resp.drag_stopped() {
        match app.auto.gesture.take() {
            Some(AutoGesture::Band { track, lane: gl, press }) if track == t.id && gl == lid => {
                if let Some(end) = ui.input(|i| i.pointer.latest_pos()) {
                    let r = Rect::from_two_pos(press, end);
                    if !mods.shift && !mods.command {
                        app.auto.selection.clear();
                    }
                    for (at, v) in pts {
                        let c = pos2(map.x(*at), ys.y(lane.norm(t, *v)));
                        let me = PointRef { track: t.id.0, lane: lid.clone(), at: *at };
                        if r.contains(c) && !app.auto.selection.contains(&me) {
                            app.auto.selection.push(me);
                        }
                    }
                }
            }
            Some(AutoGesture::Point(_)) => app.end_gesture(),
            other => app.auto.gesture = other,
        }
    }
    if resp.clicked()
        && let Some(at_pos) = resp.interact_pointer_pos()
    {
        match point_at(lane, t, map, ys, pts, at_pos) {
            Some((at, _)) => {
                let me = PointRef { track: t.id.0, lane: lid.clone(), at };
                if mods.shift || mods.command {
                    if let Some(i) = app.auto.selection.iter().position(|q| *q == me) {
                        app.auto.selection.remove(i);
                    } else {
                        app.auto.selection.push(me);
                    }
                } else {
                    app.auto.selection = vec![me];
                }
                app.ui.focus_track = Some(t.id);
            }
            None => {
                app.click_empty(Some(t.id), map.at(at_pos.x));
            }
        }
    }
    if resp.double_clicked()
        && let Some(at_pos) = resp.interact_pointer_pos()
        && point_at(lane, t, map, ys, pts, at_pos).is_none()
    {
        let at = snap(s, map.spp, &map.grid, map.at(at_pos.x));
        let v = lane.denorm(t, ys.k(at_pos.y));
        let _ = app.add_point(t.id, &lid, at, v);
    }
}

/// The lane's header in the track list: picker, "+", "x", the readout, and the bottom edge that
/// sets the height. Every lane's header is the same; the track's mode is on its header (#516).
#[allow(clippy::too_many_arguments)]
fn lane_header(app: &mut StudioApp, ui: &mut Ui, t: &Track, lane: &Lane, list: Rect, r: Rect, row: &mut LaneRow, menu: &mut Vec<MenuItem>) {
    let p = ui.painter().with_clip_rect(list);
    p.rect_filled(r, 0.0, TOKENS.panel);
    p.line_segment([r.left_top(), r.right_top()], Stroke::new(1.0, TOKENS.line));
    if row.highlighted {
        p.rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), 0.0, TOKENS.accent);
    }
    let lid = lane.id();
    let salt = (t.id.0, lid.clone());
    // "x" and "+" on the right of the first line.
    let close = Rect::from_min_size(pos2(r.max.x - 20.0, r.min.y + 4.0), vec2(18.0, 16.0));
    let add = Rect::from_min_size(pos2(close.min.x - 20.0, close.min.y), close.size());
    let picker = Rect::from_min_max(pos2(r.min.x + 6.0, r.min.y + 4.0), pos2(add.min.x - 4.0, r.min.y + 20.0));
    row.close = r4(close);
    row.add = r4(add);
    row.picker = r4(picker);
    let resp = ui.interact(close.intersect(list), ui.id().with(("lane_close", &salt)), Sense::click());
    crate::icons::paint(&p, close.center(), crate::icons::Icon::Remove, 12.0, if resp.hovered() { TOKENS.text } else { TOKENS.text_dim });
    if resp.on_hover_text("Close this lane").clicked() {
        app.close_lane(t.id, &lid);
    }
    let resp = ui.interact(add.intersect(list), ui.id().with(("lane_add", &salt)), Sense::click());
    crate::icons::paint(&p, add.center(), crate::icons::Icon::Plus, 12.0, if resp.hovered() { TOKENS.text } else { TOKENS.text_dim });
    if resp.on_hover_text("Show another parameter").clicked() {
        app.add_lane(t.id, &lid);
    }
    // The picker: every parameter of the track, by section.
    let resp = ui.interact(picker.intersect(list), ui.id().with(("lane_pick", &salt)), Sense::click());
    p.rect_filled(picker, crate::theme::RADIUS_SM, if resp.hovered() { TOKENS.button_hover } else { TOKENS.bg });
    let tr = picker.shrink2(vec2(5.0, 0.0));
    p.with_clip_rect(Rect::from_min_max(tr.min, pos2(tr.max.x - 12.0, tr.max.y)).intersect(list)).text(
        tr.left_center(),
        Align2::LEFT_CENTER,
        &row.label,
        FontId::proportional(11.0),
        TOKENS.text,
    );
    crate::icons::paint(&p, pos2(picker.max.x - 8.0, picker.center().y), crate::icons::Icon::ChevronDown, 10.0, TOKENS.text_dim);
    let s = app.engine.session_arc();
    let mut picked = None;
    let resp = resp.on_hover_text("Pick the parameter this lane shows");
    if resp.clicked() {
        app.auto.picker.query.clear();
        app.auto.picker.focus = true;
    }
    if let Some(id) = crate::chrome_pick::dropdown(&resp).width(260.0).show(|ui| picker_body(app, ui, &s, t, &lid, menu)).and_then(|r| r.inner) {
        picked = Some(id);
    }
    if let Some(to) = picked {
        app.pick_lane(t.id, &lid, &to);
    }
    // Second line: the readout, right-aligned; where the room is narrower than it (a deeply
    // indented lane), it is not drawn.
    let line2 = Rect::from_min_max(pos2(r.min.x + 6.0, r.min.y + 22.0), pos2(r.max.x - 4.0, r.min.y + 37.0));
    let left = line2.min.x;
    let galley = p.layout_no_wrap(row.readout.clone(), crate::theme::mono(ui.ctx(), 10.5), TOKENS.text);
    let at = Rect::from_min_size(pos2(line2.max.x - galley.size().x, line2.center().y - galley.size().y / 2.0), galley.size());
    if at.min.x >= left {
        p.with_clip_rect(Rect::from_min_max(pos2(left, line2.min.y), line2.max).intersect(list)).galley(at.min, galley, TOKENS.text);
        row.readout_rect = r4(at);
    }
    lane_height::handle(app, ui, t, lane, list, r, row);
}

/// A mode as the menu shows it (Logic's words).
pub fn mode_label(m: AutomationMode) -> &'static str {
    match m {
        AutomationMode::Off => "Off",
        AutomationMode::Read => "Read",
        AutomationMode::Touch => "Touch",
        AutomationMode::Latch | AutomationMode::TouchLatch => "Latch",
        AutomationMode::Write => "Write",
        AutomationMode::Trim => "Trim",
    }
}
