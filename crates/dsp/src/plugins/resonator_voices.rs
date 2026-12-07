//! The Resonator's shaper per voice (#780, ADR 0033 amendment 2026-12-07): each part voice has
//! its own shaper (the amp envelope, the filter and its envelope, both LFOs, key tracking), gated
//! by its own key, on the voice's tap before the part's sum (`Resonator::render_voices` and
//! `Resonator::mix_voices`). A voice keeps its strike (key, velocity, random value) through its
//! release and apart from its ownership (whether its key gates it now); the rules of decision 3
//! run once per 24-frame block, after the block's events. The part-wide shaper stays the source
//! machine of the part-wide matrix scope, as before.

use super::*;

/// One part voice's shaping state.
#[derive(Debug, Clone)]
pub(super) struct Voice {
    /// One shaper per tap channel (two only for voice 0 at polyphony 1, driven alike), seeded
    /// `SHAPER_SEED + voice`.
    pub(super) shapers: [Shaper; 2],
    /// The strike it plays: key, velocity (0..1) and random value (the part-wide shaper's draw).
    pub(super) key: u8,
    pub(super) velocity: f32,
    pub(super) random: f32,
    /// Its key gates it now.
    pub(super) owns: bool,
    /// Its shapers are gated (a note since the last release).
    pub(super) gated: bool,
    /// 0 from its strike until it loses ownership, then latched until its next strike.
    pub(super) release_velocity: f32,
    /// Its poly aftertouch snapshot (0..127), kept until its next strike.
    pub(super) snapshot: Option<u8>,
    /// Its path: shaped or dry (as of its last strike or held-note switch).
    pub(super) shaped: bool,
    /// The amp velocity scale before its strike: the scale ramps from it to the new one over the
    /// strike's first half block (`ramping`).
    pub(super) old_scale: f32,
    pub(super) ramping: bool,
}

/// The strike a voice holds before any (and after a voice-only reset).
const NO_KEY: u8 = 60;

impl Voice {
    pub(super) fn new(voice: usize) -> Self {
        let seed = SHAPER_SEED.wrapping_add(voice as u32);
        Voice {
            shapers: [Shaper::new(seed), Shaper::new(seed)],
            key: NO_KEY,
            velocity: 1.0,
            random: 0.0,
            owns: false,
            gated: false,
            release_velocity: 0.0,
            snapshot: None,
            shaped: false,
            old_scale: 1.0,
            ramping: false,
        }
    }

    /// A voice-only reset (a model or polyphony change): its shapers, strike and ownership.
    pub(super) fn reset_voice(&mut self) {
        for sh in &mut self.shapers {
            sh.reset();
        }
        self.key = NO_KEY;
        self.velocity = 1.0;
        self.random = 0.0;
        self.owns = false;
        self.gated = false;
        self.ramping = false;
    }

    /// All Sound Off and reset: everything, the path set to `shaped`.
    pub(super) fn reset_all(&mut self, shaped: bool) {
        self.reset_voice();
        self.release_velocity = 0.0;
        self.snapshot = None;
        self.shaped = shaped;
        self.old_scale = 1.0;
    }

    /// Loses ownership, latching `release_velocity` and taking its key's pressure as its snapshot
    /// unless it holds one. The envelopes release at the block's rules (`gated` without `owns`).
    pub(super) fn disown(&mut self, release_velocity: f32, poly: &[u8; 128]) {
        if self.owns {
            self.owns = false;
            self.release_velocity = release_velocity;
            if self.snapshot.is_none() {
                self.snapshot = Some(poly.get(usize::from(self.key)).copied().unwrap_or(0));
            }
        }
    }

    /// Its poly aftertouch now, 0..127.
    pub(super) fn pressure(&self, poly: &[u8; 128]) -> u8 {
        self.snapshot.unwrap_or_else(|| poly.get(usize::from(self.key)).copied().unwrap_or(0))
    }
}

/// The part voices' shapers in use: two at polyphony 1 (voice 0's two outputs), else one each.
pub(super) fn channels(polyphony: usize) -> usize {
    if polyphony == 1 { 2 } else { 1 }
}

impl ResonatorInstrument {
    /// The voice rules of a block (decision 3), after the part rendered it: `strum` struck
    /// `active` (with the part-wide shaper's random value `random`).
    pub(super) fn voice_rules(&mut self, strum: Option<Strum>, active: usize, random: f32) {
        let set = self.settings;
        let mut struck = None;
        if let Some(s) = strum
            && let Some(v) = self.voices.get_mut(active)
        {
            let old_scale = v.shapers[0].amp_scale();
            for sh in &mut v.shapers {
                sh.note(&set, s.velocity, self.free_phase);
            }
            v.old_scale = old_scale;
            v.ramping = true;
            v.key = s.key;
            v.velocity = s.velocity;
            v.random = random;
            v.owns = true;
            v.gated = true;
            v.release_velocity = 0.0;
            v.snapshot = s.snapshot;
            struck = Some(active);
            // A key sounds on one voice at a time: any other owner of the key is retired.
            for (i, o) in self.voices.iter_mut().enumerate() {
                if i != active && o.owns && o.key == s.key {
                    o.disown(0.0, &self.poly);
                }
            }
        }
        for (i, v) in self.voices.iter_mut().enumerate() {
            if Some(i) == struck {
                continue;
            }
            let k = usize::from(v.key);
            let kept = self.held.get(k).copied().unwrap_or(false) || self.pedalled.get(k).copied().unwrap_or(false);
            if v.owns && !kept {
                let off = self.offs.get(k).copied().flatten().map_or(0.0, |x| f32::from(x) / 127.0);
                v.disown(off, &self.poly);
            }
            if v.gated && !v.owns {
                for sh in &mut v.shapers {
                    sh.release();
                }
                v.gated = false;
            }
        }
    }

    /// A voice's key is held or kept by the pedal (it owns the key).
    fn voice_holding(&self, v: &Voice) -> bool {
        let k = usize::from(v.key);
        v.owns && (self.held.get(k).copied().unwrap_or(false) || self.pedalled.get(k).copied().unwrap_or(false))
    }

    /// Voice `i`'s path for a half block (decision 9): a switch while its key holds it, or at its
    /// strike, crossfades over the half block; otherwise the path stays until its next strike.
    /// Before anything is struck after a reset every voice follows the switch at once.
    fn voice_path(&mut self, i: usize, struck: bool) -> Path {
        let want = self.settings.on;
        let holding = self.voices.get(i).is_some_and(|v| self.voice_holding(v));
        let fresh = self.fresh;
        let Some(v) = self.voices.get_mut(i) else { return Path::Dry };
        let fade = want != v.shaped && !fresh && (struck || holding);
        if fade || fresh {
            v.shaped = want;
        }
        match (fade, v.shaped) {
            (true, true) => Path::In,
            (true, false) => Path::Out,
            (false, true) => Path::Shaped,
            (false, false) => Path::Dry,
        }
    }

    /// Voice `i`'s matrix sources at the half block's start (the voice scope).
    fn voice_sources(&self, v: &Voice) -> [f32; NSRC] {
        let mut s = [0.0f32; NSRC];
        let mut set = |i: usize, x: f32| {
            if let Some(slot) = s.get_mut(i) {
                *slot = x;
            }
        };
        let sh = &v.shapers[0];
        if self.matrix.reads(src::LFO1) {
            set(src::LFO1, sh.lfo_value(&self.settings, 0));
        }
        if self.matrix.reads(src::LFO2) {
            set(src::LFO2, sh.lfo_value(&self.settings, 1));
        }
        set(src::AMP_ENV, sh.amp.level);
        set(src::FILTER_ENV, sh.filter_env.level);
        set(src::VELOCITY, v.velocity);
        set(src::KEY, key_source(f32::from(v.key)));
        set(src::RELEASE_VELOCITY, v.release_velocity);
        set(src::AFTERTOUCH, f32::from(self.pressure) / 127.0);
        set(src::POLY_AFTERTOUCH, f32::from(v.pressure(&self.poly)) / 127.0);
        set(src::MOD_WHEEL, self.wheel);
        set(src::PITCH_BEND, self.bend);
        set(src::RANDOM, v.random);
        for (i, x) in self.macros.iter().enumerate() {
            set(src::MACRO1 + i, *x);
        }
        s
    }

    /// Shapes every voice's taps over half block `h` (frames `h * HALF..`) in place: the voice's
    /// path, its scope's sums, the filter designed and run on a copy, the amp envelope and the
    /// velocity scale (ramped over the strike's first half block), then its LFOs advanced.
    pub(super) fn shape_voices(&mut self, h: usize, struck: Option<usize>, anchored: bool) {
        let set = self.settings;
        let polyphony = self.part.polyphony().min(MAX_POLYPHONY);
        let ch = channels(polyphony);
        let range = h * HALF..(h + 1) * HALF;
        for i in 0..polyphony {
            let path = self.voice_path(i, h == 0 && struck == Some(i));
            let sums = match self.voices.get(i) {
                Some(v) if !self.matrix.is_empty() => self.matrix.evaluate(&self.voice_sources(v)),
                _ => [0.0; NDST],
            };
            let sum = |d: usize| sums.get(d).copied().unwrap_or(0.0);
            let mods = FilterMods { cutoff: sum(dst::CUTOFF), resonance: sum(dst::RESONANCE), env_amount: sum(dst::ENV_AMOUNT) };
            let rates = [RATE_OCTAVES * sum(dst::LFO1_RATE).clamp(-1.0, 1.0), RATE_OCTAVES * sum(dst::LFO2_RATE).clamp(-1.0, 1.0)];
            let amounts = [sum(dst::LFO1_AMOUNT), sum(dst::LFO2_AMOUNT)];
            for c in 0..ch {
                let Some(v) = self.voices.get_mut(i) else { continue };
                let key = f32::from(v.key);
                let (old, ramping) = (v.old_scale, v.ramping && h == 0);
                let Some(sh) = v.shapers.get_mut(c) else { continue };
                let tap = self.part.tap_mut(i, c);
                let Some(half) = tap.get_mut(range.clone()) else { continue };
                // The filter always runs (on its own copy), so it is warm whenever the path turns to it.
                sh.design(&set, key, mods);
                let new = sh.amp_scale();
                for (k, y) in half.iter_mut().enumerate() {
                    let amp = sh.amp_frame(&set);
                    let filtered = sh.filter_frame(&set, true, *y);
                    let t = (k + 1) as f32 / HALF as f32;
                    let scale = if ramping { old + (new - old) * t } else { new };
                    let w = filtered * amp * scale;
                    *y = match path {
                        Path::Dry => *y,
                        Path::Shaped => w,
                        Path::In => *y + (w - *y) * t,
                        Path::Out => w + (*y - w) * t,
                    };
                }
                sh.lfo_amount_mod = amounts;
                sh.advance_lfos(&set, self.tempo, rates, anchored);
            }
            if h == 0
                && let Some(v) = self.voices.get_mut(i)
            {
                v.ramping = false;
            }
        }
    }
}
