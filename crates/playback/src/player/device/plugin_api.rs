//! Plug-ins on the Player: state capture, loading and stuck slots, the plug-in host and editors.
use super::*;

impl Player {
    pub fn idle(&self) -> Result<Vec<EditorEdit>, PlayerError> {
        self.service()?;
        let mut owner = self.owner()?;
        let edits = owner.idle_editors();
        self.shared.editors_open.store(owner.any_editor_open(), Ordering::Relaxed);
        Ok(edits)
    }
    /// Refuse a save until the exact caller snapshot has a confirmed active plan.
    pub fn capture_states(&self, expected: &Arc<Session>) -> Result<PluginStates, PlayerError> {
        let mut owner = self.owner()?;
        owner.capture_states_with_audio(expected, self.render_callback_runs())
    }
    /// Whether a render callback can still answer a callback-owned state read: the silent clock
    /// renders too, so only a terminal device fault (the stream failed or the endpoint is gone)
    /// ends it. A reset or stall also marks the device gone (the error handler sets it for both),
    /// and that is right, because the callback has stopped: the read is skipped and the stored
    /// state is kept until the stream is reopened.
    pub(super) fn render_callback_runs(&self) -> bool {
        !(self.fault.failed.load(Ordering::Acquire) || self.fault.gone.load(Ordering::Acquire))
    }
    /// Whether the exact document rendered. State jobs use [`Self::plays_instance_processed`] for
    /// processed parameter delivery, including after skipped blocks (#219).
    pub fn plays(&self, expected: &Arc<Session>) -> bool {
        self.owner().is_ok_and(|owner| owner.plays(expected))
    }
    /// Whether this instance's values are confirmed for the exact document. Inactive slots
    /// confirm stored values; failed slots return an error. Never waits for audio or a host.
    pub fn plays_instance_processed(&self, expected: &Arc<Session>, track: TrackId, slot: usize) -> Result<bool, transit_mix::ParameterDelivery> {
        self.owner().map_or(Ok(false), |owner| owner.plays_instance_processed(expected, track, slot))
    }
    /// Aggregate parameter readiness, retained for diagnostics.
    pub fn plays_processed(&self, expected: &Arc<Session>) -> bool {
        self.owner().is_ok_and(|owner| owner.plays_processed(expected))
    }
    /// Preserve confirmed live state before a device reopen, including after a
    /// fault. None requires an explicit document-only recovery notice to the user.
    pub fn capture_states_for_reopen(&self, expected: &Arc<Session>) -> Result<Option<PluginStates>, PlayerError> {
        let mut owner = self.owner()?;
        owner.capture_states_for_reopen_with_audio(expected, self.render_callback_runs())
    }
    /// The plug-ins the last [`Self::capture_states`] (or reopen capture) left out, issue #56:
    /// their thread was stuck, or held by a modal dialog past the save deadline, so their stored
    /// states were kept. Each capture replaces the list; this takes it.
    pub fn take_unrefreshed_states(&self) -> Vec<String> {
        self.owner().map(|mut owner| owner.take_unrefreshed_states()).unwrap_or_default()
    }
    /// How long one state capture waits, in all, for plug-ins held by a modal dialog (default
    /// 500 ms). A plug-in that is answering is waited for, however slowly.
    pub fn set_save_deadline(&self, deadline: std::time::Duration) {
        if let Ok(mut owner) = self.owner() {
            owner.set_save_deadline(deadline);
        }
    }
    /// Whether this slot's plug-in is still being made (the slot plays silence until it is in a
    /// plan). The UI shows "Loading…" for it.
    pub fn loading(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.loading(track, slot))
    }
    /// Whether any plug-in is still being made; the frame loop comes back soon while true.
    pub fn any_loading(&self) -> bool {
        self.owner().is_ok_and(|owner| owner.any_loading())
    }
    /// Whether this slot's plug-in did not load within the plug-in host's creation budget (ADR
    /// 0018): the slot is empty and the UI says the plug-in is not responding, with Retry.
    pub fn stuck(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.stuck(track, slot))
    }
    /// Whether any slot is stuck (see [`Player::stuck`]).
    pub fn any_stuck(&self) -> bool {
        self.owner().is_ok_and(|owner| owner.any_stuck())
    }
    /// What this slot shows while its plug-in is on its way: "Loading…", "Loading… (slow)" with
    /// the time so far, or "Not responding" (issue #82). `None`: nothing pending for it.
    pub fn slot_load(&self, track: TrackId, slot: usize) -> Option<crate::SlotLoad> {
        self.owner().ok().and_then(|owner| owner.slot_load(track, slot))
    }
    /// Whether this slot's live plug-in is unresponsive: its host thread is stuck past the
    /// watchdog budget or was given up on (#205, #213).
    pub fn slot_unresponsive(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.slot_unresponsive(track, slot))
    }
    /// Whether a render worker has held `track`'s strip past [`transit_mix::HELD_SECS`] (#213, K89).
    pub fn track_held(&self, track: TrackId) -> bool {
        self.owner().is_ok_and(|owner| owner.track_held(track))
    }
    /// The phase this slot's plug-in is in while it loads (issue #67).
    pub fn slot_phase(&self, track: TrackId, slot: usize) -> Option<transit_plugin_host::LoadPhase> {
        self.owner().ok().and_then(|owner| owner.slot_phase(track, slot))
    }
    /// The plug-ins taken into a plan since the last call, with their load times (issue #67).
    pub fn take_loaded(&self) -> Vec<crate::LoadedIn> {
        self.owner().map(|mut owner| owner.take_loaded()).unwrap_or_default()
    }
    /// How long this slot's editor open has been on its way (issue #67).
    pub fn editor_opening(&self, track: TrackId, slot: usize) -> Option<std::time::Duration> {
        self.owner().ok().and_then(|owner| owner.editor_opening(track, slot))
    }
    /// The editor opens that finished since the last call, with their times (issue #67).
    pub fn take_editor_opened(&self) -> Vec<crate::EditorOpened> {
        self.owner().map(|mut owner| owner.take_editor_opened()).unwrap_or_default()
    }
    /// The slots that are not responding: (track, slot, plug-in id).
    pub fn stuck_slots(&self) -> Vec<(TrackId, usize, String)> {
        self.owner().map(|owner| owner.stuck_slots()).unwrap_or_default()
    }
    /// Makes this not-responding slot's plug-in again, on a responsive host thread, with the state
    /// the session stores (issue #82). Not a document change. False when the slot is not stuck.
    pub fn retry_plugin(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|mut owner| owner.retry_plugin(track, slot))
    }
    /// [`Self::retry_plugin`] for every slot that is not responding; how many.
    pub fn retry_all_plugins(&self) -> usize {
        self.owner().map_or(0, |mut owner| owner.retry_all_plugins())
    }
    /// The loading display's budget ("Loading… (slow)" after it; the request stops waiting for
    /// the instance then), with the real plug-in hosts (the heavy-instrument fixture test).
    #[cfg(feature = "test-hooks")]
    pub fn set_slow_after(&self, slow_after: std::time::Duration) {
        if let Ok(mut owner) = self.owner() {
            owner.set_slow_after(slow_after);
        }
    }
    /// Test seams for the hosted-instance path (the UI tests of the slot text and Retry).
    #[cfg(feature = "test-hooks")]
    pub fn set_plugin_test_hooks(&self, hooks: crate::PluginTestHooks) {
        if let Ok(mut owner) = self.owner() {
            owner.set_plugin_test_hooks(hooks);
        }
    }
    /// The most frames one hosted plug-in `process` call carries on the open device, which hosted
    /// instances are prepared for; `None` before the device's buffer is known (the engine's 512
    /// then).
    pub fn hosted_block(&self) -> Option<usize> {
        self.owner().ok().and_then(|owner| owner.hosted_block())
    }
    /// How many plug-in host threads are not responding now (a plug-in call past its timeout
    /// that has not returned yet); 0 normally, and back to 0 when the call returns.
    pub fn plugin_host_wedged(&self) -> usize {
        self.owner().map_or(0, |owner| owner.plugin_host_wedged())
    }
    /// The calls the plug-in host threads that are not responding are stuck in, each naming its
    /// plug-in and the call (issue #205); empty normally.
    pub fn plugin_host_stuck(&self) -> Vec<transit_plugin_host::StuckCall> {
        self.owner().map_or_else(|_| Vec::new(), |owner| owner.plugin_host_stuck())
    }
    /// Gives up on the plug-in host threads that are stuck (issue #205): their plug-ins are
    /// quarantined until transit exits and keep the state the session stores, their windows are
    /// asked to hide, and new plug-ins load on a fresh thread. Never waits for a plug-in.
    pub fn give_up_on_plugin_host(&self) -> transit_plugin_host::GaveUp {
        self.owner().map_or_else(|_| transit_plugin_host::GaveUp::default(), |owner| owner.give_up_on_plugin_host())
    }
    /// The plug-in host threads given up on whose call returned: parked, with the plug-ins they
    /// keep quarantined until transit exits (the diagnostics report lists them).
    pub fn plugin_host_quarantined(&self) -> Vec<transit_plugin_host::Quarantined> {
        self.owner().map_or_else(|_| Vec::new(), |owner| owner.plugin_host_quarantined())
    }
    /// Editor windows that were accepted for opening and then failed: (track, slot, why), once.
    pub fn take_editor_errors(&self) -> Vec<(TrackId, usize, String)> {
        self.owner().map(|mut owner| owner.take_editor_errors()).unwrap_or_default()
    }
    pub fn has_editor(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.has_editor(track, slot))
    }
    /// Whether the loaded editor/controller offers a GUI window. Controller servicing
    /// remains available through `has_editor` for plug-ins without a GUI.
    pub fn has_gui(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.has_gui(track, slot))
    }
    /// Whether the live plug-in in this insert slot has a sidechain input (the device card's key
    /// control is offered for it).
    pub fn has_key_input(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.has_key_input(track, slot))
    }
    /// The outputs the live plug-in in this slot declares beyond its main one (ADR 0068): the
    /// engine's table is filled from here (`Engine::set_plugin_outputs`).
    pub fn plugin_outputs(&self, track: TrackId, slot: usize) -> Vec<transit_dsp::OutputDesc> {
        self.owner().map_or_else(|_| Vec::new(), |owner| owner.plugin_outputs(track, slot))
    }
    /// Whether an instance that declares outputs came or went since the last call (ADR 0068).
    pub fn take_plugin_outputs_changed(&self) -> bool {
        self.owner().is_ok_and(|mut owner| owner.take_plugin_outputs_changed())
    }
    pub fn open_editor(&self, track: TrackId, slot: usize) -> Result<(), String> {
        self.owner().map_err(|e| e.to_string())?.open_editor(track, slot)?;
        self.shared.editors_open.store(true, Ordering::Relaxed);
        Ok(())
    }
    pub fn close_editor(&self, track: TrackId, slot: usize) -> Result<(), PlayerError> {
        self.owner()?.close_editor(track, slot);
        Ok(())
    }
    pub fn close_editors(&self) -> Result<(), PlayerError> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(drain::TestRefusal::CloseEditors)?;
        self.owner()?.close_editors();
        self.shared.editors_open.store(false, Ordering::Relaxed);
        Ok(())
    }
    pub fn editor_open(&self, track: TrackId, slot: usize) -> bool {
        self.owner().is_ok_and(|owner| owner.editor_open(track, slot))
    }
    /// Issue #173 (ADR 0030): plug-in editor windows follow the main window. Posted to the plug-in
    /// host threads and never waited for; returns how many threads it was posted to.
    pub fn editor_windows(&self, request: transit_dsp::EditorWindowRequest) -> usize {
        self.owner().map_or(0, |owner| owner.editor_windows(request))
    }
    /// Brings this slot's open editor window to the front without taking the focus (fire and forget).
    pub fn raise_editor(&self, track: TrackId, slot: usize) {
        if let Ok(mut owner) = self.owner() {
            owner.raise_editor(track, slot);
        }
    }
    /// The state of this slot's editor window, as its plug-in host thread last reported it.
    pub fn editor_window(&self, track: TrackId, slot: usize) -> Option<transit_dsp::EditorWindowState> {
        self.owner().ok().and_then(|owner| owner.editor_window(track, slot))
    }
    pub fn any_editor_open(&self) -> bool {
        self.shared.editors_open.load(Ordering::Relaxed)
    }
    /// What the header strip of this slot's editor window shows (issue #68).
    pub fn set_editor_header(&self, track: TrackId, slot: usize, header: &transit_dsp::EditorHeader) -> Result<(), PlayerError> {
        self.owner()?.set_editor_header(track, slot, header);
        Ok(())
    }
    /// What the user did in the editor windows' header strips: (track, slot, action).
    pub fn take_header_actions(&self) -> Vec<(TrackId, usize, transit_dsp::HeaderAction)> {
        self.owner().map(|mut owner| owner.take_header_actions()).unwrap_or_default()
    }
    /// The identity of the live instance in this slot (`None`: none). A job started for one
    /// instance must not land on another that took the slot meanwhile (issue #68).
    pub fn instance(&self, track: TrackId, slot: usize) -> Option<transit_mix::SlotGen> {
        self.owner().ok().and_then(|owner| owner.instance(track, slot))
    }
    /// The live plug-in's own name in this slot (`None`: no live instance).
    pub fn live_name(&self, track: TrackId, slot: usize) -> Option<&'static str> {
        self.owner().ok().and_then(|owner| owner.live_name(track, slot))
    }
    /// `Err(reason)` while this slot's editor cannot be driven (its plug-in is not responding).
    pub fn editor_available(&self, track: TrackId, slot: usize) -> Result<(), String> {
        self.owner().map_err(|e| e.to_string())?.editor_available(track, slot)
    }
    /// Starts reading this slot's live state (a preset save, a copy); poll it once per frame.
    pub fn begin_save_state(&self, track: TrackId, slot: usize) -> Result<transit_dsp::StateJob<Option<Vec<u8>>>, String> {
        self.owner().map_err(|e| e.to_string())?.begin_save_state(track, slot)
    }
    /// Starts loading a state into this slot's live instance (a preset); poll it once per frame.
    pub fn begin_load_state(
        &self,
        track: TrackId,
        slot: usize,
        data: Vec<u8>,
    ) -> Result<transit_dsp::StateJob<Option<transit_dsp::LoadedValues>>, String> {
        self.owner().map_err(|e| e.to_string())?.begin_load_state(track, slot, data)
    }
    /// Starts reading plug-in `id`'s default state (a fresh instance on the plug-in host thread).
    pub fn begin_default_state(&self, id: &str, ch: usize) -> Result<transit_dsp::StateJob<Option<Vec<u8>>>, String> {
        Ok(self.owner().map_err(|e| e.to_string())?.begin_default_state(id, ch))
    }
    pub fn editor_set_param(&self, track: TrackId, slot: usize, id: &str, value: f32) -> Result<(), PlayerError> {
        self.owner()?.editor_set_param(track, slot, id, value);
        Ok(())
    }
}
