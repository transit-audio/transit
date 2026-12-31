//! The plan of a recording: what crash recovery and Stop place it by (moved from `recording.rs` for the
//! file-size budget; unchanged).

use super::*;

/// A recording's plan, made when it starts: each record-enabled track's take file, where the
/// takes start on the timeline, the loop length they split into when loop recording, and the
/// punch range they're trimmed to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recording {
    pub start: Samples,
    pub pass: Option<Samples>,
    pub punch: Option<Range>,
    /// The input's sample rate, which the take files are written at.
    pub rate: u32,
    pub takes: Vec<Take>,
    /// The MIDI take journal of the pass, if MIDI is being recorded (crash recovery rebuilds the
    /// clip from it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_journal: Option<PathBuf>,
    /// The pass's MIDI clips are already in the session this plan was saved with, so recovery
    /// discards the journal instead of rebuilding them (set once Stop has placed the clips).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub midi_placed: bool,
    /// The loop the transport cycled over while the takes recorded (the host's `take_cycle`),
    /// `None` when it played straight through. Without `pass`, a take that ran past its end is
    /// cut at each wrap, a take per lap (#567); recovery cuts the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle: Option<Range>,
    /// Where the pass ended, in samples since the latch (set at Stop, so never in a plan crash
    /// recovery reads). Every track of the pass is cut into laps through it, so audio and MIDI
    /// decide from the same end whether the transport wrapped (#567); without it, the end is
    /// worked out from the plan's take files and journal ([`pass_end`]).
    ///
    /// Its coordinates (ADR 0073 rules 3.3 and 3.5), the same from Stop and from recovery: samples
    /// since the latch with every MIDI term AS CAPTURED, unshifted (an event's `offset + 1`, the
    /// clock of `RecEvent::offset` and of Stop), so whether an event belongs to the pass is a
    /// capture fact decided on its unshifted offset (`midi_take::build_takes`, #808), and a MIDI
    /// track's laps run through its placed end `end - s` as its held notes end at `stop - s`. Stop's
    /// audio term counts from the take's origin (`max(0, takes_end - audio_lead)`, rule 3.3), never
    /// more than the take's capture extent; recovery's counts the file as captured, from the latch
    /// (round 3's L2: its shift not removed); the audio is cut at `end + audio_lead`. The shift is
    /// applied in one place, the MIDI builder; at shift 0 every term is as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Samples>,
    /// The count-in the pass played before its latch, in session samples: `Some(0)` for a pass
    /// without one, `None` for a plan written before this field existed (ADR 0052 decision 8).
    /// A note-on in `[-n, 0)` since the latch is a pickup, and the take's clip then covers the
    /// whole count-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_in: Option<Samples>,
    /// The identity of the pass (ADR 0039 amendment 2026-12-08, O.4.1): minted by the host when the
    /// pass begins, before capture, and carried by every plan of it (the one autosaved while it
    /// records and the one Stop falls back to). Its initial refusal tags what it lists with it.
    /// `None` in a plan an older build wrote; `pass` stays the loop length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_id: Option<transit_model::PassId>,
    /// The pass punched in while playing, at its latch (ADR 0069 section 4.3, S2): its first piece
    /// starts at a punch edge and gets the player's controller state there. `false` in a plan an
    /// older build wrote.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub punch_in: bool,
    /// A punch's press lead on the MIDI side (ADR 0073 rule 3.13): its pieces, and the lead's length
    /// they were made for. `None` without a press.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press: Option<crate::take_placement::PassPress>,
    /// The pass records its punch takes with a take-origin chunk (ADR 0073 amendment 2026-12-13,
    /// 4.3): a take file of this pass without one was stripped, never a legacy recording.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub press_format: bool,
    /// The latch the pass's press pieces were made against (4.2): a take file's origin from
    /// another transport run or latch does not match them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latch_id: Option<crate::take_placement::LatchId>,
    /// The pass records MIDI (ADR 0073 amendment 2026-12-13, part 7.8): set at preparation, apart
    /// from `midi_journal`, which names the journal only once its header is written. A plan of a
    /// pass expecting MIDI that names no journal is never read as a pass without MIDI: recovery
    /// looks for the journal that names the pass. `false` in a plan an older build wrote.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub midi_expected: bool,
    /// The MIDI tracks armed for the pass, set at preparation with `midi_expected` (the journal's
    /// header names them too, but only once it is written whole): recovery names them when the
    /// pass's journal cannot say (the coordinator's R1, 2026-12-16). Empty without MIDI, and in a
    /// plan an older build wrote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi_tracks: Vec<TrackId>,
    /// Why the pass cannot be placed whatever the session holds (#846): the recorder could not
    /// place its start on the audio its take files hold. Set at Stop; every placement of the pass,
    /// recovery included, keeps it not placed with this reason. `None` for a placeable pass and in
    /// a plan an older build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplaced: Option<String>,
    /// The pass was recorded while following an external clock (#940): recovery places it only with
    /// its `end`. `None` for every other pass and in a plan an older build wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followed: Option<super::FollowedPass>,
}

impl Recording {
    /// A plan for takes latched at `start`, recorded straight through.
    pub fn new(start: Samples) -> Recording {
        Recording {
            start,
            pass: None,
            punch: None,
            rate: 0,
            takes: Vec::new(),
            midi_journal: None,
            midi_placed: false,
            cycle: None,
            end: None,
            count_in: None,
            pass_id: None,
            punch_in: false,
            press: None,
            press_format: false,
            midi_expected: false,
            midi_tracks: Vec::new(),
            latch_id: None,
            unplaced: None,
            followed: None,
        }
    }
}

/// One track's take file.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Take {
    pub track: TrackId,
    pub path: PathBuf,
    pub channels: usize,
    /// The placement latched for this take (ADR 0073 rule 3.12): `None` in a plan written before
    /// it existed, which places as today; until activation every take carries a shift of 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::take_placement::ResolvedPlacement>,
    /// The punch's press lead in the file before the latch (rule 3.13): empty until S5 keeps it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub press_lead: Vec<crate::take_placement::LeadPiece>,
    /// The punch's press lead was dropped (ADR 0073 rule 3.13): the file starts at the latch and
    /// the take is approximate, said when it is recovered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub press_dropped: bool,
    /// The press lead's length in file frames, `L` (ADR 0073 amendment 2026-12-13, 2.4): the
    /// pieces cover `Q(L)` session samples, and a take file's origin of another length does not
    /// match them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_frames: Option<u64>,
    /// How many file frames after its press the take begins, when its lead was shortened (#846): what
    /// is missing, apart from how it is placed. None: nothing, or not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press_missing: Option<u64>,
    /// The source of the figure the take's shift was placed by, when that figure leaves its timing
    /// estimated (ADR 0073 amendment 2026-12-16, sections 3 and 7): what follows "placed by" in
    /// the pass's sentence, such as "Synth's latency set by hand". Written with the latched shift,
    /// so recovery says what the live pass said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated: Option<String>,
}

impl Take {
    /// A take with no placement recorded: placed as a plan written before ADR 0073 is.
    pub fn new(track: TrackId, path: PathBuf, channels: usize) -> Take {
        Take {
            track,
            path,
            channels,
            placement: None,
            press_lead: Vec::new(),
            press_dropped: false,
            press_frames: None,
            press_missing: None,
            estimated: None,
        }
    }

    /// The shift this take is placed with ([`crate::take_placement::shift_of`]).
    pub fn shift(&self) -> crate::take_placement::Shift {
        crate::take_placement::shift_of(self.placement.as_ref())
    }

    /// Its origin after its first sample, `audio_lead` (rule 3.3): the press lead and the shift;
    /// ADR 0052's count-in audio is not recorded yet (its slice 10), so `L_s` is 0.
    pub fn audio_lead(&self) -> Samples {
        crate::take_placement::audio_lead(0, crate::take_placement::press_lead(&self.press_lead), self.shift().samples)
    }
}
