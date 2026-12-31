//! The placement transaction of a kept pass (ADR 0039 amendment, A.4): a retained refused pass
//! placed again in the open document, on its original tracks or on new ones, whole or not at all.
//!
//! Every check runs before anything changes: the pass is offered ([`check::standing`]) and its
//! folder holds it whole ([`check::validate`], which also reads its audio's availability), and the
//! folder still says what the caller's index says. Placement then reads nothing from the retained
//! plan but its timing: each audio member enters as the validated source the document holds, and
//! the MIDI as the validated journal's events. A success is one undoable step: any new tracks, the
//! pass placed through the shared placement core, every entry tagged with the pass removed and its
//! placed mark added. A refusal puts the document, its history, its modified state, the engine's
//! messages and counts, its command journal and any tempo gesture back as they were. Nothing here
//! writes, repairs or deletes a file.

use super::check::{self, DAMAGED, Damage, Refused, Standing, Validated};
use super::{KeptIndex, Outcome};
use crate::Engine;
use crate::io::{KeptSource, MidiPass, Recording};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use transit_model::{ChannelFormat, ClipId, PassId, TrackId, TrackKind};

/// The undo step a placement makes.
pub const STEP: &str = "Place Kept Recording";
/// Said when the pass is not offered in the open document (placed, or its membership is gone).
pub const NOT_AVAILABLE: &str = "This recording is no longer available in the open session.";
/// Said when the engine cannot take an exclusive operation now (the host says why more exactly).
pub const NOT_EXCLUSIVE: &str = "Wait for the current operation to finish.";

/// Where the pass goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// On the tracks it was recorded on.
    Again,
    /// On new tracks, one per track it recorded on.
    NewTracks,
}

/// A placed kept pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub pass: PassId,
    /// The tracks it was placed on, in refusal inventory order.
    pub tracks: Vec<TrackId>,
    /// The tracks made for it (empty for [`Target::Again`]).
    pub new_tracks: Vec<TrackId>,
    pub audio: Vec<ClipId>,
    pub midi: Vec<ClipId>,
}

/// Why a kept pass was not placed. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The engine cannot take an exclusive operation now.
    NotExclusive,
    /// The pass is not offered in the open document.
    NotAvailable(Standing),
    /// Its folder does not hold it whole, or its audio cannot be read.
    Damaged(Damage),
    /// It cannot be placed whole in the document as it is: the reason.
    NotPlaced(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotExclusive => f.write_str(NOT_EXCLUSIVE),
            Refusal::NotAvailable(Standing::Unavailable) | Refusal::Damaged(_) => f.write_str(DAMAGED),
            Refusal::NotAvailable(_) => f.write_str(NOT_AVAILABLE),
            Refusal::NotPlaced(why) => write!(f, "Recording kept but not placed: {why}."),
        }
    }
}

/// Why the transaction stopped part way: the document is rolled back either way.
enum Stop {
    Damaged(Damage),
    NotPlaced(String),
}

/// Place the kept pass `pass` from its one complete folder in `index` (under the autosave `root`)
/// as `target` says, as one undo step ([`STEP`]); see the module documentation. Refused before any
/// change unless the engine may take an exclusive operation, the pass is offered and its folder,
/// read again now, is valid and says what `index` says.
pub(crate) fn place(e: &mut Engine, root: &Path, index: &KeptIndex, pass: PassId, target: Target) -> Result<Placed, Refusal> {
    if !e.capabilities().exclusive_ok {
        return Err(Refusal::NotExclusive);
    }
    let valid = check::check_offer(root, index, e.session(), pass).map_err(|r| match r {
        Refused::NotOffered(standing) => Refusal::NotAvailable(standing),
        Refused::Damaged(damage) => Refusal::Damaged(damage),
    })?;
    // The folder read now must be the one the offer was made from.
    let indexed = index.get(pass).and_then(|f| f.complete.first()).map(|(_, m)| m);
    if indexed != Some(&valid.manifest) {
        return Err(Refusal::NotAvailable(Standing::NotListed));
    }
    let outside = Outside::take(e);
    let back = e.checkpoint();
    let fold = e.checkpoint();
    match transact(e, &valid, pass, target) {
        Ok(placed) => {
            e.one_step_since(fold, STEP);
            Ok(placed)
        }
        Err(stop) => {
            e.roll_back(back);
            outside.put_back(e);
            Err(match stop {
                Stop::Damaged(damage) => Refusal::Damaged(damage),
                Stop::NotPlaced(why) => Refusal::NotPlaced(why),
            })
        }
    }
}

/// What the placement's own commands (a playlist copy, a punch trim, run through
/// [`Engine::execute`]) change outside the checkpoint, kept to put back on a refusal: what the
/// engine said and counted, the command journal's length (each command appends itself; a refusal
/// cuts it back, never copying the journal), and the tempo
/// gesture in progress (a command that changes the document ends it). Nothing else of the engine
/// changes: those commands change no selection (so `last_selection` stays), load no plug-in state
/// and touch no cache but the slice candidates, which they leave alone (no sampler patch changes).
struct Outside {
    messages: Vec<String>,
    message_pushes: u64,
    short_laps: u64,
    notices: crate::notice::NoticeLog,
    local_passes: u64,
    journal_len: usize,
    tempo_gesture: Option<crate::TempoGesture>,
}

impl Outside {
    /// Taken before the checkpoint. The tempo gesture is taken out: a placement that succeeds is a
    /// document change, which ends it (as [`Engine::one_step_since`] ends the gesture's key).
    fn take(e: &mut Engine) -> Outside {
        Outside {
            messages: e.messages.clone(),
            message_pushes: e.message_pushes,
            short_laps: e.short_laps,
            notices: e.notices.clone(),
            local_passes: e.local_passes,
            journal_len: e.journal.len(),
            tempo_gesture: e.tempo_gesture.take(),
        }
    }

    /// Put back after the checkpoint's roll-back: the refused attempt said, logged and ended nothing.
    fn put_back(self, e: &mut Engine) {
        (e.messages, e.message_pushes, e.short_laps) = (self.messages, self.message_pushes, self.short_laps);
        (e.notices, e.local_passes) = (self.notices, self.local_passes);
        e.journal.truncate(self.journal_len);
        e.tempo_gesture = self.tempo_gesture;
    }
}

/// The changes of a placement, against the checkpoint the caller holds.
fn transact(e: &mut Engine, v: &Validated, pass: PassId, target: Target) -> Result<Placed, Stop> {
    let selection = e.session().edit.selected_tracks.clone();
    let map = match target {
        Target::Again => BTreeMap::new(),
        Target::NewTracks => new_tracks(e, v)?,
    };
    let to = |t: TrackId| map.get(&t).copied().unwrap_or(t);
    let mut audio = Vec::new();
    for (k, m) in v.manifest.members.iter().enumerate() {
        let Outcome::Source { id, frames, .. } = m.outcome else {
            return Err(Stop::Damaged(Damage(format!("the take {} was not kept as audio", m.file))));
        };
        let frames = usize::try_from(frames).map_err(|_| Stop::Damaged(Damage(format!("the take {} is too long", m.file))))?;
        let path = e.session().source(id).map(|s| PathBuf::from(&s.path)).unwrap_or_else(|| PathBuf::from(&m.file));
        let name = Path::new(&m.file).file_stem().and_then(|x| x.to_str()).unwrap_or("Take").to_string();
        // Its origin from the retained plan's take of the same index (ADR 0073 rule 3.3): the
        // members are the plan's takes in its order.
        let lead = v.plan.takes.get(k).map_or(0, crate::io::Take::audio_lead);
        audio.push((to(m.track), KeptSource { src: id, frames, path, name, lead }));
    }
    let events: Vec<_> = v.events.iter().map(|ev| crate::midi_take::RecEvent { track: to(ev.track), ..*ev }).collect();
    // The live controller snapshot the folder's journal kept (ADR 0069 section 4.3, S1), on the
    // tracks the pass goes to, so a punch-in's entry state is placed as Stop would have placed it.
    let held: Vec<_> = v.journal.iter().flat_map(|j| &j.snapshot).map(|h| crate::midi_take::Held { track: to(h.track), ..*h }).collect();
    // The retained plan's timing only: its take paths and journal path are not used.
    let plan = Recording { end: v.manifest.end, takes: Vec::new(), midi_journal: None, midi_placed: false, ..v.plan.clone() };
    // Each MIDI track's shift from the kept journal's header (ADR 0073 rule 3.12), mapped as its events are.
    let shifts: Vec<_> =
        v.journal.iter().flat_map(|j| &j.header.shifts).map(|s| crate::take_placement::TrackShift { track: to(s.track), ..*s }).collect();
    let midi = match (&v.manifest.journal, v.manifest.midi_stop) {
        (Some(_), Some(stop)) => {
            Some(MidiPass { shifts: crate::take_placement::Shifts(&shifts), plan: &plan, events: &events, stop, wrap: plan.cycle, held: &held })
        }
        (Some(_), None) => return Err(Stop::Damaged(Damage("the Stop held notes end at is not set".into()))),
        (None, _) => None,
    };
    // A pass over a followed clock: its takes lie where its own lines say, as when it was stopped.
    let mut parts = v.journal.as_ref().and_then(|j| j.parts.of_pass(j.header.session_rate));
    parts.iter_mut().flat_map(|p| &mut p.events).for_each(|ev| ev.track = to(ev.track));
    let parts = crate::take_parts::read::of_pass(audio.iter().map(|(_, k)| k.path.as_path()), parts);
    if let Some(why) = parts.as_ref().and_then(|parts| parts.unread.clone()) {
        return Err(Stop::NotPlaced(why));
    }
    let placed = crate::io::place_kept_core(e, &plan, audio.clone(), midi, parts.as_ref()).map_err(Stop::NotPlaced)?;
    let midi_ids = match placed.midi {
        crate::io::MidiOutcome::Placed(ids) => ids,
        crate::io::MidiOutcome::Empty => Vec::new(),
        crate::io::MidiOutcome::Refused => return Err(Stop::NotPlaced(placed.refused.unwrap_or_default())),
    };
    let s = e.session_mut();
    s.unplaced_takes.retain(|u| u.pass() != Some(pass));
    if !s.placed_passes.contains(&pass) {
        s.placed_passes.push(pass);
    }
    if s.edit.selected_tracks != selection {
        s.edit.selected_tracks = selection;
    }
    let tracks: Vec<TrackId> = v.manifest.tracks.iter().map(|t| to(t.track)).collect();
    let mut new_tracks: Vec<TrackId> = map.values().copied().collect();
    new_tracks.sort_by_key(|t| tracks.iter().position(|x| x == t));
    Ok(Placed { pass, tracks, new_tracks, audio: placed.audio, midi: midi_ids })
}

/// New tracks in the immutable refusal inventory order, preserving interleaving.
fn new_tracks(e: &mut Engine, v: &Validated) -> Result<BTreeMap<TrackId, TrackId>, Stop> {
    let mut map = BTreeMap::new();
    for t in &v.manifest.tracks {
        if t.kind == super::TrackKind::Midi {
            let base = original_name(e, t.track, &t.name).unwrap_or_else(|| "MIDI".to_string());
            let s = e.session_mut();
            let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(&format!("{base} (kept)")));
            if let Some(track) = s.track_mut(id) {
                track.instrument = Some(crate::cmd::track::new_instrument(None));
            }
            map.insert(t.track, id);
            continue;
        }
        let Some(m) = v.manifest.members.iter().find(|m| m.track == t.track) else {
            return Err(Stop::Damaged(Damage("inventory audio track has no member".into())));
        };
        if map.contains_key(&m.track) {
            continue;
        }
        let Outcome::Source { channels, .. } = m.outcome else {
            return Err(Stop::Damaged(Damage(format!("the take {} was not kept as audio", m.file))));
        };
        let others = v.manifest.members.iter().filter(|x| x.track == m.track);
        if others.clone().any(|x| !matches!(x.outcome, Outcome::Source { channels: c, .. } if c == channels)) {
            return Err(Stop::NotPlaced(format!("the channel layout of {} is not known", m.file)));
        }
        let kept = v.manifest.formats.iter().find(|f| f.track == m.track).map(|f| f.format).filter(|f| f.channels() == channels);
        let format = kept.or_else(|| Some(ChannelFormat::for_channels(channels)).filter(|f| f.channels() == channels));
        let Some(format) = format else { return Err(Stop::NotPlaced(format!("the channel layout of {} is not known", m.file))) };
        let stem = Path::new(&m.file).file_stem().and_then(|x| x.to_str()).unwrap_or("Take").to_string();
        let base = original_name(e, m.track, &m.name).unwrap_or(stem);
        let s = e.session_mut();
        let id = s.add_track(TrackKind::Audio, format, Some(&format!("{base} (kept)")));
        map.insert(m.track, id);
    }
    Ok(map)
}

/// The name of `track`: its current one, else `kept` (its name at the refusal), else none.
fn original_name(e: &Engine, track: TrackId, kept: &str) -> Option<String> {
    e.session().track(track).map(|t| t.name.clone()).or_else(|| (!kept.is_empty()).then(|| kept.to_string())).filter(|n| !n.trim().is_empty())
}
