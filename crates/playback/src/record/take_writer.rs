//! One take's file on the writer thread: the 32-bit float WAV a take records into.

use super::{LIVE_BLOCK, LIVE_BLOCKS, LiveTake, loss};
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use transit_audio_io::take_origin;
use transit_model::TrackId;

/// Where a take's bytes go: its file, or in tests a double that records every write's offset and
/// length (the write-boundary seam of ADR 0073 test 8.1).
pub(super) trait TakeFile: Write + Seek + Send {}
impl<T: Write + Seek + Send> TakeFile for T {}

/// One take's file. After an error it stops writing; its header keeps covering what was written.
pub(super) struct TakeWriter {
    pub(super) id: TrackId,
    pub(super) inputs: Vec<usize>,
    pub(super) path: PathBuf,
    pub(super) file: Box<dyn TakeFile>,
    pub(super) rate: u32,
    pub(super) frames: u64,
    pub(super) error: Option<String>,
    /// Frames this file was to hold after its last one: the write that failed, and every later one.
    pub(super) missed: u64,
    pub(super) live: Arc<Mutex<LiveTake>>,
    /// The longest exact-zero stretch between signal so far (#184).
    pub(super) zeros: loss::ZeroRun,
    /// A punch take's `tlpl` descriptor (ADR 0073 amendment 2026-12-13, part 2); None for an
    /// ordinary take, whose bytes stay exactly as before the chunk existed.
    pub(super) origin: Option<Descriptor>,
}

/// A punch take's descriptor: reserved pending at creation, finalized once before the first audio
/// byte, never rewritten by header maintenance (part 2.6).
pub(super) struct Descriptor {
    pass: [u8; 16],
    member: u32,
    session_rate: u32,
    /// The payload as written last: pending, then final.
    payload: [u8; take_origin::PAYLOAD_LEN],
    /// The payload's offset in the file (fixed: the header's length never depends on its frames).
    at: u64,
    pub(super) state: Published,
}

/// Where a take's descriptor stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Published {
    /// Reserved: the creation header (whole, the payload pending) is not written yet.
    Reserving,
    Pending,
    Final,
    /// Its write failed: the take is failed and marked, its file kept (part 2.6).
    Failed,
}

impl TakeWriter {
    #[cfg(test)]
    pub(super) fn create(id: TrackId, inputs: Vec<usize>, path: PathBuf, rate: u32) -> Result<TakeWriter, String> {
        Self::create_origin(id, inputs, path, rate, None)
    }

    /// [`Self::create`]; a punch take under the press protocol (`origin`: its member index within
    /// the pass and the pass's identity) reserves its `tlpl` descriptor, pending.
    pub(super) fn create_origin(
        id: TrackId,
        inputs: Vec<usize>,
        path: PathBuf,
        rate: u32,
        origin: Option<(u32, super::press::PassOrigin)>,
    ) -> Result<TakeWriter, String> {
        let file = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| File::create_new(&path));
        let file = file.map_err(|e| format!("{}: {e}", path.display()))?;
        Self::create_in(id, inputs, path, rate, Box::new(file), origin)
    }

    /// [`Self::create`] into `file`, already created at `path`.
    pub(super) fn create_in(
        id: TrackId,
        inputs: Vec<usize>,
        path: PathBuf,
        rate: u32,
        file: Box<dyn TakeFile>,
        origin: Option<(u32, super::press::PassOrigin)>,
    ) -> Result<TakeWriter, String> {
        let origin = match origin {
            None => None,
            Some((member, o)) => {
                // The payload lies just before `data`'s chunk header, at a place no frame count moves.
                let header =
                    take_origin::wav_float_header(inputs.len(), rate, 0, &take_origin::pending()).map_err(|e| format!("{}: {e}", path.display()))?;
                let at = (header.len() - 8 - take_origin::PAYLOAD_LEN) as u64;
                let pass = o.pass.bits().to_le_bytes();
                Some(Descriptor { pass, member, session_rate: o.session_rate, payload: take_origin::pending(), at, state: Published::Reserving })
            }
        };
        let live = Arc::new(Mutex::new(vec![Vec::new(); inputs.len()]));
        let mut take = TakeWriter { id, inputs, path, file, rate, frames: 0, error: None, missed: 0, live, zeros: loss::ZeroRun::default(), origin };
        take.write_header();
        if let Some(d) = take.origin.as_mut() {
            d.state = Published::Pending;
        }
        take.error.take().map_or(Ok(take), Err)
    }

    /// Append this take's channels of `block` (interleaved, `channels` wide).
    pub(super) fn write(&mut self, block: &[f32], channels: usize) {
        let channels = channels.max(1);
        if self.error.is_some() {
            self.missed += (block.len() / channels) as u64;
            return;
        }
        if self.origin.as_ref().is_some_and(|d| d.state != Published::Final) {
            // Never an audio byte before the finalized descriptor (part 2.6): a writer defect,
            // reported; nothing is appended that recovery could place from a pending origin.
            self.missed += (block.len() / channels) as u64;
            return self.fail("audio arrived before the take's origin was written");
        }
        let bytes: Vec<u8> = block
            .chunks_exact(channels)
            .flat_map(|f| self.inputs.iter().flat_map(move |&i| f.get(i).copied().unwrap_or(0.0).to_le_bytes()))
            .collect();
        match self.file.write_all(&bytes) {
            Ok(()) => {
                self.summarize(block, channels);
                for (f, at) in block.chunks_exact(channels).zip(self.frames..) {
                    self.zeros.frame(at, self.inputs.iter().all(|&i| f.get(i).copied().unwrap_or(0.0) == 0.0));
                }
                self.frames += (block.len() / channels) as u64;
            }
            Err(e) => {
                self.missed += (block.len() / channels) as u64;
                self.fail(e);
            }
        }
    }

    /// Append `data`, already this take's own channels, interleaved ([`Self::read_back`]).
    pub(super) fn write_own(&mut self, data: &[f32]) {
        let own = (0..self.inputs.len()).collect();
        let inputs = std::mem::replace(&mut self.inputs, own);
        self.write(data, inputs.len());
        self.inputs = inputs;
    }

    /// `frames` frames of this file from its frame `from`, read from disk through a handle of its
    /// own (the writer's stands at the end). For a file without a take-origin descriptor.
    pub(super) fn read_back(&self, from: u64, frames: u64) -> Result<Vec<f32>, String> {
        let read = || -> std::io::Result<Vec<f32>> {
            let width = self.inputs.len() as u64 * 4;
            let header = transit_audio_io::wav_float_header(self.inputs.len(), self.rate, 0).map_err(std::io::Error::other)?.len() as u64;
            let mut bytes = vec![0; usize::try_from(frames * width).map_err(std::io::Error::other)?];
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(header + from * width))?;
            std::io::Read::read_exact(&mut file, &mut bytes)?;
            Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
        };
        read().map_err(|e| format!("could not be read back: {e}"))
    }

    /// Keep only the first `frames` frames: nothing is appended afterwards. The header is shortened
    /// first, so a crash in between leaves a file that reads as the shorter one.
    pub(super) fn cut(&mut self, frames: u64) {
        if frames >= self.frames {
            return;
        }
        self.frames = frames;
        self.write_header();
        let cut = || -> std::io::Result<()> {
            let header = transit_audio_io::wav_float_header(self.inputs.len(), self.rate, 0).map_err(std::io::Error::other)?.len() as u64;
            std::fs::OpenOptions::new().write(true).open(&self.path)?.set_len(header + frames * self.inputs.len() as u64 * 4)
        };
        if let Err(error) = cut() {
            log::warn!("recording: {}: what follows frame {frames} stays in the file, past its header's length: {error}", self.path.display());
        }
    }

    /// Add this take's channels of `block` to its live take.
    pub(super) fn summarize(&self, block: &[f32], channels: usize) {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        for (f, n) in block.chunks_exact(channels).zip(self.frames..) {
            let at = (n / LIVE_BLOCK as u64) as usize;
            for (blocks, &i) in live.iter_mut().zip(&self.inputs) {
                let v = f.get(i).copied().unwrap_or(0.0);
                match blocks.get_mut(at) {
                    Some(b) => *b = (b.0.min(v), b.1.max(v)),
                    None if at < LIVE_BLOCKS => blocks.push((v, v)),
                    None => {}
                }
            }
        }
    }

    /// Rewrite the header's size fields for the frames written so far. A punch take's descriptor
    /// bytes are skipped: after creation only the bytes before and after them are written.
    pub(super) fn write_header(&mut self) {
        let header = match &self.origin {
            None => transit_audio_io::wav_float_header(self.inputs.len(), self.rate, self.frames),
            Some(d) => take_origin::wav_float_header(self.inputs.len(), self.rate, self.frames, &d.payload),
        };
        let header = match header {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        let f = &mut self.file;
        let written = match self.origin.as_ref().filter(|d| d.state != Published::Reserving) {
            None => f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&header)),
            Some(d) => {
                let (at, after) = (d.at as usize, d.at as usize + take_origin::PAYLOAD_LEN);
                f.seek(SeekFrom::Start(0))
                    .and_then(|_| f.write_all(&header[..at]))
                    .and_then(|()| f.seek(SeekFrom::Start(after as u64)))
                    .and_then(|_| f.write_all(&header[after..]))
            }
        };
        if let Err(e) = written.and_then(|()| f.seek(SeekFrom::End(0))) {
            self.fail(e);
        }
    }

    /// Write a punch take's finalized descriptor at its reserved place, once, before its first
    /// audio byte (part 2.6). An ordinary take has none: true. False when the write failed: the
    /// take is failed (reported with the recording's I/O failure), its file kept, the descriptor
    /// left as the failed write left it (pending, or torn: unverified on recovery, never a zero).
    pub(super) fn publish(&mut self, decision: &super::press::PressDecision) -> bool {
        let (track, file_rate, frames) = (self.id.0, self.rate, self.frames);
        let Some(d) = self.origin.as_mut() else { return true };
        if d.state != Published::Pending {
            return d.state == Published::Final;
        }
        let payload = take_origin::TakeOrigin {
            flags: decision.flags,
            pass: d.pass,
            member: d.member,
            session_rate: d.session_rate,
            latch: decision.latch,
            lead_frames: decision.lead_frames,
            transport: decision.transport,
            latch_output_frame: decision.latch_output_frame,
            track,
            file_rate,
        }
        .encode();
        let f = &mut self.file;
        let written = if frames != 0 || self.error.is_some() {
            Err(std::io::Error::other("the take already failed or holds audio"))
        } else {
            f.seek(SeekFrom::Start(d.at)).and_then(|_| f.write_all(&payload)).and_then(|()| f.seek(SeekFrom::End(0))).map(|_| ())
        };
        match written {
            Ok(()) => {
                d.payload = payload;
                d.state = Published::Final;
                true
            }
            Err(e) => {
                d.state = Published::Failed;
                self.fail(format_args!("the take's origin could not be written: {e}"));
                false
            }
        }
    }

    /// Whether the file is kept even with no audio frame: its descriptor write failed (part 2.6:
    /// the partial file is kept and reported, never deleted).
    pub(super) fn kept_without_audio(&self) -> bool {
        self.origin.as_ref().is_some_and(|d| d.state == Published::Failed)
    }

    pub(super) fn fail(&mut self, e: impl std::fmt::Display) {
        self.error.get_or_insert_with(|| format!("{}: {e}", self.path.display()));
    }
}
