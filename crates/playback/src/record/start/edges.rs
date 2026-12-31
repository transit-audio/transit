//! The input frames heard as playback stopped and started again under a recording (#940), where the input is a
//! device of its own. Two clocks do not run alike, so no count of output frames tells them after the start:
//! each boundary is placed as the recording's start is ([`super::observed::Start`]), from what the input's own
//! callbacks said of its timing. The clock worker keeps that and decides here; the thread that writes the take
//! asks and is answered. The host has no part in it.
//!
//! Work and memory are bounded: both rings hold every boundary a recording can have, and at most [`AT_ONCE`]
//! are looked at in one step of the worker.
use super::observed::{History, Placement, Start, W_NS, WAIT_NS};
use crate::device_clock::ClockKey;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// How many boundaries the worker looks at in one step. Another waits until one of them is decided, a second at most.
const AT_ONCE: usize = 8;

/// A boundary of a part: its beginning, or its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Edge {
    pub(crate) part: u16,
    pub(crate) end: bool,
}

#[derive(Clone, Copy)]
struct Asked {
    edge: Edge,
    /// When its output frame is presented.
    host_ns: u64,
}

/// The answer for one boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Heard {
    pub(crate) edge: Edge,
    /// None: the input's timing gave no answer.
    pub(crate) input: Option<u64>,
    /// The timing was steady, but not within 2 ms.
    pub(crate) estimated: bool,
}

/// The worker's side.
pub(crate) struct EdgeTimer {
    input: ClockKey,
    asked: rtrb::Consumer<Asked>,
    told: rtrb::Producer<Heard>,
    pending: Vec<(Edge, u64, Start)>,
}

/// The side of the thread that writes the take.
pub(crate) struct EdgeAsker {
    asked: rtrb::Producer<Asked>,
    told: rtrb::Consumer<Heard>,
    /// Asked and not answered yet.
    waiting: Vec<Edge>,
    /// The worker is done, and answers nothing more.
    finished: Arc<AtomicBool>,
}

/// On Main. `edges`: how many boundaries a recording can have at most.
pub(crate) fn pair(input: ClockKey, edges: usize, finished: Arc<AtomicBool>) -> (EdgeTimer, EdgeAsker) {
    let ((asked, asked_rx), (told, told_rx)) = (rtrb::RingBuffer::new(edges), rtrb::RingBuffer::new(edges));
    let timer = EdgeTimer { input, asked: asked_rx, told, pending: Vec::with_capacity(AT_ONCE) };
    (timer, EdgeAsker { asked, told: told_rx, waiting: Vec::new(), finished })
}

impl EdgeTimer {
    /// Before a drain: takes what was asked, so that what decides it is kept ([`EdgeTimer::pin_floor`]).
    pub(crate) fn take_asked(&mut self, now: Option<u64>) {
        while self.pending.len() < AT_ONCE
            && let Ok(Asked { edge, host_ns }) = self.asked.pop()
        {
            self.pending.push((edge, host_ns, Start::new(host_ns, None, now)));
        }
    }

    /// The oldest host time the pending boundaries are decided from, as a pending start's.
    pub(crate) fn pin_floor(&self) -> Option<u64> {
        self.pending.iter().map(|(_, host_ns, _)| host_ns.saturating_sub(WAIT_NS + 2 * W_NS)).min()
    }

    /// After a drain: answers what is decided by now. True: nobody asks any more.
    pub(crate) fn service(&mut self, history: Option<&History>, now: Option<u64>) -> bool {
        let (input, told) = (self.input, &mut self.told);
        let history = history.filter(|history| history.key() == input);
        self.pending.retain_mut(|(edge, _, start)| {
            let (input, estimated) = match history.map(|history| start.step(history, now)) {
                Some(Placement::Pending) => return true,
                Some(Placement::Exact(frame)) => (Some(frame), false),
                Some(Placement::Estimated { frame, .. }) => (Some(frame), true),
                Some(Placement::Refused(why)) => {
                    log::warn!("the input's timing does not place the {} of part {}: {why:?}", if edge.end { "end" } else { "beginning" }, edge.part);
                    (None, false)
                }
                None => (None, false),
            };
            // It has room for every boundary there can be.
            let _ = told.push(Heard { edge: *edge, input, estimated });
            false
        });
        self.asked.is_abandoned() && self.asked.is_empty()
    }
}

impl EdgeAsker {
    /// `host_ns`: when the boundary's output frame is presented; none: the output's clock did not say, and so
    /// nothing says what was heard then.
    pub(crate) fn ask(&mut self, edge: Edge, host_ns: Option<u64>) -> Option<Heard> {
        let asked = host_ns.is_some_and(|host_ns| self.asked.push(Asked { edge, host_ns }).is_ok());
        if !asked {
            return Some(Heard { edge, input: None, estimated: false });
        }
        self.waiting.push(edge);
        None
    }

    /// The answers since the last call. Of a worker that is done every boundary it left open is answered too.
    pub(crate) fn answers(&mut self) -> Vec<Heard> {
        // Before the ring is emptied: what a worker told before it ended is not lost.
        let over = self.finished.load(Ordering::Acquire) || self.told.is_abandoned();
        let mut out: Vec<Heard> = std::iter::from_fn(|| self.told.pop().ok()).collect();
        self.waiting.retain(|edge| !out.iter().any(|heard| heard.edge == *edge));
        if over {
            out.extend(self.waiting.drain(..).map(|edge| Heard { edge, input: None, estimated: false }));
        }
        out
    }
}

#[cfg(test)]
#[path = "edges_tests.rs"]
mod tests;
