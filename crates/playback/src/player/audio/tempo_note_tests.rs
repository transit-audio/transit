//! ADR 0066 section 3 through the real callback: a re-anchor continues the clips, so a note sounding
//! across a tempo edit during play ends on its beat at the new tempo, sent once (before, the
//! position change released it at the boundary as a locate does). Device-free: the callback is
//! driven by hand, positions are session samples read from the instrument's transport.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::tests::{fixture_session, make};
use super::*;
use std::sync::{Arc, Mutex};
use transit_midi::{Note, Sequence};
use transit_mix::{InstanceSpec, NewInstance, SlotGen};
use transit_model::{ChannelFormat, Clip, ClipId, Insert, Session, TrackKind};
use transit_time::{SampleRate, TICKS_PER_QUARTER as Q, TempoMap, to_samples};

const SR: SampleRate = SampleRate::HZ_48000;

/// The instrument's clip notes, as (on, pitch, session sample) from the block's transport.
#[derive(Default)]
pub(super) struct Log {
    block: Samples,
    playing: bool,
    pub(super) heard: Vec<(bool, u8, Samples)>,
}

pub(super) struct Notes {
    pub(super) inner: Box<dyn transit_dsp::Plugin>,
    pub(super) log: Arc<Mutex<Log>>,
}

impl transit_dsp::Plugin for Notes {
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
        let mut log = self.log.lock().unwrap();
        log.block = t.samples;
        log.playing = t.playing;
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, _velocity: u8) {
        let mut log = self.log.lock().unwrap();
        let at = log.block + offset as Samples;
        if log.playing {
            log.heard.push((true, note, at));
        }
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        let mut log = self.log.lock().unwrap();
        let at = log.block + offset as Samples;
        if log.playing {
            log.heard.push((false, note, at));
        }
    }
}

/// `s` at a new tempo, its MIDI clips moved as the engine's retime moves them (musical end to end).
fn retimed(s: &Session, bpm: f64) -> Session {
    let mut n = s.clone();
    n.tempo = TempoMap::new(bpm, 4, 4).unwrap();
    let at = |x: Samples| to_samples(n.tempo.ticks_f_to_samples_f(s.tempo.samples_f_to_ticks_f(x as f64, SR), SR));
    for t in n.tracks.iter_mut() {
        for c in t.playlist_mut().map(|p| &mut p.clips).into_iter().flatten() {
            let (start, end) = (at(c.start), at(c.end()));
            c.start = start;
            c.length = end - start;
        }
    }
    n
}

/// One instrument track at `bpm` with one note of pitch 60 on beat 3 (tick 2Q) lasting two beats.
fn session(bpm: f64) -> Session {
    let mut s = Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let seq = Sequence {
        notes: vec![Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 2 * Q, length: 2 * Q }].into(),
        ..Default::default()
    };
    let end = s.tempo.tick_to_samples(16 * Q, SR);
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "m", 0, end, seq));
    tr.instrument = Some(Insert::new("clap:test.notes"));
    s
}

/// Plays `s` from 0 in callbacks of `frames`, edits its tempo to `to` once the playhead is past
/// `edit_at`, plays on until `until` (under the new map), and returns what the instrument heard.
fn play_through_edit(s: &Session, to: f64, edit_at: Samples, until: Samples, frames: usize) -> Vec<(bool, u8, Samples)> {
    play_through_edit_seen(s, to, edit_at, until, frames).0
}

/// [`play_through_edit`], also returning the render position at which the edit was requested and
/// the render position after the callback that adopted it (the plan is prepared in the control
/// side's service after the next callback, and adopted at the start of the one after).
fn play_through_edit_seen(s: &Session, to: f64, edit_at: Samples, until: Samples, frames: usize) -> (Vec<(bool, u8, Samples)>, Samples, Samples) {
    let log = Arc::new(Mutex::new(Log::default()));
    let mut factory = |spec: &InstanceSpec, generation: SlotGen| {
        if spec.id == "clap:test.notes" {
            let inner = transit_dsp::create("gain")?;
            Some(NewInstance { plugin: Box::new(Notes { inner, log: Arc::clone(&log) }), refused_state: false })
        } else {
            make(spec, generation)
        }
    };
    let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(Session::default()));
    control.request(Arc::new(s.clone()), None).unwrap();
    control.service(&mut factory);
    let mut out = vec![0.0f32; frames * 2];
    let mut fill = |audio: &mut Audio, control: &mut Control<Command, ActionResult>| {
        audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        control.service(&mut factory);
        let mut notices = [None; 16];
        while control.poll_notices(&mut notices) > 0 {}
    };
    fill(&mut audio, &mut control);
    control.note_loop(None);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut guard = 0;
    while audio.transport.render_position < edit_at {
        fill(&mut audio, &mut control);
        guard += 1;
        assert!(guard < 100_000, "the transport plays (stall guard)");
    }
    let was = audio.transport.render_position;
    control.request(Arc::new(retimed(s, to)), None).unwrap();
    fill(&mut audio, &mut control);
    fill(&mut audio, &mut control);
    let after = audio.transport.render_position;
    let mut guard = 0;
    while audio.transport.render_position < until {
        fill(&mut audio, &mut control);
        guard += 1;
        assert!(guard < 100_000, "the transport plays (stall guard)");
    }
    control.retire(audio.plans, audio.actions);
    (std::mem::take(&mut log.lock().unwrap().heard), was, after)
}

/// Section 2's first bullet and section 3: a note sounding across a tempo edit during play ends on
/// its beat at the new tempo, its on and off each sent once. 120 to 60 BPM half a beat into the
/// note (beat 3 to beat 5): the off lands on beat 5 under the new map. Base failure: the re-anchor's
/// position change is taken as a seek, which releases the note at the boundary (its off at R', a
/// beat early). Control: `re_anchor` not called from the adoption (`a.mix.re_anchor` line
/// removed in `tempo.rs`).
#[test]
fn a_note_sounding_across_a_tempo_edit_ends_on_its_beat() {
    let s = session(120.0);
    let new = retimed(&s, 60.0);
    let on = s.tempo.tick_to_samples(2 * Q, SR);
    let off = new.tempo.tick_to_samples(4 * Q, SR);
    for frames in [32, 97, 512, 1024] {
        let heard = play_through_edit(&s, 60.0, on + 12_000, off + 48_000, frames);
        let notes: Vec<_> = heard.iter().filter(|h| h.1 == 60).copied().collect();
        assert_eq!(notes, vec![(true, 60, on), (false, 60, off)], "callback of {frames} frames: {heard:?}");
    }
}

/// The same edit as a speedup (120 to 240 BPM): the off lands on beat 5 under the new map, never at
/// the boundary and never twice. Base failure: released at the boundary. Control: as above.
#[test]
fn a_note_sounding_across_a_speedup_ends_on_its_beat() {
    let s = session(120.0);
    let new = retimed(&s, 240.0);
    let on = s.tempo.tick_to_samples(2 * Q, SR);
    let off = new.tempo.tick_to_samples(4 * Q, SR);
    for frames in [32, 97, 512, 1024] {
        let heard = play_through_edit(&s, 240.0, on + 12_000, off + 48_000, frames);
        let notes: Vec<_> = heard.iter().filter(|h| h.1 == 60).copied().collect();
        assert_eq!(notes, vec![(true, 60, on), (false, 60, off)], "callback of {frames} frames: {heard:?}");
    }
}

/// Section 8's "a note on the boundary sample sounds once at a five-fold step", through the real
/// callback: at 113 BPM a note-on whose exact sample lies 0.1 to 0.5 samples before a callback
/// boundary R (so the old plan places it at R, after the boundary), and a five-fold slowdown adopted
/// at that boundary (requested one callback before it): the new plan places the on at 5R less one or two samples, before the new block
/// at R' = 5R. It is sent once, at R', and its off follows once. Base failure: the on is never sent
/// (stateless scheduling: placed before the new block by the new plan, after the old blocks by the
/// old one), and its off goes alone. Control: the cursors not set at the adoption (`re_anchor_midi`
/// returns at once).
#[test]
fn a_note_on_the_boundary_sample_sounds_once_at_a_five_fold_step() {
    for frames in [32usize, 97, 512, 1024] {
        let base = session(113.0);
        // A tick d before a whole sample R, 0.1 < d < 0.5, R a whole number of callbacks.
        let (tick, r) = (960..400_000i64)
            .find_map(|t| {
                let x = base.tempo.tick_to_samples_f(t, SR);
                let r = x.ceil();
                (r - x > 0.1 && r - x < 0.5 && (r as i64) % frames as i64 == 0 && r > 48_000.0).then_some((t, r as Samples))
            })
            .expect("a tick on a callback boundary");
        let mut s = base.clone();
        if let transit_model::ClipContent::Midi { sequence } = &mut s.track_mut(s.tracks[0].id).unwrap().playlist_mut().unwrap().clips[0].content {
            sequence.notes = vec![Note { pitch: 62, velocity: 100, release_velocity: 64, channel: 0, start: tick, length: Q / 4 }].into();
        }
        let clip_end = s.tempo.tick_to_samples(tick + 4 * Q, SR);
        s.track_mut(s.tracks[0].id).unwrap().playlist_mut().unwrap().clips[0].length = clip_end;
        let (heard, was, after) = play_through_edit_seen(&s, 113.0 / 5.0, r - frames as Samples, 5 * r + 48_000, frames);
        assert_eq!(was, r - frames as Samples, "callback of {frames}: the edit requested one callback before R");
        assert_eq!(after, 5 * r + frames as Samples, "callback of {frames}: the next block starts at R' = 5R");
        let notes: Vec<_> = heard.iter().filter(|h| h.1 == 62).copied().collect();
        assert_eq!(notes.iter().filter(|h| h.0).count(), 1, "callback of {frames}: one on: {notes:?}");
        assert_eq!(notes.first(), Some(&(true, 62, 5 * r)), "callback of {frames}: the on at R': {notes:?}");
        assert_eq!(notes.iter().filter(|h| !h.0).count(), 1, "callback of {frames}: one off: {notes:?}");
    }
}
