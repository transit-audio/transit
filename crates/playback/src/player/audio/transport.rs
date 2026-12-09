//! The callback's transport: start latches, record and count-in, transport changes, commands and the consumed position.
use super::*;

impl Transport {
    /// What a start at `output_frame` can publish. The latch itself needs only the output frame
    /// and the session position, which is all a MIDI-only pass uses. An audio pass also has to
    /// align the input stream with the output: by the validated clock maps when there are some,
    /// else, on a duplex device whose two streams belong to one driver, by the input stream's own
    /// position (approximate by up to one block). With neither it is an error. `lead`: output
    /// frames from the next consumed one to `output_frame` (the converter's lead at a converted
    /// rate, #725), by which the input frame, read for the block about to render, moves too.
    fn start_basis(&self, output_frame: u64, lead: u64, audio: bool) -> Result<Basis, device_clock::Unavailable> {
        let mapped = match (self.clock_map, self.clock_now) {
            (Some(map), Some(now)) => map.frame_to_host(self.clock_key, output_frame, now),
            (None, _) => Err(device_clock::Unavailable::WarmingUp),
            (Some(_), None) => Err(device_clock::Unavailable::Stale),
        };
        let input_frame = if audio { self.record_start.duplex_input_frame().map(|frame| frame.saturating_add(lead)) } else { None };
        match mapped {
            Ok(host_ns) => Ok(Basis { host_ns, input_frame, approximate: false }),
            Err(_) if !audio => Ok(Basis { host_ns: 0, input_frame: None, approximate: false }),
            Err(_) if input_frame.is_some() => Ok(Basis { host_ns: 0, input_frame, approximate: true }),
            Err(reason) => Err(reason),
        }
    }

    /// Publish an applied change (ADR 0043 section 5) when a publisher is installed: the epoch, play
    /// state, rate and loop the transport now has, anchored at `output_frame`, which presents
    /// `position` (the timeline's position when `None`). Without a publisher this does nothing.
    pub(super) fn publish(
        &mut self,
        kind: applied::AppliedKind,
        action: Option<action_lane::Sequence>,
        position: Option<Samples>,
        output_frame: u64,
    ) {
        if self.applied.is_none() {
            return;
        }
        let position = match position {
            Some(sample) => Ok(timeline_map::Position { sample, fraction: 0, denominator: 1 }),
            None => self.timeline.position(),
        };
        let host_ns = self.presented(output_frame);
        // The fitted map's host time per frame goes with its host time (ADR 0043 section 1: the
        // sender maps crossings through the fitted clock map, not the nominal device rate).
        let frame_fs = if host_ns.is_some() { self.clock_map.map_or(0, |map| map.femtoseconds_per_frame()) } else { 0 };
        let span_frames = self.device_rate / applied::SPANS_PER_SECOND;
        let Some(publisher) = &mut self.applied else { return };
        let Ok(position) = position else { return publisher.lost() };
        publisher.publish(applied::Draft {
            action,
            kind,
            epoch: self.epoch,
            position,
            playing: self.playing,
            output_frame,
            host_ns,
            frame_fs,
            span_frames,
            sample_rate: self.sample_rate,
            device_rate: self.device_rate,
            speed: self.speed,
            looped: self.looped,
        });
    }

    /// The host time presenting `output_frame`, when the device clock map is valid.
    fn presented(&self, output_frame: u64) -> Option<u64> {
        match (self.clock_map, self.clock_now) {
            (Some(map), Some(now)) => map.frame_to_host(self.clock_key, output_frame, now).ok(),
            _ => None,
        }
    }

    /// Whether the presentation mapping is valid for `output_frame`.
    pub(super) fn presents(&self, output_frame: u64) -> bool {
        self.presented(output_frame).is_some()
    }

    /// A clock that may yet validate: wait for it rather than refuse.
    fn clock_may_validate(reason: device_clock::Unavailable) -> bool {
        matches!(reason, device_clock::Unavailable::WarmingUp | device_clock::Unavailable::Stale)
    }

    /// Make the timeline's rate follow the speed requested now (`requested`, x 1000, clamped),
    /// from the next consumed output frame. Called before every command is applied and at every
    /// block boundary, so a command always runs at the speed requested when it was applied: the
    /// host stores a speed before it sends the command that relies on it (#522).
    pub(super) fn apply_speed(&mut self, requested: u32, live: &mut plan_bridge::Processing<'_>) -> Result<(), timeline_map::MapError> {
        let speed = requested.clamp(MIN_SPEED, MAX_SPEED);
        if speed == self.speed {
            return Ok(());
        }
        // A Play waiting on the MIDI idle clock's grid was placed at the old speed: it starts now.
        self.interrupt_deferred(live, 0)?;
        let rate = timeline_map::Rate::new(u64::from(self.sample_rate) * u64::from(speed), u64::from(self.device_rate) * 1000)?;
        let epoch = self.epoch.checked_add(1).ok_or(timeline_map::MapError::Arithmetic)?;
        self.timeline.change(epoch, None, rate, self.playing, self.looped.map(|r| (r.start, r.end)))?;
        self.rate = rate;
        self.epoch = epoch;
        live.set_transport_epoch(transit_mix::TransportEpoch(epoch));
        self.speed = speed;
        let next = self.timeline.next_output();
        self.publish(applied::AppliedKind::Rate, None, None, next);
        // Rule 10: the converter phase and the input alignment stay as they were at the old speed;
        // returning to 1x alone does not restore the term.
        self.aligned = false;
        Ok(())
    }

    /// A Record command without a count-in. `ahead`: output frames from the next consumed one to
    /// the frame presenting the first block rendered after the command (the converter runs on
    /// through a start, #725); a punch-in (`from` None) ignores it.
    fn record(
        &mut self,
        ticket: start::Ticket,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        live: &mut plan_bridge::Processing<'_>,
        ahead: u64,
    ) -> ActionResult {
        self.record_within(ticket, from, end, looped, live, None, ahead)
    }

    /// Retry a start that was waiting for the clock, `ahead` as [`Self::record_ahead`] takes it.
    /// Fails once `deadline` has passed.
    pub(super) fn retry_waiting(&mut self, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> Option<ActionResult> {
        let waiting = self.waiting.take()?;
        let now = self.timeline.next_output();
        let patience = if now <= waiting.deadline { waiting.deadline } else { 0 };
        self.cause = waiting.cause;
        let result = self.record_within(waiting.ticket, waiting.from, waiting.end, waiting.looped, live, Some(patience), ahead);
        self.cause = None;
        Some(result)
    }

    /// [`Self::record`] from `from` at a block boundary where the converter runs on (the end of a
    /// count-in, #724): the block about to render is presented `ahead` output frames after the next
    /// consumed one, so that frame is the latch and the timeline reaches `from` there.
    pub(super) fn record_ahead(
        &mut self,
        ticket: start::Ticket,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        live: &mut plan_bridge::Processing<'_>,
        ahead: u64,
    ) -> ActionResult {
        self.record_within(ticket, Some(from), end, looped, live, None, ahead)
    }

    /// `patience`: `None` on a fresh request (wait for the clock if it may validate), the deadline
    /// of a start already waiting (`Some(0)` once it has passed: no more waiting). `ahead`: output
    /// frames from the next consumed one to the frame presenting `from`: the converter runs on
    /// through every start (#724 at a count-in end, #725 otherwise), 0 at equal rates. A lead the
    /// timeline cannot represent (a start within it of the earliest position) restarts the
    /// converter instead, so `from` is presented on the next consumed frame.
    #[allow(clippy::too_many_arguments)]
    fn record_within(
        &mut self,
        ticket: start::Ticket,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        live: &mut plan_bridge::Processing<'_>,
        patience: Option<u64>,
        ahead: u64,
    ) -> ActionResult {
        if self.speed != 1000 {
            // Backstop: a latch is published only at 1x (#522). The applied speed follows the
            // requested one before every command, and the host refuses Record at another speed,
            // so this waits only if the two ever disagree; it never records at another rate and
            // never changes the requested speed. It is retried at each block boundary, as a start
            // waiting for the clock is, and fails when its second is up.
            if patience != Some(0) {
                // The stage reports the wait (ADR 0062 section 6). A ticket Main already cancelled
                // does not arm it (E-2): the start is refused here and nothing waits.
                if !self.record_start.waiting(ticket) {
                    return ActionResult::RecordingCancelled;
                }
                let now = self.timeline.next_output();
                let deadline = patience.unwrap_or_else(|| now.saturating_add(self.wait_frames));
                self.waiting = Some(Waiting { ticket, from, end, looped, deadline, cause: self.cause });
                return ActionResult::Applied;
            }
            self.record_start.fail(ticket, StartFailure::of(ActionResult::RecordingSpeed));
            return ActionResult::RecordingSpeed;
        }
        let audio = self.record_start.audio_pass();
        let prepared = (|| {
            let mut timeline = self.timeline;
            let mut epoch = self.epoch;
            if let Some(from) = from {
                if !(-MAX_POSITION..=MAX_POSITION).contains(&from)
                    || end.is_some_and(|end| !(-MAX_POSITION..=MAX_POSITION).contains(&end) || end < from)
                {
                    return Err(ActionResult::InvalidPosition);
                }
                epoch = epoch.checked_add(1).ok_or(ActionResult::Timeline(timeline_map::MapError::Arithmetic))?;
                timeline.change(epoch, Some(from), self.rate, true, looped.map(|r| (r.start, r.end))).map_err(ActionResult::Timeline)?;
            } else if !self.playing {
                return Err(ActionResult::RecordingNotPlaying);
            }
            let position = timeline.position().map_err(ActionResult::Timeline)?;
            // The timeline plays through the frames still presenting what was rendered before and
            // reaches `from` on the frame that presents it (#724, #725).
            let requested = if from.is_some() { ahead } else { 0 };
            let ahead = if timeline.lead_in(requested).is_ok() { requested } else { 0 };
            let output_frame = timeline.next_output().checked_add(ahead).ok_or(ActionResult::Timeline(timeline_map::MapError::Arithmetic))?;
            let basis = self.start_basis(output_frame, ahead, audio).map_err(ActionResult::RecordingClock)?;
            Ok((timeline, epoch, start::Point { host_ns: basis.host_ns, output_frame, position }, basis, ahead != requested))
        })();
        let (timeline, epoch, point, basis, restart) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                if let ActionResult::RecordingClock(reason) = error
                    && Self::clock_may_validate(reason)
                    && patience != Some(0)
                {
                    // The clock is warming up and this pass cannot be placed without it: keep the
                    // start pending (the ticket stays armed) for up to a second, then fail. A
                    // ticket Main already cancelled does not arm the wait (E-2).
                    if !self.record_start.waiting(ticket) {
                        return ActionResult::RecordingCancelled;
                    }
                    let now = self.timeline.next_output();
                    let deadline = patience.unwrap_or_else(|| now.saturating_add(self.wait_frames));
                    self.waiting = Some(Waiting { ticket, from, end, looped, deadline, cause: self.cause });
                    return ActionResult::Applied;
                }
                // Failure at its source: Failed with the reason, Cancelled when there is none.
                self.record_start.fail(ticket, StartFailure::of(error));
                return error;
            }
        };
        // All fallible preparation precedes publication. If Main cancelled or
        // rearmed, neither Play nor recording changes. After success the local
        // assignments are infallible and precede rendering this output frame.
        if !self.record_start.start_placed(ticket, point, basis.input_frame, basis.approximate) {
            return ActionResult::RecordingCancelled;
        }
        if let Some(from) = from {
            self.timeline = timeline;
            self.epoch = epoch;
            self.playing = true;
            self.render_position = from;
            self.end = end;
            self.looped = looped;
            self.loop_engaged = looped.is_some_and(|r| from < r.end);
            self.discard_pending |= restart;
            self.realign |= !restart;
            self.hold = (point.output_frame > timeline.next_output()).then_some(Hold { until: point.output_frame, sample: from });
            live.set_transport_epoch(transit_mix::TransportEpoch(epoch));
            self.publish(applied::AppliedKind::Start, self.cause, Some(from), point.output_frame);
        }
        // Punching in preserves already-rendered audio and DSP state. Monitoring
        // changes at its next render boundary, while capture uses this consumed D.
        self.recording = true;
        ActionResult::RecordingStarted(point)
    }

    /// Park the transport at `from` and click for `plan.frames` samples; `render_next` then starts
    /// Play and the recording latch at that sample. The ticket stays pending meanwhile, so Main's
    /// cancel (Stop, Locate) makes the start a no-op even if this thread has not seen it yet.
    fn count_in(
        &mut self,
        ticket: start::Ticket,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        plan: CountIn,
        live: &mut plan_bridge::Processing<'_>,
    ) -> ActionResult {
        if !(-MAX_POSITION..=MAX_POSITION).contains(&from)
            || end.is_some_and(|end| !(-MAX_POSITION..=MAX_POSITION).contains(&end) || end < from)
            || plan.frames <= 0
            || plan.beat <= 0
        {
            self.record_start.fail(ticket, StartFailure::of(ActionResult::InvalidPosition));
            return ActionResult::InvalidPosition;
        }
        // Same preconditions as the start itself, so a clock that cannot come good fails now, not
        // after the bars. A clock still warming up is waited for when the bars end.
        let audio = self.record_start.audio_pass();
        if let Err(reason) = self.start_basis(self.timeline.next_output(), 0, audio)
            && !Self::clock_may_validate(reason)
        {
            self.record_start.fail(ticket, StartFailure::of(ActionResult::RecordingClock(reason)));
            return ActionResult::RecordingClock(reason);
        }
        // The stage reports the count-in (ADR 0062 section 6), published before anything moves: a
        // ticket Main already cancelled (a Stop or Locate right after Record) is refused here, so
        // it neither parks the transport nor sounds its count-in (E-2).
        if !self.record_start.counting_in(ticket) {
            return ActionResult::RecordingCancelled;
        }
        self.end_count_in();
        let was_playing = self.playing;
        if let Err(error) = self.change(Some(from), false, None) {
            self.record_start.fail(ticket, StartFailure::of(ActionResult::Timeline(error)));
            self.timeline_fault = Some(error);
            live.fault();
            return ActionResult::Timeline(error);
        }
        self.render_position = from;
        self.end = None;
        self.recording = false;
        self.loop_engaged = false;
        self.discard_pending = true;
        self.count_in = Some(Counting { ticket, from, end, looped, plan, left: plan.frames });
        self.count_in_cause = self.cause;
        live.set_transport_epoch(transit_mix::TransportEpoch(self.epoch));
        let next = self.timeline.next_output();
        self.publish(applied::AppliedKind::CountIn, self.cause, Some(from), next);
        if was_playing {
            // Entered while playing it ends playback: Stop's mix reset, before the parked blocks
            // (ADR 0057, 5.11). Entered while stopped it changes nothing.
            live.reset();
        }
        ActionResult::Applied
    }

    /// Drop a count-in under way, withdrawing its recording start.
    fn end_count_in(&mut self) {
        if let Some(waiting) = self.waiting.take() {
            self.record_start.cancel(waiting.ticket);
        }
        if let Some(counting) = self.count_in.take() {
            self.record_start.cancel(counting.ticket);
        }
    }

    pub(super) fn change(&mut self, seek: Option<Samples>, playing: bool, looped: Option<Range>) -> Result<(), timeline_map::MapError> {
        let epoch = self.epoch.checked_add(1).ok_or(timeline_map::MapError::Arithmetic)?;
        self.timeline.change(epoch, seek, self.rate, playing, looped.map(|r| (r.start, r.end)))?;
        self.epoch = epoch;
        self.playing = playing;
        self.looped = looped;
        // A seek or a stop ends a hold; a loop wrap while a start leads in does not (the lead's
        // frames may reach the loop end before the frame that presents the start).
        if seek.is_some() || !playing {
            self.hold = None;
        }
        Ok(())
    }

    /// Play from the position the timeline was just set to while the converter runs on (#725): the
    /// timeline reaches it on the output frame presenting the first block rendered for it, `ahead`
    /// frames after the next consumed one, and the playhead shows it until then. A lead the
    /// timeline cannot represent (a start within it of the earliest position) restarts the
    /// converter instead, so the position is presented on the next consumed frame.
    fn lead_in(&mut self, from: Samples, ahead: u64) {
        match self.timeline.lead_in(ahead) {
            Ok(()) if ahead == 0 => self.realign = true,
            Ok(()) => {
                self.hold = self.timeline.next_output().checked_add(ahead).map(|until| Hold { until, sample: from });
                self.realign = true;
            }
            Err(_) => self.discard_pending = true,
        }
    }

    /// `ahead`: output frames from the next consumed one to the frame presenting the first block
    /// rendered after this command, which is where Play and Record start (#725).
    pub(super) fn command(&mut self, event: action_lane::Event<Command>, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> ActionResult {
        self.cause = Some(match event {
            action_lane::Event::Action { sequence, .. } | action_lane::Event::Stop { sequence } | action_lane::Event::AllNotesOff { sequence } => {
                sequence
            }
        });
        let faulted = self.timeline_fault.is_some();
        let result = self.apply_command(event, live, ahead);
        if !faulted
            && self.timeline_fault.is_some()
            && let Some(publisher) = &mut self.applied
        {
            // The transport faulted part way through the command: no record can describe it.
            publisher.lost();
        }
        self.cause = None;
        result
    }

    /// Play from `from`: the transport starts where the converter, running on, presents the first
    /// block rendered for it (`ahead` output frames after the next consumed one, #725).
    fn play(
        &mut self,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        live: &mut plan_bridge::Processing<'_>,
        ahead: u64,
    ) -> Result<(), timeline_map::MapError> {
        self.drop_deferred();
        self.start_play(from, end, looped, live, ahead, true)
    }

    /// [`Self::play`]'s transport change; its Start record only when `publish` (a deferred Play
    /// published its own when it was applied).
    fn start_play(
        &mut self,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        live: &mut plan_bridge::Processing<'_>,
        ahead: u64,
        publish: bool,
    ) -> Result<(), timeline_map::MapError> {
        self.end_count_in();
        self.change(Some(from), true, looped).map(|()| {
            self.render_position = from;
            self.end = end;
            self.loop_engaged = looped.is_some_and(|r| from < r.end);
            // The converter runs on: what is sounding stays continuous (#725).
            self.lead_in(from, ahead);
            live.set_transport_epoch(transit_mix::TransportEpoch(self.epoch));
            if publish {
                let presented = self.hold.map_or(self.timeline.next_output(), |hold| hold.until);
                self.publish(applied::AppliedKind::Start, self.cause, Some(from), presented);
            }
        })
    }

    /// A Play prepared on the MIDI idle clock's grid (ADR 0043 section 5, installment 2b): from a
    /// stopped transport whose grid is this runtime's, the start waits, parked, until the output
    /// frame that presents its first clock crossing on a grid crossing a preparation lead ahead
    /// ([`crate::player::midi_out::sync::aligned_start`]). Its Start record is published now, naming
    /// that frame and the epoch the start will have, so the sender has the whole lead to send Start
    /// or Continue; otherwise it plays at once.
    fn play_aligned(
        &mut self,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        align: &crate::player::midi_out::sync::StartAlign,
        live: &mut plan_bridge::Processing<'_>,
        ahead: u64,
    ) -> Result<(), timeline_map::MapError> {
        self.end_count_in();
        self.drop_deferred();
        let ours = self.applied.as_ref().filter(|p| p.runtime() == align.runtime).map(applied::Publisher::compensation);
        if let Some(compensation) = ours.filter(|_| !self.playing) {
            let next = self.timeline.next_output();
            let frames_per_sample = f64::from(self.device_rate) * 1000.0 / (f64::from(self.sample_rate) * f64::from(self.speed));
            let natural = next.saturating_add(ahead);
            let at = crate::player::midi_out::sync::aligned_start(align, natural, next, compensation, frames_per_sample, self.device_rate);
            if let (Some(at), Some(epoch)) = (at, self.epoch.checked_add(1)) {
                self.deferred = Some(Deferred { from, end, looped, at, epoch });
                self.publish_start_at(from, looped, epoch, at);
                return Ok(());
            }
        }
        self.start_play(from, end, looped, live, ahead, true)
    }

    /// The Start record of a deferred Play: `from` presented at output frame `at` under `epoch`,
    /// playing with `looped` at the current rates.
    fn publish_start_at(&mut self, from: Samples, looped: Option<Range>, epoch: u64, at: u64) {
        let host_ns = self.presented(at);
        let frame_fs = if host_ns.is_some() { self.clock_map.map_or(0, |map| map.femtoseconds_per_frame()) } else { 0 };
        let span_frames = self.device_rate / applied::SPANS_PER_SECOND;
        let cause = self.cause;
        let (sample_rate, device_rate, speed) = (self.sample_rate, self.device_rate, self.speed);
        let Some(publisher) = &mut self.applied else { return };
        publisher.publish(applied::Draft {
            action: cause,
            kind: applied::AppliedKind::Start,
            epoch,
            position: timeline_map::Position { sample: from, fraction: 0, denominator: 1 },
            playing: true,
            output_frame: at,
            host_ns,
            frame_fs,
            span_frames,
            sample_rate,
            device_rate,
            speed,
            looped,
        });
    }

    /// A deferred Play reached its frame at this boundary (`ahead` as [`Self::play`] takes it): it
    /// starts as published, on that frame (the timeline reaches its position there, within a frame of
    /// where the converter, running on, presents the block: that frame itself at equal rates).
    pub(super) fn start_deferred(&mut self, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> Result<(), timeline_map::MapError> {
        let Some(d) = self.deferred.take() else { return Ok(()) };
        let next = self.timeline.next_output();
        let lead = d.at.checked_sub(next).filter(|lead| lead.abs_diff(ahead) <= 1).unwrap_or(ahead);
        let published = self.epoch.checked_add(1) == Some(d.epoch) && next.saturating_add(lead) == d.at;
        self.start_play(d.from, d.end, d.looped, live, lead, !published)
    }

    /// A command that needs the running transport (a punch in, a locate, a loop retarget, a speed
    /// change) arrived while a Play waits: it starts at once, off the grid, with a Start record of
    /// its own under a later epoch (the published one is superseded).
    pub(super) fn interrupt_deferred(&mut self, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> Result<(), timeline_map::MapError> {
        let Some(d) = self.deferred else { return Ok(()) };
        self.drop_deferred();
        self.start_play(d.from, d.end, d.looped, live, ahead, true)
    }

    /// Forget a waiting Play; its published Start's epoch is never reused.
    fn drop_deferred(&mut self) {
        if let Some(d) = self.deferred.take() {
            self.epoch = self.epoch.max(d.epoch);
        }
    }

    /// The session samples to render before a deferred Play's frame, at `next + ahead` output frames
    /// (at least one): the render block ends where the start begins.
    pub(super) fn deferred_left(&self, ahead: u64) -> Option<usize> {
        let d = self.deferred?;
        let reached = self.timeline.next_output().saturating_add(ahead);
        let left = d.at.saturating_sub(reached) as f64 * f64::from(self.sample_rate) * f64::from(self.speed) / (f64::from(self.device_rate) * 1000.0);
        Some((left.floor() as usize).max(1))
    }

    /// A deferred Play's frame is reached at this boundary (`ahead` as [`Self::play`] takes it).
    pub(super) fn deferred_due(&self, ahead: u64) -> bool {
        self.deferred.is_some_and(|d| self.timeline.next_output().saturating_add(ahead) >= d.at)
    }

    fn apply_command(&mut self, event: action_lane::Event<Command>, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> ActionResult {
        // A deferred Play: a Stop or another start replaces it; a command that needs the running
        // transport (a punch in, a locate, a loop retarget) starts it at once, off the grid.
        if self.deferred.is_some() {
            match event {
                action_lane::Event::Action { payload: Command::Record { from: None, .. } | Command::Locate(_) | Command::SetLoop(_), .. } => {
                    if let Err(error) = self.interrupt_deferred(live, ahead) {
                        self.timeline_fault = Some(error);
                        live.fault();
                        return ActionResult::Timeline(error);
                    }
                }
                action_lane::Event::Stop { .. }
                | action_lane::Event::Action { payload: Command::Play { .. } | Command::PlayAligned { .. } | Command::Record { .. }, .. } => {
                    self.drop_deferred();
                }
                _ => {}
            }
        }
        let result = match event {
            action_lane::Event::Action { payload: Command::Record { ticket, from, end, looped, count_in }, .. } => {
                return match (from, count_in) {
                    (Some(from), Some(plan)) => self.count_in(ticket, from, end, looped, plan, live),
                    _ => {
                        self.end_count_in();
                        self.record(ticket, from, end, looped, live, ahead)
                    }
                };
            }
            action_lane::Event::Action { payload: Command::Play { from, end, looped }, .. } => {
                if !Self::playable(from, end, looped) {
                    return ActionResult::InvalidPosition;
                }
                self.play(from, end, looped, live, ahead)
            }
            action_lane::Event::Action { payload: Command::PlayAligned { from, end, looped, align }, .. } => {
                if !Self::playable(from, end, looped) {
                    return ActionResult::InvalidPosition;
                }
                self.play_aligned(from, end, looped, &align, live, ahead)
            }
            action_lane::Event::Action { payload: Command::Locate(at), .. } => {
                if !(-MAX_POSITION..=MAX_POSITION).contains(&at) {
                    return ActionResult::InvalidPosition;
                }
                self.end_count_in();
                self.change(Some(at), self.playing, self.looped).map(|()| {
                    self.render_position = at;
                    self.loop_engaged = self.looped.is_some_and(|r| at < r.end);
                    self.discard_pending = true;
                    live.set_transport_epoch(transit_mix::TransportEpoch(self.epoch));
                    let next = self.timeline.next_output();
                    self.publish(applied::AppliedKind::Locate, self.cause, None, next);
                })
            }
            action_lane::Event::Action { payload: Command::SetLoop(looped), .. } => {
                if looped.is_some_and(|r| r.start >= r.end || r.start < -MAX_POSITION || r.end > MAX_POSITION) {
                    return ActionResult::InvalidPosition;
                }
                // After the last block of a pass the renderer sits exactly at the loop end until
                // the next render wraps it. An engaged loop there is pre-wrap, so retargeting it
                // (a start-only edit keeps the end) must stay engaged; a loop that was not engaged
                // never wraps to a region behind the playhead.
                let engaged = looped.is_some_and(|r| self.render_position < r.end || (self.render_position == r.end && self.loop_engaged));
                self.epoch.checked_add(1).ok_or(timeline_map::MapError::Arithmetic).and_then(|epoch| {
                    self.timeline.set_loop(epoch, looped.map(|r| (r.start, r.end)), engaged)?;
                    self.epoch = epoch;
                    self.looped = looped;
                    if let Some(counting) = &mut self.count_in {
                        // The loop in force when the count-in ends is the latest one, not the one
                        // the Record command carried.
                        counting.looped = looped;
                    }
                    self.loop_engaged = engaged;
                    live.set_transport_epoch(transit_mix::TransportEpoch(epoch));
                    let next = self.timeline.next_output();
                    self.publish(applied::AppliedKind::Loop, self.cause, None, next);
                    Ok(())
                })
            }
            action_lane::Event::Action { payload: Command::Recording(on), .. } => {
                self.recording = on;
                Ok(())
            }
            action_lane::Event::Action { payload: Command::Note(event), .. } => {
                return ActionResult::Event(live.queue_event(&event));
            }
            action_lane::Event::Stop { .. } => {
                self.end_count_in();
                let result = self.change(None, false, None);
                self.playing = false;
                self.recording = false;
                self.end = None;
                self.loop_engaged = false;
                self.discard_pending = true;
                live.set_transport_epoch(transit_mix::TransportEpoch(self.epoch));
                live.reset();
                if let Ok(position) = self.timeline.position() {
                    self.render_position = position.sample;
                }
                if result.is_ok() {
                    let next = self.timeline.next_output();
                    self.publish(applied::AppliedKind::Stop, self.cause, None, next);
                }
                result
            }
            action_lane::Event::AllNotesOff { .. } => {
                live.all_notes_off();
                Ok(())
            }
        };
        if let Err(error) = result {
            self.timeline_fault = Some(error);
            live.fault();
        }
        result.map_or_else(ActionResult::Timeline, |()| ActionResult::Applied)
    }

    /// A Play's positions are within range and its loop is valid.
    fn playable(from: Samples, end: Option<Samples>, looped: Option<Range>) -> bool {
        (-MAX_POSITION..=MAX_POSITION).contains(&from)
            && end.is_none_or(|e| (-MAX_POSITION..=MAX_POSITION).contains(&e) && e >= from)
            && looped.is_none_or(|r| r.start < r.end && r.start >= -MAX_POSITION && r.end <= MAX_POSITION)
    }

    pub(super) fn consumed(&mut self, frames: usize, shared: &Shared) -> Result<(), timeline_map::MapError> {
        let frames = u32::try_from(frames).map_err(|_| timeline_map::MapError::Arithmetic)?;
        let mut error = None;
        self.timeline.advance(frames, |segment| {
            if let Err(e) = self.history.push(segment) {
                error = Some(e);
            }
        })?;
        if let Some(error) = error {
            return Err(error);
        }
        let position = self.timeline.position()?.sample;
        // A start leading in shows its own position until the frame that presents it (#725).
        // A Play waiting for its frame on the idle clock's grid shows its own position, playing.
        let shown = match (self.deferred, self.hold) {
            (Some(d), _) => d.from,
            (None, Some(hold)) if self.timeline.next_output() < hold.until => hold.sample,
            _ => {
                self.hold = None;
                position
            }
        };
        shared.position.store(shown, Ordering::Relaxed);
        shared.output_frame.store(self.timeline.next_output(), Ordering::Relaxed);
        shared.playing.store(self.playing || self.deferred.is_some(), Ordering::Relaxed);
        Ok(())
    }
}
