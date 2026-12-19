//! Fake plug-ins for the host-thread tests: slow to create and to destroy, with an editor and a
//! state reader that record the thread they run on.
#![allow(dead_code, clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::Duration;
use transit_dsp::{Category, EditorHeader, HeaderAction, LoadedValues, Plugin, PluginEditor, PluginInfo, PluginStateReader};

pub static INFO: PluginInfo = PluginInfo {
    id: "clap:test.fake",
    name: "Fake",
    short_name: "Fake",
    category: Category::Other,
    params: &[],
    is_instrument: false,
    audiosuite: false,
    pages: &[],
};

/// What a fake did, and on which thread.
#[derive(Default)]
pub struct Log {
    pub calls: Mutex<Vec<(&'static str, ThreadId)>>,
    pub state: Mutex<Vec<u8>>,
    pub editor_params: Mutex<Vec<(String, f32)>>,
    /// The headers the editor was given (issue #68).
    pub headers: Mutex<Vec<EditorHeader>>,
    /// Header actions the editor reports on its next `take_header_actions`.
    pub actions: Mutex<Vec<HeaderAction>>,
    /// A live load of `b"hang"` waits on this until its sender is dropped.
    pub hang: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// The next editor open waits on this until its sender is dropped (issue #205).
    pub open_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// The plug-in's "state changed" notice, which the editor's next `take_state_changed` takes
    /// (issue #574).
    pub state_changed: std::sync::atomic::AtomicBool,
    /// The editor asks to be reopened on its next `take_reopen` (issue #153).
    pub reopen: std::sync::atomic::AtomicBool,
    /// The editor's opens fail from now on (as `editor_fails`, set while it lives).
    pub open_fails: std::sync::atomic::AtomicBool,
    /// Runs inside the editor's next close, on the host thread (issue #153: the UI's close
    /// requested while a reopen runs).
    pub on_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The next destruction waits in this hold before it is noted.
    pub destroy_hold: Mutex<Option<Arc<Hold>>>,
}

/// Plug-in code the test holds (E49: a handshake instead of a frame-time ceiling): a job or
/// destructor calls [`Hold::wait`] and stays there until [`Hold::release`], or until the shared
/// stall bound runs out. A caller that returns while the hold is still held provably did not wait
/// for that code: one that did would return only once the hold ran out ([`Hold::ran_out`]).
pub struct Hold {
    release: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    inside: std::sync::atomic::AtomicBool,
    ran_out: std::sync::atomic::AtomicBool,
}

impl Hold {
    pub fn new() -> Arc<Self> {
        let (release, gate) = std::sync::mpsc::channel();
        Arc::new(Self { release: Mutex::new(Some(release)), gate: Mutex::new(Some(gate)), inside: Default::default(), ran_out: Default::default() })
    }

    /// Called by the held code: waits until released (or the stall bound runs out).
    pub fn wait(&self) {
        let Some(gate) = self.gate.lock().unwrap().take() else { return };
        self.inside.store(true, std::sync::atomic::Ordering::SeqCst);
        if gate.recv_timeout(transit_rt::testing::stall::bound()) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            self.ran_out.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.inside.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn release(&self) {
        self.release.lock().unwrap().take();
    }

    /// The held code is inside its wait now.
    pub fn inside(&self) -> bool {
        self.inside.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The hold ran out before the test released it.
    pub fn ran_out(&self) -> bool {
        self.ran_out.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Log {
    pub fn note(&self, call: &'static str) {
        self.calls.lock().unwrap().push((call, std::thread::current().id()));
    }
    pub fn thread_of(&self, call: &str) -> Option<ThreadId> {
        self.calls.lock().unwrap().iter().find(|(c, _)| *c == call).map(|(_, t)| *t)
    }
}

pub struct Fake {
    pub log: Arc<Log>,
    pub destroy: Duration,
    pub editor_fails: bool,
    /// No editor handle at all (a CLAP plug-in without a GUI): only the state handle.
    pub no_editor: bool,
}

impl Fake {
    /// Sleeps `create` (a heavy plug-in's `initialize`), then returns the instance.
    pub fn make(log: &Arc<Log>, create: Duration, destroy: Duration) -> Box<dyn Plugin> {
        std::thread::sleep(create);
        log.note("create");
        Box::new(Fake { log: Arc::clone(log), destroy, editor_fails: false, no_editor: false })
    }

    /// [`Self::make`] without an editor handle.
    pub fn make_headless(log: &Arc<Log>) -> Box<dyn Plugin> {
        log.note("create");
        Box::new(Fake { log: Arc::clone(log), destroy: Duration::ZERO, editor_fails: false, no_editor: true })
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let hold = self.log.destroy_hold.lock().unwrap().take();
        if let Some(hold) = hold {
            hold.wait();
        }
        std::thread::sleep(self.destroy);
        self.log.note("destroy");
    }
}

impl Plugin for Fake {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for c in io.iter_mut() {
            for x in c.iter_mut().take(frames) {
                *x *= 0.5;
            }
        }
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.log.note("load_state");
        *self.log.state.lock().unwrap() = data.to_vec();
        true
    }
    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        if self.no_editor {
            return None;
        }
        Some(Box::new(FakeEditor { log: Arc::clone(&self.log), open: false, fails: self.editor_fails, sent: false }))
    }
    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        Some(Box::new(FakeState { log: Arc::clone(&self.log) }))
    }
}

/// The fake's state handle: the state is the log's bytes; a live load reports one value, the
/// state's length.
pub struct FakeState {
    log: Arc<Log>,
}

impl PluginStateReader for FakeState {
    fn take_state_changed(&mut self) -> bool {
        self.log.state_changed.swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.log.note("save_state");
        Some(self.log.state.lock().unwrap().clone())
    }
    fn load_state(&mut self, data: &[u8]) -> Option<LoadedValues> {
        self.log.note("live_load");
        if data == b"refuse" {
            return None;
        }
        if data == b"hang"
            && let Some(rx) = self.log.hang.lock().unwrap().take()
        {
            let _ = rx.recv();
        }
        *self.log.state.lock().unwrap() = data.to_vec();
        Some(vec![("len".into(), data.len() as f32)])
    }
}

pub struct FakeEditor {
    log: Arc<Log>,
    open: bool,
    fails: bool,
    sent: bool,
}

impl FakeEditor {
    fn opened(&mut self) -> Result<(), String> {
        let gate = self.log.open_gate.lock().unwrap().take();
        if let Some(rx) = gate {
            let _ = rx.recv();
        }
        if self.fails || self.log.open_fails.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("no window today".into());
        }
        self.open = true;
        Ok(())
    }
}

impl PluginEditor for FakeEditor {
    fn open(&mut self) -> Result<(), String> {
        self.log.note("editor_open");
        self.opened()
    }
    /// A reopen's open (issue #153), noted apart from the user's.
    fn open_again(&mut self) -> Result<(), String> {
        self.log.note("editor_open_again");
        self.opened()
    }
    fn close(&mut self) {
        self.log.note("editor_close");
        self.open = false;
        let hook = self.log.on_close.lock().unwrap().take();
        if let Some(f) = hook {
            f();
        }
    }
    fn is_open(&self) -> bool {
        self.open
    }
    /// One edit, the first time it is idled while open.
    fn idle(&mut self) -> Vec<(String, f32)> {
        if self.open && !self.sent {
            self.log.note("editor_idle");
            self.sent = true;
            return vec![("gain".into(), 0.25)];
        }
        Vec::new()
    }
    fn set_param(&mut self, id: &str, value: f32) {
        self.log.note("editor_set_param");
        self.log.editor_params.lock().unwrap().push((id.to_owned(), value));
    }
    fn set_header(&mut self, header: &EditorHeader) {
        self.log.note("set_header");
        self.log.headers.lock().unwrap().push(header.clone());
    }
    fn take_header_actions(&mut self) -> Vec<HeaderAction> {
        std::mem::take(&mut *self.log.actions.lock().unwrap())
    }
    fn take_state_changed(&mut self) -> bool {
        self.log.state_changed.swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    fn take_reopen(&mut self) -> bool {
        let wanted = self.log.reopen.swap(false, std::sync::atomic::Ordering::SeqCst);
        if wanted {
            self.log.note("take_reopen");
        }
        wanted
    }
}

/// Waits (stall-bounded) until no host thread of `host` reads wedged: after a held call is released,
/// its thread delivers the call's result before it leaves the call, and only leaving clears the
/// wedge. Until then the thread is still inside the call, and by design it gets no shutdown job
/// (`Host::begin_shutdown` skips a thread stuck past its budget) and a render's creation behind it
/// stops (ADR 0018 E.4). A test that releases a wedged call and then shuts down, submits or asserts
/// what the thread does next waits for this first.
pub fn returned(host: &transit_plugin_host::Host) {
    transit_rt::testing::stall::until("the host thread leaving the released call", || {
        host.check();
        host.wedged() == 0
    });
}
