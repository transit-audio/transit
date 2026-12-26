//! Notices: what transit tells the musician about something that happened (a FACT) or something
//! that holds until it clears (a CONDITION), kept apart from how any surface shows it. Generic from
//! day one (the maintainer's notification direction, 2026-12-15); its first consumer is the
//! recording outcome report (ADR 0073 amendment 2026-12-13, part 5; `recording_notice`).
//!
//! - Every event keeps its identity: its class, its occurrence (the recording pass or a device
//!   occurrence) and ONE subject (a track by its id), with its own id. Saying an identity the log
//!   holds again is that event said again, never a second one (the same leftover recovered twice
//!   is one recording outcome); the same subject in another occurrence is another event. Grouping
//!   ([`grouped`]) is a view: it never merges, drops or renumbers events.
//! - Read, resolved and dismissed are independent properties: `read` is the musician's
//!   ([`NoticeLog::mark_read`]), `resolved` the system's and only a condition's
//!   ([`NoticeLog::resolve`]), and `dismissed` belongs to a [`Presentation`] (one surface), never
//!   to the event. No setter touches another property.
//! - Class ids are internal (diagnostics and grouping). No musician-facing text the model makes
//!   contains one.
//! - Truncation never hides a loss: a [`summary`] always keeps its headline and its count of
//!   events, however many subjects there are; [`full_text`] leaves nothing out.
//!
//! Pure data, bounded, in memory only (no persistence while alpha), no audio-thread use.

use std::collections::{BTreeSet, VecDeque};
use transit_model::{PassId, TrackId};

/// An event's identity in a [`NoticeLog`]: increasing, never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventId(pub u64);

/// A class's internal id (diagnostics and grouping only; never in musician-facing text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClassId(pub &'static str);

/// How loudly a class asks for attention (the decision tier stays a modal dialog, outside this model).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The status line only.
    Routine,
    /// A notice the musician should not miss.
    Attention,
}

/// A fact (it happened; it never resolves) or a condition (it holds until the system resolves it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Fact,
    Condition,
}

/// What every event of a class shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Class {
    pub id: ClassId,
    pub tier: Tier,
    pub kind: Kind,
    /// The musician's short words for a group of this class, no final period.
    pub headline: &'static str,
    /// Order among classes, worst first: 1 lost, 2 kept off the timeline, 3 uncertain, higher for
    /// anything milder.
    pub rank: u8,
    /// What several events of one subject are called in a summary ("takes": "Bass (2 takes)").
    pub plural: &'static str,
}

/// When it happened: the recording pass (its identity, or an ordinal its owner gave a pass
/// without one), a device occurrence, one load of a session or one export. Part of the event's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Occurrence {
    Pass(PassId),
    LocalPass(u64),
    Device(u64),
    Load(u64),
    Export(u64),
}

/// What it happened to: exactly one per event. A track keeps the name it had when it was said.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    Track {
        id: TrackId,
        name: String,
    },
    Device(String),
    /// A recording known by its file name (its track no longer exists).
    File(String),
    Session,
}

impl Subject {
    /// The same subject: a track by its id (whatever it is called now), anything else by its words.
    pub fn same(&self, other: &Subject) -> bool {
        match (self, other) {
            (Subject::Track { id: a, .. }, Subject::Track { id: b, .. }) => a == b,
            (a, b) => a == b,
        }
    }

    /// The musician's name for it.
    pub fn name(&self) -> &str {
        match self {
            Subject::Track { name, .. } | Subject::Device(name) | Subject::File(name) => name,
            Subject::Session => "this session",
        }
    }
}

/// One thing said, with its identity. Its `read` and `resolved` properties change only through
/// the log's own setters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: EventId,
    pub class: Class,
    pub occurrence: Occurrence,
    pub subject: Subject,
    /// The complete musician sentence for this subject.
    pub reason: String,
    /// The caller's stamp (for display and order; the model never reads a clock).
    pub at: u64,
    read: bool,
    resolved: bool,
    /// Its latest saying (its own id when said once): what [`NoticeLog::since`] reads.
    said: EventId,
}

impl Event {
    /// The musician read it (opened its report or its row).
    pub fn read(&self) -> bool {
        self.read
    }
    /// Its condition ended (never true of a fact).
    pub fn resolved(&self) -> bool {
        self.resolved
    }
}

/// What [`NoticeLog::resolve`] refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveError {
    /// A fact never resolves.
    Fact,
    /// No such event held (never said, or it left the log).
    Unknown,
}

/// The events said, oldest first, at most `capacity`; the oldest leaves first, counted.
#[derive(Debug, Clone)]
pub struct NoticeLog {
    events: VecDeque<Event>,
    capacity: usize,
    next: u64,
    evicted: u64,
}

impl Default for NoticeLog {
    fn default() -> Self {
        Self::new(NoticeLog::CAPACITY)
    }
}

impl NoticeLog {
    /// The default bound: far more than one pass of every track says. Known limit (review
    /// finding 7): a single pass that says more than this many events evicts its own earliest
    /// ones before a reader sees them; [`NoticeLog::evicted`] counts them.
    pub const CAPACITY: usize = 1_024;

    /// A log holding at most `capacity` events (at least one).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self { events: VecDeque::new(), capacity, next: 1, evicted: 0 }
    }

    /// Say an event; returns its id. An identity the log holds (the same class, occurrence and
    /// subject, [`Subject::same`]) said again is that event said again, not a new one: its id is
    /// returned, its reason and stamp are the latest, its read and resolved properties are
    /// untouched, and a reader marked before this saying finds it again ([`NoticeLog::since`]).
    /// Any other saying is a new event.
    pub fn say(&mut self, class: Class, occurrence: Occurrence, subject: Subject, reason: impl Into<String>, at: u64) -> EventId {
        let id = EventId(self.next);
        self.next += 1;
        if let Some(e) = self.events.iter_mut().find(|e| e.class.id == class.id && e.occurrence == occurrence && e.subject.same(&subject)) {
            e.said = id;
            e.reason = reason.into();
            e.at = at;
            return e.id;
        }
        if self.events.len() == self.capacity {
            self.events.pop_front();
            self.evicted += 1;
        }
        self.events.push_back(Event { id, class, occurrence, subject, reason: reason.into(), at, read: false, resolved: false, said: id });
        id
    }

    /// The musician read it. Touches nothing else. False when it is not held.
    pub fn mark_read(&mut self, id: EventId) -> bool {
        self.get_mut(id).map(|e| e.read = true).is_some()
    }

    /// The system resolved a condition. Touches nothing else; a fact is refused.
    pub fn resolve(&mut self, id: EventId) -> Result<(), ResolveError> {
        let e = self.get_mut(id).ok_or(ResolveError::Unknown)?;
        if e.class.kind == Kind::Fact {
            return Err(ResolveError::Fact);
        }
        e.resolved = true;
        Ok(())
    }

    /// The event `id`, while held.
    pub fn get(&self, id: EventId) -> Option<&Event> {
        self.events.iter().find(|e| e.id == id)
    }

    fn get_mut(&mut self, id: EventId) -> Option<&mut Event> {
        self.events.iter_mut().find(|e| e.id == id)
    }

    /// Every event held, oldest first.
    pub fn events(&self) -> impl Iterator<Item = &Event> {
        self.events.iter()
    }

    /// The events said, or said again, from `mark` ([`NoticeLog::mark`]) on, oldest first.
    pub fn since(&self, mark: EventId) -> impl Iterator<Item = &Event> {
        self.events.iter().filter(move |e| e.said >= mark)
    }

    /// Where the next saying stands (the id a new event would get; a saying again uses it up too).
    pub fn mark(&self) -> EventId {
        EventId(self.next)
    }

    /// How many events left the log because it was full.
    pub fn evicted(&self) -> u64 {
        self.evicted
    }
}

/// One surface's own state: which events it no longer shows. It never touches an event.
#[derive(Debug, Clone, Default)]
pub struct Presentation {
    dismissed: BTreeSet<EventId>,
}

impl Presentation {
    /// The musician closed the event's notice on this surface.
    pub fn dismiss(&mut self, id: EventId) {
        self.dismissed.insert(id);
    }
    /// Is the event dismissed on this surface?
    pub fn dismissed(&self, id: EventId) -> bool {
        self.dismissed.contains(&id)
    }
}

/// Events of one class viewed together; each keeps its identity in `events`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group<'a> {
    pub class: Class,
    /// Every event of the group, in the order said.
    pub events: Vec<&'a Event>,
}

impl<'a> Group<'a> {
    /// The number of events (never of subjects).
    pub fn count(&self) -> usize {
        self.events.len()
    }

    /// Each subject once, in the order first said, with its number of events.
    pub fn subjects(&self) -> Vec<(&'a Subject, usize)> {
        let mut out: Vec<(&'a Subject, usize)> = Vec::new();
        for e in &self.events {
            match out.iter_mut().find(|(s, _)| *s == &e.subject) {
                Some((_, n)) => *n += 1,
                None => out.push((&e.subject, 1)),
            }
        }
        out
    }
}

/// The events by class: worst rank first, then in the order each class was first said. A view:
/// no event is merged or dropped.
pub fn grouped<'a>(events: impl IntoIterator<Item = &'a Event>) -> Vec<Group<'a>> {
    let mut groups: Vec<Group<'a>> = Vec::new();
    for e in events {
        match groups.iter_mut().find(|g| g.class.id == e.class.id) {
            Some(g) => g.events.push(e),
            None => groups.push(Group { class: e.class, events: vec![e] }),
        }
    }
    groups.sort_by_key(|g| g.class.rank);
    groups
}

/// The most subjects a summary names in full; past it, it names two and counts the rest.
pub const SUMMARY_NAMES: usize = 3;

/// A group's concise words: its headline, its count of events when more than one, and its subjects
/// ("Recording timing estimated: Vox"; "Recording start shortened (3): Bass (2 takes), Keys";
/// "Recording kept unplaced (9): Bass, Keys and 7 more"). However many subjects, it keeps the
/// headline and the count, so a loss or an uncertainty is never truncated away. No class id.
pub fn summary(g: &Group<'_>) -> String {
    let on = subjects_text(g);
    match g.count() {
        1 => format!("{}: {on}", g.class.headline),
        n => format!("{} ({n}): {on}", g.class.headline),
    }
}

/// A group's subjects in words, at most [`SUMMARY_NAMES`] named, a subject with several events
/// with their number ("Bass (2 takes), Keys"), past the limit two named and the remaining events
/// counted ("Bass, Keys and 7 more"): built, never clipped, so every event is accounted for.
pub fn subjects_text(g: &Group<'_>) -> String {
    let subjects = g.subjects();
    let name = |(s, n): &(&Subject, usize)| if *n > 1 { format!("{} ({n} {})", s.name(), g.class.plural) } else { s.name().to_string() };
    if subjects.len() > SUMMARY_NAMES {
        let named: Vec<String> = subjects[..2].iter().map(name).collect();
        let rest: usize = subjects[2..].iter().map(|(_, n)| n).sum();
        format!("{} and {rest} more", named.join(", "))
    } else {
        subjects.iter().map(name).collect::<Vec<_>>().join(", ")
    }
}

/// The words for `events` of one class said of tracks: one sentence per distinct reason, in the order
/// first said, each with the tracks it happened on ("... took longer than 6 ms. Tracks: Bass, Lead."),
/// past three tracks two named and the rest counted. Every event is accounted for.
pub fn track_sentences<'a>(events: impl IntoIterator<Item = &'a Event>) -> Vec<String> {
    track_sentences_worded(events, |reason, _| reason.to_string())
}

/// [`track_sentences`] with the words of each reason from `words`, which is given the reason as the events
/// have it and whether the sentence is about several tracks.
pub fn track_sentences_worded<'a>(events: impl IntoIterator<Item = &'a Event>, words: impl Fn(&str, bool) -> String) -> Vec<String> {
    let mut by_reason: Vec<Group<'a>> = Vec::new();
    for e in events {
        match by_reason.iter_mut().find(|g| g.events.first().is_some_and(|first| first.reason == e.reason)) {
            Some(g) => g.events.push(e),
            None => by_reason.push(Group { class: e.class, events: vec![e] }),
        }
    }
    let sentence = |g: &Group<'a>| {
        let reason = g.events.first().map_or("", |e| e.reason.as_str());
        let several = g.subjects().len() > 1;
        let label = if several { "Tracks" } else { "Track" };
        format!("{}. {label}: {}.", words(reason, several), subjects_text(g))
    };
    by_reason.iter().map(sentence).collect()
}

/// The groups' summaries in one line, worst first, separated by " · ".
pub fn summary_line(groups: &[Group<'_>]) -> String {
    groups.iter().map(summary).collect::<Vec<_>>().join(" · ")
}

/// Every event of the group, its subject and its reason, nothing left out, under the group's
/// headline: what the full report shows.
pub fn full_text(g: &Group<'_>) -> String {
    let mut out = format!("{} ({}):", g.class.headline, g.count());
    for e in &g.events {
        out.push_str(&format!("\n{}: {}", e.subject.name(), e.reason));
    }
    out
}

/// The complete message of `events` (every group's [`full_text`], worst first): every subject's
/// name and every reason. The one function the later surface reads.
pub fn report<'a>(events: impl IntoIterator<Item = &'a Event>) -> String {
    grouped(events).iter().map(full_text).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
#[path = "notice_tests.rs"]
mod tests;
