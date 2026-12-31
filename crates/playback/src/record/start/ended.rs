//! Where following an external clock ended a recording (#940): the audio callback stops followed
//! playback under a pass (the master stopped or started again, its clock was lost, or it went away),
//! and playback may run again, somewhere else, before the host looks. The place it stopped at is told
//! to the host here, once per ticket, whatever playback does next.
//!
//! One word per ticket decides, by compare-and-swap: Main opens it with the ticket; the callback ends
//! it, or Main settles it, whichever comes first; neither is undone. The fields are written only while
//! the word is open and read only once it says ended, so no read ever overlaps a write.

use super::{Publisher, Reader, Ticket};
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicU64, Ordering};
use transit_time::Samples;

/// The word is a ticket's sequence with one of these in the bits a sequence leaves free.
const OPEN: u64 = 1;
const ENDED: u64 = 2;
const SETTLED: u64 = 3;

/// Why the callback ended a recording.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum EndCause {
    /// The master stopped.
    #[default]
    Stopped,
    /// The master started or continued again: playback goes on at another place.
    Restarted,
    /// No Clock came from the master for a beat.
    ClockLost,
    /// The master is no longer followed: it went away, or the host stopped following it.
    SourceGone,
}

/// Where the callback ended a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassEnd {
    /// The output-device frame it ended at, the first that is not the recording's.
    pub output_frame: u64,
    /// The session sample playback had reached there, on the followed clock.
    pub sample: Samples,
    pub cause: EndCause,
}

#[derive(Default)]
pub(super) struct End {
    word: AtomicU64,
    frame: AtomicU64,
    sample: AtomicI64,
    cause: AtomicU8,
    /// How far the pass had come at the callback's last block ([`Publisher::pass_reached`]).
    reached_frame: AtomicU64,
    reached_sample: AtomicI64,
}

impl End {
    /// Main, with the ticket `sequence`, before its start is published. The pass before it was finalized.
    pub(super) fn open(&self, sequence: u64) {
        self.word.store(sequence | OPEN, Ordering::Release);
    }

    fn read(&self) -> PassEnd {
        PassEnd {
            output_frame: self.frame.load(Ordering::Relaxed),
            sample: self.sample.load(Ordering::Relaxed),
            cause: match self.cause.load(Ordering::Relaxed) {
                0 => EndCause::Stopped,
                1 => EndCause::Restarted,
                2 => EndCause::ClockLost,
                _ => EndCause::SourceGone,
            },
        }
    }
}

impl Publisher {
    /// The callback ends the pass of `ticket` at `end`, before it changes the transport or publishes
    /// that playback stopped. False, with nothing written, when the pass has ended already, is settled,
    /// or is not the current one. A few loads and stores and one swap, tried once.
    pub fn end_pass(&self, ticket: Ticket, end: PassEnd) -> bool {
        let (cell, open) = (&self.shared.end, ticket.sequence | OPEN);
        if ticket.engine != self.shared.engine || cell.word.load(Ordering::Acquire) != open {
            return false;
        }
        cell.frame.store(end.output_frame, Ordering::Relaxed);
        cell.sample.store(end.sample, Ordering::Relaxed);
        cell.cause.store(end.cause as u8, Ordering::Relaxed);
        cell.word.compare_exchange(open, ticket.sequence | ENDED, Ordering::Release, Ordering::Relaxed).is_ok()
    }
}

impl Publisher {
    /// The pass of `ticket` goes on at output frame `frame`, where playback is at the session sample
    /// `sample` on the followed clock: it has not ended before there. Each block; one load, two stores.
    pub fn pass_reached(&self, ticket: Ticket, frame: u64, sample: Samples) {
        let cell = &self.shared.end;
        if ticket.engine == self.shared.engine && cell.word.load(Ordering::Acquire) == ticket.sequence | OPEN {
            cell.reached_sample.store(sample, Ordering::Relaxed);
            cell.reached_frame.store(frame, Ordering::Release);
        }
    }
}

impl Reader {
    /// An output frame and a session sample this ticket's pass, latched at output frame `latch`, had not ended before.
    /// Each is one the callback told, the sample perhaps of a later block than the frame; whatever ends
    /// the pass, and whenever that is seen, it is at or past both. `None` before the pass has gone on.
    pub fn reached(&self, latch: u64) -> Option<(u64, Samples)> {
        let cell = &self.shared.end;
        // Frames only grow, so one past the latch is this pass's, and so is the sample stored before it.
        let frame = cell.reached_frame.load(Ordering::Acquire);
        let sample = cell.reached_sample.load(Ordering::Relaxed);
        (frame > latch).then_some((frame, sample))
    }

    /// Where the callback ended this ticket's pass, when it has.
    pub fn ended(&self) -> Option<PassEnd> {
        let cell = &self.shared.end;
        (cell.word.load(Ordering::Acquire) == self.ticket.sequence | ENDED).then(|| cell.read())
    }

    /// [`Self::ended`], for good: a pass the callback has not ended yet is no longer ended by it. Main
    /// only, when it places the take, once the take's files are closed: nothing in them is then after an
    /// end that comes later.
    pub fn settle_end(&self) -> Option<PassEnd> {
        let (cell, sequence) = (&self.shared.end, self.ticket.sequence);
        let _ = cell.word.compare_exchange(sequence | OPEN, sequence | SETTLED, Ordering::AcqRel, Ordering::Acquire);
        self.ended()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::super::pair;
    use super::*;
    use transit_mix::EngineEpoch;

    fn at(output_frame: u64) -> PassEnd {
        PassEnd { output_frame, sample: output_frame as i64 * 2, cause: EndCause::Restarted }
    }

    /// Whichever comes first, the callback's end or the host's settling, decides, and it stays decided.
    #[test]
    fn the_first_of_the_callbacks_end_and_the_hosts_settling_decides() {
        let (mut control, publisher) = pair(EngineEpoch(1));
        let reader = control.prepare().unwrap();
        assert_eq!(reader.ended(), None, "open");
        assert!(publisher.end_pass(reader.ticket(), at(500)));
        assert_eq!((reader.ended(), reader.settle_end(), reader.settle_end()), (Some(at(500)), Some(at(500)), Some(at(500))));

        let reader = control.prepare().unwrap();
        assert_eq!((reader.settle_end(), publisher.end_pass(reader.ticket(), at(600))), (None, false), "settled before the end");
        assert_eq!((reader.ended(), reader.settle_end()), (None, None));
    }

    /// The first end of a pass stands, and an end of an earlier pass never reaches a later one.
    #[test]
    fn a_second_end_or_another_passes_end_changes_nothing() {
        let (mut control, publisher) = pair(EngineEpoch(1));
        let first = control.prepare().unwrap();
        assert!(publisher.end_pass(first.ticket(), at(500)));
        assert!(!publisher.end_pass(first.ticket(), at(900)));
        assert_eq!(first.ended(), Some(at(500)));

        let second = control.prepare().unwrap();
        assert_eq!((first.ended(), second.ended()), (None, None), "the next ticket is open");
        assert!(!publisher.end_pass(first.ticket(), at(900)), "the pass before");
        assert_eq!(second.settle_end(), None);
        let other = pair(EngineEpoch(2)).0.prepare().unwrap();
        assert!(!publisher.end_pass(other.ticket(), at(900)), "another runtime's ticket");
    }

    /// How far a pass has come is its own, from the latch on, and stops where the pass does.
    #[test]
    fn how_far_a_pass_has_come_is_never_another_passes_and_never_past_its_end() {
        let (mut control, publisher) = pair(EngineEpoch(1));
        let first = control.prepare().unwrap();
        assert_eq!(first.reached(0), None);
        publisher.pass_reached(first.ticket(), 100, 100);
        assert_eq!(first.reached(100), None, "at its latch");
        publisher.pass_reached(first.ticket(), 400, 800);
        assert_eq!(first.reached(100), Some((400, 800)));
        assert!(publisher.end_pass(first.ticket(), at(500)));
        publisher.pass_reached(first.ticket(), 600, 1_200);
        assert_eq!(first.reached(100), Some((400, 800)), "ended at 500");

        let second = control.prepare().unwrap();
        assert_eq!(second.reached(900), None, "the pass before it");
        publisher.pass_reached(first.ticket(), 950, 950);
        assert_eq!(second.reached(900), None, "a late word of the pass before it");
    }

    /// The end is whole however the host's look falls beside it: every step of the callback's write
    /// with a look, and with a settling, before it.
    #[test]
    fn a_look_between_the_callbacks_stores_sees_the_whole_end_or_none() {
        for looked_at in 0..4 {
            for settles in [false, true] {
                let (mut control, publisher) = pair(EngineEpoch(1));
                let reader = control.prepare().unwrap();
                let (cell, end, sequence) = (&publisher.shared.end, at(700), reader.ticket.sequence);
                let look = |n| {
                    if n == looked_at {
                        assert_eq!(if settles { reader.settle_end() } else { reader.ended() }, None, "before store {n}");
                    }
                };
                look(0);
                cell.frame.store(end.output_frame, Ordering::Relaxed);
                look(1);
                cell.sample.store(end.sample, Ordering::Relaxed);
                look(2);
                cell.cause.store(end.cause as u8, Ordering::Relaxed);
                look(3);
                let won = cell.word.compare_exchange(sequence | OPEN, sequence | ENDED, Ordering::Release, Ordering::Relaxed).is_ok();
                assert_eq!((won, reader.ended()), if settles { (false, None) } else { (true, Some(end)) });
            }
        }
    }

    /// On two threads: a host that sees playback stopped sees the end before it, whole.
    #[test]
    fn a_host_that_sees_playback_stopped_sees_where_the_pass_ended() {
        use std::sync::atomic::AtomicBool;
        for round in 1..500 {
            let (mut control, publisher) = pair(EngineEpoch(1));
            let (reader, playing) = (control.prepare().unwrap(), AtomicBool::new(true));
            let ticket = reader.ticket();
            std::thread::scope(|s| {
                s.spawn(|| {
                    assert!(publisher.end_pass(ticket, at(round)));
                    playing.store(false, Ordering::Release);
                });
                while playing.load(Ordering::Acquire) {
                    std::hint::spin_loop();
                }
                assert_eq!(reader.settle_end(), Some(at(round)));
            });
        }
    }
}
