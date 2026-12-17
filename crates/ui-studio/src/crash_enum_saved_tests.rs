//! ADR 0073 amendment 2026-12-13, test 8.1, the two sub-rows the enumeration had not reached at the
//! recovery level: the judgment's group 6 (a valid journal beside a plan naming a take file that is
//! absent) and group 10's saved-session variants (the session saved to a file, so its takes and
//! journal live beside it, recovered, saved back, cleaned up and reopened). Each through the real
//! autosave recovery, with the real journal writer's and take writer's bytes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{CHANNELS, LATCH, LEAD, OTHER_PASS, OUTPUT_FRAME, PASS, RATE, SCRIPT, TRANSPORT, prefix, writes};
use crate::crash_enum_journal_tests::{SAMPLES_PER_TICK, journal_bytes};
use serde_json::json;
use std::path::{Path, PathBuf};
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, Leftover, Recovery, discard, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::midi_journal::EXTENSION;
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::PressDecision;

/// A session holding Keys and Vox, saved to `Song/Song.transit` under a fresh test folder when
/// `saved`, with its recording folder created.
struct Rig {
    /// Holds the test folder until the rig is dropped.
    _dir: transit_test_support::TestDir,
    root: PathBuf,
    e: Engine,
    vox: TrackId,
    audio: PathBuf,
    song: Option<PathBuf>,
}

fn rig(tag: &str, saved: bool) -> Rig {
    let dir = transit_test_support::TestDir::new(&format!("crash-enum-saved-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let (audio, song) = if saved {
        let folder = dir.join("Song");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Song.transit");
        e.execute("session.save", &json!({"path": file.to_string_lossy()})).unwrap();
        (folder.join("Audio Files"), Some(file))
    } else {
        (root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files"), None)
    };
    std::fs::create_dir_all(&audio).unwrap();
    Rig { _dir: dir, root, e, vox, audio, song }
}

/// The plan of the pass on Vox and Keys: its take at `take` (when it has one), its journal named
/// when `named`.
fn plan(rig: &Rig, take: Option<&Path>, journal: Option<&Path>) -> Recording {
    let takes = take
        .map(|path| {
            let mut t = Take::new(rig.vox, path.to_path_buf(), CHANNELS);
            t.placement = Some(ResolvedPlacement::ZERO);
            t.press_frames = Some(LEAD);
            t.press_lead = vec![LeadPiece { at: LATCH - LEAD as i64, len: LEAD as i64 }];
            t
        })
        .into_iter()
        .collect();
    Recording {
        takes,
        rate: RATE,
        count_in: Some(0),
        midi_journal: journal.map(Path::to_path_buf),
        midi_expected: true,
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        latch_id: Some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }),
        ..Recording::new(LATCH)
    }
}

/// The take writer's whole file for the pass on `vox` (1,600 frames from its press).
fn take_bytes(vox: TrackId) -> Vec<u8> {
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let calls = writes(vox, &decision, &SCRIPT);
    prefix(&calls, calls.len(), None)
}

/// Autosave `rig`'s session with `plan`, then recover the one leftover into a fresh engine.
fn crash_and_recover(rig: &Rig, plan: Option<Recording>) -> (Engine, Leftover, Recovery) {
    let w = Autosaver::new(rig.root.clone());
    w.write(rig.e.session_arc(), rig.song.as_ref().map(|s| s.to_string_lossy().into_owned()), plan);
    drop(w);
    let mut left = leftovers(&rig.root);
    assert_eq!(left.len(), 1, "one leftover");
    let left = left.remove(0);
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    (r, left, rec)
}

/// Every placed note (position, pitch, length in samples) and audio clip (start, length, offset).
fn placed(e: &Engine) -> (Vec<(i64, u8, i64)>, Vec<(i64, i64, i64)>) {
    let (mut notes, mut audio) = (Vec::new(), Vec::new());
    for c in e.session().tracks.iter().flat_map(|t| t.clips().iter()) {
        match &c.content {
            ClipContent::Midi { sequence } => {
                notes.extend(sequence.notes.iter().map(|n| (c.start + n.start * SAMPLES_PER_TICK, n.pitch, n.length * SAMPLES_PER_TICK)))
            }
            ClipContent::Audio { offset, .. } => audio.push((c.start, c.length, *offset)),
        }
    }
    notes.sort_unstable();
    (notes, audio)
}

/// The journal's four notes, as placed.
fn all_notes() -> Vec<(i64, u8, i64)> {
    vec![(LATCH + 200, 60, 500), (LATCH + 1_000, 64, 500)]
}

fn listed(e: &Engine, file: &str) -> Vec<String> {
    e.session().unplaced_takes.iter().map(|u| format!("{u:?}")).filter(|u| u.contains(&format!("{file}\", reason"))).collect()
}

/// Group 6: a valid journal beside a plan naming a take file that is absent (the writer never
/// created it, or it was removed; a take file holds no audio before its creation header). The
/// journal's MIDI is placed whole; no audio clip is invented; the absent take is reported once with
/// its path; nothing is refused or listed for it; the journal is retired only by the cleanup.
#[test]
fn a_valid_journal_beside_a_plan_naming_an_absent_take_places_its_midi_and_reports_the_take() {
    for saved in [false, true] {
        let rig = rig(&format!("absent-take-{saved}"), saved);
        let keys = rig.e.session().track_by_name("Keys").unwrap().id;
        let (journal, _) = journal_bytes(&rig.audio, keys, PASS, TRANSPORT);
        let jpath = rig.audio.join(format!("Song_1.{EXTENSION}"));
        std::fs::write(&jpath, &journal).unwrap();
        let take = rig.audio.join("Vox_01.wav");
        let (r, left, rec) = crash_and_recover(&rig, Some(plan(&rig, Some(&take), Some(&jpath))));
        let ctx = format!("saved {saved}: {rec:?} {:?}", r.messages_since(0));
        let (notes, audio) = placed(&r);
        assert_eq!(notes, all_notes(), "the MIDI placed whole: {ctx}");
        assert!(audio.is_empty(), "no audio clip invented: {ctx}");
        assert!(rec.refused.is_none(), "{ctx}");
        assert_eq!(rec.missing.iter().filter(|m| m.contains("Vox_01.wav")).count(), 1, "the absent take reported once: {ctx}");
        assert!(listed(&r, "Vox_01.wav").is_empty() && listed(&r, &format!("Song_1.{EXTENSION}")).is_empty(), "nothing listed: {ctx}");
        assert!(jpath.exists(), "recovery leaves the journal: {ctx}");
        discard(&left);
        assert!(!jpath.exists(), "the cleanup retires the placed pass's journal: {ctx}");
        drop(rig);
    }
}

/// Group 10, a saved session: the pass's take and journal beside the session file (named, or
/// found by the pass's identity) recover as in a never-saved one: the audio from its press, every
/// note, nothing said; the recovered document saved back, the leftover cleaned up (the journal
/// retired, the take kept) and the file reopened: the clips once, nothing listed.
#[test]
fn a_saved_sessions_pass_recovers_beside_its_session_file_and_reopens_once() {
    for named in [true, false] {
        let rig = rig(&format!("saved-pass-{named}"), true);
        let keys = rig.e.session().track_by_name("Keys").unwrap().id;
        let (journal, _) = journal_bytes(&rig.audio, keys, PASS, TRANSPORT);
        let jpath = rig.audio.join(format!("Song_1.{EXTENSION}"));
        std::fs::write(&jpath, &journal).unwrap();
        let take = rig.audio.join("Vox_01.wav");
        let bytes = take_bytes(rig.vox);
        std::fs::write(&take, &bytes).unwrap();
        let (mut r, left, rec) = crash_and_recover(&rig, Some(plan(&rig, Some(&take), named.then_some(jpath.as_path()))));
        let ctx = format!("named {named}: {rec:?} {:?}", r.messages_since(0));
        let expected = (all_notes(), vec![(LATCH - LEAD as i64, 1_600, 0)]);
        assert_eq!(placed(&r), expected, "the pass placed: {ctx}");
        assert!(rec.refused.is_none() && rec.missing.is_empty() && r.messages_since(0).is_empty(), "nothing said: {ctx}");
        assert!(r.session().unplaced_takes.is_empty(), "nothing listed: {ctx}");
        let song = rig.song.clone().unwrap();
        r.execute("session.save", &json!({"path": song.to_string_lossy()})).unwrap();
        discard(&left);
        assert!(!jpath.exists() && take.exists(), "the journal retired, the take kept: {ctx}");
        let mut again = Engine::default();
        again.execute("session.open", &json!({"path": song.to_string_lossy()})).unwrap();
        assert_eq!(placed(&again), expected, "reopened: the clips once: {ctx}");
        assert!(again.session().unplaced_takes.is_empty(), "reopened: nothing listed: {ctx}");
        drop(rig);
    }
}

/// Group 10, a saved session with no plan (the recording's plan never landed): another pass's
/// take file and an unassociated journal beside the session file are listed for discovery only
/// and said with their paths; saved back, cleaned up and reopened, still listed and never placed;
/// a second crash after that save (the reopened document autosaved again) lists neither twice and
/// says nothing again.
#[test]
fn a_saved_sessions_unaccounted_recordings_stay_listed_once_across_reopen_and_a_second_crash() {
    let rig = rig("saved-orphans", true);
    let keys = rig.e.session().track_by_name("Keys").unwrap().id;
    let (journal, _) = journal_bytes(&rig.audio, keys, OTHER_PASS, TRANSPORT);
    let jname = format!("Song_1.{EXTENSION}");
    let jpath = rig.audio.join(&jname);
    std::fs::write(&jpath, &journal).unwrap();
    let take = rig.audio.join("Vox_01.wav");
    let bytes = take_bytes(rig.vox);
    std::fs::write(&take, &bytes).unwrap();
    let (mut r, left, rec) = crash_and_recover(&rig, None);
    let said = r.messages_since(0).to_vec();
    assert!(rec.refused.is_none() && placed(&r) == (Vec::new(), Vec::new()), "nothing placed: {rec:?}");
    for (file, why) in [("Vox_01.wav", transit_engine::autosave::DISCOVERED_TAKE), (jname.as_str(), transit_engine::autosave::DISCOVERED_JOURNAL)] {
        let l = listed(&r, file);
        assert!(l.len() == 1 && l[0].contains(&format!("{why:?}")) && l[0].contains("pass: None"), "{file}: listed once for discovery: {l:?}");
        assert_eq!(said.iter().filter(|m| m.contains(file)).count(), 1, "{file}: said once: {said:?}");
    }
    let song = rig.song.clone().unwrap();
    r.execute("session.save", &json!({"path": song.to_string_lossy()})).unwrap();
    discard(&left);
    let mut again = Engine::default();
    again.execute("session.open", &json!({"path": song.to_string_lossy()})).unwrap();
    for file in ["Vox_01.wav", jname.as_str()] {
        assert_eq!(listed(&again, file).len(), 1, "{file}: reopened, still listed once");
    }
    assert_eq!(placed(&again), (Vec::new(), Vec::new()), "reopened: never placed or retried");
    // The second crash: the reopened document's autosave left behind, recovered.
    let w = Autosaver::new(rig.root.clone());
    w.write(again.session_arc(), Some(song.to_string_lossy().into_owned()), None);
    drop(w);
    let mut second = leftovers(&rig.root);
    assert_eq!(second.len(), 1, "one leftover");
    let mut r2 = Engine::default();
    recover(&mut r2, &second.remove(0)).unwrap();
    for file in ["Vox_01.wav", jname.as_str()] {
        assert_eq!(listed(&r2, file).len(), 1, "{file}: a second recovery lists it once");
        assert!(!r2.messages_since(0).iter().any(|m| m.contains("could not be placed") && m.contains(file)), "{file}: not said again");
    }
    assert_eq!(std::fs::read(&take).unwrap(), bytes, "the take file unchanged");
    assert_eq!(std::fs::read(&jpath).unwrap(), journal, "the journal unchanged");
    drop(rig);
}
