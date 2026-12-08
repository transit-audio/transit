//! Legacy test setup only: capture refusal facts before exercising the production retention.
//! O3 supplies these facts from the description, without this adapter or journal rereads.
#![allow(clippy::unwrap_used)]

use super::*;

pub(super) struct Retention<'a> {
    pub kept: &'a KeptPass,
    pub kept_at: u64,
    pub midi_stop: Option<Samples>,
    pub end: Option<Samples>,
    pub resume: Option<&'a Path>,
}

pub(super) fn capture(session: &Session, plan: &Recording, r: &Retention<'_>) -> RefusalRecord {
    let members = members(plan, r.kept, session);
    let journal = plan.midi_journal.as_ref().map(|p| crate::midi_journal::read(p).unwrap());
    let tracks = track_inventory(session, &members, journal.iter().flat_map(|j| j.records.iter().map(|r| r.track)));
    let standing = match (&plan.midi_journal, &journal) {
        (Some(path), Some(j)) => {
            let len = std::fs::metadata(path).unwrap().len();
            if j.truncated {
                JournalStanding::CutOff { path: path.clone(), len, records: j.records.len() }
            } else {
                JournalStanding::Complete { path: path.clone(), len }
            }
        }
        _ => JournalStanding::None,
    };
    let source_rates = members
        .iter()
        .map(|m| match m.outcome {
            Outcome::Source { id, .. } => session.source(id).unwrap().sample_rate,
            _ => 0,
        })
        .collect();
    let formats = tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .filter_map(|t| session.track(t.track).map(|s| TrackFormat { track: t.track, format: s.format }))
        .collect();
    RefusalRecord {
        pass: r.kept.pass,
        plan: Recording { end: r.end, ..plan.clone() },
        kept_at: r.kept_at,
        reason: "refused".into(),
        session_rate: session.sample_rate.hz(),
        midi_stop: r.midi_stop,
        members,
        source_rates,
        tracks,
        formats,
        journal: standing,
    }
}

pub(super) fn retain_fixture(root: &Path, session: &Session, origin: Option<&str>, plan: &Recording, r: &Retention<'_>) -> Result<PathBuf> {
    retain_kept(root, session, origin, &capture(session, plan, r), r.resume)
}
