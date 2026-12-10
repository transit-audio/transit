//! A file's own format, read from its header off the UI thread (ADR 0056 decision 2.9; ADR 0067
//! decision 12, step 3a0). The pool holds a timeline source at the session rate and the import does
//! not keep the file's own rate, bit depth or codec, so the audio clip editor's header reads them
//! from the file itself:
//!
//! - [`probe_format`] reads them without decoding: [`probe_metadata`] (header only, no decoder, no
//!   sample body) for WAV, AIFF and FLAC, [`probe`] over the file's first bytes for every other
//!   format and for a WAV or AIFF codec the native readers do not decode.
//! - [`FormatProbes`] runs that read on a worker thread of its own and keeps each answer in memory
//!   under the caller's key (a source): pending, known or unknown. Nothing is saved and no session
//!   field is added; the audio thread never sees it. This crate opens no file itself: the caller
//!   hands each request an [`Opener`] in its own file access.
//!
//! The exact declared bit depth is [`AudioInfo::bits`] and the codec [`AudioInfo::codec`]. A header
//! that declares no depth (a lossy codec, a contradictory WAV header) leaves `bits` empty; it is
//! never inferred from [`AudioInfo::sample_format`], whose integer variants bucket depths (a 20-bit
//! file reads `Int24` there). A file that cannot be opened, or whose header is malformed or
//! truncated, is unknown: no rate and no depth, never a guess.

use crate::{AudioError, AudioInfo, ReadSeek, Result, aiff, probe, probe_metadata, wav};
use std::collections::HashMap;
use std::hash::Hash;
use std::io::{Read, Seek, SeekFrom};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

/// The most bytes [`probe_format`] reads of a file it hands to [`probe`] (a format with no
/// header-only reader here). A container whose header lies past them (an MP4 with its index at
/// the end) is unknown rather than read whole.
pub const PROBE_PREFIX_BYTES: u64 = 4 << 20;

/// The file's format, sample rate, channels, exact declared bit depth and codec, read without
/// decoding audio. `frames` is the header's count and, for a format read from the first
/// [`PROBE_PREFIX_BYTES`], may be short: the editor shows the stored source's length, not this.
pub fn probe_format(input: &mut (impl Read + Seek), ext_hint: Option<&str>) -> Result<AudioInfo> {
    input.seek(SeekFrom::Start(0))?;
    let mut head = Vec::with_capacity(12);
    Read::take(&mut *input, 12).read_to_end(&mut head)?;
    if head.get(..4) == Some(b"fLaC") || wav::is_wav(&head) || aiff::is_aiff(&head) {
        match probe_metadata(input) {
            // A WAV or AIFF codec without a native reader (A-law, ADPCM, ...): read as the rest.
            Err(AudioError::Unsupported(_)) => {}
            answer => return answer,
        }
    }
    input.seek(SeekFrom::Start(0))?;
    let mut prefix = Vec::new();
    Read::take(&mut *input, PROBE_PREFIX_BYTES).read_to_end(&mut prefix)?;
    probe(&prefix, ext_hint)
}

/// What a [`FormatProbes`] store knows of one key's file.
#[derive(Debug, Clone, PartialEq)]
pub enum FormatState {
    /// Asked for; the worker has not answered yet.
    Pending,
    /// The header's answer.
    Known(AudioInfo),
    /// The file could not be opened or read, or its header is malformed, truncated or of no
    /// format read here: the reason (for a log). Nothing about the format is shown.
    Unknown(String),
}

/// Opens the file a probe reads, on the worker thread, in the caller's file access.
pub type Opener = Box<dyn FnOnce() -> std::io::Result<Box<dyn ReadSeek>> + Send>;

struct Job<K> {
    key: K,
    serial: u64,
    open: Opener,
    ext: Option<String>,
}

type Answer<K> = (K, u64, std::result::Result<AudioInfo, String>);

/// The worker's two ends, made when the first request needs it.
struct Worker<K> {
    jobs: Sender<Job<K>>,
    answers: Receiver<Answer<K>>,
}

/// Each key's file format, read off the calling thread and kept in memory (ADR 0056 decision 2.9):
/// a request starts one header read on the store's worker thread, [`FormatProbes::poll`] takes the
/// answers without waiting, and [`FormatProbes::state`] reads them. Requests are answered in the
/// order they were made. The worker ends when the store is dropped (after the read in progress).
pub struct FormatProbes<K> {
    entries: HashMap<K, (u64, FormatState)>,
    serial: u64,
    worker: Option<Worker<K>>,
}

impl<K: Eq + Hash + Clone + Send + 'static> Default for FormatProbes<K> {
    fn default() -> Self {
        Self { entries: HashMap::new(), serial: 0, worker: None }
    }
}

impl<K: Eq + Hash + Clone + Send + 'static> FormatProbes<K> {
    pub fn new() -> Self {
        Self::default()
    }

    /// What the store knows of `key`'s file; `None` until it is requested.
    pub fn state(&self, key: &K) -> Option<&FormatState> {
        self.entries.get(key).map(|(_, s)| s)
    }

    /// `key`'s format, once known.
    pub fn info(&self, key: &K) -> Option<&AudioInfo> {
        match self.state(key) {
            Some(FormatState::Known(info)) => Some(info),
            _ => None,
        }
    }

    /// Whether any read is still on its way (a frame keeps polling while one is).
    pub fn pending(&self) -> bool {
        self.entries.values().any(|(_, s)| *s == FormatState::Pending)
    }

    /// Asks for `key`'s format unless the store already has it or is reading it; `ext_hint` is the
    /// file's extension for formats known only by it. Returns whether a read was started (or, when
    /// no worker can run, the key marked unknown).
    pub fn request(&mut self, key: K, ext_hint: Option<&str>, open: Opener) -> bool {
        if self.entries.contains_key(&key) {
            return false;
        }
        self.serial += 1;
        let job = Job { key: key.clone(), serial: self.serial, open, ext: ext_hint.map(str::to_owned) };
        let state = match self.send(job) {
            Ok(()) => FormatState::Pending,
            Err(reason) => FormatState::Unknown(reason),
        };
        self.entries.insert(key, (self.serial, state));
        true
    }

    /// Forgets `key`, so its next request reads the file again (a relinked or replaced file). A
    /// read still on its way for it is dropped when it answers.
    pub fn forget(&mut self, key: &K) {
        self.entries.remove(key);
    }

    /// Takes every answer the worker has finished, without waiting; returns how many it applied.
    pub fn poll(&mut self) -> usize {
        let mut applied = 0;
        loop {
            let Some(w) = &self.worker else { return applied };
            match w.answers.try_recv() {
                Ok(answer) => applied += usize::from(self.apply(answer)),
                Err(TryRecvError::Empty) => return applied,
                Err(TryRecvError::Disconnected) => {
                    self.worker_lost();
                    return applied;
                }
            }
        }
    }

    /// Applies an answer to the request it belongs to; an answer for a forgotten or newer request
    /// is dropped.
    fn apply(&mut self, (key, serial, answer): Answer<K>) -> bool {
        match self.entries.get_mut(&key) {
            Some((s, state)) if *s == serial && *state == FormatState::Pending => {
                *state = match answer {
                    Ok(info) => FormatState::Known(info),
                    Err(reason) => FormatState::Unknown(reason),
                };
                true
            }
            _ => false,
        }
    }

    /// The worker stopped (it cannot, short of a panic in a read): every read on its way is
    /// unknown, and the next request starts a new worker.
    fn worker_lost(&mut self) {
        self.worker = None;
        for (_, state) in self.entries.values_mut() {
            if *state == FormatState::Pending {
                *state = FormatState::Unknown("the format reader stopped".into());
            }
        }
    }

    fn send(&mut self, job: Job<K>) -> std::result::Result<(), String> {
        let job = match &self.worker {
            Some(w) => match w.jobs.send(job) {
                Ok(()) => return Ok(()),
                Err(mpsc::SendError(job)) => {
                    self.worker_lost();
                    job
                }
            },
            None => job,
        };
        let w = spawn::<K>()?;
        w.jobs.send(job).map_err(|_| "the format reader did not start".to_string())?;
        self.worker = Some(w);
        Ok(())
    }

    /// Waits for one answer and applies it (tests drive the worker with this: a blocking receive
    /// that ends when the worker answers or stops, never a clock).
    #[cfg(test)]
    pub(crate) fn wait_one(&mut self) -> bool {
        let Some(w) = &self.worker else { return false };
        match w.answers.recv() {
            Ok(answer) => self.apply(answer),
            Err(_) => {
                self.worker_lost();
                false
            }
        }
    }
}

fn spawn<K: Send + 'static>() -> std::result::Result<Worker<K>, String> {
    let (jobs, inbox) = mpsc::channel::<Job<K>>();
    let (outbox, answers) = mpsc::channel::<Answer<K>>();
    std::thread::Builder::new()
        .name("transit format probe".into())
        .spawn(move || {
            for job in inbox {
                let answer = (job.open)()
                    .map_err(AudioError::from)
                    .and_then(|mut file| probe_format(&mut file, job.ext.as_deref()))
                    .map_err(|e| e.to_string());
                if outbox.send((job.key, job.serial, answer)).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| format!("the format reader did not start: {e}"))?;
    Ok(Worker { jobs, answers })
}
