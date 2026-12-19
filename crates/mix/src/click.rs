//! The metronome click (#801): each blip is written whole, once, into the plan's click line at the
//! frame where Main plays the music of its beat (its render frame plus the plan's delay
//! compensation in force in the block that renders the beat), and the line is added to Main after
//! the masters as the output reaches it.
use super::*;

/// Blip length in seconds.
const LEN_S: f64 = 0.03;

/// A blip's length in samples at `rate` Hz.
pub(crate) fn blip_len(rate: f64) -> usize {
    (LEN_S * rate) as usize
}

/// Sound settings: gain (the session's click level), then the accent and normal (hz, velocity)
/// pairs. The transport's trim is applied as the line is played ([`ClickLine::play`]).
fn sound(s: &Session) -> (f64, (f64, f64), (f64, f64)) {
    let gain = f64::from(db_to_gain(s.edit.value("click.volume_db", -6.0).clamp(-60.0, 12.0) as f32));
    let accent = (note_hz(s.edit.value("click.accent_note", 84.0)), s.edit.value("click.accent_velocity", 127.0));
    let normal = (note_hz(s.edit.value("click.normal_note", 72.0)), s.edit.value("click.normal_velocity", 100.0));
    (gain, accent, normal)
}

/// The count-in's beats starting in this block (`elapsed` samples of the count-in precede it),
/// each written into `line` `delay` samples after its frame. Allocation-free.
pub(crate) fn render_count_in(s: &Session, c: CountInClick, frames: usize, line: &mut ClickLine, delay: usize) -> usize {
    let rate = s.sample_rate.as_f64();
    let (gain, accent, normal) = sound(s);
    let beat = c.beat.max(1);
    let end = c.elapsed.saturating_add(frames as i64);
    let mut short = 0;
    // The first beat at or after the block's start: a blip is written whole when its beat starts.
    let mut k = (c.elapsed.max(0).saturating_add(beat - 1)) / beat;
    while k.saturating_mul(beat) < end {
        let at = k * beat;
        let first = k % i64::from(c.per_bar.max(1)) == 0;
        let (hz, vel) = if first { accent } else { normal };
        let amp = gain * (vel.clamp(1.0, 127.0) / 127.0);
        short = short.max(line.blip(usize::try_from(at - c.elapsed).unwrap_or(0), delay, hz, amp as f32, rate));
        k += 1;
    }
    short
}

/// While following (clock follow, rig builds): whether a blip was written since the last start.
/// The first followed block after a start may still enter the blip of a beat that began just
/// before it (its first frame is a fraction of a tick after the downbeat); later blocks only write
/// blips whose beat starts in them, so no beat sounds twice. A blip's tail is never derived again
/// from the musical position, whose rate can change tenfold between two blocks: each blip is
/// written whole, in output frames, into the click line.
#[derive(Clone, Copy, Debug, Default)]
pub struct Follow {
    started: bool,
}

/// The click's beats starting in the block of `frames` at `pos`, each written into `line` `delay`
/// samples after its frame. Returns the delay asked for when the line could not hold it (else 0).
/// `span` (clock follow, rig builds): the block covers that many session samples instead of
/// `frames`, and each beat sounds at its musical place in it, the blip itself at unit speed.
pub(crate) fn render(s: &Session, pos: Samples, frames: usize, span: Option<i64>, line: &mut ClickLine, delay: usize, follow: &mut Follow) -> usize {
    if span.is_none() {
        *follow = Follow::default();
    }
    let sr = s.sample_rate;
    let rate = sr.as_f64();
    // Session samples per output frame while following (`None`: one).
    let warp = span.filter(|n| *n != frames as i64 && *n > 0 && frames > 0).map(|n| n as f64 / frames as f64);
    let end = pos.saturating_add(span.unwrap_or(frames as i64));
    let (gain, accent, normal) = sound(s);
    let mut short = 0;
    // While following, the first block after a start looks one blip length back for a blip still
    // ringing; otherwise from the beat at or before the block's start. Not floored at bar 1: the
    // click sounds in the pre-count zone too (ADR 0052 decision 5).
    let len = blip_len(rate) as i64;
    let entering = span.is_some() && !follow.started;
    let reach = if entering { warp.map_or(len, |w| (len as f64 * w).ceil() as i64) } else { 0 };
    let t0 = s.tempo.samples_to_ticks(pos.saturating_sub(reach), sr).saturating_sub(1);
    let mut tick = t0.saturating_sub(s.tempo.bar_beat_at_tick(t0).tick);
    // Blocks hold a few beats at most; the guard only protects against a malformed tempo map.
    for _ in 0..4096 {
        let at = s.tempo.tick_to_samples(tick, sr);
        if at >= end {
            break;
        }
        if at >= pos {
            let (hz, vel) = if s.tempo.bar_beat_at_tick(tick).beat == 1 { accent } else { normal };
            let amp = gain * (vel.clamp(1.0, 127.0) / 127.0);
            let rel = warp.map_or(at - pos, |w| ((at - pos) as f64 / w).floor() as i64);
            short = short.max(line.blip(usize::try_from(rel).unwrap_or(0), delay, hz, amp as f32, rate));
            follow.started |= span.is_some();
        } else if entering && at.saturating_add(reach) > pos {
            let (hz, vel) = if s.tempo.bar_beat_at_tick(tick).beat == 1 { accent } else { normal };
            let amp = gain * (vel.clamp(1.0, 127.0) / 127.0);
            let before = warp.map_or(pos - at, |w| ((pos - at) as f64 / w).ceil() as i64);
            short = short.max(line.blip_begun(usize::try_from(before).unwrap_or(0), delay, hz, amp as f32, rate));
            follow.started = true;
        }
        tick = tick.saturating_add(s.tempo.meter_at_tick(tick).ticks_per_beat());
    }
    short
}

/// The click on its way to Main (#801): a mono ring holding what the click will play from the next
/// output sample on. A blip is written whole into it, once, when its beat is rendered, at the
/// beat's frame plus the delay compensation in force then; each block plays (and clears) the
/// ring's next samples into Main. So a change of delay compensation never moves or repeats a click
/// already written: the clicks rendered before it keep their place, the ones after it take the new
/// delay, and none sounds twice or not at all. Sized by the compiler, off the audio thread, for
/// the plan's longest delay ([`ClickLine::new`]); a longer delay is clamped and reported.
#[derive(Default)]
pub(crate) struct ClickLine {
    ring: Vec<f32>,
    /// Ring index of the next output sample.
    read: usize,
    /// Samples from `read` that may hold a blip; the rest of the ring is silence.
    pending: usize,
    /// A blip's length at the plan's rate.
    len: usize,
    /// The largest block the plan renders.
    block: usize,
}

impl ClickLine {
    /// A line for delays up to `cap` samples, at `rate` Hz, in blocks up to `block`: `cap` + one
    /// blip + one block samples. Control thread.
    pub(crate) fn new(cap: usize, rate: f64, block: usize) -> Self {
        let len = blip_len(rate);
        ClickLine { ring: vec![0.0; cap.saturating_add(len).saturating_add(block)], read: 0, pending: 0, len, block }
    }

    /// Bytes [`ClickLine::new`] allocates, for the plan's storage accounting.
    pub(crate) fn bytes(cap: usize, rate: f64, block: usize) -> usize {
        cap.saturating_add(blip_len(rate)).saturating_add(block).saturating_mul(size_of::<f32>())
    }

    /// The longest delay the line holds for a blip starting anywhere in a block.
    fn longest(&self) -> usize {
        self.ring.len().saturating_sub(self.len).saturating_sub(self.block)
    }

    /// Writes one blip whose first sample plays `rel + delay` samples from the next output sample.
    /// A delay longer than the line holds is clamped; it is returned (else 0) so the shortfall is
    /// reported and the next plan sizes the line for it.
    fn blip(&mut self, rel: usize, delay: usize, hz: f64, amp: f32, rate: f64) -> usize {
        if rel >= self.block.max(1) {
            return 0;
        }
        self.write(rel as i64, delay, hz, amp, rate)
    }

    /// Writes the rest of a blip whose first sample was `before` samples before the next output
    /// sample, `delay` samples later (clock follow: the first followed block after a start). What
    /// falls before the next output sample is not written.
    fn blip_begun(&mut self, before: usize, delay: usize, hz: f64, amp: f32, rate: f64) -> usize {
        self.write(-(before.min(self.len) as i64), delay, hz, amp, rate)
    }

    fn write(&mut self, rel: i64, delay: usize, hz: f64, amp: f32, rate: f64) -> usize {
        let size = self.ring.len();
        if size == 0 {
            return 0;
        }
        let short = if delay > self.longest() { delay } else { 0 };
        let start = rel.saturating_add(delay.min(self.longest()) as i64);
        let w = std::f64::consts::TAU * hz / rate;
        for i in 0..self.len {
            let Ok(at) = usize::try_from(start + i as i64) else { continue };
            let env = (-6.0 * i as f64 / self.len as f64).exp() as f32;
            let v = ((w * i as f64).sin() as f32) * env * amp;
            if let Some(d) = self.ring.get_mut((self.read + at) % size) {
                *d += v;
            }
        }
        self.pending = self.pending.max(usize::try_from(start + self.len as i64).unwrap_or(0));
        short
    }

    /// Whether anything is still to play.
    pub(crate) fn sounding(&self) -> bool {
        self.pending > 0
    }

    /// Adds the next `frames` samples, times `trim`, to every channel of `main`, and clears them.
    pub(crate) fn play(&mut self, main: &mut [Vec<f32>], frames: usize, trim: f32) {
        let size = self.ring.len();
        if size == 0 {
            return;
        }
        for i in 0..frames.min(self.pending) {
            let at = (self.read + i) % size;
            let v = self.ring.get(at).copied().unwrap_or(0.0) * trim;
            if let Some(x) = self.ring.get_mut(at) {
                *x = 0.0;
            }
            for ch in main.iter_mut() {
                if let Some(d) = ch.get_mut(i) {
                    *d += v;
                }
            }
        }
        self.read = (self.read + frames) % size;
        self.pending = self.pending.saturating_sub(frames);
    }

    /// Drops what is still to play (a Stop or Locate: the delayed music is dropped too).
    pub(crate) fn clear(&mut self) {
        let size = self.ring.len();
        for i in 0..self.pending.min(size) {
            if let Some(x) = self.ring.get_mut((self.read + i) % size) {
                *x = 0.0;
            }
        }
        self.pending = 0;
    }

    /// Takes over what `old` still has to play (a plan replaced while clicks are on their way), as
    /// far as this line holds it. Copies only; allocates nothing.
    pub(crate) fn take_pending(&mut self, old: &ClickLine) {
        self.clear();
        let (size, osize) = (self.ring.len(), old.ring.len());
        if size == 0 || osize == 0 {
            return;
        }
        let n = old.pending.min(size);
        for i in 0..n {
            let v = old.ring.get((old.read + i) % osize).copied().unwrap_or(0.0);
            if let Some(x) = self.ring.get_mut((self.read + i) % size) {
                *x = v;
            }
        }
        self.pending = n;
    }
}

/// Click pitch for a MIDI note setting (clamped to the MIDI range).
fn note_hz(note: f64) -> f64 {
    transit_dsp::midi_to_hz(note.clamp(0.0, 127.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::PlanRig;

    /// Renders `len` frames from zero the way playback does (metronome on), in blocks of `block`.
    fn render_playback(s: &Session, len: usize, block: usize, recording: bool) -> Vec<Vec<f32>> {
        render_playback_from(s, 0, len, block, recording)
    }

    /// [`render_playback`] from `from`, which may be before bar 1.
    fn render_playback_from(s: &Session, from: i64, len: usize, block: usize, recording: bool) -> Vec<Vec<f32>> {
        let mut rig = PlanRig::new(block);
        rig.publish(s);
        rig.eng.metronome = true;
        rig.eng.recording = recording;
        let mut out = vec![vec![0.0f32; len]; 2];
        let mut done = 0usize;
        while done < len {
            let n = (len - done).min(block);
            let tmp = rig.render(from + done as i64);
            for (o, t) in out.iter_mut().zip(tmp.iter()) {
                if let (Some(d), Some(src)) = (o.get_mut(done..done + n), t.get(..n)) {
                    d.copy_from_slice(src);
                }
            }
            done += n;
        }
        out
    }

    #[test]
    fn click_sounds_on_every_beat_only_in_playback() {
        let mut s = Session::default();
        let beat = s.sample_rate.as_f64() as usize * 60 / 120; // 120 BPM quarter notes
        let len = beat * 8;
        s.edit.click = true;
        // Offline renders (bounces, stems) never print the metronome.
        let offline = render_range(&s, Range::new(0, len as i64), 512);
        assert!(offline.iter().all(|c| c.iter().all(|x| *x == 0.0)));

        let out = render_playback(&s, len, 512, false);
        for b in 0..8usize {
            let at = b * beat;
            let on: f32 = out[0][at..at + 200].iter().map(|x| x.abs()).fold(0.0, f32::max);
            let off: f32 = out[0][at + beat / 2..at + beat / 2 + 200].iter().map(|x| x.abs()).fold(0.0, f32::max);
            assert!(on > 0.1, "beat {b} should click, peak {on}");
            assert_eq!(off, 0.0, "between beats must stay silent");
            assert_eq!(out[0][at], out[1][at], "both channels get the click");
        }
        // Blocks that start mid-beat render the same clicks as a single pass.
        let split = render_playback(&s, len, 97, false);
        assert_eq!(out, split);
    }

    /// ADR 0052 decision 5: the click sounds in the pre-count zone. At 120 BPM and 4/4, playback
    /// from a bar before bar 1 clicks on every beat, the zone's first beat (tick -3840) included,
    /// with the accent on bar 0's first beat and on bar 1's. Compared in process, never by hash.
    #[test]
    fn click_sounds_on_every_beat_of_the_pre_count_zone() {
        let mut s = Session::default();
        s.edit.click = true;
        let beat = s.sample_rate.as_f64() as usize * 60 / 120;
        let from = -4 * beat as i64;
        let out = render_playback_from(&s, from, beat * 5, 512, false);
        let peak = |a: usize, b: usize| out[0][a..b].iter().map(|x| x.abs()).fold(0.0, f32::max);
        let beats: Vec<f32> = (0..5).map(|b| peak(b * beat, b * beat + 200)).collect();
        for (b, on) in beats.iter().enumerate() {
            assert!(*on > 0.1, "beat {b} from tick -3840 should click, peaks {beats:?}");
            assert_eq!(peak(b * beat + beat / 2, b * beat + beat / 2 + 200), 0.0, "between beats must stay silent");
        }
        assert!(beats[0] > beats[1] && beats[4] > beats[3], "bar 0 and bar 1 start accented: {beats:?}");
        assert_eq!(render_playback_from(&s, from, beat * 5, 97, false), out, "blocks that start mid-beat render the same clicks");
    }

    #[test]
    fn click_only_during_record_follows_recording() {
        let mut s = Session::default();
        s.edit.click = true;
        s.edit.set_flag("click.only_during_record", true);
        let idle = render_playback(&s, 48_000, 512, false);
        assert!(idle.iter().all(|c| c.iter().all(|x| *x == 0.0)));
        let rec = render_playback(&s, 48_000, 512, true);
        assert!(rec.iter().any(|c| c.iter().any(|x| x.abs() > 0.1)));
    }
}
