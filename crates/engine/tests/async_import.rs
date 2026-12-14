//! Asynchronous import (L30): `file.prepare_import` on a worker, `file.commit_import` as one undo
//! step. Files live in a temp folder each test makes.

use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use transit_engine::Engine;
use transit_rt::testing::stall;

/// A 16-bit PCM WAV.
fn wav(channels: u16, rate: u32, frames: u32) -> Vec<u8> {
    let data = frames * u32::from(channels) * 2;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for i in 0..frames * u32::from(channels) {
        let v = ((i % 64) as i16 - 32) * 300;
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

struct Dir(transit_test_support::TestDir);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = transit_test_support::TestDir::new(&format!("async-import-{tag}"));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> String {
        let p = self.0.join(name);
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }
}

fn engine_with_track() -> (Engine, u64) {
    let mut e = Engine::default();
    let t = e.execute("track.new", &json!({"kind": "audio", "format": "stereo", "name": "Audio 1"})).unwrap();
    (e, t["tracks"][0].as_u64().unwrap())
}

fn prepare(e: &mut Engine, path: &str) -> u64 {
    e.execute("file.prepare_import", &json!({"path": path})).unwrap()["id"].as_u64().unwrap()
}

/// Poll until the job is done or failed; returns the last progress report and every percentage seen.
/// Only the worker's completion ends the wait: the shared stall bound (`transit_rt::testing::stall`,
/// minutes) is a deadlock guard, never a deadline a slow disk or a starved worker can run out.
fn wait(e: &mut Engine, id: u64) -> (Value, Vec<u64>) {
    let mut seen = Vec::new();
    let mut last = Value::Null;
    stall::until(&format!("import {id} finishes on its worker"), || {
        let v = e.execute("file.import_progress", &json!({"id": id})).unwrap();
        seen.push(v["progress"].as_u64().unwrap());
        assert_ne!(v["state"], "expired", "import {id} expired while the caller was polling it: {v}");
        let finished = matches!(v["state"].as_str(), Some("done" | "failed"));
        last = v;
        finished
    });
    (last, seen)
}

/// Poll every job at once (`Imports::all`) until none is queued or running; returns their states.
fn wait_all(e: &Engine) -> Vec<String> {
    let mut states = Vec::new();
    stall::until("every import finishes on its worker", || {
        states = e.imports.all().iter().map(|v| v["state"].as_str().unwrap().to_string()).collect();
        !states.iter().any(|s| s == "queued" || s == "running")
    });
    states
}

/// Drive the staging clock by hand: it reads a fixed origin plus the returned milliseconds, so
/// idle time, the grace and the away reset depend only on what the test stores, never on the
/// scheduler.
fn fake_clock(e: &mut Engine) -> Arc<AtomicU64> {
    let origin = Instant::now();
    let elapsed = Arc::new(AtomicU64::new(0));
    let clock_elapsed = Arc::clone(&elapsed);
    e.imports.set_clock_for_testing(Arc::new(move || origin + Duration::from_millis(clock_elapsed.load(Ordering::Relaxed))));
    elapsed
}

fn clips(e: &Engine, track: u64) -> Vec<(i64, i64, String)> {
    let s = e.session();
    s.track(transit_engine::model::TrackId(track)).unwrap().clips().iter().map(|c| (c.start, c.end() - c.start, c.name.clone())).collect()
}

#[test]
fn prepare_reaches_100_then_commit_places_the_clip_with_its_length_in_one_undo_step() {
    let d = Dir::new("ok");
    let (mut e, track) = engine_with_track();
    let path = d.file("tone.wav", &wav(2, 48_000, 24_000));
    let rev = e.revision;
    let undo = e.undo_history().len();
    let id = prepare(&mut e, &path);
    let (v, seen) = wait(&mut e, id);
    assert_eq!(v["state"], "done", "{v}");
    assert_eq!(v["progress"], 100);
    assert_eq!((v["frames"].as_u64(), v["channels"].as_u64()), (Some(24_000), Some(2)));
    assert!((v["duration"].as_f64().unwrap() - 0.5).abs() < 1e-9);
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "progress never goes back: {seen:?}");
    assert_eq!((e.revision, e.undo_history().len(), e.session().sources.len()), (rev, undo, 0), "preparing changes nothing");
    let r = e.execute("file.commit_import", &json!({"id": id, "track": track, "at": 96_000})).unwrap();
    assert_eq!(r["frames"], 24_000);
    assert_eq!(clips(&e, track), vec![(96_000, 24_000, "tone".to_string())]);
    assert_eq!(e.undo_history().len(), undo + 1);
    assert_eq!(e.undo_label(), Some("Import tone"));
    assert_eq!(e.journal.iter().filter(|j| j.0 == "file.commit_import").count(), 0, "a prepare id cannot be replayed");
    let j = e.journal.last().expect("a journal entry");
    assert_eq!(j.0, "file.import_audio");
    assert_eq!((j.1["path"].as_str(), j.1["track"].as_u64(), j.1["at"].as_i64()), (Some(path.as_str()), Some(track), Some(96_000)));
    assert!(e.session().pool.get(e.session().sources[0].id).is_some(), "the media is in the pool");
    assert!(e.execute("file.commit_import", &json!({"id": id, "track": track})).is_err(), "a commit takes the item");
    e.undo();
    assert!(clips(&e, track).is_empty() && e.session().sources.is_empty(), "one undo takes the import back");
}

#[test]
fn cancel_leaves_no_media_and_no_document_change() {
    let d = Dir::new("cancel");
    let (mut e, track) = engine_with_track();
    let path = d.file("long.wav", &wav(2, 44_100, 44_100 * 20));
    let rev = e.revision;
    let undo = e.undo_history().len();
    let id = prepare(&mut e, &path);
    assert_eq!(e.execute("file.import_cancel", &json!({"id": id})).unwrap()["canceled"], true);
    assert_eq!(e.execute("file.import_cancel", &json!({"id": id})).unwrap()["canceled"], false);
    assert!(e.execute("file.import_progress", &json!({"id": id})).is_err(), "the job is gone");
    assert!(e.execute("file.commit_import", &json!({"id": id, "track": track})).is_err());
    // The worker stops at its next step and drops what it made; wait until it has actually gone.
    stall::until("the canceled worker stops", || e.imports.workers_running_for_testing() == 0);
    assert!(e.imports.is_empty());
    assert_eq!((e.revision, e.undo_history().len(), e.session().sources.len()), (rev, undo, 0));
    assert!(clips(&e, track).is_empty());
}

#[test]
fn commit_after_session_new_is_refused() {
    let d = Dir::new("new");
    let (mut e, _) = engine_with_track();
    let path = d.file("tone.wav", &wav(1, 48_000, 4_800));
    let id = prepare(&mut e, &path);
    wait(&mut e, id);
    e.execute("session.new", &json!({})).unwrap();
    assert!(e.imports.is_empty(), "a new session drops the staging map");
    let t = e.execute("track.new", &json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
    let err = e.execute("file.commit_import", &json!({"id": id, "track": t})).unwrap_err().to_string();
    assert!(err.contains("no import"), "{err}");
    assert!(e.session().sources.is_empty() && clips(&e, t).is_empty());
}

#[test]
fn a_corrupt_file_reports_an_error_not_a_panic() {
    let d = Dir::new("corrupt");
    let (mut e, track) = engine_with_track();
    let mut bytes = wav(2, 48_000, 4_800);
    bytes.truncate(30);
    let path = d.file("broken.wav", &bytes);
    let junk = d.file("junk.flac", b"fLaC but not really");
    for p in [path, junk] {
        let id = prepare(&mut e, &p);
        let (v, _) = wait(&mut e, id);
        assert_eq!(v["state"], "failed", "{v}");
        assert!(!v["error"].as_str().unwrap_or("").is_empty(), "{v}");
        assert!(e.execute("file.commit_import", &json!({"id": id, "track": track})).is_err());
        assert!(e.execute("file.import_cancel", &json!({"id": id})).unwrap()["canceled"].as_bool().unwrap());
    }
    let missing = d.0.join("nope.wav").to_string_lossy().into_owned();
    let id = prepare(&mut e, &missing);
    assert_eq!(wait(&mut e, id).0["state"], "failed");
    assert!(e.session().sources.is_empty());
}

#[test]
fn resampling_44_1_to_48_gives_the_expected_frame_count() {
    let d = Dir::new("rate");
    let (mut e, track) = engine_with_track();
    assert_eq!(e.session().sample_rate.hz(), 48_000);
    let path = d.file("kick.wav", &wav(1, 44_100, 22_050));
    let id = prepare(&mut e, &path);
    let (v, _) = wait(&mut e, id);
    assert_eq!(v["frames"], 24_000, "{v}");
    e.execute("file.commit_import", &json!({"id": id, "track": track, "at": 0})).unwrap();
    assert_eq!(clips(&e, track), vec![(0, 24_000, "kick".to_string())]);
    let src = &e.session().sources[0];
    assert_eq!((src.frames, src.sample_rate), (24_000, 48_000));
    // The synchronous path gives the same result.
    let r = e.execute("file.import_audio", &json!({"path": path, "track": track, "at": 48_000})).unwrap();
    assert_eq!(r["imported"][0]["frames"], 24_000);
}

#[test]
fn more_files_than_workers_all_finish_and_a_missing_track_keeps_the_item() {
    let d = Dir::new("queue");
    let (mut e, track) = engine_with_track();
    let ids: Vec<u64> = (0..7).map(|i| d.file(&format!("f{i}.wav"), &wav(1, 48_000, 1_000 * (i + 1)))).map(|p| prepare(&mut e, &p)).collect();
    let mut at = 0;
    for (i, id) in ids.iter().enumerate() {
        let (v, _) = wait(&mut e, *id);
        assert_eq!(v["frames"], 1_000 * (i as u64 + 1));
        let r = e.execute("file.commit_import", &json!({"id": id, "track": track, "at": at})).unwrap();
        at += r["frames"].as_i64().unwrap();
    }
    assert_eq!(clips(&e, track).len(), 7);
    let id = prepare(&mut e, &d.file("late.wav", &wav(1, 48_000, 480)));
    wait(&mut e, id);
    e.execute("track.delete", &json!({"tracks": [track]})).unwrap();
    assert!(e.execute("file.commit_import", &json!({"id": id, "track": track})).is_err());
    assert_eq!(e.execute("file.import_progress", &json!({"id": id})).unwrap()["state"], "done", "a refused commit keeps the item");
    let r = e.execute("file.commit_import", &json!({"id": id, "name": "Late Kick"})).unwrap();
    let t = e.session().track(transit_engine::model::TrackId(r["track"].as_u64().unwrap())).unwrap();
    assert_eq!(t.name, "Late Kick", "no track: a new one, named as asked");
}

#[test]
fn the_journaled_commit_replays_to_the_same_clip() {
    let d = Dir::new("replay");
    let (mut e, track) = engine_with_track();
    let path = d.file("tone.wav", &wav(2, 48_000, 24_000));
    let id = prepare(&mut e, &path);
    wait(&mut e, id);
    e.execute("file.commit_import", &json!({"id": id, "track": track, "at": 1_000})).unwrap();
    let (cmd, params) = e.journal.last().cloned().unwrap();
    let (mut f, track2) = engine_with_track();
    assert_eq!(track, track2);
    f.execute(&cmd, &params).unwrap();
    assert_eq!(clips(&f, track), clips(&e, track));
}

#[test]
fn finished_items_a_polling_caller_left_uncommitted_expire_past_the_count_limit() {
    let d = Dir::new("expire");
    let (mut e, _) = engine_with_track();
    let path = d.file("tone.wav", &wav(1, 48_000, 480));
    e.imports.set_limits(Duration::from_secs(600), 3, Duration::ZERO);
    // A clock that stands still: every poll is within `AWAY` of the one before, so the caller is
    // always "polling" and the count limit always applies, however long the test thread is
    // descheduled between two polls. On the wall clock a gap of more than 5 s at the last
    // completion read as "away" and left all five done.
    let _frozen = fake_clock(&mut e);
    let ids: Vec<u64> = (0..5).map(|_| prepare(&mut e, &path)).collect();
    let states = wait_all(&e);
    assert_eq!(states.iter().filter(|s| *s == "done").count(), 3, "{states:?}");
    assert_eq!(states.iter().filter(|s| *s == "expired").count(), 2, "{states:?}");
    assert_eq!(ids.len(), states.len(), "expired items keep their ids");
}

#[test]
fn a_caller_that_was_away_finds_all_its_items_when_it_comes_back() {
    let d = Dir::new("away");
    let (mut e, track) = engine_with_track();
    let path = d.file("tone.wav", &wav(1, 48_000, 480));
    e.imports.set_limits(Duration::from_secs(600), 3, Duration::from_millis(50));
    let elapsed = fake_clock(&mut e);
    let ids: Vec<u64> = (0..5).map(|_| prepare(&mut e, &path)).collect();
    // A modal dialog on the UI thread: nobody polls while the workers finish. The clock runs
    // past the grace before the first poll; after that it stands still, so the polls below
    // cannot be spread over the grace by a slow scheduler.
    elapsed.store(500, Ordering::Relaxed);
    for (i, id) in ids.iter().enumerate() {
        wait(&mut e, *id);
        let r = e.execute("file.commit_import", &json!({"id": id, "track": track, "at": i as i64 * 480}));
        assert!(r.is_ok(), "item {i}: {r:?}");
    }
    assert_eq!(clips(&e, track).len(), 5);
}

#[test]
fn an_item_left_uncommitted_while_the_caller_polls_others_goes_to_expired() {
    let d = Dir::new("expired-state");
    let (mut e, _) = engine_with_track();
    let path = d.file("tone.wav", &wav(1, 48_000, 480));
    e.imports.set_limits(Duration::from_millis(100), 32, Duration::from_secs(30));
    let elapsed = fake_clock(&mut e);
    let (a, b) = (prepare(&mut e, &path), prepare(&mut e, &path));
    for id in [a, b] {
        stall::until(&format!("import {id} finishes on its worker"), || {
            let v = e.imports.progress(id).expect("the id is kept");
            match v["state"].as_str() {
                Some("done") => true,
                Some("queued" | "running") => false,
                _ => panic!("import {id} did not finish successfully: {v}"),
            }
        });
    }
    // Only polls that happened count toward idle time. Reading at the same injected
    // instant keeps scheduler delays out of both the TTL and the AWAY reset.
    elapsed.store(99, Ordering::Relaxed);
    assert_eq!(e.imports.progress(b).unwrap()["state"], "done");
    assert!(e.imports.ready(a).is_ok(), "the unpolled item stays before the TTL");
    elapsed.store(100, Ordering::Relaxed);
    assert_eq!(e.imports.progress(b).unwrap()["state"], "done");
    let v = e.imports.progress(a).expect("the id is kept");
    assert_eq!(v["state"], "expired", "{v}");
    assert!(v["error"].as_str().unwrap_or("").contains("expired"), "{v}");
    assert!(e.execute("file.commit_import", &json!({"id": a})).unwrap_err().to_string().contains("expired"));
    assert_eq!(e.imports.progress(b).unwrap()["state"], "done", "the polled item stays");
    assert!(e.execute("file.import_cancel", &json!({"id": a})).unwrap()["canceled"].as_bool().unwrap());
}

#[test]
fn name_with_several_paths_is_refused() {
    let d = Dir::new("name-many");
    let (mut e, _) = engine_with_track();
    let (a, b) = (d.file("a.wav", &wav(1, 48_000, 480)), d.file("b.wav", &wav(1, 48_000, 480)));
    let err = e.execute("file.import_audio", &json!({"paths": [a, b], "name": "Same"})).unwrap_err().to_string();
    assert!(err.contains("name") && err.contains("one"), "{err}");
    assert!(e.session().sources.is_empty());
    assert!(e.execute("file.import_audio", &json!({"paths": [a], "name": "Solo"})).is_ok());
}

#[test]
fn a_commit_after_a_session_rate_change_asks_for_a_re_import() {
    let d = Dir::new("rate-change");
    let (mut e, track) = engine_with_track();
    let path = d.file("kick.wav", &wav(1, 44_100, 22_050));
    let id = prepare(&mut e, &path);
    wait(&mut e, id);
    e.session_mut().sample_rate = transit_time::SampleRate::new(44_100).unwrap();
    let err = e.execute("file.commit_import", &json!({"id": id, "track": track})).unwrap_err().to_string();
    assert!(err.contains("prepared at 48000 Hz; the session is now 44100 Hz: re-import"), "{err}");
    assert!(e.session().sources.is_empty() && clips(&e, track).is_empty());
    assert_eq!(e.execute("file.import_progress", &json!({"id": id})).unwrap()["state"], "done", "the item stays");
}

#[test]
fn items_the_caller_keeps_polling_are_never_dropped_for_the_count_limit() {
    let d = Dir::new("keep");
    let (mut e, track) = engine_with_track();
    let path = d.file("tone.wav", &wav(1, 48_000, 480));
    e.imports.set_limits(Duration::from_secs(600), 3, Duration::from_secs(30));
    let ids: Vec<u64> = (0..6).map(|_| prepare(&mut e, &path)).collect();
    let states = wait_all(&e);
    assert!(states.iter().all(|s| s == "done"), "{states:?}");
    for (i, id) in ids.iter().enumerate() {
        assert!(e.execute("file.commit_import", &json!({"id": id, "track": track, "at": i as i64 * 480})).is_ok(), "item {i} committed");
    }
    assert_eq!(clips(&e, track).len(), 6);
}

#[test]
fn a_commit_without_a_track_replays_on_a_fresh_engine_with_the_same_track_clip_and_names() {
    let d = Dir::new("replay-new-track");
    let mut e = Engine::default();
    let path = d.file("tone.wav", &wav(2, 48_000, 24_000));
    let id = prepare(&mut e, &path);
    wait(&mut e, id);
    let r = e.execute("file.commit_import", &json!({"id": id, "at": 480, "name": "Lead Vox"})).unwrap();
    let (cmd, params) = e.journal.last().cloned().unwrap();
    assert_eq!(cmd, "file.import_audio");
    assert!(params.get("track").is_none(), "{params}");
    let mut f = Engine::default();
    f.execute(&cmd, &params).unwrap();
    let names = |x: &Engine| x.session().tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&f), names(&e));
    assert_eq!(names(&f), vec!["Lead Vox".to_string()]);
    let tid = r["track"].as_u64().unwrap();
    let ftid = f.session().tracks[0].id.0;
    assert_eq!(clips(&f, ftid), clips(&e, tid));
    assert_eq!(clips(&f, ftid), vec![(480, 24_000, "Lead Vox".to_string())]);
}

#[test]
fn a_caller_away_longer_than_the_limit_loses_nothing_when_it_returns() {
    let d = Dir::new("away-reset");
    let (mut e, _) = engine_with_track();
    let path = d.file("tone.wav", &wav(1, 48_000, 480));
    e.imports.set_limits(Duration::from_millis(100), 32, Duration::from_secs(30));
    let elapsed = fake_clock(&mut e);
    let (a, b) = (prepare(&mut e, &path), prepare(&mut e, &path));
    wait(&mut e, a);
    wait(&mut e, b);
    e.imports.all();
    // Away for longer than the engine's `AWAY` (5 s), then back, polling only the first item.
    elapsed.store(5_300, Ordering::Relaxed);
    e.imports.progress(a);
    e.imports.progress(a);
    assert_eq!(e.imports.progress(b).unwrap()["state"], "done", "the idle clocks restarted on return");
    // The restart is stamped at the return (5.3 s), so the TTL counts from there.
    elapsed.store(5_399, Ordering::Relaxed);
    assert_eq!(e.imports.progress(a).unwrap()["state"], "done");
    assert_eq!(e.imports.ready(b).map_err(|e| e.to_string()), Ok(()), "99 ms after the return is inside the TTL");
    elapsed.store(5_400, Ordering::Relaxed);
    assert_eq!(e.imports.progress(a).unwrap()["state"], "done");
    assert_eq!(e.imports.progress(b).unwrap()["state"], "expired", "100 ms after the return is the TTL");
}

/// A commit that would land on a locked clip is refused and leaves the job staged, so it can be
/// committed somewhere else (#819).
#[test]
fn a_commit_refused_by_a_locked_clip_keeps_the_import_for_another_place() {
    let d = Dir::new("locked");
    let (mut e, track) = engine_with_track();
    let t = transit_model::TrackId(track);
    let s = e.session_mut();
    let lock = s.new_clip_id();
    let mut clip = transit_model::Clip::audio(lock, "Locked", transit_model::SourceId(99), 0, 1_000, 1_000);
    clip.time_locked = true;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(clip);
    let path = d.file("tone.wav", &wav(2, 48_000, 24_000));
    let id = prepare(&mut e, &path);
    let (v, _) = wait(&mut e, id);
    assert_eq!(v["state"], "done", "{v}");
    let err = e.execute("file.commit_import", &json!({"id": id, "track": track, "at": 0})).unwrap_err();
    assert_eq!(err.to_string(), "Audio 1 has a locked clip where this would land");
    assert_eq!(e.session().sources.len(), 0, "nothing was added");
    let r = e.execute("file.commit_import", &json!({"id": id, "track": track, "at": 96_000})).unwrap();
    assert_eq!(r["track"], track, "the same job lands elsewhere");
}

/// A commit refused by the checks that run after the command (a frozen track) leaves the job staged
/// and adds no undo step and no journal line (#819): the placement had already happened by then.
#[test]
#[ignore = "#819: a refusal after the commit's placement loses the staged job"]
fn a_commit_refused_after_placing_keeps_the_import_and_adds_no_step() {
    let d = Dir::new("frozen");
    let (mut e, track) = engine_with_track();
    let other = e.execute("track.new", &json!({"kind": "audio", "format": "stereo", "name": "Audio 2"})).unwrap()["tracks"][0].as_u64().unwrap();
    let frozen = transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 };
    e.session_mut().track_mut(transit_model::TrackId(track)).unwrap().freeze = Some(frozen);
    let path = d.file("tone.wav", &wav(2, 48_000, 24_000));
    let id = prepare(&mut e, &path);
    let (v, _) = wait(&mut e, id);
    assert_eq!(v["state"], "done", "{v}");
    let (undo, journal) = (e.undo_label().map(str::to_string), e.journal.len());
    let err = e.execute("file.commit_import", &json!({"id": id, "track": track, "at": 0})).unwrap_err();
    assert_eq!(err, transit_engine::EngineError::TrackFrozen);
    assert_eq!(e.undo_label().map(str::to_string), undo, "no undo step for a refused commit");
    assert_eq!(e.journal.len(), journal, "no journal line for a refused commit");
    let r = e.execute("file.commit_import", &json!({"id": id, "track": other, "at": 0})).unwrap();
    assert_eq!(r["track"], other, "the same job lands on another track");
}
