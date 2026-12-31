//! Stems written silent because their track's way to the main mix is muted, by a group, a VCA or an aux, as
//! notices (#942). A stem holds what its track adds to the mix, so the silence is right (ADR 0058 decision 6); the musician who finds the file later
//! has to be told of it. The cause is read from the mix state of the session exported, never from the
//! audio: a stem that is silent or quiet for another reason is not said to be silent for this one.

use crate::Engine;
use crate::notice::{Class, ClassId, Event, Kind, Occurrence, Subject, Tier};
use transit_model::{Session, TrackId, TrackKind};
use transit_time::Range;

/// A stem silent behind a muted group, VCA or aux (as mixed: nothing was lost).
pub const SILENT_STEM: Class = Class {
    id: ClassId("export.silent-stem"),
    tier: Tier::Attention,
    kind: Kind::Fact,
    headline: "Stems silent because a group, VCA or aux is muted",
    rank: 4,
    plural: "stems",
};

/// One stem that a muted group, VCA or aux leaves silent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilentStem {
    pub track: TrackId,
    pub name: String,
    /// What is muted, no final period: `the group "Drums" is muted`.
    pub why: String,
}

/// Those of `stems` (the tracks an export of `s` over `range` writes a stem for) that muted groups,
/// VCAs or auxes keep silent over the whole range ([`transit_mix::muted_throughout_by`]), in their order. An External
/// Instrument's audio is left out of an offline export and named for that, so it is not named here.
pub(crate) fn silent_stems(s: &Session, stems: impl IntoIterator<Item = TrackId>, range: Range) -> Vec<SilentStem> {
    let graph = s.route_graph();
    let silent = |id: TrackId| {
        let t = s.track(id).filter(|t| t.external_instrument().is_none() || t.freeze.is_some())?;
        let by = transit_mix::muted_throughout_by(s, &graph, t, range);
        let why: Vec<String> = by.iter().map(muted).collect();
        (!why.is_empty()).then(|| SilentStem { track: id, name: t.name.clone(), why: why.join(" and ") })
    };
    stems.into_iter().filter_map(silent).collect()
}

/// `the group "Drums" is muted`.
fn muted(by: &transit_mix::MutedBy<'_>) -> String {
    let c = by.track;
    let kind = if c.is_rack() {
        "rack"
    } else if c.is_folder() {
        "group"
    } else if c.kind == TrackKind::Vca {
        "VCA"
    } else {
        "aux"
    };
    format!("the {kind} \"{}\" is muted{}", c.name, if by.automation { " by automation" } else { "" })
}

impl Engine {
    /// Say the stems one finished export wrote silent: each is an event of its own, and the complete list
    /// goes to the log. Returns the one notice for all of them, a sentence for each cause with its tracks
    /// ([`crate::notice::track_sentences_worded`]); `None` when there is nothing to say.
    pub fn say_silent_stems(&mut self, silent: &[SilentStem]) -> Option<String> {
        if silent.is_empty() {
            return None;
        }
        let mark = self.notices.mark();
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        for stem in silent {
            let subject = Subject::Track { id: stem.track, name: stem.name.clone() };
            self.notices.say(SILENT_STEM, Occurrence::Export(mark.0), subject, format!("Stem silent because {}", stem.why), at);
        }
        let said: Vec<&Event> = self.notices.since(mark).collect();
        log::warn!("export: {}", crate::notice::report(said.iter().copied()));
        let words = |reason: &str, several: bool| if several { reason.replacen("Stem", "Stems", 1) } else { reason.to_string() };
        Some(crate::notice::track_sentences_worded(said, words).join(" "))
    }
}
