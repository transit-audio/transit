//! A take file's origin reconciled with its plan (ADR 0073 amendment 2026-12-13, part 4): the one
//! reconciliation completion, autosave recovery and kept-pass placement go through, before the
//! pass end is computed, laps are cut or a file is judged empty.
//!
//! The take file is authoritative about where its recorded audio begins (its `tlpl` descriptor:
//! the retained lead `L` in file frames and the actual latch); the plan about the transport history
//! used to place it (its pieces). Matching lengths alone are not agreement: the plan's pieces are
//! used only for the same take of the same pass, the same raw lead and the same latch and transport;
//! otherwise the lead the file holds is placed linearly from its verified latch, approximate. A
//! file whose origin cannot be verified is never placed by its plan's pieces. The invariant: a
//! recovered take is never placed early and unmarked, audio in the file is never silently lost.

use crate::Engine;
use crate::io::{Recording, Take};
use crate::recording_notice::{Reason, Said};
use crate::take_placement::{LatchId, LeadPiece};
use std::path::{Path, PathBuf};
use transit_audio_io::take_origin::{Origin, TakeOrigin, flags};
use transit_model::TrackId;
use transit_time::Samples;

/// Part 5's messages.
pub(crate) const ESTIMATED: &str = "Your recording was kept from the Record press. Its timing was estimated. Check the start and any loop crossings.";
pub(crate) const SHORTENED: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept.";
pub(crate) const SHORTENED_ESTIMATED: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept. \
     Its timing was estimated. Check the start and any loop crossings.";
pub(crate) const LOST: &str = "Recording starts slightly after you pressed Record. The earlier audio was unavailable.";
/// [`LOST`] when audio from before the take is in a file beside it: where that is, and nothing of how
/// much of it the recording had.
pub(crate) fn earlier_kept_text(file: &Path) -> String {
    format!("Recording starts slightly after you pressed Record. Earlier audio was kept in a separate file at {}.", file.display())
}

/// The file beside the take at `path` with audio from before it, when there is one.
fn earlier_kept(path: &Path) -> Option<PathBuf> {
    [transit_model::earlier_audio_file(path), transit_model::refused_start_file(path)].into_iter().find(|file| crate::io::disk::file_there(file))
}

/// A pass's MIDI press whose replay ring lost an event (part 7.7; N7 judgment section 3).
pub(crate) const PRESS_LOST: &str = crate::take_placement::PRESS_LOST_NOTE;
pub(crate) const UNVERIFIED: &str = "The recording was kept, but its original start could not be verified. Check its position.";

/// What the musician reads for a take file kept but not placed.
pub(crate) fn unplaced_text(path: &Path) -> String {
    format!("{UNPLACED_LEAD}{}.", path.display())
}

/// [`unplaced_text`] for a kept file whose last part could not be written (the disk failed after
/// it began): one statement for the one file, its path once.
pub(crate) fn unplaced_incomplete_text(path: &Path) -> String {
    format!("{UNPLACED_LEAD}{}, but incomplete: the last part could not be written.", path.display())
}

/// [`unplaced_text`] (or [`unplaced_incomplete_text`]) and then what the file holds of the recording:
/// that it is complete, or how much of it is missing.
pub(crate) fn unplaced_capture_text(path: &Path, held: &transit_model::Capture) -> String {
    let kept = if held.end > 0 { unplaced_incomplete_text(path) } else { unplaced_text(path) };
    let said = held.to_string();
    let mut words = said.chars();
    let first = words.next().map(|c| c.to_ascii_uppercase()).into_iter();
    format!("{kept} {}.", first.chain(words).collect::<String>())
}

/// What the musician reads of a take whose file does not hold all of it (#846).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apart {
    /// The take itself is on the timeline.
    pub placed: bool,
    /// What is not in its file: its beginning, or everything after what the file holds.
    pub beginning: bool,
    /// How many frames that is, at `rate`.
    pub frames: u64,
    pub rate: u32,
    /// The file beside the take that holds `held` of them. None: none of them is kept.
    pub file: Option<PathBuf>,
    pub held: u64,
    /// `frames` is all of it. False: more may be missing (where the recording began is not known).
    pub known: bool,
}

/// "3840 frames (80 ms)".
fn span(frames: u64, rate: u32) -> String {
    let rate = u64::from(rate.max(1));
    format!("{frames} frames ({} ms)", (frames.saturating_mul(1000) + rate / 2) / rate)
}

/// [`Apart`]'s sentences: whether the take is placed, which part of it is not in its file, and where
/// that part is, or that it is lost.
pub(crate) fn apart_text(a: &Apart) -> String {
    let take = if a.placed { "The take was placed, but its" } else { "The take's file does not hold everything: its" };
    let part = if a.beginning { "first" } else { "last" };
    let missing = format!("{take} {part} {} are not in it.", span(a.frames, a.rate));
    let more = if a.known { "" } else { " Whether more of it is missing is not known." };
    let place = match &a.file {
        Some(file) if a.held >= a.frames => format!("{missing} They were kept in a separate file at {}.", file.display()),
        Some(file) => {
            let lost = span(a.frames - a.held, a.rate);
            format!("{missing} {lost} of them are lost; the others were kept in a separate file at {}.", file.display())
        }
        None => format!("{missing} They are lost: they could not be written."),
    };
    format!("{place}{more}")
}

/// [`SHORTENED`] (or [`SHORTENED_ESTIMATED`]), then how much is missing: that a beginning is
/// incomplete says nothing of where the rest lies.
pub(crate) fn shortened_text(frames: u64, rate: u32, estimated: bool) -> String {
    let outcome = if estimated { SHORTENED_ESTIMATED } else { SHORTENED };
    format!("{outcome} {} from the Record press on are missing.", span(frames, rate))
}

/// What the session's list says of [`Apart`]'s file: a part of a take, never a recording of its own
/// that could not be placed.
pub(crate) fn apart_reason(a: &Apart) -> String {
    if a.placed && a.beginning && !a.known {
        // The take begins at its start, and the press lies somewhere before it.
        let holds = if a.held >= a.frames { "the".to_string() } else { format!("{} of the", a.held) };
        let before = span(a.frames, a.rate);
        return format!("audio from before a recorded take: holds {holds} {before} before it; where in them Record was pressed is not known");
    }
    let part = if a.beginning { "first" } else { "last" };
    let holds = if a.held >= a.frames { "the".to_string() } else { format!("{} of the", a.held) };
    format!("part of a recorded take: holds {holds} {part} {}, which are not in the take's own file", span(a.frames, a.rate))
}

/// How [`unplaced_text`] begins (ADR 0073 amendment 2026-12-13, part 5, "No trustworthy destination").
pub(crate) const UNPLACED_LEAD: &str = "A recording could not be placed automatically. Its file was kept at ";

/// How a take is placed after reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// No origin, and none expected of this pass: placed as its plan says, as before.
    AsPlanned,
    Place(Placed),
    /// Kept, not placed: the association with this plan is rejected (why, for the listing).
    Unplaced(&'static str),
}

/// A take placed after reconciliation: its press lead's pieces, the latch it is placed from when
/// the file verified one, whether its timing is approximate, and what is said.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Placed {
    pub press_lead: Vec<LeadPiece>,
    pub press_frames: Option<u64>,
    pub latch: Option<Samples>,
    pub approximate: bool,
    pub note: Option<&'static str>,
}

/// `Q(n) = (n × S + floor(D / 2)) div D` (2.4): `n` file frames at `file_rate` in session samples
/// at `session_rate`, the nearest, halves up, in wide arithmetic.
pub(crate) fn q(n: u64, file_rate: u32, session_rate: u32) -> Samples {
    let d = u128::from(file_rate.max(1));
    let v = (u128::from(n) * u128::from(session_rate) + d / 2) / d;
    Samples::try_from(v).unwrap_or(Samples::MAX)
}

/// The reconciliation of take `member` of `plan` (`take`) with its file's `origin` (4.2 and 4.3),
/// at the session's `session_rate`.
pub(crate) fn reconcile(plan: &Recording, member: usize, take: &Take, origin: Origin, session_rate: u32) -> Outcome {
    match origin {
        Origin::Absent if !plan.press_format => Outcome::AsPlanned,
        Origin::Absent | Origin::Pending | Origin::Unverified(_) => unverified(plan),
        Origin::Verified(o) => verified(plan, member, take, &o, session_rate),
    }
}

/// No verified origin where one was expected, or an unverified one: unverified pieces are never
/// applied, all the audio is kept; placed from the latch, marked, only when the plan holds the
/// latch the pass actually reached (its `latch_id`, written at the latch), else kept unplaced.
fn unverified(plan: &Recording) -> Outcome {
    if plan.latch_id.is_some() {
        Outcome::Place(Placed { approximate: true, note: Some(UNVERIFIED), ..Placed::default() })
    } else {
        Outcome::Unplaced("its original start could not be verified")
    }
}

fn verified(plan: &Recording, member: usize, take: &Take, o: &TakeOrigin, session_rate: u32) -> Outcome {
    let same_take = plan.pass_id.is_some_and(|p| p.bits().to_le_bytes() == o.pass)
        && usize::try_from(o.member).is_ok_and(|m| m == member)
        && TrackId(o.track) == take.track;
    if !same_take {
        return Outcome::Unplaced("its recording belongs to another take");
    }
    let has = |bit: u16| o.flags & bit != 0;
    // The take writer could not place it (#846): the file does not begin at its latch, whatever the
    // plan says. A crash before the plan was marked recovers what Stop would have kept.
    if has(flags::NOT_PLACED) {
        return Outcome::Unplaced("its start could not be placed on the captured audio");
    }
    let lead = q(o.lead_frames, o.file_rate, session_rate);
    let rates = o.session_rate == session_rate;
    if o.lead_frames == 0 {
        let names_lead = !take.press_lead.is_empty() || take.press_frames.is_some_and(|f| f > 0);
        return Outcome::Place(Placed {
            press_lead: Vec::new(),
            press_frames: Some(0),
            latch: Some(o.latch),
            approximate: has(flags::PRESS_LOST) || has(flags::DEGRADED_CLOCK) || names_lead || !rates,
            note: has(flags::PRESS_LOST).then_some(LOST),
        });
    }
    let agree = take.press_frames == Some(o.lead_frames)
        && crate::take_placement::press_lead(&take.press_lead) == lead
        && take.press_lead.iter().all(|p| p.len > 0)
        && plan.latch_id == Some(LatchId { transport: o.transport, output_frame: o.latch_output_frame })
        && plan.start == o.latch
        && !take.press_dropped
        && rates;
    // Without agreeing pieces the lead is placed linearly from the verified latch, less the take's
    // shift (4.4: `latch − s − Q(L)`), so it runs on into the take's origin as the pieces would.
    let shift = take.shift().samples;
    let press_lead =
        if agree { take.press_lead.clone() } else { vec![LeadPiece { at: o.latch.saturating_sub(shift).saturating_sub(lead), len: lead }] };
    let shortened = has(flags::SHORTENED);
    let note = match (shortened, agree) {
        (true, false) => Some(SHORTENED_ESTIMATED),
        (true, true) => Some(SHORTENED),
        (false, false) => Some(ESTIMATED),
        (false, true) => None,
    };
    Outcome::Place(Placed {
        press_lead,
        press_frames: Some(o.lead_frames),
        latch: Some(o.latch),
        // A shortened lead is incomplete, not misplaced: what the file holds runs up to its latch.
        approximate: !agree || has(flags::DEGRADED_CLOCK),
        note,
    })
}

/// Part 5's case "recovered nonempty audio ending before or at the punch point" (ADR 0073 amendment
/// 2026-12-13): the take file at `path` verifies a press lead of `L > 0` frames and holds
/// `file_frames` = `F` frames, `0 < F <= L`. `Some(true)` when it ends at the latch (`F = L`),
/// `Some(false)` before it; `None` otherwise (rule 3.3's notice applies as before).
///
/// A take placed with a shift `s` (session samples at `session_rate`) has its punch point at the
/// frame placed at the latch, `s` after its lead: a file ending inside the shift's stretch also
/// ended before the punch point (`Q(F) < Q(L) + s`), and at it when `Q(F) = Q(L) + s`. At `s` = 0
/// this is the rule above.
pub(crate) fn verified_lead_end(path: &Path, file_frames: u64, shift: Samples, session_rate: u32) -> Option<bool> {
    let Origin::Verified(o) = origin_of(path) else { return None };
    if o.lead_frames == 0 || file_frames == 0 {
        return None;
    }
    let shift = shift.max(0);
    if shift == 0 {
        return (file_frames <= o.lead_frames).then_some(file_frames == o.lead_frames);
    }
    let (f, punch) = (q(file_frames, o.file_rate, session_rate), q(o.lead_frames, o.file_rate, session_rate).saturating_add(shift));
    (f <= punch).then_some(f == punch)
}

/// How far into a take file its origin is read: its header, `tlpl` included, is far shorter.
const HEADER_BYTES: usize = 64 * 1024;

/// The origin of the take file at `path`; `Absent` when its header cannot be walked (the file is
/// then read, or reported unreadable, as any take file is).
pub(crate) fn origin_of(path: &Path) -> Origin {
    use std::io::Read;
    let Ok(f) = crate::io::open_file(path) else { return Origin::Absent };
    let len = f.metadata().map_or(0, |m| m.len());
    let mut head = Vec::with_capacity(HEADER_BYTES);
    if f.take(HEADER_BYTES as u64).read_to_end(&mut head).is_err() {
        return Origin::Absent;
    }
    transit_audio_io::take_origin::scan(&head, len).map_or(Origin::Absent, |s| s.origin)
}

/// A take file whose association with its plan was rejected: kept as an unplaced take of the pass
/// (member `member` on `track`), never retried on open, and said with its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unplaced {
    pub track: TrackId,
    pub path: PathBuf,
    pub member: usize,
    pub why: std::borrow::Cow<'static, str>,
}

/// `plan` and its takes `audio` (each a file at `path_of`) reconciled, each file's origin read: the
/// plan as placement reads it (each take's pieces, its raw lead and, when a file verified it, the
/// latch), the takes still to place, those kept unplaced, and each take's outcome with its track.
/// A take is the plan's take on its track with its path, else the plan's take on its track.
pub(crate) fn reconciled<T>(
    rate: u32,
    plan: &Recording,
    audio: Vec<(TrackId, T)>,
    path_of: impl Fn(&T) -> &Path,
) -> (Recording, Vec<(TrackId, T)>, Vec<Unplaced>, Vec<Said>) {
    let mut adjusted = plan.clone();
    let mut kept = Vec::with_capacity(audio.len());
    let mut unplaced = Vec::new();
    // Every take's outcome with its track, never merged (the recording-notice rulings of
    // 2026-12-15): the engine's log says each distinct text once (`log_texts`), the notices one
    // event per take.
    let mut said: Vec<Said> = Vec::new();
    for (track, item) in audio {
        let path = path_of(&item).to_path_buf();
        let member = plan.takes.iter().position(|t| t.track == track && t.path == path).or_else(|| plan.takes.iter().position(|t| t.track == track));
        let Some(member) = member else {
            kept.push((track, item));
            continue;
        };
        match reconcile(plan, member, &plan.takes[member], origin_of(&path), rate) {
            Outcome::AsPlanned => kept.push((track, item)),
            Outcome::Place(p) => {
                if let Some(t) = adjusted.takes.get_mut(member) {
                    t.press_lead = p.press_lead;
                    t.press_frames = p.press_frames;
                }
                if let Some(latch) = p.latch.filter(|&l| l != adjusted.start) {
                    log::warn!(
                        "recording: take {member}'s file verifies its latch at {latch}, the plan says {}: placed from the file's",
                        adjusted.start
                    );
                    adjusted.start = latch;
                }
                if let Some(n) = p.note {
                    match Reason::of_note(n) {
                        Some(reason) => {
                            let reason = match earlier_kept(&path) {
                                Some(file) if reason == Reason::Lost => Reason::EarlierKept(file),
                                _ => reason.counted(plan.takes[member].press_missing, plan.rate),
                            };
                            said.push(Said::new(track, reason).of_file(&path));
                        }
                        None => log::error!("recording: take {member}'s note has no recording reason: {n}"),
                    }
                }
                kept.push((track, item));
            }
            Outcome::Unplaced(why) => {
                log::warn!("recording: {}: not placed: {why}", path.display());
                said.push(Said::new(track, Reason::Unplaced(path.clone())).of_file(&path));
                unplaced.push(Unplaced { track, path, member, why: why.into() });
            }
        }
    }
    (adjusted, kept, unplaced, said)
}

/// Every take of `audio` kept unplaced: where in the files the recording began is not known, `unread` why when
/// the file that says it could not be read. Returns those the plan does not name, which cannot be listed for the
/// pass.
pub(crate) fn keep_apart(
    plan: &Recording,
    audio: Vec<(TrackId, PathBuf)>,
    unread: Option<&str>,
    unplaced: &mut Vec<Unplaced>,
    said: &mut Vec<Said>,
) -> Vec<(TrackId, PathBuf)> {
    let mut left = Vec::new();
    for (track, path) in audio {
        let Some(member) = plan.takes.iter().position(|t| t.track == track && t.path == path) else {
            left.push((track, path));
            continue;
        };
        let reason = unread.map_or_else(|| Reason::Unplaced(path.clone()), |why| Reason::PartUnplaced(unread_text(&path, why)));
        said.push(Said::new(track, reason).of_file(&path));
        let why = unread.map_or("where in its file the recording began is not known".into(), |why| why.to_string().into());
        unplaced.push(Unplaced { track, path, member, why });
    }
    left
}

/// A take kept unplaced since `why`, that the file with the places of its parts could not be read.
fn unread_text(path: &Path, why: &str) -> String {
    format!("Recording kept but not placed: {why}. The audio is in {}.", path.display())
}

/// Lists the takes reconciliation kept unplaced in `e`'s document, tagged with the pass `pass`
/// when it has an identity, never retried on open.
pub(crate) fn list_unplaced(e: &mut Engine, unplaced: Vec<Unplaced>, pass: Option<transit_model::PassId>) {
    for u in unplaced {
        let mut entry = transit_model::UnplacedTake::new(u.path.display().to_string(), u.why.to_string(), None, false);
        if let Some(pass) = pass {
            entry = entry.member_of(pass, u.member, u.track);
        }
        e.session_mut().unplaced_takes.push(entry);
    }
}

#[cfg(test)]
#[path = "take_origin_tests.rs"]
mod tests;
