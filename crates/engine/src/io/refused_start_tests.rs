#![allow(clippy::unwrap_used)]
use super::*;
use crate::io::{open_session, plan_takes, save_session};
use transit_model::{ChannelFormat, TrackKind};

fn write_wav(path: &Path, frames: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|_| 0.25_f32.to_le_bytes()));
    std::fs::write(path, bytes).unwrap();
}

/// A refused start's kept file is listed once with the refusal's own text, without a source and
/// never retried on open; it survives Undo, save and reopen, and opening places nothing (it has no
/// placement destination) but names it in the open notes.
#[test]
fn a_refused_starts_kept_file_is_listed_never_retried_and_survives_save_and_reopen() {
    let dir = transit_test_support::TestDir::created("refused-start-listed");
    let saved = dir.join("Song.transit");
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    save_session(&mut e, saved.to_str().unwrap()).unwrap();
    let kept = transit_model::refused_start_file(&dir.join("Audio Files").join("Vox_01.wav"));
    write_wav(&kept, 480);
    let why = "the audio input's timing was unstable at the start";
    list_refused_start(&mut e, std::slice::from_ref(&kept), why);
    list_refused_start(&mut e, std::slice::from_ref(&kept), why);
    let expected = UnplacedTake::new(kept.display().to_string(), refused_start_reason(why), None, false);
    assert_eq!(e.session().unplaced_takes, vec![expected.clone()], "listed once");
    assert!(!expected.retry_on_open() && expected.source().is_none() && expected.pass().is_none());
    e.execute("mix.volume", &serde_json::json!({"tracks": [t.0], "db": -6.0})).unwrap();
    assert!(e.undo());
    assert_eq!(e.session().unplaced_takes, vec![expected.clone()], "Undo never drops it");
    save_session(&mut e, saved.to_str().unwrap()).unwrap();
    let mut reopened = Engine::default();
    let mark = reopened.message_pushes();
    open_session(&mut reopened, saved.to_str().unwrap()).unwrap();
    assert_eq!(reopened.session().unplaced_takes, vec![expected.clone()], "still listed after reopen");
    assert_eq!(reopened.session().tracks.len(), 1, "opening placed nothing (no new track)");
    assert!(reopened.session().tracks.iter().all(|t| t.clips().is_empty()), "nothing is placed");
    let note = format!("{} {expected}", transit_model::UNPLACED_NOTE);
    assert!(reopened.messages_since(mark).contains(&note), "{:?}", reopened.messages_since(mark));
    assert!(kept.is_file(), "the file is never touched");
}

/// What a list of kept takes shows is stored apart on the entry: the placement, what the file holds,
/// why it is kept, its track, rate, channels, length and place. It reaches every history step, is
/// said once, and survives save and reopen.
#[test]
fn a_kept_files_facts_are_stored_in_every_history_step_and_survive_save_and_reopen() {
    use transit_model::{Capture, Completeness, KeptAudio, KeptFor, TakePlacement};
    let dir = transit_test_support::TestDir::created("refused-start-facts");
    let saved = dir.join("Song.transit");
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.execute("mix.volume", &serde_json::json!({"tracks": [t.0], "db": -6.0})).unwrap();
    save_session(&mut e, saved.to_str().unwrap()).unwrap();
    let kept = transit_model::refused_start_file(&dir.join("Audio Files").join("Vox_01.wav"));
    write_wav(&kept, 480);
    list_refused_start(&mut e, std::slice::from_ref(&kept), "the audio input's timing was unstable at the start");
    let capture = Capture { rate: 48_000, known: true, end: 48, before_press: 96, ..Capture::default() };
    let audio = KeptAudio {
        cause: Some(KeptFor::StartFailed),
        placement: TakePlacement::NotPlaced,
        track: Some(t),
        track_name: Some("Vox".into()),
        session_rate: 48_000,
        rate: 48_000,
        channels: 1,
        frames: 480,
        position: None,
    };
    describe_kept(&mut e, &[KeptFacts { path: kept.clone(), capture: Some(capture), audio: audio.clone() }]);
    let check = |e: &Engine, when: &str| {
        let [entry] = e.session().unplaced_takes.as_slice() else { panic!("{when}: listed once: {:?}", e.session().unplaced_takes) };
        assert_eq!((entry.audio(), entry.completeness()), (Some(&audio), Completeness::Missing), "{when}");
        assert!(entry.to_string().contains("up to its first 96 frames (2 ms) may be from before Record was pressed"), "{when}: {entry}");
    };
    check(&e, "listed");
    assert!(e.undo());
    check(&e, "after Undo");
    save_session(&mut e, saved.to_str().unwrap()).unwrap();
    let mut reopened = Engine::default();
    open_session(&mut reopened, saved.to_str().unwrap()).unwrap();
    check(&reopened, "after reopen");
}

/// The place a kept file would have had: from the pass's latch, at the session's rate, less the take's
/// shift; before the latch too.
#[test]
fn a_kept_files_place_is_counted_from_the_latch_at_the_sessions_rate() {
    let mut plan = crate::io::Recording { rate: 96_000, ..crate::io::Recording::new(48_000) };
    plan.takes = vec![crate::io::Take::new(transit_model::TrackId(1), PathBuf::from("Vox_01.wav"), 1)];
    let at = |plan: &crate::io::Recording, from| kept_position(plan, transit_model::TrackId(1), from, 96_000, 48_000);
    assert_eq!((at(&plan, 0), at(&plan, 2_000), at(&plan, -2_000)), (Some(48_000), Some(49_000), Some(47_000)));
    // Recorded over a loop, one file is several places.
    plan.cycle = Some(transit_time::Range { start: 0, end: 96_000 });
    assert_eq!(at(&plan, 0), None);
}

/// No later take is given the name of a take whose refused start's kept file is there, so a kept
/// file always belongs to exactly one take and is never overwritten or reused.
#[test]
fn a_new_take_never_takes_the_name_of_a_take_with_a_kept_file() {
    let dir = transit_test_support::TestDir::created("refused-start-naming");
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.session_mut().track_mut(t).unwrap().mixer.record_arm = true;
    let first = plan_takes(&e, &dir, 1)[0].2.clone();
    assert!(!first.exists());
    write_wav(&transit_model::refused_start_file(&first), 48);
    assert!(start_refused(&first));
    let next = plan_takes(&e, &dir, 1)[0].2.clone();
    assert_ne!(next, first, "the refused take's name is not reused");
    assert!(!start_refused(&next));
}

/// A crash right after a refusal (before Stop listed anything): recovery lists the kept file and
/// never places it. The plan names only the take, which held nothing; the kept file is not the
/// plan's take, and a take whose start was refused is neither repaired nor placed nor reported
/// missing.
#[test]
fn a_crash_right_after_a_refusal_lists_the_kept_file_and_places_nothing() {
    use crate::autosave::{Autosaver, discard, leftovers, recover};
    use crate::io::{Recording, Take};
    let dir = transit_test_support::TestDir::created("refused-start-crash");
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let take = root.join(crate::io::sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
    let kept = transit_model::refused_start_file(&take);
    write_wav(&kept, 480);
    let plan = Recording { rate: 48_000, takes: vec![Take::new(track, take.clone(), 1)], ..Recording::new(48_000) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let left = leftovers(&root);
    assert!(left[0].recording);
    let mut r = Engine::default();
    let recovery = recover(&mut r, &left[0]).unwrap();
    assert!(r.session().track(track).unwrap().clips().is_empty(), "the kept file is never placed");
    assert!(r.session().sources.is_empty());
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(listed[0].starts_with(&kept.display().to_string()), "{listed:?}");
    assert!(!r.session().unplaced_takes[0].retry_on_open());
    // Nothing says whether all of it reached the disk: not known, and the facts of the file itself.
    let entry = &r.session().unplaced_takes[0];
    assert_eq!(entry.completeness(), transit_model::Completeness::NotKnown);
    assert!(listed[0].contains("whether it is complete is not known") && !listed[0].contains("before Record"), "{listed:?}");
    let facts = entry.audio().expect("described");
    assert_eq!((facts.cause, &facts.placement), (Some(transit_model::KeptFor::RecoveredAfterCrash), &transit_model::TakePlacement::NotPlaced));
    assert_eq!((facts.track, facts.rate, facts.channels, facts.frames), (Some(track), 48_000, 1, 480));
    assert!(recovery.missing.is_empty(), "the refused take is not reported missing: {:?}", recovery.missing);
    assert!(kept.is_file() && !take.exists(), "no file is written or moved");
    discard(&left[0]);
}

/// The same for a pass with a press: how much of the file is from before the press died with the app,
/// so the most that it can be is said (five seconds, or the whole of a shorter file).
#[test]
fn a_kept_punch_found_after_a_crash_discloses_audio_from_before_the_press() {
    let dir = transit_test_support::TestDir::created("refused-start-crash-punch");
    let take = dir.join("Vox_01.wav");
    let kept = transit_model::refused_start_file(&take);
    for (frames, most) in [(480_usize, 480_u64), (250_000, 240_000)] {
        write_wav(&kept, frames);
        let mut plan = crate::io::Recording::new(48_000);
        (plan.rate, plan.press_format) = (48_000, true);
        plan.takes = vec![crate::io::Take::new(transit_model::TrackId(1), take.clone(), 1)];
        let mut s = Engine::default().session().clone();
        list_left_refused(&mut s, &plan);
        let capture = s.unplaced_takes[0].capture().expect("said");
        assert_eq!((capture.known, capture.before_press), (false, most), "{frames}");
    }
}

/// A crash while a refused start's audio is still being recorded: the kept file's header covers less
/// than the file holds (it is rewritten once a second). Recovery lists the file readable to its end.
#[test]
fn a_crash_leaves_a_kept_file_that_recovery_makes_readable_to_its_end() {
    use crate::autosave::{Autosaver, discard, leftovers, recover};
    use crate::io::{Recording, Take};
    let dir = transit_test_support::TestDir::created("refused-start-header");
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let take = root.join(crate::io::sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
    let kept = transit_model::refused_start_file(&take);
    write_wav(&kept, 480);
    let mut bytes = std::fs::read(&kept).unwrap();
    let stale = transit_audio_io::wav_float_header(1, 48_000, 0).unwrap();
    bytes[..stale.len()].copy_from_slice(&stale);
    std::fs::write(&kept, bytes).unwrap();
    // The take holds audio too: its beginning could not be moved into it.
    write_wav(&take, 96);
    let plan = Recording { rate: 48_000, takes: vec![Take::new(track, take.clone(), 1)], ..Recording::new(48_000) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let left = leftovers(&root);
    let mut r = Engine::default();
    recover(&mut r, &left[0]).unwrap();
    let (_, buffer) = transit_audio_io::decode(&std::fs::read(&kept).unwrap(), Some("wav")).unwrap();
    assert_eq!(buffer.channels[0].len(), 480, "every frame the file holds");
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.len(), 2, "both files are listed: {listed:?}");
    assert!(listed[0].starts_with(&kept.display().to_string()) && listed[1].starts_with(&take.display().to_string()), "{listed:?}");
    assert!(r.session().track(track).unwrap().clips().is_empty(), "nothing is placed");
    discard(&left[0]);
}

/// The file with a part of a take is listed for what it is, never as a recording start that was not
/// placed; a part that is lost has no file and no entry.
#[test]
fn a_part_of_a_take_is_listed_as_a_part_of_a_take() {
    let mut e = Engine::default();
    let file = PathBuf::from("Audio Files/Vox_01 unplaced.wav");
    let apart = crate::recording_notice::Apart {
        placed: true,
        beginning: true,
        frames: 3_840,
        rate: 48_000,
        file: Some(file.clone()),
        held: 960,
        known: true,
    };
    list_apart(&mut e, &apart);
    list_apart(&mut e, &crate::recording_notice::Apart { file: None, held: 0, ..apart });
    let listed: Vec<String> = e.session().unplaced_takes.iter().map(ToString::to_string).collect();
    let why = "part of a recorded take: holds 960 of the first 3840 frames (80 ms), which are not in the take's own file";
    assert_eq!(listed, [format!("{} ({why})", file.display())]);
}

/// A crash after a punch was placed whose press could not be located: the take is placed, and the file
/// with the audio from before it is made readable and listed for what it is. It does not make the
/// take an unplaced one, and no later take gets its name.
#[test]
fn a_crash_beside_kept_earlier_audio_places_the_take_and_lists_the_file() {
    use crate::autosave::{Autosaver, discard, leftovers, recover};
    use crate::io::{Recording, Take};
    let dir = transit_test_support::TestDir::created("earlier-audio-crash");
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    e.session_mut().track_mut(track).unwrap().mixer.record_arm = true;
    let folder = root.join(crate::io::sanitize_name(&e.session().name));
    let take = plan_takes(&e, &folder, 1)[0].2.clone();
    let before = transit_model::earlier_audio_file(&take);
    write_wav(&before, 480);
    assert_ne!(plan_takes(&e, &folder, 1)[0].2, take, "its name is taken");
    write_wav(&take, 960);
    let plan = Recording { rate: 48_000, takes: vec![Take::new(track, take.clone(), 1)], ..Recording::new(48_000) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let left = leftovers(&root);
    let mut r = Engine::default();
    recover(&mut r, &left[0]).unwrap();
    assert_eq!(r.session().track(track).unwrap().clips().len(), 1, "the take is placed");
    let [entry] = r.session().unplaced_takes.as_slice() else { panic!("one file listed: {:?}", r.session().unplaced_takes) };
    assert!(entry.to_string().starts_with(&before.display().to_string()), "{entry}");
    let capture = entry.capture().expect("said");
    assert_eq!((capture.part, capture.known), (Some(transit_model::TakePart::Before), false));
    let facts = entry.audio().expect("described");
    assert_eq!((facts.track_name.as_deref(), facts.session_rate, facts.frames), (Some("Vox"), r.session().sample_rate.hz(), 480));
    discard(&left[0]);
}
