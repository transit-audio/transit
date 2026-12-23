//! A tempo change during play keeps the beat (ADR 0066): when the callback adopts a plan whose
//! tempo map differs from the one it plays, it re-anchors the transport at that block boundary, so
//! the output frame presenting the first block rendered under the new plan presents the same
//! musical position (the same fractional tick) it would have presented under the old plan, and
//! positions advance under the new map from there.
//!
//! What moves (rules 1.2 to 1.4): `render_position` (its exact value: the rounded position plus
//! the remainder carried beside it), the play end and the timeline, under a newer transport
//! identity that keeps the loop iteration. The loop is never converted here: the plan carries the
//! loop the host wants (section 4), taken when its revision is newer than the loop held. Nothing is
//! discarded or reset (rule 1.6): the converter runs on, no plug-in, instrument or note is touched.
//! The change is published as one Tempo record (rule 1.7), or, when the boundary is the loop's
//! seam and the winning loop wraps there, as the Wrap record (section 4).
//!
//! While a take is engaged, a count-in is parked or a start waits for the clock, no plan with
//! another tempo map should reach the callback (the admission fence, section 5); one adopted anyway
//! is not re-anchored, so a take stays on its linear clock. While stopped, the parked position is
//! re-anchored by the same conversion (rule 1.9), and nothing is published.
//!
//! All of it runs inside the adoption (`plan_bridge::Audio::service_with`), where both plans are
//! held: two linear scans of the tempo events per conversion, no allocation, lock or wait.

use super::*;
use crate::plan_bridge::{Adopted, PlanLoop};
use transit_time::{SampleRate, TempoMap, to_samples};

/// Plans whose maps differ but agree through the playhead's segment move nothing (rule 1.5).
fn convert(old: &TempoMap, new: &TempoMap, sr: SampleRate, exact: f64) -> Option<f64> {
    let tick = old.samples_f_to_ticks_f(exact, sr);
    (!old.same_tempo_through(new, tick)).then(|| new.ticks_f_to_samples_f(tick, sr))
}

/// Defect-path telemetry (ADR 0066 section 5, step 3): plans with another tempo map adopted while
/// the fence should have held them back, left on their linear clock.
#[cfg(any(test, feature = "test-hooks"))]
pub(in crate::player) static FENCE_BREACHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Audio {
    /// The plan service at a block boundary (`ready`: no rendered block is pending), with the
    /// transport's re-anchor inside the adoption (ADR 0066).
    pub(super) fn service_plans(&mut self, plans: &mut plan_bridge::CallbackBudget, ready: bool) {
        // Output frames from the next consumed one to the frame presenting the first block rendered
        // after this boundary: the converter's lead at a converted rate (rule 1.4, as a start's).
        let ahead = self.read.ahead(u64::from(self.sample_rate) * u64::from(self.transport.speed));
        let transport = &mut self.transport;
        let mut continued = None;
        self.plans.service_with(plans, ready, &mut |adopted| continued = transport.adopted(adopted, ahead));
        // The external MIDI path continues there too: a re-anchor is not a jump (ADR 0066 section 3).
        if let (Some(at), Some(external)) = (continued, &mut self.external) {
            external.continue_at(at);
        }
    }
}

impl Transport {
    /// A plan was adopted (inside the adoption, before anything renders under it). Returns the
    /// position the transport continues from when the adoption re-anchored it while playing.
    fn adopted(&mut self, a: Adopted<'_>, ahead: u64) -> Option<Samples> {
        let (old, new) = (&a.old.tempo, &a.new.tempo);
        let sr = a.new.sample_rate;
        if old.tempos() != new.tempos() {
            // The position published from the next consumed frame on is a sample of this map.
            self.map_fp = new.fingerprint();
        }
        let differs = old.tempos() != new.tempos() && a.old.sample_rate == sr;
        let fenced = self.recording || self.count_in.is_some() || self.waiting.is_some();
        let plan = a.looped.filter(|l| l.revision > self.loop_revision);
        let result = if differs && fenced {
            // The defect path: the fence should have kept this plan back. Positions stay in samples,
            // so a take stays on its linear clock (section 5, step 3).
            #[cfg(any(test, feature = "test-hooks"))]
            FENCE_BREACHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // Not in this crate's own unit tests: one of them brings the defect about.
            #[cfg(not(test))]
            debug_assert!(false, "a plan with another tempo map was adopted while a take, count-in or waiting start holds the transport");
            // The heard record names the plan from here; this path is not exact (ADR 0072 rule 2.10).
            let s = self.timeline.next_output();
            self.heard.re_anchor(s, s, a.mix.active().generation.get(), None);
            self.adopt_loop(plan, a.mix).map(|()| None)
        } else if differs && self.playing {
            let was = self.render_position;
            self.re_anchor(old, new, sr, plan, a.mix, ahead).inspect(|&continued| {
                // The next block continues the clips at `at` (ADR 0066 sections 2, 3 and 7): nothing
                // they sound is released there; a track whose MIDI events change side takes cursors;
                // a samples-timebase track's offset grows by the playhead's move; each unfollowing
                // audio clip sounding on a ticks-timebase track is continued.
                if let Some(at) = continued {
                    a.mix.re_anchor(a.old, was, at);
                }
            })
        } else if differs {
            let s = self.timeline.next_output();
            self.heard.re_anchor(s, s, a.mix.active().generation.get(), None);
            self.re_anchor_parked(old, new, sr, a.mix).and_then(|()| self.adopt_loop(plan, a.mix)).map(|()| None)
        } else {
            // An equal map: the heard record names the adopted plan in place (ADR 0072 rule 2.10).
            self.heard.raise(a.mix.active().generation.get());
            self.adopt_loop(plan, a.mix).map(|()| None)
        };
        match result {
            Ok(continued) => continued,
            Err(error) => {
                self.timeline_fault = Some(error);
                if let Some(publisher) = &mut self.applied {
                    publisher.lost();
                }
                None
            }
        }
    }

    /// An adoption that does not re-anchor: a newer loop on the plan is applied as a SetLoop with
    /// that loop and revision would be (section 4), while playing. Stopped, only its revision is
    /// kept: the next start brings its own loop.
    fn adopt_loop(&mut self, plan: Option<PlanLoop>, mix: &mut transit_mix::MixEngine) -> Result<(), timeline_map::MapError> {
        let Some(plan) = plan else { return Ok(()) };
        self.loop_revision = plan.revision;
        if !self.playing || plan.looped == self.looped {
            return Ok(());
        }
        self.name_plan(mix);
        let epoch = self.retarget_loop(plan.looped)?;
        mix.set_transport_epoch(transit_mix::TransportEpoch(epoch));
        Ok(())
    }

    /// The records published at an adoption name the adopted plan.
    fn name_plan(&mut self, mix: &transit_mix::MixEngine) {
        let (plan, compensation) = (mix.active().generation, mix.latency as u64);
        if let Some(publisher) = &mut self.applied {
            publisher.set_basis(plan, compensation);
        }
    }

    /// Rule 1.9: the parked position keeps its beat (nothing is published).
    fn re_anchor_parked(
        &mut self,
        old: &TempoMap,
        new: &TempoMap,
        sr: SampleRate,
        mix: &mut transit_mix::MixEngine,
    ) -> Result<(), timeline_map::MapError> {
        let exact = self.render_position as f64 + self.remainder;
        let Some(moved) = convert(old, new, sr, exact) else { return Ok(()) };
        let at = to_samples(moved);
        let epoch = self.epoch.checked_add(1).ok_or(timeline_map::MapError::Arithmetic)?;
        self.timeline.re_anchor(epoch, at, self.looped.map(|r| (r.start, r.end)), false)?;
        self.epoch = epoch;
        self.render_position = at;
        self.remainder = moved - at as f64;
        self.end = self.end.and_then(|e| convert(old, new, sr, e as f64).map_or(Some(e), |e| Some(to_samples(e))));
        mix.set_transport_epoch(transit_mix::TransportEpoch(epoch));
        Ok(())
    }

    /// Rules 1.1 to 1.8 and the loop of section 4, while playing. Returns the position the next
    /// block continues from, or `None` when the boundary wraps (a wrap is a jump).
    fn re_anchor(
        &mut self,
        old: &TempoMap,
        new: &TempoMap,
        sr: SampleRate,
        plan: Option<PlanLoop>,
        mix: &mut transit_mix::MixEngine,
        ahead: u64,
    ) -> Result<Option<Samples>, timeline_map::MapError> {
        let exact = self.render_position as f64 + self.remainder;
        let (mut at, mut remainder) = match convert(old, new, sr, exact) {
            Some(moved) => (to_samples(moved), moved - to_samples(moved) as f64),
            // An edit after the playhead moves nothing (rule 1.5): exact by construction.
            None => (self.render_position, self.remainder),
        };
        let end = self.end.map(|e| convert(old, new, sr, e as f64).map_or(e, to_samples));
        // The winning loop (section 4): the plan's when its revision is newer, else the one held.
        let (looped, revision, plan_won) = match plan {
            Some(p) => (p.looped, p.revision, true),
            None => (self.looped, self.loop_revision, false),
        };
        let held = self.looped;
        let at_seam = self.loop_engaged && held.is_some_and(|l| self.render_position >= l.end);
        let was_engaged = self.loop_engaged && held.is_some_and(|l| self.render_position < l.end);
        // The seam (section 4): the wrap happens here, under the new plan, when the held loop
        // wins, or when the plan's loop wins and the converted playhead is within a sample of its
        // end (the same loop retimed).
        let wrap = match (at_seam, plan_won, looped) {
            (true, false, Some(l)) => Some(l.start),
            (true, true, Some(l)) if (at - l.end).abs() <= 1 => Some(l.start),
            _ => None,
        };
        let engaged = match (wrap, looped) {
            (Some(_), _) => true,
            (None, Some(l)) => {
                if was_engaged && at > l.end && at <= l.end + 1 {
                    // Rounding put a playhead that was before the loop end just past it: it is set
                    // to the loop end, pre-wrap, and wraps on the next block.
                    at = l.end;
                    remainder = 0.0;
                }
                (plan_won || was_engaged) && (at < l.end || (at == l.end && was_engaged))
            }
            (None, None) => false,
        };
        let target = wrap.unwrap_or(at);
        let epoch = self.epoch.checked_add(1).ok_or(timeline_map::MapError::Arithmetic)?;
        // Where the re-anchor is applied (`s`, ADR 0072 rule 2.10), and the timeline as it was: the
        // frames of a lead present the old plan's audio, read from its copy advanced through them.
        let applied_at = self.timeline.next_output();
        let before = self.timeline;
        self.timeline.re_anchor(epoch, target, looped.map(|r| (r.start, r.end)), engaged)?;
        // At a converted rate the timeline leads in to the frame presenting the first block
        // rendered under the new plan, the shown position held there meanwhile (rule 1.4, as a
        // start's, #725). A lead the timeline cannot represent (a target within it of the earliest
        // representable position) restarts the converter instead, as a start's does, so the first
        // block rendered under the new plan is presented on the next frame, where the record names
        // the change; running on, it would be presented the lead later than the record says.
        self.hold = None;
        let mut lead = None;
        let mut restarted = false;
        if ahead > 0 {
            match self.timeline.lead_in(ahead) {
                Ok(()) => {
                    self.hold = self.timeline.next_output().checked_add(ahead).map(|until| Hold { until, sample: target });
                    lead = crate::heard::lead_of(before, ahead);
                }
                Err(_) => {
                    self.discard_pending = true;
                    restarted = true;
                }
            }
        }
        self.epoch = epoch;
        self.render_position = target;
        self.end = end;
        self.looped = looped;
        self.loop_revision = self.loop_revision.max(revision);
        self.loop_engaged = engaged;
        self.remainder = if wrap.is_some() { 0.0 } else { remainder };
        mix.set_transport_epoch(transit_mix::TransportEpoch(epoch));
        self.name_plan(mix);
        let frame = self.hold.map_or(self.timeline.next_output(), |hold| hold.until);
        // The heard record names the new plan from `B` = `frame`; the frames `[s, B)` present the old
        // plan's audio (ADR 0072 rule 2.10). A lead the timeline could not represent restarts the
        // converter (above), so the new plan's audio is presented from `s` itself: `B` = `frame`
        // there too, never `s + ahead`; otherwise `B` is at least `s + ahead`.
        let b = if restarted { frame } else { frame.max(applied_at.saturating_add(ahead)) };
        self.heard.re_anchor(applied_at, b, mix.active().generation.get(), lead);
        let kind = if wrap.is_some() { applied::AppliedKind::Wrap } else { applied::AppliedKind::Tempo };
        self.publish(kind, None, Some(target), frame);
        Ok(wrap.is_none().then_some(target))
    }
}

#[cfg(test)]
#[path = "tempo_tests.rs"]
mod tempo_tests;

#[cfg(test)]
#[path = "tempo_note_tests.rs"]
mod tempo_note_tests;

#[cfg(test)]
#[path = "tempo_latch_tests.rs"]
mod tempo_latch_tests;

#[cfg(test)]
#[path = "tempo_audio_tests.rs"]
mod tempo_audio_tests;

#[cfg(test)]
#[path = "tempo_loop_tests.rs"]
mod tempo_loop_tests;
