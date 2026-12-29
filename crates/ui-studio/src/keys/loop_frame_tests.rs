//! The piano roll repeats a loop as playback does (ADR 0019), its two exceptions included: a loop
//! whose end rounds to the clip's first tick, so the clip starts in its first repeat, and a cycle too
//! short for the tick grid, which repeats by samples. What is drawn is checked against the note-ons
//! playback sends.

use super::*;
use transit_midi::Sequence;
use transit_model::{ChannelFormat, Clip, ClipLoop, Session, TrackKind};
use transit_time::{SampleRate, Samples};

const Q: i64 = transit_time::TICKS_PER_QUARTER;

/// `s` in the app with `clip` open in the piano roll.
fn open(s: Session, track: TrackId, clip: ClipId) -> T {
    let mut app = StudioApp::new(transit_engine::Engine::new(s), None, Services::default());
    app.ui.show_mixer = true;
    app.ui.show_devices = false;
    let mut t = T { app, ctx: egui::Context::default(), time: 0.0, width: 1400.0, painted_text: Vec::new(), shapes: Vec::new(), track, clip };
    t.frames(3);
    assert!(t.app.open_keys(clip));
    t.frames(3);
    t
}

/// A clip on a new track at `start` looping `looping` out to `length`, a key of its own from 40 up
/// at each of `ticks`.
fn session(hz: u32, bpm: f64, start: i64, length: Samples, looping: ClipLoop, ticks: &[i64]) -> (Session, TrackId, ClipId) {
    let mut s = Session { sample_rate: SampleRate::new(hz).unwrap(), ..Session::default() };
    s.tempo.set_tempo(0, bpm).unwrap();
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let mut seq = Sequence::default();
    for (i, tick) in ticks.iter().enumerate() {
        seq.notes.push(Note { pitch: 40 + i as u8, velocity: 100, release_velocity: 64, channel: 0, start: *tick, length: 1 });
    }
    let id = s.new_clip_id();
    let mut c = Clip::midi(id, "loop", s.tempo.tick_to_samples(start, s.sample_rate), length, seq);
    c.looping = Some(looping);
    assert!(transit_engine::edit::place_clip(&mut s, track, c));
    (s, track, id)
}

impl T {
    /// Every note-on of the open clip: the sample, and the key's place in `ticks`.
    fn note_ons(&self) -> Vec<(Samples, usize)> {
        let s = self.app.engine.session();
        let c = s.find_clip(self.clip).unwrap().1;
        transit_mix::clip_note_ons(s, self.track, c.start, c.length as usize).into_iter().map(|(at, key)| (at, usize::from(key) - 40)).collect()
    }

    /// Draws a frame with the playhead exactly at session sample `at`: the simulated transport moves
    /// by one frame's time before it is drawn.
    fn play_sample(&mut self, at: Samples) {
        let mut from = at;
        // A frame's time is 800 samples or one off.
        for _ in 0..4 {
            self.app.sim.as_mut().unwrap().0 = from;
            self.frames(1);
            let past = self.app.heard_position() - at;
            if past == 0 {
                break;
            }
            from -= past;
        }
        assert_eq!(self.app.heard_position(), at, "drawn at the asked sample");
    }
}

/// The right half of a one-bar loop split on the bar 3 line at 44.1 kHz and 102.5 BPM, as an earlier
/// build saved it: `{-103,258, 1}`, a first pass of no ticks. The roll shows it as the loop it is, on
/// its cycle, with the repeats drawn, and the playhead in the cycle from the clip's first sample.
#[test]
fn a_loop_with_no_first_pass_is_shown_as_playback_repeats_it() {
    let bar = 4 * Q;
    let ticks = [0, Q, 3 * Q + Q / 2];
    let saved = ticks.map(|tick| tick - bar);
    let (s, track, id) = session(44_100, 102.5, 2 * bar, 6 * 103_259, ClipLoop { start: -103_258, end: 1 }, &saved);
    let cut = s.find_clip(id).unwrap().1.start;
    assert_eq!(cut, 206_517);
    let mut t = open(s, track, id);
    let l = &t.app.keys.layout;
    assert_eq!((l.loop_cycle, l.clip_ticks), (Some((-bar, 0)), 0));
    assert_eq!(l.scroll_ticks, -bar as f64, "opened on the cycle");
    // Six bars from the cycle's start: the cycle and most of the repeats.
    let grid = l.grid;
    t.zoom_to((grid[2] - grid[0]) / 24.0);
    t.app.open_keys(id);
    t.frames(2);
    let held = t.view();
    let first = t.app.keys.layout.clip_start_ticks;
    let ons = t.note_ons();
    assert!(ons.len() >= 15 && ons[0] == (cut, 0), "the downbeat sounds on the clip's first sample: {:?}", ons.first());
    let drawn: Vec<(u8, i64)> = t.app.keys.layout.loop_ghosts.iter().map(|g| (g.pitch, g.start)).collect();
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    for (at, i) in ons {
        t.play_sample(at);
        assert_eq!(t.view(), held, "the view stays on the cycle at sample {at}");
        let x = t.drawn_playhead();
        assert!((x - saved[i] as f64).abs() < 1.0, "sample {at} sounds the note at {}, the playhead is at {x}", saved[i]);
        let s = t.app.engine.session();
        let rel = s.tempo.samples_to_ticks(at, s.sample_rate) - first;
        if (rel as f64) < held.1 {
            assert!(t.drawn_repeat().is_some_and(|r| (r - rel as f64).abs() < 1.0), "and in the repeat at {rel}: {:?}", t.drawn_repeat());
            assert!(drawn.contains(&(40 + i as u8, rel)), "a repeat is drawn at {rel}: {drawn:?}");
        }
    }
}

/// 64 samples a cycle, two ticks by its edges and three notes inside: a tick count drifts from
/// playback with every repeat.
#[test]
fn a_cycle_off_the_tick_grid_is_drawn_where_playback_repeats_it() {
    let ticks = [0, 1, 2, 3];
    let (s, track, id) = session(48_000, 120.0, 4 * Q, 96_000, ClipLoop { start: 13, end: 77 }, &ticks);
    let mut t = open(s, track, id);
    assert_eq!(t.app.keys.layout.loop_cycle, Some((1, 3)));
    t.zoom_to(800.0);
    let first = t.app.keys.layout.clip_start_ticks;
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    // Every 97th note-on, to the clip's end: hundreds of repeats, and the drift would grow.
    let ons = t.note_ons();
    assert!(ons.len() > 4_000);
    for (at, i) in ons.iter().step_by(97).copied() {
        t.play_sample(at);
        let x = t.drawn_playhead();
        assert!((x - ticks[i] as f64).abs() < 0.5, "sample {at} sounds the note at {}, the playhead is at {x}", ticks[i]);
    }
    // The repeats drawn are the ones that sound, where they sound.
    let (_, hi) = t.view();
    let s = t.app.engine.session();
    let mut want: Vec<(i64, u8)> = ons
        .iter()
        .map(|(at, i)| (s.tempo.samples_to_ticks(*at, s.sample_rate) - first, 40 + *i as u8, *at))
        .filter(|(rel, _, at)| *rel < hi as i64 && *at >= 96_000 + 77)
        .map(|(rel, key, _)| (rel, key))
        .collect();
    let mut got: Vec<(i64, u8)> = t.app.keys.layout.loop_ghosts.iter().map(|g| (g.start, g.pitch)).filter(|(rel, _)| *rel < hi as i64).collect();
    want.sort_unstable();
    got.sort_unstable();
    assert!(want.len() > 100, "{}", want.len());
    assert_eq!(got, want);
}

/// Behind another open clip, a loop with no first pass counts up to its start: its repeats are not
/// followed, and nothing before the clip in front is.
#[test]
fn a_loop_with_no_first_pass_behind_the_front_clip_is_followed_up_to_its_start() {
    let bar = 4 * Q;
    let (s, track, behind) = session(44_100, 102.5, 2 * bar, 6 * 103_259, ClipLoop { start: -103_258, end: 1 }, &[-bar]);
    let mut t = open(s, track, behind);
    let front = t.app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let end = t.samples(bar);
    let front = t.app.run("midi.new_clip", json!({"tracks": [front], "start": 0, "end": end})).unwrap()["clip"].as_u64().unwrap();
    t.app.run("edit.select", json!({"clips": [front, behind.0]})).unwrap();
    assert!(t.app.open_keys(ClipId(front)));
    t.frames(3);
    assert_eq!((t.app.keys.layout.clip, t.app.keys.layout.clips.len()), (Some(front), 2));
    t.view_bars(0.5);
    t.play();
    for (at, followed) in [(bar + bar / 2, true), (2 * bar - bar / 16, true), (2 * bar + bar / 8, false), (4 * bar, false)] {
        t.app.keys.scroll = 0.0;
        let rel = t.playhead_at(at);
        assert!(t.app.keys.layout.playhead.is_some(), "it sounds, so the playhead moves");
        assert_eq!(t.on_screen(rel), followed, "{rel}: {:?}", t.view());
        assert!(followed || t.view().0 == 0.0, "{rel}: {:?}", t.view());
    }
}
