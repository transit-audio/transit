//! What a query finds: commands, tracks and clips, best match first. Reads the session and
//! changes nothing.

use super::commands::COMMANDS;
use crate::StudioApp;
use transit_model::{ClipId, Session, Track, TrackId};

/// Results shown per group; the rest are counted.
pub(crate) const GROUP_MAX: usize = 8;

/// Added to the rank of a command that cannot run now.
const UNAVAILABLE: u8 = 10;

/// What a result stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    /// An index into [`COMMANDS`].
    Command(usize),
    Track(TrackId),
    Clip(ClipId),
}

/// One row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hit {
    pub target: Target,
    pub name: String,
    /// What tells it apart: a command's menu, a clip's track and bar.
    pub detail: String,
    pub keys: String,
    /// A command that cannot run now is listed and cannot be taken.
    pub enabled: bool,
}

/// The matches of one kind.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Group {
    pub title: &'static str,
    pub hits: Vec<Hit>,
    /// Matches past [`GROUP_MAX`].
    pub more: usize,
    best: u8,
}

/// The words of a query, lower case.
struct Query {
    whole: String,
    words: Vec<String>,
}

/// How well `name` (with `rest`, the words around it) answers the query, lower is better; `None`
/// when a word is in neither.
fn rank(q: &Query, name: &str, rest: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name == q.whole {
        return Some(0);
    }
    if name.starts_with(&q.whole) {
        return Some(1);
    }
    if q.words.iter().all(|w| name.contains(w.as_str())) {
        let starts = |w: &String| name.split(|c: char| !c.is_alphanumeric()).any(|part| part.starts_with(w.as_str()));
        return Some(if q.words.iter().all(starts) { 2 } else { 3 });
    }
    let rest = rest.to_lowercase();
    q.words.iter().all(|w| name.contains(w.as_str()) || rest.contains(w.as_str())).then_some(4)
}

/// The best [`GROUP_MAX`] of `found` in rank order (ties keep their own order) as a group; the
/// rows are made only for those shown.
fn group<T>(title: &'static str, mut found: Vec<(u8, T)>, row: impl Fn(T) -> Hit) -> Option<Group> {
    found.sort_by_key(|(r, _)| *r);
    let best = found.first()?.0;
    let more = found.len().saturating_sub(GROUP_MAX);
    Some(Group { title, hits: found.into_iter().take(GROUP_MAX).map(|(_, t)| row(t)).collect(), more, best })
}

/// What `query` finds, the group with the best match first; for a blank query the commands last run
/// from the box.
pub(crate) fn find(app: &StudioApp, query: &str) -> Vec<Group> {
    let whole = query.trim().to_lowercase();
    if whole.is_empty() {
        return recent(app).into_iter().collect();
    }
    let q = Query { words: whole.split_whitespace().map(String::from).collect(), whole };
    let s = app.engine.session();
    // A command that cannot run now comes after every one that can.
    let late = |i: usize| if COMMANDS[i].available(app) { 0 } else { UNAVAILABLE };
    let commands =
        COMMANDS.iter().enumerate().filter_map(|(i, c)| Some((rank(&q, c.label, &format!("{} {}", c.menu, c.also))? + late(i), i))).collect();
    let tracks = s.tracks.iter().filter_map(|t| Some((rank(&q, &t.name, t.kind.label())?, t))).collect();
    let clips = s.tracks.iter().flat_map(|t| t.clips().iter().map(move |c| (t, c)));
    let clips = clips.filter_map(|(t, c)| Some((rank(&q, &c.name, &t.name)?, (t, c)))).collect();
    let mut groups: Vec<Group> = [
        group("Commands", commands, |i: usize| command(app, i)),
        group("Tracks", tracks, |t: &Track| track(s, t)),
        group("Clips", clips, |(t, c): (&Track, &transit_model::Clip)| Hit {
            target: Target::Clip(c.id),
            name: c.name.clone(),
            detail: format!("{} · bar {}{}", t.name, s.tempo.bar_beat_at(c.start, s.sample_rate).bar, hidden(t)),
            keys: String::new(),
            enabled: true,
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    groups.sort_by_key(|g| g.best);
    groups
}

/// The commands last run from the box, most recent first. They keep that order when one cannot run
/// now, so a command is found where it was.
fn recent(app: &StudioApp) -> Option<Group> {
    let place = |name: &String| COMMANDS.iter().position(|c| c.saved_name() == *name);
    let hits: Vec<Hit> = app.ui.recent_commands.iter().filter_map(place).take(GROUP_MAX).map(|i| command(app, i)).collect();
    (!hits.is_empty()).then_some(Group { title: "Recent", hits, more: 0, best: 0 })
}

fn hidden(t: &Track) -> &'static str {
    if t.hidden { " · hidden" } else { "" }
}

fn track(s: &Session, t: &Track) -> Hit {
    let group = crate::groups::parent_of(s, t).and_then(|g| s.track(g)).map_or(String::new(), |g| format!(" · in {}", g.name));
    Hit {
        target: Target::Track(t.id),
        name: t.name.clone(),
        detail: format!("{}{group}{}", if t.is_folder() { "Group" } else { t.kind.label() }, hidden(t)),
        keys: String::new(),
        enabled: true,
    }
}

fn command(app: &StudioApp, i: usize) -> Hit {
    let c = &COMMANDS[i];
    let state = c.on.map_or("", |on| if on(app) { " · on" } else { " · off" });
    Hit {
        target: Target::Command(i),
        name: c.label.to_string(),
        detail: format!("{}{state}", c.menu),
        keys: c.action.map_or(String::new(), crate::shortcuts::label),
        enabled: c.available(app),
    }
}
