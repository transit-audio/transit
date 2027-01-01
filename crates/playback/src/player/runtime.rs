//! Main-side Player owner. The callback receives only the audio endpoints;
//! this owner retains requested snapshots, handles and every reclamation endpoint.
use super::*;
use crate::{EditorEdit, PluginStates};
use action_lane::{NoteKind, Sequence};
use transit_model::TrackId;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ServiceReport {
    pub plugin_pending: usize,
    pub plugin_failed: usize,
    pub plugin_other_thread: usize,
    pub preparing: bool,
    pub source_revocations_pending: usize,
    pub sources_faulted: bool,
    pub latency_refresh: Option<SessionRequestId>,
    pub refresh_error: Option<PlayerError>,
}

/// Creating-thread owner (not Send/Sync through Control). Keep this alive, with a
/// strong holder anchoring its audio endpoints, until processing is quiescent.
/// Then pass the endpoint bundle to `retire` here. Dropping an audio endpoint on its
/// worker instead would destroy its plug-ins on that worker.
pub struct RuntimeControl<T: Copy, R: Copy> {
    control: Control<T, R>,
    handles: Handles,
    sources: sources::Control,
    requested: Arc<Session>,
    input: Option<Arc<InputRing>>,
    request: SessionRequestId,
    state: RequestState,
    /// Last capacity need for which this document lineage requested a refresh.
    /// A new document/input request resets it; an internal refresh does not.
    attempted_latency: u32,
    attempted_raw: Option<(PlanGeneration, u64)>,
    /// Active plan in the current requested document/input lineage. An internal
    /// refresh failure retains it; a user request clears it before any refresh.
    confirmed: Option<PlanGeneration>,
    low_latency_limit: Option<f64>,
    full_chain: bool,
}

/// The callback-side resources form one ownership unit. Anchor this bundle on
/// main while workers borrow it, and return it intact after device quiescence.
pub struct AudioPorts<T: Copy, R: Copy> {
    pub(crate) plans: plan_bridge::Audio,
    pub(crate) actions: action_lane::Audio<T, R>,
    pub(crate) sources: sources::Audio,
}

pub struct Retirement<T: Copy, R: Copy> {
    pub notices: Vec<Notice<T, R>>,
    pub sources: Vec<sources::Receipt>,
}

impl<T: Copy, R: Copy> RuntimeControl<T, R> {
    /// Admit the initial snapshot without running a factory. Call `service` on main
    /// before starting audio; failed device opens can return the untouched endpoints.
    pub fn new(
        session: Arc<Session>,
        input: Option<Arc<InputRing>>,
        target: RenderTarget,
        limits: PlanLimits,
    ) -> Result<(Self, AudioPorts<T, R>), PlayerError> {
        if session.sample_rate.hz() != target.sample_rate {
            return Err(PlayerError::NeedsReopen { current_rate: target.sample_rate, requested_rate: session.sample_rate.hz() });
        }
        let (mut control, plans, audio) = endpoints(target, limits);
        let (sources, ingress) = sources::pair(&control.sessions.bridge).map_err(PlayerError::Source)?;
        let request = control.request(Arc::clone(&session), input.clone())?;
        Ok((
            Self {
                control,
                handles: Handles::default(),
                sources,
                requested: session,
                input,
                request,
                state: RequestState::Preparing,
                attempted_latency: 0,
                attempted_raw: None,
                confirmed: None,
                low_latency_limit: None,
                full_chain: false,
            },
            AudioPorts { plans, actions: audio, sources: ingress },
        ))
    }

    pub fn set_low_latency(&mut self, limit_ms: Option<f64>) {
        self.low_latency_limit = limit_ms;
        self.control.sessions.bridge.set_low_latency(if self.full_chain { None } else { limit_ms });
    }
    /// The device's hosted block (`player::hosted_block`), once its buffer is known: hosted
    /// instances made from now on are prepared for it and no render is longer.
    pub fn set_hosted_block(&mut self, frames: usize) {
        self.control.sessions.bridge.set_hosted_block(frames);
    }
    /// The device opened with `buffer` frames per callback at `device_rate`: its hosted block
    /// (`player::hosted_block::bound` for this runtime's target) is set and returned.
    pub fn follow_device(&mut self, buffer: u32, device_rate: u32) -> usize {
        let frames = super::hosted_block::for_target(&self.control.sessions.target, buffer, device_rate);
        self.set_hosted_block(frames);
        frames
    }
    /// [`Self::set_hosted_block`]'s figure, `None` before it is set.
    pub fn hosted_block(&self) -> Option<usize> {
        self.control.sessions.bridge.hosted_block()
    }
    pub fn full_chain(&mut self, full: bool) -> Result<SessionRequestId, PlayerError> {
        let request = self.update_session(Arc::clone(&self.requested));
        // A refused start must not suppress the machine preference. On exit, restore it
        // even if admission is temporarily full; the next request uses the live chain.
        if full && request.is_err() {
            return request;
        }
        self.full_chain = full;
        self.control.sessions.bridge.set_low_latency(if full { None } else { self.low_latency_limit });
        request
    }
    pub fn set_monitor_armed(&mut self, on: bool) {
        self.control.sessions.bridge.set_monitor_armed(on);
    }
    pub fn monitor_armed(&self) -> bool {
        self.control.sessions.bridge.monitor_armed()
    }
    pub fn low_latency_limit(&self) -> Option<f64> {
        self.low_latency_limit
    }
    pub fn path_latency_status(&self) -> Option<plan_bridge::StatusReport> {
        self.control.sessions.bridge.status()
    }
    pub fn low_latency_bypasses(&self) -> std::collections::BTreeSet<u64> {
        self.control.sessions.bridge.low_latency_bypasses()
    }
    pub fn own_latency(&self, session: &transit_model::Session, track: transit_model::TrackId) -> usize {
        self.control.sessions.bridge.own_latency(session, track)
    }
    pub fn hardware_send_delay(&self, session: &transit_model::Session, track: transit_model::TrackId, slot: usize) -> Option<usize> {
        self.control.sessions.bridge.hardware_send_delay(session, track, slot)
    }
    pub fn planned_heard_delay(&self, session: &transit_model::Session) -> usize {
        self.control.sessions.bridge.planned_heard_delay(session)
    }

    pub fn update_session(&mut self, session: Arc<Session>) -> Result<SessionRequestId, PlayerError> {
        self.request_session(session, false)
    }

    /// Restore a new document on this device, retaining restore intent through coalescing.
    pub fn replace_session(&mut self, session: Arc<Session>) -> Result<SessionRequestId, PlayerError> {
        self.request_session(session, true)
    }

    fn request_session(&mut self, session: Arc<Session>, replace: bool) -> Result<SessionRequestId, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        let request = if replace {
            self.control.replace_session(Arc::clone(&session), self.input.clone())?
        } else {
            self.control.request(Arc::clone(&session), self.input.clone())?
        };
        self.requested = session;
        self.request = request;
        self.state = RequestState::Preparing;
        self.attempted_latency = 0;
        self.confirmed = None;
        Ok(request)
    }

    /// The path table for the next plan requested: the first one, or the one without a closed input.
    pub(super) fn use_io(&mut self, io: Arc<transit_model::IoMap>) {
        self.control.sessions.set_io(io);
    }

    /// Adopt a new path table: a plan for the same document is prepared with it and published
    /// like any other, so the device stays open.
    pub fn set_io(&mut self, io: Arc<transit_model::IoMap>) -> Result<SessionRequestId, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.control.sessions.set_io(io);
        let request = self.control.request(Arc::clone(&self.requested), self.input.clone())?;
        self.request = request;
        self.state = RequestState::Preparing;
        self.attempted_latency = 0;
        self.confirmed = None;
        Ok(request)
    }

    /// The External Instrument tracks whose MIDI port is missing (ADR 0020 decision 6): a plan for the
    /// same document is prepared that plays them silent with no latency, and published like any other.
    pub fn set_external_unavailable(&mut self, tracks: Arc<[transit_model::TrackId]>) -> Result<SessionRequestId, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.control.sessions.set_external_unavailable(tracks);
        let request = self.control.request(Arc::clone(&self.requested), self.input.clone())?;
        self.request = request;
        self.state = RequestState::Preparing;
        self.attempted_latency = 0;
        self.confirmed = None;
        Ok(request)
    }

    pub fn set_input(&mut self, input: Option<Arc<InputRing>>) -> Result<SessionRequestId, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        let request = self.control.request(Arc::clone(&self.requested), input.clone())?;
        self.input = input;
        self.request = request;
        self.state = RequestState::Preparing;
        self.attempted_latency = 0;
        self.confirmed = None;
        Ok(request)
    }

    /// The live input closed: no plan compiled from now on reads it. The input is already gone, so
    /// this cannot be refused, and nobody asked for another document, so a request still waiting to
    /// be compiled stays (a Play may wait for it) and only loses the input. With none waiting the
    /// same document is requested again; without a request credit the next [`Self::service`] asks.
    pub fn clear_input(&mut self) {
        self.input = None;
        if self.faulted() {
            return;
        }
        if self.control.sessions.clear_waiting_input() {
            self.attempted_latency = 0;
            self.confirmed = None;
        } else if self.set_input(None).is_err() {
            self.handles.keep_republish();
        }
    }

    /// G7 lifecycle callbacks and all factories/reclamation run on the creating
    /// thread. At most one plan is prepared per call. A G8 latency rise admits a
    /// bounded refresh for the next call; it never invokes a second compiler pass.
    pub fn service(&mut self) -> ServiceReport {
        self.service_with(|| {
            let clap = transit_clap_host::service_requests();
            let vst3 = transit_vst3_host::service_requests();
            (clap.pending.saturating_add(vst3.pending), clap.failed.saturating_add(vst3.failed), clap.other_thread.saturating_add(vst3.other_thread))
        })
    }

    fn service_with(&mut self, host_requests: impl FnOnce() -> (usize, usize, usize)) -> ServiceReport {
        // A terminal failure may already have been observed on control. Publish
        // it before any host/handle servicing can wait on external plug-in code.
        if self.faulted() {
            self.fault();
        }
        let (pending, failed, other_thread) = host_requests();
        self.handles.service(&mut self.control);
        let mut report = self.after_service();
        self.republish(&mut report);
        report.plugin_pending = pending;
        report.plugin_failed = failed;
        report.plugin_other_thread = other_thread;
        report
    }

    fn after_service(&mut self) -> ServiceReport {
        // Preparation can catch a factory panic and fault SessionControl locally.
        // Every endpoint must learn that terminal state, including source ingress
        // and an audio endpoint with an older active plan and queued actions.
        if self.faulted() {
            self.fault();
        }
        let observed = self.control.sessions.state(self.request);
        if observed != RequestState::Unknown {
            self.state = observed;
        }
        let mut report =
            ServiceReport { source_revocations_pending: self.sources.pending(), sources_faulted: self.sources.faulted(), ..ServiceReport::default() };
        if let RequestState::Finished(SessionOutcome::Applied { generation }) = self.state {
            self.confirmed = Some(generation);
        }
        // A failed internal refresh may be retried for a genuinely NEW capacity
        // need. A user edit/input change has already cleared this lineage marker.
        if !self.faulted()
            && !matches!(self.state, RequestState::Preparing | RequestState::Published(_))
            && let Some(generation) = self.confirmed
            && let Some(status) = self.control.sessions.bridge.status()
            && status.generation == generation
        {
            if status.status.capacity_exceeded == 0 {
                self.attempted_latency = 0;
            }
            let raw = (generation, status.status.raw_latency_revision);
            if (status.status.capacity_exceeded > 0 && status.status.required_latency > self.attempted_latency)
                || (status.status.raw_latency_revision > 0 && self.attempted_raw != Some(raw))
            {
                match self.control.request(Arc::clone(&self.requested), self.input.clone()) {
                    Ok(request) => {
                        self.request = request;
                        self.state = RequestState::Preparing;
                        self.attempted_latency = status.status.required_latency;
                        self.attempted_raw = Some(raw);
                        report.latency_refresh = Some(request);
                    }
                    Err(error) => report.refresh_error = Some(error),
                }
            }
        }
        report.preparing = matches!(self.state, RequestState::Preparing | RequestState::Published(_));
        report
    }

    /// Issue #56: an instance the compile did not predict was made on the plug-in host thread
    /// after its plan was published with the slot vacant. The same document is requested again
    /// (as a latency refresh is: the lineage is kept), and that compile takes the instance.
    fn republish(&mut self, report: &mut ServiceReport) {
        if !self.handles.take_republish() || self.faulted() {
            return;
        }
        if matches!(self.state, RequestState::Preparing | RequestState::Published(_)) {
            // A request is on its way; ask again once it is done.
            self.handles.keep_republish();
            return;
        }
        match self.control.request(Arc::clone(&self.requested), self.input.clone()) {
            Ok(request) => {
                self.request = request;
                self.state = RequestState::Preparing;
                report.preparing = true;
            }
            Err(error) => {
                self.handles.keep_republish();
                report.refresh_error = Some(error);
            }
        }
    }

    pub fn requested_state(&self) -> (SessionRequestId, RequestState) {
        (self.request, self.state)
    }
    pub fn requested_session(&self) -> &Arc<Session> {
        &self.requested
    }
    /// Each plan issued from now on writes its tempo map into `book` before it is published
    /// (ADR 0043 section 5).
    pub(super) fn set_map_book(&mut self, book: Arc<plan_bridge::MapBook>) {
        self.control.sessions.bridge.set_map_book(book);
    }
    pub(super) fn failure_signal(&self) -> plan_bridge::RuntimeIdentity {
        self.control.sessions.bridge.runtime_identity()
    }
    /// The live engine's render-worker stream faults (`None`: no workers; ADR 0029).
    pub fn strip_faults(&self) -> Option<transit_mix::StripFaults> {
        self.control.sessions.bridge.strip_faults()
    }
    /// See [`crate::plan_bridge::Control::take_write_stamps`].
    pub fn take_write_stamps(&self, out: &mut Vec<transit_mix::WriteStamp>) {
        self.control.sessions.bridge.take_write_stamps(out);
    }
    /// See [`crate::plan_bridge::Control::write_stamps_dropped`].
    pub fn write_stamps_dropped(&self) -> u64 {
        self.control.sessions.bridge.write_stamps_dropped()
    }
    /// See [`crate::plan_bridge::Control::write_stamps_omissions`].
    pub fn write_stamps_omissions(&self) -> transit_mix::WriteOmissions {
        self.control.sessions.bridge.write_stamps_omissions()
    }
    /// See [`crate::plan_bridge::Control::request_render_measurement`].
    pub fn request_render_measurement(&self, identity: u64) -> bool {
        self.control.sessions.bridge.request_render_measurement(identity)
    }
    /// See [`crate::plan_bridge::Control::read_render_measurement`].
    pub fn read_render_measurement(&self) -> Option<transit_rt::worker_set::queue::Measurement> {
        self.control.sessions.bridge.read_render_measurement()
    }
    pub fn faulted(&self) -> bool {
        self.control.sessions.faulted() || self.sources.faulted()
    }
    /// A device/control failure closes all admission immediately. A running
    /// callback will silence and return work; a stopped device is reclaimed after
    /// quiescence through `retire`. This never locks or borrows the audio holder.
    pub fn fault(&mut self) {
        self.control.sessions.bridge.fault();
        self.sources.fault();
    }
    /// See [`Control::note_loop`] (ADR 0066 section 4).
    pub fn note_loop(&mut self, looped: Option<transit_time::Range>) -> u64 {
        self.control.note_loop(looped)
    }
    /// See [`Control::plan_loop`] (ADR 0066 section 4).
    pub fn plan_loop(&mut self, looped: Option<transit_time::Range>) -> u64 {
        self.control.plan_loop(looped)
    }
    pub fn send_action(&mut self, payload: T, needs_session: bool) -> Result<Sequence, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.control.send_action(payload, needs_session)
    }
    pub fn send_note(&mut self, payload: T, kind: NoteKind) -> Result<Sequence, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.control.send_note(payload, kind)
    }
    pub fn stop(&mut self) -> Result<Sequence, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.control.stop()
    }
    pub fn all_notes_off(&mut self) -> Result<Sequence, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.control.all_notes_off()
    }
    /// Build the independent native MIDI producer on Main. Its audio endpoint
    /// must join this runtime's anchored bundle and share its callback budget.
    pub fn midi_lane(&self) -> Result<super::ingress::Lane, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        Ok(action_lane::pair_with_result(&self.control.sessions.bridge))
    }
    pub fn register_source(&mut self, port: u16) -> Result<sources::Token, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.sources.register(port).map_err(PlayerError::Source)
    }
    pub fn revoke_source(&mut self, source: sources::Token) -> Result<sources::Revocation, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.sources.revoke(source).map_err(PlayerError::Source)
    }
    pub fn source_permit(&self, source: sources::Token) -> Result<sources::Permit, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.sources.permit(source).map_err(PlayerError::Source)
    }
    pub fn cancel_source_before(&mut self, source: sources::Token, cutoff: u64) -> Result<(), PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.sources.cancel_before(source, cutoff).map_err(PlayerError::Source)
    }
    pub fn source_admitted(&self, source: sources::Token) -> bool {
        !self.faulted() && self.sources.admits(source)
    }
    pub fn source_status(&self, request: sources::Revocation) -> Result<sources::State, PlayerError> {
        self.sources.status(request).map_err(PlayerError::Source)
    }
    pub fn release_source(&mut self, request: sources::Revocation) -> Result<sources::Receipt, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        self.sources.release(request).map_err(PlayerError::Source)
    }
    pub fn recovery_progress(&self) -> (Sequence, Sequence) {
        self.control.recovery_progress()
    }
    pub fn poll_notices(&mut self, out: &mut [Option<Notice<T, R>>]) -> usize {
        self.control.poll_notices(out)
    }
    pub fn copy_meters(&self, out: &mut MeterSnapshot) {
        self.control.sessions.copy_meters(out);
    }
    pub fn scope_hub(&self) -> Arc<transit_mix::ScopeHub> {
        self.control.sessions.scope_hub()
    }

    pub fn binding(&self, track: TrackId, slot: usize) -> Option<SlotBinding> {
        self.handles.binding(track, slot)
    }
    pub fn loading(&self, track: TrackId, slot: usize) -> bool {
        self.handles.loading(track, slot)
    }
    pub fn any_loading(&self) -> bool {
        self.handles.any_loading()
    }
    pub fn stuck(&self, track: TrackId, slot: usize) -> bool {
        self.handles.stuck(track, slot)
    }
    pub fn any_stuck(&self) -> bool {
        self.handles.any_stuck()
    }
    /// Whether this slot's live plug-in is unresponsive: its host thread is stuck or given up on (#213).
    pub fn slot_unresponsive(&self, track: TrackId, slot: usize) -> bool {
        self.handles.slot_unresponsive(track, slot)
    }
    /// Whether a render worker has held `track`'s strip past [`transit_mix::HELD_SECS`] (#213).
    pub fn track_held(&self, track: TrackId) -> bool {
        self.control.sessions.bridge.held_tracks().contains(&track.0)
    }
    pub fn slot_load(&self, track: TrackId, slot: usize) -> Option<super::SlotLoad> {
        self.handles.slot_load(track, slot)
    }
    pub fn slot_phase(&self, track: TrackId, slot: usize) -> Option<transit_plugin_host::LoadPhase> {
        self.handles.slot_phase(track, slot)
    }
    pub fn take_loaded(&mut self) -> Vec<super::LoadedIn> {
        self.handles.take_loaded()
    }
    pub fn editor_opening(&self, track: TrackId, slot: usize) -> Option<std::time::Duration> {
        self.handles.editor_opening(track, slot)
    }
    pub fn take_editor_opened(&mut self) -> Vec<super::EditorOpened> {
        self.handles.take_editor_opened()
    }
    pub fn stuck_slots(&self) -> Vec<(TrackId, usize, String)> {
        self.handles.stuck_slots()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn set_slow_after(&mut self, slow_after: std::time::Duration) {
        self.handles.set_load_clock(std::sync::Arc::new(std::time::Instant::now), slow_after);
    }
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn set_plugin_test_hooks(&mut self, hooks: super::PluginTestHooks) {
        self.handles.set_test_hooks(hooks);
    }
    pub fn plugin_host_wedged(&self) -> usize {
        self.handles.host_wedged()
    }
    pub fn plugin_host_stuck(&self) -> Vec<transit_plugin_host::StuckCall> {
        self.handles.host_stuck()
    }
    pub fn hide_stuck_plugin_windows(&self) -> transit_plugin_host::HiddenWindows {
        self.handles.hide_stuck_windows()
    }
    pub fn take_editor_errors(&mut self) -> Vec<(TrackId, usize, String)> {
        self.handles.take_editor_errors()
    }
    pub fn has_editor(&self, track: TrackId, slot: usize) -> bool {
        self.handles.has_editor(track, slot)
    }
    pub fn has_gui(&self, track: TrackId, slot: usize) -> bool {
        self.handles.has_gui(track, slot)
    }
    pub fn has_key_input(&self, track: TrackId, slot: usize) -> bool {
        self.handles.has_key_input(track, slot)
    }
    pub fn plugin_outputs(&self, track: TrackId, slot: usize) -> Vec<transit_dsp::OutputDesc> {
        self.handles.plugin_outputs(track, slot)
    }
    pub fn take_plugin_outputs_changed(&mut self) -> bool {
        self.handles.take_outputs_changed()
    }
    pub fn could_not_start(&self, track: TrackId, slot: usize) -> bool {
        self.handles.could_not_start(track, slot)
    }
    pub fn open_editor(&mut self, track: TrackId, slot: usize) -> Result<(), String> {
        self.handles.open_editor(track, slot)
    }
    pub fn close_editor(&mut self, track: TrackId, slot: usize) {
        self.handles.close_editor(track, slot);
    }
    pub fn close_editors(&mut self) {
        self.handles.close_editors();
    }
    pub fn editor_open(&self, track: TrackId, slot: usize) -> bool {
        self.handles.editor_open(track, slot)
    }
    pub fn editor_windows(&self, request: transit_dsp::EditorWindowRequest) -> usize {
        self.handles.editor_windows(request)
    }
    pub fn raise_editor(&mut self, track: TrackId, slot: usize) {
        self.handles.raise_editor(track, slot);
    }
    pub fn editor_window(&self, track: TrackId, slot: usize) -> Option<transit_dsp::EditorWindowState> {
        self.handles.editor_window(track, slot)
    }
    pub fn any_editor_open(&self) -> bool {
        self.handles.any_editor_open()
    }
    pub fn set_editor_header(&mut self, track: TrackId, slot: usize, header: &transit_dsp::EditorHeader) {
        self.handles.set_header(track, slot, header);
    }
    pub fn take_header_actions(&mut self) -> Vec<(TrackId, usize, transit_dsp::HeaderAction)> {
        self.handles.take_header_actions()
    }
    pub fn instance(&self, track: TrackId, slot: usize) -> Option<transit_mix::SlotGen> {
        self.handles.binding(track, slot).map(|b| b.2)
    }
    pub fn live_name(&self, track: TrackId, slot: usize) -> Option<&'static str> {
        self.handles.live_name(track, slot)
    }
    pub fn editor_available(&self, track: TrackId, slot: usize) -> Result<(), String> {
        self.handles.editor_available(track, slot)
    }
    pub fn begin_save_state(&mut self, track: TrackId, slot: usize) -> Result<transit_dsp::StateJob<Option<Vec<u8>>>, String> {
        self.handles.begin_save_state(track, slot)
    }
    pub fn begin_load_state(
        &mut self,
        track: TrackId,
        slot: usize,
        data: Vec<u8>,
    ) -> Result<transit_dsp::StateJob<Option<transit_dsp::LoadedValues>>, String> {
        self.handles.begin_load_state(track, slot, data)
    }
    pub fn begin_default_state(&self, id: &str, ch: usize) -> transit_dsp::StateJob<Option<Vec<u8>>> {
        self.handles.begin_default_state(id, ch)
    }
    pub fn editor_set_param(&mut self, track: TrackId, slot: usize, id: &str, value: f32) {
        self.handles.set_param(track, slot, id, value);
    }
    /// Capture only for the exact immutable document whose plan was confirmed.
    /// The caller may already have edited its document without submitting it here;
    /// comparing only the most recent request would then corrupt replacement state.
    /// Internal latency refreshes preserve this document lineage, including refusal.
    pub fn capture_states(&mut self, expected: &Arc<Session>) -> Result<PluginStates, PlayerError> {
        self.capture_states_with_audio(expected, true)
    }
    pub fn capture_states_with_audio(&mut self, expected: &Arc<Session>, audio: bool) -> Result<PluginStates, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        if !Arc::ptr_eq(expected, &self.requested) || self.confirmed != Some(self.control.sessions.bridge.active()) {
            return Err(PlayerError::SessionPending);
        }
        Ok(if audio { self.handles.capture_states() } else { self.handles.capture_states_with_audio(false) })
    }
    /// [`Handles::capture_states_of`] for the exact confirmed document, as [`Self::capture_states`].
    pub fn capture_states_of(&mut self, expected: &Arc<Session>, audio: bool, only: &[(TrackId, usize)]) -> Result<PluginStates, PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        if !Arc::ptr_eq(expected, &self.requested) || self.confirmed != Some(self.control.sessions.bridge.active()) {
            return Err(PlayerError::SessionPending);
        }
        Ok(self.handles.capture_states_of(audio, only))
    }
    /// [`Handles::capture_states_timed`] for the exact confirmed document, as [`Self::capture_states`].
    pub fn capture_states_timed(
        &mut self,
        expected: &Arc<Session>,
        budget: std::time::Duration,
        audio: bool,
        skip: &[(TrackId, usize)],
    ) -> Result<(PluginStates, bool), PlayerError> {
        if self.faulted() {
            return Err(PlayerError::Faulted);
        }
        if !Arc::ptr_eq(expected, &self.requested) || self.confirmed != Some(self.control.sessions.bridge.active()) {
            return Err(PlayerError::SessionPending);
        }
        Ok(self.handles.capture_states_timed(budget, audio, skip))
    }
    /// Whether the audio side rendered exactly `expected`. This is document readiness only;
    /// state jobs use `plays_instance_processed` to wait for host parameter delivery (#219).
    pub fn plays(&self, expected: &Arc<Session>) -> bool {
        !self.faulted()
            && Arc::ptr_eq(expected, &self.requested)
            && self.confirmed == Some(self.control.sessions.bridge.active())
            && self.control.sessions.bridge.status().is_some()
    }
    /// Nonblocking confirmation for live state jobs: this exact plan made its parameter
    /// passes and the hosts consumed the values in processed blocks. A skipped block or a
    /// bypassed insert with queued values cannot acknowledge delivery (#219).
    pub fn plays_processed(&self, expected: &Arc<Session>) -> bool {
        self.plays(expected) && self.control.sessions.bridge.parameters_processed()
    }
    /// Confirm this instance only. Inactive slots confirm stored values; failed ones refuse.
    pub fn plays_instance_processed(&self, expected: &Arc<Session>, track: TrackId, slot: usize) -> Result<bool, transit_mix::ParameterDelivery> {
        if !self.plays(expected) {
            return Ok(false);
        }
        match self.control.sessions.bridge.parameter_delivery(track, slot) {
            transit_mix::ParameterDelivery::Ready => Ok(true),
            transit_mix::ParameterDelivery::Pending => Ok(false),
            transit_mix::ParameterDelivery::Failed => Err(transit_mix::ParameterDelivery::Failed),
        }
    }
    /// Final Main-thread capture before recreating the device. Faults close audio
    /// admission but leave these handles owned until retirement. Never use them
    /// for a different or unconfirmed document. None means a terminal fault made
    /// that lineage unavailable; the caller must disclose document-only recovery.
    pub fn capture_states_for_reopen(&mut self, expected: &Arc<Session>) -> Result<Option<PluginStates>, PlayerError> {
        self.capture_states_for_reopen_with_audio(expected, true)
    }
    pub fn capture_states_for_reopen_with_audio(&mut self, expected: &Arc<Session>, audio: bool) -> Result<Option<PluginStates>, PlayerError> {
        if Arc::ptr_eq(expected, &self.requested) && self.confirmed == Some(self.control.sessions.bridge.active()) {
            return Ok(Some(if audio { self.handles.capture_states() } else { self.handles.capture_states_with_audio(false) }));
        }
        if self.faulted() {
            return Ok(None);
        }
        Err(PlayerError::SessionPending)
    }
    /// The plug-ins the last state capture left out (their thread was stuck, or held by a modal
    /// dialog past the save deadline; their stored states were kept), once.
    pub fn take_unrefreshed_states(&mut self) -> Vec<String> {
        self.handles.take_unrefreshed()
    }
    /// How long one state capture waits, in all, for plug-ins held by a modal dialog.
    pub fn set_save_deadline(&mut self, deadline: std::time::Duration) {
        self.handles.set_save_deadline(deadline);
    }
    pub fn idle_editors(&mut self) -> Vec<EditorEdit> {
        // Service and drain the old editors, but do not apply their parameter edits
        // to a replacement document before its instances have been adopted.
        let edits = self.handles.idle();
        if self.control.sessions.restore.is_some() {
            // The old document's state notices are not the replacement's either (issue #574).
            self.handles.take_state_changed();
            return Vec::new();
        }
        edits
    }
    /// Whether a plug-in in the plan said its own state changed since the last call (issue #574).
    pub fn take_plugin_state_changed(&mut self) -> bool {
        self.handles.take_state_changed()
    }

    /// Creating thread only, after the device owner has established quiescence.
    pub fn retire(mut self, ports: AudioPorts<T, R>) -> Retirement<T, R> {
        self.handles.close_editors();
        let (notices, released) = self.control.retire(ports.plans, ports.actions);
        self.handles.release(released);
        let sources = self.sources.retire(ports.sources);
        Retirement { notices, sources }
    }
}

#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod late_tests;
#[cfg(test)]
mod outputs_tests;
#[cfg(test)]
mod tests;
