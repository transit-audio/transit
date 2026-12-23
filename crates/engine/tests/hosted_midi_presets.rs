//! ADR 0064 slice HM5 through the engine: the command engine's plug-in preset commands address a
//! hosted MIDI effect stage by its MIDI slot (`"midi1"`, 8.5), and a realtime mix engine plays the
//! session with the real VST3 and CLAP adapters and their fixture generators in that slot.
//!
//! A recall is made as the studio makes one (`plugin_header.rs`): the live state stored first, the
//! preset's state loaded into the live instance through its state reader (the plug-in's remote load
//! path), then `plugin.preset_load` with the values the plug-in reported; the mix then adopts the
//! session the command left. Each stage instance is made by the production factory path
//! (`create_instance_for`); the instrument is a recorder of what reaches it on the timeline. The
//! fixtures' own records (their kept script, read through the state reader) show their state.
//! Expected values are written from the record.
// Its own test binary: it registers plug-in fixtures in the process-wide host registry (`add_search_dir`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use transit_dsp::event::{Message, PluginEvent};
use transit_dsp::{Plugin, PluginStateReader};
use transit_engine::Engine;
use transit_mix::{
    Adoption, CompileMode, DeviceGeneration, EngineEpoch, EventLimits, INSTRUMENT_SLOT, InstanceSpec, MixEngine, NewInstance, PlanCompiler,
    PlanGeneration, PlanLimits, RenderTarget, SlotGen, midi_fx_of_slot, midi_fx_slot,
};
use transit_model::{ChannelFormat, Insert, MidiEffectSlot, Session, TrackId, TrackKind, b64};

const SR: u32 = 48_000;
const MAX_BLOCK: usize = 512;
const SIZES: [usize; 2] = [64, 512];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Vst3,
    Clap,
}

const FORMATS: [Format; 2] = [Format::Vst3, Format::Clap];

fn tmp() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

/// Installs the "notes" fixture build of `format` once per binary (built `--locked`) and returns
/// the "Fixture Notes" class id.
fn generator(format: Format) -> String {
    static CACHE: OnceLock<Mutex<Vec<(Format, String)>>> = OnceLock::new();
    let mut c = CACHE.get_or_init(Mutex::default).lock().unwrap();
    if let Some((_, id)) = c.iter().find(|(f, _)| *f == format) {
        return id.clone();
    }
    let dir: PathBuf = tmp().join(format!("hm5-{format:?}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let args = ["--locked", "--features", "notes"];
    let found: Vec<(String, String)> = match format {
        Format::Vst3 => {
            transit_test_support::fixtures::install_vst3_named(tmp(), &args, "hm5-vst3-notes-target", &dir, "Fixture");
            // Registered first: an id the registry does not know would make `create` scan the machine.
            assert!(transit_vst3_host::add_search_dir(&dir) > 0);
            transit_vst3_host::scan_paths(&[dir]).into_iter().map(|d| (d.name, d.id)).collect()
        }
        Format::Clap => {
            transit_clap_host::set_scan_extra_dirs_only(true);
            transit_test_support::fixtures::install_clap_named(tmp(), &args, "hm5-clap-notes-target", &dir, "Notes");
            assert!(transit_clap_host::add_search_dir(&dir) > 0);
            transit_clap_host::scan_paths(&[dir]).into_iter().map(|d| (d.name, d.id)).collect()
        }
    };
    let id = found.into_iter().find(|(n, _)| n == "Fixture Notes").unwrap_or_else(|| panic!("{format:?} Fixture Notes")).1;
    c.push((format, id.clone()));
    id
}

/// The tests of this binary run one at a time (the hosts' registries and instances are shared).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

type Heard = Arc<Mutex<Vec<(u64, PluginEvent)>>>;
type Readers = Arc<Mutex<Vec<Box<dyn PluginStateReader>>>>;

/// The instrument: writes down every event at its place on the timeline.
struct Recorder {
    pos: i64,
    heard: Heard,
}

impl Plugin for Recorder {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn set_transport(&mut self, t: &transit_dsp::Transport) {
        self.pos = t.samples;
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.heard.lock().unwrap().push((u64::try_from(self.pos).unwrap() + u64::from(offset), *ev));
        true
    }
}

/// The plan's factory: a MIDI effect stage through the production path (collection on, the slot's
/// stored state restored, prepared), its state reader kept; the instrument a recorder.
fn factory(heard: &Heard, readers: &Readers) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> + use<> {
    let (heard, readers) = (Arc::clone(heard), Arc::clone(readers));
    move |spec: &InstanceSpec, _| {
        if midi_fx_of_slot(spec.slot).is_some() {
            let mut n = transit_mix::create_instance_for(spec, SR as f32, MAX_BLOCK, || {})?;
            assert!(!n.refused_state, "{}: the stored state was refused", spec.id);
            if let Some(r) = n.plugin.state_reader() {
                readers.lock().unwrap().push(r);
            }
            Some(n)
        } else if spec.slot == INSTRUMENT_SLOT {
            Some(NewInstance { plugin: Box::new(Recorder { pos: 0, heard: Arc::clone(&heard) }), refused_state: false })
        } else {
            None
        }
    }
}

type Note = (u64, &'static str, u8, u8, u8, i32);

/// A realtime engine playing the engine's session from frame 0, adopting each session it is given.
struct Rig {
    mix: MixEngine,
    comp: PlanCompiler,
    generation: PlanGeneration,
    heard: Heard,
    readers: Readers,
    pos: i64,
    out: Vec<Vec<f32>>,
}

impl Rig {
    fn new(s: &Session) -> Rig {
        let target = RenderTarget { device: DeviceGeneration(7), sample_rate: SR, max_block: MAX_BLOCK as u32, out_channels: 0, in_channels: 0 };
        let mix = MixEngine::realtime_with_events(target, EngineEpoch::FIRST, EventLimits::default());
        let comp = PlanCompiler::new(target, PlanLimits::default());
        let mut r = Rig {
            mix,
            comp,
            generation: PlanGeneration::EMPTY,
            heard: Arc::default(),
            readers: Arc::default(),
            pos: 0,
            out: vec![vec![0.0; MAX_BLOCK]; 2],
        };
        r.adopt(s);
        r
    }

    /// Compiles `s` as an update of the playing plan and adopts it between blocks, as the player
    /// does after a command changed the document.
    fn adopt(&mut self, s: &Session) {
        self.generation = self.generation.checked_next().unwrap();
        let mut make = factory(&self.heard, &self.readers);
        let mut env = self.comp.compile_with_mode(Arc::new(s.clone()), self.comp.active(), self.generation, CompileMode::Update, &mut make).unwrap();
        assert_eq!(self.mix.adopt_plan(&mut env), Adoption::Adopted);
        self.comp.reclaim(env);
    }

    /// Renders blocks of `size` (the last one shorter) until `end`.
    fn run_until(&mut self, end: u64, size: usize) {
        while (self.pos as u64) < end {
            let n = usize::try_from(end - self.pos as u64).unwrap().min(size);
            self.mix.render_active(self.pos, n, &mut self.out);
            self.pos += n as i64;
        }
    }

    /// The stage instances the plans made so far.
    fn instances(&self) -> usize {
        self.readers.lock().unwrap().len()
    }

    /// The live state of the stage's instance, as a state job reads it.
    fn state(&self) -> Vec<u8> {
        self.readers.lock().unwrap()[0].save_state().unwrap()
    }

    /// Loads `state` into the stage's live instance through its state reader (the remote load path
    /// a preset recall takes): the values the plug-in reports after it.
    fn load(&self, state: &[u8]) -> transit_dsp::LoadedValues {
        self.readers.lock().unwrap()[0].load_state(state).expect("the plug-in takes the state")
    }

    fn notes(&self) -> Vec<Note> {
        self.heard
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(f, e)| match e.message {
                Message::NoteOn { key, velocity, .. } => Some((*f, "on", e.channel, key, velocity, e.note_id)),
                Message::NoteOff { key, velocity, .. } => Some((*f, "off", e.channel, key, velocity, e.note_id)),
                _ => None,
            })
            .collect()
    }
}

/// A fixture record as text: the CLAP state, or the VST3 component state of the container.
fn text(format: Format, blob: &[u8]) -> String {
    let bytes = match format {
        Format::Vst3 => transit_vst3_host::preset::split_state(blob).unwrap().0.to_vec(),
        Format::Clap => blob.to_vec(),
    };
    String::from_utf8(bytes).unwrap()
}

/// A kept script on the timeline (`FRESH` first, so a live load replaces the script it meets): one
/// note of `key` and id `id` from `on` to `off`, velocity 0.5. The CLAP generator's readable output
/// is port 1, the VST3 one's bus 0.
fn script(format: Format, key: u8, id: i32, on: u64, off: u64) -> String {
    let port = if format == Format::Clap { 1 } else { 0 };
    format!("FRESH;KEEP;TAT {on} on {port} 0 {key} {id} 0.5;TAT {off} off {port} 0 {key} {id} 0")
}

/// A command engine holding an instrument track whose MIDI effect chain is the generator of
/// `format` with `state` (a session as opened, before any command).
fn engine(format: Format, state: &str) -> (Engine, TrackId, String) {
    let id = generator(format);
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new("macro_oscillator"));
    let mut fx = MidiEffectSlot::new(id.clone());
    fx.set_state_bytes(state.as_bytes());
    tr.midi_effects.push(fx);
    let mut e = Engine::default();
    e.replace_session(s);
    (e, t, id)
}

fn stored(e: &Engine, t: TrackId) -> Option<Vec<u8>> {
    e.session().track(t)?.midi_effects.first()?.state_bytes()
}

fn values_json(values: &transit_dsp::LoadedValues) -> Value {
    Value::Object(values.iter().filter(|(_, v)| v.is_finite()).map(|(id, v)| (id.clone(), json!(v))).collect())
}

/// A preset folder of this test's own under the target's scratch root (never the settings folder).
fn preset_root(tag: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::in_dir(tmp(), tag);
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// The recall as the studio makes it, after the live state was stored: the preset file's state
/// loaded live, then `plugin.preset_load` with the values the plug-in reported; the mix adopts the
/// session the command left.
fn recall(e: &mut Engine, r: &mut Rig, t: TrackId, plugin: &str, path: &Path) -> Value {
    let file = transit_engine::io::presets::read(path, plugin).unwrap();
    let values = r.load(&file);
    let res = e
        .execute("plugin.preset_load", &json!({"track": t.0, "slot": "midi1", "path": path.to_string_lossy(), "params": values_json(&values)}))
        .unwrap();
    r.adopt(e.session());
    res
}

#[test]
fn a_stages_preset_saved_through_its_midi_slot_and_loaded_back_restores_its_state_in_one_undo_step() {
    let _s = serial();
    for format in FORMATS {
        // The state saved: a note of key 67 from 1500 to 1800; the state the session opens with,
        // and the one the plug-in moves to before the recall: a note of key 48 at the same frames.
        let (saved, other) = (script(format, 67, 31, 1500, 1800), script(format, 48, 41, 1500, 1800));
        for size in SIZES {
            let what = format!("{format:?} block {size}");
            let (mut e, t, plugin) = engine(format, &other);
            let root = preset_root(&format!("hm5-saved-{format:?}-{size}"));
            let path = transit_engine::presets::path(&root, &plugin, "Saved").unwrap();
            let mut r = Rig::new(e.session());
            r.run_until(256, size);
            // The plug-in takes another state of its own (a patch picked in its editor): the slot's
            // stored state is not its live state any more.
            r.load(saved.as_bytes());
            r.run_until(384, size);
            // The save through the MIDI slot address: the live state, as the state job reads it.
            let live = r.state();
            assert_eq!(text(format, &live), saved, "{what}: the fixture's state is its kept script");
            let steps = e.undo_history().len();
            let res = e
                .execute("plugin.preset_save", &json!({"track": t.0, "slot": "midi1", "path": path.to_string_lossy(), "state": b64::encode(&live)}))
                .unwrap();
            assert_eq!(res["name"], "Saved", "{what}");
            assert_eq!(e.undo_history().len(), steps, "{what}: a save is not undoable");
            let file = std::fs::read(&path).unwrap();
            let magic: &[u8] = if format == Format::Vst3 { b"VST3" } else { b"TRCLAPPR" };
            assert_eq!(&file[..magic.len()], magic, "{what}: the format's preset file");
            assert_eq!(transit_engine::io::presets::read(&path, &plugin).unwrap(), live, "{what}: the file holds the live state");
            assert_eq!(stored(&e, t), Some(live.clone()), "{what}: the save stores the state on the slot");
            // The plug-in moves on (its state loaded live, then captured onto the slot as a save
            // would): the state before the recall, which its undo returns to.
            r.load(other.as_bytes());
            let moved = r.state();
            assert_eq!(text(format, &moved), other, "{what}");
            e.execute("mix.insert_state", &json!({"track": t.0, "slot": "midi1", "state": b64::encode(&moved)})).unwrap();
            r.adopt(e.session());
            r.run_until(512, size);
            // The recall: one undo step that stores the preset's state on the slot.
            let res = recall(&mut e, &mut r, t, &plugin, &path);
            assert_eq!(b64::decode(res["state"].as_str().unwrap()).unwrap(), live, "{what}: the preset's state");
            assert_eq!(res["name"], "Saved", "{what}");
            assert_eq!(e.undo_history().len(), steps + 1, "{what}: the recall is one undo step");
            assert_eq!(e.undo_label(), Some("Load Preset"), "{what}");
            assert_eq!(stored(&e, t), Some(live.clone()), "{what}: the slot stores the preset's state");
            assert!(e.take_state_restores().is_empty(), "{what}: the recall itself needs no live restore (the caller loaded it live)");
            // The plug-in plays the saved state again, on the same instance.
            r.run_until(2048, size);
            assert_eq!(text(format, &r.state()), saved, "{what}: the live state is the saved one");
            assert_eq!(r.notes(), vec![(1500, "on", 0, 67, 64, 0), (1800, "off", 0, 67, 0, 0)], "{what}: the saved state plays");
            assert_eq!(r.instances(), 1, "{what}: one instance throughout (the recall loaded it live)");
            // Undo returns the slot to the state before the recall and asks for it to go live (the
            // stage's key in the mix); Redo brings the preset back the same way.
            let key = (t, midi_fx_slot(0).unwrap());
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(stored(&e, t), Some(moved.clone()), "{what}: undo");
            assert_eq!(e.take_state_restores(), vec![key], "{what}: undo loads the stored state live");
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(stored(&e, t), Some(live.clone()), "{what}: redo");
            assert_eq!(e.take_state_restores(), vec![key], "{what}: redo loads the preset live");
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}

#[test]
fn a_recall_while_a_scripted_note_sounds_runs_a_barrier_that_ends_it() {
    let _s = serial();
    for format in FORMATS {
        // Sounding: a note of key 60 from 100, its own release scripted at 3000. The preset: a note
        // of key 72 from 2000 to 2500.
        let (sounding, preset) = (script(format, 60, 11, 100, 3000), script(format, 72, 21, 2000, 2500));
        for size in SIZES {
            let what = format!("{format:?} block {size}");
            // The preset file, saved through the MIDI slot address while the slot held it.
            let (mut e, t, plugin) = engine(format, &preset);
            let root = preset_root(&format!("hm5-barrier-{format:?}-{size}"));
            let path = transit_engine::presets::path(&root, &plugin, "Preset").unwrap();
            let blob = Rig::new(e.session()).state();
            assert_eq!(text(format, &blob), preset, "{what}");
            e.execute("plugin.preset_save", &json!({"track": t.0, "slot": "midi1", "path": path.to_string_lossy(), "state": b64::encode(&blob)}))
                .unwrap();
            e.execute("mix.insert_state", &json!({"track": t.0, "slot": "midi1", "state": b64::encode(sounding.as_bytes())})).unwrap();
            let mut r = Rig::new(e.session());
            r.run_until(1024, size);
            assert_eq!(r.notes(), vec![(100, "on", 0, 60, 64, 0)], "{what}: the note sounds");
            recall(&mut e, &mut r, t, &plugin, &path);
            r.run_until(4096, size);
            // Decision 6: the state load is a barrier at offset 0 of the next block, which ends the
            // sounding note; the plug-in's own release at 3000 never comes (its state was replaced),
            // and the preset's note plays with the next host id.
            let want = vec![(100, "on", 0, 60, 64, 0), (1024, "off", 0, 60, 0, 0), (2000, "on", 0, 72, 64, 1), (2500, "off", 0, 72, 0, 1)];
            assert_eq!(r.notes(), want, "{what}");
            assert_eq!(text(format, &r.state()), preset, "{what}: the live state is the preset's");
            assert_eq!(r.instances(), 1, "{what}: one instance throughout");
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
