//! Feeds frames to the LPC10 speech synth.

// Based on MIT-licensed code (c) 2016 by Emilie Gillet (emilie.o.gillet@gmail.com)

use crate::utils::random::Random;
use std::boxed::Box;
use std::vec;

use super::lpc_speech_synth::{LPC_SPEECH_SYNTH_DEFAULT_F0, LpcSpeechSynth, LpcSpeechSynthFrame};
use super::lpc_speech_synth_phonemes::PHONEMES;
use super::lpc_speech_synth_words::{NUM_WORD_BANKS, WORD_BANKS};
use crate::utils::parameter_interpolator::ParameterInterpolator;
use crate::utils::polyblep::{next_blep_sample, this_blep_sample};
use crate::utils::units::semitones_to_ratio;

const MAX_WORDS: usize = 32;
const MAX_FRAMES: usize = 1024;
const NUM_VOWELS: usize = 5;
const NUM_CONSONANTS: usize = 10;
pub const NUM_PHONEMES: usize = NUM_VOWELS + NUM_CONSONANTS;
const SYNTH_FPS: f32 = 40.0;

#[derive(Debug, Clone)]
pub struct LpcSpeechSynthController<'a> {
    clock_phase: f32,
    sample: [f32; 2],
    next_sample: [f32; 2],
    gain: f32,
    synth: LpcSpeechSynth,

    playback_frame: i32,
    last_playback_frame: i32,
    remaining_frame_samples: usize,

    word_bank: LpcSpeechSynthWordBank<'a>,

    sample_rate_hz: f32,
    tuning: crate::Tuning,
}

impl Default for LpcSpeechSynthController<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl LpcSpeechSynthController<'_> {
    pub fn new() -> Self {
        Self {
            clock_phase: 0.0,
            sample: [0.0; 2],
            next_sample: [0.0; 2],
            gain: 0.0,
            synth: LpcSpeechSynth::new(),
            playback_frame: -1,
            last_playback_frame: -1,
            remaining_frame_samples: 0,
            word_bank: LpcSpeechSynthWordBank::new(WORD_BANKS.as_slice(), NUM_WORD_BANKS),
            sample_rate_hz: 48000.0,
            tuning: crate::Tuning::Firmware,
        }
    }

    /// Sets the pitch reference (see [`crate::Tuning`]); kept across `init`. The firmware's LPC
    /// pitch does not follow its corrected rate: the pitch shift divides the note's frequency (taken
    /// against the corrected rate) by the corrected rate again, so the two cancel, and the synth's
    /// clock is the raw sample clock / 6. At a true 48 kHz LPC speech is therefore already at concert
    /// pitch under the firmware's tuning (on the module, whose clock runs at the corrected rate, it is
    /// 4.6 cents flat). Concert tuning scales the note's frequency through `a0`, so the corrected rate
    /// here is divided by the same factor to keep LPC speech at concert pitch too.
    pub fn set_tuning(&mut self, tuning: crate::Tuning) {
        self.tuning = tuning;
    }

    pub fn init(&mut self, sample_rate_hz: f32) {
        self.sample_rate_hz = sample_rate_hz;
        self.clock_phase = 0.0;
        self.playback_frame = -1;
        self.last_playback_frame = -1;
        self.remaining_frame_samples = 0;
        self.sample.fill(0.0);
        self.next_sample.fill(0.0);
        self.gain = 0.0;
        self.synth.init();
    }

    pub fn reset(&mut self) {
        self.word_bank.reset();
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn render(
        &mut self,
        rng: &mut Random,
        free_running: bool,
        trigger: bool,
        bank: i32,
        frequency: f32,
        prosody_amount: f32,
        speed: f32,
        address: f32,
        formant_shift: f32,
        gain: f32,
        excitation: &mut [f32],
        output: &mut [f32],
    ) {
        let rate_ratio = semitones_to_ratio((formant_shift - 0.5) * 36.0);
        // The synth's own clock: 8 kHz (one sixth of 48 kHz) times the formant shift, as the firmware
        // runs it at 48 kHz. At other rates the per-sample step is scaled by 48000 / rate so the clock
        // stays 8 kHz (the factor is exactly 1 at 48 kHz: the firmware's arithmetic, bit for bit).
        let rate = rate_ratio / 6.0 * (crate::REF_SAMPLE_RATE / self.sample_rate_hz);

        // All utterances have been normalized for an average f0 of 100 Hz.
        // Against the firmware's corrected sample rate (`kCorrectedSampleRate`).
        // Divided by exactly 1 under the firmware's tuning (see `set_tuning`).
        let corrected_sample_rate = crate::CORRECTED_SAMPLE_RATE * (self.sample_rate_hz / crate::REF_SAMPLE_RATE) / self.tuning.pitch_scale();
        let pitch_shift = frequency / (rate_ratio * LPC_SPEECH_SYNTH_DEFAULT_F0 / corrected_sample_rate);
        let time_stretch = semitones_to_ratio(
            -speed * 24.0
                + (if formant_shift < 0.4 {
                    (formant_shift - 0.4) * -45.0
                } else if formant_shift > 0.6 {
                    (formant_shift - 0.6) * -45.0
                } else {
                    0.0
                }),
        );

        if bank != -1 {
            let reset_everything = self.word_bank.load(bank as usize);
            if reset_everything {
                self.playback_frame = -1;
                self.last_playback_frame = -1;
            }
        }

        let num_frames = if bank == -1 { NUM_VOWELS } else { self.word_bank.num_frames() };

        if trigger {
            if bank == -1 {
                // Pick a pseudo-random consonant, and play it for the duration of a
                // frame.
                let r = (address + 3.0 * formant_shift + 7.0 * frequency) * 8.0;
                self.playback_frame = (r as usize % NUM_CONSONANTS) as i32;
                self.playback_frame += NUM_VOWELS as i32;
                self.last_playback_frame = self.playback_frame + 1;
            } else {
                self.word_bank.get_word_boundaries(address, &mut self.playback_frame, &mut self.last_playback_frame);
            }
            self.remaining_frame_samples = 0;
        }

        if self.playback_frame == -1 && self.remaining_frame_samples == 0 {
            let frames = if bank == -1 { PHONEMES.as_slice() } else { self.word_bank.frames() };
            self.synth.play_frame(frames, address * ((num_frames as f32) - 1.0001), true);
        } else {
            if self.remaining_frame_samples == 0 {
                let frames = if bank == -1 { PHONEMES.as_slice() } else { self.word_bank.frames() };
                self.synth.play_frame(frames, self.playback_frame as f32, false);
                self.remaining_frame_samples = (self.sample_rate_hz / SYNTH_FPS * time_stretch) as usize;
                self.playback_frame += 1;
                if self.playback_frame >= self.last_playback_frame {
                    let back_to_scan_mode = bank == -1 || free_running;
                    self.playback_frame = if back_to_scan_mode { -1 } else { self.last_playback_frame };
                }
            }
            self.remaining_frame_samples -= usize::min(output.len(), self.remaining_frame_samples);
        }

        let mut gain_modulation = ParameterInterpolator::new(&mut self.gain, gain, output.len());

        for (output_sample, excitation_sample) in output.iter_mut().zip(excitation.iter_mut()) {
            let mut this_sample = self.next_sample;
            self.next_sample.fill(0.0);

            self.clock_phase += rate;

            if self.clock_phase >= 1.0 {
                self.clock_phase -= 1.0;
                let reset_time = self.clock_phase / rate;
                let mut new_sample = [0.0; 2];
                let (new_sample_0, new_sample_1) = new_sample.split_at_mut(1);

                self.synth.render(rng, prosody_amount, pitch_shift, new_sample_0, new_sample_1);

                let discontinuity = [new_sample[0] - self.sample[0], new_sample[1] - self.sample[1]];
                this_sample[0] += discontinuity[0] * this_blep_sample(reset_time);
                self.next_sample[0] += discontinuity[0] * next_blep_sample(reset_time);
                this_sample[1] += discontinuity[1] * this_blep_sample(reset_time);
                self.next_sample[1] += discontinuity[1] * next_blep_sample(reset_time);
                self.sample = new_sample;
            }

            self.next_sample[0] += self.sample[0];
            self.next_sample[1] += self.sample[1];
            let gain = gain_modulation.next();
            *excitation_sample = this_sample[0] * gain;
            *output_sample = this_sample[1] * gain;
        }
    }
}

#[derive(Debug, Clone)]
pub struct LpcSpeechSynthWordBankData<'a> {
    pub data: &'a [u8],
    pub size: usize,
}

#[derive(Debug, Clone)]
pub struct LpcSpeechSynthWordBank<'a> {
    word_banks: &'a [LpcSpeechSynthWordBankData<'a>],

    num_banks: usize,
    loaded_bank: Option<usize>,
    num_frames: usize,
    num_words: usize,
    word_boundaries: [usize; MAX_WORDS],

    frames: Box<[LpcSpeechSynthFrame]>,
}

impl<'a> LpcSpeechSynthWordBank<'a> {
    pub fn new(word_banks: &'a [LpcSpeechSynthWordBankData<'a>], num_banks: usize) -> Self {
        Self {
            word_banks,
            num_banks,
            loaded_bank: None,
            num_frames: 0,
            num_words: 0,
            word_boundaries: [0; MAX_WORDS],
            frames: vec![LpcSpeechSynthFrame::default(); MAX_FRAMES].into_boxed_slice(),
        }
    }

    pub fn init(&mut self, word_banks: &'a [LpcSpeechSynthWordBankData<'a>], num_banks: usize) {
        self.word_banks = word_banks;
        self.num_banks = num_banks;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.loaded_bank = None;
        self.num_frames = 0;
        self.num_words = 0;
    }

    pub fn load(&mut self, bank: usize) -> bool {
        if bank >= self.num_banks {
            return false;
        }

        if let Some(loaded_bank) = self.loaded_bank
            && bank == loaded_bank
        {
            return false;
        }

        self.num_frames = 0;
        self.num_words = 0;

        let data = self.word_banks[bank].data;
        let mut size = self.word_banks[bank].size;

        let mut data_index = 0;

        while size > 0 {
            self.word_boundaries[self.num_words] = self.num_frames;
            let consumed = self.load_next_word(&data[data_index..]);

            data_index += consumed;
            size -= consumed;
            self.num_words += 1;
        }

        self.word_boundaries[self.num_words] = self.num_frames;
        self.loaded_bank = Some(bank);

        true
    }

    #[inline]
    fn load_next_word(&mut self, data: &[u8]) -> usize {
        let mut bitstream = BitStream::new(data);

        let mut frame = LpcSpeechSynthFrame::default();

        loop {
            let energy = bitstream.get_bits(4);

            if energy == 0 {
                frame.energy = 0;
            } else if energy == 0x0F {
                bitstream.flush();
                break;
            } else {
                frame.energy = ENERGY_LUT[energy];
                let repeat = bitstream.get_bits(1);
                frame.period = PERIOD_LUT[bitstream.get_bits(6)];
                if repeat == 0 {
                    frame.k0 = K0_LUT[bitstream.get_bits(5)];
                    frame.k1 = K1_LUT[bitstream.get_bits(5)];
                    frame.k2 = K2_LUT[bitstream.get_bits(4)];
                    frame.k3 = K3_LUT[bitstream.get_bits(4)];
                    if frame.period != 0 {
                        frame.k4 = K4_LUT[bitstream.get_bits(4)];
                        frame.k5 = K5_LUT[bitstream.get_bits(4)];
                        frame.k6 = K6_LUT[bitstream.get_bits(4)];
                        frame.k7 = K7_LUT[bitstream.get_bits(3)];
                        frame.k8 = K8_LUT[bitstream.get_bits(3)];
                        frame.k9 = K9_LUT[bitstream.get_bits(3)];
                    }
                }
            }

            self.frames[self.num_frames] = frame.clone();
            self.num_frames += 1;
        }

        bitstream.count()
    }

    #[inline]
    pub fn num_frames(&self) -> usize {
        self.num_frames
    }

    #[inline]
    pub fn frames(&mut self) -> &mut [LpcSpeechSynthFrame] {
        &mut self.frames
    }

    #[inline]
    pub fn get_word_boundaries(&self, address: f32, start: &mut i32, end: &mut i32) {
        if self.num_words == 0 {
            *start = -1;
            *end = -1;
        } else {
            let mut word = (address * (self.num_words as f32)) as i32;
            if word >= self.num_words as i32 {
                word = self.num_words as i32 - 1;
            }
            *start = self.word_boundaries[word as usize] as i32;
            *end = self.word_boundaries[word as usize + 1] as i32 - 1;
        }
    }
}

struct BitStream<'a> {
    p: &'a [u8],
    available: i32,
    bits: u16,
    count: usize,
}

impl<'a> BitStream<'a> {
    pub fn new(p: &'a [u8]) -> Self {
        Self { p, available: 0, bits: 0, count: 0 }
    }

    #[inline]
    pub fn flush(&mut self) {
        while self.available > 0 {
            self.get_bits(1);
        }
    }

    #[inline]
    pub fn get_bits(&mut self, num_bits: i32) -> usize {
        let mut shift = num_bits;

        if num_bits > self.available {
            self.bits <<= self.available;
            shift -= self.available;
            self.bits |= Self::reverse(self.p[0]) as u16;
            self.p = &self.p[1..];
            self.count += 1;
            self.available += 8;
        }

        self.bits <<= shift;
        let result = (self.bits >> 8) as u8;
        self.bits &= 0xff;
        self.available -= num_bits;

        result as usize
    }

    pub fn count(&self) -> usize {
        self.count
    }

    #[inline]
    fn reverse(mut b: u8) -> u8 {
        b = b.rotate_left(4);
        b = ((b & 0xcc) >> 2) | ((b & 0x33) << 2);
        b = ((b & 0xaa) >> 1) | ((b & 0x55) << 1);

        b
    }
}

const ENERGY_LUT: [u8; 16] = [0x00, 0x02, 0x03, 0x04, 0x05, 0x07, 0x0a, 0x0f, 0x14, 0x20, 0x29, 0x39, 0x51, 0x72, 0xa1, 0xff];

const PERIOD_LUT: [u8; 64] = [
    0, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 45, 47, 49, 51, 53, 54, 57,
    59, 61, 63, 66, 69, 71, 73, 77, 79, 81, 85, 87, 92, 95, 99, 102, 106, 110, 115, 119, 123, 128, 133, 138, 143, 149, 154, 160,
];

const K0_LUT: [i16; 32] = [
    -32064, -31872, -31808, -31680, -31552, -31424, -31232, -30848, -30592, -30336, -30016, -29696, -29376, -28928, -28480, -27968, -26368, -24256,
    -21632, -18368, -14528, -10048, -5184, 0, 5184, 10048, 14528, 18368, 21632, 24256, 26368, 27968,
];

const K1_LUT: [i16; 32] = [
    -20992, -19328, -17536, -15552, -13440, -11200, -8768, -6272, -3712, -1088, 1536, 4160, 6720, 9216, 11584, 13824, 15936, 17856, 19648, 21248,
    22656, 24000, 25152, 26176, 27072, 27840, 28544, 29120, 29632, 30080, 30464, 32384,
];

const K2_LUT: [i8; 16] = [-110, -97, -83, -70, -56, -43, -29, -16, -2, 11, 25, 38, 52, 65, 79, 92];

const K3_LUT: [i8; 16] = [-82, -68, -54, -40, -26, -12, 1, 15, 29, 43, 57, 71, 85, 99, 113, 126];

const K4_LUT: [i8; 16] = [-82, -70, -59, -47, -35, -24, -12, -1, 11, 23, 34, 46, 57, 69, 81, 92];

const K5_LUT: [i8; 16] = [-64, -53, -42, -31, -20, -9, 3, 14, 25, 36, 47, 58, 69, 80, 91, 102];

const K6_LUT: [i8; 16] = [-77, -65, -53, -41, -29, -17, -5, 7, 19, 31, 43, 55, 67, 79, 90, 102];

const K7_LUT: [i8; 8] = [-64, -40, -16, 7, 31, 55, 79, 102];

const K8_LUT: [i8; 8] = [-64, -44, -24, -4, 16, 37, 57, 77];

const K9_LUT: [i8; 8] = [-51, -33, -15, 4, 22, 32, 59, 77];

// ---- The state record (feature `testing`; ADR 0029, amendment for #742) ----

// Reset via: `word_bank` (`reset` calls `LpcSpeechSynthWordBank::reset`; nothing else: the playback
// position, the clock and the synth are not rewritten and stay encoded).
#[cfg(feature = "testing")]
crate::record_struct!(['a] LpcSpeechSynthController<'a> { clock_phase, sample, next_sample, gain, synth, playback_frame, last_playback_frame, remaining_frame_samples, sample_rate_hz, tuning } reset_via { word_bank });

// `word_banks`: a reference to the immutable word bank data (`WORD_BANKS`), set in `new` and
// never written, the same in every instance (configuration).
// The word bank's record. Encoded: `num_banks` and `word_boundaries`, then, except while the speech
// engine is dormant, `loaded_bank`, `num_frames` and `num_words` (`reset` assigns `None`, 0 and 0;
// every switch to the engine calls it). Configuration: `word_banks`, a reference to the immutable
// word bank data (`WORD_BANKS`), set in `new` and never written, the same in every instance.
// `frames`: not encoded.
// - Derived: `frames[..num_frames]` while `loaded_bank` is `Some(bank)`. `load(bank)` decoded them
//   from that bank's data, and nothing else writes `frames` (`load_next_word` is the only writer;
//   `frames()` lends them to the synth's `play_frame`, which reads them). Restore rebuilds them
//   with `load` itself (`rebuild_frames`) and checks the counts and word boundaries `load` derives
//   against the recorded ones.
// - Unobservable: every other frame: those at and past `num_frames` (left by an earlier, longer
//   bank), and all of them while `loaded_bank` is `None` (after `reset`, and so in a dormant
//   engine). Every read of these frames is in a controller `render` with a word bank (`bank !=
//   -1`), which first calls `load(bank)`: afterwards `loaded_bank` is `Some(bank)` and
//   `frames[..num_frames]` are that bank's. The reads (`render`, the two `play_frame` calls):
//   scan mode plays `address * (num_frames - 1.0001)` with `address` (MORPH) in [0, 1],
//   interpolated, so it reads frames up to `num_frames - 1`; playback plays `playback_frame`, which
//   `get_word_boundaries` sets within the bank's frames (`load` resets it when the bank changes;
//   a consonant from the vowel mode never outlives its render, which moves it past its last
//   frame and back to -1), with a blend of exactly 0, so the next frame, at most `num_frames`, is
//   read and cancelled: `a + (b - a) * 0.0 == a` for the finite values a frame gives
//   (`blend_coefficient`, `play_frame_blend`). Witnesses: poisoned at every block of a transplant
//   into a voice holding another bank (`tests/record_witnesses.rs`) and of every transplant
//   harness witness (`crates/dsp/tests/print_completeness.rs`).
// - Precondition of both classes, on the integrated data (`WORD_BANKS`), pinned by the test
//   `every_integrated_word_bank_has_words_none_empty_and_fewer_frames_than_the_capacity`: every
//   bank has at least one word, no word is empty, and every bank decodes to fewer frames than the
//   capacity (`MAX_FRAMES`). An empty word would start playback at its own end boundary, which for
//   a last word is frame `num_frames`, read unblended; a bank without words leaves `num_frames` 0,
//   and scan mode would read frame 0 unloaded. Below the capacity, `load` stays inside the table
//   and the cancelled read after a word's last frame, at most index `num_frames`, is a table frame.
#[cfg(feature = "testing")]
impl crate::record::Record for LpcSpeechSynthWordBank<'_> {
    fn record(&self, w: &mut crate::record::Writer<'_>) {
        self.record_dormant(w);
        let Self { loaded_bank, num_frames, num_words, .. } = self;
        loaded_bank.record(w);
        num_frames.record(w);
        num_words.record(w);
    }
    fn restore(&mut self, r: &mut crate::record::Reader<'_>) -> Option<()> {
        self.restore_dormant(r)?;
        let Self { loaded_bank, num_frames, num_words, .. } = self;
        loaded_bank.restore(r)?;
        num_frames.restore(r)?;
        num_words.restore(r)?;
        self.rebuild_frames()
    }
    fn record_dormant(&self, w: &mut crate::record::Writer<'_>) {
        let Self { word_banks: _, num_banks, loaded_bank: _, num_frames: _, num_words: _, word_boundaries, frames: _ } = self;
        num_banks.record(w);
        word_boundaries.record(w);
    }
    fn restore_dormant(&mut self, r: &mut crate::record::Reader<'_>) -> Option<()> {
        let Self { word_banks: _, num_banks, loaded_bank: _, num_frames: _, num_words: _, word_boundaries, frames: _ } = self;
        num_banks.restore(r)?;
        word_boundaries.restore(r)
    }
    fn poison(&mut self, p: &mut crate::record::Poison) {
        let Self { word_banks: _, num_banks, loaded_bank, num_frames, num_words, word_boundaries, frames: _ } = self;
        num_banks.poison(p);
        word_boundaries.poison(p);
        loaded_bank.poison(p);
        num_frames.poison(p);
        num_words.poison(p);
    }
    fn poison_dormant(&mut self, p: &mut crate::record::Poison) {
        let Self { word_banks: _, num_banks: _, loaded_bank, num_frames, num_words, word_boundaries: _, frames: _ } = self;
        loaded_bank.poison(p);
        num_frames.poison(p);
        num_words.poison(p);
    }
}

#[cfg(feature = "testing")]
impl LpcSpeechSynthWordBank<'_> {
    /// Rebuilds the derived frames from the restored `loaded_bank` with `load` (see the record's
    /// comment); `None` when the bank does not load or `load` derives other counts or boundaries
    /// than the record holds.
    fn rebuild_frames(&mut self) -> Option<()> {
        let Some(bank) = self.loaded_bank else {
            return Some(());
        };
        let (frames, words, boundaries) = (self.num_frames, self.num_words, self.word_boundaries);
        self.loaded_bank = None;
        let same = self.load(bank) && self.num_frames == frames && self.num_words == words && self.word_boundaries == boundaries;
        same.then_some(())
    }

    /// Poison witnesses only: poisons the frames no read reaches before a load rewrites them (see
    /// the record's comment): all of them when `all` (a dormant engine) or no bank is loaded,
    /// otherwise those at and past `num_frames`.
    pub(crate) fn poison_unread_frames(&mut self, all: bool, p: &mut crate::record::Poison) {
        use crate::record::Record;
        let from = if all || self.loaded_bank.is_none() { 0 } else { self.num_frames };
        self.frames.iter_mut().skip(from).for_each(|f| f.poison(p));
    }
}

#[cfg(feature = "testing")]
impl LpcSpeechSynthController<'_> {
    /// Poison witnesses only (see [`LpcSpeechSynthWordBank::poison_unread_frames`]).
    pub(crate) fn poison_unread_frames(&mut self, all: bool, p: &mut crate::record::Poison) {
        self.word_bank.poison_unread_frames(all, p);
    }
}

#[cfg(test)]
mod tests {
    use super::{LpcSpeechSynthController, LpcSpeechSynthWordBank, MAX_FRAMES, NUM_WORD_BANKS, WORD_BANKS};
    use crate::utils::random::Random;

    const SAMPLE_RATE: f32 = 48_000.0;
    const BLOCK_SIZE: usize = 24;
    const SEED: u32 = 0x1234_5678;

    fn render_word(controller: &mut LpcSpeechSynthController, rng: &mut Random, trigger: bool) -> ([f32; BLOCK_SIZE], [f32; BLOCK_SIZE]) {
        let mut excitation = [0.0; BLOCK_SIZE];
        let mut output = [0.0; BLOCK_SIZE];
        controller.render(rng, false, trigger, 0, 220.0 / SAMPLE_RATE, 0.0, 0.0, 0.25, 0.5, 1.0, &mut excitation, &mut output);
        (excitation, output)
    }

    #[test]
    fn init_restores_firmware_playback_state() {
        let mut controller = LpcSpeechSynthController::new();
        controller.clock_phase = 0.25;
        controller.playback_frame = 7;
        controller.last_playback_frame = 11;
        controller.remaining_frame_samples = 99;
        controller.sample = [0.25, -0.5];
        controller.next_sample = [0.75, -1.0];
        controller.gain = 0.75;

        controller.init(44_100.0);

        assert_eq!(controller.sample_rate_hz, 44_100.0);
        assert_eq!(controller.clock_phase, 0.0);
        assert_eq!(controller.playback_frame, -1);
        assert_eq!(controller.last_playback_frame, -1);
        assert_eq!(controller.remaining_frame_samples, 0);
        assert_eq!(controller.sample, [0.0; 2]);
        assert_eq!(controller.next_sample, [0.0; 2]);
        assert_eq!(controller.gain, 0.0);
    }

    #[test]
    fn reinitialized_controller_matches_fresh_output() {
        let mut reinitialized = LpcSpeechSynthController::new();
        reinitialized.init(SAMPLE_RATE);

        let mut rng = Random::new(SEED);
        for block in 0..8 {
            let _ = render_word(&mut reinitialized, &mut rng, block == 0);
        }
        assert!(reinitialized.remaining_frame_samples > 0);

        reinitialized.init(SAMPLE_RATE);

        let mut fresh = LpcSpeechSynthController::new();
        fresh.init(SAMPLE_RATE);

        let actual = render_word(&mut reinitialized, &mut Random::new(SEED), false);
        let expected = render_word(&mut fresh, &mut Random::new(SEED), false);

        assert_eq!(actual, expected);
    }

    /// The precondition the word bank record's frame classes rest on (see the record's comment;
    /// ADR 0029, section 23, X-4).
    #[test]
    fn every_integrated_word_bank_has_words_none_empty_and_fewer_frames_than_the_capacity() {
        for bank in 0..NUM_WORD_BANKS {
            let mut words = LpcSpeechSynthWordBank::new(WORD_BANKS.as_slice(), NUM_WORD_BANKS);
            assert!(words.load(bank), "bank {bank} does not load");
            assert!(words.num_words > 0, "bank {bank} has no word");
            for word in 0..words.num_words {
                let (start, end) = (words.word_boundaries[word], words.word_boundaries[word + 1]);
                assert!(start < end, "bank {bank}: word {word} is empty (frames {start}..{end})");
            }
            assert!(words.num_frames < MAX_FRAMES, "bank {bank}: {} frames, capacity {MAX_FRAMES}", words.num_frames);
        }
    }
}
