//! ADR 0066 section 4 through the real callback with a merged tempo gesture: each step of a wheel
//! or drag converts the document from the gesture's start (the engine's `execute_merged`), and the
//! plan carries the cycle that conversion gave, so the callback's loop is the document's at every
//! step and never drifts from it by chaining plan to plan. What a musician hears of that: a note on
//! the loop's downbeat sounds once every lap, and a note on the loop end (the downbeat after the
//! loop, which the loop never reaches) never sounds before the wrap as a flam. Device-free: the
//! callback is driven by hand; the instrument logs each note with the session sample it sounds at.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::applied::{AppliedEvent, AppliedKind, Consumer, channel};
use super::super::tests::{fixture_session, make};
use super::tempo_note_tests::{Log, Notes};
use super::*;
use std::sync::{Arc, Mutex};
use transit_midi::{Note, Sequence};
use transit_mix::{InstanceSpec, NewInstance, SlotGen};
use transit_model::{ChannelFormat, Clip, ClipId, Insert, Session, TrackKind};
use transit_time::{Range, SampleRate, TICKS_PER_QUARTER as Q, TempoMap, to_samples};

const SR: SampleRate = SampleRate::HZ_48000;
/// The note on the loop's downbeat (bar 2) and the note on the loop end (bar 3).
const DOWNBEAT: u8 = 60;
const LOOP_END: u8 = 61;

/// One instrument track at `bpm` with the cycle on bar 2 (one bar, [4Q, 8Q)) and one MIDI clip
/// across bars 1 to 4 holding a sixteenth note on the cycle's downbeat and one on its end.
fn session(bpm: f64) -> Session {
    let mut s = Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let note = |pitch: u8, start: i64| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length: Q / 4 };
    let seq = Sequence { notes: vec![note(DOWNBEAT, 4 * Q), note(LOOP_END, 8 * Q)].into(), ..Default::default() };
    let end = s.tempo.tick_to_samples(16 * Q, SR);
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "m", 0, end, seq));
    tr.instrument = Some(Insert::new("clap:test.notes"));
    s.edit.loop_range = Range { start: s.tempo.tick_to_samples(4 * Q, SR), end: s.tempo.tick_to_samples(8 * Q, SR) };
    s
}

/// One step of a merged tempo gesture as the engine makes it (`Engine::execute_merged` restores
/// the material the gesture started from, then `retime_to_tempo` converts it): the gesture's first
/// document `base` at the single tempo `bpm`, every position converted from `base`'s map (never
/// from the previous step's), a MIDI clip musical end to end, and the cycle with it.
fn merged_step(base: &Session, bpm: f64) -> Session {
    let mut n = base.clone();
    n.tempo = TempoMap::new(bpm, 4, 4).unwrap();
    let at = |x: Samples| to_samples(n.tempo.ticks_f_to_samples_f(base.tempo.samples_f_to_ticks_f(x as f64, SR), SR));
    for t in n.tracks.iter_mut() {
        for c in t.playlist_mut().map(|p| &mut p.clips).into_iter().flatten() {
            let (start, end) = (at(c.start), at(c.end()));
            c.start = start;
            c.length = end - start;
        }
    }
    n.edit.loop_range = Range::new(at(base.edit.loop_range.start), at(base.edit.loop_range.end));
    n
}

/// A Player playing a session as the host does: each document edit a plan carrying the document's
/// cycle under a new loop revision; the instrument's notes logged.
struct Rig {
    control: Control<Command, ActionResult>,
    audio: Audio,
    consumer: Consumer,
    log: Arc<Mutex<Log>>,
    wraps: usize,
    /// Each downbeat note-on heard, with the loop starts in force before and after its callback.
    downbeats: Vec<(Samples, Option<Samples>, Option<Samples>)>,
    /// Each loop-end note-on heard.
    loop_ends: Vec<Samples>,
    /// Check the callback's loop against the document's after every callback.
    strict: bool,
}

fn factory(log: &Arc<Mutex<Log>>) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> + '_ {
    move |spec: &InstanceSpec, generation: SlotGen| {
        if spec.id == "clap:test.notes" {
            let inner = transit_dsp::create("gain")?;
            Some(NewInstance { plugin: Box::new(Notes { inner, log: Arc::clone(log) }), refused_state: false })
        } else {
            make(spec, generation)
        }
    }
}

impl Rig {
    fn new(s: &Session) -> Self {
        let log = Arc::new(Mutex::new(Log::default()));
        let (control, mut audio, _shared) = fixture_session(48_000, Arc::new(Session::default()));
        let (publisher, consumer) = channel(1);
        audio.set_applied(publisher);
        let mut rig = Rig { control, audio, consumer, log, wraps: 0, downbeats: Vec::new(), loop_ends: Vec::new(), strict: false };
        rig.edit(s);
        rig.fill(64);
        rig
    }

    /// A document edit: its cycle travels with the plan (section 4), as the host sends it.
    fn edit(&mut self, s: &Session) {
        self.control.plan_loop(Some(s.edit.loop_range));
        self.control.request(Arc::new(s.clone()), None).unwrap();
        self.control.service(&mut factory(&self.log));
    }

    fn play(&mut self, from: Samples, looped: Range) {
        self.control.note_loop(Some(looped));
        self.control.send_action(Command::Play { from, end: None, looped: Some(looped) }, true).unwrap();
    }

    /// One device callback of `frames`, then the control side's service. While playing and
    /// `strict`, the callback's loop is the active plan's document cycle after every callback.
    fn fill(&mut self, frames: usize) {
        let before = self.audio.transport.looped.map(|l| l.start);
        let mut out = vec![0.0f32; frames * 2];
        self.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        self.control.service(&mut factory(&self.log));
        let mut notices = [None; 16];
        while self.control.poll_notices(&mut notices) > 0 {}
        let mut drained: Vec<AppliedEvent> = Vec::new();
        assert!(!self.consumer.drain(&mut drained), "nothing was lost");
        self.wraps += drained.iter().filter(|e| e.kind == AppliedKind::Wrap).count();
        let after = self.audio.transport.looped.map(|l| l.start);
        for (on, pitch, at) in std::mem::take(&mut self.log.lock().unwrap().heard) {
            if !on {
                continue;
            }
            match pitch {
                DOWNBEAT => self.downbeats.push((at, before, after)),
                LOOP_END => self.loop_ends.push(at),
                _ => {}
            }
        }
        if self.strict && self.audio.transport.playing {
            let document = self.audio.plans.engine().session().edit.loop_range;
            assert_eq!(self.audio.transport.looped, Some(document), "the callback's loop is the active plan's document cycle");
        }
    }

    fn run(&mut self, total: usize, frames: usize) {
        let mut done = 0;
        while done < total {
            self.fill(frames);
            done += frames;
        }
    }

    fn retire(self) {
        self.control.retire(self.audio.plans, self.audio.actions);
    }
}

/// Plays `base` from bar 2 beat 3 inside its cycle in callbacks of `frames`, then a merged gesture
/// of one step per `bpms` value, 2 400 frames (50 ms) apart, then `after` frames more (`strict`:
/// see [`Rig::fill`]).
fn gesture(base: &Session, bpms: impl Iterator<Item = f64>, frames: usize, after: usize, strict: bool) -> Rig {
    let mut rig = Rig::new(base);
    rig.strict = strict;
    rig.play(base.tempo.tick_to_samples(6 * Q, SR), base.edit.loop_range);
    rig.run(4_800, frames);
    assert!(rig.audio.transport.playing && rig.audio.transport.loop_engaged, "playing inside the cycle");
    for bpm in bpms {
        rig.edit(&merged_step(base, bpm));
        rig.run(2_400, frames);
    }
    rig.run(after, frames);
    rig
}

/// Section 8's merged-gesture test: a 200-step merged tempo gesture from 60 to 160 BPM (half a BPM
/// a step, 50 ms apart) during play inside a one-bar cycle, then three laps at 160 BPM, in callbacks
/// of 97 and 512 frames. After every callback the callback's loop equals the active plan's document
/// cycle (checked in `Rig::fill`), and at the end it is the document's last cycle; the downbeat note
/// sounds once every lap (as many note-ons as wraps, each at the start of a loop in force around its
/// callback), and the loop-end note never. Base failure (before the plan carried the loop): the
/// callback converted the cycle plan to plan, so its loop drifted from the document's by a few
/// samples over the gesture and the downbeat note was dropped (or doubled) in a lap. Control:
/// `re_anchor` in tempo.rs converts the held loop through the old and new maps instead of taking
/// the plan's (the rejected alternative): the loops differ by a sample within the gesture.
#[test]
fn after_a_two_hundred_step_merged_tempo_gesture_the_callbacks_loop_equals_the_documents_and_the_downbeat_note_sounds_once_every_lap() {
    let base = session(60.0);
    let last = merged_step(&base, 160.0);
    let lap = last.edit.loop_range.len() as usize;
    for frames in [97usize, 512] {
        let rig = gesture(&base, (1..=200).map(|i| 60.0 + 0.5 * f64::from(i)), frames, 3 * lap + frames, true);
        assert_eq!(rig.audio.transport.looped, Some(last.edit.loop_range), "callbacks of {frames}: the document's last cycle");
        assert!(rig.wraps >= 7, "callbacks of {frames}: {} laps", rig.wraps);
        assert_eq!(rig.downbeats.len(), rig.wraps, "callbacks of {frames}: one downbeat per lap: {:?}", rig.downbeats);
        assert!(rig.loop_ends.is_empty(), "callbacks of {frames}: the loop-end note sounded at {:?}", rig.loop_ends);
        for &(at, before, after) in &rig.downbeats {
            assert!(
                Some(at) == before || Some(at) == after,
                "callbacks of {frames}: a downbeat at {at}, the loop starting at {before:?} or {after:?}"
            );
        }
        rig.retire();
    }
}

/// Section 8's `a_note_at_the_loop_end_does_not_flam_across_a_sweep`: the same cycle through a
/// 200-step merged gesture from 160 down to 60 BPM, then three laps, in callbacks of 32, 97, 512
/// and 1024 frames. The note on the loop end never sounds (the loop never reaches it; a callback
/// loop ending even a sample past the document's plays it just before the wrap, a flam with the
/// downbeat), and the downbeat sounds once every lap. Base failure: as above, the drifted loop
/// end. Control: as above (the held loop converted in the callback): the loop-end note sounds.
#[test]
fn a_note_at_the_loop_end_does_not_flam_across_a_sweep() {
    let base = session(160.0);
    let lap = merged_step(&base, 60.0).edit.loop_range.len() as usize;
    for frames in [32usize, 97, 512, 1024] {
        let rig = gesture(&base, (1..=200).map(|i| 160.0 - 0.5 * f64::from(i)), frames, 3 * lap + frames, false);
        assert!(rig.wraps >= 7, "callbacks of {frames}: {} laps", rig.wraps);
        assert!(rig.loop_ends.is_empty(), "callbacks of {frames}: the loop-end note sounded at {:?}", rig.loop_ends);
        assert_eq!(rig.downbeats.len(), rig.wraps, "callbacks of {frames}: one downbeat per lap");
        rig.retire();
    }
}
