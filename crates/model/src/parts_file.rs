//! What was played while a take was recorded over a followed clock: the lines of the file beside the take,
//! and the same lines as the recorder keeps them until Stop. Placing a take from the lines in memory and
//! from the file after a crash is one rule, so both read them here ([`PassHeard::add`]).
//!
//! Every line is a fact about output frames, input frames or file frames, never about the timeline alone.
//! The file is only appended to, so a crash can leave its last line without its end: that line is ignored. A
//! whole line that cannot be read, or does not follow from those before it, is no trace of a crash: the file is
//! refused, with the reason ([`Unreadable`]), and nothing is placed by what stands before or after it.
//! [`Line::Safe`] says how much of the take's audio every line before it accounts for: after a crash nothing past
//! it is placed, since playback may have stopped there.

use crate::PassId;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use transit_time::Samples;

/// The file beside the take at `take`.
pub fn parts_file(take: &Path) -> PathBuf {
    let mut name = take.file_name().map(std::ffi::OsStr::to_os_string).unwrap_or_default();
    name.push(".parts");
    take.with_file_name(name)
}

/// The version this build writes and reads.
pub const VERSION: u32 = 1;

/// One line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Line {
    /// Always the first.
    Start(Start),
    /// The input frame heard as the recording started; none: its timing gave no answer.
    Latched { input: Option<u64> },
    /// From this input frame on, unbroken until the next such line, the file holds the input.
    Holds { input: u64, file: u64 },
    /// Playback began: `seen`, how many input frames had been received by then.
    Begin { part: u16, frame: u64, position: Samples, seen: Option<u64> },
    /// Playback stopped.
    End { part: u16, frame: u64, position: Samples, seen: Option<u64> },
    /// The input frame heard as that part began (or, with `end`, ended); none: its timing gave no answer.
    Timed { part: u16, end: bool, input: Option<u64> },
    /// The recording takes no more parts.
    Close,
    /// The lines before this one account for the file up to this frame.
    Safe { file: u64 },
}

/// What the lines count in. A start that leaves out its version or a rate is read with 0 there, and
/// [`PassHeard::add`] refuses it: no place can be worked out from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Start {
    pub version: u32,
    pub pass: Option<PassId>,
    /// The input's rate, which is the take file's.
    pub rate: u32,
    /// The output's.
    pub output_rate: u32,
    pub session_rate: u32,
}

/// A part as the lines tell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartHeard {
    pub number: u16,
    pub begin: Played,
    /// None: it played on, or the file ends before.
    pub end: Option<Played>,
}

/// One end of a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Played {
    pub frame: u64,
    pub position: Samples,
    pub seen: Option<u64>,
    pub input: Timing,
}

/// The input frame heard at an output frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Timing {
    /// Not decided yet.
    #[default]
    Pending,
    At(u64),
    /// The input's timing gave no answer.
    Refused,
}

impl Timing {
    fn decided(input: Option<u64>) -> Timing {
        input.map_or(Timing::Refused, Timing::At)
    }
}

/// A recording as its lines tell it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PassHeard {
    pub start: Option<Start>,
    pub latched: Timing,
    pub parts: Vec<PartHeard>,
    pub closed: bool,
    /// The last [`Line::Safe`].
    pub safe: Option<u64>,
    /// (input frame, file frame), as [`Line::Holds`].
    holds: Vec<(u64, u64)>,
}

impl PassHeard {
    /// Take the next line. False, and nothing is taken: it does not follow from those before it.
    pub fn add(&mut self, line: Line) -> bool {
        match line {
            Line::Start(start) => {
                let counts = [start.rate, start.output_rate, start.session_rate].iter().all(|&rate| rate > 0);
                if self.start.is_some() || start.version != VERSION || !counts {
                    return false;
                }
                self.start = Some(start);
            }
            _ if self.start.is_none() => return false,
            Line::Latched { input } => {
                if self.latched != Timing::Pending {
                    return false;
                }
                self.latched = Timing::decided(input);
            }
            Line::Holds { input, file } => {
                if self.holds.last().is_some_and(|last| input < last.0 || file < last.1) {
                    return false;
                }
                self.holds.push((input, file));
            }
            Line::Begin { part, frame, position, seen } => {
                let follows = self.parts.last().map_or(part == 0, |last| last.end.is_some() && last.number.checked_add(1) == Some(part));
                if !follows || self.closed {
                    return false;
                }
                self.parts.push(PartHeard { number: part, begin: Played { frame, position, seen, input: Timing::Pending }, end: None });
            }
            Line::End { part, frame, position, seen } => {
                let Some(open) = self.parts.last_mut().filter(|p| p.number == part && p.end.is_none()) else { return false };
                open.end = Some(Played { frame, position, seen, input: Timing::Pending });
            }
            Line::Timed { part, end, input } => {
                let Some(of) = self.parts.iter_mut().find(|p| p.number == part) else { return false };
                let edge = if end { of.end.as_mut() } else { Some(&mut of.begin) };
                let Some(edge) = edge.filter(|e| e.input == Timing::Pending) else { return false };
                edge.input = Timing::decided(input);
            }
            Line::Close => self.closed = true,
            Line::Safe { file } => self.safe = Some(self.safe.map_or(file, |safe| safe.max(file))),
        }
        true
    }

    /// How many file frames hold input from before input frame `input`: one in a gap of the file counts as
    /// the gap's beginning. None while nothing says where the file begins.
    pub fn file_frames_before(&self, input: u64) -> Option<u64> {
        let first = self.holds.first()?;
        let k = self.holds.iter().rposition(|h| h.0 <= input);
        let Some((from, file)) = k.and_then(|k| self.holds.get(k)).copied() else { return Some(first.1) };
        let next = k.and_then(|k| self.holds.get(k + 1)).map_or(u64::MAX, |n| n.1);
        Some(file.saturating_add(input - from).min(next))
    }

    /// The first input frame from `input` on that the file holds.
    pub fn next_held(&self, input: u64) -> u64 {
        let before = self.file_frames_before(input);
        before.and_then(|file| self.input_at(file)).map_or(input, |held| held.max(input))
    }

    /// The input frame the file's frame `file` holds; past the last frame, the one that would follow.
    pub fn input_at(&self, file: u64) -> Option<u64> {
        let (input, from) = self.holds.iter().rfind(|h| h.1 <= file).copied()?;
        Some(input.saturating_add(file - from))
    }

    /// The first input frame a boundary whose timing is still pending may lie at: what had been received when
    /// it was applied surely lies before it. `Some(None)`: one is pending and nothing is known of it.
    pub fn first_pending(&self) -> Option<Option<u64>> {
        self.parts.iter().flat_map(|p| [Some(p.begin), p.end]).flatten().find(|e| e.input == Timing::Pending).map(|e| e.seen)
    }
}

/// Append `lines` to `file`.
pub fn write(file: &mut impl Write, lines: &[Line]) -> std::io::Result<()> {
    let mut out = Vec::new();
    for line in lines {
        serde_json::to_writer(&mut out, line).map_err(std::io::Error::other)?;
        out.push(b'\n');
    }
    file.write_all(&out)
}

/// Why a file is not read: nothing of it is used.
#[derive(Debug)]
pub enum Unreadable {
    /// It was written in another version of the format than [`VERSION`].
    Version(u32),
    /// The line of this number (the first is 1) is whole and not one of these; what is wrong with it.
    Malformed {
        line: usize,
        why: String,
    },
    /// This line does not follow from those before it.
    OutOfPlace {
        line: usize,
    },
    Io(std::io::Error),
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreadable::Version(version) => write!(f, "it has format version {version}, and this version of transit reads version {VERSION}"),
            Unreadable::Malformed { line, .. } => write!(f, "line {line} is damaged"),
            Unreadable::OutOfPlace { line } => write!(f, "line {line} does not follow from those before it"),
            Unreadable::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Unreadable {}

/// Read the lines of `from`, and say what they tell. A last line without its end was cut off as it was
/// written: it is left out, and the lines before it stand.
pub fn read(mut from: impl BufRead) -> Result<PassHeard, Unreadable> {
    let mut heard = PassHeard::default();
    let mut bytes = Vec::new();
    for line in 1.. {
        bytes.clear();
        from.read_until(b'\n', &mut bytes).map_err(Unreadable::Io)?;
        let Some(body) = bytes.strip_suffix(b"\n") else { break };
        let malformed = |why: String| Unreadable::Malformed { line, why };
        let said = serde_json::from_slice::<Line>(body).map_err(|e| malformed(e.to_string()))?;
        if heard.add(said) {
            continue;
        }
        return Err(match said {
            Line::Start(start) if heard.start.is_none() && start.version != VERSION => Unreadable::Version(start.version),
            Line::Start(_) if heard.start.is_none() => malformed("a rate is missing or 0".to_string()),
            _ => Unreadable::OutOfPlace { line },
        });
    }
    Ok(heard)
}

#[cfg(test)]
#[path = "parts_file_tests.rs"]
mod tests;
