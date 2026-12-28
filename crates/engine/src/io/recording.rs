//! Recording file planning and take placement.

use super::*;

#[path = "recording_take_files.rs"]
mod take_files;
use take_files::*;

/// The record-enabled audio tracks, each with the input channels it records (those its input
/// route resolves to on this machine, [`transit_model::resolve_input`]; `usize::MAX`, a channel no
/// frame has, where it is silent) and a new take file `<track>_<NN>.wav` in the `Audio Files` of the
/// session's folder (`unsaved_dir` until it is saved).
pub fn plan_takes(e: &Engine, unsaved_dir: &Path, input_channels: usize) -> Vec<(TrackId, Vec<usize>, PathBuf)> {
    plan_takes_with(e, unsaved_dir, input_channels, e.io_map().system_audio.map(usize::from))
}

/// The machine's table as the open recorder delivers it: its own channels (the live input without
/// the System Audio pair that starts at `system_audio`) are the open input's.
fn recording_table(e: &Engine, input_channels: usize, system_audio: Option<usize>) -> transit_model::IoMap {
    let mut io = e.io_map().clone();
    io.system_audio = system_audio.and_then(|c| u16::try_from(c).ok());
    let own = system_audio.unwrap_or(input_channels).min(transit_model::MAX_DEVICE_CHANNELS);
    io.inputs = u16::try_from(own).unwrap_or(u16::MAX);
    io
}

/// [`plan_takes`] for an input whose System Audio pair (#268) starts at `system_audio`, as the open
/// recorder says (`None`: it does not run, and a track on it records silence).
pub fn plan_takes_with(e: &Engine, unsaved_dir: &Path, input_channels: usize, system_audio: Option<usize>) -> Vec<(TrackId, Vec<usize>, PathBuf)> {
    let io = recording_table(e, input_channels, system_audio);
    let dir = e.path.as_deref().and_then(|p| Path::new(p).parent()).unwrap_or(unsaved_dir);
    let s = e.session();
    let take_no = s.sources.len() + 1;
    s.tracks
        .iter()
        .filter(|t| t.mixer.record_arm && t.kind == TrackKind::Audio && !t.inactive)
        .map(|t| {
            // The same resolution as the mix's input monitoring. An unavailable route, a channel
            // the input lacks and System Audio that does not run record silence, never another
            // channel ([`input_refusal`] refuses the first before a take starts).
            let width = t.channels();
            let inputs = match &t.mixer.input {
                transit_model::Route::Hardware(h) => match transit_model::resolve_input(&io, h, width) {
                    Ok(route) => route.into_iter().map(|c| c.map_or(usize::MAX, usize::from)).collect(),
                    Err(_) => vec![usize::MAX; width],
                },
                _ => (0..width).map(|k| k % input_channels.max(1)).collect(),
            };
            let file = |n: usize| dir.join("Audio Files").join(format!("{}_{n:02}.wav", sanitize_name(&t.name)));
            // Never a name whose refused start's kept file, or audio from before it, is there: a file
            // beside a take belongs to that one take.
            let free = |p: &PathBuf| !p.exists() && !super::start_refused(p) && !transit_model::earlier_audio_file(p).exists();
            let path = (take_no..take_no + 1_000).map(file).find(free).unwrap_or_else(|| file(take_no));
            (t.id, inputs, path)
        })
        .collect()
}

/// Why recording cannot start: every record-enabled audio track whose input route is unavailable
/// on this machine (an input path with an output path's name or a channel past the open input, a
/// label naming a channel the input lacks, or a name the table does not hold; ADR 0015, amendment
/// for #431, rule 10, and the ruling of 2026-11-20), with the name. `input_channels` and
/// `system_audio` are the open recorder's, as for [`plan_takes_with`]. `None` when every armed
/// input resolves. Such a track would otherwise record silence; it never records another channel.
pub fn input_refusal(e: &Engine, input_channels: usize, system_audio: Option<usize>) -> Option<String> {
    let io = recording_table(e, input_channels, system_audio);
    let why: Vec<String> = e
        .session()
        .tracks
        .iter()
        .filter(|t| t.mixer.record_arm && t.kind == TrackKind::Audio && !t.inactive)
        .filter_map(|t| match &t.mixer.input {
            transit_model::Route::Hardware(h) => transit_model::resolve_input(&io, h, t.channels())
                .err()
                .map(|why| format!("track `{}` cannot record: the input `{h}` is unavailable ({why})", t.name)),
            _ => None,
        })
        .collect();
    (!why.is_empty()).then(|| why.join("; "))
}

/// Why recording cannot start because of a freeze (#25): every armed, active track that holds clips
/// and is frozen, with its name. What it recorded could not be placed (a pass never changes what a
/// frozen track renders), and it is never left out of the pass in silence. `None` when there is
/// none.
pub fn frozen_refusal(e: &Engine) -> Option<String> {
    let why: Vec<String> = e
        .session()
        .tracks
        .iter()
        .filter(|t| t.mixer.record_arm && t.kind.has_playlist() && !t.inactive && t.freeze.is_some())
        .map(|t| format!("track `{}` cannot record: it is frozen (unfreeze it first)", t.name))
        .collect();
    (!why.is_empty()).then(|| why.join("; "))
}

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
        }
    }
}

/// Where the pass of `plan` ended, in samples since the latch: its `end` when Stop set it, else
/// the furthest of its take files (at the session rate) and its MIDI journal's last event, as
/// crash recovery finds them (its audio and MIDI paths read the same files, so they agree): the
/// events of a complete journal or the complete records of a cut-off one, none of a malformed or
/// unreadable one (ADR 0039 amendment 2026-12-08, O.5.1). `None` when the plan names neither.
pub fn pass_end(e: &Engine, plan: &Recording) -> Option<Samples> {
    if plan.end.is_some() {
        return plan.end;
    }
    // The audio term AS CAPTURED, as the journal's (round 3's L2): each file from the latch, its
    // press lead not counted, its shift not removed. Placed, a shifted take's term would end the pass
    // `s` short of Stop's and cut the MIDI tracks' laps short. At shift 0 it is `audio_end`.
    let audio = plan
        .takes
        .iter()
        .filter_map(|t| {
            takes_end(e, std::iter::once(t.path.as_path())).map(|n| {
                let lead = lead_of(plan, t.track);
                let shift = plan.takes.iter().find(|x| x.track == t.track).map_or(0, |x| x.shift().samples);
                crate::take_placement::take_end(n, lead.saturating_sub(shift).max(0))
            })
        })
        .max();
    let midi = plan
        .midi_journal
        .as_deref()
        .and_then(|j| match crate::midi_journal::read_journal(j) {
            crate::midi_journal::Reading::Complete(j) | crate::midi_journal::Reading::CutOff(j) => Some(j),
            crate::midi_journal::Reading::Malformed(_) | crate::midi_journal::Reading::ReadError(_) => None,
        })
        // Each event where it was captured, unshifted, as Stop's `played` term counts it (see
        // `Recording::end`): `build_takes` places the end by each track's shift itself.
        .and_then(|j| j.events().iter().map(|ev| ev.offset.saturating_add(1)).max());
    audio.into_iter().chain(midi).max()
}

/// The audio part of a pass's end: the furthest of the take files `takes` (each with its track)
/// from each one's origin on, `max(0, takes_end - audio_lead)` with the lead of the plan's take for
/// that track (ADR 0073 rule 3.3; 0 for a track the plan has no take for). The one function that
/// computes it, for [`pass_end`] and for Stop; with every lead 0 it is [`takes_end`].
pub fn audio_end<'a>(e: &Engine, plan: &Recording, takes: impl Iterator<Item = (TrackId, &'a Path)>) -> Option<Samples> {
    takes.filter_map(|(track, p)| takes_end(e, std::iter::once(p)).map(|n| crate::take_placement::take_end(n, lead_of(plan, track)))).max()
}

/// The lead of the plan's take for `track` (a pass records one take per track), found by the take's
/// identity, never by the form of its path: a path written another way must not silently give 0.
fn lead_of(plan: &Recording, track: TrackId) -> Samples {
    plan.takes.iter().find(|t| t.track == track).map_or(0, Take::audio_lead)
}

/// The longest of the take files at `paths`, in session samples (read from their headers), `None`
/// when none can be read: part of a pass's end ([`pass_end`]).
pub fn takes_end<'a>(e: &Engine, paths: impl Iterator<Item = &'a Path>) -> Option<Samples> {
    let rate = i128::from(e.session().sample_rate.hz());
    paths
        .filter_map(super::disk::probe)
        .map(|(info, _)| {
            let frames = i128::from(info.frames) * rate;
            let per = i128::from(info.sample_rate.max(1));
            i64::try_from((frames + per - 1) / per).unwrap_or(i64::MAX)
        })
        .max()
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

/// Place recorded take files as `plan` says, as one undo step ("Record").
pub fn place_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> Vec<transit_model::ClipId> {
    place(e, plan, takes, Placement::Merged, None, None, Basis::default()).audio
}

/// `place_recording` with source-backed changes grouped into one undo step labeled "Record":
/// with `new_take`, a track that already has clips under the take (within the punch range)
/// first gets a duplicate of its playlist, so the old clips stay as the previous take; the punch
/// trim is folded in too. A loop recording over clips duplicates too, as MIDI does: the old
/// clips stay as take 1 (#25).
pub fn place_recording_take(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>, new_take: bool) -> Vec<transit_model::ClipId> {
    place(e, plan, takes, Placement::Folded { new_take }, None, None, Basis::default()).audio
}

/// Turn recorded take files into clips at `start`, as one undo step ("Record"); each file is the
/// source of its clips. With `pass` (loop recording), a take becomes one clip per pass, each pass
/// after the first on a new playlist ([`crate::take_laps::laps`]).
pub fn add_recording(e: &mut Engine, start: Samples, takes: Vec<(TrackId, PathBuf)>, pass: Option<Samples>) -> Vec<transit_model::ClipId> {
    add_recording_take(e, &Recording { pass, ..Recording::new(start) }, takes, false)
}

/// `add_recording` as `plan` says, with `new_take`: a track with clips under the take (clipped to
/// the plan's punch) gets a duplicate of its active playlist first, inside the same "Record" step.
/// Without a loop pass, a take that ran past the end of the plan's `cycle` (the loop the transport
/// cycled over) is cut at each wrap, as its MIDI is (#567). Every take of the pass is cut through
/// the same end ([`pass_end`]), and every track of it is numbered as one pass
/// ([`crate::takes::pass`]).
pub fn add_recording_take(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>, new_take: bool) -> Vec<transit_model::ClipId> {
    place(e, plan, takes, Placement::Untrimmed { new_take }, None, None, Basis::default()).audio
}

/// The MIDI side of a pass for [`place_pass`]: the plan it was cut with (crash recovery's comes
/// from its journal), its events, the samples from the latch to Stop and the loop the transport
/// cycled over.
pub struct MidiPass<'a> {
    pub plan: &'a Recording,
    pub events: &'a [crate::midi_take::RecEvent],
    pub stop: Samples,
    pub wrap: Option<Range>,
    /// The live controller snapshot taken when the pass's capture started (ADR 0069 section 4.3,
    /// S1), read only at a punch edge.
    pub held: &'a [crate::midi_take::Held],
    /// Each track's placement shift (ADR 0073 rule 3.5): the journal header's for a recovered
    /// pass; empty (every track at 0, as before) until activation latches them for Stop.
    pub shifts: crate::take_placement::Shifts<'a>,
}

/// How the MIDI side of a pass came out (ADR 0039 amendment, A.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiOutcome {
    /// The clips it created or merged into.
    Placed(Vec<transit_model::ClipId>),
    /// No MIDI events could be placed (or there was no MIDI side).
    Empty,
    /// Prepared but not placed: its journal stays as it is, and must not be marked placed.
    Refused,
}

/// What [`place_pass`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassPlaced {
    /// The audio clips placed.
    pub audio: Vec<transit_model::ClipId>,
    /// The audio takes placed: distinct lap indices of the new audio clips (B.7).
    pub audio_takes: usize,
    pub midi: MidiOutcome,
    /// The MIDI takes placed: distinct lap indices of the new (not merged) MIDI clips.
    pub midi_takes: usize,
    /// The notes the MIDI side recorded: a take over an older one of the same pass moves some out of its clip.
    pub midi_notes: usize,
    /// Why the pass was kept but not placed, when it was refused.
    pub refused: Option<String>,
    /// The members a refusal tagged with the pass identity its caller named ([`place_pass_as`]).
    pub kept: Option<KeptPass>,
    /// The outcomes the placement said (the MIDI side's per track, each audio take's lead-only
    /// notice or recovered lead), said with reconciliation's once the pass is placed.
    pub(crate) notices: Vec<crate::recording_notice::Said>,
}

/// A refused pass's pending entries, tagged with the identity of the pass (ADR 0039 amendment,
/// A.4): what the refusal listed, so the kept pass can say what each captured take became.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptPass {
    pub pass: transit_model::PassId,
    /// Each take file kept as a source, with its track and the source it became.
    pub sources: Vec<(TrackId, PathBuf, transit_model::SourceId)>,
    /// The take files listed without a source (they could not be read), as listed.
    pub unresolved: Vec<String>,
    /// The MIDI journal listed, when the pass had MIDI.
    pub journal: Option<PathBuf>,
}

/// Place a finished pass, its audio take files and its MIDI, numbered as one pass (ADR 0039
/// amendment, section B): both are prepared and numbered from the session before either is
/// placed, so a refusal places neither. The audio is placed as [`place_recording_take`] places it
/// (as [`place_recording`] does without `new_take`), then the MIDI, the two together one "Record"
/// step (without `new_take`, the punch trim a step of its own after it). Live Stop and crash
/// recovery both pass `new_take`, so material under a take stays as the previous take; a refused
/// pass keeps its take files as unplaced takes and its MIDI journal (the plan's) listed and
/// untouched, every entry tagged with the plan's pass identity when it has one ([`place_pass_as`]).
pub fn place_pass(e: &mut Engine, plan: &Recording, audio: Vec<(TrackId, PathBuf)>, new_take: bool, midi: Option<MidiPass<'_>>) -> PassPlaced {
    place_pass_as(e, plan, audio, new_take, midi, plan.pass_id)
}

/// [`place_pass`] for the pass identified as `pass` (ADR 0039 amendment 2026-12-08, O.4.2 to
/// O.4.4): a refusal first removes every entry the document already lists for `pass`, then lists
/// the pass once, tagging every entry with it (each take file kept as a source and each that could
/// not be read with its take's index in `plan`'s takes as planned and its track, and the journal),
/// never to be retried on open, and says what it tagged ([`PassPlaced::kept`]); a placement removes
/// every entry tagged `pass`. A take the document already lists for `pass` is found by its index
/// and reuses its source; a listing that is not consistent with `plan` places and reads nothing
/// ([`inconsistent_listing`]). Without an identity, entries are untagged and found by path.
pub fn place_pass_as(
    e: &mut Engine,
    plan: &Recording,
    audio: Vec<(TrackId, PathBuf)>,
    new_take: bool,
    midi: Option<MidiPass<'_>>,
    pass: Option<transit_model::PassId>,
) -> PassPlaced {
    let how = if new_take { Placement::Folded { new_take } } else { Placement::Merged };
    place(e, plan, audio, how, midi, pass, Basis::default())
}

/// [`place_pass`] for crash recovery's interrupted pass (as Stop places it, `new_take`): a take file
/// holding only its verified press lead, or the beginning of it, says part 5's recovery message in
/// place of rule 3.3's lead-only notice (ADR 0073 amendment 2026-12-13, part 5).
pub(crate) fn place_recovered_pass(e: &mut Engine, plan: &Recording, audio: Vec<(TrackId, PathBuf)>, midi: Option<MidiPass<'_>>) -> PassPlaced {
    place(e, plan, audio, Placement::Folded { new_take: true }, midi, plan.pass_id, Basis { recovered: true, parts: None })
}

/// [`place_pass`] (as Stop places it) for a pass recorded over a followed clock, whose takes lie where
/// its `parts` say ([`crate::take_parts`]): `midi`'s own events, stop and loop are not read. A pass
/// whose first part has no known place in the take files keeps those listed, not placed, and its MIDI
/// is placed all the same. `recovered`: crash recovery's.
pub fn place_parts(
    e: &mut Engine,
    plan: &Recording,
    audio: Vec<(TrackId, PathBuf)>,
    midi: Option<MidiPass<'_>>,
    parts: &crate::take_parts::PassParts,
    recovered: bool,
) -> PassPlaced {
    place(e, plan, audio, Placement::Folded { new_take: true }, midi, plan.pass_id, Basis { recovered, parts: Some(parts) })
}

/// Where a pass that is placed comes from.
#[derive(Clone, Copy, Default)]
struct Basis<'a> {
    /// Crash recovery, not Stop.
    recovered: bool,
    /// A clock was followed: where its takes lie.
    parts: Option<&'a crate::take_parts::PassParts>,
}

/// What a pass whose listing is not consistent shows (O.4.3).
pub const UNREADABLE_KEPT: &str = "The kept recording could not be read. Its files were kept.";

/// A pass whose listing is not consistent (`why`, for the log): nothing read, placed or listed; it
/// shows [`UNREADABLE_KEPT`], which is also its refusal's reason (without its last period, as a
/// refusal's reason is said).
pub(crate) fn unreadable_kept(e: &mut Engine, why: &str, midi: MidiOutcome) -> PassPlaced {
    log::warn!("recording: the kept recording's listing is not consistent: {why}");
    e.warn(UNREADABLE_KEPT.to_string());
    let refused = Some(UNREADABLE_KEPT.trim_end_matches('.').to_string());
    PassPlaced { audio: Vec::new(), audio_takes: 0, midi, midi_takes: 0, midi_notes: 0, refused, kept: None, notices: Vec::new() }
}

/// Why the entries the document `s` lists for the pass `pass` are not consistent with its `plan`
/// (O.4.3): two entries with one take index, an index past the plan's takes, or an entry whose
/// track is not that take's track. `None` when they are consistent (none at all included).
pub fn inconsistent_listing(s: &transit_model::Session, plan: &Recording, pass: transit_model::PassId) -> Option<String> {
    let mut seen: Vec<usize> = Vec::new();
    for (member, track) in s.unplaced_takes.iter().filter(|u| u.pass() == Some(pass)).filter_map(transit_model::UnplacedTake::member) {
        if seen.contains(&member) {
            return Some(format!("two entries of pass {pass} are its take {member}"));
        }
        seen.push(member);
        let Some(take) = plan.takes.get(member) else {
            return Some(format!("an entry of pass {pass} is its take {member}, but its plan has {} takes", plan.takes.len()));
        };
        if track != Some(take.track) {
            return Some(format!("an entry of pass {pass} is its take {member} on another track than that take's"));
        }
    }
    None
}

/// The index in `plan`'s takes as planned of each supplied take (a take file on a track), matched
/// once each, in plan order; `None` for one the plan does not name.
fn members_of(plan: &Recording, audio: &[(TrackId, PathBuf)]) -> Vec<Option<usize>> {
    let mut used = vec![false; plan.takes.len()];
    audio
        .iter()
        .map(|(track, path)| {
            let i = plan.takes.iter().zip(&used).position(|(t, done)| !done && t.track == *track && t.path == *path)?;
            if let Some(u) = used.get_mut(i) {
                *u = true;
            }
            Some(i)
        })
        .collect()
}

/// How the audio placement treats the punch and the undo steps.
#[derive(Clone, Copy)]
enum Placement {
    /// No punch trim (the caller's).
    Untrimmed { new_take: bool },
    /// The punch trim folded into the one "Record" step.
    Folded { new_take: bool },
    /// The punch trim merged into the step, no playlist duplicated (crash recovery).
    Merged,
}

/// An audio take of a pass as placement reads it: a take file (with its index in the plan's takes
/// as planned, when the plan names it), or the source a kept pass already holds ([`KeptSource`]).
enum TakeInput {
    File(PathBuf, Option<usize>),
    Kept(KeptSource),
}

/// An audio member of a kept pass, validated before placement (ADR 0039 amendment, A.4): the
/// source the document holds for it with the frames its manifest says, the path its audio is at
/// (for what placement says) and the take's name (its clips' name, as Stop names them). Nothing of
/// it comes from the retained plan's take paths, and placement reads no file for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptSource {
    pub src: transit_model::SourceId,
    pub frames: usize,
    pub path: PathBuf,
    pub name: String,
    /// Its origin after its first sample (ADR 0073 rule 3.3), from the retained plan's take.
    pub lead: Samples,
}

/// A pass the core could not place whole ([`place_core`]): what [`refuse`] needs to keep it.
struct Failed {
    staged: StagedAudio,
    start: crate::Checkpoint,
    why: String,
    midi: bool,
    journal: Option<PathBuf>,
    /// The loss notices the MIDI side prepared (its press's loss on each armed track, an estimate):
    /// a refusal still says them (review delta2 D: a refusal never swallows a prepared loss).
    notices: Vec<crate::recording_notice::Said>,
}

/// Place a pass, or refuse it with today's refusal when it cannot be placed whole (live Stop and
/// crash recovery).
fn place(
    e: &mut Engine,
    plan: &Recording,
    audio: Vec<(TrackId, PathBuf)>,
    how: Placement,
    midi: Option<MidiPass<'_>>,
    pass: Option<transit_model::PassId>,
    from: Basis<'_>,
) -> PassPlaced {
    if let Some(why) = pass.and_then(|p| inconsistent_listing(e.session(), plan, p)) {
        // Nothing is read and nothing placed; the entries stay listed as they are (O.4.3).
        let midi = if midi.is_some() || plan.midi_journal.is_some() { MidiOutcome::Refused } else { MidiOutcome::Empty };
        return unreadable_kept(e, &why, midi);
    }
    // The recorder could not place the pass's start on its audio (#846): kept whole, not placed,
    // at every placement (live Stop and recovery alike), never placed at a start it refused.
    // A refusal like any other (R2): the MIDI side's prepared notices (its press's loss) are said.
    if let Some(why) = &plan.unplaced {
        let journal = midi.as_ref().and_then(|m| m.plan.midi_journal.clone()).or_else(|| plan.midi_journal.clone());
        let notices = midi.map(|m| crate::midi_take::prepare(e, m.plan, m.events, m.held, m.stop, m.wrap, m.shifts).notices().to_vec());
        let mut kept = keep_pass(e, plan, audio, why.clone(), journal.as_deref());
        kept.notices = notices.unwrap_or_default();
        crate::recording_notice::log_texts(&kept.notices).into_iter().for_each(|n| e.warn(n));
        say_outcomes(e, pass.or(plan.pass_id), &mut kept, Vec::new());
        return kept;
    }
    // Each take file's origin reconciled with the plan before anything is cut (ADR 0073 amendment
    // 2026-12-13, 4.1).
    let (reconciled, audio, mut unplaced, mut said) = crate::take_origin::reconciled(e.session().sample_rate.hz(), plan, audio, |p| p.as_path());
    let plan = &reconciled;
    let audio = if let Some(parts) = from.parts.filter(|parts| parts.no_audio()) {
        crate::take_origin::keep_apart(plan, audio, parts.unread.as_deref(), &mut unplaced, &mut said)
    } else {
        audio
    };
    let members = members_of(plan, &audio);
    let audio = audio.into_iter().zip(members).map(|((t, path), m)| (t, TakeInput::File(path, m))).collect();
    let mut placed = match place_core(e, plan, audio, how, midi, Some(pass), from) {
        Ok(placed) => placed,
        Err(failed) => {
            let Failed { staged, start, why, midi, journal, notices } = *failed;
            let mut refused = refuse(e, staged, Refusal { midi, journal: journal.as_deref(), start, why, pass });
            // What the MIDI side lost is said with the refusal, in the log as a placed pass says it.
            crate::recording_notice::log_texts(&notices).into_iter().for_each(|n| e.warn(n));
            refused.notices = notices;
            refused
        }
    };
    crate::take_origin::list_unplaced(e, unplaced, pass.or(plan.pass_id));
    say_outcomes(e, pass.or(plan.pass_id), &mut placed, said);
    placed
}

/// The pass's outcomes: each distinct text once in the engine's log (as before), and every take's
/// outcome, the MIDI side's first, as its own notice of the pass `pass`.
fn say_outcomes(e: &mut Engine, pass: Option<transit_model::PassId>, placed: &mut PassPlaced, audio: Vec<crate::recording_notice::Said>) {
    crate::recording_notice::log_texts(&audio).into_iter().for_each(|n| e.warn(n));
    let mut all = std::mem::take(&mut placed.notices);
    all.extend(audio);
    e.say_recording_outcomes(pass, &all);
}

/// Place a kept pass's audio members (already in the document) and its MIDI as Stop places a pass
/// (a new take over existing material, the punch trim folded in), numbered from the session as it
/// is, as one "Record" step. Its journal entry is not unlisted by path: the caller removes the
/// pass's membership by its identity. `Err` with the reason when the pass cannot be placed whole:
/// the session and history are then left part way or with the pass's step, and the caller rolls
/// back to before the attempt; nothing is refused, listed or tagged here.
pub(crate) fn place_kept_core(
    e: &mut Engine,
    plan: &Recording,
    audio: Vec<(TrackId, KeptSource)>,
    midi: Option<MidiPass<'_>>,
    parts: Option<&crate::take_parts::PassParts>,
) -> std::result::Result<PassPlaced, String> {
    let (reconciled, audio, unplaced, said) = crate::take_origin::reconciled(e.session().sample_rate.hz(), plan, audio, |k| k.path.as_path());
    let plan = &reconciled;
    // Each member's origin after its first sample from its reconciled take (rule 3.3).
    let audio = audio
        .into_iter()
        .map(|(t, mut k)| {
            if let Some(take) = plan.takes.iter().find(|p| p.track == t && p.path == k.path).or_else(|| plan.takes.iter().find(|p| p.track == t)) {
                k.lead = take.audio_lead();
            }
            (t, TakeInput::Kept(k))
        })
        .collect();
    let mut placed =
        place_core(e, plan, audio, Placement::Folded { new_take: true }, midi, None, Basis { recovered: false, parts }).map_err(|f| f.why)?;
    crate::take_origin::list_unplaced(e, unplaced, plan.pass_id);
    say_outcomes(e, plan.pass_id, &mut placed, said);
    Ok(placed)
}

/// The shared placement core (ADR 0039 amendment, A.4 and B): the audio and MIDI prepared and
/// numbered from the session before either is placed, both placed, as one "Record" step; `Err`
/// when the pass cannot be placed whole, with what a refusal needs. With `unlist` (live Stop and
/// recovery, not a kept pass's placement): a take the document lists for the pass identity it
/// names is found by that identity, and a placed pass is unlisted, every entry of that identity
/// by its tag (O.4.4), an untagged journal entry by its path.
fn place_core(
    e: &mut Engine,
    plan: &Recording,
    audio: Vec<(TrackId, TakeInput)>,
    how: Placement,
    midi: Option<MidiPass<'_>>,
    unlist: Option<Option<transit_model::PassId>>,
    from: Basis<'_>,
) -> std::result::Result<PassPlaced, Box<Failed>> {
    let new_take = match how {
        Placement::Untrimmed { new_take } | Placement::Folded { new_take } => new_take,
        Placement::Merged => false,
    };
    // The command journal as it is before the pass: a refusal leaves nothing of it there (#25).
    let journal_len = e.journal.len();
    let prepared = prepare_audio(e, plan, audio, new_take, unlist.flatten(), from);
    let midi = midi.map(|m| match from.parts {
        Some(parts) => crate::midi_take::prepare_parts(e, m.plan, m.held, m.shifts, parts),
        None => crate::midi_take::prepare(e, m.plan, m.events, m.held, m.stop, m.wrap, m.shifts),
    });
    // A MIDI side that built no clip places nothing, but what its press lost is still said, of the
    // tracks it armed, once the pass is placed (review finding 1: never discarded with it).
    let empty_notices = midi.as_ref().filter(|m| m.is_empty()).map(|m| m.notices().to_vec()).unwrap_or_default();
    let midi = midi.filter(|m| !m.is_empty());
    let journal = plan_journal(plan, midi.as_ref());
    // Said whether the pass is placed or refused (a refusal never swallows a prepared loss).
    let midi_notices = midi.as_ref().map_or(empty_notices, |m| m.notices().to_vec());
    // The take files become sources first: a placed pass and a refused one keep them alike. The
    // whole pass is one "Record" step against the history as it is now.
    let start = e.checkpoint();
    let mut staged = stage_audio(e, prepared);
    let description = staged.description().join(midi.as_ref().map(crate::midi_take::PreparedMidi::description).unwrap_or_default());
    // Numbers, the audio and MIDI destinations and the playlists either must copy, all checked
    // before anything is committed (A.4, B.4): a pass that cannot be placed whole is refused whole.
    let checked =
        crate::takes::pass::number(e.session(), &description).and_then(|n| staged.validate(e.session()).map(|()| n)).and_then(|n| match &midi {
            Some(m) => m.validate(e.session()).map(|()| n),
            None => Ok(n),
        });
    let numbers = match checked {
        Ok(numbers) => numbers,
        Err(why) => return Err(Box::new(Failed { staged, start, why, midi: midi.is_some(), journal, notices: midi_notices })),
    };
    // Whatever can still fail is committed against this point; a failure puts the document and
    // its history back as they were here (not every engine field: see `Checkpoint`).
    let point = e.checkpoint();
    // What the placement says of its laps waits for the pass to be placed (#25): a refused pass
    // emits no lap notices; file diagnostics may already have been said during preparation.
    let midi_said = midi.as_ref().map(|m| m.said().to_vec()).unwrap_or_default();
    let midi_built = midi.is_some();
    let (ids, laps, said) = match place_audio(e, &staged, &numbers) {
        Ok(placed) => placed,
        Err(why) => {
            e.roll_back(point);
            e.journal.truncate(journal_len);
            return Err(Box::new(Failed { staged, start, why, midi: midi.is_some(), journal, notices: midi_notices }));
        }
    };
    // A pass with parts is cut to its punch already, each part in its own time.
    if let (Placement::Folded { .. }, None) = (how, from.parts) {
        fold_punch(e, plan, &ids);
    }
    let midi_notes = midi.as_ref().map_or(0, crate::midi_take::PreparedMidi::notes);
    let (midi, midi_takes) = match midi.map(|m| crate::midi_take::commit(e, m, &numbers)) {
        None => (MidiOutcome::Empty, 0),
        Some(Ok((placed, new))) => {
            // An older build's untagged entry for the journal goes by its path, whatever identity
            // the plan has (O.4.4); tagged entries go by their tag below.
            if let (Some(_), Some(j)) = (unlist, &journal) {
                self::unlist_journal(e, j);
            }
            (MidiOutcome::Placed(placed), crate::takes::pass::takes_placed(new))
        }
        Some(Err(why)) => {
            e.roll_back(point);
            e.journal.truncate(journal_len);
            return Err(Box::new(Failed { staged, start, why, midi: true, journal, notices: midi_notices }));
        }
    };
    // A placed pass is no longer kept but not placed: every entry of its identity goes, by tag.
    if let Some(Some(id)) = unlist
        && e.session().unplaced_takes.iter().any(|u| u.pass() == Some(id))
    {
        e.session_mut().unplaced_takes.retain(|u| u.pass() != Some(id));
    }
    for note in midi_said {
        e.warn(note);
    }
    if !midi_built {
        // The empty MIDI side's loss, in the log as a placed one says it (once per pass).
        crate::recording_notice::log_texts(&midi_notices).into_iter().for_each(|n| e.warn(n));
    }
    let mut notices = midi_notices;
    for note in said {
        match note {
            Said::Warn(note) => e.warn(note),
            Said::ShortLap(note) => e.short_lap(note),
            Said::Outcome(outcome) => {
                e.warn(outcome.reason.text());
                notices.push(outcome);
            }
        }
    }
    e.one_step_since(start, "Record");
    // Crash recovery's punch trim stays a step of its own after the "Record" step, as before.
    if let (Placement::Merged, Some(p)) = (how, plan.punch) {
        let clips: Vec<u64> = ids.iter().map(|c| c.0).collect();
        let _ = e.execute_merged("edit.trim_to_fill_selection", &json!({"clips": clips, "start": p.start, "end": p.end}), "record");
    }
    // Refused files have no source to undo; their references survive every history step (#192).
    let unreadable: Vec<transit_model::UnplacedTake> = staged.unplaced.into_iter().map(|u| u.entry).collect();
    e.remember_unplaced_takes(&unreadable);
    let audio_takes = crate::takes::pass::takes_placed(laps);
    Ok(PassPlaced { audio: ids, audio_takes, midi, midi_takes, midi_notes, refused: None, kept: None, notices })
}

/// Why a pass is kept but not placed when an audio track it recorded on is gone.
const AUDIO_TRACK_GONE: &str = "an audio track it was recorded on was deleted";

/// Keep a pass whole without trying to place it (#25): crash recovery whose MIDI journal cannot be
/// used never places the audio alone, and a pass whose plan is marked unplaced is never placed
/// (#846). As a refused pass: nothing placed, its supplied take files
/// kept as sources and listed as unplaced takes with `why`, `journal` (when given) listed and never
/// touched, in one "Record" step.
pub(crate) fn keep_pass(e: &mut Engine, plan: &Recording, audio: Vec<(TrackId, PathBuf)>, why: String, journal: Option<&Path>) -> PassPlaced {
    let pass = plan.pass_id;
    if let Some(why) = pass.and_then(|p| inconsistent_listing(e.session(), plan, p)) {
        return unreadable_kept(e, &why, MidiOutcome::Refused);
    }
    let members = members_of(plan, &audio);
    let audio = audio.into_iter().zip(members).map(|((t, path), m)| (t, TakeInput::File(path, m))).collect();
    let prepared = prepare_audio(e, plan, audio, false, pass, Basis::default());
    let start = e.checkpoint();
    let staged = stage_audio(e, prepared);
    refuse(e, staged, Refusal { midi: true, journal, start, why, pass })
}

/// Why and how a pass is refused ([`refuse`]).
struct Refusal<'a> {
    /// The pass has a MIDI side.
    midi: bool,
    journal: Option<&'a Path>,
    /// The document and history before the pass.
    start: crate::Checkpoint,
    why: String,
    /// The identity its entries are tagged with, when the caller named one.
    pass: Option<transit_model::PassId>,
}

/// A refused pass (A.4, B.4): nothing placed, its take files kept as sources and listed as unplaced
/// takes with the reason, in one "Record" step against `start` (the document and history before
/// the pass); its MIDI journal, when it has MIDI, listed and never touched. Said once, before what
/// each take that could not be placed says of itself. With an identity, every entry listed is
/// tagged with it.
fn refuse(e: &mut Engine, staged: StagedAudio, r: Refusal<'_>) -> PassPlaced {
    let Refusal { midi, journal, start, why, pass } = r;
    e.warn(format!("{}.", crate::takes::pass::refused_note(&why)));
    // One listing per pass (O.4.4): what the document lists for it already goes first, inside
    // the same step; removing an entry deletes no file. A take listed without a source that this
    // attempt does not list again (its file gone or empty since) keeps its entry: the pass's
    // listing never loses a take it held.
    if let Some(id) = pass
        && e.session().unplaced_takes.iter().any(|u| u.pass() == Some(id))
    {
        let relisted: Vec<usize> = staged.takes.iter().filter_map(|t| t.member).chain(staged.unplaced.iter().filter_map(|u| u.member)).collect();
        let kept = |u: &transit_model::UnplacedTake| u.source().is_none() && u.member().is_some_and(|(m, _)| !relisted.contains(&m));
        e.session_mut().unplaced_takes.retain(|u| u.pass() != Some(id) || kept(u));
    }
    let (unreadable, sources) = refuse_audio(e, staged, &why, pass);
    let unreadable: Vec<transit_model::UnplacedTake> = unreadable.into_iter().map(|u| u.listed(pass)).collect();
    e.one_step_since(start, "Record");
    e.remember_unplaced_takes(&unreadable);
    let listed = midi.then_some(journal).flatten();
    let midi = if midi {
        // The journal is the MIDI's only copy: listed, never touched (A.4).
        if let Some(journal) = journal {
            let entry = transit_model::UnplacedTake::new(journal.display().to_string(), why.clone(), None, false);
            e.remember_unplaced_takes(&[match pass {
                Some(id) => entry.tagged(id),
                None => entry,
            }]);
        }
        MidiOutcome::Refused
    } else {
        MidiOutcome::Empty
    };
    let kept = pass.map(|id| KeptPass {
        pass: id,
        sources,
        unresolved: unreadable.iter().map(unplaced_path).collect(),
        journal: listed.map(Path::to_path_buf),
    });
    PassPlaced { audio: Vec::new(), audio_takes: 0, midi, midi_takes: 0, midi_notes: 0, refused: Some(why), kept, notices: Vec::new() }
}

/// The path an entry lists.
fn unplaced_path(u: &transit_model::UnplacedTake) -> String {
    match u {
        transit_model::UnplacedTake::File { path, .. } => path.clone(),
        transit_model::UnplacedTake::Legacy(text) => text.clone(),
    }
}

/// A placed journal is no longer a recording kept but not placed: its untagged entries (an older
/// build's) go by their path. An entry tagged with a pass identity is never matched by path
/// (O.4.4): its pass's placement removes it by its tag.
fn unlist_journal(e: &mut Engine, journal: &Path) {
    let shown = journal.display().to_string();
    let listed = |u: &transit_model::UnplacedTake| {
        u.pass().is_none() && matches!(u, transit_model::UnplacedTake::File { path, source: None, .. } if *path == shown)
    };
    if e.session().unplaced_takes.iter().any(listed) {
        e.session_mut().unplaced_takes.retain(|u| !listed(u));
    }
}

/// The MIDI journal a refused pass keeps: the MIDI plan's (recovery's names its journal), else the
/// pass plan's.
fn plan_journal(plan: &Recording, midi: Option<&crate::midi_take::PreparedMidi>) -> Option<PathBuf> {
    midi.and_then(crate::midi_take::PreparedMidi::journal).or_else(|| plan.midi_journal.clone())
}

/// The punch trim of `ids` (the caller makes the pass one undo step).
fn fold_punch(e: &mut Engine, plan: &Recording, ids: &[transit_model::ClipId]) {
    if let (false, Some(p)) = (ids.is_empty(), plan.punch) {
        let clips: Vec<u64> = ids.iter().map(|c| c.0).collect();
        let _ = e.execute("edit.trim_to_fill_selection", &json!({"clips": clips, "start": p.start, "end": p.end}));
    }
}

/// One take file prepared for placement: its audio read (and converted to the session rate) and
/// the clips it becomes, before anything is placed.
struct AudioTake {
    track: TrackId,
    member: Option<usize>,
    path: PathBuf,
    /// The name its clips take: the take file's stem.
    name: String,
    got: Got,
    resampled: bool,
    cut: Cut,
}

/// Where a take's clips go, worked out before anything is placed.
#[derive(Clone)]
struct Cut {
    /// Why it cannot be placed (said when it is listed).
    not_placed: Option<String>,
    pieces: Vec<Piece>,
    merged: i64,
    short: Samples,
    /// Its track has clips under it.
    covers: bool,
    /// ... so its playlist is duplicated first (with `new_take`).
    over: bool,
    /// Where its clips lie once placed, punch applied: what the pass numbers it by.
    coverage: Vec<Range>,
    /// The file holds no more than its lead: placed whole before the latch, and said (N7).
    lead_only: LeadOnly,
    /// What of a pass with parts stays in the file.
    losses: Vec<crate::take_parts::Loss>,
    /// Its pieces are parts, each lying anywhere ([`crate::take_parts`]).
    parts: bool,
}

/// What a take holding no more than its lead says (rule 3.3; ADR 0073 amendment 2026-12-13, part 5).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeadOnly {
    No,
    /// Rule 3.3's notice.
    Notice,
    /// At crash recovery, a verified press lead ending before or at (`at`) the latch: part 5's
    /// recovery message in place of the notice.
    Recovered {
        at: bool,
    },
}

/// The audio side of a pass, prepared.
struct PreparedAudio {
    /// Every planned or supplied destination, even when its file cannot yield audio.
    destinations: Vec<TrackId>,
    takes: Vec<AudioTake>,
    /// Files that could not be read at all: no source, kept as references (#192).
    unplaced: Vec<Unreadable>,
}

/// A take file that could not be read at all, with the take of the pass it is.
struct Unreadable {
    /// Its index in the plan's takes as planned, when the plan names it.
    member: Option<usize>,
    track: TrackId,
    entry: transit_model::UnplacedTake,
}

impl Unreadable {
    /// Its entry as a refusal of the pass `pass` lists it: a member of that pass when it has an
    /// identity, else as it is.
    fn listed(self, pass: Option<transit_model::PassId>) -> transit_model::UnplacedTake {
        match (pass, self.member) {
            (Some(id), Some(m)) => self.entry.member_of(id, m, self.track),
            (Some(id), None) => self.entry.tagged(id),
            (None, _) => self.entry,
        }
    }
}

/// One take file whose source is in the session, not placed yet.
struct StagedTake {
    track: TrackId,
    path: PathBuf,
    name: String,
    src: transit_model::SourceId,
    cut: Cut,
    /// Its index in the plan's takes as planned, when the plan names it.
    member: Option<usize>,
}

/// The audio side of a pass with its sources in the session ([`stage_audio`]).
struct StagedAudio {
    destinations: Vec<TrackId>,
    takes: Vec<StagedTake>,
    unplaced: Vec<Unreadable>,
}

impl StagedAudio {
    /// The pieces this side places, for the pass's numbering. A take that cannot be placed refuses
    /// the whole pass ([`StagedAudio::validate`]), so every take takes part. Active material a take
    /// covers is the baseline take whether or not the placement keeps it on a playlist copy (B.5:
    /// recovery numbers as Stop does).
    fn description(&self) -> crate::takes::pass::Description {
        let mut d = crate::takes::pass::Description::default();
        for StagedTake { track, cut, .. } in self.takes.iter().filter(|t| t.cut.not_placed.is_none()) {
            if cut.covers {
                d.preserving.push(*track);
            }
            for (p, range) in cut.pieces.iter().zip(&cut.coverage) {
                d.pieces.push(crate::takes::pass::Piece { track: *track, range: *range, lap: p.lap });
            }
        }
        d
    }

    /// Can every take of the pass be placed in `s` (ADR 0039 amendment, A.4)? Checked before
    /// anything of the pass is committed, as the MIDI side is
    /// ([`crate::midi_take::PreparedMidi::validate`]): every planned or supplied destination is
    /// still there and unfrozen, even if its file yielded no audio, and each
    /// playlist a take must copy to keep the material under it as the previous take can be copied
    /// (a frozen track's cannot), and no take goes on a frozen track at all (#25: a pass never
    /// changes what a frozen track renders, and nothing is unfrozen for it). A take that cannot be
    /// placed keeps its own reason, listed with it; the pass's reason, for the first such take,
    /// when not.
    fn validate(&mut self, s: &transit_model::Session) -> std::result::Result<(), String> {
        let mut why = None;
        for t in &mut self.takes {
            let refused = match s.track(t.track) {
                None => Some((t.cut.not_placed.clone().unwrap_or_else(|| "track was deleted".into()), AUDIO_TRACK_GONE.to_string())),
                Some(track) if t.cut.over && !crate::midi_take::copy_allowed(track) => {
                    let frozen = crate::EngineError::TrackFrozen.to_string();
                    Some((format!("playlist could not be copied: {frozen}"), crate::midi_take::copy_refused(&track.name, &frozen)))
                }
                Some(track) if track.freeze.is_some() => Some(("track is frozen".to_string(), crate::midi_take::frozen_refused(&track.name))),
                Some(_) => None,
            };
            if let Some((own, pass)) = refused {
                t.cut.not_placed = Some(own);
                why.get_or_insert(pass);
            }
        }
        // Reading, empty-file filtering and recovery repair must not remove a destination
        // from the whole-pass checks. Keep the per-take reasons above for readable members.
        for id in &self.destinations {
            let refused = match s.track(*id) {
                None => Some(AUDIO_TRACK_GONE.to_string()),
                Some(track) if track.freeze.is_some() => Some(crate::midi_take::frozen_refused(&track.name)),
                Some(_) => None,
            };
            if let Some(pass) = refused {
                why.get_or_insert(pass);
            }
        }
        why.map_or(Ok(()), Err)
    }
}

/// Read and cut the take files of a pass without placing anything (B.2): each file read or
/// refused (said), converted to the session rate, and cut into its pieces as [`take_pieces`] cuts
/// it, through the pass's end; a piece before bar 1 stays where it was recorded, in the pre-count
/// zone (ADR 0052 decision 18.2). A file the session already holds as the source
/// of a recording kept but not placed is that source, not read again ([`kept_source`]: by the
/// identity `identity` and the take's index for an entry tagged with it, by path for an untagged
/// one); a kept pass's member is its validated source, and no file is read for it.
fn prepare_audio(
    e: &mut Engine,
    plan: &Recording,
    takes: Vec<(TrackId, TakeInput)>,
    new_take: bool,
    identity: Option<transit_model::PassId>,
    from: Basis<'_>,
) -> PreparedAudio {
    let (start, pass, punch, cycle) = (plan.start, plan.pass, plan.punch, plan.cycle);
    // A pass with parts ends where its last one does.
    let end = if from.parts.is_some() { None } else { pass_end(e, plan) };
    let mut destinations: Vec<TrackId> = plan.takes.iter().map(|t| t.track).collect();
    for (track, _) in &takes {
        if !destinations.contains(track) {
            destinations.push(*track);
        }
    }
    let mut out = PreparedAudio { destinations, takes: Vec::new(), unplaced: Vec::new() };
    for (tid, input) in takes {
        let (path, name, mut got, member, lead) = match input {
            TakeInput::Kept(KeptSource { src, frames, path, name, lead }) => (path, name, Got::Kept(src, frames), None, lead),
            TakeInput::File(path, member) => {
                let name = path.file_stem().and_then(|x| x.to_str()).unwrap_or("Take").to_string();
                let kept = kept_source(e.session(), identity.zip(member), &path);
                let got = match kept {
                    Some(found) => found,
                    None => match take_audio(e, &path) {
                        Ok(got) => got,
                        Err(entry) => {
                            out.unplaced.extend(entry.map(|entry| Unreadable { member, track: tid, entry: *entry }));
                            continue;
                        }
                    },
                };
                // The take's origin in its file (ADR 0073 rule 3.3), from the plan's entry for it,
                // else for its track; a track the plan has no take for starts at its latch.
                let lead = member.and_then(|m| plan.takes.get(m)).map_or_else(|| lead_of(plan, tid), Take::audio_lead);
                (path, name, got, member, lead)
            }
        };
        // Every length below is in session samples, the take's length on the timeline: a take the
        // interface recorded at another rate is converted before it is measured (#442). A take
        // played from its file is at the session's rate already.
        let rate = e.session().sample_rate.hz();
        // The file's own frame count, before any conversion, for part 5's recovery message (a kept
        // source is the session's, never a file read at recovery).
        let file_frames = (!matches!(got, Got::Kept(..))).then(|| got.frames() as u64);
        let resampled = match &mut got {
            Got::Memory(buf) => {
                let other = buf.sample_rate != rate;
                super::to_rate(buf, rate);
                other
            }
            Got::Disk(_) | Got::Kept(..) => false,
        };
        let frames = i64::try_from(got.frames()).unwrap_or(0);
        // A file of no frames is empty. One that holds no more than its lead is placed with what it
        // holds, where it was played, and said (ADR 0073 rule 3.3, the author's ruling N7).
        if frames == 0 {
            e.message(format!("The take {} is empty; no audio was recorded.", path.display()));
            continue;
        }
        let not_placed = e.session().track(tid).is_none().then(|| "track was deleted".to_string());
        // The pass ends where its end says, also when the file holds more: a pass punched out while
        // playback continued ends at the record-off's applied frame, and its writer ran on until
        // the take was collected (ADR 0069 section 1.5). What lies past the end stays in the file,
        // hidden past the clip's edge. A pass ended by Stop has an end at or past its files. The end
        // counts from the take's origin (ADR 0073 rule 3.3), so the file is cut at `end + lead`.
        let frames = end.map_or(frames, |end| frames.min(end.saturating_add(lead).max(1)));
        // The line follows the piece placed: decided on the frames the pass keeps (review N-B2).
        let shift = member.and_then(|m| plan.takes.get(m)).or_else(|| plan.takes.iter().find(|t| t.track == tid)).map_or(0, |t| t.shift().samples);
        let lead_only = match file_frames.filter(|_| from.recovered).and_then(|f| crate::take_origin::verified_lead_end(&path, f, shift, rate)) {
            Some(at) => LeadOnly::Recovered { at },
            None if frames <= lead && from.parts.is_none() => LeadOnly::Notice,
            None => LeadOnly::No,
        };
        let ((pieces, merged, short), losses) = match from.parts {
            Some(parts) => {
                let (pieces, mut losses) = crate::take_parts::pieces(parts, lead, frames, punch);
                if !from.recovered {
                    losses = losses.into_iter().map(crate::take_parts::Loss::at_stop).collect();
                }
                ((pieces.into_iter().map(Piece::of).collect(), 0, 0), losses)
            }
            None => {
                let end = end.unwrap_or_else(|| crate::take_placement::take_end(frames, lead));
                (take_pieces(start, pass, cycle, frames, end, lead), Vec::new())
            }
        };
        // A punch's press lead is visible, a piece of it apart from the take a take of its own
        // (ADR 0073 rule 3.13).
        let take = member.and_then(|m| plan.takes.get(m)).or_else(|| plan.takes.iter().find(|t| t.track == tid));
        // With parts it belongs to the first of them.
        let take = take.filter(|_| from.parts.is_none() || pieces.first().is_some_and(|p| p.lap == 0));
        let pieces = press_visible(pieces, take, plan.press.as_ref().map_or(&[][..], |p| p.pieces()), frames);
        // A loop's laps all lie over the loop.
        let span = pieces.iter().map(|p| Range::new(p.at, p.at + p.len)).reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)));
        let span = span.unwrap_or(Range::point(start));
        let low = punch.map_or(span.start, |p| p.start.max(span.start));
        let to = punch.map_or(span.end, |p| p.end.min(span.end));
        let coverage: Vec<Range> = pieces
            .iter()
            .map(|p| {
                let r = Range::new(p.at, p.at + p.len);
                match punch {
                    Some(q) => r.intersect(&q).unwrap_or(Range::point(r.start)),
                    None => r,
                }
            })
            .collect();
        // Parts need not follow one another: only what lies under one of them is covered.
        let under = |c: &Clip| match from.parts {
            Some(_) => coverage.iter().any(|r| r.overlaps(&c.range())),
            None => to > low && c.start < to && c.end() > low,
        };
        let covers = not_placed.is_none() && e.session().track(tid).is_some_and(|t| t.clips().iter().any(under));
        let over = new_take && covers;
        let cut = Cut { not_placed, pieces, merged, short, covers, over, coverage, lead_only, losses, parts: from.parts.is_some() };
        out.takes.push(AudioTake { track: tid, member, path, name, got, resampled, cut });
    }
    out
}

/// The source the session already holds for a take as a recording kept but not placed (a refused
/// pass's, autosaved and recovered), when its audio is loaded: for `member` (a pass identity and
/// the take's index in its plan as planned), the source of the entry tagged with that identity and
/// index, whatever path it names now (O.4.3); else the source of an untagged entry whose file is
/// the one at `path` (an older build's listing). Placing or refusing the pass again reuses it,
/// never adding a second source.
fn kept_source(s: &transit_model::Session, member: Option<(transit_model::PassId, usize)>, path: &Path) -> Option<Got> {
    if let Some((pass, i)) = member {
        let tagged = s.unplaced_takes.iter().filter(|u| u.pass() == Some(pass) && u.member().is_some_and(|(m, _)| m == i));
        if let Some(found) = tagged.filter_map(|u| u.source()).find_map(|id| s.pool.get(id).map(|audio| Got::Kept(id, audio.frames()))) {
            return Some(found);
        }
    }
    let wanted = std::fs::canonicalize(path).ok()?;
    let folder = s.folder.as_deref().unwrap_or_else(|| Path::new(""));
    s.unplaced_takes.iter().filter(|u| u.pass().is_none()).find_map(|u| {
        let transit_model::UnplacedTake::File { source: Some(id), .. } = u else { return None };
        let src = s.source(*id)?;
        let audio = s.pool.get(*id)?;
        let file = Path::new(&src.path);
        let file = if file.is_absolute() { file.to_path_buf() } else { folder.join(file) };
        (std::fs::canonicalize(file).ok()? == wanted).then(|| Got::Kept(*id, audio.frames()))
    })
}

/// The take files of a prepared pass as sources in the session (added, or the source a kept
/// recording already has), nothing placed: what a placed pass and a refused one both keep.
fn stage_audio(e: &mut Engine, prepared: PreparedAudio) -> StagedAudio {
    let mut takes = Vec::new();
    for AudioTake { track, member, path, name, got, resampled, cut } in prepared.takes {
        let src = add_take_source(e.session_mut(), &path, got, resampled);
        takes.push(StagedTake { track, path, name, src, cut, member });
    }
    StagedAudio { destinations: prepared.destinations, takes, unplaced: prepared.unplaced }
}

/// The unplaced takes listed for `src`, which this pass places or lists again.
fn unlist_source(s: &mut transit_model::Session, src: transit_model::SourceId) {
    s.unplaced_takes.retain(|u| !matches!(u, transit_model::UnplacedTake::File { source: Some(id), .. } if *id == src));
}

/// A note about a placed take's laps, said once its pass is placed (#25).
enum Said {
    Warn(String),
    /// A take's outcome said as its own notice (and its text in the log, as a warning).
    Outcome(crate::recording_notice::Said),
    /// A last lap too short to be a take: counted as it is said.
    ShortLap(String),
}

/// Place the staged audio with the pass's `numbers` (the caller makes the pass one undo step).
/// Returns the clips placed, the lap of each and what to say of the takes' laps once the pass is
/// placed (nothing is said here, so a pass refused after this says none of it). [`StagedAudio::validate`] checked every take
/// first; `Err` with the reason when a take's track is gone or its playlist could not be copied
/// all the same, or when a clip does not land on the playlist it was placed on (a damaged track
/// whose active playlist names no playlist): the session is then left part way, and the caller
/// rolls the whole pass back. A clip is never taken for placed by its allocated id alone.
fn place_audio(
    e: &mut Engine,
    staged: &StagedAudio,
    numbers: &crate::takes::pass::Numbers,
) -> std::result::Result<(Vec<transit_model::ClipId>, Vec<i64>, Vec<Said>), String> {
    let mut out = Vec::new();
    let mut laps = Vec::new();
    let mut said = Vec::new();
    for StagedTake { track: tid, path, name, src, cut, .. } in &staged.takes {
        let (tid, src) = (*tid, *src);
        let Cut { pieces, merged, short, over, coverage, lead_only, losses, parts, .. } = cut.clone();
        let track_name = e.session().track(tid).map(|t| t.name.clone()).ok_or_else(|| AUDIO_TRACK_GONE.to_string())?;
        // The stacks' derived numbers, written before anything is duplicated or moved (B.3).
        crate::takes::materialize_over(e.session_mut(), tid, &coverage);
        if over {
            let previous = e.session().track(tid).map_or(0, |t| t.active_playlist);
            e.execute("track.playlist_duplicate", &json!({"track": tid.0}))
                .map_err(|err| crate::midi_take::copy_refused(&track_name, &err.to_string()))?;
            crate::takes::number_covered(e.session_mut(), tid, &coverage, previous, numbers.baseline(tid));
        }
        let base = e.session().track(tid).map_or(0, |t| t.active_playlist);
        let playlists = e.session().track(tid).map_or(0, |t| t.playlists.len());
        let first = out.len();
        let s = e.session_mut();
        unlist_source(s, src);
        for (k, piece) in pieces.iter().enumerate() {
            if k > 0
                && let Some(t) = s.track_mut(tid)
            {
                t.playlists.push(transit_model::Playlist::new(format!("{}.{:02}", t.name, t.playlists.len() + 1)));
                t.active_playlist = t.playlists.len() - 1;
            }
            let cid = s.new_clip_id();
            // A locked clip under the take refuses the pass (#819, ADR 0039 S.12's reason); the
            // take is kept unplaced.
            if crate::edit::try_place_clip(s, tid, Clip::audio(cid, name, src, piece.offset, piece.at, piece.len)).is_err() {
                return Err(format!("{track_name} has a locked clip where this pass recorded"));
            }
            if !s.track(tid).is_some_and(|t| t.clips().iter().any(|c| c.id == cid)) {
                return Err(format!("the audio clip could not be placed on {track_name}"));
            }
            out.push(cid);
            laps.push(piece.lap);
        }
        // The track plays what it played before the passes, with the newest pass on top (#25).
        let new: Vec<(transit_model::ClipId, Option<u32>)> =
            out[first..].iter().zip(&laps[first..]).map(|(id, lap)| (*id, numbers.take(*lap))).collect();
        crate::takes::settle_new_takes(s, tid, base, &new).map_err(|_| format!("{track_name} has a locked clip where this pass recorded"))?;
        if parts {
            crate::takes::drop_new_empties(s, tid, playlists);
        }
        let rate = s.sample_rate.hz();
        if !losses.is_empty() {
            // One outcome of the take: a second one of the same class would replace the first.
            let texts: Vec<_> = losses.iter().map(|loss| loss.text(&track_name, path, rate)).collect();
            let reason = crate::recording_notice::Reason::PartUnplaced(texts.join(" "));
            said.push(Said::Outcome(crate::recording_notice::Said::new(tid, reason).of_file(path)));
        }
        if merged > 0 {
            said.push(Said::Warn(crate::take_laps::over_limit_note(merged)));
        }
        if short > 0 {
            let seconds = e.session().sample_rate.seconds(short);
            said.push(Said::ShortLap(crate::take_laps::short_lap_note(short, seconds, &path.display().to_string())));
        }
        match (lead_only, pieces.first()) {
            (LeadOnly::Notice, Some(p)) => {
                let s = e.session();
                let note =
                    crate::take_placement::lead_only_note(&track_name, s.sample_rate.seconds(p.len), &s.format_position(p.at, s.edit.main_counter));
                said.push(Said::Outcome(crate::recording_notice::Said::new(tid, crate::recording_notice::Reason::LeadOnly(note)).of_file(path)));
            }
            (LeadOnly::Recovered { at }, Some(_)) => {
                // The material actually recovered: every piece of the lead placed. Each take's its
                // own notice on its track (review finding 5: two tracks recovered with the same
                // sentence are two events).
                let recovered = pieces.iter().map(|p| p.len).sum();
                let note = crate::take_placement::recovered_lead_note(e.session().sample_rate.seconds(recovered), at);
                said.push(Said::Outcome(crate::recording_notice::Said::new(tid, crate::recording_notice::Reason::RecoveredLead(note)).of_file(path)));
            }
            _ => {}
        }
    }
    Ok((out, laps, said))
}

/// A refused pass's audio (B.4, A.4): every staged take file is listed as an unplaced take, with
/// the pass's refusal (or its own reason), tagged with `pass` when there is one, with its take's
/// index in the plan as planned and its track (O.4.3); nothing is placed and no file is touched.
/// Returns the files that could not be read at all, for the caller to list and keep in every
/// history step, and each take kept as a source (track, file, source).
#[allow(clippy::type_complexity)]
fn refuse_audio(
    e: &mut Engine,
    staged: StagedAudio,
    why: &str,
    pass: Option<transit_model::PassId>,
) -> (Vec<Unreadable>, Vec<(TrackId, PathBuf, transit_model::SourceId)>) {
    let mut sources = Vec::new();
    for StagedTake { track, path, src, cut, member, .. } in staged.takes {
        let reason = cut.not_placed.clone().unwrap_or_else(|| why.to_string());
        let s = e.session_mut();
        unlist_source(s, src);
        let entry = transit_model::UnplacedTake::new(path.display().to_string(), reason.clone(), Some(src), false);
        s.unplaced_takes.push(Unreadable { member, track, entry }.listed(pass));
        if cut.not_placed.is_some() {
            e.warn(format!("Take kept at {} but not placed: {reason}.", path.display()));
        }
        sources.push((track, path, src));
    }
    (staged.unplaced, sources)
}

/// The source of a take file, added to the session: decoded audio (marked unsaved when it was
/// converted from another rate), or played from its file when long (ADR 0035); a kept recording's
/// source is the one it has.
fn add_take_source(s: &mut transit_model::Session, path: &Path, got: Got, resampled: bool) -> transit_model::SourceId {
    let name = path.file_stem().and_then(|x| x.to_str()).unwrap_or("Take");
    match got {
        Got::Memory(buf) => {
            let src = add_source(s, name, buf, Some(&path.to_string_lossy()), FileFormat::Wav);
            if let Some(x) = s.sources.last_mut() {
                x.unsaved = resampled;
            }
            src
        }
        // A long take is one clip on one source played from its file (ADR 0035).
        Got::Disk(audio) => super::disk::add_disk_source(s, name, audio, &path.to_string_lossy()),
        Got::Kept(src, _) => src,
    }
}

/// `pieces` with the press lead of `take` made visible ([`crate::press_lead::visible`]), numbered
/// by the pass's common press mapping `common` (the MIDI press interval; none: the take's own).
fn press_visible(pieces: Vec<Piece>, take: Option<&Take>, common: &[crate::take_placement::LeadPiece], frames: Samples) -> Vec<Piece> {
    let Some(take) = take.filter(|t| !t.press_lead.is_empty()) else { return pieces };
    let pieces = pieces.into_iter().map(|p| crate::press_lead::Piece { offset: p.offset, at: p.at, len: p.len, lap: p.lap }).collect();
    crate::press_lead::visible_common(pieces, &take.press_lead, common, take.shift().samples, frames).into_iter().map(Piece::of).collect()
}

/// One clip of a take: from `offset` in its file, `len` frames at `at` on the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    offset: Samples,
    at: Samples,
    len: Samples,
    /// The lap it was cut from ([`crate::take_laps::Lap::index`]; 0 when not cut into laps).
    lap: i64,
}

impl Piece {
    fn of(p: crate::press_lead::Piece) -> Piece {
        Piece { offset: p.offset, at: p.at, len: p.len, lap: p.lap }
    }
}

/// The clips a take of `frames` frames latched at `start` becomes: one per lap when it loop
/// recorded in laps of `pass` or ran past the end of `cycle` (as its MIDI is cut, #567), else one
/// of the whole file. `end` is the pass's end. A last lap shorter than an eighth of the loop is no
/// take (ADR 0026). Also returns how many laps the final take holds past the lap limit (0: none,
/// #522) and how many frames that short last lap held (#634).
///
/// `lead` is the take's origin after its first sample (ADR 0073 rule 3.3, `audio_lead`): the laps
/// are cut over the `frames - lead` from the origin on with lead 0, and `lead` is added to every
/// piece's offset, so what came before the origin stays in the file before the first clip.
fn take_pieces(
    start: Samples,
    pass: Option<Samples>,
    cycle: Option<Range>,
    frames: Samples,
    end: Samples,
    lead: Samples,
) -> (Vec<Piece>, i64, Samples) {
    let lead = lead.max(0);
    if frames <= 0 {
        return (Vec::new(), 0, 0);
    }
    // A file holding no more than its lead is placed whole where it was played, before the latch
    // (ADR 0073 rule 3.3, the author's ruling N7): never empty.
    if frames <= lead {
        return (vec![Piece { offset: 0, at: start.saturating_sub(lead), len: frames, lap: 0 }], 0, 0);
    }
    let frames = frames.saturating_sub(lead);
    let Some(laps) = crate::take_laps::laps(start, pass, cycle, 0, frames - 1, end) else {
        return (vec![Piece { offset: lead, at: start, len: frames, lap: 0 }], 0, 0);
    };
    // The loop's length: a final take past the lap limit is longer, never short.
    let loop_len = pass.or(cycle.map(|c| c.len())).unwrap_or(0);
    let mut short = 0;
    let mut pieces = Vec::with_capacity(laps.laps.len());
    for lap in &laps.laps {
        let len = lap.window.end.min(frames) - lap.window.start;
        if len <= 0 {
            continue;
        }
        if lap.index > 0 && len < loop_len / 8 {
            short += len;
            continue;
        }
        pieces.push(Piece { offset: lap.window.start.saturating_add(lead), at: lap.range.start, len, lap: lap.index });
    }
    (pieces, laps.merged, short)
}

/// Where a take recording from `start` shows while it holds `len` samples, as it will be placed:
/// just the lap under way when loop recording in passes of `pass` or cut at each wrap of `wrap`
/// ([`crate::take_laps::live`]), within the `punch` range. `len` is unwrapped (laps included).
/// Returns the timeline position of its first sample and the span it covers.
pub fn live_span(start: Samples, pass: Option<Samples>, wrap: Option<Range>, punch: Option<Range>, len: Samples) -> Option<(Samples, Range)> {
    let (origin, span) = crate::take_laps::live(start, pass, wrap, len);
    Some((origin, span.intersect(&punch.unwrap_or(span))?))
}

#[cfg(test)]
#[path = "unplaced_recording_tests.rs"]
mod unplaced_recording_tests;

#[cfg(test)]
#[path = "converted_rate_take_tests.rs"]
mod converted_rate_take_tests;

#[cfg(test)]
#[path = "press_lead_record_tests.rs"]
mod press_lead_record_tests;
#[cfg(test)]
#[path = "punch_out_audio_tests.rs"]
mod punch_out_audio_tests;
#[cfg(test)]
#[path = "record_tests.rs"]
mod record_tests;

#[cfg(test)]
#[path = "placement_arith_tests.rs"]
mod placement_arith_tests;
#[cfg(test)]
#[path = "take_origin_place_tests.rs"]
mod take_origin_place_tests;
