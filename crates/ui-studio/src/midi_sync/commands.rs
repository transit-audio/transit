//! The `midi.sync` command family (ADR 0043 amendment 2026-12-07 (2), item 4): machine-preference
//! commands the app runs (the engine's catalog alone refuses them). Not undoable, never in the
//! session or its journal; a successful change is saved to `ui.json` at once, by the preference
//! checkpoint's merge rules (unknown fields kept); a change that cannot be saved is rolled back and
//! is the command's error. The Audio Devices rows run these same commands.

use super::*;
use transit_model::midi_sync::{OutputWire, SyncChange, SyncRefusal, SyncSwitch};

/// The commands, in the catalog's order.
pub(crate) const IDS: [&str; 5] = ["midi.sync", "midi.sync_output", "midi.sync_input", "midi.sync_follow", "midi.sync_resync"];

fn bad(id: &str, msg: &str) -> String {
    transit_engine::EngineError::BadParams(id.to_owned(), msg.to_owned()).to_string()
}

/// The `port` parameter, read as `midi.output` reads its port: backend and name required (lengths
/// checked), `ordinal` 0 and `id` empty by default.
fn port_param(id: &str, p: &Value) -> Result<SyncPort, String> {
    let value = p.get("port").filter(|v| v.is_object()).ok_or_else(|| bad(id, "`port` must be a port object"))?;
    let text = |key: &str, max: usize, allow_empty: bool| -> Result<String, String> {
        let s = value.get(key).and_then(Value::as_str).ok_or_else(|| bad(id, &format!("port `{key}` must be a string")))?;
        if (!allow_empty && s.is_empty()) || s.len() > max {
            return Err(bad(id, &format!("port `{key}` has an invalid length")));
        }
        Ok(s.to_owned())
    };
    let backend = text("backend", 64, false)?;
    let name = text("name", 1024, false)?;
    let ordinal = match value.get("ordinal") {
        None => 0,
        Some(v) => v.as_u64().and_then(|v| u32::try_from(v).ok()).ok_or_else(|| bad(id, "port `ordinal` must be an integer in 0..4294967295"))?,
    };
    let port_id = if value.get("id").is_some() { text("id", 4096, true)? } else { String::new() };
    Ok(SyncPort { backend, name, ordinal, id: port_id })
}

fn bool_param(id: &str, p: &Value, key: &str) -> Result<Option<bool>, String> {
    match p.get(key) {
        None => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| bad(id, &format!("`{key}` must be a boolean"))),
    }
}

fn delay_param(id: &str, p: &Value) -> Result<Option<f32>, String> {
    match p.get("delay_ms") {
        None => Ok(None),
        // Never refused for its size: the transaction clamps it (installment 1b ruling 3).
        Some(v) => v.as_f64().map(|v| Some(v as f32)).ok_or_else(|| bad(id, "`delay_ms` must be a number")),
    }
}

fn wire_param(id: &str, p: &Value) -> Result<Option<OutputWire>, String> {
    match p.get("wire").map(Value::as_str) {
        None => Ok(None),
        Some(Some("din")) => Ok(Some(OutputWire::Din)),
        Some(Some("usb")) => Ok(Some(OutputWire::Usb)),
        Some(_) => Err(bad(id, "`wire` must be din or usb")),
    }
}

impl StudioApp {
    /// Run one of [`IDS`].
    pub(crate) fn midi_sync_command(&mut self, id: &str, p: &Value) -> Result<Value, String> {
        if !p.is_object() && !p.is_null() {
            return Err(bad(id, "parameters must be an object"));
        }
        match id {
            "midi.sync" => Ok(self.sync_reply()),
            "midi.sync_output" => self.sync_output_command(p),
            "midi.sync_input" => self.sync_input_command(p),
            "midi.sync_follow" => {
                let value = bool_param(id, p, "value")?;
                self.sync_follow(value)
            }
            "midi.sync_resync" => self.sync_resync_command(p),
            _ => Err(format!("unknown command: {id}")),
        }
    }

    /// A refusal's text: the not-exclusive reason by cause for `NotExclusive`.
    fn sync_refusal_text(&self, refusal: SyncRefusal) -> String {
        match refusal {
            SyncRefusal::NotExclusive => self.sync_not_exclusive().unwrap_or_else(|| REFUSED_NOT_EXCLUSIVE.to_owned()),
            other => other.text().to_owned(),
        }
    }

    /// Run a transaction of `changes` with every refusal in its order; the state on success.
    fn sync_transact(&mut self, changes: &[SyncChange]) -> Result<Value, String> {
        if changes.is_empty() {
            // A call naming only its port answers the state: no transaction, no `exclusive_ok`.
            return Ok(self.sync_reply());
        }
        let exclusive_ok = self.host_capabilities().exclusive_ok;
        let mut prefs = self.ui.midi_sync.clone();
        match prefs.transact_admissible(changes, exclusive_ok) {
            Ok(()) => self.sync_commit(prefs),
            Err(refusal) => Err(self.sync_refusal_text(refusal)),
        }
    }

    /// `midi.sync_follow {value?}` (item 3, rule 3; item 4): stored following on, off, or flipped
    /// when `value` is omitted, as one transaction with refusal 4 (no source, ambiguous,
    /// unavailable) before refusal 6 (not `exclusive_ok`). The EXT click runs it.
    pub(crate) fn sync_follow(&mut self, value: Option<bool>) -> Result<Value, String> {
        let exclusive_ok = self.host_capabilities().exclusive_ok;
        let mut prefs = self.ui.midi_sync.clone();
        match prefs.set_following(value, exclusive_ok) {
            Ok(()) => self.sync_commit(prefs),
            Err(refusal) => Err(self.sync_refusal_text(refusal)),
        }
    }

    /// An admitted transaction's result `prefs`: saved at once (rolled back when the save fails),
    /// then the effective source handed to the Player, so the reply shows the new state and routes
    /// (a source that stops being effective takes its state at once, its port `blocked` until the
    /// new guard revision is acknowledged).
    fn sync_commit(&mut self, prefs: transit_model::midi_sync::SyncPrefs) -> Result<Value, String> {
        let before = std::mem::replace(&mut self.ui.midi_sync, prefs);
        if let Err(error) = self.save_sync_prefs() {
            // Not saved, so not done: memory goes back to what the file says, before the output
            // worker, the guard or a checkpoint can act on the change.
            self.ui.midi_sync = before;
            return Err(format!("{SAVE_FAILED}: {error}"));
        }
        self.midi_sync.error = None;
        let world = self.sync_world();
        self.push_sync_source(&world);
        Ok(self.sync_reply())
    }

    /// Writes `midi_sync` into `ui.json` now (item 4: a successful change saves `ui.json`), by the
    /// preference checkpoint's merge rules: unknown fields inside it stay, a cleared value goes,
    /// every other key stays as it is on disk. Without a settings folder (a host without one, or
    /// one running without preferences) there is no file to keep and nothing is written.
    fn save_sync_prefs(&self) -> Result<(), String> {
        if std::env::var_os("TRANSIT_NO_PREFS").is_some() {
            return Ok(());
        }
        let Some(dir) = self.autosave_dir.as_deref().and_then(std::path::Path::parent) else { return Ok(()) };
        crate::prefs_file::merge_known(&dir.join("ui.json"), &self.ui, "midi_sync", "midi_sync")
    }

    fn sync_output_command(&mut self, p: &Value) -> Result<Value, String> {
        const ID: &str = "midi.sync_output";
        let port = port_param(ID, p)?;
        let fields = [
            ("transport", SyncSwitch::Transport),
            ("song_position", SyncSwitch::SongPosition),
            ("clock", SyncSwitch::Clock),
            ("idle_clock", SyncSwitch::IdleClock),
        ];
        let mut switches = Vec::new();
        for (key, switch) in fields {
            if let Some(on) = bool_param(ID, p, key)? {
                switches.push((switch, on));
            }
        }
        let delay = delay_param(ID, p)?;
        let wire = wire_param(ID, p)?;
        let world = self.sync_world();
        let known = world.outputs.iter().flatten().any(|c| c.same_port(&port)) || self.ui.midi_sync.output(&port).is_some();
        if !known {
            return Err(format!("No MIDI output \"{}\" is connected or saved.", port.name));
        }
        // The stored entry's own identity, so a change matches its entry exactly.
        let port = self.ui.midi_sync.output(&port).map_or(port, |o| o.port.clone());
        let mut changes: Vec<SyncChange> =
            switches.into_iter().map(|(switch, on)| SyncChange::OutputSwitch { port: port.clone(), switch, on }).collect();
        if let Some(ms) = delay {
            changes.push(SyncChange::OutputDelay { port: port.clone(), ms });
        }
        if let Some(wire) = wire {
            changes.push(SyncChange::OutputWire { port, wire });
        }
        self.sync_transact(&changes)
    }

    fn sync_input_command(&mut self, p: &Value) -> Result<Value, String> {
        const ID: &str = "midi.sync_input";
        let port = port_param(ID, p)?;
        let mode = match p.get("mode") {
            None => None,
            Some(v) => Some(match v.as_str() {
                Some("off") => SyncMode::Off,
                Some("transport") => SyncMode::Transport,
                Some("transport_and_clock") => SyncMode::TransportAndClock,
                _ => return Err(bad(ID, "`mode` must be off, transport or transport_and_clock")),
            }),
        };
        let delay = delay_param(ID, p)?;
        let world = self.sync_world();
        let known = world.inputs.iter().any(|c| c.same_port(&port)) || self.ui.midi_sync.input(&port).is_some();
        if !known {
            return Err(format!("No MIDI input \"{}\" is connected or saved.", port.name));
        }
        let port = self.ui.midi_sync.input(&port).map_or(port, |i| i.port.clone());
        let mut changes = Vec::new();
        if let Some(mode) = mode {
            changes.push(SyncChange::InputMode { port: port.clone(), mode });
        }
        if let Some(ms) = delay {
            changes.push(SyncChange::InputDelay { port, ms });
        }
        self.sync_transact(&changes)
    }

    /// `midi.sync_resync {port}` (item 4): the ordered admission checks, then the Player's
    /// admission. Success means the request was left for the output worker, not that it recovered.
    fn sync_resync_command(&mut self, p: &Value) -> Result<Value, String> {
        const ID: &str = "midi.sync_resync";
        let port = port_param(ID, p)?;
        let world = self.sync_world();
        let known = world.outputs.iter().flatten().any(|c| c.same_port(&port)) || self.ui.midi_sync.output(&port).is_some();
        if !known {
            return Err(format!("No MIDI output \"{}\" is connected or saved.", port.name));
        }
        let view = self.sync_view(&world);
        let Some(output) = view.outputs.iter().find(|o| o.port.same_port(&port)) else {
            return Err(format!("No MIDI output \"{}\" is connected or saved.", port.name));
        };
        if let Some(why) = &output.resync_block {
            return Err(why.clone());
        }
        let (worker, count) = output.fault.unwrap_or_default();
        let key = out_port(&output.port);
        use transit_playback::player::SyncResyncAdmission as A;
        let admission = self.sync_resync_player(key, worker, count);
        match admission {
            A::Admitted => {
                let mut reply = self.sync_reply();
                if let Some(o) = reply.as_object_mut() {
                    o.insert("resync".into(), json!("requested"));
                }
                Ok(reply)
            }
            A::NoMidi => Err(RESYNC_NOT_RUNNING.to_owned()),
            A::NotServed => Err(named(RESYNC_NOT_SENDING_YET, &output.display)),
            A::Busy | A::MailboxFull => Err(RESYNC_TRY_AGAIN.to_owned()),
        }
    }

    /// The Player's Resync admission (tests: the injected outcome, with the request recorded).
    fn sync_resync_player(&mut self, port: MidiOutPort, worker: u64, count: u64) -> transit_playback::player::SyncResyncAdmission {
        #[cfg(test)]
        if let Some((outcome, requests)) = &mut self.midi_sync.resync {
            requests.push((port, worker, count));
            return *outcome;
        }
        match &self.player {
            Some(player) => player.resync_midi_sync(port, worker, count),
            None => transit_playback::player::SyncResyncAdmission::NoMidi,
        }
    }
}
