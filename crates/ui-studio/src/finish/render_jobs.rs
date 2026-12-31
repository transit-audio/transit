//! The studio's renders that used to block the window (ADR 0018, amendment 2026-12-09, E.2 and
//! G.2): DAWproject export, freeze, flatten, and the track and clip bounces (Bounce in Place, which
//! the Commit shortcut opens too) run as stepped engine jobs, a slice per frame, in the export
//! progress window (`finish::bounce_dialog`: its title, bar, "Waiting for <plug-in>: …" line and
//! Cancel). Cancel leaves the document unchanged and no partial file. A print command's edit applies
//! in one undo step when its job completes, as before.
//!
//! Which form runs where: the track header and context menus (Freeze, Flatten), the Bounce in Place
//! form and the DAWproject dialog start these jobs ([`StudioApp::start_render`]). `StudioApp::run`
//! (automation and the assistant) keeps the command forms, which run each job to completion on the
//! calling thread, as `transit-cli` and scripts do; so does Export Stems (`file.bounce_stems`), which
//! has no studio surface of its own (the Export dialog's stems are consolidated or by output path).

use crate::StudioApp;
use serde_json::{Value, json};
use transit_engine::io::{DawprojectJob, PrintJob};
use transit_model::TrackId;

/// The job a render runs.
pub enum Job {
    Print(Box<PrintJob>),
    Dawproject(Box<DawprojectJob>),
}

/// What the studio says (and does) when the render completes.
pub enum Then {
    Freeze { name: String },
    Flatten { name: String },
    BounceInPlace { what: String, source: &'static str, name: String },
    Dawproject,
}

/// A render the studio steps per frame.
pub struct RenderRun {
    pub job: Job,
    /// The progress window's title: "Freezing Bass", "Exporting stems".
    pub title: String,
    pub then: Then,
}

impl RenderRun {
    /// The title, the bar's fraction and what the render waits for.
    pub fn shown(&self) -> (String, f32, Option<String>) {
        match &self.job {
            Job::Print(j) => (self.title.clone(), j.progress().0, j.waiting_for()),
            Job::Dawproject(j) => (self.title.clone(), j.progress(), j.waiting_for()),
        }
    }
}

impl StudioApp {
    /// Starts command `id` (`file.export_dawproject` or a print command) as a render stepped per
    /// frame, with `title` in the progress window and `then` when it completes. Plug-in states are
    /// stored first, as a command run stores them. The render's work starts now, as Export Audio's
    /// does when its job is built: a print command runs once (its first print is started, its
    /// creation jobs submitted, and the run rolled back), and a DAWproject export has started its
    /// first stem. Returns `{"started": id}` while it renders (the result arrives in the status
    /// line), or the command's own result or error when it needed no render.
    pub fn start_render(&mut self, id: &str, params: Value, title: String, then: Then) -> Result<Value, String> {
        // A real-time bounce too: the frame loop steps it alone, so a render started beside it would
        // wait unstepped and hold every edit until it ran.
        let busy = self.finish.render.is_some()
            || self.finish.job.is_some()
            || self.finish.path_job.is_some()
            || self.finish.consolidated_job.is_some()
            || self.finish.realtime.running.is_some();
        if busy {
            let why = "Finish or cancel the render first".to_string();
            self.status.set(why.clone());
            return Err(why);
        }
        self.capture_for_command()?;
        let job = match id {
            "file.export_dawproject" => transit_engine::cmd::export_dawproject_job(&self.engine, &params).map(|j| Job::Dawproject(Box::new(j))),
            _ => Ok(Job::Print(Box::new(PrintJob::new(&self.engine, id, params)))),
        };
        let mut job = job.map_err(|e| {
            self.status.set(e.to_string());
            e.to_string()
        })?;
        let first = match &mut job {
            Job::Print(j) => j.start(&mut self.engine).map_err(|e| e.to_string()),
            Job::Dawproject(_) => Ok(None),
        };
        match first {
            Ok(None) => {
                self.finish.render = Some(RenderRun { job, title, then });
                Ok(json!({"started": id}))
            }
            Ok(Some(v)) => {
                conclude(self, &RenderRun { job, title, then }, Ok(v.clone()));
                Ok(v)
            }
            Err(e) => {
                conclude(self, &RenderRun { job, title, then }, Err(e.clone()));
                Err(e)
            }
        }
    }

    /// Drops the render being stepped (Cancel): the document is unchanged and no partial file stays.
    /// True when there was one.
    pub fn cancel_render(&mut self) -> bool {
        let Some(run) = self.finish.render.take() else { return false };
        self.status.set(format!("{} cancelled", run.title));
        true
    }

    /// Runs the stepped render to its end on this thread (tests: the frame loop's steps, with the
    /// waits a worker would make between them).
    #[cfg(test)]
    pub fn finish_render_now(&mut self) {
        let ctx = egui::Context::default();
        let mut frames = 0;
        while self.finish.render.is_some() {
            frames += 1;
            assert!(frames < 1_000_000, "the render never finished");
            step(self, &ctx);
            if let Some(run) = &self.finish.render {
                match &run.job {
                    Job::Print(j) => j.settle(transit_engine::io::offline_render::WAIT),
                    Job::Dawproject(j) => j.settle(transit_engine::io::offline_render::WAIT),
                }
            }
        }
    }
}

/// One frame of the render: at most about 30 ms of rendering, never a wait for the plug-in main
/// thread (a render that waits returns at once and the next frame polls again).
pub fn step(app: &mut StudioApp, ctx: &egui::Context) {
    let Some(run) = &mut app.finish.render else { return };
    let until = std::time::Instant::now() + std::time::Duration::from_millis(30);
    let more = || std::time::Instant::now() < until;
    let done: Result<Option<Value>, String> = match &mut run.job {
        Job::Print(j) => j.step(&mut app.engine, more).map_err(|e| e.to_string()),
        Job::Dawproject(j) => j.step(more).map(|d| d.map(|r| transit_engine::cmd::dawproject_reply(&mut app.engine, &r))).map_err(|e| e.to_string()),
    };
    let reply = match done {
        Ok(None) => {
            ctx.request_repaint();
            return;
        }
        Ok(Some(v)) => Ok(v),
        Err(e) => Err(e),
    };
    let Some(run) = app.finish.render.take() else { return };
    conclude(app, &run, reply);
}

/// A render's end: what a print queued for the transport is admitted, as after a command run, and
/// the status line says the result or the error.
fn conclude(app: &mut StudioApp, run: &RenderRun, reply: Result<Value, String>) {
    let _ = app.admit(crate::host::Cause::Commands);
    match reply {
        Err(e) => {
            log::warn!("{}: {e}", run.title);
            app.status.set(e);
        }
        Ok(v) => finished(app, &run.then, &v),
    }
}

/// The status line (and focus) once a render completed: what each surface said before its render
/// moved here, plus the plug-in report (ADR 0018 E.4).
fn finished(app: &mut StudioApp, then: &Then, v: &Value) {
    let mut said = match then {
        Then::Freeze { name } => format!("Froze {name} to audio: its plug-ins are off (Unfreeze to edit)"),
        Then::Flatten { name } => format!("Flattened {name} to audio; its instrument and inserts are removed (Undo restores them)"),
        Then::BounceInPlace { what, source, name } => match v["tracks"][0].as_u64() {
            Some(id) => {
                let dest = TrackId(id);
                app.focus(dest);
                let mut said = format!("Bounced {what} to {} (source {source})", app.track_name(dest));
                // The engine's notice when the part before bar 1 stops playing (ADR 0052 decision 10).
                if let Some(notice) = v["notice"].as_str() {
                    said.push_str(&format!(". {notice}"));
                }
                said
            }
            None => format!("Nothing to bounce on {name}: it has no clips"),
        },
        Then::Dawproject => {
            let path = v["path"].as_str().unwrap_or_default().to_string();
            let stems = v["stems"].as_u64().unwrap_or(0);
            let external: Vec<_> = v["left_out"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let note = if external.is_empty() { String::new() } else { format!("; External Instrument audio left out: {}", external.join(", ")) };
            let mut said = format!("Exported DAWproject to {path} ({stems} stems{note})");
            if let Some(notice) = v["notice"].as_str() {
                said.push_str(&format!(". {notice}"));
            }
            said
        }
    };
    for entry in v["plugin_issues"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        said.push_str(&format!(" {entry}"));
    }
    app.status.set(said);
}

#[cfg(test)]
#[path = "render_jobs_tests.rs"]
mod tests;
