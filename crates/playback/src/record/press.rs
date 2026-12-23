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
//! retained frame: a shortened lead, counted ([`super::Recorder::press_missing`]) and as exactly placed
//! as its latch, which its frames run up to (what is missing is not where the rest lies); a press read from another open of the input (a reopen
//! between the press and the latch) keeps no lead and is marked; a press after its latch starts at
//! the latch, marked. The writer's pre-start buffer stays bounded (part 6); what it lets go of before
//! the latch is placed waits on disk, and what the history held before the arm is copied as soon as
//! the capture begins ([`Lead::secure`]), so a latch placed late still keeps the whole lead (#846).
//! Only when the disk refused those frames does the lead start at the earliest frame still held (a
//! shortened beginning, said), or, when nothing before the latch is, is the press lost (said): the
//! descriptor says which, never silently. Audio that was held and is not in the take, because where
//! the press lies in it could not be told or because frames after it are gone, is kept in a file
//! beside the take (#846): the take's placement does not depend on it.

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
    /// Frames between the press and the lead's first one, stored before `decided`.
    short: AtomicU64,
}

impl LeadShared {
    pub(super) fn new() -> LeadShared {
        LeadShared {
            state: AtomicU8::new(NONE),
            frames: AtomicU64::new(0),
            decided: AtomicBool::new(false),
            decision: std::array::from_fn(|_| AtomicU64::new(0)),
            short: AtomicU64::new(0),
        }
    }

    /// Control thread, at arm, before the writer starts.
    pub(super) fn reset(&self) {
        self.frames.store(0, Ordering::Relaxed);
        self.short.store(0, Ordering::Relaxed);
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

    fn shortened(&self, frames: u64) {
        self.short.store(frames, Ordering::Relaxed);
    }

    /// Frames between the press and the lead's first one (see [`super::Recorder::press_missing`]).
    pub(super) fn short(&self) -> u64 {
        if self.decided.load(Ordering::Acquire) { self.short.load(Ordering::Relaxed) } else { 0 }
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
    /// Whether the history before the arm was read, and what it held ([`Lead::secure`]).
    looked: bool,
    secured: Option<Secured>,
    /// Frames between the press, as the host took it on, and the first one kept: neither the
    /// history nor the capture has them. None, not known: the press has no input frame of this
    /// opening of the input to count from, or nothing was looked at yet. 0 without a press.
    missing: Option<u64>,
    /// Once the start is placed: frames between the press and the take's first one, and where the
    /// press lies. The same None.
    short: Option<u64>,
    press: Option<u64>,
    /// The start is placed and the press is not: it has no frame of this opening of the input, or
    /// one after its own latch.
    unlocated: bool,
    /// The input frame the clock gave a press that it put after its latch. The host takes the press
    /// on before it submits the start, and the start is presented later still, so that order cannot
    /// be: the host time of one of them is wrong, by no known amount. The frame is no location to
    /// count missing frames from; it only says that so much may be from before the press.
    disputed: Option<u64>,
    /// How far past what the input had delivered when the host took the press on the press may lie:
    /// what sounded then comes with the next block, and as much later as the input's latency. 0
    /// without a press.
    slack: u64,
    /// How much of `slack` is the second allowed for a latency the input did not report.
    allowed: u64,
}

/// Input frames from `from` to the arm, interleaved, copied out of the input's history.
struct Secured {
    from: u64,
    data: Vec<f32>,
}

/// How many frames at a file's head may be from before the press ([`Lead::before_press`]).
#[derive(Clone, Copy, Default)]
pub(super) struct BeforePress {
    most: u64,
    /// The same without the second allowed for a latency the input did not report.
    reported: u64,
}

impl BeforePress {
    /// Of a file of `frames`, never more than it holds; and whether the allowed second is in that figure.
    pub(super) fn in_file(self, frames: u64) -> (u64, bool) {
        let most = self.most.min(frames);
        (most, most > self.reported.min(frames))
    }
}

impl Lead {
    /// As soon as the capture of a pressed take delivered its first frame, copy everything the
    /// input's history holds before it (at most the history's own span, once per pass): the press
    /// lies in it, at a frame known only when the start is placed, and by then the history may have
    /// let go of it (#846). Writer thread; the callback's copy into the history does not wait.
    pub(super) fn secure(&mut self, shared: &Shared, reader: &start::Reader, channels: usize) {
        if self.looked {
            return;
        }
        if reader.press().is_none() {
            self.missing = Some(0);
            return;
        }
        let arm = shared.first_frame.load(Ordering::Acquire);
        if arm == u64::MAX {
            return;
        }
        self.looked = true;
        let mut data = Vec::new();
        let from = arm.saturating_sub(shared.history.capacity());
        if let Ok(span) = shared.history.read(shared.history.generation(), from, &mut data)
            && span.from < arm
            && span.to >= arm
        {
            data.truncate(((arm - span.from) as usize).saturating_mul(channels.max(1)));
            self.secured = Some(Secured { from: span.from, data });
        }
        let first = self.secured.as_ref().map_or(arm, |secured| secured.from);
        let press = reader.press().and_then(|press| press.fallback).filter(|f| f.generation == shared.history.generation());
        self.missing = press.map(|press| first.saturating_sub(press.frame));
    }

    /// The input's longest block and the latency it reports, for [`Lead::before_press`]: before each
    /// write, since a longer block may come. A second for a latency that is not reported, which is what
    /// recovery allows for block and latency together.
    pub(super) fn may_lie_within(&mut self, shared: &Shared, reader: &start::Reader) {
        let latency = Some(shared.latency_frames.load(Ordering::Relaxed)).filter(|&frames| frames != super::NO_LATENCY);
        let ahead = latency.unwrap_or_else(|| u64::from(shared.history.rate()));
        let pressed = reader.press().is_some();
        self.slack = if pressed { shared.block_frames.load(Ordering::Relaxed).saturating_add(ahead) } else { 0 };
        self.allowed = if pressed && latency.is_none() { ahead } else { 0 };
    }

    /// The frames before the arm, for a file that keeps the audio of a start that is not placed
    /// (#846), each invalid sample as zero. All of them: where the press lies among them is known
    /// only from a placed start. Once the start is decided: what of them is not in the takes. Empty
    /// for a take without a press.
    pub(super) fn before_arm(&self) -> Vec<f32> {
        let data = self.secured.iter().flat_map(|secured| &secured.data);
        data.map(|x| if x.is_finite() { *x } else { 0.0 }).collect()
    }

    /// How many frames after the press are missing before [`Self::before_arm`]'s first. None: not
    /// known.
    pub(super) fn missing(&self) -> Option<u64> {
        self.missing
    }

    /// The start is placed, and where Record was pressed in the input could not be told: which of the
    /// frames before the take belong to the recording is not known.
    pub(super) fn unlocated(&self) -> bool {
        self.unlocated
    }

    /// The input frame of the press, where it could be told.
    pub(super) fn press(&self) -> Option<u64> {
        self.press
    }

    /// Of a file that begins at input frame `head` with `lead` frames from before the arm, how many
    /// may be from before the press: exactly those before it. Where it lies is not known, every one
    /// of the lead and what the input had yet to deliver of the time before it, and whatever else
    /// precedes the frame a clock gave it after its latch: never less than may be there, unless the
    /// input's latency is more than it reports, or more than a second where it reports none
    /// ([`BeforePress::in_file`] says when that second counts).
    pub(super) fn before_press(&self, head: u64, lead: u64) -> BeforePress {
        match self.press {
            Some(press) => BeforePress { most: press.saturating_sub(head), reported: press.saturating_sub(head) },
            None => {
                let disputed = self.disputed.map_or(0, |press| press.saturating_sub(head));
                let most = |slack: u64| lead.saturating_add(slack).max(disputed);
                BeforePress { most: most(self.slack), reported: most(self.slack - self.allowed) }
            }
        }
    }

    /// How many frames of the recording precede the placed take's first one. None: not known.
    pub(super) fn missing_from_take(&self) -> Option<u64> {
        self.short
    }

    /// The same for takes kept not placed from input frame `first` on, of which `let_go` frames since
    /// the arm are gone: from the press where one is known, else from the first frame captured.
    pub(super) fn missing_from_unplaced(&self, first: u64, let_go: u64) -> Option<u64> {
        match self.press {
            Some(press) => Some(first.saturating_sub(press)),
            None => self.short.map(|_| let_go),
        }
    }

    /// The latch is placed at input frame `latch`: decide where the take starts. A punch take's
    /// descriptor is finalized and written here, before any of its audio (ADR 0073 amendment
    /// 2026-12-13, part 2.6), and a kept lead's history part is written after it at once; the FIFO
    /// part follows from the returned start. `oldest`: the earliest frame the writer still holds, on
    /// disk or in its pre-start buffer (None before it holds any), `held`: that buffer's rules for a
    /// start before it.
    ///
    /// A take that will be kept not placed (its latch lies before everything still held) says so in
    /// its descriptor ([`flags::NOT_PLACED`]): the file never claims to begin at its latch, so a
    /// crash before the host marks its plan places nothing the live path would not (#846).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin(
        &mut self,
        shared: &Shared,
        reader: &start::Reader,
        input: &start::mapping::InputStart,
        latch: u64,
        oldest: Option<u64>,
        held: &start::History,
        channels: usize,
        takes: &mut [TakeWriter],
    ) -> Decision {
        if self.decided {
            return Decision::Later;
        }
        let Some(_) = reader.press() else {
            self.decided = true;
            self.short = Some(0);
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
        self.secure(shared, reader, channels);
        // Taken before this decision marks anything approximate.
        let degraded = reader.fallback().is_some_and(|f| f.approximate) || matches!(input.press(), Some(start::mapping::PressFrame::Fallback(_)));
        let decide = |flag: u16, lead_frames: u64| PressDecision {
            flags: flags::FINALIZED | flag | if degraded { flags::DEGRADED_CLOCK } else { 0 },
            lead_frames,
            latch: point.position.sample,
            transport: reader.ticket().sequence(),
            latch_output_frame: point.output_frame,
        };
        // A take that starts at its latch: whether it can be placed is known before its descriptor.
        let at_latch = |flag: u16| {
            let outside = held.reach(latch, oldest.unwrap_or(arm), arm) == start::Reach::Outside;
            decide(flag | if outside { flags::NOT_PLACED } else { 0 }, 0)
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
            self.unlocated = true;
            publish(shared, reader, takes, &at_latch(flags::PRESS_LOST));
            return Decision::Start(latch);
        };
        self.press = (press <= latch).then_some(press);
        if press >= latch {
            self.short = (press == latch).then_some(0);
            let mut flag = flags::ZERO_LEAD;
            if press > latch {
                log::warn!("recording: the press placed {} frames after its latch; the take starts at the latch and is approximate", press - latch);
                reader.mark_approximate();
                (self.unlocated, self.disputed) = (true, Some(press));
                flag = flags::PRESS_LOST;
            }
            publish(shared, reader, takes, &at_latch(flag));
            return Decision::Start(latch);
        }
        let (mut from, mut fifo_start, mut history) = if press >= arm {
            (press, press, Vec::new())
        } else {
            match &self.secured {
                Some(Secured { from, data }) => {
                    let from = *from;
                    if from > press {
                        log::warn!(
                            "recording: the input history no longer holds the press ({} frames before what it keeps); the take starts at the earliest frame kept",
                            from - press
                        );
                    }
                    let begin = from.max(press);
                    let skip = usize::try_from(begin - from).unwrap_or(usize::MAX).saturating_mul(channels.max(1)).min(data.len());
                    (begin, arm, data[skip..].to_vec())
                }
                // Nothing retained before the arm (a cut, a fresh open), or a gap up to it: the take
                // starts at the arm's first frame.
                None => {
                    log::warn!("recording: the input history holds nothing of the press; the take starts at the first frame after arm");
                    (arm, arm, Vec::new())
                }
            }
        };
        // What the pre-start buffer let go of waits on disk (#846). Only when the disk refused it are
        // the frames from the arm to `oldest` gone: the lead then starts at the earliest frame still
        // held, and the history before the arm stays out of it (one source per frame, no gap): it is
        // kept beside the take ([`Lead::before_arm`]).
        let gap = oldest.is_some_and(|oldest| oldest > fifo_start);
        if let Some(oldest) = oldest.filter(|&o| o > fifo_start) {
            log::warn!(
                "recording: the press lead's first {} frames are gone (the latch was placed late and the disk did not keep them); the take starts at the earliest frame held",
                oldest - from
            );
            (from, fifo_start) = (oldest, oldest);
            history.clear();
        }
        self.short = Some(from.min(latch) - press);
        shared.lead.shortened(from.min(latch) - press);
        if from >= latch {
            // Shortened past the latch: nothing of the press is kept, and the take is marked.
            reader.mark_approximate();
            publish(shared, reader, takes, &at_latch(flags::PRESS_LOST));
            return Decision::Start(latch);
        }
        publish(shared, reader, takes, &decide(if from > press { flags::SHORTENED } else { 0 }, latch - from));
        let data: Vec<f32> = history.iter().map(|x| shared.losses.finite(*x)).collect();
        if !data.is_empty() {
            takes.iter_mut().for_each(|take| take.write(&data, channels));
        }
        if !gap {
            self.secured = None;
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
