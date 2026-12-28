//! Automation lanes and modes.

use transit_time::Samples;

/// Automation modes (per track).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum AutomationMode {
    Off,
    #[default]
    Read,
    Touch,
    Latch,
    TouchLatch,
    Write,
    Trim,
}

impl AutomationMode {
    pub const ALL: [AutomationMode; 7] = [
        AutomationMode::Off,
        AutomationMode::Read,
        AutomationMode::Touch,
        AutomationMode::Latch,
        AutomationMode::TouchLatch,
        AutomationMode::Write,
        AutomationMode::Trim,
    ];
    pub fn label(self) -> &'static str {
        match self {
            AutomationMode::Off => "off",
            AutomationMode::Read => "read",
            AutomationMode::Touch => "touch",
            AutomationMode::Latch => "latch",
            AutomationMode::TouchLatch => "touch/latch",
            AutomationMode::Write => "write",
            AutomationMode::Trim => "trim",
        }
    }
    pub fn from_id(s: &str) -> Option<AutomationMode> {
        let s = s.to_ascii_lowercase();
        AutomationMode::ALL.into_iter().find(|m| m.label() == s || m.label().replace('/', "_") == s || format!("{m:?}").to_ascii_lowercase() == s)
    }
    pub fn reads(self) -> bool {
        !matches!(self, AutomationMode::Off)
    }
}

/// Which parameter an automation lane controls.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum AutoParam {
    /// Fader level, dB.
    Volume,
    /// Pan, -1..1 (index = which panner of a stereo track: 0 left, 1 right).
    Pan(u8),
    /// Mute (0/1).
    Mute,
    /// Send level, dB.
    SendLevel(u8),
    SendPan(u8),
    SendMute(u8),
    /// Insert slot + parameter id. `u8::MAX` is the track trim lane, [`AutoParam::INSTRUMENT_SLOT`]
    /// (254) the track's instrument, [`crate::MACRO_SLOT`] (253) a rack's macro (`param` is
    /// `macro1` to `macro8`, ADR 0034) and 240..=247 ([`crate::MIDI_EFFECT_SLOT`] + index) the
    /// track's MIDI effects. All are plain slots, so a build that predates them reads the lane
    /// and ignores it (no insert has that slot).
    Plugin {
        slot: u8,
        param: String,
    },
}

impl AutoParam {
    /// The `Plugin` slot of a track's instrument.
    pub const INSTRUMENT_SLOT: u8 = u8::MAX - 1;

    pub fn label(&self) -> String {
        match self {
            AutoParam::Volume => "volume".into(),
            AutoParam::Pan(0) => "pan".into(),
            AutoParam::Pan(i) => format!("pan {}", i + 1),
            AutoParam::Mute => "mute".into(),
            AutoParam::SendLevel(i) => format!("send {} level", slot_letter(*i)),
            AutoParam::SendPan(i) => format!("send {} pan", slot_letter(*i)),
            AutoParam::SendMute(i) => format!("send {} mute", slot_letter(*i)),
            AutoParam::Plugin { slot, param } if *slot == Self::INSTRUMENT_SLOT => format!("instrument {param}"),
            AutoParam::Plugin { slot, param } if *slot == crate::MACRO_SLOT => {
                crate::macro_index(param).map_or_else(|| format!("macro {param}"), |i| format!("macro {}", i + 1))
            }
            AutoParam::Plugin { slot, param } if Self::midi_effect_index(*slot).is_some() => {
                format!("MIDI effect {} {param}", Self::midi_effect_index(*slot).map_or(0, |i| i + 1))
            }
            AutoParam::Plugin { slot, param } => format!("insert {} {param}", slot_letter(*slot)),
        }
    }
    /// Parse ids like `volume`, `pan`, `pan2`, `mute`, `send_a_level`, `plugin:a:threshold`,
    /// `plugin:instrument:cutoff`, `plugin:midi1:semitones` (the first MIDI effect).
    pub fn parse(s: &str) -> Option<AutoParam> {
        let orig = s.trim();
        let s = orig.to_ascii_lowercase();
        match s.as_str() {
            "volume" | "vol" => return Some(AutoParam::Volume),
            "pan" | "pan1" => return Some(AutoParam::Pan(0)),
            "pan2" => return Some(AutoParam::Pan(1)),
            "mute" => return Some(AutoParam::Mute),
            _ => {}
        }
        if let Some(rest) = s.strip_prefix("send_") {
            let mut it = rest.splitn(2, '_');
            let slot = letter_slot(it.next()?)?;
            return match it.next()? {
                "level" => Some(AutoParam::SendLevel(slot)),
                "pan" => Some(AutoParam::SendPan(slot)),
                "mute" => Some(AutoParam::SendMute(slot)),
                _ => None,
            };
        }
        if s.starts_with("plugin:") {
            // The prefix and slot are case-insensitive; the parameter id keeps its case.
            let (slot, param) = orig["plugin:".len()..].split_once(':')?;
            let midi = slot.get(..4).filter(|p| p.eq_ignore_ascii_case("midi")).and_then(|_| slot.get(4..)?.parse::<usize>().ok());
            let slot = if slot.eq_ignore_ascii_case("instrument") {
                Self::INSTRUMENT_SLOT
            } else if let Some(n) = midi {
                // `midi1` is the first MIDI effect.
                Self::midi_effect_slot(n.checked_sub(1)?)?
            } else {
                letter_slot(slot)?
            };
            return Some(AutoParam::Plugin { slot, param: param.to_string() });
        }
        None
    }
    /// Value range and default.
    pub fn range(&self) -> (f32, f32, f32) {
        match self {
            AutoParam::Volume | AutoParam::SendLevel(_) => (-144.0, 12.0, 0.0),
            AutoParam::Pan(_) | AutoParam::SendPan(_) => (-1.0, 1.0, 0.0),
            AutoParam::Mute | AutoParam::SendMute(_) => (0.0, 1.0, 0.0),
            AutoParam::Plugin { .. } => (f32::MIN, f32::MAX, 0.0),
        }
    }

    /// The track trim lane: a mixer lane despite its plug-in encoding (`Plugin { slot: 255, param:
    /// "trim" }`, read through the mixer's reader).
    pub fn is_trim_lane(&self) -> bool {
        matches!(self, AutoParam::Plugin { slot: u8::MAX, param } if param == "trim")
    }

    /// The mixer gain lanes of ADR 0058 decision 2: Volume (a VCA's Volume lane included), the trim
    /// lane, Pan, Mute, SendLevel, SendPan and SendMute. These (and clip gain envelopes) are read by
    /// the gain-lane evaluator ([`AutomationLane::gain_value_at`]) from slice G1 on; every other lane is
    /// a device-parameter lane and keeps today's evaluator.
    pub fn is_mixer_gain(&self) -> bool {
        matches!(
            self,
            AutoParam::Volume | AutoParam::Pan(_) | AutoParam::Mute | AutoParam::SendLevel(_) | AutoParam::SendPan(_) | AutoParam::SendMute(_)
        ) || self.is_trim_lane()
    }

    /// Lanes that step between breakpoints instead of ramping (Mute, SendMute).
    pub fn steps(&self) -> bool {
        matches!(self, AutoParam::Mute | AutoParam::SendMute(_))
    }
}

pub fn slot_letter(i: u8) -> char {
    char::from(b'A'.saturating_add(i.min(25)))
}

fn letter_slot(s: &str) -> Option<u8> {
    let c = s.chars().next()?.to_ascii_uppercase();
    if s.len() == 1 && c.is_ascii_uppercase() { Some(c as u8 - b'A') } else { s.parse().ok() }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutomationPoint {
    pub at: Samples,
    pub value: f32,
}

/// A breakpoint automation lane. Points are kept sorted by time.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutomationLane {
    pub param: AutoParam,
    pub points: Vec<AutomationPoint>,
    #[serde(default)]
    pub enabled: bool,
}

impl AutomationLane {
    pub fn new(param: AutoParam) -> Self {
        AutomationLane { param, points: Vec::new(), enabled: true }
    }

    /// Value at `at` (`default` when empty), by the evaluator of the lane's kind (ADR 0058, decision
    /// 2): for a mixer gain lane ([`AutoParam::is_mixer_gain`]) the gain-lane evaluator rounded once to
    /// `f32` ([`Self::gain_value_at`]), which is exactly what the mixer applies; for every other lane
    /// (insert, instrument, MIDI-effect and rack-macro parameters) [`Self::device_value_at`], what the
    /// device receives. Each call evaluates one lane, so no caller needs both values. The lane editor's
    /// readouts and the edit commands that write anchor points read lanes through here.
    pub fn value_at(&self, at: Samples, default: f32) -> f32 {
        if self.param.is_mixer_gain() { self.gain_value_at(at, default) as f32 } else { self.device_value_at(at, default) }
    }

    /// The device-parameter evaluator, today's arithmetic kept verbatim for device lanes (ADR 0058,
    /// decision 2): `f32` interpolation with an `f32` positional division, the first point's value at or
    /// before the lane's first time, the group's last value at an interior time shared by several
    /// points, a step for Mute and SendMute. The mixer's device readers (plug-in parameters, rack
    /// macros, MIDI-effect parameters) call it directly; mixer gain lanes use [`Self::gain_value_at`].
    pub fn device_value_at(&self, at: Samples, default: f32) -> f32 {
        let pts = &self.points;
        let Some(first) = pts.first() else { return default };
        if at <= first.at {
            return first.value;
        }
        let idx = pts.partition_point(|p| p.at <= at);
        match (pts.get(idx.wrapping_sub(1)), pts.get(idx)) {
            (Some(a), Some(b)) if b.at > a.at => {
                // Mute-like lanes step instead of ramping.
                if matches!(self.param, AutoParam::Mute | AutoParam::SendMute(_)) {
                    return a.value;
                }
                a.value + (b.value - a.value) * ((at - a.at) as f32 / (b.at - a.at) as f32)
            }
            (Some(a), _) => a.value,
            _ => default,
        }
    }

    /// The value of a mixer gain lane at `at` by the gain-lane evaluator (ADR 0058, decision 2), in
    /// `f64`: a group of breakpoints sharing a time gives its first value at its time and its last
    /// value after it, `f64` interpolation, a step for Mute and SendMute; `default` (widened) when the
    /// lane has no points. For [`AutoParam::is_mixer_gain`] lanes: the mixer reads them through it (or its
    /// cursor, [`crate::gain_lane::GainCursor`]) from slice G1 on.
    pub fn gain_value_at(&self, at: Samples, default: f32) -> f64 {
        crate::gain_lane::gain_value_at(&self.points, at, self.param.steps()).unwrap_or(f64::from(default))
    }

    /// The guard point an edit sets at `at` to keep this lane's curve there as the lane has it: the
    /// point holding [`Self::value_at`] (the lane's evaluator, rounded once to the stored `f32`). The
    /// one construction of every edit that protects the curve beside what it changes: the automation
    /// trim's anchors and the write pass's curve protection (#614) set exactly this point. A stored
    /// `f32` cannot always hold an interpolated value exactly, so beyond a guard the curve can differ
    /// from the original line by the guard's rounding (an established format limit); stepped lanes
    /// and the original points themselves are kept exactly.
    #[must_use]
    pub fn guard(&self, at: Samples, default: f32) -> AutomationPoint {
        AutomationPoint { at, value: self.value_at(at, default) }
    }

    /// Insert or replace a breakpoint.
    pub fn set_point(&mut self, at: Samples, value: f32) {
        let (lo, hi, _) = self.param.range();
        let value = if value.is_nan() { 0.0 } else { value.clamp(lo, hi) };
        match self.points.binary_search_by(|p| p.at.cmp(&at)) {
            Ok(i) => {
                if let Some(p) = self.points.get_mut(i) {
                    p.value = value;
                }
            }
            Err(i) => self.points.insert(i, AutomationPoint { at, value }),
        }
    }

    /// A point holding the curve's own `value` at `at`, unless the lane already has one there: its
    /// points are kept as they are, a jump's two included.
    pub fn anchor(&mut self, at: Samples, value: f32) {
        if self.points.binary_search_by_key(&at, |p| p.at).is_err() {
            self.set_point(at, value);
        }
    }

    /// Puts `points` (sorted by time) into the lane, each time as a whole: what the lane held at that
    /// time goes, and points of `points` that share a time all stay, in their order. A jump on one
    /// sample is two such points (the value before it, then the one after), which one
    /// [`Self::set_point`] each would reduce to the last.
    pub fn insert_points(&mut self, points: impl IntoIterator<Item = AutomationPoint>) {
        let (lo, hi, _) = self.param.range();
        let value = |v: f32| if v.is_nan() { 0.0 } else { v.clamp(lo, hi) };
        let new: Vec<AutomationPoint> = points.into_iter().map(|p| AutomationPoint { at: p.at, value: value(p.value) }).collect();
        self.points.retain(|q| new.binary_search_by_key(&q.at, |p| p.at).is_err());
        self.points.extend(new);
        self.points.sort_by_key(|p| p.at);
    }

    /// The lane's value just after `at`: the last value of points sharing that time, else
    /// [`Self::value_at`].
    #[must_use]
    pub fn value_after(&self, at: Samples, default: f32) -> f32 {
        let next = self.points.partition_point(|p| p.at <= at);
        next.checked_sub(1).and_then(|i| self.points.get(i)).filter(|p| p.at == at).map_or_else(|| self.value_at(at, default), |p| p.value)
    }

    /// Remove points in `[start, end)`.
    pub fn clear_range(&mut self, start: Samples, end: Samples) -> usize {
        let before = self.points.len();
        self.points.retain(|p| p.at < start || p.at >= end);
        before - self.points.len()
    }

    /// Write a constant value from `start` to `end`, both included (nothing when `end` is not after
    /// `start`), keeping the surrounding curve intact
    /// with anchor points on the samples beside it.
    pub fn write_range(&mut self, start: Samples, end: Samples, value: f32, default: f32) {
        if end <= start {
            return;
        }
        let before = self.value_at(start.saturating_sub(1), default);
        // Read where it is put: at `end` it would be the value an earlier write left there.
        let next = end.saturating_add(1);
        let after = self.value_at(next, default);
        self.clear_range(start, next);
        if start > 0 {
            self.anchor(start - 1, before);
        }
        self.set_point(start, value);
        self.set_point(end, value);
        self.anchor(next, after);
    }

    /// Thin: remove points whose removal changes the curve by less than `tolerance`.
    pub fn thin(&mut self, tolerance: f32) -> usize {
        if self.points.len() < 3 || tolerance.is_nan() {
            return 0;
        }
        let tolerance = f64::from(tolerance);
        let mut keep = vec![true; self.points.len()];
        let mut last = 0usize;
        // Slopes from the last kept point that keep every point removed since then within `tolerance`.
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for i in 1..self.points.len() - 1 {
            let (Some(a), Some(b), Some(c)) = (self.points.get(last), self.points.get(i), self.points.get(i + 1)) else { continue };
            let dt = b.at.saturating_sub(a.at) as f64;
            let rise = f64::from(b.value) - f64::from(a.value);
            lo = lo.max((rise - tolerance) / dt);
            hi = hi.min((rise + tolerance) / dt);
            let slope = (f64::from(c.value) - f64::from(a.value)) / c.at.saturating_sub(a.at) as f64;
            if (lo..=hi).contains(&slope) {
                if let Some(k) = keep.get_mut(i) {
                    *k = false;
                }
            } else {
                last = i;
                (lo, hi) = (f64::NEG_INFINITY, f64::INFINITY);
            }
        }
        let before = self.points.len();
        let mut it = keep.iter();
        self.points.retain(|_| it.next().copied().unwrap_or(true));
        before - self.points.len()
    }

    /// Shift points at or after `from` by `delta` (Shuffle edits, Insert Time).
    pub fn shift_from(&mut self, from: Samples, delta: Samples) {
        self.shift_range(from, Samples::MAX, delta);
    }

    /// Shift the points in `[from, to)` by `delta`, not before 0. Where points that had different
    /// times meet on one, the first stays; points that shared a time before still do.
    pub fn shift_range(&mut self, from: Samples, to: Samples, delta: Samples) {
        let moves = |at: Samples| at >= from && at < to;
        let mut moved: Vec<(Samples, AutomationPoint)> = self
            .points
            .iter()
            .map(|p| (p.at, AutomationPoint { at: if moves(p.at) { p.at.saturating_add(delta).max(0) } else { p.at }, value: p.value }))
            .collect();
        moved.sort_by_key(|(_, p)| p.at);
        moved.dedup_by(|b, a| a.1.at == b.1.at && a.0 != b.0);
        self.points = moved.into_iter().map(|(_, p)| p).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(points: &[(Samples, f32)]) -> AutomationLane {
        let mut l = AutomationLane::new(AutoParam::Volume);
        l.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
        l
    }

    fn pairs(l: &AutomationLane) -> Vec<(Samples, f32)> {
        l.points.iter().map(|p| (p.at, p.value)).collect()
    }

    #[test]
    fn a_shift_keeps_points_that_shared_a_time_and_merges_those_that_meet() {
        let mut l = lane(&[(0, 0.0), (10, -1.0), (10, -2.0), (50, -3.0), (50, -4.0), (60, -5.0)]);
        l.shift_from(50, -40);
        // The points of 50 land on those of 10: the first ones stay, both of them.
        assert_eq!(pairs(&l), [(0, 0.0), (10, -1.0), (10, -2.0), (20, -5.0)]);
        // Different times that all stop at 0 leave one point.
        l.shift_from(0, -15);
        assert_eq!(pairs(&l), [(0, 0.0), (5, -5.0)]);
    }

    #[test]
    fn inserted_points_replace_a_time_whole_and_stay_in_range() {
        let mut l = lane(&[(0, 0.0), (10, -1.0), (10, -2.0), (20, -3.0)]);
        l.insert_points([(10, 99.0), (10, f32::NAN), (15, -7.0)].map(|(at, value)| AutomationPoint { at, value }));
        assert_eq!(pairs(&l), [(0, 0.0), (10, 12.0), (10, 0.0), (15, -7.0), (20, -3.0)]);
        assert_eq!((l.value_at(10, 0.0), l.value_after(10, 0.0), l.value_after(15, 0.0)), (12.0, 0.0, -7.0));
    }

    #[test]
    fn a_written_range_leaves_the_jumps_right_beside_it_alone() {
        let mut l = lane(&[(0, -20.0), (199, -20.0), (199, -5.0), (401, -1.0), (401, -9.0), (900, -9.0)]);
        l.write_range(200, 400, -3.0, 0.0);
        let want = [(0, -20.0), (199, -20.0), (199, -5.0), (200, -3.0), (400, -3.0), (401, -1.0), (401, -9.0), (900, -9.0)];
        assert_eq!(pairs(&l), want);
    }

    #[test]
    fn plugin_ids_keep_their_case_and_lowercase_ids_still_parse() {
        let p = AutoParam::parse("plugin:B:CutoffHz").unwrap();
        assert_eq!(p, AutoParam::Plugin { slot: 1, param: "CutoffHz".into() });
        assert_eq!(
            AutoParam::parse("Plugin:Instrument:Mixed_Case").unwrap(),
            AutoParam::Plugin { slot: AutoParam::INSTRUMENT_SLOT, param: "Mixed_Case".into() }
        );
        assert_eq!(AutoParam::parse("plugin:a:mid_gain").unwrap(), AutoParam::Plugin { slot: 0, param: "mid_gain".into() });
        assert_eq!(AutoParam::parse("VOLUME"), Some(AutoParam::Volume));
    }

    #[test]
    fn midi_effect_lanes_parse_and_label_by_their_place_in_the_chain() {
        let first = AutoParam::parse("plugin:MIDI1:semitones").unwrap();
        assert_eq!(first, AutoParam::Plugin { slot: crate::MIDI_EFFECT_SLOT, param: "semitones".into() });
        assert_eq!(first.label(), "MIDI effect 1 semitones");
        let last = AutoParam::parse(&format!("plugin:midi{}:scale", crate::MAX_MIDI_EFFECTS)).unwrap();
        assert_eq!(last.label(), format!("MIDI effect {} scale", crate::MAX_MIDI_EFFECTS));
        for bad in ["plugin:midi0:x", "plugin:midi9:x", "plugin:midi:x", "plugin:midix:x"] {
            assert_eq!(AutoParam::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn interpolation_and_steps() {
        let mut l = AutomationLane::new(AutoParam::Volume);
        assert_eq!(l.value_at(10, -3.0), -3.0);
        l.set_point(0, 0.0);
        l.set_point(100, -10.0);
        assert!((l.value_at(50, 0.0) + 5.0).abs() < 1e-6);
        assert_eq!(l.value_at(1000, 0.0), -10.0);
        let mut m = AutomationLane::new(AutoParam::Mute);
        m.set_point(0, 0.0);
        m.set_point(100, 1.0);
        assert_eq!(m.value_at(99, 0.0), 0.0);
        assert_eq!(m.value_at(100, 0.0), 1.0);
    }

    #[test]
    fn write_range_preserves_outside() {
        let mut l = AutomationLane::new(AutoParam::Volume);
        l.set_point(0, 0.0);
        l.set_point(1000, 0.0);
        l.write_range(200, 400, -20.0, 0.0);
        assert_eq!(l.value_at(100, 0.0), 0.0);
        assert_eq!(l.value_at(300, 0.0), -20.0);
        assert_eq!(l.value_at(600, 0.0), 0.0);
    }

    #[test]
    fn thin_removes_collinear() {
        let mut l = AutomationLane::new(AutoParam::Volume);
        for i in 0..=10 {
            l.set_point(i * 10, -(i as f32));
        }
        assert_eq!(l.thin(0.01), 9);
        assert_eq!(l.points.len(), 2);
    }

    #[test]
    fn thin_keeps_removed_points_within_tolerance() {
        for direction in [1.0, -1.0] {
            let mut lane = AutomationLane::new(AutoParam::Volume);
            for (at, value) in [(0, 0.0), (100, 0.0), (200, 0.0), (300, 0.12), (400, 0.26)] {
                lane.set_point(at, value * direction);
            }
            let original = lane.points.clone();
            let tolerance = 0.1;
            assert!(lane.thin(tolerance) > 0);
            for point in original {
                let error = (lane.value_at(point.at, 0.0) - point.value).abs();
                assert!(error <= tolerance, "at {}: error {error} exceeds {tolerance}", point.at);
            }
        }
    }

    #[test]
    fn param_ids() {
        assert_eq!(AutoParam::parse("send_b_level"), Some(AutoParam::SendLevel(1)));
        assert_eq!(AutoParam::parse("plugin:a:threshold"), Some(AutoParam::Plugin { slot: 0, param: "threshold".into() }));
        assert_eq!(
            AutoParam::parse("plugin:instrument:cutoff"),
            Some(AutoParam::Plugin { slot: AutoParam::INSTRUMENT_SLOT, param: "cutoff".into() })
        );
        assert_eq!(AutoParam::parse("nope"), None);
        assert_eq!(AutomationMode::from_id("touch/latch"), Some(AutomationMode::TouchLatch));
    }

    /// The instrument's lane is a plain `Plugin` lane on a reserved slot, so no new variant is
    /// written: a build without the constant reads the lane and ignores it (no insert has the slot).
    #[test]
    fn an_instrument_lane_keeps_the_plugin_lane_shape_and_old_lanes_load() {
        let mut l = AutomationLane::new(AutoParam::Plugin { slot: AutoParam::INSTRUMENT_SLOT, param: "cutoff".into() });
        l.set_point(10, 500.0);
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(json["param"], serde_json::json!({"Plugin": {"slot": 254, "param": "cutoff"}}));
        // The previous build's shape: the same `Plugin { slot, param }`; unknown fields are not denied.
        let old: AutomationLane = serde_json::from_value(serde_json::json!({
            "param": {"Plugin": {"slot": 254, "param": "cutoff", "future": 1}}, "points": [{"at": 10, "value": 500.0}], "future": true
        }))
        .unwrap();
        assert_eq!(old.param, l.param);
        // A lane saved before the instrument existed loads unchanged.
        let prior: AutomationLane =
            serde_json::from_value(serde_json::json!({"param": {"Plugin": {"slot": 0, "param": "gain"}}, "points": []})).unwrap();
        assert_eq!(prior.param, AutoParam::Plugin { slot: 0, param: "gain".into() });
        assert_eq!(l.param.label(), "instrument cutoff");
    }

    #[test]
    fn a_rack_macro_lane_reads_macro_n() {
        let lane = |p: &str| AutoParam::Plugin { slot: crate::MACRO_SLOT, param: p.into() };
        assert_eq!(lane("macro1").label(), "macro 1");
        assert_eq!(lane("macro8").label(), "macro 8");
        assert_eq!(lane("odd").label(), "macro odd");
        assert_eq!(AutoParam::Plugin { slot: 0, param: "macro1".into() }.label(), "insert A macro1", "an insert's parameter stays one");
    }

    #[test]
    fn set_point_clamps_nan() {
        let mut l = AutomationLane::new(AutoParam::Pan(0));
        l.set_point(0, f32::NAN);
        l.set_point(1, 5.0);
        assert_eq!(l.points[0].value, 0.0);
        assert_eq!(l.points[1].value, 1.0);
    }
}
