//! Issue #574, through a device-free Player and an inline plug-in host with a fake hosted plug-in
//! whose state the session cannot see: a change it reports marks the session modified (save
//! question, autosave), a change it does not report is caught by the save question, and an undo
//! of a removal, a track deletion, an instrument replacement or a redo brings the plug-in back with
//! the state it had at that moment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{Dialog, Services};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use transit_dsp::{Plugin, PluginEditor, PluginStateReader};
use transit_playback::PluginTestHooks;
use transit_plugin_host::{Config, Host};

const ID: &str = "clap:test.state574";

/// One fake instance's state as the plug-in holds it, and its "state changed" notice.
#[derive(Default)]
struct Live {
    state: Mutex<Vec<u8>>,
    changed: AtomicBool,
    /// Its state read does not answer within the save deadline (a modal dialog, a stuck call).
    busy: AtomicBool,
    /// It has no editor handle (a CLAP plug-in without a GUI): it reports through its state handle.
    headless: AtomicBool,
    /// Its state bytes differ on every read with nothing done to it: the read count appended as
    /// text (as a timestamp or an id would; its length grows past read 9), and how many reads it
    /// answered.
    drifting: AtomicBool,
    reads: AtomicU64,
    /// Fixed-position noise: the state is padded to [`NOISE_LEN`] bytes and the bytes at
    /// [`NOISE_AT`] differ on every read.
    noise: AtomicBool,
    /// A change elsewhere: when not 0, this byte at [`ELSEWHERE_AT`] (padded as for noise), as a
    /// change the user made in the plug-in's own window that it does not report.
    elsewhere: AtomicU8,
    /// Every byte of the (padded) state differs on every read.
    wild: AtomicBool,
    /// Its editor handle reports its window open (the window itself is not made).
    editor_open: AtomicBool,
}

/// The padded length of a noisy fake's state, its noise positions and its "elsewhere" byte.
const NOISE_LEN: usize = 1024;
const NOISE_AT: [usize; 3] = [600, 601, 900];
const ELSEWHERE_AT: usize = 700;

impl Live {
    fn set(&self, bytes: &[u8]) {
        bytes.clone_into(&mut self.state.lock().unwrap());
    }
}

/// The instances made so far, newest last, with the stored state each was made with.
#[derive(Default)]
struct Made {
    instances: Mutex<Vec<(Option<Vec<u8>>, Arc<Live>)>>,
    /// Instances made from now on have no editor handle.
    headless: AtomicBool,
}

impl Made {
    fn count(&self) -> usize {
        self.instances.lock().unwrap().len()
    }
    fn last(&self) -> (Option<Vec<u8>>, Arc<Live>) {
        let list = self.instances.lock().unwrap();
        let (state, live) = list.last().expect("an instance was made");
        (state.clone(), Arc::clone(live))
    }
}

/// A gain whose state is `live` (the stored state at creation, else "factory").
struct Fake {
    inner: Box<dyn Plugin>,
    live: Arc<Live>,
}

impl Plugin for Fake {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, max: usize, ch: usize) {
        self.inner.prepare(sr, max, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.inner.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.live.set(data);
        true
    }
    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        if self.live.headless.load(Ordering::Relaxed) {
            return None;
        }
        Some(Box::new(Editor { live: Arc::clone(&self.live) }))
    }
    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        Some(Box::new(Reader { live: Arc::clone(&self.live) }))
    }
}

/// The fake's state handle; a busy fake does not answer within a deadline.
struct Reader {
    live: Arc<Live>,
}

impl PluginStateReader for Reader {
    fn save_state(&mut self) -> Option<Vec<u8>> {
        let live = &self.live;
        let mut bytes = live.state.lock().unwrap().clone();
        let n = live.reads.fetch_add(1, Ordering::Relaxed) + 1;
        if live.drifting.load(Ordering::Relaxed) {
            bytes.extend_from_slice(format!(" read {n}").as_bytes());
        }
        let (noise, elsewhere, wild) =
            (live.noise.load(Ordering::Relaxed), live.elsewhere.load(Ordering::Relaxed), live.wild.load(Ordering::Relaxed));
        if noise || elsewhere != 0 || wild {
            bytes.resize(bytes.len().max(NOISE_LEN), 0);
        }
        if noise {
            // 37 is odd, so every noise byte differs from the last read's.
            for (k, at) in NOISE_AT.into_iter().enumerate() {
                bytes[at] = (n as u8).wrapping_mul(37).wrapping_add(k as u8 * 101);
            }
        }
        if elsewhere != 0 {
            bytes[ELSEWHERE_AT] = elsewhere;
        }
        if wild {
            for (i, b) in bytes.iter_mut().enumerate() {
                *b ^= (n as u8).wrapping_add(i as u8);
            }
        }
        Some(bytes)
    }
    fn save_state_within(&mut self, _busy: Duration) -> Result<Option<Vec<u8>>, transit_dsp::StateBusy> {
        if self.live.busy.load(Ordering::Relaxed) {
            return Err(transit_dsp::StateBusy);
        }
        Ok(self.save_state())
    }
    fn take_state_changed(&mut self) -> bool {
        self.live.changed.swap(false, Ordering::Relaxed)
    }
    /// A live load (a preset recall, a restore after undo or redo): the plug-in takes the state.
    fn load_state(&mut self, data: &[u8]) -> Option<transit_dsp::LoadedValues> {
        self.live.set(data);
        Some(Vec::new())
    }
}

/// A headless editor handle that passes on the fake's notice; closed unless the test says its
/// window is open.
struct Editor {
    live: Arc<Live>,
}

impl PluginEditor for Editor {
    fn has_gui(&self) -> bool {
        false
    }
    fn open(&mut self) -> Result<(), String> {
        Err("no window".into())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        self.live.editor_open.load(Ordering::Relaxed)
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn take_state_changed(&mut self) -> bool {
        self.live.changed.swap(false, Ordering::Relaxed)
    }
}

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    made: Arc<Made>,
    t: TrackId,
    /// The device-free player, whose "audio callback" each frame runs; otherwise the audio side
    /// runs on its own thread.
    stepped: bool,
}

/// An app whose track `t` holds the fake (`instrument`: as its instrument on an instrument track,
/// else as insert 1 of an audio track), loaded, its state stored and the session clean, as after
/// a save.
fn rig(instrument: bool) -> Rig {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    rig_with(engine, player, true, instrument)
}

/// [`rig`] on `player`, which runs the audio side by itself unless `stepped`.
fn rig_with(engine: transit_engine::Engine, player: transit_playback::Player, stepped: bool, instrument: bool) -> Rig {
    let now = Instant::now();
    let made = Arc::new(Made::default());
    let m = Arc::clone(&made);
    player.set_plugin_test_hooks(PluginTestHooks {
        host: Host::new(Config { inline: true, ..Config::default() }),
        factory: Arc::new(move |spec: &transit_mix::InstanceSpec| {
            let live = Arc::new(Live::default());
            live.set(spec.state.as_deref().unwrap_or(b"factory"));
            live.headless.store(m.headless.load(Ordering::Relaxed), Ordering::Relaxed);
            m.instances.lock().unwrap().push((spec.state.as_deref().map(<[u8]>::to_vec), Arc::clone(&live)));
            transit_mix::create_instance("gain", None, 48_000.0, 512, spec.ch)
                .map(|n| transit_mix::NewInstance { plugin: Box::new(Fake { inner: n.plugin, live }), ..n })
        }),
        deferred: Arc::new(|id: &str| id == ID),
        clock: Arc::new(move || now),
        slow_after: Duration::from_secs(10),
    });
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    let kind = if instrument { "instrument" } else { "audio" };
    let r = app.run("track.new", json!({"kind": kind})).unwrap();
    let t = TrackId(r["tracks"][0].as_u64().unwrap());
    let tr = app.engine.session_mut().track_mut(t).unwrap();
    if instrument {
        tr.instrument = Some(transit_model::Insert::new(ID));
    } else {
        tr.mixer.inserts[0] = Some(transit_model::Insert::new(ID));
    }
    let mut r = Rig { app, ctx: egui::Context::default(), made, t, stepped };
    r.until_loaded(1);
    r.app.capture_plugin_states().unwrap();
    r.app.engine.mark_clean();
    // The capture stored a state: a new document, which the player confirms in a few frames.
    r.until_loaded(1);
    assert_eq!(r.stored(instrument).as_deref(), Some(&b"factory"[..]), "the session stores the plug-in's state");
    assert!(!r.app.unsaved_changes(), "clean after the save");
    r
}

impl Rig {
    /// One frame of the app, the device-free player's "audio callback" first.
    fn frame(&mut self) {
        if self.stepped {
            self.app.player.as_ref().unwrap().step_device_free();
        } else {
            // The audio side runs by itself: pace the frames so it gets a turn (the waits end on
            // its handshake, bounded by the shared stall guard, not by a frame count: [`Self::until`]).
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut out = self.ctx.run_ui(egui::RawInput::default(), |ui| self.app.logic(ui.ctx()));
        out.textures_delta.clear();
    }

    /// Frames until `ready` holds; `failed` says what did not happen. A stepped rig runs its audio
    /// side inside its frames, so 200 frames bound the wait. Otherwise the audio side is the
    /// player's own thread, which a loaded machine may leave unscheduled for any number of frames
    /// (the plan, and with it the hosted instance, waits for that thread's first callbacks): the
    /// wait ends on the state the thread produces, and only the shared stall guard ends it
    /// otherwise.
    fn until(&mut self, ready: impl Fn(&Self) -> bool, failed: impl Fn(&Self) -> String) {
        if self.stepped {
            for _ in 0..200 {
                self.frame();
                if ready(self) {
                    return;
                }
            }
            panic!("{}", failed(self));
        }
        // timing: stall-bound the device-free player's own audio thread takes the plans (these tests prove the wait for that thread: a save waits for the plan it applies); success always needs the awaited state
        let deadline = transit_rt::testing::stall::deadline();
        loop {
            self.frame();
            if ready(self) {
                return;
            }
            if Instant::now() >= deadline {
                transit_rt::testing::stall::stalled(&failed(self));
            }
        }
    }

    /// Frames until `n` instances were made and the newest is in the plan.
    fn until_loaded(&mut self, n: usize) {
        self.until(
            |r| {
                let player = r.app.player.as_ref().unwrap();
                let loaded = player.live_name(r.t, 0).is_some() || player.live_name(r.t, transit_mix::INSTRUMENT_SLOT).is_some();
                r.made.count() >= n && loaded && player.plays(&r.app.engine.session_arc())
            },
            |r| format!("instance {n} did not load (made {})", r.made.count()),
        );
    }

    /// Frames until `n` instances were made and `ready` holds.
    fn wait_made(&mut self, n: usize, ready: impl Fn(&StudioApp) -> bool) {
        self.until(|r| r.made.count() >= n && ready(&r.app), |r| format!("instance {n} was not made (made {})", r.made.count()));
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame();
        }
    }

    /// The state the session stores for the fake.
    fn stored(&self, instrument: bool) -> Option<Vec<u8>> {
        let tr = self.app.engine.session().track(self.t)?;
        let ins = if instrument { tr.instrument.as_ref() } else { tr.mixer.inserts[0].as_ref() };
        ins?.state_bytes()
    }
}

/// Expected (1): a change the plug-in reports (a patch loaded in its own browser, no parameter
/// event) marks the session modified at once; Quit asks to save; the autosave due within two
/// minutes runs and carries the new state.
#[test]
fn a_reported_plugin_state_change_marks_the_session_modified_and_is_autosaved() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"patch B");
    live.changed.store(true, Ordering::Relaxed);
    r.frames(2);
    assert!(r.app.engine.is_dirty(), "the plug-in's own change is unsaved work");
    let dir = transit_test_support::TestDir::new("state574-autosave");
    r.app.autosave_dir = Some(dir.join("Autosave"));
    r.app.last_autosave = Instant::now().checked_sub(Duration::from_secs(121));
    r.app.autosave();
    // Let go of the folder, as the app does when the session closes with unsaved changes.
    r.app.release_autosave(true);
    // The writer thread lets go of the folder's lock when it takes the close; wait for it (a flush
    // answers after every job handed over before it). Reading at once raced the writer: under load
    // the lock was still held and the folder was not yet a leftover (seen on Linux).
    r.app.autosaver.as_ref().expect("the timed autosave made the writer").flush().expect("the close was taken");
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "the two-minute autosave ran");
    let mut back = transit_engine::Engine::default();
    transit_engine::autosave::recover(&mut back, &left[0]).unwrap();
    let state = back.session().track(r.t).and_then(|t| t.mixer.inserts[0].as_ref()).and_then(transit_model::Insert::state_bytes);
    assert_eq!(state.as_deref(), Some(&b"patch B"[..]), "the autosave holds the plug-in's new state");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "Quit asks to save");
}

/// A capture that reads the state the session already holds leaves the document as it is (no new
/// revision), so another capture right after it is not refused as still updating.
#[test]
fn a_capture_of_unchanged_states_leaves_the_document_alone() {
    let mut r = rig(false);
    let (doc, rev) = (r.app.engine.session_arc(), r.app.engine.revision);
    r.app.capture_plugin_states().unwrap();
    assert!(Arc::ptr_eq(&doc, &r.app.engine.session_arc()), "the same document");
    assert_eq!(r.app.engine.revision, rev);
    let (_, live) = r.made.last();
    live.set(b"changed");
    r.app.capture_plugin_states().unwrap();
    assert_eq!(r.stored(false).as_deref(), Some(&b"changed"[..]), "a changed state is stored");
}

/// A notice from a plug-in of the session being replaced does not mark the new session modified.
#[test]
fn a_notice_from_the_replaced_session_does_not_mark_the_new_one() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.changed.store(true, Ordering::Relaxed);
    r.app.run("session.new", json!({})).unwrap();
    r.frames(4);
    assert!(!r.app.engine.is_dirty(), "the new session is clean");
}

/// A change the plug-in does not report is still caught by the save question: its live state is
/// read first.
#[test]
fn an_unreported_plugin_state_change_is_caught_by_the_save_question() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"patch C");
    r.frames(2);
    assert!(!r.app.engine.is_dirty(), "nothing told the session");
    r.app.run_or_ask("app.quit", json!({}));
    assert!(matches!(r.app.dialog, Some(Dialog::SaveChanges { .. })), "Quit asks to save");
    assert_eq!(r.stored(false).as_deref(), Some(&b"patch C"[..]), "the question read the live state");
}

/// Expected (2): remove the device, Undo: the plug-in comes back with the state it had at the
/// removal, not the state of the last save.
#[test]
fn undo_of_a_device_removal_restores_the_state_at_the_removal() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"edited");
    let t = r.t;
    r.app.remove_device(t, 0).unwrap();
    r.frames(2);
    r.app.run("edit.undo", json!({})).unwrap();
    r.until_loaded(2);
    let (made_with, live) = r.made.last();
    assert_eq!(made_with.as_deref(), Some(&b"edited"[..]), "made again with the state at the removal");
    assert_eq!(*live.state.lock().unwrap(), b"edited");
}

/// Expected (2) for a track deletion.
#[test]
fn undo_of_a_track_deletion_restores_the_state_at_the_deletion() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"edited");
    let t = r.t;
    r.app.delete_tracks(&[t]).unwrap();
    r.frames(2);
    r.app.run("edit.undo", json!({})).unwrap();
    r.until_loaded(2);
    assert_eq!(r.made.last().0.as_deref(), Some(&b"edited"[..]), "made again with the state at the deletion");
}

/// Expected (2) for an instrument replaced by another.
#[test]
fn undo_of_an_instrument_replacement_restores_the_state_at_the_replacement() {
    let mut r = rig(true);
    let (_, live) = r.made.last();
    live.set(b"edited");
    let t = r.t;
    r.app.set_instrument(t, crate::macro_osc_panel::MACRO_OSC).unwrap();
    r.frames(2);
    r.app.run("edit.undo", json!({})).unwrap();
    r.until_loaded(2);
    assert_eq!(r.made.last().0.as_deref(), Some(&b"edited"[..]), "made again with the state at the replacement");
}

/// Expected (2) for a group track's own device, which Ungroup deletes with the group track.
#[test]
fn undo_of_an_ungroup_restores_the_group_devices_state() {
    let mut r = rig(false);
    let t = r.t;
    let g = r.app.group_tracks(&[t]).unwrap();
    r.app.engine.session_mut().track_mut(g).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(ID));
    r.wait_made(2, |app| app.player.as_ref().unwrap().live_name(g, 0).is_some() && app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
    let (_, live) = r.made.last();
    live.set(b"grouped");
    r.app.ungroup(&[g]).unwrap();
    r.frames(2);
    r.app.run("edit.undo", json!({})).unwrap();
    r.wait_made(3, |_| true);
    assert_eq!(r.made.last().0.as_deref(), Some(&b"grouped"[..]), "made again with the state at the ungroup");
}

/// An undo that takes a plug-in away (the undo of its insertion), then Redo: it comes back with
/// the state it had when it was undone.
#[test]
fn redo_after_an_undo_that_removed_a_plugin_restores_its_state() {
    let mut r = rig(false);
    let t = r.t;
    // A second fake in insert 2, as one undo step.
    let before = r.app.engine.session_arc();
    r.app.engine.session_mut().track_mut(t).unwrap().mixer.inserts[1] = Some(transit_model::Insert::new(ID));
    r.app.engine.push_undo("Insert", before);
    for _ in 0..200 {
        r.frame();
        if r.made.count() == 2 && r.app.player.as_ref().unwrap().live_name(t, 1).is_some() {
            break;
        }
    }
    assert_eq!(r.made.count(), 2, "the second instance loaded");
    let (_, live) = r.made.last();
    live.set(b"tweaked");
    r.app.run("edit.undo", json!({})).unwrap();
    r.frames(2);
    r.app.run("edit.redo", json!({})).unwrap();
    for _ in 0..200 {
        r.frame();
        if r.made.count() == 3 {
            break;
        }
    }
    assert_eq!(r.made.last().0.as_deref(), Some(&b"tweaked"[..]), "made again with the state it had when undone");
}

/// #956: a duplicated track's plug-in starts with the settings the original has now, which the
/// session does not know yet, not with those of the last save.
#[test]
fn a_duplicated_tracks_plugin_has_the_state_the_original_has_now() {
    let mut r = rig(false);
    let (_, live) = r.made.last();
    live.set(b"tweaked");
    let reply = r.app.run("track.duplicate", json!({"tracks": [r.t.0]})).unwrap();
    let copy = TrackId(reply["tracks"][0].as_u64().unwrap());
    let stored = r.app.engine.session().track(copy).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(stored.as_deref(), Some(&b"tweaked"[..]));
}

/// The predicate: which commands may drop a hosted device. Built-ins have no state to lose.
#[test]
fn only_changes_that_drop_a_hosted_device_capture_first() {
    let mut app = crate::tests::app();
    let r = app.run("track.new", json!({"kind": "audio", "count": 2})).unwrap();
    let (a, b) = (r["tracks"][0].as_u64().unwrap(), r["tracks"][1].as_u64().unwrap());
    app.engine.session_mut().track_mut(TrackId(a)).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new(ID));
    app.engine.session_mut().track_mut(TrackId(b)).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("eq7"));
    let r = app.run("track.new", json!({"kind": "instrument"})).unwrap();
    let c = r["tracks"][0].as_u64().unwrap();
    app.engine.session_mut().track_mut(TrackId(c)).unwrap().instrument = Some(transit_model::Insert::new(ID));
    for (id, p, drops) in [
        // Track `c` hosts its instrument.
        ("instrument.external", json!({"track": c, "return": "In 1"}), true),
        ("mix.sampler_new_patch", json!({"track": c}), true),
        ("mix.instrument", json!({"track": c, "plugin": "macro_oscillator"}), true),
        ("track.delete", json!({"tracks": [a]}), true),
        ("track.delete", json!({"tracks": [b]}), false),
        // A copy of a track is made from its stored state.
        ("track.duplicate", json!({"tracks": [a]}), true),
        ("track.duplicate", json!({"tracks": [b]}), false),
        ("track.copy", json!({"tracks": [a]}), true),
        ("track.copy", json!({"tracks": [b]}), false),
        ("mix.insert_remove", json!({"track": a, "slot": 0}), true),
        ("mix.insert_remove", json!({"track": b, "slot": 0}), false),
        ("mix.insert", json!({"track": a, "slot": 0, "plugin": "eq7"}), true),
        ("mix.insert", json!({"track": a, "slot": "a", "plugin": "eq7"}), true),
        ("mix.insert", json!({"track": a, "slot": 1, "plugin": "eq7"}), false),
        ("mix.insert_remove", json!({"track": a, "slot": 1}), false),
        ("mix.insert", json!({"track": a, "plugin": "eq7"}), false),
        // Track `a` hosts an insert, not an instrument: replacing its instrument drops nothing hosted.
        ("mix.instrument", json!({"track": a, "plugin": "macro_oscillator"}), false),
        ("mix.mute", json!({"track": a}), false),
        ("track.change_width", json!({"tracks": [a], "format": "mono"}), true),
        ("track.change_width", json!({"tracks": [b], "format": "mono"}), false),
        ("track.load_preset", json!({"tracks": [a], "path": "x.tpreset"}), true),
        ("track.load_preset", json!({"tracks": [b], "path": "x.tpreset"}), false),
        // Track `a` hosts an insert, not an instrument.
        ("instrument.external", json!({"track": a, "return": "In 1"}), false),
        ("mix.sampler_new_patch", json!({"track": a}), false),
        // Undoing the new tracks would take the hosted insert away with them.
        ("edit.undo", json!({}), true),
    ] {
        assert_eq!(app.drops_live_state(id, &p), drops, "{id} {p}");
    }
    let with = app.engine.session_arc();
    let mut without = (*with).clone();
    without.track_mut(TrackId(a)).unwrap().mixer.inserts[0] = None;
    assert!(drops_hosted(&with, &without));
    assert!(!drops_hosted(&without, &with));
}

#[path = "state_guard_round2_tests.rs"]
mod round2;

#[path = "state_guard_round3_tests.rs"]
mod round3;

#[path = "state_guard_midi_tests.rs"]
mod midi;

#[path = "state_guard_preset_tests.rs"]
mod preset;

#[path = "state_guard_saved_tests.rs"]
mod saved;

#[path = "state_guard_close_tests.rs"]
mod close;

#[path = "state_guard_dead_output_tests.rs"]
mod dead_output;
