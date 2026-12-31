//! Recording on the Player: preparing and starting audio and MIDI passes, and reading the MIDI take.
use super::*;

impl Player {
    /// Prepare input history and files on Main. The device applies the start in
    /// the same ordered transaction as Play, without waiting for a UI receipt.
    pub fn prepare_recording(&self, recorder: &mut record::Recorder, takes: Vec<(TrackId, Vec<usize>, std::path::PathBuf)>) -> Result<(), String> {
        self.prepare_recording_pressed(recorder, takes, None, None)
    }

    /// [`Player::prepare_recording`] for a punch in on the fly: the pass's ticket carries `press`
    /// (ADR 0073 rule 3.13), so the take starts at the press, and with the pass's `origin` each
    /// take file carries the take-origin chunk (ADR 0073 amendment 2026-12-13, part 2; the take's
    /// index in `takes` is its member index).
    pub fn prepare_recording_pressed(
        &self,
        recorder: &mut record::Recorder,
        takes: Vec<(TrackId, Vec<usize>, std::path::PathBuf)>,
        press: Option<record::start::Press>,
        origin: Option<record::press::PassOrigin>,
    ) -> Result<(), String> {
        self.owner().map_err(|error| error.to_string())?;
        if recorder.has_pending_take() {
            return Err("already recording".into());
        }
        self.restarts_ready()?;
        let mut control = self.record_start.try_borrow_mut().map_err(|_| PlayerError::Busy.to_string())?;
        let control = control.as_mut().ok_or_else(|| PlayerError::Faulted.to_string())?;
        let reader = match press {
            Some(press) => control.prepare_pressed(press),
            None => control.prepare(),
        };
        let reader = reader.ok_or_else(|| PlayerError::SequenceExhausted.to_string())?;
        let pass = origin.map(|origin| origin.pass);
        let prepared = self.stage_restarts(reader.ticket(), Some(recorder.input_history_shared()), pass).and_then(|kept| {
            kept.into_iter().for_each(|kept| recorder.keep_over_restarts(kept));
            recorder.prepare_origin(takes, reader, origin)
        });
        if let Err(error) = prepared {
            control.cancel();
            self.give_back_restarts();
            return Err(error);
        }
        Ok(())
    }
    /// `from=None` punches in at the consumed playhead without flushing DSP.
    pub fn record(
        &self,
        recorder: &record::Recorder,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
    ) -> Result<action_lane::Sequence, PlayerError> {
        self.record_with_count_in(recorder, from, end, looped, None)
    }
    /// As [`Player::record`], but with `count_in` the click plays first while the transport waits at
    /// `from`, and Play with the recording latch starts at the sample the count-in ends.
    pub fn record_with_count_in(
        &self,
        recorder: &record::Recorder,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        count_in: Option<CountIn>,
    ) -> Result<action_lane::Sequence, PlayerError> {
        let ticket = recorder.prepared_start().ok_or(PlayerError::NoPreparedRecording)?;
        self.start_recording(ticket, from, end, looped, count_in)
    }
    /// As [`Player::record_with_count_in`] for a pass that records MIDI only (no audio input).
    pub fn record_midi_with_count_in(
        &self,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        count_in: Option<CountIn>,
    ) -> Result<action_lane::Sequence, PlayerError> {
        let ticket = self.midi_pass.try_borrow().map_err(|_| PlayerError::Busy)?.as_ref().map(|pass| pass.reader.ticket());
        self.start_recording(ticket.ok_or(PlayerError::NoPreparedRecording)?, from, end, looped, count_in)
    }
    fn start_recording(
        &self,
        ticket: record::start::Ticket,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        count_in: Option<CountIn>,
    ) -> Result<action_lane::Sequence, PlayerError> {
        let submit = || -> Result<action_lane::Sequence, PlayerError> {
            #[cfg(feature = "test-hooks")]
            self.test_refusal(super::drain::TestRefusal::Record)?;
            let mut owner = self.owner()?;
            owner.note_loop(looped);
            if count_in.is_some()
                && let Some(control) = self.record_start.try_borrow().map_err(|_| PlayerError::Busy)?.as_ref()
            {
                control.plan_count_in(ticket);
            }
            owner.send_action(Command::Record { ticket, from, end, looped, count_in }, true)
        };
        let result = submit();
        if result.is_err() {
            self.refuse_record_start();
        }
        result
    }
    /// Begin the capture of the next MIDI pass of `tracks`: clear it and arm its snapshot for the
    /// streams those tracks take (ADR 0069 section 4.3, S1). Called before any record-start ticket
    /// of the pass is prepared (N7 judgment 4.A), so a press replayed into the capture by a callback
    /// between the ticket's publication and [`Player::prepare_midi_recording`] is never cleared.
    pub fn begin_midi_capture(&self, tracks: &[TrackId]) -> Result<(), String> {
        self.owner().map_err(|error| error.to_string())?;
        let issued = self.record_start.try_borrow().map_err(|_| PlayerError::Busy.to_string())?.as_ref().map(record::start::Control::issued);
        let issued = issued.ok_or_else(|| PlayerError::Faulted.to_string())?;
        let mut capture = self.capture.try_borrow_mut().map_err(|_| PlayerError::Busy.to_string())?;
        let streams: Vec<u64> = self.snapshot_routes(tracks).iter().map(|route| route.stream).collect();
        capture.as_mut().ok_or_else(|| PlayerError::Faulted.to_string())?.begin_pass_after(&streams, issued);
        self.midi_capture_begun.set(Some(issued));
        Ok(())
    }
    /// Prepare a MIDI recording pass of `tracks` (armed instrument tracks) on the capture
    /// [`Player::begin_midi_capture`] began, without clearing it: share the record-start latch of
    /// the audio take prepared for the same pass (`audio`), else issue a latch of its own. The
    /// latch is applied by the audio thread with Play, so the pass starts at the same sample as any
    /// audio take. Refused when the capture was not begun before the pass's ticket was prepared.
    pub fn prepare_midi_recording(&self, tracks: Vec<TrackId>, audio: Option<record::start::Reader>) -> Result<(), String> {
        self.prepare_midi_recording_pressed(tracks, audio, None)
    }
    /// The press of a punch in on the fly admitted now, in the host clock domain (ADR 0073
    /// definition 1.6; N7 ruling 4): a mapped controller's `arrival`, else host time now as this
    /// Player's maintained clock reads it, else the host origin's. An arrival of 0 is an event
    /// without a host stamp: the admission's time then. No input fallback frame: a MIDI pass needs
    /// none, and an audio take's comes from its recorder ([`record::Recorder::press_fallback`]).
    pub fn press(&self, arrival: Option<u64>) -> Option<record::start::Press> {
        let now = || {
            self.clock
                .try_borrow()
                .ok()
                .and_then(|clock| clock.as_ref().and_then(device_clock::MaintainedClock::now_ns))
                .or_else(|| self.origin.now_ns())
        };
        let host_ns = arrival.filter(|&a| a != 0).or_else(now)?;
        Some(record::start::Press { host_ns, fallback: None })
    }
    /// [`Player::prepare_midi_recording`] for a punch in on the fly: a pass with no audio take
    /// prepares its own ticket with `press` (a pass sharing the audio take's ticket has its press
    /// on that ticket already).
    pub fn prepare_midi_recording_pressed(
        &self,
        tracks: Vec<TrackId>,
        audio: Option<record::start::Reader>,
        press: Option<record::start::Press>,
    ) -> Result<(), String> {
        #[cfg(feature = "test-hooks")]
        self.test_refusal(super::drain::TestRefusal::PrepareMidi).map_err(|error| error.to_string())?;
        self.owner().map_err(|error| error.to_string())?;
        let begun = self.midi_capture_begun.take().ok_or("the MIDI capture of the pass was not begun")?;
        if audio.as_ref().is_some_and(|reader| reader.ticket().sequence() <= begun) {
            return Err("the MIDI capture of the pass was begun after its record start was prepared".into());
        }
        let reader = match audio {
            Some(reader) => reader,
            None => {
                self.restarts_ready()?;
                let mut control = self.record_start.try_borrow_mut().map_err(|_| PlayerError::Busy.to_string())?;
                let control = control.as_mut().ok_or_else(|| PlayerError::Faulted.to_string())?;
                let reader = match press {
                    Some(press) => control.prepare_pressed(press),
                    None => control.prepare(),
                };
                let reader = reader.ok_or_else(|| PlayerError::SequenceExhausted.to_string())?;
                self.stage_restarts(reader.ticket(), None, None).inspect_err(|_| control.cancel())?;
                reader
            }
        };
        // The snapshot copies only the streams the pass's tracks take (ADR 0069 section 4.3, S1):
        // the same routes the capture was begun with, on Main in the same frame.
        let routes = self.snapshot_routes(&tracks);
        *self.midi_pass.try_borrow_mut().map_err(|_| PlayerError::Busy.to_string())? = Some(MidiPass { reader, tracks, routes });
        Ok(())
    }
    /// The routes live input reaches `tracks` through now (none without MIDI input).
    fn snapshot_routes(&self, tracks: &[TrackId]) -> Vec<crate::live_controllers::Route> {
        self.midi.try_borrow().ok().and_then(|midi| midi.as_ref().map(|native| native.snapshot_routes(tracks))).unwrap_or_default()
    }
    /// The pass's routes: those at its preparation and those now, so a route made or dropped
    /// during the pass does not lose a track its snapshot.
    pub(super) fn pass_routes(&self, pass: &MidiPass) -> Vec<crate::live_controllers::Route> {
        let mut routes = pass.routes.clone();
        for route in self.snapshot_routes(&pass.tracks) {
            if !routes.contains(&route) {
                routes.push(route);
            }
        }
        routes
    }
    /// Controller snapshot entries of the pass so far that were lost (never expected: the queue
    /// holds the whole table), for the host's report.
    pub fn midi_held_lost(&self) -> u64 {
        self.capture.try_borrow().ok().and_then(|capture| capture.as_ref().map(crate::midi_capture::Capture::held_lost)).unwrap_or(0)
    }
    /// The latch of the MIDI pass under way, once the audio thread applied it.
    pub fn midi_recording_latch(&self) -> Option<record::start::Point> {
        let pass = self.midi_pass.try_borrow().ok()?;
        match pass.as_ref()?.reader.status() {
            Status::Started(point) => Some(point),
            _ => None,
        }
    }
    /// A clone of the prepared MIDI pass's ticket-owned record-start reader (its own, or the audio
    /// take's it shares), for the host's transport phase; `None` when no MIDI pass is prepared.
    pub fn midi_recording_reader(&self) -> Option<record::start::Reader> {
        self.midi_pass.try_borrow().ok()?.as_ref().map(|pass| pass.reader.clone())
    }
    /// Is a MIDI pass prepared and not yet finished?
    pub fn midi_recording_prepared(&self) -> bool {
        self.midi_pass.try_borrow().is_ok_and(|pass| pass.is_some())
    }
    /// The events captured for the pass so far that belong to it (after the latch, on its tracks),
    /// as `(samples since the latch, event)` at `session_rate`. Drains the queue into the take
    /// list without consuming it, so Stop still finds every event.
    pub fn midi_recording_progress(&self, session_rate: u32) -> Vec<(i64, crate::midi_capture::CapturedEvent)> {
        let (Ok(mut capture), Ok(pass)) = (self.capture.try_borrow_mut(), self.midi_pass.try_borrow()) else { return Vec::new() };
        let (Some(capture), Some(pass)) = (capture.as_mut(), pass.as_ref()) else { return Vec::new() };
        capture.poll();
        let Status::Started(point) = pass.reader.status() else { return Vec::new() };
        MidiTake {
            tracks: pass.tracks.clone(),
            start: Some(point),
            events: capture.events().to_vec(),
            dropped: 0,
            device_rate: self.device_rate,
            snapshot: Vec::new(),
        }
        .timed(session_rate)
    }
    /// The pass so far as a take (latch if applied, events captured to now), for drawing the
    /// recording while it runs. Drains the queue into the take list; nothing is consumed.
    pub fn midi_recording_snapshot(&self) -> Option<MidiTake> {
        let (mut capture, pass) = (self.capture.try_borrow_mut().ok()?, self.midi_pass.try_borrow().ok()?);
        let (capture, pass) = (capture.as_mut()?, pass.as_ref()?);
        capture.poll();
        let start = match pass.reader.status() {
            Status::Started(point) => Some(point),
            _ => None,
        };
        Some(MidiTake {
            tracks: pass.tracks.clone(),
            start,
            events: capture.events().to_vec(),
            dropped: 0,
            device_rate: self.device_rate,
            snapshot: capture.held(&self.pass_routes(pass)),
        })
    }
    /// End the MIDI pass: everything captured, the latch and the loss count. None when no pass
    /// was prepared.
    pub fn finish_midi_recording(&self) -> Option<MidiTake> {
        let pass = self.midi_pass.try_borrow_mut().ok()?.take()?;
        let mut capture = self.capture.try_borrow_mut().ok()?;
        let capture = capture.as_mut()?;
        // K1 (option B): the ticket this drain consumes, published before it.
        capture.consume(pass.reader.ticket().sequence());
        let (events, dropped) = capture.finish();
        let snapshot = capture.take_snapshot(&self.pass_routes(&pass));
        let start = match pass.reader.status() {
            Status::Started(point) => Some(point),
            _ => None,
        };
        Some(MidiTake { tracks: pass.tracks, start, events, dropped, device_rate: self.device_rate, snapshot })
    }
    /// Stand in for the audio thread: add an event to the capture, as a device-free test.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn inject_midi_capture(&self, event: crate::midi_capture::CapturedEvent) {
        if let Ok(mut capture) = self.capture.try_borrow_mut()
            && let Some(capture) = capture.as_mut()
        {
            capture.inject(event);
        }
    }
    /// Stand in for the audio thread's live controller snapshot (ADR 0069 section 4.3, S1), as a
    /// device-free test.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn inject_midi_snapshot(&self, entry: crate::live_controllers::SnapshotEntry) {
        if let Ok(mut capture) = self.capture.try_borrow_mut()
            && let Some(capture) = capture.as_mut()
        {
            capture.inject_snapshot(entry);
        }
    }
    /// Tests: live MIDI events whose capture the audio thread has decided (captured or not) since
    /// the player was prepared; an event counted here that was captured is already in the take.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn midi_capture_decided(&self) -> u64 {
        self.capture.try_borrow().ok().and_then(|capture| capture.as_ref().map(crate::midi_capture::Capture::decided)).unwrap_or(0)
    }
    /// Tests: end the current record-start ticket as `Failed(failure)`, standing in for the audio
    /// thread's refusal on a device-free Player (ADR 0062: the ticket's `Failed` through a test
    /// hook replaces the untagged start-failure seam at S2d). False when there is no live ticket.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn fail_record_start_for_test(&self, failure: super::audio::StartFailure) -> bool {
        self.record_start.try_borrow().ok().and_then(|control| control.as_ref().map(|c| c.fail_for_test(failure))).unwrap_or(false)
    }
    /// The record start in progress is not decided yet: the audio thread has not begun the recording,
    /// and nothing has ended it.
    pub fn record_start_undecided(&self) -> bool {
        self.record_start.try_borrow().is_ok_and(|control| control.as_ref().is_some_and(crate::record::start::Control::undecided))
    }
    /// The musician ends the count-in of the record start in progress (Stop, or the command that
    /// cancels a pending Record), before the recording begins: nothing captured since the press is
    /// kept. Called before that command's own transport action, and by nothing else: a stop the host
    /// makes, a device's own Stop, a failure and a lost device or clock keep the audio (#846), and so
    /// does the musician's while the output is not known to deliver ([`Self::delivers_at`]): the
    /// count-in it would cancel has failed. Nothing to do when the start already ended or its
    /// count-in is over, or while the Player is borrowed.
    pub fn cancel_count_in_by_user(&self) {
        if let Ok(control) = self.record_start.try_borrow()
            && let Some(control) = control.as_ref()
        {
            control.cancel_count_in_by_user();
        }
    }
    /// Record was refused before its start reached the audio thread (here, or by the host before it
    /// submitted it): the audio captured since its take was armed is kept with that reason when the
    /// take is finished (#846). Nothing to do when the start already ended or started, or while the
    /// Player is borrowed (the audio is then kept as a recording stopped before it started).
    pub fn refuse_record_start(&self) {
        if let Ok(control) = self.record_start.try_borrow()
            && let Some(control) = control.as_ref()
        {
            control.refuse();
        }
        self.give_back_restarts();
    }
    pub(super) fn cancel_record_start(&self) -> Result<(), PlayerError> {
        if let Some(control) = self.record_start.try_borrow().map_err(|_| PlayerError::Busy)?.as_ref() {
            control.cancel();
        }
        self.give_back_restarts();
        Ok(())
    }
}
