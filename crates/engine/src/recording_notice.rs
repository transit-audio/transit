//! A recording pass's outcomes as notices (ADR 0073 amendment 2026-12-13, part 5; the maintainer's
//! rulings of 2026-12-15 on recording notices): the first consumer of [`crate::notice`]. Each take's
//! outcome is said as its own event, its track the subject and its pass the occurrence, so nothing
//! of which track it was is lost when several tracks share an outcome or one track has it in two
//! passes. The engine's message list keeps each distinct text once per pass, as before (the
//! diagnostic log).

use crate::Engine;
use crate::notice::{Class, ClassId, Event, Kind, Occurrence, Subject, Tier};
use std::path::PathBuf;
use transit_model::{PassId, TrackId};

pub use crate::take_origin::Apart;

/// What one take of a pass came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// Placed from the Record press by an estimate (an audio take's file or the MIDI side's pieces).
    Estimated,
    /// The beginning was unavailable; everything from the earliest audio was kept.
    Shortened,
    /// Shortened, and placed by an estimate.
    ShortenedEstimated,
    /// One of these two, with how many frames at `rate` are missing from the Record press on: how
    /// complete the take is, apart from its timing (`estimated`).
    ShortenedBy { frames: u64, rate: u32, estimated: bool },
    /// No press lead survived: the take starts at the latch.
    Lost,
    /// The take starts at the latch, and audio from before it is in the file at the path, beside the
    /// take: where in it Record was pressed is not known (#846). The same class as [`Reason::Lost`].
    EarlierKept(PathBuf),
    /// Its original start could not be verified.
    Unverified,
    /// Kept, not placed; its file is at the path.
    Unplaced(PathBuf),
    /// Kept, not placed, its file at the path, but its last part could not be written (the disk
    /// failed after the file began). The same class as [`Reason::Unplaced`].
    UnplacedIncomplete(PathBuf),
    /// Kept, not placed, its file at the path, with what that file holds of the recording: two
    /// facts, said apart (#846). The same class as [`Reason::Unplaced`].
    UnplacedCapture(PathBuf, transit_model::Capture),
    /// The take's file does not hold all of it (the disk failed): which part, how much, and where
    /// it is, or that it is lost (#846). Said beside what became of the take itself.
    Apart(Apart),
    /// The MIDI press's replay ring lost events (part 7.7).
    MidiPressLost,
    /// The audio engine was interrupted while the pass began: its press MIDI or controller state
    /// may be lost or another pass's (option B, the keyed checks K1 and K2).
    MidiPressInterrupted,
    /// A part of a take recorded while a clock was followed stays in its file, not placed: which, and
    /// where in the file, in its words. The same class as [`Reason::Unplaced`].
    PartUnplaced(String),
    /// Of MIDI recorded while a clock was followed something is not in the take: what, and why, in its words.
    MidiNotRecorded(String),
    /// Notes played just before a take began are kept before its clip's start: how many, in its words.
    KeptBeforeClip(String),
    /// Crash recovery found only the press lead, or its beginning (part 5's recovery message,
    /// its words with the seconds recovered).
    RecoveredLead(String),
    /// The take holds only material placed before the record start (rule 3.3's notice, its words
    /// with the track, the length and the position).
    LeadOnly(String),
    /// Crash recovery recovered no MIDI of a pass started from stop whose journal could not be
    /// read (the coordinator's R1): the notice on each armed MIDI track.
    MidiUnrecovered,
    /// An External Instrument's return placed without the instrument's latency (ADR 0073
    /// amendment 2026-12-16): recovered before its shift was written, or recorded through an input
    /// on another device than the output. Its words, with why.
    LatencyNotApplied(String),
    /// A take crash-recovered before its shift was written (ADR 0073 rule 3.12): placed with 0,
    /// [`crate::take_placement::MISSING_SHIFT_NOTE`], on its track.
    ShiftNotApplied,
    /// The audio take's recording start was placed by an estimate from the audio device's timing
    /// (ADR 0076 draft: Estimated, or the duplex ordinal's fallback): said once per opened input
    /// on each track, every outcome logged.
    StartEstimated,
    /// Rule 3.2 (ADR 0073): a pass arms an external-destination MIDI track with an audio track
    /// whose resolved references differ: guidance, said once per pass on each named track, its
    /// sentence naming them.
    RelatedTiming(String),
}

const fn class(id: &'static str, headline: &'static str, rank: u8) -> Class {
    Class { id: ClassId(id), tier: Tier::Attention, kind: Kind::Fact, headline, rank, plural: "takes" }
}

/// The recording classes (ranks: 1 lost, 2 kept off the timeline, 3 uncertain).
pub const LOST: Class = class("recording.press-lost", "Record press was lost", 1);
pub const MIDI_PRESS_LOST: Class = class("recording.midi-press-lost", "MIDI after the Record press may be missing", 1);
pub const MIDI_PRESS_INTERRUPTED: Class = class("recording.midi-press-interrupted", "MIDI after the Record press may be missing", 1);
pub const SHORTENED: Class = class("recording.shortened", "Recording start shortened", 1);
pub const SHORTENED_ESTIMATED: Class = class("recording.shortened-estimated", "Recording start shortened, timing estimated", 1);
pub const UNPLACED: Class = class("recording.unplaced", "Recording kept unplaced", 2);
pub const APART: Class = class("recording.apart", "Part of a recording is not in its take", 1);
pub const ESTIMATED: Class = class("recording.estimated", "Recording timing estimated", 3);
pub const UNVERIFIED: Class = class("recording.unverified", "Recording start not verified", 3);
pub const ENDED_EARLY: Class = class("recording.ended-early", "Recording ended before the punch point", 1);
pub const LEAD_ONLY: Class = class("recording.lead-only", "Recording holds only what was played before the start", 3);
pub const MIDI_UNRECOVERED: Class = class("recording.midi-not-recovered", "No MIDI was recovered", 1);
pub const LATENCY_NOT_APPLIED: Class = class("recording.latency-not-applied", "Recording placed without the instrument's latency", 3);
pub const START_ESTIMATED: Class = class("recording.start-estimated", "Recording start estimated", 3);
pub const SHIFT_NOT_APPLIED: Class = class("recording.shift-not-applied", "Recording placed without the plug-in delay", 3);
pub const RELATED_TIMING: Class = class("recording.related-timing", "Related tracks record with different timing", 3);
pub const MIDI_NOT_RECORDED: Class = class("recording.midi-not-recorded", "Some MIDI was not recorded", 1);
pub const KEPT_BEFORE_CLIP: Class = class("recording.kept-before-clip", "Notes are kept before the clip's start", 3);
/// Every recording class.
pub const CLASSES: [Class; 18] = [
    LOST,
    MIDI_NOT_RECORDED,
    KEPT_BEFORE_CLIP,
    MIDI_PRESS_LOST,
    MIDI_PRESS_INTERRUPTED,
    MIDI_UNRECOVERED,
    SHORTENED,
    SHORTENED_ESTIMATED,
    ENDED_EARLY,
    APART,
    UNPLACED,
    ESTIMATED,
    UNVERIFIED,
    LEAD_ONLY,
    LATENCY_NOT_APPLIED,
    SHIFT_NOT_APPLIED,
    START_ESTIMATED,
    RELATED_TIMING,
];

impl Reason {
    /// Its class.
    pub fn class(&self) -> Class {
        match self {
            Reason::Estimated => ESTIMATED,
            Reason::Shortened | Reason::ShortenedBy { estimated: false, .. } => SHORTENED,
            Reason::ShortenedEstimated | Reason::ShortenedBy { estimated: true, .. } => SHORTENED_ESTIMATED,
            Reason::Lost | Reason::EarlierKept(_) => LOST,
            Reason::Unverified => UNVERIFIED,
            Reason::Unplaced(_) | Reason::UnplacedIncomplete(_) | Reason::UnplacedCapture(..) | Reason::PartUnplaced(_) => UNPLACED,
            Reason::Apart(_) => APART,
            Reason::MidiPressLost => MIDI_PRESS_LOST,
            Reason::MidiPressInterrupted => MIDI_PRESS_INTERRUPTED,
            Reason::MidiNotRecorded(_) => MIDI_NOT_RECORDED,
            Reason::KeptBeforeClip(_) => KEPT_BEFORE_CLIP,
            Reason::RecoveredLead(_) => ENDED_EARLY,
            Reason::LeadOnly(_) => LEAD_ONLY,
            Reason::MidiUnrecovered => MIDI_UNRECOVERED,
            Reason::LatencyNotApplied(_) => LATENCY_NOT_APPLIED,
            Reason::ShiftNotApplied => SHIFT_NOT_APPLIED,
            Reason::StartEstimated => START_ESTIMATED,
            Reason::RelatedTiming(_) => RELATED_TIMING,
        }
    }

    /// Its complete sentence: the record's words, exactly as the engine's log says them.
    pub fn text(&self) -> String {
        use crate::take_origin as o;
        match self {
            Reason::Estimated => o::ESTIMATED.to_string(),
            Reason::Shortened => o::SHORTENED.to_string(),
            Reason::ShortenedEstimated => o::SHORTENED_ESTIMATED.to_string(),
            Reason::ShortenedBy { frames, rate, estimated } => o::shortened_text(*frames, *rate, *estimated),
            Reason::Lost => o::LOST.to_string(),
            Reason::EarlierKept(path) => o::earlier_kept_text(path),
            Reason::Unverified => o::UNVERIFIED.to_string(),
            Reason::Unplaced(path) => o::unplaced_text(path),
            Reason::UnplacedIncomplete(path) => o::unplaced_incomplete_text(path),
            Reason::UnplacedCapture(path, held) => o::unplaced_capture_text(path, held),
            Reason::Apart(apart) => o::apart_text(apart),
            Reason::MidiPressLost => o::PRESS_LOST.to_string(),
            Reason::MidiPressInterrupted => crate::take_placement::PRESS_INTERRUPTED_NOTE.to_string(),
            Reason::PartUnplaced(text)
            | Reason::MidiNotRecorded(text)
            | Reason::KeptBeforeClip(text)
            | Reason::RecoveredLead(text)
            | Reason::LeadOnly(text)
            | Reason::LatencyNotApplied(text)
            | Reason::RelatedTiming(text) => text.clone(),
            Reason::MidiUnrecovered => crate::autosave::MIDI_NOT_RECOVERED.to_string(),
            Reason::ShiftNotApplied => crate::take_placement::MISSING_SHIFT_NOTE.to_string(),
            Reason::StartEstimated => START_ESTIMATED_TEXT.to_string(),
        }
    }

    /// A shortened beginning with its missing frames, when the writer counted them.
    pub(crate) fn counted(self, missing: Option<u64>, rate: u32) -> Reason {
        match (self, missing.filter(|n| *n > 0)) {
            (Reason::Shortened, Some(frames)) => Reason::ShortenedBy { frames, rate, estimated: false },
            (Reason::ShortenedEstimated, Some(frames)) => Reason::ShortenedBy { frames, rate, estimated: true },
            (reason, _) => reason,
        }
    }

    /// The reason a reconciled take's note (one of part 5's five sentences) stands for.
    pub(crate) fn of_note(note: &str) -> Option<Reason> {
        use crate::take_origin as o;
        [
            (o::ESTIMATED, Reason::Estimated),
            (o::SHORTENED, Reason::Shortened),
            (o::SHORTENED_ESTIMATED, Reason::ShortenedEstimated),
            (o::LOST, Reason::Lost),
            (o::UNVERIFIED, Reason::Unverified),
        ]
        .into_iter()
        .find_map(|(text, r)| (text == note).then_some(r))
    }
}

/// One outcome: the take on `track` came to `reason`; `file`, the take's file when there is one
/// (it names the recording when its track no longer exists).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub track: TrackId,
    pub reason: Reason,
    pub file: Option<PathBuf>,
    /// The track's name when it was recorded, for an outcome of a session that is not open any more:
    /// `track` then names nothing here.
    pub recorded_on: Option<String>,
}

impl Said {
    /// The outcome `reason` of the take on `track`.
    pub fn new(track: TrackId, reason: Reason) -> Said {
        Said { track, reason, file: None, recorded_on: None }
    }

    /// The same, of the take whose file is at `path`.
    pub fn of_file(self, path: &std::path::Path) -> Said {
        Said { file: Some(path.to_path_buf()), ..self }
    }

    /// The same, recorded on the track `name` of a session that was replaced since.
    pub fn recorded_on(self, name: impl Into<String>) -> Said {
        Said { recorded_on: Some(name.into()), ..self }
    }
}

/// [`Reason::StartEstimated`]'s sentence.
pub const START_ESTIMATED_TEXT: &str = "Recording start estimated from the audio device's timing.";

/// What an outcome on a track that no longer exists, with no file to name it by, is said of.
pub const DELETED_TRACK: &str = "a deleted track";

/// Is `e` a recording outcome (one of [`CLASSES`])?
pub fn is_recording(e: &Event) -> bool {
    CLASSES.iter().any(|c| c.id == e.class.id)
}

/// Each distinct text of `said` once, in the order first said: what the engine's log says of a pass.
pub(crate) fn log_texts(said: &[Said]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in said.iter().map(|s| s.reason.text()) {
        if !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

impl Engine {
    /// The notices said so far (the bounded log; the host reads what a pass said since its mark).
    pub fn notices(&self) -> &crate::notice::NoticeLog {
        &self.notices
    }

    /// Say each outcome of one pass as its own event: the track (by the name it has now) is the
    /// subject, or, when the track no longer exists, the recording by its file name (review
    /// finding 8: never an empty subject), or, for a session replaced since, both by the names they
    /// had; the pass `pass` the occurrence (a pass without an identity gets an ordinal of its
    /// own). Nothing is merged; the engine's message list is not touched here.
    pub fn say_recording_outcomes(&mut self, pass: Option<PassId>, said: &[Said]) {
        if said.is_empty() {
            return;
        }
        let occurrence = match pass {
            Some(p) => Occurrence::Pass(p),
            None => {
                self.local_passes += 1;
                Occurrence::LocalPass(self.local_passes)
            }
        };
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        for s in said {
            let named = |file: &PathBuf| file.file_name().map_or_else(|| file.display().to_string(), |n| n.to_string_lossy().into_owned());
            // Another session's track: its number may name an unrelated track of this one.
            let here = self.session().track(s.track).filter(|_| s.recorded_on.is_none());
            let subject = match (here, &s.file) {
                (Some(t), _) => Subject::Track { id: s.track, name: t.name.clone() },
                (None, file) if s.recorded_on.is_some() => {
                    let track = s.recorded_on.as_deref().unwrap_or_default();
                    Subject::File(file.as_ref().map_or_else(|| track.to_string(), |file| format!("{track} ({})", named(file))))
                }
                (None, Some(file)) => Subject::File(named(file)),
                (None, None) => Subject::Track { id: s.track, name: DELETED_TRACK.to_string() },
            };
            self.notices.say(s.reason.class(), occurrence, subject, s.reason.text(), at);
        }
    }
}

#[cfg(test)]
#[path = "recording_notice_tests.rs"]
mod tests;
