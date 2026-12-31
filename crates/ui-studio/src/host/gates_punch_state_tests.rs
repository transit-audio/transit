//! ADR 0069 installment U1b end to end, through the attached host on the device-free Player (on
//! the helpers of `gates_tests.rs`): the live controller snapshot the audio thread writes at the
//! capture start (injected here, as the device-free Player stands in for it), the pass punched in
//! and out while playing, the take placed by the host's Stop path; then what playback sends the
//! instrument is heard through the mix and compared with what the player performed.
use super::*;
use std::sync::{Arc, Mutex};
use transit_mix::Message;
use transit_model::TrackId;
use transit_playback::live_controllers::SnapshotEntry;
use transit_playback::midi_capture::CapturedEvent;

fn captured(frame: u64, track: TrackId, channel: u8, message: Message) -> CapturedEvent {
    CapturedEvent { frame, track, channel, message, approximate: false, lead: 0, tempo_shift: 0, unmapped: false, press: false, ticket: 0 }
}

fn key(frame: u64, track: TrackId, key: u8, on: bool) -> CapturedEvent {
    let message = if on {
        Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    captured(frame, track, 0, message)
}

fn held(track: TrackId, channel: u8, order: u64, message: Message) -> SnapshotEntry {
    SnapshotEntry { track, channel, message, order }
}

fn pedal(value: u8) -> Message {
    Message::Control { cc: 64, value }
}

fn step_frames(app: &mut StudioApp, frames: usize) {
    player(app).step_device_free_frames(frames);
    let at = app.host_now;
    app.step_host(0.0, 0.0, at);
    invariants(app, "after a step");
}

/// Steps until `done`. // timing: a stall bound on device-free blocks that only ends a hung wait.
fn until_frames(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step_frames(app, 256);
    }
    assert!(done(app), "not reached in {limit} steps: {:?} {}", app.lifecycle.phase, app.status);
}

/// Playing on the armed MIDI track: (app, track, folder).
fn playing() -> (StudioApp, TrackId, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    let t = app.engine.session().tracks[0].id;
    cmd(&mut app, "transport.play", json!({})).unwrap();
    until_frames(&mut app, 200, |a| a.lifecycle.phase == TransportPhase::Playing);
    (app, t, dir)
}

/// Punch in while playing with `snapshot` (what the audio thread writes when the capture starts):
/// the latch.
fn punch_in(app: &mut StudioApp, snapshot: &[SnapshotEntry]) -> transit_playback::record::start::Point {
    cmd(app, "transport.record", json!({})).unwrap();
    until_frames(app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    for &entry in snapshot {
        player(app).inject_midi_snapshot(entry);
    }
    player(app).midi_recording_latch().unwrap()
}

/// Inject `events` (frames after the latch), play past the last, punch out and wait for the take
/// to be placed while playback continues: the take's end, in session samples.
fn punch_out(app: &mut StudioApp, latch: transit_playback::record::start::Point, events: &[(u64, CapturedEvent)]) -> i64 {
    for &(after, e) in events {
        player(app).inject_midi_capture(CapturedEvent { frame: latch.output_frame + after, ..e });
    }
    let last = events.iter().map(|(after, _)| *after).max().unwrap_or(0);
    let rate = app.engine.session().sample_rate.hz();
    while player(app).samples_since(latch, rate).unwrap() <= last as i64 + 256 {
        step_frames(app, 256);
    }
    let end = latch.position.sample + player(app).samples_since(latch, rate).unwrap();
    cmd(app, "transport.record", json!({})).unwrap();
    until_frames(app, 60, |a| a.lifecycle.phase == TransportPhase::Playing && !a.record_engaged());
    end
}

// ---- the ears: what playback sends the instrument ----

type Log = Arc<Mutex<Vec<(i64, [u8; 3])>>>;

/// An instrument that logs every message (notes as their status bytes) at its frame.
struct Ears {
    inner: Box<dyn transit_dsp::Plugin>,
    log: Log,
    pending: Vec<(usize, [u8; 3])>,
    rendered: i64,
}

impl transit_dsp::Plugin for Ears {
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
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.pending.sort_by_key(|(o, _)| *o);
        let mut log = self.log.lock().unwrap();
        for (o, m) in self.pending.drain(..) {
            log.push((self.rendered + o as i64, m));
        }
        self.rendered += frames as i64;
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.pending.push((offset, [0x90, note, velocity]));
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.pending.push((offset, [0x80, note, 0]));
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.pending.push((offset, msg));
    }
}

/// Plays the session's track `t` from `from` to `to` with the logging instrument on it: every
/// message heard at its session sample, without the start's reset-all-controllers.
fn hear(app: &StudioApp, t: TrackId, from: i64, to: i64) -> Vec<(i64, [u8; 3])> {
    use transit_mix::{DeviceGeneration, MixEngine, NewInstance, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget};
    let mut s = app.engine.session().clone();
    let track = s.track_mut(t).unwrap();
    track.kind = transit_model::TrackKind::Instrument;
    track.instrument = Some(transit_model::Insert::new("clap:test.ears"));
    let log: Log = Arc::default();
    let block = 256;
    let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: block as u32, out_channels: 0, in_channels: 0 };
    let mut eng = MixEngine::realtime(target);
    let mut comp = PlanCompiler::new(target, PlanLimits::default());
    let mut ears = Some(Ears { inner: transit_dsp::create("gain").unwrap(), log: Arc::clone(&log), pending: Vec::with_capacity(4096), rendered: 0 });
    let mut make = |spec: &transit_mix::InstanceSpec, _: transit_mix::SlotGen| {
        (spec.track == t && spec.slot == transit_mix::INSTRUMENT_SLOT)
            .then(|| ears.take())
            .flatten()
            .map(|e| NewInstance { plugin: Box::new(e), refused_state: false })
    };
    let mut env = comp.compile(Arc::new(s), comp.active(), PlanGeneration::from_raw(1), &mut make).unwrap();
    assert_eq!(eng.adopt_plan(&mut env), transit_mix::Adoption::Adopted);
    comp.reclaim(env);
    let mut out = vec![vec![0.0f32; block]; eng.main_channels().max(2)];
    let mut pos = from;
    while pos < to {
        eng.render_active(pos, block, &mut out);
        pos += block as i64;
    }
    let got = log.lock().unwrap().clone();
    got.into_iter().map(|(f, m)| (from + f, m)).filter(|(_, m)| *m != [0xB0, 121, 0]).collect()
}

/// The last value heard for status kind `status` (high nibble) and controller `number` (0 for
/// bend, pressure and program) at or before `at`.
fn value_at(heard: &[(i64, [u8; 3])], at: i64, status: u8, number: u8) -> Option<u8> {
    heard
        .iter()
        .rfind(|(f, m)| *f <= at && m[0] & 0xF0 == status && (status != 0xB0 || m[1] == number))
        .map(|(_, m)| if status == 0xB0 || status == 0xE0 { m[2] } else { m[1] })
}

fn pedal_at(heard: &[(i64, [u8; 3])], at: i64) -> u8 {
    value_at(heard, at, 0xB0, 64).unwrap_or(0)
}

fn note_on_at(heard: &[(i64, [u8; 3])], pitch: u8) -> i64 {
    heard.iter().find(|(_, m)| m[0] & 0xF0 == 0x90 && m[1] == pitch).map(|(f, _)| *f).unwrap()
}

// ---- the cases ----

/// Sustain held from before the punch-in through notes played inside the take: playback holds it
/// from `b`, so the notes sustain as they were played. Base: no pedal at `b`. Control: the
/// snapshot left out of `held_of` (an empty `Held` list).
#[test]
fn sustain_held_from_before_the_punch_in_sustains_the_notes_inside() {
    let (mut app, t, _dir) = playing();
    let latch = punch_in(&mut app, &[held(t, 0, 1, pedal(127))]);
    let end = punch_out(&mut app, latch, &[(1_000, key(0, t, 60, true)), (3_000, key(0, t, 60, false))]);
    let b = latch.position.sample;
    let heard = hear(&app, t, 0, end + 4_096);
    let on = note_on_at(&heard, 60);
    assert_eq!(pedal_at(&heard, b), 127, "down at b");
    assert_eq!(pedal_at(&heard, on), 127, "down when the note is played");
    assert_eq!(pedal_at(&heard, b + 3_100), 127, "down after its key is released, as performed");
    assert_eq!(pedal_at(&heard, end + 100), 0, "released where the take ends");
}

/// Sustain pressed inside and released after the punch-out: down from where it was pressed; the
/// release after the take's end is not in the take, and the take's end releases it. Control:
/// `exit` and the clip-end release both skipped (the pedal stays down after the take).
#[test]
fn sustain_pressed_inside_and_released_after_the_punch_out() {
    let (mut app, t, _dir) = playing();
    let latch = punch_in(&mut app, &[]);
    let events = [(2_000, captured(0, t, 0, pedal(127))), (3_000, key(0, t, 62, true)), (4_000, key(0, t, 62, false))];
    let end = punch_out(&mut app, latch, &events);
    let b = latch.position.sample;
    let heard = hear(&app, t, 0, end + 4_096);
    // Events sit on the tick grid (25 samples here): a tick's margin before the press.
    assert_eq!(pedal_at(&heard, b + 1_950), 0, "up before it was pressed");
    // After the note's release and before the take's end (at least 4,256 after b).
    assert!(end > b + 4_200, "{end}");
    assert_eq!(pedal_at(&heard, b + 4_100), 127, "down from where it was pressed, through the note's release");
    assert_eq!(pedal_at(&heard, end + 100), 0, "no pedal left down after the take");
}

/// Pitch bend and the modulation wheel away from rest at the punch-in: the take starts with both,
/// ahead of its first note. Control: `entry` writing nothing but pedals.
#[test]
fn pitch_bend_and_modulation_away_from_rest_at_the_punch_in() {
    let (mut app, t, _dir) = playing();
    let snapshot = [held(t, 0, 1, Message::PitchBend { value: 10_000 }), held(t, 0, 2, Message::Control { cc: 1, value: 70 })];
    let latch = punch_in(&mut app, &snapshot);
    let end = punch_out(&mut app, latch, &[(0, key(0, t, 64, true)), (2_000, key(0, t, 64, false))]);
    let heard = hear(&app, t, 0, end + 1_024);
    let on = note_on_at(&heard, 64);
    let before: Vec<[u8; 3]> = heard.iter().filter(|(f, _)| *f == on).map(|(_, m)| *m).collect();
    let note = before.iter().position(|m| m[0] & 0xF0 == 0x90).unwrap();
    assert!(before[..note].contains(&[0xE0, (10_000 & 127) as u8, (10_000 >> 7) as u8]), "{before:?}");
    assert!(before[..note].contains(&[0xB0, 1, 70]), "{before:?}");
}

/// A punch-in over an existing clip whose own pedal is down: the take merges into it; the old
/// pedal stays down through the take and after it, as the one physical pedal would. Control: the
/// merged-down, own-down case writing a pedal-up.
#[test]
fn a_punch_in_over_an_existing_clip_whose_pedal_is_down() {
    let (mut app, t, _dir) = playing();
    {
        let s = app.engine.session_mut();
        let id = s.new_clip_id();
        let seq = transit_midi::Sequence {
            notes: vec![transit_midi::Note { pitch: 40, velocity: 90, release_velocity: 64, channel: 0, start: 0, length: 10 }].into(),
            ctrls: vec![transit_midi::CtrlEvent { tick: 0, channel: 0, kind: transit_midi::CtrlKind::Cc(64), value: 127 }],
        };
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::midi(id, "old", 0, 48_000 * 60, seq));
    }
    let latch = punch_in(&mut app, &[]);
    let end = punch_out(&mut app, latch, &[(1_000, key(0, t, 67, true)), (2_000, key(0, t, 67, false))]);
    assert_eq!(app.engine.session().track(t).unwrap().clips().len(), 1, "merged");
    let heard = hear(&app, t, 0, end + 4_096);
    assert_eq!(pedal_at(&heard, latch.position.sample + 1_500), 127);
    assert_eq!(pedal_at(&heard, end + 2_000), 127, "the old pedal is still down after the take");
}

/// Two punches in one pass of playback, each with a state of its own: the first with the pedal
/// down and the wheel at 40, the second with the pedal up and the wheel at 90. Each take starts
/// with its own state; nothing of the first pass's snapshot reaches the second (its pedal would
/// sound through the second take). Control: the capture keeping the snapshot across passes
/// (`take_snapshot` cloning instead of taking, and the `clear` at the next prepare removed).
#[test]
fn two_punches_in_one_pass_each_start_with_their_own_state() {
    let (mut app, t, _dir) = playing();
    let wheel = |value| Message::Control { cc: 1, value };
    let first = punch_in(&mut app, &[held(t, 0, 1, pedal(127)), held(t, 0, 2, wheel(40))]);
    let end1 = punch_out(&mut app, first, &[(500, key(0, t, 60, true)), (1_000, key(0, t, 60, false))]);
    for _ in 0..8 {
        step_frames(&mut app, 256);
    }
    let second = punch_in(&mut app, &[held(t, 0, 3, wheel(90))]);
    let end2 = punch_out(&mut app, second, &[(500, key(0, t, 62, true)), (1_000, key(0, t, 62, false))]);
    let heard = hear(&app, t, 0, end2 + 4_096);
    let (b1, b2) = (first.position.sample, second.position.sample);
    assert!(end1 < b2, "two takes: {end1} {b2}");
    assert_eq!((pedal_at(&heard, b1 + 600), value_at(&heard, b1 + 600, 0xB0, 1)), (127, Some(40)), "the first take: its own state");
    assert_eq!((pedal_at(&heard, b2 + 600), value_at(&heard, b2 + 600, 0xB0, 1)), (0, Some(90)), "the second take: its own state");
    assert_eq!(pedal_at(&heard, end2 + 100), 0);
}

/// Pedals held on two channels at the punch-in are written on the channels they were held on.
/// Control: `entry` writing every pedal on channel 1.
#[test]
fn channel_separate_pedals_keep_their_channels() {
    let (mut app, t, _dir) = playing();
    let latch = punch_in(&mut app, &[held(t, 2, 1, pedal(127)), held(t, 5, 2, pedal(90)), held(t, 0, 3, pedal(0))]);
    punch_out(&mut app, latch, &[(500, key(0, t, 60, true)), (1_000, key(0, t, 60, false))]);
    let clip = &app.engine.session().track(t).unwrap().clips()[0];
    let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
    let first: Vec<(u8, i32)> =
        sequence.ctrls.iter().filter(|c| c.tick == 0 && c.kind == transit_midi::CtrlKind::Cc(64)).map(|c| (c.channel, c.value)).collect();
    assert_eq!(first, vec![(2, 127), (5, 90)], "the held pedals on their channels; channel 1's was up");
}
