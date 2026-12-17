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
    /// Each take whose captured audio could not be written in full, and why (the disk failed). A
    /// take whose file was begun is also in `kept`: its file holds what was written before the
    /// failure.
    pub lost: Vec<(TrackId, String)>,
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
                    } else {
                        unplaced.kept.push((take.id, file.path.clone()));
                    }
                    if let Some(error) = file.error {
                        unplaced.lost.push((take.id, error));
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
