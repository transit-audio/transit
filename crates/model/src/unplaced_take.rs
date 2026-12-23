//! Recorded files that have no clip. Legacy text entries remain readable without guessing paths.

use crate::{SourceId, TrackId};
use serde::{Deserialize, Serialize};

/// The identity of a recording pass kept but not placed (ADR 0039 amendment, A.4): 128 random
/// bits, written as 32 lowercase hexadecimal digits. It is opaque: nothing derives a time, a
/// process or an order from it, and two passes are the same pass only when their identities are
/// equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PassId(u128);

impl PassId {
    /// The identity whose 128 bits are `bits` (a random mint's, or a test's).
    pub const fn from_bits(bits: u128) -> PassId {
        PassId(bits)
    }

    /// Its 128 bits (a take file's origin descriptor carries them, ADR 0073).
    pub const fn bits(self) -> u128 {
        self.0
    }

    /// The identity written as `text`: exactly 32 lowercase hexadecimal digits, nothing else.
    pub fn from_text(text: &str) -> Option<PassId> {
        let lower = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
        if text.len() != 32 || !text.bytes().all(lower) {
            return None;
        }
        u128::from_str_radix(text, 16).ok().map(PassId)
    }
}

impl std::fmt::Display for PassId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl Serialize for PassId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PassId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        PassId::from_text(&text).ok_or_else(|| serde::de::Error::custom("a recording pass identity is 32 lowercase hexadecimal digits"))
    }
}

/// What a recorded file holds of its recording, apart from whether the take is placed: frames at
/// `rate` that belong to the recording and are not in the file, and whether that is all of them.
///
/// The default is not known: only a writer that counted everything says `known`, so a field nobody
/// filled in, or one an older file does not have, never reads as a complete recording.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capture {
    /// Frames a second; 0: not known, and no duration is said then.
    #[serde(default)]
    pub rate: u32,
    /// Every frame that is missing is counted below. False: more may be missing.
    #[serde(default)]
    pub known: bool,
    /// Frames missing before the file's first one.
    #[serde(default)]
    pub beginning: u64,
    /// Frames of lost input that the file holds as silence.
    #[serde(default)]
    pub gaps: u64,
    /// Frames missing after the file's last one (they could not be written).
    #[serde(default)]
    pub end: u64,
    /// Up to how many frames at the file's beginning are from before Record was pressed: kept
    /// because where the press lies among them could not be told. Nothing missing, but more than
    /// was asked for.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub before_press: u64,
    /// The input reported no latency, so one second is allowed for it in [`Self::before_press`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub latency_unreported: bool,
    /// The file is no recording of its own but this part of a take, and everything above is said of
    /// that part. None: it is a take's file, or holds everything a take would have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<TakePart>,
}

/// Which part of a take a file beside it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TakePart {
    /// What precedes the first frame of the take's own file.
    Beginning,
    /// What follows its last frame.
    End,
    /// What the input delivered before the take begins, kept because where in it Record was pressed
    /// could not be told.
    Before,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Whether a recorded file holds everything of its recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completeness {
    /// Counted, and nothing is missing.
    Complete,
    /// Counted: [`Capture`] says how much, and where.
    Missing,
    /// Counted, and nothing of the part of a take that the file holds is missing. It is no complete
    /// recording: [`Capture::part`] says which part it is.
    PartWhole,
    /// Not everything was counted: what [`Capture`] counts is missing, and more may be.
    NotKnown,
}

impl Capture {
    pub fn completeness(&self) -> Completeness {
        match (self.known, (self.beginning, self.gaps, self.end)) {
            (false, _) => Completeness::NotKnown,
            (true, (0, 0, 0)) if self.part.is_some() => Completeness::PartWhole,
            (true, (0, 0, 0)) => Completeness::Complete,
            (true, _) => Completeness::Missing,
        }
    }

    /// The file is known to hold everything of its recording.
    pub fn is_complete(&self) -> bool {
        self.completeness() == Completeness::Complete
    }
}

/// "the recording is complete" (or which part of a take the file keeps, and whether that is whole),
/// what of it is missing, or that this is not known; then how much of the file may be from before
/// the press.
impl std::fmt::Display for Capture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said_after(""))
    }
}

impl Capture {
    /// [`Capture`]'s words after `reason`, less the missing parts `reason` counts itself ("its first
    /// 480 frames (10 ms) are not in its file"). Empty when nothing is left to say.
    pub fn said_after(&self, reason: &str) -> String {
        let rate = u64::from(self.rate);
        let length = |n: u64| match rate {
            0 => format!("{n} frames"),
            rate => format!("{n} frames ({} ms)", (n.saturating_mul(1000) + rate / 2) / rate),
        };
        let parts = [
            (self.beginning, "its first", "are missing"),
            (self.gaps, "it holds silence for", "of lost input"),
            (self.end, "its last", "could not be written"),
        ];
        let counted = parts.iter().any(|(n, ..)| *n > 0);
        let mut said: Vec<String> = Vec::new();
        let whole = match self.part {
            None => "the recording is complete",
            Some(TakePart::Beginning) => "it keeps the beginning of its take, and that part is whole",
            Some(TakePart::End) => "it keeps the end of its take, and that part is whole",
            Some(TakePart::Before) => "it keeps audio from before its take, and that part is whole",
        };
        if self.part.is_some() && !(self.known && !counted) {
            said.push(whole.trim_end_matches(", and that part is whole").into());
        }
        for (n, before, after) in parts.iter().filter(|(n, ..)| *n > 0) {
            let part = format!("{before} {}", length(*n));
            if !reason.contains(&part) {
                said.push(format!("{part} {after}"));
            }
        }
        match (self.known, counted) {
            (true, false) => said.push(whole.into()),
            (true, true) => {}
            (false, false) if self.part.is_some() => said.push("whether that part is whole is not known".into()),
            (false, false) => said.push("whether it is complete is not known".into()),
            (false, true) => said.push("whether more of it is missing is not known".into()),
        }
        if self.before_press > 0 {
            let assumed = if self.latency_unreported { " (the input reported no latency; one second is allowed for it)" } else { "" };
            said.push(format!("up to its first {} may be from before Record was pressed{assumed}", length(self.before_press)));
        }
        said.join("; ")
    }
}

/// Why a recorded file is kept as it is instead of being a clip. The entry's own text says it in
/// words, with the refusal's or the failure's reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeptFor {
    /// The start was refused when Record asked for it.
    StartRefused,
    /// The start was accepted and could not be made, or not be placed on the captured audio.
    StartFailed,
    /// Recording was stopped before the start was applied.
    StoppedWaiting,
    /// The take's own file could not be written.
    DiskError,
    /// It holds a part of a take that the take's own file does not.
    BesideTake,
    /// The whole pass was refused when its takes were to be placed, for another reason than its
    /// start (a locked clip, say): the entry's text says which.
    PassRefused,
    /// Found after a crash.
    RecoveredAfterCrash,
}

/// How the take that a recorded file belongs to stands on the timeline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TakePlacement {
    #[default]
    NotPlaced,
    /// Placed by an approximation, on this basis.
    Estimated(String),
    Exact,
}

/// The facts of a kept recorded file that a list of them shows, each apart from the entry's text,
/// and from what the file holds of its recording ([`Capture`]). Absent parts are not known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptAudio {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<KeptFor>,
    #[serde(default)]
    pub placement: TakePlacement,
    /// The track it was recorded on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<TrackId>,
    /// That track's name when it was recorded. With `track` absent, the session it was recorded in is
    /// not this one, and the name is all that says which track it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_name: Option<String>,
    /// The sample rate of the session it was recorded in, which `position` counts in; 0: not known.
    #[serde(default)]
    pub session_rate: u32,
    /// The file's own sample rate, channels and length in frames; 0: not known.
    #[serde(default)]
    pub rate: u32,
    #[serde(default)]
    pub channels: u16,
    #[serde(default)]
    pub frames: u64,
    /// Where on the timeline the file's first frame belongs, in session samples, when its start gives
    /// a defensible answer. A hint for placing it by hand: nothing places it by this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
}

/// A recorded file and its placement failure, or an older session's text entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UnplacedTake {
    /// Structured entries keep file identity separate from display text.
    File {
        /// Stored like a source path, relative to the session folder when possible.
        path: String,
        /// Short explanation displayed beside the path.
        reason: String,
        /// The source this entry belongs to, when the audio could be loaded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<SourceId>,
        /// Try placing a formerly refused file when opening it in a newer build.
        #[serde(default)]
        retry_on_open: bool,
        /// The kept pass this entry is a member of, when the refusal that listed it named one.
        /// A tagged entry is never placed automatically on open, whatever `retry_on_open` says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pass: Option<PassId>,
        /// For an audio take of that pass: the index of its take in the pass's recording plan as
        /// planned (the plan's original `takes`, never a list filtered to the takes that could be
        /// read), so placement and recovery find it by identity, not by path (ADR 0039 amendment
        /// 2026-12-08, O.4.3).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member: Option<usize>,
        /// For an audio take of that pass: the track it was recorded on, which must be the planned
        /// take's track for the listing to be consistent (O.4.3).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<TrackId>,
        /// What the file holds of its recording. None: not known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capture: Option<Capture>,
        /// What else is known of the file. None: nothing (an older session's entry).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<Box<KeptAudio>>,
    },
    /// Older files stored `<path> (<reason>)`; only the compatibility reader parses this.
    Legacy(String),
}

impl UnplacedTake {
    /// An entry whose file identity does not depend on its explanation.
    pub fn new(path: String, reason: String, source: Option<SourceId>, retry_on_open: bool) -> Self {
        Self::File { path, reason, source, retry_on_open, pass: None, member: None, track: None, capture: None, audio: None }
    }

    /// This entry as a member of the kept pass `id`: tagged, and never retried on open. A legacy
    /// text entry is not a member of any pass and stays as it is.
    #[must_use]
    pub fn tagged(self, id: PassId) -> Self {
        match self {
            Self::File { path, reason, source, member, track, capture, audio, .. } => {
                Self::File { path, reason, source, retry_on_open: false, pass: Some(id), member, track, capture, audio }
            }
            legacy @ Self::Legacy(_) => legacy,
        }
    }

    /// This entry as the audio take `member` (its index in the pass's plan as planned) of the kept
    /// pass `id`, recorded on `track`: tagged as [`UnplacedTake::tagged`] tags it.
    #[must_use]
    pub fn member_of(self, id: PassId, member: usize, track: TrackId) -> Self {
        match self.tagged(id) {
            Self::File { path, reason, source, retry_on_open, pass, capture, audio, .. } => {
                Self::File { path, reason, source, retry_on_open, pass, member: Some(member), track: Some(track), capture, audio }
            }
            legacy @ Self::Legacy(_) => legacy,
        }
    }

    /// This entry, saying what its file holds of the recording.
    #[must_use]
    pub fn captured(mut self, held: Option<Capture>) -> Self {
        if let Self::File { capture, .. } = &mut self {
            *capture = held;
        }
        self
    }

    /// This entry, with what else is known of its file.
    #[must_use]
    pub fn described(mut self, facts: KeptAudio) -> Self {
        if let Self::File { audio, .. } = &mut self {
            *audio = Some(Box::new(facts));
        }
        self
    }

    /// What its file holds of the recording, when the entry says so.
    pub fn capture(&self) -> Option<Capture> {
        match self {
            Self::File { capture, .. } => *capture,
            Self::Legacy(_) => None,
        }
    }

    /// Whether its file holds everything of the recording: not known unless the entry says so.
    pub fn completeness(&self) -> Completeness {
        self.capture().unwrap_or_default().completeness()
    }

    /// What else is known of its file.
    pub fn audio(&self) -> Option<&KeptAudio> {
        match self {
            Self::File { audio, .. } => audio.as_deref(),
            Self::Legacy(_) => None,
        }
    }

    /// The take of its kept pass this entry is, as (index in the plan as planned, track).
    pub fn member(&self) -> Option<(usize, Option<TrackId>)> {
        match self {
            Self::File { member: Some(m), track, .. } => Some((*m, *track)),
            _ => None,
        }
    }

    /// The source this entry belongs to, when its audio could be loaded.
    pub fn source(&self) -> Option<SourceId> {
        match self {
            Self::File { source, .. } => *source,
            Self::Legacy(_) => None,
        }
    }

    /// The kept pass this entry is a member of.
    pub fn pass(&self) -> Option<PassId> {
        match self {
            Self::File { pass, .. } => *pass,
            Self::Legacy(_) => None,
        }
    }

    /// Whether opening may place this take automatically.
    pub fn retry_on_open(&self) -> bool {
        match self {
            Self::File { retry_on_open, .. } => *retry_on_open,
            Self::Legacy(text) => !text.ends_with(" (recorded before bar 1)"),
        }
    }

    /// Follow a rewritten source. Legacy conversion uses the known source path as the boundary,
    /// so parentheses in a filename or explanation cannot change which file is matched.
    /// Returns whether this entry belongs to that source.
    pub fn follow_source(&mut self, id: SourceId, old: &str, new: &str) -> bool {
        match self {
            Self::File { path, source, .. } if *source == Some(id) || (source.is_none() && path == old) => {
                *source = Some(id);
                *path = new.to_string();
                true
            }
            Self::Legacy(text) => {
                if let Some(reason) = legacy_reason(text, old) {
                    *self = Self::new(new.to_string(), reason.to_string(), Some(id), self.retry_on_open());
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}

/// Where the captured audio of the take `take` is kept when its recording start is refused (not
/// placed): `<take stem> unplaced.wav` beside the take. A take file is named `<track>_<NN>.wav`, so
/// no take is ever named this way, and the name says what the file is. One take has one such file.
pub fn refused_start_file(take: &std::path::Path) -> std::path::PathBuf {
    let stem = take.file_stem().map_or_else(|| "Take".into(), |s| s.to_string_lossy().into_owned());
    take.with_file_name(format!("{stem} unplaced.wav"))
}

/// Where the audio that the input delivered before the take `take` begins is kept, when the take is
/// placed and where in that audio Record was pressed could not be told: `<take stem> before.wav`
/// beside the take. Another name than [`refused_start_file`]'s, whose presence says that the take
/// itself is not placed.
pub fn earlier_audio_file(take: &std::path::Path) -> std::path::PathBuf {
    let stem = take.file_stem().map_or_else(|| "Take".into(), |s| s.to_string_lossy().into_owned());
    take.with_file_name(format!("{stem} before.wav"))
}

/// The legacy reason must be one complete parenthesized group. Otherwise `Vox.wav` could
/// claim the entry for `Vox.wav (copy).wav`. Malformed text stays readable, unchanged.
fn legacy_reason<'a>(text: &'a str, path: &str) -> Option<&'a str> {
    let reason = text.strip_prefix(path)?.strip_prefix(" (")?.strip_suffix(')')?;
    let depth = reason.chars().try_fold(0usize, |depth, c| match c {
        '(' => depth.checked_add(1),
        ')' => depth.checked_sub(1),
        _ => Some(depth),
    })?;
    (depth == 0).then_some(reason)
}

impl From<String> for UnplacedTake {
    fn from(text: String) -> Self {
        Self::Legacy(text)
    }
}

impl From<&str> for UnplacedTake {
    fn from(text: &str) -> Self {
        Self::Legacy(text.to_string())
    }
}

impl std::fmt::Display for UnplacedTake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File { path, reason, capture: Some(capture), .. } => match capture.said_after(reason) {
                said if said.is_empty() => write!(f, "{path} ({reason})"),
                said => write!(f, "{path} ({reason}; {said})"),
            },
            Self::File { path, reason, .. } => write!(f, "{path} ({reason})"),
            Self::Legacy(text) => f.write_str(text),
        }
    }
}

#[cfg(test)]
mod capture_tests {
    use super::{Capture, Completeness, KeptAudio, KeptFor, PassId, SourceId, TakePart, TakePlacement, TrackId, UnplacedTake};

    /// Whether a recording is complete is said apart from why it is not placed.
    #[test]
    fn an_entry_says_why_it_is_not_placed_and_what_it_holds_apart() {
        let entry = |c| UnplacedTake::new("Vox unplaced.wav".into(), "why".into(), None, false).captured(c).to_string();
        let held = Capture { rate: 48_000, known: true, ..Capture::default() };
        assert_eq!(entry(None), "Vox unplaced.wav (why)");
        assert_eq!(entry(Some(held)), "Vox unplaced.wav (why; the recording is complete)");
        let missing = Capture { beginning: 480, gaps: 960, end: 48, ..held };
        assert_eq!(
            entry(Some(missing)),
            "Vox unplaced.wav (why; its first 480 frames (10 ms) are missing; it holds silence for 960 frames (20 ms) of lost input; its last 48 frames (1 ms) could not be written)"
        );
    }

    /// A part the reason itself counts is not said again; the rest is.
    #[test]
    fn an_entry_says_each_missing_part_once() {
        let held = Capture { rate: 48_000, known: true, beginning: 480, ..Capture::default() };
        let entry = |c| {
            UnplacedTake::new("Vox.wav".into(), "why; its first 480 frames (10 ms) are not in its file".into(), None, false)
                .captured(Some(c))
                .to_string()
        };
        assert_eq!(entry(held), "Vox.wav (why; its first 480 frames (10 ms) are not in its file)");
        assert_eq!(
            entry(Capture { gaps: 48, ..held }),
            "Vox.wav (why; its first 480 frames (10 ms) are not in its file; it holds silence for 48 frames (1 ms) of lost input)"
        );
        assert!(entry(Capture { known: false, ..held }).ends_with("; whether more of it is missing is not known)"));
    }

    /// A record that does not say its rate reads as one whose rate is not known: what is missing is
    /// said in frames, with no duration made up for it.
    #[test]
    fn a_capture_without_its_rate_is_said_in_frames_only() {
        let read: Capture = serde_json::from_str(r#"{"known":true,"beginning":480,"before_press":96}"#).unwrap();
        assert_eq!((read.rate, read.beginning, read.known), (0, 480, true));
        assert_eq!(read.to_string(), "its first 480 frames are missing; up to its first 96 frames may be from before Record was pressed");
    }

    /// Complete needs evidence: a record nobody filled in, and one read from a file without that
    /// field, is not known, and says so. What is counted is said even when more may be missing.
    #[test]
    fn a_record_without_evidence_is_not_known_never_complete() {
        let default = Capture::default();
        assert_eq!((default.completeness(), default.is_complete()), (Completeness::NotKnown, false));
        assert_eq!(default.to_string(), "whether it is complete is not known");
        let read: Capture = serde_json::from_str(r#"{"rate":48000}"#).unwrap();
        assert_eq!(read.completeness(), Completeness::NotKnown);
        let cut = Capture { rate: 48_000, end: 48, ..default };
        assert_eq!(cut.completeness(), Completeness::NotKnown);
        assert_eq!(cut.to_string(), "its last 48 frames (1 ms) could not be written; whether more of it is missing is not known");
        assert_eq!(Capture { known: true, ..cut }.completeness(), Completeness::Missing);
        assert_eq!(Capture { known: true, ..default }.completeness(), Completeness::Complete);
        // An entry that says nothing (an older session's, a text entry) claims nothing either.
        let entry = UnplacedTake::new("Vox.wav".into(), "why".into(), None, false);
        assert_eq!((entry.completeness(), UnplacedTake::from("Vox.wav (why)").completeness()), (Completeness::NotKnown, Completeness::NotKnown));
    }

    /// Audio from before Record was pressed may be in a punch's kept file: said with its size, apart
    /// from whether the recording is complete.
    #[test]
    fn audio_from_before_the_press_is_disclosed_with_its_size() {
        let held = Capture { rate: 48_000, known: true, before_press: 10_240, ..Capture::default() };
        assert!(held.is_complete());
        assert_eq!(held.to_string(), "the recording is complete; up to its first 10240 frames (213 ms) may be from before Record was pressed");
        assert_eq!(
            Capture { before_press: 192_000, rate: 48_000, ..Capture::default() }.to_string(),
            "whether it is complete is not known; up to its first 192000 frames (4000 ms) may be from before Record was pressed"
        );
    }

    /// A file beside a take holds a part of it: what is said is whether that part is whole, never that
    /// the recording is complete.
    #[test]
    fn a_part_of_a_take_is_never_said_to_be_a_complete_recording() {
        for (part, said) in [
            (TakePart::Beginning, "it keeps the beginning of its take, and that part is whole"),
            (TakePart::End, "it keeps the end of its take, and that part is whole"),
            (TakePart::Before, "it keeps audio from before its take, and that part is whole"),
        ] {
            let whole = Capture { rate: 48_000, known: true, part: Some(part), ..Capture::default() };
            assert_eq!((whole.completeness(), whole.is_complete()), (Completeness::PartWhole, false));
            assert_eq!(whole.to_string(), said);
            let read: Capture = serde_json::from_str(&serde_json::to_string(&whole).unwrap()).unwrap();
            assert_eq!(read, whole);
            let cut = Capture { end: 48, ..whole };
            assert_eq!((cut.completeness(), cut.is_complete()), (Completeness::Missing, false));
            assert!(cut.to_string().ends_with("its last 48 frames (1 ms) could not be written"), "{cut}");
            let unknown = Capture { known: false, ..whole };
            assert_eq!(unknown.completeness(), Completeness::NotKnown);
            assert!(unknown.to_string().ends_with("take; whether that part is whole is not known"), "{unknown}");
        }
    }

    /// Everything a list of kept recordings shows is stored apart, and survives a save, a tag and a
    /// source that moves. An older session's entry has none of it and still loads.
    #[test]
    fn a_kept_files_facts_are_stored_apart_and_survive() {
        let audio = KeptAudio {
            cause: Some(KeptFor::BesideTake),
            placement: TakePlacement::Estimated("the audio device's timing".into()),
            track: Some(TrackId(4)),
            track_name: Some("Vox".into()),
            session_rate: 44_100,
            rate: 48_000,
            channels: 2,
            frames: 96_000,
            position: Some(-480),
        };
        let capture = Capture { rate: 48_000, known: true, before_press: 1, latency_unreported: true, beginning: 2, gaps: 3, end: 4, part: None };
        let entry = UnplacedTake::new("Vox unplaced.wav".into(), "why".into(), None, false).captured(Some(capture)).described(audio.clone());
        let entry = entry.member_of(PassId::from_bits(7), 1, TrackId(4));
        let mut read: UnplacedTake = serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
        assert_eq!(read, entry);
        assert!(read.follow_source(SourceId(9), "Vox unplaced.wav", "Audio Files/Vox unplaced.wav"));
        assert_eq!((read.audio(), read.capture()), (Some(&audio), Some(capture)));
        let old: UnplacedTake = serde_json::from_str(r#"{"path":"Vox.wav","reason":"why"}"#).unwrap();
        assert_eq!((old.audio(), old.capture()), (None, None));
    }
}

#[cfg(test)]
#[path = "pass_identity_tests.rs"]
mod pass_identity_tests;
