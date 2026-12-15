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
