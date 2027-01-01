//! The transport bar: Return to Zero, Stop, Play, Record, Cycle; the position in bars|beats and
//! min:sec; the tempo and meter; the main meter. Icons are Lucide SVGs ([`crate::icons`]).
//!
//! Stop returns to the existing cursor (normally the play-start position); Stop again while
//! stopped, or a double-click, returns to zero. Space remains Play/Stop, without this second-stop action.

use crate::StudioApp;
use crate::help::Id;
use crate::icons::{self, Icon};
use crate::theme::{TOKENS, TRANSPORT_H};
use egui::{Align2, Color32, Rect, Sense, Ui, pos2, vec2};
use serde_json::json;
use transit_time::Samples;

/// The size of every transport button.
pub(crate) const BUTTON_SIZE: egui::Vec2 = vec2(34.0, 28.0);

/// A transport button, including its click count.
fn button(app: &mut StudioApp, ui: &mut Ui, name: &str, which: Icon, on: bool, on_color: Color32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(BUTTON_SIZE, Sense::click());
    let p = ui.painter();
    if name == "cycle" {
        // Cycle is a role toggle (#326): filled in the loop hue with an `ink.dark` glyph when on;
        // off, the toggle's off look (`surface.raised`, 1 px `line`, `text.muted` glyph).
        let look = cycle_look(on, resp.hovered());
        p.rect_filled(r, crate::tokens::toggle::RADIUS, look.fill);
        p.rect_stroke(r, crate::tokens::toggle::RADIUS, egui::Stroke::new(1.0, look.border), egui::StrokeKind::Inside);
        icons::paint_in(p, r, which, look.glyph);
        app.arrange.layout.cycle_look = look;
    } else {
        let bg = if on {
            on_color.gamma_multiply(0.35)
        } else if resp.hovered() {
            TOKENS.button_hover
        } else {
            TOKENS.button
        };
        p.rect_filled(r, crate::theme::RADIUS, bg);
        icons::paint_in(p, r, which, if on { on_color } else { TOKENS.text });
    }
    app.arrange.layout.transport.insert(name.to_string(), [r.min.x, r.min.y, r.max.x, r.max.y]);
    app.arrange.layout.transport_icons.insert(name.to_string(), which.name().to_string());
    let tooltip = if name == "stop" { "Stop: back to start position; again: to the beginning" } else { name };
    let id = match name {
        "rtz" => Some(Id::TransportRtz),
        "stop" => Some(Id::TransportStop),
        "play" => Some(Id::TransportPlay),
        "record" => Some(Id::TransportRecord),
        "cycle" => Some(Id::TransportCycle),
        _ => None,
    };
    if let Some(id) = id {
        crate::help::hover(ui, &resp, id);
    }
    if let Some(target) = transit_model::TransportControl::ALL.into_iter().find(|t| t.key() == name) {
        let control = transit_model::Control::Transport(target);
        let checks = app.learn_checks(transit_model::TrackId(0), &control);
        crate::chrome::context_menu(&resp, checks).show(|ui| app.midi_learn_menu(ui, transit_model::TrackId(0), control));
    }
    resp.on_hover_text(tooltip)
}

/// How the Cycle button is painted.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CycleLook {
    pub fill: Color32,
    pub border: Color32,
    pub glyph: Color32,
}

/// The Cycle button's look: on, the loop hue with an `ink.dark` glyph (a role toggle, like solo or
/// arm); off, a toggle's off look, `button.hover` under the pointer.
pub fn cycle_look(on: bool, hovered: bool) -> CycleLook {
    let t = &TOKENS;
    if on {
        CycleLook { fill: t.loop_region, border: t.loop_region, glyph: t.ink_dark }
    } else {
        CycleLook { fill: if hovered { t.button_hover } else { t.surface_raised }, border: t.line, glyph: t.text_muted }
    }
}

impl StudioApp {
    /// Whether a Play request is waiting for the player to admit it: a start group is pending
    /// (StartPending), or, during a pass, a Play-family start of the current group is still
    /// tracked (a Play pending when Record was admitted, record section 4, "Play A, then
    /// Record"). A Record start is never a pending Play (B6).
    pub fn play_pending(&self) -> bool {
        use crate::host::lifecycle::TransportPhase;
        match self.lifecycle.phase {
            TransportPhase::StartPending => true,
            // Clock follow (slice 4): a join or Waiting for external start.
            TransportPhase::Stopped => self.follow_wait().is_some(),
            TransportPhase::RecordPending { .. }
            | TransportPhase::CountIn { .. }
            | TransportPhase::WaitingForClock { .. }
            | TransportPhase::Recording { .. } => self.lifecycle.requests.group().members > 0,
            _ => false,
        }
    }

    /// A Record start from stopped whose fact is still tracked (its receipt outstanding), whatever
    /// stage the pass has reached. It is not a pending Play (B6: no pulse, no "Play pending"), but
    /// the Play button ignores a click meanwhile and a stuck plug-in still gives Play its reason,
    /// as before (record section 12, S2f's activation).
    pub(crate) fn stopped_record_outstanding(&self) -> bool {
        use crate::host::lifecycle::TransportPhase;
        matches!(
            self.lifecycle.phase,
            TransportPhase::RecordPending { .. }
                | TransportPhase::CountIn { .. }
                | TransportPhase::WaitingForClock { .. }
                | TransportPhase::Recording { .. }
        ) && self.admission.record_from_stopped
            && self.lifecycle.requests.tracked().record
    }

    /// Whether the Play button ignores a click: a Play request is pending, or a stopped Record's
    /// receipt is outstanding.
    pub fn play_click_ignored(&self) -> bool {
        self.play_pending() || self.stopped_record_outstanding()
    }

    /// Whether any plug-in instance is still being made (ADR 0018); its slot reads "Loading...".
    pub fn plugins_loading(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.any_loading())
    }

    /// The plug-in a wait is really on, when its load is off the normal path: a slot that is
    /// stuck ("Not responding", only while a Play request or a stopped Record's receipt is
    /// pending, since the session otherwise plays on without it), a slot queued behind another
    /// plug-in's call that is not responding (that plug-in is named, review N3 of G.3), or one slow
    /// past the display budget. Stuck wins over waiting behind, which wins over slow.
    fn load_trouble(&mut self) -> Option<LoadTrouble> {
        let player = self.player.as_ref()?;
        let stuck = player.stuck_slots().into_iter().next();
        let mut slow = None;
        let mut behind = false;
        for t in &self.engine.session().tracks {
            let slots = t.instrument.as_ref().map(|i| (transit_mix::INSTRUMENT_SLOT, i)).into_iter();
            let slots = slots.chain(t.mixer.inserts.iter().enumerate().filter_map(|(s, i)| Some((s, i.as_ref()?))));
            for (slot, ins) in slots {
                match player.slot_load(t.id, slot) {
                    Some(transit_playback::SlotLoad::Slow { .. }) => {
                        slow.get_or_insert((ins.plugin.clone(), slot == transit_mix::INSTRUMENT_SLOT));
                    }
                    Some(transit_playback::SlotLoad::Behind { .. }) => behind = true,
                    _ => {}
                }
            }
        }
        if let Some((_, slot, id)) = stuck.filter(|_| self.play_click_ignored()) {
            Some(LoadTrouble::NotResponding(self.plugin_name(&id, slot == transit_mix::INSTRUMENT_SLOT)))
        } else if behind {
            Some(LoadTrouble::Behind(self.stuck_plugin().unwrap_or_else(|| "a plug-in".to_string())))
        } else {
            slow.map(|(id, instrument)| LoadTrouble::Slow(self.plugin_name(&id, instrument)))
        }
    }

    /// Why Play is muted and whether it pulses, or `None` when it is ready. A pending request wins
    /// over loading. The pulse reads as "about to start", so it stops (a steady muted button) while
    /// the wait is on a plug-in that is slow to load, not responding, or held behind one that is
    /// not responding; the reason names it. A stopped Record's outstanding receipt keeps those
    /// plug-in reasons (B6, "the plug-in loading override stays") but is not itself a wait: alone,
    /// it shows no "Play pending" and no pulse.
    pub fn transport_wait(&mut self) -> Option<(String, bool)> {
        let pending = self.play_pending();
        let loading = self.plugins_loading() && !self.is_playing();
        if !pending && !loading && !self.stopped_record_outstanding() {
            return None;
        }
        Some(match self.load_trouble() {
            Some(LoadTrouble::NotResponding(name)) => (format!("{name} not responding: it loads when the plug-in host returns"), false),
            Some(LoadTrouble::Behind(stuck)) => (format!("Waiting: {stuck} is not responding; plug-ins load when it returns"), false),
            Some(LoadTrouble::Slow(name)) => (format!("Waiting for {name} to load (slow)"), false),
            None if pending => ("Play pending".to_string(), true),
            None if loading => ("Waiting for plug-ins to load".to_string(), true),
            None => return None,
        })
    }
}

/// What holds a load off its normal path (the Play button's reason, [`StudioApp::transport_wait`]).
enum LoadTrouble {
    /// A slot whose creation is not responding (its plug-in).
    NotResponding(String),
    /// Slots queued behind another plug-in's call that is not responding (that plug-in).
    Behind(String),
    /// A slot slow past the display budget (its plug-in).
    Slow(String),
}

/// The Play button while waiting: dim icon, a gentle pulse (steady when the wait is a slow or stuck
/// plug-in), and the reason as the tooltip.
fn play_button(app: &mut StudioApp, ui: &mut Ui, on: bool) -> egui::Response {
    let Some((reason, pulsing)) = app.transport_wait() else {
        return button(app, ui, "play", Icon::Play, on, TOKENS.accent);
    };
    let (r, resp) = ui.allocate_exact_size(BUTTON_SIZE, Sense::click());
    let t = ui.input(|i| i.time) as f32;
    let pulse = if pulsing { 0.5 + 0.5 * (t * std::f32::consts::TAU / 1.6).sin() } else { 0.0 };
    let p = ui.painter();
    p.rect_filled(r, crate::theme::RADIUS, TOKENS.button);
    icons::paint_in(p, r, Icon::Play, TOKENS.text_dim.gamma_multiply(0.45 + 0.45 * pulse));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(if pulsing { 50 } else { 250 }));
    app.arrange.layout.transport.insert("play".to_string(), [r.min.x, r.min.y, r.max.x, r.max.y]);
    app.arrange.layout.transport_icons.insert("play".to_string(), Icon::Play.name().to_string());
    crate::help::hover(ui, &resp, Id::TransportPlay);
    resp.on_hover_text(reason)
}

/// `1. 1. 1. 000` (bar, beat, sixteenth, tick within the sixteenth). Bars before bar 1 count
/// down, `0.` then `-1.` (ADR 0052 decision 1.4).
pub fn bars_beats(app: &StudioApp, at: Samples) -> String {
    let s = app.engine.session();
    let bb = s.tempo.bar_beat_at(at, s.sample_rate);
    let sixteenth = transit_time::TICKS_PER_QUARTER / 4;
    format!("{:>3}. {}. {}. {:03}", bb.bar, bb.beat, bb.tick / sixteenth + 1, bb.tick % sixteenth)
}

/// `0:00.000`; before bar 1 signed, `-0:02.000`, as `transit_time::format_position` writes it.
pub fn min_sec(app: &StudioApp, at: Samples) -> String {
    let secs = at.unsigned_abs() as f64 / app.engine.session().sample_rate.as_f64().max(1.0);
    let m = (secs / 60.0).floor();
    format!("{}{}:{:06.3}", if at < 0 { "-" } else { "" }, m as i64, secs - m * 60.0)
}

pub fn bar(app: &mut StudioApp, ui: &mut Ui) {
    egui::Panel::top("transport")
        .exact_size(TRANSPORT_H)
        .frame(egui::Frame::NONE.fill(TOKENS.panel_raised).inner_margin(egui::Margin::symmetric(crate::theme::SPACE as i8, 6)))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = crate::theme::SPACE / 2.0;
                let playing = app.is_playing();
                let recording = app.record_lit();
                let cycle = app.engine.session().edit.loop_playback;
                if button(app, ui, "rtz", Icon::Rewind, false, TOKENS.accent).clicked() {
                    let _ = app.run("transport.rtz", json!({}));
                }
                let stop = button(app, ui, "stop", Icon::Stop, false, TOKENS.accent);
                if stop.clicked() {
                    let _ = app.run("transport.stop", json!({}));
                    // Also works when both clicks arrive in one frame: the first Stop finishes
                    // any take before the second Stop requests Return to Zero.
                    if stop.double_clicked() && (playing || recording) {
                        let _ = app.run("transport.stop", json!({}));
                    }
                }
                // A click while a play request is pending does nothing extra; Stop cancels it.
                // So does one while a Record from stopped waits for its receipt (B6 changes only
                // the display).
                if play_button(app, ui, playing && !recording).clicked() && !app.play_click_ignored() {
                    let _ = app.run("transport.play", json!({}));
                }
                // A record count-in pulses the button on each beat instead of lighting it.
                let counting = app.count_in_label();
                let pulse = counting.is_some() && app.beat_phase().is_some_and(|(phase, _)| phase < 0.5);
                if button(app, ui, "record", Icon::Record, (recording && counting.is_none()) || pulse, TOKENS.record).clicked() {
                    let _ = app.run("transport.record", json!({}));
                }
                recording_ended_warning(app, ui);
                if button(app, ui, "cycle", Icon::Loop, cycle, TOKENS.loop_region).clicked() {
                    let _ = app.run("options.loop_playback", json!({"value": !cycle}));
                }
                crate::metronome::button(app, ui);
                app.low_latency_button(ui);
                ui.add_space(2.0 * crate::theme::SPACE);
                // Bars-Beats at the heard tick, Min:Secs under the heard record's own map (ADR 0072
                // rule 2.13).
                let at = app.heard_position();
                match &counting {
                    Some(label) => readout(ui, &format!("Count-in {label}"), 128.0, TOKENS.record, Id::TransportPosition),
                    None => readout(ui, &bars_beats(app, at), 128.0, TOKENS.text, Id::TransportPosition),
                }
                readout(ui, &min_sec(app, app.heard_time()), 92.0, TOKENS.text_dim, Id::TransportTime);
                ui.add_space(2.0 * crate::theme::SPACE);
                crate::tempo_edit::tempo_field(app, ui);
                crate::tempo_edit::meter_field(app, ui);
                // EXT (ADR 0043 amendment 2026-12-07 (2), item 6): only while an input requests a
                // sync source.
                app.arrange.layout.transport.remove("ext");
                app.midi_sync.ext_drawn = crate::midi_sync::ext::button(app, ui);
                ui.add_space(2.0 * crate::theme::SPACE);
                main_meter(app, ui);
                crate::load_readout::readout(app, ui);
                if let Some(hint) = app.record_hint() {
                    ui.add_space(crate::theme::SPACE);
                    ui.label(egui::RichText::new(hint).color(TOKENS.record));
                }
                // Input activity LED (#91), at the right edge; a click opens the MIDI Monitor.
                // The sync waiting chip sits left of it, shown only while an output waits to start.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    crate::midi_monitor::led(app, ui);
                    crate::midi_sync::wait_chip::chip(app, ui);
                    // The search box takes what is left between the readout and these (#972).
                    crate::search::show(app, ui);
                });
            });
        });
}

/// Beside Record, while the status line keeps why the last recording ended by itself: the warning glyph, with
/// that sentence on hover.
fn recording_ended_warning(app: &mut StudioApp, ui: &mut Ui) {
    app.arrange.layout.transport.remove("record_warning");
    let Some(text) = app.status.until_used().map(str::to_string) else { return };
    let (r, resp) = ui.allocate_exact_size(vec2(16.0, BUTTON_SIZE.y), Sense::hover());
    icons::paint(ui.painter(), r.center(), Icon::Warning, 12.0, TOKENS.text);
    app.arrange.layout.transport.insert("record_warning".to_string(), [r.min.x, r.min.y, r.max.x, r.max.y]);
    crate::help::hover(ui, &resp, Id::TransportRecord);
    resp.on_hover_text(text);
}

fn readout(ui: &mut Ui, text: &str, w: f32, color: Color32, help: Id) {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
    crate::help::hover(ui, &resp, help);
    ui.painter().rect_filled(r, crate::theme::RADIUS, TOKENS.bg);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, text, crate::theme::mono(ui.ctx(), 13.0), color);
}

fn main_meter(app: &mut StudioApp, ui: &mut Ui) {
    let (r, resp) = ui.allocate_exact_size(vec2(120.0, 16.0), Sense::click());
    crate::help::hover(ui, &resp, Id::TransportMainMeter);
    if resp.on_hover_text("Click to clear the clip latch and the peak hold, Ctrl-click for every meter").clicked() {
        if ui.input(|i| i.modifiers.command || i.modifiers.ctrl) {
            app.reset_meters(None);
        } else {
            app.reset_main_meter();
        }
    }
    let p = ui.painter();
    p.rect_filled(r, crate::theme::RADIUS_SM, TOKENS.bg);
    for (i, lvl) in app.main_meter.level.iter().enumerate() {
        let h = (r.height() - 3.0) / 2.0;
        let y = r.min.y + 1.0 + i as f32 * (h + 1.0);
        let db = if *lvl > 0.0 { 20.0 * lvl.log10() } else { -90.0 };
        let k = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        let bar = Rect::from_min_size(pos2(r.min.x + 1.0, y), vec2((r.width() - 2.0) * k, h));
        p.rect_filled(bar, 0.0, TOKENS.monitor);
    }
    // A clip latch is a small red cap at the right end of the bar, not a red bar.
    if app.main_meter.clip {
        p.rect_filled(Rect::from_min_max(pos2(r.max.x - crate::mixer::CLIP_CAP, r.min.y), r.max), 0.0, TOKENS.record);
    }
}
