//! The status line's lifetime (#203): a message ages out after [`STATUS_SECS`] of the frame clock
//! the UI already has, so a refused command's error does not sit in the bar until the next
//! message. Only the message ages (ADR 0062 section 12): the transport's state text is derived
//! from the phase and stays while the phase lasts. The last line presented is kept, with its
//! time, for the Copy diagnostics report ([`StatusLine::last_shown`]).

use crate::host::lifecycle::StatusLine;

/// How long a status message stays, seconds of the frame clock.
pub const STATUS_SECS: f64 = 8.0;

/// `lines`, said by different things, as one status line in their order: a line that does not end a
/// sentence gets its period before the next.
pub fn together(lines: impl IntoIterator<Item = String>) -> String {
    let mut said = String::new();
    for line in lines.into_iter().filter(|l| !l.is_empty()) {
        if !said.is_empty() {
            said.push_str(if said.ends_with(['.', '!', '?']) { " " } else { ". " });
        }
        said.push_str(&line);
    }
    said
}

#[derive(Debug)]
pub struct StatusAge {
    /// The line presented at the last tick, so a change is stamped for the report.
    seen: String,
    /// How long a message stays, seconds of the frame clock; `None` holds it until replaced.
    span: Option<f64>,
}

impl Default for StatusAge {
    /// The app's: a message ages out after [`STATUS_SECS`].
    fn default() -> Self {
        StatusAge { seen: String::new(), span: Some(STATUS_SECS) }
    }
}

impl StatusAge {
    /// A message stays until the next one; the last one is still kept for the report. The crate's
    /// tests use it: their harnesses frame while they wait on background threads for a wall-clock
    /// span, so 8 s of their frame clock is wall time, and a status assertion after such a wait
    /// would depend on the host's speed (E49). The tests of the aging opt in with `default()`.
    pub fn held() -> Self {
        StatusAge { span: None, ..Self::default() }
    }

    /// Once a frame. `now` is the frame clock, `epoch` the wall time stamped on the line kept for
    /// the report. A message is counted from the first tick that sees it (a progress writer that
    /// says its text again restarts it and restamps the report's line, [`StatusLine::say_again`],
    /// #216). Returns the seconds until the message is due to clear, when one is waiting to.
    pub fn tick(&mut self, line: &mut StatusLine, now: f64, epoch: u64) -> Option<f64> {
        if let Some(m) = line.message_mut()
            && m.since.is_none()
        {
            m.since = Some(now);
        }
        if line.take_said_again() {
            // Said again: presented anew, so the report's time is this tick's.
            self.seen.clear();
        }
        self.present(line, epoch);
        let span = self.span?;
        let since = line.message()?.since?;
        let left = span - (now - since);
        if left <= 0.0 {
            line.clear();
            self.present(line, epoch);
            return None;
        }
        Some(left)
    }

    /// The presented line changed: kept for the report when it is not empty.
    fn present(&mut self, line: &mut StatusLine, epoch: u64) {
        if line.shown() != self.seen {
            self.seen = line.shown().to_string();
            if !self.seen.is_empty() {
                line.presented(epoch, self.seen.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> StatusLine {
        let mut line = StatusLine::default();
        line.set(text);
        line
    }

    #[test]
    fn a_message_clears_after_the_span_of_frames() {
        let mut age = StatusAge::default();
        let mut status = line("Command failed: no such port");
        for frame in 0..=480 {
            age.tick(&mut status, f64::from(frame) / 60.0, 1000);
        }
        assert!(status.is_empty(), "8 s of 60 Hz frames clears it");
        let mut again = line("x");
        let mut a = StatusAge::default();
        a.tick(&mut again, 0.0, 1);
        a.tick(&mut again, STATUS_SECS - 0.1, 1);
        assert_eq!(again, "x", "still there just before the span");
    }

    #[test]
    fn a_newer_message_replaces_the_older_one_at_once_and_restarts_the_clock() {
        let mut age = StatusAge::default();
        let mut status = line("first");
        age.tick(&mut status, 0.0, 10);
        status.set("second");
        age.tick(&mut status, 7.9, 11);
        assert_eq!(status, "second", "the replacement shows at once");
        age.tick(&mut status, 9.0, 12);
        assert_eq!(status, "second", "and has its own span, not the first one's remainder");
        age.tick(&mut status, 7.9 + STATUS_SECS + 0.1, 13);
        assert!(status.is_empty());
    }

    #[test]
    fn the_last_message_survives_the_clearing_with_its_time() {
        let mut age = StatusAge::default();
        let mut status = line("midi.map: no such control");
        age.tick(&mut status, 0.0, 1_700_000_000);
        age.tick(&mut status, 20.0, 1_700_000_020);
        assert!(status.is_empty());
        assert_eq!(status.last_shown(), Some(&(1_700_000_000, "midi.map: no such control".to_string())));
    }

    #[test]
    fn a_progress_text_rewritten_every_poll_never_clears_and_a_plain_message_still_does() {
        let mut age = StatusAge::default();
        let mut status = StatusLine::default();
        // 10 s of 60 Hz frames, the progress writer polling every 0.1 s with the same text.
        for frame in 0..=600 {
            if frame % 6 == 0 {
                status.say_again("Importing loop 90.wav… 0%");
            }
            age.tick(&mut status, f64::from(frame) / 60.0, 1000);
            assert_eq!(status, "Importing loop 90.wav… 0%", "frame {frame}");
        }
        // The writer stops: it clears 8 s after its last write.
        let stopped = 10.0;
        age.tick(&mut status, stopped + STATUS_SECS - 0.1, 1001);
        assert!(!status.is_empty());
        age.tick(&mut status, stopped + STATUS_SECS + 0.1, 1002);
        assert!(status.is_empty());
        // Said once (no `say_again`), the same text clears at 8 s (the plain message).
        let mut plain = line("Command failed: x");
        let mut a = StatusAge::default();
        for frame in 0..=540 {
            a.tick(&mut plain, f64::from(frame) / 60.0, 1);
        }
        assert!(plain.is_empty());
    }

    /// A progress writer that says the same text again restamps the line kept for the report
    /// (today's `StatusAge::restart`, #216): Copy diagnostics carries the latest poll's time.
    #[test]
    fn a_progress_text_said_again_restamps_the_report_line() {
        let mut line = StatusLine::default();
        let mut age = StatusAge::default();
        line.say_again("Importing loop.wav. 0%");
        age.tick(&mut line, 0.0, 100);
        assert_eq!(line.last_shown(), Some(&(100, "Importing loop.wav. 0%".to_string())));
        line.say_again("Importing loop.wav. 0%");
        age.tick(&mut line, 1.0, 101);
        assert_eq!(line.last_shown(), Some(&(101, "Importing loop.wav. 0%".to_string())), "said again: restamped");
        age.tick(&mut line, 2.0, 102);
        assert_eq!(line.last_shown(), Some(&(101, "Importing loop.wav. 0%".to_string())), "not said again: kept");
    }

    /// Record section 12, S2f's activation: each differing write is a fresh message, so a text
    /// restored within one frame (A, then B and A before the next tick) is counted from the next
    /// tick, not from A's first one; the report's line, the same text, keeps its time.
    #[test]
    fn a_text_restored_within_a_frame_is_a_fresh_message() {
        let mut age = StatusAge::default();
        let mut status = line("A");
        age.tick(&mut status, 0.0, 1);
        status.set("B");
        status.set("A");
        age.tick(&mut status, 8.1, 2);
        assert_eq!(status, "A", "counted from the tick at 8.1 s");
        assert_eq!(status.last_shown(), Some(&(1, "A".to_string())));
        age.tick(&mut status, 8.1 + STATUS_SECS + 0.1, 3);
        assert!(status.is_empty());
    }

    #[test]
    fn a_state_text_stays_and_a_message_above_it_ages_back_to_it() {
        let mut age = StatusAge::default();
        for text in ["Count-in", "Record pending"] {
            let mut status = StatusLine::default();
            status.transition(Some(text), None);
            age.tick(&mut status, 0.0, 1);
            age.tick(&mut status, 100.0, 2);
            assert_eq!(status, text, "a state never ages");
            status.set("Busy");
            age.tick(&mut status, 101.0, 3);
            assert_eq!(status, "Busy");
            age.tick(&mut status, 101.0 + STATUS_SECS + 0.1, 4);
            assert_eq!(status, text, "the message aged out; the state shows again");
        }
    }

    #[test]
    fn a_held_message_stays_until_replaced_and_is_still_kept_for_the_report() {
        let mut age = StatusAge::held();
        let mut status = line("Added /tmp/x to Locations");
        age.tick(&mut status, 0.0, 5);
        assert_eq!(age.tick(&mut status, 100.0, 6), None, "no clearing is scheduled");
        assert_eq!(status, "Added /tmp/x to Locations");
        assert_eq!(status.last_shown(), Some(&(5, "Added /tmp/x to Locations".to_string())));
    }

    /// Record section 12: `last_shown` follows the line actually presented (a state text too),
    /// with the epoch time supplied when it appeared, and is kept once the line is empty.
    #[test]
    fn last_shown_tracks_the_presented_line_and_survives_expiry() {
        let mut age = StatusAge::default();
        let mut status = line("Saved");
        status.transition(Some("Play pending"), None);
        age.tick(&mut status, 0.0, 10);
        assert_eq!(status.last_shown(), Some(&(10, "Saved".to_string())), "the Note is on top");
        age.tick(&mut status, STATUS_SECS + 1.0, 20);
        assert_eq!(status, "Play pending");
        assert_eq!(status.last_shown(), Some(&(20, "Play pending".to_string())), "presented once the Note aged out");
        status.transition(None, None);
        age.tick(&mut status, STATUS_SECS + 2.0, 30);
        assert_eq!(status, "");
        assert_eq!(status.last_shown(), Some(&(20, "Play pending".to_string())), "kept while the line is empty");
    }

    #[test]
    fn the_report_carries_the_last_error() {
        let report = crate::diagnostics::Report { last_status: Some((1_700_000_000, "bad midi.map".into())), ..Default::default() };
        let text = report.render(&crate::diagnostics::Redaction::default());
        assert!(text.contains("Last status message (2023-11-14 22:13 UTC): bad midi.map"), "{text}");
        let text = crate::diagnostics::Report::default().render(&crate::diagnostics::Redaction::default());
        assert!(text.contains("Last status message: none"), "{text}");
    }
}
