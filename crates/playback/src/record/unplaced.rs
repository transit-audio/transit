//! A refused recording start's captured audio, kept unplaced (the placement design's option (b),
//! the maintainer's ruling of 2026-12-15: "Preserve captured audio as an unplaced take when
//! recording-start placement is refused. Never invent a placement or unnecessarily discard
//! recoverable audio.").
//!
//! Until its start is placed, the audio a take captures waits only in the take writer's bounded
//! history (nothing reaches the take file before `set_start`). When the start is refused, the
//! writer stops the capture and writes that history, the block in hand and whatever the capture
//! still delivers before it stops into one file per take, named by
//! [`transit_model::refused_start_file`]: beside the take, never the take's own file, so nothing
//! that places a take (Stop, crash recovery through the recording plan) can place it. Take writer
//! thread only; nothing here runs on the audio thread.
use super::TakeWriter;
use std::path::PathBuf;
use transit_model::TrackId;

/// What became of the audio captured for a recording start that was refused (not placed).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Unplaced {
    /// Why the start was refused: the refusal reason's own text.
    pub reason: String,
    /// Each take whose captured audio is kept, unplaced, and the file that holds it. A take that
    /// captured no frames has no file and is not listed.
    pub kept: Vec<(TrackId, PathBuf)>,
    /// Each take none of whose captured audio could be kept, and why (the disk failed).
    pub lost: Vec<(TrackId, String)>,
    /// Each kept file (in `kept`) whose last part could not be written (the disk failed after it
    /// began): it holds what was written before the failure. Said once, as kept but incomplete.
    pub incomplete: Vec<PathBuf>,
    /// Refused while Stop finalized the take, not while recording.
    pub at_stop: bool,
}

/// One take's kept file while the writer runs.
enum Slot {
    /// No frame captured for this take yet: no file.
    Waiting,
    Open(Box<TakeWriter>),
    /// The file could not be created.
    Failed(String),
}

/// The refused start's files, one slot per take of the pass (the same order).
pub(super) struct Refused {
    reason: &'static str,
    at_stop: bool,
    slots: Vec<Slot>,
}

impl Refused {
    pub(super) fn new(reason: &'static str, at_stop: bool, takes: usize) -> Self {
        Refused { reason, at_stop, slots: (0..takes).map(|_| Slot::Waiting).collect() }
    }

    /// Append `block` (interleaved, `channels` wide, whole frames) to each take's kept file,
    /// creating the file with its first frame.
    pub(super) fn write(&mut self, takes: &[TakeWriter], block: &[f32], channels: usize) {
        if block.len() < channels.max(1) {
            return;
        }
        for (slot, take) in self.slots.iter_mut().zip(takes) {
            if matches!(slot, Slot::Waiting) {
                let path = transit_model::refused_start_file(&take.path);
                *slot = match TakeWriter::create_origin(take.id, take.inputs.clone(), path, take.rate, None) {
                    Ok(file) => Slot::Open(Box::new(file)),
                    Err(error) => Slot::Failed(error),
                };
            }
            if let Slot::Open(file) = slot {
                file.write(block, channels);
            }
        }
    }

    /// Close every kept file: its header covers what it holds; a file that holds no frame is
    /// removed (nothing was kept in it).
    pub(super) fn finish(self, takes: &[TakeWriter]) -> Unplaced {
        let mut unplaced = Unplaced { reason: self.reason.to_string(), at_stop: self.at_stop, ..Unplaced::default() };
        for (slot, take) in self.slots.into_iter().zip(takes) {
            match slot {
                Slot::Waiting => {}
                Slot::Failed(error) => unplaced.lost.push((take.id, error)),
                Slot::Open(mut file) => {
                    file.write_header();
                    if file.frames == 0 {
                        let _ = std::fs::remove_file(&file.path);
                        if let Some(error) = file.error {
                            unplaced.lost.push((take.id, error));
                        }
                    } else {
                        // One file, one statement: kept, and incomplete when a later write failed
                        // (the failure, with its path, goes to the log only).
                        if let Some(error) = &file.error {
                            log::warn!("recording: {error}; the kept file holds what was written before it");
                            unplaced.incomplete.push(file.path.clone());
                        }
                        unplaced.kept.push((take.id, file.path.clone()));
                    }
                }
            }
        }
        log::warn!(
            "recording: start refused ({}); captured audio kept unplaced in {} file(s), {} not written",
            unplaced.reason,
            unplaced.kept.len(),
            unplaced.lost.len()
        );
        unplaced
    }
}

/// Tests: the refused start's kept file of a mono take at `take` on `track` (the take's own file is
/// created and removed, as the writer leaves an empty one) receives `before` frames, then the disk
/// fails: every later write of that file fails through the take writer's own error path (a file
/// double in place of the open file), so the result is what the writer itself returns for a kept
/// file whose last part could not be written. The kept file stays on disk for the caller.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
#[allow(clippy::expect_used)] // A test fixture: a broken precondition fails the test that called it.
pub fn partially_kept_for_test(take: &std::path::Path, track: TrackId, reason: &'static str, before: usize) -> Unplaced {
    /// A disk that takes no more bytes.
    struct Full;
    impl std::io::Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(std::io::ErrorKind::StorageFull, "there is not enough space on the disk"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl std::io::Seek for Full {
        fn seek(&mut self, _: std::io::SeekFrom) -> std::io::Result<u64> {
            Ok(0)
        }
    }
    let _ = std::fs::remove_file(take);
    let _ = std::fs::remove_file(transit_model::refused_start_file(take));
    let takes = vec![TakeWriter::create_origin(track, vec![0], take.to_path_buf(), 48_000, None).expect("the take file")];
    let mut refused = Refused::new(reason, true, 1);
    refused.write(&takes, &vec![0.25; before], 1);
    if let Some(Slot::Open(file)) = refused.slots.first_mut() {
        // Header rewrites go to the real file first, so it covers what reached it.
        file.write_header();
        file.file = Box::new(Full);
    }
    refused.write(&takes, &[0.5; 64], 1);
    let unplaced = refused.finish(&takes);
    drop(takes);
    let _ = std::fs::remove_file(take);
    unplaced
}
