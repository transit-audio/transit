//! Frame lifecycle and UI command dispatch.

use crate::*;

impl StudioApp {
    /// Plan 06, L7: this UI offers neither Shuffle nor Spot, so edit commands run as Slip while the
    /// document keeps the mode it was saved with. Only the commands see the override.
    fn slip_override(&self, id: &str) -> bool {
        use transit_model::EditMode;
        let edits = id.starts_with("edit.") || id.starts_with("clip.") || id.starts_with("midi.");
        edits
            && !matches!(id, "edit.mode" | "edit.undo" | "edit.redo")
            && matches!(self.engine.session().edit.edit_mode, EditMode::Shuffle | EditMode::Spot)
    }

    /// Run a command; errors go to the status line. Plug-in state is captured before saves.
    pub fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        if !self.closing() {
            self.before_height_command(id);
        }
        self.run_follow_up(id, params)
    }

    /// [`Self::run`] for what the app does by itself after something else (it selects the take it
    /// placed): a height drag in progress goes on.
    pub(crate) fn run_follow_up(&mut self, id: &str, params: Value) -> Result<Value, String> {
        // Nothing is edited into a session that is going away (#789).
        if self.closing() {
            return Err(crate::closing::REFUSED.into());
        }
        if matches!(id, "transport.stop" | "transport.pause") {
            if !self.midi_transport.dispatching
                && let Some(player) = &self.player
            {
                player.cancel_midi_buttons();
            }
            // The held start and the deferred commands go in the admission's first step.
            self.midi_transport.waiting.clear();
        }
        if matches!(id, "edit.undo" | "edit.redo")
            && let Some(reason) = self.history_disabled_reason()
        {
            self.status.set(reason);
            return Err(reason.into());
        }
        if matches!(id, "edit.undo" | "edit.redo") {
            self.midi_transport.record_pass_pushes = None;
        }
        // Cycle is not switched on under a recording made while following an external clock (#946).
        if let Some(reason) = self.follow_cycle_switch_refusal(id, &params) {
            log::warn!("{id}: {reason}");
            // A region given with the switch is set by itself, one undo step as ever; the reply
            // shows the switch off and carries the reason.
            if let Some(region) = crate::midi_sync::follow_cycle::region_alone(id, &params) {
                let mut reply = self.run_follow_up(id, region)?;
                self.status.set(reason);
                if let Some(fields) = reply.as_object_mut() {
                    fields.insert("notice".into(), reason.into());
                }
                return Ok(reply);
            }
            self.status.set(reason);
            return Err(reason.into());
        }
        // A real-time render (ADR 0027) owns the transport while it plays, and runs on the Player.
        if let Some(r) = self.realtime_intercept(id, &params) {
            return r;
        }
        if (self.audio_devices.measuring.is_some() || self.external_measure.running.is_some())
            && matches!(
                id,
                "transport.play"
                    | "transport.toggle"
                    | "transport.record"
                    | "transport.half_speed"
                    | "transport.play_selection"
                    | "edit.play_timeline"
            )
        {
            // Playback would bleed into the return the measurement is listening on.
            self.status.set(if self.external_measure.running.is_some() {
                crate::external_measure::REFUSED_TRANSPORT
            } else {
                crate::hardware_measure::REFUSED_TRANSPORT
            });
            return Err(self.status.last_text());
        }
        // Cycle on makes a region where the playhead is drawn (ADR 0072 section 3), so the engine is
        // told where that is.
        let mut params = params;
        if id == "options.loop_playback"
            && let Some(o) = params.as_object_mut()
        {
            o.entry("at").or_insert_with(|| self.heard_position().into());
        }
        if id == "ui.set" {
            return self.set_ui(&params);
        }
        if id.starts_with("preview.") {
            return self.preview_command(id, &params);
        }
        if id == "help.check_updates" {
            self.check_for_updates_now()?;
            return Ok(json!({"checking": true}));
        }
        if id == "window.midi_mappings" {
            return Ok(self.toggle_midi_mappings(params.get("value").and_then(Value::as_bool)));
        }
        if id == "options.low_latency" {
            return self.set_low_latency(&params);
        }
        if id == "options.monitor_armed" {
            return self.set_monitor_armed(&params);
        }
        if crate::midi_sync::commands::IDS.contains(&id) {
            return self.midi_sync_command(id, &params);
        }
        if id == "options.middle_c" {
            return self.set_middle_c(&params);
        }
        if id == "query.path_latency" {
            self.poll_low_latency();
        }
        if id == "window.editors_follow" {
            return Ok(self.set_editors_follow(params.get("value").and_then(Value::as_bool)));
        }
        if id == "window.close_editors" {
            return Ok(self.close_all_editors());
        }
        if matches!(id, "window.collapse_editors" | "window.expand_editors") {
            return Ok(self.collapse_all_editors(id == "window.collapse_editors"));
        }
        if id == "mix.monitor" {
            return self.monitor_command(&params);
        }
        if id == "window.midi_monitor" {
            return Ok(self.toggle_midi_monitor(params.get("value").and_then(Value::as_bool)));
        }
        if id == "help.debug_logging" {
            return self.set_debug_logging(params.get("on").and_then(Value::as_bool));
        }
        if id == "io.measure_hardware_latency" {
            return self.measure_hardware_latency(&params);
        }
        if id == "instrument.measure_external" {
            return self.measure_external_command(&params);
        }
        if id == "track.clear_clip_indicators" {
            self.clear_clip_latches();
            return Ok(json!({"cleared": true}));
        }
        if id == "setup.io_map"
            && params["action"] == "use_current_ports"
            && let Some(dead) = self.dead_refusal()
        {
            self.status.set(&dead);
            return Err(dead);
        }
        // A save on a dead output that had to keep the plug-in states stored last says so.
        let mut stored_states = false;
        if finish::refuses(self, id) {
            return Err(self.status.last_text());
        }
        if id.starts_with("session.save")
            || id.starts_with("file.bounce")
            || id == "file.export_dawproject"
            || matches!(id, "track.bounce" | "clip.bounce" | "track.commit" | "track.freeze" | "track.flatten")
        {
            // Third-party plugins keep state the session can't see: store it first. A save right
            // after an edit (the audio side has not applied it yet) waits, boundedly, until the
            // audio side plays the current document, as a capture before a drop does, instead of
            // refusing at once. That is closer to ADR 0025 decision 1 than refusing, but not its
            // literal per-instance processed check.
            if id.starts_with("session.save") {
                self.wait_for_plan();
                match self.capture_for_save(false) {
                    Ok(stored) => stored_states = stored,
                    Err(why) => {
                        let why = format!("Not saved: {why}");
                        self.player_requests.fail(&mut self.status, why.clone());
                        return Err(why);
                    }
                }
            } else {
                self.capture_for_command()?;
            }
        }
        if self.drops_live_state(id, &params) {
            // The step's undo snapshot keeps the state the plug-in has now (issue #574).
            self.capture_live_states()?;
        }
        // Any edit command (selection included) ends a header selection; `focus_header` sets it
        // again after its own `edit.select`.
        if id.starts_with("edit.") || id.starts_with("clip.") || id.starts_with("midi.") {
            self.tracks_selected_by_header = false;
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        if replacing && self.record_engaged() {
            let _ = self.admit(crate::host::Cause::Stop);
            self.close_autosave();
        }
        // What a save says (a take that could not be moved onto its copy, a frozen recording's
        // report) is what the engine posts while it runs: told in the status line below.
        let save_mark = id.starts_with("session.save").then(|| self.engine.message_pushes());
        let saving = save_mark.map(|_| self.engine.session_arc());
        let load_mark = self.engine.notices().mark();
        let result = if id == "track.change_width" {
            self.change_track_width(&params)
        } else if automation::passing(self) {
            // #847: during a write pass, its own controls join its undo step and any other command
            // is its own step below it, so the pass stays one undo step.
            let slip = self.slip_override(id);
            automation::run_in_pass(self, id, &params, |e| {
                if slip { e.execute_with_mode(id, &params, transit_model::EditMode::Slip) } else { e.execute(id, &params) }
            })
        } else if self.slip_override(id) {
            self.engine.execute_with_mode(id, &params, transit_model::EditMode::Slip)
        } else {
            self.engine.execute(id, &params)
        };
        // A track the command (or its Undo) took out of Latch is no longer latched.
        automation::release_left_latches(self);
        let result = match result {
            Ok(v) => {
                if replacing {
                    // Collapsed groups and open take lanes belong to the session that was open.
                    self.ui.collapsed.clear();
                    // What the load changed in the session, in one line: corrected meter changes
                    // (#877), then migrated takes, then the files left out of the drop that opened it.
                    let migrated = self.reset_take_lanes_for_session();
                    let corrected = transit_engine::load_notice::text(self.engine.notices().since(load_mark));
                    let left_out = if id == "session.open" { crate::drops::left_out(self) } else { None };
                    let said = crate::status::together(corrected.into_iter().chain(migrated).chain(left_out));
                    if !said.is_empty() {
                        self.status.set(said);
                    }
                    self.ui.auto_shown.clear();
                    self.ui.auto_lanes.clear();
                    self.reset_device_row_view();
                    self.auto.selection.clear();
                    self.auto.highlight = None;
                    self.finish.rename = None;
                    self.bounce_place = bounce_in_place::State::default();
                    if matches!(self.dialog, Some(Dialog::BounceInPlace | Dialog::HiddenTracks)) {
                        self.dialog = None;
                    }
                }
                // The save may name the session anew; its plug-ins are the same.
                if let (Some(saving), Some((stored, _))) = (&saving, &mut self.player_requests.captured)
                    && std::sync::Arc::ptr_eq(saving, stored)
                {
                    *stored = self.engine.session_arc();
                }
                if let Some(mark) = save_mark {
                    self.say_save_notes(mark);
                    self.player_requests.save_note = None;
                    if stored_states {
                        log::warn!(
                            "the session was saved with the plug-in states stored last: the audio device has stopped, and the plug-ins could not be read"
                        );
                        let line = crate::host::saved_with_stored_states(self.save_notes_line(mark).as_deref());
                        self.player_requests.say_beside(&mut self.status, &line);
                        self.player_requests.save_note = Some(line);
                    }
                }
                // Print, export, split and group arm notices reach every command path; dialogs add them to their own line.
                if matches!(
                    id,
                    "track.bounce"
                        | "track.commit"
                        | "file.export_midi"
                        | "file.export_dawproject"
                        | "file.bounce_consolidated"
                        | "clip.split_to_mono"
                        | "mix.record_arm"
                        | "mix.input_monitor"
                        | "mix.mute"
                ) && let Some(notice) = v["notice"].as_str()
                {
                    self.status.set(notice.to_string());
                }
                // The click is turned, and nothing is heard of it on a dead output.
                if id == "options.click" {
                    self.say_dead_output();
                }
                // Edit-locked clips a command kept out of a selection (#819) and stems silent under a muted
                // group, VCA or aux (#942), from any command.
                if (v.get("kept_locked").is_some() || v.get("silent_stems").is_some())
                    && let Some(notice) = v["notice"].as_str()
                {
                    self.status.set(notice.to_string());
                }
                if replacing || (id.starts_with("session.save") && !self.engine.is_dirty()) {
                    self.release_autosave(false);
                }
                if matches!(id, "session.open" | "session.save" | "session.save_as") {
                    self.note_recent();
                }
                if id == "app.quit" {
                    self.quit_requested = true;
                }
                Ok(v)
            }
            Err(e) => {
                self.status.set(e.to_string());
                log::warn!("{id}: {e}");
                Err(e.to_string())
            }
        };
        // What the command queued for the transport is admitted now (ADR 0062 section 7): a
        // refused request fails the command, and a transport command's reply says what happened.
        let queued = !self.engine.transport_requests.is_empty();
        let admitted = self.admit(crate::host::Cause::Commands);
        match (result, admitted) {
            (Ok(mut v), Ok(disposition)) => {
                if queued && let Some(reply) = v.as_object_mut() {
                    reply.insert("transport".into(), crate::host::reply(disposition).into());
                }
                Ok(v)
            }
            (Ok(_), Err(refusal)) => Err(refusal),
            (Err(e), _) => Err(e),
        }
    }

    /// The status line for what the engine posted since [`Engine::message_pushes`] said `mark`
    /// while a save ran: the one warning, or the first with the count of the others (every one is
    /// in the log, where the engine wrote it, and in the engine's message list). Only the save
    /// that posted them says them: the mark moves on with the next one.
    pub(crate) fn save_notes_line(&self, mark: u64) -> Option<String> {
        let count = self.engine.message_pushes().saturating_sub(mark);
        let first = self.engine.messages_since(mark).first()?;
        Some(match count {
            0 | 1 => first.clone(),
            n => format!("{}. {} more warnings in the log", first.trim_end_matches('.'), n - 1),
        })
    }

    /// Show [`Self::save_notes_line`] in the status line; a save with nothing to say leaves it alone.
    pub(crate) fn say_save_notes(&mut self, mark: u64) {
        if let Some(line) = self.save_notes_line(mark) {
            let said_text = self.with_state_notice(line);
            self.status.set(said_text);
        }
    }

    /// `ui.set`: patch [`UiState`] fields. Plug-in folders are not changed this way.
    pub(super) fn set_ui(&mut self, p: &Value) -> Result<Value, String> {
        let mut cur = serde_json::to_value(&self.ui).map_err(|e| e.to_string())?;
        if let (Some(obj), Some(patch)) = (cur.as_object_mut(), p.as_object()) {
            for (k, v) in patch {
                if matches!(k.as_str(), "audio" | "keys")
                    && let (Some(current), Some(fields)) = (obj.get_mut(k).and_then(Value::as_object_mut), v.as_object())
                {
                    current.extend(fields.iter().map(|(k, v)| (k.clone(), v.clone())));
                    continue;
                }
                obj.insert(k.clone(), v.clone());
            }
        }
        // A test seam, not state: `imports_pace` fakes a slow prepare (frames per file, at most
        // 600; null off). Applied only once the rest of the request is accepted.
        let pace = match p.get("imports_pace") {
            None => None,
            Some(v) if v.is_null() => Some(None),
            Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n <= MAX_IMPORTS_PACE) {
                Some(n) => Some(Some(n)),
                None => return Err(format!("imports_pace must be null or 0-{MAX_IMPORTS_PACE} frames")),
            },
        };
        let ns: UiState = serde_json::from_value(cur).map_err(|e| format!("bad ui state: {e}"))?;
        audio_devices::validate(&ns.audio)?;
        if ns.plugin_dirs != self.ui.plugin_dirs {
            return Err("plugin folders can't be changed over the control channel".into());
        }
        // Show virtual devices filters the JACK Input list only: it reopens nothing.
        let audio_changed = transit_playback::AudioConfig { jack_show_virtual: self.ui.audio.jack_show_virtual, ..ns.audio.clone() } != self.ui.audio;
        if audio_changed && self.record_engaged() {
            return Err(audio_devices::REFUSED_RECORDING.into());
        }
        // Low Latency and its limit can't change during a take on this route either (ADR 0073
        // rule 3.7): the next session sync would publish them mid-take.
        if (ns.low_latency, ns.low_latency_limit_ms) != (self.ui.low_latency, self.ui.low_latency_limit_ms) && self.record_engaged() {
            self.status.set(crate::low_latency::REFUSED_RECORDING);
            return Err(crate::low_latency::REFUSED_RECORDING.into());
        }
        // Sync preferences change on this route only when the sync settings commands would change
        // them, and with their sentence (#946): following never begins under a running recording.
        if ns.midi_sync != self.ui.midi_sync
            && let Some(reason) = self.sync_not_exclusive()
        {
            return Err(reason);
        }
        if let Some(pace) = pace {
            self.imports.pace = pace;
        }
        let mut ns = ns;
        (ns.cursor, ns.cursor_track, ns.focus_track) = (self.ui.cursor, self.ui.cursor_track, self.ui.focus_track);
        ns.collapsed = std::mem::take(&mut self.ui.collapsed);
        ns.takes_open = std::mem::take(&mut self.ui.takes_open);
        ns.midi_fx_sections = std::mem::take(&mut self.ui.midi_fx_sections);
        ns.auto_shown = std::mem::take(&mut self.ui.auto_shown);
        ns.auto_lanes = std::mem::take(&mut self.ui.auto_lanes);
        let before = std::mem::replace(&mut self.ui, ns);
        if before.middle_c != self.ui.middle_c {
            self.apply_middle_c();
        }
        if before.midi_transport != self.ui.midi_transport {
            self.engine.set_midi_transport(self.ui.midi_transport.clone());
            if let Some(player) = &self.player {
                player.cancel_midi_buttons();
            }
        }
        // Editors no longer listed close; newly listed ones open (retried until loaded).
        for key in before.plugin_windows.iter().filter(|k| !self.ui.plugin_windows.contains(k)) {
            if let Some(p) = &self.player {
                self.player_requests.result(&mut self.status, p.close_editor(key.0, key.1));
            }
            self.editors.retain(|e| e.key != *key);
        }
        let wanted: Vec<(TrackId, usize)> = self.ui.plugin_windows.clone();
        for key in wanted {
            self.want_editor(key);
        }
        // A new device choice takes effect now, as the window's Apply does.
        if audio_changed && let Err(error) = self.reopen_audio() {
            self.ui.audio = before.audio;
            return Err(error);
        }
        Ok(json!({"ui": self.ui}))
    }

    /// Per-frame logic, once per frame even when egui requests another layout pass.
    ///
    /// Ordering contract:
    /// 1. Drain control requests before polling player replies and editor changes so commands
    ///    can make progress in this frame. Poll before reading meters, MIDI and editor state.
    /// 2. Apply wheel gestures before ending merges; automation owns its merge until Stop.
    /// 3. Finish background bounce/import work before reconciling transport and the document.
    /// 4. Handle transport before publishing a replacement session, and wait for outstanding
    ///    play/locate/record admissions before syncing I/O and session state.
    /// 5. Capture automation before autosaving, then open any newly needed input and schedule
    ///    the next frame. Collect screenshots last, after the frame's state changes.
    pub fn logic(&mut self, ctx: &egui::Context) {
        if ctx.current_pass_index() > 0 {
            return;
        }
        // Closing is certain (#789): from here every frame runs one step of the quit order and
        // nothing else, so the window keeps painting and nothing is written after the final save.
        if self.quit_requested {
            self.begin_close();
        }
        if self.closing() {
            self.close_frame(ctx);
            return;
        }
        // A hosted plug-in's own nested loop (its popup menu, macOS) runs this frame, with the
        // plug-in's event handler on the stack: the restart servicing and the editors' idle defer to
        // a later frame, as inside a host call (#205), and so do the queued plug-in jobs (`ui`) and
        // an export's next step. What the editors report still reaches the session.
        let nested = transit_playback::plugin_main_thread_nested();
        let _nested = nested.then(transit_dsp::host_call::enter_nested_loop);
        note_nested_loop(nested);
        self.retry_close_after_stop();
        self.admission_frame_boundary();
        // The host's monotonic time for this frame (owed-Stop deadlines): an actual monotonic
        // clock, never the window's frame time (ADR 0062 section 4, Timing).
        self.host_now = self.mono_epoch.elapsed();
        #[cfg(test)]
        if let Some(now) = self.test_host_now {
            self.host_now = now;
        }
        if self.theme_applied != Some(self.ui.appearance) {
            theme::apply(ctx, self.ui.appearance);
            self.theme_applied = Some(self.ui.appearance);
        }
        theme::follow(ctx);
        if self.zoom_applied != Some(self.ui.ui_zoom) {
            self.ui.apply_interface_zoom(ctx);
            self.zoom_applied = Some(self.ui.ui_zoom);
        }
        let now = ctx.input(|i| i.time);
        let dt = self.last_frame.replace(now).map_or(1.0 / 60.0, |t| (now - t) as f32).clamp(0.0, 0.25);
        self.frame_ms = self.frame_ms * 0.9 + dt * 1000.0 * 0.1;
        control::drain(self, ctx);
        // MIDI transport buttons apply right after the control drain, before the step, through
        // the same admission (ADR 0062 D7).
        self.midi_transport_feed();
        // A dialog asked for since the last frame holds this one from here on (#770).
        self.sync_modal(ctx);
        let plugin_requests = service_plugin_requests();
        // E7: plug-in editors only work while `Player::idle` runs every frame.
        // The host step's blocks (`step_host`, ADR 0062) run here in its order, window work between.
        self.step_host_receipts();
        self.step_measure();
        self.step_external_measure();
        if self.audio_devices.measuring.is_some() || self.external_measure.running.is_some() {
            ctx.request_repaint();
        }
        self.step_host_clock();
        // A window that lost focus never sees the computer keyboard's key-ups: that hold is let
        // go before this frame's poll advances it (#817). MIDI keeps its ups whatever has the
        // focus (a plug-in editor in front, a score on another monitor), so MIDI step entry
        // is left alone.
        if ctx.input(|i| i.viewport().focused == Some(false)) {
            self.step_keyboard_cancel();
        }
        self.step_poll(crate::modal::up(ctx));
        editor_group::drive(self, ctx);
        // The Scale setting reaches an editor before its open (issue #153).
        self.send_headers_before_open();
        self.drive_editors();
        self.drive_plugin_headers();
        theme::probe_fonts(ctx);
        let wheeling = self.drive_wheel(ctx, now) | self.drive_tempo_wheel(ctx, now);
        if !wheeling
            && !self.midi_learn.sweeping()
            && !automation::hosted_touch(self, now)
            && !ctx.input(|i| i.pointer.any_down())
            && !ctx.egui_wants_keyboard_input()
            && !self.builtin_editor.devices.wheeling
            && !crate::sampler_panel::kit_presets::stepping(self)
        {
            // A write pass (slice 7) holds its merge until Stop: only a gesture beside it ends.
            self.end_gesture();
        }
        self.step_host_devices();
        self.save_good_audio();
        finish::step_bounce(self, ctx);
        // A plug-in host thread found stuck by the host steps above holds the app from this frame:
        // the import queue's commit asks (#771).
        self.sync_modal(ctx);
        import::step(self, ctx);
        crate::drops::step(self, ctx);
        // Stop the old playback before sending a replacement session to the audio thread.
        self.handle_transport(dt);
        self.step_host_after(ctx.input(|i| i.pointer.any_down()), now);
        // Autosave only runs on frames, and plugin editors are native windows egui never hears from.
        // egui takes its predicted frame time off every delay, so add it back.
        let editors = self.player.as_ref().is_some_and(Player::any_editor_open)
            || !self.editors.is_empty()
            || self.scope_open()
            || self.plugin_header.any_busy();
        // A plug-in being made is created one frame after it is announced; come back for it.
        let loading = self.player.as_ref().is_some_and(Player::any_loading);
        // A stopped write pass waiting for the mix's last reports comes back for them (#614, P.8).
        let pass = automation::passing(self);
        ctx.request_repaint_after_secs(
            if editors || plugin_requests || loading || pass || self.work_outstanding() { 0.03 } else { 1.0 } + ctx.input(|i| i.predicted_dt),
        );
        self.player_requests.show_error(&mut self.status);
        control::collect_screenshots(self, ctx);
    }

    /// Feed queued synthetic input (from the control channel) into egui: one pointer event per
    /// frame (so drags span frames like real ones), keys as press+release pairs, text at once.
    /// Copied from `transit-ui-egui` (`SoundApp::raw_input_hook`, transit 2af868e), plus the
    /// modifiers a synthetic gesture holds (`ui.drag {alt: true}`) applied to the frame's input.
    pub fn raw_input_hook(&mut self, raw: &mut egui::RawInput) {
        arrange::track_height::bound_raw_wheel(raw);
        // While closing (#789) no press reaches anything; the closing dialog asks nothing.
        if self.closing() {
            raw.events.retain(|e| !crate::modal::opening_drops(e));
            return;
        }
        // The frame a dialog opens in takes no input (#770); queued synthetic input waits for the
        // next one.
        if self.modal_input(raw) {
            return;
        }
        if !self.synthetic.is_empty() {
            self.synthetic_grace = 6;
        }
        if self.synthetic_grace > 0 {
            self.synthetic_grace -= 1;
            raw.events.retain(|e| {
                !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } | egui::Event::PointerGone | egui::Event::MouseMoved(_))
            });
        }
        let Some(first) = self.synthetic.first().cloned() else {
            if let Some(m) = self.synthetic_mods.take() {
                raw.events.insert(0, egui::Event::ModifiersChanged(m));
            }
            return;
        };
        let take = match first {
            egui::Event::Key { pressed: true, .. } => {
                if matches!(self.synthetic.get(1), Some(egui::Event::Key { pressed: false, .. })) {
                    2
                } else {
                    1
                }
            }
            _ => 1,
        };
        let n = take.min(self.synthetic.len());
        let evs: Vec<egui::Event> = self.synthetic.drain(..n).collect();
        let mut release = false;
        for e in &evs {
            match e {
                egui::Event::PointerButton { pos, pressed, modifiers, .. } => {
                    if *pressed {
                        self.synthetic_mods = Some(*modifiers);
                    } else {
                        release = true;
                    }
                    // Keep the hover position current for widgets that check it.
                    raw.events.push(egui::Event::PointerMoved(*pos));
                }
                egui::Event::PointerMoved(pos) => raw.events.push(egui::Event::PointerMoved(*pos)),
                // A key press holds its modifiers for the frame, as a real keyboard reports them.
                egui::Event::Key { pressed, modifiers, .. } => {
                    if *pressed {
                        self.synthetic_mods = Some(*modifiers);
                    } else {
                        release = true;
                    }
                }
                _ => {}
            }
        }
        if let Some(m) = self.synthetic_mods {
            raw.events.insert(0, egui::Event::ModifiersChanged(m));
        }
        if release {
            // Held through this frame's release, then let go on the next.
            self.synthetic_mods = Some(egui::Modifiers::NONE);
        }
        raw.events.extend(evs.into_iter().filter(|e| !matches!(e, egui::Event::PointerMoved(_))));
    }

    /// The keyboard handlers of everything behind a dialog, in their order. None of them runs
    /// while a modal is open or opening (#770: `ui` asks [`crate::modal::up`] first); the frame's
    /// modal fact is brought up to date after each one that can ask for a dialog, so the handlers
    /// after it wait too.
    /// What the background key handlers hold, kept up every frame whether or not they may take
    /// new presses (#770): held auditions released when stale, a pad drag ended once no button is
    /// down. While a dialog holds the app (`modal`), every held background key or button counts as
    /// let go at once: Sampler auditions stop, a pad drag ends, step entry's held Enter or Space
    /// (and its repeating rests) is cancelled, a momentary Focus Mode (N held) ends.
    fn background_releases(&mut self, ctx: &egui::Context, modal: bool) {
        crate::sampler_panel::slices::release_held(self, ctx, modal);
        crate::sampler_panel::pad_actions::drag_release(self, ctx, modal);
        if modal {
            self.step_keyboard_cancel();
            self.keys_focus_cancel();
        }
    }

    fn background_keys(&mut self, ctx: &egui::Context) {
        type Keys = fn(&mut StudioApp, &egui::Context);
        let handlers: [Keys; 17] = [
            midi_learn::keys,     // an armed MIDI Learn takes Escape first
            finish::rename_keys,  // slice 6: a name being typed owns Escape and Enter
            tempo_edit::keys,     // the tempo and meter fields own Escape and Enter
            clip_inspector::keys, // Escape in a fade field gives its draft up
            // A Slices bench drag takes Escape first (it cancels the drag; the window stays).
            crate::sampler_panel::slices::keys,
            // An Instrument view drag takes Escape first too.
            crate::sampler_panel::instrument::keys,
            // And a Pads view pad drag (#481).
            crate::sampler_panel::pad_actions::drag_keys,
            crate::device_editor::window::keys, // 326-M: Escape closes the focused device editor
            crate::sampler_panel::pad_actions::keys,
            keys::shortcuts,               // slice 3: before the arrangement's keys
            crate::clip_editor::shortcuts, // the audio editor's, before the arrangement's too
            automation::shortcuts,         // slice 7: selected points take Delete before clips
            groups::shortcuts,
            browser::shortcuts,
            finish::shortcuts,
            menus::shortcuts,
            |app, ctx| {
                if !ctx.egui_wants_keyboard_input() && app.dialog.is_none() && shortcuts::pressed(ctx, shortcuts::Action::ToggleInfo) {
                    app.help.toggle();
                }
            },
        ];
        for keys in handlers {
            keys(self, ctx);
            self.sync_modal(ctx);
            if crate::modal::up(ctx) {
                // A dialog asked for by this handler: what the handlers hold is let go now.
                self.background_releases(ctx, true);
                return;
            }
        }
    }

    /// Lay out the whole window.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        // ADR 0018 F.2 (macOS, where the plug-in host runs on this thread): what other threads
        // queued for the plug-in main thread runs here, every frame. Nothing elsewhere.
        let _ran = transit_playback::run_plugin_main_thread_jobs();
        // As in `logic`: inside a plug-in's own nested loop, nothing here calls into plug-ins.
        let _nested = transit_playback::plugin_main_thread_nested().then(transit_dsp::host_call::enter_nested_loop);
        let ctx = ui.ctx().clone();
        // A worker that queues for it (the consolidated stems export, ADR 0018 E.8) asks for the
        // frame that runs its jobs; installed once (nothing where the host has its own thread).
        static WAKE: std::sync::Once = std::sync::Once::new();
        WAKE.call_once(|| {
            let c = ctx.clone();
            transit_playback::set_plugin_main_thread_wake(std::sync::Arc::new(move || c.request_repaint()));
        });
        theme::follow(&ctx);
        ui.set_style(ctx.global_style());
        // The Instrument view's remove question is a dialog drawn here, before the keys it holds.
        crate::sampler_panel::instrument::keyboard::confirm(self, &ctx);
        self.sync_modal(&ctx);
        let modal = crate::modal::up(&ctx) || self.closing();
        self.background_releases(&ctx, modal);
        if !modal {
            self.background_keys(&ctx);
        }
        if let Some(delay) = self.midi_learn_feed(ctx.input(|i| i.time)) {
            ctx.request_repaint_after(delay);
        }
        if self.player.is_some() {
            ctx.request_repaint_after(midi_learn::IDLE_POLL);
        }
        self.help.layout.question_marks.clear();
        menus::menu_bar(self, ui);
        arrange::track_height::boundaries(self, &ctx);
        transport::bar(self, ui);
        self.update_tick(&ctx);
        menus::status_bar(self, ui);
        browser::panel(self, ui); // slice 4: left of the panes and the arrangement
        // Slice 3: the piano roll replaces the mixer and device chain panes while it is open.
        let roll = keys::pane(self, ui);
        // The Editor tab's audio half takes the same place (ADR 0067 decision 4.1).
        let roll = roll || crate::clip_editor::pane(self, ui);
        if !roll {
            mixer::panes(self, ui);
        }
        clip_inspector::panel(self, ui, roll);
        // No device opens while transit closes (#789).
        if !self.closing() {
            splash::advance_open(self, &ctx);
        }
        if splash::update(self, &ctx) {
            splash::show(self, ui);
        } else if self.ui.mixer_full {
            mixer::show_full(self, ui);
        } else {
            arrange::show(self, ui);
        }
        import::paint(self, &ctx);
        finish::rename_field(self, &ctx);
        menus::dialogs(self, &ctx);
        finish::bounce_dialog(self, &ctx);
        bounce_in_place::dialog(self, &ctx);
        finish::history_window(self, &ctx);
        menus::recovery(self, &ctx);
        host_hang::window(self, &ctx);
        menus::shortcuts_window(self, &ctx);
        about::window(self, &ctx);
        telemetry::window(self, &ctx);
        audio_devices::window(self, &ctx);
        midi_monitor::window(self, &ctx);
        midi_learn::window(self, &ctx);
        builtin_editor::windows(self, &ctx);
        closing::dialog(self, &ctx); // #789: over the dialogs, once closing has run a moment
        arrange::track_height::boundaries(self, &ctx);
        if !ctx.input(|i| i.pointer.any_down()) {
            automation::grab::let_go(self);
        }
        help::panel(self, &ctx); // last, so it sees the control hovered in this frame
        crate::chrome::focus_ring(&ctx); // over everything, around the widget the keyboard focused
        if self.transport_active() {
            ctx.request_repaint_after(std::time::Duration::from_millis(1000 / 30));
        } else if self.main_meter.level[0] > 0.0001 {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        } else if !self.pending_shots.is_empty() || !self.synthetic.is_empty() {
            ctx.request_repaint();
        }
    }
}

/// Logs each run of frames inside a nested run loop (a hosted plug-in's popup menu or modal panel,
/// macOS) once, when it starts and when it ends, with the deferrals it caused: the evidence on a
/// real machine that the frame left the plug-ins alone meanwhile.
fn note_nested_loop(nested: bool) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    static INSIDE: AtomicBool = AtomicBool::new(false);
    static DEFERRED_AT_START: AtomicU64 = AtomicU64::new(0);
    if INSIDE.swap(nested, Ordering::Relaxed) == nested {
        return;
    }
    let deferred = transit_dsp::host_call::deferred();
    if nested {
        DEFERRED_AT_START.store(deferred, Ordering::Relaxed);
        log::info!("frames run inside a nested run loop (a plug-in's menu or dialog, a window being resized): plug-in work waits for it to end");
    } else {
        let during = deferred.saturating_sub(DEFERRED_AT_START.load(Ordering::Relaxed));
        log::info!("the nested run loop ended: {during} plug-in servicing steps were deferred meanwhile");
    }
}
