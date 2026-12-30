//! An open input that may carry the computer's own playback (an input a sound server feeds on
//! Linux, [`transit_playback::input_source`]): the rows under the Input list in Audio Devices, and
//! why a track on it is not heard. It is recorded and metered as any input. Monitor this input
//! turns it on for the input that is open now: at once, like Show virtual devices, but kept
//! nowhere, so the next open asks again. The monitor of the output the session plays to is never
//! monitored and has no such choice. Hardware that returns on such an input is silent too, and its
//! card says so.

use crate::StudioApp;
use crate::theme::TOKENS;
use transit_model::{Route, Track, TrackKind};
use transit_playback::input_source::InputMonitoring;
use transit_playback::system_audio::Monitoring;

/// The checkbox under the Input list.
pub const MONITOR_INPUT: &str = "Monitor this input";
/// Not heard until the user turns it on: the hover on the track and the line in Audio Devices. It
/// is said of every input that is not known to be one sound card's own (what a sound server feeds,
/// a virtual device, another output's monitor, a software card, one of two connected cards of the
/// same name), so it claims nothing about what the input is.
pub const MANAGED_NOTE: &str = "transit cannot rule out that this input carries the computer's own playback. Monitoring it is off until you turn on Monitor this input in Audio Devices.";
/// The line while it is on.
pub const ON_NOTE: &str = "On for this input as it is open now. It turns off when the input or the output closes or reopens, or a session is opened.";
/// The input is the monitor of the session's own output: the hover on an armed track, and on a
/// track that only listens, where nothing is recorded.
pub const OWN_OUTPUT_HOVER: &str = "This input is recorded but not monitored: it carries the output this session plays to.";
pub const OWN_OUTPUT_LISTENING: &str = "This input is not monitored: it carries the output this session plays to.";
/// The same in Audio Devices.
pub const OWN_OUTPUT_NOTE: &str =
    "Recorded but not monitored: this input carries the output the session plays to, and monitoring it would play the output back into itself.";
/// No output has judged the input yet: the hovers, and the line in Audio Devices.
pub const NOT_CHECKED_HOVER: &str = "This input is recorded but not monitored: it has not been checked yet.";
pub const NOT_CHECKED_LISTENING: &str = "This input is not monitored: it has not been checked yet.";

/// The line for an input in `state`.
pub fn note(state: Monitoring) -> &'static str {
    match state {
        Monitoring::OwnOutput => OWN_OUTPUT_NOTE,
        Monitoring::NotChecked => NOT_CHECKED_HOVER,
        // The two reasons after `Unknown` are System Audio's; an input as a whole never has them.
        Monitoring::Unknown | Monitoring::AsioSession | Monitoring::NoOutput => MANAGED_NOTE,
        Monitoring::Heard => ON_NOTE,
    }
}

/// Whether track `t` would be heard from the open input: an audio track with input monitoring on,
/// or armed while armed tracks are monitored (`monitor_armed`, the Monitor Armed Tracks option),
/// that takes its input from the device (a chosen path, or none chosen) and not from a bus.
fn listens(t: &Track, monitor_armed: bool) -> bool {
    t.kind == TrackKind::Audio && (t.mixer.input_monitor || (t.mixer.record_arm && monitor_armed)) && !matches!(t.mixer.input, Route::Bus(_))
}

/// Why track `t` is not heard although it asks for the open input; none for every other track and
/// while the input is heard. An armed track is told its input is recorded; a track that only
/// listens is not.
pub(crate) fn tip(app: &StudioApp, t: &Track) -> Option<&'static str> {
    if !listens(t, app.ui.monitor_armed) {
        return None;
    }
    why(app.input_monitoring()?.state, t.mixer.record_arm)
}

/// Why hardware that returns on the open input (an External Instrument, a hardware insert) is
/// silent; none while the input is heard.
pub(crate) fn silent_return(app: &StudioApp) -> Option<&'static str> {
    why(app.input_monitoring()?.state, false)
}

/// Why an input in `state` is not heard, where it is recorded (`recorded`) or only listened to.
fn why(state: Monitoring, recorded: bool) -> Option<&'static str> {
    match state {
        Monitoring::OwnOutput => Some(if recorded { OWN_OUTPUT_HOVER } else { OWN_OUTPUT_LISTENING }),
        Monitoring::NotChecked => Some(if recorded { NOT_CHECKED_HOVER } else { NOT_CHECKED_LISTENING }),
        Monitoring::Unknown | Monitoring::AsioSession | Monitoring::NoOutput => Some(MANAGED_NOTE),
        Monitoring::Heard => None,
    }
}

/// The rows under the Input list in the window's grid for the open input `now`: Monitor this
/// input, where it is the user's to turn on, and the line. What the user asked for, with the
/// connection it was asked for.
pub(super) fn rows(ui: &mut egui::Ui, now: InputMonitoring, controls: &mut Vec<(String, &'static str, egui::Rect)>) -> Option<(u64, bool)> {
    let mut asked = None;
    if !matches!(now.state, Monitoring::OwnOutput | Monitoring::NotChecked) {
        ui.label("");
        let mut on = now.state.heard();
        let b = crate::chrome::checkbox(ui, &mut on, MONITOR_INPUT);
        crate::help::hover(ui, &b, crate::help::Id::AudioDevicesMonitorInput);
        controls.push((MONITOR_INPUT.into(), "monitor_input", b.rect));
        ui.end_row();
        asked = b.changed().then_some((now.connection, on));
    }
    ui.label("");
    let text = note(now.state);
    let shown = ui.add(egui::Label::new(egui::RichText::new(text).color(TOKENS.text_dim).size(11.0)).wrap());
    controls.push((text.into(), "input_monitoring", shown.rect));
    ui.end_row();
    asked
}

impl StudioApp {
    /// What the open input is heard as, where it may carry the computer's own playback; `None`
    /// while no input is open and for every other input.
    pub(crate) fn input_monitoring(&self) -> Option<InputMonitoring> {
        self.recorder.as_ref()?.input_monitoring()
    }

    /// Why nothing that needs the sound of hardware returning on the open input can run now: the
    /// input by name, and what to do. None while the input is heard, and for no input at all.
    pub(crate) fn unheard_return(&self) -> Option<String> {
        let recorder = self.recorder.as_ref()?;
        let name = &recorder.input_identity.name;
        match recorder.input_monitoring()?.state {
            Monitoring::Heard => None,
            Monitoring::OwnOutput => Some(format!(
                "Input \"{name}\" is not monitored: it carries the output this session plays to. Choose another input in Audio Devices."
            )),
            Monitoring::NotChecked => Some(format!("Input \"{name}\" is not monitored: it has not been checked yet.")),
            Monitoring::Unknown | Monitoring::AsioSession | Monitoring::NoOutput => Some(format!(
                "Input \"{name}\" is not monitored, so hardware that returns on it is silent. Tick Monitor this input in Audio Devices, or choose the sound card by its name."
            )),
        }
    }

    /// The state Audio Devices shows under the Input list: the open input's, while the window's
    /// choices are the open ones.
    pub(super) fn shown_input_monitoring(&self, draft: &transit_playback::devices::AudioConfig) -> Option<InputMonitoring> {
        (self.draft_is_open(draft) && draft.input == self.ui.audio.input).then(|| self.input_monitoring()).flatten()
    }

    /// Monitor this input, as asked for `connection` in the window; nothing when the input has
    /// been opened again since.
    pub(crate) fn monitor_open_input(&mut self, connection: u64, on: bool) {
        if let Some(recorder) = &self.recorder
            && !recorder.monitor_input(connection, on)
        {
            self.status.set("The input was opened again: Monitor this input is off.");
        }
    }
}
