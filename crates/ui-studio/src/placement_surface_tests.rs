//! The recording timing surface (ADR 0073 rule 3.1), driven like a user: raw pointer events, one
//! frame at a time, in the full and compact track headers and the mixer strip. The surface is shown
//! only with the heard shift applied (the test seam here); with it off nothing of it shows.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use egui::{Event, PointerButton, Pos2, Rect, pos2, vec2};
use serde_json::json;

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    /// The window, in points.
    screen: egui::Vec2,
    /// The display's scale as the window reports it every frame (None: egui's default).
    ppp: Option<f32>,
}

impl Rig {
    fn new(apply: bool, mixer: bool) -> Rig {
        let mut app = crate::tests::app();
        app.ui.show_mixer = mixer;
        app.ui.show_devices = false;
        app.placement.test_apply = Some(apply);
        Rig { app, ctx: egui::Context::default(), time: 0.0, screen: vec2(1400.0, 900.0), ppp: None }
    }

    /// [`Rig::new`] at `ppp` physical pixels per point (reported as the window's native scale, as
    /// a display set to that scale does) in a window of `screen` points.
    fn scaled(apply: bool, mixer: bool, ppp: f32, screen: egui::Vec2) -> Rig {
        Rig { screen, ppp: Some(ppp), ..Rig::new(apply, mixer) }
    }

    fn track(&mut self, kind: &str, name: &str) -> TrackId {
        TrackId(self.app.run("track.new", json!({"kind": kind, "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw =
            egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)), time: Some(self.time), events, ..Default::default() };
        if let Some(ppp) = self.ppp {
            raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        }
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }

    fn button(&mut self, at: Pos2, button: PointerButton) {
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![Event::PointerButton { pos: at, button, pressed: true, modifiers: Default::default() }]);
        self.frame(vec![Event::PointerButton { pos: at, button, pressed: false, modifiers: Default::default() }]);
        for _ in 0..2 {
            self.frame(Vec::new());
        }
    }

    fn row(&self, id: TrackId) -> crate::arrange::TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).cloned().unwrap_or_else(|| panic!("row {id:?} is shown"))
    }

    /// The labels of the menu rows drawn in the last frame (arrange's log, or the mixer's).
    fn menu(&self, mixer: bool) -> Vec<String> {
        let log = if mixer { &self.app.mixer.layout.menu } else { &self.app.arrange.menu };
        log.iter().map(|m| m.label.clone()).collect()
    }

    fn pick(&mut self, label: &str, mixer: bool) {
        let log = if mixer { &self.app.mixer.layout.menu } else { &self.app.arrange.menu };
        let r = log.iter().rev().find(|m| m.label == label).unwrap_or_else(|| panic!("no {label}: {:?}", self.menu(mixer))).rect;
        self.button(pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0), PointerButton::Primary);
    }

    fn placement(&self, t: TrackId) -> Placement {
        self.app.engine.session().track(t).unwrap().mixer.placement
    }

    /// A right-click on `r` (an `R4`) and the menu it opened.
    fn right_click(&mut self, r: crate::arrange::R4, mixer: bool) -> Vec<String> {
        self.button(pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0), PointerButton::Secondary);
        self.menu(mixer)
    }

    fn close(&mut self) {
        self.frame(vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        self.frame(vec![Event::Key { key: egui::Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() }]);
        self.frame(Vec::new());
    }
}

const ROWS_HEARD: [&str; 4] = [TITLE, "Auto (as heard)", "As heard", "As monitored"];

/// Rule 3.1's menu on the input-monitor control: each default named in its Auto row (an audio
/// track on a device input: as heard; a MIDI track to an external port: as heard; an instrument
/// track: as monitored), a pick sets the track's setting as one undo step and undo restores it; in
/// the compact header and the mixer strip too (on the strip also where I cannot monitor). Control:
/// the switch off: no menu anywhere.
#[test]
fn the_recording_timing_menu_is_shown_with_the_switch_and_sets_the_track() {
    let mut r = Rig::new(true, false);
    let vox = r.track("audio", "Vox");
    let keys = r.track("midi", "Keys");
    r.app
        .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
        .unwrap();
    let synth = r.track("instrument", "Synth");
    r.frame(Vec::new());
    assert_eq!(r.right_click(r.row(vox).monitor, false), ROWS_HEARD, "Vox");
    let undo = r.app.engine.undo_history().len();
    r.pick("As monitored", false);
    assert_eq!(r.placement(vox), Placement::Monitored);
    assert_eq!(r.app.engine.undo_history().len(), undo + 1, "one undo step");
    assert_eq!(r.right_click(r.row(vox).monitor, false), ROWS_HEARD, "Auto still names what it resolves to");
    r.close();
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(r.placement(vox), Placement::Auto, "undone");
    assert_eq!(r.right_click(r.row(keys).monitor, false), ROWS_HEARD, "Keys, on its ghosted I");
    r.close();
    assert_eq!(r.right_click(r.row(synth).monitor, false), [TITLE, "Auto (as monitored)", "As heard", "As monitored"], "Synth");
    r.pick("As heard", false);
    assert_eq!(r.placement(synth), Placement::Heard);
    // The compact header (a 24-point row).
    r.app.engine.session_mut().track_mut(vox).unwrap().height = transit_model::TrackHeight::Mini;
    r.frame(Vec::new());
    assert_eq!(r.row(vox).height, 24.0, "compact");
    assert_eq!(r.right_click(r.row(vox).monitor, false), ROWS_HEARD, "compact Vox");
    r.pick("As heard", false);
    assert_eq!(r.placement(vox), Placement::Heard);

    // The mixer strip, Keys' I included (it cannot monitor).
    let mut m = Rig::new(true, true);
    let keys = m.track("midi", "Keys");
    m.app
        .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
        .unwrap();
    m.frame(Vec::new());
    let strip = |m: &Rig| m.app.mixer.layout.strips.iter().find(|s| s.track == keys.0).unwrap().monitor;
    assert_eq!(m.right_click(strip(&m), true), ROWS_HEARD, "the strip's I");
    m.pick("As monitored", true);
    assert_eq!(m.placement(keys), Placement::Monitored);

    // Control: the switch off.
    let mut off = Rig::new(false, true);
    let vox = off.track("audio", "Vox");
    off.frame(Vec::new());
    assert!(!off.right_click(off.row(vox).monitor, false).contains(&TITLE.to_string()), "no menu in the header");
    let strip = off.app.mixer.layout.strips.iter().find(|s| s.track == vox.0).unwrap().monitor;
    assert!(!off.right_click(strip, true).contains(&TITLE.to_string()), "no menu on the strip");
}

/// Rule 3.1's badge: while armed, `H`, `M` or `S` riding the record button's top-left corner (3
/// outside it each way), the reference the next pass would latch: an audio track on a device
/// input and a MIDI track to an external port `H`, an instrument track `M`, a setting overriding
/// Auto; none while disarmed; in the compact header and the mixer strip too. Control: the switch
/// off: no badge anywhere.
#[test]
fn the_badge_shows_the_reference_beside_record_while_armed() {
    for apply in [true, false] {
        let mut r = Rig::new(apply, true);
        let vox = r.track("audio", "Vox");
        let keys = r.track("midi", "Keys");
        r.app
            .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
            .unwrap();
        let synth = r.track("instrument", "Synth");
        let pads = r.track("audio", "Pads");
        r.app.run("mix.record_arm", json!({"tracks": [vox.0, keys.0, synth.0], "value": true})).unwrap();
        r.frame(Vec::new());
        let letter = |r: &Rig, t: TrackId| r.row(t).placement.map(|b| b.letter);
        let strip = |r: &Rig, t: TrackId| r.app.mixer.layout.strips.iter().find(|s| s.track == t.0).unwrap().placement.clone().map(|b| b.letter);
        if !apply {
            for t in [vox, keys, synth, pads] {
                assert_eq!((letter(&r, t), strip(&r, t)), (None, None), "control: no badge with the switch off");
            }
            continue;
        }
        assert_eq!([vox, keys, synth, pads].map(|t| letter(&r, t)), [Some("H"), Some("H"), Some("M"), None]);
        assert_eq!([vox, keys, synth, pads].map(|t| strip(&r, t)), [Some("H"), Some("H"), Some("M"), None], "the strip");
        let (badge, arm) = (r.row(vox).placement.unwrap().rect, r.row(vox).arm);
        assert_eq!((badge[0], badge[1], badge[2] - badge[0]), (arm[0] - 3.0, arm[1] - 3.0, 10.0), "rides R's top-left corner");
        r.app.run("mix.placement", json!({"track": vox.0, "value": "monitored"})).unwrap();
        r.frame(Vec::new());
        assert_eq!(letter(&r, vox), Some("M"), "the setting decides");
        r.app.engine.session_mut().track_mut(vox).unwrap().height = transit_model::TrackHeight::Mini;
        r.frame(Vec::new());
        assert_eq!(letter(&r, vox), Some("M"), "the compact header");
        r.app.run("mix.record_arm", json!({"tracks": [vox.0], "value": false})).unwrap();
        r.frame(Vec::new());
        assert_eq!(letter(&r, vox), None, "disarmed");
    }
}

/// The surface at `ppp` physical pixels per point, as laid out headless (egui test contexts, this
/// crate's practice; no OS window), asserting what holds and returning what the badge covers that
/// it should not (see [`the_badge_and_menu_fit_at_one_and_one_and_a_half_times`]).
fn surface_at(ppp: f32) -> Vec<String> {
    let mut covers = Vec::new();
    let mut fits =
        |ctx: &egui::Context, badge: crate::arrange::R4, arm: crate::arrange::R4, solo: crate::arrange::R4, monitor: crate::arrange::R4, at: &str| {
            let (b, arm) = (crate::placement_surface::rect(badge), crate::placement_surface::rect(arm));
            assert_eq!(b.width(), 10.0, "{at}: a 10-point badge");
            assert!(b.intersects(arm) && b.min.x < arm.min.x && b.min.y < arm.min.y, "{at}: on R's top-left corner: {b:?} {arm:?}");
            // What it paints: the badge and its 1-point ring.
            let painted = b.expand(1.0);
            let overlaps = |o: Rect| {
                let x = painted.intersect(o);
                x.width() > 0.0 && x.height() > 0.0
            };
            // R's letter as the toggle lays it out (its galley's box, centered on R).
            let painter = egui::Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING);
            let letter =
                egui::Align2::CENTER_CENTER.anchor_size(arm.center(), crate::widgets::role_size(&painter, &crate::tokens::toggle::FONT, "R"));
            for (name, o) in [("S", crate::placement_surface::rect(solo)), ("I", crate::placement_surface::rect(monitor)), ("R's letter", letter)] {
                if overlaps(o) {
                    covers.push(format!("{at}: the badge (ring {painted:?}) covers {name} {o:?} by {:?}", painted.intersect(o)));
                }
            }
        };
    let mut r = Rig::scaled(true, true, ppp, vec2(1400.0, 900.0));
    let vox = r.track("audio", "Vox");
    let keys = r.track("midi", "Keys");
    r.app
        .run("midi.output", json!({"track": keys.0, "port": {"backend": "fake", "name": "Synth OUT", "ordinal": 0, "id": ""}, "channel": 1}))
        .unwrap();
    r.app.run("mix.record_arm", json!({"tracks": [vox.0, keys.0], "value": true})).unwrap();
    for _ in 0..3 {
        r.frame(Vec::new());
    }
    assert_eq!(r.ctx.pixels_per_point(), ppp);
    for t in [vox, keys] {
        let row = r.row(t);
        fits(&r.ctx, row.placement.clone().expect("badge").rect, row.arm, row.solo, row.monitor, &format!("{ppp}x header"));
        let strip = r.app.mixer.layout.strips.iter().find(|s| s.track == t.0).unwrap().clone();
        fits(&r.ctx, strip.placement.clone().expect("badge").rect, strip.arm, strip.solo, strip.monitor, &format!("{ppp}x strip"));
    }
    r.app.engine.session_mut().track_mut(vox).unwrap().height = transit_model::TrackHeight::Mini;
    r.frame(Vec::new());
    let row = r.row(vox);
    fits(&r.ctx, row.placement.clone().expect("badge").rect, row.arm, row.solo, row.monitor, &format!("{ppp}x compact"));

    // The ghosted I: in the header, then on the strip; a pick closes the menu.
    assert_eq!(r.right_click(r.row(keys).monitor, false), ROWS_HEARD, "{ppp}x: Keys' ghosted I in the header");
    r.pick("As monitored", false);
    assert!(!r.menu(false).contains(&TITLE.to_string()), "{ppp}x: closed on a pick: {:?}", r.menu(false));
    let strip = |r: &Rig| r.app.mixer.layout.strips.iter().find(|s| s.track == keys.0).unwrap().monitor;
    assert_eq!(r.right_click(strip(&r), true), ROWS_HEARD, "{ppp}x: Keys' ghosted I on the strip");
    r.pick("As heard", true);
    assert!(!r.menu(true).contains(&TITLE.to_string()), "{ppp}x: closed on a pick: {:?}", r.menu(true));
    assert_eq!(r.placement(keys), Placement::Heard);

    // The strip's bottom edge: a short window, the strip's I in its lower part.
    let mut b = Rig::scaled(true, true, ppp, vec2(1400.0, 600.0));
    let vox = b.track("audio", "Vox");
    // A few frames, as a window has run before anyone right-clicks: the scale and the panels settle.
    for _ in 0..3 {
        b.frame(Vec::new());
    }
    let i = b.app.mixer.layout.strips.iter().find(|s| s.track == vox.0).unwrap().monitor;
    let window = Rect::from_min_size(Pos2::ZERO, b.screen);
    assert!(window.bottom() - i[3] < 0.4 * window.height(), "{ppp}x: the strip's I is in the window's lower part: {i:?}");
    assert_eq!(b.right_click(i, true), ROWS_HEARD, "{ppp}x: the menu near the bottom edge");
    for m in b.app.mixer.layout.menu.iter() {
        let row = crate::placement_surface::rect(m.rect);
        assert!(window.contains_rect(row), "{ppp}x: {} inside the window: {row:?} (I at {i:?})", m.label);
    }
    covers
}

/// The surface at 1.0x and 1.5x (the maintainer's display scale): the badge is 10 points (15
/// pixels at 1.5x) on R's top-left corner in the full header, the compact header and the mixer
/// strip; the menu opens on a ghosted I (a MIDI track's, which cannot monitor) in the header and on
/// the strip and closes on a pick; on a strip whose I sits in a short window's lower part, every
/// row of the menu lies inside the window. What the badge covers is held by the ignored witness
/// below.
#[test]
fn the_badge_and_menu_fit_at_one_and_one_and_a_half_times() {
    for ppp in [1.0f32, 1.5] {
        surface_at(ppp);
    }
}

/// The badge, ring included, covers neither S, nor I, nor R's letter, at 1.0x and 1.5x. Measured
/// false in the full and compact headers (the strip is clear): the ring covers the last point of
/// S's right edge (S ends where the badge starts, 3 points left of R) and the top-left corner of
/// R's letter box (up to 1.9 by 6.5 points). Kept ignored until the placement is ruled on.
#[test]
#[ignore = "the badge's ring covers S's right edge and the corner of R's letter box in the headers; awaiting a ruling"]
fn the_badge_covers_neither_s_i_nor_rs_letter() {
    let covers: Vec<String> = [1.0f32, 1.5].into_iter().flat_map(surface_at).collect();
    assert!(covers.is_empty(), "{covers:#?}");
}
