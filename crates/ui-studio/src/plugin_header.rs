//! The header strip of hosted plug-in editor windows (issue #68): what it shows, and what its
//! controls do.
//!
//! The strip itself is drawn by the editor window on the plug-in host thread
//! (`transit_rt::editor_window`); every frame the app sends each open hosted editor its
//! [`EditorHeader`] (sent on only when it changed) and takes the clicks back. A user preset is the
//! plug-in's full state as the format's preset file (`transit_engine::presets`): a save reads
//! the live state on the plug-in host thread, a load loads it into the live instance there, and
//! both are polled once per frame, so the UI never waits for the plug-in. While one runs, or while
//! the plug-in is not responding, the strip is disabled with the reason.
//!
//! A load is one undo step (`plugin.preset_load` / `plugin.state_load`), recorded once the
//! plug-in has taken the state, with the values it reports; the live state before it is stored
//! first, so the undo returns to it. Undoing or redoing that step loads the stored state into the
//! live instance again (`Engine::take_state_restores`). A save is not undoable.

use crate::StudioApp;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use transit_dsp::{EditorHeader, HeaderAction, JobPoll, LoadedValues, StateJob};
use transit_engine::io::presets as files;
use transit_engine::presets;
use transit_mix::SlotGen;
use transit_model::{Insert, TrackId, b64};

/// How often the user preset folders are listed again (another host may add presets).
const LIST_EVERY_S: f64 = 2.0;

/// How long a live state job waits for the audio side to play the document before it gives up.
const PLAYS_WITHIN: Duration = Duration::from_secs(10);

/// Said when a job's slot holds another instance by the time it finishes: its result is dropped.
const SLOT_CHANGED: &str = "The plug-in in that slot changed while its preset loaded; nothing was stored";

/// The preset name a new insert starts with (`Insert::new`): shown as no preset.
const NO_PRESET: &str = "<factory default>";

/// The header strip's side of the app (a field of [`StudioApp`]).
#[derive(Default)]
pub struct HeaderState {
    ops: Vec<Op>,
    clipboard: Option<Copied>,
    /// User preset names per plug-in id, with the UI time they were listed.
    lists: HashMap<String, (f64, Vec<String>)>,
}

impl HeaderState {
    /// Whether a preset operation is under way for this slot.
    #[must_use]
    pub fn busy(&self, key: (TrackId, usize)) -> Option<&'static str> {
        self.ops.iter().find(|o| o.key == key).map(|o| o.step.doing())
    }

    /// Whether any preset operation is under way (the frame loop comes back soon).
    #[must_use]
    pub fn any_busy(&self) -> bool {
        !self.ops.is_empty()
    }
}

/// A copied state, pasted only into the same plug-in type.
struct Copied {
    plugin: String,
    state: Vec<u8>,
    name: String,
}

/// Where a loaded state comes from.
enum Source {
    File(PathBuf),
    State { state: Vec<u8>, name: String },
}

/// What to do with a live state once it is read.
enum Then {
    /// The file to write, and whether the user already said it may be replaced (#487).
    Save(PathBuf, bool),
    Copy,
    /// Store it (so the load's undo returns to it), then load this.
    Load(Source),
}

/// A live state job that waits for the audio side to play the document (see [`Step::Waiting`]).
enum Start {
    Read(Then),
    Load { state: Vec<u8>, source: Source },
    Restore { state: Vec<u8> },
}

enum Step {
    /// Not started yet: a live state read or load waits until the audio side plays the current
    /// document (`Player::plays`), so the plug-in has every parameter value the session stores.
    /// Before that, a read misses a value still on its way, and a value that arrives after a load
    /// overwrites the loaded state (issue #73).
    Waiting {
        start: Start,
        since: Instant,
    },
    Read {
        job: StateJob<Option<Vec<u8>>>,
        then: Then,
    },
    /// A fresh instance's state (Reset to Default).
    Default {
        job: StateJob<Option<Vec<u8>>>,
    },
    Load {
        job: StateJob<Option<LoadedValues>>,
        source: Source,
    },
    /// An undo or redo of a load: the stored state goes live again.
    Restore {
        job: StateJob<Option<LoadedValues>>,
    },
}

impl Step {
    fn doing(&self) -> &'static str {
        match self {
            Step::Read { then: Then::Save(..), .. } | Step::Waiting { start: Start::Read(Then::Save(..)), .. } => "Saving preset…",
            Step::Read { then: Then::Copy, .. } | Step::Waiting { start: Start::Read(Then::Copy), .. } => "Copying state…",
            Step::Read { then: Then::Load(_), .. }
            | Step::Load { .. }
            | Step::Restore { .. }
            | Step::Waiting { start: Start::Read(Then::Load(_)) | Start::Load { .. } | Start::Restore { .. }, .. } => "Loading preset…",
            Step::Default { .. } => "Loading the default state…",
        }
    }
}

struct Op {
    key: (TrackId, usize),
    plugin: String,
    /// The live instance the job was started for: a result is dropped when another instance
    /// (or another plug-in) has taken the slot since.
    instance: Option<SlotGen>,
    /// The insert the job was started for (its uid): a replaced insert drops the result too.
    uid: u64,
    step: Step,
}

/// `path`, or when a file is there already, the first free "name 2.ext", "name 3.ext", ….
fn unused_name(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    (2..10_000).map(|n| path.with_file_name(format!("{stem} {n}.{ext}"))).find(|p| !p.exists()).unwrap_or(path)
}

/// The file Save As writes for the name the dialog confirmed: the format's extension appended
/// unless the name ends in it (any case), since a dot in the name is part of the name (#487:
/// "Bass v1.5" is "Bass v1.5.vstpreset", never "Bass v1.vstpreset"). The dialog confirmed the
/// name it showed, not the appended one, so an existing preset under that is never replaced
/// unasked: the save takes a numbered name.
fn save_path(picked: PathBuf, ext: Option<&str>) -> PathBuf {
    match ext {
        Some(ext) if !picked.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) => unused_name(presets::append_extension(&picked, ext)),
        _ => picked,
    }
}

fn slot_json(slot: usize) -> Value {
    match transit_mix::midi_fx_of_slot(slot) {
        // A hosted MIDI effect stage's address (ADR 0064 8.5).
        Some(i) => json!(format!("midi{}", i + 1)),
        None if slot == transit_mix::INSTRUMENT_SLOT => json!("instrument"),
        None => json!(slot),
    }
}

fn slot_label(slot: usize) -> String {
    if slot == transit_mix::INSTRUMENT_SLOT {
        "Instrument".into()
    } else {
        let letter = u8::try_from(slot).ok().filter(|s| *s < 26).map_or('?', |s| char::from(b'A' + s));
        format!("Insert {letter}")
    }
}

fn values_json(values: &LoadedValues) -> Value {
    Value::Object(values.iter().filter(|(_, v)| v.is_finite()).map(|(id, v)| (id.clone(), json!(v))).collect::<Map<String, Value>>())
}

impl StudioApp {
    /// The hosted plug-in insert (or instrument) at `key` that has preset files.
    fn hosted_insert(&self, key: (TrackId, usize)) -> Option<Insert> {
        let t = self.engine.session().track(key.0)?;
        let ins = if key.1 == transit_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(key.1)?.as_ref() }?;
        presets::format_of(&ins.plugin).is_some().then(|| ins.clone())
    }

    /// The hosted device with preset files at `key`, as a live state job knows it: its plug-in id,
    /// its uid and its stored state. Inserts and the instrument as [`Self::hosted_insert`], and also
    /// a hosted MIDI effect stage (ADR 0064 8.5), so the live restore after an undo or redo of its
    /// preset load reaches it. The header strip itself stays with inserts and instruments
    /// ([`Self::hosted_insert`]): a stage has no editor window here.
    fn stored_device(&self, key: (TrackId, usize)) -> Option<(String, u64, Option<Vec<u8>>)> {
        let Some(i) = transit_mix::midi_fx_of_slot(key.1) else {
            return self.hosted_insert(key).map(|ins| (ins.plugin.clone(), ins.uid.get(), ins.state_bytes()));
        };
        let fx = self.engine.session().track(key.0)?.midi_effects.get(i)?;
        presets::format_of(&fx.plugin).is_some().then(|| (fx.plugin.clone(), fx.uid.get(), fx.state_bytes()))
    }

    /// The plug-in's name: the live instance's own, else the scan caches'.
    fn live_plugin_name(&mut self, key: (TrackId, usize), plugin: &str) -> String {
        match self.player.as_ref().and_then(|p| p.live_name(key.0, key.1)) {
            Some(n) => n.to_owned(),
            None => self.plugin_name(plugin, key.1 == transit_mix::INSTRUMENT_SLOT),
        }
    }

    /// The user presets of `plugin` (listed again every couple of seconds).
    fn user_presets(&mut self, plugin: &str) -> Vec<String> {
        let Some(root) = self.services.config_dir.clone() else { return Vec::new() };
        let now = self.last_frame.unwrap_or_default();
        if let Some((at, list)) = self.plugin_header.lists.get(plugin)
            && now - at < LIST_EVERY_S
            && now >= *at
        {
            return list.clone();
        }
        let list = files::list(&root, plugin);
        self.plugin_header.lists.insert(plugin.to_owned(), (now, list.clone()));
        list
    }

    /// What the header strip of the editor window at `key` shows (`None`: no hosted plug-in with
    /// preset files there).
    pub fn editor_header(&mut self, key: (TrackId, usize)) -> Option<EditorHeader> {
        let ins = self.hosted_insert(key)?;
        let track = self.engine.session().track(key.0)?.name.clone();
        let name = self.live_plugin_name(key, &ins.plugin);
        let user = self.user_presets(&ins.plugin);
        let preset = if ins.preset == NO_PRESET { String::new() } else { ins.preset.clone() };
        let disabled = match self.plugin_header.busy(key) {
            Some(doing) => Some(doing.to_owned()),
            None => self.player.as_ref().and_then(|p| p.editor_available(key.0, key.1).err()),
        };
        Some(EditorHeader {
            title: format!("{track} \u{b7} {} \u{b7} {name}", slot_label(key.1)),
            can_delete: user.contains(&preset),
            preset,
            user,
            factory: Vec::new(),
            bypassed: ins.bypass,
            can_bypass: key.1 != transit_mix::INSTRUMENT_SLOT,
            can_paste: self.plugin_header.clipboard.as_ref().is_some_and(|c| c.plugin == ins.plugin),
            disabled,
            learning: self.midi_learn.next == Some(key),
            scale: self.editor_scale_of(&ins.plugin),
        })
    }

    /// Runs what the user did in the header strip of the editor at (`t`, `slot`).
    pub fn header_action(&mut self, t: TrackId, slot: usize, action: HeaderAction) {
        let key = (t, slot);
        let Some(ins) = self.hosted_insert(key) else { return };
        // A machine preference, not a preset operation: never held back by one (issue #153).
        if let HeaderAction::Scale(value) = action {
            self.set_editor_scale(&ins.plugin, value);
            return;
        }
        if let Some(doing) = self.plugin_header.busy(key) {
            self.status.set(format!("{doing} Wait for it to finish."));
            return;
        }
        let plugin = ins.plugin.clone();
        let user = self.user_presets(&plugin);
        let root = self.services.config_dir.clone();
        let user_path = |name: &str| root.as_deref().and_then(|r| presets::path(r, &plugin, name));
        let current = user.iter().position(|n| *n == ins.preset);
        match action {
            HeaderAction::User(i) => {
                if let Some(path) = user.get(i).and_then(|n| user_path(n)) {
                    self.start_load(key, &plugin, Source::File(path));
                }
            }
            HeaderAction::Factory(_) => {}
            HeaderAction::Previous | HeaderAction::Next => {
                if user.is_empty() {
                    self.status.set("No user presets yet: Save As… makes one");
                    return;
                }
                let n = user.len();
                let i = match (action, current) {
                    (HeaderAction::Next, Some(i)) => (i + 1) % n,
                    (HeaderAction::Next, None) => 0,
                    (_, Some(i)) => (i + n - 1) % n,
                    (_, None) => n - 1,
                };
                if let Some(path) = user.get(i).and_then(|name| user_path(name)) {
                    self.start_load(key, &plugin, Source::File(path));
                }
            }
            HeaderAction::Save => match current.and_then(|i| user.get(i)).and_then(|n| user_path(n)) {
                // Save on the loaded preset is the explicit replace.
                Some(path) => self.start_read(key, &plugin, Then::Save(path, true)),
                None => self.header_action(t, slot, HeaderAction::SaveAs),
            },
            HeaderAction::SaveAs => {
                let base = if ins.preset.is_empty() || ins.preset == NO_PRESET { self.live_plugin_name(key, &plugin) } else { ins.preset.clone() };
                let Some(default) = user_path(&base).or_else(|| user_path("Preset")) else {
                    self.status.set("Saving a preset needs the settings folder");
                    return;
                };
                if let Some(dir) = default.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let Some(pick) = self.services.pick_save.as_ref() else {
                    self.status.set("Saving a preset needs a file dialog");
                    return;
                };
                if let Some(path) = pick(&default.to_string_lossy()) {
                    let picked = PathBuf::from(path);
                    let path = save_path(picked.clone(), presets::extension(&plugin));
                    // The dialog confirmed the name it showed (its own replace question); a name
                    // `save_path` changed is free, so it never replaces.
                    let replace = path == picked;
                    self.start_read(key, &plugin, Then::Save(path, replace));
                }
            }
            HeaderAction::Load => {
                if let Some(path) = self.services.pick_open.as_ref().and_then(|pick| pick("plugin.preset", None)) {
                    self.start_load(key, &plugin, Source::File(PathBuf::from(path)));
                }
            }
            HeaderAction::Bypass => {
                if slot != transit_mix::INSTRUMENT_SLOT
                    && let Err(e) = self.toggle_bypass(t, slot)
                {
                    self.status.set(e);
                }
            }
            HeaderAction::Reset => {
                let job = self.player.as_ref().map(|p| p.begin_default_state(&plugin, 2));
                match job {
                    Some(Ok(job)) => {
                        let instance = self.instance_at(key);
                        self.plugin_header.ops.push(Op { key, uid: self.uid_at(key), plugin, instance, step: Step::Default { job } });
                    }
                    Some(Err(e)) => self.status.set(format!("Reset: {e}")),
                    None => {}
                }
            }
            HeaderAction::Copy => self.start_read(key, &plugin, Then::Copy),
            HeaderAction::Paste => {
                if let Some(c) = self.plugin_header.clipboard.as_ref().filter(|c| c.plugin == plugin) {
                    let source = Source::State { state: c.state.clone(), name: c.name.clone() };
                    self.start_load(key, &plugin, source);
                }
            }
            HeaderAction::Delete => {
                if let Some(path) = current.and_then(|i| user.get(i)).and_then(|n| user_path(n)) {
                    let question = format!("Delete the preset \u{201c}{}\u{201d}? This cannot be undone.", ins.preset);
                    let Some(confirm) = self.services.confirm.as_ref() else {
                        self.status.set("Deleting a preset needs a confirmation dialog");
                        return;
                    };
                    if !confirm(&question) {
                        return;
                    }
                    match self.execute_ui("plugin.preset_delete", &json!({"path": path.to_string_lossy()})) {
                        Ok(_) => self.status.set(format!("Deleted the preset \u{201c}{}\u{201d}", ins.preset)),
                        Err(e) => self.status.set(format!("Preset: {e}")),
                    }
                    self.plugin_header.lists.remove(&plugin);
                }
            }
            HeaderAction::LearnNext => self.learn_next_touched(key),
            // Taken before the busy check above.
            HeaderAction::Scale(_) => {}
            HeaderAction::ShowInChain => {
                self.focus(t);
                self.ui.show_devices = true;
            }
        }
    }

    /// The live instance in the slot at `key`.
    fn instance_at(&self, key: (TrackId, usize)) -> Option<SlotGen> {
        self.player.as_ref().and_then(|p| p.instance(key.0, key.1))
    }

    /// The uid of the device at `key` (0: none).
    fn uid_at(&self, key: (TrackId, usize)) -> u64 {
        self.stored_device(key).map_or(0, |d| d.1)
    }

    /// Whether the slot at `key` still holds the insert and the live instance of `plugin` a job
    /// was started for.
    fn still_holds(&self, key: (TrackId, usize), op: &Op) -> bool {
        op.instance.is_some()
            && self.instance_at(key) == op.instance
            && self.stored_device(key).is_some_and(|(plugin, uid, _)| plugin == op.plugin && uid == op.uid)
    }

    /// Starts reading the live state at `key`.
    fn start_read(&mut self, key: (TrackId, usize), plugin: &str, then: Then) {
        let instance = self.instance_at(key);
        self.start_live(key, plugin.to_owned(), instance, Start::Read(then));
    }

    /// Starts a live state job at `key` for `instance`: now when the audio side plays the
    /// current document, else once it does (`Step::Waiting`).
    fn start_live(&mut self, key: (TrackId, usize), plugin: String, instance: Option<SlotGen>, start: Start) {
        let op = Op { key, uid: self.uid_at(key), plugin, instance, step: Step::Waiting { start, since: Instant::now() } };
        let ready = match self.plays_session(key) {
            Ok(ready) => ready,
            Err(e) => {
                self.status.set(format!("Preset: {e}"));
                return;
            }
        };
        if instance.is_some() && !ready {
            self.plugin_header.ops.push(op);
        } else {
            self.begin_live(op);
        }
    }

    /// Whether this job's own instance has confirmed the current document's values.
    fn plays_session(&self, key: (TrackId, usize)) -> Result<bool, String> {
        self.player
            .as_ref()
            .map_or(Ok(false), |p| p.plays_instance_processed(&self.engine.session_arc(), key.0, key.1))
            .map_err(|_| crate::host::failed_plugin_status(self.engine.session(), key.0, key.1).unwrap_or_else(|| SLOT_CHANGED.into()))
    }

    /// Begins a waiting op's job on the plug-in host thread.
    fn begin_live(&mut self, op: Op) {
        let Op { key, uid, plugin, instance, step: Step::Waiting { start, .. } } = op else { return };
        // Reads and loads go to the live instance, inactive or not: it survives deactivation and holds every
        // edit. With no live instance (not made yet, failed, moved and not adopted yet) the job refuses; a
        // stored state we cannot prove current is never saved.
        let Some(p) = &self.player else { return };
        let step = match start {
            Start::Read(then) => p.begin_save_state(key.0, key.1).map(|job| Step::Read { job, then }),
            Start::Load { state, source } => p.begin_load_state(key.0, key.1, state).map(|job| Step::Load { job, source }),
            Start::Restore { state } => match p.begin_load_state(key.0, key.1, state) {
                Ok(job) => Ok(Step::Restore { job }),
                Err(e) => {
                    self.status.set(format!("Could not give the plug-in its earlier state: {e}"));
                    return;
                }
            },
        };
        match step {
            Ok(step) => self.plugin_header.ops.push(Op { key, uid, plugin, instance, step }),
            Err(e) => self.status.set(format!("Preset: {e}")),
        }
    }

    /// Starts a preset load: the live state is read and stored first, then the preset loaded.
    fn start_load(&mut self, key: (TrackId, usize), plugin: &str, source: Source) {
        self.start_read(key, plugin, Then::Load(source));
    }

    /// Loads `state` into the live instance at `key` (the one the read before it was for).
    fn start_live_load(&mut self, key: (TrackId, usize), plugin: String, state: Vec<u8>, source: Source, instance: Option<SlotGen>) {
        self.start_live(key, plugin, instance, Start::Load { state, source });
    }

    /// A finished live read.
    fn read_done(&mut self, key: (TrackId, usize), plugin: String, instance: Option<SlotGen>, state: Option<Vec<u8>>, then: Then) {
        let slot = slot_json(key.1);
        match then {
            Then::Save(path, replace) => {
                let Some(state) = state else {
                    self.status.set("The plug-in gave no state to save");
                    return;
                };
                let p = json!({"track": key.0.0, "slot": slot, "path": path.to_string_lossy(), "state": b64::encode(&state), "replace": replace});
                match self.execute_ui("plugin.preset_save", &p) {
                    Ok(r) => self.status.set(format!("Saved the preset \u{201c}{}\u{201d}", r["name"].as_str().unwrap_or(""))),
                    Err(e) => self.status.set(format!("Preset: {e}")),
                }
                self.plugin_header.lists.remove(&plugin);
            }
            Then::Copy => match state {
                Some(state) => {
                    let name = self.hosted_insert(key).map(|i| i.preset).filter(|n| n != NO_PRESET).unwrap_or_default();
                    self.plugin_header.clipboard = Some(Copied { plugin, state, name });
                    self.status.set("Copied the plug-in's state");
                }
                None => self.status.set("The plug-in gave no state to copy"),
            },
            Then::Load(source) => {
                // The live state goes into the session first, so undoing the load returns to it.
                if let Some(before) = state
                    && self.hosted_insert(key).and_then(|i| i.state_bytes()).as_deref() != Some(before.as_slice())
                    && let Err(e) = self.execute_ui("mix.insert_state", &json!({"track": key.0.0, "slot": slot, "state": b64::encode(&before)}))
                {
                    log::warn!("cannot store the live state before a preset load: {e}");
                }
                let data = match &source {
                    Source::File(path) => match files::read(path, &plugin) {
                        Ok(state) => state,
                        Err(e) => {
                            self.status.set(format!("Preset: {e}"));
                            return;
                        }
                    },
                    Source::State { state, .. } => state.clone(),
                };
                self.start_live_load(key, plugin, data, source, instance);
            }
        }
    }

    /// A finished live load: the session takes the state, its name and the values, as one undo
    /// step.
    fn load_done(&mut self, key: (TrackId, usize), values: Option<LoadedValues>, source: Source) {
        let Some(values) = values else {
            self.status.set("The plug-in refused the preset; it keeps its state");
            return;
        };
        let slot = slot_json(key.1);
        let r = match source {
            Source::File(path) => self.execute_ui(
                "plugin.preset_load",
                &json!({"track": key.0.0, "slot": slot, "path": path.to_string_lossy(), "params": values_json(&values)}),
            ),
            Source::State { state, name } => self.execute_ui(
                "plugin.state_load",
                &json!({"track": key.0.0, "slot": slot, "state": b64::encode(&state), "name": name, "params": values_json(&values)}),
            ),
        };
        match r {
            Ok(_) => {
                let name = self.hosted_insert(key).map(|i| i.preset).unwrap_or_default();
                self.status.set(if name.is_empty() {
                    "Loaded the plug-in's state".into()
                } else {
                    format!("Loaded the preset \u{201c}{name}\u{201d}")
                });
            }
            Err(e) => self.status.set(format!("Preset: {e}")),
        }
    }

    /// Per frame (issue #68): live restores after an undo or redo, the preset operations under
    /// way, the clicks in the header strips, and each open hosted editor's header.
    pub(crate) fn drive_plugin_headers(&mut self) {
        if self.player.is_none() {
            self.plugin_header.ops.clear();
            let _ = self.engine.take_state_restores();
            return;
        }
        for key in self.engine.take_state_restores() {
            let Some((plugin, _, Some(state))) = self.stored_device(key) else { continue };
            // The undone (or redone) document's parameter values reach the plug-in first, then
            // the stored state, and the values it reports after the load are stored.
            let instance = self.instance_at(key);
            self.start_live(key, plugin, instance, Start::Restore { state });
        }
        for mut op in std::mem::take(&mut self.plugin_header.ops) {
            let key = op.key;
            match op.step {
                Step::Waiting { ref start, since } => {
                    let ready = self.plays_session(key);
                    if !self.still_holds(key, &op) {
                        if matches!(start, Start::Restore { .. }) {
                            log::debug!("a live restore was waiting when its slot changed; dropped");
                        } else {
                            self.status.set(SLOT_CHANGED);
                        }
                    } else if let Err(e) = ready {
                        self.status.set(format!("Preset: {e}"));
                    } else if ready == Ok(true) {
                        self.begin_live(op);
                    } else if since.elapsed() > PLAYS_WITHIN {
                        self.status.set(if matches!(start, Start::Restore { .. }) {
                            "Plug-in state not restored: the audio session did not apply in time; undo again or reload the preset"
                        } else {
                            "The audio session is still updating; try again after it applies"
                        });
                    } else {
                        self.plugin_header.ops.push(op);
                    }
                }
                Step::Read { ref mut job, .. } => match job.poll() {
                    JobPoll::Waiting => self.plugin_header.ops.push(op),
                    JobPoll::Ready(state) => {
                        let holds = self.still_holds(key, &op);
                        let Step::Read { then, .. } = op.step else { continue };
                        if !matches!(then, Then::Copy) && !holds {
                            self.status.set(SLOT_CHANGED);
                            continue;
                        }
                        self.read_done(key, op.plugin, op.instance, state, then);
                    }
                    JobPoll::Failed(e) => self.status.set(format!("Preset: {e}")),
                },
                Step::Default { ref mut job } => match job.poll() {
                    JobPoll::Waiting => self.plugin_header.ops.push(op),
                    JobPoll::Ready(Some(_)) if !self.still_holds(key, &op) => self.status.set(SLOT_CHANGED),
                    JobPoll::Ready(Some(state)) => self.start_load(key, &op.plugin, Source::State { state, name: "Default".into() }),
                    JobPoll::Ready(None) => self.status.set("The plug-in has no default state to load"),
                    JobPoll::Failed(e) => self.status.set(format!("Reset: {e}")),
                },
                Step::Load { ref mut job, .. } => match job.poll() {
                    JobPoll::Waiting => self.plugin_header.ops.push(op),
                    JobPoll::Ready(_) if !self.still_holds(key, &op) => self.status.set(SLOT_CHANGED),
                    JobPoll::Ready(values) => {
                        let Step::Load { source, .. } = op.step else { continue };
                        self.load_done(key, values, source);
                    }
                    JobPoll::Failed(e) => self.status.set(format!("Preset: {e}")),
                },
                Step::Restore { ref mut job } => match job.poll() {
                    JobPoll::Waiting => self.plugin_header.ops.push(op),
                    JobPoll::Ready(Some(_)) if !self.still_holds(key, &op) => {
                        log::debug!("a live restore finished after its slot changed; dropped");
                    }
                    JobPoll::Ready(Some(values)) => {
                        // The undone (or redone) step's parameters may not match the state it
                        // stored; the plug-in's own values after the load are the ones to keep.
                        let p = json!({"track": key.0.0, "slot": slot_json(key.1), "params": values_json(&values)});
                        if let Err(e) = self.execute_ui("plugin.state_values", &p) {
                            log::warn!("cannot store the plug-in's values after a restore: {e}");
                        }
                    }
                    JobPoll::Ready(None) => self.status.set("The plug-in refused its earlier state"),
                    JobPoll::Failed(e) => self.status.set(format!("Could not give the plug-in its earlier state: {e}")),
                },
            }
        }
        let actions = self.player.as_ref().map(transit_playback::Player::take_header_actions).unwrap_or_default();
        for (t, slot, a) in actions {
            self.header_action(t, slot, a);
        }
        for key in self.ui.plugin_windows.clone() {
            if !self.player.as_ref().is_some_and(|p| p.editor_open(key.0, key.1)) {
                continue;
            }
            if let Some(header) = self.editor_header(key)
                && let Some(p) = &self.player
            {
                let _ = p.set_editor_header(key.0, key.1, &header);
            }
        }
    }
}

/// A plug-in load or an editor open that took longer than this is reported in the status line
/// (issue #67).
pub const REPORT_AFTER: Duration = Duration::from_secs(2);

/// `last time 14 s` (whole seconds from 10 s up, one decimal below): how long the plug-in took to
/// load the last time, for the loading readout.
#[must_use]
pub fn last_time_text(took: Duration) -> String {
    let s = took.as_secs_f64();
    if s >= 10.0 { format!("last time {} s", s.round()) } else { format!("last time {s:.1} s") }
}

/// The editor button while its window is on its way: `Opening… 3 s`.
#[must_use]
pub fn opening_text(took: Duration) -> String {
    format!("Opening… {} s", took.as_secs())
}

/// `Jup-8 V loaded in 14.1 s`, only for a load over [`REPORT_AFTER`].
#[must_use]
pub fn loaded_status(name: &str, total: Duration) -> Option<String> {
    (total > REPORT_AFTER).then(|| format!("{name} loaded in {}", transit_playback::seconds_text(total)))
}

/// `Jup-8 V editor opened in 3.2 s`, only for an open over [`REPORT_AFTER`].
#[must_use]
pub fn editor_opened_status(name: &str, total: Duration) -> Option<String> {
    (total > REPORT_AFTER).then(|| format!("{name} editor opened in {}", transit_playback::seconds_text(total)))
}

impl StudioApp {
    /// How long the plug-in type took to load the last time (a preference), if it ever did.
    #[must_use]
    pub fn last_load_time(&self, plugin: &str) -> Option<Duration> {
        self.ui.plugin_load_ms.get(plugin).map(|ms| Duration::from_millis(*ms))
    }

    /// Takes what the player timed since the last frame (issue #67): each plug-in taken into a
    /// plan has its load time remembered per type, and a load or an editor open over
    /// [`REPORT_AFTER`] goes to the status line, once.
    pub(crate) fn note_plugin_timings(&mut self) {
        let Some(player) = &self.player else { return };
        let loaded = player.take_loaded();
        let opened = player.take_editor_opened();
        for l in loaded {
            self.ui.plugin_load_ms.insert(l.id, u64::try_from(l.total.as_millis()).unwrap_or(u64::MAX));
            if let Some(line) = loaded_status(l.name, l.total) {
                self.status.set(line);
            }
        }
        for o in opened {
            if let Some(line) = editor_opened_status(o.name, o.report.total()) {
                self.status.set(line);
            }
        }
    }
}

#[cfg(test)]
mod save_path_tests {
    use super::*;

    /// #487: a dot in the confirmed name is part of the name; the extension is appended (kept
    /// when the name ends in it, in any case) and an existing file is never replaced unasked.
    #[test]
    fn save_as_appends_the_extension_to_a_dotted_name() {
        let dir = transit_test_support::TestDir::created("save-path");
        let ext = Some("vstpreset");
        assert_eq!(save_path(dir.join("Bass v1.5"), ext), dir.join("Bass v1.5.vstpreset"));
        assert_eq!(save_path(dir.join("Bass v1.2"), ext), dir.join("Bass v1.2.vstpreset"));
        assert_eq!(save_path(dir.join("Pad.VSTPRESET"), ext), dir.join("Pad.VSTPRESET"), "kept: the dialog confirmed it");
        std::fs::write(dir.join("Bass v1.5.vstpreset"), b"x").unwrap();
        assert_eq!(save_path(dir.join("Bass v1.5"), ext), dir.join("Bass v1.5 2.vstpreset"), "never replaced unasked");
        assert_eq!(save_path(dir.join("Plain"), None), dir.join("Plain"));
    }
}
