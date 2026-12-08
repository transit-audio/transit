#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Adding and editing mappings in the MIDI Mappings window (#142), driven like a user: clicks,
//! typed text and keys on the window, the controller's messages fed in as the `MapMsg`s the
//! worker would publish. No device.
use super::*;
use crate::midi_learn::{self, Origin, RowId};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2};
use transit_model::{Control, ControlTarget, Scope, SourceKind, Strip};
use transit_playback::MapMsg;

pub(crate) const KB: &str = "Keyboard Controller";
pub(crate) const P1: &str = "USB MIDI Interface Port 1";

pub(crate) struct Rig {
    pub(crate) app: StudioApp,
    pub(crate) ctx: egui::Context,
    pub(crate) time: f64,
    pub(crate) screen: (f32, f32),
    pub(crate) drums: TrackId,
    pub(crate) bass: TrackId,
    /// The text shapes of the last frame as (text, rect).
    pub(crate) texts: Vec<(String, Rect)>,
}

fn collect_text(shape: &egui::epaint::Shape, f: &mut dyn FnMut(&str, Rect)) {
    match shape {
        egui::epaint::Shape::Text(t) => f(t.galley.text(), t.visual_bounding_rect()),
        egui::epaint::Shape::Vec(v) => v.iter().for_each(|s| collect_text(s, f)),
        _ => {}
    }
}

pub(crate) fn mid(r: [f32; 4]) -> Pos2 {
    pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}

impl Rig {
    pub(crate) fn new(ppp: f32) -> Self {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        let mut track = |name: &str| {
            TrackId(app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
        };
        let drums = track("Drums");
        let bass = track("Bass");
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        let mut r = Rig { app, ctx, time: 1.0, screen: (1920.0 / ppp, 1080.0 / ppp), drums, bass, texts: Vec::new() };
        r.frames(3);
        r
    }

    pub(crate) fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(self.screen.0, self.screen.1))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        for c in &out.shapes {
            collect_text(&c.shape, &mut |t, r| texts.push((t.to_string(), r)));
        }
        self.texts = texts;
    }

    pub(crate) fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    pub(crate) fn open(&mut self) {
        self.app.run("window.midi_mappings", json!({"value": true})).unwrap();
        self.frames(6);
    }

    pub(crate) fn click(&mut self, at: Pos2) {
        let b = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![b(true)]);
        self.frame(vec![b(false)]);
        self.frames(3);
    }

    pub(crate) fn key(&mut self, key: Key) {
        let k = |pressed| Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE };
        self.frame(vec![k(true)]);
        self.frame(vec![k(false)]);
        self.frames(3);
    }

    pub(crate) fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())]);
        self.frames(3);
    }

    pub(crate) fn hit(&self, row: &str, what: &str) -> [f32; 4] {
        self.app.midi_learn.edit.hit(row, what).unwrap_or_else(|| panic!("{row} {what} in {:?}", self.app.midi_learn.edit.hits))
    }

    pub(crate) fn text(&self, want: &str) -> Rect {
        self.texts
            .iter()
            .find(|(t, _)| t == want)
            .map(|x| x.1)
            .unwrap_or_else(|| panic!("{want:?} is drawn in {:?}", self.texts.iter().map(|x| x.0.clone()).collect::<Vec<_>>()))
    }

    /// The last of the texts `want` drawn (the draft row is under the list, a popup over it).
    pub(crate) fn last(&self, want: &str) -> Rect {
        self.texts
            .iter()
            .rev()
            .find(|(t, _)| t == want)
            .map(|x| x.1)
            .unwrap_or_else(|| panic!("{want:?} is drawn in {:?}", self.texts.iter().map(|x| x.0.clone()).collect::<Vec<_>>()))
    }

    pub(crate) fn drawn(&self, want: &str) -> bool {
        self.texts.iter().any(|(t, _)| t == want)
    }

    pub(crate) fn map(&mut self, port: &str, target: &str, cc: u8, scope: Scope) {
        self.app
            .run("midi.map", json!({"source": {"port": port, "channel": 1, "kind": "cc", "number": cc}, "target": target, "scope": scope}))
            .unwrap();
    }

    pub(crate) fn candidate(&mut self, port: &str, kind: SourceKind, number: u8) {
        let msgs = vec![MapMsg::Candidate { port: port.into(), channel: 0, kind, number }];
        self.app.midi_learn_apply((0, msgs), 0.0);
        self.frames(3);
    }

    pub(crate) fn picker_item(&self, label: &str) -> [f32; 4] {
        let m = &self.app.midi_learn.edit.menu;
        m.iter()
            .find(|i| i.label == label)
            .map(|i| i.rect)
            .unwrap_or_else(|| panic!("{label:?} in {:?}", m.iter().map(|i| i.label.clone()).collect::<Vec<_>>()))
    }

    /// Add mapping, then the search text, ready to choose.
    pub(crate) fn draft_search(&mut self, query: &str) {
        if self.app.midi_learn.edit.draft.is_none() {
            let add = self.hit("add", "row");
            self.click(mid(add));
        }
        assert!(self.app.midi_learn.edit.draft.is_some(), "a draft row opened");
        self.type_text(query);
    }

    pub(crate) fn pushes(&self) -> u64 {
        self.app.engine.undo_pushes()
    }

    pub(crate) fn session_target(&self, t: TrackId, c: Control) -> ControlTarget {
        ControlTarget { strip: Strip::Track(t), control: c }
    }
}

/// 2a to 2e and the keyboard path (4a): Add mapping, type, Enter, move a knob; the mapping is stored
/// as one undo step and the next draft row is ready with its Target field focused.
#[test]
fn add_mapping_type_enter_and_a_knob_store_the_mapping_and_ready_the_next_row() {
    let mut r = Rig::new(1.5);
    let p1 = format!("track:{}:pan", r.drums.0);
    r.map(P1, &p1, 10, Scope::Session);
    r.open();
    assert!(r.drawn("Add mapping"));
    r.draft_search("bass vol");
    assert_eq!(r.app.midi_learn.edit.query, "bass vol", "the typed letters open the picker's search");
    r.picker_item("Bass: Volume");
    r.key(Key::Enter);
    let want = r.session_target(r.bass, Control::Volume);
    assert_eq!(r.app.midi_learn.edit.draft.as_ref().unwrap().target, Some(want.clone()));
    assert_eq!(r.app.engine.learn().unwrap().target, want, "choosing the target listens at once");
    assert_eq!(r.app.midi_learn.edit.learning, Some(Origin::Draft));
    assert!(r.drawn("Waiting for a control...") && r.drawn("Listening..."));
    let before = r.pushes();
    r.candidate(KB, SourceKind::Cc, 7);
    let m = r.app.engine.session().midi_mappings.for_target(&want).cloned().expect("stored");
    assert_eq!((m.source.port.as_str(), m.source.channel, m.source.number), (KB, Some(0), 7));
    assert_eq!(r.pushes(), before + 1, "one undo step, as a right-click learn");
    let d = r.app.midi_learn.edit.draft.clone().expect("the next draft row is ready");
    assert!(d.target.is_none() && d.device.is_none());
    assert!(r.ctx.egui_wants_keyboard_input(), "its Target field has the keyboard");
    assert_eq!(r.app.midi_learn.edit.selected, Some(RowId::new(Scope::Session, &want, KB)));
}

/// 2f, 3c and decision 7: a source typed into the draft row, a note by name; leaving a stored row's
/// field without a change does nothing and adds no undo step.
#[test]
fn a_typed_source_commits_and_a_note_takes_its_name() {
    let mut r = Rig::new(1.5);
    let vol = format!("track:{}:volume", r.drums.0);
    r.map(P1, &vol, 7, Scope::Session);
    r.open();
    r.draft_search("bass pan");
    r.key(Key::Enter);
    r.key(Key::Escape);
    assert!(r.app.engine.learn().is_none(), "Escape stops listening");
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().target.is_some(), "the draft keeps its target");
    r.click(mid(r.hit("draft", "row")) - egui::vec2(mid(r.hit("draft", "row")).x - r.hit("draft", "text")[0] - 10.0, 0.0));
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().editing, "clicking Port opens the editors");
    // Port: the saved mapping's port, not connected.
    let port_face = r.last("Port");
    r.click(port_face.center());
    let item = r.text(&format!("{P1} (not connected)"));
    r.click(item.center());
    assert_eq!(r.app.midi_learn.edit.draft.as_ref().unwrap().source.port, P1);
    // Kind: Note.
    let cc = r.text("CC");
    r.click(cc.center());
    let note = r.last("Note");
    r.click(note.center());
    // The number field: a note name.
    r.click(mid(r.hit("draft", "number")));
    let before = r.pushes();
    r.type_text("C3");
    r.key(Key::Enter);
    let pan = r.session_target(r.bass, Control::Pan);
    let m = r.app.engine.session().midi_mappings.for_target(&pan).cloned().expect("the typed source is stored");
    assert_eq!((m.source.port.as_str(), m.source.kind, m.source.number, m.source.channel), (P1, SourceKind::Note, 60, None));
    assert_eq!(r.pushes(), before + 1);
    // A stored row: open its source editors and leave without a change.
    let rows = midi_learn::rows(&r.app);
    let i = rows.iter().position(|x| x.target == "Drums: Volume").unwrap();
    r.click(mid(r.hit(&i.to_string(), "row")) - egui::vec2(mid(r.hit(&i.to_string(), "row")).x - r.hit(&i.to_string(), "text")[0] - 10.0, 0.0));
    assert!(r.app.midi_learn.edit.row_source.is_some(), "the row's editors open");
    let before = r.pushes();
    let away = pos2(r.screen.0 - 20.0, r.screen.1 - 20.0);
    r.click(away);
    assert!(r.app.midi_learn.edit.row_source.is_none(), "a press elsewhere ends them");
    assert_eq!(r.pushes(), before, "no change, no undo step");
    // The same with Enter in the number field (opened from the Source cell, which focuses it).
    r.click(r.text("CC 7").center());
    assert!(r.app.midi_learn.edit.row_source.is_some(), "the Source cell opens the editors");
    assert!(r.ctx.egui_wants_keyboard_input(), "the number field has the keyboard");
    r.key(Key::Enter);
    assert!(r.app.midi_learn.edit.row_source.is_none(), "Enter ends them");
    assert_eq!(r.pushes(), before, "Enter without a change adds no undo step");
    let m = r.app.engine.session().midi_mappings.for_target(&vol.parse().unwrap()).cloned().unwrap();
    assert_eq!((m.source.port.as_str(), m.source.number), (P1, 7));
}

/// 5a and decision 1: a source another mapping drives waits for Replace or Cancel; nothing is stored
/// until Replace, which moves it in one undo step.
#[test]
fn a_source_already_in_use_waits_for_replace_or_cancel() {
    let mut r = Rig::new(1.5);
    let pan = format!("track:{}:pan", r.drums.0);
    r.map(KB, &pan, 10, Scope::Session);
    r.open();
    r.draft_search("bass vol");
    r.key(Key::Enter);
    r.candidate(KB, SourceKind::Cc, 10);
    let c = r.app.midi_learn.edit.draft.as_ref().unwrap().conflict.clone().expect("the row waits");
    assert_eq!(c.text, "Keyboard Controller ch 1 CC 10 already drives Drums: Pan. Replace moves it to this target and removes that mapping.");
    assert_eq!(r.app.engine.session().midi_mappings.len(), 1, "nothing stored yet");
    assert!(r.app.engine.learn().is_none());
    assert!(r.drawn("Replace") && r.drawn("Cancel"));
    r.click(r.text("Cancel").center());
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().conflict.is_none());
    assert_eq!(r.app.engine.session().midi_mappings.len(), 1);
    // Again, and Replace.
    r.click(r.last("Learn").center());
    r.candidate(KB, SourceKind::Cc, 10);
    let before = r.pushes();
    r.click(r.text("Replace").center());
    let s = &r.app.engine.session().midi_mappings;
    assert_eq!(s.len(), 1);
    assert_eq!(s.for_target(&r.session_target(r.bass, Control::Volume)).map(|m| m.source.number), Some(10));
    assert_eq!(r.pushes(), before + 1);
}

/// 5b and decision 2: the picker marks a mapped target, and choosing it jumps to its row.
#[test]
fn a_target_that_has_a_mapping_is_marked_and_jumps_to_its_row() {
    let mut r = Rig::new(1.5);
    let vol = format!("track:{}:volume", r.drums.0);
    r.app.run("midi.map", json!({"source": {"port": P1, "channel": "any", "kind": "cc", "number": 7}, "target": vol})).unwrap();
    r.open();
    r.draft_search("drums vol");
    let item = r.picker_item("Drums: Volume");
    r.frame(vec![Event::PointerMoved(mid(item))]);
    r.time += 1.0;
    r.frames(3);
    assert!(r.drawn(&format!("Mapped to {P1} any ch CC 7.")), "the link glyph's hover names the source");
    r.click(mid(item));
    assert!(r.app.midi_learn.edit.draft.is_none(), "the draft closes");
    assert!(r.app.engine.learn().is_none(), "no second mapping is learned");
    let key = RowId { scope: Scope::Session, target: vol.clone(), port: String::new() };
    assert_eq!(r.app.midi_learn.edit.selected, Some(key));
    let note = format!("Drums: Volume already has a mapping ({P1}, any, CC 7). Learn changes its source.");
    assert!(r.drawn(&note), "the row says so");
    assert!(r.hit("0", "bar")[2] > 0.0, "the row is selected");
}

/// 5c: a plug-in mapping whose device left its slot is shown unassigned and is repicked in one
/// undo step, keeping its source.
#[test]
fn an_unassigned_mapping_is_marked_and_a_new_target_keeps_its_source() {
    let mut r = Rig::new(1.5);
    r.app.add_device(r.bass, "eq_7band").unwrap();
    r.map(KB, &format!("track:{}:plugin:a:mid_gain", r.bass.0), 74, Scope::Session);
    r.app.engine.session_mut().track_mut(r.bass).unwrap().mixer.inserts[0] = None;
    r.open();
    let row = midi_learn::rows(&r.app)[0].clone();
    assert!(!row.assigned);
    let target = r.hit("0", "target");
    r.frame(vec![Event::PointerMoved(mid(target))]);
    r.time += 1.0;
    r.frames(3);
    assert!(r.drawn(midi_learn::UNASSIGNED_TIP));
    r.click(mid(target));
    r.type_text("bass vol");
    r.key(Key::Enter);
    let s = &r.app.engine.session().midi_mappings;
    assert_eq!(s.len(), 1);
    let m = s.for_target(&r.session_target(r.bass, Control::Volume)).cloned().expect("moved");
    assert_eq!(m.source.number, 74);
    // One undo step puts the old target back whole: the move is one step, not an unmap and a map.
    assert!(r.app.engine.undo());
    let s = &r.app.engine.session().midi_mappings;
    assert_eq!(
        s.iter().map(|m| (m.target.to_string(), m.source.number)).collect::<Vec<_>>(),
        [(format!("track:{}:plugin:a:mid_gain", r.bass.0), 74)]
    );
}

/// 5d: the empty window says how to add one and has the draft row ready; Escape discards it.
#[test]
fn the_empty_window_has_its_line_and_a_ready_draft() {
    let mut r = Rig::new(1.5);
    r.open();
    assert!(r.drawn(midi_learn::EMPTY_TEXT));
    assert!(r.app.midi_learn.edit.draft.is_some());
    assert!(r.ctx.egui_wants_keyboard_input(), "Target is focused");
    r.key(Key::Escape);
    assert!(r.app.midi_learn.edit.draft.is_none(), "Escape discards the empty draft");
    assert!(r.drawn("Add mapping"));
}

/// 4a: Escape closes the picker first, then a second Escape discards the empty draft row.
#[test]
fn escape_closes_the_picker_then_discards_the_empty_draft() {
    let mut r = Rig::new(1.5);
    r.map(P1, &format!("track:{}:pan", r.drums.0), 1, Scope::Session);
    r.open();
    r.draft_search("vol");
    assert!(!r.app.midi_learn.edit.menu.is_empty(), "the picker is open");
    r.key(Key::Escape);
    assert!(r.app.midi_learn.edit.picker.is_none() && r.app.midi_learn.edit.menu.is_empty(), "the first Escape closes the picker");
    assert!(r.app.midi_learn.edit.draft.is_some(), "and keeps the draft");
    r.key(Key::Escape);
    assert!(r.app.midi_learn.edit.draft.is_none(), "the second discards it");
    assert!(r.drawn("Add mapping"));
}

/// 4b and decision 8: after a device parameter, the next draft stays on that device until its chip
/// is let go.
#[test]
fn the_next_draft_stays_on_the_device_just_mapped() {
    let mut r = Rig::new(1.5);
    r.app.add_device(r.bass, "eq_7band").unwrap();
    r.map(P1, &format!("track:{}:pan", r.drums.0), 1, Scope::Session);
    r.open();
    let name = transit_dsp::plugin_info("eq_7band").unwrap().param("mid_gain").unwrap().name.to_lowercase();
    r.draft_search(&name);
    r.key(Key::Enter);
    r.candidate(KB, SourceKind::Cc, 20);
    let d = r.app.midi_learn.edit.draft.clone().unwrap();
    assert_eq!(d.device, Some((r.bass, 0)));
    r.hit("draft", "chip");
    r.type_text("a");
    let items: Vec<String> = r.app.midi_learn.edit.menu.iter().map(|i| i.value.clone()).collect();
    assert!(!items.is_empty() && items.iter().all(|v| v.starts_with("plugin:a:")), "only the device's parameters: {items:?}");
    r.key(Key::Escape);
    let chip = r.hit("draft", "chip");
    r.click(pos2(chip[2] - 8.0, (chip[1] + chip[3]) / 2.0));
    assert_eq!(r.app.midi_learn.edit.draft.as_ref().unwrap().device, None, "the chip's x lets go");
}

/// 2g: a transport target locks Scope to Controller and is stored for this computer.
#[test]
fn a_transport_target_locks_scope_to_controller() {
    let mut r = Rig::new(1.5);
    r.map(P1, &format!("track:{}:pan", r.drums.0), 1, Scope::Session);
    r.open();
    r.draft_search("play");
    r.key(Key::Enter);
    let d = r.app.midi_learn.edit.draft.clone().unwrap();
    assert_eq!(d.scope, Scope::Profile);
    assert!(r.drawn("Momentary") && r.drawn("Consumed") && r.drawn("Controller"));
    assert!(r.app.engine.learn().is_some());
    // Listening... cancels and keeps the target.
    r.click(r.text("Listening...").center());
    assert!(r.app.engine.learn().is_none());
    assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().target.is_some());
    r.click(r.last("Learn").center());
    r.candidate(KB, SourceKind::Note, 36);
    let t = r.app.engine.midi_transport();
    assert!(t.values().any(|p| p.mappings.iter().any(|m| m.target.to_string() == "transport:play" && m.source.number == 36)), "{t:?}");
}

/// Decision 4: a controller-scope mapping to a track names the strip position; a session one the track.
#[test]
fn a_controller_scope_row_names_the_strip_position() {
    let mut r = Rig::new(1.5);
    r.map(KB, &format!("track:{}:pan", r.bass.0), 1, Scope::Profile);
    r.map(KB, &format!("track:{}:pan", r.drums.0), 2, Scope::Session);
    r.open();
    let targets: Vec<String> = midi_learn::rows(&r.app).into_iter().map(|x| x.target).collect();
    assert_eq!(targets, ["Drums: Pan", "Strip 2: Pan"]);
    assert!(r.drawn("Strip 2: Pan"));
}

/// The Scope cell moves a mapping between the session and this computer's profile.
#[test]
fn the_scope_cell_moves_a_mapping_to_the_controller_profile() {
    let mut r = Rig::new(1.5);
    r.map(KB, &format!("track:{}:volume", r.drums.0), 7, Scope::Session);
    r.open();
    r.click(r.text("Session").center());
    let controller = r.last("Controller");
    r.click(controller.center());
    assert!(r.app.engine.session().midi_mappings.is_empty());
    let p = r.app.engine.midi_profile();
    assert_eq!(p.iter().map(|m| (m.target.to_string(), m.source.number)).collect::<Vec<_>>(), [("strip:1:volume".to_string(), 7)]);
}

/// Decision 3: the Port list is the connected inputs, then the saved ports that are not, marked.
#[test]
fn the_port_list_marks_saved_ports_that_are_not_connected() {
    let connected = [KB.to_string()];
    let saved = [P1.to_string(), KB.to_string(), P1.to_string()];
    assert_eq!(midi_learn::port_choices(&connected, &saved), [(KB.to_string(), KB.to_string()), (P1.to_string(), format!("{P1} (not connected)"))]);
}

/// The maintainer's 2026-12-08 change: every row's text starts at one left inset (the header, the
/// rows, the draft row and the Add mapping row), and a lit row's signal edge sits inside it, at
/// least the field padding (8) clear of the text.
#[test]
fn every_row_shares_the_left_inset_and_the_signal_edge_clears_the_text() {
    for ppp in [1.0, 1.5, 2.0] {
        let mut r = Rig::new(ppp);
        r.map(KB, &format!("track:{}:volume", r.drums.0), 7, Scope::Session);
        r.map(P1, &format!("track:{}:pan", r.bass.0), 10, Scope::Session);
        r.open();
        let add = r.hit("add", "text")[0];
        // Select a row through a jump, and open the draft row.
        r.draft_search("drums vol");
        r.key(Key::Enter);
        r.click(mid(r.hit("add", "row")));
        r.frames(2);
        let header = r.texts.iter().filter(|(t, _)| t == "Port").map(|x| x.1.min.x).fold(f32::MAX, f32::min);
        let kb = r.text(KB).min.x;
        let p1 = r.text(P1).min.x;
        let ghost = r.texts.iter().filter(|(t, _)| t == "Port").map(|x| x.1.min.x).fold(f32::MIN, f32::max);
        let pad = crate::tokens::chrome::FIELD_PADDING[1];
        for (what, x) in [("selected row", kb), ("plain row", p1), ("draft row", ghost), ("Add mapping", add)] {
            assert!((x - header).abs() <= 1.0, "{what} text at {x} vs the header's {header} at {ppp}");
        }
        for row in ["0", "draft"] {
            let bar = r.hit(row, "bar");
            let text = r.hit(row, "text")[0];
            assert!(bar[2] - bar[0] >= 1.9, "the {row} edge is drawn at {ppp}");
            assert!(text - bar[2] >= pad - 0.01, "the {row} text is {} clear of its edge at {ppp}", text - bar[2]);
        }
    }
}

/// The dialog layout gate (#735) with the editing states open: a waiting draft row, a stored row's
/// source editors, at 1x, 1.5x and 2x.
#[test]
fn the_editing_states_keep_every_button_whole() {
    for zoom in [1.0, 1.5, 2.0] {
        let mut r = Rig::new(zoom);
        let layer = crate::layout_gate::window("MIDI Mappings");
        crate::layout_gate::watch(&r.ctx, layer);
        r.map(KB, &format!("track:{}:pan", r.drums.0), 10, Scope::Session);
        r.map(P1, &format!("track:{}:volume", r.drums.0), 7, Scope::Session);
        r.app.ui.midi_mappings.size = [0.0, 0.0];
        r.open();
        r.draft_search("bass vol");
        r.key(Key::Enter);
        r.candidate(KB, SourceKind::Cc, 10);
        assert!(r.app.midi_learn.edit.draft.as_ref().unwrap().conflict.is_some());
        let row1 = r.hit("1", "row");
        r.click(pos2(r.hit("1", "text")[0] + 10.0, (row1[1] + row1[3]) / 2.0));
        assert!(r.app.midi_learn.edit.row_source.is_some());
        r.frames(2);
        crate::layout_gate::assert_clean(&r.ctx, layer);
    }
}
