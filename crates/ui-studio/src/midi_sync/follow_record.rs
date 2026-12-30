//! Recording while following (S7): a punch-out on the fly. While following, a pass has
//! two ends that say the same musical thing in their own units (the coordinator's ruling, consistent
//! with "unstretched audio behavior is correct"): the MIDI ends, and keeps the notes played before
//! it, at the FOLLOWED session position of the record-off (the mapping the playhead, the latch and
//! the captured MIDI's stamp use); the audio keeps what was captured from the latch to the
//! record-off at its real length, unstretched (the receipt's frame, ADR 0069 section 1.5, as
//! before). With following off, and in default builds, the one end is untouched.
//!
//! And a pass that the master ends (#940): the audio thread takes followed playback away from under it, and
//! says where ([`EndCause`]). The recording is over there, in the same two units, whatever playback does
//! next and however late the host looks; the take is placed up to there and the musician is told.

use crate::StudioApp;
use transit_playback::record::start::{EndCause, PassEnd, Point, Reader};
use transit_time::Samples;

/// What is said of a recording the master ended, before what became of its take.
const MASTER_RESTARTED: &str = "Recording stopped: the device you follow restarted.";
const MASTER_STOPPED: &str = "Recording stopped: the device you follow stopped.";

/// A master that starts again this soon after the Stop that ended a recording restarted: hardware jumps to
/// another place with a Stop and a Continue moments apart, and the host may look in between.
const RESTART_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);

/// How often it is saved how far a pass over a followed clock has come: as often as its MIDI journal is
/// handed to the file.
const REACH_EVERY: std::time::Duration = transit_engine::midi_journal::FLUSH_EVERY;

/// A recording that a master's Stop ended: when that was said, and what was said of its take.
pub(crate) struct MasterStopped {
    at: std::time::Duration,
    take: String,
}

impl StudioApp {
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

    /// A pass recorded now is on a followed clock, on a Player: its end is the audio thread's to say, and the
    /// plan says so for crash recovery. Not so where recordings are kept over their master's restarts: their
    /// journal and files say where each part lies.
    pub(crate) fn follows_with_a_player(&self) -> bool {
        self.player.as_ref().is_some_and(|player| !player.keeps_recordings_over_restarts()) && self.following_clock()
    }

    /// Each host step: a pass the audio thread ended is finished here, with its playback stopped or running on.
    pub(crate) fn watch_followed_pass(&mut self) {
        use crate::host::lifecycle::{Event, TransportPhase};
        if matches!(self.lifecycle.phase, TransportPhase::Recording { .. } | TransportPhase::RecordEnding { .. }) && self.followed_end().is_some() {
            self.lifecycle_admit(Event::PassEndedByCallback, None);
        }
        self.watch_for_a_restart();
    }

    /// Where the audio thread ended the pass under way, when it has.
    fn followed_end(&self) -> Option<PassEnd> {
        self.admission.pass_reader.as_ref().and_then(Reader::ended)
    }

    /// `end` in session samples since `latch`: the audio's, counted in the output frames recorded, and the
    /// MIDI's, on the followed clock. The MIDI's is at least one sample: a key played there is the take's.
    fn ends_since(&self, latch: Point, end: PassEnd) -> Option<(Samples, Samples)> {
        let audio = self.player.as_ref()?.samples_to(latch, end.output_frame, self.engine.session().sample_rate.hz())?;
        Some((audio.max(0), end.sample.saturating_sub(latch.position.sample).max(1)))
    }

    /// How far the pass under way had come at the audio thread's last block: its audio and its MIDI, in session
    /// samples since its latch. Read before the MIDI played so far is taken for the journal.
    pub(crate) fn followed_reach(&self) -> Option<(Samples, Samples)> {
        self.take_plan.as_ref().filter(|plan| plan.followed.is_some())?;
        let latch = self.pass_latch()?;
        let (output_frame, sample) = self.admission.pass_reader.as_ref()?.reached(latch.output_frame)?;
        self.ends_since(latch, PassEnd { output_frame, sample, cause: EndCause::Stopped })
    }

    /// Save `reach`, from before this look journaled the MIDI, for a recovery that finds no end: at most
    /// once in [`REACH_EVERY`], the journal's lines handed to the file first, so what is saved never lies
    /// past MIDI that is not. The autosave's thread writes it.
    pub(crate) fn save_followed_reach(&mut self, reach: Option<(Samples, Samples)>) {
        let (Some((audio, midi)), Some(pass)) = (reach, self.take_plan.as_ref().and_then(|plan| plan.pass_id)) else { return };
        if self.admission.reach_saved.is_some_and(|at| self.host_now.saturating_sub(at) < REACH_EVERY) {
            return;
        }
        let Some(autosaver) = &self.autosaver else { return };
        if self.midi_journal.as_mut().is_some_and(|journal| journal.flush().is_err()) {
            return;
        }
        autosaver.reached(transit_engine::io::Reached { pass, audio, midi });
        self.admission.reach_saved = Some(self.host_now);
    }

    /// The end the audio thread already gave the pass, written in its plan before the take's files are waited
    /// for: the disk may be stuck, and a crash there still finds where the take ends.
    pub(crate) fn save_followed_end(&mut self, plan: &mut transit_engine::io::Recording) {
        let Some((audio, midi)) = self.followed_end().zip(self.pass_latch()).and_then(|(end, latch)| self.ends_since(latch, end)) else { return };
        plan.followed.get_or_insert_default();
        plan.end = Some(audio);
        self.save_end(plan, midi);
    }

    /// The plan of a followed pass with its end and its MIDI's, `midi`, given to the autosave: until that is
    /// written, recovery keeps the take without placing it.
    pub(crate) fn save_end(&mut self, plan: &mut transit_engine::io::Recording, midi: Samples) {
        let Some(followed) = plan.followed.as_mut() else { return };
        followed.midi_end = Some(midi);
        let Some(root) = self.autosave_dir.clone() else { return };
        self.take_plan = Some(plan.clone());
        self.queue_autosave(root);
        self.take_plan = None;
        // The placement that follows is owed a write of its own, which no longer names the plan.
        self.autosaved_rev = 0;
    }

    /// The take's files are closed, and its start, `latch`, is final: the pass's end is read for good, as a
    /// record-off's receipt would have set it. An end that cannot be told from there keeps `plan` from being
    /// placed: its files run on past it. Returns why the audio thread ended the pass, when it did.
    pub(crate) fn settle_followed_end(&mut self, plan: &mut transit_engine::io::Recording, latch: Option<Point>) -> Option<EndCause> {
        let end = self.admission.pass_reader.as_ref()?.settle_end()?;
        log::info!("recording: ended by the followed clock ({:?}) at output frame {}, sample {}", end.cause, end.output_frame, end.sample);
        if let Some((audio, midi)) = latch.and_then(|latch| self.ends_since(latch, end)) {
            (self.admission.pass_end, self.admission.follow_midi_end) = (Some(audio), Some(midi));
        } else {
            plan.unplaced.get_or_insert_with(|| "the followed clock ended it, and where it began is not known".to_string());
        }
        Some(end.cause)
    }

    /// Say that the master ended the recording, and what became of the take: kept only when `whole`, all of
    /// it on the timeline, with the `problem` its audio had, and the placement's own `report`, which has
    /// that problem in it, otherwise. A lost clock keeps its own line, and a source that went away has one.
    pub(crate) fn say_followed_end(&mut self, cause: Option<EndCause>, whole: bool, problem: Option<&str>, report: &str) {
        let take = match (self.pass_not_placed.as_deref().or((!whole).then_some(report)), problem) {
            (Some(said), _) => format!("{}.", said.trim_end_matches('.')),
            (None, Some(problem)) => format!("The take is kept up to there. {}.", problem.trim_end_matches('.')),
            (None, None) => "The take is kept up to there.".to_string(),
        };
        self.admission.master_stopped = None;
        match cause {
            Some(EndCause::Restarted) => self.status.keep_until_used(format!("{MASTER_RESTARTED} {take}")),
            Some(EndCause::Stopped) => {
                self.status.set(format!("{MASTER_STOPPED} {take}"));
                self.admission.master_stopped = Some(MasterStopped { at: self.host_now, take });
            }
            Some(EndCause::ClockLost) => self.status.set(format!("{} {take}", super::follow::CLOCK_LOST_NOTE)),
            Some(EndCause::SourceGone) | None => {}
        }
    }

    /// The master that stopped the last recording runs again: it was a restart, and the line says so.
    fn watch_for_a_restart(&mut self) {
        let Some(stopped) = self.admission.master_stopped.take() else { return };
        if self.host_now.saturating_sub(stopped.at) > RESTART_WITHIN {
            return;
        }
        if self.follows_with_a_player() && self.player.as_ref().is_some_and(transit_playback::Player::is_playing) {
            self.status.keep_until_used(format!("{MASTER_RESTARTED} {}", stopped.take));
        } else {
            self.admission.master_stopped = Some(stopped);
        }
    }

    /// The musician's own Stop or Record: the restart that ended the recording before has been seen. A Stop a
    /// device sent is not the musician's.
    pub(crate) fn followed_end_seen(&mut self, request: &transit_engine::TransportRequest) {
        use transit_engine::TransportRequest as R;
        if !self.midi_transport.from_device && matches!(request, R::Stop | R::Pause | R::TogglePlay | R::Record) {
            self.forget_followed_end();
        }
    }

    /// Nothing more is said of the recording the master ended.
    pub(crate) fn forget_followed_end(&mut self) {
        self.admission.master_stopped = None;
        self.status.used();
    }

    /// The record-off of the pass `ticket` was applied while playback continued (after
    /// [`StudioApp::note_record_off_applied`] took its frame for the audio): its followed position,
    /// latch-relative, when that pass latched at a followed position and following played then.
    pub(crate) fn note_follow_record_off(&mut self, ticket: transit_playback::record::start::Ticket) {
        let at = self.player.as_ref().and_then(|p| p.follow_record_off(ticket));
        let latch = self.pass_latch();
        self.admission.follow_midi_end = match (self.admission.pass_end, at, latch) {
            (Some(_), Some(at), Some(latch)) => Some(at.saturating_sub(latch.position.sample).max(1)),
            _ => None,
        };
    }

    /// The MIDI's end of a pass whose audio ends at `applied` (the record-off's frame, `None`
    /// without a punch-out), and the plan the MIDI is placed with: while following, the record-off's
    /// followed position and `plan` with that end; otherwise `applied` and `plan` itself (`None`).
    /// While following, the pass stopped capturing at the record-off, so every event it captured was
    /// played before the press and is kept ([`cut_midi`]).
    pub(crate) fn follow_midi_cut(
        &mut self,
        plan: &transit_engine::io::Recording,
        applied: Option<Samples>,
    ) -> (Option<Samples>, Option<transit_engine::io::Recording>) {
        if let (Some(_), Some(end)) = (applied, self.admission.follow_midi_end.take()) {
            return (Some(end), Some(transit_engine::io::Recording { end: Some(end), ..plan.clone() }));
        }
        (applied, None)
    }
}

/// The MIDI's cut at the pass's end `applied` (`None`: no punch-out). The MIDI and audio cuts share
/// one end (ADR 0069 section 1.5): an event from it on is not the take's. While following
/// (`following`: [`StudioApp::follow_midi_cut`] gave the MIDI its own end) the pass stopped capturing
/// at the record-off, so every captured event is kept, and one whose followed position is at or past
/// the record-off's (a note stamped ahead by the ingress lookahead at the rate before a clock hold,
/// or played in the hold, where the record-off maps to the same held sample) is placed at the take's
/// last sample.
pub(crate) fn cut_midi(events: &mut Vec<transit_engine::midi_take::RecEvent>, applied: Option<Samples>, following: bool) {
    match applied {
        Some(end) if following => {
            transit_engine::io::hold_before(events, end);
        }
        Some(applied) => events.retain(|e| e.offset < applied),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use transit_engine::midi_take::{Msg, RecEvent};
    use transit_engine::take_placement::{Shifts, TrackShift};

    /// The clip of a followed pass latched at 96,000 (120 BPM: a tick is 25 samples) and punched out at
    /// 10,000, on a track heard 2,400 late: a note at 4,000 and one stamped `late` samples past the
    /// record-off, each with `tempo_shift`. Its range and its notes' starts in session samples.
    fn placed(late: Samples, tempo_shift: Samples) -> (transit_time::Range, Vec<Samples>) {
        let mut e = transit_engine::Engine::default();
        let made = e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap();
        let track = transit_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let on = |offset, pitch| RecEvent { track, channel: 0, offset, tempo_shift, msg: Msg::NoteOn { pitch, velocity: 90 } };
        let mut events = vec![on(4_000, 60), RecEvent { msg: Msg::NoteOff { pitch: 60, velocity: 0 }, ..on(5_000, 60) }, on(10_000 + late, 62)];
        cut_midi(&mut events, Some(10_000), true);
        let plan = transit_engine::io::Recording { count_in: Some(0), end: Some(10_000), ..transit_engine::io::Recording::new(96_000) };
        let shifts = [TrackShift { track, shift: 2_400 }];
        let midi = transit_engine::io::MidiPass { shifts: Shifts(&shifts), plan: &plan, events: &events, stop: 10_000, wrap: None, held: &[] };
        let transit_engine::io::MidiOutcome::Placed(ids) = transit_engine::io::place_pass(&mut e, &plan, Vec::new(), false, Some(midi)).midi else {
            panic!("the pass is placed")
        };
        let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
        let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("a MIDI clip") };
        (clip.range(), sequence.notes.iter().map(|n| clip.start + n.start * 25).collect())
    }

    /// At the session's tempo a note stamped past the record-off is placed at the take's last sample, less
    /// the track's shift, however far past it was: the take ends where the record-off was heard, 103,600,
    /// plus the tick a note is at least long. Control: giving the clamp back through the tempo shift moves
    /// the note and the take's end 500 later.
    #[test]
    fn a_note_past_the_record_off_does_not_extend_the_take_at_the_sessions_tempo() {
        for late in [0, 1, 500] {
            assert_eq!(placed(late, 0), (transit_time::Range::new(96_000, 103_625), vec![97_600, 103_600]), "{late} past the record-off");
        }
    }

    /// The master at 150 BPM: the delay was 3,000 session samples, so the record-off was heard at 103,000
    /// and the take ends there, the tick again added.
    #[test]
    fn a_note_past_the_record_off_does_not_extend_the_take_at_another_tempo() {
        for late in [0, 1, 500] {
            assert_eq!(placed(late, 600), (transit_time::Range::new(96_000, 103_025), vec![97_000, 103_000]), "{late} past the record-off");
        }
    }
}
