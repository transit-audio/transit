//! The non-destructive checks of a kept pass (ADR 0039 amendment, A.4): where a pass stands in
//! the open document ([`standing`], in memory), whether its audio can be read ([`availability`],
//! from the disk) and whether its kept folder holds what its manifest says ([`validate`]). Every
//! check reads; none deletes, repairs, writes or reads a file outside the kept folder, beyond the
//! audio files the document's own sources play.

use super::{KEPT_JSON, KEPT_PASS, KeptIndex, Manifest, Outcome, Readout, direct_child, read_bounded, read_id, read_manifest};
use crate::io::Recording;
use crate::midi_journal::Journal;
use crate::midi_take::RecEvent;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use transit_model::{PassId, Session, UnplacedTake};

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
    let complete_journal = manifest.journal.is_none() || manifest.journal_complete;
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
    availability(s, &manifest)?;
    Ok(Validated { folder, manifest, plan, journal, events })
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
    if journal.records.iter().any(|r| !h.tracks.contains(&r.track)) {
        return damage("a journal record is on a track its header does not name");
    }
    let raw: BTreeSet<_> = journal.records.iter().map(|r| r.track).collect();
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
