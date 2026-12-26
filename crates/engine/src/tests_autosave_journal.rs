//! A pass's MIDI journal that crash recovery cannot use (#25): the journal is never deleted or
//! rewritten, and the pass is never placed with its MIDI silently gone. Its readable audio is
//! listed as unplaced takes with the reason; takes rejected during repair are reported as missing.
//! The leftover still offers the pass, naming its journal.
//! A plan naming no journal, or a journal in which no MIDI events survived, still places audio.

use super::*;
use crate::io::Take;
use serde_json::json;
use transit_model::TrackId;

/// A pass on an audio track and a MIDI track of a fresh session, autosaved with a take file of
/// 480 frames and a plan naming `journal` (made by `make`, from the folder the session records
/// into), left behind by a crash.
struct Pass {
    dir: transit_test_support::TestDir,
    root: PathBuf,
    audio: TrackId,
    midi: TrackId,
    take: PathBuf,
    journal: PathBuf,
    left: Leftover,
}

fn folder(name: &str) -> transit_test_support::TestDir {
    let dir = transit_test_support::TestDir::new(&format!("scratch-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn pass(name: &str, make: impl FnOnce(&Path, TrackId) -> PathBuf) -> Pass {
    let dir = folder(name);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = |e: &mut Engine, args| TrackId(e.execute("track.new", &args).unwrap()["tracks"][0].as_u64().unwrap());
    let audio = track(&mut e, json!({"name": "Vox", "format": "mono"}));
    let midi = track(&mut e, json!({"kind": "midi", "name": "Keys"}));
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let take = takes.join("Vox_01.wav");
    let frames: Vec<u8> = (0..480).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
    std::fs::write(&take, [transit_audio_io::wav_float_header(1, 48_000, 100).unwrap(), frames].concat()).unwrap();
    let journal = make(&takes, midi);
    let plan =
        Recording { takes: vec![Take::new(audio, take.clone(), 1)], midi_journal: Some(journal.clone()), rate: 48_000, ..Recording::new(48_000) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1);
    Pass { dir, root, audio, midi, take, journal, left: left.remove(0) }
}

/// A journal of one note on `track`, as the recorder writes it.
fn note_journal(path: &Path, track: TrackId) {
    use crate::midi_journal::{Header, Latch, Record, Writer};
    let latch = Latch { output_frame: 0, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let mut w = Writer::new(path.to_path_buf());
    let on = Record {
        frame: 100,
        track,
        channel: 0,
        approximate: false,
        msg: crate::midi_take::Msg::NoteOn { pitch: 60, velocity: 90 },
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
    };
    let off = Record { frame: 4_900, msg: crate::midi_take::Msg::NoteOff { pitch: 60, velocity: 0 }, ..on };
    w.append(&Header::new(latch, &Recording::new(48_000), None, vec![track]), &[on, off], 2).unwrap();
    w.flush().unwrap();
}

fn clips(e: &Engine, t: TrackId) -> usize {
    e.session().track(t).unwrap().clips().len()
}

/// What the status line adds after the journal's reason for a pass kept for its journal.
const STATUS_TAIL: &str = ". Its take files remain in Audio Files";

/// What the warning and each unplaced take's reason add after the journal's reason.
const GUIDANCE: &str = ". Take files remain in Audio Files. Restore journal access and retry recovery to place the pass, \
                        or import the audio by hand. Readable takes are listed as unplaced; unreadable takes are reported as missing";

/// Recover `p` into a fresh engine, and check the pass was kept whole and unplaced: neither kind
/// placed, the take listed as an unplaced take with the reason and the guidance, the reason naming
/// the journal and saying `why`, the status form short, the warning carrying the guidance, and the
/// leftover still offering the pass by its journal. Returns the reason with the guidance.
fn kept_unplaced(p: &Pass, why: &str) -> String {
    let mut r = Engine::default();
    let rec = recover(&mut r, &p.left).unwrap();
    let status = rec.refused.clone().unwrap_or_else(|| panic!("the pass was placed: {rec:?}"));
    let journal_why = status.strip_suffix(STATUS_TAIL).unwrap_or_else(|| panic!("the status form is short: {status}"));
    assert!(journal_why.contains("MIDI journal") && journal_why.contains(why), "{status}");
    assert!(journal_why.contains(&p.journal.display().to_string()), "the reason names the journal: {status}");
    let reason = format!("{journal_why}{GUIDANCE}");
    assert!(r.messages_since(0).iter().any(|m| *m == format!("Recording kept but not placed: {reason}.")), "the warning carries the guidance");
    assert_eq!((clips(&r, p.audio), clips(&r, p.midi)), (0, 0), "the audio is not placed without its MIDI");
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert!(listed.iter().any(|u| u.contains("Vox_01.wav")), "the take is listed: {listed:?}");
    assert!(listed.iter().any(|u| u.contains("Vox_01.wav") && u.contains(&reason)), "the take carries the full reason: {listed:?}");
    assert!(p.take.is_file());
    let offered = leftovers(&p.root);
    assert_eq!(offered.len(), 1, "the leftover still offers the pass");
    assert_eq!((offered[0].recording, offered[0].midi_journal.as_deref()), (true, Some(p.journal.as_path())), "{:?}", offered[0]);
    assert!(offered[0].dir.join(RECORDING).is_file(), "the pass's plan is kept");
    reason
}

#[test]
fn a_malformed_journal_is_kept_byte_for_byte_and_its_pass_is_not_placed_without_it() {
    let p = pass("journal-malformed", |takes, _| {
        let j = takes.join("Song_1.midijournal");
        std::fs::write(&j, b"{\"version\":1,\"output_fr").unwrap();
        j
    });
    kept_unplaced(&p, "could not be read");
    assert_eq!(std::fs::read(&p.journal).unwrap(), b"{\"version\":1,\"output_fr", "the journal is kept as it was");
    let _ = std::fs::remove_dir_all(&p.dir);
}

#[test]
fn an_empty_journal_file_is_kept_and_its_pass_is_not_placed_without_it() {
    let p = pass("journal-empty-file", |takes, _| {
        let j = takes.join("Song_1.midijournal");
        std::fs::write(&j, b"").unwrap();
        j
    });
    kept_unplaced(&p, "could not be read");
    assert_eq!(std::fs::read(&p.journal).unwrap(), b"", "the journal is kept as it was");
    let _ = std::fs::remove_dir_all(&p.dir);
}

#[test]
fn a_missing_journal_keeps_its_pass_unplaced_and_offered() {
    let p = pass("journal-missing", |takes, _| takes.join("Song_1.midijournal"));
    assert_eq!(p.left.midi_journal.as_deref(), Some(p.journal.as_path()), "the offer names the journal the plan names");
    kept_unplaced(&p, "is missing");
    assert!(!p.journal.exists());
    let _ = std::fs::remove_dir_all(&p.dir);
}

#[test]
fn a_journal_outside_the_recording_folders_is_neither_read_nor_touched_and_its_pass_is_not_placed() {
    let p = pass("journal-untrusted", |takes, midi| {
        // A whole journal, so a read of it would place MIDI.
        let j = takes.parent().unwrap().parent().unwrap().parent().unwrap().join("Elsewhere/Song_1.midijournal");
        std::fs::create_dir_all(j.parent().unwrap()).unwrap();
        note_journal(&j, midi);
        j
    });
    let before = std::fs::read(&p.journal).unwrap();
    let reason = kept_unplaced(&p, "not in a folder transit records into");
    assert!(reason.contains("not used"), "{reason}");
    assert_eq!(std::fs::read(&p.journal).unwrap(), before, "untouched");
    let mut r = Engine::default();
    recover(&mut r, &p.left).unwrap();
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    // Listed entries read "<path> (<reason>)": the take's reason names the journal, no entry is it.
    let shown = p.journal.display().to_string();
    assert!(!listed.iter().any(|u| u.starts_with(&shown)), "an untrusted path is not listed as the pass's journal: {listed:?}");
    let _ = std::fs::remove_dir_all(&p.dir);
}

/// A journal recovery cannot open: held open without sharing (Windows), or without permissions
/// (Unix). Kept as it is, and the pass waits for a recovery that can open it.
#[test]
fn a_journal_that_cannot_be_opened_is_kept_and_its_pass_is_not_placed_without_it() {
    let p = pass("journal-unreadable", |takes, midi| {
        let j = takes.join("Song_1.midijournal");
        note_journal(&j, midi);
        j
    });
    let before = std::fs::read(&p.journal).unwrap();
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(&p.journal).unwrap()
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p.journal, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    assert!(std::fs::File::open(&p.journal).is_err(), "precondition: the journal cannot be opened");
    kept_unplaced(&p, "could not be opened");
    #[cfg(windows)]
    drop(held);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p.journal, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert_eq!(std::fs::read(&p.journal).unwrap(), before, "the journal is kept as it was");
    let _ = std::fs::remove_dir_all(&p.dir);
}

/// A journal cut off by the crash still recovers what it holds (the reader keeps the complete
/// records): the pass is placed, and recovery leaves the journal file as it was.
#[test]
fn a_truncated_journal_places_its_complete_records_with_the_audio_and_is_left_as_it_was() {
    let p = pass("journal-truncated", |takes, midi| {
        let j = takes.join("Song_1.midijournal");
        note_journal(&j, midi);
        let text = std::fs::read(&j).unwrap();
        std::fs::write(&j, &text[..text.len() - 9]).unwrap();
        j
    });
    let before = std::fs::read(&p.journal).unwrap();
    let mut r = Engine::default();
    let rec = recover(&mut r, &p.left).unwrap();
    assert_eq!(rec.refused, None);
    assert_eq!(rec.midi.unwrap().clips.len(), 1, "the note-on before the cut is recovered");
    assert_eq!(clips(&r, p.audio), 1, "the audio is placed with it");
    assert_eq!(std::fs::read(&p.journal).unwrap(), before);
    let _ = std::fs::remove_dir_all(&p.dir);
}

/// A journal holding only its header has no surviving MIDI events. It places the audio,
/// as a plan without a journal does; it cannot tell whether MIDI was played before the crash.
#[test]
fn a_journal_with_no_surviving_events_still_places_the_audio() {
    let p = pass("journal-header-only", |takes, midi| {
        use crate::midi_journal::{Header, Latch, Writer};
        let j = takes.join("Song_1.midijournal");
        let latch = Latch { output_frame: 0, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
        let mut w = Writer::new(j.clone());
        w.append(&Header::new(latch, &Recording::new(48_000), None, vec![midi]), &[], 0).unwrap();
        w.flush().unwrap();
        j
    });
    let mut r = Engine::default();
    let rec = recover(&mut r, &p.left).unwrap();
    assert_eq!(rec.refused, None);
    assert_eq!((clips(&r, p.audio), clips(&r, p.midi)), (1, 0));
    assert!(rec.midi.unwrap().clips.is_empty());
    let _ = std::fs::remove_dir_all(&p.dir);
}

#[test]
fn a_kept_pass_lists_readable_takes_and_reports_takes_rejected_during_repair_as_missing() {
    let p = pass("journal-missing-damaged-take", |takes, _| takes.join("Song_1.midijournal"));
    let damaged = p.take.with_file_name("Vox_02.wav");
    std::fs::write(&damaged, b"damaged take").unwrap();
    let mut plan = plan_of(&p.left.dir).unwrap();
    plan.takes.push(Take::new(p.audio, damaged.clone(), 1));
    std::fs::write(p.left.dir.join(RECORDING), serde_json::to_vec(&plan).unwrap()).unwrap();

    let mut r = Engine::default();
    let rec = recover(&mut r, &p.left).unwrap();
    let status = rec.refused.as_deref().unwrap();
    assert!(status.contains("its MIDI journal is missing") && status.ends_with(STATUS_TAIL), "{status}");
    let reason = &format!("{}{GUIDANCE}", status.strip_suffix(STATUS_TAIL).unwrap());
    assert!(reason.contains("Readable takes are listed as unplaced; unreadable takes are reported as missing"));
    assert_eq!(rec.missing, vec![format!("{}: not a take transit recorded", damaged.display())]);
    let listed: Vec<String> = r.session().unplaced_takes.iter().map(ToString::to_string).collect();
    assert_eq!(listed.len(), 1, "only the readable take is listed: {listed:?}");
    assert!(listed[0].contains("Vox_01.wav") && listed[0].contains(reason));
    assert!(!listed.iter().any(|u| u.contains("Vox_02.wav")));
    assert_eq!((clips(&r, p.audio), clips(&r, p.midi)), (0, 0));
    assert_eq!(std::fs::read(&damaged).unwrap(), b"damaged take");
    assert!(p.take.is_file() && p.left.dir.join(RECORDING).is_file());
    assert_eq!(leftovers(&p.root).len(), 1);
}
