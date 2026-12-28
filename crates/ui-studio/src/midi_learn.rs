//! MIDI Learn in the studio (ADR 0028, `docs/contributing/knowledge/midi-learn.md`): right-click a
//! mixer control to learn a controller knob or button onto it, the marker on mapped controls, and
//! Window > MIDI Mappings. The ingress worker does the matching; this module arms it, applies
//! what it publishes with the same setters a mouse drag uses, and keeps the two stores in step
//! with the engine and the preferences.

use crate::fine::Target;
use crate::mixer::{MenuItem, db_to_k, k_to_db};
use crate::theme::TOKENS;
use crate::{StudioApp, mixer};
use egui::{Color32, Rect, Stroke, pos2};
use serde_json::{Value, json};
use transit_model::{AutoParam, Control, ControlTarget, MapMode, Mapping, MappingSet, Resolved, Scope, Session, SourceKind, Strip, TrackId};
use transit_playback::{MapMsg, MapSpec};

/// A mapped sweep stays one undo step until the controller has been still this long (seconds,
/// the UI clock).
pub const GESTURE_END_S: f64 = 0.4;

/// How soon the UI looks again while the controller is active, and while it is quiet.
pub const BUSY_POLL: std::time::Duration = std::time::Duration::from_millis(16);
pub const IDLE_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// The merge key of every mapped move (see `learned_move`).
const GESTURE_KEY: &str = "midi:gesture";

/// Window state saved with the preferences (`ui.json`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub open: bool,
    pub size: [f32; 2],
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { open: false, size: [760.0, 320.0] }
    }
}

/// A marker or learn outline as drawn this frame, for `ui.inspect` and tests.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Drawn {
    pub track: u64,
    pub control: String,
    pub learning: bool,
    pub mapped: bool,
    pub overridden: bool,
    pub rect: crate::arrange::R4,
}

#[derive(Default)]
pub struct State {
    /// The mappings in force (the active half of [`transit_model::resolve`]) and the table the
    /// worker's event indexes refer to, rebuilt each frame the stores are not both empty.
    resolved: Vec<Resolved>,
    /// Every stored mapping with its overridden flag, for menus and the window.
    all: Vec<Resolved>,
    applied: Vec<u32>,
    epoch: u32,
    armed_sent: bool,
    /// Which Player's MIDI side the worker state belongs to (changes on an audio reconnect).
    generation: u32,
    /// Button presses and candidates the worker could not queue, as last read.
    pub dropped: u64,
    /// The worker's activity counter at the last frame, and whether it moved since.
    activity_seen: u64,
    news: bool,
    profile_loaded: bool,
    profile_rev: u64,
    /// The UI time of the last mapped move, while a sweep may still be going.
    last_move: Option<f64>,
    /// The last plug-in parameter value a sweep applied, logged when the sweep ends.
    swept: Option<String>,
    /// Diagnosis (logged on change): each mapping's port open for the worker, as last logged.
    ports_logged: Option<(u32, Vec<bool>)>,
    /// How many messages of each mapping the worker had heard at the last frame, and whether a
    /// knob held back by pickup was reported since it last moved its control.
    heard: (u32, Vec<u32>),
    pickup_told: Vec<bool>,
    /// The sources of stored mappings to the Master's mute whose press was answered with the
    /// notice: each is told once, not at every press.
    no_mute_told: Vec<transit_model::MidiSource>,
    /// "Learn next touched parameter" waits on this hosted plug-in's editor (track, slot).
    pub(crate) next: Option<(TrackId, usize)>,
    /// The uid of the plug-in `next` was armed for: a swapped plug-in or another session differs.
    next_uid: u64,
    pub drawn: Vec<Drawn>,
    /// The learn menu's entries as last drawn (while it is open).
    pub menu: Vec<MenuItem>,
    pub window: [f32; 4],
    /// What the window measured of its frame and its lines above the table in its last pass.
    pub window_measured: window::Measured,
    /// The window's Range fields as last drawn, two a row (low, high), in row order.
    pub range_fields: Vec<[f32; 4]>,
    /// Adding and editing in the window: the draft row, the editors, the picker (#142).
    pub edit: edit::Edit,
    /// The connected MIDI inputs as (key, name), in place of the Player's (tests).
    #[cfg(test)]
    pub test_inputs: Option<Vec<(String, String)>>,
}

impl State {
    /// Makes the next frame see the worker's counter as changed (tests).
    #[cfg(test)]
    pub fn pretend_news(&mut self) {
        self.activity_seen = u64::MAX;
    }

    /// The per-mapping applied counters (tests).
    pub fn applied_counts(&self) -> &[u32] {
        &self.applied
    }

    /// A mapped sweep is going (the controller moved within `GESTURE_END_S`): the frame must not
    /// end its undo step.
    pub fn sweeping(&self) -> bool {
        self.last_move.is_some()
    }

    /// How many mappings are in force (not overridden).
    pub fn resolved_len(&self) -> usize {
        self.resolved.len()
    }
}

/// The MIDI Learn mappings loaded, for the diagnostics report (#127): the session's, the
/// controller profile's (the preferences' until the engine has taken it) and those in force.
pub fn mapping_counts(app: &StudioApp) -> (usize, usize, usize) {
    let profile = if app.midi_learn.profile_loaded { app.engine.midi_profile().len() } else { app.ui.midi_profile.len() };
    (app.engine.session().midi_mappings.len(), profile, app.midi_learn.resolved_len())
}

/// What a control is mapped to, for its menu and marker.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub scope: Scope,
    pub text: String,
    pub overridden: bool,
}

/// One entry of a control's right-click menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// Disabled line: "Mapped: KeyStep ch 1 CC 74".
    Mapped,
    Learn,
    LearnProfile,
    Forget,
    Cancel,
    /// Set the machine's takeover (a mapped control's menu offers all three).
    Takeover(MapMode),
}

/// The menu state machine: which entries a control offers, given what it is mapped to and
/// whether it is the control being learned.
pub fn menu_entries(mapped: Option<&Info>, learning: bool) -> Vec<Entry> {
    if learning {
        return vec![Entry::Cancel];
    }
    match mapped {
        Some(_) => vec![
            Entry::Mapped,
            Entry::Learn,
            Entry::Forget,
            Entry::Takeover(MapMode::Scaled),
            Entry::Takeover(MapMode::Jump),
            Entry::Takeover(MapMode::Pickup),
        ],
        None => vec![Entry::Learn, Entry::LearnProfile],
    }
}

fn entry_text(entry: Entry, info: Option<&Info>) -> String {
    match entry {
        Entry::Mapped => {
            let info = info.cloned().unwrap_or(Info { scope: Scope::Session, text: String::new(), overridden: false });
            let scope = if info.scope == Scope::Profile { " (controller)" } else { "" };
            let over = if info.overridden { ", overridden by this session" } else { "" };
            format!("Mapped: {}{scope}{over}", info.text)
        }
        Entry::Learn => "MIDI Learn".into(),
        Entry::LearnProfile => "MIDI Learn for this controller (all sessions)".into(),
        Entry::Forget => "Forget MIDI Mapping".into(),
        Entry::Cancel => "Cancel MIDI Learn (Esc)".into(),
        Entry::Takeover(m) => format!("Takeover: {}", m.label()),
    }
}

/// The target as `scope` stores it: a session mapping names the track, the profile its position.
pub fn target_for(s: &Session, track: TrackId, control: Control, scope: Scope) -> Option<ControlTarget> {
    if let Control::Transport(t) = control {
        return Some(t.target());
    }
    let strip = match scope {
        Scope::Session => Strip::Track(track),
        Scope::Profile => Strip::Position(u16::try_from(s.tracks.iter().position(|t| t.id == track)? + 1).ok()?),
    };
    Some(ControlTarget { strip, control })
}

fn source_text(m: &Mapping) -> String {
    m.source.describe()
}

/// What the control is mapped to: the mapping in force, else one a session mapping overrides.
pub fn info(app: &StudioApp, track: TrackId, control: &Control) -> Option<Info> {
    if matches!(control, Control::Transport(_)) {
        return app.ui.midi_transport.values().flat_map(|p| &p.mappings).find(|m| m.target.control == *control).map(|m| Info {
            scope: Scope::Profile,
            text: source_text(m),
            overridden: false,
        });
    }
    let st = &app.midi_learn;
    let r = st.all.iter().filter(|r| r.track == track && r.control == *control).min_by_key(|r| r.overridden)?;
    Some(Info { scope: r.scope, text: source_text(&r.mapping), overridden: r.overridden })
}

/// Whether `track`'s `control` is the one an armed learn is waiting for.
pub fn learning(app: &StudioApp, track: TrackId, control: &Control) -> bool {
    app.engine.learn().is_some_and(|arm| {
        target_for(app.engine.session(), track, control.clone(), arm.scope).as_ref() == Some(&arm.target) && arm.target.control == *control
    })
}

/// The control of insert `slot` (or the instrument) and parameter `param`, in the addressing the
/// automation picker uses.
pub fn plugin_control(slot: usize, param: &str) -> Option<Control> {
    let slot = if slot == transit_mix::INSTRUMENT_SLOT {
        AutoParam::INSTRUMENT_SLOT
    } else {
        u8::try_from(slot).ok().filter(|s| usize::from(*s) < transit_model::INSERT_SLOTS)?
    };
    Some(Control::Plugin { slot, param: param.to_string() })
}

/// Whether a hosted plug-in's parameter may be mapped: the host registries list only parameters
/// that are neither hidden nor read-only (the same table the automation picker offers), so a
/// parameter missing from a known table is refused. Without a cached table (never loaded this
/// run) a parameter the plug-in just reported, or the session holds, is accepted.
pub fn check_param(table: Option<&transit_dsp::PluginInfo>, held: bool, param: &str) -> Result<(), String> {
    match table {
        Some(info) if info.param(param).is_some() => Ok(()),
        Some(_) => Err(format!("`{param}` is read-only or cannot be automated, so it cannot be mapped")),
        None if held => Ok(()),
        None => Err(format!("Cannot map `{param}`: the plug-in's parameter list is not loaded yet")),
    }
}

impl StudioApp {
    /// The plug-in a Plugin control addresses.
    fn plugin_device(&self, track: TrackId, slot: u8) -> Option<&transit_model::Insert> {
        let t = self.engine.session().track(track)?;
        if slot == AutoParam::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(usize::from(slot))?.as_ref() }
    }

    fn plugin_uid(&self, key: (TrackId, usize)) -> Option<u64> {
        let slot = if key.1 == transit_mix::INSTRUMENT_SLOT { AutoParam::INSTRUMENT_SLOT } else { u8::try_from(key.1).ok()? };
        self.plugin_device(key.0, slot).map(|i| i.uid.get())
    }

    /// "Next touched" only lives while its editor is open on the plug-in it was armed for: closing
    /// the editor, swapping the plug-in or loading another session ends the wait.
    fn drop_stale_next(&mut self) {
        let Some(key) = self.midi_learn.next else { return };
        if !self.ui.plugin_windows.contains(&key) || self.plugin_uid(key) != Some(self.midi_learn.next_uid) {
            self.midi_learn.next = None;
        }
    }

    /// Whether `control` may be learned: a Plugin control needs a parameter the device lists.
    fn control_mappable(&self, track: TrackId, control: &Control) -> Result<(), String> {
        let Control::Plugin { slot, param } = control else { return Ok(()) };
        let ins = self.plugin_device(track, *slot).ok_or("That slot has no plug-in")?;
        check_param(crate::automation::device_info(&ins.plugin), ins.params.contains_key(param), param)
    }
}

/// The parameter value the knob position `norm` (0..1) stands for: the parameter's own range, the
/// taper honored, whole numbers where the parameter is one (the same step a panel knob takes).
pub fn plugin_value(p: &transit_dsp::ParamInfo, norm: f32) -> f32 {
    p.clamp(crate::widgets::param_knob::value_at(p, norm.clamp(0.0, 1.0)))
}

/// [`plugin_value`] for the device `device` (its plug-in id): a hosted VST3 parameter follows the
/// plug-in's own sampled curve, so the controller feels like the plug-in's panel knob; everything
/// else, and a curve that is not available, takes the parameter's taper.
pub fn device_value(device: &str, p: &transit_dsp::ParamInfo, norm: f32) -> f32 {
    if device.starts_with(transit_vst3_host::ID_PREFIX) {
        curve_value(p, norm, |n| transit_vst3_host::param_to_plain(device, p.id, n))
    } else {
        plugin_value(p, norm)
    }
}

/// The inverse of [`device_value`]: where on the knob's travel the plain value `value` sits.
fn device_norm(device: &str, p: &transit_dsp::ParamInfo, value: f32) -> f32 {
    if device.starts_with(transit_vst3_host::ID_PREFIX) {
        curve_norm(p, value, |v| transit_vst3_host::param_to_normalized(device, p.id, v))
    } else {
        p.to_normalized(value)
    }
}

/// The value at knob position `norm` along a plug-in's curve (`to_plain`, normalized to plain),
/// rounded where the parameter is in whole semitones or cents; the taper when there is no curve.
pub fn curve_value(p: &transit_dsp::ParamInfo, norm: f32, to_plain: impl Fn(f32) -> Option<f32>) -> f32 {
    let norm = norm.clamp(0.0, 1.0);
    match to_plain(norm).filter(|v| v.is_finite()) {
        Some(v) if matches!(p.unit, transit_dsp::Unit::Semitones | transit_dsp::Unit::Cents) => p.clamp(v.round()),
        Some(v) => p.clamp(v),
        None => plugin_value(p, norm),
    }
}

/// The inverse of [`curve_value`] (`to_normalized`, plain to normalized); the taper without a curve.
pub fn curve_norm(p: &transit_dsp::ParamInfo, value: f32, to_normalized: impl Fn(f32) -> Option<f32>) -> f32 {
    to_normalized(value).filter(|n| n.is_finite()).map_or_else(|| p.to_normalized(value), |n| n.clamp(0.0, 1.0))
}

/// The control's value, 0..1 of its travel, as the session holds it now.
fn norm_value(s: &Session, track: TrackId, control: &Control) -> f32 {
    let Some(t) = s.track(track) else { return 0.0 };
    match control {
        Control::Transport(_) => 0.0,
        Control::Volume => db_to_k(t.mixer.volume_db),
        Control::Pan => (mixer::balance_of(&t.mixer.pan) + 1.0) / 2.0,
        Control::Mute => f32::from(u8::from(t.mixer.mute)),
        Control::Solo => f32::from(u8::from(t.mixer.solo)),
        Control::Arm => f32::from(u8::from(t.mixer.record_arm)),
        Control::Send(n) => t.mixer.sends.get(usize::from(*n)).and_then(Option::as_ref).map_or(0.0, |x| db_to_k(x.level_db)),
        Control::Plugin { slot, param } => {
            let lane = crate::automation::Lane::Plugin { slot: *slot, param: param.clone() };
            let device = lane.device(t).map(|i| i.plugin.as_str()).unwrap_or_default();
            lane.info(t).map_or(0.0, |p| device_norm(device, p, lane.static_value(t)))
        }
        Control::Macro(n) => t.rack.as_ref().and_then(|r| r.macros.get(usize::from(*n))).map_or(0.0, |m| m.value),
    }
}

/// Whether the learn rows differ from when this popup (its layer) opened. The rows at opening are
/// kept as a hash in egui's temp data only while the popup is drawn on consecutive passes.
fn learn_menu_changed(ui: &egui::Ui, rows: &[Entry]) -> bool {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{rows:?}").hash(&mut h);
    let now = h.finish();
    let ctx = ui.ctx();
    let key = egui::Id::new(("learn_menu_rows", ui.layer_id()));
    let pass = ctx.cumulative_pass_nr();
    let seen: Option<(u64, u64)> = ctx.data(|d| d.get_temp(key));
    let at_open = match seen {
        Some((last, was)) if pass.saturating_sub(last) <= 2 => was,
        _ => now,
    };
    if at_open != now {
        ctx.data_mut(|d| d.remove::<(u64, u64)>(key));
        return true;
    }
    ctx.data_mut(|d| d.insert_temp(key, (pass, at_open)));
    false
}

/// The rows of a control's learn menu in this state.
fn learn_entry_list(control: &Control, mapped: Option<&Info>, learning: bool) -> Vec<Entry> {
    if matches!(control, Control::Transport(_)) {
        if learning {
            vec![Entry::Cancel]
        } else if mapped.is_some() {
            vec![Entry::Mapped, Entry::LearnProfile, Entry::Forget]
        } else {
            vec![Entry::LearnProfile]
        }
    } else {
        menu_entries(mapped, learning)
    }
}

impl StudioApp {
    /// Right-click menu entries of a mixer control (call inside its context menu).
    ///
    /// The menu closes when the state its rows depend on changes under it (a learn starts, ends or
    /// is canceled, a mapping is made or forgotten), so a popup never changes its rows or whether it
    /// has the check gutter while it is shown: the one mechanism for every menu that embeds these rows.
    pub(crate) fn midi_learn_menu(&mut self, ui: &mut egui::Ui, track: TrackId, control: Control) {
        let mapped = info(self, track, &control);
        let learning = learning(self, track, &control);
        if learn_menu_changed(ui, &learn_entry_list(&control, mapped.as_ref(), learning)) {
            ui.close();
            // The caller's own rows (a send's Pre-fader, the macro's mappings) were already laid
            // out in this pass: rerun it with the popup closed so nothing shortened is painted.
            // The closed popup never reaches this code again, so this cannot repeat.
            ui.ctx().request_discard("learn menu rows changed");
            return;
        }
        self.learn_entries(ui, track, control, mapped, learning);
    }

    /// Whether the learn menu for `control` has a check row now (the takeover choices, which a
    /// mapped control offers): the menu that holds it declares its checks from this, before its
    /// first row paints.
    pub(crate) fn learn_checks(&self, track: TrackId, control: &Control) -> bool {
        let (mapped, learning) = (info(self, track, control), learning(self, track, control));
        learn_entry_list(control, mapped.as_ref(), learning).iter().any(|e| matches!(e, Entry::Takeover(_)))
    }

    fn learn_entries(&mut self, ui: &mut egui::Ui, track: TrackId, control: Control, mapped: Option<Info>, learning: bool) {
        for entry in learn_entry_list(&control, mapped.as_ref(), learning) {
            let text = entry_text(entry, mapped.as_ref());
            let row = crate::chrome::MenuRow::new(text.clone());
            // Only the takeover choices carry a check; the other rows are plain.
            let row = if let Entry::Takeover(m) = entry { row.checked(m == self.ui.midi_takeover) } else { row };
            let b = ui.add_enabled(entry != Entry::Mapped, row);
            self.midi_learn.menu.push(MenuItem::at(ui, text, format!("{entry:?}"), b.rect));
            if b.clicked() {
                let _ = self.learn_choose(entry, track, control.clone(), mapped.as_ref());
                ui.close();
            }
        }
    }

    /// Does what a menu entry says.
    pub(crate) fn learn_choose(&mut self, entry: Entry, track: TrackId, control: Control, mapped: Option<&Info>) -> Result<Value, String> {
        if let Entry::Takeover(m) = entry {
            self.ui.midi_takeover = m;
            return Ok(json!({"takeover": m}));
        }
        let scope = if entry == Entry::LearnProfile || matches!(control, Control::Transport(_)) {
            Scope::Profile
        } else {
            mapped.map_or(Scope::Session, |m| m.scope)
        };
        if matches!(entry, Entry::Learn | Entry::LearnProfile)
            && let Err(why) = self.control_mappable(track, &control)
        {
            self.status.set(why.clone());
            return Err(why);
        }
        let target = target_for(self.engine.session(), track, control, scope).ok_or("no such track")?;
        match entry {
            Entry::Mapped | Entry::Takeover(_) => Ok(json!({})),
            Entry::Learn | Entry::LearnProfile => self.run("midi.learn", json!({"target": target.to_string(), "scope": scope})),
            Entry::Forget => self.run("midi.unmap", json!({"target": target.to_string(), "scope": scope})),
            Entry::Cancel => self.run("midi.learn_cancel", json!({})),
        }
    }
}

/// Draws the marker of a mapped control and the outline of one being learned at `r`, and records
/// them for `ui.inspect`. Call after drawing the control.
pub fn mark(app: &mut StudioApp, p: &egui::Painter, r: Rect, track: TrackId, control: Control) {
    let learning = learning(app, track, &control);
    let mapped = info(app, track, &control);
    if !learning && mapped.is_none() {
        return;
    }
    if learning {
        // A pulse, so the state reads as waiting.
        let t = p.ctx().input(|i| i.time) as f32;
        let a = 0.55 + 0.45 * (t * 4.0).sin().abs();
        p.rect_stroke(r.expand(1.0), crate::theme::RADIUS_SM, Stroke::new(2.0, TOKENS.accent.gamma_multiply(a)), egui::StrokeKind::Outside);
        p.ctx().request_repaint_after(std::time::Duration::from_millis(60));
    }
    if let Some(m) = &mapped {
        let c = pos2(r.max.x - 3.5, r.min.y + 3.5);
        let ink = if m.overridden { TOKENS.text_dim.gamma_multiply(0.7) } else { TOKENS.accent };
        p.circle_filled(c, 2.5, ink);
        p.circle_stroke(c, 2.5, Stroke::new(0.5, TOKENS.bg));
    }
    app.midi_learn.drawn.push(Drawn {
        track: track.0,
        control: format!("{control:?}"),
        learning,
        mapped: mapped.is_some(),
        overridden: mapped.is_some_and(|m| m.overridden),
        rect: mixer::r4(r),
    });
}

/// Escape cancels an armed learn. Runs before the other Escape handlers and takes the key only
/// while a learn is armed.
pub fn keys(app: &mut StudioApp, ctx: &egui::Context) {
    if (app.engine.learn().is_some() || app.midi_learn.next.is_some())
        && app.mixer.edit.is_none()
        && crate::shortcuts::pressed(ctx, crate::shortcuts::Action::ReadoutCancel)
    {
        app.midi_learn.next = None;
        let _ = app.run("midi.learn_cancel", json!({}));
    }
}

/// A row of the Window > MIDI Mappings table.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Row {
    pub scope: Scope,
    pub overridden: bool,
    pub port: String,
    pub channel: String,
    pub source: String,
    pub target: String,
    pub target_id: String,
    pub mode: MapMode,
    pub range: [f32; 2],
    pub toggle: bool,
    /// The mapped message also reaches the track's routes.
    pub pass_through: bool,
    /// The track exists in this session (a mapping to a missing one is stored but idle).
    pub live: bool,
    /// This row is being re-learned.
    pub learning: bool,
    /// Which stored mapping this row is.
    pub key: RowId,
    /// A plug-in parameter's device is in its slot (false: the mapping does nothing until it is
    /// given a new target).
    pub assigned: bool,
}

/// The control's label. A mixer control keeps its plain name. A plug-in parameter reads
/// "<plug-in> > <unit path> > <name>" from the cached parameter table (the lookup and group path
/// the automation picker uses; no unit segment when the plug-in reports none), and
/// "<plug-in> > parameter <id>" while the table is not cached (K81).
fn control_label(app: &StudioApp, track: Option<&transit_model::Track>, control: &Control) -> String {
    let (Some(t), Control::Plugin { slot, param }) = (track, control) else { return control.label() };
    let Some(ins) = app.plugin_device(t.id, *slot) else { return control.label() };
    let info = crate::automation::device_info(&ins.plugin);
    let plugin = info.map(|d| d.name.to_string()).or_else(|| app.mixer.names.get(&ins.plugin).cloned()).unwrap_or_else(|| ins.plugin.clone());
    match info.and_then(|d| d.param(param)) {
        Some(p) if p.group.is_empty() => format!("{plugin} > {}", p.name),
        Some(p) => format!("{plugin} > {} > {}", p.group.replace('/', " > "), p.name),
        None => format!("{plugin} > parameter {param}"),
    }
}

/// Every stored mapping, session first, as the window lists it.
pub fn rows(app: &StudioApp) -> Vec<Row> {
    let s = app.engine.session();
    let learn = app.engine.learn();
    let mut out = Vec::new();
    for (scope, set) in [(Scope::Session, &s.midi_mappings), (Scope::Profile, app.engine.midi_profile())] {
        for m in set.iter() {
            let resolved = app.midi_learn.all.iter().find(|r| r.scope == scope && r.mapping == *m);
            let track = resolved.and_then(|r| s.track(r.track));
            let assigned = match (&m.target.control, track) {
                (Control::Plugin { slot, .. }, Some(t)) => app.plugin_device(t.id, *slot).is_some(),
                _ => true,
            };
            let source = match m.source.kind {
                SourceKind::Cc => format!("CC {}", m.source.number),
                SourceKind::Note => format!("Note {} ({})", transit_midi::note_name(m.source.number, app.ui.middle_c), m.source.number),
            };
            out.push(Row {
                scope,
                overridden: resolved.is_some_and(|r| r.overridden),
                port: m.source.port.clone(),
                channel: m.source.channel.map_or_else(|| "any".into(), |c| (c + 1).to_string()),
                source,
                target: app.mapping_target_text(scope, &m.target),
                target_id: m.target.to_string(),
                mode: m.mode,
                range: [m.min, m.max],
                toggle: m.toggle,
                pass_through: m.pass_through,
                live: track.is_some(),
                learning: learn.as_ref().is_some_and(|l| l.scope == scope && l.target == m.target),
                key: RowId::new(scope, &m.target, &m.source.port),
                assigned,
            });
        }
    }
    for (port, profile) in &app.ui.midi_transport {
        for m in &profile.mappings {
            out.push(Row {
                scope: Scope::Profile,
                overridden: false,
                port: m.source.port.clone(),
                channel: m.source.channel.map_or_else(|| "any".into(), |c| (c + 1).to_string()),
                source: format!("{} {}", if m.source.kind == SourceKind::Cc { "CC" } else { "Note" }, m.source.number),
                target: m.target.control.label(),
                target_id: m.target.to_string(),
                mode: MapMode::Jump,
                range: [0.0, 1.0],
                toggle: false,
                pass_through: false,
                live: profile.transport_buttons,
                learning: learn.as_ref().is_some_and(|l| l.target == m.target),
                key: RowId::new(Scope::Profile, &m.target, port),
                assigned: true,
            });
        }
    }
    out
}

/// `ui.inspect` view of the feature.
pub fn inspect(app: &StudioApp) -> Value {
    json!({
        "open": app.ui.midi_mappings.open,
        "armed": app.engine.learn().map(|l| json!({"target": l.target.to_string(), "scope": l.scope})),
        "next_touched": app.midi_learn.next.map(|(t, slot)| json!({"track": t.0, "slot": slot})),
        "takeover": app.ui.midi_takeover,
        "active": app.midi_learn.resolved.len(),
        "rows": rows(app),
        "dropped": app.midi_learn.dropped,
        "markers": app.midi_learn.drawn,
        "menu": app.midi_learn.menu,
        "window": app.midi_learn.window,
    })
}

impl StudioApp {
    /// `window.midi_mappings {value?}`: open or close the window (without `value` it flips).
    pub(crate) fn toggle_midi_mappings(&mut self, value: Option<bool>) -> Value {
        let open = value.unwrap_or(!self.ui.midi_mappings.open);
        self.ui.midi_mappings.open = open;
        json!({"open": open})
    }

    /// Once a frame, before the panes draw: keep the stores, the worker and the preferences in
    /// step, apply what the controller did, and end a finished sweep's undo step.
    pub(crate) fn midi_learn_feed(&mut self, now: f64) -> Option<std::time::Duration> {
        self.midi_learn.drawn.clear();
        self.midi_learn.menu.clear();
        self.drop_stale_next();
        // The preferences' profile goes to the engine once; later changes come back out.
        if !self.midi_learn.profile_loaded {
            self.midi_learn.profile_loaded = true;
            self.engine.set_midi_profile(self.ui.midi_profile.clone());
            self.engine.set_midi_transport(self.ui.midi_transport.clone());
            self.midi_learn.profile_rev = self.engine.midi_profile_revision();
        } else if self.midi_learn.profile_rev != self.engine.midi_profile_revision() {
            self.midi_learn.profile_rev = self.engine.midi_profile_revision();
            self.ui.midi_profile = self.engine.midi_profile().clone();
            self.ui.midi_transport = self.engine.midi_transport().clone();
        }
        let ids: Vec<TrackId> = self.engine.session().tracks.iter().map(|t| t.id).collect();
        let racks = self.engine.session().tracks.iter().any(|t| t.rack.as_ref().is_some_and(|r| r.macros.iter().any(|m| m.midi.is_some())));
        let mut all = if self.engine.session().midi_mappings.is_empty() && self.engine.midi_profile().is_empty() && !racks {
            Vec::new()
        } else {
            transit_model::resolve(&ids, &self.engine.session().midi_mappings.with_racks(self.engine.session()), self.engine.midi_profile())
        };
        let ports = self.player.as_ref().and_then(|p| p.midi_status().ok()).map(|s| s.inputs).unwrap_or_default();
        for r in &mut all {
            let mut source = r.mapping.source.clone();
            if let Some(port) = ports.iter().find(|p| p.key.to_string() == source.port) {
                source.port.clone_from(&port.key.name);
            }
            if self.ui.midi_transport.values().filter(|p| p.transport_buttons).flat_map(|p| &p.mappings).any(|m| m.source.overlaps(&source)) {
                r.overridden = true;
            }
        }
        // A plug-in mapping whose device is gone is stored but idle.
        let live = |r: &Resolved| match &r.control {
            Control::Plugin { slot, .. } => self.plugin_device(r.track, *slot).is_some(),
            _ => true,
        };
        let active: Vec<Resolved> = all.iter().filter(|r| !r.overridden && live(r)).cloned().collect();
        // A mapping that is gone, or no longer on a Master's mute, starts over.
        let dead = |r: &Resolved| r.control == Control::Mute && self.engine.session().track(r.track).is_some_and(|t| !t.can_mute());
        self.midi_learn.no_mute_told.retain(|s| active.iter().any(|r| r.mapping.source == *s && dead(r)));
        self.midi_learn.all = all;
        self.midi_learn.resolved = active;
        let msgs = self.midi_learn_sync();
        let moved: Vec<u32> = msgs.1.iter().filter_map(|m| if let MapMsg::Move { index, .. } = m { Some(*index) } else { None }).collect();
        self.midi_learn_apply(msgs, now);
        self.midi_learn_diagnose(&moved);
        if let Some(t) = self.midi_learn.last_move
            && now - t > GESTURE_END_S
        {
            self.midi_learn.last_move = None;
            if let Some(what) = self.midi_learn.swept.take() {
                log::info!("MIDI Learn: sweep ended at {what}");
            }
            self.end_gesture();
        }
        // The worker cannot wake the UI, so while anything is mapped (or a learn waits) the UI looks
        // in now and then: at the normal rate while the controller is moving, a learn waits or a
        // sweep's undo step is still open, else at a light poll (a first move waits at most that).
        if self.player.is_none() || (self.midi_learn.resolved.is_empty() && self.engine.learn().is_none()) {
            return None;
        }
        let busy = self.midi_learn.news || self.engine.learn().is_some() || self.midi_learn.last_move.is_some();
        Some(if busy { BUSY_POLL } else { IDLE_POLL })
    }

    /// Says in the log (and the status line) why a mapped control does not move, a few lines per
    /// change and never per idle frame: which mappings' ports are open for the worker when that
    /// changes, and a knob the worker hears but pickup holds back (once until it moves its control).
    fn midi_learn_diagnose(&mut self, moved: &[u32]) {
        let Some(player) = &self.player else { return };
        let heard = player.midi_map_heard();
        if heard.len() != self.midi_learn.resolved.len() {
            return;
        }
        // Once the worker has this list: a summary line, and each mapping whose port is not open.
        if let Some(open) = player.midi_map_ports_open().filter(|o| o.len() == heard.len()) {
            let epoch = player.midi_map_epoch();
            if self.midi_learn.ports_logged.as_ref() != Some(&(epoch, open.clone())) {
                let n = open.iter().filter(|o| **o).count();
                log::info!("MIDI Learn: {} mappings in force, {n} with their port open", open.len());
                for (r, _) in self.midi_learn.resolved.iter().zip(&open).filter(|(_, o)| !**o) {
                    log::info!("MIDI Learn: port not open for {} -> track {} {}", r.mapping.source.describe(), r.track.0, r.control.label());
                }
                self.midi_learn.ports_logged = Some((epoch, open));
            }
        }
        // A new list starts its counts over.
        let epoch = player.midi_map_epoch();
        if self.midi_learn.heard.0 != epoch || self.midi_learn.heard.1.len() != heard.len() {
            self.midi_learn.heard = (epoch, heard.iter().map(|h| h.count).collect());
            self.midi_learn.pickup_told = vec![false; heard.len()];
            return;
        }
        let s = self.engine.session();
        let mut told = None;
        for (i, h) in heard.iter().enumerate() {
            let new = self.midi_learn.heard.1.get(i).is_some_and(|c| *c != h.count);
            if let Some(c) = self.midi_learn.heard.1.get_mut(i) {
                *c = h.count;
            }
            let told_before = self.midi_learn.pickup_told.get(i).copied().unwrap_or(true);
            if moved.contains(&(i as u32)) {
                if let Some(t) = self.midi_learn.pickup_told.get_mut(i) {
                    *t = false;
                }
                continue;
            }
            if !new || h.engaged || told_before {
                continue;
            }
            let Some(r) = self.midi_learn.resolved.get(i) else { continue };
            let Some(knob) = h.last else { continue };
            let at = norm_value(s, r.track, &r.control);
            let line = format!(
                "MIDI Learn: {} at {}% waits for pickup at {:.0}% of track {} {} (turn the knob through it, or set Takeover to Scaled or Jump in Window > MIDI Mappings)",
                r.mapping.source.describe(),
                (f32::from(knob) / 1.27).round(),
                at * 100.0,
                r.track.0,
                r.control.label()
            );
            log::info!("{line}");
            if let Some(t) = self.midi_learn.pickup_told.get_mut(i) {
                *t = true;
            }
            told = Some(line);
        }
        if let Some(line) = told {
            self.status.set(line);
        }
    }

    /// Hand the worker the mappings and the learn flag; take what it published.
    fn midi_learn_sync(&mut self) -> (u32, Vec<MapMsg>) {
        let Some(player) = &self.player else {
            self.midi_learn.armed_sent = false;
            return (0, Vec::new());
        };
        // A reconnect swaps in a Player whose worker is not armed and whose counters start over.
        let generation = player.midi_map_generation();
        if generation != self.midi_learn.generation {
            self.midi_learn.generation = generation;
            self.midi_learn.armed_sent = false;
            self.midi_learn.applied.clear();
        }
        // One takeover setting per machine rules every mapping (a mapping's own mode is ignored).
        let takeover = self.ui.midi_takeover;
        let specs: Vec<MapSpec> = self.midi_learn.resolved.iter().map(|r| MapSpec { mode: takeover, ..MapSpec::from_resolved(r) }).collect();
        player.set_midi_mappings(specs);
        self.midi_learn.dropped = player.midi_map_dropped();
        let activity = player.midi_map_activity();
        self.midi_learn.news = activity != self.midi_learn.activity_seen;
        self.midi_learn.activity_seen = activity;
        let armed = self.engine.learn().is_some();
        player.set_transport_learn(self.engine.learn().is_some_and(|learn| matches!(learn.target.control, Control::Transport(_))));
        if armed != self.midi_learn.armed_sent {
            player.set_midi_learn(armed);
            self.midi_learn.armed_sent = armed;
        }
        (player.midi_map_epoch(), player.take_midi_map_events())
    }

    /// Apply what the controller did, then tell the worker the values the session holds now.
    pub(crate) fn midi_learn_apply(&mut self, (epoch, msgs): (u32, Vec<MapMsg>), now: f64) {
        if epoch != self.midi_learn.epoch || self.midi_learn.applied.len() != self.midi_learn.resolved.len() {
            self.midi_learn.epoch = epoch;
            self.midi_learn.applied = vec![0; self.midi_learn.resolved.len()];
        }
        for msg in msgs {
            match msg {
                MapMsg::Move { epoch: e, index, value, seq } if e == epoch => self.learned_move(index as usize, value, seq, now),
                MapMsg::Press { epoch: e, index, set } if e == epoch => self.learned_press(index as usize, set),
                MapMsg::Candidate { port, channel, kind, number } => self.learned_candidate(&port, channel, kind, number),
                _ => {}
            }
        }
        if let Some(player) = &self.player {
            let s = self.engine.session();
            let values: Vec<(f32, u32)> =
                self.midi_learn.resolved.iter().zip(&self.midi_learn.applied).map(|(r, n)| (norm_value(s, r.track, &r.control), *n)).collect();
            player.sync_midi_map(&values);
        }
    }

    fn learned_move(&mut self, index: usize, value: f32, seq: u32, now: f64) {
        let Some(r) = self.midi_learn.resolved.get(index).cloned() else { return };
        if let Some(n) = self.midi_learn.applied.get_mut(index) {
            *n = seq;
        }
        // One key for the whole gesture, so two knobs moved together are one undo step.
        let key = GESTURE_KEY;
        let value = value.clamp(0.0, 1.0);
        let target = match &r.control {
            Control::Volume => Some((Target::Fader(r.track), k_to_db(value))),
            Control::Pan => Some((Target::Pan(r.track), value * 2.0 - 1.0)),
            Control::Send(n) => Some((Target::Send(r.track, usize::from(*n)), k_to_db(value))),
            Control::Plugin { slot, param } => {
                self.mapped_param_move(r.track, *slot, param, value, key);
                self.midi_learn.last_move = Some(now);
                None
            }
            // A rack macro (ADR 0034): the macro and every parameter it maps, one merged step.
            Control::Macro(n) => {
                if let Err(e) = self.execute_ui_merged("rack.macro", &json!({"track": r.track.0, "macro": u16::from(*n) + 1, "value": value}), key) {
                    self.status.set(e.to_string());
                }
                self.midi_learn.last_move = Some(now);
                None
            }
            _ => None,
        };
        if let Some((target, v)) = target {
            let _ = self.set_value_merged(target, v, Some(key));
            self.midi_learn.last_move = Some(now);
        }
    }

    /// A mapped move of a plug-in parameter: the knob's 0..1 is the parameter's normalized travel
    /// (the taper honored, as a panel knob does), applied through the commands a mouse drag uses
    /// and touched like a drag, so Write, Touch and Latch record it and Read does not. A hosted
    /// editor holds the touch `HOSTED_HOLD_S` after the last value (a controller has no pointer).
    ///
    /// A move that cannot be applied says why in the status line and the log, once per sweep (the
    /// first move of one), as does the first value a sweep applies; its last is logged at its end.
    pub(crate) fn mapped_param_move(&mut self, track: TrackId, slot: u8, param: &str, norm: f32, key: &str) {
        let slot_key = if slot == AutoParam::INSTRUMENT_SLOT { transit_mix::INSTRUMENT_SLOT } else { usize::from(slot) };
        // Refused beside a take that may be shifted before anything changes (ADR 0073 Part 4).
        if self.refuse_shifted_param(track, slot_key, param) {
            return;
        }
        let first = self.midi_learn.last_move.is_none();
        let control = Control::Plugin { slot, param: param.to_string() };
        let found = match self.plugin_device(track, slot) {
            None => Err("the slot has no plug-in".to_string()),
            Some(ins) => match crate::automation::device_info(&ins.plugin) {
                None => Err(format!("the parameter list of `{}` is not loaded yet", ins.plugin)),
                Some(info) => info.param(param).map(|p| (info, p)).ok_or_else(|| format!("`{}` lists no parameter `{param}`", info.id)),
            },
        };
        let (info, p) = match found {
            Ok(x) => x,
            Err(why) => {
                if first {
                    log::info!("MIDI Learn: track {} {} not applied: {why}", track.0, control.label());
                    self.status.set(format!("MIDI Learn: {} not applied: {why}", control.label()));
                }
                return;
            }
        };
        let value = device_value(info.id, p, norm);
        self.touch_param(track, slot_key, param, true);
        let r = if slot == AutoParam::INSTRUMENT_SLOT {
            self.execute_ui_merged("mix.instrument_param", &json!({"track": track.0, "param": param, "value": value}), key)
        } else {
            self.execute_ui_merged("mix.insert_param", &json!({"track": track.0, "slot": slot, "param": param, "value": value}), key)
        };
        crate::automation::note_pass_edit(self);
        let what = format!("track {} {} ({} `{}` id {param}) = {value} (knob {norm:.3})", track.0, control.label(), info.name, p.name);
        match r {
            Ok(_) => {
                if first {
                    log::info!("MIDI Learn: applied {what}");
                }
                self.midi_learn.swept = Some(what);
            }
            Err(e) => {
                if first {
                    log::info!("MIDI Learn: track {} {} not applied: {e}", track.0, control.label());
                }
                self.status.set(e.to_string());
            }
        }
    }

    /// The header's "MIDI Learn: next touched parameter" on the hosted editor at `key`: arm it, or
    /// cancel it when it is already armed there.
    pub(crate) fn learn_next_touched(&mut self, key: (TrackId, usize)) {
        if self.midi_learn.next == Some(key) {
            self.midi_learn.next = None;
            self.status.set("MIDI Learn canceled");
            return;
        }
        if self.engine.learn().is_some() {
            let _ = self.run("midi.learn_cancel", json!({}));
        }
        self.midi_learn.next = Some(key);
        self.midi_learn.next_uid = self.plugin_uid(key).unwrap_or(0);
        log::info!("MIDI Learn: waiting for the next touched parameter of track {} slot {}", key.0.0, key.1);
        self.status.set("MIDI Learn: touch a parameter in the plug-in window");
    }

    /// A hosted editor reported `param` of (`track`, `slot`) as edited. While "next touched" waits
    /// on that plug-in this edit picks the target and arms the learn for the next CC or note.
    pub(crate) fn learn_touched(&mut self, track: TrackId, slot: usize, param: &str) {
        if self.midi_learn.next != Some((track, slot)) {
            return;
        }
        let Some(control) = plugin_control(slot, param) else { return };
        // The plug-in just reported it, so a table that is not cached yet does not refuse it.
        let device = |ins: &transit_model::Insert| check_param(crate::automation::device_info(&ins.plugin), true, param);
        let refused = match self.plugin_device(
            track,
            if slot == transit_mix::INSTRUMENT_SLOT { AutoParam::INSTRUMENT_SLOT } else { u8::try_from(slot).unwrap_or(u8::MAX) },
        ) {
            Some(ins) => device(ins).err(),
            None => Some("That slot has no plug-in".to_string()),
        };
        if let Some(why) = refused {
            log::info!("MIDI Learn: touched parameter {param} of track {} slot {slot} refused: {why}", track.0);
            self.midi_learn.next = None;
            self.status.set(why);
            return;
        }
        self.midi_learn.next = None;
        let Some(target) = target_for(self.engine.session(), track, control.clone(), Scope::Session) else { return };
        match self.run("midi.learn", json!({"target": target.to_string(), "scope": Scope::Session})) {
            Ok(_) => {
                log::info!("MIDI Learn: armed for {target} (touched in the plug-in window)");
                self.status.set(format!("MIDI Learn: move a control to map {}", control.label()));
            }
            Err(e) => self.status.set(e),
        }
    }

    fn learned_press(&mut self, index: usize, set: Option<bool>) {
        let Some(r) = self.midi_learn.resolved.get(index).cloned() else { return };
        if let Some(n) = self.midi_learn.applied.get_mut(index) {
            *n = n.wrapping_add(1);
        }
        // A mapping to the Master's mute from an earlier build stays and does nothing: the Master
        // has no mute. Its first press says so; a pad played in time would fill the status line.
        if r.control == Control::Mute && self.engine.session().track(r.track).is_some_and(|t| !t.can_mute()) {
            if !self.midi_learn.no_mute_told.contains(&r.mapping.source) {
                self.midi_learn.no_mute_told.push(r.mapping.source.clone());
                self.status.set(transit_engine::cmd::NO_MASTER_MUTE);
            }
            return;
        }
        let id = match r.control {
            Control::Mute => "mix.mute",
            Control::Solo => "mix.solo",
            Control::Arm => "mix.record_arm",
            _ => return,
        };
        let on = set.unwrap_or_else(|| norm_value(self.engine.session(), r.track, &r.control) < 0.5);
        let _ = self.run(id, json!({"tracks": [r.track.0], "value": on}));
    }

    /// The armed learn caught a message: map it, keeping the old mapping's mode, range and toggle
    /// when the control (or a row being re-learned) had one.
    fn learned_candidate(&mut self, port: &str, channel: u8, kind: SourceKind, number: u8) {
        let Some(arm) = self.engine.learn() else { return };
        // A learn the MIDI Mappings window armed: a source already in use waits there for Replace.
        // Transport buttons match a port by its name (every port of a name shares its profile).
        let exact = if matches!(arm.target.control, Control::Transport(_)) { self.transport_port(port) } else { port.to_string() };
        if self.midi_learn.edit.learning.is_some() {
            let source = transit_model::MidiSource { port: exact.clone(), channel: Some(channel), kind, number };
            if self.window_candidate(source) {
                return;
            }
        }
        let port = exact.as_str();
        let old = match arm.scope {
            Scope::Session => self.engine.session().midi_mappings.for_target(&arm.target).cloned(),
            Scope::Profile => self.engine.midi_profile().for_target(&arm.target).cloned(),
        };
        let mut params = json!({
            "source": {"port": port, "channel": channel + 1, "kind": if kind == SourceKind::Cc { "cc" } else { "note" }, "number": number},
            "target": arm.target.to_string(),
            "scope": arm.scope,
        });
        if let (Some(old), Some(o)) = (old, params.as_object_mut()) {
            o.insert("mode".into(), json!(old.mode));
            o.insert("range".into(), json!([old.min, old.max]));
            o.insert("toggle".into(), json!(old.toggle));
            o.insert("pass_through".into(), json!(old.pass_through));
        }
        match self.run("midi.map", params) {
            Ok(_) => {
                log::info!(
                    "MIDI Learn: mapped {} ({:?} scope) to {port} ch {} {} {number}",
                    arm.target,
                    arm.scope,
                    channel + 1,
                    if kind == SourceKind::Cc { "CC" } else { "note" }
                );
                self.status.set(format!(
                    "Mapped {} to {} ch {} {} {number}",
                    arm.target.control.label(),
                    port,
                    channel + 1,
                    if kind == SourceKind::Cc { "CC" } else { "note" }
                ))
            }
            Err(e) => self.status.set(e),
        }
    }
}

mod cells;
mod edit;
mod picker;
mod table;
mod window;
pub use edit::{
    ADD_TIP, Conflict, Draft, EMPTY_TEXT, Edit, Hit, Origin, PickerFor, RowId, SourceEdit, TARGET_TIP, TRANSPORT_SCOPE_TIP, UNASSIGNED_TIP,
    conflict_text, port_choices,
};
pub use window::*;
