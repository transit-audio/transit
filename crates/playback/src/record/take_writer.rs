//! One take's file on the writer thread: the 32-bit float WAV a take records into.

use super::{LIVE_BLOCK, LIVE_BLOCKS, LiveTake, loss};
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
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
    pub(super) live: Arc<Mutex<LiveTake>>,
    /// The longest exact-zero stretch between signal so far (#184).
    pub(super) zeros: loss::ZeroRun,
}

impl TakeWriter {
    pub(super) fn create(id: TrackId, inputs: Vec<usize>, path: PathBuf, rate: u32) -> Result<TakeWriter, String> {
        let file = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| File::create_new(&path));
        let file = file.map_err(|e| format!("{}: {e}", path.display()))?;
        Self::create_in(id, inputs, path, rate, Box::new(file))
    }

    /// [`Self::create`] into `file`, already created at `path`.
    pub(super) fn create_in(id: TrackId, inputs: Vec<usize>, path: PathBuf, rate: u32, file: Box<dyn TakeFile>) -> Result<TakeWriter, String> {
        let live = Arc::new(Mutex::new(vec![Vec::new(); inputs.len()]));
        let mut take = TakeWriter { id, inputs, path, file, rate, frames: 0, error: None, live, zeros: loss::ZeroRun::default() };
        take.write_header();
        take.error.take().map_or(Ok(take), Err)
    }

    /// Append this take's channels of `block` (interleaved, `channels` wide).
    pub(super) fn write(&mut self, block: &[f32], channels: usize) {
        let channels = channels.max(1);
        if self.error.is_some() {
            return;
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
            Err(e) => self.fail(e),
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

    pub(super) fn write_header(&mut self) {
        let header = match transit_audio_io::wav_float_header(self.inputs.len(), self.rate, self.frames) {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        let f = &mut self.file;
        if let Err(e) = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&header)).and_then(|()| f.seek(SeekFrom::End(0))) {
            self.fail(e);
        }
    }

    pub(super) fn fail(&mut self, e: impl std::fmt::Display) {
        self.error.get_or_insert_with(|| format!("{}: {e}", self.path.display()));
    }
}
