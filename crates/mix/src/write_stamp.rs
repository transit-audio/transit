//! Write stamps: where a written automation point goes (ADR 0058, amendment 2026-12-10, #614,
//! section P.8).
//!
//! A write pass does not give its points a position. The snapshot that carries a hand value also
//! names the lanes the pass is writing (`Mixer::writing`) under a step number
//! (`Session::write_serial`). When the mix adopts a snapshot with a new number, the first block it
//! renders while playing reports, for each named lane, **the read position of that lane's stage at
//! the block's first sample** (the sample where the new value took effect) through one ring of
//! [`WRITE_STAMPS`] reports. The interface writes each point at its report; a report that does not
//! fit is dropped and counted, and its point is not written (limit L9).
//!
//! Installment A1 reports the lanes whose reads it moved: Volume, the trim lane and Mute. The
//! fader stage reads them `Δ_f` behind ([`crate::strip::fader_offset`], recomputed here from the
//! same per-block quantities the stage used: the strip's latency this block and its input bus's
//! arrival); a master's level stage and a VCA's own lanes read at offset 0 (a VCA's lane is a
//! shared control, stamped with no offset, P.9). Every other lane kind keeps the interface's stamp
//! until its installment moves its reads.
//!
//! Threads. The ring is made on the control thread ([`MixEngine::write_stamps`]); the audio thread
//! (the thread that calls [`MixEngine::render_active`]) is its only producer, and pushes without
//! waiting, allocating or locking; the render workers never touch it. The consumer, [`WriteStamps`],
//! belongs to the control or interface thread. The dropped count is one relaxed atomic.
//!
//! Stop. The engine counts each time it goes from a playing block to a stopped one
//! ([`WriteStamps::stops`]), after every report of the playing blocks is in the ring: an interface
//! that sees the count move past the value it had while playing has every report that will ever
//! come for that pass in the ring, and drains them before it ends the pass.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// The reports the ring holds before the interface reads them (P.8).
pub const WRITE_STAMPS: usize = 1024;

/// A lane installment A1 stamps at application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StampLane {
    Volume,
    /// The track trim lane (`AutoParam::Plugin { slot: 255, param: "trim" }`).
    Trim,
    Mute,
}

impl StampLane {
    /// The lane `p` names, when the mix stamps it at application.
    #[must_use]
    pub fn of(p: &AutoParam) -> Option<StampLane> {
        match p {
            AutoParam::Volume => Some(StampLane::Volume),
            AutoParam::Mute => Some(StampLane::Mute),
            p if p.is_trim_lane() => Some(StampLane::Trim),
            _ => None,
        }
    }

    /// The lane's parameter.
    #[must_use]
    pub fn param(self) -> AutoParam {
        match self {
            StampLane::Volume => AutoParam::Volume,
            StampLane::Mute => AutoParam::Mute,
            StampLane::Trim => AutoParam::Plugin { slot: u8::MAX, param: "trim".into() },
        }
    }
}

/// One report: the lane `lane` of `track`, named by the snapshot of step `serial`, first took that
/// snapshot's value at read position `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteStamp {
    pub serial: u64,
    pub track: TrackId,
    pub lane: StampLane,
    pub at: Samples,
}

impl WriteStamp {
    /// A report of `lane` of `track` under step `serial`, at `at`.
    #[must_use]
    pub fn applied(serial: u64, track: TrackId, lane: StampLane, at: Samples) -> WriteStamp {
        WriteStamp { serial, track, lane, at }
    }
}

/// The consumer of an engine's write stamps (control or interface thread).
pub struct WriteStamps {
    rx: rtrb::Consumer<WriteStamp>,
    dropped: Arc<AtomicU64>,
    stops: Arc<AtomicU64>,
}

impl WriteStamps {
    /// Moves every report that has arrived into `out`, oldest first.
    pub fn drain(&mut self, out: &mut Vec<WriteStamp>) {
        while let Ok(x) = self.rx.pop() {
            out.push(x);
        }
    }

    /// Reports dropped so far because the ring was full (never reset).
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// The times the engine went from playing to stopped (never reset). Every report of a block
    /// rendered before such a stop is in the ring once the count shows it.
    #[must_use]
    pub fn stops(&self) -> u64 {
        self.stops.load(Ordering::Acquire)
    }
}

/// The producer side, kept by the engine.
pub(crate) struct StampWriter {
    tx: rtrb::Producer<WriteStamp>,
    dropped: Arc<AtomicU64>,
    stops: Arc<AtomicU64>,
    /// The last block rendered was playing.
    playing: bool,
    /// The step number of the last adopted snapshot.
    serial: u64,
    /// A snapshot with a new step number was adopted and has not rendered a playing block yet.
    due: bool,
}

impl StampWriter {
    /// The ring and its consumer (control thread: allocates).
    pub(crate) fn new() -> (StampWriter, WriteStamps) {
        let (tx, rx) = rtrb::RingBuffer::new(WRITE_STAMPS);
        let dropped = Arc::new(AtomicU64::new(0));
        let stops = Arc::new(AtomicU64::new(0));
        let writer = StampWriter { tx, dropped: Arc::clone(&dropped), stops: Arc::clone(&stops), playing: false, serial: 0, due: false };
        (writer, WriteStamps { rx, dropped, stops })
    }

    /// Audio thread, at adoption: the adopted snapshot's step number. A new nonzero number is due a
    /// report at its first rendered block; a snapshot replaced before rendering a sample took no
    /// effect and reports nothing.
    pub(crate) fn adopted(&mut self, serial: u64) {
        if serial != self.serial {
            self.serial = serial;
            self.due = serial != 0;
        }
    }

    /// Audio thread, after every block of samples (after its report): the first stopped block after
    /// a playing one counts a stop, released after the playing blocks' reports.
    pub(crate) fn rendered(&mut self, stopped: bool) {
        if stopped && self.playing {
            self.stops.fetch_add(1, Ordering::Release);
        }
        self.playing = !stopped;
    }

    /// Whether the next block reports.
    pub(crate) fn due(&self) -> bool {
        self.due
    }

    /// Audio thread, after a block of `frames` at render position `pos` (first ordinal `ordinal`)
    /// rendered `strips`: the due report of each named lane, at its stage's read position at the
    /// block's first sample. Stopped, nothing is reported (P.8: "Stopped, nothing is written").
    pub(crate) fn report<'a>(&mut self, at: ReportAt<'_>, strips: impl Iterator<Item = &'a Strip> + Clone) {
        if at.frames == 0 {
            return;
        }
        self.due = false;
        if at.stopped {
            return;
        }
        let s = at.session;
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| !t.mixer.writing.is_empty()) {
            let delta = match t.kind {
                TrackKind::Master | TrackKind::Vca => 0,
                _ => strips.clone().find(|st| usize::from(st.track) == i).map_or(0, |st| crate::strip::fader_offset(t, st, at.busses, s, false)),
            };
            let x = crate::read_pos::Reads::new(at.history, at.ordinal, at.pos, delta, false).at(0);
            for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
                if self.tx.push(WriteStamp { serial: self.serial, track: t.id, lane, at: x }).is_err() {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

/// What a report reads of the block just rendered.
pub(crate) struct ReportAt<'a> {
    pub(crate) session: &'a Session,
    pub(crate) busses: &'a BusTable,
    pub(crate) history: &'a crate::read_pos::History,
    pub(crate) ordinal: i64,
    pub(crate) pos: Samples,
    pub(crate) frames: usize,
    pub(crate) stopped: bool,
}

impl MixEngine {
    /// The consumer of this engine's write stamps (P.8), made on the control thread before the
    /// engine goes to the audio thread. A second call replaces the ring: the earlier consumer
    /// receives nothing more.
    pub fn write_stamps(&mut self) -> WriteStamps {
        let (writer, reader) = StampWriter::new();
        self.stamps = Some(writer);
        reader
    }
}

#[cfg(test)]
#[path = "write_stamp_tests.rs"]
mod tests;
