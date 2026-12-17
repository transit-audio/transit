//! The take writer's press lead (ADR 0073 rule 3.13, step S5): a punch in on the fly keeps what was
//! played from its press. When the start is placed, the take starts at the press frame instead of
//! the latch frame; the frames from the press to the arm (captured before the take was armed) come
//! from the input's shared history, read once on the writer thread, and every frame from the arm
//! on comes from the capture FIFO as before, so each frame has one source (the S5a review's N3).
//! History samples go through the take's `finite` filter and its loss counting as live ones do.
//!
//! **Write order (rule 3.12; ADR 0073 amendment 2026-12-13, parts 2.6 and 6).** The writer decides
//! the lead once, when the latch is placed ([`Lead::begin`], the one point that finalizes the
//! descriptor), writes each punch take's finalized descriptor before any of its audio, and streams
//! the lead and everything after it at once: nothing waits for Main or the autosave. A crash at any
//! point leaves a file whose descriptor says what it holds (the take-origin chunk), so recovery
//! never places a lead it cannot verify.
//!
//! **Never a refusal (rule 3.13).** When the history no longer holds the press frame (an input just
//! opened, a press more than four seconds before its latch), the take starts at the earliest
//! retained frame and is marked approximate; a press read from another open of the input (a reopen
//! between the press and the latch) keeps no lead and is marked; a press after its latch starts at
//! the latch, marked. The writer's pre-start buffer stays bounded (part 6): when the latch is placed
//! after it has let go of the lead's first frames, the lead starts at the earliest frame it still
//! holds (a shortened beginning, said), or, when it holds nothing before the latch, the press is
//! lost (said): the descriptor says which, never silently.

use super::{Shared, TakeWriter, start};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use transit_audio_io::take_origin::flags;

const NONE: u8 = 0;
const WRITTEN: u8 = 4;

/// What became of the press lead of the pass under way (see [`super::Recorder::press_lead`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressLead {
    /// No press lead (no press, a press at or after the latch, or one whose frames were lost: the
    /// descriptor says which).
    None,
    /// `frames` input frames before the latch are in the take file, ahead of the latch.
    Written { frames: u64 },
}

/// A punch pass's identity under the press protocol (ADR 0073 amendment 2026-12-13, part 2): what
/// each of its take files' `tlpl` descriptors names besides the take's track and member index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassOrigin {
    pub pass: transit_model::PassId,
    pub session_rate: u32,
}

/// The writer's finalized origin of a punch pass's audio (part 2.2): what its takes' descriptors
/// say about where the audio at file frame zero was meant to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressDecision {
    /// `transit_audio_io::take_origin::flags`.
    pub flags: u16,
    /// The retained start-to-latch distance, input (file) frames.
    pub lead_frames: u64,
    /// The latch position, session samples.
    pub latch: i64,
    /// The latch's identity: its start ticket's sequence.
    pub transport: u64,
    /// The latch's output-device frame.
    pub latch_output_frame: u64,
}

/// The press lead's state between the writer and Main: atomics, no lock.
pub(super) struct LeadShared {
    state: AtomicU8,
    frames: AtomicU64,
    /// The writer's finalized decision ([`PressDecision`]): its fields, then `decided` (Release).
    decided: AtomicBool,
    decision: [AtomicU64; 5],
}

impl LeadShared {
    pub(super) fn new() -> LeadShared {
        LeadShared {
            state: AtomicU8::new(NONE),
            frames: AtomicU64::new(0),
            decided: AtomicBool::new(false),
            decision: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Control thread, at arm, before the writer starts.
    pub(super) fn reset(&self) {
        self.frames.store(0, Ordering::Relaxed);
        self.decided.store(false, Ordering::Relaxed);
        self.state.store(NONE, Ordering::Release);
    }

    /// The writer's finalized decision, once it has published one (see [`super::Recorder::press_decision`]).
    pub(super) fn decision(&self) -> Option<PressDecision> {
        if !self.decided.load(Ordering::Acquire) {
            return None;
        }
        let [flags, lead_frames, latch, transport, latch_output_frame] = self.decision.each_ref().map(|w| w.load(Ordering::Relaxed));
        Some(PressDecision { flags: flags as u16, lead_frames, latch: latch as i64, transport, latch_output_frame })
    }

    /// Writer: publish the decision, once per pass (after its descriptors are written).
    fn decide(&self, d: &PressDecision) {
        if self.decided.load(Ordering::Relaxed) {
            return;
        }
        let words = [u64::from(d.flags), d.lead_frames, d.latch as u64, d.transport, d.latch_output_frame];
        for (slot, word) in self.decision.iter().zip(words) {
            slot.store(word, Ordering::Relaxed);
        }
        self.decided.store(true, Ordering::Release);
    }

    pub(super) fn report(&self) -> PressLead {
        let frames = self.frames.load(Ordering::Relaxed);
        match self.state.load(Ordering::Acquire) {
            WRITTEN => PressLead::Written { frames },
            _ => PressLead::None,
        }
    }

    fn written(&self, frames: u64) {
        self.frames.store(frames, Ordering::Relaxed);
        self.state.store(WRITTEN, Ordering::Release);
    }
}

/// Where the writer starts a take once its latch is placed.
pub(super) enum Decision {
    /// Start the take at this input frame now.
    Start(u64),
    /// Not yet: the capture FIFO has delivered nothing, or the start is not placed.
    Later,
}

/// The writer's side of the press lead.
#[derive(Default)]
pub(super) struct Lead {
    decided: bool,
}

impl Lead {
    /// The latch is placed at input frame `latch`: decide where the take starts. A punch take's
    /// descriptor is finalized and written here, before any of its audio (ADR 0073 amendment
    /// 2026-12-13, part 2.6), and a kept lead's history part is written after it at once; the FIFO
    /// part follows from the returned start. `oldest`: the earliest frame the writer's pre-start
    /// buffer still holds (None before it holds any).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin(
        &mut self,
        shared: &Shared,
        reader: &start::Reader,
        input: &start::mapping::InputStart,
        latch: u64,
        oldest: Option<u64>,
        channels: usize,
        takes: &mut [TakeWriter],
    ) -> Decision {
        if self.decided {
            return Decision::Later;
        }
        let Some(_) = reader.press() else {
            self.decided = true;
            return Decision::Start(latch);
        };
        // A cancelled or superseded start is not placed: the writer's next pass stops.
        let start::Status::Started(point) = reader.status() else { return Decision::Later };
        // Read before the first frame: a block admitted before the capture closed published its
        // frame before releasing its admission, so a closed capture with no frame took none.
        let closed = shared.quiescent();
        let arm = shared.first_frame.load(Ordering::Acquire);
        if arm == u64::MAX {
            if closed {
                // The capture closed (Stop, a lost or reset input) before any block after the arm:
                // no frame of this take will come, so there is no lead to wait for. The take starts
                // at its latch with what it has, nothing: no take is kept, as for any pass that
                // captured nothing.
                self.decided = true;
                return Decision::Start(latch);
            }
            // Nothing captured since the arm yet: where the FIFO begins decides the split.
            return Decision::Later;
        }
        self.decided = true;
        // Taken before this decision marks anything approximate.
        let degraded = reader.fallback().is_some_and(|f| f.approximate) || matches!(input.press(), Some(start::mapping::PressFrame::Fallback(_)));
        let decide = |flag: u16, lead_frames: u64| PressDecision {
            flags: flags::FINALIZED | flag | if degraded { flags::DEGRADED_CLOCK } else { 0 },
            lead_frames,
            latch: point.position.sample,
            transport: reader.ticket().sequence(),
            latch_output_frame: point.output_frame,
        };
        let generation = shared.history.generation();
        let press = match input.press() {
            Some(start::mapping::PressFrame::Clock(frame)) => Some(frame),
            Some(start::mapping::PressFrame::Fallback(f)) if f.generation == generation => Some(f.frame),
            // Another open's frame, or a press the latch's path could not place: no lead, marked.
            Some(start::mapping::PressFrame::Fallback(_)) | None => None,
        };
        let Some(press) = press else {
            log::warn!("recording: the press of this punch could not be placed on the input; the take starts at its latch and is approximate");
            reader.mark_approximate();
            publish(shared, reader, takes, &decide(flags::PRESS_LOST, 0));
            return Decision::Start(latch);
        };
        if press >= latch {
            let mut flag = flags::ZERO_LEAD;
            if press > latch {
                log::warn!("recording: the press placed {} frames after its latch; the take starts at the latch and is approximate", press - latch);
                reader.mark_approximate();
                flag = flags::PRESS_LOST;
            }
            publish(shared, reader, takes, &decide(flag, 0));
            return Decision::Start(latch);
        }
        let (mut from, mut fifo_start, mut history) = if press >= arm {
            (press, press, Vec::new())
        } else {
            let mut out = Vec::new();
            match shared.history.read(generation, press, &mut out) {
                Ok(span) if span.from < arm && span.to >= arm => {
                    if span.from > press {
                        log::warn!(
                            "recording: the input history no longer holds the press ({} frames before what it keeps); the take starts at the earliest frame kept and is approximate",
                            span.from - press
                        );
                        reader.mark_approximate();
                    }
                    out.truncate(((arm - span.from) as usize).saturating_mul(channels.max(1)));
                    (span.from, arm, out)
                }
                // Nothing retained before the arm (a cut, a fresh open), or a gap up to it: the take
                // starts at the arm's first frame, marked.
                _ => {
                    log::warn!(
                        "recording: the input history holds nothing of the press; the take starts at the first frame after arm and is approximate"
                    );
                    reader.mark_approximate();
                    (arm, arm, Vec::new())
                }
            }
        };
        // The pre-start buffer is bounded (part 6): what it let go of before the latch was placed
        // is gone, so the lead starts at the earliest frame it still holds, the history before it
        // dropped with it (one source per frame, no gap).
        if let Some(oldest) = oldest.filter(|&o| o > fifo_start) {
            log::warn!(
                "recording: the writer's buffer no longer holds the press lead's first {} frames (the latch was placed late); the take starts at the earliest frame it holds and is approximate",
                oldest - from
            );
            reader.mark_approximate();
            (from, fifo_start) = (oldest, oldest);
            // Nothing is discarded here: the input history spans what this buffer spans
            // (`start::History::for_input`) and the capture callback commits every block to it
            // before the FIFO, so once the buffer has let go of frames after the arm the history
            // holds nothing before the arm (its read gave none above). A history part still held
            // means that invariant broke: said, and in a debug build a failure.
            if !history.is_empty() {
                log::error!(
                    "recording: the input history still held {} frames before the arm when the writer's buffer had let go of frames after it; they are not written (no gap in a take)",
                    history.len() / channels.max(1)
                );
            }
            debug_assert!(history.is_empty(), "the input history is never behind the writer's buffer");
            history.clear();
        }
        if from >= latch {
            // Shortened past the latch: nothing of the press is kept.
            publish(shared, reader, takes, &decide(flags::PRESS_LOST, 0));
            return Decision::Start(latch);
        }
        publish(shared, reader, takes, &decide(if from > press { flags::SHORTENED } else { 0 }, latch - from));
        let data: Vec<f32> = history.iter().map(|x| shared.losses.finite(*x)).collect();
        if !data.is_empty() {
            takes.iter_mut().for_each(|take| take.write(&data, channels));
        }
        shared.lead.written(latch - from);
        Decision::Start(fifo_start)
    }
}

/// Write the finalized descriptor into each punch take of the pass, before any of its audio; then
/// publish the decision for the host. A take whose descriptor write failed is failed (reported),
/// its file kept, and the pass marked approximate (part 2.6).
fn publish(shared: &Shared, reader: &start::Reader, takes: &mut [TakeWriter], decision: &PressDecision) {
    let mut failed = false;
    for take in takes.iter_mut() {
        failed |= !take.publish(decision);
    }
    if failed {
        reader.mark_approximate();
    }
    shared.lead.decide(decision);
}
