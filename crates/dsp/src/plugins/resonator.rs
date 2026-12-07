//! Resonator: transit's resonator (`transit-resonator`, ADR 0033, #198), a Rust port of Émilie
//! Gillet's MIT-licensed eurorack firmware (six physical-modeling models), played from MIDI as an
//! instrument.
//!
//! - Voices: the firmware's own rotation is the allocator. Each MIDI note-on is a strum: the part's
//!   next voice takes the note and its internal exciter strikes it (polyphony 1, 2 or 4, as the
//!   module's panel offers; the voices ring on together and a new strum takes the next one in
//!   turn). The firmware takes one strum per 24-frame block, so notes that arrive in the same block
//!   (a chord) strum on consecutive blocks, 0.5 ms apart, in arrival order, as a fast strum.
//! - The resonator has no gate: with the shaper off a note-off does not stop a ringing voice and
//!   the sustain pedal does nothing to it (the damping decides how long a strum rings). Velocity is
//!   the accent: it
//!   darkens Brightness by `accent · (1 − velocity)` of its value from that strum on, the way a
//!   velocity CV patched into the module's brightness input with the strum would (at full velocity,
//!   or Accent 0, Brightness is the knob). The chord of the Chord Strings model follows Structure,
//!   as the module's CV scaler picks it (without its hysteresis).
//! - Pitch: a note-on's key is the voice's pitch (`note = key − tonic` over the module's tonic, so
//!   MIDI 69 plays 440 Hz, the firmware's own tuning at 48 kHz). Tune, pitch bend (`bend_range`) and
//!   the matrix's Pitch move every voice at once, through the module's FM input. The tonic is where
//!   the sympathetic strings drone at low Structure; it does not move the played pitch.
//! - transit's addition (#243, shared with the Macro Oscillator), not part of the original module:
//!   the shaper (amp and filter envelopes, a multimode filter, two LFOs) and the sixteen-row
//!   modulation matrix, with the Macro Oscillator's sources and the resonator's destinations. Per
//!   voice (#780, ADR 0033 amendment 2026-12-07, `resonator_voices.rs`): each part voice's tap is
//!   shaped before the part's sum (`Resonator::render_voices`, then `mix_voices`) by its own
//!   shaper, gated by its own key (the pedal holds it), velocity setting only the struck voice's
//!   envelope level (ramped over the strike's first 12 frames). The part-wide shaper stays the
//!   source machine of the part-wide matrix scope (Pitch, the macros, Level, Pan); Level, Pan,
//!   Spread and the limiter act on the sum in both switch positions. A voice whose key is held
//!   follows a switch at once with a 12-frame crossfade (the held-note rule of #262); any other
//!   voice keeps its path until it is struck again. With the shaper off throughout, the output is
//!   the base build's, bit for bit (and with no active row, the part's).
//! - Rate and blocks: the part runs at its firmware rate, 48 kHz, in 24-frame blocks (its control
//!   block), whatever the host's block size. Events take effect at the first 24-frame block that
//!   starts at or after their offset (at 48 kHz at most 0.5 ms late), the Macro Oscillator's rule
//!   on its 12-frame grid applied to the resonator's block; the shaper and the matrix run per
//!   12-frame half block (the shaper's own block), the part's macros once per 24 frames. At any
//!   other session rate the output goes through the shared edge converter
//!   ([`super::resample`]) from 48 kHz to the session rate, and the instrument reports its delay
//!   (`latency`); at 48 kHz nothing is converted and the latency is 0. Blocks are rendered as the
//!   converter needs them, counted in output frames, so any host block size renders the same bits.
//! - Output: the part's two outputs (at polyphony 2 and 4 the odd and the even voices, so strums
//!   alternate between them; at polyphony 1 the two sets of modes or pickups) on the left and right
//!   channels. `spread` at 100% keeps them apart as the module's two jacks do; lower, each side takes
//!   some of the other, down to the module's mono mix (the two summed, what its first jack carries
//!   alone) on both at 0%; 50% by default. Then `level`; a mono track hears the mean of the two.
//!
//! Parameters only: the part's state is not saved, as for every built-in. The audio input that
//! would excite the part with a track's sound is not available to an instrument yet (see the
//! ADR 0033 note); the internal exciter plays every strum.

use crate::event::{CC_ALL_NOTES_OFF, CC_ALL_SOUND_OFF, CC_RESET_CONTROLLERS, CC_SUSTAIN, Message, PluginEvent};
use crate::params::{Params, param_plumbing};
use crate::plugins::instrument_queue::AdsrRates;
use crate::plugins::instrument_queue::builtin::{self, Channels, Queue};
use crate::plugins::macro_osc::matrix::{self, Matrix, NDST, NSRC, PITCH_SEMITONES, RATE_OCTAVES, Row, dst, src};
use crate::plugins::macro_osc::shaper::{self, FilterMods, LfoSettings, Settings, Shaper};
use crate::plugins::macro_osc::voice::{key_source, voice_gains};
use crate::plugins::resample::{Converter, Kernel, half_taps, ticks};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, Plugin, PluginInfo, Transport, db_to_gain};
use transit_resonator::{CHORD_COUNT, MAX_BLOCK_SIZE, MAX_POLYPHONY, Patch, PerformanceState, Resonator, ResonatorModel};

/// The chord table's names (transit's wording), for the panel's readout.
pub use transit_resonator::{CHORD_NAMES, INTERVAL_NAMES, chord_name};

#[path = "resonator_params.rs"]
mod params;
#[path = "resonator_preview.rs"]
pub mod preview;
#[path = "resonator_voices.rs"]
mod voices;

use params::*;
use voices::Voice;

/// The firmware's rate, Hz: the part, the shaper and the matrix run at it.
pub const ENGINE_RATE: u32 = 48_000;

/// The part's control block, frames.
pub const BLOCK: usize = MAX_BLOCK_SIZE;

/// The shaper's block (the Macro Oscillator's), frames: two per part block.
const HALF: usize = crate::plugins::macro_osc::BLOCK;

/// The models in the firmware's order, named by what they do.
pub const MODELS: [&str; 6] = ["Modal", "Sympathetic Strings", "Inharmonic String", "FM Voice", "Chord Strings", "String and Reverb"];

/// `polyphony` choices: the module's panel offers 1, 2 and 4 voices.
pub const POLYPHONIES: [&str; 3] = ["1", "2", "4"];

/// The matrix's destinations, in the order of the `mod<n>_dest` choices: the Macro Oscillator's
/// list with the resonator's four macros in place of its four.
pub const DESTINATIONS: [&str; matrix::DESTINATIONS.len()] = [
    "Off",
    "Pitch",
    "Structure",
    "Brightness",
    "Damping",
    "Position",
    "Level",
    "Cutoff",
    "Resonance",
    "Filter env amount",
    "LFO 1 rate",
    "LFO 2 rate",
    "LFO 1 amount",
    "LFO 2 amount",
    "Pan",
];

/// The destinations of the resonator's macros (the Macro Oscillator's Harmonics, Timbre, Morph and
/// Decay slots).
const D_STRUCTURE: usize = dst::HARMONICS;
const D_BRIGHTNESS: usize = dst::TIMBRE;
const D_DAMPING: usize = dst::MORPH;
const D_POSITION: usize = dst::DECAY;

/// The lowest tonic (`tonic` choice 0), MIDI: the module's `12 + transpose`.
const TONIC_LOW: f32 = 12.0;

/// `tonic` choices: MIDI 12 to 72, the fixed names with middle C (MIDI 60) as C3 (what the
/// control channel lists; the UI names them in its Middle C setting through [`TONIC_LABELS`]).
pub const TONICS: [&str; 61] = [
    "C-1", "C#-1", "D-1", "D#-1", "E-1", "F-1", "F#-1", "G-1", "G#-1", "A-1", "A#-1", "B-1", "C0", "C#0", "D0", "D#0", "E0", "F0", "F#0", "G0",
    "G#0", "A0", "A#0", "B0", "C1", "C#1", "D1", "D#1", "E1", "F1", "F#1", "G1", "G#1", "A1", "A#1", "B1", "C2", "C#2", "D2", "D#2", "E2", "F2",
    "F#2", "G2", "G#2", "A2", "A#2", "B2", "C3", "C#3", "D3", "D#3", "E3", "F3", "F#3", "G3", "G#3", "A3", "A#3", "B3", "C4",
];

/// The Tonic's note labels (ADR 0051): entry `i` is MIDI `12 + i`.
pub const TONIC_LABELS: crate::NoteLabels = crate::NoteLabels { first_note: 12, step: 1, octave_only: false };

/// The module's structure ceiling (its CV scaler stops the knob at 0.9995).
pub const STRUCTURE_MAX: f32 = 0.9995;

/// Strums waiting for a block (a chord's notes); more than this in one go drops the oldest.
const MAX_STRUMS: usize = 16;

/// Semitones the FM input (tune, bend and the matrix's Pitch) moves at most, either way.
const MAX_FM: f32 = 48.0;

/// How long the output can ring after the last strum, seconds (the strings at full damping).
const TAIL_SECONDS: f32 = 30.0;

pub static RESONATOR_INFO: PluginInfo = PluginInfo {
    id: "resonator",
    name: "Resonator",
    short_name: "Reson",
    category: Category::Instrument,
    params: &PARAMS,
    is_instrument: true,
    audiosuite: false,
    pages: &[],
};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    On(u8, u8),
    /// Key and note-off velocity.
    Off(u8, u8),
    /// All Notes Off (CC 123): release the keys, let the part ring down.
    AllOff,
    /// All Sound Off (CC 120): silence at once.
    SoundOff,
    Sustain(bool),
    /// -1..1.
    Bend(f32),
    /// 0..1.
    Wheel(f32),
    /// Channel pressure, 0..127.
    Pressure(u8),
    /// Key and pressure, 0..127.
    PolyPressure(u8, u8),
    ResetControllers,
}

impl Kind {
    /// Omni: every channel plays the instrument.
    fn from_event(ev: &PluginEvent) -> Option<Kind> {
        Some(match ev.message {
            Message::NoteOn { key, velocity, .. } => Kind::On(key.min(127), velocity.min(127)),
            Message::NoteOff { key, velocity, .. } => Kind::Off(key.min(127), velocity.min(127)),
            Message::ChannelPressure { value } => Kind::Pressure(value.min(127)),
            Message::PolyPressure { key, value, .. } => Kind::PolyPressure(key.min(127), value.min(127)),
            Message::Control { cc, value } => Kind::from_cc(cc, value)?,
            Message::Control14 { msb: 1, value } => Kind::Wheel(f32::from(value.min(16383)) / 16383.0),
            Message::PitchBend { value } => Kind::bend(value),
            _ => return None,
        })
    }

    fn from_cc(cc: u8, value: u8) -> Option<Kind> {
        Some(match cc {
            1 => Kind::Wheel(f32::from(value.min(127)) / 127.0),
            CC_SUSTAIN => Kind::Sustain(value >= 64),
            CC_ALL_SOUND_OFF => Kind::SoundOff,
            CC_ALL_NOTES_OFF => Kind::AllOff,
            CC_RESET_CONTROLLERS => Kind::ResetControllers,
            _ => return None,
        })
    }

    fn bend(value: u16) -> Kind {
        Kind::Bend((f32::from(value.min(16383)) - 8192.0) / 8192.0)
    }
}

/// The chord the module's CV scaler picks for a structure (without its hysteresis), as the
/// oracle's sweep does.
#[must_use]
pub fn chord_of(structure: f32) -> i32 {
    ((structure * (CHORD_COUNT - 1) as f32 + 0.5) as i32).clamp(0, CHORD_COUNT - 1)
}

/// Brightness after the accent: the knob darkened by `accent · (1 − velocity)` of itself, so a
/// full-velocity strum (or accent 0) leaves the knob exactly.
#[must_use]
pub fn accented(brightness: f32, accent: f32, velocity: f32) -> f32 {
    if velocity >= 1.0 || accent <= 0.0 { brightness } else { brightness * (1.0 - accent * (1.0 - velocity)) }
}

/// A macro (0..1) from its knob and its matrix sum: the knob exactly when no row moves it, else
/// the sum added and clamped to `0..=max`.
fn macro_value(knob: f32, sum: f32, max: f32) -> f32 {
    if sum == 0.0 { knob.min(max) } else { (knob + sum).clamp(0.0, max) }
}

/// The edge from the part's 48 kHz to the session rate and its delay, session samples (0 at 48 kHz:
/// an exact copy). The delay is the converter's half length lined up on a whole session sample.
pub(crate) fn edge(kernel: &Kernel, host: u32) -> (Converter, usize) {
    if host == ENGINE_RATE {
        return (Converter::new(kernel, ENGINE_RATE, host, 0), 0);
    }
    let (lp, mp) = ticks(ENGINE_RATE, host);
    let j = half_taps(ENGINE_RATE, host);
    let pad = (-(j * lp)).rem_euclid(mp);
    let latency = usize::try_from((j * lp + pad) / mp).unwrap_or(0);
    (Converter::new(kernel, ENGINE_RATE, host, pad), latency)
}

/// A strum waiting for its block: the key, the velocity (0..1) and the poly aftertouch snapshot
/// it took at a later note-on of its key (#780).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Strum {
    key: u8,
    velocity: f32,
    snapshot: Option<u8>,
}

/// A voice's shaper path for one half block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Path {
    Dry,
    Shaped,
    /// Crossfading into the shaper over the half block.
    In,
    /// Crossfading out of it.
    Out,
}

/// The resonator as a MIDI instrument.
pub struct ResonatorInstrument {
    p: Params,
    part: Box<Resonator>,
    kernel: Kernel,
    up: Converter,
    latency: usize,
    host_sr: f32,
    ch: usize,
    /// The event queue with its ownership ledger (ADR 0059, R1-b): omni, so every channel pairs
    /// as one.
    events: Queue<Kind>,
    /// Strums waiting for their block, oldest first, a ring of `strum_len` from `strum_at`.
    strums: [Strum; MAX_STRUMS],
    strum_at: usize,
    strum_len: usize,
    /// Keys held down, and keys released while the pedal was down.
    held: [bool; 128],
    pedalled: [bool; 128],
    sustain: bool,
    /// Each key's latest applied note-off velocity since its note-on (#780).
    offs: [Option<u8>; 128],
    /// The newest strum's key and velocity (0..1), and the last note-off's velocity.
    key: u8,
    velocity: f32,
    release_velocity: f32,
    bend: f32,
    wheel: f32,
    pressure: u8,
    poly: [u8; 128],
    macros: [f32; 8],
    model: ResonatorModel,
    polyphony: usize,
    level: Smoother,
    /// The part-wide shaper: the part-wide matrix scope's source machine (its envelopes, LFOs and
    /// random value; its filter does not run), gated at each strum and released once no key is
    /// held or kept by the pedal (#780).
    shaper: Shaper,
    /// The part's voices' shaping, one per voice (#780).
    voices: [Voice; MAX_POLYPHONY],
    matrix: Matrix,
    settings: Settings,
    /// The part-wide shaper's envelopes are gated.
    gate: bool,
    /// Nothing struck since the last reset: the shaper's switch applies without a crossfade.
    fresh: bool,
    /// Test seam (feature `testing`): the tap override and what the last block shaped.
    #[cfg(feature = "testing")]
    probe: record::Probe,
    free_phase: [f64; 2],
    tempo: f64,
    bar_quarters: f64,
    bar_origin: (i64, f64),
    anchor: Option<(i64, f64)>,
    host_pos: i64,
    next_pos: i64,
}

impl Default for ResonatorInstrument {
    fn default() -> Self {
        Self::new()
    }
}

/// The shapers' random seed: the part's power-on seed.
const SHAPER_SEED: u32 = transit_resonator::stmlib::random::Random::DEFAULT_SEED;

/// The part as the instrument plays it: the firmware's, but a chord's notes keep their own pitches
/// (#521). The instrument strums one queued note per 24-frame block, so the notes of a chord strum
/// on consecutive blocks, closer than the module's trigger input ever strums; the part's
/// `set_strum_keeps_voice_notes` keeps each just-plucked voice on its note there and leaves every
/// other strum the firmware's, bit for bit. Kept across the part's `reset`.
fn chord_ready_part() -> Resonator {
    let mut part = Resonator::new();
    part.set_strum_keeps_voice_notes(true);
    part
}

impl ResonatorInstrument {
    pub fn new() -> Self {
        let kernel = Kernel::new();
        let (up, latency) = edge(&kernel, ENGINE_RATE);
        let mut s = Self {
            p: Params::new(&PARAMS),
            part: Box::new(chord_ready_part()),
            kernel,
            up,
            latency,
            host_sr: ENGINE_RATE as f32,
            ch: 2,
            events: Queue::new(Channels::Omni),
            strums: [Strum { key: 0, velocity: 0.0, snapshot: None }; MAX_STRUMS],
            strum_at: 0,
            strum_len: 0,
            held: [false; 128],
            pedalled: [false; 128],
            sustain: false,
            offs: [None; 128],
            key: 60,
            velocity: 1.0,
            release_velocity: 0.0,
            bend: 0.0,
            wheel: 0.0,
            pressure: 0,
            poly: [0; 128],
            macros: [0.0; 8],
            model: ResonatorModel::Modal,
            polyphony: 1,
            level: Smoother::new(0.5),
            shaper: Shaper::new(SHAPER_SEED),
            voices: std::array::from_fn(Voice::new),
            matrix: Matrix::default(),
            settings: Settings::default(),
            gate: false,
            fresh: true,
            #[cfg(feature = "testing")]
            probe: record::Probe::default(),
            free_phase: [0.0; 2],
            tempo: 120.0,
            bar_quarters: 4.0,
            bar_origin: (0, 0.0),
            anchor: None,
            host_pos: 0,
            next_pos: 0,
        };
        s.update();
        s.reset();
        s
    }

    fn update(&mut self) {
        self.level.set(db_to_gain(self.p.v(LEVEL)));
        let model = ResonatorModel::ALL.get(self.p.choice(MODEL)).copied().unwrap_or_default();
        let polyphony = match self.p.choice(POLYPHONY) {
            0 => 1,
            1 => 2,
            _ => 4,
        };
        if model != self.model || polyphony != self.polyphony {
            // A voice-only reset (decision 3): every voice's shapers, strike and ownership; the
            // part-wide shaper, the keys, the pedal and the queued strums stay.
            for v in &mut self.voices {
                v.reset_voice();
            }
        }
        if model != self.model {
            self.part.set_model(model);
            self.model = model;
        }
        if polyphony != self.polyphony {
            self.part.set_polyphony(polyphony);
            self.polyphony = polyphony;
        }
        self.matrix = Matrix::new((0..matrix::ROWS).map(|r| self.row(r)));
        self.settings = self.settings();
    }

    /// Matrix row `r` (0-based) as its parameters set it.
    fn row(&self, r: usize) -> Row {
        let at = ROW1 + r * ROW_PARAMS;
        Row {
            source: self.p.choice(at + ROW_SOURCE),
            via: self.p.choice(at + ROW_VIA),
            dest: self.p.choice(at + ROW_DEST),
            curve: self.p.choice(at + ROW_CURVE),
            amount: self.p.v(at + ROW_AMOUNT) / 100.0,
        }
    }

    /// The shaper's settings from the parameters, at the part's rate.
    fn settings(&self) -> Settings {
        let p = &self.p;
        let pct = |i: usize| p.v(i) / 100.0;
        let sr = ENGINE_RATE as f32;
        let lfo = |first: usize| {
            LfoSettings::new(
                p.choice(first + LFO_SHAPE),
                p.v(first + LFO_RATE),
                p.on(first + LFO_SYNC),
                p.choice(first + LFO_DIVISION),
                p.on(first + LFO_RETRIGGER),
                p.v(first + LFO_FADE),
                pct(first + LFO_AMOUNT),
                self.bar_quarters,
                self.bar_origin,
                sr,
            )
        };
        Settings {
            on: p.on(SHAPER),
            amp: AdsrRates::new(p.v(AMP_ATTACK), p.v(AMP_DECAY), pct(AMP_SUSTAIN), p.v(AMP_RELEASE), sr),
            amp_velocity: pct(AMP_VELOCITY),
            filter_env: AdsrRates::new(p.v(FILTER_ATTACK), p.v(FILTER_DECAY), pct(FILTER_SUSTAIN), p.v(FILTER_RELEASE), sr),
            mode: shaper::filter_mode(p.choice(FILTER_MODE)),
            slope24: p.choice(FILTER_SLOPE) == 1,
            cutoff_log2: p.v(CUTOFF).max(1.0).log2(),
            resonance: pct(RESONANCE),
            drive: db_to_gain(p.v(DRIVE)),
            key_track: pct(KEY_TRACK),
            env_amount: pct(FILTER_ENV_AMOUNT),
            lfo: [lfo(LFO1), lfo(LFO2)],
            sr,
        }
    }

    /// Admits one event into the queue (ADR 0059, R1-b): `false` only for a note-on or sustain
    /// press at a full ledger, or another event at a full ordinary allowance.
    fn admit(&mut self, offset: usize, ev: &PluginEvent) -> bool {
        self.events.admit(offset, ev, |e, _| Kind::from_event(e))
    }

    fn queue_strum(&mut self, strum: Strum) {
        if self.strum_len == MAX_STRUMS {
            self.strum_at = (self.strum_at + 1) % MAX_STRUMS;
            self.strum_len -= 1;
        }
        if let Some(s) = self.strums.get_mut((self.strum_at + self.strum_len) % MAX_STRUMS) {
            *s = strum;
        }
        self.strum_len += 1;
    }

    fn next_strum(&mut self) -> Option<Strum> {
        if self.strum_len == 0 {
            return None;
        }
        let s = self.strums.get(self.strum_at).copied();
        self.strum_at = (self.strum_at + 1) % MAX_STRUMS;
        self.strum_len -= 1;
        s
    }

    /// A key is held, or kept by the pedal.
    fn holding(&self) -> bool {
        self.held.iter().zip(&self.pedalled).any(|(h, p)| *h || *p)
    }

    /// All Sound Off: the part, the shapers and the edge converter back to power-on at once (the
    /// part's `reset` allocates nothing), the keys, the pedal and the queued strums cleared. The
    /// queued events and the controllers stay.
    fn silence(&mut self) {
        self.part.reset();
        self.part.set_model(self.model);
        if self.polyphony != 1 {
            self.part.set_polyphony(self.polyphony);
        }
        self.up.reset();
        self.strum_at = 0;
        self.strum_len = 0;
        self.held = [false; 128];
        self.pedalled = [false; 128];
        self.sustain = false;
        self.offs = [None; 128];
        self.shaper.reset();
        let on = self.settings.on;
        for v in &mut self.voices {
            v.reset_all(on);
        }
        self.gate = false;
    }

    fn apply(&mut self, kind: Kind) {
        match kind {
            Kind::On(key, 0) => self.apply(Kind::Off(key, 0)),
            Kind::On(key, vel) => {
                let k = usize::from(key);
                // Poly aftertouch snapshots (decision 3): every voice owning the key and every
                // strum of it still queued takes the key's entry before this note-on clears it.
                let entry = self.poly.get(k).copied().unwrap_or(0);
                for v in self.voices.iter_mut().filter(|v| v.owns && v.key == key && v.snapshot.is_none()) {
                    v.snapshot = Some(entry);
                }
                for i in 0..self.strum_len {
                    if let Some(s) = self.strums.get_mut((self.strum_at + i) % MAX_STRUMS)
                        && s.key == key
                        && s.snapshot.is_none()
                    {
                        s.snapshot = Some(entry);
                    }
                }
                if let Some(p) = self.poly.get_mut(k) {
                    *p = 0;
                }
                if let Some(o) = self.offs.get_mut(k) {
                    *o = None;
                }
                if let Some(h) = self.held.get_mut(k) {
                    *h = true;
                }
                if let Some(p) = self.pedalled.get_mut(k) {
                    *p = false;
                }
                self.queue_strum(Strum { key, velocity: f32::from(vel) / 127.0, snapshot: None });
            }
            Kind::Off(key, velocity) => {
                // An off that closes an earlier note-on of a key struck again since leaves the
                // newest note sounding (#292).
                if self.events.held(0, key) {
                    return;
                }
                let k = usize::from(key);
                if self.held.get(k).copied().unwrap_or(false) {
                    if let Some(h) = self.held.get_mut(k) {
                        *h = false;
                    }
                    if let Some(p) = self.pedalled.get_mut(k) {
                        *p = self.sustain;
                    }
                    self.release_velocity = f32::from(velocity.min(127)) / 127.0;
                    if let Some(o) = self.offs.get_mut(k) {
                        *o = Some(velocity.min(127));
                    }
                }
            }
            Kind::AllOff => {
                self.held = [false; 128];
                self.pedalled = [false; 128];
                self.sustain = false;
                self.strum_len = 0;
                self.offs = [None; 128];
                // Every voice loses ownership at the delivery, release velocity 0; the envelopes
                // release at the next block.
                for v in &mut self.voices {
                    v.disown(0.0, &self.poly);
                }
            }
            Kind::SoundOff => self.silence(),
            Kind::Sustain(on) => {
                self.sustain = on;
                if !on {
                    self.pedalled = [false; 128];
                }
            }
            Kind::Bend(b) => self.bend = b,
            Kind::Wheel(w) => self.wheel = w,
            Kind::Pressure(v) => self.pressure = v,
            Kind::PolyPressure(key, v) => {
                if let Some(p) = self.poly.get_mut(usize::from(key)) {
                    *p = v;
                }
            }
            Kind::ResetControllers => {
                self.apply(Kind::Sustain(false));
                self.bend = 0.0;
                self.wheel = 0.0;
                self.pressure = 0;
                self.poly = [0; 128];
                // Every snapshot (voices and queued strums) to 0 (decision 3).
                for v in &mut self.voices {
                    if let Some(x) = v.snapshot.as_mut() {
                        *x = 0;
                    }
                }
                for s in &mut self.strums {
                    if let Some(x) = s.snapshot.as_mut() {
                        *x = 0;
                    }
                }
            }
        }
    }

    /// Applies the events due at frame `n` of this host block, in order, each after its ledger
    /// bookkeeping (a release frees its entry before the instrument asks what is still held).
    fn apply_due(&mut self, n: usize) {
        let due = self.events.due(n);
        for i in 0..due {
            if let Some(it) = self.events.get(i) {
                self.events.deliver(&it);
                if let Some(kind) = it.kind {
                    self.apply(kind);
                }
            }
        }
        self.events.drain(due);
    }

    /// The matrix's source values now (index [`src`]).
    fn sources(&self) -> [f32; NSRC] {
        let mut v = [0.0f32; NSRC];
        let mut set = |i: usize, x: f32| {
            if let Some(slot) = v.get_mut(i) {
                *slot = x;
            }
        };
        let sh = &self.shaper;
        if self.matrix.reads(src::LFO1) {
            set(src::LFO1, sh.lfo_value(&self.settings, 0));
        }
        if self.matrix.reads(src::LFO2) {
            set(src::LFO2, sh.lfo_value(&self.settings, 1));
        }
        set(src::AMP_ENV, sh.amp.level);
        set(src::FILTER_ENV, sh.filter_env.level);
        set(src::VELOCITY, self.velocity);
        set(src::KEY, key_source(f32::from(self.key)));
        set(src::RELEASE_VELOCITY, self.release_velocity);
        set(src::AFTERTOUCH, f32::from(self.pressure) / 127.0);
        set(src::POLY_AFTERTOUCH, f32::from(self.poly.get(usize::from(self.key)).copied().unwrap_or(0)) / 127.0);
        set(src::MOD_WHEEL, self.wheel);
        set(src::PITCH_BEND, self.bend);
        set(src::RANDOM, sh.random);
        for (i, x) in self.macros.iter().enumerate() {
            set(src::MACRO1 + i, *x);
        }
        v
    }

    fn sums(&self) -> [f32; NDST] {
        if self.matrix.is_empty() { [0.0; NDST] } else { self.matrix.evaluate(&self.sources()) }
    }

    /// The song position (quarter notes) of frame `at` of this host block while the transport
    /// plays (the Macro Oscillator's rule: whole frames from one anchor).
    fn position(&self, at: usize) -> Option<f64> {
        let (sample, quarters) = self.anchor?;
        let frames = self.host_pos.saturating_add(at as i64).saturating_sub(sample);
        Some(quarters + frames as f64 * self.tempo / 60.0 / f64::from(self.host_sr))
    }

    /// Renders the part's next 24 frames, shaped and leveled, as (left, right) pairs; the block is
    /// rendered while the host block's frame `at` is due.
    fn render_block(&mut self, at: usize) -> [[f32; 2]; BLOCK] {
        let strum = self.next_strum();
        let set = self.settings;
        // The part-wide shaper: today's gate rule.
        if let Some(s) = strum {
            self.key = s.key;
            self.velocity = s.velocity;
            self.shaper.note(&set, s.velocity, self.free_phase);
            self.gate = true;
        } else if self.gate && !self.holding() {
            self.shaper.release();
            self.gate = false;
        }
        let quarters = self.position(at);
        if let Some(q) = quarters {
            self.shaper.anchor(&set, q);
        }
        let sums = self.sums();
        let sum = |s: &[f32; NDST], d: usize| s.get(d).copied().unwrap_or(0.0);
        let pct = |i: usize| self.p.v(i) / 100.0;
        let brightness = accented(pct(BRIGHTNESS), pct(ACCENT), self.velocity);
        let structure = macro_value(pct(STRUCTURE), sum(&sums, D_STRUCTURE), STRUCTURE_MAX);
        let patch = Patch {
            structure,
            brightness: macro_value(brightness, sum(&sums, D_BRIGHTNESS), 1.0),
            damping: macro_value(pct(DAMPING), sum(&sums, D_DAMPING), 1.0),
            position: macro_value(pct(POSITION), sum(&sums, D_POSITION), 1.0),
        };
        let feed = 1.0 - pct(SPREAD).clamp(0.0, 1.0);
        let pitch = sum(&sums, dst::PITCH);
        let fm = self.p.v(TUNE) + self.bend * self.p.v(BEND_RANGE) + if pitch == 0.0 { 0.0 } else { PITCH_SEMITONES * pitch };
        let tonic = TONIC_LOW + self.p.choice(TONIC).min(TONICS.len() - 1) as f32;
        let performance = PerformanceState {
            strum: strum.is_some(),
            internal_exciter: true,
            internal_strum: false,
            internal_note: false,
            tonic,
            note: f32::from(self.key) - tonic,
            fm: if fm.is_finite() { fm.clamp(-MAX_FM, MAX_FM) } else { 0.0 },
            chord: chord_of(structure),
        };
        // The voices up to the sum, each shaped on its own taps (#780), then the sum.
        self.part.render_voices(&performance, &patch, &[0.0; BLOCK]);
        #[cfg(feature = "testing")]
        self.override_taps();
        let active = self.part.active_voice();
        self.voice_rules(strum, active, self.shaper.random);
        // The voices' synced, free-running LFOs follow the song position, anchored after the
        // strike's `note()` (as the part-wide shaper's are above), so the struck voice keeps it.
        if let Some(q) = quarters {
            let polyphony = self.part.polyphony().min(MAX_POLYPHONY);
            for v in self.voices.iter_mut().take(polyphony) {
                for sh in v.shapers.iter_mut().take(voices::channels(polyphony)) {
                    sh.anchor(&set, q);
                }
            }
        }
        let struck = strum.map(|_| active);
        let mut gains = [(1.0f32, 1.0f32); BLOCK / HALF];
        for (h, g) in gains.iter_mut().enumerate() {
            let sums = if h == 0 { sums } else { self.sums() };
            // Level and Pan on the sum, from the part-wide scope, in both switch positions.
            let level = sum(&sums, dst::LEVEL);
            *g = voice_gains(level, sum(&sums, dst::PAN));
            #[cfg(feature = "testing")]
            {
                self.probe.level = level;
            }
            // The part-wide shaper: its envelopes a frame at a time and its LFOs, as before; its
            // filter does not run.
            for _ in 0..HALF {
                self.shaper.amp_frame(&set);
                self.shaper.filter_frame(&set, false, 0.0);
            }
            let rate = |d: usize| RATE_OCTAVES * sum(&sums, d).clamp(-1.0, 1.0);
            self.shaper.lfo_amount_mod = [sum(&sums, dst::LFO1_AMOUNT), sum(&sums, dst::LFO2_AMOUNT)];
            self.shaper.advance_lfos(&set, self.tempo, [rate(dst::LFO1_RATE), rate(dst::LFO2_RATE)], quarters.is_some());
            self.shape_voices(h, struck, quarters.is_some());
            if h == 0 && strum.is_some() {
                self.fresh = false;
            }
            for (phase, lfo) in self.free_phase.iter_mut().zip(&set.lfo) {
                let p = *phase + lfo.increment(self.tempo, 0.0, set.sr) * HALF as f64;
                *phase = p - p.floor();
            }
        }
        #[cfg(feature = "testing")]
        self.keep_shaped_taps();
        let (mut out, mut aux) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        self.part.mix_voices(&mut out, &mut aux);
        // Spread: at 100% the two outputs as they are; below, each takes some of the other, down
        // to the module's mono mix (both outputs summed on each side) at 0%.
        if feed > 0.0 {
            for (o, a) in out.iter_mut().zip(aux.iter_mut()) {
                (*o, *a) = (*o + feed * *a, *a + feed * *o);
            }
        }
        let mut frames = [[0.0f32; 2]; BLOCK];
        for (k, f) in frames.iter_mut().enumerate() {
            let gains = gains.get(k / HALF).copied().unwrap_or((1.0, 1.0));
            let g = self.level.next();
            let (l, r) = (out[k], aux[k]);
            *f = [l * g * gains.0, r * g * gains.1];
        }
        frames
    }
}

impl Plugin for ResonatorInstrument {
    param_plumbing!(RESONATOR_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.host_sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        (self.up, self.latency) = edge(&self.kernel, self.host_sr.round() as u32);
        self.level.set_time(20.0, ENGINE_RATE as f32);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        // The part back to its power-on state with the parameters' model and polyphony, so a
        // render after a reset plays as a new instance.
        self.part.reset();
        self.part.set_model(self.model);
        if self.polyphony != 1 {
            self.part.set_polyphony(self.polyphony);
        }
        self.up.reset();
        self.events.clear();
        self.strum_at = 0;
        self.strum_len = 0;
        self.held = [false; 128];
        self.pedalled = [false; 128];
        self.sustain = false;
        self.offs = [None; 128];
        self.key = 60;
        self.velocity = 1.0;
        self.release_velocity = 0.0;
        self.bend = 0.0;
        self.wheel = 0.0;
        self.pressure = 0;
        self.poly = [0; 128];
        self.level.snap();
        self.shaper.reset();
        let on = self.settings.on;
        for v in &mut self.voices {
            v.reset_all(on);
        }
        self.gate = false;
        self.fresh = true;
        self.free_phase = [0.0; 2];
        self.anchor = None;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        for n in 0..frames {
            while !self.up.ready() {
                self.apply_due(n);
                let block = self.render_block(n);
                for f in block {
                    self.up.push(f);
                }
            }
            let [l, r] = self.up.pull(&self.kernel);
            for (c, b) in io.iter_mut().take(ch).enumerate() {
                if let Some(x) = b.get_mut(n) {
                    *x = match (c, ch) {
                        (_, 1) => (l + r) * 0.5,
                        (0, _) => l,
                        (1, _) => r,
                        _ => (l + r) * 0.5,
                    };
                }
            }
        }
        self.next_pos = self.host_pos.saturating_add(frames as i64);
        // Events not reached wait for the next block, in the next host block.
        self.events.advance(frames);
        #[cfg(feature = "testing")]
        if self.events.observing() {
            let line = self.semantic_line();
            self.events.observe_state(&line);
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn tail_samples(&self) -> usize {
        (self.host_sr * TAIL_SECONDS) as usize + self.latency
    }

    fn set_transport(&mut self, t: &Transport) {
        let tempo = if t.tempo.is_finite() && t.tempo > 0.0 { t.tempo.clamp(1.0, 999.0) } else { 120.0 };
        let bar = if t.numerator > 0 && t.denominator > 0 { f64::from(t.numerator) * 4.0 / f64::from(t.denominator) } else { 4.0 };
        let bar = bar.clamp(0.0625, 256.0);
        let jumped = t.samples != self.next_pos || tempo != self.tempo;
        self.anchor = match self.anchor {
            _ if !t.playing || !t.quarters.is_finite() => None,
            Some(a) if !jumped => Some(a),
            _ => Some((t.samples, t.quarters)),
        };
        self.host_pos = t.samples;
        self.next_pos = t.samples;
        self.tempo = tempo;
        if bar != self.bar_quarters || self.bar_origin != (t.bar, t.bar_start) {
            self.bar_quarters = bar;
            self.bar_origin = (t.bar, t.bar_start);
            self.settings = self.settings();
        }
    }

    fn reads_rack_macros(&self) -> bool {
        true
    }

    fn set_rack_macros(&mut self, values: &[f32; 8]) {
        for (m, v) in self.macros.iter_mut().zip(values) {
            *m = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        }
    }

    #[cfg(feature = "testing")]
    fn observe_delivery(&mut self, on: bool) {
        self.events.observe(on);
    }

    #[cfg(feature = "testing")]
    fn delivery_log(&mut self) -> Vec<String> {
        self.events.take_log()
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.admit(offset, &builtin::note_event(true, note, velocity));
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.admit(offset, &builtin::note_event(false, note, 0));
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if let Some(ev) = builtin::midi_event(msg, false) {
            self.admit(offset, &ev);
        }
    }

    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.admit(offset as usize, ev)
    }

    /// Cancels the starts still queued with their releases, owes every other note's and the
    /// pedal's release, and releases every key and the pedal (ADR 0059, Decision 4); no reset.
    fn all_notes_off(&mut self) {
        // Its All Notes Off lets go of every key and the pedal.
        self.events.panic(Kind::AllOff, |_| None);
    }

    #[cfg(feature = "testing")]
    fn fingerprint(&self, w: &mut transit_state_record::Writer<'_>) {
        self.record_state(w);
    }

    /// The Resonator's record is complete (ADR 0029, #742 section 13): its inventory is
    /// `ResonatorInstrument::record_state` and what it calls, its witnesses are the transplant
    /// harness's (`tests/print_completeness.rs`).
    #[cfg(feature = "testing")]
    fn print_complete(&self) -> bool {
        true
    }

    #[cfg(feature = "testing")]
    fn restore_print(&mut self, r: &mut transit_state_record::Reader<'_>) -> bool {
        self.restore_state(r).is_some()
    }
}

#[cfg(feature = "testing")]
#[path = "resonator_record.rs"]
mod record;
#[cfg(feature = "testing")]
pub use record::{Observed, TapOverride, VoiceObserved};

#[cfg(test)]
#[path = "resonator_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "resonator_r1b_tests.rs"]
mod r1b_tests;

#[cfg(test)]
#[path = "resonator_preview_tests.rs"]
mod preview_tests;

#[cfg(test)]
#[path = "resonator_voice_tests.rs"]
mod voice_tests;

#[cfg(test)]
#[path = "resonator_voice_output_tests.rs"]
mod voice_output_tests;

/// Test seam (feature `testing`): the semantic state the delivery log records after each call.
#[cfg(feature = "testing")]
impl ResonatorInstrument {
    /// Keys held down, keys the pedal keeps (bit `k` for key `k`), and the sustain pedal.
    fn semantic_line(&self) -> String {
        let bits = |f: &dyn Fn(u8) -> bool| (0u8..128).fold(0u128, |m, k| m | u128::from(f(k)) << k);
        let held = bits(&|k| self.held.get(usize::from(k)).copied().unwrap_or(false));
        let kept = bits(&|k| self.pedalled.get(usize::from(k)).copied().unwrap_or(false));
        format!("held={held:032x} kept={kept:032x} pedal={}", self.sustain)
    }
}

/// The delivery log's encoding of this instrument's events (feature `testing`): notes and pressure
/// by their raw MIDI integers; pitch bend as the 14-bit value it was read from
/// (`round(bend * 8192 + 8192)`, exact: the reading is `(value - 8192) / 8192`); the mod wheel on
/// the 14-bit scale (`round(wheel * 16383)`, the 14-bit value it was read from, or for a 7-bit CC 1
/// the nearest 14-bit step of `value / 127`); the sustain pedal as down or up; the rest by name.
impl crate::plugins::instrument_queue::builtin::Logged for Kind {
    #[cfg(feature = "testing")]
    fn logged(&self) -> String {
        match *self {
            Kind::On(key, vel) => format!("note-on key={key} vel={vel}"),
            Kind::Off(key, vel) => format!("note-off key={key} vel={vel}"),
            Kind::AllOff => "all-notes-off".to_string(),
            Kind::SoundOff => "all-sound-off".to_string(),
            Kind::Sustain(down) => format!("sustain {}", if down { "down" } else { "up" }),
            Kind::Bend(b) => format!("bend value={}", (b * 8192.0 + 8192.0).round() as i32),
            Kind::Wheel(w) => format!("wheel value14={}", (w * 16383.0).round() as i32),
            Kind::Pressure(v) => format!("pressure value={v}"),
            Kind::PolyPressure(key, v) => format!("poly-pressure key={key} value={v}"),
            Kind::ResetControllers => "reset-controllers".to_string(),
        }
    }
}
