//! The status line (ADR 0062 section 12, slice S2f): one message and one state, each with a
//! revision, and the rule that decides which of them is shown. Messages are what commands and
//! transitions say (a Note) and the transport's outcomes (an Outcome: "Playing", "Recording",
//! "Stopped", "All MIDI notes off"); the state is the one text [`super::state_text`] derives from
//! the phase ("Play pending", "Count-in", "Record pending", "Stop pending", "All MIDI notes off
//! pending"), so a wait is never a message that could be left behind.
//!
//! Shown: the message when its revision exceeds the state's, else the state, else the message,
//! else nothing. [`StatusLine::transition`] arbitrates once per transport transition, reading the
//! line shown just before it (record section 12, rules 1 to 3). Plain data: no clock is read; the
//! frame time and the epoch time come from the caller ([`crate::status::StatusAge`]).

use super::Outcome;

impl Outcome {
    /// The outcome's text on the status line.
    pub fn text(self) -> &'static str {
        match self {
            Outcome::Playing => "Playing",
            Outcome::Recording => "Recording",
            Outcome::Stopped => "Stopped",
            Outcome::AllNotesOff => "All MIDI notes off",
        }
    }
}

/// What a message is: a transport outcome, or anything else said (a Note).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    Outcome,
    Note,
}

/// The line's message.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusMessage {
    pub text: String,
    pub kind: MessageKind,
    pub rev: u64,
    /// The frame time it was first seen at by the aging clock (`None` until then).
    pub since: Option<f64>,
}

/// The line's state text and its revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusState {
    pub text: &'static str,
    pub rev: u64,
}

/// What the line shows, the input of the arbitration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    Nothing,
    State,
    Outcome,
    Note,
}

/// The status line (record section 12).
#[derive(Debug, Clone, Default)]
pub struct StatusLine {
    message: Option<StatusMessage>,
    state: Option<StatusState>,
    /// The last revision handed out; messages take revisions from 1, so a state kept at revision
    /// 0 is below every message.
    next_rev: u64,
    /// Bumped only by message writes.
    message_rev: u64,
    /// The text of the last message written, kept after it ages out or is cleared.
    last_written: String,
    /// The last non-empty line presented, with the epoch time the caller supplied; kept after the
    /// message ages out (the diagnostics report reads it).
    last_shown: Option<(u64, String)>,
}

impl StatusLine {
    fn fresh(&mut self) -> u64 {
        self.next_rev += 1;
        self.next_rev
    }

    /// The line shown now.
    pub fn shown(&self) -> &str {
        match (&self.message, &self.state) {
            (Some(m), Some(s)) if m.rev > s.rev => &m.text,
            (_, Some(s)) => s.text,
            (Some(m), None) => &m.text,
            (None, None) => "",
        }
    }

    /// What the line shows now.
    pub fn shows(&self) -> Shows {
        match (&self.message, &self.state) {
            (Some(m), Some(s)) if m.rev > s.rev => Self::kind_of(m),
            (_, Some(_)) => Shows::State,
            (Some(m), None) => Self::kind_of(m),
            (None, None) => Shows::Nothing,
        }
    }

    fn kind_of(m: &StatusMessage) -> Shows {
        match m.kind {
            MessageKind::Outcome => Shows::Outcome,
            MessageKind::Note => Shows::Note,
        }
    }

    fn write(&mut self, text: String, kind: MessageKind) {
        let rev = self.fresh();
        self.message_rev += 1;
        self.last_written.clone_from(&text);
        self.message = Some(StatusMessage { text, kind, rev, since: None });
    }

    /// Say `text` (a Note). It takes a new revision when it differs from the line shown, so the
    /// same text written again is not restarted (as an equal string was not before); an empty
    /// text clears the message.
    pub fn set(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            self.clear();
        } else if self.shown() != text {
            self.write(text, MessageKind::Note);
        } else {
            self.last_written = text;
        }
    }

    /// Say `text` again with a new revision even when it is shown already (a progress line
    /// rewritten every poll, #216): its aging restarts.
    pub fn say_again(&mut self, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            self.clear();
        } else {
            self.write(text, MessageKind::Note);
        }
    }

    /// Remove the message (the state, if any, shows).
    pub fn clear(&mut self) {
        if self.message.take().is_some() {
            self.message_rev += 1;
        }
    }

    /// The text of the last message written (what a command that just wrote its refusal
    /// returns), kept after the message ages out.
    pub fn last_text(&self) -> String {
        self.last_written.clone()
    }

    /// Bumped only by message writes: a state change never moves it.
    pub fn message_rev(&self) -> u64 {
        self.message_rev
    }

    /// The live state text, if any.
    pub fn state(&self) -> Option<&'static str> {
        self.state.map(|s| s.text)
    }

    /// The message, if any.
    pub fn message(&self) -> Option<&StatusMessage> {
        self.message.as_ref()
    }

    /// The last non-empty line presented and its epoch time.
    pub fn last_shown(&self) -> Option<&(u64, String)> {
        self.last_shown.as_ref()
    }

    /// The line `text` was presented at `epoch` (the aging clock calls this when the presented
    /// line changes and is not empty).
    pub fn presented(&mut self, epoch: u64, text: String) {
        self.last_shown = Some((epoch, text));
    }

    /// The revision the next write takes is after this one: a transition's writes are told apart
    /// by it.
    pub fn mark(&self) -> u64 {
        self.next_rev
    }

    /// [`Self::transition`] for a transition whose own writes began after revision `start` and
    /// whose first state-making request was submitted at revision `submitted` (`start` when none
    /// was): a message the transition wrote before that submission is replaced by the state text
    /// live after it, so the arbitration reads the line as it was when the request was submitted.
    /// A message written before the transition, or after the submission, is arbitrated as usual.
    pub fn transition_after(&mut self, start: u64, submitted: u64, state: Option<&'static str>, outcome: Option<Outcome>) {
        if state.is_some() && self.message.as_ref().is_some_and(|m| m.rev > start && m.rev <= submitted) {
            self.message = None;
        }
        self.transition(state, outcome);
    }

    /// The aging clock's access to the message.
    pub(crate) fn message_mut(&mut self) -> Option<&mut StatusMessage> {
        self.message.as_mut()
    }

    /// One transport transition, arbitrated with the line shown just before it (record section
    /// 12): `state` is the state text live after it, `outcome` the transition's own outcome.
    /// (1) A new state text takes a fresh revision when the line showed a state text, nothing or
    /// an Outcome; when it showed a Note, the state keeps the old state's revision, or 0. (2) An
    /// outcome is written as an Outcome only when the line showed a state text or nothing and no
    /// state text is live after. (3) A transition with no outcome of its own clears an Outcome.
    pub fn transition(&mut self, state: Option<&'static str>, outcome: Option<Outcome>) {
        let before = self.shows();
        match state {
            None => self.state = None,
            Some(text) if self.state.is_some_and(|s| s.text == text) => {}
            Some(text) => {
                let rev = if before == Shows::Note { self.state.map_or(0, |s| s.rev) } else { self.fresh() };
                self.state = Some(StatusState { text, rev });
            }
        }
        match outcome {
            Some(o) => {
                if matches!(before, Shows::State | Shows::Nothing) && self.state.is_none() {
                    self.write(o.text().to_string(), MessageKind::Outcome);
                }
            }
            None => {
                if self.message.as_ref().is_some_and(|m| m.kind == MessageKind::Outcome) {
                    self.message = None;
                }
            }
        }
    }
}

/// Test only: the line read as the text it shows.
#[cfg(test)]
impl std::ops::Deref for StatusLine {
    type Target = str;
    fn deref(&self) -> &str {
        self.shown()
    }
}

/// Test only: the line formats as the text it shows.
#[cfg(test)]
impl std::fmt::Display for StatusLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.shown())
    }
}

/// Test only: two lines are equal when they show the same text.
#[cfg(test)]
impl PartialEq for StatusLine {
    fn eq(&self, other: &StatusLine) -> bool {
        self.shown() == other.shown()
    }
}

#[cfg(test)]
impl PartialEq<&str> for StatusLine {
    fn eq(&self, other: &&str) -> bool {
        self.shown() == *other
    }
}

#[cfg(test)]
impl PartialEq<str> for StatusLine {
    fn eq(&self, other: &str) -> bool {
        self.shown() == other
    }
}

#[cfg(test)]
impl PartialEq<String> for StatusLine {
    fn eq(&self, other: &String) -> bool {
        self.shown() == other
    }
}

#[cfg(test)]
#[path = "status_line_tests.rs"]
mod status_line_tests;
