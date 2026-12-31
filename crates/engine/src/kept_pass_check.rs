//! The non-destructive checks of a kept pass (ADR 0039 amendment, A.4): where a pass stands in
//! the open document ([`standing`], in memory), whether its audio can be read ([`availability`],
//! from the disk) and whether its kept folder holds what its manifest says ([`validate`]). Every
//! check reads; none deletes, repairs or writes. None reads a file outside the kept folder, beyond
//! the audio files the document's own sources play ([`validate`], [`availability`]) and the audio
//! files the folder's own snapshot names ([`storage`]).

use super::{KEPT_JSON, KEPT_PASS, KeptIndex, Manifest, Outcome, Readout, direct_child, read_bounded, read_id, read_manifest};
use crate::io::Recording;
use crate::midi_journal::Journal;
use crate::midi_take::RecEvent;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use transit_model::{PassId, Session, UnplacedTake};

pub use storage_check::storage;

mod storage_check {
    //! Storage integrity against refusal facts, independent of placement.
    use super::{Damage, PLAN_BYTES, RECORDING, damage, journal_in};
    use crate::io::Recording;
    use crate::kept_pass::record::{Conversion, SnapshotMember};
    use crate::kept_pass::{self as kept, JournalStanding, Manifest, MidiStanding, Outcome, Readout, RefusalRecord};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use transit_model::{PassId, Session, UnplacedTake};

    /// Prove O.2.5's stored state without a document, a full decode, or journal reads.
    /// Failure authorizes no cleanup or ownership release.
    pub fn storage(root: &Path, folder: &Path, record: &RefusalRecord) -> Result<Manifest, Damage> {
        let root = std::fs::canonicalize(root).map_err(|e| Damage(e.to_string()))?;
        if !kept::direct_child(&root, folder) {
            return damage("not a kept folder directly under the root");
        }
        if kept::read_id(&folder.join(kept::KEPT_PASS)) != Readout::Found(record.pass) {
            return damage("the marker names another pass");
        }
        let manifest = match kept::read_manifest(&folder.join(kept::KEPT_JSON)) {
            Readout::Found(m) if m.pass == record.pass => m,
            _ => return damage("the manifest cannot be read or names another pass"),
        };
        let value = read_json(&folder.join(RECORDING))?;
        let identity: Option<PassId> = value.get("pass_id").cloned().map(serde_json::from_value).transpose().map_err(json_error)?;
        let plan: Recording = serde_json::from_value(value).map_err(json_error)?;
        if identity != Some(record.pass) {
            return damage("the plan names another pass");
        }
        let original = &record.plan;
        if original.midi_journal.is_none() != matches!(record.journal, JournalStanding::None) {
            return damage("the refusal journal standing is inconsistent with its plan");
        }
        if plan.start != original.start
            || plan.end != original.end
            || plan.pass != original.pass
            || plan.punch != original.punch
            || plan.cycle != original.cycle
            || plan.count_in != original.count_in
            || plan.rate != original.rate
            || plan.midi_placed
            || manifest.end != original.end
            || manifest.midi_stop != record.midi_stop
            || manifest.session_rate != record.session_rate
        {
            return damage("the stored timing or rate differs from the refusal");
        }
        if manifest.members.len() != original.takes.len()
            || manifest.members.len() != record.members.len()
            || plan.takes.len() != manifest.members.len()
            || record.source_rates.len() != record.members.len()
        {
            return damage("the stored membership differs from the refusal");
        }
        if manifest.tracks != record.tracks || manifest.formats != record.formats || manifest.kept_at != record.kept_at {
            return damage("the refusal inventory differs");
        }
        super::inventory(&manifest)?;
        let journal_name = plan.midi_journal.as_ref().and_then(|p| p.file_name()).and_then(|p| p.to_str());
        if journal_name != manifest.journal.as_deref() {
            return damage("the plan does not name the stored journal");
        }
        check_midi(folder, &manifest, record)?;
        // The snapshot is a session file: read as the session loader reads one (whole, through the
        // checked file access, no size limit), since it embeds plug-in state and can be large.
        let value: serde_json::Value = match crate::io::read_file(folder.join("session.transit")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(json_error)?,
            Err(err) => return damage(err.to_string()),
        };
        let conversions: Vec<Conversion> =
            serde_json::from_value(value.get("kept_conversions").cloned().unwrap_or_else(|| serde_json::json!([]))).map_err(json_error)?;
        let bindings: Vec<SnapshotMember> =
            serde_json::from_value(value.get("kept_members").cloned().unwrap_or_else(|| serde_json::json!([]))).map_err(json_error)?;
        let snapshot: Session = serde_json::from_value(value).map_err(json_error)?;
        if snapshot.sample_rate.hz() != record.session_rate {
            return damage("the snapshot rate differs from the refusal");
        }
        let mut ids = BTreeSet::new();
        if !manifest.members.iter().filter_map(|m| if let Outcome::Source { id, .. } = m.outcome { Some(id) } else { None }).all(|id| ids.insert(id))
        {
            return damage("two members share one source");
        }
        for (index, (((stored, promised), take), recorded_take)) in
            manifest.members.iter().zip(&record.members).zip(&plan.takes).zip(&original.takes).enumerate()
        {
            let name = |path: &Path| path.file_name().and_then(|n| n.to_str()).map(str::to_string);
            if stored.track != promised.track
                || stored.track != take.track
                || stored.track != recorded_take.track
                || name(&take.path).as_deref() != Some(stored.file.as_str())
                || name(&recorded_take.path).as_deref() != Some(stored.file.as_str())
                || stored.file != promised.file
                || stored.name != promised.name
            {
                return damage("the stored member order or file differs");
            }
            match (promised.outcome, stored.outcome) {
                (Outcome::Source { .. }, Outcome::Absent | Outcome::Unresolved) => return damage("source material was not preserved"),
                (_, Outcome::Source { id, channels, frames, disk }) => {
                    let source = snapshot.source(id).ok_or_else(|| Damage("the snapshot source is missing".into()))?;
                    let binding: Vec<_> = bindings.iter().filter(|b| b.member == index).collect();
                    let listed = match binding.as_slice() {
                        [b] if b.track == stored.track => snapshot
                            .unplaced_takes
                            .get(b.entry)
                            .is_some_and(|u| u.pass() == Some(record.pass) && matches!(u, UnplacedTake::File { source: Some(s), .. } if *s == id)),
                        _ => false,
                    };
                    if !listed || usize::from(source.channels) != channels || source.frames != frames || source.disk != disk {
                        return damage("the snapshot does not map the member to its audio");
                    }
                    let converted: Vec<_> = conversions.iter().filter(|c| c.member == index).collect();
                    let rate = if let Outcome::Source { channels: before_channels, frames: before_frames, disk: before_disk, .. } = promised.outcome {
                        let before_rate = record.source_rates[index];
                        if channels != before_channels {
                            return damage("the source channels changed");
                        }
                        match converted.as_slice() {
                            [] if frames == before_frames && disk == before_disk => before_rate,
                            [c] if c.source_frames == before_frames
                                && c.source_channels == channels
                                && c.source_rate == before_rate
                                && before_rate != record.session_rate
                                && c.frames == frames
                                && c.frames == converted_frames(before_frames, before_rate, record.session_rate) =>
                            {
                                record.session_rate
                            }
                            _ => return damage("the source extent changed without a recorded conversion"),
                        }
                    } else {
                        if !converted.is_empty() {
                            return damage("a recovery improvement cannot claim a source conversion");
                        }
                        source.sample_rate
                    };
                    if source.sample_rate != rate {
                        return damage("the source rate changed");
                    }
                    let path = PathBuf::from(&source.path);
                    let path = if path.is_absolute() { path } else { folder.join(path) };
                    super::audio_extent::check(&path, channels, rate, frames)?;
                }
                _ => {}
            }
        }
        if bindings.len() != manifest.members.iter().filter(|m| matches!(m.outcome, Outcome::Source { .. })).count()
            || bindings.iter().any(|b| bindings.iter().filter(|other| other.entry == b.entry).count() != 1)
        {
            return damage("the snapshot member bindings are inconsistent");
        }
        if conversions.iter().any(|c| c.member >= manifest.members.len() || !matches!(manifest.members[c.member].outcome, Outcome::Source { .. })) {
            return damage("conversion names no source member");
        }
        Ok(manifest)
    }

    /// The frames converting `frames` from `from` Hz to `to` Hz gives: the count
    /// `transit_dsp::offline::resample` allots each channel (its ratio, rounded, capped).
    fn converted_frames(frames: u64, from: u32, to: u32) -> u64 {
        if from == 0 || to == 0 || from == to {
            return frames;
        }
        let ratio = f64::from(to) / f64::from(from);
        ((frames as f64 * ratio).round() as usize).min(transit_dsp::offline::MAX_OFFLINE_SAMPLES) as u64
    }

    fn read_json(path: &Path) -> Result<serde_json::Value, Damage> {
        match kept::read_bounded(path, PLAN_BYTES) {
            Readout::Found(bytes) => serde_json::from_slice(&bytes).map_err(json_error),
            _ => damage(format!("{} cannot be read", path.display())),
        }
    }

    fn json_error(err: serde_json::Error) -> Damage {
        Damage(err.to_string())
    }

    fn check_midi(folder: &Path, m: &Manifest, r: &RefusalRecord) -> Result<(), Damage> {
        if m.midi_standing != r.journal.kind() || m.midi_unavailable.as_deref() != r.journal.reason() {
            return damage("the MIDI standing differs from the refusal");
        }
        if let Some(name) = &m.journal {
            let path = journal_in(folder, name)?;
            if !std::fs::metadata(path).is_ok_and(|meta| meta.len() == m.journal_len) {
                return damage("the stored journal length differs");
            }
        } else if m.journal_len != 0 || m.journal_source.is_some() {
            return damage("journal metadata without a journal");
        }
        match &r.journal {
            JournalStanding::Complete { path, len } | JournalStanding::CutOff { path, len, .. } => {
                if m.journal.is_none()
                    || m.journal_len != *len
                    || m.journal_source.as_ref() != Some(path)
                    || m.journal_complete != (m.midi_standing == MidiStanding::Complete)
                {
                    return damage("the promised journal was not stored");
                }
            }
            JournalStanding::None | JournalStanding::Unavailable { .. } => {
                if m.journal.is_some() || m.journal_complete {
                    return damage("unexpected stored journal");
                }
            }
            JournalStanding::KnownIncomplete { partial } => {
                if m.journal_complete || m.journal.is_some() && m.journal_source.as_ref() != Some(partial) {
                    return damage("known-incomplete MIDI was promoted or has another salvage source");
                }
            }
        }
        Ok(())
    }
}

mod audio_extent {
    //! Inspect float WAV headers and actual extent without trusting data chunk lengths.
    use super::{Damage, damage};
    use std::io::{Read, Seek, SeekFrom};
    use std::path::Path;

    pub(super) fn check(path: &Path, channels: usize, rate: u32, frames: u64) -> Result<(), Damage> {
        if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            return damage("the stored audio is not a regular file");
        }
        crate::file_access::check_read(path).map_err(Damage)?;
        let mut file = std::fs::File::open(path).map_err(io_error)?;
        let len = file.metadata().map_err(io_error)?.len();
        let mut riff = [0; 12];
        file.read_exact(&mut riff).map_err(io_error)?;
        if !matches!(&riff[..4], b"RIFF" | b"RF64") || &riff[8..] != b"WAVE" {
            return damage("stored audio is not a take WAV");
        }
        let mut format = false;
        loop {
            let mut chunk = [0; 8];
            file.read_exact(&mut chunk).map_err(io_error)?;
            let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
            let offset = file.stream_position().map_err(io_error)?;
            match &chunk[..4] {
                b"fmt " => {
                    if !(16..=1024).contains(&size) {
                        return damage("invalid stored audio format chunk");
                    }
                    let mut fmt = vec![0; size as usize];
                    file.read_exact(&mut fmt).map_err(io_error)?;
                    let word = |i| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
                    let hz = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                    let float = word(0) == 3
                        || (word(0) == 0xfffe
                            && size >= 40
                            && word(16) == 22
                            && word(18) == 32
                            && fmt[24..40] == [3, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
                    format = float
                        && word(14) == 32
                        && usize::from(word(2)) == channels
                        && hz == rate
                        && usize::from(word(12)) == channels.saturating_mul(4)
                        && channels != 0
                        && rate != 0;
                }
                b"data" => {
                    let needed = frames.checked_mul(channels as u64).and_then(|n| n.checked_mul(4));
                    if !format || !needed.is_some_and(|n| len.saturating_sub(offset) >= n) {
                        return damage("the stored audio header or extent differs from the refusal");
                    }
                    return Ok(());
                }
                _ => {}
            }
            let next = offset.checked_add(size).and_then(|n| n.checked_add(size % 2));
            let Some(next) = next.filter(|next| *next <= len) else { return damage("audio chunk exceeds the file") };
            file.seek(SeekFrom::Start(next)).map_err(io_error)?;
        }
    }

    fn io_error(err: std::io::Error) -> Damage {
        Damage(err.to_string())
    }
}

/// Why a kept pass cannot be placed: said to the person as [`DAMAGED`], whatever the detail.
pub const DAMAGED: &str = "The kept recording could not be read. Its files were kept.";
/// The most `recording.json` is read.
const PLAN_BYTES: u64 = 16 * 1024 * 1024;

/// A kept pass that does not hold what it must: the detail is for the log and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Damage(pub String);

impl std::fmt::Display for Damage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(DAMAGED)
    }
}

fn damage<T>(detail: impl Into<String>) -> Result<T, Damage> {
    Err(Damage(detail.into()))
}

/// Where a pass stands in a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Its placed mark is in the document. Never listed.
    Placed,
    /// Listed, and may be placed, as far as memory can tell ([`availability`] reads the disk).
    Offered,
    /// Listed, and may not be placed: the kept recording could not be read.
    Unavailable,
    /// Not listed: the document holds no complete membership of it, or it does not relate to it.
    NotListed,
}

/// Every pass `s` relates to: a pending entry tagged with it, or its placed mark.
pub fn passes(s: &Session) -> BTreeSet<PassId> {
    s.unplaced_takes.iter().filter_map(UnplacedTake::pass).chain(s.placed_passes.iter().copied()).collect()
}

/// Where `pass` stands in `s`, by the kept folders of `index` and memory alone. Placed when its
/// mark is in the document (also with tagged entries left beside it). Offered only when exactly one
/// complete folder holds it, the document's entries tagged with it are exactly one per source
/// member of its manifest (the same source) and one for its journal when it has one (the journal's
/// own file name, never a source-less audio entry), every member is a source and the journal was
/// complete. Unavailable when it relates, the document still holds an entry for every source member
/// and the journal, and a member is not a source or the journal was not complete; also when the
/// only folder naming it is an interrupted retention, or more than one complete folder names it.
/// Otherwise not listed: a pass is never offered in parts.
pub fn standing(s: &Session, pass: PassId, index: &KeptIndex) -> Standing {
    if s.placed_passes.contains(&pass) {
        return Standing::Placed;
    }
    let tagged: Vec<&UnplacedTake> = s.unplaced_takes.iter().filter(|u| u.pass() == Some(pass)).collect();
    if tagged.is_empty() {
        return Standing::NotListed;
    }
    let Some(found) = index.get(pass) else { return Standing::NotListed };
    let manifest = match found.complete.as_slice() {
        [(_, manifest)] => manifest,
        [] if found.interrupted.is_empty() => return Standing::NotListed,
        _ => return Standing::Unavailable,
    };
    let sources: Vec<_> = manifest
        .members
        .iter()
        .filter_map(|m| match m.outcome {
            Outcome::Source { id, .. } => Some(id),
            Outcome::Unresolved | Outcome::Absent => None,
        })
        .collect();
    let is_source = |u: &UnplacedTake, id| matches!(u, UnplacedTake::File { source: Some(s), .. } if *s == id);
    let is_journal = |u: &UnplacedTake| match (u, &manifest.journal) {
        (UnplacedTake::File { source: None, path, .. }, Some(name)) => Path::new(path).file_name().is_some_and(|f| f.to_str() == Some(name)),
        _ => false,
    };
    let held =
        sources.iter().all(|id| tagged.iter().any(|u| is_source(u, *id))) && (manifest.journal.is_none() || tagged.iter().any(|u| is_journal(u)));
    let exact = held
        && tagged.len() == sources.len() + usize::from(manifest.journal.is_some())
        && sources.iter().all(|id| tagged.iter().filter(|u| is_source(u, *id)).count() == 1)
        && tagged.iter().filter(|u| is_journal(u)).count() == usize::from(manifest.journal.is_some());
    let all_sources = sources.len() == manifest.members.len();
    let complete_journal = (manifest.journal.is_none() || manifest.journal_complete) && manifest.midi_unavailable.is_none() && !two_kinds(manifest);
    match (exact, held, all_sources && complete_journal) {
        (true, _, true) => Standing::Offered,
        (_, true, false) => Standing::Unavailable,
        _ => Standing::NotListed,
    }
}

/// Can the audio of every member of `manifest` be read from `s`? Each member must be a source the
/// document holds with audio in its pool, of the manifest's channels and frames. A source held in
/// memory must hold them; it is the only kind that may place after its take file has gone. A source
/// played from its file must still be: the file its stream actually reads may be read here, its
/// header says the manifest's channels and frames, and its rate is the stream's and the session's
/// in a format that streams. A header is metadata only: this is no proof that every sample of the
/// file can later be read.
pub fn availability(s: &Session, manifest: &Manifest) -> Result<(), Damage> {
    for m in &manifest.members {
        let Outcome::Source { id, channels, frames, disk } = m.outcome else {
            return damage(format!("the take {} was not kept as audio", m.file));
        };
        let Some(audio) = s.source(id).and(s.pool.get(id)) else { return damage(format!("the source of {} is not in the session", m.file)) };
        if audio.is_disk() != disk {
            return damage(format!("the source of {} is no longer played the way it was kept", m.file));
        }
        match audio.disk.as_deref() {
            None => {
                let held = &audio.buffer.channels;
                if held.len() != channels || held.iter().any(|c| c.len() as u64 != frames) {
                    return damage(format!("the audio of {} is not what was kept", m.file));
                }
            }
            Some(stream) => {
                let path = stream.path();
                crate::file_access::check_read(&path).map_err(|why| Damage(format!("{}: {why}", path.display())))?;
                let Some((info, _)) = crate::io::disk::probe(&path) else { return damage(format!("{} cannot be read", path.display())) };
                let rate = s.sample_rate.hz();
                let shape =
                    usize::from(info.channels) == channels && info.frames == frames && stream.channels() == channels && stream.frames() == frames;
                let streams = matches!(info.format, transit_audio_io::FileFormat::Wav | transit_audio_io::FileFormat::Aiff);
                if !shape || !streams || info.sample_rate != stream.rate() || stream.rate() != rate {
                    return damage(format!("{} is not the audio that was kept", path.display()));
                }
            }
        }
    }
    Ok(())
}

/// A kept pass whose folder holds what its manifest says ([`validate`]).
#[derive(Debug, Clone)]
pub struct Validated {
    /// The folder, canonical.
    pub folder: PathBuf,
    pub manifest: Manifest,
    /// The retained plan (`recording.json`): timing only, never membership or paths.
    pub plan: Recording,
    /// The folder's own journal as read, when the pass has MIDI.
    pub journal: Option<Journal>,
    /// Its events, every raw record accounted for.
    pub events: Vec<RecEvent>,
}

/// Check that the kept folder `folder` holds the pass `pass` whole, for the open document `s`,
/// reading only files inside the folder (and the audio files of the document's own sources,
/// [`availability`]). Nothing is deleted, repaired or written; any failure is [`Damage`].
///
/// The folder is a real directory directly in the autosave `root`; its `kept-pass` and `kept.json`
/// name `pass`; its journal is a bare file name with the journal extension, a regular file in the
/// folder; its `recording.json` parses, and the plan's takes are the manifest's members one for one,
/// in order (track and bare file name): the manifest alone says what the pass holds. The journal is
/// checked before any filtering: its byte length is the manifest's, it was not cut off, every raw
/// record is on a track its header names and the raw records' tracks are the manifest's MIDI
/// tracks, every record's offset converts, and its events account for every record. Its header
/// agrees with the plan (start, loop pass, punch, the loop it was cut by, a count-in in both) and
/// its session rate with the manifest's and the session's; the manifest sets the pass's end, not
/// negative, and the Stop held notes end at when there is a journal.
pub fn validate(root: &Path, folder: &Path, pass: PassId, s: &Session) -> Result<Validated, Damage> {
    let real = std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir());
    let root = std::fs::canonicalize(root).map_err(|err| Damage(format!("{}: {err}", root.display())))?;
    if !real || !direct_child(&root, folder) {
        return damage(format!("{} is not a folder directly in the autosave folder", folder.display()));
    }
    let folder = std::fs::canonicalize(folder).map_err(|err| Damage(format!("{}: {err}", folder.display())))?;
    if read_id(&folder.join(KEPT_PASS)) != Readout::Found(pass) {
        return damage(format!("{KEPT_PASS} does not name {pass}"));
    }
    let manifest = match read_manifest(&folder.join(KEPT_JSON)) {
        Readout::Found(m) if m.pass == pass => m,
        _ => return damage(format!("{KEPT_JSON} does not name {pass}")),
    };
    if two_kinds(&manifest) {
        return damage("a track recorded both audio and MIDI");
    }
    if manifest.midi_unavailable.is_some()
        || matches!(manifest.midi_standing, super::MidiStanding::Unavailable | super::MidiStanding::KnownIncomplete)
    {
        return damage("the pass's MIDI is unavailable");
    }
    let journal_file = match &manifest.journal {
        Some(name) => Some(journal_in(&folder, name)?),
        None => None,
    };
    let plan: Recording = match read_bounded(&folder.join(RECORDING), PLAN_BYTES) {
        Readout::Found(bytes) => serde_json::from_slice(&bytes).map_err(|err| Damage(format!("{RECORDING}: {err}")))?,
        _ => return damage(format!("{RECORDING} cannot be read")),
    };
    let captured = plan.takes.len() == manifest.members.len()
        && plan
            .takes
            .iter()
            .zip(&manifest.members)
            .all(|(t, m)| t.track == m.track && t.path.file_name().and_then(|f| f.to_str()) == Some(m.file.as_str()));
    if !captured {
        return damage("the plan's takes are not the manifest's members");
    }
    if manifest.session_rate != s.sample_rate.hz() {
        return damage(format!("kept at {} Hz, the session runs at {} Hz", manifest.session_rate, s.sample_rate.hz()));
    }
    if !manifest.end.is_some_and(|end| end >= 0) {
        return damage("the pass's end is not set");
    }
    let (journal, events) = match journal_file {
        Some(path) => {
            let (journal, events) = check_journal(&path, &manifest, &plan)?;
            (Some(journal), events)
        }
        None if manifest.midi_tracks.is_empty() => (None, Vec::new()),
        None => return damage("MIDI tracks without a journal"),
    };
    inventory(&manifest)?;
    availability(s, &manifest)?;
    Ok(Validated { folder, manifest, plan, journal, events })
}

fn two_kinds(manifest: &Manifest) -> bool {
    manifest.members.iter().any(|m| manifest.midi_tracks.iter().any(|t| t.track == m.track))
        || manifest.tracks.iter().any(|t| manifest.tracks.iter().any(|other| other.track == t.track && other.kind != t.kind))
}

/// The ordered inventory covers exactly the audio and MIDI tracks, without duplicates.
fn inventory(m: &Manifest) -> Result<(), Damage> {
    let audio: BTreeSet<_> = m.members.iter().map(|t| t.track).collect();
    let midi: BTreeSet<_> = m.midi_tracks.iter().map(|t| t.track).collect();
    let listed_audio: BTreeSet<_> = m.tracks.iter().filter(|t| t.kind == super::TrackKind::Audio).map(|t| t.track).collect();
    let listed_midi: BTreeSet<_> = m.tracks.iter().filter(|t| t.kind == super::TrackKind::Midi).map(|t| t.track).collect();
    if audio != listed_audio || midi != listed_midi || m.tracks.len() != audio.len() + midi.len() {
        return damage("the track inventory does not match the recorded tracks");
    }
    Ok(())
}

/// The plan of a recording in an autosave folder.
const RECORDING: &str = "recording.json";

/// The journal `name` names in `folder`: a bare file name with the journal extension, a regular
/// file there.
fn journal_in(folder: &Path, name: &str) -> Result<PathBuf, Damage> {
    let bare = !name.is_empty() && !name.contains(['/', '\\', ':']) && Path::new(name).file_name().and_then(|f| f.to_str()) == Some(name);
    let extension = Path::new(name).extension().and_then(|x| x.to_str()) == Some(crate::midi_journal::EXTENSION);
    if !bare || !extension {
        return damage(format!("{name:?} is not a journal file name"));
    }
    let path = folder.join(name);
    if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
        return damage(format!("{name} is not a file in the kept folder"));
    }
    Ok(path)
}

/// The journal at `path` checked as [`validate`] says, its raw records before any filtering.
fn check_journal(path: &Path, manifest: &Manifest, plan: &Recording) -> Result<(Journal, Vec<RecEvent>), Damage> {
    let len = std::fs::metadata(path).map_err(|err| Damage(format!("{}: {err}", path.display())))?.len();
    if len != manifest.journal_len {
        return damage(format!("the journal holds {len} bytes, {} were kept", manifest.journal_len));
    }
    let journal = crate::midi_journal::read(path).map_err(|err| Damage(err.to_string()))?;
    if journal.truncated || !manifest.journal_complete {
        return damage("the journal was cut off");
    }
    check_raw_records(&journal, manifest)?;
    let h = &journal.header;
    let timing = h.session_rate == manifest.session_rate
        && h.plan_start == plan.start
        && h.pass == plan.pass
        && h.punch == plan.punch
        && h.loop_range == plan.cycle
        && h.count_in.is_some()
        && h.count_in == plan.count_in;
    if !timing {
        return damage("the journal's header does not agree with the plan");
    }
    if manifest.midi_stop.is_none() {
        return damage("the Stop held notes end at is not set");
    }
    let events = journal.events();
    if events.len() != journal.records.len() {
        return damage("a journal record has no event");
    }
    Ok((journal, events))
}

/// The raw records of `journal`, before any filtering ([`Journal::events`] drops a record on a
/// track its header does not name, and one whose offset overflows): every record is on a track the
/// header names, the records' tracks are the manifest's MIDI tracks, and every offset converts.
/// Decided on the records alone, whatever else the journal or the manifest says.
pub(crate) fn check_raw_records(journal: &Journal, manifest: &Manifest) -> Result<(), Damage> {
    let h = &journal.header;
    if h.device_rate == 0 {
        return damage("the journal has no device rate");
    }
    let of_parts = || journal.parts.events.iter().map(|e| e.track);
    if journal.records.iter().map(|r| r.track).chain(of_parts()).any(|t| !h.tracks.contains(&t)) {
        return damage("a journal record is on a track its header does not name");
    }
    let raw: BTreeSet<_> = journal.records.iter().map(|r| r.track).chain(of_parts()).collect();
    let kept: BTreeSet<_> = manifest.midi_tracks.iter().map(|t| t.track).collect();
    if raw != kept {
        return damage("the journal's tracks are not the manifest's");
    }
    let rate = i128::from(h.device_rate);
    let converts = journal.records.iter().all(|r| {
        let frames = i128::from(r.frame) - i128::from(h.output_frame);
        i64::try_from((frames * i128::from(h.session_rate) + rate / 2).div_euclid(rate)).is_ok()
    });
    if !converts {
        return damage("a journal record's offset overflows");
    }
    Ok(())
}

/// Check that `pass` may be placed in `s` from the kept folders of `index` under `root`: offered
/// ([`standing`]) and its one complete folder valid ([`validate`], which reads the audio too).
pub fn check_offer(root: &Path, index: &KeptIndex, s: &Session, pass: PassId) -> Result<Validated, Refused> {
    match standing(s, pass, index) {
        Standing::Offered => {}
        other => return Err(Refused::NotOffered(other)),
    }
    let folder = index.get(pass).and_then(|f| f.complete.first()).map(|(dir, _)| dir.clone()).ok_or(Refused::NotOffered(Standing::NotListed))?;
    validate(root, &folder, pass, s).map_err(Refused::Damaged)
}

/// Why [`check_offer`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    NotOffered(Standing),
    Damaged(Damage),
}
