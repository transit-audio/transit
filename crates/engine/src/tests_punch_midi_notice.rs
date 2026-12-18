//! The interrupted MIDI punch (open row (iv); the openrow ruling a, approved by the maintainer
//! 2026-12-15): a punch whose prepared plan expects MIDI and names no journal, with no journal
//! found by its identity, leaves on disk exactly what a punch that latched with notes, one that
//! latched with none and one that never latched leave. Recovery says one notice for a MIDI-only
//! pass, claiming neither that recording started nor that notes were lost, and refuses a mixed
//! pass whole (ADR 0073 part 7.8). A pass started from stop with a count-in says nothing (ADR 0039
//! O.5.3; the from-stop window is a separate issue).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::io::Take;
use crate::take_placement::ResolvedPlacement;
use serde_json::json;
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
    let dir = transit_test_support::TestDir::new(&format!("punch-notice-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    Rig { dir, root, e, vox, takes }
}

/// The prepared plan of a pass expecting MIDI and naming no journal: a punch, or a start from stop
/// with a count-in.
fn plan(punch_in: bool, count_in: i64, takes: Vec<Take>) -> Recording {
    Recording {
        takes,
        rate: 48_000,
        count_in: Some(count_in),
        punch_in,
        midi_expected: true,
        pass_id: Some(PassId::from_bits(0x7a5e)),
        ..Recording::new(LATCH)
    }
}

/// Recover the one leftover under `root` into a fresh engine: what it placed and said.
fn recovered(root: &Path) -> (Engine, Leftover, Recovery) {
    let mut left = leftovers(root);
    assert_eq!(left.len(), 1, "one leftover");
    let left = left.remove(0);
    let mut r = Engine::default();
    let rec = recover(&mut r, &left).unwrap();
    (r, left, rec)
}

fn clips(e: &Engine) -> usize {
    e.session().tracks.iter().map(|t| t.clips().len()).sum()
}

/// A MIDI-only punch: the notice once, nothing placed or refused; a second recovery of the same
/// leftover (a second crash before cleanup) says it once again, never twice.
#[test]
fn a_midi_only_punch_with_no_journal_says_the_notice_once() {
    let Rig { dir, root, e, .. } = rig("midi");
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan(true, 0, Vec::new())));
    drop(w);
    for round in 0..2 {
        let (r, _left, rec) = recovered(&root);
        assert!(rec.refused.is_none(), "round {round}: nothing refused: {rec:?}");
        assert_eq!(clips(&r), 0, "round {round}: nothing placed");
        let said = r.messages_since(0).to_vec();
        assert_eq!(said, vec![PUNCH_MIDI_NOT_RECOVERED.to_string()], "round {round}: said once, nothing else");
        assert!(reported_at_recovery(&said[0]), "the recovery report carries it");
    }
    drop(dir);
}

/// A start from stop whose count-in was prepared, no journal found: nothing is said (O.5.3).
#[test]
fn a_count_in_from_stop_with_no_journal_says_nothing() {
    let Rig { dir, root, e, .. } = rig("count-in");
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan(false, 96_000, Vec::new())));
    drop(w);
    let (r, _left, rec) = recovered(&root);
    assert!(rec.refused.is_none(), "{rec:?}");
    assert!(r.messages_since(0).is_empty(), "a prepared count-in alone says nothing: {:?}", r.messages_since(0));
    drop(dir);
}

/// A mixed punch: its audio is never placed without its MIDI (part 7.8): the pass is refused whole,
/// its take kept and listed, the refusal said once carrying the notice's meaning, the notice not
/// said beside it; a second recovery of the kept leftover does the same, once.
#[test]
fn a_mixed_punch_with_no_journal_is_refused_whole_and_said_once() {
    let Rig { dir, root, e, vox, takes } = rig("mixed");
    let path = takes.join("Vox_01.wav");
    let bytes = [transit_audio_io::wav_float_header(1, 48_000, 4_800).unwrap(), vec![0u8; 4_800 * 4]].concat();
    std::fs::write(&path, &bytes).unwrap();
    let mut take = Take::new(vox, path.clone(), 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan(true, 0, vec![take])));
    drop(w);
    let refusal = format!("{}.", crate::takes::pass::refused_note(PUNCH_MIDI_REFUSED));
    for round in 0..2 {
        let (r, _left, rec) = recovered(&root);
        assert_eq!(rec.refused.as_deref(), Some(PUNCH_MIDI_REFUSED), "round {round}: refused whole: {rec:?}");
        assert_eq!(clips(&r), 0, "round {round}: neither audio nor MIDI placed");
        let listed: Vec<String> = r.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
        assert!(listed.iter().any(|u| u.contains("Vox_01.wav")), "round {round}: the take kept and listed: {listed:?}");
        let said = r.messages_since(0).to_vec();
        assert_eq!(said.iter().filter(|m| **m == refusal).count(), 1, "round {round}: the refusal said once: {said:?}");
        assert!(!said.iter().any(|m| m == PUNCH_MIDI_NOT_RECOVERED), "round {round}: not said twice over: {said:?}");
        assert!(leftovers(&root).len() == 1, "the kept pass's leftover stays");
    }
    assert_eq!(std::fs::read(&path).unwrap().len(), bytes.len(), "the take file is kept");
    drop(dir);
}
