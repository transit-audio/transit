//! ADR 0073 step S2: each armed take's placement reference, resolved when the pass is prepared,
//! and its shift, latched from the heard delay `D_L` the audio thread publishes with the start.
//!
//! **References** (rule 3.1, rule 2.3). A track set to `heard` or `monitored` (`Mixer.placement`)
//! takes that reference. On `Auto`: an audio track monitoring its input through transit (Input
//! Monitoring, or armed with Monitor Armed Tracks on) whose own path holds a running reported
//! latency is MONITORED; any other audio track recording a device input is HEARD; an instrument
//! track is MONITORED; a MIDI track with an external destination is HEARD, and one with an internal
//! output (its notes reach no instrument: a MIDI track is no route source) is MONITORED, its notes
//! at their delivery with shift 0, as before (amendment 2026-12-18). An audio track whose
//! input is the return of an External Instrument or a hardware insert is SENT by route, whatever
//! its setting. The External Instrument's shift is resolved by its own preparation
//! ([`super::external_return`]); a hardware insert's return is shifted here, with the switch on, by
//! the delay the plan executes before that insert sends (rule 2.3's table: the strip's arrival,
//! head and the slots before it).
//!
//! **The own path** to Main is the track's whole route as the active plan runs it: its strip
//! (instrument, MIDI effect chain, running inserts, hardware inserts), every bus aux and group it
//! feeds, and the master chain, the longest such route counted. A track monitored through a latent
//! group is MONITORED like one monitored through its own latent insert: what the performer hears
//! of themselves passes through both. (`D_L` itself is Main's compensation `A` of the whole plan,
//! whatever the route.)
//!
//! **Shifts.** MONITORED: 0 (rule 2.2). HEARD: `D_L`, the compensation entry containing the
//! latch's output frame ([`transit_playback::record::start::HeardDelay`]), from the latch on; a
//! crash before it is written recovers with 0 and says so (rule 3.12).
//!
//! **THE SWITCH gates only the HEARD shift.** [`APPLY_HEARD_SHIFTS`] is on: a HEARD take is given
//! `D_L` (audio placement, its MIDI shift and arrival timing, its press walk), and the automation
//! refusal's seam answers it as possibly shifted until the shift is latched. With it off the
//! references and `D_L` are only resolved and logged (S2: observation, not applied) and a HEARD
//! take keeps the placement it had before. The switch does NOT gate an External
//! Instrument's return (SENT, [`super::external_return`]): that shift is applied whether the switch
//! is on or off, and this module never overwrites what that preparation wrote. A hardware insert's
//! return IS behind the switch (whether it should be is the activation's question). With the switch on a
//! MONITORED take also records its reference with a shift of 0 (placement unchanged). It is on
//! together with the compensated click (ADR 0073 section 6): without the click on the heard
//! position a take played to the click would land `D_L` early. Tests can force it on or off per
//! fixture through [`PassPlacement::test_apply`].

use super::*;
use crate::host::lifecycle::TransportPhase;
use transit_engine::take_placement::{Reference, ResolvedPlacement};
use transit_playback::record::start::HeardDelay;

/// Whether a HEARD take is given its shift `D_L`. On since the activation, which carries the
/// compensated click (see the module docs: it gates the HEARD shift only); read only through
/// [`StudioApp::heard_shifts_applied`].
pub(crate) const APPLY_HEARD_SHIFTS: bool = true;

/// The pass's heard delay, and the test seam.
#[derive(Debug, Default)]
pub(crate) struct PassPlacement {
    /// `D_L`, once the start published it.
    heard: Option<HeardDelay>,
    /// With the switch on: the pass's HEARD tracks, and the heard delay of the plan the Record starts
    /// with (the largest shift such a take can be given: the refusal's notice lookback; 0: the take
    /// is known unshifted until its latch says otherwise).
    heard_tracks: Vec<TrackId>,
    heard_lookback: Samples,
    /// With the switch on: the pass's HEARD MIDI tracks (an external destination): placed by each
    /// event's arrival less `D_L` (amendment 2026-12-12, Part 1.1).
    heard_midi: Vec<TrackId>,
    /// With the switch on: the MIDI tracks whose events are placed by their arrival: the HEARD ones,
    /// and the MONITORED ones with an external destination, whose live input is echoed at once
    /// (amendment 2026-12-12, Part 1.1 as amended 2026-12-13; their shift is 0).
    arrival_midi: Vec<TrackId>,
    /// With the switch on: the pass's takes recording a hardware insert's return, each with its send
    /// delay when the pass was prepared (the refusal's notice lookback; 0 for a take found to record
    /// one only at the latch).
    hardware_returns: Vec<(TrackId, Samples)>,
    /// Each audio take's device channels as its writer records them (the take planner's
    /// resolution at the press; an input edited later does not change them).
    pub(super) captured: Vec<(TrackId, Vec<usize>)>,
    /// The hardware insert returns were decided for the pass (at the latch, or at its end without
    /// one): fixed from then on, never read again.
    returns_decided: bool,
    /// Every armed track's reference as the pass latched it at preparation (what its badge shows
    /// while the pass runs: a change of the setting applies to the next pass).
    latched: Vec<(TrackId, Option<Reference>)>,
    /// Tests: the switch for this app when set, on or off whatever [`APPLY_HEARD_SHIFTS`] says (the
    /// test seam), so a fixture's switch-off control stays a real control once the constant is on.
    #[cfg(test)]
    pub(crate) test_apply: Option<bool>,
    /// Tests: `D_L` is held back from the host while set, as when its publication follows the
    /// pass's first journal update (the pending path of rule 3.12).
    #[cfg(test)]
    pub(crate) test_withhold_heard: bool,
}

impl StudioApp {
    /// THE SWITCH ([`APPLY_HEARD_SHIFTS`]), or a test's seam.
    pub(crate) fn heard_shifts_applied(&self) -> bool {
        #[cfg(test)]
        if let Some(apply) = self.placement.test_apply {
            return apply;
        }
        APPLY_HEARD_SHIFTS
    }

    /// The reference a take of track `t` is placed by (see the module docs); `None` when this step
    /// leaves it at today's placement.
    pub(crate) fn reference_of(&self, t: &transit_model::Track) -> Option<Reference> {
        use transit_model::{Placement, TrackKind};
        match t.kind {
            TrackKind::Audio => {
                // A device input: a named path, or the default (`None`: the device's first channels).
                match &t.mixer.input {
                    transit_model::Route::Hardware(input) if self.is_return_path(input) => return Some(Reference::Sent),
                    transit_model::Route::Hardware(_) | transit_model::Route::None => {}
                    _ => return None,
                }
                match t.mixer.placement {
                    Placement::Heard => Some(Reference::Heard),
                    Placement::Monitored => Some(Reference::Monitored),
                    Placement::Auto => {
                        let monitored = t.mixer.input_monitor || (t.mixer.record_arm && self.ui.monitor_armed);
                        let own = self.player.as_ref().map_or(0, |p| p.own_latency(self.engine.session(), t.id));
                        Some(if monitored && own > 0 { Reference::Monitored } else { Reference::Heard })
                    }
                }
            }
            TrackKind::Instrument | TrackKind::Midi => match t.mixer.placement {
                Placement::Heard => Some(Reference::Heard),
                Placement::Monitored => Some(Reference::Monitored),
                Placement::Auto if t.kind == TrackKind::Instrument => Some(Reference::Monitored),
                Placement::Auto if t.midi_output.is_external() => Some(Reference::Heard),
                Placement::Auto => Some(Reference::Monitored),
            },
            _ => None,
        }
    }

    /// Whether `input` is the return path of an External Instrument or a hardware insert in the
    /// session, by path name (rule 2.3).
    fn is_return_path(&self, input: &str) -> bool {
        let s = self.engine.session();
        s.tracks.iter().any(|t| {
            t.external_instrument().is_some_and(|e| e.ret == input)
                || t.mixer.inserts.iter().flatten().any(|i| i.hardware.as_ref().is_some_and(|h| h.ret == input))
        })
    }

    /// At preparation, for a take on `track` whose input names a hardware insert's return: the
    /// delay the active plan executes before that insert sends now (0 when it does not run), the
    /// refusal's lookback until the latch. None when the track's input is no hardware insert's
    /// return, or an External Instrument also names it (the External Instrument wins).
    fn hardware_return_lookback(&self, track: TrackId) -> Option<Samples> {
        let s = self.engine.session();
        let transit_model::Route::Hardware(input) = &s.track(track)?.mixer.input else { return None };
        if s.tracks.iter().any(|t| t.external_instrument().is_some_and(|e| &e.ret == input)) {
            return None;
        }
        let (owner, slot) = s.tracks.iter().find_map(|t| {
            t.mixer.inserts.iter().position(|i| i.as_ref().and_then(|i| i.hardware.as_ref()).is_some_and(|h| &h.ret == input)).map(|k| (t.id, k))
        })?;
        let delay = self.player.as_ref().and_then(|p| p.hardware_send_delay(s, owner, slot));
        Some(delay.and_then(|d| Samples::try_from(d).ok()).unwrap_or(0))
    }

    /// The SENT shift of the take on `track` (rule 2.3's table): when the device channels its writer
    /// records are all a hardware insert's return and that insert runs in the active plan, the delay
    /// the plan executes before the insert sends, in session samples (the mix renders at the session
    /// rate, whatever the device's: rule 3.3). None when they are no running insert's return, or the
    /// take's preparation placed it as an External Instrument's return (the External Instrument
    /// wins; only one that preparation would use counts, so an inactive one does not).
    fn captured_return_shift(&self, track: TrackId) -> Option<Samples> {
        use super::external_return::{Meets, return_meets};
        if self.external_return.iter().any(|r| r.track == track) {
            return None;
        }
        let channels = &self.placement.captured.iter().find(|(t, _)| *t == track)?.1;
        let s = self.engine.session();
        let io = self.engine.io_map();
        let meets = |name: &str| io.available_input(name).map_or(Meets::Outside, |p| return_meets(channels, &p.channels));
        let player = self.player.as_ref()?;
        let delay = s.tracks.iter().find_map(|t| {
            t.mixer.inserts.iter().enumerate().find_map(|(k, i)| {
                let h = i.as_ref()?.hardware.as_ref()?;
                if meets(&h.ret) == Meets::Return { player.hardware_send_delay(s, t.id, k) } else { None }
            })
        })?;
        Samples::try_from(delay).ok()
    }

    /// At preparation: every armed track's reference, logged; with the switch on, each HEARD or
    /// MONITORED audio take's placement carries it, a HEARD take's shift still to latch (rule 3.12).
    /// A SENT or unresolved take is left as prepared (an External Instrument's return keeps what its
    /// own preparation wrote, switch on or off).
    pub(super) fn resolve_pass_references(&mut self, takes: &mut [transit_engine::io::Take], midi: &[TrackId]) {
        let s = self.engine.session_arc();
        let tracks: Vec<(TrackId, Option<Reference>)> =
            takes.iter().map(|t| t.track).chain(midi.iter().copied()).map(|id| (id, s.track(id).and_then(|t| self.reference_of(t)))).collect();
        for (id, r) in &tracks {
            let name = s.track(*id).map_or("", |t| t.name.as_str());
            log::info!("recording: {name} records {} (ADR 0073 rule 3.1)", r.map_or("as today", reference_name));
        }
        self.placement.latched.clone_from(&tracks);
        if self.heard_shifts_applied() {
            self.say_related_timing(&tracks);
        }
        self.placement.heard = None;
        self.placement.heard_tracks.clear();
        self.placement.heard_midi.clear();
        self.placement.hardware_returns.clear();
        self.placement.returns_decided = false;
        self.placement.arrival_midi.clear();
        if !self.heard_shifts_applied() {
            return;
        }
        self.placement.heard_midi = midi.iter().copied().filter(|id| tracks.iter().any(|(t, r)| t == id && *r == Some(Reference::Heard))).collect();
        let echoed = |id: &TrackId| {
            s.track(*id).is_some_and(|t| t.midi_output.is_external()) && tracks.iter().any(|(t, r)| t == id && *r == Some(Reference::Monitored))
        };
        self.placement.arrival_midi = midi.iter().copied().filter(|id| self.placement.heard_midi.contains(id) || echoed(id)).collect();
        for take in takes.iter_mut() {
            if take.placement.is_some_and(|p| p.reference == Some(Reference::Sent)) {
                continue;
            }
            match tracks.iter().find(|(id, _)| *id == take.track).and_then(|(_, r)| *r) {
                Some(Reference::Heard) => {
                    take.placement = Some(ResolvedPlacement { reference: Some(Reference::Heard), shift: None });
                    self.placement.heard_tracks.push(take.track);
                }
                Some(Reference::Monitored) => take.placement = Some(ResolvedPlacement { reference: Some(Reference::Monitored), shift: Some(0) }),
                Some(Reference::Sent) => {
                    // Its shift is the send delay in force at the latch (definition 1.5), written
                    // with the HEARD shifts ([`Self::latch_heard_shifts`]); until then the
                    // prepared send delay is only the refusal's lookback.
                    if let Some(prepared) = self.hardware_return_lookback(take.track) {
                        take.placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: None });
                        self.placement.hardware_returns.push((take.track, prepared));
                    }
                }
                None => {}
            }
        }
        // The plan the Record starts with, not the newest presented block: a plug-in inserted in the
        // step before the press is in it (the ruling on the zero-latency refusal).
        let planned = self.player.as_ref().map_or(0, |p| p.planned_heard_delay(self.engine.session()));
        self.placement.heard_lookback = Samples::try_from(planned).unwrap_or(0);
    }

    /// Rule 3.2: when the pass arms a MIDI track with an external destination and an audio track
    /// whose resolved references differ (HEARD and MONITORED; an audio track SENT by route has no
    /// setting to make alike), one notice for the pass, said on each track it names.
    fn say_related_timing(&mut self, tracks: &[(TrackId, Option<Reference>)]) {
        let s = self.engine.session_arc();
        let (mut midi, mut audio) = (Vec::new(), Vec::new());
        for (id, r) in tracks {
            let (Some(t), Some(r)) = (s.track(*id), *r) else { continue };
            if t.kind == transit_model::TrackKind::Midi && t.midi_output.is_external() {
                midi.push((*id, t.name.clone(), r));
            } else if t.kind == transit_model::TrackKind::Audio && r != Reference::Sent {
                audio.push((*id, t.name.clone(), r));
            }
        }
        let names = |v: &[(TrackId, String, Reference)]| v.iter().map(|(_, n, r)| (n.clone(), *r)).collect::<Vec<_>>();
        let Some(text) = related_timing_text(&names(&midi), &names(&audio)) else { return };
        log::info!("recording: {text}");
        // A track is named when a track of the other kind records otherwise.
        let differs = |r: Reference, other: &[(TrackId, String, Reference)]| other.iter().any(|(_, _, x)| *x != r);
        let said: Vec<_> = midi
            .iter()
            .filter(|(_, _, r)| differs(*r, &audio))
            .chain(audio.iter().filter(|(_, _, r)| differs(*r, &midi)))
            .map(|(id, _, _)| transit_engine::recording_notice::Said::new(*id, transit_engine::recording_notice::Reason::RelatedTiming(text.clone())))
            .collect();
        self.engine.say_recording_outcomes(self.pass_id, &said);
    }

    /// The reference the pass under way latched for track `t` (`Some(None)`: latched as today's
    /// placement); None outside a pass, or for a track the pass does not record.
    pub(crate) fn latched_reference(&self, t: TrackId) -> Option<Option<Reference>> {
        let in_pass =
            matches!(self.lifecycle.phase, TransportPhase::RecordPending { .. } | TransportPhase::CountIn { .. } | TransportPhase::Recording { .. });
        if !in_pass {
            return None;
        }
        self.placement.latched.iter().find(|(id, _)| *id == t).map(|(_, r)| *r)
    }

    /// `D_L` of the pass under way, once the start published it (the audio pass's start, else a
    /// MIDI-only pass's own).
    pub(crate) fn pass_heard_delay(&mut self) -> Option<HeardDelay> {
        #[cfg(test)]
        if self.placement.test_withhold_heard {
            return None;
        }
        if self.placement.heard.is_none() {
            let d = self
                .admission
                .pass_reader
                .as_ref()
                .and_then(transit_playback::record::start::Reader::heard_delay)
                .or_else(|| self.player.as_ref().and_then(transit_playback::Player::midi_recording_reader).and_then(|r| r.heard_delay()))?;
            log::info!(
                "recording: heard delay at the latch {} samples{} (ADR 0073 definition 1.3)",
                d.latency,
                if d.approximate {
                    if d.unknown { ", approximate, unknown bound".to_string() } else { format!(", approximate within {}", d.bound) }
                } else {
                    String::new()
                }
            );
            self.placement.heard = Some(d);
        }
        self.placement.heard
    }

    /// With the switch on: each HEARD take of `plan` gets its shift `D_L` once the start published
    /// it, and each take recording a hardware insert's return its send delay in force then (rule
    /// 2.3, fixed at the latch); 0 when `finished` and the start never was. True when anything
    /// changed.
    pub(super) fn latch_heard_shifts(&mut self, plan: &mut transit_engine::io::Recording, finished: bool) -> bool {
        let d = self.pass_heard_delay();
        if !self.heard_shifts_applied() || (d.is_none() && !finished) {
            return false;
        }
        let shift = d.map_or(0, |d| Samples::try_from(d.latency).unwrap_or(0));
        let mut changed = false;
        if !self.placement.returns_decided {
            self.placement.returns_decided = true;
            changed |= self.latch_hardware_returns(plan, d.is_some());
        }
        for take in plan.takes.iter_mut().filter(|t| t.placement == Some(ResolvedPlacement { reference: Some(Reference::Heard), shift: None })) {
            if d.is_none() {
                log::warn!("recording: the heard delay was never published; the take is placed as captured");
            }
            take.placement = Some(ResolvedPlacement { reference: Some(Reference::Heard), shift: Some(shift) });
            changed = true;
        }
        changed
    }

    /// Once per pass, when the start is published (`started`; at the pass's end without it, 0):
    /// every audio take of `plan` that the channels its writer records make a running hardware
    /// insert's return is SENT with the send delay the plan executes then, whatever the preparation
    /// resolved (an insert turned on, or the track's input edited, after the press changes nothing
    /// the take records); a take prepared as such a return that records none is SENT with 0. An
    /// External Instrument's return keeps what its own preparation wrote. True when anything changed.
    fn latch_hardware_returns(&mut self, plan: &mut transit_engine::io::Recording, started: bool) -> bool {
        let pending = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: None });
        let mut changed = false;
        for take in &mut plan.takes {
            if self.external_return.iter().any(|r| r.track == take.track) {
                continue;
            }
            let shift = match started.then(|| self.captured_return_shift(take.track)).flatten() {
                Some(shift) => shift,
                None if take.placement == pending => {
                    if !started {
                        log::warn!("recording: the heard delay was never published; the hardware insert's return is placed as captured");
                    }
                    0
                }
                None => continue,
            };
            log::info!("recording: a hardware insert's return, shifted by its send delay {shift} samples at the latch (ADR 0073 rule 2.3)");
            take.placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: Some(shift) });
            self.placement.heard_tracks.retain(|t| *t != take.track);
            if !self.placement.hardware_returns.iter().any(|(t, _)| *t == take.track) {
                self.placement.hardware_returns.push((take.track, 0));
            }
            changed = true;
        }
        changed
    }

    /// Every frame while recording: the latched shifts into the plan, then an autosave.
    pub(crate) fn follow_heard_shifts(&mut self) {
        let Some(mut plan) = self.take_plan.take() else { return };
        let changed = self.latch_heard_shifts(&mut plan, false);
        self.take_plan = Some(plan);
        if changed && let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// The HEARD MIDI tracks of the pass (switch on): their events are placed by arrival.
    pub(super) fn heard_midi_tracks(&self) -> &[TrackId] {
        &self.placement.heard_midi
    }

    /// The MIDI tracks of the pass placed by each event's arrival (switch on): the HEARD ones and the
    /// MONITORED ones echoed to an external port.
    pub(super) fn arrival_midi_tracks(&self) -> &[TrackId] {
        &self.placement.arrival_midi
    }

    /// Track `track`'s MIDI shift: `D_L` for a HEARD MIDI track once known (0 when it never was,
    /// said in the log), 0 for every other track.
    pub(super) fn midi_shift(&self, track: TrackId) -> Samples {
        if !self.placement.heard_midi.contains(&track) {
            return 0;
        }
        self.placement.heard.map_or(0, |d| Samples::try_from(d.latency).unwrap_or(0))
    }

    /// What the automation refusal's seam reports for a HEARD take of `t` (switch on): it may be
    /// shifted from its preparation until `D_L` is latched, then it is placed with that shift; the
    /// notice lookback is the heard delay of the plan the Record started with. When that is 0 the
    /// take is known unshifted from the press, until a latch with a nonzero `D_L` (a delay added
    /// after the press: the refusal then begins at the latch). None for a track that records no
    /// HEARD take (or with the switch off).
    pub(super) fn heard_outlook(&self, t: TrackId) -> Option<transit_engine::shifted_writing::ShiftedTake> {
        if !self.heard_shifts_applied() {
            return None;
        }
        if self.placement.heard_midi.contains(&t) && !self.placement.heard_tracks.contains(&t) {
            let latched = self.placement.heard.map(|d| Samples::try_from(d.latency).unwrap_or(0));
            return Some(outlook(latched, self.placement.heard_lookback));
        }
        if !self.placement.heard_tracks.contains(&t) {
            return None;
        }
        let latched = self
            .take_plan
            .as_ref()
            .filter(|plan| plan.pass_id == self.pass_id)
            .and_then(|plan| plan.takes.iter().find(|take| take.track == t))
            .and_then(|take| take.placement)
            .and_then(|p| p.shift);
        Some(outlook(latched, self.placement.heard_lookback))
    }

    /// What the automation refusal's seam reports for a take of `t` recording a hardware insert's
    /// return (switch on): placed with its send delay, so refused while that may be nonzero (the
    /// ruling of 2026-12-14 covers SENT takes). None for any other track.
    pub(super) fn hardware_outlook(&self, t: TrackId) -> Option<transit_engine::shifted_writing::ShiftedTake> {
        let (_, prepared) = self.placement.hardware_returns.iter().find(|(id, _)| *id == t)?;
        let latched = self
            .take_plan
            .as_ref()
            .filter(|plan| plan.pass_id == self.pass_id)
            .and_then(|plan| plan.takes.iter().find(|take| take.track == t))
            .and_then(|take| take.placement)
            .and_then(|p| p.shift);
        Some(outlook(latched, *prepared))
    }

    /// A take's shift in `plan`, whatever its reference (HEARD's `D_L`, an External Instrument
    /// return's `max(0, C − T)`, 0 otherwise), in output-device frames, for the walk of its press
    /// lead.
    pub(super) fn take_shift_frames(&self, plan: &transit_engine::io::Recording, track: TrackId) -> u64 {
        let shift = plan.takes.iter().find(|t| t.track == track).and_then(|t| t.placement).and_then(|p| p.shift).unwrap_or(0);
        let device = self.recorder.as_ref().map_or(0, |r| u64::from(r.sample_rate));
        let session = u64::from(self.engine.session().sample_rate.hz());
        let shift = u64::try_from(shift.max(0)).unwrap_or(0);
        if device == 0 || session == 0 || device == session { shift } else { (shift * device + session / 2) / session }
    }
}

/// Rule 3.2's sentence: "Keys records as heard and Vox as monitored; set them alike if they record
/// one performance.", one clause for each way the external MIDI tracks and the audio tracks
/// differ, the tracks named. None when nothing differs.
pub(crate) fn related_timing_text(midi: &[(String, Reference)], audio: &[(String, Reference)]) -> Option<String> {
    fn joined(v: &[String]) -> String {
        match v {
            [] => String::new(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        }
    }
    let word = |r: Reference| if r == Reference::Heard { "as heard" } else { "as monitored" };
    let of = |v: &[(String, Reference)], r: Reference| v.iter().filter(|(_, x)| *x == r).map(|(n, _)| n.clone()).collect::<Vec<_>>();
    let mut clauses = Vec::new();
    for (m, a) in [(Reference::Heard, Reference::Monitored), (Reference::Monitored, Reference::Heard)] {
        let (mn, an) = (of(midi, m), of(audio, a));
        if !mn.is_empty() && !an.is_empty() {
            let verb = if mn.len() == 1 { "records" } else { "record" };
            clauses.push(format!("{} {verb} {} and {} {}", joined(&mn), word(m), joined(&an), word(a)));
        }
    }
    (!clauses.is_empty()).then(|| format!("{}; set them alike if they record one performance.", clauses.join("; ")))
}

/// The refusal seam's answer for a take whose shift is `latched` (None: not yet) and whose largest
/// possible shift at preparation was `prepared`: known unshifted while both are 0.
fn outlook(latched: Option<Samples>, prepared: Samples) -> transit_engine::shifted_writing::ShiftedTake {
    use transit_engine::shifted_writing::{ShiftOutlook, ShiftedTake};
    let outlook = match latched {
        Some(0) | None if prepared == 0 => ShiftOutlook::KnownZero,
        Some(s) => ShiftOutlook::Latched(s),
        None => ShiftOutlook::Possible,
    };
    ShiftedTake { outlook, press_lead: latched.unwrap_or(prepared) }
}

fn reference_name(r: Reference) -> &'static str {
    match r {
        Reference::Heard => "as heard",
        Reference::Monitored => "as monitored",
        Reference::Sent => "as sent (placed as today on this line)",
    }
}

#[cfg(test)]
#[path = "placement_tests.rs"]
mod tests;
