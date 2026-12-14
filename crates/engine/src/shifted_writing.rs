//! The temporary refusal of automation writing beside a shifted take (ADR 0073 Part 4 as amended
//! for v0.8.0 by the maintainer's ruling of 2026-12-14, concession 1; issue #829 tracks the full
//! capability).
//!
//! A take recorded under HEARD or SENT placement can be moved earlier by its placement shift `s`
//! (ADR 0073 rule 3.3). Automation written by hand at the same time acted on the input before it was
//! moved, and writing it at the right place needs the deferred shifted-writing work (S4). Until that
//! lands, **no automation is written on a track whose take may be shifted**, whatever the lane: the
//! recording keeps its correct placement and the ride is written in a separate pass.
//!
//! - Record and punch-in proceed (the maintainer's ruling 1 of 2026-12-14: refuse automation
//!   writing, not recording). A track the pass records whose take may be shifted writes no
//!   automation for the pass; one already writing at the press (an active write, a Write-mode
//!   track, a continuing latch, or a write that ended inside the capture interval the take can
//!   retain, the press lead included: [`conflicts_with_capture`]) has its run ended and is told
//!   once, at the start: [`writing_unavailable`].
//! - While a record operation is engaged (pending or running), an operation that would begin writing
//!   on such a track is refused before its value, gesture, mode, undo history or document changes:
//!   [`writing_refusal`]. The recording keeps running.
//! - A track whose shift is known to be zero, a track the pass does not record, a bus and ordinary
//!   playback are unrestricted. An idle Touch or Latch mode is no conflict: only an actual writing
//!   operation is.
//!
//! This is a deliberate product limitation for v0.8.0, not permission for silent data loss or
//! incorrect placement: every refusal is announced, and a refused operation changes nothing.
//! The rule is pure; what a take's shift outlook is comes from one host function that activation
//! (S6) supplies. Before S6 nothing is shifted, so nothing is refused in practice.

use transit_time::Samples;

/// What is known of a recording take's placement shift (ADR 0073 rule 3.3): before the latch,
/// whether its reference can give a nonzero shift; after it, the latched shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShiftOutlook {
    /// The shift is known to be zero (MONITORED, or no activation yet): nothing is restricted.
    #[default]
    KnownZero,
    /// Not latched yet, and the take's reference can give a nonzero shift.
    Possible,
    /// Latched at this many session samples.
    Latched(Samples),
}

impl ShiftOutlook {
    /// The take is or may be placed with a nonzero shift.
    #[must_use]
    pub fn may_shift(self) -> bool {
        match self {
            ShiftOutlook::KnownZero => false,
            ShiftOutlook::Possible => true,
            ShiftOutlook::Latched(s) => s != 0,
        }
    }
}

/// What a track's take would be placed with, as the host's one seam reports it: the shift outlook
/// and the length of input before the Record press the take can retain (ADR 0073 rule 3.13's press
/// lead; 0 where no press lead is kept).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShiftedTake {
    pub outlook: ShiftOutlook,
    pub press_lead: Samples,
}

/// Whether writing automation on a track that records the take `take` is refused: on any lane, when
/// the take may be shifted (the narrower rule approved 2026-12-14; no lane is exempt).
#[must_use]
pub fn refuses_writing(take: ShiftedTake) -> bool {
    take.outlook.may_shift()
}

/// Whether a track's writing conflicts with a Record pressed at `press` (session samples): it
/// writes now (`active`: an open run, a Write-mode track, a held control or a continuing latch), or
/// its last write ended at `last_written` inside the interval the take can retain before the press
/// (`[press - press_lead, press]`, both edges included: a write that ended later in the timeline
/// than the press, in an earlier lap of a loop or before a backward locate, is outside it).
#[must_use]
pub fn conflicts_with_capture(active: bool, last_written: Option<Samples>, press: Samples, press_lead: Samples) -> bool {
    active || last_written.is_some_and(|end| end >= press.saturating_sub(press_lead.max(0)) && end <= press)
}

/// The refusal of an operation that would begin writing the lane named `lane` on `track` while a
/// record operation is engaged, when its take may be shifted; `None` when admitted.
#[must_use]
pub fn writing_refusal(take: ShiftedTake, lane: &str, track: &str) -> Option<String> {
    refuses_writing(take)
        .then(|| format!("{lane} automation can't be written on {track} while recording a shifted take. Your recording is still running."))
}

/// The notice when automation writing is refused on `tracks` (their names) during a recording
/// whose takes may be shifted (the maintainer's rulings 1 and 3 of 2026-12-14): the recording goes
/// on; what is unavailable, where, and how to resolve it, in the musician's words.
#[must_use]
pub fn writing_unavailable(tracks: &[String]) -> String {
    let (names, these) = match tracks {
        [one] => (one.clone(), "this track"),
        [rest @ .., last] => (format!("{} and {last}", rest.join(", ")), "these tracks"),
        [] => (String::new(), "these tracks"),
    };
    format!(
        "Automation writing is unavailable on {names} during latency-compensated recording. The recording continues: write automation on {these} after recording stops."
    )
}

#[cfg(test)]
#[path = "shifted_writing_tests.rs"]
mod tests;
