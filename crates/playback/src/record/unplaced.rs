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
use super::press::BeforePress;
use std::path::{Path, PathBuf};
use transit_model::{Capture, KeptFor, TakePart, TrackId};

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
    /// Why it is kept, as a kind ([`Self::reason`] says it in words). None when no writer said.
    pub cause: Option<KeptFor>,
    /// What each file named here (in `kept`, or beside a take in `apart`) holds: its facts, and
    /// what of the recording is in it. Apart from why it is not placed.
    pub files: Vec<RecordedFile>,
    /// Refused while Stop finalized the take, not while recording.
    pub at_stop: bool,
    /// Takes that have audio in their own files, but not all of it (#846). Nothing to do with a
    /// refused start: [`super::Recorder::take_apart`] hands them out on their own.
    pub apart: Vec<Apart>,
}

/// A file a pass left, a take's own or a kept one, as its writer closed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedFile {
    pub path: PathBuf,
    pub track: TrackId,
    /// Its length, and how it is stored.
    pub frames: u64,
    pub channels: u16,
    pub rate: u32,
    /// Where its first frame lies from the frame the start was applied at, in its own frames
    /// (negative: before it). None when no start was placed on the input.
    pub from_latch: Option<i64>,
    /// What of the recording it holds. The writer knows what it did not write; what the input lost
    /// is known once the input is closed ([`super::Recorder::finish`] adds it).
    pub capture: Capture,
}

impl Unplaced {
    /// What two sets of files beside the takes of one pass came to.
    pub(super) fn join(mut self, other: Unplaced) -> Unplaced {
        if self.cause.is_none() {
            (self.reason, self.cause) = (other.reason, other.cause);
        }
        self.kept.extend(other.kept);
        self.lost.extend(other.lost);
        self.incomplete.extend(other.incomplete);
        self.files.extend(other.files);
        self.apart.extend(other.apart);
        self
    }
}

impl RecordedFile {
    fn of(file: &TakeWriter, head: Option<(u64, u64)>, capture: Capture) -> RecordedFile {
        RecordedFile {
            path: file.path.clone(),
            track: file.id,
            frames: file.frames,
            channels: u16::try_from(file.inputs.len()).unwrap_or(u16::MAX),
            rate: file.rate,
            from_latch: head.map(|(head, latch)| signed(head) - signed(latch)),
            capture: Capture { rate: file.rate, ..capture },
        }
    }
}

fn signed(frame: u64) -> i64 {
    i64::try_from(frame).unwrap_or(i64::MAX)
}

/// The takes' own files, as the writer closed them, those without a frame excepted. `beginning`:
/// how many frames of the recording are counted before them, and whether that is all; `from_latch`:
/// where they begin.
/// `unplaced`: what is said of the takes already; a take that failed on its own, with nothing kept
/// beside it, joins it, so what the disk cost a take that stays on the timeline is counted too.
pub(super) fn takes_left(
    takes: &[TakeWriter],
    beginning: (u64, bool),
    from_latch: Option<i64>,
    unplaced: &mut Option<Unplaced>,
) -> Vec<RecordedFile> {
    let mut left = Vec::new();
    for take in takes.iter().filter(|take| take.frames > 0) {
        let of = |part| unplaced.iter().flat_map(|unplaced| &unplaced.apart).find(move |apart| apart.track == take.id && apart.part == part);
        let (first, rest) = (of(Part::Beginning), of(Part::Rest));
        let (before, known) = first.map_or(beginning, |apart| (apart.frames, apart.known));
        let after = rest.map_or(take.missed, |apart| apart.frames);
        if first.is_none() && rest.is_none() && take.missed > 0 {
            let apart = Apart { track: take.id, part: Part::Rest, frames: take.missed, held: 0, file: None, rate: take.rate, known: true };
            unplaced.get_or_insert_with(|| Unplaced { at_stop: true, ..Unplaced::default() }).apart.push(apart);
        }
        let capture = Capture { known, beginning: before, end: after, ..Capture::default() };
        left.push(RecordedFile { from_latch, ..RecordedFile::of(take, None, capture) });
    }
    left
}

/// Which part of a take is not in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// What precedes the file's first frame.
    Beginning,
    /// What follows the file's last frame, until Stop.
    Rest,
    /// What the input delivered before the file's first frame, the take beginning at its start because
    /// where in that audio Record was pressed could not be told: how much of it belongs to the
    /// recording is not known.
    Before,
}

/// A take whose file holds audio, but not all of it: the disk failed while its start was not
/// decided, or while its beginning moved into it, or its press could not be located.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apart {
    pub track: TrackId,
    pub part: Part,
    /// Frames of the take that are not in its file.
    pub frames: u64,
    /// How many of them `file` holds. The others are lost.
    pub held: u64,
    /// The file beside the take that holds them; None when it holds none.
    pub file: Option<PathBuf>,
    /// Frames a second, of both files.
    pub rate: u32,
    /// `frames` is everything of the take that is not in its file. False: where the recording
    /// began is not known, so more of it may be missing.
    pub known: bool,
}

/// One take's kept file while the writer runs.
enum Slot {
    /// No frame captured for this take yet: no file.
    Waiting,
    Open(Box<TakeWriter>),
    /// The file could not be created.
    Failed(String),
    /// The take has everything itself: no file.
    Taken,
}

/// One kept file per take of the pass (the same order), and the frames a failing disk did not take.
struct Files {
    slots: Vec<Slot>,
    /// Frames each file should hold and does not: from its first failed write on.
    lost: Vec<u64>,
    /// The file beside a take.
    name: fn(&Path) -> PathBuf,
}

impl Files {
    fn new(takes: usize) -> Files {
        Files { slots: (0..takes).map(|_| Slot::Waiting).collect(), lost: vec![0; takes], name: transit_model::refused_start_file }
    }

    /// Files of audio from before the takes ([`transit_model::earlier_audio_file`]).
    fn earlier(takes: usize) -> Files {
        Files { name: transit_model::earlier_audio_file, ..Files::new(takes) }
    }

    /// The takes are placed, and these files hold what came before them: under the name that says so.
    /// A file that cannot be renamed keeps its name, and is said and listed by it.
    fn become_earlier(&mut self, takes: &[TakeWriter]) {
        self.name = transit_model::earlier_audio_file;
        for (slot, take) in self.slots.iter_mut().zip(takes) {
            let Slot::Open(file) = slot else { continue };
            let path = (self.name)(&take.path);
            match std::fs::rename(&file.path, &path) {
                Ok(()) => file.path = path,
                Err(error) => log::warn!("recording: {} could not be renamed: {error}", file.path.display()),
            }
        }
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
                let path = (self.name)(&take.path);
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

    /// Append `frames` frames of each kept file, from its frame `from`, to its take. A file that
    /// cannot be read fails its take. A take that failed takes nothing more, and costs the others
    /// nothing: its file keeps everything.
    fn copy(&self, takes: &mut [TakeWriter], from: u64, frames: u64) {
        for (slot, take) in self.slots.iter().zip(takes).filter(|(_, take)| take.error.is_none()) {
            match slot {
                Slot::Open(file) => match file.read_back(from, frames) {
                    Ok(data) => take.write_own(&data),
                    Err(error) => take.fail(error),
                },
                Slot::Waiting | Slot::Failed(_) | Slot::Taken => take.fail("no kept file to read the take's beginning from"),
            }
        }
    }

    /// Remove the file of each take that `keeps` does not name: that take holds all of its audio
    /// that belongs to the recording. True when a file stays.
    fn remove(&mut self, takes: &[TakeWriter], keeps: impl Fn(&TakeWriter) -> bool) -> bool {
        let mut stays = false;
        for (slot, take) in self.slots.iter_mut().zip(takes) {
            if keeps(take) {
                stays = true;
            } else {
                std::mem::replace(slot, Slot::Taken).remove();
            }
        }
        stays
    }
}

impl Slot {
    fn error(&self) -> Option<&str> {
        match self {
            Slot::Waiting | Slot::Taken => None,
            Slot::Open(file) => file.error.as_deref(),
            Slot::Failed(error) => Some(error),
        }
    }

    /// Remove the file, if there is one.
    fn remove(self) {
        let Slot::Open(file) = self else { return };
        let path = file.path.clone();
        drop(file);
        if let Err(error) = std::fs::remove_file(&path) {
            log::warn!("recording: {} could not be removed: {error}", path.display());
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
    /// True once every take that did not fail has every frame. The files are only read: until they
    /// are removed they hold everything, so a crash or a failure in between loses nothing.
    pub(super) fn move_into(&mut self, takes: &mut [TakeWriter], all: bool) -> bool {
        let end = if all { self.len } else { self.len.min(self.moved.saturating_add(PER_PASS)) };
        while self.moved < end {
            let frames = PIECE.min(end - self.moved);
            self.files.copy(takes, self.moved, frames);
            self.moved += frames;
        }
        self.moved >= self.len
    }

    /// The input frame up to which the takes have the audio.
    pub(super) fn moved_to(&self) -> u64 {
        self.head().saturating_add(self.moved)
    }

    /// The takes hold everything of these files that belongs to the recording.
    pub(super) fn remove(mut self, takes: &[TakeWriter]) {
        self.files.remove(takes, |_| false);
    }

    /// The takes, which begin at input frame `begins`, have everything, those that failed excepted:
    /// their files stay, and what follows joins them ([`Beside::write`]). None: every take is whole.
    /// `before_press`: how much of the files may be from before the press. `earlier`: where the press
    /// lies could not be told, so the files of the takes that did not fail stay too, cut to what
    /// precedes those takes (the second).
    pub(super) fn rest(mut self, takes: &[TakeWriter], begins: u64, before_press: BeforePress, earlier: bool) -> (Option<Beside>, Option<Beside>) {
        let head = self.head();
        let earlier = (earlier && begins > head).then(|| {
            let mut files = Files::earlier(takes.len());
            for ((slot, whole), take) in files.slots.iter_mut().zip(&mut self.files.slots).zip(takes) {
                *slot = if take.error.is_none() { std::mem::replace(whole, Slot::Taken) } else { Slot::Taken };
                if let Slot::Open(file) = slot {
                    file.cut(begins - head);
                }
            }
            files.become_earlier(takes);
            Beside { files, head, wants: head, begins, part: Part::Before, known: false, before_press, joins: false }
        });
        let stays = self.files.remove(takes, |take| take.error.is_some());
        let rest =
            stays.then_some(Beside { files: self.files, head, wants: begins, begins, part: Part::Rest, known: true, before_press, joins: true });
        (rest, earlier)
    }

    /// The takes begin at input frame `begins`, after everything in these files, and where Record was
    /// pressed could not be told: the files stay, and what else precedes the takes joins them
    /// ([`Beside::write_before`]).
    pub(super) fn before(mut self, takes: &[TakeWriter], begins: u64, before_press: BeforePress) -> Beside {
        self.files.become_earlier(takes);
        let head = self.head();
        Beside { files: self.files, head, wants: head, begins, part: Part::Before, known: false, before_press, joins: true }
    }

    /// The frames before the arm (`lead`), still in memory, for each take whose file here holds
    /// nothing because the disk refused it: a file of its own, tried once. The takes it is for have
    /// none here then.
    pub(super) fn lead_apart(&mut self, takes: &[TakeWriter], lead: &[f32], channels: usize) -> Option<Spill> {
        let empty = |slot: &Slot| match slot {
            Slot::Failed(_) => true,
            Slot::Open(file) => file.error.is_some() && file.frames == 0,
            Slot::Waiting | Slot::Taken => false,
        };
        if lead.len() < channels.max(1) || !self.files.slots.iter().any(empty) {
            return None;
        }
        let mut apart = Spill { files: Files::earlier(takes.len()), first: self.first, lead: 0, len: 0, moved: 0 };
        for (slot, failed) in apart.files.slots.iter_mut().zip(&mut self.files.slots) {
            if empty(failed) {
                std::mem::replace(failed, Slot::Taken).remove();
            } else {
                *slot = Slot::Taken;
            }
        }
        apart.write_lead(takes, lead, channels);
        Some(apart)
    }

    /// For `takes` takes placed at once, where Record was pressed could not be told: files that begin
    /// with the frames right before input frame `first` ([`Self::write_lead`]).
    pub(super) fn earlier(takes: usize, first: u64) -> Spill {
        Spill { files: Files::earlier(takes), first, lead: 0, len: 0, moved: 0 }
    }

    /// The frames at the files' head that the input delivered before the arm.
    pub(super) fn lead(&self) -> u64 {
        self.lead
    }

    /// The takes begin at input frame `begins`, in what the buffer held: of what the recording has
    /// from input frame `wants` on (`known`: that is where it begins), these files hold a `part` (the
    /// disk refused what follows it).
    pub(super) fn beginning(self, part: Part, (wants, begins): (u64, u64), known: bool, before_press: BeforePress) -> Beside {
        Beside { head: self.head(), files: self.files, wants, begins, part, known, before_press, joins: false }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn refuse_for_test(&mut self) {
        self.files.slots.iter_mut().for_each(|slot| *slot = Slot::Failed("the disk refused the file (test seam)".into()));
    }

    /// Tests: the disk fails the file of the take at `index`, which keeps what it holds.
    #[cfg(test)]
    pub(super) fn fail_file_for_test(&mut self, index: usize) {
        if let Some(Slot::Open(file)) = self.files.slots.get_mut(index) {
            file.fail("the disk is full (test seam)");
        }
    }
}

/// Files kept beside takes that have audio of their own: each holds, from input frame `head` on, a
/// part of its take that the take's file does not.
pub(super) struct Beside {
    files: Files,
    head: u64,
    /// The input frame the recording begins at, and the one the takes' files do.
    wants: u64,
    begins: u64,
    part: Part,
    /// `wants` is where the recording begins: known for a press that could be placed.
    known: bool,
    /// How many frames at the files' head may be from before the press.
    before_press: BeforePress,
    /// The files run on into what the input delivers next ([`Beside::write`], [`Beside::write_before`]).
    joins: bool,
}

impl Beside {
    /// What is captured from now on: it joins the files of takes that failed (nothing else can hold
    /// it), and no others.
    pub(super) fn write(&mut self, takes: &[TakeWriter], block: &[f32], channels: usize) {
        if self.part == Part::Rest {
            self.files.write(takes, block, channels);
        }
    }

    /// What the input delivered before the takes begin, after what the files hold.
    pub(super) fn write_before(&mut self, takes: &[TakeWriter], data: &[f32], channels: usize) {
        if self.part == Part::Before && self.joins {
            self.files.write(takes, data, channels);
        }
    }

    /// How many frames the recording has, or the input delivered, before the takes begin.
    pub(super) fn precede(&self) -> u64 {
        self.begins.saturating_sub(self.wants)
    }

    pub(super) fn error(&self) -> Option<String> {
        self.files.error()
    }

    pub(super) fn write_headers(&mut self) {
        self.files.write_headers();
    }

    /// The takes lack nothing these files hold.
    pub(super) fn remove(mut self, takes: &[TakeWriter]) {
        self.files.remove(takes, |_| false);
    }

    /// Does any of the files hold something its take lacks?
    pub(super) fn holds_any(&self) -> bool {
        self.files.slots.iter().any(|slot| matches!(slot, Slot::Open(file) if self.held(file.frames, self.wants, self.begins) > 0))
    }

    /// Of the input frames `from..to`, how many a file of `frames` frames holds.
    fn held(&self, frames: u64, from: u64, to: u64) -> u64 {
        to.min(self.head.saturating_add(frames)).saturating_sub(from.max(self.head))
    }

    /// Close the files, the input having ended at input frame `end`, and the start having been placed
    /// at `latch`: each take's part that is not in its file, counted. A take whose file got no frame
    /// at all has nothing on the timeline: its audio is kept, not placed.
    pub(super) fn finish(mut self, takes: &[TakeWriter], end: u64, latch: Option<u64>) -> Unplaced {
        let mut unplaced = Unplaced { at_stop: true, ..Unplaced::default() };
        let slots = std::mem::take(&mut self.files.slots);
        for (mut slot, take) in slots.into_iter().zip(takes) {
            if matches!(slot, Slot::Taken) {
                continue;
            }
            let (from, to) = match self.part {
                _ if take.frames == 0 => (self.wants, end),
                Part::Beginning | Part::Before => (self.wants, self.begins),
                Part::Rest => (self.begins.saturating_add(take.frames), end),
            };
            let (frames, held) = match &mut slot {
                Slot::Open(file) => {
                    file.write_header();
                    (to.saturating_sub(from), self.held(file.frames, from, to))
                }
                _ => (to.saturating_sub(from), 0),
            };
            let file = match &slot {
                Slot::Open(file) if held > 0 => Some(file.path.clone()),
                _ => None,
            };
            if let Some(error) = slot.error() {
                log::warn!("recording: {error}; the kept file holds what was written before it");
            }
            if let (Slot::Open(kept), Some(_)) = (&slot, &file) {
                let beginning = self.head.saturating_sub(from).min(frames);
                let part = match self.part {
                    // The take has nothing: the file is all there is of the recording.
                    _ if take.frames == 0 => None,
                    Part::Beginning => Some(TakePart::Beginning),
                    Part::Rest => Some(TakePart::End),
                    Part::Before => Some(TakePart::Before),
                };
                let (before_press, latency_unreported) = self.before_press.in_file(kept.frames);
                let capture = Capture {
                    known: self.known,
                    beginning,
                    end: frames - held - beginning,
                    before_press,
                    latency_unreported,
                    part,
                    ..Capture::default()
                };
                unplaced.files.push(RecordedFile::of(kept, latch.map(|latch| (self.head, latch)), capture));
            }
            log::warn!("recording: {}: {frames} frames are not in the take file, {held} of them are kept beside it", take.path.display());
            // Only the disk leaves a take without a frame, but for one that Stop ended before its start.
            let stopped = self.part == Part::Before && take.error.is_none() && slot.error().is_none();
            let (reason, cause) =
                if stopped { (super::start::STOPPED_WAITING, KeptFor::StoppedWaiting) } else { (super::start::TAKE_FAILED, KeptFor::DiskError) };
            match file {
                _ if frames == 0 => slot.remove(),
                Some(file) if take.frames == 0 => {
                    (unplaced.reason, unplaced.cause) = (reason.to_string(), Some(cause));
                    if frames > held {
                        unplaced.incomplete.push(file.clone());
                    }
                    unplaced.kept.push((take.id, file));
                }
                None if take.frames == 0 => {
                    (unplaced.reason, unplaced.cause) = (reason.to_string(), Some(cause));
                    unplaced.lost.push((take.id, slot.error().or(take.error.as_deref()).unwrap_or(super::start::TAKE_FAILED).to_string()));
                    slot.remove();
                }
                file => {
                    if file.is_none() {
                        slot.remove();
                    }
                    unplaced.apart.push(Apart { track: take.id, part: self.part, frames, held, file, rate: take.rate, known: self.known });
                }
            }
        }
        unplaced
    }
}

/// The refused start's files.
pub(super) struct Refused {
    reason: &'static str,
    at_stop: bool,
    files: Files,
    /// Frames of the recording before the files' first one that nothing holds; None: not known.
    beginning: Option<u64>,
    /// Frames the input delivered before the arm, at the files' head: a punch's press lies among
    /// them or after them, where is not known without a placed start.
    before_press: BeforePress,
}

impl Refused {
    pub(super) fn new(reason: &'static str, at_stop: bool, takes: usize) -> Self {
        Refused { reason, at_stop, files: Files::new(takes), beginning: None, before_press: BeforePress::default() }
    }

    /// `frames` of the recording lie before everything kept, and are gone; None: how many is not
    /// known.
    pub(super) fn missing_before(&mut self, frames: Option<u64>) {
        self.beginning = frames;
    }

    /// Up to how many frames at the files' head may be from before the press
    /// ([`super::press::Lead::before_press`]).
    pub(super) fn may_precede(&mut self, frames: BeforePress) {
        self.before_press = frames;
    }

    /// The files `spill` began are the kept files.
    pub(super) fn of_spill(reason: &'static str, at_stop: bool, spill: Spill) -> Self {
        Refused { reason, at_stop, before_press: BeforePress::default(), files: spill.files, beginning: None }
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
        let cause = Some(super::start::kept_for(self.reason));
        let mut unplaced = Unplaced { reason: self.reason.to_string(), cause, at_stop: self.at_stop, ..Unplaced::default() };
        for ((slot, end), take) in self.files.slots.into_iter().zip(self.files.lost).zip(takes) {
            match slot {
                Slot::Waiting | Slot::Taken => {}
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
                        // Complete needs both counts: what precedes the file, and what the disk refused.
                        let (before_press, latency_unreported) = self.before_press.in_file(file.frames);
                        let capture = Capture {
                            known: self.beginning.is_some(),
                            beginning: self.beginning.unwrap_or_default(),
                            end,
                            before_press,
                            latency_unreported,
                            ..Capture::default()
                        };
                        unplaced.files.push(RecordedFile::of(&file, None, capture));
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
