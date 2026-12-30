//! The placement transaction of a kept pass, on its original tracks (ADR 0039 amendment, A.4):
//! whole or not at all, against Stop's placement of the same pass, one undo step, and a refusal
//! that leaves the document, its history, what the engine said and its command journal as they
//! were. Every file is
//! written to a test folder; nothing opens a device.

use super::fixture::{Extra, Setup, refused, tree, write_take};
use super::scene::{Cause, L, Timing, held, hold_tempo_gesture, index, keep, picture, scene, state, stop};
use super::*;
use crate::kept::{NOT_AVAILABLE, Refusal, STEP, Target, place};
use crate::kept_pass::check::{DAMAGED, Standing, standing};
use transit_model::UnplacedTake;

/// The entries of `s` tagged with `pass`.
fn tagged(s: &Session, pass: PassId) -> Vec<UnplacedTake> {
    s.unplaced_takes.iter().filter(|u| u.pass() == Some(pass)).cloned().collect()
}

/// The scene's pass refused because A was frozen, retained under `<dir>/Autosave`, and A unfrozen.
fn unfrozen(dir: &Path, timing: Timing) -> super::fixture::Kept {
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, timing), &dir.join("Autosave"), P);
    k.e.session_mut().track_mut(k.a).unwrap().freeze = None;
    k
}

/// `text` with every folder of `dir` written as `<dir>`.
fn neutral(text: &str, dir: &Path, sub: &str) -> String {
    text.replace(&dir.join(sub).display().to_string(), "<dir>")
}

/// A pass refused because its track was frozen, placed again once the track is unfrozen, lands
/// exactly as Stop would have placed it on the same session: the same playlists, clips, take
/// numbers and audio, the same MIDI. While the track is still frozen the retry is refused and
/// nothing changes.
#[test]
fn a_kept_pass_places_again_after_unfreezing_and_matches_stop() {
    let dir = transit_test_support::TestDir::created("kept-place-matches-stop");
    let mut k = keep(scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain), &dir.join("Autosave"), P);
    let idx = index(&k.root);
    let before = state(&k.e);
    let err = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap_err();
    assert!(matches!(&err, Refusal::NotPlaced(why) if why.contains("could not be copied")), "{err:?}");
    assert_eq!(state(&k.e), before, "a refused retry changes nothing");
    k.e.session_mut().track_mut(k.a).unwrap().freeze = None;
    let placed = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!((placed.tracks.as_slice(), placed.new_tracks.len()), ([k.a, k.m].as_slice(), 0));
    let mut sc = scene(&dir.join("Stop"), Cause::Nothing, Timing::Plain);
    stop(&mut sc);
    assert_eq!(picture(k.e.session(), k.a), picture(sc.e.session(), sc.a), "the audio as Stop places it");
    assert_eq!(picture(k.e.session(), k.m), picture(sc.e.session(), sc.m), "the MIDI as Stop places it");
    assert_eq!(k.e.session().track(k.a).unwrap().playlists.len(), 2, "the old clip stays as the previous take");
    assert_eq!(k.e.undo_label(), Some(STEP));
}

/// A looped pass with a count-in, a pickup, an empty lap and a note held at Stop, and a punched
/// pass, place again exactly as Stop places them: their end, pickups, laps and punch, and what
/// placement says.
#[test]
fn retry_preserves_end_pickups_punch_and_lap_gaps() {
    let dir = transit_test_support::TestDir::created("kept-place-looped");
    for timing in [Timing::Looped, Timing::Punched] {
        let tag = format!("{timing:?}");
        let mut k = unfrozen(&dir.join(&tag), timing);
        let idx = index(&k.root);
        let mark = k.e.message_pushes();
        place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
        let said: Vec<String> = k.e.messages_since(mark).iter().map(|m| neutral(m, &dir.join(&tag), "Takes")).collect();
        let mut sc = scene(&dir.join(&tag).join("Stop"), Cause::Nothing, timing);
        let stop_mark = sc.e.message_pushes();
        stop(&mut sc);
        let stop_said: Vec<String> = sc.e.messages_since(stop_mark).iter().map(|m| neutral(m, &dir.join(&tag), "Stop")).collect();
        let (kept_a, stop_a) = (picture(k.e.session(), k.a), picture(sc.e.session(), sc.a));
        assert_eq!(kept_a, stop_a, "{tag}");
        assert_eq!(picture(k.e.session(), k.m), picture(sc.e.session(), sc.m), "{tag}");
        assert_eq!(said, stop_said, "{tag}: what placement says");
        let clips = |t| k.e.session().track(t).unwrap().playlists.iter().flat_map(|p| p.clips.clone()).collect::<Vec<_>>();
        match timing {
            Timing::Looped => {
                assert!(kept_a.1.len() > 2, "laps on playlists of their own: {kept_a:?}");
                assert!(clips(k.m).iter().any(|c| c.start < 0), "the pickup played in the count-in is kept");
            }
            _ => {
                let new: Vec<_> = clips(k.a).into_iter().filter(|c| c.name == "A_01").collect();
                assert_eq!(new.iter().map(|c| (c.start, c.start + c.length)).collect::<Vec<_>>(), [(L / 4, 3 * L / 4)], "{tag}: punched");
            }
        }
    }
}

/// Held notes end at the Stop the kept pass recorded, not at its end: a pass kept with an earlier
/// Stop places the held note as Stop with that Stop does, and differently from Stop at its end.
#[test]
fn a_retry_ends_held_notes_at_the_retained_stop() {
    let dir = transit_test_support::TestDir::created("kept-place-held");
    let early = L - 1_000;
    let mut sc = scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain);
    held(&mut sc);
    sc.stop = early;
    let mut k = keep(sc, &dir.join("Autosave"), P);
    assert_eq!(index(&k.root).get(P).unwrap().complete[0].1.midi_stop, Some(early));
    k.e.session_mut().track_mut(k.a).unwrap().freeze = None;
    let idx = index(&k.root);
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let mut at_stop = scene(&dir.join("Stop"), Cause::Nothing, Timing::Plain);
    held(&mut at_stop);
    at_stop.stop = early;
    stop(&mut at_stop);
    let mut at_end = scene(&dir.join("End"), Cause::Nothing, Timing::Plain);
    held(&mut at_end);
    stop(&mut at_end);
    let kept = picture(k.e.session(), k.m);
    assert_eq!(kept, picture(at_stop.e.session(), at_stop.m), "held notes end at the retained Stop");
    assert_ne!(kept, picture(at_end.e.session(), at_end.m), "and not at the pass's end");
}

/// A retry that still cannot be placed (a track of the pass was deleted) is refused with its
/// reason and keeps everything: the document, its history, the kept folder, the original take
/// files and journal, and the offer.
#[test]
fn a_kept_pass_still_refused_keeps_everything() {
    let dir = transit_test_support::TestDir::created("kept-still-refused");
    let mut k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup::new(P));
    let idx = index(&k.root);
    let (before, folder, takes) = (state(&k.e), tree(&k.root), tree(&dir.join("Takes")));
    let err = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap_err();
    assert_eq!(err, Refusal::NotPlaced("an audio track it was recorded on was deleted".into()));
    assert_eq!(err.to_string(), "Recording kept but not placed: an audio track it was recorded on was deleted.");
    assert_eq!(state(&k.e), before);
    assert_eq!((tree(&k.root), tree(&dir.join("Takes"))), (folder, takes), "no file written or deleted");
    assert_eq!(standing(k.e.session(), P, &idx), Standing::Offered, "still offered");
}

/// The file that says where the parts of a take lie is damaged: the pass is not placed as if it had none, the reason
/// is said, and nothing changes.
#[test]
fn a_kept_pass_whose_parts_file_is_damaged_is_refused_with_the_reason() {
    let dir = transit_test_support::TestDir::created("kept-parts-damaged");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    let takes: Vec<_> = k.e.session().sources.iter().map(|s| PathBuf::from(&s.path)).filter(|p| p.is_file()).collect();
    assert!(!takes.is_empty());
    let parts: Vec<_> = takes.iter().map(|take| transit_model::parts_file::parts_file(take)).collect();
    parts.iter().for_each(|file| std::fs::write(file, b"{}\n").unwrap());
    let before = state(&k.e);
    let err = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap_err().to_string();
    assert!(err.starts_with("Recording kept but not placed: ") && err.ends_with(".parts could not be read: line 1 is damaged."), "{err}");
    assert_eq!(state(&k.e), before, "a refused retry changes nothing");
    parts.iter().for_each(|file| std::fs::remove_file(file).unwrap());
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
}

/// A retry that fails after its audio was placed (its MIDI clip does not land on a damaged track)
/// rolls everything back: no step, no source, no clip, and nothing said or counted during the
/// attempt survives (the lap note and its count included); the playlist copy it ran as a command is
/// not left in the command journal, and a tempo gesture in progress is not ended.
#[test]
fn a_failed_retry_adds_no_step_no_source_and_no_message() {
    let dir = transit_test_support::TestDir::created("kept-failed-retry");
    let mut sc = scene(&dir.join("Takes"), Cause::Nothing, Timing::Looped);
    // A last lap too short to be a take: placing the audio says so and counts it.
    write_take(&sc.takes[0].1, 3 * L + 100);
    sc.plan.end = Some(3 * L + 100);
    sc.stop = 3 * L + 100;
    sc.e.session_mut().track_mut(sc.m).unwrap().active_playlist = 9;
    let mut k = keep(sc, &dir.join("Autosave"), P);
    let idx = index(&k.root);
    // A tempo drag held when the attempt starts: a command run inside it would end the gesture.
    hold_tempo_gesture(&mut k.e, "tempo");
    let before = state(&k.e);
    let (sources, laps, logged) = (k.e.session().sources.len(), k.e.short_laps(), k.e.journal.len());
    let err = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap_err();
    assert_eq!(err, Refusal::NotPlaced("the MIDI clip could not be placed on M".into()));
    assert_eq!(state(&k.e), before, "document, history, messages, counts, journal and gesture as they were");
    assert_eq!((k.e.session().sources.len(), k.e.short_laps()), (sources, laps));
    // The attempt did reach the audio: the same pass on a sound track says the lap note, and the
    // playlist copy over the old clip runs as a command, which the journal logs.
    k.e.session_mut().track_mut(k.m).unwrap().active_playlist = 0;
    let mark = k.e.message_pushes();
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!(k.e.short_laps(), laps + 1, "{:?}", k.e.messages_since(mark));
    let ids: Vec<&str> = k.e.journal[logged..].iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["track.playlist_duplicate"]);
}

/// A placed pass leaves no entry tagged with it and its placed mark, in one step on top of the
/// history it found; entries of other recordings stay.
#[test]
fn a_retry_removes_every_member_and_records_the_pass_in_one_step() {
    let dir = transit_test_support::TestDir::created("kept-one-step");
    let mut k = unfrozen(&dir, Timing::Plain);
    let other = UnplacedTake::new("/rec/Other_01.wav".into(), "refused".into(), None, false);
    k.e.session_mut().unplaced_takes.push(other.clone());
    let idx = index(&k.root);
    assert_eq!(tagged(k.e.session(), P).len(), 2, "A's take and the journal");
    let (history, pushes) = (k.e.undo_history(), k.e.undo_pushes());
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let s = k.e.session();
    assert!(tagged(s, P).is_empty(), "every member removed");
    assert_eq!(s.placed_passes, [P]);
    assert!(s.unplaced_takes.contains(&other), "another recording's entry stays");
    let mut expected = history;
    expected.push(STEP.into());
    assert_eq!((k.e.undo_history(), k.e.undo_pushes()), (expected, pushes + 1));
    assert_eq!(standing(s, P, &idx), Standing::Placed);
}

/// Undo brings the pending pass back (its entries, no mark: offered again); redo places it again.
#[test]
fn undo_brings_the_kept_pass_back_and_redo_places_it() {
    let dir = transit_test_support::TestDir::created("kept-undo-redo");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    let pending = k.e.session().unplaced_takes.clone();
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let placed = k.e.session().clone();
    assert!(k.e.undo());
    assert_eq!(k.e.session().unplaced_takes, pending);
    assert!(k.e.session().placed_passes.is_empty());
    assert_eq!(standing(k.e.session(), P, &idx), Standing::Offered);
    assert!(k.e.redo());
    assert_eq!(k.e.session(), &placed);
    assert_eq!(standing(k.e.session(), P, &idx), Standing::Placed);
}

/// A placed pass is not offered: placing it again, on its tracks or on new ones, is rejected
/// before any change.
#[test]
fn placing_an_already_placed_pass_is_rejected() {
    let dir = transit_test_support::TestDir::created("kept-placed-twice");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let before = state(&k.e);
    for target in [Target::Again, Target::NewTracks] {
        let err = place(&mut k.e, &k.root, &idx, P, target).unwrap_err();
        assert_eq!(err, Refusal::NotAvailable(Standing::Placed));
        assert_eq!(err.to_string(), NOT_AVAILABLE);
        assert_eq!(state(&k.e), before);
    }
}

/// The retry is numbered from the session as it is now: a pass placed on the track after the
/// refusal takes the next number, and the retry the one after it.
#[test]
fn retry_numbers_from_current_session() {
    let dir = transit_test_support::TestDir::created("kept-numbers");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    let later = dir.join("Takes/Audio Files/A_02.wav");
    write_take(&later, L);
    let plan = Recording { rate: 48_000, end: Some(L), count_in: Some(0), ..Recording::new(0) };
    let ids = crate::io::place_recording_take(&mut k.e, &plan, vec![(k.a, later)], true);
    let number = |e: &Engine, id: transit_model::ClipId| e.session().all_clips().find(|c| c.id == id).unwrap().take;
    assert_eq!(number(&k.e, ids[0]), Some(2), "the old clip is take 1");
    let placed = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!(number(&k.e, placed.audio[0]), Some(3));
}

/// A member held in memory places although its take file is gone: the clip plays the source the
/// document holds.
#[test]
fn a_retry_places_from_a_resident_source_whose_file_is_gone() {
    let dir = transit_test_support::TestDir::created("kept-resident");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    let member = match idx.get(P).unwrap().complete[0].1.members[0].outcome {
        Outcome::Source { id, disk: false, .. } => id,
        other => panic!("a resident source: {other:?}"),
    };
    std::fs::remove_file(&k.plan.takes[0].path).unwrap();
    let placed = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let clip = k.e.session().all_clips().find(|c| c.id == placed.audio[0]).unwrap().clone();
    assert!(matches!(clip.content, transit_model::ClipContent::Audio { source, .. } if source == member));
}

/// A member played from its file is placed only while the file is there: once it is gone the
/// retry is refused as damaged, with no placed mark, no new track and no change.
#[test]
fn missing_disk_backing_refuses_without_marking_placed() {
    let dir = transit_test_support::TestDir::created("kept-disk");
    let mut k = refused(&dir.join("Takes"), &dir.join("Autosave"), Setup { disk: true, ..Setup::new(P) });
    let idx = index(&k.root);
    assert!(idx.get(P).unwrap().complete[0].1.members.iter().all(|m| matches!(m.outcome, Outcome::Source { disk: true, .. })));
    std::fs::remove_file(&k.plan.takes[0].path).unwrap();
    let before = state(&k.e);
    for target in [Target::Again, Target::NewTracks] {
        let err = place(&mut k.e, &k.root, &idx, P, target).unwrap_err();
        assert!(matches!(&err, Refusal::Damaged(d) if d.0.contains("A_01.wav")), "{err:?}");
        assert_eq!(err.to_string(), DAMAGED);
        assert_eq!(state(&k.e), before);
    }
    // The counterpart with its file: the same pass places on new tracks.
    let mut k = refused(&dir.join("Takes 2"), &dir.join("Autosave 2"), Setup { disk: true, ..Setup::new(P) });
    let idx = index(&k.root);
    place(&mut k.e, &k.root, &idx, P, Target::NewTracks).unwrap();
    assert_eq!(k.e.session().placed_passes, [P]);
}

/// A pass with a take that could not be read, or that produced nothing, is unavailable as a whole:
/// the retry is refused before any change, and the entry without a source stays.
#[test]
fn unresolved_audio_member_refuses_entire_kept_pass() {
    let dir = transit_test_support::TestDir::created("kept-unresolved");
    for (n, extra) in [(1, Extra::Undecodable), (2, Extra::Empty)] {
        let mut k = refused(&dir.join(format!("Takes {n}")), &dir.join(format!("Autosave {n}")), Setup { extra, ..Setup::new(P) });
        let idx = index(&k.root);
        let before = state(&k.e);
        for target in [Target::Again, Target::NewTracks] {
            let err = place(&mut k.e, &k.root, &idx, P, target).unwrap_err();
            assert_eq!(err, Refusal::NotAvailable(Standing::Unavailable), "case {n}");
            assert_eq!(err.to_string(), DAMAGED);
            assert_eq!(state(&k.e), before, "case {n}");
        }
        if extra == Extra::Undecodable {
            assert!(
                k.e.session().unplaced_takes.iter().any(|u| matches!(u, UnplacedTake::File { source: None, path, .. } if path.ends_with("C_01.wav")))
            );
        }
    }
}

/// Undoing the Record step of a refused pass takes its audio membership away: a mixed or an
/// audio-only pass is then not offered, never in parts. The kept snapshot, opened, offers the
/// whole pass again and places it.
#[test]
fn an_undone_record_step_offers_no_partial_pass_and_the_snapshot_reopens_it() {
    let dir = transit_test_support::TestDir::created("kept-undone-record");
    for audio_only in [false, true] {
        let tag = if audio_only { "audio" } else { "mixed" };
        let mut sc = scene(&dir.join(format!("Takes {tag}")), Cause::Frozen, Timing::Plain);
        if audio_only {
            sc.plan.midi_journal = None;
            sc.events.clear();
        }
        let mut k = keep(sc, &dir.join(format!("Autosave {tag}")), P);
        let idx = index(&k.root);
        assert!(k.e.undo());
        assert_eq!(standing(k.e.session(), P, &idx), Standing::NotListed, "{tag}");
        let before = state(&k.e);
        assert_eq!(place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap_err(), Refusal::NotAvailable(Standing::NotListed));
        assert_eq!(state(&k.e), before);
        let mut e = Engine::default();
        crate::kept_pass::open_retained(&mut e, &k.folder).unwrap();
        assert_eq!(standing(e.session(), P, &idx), Standing::Offered, "{tag}: the snapshot holds the whole pass");
        e.session_mut().track_mut(k.a).unwrap().freeze = None;
        let placed = place(&mut e, &k.root, &idx, P, Target::Again).unwrap();
        assert_eq!((placed.audio.len(), placed.midi.is_empty()), (1, audio_only), "{tag}");
    }
}

/// The kept folder's journal is a copy of the original pending journal, byte for byte, and its
/// events are the original's; the original stays listed and untouched until the pass is placed,
/// and placing it leaves the original file as it was.
#[test]
fn owned_journal_matches_original_pending_pass() {
    let dir = transit_test_support::TestDir::created("kept-owned-journal");
    let mut k = unfrozen(&dir, Timing::Looped);
    let idx = index(&k.root);
    let original = std::fs::read(&k.journal).unwrap();
    let name = idx.get(P).unwrap().complete[0].1.journal.clone().unwrap();
    assert_eq!(std::fs::read(k.folder.join(&name)).unwrap(), original);
    let valid = crate::kept_pass::check::validate(&k.root, &k.folder, P, k.e.session()).unwrap();
    assert_eq!(valid.events, crate::midi_journal::read(&k.journal).unwrap().events());
    let listed = k.journal.display().to_string();
    assert!(tagged(k.e.session(), P).iter().any(|u| matches!(u, UnplacedTake::File { path, source: None, .. } if *path == listed)));
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!(std::fs::read(&k.journal).unwrap(), original, "the original is not touched");
}

/// Two passes whose take files share names, kept in one document, place apart: placing one
/// removes only its own entries and adds no source; the other stays offered and places after it.
#[test]
fn same_filename_different_passes_do_not_alias() {
    let dir = transit_test_support::TestDir::created("kept-place-alias");
    let root = dir.join("Autosave");
    let first = keep(scene(&dir.join("Takes 1"), Cause::Frozen, Timing::Plain), &root, P);
    let mut second = scene(&dir.join("Takes 2"), Cause::Frozen, Timing::Plain);
    second.e = first.e;
    let mut k = keep(second, &root, Q);
    k.e.session_mut().track_mut(k.a).unwrap().freeze = None;
    let idx = index(&root);
    let (sources, q_entries) = (k.e.session().sources.len(), tagged(k.e.session(), Q));
    place(&mut k.e, &root, &idx, P, Target::Again).unwrap();
    assert_eq!(k.e.session().sources.len(), sources, "no source added");
    assert_eq!(tagged(k.e.session(), Q), q_entries, "the other pass's entries stay");
    assert_eq!(standing(k.e.session(), Q, &idx), Standing::Offered);
    place(&mut k.e, &root, &idx, Q, Target::Again).unwrap();
    assert_eq!(k.e.session().placed_passes, [P, Q]);
}

/// A pass kept in an untitled session and saved with Save As places again from the reopened
/// copy, with no source added.
#[test]
fn untitled_and_save_as_keep_pass_identity() {
    let dir = transit_test_support::TestDir::created("kept-place-untitled");
    let mut k = unfrozen(&dir, Timing::Plain);
    let song = dir.join("Song/Song.transit");
    crate::io::save_session(&mut k.e, &song.to_string_lossy()).unwrap();
    let mut e = Engine::default();
    crate::io::open_session(&mut e, &song.to_string_lossy()).unwrap();
    let idx = index(&k.root);
    assert_eq!(standing(e.session(), P, &idx), Standing::Offered);
    let sources = e.session().sources.len();
    place(&mut e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!(e.session().sources.len(), sources);
}

/// A save relocates the pass's in-memory takes; the retry places the same sources, adding none.
#[test]
fn save_relocation_keeps_audio_retryable() {
    let dir = transit_test_support::TestDir::created("kept-place-relocation");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    crate::io::save_session(&mut k.e, &dir.join("Song/Song.transit").to_string_lossy()).unwrap();
    let sources = k.e.session().sources.len();
    let member = match idx.get(P).unwrap().complete[0].1.members[0].outcome {
        Outcome::Source { id, .. } => id,
        other => panic!("{other:?}"),
    };
    let placed = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!(k.e.session().sources.len(), sources);
    let clip = k.e.session().all_clips().find(|c| c.id == placed.audio[0]).unwrap().clone();
    assert!(matches!(clip.content, transit_model::ClipContent::Audio { source, .. } if source == member));
}

/// Place, save, undo, a new edit (the redo branch is gone), save and reopen: the pass is pending
/// again in the file and its kept material still places it.
#[test]
fn save_then_undo_branch_and_reopen_keeps_retry_material() {
    let dir = transit_test_support::TestDir::created("kept-undo-branch");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    let song = dir.join("Song/Song.transit").to_string_lossy().into_owned();
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    crate::io::save_session(&mut k.e, &song).unwrap();
    assert!(k.e.undo());
    k.e.execute("track.new", &json!({"name": "Later"})).unwrap();
    assert_eq!(k.e.redo_label(), None, "the branch is gone");
    crate::io::save_session(&mut k.e, &song).unwrap();
    let folder = tree(&k.root);
    let mut e = Engine::default();
    crate::io::open_session(&mut e, &song).unwrap();
    assert_eq!(standing(e.session(), P, &idx), Standing::Offered);
    place(&mut e, &k.root, &idx, P, Target::Again).unwrap();
    assert_eq!(tree(&k.root), folder, "the kept folder as it was");
}

/// A save that fails releases nothing: the kept folder is as it was and the pass still places.
#[test]
fn failed_save_never_releases_kept_material() {
    let dir = transit_test_support::TestDir::created("kept-failed-save");
    let mut k = unfrozen(&dir, Timing::Plain);
    let idx = index(&k.root);
    let folder = tree(&k.root);
    let blocker = dir.join("Blocker");
    std::fs::write(&blocker, b"a file where the session folder would go").unwrap();
    assert!(crate::io::save_session(&mut k.e, &blocker.join("Song/Song.transit").to_string_lossy()).is_err());
    assert_eq!(tree(&k.root), folder);
    assert_eq!(standing(k.e.session(), P, &idx), Standing::Offered);
    place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
}

/// A pass punched in while playing with sustain held from before its latch, refused because A was
/// frozen and kept, places again once A is unfrozen with the pedal down at its first tick, as Stop
/// would have placed it: the folder's journal keeps the live controller snapshot (ADR 0069 section
/// 4.3, S1) and placement reads it. Base: no pedal (the kept placement passed no snapshot).
/// Control: `held` emptied in `kept_pass_place::transact`.
#[test]
fn a_kept_punch_in_places_again_with_the_pedal_held_at_its_latch() {
    use crate::midi_journal::{Writer, read};
    use crate::midi_take::{Held, Msg};
    use transit_midi::{CtrlEvent, CtrlKind};
    let dir = transit_test_support::TestDir::created("kept-place-punch-state");
    let mut sc = scene(&dir.join("Takes"), Cause::Frozen, Timing::Plain);
    sc.plan.punch_in = true;
    // The scene's journal again, with the plan's punch_in and the snapshot line before its records.
    let mut journal = read(&sc.journal).unwrap();
    journal.header.punch_in = true;
    std::fs::remove_file(&sc.journal).unwrap();
    let mut w = Writer::new(sc.journal.clone());
    w.snapshot(&journal.header, &[Held { track: sc.m, channel: 0, msg: Msg::Cc { cc: 64, value: 127 }, order: 1 }]).unwrap();
    w.append(&journal.header, &journal.records, journal.records.len()).unwrap();
    w.flush().unwrap();
    let mut k = keep(sc, &dir.join("Autosave"), P);
    k.e.session_mut().track_mut(k.a).unwrap().freeze = None;
    let idx = index(&k.root);
    let placed = place(&mut k.e, &k.root, &idx, P, Target::Again).unwrap();
    let clip = k.e.session().find_clip(placed.midi[0]).unwrap().1;
    let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
    let first: Vec<CtrlEvent> = sequence.ctrls.iter().filter(|c| c.tick == 0).copied().collect();
    assert_eq!(first, vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(64), value: 127 }], "{:?}", sequence.ctrls);
}
