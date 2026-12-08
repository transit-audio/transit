//! Adding and editing mappings in Window > MIDI Mappings (#142): the draft row, typed sources, the
//! two conflicts (a source another mapping already drives, a target that already has a mapping)
//! and moving a mapping to another target or scope.
//!
//! The draft row is window state, never a stored mapping: nothing is stored until it has a target
//! and a source. Every change is one `midi.map` (a move names the mapping it moves with `from`, so
//! it is all or nothing), one undo step where the session's mappings are undoable and none in
//! this computer's controller profile, as a right-click MIDI Learn is; a move between the two
//! stores is one undo step that restores both. A source that another mapping of the same store
//! drives waits on the row for Replace or Cancel: this window never replaces a mapping silently
//! (right-click MIDI Learn on a control keeps its own behavior).

use super::*;
use transit_model::MidiSource;

/// The Add mapping row's hover.
pub const ADD_TIP: &str = "Add a mapping: choose a target, then move a knob.";
/// A row's Target cell hover.
pub const TARGET_TIP: &str = "Click to choose another target. The source and range stay.";
/// The Target cell hover of a plug-in mapping whose device is gone from its slot.
pub const UNASSIGNED_TIP: &str = "No plug-in in this slot, so this mapping does nothing. Click to choose a new target; the source and range stay.";
/// The locked Scope of a transport target.
pub const TRANSPORT_SCOPE_TIP: &str = "Transport buttons belong to this computer, not the session.";
/// The window with no mapping.
pub const EMPTY_TEXT: &str = "No mappings yet. Choose a target below and move a knob, or right-click a control and choose MIDI Learn.";

/// Which stored mapping a window row shows: its scope and its target as stored, plus the port for
/// a transport row (each port keeps its own transport profile).
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
pub struct RowId {
    pub scope: Scope,
    pub target: String,
    pub port: String,
}

impl RowId {
    pub fn new(scope: Scope, target: &ControlTarget, port: &str) -> Self {
        let port = if matches!(target.control, Control::Transport(_)) { port.to_string() } else { String::new() };
        RowId { scope, target: target.to_string(), port }
    }
}

/// A source being typed: the port, the channel (`None`: any), CC or note, and the number as typed
/// (a note may be a name, C3, read with the Middle C setting).
#[derive(Debug, Clone, PartialEq)]
pub struct SourceEdit {
    pub port: String,
    pub channel: Option<u8>,
    pub kind: SourceKind,
    pub number: String,
}

impl Default for SourceEdit {
    fn default() -> Self {
        SourceEdit { port: String::new(), channel: None, kind: SourceKind::Cc, number: String::new() }
    }
}

impl SourceEdit {
    pub fn of(s: &MidiSource) -> Self {
        SourceEdit { port: s.port.clone(), channel: s.channel, kind: s.kind, number: s.number.to_string() }
    }

    /// The source, when every part is valid: a port, and a number 0 to 127 (a note also by name).
    pub fn parse(&self, middle_c: transit_midi::MiddleC) -> Option<MidiSource> {
        if self.port.is_empty() {
            return None;
        }
        let text = self.number.trim();
        let number = match self.kind {
            SourceKind::Cc => text.parse::<u8>().ok().filter(|n| *n <= 127)?,
            SourceKind::Note => transit_midi::parse_note_or_number(text, middle_c, None)?,
        };
        Some(MidiSource { port: self.port.clone(), channel: self.channel, kind: self.kind, number })
    }
}

/// A source that waits for Replace: what it is, the hover that says what Replace does, and the
/// target (session form) and scope the row asked for (a stored row's new scope, say).
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub source: MidiSource,
    pub text: String,
    pub target: ControlTarget,
    pub scope: Scope,
}

/// The hover of a waiting row: the source and every mapping Replace removes, named; past three,
/// the first three and how many more.
pub fn conflict_text(source: &str, targets: &[String]) -> String {
    let n = targets.len();
    let named = match targets {
        [] => String::new(),
        [one] => one.clone(),
        _ if n <= 3 => format!("{} and {}", targets[..n - 1].join(", "), targets[n - 1]),
        _ => format!("{} and {} more", targets[..3].join(", "), n - 3),
    };
    let removes = if n == 1 { "that mapping".to_string() } else { format!("these {n} mappings") };
    format!("{source} already drives {named}. Replace moves it to this target and removes {removes}.")
}

/// The row being filled in at the bottom of the table.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    /// The target in session form (a track by id), or a transport target.
    pub target: Option<ControlTarget>,
    pub scope: Scope,
    pub source: SourceEdit,
    /// The Port, Ch and Source cells show their editors.
    pub editing: bool,
    pub conflict: Option<Conflict>,
    /// Stay on this device: the picker lists only this track's device in this slot (the chip).
    pub device: Option<(TrackId, u8)>,
    /// The Target field asks for the keyboard in the next frame.
    pub focus: bool,
}

impl Draft {
    pub fn new() -> Self {
        Draft { target: None, scope: Scope::Session, source: SourceEdit::default(), editing: false, conflict: None, device: None, focus: true }
    }

    /// No target and nothing typed: Escape discards it.
    pub fn is_empty(&self) -> bool {
        self.target.is_none() && self.source.port.is_empty() && self.source.number.trim().is_empty()
    }
}

impl Default for Draft {
    fn default() -> Self {
        Self::new()
    }
}

/// What asked for a source: the draft row, or a stored row (its Learn, its typed source).
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    Draft,
    Row(RowId),
}

/// Which picker is open.
#[derive(Debug, Clone, PartialEq)]
pub enum PickerFor {
    Draft,
    Row(RowId),
}

/// One thing the window drew, for tests and `ui.inspect`: the row ("header", "draft", "add" or
/// the row's index), what it is, and where.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Hit {
    pub row: String,
    pub what: String,
    pub rect: crate::arrange::R4,
}

/// The window's editing state.
#[derive(Debug, Default)]
pub struct Edit {
    pub draft: Option<Draft>,
    /// The empty window's draft was discarded: show the Add mapping row until the window closes.
    pub dismissed: bool,
    /// A stored row whose Port, Ch and Source show their editors, and what is typed there.
    pub row_source: Option<(RowId, SourceEdit)>,
    /// The number field of the source editor asks for the keyboard in the next frame.
    pub source_focus: bool,
    /// A stored row waiting for Replace or Cancel.
    pub row_conflict: Option<(RowId, Conflict)>,
    pub selected: Option<RowId>,
    /// Scroll the selected row into view in the next frame.
    pub scroll_to: bool,
    /// The target already had a mapping: its row is selected and says so.
    pub note: Option<(RowId, String)>,
    pub picker: Option<PickerFor>,
    pub query: String,
    pub picker_focus: bool,
    /// The window armed the learn that is waiting, for this row.
    pub learning: Option<Origin>,
    /// Targets chosen in this window, newest first (the picker's Recent).
    pub recent: Vec<ControlTarget>,
    /// The last press was outside the window: a mapping completed now opens the next draft row
    /// without taking the keyboard.
    pub away: bool,
    /// What the last frame drew.
    pub hits: Vec<Hit>,
    pub menu: Vec<MenuItem>,
}

impl Edit {
    /// Where `what` of `row` was drawn in the last frame.
    pub fn hit(&self, row: &str, what: &str) -> Option<crate::arrange::R4> {
        self.hits.iter().find(|h| h.row == row && h.what == what).map(|h| h.rect)
    }

    pub(crate) fn push(&mut self, row: &str, what: &str, rect: Rect) {
        self.hits.push(Hit { row: row.to_string(), what: what.to_string(), rect: mixer::r4(rect) });
    }
}

/// The ports the Port list offers: the connected inputs, then the ports that saved mappings name
/// and that are not connected, marked, as (value, label).
pub fn port_choices(connected: &[String], saved: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = connected.iter().map(|p| (p.clone(), p.clone())).collect();
    for p in saved {
        if !p.is_empty() && !out.iter().any(|(v, _)| v == p) {
            out.push((p.clone(), format!("{p} (not connected)")));
        }
    }
    out
}

impl StudioApp {
    fn store(&self, scope: Scope) -> &MappingSet {
        match scope {
            Scope::Session => &self.engine.session().midi_mappings,
            Scope::Profile => self.engine.midi_profile(),
        }
    }

    /// The stored mapping a row shows.
    pub(crate) fn mapping_at(&self, key: &RowId) -> Option<Mapping> {
        let target: ControlTarget = key.target.parse().ok()?;
        if matches!(target.control, Control::Transport(_)) {
            return self.engine.midi_transport().get(&key.port)?.mappings.iter().find(|m| m.target == target).cloned();
        }
        self.store(key.scope).for_target(&target).cloned()
    }

    /// `target` (session form) as `scope` stores it: the profile names the strip's position.
    pub(crate) fn stored_target(&self, target: &ControlTarget, scope: Scope) -> Option<ControlTarget> {
        match (&target.control, target.strip) {
            (Control::Transport(t), _) => Some(t.target()),
            (c, Strip::Track(t)) => target_for(self.engine.session(), t, c.clone(), scope),
            (_, Strip::Position(_)) if scope == Scope::Profile => Some(target.clone()),
            (_, Strip::Position(_)) => self.session_form(target),
        }
    }

    /// A stored target in session form: a strip position reads as the track there now.
    pub(crate) fn session_form(&self, target: &ControlTarget) -> Option<ControlTarget> {
        match target.strip {
            Strip::Position(n) if !matches!(target.control, Control::Transport(_)) => {
                let t = self.engine.session().tracks.get(usize::from(n).checked_sub(1)?)?;
                Some(ControlTarget { strip: Strip::Track(t.id), control: target.control.clone() })
            }
            _ => Some(target.clone()),
        }
    }

    /// The row of a mapping that already has `target` (session form), in either scope, other than
    /// `except`. One mapping per target: the picker marks it and choosing it jumps to that row.
    pub(crate) fn mapping_taken(&self, target: &ControlTarget, except: Option<&RowId>) -> Option<RowId> {
        if matches!(target.control, Control::Transport(_)) {
            return self
                .ui
                .midi_transport
                .iter()
                .flat_map(|(port, p)| p.mappings.iter().filter(|m| m.target == *target).map(move |m| RowId::new(Scope::Profile, &m.target, port)))
                .find(|k| except != Some(k));
        }
        [Scope::Session, Scope::Profile].into_iter().find_map(|scope| {
            let t = self.stored_target(target, scope)?;
            self.store(scope).for_target(&t)?;
            Some(RowId::new(scope, &t, "")).filter(|k| except != Some(k))
        })
    }

    /// Every mapping of `scope`'s store (a transport target: its port's profile) that `source`
    /// would displace: each overlapping source driving another target, other than `except`. The
    /// store drops all of them (`MappingSet::set`, `TransportPrefs::set`).
    fn sources_taken(&self, stored: &ControlTarget, scope: Scope, source: &MidiSource, except: Option<&RowId>) -> Vec<Mapping> {
        let differs = |m: &&Mapping, scope: Scope| {
            m.source.overlaps(source) && m.target != *stored && except != Some(&RowId::new(scope, &m.target, &m.source.port))
        };
        if matches!(stored.control, Control::Transport(_)) {
            let Some(p) = self.engine.midi_transport().get(&source.port) else { return Vec::new() };
            return p.mappings.iter().filter(|m| differs(m, Scope::Profile)).cloned().collect();
        }
        self.store(scope).iter().filter(|m| differs(m, scope)).cloned().collect()
    }

    /// A transport source's port as transport buttons match it: the port's name (every port of
    /// that name shares one transport profile), for a key typed or learned as "Name #2".
    pub(crate) fn transport_port(&self, port: &str) -> String {
        self.midi_input_keys().into_iter().find(|(key, _)| key == port).map_or_else(|| port.to_string(), |(_, name)| name)
    }

    /// The target as the window's rows name it (`scope` and the target as stored).
    pub(crate) fn mapping_target_text(&self, scope: Scope, target: &ControlTarget) -> String {
        let s = self.engine.session();
        if matches!(target.control, Control::Transport(_)) {
            return target.control.label();
        }
        let track = match target.strip {
            Strip::Track(id) => s.track(id),
            Strip::Position(n) => usize::from(n).checked_sub(1).and_then(|i| s.tracks.get(i)),
        };
        let control = control_label(self, track, &target.control);
        // A controller-scope mapping follows the strip, not the track: it names the position.
        match (scope, track, target.strip) {
            (_, _, Strip::Position(n)) => format!("Strip {n}: {control}"),
            (_, Some(t), _) => format!("{}: {control}", t.name),
            (_, None, Strip::Track(id)) => format!("Missing track {}: {control}", id.0),
        }
    }

    /// A draft target (session form) as its row names it in `scope`.
    pub(crate) fn draft_target_text(&self, target: &ControlTarget, scope: Scope) -> String {
        let scope = if matches!(target.control, Control::Transport(_)) { Scope::Profile } else { scope };
        match self.stored_target(target, scope) {
            Some(t) => self.mapping_target_text(scope, &t),
            None => target.control.label(),
        }
    }

    /// Select `key`'s row, scroll to it and say that the target already has this mapping.
    pub(crate) fn mapping_jump(&mut self, key: RowId) {
        let text = rows(self)
            .into_iter()
            .find(|r| r.key == key)
            .map(|r| format!("{} already has a mapping ({}, {}, {}). Learn changes its source.", r.target, r.port, r.channel, r.source));
        let e = &mut self.midi_learn.edit;
        e.note = text.map(|t| (key.clone(), t));
        e.selected = Some(key);
        e.scroll_to = true;
    }

    /// The target (session form) and scope of `origin`, when the engine's armed learn is the one
    /// the window armed for it (not a right-click learn that took over since).
    fn armed_for(&self, origin: &Origin) -> Option<(ControlTarget, Scope)> {
        let arm = self.engine.learn()?;
        self.origin_target(origin).filter(|(t, scope)| {
            let transport = matches!(t.control, Control::Transport(_));
            let scope = if transport { Scope::Profile } else { *scope };
            self.stored_target(t, scope).as_ref() == Some(&arm.target) && (scope == arm.scope || transport)
        })
    }

    /// Let go of the window's learn when the engine's is no longer it (it ended, or a learn armed
    /// elsewhere took over): the row stops showing Listening..., and its Stop cancels nothing.
    pub(crate) fn check_window_learn(&mut self) {
        if let Some(origin) = self.midi_learn.edit.learning.clone()
            && self.armed_for(&origin).is_none()
        {
            self.midi_learn.edit.learning = None;
        }
    }

    /// Cancel the learn this window armed, if it still waits (never a learn armed elsewhere).
    pub(crate) fn cancel_window_learn(&mut self) {
        let Some(origin) = self.midi_learn.edit.learning.take() else { return };
        if self.armed_for(&origin).is_some() {
            let _ = self.run("midi.learn_cancel", json!({}));
        }
    }

    /// Cancel the learn this window armed for `origin` only: another row's learn keeps waiting.
    fn cancel_learn_of(&mut self, origin: &Origin) {
        if self.midi_learn.edit.learning.as_ref() == Some(origin) {
            self.cancel_window_learn();
        }
    }

    /// Arm the learn for `target` (session form) in `scope` on behalf of `origin`.
    pub(crate) fn window_learn(&mut self, origin: Origin, target: &ControlTarget, scope: Scope) -> Result<Value, String> {
        if let Strip::Track(t) = target.strip
            && let Err(why) = self.control_mappable(t, &target.control)
        {
            self.status.set(why.clone());
            return Err(why);
        }
        let stored = self.stored_target(target, scope).ok_or("that track is gone")?;
        let r = self.run("midi.learn", json!({"target": stored.to_string(), "scope": scope}))?;
        self.midi_learn.edit.learning = Some(origin);
        Ok(r)
    }

    /// The target (session form) and scope `origin` maps.
    fn origin_target(&self, origin: &Origin) -> Option<(ControlTarget, Scope)> {
        match origin {
            Origin::Draft => self.midi_learn.edit.draft.as_ref().and_then(|d| Some((d.target.clone()?, d.scope))),
            Origin::Row(k) => Some((self.session_form(&k.target.parse().ok()?)?, k.scope)),
        }
    }

    /// The learn this window armed caught `source`: store it as the row asks. False when the armed
    /// learn is not the window's (a right-click learn took over), which then maps as it always has.
    pub(crate) fn window_candidate(&mut self, source: MidiSource) -> bool {
        let Some(origin) = self.midi_learn.edit.learning.clone() else { return false };
        let Some((target, scope)) = self.armed_for(&origin) else {
            self.midi_learn.edit.learning = None;
            return false;
        };
        if let Err(e) = self.mapping_commit(&origin, &target, scope, source, false) {
            self.status.set(e);
        }
        true
    }

    /// Store `source` for `target` (session form) in `scope`, as `origin` asks: the draft adds a
    /// mapping; a stored row changes its own and keeps its mode, range, toggle and pass through
    /// (a new target or scope moves it, one undo step). A source another mapping of that store
    /// drives waits on the row for Replace unless `replace`.
    pub(crate) fn mapping_commit(
        &mut self,
        origin: &Origin,
        target: &ControlTarget,
        scope: Scope,
        source: MidiSource,
        replace: bool,
    ) -> Result<(), String> {
        let transport = matches!(target.control, Control::Transport(_));
        let scope = if transport { Scope::Profile } else { scope };
        let mut source = source;
        if transport {
            source.port = self.transport_port(&source.port);
        }
        let stored = self.stored_target(target, scope).ok_or("that track is gone")?;
        let (old_key, old) = match origin {
            Origin::Draft => (None, None),
            Origin::Row(k) => (Some(k.clone()), Some(self.mapping_at(k).ok_or("that mapping is gone")?)),
        };
        let new_key = RowId::new(scope, &stored, &source.port);
        if *origin == Origin::Draft
            && let Some(k) = self.mapping_taken(target, None)
        {
            // The target got a mapping while the draft waited for a source (a row was repicked to
            // it): one mapping per target, so that row is shown and nothing is replaced.
            self.cancel_learn_of(origin);
            self.midi_learn.edit.draft = None;
            self.mapping_jump(k);
            return Ok(());
        }
        if old_key.as_ref().is_some_and(|k| *k != new_key) && self.mapping_at(&new_key).is_some() {
            // The move lands on a mapping of the same target (a transport button the new port
            // already has): one mapping per target, so its row is shown instead.
            self.mapping_jump(new_key);
            return Ok(());
        }
        if old.as_ref().is_some_and(|o| o.source == source) && old_key.as_ref() == Some(&new_key) {
            // The same source again: nothing to store, no undo step; the editors close.
            self.cancel_learn_of(origin);
            let e = &mut self.midi_learn.edit;
            e.row_conflict = None;
            e.row_source = None;
            return Ok(());
        }
        let taken = if replace { Vec::new() } else { self.sources_taken(&stored, scope, &source, old_key.as_ref()) };
        if !taken.is_empty() {
            let names: Vec<String> = taken.iter().map(|m| self.mapping_target_text(scope, &m.target)).collect();
            let text = conflict_text(&source.describe(), &names);
            self.cancel_learn_of(origin);
            let conflict = Conflict { source, text, target: target.clone(), scope };
            match origin {
                Origin::Draft => {
                    if let Some(d) = self.midi_learn.edit.draft.as_mut() {
                        d.conflict = Some(conflict);
                    }
                }
                Origin::Row(k) => self.midi_learn.edit.row_conflict = Some((k.clone(), conflict)),
            }
            return Ok(());
        }
        let channel = source.channel.map_or(json!("any"), |c| json!(c + 1));
        let mut params = json!({
            "source": {"port": source.port, "channel": channel, "kind": source.kind, "number": source.number},
            "target": stored.to_string(),
            "scope": scope,
        });
        if let Some(p) = params.as_object_mut() {
            if let Some(o) = &old {
                p.insert("mode".into(), json!(o.mode));
                p.insert("range".into(), json!([o.min, o.max]));
                p.insert("toggle".into(), json!(o.toggle));
                p.insert("pass_through".into(), json!(o.pass_through));
            }
            // A new target, scope or port: one command moves it, all or nothing, one undo step
            // that restores both stores (a transport row names its own port only).
            if let Some(k) = old_key.as_ref().filter(|k| **k != new_key) {
                let mut from = json!({"target": k.target, "scope": k.scope});
                if !k.port.is_empty() {
                    from["port"] = json!(k.port);
                }
                p.insert("from".into(), from);
            }
        }
        self.run("midi.map", params).inspect_err(|e| self.status.set(e.clone()))?;
        // A learned commit already disarmed the engine (armed_for finds nothing, this only lets
        // go); a move left the arm on the row's old target or scope, which this cancels.
        self.cancel_learn_of(origin);
        self.status.set(format!("Mapped {} to {}", target.control.label(), source.describe()));
        let e = &mut self.midi_learn.edit;
        e.selected = Some(new_key);
        e.scroll_to = true;
        e.note = None;
        match origin {
            Origin::Draft => self.draft_completed(target),
            Origin::Row(_) => {
                e.row_conflict = None;
                e.row_source = None;
            }
        }
        Ok(())
    }

    /// A draft row became a mapping: remember the target and open the next draft, on the same
    /// device when it was a device parameter (stay on this device).
    fn draft_completed(&mut self, target: &ControlTarget) {
        let e = &mut self.midi_learn.edit;
        e.recent.retain(|t| t != target);
        e.recent.insert(0, target.clone());
        e.recent.truncate(crate::automation_picker::RECENT_MAX);
        let device = match (&target.control, target.strip) {
            (Control::Plugin { slot, .. }, Strip::Track(t)) => Some((t, *slot)),
            _ => None,
        };
        // The next row takes the keyboard only if the window still has the user's attention.
        e.draft = Some(Draft { device, focus: !e.away, ..Draft::new() });
        e.picker = None;
    }

    /// The draft's target was chosen: jump to the row that already maps it, else store a typed
    /// source when one is complete, else listen for the next control.
    pub(crate) fn draft_pick(&mut self, target: ControlTarget) -> Result<(), String> {
        self.midi_learn.edit.picker = None;
        if let Some(k) = self.mapping_taken(&target, None) {
            self.cancel_learn_of(&Origin::Draft);
            self.midi_learn.edit.draft = None;
            self.mapping_jump(k);
            return Ok(());
        }
        let middle_c = self.ui.middle_c;
        let Some(d) = self.midi_learn.edit.draft.as_mut() else { return Ok(()) };
        d.target = Some(target.clone());
        d.conflict = None;
        if matches!(target.control, Control::Transport(_)) {
            d.scope = Scope::Profile;
        }
        let scope = d.scope;
        if let Some(source) = d.source.parse(middle_c) {
            return self.mapping_commit(&Origin::Draft, &target, scope, source, false);
        }
        self.window_learn(Origin::Draft, &target, scope).map(|_| ())
    }

    /// The draft's Scope: a listening draft listens again in the new scope.
    pub(crate) fn draft_scope(&mut self, scope: Scope) {
        let Some(d) = self.midi_learn.edit.draft.as_mut() else { return };
        if d.target.as_ref().is_some_and(|t| matches!(t.control, Control::Transport(_))) {
            return;
        }
        d.scope = scope;
        let target = d.target.clone();
        if self.midi_learn.edit.learning == Some(Origin::Draft)
            && let Some(t) = target
        {
            let _ = self.window_learn(Origin::Draft, &t, scope);
        }
    }

    /// Discard the draft row (and the learn it armed).
    pub(crate) fn draft_discard(&mut self) {
        self.cancel_learn_of(&Origin::Draft);
        let e = &mut self.midi_learn.edit;
        e.draft = None;
        e.picker = None;
        e.dismissed = true;
    }

    /// A stored row's target was repicked: the mapping moves there with its source, range and
    /// scope; a target that already has a mapping jumps to that row instead.
    pub(crate) fn row_retarget(&mut self, key: &RowId, target: ControlTarget) -> Result<(), String> {
        self.midi_learn.edit.picker = None;
        let old = self.mapping_at(key).ok_or("that mapping is gone")?;
        if self.session_form(&old.target).as_ref() == Some(&target) {
            return Ok(());
        }
        if let Some(k) = self.mapping_taken(&target, Some(key)) {
            self.mapping_jump(k);
            return Ok(());
        }
        self.mapping_commit(&Origin::Row(key.clone()), &target, key.scope, old.source, false)
    }

    /// A stored row's Scope: the mapping moves to the other store.
    pub(crate) fn row_scope(&mut self, key: &RowId, scope: Scope) -> Result<(), String> {
        if scope == key.scope || !key.port.is_empty() {
            return Ok(());
        }
        let old = self.mapping_at(key).ok_or("that mapping is gone")?;
        let target = self.session_form(&old.target).ok_or("no track at that position")?;
        if let Some(k) = self.mapping_taken(&target, Some(key)) {
            self.mapping_jump(k);
            return Ok(());
        }
        self.mapping_commit(&Origin::Row(key.clone()), &target, scope, old.source, false)
    }

    /// Replace on a waiting row: store its source as the row asked (a stored row's new target or
    /// scope; the draft's target and scope as they are now) and let go of the mappings that had it.
    pub(crate) fn conflict_replace(&mut self, origin: &Origin) -> Result<(), String> {
        let e = &self.midi_learn.edit;
        let conflict = match origin {
            Origin::Draft => e.draft.as_ref().and_then(|d| d.conflict.clone()),
            Origin::Row(k) => e.row_conflict.as_ref().filter(|(rk, _)| rk == k).map(|(_, c)| c.clone()),
        };
        let Some(c) = conflict else { return Ok(()) };
        let asked = match origin {
            Origin::Draft => self.origin_target(origin),
            Origin::Row(_) => Some((c.target.clone(), c.scope)),
        };
        let Some((target, scope)) = asked else { return Ok(()) };
        let r = self.mapping_commit(origin, &target, scope, c.source, true);
        if *origin == Origin::Draft
            && let Some(d) = self.midi_learn.edit.draft.as_mut()
        {
            d.conflict = None;
        }
        r
    }

    /// Cancel on a waiting row: nothing is stored.
    pub(crate) fn conflict_cancel(&mut self, origin: &Origin) {
        match origin {
            Origin::Draft => {
                if let Some(d) = self.midi_learn.edit.draft.as_mut() {
                    d.conflict = None;
                }
            }
            Origin::Row(_) => self.midi_learn.edit.row_conflict = None,
        }
    }

    /// A typed source was committed on `origin`'s row.
    pub(crate) fn typed_source(&mut self, origin: &Origin, edit: &SourceEdit) -> Result<(), String> {
        let Some(source) = edit.parse(self.ui.middle_c) else { return Ok(()) };
        let Some((target, scope)) = self.origin_target(origin) else { return Ok(()) };
        self.cancel_learn_of(origin);
        self.mapping_commit(origin, &target, scope, source, false)
    }

    /// The connected MIDI inputs as (key, name): the key as session mappings store it ("Name #2"
    /// for the second port of a name) and the port's name.
    pub(crate) fn midi_input_keys(&self) -> Vec<(String, String)> {
        #[cfg(test)]
        if let Some(keys) = &self.midi_learn.test_inputs {
            return keys.clone();
        }
        self.player
            .as_ref()
            .and_then(|p| p.midi_status().ok())
            .map(|s| s.inputs.into_iter().map(|p| (p.key.to_string(), p.key.name)).collect())
            .unwrap_or_default()
    }

    /// The Port list: the connected inputs and the ports saved mappings name.
    pub(crate) fn mapping_ports(&self) -> Vec<(String, String)> {
        let connected: Vec<String> = self.midi_input_keys().into_iter().map(|(key, _)| key).collect();
        let s = self.engine.session();
        let saved: Vec<String> = s
            .midi_mappings
            .iter()
            .chain(self.engine.midi_profile().iter())
            .chain(self.ui.midi_transport.values().flat_map(|p| p.mappings.iter()))
            .map(|m| m.source.port.clone())
            .collect();
        port_choices(&connected, &saved)
    }

    /// Each target (session form, as text) that has a mapping, and its source: the picker's marks.
    pub(crate) fn mapped_sources(&self) -> std::collections::HashMap<String, String> {
        let mut out = std::collections::HashMap::new();
        for scope in [Scope::Session, Scope::Profile] {
            for m in self.store(scope).iter() {
                if let Some(t) = self.session_form(&m.target) {
                    out.entry(t.to_string()).or_insert_with(|| m.source.describe());
                }
            }
        }
        for m in self.ui.midi_transport.values().flat_map(|p| p.mappings.iter()) {
            out.entry(m.target.to_string()).or_insert_with(|| m.source.describe());
        }
        out
    }
}
