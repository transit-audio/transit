//! MIDI transport buttons: all decoding and command dispatch runs on UI/control.

use crate::StudioApp;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use transit_model::{Control, SourceKind, TransportControl, TransportPrefs};
use transit_playback::ButtonEvent;
use transit_time::Timecode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Play,
    Continue,
    Stop,
    FastForward,
    Rewind,
    Strobe,
    Exit,
    Pause,
    Locate(i64),
    Record,
    Cycle,
    ReturnToZero,
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Continue => "Continue",
            Self::Stop => "Stop",
            Self::FastForward => "Fast Forward",
            Self::Rewind => "Rewind",
            Self::Strobe | Self::Record => "Record",
            Self::Exit => "Record Exit",
            Self::Pause => "Pause",
            Self::Locate(_) => "Locate",
            Self::Cycle => "Cycle",
            Self::ReturnToZero => "Return to Zero",
        }
    }
}

impl From<TransportControl> for Action {
    fn from(t: TransportControl) -> Self {
        match t {
            TransportControl::Play => Self::Play,
            TransportControl::Stop => Self::Stop,
            TransportControl::Record => Self::Record,
            TransportControl::Cycle => Self::Cycle,
            TransportControl::ReturnToZero => Self::ReturnToZero,
            TransportControl::Pause => Self::Pause,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub record_pass_pushes: Option<u64>,
    /// The simulated transport's take-safe locate (a fixture recording without a Player): the
    /// pass resumes here at the next step.
    pub sim_resume: Option<i64>,
    pub waiting: Vec<ButtonEvent>,
    recovering: bool,
    pub dispatching: bool,
    /// What is dispatched is a device's own transport message (MIDI Start, Stop, MMC), not a button
    /// the musician taught the application.
    pub from_device: bool,
    emitted: BTreeMap<String, u64>,
    held: BTreeSet<(u64, String, u8, u8, u8)>,
    prefs: transit_model::TransportProfiles,
    player_generation: u32,
}

impl State {
    fn line(&mut self, device: &str, stamp: u64, text: String) -> Option<String> {
        if self.emitted.get(device).is_some_and(|last| stamp.saturating_sub(*last) < 1_000_000_000) {
            return None;
        }
        self.emitted.insert(device.into(), stamp);
        Some(text)
    }

    fn learned(&mut self, event: &ButtonEvent, prefs: &TransportPrefs) -> Option<Action> {
        let bytes = event.raw.message();
        let [status, number, value] = *bytes else { return None };
        let kind = match status & 0xf0 {
            0x80 | 0x90 => SourceKind::Note,
            0xb0 => SourceKind::Cc,
            _ => return None,
        };
        let mapping = prefs.mappings.iter().find(|m| {
            m.source.port == event.device && m.source.kind == kind && m.source.number == number && m.source.channel.is_none_or(|c| c == status & 15)
        })?;
        let Control::Transport(target) = mapping.target.control else { return None };
        let key = (event.generation, event.device.clone(), status & 15, u8::from(kind == SourceKind::Cc), number);
        let high = if kind == SourceKind::Cc { value >= 64 } else { status & 0xf0 == 0x90 && value > 0 };
        if high {
            self.held.insert(key).then_some(target.into())
        } else {
            self.held.remove(&key);
            None
        }
    }
}

/// Complete length and seven-bit validation happens before reading command fields.
pub(crate) fn decode(bytes: &[u8], id: u8, session: &transit_model::Session) -> Option<Action> {
    match bytes {
        [0xfa] => return Some(Action::Play),
        [0xfb] => return Some(Action::Continue),
        [0xfc] => return Some(Action::Stop),
        [0xf2, lo, hi] if *lo < 128 && *hi < 128 => {
            let ticks = 240 * (i64::from(*lo) + 128 * i64::from(*hi));
            return Some(Action::Locate(session.tempo.tick_to_samples(ticks, session.sample_rate)));
        }
        _ => {}
    }
    if !matches!(bytes.len(), 6 | 13)
        || bytes.first() != Some(&0xf0)
        || bytes.last() != Some(&0xf7)
        || bytes[1..bytes.len() - 1].iter().any(|b| *b >= 128)
        || bytes[1] != 0x7f
        || (bytes[2] != 0x7f && (id > 126 || bytes[2] != id))
        || bytes[3] != 6
    {
        return None;
    }
    if bytes.len() == 6 {
        return match bytes[4] {
            1 => Some(Action::Stop),
            2 | 3 => Some(Action::Play),
            4 => Some(Action::FastForward),
            5 => Some(Action::Rewind),
            6 => Some(Action::Strobe),
            7 => Some(Action::Exit),
            9 => Some(Action::Pause),
            _ => None,
        };
    }
    if bytes[4..7] != [0x44, 6, 1] || bytes[11] > 99 {
        return None;
    }
    let tc = Timecode {
        negative: false,
        hours: i64::from(bytes[7] & 31),
        minutes: i64::from(bytes[8]),
        seconds: i64::from(bytes[9]),
        frames: i64::from(bytes[10]),
    };
    let rate = session.frame_rate;
    if tc.hours > 23
        || tc.minutes > 59
        || tc.seconds > 59
        || tc.frames >= rate.nominal()
        || (rate.is_drop() && tc.minutes % 10 != 0 && tc.seconds == 0 && tc.frames < if rate.nominal() >= 60 { 4 } else { 2 })
    {
        return None;
    }
    Some(Action::Locate(tc.to_samples(rate, session.sample_rate).saturating_sub(session.timecode_start).max(0)))
}

/// A transport message as a device sends it: the system real-time Start, Continue and Stop, Song
/// Position (complete or malformed) and MMC. Learned notes and controllers are not: they are the
/// musician's own controls.
fn is_transport_message(bytes: &[u8]) -> bool {
    !matches!(crate::host::lifecycle::decode(bytes), crate::host::lifecycle::Decoded::Other) || bytes.first() == Some(&0xf0)
}

impl StudioApp {
    /// Clock follow (ADR 0043's three authority domains as the maintainer ruled them
    /// on 2026-12-16): while a source is followed (`followed`: [`Self::followed_source`] is some)
    /// under Transport and Clock, the MASTER owns transport. No MIDI input's transport message
    /// reaches the host lifecycle as a transport button: not the followed source's (its Start,
    /// Continue and Stop act in the audio callback from the received unit) and not any other
    /// input's (a follower connected over USB echoes the master's Start, Stop and Continue, and
    /// such an echo must never start or stop transit: rig run 6). Transit's own controls still
    /// act: its Stop stops; its Play and Locate do nothing while following. When following ends
    /// the buttons path is as before.
    pub(crate) fn master_owns_transport(&self, followed: bool) -> bool {
        followed && self.following_clock()
    }

    /// V5: the offers cancelled, held and deferred work cleared, `recovering`, and the Stop the
    /// row requires; the message says "stopping" while that Stop is submitted or owed (record
    /// section 10).
    fn midi_transport_loss(&mut self) {
        // While the followed master owns transport the button lane drives nothing, so its loss
        // cannot have lost a transport instruction: the offers are cancelled and nothing stops (no
        // V5 Stop: rig run 6, 2026-12-16).
        if self.master_owns_transport(self.followed_source().is_some()) {
            log::warn!("clock follow: MIDI transport messages lost while following; offers cancelled, transit keeps following");
            self.cancel_midi_offers();
            return;
        }
        if self.player.is_some() {
            let outer = std::mem::replace(&mut self.admission.active, true);
            self.lifecycle_admit(crate::host::lifecycle::Event::MidiTransportLost, None);
            self.admission.active = outer;
        }
        self.cancel_midi_offers();
        self.set_midi_recovering();
        self.status.set(self.midi_transport_lost_text());
    }

    /// V5's offers cancelled: the Player's published buttons and the ones waiting here.
    pub(crate) fn cancel_midi_offers(&mut self) {
        if let Some(player) = &self.player {
            player.cancel_midi_buttons();
        }
        self.midi_transport.held.clear();
        self.midi_transport.waiting.clear();
    }

    /// V5: MIDI transport recovery until the Stop is acknowledged and nothing is left.
    pub(crate) fn set_midi_recovering(&mut self) {
        self.midi_transport.recovering = true;
    }

    pub(crate) fn midi_transport_feed(&mut self) {
        if self.player.is_none() {
            return;
        }
        // What the runtime published, read once: the effective source (a new source generation
        // first when it changed), the served outputs, and the faults to announce.
        let world = self.sync_world();
        self.push_sync_source(&world);
        let served = self.served_sync_outputs(&world);
        let absent = self.absent_sync_outputs(&world).unwrap_or_default();
        let view = self.sync_view(&world);
        self.announce_sync_faults(&view);
        let Some(player) = &self.player else { return };
        let generation = player.midi_map_generation();
        if generation != self.midi_transport.player_generation || self.midi_transport.prefs != self.ui.midi_transport {
            self.midi_transport.held.clear();
            self.midi_transport.waiting.clear();
            self.midi_transport.player_generation = generation;
            self.midi_transport.prefs = self.ui.midi_transport.clone();
        }
        // The served sync outputs go to the hosted transport sender; their same-device inputs are
        // suppressed only through its acknowledged guard update, never from here (ADR 0043 section
        // 5). Unknown connected ports (the MIDI side busy) leave the last configuration as it is.
        player.configure_midi_buttons(self.ui.midi_transport.clone());
        if let Some(served) = served {
            player.configure_midi_sync(served, absent);
        }
        // A replacement Player's sender starts with the current fence too.
        player.fence_midi_sync(self.admission.reset_generation);
        if let Some(locate) = self.stopped_sync_locate_unless(|generation, revision| player.midi_sync_stopped_taken(generation, revision)) {
            player.stopped_midi_sync(locate);
        }
        // Idle clock's tempo: the session tempo at the published stopped position (where Continue
        // resumes); the output worker latches a change at its next idle tick.
        player.idle_tempo_midi_sync(self.sync_idle_tempo());
        // The controller chase's restoration estimate (ADR 0071 C2): each output's wire, the rest
        // DIN; the Player sends only a changed list.
        let rates = self.ui.midi_sync.wire_rates().into_iter().map(|(port, wire)| (port, wire_rate(wire))).collect();
        player.configure_midi_wire_rates(rates);
        let (lost, events) = player.take_midi_buttons();
        #[cfg(test)]
        let events = [events, std::mem::take(&mut self.test_midi_buttons)].concat();
        player.retain_midi_buttons(&mut self.midi_transport.waiting);
        if lost {
            self.midi_transport_loss();
            return;
        }
        self.dispatch_midi_buttons(events);
    }

    pub(crate) fn dispatch_midi_buttons(&mut self, events: Vec<ButtonEvent>) {
        if self.midi_transport.recovering {
            // Discard every offer up to Stop acknowledgment, including delayed publication.
            if let Some(player) = &self.player {
                player.cancel_midi_buttons();
            }
            self.midi_transport.waiting.clear();
            if self.exclusive_ok_after_recovery() {
                self.midi_transport.recovering = false;
            }
            return;
        }
        let mut ordered = std::mem::take(&mut self.midi_transport.waiting);
        ordered.extend(events);
        if ordered.len() > transit_playback::TRANSPORT_CAPACITY {
            self.midi_transport_loss();
            return;
        }
        let mut previous: BTreeMap<(String, u64), (Action, bool)> = BTreeMap::new();
        let mut running = self.running_for_buttons();
        let mut recording = self.record_engaged_for_buttons();
        // The followed sync source (ADR 0043 section 2, installment 1f), read once for the batch.
        let followed = self.followed_source();
        let paths: Vec<crate::midi_sync::source_input::Path> = ordered.iter().map(|e| self.source_path(e, followed.as_ref())).collect();
        let skip = coalesced_with_source(&ordered, &paths, self);
        let owns = self.master_owns_transport(followed.is_some());
        let mut queued = false;
        // A followed Stop's ingress cutoff was taken in this batch: the button messages after it
        // in the batch were taken before that cutoff, so each is judged by it again.
        let mut cut = false;
        for (i, event) in ordered.into_iter().enumerate() {
            use crate::midi_sync::source_input::Path;
            match paths[i] {
                Path::Discard => continue,
                // Exactly once through admission, never queued behind a pending Stop (its own
                // StopPending cells apply).
                Path::Source(message) => {
                    cut |= message == crate::host::lifecycle::SourceMessage::Stop;
                    let generation = followed.as_ref().map_or(0, |(s, _)| s.source_generation);
                    let kept = self.engine.session().unplaced_takes.len();
                    if let Some(label) = self.admit_source_message(&event, message, generation) {
                        let text = self.with_kept_since(kept, format!("Transport from {}: {label}", event.device));
                        if let Some(line) = self.midi_transport.line(&event.device, event.raw.host_arrival_ns, text) {
                            self.status.set(line);
                        }
                    }
                    running = self.running_for_buttons();
                    recording = self.record_engaged_for_buttons();
                    continue;
                }
                Path::Buttons if owns && is_transport_message(event.raw.message()) => {
                    log::debug!(
                        "clock follow: {:02x?} from input {} (opening {}) dropped: the followed master owns transport",
                        event.raw.message(),
                        event.device,
                        event.generation
                    );
                    continue;
                }
                Path::Buttons if skip[i] => continue,
                Path::Buttons if cut && !self.still_admitted(&event) => continue,
                Path::Buttons => {}
            }
            // A pending Stop holds the button path's messages in arrival order: once one waits,
            // every later one waits behind it.
            if queued || self.midi_stop_pending() {
                queued = true;
                self.midi_transport.waiting.push(event);
                continue;
            }
            let prefs = self.ui.midi_transport.get(&event.device).cloned().unwrap_or_default();
            if !prefs.transport_buttons {
                continue;
            }
            let own = decode(event.raw.message(), prefs.mmc_device_id, self.engine.session());
            let Some(action) = own.or_else(|| self.midi_transport.learned(&event, &prefs)) else { continue };
            // Duplicate filtering judges fresh state (record section 2, pending-locate
            // equivalence): drain and refresh first, then decide, before `transport.locate` moves
            // the playhead and the selection for a Locate that would be suppressed.
            if let Action::Locate(at) = action {
                let _ = self.admit(crate::host::Cause::Refresh);
                if self.locate_duplicate(at) {
                    continue;
                }
            }
            let mmc = event.raw.bytes[0] == 0xf0;
            let prev = previous.insert((event.device.clone(), event.generation), (action, mmc));
            if matches!(action, Action::Play | Action::Stop) && prev.is_some_and(|(a, protocol)| a == action && protocol != mmc) {
                continue;
            }
            let (command, params) = match action {
                Action::Play if !running => ("transport.play", json!({"from": self.cursor()})),
                Action::Continue if !running => ("transport.play", json!({"from": self.retained()})),
                Action::Stop if running || recording => ("transport.stop", json!({})),
                Action::Pause if running || recording => ("transport.pause", json!({})),
                Action::Strobe if !recording => ("transport.record", json!({})),
                Action::Exit if recording && !self.record_ending() => ("transport.record", json!({})),
                Action::Record => ("transport.record", json!({})),
                Action::FastForward => ("transport.fast_forward", json!({"seconds": 1})),
                Action::Rewind => ("transport.rewind", json!({"seconds": 1})),
                Action::Locate(at) => ("transport.locate", json!({"at": at})),
                Action::ReturnToZero => ("transport.rtz", json!({})),
                Action::Cycle => ("options.loop_playback", json!({"value": !self.engine.session().edit.loop_playback})),
                _ => continue,
            };
            let refused = command == "transport.record" && !recording && !self.engine.session().tracks.iter().any(|t| t.mixer.record_arm);
            // A mapped controller's Record presses at its arrival (ADR 0073 definition 1.6).
            if command == "transport.record" {
                self.press_pass.controller_arrival = Some(event.raw.host_arrival_ns);
            }
            let kept = self.engine.session().unplaced_takes.len();
            // Two facts, both needed for as long as the command runs, and only then: that a controller
            // sent it, and that it is a device's own message and not a button taught by hand. Without the
            // second a drum machine's Stop discards a count-in's audio
            // (`a_stop_from_a_device_in_the_count_in_keeps_the_audio`). The count above is for the line
            // about the command below, which must not take the place of where that audio is
            // ([`Self::with_kept_since`]).
            (self.midi_transport.dispatching, self.midi_transport.from_device) = (true, own.is_some());
            let result = self.run(command, params);
            (self.midi_transport.dispatching, self.midi_transport.from_device) = (false, false);
            self.press_pass.controller_arrival = None;
            // An unarmed Record is refused; it keeps its own line below. Other refusals end here.
            if result.is_err() && !refused {
                continue;
            }
            let was_recording = recording;
            // `run` admitted the request before it returned (Record's arming, count-in, pre-roll
            // and interlock path included), so the batch's bookkeeping below sees it.
            if command == "transport.record" && !was_recording && !refused && !self.record_engaged() {
                continue;
            }
            match action {
                Action::Stop | Action::Pause => {
                    running = false;
                    recording = false;
                }
                // Record Exit follows the Record button (ADR 0069 section 1.4): a latched pass is
                // punched out and playback continues. It ends recording for the rest of the batch,
                // so a second Exit there is not taken as a new Record.
                Action::Exit => {
                    recording = false;
                    running = self.running_after_record();
                }
                Action::Play | Action::Continue => {
                    running = self.running_after_start();
                }
                Action::Strobe | Action::Record => {
                    recording = self.record_engaged();
                    running = self.running_after_record();
                }
                _ => {}
            }
            let text = if refused {
                let text = format!("Record from {}: no armed track", event.device);
                self.record_hint = Some((self.last_frame.unwrap_or_default(), text.clone()));
                text
            } else {
                self.with_kept_since(kept, format!("Transport from {}: {}", event.device, action.label()))
            };
            if let Some(line) = self.midi_transport.line(&event.device, event.raw.host_arrival_ns, text) {
                self.status.set(line);
            }
        }
    }
}

impl StudioApp {
    /// `line`, and after it what became of a recording it ended when that is kept and not placed
    /// (`listed`: the kept takes listed before): the line must not take the place of where it is.
    fn with_kept_since(&self, listed: usize, line: String) -> String {
        match &self.pass_report {
            Some(report) if self.engine.session().unplaced_takes.len() > listed => format!("{line}. {report}"),
            _ => line,
        }
    }

    /// `event` still passes the Player's admission (its opening, switch, guard and cutoffs).
    fn still_admitted(&self, event: &ButtonEvent) -> bool {
        let Some(player) = &self.player else { return true };
        let mut one = vec![event.clone()];
        player.retain_midi_buttons(&mut one);
        !one.is_empty()
    }

    /// A device's Transport buttons switch or MMC device ID changed in the settings: stored, the
    /// offers so far canceled, and the Player configured now, in the frame that draws the change,
    /// so a message the device sends once the switch shows on is judged by it (the switch is what
    /// the input callback and the ingress worker read for every message).
    pub(crate) fn midi_transport_prefs_changed(&mut self) {
        self.engine.set_midi_transport(self.ui.midi_transport.clone());
        if let Some(player) = &self.player {
            player.cancel_midi_buttons();
            player.configure_midi_buttons(self.ui.midi_transport.clone());
        }
        self.midi_transport.held.clear();
    }
}

/// ADR 0043 amendment 2026-11-04, Conflicts: an MMC Play or Deferred Play (or an MMC Stop) of the
/// followed source next to its equivalent FA (or FC) in that device's ordered stream, in either
/// order: the selected source's semantics win, so the MMC button is dropped and the real-time
/// message acts exactly once through admission.
fn coalesced_with_source(ordered: &[ButtonEvent], paths: &[crate::midi_sync::source_input::Path], app: &StudioApp) -> Vec<bool> {
    use crate::host::lifecycle::SourceMessage;
    use crate::midi_sync::source_input::Path;
    let session = app.engine.session();
    ordered
        .iter()
        .enumerate()
        .map(|(i, e)| {
            if paths[i] != Path::Buttons || e.raw.bytes[0] != 0xf0 {
                return false;
            }
            let id = app.ui.midi_transport.get(&e.device).map_or(0, |p| p.mmc_device_id);
            let want = match decode(e.raw.message(), id, session) {
                Some(Action::Play) => SourceMessage::Start,
                Some(Action::Stop) => SourceMessage::Stop,
                _ => return false,
            };
            let same = |j: &usize| ordered[*j].device == e.device && ordered[*j].generation == e.generation;
            let before = (0..i).rev().find(same);
            let after = (i + 1..ordered.len()).find(same);
            [before, after].into_iter().flatten().any(|j| paths[j] == Path::Source(want))
        })
        .collect()
}

/// What the MIDI section drew, for the window's layout report: (text, key, rect).
pub(crate) type Drawn = Vec<(String, &'static str, egui::Rect)>;

pub(crate) fn settings(app: &mut StudioApp, ui: &mut egui::Ui) -> Drawn {
    use transit_model::midi_sync::SyncMode;
    let mut drawn = Drawn::new();
    let world = app.sync_world();
    let follow = app.follow_view(&world);
    let view = app.sync_view(&world);
    let reason = view.not_exclusive.clone().unwrap_or_default();
    let connected: BTreeSet<String> = world.inputs.iter().map(|p| p.name.clone()).collect();
    // Stored sync entries of the current backend are listed in their device's block; another
    // backend's stored request after them (ADR 0043 amendment 2026-12-07 (2), item 5).
    let current = |p: &transit_model::midi_sync::SyncPort| world.backend.as_deref() == Some(p.backend.as_str());
    let stored: BTreeSet<String> = app.ui.midi_sync.inputs.iter().filter(|i| current(&i.port)).map(|i| i.port.name.clone()).collect();
    let names: BTreeSet<String> = connected.iter().cloned().chain(app.ui.midi_transport.keys().cloned()).chain(stored).collect();
    let others: Vec<crate::midi_sync::InputView> =
        view.inputs.iter().filter(|i| !current(&i.port) && !i.connected && i.mode != SyncMode::Off).cloned().collect();
    ui.heading("Transport from MIDI devices");
    if let Some(error) = app.midi_sync.error.clone() {
        let shown = crate::chrome::status_label(ui, error.clone(), 11.5, crate::chrome::Severity::Error);
        drawn.push((error, "sync_error", shown.rect));
    }
    drawn.extend(crate::midi_sync::follow_rows::source_line(ui, &follow));
    if names.is_empty() && others.is_empty() {
        ui.weak("No MIDI inputs available");
    }
    let mut changed = false;
    let mut run = None;
    for name in names {
        let prefs = app.ui.midi_transport.entry(name.clone()).or_default();
        ui.push_id(&name, |ui| {
            ui.label(if connected.contains(&name) { name.clone() } else { format!("{name} (disconnected)") });
            // The row is the field's height before anything is placed, so every element centers on it
            // (a row sized by its last, tallest widget leaves the earlier ones riding high).
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = crate::tokens::chrome::CONTROL_HEIGHT;
                ui.horizontal(|ui| {
                    let b = crate::chrome::checkbox(ui, &mut prefs.transport_buttons, "Transport buttons");
                    crate::help::hover(ui, &b, crate::help::Id::MidiTransportButtons);
                    changed |= b.changed();
                    drawn.push((name.clone(), "midi_transport_buttons", b.rect));
                    let label = ui.label("MMC device ID");
                    drawn.push((name.clone(), "midi_id_label", label.rect));
                    let id = crate::chrome::field(ui, |ui| ui.add(egui::DragValue::new(&mut prefs.mmc_device_id).range(0..=126)));
                    crate::help::hover(ui, &id, crate::help::Id::MidiMmcDeviceId);
                    changed |= id.changed();
                    drawn.push((name.clone(), "midi_id_field", id.rect));
                });
            });
        });
        // Sending transport to this device suspends its buttons (ADR 0043 section 5).
        if let Some(text) = crate::midi_sync::rows::input_caption(app, &world, &name) {
            let shown = crate::midi_sync::rows::caption(ui, text);
            drawn.push((text.into(), "midi_suspended", shown.rect));
        }
        // One Follow row per port of this name (connected, or stored for the current backend).
        let mut ports: Vec<&crate::midi_sync::InputView> =
            view.inputs.iter().filter(|i| i.port.name == name && (i.connected || current(&i.port))).collect();
        ports.sort_by_key(|i| i.port.ordinal);
        for input in ports {
            let display = app.input_display(&world, &input.port);
            if let Some(params) = crate::midi_sync::follow_rows::follow_row(ui, input, &display, &follow, view.exclusive_ok, &reason, &mut drawn) {
                run = Some(params);
            }
        }
    }
    for input in &others {
        let block = format!("{} · {} (disconnected)", input.port.name, input.port.backend);
        ui.push_id(("sync_other", &input.port.backend, &input.port.name, input.port.ordinal, &input.port.id), |ui| {
            let label = ui.label(&block);
            drawn.push((block.clone(), "sync_other_block", label.rect));
            if let Some(params) =
                crate::midi_sync::follow_rows::follow_row(ui, input, &input.port.name, &follow, view.exclusive_ok, &reason, &mut drawn)
            {
                run = Some(params);
            }
        });
    }
    if let Some(params) = run {
        crate::midi_sync::follow_rows::run_input_change(app, params);
    }
    if changed {
        app.midi_transport_prefs_changed();
    }
    let note = ui.add(egui::Label::new("MMC Record Exit punches out and playback continues, as Record does while recording.").wrap());
    drawn.push((String::new(), "midi_note", note.rect));
    ui.separator();
    // The outputs (ADR 0043 amendment 2026-12-07 (2), item 5, layout A), then the Learn block.
    drawn.extend(crate::midi_sync::rows::outputs(app, ui));
    ui.separator();
    let learn = ui.label("Learn a note or CC button for this machine:");
    drawn.push((String::new(), "midi_learn", learn.rect));
    for target in TransportControl::ALL {
        let b = ui.button(format!("Learn {}", target.label()));
        crate::help::hover(ui, &b, crate::help::Id::MidiTransportLearn);
        if b.clicked() {
            let _ = app.run("midi.learn", json!({"target": target.target().to_string(), "scope": "profile"}));
        }
    }
    drawn
}

/// The output worker's rate for a stored wire: DIN, or the fast (USB) rate, whose figure is
/// assumed until measured ([`transit_playback::player::midi_out::FAST_BYTE_NS`]).
fn wire_rate(wire: transit_model::midi_sync::OutputWire) -> transit_playback::player::midi_out::WireRate {
    match wire {
        transit_model::midi_sync::OutputWire::Din => transit_playback::player::midi_out::WireRate::Din,
        transit_model::midi_sync::OutputWire::Usb => transit_playback::player::midi_out::WireRate::Fast,
    }
}

#[cfg(test)]
mod tests;
