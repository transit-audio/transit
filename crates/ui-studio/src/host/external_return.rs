//! An External Instrument's return recorded on an audio track is placed by the instrument's latency
//! (ADR 0073 amendment 2026-12-16, rule 2.3 as amended).
//!
//! **Which takes.** At preparation, an armed audio take that records the device channels of an
//! External Instrument's return (all of them or some, as the take planner resolves its input: a
//! track left on its default input records channels `0..width`; a take that also records channels
//! outside the return is placed by it, its timing estimated) in the session whose strip would count
//! a nonzero latency `C` now: the
//! instrument's MIDI port is usable, its return resolves on the open device, live input is open, a
//! latency is set (manual, measured, or stale), and its track is neither inactive nor frozen. The
//! same input recorded with no External Instrument naming it is an ordinary take. Identified once,
//! at the press: an assignment changed during the pass does not change it (one shift per take,
//! rule 1.5; a `C` changed during the pass leaves the take off by the change, as rule 3.6 governs).
//!
//! **The shift.** `C` is read as the strip reads it (`IoMap::external_latency_of` through the mix's
//! report, the aligned figure while the #709 term is in force). `T` is the round trip today's
//! position already removes, from the latch's own mapping ([`Recorder::latch_round_trip`],
//! converted to session frames). Once the latch is placed the take's shift `max(0, C − T)` is
//! written into the recovery plan; until then it is missing, so a crash before it recovers with 0
//! and says so (rule 3.12). Without `T` (an input on another device) the shift is 0: today's
//! placement, no claim made.
//!
//! **What is said.** Nothing when the figure allows Exact (the take is simply right). When the
//! figure is the musician's statement or measured at other settings, the take's timing is
//! estimated, and the pass's report names the track, the instrument and why (section 3).
//!
//! [`Recorder::latch_round_trip`]: transit_playback::record::Recorder::latch_round_trip

use super::*;
use transit_engine::take_placement::{Reference, ResolvedPlacement};
use transit_model::ExternalSource;

/// One armed audio take recording an External Instrument's return, resolved at the press.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExternalReturn {
    /// The armed audio track.
    pub(crate) track: TrackId,
    /// The External Instrument's track name.
    pub(crate) instrument: String,
    /// `C` in session samples, as the strip counts it.
    pub(crate) latency: Samples,
    /// Why the figure leaves the take's timing estimated (section 3); None when it allows Exact.
    pub(crate) estimated: Option<String>,
    /// Placed without the instrument's latency: `T` never became known (an input on another
    /// device than the output, no duplex read position), so the take keeps today's placement and
    /// the musician is told on the take.
    pub(crate) unshifted: bool,
}

/// Why a take is estimated when the strip's read position at the latch was not known, so the
/// round trip was taken to the newest capture block's beginning (it may be short by the reader's
/// backlog).
const ROUND_TRIP_ESTIMATED: &str = "less an interface round trip estimated from the input's newest block";

/// A measured figure's spread above which the card itself called it unsteady (ADR 0020, 1.0 ms).
const STEADY_MS: f64 = 1.0;

impl StudioApp {
    /// The armed audio takes of `takes` recording an External Instrument's return, with `C` and the
    /// figure's outcome, as the strips would count them now; and, while the session holds an
    /// External Instrument, why each other take is not one (for the log). Each take comes with the
    /// device channels it records as the take planner resolved them
    /// ([`transit_engine::io::plan_takes_with`]: the default input is channels `0..width`), so
    /// recognition reads exactly what the take records ([`return_meets`]).
    pub(super) fn external_returns(&self, takes: &[(TrackId, Vec<usize>)]) -> (Vec<ExternalReturn>, Vec<String>) {
        let reports = self.external_reports();
        let alignment = self.player.as_ref().map(transit_playback::Player::input_alignment).unwrap_or_default();
        let s = self.engine.session();
        let io = self.engine.io_map();
        // A Return's device channels and path name as the mix resolves them (it calls an External
        // Instrument Ready only when its Return is an available input path; case-insensitive).
        let return_of = |name: &str| io.available_input(name).map(|p| (p.channels.clone(), p.name.clone()));
        let order = |t: TrackId| s.tracks.iter().position(|k| k.id == t).unwrap_or(usize::MAX);
        let name_of = |t: TrackId| s.track(t).map_or_else(String::new, |k| k.name.clone());
        let rate = s.sample_rate.hz();
        let running = self.device_rate();
        let mut out = Vec::new();
        let mut skipped = Vec::new();
        for (track, records) in takes {
            let track = *track;
            let mut why_not: Vec<String> = Vec::new();
            let mut found = Vec::new();
            for r in &reports {
                let instrument = name_of(r.track);
                let Some((ret, input)) = return_of(&r.ret) else {
                    why_not.push(format!("{instrument}'s Return {} is not an available input", r.ret));
                    continue;
                };
                let meets = return_meets(records, &ret);
                if meets == Meets::Outside {
                    why_not.push(format!(
                        "channels differ: it records {} and {instrument}'s Return {input} is {}",
                        channels_text(records),
                        channels_text(&ret)
                    ));
                    continue;
                }
                if r.state != transit_mix::ExternalState::Ready {
                    why_not.push(format!("{instrument} is not ready ({:?})", r.state));
                    continue;
                }
                let Some(t) = s.track(r.track).filter(|t| !t.inactive && t.freeze.is_none()) else {
                    why_not.push(format!("{instrument} is inactive or frozen"));
                    continue;
                };
                let c = if alignment == transit_model::Alignment::Valid { r.aligned_latency } else { r.latency };
                match c.filter(|&c| c > 0) {
                    Some(c) => found.push((order(r.track), t.name.clone(), Samples::from(c), r.source.clone(), input, meets)),
                    None => why_not.push(format!("no latency known for {instrument}")),
                }
            }
            // Several External Instruments returning on one input: which one's MIDI plays into
            // this take is not known at the press, so the first by track order places it and its
            // timing is estimated (the rule recorded with the amendment's build).
            found.sort_by_key(|f| f.0);
            let several = found.len();
            let Some((_, instrument, latency, source, input, meets)) = found.into_iter().next() else {
                if !why_not.is_empty() {
                    skipped.push(format!(
                        "recording: {} is recorded as an ordinary take, not an External Instrument's return: {}",
                        name_of(track),
                        why_not.join("; ")
                    ));
                }
                continue;
            };
            let why = match source {
                Some(ExternalSource::Manual) => Some("set by hand".to_string()),
                Some(ExternalSource::Stale(m)) => Some(format!("measured at {} kHz / {}", khz(m.rate), m.buffer)),
                Some(ExternalSource::Measured(m)) if m.hint(running, transit_model::hint_alignment(alignment, rate, running)).is_some() => {
                    Some("measured under another converter alignment".to_string())
                }
                // The measurement's own judgment (made on the unrounded spread); a figure stored
                // before it was kept is judged by its stored spread.
                Some(ExternalSource::Measured(m)) if m.unsteady || f64::from(m.spread_frames) * 1000.0 > STEADY_MS * f64::from(m.rate.max(1)) => {
                    Some("measured unsteady".to_string())
                }
                _ => None,
            };
            // A take that records the Return and other inputs besides: placed by the instrument it
            // records, but whether the other channels carry the same source cannot be known, so its
            // timing is estimated.
            let mut notes = Vec::new();
            if several > 1 {
                notes.push(format!("the first of {several} External Instruments returning on {input}"));
            }
            if meets == Meets::Wider {
                notes.push(format!("the take also records inputs outside {input}"));
            }
            let notes = notes.join("; ");
            let estimated = match (why, notes.is_empty()) {
                (why, true) => why,
                (None, false) => Some(format!("({notes})")),
                (Some(why), false) => Some(format!("{why} ({notes})")),
            };
            out.push(ExternalReturn { track, instrument, latency, estimated, unshifted: false });
        }
        (out, skipped)
    }

    /// At preparation: the External Instrument returns among `takes` get their reference and a
    /// shift still to latch (rule 3.12: a crash before it recovers with 0, said).
    /// `records` is each take's device channels as the planner resolved them.
    pub(super) fn prepare_external_returns(&mut self, takes: &mut [transit_engine::io::Take], records: &[(TrackId, Vec<usize>)]) {
        let (found, skipped) = self.external_returns(records);
        self.external_return = found;
        for line in skipped {
            self.external_return_said(line);
        }
        for take in takes.iter_mut().filter(|t| self.external_return.iter().any(|r| r.track == t.track)) {
            take.placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: None });
        }
    }

    /// What the automation refusal's seam reports for `t` ([`StudioApp::shifted_take`]; ADR 0073
    /// refusal amendment, S6's requirement): a take of the pass now prepared that records an
    /// External Instrument's return may be shifted from its preparation on (fresh or resumed: both
    /// prepare it here) until its shift is latched, then it is placed with that shift; every other
    /// take is placed with no shift. The notice-only lookback before the press is the instrument's
    /// `C`, the largest shift the take can be given (`max(0, C − T)` with `T` not known yet): a
    /// write that ended within it lies where the take's material may be placed.
    pub(crate) fn placement_outlook(&self, t: TrackId) -> transit_engine::shifted_writing::ShiftedTake {
        use transit_engine::shifted_writing::{ShiftOutlook, ShiftedTake};
        let Some(ret) = self.external_return.iter().find(|r| r.track == t) else { return ShiftedTake::default() };
        let latched = self
            .take_plan
            .as_ref()
            .filter(|plan| plan.pass_id == self.pass_id)
            .and_then(|plan| plan.takes.iter().find(|take| take.track == t))
            .and_then(|take| take.placement)
            .and_then(|p| p.shift);
        ShiftedTake { outlook: latched.map_or(ShiftOutlook::Possible, ShiftOutlook::Latched), press_lead: ret.latency }
    }

    /// `T` in session samples once the latch is placed (see the module docs), and whether it was
    /// measured to the strip's own read position (false: the newest capture block's beginning
    /// stood in, so the take's timing is estimated).
    fn latch_round_trip(&self) -> Option<(Samples, bool)> {
        #[cfg(test)]
        if let Some(t) = self.test_round_trip {
            return t;
        }
        let r = self.recorder.as_ref()?;
        let trip = r.latch_round_trip()?;
        let frames = trip.frames;
        let (session, device) = (u64::from(self.engine.session().sample_rate.hz()), u64::from(r.sample_rate));
        let t = if device == 0 || device == session { frames } else { (frames * session + device / 2) / device };
        Samples::try_from(t).ok().map(|t| (t, trip.exact))
    }

    /// Writes each External Instrument return's latched shift into `plan` once the latch is placed,
    /// or 0 when `finished` and `T` never became known (the return is then marked to be told).
    /// True when anything changed.
    pub(super) fn latch_external_returns(&mut self, plan: &mut transit_engine::io::Recording, finished: bool) -> bool {
        if self.external_return.is_empty() {
            return false;
        }
        let t = self.latch_round_trip();
        if t.is_none() && !finished {
            return false;
        }
        let mut changed = false;
        let rate = self.engine.session().sample_rate.hz();
        let mut lines = Vec::new();
        for take in plan.takes.iter_mut() {
            let Some(ret) = self.external_return.iter_mut().find(|r| r.track == take.track) else { continue };
            if take.placement.is_some_and(|p| p.shift.is_some()) {
                continue;
            }
            let shift = t.map_or(0, |(t, _)| transit_engine::take_placement::external_return_shift(ret.latency, t));
            if t.is_some_and(|(_, exact)| !exact) && ret.estimated.is_none() {
                ret.estimated = Some(ROUND_TRIP_ESTIMATED.to_string());
            }
            if t.is_none() {
                log::warn!("recording: the return of {} is placed as captured: the input's round trip is not known", ret.instrument);
                ret.unshifted = true;
            }
            take.placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: Some(shift) });
            if let Some((t, exact)) = t {
                let track = self.engine.session().track(take.track).map_or_else(String::new, |k| k.name.clone());
                let ms = |f: Samples| ms_at(f, rate);
                let how = if exact { "exact" } else { "estimated" };
                let (c, instrument) = (ret.latency, ret.instrument.clone());
                lines.push(format!(
                    "recording: {track} placed by {instrument}'s latency: C {c} frames ({}), T {t} frames ({}, {how}), shift {shift} frames ({})",
                    ms(c),
                    ms(t),
                    ms(shift)
                ));
            }
            // The figure's source travels with the plan, so recovery says what the pass says.
            take.estimated = ret.estimated.as_ref().map(|why| format!("{}'s latency {why}", ret.instrument));
            changed = true;
        }
        for line in lines {
            self.external_return_said(line);
        }
        changed
    }

    /// One line of the return's recognition or placement, in the log (and kept for the tests).
    fn external_return_said(&mut self, line: String) {
        log::info!("{line}");
        #[cfg(test)]
        self.external_return_log.push(line);
    }

    /// Every frame while recording: the latched shifts into the plan, then an autosave.
    pub(super) fn follow_external_returns(&mut self) {
        let Some(mut plan) = self.take_plan.take() else { return };
        let changed = self.latch_external_returns(&mut plan, false);
        self.take_plan = Some(plan);
        if changed && let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// The take's shift in the plan, in output frames, for the walk of its press lead.
    pub(super) fn external_return_shift_frames(&self, plan: &transit_engine::io::Recording, track: TrackId) -> u64 {
        let shift = plan.takes.iter().find(|t| t.track == track).and_then(|t| t.placement).and_then(|p| p.shift).unwrap_or(0);
        let device = self.recorder.as_ref().map_or(0, |r| u64::from(r.sample_rate));
        let session = u64::from(self.engine.session().sample_rate.hz());
        let shift = u64::try_from(shift.max(0)).unwrap_or(0);
        if device == 0 || session == 0 || device == session { shift } else { (shift * device + session / 2) / session }
    }

    /// The pass report's note for each External Instrument return of `plan` placed by its figure
    /// (a shift above 0) whose timing that figure leaves estimated (section 3), naming the track,
    /// the instrument and why. A return placed as today (`C` not above `T`) makes no claim. A
    /// return placed without its instrument's latency because `T` never became known is said as a
    /// notice on its track (it leads the pass's report with the other recording outcomes).
    pub(super) fn external_return_notes(&mut self, plan: &transit_engine::io::Recording, placed: &[transit_model::ClipId]) -> Vec<String> {
        use transit_engine::recording_notice::{Reason, Said};
        // Only of a take that placed a clip (as recovery says it): a pass stopped before anything
        // was recorded has no take to be late.
        let s = self.engine.session();
        let placed_on = |track: TrackId| placed.iter().any(|c| s.find_clip(*c).is_some_and(|(t, _)| t == track));
        let unshifted: Vec<Said> = self
            .external_return
            .iter()
            .filter(|r| r.unshifted && plan.takes.iter().any(|t| t.track == r.track) && placed_on(r.track))
            .map(|r| Said::new(r.track, Reason::LatencyNotApplied(separate_device_note(&r.instrument))))
            .collect();
        self.engine.say_recording_outcomes(plan.pass_id, &unshifted);
        let s = self.engine.session();
        plan.takes
            .iter()
            .filter(|t| t.placement.and_then(|p| p.shift).is_some_and(|s| s > 0) && self.external_return.iter().any(|r| r.track == t.track))
            .filter_map(|t| {
                let source = t.estimated.as_deref()?;
                let track = s.track(t.track).map_or("", |k| k.name.as_str());
                Some(transit_engine::take_placement::estimated_note(track, source))
            })
            .collect()
    }
}

/// What a return placed without its instrument's latency says when the input and output are
/// different devices (no duplex read position, so no round trip `T` to place it by).
pub(crate) fn separate_device_note(instrument: &str) -> String {
    format!(
        "Placed without {instrument}'s latency because the input and output are different devices, so this take may sit late by up to that latency. Its file is kept."
    )
}

/// How the device channels a take records (`records`, as the take planner resolved them;
/// `usize::MAX` is a silent channel) meet an External Instrument's Return channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Meets {
    /// Every channel recorded is the Return's: the Return whole or a part of it (a mono track on
    /// one side of a stereo Return).
    Return,
    /// The Return's channels and others besides (a stereo track over a mono Return).
    Wider,
    /// No channel of the Return.
    Outside,
}

/// [`Meets`] for a take recording `records` and a Return on `ret`.
pub(crate) fn return_meets(records: &[usize], ret: &[u16]) -> Meets {
    let heard: Vec<usize> = records.iter().copied().filter(|&c| c != usize::MAX).collect();
    let on_return = |c: &usize| ret.iter().any(|&r| usize::from(r) == *c);
    match (heard.iter().any(on_return), heard.iter().all(on_return)) {
        (false, _) => Meets::Outside,
        (true, true) => Meets::Return,
        (true, false) => Meets::Wider,
    }
}

/// Device channels as a musician counts them ("1", "1-2", "1, 3"), silent ones left out.
fn channels_text<C: Copy + TryInto<usize>>(channels: &[C]) -> String {
    let mut v: Vec<usize> = channels.iter().filter_map(|&c| c.try_into().ok()).filter(|&c| c != usize::MAX).collect();
    v.sort_unstable();
    v.dedup();
    match v[..] {
        [] => "no channel".into(),
        [a] => format!("input {}", a + 1),
        [a, b] if b == a + 1 => format!("inputs {}-{}", a + 1, b + 1),
        _ => format!("inputs {}", v.iter().map(|c| (c + 1).to_string()).collect::<Vec<_>>().join(", ")),
    }
}

/// `frames` at `rate` in milliseconds, one decimal.
fn ms_at(frames: Samples, rate: u32) -> String {
    format!("{:.1} ms", f64::from(i32::try_from(frames).unwrap_or(i32::MAX)) * 1000.0 / f64::from(rate.max(1)))
}

fn khz(rate: u32) -> String {
    let k = f64::from(rate) / 1000.0;
    if (k - k.round()).abs() < 1e-9 { format!("{k:.0}") } else { format!("{k}") }
}

#[cfg(test)]
#[path = "external_return_tests.rs"]
mod tests;
