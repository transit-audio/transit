//! A refused recording start's captured audio, kept unplaced (the placement design's option (b),
//! the maintainer's ruling of 2026-12-15: "Preserve captured audio as an unplaced take when
//! recording-start placement is refused. Never invent a placement or unnecessarily discard
//! recoverable audio.").
//!
//! Until its start is placed, the audio a take captures waits in the take writer's bounded history,
//! and what that history lets go of in a [`Spill`] on disk (nothing reaches the take file before
//! the start is placed). When the start is refused, the writer appends that history, the block in
//! hand and whatever the capture delivers after it to one file per take, named by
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
    /// What each kept file (in `kept`) holds of the recording, from its first captured frame to
    /// Stop: complete, or how much is missing. Apart from why it is not placed.
    pub captures: Vec<(PathBuf, transit_model::Capture)>,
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

/// One kept file per take of the pass (the same order), and the frames a failing disk did not take.
struct Files {
    slots: Vec<Slot>,
    /// Frames each file should hold and does not: from its first failed write on.
    lost: Vec<u64>,
}

impl Files {
    fn new(takes: usize) -> Files {
        Files { slots: (0..takes).map(|_| Slot::Waiting).collect(), lost: vec![0; takes] }
    }

    /// Append `block` (interleaved, `channels` wide, whole frames) to each take's kept file,
    /// creating the file with its first frame. After a failure a file takes nothing more: it stays
    /// as it is, its header covering what it holds.
    fn write(&mut self, takes: &[TakeWriter], block: &[f32], channels: usize) {
        if block.len() < channels.max(1) {
            return;
        }
        let frames = (block.len() / channels.max(1)) as u64;
        for ((slot, lost), take) in self.slots.iter_mut().zip(&mut self.lost).zip(takes) {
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
            if slot.error().is_some() {
                *lost += frames;
            }
        }
    }

    /// The first failure of a file.
    fn error(&self) -> Option<String> {
        self.slots.iter().find_map(Slot::error).map(str::to_string)
    }

    /// Each header covers what its file holds (a crash then leaves readable files).
    fn write_headers(&mut self) {
        for slot in &mut self.slots {
            if let Slot::Open(file) = slot {
                file.write_header();
            }
        }
    }

    /// Append `frames` frames of each kept file, from its frame `from`, to its take. Err: the first
    /// file that could not be read or take that could not be written; that take is failed.
    fn copy(&self, takes: &mut [TakeWriter], from: u64, frames: u64) -> Result<(), String> {
        for (slot, take) in self.slots.iter().zip(takes) {
            let Slot::Open(file) = slot else { return Err("no kept file to read the take's beginning from".into()) };
            match file.read_back(from, frames) {
                Ok(data) => take.write_own(&data),
                Err(error) => take.fail(error),
            }
            if let Some(error) = &take.error {
                return Err(error.clone());
            }
        }
        Ok(())
    }

    /// Remove every file: the takes hold all of theirs that belongs to the recording.
    fn remove(self) {
        for slot in self.slots {
            if let Slot::Open(file) = slot {
                let path = file.path.clone();
                drop(file);
                if let Err(error) = std::fs::remove_file(&path) {
                    log::warn!("recording: {} could not be removed: {error}", path.display());
                }
            }
        }
    }
}

impl Slot {
    fn error(&self) -> Option<&str> {
        match self {
            Slot::Waiting => None,
            Slot::Open(file) => file.error.as_deref(),
            Slot::Failed(error) => Some(error),
        }
    }
}

/// The input the writer's bounded pre-start buffer let go of while the start was not decided
/// (#846), in the takes' kept files: one unbroken run of input frames from `first`, and before them
/// in the same files, for a punch, the `lead` frames its input delivered before the arm. Timing
/// uncertainty never discards captured audio, so what no longer fits in memory waits on disk until
/// the start is placed (it then moves into the takes, [`Spill::move_into`]) or refused (the files
/// are then the takes' kept files, [`Refused::of_spill`]).
pub(super) struct Spill {
    files: Files,
    first: u64,
    lead: u64,
    /// The frames every file holds, the lead included.
    len: u64,
    /// How many of them the takes have, once the start is placed.
    moved: u64,
}

/// Frames [`Spill::move_into`] reads at once.
const PIECE: u64 = 1 << 16;
/// Frames it moves at most per pass of the writer's loop: the capture's queue is drained between.
const PER_PASS: u64 = 4 * PIECE;

impl Spill {
    /// For `takes` takes, beginning at input frame `first`.
    pub(super) fn new(takes: usize, first: u64) -> Spill {
        Spill { files: Files::new(takes), first, lead: 0, len: 0, moved: 0 }
    }

    /// Before anything else: the frames right before `first` ([`super::press::Lead::before_arm`]). A
    /// start placed late never takes them from here (the press lead writes its own); one that is
    /// not placed leaves them at the head of the kept files.
    pub(super) fn write_lead(&mut self, takes: &[TakeWriter], lead: &[f32], channels: usize) {
        self.lead = (lead.len() / channels.max(1)) as u64;
        self.write(takes, lead, channels);
    }

    /// The input frame at the files' head.
    pub(super) fn head(&self) -> u64 {
        self.first.saturating_sub(self.lead)
    }

    /// Append `block`; false when a file did not take it (nothing later is appended either).
    pub(super) fn write(&mut self, takes: &[TakeWriter], block: &[f32], channels: usize) -> bool {
        self.files.write(takes, block, channels);
        let whole = self.files.error().is_none();
        if whole {
            self.len += (block.len() / channels.max(1)) as u64;
        }
        whole
    }

    /// The first input frame the buffer let go of: where the run starts can be placed on begins.
    pub(super) fn first(&self) -> u64 {
        self.first
    }

    /// The input frame after the last one every file holds.
    pub(super) fn end(&self) -> u64 {
        self.head().saturating_add(self.len)
    }

    /// The disk refused a part: what the files hold ends before what the writer's buffer holds.
    pub(super) fn error(&self) -> Option<String> {
        self.files.error()
    }

    pub(super) fn write_headers(&mut self) {
        self.files.write_headers();
    }

    /// The take begins at input frame `start`, held here: what [`Self::move_into`] moves first.
    pub(super) fn begin_at(&mut self, start: u64) {
        self.moved = start.saturating_sub(self.head());
    }

    /// Move the next frames into the takes, in order: at most [`PER_PASS`], or all of them (`all`).
    /// Ok(true): the takes have every frame. The files are only read: until they are removed they
    /// hold everything, so a crash or a failure in between loses nothing.
    pub(super) fn move_into(&mut self, takes: &mut [TakeWriter], all: bool) -> Result<bool, String> {
        let end = if all { self.len } else { self.len.min(self.moved.saturating_add(PER_PASS)) };
        while self.moved < end {
            let frames = PIECE.min(end - self.moved);
            self.files.copy(takes, self.moved, frames)?;
            self.moved += frames;
        }
        Ok(self.moved >= self.len)
    }

    /// The input frame up to which the takes have the audio.
    pub(super) fn moved_to(&self) -> u64 {
        self.head().saturating_add(self.moved)
    }

    /// The takes hold everything of these files that belongs to the recording.
    pub(super) fn remove(self) {
        self.files.remove();
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn refuse_for_test(&mut self) {
        self.files.slots.iter_mut().for_each(|slot| *slot = Slot::Failed("the disk refused the file (test seam)".into()));
    }
}

/// The refused start's files.
pub(super) struct Refused {
    reason: &'static str,
    at_stop: bool,
    files: Files,
    /// Frames of the recording before the files' first one that nothing holds.
    beginning: u64,
}

impl Refused {
    pub(super) fn new(reason: &'static str, at_stop: bool, takes: usize) -> Self {
        Refused { reason, at_stop, files: Files::new(takes), beginning: 0 }
    }

    /// `frames` of the recording lie before everything kept, and are gone.
    pub(super) fn missing_before(&mut self, frames: u64) {
        self.beginning = frames;
    }

    /// The files `spill` began are the kept files.
    pub(super) fn of_spill(reason: &'static str, at_stop: bool, spill: Spill) -> Self {
        Refused { reason, at_stop, files: spill.files, beginning: 0 }
    }

    /// Append `block` to each take's kept file ([`Files::write`]).
    pub(super) fn write(&mut self, takes: &[TakeWriter], block: &[f32], channels: usize) {
        self.files.write(takes, block, channels);
    }

    /// The first failure of a kept file.
    pub(super) fn error(&self) -> Option<String> {
        self.files.error()
    }

    pub(super) fn write_headers(&mut self) {
        self.files.write_headers();
    }

    /// Close every kept file: its header covers what it holds; a file that holds no frame is
    /// removed (nothing was kept in it).
    pub(super) fn finish(self, takes: &[TakeWriter]) -> Unplaced {
        let mut unplaced = Unplaced { reason: self.reason.to_string(), at_stop: self.at_stop, ..Unplaced::default() };
        for ((slot, end), take) in self.files.slots.into_iter().zip(self.files.lost).zip(takes) {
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
                        let held = transit_model::Capture { rate: file.rate, beginning: self.beginning, end, ..transit_model::Capture::default() };
                        unplaced.captures.push((file.path.clone(), held));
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
    if let Some(Slot::Open(file)) = refused.files.slots.first_mut() {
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
