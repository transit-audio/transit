//! Cycle and recording while following an external clock (#946). While transit follows a clock
//! (Transport and Clock) the laps of a cycle are not told apart in a recording: how far a pass has
//! run is the followed playhead, which goes back to the cycle start at every wrap, so material of
//! a later lap would land where an earlier lap was played. Until laps are placed correctly,
//! transit refuses instead of misplacing, in both orders:
//!
//! - Record with Cycle on is refused before anything is prepared ([`RECORD_REFUSED`]), and a
//!   Record that is not refused first gives the callback the cycle as it now is, so one switched
//!   off in the same host step does not wrap the next block;
//! - while a record operation is engaged, Cycle cannot be switched on ([`CYCLE_REFUSED`]): the
//!   switch stays off, so the cycle handed to the audio callback on every host step
//!   (`StudioApp::push_clock_follow`) stays empty and playback never wraps under the recording.
//!   A region given with the switch (the loop strip's new region) is still set ([`region_alone`]):
//!   setting a region is its own operation and plays no part with Cycle off.
//!
//! The Cycle switch is `edit.loop_playback`, what the transport's Cycle button shows; both
//! refusals read it, so the button never shows on while playback ignores it. Following is
//! [`StudioApp::following_clock`] with a Player (nothing follows without one).

use crate::StudioApp;
use serde_json::Value;

/// Record's refusal while following with Cycle on (status line and log).
pub(crate) const RECORD_REFUSED: &str = "Cannot record: Cycle is on while following an external clock. Switch Cycle off, then press Record.";

/// Cycle's refusal while a record operation is engaged and transit follows (status line and log).
pub(crate) const CYCLE_REFUSED: &str = "Cannot switch Cycle on: Record is on while following an external clock. Press Stop, then switch Cycle on.";

/// What is left of a `transport.loop` whose switch is refused: its region, when it gives one, as
/// the same command without the switch.
pub(crate) fn region_alone(id: &str, params: &Value) -> Option<Value> {
    let gives = |key: &str| params.get(key).is_some_and(|v| !v.is_null());
    if id != "transport.loop" || !gives("start") || !gives("end") {
        return None;
    }
    let mut region = params.clone();
    region.as_object_mut()?.remove("enabled");
    Some(region)
}

impl StudioApp {
    /// Transit follows an external clock on a Player: the callback plays on the master's clock.
    fn follows_on_player(&self) -> bool {
        self.player.is_some() && self.following_clock()
    }

    /// A Record that would start a pass: refused while following with the Cycle switch on, with
    /// its text (logged here; the admission puts it on the status line). Otherwise, while
    /// following, the callback is given the cycle as it now is before the Record is submitted:
    /// it gets the cycle once per host step, so one switched off in this step would still wrap
    /// the next block under the pass.
    pub(crate) fn follow_cycle_record_refusal(&self) -> Option<String> {
        if !self.follows_on_player() {
            return None;
        }
        if self.engine.session().edit.loop_playback {
            log::warn!("recording: {RECORD_REFUSED}");
            return Some(RECORD_REFUSED.into());
        }
        if let Some(player) = &self.player {
            player.set_follow_cycle(self.wanted_loop());
        }
        None
    }

    /// Command `id` with `params` would switch Cycle on while a record operation is engaged
    /// (pending, counting in, waiting for the master's Start, recording, ending or resuming) and
    /// transit follows: its refusal. Every way to switch Cycle on runs one of these two commands
    /// (the button, the key, the menu, a mapped controller, the loop strip's gestures, a script).
    pub(crate) fn follow_cycle_switch_refusal(&self, id: &str, params: &Value) -> Option<&'static str> {
        let on = self.engine.session().edit.loop_playback;
        let switches_on = match id {
            "options.loop_playback" => !on && params.get("value").and_then(Value::as_bool).unwrap_or(true),
            "transport.loop" => !on && params.get("enabled").and_then(Value::as_bool) == Some(true),
            _ => false,
        };
        (switches_on && self.follows_on_player() && self.record_engaged()).then_some(CYCLE_REFUSED)
    }
}
