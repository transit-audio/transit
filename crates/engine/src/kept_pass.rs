//! Recordings kept but not placed, identified as passes (ADR 0039 amendment, A.4): the opaque
//! identity of a refused pass and its mint, the kept folder (its `kept-pass` marker and its
//! `kept.json` manifest), the retention that publishes one, the discovery of kept folders under the
//! autosave root, the non-destructive checks of a kept pass ([`check`]) and the dependency check
//! that guards deleting a folder ([`deps`]).
//!
//! Nothing here deletes a file of a recording, repairs one or places one. A kept folder is
//! published marker first and manifest last, so a crash in between leaves an interrupted
//! retention: never entered into legacy recovery, never cleaned up as an empty leftover.

use crate::autosave;
use crate::io::{KeptPass, Recording};
use crate::{Engine, EngineError, Result};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use transit_model::{ChannelFormat, PassId, Session, SourceId, TrackId};
use transit_time::Samples;

#[path = "kept_pass_check.rs"]
pub mod check;
#[path = "kept_pass_deps.rs"]
pub mod deps;
#[path = "kept_pass_place.rs"]
pub(crate) mod place;

/// The marker a kept folder holds first: the identity of its pass, 32 lowercase hex digits.
pub const KEPT_PASS: &str = "kept-pass";
/// The manifest a kept folder holds last ([`Manifest`]).
pub const KEPT_JSON: &str = "kept.json";
/// The marker a crash folder holds once a recovery refused its pass: the identity that recovery
/// minted, so a later recovery of the same folder reuses it.
pub const RECOVERED_PASS: &str = "recovered-pass";
/// The most a marker file is read: an identity and nothing else.
const MARKER_BYTES: u64 = 64;
/// The most a manifest is read.
const MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

/// A new pass identity: 128 bits from the operating system's random source. A collision with an
/// identity already kept is checked when the pass is retained, not here.
pub fn mint() -> Result<PassId> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| EngineError::Io(format!("no random bytes for a recording pass identity: {err}")))?;
    Ok(PassId::from_bits(u128::from_le_bytes(bytes)))
}

impl Engine {
    /// A new pass identity ([`mint`]); in tests, the next one injected first.
    pub fn new_pass_id(&mut self) -> Result<PassId> {
        match self.pass_ids.pop_front() {
            Some(id) => Ok(id),
            None => mint(),
        }
    }
}

/// What a kept folder says of its pass (`kept.json`). The journal is a bare local file
/// name; `journal_source` is provenance only and is never opened by a manifest reader.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub pass: PassId,
    pub tracks: Vec<RecordedTrack>,
    pub midi_standing: MidiStanding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_unavailable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_source: Option<PathBuf>,
    /// The time the refusal record carries for the retention, in milliseconds since the Unix epoch (the caller's clock).
    pub kept_at: u64,
    /// The session rate at the refusal.
    pub session_rate: u32,
    /// The bare file name of the folder's own copy of the journal; none when the pass had no MIDI.
    pub journal: Option<String>,
    /// The byte length of that copy.
    pub journal_len: u64,
    /// The copy read back whole at retention: a journal, not cut off by a crash.
    pub journal_complete: bool,
    /// Where held notes end, in samples since the latch: the Stop that placement used, or
    /// recovery's estimate.
    pub midi_stop: Option<Samples>,
    /// Where the pass ended, in samples since the latch.
    pub end: Option<Samples>,
    /// One member per take of the captured pass, in the plan's order, never fewer.
    pub members: Vec<Member>,
    /// The distinct tracks of the journal's records, with their names at the refusal.
    pub midi_tracks: Vec<NamedTrack>,
    /// The channel format of each member track at the refusal.
    pub formats: Vec<TrackFormat>,
}

/// One take of a captured pass.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Member {
    pub track: TrackId,
    /// The take file's bare name.
    pub file: String,
    /// The track's name at the refusal (empty when it was gone).
    pub name: String,
    pub outcome: Outcome,
}

/// What a take became at the refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It became the source `id`: `channels` and `frames` of audio, played from its file when `disk`.
    Source { id: SourceId, channels: usize, frames: u64, disk: bool },
    /// It was listed without a source: it could not be read.
    Unresolved,
    /// It produced nothing to keep (empty or missing).
    Absent,
}

/// A track and its name at the refusal.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NamedTrack {
    pub track: TrackId,
    pub name: String,
}

/// A track and its channel format at the refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackFormat {
    pub track: TrackId,
    pub format: ChannelFormat,
}

/// The members of the captured pass `plan` as the refusal `kept` left them in `s`: one per take of
/// the plan, in order. A take kept as a source whose audio `s` holds is that source; one listed
/// without a source is unresolved; anything else produced nothing to keep.
pub fn members(plan: &Recording, kept: &KeptPass, s: &Session) -> Vec<Member> {
    plan.takes
        .iter()
        .map(|t| {
            let source = kept.sources.iter().find(|(track, path, _)| *track == t.track && *path == t.path).map(|(_, _, id)| *id);
            let shown = t.path.display().to_string();
            let outcome = match source.and_then(|id| s.pool.get(id).map(|a| (id, a))) {
                Some((id, audio)) => {
                    Outcome::Source { id, channels: audio.buffer.num_channels(), frames: audio.frames() as u64, disk: audio.is_disk() }
                }
                None if kept.unresolved.contains(&shown) => Outcome::Unresolved,
                None => Outcome::Absent,
            };
            let file = t.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let name = s.track(t.track).map(|x| x.name.clone()).unwrap_or_default();
            Member { track: t.track, file, name, outcome }
        })
        .collect()
}

#[path = "kept_pass_record.rs"]
mod record;
pub use record::{JournalStanding, MidiStanding, RecordedTrack, RefusalRecord, TrackKind, track_inventory};
mod retain {
    //! Publication from refusal facts, without consulting unavailable journal provenance.

    use super::record::{Conversion, SnapshotMember};
    use super::*;

    /// Retain the description's resolved refusal. The caller supplies trusted material paths;
    /// unavailable journal provenance never reaches a file operation. No host calls this yet.
    pub fn retain_kept(root: &Path, session: &Session, origin: Option<&str>, record: &RefusalRecord, resume: Option<&Path>) -> Result<PathBuf> {
        if session.sample_rate.hz() != record.session_rate
            || record.members.len() != record.plan.takes.len()
            || record.source_rates.len() != record.members.len()
            || record.plan.midi_journal.is_none() != matches!(record.journal, JournalStanding::None)
        {
            return Err(EngineError::Io("inconsistent refusal record".into()));
        }
        let mut plan = record.plan.clone();
        // Never pass provenance to autosave::own_journal, even for a metadata probe.
        plan.midi_journal = None;
        plan.midi_placed = false;
        let copied = std::cell::RefCell::new(None);
        let before = |dir: &Path| -> Result<()> {
            check_collision(root, dir, record.pass, resume)?;
            autosave::write_synced(&dir.join(KEPT_PASS), record.pass.to_string().as_bytes()).map_err(|err| io_error(dir, &err))?;
            *copied.borrow_mut() = Some(copy_journal(dir, &record.journal)?);
            Ok(())
        };
        let after = |dir: &Path, owned: &Recording| -> Result<()> {
            let (journal, journal_len, journal_source) =
                copied.borrow_mut().take().ok_or_else(|| EngineError::Io("the journal copy was not completed".into()))?;
            let mut members = record.members.clone();
            let mut conversions = Vec::new();
            let mut bindings = Vec::new();
            for (index, (member, rate)) in members.iter_mut().zip(&record.source_rates).enumerate() {
                if let Outcome::Source { id, channels, frames, disk } = &mut member.outcome {
                    let source = session.source(*id).ok_or_else(|| EngineError::Io("a refused source is missing".into()))?;
                    if *rate != source.sample_rate {
                        if source.sample_rate != record.session_rate || usize::from(source.channels) != *channels {
                            return Err(EngineError::Io("a refused source has an unsupported conversion".into()));
                        }
                        conversions.push(Conversion {
                            member: index,
                            source_frames: *frames,
                            source_channels: *channels,
                            source_rate: *rate,
                            frames: source.frames,
                        });
                        *frames = source.frames;
                    }
                    *disk = source.disk;
                    let entries: Vec<_> = session
                        .unplaced_takes
                        .iter()
                        .enumerate()
                        .filter(|(_, u)| {
                            u.pass() == Some(record.pass) && matches!(u, transit_model::UnplacedTake::File { source: Some(s), .. } if *s == *id)
                        })
                        .collect();
                    let [(entry, _)] = entries.as_slice() else {
                        return Err(EngineError::Io("a refused member has no unique snapshot entry".into()));
                    };
                    bindings.push(SnapshotMember { member: index, track: member.track, entry: *entry });
                }
            }
            // The snapshot format has no conversion provenance yet. Keep this evidence in the
            // snapshot itself, as an optional extension ignored by ordinary Session readers.
            let snapshot_path = dir.join("session.transit");
            let bytes = std::fs::read(&snapshot_path).map_err(|err| io_error(&snapshot_path, &err))?;
            let mut snapshot: serde_json::Value = serde_json::from_slice(&bytes).map_err(json_error)?;
            let object = snapshot.as_object_mut().ok_or_else(|| EngineError::Io("the kept snapshot is not an object".into()))?;
            object.insert("kept_conversions".into(), serde_json::to_value(&conversions).map_err(json_error)?);
            object.insert("kept_members".into(), serde_json::to_value(&bindings).map_err(json_error)?);
            autosave::write_atomically(&snapshot_path, &serde_json::to_vec_pretty(&snapshot).map_err(json_error)?)?;
            // O1 seam: write the identity as an envelope field until Recording owns pass_id.
            let mut stored_plan = serde_json::to_value(owned).map_err(json_error)?;
            let object = stored_plan.as_object_mut().ok_or_else(|| EngineError::Io("the kept plan is not an object".into()))?;
            object.insert("pass_id".into(), serde_json::to_value(record.pass).map_err(json_error)?);
            object.insert("midi_journal".into(), serde_json::to_value(journal.as_ref().map(|name| dir.join(name))).map_err(json_error)?);
            autosave::write_atomically(&dir.join("recording.json"), &serde_json::to_vec_pretty(&stored_plan).map_err(json_error)?)?;
            let manifest = Manifest {
                pass: record.pass,
                kept_at: record.kept_at,
                session_rate: record.session_rate,
                tracks: record.tracks.clone(),
                midi_standing: record.journal.kind(),
                midi_unavailable: record.journal.reason().map(str::to_string),
                journal_source,
                journal,
                journal_len,
                journal_complete: matches!(record.journal, JournalStanding::Complete { .. }),
                midi_stop: record.midi_stop,
                end: record.plan.end,
                members,
                midi_tracks: record
                    .tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Midi)
                    .map(|t| NamedTrack { track: t.track, name: t.name.clone() })
                    .collect(),
                formats: record.formats.clone(),
            };
            autosave::write_atomically(&dir.join(KEPT_JSON), &serde_json::to_vec_pretty(&manifest).map_err(json_error)?)
        };
        autosave::retain_with(root, session, origin, &plan, before, after)
    }

    fn json_error(err: serde_json::Error) -> EngineError {
        EngineError::Io(err.to_string())
    }

    fn copy_journal(dir: &Path, standing: &JournalStanding) -> Result<(Option<String>, u64, Option<PathBuf>)> {
        let (path, expected, optional) = match standing {
            JournalStanding::None | JournalStanding::Unavailable { .. } => return Ok((None, 0, None)),
            JournalStanding::Complete { path, len } | JournalStanding::CutOff { path, len, .. } => (path, Some(*len), false),
            JournalStanding::KnownIncomplete { partial } => (partial, None, true),
        };
        let read = || -> Result<Vec<u8>> {
            if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
                || path.extension().and_then(|e| e.to_str()) != Some(crate::midi_journal::EXTENSION)
            {
                return Err(EngineError::Io("not a regular journal file".into()));
            }
            crate::file_access::check_read(path).map_err(EngineError::Io)?;
            std::fs::read(path).map_err(|err| io_error(path, &err))
        };
        let bytes = match read() {
            Ok(bytes) => bytes,
            Err(_) if optional => return Ok((None, 0, None)),
            Err(err) => return Err(err),
        };
        let len = bytes.len() as u64;
        if expected.is_some_and(|expected| expected != len) {
            return Err(EngineError::Io("the journal length changed since refusal".into()));
        }
        let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| EngineError::Io("invalid journal name".into()))?.to_string();
        autosave::write_synced(&dir.join(&name), &bytes).map_err(|err| io_error(dir, &err))?;
        Ok((Some(name), len, Some(path.clone())))
    }
}
pub use retain::retain_kept;

#[cfg(test)]
#[path = "kept_pass_fixture_adapter.rs"]
mod fixture_adapter;
#[cfg(test)]
use fixture_adapter::{Retention, retain_fixture};
/// Retention's collision check: no folder under `root` but `own` (the one being published) names
/// `pass` in its `kept-pass`, `kept.json` or `recovered-pass`. A complete kept folder for `pass` is
/// always a collision: a duplicate is never published. With `resume` (the crash folder whose
/// recovery refused the pass), that folder naming the pass in its `recovered-pass`, and an
/// interrupted retention of the same identity, are the same pass and not a collision. A `resume`
/// folder must prove that identity: its `recovered-pass` names `pass`; a missing, unreadable or
/// different one fails the check whatever else the root holds. A root that cannot be read fails
/// the check.
fn check_collision(root: &Path, own: &Path, pass: PassId, resume: Option<&Path>) -> Result<()> {
    let own = std::fs::canonicalize(own).ok();
    if let Some(d) = resume
        && recovered_pass(d) != Readout::Found(pass)
    {
        return Err(EngineError::Io(format!("{}: its {RECOVERED_PASS} does not name this recording's identity ({pass})", d.display())));
    }
    let resume = resume.map(|d| std::fs::canonicalize(d).map_err(|err| io_error(d, &err))).transpose()?;
    let entries = std::fs::read_dir(root).map_err(|err| io_error(root, &err))?;
    for dir in entries.map(|d| d.map(|d| d.path()).map_err(|err| io_error(root, &err))) {
        let dir = dir?;
        let here = std::fs::canonicalize(&dir).ok();
        if here.is_some() && here == own {
            continue;
        }
        let m = Markers::read(&dir);
        if !m.names(pass) {
            continue;
        }
        let complete = m.kept_pass == Readout::Found(pass) && matches!(&m.manifest, Readout::Found(x) if x.pass == pass);
        let same_recovery = resume.is_some()
            && !complete
            && ((here.is_some() && here == resume && m.recovered == Readout::Found(pass) && m.kept_pass.is_missing() && m.manifest.is_missing())
                || (m.kept_pass == Readout::Found(pass) && m.recovered.is_missing()));
        if !same_recovery {
            let what = if complete { "a kept recording with this identity already exists" } else { "another folder names this recording's identity" };
            return Err(EngineError::Io(format!("{}: {what} ({pass})", dir.display())));
        }
    }
    Ok(())
}

/// What a crash folder's `recovered-pass` says: the identity a recovery refusing its pass minted.
pub fn recovered_pass(dir: &Path) -> Readout<PassId> {
    read_id(&dir.join(RECOVERED_PASS))
}

/// Write `pass` as the crash folder `dir`'s `recovered-pass`, synced, when it holds none; an
/// identity already there stays (the one a later recovery reuses).
pub fn write_recovered_pass(dir: &Path, pass: PassId) -> Result<()> {
    let path = dir.join(RECOVERED_PASS);
    match read_id(&path) {
        Readout::Found(_) => Ok(()),
        Readout::Damaged => Err(EngineError::Io(format!("{}: not a recording pass identity; left as it is", path.display()))),
        Readout::Missing => autosave::write_synced(&path, pass.to_string().as_bytes()).map_err(|err| io_error(&path, &err)),
    }
}

/// A file read for what it says.
#[derive(Debug, Clone, PartialEq)]
pub enum Readout<T> {
    /// There is no such file.
    Missing,
    /// There is one, and it says nothing this build can read (not a regular file, too long, malformed).
    Damaged,
    Found(T),
}

impl<T> Readout<T> {
    fn is_missing(&self) -> bool {
        matches!(self, Readout::Missing)
    }
}

/// The bytes of the regular file at `path`, at most `limit` of them.
fn read_bounded(path: &Path, limit: u64) -> Readout<Vec<u8>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Readout::Missing,
        Err(_) => return Readout::Damaged,
    };
    if !meta.is_file() || meta.len() > limit {
        return Readout::Damaged;
    }
    let mut bytes = Vec::new();
    match std::fs::File::open(path).and_then(|f| f.take(limit + 1).read_to_end(&mut bytes)) {
        Ok(_) if bytes.len() as u64 <= limit => Readout::Found(bytes),
        _ => Readout::Damaged,
    }
}

/// A marker file's identity: exactly the 32 digits.
fn read_id(path: &Path) -> Readout<PassId> {
    match read_bounded(path, MARKER_BYTES) {
        Readout::Found(bytes) => std::str::from_utf8(&bytes).ok().and_then(PassId::from_text).map_or(Readout::Damaged, Readout::Found),
        Readout::Missing => Readout::Missing,
        Readout::Damaged => Readout::Damaged,
    }
}

/// A manifest file.
fn read_manifest(path: &Path) -> Readout<Manifest> {
    match read_bounded(path, MANIFEST_BYTES) {
        Readout::Found(bytes) => serde_json::from_slice(&bytes).map_or(Readout::Damaged, Readout::Found),
        Readout::Missing => Readout::Missing,
        Readout::Damaged => Readout::Damaged,
    }
}

/// The three identity files a folder may hold.
struct Markers {
    kept_pass: Readout<PassId>,
    manifest: Readout<Manifest>,
    recovered: Readout<PassId>,
}

impl Markers {
    fn read(dir: &Path) -> Markers {
        Markers { kept_pass: read_id(&dir.join(KEPT_PASS)), manifest: read_manifest(&dir.join(KEPT_JSON)), recovered: recovered_pass(dir) }
    }

    fn names(&self, pass: PassId) -> bool {
        self.kept_pass == Readout::Found(pass)
            || matches!(&self.manifest, Readout::Found(m) if m.pass == pass)
            || self.recovered == Readout::Found(pass)
    }
}

/// Does `dir` hold a kept folder's marker or manifest, readable or not? Such a folder is never
/// recovered, cleaned up or discarded as an ordinary leftover autosave.
pub fn is_new_format(dir: &Path) -> bool {
    [KEPT_PASS, KEPT_JSON].iter().any(|f| std::fs::symlink_metadata(dir.join(f)).is_ok())
}

/// The kept folders of one pass identity.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptFolders {
    /// Complete folders: a `kept-pass` and a `kept.json` naming the same identity. More than one
    /// is damage: the pass is unavailable and every folder is left.
    pub complete: Vec<(PathBuf, Manifest)>,
    /// Interrupted retentions: a `kept-pass` without a valid `kept.json` naming it (or a manifest
    /// without its marker).
    pub interrupted: Vec<PathBuf>,
}

/// The kept folders under an autosave root, by pass identity ([`discover`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeptIndex {
    passes: BTreeMap<PassId, KeptFolders>,
    /// Folders whose marker cannot be read: kept folders of no known pass.
    pub damaged: Vec<PathBuf>,
}

impl KeptIndex {
    /// The folders naming `pass`.
    pub fn get(&self, pass: PassId) -> Option<&KeptFolders> {
        self.passes.get(&pass)
    }

    /// Every pass identity a folder names, in order.
    pub fn passes(&self) -> impl Iterator<Item = PassId> + '_ {
        self.passes.keys().copied()
    }
}

/// The kept folders directly under the autosave `root`: real directories (not links) whose
/// canonical parent is the canonical root. Takes no lock and deletes nothing; a root that cannot be
/// read has none.
pub fn discover(root: &Path) -> KeptIndex {
    let mut index = KeptIndex::default();
    let Ok(canonical_root) = std::fs::canonicalize(root) else { return index };
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten().map(|d| d.path()) {
        if !direct_child(&canonical_root, &dir) {
            continue;
        }
        let m = Markers::read(&dir);
        match (m.kept_pass, m.manifest) {
            (Readout::Found(p), Readout::Found(manifest)) if manifest.pass == p => index.passes.entry(p).or_default().complete.push((dir, manifest)),
            (Readout::Found(p), _) => index.passes.entry(p).or_default().interrupted.push(dir),
            (Readout::Missing, Readout::Found(manifest)) => index.passes.entry(manifest.pass).or_default().interrupted.push(dir),
            (Readout::Missing, Readout::Missing) => {}
            _ => index.damaged.push(dir),
        }
    }
    index
}

/// `dir` is a real directory (not a link) directly in the canonical root `root`.
fn direct_child(root: &Path, dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) && std::fs::canonicalize(dir).ok().is_some_and(|c| c.parent() == Some(root))
}

/// Open the snapshot of the kept folder `dir` as an unsaved version of the session it came from,
/// as recovery opens a leftover, and nothing more: no take file is probed or repaired, no journal
/// read or deleted, no pass placed, and no recording kept but not placed is placed on open, tagged
/// or not. The folder is left as it is: it is the retry material. Returns the media that could not
/// be loaded.
pub fn open_retained(e: &mut Engine, dir: &Path) -> Result<Vec<String>> {
    let origin = autosave::origin_of(dir);
    let (mut s, missing) = autosave::open_left(dir, origin.as_deref(), false)?;
    autosave::home_relative(&mut s, origin.as_deref());
    autosave::install(e, s, origin);
    Ok(missing)
}

fn io_error(path: &Path, err: &std::io::Error) -> EngineError {
    EngineError::Io(format!("{}: {err}", path.display()))
}

#[cfg(test)]
impl Engine {
    /// Identities [`Engine::new_pass_id`] returns, in order, before any random one.
    pub(crate) fn inject_pass_ids(&mut self, ids: impl IntoIterator<Item = PassId>) {
        self.pass_ids.extend(ids);
    }
}

#[cfg(test)]
#[path = "tests_kept_pass.rs"]
mod tests;

#[cfg(test)]
#[path = "tests_kept_ownership.rs"]
mod ownership_tests;
