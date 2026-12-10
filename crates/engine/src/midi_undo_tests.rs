//! ADR 0028 decision 19: an Undo or Redo of a Scope move that would delete a Controller mapping
//! made or changed since is refused and changes nothing; a squash whose records conflict among
//! themselves is refused and the steps stay separate.
#![allow(clippy::unwrap_used)]

use crate::demo::demo_engine;
use crate::{Engine, EngineError};
use serde_json::{Value, json};
use std::sync::Arc;

fn src(cc: u8) -> Value {
    json!({"port": "K", "channel": 1, "kind": "cc", "number": cc})
}

fn vol(e: &Engine) -> String {
    format!("track:{}:volume", e.session().tracks[0].id.0)
}

fn map(e: &mut Engine, p: Value) {
    e.execute("midi.map", &p).unwrap();
}

/// Everything a refusal must leave as it was: both stores, the transport buttons, both stacks,
/// the revisions, the dirty flag and the queued plug-in state restores.
#[derive(Debug, PartialEq)]
struct State {
    doc: *const transit_model::Session,
    session_mappings: transit_model::MappingSet,
    profile: transit_model::MappingSet,
    transport: transit_model::TransportProfiles,
    undo: Vec<String>,
    undo_doc: Option<*const transit_model::Session>,
    redo_doc: Option<*const transit_model::Session>,
    redo_label: Option<String>,
    revision: u64,
    profile_revision: u64,
    pushes: u64,
    dirty: bool,
}

fn state(e: &Engine) -> State {
    State {
        doc: std::ptr::from_ref(e.session()),
        session_mappings: e.session().midi_mappings.clone(),
        profile: e.midi_profile().clone(),
        transport: e.midi_transport().clone(),
        undo: e.undo_history(),
        undo_doc: e.undo_doc().map(Arc::as_ptr),
        redo_doc: e.redo_doc().map(Arc::as_ptr),
        redo_label: e.redo_label().map(str::to_string),
        revision: e.revision,
        profile_revision: e.midi_profile_revision(),
        pushes: e.undo_pushes(),
        dirty: e.is_dirty(),
    }
}

/// `edit.undo` (or `edit.redo`) is refused with `text`, `Engine::undo` (or `redo`) returns false,
/// and nothing changed.
fn assert_refused(e: &mut Engine, redo: bool, text: &str) {
    let before = state(e);
    let _ = e.take_state_restores();
    let id = if redo { "edit.redo" } else { "edit.undo" };
    match e.execute(id, &json!({})) {
        Err(EngineError::Refused(why)) => assert_eq!(why, text),
        other => panic!("{id}: {other:?}"),
    }
    assert_eq!(e.execute(id, &json!({})).unwrap_err().to_string(), text, "the status line shows the text as it is");
    assert!(!if redo { e.redo() } else { e.undo() }, "the direct call says no");
    assert_eq!(state(e), before, "a refusal changes nothing");
    assert!(e.take_state_restores().is_empty(), "no plug-in state restore is queued");
}

fn undo_text(mapping: &str) -> String {
    format!(
        "Undo stopped: it would delete the Controller mapping {mapping}, which was made or changed after this step. To keep that mapping, stop here. To undo further, remove that mapping first."
    )
}

fn redo_text(mapping: &str) -> String {
    format!(
        "Redo stopped: it would delete the Controller mapping {mapping}, which was made or changed after this step. To keep that mapping, stop here. To redo further, remove that mapping first."
    )
}

fn profile_targets(e: &Engine) -> Vec<String> {
    e.midi_profile().iter().map(|m| m.target.to_string()).collect()
}

/// Sequence (a): a Controller mapping moved to the session, then a new Controller mapping on the
/// same source. Undo would store the moved mapping back and replace the new one: refused.
#[test]
fn undo_of_a_move_to_the_session_is_refused_when_it_would_replace_a_profile_mapping_made_since() {
    let mut e = demo_engine();
    let v = vol(&e);
    map(&mut e, json!({"source": src(7), "target": "strip:1:volume", "scope": "profile", "range": [0.1, 0.9]}));
    map(&mut e, json!({"source": src(7), "target": v, "range": [0.1, 0.9], "from": {"target": "strip:1:volume", "scope": "profile"}}));
    map(&mut e, json!({"source": src(7), "target": "strip:2:volume", "scope": "profile"}));
    assert_refused(&mut e, false, &undo_text("CC 7 to Strip 2: Volume"));
    assert_eq!(profile_targets(&e), ["strip:2:volume"], "the newer mapping stays");
    // Removing the mapping in the way lets the Undo through.
    e.execute("midi.unmap", &json!({"target": "strip:2:volume", "scope": "profile"})).unwrap();
    assert!(e.undo());
    assert!(e.session().midi_mappings.is_empty());
    assert_eq!(profile_targets(&e), ["strip:1:volume"]);
}

/// An "any channel" source overlaps a single channel of the same port, kind and number, so a
/// mapping on any channel is in the way of a store on channel 1.
#[test]
fn an_overlapping_any_channel_mapping_counts_as_in_the_way() {
    let mut e = demo_engine();
    let v = vol(&e);
    map(&mut e, json!({"source": src(7), "target": "strip:1:volume", "scope": "profile"}));
    map(&mut e, json!({"source": src(7), "target": v, "from": {"target": "strip:1:volume", "scope": "profile"}}));
    map(&mut e, json!({"source": {"port": "K", "channel": "any", "kind": "cc", "number": 7}, "target": "strip:3:pan", "scope": "profile"}));
    assert_refused(&mut e, false, &undo_text("CC 7 to Strip 3: Pan"));
    // Another channel does not overlap: once the any-channel mapping is on channel 2, Undo goes.
    map(&mut e, json!({"source": {"port": "K", "channel": 2, "kind": "cc", "number": 7}, "target": "strip:3:pan", "scope": "profile"}));
    assert!(e.undo());
    assert_eq!(profile_targets(&e), ["strip:3:pan", "strip:1:volume"]);
}

/// Sequence (b): a session mapping moved to the profile, then the moved row's range changed.
/// Undo would remove the edited row by target: refused. Setting the range back as it was lets it through.
#[test]
fn undo_of_a_move_to_the_profile_is_refused_when_the_moved_row_changed_since() {
    let mut e = demo_engine();
    let v = vol(&e);
    map(&mut e, json!({"source": src(7), "target": v}));
    map(&mut e, json!({"source": src(7), "target": v, "scope": "profile", "from": {"target": v, "scope": "session"}}));
    map(&mut e, json!({"source": src(7), "target": "strip:1:volume", "scope": "profile", "range": [0.3, 0.6]}));
    assert_refused(&mut e, false, &undo_text("CC 7 to Strip 1: Volume"));
    map(&mut e, json!({"source": src(7), "target": "strip:1:volume", "scope": "profile"}));
    assert!(e.undo());
    assert_eq!(e.session().midi_mappings.len(), 1);
    assert!(e.midi_profile().is_empty());
}

/// Sequence (c): a session mapping moved to the profile, Undo, then a new Controller mapping on
/// the same source. Redo would store the moved mapping and replace the new one: refused.
#[test]
fn redo_of_a_move_to_the_profile_is_refused_when_it_would_replace_a_profile_mapping_made_since() {
    let mut e = demo_engine();
    let v = vol(&e);
    map(&mut e, json!({"source": src(7), "target": v}));
    map(&mut e, json!({"source": src(7), "target": v, "scope": "profile", "from": {"target": v, "scope": "session"}}));
    assert!(e.undo());
    map(&mut e, json!({"source": src(7), "target": "strip:2:volume", "scope": "profile"}));
    assert_refused(&mut e, true, &redo_text("CC 7 to Strip 2: Volume"));
    e.execute("midi.unmap", &json!({"target": "strip:2:volume", "scope": "profile"})).unwrap();
    assert!(e.redo());
    assert!(e.session().midi_mappings.is_empty());
    assert_eq!(profile_targets(&e), ["strip:1:volume"]);
}

/// The note column reads as the window shows it, with the Middle C setting.
#[test]
fn a_note_source_reads_as_the_window_shows_it() {
    let mut e = demo_engine();
    let v = vol(&e);
    let note = |n: u8| json!({"port": "K", "channel": 1, "kind": "note", "number": n});
    map(&mut e, json!({"source": note(60), "target": "strip:1:volume", "scope": "profile"}));
    map(&mut e, json!({"source": note(60), "target": v, "from": {"target": "strip:1:volume", "scope": "profile"}}));
    map(&mut e, json!({"source": note(60), "target": "strip:2:mute", "scope": "profile"}));
    let name = transit_midi::note_name(60, e.message_middle_c());
    assert_refused(&mut e, false, &undo_text(&format!("Note {name} (60) to Strip 2: Mute")));
}

/// The worked sequence of decision 19: the squash would join a record that stores B with an
/// earlier one that removes Strip 1 holding only A, a conflict no profile change can clear.
fn squash_trap(e: &mut Engine) {
    let v = vol(e);
    map(e, json!({"source": src(7), "target": v}));
    map(e, json!({"source": src(7), "target": v, "scope": "profile", "from": {"target": v, "scope": "session"}}));
    map(e, json!({"source": src(7), "target": "strip:1:volume", "scope": "profile", "range": [0.3, 0.6]}));
    map(e, json!({"source": src(7), "target": v, "range": [0.3, 0.6], "from": {"target": "strip:1:volume", "scope": "profile"}}));
}

const SQUASH_TEXT: &str =
    "These steps cannot be merged: undoing them as one would delete a Controller mapping that one of them made. They stay separate steps.";

fn assert_squash_refused(e: &mut Engine) {
    let before = state(e);
    match e.execute("edit.squash_undo", &json!({"n": 2, "label": "Moves"})) {
        Err(EngineError::Refused(why)) => assert_eq!(why, SQUASH_TEXT),
        other => panic!("{other:?}"),
    }
    assert!(e.squash_undo(2, "Moves").is_err());
    assert_eq!(state(e), before, "the steps stay as they were");
}

#[test]
fn a_squash_whose_moves_conflict_among_themselves_is_refused_and_the_steps_undo_one_by_one() {
    let mut e = demo_engine();
    squash_trap(&mut e);
    assert_squash_refused(&mut e);
    // Undo of the second move: the profile holds B again.
    assert!(e.undo());
    assert!(e.session().midi_mappings.is_empty());
    assert_eq!(e.midi_profile().iter().map(|m| (m.target.to_string(), m.min, m.max)).collect::<Vec<_>>(), [("strip:1:volume".to_string(), 0.3, 0.6)]);
    // Undo of the first: B is in the way, and the user can remove it.
    assert_refused(&mut e, false, &undo_text("CC 7 to Strip 1: Volume"));
    e.execute("midi.unmap", &json!({"target": "strip:1:volume", "scope": "profile"})).unwrap();
    assert!(e.undo());
    assert_eq!(e.session().midi_mappings.len(), 1, "the session holds A again");
    assert!(e.midi_profile().is_empty());
}

/// The squash dry run goes on through a conflict with a mapping from the live profile: one that
/// comes before the inner conflict must not hide it.
#[test]
fn a_live_conflict_before_the_inner_one_does_not_hide_it() {
    let mut e = demo_engine();
    squash_trap(&mut e);
    // C on the same source: the dry-run Undo storing B takes it out first (a live conflict),
    // then the inner one follows.
    map(&mut e, json!({"source": src(7), "target": "strip:3:pan", "scope": "profile"}));
    assert_squash_refused(&mut e);
}

/// The inner conflict can sit in the merged Redo alone: the dry Undo is clean (record 2 takes out
/// N, record 1 finds nothing at Strip 1), but the dry Redo stores M (record 1) and then N, whose
/// source displaces M, which record 2 does not hold. Folded, that Redo could never go through.
#[test]
fn a_squash_whose_redo_alone_conflicts_among_its_moves_is_refused() {
    let mut e = demo_engine();
    let v = vol(&e);
    let v2 = format!("track:{}:volume", e.session().tracks[1].id.0);
    map(&mut e, json!({"source": src(7), "target": v}));
    // Record 1 adds M at Strip 1: Volume.
    map(&mut e, json!({"source": src(7), "target": v, "scope": "profile", "from": {"target": v, "scope": "session"}}));
    e.execute("midi.unmap", &json!({"target": "strip:1:volume", "scope": "profile"})).unwrap();
    map(&mut e, json!({"source": src(7), "target": v2}));
    // Record 2 adds N at Strip 2: Volume and removes nothing.
    map(&mut e, json!({"source": src(7), "target": v2, "scope": "profile", "from": {"target": v2, "scope": "session"}}));
    let before = state(&e);
    match e.execute("edit.squash_undo", &json!({"n": 3, "label": "Moves"})) {
        Err(EngineError::Refused(why)) => assert_eq!(why, SQUASH_TEXT),
        other => panic!("{other:?}"),
    }
    assert_eq!(state(&e), before, "the steps stay as they were");
}

/// A squash whose records do not conflict among themselves folds, even when the live profile is
/// in the way of its Undo; that Undo is then refused as any other, naming the live mapping.
#[test]
fn a_squash_with_only_a_live_conflict_still_folds() {
    let mut e = demo_engine();
    let v = vol(&e);
    let v2 = format!("track:{}:volume", e.session().tracks[1].id.0);
    map(&mut e, json!({"source": src(7), "target": v}));
    map(&mut e, json!({"source": src(7), "target": v, "scope": "profile", "from": {"target": v, "scope": "session"}}));
    map(&mut e, json!({"source": src(7), "target": v2, "from": {"target": "strip:1:volume", "scope": "profile"}}));
    map(&mut e, json!({"source": src(8), "target": "strip:3:pan", "scope": "profile"}));
    // Without a conflict anywhere it folds.
    e.execute("edit.squash_undo", &json!({"n": 2, "label": "Moves"})).unwrap();
    assert_eq!(e.undo_label(), Some("Moves"));
    assert!(e.undo());
    assert!(e.redo());
    // A live mapping on the moved source: the squash of the two moves still folds.
    let mut e = demo_engine();
    map(&mut e, json!({"source": src(7), "target": v}));
    map(&mut e, json!({"source": src(7), "target": v, "scope": "profile", "from": {"target": v, "scope": "session"}}));
    map(&mut e, json!({"source": src(7), "target": v2, "from": {"target": "strip:1:volume", "scope": "profile"}}));
    map(&mut e, json!({"source": src(7), "target": "strip:3:pan", "scope": "profile"}));
    let pushes = e.undo_pushes();
    e.execute("edit.squash_undo", &json!({"n": 2, "label": "Moves"})).unwrap();
    assert_eq!(e.undo_label(), Some("Moves"));
    assert_eq!(e.undo_pushes(), pushes);
    assert_refused(&mut e, false, &undo_text("CC 7 to Strip 3: Pan"));
    e.execute("midi.unmap", &json!({"target": "strip:3:pan", "scope": "profile"})).unwrap();
    assert!(e.undo());
    assert!(e.midi_profile().is_empty(), "the merged step's records undo last first");
}

/// A command that fails after `midi.map` with `from` recorded its profile change: the helper the
/// error branches of `execute_scoped` call puts the profile back and forgets the record.
#[test]
fn undo_profile_marks_puts_the_profile_back_and_forgets_the_records() {
    let mut e = demo_engine();
    map(&mut e, json!({"source": src(7), "target": "strip:1:volume", "scope": "profile", "range": [0.1, 0.9]}));
    map(&mut e, json!({"source": src(9), "target": "strip:2:pan", "scope": "profile"}));
    let before = e.midi_profile().clone();
    // As `midi.map` with `from` does: the change, then the record of it.
    let snapshot = before.clone();
    e.midi_profile.remove(&"strip:1:volume".parse().unwrap());
    let mut m = transit_model::Mapping::new(serde_json::from_value(src(9)).unwrap(), "strip:3:pan".parse().unwrap());
    m.toggle = false;
    e.midi_profile.set(m).unwrap();
    e.note_profile_edit(&snapshot);
    assert_eq!(e.profile_marks.len(), 1);
    let rev = e.midi_profile_revision();
    e.undo_profile_marks();
    let sorted = |s: &transit_model::MappingSet| {
        let mut v: Vec<String> = s.iter().map(|m| format!("{m:?}")).collect();
        v.sort();
        v
    };
    assert_eq!(sorted(e.midi_profile()), sorted(&before), "every mapping is back whole");
    assert!(e.profile_marks.is_empty(), "the record is forgotten");
    assert_ne!(e.midi_profile_revision(), rev, "the host is told");
    // Nothing recorded: nothing changes.
    let rev = e.midi_profile_revision();
    e.undo_profile_marks();
    assert_eq!(e.midi_profile_revision(), rev);
}
