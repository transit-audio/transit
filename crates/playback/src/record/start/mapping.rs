//! Latch input placement in the independent clock worker before disk work.
//!
//! A recording start is placed from the input generation's OBSERVED timing (ADR 0076 draft): the
//! clock worker's history of every observation since the input's first callback, the observed
//! decision of the start's frame, then, on an eligible duplex device, the input ordinal its latch
//! carried after the history check ([`super::observed::Start`]). A start that cannot be placed is
//! refused with its reason; it is never placed by a remembered input clock map (#587's projection
//! is retired).
use super::observed::{Basis, History, Ordinal, Placement, Refusal, Start};
use super::{Reader, Status};
use crate::device_clock::ClockKey;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

const PENDING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;
/// Placed approximately: by the eligible duplex input ordinal, or by arrival-only timing.
const READY_APPROXIMATE: u8 = 4;
/// Refused by the observed placement: `REFUSED` plus the refusal's index
/// ([`super::observed::Refusal::index`]: the reason, with the capacity sub-code).
pub(crate) const REFUSED: u8 = 8;
/// A start that could not be placed, with no reason of its own (cancelled, torn down).
const UNMAPPED: &str = "recording start could not be mapped by the input clock worker";
/// How long a placement waits, from the first service that sees the start Started, before it
/// commits what it has ([`super::observed::WAIT_NS`]), as the audio side waits a second for the
/// output clock.
pub(crate) const WAIT_NS: u64 = super::observed::WAIT_NS;

struct Shared {
    state: AtomicU8,
    frame: AtomicU64,
    /// The press's input frame (`NO_PRESS`: none), and the history generation of a fallback frame
    /// (`CLOCK`: placed by the input clock). Stored before the state that publishes them.
    press: AtomicU64,
    press_generation: AtomicU64,
    /// Test builds: the placing start and the placement of the newest service, for replays that
    /// print the worker's own state.
    #[cfg(test)]
    placing: std::sync::Mutex<(Option<Start>, Option<Placement>)>,
}

const NO_PRESS: u64 = u64::MAX;
const CLOCK: u64 = u64::MAX;

pub(crate) struct Mapping {
    start: Reader,
    input: ClockKey,
    shared: Arc<Shared>,
    /// The start's observed placement, from the first service that sees it Started (its deadline
    /// is set there, before any branch).
    placing: Option<Start>,
    /// The boundaries of a recording kept over its master's restarts, for the worker to take over with this start.
    edges: Option<super::edges::EdgeTimer>,
}

/// Where the press of a punch in on the fly lies on the input (ADR 0073 rule 3.13), placed with its
/// latch: on the latch's own observed line (an Exact or Estimated observed start), or, where the
/// latch fell back to its duplex ordinal, at the press's own committed fallback frame, which names
/// the input history generation it was read from. An Unplaced start publishes no press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressFrame {
    Clock(u64),
    Fallback(super::PressFallback),
}

pub(crate) struct InputStart {
    shared: Arc<Shared>,
    finished: Option<Arc<AtomicBool>>,
}

pub(crate) fn pair(start: Reader, input: ClockKey) -> (Mapping, InputStart) {
    let shared = Arc::new(Shared {
        state: AtomicU8::new(PENDING),
        frame: AtomicU64::new(0),
        press: AtomicU64::new(NO_PRESS),
        press_generation: AtomicU64::new(CLOCK),
        #[cfg(test)]
        placing: std::sync::Mutex::new((None, None)),
    });
    (Mapping { start, input, shared: Arc::clone(&shared), placing: None, edges: None }, InputStart { shared, finished: None })
}

impl Mapping {
    /// The worker answers for this recording's boundaries too.
    pub(crate) fn with_edges(mut self, edges: super::edges::EdgeTimer) -> Self {
        self.edges = Some(edges);
        self
    }

    pub(crate) fn take_edges(&mut self) -> Option<super::edges::EdgeTimer> {
        self.edges.take()
    }

    /// Called by the clock worker after each drain, never by the audio callback or disk writer,
    /// with the input generation's observation history and the step's host time. Returns true
    /// after the one immutable result has been published.
    pub(crate) fn service(&mut self, history: Option<&History>, now: Option<u64>) -> bool {
        if self.shared.state.load(Ordering::Acquire) != PENDING {
            return true;
        }
        let point = match self.start.status() {
            Status::Pending | Status::CountingIn | Status::Waiting => return false,
            Status::Started(point) => point,
            Status::Failed(_) | Status::Cancelled => {
                self.shared.state.store(FAILED, Ordering::Release);
                return true;
            }
        };
        // One history per input generation: none of this input's (never in production, where every
        // input lane keeps one) leaves no usable timing.
        let Some(history) = history.filter(|history| history.key() == self.input) else {
            self.refuse(Refusal::NoTiming);
            return true;
        };
        let start = &self.start;
        let placing = self.placing.get_or_insert_with(|| {
            // The ordinal and the first frame of its originating block, as the latch recorded them;
            // none without both (a separate input, or a paired one whose capture does not precede
            // its render, publishes no input position).
            let frame = start.fallback().and_then(|fallback| fallback.input_frame);
            let ordinal = frame.zip(start.duplex_origin()).map(|(frame, origin)| Ordinal { frame, origin });
            Start::new(point.host_ns, ordinal, now)
        });
        let placement = placing.step(history, now);
        #[cfg(test)]
        {
            *self.shared.placing.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = (Some(*placing), Some(placement));
        }
        // The press of a punch in on the fly (ADR 0073 rule 3.13) on the latch's own line: the same
        // observed level and the same rounding as the latch (one timing source per take). Published
        // before the state that publishes the latch.
        let on_line = start.press().and_then(|p| placing.press_frame(history, p.host_ns)).map(PressFrame::Clock);
        match placement {
            Placement::Pending => return false,
            Placement::Exact(frame) => {
                // Logged where it is decided, as the other outcomes are: a take whose track is gone
                // by Stop has no summary to carry it.
                log::info!("recording start Exact from the audio input's own timing (agreed within 2 ms)");
                self.set_press(on_line);
                self.shared.frame.store(frame, Ordering::Relaxed);
                self.shared.state.store(READY, Ordering::Release);
            }
            Placement::Estimated { frame, basis: Basis::DuplexOrdinal } => {
                log::info!("recording start Estimated from the output device's count of input frames (the input's own timing gave no basis)");
                // The press by its own committed fallback, as the latch by its own ordinal (ADR 0073
                // rule 3.13; the duplex-ordinal path keeps its generation check in the writer).
                self.set_press(self.start.press().and_then(|p| p.fallback).map(PressFrame::Fallback));
                self.place_approximately(frame);
            }
            Placement::Estimated { frame, basis: Basis::Observed } => {
                log::info!("recording start Estimated from the audio input's own timing (steady, but not within 2 ms for Exact)");
                self.set_press(on_line);
                self.place_approximately(frame);
            }
            Placement::Refused(refusal) => self.refuse(refusal),
        }
        true
    }

    /// The history floor a pending start pins before each drain (the design's pin from `T` alone:
    /// a second and two windows back), until its observed decision commits; none for a zero `T`.
    pub(crate) fn pin_floor(&self) -> Option<u64> {
        if self.shared.state.load(Ordering::Acquire) != PENDING || self.placing.is_some_and(|placing| placing.observed().is_some()) {
            return None;
        }
        match self.start.status() {
            Status::Started(point) if point.host_ns != 0 => Some(point.host_ns.saturating_sub(WAIT_NS + 2 * super::observed::W_NS)),
            _ => None,
        }
    }

    fn set_press(&self, press: Option<PressFrame>) {
        let (frame, generation) = match press {
            None => (NO_PRESS, CLOCK),
            Some(PressFrame::Clock(frame)) => (frame, CLOCK),
            Some(PressFrame::Fallback(f)) => (f.frame, f.generation),
        };
        self.shared.press.store(frame, Ordering::Relaxed);
        self.shared.press_generation.store(generation, Ordering::Relaxed);
    }

    /// Publish the refusal whose index is `index` ([`super::observed::Refusal::index`]), as the
    /// observed placement does once it decides (tests of what a refusal does downstream).
    #[cfg(test)]
    pub(crate) fn refuse_for_test(&self, index: u8) {
        self.shared.state.store(REFUSED + index, Ordering::Release);
    }

    fn refuse(&self, refusal: Refusal) {
        log::warn!("recording start refused: {refusal:?}");
        self.shared.state.store(REFUSED + refusal.index(), Ordering::Release);
    }

    fn place_approximately(&self, frame: u64) {
        self.start.mark_approximate();
        self.shared.frame.store(frame, Ordering::Relaxed);
        self.shared.state.store(READY_APPROXIMATE, Ordering::Release);
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // Service failure, shutdown and abandoned queued requests cannot strand
        // a stopped disk writer waiting for an acknowledgment that will not come.
        let _ = self.shared.state.compare_exchange(PENDING, FAILED, Ordering::Release, Ordering::Relaxed);
    }
}

/// Main's read of a start's input frame (ADR 0073 amendment 2026-12-16): the same immutable
/// result [`InputStart::frame`] gives the take writer, once it is published.
#[derive(Clone)]
pub(crate) struct Placed {
    shared: Arc<Shared>,
}

impl Placed {
    /// The input frame placed at the latch, once the start is placed; None before, or when it
    /// could not be.
    pub(crate) fn frame(&self) -> Option<u64> {
        matches!(self.shared.state.load(Ordering::Acquire), READY | READY_APPROXIMATE).then(|| self.shared.frame.load(Ordering::Relaxed))
    }
}

impl InputStart {
    /// Main's view of this start's input frame.
    pub(crate) fn placed(&self) -> Placed {
        Placed { shared: Arc::clone(&self.shared) }
    }

    /// Test builds: the worker's placing start and its newest placement (None before the first
    /// service that saw the start Started).
    #[cfg(test)]
    pub(crate) fn placing_for_test(&self) -> (Option<Start>, Option<Placement>) {
        *self.shared.placing.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn with_lifetime(mut self, finished: Arc<AtomicBool>) -> Self {
        self.finished = Some(finished);
        self
    }
    /// A second handle on the same placement, for a watcher that only reads it (the recorder's
    /// pending notice); the take writer keeps the first.
    pub(crate) fn watch(&self) -> Self {
        Self { shared: Arc::clone(&self.shared), finished: self.finished.clone() }
    }
    /// The press's input frame, once the start is placed ([`InputStart::frame`] is `Some`); None
    /// for a start without a press, or one its latch's path could not place.
    pub(crate) fn press(&self) -> Option<PressFrame> {
        if !matches!(self.shared.state.load(Ordering::Acquire), READY | READY_APPROXIMATE) {
            return None;
        }
        let frame = self.shared.press.load(Ordering::Relaxed);
        let generation = self.shared.press_generation.load(Ordering::Relaxed);
        (frame != NO_PRESS).then_some(match generation {
            CLOCK => PressFrame::Clock(frame),
            generation => PressFrame::Fallback(super::PressFallback { generation, frame }),
        })
    }

    pub(crate) fn frame(&self) -> Result<Option<u64>, &'static str> {
        let mut state = self.shared.state.load(Ordering::Acquire);
        if state == PENDING && self.finished.as_ref().is_some_and(|finished| finished.load(Ordering::Acquire)) {
            // Completion may have published between the first read and worker
            // teardown. Its release precedes `finished`; revalidate once.
            state = self.shared.state.load(Ordering::Acquire);
            if state == PENDING {
                state = FAILED;
            }
        }
        match state {
            READY | READY_APPROXIMATE => Ok(Some(self.shared.frame.load(Ordering::Relaxed))),
            PENDING => Ok(None),
            code => Err(refusal_text(code).unwrap_or(UNMAPPED)),
        }
    }
}

/// The error text of a shared-state refusal code (`REFUSED` plus the refusal's index).
pub(crate) fn refusal_text(code: u8) -> Option<&'static str> {
    use super::{
        INPUT_HISTORY_FULL, INPUT_NO_TIMING, INPUT_NOT_CAPTURING, INPUT_SILENT, INPUT_TIMING_CHANGED, INPUT_TIMING_UNAVAILABLE, INPUT_TIMING_UNSTABLE,
    };
    Some(match code.checked_sub(REFUSED)? {
        0 => INPUT_TIMING_UNSTABLE,
        1 => INPUT_TIMING_CHANGED,
        2 => INPUT_NOT_CAPTURING,
        3 => INPUT_SILENT,
        4 => INPUT_NO_TIMING,
        5 => INPUT_HISTORY_FULL,
        6 | 7 => INPUT_TIMING_UNAVAILABLE,
        _ => return None,
    })
}
