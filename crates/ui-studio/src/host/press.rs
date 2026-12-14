//! A punch's press on the host (ADR 0073 definition 1.6, rules 3.12 and 3.13, step S5).
//!
//! When Record is admitted while playing (a punch in on the fly), the pass's ticket carries the
//! press: the host time of the admission, or a mapped controller's arrival time, and the input's
//! newest committed frame for the degraded fallback. Once the take writer has placed the latch and
//! kept the press lead, the host places the lead through the transport history the latch carried
//! (in pieces across loop wraps), writes it into every audio take of the recovery plan, and lets the
//! writer write it only once that plan is on disk (the writer holds the samples meanwhile, within a
//! bound). A lead the writer dropped is said once, and the plan no longer names it.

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
    /// The plan write that carries the press lead, until it lands.
    ticket: Option<transit_engine::autosave::Ticket>,
    /// The press lead is in the plan.
    planned: bool,
    /// A dropped lead was said.
    said: bool,
    /// The plan without the lead being dropped was queued; its write, until it lands.
    dropping: bool,
    dropping_ticket: Option<transit_engine::autosave::Ticket>,
    /// The writer's decision is in the plan.
    decided: bool,
    /// The pass's audio takes were armed with the take-origin chunk (a pressed ticket with the
    /// pass's origin): its plan declares the format (ADR 0073 amendment 2026-12-13, part 4.3).
    pub(super) format: bool,
}

/// What the pass says when the writer dropped its audio press lead (N7 judgment section 3: one
/// combined report per pass, each reason once): the audio on `tracks` starts at the punch, why, and,
/// when the pass's MIDI kept its press, that it did.
pub(crate) fn dropped_text(why: transit_playback::record::press::DropReason, tracks: &[String], midi_kept: bool) -> String {
    transit_engine::take_placement::press_dropped_note(tracks, Some(why.reason()), midi_kept)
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
        self.press_pass = PressPass::default();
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

    /// The pass's audio tracks by name, once each, in plan order.
    pub(super) fn take_track_names(&self, plan: &transit_engine::io::Recording) -> Vec<String> {
        let s = self.engine.session();
        let mut names: Vec<String> = Vec::new();
        for t in &plan.takes {
            if let Some(track) = s.track(t.track)
                && !names.contains(&track.name)
            {
                names.push(track.name.clone());
            }
        }
        names
    }

    /// What the live status says when the writer dropped the audio lead: the pass's audio tracks,
    /// and whether its MIDI pass kept its press.
    fn dropped_notice(&self, why: transit_playback::record::press::DropReason) -> String {
        let tracks = self.take_plan.as_ref().map(|p| self.take_track_names(p)).unwrap_or_default();
        let midi_kept = self.player.as_ref().and_then(transit_playback::Player::midi_recording_reader).is_some_and(|r| r.press().is_some());
        dropped_text(why, &tracks, midi_kept)
    }

    /// The press lead's pieces, once the writer kept it and the latch carried its history.
    fn press_pieces(&self) -> Option<Vec<LeadPiece>> {
        let r = self.recorder.as_ref()?;
        let frames = match r.press_lead() {
            PressLead::Holding { frames } | PressLead::Written { frames } => frames,
            PressLead::None | PressLead::Dropping(_) | PressLead::Dropped(_) => return None,
        };
        let point = r.applied_start()?;
        let history = r.start_reader()?.press_history()?;
        let pieces = transit_playback::timeline_map::press::lead_pieces(&history.segments, point.output_frame, point.position.sample, frames, 0);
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
        plan.takes.iter_mut().for_each(|t| t.press_frames = Some(d.lead_frames));
        true
    }

    /// Every frame (and before a pass is placed): move the press lead along.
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
        let Some(lead) = self.recorder.as_ref().map(transit_playback::record::Recorder::press_lead) else { return };
        match lead {
            PressLead::Holding { .. } | PressLead::Written { .. } if !self.press_pass.planned => {
                let Some(pieces) = self.press_pieces() else { return };
                if let Some(plan) = self.take_plan.as_mut() {
                    plan.takes.iter_mut().for_each(|t| t.press_lead.clone_from(&pieces));
                }
                self.press_pass.planned = true;
                match self.autosave_dir.clone() {
                    // Rule 3.12: the lead is written once the plan naming it is on disk.
                    Some(root) => self.press_pass.ticket = Some(self.queue_autosave_ticket(root)),
                    // No plan on disk to recover from: nothing to wait for.
                    None => {
                        self.recorder.as_ref().map(transit_playback::record::Recorder::confirm_press_lead);
                    }
                }
            }
            PressLead::Holding { .. } => {
                let landed = self.press_pass.ticket.is_some_and(|t| self.autosaver.as_ref().is_some_and(|w| w.landed(t)));
                if landed {
                    self.press_pass.ticket = None;
                    self.recorder.as_ref().map(transit_playback::record::Recorder::confirm_press_lead);
                } else if self.press_pass.ticket.is_some()
                    && let Some(e) = self.autosaver.as_ref().and_then(transit_engine::autosave::Autosaver::failure)
                {
                    // The plan naming the lead could not be written: the writer drops the lead and the
                    // take starts at its latch (said when the writer reports it). The failure is still
                    // the autosave's to say.
                    self.status.set(format!("Autosave failed: {e}"));
                    self.press_pass.ticket = None;
                    self.recorder.as_ref().map(transit_playback::record::Recorder::refuse_press_lead);
                }
            }
            // Ruling 1: the lead is being dropped. The plan no longer names it and says it was dropped;
            // the writer writes from the latch only once that plan has landed.
            PressLead::Dropping(_) if !self.press_pass.dropping => {
                self.press_pass.dropping = true;
                self.press_pass.ticket = None;
                if let Some(plan) = self.take_plan.as_mut() {
                    plan.takes.iter_mut().for_each(|t| {
                        t.press_lead.clear();
                        t.press_dropped = true;
                    });
                }
                match self.autosave_dir.clone() {
                    Some(root) => self.press_pass.dropping_ticket = Some(self.queue_autosave_ticket(root)),
                    None => {
                        self.recorder.as_ref().map(transit_playback::record::Recorder::release_press_lead);
                    }
                }
            }
            PressLead::Dropping(_) => {
                let landed = self.press_pass.dropping_ticket.is_some_and(|t| self.autosaver.as_ref().is_some_and(|w| w.landed(t)));
                if landed {
                    self.press_pass.dropping_ticket = None;
                    self.recorder.as_ref().map(transit_playback::record::Recorder::release_press_lead);
                }
            }
            PressLead::Dropped(why) if !self.press_pass.said => {
                self.press_pass.said = true;
                let notice = self.dropped_notice(why);
                log::warn!("recording: {notice}");
                self.status.set(notice);
                // The take file holds no lead: the plan names none and says it was dropped.
                if let Some(plan) = self.take_plan.as_mut() {
                    plan.takes.iter_mut().for_each(|t| {
                        t.press_lead.clear();
                        t.press_dropped = true;
                    });
                }
                if let Some(root) = self.autosave_dir.clone() {
                    self.queue_autosave(root);
                }
            }
            _ => {}
        }
    }

    /// After the writer finished (an orderly Stop writes a lead still held): `plan` names the press
    /// lead the take file holds. Returns why the lead was dropped, for the pass's report to say once.
    pub(super) fn plan_press_lead(&mut self, plan: &mut transit_engine::io::Recording) -> Option<transit_playback::record::press::DropReason> {
        self.plan_press_decision(plan);
        match self.recorder.as_ref().map(transit_playback::record::Recorder::press_lead) {
            Some(PressLead::Written { .. }) => {
                if plan.takes.iter().any(|t| t.press_lead.is_empty())
                    && let Some(pieces) = self.press_pieces()
                {
                    plan.takes.iter_mut().for_each(|t| t.press_lead.clone_from(&pieces));
                }
            }
            Some(PressLead::Dropped(why)) => {
                plan.takes.iter_mut().for_each(|t| {
                    t.press_lead.clear();
                    t.press_dropped = true;
                });
                return Some(why);
            }
            _ => plan.takes.iter_mut().for_each(|t| t.press_lead.clear()),
        }
        None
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
        if let Some(press) = self.take_plan.as_ref().and_then(|p| p.press.clone()) {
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
        let press = transit_engine::take_placement::PassPress {
            press_lost: reader.press_lost(),
            ..transit_engine::take_placement::PassPress::new(pieces.pieces.into_iter().map(|(at, len)| LeadPiece { at, len }).collect())
        };
        if let Some(p) = self.take_plan.as_mut() {
            p.press = Some(press.clone());
        }
        plan.press = Some(press);
        plan
    }
}
