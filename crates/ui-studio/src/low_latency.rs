use crate::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct State {
    pub revision: u64,
    pub published: u64,
    pub pending: bool,
    notice: Option<bool>,
    pub bypass: BTreeSet<u64>,
    /// The transport button's fill and glyph as last painted, and whether it was refused then.
    pub drawn: Option<(egui::Color32, egui::Color32, bool)>,
}

pub(crate) fn deserialize_limit<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    use serde::Deserialize;
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_f64().filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(0.0))
}

impl StudioApp {
    pub(crate) fn set_low_latency(&mut self, p: &Value) -> Result<Value, String> {
        let invalid = |why: &str| format!("options.low_latency: {why}");
        // Refused while a record operation is under way (ADR 0073 rule 3.7): the take's placement
        // is latched against the delay of the plan it started with, so the plan's latency must
        // not change under it. The limit is refused with the switch: it changes the same plan.
        if self.record_engaged() {
            self.status.set(REFUSED_RECORDING);
            return Err(REFUSED_RECORDING.into());
        }
        let limit = match p.get("limit_ms") {
            None => self.ui.low_latency_limit_ms,
            Some(v) => v.as_f64().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| invalid("limit_ms must be finite and nonnegative"))?,
        };
        let value = match p.get("value") {
            Some(v) => v.as_bool().ok_or_else(|| invalid("value must be a boolean"))?,
            None if p.get("limit_ms").is_some() => self.ui.low_latency,
            None => !self.ui.low_latency,
        };
        if value != self.ui.low_latency || limit != self.ui.low_latency_limit_ms {
            if value != self.ui.low_latency {
                self.low_latency.notice = Some(value);
            }
            self.ui.low_latency = value;
            self.ui.low_latency_limit_ms = limit;
            self.low_latency.revision = self.low_latency.revision.wrapping_add(1);
            self.low_latency.pending = self.player.is_some();
            self.save_audio_preferences();
            // Applied only when `sync_allowed()` holds (ADR 0062, ruling of 2026-12-11): while a
            // start, Locate, Record or record-off is tracked, a Stop is owed or a render runs, the
            // publication would supersede the plan that request awaits. The frame step's session
            // sync, gated the same way, publishes it once the request retires; until then the
            // control shows pending.
            if self.sync_allowed() {
                self.sync_player_session();
                self.poll_low_latency();
            }
        }
        Ok(json!({"value": self.ui.low_latency, "limit_ms": self.ui.low_latency_limit_ms}))
    }

    /// `options.monitor_armed {value?}`: Audio > Monitor Armed Tracks. A per-machine preference (saved
    /// in `ui.json`, never the session, never an undo step); without `value` it toggles. Answers `{value}`.
    pub(crate) fn set_monitor_armed(&mut self, p: &Value) -> Result<Value, String> {
        let value = match p.get("value") {
            None | Some(Value::Null) => !self.ui.monitor_armed,
            Some(v) => v.as_bool().ok_or("options.monitor_armed: value must be a boolean")?,
        };
        if value != self.ui.monitor_armed {
            self.ui.monitor_armed = value;
            // The callback reads it from the next block; the plan follows with the next publication.
            if let Some(player) = &self.player {
                let _ = player.set_monitor_armed(value);
            }
            self.save_audio_preferences();
            // Like Low Latency, only when `sync_allowed()` holds (ADR 0062, ruling of 2026-12-11):
            // the sync would publish a waiting Low Latency change or a pending edit and supersede
            // the plan a pending request awaits. The setting itself is already on the Player.
            if self.sync_allowed() {
                self.sync_player_session();
            }
        }
        Ok(json!({"value": self.ui.monitor_armed}))
    }

    pub(crate) fn poll_low_latency(&mut self) {
        let Some(p) = &self.player else {
            self.engine.path_latency = Default::default();
            self.low_latency.bypass.clear();
            self.low_latency.pending = false;
            if let Some(on) = self.low_latency.notice.take() {
                self.status.set(notice(on, 0, 0.0));
            }
            return;
        };
        if self.engine.path_latency.device_generation != p.audio_device_generation() {
            self.engine.path_latency = Default::default();
            self.low_latency.bypass.clear();
        }
        if let Some(report) = p.path_latency_status() {
            let s = report.status;
            self.engine.path_latency = transit_engine::path_latency::PathLatency {
                device_generation: report.device_generation.0,
                plan_generation: report.generation.get(),
                sample_rate: report.sample_rate,
                low_latency: s.low_latency,
                aligned: s.aligned,
                engine: s.engine_latency,
                master: s.master_latency,
                device_seconds: p.output_latency.map(|d| d.as_secs_f64()),
            };
            self.low_latency.bypass = p.low_latency_bypasses();
            if self.low_latency.published == self.low_latency.revision
                && matches!(p.latest_plan_state(), Some(transit_playback::player::RequestState::Finished(transit_playback::player::SessionOutcome::Applied { generation })) if generation == report.generation)
                && s.low_latency == self.ui.low_latency
            {
                self.low_latency.pending = false;
                if let Some(on) = self.low_latency.notice.take() {
                    self.status.set(notice(on, self.low_latency.bypass.len(), f64::from(s.saved_latency) * 1000.0 / f64::from(report.sample_rate)));
                }
            }
        }
    }

    pub(crate) fn mode_bypassed(&self, uid: u64) -> bool {
        self.low_latency.bypass.contains(&uid)
    }

    pub(crate) fn mode_bypass_tip(&self, uid: u64) -> Option<&'static str> {
        self.mode_bypassed(uid).then_some("bypassed by Low Latency")
    }

    /// The tooltip's first line: the control's name, with "(pending)" while the request waits.
    pub(crate) fn low_latency_title(&self) -> &'static str {
        if self.low_latency.pending { LABEL_PENDING } else { LABEL }
    }

    pub(crate) fn low_latency_button(&mut self, ui: &mut egui::Ui) {
        use crate::icons::{self, Icon};
        // An icon button the size of its neighbors, so it is the same width in every
        // state and never moves what sits to its right (#417).
        // While a take records the switch is refused (ADR 0073 rule 3.7): the button is drawn
        // disabled (its look at egui's disabled alpha, the disabled-with-reason pattern), takes no
        // click and says why in its hover.
        let refused = self.record_engaged();
        let sense = if refused { egui::Sense::hover() } else { egui::Sense::click() };
        let (r, b) = ui.allocate_exact_size(crate::transport::BUTTON_SIZE, sense);
        let (fill, glyph) = look(self.ui.low_latency, self.low_latency.pending, b.hovered() && !refused);
        let (fill, glyph) = if refused { disabled(fill, glyph) } else { (fill, glyph) };
        self.low_latency.drawn = Some((fill, glyph, refused));
        ui.painter().rect_filled(r, crate::theme::RADIUS, fill);
        icons::paint_in(ui.painter(), r, Icon::Zap, glyph);
        self.arrange.layout.transport.insert("low_latency".into(), [r.min.x, r.min.y, r.max.x, r.max.y]);
        self.arrange.layout.transport_icons.insert("low_latency".into(), Icon::Zap.name().into());
        crate::help::hover(ui, &b, crate::help::Id::TransportLowLatency);
        let tip = format!(
            "{}{}
{}
Shared/Main path, including device output latency",
            self.low_latency_title(),
            if refused { format!("\n{REFUSED_RECORDING}") } else { String::new() },
            self.engine.path_latency.text()
        );
        if b.on_hover_text(tip).clicked() && !refused {
            let _ = self.run("options.low_latency", json!({}));
        }
    }

    pub(crate) fn low_latency_limit(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Low Latency limit");
            let mut limit = self.ui.low_latency_limit_ms;
            // Refused with the switch while a take records (ADR 0073 rule 3.7).
            let refused = self.record_engaged();
            let b = crate::chrome::field(ui, |ui| {
                ui.add_enabled(!refused, egui::DragValue::new(&mut limit).range(0.0..=f64::MAX).speed(0.1).suffix(" ms"))
            });
            crate::help::hover(ui, &b, crate::help::Id::AudioDevicesLowLatencyLimit);
            let b = b.on_disabled_hover_text(REFUSED_RECORDING);
            if b.changed() {
                let _ = self.run("options.low_latency", json!({"limit_ms": limit}));
            }
        });
        let b = ui.label(self.engine.path_latency.text());
        crate::help::hover(ui, &b, crate::help::Id::DiagnosticsPathLatency);
    }
}

const LABEL: &str = "Low Latency";
const LABEL_PENDING: &str = "Low Latency (pending)";

/// The refusal while a take records (ADR 0073 rule 3.7), the command's error, the status line and
/// the controls' disabled hover alike.
pub(crate) const REFUSED_RECORDING: &str = "Low Latency can't change during a take.";

/// The button's fill and glyph. Off: the standard transport button with a `text` glyph. On: the
/// metronome's lit look, `signal` glyph on a 35 percent `signal` fill. Pending: the lit look "half lit"
/// (`tokens::alpha::VOICE_RELEASING`, 45 percent, as a voice light whose release fades): in progress, not unavailable.
pub(crate) fn look(on: bool, pending: bool, hovered: bool) -> (egui::Color32, egui::Color32) {
    use crate::theme::TOKENS;
    use crate::tokens::alpha::VOICE_RELEASING as HALF_LIT;
    if pending {
        (TOKENS.signal.gamma_multiply(0.35 * HALF_LIT), TOKENS.signal.gamma_multiply(HALF_LIT))
    } else if on {
        (TOKENS.signal.gamma_multiply(0.35), TOKENS.signal)
    } else {
        (if hovered { TOKENS.button_hover } else { TOKENS.button }, TOKENS.text)
    }
}

/// A look at the disabled alpha egui dims a disabled widget by (`theme::DISABLED_ALPHA`).
pub(crate) fn disabled(fill: egui::Color32, glyph: egui::Color32) -> (egui::Color32, egui::Color32) {
    (fill.gamma_multiply(crate::theme::DISABLED_ALPHA), glyph.gamma_multiply(crate::theme::DISABLED_ALPHA))
}

fn notice(on: bool, count: usize, saved: f64) -> String {
    if on { format!("Low Latency on: {count} inserts bypassed, {saved:.1} ms saved") } else { "Low Latency off".into() }
}

#[cfg(test)]
mod tests;
