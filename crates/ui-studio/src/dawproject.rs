//! File > Export DAWproject (#261 slice 2): the interoperability caveat, then the save dialog.

use crate::{Dialog, StudioApp};
use serde_json::json;

const DETAIL: &str = "Audible audio and instrument tracks include full-length WAV stems, and MIDI clips remain editable. Muted and empty tracks have no stem; inactive tracks are omitted. Devices, routing, groups and parameter automation are not exported separately. Volume/pan automation is omitted in favor of static mixer values. External Instrument audio is left out; its MIDI is included.";

impl StudioApp {
    pub fn open_dawproject_export(&mut self) {
        self.dialog = Some(Dialog::DawprojectExport);
    }

    fn pick_dawproject_export(&mut self) {
        let start = self.session_start_dir().join(format!("{}.dawproject", self.engine.session().name));
        let Some(path) = self.services.pick_save.as_ref().and_then(|pick| pick(&start.to_string_lossy())) else { return };
        // Rendered a slice per frame in the progress window (ADR 0018 G.2); the status line reports
        // the archive when it is in place.
        let _ = self.start_render(
            "file.export_dawproject",
            json!({"path": path, "replace": true}),
            "Exporting DAWproject".into(),
            crate::finish::render_jobs::Then::Dawproject,
        );
    }
}

pub fn dialog(app: &mut StudioApp, ctx: &egui::Context) {
    let ask = crate::chrome::Ask {
        question: "Export DAWproject?".into(),
        detail: Some(DETAIL.into()),
        default: "Choose Location…",
        cancel: "Cancel",
        third: None,
    };
    match crate::chrome::modal(ctx, egui::Id::new("dawproject_export"), &ask) {
        Some(crate::chrome::Choice::Default) => {
            app.dialog = None;
            app.pick_dawproject_export();
        }
        Some(_) => app.dialog = None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;

    fn temp_dir() -> transit_test_support::TestDir {
        transit_test_support::TestDir::created("dawproject-export-ui")
    }

    #[test]
    fn export_marker_notices_reach_the_status_line() {
        let dir = temp_dir();
        let answer = dir.join("early.dawproject");
        let mut app = crate::tests::app();
        app.engine.session_mut().add_marker("Early", transit_model::MarkerKind::Marker, -96_000, -96_000);
        app.services.pick_save = Some(Box::new(move |_| Some(answer.to_string_lossy().into_owned())));
        app.pick_dawproject_export();
        // The export renders a slice per frame now (ADR 0018 G.2).
        app.finish_render_now();
        let notice = "1 marker before the export start was moved to the start.";
        assert!(app.status.ends_with(notice), "{}", app.status);
        app.run("file.export_midi", json!({"path": dir.join("early.mid")})).unwrap();
        assert_eq!(app.status, notice);
    }

    #[test]
    fn the_export_dialog_discloses_the_stem_fallback() {
        let mut app = crate::tests::app();
        app.open_dawproject_export();
        assert!(matches!(app.dialog, Some(Dialog::DawprojectExport)));
        assert!(DETAIL.contains("full-length WAV stems") && DETAIL.contains("MIDI clips remain editable"));
        assert!(DETAIL.contains("External Instrument audio is left out"));
    }

    #[test]
    fn choosing_a_location_exports_and_reports_the_result() {
        let dir = temp_dir();
        let path = dir.join("song.dawproject");
        let offered = Rc::new(RefCell::new(String::new()));
        let seen = offered.clone();
        let answer = path.clone();
        let mut app = crate::tests::app();
        app.services.pick_save = Some(Box::new(move |default| {
            *seen.borrow_mut() = default.to_string();
            Some(answer.to_string_lossy().into_owned())
        }));
        app.open_dawproject_export();
        app.dialog = None;
        app.pick_dawproject_export();
        // The export renders a slice per frame now (ADR 0018 G.2).
        app.finish_render_now();
        assert!(path.is_file());
        assert_eq!(Path::new(offered.borrow().as_str()).extension().and_then(|e| e.to_str()), Some("dawproject"));
        assert!(app.status.starts_with("Exported DAWproject to "), "{}", app.status);
        assert!(app.dialog.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_instrument_names_reach_the_status_line() {
        let dir = temp_dir();
        let path = dir.join("hardware.dawproject");
        let answer = path.clone();
        let mut app = crate::tests::app();
        let track = app.engine.session_mut().add_track(transit_model::TrackKind::Instrument, transit_model::ChannelFormat::Stereo, Some("Model D"));
        app.engine.session_mut().track_mut(track).unwrap().instrument = Some(transit_model::Insert::external("In 1"));
        app.services.pick_save = Some(Box::new(move |_| Some(answer.to_string_lossy().into_owned())));
        app.pick_dawproject_export();
        // The export renders a slice per frame now (ADR 0018 G.2).
        app.finish_render_now();
        assert!(app.status.contains("External Instrument audio left out: Model D"), "{}", app.status);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
