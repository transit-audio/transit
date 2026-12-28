//! Duplicate Track (#956): the Track menu, a track header's menu and the shortcut run the engine's
//! track copy, one undo step. Copy Track and Paste Track: a track header's menu.

use crate::StudioApp;
use crate::mixer::MenuItem;
use serde_json::{Value, json};
use transit_model::{TrackId, TrackKind};

impl StudioApp {
    /// The tracks a copy acts on: the selected tracks (else the focused one) from the Track menu or
    /// the keyboard, and from the header of a track that is one of them; else the header's track
    /// alone. In session order, without the Master, which has no copy.
    pub(crate) fn tracks_to_copy(&self, on: Option<TrackId>) -> Vec<TrackId> {
        let s = self.engine.session();
        let chosen = match on {
            Some(t) if !s.edit.selected_tracks.contains(&t) => vec![t],
            _ => self.chosen_tracks(),
        };
        s.tracks.iter().filter(|t| t.kind != TrackKind::Master && chosen.contains(&t.id)).map(|t| t.id).collect()
    }

    /// Duplicate Track: a copy of each of `tracks` below it, with everything on it. The copies are
    /// selected and the first one focused.
    pub fn duplicate_tracks(&mut self, tracks: &[TrackId]) -> Result<Value, String> {
        if tracks.is_empty() {
            self.status.set("Duplicate Track: select a track first");
            return Err(self.status.last_text());
        }
        self.state_notice = None;
        let r = self.run("track.duplicate", json!({"tracks": tracks}))?;
        self.show_copies("Duplicated", tracks.len(), &r);
        Ok(r)
    }

    /// Copy Track: holds `tracks` as they are now, in place of copied clips.
    pub fn copy_tracks(&mut self, tracks: &[TrackId]) -> Result<Value, String> {
        self.state_notice = None;
        let r = self.run("track.copy", json!({"tracks": tracks}))?;
        let s = self.engine.session();
        let said = match tracks {
            [one] => format!("Copied {}", s.track(*one).map_or("a track", |t| t.name.as_str())),
            many => format!("Copied {} tracks", many.len()),
        };
        let said = self.with_state_notice(said);
        self.status.set(said);
        Ok(r)
    }

    /// Paste Track: the copied tracks below `below`, selected, the first one focused.
    pub fn paste_tracks(&mut self, below: TrackId) -> Result<Value, String> {
        self.state_notice = None;
        let r = self.run("track.paste", json!({"below": below}))?;
        let n = r.get("tracks").and_then(Value::as_array).map_or(0, Vec::len);
        self.show_copies("Pasted", n, &r);
        Ok(r)
    }

    /// After a copy: the cursor goes to the first new track and the header selection is the copies,
    /// so Delete takes them back out.
    fn show_copies(&mut self, done: &str, n: usize, reply: &Value) {
        let first = reply.get("tracks").and_then(|t| t.get(0)).and_then(Value::as_u64).map(TrackId);
        let Some(first) = first else { return };
        self.clear_clip_selection();
        self.ui.focus_track = Some(first);
        let at = self.cursor();
        self.set_cursor(at, Some(first));
        self.tracks_selected_by_header = true;
        let name = self.engine.session().track(first).map_or_else(String::new, |t| t.name.clone());
        // A plug-in whose state could not be read was copied with its stored one: say so.
        let said = self.with_state_notice(if n == 1 { format!("{done} as {name}") } else { format!("{done} {n} tracks") });
        self.status.set(said);
    }
}

/// The copy entries of the Track menu (`on`: `None`) and of a track header's menu, which also has
/// Copy Track and Paste Track. On the Master only Paste Track: it has no copy.
pub(crate) fn menu_items(app: &mut StudioApp, ui: &mut egui::Ui, on: Option<TrackId>) {
    use crate::chrome::MenuRow;
    use crate::help::Id;
    let master = on.is_some_and(|t| app.engine.session().track(t).is_some_and(|t| t.kind == TrackKind::Master));
    let tracks = app.tracks_to_copy(on);
    let key = crate::shortcuts::label(crate::shortcuts::Action::DuplicateTrack);
    if !master && item(app, ui, on, "Duplicate Track", MenuRow::new("Duplicate Track").shortcut(key), !tracks.is_empty(), Id::TrackMenuDuplicate) {
        let _ = app.duplicate_tracks(&tracks);
    }
    let Some(below) = on else { return };
    if !master && item(app, ui, on, "Copy Track", MenuRow::new("Copy Track"), !tracks.is_empty(), Id::TrackMenuCopy) {
        let _ = app.copy_tracks(&tracks);
    }
    let held = app.engine.clipboard.whole_tracks.is_some();
    if item(app, ui, on, "Paste Track", MenuRow::new("Paste Track"), held, Id::TrackMenuPaste) {
        let _ = app.paste_tracks(below);
    }
}

/// One entry; true when it was chosen, which closes the menu.
fn item(
    app: &mut StudioApp,
    ui: &mut egui::Ui,
    on: Option<TrackId>,
    label: &str,
    row: crate::chrome::MenuRow,
    enabled: bool,
    help: crate::help::Id,
) -> bool {
    let resp = ui.add_enabled(enabled, row);
    crate::help::hover(ui, &resp, help);
    let shown = MenuItem::at(ui, label.into(), String::new(), resp.rect);
    if on.is_some() { &mut app.arrange.menu } else { &mut app.arrange.bar_menu }.push(shown);
    if resp.clicked() {
        ui.close();
    }
    resp.clicked()
}
