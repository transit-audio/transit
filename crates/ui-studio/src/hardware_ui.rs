//! Hardware inserts in the studio UI (ADR 0015 section 5, slice d part 2): the pairs a machine can
//! offer (measured ones first), the words a card and the I/O table use for a pair's state, and the
//! small picker the device chain's "+" menu opens for "Hardware Insert…".

use crate::StudioApp;
use crate::mixer::MenuItem;
use crate::theme::{SPACE, TOKENS};
use serde_json::json;
use transit_mix::{HardwareReport, HardwareState};
use transit_model::{Alignment, LatencyHint};
use transit_model::{IoDirection, IoMap, TrackId};

/// A send and a return path, with the round trip measured for them at the session rate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub send: String,
    pub ret: String,
    pub frames: Option<u32>,
}

/// Milliseconds of `frames` at `rate`.
pub fn ms(frames: u32, rate: u32) -> f64 {
    f64::from(frames) * 1000.0 / f64::from(rate.max(1))
}

/// "612 frames (12.8 ms)".
pub fn frames_text(frames: u32, rate: u32) -> String {
    format!("{frames} frames ({:.1} ms)", ms(frames, rate))
}

/// Every send/return pair this machine's table can make: the measured ones first (as the table
/// lists them), then each remaining output path with each input path.
pub fn pairs(io: &IoMap, rate: u32) -> Vec<Pair> {
    let is = |name: &str, direction| io.path(name).is_some_and(|p| p.direction == direction);
    let mut out: Vec<Pair> = io
        .hardware_latency
        .iter()
        .filter(|m| {
            m.rate == rate && is(&m.send, IoDirection::Output) && is(&m.ret, IoDirection::Input) && io.figure_applies(&m.input_device, &m.input_ports)
        })
        .map(|m| Pair { send: m.send.clone(), ret: m.ret.clone(), frames: Some(m.round_trip_frames) })
        .collect();
    for s in io.paths_of(IoDirection::Output) {
        for r in io.paths_of(IoDirection::Input) {
            if !out.iter().any(|p| p.send.eq_ignore_ascii_case(&s.name) && p.ret.eq_ignore_ascii_case(&r.name)) {
                out.push(Pair { send: s.name.clone(), ret: r.name.clone(), frames: None });
            }
        }
    }
    out
}

/// A hardware insert card whose pair was measured only through another input than the one open
/// (or one whose identity is not established): the figure counts zero, as unmeasured.
pub const MEASURE_AGAIN: &str = "Measure again";

/// The hint beside a measured figure that was taken with the audio device at another rate than it
/// runs at now, or stored before the device's rate was recorded (ADR 0015, Amendment 2026-11-16 on
/// the #709 converter term, rules 6 and 8). The figure is still used as stored.
pub const MEASURE_AGAIN_RATE: &str = "measure again at this rate";

/// The hover text of a card that shows [`MEASURE_AGAIN_RATE`].
pub const RATE_HINT_TIP: &str = "The round trip was measured with the audio device at another rate or input timing, or before transit \
     recorded the device's rate. It is used as measured; Measure again in Audio Devices at the rate the device runs now.";

/// The hint beside a measured figure while the input's alignment is not valid: the transport ran at
/// another speed since the last stop at 1x (ADR 0015, Amendment 2026-11-16 on the #709 converter
/// term, rule 10). The measured total is used.
pub const TIMING_CHANGED: &str = "timing changed: stop at 1x, then measure again";
/// The same beside a manual latency (rule 7): it is the user's compensation, never adjusted.
pub const TIMING_CHANGED_MANUAL: &str = "timing changed: stop at 1x, then check the manual latency";
/// The hover text of a card that shows [`TIMING_CHANGED`] or [`TIMING_CHANGED_MANUAL`].
pub const TIMING_TIP: &str = "The transport ran at another speed since it last stopped at 1x, so the input's timing is not the one \
     the latency was measured with. Stop at 1x to restore it.";

/// What the panels compare a latency figure against (#709): the rate the device runs at (`None`:
/// none open) and how the live input is aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timing {
    pub device_rate: Option<u32>,
    pub alignment: Alignment,
}

/// The words of a measured figure's hint.
pub fn hint_text(hint: LatencyHint) -> &'static str {
    match hint {
        LatencyHint::MeasureAgain => MEASURE_AGAIN_RATE,
        LatencyHint::TimingChanged => TIMING_CHANGED,
    }
}

/// [`state_text`], with a measured figure's hint after a Ready insert's latency.
pub fn card_text(state: &HardwareState, latency: Option<u32>, rate: u32, hint: Option<LatencyHint>) -> String {
    let text = state_text(state, latency, rate);
    match hint {
        Some(hint) if *state == HardwareState::Ready => format!("{text}: {}", hint_text(hint)),
        _ => text,
    }
}

/// The card of an insert that would run but returns on an input that is not monitored, so it is
/// silent; the reason is its hover ([`crate::audio_devices::input_monitoring::silent_return`]).
pub const NOT_MONITORED: &str = "Not monitored";

/// What a device card says in place of the editor button.
pub fn state_text(state: &HardwareState, latency: Option<u32>, rate: u32) -> String {
    match state {
        HardwareState::Ready => latency.map_or_else(|| "Ready".to_string(), |f| format!("{:.1} ms", ms(f, rate))),
        HardwareState::Unmeasured => "Unmeasured".into(),
        HardwareState::NoInput => "No input".into(),
        HardwareState::MissingSend => "Missing send".into(),
        HardwareState::MissingReturn => "Missing return".into(),
        HardwareState::Disabled(why) => format!("Disabled: {why}"),
    }
}

/// "HW: Out 3-4 → In 3-4".
pub fn card_line(send: &str, ret: &str) -> String {
    format!("HW: {send} \u{2192} {ret}")
}

/// Why Measure is off, `None` when it can run.
pub fn measure_blocker(live: bool, duplex: bool, playing: bool) -> Option<&'static str> {
    if !live {
        Some("Measuring needs an open audio device.")
    } else if !duplex {
        Some("This device has no live input open: hardware inserts need a duplex device.")
    } else if playing {
        Some("Stop the transport to measure.")
    } else {
        None
    }
}

/// The picker as last drawn, for tests and `ui.inspect`.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PickerLayout {
    pub open: bool,
    pub track: Option<u64>,
    /// One entry per pair: label as shown, value `send|ret`.
    pub rows: Vec<MenuItem>,
}

impl StudioApp {
    /// Every hardware insert of the session as this machine and device see it.
    pub fn hardware_reports(&self) -> Vec<HardwareReport> {
        // The table as the plan reads it: with the rate the device runs at, which gives a figure
        // with term provenance its running term (#709).
        let mut io = self.engine.io_map().clone();
        io.device_rate = self.device_rate();
        let duplex = self.player.as_ref().is_some_and(|p| p.duplex());
        transit_mix::hardware_report(self.engine.session(), &io, io.outputs, io.inputs, duplex, self.engine.session().sample_rate.hz())
    }

    /// How the live input is aligned now (#709): `Valid` while the term is in force, `Invalid`
    /// after another speed until a stop at 1x, `None` without a paired input.
    pub(crate) fn input_alignment(&self) -> Alignment {
        #[cfg(test)]
        if let Some(alignment) = self.audio_devices.fake_alignment {
            return alignment;
        }
        self.player.as_ref().map(|p| p.input_alignment()).unwrap_or_default()
    }

    /// The device rate and input alignment the panels compare latency figures against.
    pub(crate) fn timing(&self) -> Timing {
        Timing { device_rate: self.device_rate(), alignment: self.input_alignment() }
    }

    /// The figure of a Ready report in use now: the term figure while the term is in force.
    pub(crate) fn shown_latency(&self, latency: Option<u32>, aligned: Option<u32>) -> Option<u32> {
        if self.input_alignment() == Alignment::Valid { aligned.or(latency) } else { latency }
    }

    /// The rate the open audio device runs at, `None` without one: what a measurement records and
    /// what its "measure again at this rate" hint compares against. The backend's live figure where
    /// it publishes one (a JACK server's rate change before the reopen), so a Measure that ends after
    /// such a change is refused.
    pub(crate) fn device_rate(&self) -> Option<u32> {
        #[cfg(test)]
        if let Some(rate) = self.audio_devices.fake_device_rate {
            return Some(rate);
        }
        #[cfg(test)]
        if self.audio_devices.fake_probe.is_some() || self.external_measure.fake.is_some() {
            return Some(self.engine.session().sample_rate.hz());
        }
        self.player.as_ref().filter(|p| !p.silent).map(|p| p.running_device_rate())
    }

    /// The hint of the figure the hardware insert sending on `send` and returning on `ret` uses
    /// (no figure: no hint): [`transit_model::measured_hint`].
    pub(crate) fn hardware_hint(&self, send: &str, ret: &str) -> Option<LatencyHint> {
        let rate = self.engine.session().sample_rate.hz();
        let timing = self.timing();
        self.engine
            .io_map()
            .hardware_figure(send, ret, rate)
            .and_then(|m| m.hint(timing.device_rate, transit_model::hint_alignment(timing.alignment, rate, timing.device_rate)))
    }

    /// Why Measure is off right now. An input that is not monitored brings nothing back to time.
    pub fn measure_blocker(&self) -> Option<String> {
        let live = self.player.as_ref().is_some_and(|p| !p.silent);
        let duplex = self.player.as_ref().is_some_and(|p| p.duplex());
        #[cfg(test)]
        if self.audio_devices.fake_probe.is_some() {
            return measure_blocker(true, true, false).map(Into::into).or_else(|| self.unheard_return());
        }
        let blocker = || measure_blocker(live, duplex, self.exclusive_blocked_by_playback()).map(Into::into);
        self.dead_refusal().or_else(blocker).or_else(|| self.unheard_return())
    }

    /// Put a hardware insert on `t`'s chain: after the last device, like any other.
    pub fn add_hardware_device(&mut self, t: TrackId, send: &str, ret: &str) -> Result<serde_json::Value, String> {
        let ins = self.engine.session().track(t).map(|tr| tr.mixer.inserts.clone()).unwrap_or_default();
        let next = ins.iter().rposition(Option::is_some).map_or(0, |i| i + 1);
        let mut params = json!({"track": t.0, "hardware": {"send": send, "return": ret}});
        if next < ins.len()
            && let Some(p) = params.as_object_mut()
        {
            p.insert("slot".into(), json!(next));
        }
        let before: Vec<u64> = ins.iter().flatten().map(|i| i.uid.get()).collect();
        let r = self.run("mix.insert", params);
        // The Devices row scrolls the new insert into view (ADR 0057 14.7).
        if r.is_ok()
            && let Some(uid) =
                self.engine.session().track(t).and_then(|tr| tr.mixer.inserts.iter().flatten().map(|i| i.uid.get()).find(|u| !before.contains(u)))
        {
            self.reveal_device(t, crate::devices_row::Reveal::Insert(uid));
        }
        r
    }
}

impl StudioApp {
    /// Make the hardware insert in `slot` of `t` again (switching a disabled one on when its path is free).
    pub fn add_hardware_device_at(&mut self, t: TrackId, slot: usize, send: &str, ret: &str) -> Result<serde_json::Value, String> {
        self.run("mix.insert", json!({"track": t.0, "slot": slot, "hardware": {"send": send, "return": ret}}))
    }
}

/// The picker window of the track `app.mixer.hw_picker` names. A pick runs one `mix.insert` with
/// `hardware`; the engine's refusal (a path in use) reaches the status line.
pub(crate) fn picker(app: &mut StudioApp, ctx: &egui::Context) {
    let mut layout = PickerLayout::default();
    if let Some(tid) = app.mixer.hw_picker {
        let io = app.engine.io_map().clone();
        let rate = app.engine.session().sample_rate.hz();
        let list = pairs(&io, rate);
        let mut open = true;
        let mut pick: Option<Pair> = None;
        layout.open = true;
        layout.track = Some(tid.0);
        crate::theme::modal_window(ctx, "Hardware Insert").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.set_width(300.0);
            ui.label(egui::RichText::new("Send the signal out one path and take it back on another.").color(TOKENS.text_dim).size(11.5));
            ui.add_space(SPACE);
            if list.is_empty() {
                ui.label("This device has no output and input paths to pair (Audio Devices \u{203a} I/O paths).");
            }
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for p in &list {
                    let label = match p.frames {
                        Some(f) => format!("{} \u{2192} {}   {}", p.send, p.ret, frames_text(f, rate)),
                        None => format!("{} \u{2192} {}   not measured", p.send, p.ret),
                    };
                    let b = ui.button(&label);
                    layout.rows.push(MenuItem::at(ui, label, format!("{}|{}", p.send, p.ret), b.rect));
                    if b.clicked() {
                        pick = Some(p.clone());
                    }
                }
            });
        });
        if let Some(p) = pick {
            let _ = app.add_hardware_device(tid, &p.send, &p.ret);
            app.mixer.hw_picker = None;
        } else if !open {
            app.mixer.hw_picker = None;
        }
    }
    app.mixer.hw_picker_layout = layout;
}
