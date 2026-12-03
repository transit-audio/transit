//! Prepared callback integration. This is exercised before replacing the device
//! adapter: ownership, command budgets and render-ahead boundaries are shared.
use super::{AudioPorts, sources};
#[cfg(test)]
use super::{Control, endpoints};
use crate::{Shared, action_lane, device_clock::ClockKey, plan_bridge, timeline_map};
use crate::{device_clock, record::start};
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(test)]
use transit_mix::{PlanLimits, RenderTarget};
use transit_time::{MAX_POSITION, Range, Samples};

mod phase;
/// The transport's speed range, in thousandths (0.1x to 4x).
const MIN_SPEED: u32 = 100;
const MAX_SPEED: u32 = 4000;
use phase::{HOLD_CHANNELS, History, Phase};
mod align;
mod external;
#[cfg(test)]
pub(in crate::player) use external::FRAME_CLOCK_BASE;
#[cfg(test)]
pub(in crate::player) use external::MEASURE_NOTE_STAMPS;
mod midi;

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Play {
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
    },
    Record {
        ticket: start::Ticket,
        from: Option<Samples>,
        end: Option<Samples>,
        looped: Option<Range>,
        /// Click for this long first, with the transport parked at `from` (ignored when `from` is
        /// `None`, a punch in on the fly).
        count_in: Option<CountIn>,
    },
    Locate(Samples),
    /// Retarget (or clear) the loop while running, without reseeking.
    SetLoop(Option<Range>),
    Recording(bool),
    Note(transit_mix::InstrumentEvent),
}

/// A record count-in, measured on Main from the tempo map at the record start. The audio thread
/// only counts samples: the click phase ends, and Play with the recording latch begins, at exactly
/// `frames` project samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountIn {
    /// Length of the whole count-in in project samples.
    pub frames: Samples,
    /// Samples per beat.
    pub beat: Samples,
    /// Beats per bar (the first beat of each bar is accented).
    pub per_bar: u32,
}

/// A count-in under way: what to start when it ends.
#[derive(Debug, Clone, Copy)]
struct Counting {
    ticket: start::Ticket,
    from: Samples,
    end: Option<Samples>,
    looped: Option<Range>,
    plan: CountIn,
    left: Samples,
}

pub use crate::record::start::StartFailure;

impl StartFailure {
    /// The reason an action result refuses a recording start for; `None` when it gives none.
    fn of(result: ActionResult) -> Option<Self> {
        match result {
            ActionResult::RecordingClock(_) => Some(Self::Clock),
            ActionResult::Timeline(_) => Some(Self::Timeline),
            ActionResult::InvalidPosition => Some(Self::Position),
            ActionResult::RecordingSpeed => Some(Self::Speed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionResult {
    Applied,
    RecordingStarted(start::Point),
    RecordingClock(device_clock::Unavailable),
    RecordingNotPlaying,
    /// The transport's applied speed stayed other than 1x for the whole wait (#522).
    RecordingSpeed,
    RecordingCancelled,
    MidiClock(device_clock::Unavailable),
    MidiTimeline(timeline_map::MapError),
    MidiBuffered,
    /// Buffered using callback-relative scheduling, without a usable fitted map.
    MidiBufferedApproximate,
    MidiFull,
    InvalidPosition,
    Timeline(timeline_map::MapError),
    Event(transit_mix::EventOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderError {
    Timeline(timeline_map::MapError),
    HandlerFault,
    Panicked,
}

struct Transport {
    timeline: timeline_map::Timeline,
    history: timeline_map::History,
    epoch: u64,
    rate: timeline_map::Rate,
    /// The speed (x 1000) `rate` was made for: the one requested when it was last applied.
    speed: u32,
    /// The session and device rates `rate` is made from, at `speed`.
    sample_rate: u32,
    device_rate: u32,
    render_position: Samples,
    playing: bool,
    recording: bool,
    end: Option<Samples>,
    looped: Option<Range>,
    loop_engaged: bool,
    discard_pending: bool,
    count_in: Option<Counting>,
    timeline_fault: Option<timeline_map::MapError>,
    record_start: start::Publisher,
    clock_key: ClockKey,
    clock_map: Option<device_clock::ClockMap>,
    clock_now: Option<u64>,
    /// A recording start waiting for the output clock to validate, retried each block.
    waiting: Option<Waiting>,
    /// How long such a start may wait, in output frames (one second).
    wait_frames: u64,
    /// The shown position while a start leads in (#725): until the output frame `until`, which
    /// presents the start, the playhead shows `sample` rather than the frames before it, which
    /// still present what was rendered earlier.
    hold: Option<Hold>,
    /// A start led in during this action pass: at unit rate the converter's phase is rounded to the
    /// frame presenting it ([`Phase::realign`]), so equal rates pass samples through again after a
    /// fraction left by another speed (#725).
    realign: bool,
    /// The output converter's alignment for the #709 term is valid (ADR 0015, Amendment
    /// 2026-11-16, rule 10): leaving speed 1 invalidates it, and only a converter restart at speed 1
    /// restores it ([`Audio::restart_converter`]).
    aligned: bool,
}

/// See [`Transport::hold`].
#[derive(Debug, Clone, Copy)]
struct Hold {
    until: u64,
    sample: Samples,
}

/// A recording start that needs the device clock and is waiting for it to validate.
#[derive(Debug, Clone, Copy)]
struct Waiting {
    ticket: start::Ticket,
    from: Option<Samples>,
    end: Option<Samples>,
    looped: Option<Range>,
    /// The output frame after which the start falls back or fails.
    deadline: u64,
}

/// What the latch publishes besides the output frame and the session position.
#[derive(Debug, Clone, Copy)]
struct Basis {
    /// Host time of the output frame; 0 when the output clock has no validated map.
    host_ns: u64,
    /// The input frame chosen from the duplex stream's own position, when there is one.
    input_frame: Option<u64>,
    approximate: bool,
}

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

    /// A clock that may yet validate: wait for it rather than refuse.
    fn clock_may_validate(reason: device_clock::Unavailable) -> bool {
        matches!(reason, device_clock::Unavailable::WarmingUp | device_clock::Unavailable::Stale)
    }

    /// Make the timeline's rate follow the speed requested now (`requested`, x 1000, clamped),
    /// from the next consumed output frame. Called before every command is applied and at every
    /// block boundary, so a command always runs at the speed requested when it was applied: the
    /// host stores a speed before it sends the command that relies on it (#522).
    fn apply_speed(&mut self, requested: u32, live: &mut plan_bridge::Processing<'_>) -> Result<(), timeline_map::MapError> {
        let speed = requested.clamp(MIN_SPEED, MAX_SPEED);
        if speed == self.speed {
            return Ok(());
        }
        let rate = timeline_map::Rate::new(u64::from(self.sample_rate) * u64::from(speed), u64::from(self.device_rate) * 1000)?;
        let epoch = self.epoch.checked_add(1).ok_or(timeline_map::MapError::Arithmetic)?;
        self.timeline.change(epoch, None, rate, self.playing, self.looped.map(|r| (r.start, r.end)))?;
        self.rate = rate;
        self.epoch = epoch;
        live.set_transport_epoch(transit_mix::TransportEpoch(epoch));
        self.speed = speed;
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
    fn retry_waiting(&mut self, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> Option<ActionResult> {
        let waiting = self.waiting.take()?;
        let now = self.timeline.next_output();
        let patience = if now <= waiting.deadline { waiting.deadline } else { 0 };
        Some(self.record_within(waiting.ticket, waiting.from, waiting.end, waiting.looped, live, Some(patience), ahead))
    }

    /// [`Self::record`] from `from` at a block boundary where the converter runs on (the end of a
    /// count-in, #724): the block about to render is presented `ahead` output frames after the next
    /// consumed one, so that frame is the latch and the timeline reaches `from` there.
    fn record_ahead(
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
                self.waiting = Some(Waiting { ticket, from, end, looped, deadline });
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
                    self.waiting = Some(Waiting { ticket, from, end, looped, deadline });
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
        live.set_transport_epoch(transit_mix::TransportEpoch(self.epoch));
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

    fn change(&mut self, seek: Option<Samples>, playing: bool, looped: Option<Range>) -> Result<(), timeline_map::MapError> {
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
    fn command(&mut self, event: action_lane::Event<Command>, live: &mut plan_bridge::Processing<'_>, ahead: u64) -> ActionResult {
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
                if !(-MAX_POSITION..=MAX_POSITION).contains(&from)
                    || end.is_some_and(|e| !(-MAX_POSITION..=MAX_POSITION).contains(&e) || e < from)
                    || looped.is_some_and(|r| r.start >= r.end || r.start < -MAX_POSITION || r.end > MAX_POSITION)
                {
                    return ActionResult::InvalidPosition;
                }
                self.end_count_in();
                self.change(Some(from), true, looped).map(|()| {
                    self.render_position = from;
                    self.end = end;
                    self.loop_engaged = looped.is_some_and(|r| from < r.end);
                    // The converter runs on: what is sounding stays continuous (#725).
                    self.lead_in(from, ahead);
                    live.set_transport_epoch(transit_mix::TransportEpoch(self.epoch));
                })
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

    fn consumed(&mut self, frames: usize, shared: &Shared) -> Result<(), timeline_map::MapError> {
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
        let shown = match self.hold {
            Some(hold) if self.timeline.next_output() < hold.until => hold.sample,
            _ => {
                self.hold = None;
                position
            }
        };
        shared.position.store(shown, Ordering::Relaxed);
        shared.output_frame.store(self.timeline.next_output(), Ordering::Relaxed);
        shared.playing.store(self.playing, Ordering::Relaxed);
        Ok(())
    }
}

pub(super) struct Audio {
    pub(super) plans: plan_bridge::Audio,
    pub(super) actions: action_lane::Audio<Command, ActionResult>,
    pub(super) sources: sources::Audio,
    midi: Option<action_lane::Audio<super::ingress::Packet, ActionResult>>,
    midi_inbox: midi::Inbox,
    /// Clip events for external MIDI destinations (#61), to the MIDI output thread.
    external: Option<external::External>,
    /// Live MIDI copied out for a MIDI recording (preallocated by Main).
    capture: Option<crate::midi_capture::Sink>,
    /// The hardware-insert round-trip probe (control arms it; this thread plays and records).
    probe: Option<Arc<crate::hardware_probe::HwProbe>>,
    /// The probe's plan frame at the start of the pending block, while it is running.
    probe_block: Option<u64>,
    /// The pending block's live input was read with the #709 term in force: only then does the
    /// probe's click go through the output converter's reader (elsewhere it is the click as before).
    probe_aligned: bool,
    /// The External Instrument Measure (control arms it; this thread sends its notes through
    /// the MIDI output ring and records the return).
    ext_probe: Option<Arc<crate::external_probe::ExtProbe>>,
    /// The real-time render's capture (ADR 0027): control arms it; this thread copies the blocks
    /// the render keeps into its preallocated ring.
    render_tap: Option<Arc<crate::realtime_render::RenderTap>>,
    /// The browser's preview (#211): Main asks, a feeder decodes, this thread adds it after Main's
    /// master section. Never part of the plan.
    preview: Option<crate::preview::PreviewVoice>,
    /// Mono, Dim, Ref and the monitor level on Main's way to the device, and the live loudness of
    /// the mix (#366). Never part of the plan or of a render.
    monitor: Box<crate::monitor_path::MonitorStage>,
    /// The callback's phase marker (#162).
    marker: Option<Arc<crate::telemetry::PhaseMarker>>,
    transport: Transport,
    shared: Arc<Shared>,
    pending: usize,
    read: Phase,
    /// The rendered frames before the pending block that the converter's taps still reach (#525,
    /// #601). Cleared with `read` whenever the pending block is discarded.
    history: Box<History>,
    /// One output frame of the converter, every channel of the block.
    frame: Box<[f32; HOLD_CHANNELS]>,
    /// The largest rate a read can run at on this device: the session over the device rate at the
    /// fastest speed (4x). It bounds the history tail a block keeps.
    q_max: f64,
    /// The channel layout of the pending block (its width and where Main's and the sinks' channels
    /// go): a change clears the history, so no frame of an older layout is read into a new channel.
    layout: u64,
    sample_rate: u32,
    device_rate: u32,
    /// Output frames this Audio's callbacks consumed since the stream started: the output side of
    /// the live input's same-cycle anchor (#709).
    output_ordinal: u64,
    /// The #709 converter term of this session and device rate, in plan frames.
    term: u32,
    faulted: bool,
    /// An escaped panic may own a heap payload. Retain it with the audio holder
    /// until main reclaims that holder; do not destroy it during error handling.
    panic_payload: RetainedPanic,
    clock_reader: Option<device_clock::service::SnapshotReader>,
    clock_origin: device_clock::HostOrigin,
}

/// Payload ownership follows Audio back to Main. This separate field wrapper
/// also protects partial moves in test/retirement paths; Audio itself remains
/// movable into its matching endpoint bundle.
struct RetainedPanic(Option<Box<dyn std::any::Any + Send>>);
impl Drop for RetainedPanic {
    fn drop(&mut self) {
        if let Some(payload) = self.0.take()
            && let Err(secondary) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)))
        {
            std::mem::forget(secondary);
        }
    }
}

pub(super) struct InitError {
    pub(super) error: timeline_map::MapError,
    // A failed initialization returns every endpoint to main for retirement.
    pub(super) ports: Box<AudioPorts<Command, ActionResult>>,
}
impl std::fmt::Debug for InitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InitError").field("error", &self.error).finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(super) fn pair(
    target: RenderTarget,
    limits: PlanLimits,
    key: ClockKey,
    device_rate: u32,
    shared: Arc<Shared>,
) -> Result<(Control<Command, ActionResult>, Audio), timeline_map::MapError> {
    let (control, plans, actions) = endpoints(target, limits);
    let (_, sources) = sources::pair(&control.sessions.bridge).map_err(|_| timeline_map::MapError::Arithmetic)?;
    Audio::from_ports(AudioPorts { plans, actions, sources }, key, device_rate, shared)
        .map(|(audio, _)| (control, audio))
        .map_err(|failure| failure.error)
}

impl Audio {
    pub(super) fn fault(&mut self) {
        self.faulted = true;
        self.plans.fault();
        self.actions.fault();
        self.sources.fault();
        if let Some(midi) = &mut self.midi {
            midi.fault();
        }
        self.shared.playing.store(false, Ordering::Relaxed);
        self.publish_count_in();
    }
    /// Construct on main from the owner's exact endpoint bundle, before starting
    /// a callback. No second compiler, action lane or source registry is created.
    pub(super) fn from_ports(
        ports: AudioPorts<Command, ActionResult>,
        key: ClockKey,
        device_rate: u32,
        shared: Arc<Shared>,
    ) -> Result<(Self, start::Control), InitError> {
        let target = ports.plans.engine().active().target;
        let init = || {
            if target.device.0 != key.generation {
                return Err(timeline_map::MapError::WrongGeneration);
            }
            let rate = timeline_map::Rate::new(u64::from(target.sample_rate), u64::from(device_rate))?;
            let timeline = timeline_map::Timeline::new(key, 0, 0, 0, rate)?;
            Ok::<_, timeline_map::MapError>((rate, timeline, Phase::new(device_rate)?))
        };
        let (rate, timeline, read) = match init() {
            Ok(value) => value,
            Err(error) => return Err(InitError { error, ports: Box::new(ports) }),
        };
        let (record_control, record_start) = start::pair(transit_mix::EngineEpoch(key.generation));
        let monitor = crate::monitor_path::MonitorStage::new(target.sample_rate, &shared.monitor);
        Ok((
            Self {
                plans: ports.plans,
                actions: ports.actions,
                sources: ports.sources,
                midi: None,
                midi_inbox: midi::Inbox::new(),
                external: None,
                capture: None,
                probe: None,
                probe_block: None,
                probe_aligned: false,
                ext_probe: None,
                render_tap: None,
                preview: None,
                monitor,
                marker: None,
                shared,
                pending: 0,
                read,
                history: Box::new(History::new()),
                frame: Box::new([0.0; HOLD_CHANNELS]),
                q_max: f64::from(target.sample_rate) * f64::from(MAX_SPEED) / (f64::from(device_rate.max(1)) * 1000.0),
                layout: 0,
                sample_rate: target.sample_rate,
                device_rate,
                output_ordinal: 0,
                term: transit_model::converter_term(target.sample_rate, device_rate),
                faulted: false,
                panic_payload: RetainedPanic(None),
                clock_reader: None,
                clock_origin: device_clock::HostOrigin::default(),
                transport: Transport {
                    timeline,
                    history: timeline_map::History::default(),
                    epoch: 0,
                    rate,
                    speed: 1000,
                    sample_rate: target.sample_rate,
                    device_rate,
                    render_position: 0,
                    playing: false,
                    recording: false,
                    end: None,
                    looped: None,
                    loop_engaged: false,
                    discard_pending: false,
                    count_in: None,
                    timeline_fault: None,
                    record_start,
                    clock_key: key,
                    clock_map: None,
                    clock_now: None,
                    waiting: None,
                    wait_frames: u64::from(device_rate),
                    hold: None,
                    realign: false,
                    aligned: true,
                },
            },
            record_control,
        ))
    }

    pub(super) fn set_clock(&mut self, reader: Option<device_clock::service::SnapshotReader>, origin: device_clock::HostOrigin) {
        self.clock_reader = reader;
        self.clock_origin = origin;
    }

    pub(super) fn set_midi(&mut self, midi: action_lane::Audio<super::ingress::Packet, ActionResult>) {
        self.midi = Some(midi);
    }

    /// The MIDI output thread's playback producer (#61). Main, before the callback starts.
    pub(super) fn set_midi_out(&mut self, out: super::midi_out::Producer) {
        self.external = Some(external::External::new(out));
    }

    pub(super) fn set_probe(&mut self, probe: Arc<crate::hardware_probe::HwProbe>) {
        self.probe = Some(probe);
    }

    pub(super) fn set_ext_probe(&mut self, probe: Arc<crate::external_probe::ExtProbe>) {
        self.ext_probe = Some(probe);
    }

    pub(super) fn set_render_tap(&mut self, tap: Arc<crate::realtime_render::RenderTap>) {
        self.render_tap = Some(tap);
    }

    pub(super) fn set_preview(&mut self, voice: crate::preview::PreviewVoice) {
        self.preview = Some(voice);
    }

    pub(super) fn set_midi_capture(&mut self, capture: crate::midi_capture::Sink) {
        self.capture = Some(capture);
    }

    /// Main only, after callback quiescence. Retained panic payloads are dropped
    /// here; plugin and session owners travel back through RuntimeControl::retire.
    pub(super) fn into_ports(self) -> AudioPorts<Command, ActionResult> {
        AudioPorts { plans: self.plans, actions: self.actions, sources: self.sources }
    }
    fn consumed(&mut self, frames: usize) -> Result<(), timeline_map::MapError> {
        self.transport.consumed(frames, &self.shared)?;
        if self.transport.playing
            && !self.transport.loop_engaged
            && let Some(end) = self.transport.end
            && self.transport.timeline.position()?.sample >= end
        {
            self.transport.change(Some(end), false, None)?;
            self.transport.end = None;
            self.transport.render_position = end;
            self.restart_converter();
            self.plans.processing().set_transport_epoch(transit_mix::TransportEpoch(self.transport.epoch));
            self.plans.reset();
            self.shared.position.store(end, Ordering::Relaxed);
            self.shared.playing.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    /// The pending block's channel layout as one number: its width and the device channel of each of
    /// Main's and the sinks' channels (FNV-1a; no allocation).
    fn layout_key(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        };
        eat(self.plans.output().len() as u64);
        for &d in self.plans.main_dest() {
            eat(u64::from(d));
        }
        eat(u64::MAX);
        for &d in self.plans.sink_dest() {
            eat(u64::from(d));
        }
        h
    }

    /// Discard the pending block and the converter's history: the next output frame reads frame 0
    /// of a fresh render. On a locate, a stop or a count-in start (`discard_pending`) and at the
    /// transport's end; a new device or stream builds a new `Audio`. Play and Record run the
    /// converter on instead and lead in to the frame presenting their start (#725), unless the
    /// timeline cannot represent that lead.
    fn restart_converter(&mut self) {
        self.pending = 0;
        self.read.reset();
        self.history.reset();
        // Rule 10: a restart at speed 1 restores the #709 alignment; the live input is then read
        // from the new coordinates.
        self.transport.aligned = self.transport.speed == 1000;
    }

    /// After commands or a start at a block boundary: restart the converter when one asked for it
    /// (`discard_pending`), else, after a start that led in, round its phase at unit rate so equal
    /// rates pass samples through from the frame presenting the start ([`Phase::realign`], #725).
    fn converter_follows_starts(&mut self) {
        let realign = std::mem::take(&mut self.transport.realign);
        if std::mem::take(&mut self.transport.discard_pending) {
            self.restart_converter();
        } else if realign {
            self.read.realign(self.pending, u64::from(self.sample_rate) * u64::from(self.transport.speed));
        }
    }

    /// The callback enters `phase` (#162): one clock read and relaxed stores.
    fn mark(&self, phase: crate::telemetry::Phase) {
        if let Some(marker) = &self.marker {
            marker.enter(phase, None);
        }
    }

    pub(super) fn set_phase_marker(&mut self, marker: Arc<crate::telemetry::PhaseMarker>) {
        self.plans.set_phase_marker(Arc::clone(&marker));
        self.marker = Some(marker);
    }

    /// Apply the speed requested now to the transport at a block boundary (#522).
    fn follow_speed(&mut self) -> Result<(), timeline_map::MapError> {
        let requested = self.shared.speed.load(Ordering::Relaxed);
        let mut live = self.plans.processing();
        self.transport.apply_speed(requested, &mut live)
    }

    fn service_actions(&mut self, budget: &mut action_lane::Budget) {
        // Tests only: this actions service applies nothing, as if every command submitted so far
        // reached the lane just after it; the MIDI service below still runs (one atomic swap per
        // call; this service runs several times per callback).
        #[cfg(feature = "test-hooks")]
        let skip = self.shared.skip_actions.swap(false, Ordering::AcqRel);
        #[cfg(not(feature = "test-hooks"))]
        let skip = false;
        if !skip {
            self.service_lanes(budget);
        }
        self.service_midi(budget);
        self.shared.playing.store(self.transport.playing && !self.faulted, Ordering::Relaxed);
        self.publish_count_in();
    }

    /// The source and action lanes: revocations, then transport and note commands.
    fn service_lanes(&mut self, budget: &mut action_lane::Budget) {
        let source_report = self.sources.service(budget, &mut self.plans, &mut |port, generation, live| {
            live.revoke_source(port, generation);
            Ok(())
        });
        if source_report.faulted {
            self.faulted = true;
            self.plans.fault();
        }
        let transport = &mut self.transport;
        let sources = &self.sources;
        let requested = &self.shared.speed;
        let (read, pending, sample_rate) = (self.read, self.pending, u64::from(self.sample_rate));
        let report = self.actions.service(budget, &mut self.plans, &mut |event, live| {
            if let action_lane::Event::Action { payload: Command::Note(note), .. } = event
                && !sources.permits(note.source.port, note.source.generation)
            {
                return ActionResult::Event(transit_mix::EventOutcome::RevokedSource);
            }
            // The speed requested when this command is applied, wherever the callback services
            // it (#522): never one read earlier in the callback.
            if let Err(error) = transport.apply_speed(requested.load(Ordering::Relaxed), live) {
                transport.timeline_fault = Some(error);
                live.fault();
                return ActionResult::Timeline(error);
            }
            // A start presents its first block where the converter, running on, reaches the frame
            // after the pending block (#725); none is left once an earlier command of this pass
            // asked for a restart.
            let ahead = if transport.discard_pending { 0 } else { read.ahead_after(pending, sample_rate * u64::from(transport.speed)) };
            transport.command(event, live, ahead)
        });
        self.faulted |= report.faulted || self.transport.timeline_fault.is_some();
        self.converter_follows_starts();
    }

    /// What the UI reads of the count-in: samples left, and the whole length.
    fn publish_count_in(&self) {
        let (left, total) = self.transport.count_in.filter(|_| !self.faulted).map_or((0, 0), |c| (c.left, c.plan.frames));
        self.shared.metro.count_in_total.store(total, Ordering::Relaxed);
        self.shared.metro.count_in_left.store(left, Ordering::Relaxed);
    }

    fn service_midi(&mut self, budget: &mut action_lane::Budget) {
        let Some(midi) = &mut self.midi else { return };
        let sources = &self.sources;
        let state = &self.transport;
        let inbox = &mut self.midi_inbox;
        let capture = &mut self.capture;
        let report = midi.service(budget, &mut self.plans, &mut |event, live| {
            let action_lane::Event::Action { payload: packet, .. } = event else {
                live.all_notes_off();
                return ActionResult::Applied;
            };
            // Worker admission is provisional: Stop can capture raw input after
            // the worker popped it and before this final dispatch.
            if !sources.permits_sequence(packet.source.port, packet.source.generation, packet.raw.seq) {
                return ActionResult::Event(transit_mix::EventOutcome::RevokedSource);
            }
            let mapped =
                state.clock_map.zip(state.clock_now).and_then(|(map, now)| map.host_to_frame(state.clock_key, packet.raw.host_arrival_ns, now).ok());
            // Live playing remains available during warmup, invalid estimates or
            // expiry. Use the consumed device ordinal at audio admission, plus
            // the same explicit frame lookahead. This is approximate monitoring,
            // not a replacement clock map or a recording-placement calibration.
            // Original arrival/sequence and every source check remain intact.
            let output = mapped.unwrap_or_else(|| state.timeline.next_output());
            let Some(output) = output.checked_add(u64::from(packet.lookahead)) else {
                return ActionResult::MidiTimeline(timeline_map::MapError::Arithmetic);
            };
            // A track with an external destination (#61) gets its live input from the MIDI
            // output thread's echo; here it is only captured for a recording.
            let result = if packet.deliver {
                inbox.admit(packet, output, mapped.is_none(), sources)
            } else if mapped.is_none() {
                ActionResult::MidiBufferedApproximate
            } else {
                ActionResult::MidiBuffered
            };
            // A MIDI recording keeps what the instrument is given, at the frame it is given it:
            // while the transport records, and during a record count-in (#327: pickups played
            // over the click join the take, Logic's behavior), never blocking. The output frame
            // runs on through the count-in to the latch, so a pickup lands before the latch by
            // the count-in left when it was played. A rack's input is not recorded yet (ADR 0034,
            // slice 1): the rack holds no takes.
            if matches!(result, ActionResult::MidiBuffered | ActionResult::MidiBufferedApproximate)
                && packet.target.1 != transit_mix::RACK_SLOT
                && (state.count_in.is_some() || (state.recording && state.playing))
                && let Some(capture) = capture
            {
                capture.push(crate::midi_capture::CapturedEvent {
                    frame: output,
                    track: packet.target.0,
                    channel: packet.source.channel,
                    message: packet.message,
                    approximate: result == ActionResult::MidiBufferedApproximate,
                });
            }
            #[cfg(feature = "test-hooks")]
            if let Some(capture) = capture {
                capture.note_decided();
            }
            result
        });
        self.faulted |= report.faulted;
    }

    fn render_next(&mut self, quantum: usize, actions: &mut action_lane::Budget) -> Result<(), timeline_map::MapError> {
        if self.transport.waiting.is_some() {
            // The clock was warming up when Record arrived: try again at this block boundary.
            let mut live = self.plans.processing();
            let ahead = self.read.ahead(u64::from(self.sample_rate) * u64::from(self.transport.speed));
            // A failure is published through the ticket's stage (ADR 0062 section 6).
            if self.transport.retry_waiting(&mut live, ahead).is_some() {
                self.converter_follows_starts();
            }
        }
        if let Some(counting) = self.transport.count_in.filter(|c| c.left <= 0) {
            // The count-in ended exactly at the previous block's last sample: start Play and the
            // recording latch now, for the block about to render. The converter runs on, so
            // anything sounding across the latch stays continuous: at a converted rate the block
            // about to render is presented its lead after the next consumed frame, and that frame
            // is the latch (#724). At equal rates the lead is 0. Nothing is pending; a restart is
            // asked for only when the timeline cannot represent the lead.
            self.transport.count_in = None;
            let ahead = self.read.ahead(u64::from(self.sample_rate) * u64::from(self.transport.speed));
            let mut live = self.plans.processing();
            // A failure leaves the transport parked; `record` published it through the ticket's
            // stage (ADR 0062 section 6).
            let _ = self.transport.record_ahead(counting.ticket, counting.from, counting.end, counting.looped, &mut live, ahead);
            self.converter_follows_starts();
            self.publish_count_in();
        }
        let gain = f32::from_bits(self.shared.metro.gain.load(Ordering::Relaxed));
        let gain = if gain.is_finite() { gain.clamp(0.0, 8.0) } else { 1.0 };
        let state = &mut self.transport;
        if state.playing
            && state.loop_engaged
            && let Some(range) = state.looped
            && state.render_position >= range.end
        {
            // The previous pending block has been consumed before render_next.
            // Timeline already advanced through that wrap; preserve its precise
            // consumed position/iteration when issuing the new event identity.
            state.change(None, state.playing, state.looped)?;
            self.plans.processing().set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
            state.render_position = range.start;
        }
        let mut frames = quantum.clamp(1, self.plans.engine().max_block());
        if state.playing
            && state.loop_engaged
            && let Some(range) = state.looped
        {
            frames = frames.min(usize::try_from(range.end - state.render_position).map_err(|_| timeline_map::MapError::Arithmetic)?);
        } else if state.playing
            && let Some(end) = state.end
        {
            if state.render_position >= end {
                state.change(Some(end), false, None)?;
                state.end = None;
                self.plans.processing().set_transport_epoch(transit_mix::TransportEpoch(state.epoch));
                self.plans.reset();
            } else {
                frames = frames.min(usize::try_from(end - state.render_position).map_err(|_| timeline_map::MapError::Arithmetic)?);
            }
        }
        let counting = state.count_in;
        if let Some(c) = counting {
            frames = frames.min(usize::try_from(c.left).unwrap_or(usize::MAX));
        }
        self.plans.set_processing(!state.playing, state.recording, self.shared.editors_open.load(Ordering::Relaxed));
        self.plans.set_monitor_armed(self.shared.monitor_armed.load(Ordering::Relaxed));
        let click = counting.map(|c| transit_mix::CountInClick { elapsed: c.plan.frames - c.left, beat: c.plan.beat, per_bar: c.plan.per_bar });
        // A real-time render keeps Main as an offline render would: without the metronome, which
        // is not delay-compensated and is never part of a bounce (ADR 0027 decision 1).
        let gain = if self.render_tap.as_ref().is_some_and(|t| t.busy()) { 0.0 } else { gain };
        self.plans.set_metronome(gain, click);
        if let Some(marker) = &self.marker {
            marker.enter(crate::telemetry::Phase::MidiDispatch, None);
        }
        self.midi_inbox.dispatch(
            self.read,
            state.timeline.next_output(),
            u64::from(self.sample_rate) * u64::from(self.transport.speed),
            frames,
            actions,
            &self.sources,
            &mut self.plans,
        )?;
        let external_block = if self.external.is_some() {
            let block = self.external_block(frames);
            if let Some(external) = &mut self.external {
                external.block(self.plans.engine().session(), block);
            }
            Some(block)
        } else {
            None
        };
        let state = &mut self.transport;
        let block_output = state.timeline.next_output();
        // The render workers' deadline counts from the device callback's entry, not from here,
        // at the engine's share (#172): the device's callback reaches the engine first, so the
        // share follows the buffer the device runs (a compare when it is unchanged).
        self.plans.set_callback_deadline(std::time::Duration::from_nanos(frames as u64 * 1_000_000_000 / u64::from(self.sample_rate.max(1))));
        // The mixer owns each processor's suspension rules. A completed note
        // release does not prove that its envelope or any downstream tail ended.
        self.plans.render(state.render_position, frames);
        // A render-worker overrun in this block (strips were silence, ADR 0029) is marked in the
        // MIDI take journal while a pass records. The take itself is unaffected: MIDI is captured
        // at admission (`service_midi`, before any render) and audio by the input callback
        // (`record.rs`), neither of which waits on the strip render.
        let overruns = self.plans.block_overruns();
        if overruns > 0
            && state.recording
            && state.playing
            && state.count_in.is_none()
            && let Some(capture) = &mut self.capture
        {
            capture.mark_overrun(crate::midi_capture::OverrunMark { frame: block_output, strips: overruns });
        }
        // The live loudness reads Main's post-fader mix as rendered, before the preview and the
        // monitor path join it (#366). A start from a stop resets it.
        let channels = self.plans.engine().main_channels();
        let running = state.playing || state.count_in.is_some();
        let program = self.plans.engine().program_before_click().unwrap_or_else(|| self.plans.output());
        self.monitor.measure(&self.shared.monitor, program, channels, frames, running);
        // A real-time render keeps Main and the External Instruments' returns of this block, as
        // live playback renders and reads them (ADR 0027): a copy into its ring, nothing more.
        if let Some(tap) = &self.render_tap {
            tap.block(state.playing, state.render_position, frames, self.plans.engine().latency, self.plans.output(), self.plans.input());
        }
        // The browser's preview joins Main after the master section and after the render tap took
        // its copy, so it is heard and never printed, metered or routed (#211). A transport start
        // (a count-in included) stops it.
        if let Some(preview) = &mut self.preview {
            let channels = self.plans.engine().main_channels();
            preview.mix(self.plans.output_mut(), channels, frames, state.playing || state.count_in.is_some());
        }
        // The monitor path last (#366): Mono, Dim, Ref and the monitor level act on what reaches the
        // device only, after the meters, the render tap and the preview.
        self.monitor.apply(&self.shared.monitor, self.plans.output_mut(), channels, frames);
        // An External Instrument Measure records the return the plan read for this block and
        // sends the notes due at its first frame, stamped with that frame's presentation time.
        if let (Some(probe), Some(external), Some(block)) = (&self.ext_probe, &mut self.external, external_block) {
            external.measure(probe, &block, self.plans.input(), frames, self.plans.input_backlog(), self.plans.input_aligned());
        }
        // The hardware probe records the return of this block; the click for it is added as the
        // block plays (`fill_inner`).
        self.probe_aligned = self.plans.input_aligned();
        self.probe_block = self.probe.as_ref().and_then(|p| {
            p.note_alignment(self.plans.input_aligned());
            p.record_block(self.plans.input(), frames)
        });
        self.pending = frames;
        if let Some(c) = &mut state.count_in {
            c.left -= frames as i64;
            self.publish_count_in();
        }
        let state = &mut self.transport;
        if state.playing {
            state.render_position =
                state.render_position.checked_add(frames as i64).filter(|p| *p <= MAX_POSITION).ok_or(timeline_map::MapError::Arithmetic)?;
        }
        Ok(())
    }

    /// The block about to render as the external MIDI scheduler sees it: its first sample's
    /// presentation time from the device clock map (else the callback-entry fallback).
    fn external_block(&self, frames: usize) -> external::Block {
        let state = &self.transport;
        let step = u64::from(self.sample_rate) * u64::from(state.speed);
        let output = state.timeline.next_output();
        let ns_per_output = 1e9 / f64::from(self.device_rate.max(1));
        let base = match (state.clock_map, state.clock_now) {
            (Some(map), Some(now)) => map.frame_to_host(state.clock_key, output, now).ok(),
            _ => None,
        }
        .or_else(|| self.external.as_ref().and_then(|e| e.fallback_host(output, ns_per_output)));
        let ns_per_frame = self.read.ratio(step) * ns_per_output;
        let lead = self.read.lead(step) * ns_per_output;
        let host_ns = base.map(|base| if lead < 0.0 { base.saturating_sub((-lead) as u64) } else { base.saturating_add(lead as u64) });
        // The mix holds every software path back by its delay compensation A (the device latency
        // of the plan: Main's arrival plus the master inserts) before it plays: a sample rendered
        // at frame R is heard at P(R) + A / r. A bare MIDI-out track's notes for that sample go out
        // then too, so a synth heard outside the plan stays with the delayed mix. An External
        // Instrument's notes go out at P(R) with no delay: its return comes back through the plan,
        // which compensates it like any other path (ADR 0020 decision 2). `Block::host_for` picks.
        let delay = self.plans.engine().latency as f64 * ns_per_frame;
        let delay_ns = if delay.is_finite() && delay > 0.0 { delay as u64 } else { 0 };
        let plan = self.plans.engine().active().generation;
        external::Block { playing: state.playing, position: state.render_position, frames, host_ns, delay_ns, ns_per_frame, plan }
    }

    /// One device callback shares these budgets across all scratch chunks and mix blocks.
    /// No Session/plan owner is dropped here. The device-rate converter is the band-limited
    /// reader (#601, `phase.rs`).
    pub(super) fn fill(
        &mut self,
        out: &mut [f32],
        channels: usize,
        plans: &mut plan_bridge::CallbackBudget,
        actions: &mut action_lane::Budget,
    ) -> Result<(), RenderError> {
        let was_faulted = self.faulted || self.plans.faulted();
        let mut error = if was_faulted {
            None
        } else {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.fill_inner(out, channels, plans, actions))) {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(RenderError::Timeline(error)),
                Err(payload) => {
                    self.panic_payload.0 = Some(payload);
                    Some(RenderError::Panicked)
                }
            }
        };
        if !was_faulted && error.is_none() && (self.faulted || self.plans.faulted()) {
            error = Some(self.transport.timeline_fault.map_or(RenderError::HandlerFault, RenderError::Timeline));
        }
        if was_faulted || error.is_some() {
            self.faulted = true;
            self.transport.playing = false;
            self.shared.playing.store(false, Ordering::Relaxed);
            self.plans.fault();
            self.actions.fault();
            self.sources.fault();
            if let Some(midi) = &mut self.midi {
                midi.fault();
                midi.service(actions, &mut self.plans, &mut |_, _| ActionResult::Timeline(timeline_map::MapError::Invalid));
            }
            // Keep returning work under the SAME callback budgets. No plugin calls
            // or successful urgent acknowledgments are fabricated after failure.
            self.actions.service(actions, &mut self.plans, &mut |_, _| ActionResult::Timeline(timeline_map::MapError::Invalid));
            self.plans.return_pending(plans);
            self.plans.clear_meters();
            out.fill(0.0);
        }
        error.map_or(Ok(()), Err)
    }

    fn fill_inner(
        &mut self,
        out: &mut [f32],
        channels: usize,
        plans: &mut plan_bridge::CallbackBudget,
        actions: &mut action_lane::Budget,
    ) -> Result<(), timeline_map::MapError> {
        // fill() excludes an already-faulted local state before entering here.
        out.fill(0.0);
        if let Some(reader) = &mut self.clock_reader {
            self.transport.clock_map = reader.poll().map;
            self.transport.clock_now = self.clock_origin.now_ns();
        }
        if let Some(external) = &mut self.external {
            let now = self.transport.clock_now.or_else(|| self.clock_origin.now_ns());
            #[cfg(test)]
            let now = external::frame_clock_now(self.transport.timeline.next_output(), self.device_rate).or(now);
            external.callback(now, self.transport.timeline.next_output());
        }
        let channels = channels.max(1);
        self.mark(crate::telemetry::Phase::Service);
        self.service_actions(actions);
        if self.faulted {
            return Ok(());
        }
        self.plans.service(plans, self.pending == 0);
        self.service_actions(actions);
        if self.faulted {
            return Ok(());
        }
        self.follow_speed()?;
        let mut step = u64::from(self.sample_rate) * u64::from(self.transport.speed);
        let callback_frames = out.len() / channels;
        // The device callback's last output frame, counted from the stream's start (#709): this
        // chunk's frames and those of the callback after it (`rest`).
        let rest = plans.rest();
        let last = self.output_ordinal.wrapping_add((callback_frames + rest) as u64).wrapping_sub(1);
        self.output_ordinal = self.output_ordinal.wrapping_add(callback_frames as u64);
        let mut consumed = 0;
        'frames: for (at, frame) in out.chunks_exact_mut(channels).enumerate() {
            // The next block is rendered as soon as this output frame's taps reach into it (#525,
            // #601); the frames before it that the taps still reach are kept.
            while self.read.needs(self.pending, step) {
                self.consumed(consumed)?;
                consumed = 0;
                let tail = self.read.reachable_tail(self.pending, step, self.q_max);
                self.history.keep(self.plans.output(), self.pending, tail);
                self.read.remove(self.pending)?;
                self.pending = 0;
                self.plans.service(plans, true);
                self.service_actions(actions);
                if self.faulted {
                    break 'frames;
                }
                // A speed changed since the callback began reaches the converter here, at the
                // block boundary, with no frame rendered at the old one (#522).
                self.follow_speed()?;
                step = u64::from(self.sample_rate) * u64::from(self.transport.speed);
                // Only what this callback still reads (#724): up to the converter's reach at its
                // last frame, never a whole callback started mid-callback, so the block ends with
                // the callback and its live input is not held one callback late.
                let quantum = self.read.reach(callback_frames - at, step, self.plans.engine().max_block())?;
                let coordinates = self.input_coordinates(last, callback_frames - at - 1 + rest, step);
                self.plans.set_input_coordinates(coordinates);
                self.render_next(quantum, actions)?;
                // A new plan with another channel layout: the kept frames are the old layout's.
                let layout = self.layout_key();
                if layout != self.layout {
                    self.history.reset();
                    self.layout = layout;
                }
            }
            let output = self.plans.output();
            // Equal rates at speed 1 and a whole position: the frame itself, as before #601.
            let whole = self.read.whole(step).filter(|i| *i < self.pending);
            let width = output.len().min(HOLD_CHANNELS);
            if whole.is_none() {
                let (x, q) = self.read.position(step);
                self.history.frame(output, self.pending, x, q, &mut self.frame[..width]);
            }
            let converted = &self.frame[..width];
            let sample = |channel: usize| match whole {
                Some(i) => output.get(channel).and_then(|c| c.get(i)).copied().unwrap_or(0.0),
                None => converted.get(channel).copied().unwrap_or(0.0),
            };
            {
                // The block holds Main's channels, then the output sinks' (ADR 0015). With sinks,
                // everything is summed per device channel first and clamped once after.
                let main_len = self.plans.main_dest().len();
                let sinks = self.plans.sink_dest();
                let limit = |v: f32| if sinks.is_empty() { v.clamp(-1.0, 1.0) } else { v };
                if main_len > 2 && channels < main_len {
                    let (mut left, mut right) = (0.0f32, 0.0f32);
                    for (channel, &(l, r)) in self.plans.fold().iter().enumerate().take(main_len) {
                        let value = sample(channel);
                        left += value * l;
                        right += value * r;
                    }
                    if let Some(out) = frame.first_mut() {
                        *out = limit(left);
                    }
                    if let Some(out) = frame.get_mut(1) {
                        *out = limit(right);
                    }
                } else {
                    // The frame was zeroed above: device channels outside Main's path stay silent.
                    for (channel, &dest) in self.plans.main_dest().iter().enumerate() {
                        if let Some(out) = frame.get_mut(usize::from(dest)) {
                            *out = limit(sample(channel));
                        }
                    }
                }
                if !sinks.is_empty() {
                    for (k, &dest) in sinks.iter().enumerate() {
                        if let Some(out) = frame.get_mut(usize::from(dest)) {
                            *out += sample(main_len + k);
                        }
                    }
                    for out in frame.iter_mut() {
                        *out = out.clamp(-1.0, 1.0);
                    }
                }
            }
            // With the #709 term in force the click is read through the output converter like the
            // render (the block's frame itself where the converter passes frames through, else its
            // reader at `x`); elsewhere it is the click as before, at the render frame at or before
            // the output frame (index -1: the previous block's last frame).
            if let (Some(probe), Some(origin)) = (&self.probe, self.probe_block) {
                if self.probe_aligned {
                    let (x, q) = self.read.position(step);
                    probe.add_click(frame, origin, whole, x, q);
                } else if let Some(at) = origin.checked_add_signed(self.read.index() as i64) {
                    probe.add_click_at(frame, at);
                }
                for out in frame.iter_mut() {
                    *out = out.clamp(-1.0, 1.0);
                }
            }
            self.read.advance(step)?;
            consumed += 1;
        }
        if self.faulted {
            out.fill(0.0);
            return Ok(());
        }
        self.consumed(consumed)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
