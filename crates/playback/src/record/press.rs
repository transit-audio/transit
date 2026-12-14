//! The take writer's press lead (ADR 0073 rule 3.13, step S5): a punch in on the fly keeps what was
//! played from its press. When the start is placed, the take starts at the press frame instead of
//! the latch frame; the frames from the press to the arm (captured before the take was armed) come
//! from the input's shared history, read once on the writer thread, and every frame from the arm
//! on comes from the capture FIFO as before, so each frame has one source (the S5a review's N3).
//! History samples go through the take's `finite` filter and its loss counting as live ones do.
//!
//! **Write order (rule 3.12).** A take with a press lead writes no sample until Main has put the
//! press lead into the recovery plan and confirmed it ([`LeadShared::confirm`]): a crash before
//! then leaves a file that holds nothing, so recovery never places a lead it does not know of.
//! When no confirmation comes within [`HOLD_SECONDS`] of input past the latch, the lead is being
//! dropped ([`PressLead::Dropping`]), but the writer still writes nothing until Main has rewritten
//! the plan without the lead and that write has landed ([`LeadShared::release`]): the plan naming
//! the lead may already be on disk, and a file written from the latch beside it would recover
//! early by the lead, unmarked. Only then does the take start at its latch, marked approximate
//! ([`PressLead::Dropped`], reported). A lead Main refuses (its plan could not be written: no plan
//! naming it is on disk) is dropped at once. **The one exception:** the writer's own pre-start
//! buffer (four seconds of input) is its bound; if it would overflow while holding, the lead is
//! dropped at once whatever is on disk (a plan write slower than about four seconds of input; the
//! file-marker change proposed for rule 3.12 closes it). An orderly Stop
//! ([`LeadShared::end_orderly`]) writes a lead still held and drops one being dropped: the take is
//! then placed from Main's plan in memory, not recovered.
//!
//! **Never a refusal (rule 3.13).** When the history no longer holds the press frame (an input just
//! opened, a press more than four seconds before its latch), the take starts at the earliest
//! retained frame and is marked approximate; a press read from another open of the input (a reopen
//! between the press and the latch) keeps no lead and is marked; a press after its latch starts at
//! the latch, marked.

use super::{Shared, TakeWriter, start};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use transit_audio_io::take_origin::flags;

/// The longest a take with a press lead waits for Main's confirmation, in seconds of input past
/// its latch, before it drops the lead and records from the latch.
pub const HOLD_SECONDS: u64 = 2;

const NONE: u8 = 0;
const HOLDING: u8 = 1;
const CONFIRMED: u8 = 2;
const REFUSED: u8 = 3;
const WRITTEN: u8 = 4;
const DROPPED: u8 = 5;
/// Expired: being dropped, still held until Main's rewrite without the lead has landed.
const DROPPING: u8 = 6;
/// Main's rewrite without the lead has landed: the writer drops it.
const RELEASED: u8 = 7;

/// What became of the press lead of the pass under way (see [`super::Recorder::press_lead`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressLead {
    /// No press lead (no press, or a press at or after the latch).
    None,
    /// `frames` input frames before the latch are kept and wait for Main to put them in the plan.
    Holding { frames: u64 },
    /// `frames` input frames before the latch are in the take file, ahead of the latch.
    Written { frames: u64 },
    /// The lead will not be kept: Main rewrites the plan without it and releases the writer
    /// ([`super::Recorder::release_press_lead`]) once that write has landed; nothing is written
    /// meanwhile.
    Dropping(DropReason),
    /// The lead was not kept: the take starts at its latch.
    Dropped(DropReason),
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

/// Why a press lead was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// Main could not write it into the recovery plan.
    Refused = 1,
    /// Main did not confirm it within [`HOLD_SECONDS`] of input.
    Expired = 2,
}

impl DropReason {
    /// Plain words for the status line.
    pub fn reason(self) -> &'static str {
        match self {
            Self::Refused => "the recovery plan could not be written",
            Self::Expired => "the recovery plan was not written in time",
        }
    }
}

/// The press lead's state between the writer and Main: atomics, no lock.
pub(super) struct LeadShared {
    state: AtomicU8,
    frames: AtomicU64,
    why: AtomicU8,
    orderly: AtomicBool,
    /// The writer's finalized decision ([`PressDecision`]): its fields, then `decided` (Release).
    decided: AtomicBool,
    decision: [AtomicU64; 5],
}

impl LeadShared {
    pub(super) fn new() -> LeadShared {
        LeadShared {
            state: AtomicU8::new(NONE),
            frames: AtomicU64::new(0),
            why: AtomicU8::new(0),
            orderly: AtomicBool::new(false),
            decided: AtomicBool::new(false),
            decision: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    /// Control thread, at arm, before the writer starts.
    pub(super) fn reset(&self) {
        self.state.store(NONE, Ordering::Relaxed);
        self.frames.store(0, Ordering::Relaxed);
        self.why.store(0, Ordering::Relaxed);
        self.decided.store(false, Ordering::Relaxed);
        self.orderly.store(false, Ordering::Release);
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
            HOLDING | CONFIRMED | REFUSED => PressLead::Holding { frames },
            DROPPING | RELEASED => PressLead::Dropping(DropReason::Expired),
            WRITTEN => PressLead::Written { frames },
            DROPPED if self.why.load(Ordering::Relaxed) == DropReason::Refused as u8 => PressLead::Dropped(DropReason::Refused),
            DROPPED => PressLead::Dropped(DropReason::Expired),
            _ => PressLead::None,
        }
    }

    /// Main: the press lead is in the recovery plan; the writer may write it.
    pub(super) fn confirm(&self) -> bool {
        self.state.compare_exchange(HOLDING, CONFIRMED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Main: the press lead could not be put in the recovery plan; the writer drops it.
    pub(super) fn refuse(&self) -> bool {
        self.state.compare_exchange(HOLDING, REFUSED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Main: the plan without the lead being dropped has landed; the writer may write from the
    /// latch.
    pub(super) fn release(&self) -> bool {
        self.state.compare_exchange(DROPPING, RELEASED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Main, at an orderly Stop: a lead still held is confirmed (the take is placed from Main's plan
    /// in memory).
    pub(super) fn end_orderly(&self) {
        self.orderly.store(true, Ordering::Release);
    }

    fn hold(&self, frames: u64) {
        self.frames.store(frames, Ordering::Relaxed);
        self.state.store(HOLDING, Ordering::Release);
    }

    fn written(&self) {
        self.state.store(WRITTEN, Ordering::Release);
    }

    fn drop_lead(&self, why: DropReason) {
        self.why.store(why as u8, Ordering::Relaxed);
        self.state.store(DROPPED, Ordering::Release);
    }
}

/// Where the writer starts a take once its latch is placed.
pub(super) enum Decision {
    /// Start the take at this input frame now (no lead, or the lead dropped).
    Start(u64),
    /// Not yet: the capture FIFO has delivered nothing, or the lead waits for Main.
    Later,
}

/// The writer's side of the press lead.
#[derive(Default)]
pub(super) struct Lead {
    phase: Phase,
}

#[derive(Default)]
enum Phase {
    #[default]
    Undecided,
    /// The lead is kept and waits for Main: `history` holds the frames from the lead's start up to
    /// `fifo_start` read from the shared history (empty when the lead lies wholly in the FIFO); the
    /// writer's pre-start buffer holds the FIFO from `arm` on.
    Holding {
        latch: u64,
        arm: u64,
        fifo_start: u64,
        history: Vec<f32>,
        /// The descriptor the takes get if the lead is written.
        decision: PressDecision,
    },
    Done,
}

impl Lead {
    /// Is the writer waiting for Main?
    pub(super) fn holding(&self) -> bool {
        matches!(self.phase, Phase::Holding { .. })
    }

    /// The latch is placed at input frame `latch`: decide where the take starts. A punch take's
    /// descriptor is finalized and written here whenever the take starts now, before any of its
    /// audio (ADR 0073 amendment 2026-12-13, part 2.6); a held lead's when Main's answer ends the
    /// hold ([`Self::resolve`]).
    pub(super) fn begin(
        &mut self,
        shared: &Shared,
        reader: &start::Reader,
        input: &start::mapping::InputStart,
        latch: u64,
        channels: usize,
        takes: &mut [TakeWriter],
    ) -> Decision {
        if !matches!(self.phase, Phase::Undecided) {
            return Decision::Later;
        }
        let Some(_) = reader.press() else {
            self.phase = Phase::Done;
            return Decision::Start(latch);
        };
        // A cancelled or superseded start is not placed: the writer's next pass stops.
        let start::Status::Started(point) = reader.status() else { return Decision::Later };
        let arm = shared.first_frame.load(Ordering::Acquire);
        if arm == u64::MAX {
            // Nothing captured since the arm yet: where the FIFO begins decides the split.
            return Decision::Later;
        }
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
            self.phase = Phase::Done;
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
            self.phase = Phase::Done;
            return Decision::Start(latch);
        }
        let (from, fifo_start, history) = if press >= arm {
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
        if from >= latch {
            // Shortened past the latch: nothing of the press is kept.
            publish(shared, reader, takes, &decide(flags::PRESS_LOST, 0));
            self.phase = Phase::Done;
            return Decision::Start(latch);
        }
        shared.lead.hold(latch - from);
        let decision = decide(if from > press { flags::SHORTENED } else { 0 }, latch - from);
        self.phase = Phase::Holding { latch, arm, fifo_start, history, decision };
        Decision::Later
    }

    /// While holding: Main's answer, or the hold's bound. `next` is the end of the input delivered
    /// so far; `rate` the input's; `room` the writer's pre-start buffer in frames. Writes the
    /// history part of a confirmed lead into `takes` and returns where the FIFO part starts; for a
    /// dropped lead returns the latch.
    pub(super) fn resolve(
        &mut self,
        shared: &Shared,
        reader: &start::Reader,
        takes: &mut [TakeWriter],
        channels: usize,
        next: Option<u64>,
        rate: u32,
        room: u64,
    ) -> Option<u64> {
        let Phase::Holding { latch, arm, fifo_start, .. } = &self.phase else { return None };
        let (latch, arm, fifo_start) = (*latch, *arm, *fifo_start);
        if shared.lead.orderly.load(Ordering::Acquire) {
            let _ = shared.lead.confirm();
            let _ = shared.lead.release();
        }
        let expired = next.is_some_and(|next| next >= latch.saturating_add(HOLD_SECONDS.saturating_mul(u64::from(rate))));
        // The writer's own buffer is the hard bound (the stated exception above).
        let full = next.is_some_and(|next| next.saturating_sub(arm) >= room);
        if expired && !full {
            // Being dropped: still held until Main's rewrite without the lead has landed.
            let _ = shared.lead.state.compare_exchange(HOLDING, DROPPING, Ordering::AcqRel, Ordering::Acquire);
        }
        match shared.lead.state.load(Ordering::Acquire) {
            CONFIRMED => {
                if let Phase::Holding { history, decision, .. } = std::mem::take(&mut self.phase) {
                    publish(shared, reader, takes, &decision);
                    let data: Vec<f32> = history.iter().map(|x| shared.losses.finite(*x)).collect();
                    if !data.is_empty() {
                        takes.iter_mut().for_each(|take| take.write(&data, channels));
                    }
                }
                shared.lead.written();
                self.phase = Phase::Done;
                Some(fifo_start)
            }
            REFUSED => Some(self.drop_lead(shared, reader, takes, latch, DropReason::Refused)),
            RELEASED => Some(self.drop_lead(shared, reader, takes, latch, DropReason::Expired)),
            HOLDING | DROPPING if full => {
                log::warn!("recording: the take writer's buffer is full while the press lead waits for the recovery plan; it is dropped now");
                Some(self.drop_lead(shared, reader, takes, latch, DropReason::Expired))
            }
            _ => None,
        }
    }

    fn drop_lead(&mut self, shared: &Shared, reader: &start::Reader, takes: &mut [TakeWriter], latch: u64, why: DropReason) -> u64 {
        log::warn!("recording: the press lead was dropped ({}); the take starts at its latch and is approximate", why.reason());
        if let Phase::Holding { decision, .. } = &self.phase {
            let lost = (decision.flags & flags::DEGRADED_CLOCK) | flags::FINALIZED | flags::PRESS_LOST;
            publish(shared, reader, takes, &PressDecision { flags: lost, lead_frames: 0, ..*decision });
        }
        shared.lead.drop_lead(why);
        reader.mark_approximate();
        self.phase = Phase::Done;
        latch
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
