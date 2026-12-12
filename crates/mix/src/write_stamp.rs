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
//! Holds, jumps and Stop (review of A1). Every lane a snapshot names reports at each new step,
//! moved or not, so a lane held still is reported wherever another lane moves. Wherever a named
//! lane's reads jump (a loop wrap or a Locate reaching its stage), it reports where its reads ended
//! ([`StampKind::End`]) and where they go on ([`StampKind::Start`]); at the first stopped block after
//! playing, where they ended, then one [`StampKind::Stopped`] carrying the step in force. So the
//! interface writes a hold's end at a real read, never at a guessed one. A read before the first
//! sample played since Play is flagged `lead_in`.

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

/// What a report says (P.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampKind {
    /// The lane first took the value of the snapshot of step `serial` at `at` (the first sample
    /// rendered under it). Every lane the snapshot names reports, moved or not.
    Applied,
    /// The lane's stage read `at` last before a jump reached it (a loop wrap or a Locate) or before
    /// the mix stopped: the value in force there held through `at`.
    End,
    /// After a jump the lane's stage reads on from `at` with the value in force.
    Start,
    /// The mix stopped playing under the snapshot of step `serial` (`track`, `lane` and `at` carry
    /// nothing). Every report of the play is in the ring before it.
    Stopped,
}

/// One report of the lane `lane` of `track`, named by the snapshot of step `serial`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteStamp {
    pub serial: u64,
    pub track: TrackId,
    pub lane: StampLane,
    pub at: Samples,
    pub kind: StampKind,
    /// The read lies before the first sample played since Play (the backward extension of the
    /// first piece, P.4): lead-in audio that never played.
    pub lead_in: bool,
}

impl WriteStamp {
    /// An [`StampKind::Applied`] report outside the lead-in.
    #[must_use]
    pub fn applied(serial: u64, track: TrackId, lane: StampLane, at: Samples) -> WriteStamp {
        WriteStamp { serial, track, lane, at, kind: StampKind::Applied, lead_in: false }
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
    /// The last block rendered was playing (the stop counter's state).
    counted: bool,
    /// The last block rendered was playing.
    playing: bool,
    /// The step number of the last adopted snapshot.
    serial: u64,
    /// A snapshot with a new step number was adopted and has not rendered a playing block yet.
    due: bool,
    /// The last playing block's last read of every named lane: its [`StampKind::End`] reports if the
    /// next block is stopped (preallocated; the history is gone by then).
    ends: Vec<WriteStamp>,
}

impl StampWriter {
    /// The ring and its consumer (control thread: allocates).
    pub(crate) fn new() -> (StampWriter, WriteStamps) {
        let (tx, rx) = rtrb::RingBuffer::new(WRITE_STAMPS);
        let dropped = Arc::new(AtomicU64::new(0));
        let stops = Arc::new(AtomicU64::new(0));
        let writer = StampWriter {
            tx,
            dropped: Arc::clone(&dropped),
            stops: Arc::clone(&stops),
            counted: false,
            playing: false,
            serial: 0,
            due: false,
            ends: Vec::with_capacity(WRITE_STAMPS),
        };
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
        if stopped && self.counted {
            self.stops.fetch_add(1, Ordering::Release);
        }
        self.counted = !stopped;
    }

    fn push(&mut self, x: WriteStamp) {
        if self.tx.push(x).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Audio thread, after every block of `frames` at render position `pos` (first ordinal
    /// `ordinal`) rendered `strips`. For each lane the snapshot names, at its stage's read
    /// positions: the [`StampKind::Applied`] report at the block's first sample when a new step is
    /// due, and an [`StampKind::End`] and [`StampKind::Start`] pair wherever the reads jump. At the
    /// first stopped block after playing, the last reads of the last playing block as
    /// [`StampKind::End`] and one [`StampKind::Stopped`]. Stopped otherwise, nothing (P.8:
    /// "Stopped, nothing is written").
    pub(crate) fn report<'a>(&mut self, at: ReportAt<'_>, strips: impl Iterator<Item = &'a Strip>) {
        if at.frames == 0 {
            return;
        }
        if at.stopped {
            self.due = false;
            if std::mem::replace(&mut self.playing, false) {
                for k in 0..self.ends.len() {
                    let x = self.ends[k];
                    self.push(x);
                }
                self.ends.clear();
                let (serial, track) = (self.serial, TrackId(0));
                self.push(WriteStamp { serial, track, lane: StampLane::Volume, at: 0, kind: StampKind::Stopped, lead_in: false });
            }
            return;
        }
        self.playing = true;
        let due = std::mem::replace(&mut self.due, false);
        self.ends.clear();
        let s = at.session;
        for st in strips {
            let Some(t) = s.tracks.get(usize::from(st.track)).filter(|t| !t.mixer.writing.is_empty() && !matches!(t.kind, TrackKind::Master | TrackKind::Vca)) else {
                continue;
            };
            self.lanes(&at, t, crate::strip::fader_offset(t, st, at.busses, s, false), due);
        }
        // A master's level stage and a VCA's own lanes read at offset 0 (P.9).
        for t in s.tracks.iter().filter(|t| !t.mixer.writing.is_empty() && matches!(t.kind, TrackKind::Master | TrackKind::Vca)) {
            self.lanes(&at, t, 0, due);
        }
    }

    /// One track's named lanes over the block, its stage `delta` behind.
    fn lanes(&mut self, at: &ReportAt<'_>, t: &Track, delta: usize, due: bool) {
        use crate::read_pos::Reads;
        let reads = Reads::new(at.history, at.ordinal, at.pos, delta, false);
        let k = at.ordinal.saturating_sub(i64::try_from(delta).unwrap_or(i64::MAX));
        let lead = |i: usize| k.saturating_add(i64::try_from(i).unwrap_or(i64::MAX)) < 0;
        // The read just before the block, for a jump at its first sample.
        let before = Reads::new(at.history, at.ordinal, at.pos, delta.saturating_add(1), false).at(0);
        let serial = self.serial;
        let mut i = 0;
        let mut prev = before;
        let mut prev_lead = k.saturating_sub(1) < 0;
        loop {
            let (x, end) = reads.segment(i, at.frames);
            if x != prev.saturating_add(1) {
                for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
                    self.push(WriteStamp { serial, track: t.id, lane, at: prev, kind: StampKind::End, lead_in: prev_lead });
                    self.push(WriteStamp { serial, track: t.id, lane, at: x, kind: StampKind::Start, lead_in: lead(i) });
                }
            }
            if i == 0 && due {
                for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
                    self.push(WriteStamp { serial, track: t.id, lane, at: x, kind: StampKind::Applied, lead_in: lead(0) });
                }
            }
            if end >= at.frames {
                break;
            }
            prev = reads.at(end - 1);
            prev_lead = lead(end - 1);
            i = end;
        }
        let last = reads.at(at.frames - 1);
        for lane in t.mixer.writing.iter().filter_map(StampLane::of) {
            if self.ends.len() < self.ends.capacity() {
                self.ends.push(WriteStamp { serial, track: t.id, lane, at: last, kind: StampKind::End, lead_in: lead(at.frames - 1) });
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
