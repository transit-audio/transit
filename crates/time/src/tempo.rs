//! Tempo and meter maps: the conversion between musical time (ticks) and samples.

use crate::meter_repair::{MeterRepair, MeterRepairs};
use crate::{SampleRate, Samples, TimeError, to_samples};

/// Ticks per quarter note (Pro Tools' resolution).
pub const TICKS_PER_QUARTER: i64 = 960;

/// A tempo change at a tick position. `bpm` is quarter notes per minute.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TempoEvent {
    pub tick: i64,
    pub bpm: f64,
}

/// A meter (time signature) change at a tick position, which must fall on a bar line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MeterEvent {
    pub tick: i64,
    pub numerator: u32,
    pub denominator: u32,
}

impl MeterEvent {
    pub fn ticks_per_beat(&self) -> i64 {
        let d = i64::from(self.denominator.max(1));
        (TICKS_PER_QUARTER * 4 / d).max(1)
    }
    pub fn ticks_per_bar(&self) -> i64 {
        self.ticks_per_beat().saturating_mul(i64::from(self.numerator.max(1)))
    }
}

/// A musical position: 1-based bar and beat plus ticks within the beat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BarBeat {
    pub bar: i64,
    pub beat: i64,
    pub tick: i64,
}

/// Tempo and meter changes for a session. Always has at least one of each, at tick 0.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TempoMap {
    tempos: Vec<TempoEvent>,
    meters: Vec<MeterEvent>,
}

impl Default for TempoMap {
    fn default() -> Self {
        TempoMap { tempos: vec![TempoEvent { tick: 0, bpm: 120.0 }], meters: vec![MeterEvent { tick: 0, numerator: 4, denominator: 4 }] }
    }
}

fn valid_bpm(bpm: f64) -> Result<f64, TimeError> {
    if bpm.is_finite() && (5.0..=1000.0).contains(&bpm) { Ok(bpm) } else { Err(TimeError::Tempo(bpm)) }
}

fn valid_meter(numerator: u32, denominator: u32) -> bool {
    (1..=64).contains(&numerator) && [1, 2, 4, 8, 16, 32, 64].contains(&denominator)
}

/// How many bars of `per_bar` ticks it takes to cover `ticks`, a part of a bar counted whole. Holds
/// up to the last tick, which a file can name.
fn bars_covering(ticks: i64, per_bar: i64) -> i64 {
    ticks / per_bar + i64::from(ticks % per_bar != 0)
}

impl TempoMap {
    pub fn new(bpm: f64, numerator: u32, denominator: u32) -> Result<Self, TimeError> {
        let mut m = TempoMap::default();
        m.set_tempo(0, bpm)?;
        m.set_meter(0, numerator, denominator)?;
        Ok(m)
    }

    pub fn tempos(&self) -> &[TempoEvent] {
        &self.tempos
    }

    /// A 64-bit fingerprint of the tempo events (FNV-1a over each event's tick and BPM bits),
    /// never 0: two maps with the same tempos have the same one. Lets a reader name which map a
    /// sample position was read under without sharing the map (ADR 0066, the automation stamp).
    /// Allocation-free; one pass over the tempo events.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for e in &self.tempos {
            for word in [e.tick as u64, e.bpm.to_bits()] {
                for byte in word.to_le_bytes() {
                    h ^= u64::from(byte);
                    h = h.wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
        h.max(1)
    }
    pub fn meters(&self) -> &[MeterEvent] {
        &self.meters
    }

    /// Length of the next render sub-block at `first`, at most `frames`.
    /// Tempo and meter changes take effect on the first integer frame at or after their
    /// exact position. Only boundaries strictly after `first` and before the exclusive end
    /// split: a change on the last included frame leaves a one-frame sub-block. Changes
    /// sharing a frame coalesce; each nonempty sub-block advances at least one frame, so
    /// a host block needs at most `frames` sub-blocks. No allocation or mutable cursor.
    pub fn render_span(&self, first: Samples, frames: usize, sr: SampleRate) -> usize {
        let end = first.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        let frame = |tick| self.tick_to_samples_f(tick, sr).ceil() as Samples;
        let ti = self.tempos.partition_point(|e| frame(e.tick) <= first).max(1);
        let mi = self.meters.partition_point(|e| frame(e.tick) <= first).max(1);
        let next =
            self.tempos.get(ti).map(|e| frame(e.tick)).into_iter().chain(self.meters.get(mi).map(|e| frame(e.tick))).min().filter(|next| *next < end);
        next.map_or(frames, |next| usize::try_from(next.saturating_sub(first)).unwrap_or(frames).min(frames))
    }

    /// Fractional ticks for a render transport, honoring the same frame grid as `render_span`.
    /// The inverse conversion can round a boundary just below its event tick (for example
    /// bar 18 at 90 BPM). Clamp to changes already due on this frame so flooring the result
    /// cannot select the previous tempo, meter or bar for a whole sub-block.
    pub fn render_ticks(&self, frame: Samples, sr: SampleRate) -> f64 {
        let ticks = self.samples_to_ticks_f(frame, sr);
        let due = |tick| (self.tick_to_samples_f(tick, sr).ceil() as Samples) <= frame;
        let ti = self.tempos.partition_point(|e| due(e.tick));
        let mi = self.meters.partition_point(|e| due(e.tick));
        let tempo = ti.checked_sub(1).and_then(|i| self.tempos.get(i)).map(|e| e.tick);
        let meter = mi.checked_sub(1).and_then(|i| self.meters.get(i)).map(|e| e.tick);
        tempo.into_iter().chain(meter).fold(ticks, |ticks, at| ticks.max(at as f64))
    }

    /// Repair a map read from a file: only valid tempos and meters, in tick order, with one of each
    /// at tick 0. Returns a note for each meter change that moved to a bar line or was dropped.
    pub fn sanitize(&mut self) -> Vec<String> {
        self.sanitize_as_read().map(|r| r.repairs.iter().map(ToString::to_string).collect()).unwrap_or_default()
    }

    /// [`TempoMap::sanitize`], returning each correction as data and the map as the file had it
    /// (`None`: no meter change was corrected), for a caller that tells the musician in bars and
    /// compares the session with its file.
    #[must_use]
    pub fn sanitize_as_read(&mut self) -> Option<MeterRepairs> {
        self.tempos.retain(|e| e.tick >= 0 && valid_bpm(e.bpm).is_ok());
        self.tempos.sort_by_key(|e| e.tick);
        self.tempos.dedup_by_key(|e| e.tick);
        if self.tempos.first().is_none_or(|e| e.tick > 0) {
            let bpm = self.tempos.first().map_or(120.0, |e| e.bpm);
            self.tempos.insert(0, TempoEvent { tick: 0, bpm });
        }
        self.meters.retain(|m| m.tick >= 0 && valid_meter(m.numerator, m.denominator));
        self.meters.sort_by_key(|m| m.tick);
        // One change written twice says nothing more; another at the same tick is a collision, noted below.
        self.meters.dedup();
        if self.meters.first().is_none_or(|m| m.tick > 0) {
            let (numerator, denominator) = self.meters.first().map_or((4, 4), |m| (m.numerator, m.denominator));
            self.meters.insert(0, MeterEvent { tick: 0, numerator, denominator });
        }
        // A meter change off a bar line moves to the bar line at or before it, as `set_meter` does.
        // A change that lands on an earlier change's bar is dropped (the earlier one stays). Both are noted.
        let mut repairs = Vec::new();
        let as_read = self.meters.clone();
        let mut probe = TempoMap { tempos: Vec::new(), meters: Vec::new() };
        for m in std::mem::take(&mut self.meters) {
            if probe.meters.is_empty() {
                probe.meters.push(m);
                continue;
            }
            let from = probe.bar_beat_at_tick(m.tick);
            let tick = probe.bar_start_tick(from.bar);
            if let Some(&stays) = probe.meters.last().filter(|last| last.tick >= tick) {
                repairs.push(MeterRepair::Conflict { stays, not_applied: m, from });
                continue;
            }
            if tick != m.tick {
                repairs.push(MeterRepair::Moved { meter: m, from, to: tick });
            }
            probe.meters.push(MeterEvent { tick, ..m });
        }
        self.meters = probe.meters;
        (!repairs.is_empty()).then(|| MeterRepairs { as_read: TempoMap { tempos: self.tempos.clone(), meters: as_read }, repairs })
    }

    /// Insert or replace the tempo at `tick`.
    pub fn set_tempo(&mut self, tick: i64, bpm: f64) -> Result<(), TimeError> {
        let bpm = valid_bpm(bpm)?;
        let tick = tick.max(0);
        match self.tempos.binary_search_by(|e| e.tick.cmp(&tick)) {
            Ok(i) => {
                if let Some(e) = self.tempos.get_mut(i) {
                    e.bpm = bpm;
                }
            }
            Err(i) => self.tempos.insert(i, TempoEvent { tick, bpm }),
        }
        Ok(())
    }

    /// Remove a tempo event (the one at tick 0 is kept).
    pub fn remove_tempo(&mut self, tick: i64) -> bool {
        if tick == 0 {
            return false;
        }
        let before = self.tempos.len();
        self.tempos.retain(|e| e.tick != tick);
        before != self.tempos.len()
    }

    /// Insert or replace the meter at `tick` (snapped to the bar line at or before it).
    /// Later meter changes keep their bar numbers, so they stay on bar lines.
    pub fn set_meter(&mut self, tick: i64, numerator: u32, denominator: u32) -> Result<(), TimeError> {
        if !valid_meter(numerator, denominator) {
            return Err(TimeError::Meter(numerator, denominator));
        }
        let tick = if tick <= 0 { 0 } else { self.bar_start_tick(self.bar_beat_at_tick(tick).bar) };
        let later = self.take_meters_after(tick);
        self.put_meter(MeterEvent { tick, numerator, denominator });
        self.restore_meters_at_bars(later);
        Ok(())
    }

    /// Remove a meter event (the one at tick 0 is kept). Later meter changes keep their bar numbers.
    pub fn remove_meter(&mut self, tick: i64) -> bool {
        if tick == 0 || !self.meters.iter().any(|e| e.tick == tick) {
            return false;
        }
        let later = self.take_meters_after(tick);
        self.meters.retain(|e| e.tick != tick);
        self.restore_meters_at_bars(later);
        true
    }

    fn put_meter(&mut self, ev: MeterEvent) {
        match self.meters.binary_search_by(|e| e.tick.cmp(&ev.tick)) {
            Ok(i) => {
                if let Some(e) = self.meters.get_mut(i) {
                    *e = ev;
                }
            }
            Err(i) => self.meters.insert(i, ev),
        }
    }

    /// Remove the meters after `tick`, returning each with the bar it starts.
    fn take_meters_after(&mut self, tick: i64) -> Vec<(i64, MeterEvent)> {
        let later: Vec<_> = self.meters.iter().filter(|e| e.tick > tick).map(|e| (self.bar_beat_at_tick(e.tick).bar, *e)).collect();
        self.meters.retain(|e| e.tick <= tick);
        later
    }

    /// Put meters back at the start of their bars under the current earlier meters, in bar order.
    fn restore_meters_at_bars(&mut self, later: Vec<(i64, MeterEvent)>) {
        for (bar, ev) in later {
            let tick = self.bar_start_tick(bar);
            self.put_meter(MeterEvent { tick, ..ev });
        }
    }

    /// Tempo in effect at `tick`.
    pub fn tempo_at_tick(&self, tick: i64) -> f64 {
        let mut bpm = self.tempos.first().map_or(120.0, |e| e.bpm);
        for e in &self.tempos {
            if e.tick <= tick {
                bpm = e.bpm;
            } else {
                break;
            }
        }
        bpm
    }

    /// Meter in effect at `tick`.
    pub fn meter_at_tick(&self, tick: i64) -> MeterEvent {
        let mut m = self.meters.first().copied().unwrap_or(MeterEvent { tick: 0, numerator: 4, denominator: 4 });
        for e in &self.meters {
            if e.tick <= tick {
                m = *e;
            } else {
                break;
            }
        }
        m
    }

    fn samples_per_tick(bpm: f64, sr: SampleRate) -> f64 {
        sr.as_f64() * 60.0 / (bpm * TICKS_PER_QUARTER as f64)
    }

    /// Ticks → samples (exact for constant-tempo segments).
    pub fn tick_to_samples(&self, tick: i64, sr: SampleRate) -> Samples {
        to_samples(self.tick_to_samples_f(tick, sr))
    }

    /// Ticks → samples, unrounded (the exact fractional sample of `tick` for constant-tempo
    /// segments, up to floating-point precision).
    pub fn tick_to_samples_f(&self, tick: i64, sr: SampleRate) -> f64 {
        let mut acc = 0.0;
        let mut seg_tick = 0i64;
        let mut bpm = self.tempos.first().map_or(120.0, |e| e.bpm);
        for e in self.tempos.iter().skip(1) {
            if e.tick >= tick {
                break;
            }
            acc += (e.tick - seg_tick) as f64 * Self::samples_per_tick(bpm, sr);
            seg_tick = e.tick;
            bpm = e.bpm;
        }
        acc + (tick - seg_tick) as f64 * Self::samples_per_tick(bpm, sr)
    }

    /// Samples → ticks (fractional).
    pub fn samples_to_ticks_f(&self, s: Samples, sr: SampleRate) -> f64 {
        let s = s as f64;
        let mut acc = 0.0;
        let mut seg_tick = 0i64;
        let mut bpm = self.tempos.first().map_or(120.0, |e| e.bpm);
        for e in self.tempos.iter().skip(1) {
            let seg = (e.tick - seg_tick) as f64 * Self::samples_per_tick(bpm, sr);
            if acc + seg > s {
                break;
            }
            acc += seg;
            seg_tick = e.tick;
            bpm = e.bpm;
        }
        seg_tick as f64 + (s - acc) / Self::samples_per_tick(bpm, sr)
    }

    pub fn samples_to_ticks(&self, s: Samples, sr: SampleRate) -> i64 {
        to_samples(self.samples_to_ticks_f(s, sr))
    }

    /// Fractional samples → fractional ticks (ADR 0066 rule 1.2). The segment starts are summed in
    /// the order the engine's retime segment table sums them, and a position exactly on a segment
    /// start belongs to that segment, so for a whole sample this is bit for bit the table's lookup.
    /// A linear scan of the tempo events: no allocation (it runs on the audio thread at a re-anchor).
    pub fn samples_f_to_ticks_f(&self, s: f64, sr: SampleRate) -> f64 {
        let first = self.tempos.first().map_or(120.0, |e| e.bpm);
        let (mut acc, mut seg_tick, mut spt) = (0.0, 0i64, Self::samples_per_tick(first, sr));
        for e in self.tempos.iter().skip(1) {
            let start = acc + (e.tick - seg_tick) as f64 * spt;
            if start > s {
                break;
            }
            acc = start;
            seg_tick = e.tick;
            spt = Self::samples_per_tick(e.bpm, sr);
        }
        seg_tick as f64 + (s - acc) / spt
    }

    /// Fractional ticks → fractional samples (ADR 0066 rule 1.2), the inverse of
    /// [`Self::samples_f_to_ticks_f`] with the same summation: a tick exactly on a tempo event
    /// belongs to the segment before it, as in the retime segment table. No allocation.
    pub fn ticks_f_to_samples_f(&self, tick: f64, sr: SampleRate) -> f64 {
        let first = self.tempos.first().map_or(120.0, |e| e.bpm);
        let (mut acc, mut seg_tick, mut spt) = (0.0, 0i64, Self::samples_per_tick(first, sr));
        for e in self.tempos.iter().skip(1) {
            if e.tick as f64 >= tick {
                break;
            }
            acc += (e.tick - seg_tick) as f64 * spt;
            seg_tick = e.tick;
            spt = Self::samples_per_tick(e.bpm, sr);
        }
        acc + (tick - seg_tick as f64) * spt
    }

    /// Whether `self` and `other` hold the same tempo events up to and including the segment that
    /// contains `tick` (and no other event at or before it), so positions up to `tick` convert
    /// identically under both (ADR 0066 rule 1.5). Allocation-free.
    pub fn same_tempo_through(&self, other: &TempoMap, tick: f64) -> bool {
        // The segment holding `tick` starts at the last event at or before it, or at the first event
        // for a position before it (the pre-count zone: one linear segment through tick 0).
        let upto = |m: &TempoMap| m.tempos.partition_point(|e| e.tick as f64 <= tick).max(1);
        let (a, b) = (upto(self), upto(other));
        a == b && self.tempos.get(..a) == other.tempos.get(..b)
    }

    /// Tick of the first beat of `bar` (1-based; bars before 1 extend the first meter backwards).
    pub fn bar_start_tick(&self, bar: i64) -> i64 {
        let mut cur_bar = 1i64;
        let mut cur_tick = 0i64;
        let first = self.meter_at_tick(0);
        if bar < 1 {
            return bar.saturating_sub(1).saturating_mul(first.ticks_per_bar());
        }
        for (i, m) in self.meters.iter().enumerate() {
            let next_tick = self.meters.get(i + 1).map(|n| n.tick);
            let tpb = m.ticks_per_bar();
            let bars_in_seg = next_tick.map(|nt| bars_covering(nt - cur_tick, tpb));
            match bars_in_seg {
                Some(n) if bar >= cur_bar + n => {
                    cur_bar += n;
                    cur_tick = next_tick.unwrap_or(cur_tick);
                }
                _ => return cur_tick.saturating_add((bar - cur_bar).saturating_mul(tpb)),
            }
        }
        cur_tick
    }

    /// Bar|beat|tick at `tick`.
    pub fn bar_beat_at_tick(&self, tick: i64) -> BarBeat {
        let first = self.meter_at_tick(0);
        if tick < 0 {
            let tpb = first.ticks_per_bar();
            let bars_back = (-tick + tpb - 1) / tpb;
            let bar_tick = -bars_back * tpb;
            let within = tick - bar_tick;
            let beat_t = first.ticks_per_beat();
            return BarBeat { bar: 1 - bars_back, beat: within / beat_t + 1, tick: within % beat_t };
        }
        let mut bar = 1i64;
        let mut seg_tick = 0i64;
        for (i, m) in self.meters.iter().enumerate() {
            let tpb = m.ticks_per_bar();
            if let Some(n) = self.meters.get(i + 1)
                && tick >= n.tick
            {
                bar += bars_covering(n.tick - seg_tick, tpb);
                seg_tick = n.tick;
                continue;
            }
            let rel = tick - seg_tick;
            let bars = rel / tpb;
            let within = rel % tpb;
            let beat_t = m.ticks_per_beat();
            return BarBeat { bar: bar + bars, beat: within / beat_t + 1, tick: within % beat_t };
        }
        BarBeat { bar, beat: 1, tick: 0 }
    }

    /// Bar|beat|tick → tick.
    pub fn tick_at_bar_beat(&self, bb: BarBeat) -> i64 {
        let start = self.bar_start_tick(bb.bar);
        let m = self.meter_at_tick(start);
        start.saturating_add((bb.beat - 1).max(0).saturating_mul(m.ticks_per_beat())).saturating_add(bb.tick)
    }

    pub fn bar_beat_at(&self, s: Samples, sr: SampleRate) -> BarBeat {
        self.bar_beat_at_tick(self.samples_to_ticks(s, sr))
    }

    pub fn samples_at_bar_beat(&self, bb: BarBeat, sr: SampleRate) -> Samples {
        self.tick_to_samples(self.tick_at_bar_beat(bb), sr)
    }

    /// Scale every tempo by `factor` (Tempo Operations › Scale).
    pub fn scale_tempos(&mut self, factor: f64) -> Result<(), TimeError> {
        let mut out = self.tempos.clone();
        for e in &mut out {
            e.bpm = valid_bpm(e.bpm * factor)?;
        }
        self.tempos = out;
        Ok(())
    }
}

#[cfg(test)]
#[path = "meter_repair_tests.rs"]
mod meter_repair_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_map_is_120_4_4() {
        let m = TempoMap::default();
        let sr = SampleRate::HZ_48000;
        // One bar of 4/4 at 120 bpm = 2 seconds.
        assert_eq!(m.samples_at_bar_beat(BarBeat { bar: 2, beat: 1, tick: 0 }, sr), 96_000);
        assert_eq!(m.bar_beat_at(96_000, sr), BarBeat { bar: 2, beat: 1, tick: 0 });
        assert_eq!(m.bar_beat_at(24_000, sr), BarBeat { bar: 1, beat: 2, tick: 0 });
    }

    #[test]
    fn minimum_bar_saturates_instead_of_overflowing() {
        let m = TempoMap::default();
        assert_eq!(m.bar_start_tick(i64::MIN), i64::MIN);
        assert_eq!(m.bar_start_tick(0), -TICKS_PER_QUARTER * 4);
    }

    #[test]
    fn tempo_change_is_integrated() {
        let mut m = TempoMap::default();
        let sr = SampleRate::HZ_48000;
        m.set_tempo(TICKS_PER_QUARTER * 4, 60.0).unwrap();
        // Bar 1 at 120 = 96000 samples; bar 2 at 60 = 192000 samples.
        assert_eq!(m.tick_to_samples(TICKS_PER_QUARTER * 8, sr), 96_000 + 192_000);
        assert_eq!(m.samples_to_ticks(96_000 + 192_000, sr), TICKS_PER_QUARTER * 8);
    }

    #[test]
    fn meter_change_counts_bars() {
        let mut m = TempoMap::default();
        // 2 bars of 4/4 then 3/4.
        m.set_meter(TICKS_PER_QUARTER * 8, 3, 4).unwrap();
        assert_eq!(m.bar_beat_at_tick(TICKS_PER_QUARTER * 8), BarBeat { bar: 3, beat: 1, tick: 0 });
        assert_eq!(m.bar_beat_at_tick(TICKS_PER_QUARTER * 11), BarBeat { bar: 4, beat: 1, tick: 0 });
        assert_eq!(m.bar_start_tick(4), TICKS_PER_QUARTER * 11);
        let bb = BarBeat { bar: 4, beat: 2, tick: 10 };
        assert_eq!(m.bar_beat_at_tick(m.tick_at_bar_beat(bb)), bb);
    }

    #[test]
    fn eighth_note_meters() {
        let m = TempoMap::new(120.0, 6, 8).unwrap();
        assert_eq!(m.bar_beat_at_tick(TICKS_PER_QUARTER * 3), BarBeat { bar: 2, beat: 1, tick: 0 });
        assert_eq!(m.bar_beat_at_tick(TICKS_PER_QUARTER / 2), BarBeat { bar: 1, beat: 2, tick: 0 });
    }

    #[test]
    fn sanitize_keeps_what_the_setters_accept() {
        let tempo = |tick, bpm| TempoEvent { tick, bpm };
        let meter = |tick, numerator, denominator| MeterEvent { tick, numerator, denominator };
        let mut m = TempoMap {
            tempos: vec![tempo(960, 4e9), tempo(3840, 90.0), tempo(-5, 100.0), tempo(1920, 60.0), tempo(1920, 70.0)],
            // 2880 is a bar line of the 3/4 meter at tick 0, where `set_meter` would put it.
            meters: vec![meter(0, 0, 4), meter(2880, 3, 4)],
        };
        assert!(m.sanitize().is_empty());
        assert_eq!(m.tempos(), [tempo(0, 60.0), tempo(1920, 60.0), tempo(3840, 90.0)]);
        assert_eq!(m.meters(), [meter(0, 3, 4), meter(2880, 3, 4)]);
        let mut empty = TempoMap { tempos: Vec::new(), meters: Vec::new() };
        assert!(empty.sanitize().is_empty());
        assert_eq!(empty, TempoMap::default());
    }

    #[test]
    fn sanitize_moves_a_meter_change_off_the_bar_line_to_the_bar_at_or_before() {
        let meter = |tick, numerator, denominator| MeterEvent { tick, numerator, denominator };
        // 3/4 at beat 3 of bar 2 of a 4/4 session (bar 2 starts at 3840; beat 3 is 1920 ticks in).
        let mut m = TempoMap { tempos: vec![TempoEvent { tick: 0, bpm: 120.0 }], meters: vec![meter(0, 4, 4), meter(5760, 3, 4)] };
        let notes = m.sanitize();
        assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
        assert_eq!(notes, ["the 3/4 meter change at tick 5760 moved to the bar line at tick 3840"]);
    }

    #[test]
    fn sanitize_drops_a_meter_change_inside_the_first_bar_and_reports_it() {
        let meter = |tick, numerator, denominator| MeterEvent { tick, numerator, denominator };
        // 3/4 at tick 1000 is inside bar 1, which starts at 0: it lands on the session's first meter.
        let mut m = TempoMap { tempos: vec![TempoEvent { tick: 0, bpm: 120.0 }], meters: vec![meter(0, 4, 4), meter(1000, 3, 4)] };
        let notes = m.sanitize();
        assert_eq!(m.meters(), [meter(0, 4, 4)]);
        assert_eq!(notes, ["the 3/4 meter change at tick 1000 collides with the meter change at tick 0 and was dropped"]);
    }

    #[test]
    fn sanitize_reports_two_meter_changes_that_collide_after_moving() {
        let meter = |tick, numerator, denominator| MeterEvent { tick, numerator, denominator };
        // Both 5760 and 5900 are in bar 2 (from 3840): the first moves there, the second collides with it.
        let mut m = TempoMap { tempos: vec![TempoEvent { tick: 0, bpm: 120.0 }], meters: vec![meter(0, 4, 4), meter(5760, 3, 4), meter(5900, 2, 4)] };
        let notes = m.sanitize();
        assert_eq!(m.meters(), [meter(0, 4, 4), meter(3840, 3, 4)]);
        assert_eq!(
            notes,
            [
                "the 3/4 meter change at tick 5760 moved to the bar line at tick 3840",
                "the 2/4 meter change at tick 5900 collides with the meter change at tick 3840 and was dropped",
            ]
        );
    }

    #[test]
    fn rejects_bad_values() {
        let mut m = TempoMap::default();
        assert!(m.set_tempo(0, f64::NAN).is_err());
        assert!(m.set_tempo(0, 0.0).is_err());
        assert!(m.set_meter(0, 0, 4).is_err());
        assert!(m.set_meter(0, 4, 3).is_err());
        assert!(!m.remove_tempo(0));
    }

    #[test]
    fn same_tempo_through_compares_only_the_events_up_to_the_position() {
        let mut a = TempoMap::default();
        a.set_tempo(TICKS_PER_QUARTER * 8, 90.0).unwrap();
        let mut b = a.clone();
        b.set_tempo(TICKS_PER_QUARTER * 16, 60.0).unwrap();
        assert!(a.same_tempo_through(&b, (TICKS_PER_QUARTER * 12) as f64), "an edit after the position");
        assert!(!a.same_tempo_through(&b, (TICKS_PER_QUARTER * 16) as f64), "an event exactly at the position");
        b.set_tempo(0, 100.0).unwrap();
        assert!(!a.same_tempo_through(&b, 10.0), "an edit before the position");
        assert!(!a.same_tempo_through(&b, -2_000.0), "a position in the pre-count zone is in the first segment");
        // The fractional conversions are inverse up to rounding, and linear through tick 0.
        let sr = SampleRate::HZ_48000;
        for s in [-48_000.5, 0.0, 12_345.25, 400_000.75] {
            let back = b.ticks_f_to_samples_f(b.samples_f_to_ticks_f(s, sr), sr);
            assert!((back - s).abs() < 1e-6, "{s} -> {back}");
        }
    }

    #[test]
    fn negative_positions() {
        let m = TempoMap::default();
        assert_eq!(m.bar_beat_at_tick(-TICKS_PER_QUARTER * 4), BarBeat { bar: 0, beat: 1, tick: 0 });
        assert_eq!(m.bar_beat_at_tick(-TICKS_PER_QUARTER), BarBeat { bar: 0, beat: 4, tick: 0 });
    }
}
