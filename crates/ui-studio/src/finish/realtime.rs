//! File > Bounce in real time (ADR 0027, ADR 0020 slice 3): a mix with an External Instrument is
//! rendered by playing it through the live device, so the bounce is what the user hears. The
//! engine checks what it can see (`transit_engine::cmd::realtime_plan`); the app checks the
//! device (open, duplex, no measurement running, the ports present), then the Player plays the
//! range from its pre-roll and keeps Main and the returns ([`transit_playback::realtime_render`]).
//! The dialog shows "Rendering in real time… bar N of M" with Cancel; Cancel, a failure and a
//! device loss stop playback, release the synths' notes and remove the partial files.
//!
//! With a Player the render is the lifecycle's Rendering phase (ADR 0062 section 11, slice S2e):
//! the render start is E1, whose render Play the Player port submits through
//! [`StudioApp::begin_realtime`]; each step polls it (E3a, its Stops tracked or owed) and feeds a
//! collected result through E3; a cancel (E2, All Notes Off, a session replacement, device trouble,
//! a fault) returns the Stops not reported before and a writer result already finished, which E3
//! also receives. The retired render's description, reason and result are kept here (`Retired`)
//! until the phase leaves Rendering; its selected message is then retained for presentation at H3r.
//! Without a Player only the test fake renders, as before.

use crate::StudioApp;
use crate::host::lifecycle::{CancelReason, RenderOutcome, TransportPhase};
use serde_json::{Value, json};
use std::path::PathBuf;
use transit_model::{MidiOutput, TrackId};
use transit_playback::action_lane::Sequence;
use transit_playback::realtime_render::{FileSink, RealtimeError, RealtimeSpec, RenderReport, RenderStops, Rendered, StemSpec};

/// The refusal of a transport start while a real-time render plays.
pub(crate) const REFUSED_TRANSPORT: &str = "Rendering in real time: cancel the render first";

/// What Cancel leaves on the status line.
pub(crate) const CANCELLED: &str = "Render cancelled. Nothing was written.";

/// What All MIDI Notes Off during a render leaves: the render is cancelled, not finished with its
/// notes cut off.
pub(crate) const CANCELLED_PANIC: &str = "Render cancelled by All MIDI Notes Off. Nothing was written.";

/// Why a render ended when the audio device was re-opened under it.
pub(crate) const CANCELLED_REOPEN: &str = "Render stopped: the audio device was re-opened. Nothing was written.";

/// A render cancelled because the session was replaced (D8, record section 11).
pub(crate) const CANCELLED_SESSION: &str = "Render cancelled: the session was replaced.";

/// Added to a cancel's text only when the cancel returned a successful finished result.
pub(crate) const FILES_KEPT: &str = " The finished files were kept.";

/// The sentence a cancel's text drops when the cancel returned a successful finished result.
const NOTHING_WRITTEN: &str = " Nothing was written.";

/// The commands a real-time render refuses while it plays: they would move or stop the playhead.
const TRANSPORT: [&str; 15] = [
    "transport.play",
    "transport.toggle",
    "transport.record",
    "transport.half_speed",
    "transport.play_selection",
    "transport.stop",
    "transport.locate",
    "transport.rtz",
    "transport.pause",
    "transport.rewind",
    "transport.fast_forward",
    "transport.go_to_end",
    "transport.loop",
    "edit.play_timeline",
    "instrument.measure_external",
];

/// A real-time render the dialog started.
#[derive(Debug, Clone)]
pub struct Rendering {
    pub path: PathBuf,
    pub stems: Vec<PathBuf>,
    pub range: transit_time::Range,
    pub tracks: Vec<TrackId>,
    pub uncompensated: Vec<String>,
    /// The session's rate when the render started: its result is described at that rate, even
    /// when it is shown after a session replacement (record section 11).
    pub sample_rate: transit_time::SampleRate,
}

/// A stand-in for the Player's real-time render, driven by tests. With a Player open it submits
/// the render's Play and Stops on that Player, so the lifecycle tracks real sequences: the start
/// plays from the pre-roll; a poll after `captured` (or with a `result`) submits the
/// capture-complete Stop once, as the Player's own poll does, an unsent one reported owed; a cancel
/// submits its Stop and returns `cancel_result`, a writer that had already finished.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct FakeRender {
    pub started: Vec<RealtimeSpec>,
    pub done: u64,
    pub result: Option<Result<Rendered, RealtimeError>>,
    pub cancelled: usize,
    pub no_device: bool,
    pub output_only: bool,
    pub measuring: bool,
    pub captured: bool,
    pub stopped: bool,
    pub cancel_result: Option<Result<Rendered, RealtimeError>>,
    /// The tracks the render reports as silenced by a plug-in, handed over with `result`.
    pub silenced: Vec<transit_playback::realtime_render::SilencedTrack>,
    /// The fake job is gone (cancelled, or its result collected): a poll or cancel finds none.
    pub ended: bool,
}

/// A render the lifecycle retired (cancelled, its result collected, its Play refused), kept until
/// the Rendering phase settles or is retired, for its message (record section 11: the host retains
/// the full result through settlement).
#[derive(Debug, Default)]
pub struct Retired {
    pub rendering: Option<Rendering>,
    pub reason: Option<CancelReason>,
    pub result: Option<Result<Rendered, RealtimeError>>,
}

/// The real-time render's state in the bounce dialog.
#[derive(Debug, Default)]
pub struct RealtimeState {
    /// The live render's description (with a Player: the Rendering phase's live job).
    pub running: Option<Rendering>,
    /// How the last render ended, when something other than its own outcome ended it.
    pub ended: Option<String>,
    /// The retired render, until the phase leaves Rendering.
    pub retired: Option<Retired>,
    /// The parameters of the render start being admitted (E1), for the Player port's submission.
    pub(crate) spec: Option<Value>,
    /// A writer result a cancel or poll returned, still to feed through E3.
    pub(crate) feedback: Option<RenderOutcome>,
    /// The message of a render whose phase left Rendering, shown at H3r.
    pub(crate) message: Option<String>,
    /// What the finished render reported about plug-ins taken out, worded as an offline export's
    /// report words it when the result arrived (the session was the render's then); said with
    /// the result.
    pub(crate) issues: Vec<String>,
    #[cfg(test)]
    pub(crate) fake: Option<FakeRender>,
}

impl RealtimeState {
    /// Keep what a retirement returned: the render's description, the first reason, the first
    /// result (a collected result stands); a new result is fed through E3.
    fn retire(&mut self, rendering: Option<Rendering>, reason: Option<CancelReason>, result: Option<Result<Rendered, RealtimeError>>) {
        let retired = self.retired.get_or_insert_with(Retired::default);
        if retired.rendering.is_none() {
            retired.rendering = rendering;
        }
        if retired.reason.is_none() {
            retired.reason = reason;
        }
        if retired.result.is_none()
            && let Some(result) = result
        {
            self.feedback = Some(if result.is_ok() { RenderOutcome::Completed } else { RenderOutcome::Failed });
            retired.result = Some(result);
        }
    }
}

/// The Stops of a report as the lifecycle books them: each submitted one tracked, an unsent one
/// owed, and a Stop refused by a fault as `Faulted`, which creates no fact and brings R13 (the
/// fault retires everything, the render's earlier Stops included).
pub(crate) fn render_stops(stops: &RenderStops) -> Vec<crate::host::lifecycle::Submitted<Sequence>> {
    use crate::host::lifecycle::Submitted;
    let mut out: Vec<_> = stops.submitted.iter().copied().map(Submitted::Tracked).collect();
    if stops.owed {
        out.push(Submitted::Refused("The audio engine could not take the render's Stop yet.".into()));
    }
    if stops.faulted {
        out.push(Submitted::Faulted);
    }
    out
}

/// What a real-time render needs of the device, as the app sees it now.
#[derive(Debug, Clone, Default)]
pub struct Conditions {
    /// The audio side is lost: which device it was and what to do.
    pub dead: Option<String>,
    pub live: bool,
    pub duplex: bool,
    /// The open input is not monitored, so what the hardware returns would be written as silence:
    /// the input by name, and what to do.
    pub unheard: Option<String>,
    pub playing: bool,
    /// EXT is on: there is an effective sync source, so transit does not run its own transport.
    pub following: bool,
    /// A measurement runs (an External Instrument's, a hardware insert's, a loop calibration).
    pub measuring: bool,
    /// The External Instrument whose MIDI port is missing, by its port's label.
    pub missing_port: Option<String>,
}

/// Why the device cannot render in real time now, in ADR 0020 decision 7's words; `None` when it can.
#[must_use]
pub fn device_blocker(c: &Conditions) -> Option<String> {
    Some(if let Some(dead) = &c.dead {
        dead.clone()
    } else if !c.live {
        "No audio device".into()
    } else if !c.duplex {
        "Needs a duplex device".into()
    } else if let Some(why) = &c.unheard {
        why.clone()
    } else if c.following {
        crate::midi_sync::follow::RENDER_REFUSED.into()
    } else if c.playing {
        "Stop the transport to render in real time.".into()
    } else if c.measuring {
        "A measurement is running: wait for it or cancel it.".into()
    } else if let Some(port) = &c.missing_port {
        format!("{port} missing: notes are not sent")
    } else {
        return None;
    })
}

/// "Rendering in real time… bar 3 of 8".
#[must_use]
pub fn progress_text(bar: i64, of: i64) -> String {
    format!("Rendering in real time\u{2026} bar {bar} of {of}")
}

/// The message of an engine refusal, without the command's prefix.
fn said(e: &transit_engine::EngineError) -> String {
    match e {
        transit_engine::EngineError::BadParams(_, m) => m.clone(),
        other => other.to_string(),
    }
}

impl StudioApp {
    /// What a real-time render needs of the device now.
    pub(crate) fn realtime_conditions(&self) -> Conditions {
        let s = self.engine.session();
        let view = crate::midi_output::OutputView::read(self.player.as_ref());
        let missing_port = s
            .tracks
            .iter()
            .filter(|t| !t.inactive && t.freeze.is_none() && t.external_instrument().is_some())
            .find(|t| matches!(t.midi_output, MidiOutput::External { .. }) && view.missing(t.id, &t.midi_output))
            .map(|t| view.port_label(&t.midi_output));
        let player = self.player.as_ref().filter(|p| !p.silent);
        let c = Conditions {
            dead: self.dead_refusal(),
            live: player.is_some(),
            duplex: player.is_some_and(transit_playback::Player::duplex),
            unheard: self.unheard_return(),
            playing: self.exclusive_blocked(),
            following: self.ext_refuses_render(),
            measuring: self.external_measure.running.is_some()
                || self.audio_devices.measuring.is_some()
                || player.is_some_and(|p| p.external_measure_running() || p.hardware_probe_running() || p.loop_calibration_running()),
            missing_port,
        };
        #[cfg(test)]
        if let Some(f) = &self.finish.realtime.fake {
            return Conditions { live: !f.no_device, duplex: !f.output_only, measuring: f.measuring, missing_port: None, ..c };
        }
        c
    }

    /// Why `p` (a `file.bounce_mix` in real time) cannot start now: the engine's checks first,
    /// then the device's; before both, a lost audio side, which the engine knows only as a transport
    /// that is not free. `None` when it can.
    pub(crate) fn realtime_blocker(&self, p: &Value) -> Option<String> {
        if let Some(dead) = self.dead_refusal() {
            return Some(dead);
        }
        if let Err(e) = transit_engine::cmd::realtime_plan(&self.engine, p) {
            return Some(said(&e));
        }
        device_blocker(&self.realtime_conditions())
    }

    /// Commands a running real-time render refuses, and `file.bounce_mix {mode: "realtime"}`,
    /// which the app runs itself. `None`: not for this module.
    pub(crate) fn realtime_intercept(&mut self, id: &str, p: &Value) -> Option<Result<Value, String>> {
        if self.finish.realtime.running.is_some() && id == "event.all_notes_off" {
            // A panic cancels the render (release, partial files removed), then runs as usual. With
            // a Player its own row cancels it (C11 in Rendering: the render first, then the
            // release), and the render's message is shown when the phase settles (E5).
            if self.player.is_none() {
                let _ = self.admit(crate::host::Cause::RenderCancel);
                self.status.set(CANCELLED_PANIC);
            }
            self.finish.realtime.ended = Some(CANCELLED_PANIC.into());
            if matches!(self.dialog, Some(crate::Dialog::Bounce)) {
                self.dialog = None;
            }
            return None;
        }
        if self.render_in_progress() && TRANSPORT.contains(&id) {
            self.status.set(REFUSED_TRANSPORT);
            return Some(Err(self.status.last_text()));
        }
        let realtime =
            id == "file.bounce_mix" && transit_engine::cmd::realtime_plan_mode(p).is_ok_and(|m| m == transit_engine::cmd::RenderMode::Realtime);
        realtime.then(|| {
            // Before the plan is checked: with the device gone nothing else about it matters.
            let r = match self.dead_refusal() {
                Some(dead) => Err(dead),
                None => self.admit(crate::host::Cause::RenderStart(p.clone())).map(|_| self.take_render_reply()),
            };
            if let Err(why) = &r {
                self.status.set(why);
            }
            r
        })
    }

    /// The render owns the transport: the Rendering phase with a Player (record section 11); with
    /// no Player only the test fake renders (a render needs a device), its description running.
    pub(crate) fn render_in_progress(&self) -> bool {
        if self.player.is_some() { matches!(self.lifecycle.phase, TransportPhase::Rendering { .. }) } else { self.finish.realtime.running.is_some() }
    }

    /// Start `p` with no Player (only the test fake renders then) and return at once.
    pub(crate) fn start_realtime(&mut self, p: &Value) -> Result<Value, String> {
        if self.finish.realtime.running.is_some() {
            return Err("A real-time render is already running.".into());
        }
        self.begin_realtime(p, false).map(|(reply, _)| reply)
    }

    /// Check and start `p` on the live Player: the reply, and the render Play's sequence (none
    /// with no Player: the test fake). The Player port's render Play submission (E1) with a Player:
    /// `admitted`, E1 already required `exclusive_ok` and the phase is the render's own, so the
    /// device conditions do not count it as a running transport.
    pub(crate) fn begin_realtime(&mut self, p: &Value, admitted: bool) -> Result<(Value, Option<Sequence>), String> {
        self.finish.realtime.ended = None;
        let plan = transit_engine::cmd::realtime_plan(&self.engine, p).map_err(|e| said(&e))?;
        let conditions = self.realtime_conditions();
        if let Some(why) = device_blocker(&Conditions { playing: conditions.playing && !admitted, ..conditions }) {
            return Err(why);
        }
        // The plan must have this machine's table (the returns' channels and C) as it is now.
        self.sync_io();
        let s = self.engine.session_arc();
        let rate = s.sample_rate.hz();
        // C as the live plan compensates it: decision 4's lookup through the Player's own table.
        let io = self.player.as_ref().map(transit_playback::Player::io_map);
        let reports = io.as_deref().map(|io| transit_mix::external_report(&s, io, io.inputs, true, rate, &[])).unwrap_or_default();
        let stems: Vec<StemSpec> = plan
            .stems
            .iter()
            .map(|st| StemSpec {
                track: st.track,
                channels: st.channels.clone(),
                latency: reports.iter().find(|r| r.track == st.track).and_then(|r| r.latency).or(st.latency).unwrap_or(0),
                gain: transit_dsp::db_to_gain(st.gain_db),
            })
            .collect();
        let block = i64::from(self.device_buffer().unwrap_or(512));
        let reach = stems.iter().map(|st| i64::from(st.latency)).max().unwrap_or(0);
        let spec = RealtimeSpec {
            start: plan.range.start,
            len: u64::try_from(plan.range.len()).unwrap_or(0),
            main_channels: u16::try_from(plan.channels).unwrap_or(2),
            preroll: reach.max(block),
            stems,
        };
        let files: Vec<Option<(PathBuf, usize)>> = plan.stems.iter().map(|st| st.path.clone().map(|p| (p, st.channels.len()))).collect();
        let rendering = Rendering {
            path: plan.path.clone(),
            stems: plan.stems.iter().filter_map(|st| st.path.clone()).collect(),
            range: plan.range,
            tracks: plan.stems.iter().map(|st| st.track).collect(),
            uncompensated: plan.uncompensated(),
            sample_rate: s.sample_rate,
        };
        #[cfg(test)]
        let fake = self.finish.realtime.fake.as_mut().map(|f| {
            f.started.push(spec.clone());
            f.stopped = false;
            f.ended = false;
        });
        #[cfg(not(test))]
        let fake: Option<()> = None;
        let sequence = match (fake, &self.player) {
            // The test fake on a Player: the render's Play from its pre-roll, on that Player.
            (Some(()), Some(player)) => Some(
                player.play(spec.start.saturating_sub(spec.preroll.max(0)), None, None).map_err(|e| format!("playback could not start: {e:?}"))?,
            ),
            (Some(()), None) => None,
            (None, _) => {
                let sink = FileSink::create(&plan.path, plan.channels, Some(plan.mask), &files, &plan.opts, rate, spec.len)?;
                let player = self.player.as_ref().filter(|p| !p.silent).ok_or("No audio device")?;
                Some(player.start_realtime_render(&spec, Box::new(sink))?)
            }
        };
        let out = json!({
            "running": true,
            "path": rendering.path.to_string_lossy(),
            "stems": rendering.stems.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            "uncompensated": rendering.uncompensated,
        });
        self.finish.realtime.issues.clear();
        self.finish.realtime.running = Some(rendering);
        Ok((out, sequence))
    }

    /// Bars done and bars in all of the running render; `None` when none runs.
    pub(crate) fn realtime_progress(&self) -> Option<(i64, i64, f32)> {
        let r = self.finish.realtime.running.as_ref()?;
        #[cfg(test)]
        let done = self.finish.realtime.fake.as_ref().map(|f| f.done);
        #[cfg(not(test))]
        let done: Option<u64> = None;
        let done = done.or_else(|| self.player.as_ref().and_then(|p| p.realtime_render_progress()).map(|p| p.done)).unwrap_or(0);
        let s = self.engine.session();
        // The ruler's numbering, bars before bar 1 included (a render from the pre-count zone).
        // Keep its nearest-tick rounding for the inclusive start and current position. The end is
        // exclusive, so an end at or before the barline's sample belongs to the preceding bar.
        let first = s.tempo.bar_beat_at(r.range.start, s.sample_rate).bar;
        let end = s.tempo.bar_beat_at(r.range.end, s.sample_rate);
        let end_barline = s.tempo.tick_to_samples(s.tempo.bar_start_tick(end.bar), s.sample_rate);
        let last = if end.beat == 1 && end.tick == 0 && r.range.end <= end_barline { end.bar.saturating_sub(1) } else { end.bar };
        let of = last - first + 1;
        let at = r.range.start.saturating_add(i64::try_from(done).unwrap_or(0)).min(r.range.end - 1);
        let fraction = (done as f64 / r.range.len().max(1) as f64).clamp(0.0, 1.0) as f32;
        let current = s.tempo.bar_beat_at(at, s.sample_rate).bar;
        Some(((current - first + 1).clamp(1, of.max(1)), of.max(1), fraction))
    }

    /// The no-Player poll of the test fake's render.
    fn poll_realtime(&mut self) -> Option<Result<Rendered, RealtimeError>> {
        #[cfg(test)]
        if let Some(f) = self.finish.realtime.fake.as_mut() {
            let result = f.result.take();
            let silenced = if result.is_some() { std::mem::take(&mut f.silenced) } else { Vec::new() };
            self.keep_render_issues(&silenced);
            return result;
        }
        Some(Err(RealtimeError::DeviceLost))
    }

    /// Per frame (H3r): with a Player the Rendering phase's poll, result and settlement; without one
    /// the test fake's render, collected and said as before.
    pub(crate) fn step_realtime(&mut self) {
        if self.player.is_some() {
            self.step_render_phase();
            return;
        }
        let Some(r) = self.finish.realtime.running.clone() else { return };
        let Some(done) = self.poll_realtime() else { return };
        self.finish.realtime.running = None;
        let said_text = self.realtime_result_text(&r, done);
        self.status.set(said_text);
        if matches!(self.dialog, Some(crate::Dialog::Bounce)) {
            self.dialog = None;
        }
    }

    /// Keeps what a finished render reported about plug-ins taken out, each as the entry an
    /// offline export's report has for it: "Keys: Gain (insert 1) put out invalid audio at
    /// 0:01.500; the track is silent from there on."
    fn keep_render_issues(&mut self, silenced: &[transit_playback::realtime_render::SilencedTrack]) {
        use transit_engine::io::{PluginIssue, PluginIssueKind};
        use transit_mix::ContainedCause;
        for x in silenced {
            let issue = match (x.by.cause, x.by.at) {
                (ContainedCause::Invalid | ContainedCause::Input, Some(at)) => {
                    PluginIssueKind::TakenOut { at, input: x.by.cause == ContainedCause::Input }
                }
                _ => PluginIssueKind::ProcessingError,
            };
            // No id: the entry names the plug-in from the session's slot, hosted or built in.
            let entry = transit_engine::io::issue_entry(
                self.engine.session(),
                &PluginIssue { track: x.track, slot: x.by.slot, plugin: String::new(), issue },
            );
            if !self.finish.realtime.issues.contains(&entry) {
                self.finish.realtime.issues.push(entry);
            }
        }
    }

    /// What a render's result says (and, for a finished render, the bounce it leaves).
    fn realtime_result_text(&mut self, r: &Rendering, done: Result<Rendered, RealtimeError>) -> String {
        let issues = std::mem::take(&mut self.finish.realtime.issues);
        match done {
            Ok(d) => {
                let secs = r.sample_rate.seconds(r.range.len());
                let peak = transit_dsp::gain_to_db(d.peak);
                let path = r.path.to_string_lossy().into_owned();
                let mut bounce =
                    json!({"path": path, "seconds": secs, "peak_db": peak, "realtime": true, "stems": r.stems, "uncompensated": r.uncompensated});
                if !issues.is_empty() {
                    bounce["plugin_issues"] = json!(issues);
                }
                self.finish.layout.last_bounce = Some(bounce);
                let said: String = issues.iter().map(|entry| format!(" {entry}")).collect();
                let stems = if r.stems.is_empty() {
                    String::new()
                } else {
                    format!(" and {} stem{}", r.stems.len(), if r.stems.len() == 1 { "" } else { "s" })
                };
                let late = if r.uncompensated.is_empty() { String::new() } else { format!(" Uncompensated: {}.", r.uncompensated.join(", ")) };
                format!("Rendered in real time to {path}{stems} ({secs:.1} s, peak {peak:.1} dBFS).{late}{said}")
            }
            Err(RealtimeError::Sink(m)) if m == CANCELLED_REOPEN => m,
            Err(e) => e.to_string(),
        }
    }

    /// H3r with a Player: the render poll (E3a: the Stops it reports tracked or owed), a collected
    /// result fed through E3 (after the transition that collected it), then settlement (E5) once
    /// the job is retired and its Play and Stops are retired.
    fn step_render_phase(&mut self) {
        if !matches!(self.lifecycle.phase, TransportPhase::Rendering { .. }) {
            return;
        }
        self.lifecycle_admit(crate::host::lifecycle::Event::RenderPoll, None);
        if matches!(self.lifecycle.phase, TransportPhase::Rendering { .. }) {
            self.lifecycle_admit(crate::host::lifecycle::Event::RenderSettled, None);
        }
    }

    /// The Player port's poll (E3a): the Stops the render reports since its last report, and its
    /// result once collected (the live job then retires here, kept for the settled message). A
    /// live job the Player no longer has (another Player after a reopen) ends with today's reopen
    /// text.
    pub(crate) fn poll_render_report(&mut self) -> RenderStops {
        let live = matches!(self.lifecycle.phase, TransportPhase::Rendering { job: crate::host::lifecycle::RenderJob::Live });
        let RenderReport { stops, mut result, silenced } = self.render_poll_call();
        self.keep_render_issues(&silenced);
        #[cfg(test)]
        let fake = self.finish.realtime.fake.is_some();
        #[cfg(not(test))]
        let fake = false;
        if result.is_none() && live && !fake && !self.player.as_ref().is_some_and(transit_playback::Player::realtime_render_running) {
            result = Some(Err(RealtimeError::Sink(CANCELLED_REOPEN.into())));
        }
        if let Some(result) = result {
            let rendering = self.finish.realtime.running.take();
            self.finish.realtime.retire(rendering, None, Some(result));
            if matches!(self.dialog, Some(crate::Dialog::Bounce)) {
                self.dialog = None;
            }
        }
        stops
    }

    fn render_poll_call(&mut self) -> RenderReport {
        #[cfg(test)]
        if let (Some(f), Some(p)) = (self.finish.realtime.fake.as_mut(), self.player.as_ref()) {
            let mut stops = RenderStops::default();
            if f.ended {
                return RenderReport::default();
            }
            if (f.captured || f.result.is_some()) && !f.stopped {
                f.stopped = true;
                match p.stop() {
                    Ok(s) => stops.submitted.push(s),
                    Err(transit_playback::PlayerError::Faulted) => stops.faulted = true,
                    Err(_) => stops.owed = true,
                }
            }
            let result = f.result.take();
            f.ended = result.is_some();
            let silenced = if result.is_some() { std::mem::take(&mut f.silenced) } else { Vec::new() };
            return RenderReport { stops, result, silenced };
        }
        self.player.as_ref().map(transit_playback::Player::realtime_render_poll).unwrap_or_default()
    }

    /// The Player port's render cancel (E2, and the cancel that C11, C12, V1, V3, V4a and R13 make
    /// in Rendering): the Player stops, releases the synths' notes and removes the partial files
    /// before this returns; what it returned is kept with `reason` (a writer result already
    /// finished is fed through E3). Returns the render's Stops not reported before.
    pub(crate) fn cancel_render_report(&mut self, reason: CancelReason) -> RenderStops {
        let rendering = self.finish.realtime.running.take();
        let RenderReport { stops, result, silenced } = self.render_cancel_call();
        self.keep_render_issues(&silenced);
        self.finish.realtime.retire(rendering, Some(reason), result);
        stops
    }

    fn render_cancel_call(&mut self) -> RenderReport {
        #[cfg(test)]
        if let (Some(f), Some(p)) = (self.finish.realtime.fake.as_mut(), self.player.as_ref()) {
            if std::mem::replace(&mut f.ended, true) {
                return RenderReport::default();
            }
            f.cancelled += 1;
            let mut stops = RenderStops::default();
            match p.stop() {
                Ok(s) => stops.submitted.push(s),
                Err(transit_playback::PlayerError::Faulted) => stops.faulted = true,
                Err(_) => stops.owed = true,
            }
            let result = f.cancel_result.take();
            let silenced = if result.is_some() { std::mem::take(&mut f.silenced) } else { Vec::new() };
            return RenderReport { stops, result, silenced };
        }
        self.player.as_ref().map(transit_playback::Player::cancel_realtime_render).unwrap_or_default()
    }

    /// The Player port's disposal after a refused render Play (R2 in Rendering): the part files
    /// removed and the External Instruments released, without a Stop; the job retired empty.
    pub(crate) fn dispose_render(&mut self) {
        let rendering = self.finish.realtime.running.take();
        #[cfg(test)]
        let fake = self.finish.realtime.fake.is_some();
        #[cfg(not(test))]
        let fake = false;
        if !fake && let Some(p) = &self.player {
            let _ = p.dispose_realtime_render();
        }
        self.finish.realtime.retire(rendering, None, None);
        if matches!(self.dialog, Some(crate::Dialog::Bounce)) {
            self.dialog = None;
        }
    }

    /// The phase left Rendering (E5, or a retirement: R13, V3, V4b): the render's message, from
    /// its reason or its result (record section 11; tables A E5), kept for H3r
    /// ([`StudioApp::show_render_message`]) so the step's device-status writers (a reopen note)
    /// do not hide it. A reason's message is today's text for it; a returned successful result is
    /// never described as "Nothing was written": the reason's text without that sentence, then
    /// "The finished files were kept."; a returned failure's diagnostic follows the reason's text.
    /// A fault leaves the fault's message unless the cancel returned a result.
    pub(crate) fn render_left(&mut self) {
        self.finish.realtime.feedback = None;
        // A live job a retirement ended without a cancel of its own has no description left.
        let live = self.finish.realtime.running.take();
        if live.is_some() && matches!(self.dialog, Some(crate::Dialog::Bounce)) {
            self.dialog = None;
        }
        self.finish.realtime.retire(live, None, None);
        let Some(Retired { rendering, reason, result }) = self.finish.realtime.retired.take() else { return };
        let reason_text = |reason: CancelReason| match reason {
            CancelReason::Dialog => CANCELLED.to_string(),
            CancelReason::AllNotesOff => CANCELLED_PANIC.to_string(),
            CancelReason::Reopen => CANCELLED_REOPEN.to_string(),
            CancelReason::DeviceLost => RealtimeError::DeviceLost.to_string(),
            CancelReason::SessionReplaced => CANCELLED_SESSION.to_string(),
            CancelReason::Fault => String::new(),
        };
        let text = match (reason, result) {
            (Some(CancelReason::Fault) | None, Some(done)) => rendering.as_ref().map(|r| self.realtime_result_text(r, done)),
            (Some(CancelReason::Fault) | None, None) => None,
            (Some(reason), None) => Some(reason_text(reason)),
            (Some(reason), Some(Ok(_))) => {
                let text = reason_text(reason);
                Some(format!("{}{FILES_KEPT}", text.strip_suffix(NOTHING_WRITTEN).unwrap_or(&text)))
            }
            (Some(reason), Some(Err(e))) => {
                let (text, diagnostic) = (reason_text(reason), e.to_string());
                Some(if diagnostic == text { text } else { format!("{text} {diagnostic}") })
            }
        };
        self.finish.realtime.message = text;
    }

    /// H3r: the message of a render whose phase left Rendering since, shown after the step's
    /// device-status writers (record section 11: a reopen keeps today's text, which the render's
    /// poll gave after them).
    pub(crate) fn show_render_message(&mut self) {
        if let Some(text) = self.finish.realtime.message.take() {
            self.status.set(text);
        }
    }

    /// Cancel the test fake's render with no Player: the status says so (with a Player a cancel is
    /// the lifecycle's E2, [`StudioApp::cancel_render_report`]).
    pub(crate) fn cancel_realtime(&mut self) {
        if self.finish.realtime.running.take().is_none() {
            return;
        }
        #[cfg(test)]
        if let Some(f) = self.finish.realtime.fake.as_mut() {
            f.cancelled += 1;
        }
        self.status.set(CANCELLED);
    }
}

#[cfg(test)]
mod tests;
