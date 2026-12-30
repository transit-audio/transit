//! Recording placement tests (moved unchanged from `recording.rs`).

use super::*;
use serde_json::json;

#[test]
fn a_failed_playlist_duplicate_keeps_the_file_and_old_clips_issue_10() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let source = add_source(e.session_mut(), "Original", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 480]] }, None, FileFormat::Wav);
    let clip = e.session_mut().new_clip_id();
    assert!(crate::edit::place_clip(e.session_mut(), t, Clip::audio(clip, "Original", source, 0, 0, 480)));
    let tr = e.session_mut().track_mut(t).unwrap();
    tr.freeze = Some(transit_model::Frozen { source, start: 0, length: 480, hash: tr.freeze_hash(), revision: 1, latency: 0 });
    let before = e.session_arc();
    let path = transit_test_support::TestDir::file("failed-playlist", "wav");
    write_take(&path, 480);
    assert!(add_recording_take(&mut e, &Recording::new(0), vec![(t, path.to_path_buf())], true).is_empty());
    assert_eq!(e.session().tracks, before.tracks);
    assert_eq!(e.session().unplaced_takes.len(), 1);
    assert_eq!(e.session().sources.len(), before.sources.len() + 1);
    assert!(path.is_file());
    assert!(e.messages.last().is_some_and(|m| m.contains("not placed") && m.contains(path.to_string_lossy().as_ref())));
    assert_eq!(e.undo_label(), Some("Record"));
    assert!(e.undo());
    assert_eq!(e.session(), before.as_ref());
    std::fs::remove_file(path).unwrap();
}

/// A take that would land on a locked clip is not placed (#819): the clip stays whole, the take
/// is kept as an unplaced take, and the reason names the lock.
#[test]
fn a_take_over_a_locked_clip_is_kept_unplaced_and_the_reason_names_the_lock() {
    for edit_lock in [false, true] {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let source = add_source(e.session_mut(), "Old", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 480]] }, None, FileFormat::Wav);
        let clip = e.session_mut().new_clip_id();
        let mut l = Clip::audio(clip, "Locked", source, 0, 0, 480);
        (l.edit_locked, l.time_locked) = (edit_lock, !edit_lock);
        e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(l.clone());
        let path = transit_test_support::TestDir::file(&format!("locked-take-{edit_lock}"), "wav");
        write_take(&path, 480);
        assert!(add_recording_take(&mut e, &Recording::new(0), vec![(t, path.to_path_buf())], true).is_empty());
        assert_eq!(e.session().track(t).unwrap().clips(), &[l][..], "the locked clip is as it was");
        assert_eq!(e.session().unplaced_takes.len(), 1, "the take is kept");
        assert!(e.messages.last().is_some_and(|m| m.contains("Gtr has a locked clip where this pass recorded")), "{:?}", e.messages.last());
        std::fs::remove_file(path).unwrap();
    }
}

/// B3 (#819): a cycle pass that latched inside the loop places its later laps over the whole loop.
/// A locked clip in the loop before the latch is under every lap after the first: making those laps
/// play is a comp edit over it, which settle refuses, so the whole pass is rolled back and the take
/// is kept unplaced; the playlists, the clip and the playing playlist stay as they were.
#[test]
fn a_cycle_pass_latched_inside_the_loop_checks_every_laps_range() {
    for edit_lock in [false, true] {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
        let source = add_source(e.session_mut(), "Old", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 1_000]] }, None, FileFormat::Wav);
        let clip = e.session_mut().new_clip_id();
        let mut l = Clip::audio(clip, "Locked", source, 0, 0, 1_000);
        (l.edit_locked, l.time_locked) = (edit_lock, !edit_lock);
        e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(l);
        let before = e.session().track(t).unwrap().clone();
        let path = transit_test_support::TestDir::file(&format!("locked-cycle-{edit_lock}"), "wav");
        // Loop [0, 4800), latched at 2400: lap 0 is [2400, 4800), lap 1 the whole loop.
        write_take(&path, 7_200);
        let plan = Recording { cycle: Some(Range::new(0, 4_800)), ..Recording::new(2_400) };
        let journal = e.journal.len();
        assert!(add_recording_take(&mut e, &plan, vec![(t, path.to_path_buf())], true).is_empty());
        assert_eq!(e.session().track(t).unwrap(), &before, "the track is as it was");
        assert_eq!(e.journal.len(), journal, "no playlist copy was journaled");
        assert_eq!(e.session().unplaced_takes.len(), 1, "the take is kept");
        assert!(e.messages.last().is_some_and(|m| m.contains("Gtr has a locked clip where this pass recorded")), "{:?}", e.messages.last());
        std::fs::remove_file(path).unwrap();
    }
}

/// Removes the directory on drop, so a failed assertion leaks nothing.
struct TempDir(transit_test_support::TestDir);

use super::super::disk::FAKE_LEN;

/// Holds the faked file length; clears it on drop, even when the test panics.
pub(super) struct FakeLenGuard;
impl Drop for FakeLenGuard {
    fn drop(&mut self) {
        FAKE_LEN.with(|l| l.set(None));
    }
}

/// A header for `frames` mono float frames at `rate`, the file's length faked to hold them.
fn header_only(dir: &TempDir, name: &str, frames: u64, rate: u32) -> (PathBuf, FakeLenGuard) {
    let path = dir.0.join(name);
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(&path, transit_audio_io::wav_float_header(1, rate, frames).unwrap()).unwrap();
    FAKE_LEN.with(|l| l.set(Some(std::fs::metadata(&path).unwrap().len() + frames * 4)));
    (path, FakeLenGuard)
}

#[test]
fn a_take_over_the_decode_limit_is_one_disk_backed_clip_that_undo_and_redo_keep_issue_187() {
    let dir = TempDir(transit_test_support::TestDir::new("disk-take-undo"));
    let frames = transit_audio_io::MAX_DECODE_SAMPLES + 1_000;
    let (path, _fake_len) = header_only(&dir, "Long_01.wav", frames, 48_000);
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ids = add_recording_take(&mut e, &Recording::new(0), vec![(t, path.clone())], false);
    assert_eq!(ids.len(), 1, "one clip: {:?}", e.messages);
    assert!(e.session().unplaced_takes.is_empty());
    let src = e.session().sources.last().unwrap().clone();
    assert!(src.disk && !src.unsaved, "{src:?}");
    assert_eq!((src.frames, src.path.as_str()), (frames, path.to_string_lossy().as_ref()));
    let audio = e.session().pool.get(src.id).unwrap();
    assert!(audio.is_disk() && audio.buffer.channels.iter().all(Vec::is_empty), "nothing decoded");
    let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
    assert_eq!((clip.start, clip.length, clip.source()), (0, frames as i64, Some(src.id)));
    assert_eq!(e.undo_history().last().map(String::as_str), Some("Record"));
    assert!(e.undo());
    assert!(e.session().find_clip(ids[0]).is_none());
    assert!(e.redo());
    assert!(e.session().find_clip(ids[0]).is_some());
}

#[test]
fn a_long_take_that_cannot_stream_is_refused_and_survives_undo_and_redo_issue_192() {
    let dir = TempDir(transit_test_support::TestDir::new("refused-undo"));
    // At 44.1 kHz in a 48 kHz session: not streamed in slice 1 of ADR 0035, too long to decode.
    let (path, _fake_len) = header_only(&dir, "Long_01.wav", transit_audio_io::MAX_DECODE_SAMPLES + 1_000, 44_100);
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.execute("mix.volume", &json!({"tracks": [t.0], "db": -6.0})).unwrap();
    assert!(add_recording_take(&mut e, &Recording::new(0), vec![(t, path.clone())], false).is_empty());
    let listed = e.session().unplaced_takes.clone();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0].to_string().contains("Long_01.wav") && listed[0].to_string().contains("6.76 h of mono at 44.1 kHz"), "{listed:?}");
    let said = e.messages.last().unwrap();
    assert!(said.contains("the limit is 6.76 h") && said.contains("cannot be played from disk") && said.contains("The file is kept at"), "{said}");
    assert_eq!(said.matches(path.to_string_lossy().as_ref()).count(), 2, "{said}");
    assert!(e.undo());
    assert_eq!(e.session().unplaced_takes, listed, "undo of an earlier edit keeps the reference");
    assert!(e.redo());
    assert_eq!(e.session().unplaced_takes, listed, "redo keeps it");
}

#[test]
fn a_take_over_the_setting_streams_and_a_shorter_one_is_decoded_issue_187() {
    let dir = TempDir(transit_test_support::TestDir::new("disk-setting"));
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    // One second at 48 kHz against a setting of half a second.
    e.session_mut().edit.values.insert(transit_model::disk::STREAM_MINUTES_KEY.into(), 0.5 / 60.0);
    if std::env::var(transit_model::disk::STREAM_MINUTES_ENV).is_ok() {
        return;
    }
    let long = dir.0.join("Long_01.wav");
    write_take(&long, 48_000);
    let short = dir.0.join("Short_01.wav");
    write_take(&short, 4_800);
    add_recording_take(&mut e, &Recording::new(0), vec![(t, long), (t, short)], false);
    let disk: Vec<bool> = e.session().sources.iter().map(|s| s.disk).collect();
    assert_eq!(disk, [true, false]);
}

#[test]
fn the_decoders_own_refusal_reads_once_and_names_no_path_twice_issue_192() {
    let mut e = Engine::default();
    let entry =
        refuse_take(&mut e, Path::new("/rec/A.wav"), &Held::Unsized("audio too large: 5 samples exceeds the 4-sample decode limit".into()), None);
    assert_eq!(entry.to_string(), "/rec/A.wav (audio too large: 5 samples exceeds the 4-sample decode limit)");
    assert_eq!(e.messages.last().unwrap().matches("/rec/A.wav").count(), 2, "once as the take, once as where it is kept");
}

fn armed(e: &mut Engine, name: &str, format: &str, input: &str) -> TrackId {
    let id = e.execute("track.new", &json!({"name": name, "format": format})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("track.input", &json!({"tracks": [id], "input": input})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
    TrackId(id)
}

fn write_take(path: &Path, frames: usize) {
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn an_input_path_by_name_records_its_channel_and_old_labels_keep_their_meaning() {
    use transit_model::{ChannelFormat, IoDirection, IoMap, IoPath};
    let dir = transit_test_support::TestDir::new("takes-path");
    let mut e = Engine::default();
    let mut io = IoMap::for_device("ASIO", "x", 8, 2);
    io.add_path(IoPath { live: false, name: "Guitar".into(), direction: IoDirection::Input, channels: vec![4], format: ChannelFormat::Mono })
        .unwrap();
    io.add_path(IoPath { live: false, name: "Drum pair".into(), direction: IoDirection::Input, channels: vec![6, 7], format: ChannelFormat::Stereo })
        .unwrap();
    e.set_io_map(io);
    let gtr = armed(&mut e, "Gtr", "mono", "Guitar");
    let drums = armed(&mut e, "Drums", "stereo", "Drum pair");
    let old = armed(&mut e, "Old", "stereo", "In 3-4");
    let wide = armed(&mut e, "Wide", "stereo", "Guitar");
    let quad = armed(&mut e, "Quad", "mono", "Guitar");
    e.session_mut().track_mut(quad).unwrap().format = ChannelFormat::Quad;
    let plan = plan_takes(&e, &dir, 8);
    let channels = |t: TrackId| plan.iter().find(|p| p.0 == t).map(|p| p.1.clone()).unwrap();
    assert_eq!(channels(gtr), [4], "Guitar is input channel 5");
    assert_eq!(channels(drums), [6, 7]);
    assert_eq!(channels(old), [2, 3]);
    assert_eq!(channels(wide), [4, 4], "a stereo track on a mono path records it on both sides (#681)");
    assert_eq!(channels(quad), [4, 5, 6, 7], "wider than stereo: the channels after it, as before");
    // The same names, resolved by the mix: one function (`transit_model::input_channel`).
    assert_eq!(transit_model::input_channel(Some(e.io_map()), "Guitar", 0, 1), Some(4));
}

/// ADR 0015, amendment for #431, rule 10: an armed input that names an unavailable input path
/// (an output path's name, or a channel past the open input) refuses to record with the path
/// named, and would record silence, never channel 1 or a wrapped channel. Since the ruling of
/// 2026-11-20 a label keeps its number only while its channels are open, and any other name the
/// table does not hold is unavailable too.
#[test]
fn an_unavailable_input_path_refuses_to_record_and_never_records_another_channel() {
    use transit_model::{ChannelFormat, IoDirection, IoPath, Route};
    let dir = transit_test_support::TestDir::new("takes-unavailable");
    let mut e = Engine::default();
    let out = transit_model::IoMap::for_device("ASIO", "x", 0, 4);
    let path = |name: &str, channels: Vec<u16>| IoPath {
        live: false,
        name: name.into(),
        direction: IoDirection::Input,
        channels,
        format: ChannelFormat::Mono,
    };
    let record = transit_model::InputMap {
        system: "ASIO".into(),
        device: "x".into(),
        inputs: 2,
        defaults_for: 2,
        paths: vec![path("Out 3-4", vec![1]), path("Far", vec![5]), path("In 1", vec![0])],
        ports: Vec::new(),
    };
    e.set_io_map(out.compose(Some(&record)));
    let clash = armed(&mut e, "Clash", "mono", "In 1");
    e.session_mut().track_mut(clash).unwrap().mixer.input = Route::Hardware("Out 3-4".into());
    let far = armed(&mut e, "Far", "mono", "Far");
    let label = armed(&mut e, "Label", "mono", "In 2");
    // The ruling of 2026-11-20: a label past the input, and any name the table lacks, refuse too.
    let past = armed(&mut e, "Past", "mono", "In 3");
    let bass = armed(&mut e, "Bass", "mono", "In 1");
    e.session_mut().track_mut(bass).unwrap().mixer.input = Route::Hardware("Bass DI".into());
    let why = input_refusal(&e, 2, None).expect("refused");
    assert!(why.contains("track `Clash` cannot record: the input `Out 3-4` is unavailable (same name as an output path: rename one)"), "{why}");
    assert!(why.contains("track `Far` cannot record: the input `Far` is unavailable (out of range: the input has 2 channels open)"), "{why}");
    assert!(why.contains("track `Past` cannot record: the input `In 3` is unavailable (out of range: the input has 2 channels open)"), "{why}");
    assert!(why.contains("track `Bass` cannot record: the input `Bass DI` is unavailable (no input path of that name on this input)"), "{why}");
    assert!(!why.contains("Label"), "{why}");
    let plan = plan_takes(&e, &dir, 2);
    let channels = |t: TrackId| plan.iter().find(|p| p.0 == t).map(|p| p.1.clone()).unwrap();
    assert_eq!(channels(clash), [usize::MAX], "silence, never channel 1 or 4");
    assert_eq!(channels(far), [usize::MAX], "silence, never a wrap to channel 2");
    assert_eq!(channels(label), [1], "a label whose channel is open keeps its number");
    assert_eq!(channels(past), [usize::MAX], "In 3 on two inputs: silence, never a wrap to channel 1");
    assert_eq!(channels(bass), [usize::MAX], "a name the table lacks: silence, never channel 1");
    for t in [clash, far, past, bass] {
        e.session_mut().track_mut(t).unwrap().mixer.record_arm = false;
    }
    assert_eq!(input_refusal(&e, 2, None), None);
}

#[test]
fn a_system_audio_track_records_the_pair_after_the_device_inputs_or_silence() {
    let dir = transit_test_support::TestDir::new("takes-system");
    let mut e = Engine::default();
    e.set_io_map(transit_model::IoMap::for_device("WASAPI", "x", 2, 2));
    let browser = armed(&mut e, "Browser", "stereo", "System Audio");
    let vox = armed(&mut e, "Vox", "mono", "In 2");
    let plan = plan_takes_with(&e, &dir, 4, Some(2));
    let channels = |plan: &[(TrackId, Vec<usize>, PathBuf)], t: TrackId| plan.iter().find(|p| p.0 == t).map(|p| p.1.clone()).unwrap();
    assert_eq!(channels(&plan, browser), [2, 3], "the pair after the interface's two inputs");
    assert_eq!(channels(&plan, vox), [1]);
    let off = plan_takes_with(&e, &dir, 2, None);
    assert_eq!(channels(&off, browser), [usize::MAX, usize::MAX], "not running: silence, never In 1-2");
}

#[test]
fn armed_tracks_get_new_take_files_used_in_place() {
    let dir = transit_test_support::TestDir::new("takes");
    let _ = std::fs::remove_dir_all(&dir);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox", "mono", "In 2");
    let gtr = armed(&mut e, "Gtr", "stereo", "In 3-4");
    write_take(&dir.join("Audio Files/Vox_01.wav"), 10);
    let plan = plan_takes(&e, &dir, 4);
    assert_eq!(plan, vec![(vox, vec![1], dir.join("Audio Files/Vox_02.wav")), (gtr, vec![2, 3], dir.join("Audio Files/Gtr_01.wav"))]);
    // In 3-4 on a two-channel input: unavailable, silence; it used to wrap to In 1-2 (the
    // ruling of 2026-11-20).
    assert_eq!(plan_takes(&e, &dir, 2)[1].1, vec![usize::MAX, usize::MAX]);

    let session = dir.join("Song.transit").to_string_lossy().into_owned();
    e.execute("session.save_as", &json!({"path": session})).unwrap();
    write_take(&plan[0].2, 4_800);
    let clips = add_recording(&mut e, 96_000, vec![(vox, plan[0].2.clone())], None);
    let clip = e.session().find_clip(clips[0]).unwrap().1.clone();
    assert_eq!((clip.start, clip.length), (96_000, 4_800));
    assert_eq!(save_session(&mut e, &session).unwrap(), 0);
    let src = e.session().sources.last().unwrap().clone();
    assert_eq!((src.name.as_str(), src.path.as_str(), src.unsaved, src.frames), ("Vox_02", "Audio Files/Vox_02.wav", false, 4_800));
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.session().find_clip(clips[0]).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// ADR 0052 decision 18.2 (slice 11): a take latched before bar 1 (a cursor, pre-roll or cycle in
/// the pre-count zone) is one clip where it was recorded, the whole file, in the zone, and nothing
/// is said of audio before bar 1. Before slice 11 the clip started at bar 1, a quarter second into
/// its file, with a note.
#[test]
fn an_audio_take_latched_before_bar_1_is_one_clip_where_it_was_recorded() {
    let dir = transit_test_support::TestDir::new("zone-take");
    let path = dir.join("Audio Files/Vox_01.wav");
    write_take(&path, 24_000);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox", "mono", "In 1");
    let mark = e.message_pushes();
    let ids = add_recording(&mut e, -12_000, vec![(vox, path.clone())], None);
    assert_eq!(ids.len(), 1);
    let c = e.session().find_clip(ids[0]).unwrap().1.clone();
    assert_eq!((c.source_offset(), c.start, c.length), (0, -12_000, 24_000), "from where it was latched, the whole file");
    assert_eq!(e.session().start(), -12_000, "the take makes the zone");
    assert!(e.session().needs().contains(&"audio_pre_count"));
    assert!(e.session().unplaced_takes.is_empty());
    assert!(e.messages_since(mark).is_empty(), "no note: {:?}", e.messages_since(mark));
    let _ = std::fs::remove_dir_all(&dir);
}

/// ADR 0052 decision 18.2 (slice 11): a take wholly before bar 1 is a clip in the zone, not an
/// unplaced take; one undo removes it with its source (the file stays whole), redo brings it back,
/// and it survives a save and a reopen (the #705 history, now for a placed take).
#[test]
fn a_take_wholly_before_bar_1_is_a_clip_in_the_zone_and_undoes_with_its_source() {
    let dir = transit_test_support::TestDir::new("zone-wholly-before");
    let path = dir.join("Audio Files/Vox_01.wav");
    write_take(&path, 6_000);
    let file = std::fs::read(&path).unwrap();
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox", "mono", "In 1");
    let before = e.session_arc();
    let steps = e.undo_history().len();
    let mark = e.message_pushes();

    let ids = place_recording_take(&mut e, &Recording::new(-12_000), vec![(vox, path.clone())], true);
    assert_eq!(ids.len(), 1, "a clip, not an unplaced take");
    let placed = e.session().find_clip(ids[0]).unwrap().1.clone();
    assert_eq!((placed.source_offset(), placed.start, placed.end()), (0, -12_000, -6_000), "wholly before bar 1, where it was recorded");
    assert!(e.session().unplaced_takes.is_empty());
    assert_eq!(e.session().start(), -12_000);
    let source = e.session().sources.last().unwrap().clone();
    assert_eq!(source.path, path.to_string_lossy());
    assert!(e.session().pool.get(source.id).is_some());
    assert_eq!(e.undo_history().len(), steps + 1);
    assert_eq!(e.undo_label(), Some("Record"));
    assert!(e.messages_since(mark).is_empty(), "no note: {:?}", e.messages_since(mark));
    let recorded = e.session_arc();

    assert!(e.undo());
    assert_eq!(e.session(), before.as_ref());
    assert_eq!(e.session().start(), 0, "the zone goes with the take");
    assert!(e.session().pool.get(source.id).is_none());
    assert_eq!(std::fs::read(&path).unwrap(), file, "Undo keeps every recorded byte");
    assert!(e.redo());
    assert_eq!(e.session(), recorded.as_ref());
    assert!(e.session().pool.get(source.id).is_some());

    let saved = dir.join("Early.transit").to_string_lossy().into_owned();
    save_session(&mut e, &saved).unwrap();
    let mut reopened = Engine::default();
    open_session(&mut reopened, &saved).unwrap();
    let back = reopened.session().track(vox).unwrap().clips()[0].clone();
    assert_eq!((back.source_offset(), back.start, back.length), (0, -12_000, 6_000));
    assert_eq!(reopened.session().start(), -12_000);
    assert!(reopened.session().unplaced_takes.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), file);
}

#[test]
fn a_refused_take_stays_listed_across_an_existing_redo_issue_705() {
    let dir = TempDir(transit_test_support::TestDir::new("refused-redo"));
    let (path, _fake_len) = header_only(&dir, "Long_01.wav", transit_audio_io::MAX_DECODE_SAMPLES + 1_000, 44_100);
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.execute("mix.volume", &json!({"tracks": [t.0], "db": -6.0})).unwrap();
    assert!(e.undo());
    assert!(add_recording_take(&mut e, &Recording::new(0), vec![(t, path.clone())], false).is_empty());
    let listed = e.session().unplaced_takes.clone();
    assert_eq!(listed.len(), 1);
    assert!(e.redo());
    assert_eq!(e.session().unplaced_takes, listed, "an existing Redo keeps the refused file reference");
    assert!(e.undo());
    assert_eq!(e.session().unplaced_takes, listed);
    assert!(path.is_file());
}

/// ADR 0052 decision 18.2 (slice 11): a cycle take in the zone keeps every lap where it was
/// recorded, before bar 1 too, the whole file in its laps, with no note. The cases of #706: equal
/// loop passes, an earlier loop start after the first wrap, a first lap wholly after bar 1, and a
/// first lap that starts before bar 1 and runs into the loop. Each lap is (start, offset into the
/// file, length).
#[test]
fn a_cycle_take_in_the_zone_keeps_its_laps_where_they_were_recorded() {
    type Lap = (Samples, Samples, Samples);
    let cases: [(Samples, Option<Samples>, Option<Range>, usize, [Lap; 2]); 4] = [
        (-12_000, Some(24_000), None, 48_000, [(-12_000, 0, 24_000), (-12_000, 24_000, 24_000)]),
        (-12_000, None, Some(Range::new(-24_000, 12_000)), 60_000, [(-12_000, 0, 24_000), (-24_000, 24_000, 36_000)]),
        (6_000, None, Some(Range::new(-12_000, 12_000)), 30_000, [(6_000, 0, 6_000), (-12_000, 6_000, 24_000)]),
        (-12_000, None, Some(Range::new(0, 12_000)), 36_000, [(-12_000, 0, 24_000), (0, 24_000, 12_000)]),
    ];
    for (start, pass, cycle, frames, laps) in cases {
        let dir = transit_test_support::TestDir::new("zone-cycle-laps");
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, frames);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let mark = e.message_pushes();
        let plan = Recording { pass, cycle, ..Recording::new(start) };
        let clips = place_recording_take(&mut e, &plan, vec![(vox, path.clone())], true);
        assert_eq!(clips.len(), 2, "start {start}");
        // Every lap's audio is held where it was recorded. The active playlist plays the newest lap
        // on top, so the part of an older lap it covers is cut off and kept on the newer lap's
        // playlist (ADR 0039): a lap is covered by the take's clips with its mapping, not one clip.
        let src = e.session().all_clips().find(|c| c.id == clips[0]).unwrap().source();
        let held: Vec<Lap> = e.session().all_clips().filter(|c| c.source() == src).map(|c| (c.start, c.source_offset(), c.length)).collect();
        for (at, off, len) in laps {
            let mut spans: Vec<(Samples, Samples)> =
                held.iter().filter(|c| c.0 - c.1 == at - off).map(|c| (c.0, c.0 + c.2)).filter(|c| c.0 < at + len && c.1 > at).collect();
            spans.sort_unstable();
            let reach = spans.iter().fold(at, |reach, &(a, b)| if a <= reach { reach.max(b) } else { reach });
            assert!(reach >= at + len, "start {start}: lap {:?} where it was recorded, in {held:?}", (at, off, len));
        }
        assert_eq!(e.session().start(), laps.iter().map(|l| l.0).min().unwrap().min(0));
        assert!(e.session().unplaced_takes.is_empty());
        assert!(e.messages_since(mark).is_empty(), "start {start}: no note: {:?}", e.messages_since(mark));
    }
}

#[test]
fn a_loop_take_becomes_one_clip_per_pass_and_autosaves_in_place() {
    let dir = transit_test_support::TestDir::new("loop-take");
    let path = dir.join("Audio Files/Vox_01.wav");
    write_take(&path, 1_050);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox", "mono", "In 1");
    assert_eq!(add_recording(&mut e, 1_000, vec![(vox, path.clone())], Some(400)).len(), 3);
    assert_eq!(save_copy(&e, &dir.join("Untitled.transit").to_string_lossy()).unwrap(), 0);
    let t = e.session().track(vox).unwrap();
    let passes: Vec<_> = t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| (c.source_offset(), c.start, c.length))).collect();
    // The track plays its first playlist again: the newest (partial) pass over its range and
    // the rest of the pass before it, as Live's main lane does (#25). Pass 1 and the start of
    // pass 2 are the other takes.
    assert_eq!(passes, vec![(800, 1_000, 250), (650, 1_250, 150), (0, 1_000, 400), (400, 1_000, 250)]);
    assert_eq!((t.active_playlist, t.playlists[2].name.as_str()), (0, "Vox.03"));
    assert_eq!(t.take_numbers(), vec![3, 2, 1]);
    assert_eq!(t.take_stacks()[0].active(), Some(3));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn three_laps_of_cycle_recording_are_three_audio_takes_each_one_lap_long() {
    let dir = transit_test_support::TestDir::new("cycle-take");
    let path = dir.join("Audio Files/Gtr_01.wav");
    write_take(&path, 1_200);
    let mut e = Engine::default();
    let gtr = armed(&mut e, "Gtr", "mono", "In 1");
    assert_eq!(add_recording(&mut e, 1_000, vec![(gtr, path)], Some(400)).len(), 3);
    let t = e.session().track(gtr).unwrap();
    assert_eq!(t.playlists.len(), 3, "a take per lap, stacked");
    let laps: Vec<_> = t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| (c.source_offset(), c.start, c.length))).collect();
    // The last lap plays (on the playlist the track played before); laps 1 and 2 are takes.
    assert_eq!(laps, vec![(800, 1_000, 400), (0, 1_000, 400), (400, 1_000, 400)]);
    let stacks = t.take_stacks();
    assert_eq!((stacks.len(), stacks[0].takes.len(), stacks[0].active(), t.active_playlist), (1, 3, Some(3), 0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #25: the passes of a cycle recording used to leave the track playing the last pass's
/// playlist, which held only that pass: every other clip on the track went silent, and a
/// clip under the loop was cut away. Now the track keeps playing its own playlist, the newest
/// pass on it, and a clip that was under the loop is take 1.
#[test]
fn cycle_recording_keeps_the_rest_of_the_track_playing_and_the_clip_under_the_loop_as_take_1() {
    let dir = TempDir(transit_test_support::TestDir::new("cycle-rest"));
    let path = dir.0.join("Audio Files/Gtr_01.wav");
    write_take(&path, 1_200);
    let mut e = Engine::default();
    let gtr = armed(&mut e, "Gtr", "mono", "In 1");
    let s = e.session_mut();
    let source = add_source(s, "Old", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 4_000]] }, None, FileFormat::Wav);
    let (under, later) = (s.new_clip_id(), s.new_clip_id());
    assert!(crate::edit::place_clip(s, gtr, Clip::audio(under, "Under", source, 0, 900, 600)));
    assert!(crate::edit::place_clip(s, gtr, Clip::audio(later, "Later", source, 0, 3_000, 500)));
    let undo = e.undo_history().len();
    let plan = Recording {
        start: 1_000,
        pass: Some(400),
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
    };
    let ids = place_recording_take(&mut e, &plan, vec![(gtr, path)], true);
    assert_eq!(ids.len(), 3);
    assert_eq!(e.undo_history().len(), undo + 1, "one Record step");
    let t = e.session().track(gtr).unwrap();
    let playing: Vec<(transit_model::ClipId, i64, i64, Option<u32>)> = t.clips().iter().map(|c| (c.id, c.start, c.length, c.take)).collect();
    assert_eq!(playing.first().map(|c| (c.1, c.2, c.3)), Some((900, 100, Some(1))), "the old clip before the loop still plays, as take 1");
    assert!(playing.iter().any(|c| c.0 == ids[2] && c.3 == Some(4)), "the newest pass plays: {playing:?}");
    assert!(playing.iter().any(|c| c.1 == 1_400 && c.2 == 100 && c.3 == Some(1)), "and the old clip after it: {playing:?}");
    // (The duplicated playlist's copy of it: Duplicate Playlist gives each copy a new id.)
    assert!(playing.iter().any(|c| (c.1, c.2) == (3_000, 500)), "the clip later on the track keeps playing");
    assert!(t.playlists[0].clip(later).is_some());
    let stacks = t.take_stacks();
    assert_eq!(stacks.len(), 1);
    assert_eq!(stacks[0].takes.iter().map(|k| k.number).collect::<Vec<_>>(), vec![1, 2, 3, 4], "the old clip, then a take per pass");
    assert_eq!(stacks[0].active(), Some(4));
    assert!(t.playlists.iter().any(|p| p.clip(under).is_some_and(|c| c.length == 600)), "the whole old clip is kept as take 1");
    e.execute("edit.undo", &json!({})).unwrap();
    let t = e.session().track(gtr).unwrap();
    assert_eq!((t.playlists.len(), t.clips().len()), (1, 2));
    assert!(t.clips().iter().all(|c| c.take.is_none()), "undo leaves no take numbers behind");
}

fn over_a_clip(tag: &str) -> (Engine, TrackId, transit_test_support::TestDir, PathBuf) {
    let dir = transit_test_support::TestDir::new(&format!("newtake-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let (first, second) = (dir.join("Audio Files/Vox_01.wav"), dir.join("Audio Files/Vox_02.wav"));
    write_take(&first, 4_800);
    write_take(&second, 4_800);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox", "mono", "In 1");
    add_recording(&mut e, 1_000, vec![(vox, first)], None);
    (e, vox, dir, second)
}

#[test]
fn new_take_recording_over_a_clip_is_one_record_step() {
    let (mut e, vox, _dir, second) = over_a_clip("one");
    let before = e.undo_history();
    let plan = Recording {
        start: 2_000,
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
    };
    let ids = place_recording_take(&mut e, &plan, vec![(vox, second)], true);
    assert_eq!(ids.len(), 1);
    let h = e.undo_history();
    assert_eq!((h.len(), h.last().map(String::as_str)), (before.len() + 1, Some("Record")));
    assert_eq!(e.session().track(vox).unwrap().playlists.len(), 2);
    e.execute("edit.undo", &json!({})).unwrap();
    let t = e.session().track(vox).unwrap();
    assert_eq!((t.playlists.len(), t.clips().len(), t.clips()[0].start), (1, 1, 1_000));
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(e.session().track(vox).unwrap().playlists.len(), 2);
}

#[test]
fn new_take_with_punch_folds_the_trim_into_the_record_step() {
    let (mut e, vox, _dir, second) = over_a_clip("punch");
    let n = e.undo_history().len();
    let plan = Recording {
        start: 1_000,
        pass: None,
        punch: Some(Range::new(2_000, 3_000)),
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
    };
    let ids = place_recording_take(&mut e, &plan, vec![(vox, second)], true);
    let h = e.undo_history();
    assert_eq!((h.len(), h.last().map(String::as_str)), (n + 1, Some("Record")));
    let c = e.session().find_clip(ids[0]).unwrap().1.clone();
    assert_eq!((c.start, c.length), (2_000, 1_000));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1);
}

#[test]
fn new_take_fold_still_works_when_the_history_is_full() {
    let (mut e, vox, _dir, second) = over_a_clip("full");
    e.history_limit = e.undo_history().len();
    let last = e.undo_history().pop();
    let plan = Recording {
        start: 2_000,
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
    };
    place_recording_take(&mut e, &plan, vec![(vox, second)], true);
    let h = e.undo_history();
    // One new entry on top of the previous newest; the duplicate step is folded, not left behind.
    assert_eq!(h[h.len() - 2..], [last.unwrap(), "Record".to_string()]);
    assert!(!h.iter().any(|l| l == "Duplicate Playlist"));
    e.execute("edit.undo", &json!({})).unwrap();
    let t = e.session().track(vox).unwrap();
    assert_eq!((t.playlists.len(), t.clips().len(), t.clips()[0].start), (1, 1, 1_000));
}

#[test]
fn new_take_across_two_tracks_with_clips_is_one_step() {
    let (mut e, vox, _dir, second) = over_a_clip("two");
    let gtr = armed(&mut e, "Gtr", "mono", "In 2");
    add_recording(&mut e, 1_000, vec![(gtr, second.clone())], None);
    let n = e.undo_history().len();
    let plan = Recording {
        start: 2_000,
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
    };
    place_recording_take(&mut e, &plan, vec![(vox, second.clone()), (gtr, second)], true);
    let h = e.undo_history();
    assert_eq!((h.len(), h.last().map(String::as_str)), (n + 1, Some("Record")));
    assert_eq!([vox, gtr].map(|t| e.session().track(t).unwrap().playlists.len()), [2, 2]);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!([vox, gtr].map(|t| e.session().track(t).unwrap().playlists.len()), [1, 1]);
}

#[test]
fn new_take_into_empty_space_does_not_duplicate_and_is_one_step() {
    let (mut e, vox, _dir, second) = over_a_clip("empty");
    let n = e.undo_history().len();
    let plan = Recording {
        start: 20_000,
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
    };
    place_recording_take(&mut e, &plan, vec![(vox, second)], true);
    let h = e.undo_history();
    assert_eq!((h.len(), h.last().map(String::as_str)), (n + 1, Some("Record")));
    assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1);
}

#[test]
fn recording_without_new_take_keeps_the_old_steps() {
    let (mut e, vox, _dir, second) = over_a_clip("old");
    let n = e.undo_history().len();
    let plan = Recording {
        start: 1_000,
        pass: None,
        punch: Some(Range::new(2_000, 3_000)),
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
    };
    place_recording(&mut e, &plan, vec![(vox, second)]);
    assert_eq!(e.undo_history().len(), n + 2);
}

#[test]
fn a_take_shows_the_pass_under_way_within_the_punch_while_it_records() {
    assert_eq!(live_span(1_000, None, None, None, 0), None);
    assert_eq!(live_span(1_000, None, None, None, 500), Some((1_000, Range::new(1_000, 1_500))));
    assert_eq!(live_span(1_000, Some(400), None, None, 900), Some((200, Range::new(1_000, 1_100))));
    assert_eq!(live_span(1_000, Some(400), None, None, 800), None);
    let punch = Some(Range::new(1_200, 1_400));
    assert_eq!(live_span(1_000, None, None, punch, 150), None);
    assert_eq!(live_span(1_000, None, None, punch, 500), Some((1_000, Range::new(1_200, 1_400))));
}

/// #634: a pass punched in mid-loop and cut at each wrap shows only the lap under way: from
/// the latch to the loop end, then from the loop start, never past the loop end.
#[test]
fn a_take_cut_at_each_wrap_shows_the_lap_under_way_from_the_loop_start() {
    let wrap = Some(Range::new(800, 1_200));
    assert_eq!(live_span(1_000, None, wrap, None, 150), Some((1_000, Range::new(1_000, 1_150))));
    // 200 samples to the loop end, then 50 into the second lap.
    assert_eq!(live_span(1_000, None, wrap, None, 250), Some((600, Range::new(800, 850))));
    // And 30 into the third.
    assert_eq!(live_span(1_000, None, wrap, None, 630), Some((200, Range::new(800, 830))));
}

/// Record start refuses a frozen armed track by name (#25), whatever armed it (an arm kept from
/// before the freeze, a freeze of an armed track): what it records could not be placed, and it is
/// never left out of the pass in silence. An unarmed or inactive frozen track does not refuse.
#[test]
fn record_start_refuses_a_frozen_armed_track_by_name() {
    fn add(e: &mut Engine, name: &str, kind: TrackKind, armed: bool, freeze: bool, inactive: bool) {
        let s = e.session_mut();
        let t = s.add_track(kind, ChannelFormat::Mono, Some(name));
        let tr = s.track_mut(t).unwrap();
        tr.mixer.record_arm = armed;
        tr.freeze =
            freeze.then_some(transit_model::Frozen { source: transit_model::SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 });
        tr.inactive = inactive;
    }
    let mut e = Engine::default();
    add(&mut e, "Vox", TrackKind::Audio, true, false, false);
    assert_eq!(frozen_refusal(&e), None, "nothing frozen");
    add(&mut e, "Gtr", TrackKind::Audio, true, true, false);
    add(&mut e, "Keys", TrackKind::Instrument, true, true, false);
    add(&mut e, "Pad", TrackKind::Instrument, false, true, false);
    add(&mut e, "Off", TrackKind::Audio, true, true, true);
    assert_eq!(
        frozen_refusal(&e).as_deref(),
        Some("track `Gtr` cannot record: it is frozen (unfreeze it first); track `Keys` cannot record: it is frozen (unfreeze it first)")
    );
}
