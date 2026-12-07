//! Kept recordings identified as passes (ADR 0039 amendment, A.4): identity, the kept folder and
//! its discovery, and the non-destructive checks. Every file is written to a test folder; nothing
//! opens a device, and every identity and time is injected.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use serde_json::json;
use transit_model::{SourceId, UnplacedTake};

const P: PassId = PassId::from_bits(0x1111_2222_3333_4444_5555_6666_7777_8888);
const Q: PassId = PassId::from_bits(0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0000);

/// A document holding, in its current state and in the undo step before it, a pending entry of
/// the kept pass `P`, a legacy text entry, an untagged entry and the placed mark of `Q`.
fn with_kept_membership() -> Engine {
    let mut e = Engine::default();
    let before = e.session_arc();
    let s = e.session_mut();
    s.unplaced_takes.push(UnplacedTake::new("/rec/Vox_01.wav".into(), "refused".into(), Some(SourceId(3)), false).tagged(P));
    s.unplaced_takes.push("/rec/Old_01.wav (8.0 h of mono at 48 kHz)".into());
    s.unplaced_takes.push(UnplacedTake::new("/rec/Song_1.midijournal".into(), "refused".into(), None, false));
    s.placed_passes.push(Q);
    e.push_undo("Record", before);
    e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
    e
}

/// Save As Template writes no pending entry (tagged, legacy or untagged) and no placed mark.
#[test]
fn save_as_template_drops_kept_membership() {
    let dir = transit_test_support::TestDir::created("kept-template-drops");
    let mut e = with_kept_membership();
    let out = e.execute("session.save_template", &json!({"path": dir.join("Template").to_string_lossy()})).unwrap();
    let text = std::fs::read_to_string(out["path"].as_str().unwrap()).unwrap();
    assert!(!text.contains("unplaced_takes") && !text.contains("placed_passes") && !text.contains("\"pass\""), "{text}");
    let template = transit_model::Session::from_json(&text).unwrap();
    assert!(template.unplaced_takes.is_empty() && template.placed_passes.is_empty());
    assert_eq!(template.tracks.len(), 1, "the rest of the template is written as before");
}

/// The template rule works on the template's copy only: the open document, its history, its
/// revision and its modified state are as they were.
#[test]
fn template_export_leaves_source_document_and_history_unchanged() {
    let dir = transit_test_support::TestDir::created("kept-template-source");
    let mut e = with_kept_membership();
    let (text, unplaced, placed) = (e.session().to_json().unwrap(), e.session().unplaced_takes.clone(), e.session().placed_passes.clone());
    let (history, revision, dirty) = (e.undo_history(), e.revision, e.is_dirty());
    e.execute("session.save_template", &json!({"path": dir.join("Template").to_string_lossy()})).unwrap();
    assert_eq!(e.session().to_json().unwrap(), text, "the open document is unchanged");
    assert_eq!((&e.session().unplaced_takes, &e.session().placed_passes), (&unplaced, &placed));
    assert_eq!((e.undo_history(), e.revision, e.is_dirty()), (history, revision, dirty));
    assert!(e.undo() && e.undo(), "back through the history");
    assert_eq!((&e.session().unplaced_takes, &e.session().placed_passes), (&Vec::new(), &Vec::new()));
    assert!(e.redo());
    assert_eq!((&e.session().unplaced_takes, &e.session().placed_passes), (&unplaced, &placed), "the history step keeps its membership");
}
