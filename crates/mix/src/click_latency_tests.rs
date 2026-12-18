//! #801: the metronome click is heard on the beat of the music it counts, whatever the session's
//! plug-in latency. Every path to Main is padded to the plan's total delay `A` (ADR 0015 section
//! 6); the click joins Main after the masters, so it is delayed by the same `A`.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::tests::PlanRig;
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_audio_io::AudioBuffer;
use transit_model::{Insert, SourceId};

/// Samples per beat at the default 120 BPM, 48 kHz.
const BEAT: usize = 24_000;
/// Delay line of the fake: longer than any latency the tests ask of it plus a block.
const FAKE_RING: usize = 8_192;

/// A pure delay that reports what it does: its input comes out `lat` samples later. The latency
/// is shared so a test can change it while playing (a plug-in reporting new latency).
pub(crate) struct Delay {
    inner: Box<dyn Plugin>,
    lat: Arc<AtomicUsize>,
    ring: Vec<f32>,
    at: usize,
}

impl Delay {
    pub(crate) fn new(lat: Arc<AtomicUsize>) -> Self {
        Delay { inner: transit_dsp::create("gain").unwrap(), lat, ring: vec![0.0; FAKE_RING], at: 0 }
    }
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.ring.fill(0.0);
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let lat = self.lat.load(Ordering::Relaxed).min(FAKE_RING - 1);
        let Some(ch) = io.first_mut() else { return };
        for x in ch.iter_mut().take(frames) {
            self.ring[self.at] = *x;
            *x = self.ring[(self.at + FAKE_RING - lat) % FAKE_RING];
            self.at = (self.at + 1) % FAKE_RING;
        }
    }
    fn latency(&self) -> usize {
        self.lat.load(Ordering::Relaxed)
    }
}

/// Two mono tracks playing a unit impulse on each of the first `beats` beats: the first through
/// the latent fake, panned hard left; the second dry, hard right. The click is on.
pub(crate) fn impulse_session(beats: usize, pdc: bool) -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.click = true;
    s.edit.delay_compensation = pdc;
    let mut src = vec![0.0f32; beats * BEAT + 1];
    for b in 0..beats {
        src[b * BEAT] = 1.0;
    }
    s.pool.insert(SourceId(801), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![src.clone()] })));
    let mut latent = None;
    for pan in [-1.0f32, 1.0] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let cid = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "beats", SourceId(801), 0, 0, src.len() as i64));
        tr.mixer.pan = vec![pan];
        if latent.is_none() {
            tr.mixer.inserts[0] = Some(Insert::new("clap:test.delay"));
            latent = Some(t);
        }
    }
    (s, latent.unwrap())
}

/// A rig playing `s` with the fake on `latent` at `lat`, the metronome as `click` says (off, its
/// trim is 0 too, which silences a count-in as well).
pub(crate) fn rig(s: &Session, latent: TrackId, lat: &Arc<AtomicUsize>, block: usize, click: bool) -> PlanRig {
    let mut rig = PlanRig::new(block).fake(latent, 0, Delay::new(Arc::clone(lat)));
    rig.publish(s);
    rig.eng.metronome = click;
    rig.eng.metronome_gain = if click { 1.0 } else { 0.0 };
    rig
}

/// Plays `len` samples from `from` in blocks of `block` (stereo Main).
pub(crate) fn play(rig: &mut PlanRig, from: i64, len: usize, block: usize) -> [Vec<f32>; 2] {
    let mut out = [vec![0.0f32; len], vec![0.0f32; len]];
    let mut buf = vec![vec![0.0f32; block]; rig.eng.main_channels().max(2)];
    let mut done = 0;
    while done < len {
        let n = (len - done).min(block);
        rig.eng.render_active(from + done as i64, n, &mut buf);
        for (o, b) in out.iter_mut().zip(buf.iter()) {
            o[done..done + n].copy_from_slice(&b[..n]);
        }
        done += n;
    }
    out
}

/// Where unit impulses sit in a channel.
pub(crate) fn impulses(ch: &[f32]) -> Vec<usize> {
    ch.iter().enumerate().filter(|(_, v)| v.abs() > 0.5).map(|(i, _)| i).collect()
}

/// The click's onsets in `diff` (Main with the click less Main without it): the sample before the
/// first nonzero one after at least 64 silent samples (a blip's first sample is sin 0 = 0).
pub(crate) fn onsets(diff: &[f32]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut quiet = usize::MAX;
    for (i, v) in diff.iter().enumerate() {
        if *v != 0.0 {
            if quiet >= 64 && i > 0 {
                out.push(i - 1);
            }
            quiet = 0;
        } else {
            quiet = quiet.saturating_add(1);
        }
    }
    out
}

/// One case of the reproduction: (click onsets, latent impulses, dry impulses) in Main.
fn case(block: usize, lat: usize, pdc: bool) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let beats = 3;
    let (s, latent) = impulse_session(beats, pdc);
    let len = (beats - 1) * BEAT + 4_800 + 2_000;
    let shared = Arc::new(AtomicUsize::new(lat));
    let with = play(&mut rig(&s, latent, &shared, block, true), 0, len, block);
    let without = play(&mut rig(&s, latent, &shared, block, false), 0, len, block);
    let diff: Vec<f32> = with[1].iter().zip(&without[1]).map(|(a, b)| a - b).collect();
    (onsets(&diff), impulses(&without[0]), impulses(&without[1]))
}

/// The reproduction (#801): a click and two tracks playing an impulse on each beat, one through a
/// fake that reports `L` samples of latency and delays by exactly that. With delay compensation on,
/// the dry track is padded to `L`, so both impulses leave Main at beat + `L`: the click's onset must
/// too. With it off nothing is padded (`A` = 0): the dry impulse and the click stay on the beat and
/// the latent track is `L` late, as delay compensation off means. Every block size, every latency.
#[test]
fn the_click_lands_on_the_beat_of_the_music_it_counts() {
    let mut table = Vec::new();
    let mut wrong = 0;
    for pdc in [true, false] {
        for lat in [0usize, 37, 600, 1_500, 4_800] {
            for block in [1usize, 32, 97, 512, 1024] {
                let (click, latent, dry) = case(block, lat, pdc);
                let a = if pdc { lat } else { 0 };
                let beats: Vec<usize> = (0..3).map(|b| b * BEAT).collect();
                let want_click: Vec<usize> = beats.iter().map(|b| b + a).collect();
                let want_latent: Vec<usize> = beats.iter().map(|b| b + lat).collect();
                assert_eq!(latent, want_latent, "fixture: the latent track, pdc {pdc}, L {lat}, block {block}");
                assert_eq!(dry, want_click, "fixture: the dry track is padded to A, pdc {pdc}, L {lat}, block {block}");
                let off: Vec<i64> = click.iter().zip(&dry).map(|(c, d)| *c as i64 - *d as i64).collect();
                let ok = click == want_click;
                wrong += usize::from(!ok);
                table.push(format!(
                    "pdc {pdc:5} L {lat:5} block {block:4}: click {click:?} music {dry:?} click-music {off:?}{}",
                    if ok { "" } else { "  WRONG" }
                ));
            }
        }
    }
    assert_eq!(wrong, 0, "the click is off the music it counts:\n{}", table.join("\n"));
}

/// What a scripted run does before a block that starts `done` samples in: the render position, and
/// how many samples may render before the script must be asked again (a wrap, a change).
type Step = (i64, usize);

/// Plays `len` samples in blocks of up to `block`, asking `next(rig, done)` before each block (it
/// may change the latency, the count-in or the transport). Returns the right channel (the dry track
/// and the click).
fn play_with(rig: &mut PlanRig, len: usize, block: usize, mut next: impl FnMut(&mut PlanRig, usize) -> Step) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    let mut buf = vec![vec![0.0f32; block]; rig.eng.main_channels().max(2)];
    let mut done = 0;
    while done < len {
        let (pos, until) = next(rig, done);
        let n = (len - done).min(block).min(until.max(1));
        rig.eng.render_active(pos, n, &mut buf);
        out[done..done + n].copy_from_slice(&buf[1][..n]);
        done += n;
    }
    out
}

/// The click's onsets and the dry track's impulses of one scripted run, with the click and
/// without it (the same script on a fresh rig).
fn scripted(lat: usize, len: usize, block: usize, script: impl Fn(&mut PlanRig, &Arc<AtomicUsize>, usize) -> Step) -> (Vec<usize>, Vec<usize>) {
    let (s, latent) = impulse_session(8, true);
    let run = |click: bool| {
        let shared = Arc::new(AtomicUsize::new(lat));
        let mut r = rig(&s, latent, &shared, block, click);
        play_with(&mut r, len, block, |r, done| script(r, &shared, done))
    };
    let (with, without) = (run(true), run(false));
    let diff: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
    (onsets(&diff), impulses(&without))
}

/// Samples from `done` to the first of `marks` after it.
fn until(done: usize, marks: &[usize]) -> usize {
    marks.iter().filter(|m| **m > done).map(|m| m - done).min().unwrap_or(usize::MAX)
}

/// A plug-in reports new latency while playing (#801): each click is written once, when its beat
/// is rendered, with the delay compensation in force in that block; none is moved, repeated or
/// lost by the change. 4,800 samples, then 600 from 24,500 (the beat at 24,000 is still on its way
/// to the output: a read of the line at the new delay would lose it), then 4,800 again from 73,000
/// (the beat at 72,000 was heard at 72,600: a read at the new delay would play it again at 76,800).
#[test]
fn a_latency_change_during_play_neither_doubles_nor_drops_a_click() {
    for block in [1usize, 97, 480, 1024] {
        let len = 4 * BEAT + 4_800 + 2_000;
        let (click, _) = scripted(4_800, len, block, |_, lat, done| {
            if done == 24_500 {
                lat.store(600, Ordering::Relaxed);
            }
            if done == 73_000 {
                lat.store(4_800, Ordering::Relaxed);
            }
            (done as i64, until(done, &[24_500, 73_000]))
        });
        let want = vec![4_800, 24_000 + 4_800, 48_000 + 600, 72_000 + 600, 96_000 + 4_800];
        assert_eq!(click, want, "every beat once, at its render frame plus the delay then (block {block})");
    }
}

/// Across loop wraps, a running Locate (the delayed music plays on, and so do the clicks already on
/// their way), a Stop (the mix's reset drops both) and a start from stopped, the click's onsets are
/// exactly the dry track's impulses: the music it counts. The loop is the first two beats; the
/// Locate jumps to beat 6 2,000 samples into the third lap (past lap 3's beat 0 blip, so the two
/// onsets can be told apart); the Stop comes 1,000 samples later, which with 4,800 samples of
/// latency drops lap 3's beat 0 and beat 6 (on their way, the music too); play restarts at beat 7
/// after 5,000 stopped samples and runs until just before beat 8.
#[test]
fn the_click_stays_with_the_music_across_a_wrap_a_locate_a_stop_and_a_start() {
    for (lat, block) in [(600usize, 97usize), (4_800, 512), (37, 1)] {
        let lap = 2 * BEAT;
        let locate = 2 * lap + 2_000;
        let stop = locate + 1_000;
        let stopped = stop + 5_000;
        let len = stopped + 8_000;
        let (click, music) = scripted(lat, len, block, |r, _, done| {
            r.eng.monitor_only = (stop..stopped).contains(&done);
            if done == stop {
                r.eng.reset();
            }
            let wrap = if done < locate { lap - done % lap } else { usize::MAX };
            let next = until(done, &[locate, stop, stopped]).min(wrap);
            let pos = if done < locate {
                done % lap
            } else if done < stop {
                6 * BEAT + done - locate
            } else if done < stopped {
                6 * BEAT + stop - locate
            } else {
                7 * BEAT + done - stopped
            };
            (pos as i64, next)
        });
        // Rendered at: laps 1 and 2 beats 0 and 1, lap 3 beat 0, beat 6 at the Locate, beat 7 at the
        // restart; heard `lat` later, unless the Stop came first.
        let rendered = [0, BEAT, lap, lap + BEAT, 2 * lap, locate];
        let want: Vec<usize> = rendered.iter().map(|x| x + lat).filter(|due| *due < stop).chain([stopped + lat]).collect();
        assert_eq!(music, want, "fixture: the music, L {lat}, block {block}");
        assert_eq!(click, music, "the click against the music, L {lat}, block {block}");
    }
}

/// The record count-in (#801, ADR 0052): parked at the record start with the transport stopped, the
/// count-in's clicks go into the same line and come out delayed like the music, so its beats lead
/// evenly into bar 1's click and bar 1's music. One bar of count-in at 120 BPM before playing from 0.
#[test]
fn the_count_in_leads_into_bar_one_of_the_music_under_latency() {
    for (lat, block) in [(0usize, 512usize), (600, 97), (4_800, 1024), (1_500, 1)] {
        let bar = 4 * BEAT;
        let len = bar + 2 * BEAT + 4_800 + 2_000;
        let (click, music) = scripted(lat, len, block, |r, _, done| {
            let counting = done < bar;
            r.eng.monitor_only = counting;
            r.eng.count_in = counting.then_some(CountInClick { elapsed: done as i64, beat: BEAT as i64, per_bar: 4 });
            (if counting { 0 } else { (done - bar) as i64 }, until(done, &[bar]))
        });
        let want: Vec<usize> = (0..7).map(|b| b * BEAT + lat).collect();
        assert_eq!(music[..], want[4..], "fixture: bar 1's music, L {lat}, block {block}");
        assert_eq!(click, want, "four count-in beats, then bar 1 with its music, L {lat}, block {block}");
    }
}

/// The pre-count zone (ADR 0052 decision 5): played from a bar before bar 1, the zone's clicks are
/// delayed like every other, so they lead evenly into bar 1, whose click is on bar 1's music.
#[test]
fn the_pre_count_zone_leads_into_bar_one_of_the_music_under_latency() {
    for (lat, block) in [(600usize, 97usize), (4_800, 512)] {
        let bar = 4 * BEAT;
        let len = bar + 2 * BEAT + 4_800 + 2_000;
        let (click, music) = scripted(lat, len, block, |_, _, done| (done as i64 - bar as i64, usize::MAX));
        let want: Vec<usize> = (0..7).map(|b| b * BEAT + lat).collect();
        assert_eq!(music[..], want[4..], "fixture: bar 1's music, L {lat}, block {block}");
        assert_eq!(click, want, "the zone's beats, then bar 1 with its music, L {lat}, block {block}");
    }
}

/// A plan replaced while clicks are on their way (an edit during play, here a track added: new
/// tables): the clicks already written sound where they were put, once, with their music.
#[test]
fn a_plan_replaced_while_a_click_is_on_its_way_keeps_it() {
    for (lat, block) in [(4_800usize, 512usize), (600, 97)] {
        let edit = BEAT + 300;
        let len = 3 * BEAT + 4_800 + 2_000;
        let (click, music) = scripted(lat, len, block, |r, _, done| {
            if done == edit {
                let mut s = (**r.eng.session()).clone();
                s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                r.publish(&s);
            }
            (done as i64, until(done, &[edit]))
        });
        let want: Vec<usize> = (0..4).map(|b| b * BEAT + lat).collect();
        assert_eq!(music, want, "fixture: the music, L {lat}, block {block}");
        assert_eq!(click, want, "the click across the replacement, L {lat}, block {block}");
    }
}

/// A pure delay on every channel that reports what it does (a master insert's latency `M`).
struct DelayAll {
    inner: Box<dyn Plugin>,
    lat: usize,
    rings: Vec<Vec<f32>>,
    at: usize,
}

impl DelayAll {
    fn new(lat: usize) -> Self {
        DelayAll { inner: transit_dsp::create("gain").unwrap(), lat, rings: vec![vec![0.0; FAKE_RING]; 8], at: 0 }
    }
}

impl Plugin for DelayAll {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.rings.iter_mut().for_each(|r| r.fill(0.0));
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let lat = self.lat.min(FAKE_RING - 1);
        for i in 0..frames {
            let at = (self.at + i) % FAKE_RING;
            for (ch, ring) in io.iter_mut().zip(self.rings.iter_mut()) {
                if let Some(x) = ch.get_mut(i) {
                    ring[at] = *x;
                    *x = ring[(at + FAKE_RING - lat) % FAKE_RING];
                }
            }
        }
        self.at = (self.at + frames) % FAKE_RING;
    }
    fn latency(&self) -> usize {
        self.lat
    }
}

/// ADR 0073 rule 3.9 (the click and HEARD placement use one delay `D(f)`): with delay compensation
/// OFF nothing is padded, but a latent master insert still delays all of Main by its latency `M`;
/// the click joins Main after the masters, so it is written `M` after its beat (H1's master-only
/// `M`, ADR 0072 rule 2.16), on the dry music it counts. The latent track's own `L` is not
/// compensated (it is `L + M` late), as compensation off means. With compensation on the click
/// goes with `A` (the device latency, masters included) as before. Every block size; `M` 37 and
/// 960; `L` 0 and 600. Control: passing `device` (0 with compensation off) leaves the click `M`
/// early.
#[test]
fn the_click_follows_the_master_chain_with_compensation_off() {
    let mut wrong = Vec::new();
    for pdc in [false, true] {
        for m in [37usize, 960] {
            for lat in [0usize, 600] {
                for block in [1usize, 32, 97, 512] {
                    let beats = 3;
                    let (mut s, latent) = impulse_session(beats, pdc);
                    let existing = s.master().map(|t| t.id);
                    let master = existing.unwrap_or_else(|| s.add_track(TrackKind::Master, ChannelFormat::Stereo, None));
                    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.delay"));
                    let len = (beats - 1) * BEAT + 4_800 + 2_000;
                    let shared = Arc::new(AtomicUsize::new(lat));
                    let run = |click: bool| {
                        let mut r = PlanRig::new(block).fake(latent, 0, Delay::new(Arc::clone(&shared))).fake(master, 0, DelayAll::new(m));
                        r.publish(&s);
                        r.eng.metronome = click;
                        r.eng.metronome_gain = if click { 1.0 } else { 0.0 };
                        play(&mut r, 0, len, block)
                    };
                    let (with, without) = (run(true), run(false));
                    let diff: Vec<f32> = with[1].iter().zip(&without[1]).map(|(a, b)| a - b).collect();
                    let (click, dry, late) = (onsets(&diff), impulses(&without[1]), impulses(&without[0]));
                    let a = if pdc { lat + m } else { m };
                    let want: Vec<usize> = (0..beats).map(|b| b * BEAT + a).collect();
                    assert_eq!(dry, want, "fixture: the dry track at beat + D, pdc {pdc} M {m} L {lat} block {block}");
                    let want_late: Vec<usize> = (0..beats).map(|b| b * BEAT + lat + m).collect();
                    assert_eq!(late, want_late, "fixture: the latent track, pdc {pdc} M {m} L {lat} block {block}");
                    if click != want {
                        wrong.push(format!("pdc {pdc} M {m} L {lat} block {block}: click {click:?} music {dry:?}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "the click is off the music it counts:\n{}", wrong.join("\n"));
}

/// A click already on its way is silenced when the metronome's trim goes to 0 (what the real-time
/// render tap does while it records, `playback/src/player/audio/render.rs`: the trim is applied when
/// the line plays, not when a blip is written; ADR 0027 decision 1: the click is never part of a
/// bounce). With A = 4,800, the beat-0 click is written at render 0 and due at 4,800; the trim goes
/// to 0 at 2,048, before it sounds: nothing of it reaches Main. Every block size. Control: applying
/// the trim when the blip is written (at 1.0) lets it through.
#[test]
fn a_click_in_flight_is_silenced_when_the_trim_goes_to_zero() {
    for block in [1usize, 32, 97, 512] {
        let (s, latent) = impulse_session(2, true);
        let shared = Arc::new(AtomicUsize::new(4_800));
        let len = 24_000 + 4_800 + 2_000;
        let mut with = rig(&s, latent, &shared, block, true);
        let mut without = rig(&s, latent, &shared, block, false);
        let mut buf = vec![vec![0.0f32; block]; with.eng.main_channels().max(2)];
        let mut other = vec![vec![0.0f32; block]; without.eng.main_channels().max(2)];
        let mut done = 0;
        let mut leaked = Vec::new();
        while done < len {
            let n = (len - done).min(block);
            if done >= 2_048 {
                with.eng.metronome_gain = 0.0;
            }
            with.eng.render_active(done as i64, n, &mut buf);
            without.eng.render_active(done as i64, n, &mut other);
            for i in 0..n {
                if buf[1][i] != other[1][i] && done + i >= 2_048 {
                    leaked.push(done + i);
                }
            }
            done += n;
        }
        assert!(leaked.is_empty(), "block {block}: click energy after the trim went to 0, first at {:?}", leaked.first());
    }
}

/// The click line's overflow path, for the one shortfall only the click line can have: a master
/// insert's latency (`M` in the device latency the click is delayed by) growing at runtime from 0
/// to 12,000. No strip line needs more (the master insert delays Main itself), but the click line,
/// sized at compile for the minimum (8,192), cannot hold 12,000: the click is clamped early and the
/// plan status says so (`capacity_exceeded`, `required_latency` at least 12,000). The next plan
/// sizes the line for it: the click then lands at `B + 12,000` and nothing is exceeded. Measured:
/// the next plan takes the need from the latency the running plan observed on the master strip
/// (carried into the Update compile), so removing the compiler's `observe` or its click hint does
/// not bite here; the click hint is a backstop. Controls that bite: the click's shortfall not
/// reported (the first assertion fails); the click line not sized from its need (the next plan's
/// click is early).
#[test]
fn a_delay_beyond_the_click_line_is_clamped_reported_and_sized_by_the_next_plan() {
    let block = 512;
    let (mut s, latent) = impulse_session(3, true);
    let existing = s.master().map(|t| t.id);
    let master = existing.unwrap_or_else(|| s.add_track(TrackKind::Master, ChannelFormat::Stereo, None));
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.delay"));
    let none = Arc::new(AtomicUsize::new(0));
    let m = Arc::new(AtomicUsize::new(0));
    let mut r = PlanRig::new(block).fake(latent, 0, Delay::new(Arc::clone(&none))).fake(master, 0, Delay::new(Arc::clone(&m)));
    r.publish(&s);
    r.eng.metronome = true;
    m.store(12_000, Ordering::Relaxed);
    let len = 2 * BEAT + 12_000 + 2_000;
    let _ = play(&mut r, 0, len, block);
    let status = r.eng.status();
    assert!(status.capacity_exceeded > 0, "the click's overflow is reported: {status:?}");
    assert!(status.required_latency as usize >= 12_000, "with the delay it needs: {status:?}");
    r.comp.observe(&status);
    m.store(0, Ordering::Relaxed);
    r.fakes.push((latent, 0, Box::new(Delay::new(Arc::clone(&none)))));
    r.fakes.push((master, 0, Box::new(Delay::new(Arc::clone(&m)))));
    let mut s2 = s.clone();
    s2.edit.click = true;
    r.publish(&s2);
    m.store(12_000, Ordering::Relaxed);
    r.eng.reset();
    let second = play(&mut r, 0, len, block);
    let exceeded = r.eng.status().capacity_exceeded;
    r.eng.reset();
    r.eng.metronome = false;
    r.eng.metronome_gain = 0.0;
    let reference = play(&mut r, 0, len, block);
    let diff: Vec<f32> = second[1].iter().zip(&reference[1]).map(|(a, b)| a - b).collect();
    assert_eq!(onsets(&diff), [12_000, BEAT + 12_000, 2 * BEAT + 12_000], "the next plan's line holds the delay");
    assert_eq!(exceeded, 0, "and nothing is exceeded any more");
}

/// The click hint is what sizes the next plan's line when the running plan no longer shows the
/// need: a master insert reports 12,000 (the click line overflows; the status says so), then 0 for
/// a while (a lookahead switched off: the running plan's observed latency drops to 0), the plan is
/// recompiled then (an edit), and the insert reports 12,000 again. The Update compile reads the
/// running plan's latency (0), so only the hint the compiler kept from the overflow's status can
/// size the new line: with it the click lands at `B + 12,000` and nothing is exceeded. Controls:
/// the compiler without the click hint, or with `observe` a no-op, leaves the new plan's click line
/// short (exceeded again, the click early).
#[test]
fn the_click_hint_sizes_the_next_line_when_the_running_plan_no_longer_shows_the_need() {
    let block = 512;
    let (mut s, latent) = impulse_session(3, true);
    let existing = s.master().map(|t| t.id);
    let master = existing.unwrap_or_else(|| s.add_track(TrackKind::Master, ChannelFormat::Stereo, None));
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.delay"));
    let none = Arc::new(AtomicUsize::new(0));
    let m = Arc::new(AtomicUsize::new(0));
    let mut r = PlanRig::new(block).fake(latent, 0, Delay::new(Arc::clone(&none))).fake(master, 0, Delay::new(Arc::clone(&m)));
    r.publish(&s);
    r.eng.metronome = true;
    m.store(12_000, Ordering::Relaxed);
    let len = 2 * BEAT + 12_000 + 2_000;
    let _ = play(&mut r, 0, len, block);
    let overflow = r.eng.status();
    assert!(overflow.capacity_exceeded > 0 && overflow.required_latency as usize >= 12_000, "{overflow:?}");
    // The lookahead switched off: the running plan sees 0 again.
    m.store(0, Ordering::Relaxed);
    let _ = play(&mut r, len as i64, 4 * block, block);
    r.comp.observe(&overflow);
    r.fakes.push((latent, 0, Box::new(Delay::new(Arc::clone(&none)))));
    r.fakes.push((master, 0, Box::new(Delay::new(Arc::clone(&m)))));
    let mut s2 = s.clone();
    s2.edit.click = true;
    r.publish(&s2);
    // And on again.
    m.store(12_000, Ordering::Relaxed);
    r.eng.reset();
    let second = play(&mut r, 0, len, block);
    let exceeded = r.eng.status().capacity_exceeded;
    r.eng.reset();
    r.eng.metronome = false;
    r.eng.metronome_gain = 0.0;
    let reference = play(&mut r, 0, len, block);
    let diff: Vec<f32> = second[1].iter().zip(&reference[1]).map(|(a, b)| a - b).collect();
    assert_eq!(exceeded, 0, "the new plan's line holds the delay");
    assert_eq!(onsets(&diff), [12_000, BEAT + 12_000, 2 * BEAT + 12_000], "the click on the music");
}
