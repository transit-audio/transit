//! The window-free adapter (ADR 0062 section 2, slice S2b; test only): an app on the device-free
//! Player, stepped one audio block and one host step at a time on a stepped clock, with no window
//! and no wall clock.
#![allow(clippy::expect_used)]

use crate::{Services, StudioApp};
use std::time::Duration;

/// What the interface's guards read as a recording under way, set by a guard test (ADR 0062
/// section 8, the tests-that-change row for the interface test files that set the flag). Today
/// this is the engine's recording flag; slice S2d's activation sets the phase through the
/// lifecycle here instead, so the call sites stay.
pub(crate) fn set_guard_recording(app: &mut StudioApp, on: bool) {
    app.engine.transport.recording = on;
}

/// What the interface's guards read as the transport running, set by a guard test (the same
/// tests-that-change row: the real-time render's guard test). Today this is the engine's playing
/// flag; slice S2d's activation sets the phase through the lifecycle here instead.
pub(crate) fn set_guard_playing(app: &mut StudioApp, on: bool) {
    app.engine.transport.playing = on;
}

/// A Play request outstanding, set by a guard test (the tests-that-change row for the pending Play
/// set directly). Today this fills the legacy Play request slot; slice S2d's activation tracks a
/// start in the lifecycle's ledger here instead.
pub(crate) fn set_play_pending(app: &mut StudioApp, on: bool) {
    app.player_requests.play = on.then(transit_playback::action_lane::Sequence::default);
}

/// "Nothing records" for a test: no pass under way and no take still to place (ADR 0062, the
/// tests-that-change row for the `recording_active()` test call sites). A test that asks whether
/// a pass is under way reads `record_engaged()`, and one that asks whether a take is still to
/// place reads `finalizing()`.
pub(crate) fn nothing_records(app: &StudioApp) -> bool {
    !app.record_engaged() && !app.finalizing()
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
