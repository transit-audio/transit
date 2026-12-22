#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
//! SoundCraft DSP.
//!
//! Realtime plugins (EQ, dynamics, reverb, delay, modulation, harmonic, pitch, utilities and three
//! instruments), metering (ITU-R BS.1770 loudness), spectrum analysis and offline
//! AudioSuite-style whole-buffer processing.
//!
//! Every algorithm here is an original implementation of textbook DSP (RBJ cookbook biquads,
//! feed-forward log-domain dynamics, feedback-delay-network reverbs, WSOLA, windowed-sinc
//! resampling). Plugins never panic on any parameter value: NaN falls back to the default and
//! infinities clamp to the range. `Plugin::process` never allocates; buffers are sized in
//! `Plugin::prepare`.
//!
//! Audio is planar `f32`: `io[channel][frame]`.

pub mod biquad;
mod declared_outputs;
pub mod editor_header;
pub mod editor_scale;
pub mod event;
pub mod host_call;
pub mod hosted_out;
pub mod loudness;
pub mod meter;
pub mod midi_fx;
pub mod offline;
pub mod offline_service;
mod osc;
pub mod pan;
mod params;
pub mod pitch_detect;
pub mod plugins;
/// Test-only (no production caller; ADR 0054 builds its analyzer on the portable FFT instead).
#[cfg(any(test, feature = "testing"))]
pub mod spectrum;
mod util;

#[cfg(test)]
#[path = "util/smoother_tests.rs"]
mod smoother_tests;

#[cfg(test)]
mod pages_tests;

#[cfg(test)]
mod loudness_parity_legacy;

#[cfg(test)]
mod loudness_parity_tests;

#[cfg(test)]
#[path = "transport_tests.rs"]
mod transport_tests;

pub use declared_outputs::DeclaredOutputs;
pub use editor_header::{EditorHeader, HeaderAction, JobPoll, LoadedValues, StateJob};
pub use editor_scale::{EditorScale, ScaleMode, ScaleStep};
pub use offline::FadeShape;
pub use offline_service::{OfflineService, OfflineServiced};
pub use osc::Waveform;
pub use plugins::eq::{eq1_response, eq7_response};
pub use plugins::filter::filter_response;

/// Plugin category, used to group the insert menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Category {
    Eq,
    Dynamics,
    PitchShift,
    Reverb,
    Delay,
    Modulation,
    Harmonic,
    Dither,
    Instrument,
    Other,
}

/// Display unit of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub enum Unit {
    None,
    Db,
    Hz,
    Ms,
    Percent,
    Ratio,
    Semitones,
    Cents,
    Seconds,
    Toggle,
    Choice,
}

/// How a control maps its 0..1 travel onto the parameter range.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub enum Taper {
    Linear,
    Log,
}

/// Static description of one plugin parameter.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ParamInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: Unit,
    pub taper: Taper,
    /// Labels for `Unit::Choice` parameters (value is the index).
    pub choices: &'static [&'static str],
    /// The module (CLAP) or unit (VST3) path the parameter sits under, parts joined by `/`; empty
    /// for built-in devices and plug-ins without groups.
    pub group: &'static str,
    /// A `Unit::Choice` whose entries are notes or octaves (ADR 0051): the UI names entry `i` in
    /// its Middle C setting; `choices` keeps the fixed C3 = 60 names for everything else.
    pub note_labels: Option<NoteLabels>,
}

/// What a note-labelled choice's entries are: entry `i` is MIDI `first_note + step * i`, shown as
/// that note's name, or as its octave number alone when `octave_only`. The stored value stays the
/// index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct NoteLabels {
    pub first_note: u8,
    pub step: u8,
    pub octave_only: bool,
}

impl ParamInfo {
    /// Clamps any value (including NaN/inf) into this parameter's legal range.
    /// NaN becomes the default; toggles and choices round to whole numbers.
    pub fn clamp(&self, value: f32) -> f32 {
        let v = if value.is_nan() { self.default } else { value };
        let v = v.clamp(self.min, self.max);
        match self.unit {
            Unit::Toggle | Unit::Choice => v.round().clamp(self.min, self.max),
            _ => v,
        }
    }

    /// Maps a value to 0..1 control travel honoring the taper.
    pub fn to_normalized(&self, value: f32) -> f32 {
        let v = self.clamp(value);
        let span = self.max - self.min;
        if span <= 0.0 {
            return 0.0;
        }
        match self.taper {
            Taper::Log if self.min > 0.0 => ((v / self.min).ln() / (self.max / self.min).ln()).clamp(0.0, 1.0),
            _ => ((v - self.min) / span).clamp(0.0, 1.0),
        }
    }

    /// Maps 0..1 control travel back to a value honoring the taper.
    pub fn from_normalized(&self, t: f32) -> f32 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let v = match self.taper {
            Taper::Log if self.min > 0.0 => self.min * (self.max / self.min).powf(t),
            _ => self.min + (self.max - self.min) * t,
        };
        self.clamp(v)
    }

    /// Human-readable label for a value (choice label, On/Off, or number with unit).
    pub fn format(&self, value: f32) -> String {
        let v = self.clamp(value);
        match self.unit {
            Unit::Choice => self.choices.get(v as usize).map(|s| (*s).to_string()).unwrap_or_else(|| format!("{v}")),
            Unit::Toggle => if v >= 0.5 { "On" } else { "Off" }.to_string(),
            Unit::Db => {
                if v <= -95.9 {
                    "-inf dB".to_string()
                } else {
                    format!("{v:.1} dB")
                }
            }
            Unit::Hz => {
                if v >= 1000.0 {
                    format!("{:.2} kHz", v / 1000.0)
                } else {
                    format!("{v:.1} Hz")
                }
            }
            Unit::Ms => time_text(v),
            Unit::Percent => format!("{v:.0}%"),
            Unit::Ratio => format!("{v:.1}:1"),
            Unit::Semitones => format!("{v:.0} st"),
            Unit::Cents => format!("{v:.0} ct"),
            Unit::Seconds => format!("{v:.2} s"),
            Unit::None => format!("{v:.2}"),
        }
    }
}

/// Static description of a plugin.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PluginInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// At most 8 characters, for insert slots.
    pub short_name: &'static str,
    pub category: Category,
    pub params: &'static [ParamInfo],
    pub is_instrument: bool,
    /// Usable as an offline (AudioSuite-style) process.
    pub audiosuite: bool,
    /// The device's factory pages for the macro strip (ADR 0047 decision 2), declared beside its
    /// parameter table. Empty for a built-in still on its derived page ([`PluginInfo::derived_page`])
    /// and for every hosted type (hosted pages are per instance).
    pub pages: &'static [PageInfo],
}

/// Controls on one macro strip page (ADR 0047 decision 1.1): one row of knobs, one controller
/// bank, CLAP's `CLAP_REMOTE_CONTROLS_COUNT`.
pub const PAGE_SLOTS: usize = 8;

/// The name of a built-in's derived page (ADR 0047 decision 2.4).
pub const DERIVED_PAGE_NAME: &str = "Main";

/// One factory page of a built-in device (ADR 0047 decision 2.1): a name and at most
/// [`PAGE_SLOTS`] slots, packed from the left; slots after the last are empty.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PageInfo {
    pub name: &'static str,
    pub slots: &'static [PageSlot],
}

/// One slot of a factory page: a parameter id of the device's own table, and the id of a
/// `Unit::Toggle` parameter that must be on for the slot to read as active (`enable` dims, it
/// does not lock: ADR 0047 decision 2.2).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PageSlot {
    pub param: &'static str,
    pub enable: Option<&'static str>,
}

impl PageSlot {
    /// A slot with no `enable` toggle.
    #[must_use]
    pub const fn new(param: &'static str) -> Self {
        PageSlot { param, enable: None }
    }

    /// A slot that reads as active only while toggle `enable` is on.
    #[must_use]
    pub const fn enabled_by(param: &'static str, enable: &'static str) -> Self {
        PageSlot { param, enable: Some(enable) }
    }
}

impl PluginInfo {
    /// Looks up a parameter description by id.
    pub fn param(&self, id: &str) -> Option<&'static ParamInfo> {
        self.params.iter().find(|p| p.id == id)
    }

    /// The derived page of a built-in without declared pages (ADR 0047 decision 2.4): its first
    /// [`PAGE_SLOTS`] parameters in table order, named [`DERIVED_PAGE_NAME`]. Fewer fill from the
    /// left; a device with no parameters has none (and no page).
    pub fn derived_page(&self) -> impl Iterator<Item = &'static ParamInfo> + use<> {
        self.params.iter().take(PAGE_SLOTS)
    }
}

/// The host's transport at the start of a block, for tempo-synced plugins.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transport {
    pub playing: bool,
    pub recording: bool,
    /// Quarter notes per minute.
    pub tempo: f64,
    pub numerator: u32,
    pub denominator: u32,
    /// Timeline position.
    pub samples: i64,
    pub seconds: f64,
    pub quarters: f64,
    /// Start of the current bar, in quarter notes, and its number (0 for the first bar).
    pub bar_start: f64,
    pub bar: i64,
}

impl Transport {
    /// The transport `frames` samples (at `sample_rate`) into the block it describes, for a host that
    /// cuts one block into several native calls: a playing transport advances at its tempo (constant
    /// within a block, as the block's transport says), crossing bar lines of its meter; a stopped one
    /// stays where it is.
    pub fn advanced(&self, frames: usize, sample_rate: f64) -> Transport {
        if !self.playing || frames == 0 || !sample_rate.is_finite() || sample_rate <= 0.0 {
            return *self;
        }
        let n = frames as f64;
        let quarters = self.quarters + n * self.tempo / 60.0 / sample_rate;
        let bar_len = f64::from(self.numerator.max(1)) * 4.0 / f64::from(self.denominator.max(1));
        let (mut bar_start, mut bar) = (self.bar_start, self.bar);
        while quarters >= bar_start + bar_len {
            bar_start += bar_len;
            bar += 1;
        }
        Transport {
            samples: self.samples.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX)),
            seconds: self.seconds + n / sample_rate,
            quarters,
            bar_start,
            bar,
            ..*self
        }
    }
}

/// What a plug-in needs after a `process` call, as CLAP reports it (`clap_process_status`); hosts
/// of other formats derive it (VST3: from the tail). The mixer uses it to leave a plug-in
/// unprocessed while its input is silent and it has said that is fine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProcessStatus {
    /// Keep calling `process` every block.
    #[default]
    Continue,
    /// Keep calling `process` while its output is not quiet; once the input is silent and the
    /// last output was silent too, stop until an input is not silent.
    ContinueIfNotQuiet,
    /// After the input goes silent, keep calling for `tail_samples()` more samples (and while the
    /// output is still not silent), then stop until it returns.
    Tail,
    /// Stop calling `process` until an input sample is not exactly zero (or an event arrives);
    /// unlike the other statuses this has no quietness threshold (CLAP's "sleep until a non-zero input").
    Sleep,
}

/// An instrument's newest sounding voice as of the last block ([`Plugin::newest_voice`]): its key
/// and the Harmonics, Timbre and Morph (0..1) it rendered that block, after the modulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceShape {
    pub note: u8,
    pub harmonics: f32,
    pub timbre: f32,
    pub morph: f32,
}

/// The destination slots an instrument's modulation matrix publishes ([`Plugin::live_modulation`]):
/// the shared matrix's, Off included.
pub const MOD_SLOTS: usize = transit_instrument_core::matrix::NDST;

/// An instrument's live modulation as of the last block ([`Plugin::live_modulation`], #653): the
/// matrix's sum for each destination of its most recently triggered voice still sounding (held, or
/// in its release tail), in the matrix's units (1.0 is a 100% amount at full swing, which a panel
/// draws as the knob's whole travel, as its modulation ring does), now and the lowest and highest
/// it reached since the start of the last host block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveMod {
    /// Bit `d`: an active matrix row has destination `d`; only these slots carry a sum.
    pub dests: u32,
    pub now: [f32; MOD_SLOTS],
    pub lo: [f32; MOD_SLOTS],
    pub hi: [f32; MOD_SLOTS],
}

impl Default for LiveMod {
    fn default() -> Self {
        LiveMod { dests: 0, now: [0.0; MOD_SLOTS], lo: [0.0; MOD_SLOTS], hi: [0.0; MOD_SLOTS] }
    }
}

/// Pads a pad instrument publishes ([`Plugin::pad_activity`]): the Sampler's four banks of sixteen.
pub const PAD_SLOTS: usize = 64;

/// One pad's activity as a pad instrument publishes it ([`Plugin::pad_activity`]), packed in a
/// `u32` so a tap can carry it in one atomic: bits 0..8 the velocity of the pad's last admitted
/// trigger (0 before the first), bits 8..16 a count of its admitted triggers and bits 16..24 a count
/// of the times its choke group cut it (both wrapping). A panel compares the counts with the ones
/// it last saw, so a trigger or a cut between two frames is never missed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PadWord(pub u32);

impl PadWord {
    /// The velocity of the last admitted trigger.
    #[must_use]
    pub fn velocity(self) -> u8 {
        (self.0 & 0xFF) as u8
    }

    /// Admitted triggers so far (wrapping).
    #[must_use]
    pub fn hits(self) -> u8 {
        (self.0 >> 8 & 0xFF) as u8
    }

    /// Cuts by the pad's choke group so far (wrapping).
    #[must_use]
    pub fn chokes(self) -> u8 {
        (self.0 >> 16 & 0xFF) as u8
    }

    /// The word after an admitted trigger at `velocity`.
    #[must_use]
    pub fn hit(self, velocity: u8) -> PadWord {
        PadWord(u32::from(self.chokes()) << 16 | u32::from(self.hits().wrapping_add(1)) << 8 | u32::from(velocity.min(127)))
    }

    /// The word after a cut by the pad's choke group.
    #[must_use]
    pub fn choked(self) -> PadWord {
        PadWord(u32::from(self.chokes().wrapping_add(1)) << 16 | (self.0 & 0xFFFF))
    }
}

/// A band dynamics device's meter values for its last block ([`Plugin::band_meters`], ADR 0053
/// decision 6.2). Every value is finite and ≥ 0.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BandMeters {
    /// Per band (Low, Mid, High): the largest boost and the largest reduction applied in dB, the
    /// band's input peak and its output peak (linear, linked over channels).
    pub bands: [[f32; 4]; 3],
    /// The device's input peaks (before its Input gain) and output peaks (after its Output gain):
    /// `io[0]` in, `io[1]` out, each `[left, right]` (mono in both; more channels folded even/odd).
    pub io: [[f32; 2]; 2],
}

/// Voice places an instrument publishes ([`Plugin::voice_positions`]): the Sampler's voice count,
/// so every sounding voice has a slot.
pub const VOICE_SLOTS: usize = 64;

/// One sounding voice's place as an instrument publishes it ([`Plugin::voice_positions`]), packed
/// in a `u64` so a tap carries it in one atomic: bit 63 set, bits 48..63 the zone slot the voice
/// plays and bits 0..48 the whole source frame it reads next, in the source's own frames. Zero is
/// no voice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VoicePos(pub u64);

impl VoicePos {
    const SOUNDING: u64 = 1 << 63;
    const FRAME: u64 = (1 << 48) - 1;

    /// Zone slot `zone` (15 bits kept) at phase `phase` in source frames (floored; below 0 reads
    /// 0, past 2^48 - 1 frames reads that).
    #[must_use]
    pub fn new(zone: u16, phase: f64) -> VoicePos {
        // `as` saturates: NaN and negatives read 0.
        let frame = (phase.floor() as u64).min(Self::FRAME);
        VoicePos(Self::SOUNDING | u64::from(zone & 0x7FFF) << 48 | frame)
    }

    /// The zone slot and source frame, or `None` for no voice.
    #[must_use]
    pub fn get(self) -> Option<(u16, u64)> {
        (self.0 & Self::SOUNDING != 0).then_some(((self.0 >> 48 & 0x7FFF) as u16, self.0 & Self::FRAME))
    }
}

/// A time in milliseconds as Ableton and Logic print envelope and LFO times (#326): three
/// significant digits with at most two decimals, milliseconds below a second and seconds from it
/// (`0.00 ms` under 0.005 ms, `0.01 ms`, `0.50 ms`, `9.99 ms`, `35.0 ms`, `350 ms`, `1.00 s`,
/// `10.0 s`). The rounding comes first, so `999.6 ms` reads `1.00 s` and no readout grows past
/// three digits; the two-decimal cap is the smallest display step, so a leftover a hair above
/// zero (a drag that came back) reads `0.00 ms`.
pub fn time_text(ms: f32) -> String {
    let ms = f64::from(ms);
    if sig3(ms).abs() >= 1000.0 { format!("{} s", sig3_text(ms / 1000.0)) } else { format!("{} ms", sig3_text(ms)) }
}

/// `x` rounded to three significant digits.
fn sig3(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let scale = 10f64.powi(2 - x.abs().log10().floor() as i32);
    (x * scale).round() / scale
}

/// `x` printed with three significant digits and at most two decimals (`0.00` for anything that
/// rounds to zero there).
fn sig3_text(x: f64) -> String {
    const MAX_DECIMALS: i32 = 2;
    let r = sig3(x);
    let decimals = if r == 0.0 || !r.is_finite() { MAX_DECIMALS } else { (2 - r.abs().log10().floor() as i32).clamp(0, MAX_DECIMALS) };
    let scale = 10f64.powi(decimals);
    let q = (r * scale).round() / scale;
    if q == 0.0 {
        return format!("{:.2}", 0.0);
    }
    let decimals = decimals as usize;
    format!("{q:.decimals$}")
}

fn key_part(s: &[f32], start: usize) -> impl Iterator<Item = f32> + '_ {
    s.get(start..).unwrap_or(&[]).iter().copied()
}

/// Whether the built-in plug-in `id` reads a sidechain key ([`Plugin::process_with_key`]): the
/// detectors, and the Cross Modulator's second input (#200).
pub fn builtin_takes_key(id: &str) -> bool {
    id == plugins::dynamics::COMP_INFO.id || id == plugins::dynamics::GATE_INFO.id || id == plugins::modulator::MODULATOR_INFO.id
}

/// The factory preset a fresh insert of built-in `id` is (ADR 0053 decision 9's mechanism; #816): its
/// values are the parameter defaults, so a fresh insert is that preset with no preset load, and
/// `mix.insert` without `params` names it in the insert's `preset`. `Some("Neutral")` for Multiband
/// Dynamics (a new instance applies no dynamics; "Over the top" is a separate factory preset, never
/// applied on insert), `None` for every other device.
pub fn builtin_default_preset(id: &str) -> Option<&'static str> {
    (id == plugins::multiband::MULTIBAND_INFO.id).then_some("Neutral")
}

/// A device-specific check of one parameter write (ADR 0053 decision 2.4, "checked when set"): `Err`
/// with a message naming the limit when built-in `id` refuses `value` for `param` against the other
/// stored values in `params` (a missing value reads as its default). Only Multiband Dynamics checks
/// anything: Mid · High must stay at least one octave above Low · Mid. `Ok` for every other device and
/// parameter. Values are clamped into their ranges before the check, as the insert commands store them.
pub fn builtin_check_param(id: &str, params: &std::collections::BTreeMap<String, f32>, param: &str, value: f32) -> Result<(), String> {
    use plugins::multiband::MULTIBAND_INFO as MB;
    use transit_multiband_dynamics::{Control, SpacingError, check_spacing};
    if id != MB.id {
        return Ok(());
    }
    let stored = |key: &str| MB.param(key).map(|p| p.clamp(params.get(key).copied().unwrap_or(p.default)));
    let (which, low, high) = match param {
        "xover_low" => (Control::XoverLow, MB.param(param).map(|p| p.clamp(value)), stored("xover_high")),
        "xover_high" => (Control::XoverHigh, stored("xover_low"), MB.param(param).map(|p| p.clamp(value))),
        _ => return Ok(()),
    };
    let (Some(low), Some(high)) = (low, high) else { return Ok(()) };
    match check_spacing(which, low, high) {
        Ok(()) => Ok(()),
        Err(SpacingError::HighBelow(min)) => Err(format!("Mid · High must be at least {} Hz, one octave above Low · Mid", limit_text(min, true))),
        Err(SpacingError::LowAbove(max)) => Err(format!("Low · Mid must be at most {} Hz, one octave below Mid · High", limit_text(max, false))),
    }
}

/// A spacing limit in hertz as the refusal prints it: one decimal, rounded up for a minimum and down for
/// a maximum, so the printed value, typed back, is always accepted ("300.4", never "300" for a limit of
/// 300.4 Hz); a whole number drops its ".0".
fn limit_text(limit: f32, minimum: bool) -> String {
    let step = if minimum { 0.1 } else { -0.1 };
    let mut q = if minimum { (f64::from(limit) * 10.0).ceil() } else { (f64::from(limit) * 10.0).floor() } / 10.0;
    // The printed decimal is read back as an f32: step once more if that reading lands on the wrong side.
    for _ in 0..3 {
        let back = format!("{q:.1}").parse::<f32>().unwrap_or(limit);
        if (minimum && back >= limit) || (!minimum && back <= limit) {
            break;
        }
        q += step;
    }
    let text = format!("{q:.1}");
    text.strip_suffix(".0").map(str::to_string).unwrap_or(text)
}

/// Whether the built-in plug-in `id` reads its track's note stream ([`Plugin::reads_track_notes`]):
/// the Filter (#242). The compiler uses this to reserve a note carry only for readers.
pub fn builtin_reads_track_notes(id: &str) -> bool {
    id == plugins::filter::FILTER_INFO.id
}

/// Maps the key `src` onto the planar channels `dst` for `n` frames from frame `start` of `src`
/// (into `dst[..n]`): the same channels when the counts match, a mono key onto every channel, a
/// fold-down to the average when `dst` is mono, else channel k from `src[k % src.len()]`. An
/// empty key, or frames past its end, give silence. Never allocates.
pub fn map_key_channels(src: &[Vec<f32>], dst: &mut [Vec<f32>], start: usize, n: usize) {
    let ns = src.len();
    let nd = dst.len();
    for (c, d) in dst.iter_mut().enumerate() {
        let Some(d) = d.get_mut(..n) else { continue };
        match (ns, nd) {
            (0, _) => d.fill(0.0),
            (_, 1) if ns > 1 => {
                d.fill(0.0);
                for s in src {
                    for (x, y) in d.iter_mut().zip(key_part(s, start)) {
                        *x += y;
                    }
                }
                let g = 1.0 / ns as f32;
                d.iter_mut().for_each(|x| *x *= g);
            }
            _ => {
                d.fill(0.0);
                if let Some(s) = src.get(c % ns) {
                    for (x, y) in d.iter_mut().zip(key_part(s, start)) {
                        *x = y;
                    }
                }
            }
        }
    }
}

/// One audio output a plug-in declares beyond its main one (ADR 0068 decision 1.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDesc {
    /// Its index among the plug-in's declared output buses, the main one included (the main is 0).
    pub index: u32,
    /// The CLAP port's stable id; `None` for formats without one.
    pub id: Option<u32>,
    /// Its declared name.
    pub name: String,
    /// Its declared width.
    pub channels: u16,
}

/// A taken output's buffers for one call of [`Plugin::process_outputs`]: planned by the mix at plan
/// time (one planar buffer of the output's width and the plan's largest block), never resized on the
/// audio thread.
#[derive(Debug, Default)]
pub struct OutputTap {
    /// The declared output to write (an [`OutputDesc::index`]).
    pub index: u32,
    /// Its channels, each at least the block long.
    pub buf: Vec<Vec<f32>>,
}

/// The outputs the session routes from one instance (ADR 0068 decision 4.1), by declared index: bit
/// `i` is output bus `i`. The main bus (index 0) is never in it, and an index of 64 or more cannot be
/// (#298: a host takes the first 64 buses per direction, so a route past them stays disconnected).
/// A plain value: copied to the audio thread with no allocation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct OutputSet(u64);

impl OutputSet {
    /// No extra output routed.
    pub const NONE: OutputSet = OutputSet(0);

    /// The set of `indices`, leaving out the main bus (0) and every index past the first 64.
    pub fn from_indices(indices: impl IntoIterator<Item = u32>) -> OutputSet {
        OutputSet::from_bits(indices.into_iter().filter_map(|i| 1u64.checked_shl(i)).fold(0, |a, b| a | b))
    }

    /// The set of the bits of `bits`, the main bus's (bit 0) left out.
    #[must_use]
    pub const fn from_bits(bits: u64) -> OutputSet {
        OutputSet(bits & !1)
    }

    /// One bit per output bus index (bit 0 always clear).
    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// Whether output bus `index` is in the set.
    #[must_use]
    pub fn contains(self, index: u32) -> bool {
        1u64.checked_shl(index).is_some_and(|b| self.0 & b != 0)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Zeroes the first `frames` of every channel of every tap (the silence a skipped block writes).
/// Allocation-free.
pub fn silence_taps(taps: &mut [OutputTap], frames: usize) {
    for t in taps {
        for c in &mut t.buf {
            let n = frames.min(c.len());
            if let Some(c) = c.get_mut(..n) {
                c.fill(0.0);
            }
        }
    }
}

/// The INFO line a hosted plug-in's host writes each time it prepares (activates) the plug-in: the
/// most frames per call it was told, the sample rate, the processing mode (always realtime, offline
/// renders included) and the latency the plug-in then reports, so a log shows both.
#[must_use]
pub fn prepared_line(id: &str, max_block: usize, sample_rate: f64, latency: usize) -> String {
    format!("plug-in prepared: id={id} max_block={max_block} frames sample_rate={sample_rate} Hz mode=realtime latency={latency} samples")
}

/// A realtime audio processor or instrument.
///
/// Contract: `process` never allocates or panics. It processes `min(frames, io[c].len())` frames
/// of at most the channel count given to `prepare`; extra channels are left untouched.
/// Instruments replace the buffer contents with their output.
pub trait Plugin: Send {
    fn info(&self) -> &'static PluginInfo;
    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize);
    fn reset(&mut self);
    /// Completes preparation after applying stored parameters, before the first block. Stored
    /// values are initial state, not automation moves. The default uses reset's smoother snaps;
    /// a processor whose reset preserves restored state must still snap its parameter targets.
    /// Called only on a fresh built-in, on the control thread, never on a running instance.
    fn snap_initial_params(&mut self) {
        self.reset();
    }
    /// Service a non-rendering insert at a block boundary (bypassed or inactive). Same realtime
    /// contract as process: no allocation, deallocation, locks or waiting.
    fn service_idle_state(&mut self) {}
    /// Whether bypass may apply all block-start parameters. A state-capturing plug-in can
    /// opt out to preserve its buffer; the idle hook then applies only Freeze.
    fn idle_applies_all_parameters(&self) -> bool {
        true
    }
    /// Sets a parameter (clamped into range; NaN becomes the default). `false` if `id` is unknown.
    fn set_param(&mut self, id: &str, value: f32) -> bool;
    fn param(&self, id: &str) -> Option<f32>;
    /// In-place processing of `channels` planar buffers each `frames` long.
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize);
    /// [`Plugin::process`] with a sidechain key: planar buffers of the signal to detect on, in
    /// place of the plug-in's own input, aligned sample for sample with `io` and as many channels
    /// (the mix maps the key onto the strip's channels). The default ignores the key, which is
    /// what hosted plug-ins do until their hosts wire an auxiliary input.
    fn process_with_key(&mut self, io: &mut [Vec<f32>], _key: &[Vec<f32>], frames: usize) {
        self.process(io, frames);
    }
    /// Whether the plug-in has a sidechain input that [`Plugin::process_with_key`] feeds. Built-in
    /// detectors and hosted plug-ins that declare an auxiliary input say so; the default is no.
    fn has_key_input(&self) -> bool {
        false
    }
    /// The plug-in's declared audio outputs beyond the main one (ADR 0068 decision 2.3), in the
    /// format's order, each with its key, name and width. Asked on the control thread (it
    /// allocates), after the instance is prepared and its saved state restored, so the routes are
    /// resolved against the layout it will play (decision 4.5). The default, and every built-in:
    /// none.
    fn outputs(&self) -> Vec<OutputDesc> {
        Vec::new()
    }
    /// The live list behind [`Plugin::outputs`] when the format's list can change after creation (a
    /// re-preparation, a layout change the plug-in asks for): the host side that shows the outputs
    /// follows it instead of the list read once at creation. `None` (the default, every built-in):
    /// the list read at creation stays true.
    fn declared_outputs(&self) -> Option<std::sync::Arc<DeclaredOutputs>> {
        None
    }
    /// [`Plugin::process`] that also writes the taken outputs (ADR 0068 decision 2.3): each tap's
    /// buffers receive the declared output `tap.index`, `frames` samples per channel, in the same
    /// call as the main output in `io`. Every tap is written every call: a host that skips the
    /// block (parked, busy, inactive, failed, contained) writes silence into every tap, as it does
    /// into the main output. Same real-time contract as `process`. The default processes the main
    /// output and silences every tap (a plug-in that declares no outputs is never given one).
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [OutputTap], frames: usize) {
        self.process(io, frames);
        silence_taps(taps, frames);
    }
    /// The outputs the session routes from this instance (ADR 0068 decision 4.1): every output some
    /// track's route names and resolves to this instance, whatever that track's state (connected,
    /// frozen, inactive, muted), which may hold more than the taps a block is given. A format that
    /// activates its outputs (VST3) keeps exactly these active beside its main and sidechain buses,
    /// and applies a changed set by re-preparing the instance on its main thread (decision 4.2),
    /// silent meanwhile. Called before `prepare` when the instance is made, so its first preparation
    /// already has the set and no re-preparation follows (decision 4.5), and at the start of every
    /// block the mix renders the instance's slot. Same real-time contract as `process`: an unchanged
    /// set costs a comparison. The default, every built-in and CLAP (whose ports stay active,
    /// decision 4.3): nothing.
    fn route_outputs(&mut self, outputs: OutputSet) {
        let _ = outputs;
    }
    /// Processing latency in samples (for delay compensation).
    fn latency(&self) -> usize {
        0
    }
    /// The most frames one `process` call may carry, as the last `prepare` told a hosted plug-in
    /// (its host splits a longer call, counting it). The engine never renders a longer block for
    /// it; the plug-in host's proxy asserts that in debug builds. `None` (the default): no such
    /// limit is enforced here (built-ins take any block up to their `prepare`).
    fn prepared_max_block(&self) -> Option<usize> {
        None
    }
    /// How long the output keeps ringing after the input stops, in samples.
    fn tail_samples(&self) -> usize {
        0
    }
    /// What the plug-in said after its last `process` call (see [`ProcessStatus`]). Built-ins keep
    /// the default: always processed.
    fn process_status(&self) -> ProcessStatus {
        ProcessStatus::Continue
    }
    /// Told before `process`: every audio input of the next block is silent (VST3 hosts pass this
    /// on as the bus silence flags). The default ignores it.
    fn set_input_silent(&mut self, _silent: bool) {}
    /// True while parameter values given to the plug-in have not reached it yet: a host that
    /// skipped its last `process` call (the instance busy on its main thread, inactive, a block of
    /// no frames) or held values back for room keeps them for the next block it runs (#78). Read
    /// after `process`: the mix keeps a suspended insert awake until this is false, so a queued
    /// value never waits for the input or the automation lane to change. The default: none.
    fn params_pending(&self) -> bool {
        false
    }
    /// How many `process` slices the plug-in itself reported as failed so far (a CLAP plug-in's
    /// `CLAP_PROCESS_ERROR`, #284). Its host puts each out as silence; the mix reports a change
    /// so the error is visible. Read after `process`, on the audio thread. The default: none.
    fn process_errors(&self) -> u64 {
        0
    }
    /// Effect inserts that analyze their input on the UI thread (the Tuner, #266): the mix then
    /// gives the instance a sample tap (`transit_mix::SampleTap`), a ring of its input the panel
    /// reads while it is open. Asked once, when the instance is made. The default: no tap.
    fn wants_sample_tap(&self) -> bool {
        false
    }
    /// Gain reduction in dB for metering (a non-negative amount); 0 for non-dynamics plugins.
    fn gain_reduction_db(&self) -> f32 {
        0.0
    }
    /// Dynamics plug-ins that draw an operating point (the Compressor's, #326): the level in dB
    /// its detector measured over the last block (the block's peak of what the detector saw: the
    /// external key when one is given, after the sidechain filter), or `None` with no detector.
    /// Read after `process`, on the audio thread, so it must be cheap and allocation-free. The
    /// default: none.
    fn detector_level_db(&self) -> Option<f32> {
        None
    }
    /// Instruments with voices: which sound, for a panel's activity lights. Bit `i`: voice `i`
    /// sounds (a key holds it or its release tail plays); bit `16 + i`: a key holds it. Read after
    /// `process`, on the audio thread, so it must be cheap and allocation-free. The default: none.
    fn voice_activity(&self) -> u32 {
        0
    }
    /// Instruments that draw their voice's shape (the Macro Oscillator's well, #326): the newest
    /// voice a key holds, with the values it rendered the last block, or `None` when no key holds
    /// one. Read after `process`, on the audio thread, so it must be cheap and allocation-free.
    /// The default: none.
    fn newest_voice(&self) -> Option<VoiceShape> {
        None
    }
    /// Instruments with a modulation matrix (the knob markers of the Macro Oscillator's panel,
    /// #653): the matrix sums of the most recently triggered voice still sounding, as of the last
    /// block, into `out` ([`LiveMod`]); `false` when no voice sounds or no matrix row is active.
    /// Read after `process`, on the audio thread, so it must be cheap and allocation-free, and it
    /// never changes what the instrument plays. The default: none.
    fn live_modulation(&self, _out: &mut LiveMod) -> bool {
        false
    }
    /// Pad instruments (the Sampler's core path, #326): each pad's [`PadWord`] (its admitted
    /// triggers with the last velocity, and its cuts by a choke group) into `out`, indexed by pad
    /// (bank A is 0..16); `false` when the instrument has no pads. Read after `process`, on the
    /// audio thread, so it must be cheap and allocation-free. The default: no pads.
    fn pad_activity(&self, _out: &mut [u32; PAD_SLOTS]) -> bool {
        false
    }
    /// Band dynamics devices (Multiband Dynamics, ADR 0053 decision 6.2): the last block's
    /// [`BandMeters`] into `out`; `false` when the plug-in has none. Read after `process`, on the
    /// audio thread, so it must be cheap and allocation-free. The default: none.
    fn band_meters(&self, _out: &mut BandMeters) -> bool {
        false
    }
    /// Sample instruments (the Sampler's core path, #470): where each sounding voice reads, as a
    /// [`VoicePos`] each from `out[0]`, after the last block; returns how many it wrote. Read
    /// after `process`, on the audio thread, so it must be cheap and allocation-free, and it never
    /// changes what the instrument plays. The default: none.
    fn voice_positions(&self, _out: &mut [u64; VOICE_SLOTS]) -> usize {
        0
    }
    /// Test seam (feature `testing`, issue #210; ADR 0029, amendment for #742, section 12): writes
    /// the plug-in's state record (whatever a later block's output depends on: detector envelopes,
    /// filter memories, delay-line contents and write positions) into `w`, so a test can compare
    /// two renders' state at a block boundary. A record [`Plugin::print_complete`] declares
    /// complete is two children, the configuration and the state
    /// ([`transit_state_record::Writer::record`]); a partial one writes the state it reads. The
    /// default writes no state. Never called on the audio path.
    #[cfg(feature = "testing")]
    fn fingerprint(&self, _w: &mut transit_state_record::Writer<'_>) {}
    /// Test seam (feature `testing`, #742): the registry entry declares its record complete
    /// (section 12: every piece of state that can influence a later output sample is encoded,
    /// behind a reviewed inventory and the transplant witnesses). The same for every
    /// configuration, parameter set and point in an instance's life. The default: not complete.
    #[cfg(feature = "testing")]
    fn print_complete(&self) -> bool {
        false
    }
    /// Test seam (feature `testing`, #742): sets the state from a record [`Plugin::fingerprint`]
    /// wrote, consuming every word; `false` on any mismatch (section 12). An entry that declares
    /// completeness implements it. The default: refused.
    #[cfg(feature = "testing")]
    fn restore_print(&mut self, _r: &mut transit_state_record::Reader<'_>) -> bool {
        false
    }
    /// Test seam (feature `testing`): a built-in instrument starts (or stops) logging what it is
    /// handed (every event with the frame it took effect at, its offset and what it is to the
    /// ownership ledger) and its semantic state after each call (held keys, keys the pedal keeps,
    /// the pedal), frames counted from here. The default logs nothing. Allocates while on.
    #[cfg(feature = "testing")]
    fn observe_delivery(&mut self, _on: bool) {}
    /// Test seam (feature `testing`): the log [`Plugin::observe_delivery`] keeps, emptied.
    #[cfg(feature = "testing")]
    fn delivery_log(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// The transport for the next block, given before `process`.
    fn set_transport(&mut self, _transport: &Transport) {}
    /// Instruments: note events at sample offsets within the next block.
    fn note_on(&mut self, _offset: usize, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _offset: usize, _note: u8) {}
    /// Instruments: any other MIDI 1.0 channel message (control change, pitch bend, pressure,
    /// program change) at a sample offset within the next block.
    fn midi(&mut self, _offset: usize, _msg: [u8; 3]) {}
    fn all_notes_off(&mut self) {}
    /// Effect inserts: true when the insert reads its track's note stream (ADR 0038, #242). The
    /// mix then gives it, through [`Plugin::event`] before each `process`, every note-on, note-off,
    /// sustain pedal and all-notes-off its track's instrument accepted in the block, at the same
    /// offsets (after the MIDI effect slot, ADR 0036), and calls [`Plugin::all_notes_off`] for each
    /// block it skips the insert (bypassed, inactive, failed), and before its first block after the
    /// instrument instance changes or is removed. Readers must release every held or sustained
    /// note on that call, preserving release tails. A read-only view: nothing the insert
    /// does reaches the instrument. Inserts on a track without an instrument get nothing. The
    /// default (hosted plug-ins, every other built-in) is no.
    fn reads_track_notes(&self) -> bool {
        false
    }
    /// Instruments: true when the instrument reads its rack's eight macros (ADR 0034) as
    /// modulation sources (the Macro Oscillator's matrix, #243). The mix then calls
    /// [`Plugin::set_rack_macros`] before each `process` while the track is a rack member. The
    /// default (hosted plug-ins, every other built-in) is no.
    fn reads_rack_macros(&self) -> bool {
        false
    }
    /// The rack's eight macro values (0..1) for the next block: the knob, or its lane's value at
    /// the block start while the lane rules it. Only called when [`Plugin::reads_rack_macros`].
    fn set_rack_macros(&mut self, _values: &[f32; 8]) {}
    /// Instruments: one event at a sample offset within the next block, on a MIDI 1.0 channel
    /// and with the host's voice id (see [`event::PluginEvent`]). `false` only when the
    /// plug-in's own queue refused it (the mix counts it). The default maps the event onto
    /// [`Plugin::note_on`], [`Plugin::note_off`] and [`Plugin::midi`] on channel 0, dropping
    /// the channel and the id: a plug-in that does not override it is a single-channel one.
    fn event(&mut self, offset: u32, ev: &event::PluginEvent) -> bool {
        let at = offset as usize;
        match ev.message {
            event::Message::NoteOn { key, velocity, .. } => self.note_on(at, key.min(127), velocity.min(127)),
            event::Message::NoteOff { key, .. } => self.note_off(at, key.min(127)),
            m => {
                for msg in m.midi1(0).into_iter().flatten() {
                    self.midi(at, msg);
                }
            }
        }
        true
    }
    /// Sets a parameter at a sample offset within the next block. `false` if `id` is unknown or
    /// the plug-in's queue refused the point. The default applies it at the block start
    /// ([`Plugin::set_param`]); hosts that pass timed points override it.
    fn set_param_at(&mut self, _offset: u32, id: &str, value: f32) -> bool {
        self.set_param(id, value)
    }
    /// Whether [`Plugin::set_param_at`] delivers a point at its offset (the VST3 and CLAP hosts)
    /// rather than at the block start (the default). The mix sends automation breakpoints inside
    /// a block only to plug-ins that say so.
    fn sample_accurate_params(&self) -> bool {
        false
    }
    /// The built-in Sampler's patch seam (ADR 0041): switches the instance to its core path, with
    /// the voices' random state from `seed`, and returns the control side of its patch handoff (a
    /// prepared multi-source bank). `None` for every other plugin. Control side only, before the instance first processes: it allocates.
    fn enable_sampler_core(&mut self, _seed: u32) -> Option<plugins::sampler::Publisher> {
        None
    }
    /// The plugin's complete internal state as an opaque blob (third-party plugins), as its
    /// [`Plugin::state_reader`] reads it. `None` when the plugin has no state beyond its
    /// parameters (built-ins) or the plugin refused. May allocate: never call it in steady-state
    /// audio processing.
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.state_reader()?.save_state()
    }
    /// Restores a blob from [`Plugin::save_state`]. `false` if unsupported or the plugin rejected
    /// it (the plugin keeps working with its previous state). The data is hostile input.
    fn load_state(&mut self, _data: &[u8]) -> bool {
        false
    }
    /// Opens the plugin's own editor window (GUI). Main (UI) thread only.
    fn open_editor(&mut self) -> Result<(), String> {
        Err("no editor".into())
    }
    /// Closes the editor opened with [`Plugin::open_editor`] (no-op when none is open).
    fn close_editor(&mut self) {}
    /// A handle to this instance's editor that can be used on the UI thread while the instance
    /// itself is processing on the audio thread (`None` when the plugin has no editor). The
    /// handle stays valid after the instance is dropped (its calls then do nothing).
    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        None
    }
    /// Reads this instance's state from the UI thread (`None` when it has no state of its own).
    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        None
    }
    /// Hosted plug-ins with a note output (ADR 0064, decision 3): the configured instance's first
    /// readable note output and how many it declares. The default: none.
    fn note_output(&self) -> Option<hosted_out::NoteOutputInfo> {
        None
    }
    /// Hands the last block's note output events to `out` in write order (until it returns
    /// false), clears them, and returns the report of that block's native calls (ADR 0064,
    /// decisions 3 and 6). Audio thread, after `process`; no allocation. The default: nothing.
    fn take_note_output(&mut self, _out: &mut dyn FnMut(hosted_out::HostedOut) -> bool) -> hosted_out::CallReport {
        hosted_out::CallReport::default()
    }
    /// Whether the plug-in refused its last activation (a hosted plug-in: VST3 `setActive` or
    /// `setupProcessing` failed, CLAP `activate` returned false, or the host refused its port
    /// layout before activating it): it stays inactive and its slot silent until an activation
    /// succeeds. A host-side flag read after [`Plugin::prepare`], on any thread (no native call);
    /// an offline render reports it (ADR 0018 amendment E.4). The default: never refused.
    fn refused_activation(&self) -> bool {
        false
    }
    /// The flag [`Plugin::refused_activation`] reads, shared, so a holder that does not hold the
    /// instance (the slot's display, while the instance is in a render plan) follows every later
    /// activation result too: a restart or reactivation that is refused sets it, one that succeeds
    /// clears it. `None` (the default): the plug-in has no such flag; read
    /// [`Plugin::refused_activation`] once instead.
    fn activation_refusal(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }
    /// The instance's lifecycle generation and whether it is active (ADR 0064, decision 6). Two
    /// atomic reads, not one snapshot: the generation can be an activation older than the flag.
    /// The generation each native call ran under is in [`Plugin::take_note_output`]'s report,
    /// read under the instance's lock: that report is authoritative. The default: generation 0,
    /// inactive.
    fn lifecycle(&self) -> hosted_out::Lifecycle {
        hosted_out::Lifecycle::default()
    }
    /// A hosted MIDI effect stage's reset before its next actual processing call (ADR 0064,
    /// decision 6). The default calls [`Plugin::reset`]. VST3 overrides it: today's `reset`, then
    /// `setProcessing(false)` and `setProcessing(true)` before the next `process`, the `false`
    /// left out when the processor is not in the processing state (`setProcessing(true)` still
    /// precedes `process`).
    fn restart_processing(&mut self) {
        self.reset();
    }
    /// Hosted plug-ins: collect the note output for [`Plugin::take_note_output`] (ADR 0064,
    /// decision 3) from the next activation (`prepare` or a restart) on. Off by default: an
    /// instance that never enabled collection allocates no event buffer, its host activates no
    /// event output bus, and the plug-in's output events are answered as before note output was
    /// read. Turning it off after it was on applies from the next activation too, but keeps the
    /// storage already reserved, and VST3 does not explicitly deactivate event output bus 0 (it
    /// stops activating it at the next configuration). Only a host that will run the plug-in as
    /// a MIDI effect stage turns it on, on the control thread, before `prepare` (it allocates the
    /// event buffer). The default does nothing.
    fn collect_note_output(&mut self, _on: bool) {}
    /// Hosted plug-ins (ADR 0018, amendment section E.3): marks the instance **offline**, an
    /// instance an offline render processes. From then on the main thread's live servicing (the
    /// plug-in host's ticks, the live-instance walks, editor idles) never services it; the returned
    /// handle answers its main-thread requests when the render asks, without a park handshake and
    /// without faded silence. Called once, on the instance's main thread, in the job that made it
    /// (the plug-in host's offline adoption); `None` off that thread. The default (built-ins,
    /// which ask nothing of a main thread): `None`.
    fn offline_service(&mut self) -> Option<Box<dyn offline_service::OfflineService>> {
        None
    }
    /// Whether the instance has asked for main-thread work not answered yet (a CLAP restart,
    /// callback or parameter rescan; a VST3 `restartComponent`). An offline render reads it between
    /// two slices (ADR 0018, amendment section E.3) and, when it is set, processes nothing more
    /// until the plug-in main thread has serviced the instance. Atomic reads only; any thread. The
    /// default: never.
    fn main_thread_requests_pending(&self) -> bool {
        false
    }
}

/// A plugin's editor (GUI), driven from the main (UI) thread. Obtained from
/// [`Plugin::editor`]; the plugin instance may meanwhile run on the audio thread (plugin formats
/// allow GUI calls on the main thread concurrently with processing on the audio thread).
pub trait PluginEditor: Send {
    /// Whether this handle offers a GUI. A controller-only handle still needs `idle` and
    /// parameter servicing; hosts must not discard it just because it has no window.
    fn has_gui(&self) -> bool {
        true
    }
    /// Opens (or raises) the editor window. Main thread only; an error says why it can't.
    fn open(&mut self) -> Result<(), String>;
    /// Closes the editor window.
    fn close(&mut self);
    fn is_open(&self) -> bool;
    /// Call every UI frame while open: services the plugin's GUI requests, notices a window the
    /// user closed, and returns parameter edits made in the editor as `(param id, value)` in
    /// SoundCraft units (ids and ranges of [`PluginInfo::params`]).
    fn idle(&mut self) -> Vec<(String, f32)>;
    /// Tells the editor that a parameter changed elsewhere (generic editor, automation), so the
    /// GUI shows it. Values are in SoundCraft units.
    fn set_param(&mut self, _id: &str, _value: f32) {}
    /// Why an earlier [`PluginEditor::open`] that was accepted failed later, once (an editor
    /// driven on another thread opens asynchronously, ADR 0018). `None` for editors that open
    /// at once (the default) or when nothing failed.
    fn take_error(&mut self) -> Option<String> {
        None
    }
    /// What the header strip above the plug-in's UI shows (issue #68). Editors whose window has
    /// no header (floating windows, macOS) ignore it (the default).
    fn set_header(&mut self, _header: &EditorHeader) {}
    /// What the user did in the header strip since the last call, in order (the default: none).
    fn take_header_actions(&mut self) -> Vec<HeaderAction> {
        Vec::new()
    }
    /// Whether the open editor asks to be closed and opened again, once (issue #153: a Scale setting
    /// from the last [`PluginEditor::set_header`] that the open window can take only by being made
    /// again, such as turning the Windows stretch on or off). The plug-in host thread asks right
    /// after `set_header` and then runs this editor's [`PluginEditor::close`] and
    /// [`PluginEditor::open_again`]. The default: never.
    fn take_reopen(&mut self) -> bool {
        false
    }
    /// The open of a reopen (issue #153): called only right after the host itself closed this
    /// editor for [`PluginEditor::take_reopen`], never for the user's open. It opens the editor as
    /// [`PluginEditor::open`] does, except that parameter edits still queued (reported before the
    /// close or during it) are kept for the next [`PluginEditor::idle`] to report, also when this
    /// open fails; `open` may drop them as stale. Reports the new editor makes synchronously on
    /// this thread inside this call are its initialization, not edits: they are dropped and never
    /// replace a queued edit. What a plug-in reports after this returns, or from another thread,
    /// is handled as after the user's open (each format documents its case). The default calls
    /// `open`.
    fn open_again(&mut self) -> Result<(), String> {
        self.open()
    }
    /// `Err(reason)` while the editor cannot be driven now (its plug-in host thread is not
    /// responding, ADR 0018): the header shows its controls disabled with the reason. Editors
    /// driven on the calling thread are always available (the default).
    fn available(&self) -> Result<(), String> {
        Ok(())
    }
    /// How long an accepted [`PluginEditor::open`] has been on its way, while it is (issue #67:
    /// the editor of a heavy instrument takes seconds). `None` for editors that open at once
    /// (the default) or when no open is pending.
    fn opening_for(&self) -> Option<std::time::Duration> {
        None
    }
    /// What the last accepted open took, once it finished (the default: nothing to report).
    fn take_open_report(&mut self) -> Option<EditorOpenReport> {
        None
    }
    /// Brings the open editor's window above the others without taking the keyboard focus:
    /// selecting its plug-in in the device chain or the mixer (issue #173). Sent, never waited
    /// for, where the editor lives on another thread. The default does nothing.
    fn raise(&mut self) {}
    /// The editor window's state as its thread last reported it (issue #173); `None` where the
    /// host does not track its window (the default).
    fn window_state(&self) -> Option<EditorWindowState> {
        None
    }
    /// Whether the plug-in said its own state changed since the last call (CLAP
    /// `clap_host_state.mark_dirty`, VST3 `IComponentHandler2::setDirty(true)`): something the
    /// session cannot see in its parameters, such as a patch or a sample loaded in the plug-in's
    /// own browser (issue #574). Taking it clears it. Read on every idle, open or not. The
    /// default (a plug-in or host with no such notice) never reports a change.
    fn take_state_changed(&mut self) -> bool {
        false
    }
}

/// What the UI asks of every plug-in editor window when its main window changes (issue #173, ADR
/// 0030): posted to each plug-in host thread, applied there to its own windows, never waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorWindowRequest {
    /// The main window was minimized: hide the shown editors and remember them.
    Park,
    /// The main window was restored: show the remembered editors in their places, unactivated.
    Unpark,
    /// The main window was activated: bring the shown editors above it, unactivated.
    Front,
    /// Editors follow the main window in the tool-window style (true), or keep their own taskbar
    /// button and are not grouped (false: the behavior before #173).
    Follow(bool),
}

/// A plug-in editor window's state (issue #173), for `ui.inspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorWindowState {
    /// On screen.
    Shown,
    /// Hidden with the minimized main window; it comes back with it.
    Parked,
    /// Minimized on its own.
    Minimized,
    /// Closed by the user (its editor is being torn down).
    Hidden,
}

/// What an editor open took, from the request to the window being up (issue #67).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorOpenReport {
    /// The request waited for the editor's thread this long before it ran.
    pub queued: std::time::Duration,
    /// The window was created and the plug-in attached (the editor's own `open`) in this long.
    pub opening: std::time::Duration,
}

impl EditorOpenReport {
    /// Request to window.
    #[must_use]
    pub fn total(self) -> std::time::Duration {
        self.queued + self.opening
    }
}

/// Reads a plugin's state on the main (UI) thread while the instance processes on the audio
/// thread, as plugin formats allow. Obtained from [`Plugin::state_reader`]; closures are readers.
pub trait PluginStateReader: Send {
    /// What [`Plugin::save_state`] would return; `None` once the instance is gone.
    fn save_state(&mut self) -> Option<Vec<u8>>;
    /// [`Self::save_state`] for a save that must not hang on a plug-in that cannot answer:
    /// `Err(StateBusy)` at once when the plug-in's thread is stuck, and after at most `busy` while
    /// that thread is held by a modal dialog (a long window-message dispatch); the caller then
    /// keeps the state it stored before. A plug-in that is answering, however slowly, is waited
    /// for as [`Self::save_state`] waits. Readers that answer at once (the default) ignore `busy`.
    fn save_state_within(&mut self, busy: std::time::Duration) -> Result<Option<Vec<u8>>, StateBusy> {
        let _ = busy;
        Ok(self.save_state())
    }
    /// `Err(reason)` while the plug-in cannot be reached: its host thread is stuck past the
    /// watchdog budget or was given up on (#213). The default answers at once.
    fn available(&self) -> Result<(), String> {
        Ok(())
    }
    /// Loads a state blob (as [`Self::save_state`] returns) into the live instance while it
    /// processes, on the thread that may call the plug-in's state interface, as plug-in formats
    /// allow (a user preset, issue #68). `Some(values)`: the parameter values the plug-in reports
    /// after the load; `None`: unsupported or refused (the plug-in keeps its previous state). The
    /// data is hostile input. The default supports no live load.
    fn load_state(&mut self, _data: &[u8]) -> Option<LoadedValues> {
        None
    }
    /// [`Self::save_state`] without blocking the caller: poll the job once per frame. The default
    /// reads at once.
    fn begin_save(&mut self) -> StateJob<Option<Vec<u8>>> {
        StateJob::ready(self.save_state())
    }
    /// [`Self::load_state`] without blocking the caller. The default loads at once.
    fn begin_load(&mut self, data: Vec<u8>) -> StateJob<Option<LoadedValues>> {
        StateJob::ready(self.load_state(&data))
    }
    /// [`PluginEditor::take_state_changed`] through the state handle, for a plug-in that has no
    /// editor handle (a CLAP plug-in without the gui extension, issue #574). Taking it clears it;
    /// an instance with both handles may report through either. The default never reports.
    fn take_state_changed(&mut self) -> bool {
        false
    }
}

/// A state read that did not return in time ([`PluginStateReader::save_state_within`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateBusy;

impl<F: FnMut() -> Option<Vec<u8>> + Send> PluginStateReader for F {
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self()
    }
}

/// Recorded audio a sample-playing instrument reads: planar `f32` at its own sample rate (the
/// instrument converts rates as it plays). Implementations must be cheap to read from the audio
/// thread: no locks, no I/O.
pub trait SampleSource: Send + Sync {
    /// Sample rate of the audio in Hz.
    fn sample_rate(&self) -> f32;
    fn num_channels(&self) -> usize;
    /// One channel's frames (`None` past the last channel).
    fn channel(&self, ch: usize) -> Option<&[f32]>;
    /// Frames per channel (the shortest channel, so every index below it is readable).
    fn frames(&self) -> usize {
        (0..self.num_channels()).filter_map(|c| self.channel(c)).map(<[f32]>::len).min().unwrap_or(0)
    }
}

/// A sample held in memory (tests, generated audio).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SampleBuffer {
    pub sample_rate: f32,
    pub channels: Vec<Vec<f32>>,
}

impl SampleSource for SampleBuffer {
    fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
    fn num_channels(&self) -> usize {
        self.channels.len()
    }
    fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.channels.get(ch).map(Vec::as_slice)
    }
}

/// The plugin registry.
pub fn plugins() -> &'static [&'static PluginInfo] {
    plugins::REGISTRY
}

/// Creates a plugin by id, prepared for 48 kHz stereo with 1024-frame blocks.
/// Hosts should call `prepare` again with their real settings.
pub fn create(id: &str) -> Option<Box<dyn Plugin>> {
    let mut p = plugins::instantiate(id)?;
    p.prepare(48_000.0, 1024, 2);
    Some(p)
}

/// Looks up a plugin description by id.
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    plugins::REGISTRY.iter().copied().find(|i| i.id == id)
}

/// Whether the plugin `id` asks for a sample tap ([`Plugin::wants_sample_tap`]) without making an
/// instance, for the plan's byte count. A test keeps it equal to what every registered plugin says.
pub fn wants_sample_tap(id: &str) -> bool {
    id == plugins::tuner::TUNER_INFO.id
}

/// Whether a plugin makes sound instead of processing its input (it ignores the input).
pub fn is_generator(id: &str) -> bool {
    id == "signal_generator"
}

/// Silence floor used by the dB helpers.
pub const MIN_DB: f32 = -144.0;

/// Converts decibels to linear gain. Anything at or below -144 dB (or NaN) is silence.
pub fn db_to_gain(db: f32) -> f32 {
    if db.is_nan() || db <= MIN_DB { 0.0 } else { 10f32.powf(db.min(200.0) / 20.0) }
}

/// Converts linear gain (sign ignored) to decibels, floored at -144 dB.
pub fn gain_to_db(g: f32) -> f32 {
    let a = g.abs();
    if a.is_nan() {
        return MIN_DB;
    }
    if a.is_infinite() {
        return f32::MAX;
    }
    (20.0 * a.log10()).max(MIN_DB)
}

/// MIDI note number to frequency in Hz (equal temperament, A4 = note 69 = 440 Hz).
pub fn midi_to_hz(note: f64) -> f64 {
    440.0 * 2f64.powf((note - 69.0) / 12.0)
}

#[cfg(test)]
mod trait_default_tests {
    use super::*;

    #[test]
    fn built_ins_have_no_state_or_editor() {
        for info in plugins() {
            let mut p = create(info.id).unwrap();
            assert!(p.save_state().is_none(), "{}", info.id);
            assert!(!p.load_state(b"anything"), "{}", info.id);
            assert!(p.open_editor().is_err(), "{}", info.id);
            p.close_editor();
            assert!(p.editor().is_none(), "{}", info.id);
        }
    }

    /// ADR 0064, decision 3: the note output seam changes nothing for a plug-in that does not
    /// override it, and the stage's reset defaults to `reset`.
    #[test]
    fn the_note_output_defaults_hand_nothing_and_the_stage_reset_is_reset() {
        for info in plugins() {
            let mut p = create(info.id).unwrap();
            assert_eq!(p.note_output(), None, "{}", info.id);
            let mut handed = 0;
            let r = p.take_note_output(&mut |_| {
                handed += 1;
                true
            });
            assert_eq!((handed, r), (0, hosted_out::CallReport::default()), "{}", info.id);
            assert_eq!(p.lifecycle(), hosted_out::Lifecycle { generation: 0, active: false }, "{}", info.id);
        }
        struct Counting(u32);
        impl Plugin for Counting {
            fn info(&self) -> &'static PluginInfo {
                plugins()[0]
            }
            fn prepare(&mut self, _: f32, _: usize, _: usize) {}
            fn reset(&mut self) {
                self.0 += 1;
            }
            fn set_param(&mut self, _: &str, _: f32) -> bool {
                false
            }
            fn param(&self, _: &str) -> Option<f32> {
                None
            }
            fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
        }
        let mut c = Counting(0);
        c.restart_processing();
        assert_eq!(c.0, 1, "the default stage reset is one `reset`");
    }

    #[test]
    fn process_status_defaults_to_continue() {
        struct Fake;
        impl Plugin for Fake {
            fn info(&self) -> &'static PluginInfo {
                plugins()[0]
            }
            fn prepare(&mut self, _: f32, _: usize, _: usize) {}
            fn reset(&mut self) {}
            fn set_param(&mut self, _: &str, _: f32) -> bool {
                false
            }
            fn param(&self, _: &str) -> Option<f32> {
                None
            }
            fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
        }
        assert_eq!(ProcessStatus::default(), ProcessStatus::Continue);
        let mut p = Fake;
        p.set_input_silent(true);
        assert_eq!(p.process_status(), ProcessStatus::Continue);
    }

    /// ADR 0068 decision 4.1 and #298: the main bus and every index past the first 64 are never in
    /// a routed set.
    #[test]
    fn an_output_set_holds_no_main_bus_and_nothing_past_sixty_four() {
        let s = OutputSet::from_indices([0, 1, 3, 63, 64, 1000]);
        assert_eq!(s.bits(), (1 << 1) | (1 << 3) | (1 << 63));
        assert!(!s.contains(0) && s.contains(1) && !s.contains(2) && s.contains(63) && !s.contains(64));
        assert_eq!(OutputSet::from_bits(1), OutputSet::NONE);
        assert!(OutputSet::default().is_empty());
    }

    #[test]
    fn sample_buffer_frames_is_the_shortest_channel() {
        let s = SampleBuffer { sample_rate: 44_100.0, channels: vec![vec![0.0; 10], vec![0.0; 7]] };
        assert_eq!(s.frames(), 7);
        assert_eq!(SampleBuffer::default().frames(), 0);
    }
}
