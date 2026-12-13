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
}

/// What the status line says when the writer dropped a punch's press lead.
pub(crate) fn dropped_text(why: transit_playback::record::press::DropReason) -> String {
    format!("The take starts at the punch: what you played from the Record press was not kept ({}).", why.reason())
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
            self.press_pass.pending = self.recorder.as_ref().and_then(|r| r.press(arrival));
        }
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

    /// Every frame (and before a pass is placed): move the press lead along.
    pub(crate) fn follow_press_lead(&mut self) {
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
                log::warn!("recording: {}", dropped_text(why));
                self.status.set(dropped_text(why));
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
    /// lead the take file holds.
    pub(super) fn plan_press_lead(&mut self, plan: &mut transit_engine::io::Recording) {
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
                if !self.press_pass.said {
                    self.press_pass.said = true;
                    self.status.set(dropped_text(why));
                }
            }
            _ => plan.takes.iter_mut().for_each(|t| t.press_lead.clear()),
        }
    }
}
