//! The take writer's start gate: what it does with the input until the recording start is placed,
//! and what becomes of that input then. Take writer thread only; nothing here runs on the audio
//! thread.
use super::{Shared, TakeWriter, press, start, unplaced};
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

pub(super) struct WriterStart {
    pub(super) reader: start::Reader,
    pub(super) history: start::History,
    pub(super) input_start: start::mapping::InputStart,
    placed: bool,
    next: Option<u64>,
    /// The start was refused: the captured audio goes to the takes' kept files from then on.
    pub(super) refused: Option<unplaced::Refused>,
    /// The press lead of a punch in on the fly (ADR 0073 rule 3.13).
    lead: press::Lead,
}

impl WriterStart {
    pub(super) fn new(reader: start::Reader, history: start::History, input_start: start::mapping::InputStart) -> Self {
        WriterStart { reader, history, input_start, placed: false, next: None, refused: None, lead: press::Lead::default() }
    }

    pub(super) fn finished(&self) -> Result<bool, &'static str> {
        if self.placed || self.refused.is_some() || matches!(self.reader.status(), start::Status::Cancelled | start::Status::Failed(_)) {
            return Ok(true);
        }
        // Mapping can fail after the last write. Propagate that failure before
        // finalizing; a terminal mapping state is not evidence of a saved take.
        self.input_start.frame()?;
        Ok(false)
    }

    /// The start was refused (`reason`, the refusal's text): stop the capture and keep what it
    /// captured, the retained history and then `block`, in each take's kept file (see
    /// [`unplaced`]). The take files themselves hold no frame (nothing reaches them before the start
    /// is placed) and are removed at the end as empty. While recording, the refusal is reported
    /// once as [`super::Trouble::Clock`]; at Stop, the pass's report says it.
    pub(super) fn refuse(&mut self, shared: &Shared, takes: &[TakeWriter], block: &[f32], channels: usize, reason: &'static str, at_stop: bool) {
        shared.stop_capture();
        if !at_stop {
            *shared.refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason.to_string());
        }
        let mut refused = unplaced::Refused::new(reason, at_stop, takes.len());
        refused.write(takes, self.history.retained(), channels);
        refused.write(takes, block, channels);
        self.refused = Some(refused);
    }

    pub(super) fn write(&mut self, shared: &Shared, takes: &mut [TakeWriter], block: &[f32], channels: usize) -> Result<(), String> {
        if let Some(refused) = &mut self.refused {
            // What the capture delivered before its stop took effect joins the kept files.
            refused.write(takes, block, channels);
            return Ok(());
        }
        if !self.placed {
            match self.reader.status() {
                start::Status::Pending | start::Status::CountingIn | start::Status::Waiting => {}
                start::Status::Started(_) => match self.input_start.frame() {
                    Ok(Some(frame)) => {
                        if let press::Decision::Start(start) =
                            self.lead.begin(shared, &self.reader, &self.input_start, frame, self.history.oldest(), channels, takes)
                        {
                            self.history.set_start(start);
                            self.placed = true;
                        }
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        self.refuse(shared, takes, block, channels, reason, false);
                        return Ok(());
                    }
                },
                start::Status::Cancelled | start::Status::Failed(_) => {
                    shared.stop_capture();
                    return Ok(());
                }
            }
        }
        self.history.set_block(shared.block_frames.load(Ordering::Relaxed));
        let first = *self.next.get_or_insert_with(|| shared.first_frame.load(Ordering::Acquire));
        if first == u64::MAX {
            if block.is_empty() {
                self.next = None;
                return Ok(());
            }
            return Err("recording input arrived without a device position".into());
        }
        match self.history.push(first, block, |data| takes.iter_mut().for_each(|take| take.write(data, channels))) {
            // The start lies before the audio by more than the writer may move it (#846): it cannot
            // be placed on it, so the takes keep every captured frame, not placed, with the reason.
            // Captured audio is never discarded because its placement failed.
            Err(start::OUTSIDE_HISTORY) => {
                self.history.keep_unplaced(block, |data| takes.iter_mut().for_each(|take| take.write(data, channels)));
                // Writer thread, once per take.
                for take in takes.iter() {
                    log::warn!("recording: {} kept, not placed: {}", take.path.display(), start::OUTSIDE_HISTORY);
                }
                *shared.unplaced.lock().unwrap_or_else(PoisonError::into_inner) = Some(start::OUTSIDE_HISTORY.to_string());
            }
            other => other?,
        }
        if self.history.moved() {
            self.reader.mark_approximate();
        }
        let next = first.checked_add((block.len() / channels.max(1)) as u64).ok_or("recording input position exhausted")?;
        self.next = Some(next);
        // The take's first frame, as an input frame, once it has one: where losses lie in it. Every
        // frame from the take's first written sample to `next` was written (ring overflow as owed
        // silence), so this is that sample's input frame whichever start was applied: the mapped
        // start, or the first frame after arm when the start was moved there (#587).
        if let Some(written) = takes.iter().map(|take| take.frames).max().filter(|frames| *frames > 0) {
            shared.losses.set_origin(next.saturating_sub(written));
        }
        Ok(())
    }
}
