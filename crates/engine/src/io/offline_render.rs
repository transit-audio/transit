//! An offline render through the plug-in main thread (ADR 0018, amendment 2026-12-09, section E).
//!
//! - **Preparing (E.1, E.2).** The render does not create its hosted plug-ins: it submits one
//!   creation job per hosted instance to the plug-in main thread (`Host::submit`; one thread per
//!   process since installment G.3), which creates, restores and prepares it there and
//!   adopts it offline. The render is in its preparing phase until every job finished or failed,
//!   and never blocks while it polls ([`OfflineRender::next_step`] answers [`Next::Waiting`]); a caller
//!   off the UI thread waits between polls in waits of at most [`WAIT`] that check its cancel flag
//!   ([`OfflineRender::settle`]). A session without hosted plug-ins builds at once and never
//!   reaches the host.
//! - **Servicing (E.3).** Between two slices (run-in blocks included) the render asks its plan
//!   whether an instance has main-thread requests pending; if one has, it processes nothing more
//!   until one offline service of its instances ([`transit_plugin_host::Host::service_offline`],
//!   one [`RenderId`] per render, the render's [`OfflineInstance`]s kept for its whole life) has
//!   answered, and after a service it renders at least one slice before it asks for another.
//! - **Failures (E.4).** What the plug-in reports (not installed, not created, a refused state, a
//!   refused activation, a refused restart, a processing error) completes the render with an
//!   entry in its report ([`OfflineRender::issues`]). What the host's thread does not answer (a
//!   creation or a service still waiting when its thread is wedged or shut down, or running past
//!   its budget)
//!   stops the render with [`RenderError::Stopped`], naming the plug-in and the call.
//! - **Destruction (E.6).** Dropping the render drops its instances, each sent back to its thread;
//!   nothing waits for them.

use super::{EngineError, Result};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;
use transit_dsp::OfflineServiced;
use transit_mix::{InstanceSpec, NewInstance, RangeRender, RenderBuilder};
use transit_model::TrackId;
use transit_plugin_host::{Host, OfflineInstance, OfflineServicing, Pending, RenderId, Status};

/// The longest single wait of a render that blocks between polls (ADR 0018 E.2): it checks its
/// cancel flag at least this often.
pub const WAIT: Duration = Duration::from_millis(50);

/// What makes a hosted instance for an offline render, on the plug-in main thread: the production
/// one is [`transit_mix::create_instance_for`]; tests stand in fixture or fake plug-ins.
pub type OfflineFactory = Arc<dyn Fn(&InstanceSpec, f32, usize) -> Option<NewInstance> + Send + Sync>;

/// What a plug-in of an offline render reported (ADR 0018 E.4, first class; ADR 0064 7.5): the
/// render completes, and its result names each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    /// No scan lists it.
    NotInstalled,
    /// Its factory or initialization failed (or panicked).
    NotCreated,
    /// It refused to activate at creation ([`transit_dsp::Plugin::refused_activation`]): its slot
    /// rendered silent (from installment G.3).
    CouldNotStart,
    /// It refused its stored state, possibly after applying part of it.
    RefusedState,
    /// It refused to activate again after a restart it asked for during the render.
    CouldNotRestart,
    /// It reported a processing error (ADR 0064 7.4).
    ProcessingError,
    /// It put out NaN or infinity and was taken out, built-in or hosted: its track is silent from
    /// `at`, the timeline position of the first such sample, to the end of the render. `input`: the
    /// audio it was handed was already invalid or far out of range, so it is not the cause.
    TakenOut { at: transit_time::Samples, input: bool },
}

/// One entry of an offline render's report: a hosted insert or instrument and what it reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginIssue {
    pub track: TrackId,
    /// The insert slot, or [`transit_mix::INSTRUMENT_SLOT`].
    pub slot: usize,
    pub plugin: String,
    pub issue: Issue,
}

/// Why an offline render did not complete.
#[derive(Debug)]
pub enum RenderError {
    /// The session could not be compiled into a render plan.
    Compile(transit_mix::CompileError),
    /// The plug-in host's thread did not answer (ADR 0018 E.4, second class): the render stops and
    /// writes nothing. The message names the plug-in and the call.
    Stopped(String),
}

impl RenderError {
    /// The engine error a command returns: `context` names the file for a compile failure.
    pub fn into_engine(self, context: &str) -> EngineError {
        match self {
            RenderError::Compile(err) if context.is_empty() => EngineError::Io(format!("the session could not be prepared for rendering: {err:?}")),
            RenderError::Compile(err) => EngineError::Io(format!("{context}: the session could not be prepared for rendering: {err:?}")),
            RenderError::Stopped(message) => EngineError::Io(message),
        }
    }
}

/// What [`OfflineRender::next_step`] produced.
pub enum Next<'a> {
    /// The next block of the render, as [`RangeRender::next_block`] gives it (`n` may be 0 while
    /// the latency is skipped).
    Block(&'a [Vec<f32>], usize),
    /// A block of the run-in ran ([`RangeRender::run_in_block`]): nothing to write.
    RunIn,
    /// Preparing or servicing: nothing to write yet; poll again (next frame, or after
    /// [`OfflineRender::settle`]).
    Waiting,
    /// The range is done.
    Done,
}

/// What a creation job hands back: the instance adopted offline and its handle, `None` when the
/// plug-in could not be made, `Err` when the factory panicked.
type Made = std::result::Result<Option<(NewInstance, Option<OfflineInstance>)>, ()>;

struct Creation {
    spec: InstanceSpec,
    pending: Option<Pending<Made>>,
    made: Option<Option<NewInstance>>,
}

enum Phase {
    Preparing { builder: Option<Box<RenderBuilder>>, jobs: Vec<Creation> },
    Rendering(Box<Rendering>),
}

struct Rendering {
    render: RangeRender,
    servicing: Option<OfflineServicing>,
    /// The slice count when the last service answered: the next one waits for another slice.
    serviced_at: Option<usize>,
    /// The render's run-in is stepped one block per call, so a request made in it is serviced.
    stepping_run_in: bool,
}

/// One offline render through the plug-in main thread (see the module docs).
pub struct OfflineRender {
    host: Option<Host>,
    factory: OfflineFactory,
    id: RenderId,
    /// "Export", "Freeze", "Bounce": the first word of the stop message.
    what: &'static str,
    phase: Phase,
    /// The render's offline instances, kept for its whole life, and the spec of each.
    instances: Vec<OfflineInstance>,
    specs: Vec<InstanceSpec>,
    issues: Vec<PluginIssue>,
    /// Track names, for the messages.
    tracks: Vec<(TrackId, String)>,
}

impl OfflineRender {
    /// Starts the render `builder` describes, on the process's plug-in host (or the test hooks'):
    /// its creation jobs are submitted now. `what` begins the stop message ("Export stopped: …").
    pub fn start(builder: RenderBuilder, what: &'static str) -> OfflineRender {
        let (host, factory) = hooks::current();
        Self::start_on(host, factory, builder, what)
    }

    /// [`OfflineRender::start`] on `host` (`None`: the process's, reached only when the session has
    /// a hosted plug-in) with `factory`.
    pub fn start_on(host: Option<Host>, factory: OfflineFactory, builder: RenderBuilder, what: &'static str) -> OfflineRender {
        let tracks = builder.session().tracks.iter().map(|t| (t.id, t.name.clone())).collect();
        let mut me = OfflineRender {
            host,
            factory,
            id: RenderId::new(),
            what,
            phase: Phase::Preparing { builder: None, jobs: Vec::new() },
            instances: Vec::new(),
            specs: Vec::new(),
            issues: Vec::new(),
            tracks,
        };
        let jobs = if builder.hosted().is_empty() {
            Vec::new()
        } else {
            let host = me.host();
            let (sr, max_block) = (builder.sample_rate(), builder.max_block());
            builder
                .hosted()
                .iter()
                .map(|spec| Creation {
                    spec: spec.clone(),
                    pending: Some(host.submit(creation(spec.clone(), sr, max_block, &me.factory))),
                    made: None,
                })
                .collect()
        };
        me.phase = Phase::Preparing { builder: Some(Box::new(builder)), jobs };
        me
    }

    fn host(&mut self) -> Host {
        self.host.get_or_insert_with(|| transit_plugin_host::shared().clone()).clone()
    }

    /// Whether the render still waits for its instances to be made.
    #[must_use]
    pub fn is_preparing(&self) -> bool {
        matches!(self.phase, Phase::Preparing { .. })
    }

    /// The render, once built.
    #[must_use]
    pub fn render(&self) -> Option<&RangeRender> {
        match &self.phase {
            Phase::Rendering(r) => Some(&r.render),
            Phase::Preparing { .. } => None,
        }
    }

    /// The next block, or [`Next::Waiting`] while the render prepares or its instances are being
    /// serviced, or [`Next::Done`]. Never blocks (see [`OfflineRender::settle`]).
    pub fn next_step(&mut self) -> std::result::Result<Next<'_>, RenderError> {
        if let Phase::Preparing { .. } = self.phase
            && !self.prepare()?
        {
            return Ok(Next::Waiting);
        }
        if !self.service()? {
            return Ok(Next::Waiting);
        }
        let Phase::Rendering(r) = &mut self.phase else { return Ok(Next::Waiting) };
        if r.stepping_run_in && r.render.run_in_block() {
            return Ok(Next::RunIn);
        }
        r.stepping_run_in = false;
        Ok(match r.render.next_block() {
            Some((chunk, n)) => Next::Block(chunk, n),
            None => Next::Done,
        })
    }

    /// Polls the creation jobs; builds the render once all are in. False while one is waiting.
    fn prepare(&mut self) -> std::result::Result<bool, RenderError> {
        let answers = self.host.as_ref().is_none_or(Host::creation_thread_answers);
        // The plug-in the main thread is stuck in, when it does not answer.
        let stuck: Option<std::sync::Arc<str>> =
            if answers { None } else { self.host.as_ref().and_then(|h| h.stuck().into_iter().next()).map(|s| s.plugin) };
        let Phase::Preparing { builder, jobs } = &mut self.phase else { return Ok(true) };
        let mut waiting = None;
        for (i, job) in jobs.iter_mut().enumerate() {
            let Some(pending) = &job.pending else { continue };
            match pending.poll() {
                Status::Ready(made) => {
                    job.pending = None;
                    job.made = Some(match made {
                        Ok(Some((made, inst))) => {
                            if made.refused_state {
                                self.issues.push(issue(&job.spec, Issue::RefusedState));
                            }
                            if made.plugin.refused_activation() {
                                self.issues.push(issue(&job.spec, Issue::CouldNotStart));
                            }
                            if let Some(inst) = inst {
                                self.instances.push(inst);
                                self.specs.push(job.spec.clone());
                            }
                            Some(made)
                        }
                        Ok(None) => {
                            let what =
                                if crate::cmd::midi_effect::listed(&job.spec.id) == Some(None) { Issue::NotInstalled } else { Issue::NotCreated };
                            self.issues.push(issue(&job.spec, what));
                            None
                        }
                        Err(()) => {
                            self.issues.push(issue(&job.spec, Issue::NotCreated));
                            None
                        }
                    });
                }
                Status::Waiting { .. } if answers => waiting = waiting.or(Some(i)),
                // Queued behind another plug-in's call that ran past its budget (E.4, second
                // class): the message names the plug-in the thread is stuck in (ruling D2).
                Status::Waiting { running: false } if stuck.is_some() => {
                    let spec = job.spec.clone();
                    return Err(RenderError::Stopped(self.behind_line(&spec, stuck.as_deref().unwrap_or_default())));
                }
                // Its own creation running past its budget, or its thread gone or shut down: the
                // host does not answer (E.4, second class).
                Status::Waiting { .. } | Status::Stuck | Status::Failed => {
                    let spec = job.spec.clone();
                    return Err(RenderError::Stopped(self.stop_line(&spec, "did not finish loading")));
                }
            }
        }
        if waiting.is_some() {
            return Ok(false);
        }
        let Some(builder) = builder.take() else { return Ok(true) };
        let made = jobs.iter_mut().map(|j| (j.spec.clone(), j.made.take().flatten())).collect();
        let render = builder.build(made).map_err(RenderError::Compile)?;
        let stepping_run_in = !self.instances.is_empty();
        self.phase = Phase::Rendering(Box::new(Rendering { render, servicing: None, serviced_at: None, stepping_run_in }));
        Ok(true)
    }

    /// The servicing check between two slices. False while a service is waiting.
    fn service(&mut self) -> std::result::Result<bool, RenderError> {
        if self.instances.is_empty() {
            return Ok(true);
        }
        let host = self.host();
        let Phase::Rendering(r) = &mut self.phase else { return Ok(true) };
        for _ in 0..2 {
            if let Some(servicing) = &mut r.servicing {
                match servicing.poll() {
                    Status::Ready(results) => {
                        for (spec, result) in self.specs.iter().zip(results) {
                            if result == OfflineServiced::Failed && !self.issues.iter().any(|x| same(x, spec, Issue::CouldNotRestart)) {
                                self.issues.push(issue(spec, Issue::CouldNotRestart));
                            }
                        }
                        r.servicing = None;
                        r.serviced_at = Some(r.render.slices_rendered());
                        return Ok(true);
                    }
                    Status::Waiting { .. } if servicing.thread_answers() => return Ok(false),
                    Status::Waiting { .. } | Status::Stuck | Status::Failed => {
                        let names = servicing.running_now().map_or_else(|| names(&self.instances), |b| b.plugin.to_string());
                        return Err(RenderError::Stopped(format!(
                            "{} stopped: {names} did not finish restarting (the plug-in host is not responding)",
                            self.what
                        )));
                    }
                }
            }
            // After a service, one slice first (E.3): a plug-in that keeps asking cannot hold it.
            let rendered = r.serviced_at.is_none_or(|at| r.render.slices_rendered() > at);
            if !rendered || !r.render.main_thread_requests_pending() {
                return Ok(true);
            }
            // Polled at once: an inline host on its main thread has run it already.
            r.servicing = Some(host.service_offline(self.id, &self.instances));
        }
        Ok(false)
    }

    /// Blocks until what the render waits for settles, or `max` (at most [`WAIT`]) has passed.
    /// Returns at once when it waits for nothing. For a render off the UI thread (E.2).
    pub fn settle(&self, max: Duration) {
        let max = max.min(WAIT);
        match &self.phase {
            Phase::Preparing { jobs, .. } => {
                if let Some(p) = jobs.iter().find_map(|j| j.pending.as_ref()) {
                    p.settle_within(max);
                }
            }
            Phase::Rendering(r) => {
                if let Some(s) = &r.servicing {
                    s.settle_within(max);
                }
            }
        }
    }

    /// What the render waits for, for the progress line: "Waiting for <plug-in>: <the running
    /// section's plug-in and call>" (ADR 0018 E.2), or `None` while it renders.
    #[must_use]
    pub fn waiting_for(&self) -> Option<String> {
        match &self.phase {
            Phase::Preparing { jobs, .. } => {
                let job = jobs.iter().find(|j| j.pending.is_some())?;
                let name = transit_plugin_host::plugin_name(&job.spec.id);
                let running = self.host.as_ref().and_then(Host::creation_thread_running);
                Some(match running {
                    Some(busy) => format!("Waiting for {name}: {}, {}", busy.plugin, busy.call),
                    None => format!("Waiting for {name}"),
                })
            }
            Phase::Rendering(r) => {
                let s = r.servicing.as_ref()?;
                Some(match s.running_now() {
                    Some(busy) => format!("Waiting for {}: {}, {}", names(&self.instances), busy.plugin, busy.call),
                    None => format!("Waiting for {}", names(&self.instances)),
                })
            }
        }
    }

    /// What the render's hosted inserts and instruments reported so far (E.4, first class), each
    /// once; read after the last block for the whole render. Hosted MIDI effect stages report
    /// through [`RangeRender::silent_midi_effects`].
    #[must_use]
    pub fn issues(&self) -> Vec<PluginIssue> {
        let mut out = self.issues.clone();
        if let Phase::Rendering(r) = &self.phase {
            for (track, slot) in r.render.failed_hosted_slots() {
                let plugin = self.specs.iter().find(|x| x.track == track && x.slot == slot).map_or_else(String::new, |x| x.id.clone());
                out.push(PluginIssue { track, slot, plugin, issue: Issue::ProcessingError });
            }
            // A built-in has no spec here: its entry takes the name from the session.
            for x in r.render.taken_out() {
                let plugin = self.specs.iter().find(|s| s.track == x.track && s.slot == x.slot).map_or_else(String::new, |s| s.id.clone());
                out.push(PluginIssue { track: x.track, slot: x.slot, plugin, issue: Issue::TakenOut { at: x.at, input: x.input } });
            }
        }
        // MIDI effect stages report through their own entries.
        out.retain(|x| transit_mix::midi_fx_of_slot(x.slot).is_none());
        out
    }

    /// "<What> stopped: <stuck plug-in> is not responding, so <plug-in> on <track> could not finish
    /// loading." (ADR 0018 E.4, second class, for a creation queued behind another plug-in's call.)
    fn behind_line(&self, spec: &InstanceSpec, stuck: &str) -> String {
        let name = transit_plugin_host::plugin_name(&spec.id);
        format!("{} stopped: {stuck} is not responding, so {name} on {} could not finish loading.", self.what, self.track_name(spec))
    }

    fn track_name(&self, spec: &InstanceSpec) -> &str {
        self.tracks.iter().find(|(id, _)| *id == spec.track).map_or("a track", |(_, n)| n.as_str())
    }

    /// "<What> stopped: <plug-in> on <track> <happened> (the plug-in host is not responding)".
    fn stop_line(&self, spec: &InstanceSpec, happened: &str) -> String {
        let name = transit_plugin_host::plugin_name(&spec.id);
        format!("{} stopped: {name} on {} {happened} (the plug-in host is not responding)", self.what, self.track_name(spec))
    }
}

/// The creation job of one hosted instance: made, restored and prepared on the plug-in main thread
/// by `factory` with VST3 offline parameter sampling on (E.7), and adopted offline there.
fn creation(
    spec: InstanceSpec,
    sr: f32,
    max_block: usize,
    factory: &OfflineFactory,
) -> impl FnOnce(&mut transit_plugin_host::Ctx) -> Made + Send + 'static {
    let factory = Arc::clone(factory);
    move |ctx| {
        // A creation that never returns is logged with its plug-in (issue #205).
        ctx.name_job(&spec.id);
        catch_unwind(AssertUnwindSafe(|| {
            let _offline = transit_vst3_host::offline_scope();
            factory(&spec, sr, max_block).map(|mut made| {
                let (plugin, inst) = ctx.adopt_offline(made.plugin);
                made.plugin = plugin;
                (made, inst)
            })
        }))
        .map_err(|payload| {
            log::error!("offline render: creating {} panicked", spec.id);
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(secondary);
            }
        })
    }
}

fn issue(spec: &InstanceSpec, issue: Issue) -> PluginIssue {
    PluginIssue { track: spec.track, slot: spec.slot, plugin: spec.id.clone(), issue }
}

fn same(x: &PluginIssue, spec: &InstanceSpec, issue: Issue) -> bool {
    x.track == spec.track && x.slot == spec.slot && x.issue == issue
}

fn names(instances: &[OfflineInstance]) -> String {
    let mut names: Vec<&str> = instances.iter().map(OfflineInstance::name).collect();
    names.dedup();
    names.join(", ")
}

/// A report entry's text: "Bass: <plug-in> (instrument) could not be created; its slot rendered
/// silent." (ADR 0018 E.4; the refused state worded as possibly partial). A plug-in taken out for
/// invalid audio: "Bass: <plug-in> (insert 2) put out invalid audio at 1:02.345; the track is
/// silent from there on."
#[must_use]
pub fn issue_entry(s: &transit_model::Session, x: &PluginIssue) -> String {
    let track = s.track(x.track).map_or("A track", |t| t.name.as_str());
    // A built-in's entry carries no id: the session's slot names it.
    let in_session = || {
        let t = s.track(x.track)?;
        let ins = if x.slot == transit_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(x.slot)?.as_ref() }?;
        Some(transit_dsp::plugin_info(&ins.plugin).map_or_else(|| crate::cmd::midi_effect::hosted_name(&ins.plugin), |info| info.name.to_string()))
    };
    let name = if x.plugin.is_empty() { in_session().unwrap_or_else(|| "a plug-in".into()) } else { crate::cmd::midi_effect::hosted_name(&x.plugin) };
    let place = if x.slot == transit_mix::INSTRUMENT_SLOT { "instrument".to_string() } else { format!("insert {}", x.slot + 1) };
    let state = match x.issue {
        Issue::NotInstalled => "is not installed; its slot rendered silent",
        Issue::NotCreated => "could not be created; its slot rendered silent",
        Issue::CouldNotStart => "could not start (it refused to activate); its slot rendered silent",
        Issue::RefusedState => "did not accept its stored state; it rendered in whatever state it was left in, which may be partly restored",
        Issue::CouldNotRestart => "could not restart; it is silent from that point",
        Issue::ProcessingError => "reported a processing error; those blocks are silent",
        Issue::TakenOut { at, input } => {
            // Minutes, seconds and milliseconds from the start of the timeline, rounded down.
            let ms = (s.sample_rate.seconds(at.max(0)) * 1000.0).floor() as u64;
            let time = format!("{}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000);
            let what = if input { "was fed invalid or far too loud audio" } else { "put out invalid audio" };
            return format!("{track}: {name} ({place}) {what} at {time}; the track is silent from there on.");
        }
    };
    format!("{track}: {name} ({place}) {state}.")
}

/// Adds each of `issues` to `entries` as [`issue_entry`] words it, once (a plug-in reported by
/// several renders of one command, or by both passes of a print, is named once).
pub(crate) fn add_entries(s: &transit_model::Session, issues: &[PluginIssue], entries: &mut Vec<String>) {
    for x in issues {
        let entry = issue_entry(s, x);
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
}

/// A render command's reply with the plug-in report (ADR 0018 E.4) as `plugin_issues`, only when
/// there is one: otherwise the reply is the object it always was.
pub(crate) fn with_entries(mut reply: serde_json::Value, entries: &[String]) -> serde_json::Value {
    if !entries.is_empty()
        && let Some(o) = reply.as_object_mut()
    {
        o.insert("plugin_issues".into(), serde_json::json!(entries));
    }
    reply
}

/// The engine's production factory, or (tests) the hooks'.
pub mod hooks {
    use super::*;

    /// The production factory: [`transit_mix::create_instance_for`].
    #[must_use]
    pub fn production() -> OfflineFactory {
        Arc::new(|spec: &InstanceSpec, sr: f32, max_block: usize| transit_mix::create_instance_for(spec, sr, max_block, || {}))
    }

    #[cfg(any(test, feature = "test-hooks"))]
    thread_local! {
        static HOOKS: std::cell::RefCell<Option<(Host, OfflineFactory)>> = const { std::cell::RefCell::new(None) };
    }

    /// Test seam (feature `test-hooks`): offline renders started on this thread make their hosted
    /// instances on `host` with `factory` until [`clear`].
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn install(host: Host, factory: OfflineFactory) {
        HOOKS.with(|h| *h.borrow_mut() = Some((host, factory)));
    }

    /// Ends [`install`].
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn clear() {
        HOOKS.with(|h| *h.borrow_mut() = None);
    }

    pub(super) fn current() -> (Option<Host>, OfflineFactory) {
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some((host, factory)) = HOOKS.with(|h| h.borrow().clone()) {
            return (Some(host), factory);
        }
        (None, production())
    }
}

/// Runs `render` to completion on this thread (a command's form, `transit-cli`, a script, a
/// worker), calling `block` with each block; between polls it waits at most [`WAIT`] at a time and
/// checks `cancelled` (ADR 0018 E.2). Never call it on the studio's UI thread on Windows or Linux:
/// step the render per frame there.
pub fn run_blocking(
    render: &mut OfflineRender,
    cancelled: &dyn Fn() -> bool,
    mut block: impl FnMut(&[Vec<f32>], usize) -> Result<()>,
    context: &str,
) -> Result<()> {
    loop {
        if cancelled() {
            return Err(EngineError::Io(format!("{} cancelled", render.what)));
        }
        match render.next_step().map_err(|e| e.into_engine(context))? {
            Next::Block(chunk, n) => block(chunk, n)?,
            Next::RunIn => {}
            Next::Waiting => render.settle(WAIT),
            Next::Done => return Ok(()),
        }
    }
}

/// A print of `track` through its inserts, pre-fader ([`transit_mix::render_track_pre_fader_timed`])
/// through the plug-in main thread (freeze, flatten, the track and clip bounces, commit): the
/// audio, the initial latency, and the plug-in report. `what` begins the stop message; a read of
/// a streamed take that fails while it renders refuses `cmd` (issue #523).
///
/// Run as a command on its own thread (`transit-cli`, a script), it renders to completion here.
/// Run inside a [`super::PrintJob`] step, it answers from the prints the job has rendered so far
/// and, for one it has not, asks the job for it and fails the command (rolled back), so the job
/// renders that print a frame at a time and runs the command again (module `print_job`).
pub fn print_track(s: &transit_model::Session, cmd: &str, track: TrackId, range: transit_time::Range, what: &'static str) -> Result<super::Print> {
    #[cfg(test)]
    super::PRINTS.with(|n| n.set(n.get() + 1));
    if let Some(answer) = super::print_job::from_job(s, cmd, track, range, what) {
        return answer;
    }
    let mut print = super::print_job::Printing::start(s, cmd, track, range, what);
    loop {
        match print.step(&mut || true)? {
            Some(done) => return Ok(done),
            None => print.settle(WAIT),
        }
    }
}

#[cfg(test)]
#[path = "offline_render_tests.rs"]
mod tests;
