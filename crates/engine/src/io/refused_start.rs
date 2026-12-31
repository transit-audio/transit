//! A recording start that was refused (not placed, ADR 0076 draft): the recorder keeps the audio it
//! captured in a file beside each take ([`transit_model::refused_start_file`]), and the session
//! lists that file as an unplaced take (the placement design's option (b), the maintainer's ruling
//! of 2026-12-15). Never placed: not on Stop, not on open (no retry), not by crash recovery (the
//! file is not the recording plan's take, and a take whose start was refused is never repaired or
//! placed from the plan). The musician can import the file by hand.
use crate::Engine;
use std::path::{Path, PathBuf};
use transit_model::{Capture, KeptAudio, KeptFor, Session, TakePart, TrackId, UnplacedTake};
use transit_time::Samples;

/// What an entry says of a refused start's kept file: `why` is the refusal's own text.
pub fn refused_start_reason(why: &str) -> String {
    format!("recording start not placed: {why}")
}

/// What an entry says of a kept file crash recovery found (the refusal's reason was not saved).
const FOUND_AFTER_A_CRASH: &str = "recording start not placed; found after the app closed unexpectedly";

/// What an entry says of the file with the audio from before a take, found by crash recovery.
const EARLIER_AFTER_A_CRASH: &str = "audio from before a recorded take, kept beside it; found after the app closed unexpectedly";

/// The most of a kept file that may be from before its press, in seconds of its rate: the four that an
/// input keeps of the time before Record, and one more for its block and its latency, which the press
/// may lie in. How much of a file is, is known only while the app that wrote it runs.
const BEFORE_PRESS_SECONDS: u64 = 5;

/// The entry for the kept file `path`: no source, never retried on open, in no pass.
fn entry(path: &Path, reason: String) -> UnplacedTake {
    UnplacedTake::new(path.display().to_string(), reason, None, false)
}

/// List each file in `kept` (a refused start's captured audio) as an unplaced take with the
/// refusal `why`, in every history step (Undo never drops it).
pub fn list_refused_start(e: &mut Engine, kept: &[PathBuf], why: &str) {
    list_kept(e, kept, &refused_start_reason(why));
}

/// List each file in `kept` with `reason` as it stands: for kept audio whose reason is not its start.
pub fn list_kept(e: &mut Engine, kept: &[PathBuf], reason: &str) {
    let entries: Vec<UnplacedTake> = kept.iter().map(|path| entry(path, reason.to_string())).collect();
    e.remember_unplaced_takes(&entries);
}

/// What is known of a listed file apart from why it is listed: what it holds of its recording, and
/// the facts a list of kept recordings shows.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptFacts {
    pub path: PathBuf,
    /// None leaves the entry as it is: not known.
    pub capture: Option<Capture>,
    pub audio: KeptAudio,
}

/// Store `facts` on the entries already listed for their files, in every history step. An entry
/// that has its facts keeps them; a file that is not listed is no kept one.
pub fn describe_kept(e: &mut Engine, facts: &[KeptFacts]) {
    e.describe_unplaced_takes(facts);
}

/// Where on the timeline a file of the take on `track` would begin, in session samples: `from_latch`
/// frames at `file_rate` from the latch of `plan`, less the take's shift. None over a loop, where one
/// file is several places.
pub fn kept_position(plan: &crate::io::Recording, track: TrackId, from_latch: i64, file_rate: u32, session_rate: u32) -> Option<Samples> {
    if plan.cycle.is_some() || plan.pass.is_some() {
        return None;
    }
    let shift = plan.takes.iter().find(|t| t.track == track)?.shift().samples;
    let from = crate::take_origin::q(from_latch.unsigned_abs(), file_rate, session_rate);
    let at = if from_latch < 0 { plan.start.saturating_sub(from) } else { plan.start.saturating_add(from) };
    Some(at.saturating_sub(shift))
}

/// What crash recovery knows of a kept file: what its header says, and never that it is complete (the
/// writer's counts went with the app).
pub(crate) fn recovered_facts(path: &Path, track: Option<TrackId>) -> KeptAudio {
    let (rate, channels, frames) = super::disk::probe(path).map_or((0, 0, 0), |(info, _)| (info.sample_rate, info.channels, info.frames));
    KeptAudio { cause: Some(KeptFor::RecoveredAfterCrash), track, rate, channels, frames, ..KeptAudio::default() }
}

/// `audio` with its track's name and the rate of `s`, the session it was recorded in.
fn recorded_in(s: &Session, audio: KeptAudio) -> KeptAudio {
    let track_name = audio.track.and_then(|track| s.track(track)).map(|track| track.name.clone());
    KeptAudio { track_name, session_rate: s.sample_rate.hz(), ..audio }
}

/// Crash recovery: the facts of every take the document lists for the pass `pass` as kept. What was
/// said of one that could not be placed says from here on that its completeness is not known.
pub(crate) fn describe_recovered(e: &mut Engine, pass: transit_model::PassId) {
    let facts: Vec<KeptFacts> = e
        .session()
        .unplaced_takes
        .iter()
        .filter(|u| u.pass() == Some(pass) && u.audio().is_none())
        .filter_map(|u| {
            let (_, track) = u.member()?;
            let UnplacedTake::File { path, .. } = u else { return None };
            let path = PathBuf::from(path);
            let audio = recorded_in(e.session(), recovered_facts(&path, track));
            Some(KeptFacts { path, capture: None, audio })
        })
        .collect();
    use crate::recording_notice::{Reason, Said, UNPLACED};
    let said: Vec<Said> = facts
        .iter()
        .filter_map(|f| {
            let bare = Reason::Unplaced(f.path.clone()).text();
            let same = |ev: &&crate::notice::Event| {
                ev.class.id == UNPLACED.id && ev.occurrence == crate::notice::Occurrence::Pass(pass) && ev.reason == bare
            };
            e.notices().events().find(same)?;
            let held = Capture { rate: f.audio.rate, ..Capture::default() };
            Some(Said::new(f.audio.track?, Reason::UnplacedCapture(f.path.clone(), held)).of_file(&f.path))
        })
        .collect();
    // The same event said again, with what is known now: never a second one.
    e.say_recording_outcomes(Some(pass), &said);
    e.describe_unplaced_takes(&facts);
}

/// List the file that holds a part of a take the take's own file does not (#846): the take itself
/// may well be placed, and the entry says what the file is.
pub fn list_apart(e: &mut Engine, apart: &crate::recording_notice::Apart) {
    if let Some(file) = &apart.file {
        list_kept(e, std::slice::from_ref(file), &crate::take_origin::apart_reason(apart));
    }
}

/// Was the start of the take `take` refused (its kept file is there)? Such a take holds no frame
/// of its own and is never placed or repaired.
pub(crate) fn start_refused(take: &Path) -> bool {
    transit_model::refused_start_file(take).exists()
}

/// Crash recovery: list the kept file of each take of `plan` whose start was refused, unless the
/// recovered session `s` lists that file already.
pub(crate) fn list_left_refused(s: &mut Session, plan: &crate::io::Recording) {
    for take in &plan.takes {
        let kept = transit_model::refused_start_file(&take.path);
        if kept.is_file() {
            // A pass with a press kept what came before it too.
            let pressed = plan.press_format || crate::take_origin::origin_of(&take.path) != transit_audio_io::take_origin::Origin::Absent;
            list_found(s, &kept, take.track, pressed, None);
        }
    }
}

/// Crash recovery: list the audio from before each take of `plan` that was kept beside it. The take
/// itself is placed or refused without it.
pub(crate) fn list_left_earlier(s: &mut Session, plan: &crate::io::Recording) {
    for take in &plan.takes {
        let before = transit_model::earlier_audio_file(&take.path);
        if before.is_file() {
            list_found(s, &before, take.track, true, Some(TakePart::Before));
        }
    }
}

/// Crash recovery: list `take`, which holds audio beside its kept file (the beginning it lacks is in
/// that one), as kept and not placed, unless `s` lists it already.
pub(crate) fn list_left_beside(s: &mut Session, take: &crate::io::Take) {
    list_found(s, &take.path, take.track, false, None);
}

fn list_found(s: &mut Session, path: &Path, track: TrackId, pressed: bool, part: Option<TakePart>) {
    let shown = path.display().to_string();
    if s.unplaced_takes.iter().any(|u| matches!(u, UnplacedTake::File { path, .. } if *path == shown)) {
        return;
    }
    let audio = recorded_in(s, recovered_facts(path, Some(track)));
    let before_press = if pressed { audio.frames.min(BEFORE_PRESS_SECONDS * u64::from(audio.rate)) } else { 0 };
    let capture = Capture { rate: audio.rate, before_press, part, ..Capture::default() };
    let why = if part.is_some() { EARLIER_AFTER_A_CRASH } else { FOUND_AFTER_A_CRASH };
    s.unplaced_takes.push(entry(path, why.into()).captured(Some(capture)).described(audio));
}

#[cfg(test)]
#[path = "refused_start_tests.rs"]
mod tests;
