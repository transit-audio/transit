use super::*;

impl StudioApp {
    /// Adapted from `SoundApp::start_recording`: without Cycle, recording starts at the cursor
    /// (with pre-roll when it is on) and runs until Stop; it does not punch into the selection,
    /// which in this UI is usually a clicked clip. With Cycle on, it loop-records
    /// the cycle range, one take per lap, until Stop.
    /// Record: with a Player, admitted as the transport's Record request (C7); the simulated
    /// transport's (no Player; tables B) is planned here.
    pub(crate) fn start_recording(&mut self) {
        if self.player.is_some() {
            self.engine.transport_requests.push(TransportRequest::Record);
            let _ = self.admit(super::Cause::Commands);
            return;
        }
        match self.prepare_pass(false) {
            Ok(takes) => self.begin_pass(takes),
            Err((_, text)) => self.admission.note_refused(&text),
        }
    }

    /// The simulated transport's pass for `takes`: on the fly at the playhead when already
    /// playing, else from the count-in or pre-roll, or the cycle range.
    pub(crate) fn begin_pass(&mut self, takes: Vec<transit_engine::io::Take>) {
        let playing = self.is_playing();
        let (pass, play, count_in) = self.pass_plan(None, playing);
        self.plan_take(takes, pass, play, count_in);
        self.plan_recording(play, count_in);
    }

    /// Record (C7) or the Resume's restart (H2) with a Player: the pass prepared (the input
    /// taken, the recorder armed, its record-start ticket prepared, the take planned) and its start
    /// returned for the lifecycle to submit, the ticket the one the recorder or the MIDI pass
    /// holds; or the local refusal (Ta, Te, Ts) with its text, nothing left armed. `resume_at`:
    /// the take-safe locate's target; `playing`: fresh observed playback (punch or stopped start).
    pub(crate) fn prepare_record(&mut self, resume_at: Option<Samples>, playing: bool) -> (lifecycle::RecordPrep, Option<String>) {
        use lifecycle::{RecordPrep, RecordStart};
        // Record while playing is a punch in on the fly: it keeps what was played from its press
        // (ADR 0073 rule 3.13).
        self.take_press(resume_at.is_none() && playing);
        let takes = match self.prepare_pass(resume_at.is_some()) {
            Ok(takes) => takes,
            Err((prep, text)) => return (prep, Some(text)),
        };
        let (pass, play, count_in) = self.pass_plan(resume_at, playing);
        let midi_only = takes.is_empty() && self.player.as_ref().is_some_and(Player::midi_recording_prepared);
        let reader = if midi_only {
            self.player.as_ref().and_then(Player::midi_recording_reader)
        } else {
            self.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader)
        };
        self.plan_take(takes, pass, play, count_in);
        let Some(reader) = reader else {
            let text = format!("Cannot record: {}", transit_playback::PlayerError::NoPreparedRecording);
            self.status.set(&text);
            self.end_pass_capture();
            self.place_pass(None);
            return (RecordPrep::Cannot, Some(text));
        };
        let from = play.map(|(from, _, _)| from);
        let start = RecordStart { ticket: reader.ticket(), from, count_in: count_in.filter(|_| from.is_some()) };
        self.admission.pass_reader = Some(reader);
        self.admission.pass_end = None;
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
        (RecordPrep::Ready(start), None)
    }

    /// Prepare a recording pass (moved from `start_recording`): refused at half speed, with no
    /// armed track, or when arming fails, each with today's text on the status line and returned;
    /// otherwise the input is taken, the recorder armed (its record-start ticket prepared) and the
    /// takes returned. `resumed`: the pass resumes a take-safe locate (it joins the Record
    /// operation's undo step).
    pub(crate) fn prepare_pass(&mut self, resumed: bool) -> Result<Vec<transit_engine::io::Take>, (lifecycle::RecordPrep, String)> {
        use lifecycle::RecordPrep;
        // Recording runs at normal speed only: the take is placed and its laps counted at 1x
        // (#522). Refused before anything is armed; the speed is never changed for the user.
        if let Some(speed) = self.player.as_ref().map(Player::speed).filter(|s| *s != 1.0) {
            let text = record_speed_refusal(speed);
            log::warn!("recording: {text}");
            self.status.set(&text);
            return Err((RecordPrep::Cannot, text));
        }
        if !resumed {
            self.midi_transport.record_pass_pushes = None;
        }
        let armed = self.engine.session().tracks.iter().any(|t| t.mixer.record_arm);
        if !armed {
            let why = if self.engine.session().tracks.is_empty() {
                "Nothing to record on yet: add a track, then click its R button."
            } else {
                "No track is record-enabled: click the R button on the track to record."
            };
            self.status.set(why);
            self.record_hint = Some((self.last_frame.unwrap_or_default(), why.into()));
            return Err((RecordPrep::NoArmedTrack, why.into()));
        }
        // A frozen armed track refuses the pass, naming it (#25): what it recorded could not be
        // placed, and it is never left out in silence.
        if let Some(why) = transit_engine::io::frozen_refusal(&self.engine) {
            let text = format!("Cannot record: {why}");
            self.status.set(&text);
            return Err((RecordPrep::Cannot, text));
        }
        // The pass's identity, before anything is armed (ADR 0039 amendment 2026-12-08, O.4.1): a
        // pass whose identity cannot be minted does not start. A pass resumed after a locate is a
        // pass of its own, with an identity of its own.
        match self.mint_pass_id() {
            Ok(id) => self.pass_id = Some(id),
            Err(err) => {
                let text = format!("Recording could not start: {err}");
                log::warn!("recording: {text}");
                self.status.set(&text);
                return Err((RecordPrep::Cannot, text));
            }
        }
        if self.audio_armed() {
            self.ensure_input();
        }
        let takes = match self.arm_recorder() {
            Ok(takes) => takes,
            Err(err) => {
                let text = format!("Cannot record: {err}");
                self.status.set(&text);
                return Err((RecordPrep::Cannot, text));
            }
        };
        self.lost_shown = 0;
        self.engine.transport.recording = self.player.is_none();
        Ok(takes)
    }

    /// The host's one mint point of a pass identity (O.4.1): the engine's mint, or in tests the
    /// identity (or failure) injected next.
    fn mint_pass_id(&mut self) -> Result<transit_model::PassId, String> {
        #[cfg(test)]
        if let Some(next) = self.test_pass_ids.pop_front() {
            return next;
        }
        self.engine.new_pass_id().map_err(|err| err.to_string())
    }

    /// Where the pass starts and what it plays: on the fly at the playhead when already playing,
    /// else from the count-in or pre-roll, or the cycle range; at `resume_at` for a resumed pass.
    /// Returns (the pass length when loop recording, what to play, the count-in).
    #[allow(clippy::type_complexity)]
    pub(super) fn pass_plan(
        &mut self,
        resume_at: Option<Samples>,
        already_playing: bool,
    ) -> (Option<Samples>, Option<(Samples, Option<Samples>, Option<Range>)>, Option<CountIn>) {
        if let Some(at) = resume_at {
            self.record_start = at;
            self.punch = None;
            return (None, Some((at, None, self.wanted_loop())), None);
        }
        if already_playing {
            // Punch in on the fly at the current playhead.
            let at = self.position();
            self.record_start = at;
            self.punch = None;
            // Cycling already: the pass is the loop, so every lap is a take.
            // (The per-pass path cuts from the latch in whole laps, so it needs the latch at the
            // loop start; from anywhere else the takes are cut at each wrap of `take_cycle`, the
            // audio and the MIDI alike, #567.) The loop as the player loops it: floored at the
            // session start (ADR 0052 decision 7).
            let pass = self.wanted_loop().filter(|sel| at == sel.start).map(|sel| sel.len());
            return (pass, None, None);
        }
        // The cycle range as Play loops it: one that starts before the session start (a zone that
        // has gone) starts there, and one that ends at or before it is no cycle (decision 7).
        if let Some(sel) = self.wanted_loop() {
            // Cycle on: Record loops the cycle range and keeps recording lap after lap until Stop,
            // each lap its own take (Cubase, Live). Punching out at the loop end, which Cycle used to
            // do, stopped the recording at the first wrap.
            self.record_start = sel.start;
            self.punch = None;
            let count_in = self.count_in_for(sel.start);
            (Some(sel.len()), Some((sel.start, None, Some(sel))), count_in)
        } else {
            // The pre-roll starts no earlier than the session start: at bar 1 without a zone, in
            // the zone when there is one, and a cursor in the zone records from there (decision 8).
            let at = self.cursor();
            let from = crate::at_or_after_start(self.engine.session(), at - self.lead_in(at));
            self.record_start = from;
            self.punch = None;
            // The count-in clicks with the transport parked at `from`, needing no room before it.
            let count_in = self.count_in_for(from);
            (None, Some((from, None, None)), count_in)
        }
    }

    /// How long Record plays before `at`: the pre-roll when it is on. (The count-in is separate:
    /// [`StudioApp::count_in_for`].) Never before the session start.
    pub(crate) fn lead_in(&self, at: Samples) -> Samples {
        let s = self.engine.session();
        let _ = at;
        if s.edit.pre_post_roll { s.edit.pre_roll } else { 0 }
    }

    /// Remember where the armed `takes` go (split into passes of `pass` when loop recording).
    #[allow(clippy::type_complexity)]
    pub(super) fn plan_take(
        &mut self,
        takes: Vec<transit_engine::io::Take>,
        pass: Option<Samples>,
        play: Option<(Samples, Option<Samples>, Option<Range>)>,
        count_in: Option<CountIn>,
    ) {
        let rate = self.recorder.as_ref().map_or(0, |r| r.sample_rate);
        self.admission.pass_reader = None;
        self.record_clock = None;
        self.sim_laps = 0;
        // The loop this pass records under; Cycle edits made while it runs wait for its end (#81).
        self.take_cycle = self.wanted_loop();
        self.take_plan = Some(transit_engine::io::Recording {
            start: self.record_start,
            pass,
            punch: self.punch,
            rate,
            takes,
            // Named once the journal's header is written at the latch, or its writer failed
            // (O.5.3): a crash during the count-in leaves a plan that names no journal.
            midi_journal: None,
            midi_placed: false,
            // Audio takes are cut into laps by it as MIDI is (#567), and recovery reads it here.
            cycle: self.take_cycle,
            end: None,
            // The count-in reaches the take builder, so a pickup opens the clip to its start
            // (ADR 0052 decision 8); a pass without one carries `Some(0)`.
            count_in: Some(count_in.filter(|_| play.is_some()).map_or(0, |c| c.frames)),
            pass_id: self.pass_id,
            // A pass with nothing to play punches in while playing, at its latch: its take starts
            // with the player's controller state there (ADR 0069 section 4.3, S2).
            punch_in: play.is_none(),
            press: None,
            latch_id: None,
            // The takes carry the take-origin chunk: a file of this pass without a verified origin
            // never takes legacy semantics (ADR 0073 amendment 2026-12-13, part 4.3).
            press_format: self.press_pass.format,
            // The pass records MIDI: recovery never reads a plan naming no journal as "no MIDI"
            // (ADR 0073 amendment 2026-12-13, part 7.8).
            midi_expected: self.midi_journal.is_some(),
            // Its armed MIDI tracks (the journal header's tracks): recovery names them when the
            // journal cannot be read (the coordinator's R1, 2026-12-16).
            midi_tracks: if self.midi_journal.is_some() { self.midi_armed() } else { Vec::new() },
            unplaced: None,
        });
    }

    /// The simulated transport's record start (no Player): the planned take starts with the
    /// simulated count-in or at once, and its plan is autosaved.
    #[allow(clippy::type_complexity)]
    pub(super) fn plan_recording(&mut self, play: Option<(Samples, Option<Samples>, Option<Range>)>, count_in: Option<CountIn>) {
        if self.refuse_for_reopen() {
            self.admission.note_refused(&self.status.last_text());
            self.finish_recording();
            return;
        }
        if !self.sync_player_session() {
            self.refuse_while_updating();
            self.finish_recording();
            return;
        }
        if let Some((from, end, looped)) = play {
            match count_in {
                // No audio device: the same count-in, timed by the frame clock and silent.
                Some(plan) => {
                    self.sim_count_in = Some((plan.frames, (from, end, looped)));
                    self.sim_count_in_plan = Some(plan);
                    // The fixture count-in's state text, derived and arbitrated (record section 12).
                    self.show_state();
                    self.admission.note_submitted();
                }
                None => self.start_play(from, end, looped),
            }
        }
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// The pass under way for `ui.inspect` (null when none): where it starts on the timeline
    /// (`record_start`, the pre-roll start when pre-roll is on), the count-in before it as the plan
    /// carries it, and where MIDI capture began (`capture_start`): the count-in start, before bar 1
    /// too, where a take with a pickup starts (ADR 0052 decisions 8 and 12).
    pub(crate) fn recording_pass_inspect(&self) -> serde_json::Value {
        let Some(plan) = &self.take_plan else { return serde_json::Value::Null };
        let count_in = plan.count_in.unwrap_or(0).max(0);
        json!({
            "record_start": plan.start,
            "count_in": count_in,
            "capture_start": plan.start.saturating_sub(count_in),
        })
    }

    /// Is an audio track record-enabled (so the input device must be opened and armed)?
    fn audio_armed(&self) -> bool {
        self.engine.session().tracks.iter().any(|t| t.mixer.record_arm && t.kind == transit_model::TrackKind::Audio && !t.inactive)
    }

    /// The record-enabled MIDI and instrument tracks: their live input is recorded as clips.
    fn midi_armed(&self) -> Vec<TrackId> {
        self.engine.session().tracks.iter().filter(|t| t.mixer.record_arm && t.kind.is_midi() && !t.inactive).map(|t| t.id).collect()
    }

    /// Arm the input for the record-enabled tracks; a session never saved records into its
    /// autosave folder. Returns the audio takes it records; armed MIDI tracks start a capture
    /// pass that shares the audio take's record-start latch.
    fn arm_recorder(&mut self) -> Result<Vec<transit_engine::io::Take>, String> {
        let midi = self.midi_armed();
        let mut takes = Vec::new();
        self.midi_ticket = None;
        self.press_pass.format = false;
        let audio = self.audio_armed();
        // The MIDI capture is begun before any ticket of the pass is prepared (N7 judgment 4.A).
        if !midi.is_empty()
            && let Some(player) = &self.player
        {
            player.begin_midi_capture(&midi)?;
        }
        if audio || midi.is_empty() {
            takes = self.arm_audio_takes()?;
        }
        if !midi.is_empty() {
            match &self.player {
                Some(player) => {
                    let latch = if audio { self.recorder.as_ref().and_then(transit_playback::record::Recorder::start_reader) } else { None };
                    // A MIDI-only punch prepares its own pressed ticket; a mixed one shares the
                    // audio take's, which carries the press.
                    let press = if audio {
                        None
                    } else {
                        self.press_pass.take_pending().map(|p| transit_playback::record::start::Press { fallback: None, ..p })
                    };
                    player.prepare_midi_recording_pressed(midi, latch, press)?;
                    // The ticket the pass latches by: its journal's header names it (part 7).
                    self.midi_ticket = player.midi_recording_reader().map(|r| r.ticket().sequence());
                    self.midi_journal = Some(transit_engine::midi_journal::Writer::new(self.midi_journal_path()));
                }
                None if !audio => return Err("no audio device is open to record MIDI".into()),
                None => {}
            }
        }
        Ok(takes)
    }

    /// Where this pass's MIDI journal goes: beside the audio takes (the `Audio Files` of the
    /// session's folder, or its folder under the autosave root until it is saved).
    fn midi_journal_path(&self) -> std::path::PathBuf {
        let name = transit_engine::io::sanitize_name(&self.engine.session().name);
        let unsaved = self.autosave_dir.as_ref().map_or_else(std::env::temp_dir, |d| d.join(&name));
        let home = self.engine.path.as_deref().and_then(|p| std::path::Path::new(p).parent()).unwrap_or(&unsaved);
        transit_engine::midi_journal::journal_path(&home.join("Audio Files"), &self.engine.session().name)
    }

    /// Append the events and render-overrun marks (ADR 0029) of the pass the journal hasn't
    /// taken yet. Control thread; the audio side only pushes. A failure is reported once and the
    /// pass carries on.
    fn journal_midi(&mut self, take: &transit_playback::MidiTake, plan: &transit_engine::io::Recording, flush: bool) {
        // A punch's press lead on the MIDI side (ADR 0073 rule 3.13): its pieces in the plan and in
        // the journal's header, before anything is placed (rule 3.12).
        let plan = &self.plan_midi_press(take, plan);
        let (Some(journal), Some(point)) = (self.midi_journal.as_mut(), take.start) else { return };
        let s = self.engine.session();
        let latch = transit_engine::midi_journal::Latch {
            output_frame: point.output_frame,
            position: point.position.sample,
            device_rate: take.device_rate,
            session_rate: s.sample_rate.hz(),
        };
        // The loop the take runs under (`take_cycle`), not the live Cycle state: recovery cuts laps by it (#85).
        let loop_range = self.take_cycle;
        let mut plan = plan.clone();
        plan.start = point.position.sample;
        // Each armed track's shift, latched with the start and written with the header before
        // anything is placed (ADR 0073 rule 3.12): 0 until activation.
        let shifts = take.tracks.iter().map(|&track| transit_engine::take_placement::TrackShift { track, shift: 0 }).collect();
        let header = transit_engine::midi_journal::Header::new(latch, &plan, loop_range, take.tracks.clone()).with_shifts(shifts);
        // The transport identity of the latch, so recovery can tell this pass's journal from another
        // run's (ADR 0073 amendment 2026-12-13, part 7): the pass's ticket and the latch's frame.
        let header = match self.midi_ticket {
            Some(transport) => header.with_latch(transit_engine::take_placement::LatchId { transport, output_frame: point.output_frame }),
            None => header,
        };
        let from = journal.consumed().min(take.events.len());
        let records: Vec<_> = take.events[from..].iter().filter_map(journal_record).collect();
        // Render-worker overruns while the pass recorded (ADR 0029) go in as marks, never events.
        let marks = self.player.as_ref().map(transit_playback::Player::midi_recording_overruns).unwrap_or_default();
        // The live controller snapshot, once, as a record of its own (ADR 0069 section 4.3, S1).
        let held = held_of(take);
        let mut written = journal
            .snapshot(&header, &held)
            .and_then(|()| journal.append(&header, &records, take.events.len()))
            .and_then(|()| journal.mark(&header, marks));
        if flush && written.is_ok() {
            written = journal.flush();
        }
        if let Err(e) = written {
            log::warn!("MIDI journal: {e}");
            self.status.set(format!("MIDI take journal failed ({e}); the pass is still recording"));
        }
        // From the latch on (its header written) or once its writer failed, the plan names the
        // journal, and the plan autosaved from then on says so (O.5.3).
        let named = self.midi_journal.as_ref().filter(|j| j.started() || j.failed()).map(|j| j.path().to_path_buf());
        if let (Some(path), Some(plan)) = (named, self.take_plan.as_mut().filter(|p| p.midi_journal.is_none())) {
            plan.midi_journal = Some(path);
            if let Some(root) = self.autosave_dir.clone() {
                self.queue_autosave(root);
            }
        }
    }

    fn arm_audio_takes(&mut self) -> Result<Vec<transit_engine::io::Take>, String> {
        if let Some(failure) = &self.input_failure {
            return Err(format!("No audio input: {failure}"));
        }
        let name = transit_engine::io::sanitize_name(&self.engine.session().name);
        let unsaved_dir = self.autosave_dir.as_ref().map_or_else(std::env::temp_dir, |d| d.join(name));
        let Some(r) = &mut self.recorder else { return Err("no audio input device".into()) };
        // An armed input on an unavailable input path refuses, naming it (ADR 0015, amendment for
        // #431, rule 10): it would record silence, and never records another channel.
        if let Some(why) = transit_engine::io::input_refusal(&self.engine, r.channels, r.system_channel()) {
            return Err(why);
        }
        let plan = transit_engine::io::plan_takes_with(&self.engine, &unsaved_dir, r.channels, r.system_channel());
        if plan.is_empty() {
            return Err("no audio track is record-enabled".into());
        }
        // Each take's placement goes into the plan at preparation, so the first plan autosaved
        // holds it before anything is placed (ADR 0073 rule 3.12): a shift of 0 until activation.
        let takes = plan
            .iter()
            .map(|(track, inputs, path)| transit_engine::io::Take {
                placement: Some(transit_engine::take_placement::ResolvedPlacement::ZERO),
                ..transit_engine::io::Take::new(*track, path.clone(), inputs.len())
            })
            .collect();
        if let Some(player) = &self.player {
            // The take files of a punch carry the pass's identity; each take's member index is its
            // place in `plan`, the order the recovery plan lists them in.
            let origin =
                self.pass_id.map(|pass| transit_playback::record::press::PassOrigin { pass, session_rate: self.engine.session().sample_rate.hz() });
            let press = self.press_pass.take_pending();
            // Exactly the takes the recorder creates with the chunk: a pressed ticket with an origin.
            let format = press.is_some() && origin.is_some();
            player.prepare_recording_pressed(r, plan, press, origin)?;
            self.press_pass.format = format;
        } else {
            r.arm(plan)?;
        }
        Ok(takes)
    }

    /// Rebuild the provisional MIDI clip and notes of a pass under way from what the audio thread
    /// has captured so far. Control side only; with a long event list it runs every other frame.
    pub(crate) fn update_midi_live(&mut self) {
        self.observe_recording();
        let take = self.player.as_ref().and_then(Player::midi_recording_snapshot);
        #[cfg(test)]
        let take = take.or_else(|| self.finished_test_midi.clone());
        let (Some(take), Some(plan)) = (take, self.take_plan.clone()) else {
            self.midi_live = None;
            return;
        };
        self.journal_midi(&take, &plan, false);
        self.midi_live_tick = self.midi_live_tick.wrapping_add(1);
        if take.events.len() > 2_000 && self.midi_live_tick % 2 == 1 && self.midi_live.is_some() {
            return;
        }
        let Some(latch) = take.start else {
            self.midi_live = None;
            return;
        };
        let pressed = self.take_plan.as_ref().is_some_and(|p| p.press.is_some());
        let events: Vec<_> = take
            .timed(self.engine.session().sample_rate.hz())
            .iter()
            .filter(|(offset, e)| super::press::kept_before_latch(pressed, *offset, e))
            .filter_map(|(offset, e)| rec_event(*offset, e))
            .collect();
        let start = latch.position.sample;
        let now = start + self.recording_elapsed(start);
        let cut = transit_engine::midi_take::Cut { start, pass: plan.pass, punch: plan.punch, stop: now - start, count_in: plan.count_in };
        let s = self.engine.session();
        let wrap = self.take_cycle.filter(|_| plan.pass.is_none());
        let mut built = transit_engine::midi_take::build_wrapping(&s.tempo, s.sample_rate, &events, &cut, wrap);
        // After a wrap only the lap under way is drawn, from the loop start to the playhead, in
        // passes of `plan.pass` as when cut at each wrap (#634).
        let done = self.record_clock.map_or(0, |c| transit_engine::take_laps::completed(c.start, plan.pass, wrap, c.reach - c.start));
        let (start, end) = match self.record_clock.filter(|_| done > 0) {
            Some(c) => {
                let lap = usize::try_from(done).unwrap_or(0);
                built.retain(|b| b.pass == lap);
                let (_, span) = transit_engine::take_laps::live(c.start, plan.pass, wrap, c.reach - c.start);
                (span.start, span.end)
            }
            // A pickup played over the count-in (#327) starts the clip before the latch.
            None => (built.iter().map(|b| b.range.start).fold(start, Samples::min), now),
        };
        self.midi_live = Some(MidiLive { tracks: take.tracks.clone(), start, end, built });
    }

    /// Follow the transport while a pass runs: how far it has got, laps included, from the
    /// transport's own unwrapped clock ([`StudioApp::pass_clock`]), never from a frame seeing the
    /// position go back, so a slow frame or one that sees the same position laps later misses no
    /// wrap (#522).
    pub(crate) fn observe_recording(&mut self) {
        if self.take_plan.is_none() || !self.pass_clock_running() {
            return;
        }
        if let Some(now) = self.pass_clock() {
            let reach = self.record_clock.map_or(now.reach, |c| c.reach.max(now.reach));
            self.record_clock = Some(RecordClock { start: now.start, reach });
        }
    }

    /// The pass clock runs while the Player itself plays (simulated without one), not B9's pair.
    fn pass_clock_running(&self) -> bool {
        self.player.as_ref().map_or(self.engine.transport.playing, Player::is_playing)
    }

    /// Where the pass under way latched and how far it has run, unwrapped: the output frames the
    /// audio thread consumed since the latch, or the simulated transport's position plus the
    /// jumps back it made at its wraps. `None` before the latch.
    fn pass_clock(&self) -> Option<RecordClock> {
        let Some(p) = &self.player else {
            return Some(RecordClock { start: self.record_start, reach: self.engine.transport.position.saturating_add(self.sim_laps) });
        };
        let latch = self.pass_latch()?;
        let since = p.samples_since(latch, self.engine.session().sample_rate.hz())?;
        Some(RecordClock { start: latch.position.sample, reach: latch.position.sample.saturating_add(since.max(0)) })
    }

    /// The applied latch of the pass under way (the audio take's, else the MIDI pass's: they share
    /// one), `None` before it latched or with no Player.
    fn pass_latch(&self) -> Option<transit_playback::record::start::Point> {
        let p = self.player.as_ref()?;
        self.recorder.as_ref().and_then(transit_playback::record::Recorder::applied_start).or_else(|| p.midi_recording_latch())
    }

    /// The record-off that ended a pass while playback continued was applied at output frame
    /// `frame` (its receipt, ADR 0069 section 1.5): the pass's end, latch-relative in session
    /// samples by the conversion the pass clock uses. Only for the pass under way, whose record
    /// start is `ticket`: a receipt naming another pass's ticket never sets this pass's end.
    pub(crate) fn note_record_off_applied(&mut self, ticket: transit_playback::record::start::Ticket, frame: u64) {
        if self.admission.pass_reader.as_ref().map(transit_playback::record::start::Reader::ticket) != Some(ticket) {
            return;
        }
        let (Some(p), Some(latch)) = (&self.player, self.pass_latch()) else { return };
        self.admission.pass_end = p.samples_to(latch, frame, self.engine.session().sample_rate.hz()).map(|end| end.max(1));
    }

    /// Where the pass under way latched and how far it has run, laps included, as of now: the
    /// frame's [`StudioApp::observe_recording`] ran before the transport moved this frame, so a
    /// drawing reads the clock again, never behind what it has already seen (#634).
    pub(crate) fn live_clock(&self) -> Option<RecordClock> {
        let now = if self.pass_clock_running() { self.pass_clock() } else { None };
        match (self.record_clock, now) {
            (Some(seen), Some(now)) => Some(RecordClock { start: now.start, reach: seen.reach.max(now.reach) }),
            (seen, now) => now.or(seen),
        }
    }

    /// Samples from the latch `start` to where the pass has got to, laps included. Never the
    /// position at Stop: that wrapped back into the loop, or is the edit cursor once stopped.
    fn recording_elapsed(&self, start: Samples) -> Samples {
        self.record_clock.map_or(0, |c| (c.reach - start).max(0))
    }

    /// The simulated transport's finalization (no Player: no record-off to submit). With a Player
    /// the pass is finalized by the lifecycle (`FinishPass`, through the Player port).
    pub(super) fn finish_recording(&mut self) {
        self.end_pass_capture();
        self.place_pass(None);
    }

    /// The pass's capture ends on the host side (moved unchanged from `finish_recording`): the clock
    /// observed a last time, the live MIDI drawing dropped, the simulated recording flag cleared.
    /// Callers: `finish_recording`.
    pub(super) fn end_pass_capture(&mut self) {
        self.observe_recording();
        self.midi_live = None;
        if self.player.is_none() {
            self.engine.transport.recording = false;
        }
        #[cfg(test)]
        if std::mem::take(&mut self.test_fault_before_record_off)
            && let Some(p) = &self.player
        {
            p.fault_runtime();
        }
    }

    /// The pass's take is finalized and placed (moved unchanged from `finish_recording`, after its
    /// record-off): the recorder's take finished, the MIDI pass collected, the clips placed and
    /// reported, the journal handed on. `count_in`: the count-in the pass phase carried (B10), for
    /// the plan fallback. Callers: `finish_recording`, the Player port.
    pub(super) fn place_pass(&mut self, count_in: Option<CountIn>) {
        // The MIDI pass's press evidence is frozen into the plan while its reader is alive, before
        // the audio is finalized and the MIDI pass is taken (N7 judgment 4.C): a Stop before any
        // live journal update still journals and places the press.
        if let (Some(take), Some(plan)) = (self.player.as_ref().and_then(Player::midi_recording_snapshot), self.take_plan.clone()) {
            self.plan_midi_press(&take, &plan);
        }
        // Option B (B3): the MIDI pass's ticket, watched from its placement on.
        let watched = self.player.as_ref().and_then(Player::midi_recording_reader);
        let plan = self.take_plan.take();
        let pass_id = self.pass_id.take();
        // What the engine says while this pass is placed; the lap notes among it end the status line.
        let said = self.lap_mark();
        // The MIDI pass is collected and its journal flushed before the audio take writer is
        // joined (N7(a)): a writer blocked in a disk write never holds back the MIDI played since
        // the last live journal update, and the drain survives a failing audio finalization. The
        // final journal update reads only what the plan holds before `finish` (its start is the
        // MIDI latch; the audio's press decision and lead never enter the header).
        let midi = self.player.as_ref().and_then(Player::finish_midi_recording);
        #[cfg(test)]
        let midi = midi.or_else(|| self.finished_test_midi.take());
        let mut plan = plan.unwrap_or_else(|| transit_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            rate: 0,
            takes: Vec::new(),
            midi_journal: None,
            midi_placed: false,
            cycle: self.take_cycle,
            end: None,
            count_in: Some(count_in.or(self.sim_count_in_plan).map_or(0, |c| c.frames)),
            pass_id,
            punch_in: false,
            press: None,
            latch_id: None,
            press_format: false,
            midi_expected: false,
            midi_tracks: Vec::new(),
            unplaced: None,
        });
        let mut journal = self.midi_journal.take();
        if let Some(midi) = &midi {
            // Whatever the last frame hadn't journaled reaches the file before the pass is placed:
            // a crash while placing still leaves the whole pass.
            self.midi_journal = journal.take();
            self.journal_midi(midi, &plan, true);
            journal = self.midi_journal.take();
            // The last append may be the one that wrote the header (O.5.3).
            if let Some(j) = journal.as_ref().filter(|j| plan.midi_journal.is_none() && (j.started() || j.failed())) {
                plan.midi_journal = Some(j.path().to_path_buf());
            }
        }
        #[cfg(test)]
        if let Some(hook) = self.test_at_writer_join.take() {
            hook(self);
        }
        let finished = self.recorder.as_mut().filter(|r| r.has_pending_take()).map(transit_playback::record::Recorder::finish);
        // Tests substitute only the device's finished files; placement and stop ordering stay real.
        #[cfg(test)]
        let finished = finished.or_else(|| self.finished_test_takes.take());
        // A refused start (option (b)): what became of its captured audio, collected with the take.
        let refused = self.recorder.as_mut().and_then(transit_playback::record::Recorder::take_unplaced);
        #[cfg(test)]
        let refused = refused.or_else(|| self.finished_test_refused.take());
        #[cfg(test)]
        if finished.is_some() && self.test_approximate_at_finish {
            self.test_approximate_start = true;
        }
        // Read after `finish`: the take writer's finalization can still place the start and mark it
        // approximate (a placement that waited for the input clock, or a moved start, #587).
        let approximate = self.pass_approximate();
        // A start the take writer could not place on the captured audio (#846): the take files hold
        // every captured frame and the pass is kept whole, not placed, with the reason.
        let unplaced = finished.is_some().then(|| self.recorder.as_ref().and_then(transit_playback::record::Recorder::unplaced)).flatten();
        #[cfg(test)]
        let unplaced = unplaced.or_else(|| self.finished_test_unplaced.take());
        // A start before the retained input (#429): both clocks' figures, so a tester's log tells
        // which clock disagrees (the applied start survives `finish`).
        if let Some(why) = unplaced.as_deref().filter(|why| why.contains(transit_playback::record::start::OUTSIDE_HISTORY))
            && let Some(r) = self.recorder.as_mut()
        {
            let output = self.player.as_ref().map(|p| (p.clock_report(), p.output_latency));
            log::warn!("recording: {why}: {}", r.start_figures(output.and_then(|o| o.0), output.and_then(|o| o.1)));
        }
        if finished.is_none() && midi.is_none() {
            if let Some(journal) = journal {
                journal.discard();
            }
            return;
        }
        let audio = finished.is_some();
        // The press lead the take file holds, as its writer finished (ADR 0073 rule 3.13).
        if audio {
            self.plan_press_lead(&mut plan);
        }
        // The mark travels with the pass: Stop and any later recovery keep it not placed (#846).
        plan.unplaced = unplaced;
        // The audio take and the MIDI pass share one latch; either's applied start is the real one.
        let latch = finished
            .is_some()
            .then(|| self.recorder.as_ref().and_then(transit_playback::record::Recorder::applied_start))
            .flatten()
            .or_else(|| midi.as_ref().and_then(|m| m.start));
        if let Some(point) = latch {
            plan.start = point.position.sample;
            self.record_start = plan.start;
        }
        self.punch = None;
        self.autosaved_rev = 0;
        let tracked = self.record_clock.take();
        // A pass punched out while playback continued ends at its record-off's applied frame
        // (ADR 0069 section 1.5), whatever the clock, the take files or the MIDI captured since.
        let applied = self.admission.pass_end.take();
        let end = applied.map_or_else(|| tracked.map_or(self.engine.transport.position, |c| c.reach), |e| plan.start.saturating_add(e));
        // The pass's end, once for every track, audio and MIDI, so they all decide from it whether
        // the transport wrapped (#567). Stop, the take files and the last MIDI event,
        // whichever is furthest; the applied frame alone for a pass punched out.
        let rate = self.engine.session().sample_rate.hz();
        // Each take from its origin on (ADR 0073 rule 3.3), as crash recovery's end counts it.
        let files =
            finished.as_ref().map(|(takes, _)| transit_engine::io::audio_end(&self.engine, &plan, takes.iter().map(|(t, p)| (*t, p.as_path()))));
        let played = midi.as_ref().and_then(|m| m.timed(rate).iter().map(|(offset, _)| offset.saturating_add(1)).max());
        plan.end = Some(applied.unwrap_or_else(|| [Some(end - plan.start), files.flatten(), played].into_iter().flatten().fold(1, Samples::max)));
        let pushes = self.engine.undo_pushes();
        // The placement's report, built here and said once at the end (tables E).
        let mut report = String::new();
        let mut events: Vec<_> = midi
            .as_ref()
            .map(|m| {
                m.timed(rate)
                    .iter()
                    .filter(|(offset, e)| super::press::kept_before_latch(plan.press.is_some(), *offset, e))
                    .filter_map(|(offset, e)| rec_event(*offset, e))
                    .collect()
            })
            .unwrap_or_default();
        // The MIDI cut and the audio cut use the one end: what was stamped at or after it lies
        // past the punch-out (ADR 0069 section 1.5).
        if let Some(applied) = applied {
            events.retain(|e| e.offset < applied);
        }
        // The live controller snapshot of the pass's tracks, read at a punch edge (S2).
        let held = midi.as_ref().map(held_of).unwrap_or_default();
        let midi_end = match applied {
            Some(_) => end,
            None => tracked.map_or_else(|| self.position().max(plan.start), |c| c.reach.max(plan.start)),
        };
        let (takes, problem) = finished.unwrap_or((Vec::new(), None));
        let new_take = self.takes_over(&plan, &takes, end);
        // The audio and the MIDI are numbered as one pass, from the session before either is
        // placed (ADR 0039 amendment, B.5).
        // Each armed MIDI track's shift, 0 until activation, as the journal header writes them
        // (ADR 0073 rule 3.12): placement reads the same shifts, and the press's loss is said of
        // every armed track, also one that built no clip (review finding 1).
        let shifts: Vec<transit_engine::take_placement::TrackShift> = midi
            .as_ref()
            .map(|m| m.tracks.iter().map(|&track| transit_engine::take_placement::TrackShift { track, shift: 0 }).collect())
            .unwrap_or_default();
        let midi_pass = midi.as_ref().map(|_| transit_engine::io::MidiPass {
            shifts: transit_engine::take_placement::Shifts(&shifts),
            plan: &plan,
            events: &events,
            stop: midi_end - plan.start,
            wrap: self.take_cycle,
            held: &held,
        });
        let pass = transit_engine::io::place_pass(&mut self.engine, &plan, takes, true, midi_pass);
        // An interruption the audio thread already marked is said with this pass's outcomes; one
        // marked later, at the pass's receipts (B3).
        if let (Some(reader), Some(m)) = (watched, midi.as_ref().filter(|m| m.start.is_some())) {
            self.watch_press(reader, m.tracks.clone(), plan.pass_id, plan.press.as_ref().is_some_and(|p| p.press_lost));
        }
        let mut placed = Vec::new();
        // The audio sentence names its clips (not a loop pass's bare take count, which the MIDI
        // sentence says again with its tracks).
        let mut audio_named = false;
        // What this pass has lost or left out, kept for a refusal's report (R2).
        let mut warnings: Vec<String> = Vec::new();
        // A refused start placed no audio: its own note says so (below), not "No audio clips placed".
        if audio && !(refused.is_some() && pass.audio.is_empty()) {
            audio_named = self.report_takes(&mut report, &plan, &pass.audio, &new_take, pass.audio_takes);
            placed.extend(pass.audio.iter().copied());
            if let Some(p) = &problem {
                log::warn!("recording: {p}");
                report = format!("{report} ({p})");
                warnings.push(format!("({p})"));
            }
        }
        if let Some(midi) = &midi {
            let ids = match &pass.midi {
                transit_engine::io::MidiOutcome::Placed(ids) => ids.clone(),
                transit_engine::io::MidiOutcome::Empty | transit_engine::io::MidiOutcome::Refused => Vec::new(),
            };
            // The MIDI part is its own sentence after the audio one when that names its clips (a
            // mixed pass names both its audio and its MIDI clips, N7).
            if audio_named {
                let mut midi_report = String::new();
                self.report_midi_pass(&mut midi_report, &plan, midi, &events, &ids, pass.midi_takes);
                if !midi_report.is_empty() {
                    report = append_note(&report, ". ", &midi_report);
                }
            } else if audio && !pass.audio.is_empty() {
                // A loop pass's audio sentence is its bare take count: a mixed one is one sentence
                // naming its audio tracks, then its MIDI part, never the count sentence twice
                // ("Recorded 2 takes on Vox and 2 takes (3 notes) on Keys", review delta2 C).
                let mut midi_report = String::new();
                self.report_midi_pass(&mut midi_report, &plan, midi, &events, &ids, pass.midi_takes);
                report = format!("{report} on {}", self.track_names_of(&pass.audio).join(", "));
                if let Some(rest) = midi_report.strip_prefix("Recorded ") {
                    report = format!("{report} and {rest}");
                } else if !midi_report.is_empty() {
                    report = append_note(&report, "; ", &midi_report);
                }
            } else {
                self.report_midi_pass(&mut report, &plan, midi, &events, &ids, pass.midi_takes);
            }
            placed.extend(ids);
        }
        // The audio's problem is never overwritten: a MIDI report that rewrote the report (or an
        // audio sentence not said) leaves it to be said here.
        if let (true, Some(p)) = (audio, &problem)
            && !report.contains(&format!("({p})"))
        {
            if !warnings.contains(&format!("({p})")) {
                log::warn!("recording: {p}");
                warnings.push(format!("({p})"));
            }
            report = format!("{report} ({p})");
        }
        if let Some(why) = &pass.refused {
            // A refused pass places nothing: its report says so, and the pass, its take files and
            // its journal, stays recoverable on its own (A.4).
            let journal = match journal {
                Some(j) if pass.midi != transit_engine::io::MidiOutcome::Refused => {
                    j.discard();
                    None
                }
                j => j,
            };
            // A refusal adds to the report and never replaces it (R2; review delta2 6.2, delta4
            // section 5 A and B): every warning already prepared for the pass follows the refusal.
            if let Some(midi) = &midi {
                warnings.extend(self.midi_warnings(&plan, midi, &events));
            }
            report = refused_report(why, &warnings);
            if let Err(not_stored) = self.retain_refused(journal, &plan) {
                log::warn!("recording: {not_stored}");
                report = format!("{report} {not_stored}");
            }
        } else if let Some(journal) = journal {
            if midi.is_some() {
                self.hold_journal(journal, &plan);
            } else {
                journal.discard();
            }
        }
        // `place_pass` already makes the pass, audio and MIDI, one "Record" step (it counts as one
        // push); this only folds in a step something else pushed while it was placed.
        // A refused squash (ADR 0028 decision 19) leaves those steps separate: the pass is then
        // not one step, so it is not folded with an adjacent pass either.
        let mut one_step = true;
        if let Ok(added) = usize::try_from(self.engine.undo_pushes() - pushes)
            && added > 1
        {
            one_step = self.engine.squash_undo(added, "Record").is_ok();
        }
        // Adjacent locate-separated passes belong to the same Record operation. Never fold
        // unrelated edits made between passes into that operation.
        if self.engine.undo_pushes() > pushes {
            if one_step && self.midi_transport.record_pass_pushes == Some(pushes) {
                let _ = self.engine.squash_undo(2, "Record");
            }
            // A take-safe locate (StopPending Resume) resumes the operation; anything else ends it.
            let resuming = matches!(self.lifecycle.phase, lifecycle::TransportPhase::StopPending { then: lifecycle::AfterStop::Resume(_) })
                || self.midi_transport.sim_resume.is_some();
            self.midi_transport.record_pass_pushes = (one_step && resuming).then(|| self.engine.undo_pushes());
        }
        // Every take's start outcome is recorded (the log, which Diagnostics shows) and said
        // through the recording notices (the recording-start merge ruling of 2026-12-17, one
        // outcome, one report): an estimated start once per opened input on each track, an
        // unplaced one every time, each kept file once, by its path.
        use transit_engine::recording_notice::{Reason, Said};
        let mut outcomes: Vec<Said> = Vec::new();
        if audio && approximate {
            self.telemetry.approximate_takes += 1;
            let tracks = self.clip_track_names(&pass.audio);
            self.record_start_outcome(format!("Estimated on {} from the audio device's timing", tracks.join(", ")));
            let opening = self.input_opening();
            if opening.is_none() || self.estimated_said.0 != opening {
                self.estimated_said = (opening, Vec::new());
            }
            for track in self.clip_tracks(&pass.audio) {
                if opening.is_none() || !self.estimated_said.1.contains(&track) {
                    self.estimated_said.1.push(track);
                    outcomes.push(Said::new(track, Reason::StartEstimated));
                }
            }
        } else if audio && refused.is_none() && !pass.audio.is_empty() {
            let tracks = self.clip_track_names(&pass.audio);
            self.record_start_outcome(format!("Exact on {}", tracks.join(", ")));
        }
        if let Some(unplaced) = &refused {
            // Listed (never placed, never retried), and each kept file said once, by its path.
            let kept: Vec<std::path::PathBuf> = unplaced.kept.iter().map(|(_, path)| path.clone()).collect();
            transit_engine::io::list_refused_start(&mut self.engine, &kept, &unplaced.reason);
            self.record_start_outcome(format!("Unplaced: {}", unplaced.reason));
            outcomes.extend(unplaced.kept.iter().map(|(track, path)| Said::new(*track, Reason::Unplaced(path.clone())).of_file(path)));
        }
        self.engine.say_recording_outcomes(plan.pass_id, &outcomes);
        self.show_pickups(&placed, plan.start);
        self.report_lap_notes(&mut report, said);
        if let Some(unplaced) = &refused {
            // The landed refused-pass shape: the refusal FIRST, then what the lap notes put before
            // the report (each kept path, once) and the report itself with every warning prepared
            // for the pass (the MIDI report's, the audio's problem); placed after the lap notes,
            // which prepend.
            let midi_placed = matches!(&pass.midi, transit_engine::io::MidiOutcome::Placed(ids) if !ids.is_empty());
            let refusal = refused_start_note(unplaced, midi_placed);
            report = if report.is_empty() { refusal } else { format!("{refusal} {report}") };
        }
        if !report.is_empty() {
            self.status.set(report.as_str());
        }
        self.pass_report = Some(report);
    }

    /// #707: a take whose count-in pickups start it before where recording began, and before the
    /// view's left edge, scrolls the view back to its start, so what was played during the
    /// count-in is in sight (the playhead never passed it). The take that makes the pre-count zone
    /// and later ones alike; a take that starts at its record start leaves the view as the playhead
    /// paged it.
    fn show_pickups(&mut self, placed: &[transit_model::ClipId], record_start: Samples) {
        let s = self.engine.session_arc();
        // A take of an earlier lap lives on a playlist that is not the active one.
        let first =
            s.tracks.iter().flat_map(|t| t.playlists.iter()).flat_map(|p| p.clips.iter()).filter(|c| placed.contains(&c.id)).map(|c| c.start).min();
        if let Some(first) = first
            && first < record_start
        {
            self.scroll_back_to(first);
        }
    }

    /// Where the engine's messages and its count of short last laps stand before a placement, for
    /// [`StudioApp::report_lap_notes`] after it.
    pub(crate) fn lap_mark(&self) -> LapMark {
        LapMark { messages: self.engine.message_pushes(), short: self.engine.short_laps(), notices: self.engine.notices().mark() }
    }

    /// End `report` with what the engine said, since `mark`, about laps of this pass that
    /// are not a take of their own (#522, #634) and about recorded MIDI events no tick can sound (#808), after the placement reports: a final take past the
    /// lap limit, said once, and each last lap too short to be a take with the file that keeps it.
    /// More than two such files, or any whose note the engine's 100-message list no longer holds,
    /// are given as their exact count (the engine counts them as it places) and the log. The
    /// engine logged each note. Stop and crash recovery both end their report with it.
    pub(crate) fn report_lap_notes(&mut self, report: &mut String, mark: LapMark) {
        use transit_engine::midi_take::is_unplayable_note;
        use transit_engine::take_laps::{OVER_LIMIT_NOTE, SHORT_LAP_NOTE};
        let files = self.engine.short_laps().saturating_sub(mark.short);
        let said = self.engine.messages_since(mark.messages);
        let mut notes: Vec<String> = Vec::new();
        for m in said.iter().filter(|m| m.starts_with(OVER_LIMIT_NOTE)).map(|m| m.trim_end_matches('.').to_string()) {
            if !notes.contains(&m) {
                notes.push(m);
            }
        }
        // A recorded event no tick of its clip can sound (#808): kept in the clip, said here so the
        // musician who loses the sound hears of it, once, after the lap-limit note.
        for m in said.iter().filter(|m| is_unplayable_note(m)).map(|m| m.trim_end_matches('.').to_string()) {
            if !notes.contains(&m) {
                notes.push(m);
            }
        }
        let short: Vec<String> = said.iter().filter(|m| m.starts_with(SHORT_LAP_NOTE)).map(|m| m.trim_end_matches('.').to_string()).collect();
        // This pass's recording outcomes (ADR 0073 amendment 2026-12-13, part 5, and part 7.7's
        // MIDI press loss), each take's its own notice with its track (the recording-notice
        // rulings of 2026-12-15), said from their grouped view: one sentence per outcome, worst
        // first, the outcome and then the tracks it happened on ("The beginning of this recording
        // was unavailable. ... Tracks: Bass, Keys"; past three tracks "Bass, Keys and 7 more"),
        // each reason once. Known limit (review finding 2): very long track names in a narrow
        // window can still push names past the bar's edge; the outcome itself comes first, and the
        // notice surface (a separate job) is where every name is shown in full.
        // They LEAD the report, so no width hides a loss or an estimate. A take kept unplaced is
        // one of them, with its path, at Stop as at recovery (review finding 4: never left out
        // because another take of the pass was placed); the complete message, every track with
        // its reason, is `transit_engine::notice::report`.
        let events: Vec<&transit_engine::notice::Event> =
            self.engine.notices().since(mark.notices).filter(|e| transit_engine::recording_notice::is_recording(e)).collect();
        let groups = transit_engine::notice::grouped(events.iter().copied());
        let outcomes: Vec<String> = groups
            .iter()
            .map(|g| {
                let mut reasons: Vec<&str> = Vec::new();
                for r in g.events.iter().map(|e| e.reason.trim_end_matches('.')) {
                    if !reasons.contains(&r) {
                        reasons.push(r);
                    }
                }
                // The outcome first, then whom (review finding 2): a clipped status bar shows
                // what went wrong before the names.
                let tracks = g.subjects().iter().all(|(s, _)| matches!(s, transit_engine::notice::Subject::Track { .. }));
                let label = match (tracks, g.subjects().len() > 1) {
                    (true, false) => "Track",
                    (true, true) => "Tracks",
                    (false, false) => "Recording",
                    (false, true) => "Recordings",
                };
                format!("{}. {label}: {}", reasons.join(". "), transit_engine::notice::subjects_text(g))
            })
            .collect();
        if files > 2 || u64::try_from(short.len()).unwrap_or(u64::MAX) != files {
            notes.push(format!("{SHORT_LAP_NOTE}: {files} take files keep such a lap (see the log)"));
        } else {
            notes.extend(short);
        }
        if !notes.is_empty() {
            *report = append_note(report, ". ", &format!("{}.", notes.join(". ")));
        }
        // The complete message (every track with its reason), once per pass, to the log the
        // status line's sentences already go to (`transit.log`, which Help > Debug Logging names
        // and Copy diagnostics ends with), so "and 10 more" can be looked up (review finding 3;
        // interim until the notice surface exists).
        if !events.is_empty() {
            write_full_report(&transit_engine::notice::report(events.iter().copied()));
        }
        if !outcomes.is_empty() {
            let lead = outcomes.join(". ");
            *report = if report.is_empty() { format!("{lead}.") } else { format!("{lead}. {report}") };
        }
    }

    /// Test only: the complete messages written so far on this thread, taken.
    #[cfg(test)]
    pub(crate) fn take_full_reports() -> Vec<String> {
        FULL_REPORTS.with(|r| std::mem::take(&mut *r.borrow_mut()))
    }

    /// The most laps a cycle recording pass records ([`transit_engine::take_laps::MAX_LAPS`]);
    /// tests set a small one.
    fn lap_limit(&self) -> Samples {
        #[cfg(test)]
        if let Some(n) = self.test_lap_limit {
            return n;
        }
        transit_engine::take_laps::MAX_LAPS
    }

    /// #522: end a cycle recording once its pass has completed the lap limit, as Record pressed
    /// again does (the transport stops and the takes are placed), so every lap is a take and
    /// nothing is left out. Control side, once a frame after the pass's clock has followed the
    /// transport: completed laps are counted from the pass's unwrapped clock as the take cut counts
    /// them ([`transit_engine::take_laps::completed`]), so a slow frame stops it late by at most
    /// that frame, never a lap. Whatever the pass recorded after the last wrap is its final, partial lap, a take or a short lap said at Stop like at any Stop.
    pub(crate) fn end_recording_at_lap_limit(&mut self) {
        let (Some(plan), Some(cycle), Some(clock)) = (&self.take_plan, self.take_cycle, self.record_clock) else { return };
        let wrap = plan.pass.is_none().then_some(cycle);
        let limit = self.lap_limit();
        if transit_engine::take_laps::completed(clock.start, plan.pass, wrap, clock.reach - clock.start) < limit {
            return;
        }
        self.pass_report = None;
        if self.player.is_some() {
            // T1: in Recording, Stop first, the pass finalized, the deferred commands discarded.
            let outer = std::mem::replace(&mut self.admission.active, true);
            self.lifecycle_admit(lifecycle::Event::LapLimit, None);
            self.admission.active = outer;
            if !matches!(self.lifecycle.phase, lifecycle::TransportPhase::StopPending { .. }) {
                return;
            }
        } else {
            self.stop_play();
        }
        let note = format!("Cycle recording ended at its limit of {limit} laps; press Record to continue");
        log::warn!("recording: {note}");
        // The lap limit's own Note: the placement's report (if any) and the note, never read from
        // the status line (tables E).
        let report = self.pass_report.take().unwrap_or_default();
        self.status.set(append_note(&report, ". ", &format!("{note}.")));
    }

    /// Design commit 14: once a started audio pass's input placement has been pending for
    /// [`PLACEMENT_PENDING_AFTER`] (the watchdogs' clock), the status line says
    /// [`PLACEMENT_PENDING`]; the notice goes when the placement is decided (or the pass ends)
    /// unless something else has been said since. No promise is made about when it decides.
    pub(crate) fn watch_placement(&mut self, recording: bool, now: std::time::Instant) {
        let pending = recording && self.placement_pending();
        match self.placement_pending_since {
            None if pending => self.placement_pending_since = Some((now, false)),
            Some((since, false)) if pending && now.saturating_duration_since(since) >= PLACEMENT_PENDING_AFTER => {
                self.status.set(PLACEMENT_PENDING);
                self.placement_pending_since = Some((since, true));
            }
            Some((_, shown)) if !pending => {
                if shown && self.status.shown() == PLACEMENT_PENDING {
                    self.status.clear();
                }
                self.placement_pending_since = None;
            }
            _ => {}
        }
    }

    /// Whether the recorder's started take waits for its input placement.
    fn placement_pending(&self) -> bool {
        #[cfg(test)]
        if let Some(pending) = self.test_placement_pending {
            return pending;
        }
        self.recorder.as_ref().is_some_and(transit_playback::record::Recorder::placement_pending)
    }

    /// The opened input's identity (`Recorder::opening`), when an input is open.
    fn input_opening(&self) -> Option<u64> {
        #[cfg(test)]
        if self.test_input_opening.is_some() {
            return self.test_input_opening;
        }
        self.recorder.as_ref().map(transit_playback::record::Recorder::opening)
    }

    /// The tracks holding `clips`, each once, in order.
    fn clip_tracks(&self, clips: &[transit_model::ClipId]) -> Vec<TrackId> {
        let s = self.engine.session_arc();
        let mut tracks: Vec<TrackId> = Vec::new();
        for (t, _) in clips.iter().filter_map(|id| s.find_clip(*id)) {
            if !tracks.contains(&t) {
                tracks.push(t);
            }
        }
        tracks
    }

    /// The names of the tracks holding `clips`, each once, in order.
    fn clip_track_names(&self, clips: &[transit_model::ClipId]) -> Vec<String> {
        let s = self.engine.session_arc();
        let mut tracks: Vec<String> = Vec::new();
        for (t, _) in clips.iter().filter_map(|id| s.find_clip(*id)) {
            if let Some(tr) = s.track(t)
                && !tracks.contains(&tr.name)
            {
                tracks.push(tr.name.clone());
            }
        }
        tracks
    }

    /// Record one take's start outcome where a report finds it afterwards: the log (Diagnostics
    /// shows its tail; an estimated start's basis is the line the recorder logged before it).
    fn record_start_outcome(&mut self, outcome: String) {
        log::info!("recording: take start {outcome}");
        #[cfg(test)]
        self.start_outcomes.push(outcome);
    }

    /// Did this pass start without a validated audio device clock (see
    /// `Recorder::start_approximate`)?
    fn pass_approximate(&self) -> bool {
        #[cfg(test)]
        if self.test_approximate_start {
            return true;
        }
        self.recorder.as_ref().is_some_and(transit_playback::record::Recorder::start_approximate)
    }

    /// The report after a finished MIDI pass placed `ids` (one clip per armed track, per lap when
    /// cut into laps, or the clip a take merged into; none: nothing played or the pass was refused)
    /// as `takes` takes (B.7).
    fn report_midi_pass(
        &mut self,
        report: &mut String,
        plan: &transit_engine::io::Recording,
        midi: &transit_playback::MidiTake,
        events: &[transit_engine::midi_take::RecEvent],
        ids: &[transit_model::ClipId],
        takes: usize,
    ) {
        if midi.dropped > 0 {
            *report = format!("{}: the capture queue was full", events_lost(midi.dropped, true));
        }
        self.report_midi_take(report, midi, ids, takes);
        // Notes played before the count-in started are not in the take: said, never silent.
        let early = transit_engine::midi_take::played_before_count_in(plan, events);
        if early > 0 {
            *report = append_note(report, "; ", &before_count_in_note(early));
        }
        // Never expected (the snapshot queue holds every controller value the player keeps), but
        // never silent, and told apart from lost events (ADR 0069 section 4.3, S1).
        let lost = self.player.as_ref().map_or(0, transit_playback::Player::midi_held_lost);
        if lost > 0 {
            let n = usize::try_from(lost).unwrap_or(usize::MAX);
            let note = format!("{} held when the take started not kept: the controller snapshot queue was full", counted(n, "controller value"));
            *report = append_note(report, "; ", &note);
        }
    }

    /// The warnings a MIDI pass's report carries whatever becomes of the pass (R2): the events its
    /// capture dropped, the notes played before its count-in, controller values not kept.
    fn midi_warnings(
        &self,
        plan: &transit_engine::io::Recording,
        midi: &transit_playback::MidiTake,
        events: &[transit_engine::midi_take::RecEvent],
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        if midi.dropped > 0 {
            warnings.push(format!("{}: the capture queue was full.", events_lost(midi.dropped, true)));
        }
        let early = transit_engine::midi_take::played_before_count_in(plan, events);
        if early > 0 {
            warnings.push(format!("{}.", before_count_in_note(early)));
        }
        let lost = self.player.as_ref().map_or(0, transit_playback::Player::midi_held_lost);
        if lost > 0 {
            let n = usize::try_from(lost).unwrap_or(usize::MAX);
            warnings.push(format!("{} held when the take started not kept: the controller snapshot queue was full.", counted(n, "controller value")));
        }
        warnings
    }

    /// The report, selection and take lanes after a MIDI pass placed `ids` (none: nothing played).
    fn report_midi_take(&mut self, report: &mut String, midi: &transit_playback::MidiTake, ids: &[transit_model::ClipId], takes: usize) {
        if ids.is_empty() {
            if midi.dropped == 0 && midi.start.is_some() && !midi.tracks.is_empty() {
                *report = "Recorded no MIDI notes".into();
            }
            return;
        }
        let s = self.engine.session_arc();
        // A take of an earlier lap lives on a playlist that is not the active one.
        let placed: Vec<(TrackId, &transit_model::Clip)> = ids
            .iter()
            .filter_map(|id| s.tracks.iter().find_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter()).find(|c| c.id == *id).map(|c| (t.id, c))))
            .collect();
        let mut names: Vec<String> = Vec::new();
        let mut lanes: Vec<TrackId> = Vec::new();
        for (t, _) in &placed {
            if !lanes.contains(t) {
                lanes.push(*t);
                if let Some(tr) = s.track(*t) {
                    names.push(tr.name.clone());
                }
            }
        }
        let notes: usize =
            placed.iter().map(|(_, c)| if let transit_model::ClipContent::Midi { sequence } = &c.content { sequence.notes.len() } else { 0 }).sum();
        // The pass's takes: the distinct laps its new clips came from, across every track (B.7).
        let passes = takes;
        if passes > 1 {
            self.show_new_takes(ids);
        }
        let status = if passes > 1 {
            format!("Recorded {passes} takes ({}) on {}", counted(notes, "note"), names.join(", "))
        } else {
            format!("Recorded {} MIDI clip{} ({}) on {}", ids.len(), if ids.len() == 1 { "" } else { "s" }, counted(notes, "note"), names.join(", "))
        };
        *report = if midi.dropped > 0 { format!("{status}; {}", events_lost(midi.dropped, false)) } else { status };
        let clips: Vec<u64> = ids.iter().map(|c| c.0).collect();
        let _ = self.run("edit.select", json!({"clips": clips}));
        if let Some((t, _)) = ids.first().and_then(|id| s.find_clip(*id)) {
            self.ui.focus_track = Some(t);
        }
    }

    /// The names of the tracks the clips `ids` are on (on any playlist: a take of an earlier lap
    /// lives on one that is not the active one), each once, in the order of `ids`.
    fn track_names_of(&self, ids: &[transit_model::ClipId]) -> Vec<String> {
        let s = self.engine.session_arc();
        let mut names: Vec<String> = Vec::new();
        for id in ids {
            let track = s.tracks.iter().find(|t| t.playlists.iter().flat_map(|p| p.clips.iter()).any(|c| c.id == *id));
            if let Some(t) = track
                && !names.contains(&t.name)
            {
                names.push(t.name.clone());
            }
        }
        names
    }

    /// After cycle recording, open the take lanes of each track where `ids` (just recorded) made
    /// or joined a take stack (#25): Logic opens the take folder, Live shows the take lanes. A
    /// single take over a clip leaves the lanes as they were (its chip shows them).
    fn show_new_takes(&mut self, ids: &[transit_model::ClipId]) {
        let s = self.engine.session_arc();
        for t in &s.tracks {
            if t.playlists.len() > 1 && self.takes_of(t).stacks.iter().any(|st| ids.iter().any(|id| st.contains(*id))) {
                self.show_takes(t.id);
            }
        }
    }

    /// Slice 6: place finished take files. A take recorded over clips on its track goes on a new
    /// playlist that copies the old one (the engine does it inside the one "Record" undo step), so the old clips stay as the
    /// previous take (plan 06, L8: takes are track playlists). The new clips are selected and the
    /// status line says what was recorded where. `end` is where the playhead stopped. Returns the
    /// placed clips. Test only: the app places through [`Self::place_pass`], which says one
    /// report for the whole pass.
    #[cfg(test)]
    pub(crate) fn place_takes(
        &mut self,
        plan: &transit_engine::io::Recording,
        takes: Vec<(TrackId, std::path::PathBuf)>,
        end: Samples,
        _tracks: usize,
    ) -> Vec<transit_model::ClipId> {
        let new_take = self.takes_over(plan, &takes, end);
        let pass = transit_engine::io::place_pass(&mut self.engine, plan, takes, true, None);
        let mut report = String::new();
        self.report_takes(&mut report, plan, &pass.audio, &new_take, pass.audio_takes);
        if let Some(why) = &pass.refused {
            report = format!("{}.", transit_engine::takes::pass::refused_note(why));
        }
        self.status.set(report);
        pass.audio
    }

    /// The tracks of `takes` whose take lies over clips (a straight-through take, within the
    /// punch): the report names the take number a lone one became.
    fn takes_over(&self, plan: &transit_engine::io::Recording, takes: &[(TrackId, std::path::PathBuf)], end: Samples) -> Vec<TrackId> {
        let from = plan.punch.map_or(plan.start, |p| p.start.max(plan.start));
        let to = plan.punch.map_or(end, |p| p.end.min(end));
        let mut new_take = Vec::new();
        if plan.pass.is_none() && to > from {
            for (t, _) in takes {
                let over = self.engine.session().track(*t).is_some_and(|tr| tr.clips().iter().any(|c| c.start < to && c.end() > from));
                if over {
                    new_take.push(*t);
                }
            }
        }
        new_take
    }

    /// The report after the audio of a pass placed `ids` as `takes` takes (B.7), written to
    /// `report`; the clips are selected. True when the report names the placed clips (false for a
    /// pass cut into laps, whose report is its take count).
    fn report_takes(
        &mut self,
        report: &mut String,
        plan: &transit_engine::io::Recording,
        ids: &[transit_model::ClipId],
        new_take: &[TrackId],
        takes: usize,
    ) -> bool {
        // The pass's takes: the distinct laps its new clips came from, across every track (B.7).
        let passes = takes;
        // Cut into laps: loop recording, or a take that ran past the end of the loop it cycled over (#567).
        if plan.pass.is_some() || (plan.cycle.is_some() && passes > 1) {
            self.show_new_takes(ids);
            *report = if passes > 0 { format!("Recorded {}", counted(passes, "take")) } else { "Loop-recorded 0 takes".into() };
            return false;
        }
        let s = self.engine.session_arc();
        let placed: Vec<(TrackId, &transit_model::Clip)> = ids.iter().filter_map(|id| s.find_clip(*id)).collect();
        let Some(longest) = placed.iter().map(|(_, c)| c.length).max() else {
            *report = "No audio clips placed".into();
            return true;
        };
        let mut names: Vec<String> = Vec::new();
        for (t, _) in &placed {
            if let Some(tr) = s.track(*t)
                && !names.contains(&tr.name)
            {
                names.push(tr.name.clone());
            }
        }
        let secs = s.sample_rate.seconds(longest);
        let n = placed.len();
        *report = format!("Recorded {n} clip{} ({secs:.1} s) on {}", if n == 1 { "" } else { "s" }, names.join(", "));
        if let [t] = new_take
            && let Some(n) = placed.iter().find(|(pt, _)| pt == t).and_then(|(_, c)| c.take)
        {
            report.push_str(&format!(" as take {n}"));
        }
        let clips: Vec<u64> = ids.iter().map(|c| c.0).collect();
        let _ = self.run("edit.select", json!({"clips": clips}));
        if let Some((t, _)) = placed.first() {
            self.ui.focus_track = Some(*t);
        }
        true
    }
}

/// What the pass's report says FIRST of a refused recording start (the placement design's option
/// (b)), in the landed refused-pass shape (the recording-start merge ruling of 2026-12-17, one
/// outcome, one report): that the recording was kept but not placed, in the refusal's own words;
/// with MIDI of the same pass placed, that it is the AUDIO that was not placed; nothing captured,
/// or what could not be kept. Each kept file's path follows once, as its recording notice, and
/// every warning prepared for the pass after that.
pub(crate) fn refused_start_note(u: &transit_playback::record::Unplaced, midi_placed: bool) -> String {
    let mut note = match (u.kept.is_empty(), midi_placed) {
        (false, false) => format!("{}.", transit_engine::takes::pass::refused_note(&u.reason)),
        (false, true) => format!("Audio kept but not placed: {}. The MIDI was placed.", u.reason),
        (true, false) => format!("Recording not placed: {}.", u.reason),
        (true, true) => format!("Audio not placed: {}. The MIDI was placed.", u.reason),
    };
    if u.kept.is_empty() && u.lost.is_empty() {
        note.push_str(" No audio had been captured for the take.");
    }
    for (_, why) in &u.lost {
        note.push_str(&format!(" Captured audio could not be kept: {why}."));
    }
    note
}

/// `report` with `note` after it: its final period dropped and `separator` between them, or the
/// note alone when there is no report yet.
pub(crate) fn append_note(report: &str, separator: &str, note: &str) -> String {
    if report.is_empty() { note.to_string() } else { format!("{}{separator}{note}", report.trim_end_matches('.')) }
}

/// What the status line says when Record is pressed while the transport plays at `speed`, not 1x.
pub(crate) fn record_speed_refusal(speed: f32) -> String {
    let at = if (speed - 0.5).abs() < f32::EPSILON { "half speed".to_string() } else { format!("{speed}x speed") };
    format!("Cannot record at {at}: recording runs at normal speed only. Press Stop, then Record.")
}

/// `n` of `noun`, singular for one: "1 note", "2 notes".
pub(crate) fn counted(n: usize, noun: &str) -> String {
    transit_model::counted(n, noun)
}

/// What the status line says about `n` MIDI events lost to a full capture queue: the whole sentence
/// start (`leading`, "3 MIDI events were lost") or the tail after a recording summary ("3 events lost").
pub(crate) fn events_lost(n: u64, leading: bool) -> String {
    match (leading, n == 1) {
        (true, true) => "1 MIDI event was lost".into(),
        (true, false) => format!("{n} MIDI events were lost"),
        (false, true) => "1 event lost".into(),
        (false, false) => format!("{n} events lost"),
    }
}

/// What the status line adds when `n` notes were played before the count-in started (before the
/// latch without a count-in): they are not in the take.
/// The report of a refused pass (R2: a refusal adds to the report and never replaces it): the
/// refusal, then every warning already prepared for the pass, in order.
fn refused_report(why: &str, warnings: &[String]) -> String {
    let mut report = format!("{}.", transit_engine::takes::pass::refused_note(why));
    for warning in warnings {
        report = format!("{report} {warning}");
    }
    report
}

pub(crate) fn before_count_in_note(n: usize) -> String {
    if n == 1 {
        "1 note played before recording began was not recorded".into()
    } else {
        format!("{n} notes played before recording began were not recorded")
    }
}

/// What the status line says when Half-Speed Playback is asked for while a recording is pending
/// or under way.
/// The status line while a started audio take's placement waits for the input's timing (design
/// "record start observed placement" v2, the message texts: plain, no glyph).
pub(crate) const PLACEMENT_PENDING: &str = "Recording: waiting for the audio input's timing to place the audio take.";
/// How long a placement is pending before [`PLACEMENT_PENDING`] is said (host time; to be
/// qualified with the design's constants).
pub(crate) const PLACEMENT_PENDING_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
pub(crate) const HALF_SPEED_WHILE_RECORDING: &str = "Half-Speed Playback is not available while recording: recording runs at normal speed only.";

/// Where the engine's messages and its count of short last laps stood before a placement.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LapMark {
    pub(crate) messages: u64,
    short: u64,
    /// The engine's notice log before the placement: this pass's notices are those after it.
    pub(crate) notices: transit_engine::notice::EventId,
}

/// Write a pass's complete outcome message to the log (a warning: it says what was lost or is
/// uncertain), one record, every line of it.
fn write_full_report(text: &str) {
    log::warn!(
        "recording: what this pass's recordings came to, every track with its reason:
{text}"
    );
    #[cfg(test)]
    FULL_REPORTS.with(|r| r.borrow_mut().push(text.to_string()));
}

#[cfg(test)]
thread_local! {
    /// Test only: the complete messages of the passes' outcomes written on this thread.
    static FULL_REPORTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A captured event as the journal keeps it (device frame, not yet placed); None for what
/// [`rec_event`] cannot keep.
fn journal_record(e: &transit_playback::midi_capture::CapturedEvent) -> Option<transit_engine::midi_journal::Record> {
    let kept = rec_event(0, e)?;
    Some(transit_engine::midi_journal::Record {
        frame: e.frame,
        track: e.track,
        channel: e.channel,
        approximate: e.approximate,
        msg: kept.msg,
        lead: e.lead,
        unmapped: e.unmapped,
        press: e.press,
    })
}

/// The pass's live controller snapshot (ADR 0069 section 4.3, S1) as the engine takes it: the
/// entries of the pass's tracks, in sending order.
fn held_of(take: &transit_playback::MidiTake) -> Vec<transit_engine::midi_take::Held> {
    take.snapshot
        .iter()
        .filter(|h| take.tracks.contains(&h.track))
        .filter_map(|h| {
            let as_captured = transit_playback::midi_capture::CapturedEvent {
                frame: 0,
                track: h.track,
                channel: h.channel,
                message: h.message,
                approximate: false,
                lead: 0,
                unmapped: false,
                press: false,
                ticket: 0,
            };
            let kept = rec_event(0, &as_captured)?;
            Some(transit_engine::midi_take::Held { track: h.track, channel: h.channel, msg: kept.msg, order: h.order })
        })
        .collect()
}

/// A captured live message as the engine's recorder takes it; controllers it cannot keep (14-bit
/// pairs, which ingress does not produce) are left out.
fn rec_event(offset: Samples, e: &transit_playback::midi_capture::CapturedEvent) -> Option<transit_engine::midi_take::RecEvent> {
    use transit_engine::midi_take::Msg;
    use transit_mix::Message;
    let msg = match e.message {
        Message::NoteOn { key, velocity, .. } => Msg::NoteOn { pitch: key, velocity },
        Message::NoteOff { key, velocity, .. } => Msg::NoteOff { pitch: key, velocity },
        Message::Control { cc, value } => Msg::Cc { cc, value },
        Message::PitchBend { value } => Msg::PitchBend { value },
        Message::ChannelPressure { value } => Msg::ChannelPressure { value },
        Message::PolyPressure { key, value, .. } => Msg::PolyPressure { pitch: key, value },
        Message::Program { program } => Msg::Program { program },
        Message::Control14 { .. } => return None,
    };
    Some(transit_engine::midi_take::RecEvent { track: e.track, channel: e.channel, offset, msg })
}

#[cfg(test)]
mod plural_tests {
    use super::*;

    #[test]
    fn counts_in_the_status_line_are_singular_for_one() {
        assert_eq!(counted(0, "note"), "0 notes");
        assert_eq!(counted(1, "note"), "1 note");
        assert_eq!(counted(2, "note"), "2 notes");
        assert_eq!(counted(1, "take"), "1 take");
    }

    #[test]
    fn lost_events_read_right_for_one_and_many() {
        assert_eq!(events_lost(1, true), "1 MIDI event was lost");
        assert_eq!(events_lost(3, true), "3 MIDI events were lost");
        assert_eq!(events_lost(1, false), "1 event lost");
        assert_eq!(events_lost(3, false), "3 events lost");
    }
}
