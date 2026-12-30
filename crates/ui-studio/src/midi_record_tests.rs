//! MIDI recording through the host: a finished capture pass becomes clips on the armed tracks.
//! The audio thread's capture is exercised in `transit-playback`; here a synthetic pass stands
//! in for it (120 bpm, 4/4, 48 kHz: a beat is 24,000 samples and 960 ticks).

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_midi::Sequence;
use transit_mix::{Message, NoteId};
use transit_model::{ClipContent, TrackId};
use transit_playback::MidiTake;
use transit_playback::midi_capture::CapturedEvent;
use transit_playback::record::start::Point;
use transit_playback::timeline_map::Position;

const BEAT: i64 = 24_000;
const TICKS: i64 = transit_time::TICKS_PER_QUARTER;
/// The device frame the synthetic latch sits at.
pub(crate) const LATCH: u64 = 10_000;

#[test]
fn transport_locate_finalizes_the_pass_before_restart_failure_and_keeps_the_take() {
    let (mut app, track) = app();
    app.record_start = 0;
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(BEAT, None, None);
    app.finished_test_midi = Some(pass(track, Some(0), vec![on(LATCH, track, 60), off(LATCH + 12_000, track, 60)]));
    // Admitted at once (ADR 0062 section 7): the pass is finalized when the command returns.
    app.run("transport.locate", json!({"at": 4 * BEAT})).unwrap();
    assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1);
    assert_eq!(crate::host::testing::resume_target(&app), Some(4 * BEAT));
    app.handle_transport(0.0);
    assert!(crate::host::testing::nothing_records(&app) && !app.is_playing());
    assert_eq!(app.status, "Cannot record: no audio device is open to record MIDI");
    assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1);
}

/// ADR 0069 section 9.9 (tables B): on the simulated transport, Record while a pass records punches
/// out at once: the take is placed and the simulation keeps playing.
#[test]
fn simulated_record_while_recording_punches_out_and_keeps_playing() {
    let (mut app, track) = app();
    app.record_start = 0;
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(BEAT, None, None);
    app.finished_test_midi = Some(pass(track, Some(0), vec![on(LATCH, track, 60), off(LATCH + 12_000, track, 60)]));
    assert_eq!(app.run("transport.record", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1, "the take is placed");
    assert!(app.is_playing(), "the simulation keeps playing");
    assert!(!app.engine.transport.recording && !app.record_engaged());
}

#[test]
fn transport_locate_passes_remain_one_record_undo_operation() {
    let (mut app, track) = app();
    let before = app.engine.undo_history().len();
    // Substitute finished device captures for two adjacent passes, preserving host finalization.
    crate::host::testing::set_resume(&mut app, Some(4 * BEAT));
    record(&mut app, 0, None, BEAT, pass(track, Some(0), vec![on(LATCH, track, 60), off(LATCH + 12_000, track, 60)]));
    crate::host::testing::set_resume(&mut app, None);
    record(&mut app, 4 * BEAT, None, 5 * BEAT, pass(track, Some(4 * BEAT), vec![on(LATCH, track, 64), off(LATCH + 12_000, track, 64)]));
    assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 2);
    assert_eq!(app.engine.undo_history().len(), before + 1);
    app.run("edit.undo", json!({})).unwrap();
    assert!(app.engine.session().track(track).unwrap().clips().is_empty());
}

#[test]
fn undo_between_transport_locate_passes_does_not_fold_an_unrelated_edit() {
    let (mut app, track) = app();
    let before = app.engine.undo_history().len();
    crate::host::testing::set_resume(&mut app, Some(4 * BEAT));
    record(&mut app, 0, None, BEAT, pass(track, Some(0), vec![on(LATCH, track, 60), off(LATCH + 12_000, track, 60)]));
    crate::host::testing::set_resume(&mut app, None);
    app.run("edit.undo", json!({})).unwrap();
    record(&mut app, 4 * BEAT, None, 5 * BEAT, pass(track, Some(4 * BEAT), vec![on(LATCH, track, 64), off(LATCH + 12_000, track, 64)]));
    assert_eq!(app.engine.undo_history().len(), before + 1);
    app.run("edit.undo", json!({})).unwrap();
    assert!(app.engine.session().track(track).is_some(), "undoing Record must preserve the earlier track edit");
}

fn app() -> (StudioApp, TrackId) {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    (app, t)
}

pub(crate) fn on(frame: u64, track: TrackId, key: u8) -> CapturedEvent {
    CapturedEvent {
        frame,
        track,
        channel: 0,
        message: Message::NoteOn { key, velocity: 100, id: NoteId::NONE },
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    }
}

pub(crate) fn off(frame: u64, track: TrackId, key: u8) -> CapturedEvent {
    CapturedEvent { message: Message::NoteOff { key, velocity: 0, id: NoteId::NONE }, ..on(frame, track, key) }
}

/// A finished pass whose latch sits at session sample `sample` (device frame [`LATCH`]).
pub(crate) fn pass(track: TrackId, sample: Option<i64>, events: Vec<CapturedEvent>) -> MidiTake {
    let start = sample.map(|sample| Point { host_ns: 0, output_frame: LATCH, position: Position { sample, fraction: 0, denominator: 1 } });
    MidiTake { tracks: vec![track], start, events, dropped: 0, device_rate: 48_000, snapshot: Vec::new() }
}

/// Record from `start` to `stop` (session samples) with `take` as what the audio thread captured,
/// then Stop through the host. No count-in.
fn record(app: &mut StudioApp, start: i64, pass_len: Option<i64>, stop: i64, take: MidiTake) {
    record_counted(app, start, 0, pass_len, stop, take);
}

/// As [`record`], after a count-in of `count_in` samples.
pub(crate) fn record_counted(app: &mut StudioApp, start: i64, count_in: i64, pass_len: Option<i64>, stop: i64, take: MidiTake) {
    app.record_start = start;
    app.take_plan = Some(transit_engine::io::Recording {
        start,
        pass: pass_len,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: Some(count_in),
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(stop, None, None);
    app.finished_test_midi = Some(take);
    app.stop_play();
}

fn clip_notes(app: &StudioApp, id: transit_model::ClipId) -> Vec<(u8, i64, i64, u8)> {
    let s = app.engine.session_arc();
    let clip = s.tracks.iter().flat_map(|t| t.playlists.iter()).flat_map(|p| p.clips.iter()).find(|c| c.id == id).unwrap();
    let ClipContent::Midi { sequence: Sequence { notes, .. } } = &clip.content else { panic!("not MIDI") };
    notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect()
}

#[test]
fn two_played_notes_become_one_clip_at_the_latch_with_their_ticks_and_one_undo_step() {
    let (mut app, t) = app();
    let before = app.engine.undo_history().len();
    // Played a beat and a half and three beats after the latch; held a beat and half a beat.
    let frames = |beats: f64| LATCH + (beats * BEAT as f64) as u64;
    let events = vec![on(frames(1.5), t, 60), off(frames(2.5), t, 60), on(frames(3.0), t, 64), off(frames(3.5), t, 64)];
    record(&mut app, 2 * BEAT, None, 2 * BEAT + 4 * BEAT, pass(t, Some(2 * BEAT), events));
    let clips = app.engine.session().track(t).unwrap().clips().to_vec();
    assert_eq!(clips.len(), 1);
    assert_eq!((clips[0].start, clips[0].length), (2 * BEAT, 4 * BEAT));
    assert_eq!(clip_notes(&app, clips[0].id), vec![(60, TICKS * 3 / 2, TICKS, 100), (64, TICKS * 3, TICKS / 2, 100)]);
    assert_eq!(app.engine.undo_history().len(), before + 1);
    assert_eq!(app.engine.undo_history().last().map(String::as_str), Some("Record"));
    assert!(app.status.starts_with("Recorded 1 MIDI clip (2 notes)"), "{}", app.status);
    assert!(app.take_plan.is_none() && crate::host::testing::nothing_records(&app));
    // The new clip is selected, ready to edit.
    assert_eq!(app.engine.session().edit.selected_clips, vec![clips[0].id]);
    app.run("edit.undo", json!({})).unwrap();
    assert!(app.engine.session().track(t).unwrap().clips().is_empty(), "undo removes the clip");
}

#[test]
fn events_on_other_tracks_are_not_recorded_and_a_count_in_pickup_starts_the_clip_before_the_latch() {
    let (mut app, t) = app();
    let other = TrackId(t.0 + 100);
    // A key pressed during a one-beat count-in (frame 500, 9,500 frames before the latch), one on
    // an unarmed track, then the first downbeat note a quarter second after the latch, which a
    // count-in placed at the cursor. The count-in key is a pickup: the clip covers the whole
    // count-in (ADR 0052 decision 8, Logic's behavior).
    let events = vec![
        on(500, t, 48),
        off(900, t, 48),
        on(LATCH + 12_000, other, 70),
        off(LATCH + 13_000, other, 70),
        on(LATCH + 12_000, t, 60),
        off(LATCH + 24_000, t, 60),
    ];
    record_counted(&mut app, 4 * BEAT, BEAT, None, 8 * BEAT, pass(t, Some(4 * BEAT), events));
    let clips = app.engine.session().track(t).unwrap().clips().to_vec();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].start, 3 * BEAT, "the clip starts at the count-in start, before the latch");
    // The pickup is 14,500 samples (580 ticks) into the count-in; the downbeat note keeps its
    // place, a half beat after the latch.
    assert_eq!(clip_notes(&app, clips[0].id), vec![(48, 580, 16, 100), (60, TICKS + TICKS / 2, TICKS / 2, 100)]);
}

#[test]
fn stop_during_the_count_in_or_with_nothing_played_records_nothing() {
    let (mut app, t) = app();
    let before = app.engine.undo_history().len();
    // The latch never started: Stop cancelled the count-in.
    record(&mut app, 0, None, 0, pass(t, None, vec![on(LATCH, t, 60), off(LATCH + 100, t, 60)]));
    assert!(app.engine.session().track(t).unwrap().clips().is_empty());
    // Started, but no channel events were captured.
    record(&mut app, 0, None, 4 * BEAT, pass(t, Some(0), vec![]));
    assert!(app.engine.session().track(t).unwrap().clips().is_empty());
    assert_eq!(app.engine.undo_history().len(), before, "no undo step either");
}

#[test]
fn a_note_still_held_at_stop_is_closed_at_the_stop_sample() {
    let (mut app, t) = app();
    record(&mut app, 0, None, 3 * BEAT, pass(t, Some(0), vec![on(LATCH + BEAT as u64, t, 60)]));
    let id = app.engine.session().track(t).unwrap().clips()[0].id;
    assert_eq!(clip_notes(&app, id), vec![(60, TICKS, 2 * TICKS, 100)]);
}

#[test]
fn recording_over_a_clip_overdubs_into_it_and_undoes_alone() {
    let (mut app, t) = app();
    record(&mut app, 0, None, 4 * BEAT, pass(t, Some(0), vec![on(LATCH, t, 60), off(LATCH + BEAT as u64, t, 60)]));
    let first = app.engine.session().track(t).unwrap().clips()[0].id;
    let undo = app.engine.undo_history().len();
    record(&mut app, BEAT * 2, None, 4 * BEAT, pass(t, Some(2 * BEAT), vec![on(LATCH, t, 64), off(LATCH + BEAT as u64, t, 64)]));
    assert_eq!(app.engine.session().track(t).unwrap().clips().len(), 1);
    assert_eq!(clip_notes(&app, first), vec![(60, 0, TICKS, 100), (64, 2 * TICKS, TICKS, 100)]);
    assert_eq!(app.engine.undo_history().len(), undo + 1);
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(clip_notes(&app, first).len(), 1);
}

#[test]
fn loop_recording_two_passes_makes_a_take_per_pass() {
    let (mut app, t) = app();
    let pass_frames = 2 * BEAT as u64;
    let events = vec![
        on(LATCH, t, 60),
        off(LATCH + 1_000, t, 60),
        on(LATCH + pass_frames + BEAT as u64, t, 62),
        off(LATCH + pass_frames + BEAT as u64 + 1_000, t, 62),
    ];
    record(&mut app, 4 * BEAT, Some(2 * BEAT), 4 * BEAT, pass(t, Some(4 * BEAT), events));
    let tr = app.engine.session().track(t).unwrap().clone();
    assert_eq!(tr.playlists.len(), 2, "each pass is a take on its own playlist, as audio takes are");
    for p in &tr.playlists {
        assert_eq!(p.clips.len(), 1);
        assert_eq!((p.clips[0].start, p.clips[0].length), (4 * BEAT, 2 * BEAT));
    }
    // The newest pass plays, on the playlist the track played before; pass 1 is the other take (#25).
    assert_eq!(tr.active_playlist, 0);
    assert_eq!(clip_notes(&app, tr.playlists[0].clips[0].id)[0].1, TICKS);
    assert_eq!(clip_notes(&app, tr.playlists[1].clips[0].id)[0].1, 0);
}

#[test]
fn lost_events_are_reported() {
    let (mut app, t) = app();
    let mut take = pass(t, Some(0), vec![on(LATCH, t, 60), off(LATCH + 100, t, 60)]);
    take.dropped = 3;
    record(&mut app, 0, None, 2 * BEAT, take);
    assert!(app.status.contains("3 events lost"), "{}", app.status);
}

#[test]
fn one_lost_event_is_reported_in_the_singular() {
    let (mut app, t) = app();
    let mut take = pass(t, Some(0), vec![on(LATCH, t, 60), off(LATCH + 100, t, 60)]);
    take.dropped = 1;
    record(&mut app, 0, None, 2 * BEAT, take);
    assert!(app.status.contains("(1 note) on ") && app.status.ends_with("; 1 event lost"), "{}", app.status);
    assert!(!app.status.contains("1 events"), "{}", app.status);
}

#[test]
fn a_midi_only_pass_needs_an_open_audio_device() {
    let (mut app, _) = app();
    app.start_recording();
    assert!(app.status.contains("no audio device is open to record MIDI"), "{}", app.status);
    assert!(app.take_plan.is_none());
}

#[test]
fn a_midi_only_pass_runs_the_real_player_plumbing_and_clears_it_at_stop() {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    app.start_recording();
    let player = app.player.as_ref().unwrap();
    assert!(player.midi_recording_prepared(), "{}", app.status);
    assert!(app.take_plan.as_ref().is_some_and(|plan| plan.takes.is_empty()));
    player.inject_midi_capture(on(LATCH, t, 60));
    assert!(player.midi_recording_progress(48_000).is_empty(), "nothing counts before the latch is applied");
    app.stop_play();
    assert!(!app.player.as_ref().unwrap().midi_recording_prepared(), "Stop ends the pass");
    assert!(app.take_plan.is_none());
    assert!(app.engine.session().track(t).unwrap().clips().is_empty(), "the latch never started, so nothing is placed");
}

#[test]
fn the_lane_shows_a_growing_recording_clip_with_the_notes_played_so_far_until_stop_replaces_it() {
    let (mut app, t) = app();
    let ctx = egui::Context::default();
    let mut time = 0.0;
    let mut frames = |app: &mut StudioApp, n: usize| {
        for _ in 0..n {
            time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
                time: Some(time),
                ..Default::default()
            };
            app.raw_input_hook(&mut raw);
            let mut out = ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
        }
    };
    frames(&mut app, 3);
    assert!(app.arrange.layout.recording.is_empty());
    let events = vec![on(LATCH, t, 60), off(LATCH + BEAT as u64, t, 60), on(LATCH + 2 * BEAT as u64, t, 64)];
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(4 * BEAT, None, None);
    app.finished_test_midi = Some(pass(t, Some(0), events));
    frames(&mut app, 3);
    let lane = &app.arrange.layout.recording;
    assert_eq!(lane.len(), 1, "one recording clip on the armed lane");
    assert_eq!(lane[0].track, t.0);
    assert_eq!(lane[0].notes.len(), 2, "two provisional notes, the held one closed at the playhead");
    assert!(lane[0].rect[2] > lane[0].rect[0]);
    assert!(app.engine.session().track(t).unwrap().clips().is_empty(), "nothing is placed until Stop");
    app.stop_play();
    frames(&mut app, 3);
    assert!(app.arrange.layout.recording.is_empty());
    assert_eq!(app.engine.session().track(t).unwrap().clips().len(), 1, "the real clip replaces it");
}

// K11: the MIDI take journal.

use transit_engine::midi_journal;

fn folder(name: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new(&format!("midijournal-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A pass of two notes under way with its journal armed and drained once (as a frame does).
fn journaled_pass(app: &mut StudioApp, t: TrackId, journal: &std::path::Path) {
    let frames = |beats: f64| LATCH + (beats * BEAT as f64) as u64;
    let events = vec![on(frames(1.5), t, 60), off(frames(2.5), t, 60), on(frames(3.0), t, 64), off(frames(3.5), t, 64)];
    app.midi_journal = Some(midi_journal::Writer::new(journal.to_path_buf()));
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: Some(journal.to_path_buf()),
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(4 * BEAT, None, None);
    app.finished_test_midi = Some(pass(t, Some(0), events));
    app.update_midi_live();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
}

#[test]
fn a_pass_is_journaled_each_frame_with_its_latch_and_the_clean_stop_deletes_the_journal() {
    let (mut app, t) = app();
    let dir = folder("clean");
    let path = midi_journal::journal_path(&dir, "Song");
    journaled_pass(&mut app, t, &path);
    let j = midi_journal::read(&path).unwrap();
    assert_eq!((j.header.output_frame, j.header.position, j.header.device_rate, j.header.session_rate), (LATCH, 0, 48_000, 48_000));
    assert_eq!((j.header.plan_start, j.header.tracks.clone()), (0, vec![t]));
    assert_eq!((j.records.len(), j.truncated), (4, false));
    // A second frame with nothing new appends nothing.
    app.update_midi_live();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    assert_eq!(midi_journal::read(&path).unwrap().records.len(), 4);
    app.stop_play();
    assert!(!path.exists(), "a clean Stop deletes the journal");
    assert_eq!(app.engine.session().track(t).unwrap().clips().len(), 1);
    assert!(app.midi_journal.is_none());
}

/// N7(a): at Stop the MIDI pass is drained and its journal flushed before the audio take writer is
/// joined, so a writer blocked in its disk write never holds back the MIDI played since the last
/// live journal update (a crash then keeps it). The hook reads the journal on disk at the join.
#[test]
fn the_final_midi_drain_is_on_disk_before_the_audio_take_writer_is_joined() {
    let (mut app, t) = app();
    let dir = folder("drain");
    let path = midi_journal::journal_path(&dir, "Song");
    journaled_pass(&mut app, t, &path);
    assert_eq!(midi_journal::read(&path).unwrap().records.len(), 4);
    // Played since the last live journal update: only the final drain takes it.
    let frames = |beats: f64| LATCH + (beats * BEAT as f64) as u64;
    let mut take = app.finished_test_midi.clone().unwrap();
    take.events.extend([on(frames(4.0), t, 67), off(frames(4.5), t, 67)]);
    app.finished_test_midi = Some(take);
    let seen = std::rc::Rc::new(std::cell::Cell::new(None));
    let (at_join, journal) = (seen.clone(), path.clone());
    app.test_at_writer_join = Some(Box::new(move |_| at_join.set(Some(midi_journal::read(&journal).ok().map(|j| j.records.len())))));
    app.stop_play();
    let at_join = seen.get().expect("the hook ran at the writer join");
    assert_eq!(at_join, Some(6), "the whole pass on disk before the writer is joined");
    assert_eq!(app.engine.session().track(t).unwrap().clips().len(), 1);
    assert!(!path.exists(), "a clean Stop still deletes the journal");
}

/// A pass whose app dies after its autosave is written: the journal and the plan stay on disk.
fn crash(root: &std::path::Path) -> (std::path::PathBuf, TrackId) {
    let (mut app, t) = app();
    app.autosave_dir = Some(root.join("Autosave"));
    let path = midi_journal::journal_path(&takes_of(&app, root), "Song");
    journaled_pass(&mut app, t, &path);
    assert!(app.write_autosave());
    drop(app);
    assert!(path.is_file());
    (path, t)
}

/// The folder an unsaved session records its takes (and journals) into.
fn takes_of(app: &StudioApp, root: &std::path::Path) -> std::path::PathBuf {
    root.join("Autosave").join(transit_engine::io::sanitize_name(&app.engine.session().name)).join("Audio Files")
}

/// A pass that has been autosaved once, as the plan alone, and then stopped: the clip is placed
/// in memory and its journal is held.
fn stopped(root: &std::path::Path) -> (StudioApp, TrackId, std::path::PathBuf) {
    let (mut app, t) = app();
    app.autosave_dir = Some(root.join("Autosave"));
    let path = midi_journal::journal_path(&takes_of(&app, root), "Song");
    journaled_pass(&mut app, t, &path);
    assert!(app.write_autosave());
    app.stop_play();
    assert_eq!(app.engine.session().track(t).unwrap().clips().len(), 1);
    (app, t, path)
}

fn flush(app: &StudioApp) {
    app.autosaver.as_ref().unwrap().flush().unwrap();
}

fn recovered(root: &std::path::Path) -> (StudioApp, transit_engine::autosave::Leftover) {
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert_eq!(left.len(), 1);
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(root.join("Autosave"));
    next.recover(&left[0]);
    (next, left.into_iter().next().unwrap())
}

#[test]
fn a_crash_after_the_clip_is_placed_but_before_the_autosave_rebuilds_it_once() {
    let root = folder("placed-unsaved");
    let (app, t, path) = stopped(&root);
    assert!(path.is_file(), "the journal outlives Stop until the autosave has the clip");
    drop(app);
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert!(left[0].recording && !left[0].midi_placed, "the leftover autosave still shows a pass under way");
    let (next, left) = recovered(&root);
    let clips = next.engine.session().track(t).unwrap().clips().to_vec();
    assert_eq!(clips.len(), 1, "rebuilt once");
    assert_eq!(clip_notes(&next, clips[0].id), vec![(60, TICKS * 3 / 2, TICKS, 100), (64, TICKS * 3, TICKS / 2, 100)]);
    assert!(!path.exists() && !left.dir.exists());
}

#[test]
fn a_crash_after_the_autosave_landed_discards_the_journal_without_a_duplicate_clip() {
    let root = folder("placed-saved");
    let (mut app, t, path) = stopped(&root);
    app.poll_journal();
    flush(&app);
    assert!(path.is_file(), "the plan still names it until a write without the recording lands");
    drop(app);
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert!(left[0].midi_placed && left[0].midi_journal.as_deref() == Some(path.as_path()));
    let (next, left) = recovered(&root);
    assert_eq!(next.engine.session().track(t).unwrap().clips().len(), 1, "the clip from the autosave, not a second one");
    assert!(!next.status.contains("recovered MIDI clip"), "{}", next.status);
    assert!(!path.exists() && !left.dir.exists());
}

#[test]
fn a_clean_stop_deletes_the_journal_once_the_autosave_without_the_recording_landed() {
    let root = folder("placed-clean");
    let (mut app, _, path) = stopped(&root);
    app.poll_journal();
    flush(&app);
    app.poll_journal();
    flush(&app);
    assert!(path.is_file(), "not yet: the second write has only just landed");
    app.poll_journal();
    assert!(!path.exists() && app.held_journals.is_empty());
    app.close_autosave();
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert_eq!(left.len(), 1);
    assert!(!left[0].recording && left[0].midi_journal.is_none());
}

#[test]
fn saving_the_session_releases_a_held_journal() {
    let root = folder("placed-saved-file");
    let (mut app, _, path) = stopped(&root);
    let file = root.join("Song.transit").to_string_lossy().into_owned();
    app.run("session.save", json!({"path": file})).unwrap();
    app.poll_journal();
    assert!(!path.exists() && app.held_journals.is_empty());
}

#[test]
fn after_a_crash_the_next_launch_offers_recovery_and_rebuilds_the_clip_on_the_same_track() {
    let root = folder("crash");
    let (path, t) = crash(&root);
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].midi_journal.as_deref(), Some(path.as_path()));
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(root.join("Autosave"));
    next.recover(&left[0]);
    let track = next.engine.session().track(t).unwrap();
    let clips = track.clips().to_vec();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].name, format!("{}_recovered", transit_engine::io::sanitize_name(&track.name)));
    assert_eq!(clip_notes(&next, clips[0].id), vec![(60, TICKS * 3 / 2, TICKS, 100), (64, TICKS * 3, TICKS / 2, 100)]);
    assert!(next.status.contains("recovered MIDI clip"), "{}", next.status);
    assert!(!path.exists() && !left[0].dir.exists(), "recovered: the journal and the leftover are gone");
}

#[test]
fn declining_recovery_deletes_the_journal() {
    let root = folder("decline");
    let (path, _) = crash(&root);
    let left = transit_engine::autosave::leftovers(&root.join("Autosave"));
    transit_engine::autosave::discard(&left[0]);
    assert!(!path.exists() && !left[0].dir.exists());
    assert!(transit_engine::autosave::leftovers(&root.join("Autosave")).is_empty());
}

/// Cycle `4..6` beats with the playhead at `at`, recording from there with no loop pass.
fn cycling(app: &mut StudioApp, at: i64) {
    let edit = &mut app.engine.session_mut().edit;
    edit.loop_playback = true;
    edit.loop_range = transit_time::Range::new(4 * BEAT, 6 * BEAT);
    // As `plan_recording` fixes it at the start of the pass.
    app.take_cycle = app.wanted_loop();
    app.record_start = at;
    app.take_plan = Some(transit_engine::io::Recording {
        start: at,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    });
    crate::host::testing::set_guard_recording(app, true);
    app.start_play(at, None, None);
}

/// The fake clock: the transport reaches `at`, and a frame of the UI sees it. Back inside the
/// loop means it wrapped once, which the simulated transport counts as at its own wraps.
fn tick(app: &mut StudioApp, at: i64) {
    if let Some(cycle) = app.take_cycle
        && at < app.engine.transport.position
    {
        app.sim_laps += cycle.len();
    }
    app.engine.transport.position = at;
    app.update_midi_live();
}

#[test]
fn a_wrapped_recording_stops_where_the_capture_got_to_not_where_the_cycle_wrapped_back_to() {
    let (mut app, t) = app();
    cycling(&mut app, 5 * BEAT);
    let beats = |b: f64| (b * BEAT as f64) as u64;
    // A note a beat in (the loop end), a second one half a beat into the second lap, held at Stop.
    let events = vec![on(LATCH, t, 60), off(LATCH + beats(0.5), t, 60), on(LATCH + beats(1.5), t, 64)];
    app.finished_test_midi = Some(pass(t, Some(5 * BEAT), events));
    tick(&mut app, 5 * BEAT + BEAT / 2);
    tick(&mut app, 4 * BEAT + BEAT / 5);
    let live = app.midi_live.as_ref().expect("the pass is drawn");
    assert_eq!((live.start, live.end), (4 * BEAT, 4 * BEAT + BEAT / 5), "after the wrap the lap under way is drawn from the loop start");
    tick(&mut app, 4 * BEAT + BEAT * 7 / 10);
    app.stop_play();
    let tr = app.engine.session().track(t).unwrap().clone();
    assert_eq!(tr.playlists.len(), 2, "one take per lap");
    assert_eq!(app.status, "Recorded 2 takes (2 notes) on MIDI 1", "{}", app.status);
    assert!(app.take_plan.is_none() && app.record_clock.is_none());
}

/// #634: loop recording in passes from the loop start draws the lap under way as the pass cut
/// at each wrap does: from the loop start to the playhead, never on past the loop end.
#[test]
fn a_pass_recorded_in_laps_draws_the_lap_under_way_from_the_loop_start() {
    let (mut app, t) = app();
    cycling(&mut app, 4 * BEAT);
    app.take_plan.as_mut().unwrap().pass = Some(2 * BEAT);
    let lap = 2 * BEAT as u64;
    let events = vec![on(LATCH + 1_000, t, 60), off(LATCH + 2_000, t, 60), on(LATCH + lap + 1_000, t, 62), off(LATCH + lap + 2_000, t, 62)];
    app.finished_test_midi = Some(pass(t, Some(4 * BEAT), events));
    tick(&mut app, 5 * BEAT);
    let live = app.midi_live.as_ref().expect("the pass is drawn");
    assert_eq!((live.start, live.end), (4 * BEAT, 5 * BEAT), "first lap");
    tick(&mut app, 4 * BEAT + BEAT / 5);
    let live = app.midi_live.as_ref().expect("the pass is drawn");
    assert_eq!((live.start, live.end), (4 * BEAT, 4 * BEAT + BEAT / 5), "after the wrap the lap under way is drawn from the loop start");
    assert_eq!(live.built.iter().map(|b| b.pass).collect::<Vec<_>>(), vec![1], "only the second lap's notes");
}

#[test]
fn recording_within_one_lap_keeps_the_single_take_status() {
    let (mut app, t) = app();
    cycling(&mut app, 4 * BEAT);
    let events = vec![on(LATCH, t, 60), off(LATCH + BEAT as u64 / 2, t, 60)];
    app.finished_test_midi = Some(pass(t, Some(4 * BEAT), events));
    tick(&mut app, 4 * BEAT + BEAT / 2);
    tick(&mut app, 4 * BEAT + BEAT);
    app.stop_play();
    assert!(app.status.starts_with("Recorded 1 MIDI clip (1 note) on"), "{}", app.status);
}

#[test]
fn record_pressed_while_cycling_from_the_loop_start_loop_records_in_passes() {
    let (mut app, t) = app();
    let _ = t;
    let edit = &mut app.engine.session_mut().edit;
    edit.loop_playback = true;
    edit.loop_range = transit_time::Range::new(4 * BEAT, 6 * BEAT);
    app.engine.transport.playing = true;
    app.engine.transport.position = 4 * BEAT;
    app.begin_pass(Vec::new());
    assert_eq!(app.take_plan.as_ref().and_then(|p| p.pass), Some(2 * BEAT));
    app.take_plan = None;
    app.engine.transport.position = 5 * BEAT;
    app.begin_pass(Vec::new());
    assert_eq!(app.take_plan.as_ref().and_then(|p| p.pass), None, "mid-lap the wrapped path cuts the laps from the latch");
}

#[test]
fn record_with_cycle_on_loops_and_stacks_a_take_per_lap_until_stop() {
    let (mut app, t) = app();
    let edit = &mut app.engine.session_mut().edit;
    edit.loop_playback = true;
    edit.loop_range = transit_time::Range::new(4 * BEAT, 6 * BEAT);
    app.engine.transport.position = 4 * BEAT;
    app.begin_pass(Vec::new());
    app.engine.transport.playing = true;
    let plan = app.take_plan.as_ref().expect("a pass is planned");
    assert_eq!((plan.pass, plan.punch), (Some(2 * BEAT), None), "the cycle is the pass, not a punch that ends at the loop end");
    assert_eq!(app.record_start, 4 * BEAT);
    // The playhead reaches the loop end, wraps twice, and is a beat into the third lap.
    for at in [5 * BEAT, 6 * BEAT - 1, 4 * BEAT + 100, 5 * BEAT, 6 * BEAT - 1, 4 * BEAT + 100, 5 * BEAT] {
        app.engine.transport.position = at;
        app.update_midi_live();
        app.handle_transport(0.016);
        assert!(app.record_engaged(), "still recording at {at}");
        assert!(app.take_plan.is_some());
    }
    // One note in each of the three laps.
    let lap = 2 * BEAT as u64;
    let mut events = Vec::new();
    for n in 0..3u64 {
        events.push(on(LATCH + n * lap + 1_000, t, 60 + n as u8));
        events.push(off(LATCH + n * lap + 2_000, t, 60 + n as u8));
    }
    app.finished_test_midi = Some(pass(t, Some(4 * BEAT), events));
    app.stop_play();
    assert!(!app.record_engaged(), "Stop ends the pass");
    let tr = app.engine.session().track(t).unwrap().clone();
    assert_eq!(tr.playlists.len(), 3, "three laps, three takes");
    for p in &tr.playlists {
        assert_eq!(p.clips.len(), 1);
        assert_eq!((p.clips[0].start, p.clips[0].length), (4 * BEAT, 2 * BEAT), "each take spans one lap");
    }
    assert_eq!(app.status, "Recorded 3 takes (3 notes) on MIDI 1", "{}", app.status);
}

#[test]
fn record_with_cycle_off_is_one_open_ended_pass_until_stop() {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    let edit = &mut app.engine.session_mut().edit;
    edit.loop_playback = false;
    edit.loop_range = transit_time::Range::new(4 * BEAT, 6 * BEAT);
    app.start_recording();
    let plan = app.take_plan.as_ref().expect("a pass is planned");
    assert_eq!((plan.pass, plan.punch), (None, None), "no cycle: a single pass with no end of its own");
    for at in [5 * BEAT, 6 * BEAT, 9 * BEAT] {
        app.engine.transport.position = at;
        app.update_midi_live();
        app.handle_transport(0.016);
        assert!(app.record_engaged(), "still recording at {at}");
    }
    app.stop_play();
    assert!(!app.record_engaged());
}

#[test]
fn controller_only_capture_reaches_the_clip_through_host_stop_and_is_undoable() {
    let (mut app, t) = app();
    let before = app.engine.undo_history().len();
    let events = [(BEAT / 2, 101), (3 * BEAT, 12)].map(|(offset, value)| CapturedEvent {
        frame: LATCH + offset as u64,
        track: t,
        channel: 3,
        message: Message::Control { cc: 64, value },
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    });
    record(&mut app, 2 * BEAT, None, 6 * BEAT, pass(t, Some(2 * BEAT), events.to_vec()));
    let clips = app.engine.session().track(t).unwrap().clips();
    assert_eq!(clips.len(), 1, "Stop must retain a pedal-only pass");
    let clip = clips[0].clone();
    assert_eq!((clip.start, clip.length), (2 * BEAT, 4 * BEAT));
    let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
    assert!(sequence.notes.is_empty());
    assert_eq!(
        sequence.ctrls,
        vec![
            transit_midi::CtrlEvent { tick: TICKS / 2, channel: 3, kind: transit_midi::CtrlKind::Cc(64), value: 101 },
            transit_midi::CtrlEvent { tick: TICKS * 3, channel: 3, kind: transit_midi::CtrlKind::Cc(64), value: 12 },
        ]
    );
    assert_eq!(app.engine.undo_history().len(), before + 1);
    assert!(app.take_plan.is_none() && crate::host::testing::nothing_records(&app));
    app.run("edit.undo", json!({})).unwrap();
    assert!(app.engine.session().track(t).unwrap().clips().is_empty());
    app.run("edit.redo", json!({})).unwrap();
    assert_eq!(app.engine.session().find_clip(clip.id).unwrap().1.content, clip.content);
}

#[test]
fn the_journal_header_keeps_the_loop_the_take_started_with_when_the_region_is_edited_mid_take() {
    let (mut app, t) = app();
    cycling(&mut app, 4 * BEAT);
    let dir = folder("takecycle");
    let path = midi_journal::journal_path(&dir, "Song");
    app.midi_journal = Some(midi_journal::Writer::new(path.clone()));
    // The region is edited and Cycle turned off while the take records, then the next frame drains.
    let edit = &mut app.engine.session_mut().edit;
    edit.loop_range = transit_time::Range::new(0, BEAT);
    edit.loop_playback = false;
    let events = vec![on(LATCH, t, 60), off(LATCH + BEAT as u64 / 2, t, 60)];
    app.finished_test_midi = Some(pass(t, Some(4 * BEAT), events));
    app.update_midi_live();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    let header = midi_journal::read(&path).unwrap().header;
    assert_eq!(header.loop_range, Some(transit_time::Range::new(4 * BEAT, 6 * BEAT)));
}

/// #522: crash recovery of a cycle recording that ran past the lap limit (a pass the host could not
/// stop in time) loses nothing: its laps are cut as at Stop, the laps past the limit are one final
/// take, and the recovery status line ends saying so.
#[test]
fn recovery_of_a_looped_pass_past_the_lap_limit_keeps_every_lap() {
    let root = folder("recover-over-limit");
    let (mut app, t) = app();
    app.autosave_dir = Some(root.join("Autosave"));
    let dir = takes_of(&app, &root);
    std::fs::create_dir_all(&dir).unwrap();
    let journal = midi_journal::journal_path(&dir, "Song");
    // Laps of four samples: a note in the first lap and one in the lap after the limit's final lap.
    let last = LATCH + u64::try_from(transit_engine::take_laps::MAX_LAPS + 1).unwrap() * 4;
    let events = vec![on(LATCH + 1, t, 60), off(LATCH + 2, t, 60), on(last + 1, t, 64), off(last + 2, t, 64)];
    app.midi_journal = Some(midi_journal::Writer::new(journal.clone()));
    app.record_start = 0;
    app.take_plan = Some(transit_engine::io::Recording {
        pass: Some(4),
        rate: 48_000,
        midi_journal: Some(journal.clone()),
        ..transit_engine::io::Recording::new(0)
    });
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(i64::try_from(last - LATCH).unwrap() + 3, None, None);
    app.finished_test_midi = Some(pass(t, Some(0), events));
    app.update_midi_live();
    app.midi_journal.as_mut().unwrap().flush().unwrap();
    assert!(app.write_autosave());
    drop(app);
    let (next, _) = recovered(&root);
    let status = next.status.clone();
    assert!(status.starts_with("Recovered "), "{status}");
    // The four-sample laps hold no tick a recorded event could sound at their edge: the recovery
    // status says so (#808) after the lap-limit note.
    let over = transit_engine::take_laps::over_limit_note(2);
    let (_, after) = status.split_once(over.as_str()).unwrap_or_else(|| panic!("{status}"));
    assert!(transit_engine::midi_take::is_unplayable_note(after.trim_start_matches(". ")), "{status}");
    assert!(status.ends_with("hear them."), "{status}");
    let tr = next.engine.session().track(t).unwrap();
    let mut takes: Vec<(i64, i64, Vec<u8>)> = tr
        .playlists
        .iter()
        .flat_map(|p| p.clips.iter())
        .filter_map(|c| match &c.content {
            ClipContent::Midi { sequence } => Some((c.start, c.length, sequence.notes.iter().map(|n| n.pitch).collect())),
            _ => None,
        })
        .collect();
    takes.sort();
    assert_eq!(takes, vec![(0, 4, vec![60]), (0, 7, vec![64])], "the first lap, and the last laps as one final take to the pass end");
}
