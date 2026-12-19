//! Test hook (ADR 0073 amendment 2026-12-13, test 8.1): the writes a punch take's real
//! [`TakeWriter`] makes, in order, captured at its write-boundary seam, so that a crash enumeration
//! can rebuild every prefix of what reached the file (each write whole, or torn inside it) from the
//! recorder's own header, descriptor and audio bytes rather than from a hand-built fixture.

use super::press::{PassOrigin, PressDecision};
use super::take_writer::TakeWriter;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use transit_model::TrackId;

/// One write call the take file received: where it began and its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteCall {
    pub at: u64,
    pub bytes: Vec<u8>,
}

/// What the writer does next, in the order its thread does it for a punch take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The finalized descriptor (`decision`), before any audio.
    Publish,
    /// `n` frames of audio, every channel's sample from `sample(frame, channel)`.
    Audio(u64),
    /// A header rewrite (the periodic one, or the last one at Stop).
    Header,
}

/// The take file as a write log: every call recorded, nothing on disk.
struct Log {
    at: u64,
    len: u64,
    calls: Arc<Mutex<Vec<WriteCall>>>,
}

impl Write for Log {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(WriteCall { at: self.at, bytes: buf.to_vec() });
        self.at += buf.len() as u64;
        self.len = self.len.max(self.at);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Log {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.at.checked_add_signed(d),
        };
        self.at = at.ok_or_else(|| std::io::Error::other("a seek before the file's start"))?;
        Ok(self.at)
    }
}

/// A punch take as the writer creates it: take `member` of the pass `origin`, on `track`,
/// `channels` wide at `file_rate`, its descriptor finalized from `decision`.
#[derive(Debug, Clone, Copy)]
pub struct PunchTake {
    pub track: TrackId,
    pub channels: usize,
    pub file_rate: u32,
    pub member: u32,
    pub origin: PassOrigin,
    pub decision: PressDecision,
}

/// The writes the real writer makes for `take` and `steps`, in order; channel `c` of file frame
/// `f` is `sample(f, c)`. Err: the writer's own failure text (a step it refused).
pub fn punch_take_writes(take: &PunchTake, steps: &[Step], sample: impl Fn(u64, usize) -> f32) -> Result<Vec<WriteCall>, String> {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let file = Box::new(Log { at: 0, len: 0, calls: calls.clone() });
    let inputs: Vec<usize> = (0..take.channels).collect();
    let channels = take.channels;
    let mut w = TakeWriter::create_in(take.track, inputs, PathBuf::from("take.wav"), take.file_rate, file, Some((take.member, take.origin)))?;
    let mut at = 0u64;
    for step in steps {
        match *step {
            Step::Publish => {
                w.publish(&take.decision);
            }
            Step::Audio(n) => {
                let block: Vec<f32> = (at..at + n).flat_map(|f| (0..channels).map(move |c| (f, c))).map(|(f, c)| sample(f, c)).collect();
                w.write(&block, channels);
                at += n;
            }
            Step::Header => w.write_header(),
        }
        if let Some(e) = w.error.take() {
            return Err(e);
        }
    }
    drop(w);
    Ok(std::mem::take(&mut *calls.lock().unwrap_or_else(PoisonError::into_inner)))
}
