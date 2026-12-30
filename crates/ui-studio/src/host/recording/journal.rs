//! The MIDI journal of a recording pass (moved from `host/recording.rs` for the file-size budget;
//! unchanged).

use super::*;

impl StudioApp {
    /// Where this pass's MIDI journal goes: beside the audio takes (the `Audio Files` of the
    /// session's folder, or its folder under the autosave root until it is saved).
    pub(super) fn midi_journal_path(&self) -> std::path::PathBuf {
        let name = transit_engine::io::sanitize_name(&self.engine.session().name);
        let unsaved = self.autosave_dir.as_ref().map_or_else(std::env::temp_dir, |d| d.join(&name));
        let home = self.engine.path.as_deref().and_then(|p| std::path::Path::new(p).parent()).unwrap_or(&unsaved);
        transit_engine::midi_journal::journal_path(&home.join("Audio Files"), &self.engine.session().name)
    }

    /// Append the events and render-overrun marks (ADR 0029) of the pass the journal hasn't
    /// taken yet. Control thread; the audio side only pushes. A failure is reported once and the
    /// pass carries on.
    pub(super) fn journal_midi(&mut self, take: &transit_playback::MidiTake, plan: &transit_engine::io::Recording, flush: bool) {
        // A punch's press lead on the MIDI side (ADR 0073 rule 3.13): its pieces in the plan and in
        // the journal's header, before anything is placed (rule 3.12).
        // The header is written at the first update, never held for `D_L` (a crash before it would
        // lose the pass's MIDI). A HEARD MIDI track whose `D_L` is not known yet is `pending`: its
        // shift and press pieces follow in one latched line once it is (rule 3.12); a crash before
        // that recovers it at its arrival with 0, said.
        let known = self.pass_heard_delay().is_some();
        let pending: Vec<TrackId> =
            if known { Vec::new() } else { take.tracks.iter().copied().filter(|t| self.heard_midi_tracks().contains(t)).collect() };
        let shifts: Vec<_> = take
            .tracks
            .iter()
            .filter(|t| !pending.contains(t))
            .map(|&track| transit_engine::take_placement::TrackShift { track, shift: self.midi_shift(track) })
            .collect();
        // The HEARD tracks' events, and a MONITORED external echo's, are placed by their arrival
        // (Part 1.5's activation marker; Part 1.1 as amended 2026-12-13).
        let arrival: Vec<TrackId> = take.tracks.iter().copied().filter(|t| self.arrival_midi_tracks().contains(t)).collect();
        let plan = &self.plan_midi_press(take, plan);
        // The written header's pending tracks, once `D_L` is known: their shifts and own press pieces.
        let latched = self.midi_journal.as_ref().filter(|j| known && !j.pending().is_empty()).map(|j| {
            let latched =
                j.pending().iter().map(|&track| transit_engine::take_placement::TrackShift { track, shift: self.midi_shift(track) }).collect();
            let press = plan.press.iter().flat_map(|p| &p.shifted).filter(|p| j.pending().contains(&p.track)).cloned().collect();
            transit_engine::midi_journal::Latched { latched, press }
        });
        // Whether the pass has parts is known at the end of the audio block it began in: until then its events
        // wait, except at its end.
        let (parts, undecided) = (self.restarts.pass.has_parts(), self.restarts.pass.undecided());
        let (Some(journal), Some(point)) = (self.midi_journal.as_mut(), take.start.filter(|_| flush || !undecided)) else { return };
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
        // anything is placed (ADR 0073 rule 3.12): `D_L` for a HEARD track with the switch on, else 0.
        let header = transit_engine::midi_journal::Header::new(latch, &plan, loop_range, take.tracks.clone())
            .with_shifts(shifts)
            .with_arrival(arrival)
            .with_pending(pending);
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
            .and_then(|()| {
                if parts {
                    journal.append_parts(&header, &self.restarts.pass.take_unwritten())
                } else {
                    journal.append(&header, &records, take.events.len())
                }
            })
            .and_then(|()| journal.mark(&header, marks))
            .and_then(|()| latched.as_ref().map_or(Ok(()), |line| journal.latch(&header, line)));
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
}

/// A captured event as the journal keeps it (device frame, not yet placed); None for what
/// [`rec_event`] cannot keep.
pub(super) fn journal_record(e: &transit_playback::midi_capture::CapturedEvent) -> Option<transit_engine::midi_journal::Record> {
    let kept = rec_event(0, e)?;
    Some(transit_engine::midi_journal::Record {
        frame: e.frame,
        track: e.track,
        channel: e.channel,
        approximate: e.approximate,
        msg: kept.msg,
        lead: e.lead,
        tempo_shift: e.tempo_shift,
        unmapped: e.unmapped,
        press: e.press,
    })
}

/// The pass's live controller snapshot (ADR 0069 section 4.3, S1) as the engine takes it: the
/// entries of the pass's tracks, in sending order.
pub(super) fn held_of(take: &transit_playback::MidiTake) -> Vec<transit_engine::midi_take::Held> {
    take.snapshot
        .iter()
        .filter(|h| take.tracks.contains(&h.track))
        .filter_map(|h| Some(transit_engine::midi_take::Held { track: h.track, channel: h.channel, msg: msg_of(h.message)?, order: h.order }))
        .collect()
}
