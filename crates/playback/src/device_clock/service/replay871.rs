//! Test builds: one device stream's clock lane for the #871 placement replay witnesses
//! (`player/audio/replay871.rs`). The stream's own observation lane, the clock worker's own
//! [`Pump`] stepped explicitly at a stated host time (pin, drain of at most `OBSERVATIONS`, settle,
//! placement service, publication) and the audio thread's own snapshot reader read at a stated
//! host time. No thread, no wall clock: every time is the replay's.
//!
//! A shadow [`ClockFitter`] is fed every drained observation in drain order, so each update's own
//! outcome (which the worker discards) is recorded; after every step the worker's fitter and the
//! shadow are checked to hold the same map and counts, so the shadow can never report a fit the
//! worker did not make.
use super::{Pump, SnapshotReader, prepare};
use crate::device_clock::{
    ClockFitter, ClockKey, ClockMap, ClockReader, ClockReport, Direction, HostOrigin, OBSERVATIONS, Observation, Observations, Observer, Quality,
    Reader, SharedCounts, Stamp, Unavailable,
};
use crate::record::start::mapping;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// What happened to one offered callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offered {
    /// Published into the lane.
    Published,
    /// The lane was full: the ordinal advanced, `dropped` counted (publication overflow).
    Dropped,
    /// A zero-frame callback: nothing published, the ordinal unchanged.
    Zero,
}

pub(crate) struct Lane {
    pub(crate) key: ClockKey,
    observer: Observer,
    pump: Pump,
    audio: SnapshotReader,
    _ui: SnapshotReader,
    placements: rtrb::Producer<mapping::Mapping>,
    /// Published observations not drained yet, with the replay sequence that offered each.
    published: VecDeque<(u64, Observation)>,
    shadow: ClockFitter,
    /// Revisions whose full map was already printed.
    printed: u64,
}

/// A float as its IEEE-754 bits, fixed width.
pub(crate) fn bits(value: f64) -> String {
    format!("{:016x}", value.to_bits())
}

pub(crate) fn quality(q: Quality) -> &'static str {
    match q {
        Quality::Invalid => "Invalid",
        Quality::Arrival => "Arrival",
        Quality::BackendEstimate => "BackendEstimate",
        Quality::Measured => "Measured",
    }
}

pub(crate) fn direction(d: Direction) -> &'static str {
    match d {
        Direction::Input => "input",
        Direction::Output => "output",
    }
}

pub(crate) fn key_text(key: ClockKey) -> String {
    format!("{}/{}/{}", key.generation, key.domain, direction(key.direction))
}

/// Every published value of a map, floats as bits.
pub(crate) fn map_text(map: &ClockMap) -> String {
    format!(
        "key={} rev={} quality={} unc={} residual={} npf={} offset={} frame_origin={} host_origin={} first_frame={} last_frame={} observed_at={} valid_until={} fs_per_frame={}",
        key_text(map.key),
        map.revision,
        quality(map.quality),
        map.offset_uncertainty_ns.map_or("none".to_string(), |u| u.to_string()),
        bits(map.residual_ns),
        bits(map.ns_per_frame),
        bits(map.offset),
        map.frame_origin,
        map.host_origin,
        map.first_frame,
        map.last_frame,
        map.observed_at,
        map.valid_until,
        map.femtoseconds_per_frame()
    )
}

/// A conversion's result: the integer, or the error kind.
pub(crate) fn conversion(result: Result<u64, Unavailable>) -> String {
    match result {
        Ok(value) => value.to_string(),
        Err(error) => format!("error={error:?}"),
    }
}

fn counts_text(report: &ClockReport) -> String {
    let (f, p) = (report.fitting, report.publication);
    format!(
        "invalid={} stale_generation={} reordered={} discontinuities={} rejected_fits={} dropped={} zero_frames={} exhausted={}",
        f.invalid, f.stale_generation, f.reordered, f.discontinuities, f.rejected_fits, p.dropped, p.zero_frames, p.exhausted
    )
}

impl Lane {
    /// The stream `key` at `rate`, its lane `capacity` observations deep (production:
    /// [`OBSERVATIONS`]), its first callback's first frame `base`.
    pub(crate) fn open(key: ClockKey, rate: u32, capacity: usize) -> Self {
        let (send, receive) = rtrb::RingBuffer::new(capacity);
        let counts = Arc::new(SharedCounts::default());
        let observer = Observer { key, rate, next_frame: 0, faulted: false, send, counts: Arc::clone(&counts) };
        let observations = Observations { receive, counts };
        // The origin is never read: every host time the worker and the readers see is passed in.
        let reader = ClockReader { inner: Box::new(Reader { observations, fitter: ClockFitter::new(key), origin: HostOrigin::default() }) };
        let (pump, ui, audio, placements) = prepare(reader);
        Self { key, observer, pump, audio, _ui: ui, placements, published: VecDeque::new(), shadow: ClockFitter::new(key), printed: 0 }
    }

    /// The stream's next device frame (the ordinal its next callback starts at).
    pub(crate) fn next_frame(&self) -> u64 {
        self.observer.next_frame
    }

    /// One callback through the stream's own `Observer::record`.
    pub(crate) fn offer(&mut self, seq: u64, frames: u32, stamp: Stamp) -> Offered {
        let first_frame = self.observer.next_frame;
        if frames == 0 {
            assert!(!self.observer.record(0, stamp));
            return Offered::Zero;
        }
        if self.observer.record(frames as usize, stamp) {
            let nominal_rate = self.observer.rate;
            self.published.push_back((seq, Observation { key: self.key, first_frame, frames, nominal_rate, stamp }));
            Offered::Published
        } else {
            Offered::Dropped
        }
    }

    /// A callback whose observation never reached the lane (lost before publication): the ordinal
    /// advances and the loss is counted, as a full lane counts it.
    pub(crate) fn lose(&mut self, frames: u32) {
        self.observer.next_frame += u64::from(frames);
        self.observer.counts.dropped.fetch_add(1, Ordering::Relaxed);
    }

    /// Queue a recording placement for this lane's worker (`ClockService::prepare_recording`).
    pub(crate) fn arm(&mut self, placement: mapping::Mapping) {
        assert!(self.placements.push(placement).is_ok(), "the placement queue has room");
    }

    /// The worker's finished flag, for a placement reader's lifetime.
    pub(crate) fn finished(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.pump.state.finished)
    }

    /// One worker step at host time `now` (None: no host time). Lines: the step (observations
    /// drained, the pin taken before the drain), each drained observation's update outcome and the
    /// surviving map, any newly published map in full, and the counts.
    pub(crate) fn step(&mut self, seq: u64, name: &str, now: Option<u64>) -> Vec<String> {
        let drained = self.published.len().min(OBSERVATIONS);
        assert!(self.pump.step(|| now), "the worker runs");
        let pin = self.pump.history.as_deref().and_then(|h| h.store().pin_floor());
        let mut lines = vec![format!("{seq} step {name} now={} drained={drained} pin={}", opt(now), opt(pin))];
        for _ in 0..drained {
            let Some((offered, observation)) = self.published.pop_front() else { break };
            let outcome = match self.shadow.observe(observation) {
                Ok(map) => format!("ok rev={}", map.revision),
                Err(error) => format!("error={error:?}"),
            };
            let surviving = self.shadow.map().map_or("none".to_string(), |m| format!("rev={}", m.revision));
            lines.push(format!("{seq} fit {name} obs={offered} outcome={outcome} map={surviving}"));
            if let Some(map) = self.shadow.map().filter(|m| m.revision > self.printed) {
                self.printed = map.revision;
                lines.push(format!("{seq} map {name} {}", map_text(&map)));
            }
        }
        // The worker's fitter is the shadow: same map, same counts.
        let fitter = &self.pump.reader.inner.fitter;
        assert_eq!(fitter.counts(), self.shadow.counts(), "seq {seq}: the worker's fit counts");
        assert_eq!(fitter.map().map(|m| map_text(&m)), self.shadow.map().map(|m| map_text(&m)), "seq {seq}: the worker's map");
        lines
    }

    /// What the audio thread's snapshot reader returns at host time `now`, and the line saying so.
    pub(crate) fn read(&mut self, seq: u64, name: &str, now: Option<u64>) -> (ClockReport, String) {
        let report = self.audio.poll_with(|| now);
        let map = report.map.map_or("none".to_string(), |m| format!("{}#{}", m.key.generation, m.revision));
        let line = format!("{seq} read {name} now={} map={map} settled={} {}", opt(now), report.settled, counts_text(&report));
        (report, line)
    }

    /// The device closes: the worker's next step ends its loop and the pump drops.
    pub(crate) fn close(self) {
        let Lane { pump, .. } = self;
        pump.state.stop.store(true, Ordering::Release);
        drop(pump);
    }
}

/// A value or "none".
pub(crate) fn opt(value: Option<u64>) -> String {
    value.map_or("none".to_string(), |v| v.to_string())
}

/// The compatibility profile as the device clock module's own constants give it, in the trace
/// header's words. The two gates and the drain bound are literals in the code, read from its text.
pub(crate) fn profile_from_code() -> String {
    use crate::device_clock::{
        FIT_POINTS, FIT_SPACING_NS, HORIZON_NS, MAX_ESTIMATE_BACKSTEP_NS, MAX_RESIDUAL_NS, MIN_FIT_SPAN_NS, STEP_RECOVERY_POINTS,
    };
    let code = include_str!("../../device_clock.rs");
    let gates = "!(0.995..=1.005).contains(&(ns_per_frame / nominal_period)) || !(0.995..=1.005).contains(&host_line.slope)";
    assert_eq!(code.matches(gates).count(), 2, "the rate and host-slope gates, in the fit and in the step check");
    assert!(code.contains("for _ in 0..OBSERVATIONS {"), "a drain takes at most OBSERVATIONS");
    assert!(MAX_RESIDUAL_NS.fract() == 0.0, "a whole number of nanoseconds");
    format!(
        "horizon_ns={HORIZON_NS} fit_points={FIT_POINTS} fit_spacing_ns={FIT_SPACING_NS} min_fit_span_ns={MIN_FIT_SPAN_NS} step_recovery_points={STEP_RECOVERY_POINTS} rate_gate=0.995..1.005 host_slope_gate=0.995..1.005 max_residual_ns={} max_estimate_backstep_ns={MAX_ESTIMATE_BACKSTEP_NS} lane={OBSERVATIONS} drain={OBSERVATIONS}",
        MAX_RESIDUAL_NS as u64
    )
}
