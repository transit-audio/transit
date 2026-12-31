//! Closing transit (#789): the quit order (E5, issue #104) as a sequence of steps driven from the
//! frames, so the window keeps painting while shutdown work runs, with a dialog that says transit is
//! closing and, when a step stalls, what it waits for.
//!
//! Closing starts once it is certain: a close on a session with no unsaved changes, Don't Save, or
//! a Save that succeeded (all set `quit_requested`), or the control channel's `app.quit`. Cancel or a
//! failed Save never start it. A close asked for while a render runs asks first ([`quit_question`]):
//! the render is cancelled only on a quitting answer, and Cancel leaves it running. From then on
//! every frame runs one step of the sequence and paints:
//!
//! 1. [`Step::Autosave`]: the session's autosave folder is closed (kept with the unsaved changes
//!    unless the user chose to quit without saving), handed to the writer and polled.
//! 2. [`Step::StopAudio`]: the take is finished, the input handed back and the Player dropped (one
//!    blocking call, bounded by the drivers' own call timeouts). It runs only after a frame was
//!    painted with the dialog naming it, so the window never freezes with nothing on it.
//! 3. [`Step::PluginHosts`]: the plug-in host threads' shutdown, started and polled up to
//!    [`transit_engine::PLUGIN_HOST_SHUTDOWN_BOUND`]; past it the threads are given up on and the
//!    process ends unclean, as before.
//! 4. [`Step::Drivers`]: the native audio host thread releases its driver and ends, polled up to
//!    `transit_playback::devices::DRIVER_RELEASE_BOUND` (10 s), then closing goes on without it.
//! 5. [`Step::Done`]: the app closes the window; its exit hook finds the result already recorded.
//!
//! While closing, input presses are dropped, commands are refused and the frame does no other host
//! work (no autosave, no transport, no device open), so nothing is written after the final save.
//! The dialog ([`dialog`]) appears once closing has run [`SHOW_AFTER`], so a fast close does not
//! flash it, except that it is forced up before the blocking step and to say that the recovery data
//! could not be saved. It has no Cancel: by the time it shows, the recovery folder may be released and the
//! audio stopped, so there is nothing safe to go back to.
//!
//! [`StudioApp::shut_down`] runs the same steps blocking, for the paths with no frame to come (a
//! lost graphics device, a panic, an exit hook that runs before the staged close finished).

use crate::StudioApp;
use crate::host::{AutosaveClose, ShutDown};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use transit_engine::PluginHostsShutdown;

/// The dialog's title.
pub const TITLE: &str = "Closing transit…";
/// What a command asked for while closing answers.
pub const REFUSED: &str = "transit is closing";
/// How long closing runs before its dialog appears.
// timing: value a display threshold, not a measurement
pub const SHOW_AFTER: Duration = Duration::from_millis(300);
/// How long one step runs before the dialog names what it waits for.
// timing: value a display threshold, not a measurement
pub const STALL_AFTER: Duration = Duration::from_secs(1);

/// The dialog's id (its egui modal).
pub fn dialog_id() -> egui::Id {
    egui::Id::new("closing_transit")
}

/// The steps, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum Step {
    Autosave,
    StopAudio,
    PluginHosts,
    Drivers,
    Done,
}

impl Step {
    fn next(self) -> Step {
        match self {
            Step::Autosave => Step::StopAudio,
            Step::StopAudio => Step::PluginHosts,
            Step::PluginHosts => Step::Drivers,
            Step::Drivers | Step::Done => Step::Done,
        }
    }
}

/// What the sequence calls outside the app, and its clock: the defaults are the process's plug-in
/// hosts, its native audio drivers and a monotonic clock; a test injects fakes and a stepped clock.
pub struct Config {
    /// How long the plug-in host shutdown is waited for before it is given up on.
    pub host_bound: Duration,
    /// Starts the plug-in host shutdown.
    pub begin_hosts: Box<dyn Fn() -> PluginHostsShutdown + Send>,
    /// How long the driver release is polled before it is given up on.
    pub driver_bound: Duration,
    /// Asks the native audio host thread to release its driver and end; true once it has (polled
    /// once per frame).
    pub poll_drivers: Box<dyn Fn() -> bool + Send>,
    /// The same, blocking up to its own bound (the blocking quit order).
    pub release_drivers: Box<dyn Fn() -> bool + Send>,
    /// A stepped clock in nanoseconds; `None` reads the app's monotonic clock.
    pub clock: Option<Arc<AtomicU64>>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            host_bound: transit_engine::PLUGIN_HOST_SHUTDOWN_BOUND,
            begin_hosts: Box::new(transit_engine::begin_shutdown_plugin_hosts),
            driver_bound: transit_playback::devices::DRIVER_RELEASE_BOUND,
            poll_drivers: Box::new(transit_playback::devices::poll_release_native_drivers),
            release_drivers: Box::new(transit_playback::devices::release_native_drivers),
            clock: None,
        }
    }
}

/// A finished step, for the log and the tests: which, on which closing frame, after how many frames
/// of its own and how long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finished {
    pub step: Step,
    pub frame: u64,
    pub frames: u32,
    pub took: Duration,
}

/// The sequence under way.
pub struct Closing {
    step: Step,
    started: Duration,
    step_started: Duration,
    /// Frames the current step has run.
    frames: u32,
    autosave: Option<AutosaveClose>,
    /// The autosave close answered (its step may still hold for [`Closing::hold`]).
    autosave_done: bool,
    keep: bool,
    autosaved: bool,
    hosts: Option<PluginHostsShutdown>,
    clean: bool,
    /// What the current step waits for, once it stalled.
    waiting: Option<String>,
    /// The plug-in given up on, for the rest of the sequence.
    gave_up: Option<String>,
    /// A note the current step shows in a painted frame before it finishes (a failed autosave).
    hold: Option<String>,
    /// What the dialog showed when it was last drawn: the step, and whether with the hold note.
    painted: Option<(Step, bool)>,
    /// Every frame the dialog was drawn on (closing frame, step), for the tests.
    pub(crate) shown: Vec<(u64, Step)>,
    pub(crate) finished: Vec<Finished>,
    result: Option<ShutDown>,
}

/// The app's closing state.
#[derive(Default)]
pub struct State {
    pub(crate) active: Option<Closing>,
    pub config: Config,
    /// When the close was asked for (the window's close button, File > Quit), on the closing clock.
    requested_at: Option<Duration>,
    /// When the save question went up, on the closing clock.
    asked_at: Option<Duration>,
    /// Frames since closing started.
    frames: u64,
    /// A close asked for while a take recorded, refused while its Stop was pending: asked again
    /// once the take has stopped, so one click is enough.
    retry_after_stop: bool,
    /// A quitting answer to the quit question given while a take's Stop had not landed: applied
    /// once it has (`retry_close_after_stop`), so the render is not cancelled before the Quit can go
    /// ahead. The answer and the question it answered.
    answer_after_stop: Option<(crate::chrome::Choice, crate::Dialog)>,
}

fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn ms(d: Duration) -> u128 {
    d.as_millis()
}

impl StudioApp {
    /// The closing clock: the injected stepped clock, or the app's monotonic one.
    pub(crate) fn close_now(&self) -> Duration {
        match &self.close.config.clock {
            Some(c) => Duration::from_nanos(c.load(Ordering::Acquire)),
            None => self.mono_epoch.elapsed(),
        }
    }

    /// The window's close button or File > Quit: one check for unsaved changes (the save question
    /// when there are some), then Quit. While a render runs, one question says Quit cancels it
    /// ([`quit_question`]) and nothing is cancelled until a quitting answer. A close asked for while
    /// closing, or while that question is up, does nothing more.
    pub fn request_close(&mut self) {
        if self.close.active.is_some() || self.close.answer_after_stop.is_some() || matches!(self.dialog, Some(crate::Dialog::QuitRendering { .. })) {
            return;
        }
        let now = self.close_now();
        self.close.requested_at = Some(now);
        log::info!("close: requested");
        if let Some((_, noun)) = running_render(self) {
            // A take is stopped before the question, as the save question does (`run_or_ask`).
            if self.record_engaged_flag() {
                let _ = self.admit(crate::host::Cause::Stop);
            }
            // The full check (the hosted plug-ins' states read into the session) only while the
            // renders under way are exports, which render their own copy of the session; a print
            // or a real-time render plays the live document and players, so the session's own
            // answer stands, and a change it had not recorded asks after the render is cancelled
            // (`answer_quit_question`).
            self.player_requests.saves_stored_states = None;
            let dirty =
                crate::automation::unfinished(self) || if self.renders_the_document() { self.engine.is_dirty() } else { self.unsaved_changes() };
            let back = self.dialog.take().map(Box::new);
            self.dialog = Some(crate::Dialog::QuitRendering { dirty, back, noun, phase: QuitPhase::Running });
            self.close.asked_at = Some(self.close_now());
            log::info!("close: a render is running; asking before it is cancelled (unsaved changes: {})", yes(dirty));
            return;
        }
        let recording = self.record_engaged_flag();
        self.run_or_ask("app.quit", serde_json::json!({}));
        // While a take records, the check stops it first and Quit waits for that Stop: the close is
        // asked again once it has stopped (`retry_close_after_stop`), not left to a second click.
        self.close.retry_after_stop = recording && !self.quit_requested && self.dialog.is_none();
        if self.close.retry_after_stop {
            log::info!("close: waiting for the take to stop");
        }
    }

    /// A close that waited for a take to stop asks again once it has (every frame, before closing).
    pub(crate) fn retry_close_after_stop(&mut self) {
        if self.close.retry_after_stop && !self.record_engaged_flag() && !self.closing() {
            self.close.retry_after_stop = false;
            self.request_close();
        }
        if self.close.answer_after_stop.is_some()
            && !self.record_engaged_flag()
            && !self.closing()
            && let Some((choice, question)) = self.close.answer_after_stop.take()
        {
            log::info!("close: the take stopped; applying the quit answer");
            self.dialog = Some(question);
            self.answer_quit_question(choice);
        }
    }

    /// The save question for Quit went up (`run_or_ask`), after a check that took `took`.
    pub(crate) fn note_close_asked(&mut self, took: Duration) {
        self.close.asked_at = Some(self.close_now());
        log::info!("close: unsaved changes found in {} ms; asking to save", ms(took));
    }

    /// The save question for Quit was answered.
    pub(crate) fn note_close_answered(&mut self, answer: &str) {
        let after = self.close.asked_at.take().map_or(0, |at| ms(self.close_now().saturating_sub(at)));
        log::info!("close: save question answered {answer} after {after} ms");
    }

    /// Closing is under way (or done): the frame does no other work, input is dropped, commands refused.
    #[must_use]
    pub fn closing(&self) -> bool {
        self.close.active.is_some()
    }

    /// The sequence's result once it reached [`Step::Done`]: the app then closes the window.
    #[must_use]
    pub fn closed(&self) -> Option<ShutDown> {
        self.close.active.as_ref().and_then(|c| c.result)
    }

    /// The steps finished so far.
    #[must_use]
    pub fn close_steps(&self) -> Vec<Finished> {
        self.close.active.as_ref().map(|c| c.finished.clone()).unwrap_or_default()
    }

    /// Starts the sequence (once). The plug-in editors are asked to close first (fire and forget),
    /// so none sits in front of the dialog; the list of open editors is kept for the next launch.
    pub(crate) fn begin_close(&mut self) {
        if self.close.active.is_some() {
            return;
        }
        // Nothing logs in the background once transit is quitting (#805).
        self.stop_monitor_log("transit quit");
        let now = self.close_now();
        let since = self
            .close
            .requested_at
            .map_or_else(|| "with no close request".to_owned(), |at| format!("{} ms after the request", ms(now.saturating_sub(at))));
        log::info!("close: closing ({since}; session modified: {})", yes(self.engine.is_dirty()));
        crate::finish::cancel_renders_for_close(self);
        self.dialog = None;
        if let Some(p) = &self.player {
            for key in self.ui.plugin_windows.clone() {
                let _ = p.close_editor(key.0, key.1);
            }
        }
        self.close.frames = 0;
        self.close.active = Some(Closing {
            step: Step::Autosave,
            started: now,
            step_started: now,
            frames: 0,
            autosave: None,
            keep: false,
            autosaved: false,
            hosts: None,
            clean: true,
            autosave_done: false,
            waiting: None,
            gave_up: None,
            hold: None,
            painted: None,
            shown: Vec::new(),
            finished: Vec::new(),
            result: None,
        });
    }

    /// One closing frame: one step of the sequence, then a repaint for the next.
    pub(crate) fn close_frame(&mut self, ctx: &egui::Context) {
        self.close.frames += 1;
        // A control request sent while closing is answered, not left waiting for the exit.
        crate::control::refuse_while_closing(self);
        self.advance_close(false);
        ctx.request_repaint();
    }

    /// Runs the current step: a blocking step to its end, a polled one for one poll (`block`: to its
    /// end too, its wait bounded as before).
    pub(crate) fn advance_close(&mut self, block: bool) {
        let Some(mut c) = self.close.active.take() else { return };
        // A panic inside a step puts the sequence back before it unwinds on, so the close goes on
        // from that step (it never starts over, and `closing()` stays true for the panic guard).
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if c.result.is_none() {
                c.frames += 1;
                if self.run_step(&mut c, block) {
                    self.finish_step(&mut c);
                }
            }
        }));
        self.close.active = Some(c);
        if let Err(panic) = ran {
            std::panic::resume_unwind(panic);
        }
    }

    /// Runs `c`'s current step; true when it finished.
    fn run_step(&mut self, c: &mut Closing, block: bool) -> bool {
        match c.step {
            Step::Autosave => {
                if !c.autosave_done {
                    if c.autosave.is_none() {
                        let close = self.begin_close_autosave();
                        c.keep = close.keep;
                        c.autosave = Some(close);
                    }
                    let written =
                        if block { c.autosave.as_mut().map(AutosaveClose::wait) } else { c.autosave.as_mut().and_then(AutosaveClose::poll) };
                    let Some(written) = written else {
                        self.note_stall(c, || "Saving recovery data".into());
                        return false;
                    };
                    c.autosaved = written;
                    c.autosave_done = true;
                    if let Some(e) = c.autosave.take().and_then(|a| a.failure().map(str::to_owned)).filter(|_| c.keep) {
                        log::warn!("close: the recovery data could not be saved: {e}");
                        c.hold = Some(format!("Recovery data could not be saved: {e}"));
                    }
                }
                // A failed write is said in a painted frame before closing goes on.
                block || c.hold.is_none() || c.painted == Some((Step::Autosave, true))
            }
            Step::StopAudio => {
                // Blocking (the drivers' own call timeouts): the dialog naming it is painted first,
                // so a slow stop never freezes the window with nothing on it.
                if !block && c.painted.map(|p| p.0) != Some(Step::StopAudio) {
                    return false;
                }
                let _ = self.admit(crate::host::Cause::Shutdown);
                true
            }
            Step::PluginHosts => {
                if c.hosts.is_none() {
                    c.hosts = Some((self.close.config.begin_hosts)());
                }
                let bound = self.close.config.host_bound;
                let ran = self.close_now().saturating_sub(c.step_started);
                let Some(hosts) = c.hosts.as_mut() else { return true };
                let verdict = if block { Some(hosts.wait(bound.saturating_sub(ran))) } else { hosts.poll() };
                if let Some(ok) = verdict {
                    if !ok {
                        c.gave_up = Some(gave_up_text(hosts.waiting_on().as_ref()));
                    }
                    c.clean = c.hosts.take().is_some_and(|h| h.finish(ok));
                    return true;
                }
                if ran >= bound {
                    c.gave_up = Some(gave_up_text(hosts.waiting_on().as_ref()));
                    c.clean = c.hosts.take().is_some_and(|h| h.finish(false));
                    return true;
                }
                let on = hosts.waiting_on();
                self.note_stall(c, || waiting_text(on.as_ref()));
                false
            }
            Step::Drivers => {
                if block {
                    let _ = (self.close.config.release_drivers)();
                    return true;
                }
                if (self.close.config.poll_drivers)() {
                    return true;
                }
                let bound = self.close.config.driver_bound;
                if self.close_now().saturating_sub(c.step_started) >= bound {
                    log::warn!("close: the audio interface did not release its driver in {} s; closing without waiting for it", bound.as_secs());
                    return true;
                }
                self.note_stall(c, || "Waiting for the audio interface to release its driver".into());
                false
            }
            Step::Done => true,
        }
    }

    /// Names what the current step waits for once it has run [`STALL_AFTER`].
    fn note_stall(&self, c: &mut Closing, text: impl FnOnce() -> String) {
        if self.close_now().saturating_sub(c.step_started) >= STALL_AFTER {
            c.waiting = Some(text());
        }
    }

    /// Logs the finished step and moves on; at [`Step::Done`] the result is recorded.
    fn finish_step(&mut self, c: &mut Closing) {
        let now = self.close_now();
        let took = now.saturating_sub(c.step_started);
        c.finished.push(Finished { step: c.step, frame: self.close.frames, frames: c.frames, took });
        match c.step {
            Step::Autosave => log::info!("close: recovery data closed in {} ms (kept: {}, written: {})", ms(took), yes(c.keep), yes(c.autosaved)),
            Step::StopAudio => log::info!("close: audio stopped in {} ms", ms(took)),
            Step::PluginHosts => log::info!("close: plug-in hosting shut down in {} ms (clean: {})", ms(took), yes(c.clean)),
            Step::Drivers => log::info!("close: audio drivers released in {} ms", ms(took)),
            Step::Done => {}
        }
        c.step = c.step.next();
        c.step_started = now;
        c.frames = 0;
        c.waiting = None;
        c.hold = None;
        if c.step == Step::Done && c.result.is_none() {
            c.result = Some(ShutDown { clean: c.clean, autosaved: c.autosaved });
            let from = self.close.requested_at.unwrap_or(c.started);
            log::info!(
                "close: done in {} ms from the request ({} ms of closing; clean: {})",
                ms(now.saturating_sub(from)),
                ms(now.saturating_sub(c.started)),
                yes(c.clean)
            );
        }
    }

    /// The quit order (E5, issue #104) run to its end at once: the closing sequence's steps, each
    /// blocking (a staged close already under way goes on from its current step). For a lost
    /// graphics device, a panic on the UI thread and an exit hook that runs before the staged close
    /// finished, under the app's watchdog ([`transit_engine::emergency`]).
    pub fn shut_down(&mut self) -> ShutDown {
        self.begin_close();
        for _ in 0..8 {
            if let Some(result) = self.closed() {
                return result;
            }
            self.advance_close(true);
        }
        self.closed().unwrap_or(ShutDown { clean: false, autosaved: false })
    }

    /// What the dialog says now: the title and the detail line. `None` before [`SHOW_AFTER`],
    /// except before a blocking step (stopping audio) or with a note to say (a failed autosave):
    /// then it shows at once.
    #[must_use]
    pub fn closing_text(&self) -> Option<(&'static str, String)> {
        let c = self.close.active.as_ref()?;
        let forced = c.result.is_none() && (c.step == Step::StopAudio || c.hold.is_some());
        if !forced && self.close_now().saturating_sub(c.started) < SHOW_AFTER {
            return None;
        }
        Some((TITLE, detail_text(c)))
    }
}

/// The detail line for `c`'s current step.
fn detail_text(c: &Closing) -> String {
    if let Some(hold) = &c.hold {
        return hold.clone();
    }
    if let Some(gave_up) = &c.gave_up {
        return gave_up.clone();
    }
    if let Some(waiting) = &c.waiting {
        return waiting.clone();
    }
    match c.step {
        Step::Autosave if c.keep => "Saving recovery data".into(),
        Step::Autosave => "Closing the session".into(),
        Step::StopAudio => "Stopping audio".into(),
        Step::PluginHosts => "Shutting down plug-ins".into(),
        Step::Drivers => "Releasing the audio interface".into(),
        Step::Done => "Closing the window".into(),
    }
}

/// What the plug-in host shutdown waits for, from the host thread's busy label.
pub fn waiting_text(on: Option<&transit_engine::PluginHostWaiting>) -> String {
    match on {
        Some(w) if w.names_a_plugin() && w.is_creation() => {
            format!("Waiting for a plug-in to finish loading: {}", w.plugin)
        }
        Some(w) if w.names_a_plugin() => format!("Waiting for a plug-in to close: {}", w.plugin),
        _ => "Shutting down plug-ins".into(),
    }
}

/// What the dialog says after the plug-in host shutdown was given up on.
pub fn gave_up_text(on: Option<&transit_engine::PluginHostWaiting>) -> String {
    match on {
        Some(w) if w.names_a_plugin() => format!("{} did not respond; transit is closing without it", w.plugin),
        _ => "A plug-in did not respond; transit is closing without it".into(),
    }
}

/// The closing dialog, over everything, once [`StudioApp::closing_text`] has something to say.
pub fn dialog(app: &mut StudioApp, ctx: &egui::Context) {
    if let Some((title, detail)) = app.closing_text() {
        crate::chrome::status_modal(ctx, dialog_id(), title, &detail);
        let frame = app.close.frames;
        if let Some(c) = app.close.active.as_mut() {
            c.painted = Some((c.step, c.hold.is_some()));
            c.shown.push((frame, c.step));
        }
    }
}

/// The render under way, if any, for the quit question: what it says is running ("An export is
/// running.") and the render's short name ("export") for the lines that say it finished or was
/// cancelled.
pub(crate) fn running_render(app: &StudioApp) -> Option<(String, &'static str)> {
    use crate::finish::render_jobs::{Job, Then};
    let f = &app.finish;
    if let Some(run) = &f.render {
        return Some(match (&run.job, &run.then) {
            (Job::Dawproject(_), _) | (_, Then::Dawproject) => ("A DAWproject export is running.".into(), "DAWproject export"),
            (_, Then::Freeze { .. }) => (format!("{} is running.", run.title), "freeze"),
            (_, Then::Flatten { .. }) => (format!("{} is running.", run.title), "flatten"),
            (_, Then::BounceInPlace { .. }) => (format!("{} is running.", run.title), "bounce"),
        });
    }
    let exporting = f.job.is_some() || f.path_job.is_some() || f.consolidated_job.is_some() || f.realtime.running.is_some();
    exporting.then(|| ("An export is running.".into(), "export"))
}

/// Where the render the quit question names stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitPhase {
    /// Still running: a quitting answer cancels it.
    Running,
    /// It finished under the question: the question stays, saying so.
    Finished,
    /// A quitting answer cancelled it, and the full check then found unsaved changes the session
    /// had not recorded (a hosted plug-in's state, a take still landing): the save question that
    /// follows says the render is gone, and its Cancel says transit stays open.
    Cancelled,
}

/// What the quit question asks: the save question's title and choices when the session has unsaved
/// changes, else "Quit transit?"; its detail names the render (`running`, what
/// [`running_render`] says, while it runs) and where it stands.
pub fn quit_question_text(session: &str, running: &str, noun: &str, dirty: bool, phase: QuitPhase) -> crate::chrome::Ask<'static> {
    let lead = match phase {
        QuitPhase::Running => format!("{running} Quitting cancels it."),
        QuitPhase::Finished => format!("The {noun} finished."),
        QuitPhase::Cancelled => format!("The {noun} was cancelled."),
    };
    let cancel = if phase == QuitPhase::Cancelled { "Stay Open" } else { "Cancel" };
    if dirty {
        crate::chrome::Ask {
            question: format!("Save changes to “{session}”?"),
            detail: Some(format!("{lead} Your changes are lost if you don't save them.")),
            default: "Save and Quit",
            cancel,
            third: Some("Don't Save"),
        }
    } else {
        crate::chrome::Ask { question: "Quit transit?".into(), detail: Some(lead), default: "Quit", cancel, third: None }
    }
}

/// The quit question's id (its egui modal).
pub fn quit_question_id() -> egui::Id {
    egui::Id::new("quit_rendering")
}

/// The quit question as it stands this frame (`None` when it is not up): the render that finished
/// since the last frame is said here, in the form the question was last drawn in, so an answer
/// given in this frame means what its button said.
pub(crate) fn quit_question_ask(app: &StudioApp) -> Option<crate::chrome::Ask<'static>> {
    let Some(crate::Dialog::QuitRendering { dirty, noun, phase, .. }) = &app.dialog else { return None };
    let running = running_render(app);
    let phase = if *phase == QuitPhase::Running && running.is_none() { QuitPhase::Finished } else { *phase };
    let running = running.map(|(r, _)| r).unwrap_or_default();
    let mut ask = quit_question_text(&app.engine.session().name, &running, noun, *dirty, phase);
    // It offers to save: what the save would keep is said here too (#846).
    if let (true, Some(sentence), Some(detail)) = (*dirty, app.stored_states_sentence(), &mut ask.detail) {
        *detail = format!("{detail} {sentence}");
    }
    Some(ask)
}

/// The quit question while a render runs (the chrome's modal: Enter is the default, Escape is
/// Cancel). It stays up until it is answered: when the render finishes under it, its detail says so,
/// and from the next frame it is the save question if the render left unsaved changes (a freeze).
pub fn quit_question(app: &mut StudioApp, ctx: &egui::Context) {
    if !matches!(app.dialog, Some(crate::Dialog::QuitRendering { .. })) {
        return;
    }
    if crate::automation::question_waits(app) {
        ctx.request_repaint();
        return;
    }
    app.look_for_stored_states();
    let Some(ask) = quit_question_ask(app) else { return };
    if let Some(choice) = crate::chrome::modal(ctx, quit_question_id(), &ask) {
        app.answer_quit_question(choice);
        return;
    }
    let finished = running_render(app).is_none();
    let now_dirty = app.engine.is_dirty();
    if let Some(crate::Dialog::QuitRendering { dirty, phase, .. }) = &mut app.dialog
        && *phase == QuitPhase::Running
        && finished
    {
        log::info!("close: the render finished under the quit question");
        *phase = QuitPhase::Finished;
        *dirty |= now_dirty;
        // A print edits the session as it finishes: on an output that has stopped the plug-ins may not
        // belong to it any more.
        if app.output_stopped() {
            app.player_requests.saves_stored_states = None;
        }
    }
}

impl StudioApp {
    /// A print or a real-time render runs, which plays the live document and its players; an export
    /// renders its own copy of the session.
    pub(crate) fn renders_the_document(&self) -> bool {
        self.finish.render.is_some() || self.finish.realtime.running.is_some()
    }

    /// The quit question's answer. Cancel puts the covered dialog back and cancels nothing. A
    /// quitting answer waits for a take's Stop to land, then cancels the render if it still runs (a
    /// stepped render refuses every command, the Save included) and saves when asked: a Save that
    /// fails leaves transit open with the render gone, and its status line says so. Quit on a
    /// session with no recorded changes runs the full check once the render is gone; changes only
    /// it finds ask to save, saying the render was cancelled.
    pub(crate) fn answer_quit_question(&mut self, choice: crate::chrome::Choice) {
        use crate::chrome::Choice;
        let Some(crate::Dialog::QuitRendering { dirty, back, noun, phase }) = self.dialog.take() else { return };
        if choice == Choice::Cancel {
            self.note_close_answered(if phase == QuitPhase::Cancelled { "Stay Open" } else { "Cancel" });
            self.dialog = back.map(|b| *b);
            return;
        }
        // Quit cannot go ahead while a take's Stop has not landed (`app.quit` is refused then): the
        // render is left running and the answer applied once it has.
        if self.record_engaged_flag() {
            log::info!("close: the quit answer waits for the take to stop");
            self.status.set("Waiting for the take to stop");
            self.close.answer_after_stop = Some((choice, crate::Dialog::QuitRendering { dirty, back, noun, phase }));
            return;
        }
        self.note_close_answered(match (choice, dirty) {
            (Choice::Default, true) => "Save and Quit",
            (Choice::Default, false) => "Quit",
            _ => "Don't Save",
        });
        let cancelled = if running_render(self).is_some() {
            crate::finish::cancel_renders_for_close(self);
            true
        } else {
            phase == QuitPhase::Cancelled
        };
        match (choice, dirty) {
            (Choice::Default, false) => {
                if self.unsaved_changes() {
                    let phase = if cancelled { QuitPhase::Cancelled } else { QuitPhase::Finished };
                    self.dialog = Some(crate::Dialog::QuitRendering { dirty: true, back, noun, phase });
                    self.close.asked_at = Some(self.close_now());
                    log::info!("close: unsaved changes found once the render was gone; asking to save");
                } else {
                    let _ = self.run("app.quit", serde_json::json!({}));
                }
            }
            (Choice::Default, true) => {
                // Read after the cancel, whose own status line is not the Save's answer.
                let said = self.status.message_rev();
                if self.save() {
                    let _ = self.run("app.quit", serde_json::json!({}));
                } else if cancelled {
                    let why = (self.status.message_rev() != said).then(|| self.status.last_text());
                    self.status.set(save_failed_text(why.as_deref(), noun));
                }
            }
            _ => {
                let _ = self.run("app.quit", serde_json::json!({}));
            }
        }
    }
}

/// The status line when Save and Quit could not save after the render was cancelled: transit stays
/// open, and the render cannot be brought back.
pub fn save_failed_text(why: Option<&str>, noun: &str) -> String {
    match why {
        Some(why) => {
            format!("Not saved: {}. The {noun} was cancelled; transit stays open.", why.trim_start_matches("Not saved: ").trim_end_matches('.'))
        }
        None => format!("Not saved. The {noun} was cancelled; transit stays open."),
    }
}

#[cfg(test)]
#[path = "closing_tests.rs"]
mod tests;
