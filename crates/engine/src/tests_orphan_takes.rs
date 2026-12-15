//! ADR 0073 amendment 2026-12-13, 4.6 (discovery and preservation when the plan is absent):
//! recovery finds the interrupted recorder-owned take files (those carrying the take-origin chunk)
//! in the recording folders it trusts that nothing accounts for (not a source, not listed, not
//! named by the plan), whether the plan is there or not. A file of the pass being recovered (its
//! descriptor names the plan's pass) is listed unplaced, tagged with that pass, never retried on
//! open; any other is kept where it is, attached to nothing, and said with its full path. An
//! ordinary WAV is never taken for one; nothing found is repaired, moved or deleted, and the
//! autosave's cleanup leaves the recording folders alone.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::io::Take;
use crate::take_placement::ResolvedPlacement;
use serde_json::json;
use transit_audio_io::take_origin::{self, TakeOrigin, flags};
use transit_model::{PassId, TrackId};

const LATCH: i64 = 48_000;

struct Rig {
    dir: transit_test_support::TestDir,
    root: PathBuf,
    e: Engine,
    vox: TrackId,
    takes: PathBuf,
}

fn rig(tag: &str) -> Rig {
    let dir = transit_test_support::TestDir::new(&format!("orphan-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    Rig { dir, root, e, vox, takes }
}

fn samples(frames: usize) -> Vec<u8> {
    (0..frames).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect()
}

/// A take file as a crash leaves it: the header written at 0 frames carrying `payload`, then
/// `frames` mono frames.
fn chunked(path: &Path, payload: &[u8; take_origin::PAYLOAD_LEN], frames: usize) -> Vec<u8> {
    let bytes = [take_origin::wav_float_header(1, 48_000, 0, payload).unwrap(), samples(frames)].concat();
    std::fs::write(path, &bytes).unwrap();
    bytes
}

fn origin(pass: PassId, member: u32, track: TrackId) -> TakeOrigin {
    TakeOrigin {
        flags: flags::FINALIZED,
        pass: pass.bits().to_le_bytes(),
        member,
        session_rate: 48_000,
        latch: LATCH,
        lead_frames: 1_000,
        transport: 1,
        latch_output_frame: 4_096,
        track: track.0,
        file_rate: 48_000,
    }
}

/// The path recovery says, as people read it.
fn shown(path: &Path) -> String {
    crate::take_origin::unplaced_text(&crate::file_access::plain(std::fs::canonicalize(path).unwrap()))
}

/// Recover the one leftover under `root` into a new engine.
fn recovered(root: &Path) -> (Engine, Leftover, Recovery) {
    let mut left = leftovers(root);
    assert_eq!(left.len(), 1, "one leftover");
    let left = left.remove(0);
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    (r, left, rec)
}

fn audio_clips(e: &Engine) -> Vec<(i64, i64)> {
    e.session()
        .tracks
        .iter()
        .flat_map(|t| t.clips().iter())
        .filter(|c| matches!(c.content, transit_model::ClipContent::Audio { .. }))
        .map(|c| (c.start, c.length))
        .collect()
}

/// No plan at all (the crash came before it was written, or it is gone): the interrupted file is
/// found anyway, kept where it is, attached to nothing and said with its full path; a pending
/// descriptor too; an ordinary WAV beside them is not one. Recovering and discarding the leftover
/// leaves every file as it was.
#[test]
fn with_no_plan_an_interrupted_take_is_kept_in_place_and_said_with_its_path() {
    let Rig { dir, root, e, vox, takes } = rig("no-plan");
    let verified = takes.join("Vox_01.wav");
    let pending = takes.join("Vox_02.wav");
    let ordinary = takes.join("Import.wav");
    let v = chunked(&verified, &origin(PassId::from_bits(7), 0, vox).encode(), 2_000);
    let p = chunked(&pending, &take_origin::pending(), 300);
    let o = [transit_audio_io::wav_float_header(1, 48_000, 100).unwrap(), samples(100)].concat();
    std::fs::write(&ordinary, &o).unwrap();
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, None);
    drop(w);
    let (r, left, rec) = recovered(&root);
    assert!(rec.refused.is_none());
    assert!(audio_clips(&r).is_empty(), "nothing placed without a trustworthy destination");
    assert!(r.session().unplaced_takes.is_empty(), "the session is not established by the folder: nothing attached");
    let said = r.messages_since(0);
    assert!(said.contains(&shown(&verified)), "said with its path: {said:?}");
    assert!(said.contains(&shown(&pending)), "a pending descriptor too: {said:?}");
    assert!(!said.iter().any(|m| m.contains("Import.wav")), "an ordinary WAV is not an interrupted take: {said:?}");
    discard(&left);
    assert!(leftovers(&root).is_empty());
    assert_eq!(std::fs::read(&verified).unwrap(), v, "kept, unrepaired, after the cleanup");
    assert_eq!(std::fs::read(&pending).unwrap(), p);
    assert_eq!(std::fs::read(&ordinary).unwrap(), o);
    drop(dir);
}

/// Beside a plan: the plan's take is placed as before; an interrupted take of another pass is
/// kept where it is and said, never attached to this session; one of the pass being recovered
/// that the plan does not name is listed unplaced as that pass's, never retried on open.
#[test]
fn beside_a_plan_another_pass_is_said_and_the_recovered_pass_is_listed_tagged() {
    let Rig { dir, root, e, vox, takes } = rig("plan");
    let pass = PassId::from_bits(0x5eed);
    let planned = takes.join("Vox_03.wav");
    std::fs::write(&planned, [transit_audio_io::wav_float_header(1, 48_000, 4_800).unwrap(), samples(4_800)].concat()).unwrap();
    let other = takes.join("Vox_01.wav");
    let own = takes.join("Vox_02.wav");
    let o = chunked(&other, &origin(PassId::from_bits(0xbeef), 0, vox).encode(), 1_500);
    let m = chunked(&own, &origin(pass, 1, vox).encode(), 1_200);
    let mut take = Take::new(vox, planned.clone(), 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    let plan = Recording { takes: vec![take], rate: 48_000, count_in: Some(0), pass_id: Some(pass), ..Recording::new(LATCH) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let (r, left, rec) = recovered(&root);
    assert!(rec.refused.is_none(), "{rec:?}");
    assert_eq!(audio_clips(&r), vec![(LATCH, 4_800)], "the plan's take placed as before, nothing else");
    let listed: Vec<_> = r.session().unplaced_takes.iter().collect();
    assert_eq!(listed.len(), 1, "only the recovered pass's own file is listed: {listed:?}");
    let entry = listed[0];
    assert_eq!(entry.pass(), Some(pass));
    assert!(!entry.retry_on_open(), "never placed automatically on open");
    assert_eq!(entry.member(), None, "the plan does not name it: no member claimed");
    let transit_model::UnplacedTake::File { path, .. } = entry else { panic!("{entry:?}") };
    assert_eq!(std::fs::canonicalize(path).unwrap(), std::fs::canonicalize(&own).unwrap());
    let said = r.messages_since(0);
    assert!(said.contains(&shown(&other)), "another pass's file said with its path: {said:?}");
    assert!(said.contains(&shown(&own)), "the listed file said with its path: {said:?}");
    assert!(!said.iter().any(|m| m.contains("Vox_03.wav")), "the plan's take is not an orphan: {said:?}");
    discard(&left);
    assert_eq!(std::fs::read(&other).unwrap(), o);
    assert_eq!(std::fs::read(&own).unwrap(), m);
    drop(dir);
}

/// A file the document already accounts for, as a source or as a listed unplaced take, is not
/// found again: no second listing, nothing said.
#[test]
fn files_the_document_accounts_for_are_not_found_again() {
    let Rig { dir, root, mut e, vox, takes } = rig("accounted");
    let sourced = takes.join("Vox_01.wav");
    let listed = takes.join("Vox_02.wav");
    chunked(&sourced, &origin(PassId::from_bits(1), 0, vox).encode(), 800);
    chunked(&listed, &origin(PassId::from_bits(2), 0, vox).encode(), 900);
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 800]] };
    let s = e.session_mut();
    crate::io::add_source(s, "Vox_01", buf, Some(&sourced.to_string_lossy()), transit_audio_io::FileFormat::Wav);
    s.sources.last_mut().unwrap().unsaved = false;
    s.unplaced_takes.push(transit_model::UnplacedTake::new(listed.to_string_lossy().into_owned(), "kept".into(), None, false));
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, None);
    drop(w);
    let (r, _left, _rec) = recovered(&root);
    assert_eq!(r.session().unplaced_takes.len(), 1, "the listing as it was: {:?}", r.session().unplaced_takes);
    let said = r.messages_since(0);
    assert!(!said.iter().any(|m| m.contains("Vox_01.wav") || m.contains("Vox_02.wav")), "{said:?}");
    drop(dir);
}

/// Item 3's row (ii) of the crash enumeration (ADR 0073 amendment 2026-12-13, test 8.1: "for an
/// unplaced or refused result assert ... continued discoverability after cleanup and reopen"; 8.6),
/// reproduced as open evidence. A take its plan names whose header was cut (the writer's creation
/// header not wholly on disk: it holds nothing recorded) is reported once, only in
/// `Recovery::missing`; an interrupted take of another pass (verified descriptor, 1,500 frames of
/// audio) is said once with its path and listed nowhere (4.6: attached to nothing). After the
/// leftover is discarded nothing names either again: the saved document reopened lists neither and
/// says nothing of them, and no leftover remains for a later recovery to find them by (a never-saved
/// session has only that). Both files stay on disk unchanged. What is at stake for the other pass's
/// file is "nothing ends silently": its audio is kept, but after one message nothing in transit
/// leads to it.
#[test]
fn a_cut_take_header_and_another_passs_file_are_named_once_and_after_cleanup_and_reopen_nothing_lists_them() {
    let Rig { dir, root, e, vox, takes } = rig("after-reopen");
    let pass = PassId::from_bits(0x5eed);
    let cut = takes.join("Vox_02.wav");
    let header = take_origin::wav_float_header(1, 48_000, 0, &origin(pass, 0, vox).encode()).unwrap();
    let c = header[..header.len() / 2].to_vec();
    std::fs::write(&cut, &c).unwrap();
    let other = takes.join("Vox_01.wav");
    let o = chunked(&other, &origin(PassId::from_bits(0xbeef), 0, vox).encode(), 1_500);
    let mut take = Take::new(vox, cut.clone(), 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    let plan = Recording { takes: vec![take], rate: 48_000, count_in: Some(0), pass_id: Some(pass), ..Recording::new(LATCH) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan));
    drop(w);
    let (mut r, left, rec) = recovered(&root);
    let mentions = |s: &str, name: &str| s.contains(name);
    let said = r.messages_since(0).to_vec();
    assert!(audio_clips(&r).is_empty(), "nothing placed: {said:?}");
    assert_eq!(rec.missing.iter().filter(|m| mentions(m, &cut.display().to_string())).count(), 1, "the cut take reported once in missing: {rec:?}");
    assert!(!said.iter().any(|m| mentions(m, "Vox_02.wav")), "the cut take is not said: {said:?}");
    assert_eq!(said.iter().filter(|m| **m == shown(&other)).count(), 1, "the other pass's file said once with its path: {said:?}");
    assert!(r.session().unplaced_takes.is_empty(), "neither is listed: {:?}", r.session().unplaced_takes);
    // Cleanup, then reopen: the recovered document saved, the leftover discarded, the file opened.
    let song = dir.join("Song");
    std::fs::create_dir_all(&song).unwrap();
    let file = song.join("Song.transit");
    r.execute("session.save", &json!({"path": file.to_string_lossy()})).unwrap();
    discard(&left);
    assert!(leftovers(&root).is_empty(), "no leftover remains for a later recovery to search from");
    let mut again = Engine::default();
    again.execute("session.open", &json!({"path": file.to_string_lossy()})).unwrap();
    let named = |m: &str| mentions(m, "Vox_01.wav") || mentions(m, "Vox_02.wav");
    let listed: Vec<String> = again.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
    assert!(!listed.iter().any(|u| named(u)), "OPEN (row ii): after reopen nothing lists either file: {listed:?}");
    let said_again = again.messages_since(0).to_vec();
    assert!(!said_again.iter().any(|m| named(m)), "OPEN (row ii): after reopen nothing says either file: {said_again:?}");
    assert_eq!(std::fs::read(&other).unwrap(), o, "the other pass's audio is still on disk, unchanged");
    assert_eq!(std::fs::read(&cut).unwrap(), c, "the cut file too");
    drop(dir);
}
