//! System Audio that is recorded but not monitored: what the user is told. A System Audio
//! capture of the output the session plays to is never played back into that output
//! ([`transit_playback::system_audio::monitoring`]); its track records and meters as ever. A
//! track that would otherwise be heard from it (armed or with input monitoring on) carries a
//! struck badge on its input-monitor control's top-left corner, with the reason on the badge's
//! and the control's hover, in arrange headers (full and compact) and mixer strips. Audio
//! Devices says the same in one line under the System Audio status
//! ([`crate::audio_devices_system`]). Nothing is shown while the capture is heard or not running.

use crate::StudioApp;
use crate::theme::TOKENS;
use egui::{Rect, Sense, Stroke, Ui, vec2};
use transit_model::{Route, Track, TrackKind};
use transit_playback::system_audio::Monitoring;

/// The badge's size, and how far it sits inside the input-monitor control's top-left corner (the
/// recording timing badge's measures, on the neighboring control).
const SIZE: f32 = 10.0;
const INSET: f32 = 2.0;

/// The hover on the badge and on the input-monitor control, one sentence for each reason.
pub const OWN_OUTPUT_HOVER: &str = "System Audio is recorded but not monitored: it captures the output this session plays to.";
pub const UNKNOWN_HOVER: &str = "System Audio is recorded but not monitored: transit cannot tell it apart from the output this session plays to.";
pub const ASIO_HOVER: &str =
    "System Audio is recorded but not monitored: this session plays through an ASIO driver, which does not say which Windows output it reaches.";
pub const NO_OUTPUT_HOVER: &str = "System Audio is recorded but not monitored: no audio output is open.";
pub const NOT_CHECKED_HOVER: &str = "System Audio is recorded but not monitored: its output has not been checked yet.";
/// The line in Audio Devices, under the System Audio status, one for each reason.
pub const OWN_OUTPUT_NOTE: &str =
    "Recorded but not monitored: this is the output the session plays to, and monitoring it would play the output back into itself.";
pub const UNKNOWN_NOTE: &str = "Recorded but not monitored: transit cannot tell this output from the one the session plays to, and monitoring it could play the output back into itself.";
pub const ASIO_NOTE: &str = "Recorded but not monitored: this session plays through an ASIO driver, which does not say which Windows output it reaches, so monitoring could play the output back into itself.";
pub const NO_OUTPUT_NOTE: &str = NO_OUTPUT_HOVER;
pub const NOT_CHECKED_NOTE: &str = NOT_CHECKED_HOVER;

/// A badge as drawn, for `ui.inspect`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Badge {
    pub rect: crate::arrange::R4,
    pub hover: &'static str,
}

/// The hover for a capture in state `monitoring`; none while it is heard.
pub fn hover(monitoring: Monitoring) -> Option<&'static str> {
    match monitoring {
        Monitoring::OwnOutput => Some(OWN_OUTPUT_HOVER),
        Monitoring::Unknown => Some(UNKNOWN_HOVER),
        Monitoring::AsioSession => Some(ASIO_HOVER),
        Monitoring::NoOutput => Some(NO_OUTPUT_HOVER),
        Monitoring::NotChecked => Some(NOT_CHECKED_HOVER),
        Monitoring::Heard => None,
    }
}

/// The Audio Devices line for a capture in state `monitoring`; none while it is heard.
pub fn note(monitoring: Monitoring) -> Option<&'static str> {
    match monitoring {
        Monitoring::OwnOutput => Some(OWN_OUTPUT_NOTE),
        Monitoring::Unknown => Some(UNKNOWN_NOTE),
        Monitoring::AsioSession => Some(ASIO_NOTE),
        Monitoring::NoOutput => Some(NO_OUTPUT_NOTE),
        Monitoring::NotChecked => Some(NOT_CHECKED_NOTE),
        Monitoring::Heard => None,
    }
}

/// Whether track `t` would be heard from the System Audio input: an audio track on that input,
/// armed or with input monitoring on.
pub fn listens(t: &Track) -> bool {
    t.kind == TrackKind::Audio
        && (t.mixer.record_arm || t.mixer.input_monitor)
        && matches!(&t.mixer.input, Route::Hardware(name) if transit_model::is_system_audio(name))
}

impl StudioApp {
    /// What the open input's running System Audio capture is: heard, or why not. `None` while no
    /// input is open or it carries no running capture. Reads no meter.
    pub(crate) fn system_audio_monitoring(&self) -> Option<Monitoring> {
        #[cfg(test)]
        if let Some(seam) = self.audio_devices.test_system_monitoring {
            return seam;
        }
        match &self.recorder {
            Some(r) => r.system_audio_monitoring(),
            None => self.player.as_ref().and_then(|p| p.with_held_input(transit_playback::record::Recorder::system_audio_monitoring)).flatten(),
        }
    }
}

/// Why track `t`'s input is not monitored although the track asks for it; none for every other
/// track and while the capture is heard.
pub fn tip(app: &StudioApp, t: &Track) -> Option<&'static str> {
    if !listens(t) {
        return None;
    }
    hover(app.system_audio_monitoring()?)
}

/// Track `t`'s badge riding its input-monitor control `monitor`'s top-left corner, ringed in
/// `ring` (the surface under it): a struck square, its hover the reason. None when it has none.
/// The control shows the same sentence on its own hover, so the badge shows its own only where
/// the pointer is on the part of it outside the control: one tooltip, never two.
pub fn paint(app: &StudioApp, ui: &Ui, p: &egui::Painter, t: &Track, monitor: Rect, ring: egui::Color32, clip: Rect) -> Option<Badge> {
    let hover = tip(app, t)?;
    let b = Rect::from_min_size(monitor.min - vec2(SIZE / 2.0 - INSET, SIZE / 2.0 - INSET), vec2(SIZE, SIZE));
    p.rect_filled(b.expand(1.0), crate::theme::RADIUS_SM, ring);
    p.rect_filled(b, crate::theme::RADIUS_SM, TOKENS.button);
    // Struck through: the control's state stands, its input is not played.
    let s = b.shrink(2.5);
    p.line_segment([s.left_bottom(), s.right_top()], Stroke::new(1.5, TOKENS.monitor));
    let over = ui.interact(b.intersect(clip), ui.id().with(("system_audio_monitor_badge", t.id.0)), Sense::hover());
    if !ui.input(|i| i.pointer.hover_pos()).is_some_and(|at| monitor.contains(at)) {
        let _ = over.on_hover_text(hover);
    }
    Some(Badge { rect: crate::arrange::r4(b), hover })
}

#[cfg(test)]
#[path = "system_audio_monitor_tests.rs"]
mod tests;
