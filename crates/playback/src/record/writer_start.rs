//! The take writer's start gate: what it does with the input until the recording start is placed,
//! and what becomes of that input then. Take writer thread only; nothing here runs on the audio
//! thread.
//!
//! Until the start is decided, captured audio belongs to the recording (#846). The newest of it
//! waits in the bounded pre-start buffer; what that buffer lets go of goes to a file per take
//! ([`Spill`]), limited only by the disk. A start placed late moves those files into the takes, a
//! piece per pass of the writer's loop. A start that is refused, that fails, or that Stop ends while
//! it waits makes them the takes' kept files. None of these ends the recording: that a recording is
//! under way is this pass's fact, and whether the transport started, and on what basis, is the
//! start ticket's. The capture goes on into the kept files until Stop.
use super::start::{History, Reach, Status};
use super::unplaced::{Beside, Refused, Spill, Unplaced};
use super::{Shared, TakeWriter, press, start};
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

/// Passes of the writer's loop (10 ms each) Stop waits for the input clock's worker to decide an
/// applied start: twice the second the worker itself may take ([`start::mapping::WAIT_NS`]). A
/// worker that does not run counts nothing, so the writer counts.
const STOP_PASSES: u32 = 200;

/// How the host learns that a start cannot be placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Told {
    /// While recording, from the writer ([`super::Trouble::Clock`]).
    Now,
    /// While recording, from the start ticket's own stage.
    Stage,
    /// At Stop, from the pass's report.
    AtStop,
}

pub(super) struct WriterStart {
    pub(super) reader: start::Reader,
    history: History,
    pub(super) input_start: start::mapping::InputStart,
    placed: bool,
    next: Option<u64>,
    /// The start was refused: the captured audio goes to the takes' kept files from then on.
    refused: Option<Refused>,
    /// What the pre-start buffer let go of; once the start is placed late (`moving`), what is still
    /// to be moved into the takes.
    spill: Option<Spill>,
    moving: bool,
    /// The input frame the takes' files begin at, once a late start moves into them.
    begins: u64,
    /// The input frame the start was placed at. None while it is not, and when the captured audio
    /// cannot be placed on it.
    latch: Option<u64>,
    /// The press lead the takes begin with, in frames.
    lead_frames: u64,
    /// By how many frames the takes begin after the start, which lay before the first captured frame.
    moved_by: u64,
    /// How many frames of the recording precede the takes' first one, once the start is placed. None:
    /// not known.
    beginning: Option<u64>,
    /// Kept beside takes that have audio of their own: what of theirs is not in them.
    beside: Option<Beside>,
    /// Say nothing of `refused` when no file came of it.
    quiet_if_empty: bool,
    /// Passes Stop has waited for the start's placement.
    stop_passes: u32,
    /// The press lead of a punch in on the fly (ADR 0073 rule 3.13).
    lead: press::Lead,
    /// Tests: the disk takes nothing of what the buffer lets go of.
    #[cfg(any(test, feature = "test-hooks"))]
    refuse_spill: bool,
}

impl WriterStart {
    pub(super) fn new(reader: start::Reader, history: History, input_start: start::mapping::InputStart) -> Self {
        WriterStart {
            reader,
            history,
            input_start,
            placed: false,
            next: None,
            refused: None,
            spill: None,
            moving: false,
            begins: 0,
            latch: None,
            lead_frames: 0,
            moved_by: 0,
            beginning: None,
            beside: None,
            quiet_if_empty: false,
            stop_passes: 0,
            lead: press::Lead::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            refuse_spill: false,
        }
    }

    /// Tests: from now on the disk refuses what the pre-start buffer lets go of, so that audio is
    /// really gone.
    #[cfg(any(test, feature = "test-hooks"))]
    pub(super) fn refuse_spill_for_test(&mut self) {
        self.refuse_spill = true;
    }

    /// Tests: the disk fails the kept file of the take at `index`, which keeps what it holds.
    #[cfg(test)]
    pub(super) fn fail_kept_file_for_test(&mut self, index: usize) {
        if let Some(spill) = &mut self.spill {
            spill.fail_file_for_test(index);
        }
    }

    pub(super) fn finished(&self) -> Result<bool, &'static str> {
        if self.placed || self.refused.is_some() || matches!(self.reader.status(), Status::Cancelled | Status::Failed(_)) {
            return Ok(true);
        }
        // Mapping can fail after the last write. Propagate that failure before
        // finalizing; a terminal mapping state is not evidence of a saved take.
        self.input_start.frame()?;
        Ok(false)
    }

    /// Stop waits one more pass for the placement; true once it has waited long enough, and the
    /// caller keeps the take not placed. Stop joins this thread, so it must end whatever the clock
    /// worker does (#846).
    pub(super) fn waited_out(&mut self) -> bool {
        self.stop_passes += 1;
        self.stop_passes > STOP_PASSES
    }

    /// The first failure of a file that keeps undecided or unplaced audio.
    pub(super) fn error(&self) -> Option<String> {
        let refused = self.refused.as_ref().and_then(Refused::error);
        refused.or_else(|| self.beside.as_ref().and_then(Beside::error)).or_else(|| self.spill.as_ref().and_then(Spill::error))
    }

    /// The headers of the files that keep undecided or unplaced audio, rewritten as the takes' are.
    pub(super) fn write_headers(&mut self) {
        if let Some(refused) = &mut self.refused {
            refused.write_headers();
        }
        if let Some(beside) = &mut self.beside {
            beside.write_headers();
        }
        if let Some(spill) = &mut self.spill {
            spill.write_headers();
        }
    }

    /// The start cannot be placed (`reason`): keep what was captured, the frames the buffer let go
    /// of, the ones it holds and then `block`, in each take's kept file (see [`super::unplaced`]).
    /// The capture goes on, and what is played until Stop follows in the same files (#846). The take
    /// files themselves hold no frame (nothing reaches them before the start is placed) and are
    /// removed at the end as empty.
    pub(super) fn refuse(&mut self, shared: &Shared, takes: &[TakeWriter], block: &[f32], channels: usize, reason: &'static str, told: Told) {
        if told == Told::Now {
            *shared.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason.to_string());
        }
        // A start that ended by itself with nothing captured leaves nothing to report.
        self.quiet_if_empty = told == Told::Stage || reason == start::STOPPED_WAITING || reason == start::START_REFUSED;
        self.lead.secure(shared, &self.reader, channels);
        let mut refused = self.keep_held(takes, channels, reason, told == Told::AtStop);
        refused.write(takes, block, channels);
        self.refused = Some(refused);
    }

    /// The takes' kept files with everything captured so far: a punch's frames before the arm, what
    /// the buffer let go of, then what it holds.
    fn keep_held(&mut self, takes: &[TakeWriter], channels: usize, reason: &'static str, at_stop: bool) -> Refused {
        let mut refused = match self.spill.take() {
            Some(spill) => Refused::of_spill(reason, at_stop, spill),
            None => {
                let mut refused = Refused::new(reason, at_stop, takes.len());
                refused.write_lead(takes, &self.lead.before_arm(), channels);
                refused
            }
        };
        refused.missing_before(self.lead.missing());
        refused.write(takes, self.history.retained(), channels);
        refused
    }

    pub(super) fn write(&mut self, shared: &Shared, takes: &mut [TakeWriter], block: &[f32], channels: usize) -> Result<(), String> {
        self.history.set_block(shared.block_frames.load(Ordering::Relaxed));
        if !self.placed && self.refused.is_none() {
            self.lead.secure(shared, &self.reader, channels);
            match self.reader.status() {
                Status::Pending | Status::CountingIn | Status::Waiting => {}
                Status::Started(_) => match self.input_start.frame() {
                    Ok(Some(frame)) => self.place(shared, takes, frame, channels),
                    Ok(None) => {}
                    Err(reason) => {
                        self.refuse(shared, takes, block, channels, reason, Told::Now);
                        return Ok(());
                    }
                },
                // No audio take: nothing to keep, and nothing more to capture.
                Status::Failed(_) if takes.is_empty() => {
                    shared.stop_capture();
                    return Ok(());
                }
                Status::Failed(failure) => {
                    self.refuse(shared, takes, block, channels, failure.reason(), Told::Stage);
                    return Ok(());
                }
                // Tests: the process died, so nothing decided anything about this start.
                #[cfg(feature = "test-hooks")]
                Status::Cancelled if shared.killed.load(Ordering::Acquire) => return Ok(()),
                // Stop, or a device gone, before the start was applied: Record was accepted, so what
                // was captured is kept, during a count-in too, unless the musician cancelled that.
                // The ticket says so, never what this thread last saw of it: a starved writer may
                // have seen nothing.
                Status::Cancelled if !self.discards(takes) => {
                    self.refuse(shared, takes, block, channels, self.cancelled(), Told::AtStop);
                    return Ok(());
                }
                // The musician cancelled the count-in: there is no take.
                Status::Cancelled => {
                    shared.stop_capture();
                    if let Some(spill) = self.spill.take() {
                        spill.remove(takes);
                    }
                    return Ok(());
                }
            }
        }
        if let Some(refused) = &mut self.refused {
            // What is played after it, until Stop, joins the kept files.
            refused.write(takes, block, channels);
            return Ok(());
        }
        if self.moving {
            return self.write_moving(shared, takes, block, channels);
        }
        let first = *self.next.get_or_insert_with(|| shared.first_frame.load(Ordering::Acquire));
        if first == u64::MAX {
            if block.is_empty() {
                self.next = None;
                return Ok(());
            }
            return Err("recording input arrived without a device position".into());
        }
        if !self.placed {
            self.keep_evicted(shared, takes, first, block, channels);
        }
        let moved = self.history.moved();
        match self.history.push(first, block, |data| takes.iter_mut().for_each(|take| take.write(data, channels))) {
            // The start lies before the audio by more than the writer may move it (#846): it cannot
            // be placed on it, so the takes keep every captured frame, not placed, with the reason.
            // Captured audio is never discarded because its placement failed.
            Err(start::OUTSIDE_HISTORY) => {
                let oldest = self.history.oldest().unwrap_or(first);
                self.latch = None;
                let missing = self.history.let_go();
                self.beginning = self.lead.missing_from_unplaced(oldest, missing);
                self.history.keep_unplaced(block, |data| takes.iter_mut().for_each(|take| take.write(data, channels)));
                not_placed(shared, takes, missing, self.beside.is_some());
            }
            other => other?,
        }
        if let Some(beside) = &mut self.beside {
            beside.write(takes, block, channels);
        }
        if self.history.moved() && !moved {
            self.moved(self.history.moved_by());
        }
        if self.history.moved() {
            self.reader.mark_approximate();
        }
        let next = first.checked_add((block.len() / channels.max(1)) as u64).ok_or("recording input position exhausted")?;
        self.next = Some(next);
        note_origin(shared, takes, next);
        Ok(())
    }

    /// The start is not decided: what the pre-start buffer lets go of to hold `block` (at input
    /// frame `first`) goes to disk. During a count-in too: one that ends in a failure keeps what was
    /// played since the press. One that ends in a recording, or that the musician cancels, removes it.
    fn keep_evicted(&mut self, shared: &Shared, takes: &[TakeWriter], first: u64, block: &[f32], channels: usize) {
        let evicted = self.history.evicting(block);
        if evicted.is_empty() {
            return;
        }
        let from = self.history.oldest().unwrap_or(first);
        let opened = self.spill.is_none();
        let spill = self.spill.get_or_insert_with(|| Spill::new(takes.len(), from));
        #[cfg(any(test, feature = "test-hooks"))]
        if self.refuse_spill {
            spill.refuse_for_test();
        }
        // A punch's frames before the arm go first, while they still join what follows.
        if opened && from == shared.first_frame.load(Ordering::Acquire) {
            spill.write_lead(takes, &self.lead.before_arm(), channels);
        }
        spill.write(takes, &evicted, channels);
    }

    /// The start is placed at input frame `latch`: decide where the take begins (the press of a
    /// punch, else the latch) and take its audio from where it is, the kept files or the buffer.
    fn place(&mut self, shared: &Shared, takes: &mut [TakeWriter], latch: u64, channels: usize) {
        // The kept files run on into the buffer only while the disk took everything.
        let kept = self.spill.as_ref().filter(|spill| spill.error().is_none()).map(Spill::first);
        let oldest = kept.or_else(|| self.history.oldest());
        let begun = self.lead.begin(shared, &self.reader, &self.input_start, latch, oldest, &self.history, channels, takes);
        let press::Decision::Start(start) = begun else { return };
        self.placed = true;
        (self.latch, self.beginning) = (Some(latch), self.lead.missing_from_take());
        (self.lead_frames, self.moved_by) = (lead_frames(shared), 0);
        let Some(spill) = self.spill.take() else {
            self.history.set_start(start);
            return;
        };
        match kept {
            Some(first) if self.history.oldest().is_some_and(|oldest| start < oldest) => {
                self.begin_late(shared, takes, spill, (start, latch), first, channels);
            }
            // Decided in time: everything in the files lies before the start.
            Some(_) => {
                spill.remove(takes);
                self.history.set_start(start);
            }
            // A part the disk refused lies between the files and the buffer: the takes begin in the
            // buffer, and what the files hold of the recording stays in them, said take by take.
            None => {
                self.history.set_start(start);
                let first = self.history.oldest().unwrap_or(start);
                let lead = lead_frames(shared);
                // A recording begins at its press; without one, at its latch, or at the first frame
                // captured when it cannot be placed.
                let outside = lead == 0 && start < first;
                let press = match self.input_start.press() {
                    Some(start::mapping::PressFrame::Clock(press)) => Some(press),
                    Some(start::mapping::PressFrame::Fallback(press)) if press.generation == shared.history.generation() => Some(press.frame),
                    Some(start::mapping::PressFrame::Fallback(_)) | None => None,
                };
                let wants = press.unwrap_or(if outside { spill.head() } else { latch }).min(latch);
                let begins = if lead > 0 { latch.saturating_sub(lead) } else { start.max(first) };
                let beside = spill.beginning(wants, begins, self.lead.missing_from_take().is_some());
                // A take not placed says itself what is missing, when no file holds any of it.
                if wants < begins && (!outside || beside.holds_any()) {
                    self.beside = Some(beside);
                } else {
                    beside.remove(takes);
                }
            }
        }
    }

    /// The take begins at `start`, before what the buffer still holds: its beginning is in `spill`
    /// (from input frame `first`), and the buffer's frames join it there, so one unbroken run moves
    /// into the takes ([`Self::write_moving`]).
    fn begin_late(&mut self, shared: &Shared, takes: &mut [TakeWriter], mut spill: Spill, (start, latch): (u64, u64), first: u64, channels: usize) {
        let from = match self.history.reach(start, first, first) {
            Reach::Held => start,
            Reach::Moved => {
                log::warn!(
                    "recording start at input frame {start} is {} frames before the first retained frame {first}; the take starts there and is approximate",
                    first - start
                );
                self.reader.mark_approximate();
                self.moved(first - start);
                first
            }
            Reach::Outside => {
                log::warn!("recording start at input frame {start} is {} frames before the first retained frame {first}", first - start);
                self.latch = None;
                self.beginning = self.lead.missing_from_unplaced(first, 0);
                not_placed(shared, takes, 0, false);
                first
            }
        };
        log::info!("recording: the start was placed late; the beginning moves from the kept files into the takes");
        spill.begin_at(from);
        let lead = lead_frames(shared);
        self.begins = if lead > 0 { latch.saturating_sub(lead) } else { from };
        self.moving = true;
        let held = self.history.retained().to_vec();
        if spill.write(takes, &held, channels) {
            self.spill = Some(spill);
        } else {
            self.move_all(shared, takes, spill, &held, channels);
        }
    }

    /// The start is placed and the takes' beginning is moving out of the kept files: `block` joins
    /// them, and the next frames move.
    fn write_moving(&mut self, shared: &Shared, takes: &mut [TakeWriter], block: &[f32], channels: usize) -> Result<(), String> {
        let next = self.next.ok_or("recording input position is unknown")?;
        let next = next.checked_add((block.len() / channels.max(1)) as u64).ok_or("recording input position exhausted")?;
        self.next = Some(next);
        self.append_and_move(shared, takes, block, channels);
        if self.spill.is_none() {
            // The takes hold everything up to `next`, those that failed excepted.
            self.history.resume_at(next);
            self.moving = false;
        }
        Ok(())
    }

    /// Append `data` to the run being moved, and move the next frames. The file of a take that
    /// cannot be written, or not read back, holds everything and stays; the others go on.
    fn append_and_move(&mut self, shared: &Shared, takes: &mut [TakeWriter], data: &[f32], channels: usize) {
        let Some(mut spill) = self.spill.take() else {
            takes.iter_mut().for_each(|take| take.write(data, channels));
            if let Some(beside) = &mut self.beside {
                beside.write(takes, data, channels);
            }
            return;
        };
        if !spill.write(takes, data, channels) {
            return self.move_all(shared, takes, spill, data, channels);
        }
        let moved = spill.move_into(takes, false);
        note_origin(shared, takes, spill.moved_to());
        if moved {
            self.beside = spill.rest(takes, self.begins);
        } else {
            self.spill = Some(spill);
        }
    }

    /// A file did not take `data` into the run being moved: everything before it moves now, and it
    /// follows into the takes directly (the files that did take it have it already).
    fn move_all(&mut self, shared: &Shared, takes: &mut [TakeWriter], mut spill: Spill, data: &[f32], channels: usize) {
        spill.move_into(takes, true);
        note_origin(shared, takes, spill.moved_to());
        takes.iter_mut().for_each(|take| take.write(data, channels));
        self.beside = spill.rest(takes, self.begins);
    }

    /// Why the audio of a start that ended as cancelled is kept.
    fn cancelled(&self) -> &'static str {
        if self.reader.start_refused() { start::START_REFUSED } else { start::STOPPED_WAITING }
    }

    /// Is what was captured for this start discarded? Only when the musician cancelled its count-in,
    /// and nothing had failed before that: a file the disk refused is a failure the ticket does not
    /// carry, and its audio is kept.
    fn discards(&self, takes: &[TakeWriter]) -> bool {
        self.reader.count_in_cancelled_by_user() && self.error().is_none() && takes.iter().all(|take| take.error.is_none())
    }

    /// The takes begin `frames` after the start, at the first captured frame: that much of their
    /// beginning is missing.
    fn moved(&mut self, frames: u64) {
        self.moved_by = frames;
        self.beginning = self.beginning.map(|missing| missing + frames);
    }

    /// Where the takes' own files begin, from the frame the start was placed at (negative: before
    /// it). None when their audio was not placed on it.
    pub(super) fn from_latch(&self) -> Option<i64> {
        let frames = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        self.latch.map(|_| if self.lead_frames > 0 { -frames(self.lead_frames) } else { frames(self.moved_by) })
    }

    /// How many frames of the recording precede the first one of the takes' own files. None: not known.
    pub(super) fn beginning(&self) -> Option<u64> {
        self.beginning
    }

    /// The writer is done: finish moving a late take's beginning, and close the kept files. A start
    /// that ended since the last write, or is still undecided here (every take failed first), keeps
    /// what is on disk and in memory, unless the musician cancelled its count-in.
    pub(super) fn close(mut self, takes: &mut [TakeWriter]) -> Option<Unplaced> {
        let ended = match self.reader.status() {
            Status::Failed(failure) => Some(failure.reason()),
            Status::Cancelled if self.discards(takes) => None,
            Status::Cancelled => Some(self.cancelled()),
            Status::Pending | Status::CountingIn | Status::Waiting | Status::Started(_) => Some(start::TAKE_FAILED),
        };
        if self.moving {
            if let Some(mut spill) = self.spill.take() {
                spill.move_into(takes, true);
                self.beside = spill.rest(takes, self.begins);
            }
        } else if !self.placed && self.refused.is_none() {
            if let Some(reason) = ended {
                let channels = self.history.channels();
                let refused = self.keep_held(takes, channels, reason, true);
                (self.refused, self.quiet_if_empty) = (Some(refused), true);
            } else if let Some(spill) = self.spill.take() {
                spill.remove(takes);
            }
        }
        if let Some(beside) = self.beside {
            // `next`: the input frame after the last one received.
            let unplaced = beside.finish(takes, self.next.unwrap_or_default(), self.latch);
            return (unplaced != Unplaced { at_stop: true, ..Unplaced::default() }).then_some(unplaced);
        }
        let quiet = self.quiet_if_empty;
        let unplaced = self.refused.map(|refused| refused.finish(takes))?;
        (!quiet || !unplaced.kept.is_empty() || !unplaced.lost.is_empty()).then_some(unplaced)
    }
}

/// The press lead the writer decided on for this pass's takes; 0 for takes without one.
fn lead_frames(shared: &Shared) -> u64 {
    shared.lead.decision().map_or(0, |decision| decision.lead_frames)
}

/// The takes keep their captured audio, not placed (#846): the reason, with how much of the
/// beginning is not in it (`missing` frames; 0 while the disk took what the buffer let go of; the
/// file's own record counts it too, [`WriterStart::beginning`]).
/// `apart`: a kept file holds a part of that, which is said take by take.
fn not_placed(shared: &Shared, takes: &[TakeWriter], missing: u64, apart: bool) {
    let mut reason = start::OUTSIDE_HISTORY.to_string();
    if let Some(rate) = takes.first().map(|take| u64::from(take.rate.max(1))).filter(|_| missing > 0) {
        let how = if apart { "are not in its file" } else { "are missing" };
        reason = format!("{reason}; its first {missing} frames ({} ms) {how}", (missing * 1000 + rate / 2) / rate);
    }
    // Writer thread, once per take.
    for take in takes {
        log::warn!("recording: {} kept, not placed: {reason}", take.path.display());
    }
    *shared.unplaced.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
}

/// The takes hold every frame from their first one up to input frame `next` (ring overflow as owed
/// silence), so their first frame's input frame is known whichever start was applied, also when the
/// start was moved to the first frame after arm (#587): where losses lie in them.
fn note_origin(shared: &Shared, takes: &[TakeWriter], next: u64) {
    if let Some(written) = takes.iter().map(|take| take.frames).max().filter(|frames| *frames > 0) {
        shared.losses.set_origin(next.saturating_sub(written));
    }
}
