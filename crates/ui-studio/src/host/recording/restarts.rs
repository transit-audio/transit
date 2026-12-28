//! A recording over a followed clock whose master may stop and start again under it (#940), on the host: what the
//! audio thread wrote down is read here and handed on, to the journal, the drawing and the placement. Nothing
//! is worked out from when the host looks: where a part begins and ends, where a note lies and when the recording
//! is over is decided before it is read.
//!
//! The recording goes on over a stop of the master ([`StudioApp::recording_waits_for_its_master`]); the transport
//! phase stays Recording. When the audio thread says that it is over without being asked, the pass is ended as a
//! command would end it, and its report says why ([`KeptPass::ended`]).
//!
//! No Player of a musician keeps a recording over a restart yet, so all of this rests ([`Player::poll_kept_recording`]).
use super::*;
use transit_engine::midi_journal::PartsLine;
use transit_engine::recording_notice::{Reason, Said};
use transit_engine::take_parts::{PartEvent, PassParts, Place, ordinal, read};
use transit_model::parts_file::PassHeard;
use transit_playback::{KeptEvent, KeptNews, RecordingOver};

/// While the master stands.
pub(crate) const WAITING_FOR_THE_MASTER: &str =
    "The master stopped. Recording goes on if it starts again within 2 seconds; press Stop to finish now.";
/// A restart from a playing master takes a moment too, until its first Clock: shorter than this it is no wait.
const WAIT_SAID_AFTER: std::time::Duration = std::time::Duration::from_millis(150);
/// A second Record while one waits for what the audio thread still holds.
pub(crate) const RECORD_IGNORED: &str = "Record ignored: an earlier Record is still waiting to start.";
const NOT_CONTINUED: &str = "Recording ended: the master did not start again within 2 seconds.";
const NOT_FOLLOWED: &str = "Recording ended: the clock is no longer followed.";
const RECORD_AGAIN: &str = "Press Record to record again.";

/// What the host keeps for such recordings.
#[derive(Default)]
pub(crate) struct Restarts {
    pub(crate) pass: KeptPass,
    /// Record was pressed and starts when the audio thread has let go of what an earlier one was given.
    pub(crate) record_waits: bool,
    /// Tests: what the recorder wrote down beside `finished_test_takes`.
    #[cfg(test)]
    pub(crate) finished: Option<transit_playback::record::Followed>,
}

/// The pass under way as it was read so far.
#[derive(Default)]
pub(crate) struct KeptPass {
    /// It may have parts: the audio thread keeps it over restarts if it began over a followed clock.
    kept: bool,
    latched: bool,
    heard: PassHeard,
    events: Vec<PartEvent>,
    /// The track of each note played as the output failed.
    given_up: Vec<TrackId>,
    /// The output frame from which events may be missing.
    lost_from: Option<u64>,
    over: Option<RecordingOver>,
    /// The output frame it was over at.
    over_at: Option<u64>,
    /// What the journal does not have yet.
    unwritten: Vec<PartsLine>,
    /// Since when it waits, by the host's clock, and whether the musician was told.
    waits_since: Option<std::time::Duration>,
    told: bool,
    /// The notes it recorded, as it was placed.
    pub(super) note_count: Option<usize>,
    /// The file with the boundaries beside the takes, and why it is not whole.
    file: Option<std::path::PathBuf>,
    file_error: Option<String>,
}

impl KeptPass {
    /// It began over a followed clock and has parts.
    pub(super) fn has_parts(&self) -> bool {
        self.heard.start.is_some()
    }

    /// It began, and whether it has parts is not known before the end of the audio block it began in.
    pub(super) fn undecided(&self) -> bool {
        self.kept && !self.latched
    }

    /// Adds what was read; `events`: its events, placed. The journal gets a boundary before what lies after it.
    fn take_in(&mut self, news: KeptNews, events: Vec<PartEvent>) {
        self.kept = true;
        self.latched |= news.latched;
        if self.over.is_none() {
            (self.over, self.over_at) = (news.over, news.over_at);
        }
        for line in news.lines {
            if self.heard.add(line) {
                self.unwritten.push(PartsLine::Boundary(line));
            } else {
                log::warn!("recording: a boundary does not follow those before it: {line:?}");
            }
        }
        if self.lost_from.is_none()
            && let Some(frame) = news.lost_from
        {
            self.unwritten.push(PartsLine::LostFrom(frame));
        }
        self.lost_from = news.lost_from;
        self.given_up.extend(news.given_up);
        self.unwritten.extend(events.iter().copied().map(PartsLine::Event));
        self.events.extend(events);
    }

    /// `midi`, without what its own queue lost: what is missing of a pass with parts is said of its rings, which its
    /// takes are made from.
    pub(super) fn without_queue_losses(&self, midi: transit_playback::MidiTake) -> transit_playback::MidiTake {
        let dropped = if self.has_parts() { 0 } else { midi.dropped };
        transit_playback::MidiTake { dropped, ..midi }
    }

    /// Where the last part began, for the pass's clock.
    pub(super) fn part_begin(&self) -> Option<Samples> {
        self.heard.parts.last().map(|part| part.begin.position)
    }

    /// The lines for the journal, once each.
    pub(super) fn take_unwritten(&mut self) -> Vec<PartsLine> {
        std::mem::take(&mut self.unwritten)
    }

    #[cfg(test)]
    pub(crate) fn heard(&self) -> &PassHeard {
        &self.heard
    }

    /// As it is after its start and before the end of that audio block.
    #[cfg(test)]
    pub(crate) fn undecided_for_test() -> KeptPass {
        KeptPass { kept: true, ..KeptPass::default() }
    }

    fn restarts(&self) -> usize {
        self.heard.parts.len().saturating_sub(1)
    }

    /// `report`, what the pass recorded, with how it ended: one line.
    pub(super) fn ended(&self, report: &str) -> String {
        if !self.has_parts() {
            return report.to_string();
        }
        let with = |first: &str, last: &str| [first, &sentence(report), last].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
        match self.over {
            Some(RecordingOver::NotContinued) => with(NOT_CONTINUED, RECORD_AGAIN),
            Some(RecordingOver::SourceWithdrawn) => with(NOT_FOLLOWED, RECORD_AGAIN),
            Some(RecordingOver::TooManyParts) => with(&self.too_many(), &format!("Playback goes on. {RECORD_AGAIN}")),
            Some(RecordingOver::Asked | RecordingOver::Fault) | None => match self.restarts() {
                0 => report.to_string(),
                n => with("", &format!("The master restarted {} during the recording.", times(n))),
            },
        }
    }

    fn too_many(&self) -> String {
        format!("Recording ended at the {} restart of the master. Everything before it is kept.", ordinal(self.restarts() + 1))
    }

    /// The first sentence of [`KeptPass::ended`], when the recording ended without being asked to.
    fn ended_alone(&self) -> Option<String> {
        match self.over? {
            RecordingOver::NotContinued => Some(NOT_CONTINUED.into()),
            RecordingOver::SourceWithdrawn => Some(NOT_FOLLOWED.into()),
            RecordingOver::TooManyParts => Some(self.too_many()),
            // Asked for, or ended with the output, which says so itself.
            RecordingOver::Asked | RecordingOver::Fault => None,
        }
    }

    /// The outcomes that concern what is not in the takes, or not where it was played, each on its track. A note is in
    /// no take when it has no place by the way its track is placed, so the same key can be in the take of one track and
    /// not in another's: each track is told of its own.
    fn outcomes(&self, tracks: &[TrackId], position: impl Fn(Samples) -> String) -> Vec<Said> {
        let lost = self.lost_from.map(|frame| position(self.position_of(frame)));
        let mut out = Vec::new();
        for &track in tracks {
            let of_track = |e: &&PartEvent| e.track == track && is_attack(e);
            let mut texts = Vec::new();
            for missed in [Missed::BeforeIt, Missed::InAPause, Missed::AtARestart, Missed::AtTheEnd, Missed::AtTheFault] {
                let notes = match missed {
                    Missed::AtTheFault => self.given_up.iter().filter(|of| **of == track).count(),
                    _ => self.events.iter().filter(of_track).filter(|e| e.place.is_none() && self.missed(e.instant) == missed).count(),
                };
                if notes > 0 {
                    let were = if notes == 1 { "was" } else { "were" };
                    texts.push(format!("{} played {} {were} not recorded.", counted(notes, "note"), missed.when()));
                }
            }
            texts.extend(lost.iter().map(|at| format!("Too many events. Notes and controllers after {at} may be missing.")));
            if !texts.is_empty() {
                out.push(Said::new(track, Reason::MidiNotRecorded(texts.join(" "))));
            }
            let early = self.events.iter().filter(of_track).filter(|e| self.is_early(e)).count();
            if early > 0 {
                let kept = if early == 1 { "the restarted take is" } else { "a restarted take are" };
                let text = format!("{} played just before {kept} kept before the clip's start.", counted(early, "note"));
                out.push(Said::new(track, Reason::KeptBeforeClip(text)));
            }
        }
        out
    }

    /// When a note was played that is in no part, by the output frame that counts for its track.
    fn missed(&self, instant: i64) -> Missed {
        let past = |frame: u64| u64::try_from(instant).is_ok_and(|instant| instant >= frame);
        let Some(part) = self.heard.parts.iter().rfind(|p| past(p.begin.frame)) else { return Missed::BeforeIt };
        match part.end {
            // The recording ended while it played: no pause.
            Some(end) if past(end.frame) && self.over_at == Some(end.frame) => Missed::AtTheEnd,
            Some(end) if past(end.frame) => Missed::InAPause,
            // It would have sounded in this part, and was silenced by the start of it.
            _ => Missed::AtARestart,
        }
    }

    /// A note played just before a part after the first one began.
    fn is_early(&self, e: &PartEvent) -> bool {
        let begin = |number| self.heard.parts.iter().find(|p| p.number == number).map(|p| p.begin.position);
        e.place.is_some_and(|at| at.part > 0 && begin(at.part).is_some_and(|begin| at.at < begin))
    }

    /// The session sample played at output frame `frame`: in its part by the session's tempo, which is near enough to
    /// say a bar by.
    fn position_of(&self, frame: u64) -> Samples {
        let Some(part) = self.heard.parts.iter().rfind(|p| p.begin.frame <= frame).or(self.heard.parts.first()) else { return 0 };
        let rates = self.heard.start.map_or((1, 1), |s| (s.session_rate, s.output_rate.max(1)));
        let after = u128::from(frame.saturating_sub(part.begin.frame)) * u128::from(rates.0) / u128::from(rates.1);
        let at = part.begin.position.saturating_add(Samples::try_from(after).unwrap_or(Samples::MAX));
        part.end.map_or(at, |end| at.min(end.position))
    }
}

/// When a note was played that is in no take.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Missed {
    BeforeIt,
    InAPause,
    AtARestart,
    AtTheEnd,
    AtTheFault,
}

impl Missed {
    fn when(self) -> &'static str {
        match self {
            Missed::BeforeIt => "before the recording began",
            Missed::InAPause => "while the master was stopped",
            Missed::AtARestart => "just as the master restarted",
            Missed::AtTheEnd => "just as the recording ended",
            Missed::AtTheFault => "as the audio output failed",
        }
    }
}

fn is_attack(e: &PartEvent) -> bool {
    matches!(e.msg, transit_engine::midi_take::Msg::NoteOn { velocity: 1.., .. })
}

/// `report` as a sentence.
fn sentence(report: &str) -> String {
    if report.is_empty() || report.ends_with(['.', '!', '?']) { report.to_string() } else { format!("{report}.") }
}

fn times(n: usize) -> String {
    match n {
        1 => "once".into(),
        2 => "twice".into(),
        n => format!("{n} times"),
    }
}

impl StudioApp {
    /// The recording goes on though playback stands: its followed master stopped and may start again. While it
    /// waits, Cycle must not change under it either: that is refused by who refuses Record with Cycle on.
    pub(crate) fn recording_waits_for_its_master(&self) -> bool {
        matches!(self.lifecycle.phase, lifecycle::TransportPhase::Recording { .. }) && self.player.as_ref().is_some_and(Player::recording_kept)
    }

    /// Takes in what the audio thread wrote down since the last call.
    pub(crate) fn read_kept_recording(&mut self) {
        let news = self.player.as_ref().and_then(Player::poll_kept_recording);
        let Some(news) = news else { return };
        let events: Vec<PartEvent> = news.events.iter().filter_map(|e| self.part_event(e)).collect();
        self.restarts.pass.take_in(news, events);
    }

    /// `e` as its track is placed: as it sounded, by its arrival, or as heard.
    fn part_event(&self, e: &KeptEvent) -> Option<PartEvent> {
        let how = if self.heard_midi_tracks().contains(&e.track) { 2 } else { usize::from(self.arrival_midi_tracks().contains(&e.track)) };
        let (instant, place) = e.at[how];
        let place = place.map(|(part, at)| Place { part, at });
        Some(PartEvent { track: e.track, channel: e.channel, msg: msg_of(e.message)?, instant, place })
    }

    /// The last part as it is drawn while it records; none: the pass has no parts.
    pub(super) fn live_part(&self, tracks: &[TrackId], punch: Option<Range>) -> Option<MidiLive> {
        let part = self.restarts.pass.heard.parts.last()?;
        let start = part.begin.position;
        let end = part.end.map_or_else(|| self.live_clock().map_or(start, |c| c.reach), |end| end.position).max(start);
        let mut events: Vec<_> = (self.restarts.pass.events.iter())
            .filter_map(|e| Some((e, e.place.filter(|at| at.part == part.number)?.at)))
            .map(|(e, at)| transit_engine::midi_take::RecEvent { track: e.track, channel: e.channel, offset: at - start, tempo_shift: 0, msg: e.msg })
            .collect();
        events.sort_by_key(|e| e.offset);
        let events = transit_engine::midi_take::one_note_a_key(events);
        let cut = transit_engine::midi_take::Cut { start, pass: None, punch, stop: end - start, count_in: Some(0) };
        let s = self.engine.session();
        let built = transit_engine::midi_take::build_wrapping(&s.tempo, s.sample_rate, &events, &cut, None);
        Some(MidiLive { tracks: tracks.to_vec(), start, end, built })
    }

    /// Once a step, after the recording was read: says that it waits for its master, and ends it when the audio thread
    /// did.
    pub(crate) fn follow_kept_recording(&mut self) {
        self.start_waiting_record();
        let waits = self.restarts.pass.heard.parts.last().is_some_and(|p| p.end.is_some())
            && self.restarts.pass.over.is_none()
            && self.recording_waits_for_its_master();
        let now = self.host_now;
        let pass = &mut self.restarts.pass;
        pass.waits_since = waits.then(|| pass.waits_since.unwrap_or(now));
        let tell = pass.waits_since.is_some_and(|since| now.saturating_sub(since) >= WAIT_SAID_AFTER);
        if tell != std::mem::replace(&mut pass.told, tell) {
            if tell {
                self.status.set(WAITING_FOR_THE_MASTER);
            } else if self.status.shown() == WAITING_FOR_THE_MASTER {
                self.status.clear();
            }
        }
        if matches!(self.lifecycle.phase, lifecycle::TransportPhase::Recording { .. })
            && let Some(first) = self.restarts.pass.ended_alone()
        {
            log::info!("recording: {first}");
            self.status.set(&first);
            if self.player.as_ref().is_some_and(Player::is_playing) {
                // As Record pressed again: the recording ends and playback goes on.
                self.engine.transport_requests.push(TransportRequest::Record);
                let _ = self.admit(Cause::Commands);
            } else {
                let outer = std::mem::replace(&mut self.admission.active, true);
                self.lifecycle_admit(lifecycle::Event::StoppedByItself, None);
                self.admission.active = outer;
            }
        }
    }

    /// Record is pressed while the audio thread still holds what an earlier one was given, which did not start: it
    /// waits for the end of the audio block. A second one is refused. False: nothing is in its way.
    pub(crate) fn record_waits_its_turn(&mut self) -> bool {
        if !self.starts_a_recording() || !self.player.as_ref().is_some_and(Player::record_waits_for_earlier) {
            self.restarts.record_waits = false;
            return false;
        }
        if std::mem::replace(&mut self.restarts.record_waits, true) {
            self.status.set(RECORD_IGNORED);
            log::warn!("{RECORD_IGNORED}");
            self.admission.note_refused(RECORD_IGNORED);
        } else {
            self.admission.note_submitted();
        }
        true
    }

    /// The Record that waited its turn, when it has come. It is dropped when Record no longer starts anything.
    fn start_waiting_record(&mut self) {
        if !self.restarts.record_waits || self.player.as_ref().is_some_and(Player::record_waits_for_earlier) && self.starts_a_recording() {
            return;
        }
        self.restarts.record_waits = false;
        if self.player.is_some() && self.starts_a_recording() {
            self.engine.transport_requests.push(TransportRequest::Record);
            let _ = self.admit(Cause::Commands);
        }
    }

    /// Before the takes are placed, with the recorder done: everything that is still to be read, and the parts of the
    /// pass from both its sides; none: it has none, and is placed as any. `journal`: the pass's.
    pub(super) fn parts_of_pass(
        &mut self,
        midi: Option<&transit_playback::MidiTake>,
        audio: bool,
        plan: &transit_engine::io::Recording,
        journal: &mut Option<transit_engine::midi_journal::Writer>,
    ) -> Option<PassParts> {
        if let Some(player) = self.player.as_ref().filter(|_| !audio) {
            // With audio the thread that writes it has waited.
            player.await_kept_recording_over();
        }
        self.read_kept_recording();
        if let Some(player) = &self.player {
            player.end_kept_recording();
        }
        let followed = self.recorder.as_mut().and_then(transit_playback::record::Recorder::take_followed);
        #[cfg(test)]
        let followed = followed.or_else(|| self.restarts.finished.take());
        if !self.restarts.pass.has_parts() && followed.is_none() {
            return None;
        }
        if let Some(midi) = midi {
            std::mem::swap(&mut self.midi_journal, journal);
            self.journal_midi(midi, plan, true);
            std::mem::swap(&mut self.midi_journal, journal);
        }
        let rate = self.engine.session().sample_rate.hz();
        let pass = &mut self.restarts.pass;
        let of_midi = pass.has_parts().then(|| read::midi_parts(&pass.heard, pass.events.clone(), pass.lost_from, rate));
        let of_audio = followed.as_ref().map(|followed| read::audio_parts(&followed.heard));
        if let Some(followed) = followed {
            (pass.file, pass.file_error) = (followed.file, followed.file_error);
        }
        read::joined(of_midi, of_audio)
    }

    /// After the pass was placed (`placed`: its audio lies on the timeline): the file of its boundaries goes, and what
    /// of it is not in the takes is said.
    pub(super) fn finish_kept_recording(&mut self, midi: Option<&transit_playback::MidiTake>, placed: bool, outcomes: &mut Vec<Said>) {
        let pass = &self.restarts.pass;
        if let Some(file) = pass.file.as_ref().filter(|_| placed)
            && let Err(error) = std::fs::remove_file(file)
        {
            log::warn!("recording: {} could not be removed: {error}", file.display());
        }
        let s = self.engine.session();
        outcomes.extend(pass.outcomes(midi.map_or(&[], |m| &m.tracks), |at| s.format_position(at, s.edit.main_counter)));
    }

    /// The pass's report with how it ended; the pass is done with.
    pub(super) fn report_kept_recording(&mut self, report: &str) -> String {
        let pass = std::mem::take(&mut self.restarts.pass);
        let report = pass.ended(report);
        match pass.file_error {
            Some(error) => {
                let note = format!("Where the takes lie could not be written to disk while recording ({error})");
                append_note(&report, ". ", &format!("{note}; it is known all the same."))
            }
            None => report,
        }
    }

    /// Record, admitted now, begins a recording.
    fn starts_a_recording(&self) -> bool {
        use lifecycle::TransportPhase as P;
        matches!(self.lifecycle.phase, P::Stopped | P::StartPending | P::Playing) && !self.lifecycle.faulted && !self.reopen_pending()
    }
}

#[cfg(test)]
#[path = "restarts_tests.rs"]
mod tests;
