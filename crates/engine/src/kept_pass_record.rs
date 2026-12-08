//! The refusal facts needed by retention and its independent storage check (ADR 0039 O2).

use super::{Member, TrackFormat};
use crate::io::Recording;
use std::path::PathBuf;
use transit_model::{PassId, Session, TrackId};
use transit_time::Samples;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Audio,
    Midi,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecordedTrack {
    pub track: TrackId,
    pub position: Option<usize>,
    pub name: String,
    pub kind: TrackKind,
}

/// Build once at refusal, without reading a journal. MIDI ids come from trusted records.
pub fn track_inventory(s: &Session, members: &[Member], midi: impl IntoIterator<Item = TrackId>) -> Vec<RecordedTrack> {
    let mut keys = Vec::new();
    for member in members {
        let key = (member.track, TrackKind::Audio);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut midi: Vec<_> = midi.into_iter().collect();
    midi.sort_unstable();
    midi.dedup();
    keys.extend(midi.into_iter().map(|id| (id, TrackKind::Midi)));
    let mut tracks: Vec<_> = keys
        .into_iter()
        .map(|(track, kind)| {
            let position = s.tracks.iter().position(|t| t.id == track);
            RecordedTrack { track, kind, position, name: s.track(track).map(|t| t.name.clone()).unwrap_or_default() }
        })
        .collect();
    // Stable sort preserves member order, then MIDI id order, for missing tracks.
    tracks.sort_by_key(|t| t.position.unwrap_or(usize::MAX));
    tracks
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiStanding {
    None,
    Complete,
    CutOff,
    Unavailable,
    KnownIncomplete,
}

/// Resolved refusal input. Trusted paths have already passed the description's containment
/// and journal trust checks. Unavailable paths are provenance and must never be opened.
/// Pending with held events must go through O3's MIDI stage before constructing this input.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum JournalStanding {
    None,
    Complete { path: PathBuf, len: u64 },
    CutOff { path: PathBuf, len: u64, records: usize },
    Unavailable { path: Option<PathBuf>, reason: String },
    KnownIncomplete { partial: PathBuf },
}

pub const INCOMPLETE: &str = "its MIDI was not fully saved before transit stopped";

impl JournalStanding {
    pub fn kind(&self) -> MidiStanding {
        match self {
            Self::None => MidiStanding::None,
            Self::Complete { .. } => MidiStanding::Complete,
            Self::CutOff { .. } => MidiStanding::CutOff,
            Self::Unavailable { .. } => MidiStanding::Unavailable,
            Self::KnownIncomplete { .. } => MidiStanding::KnownIncomplete,
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Unavailable { reason, .. } => Some(reason),
            Self::KnownIncomplete { .. } => Some(INCOMPLETE),
            _ => None,
        }
    }
}

/// The description's immutable record of the refusal. O3 supplies its file and ownership.
/// `source_rates[i]` is the recorded source rate of `members[i]`, zero for a non-source.
/// `pass` bridges the plan identity until O1's `Recording::pass_id` is joined here.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RefusalRecord {
    pub pass: PassId,
    pub plan: Recording,
    pub kept_at: u64,
    pub reason: String,
    pub session_rate: u32,
    pub midi_stop: Option<Samples>,
    pub members: Vec<Member>,
    pub source_rates: Vec<u32>,
    pub tracks: Vec<RecordedTrack>,
    pub formats: Vec<TrackFormat>,
    pub journal: JournalStanding,
}

/// Snapshot-local evidence of conversion, indexed by the original take index.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Conversion {
    pub member: usize,
    pub source_frames: u64,
    pub source_channels: usize,
    pub source_rate: u32,
    pub frames: u64,
}

/// Local bridge to O1's member-indexed entries. The entry index is in this snapshot only.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SnapshotMember {
    pub member: usize,
    pub track: TrackId,
    pub entry: usize,
}
