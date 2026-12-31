//! A punch's press on the host (ADR 0073 definition 1.6, rules 3.12 and 3.13, step S5).
//!
//! When Record is admitted while playing (a punch in on the fly), the pass's ticket carries the
//! press: the host time of the admission, or a mapped controller's arrival time, and the input's
//! newest committed frame for the degraded fallback. The take writer decides the press lead at the
//! latch and writes it at once, its take files' descriptors saying what they hold (ADR 0073
//! amendment 2026-12-13, part 6: nothing waits for the autosave). The host then writes the decision
//! and the lead's pieces through the transport history the latch carried (in pieces across loop
//! wraps) into every audio take of the recovery plan, so completion and recovery find the plan
//! agreeing with each file. A plan that never lands only makes recovery place the verified lead
//! linearly, marked: it never costs the audio.

use super::*;
use transit_engine::take_placement::LeadPiece;
use transit_playback::record::press::PressLead;

/// The host's state of the pass's press.
#[derive(Default)]
pub(crate) struct PressPass {
    /// The press of the Record being admitted, until the arm takes it.
    pending: Option<transit_playback::record::start::Press>,
    /// A mapped controller's Record arrival time, for the next admission (definition 1.6).
    pub(crate) controller_arrival: Option<u64>,
    /// The press lead's pieces are in the plan.
    planned: bool,
    /// The writer's decision is in the plan.
    decided: bool,
    /// The pass's audio takes were armed with the take-origin chunk (a pressed ticket with the
    /// pass's origin): its plan declares the format (ADR 0073 amendment 2026-12-13, part 4.3).
    pub(super) format: bool,
    /// The last placed MIDI pass whose ticket is watched for an interruption mark (option B, B3).
    watch: Option<PressWatch>,
}

/// Option B (ADR 0073 gate 2, B3): a placed MIDI pass's ticket, watched after its placement, so an
/// interruption the audio thread marks after the placement read its state (review delta4 section 2:
/// the mark follows Main's drain, and the pass's end receipt follows the mark) is still said; read
/// for every ticketed MIDI pass, pressed or started from stop (sections 3A and 3B).
/// The ring-overflow mark (`press_lost`) is watched the same way (qualifying review 2A): one the
/// audio thread sets after a live journal update froze the plan's value is said once, never
/// suppressed by the frozen value.
pub(crate) struct PressWatch {
    reader: transit_playback::record::start::Reader,
    tracks: Vec<transit_model::TrackId>,
    pass: Option<transit_model::PassId>,
    said: bool,
    /// The overflow mark was said (with the placement, from the plan, or later here).
    lost_said: bool,
}

impl PressPass {
    /// The press the arm hands the pass's ticket.
    pub(super) fn take_pending(&mut self) -> Option<transit_playback::record::start::Press> {
        self.pending.take()
    }
}

impl StudioApp {
    /// At Record's admission (before the arm): a punch in on the fly gets its press; any other
    /// start none.
    pub(super) fn take_press(&mut self, punch: bool) {
        let arrival = self.press_pass.controller_arrival.take();
        // The previous pass stays watched until its receipts are in (B3).
        let watch = self.press_pass.watch.take();
        self.press_pass = PressPass { watch, ..PressPass::default() };
        if punch {
            // The press in the host clock domain, taken by the Player whether or not an audio input
            // is open (N7 ruling 4); an open input adds its fallback frame for the audio take, and
            // a fallback it cannot give never costs the press.
            let fallback = self.recorder.as_ref().and_then(transit_playback::record::Recorder::press_fallback);
            self.press_pass.pending = match &self.player {
                Some(player) => player.press(arrival).map(|press| transit_playback::record::start::Press { fallback, ..press }),
                None => self.recorder.as_ref().and_then(|r| r.press(arrival)),
            };
        }
    }

    /// Each audio take's press lead pieces into `plan`, every take walked back by its own shift (an
    /// External Instrument's return, ADR 0073 amendment 2026-12-16; a HEARD take's `D_L` with the
    /// heard switch on; 0 for every other take). A take gets its pieces as soon as its OWN shift is
    /// known (an ordinary take's is 0 from its preparation): a take whose shift is not latched yet waits alone and never holds back
    /// another take's recovery. Returns (whether a take's pieces changed, whether every take has
    /// them); neither before the writer kept its lead and the latch carried its history.
    fn plan_press_pieces(&self, plan: &mut transit_engine::io::Recording) -> (bool, bool) {
        let shifts: Vec<Option<u64>> =
            plan.takes.iter().map(|t| (!t.placement.is_some_and(|p| p.shift.is_none())).then(|| self.take_shift_frames(plan, t.track))).collect();
        let (mut changed, mut all) = (false, true);
        let mut made: Vec<(u64, Vec<LeadPiece>)> = Vec::new();
        for (take, shift) in plan.takes.iter_mut().zip(shifts) {
            let Some(shift) = shift else {
                all = false;
                continue;
            };
            let pieces = match made.iter().find(|(s, _)| *s == shift) {
                Some((_, pieces)) => pieces.clone(),
                None => {
                    let Some(pieces) = self.press_pieces(shift) else { return (changed, false) };
                    made.push((shift, pieces.clone()));
                    pieces
                }
            };
            if take.press_lead != pieces {
                take.press_lead = pieces;
                changed = true;
            }
        }
        (changed, all)
    }

    /// The press lead's pieces, once the writer kept it and the latch carried its history, walked
    /// back by `shift` output frames.
    fn press_pieces(&self, shift: u64) -> Option<Vec<LeadPiece>> {
        let r = self.recorder.as_ref()?;
        let PressLead::Written { frames } = r.press_lead() else { return None };
        let point = r.applied_start()?;
        let history = r.start_reader()?.press_history()?;
        let pieces = transit_playback::timeline_map::press::lead_pieces(&history.segments, point.output_frame, point.position.sample, frames, shift);
        if pieces.approximate {
            log::warn!("recording: part of the press lead lies beyond the transport history kept; it is placed linearly and the take is approximate");
            r.mark_press_approximate();
        }
        Some(pieces.pieces.into_iter().map(|(at, len)| LeadPiece { at, len }).collect())
    }

    /// The take writer's decision ([`transit_playback::record::Recorder::press_decision`]) into
    /// `plan`: the latch's identity and each audio take's raw lead in file frames, so completion,
    /// recovery and kept-pass placement find the plan agreeing with each take file's descriptor
    /// (ADR 0073 amendment 2026-12-13, 4.2). Audio only: the MIDI side never reads it. False before
    /// the writer decided.
    fn plan_press_decision(&self, plan: &mut transit_engine::io::Recording) -> bool {
        let Some(d) = self.recorder.as_ref().and_then(transit_playback::record::Recorder::press_decision) else { return false };
        plan.latch_id = Some(transit_engine::take_placement::LatchId { transport: d.transport, output_frame: d.latch_output_frame });
        // What the lead lacks, apart from where it lies (#846).
        let missing = self.recorder.as_ref().map(transit_playback::record::Recorder::press_missing).filter(|frames| *frames > 0);
        for take in &mut plan.takes {
            (take.press_frames, take.press_missing) = (Some(d.lead_frames), missing);
        }
        true
    }

    /// Every frame (and before a pass is placed): the writer's decision and its lead's pieces into
    /// the plan once each, each followed by an autosave; nothing waits for it to land.
    pub(crate) fn follow_press_lead(&mut self) {
        if !self.press_pass.decided
            && let Some(mut plan) = self.take_plan.take()
        {
            let decided = self.plan_press_decision(&mut plan);
            self.take_plan = Some(plan);
            if decided {
                self.press_pass.decided = true;
                if let Some(root) = self.autosave_dir.clone() {
                    self.queue_autosave(root);
                }
            }
        }
        if self.press_pass.planned {
            return;
        }
        let Some(mut plan) = self.take_plan.take() else { return };
        let (changed, planned) = self.plan_press_pieces(&mut plan);
        self.take_plan = Some(plan);
        self.press_pass.planned = planned;
        if changed && let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// After the writer finished: `plan` carries the writer's decision and names the press lead the
    /// take file holds, or none.
    pub(super) fn plan_press_lead(&mut self, plan: &mut transit_engine::io::Recording) {
        self.plan_press_decision(plan);
        let lead = self.recorder.as_ref().map(transit_playback::record::Recorder::press_lead);
        #[cfg(test)]
        let lead = lead.or(self.test_press_lead);
        match lead {
            Some(PressLead::Written { .. }) => {
                if plan.takes.iter().any(|t| t.press_lead.is_empty()) {
                    self.plan_press_pieces(plan);
                }
            }
            _ => plan.takes.iter_mut().for_each(|t| t.press_lead.clear()),
        }
    }
}

impl StudioApp {
    /// At the placement of a latched MIDI pass whose ticket `reader` names: watch it, and say an
    /// interruption already marked with the pass's other outcomes (the report is built after).
    /// `lost_said`: the placement already said the press's overflow loss (its plan carried it).
    pub(super) fn watch_press(
        &mut self,
        reader: transit_playback::record::start::Reader,
        tracks: Vec<transit_model::TrackId>,
        pass: Option<transit_model::PassId>,
        lost_said: bool,
    ) {
        self.press_pass.watch = Some(PressWatch { reader, tracks, pass, said: false, lost_said });
        self.say_press_marks();
    }

    /// Either of the watched pass's marks set and not said yet.
    fn press_marks_due(&self) -> bool {
        self.press_pass.watch.as_ref().is_some_and(|w| (!w.said && w.reader.press_interrupted()) || (!w.lost_said && w.reader.press_lost()))
    }

    /// The watched pass's marks, each once: the ring overflow's (review 2A) and the interruption's, a
    /// notice on each of its MIDI tracks. True when one was said now.
    fn say_press_marks(&mut self) -> bool {
        let Some(w) = self.press_pass.watch.as_mut() else { return false };
        let interrupted = !w.said && w.reader.press_interrupted();
        let lost = !w.lost_said && w.reader.press_lost();
        if !interrupted && !lost {
            return false;
        }
        w.said |= interrupted;
        w.lost_said |= lost;
        use transit_engine::recording_notice::{Reason, Said};
        let mut said: Vec<Said> = Vec::new();
        if lost {
            said.extend(w.tracks.iter().map(|&t| Said::new(t, Reason::MidiPressLost)));
            log::warn!("recording: {}", transit_engine::take_placement::PRESS_LOST_NOTE);
        }
        if interrupted {
            said.extend(w.tracks.iter().map(|&t| Said::new(t, Reason::MidiPressInterrupted)));
            log::warn!("recording: {}", transit_engine::take_placement::PRESS_INTERRUPTED_NOTE);
        }
        let pass = w.pass;
        self.engine.say_recording_outcomes(pass, &said);
        true
    }

    /// At every action receipt (the pass's Record, record-off or Stop receipt among them, each sent
    /// after the audio thread's look that marks it): an interruption or a ring overflow marked after
    /// the placement is said now, leading the pass's report as its other outcomes do.
    pub(crate) fn follow_press_interrupted(&mut self) {
        if !self.press_marks_due() {
            return;
        }
        let mark = self.lap_mark();
        self.say_press_marks();
        let mut report = self.pass_report.clone().unwrap_or_default();
        self.report_lap_notes(&mut report, mark);
        self.status.set(report.as_str());
        self.pass_report = Some(report);
    }
}

/// With a press on the pass (ADR 0073 rule 3.13), an event before the latch is kept only when the
/// capture flagged it as pressed (membership by arrival, never by a negative offset); without one
/// every event goes on as before (count-in pickups included).
pub(super) fn kept_before_latch(pressed: bool, offset: transit_time::Samples, e: &transit_playback::midi_capture::CapturedEvent) -> bool {
    !pressed || offset >= 0 || e.press
}

impl StudioApp {
    /// The MIDI side's press lead (ADR 0073 rule 3.13), once the pass latched: its pieces through
    /// the transport history from the press's output frame to the latch, into the pass's plan and
    /// returned with `plan` for the journal's header. Without a valid output map at the press, the
    /// lead runs linearly from the earliest press event and the pass is marked approximate. A press
    /// whose replay ring lost events carries `press_lost`: a possible loss, said once with the
    /// pass, independent of the timing's quality (N7 ruling 5; amendment 2026-12-13, part 7.7).
    pub(super) fn plan_midi_press(
        &mut self,
        take: &transit_playback::MidiTake,
        plan: &transit_engine::io::Recording,
    ) -> transit_engine::io::Recording {
        let mut plan = plan.clone();
        // The press is frozen here once; an overflow mark the audio thread sets after it is read
        // again by the pass's watch, at the placement and at every receipt (qualifying review 2A).
        // A HEARD track's own walk joins it once its shift is known.
        if let Some(mut press) = self.take_plan.as_ref().and_then(|p| p.press.clone()) {
            if self.walk_shifted_press(take, &mut press)
                && let Some(p) = self.take_plan.as_mut()
            {
                p.press = Some(press.clone());
            }
            plan.press = Some(press);
            return plan;
        }
        let Some(reader) = self.player.as_ref().and_then(transit_playback::Player::midi_recording_reader) else { return plan };
        let (Some(_), Some(point)) = (reader.press(), take.start) else { return plan };
        let Some(history) = reader.press_history() else { return plan };
        let mut approximate = false;
        let lead = match history.press_output {
            Some(frame) => point.output_frame.saturating_sub(frame),
            None => {
                approximate = true;
                take.events.iter().filter(|e| e.press).map(|e| point.output_frame.saturating_sub(e.frame)).max().unwrap_or(0)
            }
        };
        let pieces = transit_playback::timeline_map::press::lead_pieces(&history.segments, point.output_frame, point.position.sample, lead, 0);
        if pieces.approximate || approximate {
            log::warn!("recording: the MIDI press lead is placed approximately (no output clock at the press)");
            reader.mark_press_approximate();
        }
        let mut press = transit_engine::take_placement::PassPress {
            press_lost: reader.press_lost(),
            ..transit_engine::take_placement::PassPress::new(pieces.pieces.into_iter().map(|(at, len)| LeadPiece { at, len }).collect())
        };
        self.walk_shifted_press(take, &mut press);
        if let Some(p) = self.take_plan.as_mut() {
            p.press = Some(press.clone());
        }
        plan.press = Some(press);
        plan
    }

    /// Each MIDI track of the pass with a nonzero shift (a HEARD track, switch on, once `D_L` is
    /// known) gets the press lead's own pieces, walked back by its shift through the same history
    /// (rule 3.13; per track because shifts are, the coordinator's ruling 2 of 2026-12-18). True when
    /// a track's pieces were added. Without the press's output frame the engine places the lead
    /// linearly per track instead.
    fn walk_shifted_press(&self, take: &transit_playback::MidiTake, press: &mut transit_engine::take_placement::PassPress) -> bool {
        let Some(reader) = self.player.as_ref().and_then(transit_playback::Player::midi_recording_reader) else { return false };
        let (Some(_), Some(point)) = (reader.press(), take.start) else { return false };
        let Some(history) = reader.press_history() else { return false };
        let Some(frame) = history.press_output else { return false };
        let lead = point.output_frame.saturating_sub(frame);
        let session = u64::from(self.engine.session().sample_rate.hz());
        let device = u64::from(take.device_rate);
        let mut added = false;
        for &track in &take.tracks {
            let shift = u64::try_from(self.midi_shift(track)).unwrap_or(0);
            if shift == 0 || press.shifted.iter().any(|t| t.track == track) {
                continue;
            }
            let frames = if device == 0 || session == 0 || device == session { shift } else { (shift * device + session / 2) / session };
            let walked =
                transit_playback::timeline_map::press::lead_pieces(&history.segments, point.output_frame, point.position.sample, lead, frames);
            if walked.approximate {
                log::warn!("recording: the MIDI press lead is placed approximately (no output clock at the press)");
                reader.mark_press_approximate();
            }
            let pieces = walked.pieces.into_iter().map(|(at, len)| LeadPiece { at, len }).collect();
            press.shifted.push(transit_engine::take_placement::TrackPieces { track, pieces });
            added = true;
        }
        added
    }
}
