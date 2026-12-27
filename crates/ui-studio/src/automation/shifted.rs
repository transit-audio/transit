//! No automation writing beside a take that may be shifted (ADR 0073 Part 4 as amended for v0.8.0,
//! the maintainer's ruling of 2026-12-14, concession 1; the rule is
//! [`transit_engine::shifted_writing`]; issue #829 tracks writing there for real).
//!
//! [`StudioApp::shifted_take`] is the one seam: what a recording track's take would be placed with.
//! Activation (ADR 0073 S6) supplies it ([`StudioApp::placement_outlook`]): a take recording an
//! External Instrument's return may be shifted from its preparation on; every other take is placed
//! with no shift and answers [`ShiftOutlook::KnownZero`]. Tests set a double.

use super::*;
#[cfg(doc)]
use transit_engine::shifted_writing::ShiftOutlook;
use transit_engine::shifted_writing::{self as rule, ShiftedTake};

impl StudioApp {
    /// THE seam (S6 supplies it): the shift outlook of the take `t` would record and the length of
    /// the notice-only lookback before its press (not retained input). A take no activated
    /// reference can shift answers `KnownZero` with a lookback of 0.
    pub(crate) fn shifted_take(&self, t: TrackId) -> ShiftedTake {
        #[cfg(test)]
        if let Some(x) = self.auto.shift_double.get(&t) {
            return *x;
        }
        self.placement_outlook(t)
    }

    /// Tests: the take of `t` is placed with `take` (the seam's double).
    #[cfg(test)]
    pub(crate) fn set_shifted_take(&mut self, t: TrackId, take: ShiftedTake) {
        self.auto.shift_double.insert(t, take);
    }

    /// The tracks a recording pass records: record-enabled, active audio, MIDI and instrument
    /// tracks (what `arm_recorder` arms).
    pub(crate) fn recording_tracks(&self) -> Vec<TrackId> {
        self.engine
            .session()
            .tracks
            .iter()
            .filter(|t| t.mixer.record_arm && !t.inactive && (t.kind == transit_model::TrackKind::Audio || t.kind.is_midi()))
            .map(|t| t.id)
            .collect()
    }

    /// The take `t` records, when its writing is refused: a track the engaged pass records (taken
    /// when the pass was prepared, not the live R buttons) whose take may be shifted.
    fn refused_take(&self, t: TrackId) -> bool {
        self.auto.shift_pass.contains(&t) && rule::refuses_writing(self.shifted_take(t))
    }

    /// The lanes `t` writes now, or would write as soon as the transport plays: Volume in Write,
    /// every lane with an open run of the pass, every latched lane, every held control of a Touch,
    /// Latch or Write track. An idle Touch or Latch mode writes nothing.
    fn writing_lanes(&self, t: TrackId) -> Vec<Lane> {
        use AutomationMode as M;
        let s = self.engine.session_arc();
        let Some(track) = s.track(t) else { return Vec::new() };
        let mode = track.mixer.automation_mode;
        let mut lanes = Vec::new();
        if mode == M::Write {
            lanes.push(Lane::Volume);
        }
        let open = self.auto.last.keys().chain(self.auto.latched.iter()).filter(|(id, _)| *id == t).filter_map(|(_, l)| Lane::parse(l));
        lanes.extend(open);
        if matches!(mode, M::Write | M::Touch | M::Latch | M::TouchLatch) {
            lanes.extend(self.held_lanes().into_iter().filter(|(id, _)| *id == t).map(|(_, l)| l));
        }
        let mut seen = Vec::new();
        lanes.retain(|l| {
            let new = !seen.contains(l);
            seen.push(l.clone());
            new
        });
        lanes
    }

    /// The controls held now: a mixer or header drag, and every plug-in parameter touch.
    fn held_lanes(&self) -> Vec<(TrackId, Lane)> {
        let header = match &self.arrange.gesture {
            Some(crate::arrange::Gesture::Volume { track, .. }) => Some((*track, Lane::Volume)),
            _ => None,
        };
        let mut v: Vec<(TrackId, Lane)> = self.mixer.gesture.map(|g| Lane::of_target(g.target)).into_iter().chain(header).collect();
        v.extend(self.auto.touches.iter().map(|x| (x.track, x.lane.clone())));
        v
    }

    /// A recording pass was prepared (Record, a punch-in, or the pass a take-safe locate resumes):
    /// its tracks are taken (what it records, not the live R buttons), and from now until it ends
    /// automation writing on those whose take may be shifted is refused. The recording itself
    /// proceeds whatever they write (the maintainer's ruling 1 of 2026-12-14: refuse automation
    /// writing, not recording). A fresh pass says once, at its start, which of them were writing
    /// at the press (an open run, Write mode, a held control, a continuing latch) or last wrote
    /// inside the notice-only lookback before it (`[press - press_lead, press]`); a resumed pass
    /// keeps what its take was told. Refusal begins here, fresh or resumed: every run of such a
    /// track ends and its held controls are let go now ([`Self::break_shifted_runs`]), not at the
    /// write pass's next step, so a refusal that ends before that step (a shift latched at zero, a
    /// punch-out) leaves nothing to write across it.
    pub(crate) fn begin_shifted_pass(&mut self, resumed: bool) {
        self.auto.shift_pass = self.recording_tracks();
        if !resumed {
            self.announce_shifted_press();
        }
        for t in self.auto.shift_pass.clone() {
            if rule::refuses_writing(self.shifted_take(t)) {
                self.break_shifted_runs(t);
            }
        }
    }

    /// The fresh pass's notice at the press (see [`Self::begin_shifted_pass`]).
    fn announce_shifted_press(&mut self) {
        self.auto.shift_said.clear();
        let press = self.engine.transport.position;
        let mut told = Vec::new();
        for t in self.auto.shift_pass.clone() {
            let take = self.shifted_take(t);
            if !rule::refuses_writing(take) {
                continue;
            }
            let active = !self.writing_lanes(t).is_empty();
            // The latest write that ended at or before the press: a span ending later in the
            // timeline was written in an earlier lap or before a backward locate.
            let ended = self
                .auto
                .spans
                .iter()
                .filter(|((id, _), _)| *id == t)
                .flat_map(|(_, segs)| segs.iter().map(|(_, end)| *end))
                .filter(|end| *end <= press)
                .max();
            if rule::conflicts_with_capture(active, ended, press, take.press_lead) {
                told.push(t);
            }
        }
        if !told.is_empty() {
            self.shift_notice(&told);
        }
    }

    /// Says that automation writing is unavailable on `tracks` during this recording, and how to
    /// resolve it, on the status line (the same text shown again is not restarted), after a start of
    /// this recording that was not placed ([`Self::say_while_recording`]); the first time
    /// for a track in this pass it is also logged and said in the notice log, one event per track
    /// and pass ([`transit_engine::shifted_writing::UNAVAILABLE`]).
    pub(crate) fn shift_notice(&mut self, tracks: &[TrackId]) -> String {
        let s = self.engine.session_arc();
        let names: Vec<String> = tracks.iter().filter_map(|t| s.track(*t)).map(|t| t.name.clone()).collect();
        drop(s);
        let text = rule::writing_unavailable(&names);
        let fresh: Vec<TrackId> = tracks.iter().copied().filter(|t| !self.auto.shift_said.contains(t)).collect();
        if !fresh.is_empty() {
            self.engine.say_writing_unavailable(self.pass_id, &fresh);
            self.auto.shift_said.extend(fresh);
            log::info!("recording: {text}");
            #[cfg(test)]
            self.auto.shift_notices.push(text.clone());
        }
        self.say_while_recording(text.clone());
        text
    }

    /// Writing on `t` is refused now: a record operation is engaged, `t` records a take that may be
    /// shifted, and its mode writes (`mode`: the mode an operation would give it, else the
    /// track's).
    fn shift_blocks(&self, t: TrackId, mode: Option<AutomationMode>) -> bool {
        use AutomationMode as M;
        if !self.record_engaged() || !self.refused_take(t) {
            return false;
        }
        let mode = mode.or_else(|| self.engine.session().track(t).map(|x| x.mixer.automation_mode));
        matches!(mode, Some(M::Write | M::Touch | M::Latch | M::TouchLatch))
    }

    /// The write pass's backstop: automation writing on `t` is refused for the rest of the engaged
    /// pass (a track it records whose take may be shifted).
    pub(crate) fn shift_refuses(&self, t: TrackId) -> bool {
        self.record_engaged() && self.refused_take(t)
    }

    /// Writing `lane` on `t` is refused (see [`Self::shift_refuses`]): a run of it that was open
    /// ends cleanly where it last wrote, as a Touch release or Stop ends one (no closing point and
    /// no point after; everything written before stays): the pass forgets where it wrote, a latch
    /// of it is let go, and a control held on it (a mixer or header drag, a plug-in touch) is
    /// released. The track's mode is kept, so writing is possible again after the take. Said
    /// once per pass when it was not said at the start.
    pub(crate) fn end_shifted_run(&mut self, t: TrackId, lane: &Lane) {
        let key = (t, lane.id());
        super::stamps::forget_lane(self, &key);
        self.auto.last.remove(&key);
        self.auto.last_v.remove(&key);
        self.auto.skipped.remove(&key);
        self.auto.latched.retain(|k| *k != key);
        self.auto.touches.retain(|x| !(x.track == t && x.lane == *lane));
        if self.mixer.gesture.is_some_and(|g| Lane::of_target(g.target) == (t, lane.clone())) {
            self.mixer.gesture = None;
        }
        if *lane == Lane::Volume && matches!(&self.arrange.gesture, Some(crate::arrange::Gesture::Volume { track, .. }) if *track == t) {
            self.arrange.gesture = None;
        }
        if *lane == Lane::Volume {
            super::grab::end(self, t);
        }
        if !self.auto.shift_said.contains(&t) {
            self.shift_notice(&[t]);
        }
    }

    /// Refusal of writing on `t` begins (or goes on): every run of `t` ends where it last wrote, on
    /// every lane and in every mode, and when its mode writes every control held on it is let go (a
    /// mixer or header drag, a plug-in touch). Called where refusal begins, not by the write
    /// cadence: when the pass is prepared ([`Self::begin_shifted_pass`]) and at every host step of
    /// the write pass while the refusal lasts, before its cadence check (a shift that appears during
    /// the pass). The pass forgets where each run wrote, its still holds and its latches, so the
    /// next write on any lane starts a new run (no `from`) and never spans the refused interval. It
    /// issues no command and deletes nothing: these maps are the pass's memory, not the document,
    /// exactly what Stop or a locate clears; a still hold pending is dropped without its closing
    /// point, as at Stop. Said once per pass when a held control or a latch is let go and the track
    /// was not told yet.
    pub(crate) fn break_shifted_runs(&mut self, t: TrackId) {
        use AutomationMode as M;
        let latched = self.auto.latched.iter().any(|k| k.0 == t);
        // The stamped writer's memory of the track's runs too (main's write stamping): nothing of
        // them is pending or named, and a report still on its way writes nothing.
        super::stamps::forget_track(self, t);
        self.auto.last.retain(|k, _| k.0 != t);
        self.auto.last_v.retain(|k, _| k.0 != t);
        self.auto.skipped.retain(|k, _| k.0 != t);
        self.auto.latched.retain(|k| k.0 != t);
        let writes =
            self.engine.session().track(t).is_some_and(|x| matches!(x.mixer.automation_mode, M::Write | M::Touch | M::Latch | M::TouchLatch));
        if !writes {
            return;
        }
        let held = self.held_lanes().iter().any(|(id, _)| *id == t);
        if held {
            self.auto.touches.retain(|x| x.track != t);
            if self.mixer.gesture.is_some_and(|g| Lane::of_target(g.target).0 == t) {
                self.mixer.gesture = None;
            }
            if matches!(&self.arrange.gesture, Some(crate::arrange::Gesture::Volume { track, .. }) if *track == t) {
                self.arrange.gesture = None;
            }
            // A Volume drag in Touch or Latch is a grab (the grab rule): let go with the drag.
            super::grab::end(self, t);
        }
        if (held || latched) && !self.auto.shift_said.contains(&t) {
            self.shift_notice(&[t]);
        }
    }

    /// An operation that would begin writing automation on `t` is refused, before it changes a
    /// value, a gesture, a mode, the undo history or the document, while a record operation is
    /// engaged (pending or running) and `t` records a take that may be shifted, when `t`'s mode
    /// writes (`mode`: the mode the operation would give it, else the track's). The notice (the
    /// one text, the maintainer's ruling 3 of 2026-12-14) is on the status line; the recording
    /// keeps running. Returns whether it was refused.
    pub(crate) fn refuse_shifted_write(&mut self, t: TrackId, mode: Option<AutomationMode>) -> bool {
        if !self.shift_blocks(t, mode) {
            return false;
        }
        self.shift_notice(&[t]);
        true
    }

    /// A changed value from a hosted plug-in's own editor on `t` while writing there is refused
    /// (the maintainer's ruling 2 of 2026-12-14): the edit is taken into the session as Read mode
    /// takes it (the caller stores the value and the plug-in and the session agree; the lane, if
    /// any, goes on driving the parameter at the next automation read, `transit_mix` automation
    /// `apply` reading every mode but Off), with no touch, so no lane point, no run and no hold the
    /// mix is told of; the lane picker notes the parameter as touched, as in Read. The musician is
    /// told. Returns whether the edit is taken this way (the caller then skips its touch).
    pub(crate) fn hosted_edit_unwritten(&mut self, t: TrackId, slot: usize, param: &str) -> bool {
        let Some((t, lane)) = Lane::of_param(t, slot, param) else { return false };
        if !self.shift_blocks(t, None) {
            return false;
        }
        if let Some(plugin) = self.engine.session().track(t).and_then(|x| lane.device(x)).map(|i| i.plugin.clone()) {
            self.auto.picker.touched(&plugin, param);
        }
        self.shift_notice(&[t]);
        true
    }

    /// [`Self::refuse_shifted_write`] for a plug-in parameter (`slot` the insert, or the
    /// instrument's slot): a panel, an editor, a preset recall or a mapped controller.
    pub(crate) fn refuse_shifted_param(&mut self, t: TrackId, slot: usize, param: &str) -> bool {
        Lane::of_param(t, slot, param).is_some_and(|(t, _)| self.refuse_shifted_write(t, None))
    }
}

#[cfg(test)]
#[path = "shifted_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "shifted_entry_tests.rs"]
mod entry_tests;

#[cfg(test)]
#[path = "shifted_run_tests.rs"]
mod run_tests;
