//! ADR 0066 sections 2 and 7 through the real callback: a track on the samples timebase plays on in
//! its own time through tempo edits during play (the re-anchor grows its offset inside the
//! adoption), plug-ins still see the song's transport, and the transport's clearing changes return
//! it to its stored place, a Locate or Play to the very sample the mix would continue from
//! included. Device-free: the callback is driven by hand, time is output frames. The track plays a
//! source whose sample i is (i + 1) / 2^24 from timeline 0, so its material position can be read
//! back from the output.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::tests::{fixture_session, make};
use super::*;
use std::sync::{Arc, Mutex};
use transit_mix::{InstanceSpec, NewInstance, SlotGen};
use transit_model::{ChannelFormat, Clip, ClipId, Insert, Session, SourceAudio, SourceId, TrackKind};
use transit_time::{TempoMap, to_samples};

const RAMP: f64 = 16_777_216.0;

/// One mono audio track on the samples timebase at `bpm`, one clip at 0 reading the ramp from its
/// start (30 s), with `inserts` on the track.
fn session(bpm: f64, inserts: &[&str]) -> (Session, transit_model::TrackId) {
    let mut s = Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..Session::default() };
    // No click: it follows the beats, which a tempo edit moves.
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ramp = (0..30 * 48_000).map(|i| (i + 1) as f32 / RAMP as f32).collect();
    s.pool.insert(SourceId(7), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(ClipId(70), "ramp", SourceId(7), 0, 0, 30 * 48_000));
    tr.ticks_timebase = false;
    for id in inserts {
        tr.mixer.inserts.push(Some(Insert::new(*id)));
    }
    (s, t)
}

/// What a transport-logging insert saw: each block's transport position and length.
#[derive(Default)]
struct Seen {
    at: Samples,
    blocks: Vec<(Samples, usize)>,
}

struct Logger {
    inner: Box<dyn transit_dsp::Plugin>,
    seen: Arc<Mutex<Seen>>,
}

impl transit_dsp::Plugin for Logger {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn set_transport(&mut self, t: &transit_dsp::Transport) {
        self.seen.lock().unwrap().at = t.samples;
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let mut seen = self.seen.lock().unwrap();
        let at = seen.at;
        seen.blocks.push((at, frames));
        drop(seen);
        self.inner.process(io, frames);
    }
}

/// A Player fixture playing a session, its output's left channel kept.
struct Rig {
    control: Control<Command, ActionResult>,
    audio: Audio,
    left: Vec<f32>,
    seen: Arc<Mutex<Seen>>,
}

impl Rig {
    fn new(s: &Session) -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (control, audio, _shared) = fixture_session(48_000, Arc::new(Session::default()));
        let mut rig = Rig { control, audio, left: Vec::new(), seen };
        rig.request(s);
        rig.fill(4);
        rig.left.clear();
        rig
    }

    fn factory(seen: &Arc<Mutex<Seen>>) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> + '_ {
        move |spec: &InstanceSpec, generation: SlotGen| {
            if spec.id == "clap:test.transport" {
                let inner = transit_dsp::create("gain")?;
                Some(NewInstance { plugin: Box::new(Logger { inner, seen: Arc::clone(seen) }), refused_state: false })
            } else {
                make(spec, generation)
            }
        }
    }

    fn request(&mut self, s: &Session) {
        self.control.request(Arc::new(s.clone()), None).unwrap();
        self.control.service(&mut Self::factory(&self.seen));
    }

    /// One device callback of `frames` output frames, then the control side's service.
    fn fill(&mut self, frames: usize) {
        let mut out = vec![0.0f32; frames * 2];
        self.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        self.control.service(&mut Self::factory(&self.seen));
        let mut notices = [None; 16];
        while self.control.poll_notices(&mut notices) > 0 {}
        self.left.extend(out.iter().step_by(2).copied());
    }

    /// Callbacks of `frames` until at least `total` output frames have been filled.
    fn run(&mut self, total: usize, frames: usize) {
        let target = self.left.len() + total;
        while self.left.len() < target {
            self.fill(frames);
        }
    }

    fn play(&mut self, from: Samples) {
        self.control.note_loop(None);
        self.control.send_action(Command::Play { from, end: None, looped: None }, true).unwrap();
    }

    /// The session position the next output frame presents.
    fn next(&self) -> Samples {
        self.audio.transport.timeline.position().unwrap().sample
    }

    fn retire(self) -> Vec<f32> {
        self.control.retire(self.audio.plans, self.audio.actions);
        self.left
    }
}

/// `s` at a new single tempo (the samples-timebase track's clip stays where it is).
fn at_tempo(s: &Session, bpm: f64) -> Session {
    Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..s.clone() }
}

/// The source sample (the material position) frame `k` of `left` plays, given the gain `c` the
/// track applies to the ramp.
fn material(left: &[f32], c: f64, k: usize) -> f64 {
    f64::from(left[k]) * RAMP / c - 1.0
}

/// The gain between the ramp and the output, from two frames of one continuous stretch.
fn gain(left: &[f32], k1: usize, k2: usize) -> f64 {
    (f64::from(left[k2]) - f64::from(left[k1])) * RAMP / (k2 - k1) as f64
}

/// The sample-exact property of section 2, stated through the callback: a samples-timebase track
/// whose clip is unstretched plays bit-identical audio through twenty tempo edits during play (each
/// moving the playhead) as with no tempo change, at every callback size. Base failure: the track
/// jumps by the playhead's move at each adoption. Control: the `a.mix.re_anchor` call removed from
/// `tempo.rs` (the offset never grows; the MIDI part is not exercised here).
#[test]
fn a_samples_timebase_track_through_tempo_edits_during_play_is_bit_identical_to_no_edit() {
    let (s, _) = session(60.0, &[]);
    for frames in [1, 32, 97, 512, 1024] {
        let span = if frames == 1 { 240 } else { 4_800 };
        let mut want = Rig::new(&s);
        want.play(sec(4.0));
        want.run(span * 21, frames);
        let want = want.retire();
        let mut got = Rig::new(&s);
        got.play(sec(4.0));
        got.run(span, frames);
        for step in 1..=20 {
            got.request(&at_tempo(&s, 60.0 + 5.0 * f64::from(step)));
            got.run(span, frames);
        }
        let got = got.retire();
        let n = got.len().min(want.len());
        if let Some(i) = (0..n).find(|&i| got[i].to_bits() != want[i].to_bits()) {
            panic!("callback of {frames} frames: first difference at output frame {i}: {} against {}", got[i], want[i]);
        }
    }
}

fn sec(x: f64) -> Samples {
    to_samples(x * 48_000.0)
}

/// Section 2: plug-ins on a samples-timebase track get the song's transport at the render position
/// (continuous beats), not the track's offset position. Base failure: none (a guard: before the
/// continuation, every plug-in got the render position too). Control: `process_strip` computes
/// `transport_at` from the material position (the `material` line moved above it).
#[test]
fn plug_in_transport_sees_the_playhead_not_the_track_offset() {
    let (s, _) = session(60.0, &["clap:test.transport"]);
    let mut rig = Rig::new(&s);
    rig.play(sec(8.0));
    rig.run(4_800, 256);
    rig.request(&at_tempo(&s, 120.0));
    rig.run(9_600, 256);
    let render = rig.audio.transport.render_position;
    let (at, frames) = *rig.seen.lock().unwrap().blocks.last().unwrap();
    assert_eq!(at + frames as Samples, render, "the insert's last block ends at the render position");
    assert!(render < sec(8.0), "the playhead moved back (60 to 120 BPM at bar 3): {render}");
    rig.retire();
}

/// Section 7 through the transport: the offset grows at a tempo edit during play (the material
/// runs on, one source sample per output frame), and a Locate to the very sample the mix would
/// continue from, a Play from it while playing, and a Stop then Play from it, each return the track
/// to its stored place (the transport clears the continuation itself, not only through the mix's
/// position check). Base failure: the material jumps at the edit (no offset). Controls, one at a
/// time: the `live.clear_continuation()` line removed from the Locate arm, from the Play arm of
/// `apply_command` (the Stop case is the mix's reset).
#[test]
fn the_track_offset_clears_at_a_locate_or_play_to_the_continuing_sample() {
    let (s, _) = session(60.0, &[]);
    for jump in ["locate", "play", "stop and play"] {
        for frames in [97, 512] {
            let mut rig = Rig::new(&s);
            rig.play(sec(4.0));
            rig.run(24_000, frames);
            let c = gain(&rig.left, 2_000, 23_000);
            let before = material(&rig.left, c, rig.left.len() - 1);
            rig.request(&at_tempo(&s, 120.0));
            let mark = rig.left.len();
            rig.run(9_600, frames);
            // One source sample per output frame through the edit.
            let k = rig.left.len() - 1;
            let ran = material(&rig.left, c, k) - before;
            assert!((ran - (k + 1 - mark) as f64).abs() < 3.0, "{jump}, {frames}: the material ran on ({ran})");
            let offset = material(&rig.left, c, k) - (rig.next() - 1) as f64;
            assert!(offset > sec(1.0) as f64, "{jump}, {frames}: the track sits offset ({offset})");
            let here = rig.audio.transport.render_position;
            match jump {
                "locate" => {
                    rig.control.send_action(Command::Locate(here), true).unwrap();
                }
                "play" => rig.play(here),
                _ => {
                    rig.control.stop().unwrap();
                    rig.fill(frames);
                    rig.play(here);
                }
            }
            rig.run(9_600, frames);
            let k = rig.left.len() - 1;
            let offset = material(&rig.left, c, k) - (rig.next() - 1) as f64;
            assert!(offset.abs() < 3.0, "{jump}, {frames}: back at the stored place ({offset})");
            rig.retire();
        }
    }
}

/// Section 8's `the_metronome_clicks_every_beat_through_a_50_to_250_sweep`, through the real
/// callback: the click on, an empty session at 50 BPM played from bar 3 beat 1, the tempo raised 1
/// BPM every 50 ms to 250 BPM (each step a plan the callback re-anchors at), then a quiet second.
/// Every beat clicks once: the onsets in the output (a sample above the threshold after 10 ms
/// below it, so a blip that rings across a boundary and resumes at its new offset is not a second
/// onset) fall on consecutive beats from bar 3 beat 2, each within 4 ticks of its beat, none
/// doubled, none missing. Base failure (before the re-anchor): each step moves the playhead by the
/// tempo ratio, so beats are skipped or repeated. Control: the adoption takes the new plan without
/// re-anchoring (`a.mix.re_anchor` and the transport conversion skipped in `tempo.rs`).
#[test]
fn the_metronome_clicks_every_beat_through_a_50_to_250_sweep() {
    let mut s = Session { tempo: TempoMap::new(50.0, 4, 4).unwrap(), ..Session::default() };
    s.edit.click = true;
    sweep(&s, 0);
}

/// #801: the same sweep in a plan whose delay compensation is `LATENT` (an empty track holding
/// `clap:test.latent`): every beat still clicks once, in order, and the click heard at output frame
/// `f` is the beat rendered `LATENT` frames before it, where the music of that beat is heard; a
/// re-anchor does not move a click already on its way. Base failure: the onsets are `LATENT` (20
/// ms) early, 16 to 83 ticks before their beats across the sweep.
#[test]
fn the_metronome_keeps_bar_and_beat_through_the_sweep_with_delay_compensation() {
    let mut s = Session { tempo: TempoMap::new(50.0, 4, 4).unwrap(), ..Session::default() };
    s.edit.click = true;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    sweep(&s, super::super::tests::fakes::LATENT);
}

/// The sweep of the two tests above on `s`, whose plan delays Main by `compensation` frames.
fn sweep(s: &Session, compensation: usize) {
    let sr = s.sample_rate;
    let bar3 = s.tempo.tick_to_samples(8 * 960, sr);
    let frames = 512usize;
    let mut rig = Rig::new(s);
    rig.play(bar3);
    // Each callback's end: (output frames so far, the position the next frame presents, its map).
    let mut ends: Vec<(usize, Samples, TempoMap)> = Vec::new();
    let step = |rig: &mut Rig, ends: &mut Vec<(usize, Samples, TempoMap)>| {
        rig.fill(frames);
        let playing = rig.audio.transport.playing;
        ends.push((rig.left.len(), if playing { rig.next() } else { Samples::MIN }, rig.audio.plans.engine().session().tempo.clone()));
    };
    while !rig.audio.transport.playing {
        step(&mut rig, &mut ends);
    }
    let started = rig.left.len();
    for bpm in 51..=250 {
        let until = rig.left.len() + 2_400;
        while rig.left.len() < until {
            step(&mut rig, &mut ends);
        }
        rig.request(&at_tempo(s, f64::from(bpm)));
    }
    let until = rig.left.len() + 48_000;
    while rig.left.len() < until {
        step(&mut rig, &mut ends);
    }
    let left = rig.retire();
    // The tick output frame `f` presents: from the end of its callback, under that callback's map.
    let tick_at = |f: usize| {
        let (end, pos, map) = ends.iter().find(|e| e.0 > f).unwrap();
        map.samples_f_to_ticks_f((pos - (end - f) as Samples) as f64, sr)
    };
    // The scan starts with no quiet behind it, so the blip of bar 3 beat 1, which the first block
    // after the start does not carry (it is heard ringing from the second block), is not counted:
    // the beats are counted from beat 9.
    let (threshold, quiet) = (0.02f32, 480usize);
    let mut onsets = Vec::new();
    let mut below = 0;
    for (f, x) in left.iter().enumerate().skip(started) {
        if x.abs() > threshold {
            if below >= quiet {
                onsets.push(f);
            }
            below = 0;
        } else {
            below += 1;
        }
    }
    let beats: Vec<(usize, f64)> = onsets.iter().map(|&f| (f, tick_at(f.saturating_sub(compensation)) / 960.0)).collect();
    // Ten seconds of sweep (150 BPM on average) and a second at 250 BPM: about 30 beats.
    assert!(beats.len() > 25, "{} onsets", beats.len());
    for (i, &(f, beat)) in beats.iter().enumerate() {
        let want = 9.0 + i as f64;
        assert!((beat - want).abs() * 960.0 < 4.0, "onset {i} at frame {f} on beat {beat}, not {want}: every beat once, in order");
    }
}
