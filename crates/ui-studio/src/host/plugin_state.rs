use super::*;

/// A capture refused because the audio side has not applied the current document yet.
pub(crate) const STILL_UPDATING: &str = "The audio session is still updating; try again after it applies";

impl StudioApp {
    /// Synchronize the immutable snapshot, including view-only COW changes.
    /// Revision alone cannot establish the lineage required by state capture.
    pub(crate) fn sync_player_session(&mut self) -> bool {
        let Some(p) = &self.player else {
            self.restore_pending = false;
            self.last_rev = self.engine.revision;
            return true;
        };
        // ResetSession must first stop/close old-document transport and input: a reset not yet
        // admitted, one whose Stop could not be submitted, or (from S2d) one whose newest Stop is
        // still tracked or owed (ADR 0062 section 7).
        if self.engine.transport_requests.contains(&TransportRequest::ResetSession)
            || self.admission.reset_preparation_pending
            || self.reset_stop_outstanding()
        {
            return false;
        }
        // A Player whose driver asked to be reset is about to be replaced (`step_reopen`), with
        // the session as it is then; its faulted runtime takes no more work.
        if p.reopen_cause().is_some() {
            return false;
        }
        let session = self.engine.session_arc();
        if !self.restore_pending
            && self.last_rev == self.engine.revision
            && p.has_requested_session(&session)
            && self.low_latency.revision == self.low_latency.published
            && p.requested_low_latency() == self.ui.low_latency.then_some(self.ui.low_latency_limit_ms)
            && p.requested_monitor_armed() == self.ui.monitor_armed
        {
            return true;
        }
        let limit = self.ui.low_latency.then_some(self.ui.low_latency_limit_ms);
        if let Err(e) = p.set_low_latency(limit) {
            self.admission.publication_error = Some(e);
            self.status.set(format!("Low Latency: {e:?}"));
            self.admission.note_publication_refused(&self.status.last_text());
            return false;
        }
        if let Err(e) = p.set_monitor_armed(self.ui.monitor_armed) {
            self.admission.publication_error = Some(e);
            self.status.set(format!("Monitor Armed Tracks: {e:?}"));
            self.admission.note_publication_refused(&self.status.last_text());
            return false;
        }
        self.low_latency.pending = true;
        let result = if self.restore_pending { p.replace_session(session) } else { p.update_session(session) };
        if matches!(result, Err(transit_playback::PlayerError::NeedsReopen { .. })) {
            if let Err(error) = self.reconnect_with_player(false) {
                self.player_requests.fail(&mut self.status, error);
                self.admission.note_publication_refused(&self.status.last_text());
                return false;
            }
            // A device that opens again here clears a reopen that gave up (or is pending), as
            // Reconnect and Apply do: the new Player runs.
            if self.player.as_ref().is_some_and(|p| !p.silent && p.reopen_cause().is_none()) {
                self.reopen.reconnected();
            }
            if self.player.as_ref().is_some_and(|p| p.has_requested_session(&self.engine.session_arc())) {
                self.restore_pending = false;
                self.last_rev = self.engine.revision;
                return true;
            }
            return false;
        }
        if let Err(e) = &result {
            self.admission.publication_error = Some(*e);
        }
        if self.player_requests.result(&mut self.status, result).is_none() {
            // A publication the Player refused: inside an admission, the command's refusal.
            self.admission.note_publication_refused(&self.status.last_text());
            return false;
        }
        self.low_latency.published = self.low_latency.revision;
        self.restore_pending = false;
        self.last_rev = self.engine.revision;
        true
    }

    /// Reads every live third-party plugin's state and stores it on its insert
    /// (`mix.insert_state`), so saves, bounces and autosaves include it.
    pub fn capture_plugin_states(&mut self) -> Result<(), String> {
        self.capture_states_checked(false)
    }

    /// [`Self::capture_plugin_states`]; with `recheck` (the save question), a plug-in whose bytes
    /// differ from the stored ones is read once more at once, when a stable read is possible
    /// ([`Self::stable_read`]). The two reads go to the engine, which learns the byte positions
    /// where they disagree as that device's noise (`transit_engine` `dirty.rs`): a later
    /// difference only at those positions is no modification. Two reads that agree are a change
    /// the plug-in did not report, which still counts (issue #574); without a stable read nothing
    /// is learned and the question errs toward asking. The first read's bytes are stored either
    /// way.
    pub(crate) fn capture_states_checked(&mut self, recheck: bool) -> Result<(), String> {
        // Saving must not supersede the prerequisite of an admitted Play/Locate. While one is
        // pending the capture is refused only when the document itself changed since the Player's
        // requested session; otherwise nothing is published: a waiting Low Latency or monitor
        // change is a preference, not document state, and waits for `sync_allowed()` (ADR 0062,
        // ruling of 2026-12-11).
        if !self.sync_allowed() {
            if self.player.as_ref().is_some_and(|p| !p.has_requested_session(&self.engine.session_arc())) {
                return Err(STILL_UPDATING.into());
            }
        } else if !self.sync_player_session() {
            return Err(STILL_UPDATING.into());
        }
        let stable = recheck && self.stable_read();
        let Some(p) = &self.player else {
            let skipped = self
                .engine
                .session()
                .tracks
                .iter()
                .flat_map(|t| {
                    let frozen = |ins: &transit_model::Insert| ins.params.get("freeze").is_some_and(|v| *v >= 0.5);
                    t.mixer
                        .inserts
                        .iter()
                        .enumerate()
                        .filter_map(move |(i, ins)| {
                            ins.as_ref()
                                // Only a frozen Texture has a recording to refresh; the rest has no state to keep.
                                .filter(|ins| ins.plugin == "texture" && frozen(ins))
                                .map(|_| format!("{}: Texture insert {} (no audio callback)", t.name, i + 1))
                        })
                        // A frozen Texture Synth's cloud (#241 slice 3) is kept as stored too.
                        .chain(
                            t.instrument
                                .as_ref()
                                .filter(|ins| ins.plugin == "texture_synth" && frozen(ins))
                                .map(|_| format!("{}: Texture Synth (no audio callback)", t.name)),
                        )
                })
                .collect();
            self.note_unrefreshed(skipped);
            return Ok(());
        };
        let session = self.engine.session_arc();
        let states = p.capture_states(&session);
        let mut busy = p.take_unrefreshed_states();
        let mut second = None;
        if stable && let Ok(first) = &states {
            let changed = self.changed_states(first);
            // Only the changed plug-ins are read again, so the question does not read every
            // plug-in twice.
            let only: Vec<(TrackId, usize)> = changed.iter().map(|&(t, slot, _)| (t, slot)).collect();
            if !changed.is_empty()
                && let Ok(again) = p.capture_states_of(&session, &only)
            {
                for name in p.take_unrefreshed_states() {
                    if !busy.contains(&name) {
                        busy.push(name);
                    }
                }
                second = Some((changed, again));
            }
        }
        if let (Some((changed, again)), Ok(first)) = (&second, &states) {
            self.learn_state_noise(changed, first, again);
        }
        self.store_plugin_states(states)?;
        self.note_unrefreshed(busy);
        Ok(())
    }

    /// The devices of `read` whose bytes differ from the stored ones: (track, slot, uid).
    pub(crate) fn changed_states(&self, read: &transit_playback::PluginStates) -> Vec<(TrackId, usize, u64)> {
        read.iter()
            .filter_map(|(t, slot, data)| {
                self.held_state(*t, *slot).filter(|(_, held)| held.as_deref() != Some(&data[..])).map(|(uid, _)| (*t, *slot, uid))
            })
            .collect()
    }

    /// Hands the engine each `changed` device's two back-to-back reads, `first` and `second`, to
    /// learn its varying bytes from (a device the second read left out teaches nothing).
    pub(crate) fn learn_state_noise(
        &mut self,
        changed: &[(TrackId, usize, u64)],
        first: &transit_playback::PluginStates,
        second: &transit_playback::PluginStates,
    ) {
        fn find(read: &transit_playback::PluginStates, t: TrackId, slot: usize) -> Option<&[u8]> {
            read.iter().find(|(t2, s2, _)| (*t2, *s2) == (t, slot)).map(|(_, _, data)| &data[..])
        }
        for &(t, slot, uid) in changed {
            if let (Some(a), Some(b)) = (find(first, t, slot), find(second, t, slot)) {
                self.engine.learn_state_noise(t, uid, a, b);
            }
        }
    }

    /// The uid and stored state of the hosted device at `slot` of track `t` (an insert, the
    /// instrument or a hosted MIDI effect stage); None when there is none.
    fn held_state(&self, t: TrackId, slot: usize) -> Option<(u64, Option<Vec<u8>>)> {
        let tr = self.engine.session().track(t)?;
        match transit_mix::midi_fx_of_slot(slot) {
            // A hosted MIDI effect stage keeps its state on its slot (ADR 0064, 8.1).
            Some(i) => tr.midi_effects.get(i).filter(|fx| fx.is_hosted()).map(|fx| (fx.uid.get(), fx.state_bytes())),
            None => (if slot == transit_mix::INSTRUMENT_SLOT { tr.instrument.as_ref() } else { tr.mixer.inserts.get(slot)?.as_ref() })
                .filter(|ins| transit_mix::is_third_party(&ins.plugin))
                .map(|ins| (ins.uid.get(), ins.state_bytes())),
        }
    }

    /// Plug-ins a capture left out (stuck, or held by a modal dialog): their stored state goes
    /// into the save, the render or the reopened device (issue #56). The status line says so;
    /// [`Self::state_notice`] keeps it for a status that replaces this one in the same action.
    fn note_unrefreshed(&mut self, busy: Vec<String>) {
        self.state_notice = (!busy.is_empty()).then(|| format!("State of {} not refreshed; stored state kept", busy.join(", ")));
        if let Some(notice) = &self.state_notice {
            log::warn!("{notice}");
            self.status.set(notice.clone());
        }
    }

    /// `status`, followed by the notice of plug-ins the last capture left out, if any (once).
    pub(crate) fn with_state_notice(&mut self, status: String) -> String {
        match self.state_notice.take() {
            Some(notice) => format!("{status} ({notice})"),
            None => status,
        }
    }

    /// The live plug-in states, read when the audio side has, or had when it was lost, exactly this
    /// document. Storing them makes a new one, with the same plug-ins in the same places: it is
    /// remembered with the document the audio side had, so the next read finds them again (#846).
    pub(super) fn preserve_audio_state(&mut self) -> Result<bool, String> {
        let Some(player) = &self.player else { return Ok(true) };
        let faulted = player.faulted();
        let session = self.engine.session_arc();
        let had = self.player_requests.captured.as_ref().filter(|(stored, _)| faulted && std::sync::Arc::ptr_eq(stored, &session));
        let had = had.map_or(session, |(_, had)| std::sync::Arc::clone(had));
        let states = player.capture_states_for_reopen(&had);
        let busy = player.take_unrefreshed_states();
        let states = self.player_requests.result(&mut self.status, states).ok_or_else(|| self.status.last_text())?;
        let Some(states) = states else { return Ok(false) };
        self.store_plugin_states(Ok(states))?;
        self.player_requests.captured = faulted.then(|| (self.engine.session_arc(), had));
        self.note_unrefreshed(busy);
        Ok(true)
    }

    pub(super) fn store_plugin_states(
        &mut self,
        states: Result<transit_playback::PluginStates, transit_playback::PlayerError>,
    ) -> Result<(), String> {
        let states = self.player_requests.result(&mut self.status, states).ok_or_else(|| self.status.last_text())?;
        for (t, slot, data) in states {
            // A hosted plug-in's state that the session already holds is not stored again: the
            // document stays the one the player has confirmed, so a capture right after another
            // one (a removal after the save question, issue #574) is not refused as still updating.
            let midi = transit_mix::midi_fx_of_slot(slot);
            if self.held_state(t, slot).and_then(|(_, held)| held).as_deref() == Some(&data[..]) {
                continue;
            }
            let slot = match midi {
                Some(i) => json!(format!("midi{}", i + 1)),
                None if slot == transit_mix::INSTRUMENT_SLOT => json!("instrument"),
                None => json!(slot),
            };
            let state = transit_model::b64::encode(&data);
            if let Err(e) = self.execute_ui("mix.insert_state", &json!({"track": t.0, "slot": slot, "state": state})) {
                self.status.set(format!("Cannot store plugin state: {e}"));
                return Err(self.status.last_text());
            }
        }
        Ok(())
    }

    /// Parameter edits made in plugin editors go into the session (one undo step per gesture).
    /// Calls `Player::idle`, which hosted editors need every frame (E7). A plug-in that said its
    /// own state changed marks the session modified (issue #574).
    pub(crate) fn apply_editor_edits(&mut self) {
        // After a reset the first successful drain drops what the old document's editors still
        // report (`Player::idle` returns untagged edits); `restore_pending` rejects meanwhile.
        let stale = self.admission.editor_generation != self.admission.reset_generation;
        let discard = self.restore_pending || stale || self.engine.transport_requests.contains(&TransportRequest::ResetSession);
        let Some(p) = &self.player else { return };
        let Some(edits) = self.player_requests.result(&mut self.status, p.idle()) else { return };
        #[cfg(test)]
        let edits = [edits, std::mem::take(&mut self.test_editor_edits)].concat();
        if stale {
            self.admission.editor_generation = self.admission.reset_generation;
        }
        // Taken even when discarded: a notice from the document being replaced is not the next one's.
        let state_changed = p.take_plugin_state_changed();
        // The outputs each live instrument declares (ADR 0068): the engine's commands and the input
        // picker read them from its table, refreshed when an instance that declares any comes or goes.
        // With them goes the live instance's own name, the one its card shows: a route made from an
        // output saves it, so a replaced instrument is named by it (#838).
        if p.take_plugin_outputs_changed() {
            let slots: Vec<(transit_model::TrackId, String)> =
                self.engine.session().tracks.iter().filter_map(|t| t.instrument.as_ref().map(|i| (t.id, i.plugin.clone()))).collect();
            for (t, plugin) in slots {
                let name = p.live_name(t, transit_mix::INSTRUMENT_SLOT).unwrap_or_default();
                self.engine.set_plugin_outputs(t, &plugin, name, p.plugin_outputs(t, transit_mix::INSTRUMENT_SLOT));
            }
        }
        if discard {
            return;
        }
        if state_changed {
            self.engine.mark_plugin_state_changed();
        }
        self.apply_edits(edits);
    }

    /// Records plug-in parameter edits: into the session, and as a touch of the parameter's
    /// automation lane. The hosts report values only (VST3 `performEdit` and CLAP parameter
    /// events arrive without their begin/end-edit gestures), so a run of edits less than
    /// `HOSTED_HOLD_S` apart is one gesture: Write, Touch and Latch record it like a fader move
    /// and Touch lets go that long after the last value.
    pub(crate) fn apply_edits(&mut self, edits: Vec<(transit_model::TrackId, usize, String, f32)>) {
        for (t, slot, param, value) in edits {
            // A hosted plug-in re-reports a value it already has (a keep-alive, a rounded echo):
            // only a changed value is a touch, or the held lane would fill with identical points.
            let unchanged = crate::automation::Lane::of_param(t, slot, &param).is_some_and(|(track, lane)| {
                self.engine.session().track(track).is_some_and(|tr| (lane.static_value(tr) - value).abs() <= 1e-6 * value.abs().max(1.0))
            });
            if !unchanged {
                // "Learn next touched parameter" takes the first changed parameter it sees.
                self.learn_touched(t, slot, &param);
            }
            // Beside a take that may be shifted the edit is taken as Read mode takes it, with no
            // touch, so nothing is written (the maintainer's ruling 2 of 2026-12-14): the session
            // follows the plug-in. Checked after `unchanged`, so an echo says nothing.
            if !unchanged && !self.hosted_edit_unwritten(t, slot, &param) {
                self.touch_param(t, slot, &param, true);
            }
            // A hosted instrument's edits go into the session like an insert's (K83), so a mapped
            // controller picks up from where the editor left the parameter.
            let r = if slot == transit_mix::INSTRUMENT_SLOT {
                let key = format!("instrument_param:{}:{param}", t.0);
                self.execute_ui_merged("mix.instrument_param", &json!({"track": t.0, "param": param, "value": value}), &key)
            } else {
                let key = format!("param:{}:{slot}:{param}", t.0);
                self.execute_ui_merged("mix.insert_param", &json!({"track": t.0, "slot": slot, "param": param, "value": value}), &key)
            };
            if let Err(e) = r
                && !unchanged
            {
                log::debug!("plug-in edit not stored: track {} slot {slot} param {param}: {e}", t.0);
            }
        }
    }
}

#[cfg(test)]
#[path = "plugin_state_tests.rs"]
mod plugin_state_tests;
