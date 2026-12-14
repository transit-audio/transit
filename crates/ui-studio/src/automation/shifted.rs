//! No automation writing beside a take that may be shifted (ADR 0073 Part 4 as amended for v0.8.0,
//! the maintainer's ruling of 2026-12-14, concession 1; the rule is
//! [`transit_engine::shifted_writing`]; issue #829 tracks writing there for real).
//!
//! [`StudioApp::shifted_take`] is the one seam: what a recording track's take would be placed with.
//! Activation (ADR 0073 S6) supplies it; before S6 every take is placed with no shift, so it answers
//! [`ShiftOutlook::KnownZero`] and nothing is refused in practice. Tests set a double.

use super::*;
use transit_engine::shifted_writing::{self as rule, ShiftOutlook, ShiftedTake};

impl StudioApp {
    /// THE seam (S6 supplies it): the shift outlook and the retained press lead of the take `t`
    /// would record. Before activation every take is placed with no shift and no press lead.
    pub(crate) fn shifted_take(&self, t: TrackId) -> ShiftedTake {
        #[cfg(test)]
        if let Some(x) = self.auto.shift_double.get(&t) {
            return *x;
        }
        let _ = t;
        ShiftedTake { outlook: ShiftOutlook::KnownZero, press_lead: 0 }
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

    /// The lane's header name and the track's name, for a notice.
    fn names(&mut self, t: TrackId, lane: &Lane) -> (String, String) {
        let s = self.engine.session_arc();
        let Some(track) = s.track(t) else { return (lane.id(), String::new()) };
        (lane.label(self, &s, track), track.name.clone())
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

    /// Record (a punch-in while playing included) is refused, before anything changes, when a
    /// track the pass records, whose take may be shifted, writes automation now or wrote it inside
    /// the capture interval its take can retain before the press (its press lead). The text, on the
    /// status line too; `None` when admitted. The existing write and playback go on.
    pub(crate) fn shifted_record_refusal(&mut self) -> Option<String> {
        let press = self.engine.transport.position;
        for t in self.recording_tracks() {
            let take = self.shifted_take(t);
            if !rule::refuses_writing(take) {
                continue;
            }
            let active = self.writing_lanes(t);
            let ended = self
                .auto
                .spans
                .iter()
                .filter(|((id, _), _)| *id == t)
                .flat_map(|((_, l), segs)| segs.iter().map(move |(_, end)| (l.clone(), *end)))
                .max_by_key(|(_, end)| *end);
            if !rule::conflicts_with_capture(!active.is_empty(), ended.as_ref().map(|(_, end)| *end), press, take.press_lead) {
                continue;
            }
            let lane = active.first().cloned().or_else(|| ended.and_then(|(l, _)| Lane::parse(&l))).unwrap_or(Lane::Volume);
            let (lane, track) = self.names(t, &lane);
            let text = rule::record_refusal(take, &lane, &track)?;
            log::warn!("recording: {text}");
            self.status.set(&text);
            return Some(text);
        }
        None
    }
}

#[cfg(test)]
#[path = "shifted_tests.rs"]
mod tests;
