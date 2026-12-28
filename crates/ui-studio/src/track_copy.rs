//! Duplicate Track (#956): the Track menu, a track header's menu and the shortcut run the engine's
//! track copy, one undo step.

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

/// The copy entries of the Track menu (`on`: `None`) and of a track header's menu.
pub(crate) fn menu_items(app: &mut StudioApp, ui: &mut egui::Ui, on: Option<TrackId>) {
    let tracks = app.tracks_to_copy(on);
    let duplicate = ui.add_enabled(
        !tracks.is_empty(),
        crate::chrome::MenuRow::new("Duplicate Track").shortcut(crate::shortcuts::label(crate::shortcuts::Action::DuplicateTrack)),
    );
    crate::help::hover(ui, &duplicate, crate::help::Id::TrackMenuDuplicate);
    let item = MenuItem::at(ui, "Duplicate Track".into(), String::new(), duplicate.rect);
    if on.is_some() { &mut app.arrange.menu } else { &mut app.arrange.bar_menu }.push(item);
    if duplicate.clicked() {
        let _ = app.duplicate_tracks(&tracks);
        ui.close();
    }
}
