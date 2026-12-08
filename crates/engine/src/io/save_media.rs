//! A disk-backed source's file brought into the session folder by a save (#573): a long take
//! (ADR 0035) is played from its file, so a save that names it from another folder copies that
//! file in, byte for byte, before the session file is written.

use super::*;
use std::io::Read;

/// Bytes compared at a time: a take's file is never held in memory whole.
const CHUNK: usize = 1 << 20;

/// The file to copy a disk-backed source's audio from: `reads`, the file it reads, unless that
/// is gone and `named`, the file the session names for it, is there (#629). The copy is checked
/// against the source's audio either way ([`bring_into`]).
pub(super) fn copy_source(reads: &Path, named: &Path) -> PathBuf {
    let there = |p: &Path| crate::file_access::check_read(p).is_ok() && p.is_file();
    if !there(reads) && there(named) { named.to_path_buf() } else { reads.to_path_buf() }
}

/// Disk-backed sources a written session names from files other than the ones they read, each
/// with the source's name and that file (#629).
#[derive(Default)]
pub(super) struct Moved(Vec<(Arc<transit_model::disk::DiskSource>, String, PathBuf)>);

impl Moved {
    /// Every disk-backed source of `s`, a session just written to its folder, that reads a file
    /// other than the one `s` names for it, whatever the save did with that file (copied it now,
    /// copied it at an earlier save, or found it in the folder already). So a source whose move
    /// failed at one save is moved at the next (#629).
    pub(super) fn of(s: &Session) -> Moved {
        let dir = s.folder.clone().unwrap_or_default();
        let mut moved = Moved::default();
        for src in s.sources.iter().filter(|src| !src.path.is_empty()) {
            let Some(disk) = s.pool.get(src.id).and_then(|a| a.disk.as_ref()) else { continue };
            if moved.0.iter().any(|(d, ..)| Arc::ptr_eq(d, disk)) {
                continue;
            }
            // An absolute path replaces `dir` when joined.
            let file = dir.join(&src.path);
            let reads = disk.path();
            let same = reads == file || matches!((std::fs::canonicalize(&reads), std::fs::canonicalize(&file)), (Ok(a), Ok(b)) if a == b);
            if !same {
                moved.0.push((Arc::clone(disk), src.name.clone(), file));
            }
        }
        moved
    }
}

/// How a save moves a disk-backed source onto the file the saved session names: [`open_copy`],
/// or a fake in tests.
pub(super) type Follow<'a> = &'a dyn Fn(&Arc<transit_model::disk::DiskSource>, &Path) -> std::result::Result<(), String>;

/// Move `disk` onto `file` when `file` opens as the same audio ([`transit_model::disk::DiskSource::retarget_file`]).
pub(super) fn open_copy(disk: &Arc<transit_model::disk::DiskSource>, file: &Path) -> std::result::Result<(), String> {
    super::disk::probe(file).ok_or_else(|| "it cannot be read".to_string()).and_then(|(_, len)| disk.retarget_file(file, len))
}

/// After a save the session stays open on (Save, Save As, the first save of an untitled session),
/// once its session file is written: each disk-backed source reads the file the saved session
/// names for it from now on (#629), so playback, offline renders and later saves no longer need
/// the folder it came from, and that folder's files are let go (it can be deleted or ejected).
/// A file that cannot be opened as the same audio leaves its source reading the file it read:
/// the save still succeeds, and the returned note, one per such source, names the take and the
/// file it still reads. The next save tries again ([`Moved::of`]); meanwhile a save copies from
/// the file the session names when the one read is gone ([`copy_source`]).
pub(super) fn follow_copies(moved: &Moved, follow: Follow) -> Vec<String> {
    let mut notes = Vec::new();
    for (disk, name, file) in &moved.0 {
        if let Err(why) = follow(disk, file) {
            notes.push(format!(
                "The long take \"{name}\" still plays from {}: its copy in the saved session, {}, could not be opened ({why}). The next save tries again.",
                disk.path().display(),
                file.display()
            ));
        }
    }
    notes
}

/// The path, relative to the session folder `dir`, of `from` when it already lives there: in `dir`
/// itself or in its `Audio Files`. A file anywhere else (another session's folder, the unsaved
/// recordings folder, an autosave folder, or deeper under `dir`, which may be a home folder holding
/// all of those) is not the session's own.
pub(super) fn in_session_folder(dir: &Path, from: &Path) -> Option<String> {
    let own = std::fs::canonicalize(from).ok()?;
    let name = own.file_name()?.to_str()?;
    let parent = own.parent()?;
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let audio = std::fs::canonicalize(dir.join("Audio Files")).ok();
    if audio.as_deref() == Some(parent) {
        Some(format!("Audio Files/{name}"))
    } else if std::fs::canonicalize(dir).ok().as_deref() == Some(parent) {
        Some(name.to_string())
    } else {
        None
    }
}

/// The name in `audio_dir` of a complete copy of `from`, the file of a disk-backed source of
/// `frames` frames and `channels` channels, and whether it was written now.
///
/// `from` itself, when it is already in `audio_dir`, or a file there holding exactly its bytes is
/// used as it is. Otherwise the first free `<stem>.<ext>`, `<stem>_01.<ext>`, … is reserved
/// (`create_new`, so no file is ever replaced), the file is copied to a temporary name beside it,
/// synced, checked (every byte copied, and its header reads back as the same audio) and renamed
/// over the reservation. Any failure removes what this call wrote and names the file.
pub(super) fn bring_into(audio_dir: &Path, from: &Path, frames: u64, channels: usize) -> Result<(String, bool)> {
    bring(audio_dir, from, Some((frames, channels)))
}

/// [`bring_into`] for a file whose audio is not read at all: a recovered copy or a kept take that
/// recovery holds unread for a pass whose listing is not consistent (ADR 0039 amendment
/// 2026-12-08, O.4.3), or a recovered copy it could not decode.
/// Its bytes are copied and counted; its header is not read back.
pub(super) fn bring_bytes_into(audio_dir: &Path, from: &Path) -> Result<(String, bool)> {
    bring(audio_dir, from, None)
}

/// [`bring_into`], checking the copy's header against `shape` (frames, channels) when given.
fn bring(audio_dir: &Path, from: &Path, shape: Option<(u64, usize)>) -> Result<(String, bool)> {
    let fail = |why: &dyn std::fmt::Display| EngineError::Io(format!("{} could not be copied into {}: {why}", from.display(), audio_dir.display()));
    crate::file_access::check_read(from).map_err(|why| fail(&why))?;
    let len = std::fs::metadata(from).map_err(|err| fail(&err))?.len();
    if let (Ok(own), Ok(dir)) = (std::fs::canonicalize(from), std::fs::canonicalize(audio_dir))
        && own.parent() == Some(dir.as_path())
        && let Some(name) = own.file_name().and_then(|n| n.to_str())
    {
        return Ok((name.to_string(), false));
    }
    let stem = sanitize_name(from.file_stem().and_then(|x| x.to_str()).unwrap_or("Take"));
    let extension = from.extension().and_then(|x| x.to_str()).filter(|x| !x.is_empty()).unwrap_or("wav");
    for k in 0..10_000u32 {
        let name = if k == 0 { format!("{stem}.{extension}") } else { format!("{stem}_{k:02}.{extension}") };
        let path = audio_dir.join(&name);
        crate::file_access::check_write(&path).map_err(|why| fail(&why))?;
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(reserved) => {
                drop(reserved);
                let tmp = audio_dir.join(format!("{name}.copying"));
                let copied = crate::file_access::check_write(&tmp)
                    .map_err(|why| why.to_string())
                    .and_then(|()| copy_checked(from, &tmp, len, shape))
                    .and_then(|()| std::fs::rename(&tmp, &path).map_err(|err| err.to_string()));
                if let Err(why) = copied {
                    let _ = std::fs::remove_file(&tmp);
                    let _ = std::fs::remove_file(&path);
                    return Err(fail(&why));
                }
                return Ok((name, true));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if same_bytes(from, &path, len) {
                    return Ok((name, false));
                }
            }
            Err(err) => return Err(fail(&format!("{}: {err}", path.display()))),
        }
    }
    Err(fail(&"no free file name"))
}

/// Copy `from` (`len` bytes) to `to` and sync it; an error unless every byte arrived and, when
/// `shape` is given, the copy's header says it holds that many frames of that many channels, as the
/// source does.
fn copy_checked(from: &Path, to: &Path, len: u64, shape: Option<(u64, usize)>) -> std::result::Result<(), String> {
    let mut src = std::fs::File::open(from).map_err(|err| err.to_string())?;
    let mut dst = std::fs::File::create(to).map_err(|err| format!("{}: {err}", to.display()))?;
    // `io::copy` streams through a small buffer (or the system's own file copy).
    let copied = std::io::copy(&mut src, &mut dst).map_err(|err| format!("{}: {err}", to.display()))?;
    dst.sync_all().map_err(|err| format!("{}: {err}", to.display()))?;
    drop(dst);
    let on_disk = std::fs::metadata(to).map_err(|err| format!("{}: {err}", to.display()))?.len();
    if copied != len || on_disk != len {
        return Err(format!("{on_disk} of {len} bytes were copied"));
    }
    let Some((frames, channels)) = shape else { return Ok(()) };
    match super::disk::probe(to) {
        Some((info, _)) if info.frames == frames && usize::from(info.channels) == channels => Ok(()),
        Some((info, _)) => {
            Err(format!("the copy reads as {} frames of {} channels, the source has {frames} of {channels}", info.frames, info.channels))
        }
        None => Err("the copy's header cannot be read back".into()),
    }
}

/// True when the file at `other` holds exactly the `len` bytes of `from`, compared a chunk at a time.
fn same_bytes(from: &Path, other: &Path, len: u64) -> bool {
    if crate::file_access::check_read(other).is_err() || !std::fs::metadata(other).is_ok_and(|m| m.is_file() && m.len() == len) {
        return false;
    }
    let (Ok(mut a), Ok(mut b)) = (std::fs::File::open(from), std::fs::File::open(other)) else { return false };
    let (mut x, mut y) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
    loop {
        let n = match fill(&mut a, &mut x) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if !fill(&mut b, &mut y).is_ok_and(|m| m == n) || x[..n] != y[..n] {
            return false;
        }
        if n < CHUNK {
            return true;
        }
    }
}

/// Read into `buf` until it is full or the file ends; how many bytes were read.
fn fill(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(n)
}

#[cfg(test)]
#[path = "save_media_tests.rs"]
mod tests;
