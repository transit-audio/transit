#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The MIDI Mappings window's edits across rows and stores (#142, review round 1): a learn the
//! window armed for one row while another row commits, moves between the session and this
//! computer's profile (refused, undone), Replace naming every mapping it removes, transport rows
//! on two ports, typed and learned transport ports, and where the keyboard goes after a mapping.
//! Driven like a user through the window's own harness; no device, generic port names.
use super::*;
use crate::midi_learn::{self, Origin, RowId};
use crate::midi_mappings_edit_tests::{KB, P1, Rig, mid};
use egui::{Key, Rect};
use transit_model::{Control, ControlTarget, Scope, SourceKind};

const PAD: &str = "Pad Controller";

fn row_index(r: &Rig, port: &str, target: &str) -> usize {
    let rows = midi_learn::rows(&r.app);
    rows.iter()
        .position(|x| x.port == port && x.target == target)
        .unwrap_or_else(|| panic!("{port} {target} in {:?}", rows.iter().map(|x| (&x.port, &x.target)).collect::<Vec<_>>()))
}

/// A text drawn inside `row` (its vertical span).
fn text_in(r: &Rig, want: &str, row: [f32; 4]) -> Rect {
    r.texts
        .iter()
        .find(|(t, rect)| t == want && rect.center().y >= row[1] && rect.center().y <= row[3])
        .map(|x| x.1)
        .unwrap_or_else(|| panic!("{want:?} in the row {row:?}"))
}

/// Open a stored row's Port, Ch and Source editors by clicking its Port cell.
fn open_row_editors(r: &mut Rig, i: usize) -> [f32; 4] {
    let row = r.hit(&i.to_string(), "row");
    r.click(egui::pos2(r.hit(&i.to_string(), "text")[0] + 10.0, (row[1] + row[3]) / 2.0));
    assert!(r.app.midi_learn.edit.row_source.is_some(), "the row's editors open");
    row
}

/// Open the draft row's editors and type a source: the port from the Port list, the number.
fn draft_type_source(r: &mut Rig, port_item: &str, number: &str) {
    let row = r.hit("draft", "row");
    r.click(egui::pos2(r.hit("draft", "text")[0] + 10.0, (row[1] + row[3]) / 2.0));
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().editing, "the draft's editors open");
    let face = r.last("Port");
    r.click(face.center());
    let item = r.text(port_item);
    r.click(item.center());
    r.click(mid(r.hit("draft", "number")));
    r.type_text(number);
    r.key(Key::Enter);
}

fn session_map(r: &mut Rig, port: &str, channel: u8, cc: u8, target: &str) {
    r.app.run("midi.map", json!({"source": {"port": port, "channel": channel, "kind": "cc", "number": cc}, "target": target})).unwrap();
}

fn transport_map(r: &mut Rig, port: &str, cc: u8, target: &str) {
    r.app.run("midi.map", json!({"source": {"port": port, "channel": 1, "kind": "cc", "number": cc}, "target": target, "scope": "profile"})).unwrap();
}

fn transport_ports(r: &Rig, target: &str) -> Vec<String> {
    let mut out: Vec<String> = r
        .app
        .engine
        .midi_transport()
        .iter()
        .filter(|(_, p)| p.mappings.iter().any(|m| m.target.to_string() == target))
        .map(|(port, _)| port.clone())
        .collect();
    out.sort();
    out
}

fn armed(r: &Rig) -> Option<ControlTarget> {
    r.app.engine.learn().map(|l| l.target.clone())
}

/// Review must-fix 1: a row that commits while the draft listens leaves the draft listening (and
/// showing it), and Discard then cancels that learn.
#[test]
fn a_row_commit_keeps_the_draft_listening_and_discard_cancels_its_learn() {
    let mut r = Rig::new(1.5);
    r.map(KB, &format!("track:{}:pan", r.drums.0), 10, Scope::Session);
    r.open();
    r.draft_search("bass vol");
    r.key(Key::Enter);
    let bass_vol = r.session_target(r.bass, Control::Volume);
    assert_eq!(armed(&r), Some(bass_vol.clone()));
    // The stored Drums: Pan row commits a change: its Scope to Controller.
    r.click(r.text("Session").center());
    r.click(r.last("Controller").center());
    assert_eq!(r.app.engine.midi_profile().len(), 1, "the row moved");
    assert_eq!(armed(&r), Some(bass_vol), "the draft's learn still waits");
    assert_eq!(r.app.midi_learn.edit.learning, Some(Origin::Draft), "the window still owns it");
    assert!(r.drawn("Listening..."), "and the draft shows it");
    r.click(r.text("Discard").center());
    assert!(r.app.midi_learn.edit.draft.is_none());
    assert_eq!(armed(&r), None, "Discard cancels the draft's learn");
}

/// Must-fix 1, window close: the draft's learn armed before another row committed is canceled
/// when the window closes.
#[test]
fn closing_the_window_cancels_a_draft_learn_that_outlived_a_row_commit() {
    let mut r = Rig::new(1.5);
    r.map(KB, &format!("track:{}:pan", r.drums.0), 10, Scope::Session);
    r.open();
    r.draft_search("bass vol");
    r.key(Key::Enter);
    r.click(r.text("Session").center());
    r.click(r.last("Controller").center());
    assert!(armed(&r).is_some());
    r.app.run("window.midi_mappings", json!({"value": false})).unwrap();
    r.frames(3);
    assert_eq!(armed(&r), None, "closing the window cancels the learn it armed");
}

/// Must-fix 1, the other way round: a row's Learn waits while the draft stores a typed source; the
/// next control is still the row's, and a source in use waits for Replace instead of replacing.
#[test]
fn a_draft_commit_keeps_a_row_learn_and_its_replace_prompt() {
    let mut r = Rig::new(1.5);
    let pan = format!("track:{}:pan", r.drums.0);
    let vol = format!("track:{}:volume", r.drums.0);
    r.map(KB, &pan, 10, Scope::Session);
    r.map(KB, &vol, 7, Scope::Session);
    r.open();
    let i = row_index(&r, KB, "Drums: Pan");
    let row = r.hit(&i.to_string(), "row");
    r.click(text_in(&r, "Learn", row).center());
    let pan_key = RowId { scope: Scope::Session, target: pan.clone(), port: String::new() };
    assert_eq!(r.app.midi_learn.edit.learning, Some(Origin::Row(pan_key.clone())));
    // The draft row: a typed source, then its target, stored at once.
    r.click(mid(r.hit("add", "row")));
    draft_type_source(&mut r, &format!("{KB} (not connected)"), "20");
    r.click(mid(r.hit("draft", "target")));
    r.type_text("bass vol");
    r.key(Key::Enter);
    let bass_vol = r.session_target(r.bass, Control::Volume);
    assert_eq!(r.app.engine.session().midi_mappings.for_target(&bass_vol).map(|m| m.source.number), Some(20), "the draft stored");
    assert_eq!(r.app.midi_learn.edit.learning, Some(Origin::Row(pan_key.clone())), "the row's learn is still the window's");
    // The next control is CC 7, which Drums: Volume uses: the row waits for Replace.
    r.candidate(KB, SourceKind::Cc, 7);
    assert_eq!(r.app.midi_learn.edit.row_conflict.as_ref().map(|(k, _)| k.clone()), Some(pan_key));
    let s = &r.app.engine.session().midi_mappings;
    assert_eq!(s.for_target(&vol.parse().unwrap()).map(|m| m.source.number), Some(7), "nothing replaced silently");
    assert_eq!(s.for_target(&pan.parse().unwrap()).map(|m| m.source.number), Some(10));
}

/// Must-fix 2: a Controller row whose plug-in slot is empty cannot move to the session (the engine
/// refuses the target), and the mapping stays where it was.
#[test]
fn a_refused_move_to_the_session_keeps_the_controller_mapping() {
    let mut r = Rig::new(1.5);
    r.map(KB, "strip:2:plugin:a:mid_gain", 74, Scope::Profile);
    r.open();
    r.click(r.text("Controller").center());
    r.click(r.last("Session").center());
    assert!(r.app.engine.session().midi_mappings.is_empty());
    let p = r.app.engine.midi_profile();
    assert_eq!(p.iter().map(|m| (m.target.to_string(), m.source.number)).collect::<Vec<_>>(), [("strip:2:plugin:a:mid_gain".to_string(), 74)]);
    assert!(r.app.status.to_string().contains("no plug-in"), "the refusal is shown: {}", r.app.status);
}

fn stored(r: &Rig) -> (Vec<String>, Vec<String>) {
    let s = r.app.engine.session().midi_mappings.iter().map(|m| m.target.to_string()).collect();
    let p = r.app.engine.midi_profile().iter().map(|m| m.target.to_string()).collect();
    (s, p)
}

/// Must-fix 3: a scope move is one undo step that puts the mapping back in the store it came from,
/// in both directions, and redo moves it again.
#[test]
fn undoing_a_scope_move_puts_the_mapping_back_where_it_was() {
    let mut r = Rig::new(1.5);
    let vol = format!("track:{}:volume", r.drums.0);
    r.map(KB, &vol, 7, Scope::Profile);
    r.open();
    let before = r.pushes();
    r.click(r.text("Controller").center());
    r.click(r.last("Session").center());
    assert_eq!(stored(&r), (vec![vol.clone()], vec![]));
    assert_eq!(r.pushes(), before + 1, "one undo step");
    r.app.run("edit.undo", json!({})).unwrap();
    r.frames(3);
    assert_eq!(stored(&r), (vec![], vec!["strip:1:volume".to_string()]), "Controller to Session undone");
    assert_eq!(r.app.ui.midi_profile.len(), 1, "the preferences follow");
    r.app.run("edit.redo", json!({})).unwrap();
    r.frames(3);
    assert_eq!(stored(&r), (vec![vol.clone()], vec![]), "and redone");
    // Session to Controller, then undo.
    r.click(r.text("Session").center());
    r.click(r.last("Controller").center());
    assert_eq!(stored(&r), (vec![], vec!["strip:1:volume".to_string()]));
    r.app.run("edit.undo", json!({})).unwrap();
    r.frames(3);
    assert_eq!(stored(&r), (vec![vol], vec![]), "Session to Controller undone: one mapping, not two");
    assert_eq!(midi_learn::rows(&r.app).len(), 1);
}

/// Must-fix 4: a source on any channel overlaps a mapping per channel; the waiting row names every
/// mapping Replace removes, and Replace removes exactly those.
#[test]
fn replace_names_every_mapping_an_any_channel_source_removes() {
    let mut r = Rig::new(1.5);
    let (d, b) = (r.drums.0, r.bass.0);
    session_map(&mut r, KB, 1, 7, &format!("track:{d}:volume"));
    session_map(&mut r, KB, 2, 7, &format!("track:{b}:volume"));
    session_map(&mut r, P1, 1, 7, &format!("track:{b}:pan"));
    r.open();
    r.click(mid(r.hit("add", "row")));
    draft_type_source(&mut r, &format!("{KB} (not connected)"), "7");
    r.click(mid(r.hit("draft", "target")));
    r.type_text("drums pan");
    r.key(Key::Enter);
    let c = r.app.midi_learn.edit.draft.as_ref().unwrap().conflict.clone().expect("the row waits");
    assert_eq!(
        c.text,
        "Keyboard Controller any ch CC 7 already drives Drums: Volume and Bass: Volume. Replace moves it to this target and removes these 2 mappings."
    );
    assert_eq!(r.app.engine.session().midi_mappings.len(), 3, "nothing stored yet");
    r.click(r.text("Replace").center());
    let s = &r.app.engine.session().midi_mappings;
    let mut left: Vec<String> = s.iter().map(|m| m.target.to_string()).collect();
    left.sort();
    let mut want = vec![format!("track:{d}:pan"), format!("track:{b}:pan")];
    want.sort();
    assert_eq!(left, want, "exactly the named two went");
}

/// Must-fix 4, a stored row: its Ch switched to any waits for Replace or Cancel and names every
/// mapping that would go.
#[test]
fn a_row_switched_to_any_channel_waits_and_names_every_mapping() {
    let mut r = Rig::new(1.5);
    let (d, b) = (r.drums.0, r.bass.0);
    session_map(&mut r, KB, 1, 7, &format!("track:{d}:volume"));
    session_map(&mut r, KB, 2, 7, &format!("track:{b}:volume"));
    session_map(&mut r, KB, 3, 7, &format!("track:{d}:pan"));
    r.open();
    let i = row_index(&r, KB, "Drums: Volume");
    let row = open_row_editors(&mut r, i);
    r.click(text_in(&r, "1", row).center());
    r.click(r.last("any").center());
    let (_, c) = r.app.midi_learn.edit.row_conflict.clone().expect("the row waits");
    assert_eq!(
        c.text,
        "Keyboard Controller any ch CC 7 already drives Bass: Volume and Drums: Pan. Replace moves it to this target and removes these 2 mappings."
    );
    assert_eq!(r.app.engine.session().midi_mappings.len(), 3, "the Ch change waits");
    assert!(r.drawn("Replace") && r.drawn("Cancel"));
    let before = r.pushes();
    r.click(r.text("Replace").center());
    let s = &r.app.engine.session().midi_mappings;
    assert_eq!(s.iter().map(|m| (m.target.to_string(), m.source.channel)).collect::<Vec<_>>(), [(format!("track:{d}:volume"), None)]);
    assert_eq!(r.pushes(), before + 1, "one undo step");
}

/// The text of a waiting row: one mapping, a few, many.
#[test]
fn the_conflict_text_names_each_mapping_or_the_first_three_and_a_count() {
    let names = |n: usize| (1..=n).map(|i| format!("Strip {i}: Pan")).collect::<Vec<_>>();
    assert_eq!(
        midi_learn::conflict_text("K ch 1 CC 1", &names(1)),
        "K ch 1 CC 1 already drives Strip 1: Pan. Replace moves it to this target and removes that mapping."
    );
    assert_eq!(
        midi_learn::conflict_text("K any ch CC 1", &names(3)),
        "K any ch CC 1 already drives Strip 1: Pan, Strip 2: Pan and Strip 3: Pan. Replace moves it to this target and removes these 3 mappings."
    );
    assert_eq!(
        midi_learn::conflict_text("K any ch CC 1", &names(5)),
        "K any ch CC 1 already drives Strip 1: Pan, Strip 2: Pan, Strip 3: Pan and 2 more. Replace moves it to this target and removes these 5 mappings."
    );
}

/// Must-fix 5: two controllers each with Play learned. Deleting one's row, moving one to another
/// port and repicking one's target leave the other port's Play alone.
#[test]
fn a_transport_row_on_one_port_leaves_the_other_ports_alone() {
    let mut r = Rig::new(1.5);
    transport_map(&mut r, KB, 20, "transport:play");
    transport_map(&mut r, P1, 20, "transport:play");
    r.map(PAD, &format!("track:{}:pan", r.drums.0), 1, Scope::Session);
    r.open();
    // Delete on the first controller's Play.
    let i = row_index(&r, KB, "Play");
    let row = r.hit(&i.to_string(), "row");
    r.click(text_in(&r, "Delete", row).center());
    assert_eq!(transport_ports(&r, "transport:play"), [P1.to_string()], "Delete removes that port's Play only");
    // Learn it again, then move that row to a third port.
    transport_map(&mut r, KB, 20, "transport:play");
    r.frames(3);
    let i = row_index(&r, KB, "Play");
    let row = open_row_editors(&mut r, i);
    r.click(text_in(&r, KB, row).center());
    r.click(r.text(&format!("{PAD} (not connected)")).center());
    let mut want = vec![PAD.to_string(), P1.to_string()];
    want.sort();
    assert_eq!(transport_ports(&r, "transport:play"), want, "the move leaves the other port's Play");
    // Repick the moved row as Stop.
    let i = row_index(&r, PAD, "Play");
    r.click(mid(r.hit(&i.to_string(), "target")));
    r.type_text("stop");
    r.key(Key::Enter);
    assert_eq!(transport_ports(&r, "transport:play"), [P1.to_string()]);
    assert_eq!(transport_ports(&r, "transport:stop"), [PAD.to_string()]);
    // Moving it onto a port that already has Stop (on another source, so no Replace prompt comes
    // first) shows that port's row and replaces nothing.
    transport_map(&mut r, KB, 22, "transport:stop");
    r.frames(3);
    let i = row_index(&r, PAD, "Stop");
    let row = open_row_editors(&mut r, i);
    r.click(text_in(&r, PAD, row).center());
    r.click(r.text(&format!("{KB} (not connected)")).center());
    let mut want = vec![PAD.to_string(), KB.to_string()];
    want.sort();
    assert_eq!(transport_ports(&r, "transport:stop"), want, "both ports keep their Stop");
    let kb_stop = r.app.engine.midi_transport()[KB].mappings.iter().find(|m| m.target.to_string() == "transport:stop").map(|m| m.source.number);
    assert_eq!(kb_stop, Some(22), "the other port's Stop keeps its source");
    assert_eq!(r.app.midi_learn.edit.selected, Some(RowId { scope: Scope::Profile, target: "transport:stop".into(), port: KB.into() }));
}

/// Review note 6: Replace after a Scope move waits does the move it says.
#[test]
fn replace_after_a_scope_move_conflict_moves_the_mapping() {
    let mut r = Rig::new(1.5);
    let vol = format!("track:{}:volume", r.drums.0);
    r.map(KB, &vol, 7, Scope::Session);
    r.map(KB, "strip:2:pan", 7, Scope::Profile);
    r.open();
    r.click(r.text("Session").center());
    r.click(r.last("Controller").center());
    let (_, c) = r.app.midi_learn.edit.row_conflict.clone().expect("the move waits");
    assert_eq!(c.text, "Keyboard Controller ch 1 CC 7 already drives Strip 2: Pan. Replace moves it to this target and removes that mapping.");
    r.click(r.text("Replace").center());
    assert_eq!(stored(&r), (vec![], vec!["strip:1:volume".to_string()]));
}

/// Review note 7: transport buttons are matched by the port's name (every port of that name), so a
/// typed source on the second port of a name is stored under the name, as a learned one is, and
/// fires.
#[test]
fn a_typed_transport_source_is_stored_under_the_port_name_and_fires() {
    let mut r = Rig::new(1.5);
    let key = |ordinal| transit_midi_io::PortKey { backend: transit_midi_io::BackendId::Fake, name: "Pad".into(), ordinal, id: String::new() };
    r.app.midi_learn.test_inputs = Some([key(0), key(1)].iter().map(|k| (k.to_string(), k.name.clone())).collect());
    r.map(P1, &format!("track:{}:pan", r.drums.0), 1, Scope::Session);
    r.open();
    r.draft_search("cycle");
    r.key(Key::Enter);
    r.click(r.text("Listening...").center());
    assert_eq!(armed(&r), None);
    draft_type_source(&mut r, "Pad #2", "20");
    assert_eq!(transport_ports(&r, "transport:cycle"), ["Pad".to_string()], "stored under the name");
    let m = r.app.engine.midi_transport()["Pad"].mappings[0].clone();
    assert_eq!(m.source.port, "Pad");
    // A learned one on the same port is stored the same way.
    r.draft_search("return");
    r.key(Key::Enter);
    r.candidate("Pad #2", SourceKind::Cc, 21);
    assert_eq!(transport_ports(&r, "transport:rtz"), ["Pad".to_string()]);
    // The button fires: transport events carry the port's name.
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 3, host_arrival_ns: 0, seq: 0 };
    raw.bytes[..3].copy_from_slice(&[0xb0, 20, 127]);
    let before = r.app.engine.session().edit.loop_playback;
    r.app.dispatch_midi_buttons(vec![transit_playback::ButtonEvent { device: "Pad".into(), generation: 1, raw }]);
    assert_ne!(r.app.engine.session().edit.loop_playback, before, "the typed Cycle button fires");
}

/// Review note 8: a mapping completed after the user clicked elsewhere opens the next draft without
/// taking the keyboard (Space plays again).
#[test]
fn the_next_draft_takes_the_keyboard_only_if_the_window_still_had_it() {
    let mut r = Rig::new(1.5);
    r.map(P1, &format!("track:{}:pan", r.drums.0), 1, Scope::Session);
    r.open();
    r.draft_search("bass vol");
    r.key(Key::Enter);
    let away = egui::pos2(r.screen.0 - 20.0, r.screen.1 - 20.0);
    let w = r.app.midi_learn.window;
    assert!(!(w[0] <= away.x && away.x <= w[2] && w[1] <= away.y && away.y <= w[3]), "the press is outside the window");
    r.click(away);
    r.candidate(KB, SourceKind::Cc, 7);
    let d = r.app.midi_learn.edit.draft.clone().expect("the next draft row is there");
    assert!(d.target.is_none() && !d.focus, "it does not ask for the keyboard");
    assert!(!r.ctx.egui_wants_keyboard_input(), "the keyboard stays free");
}

/// Review note 9: a right-click MIDI Learn elsewhere takes over: the draft stops showing
/// Listening..., and its Stop cannot cancel the other learn.
#[test]
fn a_learn_armed_elsewhere_ends_the_draft_listening_and_its_stop() {
    let mut r = Rig::new(1.5);
    r.map(P1, &format!("track:{}:volume", r.drums.0), 1, Scope::Session);
    r.open();
    r.draft_search("bass vol");
    r.key(Key::Enter);
    assert!(r.drawn("Listening..."));
    r.app.learn_choose(midi_learn::Entry::Learn, r.drums, Control::Pan, None).unwrap();
    r.frames(3);
    let drums_pan = r.session_target(r.drums, Control::Pan);
    assert_eq!(armed(&r), Some(drums_pan.clone()));
    assert!(!r.drawn("Listening..."), "the draft no longer listens");
    assert_eq!(r.app.midi_learn.edit.learning, None);
    r.app.cancel_window_learn();
    assert_eq!(armed(&r), Some(drums_pan), "the window's Stop leaves the other learn");
}

/// Review note 10: Escape and Enter in the MIDI Mappings editors have their own rows.
#[test]
fn the_mapping_editors_keys_have_their_own_rows() {
    use crate::shortcuts::{Action, Scope as S, TABLE, text};
    let rows = |a: Action| TABLE.iter().filter(|s| s.action == a).map(|s| (s.scope, text(s))).collect::<Vec<_>>();
    assert_eq!(rows(Action::MappingApply), [(S::MidiMappings, "Enter".to_string())]);
    assert_eq!(rows(Action::MappingCancel), [(S::MidiMappings, "Escape".to_string())]);
    assert!(S::ALL.contains(&S::MidiMappings));
}

fn session_view(r: &Rig) -> Vec<(String, u8, f32, f32)> {
    r.app.engine.session().midi_mappings.iter().map(|m| (m.target.to_string(), m.source.number, m.min, m.max)).collect()
}

fn profile_view(r: &Rig) -> Vec<(String, u8, f32, f32)> {
    r.app.engine.midi_profile().iter().map(|m| (m.target.to_string(), m.source.number, m.min, m.max)).collect()
}

fn map_ranged(r: &mut Rig, target: &str, scope: Scope) {
    r.app
        .run(
            "midi.map",
            json!({"source": {"port": KB, "channel": 1, "kind": "cc", "number": 7}, "target": target, "scope": scope, "range": [0.2, 0.8]}),
        )
        .unwrap();
}

/// A row whose Learn waits, its move done, and what the window and engine show then: nothing
/// listens, and the next control maps nothing.
fn assert_nothing_listens_and_a_knob_maps_nothing(r: &mut Rig, why: &str) {
    assert_eq!(armed(r), None, "{why}: the engine's learn is canceled");
    assert_eq!(r.app.midi_learn.edit.learning, None, "{why}: the window forgot it");
    assert!(!r.drawn("Listening..."), "{why}: no row shows Listening");
    let (s, p, pushes) = (session_view(r), profile_view(r), r.pushes());
    r.candidate(KB, SourceKind::Cc, 7);
    assert_eq!((session_view(r), profile_view(r), r.pushes()), (s, p, pushes), "{why}: the next control changes no mapping");
}

/// Review round 2, must-fix 1: a row that moves while it listens takes its learn with it.
#[test]
fn a_row_that_is_repicked_while_it_listens_cancels_its_learn() {
    let mut r = Rig::new(1.5);
    let pan = format!("track:{}:pan", r.drums.0);
    map_ranged(&mut r, &pan, Scope::Session);
    r.open();
    let i = row_index(&r, KB, "Drums: Pan");
    let row = r.hit(&i.to_string(), "row");
    r.click(text_in(&r, "Learn", row).center());
    assert_eq!(armed(&r), Some(pan.parse().unwrap()), "the row listens");
    assert!(r.drawn("Listening..."));
    r.click(mid(r.hit(&i.to_string(), "target")));
    r.type_text("drums vol");
    r.key(Key::Enter);
    let vol = format!("track:{}:volume", r.drums.0);
    assert_eq!(session_view(&r), [(vol, 7, 0.2, 0.8)], "the mapping moved with its range");
    assert_nothing_listens_and_a_knob_maps_nothing(&mut r, "retarget");
}

/// Review round 2, must-fix 1: the same for a Scope change, Session to Controller.
#[test]
fn a_row_moved_to_the_controller_while_it_listens_cancels_its_learn() {
    let mut r = Rig::new(1.5);
    let pan = format!("track:{}:pan", r.drums.0);
    map_ranged(&mut r, &pan, Scope::Session);
    r.open();
    let i = row_index(&r, KB, "Drums: Pan");
    let row = r.hit(&i.to_string(), "row");
    r.click(text_in(&r, "Learn", row).center());
    assert!(armed(&r).is_some());
    r.click(r.text("Session").center());
    r.click(r.last("Controller").center());
    assert_eq!((session_view(&r), profile_view(&r)), (vec![], vec![("strip:1:pan".to_string(), 7, 0.2, 0.8)]), "the mapping moved");
    assert_nothing_listens_and_a_knob_maps_nothing(&mut r, "session to controller");
}

/// Review round 2, must-fix 1: and Controller to Session.
#[test]
fn a_row_moved_to_the_session_while_it_listens_cancels_its_learn() {
    let mut r = Rig::new(1.5);
    let pan = format!("track:{}:pan", r.drums.0);
    map_ranged(&mut r, &pan, Scope::Profile);
    r.open();
    let i = row_index(&r, KB, "Strip 1: Pan");
    let row = r.hit(&i.to_string(), "row");
    r.click(text_in(&r, "Learn", row).center());
    assert!(armed(&r).is_some());
    r.click(r.text("Controller").center());
    r.click(r.last("Session").center());
    assert_eq!((session_view(&r), profile_view(&r)), (vec![(pan, 7, 0.2, 0.8)], vec![]), "the mapping moved");
    assert_nothing_listens_and_a_knob_maps_nothing(&mut r, "controller to session");
}

/// The draft listens for Bass: Volume; a stored row is then repicked to that target (the engine
/// disarms the draft). Returns the draft's target.
fn repick_a_row_onto_the_drafts_target(r: &mut Rig) -> ControlTarget {
    let pan = format!("track:{}:pan", r.drums.0);
    map_ranged(r, &pan, Scope::Session);
    r.open();
    r.draft_search("bass vol");
    r.key(Key::Enter);
    let bass_vol = r.session_target(r.bass, Control::Volume);
    assert_eq!(armed(r), Some(bass_vol.clone()), "the draft listens");
    let i = row_index(r, KB, "Drums: Pan");
    r.click(mid(r.hit(&i.to_string(), "target")));
    r.type_text("bass vol");
    r.key(Key::Enter);
    assert_eq!(session_view(r), [(bass_vol.to_string(), 7, 0.2, 0.8)], "the row moved");
    assert_eq!(armed(r), None, "the move disarmed the draft");
    assert!(r.app.midi_learn.edit.draft.is_some(), "the draft is still there, with its target");
    bass_vol
}

fn assert_the_moved_mapping_stays(r: &Rig, bass_vol: &ControlTarget, pushes: u64) {
    assert_eq!(session_view(r), [(bass_vol.to_string(), 7, 0.2, 0.8)], "source, range and mapping unchanged");
    assert_eq!(r.pushes(), pushes, "no undo step");
    assert!(r.app.midi_learn.edit.draft.is_none(), "the draft closes");
    assert_eq!(armed(r), None);
    let key = RowId { scope: Scope::Session, target: bass_vol.to_string(), port: String::new() };
    assert_eq!(r.app.midi_learn.edit.selected, Some(key), "the moved row is shown");
    assert!(r.drawn(&format!("Bass: Volume already has a mapping ({KB}, 1, CC 7). Learn changes its source.")), "and says why");
}

/// Review round 2, item 2: a draft that learns a target that got a mapping meanwhile jumps to it.
#[test]
fn a_draft_learning_a_target_that_got_a_mapping_jumps_to_it() {
    let mut r = Rig::new(1.5);
    let bass_vol = repick_a_row_onto_the_drafts_target(&mut r);
    let draft = r.hit("draft", "row");
    r.click(text_in(&r, "Learn", draft).center());
    assert_eq!(armed(&r), Some(bass_vol.clone()), "the draft listens again");
    let pushes = r.pushes();
    r.candidate(KB, SourceKind::Cc, 9);
    assert_the_moved_mapping_stays(&r, &bass_vol, pushes);
}

/// Review round 2, item 2: and a typed source.
#[test]
fn a_draft_with_a_typed_source_for_a_target_that_got_a_mapping_jumps_to_it() {
    let mut r = Rig::new(1.5);
    let bass_vol = repick_a_row_onto_the_drafts_target(&mut r);
    let pushes = r.pushes();
    draft_type_source(&mut r, &format!("{KB} (not connected)"), "9");
    assert_the_moved_mapping_stays(&r, &bass_vol, pushes);
}

/// Review round 2, item 3: Replace on a stored row leaves the draft's own waiting prompt.
#[test]
fn replace_on_a_stored_row_keeps_the_drafts_pending_conflict() {
    let mut r = Rig::new(1.5);
    let (d, b) = (r.drums.0, r.bass.0);
    session_map(&mut r, KB, 1, 7, &format!("track:{d}:volume"));
    session_map(&mut r, KB, 1, 8, &format!("track:{b}:volume"));
    r.map(KB, "strip:2:pan", 8, Scope::Profile);
    r.open();
    // The draft waits: CC 7 already drives Drums: Volume.
    r.click(mid(r.hit("add", "row")));
    draft_type_source(&mut r, &format!("{KB} (not connected)"), "7");
    r.click(mid(r.hit("draft", "target")));
    r.type_text("drums pan");
    r.key(Key::Enter);
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().conflict.is_some(), "the draft waits");
    // A stored row waits too: Bass: Volume to the Controller, where CC 8 drives Strip 2: Pan.
    let i = row_index(&r, KB, "Bass: Volume");
    let row = r.hit(&i.to_string(), "row");
    r.click(text_in(&r, "Session", row).center());
    r.click(r.last("Controller").center());
    assert!(r.app.midi_learn.edit.row_conflict.is_some(), "the row waits");
    let row = r.hit(&row_index(&r, KB, "Bass: Volume").to_string(), "row");
    r.click(text_in(&r, "Replace", row).center());
    assert!(r.app.midi_learn.edit.row_conflict.is_none());
    assert_eq!(profile_view(&r), [("strip:2:volume".to_string(), 8, 0.0, 1.0)], "the row replaced and moved");
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().conflict.is_some(), "the draft still waits for its own Replace");
}
