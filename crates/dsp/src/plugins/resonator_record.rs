//! Test seam (feature `testing`; ADR 0029, amendment for #742, sections 12 and 13): the
//! Resonator's complete state record and its restore.
//!
//! The inventory, by exhaustive destructuring (a new field does not compile until its treatment is
//! decided):
//! - **configuration** (the configuration child): the entry, the host rate `host_sr` (sanitized by
//!   `prepare`), the channel count `ch`; the maximum block is written as 0, since `prepare` ignores
//!   it; no loaded content (digest 0). Configuration fields of the instance: `kernel` (tables
//!   built from constants in `new`, never written), `latency` (a function of the host rate, set
//!   with the converter by `prepare`), and the converter's configuration (`Converter::record_state`);
//! - **encoded**, in the state child: the parameter values; the port's part
//!   (`transit_resonator::record`, which leaves out its block buffers and the state a pending or
//!   configured re-initialization rewrites); the converter's history and counters; the event queue (its ownership ledger, then each event's offset, ledger tag and kind, the
//!   ordinary count, the safety slots and the refusals, `Queue::record_state`); the strum ring whole, its start and length; the held, pedalled
//!   and poly-pressure tables; sustain; the newest strum's key and velocity and
//!   the last release velocity; bend, wheel, channel pressure, the rack macros; the model and
//!   polyphony the part was last told; the level smoother; the part-wide shaper; every voice's
//!   shapers, strike (key, velocity, random value), ownership, gate, latched release velocity,
//!   poly aftertouch snapshot, path and velocity ramp (#780); the queued strums' snapshots (with
//!   the strum ring) and the note-off table; `gate`, `fresh`; the running LFO phases; the tempo,
//!   bar length and bar origin; the transport anchor; the host positions;
//! - **test seam only** (`probe`): the tap override a test installs and what the last block shaped,
//!   written by every block before anything reads it, never read by the audio;
//! - **derived**, re-derived by restore from restored state and configuration, never kept from the
//!   receiving instance: `matrix` is `Matrix::new` over the rows the parameter values set and
//!   `settings` is `settings()` over the parameter values, the bar length and the bar origin (the
//!   part's rate is a constant). Both are recomputed whenever one of their inputs changes
//!   (`update` after every parameter set, `prepare`, `set_transport` when the bar changes), so
//!   they always equal that function (the Macro Oscillator's rule). Witness: every transplant case
//!   restores into a fresh instance whose parameters are the defaults, after histories that set
//!   matrix rows and shaper parameters.

use super::*;
use transit_state_record::{Config, Reader, Writer};

impl ResonatorInstrument {
    fn config(&self) -> Config<'static> {
        Config { entry: RESONATOR_INFO.id, sample_rate: f64::from(self.host_sr), max_block: 0, channels: self.ch as u64, content: 0 }
    }

    /// The complete record (see the module docs).
    pub(super) fn record_state(&self, w: &mut Writer<'_>) {
        use transit_resonator::record::Record;
        let ResonatorInstrument {
            p,
            part,
            // Configuration (module docs).
            kernel: _,
            up,
            latency: _,
            host_sr: _,
            ch: _,
            events,
            strums,
            strum_at,
            strum_len,
            held,
            pedalled,
            sustain,
            offs,
            key,
            velocity,
            release_velocity,
            bend,
            wheel,
            pressure,
            poly,
            macros,
            model,
            polyphony,
            level,
            shaper,
            voices,
            // Derived (module docs).
            matrix: _,
            settings: _,
            gate,
            fresh,
            probe: _,
            free_phase,
            tempo,
            bar_quarters,
            bar_origin,
            anchor,
            host_pos,
            next_pos,
        } = self;
        w.record(&self.config(), |w| {
            p.record_state(w);
            part.record(w);
            up.record_state(w);
            events.record_state(w, kind_record);
            for s in strums {
                w.u8(s.key);
                w.f32(s.velocity);
                w.present(s.snapshot, |w, x| w.u8(x));
            }
            w.usize(*strum_at);
            w.usize(*strum_len);
            w.bytes(&held.map(u8::from));
            w.bytes(&pedalled.map(u8::from));
            w.bool(*sustain);
            for o in offs {
                w.present(*o, |w, x| w.u8(x));
            }
            w.u8(*key);
            w.f32s(&[*velocity, *release_velocity, *bend, *wheel]);
            w.u8(*pressure);
            w.bytes(poly);
            w.f32s(macros);
            model.record(w);
            w.usize(*polyphony);
            level.fingerprint(w);
            shaper.record_state(w);
            voices.iter().for_each(|v| v.record_state(w));
            for b in [gate, fresh] {
                w.bool(*b);
            }
            free_phase.iter().for_each(|&x| w.f64(x));
            w.f64(*tempo);
            w.f64(*bar_quarters);
            w.i64(bar_origin.0);
            w.f64(bar_origin.1);
            w.present(*anchor, |w, (sample, quarters)| {
                w.i64(sample);
                w.f64(quarters);
            });
            w.i64(*host_pos);
            w.i64(*next_pos);
        });
    }

    /// Sets the state [`ResonatorInstrument::record_state`] wrote; `None` on any mismatch.
    pub(super) fn restore_state(&mut self, r: &mut Reader<'_>) -> Option<()> {
        use transit_resonator::record::Record;
        let config = self.config();
        let ResonatorInstrument {
            p,
            part,
            kernel: _,
            up,
            latency: _,
            host_sr: _,
            ch: _,
            events,
            strums,
            strum_at,
            strum_len,
            held,
            pedalled,
            sustain,
            offs,
            key,
            velocity,
            release_velocity,
            bend,
            wheel,
            pressure,
            poly,
            macros,
            model,
            polyphony,
            level,
            shaper,
            voices,
            matrix: _,
            settings: _,
            gate,
            fresh,
            probe: _,
            free_phase,
            tempo,
            bar_quarters,
            bar_origin,
            anchor,
            host_pos,
            next_pos,
        } = self;
        r.record(&config, |r| {
            p.restore_state(r)?;
            part.restore(r)?;
            up.restore_state(r)?;
            events.restore_state(r, kind_restore)?;
            for s in strums.iter_mut() {
                s.key = r.u8()?;
                s.velocity = r.f32()?;
                s.snapshot = r.present(|r| r.u8())?;
            }
            *strum_at = r.usize().filter(|&x| x < MAX_STRUMS)?;
            *strum_len = r.usize().filter(|&x| x <= MAX_STRUMS)?;
            let mut bytes = [0u8; 128];
            r.bytes(&mut bytes)?;
            *held = bytes.map(|b| b != 0);
            r.bytes(&mut bytes)?;
            *pedalled = bytes.map(|b| b != 0);
            *sustain = r.bool()?;
            for o in offs.iter_mut() {
                *o = r.present(|r| r.u8())?;
            }
            *key = r.u8()?;
            let mut v = [0.0f32; 4];
            r.f32s(&mut v)?;
            [*velocity, *release_velocity, *bend, *wheel] = v;
            *pressure = r.u8()?;
            r.bytes(poly)?;
            r.f32s(macros)?;
            model.restore(r)?;
            *polyphony = r.usize()?;
            level.restore(r)?;
            shaper.restore_state(r)?;
            for v in voices.iter_mut() {
                v.restore_state(r)?;
            }
            for b in [gate, fresh] {
                *b = r.bool()?;
            }
            for x in free_phase.iter_mut() {
                *x = r.f64()?;
            }
            *tempo = r.f64()?;
            *bar_quarters = r.f64()?;
            *bar_origin = (r.i64()?, r.f64()?);
            *anchor = r.present(|r| Some((r.i64()?, r.f64()?)))?;
            *host_pos = r.i64()?;
            *next_pos = r.i64()?;
            Some(())
        })?;
        // The derived fields, from the restored state and the configuration (module docs).
        self.matrix = Matrix::new((0..matrix::ROWS).map(|i| self.row(i)));
        self.settings = self.settings();
        Some(())
    }
}

impl Voice {
    /// A voice's complete state (#780): both shapers (the seed is the voice's index, configuration),
    /// its strike, ownership, gate, latched release velocity, snapshot, path and velocity ramp.
    fn record_state(&self, w: &mut Writer<'_>) {
        let Voice { shapers, key, velocity, random, owns, gated, release_velocity, snapshot, shaped, old_scale, ramping } = self;
        shapers.iter().for_each(|s| s.record_state(w));
        w.u8(*key);
        w.f32s(&[*velocity, *random, *release_velocity, *old_scale]);
        for b in [owns, gated, shaped, ramping] {
            w.bool(*b);
        }
        w.present(*snapshot, |w, x| w.u8(x));
    }

    fn restore_state(&mut self, r: &mut Reader<'_>) -> Option<()> {
        let Voice { shapers, key, velocity, random, owns, gated, release_velocity, snapshot, shaped, old_scale, ramping } = self;
        for s in shapers.iter_mut() {
            s.restore_state(r)?;
        }
        *key = r.u8()?;
        let mut v = [0.0f32; 4];
        r.f32s(&mut v)?;
        [*velocity, *random, *release_velocity, *old_scale] = v;
        for b in [owns, gated, shaped, ramping] {
            *b = r.bool()?;
        }
        *snapshot = r.present(|r| r.u8())?;
        Some(())
    }
}

/// A test's tap override: called after `render_voices` with the voice, the tap channel and the tap.
pub type TapOverride = fn(usize, usize, &mut [f32]);

/// The test seam's probe (#780): never read by the audio.
#[derive(Debug, Clone, Default)]
pub(super) struct Probe {
    /// Overwrites every tap after `render_voices`.
    pub(super) tap_override: Option<TapOverride>,
    /// Each voice's shaped taps of the last block (what the sum added).
    pub(super) shaped: [[[f32; BLOCK]; 2]; MAX_POLYPHONY],
    /// The part-wide Level sum of the last half block.
    pub(super) level: f32,
}

impl ResonatorInstrument {
    /// Installs (or with `None` removes) a tap override, called on every tap of every block after
    /// the part rendered the voices and before they are shaped (#780).
    pub fn set_tap_override(&mut self, f: Option<TapOverride>) {
        self.probe.tap_override = f;
    }

    pub(super) fn override_taps(&mut self) {
        if let Some(f) = self.probe.tap_override {
            let polyphony = self.part.polyphony();
            for v in 0..polyphony {
                for c in 0..self.part.voice_taps() {
                    f(v, c, self.part.tap_mut(v, c));
                }
            }
        }
    }

    pub(super) fn keep_shaped_taps(&mut self) {
        let polyphony = self.part.polyphony();
        let channels = self.part.voice_taps();
        for (v, kept) in self.probe.shaped.iter_mut().enumerate() {
            for (c, k) in kept.iter_mut().enumerate() {
                if v < polyphony && c < channels {
                    k.copy_from_slice(self.part.tap_mut(v, c));
                } else {
                    k.fill(0.0);
                }
            }
        }
    }
}

/// What the witnesses and the #780 tests read of one voice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceObserved {
    /// Its strike's key; whether its key gates it; whether its envelopes are gated; its path
    /// (shaped or dry).
    pub key: u8,
    pub owns: bool,
    pub gated: bool,
    pub shaped: bool,
    /// Its envelopes' levels and its amp velocity scale (channel 0's shaper).
    pub amp: f32,
    pub filter_env: f32,
    pub scale: f32,
    /// Its latched release velocity and its poly aftertouch as its matrix scope reads it (0..1).
    pub release_velocity: f32,
    pub pressure: f32,
    /// Its shaped taps of the last block (channel 1 only at polyphony 1).
    pub tap: [[f32; BLOCK]; 2],
}

/// A queued event's kind: the variant's position, then its fields.
fn kind_record(kind: &Kind, w: &mut Writer<'_>) {
    match *kind {
        Kind::On(key, vel) => {
            w.u8(0);
            w.u8(key);
            w.u8(vel);
        }
        Kind::Off(key, vel) => {
            w.u8(1);
            w.u8(key);
            w.u8(vel);
        }
        Kind::AllOff => w.u8(2),
        Kind::SoundOff => w.u8(3),
        Kind::Sustain(on) => {
            w.u8(4);
            w.bool(on);
        }
        Kind::Bend(b) => {
            w.u8(5);
            w.f32(b);
        }
        Kind::Wheel(v) => {
            w.u8(6);
            w.f32(v);
        }
        Kind::Pressure(v) => {
            w.u8(7);
            w.u8(v);
        }
        Kind::PolyPressure(key, v) => {
            w.u8(8);
            w.u8(key);
            w.u8(v);
        }
        Kind::ResetControllers => w.u8(9),
    }
}

fn kind_restore(r: &mut Reader<'_>) -> Option<Kind> {
    Some(match r.u8()? {
        0 => Kind::On(r.u8()?, r.u8()?),
        1 => Kind::Off(r.u8()?, r.u8()?),
        2 => Kind::AllOff,
        3 => Kind::SoundOff,
        4 => Kind::Sustain(r.bool()?),
        5 => Kind::Bend(r.f32()?),
        6 => Kind::Wheel(r.f32()?),
        7 => Kind::Pressure(r.u8()?),
        8 => Kind::PolyPressure(r.u8()?, r.u8()?),
        9 => Kind::ResetControllers,
        _ => return None,
    })
}

/// What the transplant harness's witnesses read to assert a boundary was reached and an obligation
/// completed (test seam, feature `testing`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observed {
    /// The part's configured model, its polyphony, a re-initialization pending, its active voice.
    pub model: ResonatorModel,
    pub polyphony: usize,
    pub dirty: bool,
    pub active_voice: usize,
    /// The output limiter's peak follower (above 1 it turns the gain down).
    pub limiter_peak: f32,
    /// A key is held down; a key is kept by the pedal; the pedal is down.
    pub held: bool,
    pub pedalled: bool,
    pub sustain: bool,
    /// The part-wide shaper's envelopes are gated.
    pub gate: bool,
    /// The part-wide shaper's amp envelope level.
    pub amp: f32,
    /// Every part voice (#780).
    pub voices: [VoiceObserved; MAX_POLYPHONY],
    /// The sum's Level gain of the last half block (the part-wide scope's, `voice_gains`).
    pub level_gain: f32,
    /// Strums waiting for a part block; events queued for a later frame.
    pub strums: usize,
    pub pending: usize,
    /// The level smoother is still moving toward its target.
    pub ramping: bool,
    /// The transport anchor is set.
    pub anchored: bool,
    /// Nothing struck since the last reset.
    pub fresh: bool,
    /// Converter input pushed beyond what has been pulled (part frames rendered ahead).
    pub ahead: i64,
}

impl ResonatorInstrument {
    /// Poison witnesses only: overwrites the part's unobservable state (its block buffers and the
    /// dormant state outside its read set) and the converter's scratch from a source seeded with
    /// `seed`; returns the values written.
    pub fn poison_unobservable(&mut self, seed: u32) -> u64 {
        let mut p = transit_resonator::record::Poison::new(seed);
        self.part.poison_unobservable(&mut p);
        p.count() + self.up.poison_unobservable(seed)
    }

    /// The part's output limiter's highest follower level after any frame since the last reset
    /// (a test probe, outside [`Observed`] and the record): at or below 1, the limiter's gain
    /// stayed at 1 on every frame.
    #[must_use]
    pub fn limiter_top(&self) -> f32 {
        self.part.limiter_top()
    }

    /// The witnesses' observations (see [`Observed`]).
    #[must_use]
    pub fn observe(&self) -> Observed {
        let (model, polyphony, dirty, active_voice, limiter_peak) = self.part.observe();
        Observed {
            model,
            polyphony,
            dirty,
            active_voice,
            limiter_peak,
            held: self.held.iter().any(|h| *h),
            pedalled: self.pedalled.iter().any(|h| *h),
            sustain: self.sustain,
            gate: self.gate,
            amp: self.shaper.amp.level,
            voices: std::array::from_fn(|i| {
                let (v, tap) = (&self.voices[i], self.probe.shaped[i]);
                VoiceObserved {
                    key: v.key,
                    owns: v.owns,
                    gated: v.gated,
                    shaped: v.shaped,
                    amp: v.shapers[0].amp.level,
                    filter_env: v.shapers[0].filter_env.level,
                    scale: v.shapers[0].amp_scale(),
                    release_velocity: v.release_velocity,
                    pressure: f32::from(v.pressure(&self.poly)) / 127.0,
                    tap,
                }
            }),
            level_gain: voice_gains(self.probe.level, 0.0).0,
            strums: self.strum_len,
            pending: self.events.pending(),
            ramping: self.level.settling(),
            anchored: self.anchor.is_some(),
            fresh: self.fresh,
            ahead: self.up.ahead(),
        }
    }
}
