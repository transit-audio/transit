//! What loading a session changed in it, as notices (#877, [`crate::notice`]).
//! A load note goes to the message list and the log like any other; one that says the song itself
//! reads differently now is also a notice, which no number of later messages pushes out before a
//! surface shows it.

use crate::Engine;
use crate::notice::{Class, ClassId, Event, Kind, Occurrence, Subject, Tier};

/// Meter changes were not on a bar line: moved to one, or not applied (rank 1, as one may be lost).
pub const METERS_CORRECTED: Class = Class {
    id: ClassId("load.meters-corrected"),
    tier: Tier::Attention,
    kind: Kind::Fact,
    headline: "Meter changes corrected",
    rank: 1,
    plural: "loads",
};

/// The status line's words for what `events` say of a load; `None` when they say nothing of one.
pub fn text<'a>(events: impl IntoIterator<Item = &'a Event>) -> Option<String> {
    let said: Vec<&str> = events.into_iter().filter(|e| e.class.id == METERS_CORRECTED.id).map(|e| e.reason.as_str()).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// Those of the load notes `notes` that are said as notices too.
pub(crate) fn noticed(notes: &[String]) -> impl Iterator<Item = &String> {
    notes.iter().filter(|n| transit_model::is_meter_note(n))
}

impl Engine {
    /// Say as notices what the load notes `notes` of one load hold for them ([`noticed`]).
    pub(crate) fn notice_load(&mut self, notes: &[String]) {
        let occurrence = Occurrence::Load(self.notices.mark().0);
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        for note in noticed(notes) {
            self.notices.say(METERS_CORRECTED, occurrence, Subject::Session, note.as_str(), at);
        }
    }
}
