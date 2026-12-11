//! Track prints as stepped jobs (ADR 0018, amendment 2026-12-09, E.2 and G.2): freeze, flatten,
//! `track.bounce`, `track.commit` and `clip.bounce` render each track through its inserts
//! ([`super::offline_render::print_track`]) and then edit the document in one undo step.
//!
//! As a command (`transit-cli`, a script, automation) each runs on its own thread to completion:
//! `print_track` renders there, waiting for the plug-in main thread in waits of at most 50 ms.
//!
//! In the studio a [`PrintJob`] runs the same command without blocking the UI thread: it runs the
//! command with a print cache installed on its thread. A print the cache does not hold yet is not
//! rendered there: `print_track` starts it ([`Printing`]) and fails the command, which the engine
//! rolls back (commands never leave half-applied edits). The job then renders that print a slice
//! per frame and runs the command again; the command finds the prints it asked for, in the order
//! it asked for them, and the run that finds them all applies its edit as the one undo step it
//! always was. Dropping the job (Cancel) leaves the document as it was: every run before the last
//! was rolled back.

use super::DiskReads;
use super::offline_render::{Next, OfflineRender, PluginIssue, WAIT};
use crate::{Engine, EngineError, Result};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;
use transit_model::{Session, TrackId};
use transit_time::Range;

/// A finished print: the audio (the left channel alone for a mono track), the render's initial
/// latency and what its hosted plug-ins reported.
#[derive(Clone, Debug)]
pub struct Print {
    pub audio: Vec<Vec<f32>>,
    pub latency: usize,
    pub issues: Vec<PluginIssue>,
}

/// One print being rendered, a slice per step.
pub struct Printing {
    track: TrackId,
    range: Range,
    mono: bool,
    len: usize,
    out: Vec<Vec<f32>>,
    render: OfflineRender,
    /// The command that asked for the print, for its refusal.
    cmd: String,
    /// The streamed takes' failure counts when the print started: a read that fails while it
    /// renders refuses the command (issue #523), however many frames the render took.
    reads: DiskReads,
}

impl Printing {
    /// Starts the print of `track` over `range` for command `cmd` (its creation jobs are submitted
    /// now).
    pub(crate) fn start(s: &Session, cmd: &str, track: TrackId, range: Range, what: &'static str) -> Printing {
        let reads = DiskReads::watch(s, Some(&[track]), range);
        let builder = transit_mix::prepare_track_pre_fader(s, track, range);
        let mono = builder.mono();
        let len = usize::try_from(builder.range().len().max(0)).unwrap_or(0);
        let nch = transit_mix::source_channels(builder.session(), None);
        let out = (0..nch).map(|_| Vec::with_capacity(len)).collect();
        Printing { track, range, mono, len, out, render: OfflineRender::start(builder, what), cmd: cmd.to_string(), reads }
    }

    /// Renders until `more` says stop (at least one block) or the render waits for the plug-in
    /// main thread; the print once complete. A read of a streamed take that failed meanwhile
    /// refuses the command instead, and the print is discarded.
    pub(crate) fn step(&mut self, more: &mut dyn FnMut() -> bool) -> Result<Option<Print>> {
        loop {
            match self.render.next_step().map_err(|e| e.into_engine(""))? {
                Next::Block(chunk, n) => {
                    for (o, c) in self.out.iter_mut().zip(chunk) {
                        o.extend_from_slice(c.get(..n).unwrap_or_default());
                    }
                }
                Next::RunIn => {}
                Next::Waiting => return Ok(None),
                Next::Done => {
                    self.reads.verify(&self.cmd)?;
                    let mut audio = std::mem::take(&mut self.out);
                    if self.mono {
                        audio.truncate(1);
                    }
                    let latency = self.render.render().map_or(0, transit_mix::RangeRender::initial_latency);
                    return Ok(Some(Print { audio, latency, issues: self.render.issues() }));
                }
            }
            if !more() {
                return Ok(None);
            }
        }
    }

    /// Blocks at most `max` (at most 50 ms) while the print waits for the plug-in main thread.
    pub(crate) fn settle(&self, max: Duration) {
        self.render.settle(max);
    }

    fn progress(&self) -> f32 {
        let done = self.out.first().map_or(0, Vec::len);
        (done as f64 / self.len.max(1) as f64).min(1.0) as f32
    }
}

/// The prints a [`PrintJob`]'s command run may take, in the order the command asks for them.
struct Replay {
    done: Vec<(TrackId, Range, Print)>,
    next: usize,
    wanted: Option<Printing>,
}

thread_local! {
    static REPLAY: RefCell<Option<Replay>> = const { RefCell::new(None) };
}

/// The message of the error a command run fails with when it asked for a print not rendered yet
/// (never shown: the job renders the print and runs the command again).
const PENDING: &str = "a print is being rendered";

/// `print_track` inside a [`PrintJob`]'s command run: the print the job rendered for this call, or
/// (one not rendered yet) the print started for the job and an error that rolls the command back.
/// `None` outside a job.
pub(crate) fn from_job(s: &Session, cmd: &str, track: TrackId, range: Range, what: &'static str) -> Option<Result<Print>> {
    REPLAY.with(|cell| {
        let mut cell = cell.borrow_mut();
        let replay = cell.as_mut()?;
        let i = replay.next;
        replay.next += 1;
        if let Some((t, r, print)) = replay.done.get(i) {
            if *t == track && *r == range {
                return Some(Ok(print.clone()));
            }
            return Some(Err(EngineError::Internal("print job".into(), "the command asked for its prints in another order".into())));
        }
        replay.wanted = Some(Printing::start(s, cmd, track, range, what));
        Some(Err(EngineError::Io(PENDING.into())))
    })
}

/// A print command (freeze, flatten, `track.bounce`, `track.commit`, `clip.bounce`) run a slice at a
/// time (see the module docs).
pub struct PrintJob {
    id: String,
    params: Value,
    /// The document the job started on: a change to it meanwhile ends the job.
    doc: Arc<Session>,
    done: Vec<(TrackId, Range, Print)>,
    current: Option<Printing>,
}

/// The commands that print tracks through their inserts.
pub const PRINT_COMMANDS: [&str; 5] = ["track.freeze", "track.flatten", "track.bounce", "track.commit", "clip.bounce"];

impl PrintJob {
    /// The job for command `id` with `params` on `e`'s document. Nothing runs until
    /// [`PrintJob::start`] or the first step.
    pub fn new(e: &Engine, id: &str, params: Value) -> PrintJob {
        PrintJob { id: id.to_string(), params, doc: e.session_arc(), done: Vec::new(), current: None }
    }

    /// The job's first command run, rendering nothing: its first print is started (the creation
    /// jobs of its hosted plug-ins submitted, as an export's are when it is built) and the run
    /// rolled back. The command's result or error when it asked for no print.
    pub fn start(&mut self, e: &mut Engine) -> Result<Option<Value>> {
        debug_assert!(self.current.is_none() && self.done.is_empty(), "a print job starts once");
        // With no print in progress, a step runs the command before anything renders, and a
        // budget that is already spent returns as soon as it asked for a print.
        self.step(e, || false)
    }

    /// The command this job runs.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Runs until `more` says stop or a print waits for the plug-in main thread. Returns the
    /// command's result once it applied its edit (one undo step), with `plugin_issues` added when
    /// a print's plug-ins reported something (ADR 0018 E.4). The document is unchanged until then.
    pub fn step(&mut self, e: &mut Engine, mut more: impl FnMut() -> bool) -> Result<Option<Value>> {
        loop {
            if let Some(p) = &mut self.current {
                match p.step(&mut more)? {
                    Some(print) => {
                        self.done.push((p.track, p.range, print));
                        self.current = None;
                    }
                    None => return Ok(None),
                }
            }
            if !Arc::ptr_eq(&self.doc, &e.session_arc()) {
                return Err(EngineError::Io("the session changed while it was being rendered; nothing was applied".into()));
            }
            REPLAY.with(|cell| *cell.borrow_mut() = Some(Replay { done: std::mem::take(&mut self.done), next: 0, wanted: None }));
            let result = e.execute(&self.id, &self.params);
            let replay = REPLAY.with(|cell| cell.borrow_mut().take());
            let Some(replay) = replay else { return Err(EngineError::Internal(self.id.clone(), "the print cache went away".into())) };
            self.done = replay.done;
            if let Some(next) = replay.wanted {
                // Rolled back: render the print it asked for, then run it again.
                self.current = Some(next);
                if !more() {
                    return Ok(None);
                }
                continue;
            }
            return result.map(|mut v| {
                let issues: Vec<String> =
                    self.done.iter().flat_map(|(_, _, p)| p.issues.iter()).map(|x| super::offline_render::issue_entry(e.session(), x)).collect();
                if !issues.is_empty()
                    && let Some(o) = v.as_object_mut()
                {
                    o.insert("plugin_issues".into(), json!(issues));
                }
                Some(v)
            });
        }
    }

    /// The print being rendered, from 0 to 1, and how many prints are done.
    pub fn progress(&self) -> (f32, usize) {
        (self.current.as_ref().map_or(0.0, Printing::progress), self.done.len())
    }

    /// What the current print waits for ("Waiting for <plug-in>: …").
    pub fn waiting_for(&self) -> Option<String> {
        self.current.as_ref().and_then(|p| p.render.waiting_for())
    }

    /// Blocks at most `max` (at most 50 ms) while the current print waits for the plug-in main
    /// thread; at once otherwise.
    pub fn settle(&self, max: Duration) {
        if let Some(p) = &self.current {
            p.settle(max);
        }
    }

    /// The job run to completion on this thread (what a command form does), checking `cancelled`
    /// between waits.
    pub fn run(mut self, e: &mut Engine, cancelled: &dyn Fn() -> bool) -> Result<Value> {
        loop {
            if cancelled() {
                return Err(EngineError::Io("Render cancelled".into()));
            }
            if let Some(v) = self.step(e, || !cancelled())? {
                return Ok(v);
            }
            self.settle(WAIT);
        }
    }
}
