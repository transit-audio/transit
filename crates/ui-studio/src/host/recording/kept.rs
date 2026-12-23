//! What the session's record says of each take file a pass kept but did not make a clip of (#846):
//! how it is placed, what it holds, why it is kept, and its own facts, each stored apart. The
//! sentences are said elsewhere; a list of kept takes reads these.
use super::*;
use transit_engine::recording_notice as notice;
use transit_model::{KeptAudio, KeptFor, TakePlacement};
use transit_playback::record::{Apart, RecordedFile, Unplaced};

/// A pass as [`StudioApp::describe_kept`] needs it, once it is placed or refused.
pub(super) struct Ended<'a> {
    pub plan: &'a transit_engine::io::Recording,
    /// Every file the writer left.
    pub files: &'a [RecordedFile],
    pub refused: Option<&'a Unplaced>,
    pub apart: &'a [Apart],
    /// The tracks whose take is on the timeline.
    pub on_timeline: &'a [transit_model::TrackId],
    /// The start was placed by an estimate from the audio device's timing.
    pub approximate: bool,
    /// The whole pass was refused when its takes were to be placed.
    pub pass_refused: bool,
    /// The document it was recorded in, when another one is open now.
    pub replaced: Option<&'a PassDocument>,
}

/// The document a pass records into: its number, its rate and its tracks' names when the take was
/// planned. Another document may be open when the pass ends (one opened during the count-in), and
/// the pass's track numbers then name nothing in it, or an unrelated track.
#[derive(Debug, Clone)]
pub(crate) struct PassDocument {
    number: u64,
    rate: u32,
    tracks: Vec<(transit_model::TrackId, String)>,
}

impl PassDocument {
    /// The name its track `id` had.
    fn track_name(&self, id: transit_model::TrackId) -> Option<&str> {
        self.tracks.iter().find(|(track, _)| *track == id).map(|(_, name)| name.as_str())
    }

    /// Each outcome said of the track by the name it had here, never of the open document's.
    pub(super) fn say_by_name(&self, outcomes: &mut [notice::Said]) {
        for said in outcomes {
            said.recorded_on = Some(self.track_name(said.track).unwrap_or(notice::DELETED_TRACK).to_string());
        }
    }
}

/// The basis of a start placed from the device's own timing.
const DEVICE_TIMING: &str = "the audio device's timing";

impl StudioApp {
    /// The take being planned records into the document that is open now.
    pub(crate) fn note_pass_document(&mut self) {
        let session = self.engine.session();
        let tracks = session.tracks.iter().map(|track| (track.id, track.name.clone())).collect();
        self.admission.pass_document = Some(PassDocument { number: self.engine.document_number(), rate: session.sample_rate.hz(), tracks });
    }

    /// The document the pass that ends was recorded in, when it is not the open one any more.
    pub(super) fn take_replaced_document(&mut self) -> Option<PassDocument> {
        self.admission.pass_document.take().filter(|document| document.number != self.engine.document_number())
    }

    /// Did a notice since `mark` say that the audio of `part`, from before its placed take, is in its
    /// file? Then nothing is left to say of it, unless some of it is lost.
    pub(super) fn earlier_audio_said(&self, part: &Apart, mark: LapMark) -> bool {
        let Some(file) = part.file.as_ref().filter(|_| part.part == transit_playback::record::Part::Before && part.held >= part.frames) else {
            return false;
        };
        let shown = file.display().to_string();
        self.engine.notices().since(mark.notices).any(|event| event.class.id == notice::LOST.id && event.reason.contains(&shown))
    }

    /// Store the facts of every file of the pass that the session lists. `mark`: before its placement.
    pub(super) fn describe_kept(&mut self, pass: &Ended<'_>, mark: LapMark) {
        let session_rate = pass.replaced.map_or_else(|| self.engine.session().sample_rate.hz(), |document| document.rate);
        let facts: Vec<transit_engine::io::KeptFacts> = pass
            .files
            .iter()
            .map(|file| {
                let kept = pass.refused.filter(|refused| refused.kept.iter().any(|(_, path)| *path == file.path));
                let beside = pass.apart.iter().any(|apart| apart.file.as_ref() == Some(&file.path));
                let cause = match kept {
                    Some(refused) => refused.cause,
                    None if beside => Some(KeptFor::BesideTake),
                    // The take's own file: kept because the start could not be placed on it, or because
                    // the whole pass was refused, for the reason the entry's words say.
                    None if pass.plan.unplaced.is_some() => Some(KeptFor::StartFailed),
                    None => pass.pass_refused.then_some(KeptFor::PassRefused),
                };
                let placed = beside && pass.on_timeline.contains(&file.track);
                let placement = if placed { self.placement_of(pass, file.track, mark) } else { TakePlacement::NotPlaced };
                // An estimated place is said only beside the estimate's basis.
                let position = file
                    .from_latch
                    .filter(|_| (placed || !pass.approximate) && self.take_cycle.is_none() && pass.replaced.is_none())
                    .and_then(|from| transit_engine::io::kept_position(pass.plan, file.track, from, file.rate, session_rate));
                let track_name = match pass.replaced {
                    Some(document) => document.track_name(file.track).map(str::to_string),
                    None => self.engine.session().track(file.track).map(|track| track.name.clone()),
                };
                let audio = KeptAudio {
                    cause,
                    placement,
                    track: Some(file.track).filter(|_| pass.replaced.is_none()),
                    track_name,
                    session_rate,
                    rate: file.rate,
                    channels: file.channels,
                    frames: file.frames,
                    position,
                };
                transit_engine::io::KeptFacts { path: file.path.clone(), capture: Some(file.capture), audio }
            })
            .collect();
        transit_engine::io::describe_kept(&mut self.engine, &facts);
    }

    /// How the take on `track` was placed: exactly, or by which estimate (the start's, the figure its
    /// shift came from, or what this pass's notices say of its beginning).
    fn placement_of(&self, pass: &Ended<'_>, track: transit_model::TrackId, mark: LapMark) -> TakePlacement {
        if pass.approximate {
            return TakePlacement::Estimated(DEVICE_TIMING.to_string());
        }
        if let Some(source) = pass.plan.takes.iter().find(|t| t.track == track).and_then(|t| t.estimated.clone()) {
            return TakePlacement::Estimated(source);
        }
        let estimates = [notice::ESTIMATED.id, notice::SHORTENED_ESTIMATED.id, notice::UNVERIFIED.id];
        let said = self.engine.notices().since(mark.notices).find(|event| {
            estimates.contains(&event.class.id) && matches!(&event.subject, transit_engine::notice::Subject::Track { id, .. } if *id == track)
        });
        said.map_or(TakePlacement::Exact, |event| TakePlacement::Estimated(event.reason.clone()))
    }
}

/// What a refused pass says of its takes whose completeness is not known, `why` it was refused
/// having been said: each distinct sentence once, with its tracks.
pub(super) fn not_known_notes(
    session: &transit_model::Session,
    replaced: Option<&PassDocument>,
    plan: &transit_engine::io::Recording,
    files: &[RecordedFile],
    why: &str,
) -> Vec<String> {
    let mut said: Vec<(String, Vec<String>)> = Vec::new();
    for file in files.iter().filter(|file| !file.capture.known && plan.takes.iter().any(|t| t.path == file.path)) {
        let text = file.capture.said_after(why);
        let name = match replaced {
            Some(document) => document.track_name(file.track),
            None => session.track(file.track).map(|track| track.name.as_str()),
        };
        let track = name.map_or_else(|| file.path.display().to_string(), str::to_string);
        match said.iter_mut().find(|(known, _)| *known == text) {
            Some((_, tracks)) => tracks.push(track),
            None => said.push((text, vec![track])),
        }
    }
    let note = |(text, tracks): (String, Vec<String>)| {
        let mut words = text.chars();
        let first: String = words.next().into_iter().flat_map(char::to_uppercase).collect();
        format!("{first}{}. Track{}: {}.", words.as_str(), if tracks.len() > 1 { "s" } else { "" }, tracks.join(", "))
    };
    said.into_iter().map(note).collect()
}

/// Of `apart`, does anything keep "the take is kept up to there" from being all there is to say? A
/// placed take that only ends early, its rest lost, is that sentence.
pub(super) fn says_more(apart: &[Apart], on_timeline: &[transit_model::TrackId]) -> bool {
    use transit_playback::record::Part;
    apart.iter().any(|part| part.part == Part::Beginning || part.file.is_some() || !on_timeline.contains(&part.track))
}
