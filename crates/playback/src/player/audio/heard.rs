//! The heard record on the audio thread (ADR 0072 rules 2.1, 2.2 and 2.12).
//!
//! Each block's compensation is keyed just before the mix renders it, by the output frame that
//! presents its first render sample (`block_output + read.ahead(step)`, with no block pending), and
//! entered with the mix's report into the interval (rule 2.3). Once per callback, in its last
//! `consumed` (the history then holds every frame the callback produced), the record is computed
//! from the frame presented at the callback's host time and written to a triple buffer: the writer
//! never waits, nothing is allocated, the walk-back visits at most `SEGMENTS` segments and the ring
//! at most 64 entries. Nothing reads a tempo map here; the record names its plan (rule 2.10).

use super::*;
use crate::heard::{
    Boundary, Compensation, CompensationRing, Decision, HeardPublication, HeardRecord, Interval, Lead, OrdinalRing, PlanRing, Shown, position_among,
    walk_back,
};
use crate::timeline_map::{SEGMENTS, Segment};

/// Segments the walk-back reads: the history's, with each kept lead replaced by its old segments.
const MERGED: usize = 2 * SEGMENTS;

/// The heard position's state of one stream generation (a new `Audio` starts a new one, rule 2.11).
pub(super) struct AudioHeard {
    ring: CompensationRing,
    /// The render ordinal by output frame, for the record's ordinal (rule 2.12, section 4.2).
    ordinals: OrdinalRing,
    interval: Interval,
    shown: Shown,
    plans: PlanRing,
    /// The merged segments of the callback's walk (scratch, made on Main with the rest).
    merged: [Option<Segment>; MERGED],
    record: HeardRecord,
    /// The newest valid stamp's claimed output delay in this stream generation (rule 2.4).
    delay_ns: Option<u64>,
    publish: Option<triple_buffer::Input<HeardPublication>>,
    /// Records computed: one per callback (tests count it).
    pub(super) computed: u64,
    /// The key of the newest block rendered in this stream generation (ADR 0073 definition 1.3:
    /// once it is at or after a latch's frame, the entry containing that frame is final).
    newest_key: Option<u64>,
    /// The key of the block rendered last (tests).
    #[cfg(test)]
    pub(super) last_key: u64,
    /// Every block rendered (tests): `(key, frames, ordinal, position, playing, epoch)` in a fixed
    /// ring of 256 indexed by `blocks_seen` (no allocation on the audio thread); `epoch` is the
    /// transport epoch the renderer set in `log_epoch` before the block.
    #[cfg(test)]
    pub(super) blocks_log: [(u64, usize, i64, i64, bool, u64); 256],
    #[cfg(test)]
    pub(super) blocks_seen: usize,
    #[cfg(test)]
    pub(super) log_epoch: u64,
}

impl AudioHeard {
    /// Main, when the stream's `Audio` is made: `max_block` is the mix's largest block (`N`),
    /// `plan` the plan in force at the generation's first frame.
    pub(super) fn new(max_block: usize, plan: u64) -> Self {
        let mut plans = PlanRing::default();
        plans.re_anchor(0, 0, plan, None);
        AudioHeard {
            ring: CompensationRing::default(),
            ordinals: OrdinalRing::default(),
            interval: Interval::new(transit_mix::EDGE_CROSSFADE, max_block),
            shown: Shown::default(),
            plans,
            merged: [None; MERGED],
            record: HeardRecord::NONE,
            delay_ns: None,
            publish: None,
            computed: 0,
            newest_key: None,
            #[cfg(test)]
            last_key: 0,
            #[cfg(test)]
            blocks_log: [(0, 0, 0, 0, false, 0); 256],
            #[cfg(test)]
            blocks_seen: 0,
            #[cfg(test)]
            log_epoch: 0,
        }
    }

    /// Main, before the callback starts: where the records go.
    pub(super) fn set_output(&mut self, input: triple_buffer::Input<HeardPublication>) {
        self.publish = Some(input);
    }

    /// The block keyed `key` was rendered (`frames` render samples) with the mix's report: its
    /// entry in the interval and the ring (rule 2.2). Delay compensation off makes it approximate
    /// (rule 2.16).
    pub(super) fn rendered(&mut self, key: u64, frames: usize, report: transit_mix::HeardBlock) {
        #[cfg(test)]
        {
            self.last_key = key;
            if let Some(slot) = self.blocks_log.get_mut(self.blocks_seen % 256) {
                *slot = (key, frames, report.ordinal, report.position, report.playing, self.log_epoch);
            }
            self.blocks_seen += 1;
        }
        let mut approximate = self.interval.report_gaps(frames, report.changed, report.gaps, report.s);
        // With delay compensation off no single heard position exists (rule 2.16): approximate,
        // with no bound in terms of `S` either.
        if !report.compensated {
            approximate.approximate = true;
            approximate.unknown = true;
        }
        self.ring.append(Compensation::new(key, report.latency as u64, approximate));
        self.ordinals.rendered(key, frames, report.ordinal, report.position, report.playing);
        self.newest_key = Some(key);
    }

    /// The heard delay at output frame `frame` (ADR 0073 definition 1.3): the ring's entry
    /// containing it, once a block keyed at or after it was rendered (before then the entry that
    /// will contain it may not exist yet); None until then. Bounded: at most 64 entries read.
    pub(super) fn heard_delay_at(&self, frame: u64) -> Option<crate::record::start::HeardDelay> {
        if self.newest_key? < frame {
            return None;
        }
        let (entry, before) = self.ring.entry_at(frame)?;
        Some(crate::record::start::HeardDelay::of(entry, before))
    }

    /// A Start or a running Locate was applied at output frame `frame` with `position` (rule 2.6).
    pub(super) fn boundary(&mut self, frame: u64, position: timeline_map::Position) {
        self.shown.boundary(Boundary { frame, position });
    }

    /// A tempo re-anchor applied at `s`, presenting the plan `plan` from `b`, with the old plan's
    /// segments for `[s, b)` when the lead was copied (rule 2.10).
    pub(super) fn re_anchor(&mut self, s: u64, b: u64, plan: u64, lead: Option<Lead>) {
        self.plans.re_anchor(s, b, plan, lead);
    }

    /// An adoption whose map equals the one played (rule 2.10).
    pub(super) fn raise(&mut self, plan: u64) {
        self.plans.raise(plan);
    }

    /// The record shown now (tests).
    #[cfg(test)]
    pub(super) fn record(&self) -> HeardRecord {
        self.record
    }

    /// The compensation entries kept (tests).
    #[cfg(test)]
    pub(super) fn entries(&self) -> &[Compensation] {
        self.ring.entries()
    }

    /// The compensation ring (tests).
    #[cfg(test)]
    pub(super) fn ring(&self) -> &CompensationRing {
        &self.ring
    }

    /// The plan a heard record at output frame `g` names, and whether it is approximate (tests).
    #[cfg(test)]
    pub(super) fn plan_at(&self, g: u64) -> Option<(u64, bool)> {
        self.plans.plan_at(g)
    }
}

impl Transport {
    /// After a latch and after each rendered block: the latched ticket's heard delay `D_L`, published
    /// with its start once the entry containing its latch frame is final (ADR 0073 definition 1.3,
    /// rule 3.12). At most one ring lookup; nothing once published.
    pub(super) fn publish_heard_delay(&mut self) {
        let Some((ticket, frame)) = self.heard_latch else { return };
        let Some(d) = self.heard.heard_delay_at(frame) else { return };
        self.heard_delay = Some((ticket.sequence(), Samples::try_from(d.latency).unwrap_or(0)));
        self.record_start.heard_delay(ticket, d);
        self.heard_latch = None;
    }

    /// Rule 2.1: once per callback, in its last `consumed`. `delay`: the output delay this
    /// callback's stamp claims (`None`: no valid stamp); `first`: the callback's first output frame.
    pub(super) fn publish_heard(&mut self, delay: Option<u64>, first: u64) {
        let device_rate = u128::from(self.device_rate);
        let key = self.clock_key;
        let h = &mut *self.heard;
        if delay.is_some() {
            h.delay_ns = delay;
        }
        h.computed = h.computed.wrapping_add(1);
        // Definition 2: the frame presented at the callback's host time, through the fitted map of
        // this stream generation; without one, rule 2.4 from the callback's first output frame (the
        // frame the mapped form counts back from), so the two agree when the map is acquired.
        let mapped = match (self.clock_map, self.clock_now) {
            (Some(map), Some(now)) => map.host_to_frame(key, now, now).ok(),
            _ => None,
        };
        let (f, mut approximate) = match mapped {
            Some(f) => (f, false),
            None => {
                let back = h.delay_ns.map_or(0, |ns| u64::try_from(u128::from(ns) * device_rate / 1_000_000_000).unwrap_or(u64::MAX));
                (first.saturating_sub(back), true)
            }
        };
        let (a, from_ring) = h.ring.lookup(f).unwrap_or((0, true));
        // The history with each re-anchor's lead read from the old timeline's copy (rule 2.10).
        let n = h.plans.merge(&self.history, &mut h.merged);
        let segments = h.merged.get(..n).unwrap_or(&[]).iter().flatten();
        let walk = walk_back(segments.clone(), f, a);
        approximate |= from_ring || walk.beyond;
        let g = walk.g.nearest();
        let (plan, lead) = h.plans.plan_at(g).unwrap_or((0, true));
        approximate |= lead;
        match h.shown.next(walk.g) {
            Decision::Show => match position_among(segments, g) {
                Ok(position) => {
                    h.record.position = position;
                    h.record.frame = g;
                    h.record.plan = plan;
                }
                Err(_) => approximate = true,
            },
            Decision::Keep => {}
            Decision::Hold(b) => {
                h.record.position = b.position;
                h.record.frame = b.frame;
                h.record.plan = h.plans.plan_at(b.frame).map_or(plan, |(p, _)| p);
            }
        }
        h.record.ordinal = h.ordinals.ordinal_at(h.record.frame, h.record.position.sample);
        h.record.playing = self.playing;
        h.record.approximate = approximate;
        h.record.generation = key.generation;
        h.record.output_delay_ns = h.delay_ns;
        if let Some(out) = &mut h.publish {
            out.write(HeardPublication { record: h.record, ring: h.ring });
        }
    }
}

#[cfg(test)]
#[path = "heard_tests.rs"]
mod heard_tests;

#[cfg(test)]
#[path = "heard_session_tests.rs"]
mod heard_session_tests;

#[cfg(test)]
#[path = "heard_ordinal_tests.rs"]
mod heard_ordinal_tests;
