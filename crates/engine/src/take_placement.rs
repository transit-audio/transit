//! ADR 0073: a take's placement reference, its shift, its press lead, and the arithmetic that
//! places a take's material from them. Step S1 builds the schema and the arithmetic with every
//! shift zero: nothing here changes where a take lands until activation (S6) writes nonzero
//! shifts.
//!
//! - **Audio** (rule 3.3): a take's origin, the sample placed at the latch position, is
//!   `audio_lead = L_s + L_p + s` session samples after its first sample (`L_s`: ADR 0052's
//!   count-in audio, not recorded yet, so 0; `L_p`: the press lead's length, rule 3.13; `s`: the
//!   shift). Laps are cut over the file's frames less `audio_lead` with lead 0, `audio_lead` is
//!   added to every piece's offset, and the audio part of a pass's end is `max(0, takes_end -
//!   audio_lead)` per take ([`crate::io::pass_end`]). Material before the origin stays in the file.
//! - **MIDI** (rule 3.5): an event's offset `o` since the latch is placed at `o - s`; what is
//!   kept, dropped or a pickup is decided on `o` unshifted, so an event with `0 <= o < s` is lead,
//!   kept and hidden before the clip's start unless the take has a pickup, never dropped.
//! - **Recovery** (rule 3.12): a plan written before S1 has no placement and recovers as today; a
//!   take whose placement was latched but whose shift is missing recovers with shift 0 and says
//!   [`MISSING_SHIFT_NOTE`].

use transit_model::TrackId;
use transit_time::Samples;

/// What a take's performer timed to (rule 2): resolved on the host when the pass is prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reference {
    Heard,
    Monitored,
    Sent,
}

/// A take's placement as its plan carries it (`Recording.takes[i].placement`, rule 3.12): the
/// reference resolved at preparation and the shift latched with the start. Until activation the
/// host writes [`ResolvedPlacement::ZERO`]: no reference resolved (S2 observes it, S6 applies it)
/// and a shift of 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct ResolvedPlacement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<Reference>,
    /// Session samples the take subtracts from today's positions; `None` until it is latched (a
    /// crash before then recovers with 0 and [`MISSING_SHIFT_NOTE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift: Option<Samples>,
}

impl ResolvedPlacement {
    /// What every take carries before activation: no reference applied, a shift of 0.
    pub const ZERO: ResolvedPlacement = ResolvedPlacement { reference: None, shift: Some(0) };
}

/// The latch a pass's press pieces were made against (ADR 0073 amendment 2026-12-13, 4.2): the
/// transport's identity and the latch's output-device frame, as a take file's origin carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LatchId {
    pub transport: u64,
    pub output_frame: u64,
}

/// One piece of a punch's press lead (rule 3.13): `len` session samples of the take file, before
/// its latch, placed at `at` through the transport history. Empty until S5 keeps the press lead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LeadPiece {
    pub at: Samples,
    pub len: Samples,
}

/// A pass's press lead as its MIDI side places it (rule 3.13), in the plan and the MIDI journal's
/// header: the pieces in lead order and the lead's length in session samples they were made for,
/// so a reader can check the pieces against what the journal's own events say (the records of the
/// press lead are the events before the latch the capture flagged as pressed).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PassPress {
    pub pieces: Vec<LeadPiece>,
    pub len: Samples,
    /// The press's replay ring evicted an event that arrived at or after the press: MIDI played
    /// from the press may be missing (ADR 0073 amendment 2026-12-13, part 7.7). Independent of the
    /// timing's quality. Older plans and journals read it as false.
    #[serde(default)]
    pub press_lost: bool,
    /// Each track with a nonzero shift: the lead's pieces walked back by that track's own shift
    /// (rule 3.13; per track because shifts are per track). `pieces` is the walk at shift 0, for
    /// every other track. Absent from a plan or header without such a track.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shifted: Vec<TrackPieces>,
}

/// One MIDI track's press pieces walked back by its own shift (rule 3.13).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackPieces {
    pub track: TrackId,
    pub pieces: Vec<LeadPiece>,
}

impl PassPress {
    /// From pieces in lead order: their total is the lead's length.
    pub fn new(pieces: Vec<LeadPiece>) -> PassPress {
        let len = press_lead(&pieces);
        PassPress { pieces, len, press_lost: false, shifted: Vec::new() }
    }

    /// The pieces, when they describe the lead they claim to (their total is `len`).
    pub fn pieces(&self) -> &[LeadPiece] {
        if press_lead(&self.pieces) == self.len { &self.pieces } else { &[] }
    }

    /// Track `track`'s pieces: its own walk by its shift when the pass has one for it, else the
    /// pass's; empty when they do not describe the lead they claim to.
    pub fn pieces_of(&self, track: TrackId) -> &[LeadPiece] {
        match self.shifted.iter().find(|t| t.track == track) {
            Some(t) if press_lead(&t.pieces) == self.len => &t.pieces,
            Some(_) => &[],
            None => self.pieces(),
        }
    }
}

/// One MIDI track's shift as the journal header carries it (rule 3.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackShift {
    pub track: TrackId,
    pub shift: Samples,
}

/// What [`ResolvedPlacement`] gives placement: the shift, and whether it was missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Shift {
    pub samples: Samples,
    /// The placement was latched but its shift was not written (a crash between the two): the
    /// take recovers with 0 and is marked.
    pub missing: bool,
}

/// What a pass says when its press's replay ring lost MIDI (rule 3.13; amendment 2026-12-13, part
/// 7.7): a possible loss, independent of the timing's quality. It also covers a controller whose
/// state at the press could not be restored (G8 as amended 2026-12-16, N7(b)): the take then starts
/// with that pedal or controller where it was later, and its moves in between are missing.
pub const PRESS_LOST_NOTE: &str = "Some MIDI played just after the Record press may be missing, and a pedal or controller moved then may start the take in its later position: more arrived than could be held until recording began.";

/// What a pass says when the audio engine was interrupted while recording began (option B, ADR
/// 0073 gate 2: the keyed checks K1 and K2): MIDI played just after the press may be missing, and a
/// pedal or controller may start the take where it was earlier OR later than at the press (review
/// delta4 section 3A: the earlier value), so the sentence says "the wrong position". Told apart from
/// [`PRESS_LOST_NOTE`] (more arrived than could be held), which keeps its own words.
pub const PRESS_INTERRUPTED_NOTE: &str = "Some MIDI played just after the Record press may be missing, and a pedal or controller moved then may start the take in the wrong position: the audio engine was interrupted while recording began.";

/// What a pass says when part of its press lead was placed by an estimate (amendment 2026-12-13,
/// part 5; the take-origin reconciliation's words).
pub const PRESS_ESTIMATED_NOTE: &str = crate::take_origin::ESTIMATED;

/// No press lead survived (amendment 2026-12-13, part 5, "No press lead survived").
pub const PRESS_LEAD_LOST_NOTE: &str = crate::take_origin::LOST;

/// The reasons the reconciliation of a take file's origin with its plan gives (amendment
/// 2026-12-13, part 5, in the record's words), each said once per pass: the estimate, a shortened
/// beginning (alone, or followed by the estimate in one message), no press lead surviving, an
/// unverified start. The pass's report carries each to the musician once (independent read N1).
pub const PRESS_ORIGIN_NOTES: [&str; 5] = [
    crate::take_origin::ESTIMATED,
    crate::take_origin::SHORTENED,
    crate::take_origin::SHORTENED_ESTIMATED,
    crate::take_origin::LOST,
    crate::take_origin::UNVERIFIED,
];

/// What a crash-recovered take says when its shift was not written (rule 3.12).
pub const MISSING_SHIFT_NOTE: &str = "This take's timing was recovered without its plug-in delay.";

/// What a crash-recovered External Instrument return says when its shift was not written (rule
/// 3.12 in the terms of the amendment of 2026-12-16): a notice on its track, in place of
/// [`MISSING_SHIFT_NOTE`].
pub const RETURN_RECOVERED_NOTE: &str = "Recovered without the External Instrument's latency applied, so this take may sit late. Its file is kept.";

/// What a crash-recovered hardware insert's return says when its shift was not written, in place
/// of [`RETURN_RECOVERED_NOTE`].
pub const HARDWARE_RETURN_RECOVERED_NOTE: &str =
    "Recovered without the delay before the hardware insert applied, so this take may sit late. Its file is kept.";

/// The sentence a crash-recovered SENT take on `track` says when its shift was not written: a
/// hardware insert's return when the track's input names one and no External Instrument's, an
/// External Instrument's return otherwise. Read from the recovered session (the plan does not
/// record which kind of return the take recorded).
pub fn return_recovered_note(session: &transit_model::Session, track: TrackId) -> &'static str {
    let Some(transit_model::Route::Hardware(input)) = session.track(track).map(|t| &t.mixer.input) else { return RETURN_RECOVERED_NOTE };
    let instrument = session.tracks.iter().any(|t| t.external_instrument().is_some_and(|e| &e.ret == input));
    let insert = session.tracks.iter().any(|t| t.mixer.inserts.iter().flatten().any(|i| i.hardware.as_ref().is_some_and(|h| &h.ret == input)));
    if insert && !instrument { HARDWARE_RETURN_RECOVERED_NOTE } else { RETURN_RECOVERED_NOTE }
}

/// The sentence a take placed by a figure that leaves its timing estimated says, live and at
/// recovery alike (ADR 0073 amendment 2026-12-16, section 3): `track` the take's track, `source`
/// the figure's source ([`crate::io::Take::estimated`], such as "Synth's latency set by hand").
pub fn estimated_note(track: &str, source: &str) -> String {
    format!("Timing estimated on {track}: placed by {source}")
}

/// The shift a take is placed with: none for a plan written before S1 (`None`, as today), the
/// latched one, or 0 and missing. A negative or absent shift is never applied.
pub fn shift_of(placement: Option<&ResolvedPlacement>) -> Shift {
    match placement {
        None => Shift::default(),
        Some(ResolvedPlacement { shift: Some(s), .. }) => Shift { samples: (*s).max(0), missing: false },
        Some(ResolvedPlacement { shift: None, .. }) => Shift { samples: 0, missing: true },
    }
}

/// An External Instrument's return (ADR 0073 amendment 2026-12-16, rule 2.3 as amended): the
/// shift `s = max(0, C − T)`, `c` the latency `C` the instrument's strip counts and the mix
/// compensates, `t` the interface round trip `T` today's position already removes, both in session
/// samples. A returned sample the strip reads at render frame `R` then lands at `R − C`, or at
/// today's `R − T` when `C` is not above `T`: never before it was captured.
pub fn external_return_shift(c: Samples, t: Samples) -> Samples {
    c.max(0).saturating_sub(t.max(0)).max(0)
}

/// The shift a take's input punch-monitoring gate compares by (rule 3.11 as amended 2026-12-16):
/// for an External Instrument's return placed with `s` > 0 its latency `C` (the input read at
/// render frame `R` belongs to `R − C`), otherwise the take's shift. `external`: the take's `C`
/// when it is such a return.
pub fn input_gate_shift(shift: Samples, external: Option<Samples>) -> Samples {
    match external {
        Some(c) if shift > 0 => c.max(0),
        _ => shift.max(0),
    }
}

/// The press lead's length in the file, `L_p` (rule 3.3): the sum of its pieces.
pub fn press_lead(pieces: &[LeadPiece]) -> Samples {
    pieces.iter().fold(0, |n: Samples, p| n.saturating_add(p.len.max(0)))
}

/// The take's origin after its first sample, `audio_lead = L_s + L_p + s` (rule 3.3), every term
/// in session samples and never negative.
pub fn audio_lead(count_in: Samples, press: Samples, shift: Samples) -> Samples {
    count_in.max(0).saturating_add(press.max(0)).saturating_add(shift.max(0))
}

/// The audio part of a pass's end for one take of `len` session samples: `max(0, len -
/// audio_lead)` (ADR 0052 decision 18.6 with rule 3.3's lead).
pub fn take_end(len: Samples, lead: Samples) -> Samples {
    len.saturating_sub(lead).max(0)
}

/// The per-track MIDI shifts of a pass, looked up by track: a header written before S1 carries
/// none, and every track places as today; one written since carries every armed track's, and a
/// track it lacks recovers with 0 and is missing.
#[derive(Debug, Clone, Copy, Default)]
pub struct Shifts<'a>(pub &'a [TrackShift]);

impl Shifts<'_> {
    pub fn of(&self, track: TrackId) -> Shift {
        if self.0.is_empty() {
            return Shift::default();
        }
        match self.0.iter().find(|t| t.track == track) {
            Some(t) => Shift { samples: t.shift.max(0), missing: false },
            None => Shift { samples: 0, missing: true },
        }
    }

    /// Any track recovered without its shift.
    pub fn any_missing<'t>(&self, tracks: impl IntoIterator<Item = &'t TrackId>) -> bool {
        tracks.into_iter().any(|t| self.of(*t).missing)
    }
}

/// The status line for a take that holds only what was played before the record start, in the
/// record's words (ADR 0073 rule 3.3 as corrected at 86e62dc4): kept where it was played, never
/// reported empty.
pub fn lead_only_note(track: &str, seconds: f64, at: &str) -> String {
    format!("{LEAD_ONLY}{track}{LEAD_ONLY_LENGTH}{seconds:.2} s{LEAD_ONLY_MIDDLE}{at}.")
}

const LEAD_ONLY: &str = "The take on ";
const LEAD_ONLY_LENGTH: &str = " contains only ";
const LEAD_ONLY_MIDDLE: &str = " of material placed before the record start. It was kept at ";

/// Is `m` a [`lead_only_note`] (for the Stop report that carries it to the status line)?
pub fn is_lead_only_note(m: &str) -> bool {
    m.starts_with(LEAD_ONLY) && m.contains(LEAD_ONLY_LENGTH) && m.contains(LEAD_ONLY_MIDDLE) && m.ends_with('.')
}

/// Part 5's recovery message (ADR 0073 amendment 2026-12-13) for a take file holding its verified
/// press lead, or the beginning of it, and nothing after the latch: `seconds` of material recovered,
/// the recording ending at the punch point (`at_latch`) or before it. At crash recovery it replaces
/// rule 3.3's lead-only notice ([`lead_only_note`]); the two are never said together.
pub fn recovered_lead_note(seconds: f64, at_latch: bool) -> String {
    let end = if at_latch { RECOVERED_LEAD_AT } else { RECOVERED_LEAD_BEFORE };
    format!("{RECOVERED_LEAD}{seconds:.2} s{RECOVERED_LEAD_MIDDLE}{end}")
}

const RECOVERED_LEAD: &str = "Recovered ";
const RECOVERED_LEAD_MIDDLE: &str = " from the beginning of this recording. ";
const RECOVERED_LEAD_BEFORE: &str = "The recording ended before the punch point.";
const RECOVERED_LEAD_AT: &str = "The recording ended at the punch point.";

/// Is `m` a [`recovered_lead_note`] (for the recovery report that carries it to the musician)?
pub fn is_recovered_lead_note(m: &str) -> bool {
    m.starts_with(RECOVERED_LEAD) && m.contains(RECOVERED_LEAD_MIDDLE) && (m.ends_with(RECOVERED_LEAD_BEFORE) || m.ends_with(RECOVERED_LEAD_AT))
}

#[cfg(test)]
#[path = "take_placement_tests.rs"]
mod tests;
