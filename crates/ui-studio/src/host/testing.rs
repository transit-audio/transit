//! The window-free adapter (ADR 0062 section 2, slice S2b; test only): an app on the device-free
//! Player, stepped one audio block and one host step at a time on a stepped clock, with no window
//! and no wall clock.
#![allow(clippy::expect_used)]

use crate::{Services, StudioApp};
use std::time::Duration;

/// A test latch for a phase set directly.
fn test_latch() -> transit_playback::record::start::Point {
    use transit_playback::timeline_map::Position;
    transit_playback::record::start::Point { host_ns: 0, output_frame: 0, position: Position { sample: 0, fraction: 0, denominator: 1 } }
}

/// What the interface's guards read as a recording under way, set by a guard test (ADR 0062
/// section 8, the tests-that-change row for the interface test files that set the flag): the
/// Recording phase through the lifecycle with a Player (the simulated transport without one: its
/// recording flag), the capabilities published.
pub(crate) fn set_guard_recording(app: &mut StudioApp, on: bool) {
    use crate::host::lifecycle::TransportPhase;
    if app.player.is_some() {
        app.lifecycle.phase = if on { TransportPhase::Recording { latch: test_latch(), count_in: None } } else { TransportPhase::Stopped };
    }
    app.engine.transport.recording = on;
    app.publish_transport();
}

/// What the interface's guards read as the transport running, set by a guard test (the same
/// tests-that-change row: the real-time render's guard test): the Playing phase through the
/// lifecycle with a Player, and the observed playing flag.
pub(crate) fn set_guard_playing(app: &mut StudioApp, on: bool) {
    use crate::host::lifecycle::TransportPhase;
    if app.player.is_some() {
        app.lifecycle.phase = if on { TransportPhase::Playing } else { TransportPhase::Stopped };
    }
    app.engine.transport.playing = on;
    app.publish_transport();
}

/// A live real-time render, set by a guard test (slice S2e: the render with a Player is the
/// Rendering phase, with its live job), the capabilities published.
pub(crate) fn set_rendering(app: &mut StudioApp) {
    use crate::host::lifecycle::{RenderJob, TransportPhase};
    if app.player.is_some() {
        app.lifecycle.phase = TransportPhase::Rendering { job: RenderJob::Live };
    }
    app.publish_transport();
}

/// A Play request outstanding, set by a guard test (the tests-that-change row for the pending Play
/// set directly): a start tracked in the lifecycle's ledger, StartPending.
pub(crate) fn set_play_pending(app: &mut StudioApp, on: bool) {
    use crate::host::lifecycle::TransportPhase;
    if on {
        app.lifecycle.requests.start(transit_playback::action_lane::Sequence::default());
        app.lifecycle.phase = TransportPhase::StartPending;
    } else {
        app.lifecycle.requests.retire_all();
        app.lifecycle.phase = TransportPhase::Stopped;
    }
    app.publish_transport();
}

/// The take-safe locate's pending Resume target (StopPending Resume), if any: what the
/// `take_locate` slot held before S2d.
pub(crate) fn resume_target(app: &StudioApp) -> Option<transit_time::Samples> {
    match app.lifecycle.phase {
        crate::host::lifecycle::TransportPhase::StopPending { then: crate::host::lifecycle::AfterStop::Resume(at) } => Some(at),
        // The simulated transport's fixture take-safe locate (no Player).
        _ if app.player.is_none() => app.midi_transport.sim_resume,
        _ => None,
    }
}

/// Resume's deferred commands, in order.
pub(crate) fn deferred(app: &StudioApp) -> Vec<transit_engine::TransportRequest> {
    app.lifecycle.deferred.commands().cloned().collect()
}

/// A Locate is tracked.
pub(crate) fn locate_tracked(app: &StudioApp) -> bool {
    app.lifecycle.requests.tracked().locates > 0
}

/// A Record or a record-off is tracked (what the recording slot held before S2d).
pub(crate) fn record_tracked(app: &StudioApp) -> bool {
    let t = app.lifecycle.requests.tracked();
    t.record || t.record_off
}

/// A Play-family start is tracked.
pub(crate) fn play_tracked(app: &StudioApp) -> bool {
    app.lifecycle.requests.tracked().starts > 0
}

/// A Stop is tracked (the phase may stay StopPending after it retired: a Resume waits for H2).
pub(crate) fn stop_tracked(app: &StudioApp) -> bool {
    app.lifecycle.requests.tracked().stops > 0
}

/// The take-safe locate's restart is due: StopPending Resume with its Stops and record-off
/// retired, none owed, and the Resume check scheduled for the next H4.
pub(crate) fn resume_due(app: &StudioApp) -> bool {
    let t = app.lifecycle.requests.tracked();
    resume_target(app).is_some() && t.stops == 0 && !t.record_off && app.lifecycle.requests.owed_since().is_none() && app.admission.resume_check
}

/// Nothing is tracked and no Stop is owed.
pub(crate) fn requests_idle(app: &StudioApp) -> bool {
    app.lifecycle.requests.idle()
}

/// Defensive coverage, set directly (not a real interleaving): StopPending Resume at `at` with
/// nothing tracked, as a take-safe locate whose Stop and record-off both retired leaves it; `None`
/// returns to Stopped.
pub(crate) fn set_resume(app: &mut StudioApp, at: Option<transit_time::Samples>) {
    use crate::host::lifecycle::{AfterStop, TransportPhase};
    app.lifecycle.phase = match at {
        Some(at) => TransportPhase::StopPending { then: AfterStop::Resume(at) },
        None => TransportPhase::Stopped,
    };
    app.publish_transport();
}

/// "Nothing records" for a test: no pass under way and no take still to place (ADR 0062, the
/// tests-that-change row for the `recording_active()` test call sites). A test that asks whether
/// a pass is under way reads `record_engaged()`, and one that asks whether a take is still to
/// place reads `finalizing()`.
pub(crate) fn nothing_records(app: &StudioApp) -> bool {
    !app.record_engaged() && !app.finalizing()
}

/// The stall watchdogs' clock in a rig (`StudioApp::test_watch`): the host reads the output and
/// input stall watchdogs at this time instead of a real instant, and the rig steps it by one
/// driver block per rig frame ([`step_watch`]), so a stall is a number of rig frames and never a
/// loaded machine. The origin is one real instant; no outcome depends on it.
pub(crate) struct WatchClock {
    origin: std::time::Instant,
    elapsed: std::cell::Cell<Duration>,
    /// While true, rig frames leave the clock where it is ([`Self::stand`]).
    stands: std::cell::Cell<bool>,
}

impl Default for WatchClock {
    fn default() -> Self {
        Self { origin: std::time::Instant::now(), elapsed: std::cell::Cell::new(Duration::ZERO), stands: std::cell::Cell::new(false) }
    }
}

impl WatchClock {
    pub(crate) fn now(&self) -> std::time::Instant {
        self.origin + self.elapsed.get()
    }

    pub(crate) fn advance(&self, by: Duration) {
        self.elapsed.set(self.elapsed.get() + by);
    }

    /// Whether rig frames leave the clock where it is: frames that only wait for a thread stand for
    /// no driver block, so the device is not silent in them, however many there are (#954).
    pub(crate) fn stand(&self, stands: bool) {
        self.stands.set(stands);
    }
}

/// One rig driver block (256 frames at 48 kHz) on the watchdogs' clock.
pub(crate) const RIG_BLOCK: Duration = Duration::from_nanos(5_333_333);

/// A rig frame on the watchdogs' clock, when the rig installed one that does not stand.
pub(crate) fn step_watch(app: &StudioApp) {
    if let Some(clock) = app.test_watch.as_ref().filter(|clock| !clock.stands.get()) {
        clock.advance(RIG_BLOCK);
    }
}

/// A host step's frame interval on the stepped clock.
pub(crate) const FRAME: Duration = Duration::from_nanos(16_666_667);

/// An app on the device-free Player (no audio device, no window), with its stepped clock.
pub(crate) struct DeviceFree {
    pub(crate) app: StudioApp,
    frames: u32,
}

/// A new app on the device-free Player over the default session. Nothing is written outside the
/// test (no autosave folder is set).
pub(crate) fn device_free_app() -> DeviceFree {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).expect("the device-free Player");
    DeviceFree { app: StudioApp::new(engine, Some(player), Services::default()), frames: 0 }
}

impl DeviceFree {
    /// The stepped clock's time after `frames` host steps.
    pub(crate) fn now(frames: u32) -> Duration {
        FRAME * frames
    }

    /// Host steps taken so far.
    pub(crate) fn frames(&self) -> u32 {
        self.frames
    }

    /// One audio block on the device-free Player, then one host step.
    pub(crate) fn step(&mut self) {
        if let Some(player) = &self.app.player {
            player.step_device_free();
        }
        self.frames += 1;
        let now = Self::now(self.frames);
        self.app.step_host(now.as_secs_f64(), FRAME.as_secs_f64(), now);
    }
}
