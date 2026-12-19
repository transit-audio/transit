//! An instance adopted by its host thread ([`crate::Ctx::adopt`]): the forwarder the render graph
//! holds, and the editor and state proxies the UI holds.

use crate::{Busy, Clock, Host, Inner, Status, Worker, call, lock};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use transit_dsp::event::PluginEvent;
use transit_dsp::{
    EditorHeader, EditorOpenReport, HeaderAction, JobPoll, LoadedValues, Plugin, PluginEditor, PluginInfo, PluginStateReader, ProcessStatus,
    StateBusy, StateJob, Transport,
};

/// What the UI is told when the instance's host thread is wedged or gone.
pub(crate) const NOT_RESPONDING: &str = "the plug-in is not responding (its host thread is stuck)";

/// Editor state the host thread publishes and the UI's proxy reads.
#[derive(Default)]
pub(crate) struct EditorShared {
    /// Load-time capability, separate from the controller's service handle.
    has_gui: bool,
    open: AtomicBool,
    /// An open request is on its way: the proxy reports the editor open meanwhile.
    opening: AtomicBool,
    /// A close request is on its way: the host's ticks leave `open` alone meanwhile.
    closing: AtomicBool,
    /// The UI's close requests so far (issue #153): a reopen during which it changes does not open
    /// the editor again ([`reopen_here`]).
    close_requests: AtomicU64,
    edits: Mutex<Vec<(String, f32)>>,
    error: Mutex<Option<String>>,
    /// What the user did in the window's header strip (issue #68), for the UI to take.
    actions: Mutex<Vec<HeaderAction>>,
    /// The plug-in said its own state changed (issue #574), for the UI to take.
    pub(crate) state_changed: AtomicBool,
    /// The open request on its way and the last one that finished (issue #67).
    timing: Mutex<OpenTiming>,
    /// The editor's window as its open made it (a handle as a number; 0: none), on the host
    /// thread's side (issue #173, `editor_windows`).
    pub(crate) window: AtomicUsize,
    /// That window's state as the host thread's tick last read it (`editor_windows::decode`).
    pub(crate) window_state: AtomicU8,
}

/// When an accepted open was requested and started, on the host's clock.
#[derive(Default)]
struct OpenTiming {
    requested: Option<Instant>,
    started: Option<Instant>,
    report: Option<EditorOpenReport>,
}

impl EditorShared {
    pub(crate) fn new(has_gui: bool) -> Self {
        Self { has_gui, ..Self::default() }
    }

    /// From the host thread's tick: the editor's edits, its header actions and whether its window
    /// is open.
    pub(crate) fn publish(&self, edits: Vec<(String, f32)>, actions: Vec<HeaderAction>, open: bool) {
        if !edits.is_empty() {
            lock(&self.edits).extend(edits);
        }
        if !actions.is_empty() {
            let mut a = lock(&self.actions);
            if a.len() < 64 {
                a.extend(actions);
            }
        }
        if !self.opening.load(Ordering::Acquire) && !self.closing.load(Ordering::Acquire) {
            self.open.store(open, Ordering::Release);
        }
    }
}

/// Keeps an adopted instance's handles alive on its host thread while the instance or any proxy
/// lives; the last one to go removes them there.
pub(crate) struct Token {
    key: u64,
    worker: Arc<Worker>,
    shared: Arc<EditorShared>,
    timeout: Duration,
    host: Weak<Inner>,
    clock: Clock,
    /// The plug-in's name, for the watchdog's labels (issue #205).
    name: Arc<str>,
}

impl Token {
    pub(crate) fn new(
        key: u64,
        worker: Arc<Worker>,
        shared: Arc<EditorShared>,
        timeout: Duration,
        host: Weak<Inner>,
        clock: Clock,
        name: Arc<str>,
    ) -> Arc<Token> {
        Arc::new(Token { key, worker, shared, timeout, host, clock, name })
    }

    /// What a request for this instance runs, for the watchdog.
    fn busy(&self, call: &'static str) -> Busy {
        Busy::new(&self.name, call)
    }

    /// The thread that made the instance (an inline host's main-thread queue).
    pub(crate) fn worker(&self) -> &Arc<Worker> {
        &self.worker
    }

    /// The instance's key in its thread's context.
    pub(crate) fn key(&self) -> u64 {
        self.key
    }

    /// The plug-in's name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Sends `job` (the call `call`) to the instance's thread, fire and forget; on an inline host
    /// it runs at once when this is the plug-in main thread (ADR 0018 F.2).
    fn send(&self, call: &'static str, job: impl FnOnce(&mut crate::Ctx) + Send + 'static) {
        self.worker.send_or_leak(self.busy(call), job);
        crate::main_thread::after_send_weak(&self.host);
    }

    /// Runs `f` (the call `call`) with this instance's editor on its host thread (fire and forget).
    fn with_editor(&self, call: &'static str, f: impl FnOnce(Option<&mut Box<dyn PluginEditor>>, &EditorShared) + Send + 'static) {
        let (key, shared, name) = (self.key, Arc::clone(&self.shared), Arc::clone(&self.name));
        self.send(call, move |ctx| {
            // A panic in the editor's code is recorded for this instance and ends here (issue #425).
            if catch_unwind(AssertUnwindSafe(|| f(ctx.local(key).and_then(|l| l.editor.as_mut()), &shared))).is_err() {
                log::error!("plug-in host: {name} panicked in its editor ({call})");
            }
        });
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        let (key, name) = (self.key, Arc::clone(&self.name));
        self.send(call::RELEASE, move |ctx| {
            // Removed and counted before the value drops, so a panicking destructor leaves `ctx`
            // consistent; the drop itself is caught for this instance (issue #425).
            let removed = ctx.entries.remove(&key);
            ctx.count_hosted();
            if catch_unwind(AssertUnwindSafe(|| drop(removed))).is_err() {
                log::error!("plug-in host: {name} panicked while it was released");
            }
        });
    }
}

/// The forwarder: every [`Plugin`] call goes straight to the instance on the caller's thread (the
/// render graph calls `process` on the audio thread, as before); `editor` and `state_reader` hand
/// out proxies to the handles on the host thread; dropping it sends the instance there.
pub(crate) struct Hosted {
    /// Always `Some` until `drop` takes it.
    inner: Option<Box<dyn Plugin>>,
    info: &'static PluginInfo,
    token: Arc<Token>,
    has_editor: bool,
    has_state: bool,
    /// Inline host (ADR 0018 F.2, F.3): the instance is wrapped so its drop goes to the plug-in main
    /// thread, but its editor and state handles are the plug-in's own, as before the wrapping: the
    /// UI thread that asks for them is the main thread.
    direct: bool,
}

impl Hosted {
    pub(crate) fn new(inner: Box<dyn Plugin>, token: Arc<Token>, has_editor: bool, has_state: bool, direct: bool) -> Hosted {
        let info = inner.info();
        Hosted { inner: Some(inner), info, token, has_editor, has_state, direct }
    }
}

impl Drop for Hosted {
    fn drop(&mut self) {
        if let Some(plugin) = self.inner.take() {
            // Destroyed on its own thread, after any request queued before; leaked if that
            // thread is gone. `token` drops after this, so the handles go after the instance.
            let name = Arc::clone(&self.token.name);
            self.token.send(call::DESTROY, move |_| {
                // A destructor that panics is recorded for this instance and ends here (issue #425).
                if catch_unwind(AssertUnwindSafe(|| drop(plugin))).is_err() {
                    log::error!("plug-in host: {name} panicked while it was destroyed");
                }
            });
        }
    }
}

/// With no plug-in loaded (ADR 0059, Decision 2): a release is accepted as nothing (there is no
/// voice it could leave sounding), a start or any other event is refused.
fn without_plugin(ev: &PluginEvent) -> bool {
    ev.message.survives_reset()
}

/// A hosted plug-in is never handed more frames per call than it was prepared for: the engine
/// renders no longer block (`transit-playback`'s hosted block caps the live render; an offline
/// render prepares for its own block). Its host would split such a call and count it; in a debug
/// build it is a bug here.
fn within_prepared(p: &dyn Plugin, frames: usize) {
    debug_assert!(
        p.prepared_max_block().is_none_or(|max| frames <= max),
        "{}: handed {frames} frames, prepared for at most {:?}",
        p.info().id,
        p.prepared_max_block()
    );
}

impl Plugin for Hosted {
    fn service_idle_state(&mut self) {
        if let Some(p) = &mut self.inner {
            p.service_idle_state();
        }
    }
    fn info(&self) -> &'static PluginInfo {
        self.info
    }
    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        if let Some(p) = &mut self.inner {
            p.prepare(sample_rate, max_block, channels);
        }
    }
    fn reset(&mut self) {
        if let Some(p) = &mut self.inner {
            p.reset();
        }
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.inner.as_mut().is_some_and(|p| p.set_param(id, value))
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.as_ref().and_then(|p| p.param(id))
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if let Some(p) = &mut self.inner {
            within_prepared(&**p, frames);
            p.process(io, frames);
        }
    }
    fn process_with_key(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        if let Some(p) = &mut self.inner {
            within_prepared(&**p, frames);
            p.process_with_key(io, key, frames);
        }
    }
    fn prepared_max_block(&self) -> Option<usize> {
        self.inner.as_ref().and_then(|p| p.prepared_max_block())
    }
    fn has_key_input(&self) -> bool {
        self.inner.as_ref().is_some_and(|p| p.has_key_input())
    }
    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        self.inner.as_ref().map_or_else(Vec::new, |p| p.outputs())
    }
    fn declared_outputs(&self) -> Option<std::sync::Arc<transit_dsp::DeclaredOutputs>> {
        self.inner.as_ref().and_then(|p| p.declared_outputs())
    }
    fn route_outputs(&mut self, outputs: transit_dsp::OutputSet) {
        if let Some(p) = &mut self.inner {
            p.route_outputs(outputs);
        }
    }
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        match &mut self.inner {
            Some(p) => p.process_outputs(io, taps, frames),
            None => transit_dsp::silence_taps(taps, frames),
        }
    }
    fn refused_activation(&self) -> bool {
        self.inner.as_ref().is_some_and(|p| p.refused_activation())
    }
    fn activation_refusal(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.inner.as_ref().and_then(|p| p.activation_refusal())
    }
    fn latency(&self) -> usize {
        self.inner.as_ref().map_or(0, |p| p.latency())
    }
    fn tail_samples(&self) -> usize {
        self.inner.as_ref().map_or(0, |p| p.tail_samples())
    }
    fn process_status(&self) -> ProcessStatus {
        self.inner.as_ref().map_or(ProcessStatus::Continue, |p| p.process_status())
    }
    fn set_input_silent(&mut self, silent: bool) {
        if let Some(p) = &mut self.inner {
            p.set_input_silent(silent);
        }
    }
    fn params_pending(&self) -> bool {
        self.inner.as_ref().is_some_and(|p| p.params_pending())
    }
    fn process_errors(&self) -> u64 {
        self.inner.as_ref().map_or(0, |p| p.process_errors())
    }
    fn gain_reduction_db(&self) -> f32 {
        self.inner.as_ref().map_or(0.0, |p| p.gain_reduction_db())
    }
    fn detector_level_db(&self) -> Option<f32> {
        self.inner.as_ref().and_then(|p| p.detector_level_db())
    }
    fn set_transport(&mut self, transport: &Transport) {
        if let Some(p) = &mut self.inner {
            p.set_transport(transport);
        }
    }
    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        if let Some(p) = &mut self.inner {
            p.note_on(offset, note, velocity);
        }
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        if let Some(p) = &mut self.inner {
            p.note_off(offset, note);
        }
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if let Some(p) = &mut self.inner {
            p.midi(offset, msg);
        }
    }
    fn all_notes_off(&mut self) {
        if let Some(p) = &mut self.inner {
            p.all_notes_off();
        }
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        match self.inner.as_mut() {
            Some(p) => p.event(offset, ev),
            None => without_plugin(ev),
        }
    }
    fn set_param_at(&mut self, offset: u32, id: &str, value: f32) -> bool {
        self.inner.as_mut().is_some_and(|p| p.set_param_at(offset, id, value))
    }
    fn sample_accurate_params(&self) -> bool {
        self.inner.as_ref().is_some_and(|p| p.sample_accurate_params())
    }
    /// The instance's own, on the calling thread (as before adoption); hosts read states through
    /// [`Plugin::state_reader`], which goes to the host thread.
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.inner.as_mut().and_then(|p| p.save_state())
    }
    fn load_state(&mut self, data: &[u8]) -> bool {
        self.inner.as_mut().is_some_and(|p| p.load_state(data))
    }
    fn open_editor(&mut self) -> Result<(), String> {
        self.editor().ok_or_else(|| "no editor".to_string())?.open()
    }
    fn close_editor(&mut self) {
        if let Some(mut e) = self.editor() {
            e.close();
        }
    }
    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        if self.direct {
            return self.inner.as_mut().and_then(|p| p.editor());
        }
        self.has_editor.then(|| Box::new(RemoteEditor { token: Arc::clone(&self.token), header: None }) as Box<dyn PluginEditor>)
    }
    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        if self.direct {
            return self.inner.as_mut().and_then(|p| p.state_reader());
        }
        self.has_state.then(|| Box::new(RemoteState { token: Arc::clone(&self.token) }) as Box<dyn PluginStateReader>)
    }
    /// ADR 0064, decisions 3 and 6: the wrapped instance's; with no plug-in loaded, no output and
    /// an inactive lifecycle.
    fn note_output(&self) -> Option<transit_dsp::hosted_out::NoteOutputInfo> {
        self.inner.as_ref().and_then(|p| p.note_output())
    }
    fn take_note_output(&mut self, out: &mut dyn FnMut(transit_dsp::hosted_out::HostedOut) -> bool) -> transit_dsp::hosted_out::CallReport {
        self.inner.as_mut().map_or_else(transit_dsp::hosted_out::CallReport::default, |p| p.take_note_output(out))
    }
    fn lifecycle(&self) -> transit_dsp::hosted_out::Lifecycle {
        self.inner.as_ref().map_or_else(transit_dsp::hosted_out::Lifecycle::default, |p| p.lifecycle())
    }
    fn restart_processing(&mut self) {
        if let Some(p) = &mut self.inner {
            p.restart_processing();
        }
    }
    fn collect_note_output(&mut self, on: bool) {
        if let Some(p) = &mut self.inner {
            p.collect_note_output(on);
        }
    }
    /// The instance's own (atomic reads, any thread). Its offline service is not handed out
    /// again: it lives on the instance's thread ([`crate::Ctx::adopt_offline`]).
    fn main_thread_requests_pending(&self) -> bool {
        self.inner.as_ref().is_some_and(|p| p.main_thread_requests_pending())
    }
}

/// An editor open on its host thread, as the UI's open request runs it ([`RemoteEditor::open`]) and
/// as a reopen does ([`reopen_here`], `again`: through [`PluginEditor::open_again`], which keeps the
/// parameter edits still queued; the user's open may drop them as stale): the window it made is
/// noted for the grouping requests (issue #173), the result goes to the shared state (a failure as
/// the error the UI shows), and a successful open is timed. Whether it opened.
fn open_here(editor: Option<&mut Box<dyn PluginEditor>>, shared: &EditorShared, clock: &Clock, again: bool) -> bool {
    lock(&shared.timing).started = Some(clock());
    crate::editor_windows::forget_created();
    let result = editor.map(|e| if again { e.open_again() } else { e.open() });
    // The window this open made, for the grouping requests (issue #173).
    crate::editor_windows::note_opened(shared);
    let opened = match result {
        Some(Ok(())) => {
            shared.open.store(true, Ordering::Release);
            true
        }
        Some(Err(e)) => {
            shared.open.store(false, Ordering::Release);
            *lock(&shared.error) = Some(e);
            false
        }
        None => {
            *lock(&shared.error) = Some("this plug-in instance is gone".into());
            false
        }
    };
    let done = clock();
    let mut timing = lock(&shared.timing);
    // Only a successful open is reported: a failed one keeps its error for the status line.
    if let (Some(requested), Some(started)) = (timing.requested.take(), timing.started.take())
        && opened
    {
        timing.report =
            Some(EditorOpenReport { queued: started.saturating_duration_since(requested), opening: done.saturating_duration_since(started) });
    }
    drop(timing);
    shared.opening.store(false, Ordering::Release);
    opened
}

/// An editor close on its host thread, as the UI's close request runs it ([`RemoteEditor::close`])
/// and as a reopen does ([`reopen_here`]).
fn close_here(editor: Option<&mut Box<dyn PluginEditor>>, shared: &EditorShared) {
    if let Some(e) = editor {
        e.close();
    }
    shared.closing.store(false, Ordering::Release);
}

/// Issue #153: the editor closed and opened again on its host thread, for a Scale setting its open
/// window can take only that way, through the same close and open bookkeeping the user's requests
/// run ([`close_here`], [`open_here`]). The host does not deactivate the plug-in instance, reload
/// its state or prepare it again: only the editor window goes and comes back. Parameter edits the
/// plug-in queued before or during the close are reported as usual; reports the new editor makes on
/// this thread inside its open are dropped ([`PluginEditor::open_again`]). On Windows the new
/// window is made at the place [`transit_rt::editor_window::place_of`] gives for the old one (its
/// restored place when it was minimized; none, so Windows places it, when its title bar would be
/// out of reach). A minimized editor is reopened at its restored position and is minimized again
/// after opening. An editor that does not open again is closed, and the UI shows why as for any
/// failed open.
///
/// `closes` is [`EditorShared::close_requests`] as the header job read it before it asked for the
/// reopen. A close the UI requests after that and before the check between the close and the open
/// keeps the editor closed: the open is not run, and the queued close finds it closed. A close
/// requested after that check, while the open runs, is not seen here: the editor opens, and the
/// queued close then closes it.
fn reopen_here(e: &mut Box<dyn PluginEditor>, shared: &EditorShared, clock: &Clock, name: &str, closes: u64) {
    /// Clears the placement however the open ends (a panic in the plug-in's open included), so no
    /// later window on this thread is made there.
    struct Placed;
    impl Drop for Placed {
        fn drop(&mut self) {
            transit_rt::editor_window::place_next(None);
        }
    }
    log::info!("plug-in host: {name}: its editor closes and opens again for the new Scale setting");
    let old = shared.window.load(Ordering::Acquire);
    let at = transit_rt::editor_window::place_of(old);
    let minimized = transit_rt::editor_window::window_state(old) == Some(transit_rt::editor_window::WindowState::Minimized);
    close_here(Some(&mut *e), shared);
    if shared.close_requests.load(Ordering::Acquire) != closes {
        // The UI asked to close this editor meanwhile: it stays closed, and the UI's close, queued
        // behind this job, still counts as on its way (`close_here` cleared the flag).
        shared.closing.store(true, Ordering::Release);
        log::info!("plug-in host: {name}: its editor was closed during the reopen; it stays closed");
        return;
    }
    *lock(&shared.timing) = OpenTiming { requested: Some(clock()), started: None, report: None };
    transit_rt::editor_window::place_next(at);
    let placed = Placed;
    let opened = open_here(Some(e), shared, clock, true);
    drop(placed);
    if opened && minimized {
        let _minimized = transit_rt::editor_window::minimize_window(shared.window.load(Ordering::Acquire));
    }
    if !opened {
        let mut error = lock(&shared.error);
        let why = error.take().unwrap_or_default();
        log::warn!("plug-in host: {name}: its editor did not open again after the Scale change: {why}");
        *error = Some(format!("it did not open again after the Scale change: {why}"));
    }
}

/// The UI's handle to an editor on the host thread. Open, close and parameter echoes are sent and
/// not waited for; the window state and the edits come back through [`EditorShared`].
struct RemoteEditor {
    token: Arc<Token>,
    /// The header last sent to the host thread (a new one is sent only when it differs).
    header: Option<EditorHeader>,
}

impl PluginEditor for RemoteEditor {
    fn has_gui(&self) -> bool {
        self.token.shared.has_gui
    }
    fn open(&mut self) -> Result<(), String> {
        if !self.token.worker.responsive() {
            return Err(NOT_RESPONDING.into());
        }
        let shared = &self.token.shared;
        lock(&shared.error).take();
        shared.closing.store(false, Ordering::Release);
        *lock(&shared.timing) = OpenTiming { requested: Some((self.token.clock)()), started: None, report: None };
        shared.opening.store(true, Ordering::Release);
        let clock = Arc::clone(&self.token.clock);
        self.token.with_editor(call::EDITOR_OPEN, move |editor, shared| {
            let _opened = open_here(editor, shared, &clock, false);
        });
        Ok(())
    }

    fn close(&mut self) {
        let shared = &self.token.shared;
        shared.opening.store(false, Ordering::Release);
        shared.closing.store(true, Ordering::Release);
        shared.open.store(false, Ordering::Release);
        // After `closing`: a header job that reads the new count also sees `closing` (issue #153).
        shared.close_requests.fetch_add(1, Ordering::AcqRel);
        self.token.with_editor(call::EDITOR_CLOSE, close_here);
    }

    fn is_open(&self) -> bool {
        let shared = &self.token.shared;
        // An open still on its way counts only while its thread can run it (a wedged thread's
        // pending open would otherwise read open forever; it clears the flag when it returns).
        shared.open.load(Ordering::Acquire) || (shared.opening.load(Ordering::Acquire) && self.token.worker.responsive())
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        std::mem::take(&mut *lock(&self.token.shared.edits))
    }

    fn set_param(&mut self, id: &str, value: f32) {
        let id = id.to_owned();
        self.token.with_editor(call::EDITOR_PARAM, move |editor, _| {
            if let Some(e) = editor {
                e.set_param(&id, value);
            }
        });
    }

    fn take_error(&mut self) -> Option<String> {
        lock(&self.token.shared.error).take()
    }

    /// Sent to the host thread when it changed (fire and forget, like a parameter echo); the
    /// window shows it on the thread's next tick.
    fn set_header(&mut self, header: &EditorHeader) {
        if self.header.as_ref() == Some(header) {
            return;
        }
        self.header = Some(header.clone());
        let header = header.clone();
        let (clock, name) = (Arc::clone(&self.token.clock), Arc::clone(&self.token.name));
        self.token.with_editor(call::EDITOR_HEADER, move |editor, shared| {
            let Some(e) = editor else { return };
            // Read before `closing` (the UI writes them in the other order): see `reopen_here`.
            let closes = shared.close_requests.load(Ordering::Acquire);
            e.set_header(&header);
            // Issue #153: a Scale setting the open window can take only by opening again. Not for
            // an editor the UI already asked to close (its close is queued behind this job; the
            // editor's next open applies the setting).
            if !shared.closing.load(Ordering::Acquire) && e.take_reopen() {
                reopen_here(e, shared, &clock, &name, closes);
            }
        });
    }

    fn take_header_actions(&mut self) -> Vec<HeaderAction> {
        std::mem::take(&mut *lock(&self.token.shared.actions))
    }

    fn take_state_changed(&mut self) -> bool {
        self.token.shared.state_changed.swap(false, Ordering::AcqRel)
    }

    fn available(&self) -> Result<(), String> {
        if self.token.worker.responsive() { Ok(()) } else { Err(NOT_RESPONDING.into()) }
    }

    fn opening_for(&self) -> Option<Duration> {
        let shared = &self.token.shared;
        // Like `is_open`: a wedged or gone host thread never finishes the open, so it stops counting.
        if !shared.opening.load(Ordering::Acquire) || !self.token.worker.responsive() {
            return None;
        }
        let requested = lock(&shared.timing).requested?;
        Some((self.token.clock)().saturating_duration_since(requested))
    }

    fn take_open_report(&mut self) -> Option<EditorOpenReport> {
        lock(&self.token.shared.timing).report.take()
    }

    /// Sent to the host thread (fire and forget, issue #173): a thread that is not responding is
    /// not asked, and the UI never waits for it.
    fn raise(&mut self) {
        if self.token.worker.responsive() {
            self.token.with_editor(call::EDITOR_RAISE, |_, shared| crate::editor_windows::raise(shared));
        }
    }

    fn window_state(&self) -> Option<transit_dsp::EditorWindowState> {
        crate::editor_windows::decode(self.token.shared.window_state.load(Ordering::Acquire))
    }
}

/// The UI's state reader: a request to the host thread, waited for up to the timeout (the one
/// place the UI waits on a plug-in, ADR 0018 section 6). A wedged or gone thread answers at once.
/// A save uses [`PluginStateReader::save_state_within`], which also gives up on a thread held by
/// a modal dialog.
struct RemoteState {
    token: Arc<Token>,
}

impl RemoteState {
    /// Reads the state on the host thread. `Err` at once when the thread is wedged or gone, or has
    /// been inside one window message (a modal dialog) or one creation (a slow plug-in load, issue
    /// #82) for longer than the request timeout; after `busy` while the thread is inside a window
    /// message or a creation longer than [`crate::MODAL_AFTER`]; and after the request timeout
    /// otherwise. A save's reads of the plug-ins on a thread held by a slow load so share one
    /// deadline instead of waiting a request timeout each.
    fn read(&mut self, busy: Duration) -> Result<Option<Vec<u8>>, StateBusy> {
        let worker = &self.token.worker;
        let timeout = self.token.timeout;
        if !worker.responsive() || worker.in_dispatch_longer_than(timeout) || worker.in_creation_longer_than(timeout) {
            return Err(StateBusy);
        }
        if worker.is_current_thread() {
            log::error!("plug-in host: a state read from the host thread itself would wait for itself");
            return Err(StateBusy);
        }
        let host = Host { inner: self.token.host.upgrade().ok_or(StateBusy)? };
        let key = self.token.key;
        let pending = host.submit_to(worker, self.token.busy(call::STATE_READ), move |ctx| {
            ctx.local(key).and_then(|l| l.state.as_mut()).and_then(|s| s.save_state())
        });
        let start = Instant::now();
        loop {
            match pending.poll() {
                Status::Ready(state) => return Ok(state),
                Status::Failed | Status::Stuck => return Err(StateBusy),
                Status::Waiting { .. } => {}
            }
            let waited = start.elapsed();
            let held = worker.in_dispatch_longer_than(crate::MODAL_AFTER) || worker.in_creation_longer_than(crate::MODAL_AFTER);
            if !worker.responsive() || waited >= timeout || (waited >= busy && held) {
                return Err(StateBusy);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl RemoteState {
    /// Runs `job` with this instance's state handle on its host thread and returns the job to
    /// poll once per frame: failed at once while the thread is wedged or gone, and as soon as it
    /// wedges or the request runs past the host's timeout (issue #68: a preset save or load never
    /// waits for a plug-in).
    fn begin<T: Send + 'static>(&self, job: impl FnOnce(&mut dyn PluginStateReader) -> T + Send + 'static) -> StateJob<Option<T>> {
        let worker = Arc::clone(&self.token.worker);
        if !worker.responsive() {
            return StateJob::failed(NOT_RESPONDING);
        }
        let Some(inner) = self.token.host.upgrade() else { return StateJob::failed("the plug-in host has shut down") };
        let key = self.token.key;
        let busy = self.token.busy(call::PRESET_JOB);
        let pending = Host { inner }.submit_to(&worker, busy, move |ctx| ctx.local(key).and_then(|l| l.state.as_mut()).map(|s| job(s.as_mut())));
        StateJob::remote(move || match pending.poll() {
            Status::Ready(v) => JobPoll::Ready(v),
            Status::Waiting { .. } if worker.responsive() => JobPoll::Waiting,
            Status::Waiting { .. } | Status::Stuck => JobPoll::Failed(NOT_RESPONDING.into()),
            Status::Failed => JobPoll::Failed("the plug-in host could not reach the plug-in".into()),
        })
    }
}

impl PluginStateReader for RemoteState {
    fn take_state_changed(&mut self) -> bool {
        self.token.shared.state_changed.swap(false, Ordering::AcqRel)
    }

    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.read(self.token.timeout).ok().flatten()
    }

    fn save_state_within(&mut self, busy: Duration) -> Result<Option<Vec<u8>>, StateBusy> {
        self.read(busy)
    }

    fn available(&self) -> Result<(), String> {
        if self.token.worker.responsive() { Ok(()) } else { Err(NOT_RESPONDING.into()) }
    }

    fn begin_save(&mut self) -> StateJob<Option<Vec<u8>>> {
        let mut job = self.begin(|s| s.save_state());
        StateJob::remote(move || match job.poll() {
            JobPoll::Ready(v) => JobPoll::Ready(v.flatten()),
            JobPoll::Waiting => JobPoll::Waiting,
            JobPoll::Failed(e) => JobPoll::Failed(e),
        })
    }

    fn begin_load(&mut self, data: Vec<u8>) -> StateJob<Option<LoadedValues>> {
        let mut job = self.begin(move |s| s.load_state(&data));
        StateJob::remote(move || match job.poll() {
            JobPoll::Ready(v) => JobPoll::Ready(v.flatten()),
            JobPoll::Waiting => JobPoll::Waiting,
            JobPoll::Failed(e) => JobPoll::Failed(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::without_plugin;
    use transit_dsp::event::{Message, NoteId, PluginEvent};

    #[test]
    fn with_no_plug_in_releases_are_accepted_and_starts_refused() {
        let ev = |message| PluginEvent { channel: 3, note_id: 7, message };
        let id = NoteId::NONE;
        assert!(without_plugin(&ev(Message::NoteOff { key: 60, velocity: 0, id })), "an owned note-off");
        assert!(without_plugin(&ev(Message::NoteOn { key: 60, velocity: 0, id })), "a velocity-0 note-on");
        for cc in [64, 66, 67, 69] {
            assert!(without_plugin(&ev(Message::Control { cc, value: 0 })), "pedal {cc} up");
            assert!(!without_plugin(&ev(Message::Control { cc, value: 127 })), "pedal {cc} down is a start");
        }
        for cc in [120, 121, 123] {
            assert!(without_plugin(&ev(Message::Control { cc, value: 0 })), "safety controller {cc}");
        }
        assert!(!without_plugin(&ev(Message::NoteOn { key: 60, velocity: 100, id })), "a note-on is refused");
        assert!(!without_plugin(&ev(Message::Control { cc: 1, value: 3 })), "an ordinary controller is refused");
    }

    /// A built-in gain that says it was prepared for at most 64 frames.
    struct Told64(Box<dyn transit_dsp::Plugin>);

    impl transit_dsp::Plugin for Told64 {
        fn info(&self) -> &'static transit_dsp::PluginInfo {
            self.0.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.0.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.0.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.0.set_param(id, v)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.0.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.0.process(io, frames);
        }
        fn prepared_max_block(&self) -> Option<usize> {
            Some(64)
        }
    }

    fn told_64() -> Told64 {
        Told64(transit_dsp::create("gain").expect("the built-in gain"))
    }

    #[test]
    fn a_call_within_the_prepared_maximum_passes() {
        super::within_prepared(&told_64(), 64);
        super::within_prepared(&told_64(), 1);
    }

    /// The debug assertion (release test runs compile it out, so this runs in debug builds only).
    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "handed 65 frames, prepared for at most Some(64)")]
    fn a_call_past_the_prepared_maximum_is_a_bug_in_debug_builds() {
        super::within_prepared(&told_64(), 65);
    }
}
