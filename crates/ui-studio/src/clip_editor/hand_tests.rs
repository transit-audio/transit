//! The audio editor's view moved by hand while the transport plays (ADR 0067 decision 9, amended for
//! #966).

use super::rig::{BAR, R};
use serde_json::json;
use transit_model::{ClipId, ClipLoop};

const START: i64 = 8 * BAR;

impl R {
    /// A one-bar clip at bar 9 looped to four bars, half a bar in view, playing near its start.
    fn playing_close() -> R {
        let mut r = R::new(2, 0, START, BAR);
        {
            let c = r.app.engine.session_mut().find_clip_mut(r.clip).unwrap();
            c.looping = Some(ClipLoop { start: 0, end: BAR });
            c.length = 4 * BAR;
        }
        r.frames(2);
        r.app.run("view.scroll", json!({"to": START - BAR})).unwrap();
        r.frames(2);
        assert!(r.app.open_clip(r.clip));
        r.frames(2);
        r.half_bar();
        r.app.run("transport.play", json!({"from": 0})).unwrap();
        r.at(BAR / 8);
        r
    }

    /// Half a bar in view from the clip's start.
    fn half_bar(&mut self) {
        let width = f64::from(self.l().well[2] - self.l().well[0]);
        self.app.clip_editor.view = super::view::View { spp: BAR as f64 / 2.0 / width, scroll: START as f64 };
        self.frames(1);
    }

    /// The transport at `rel` samples from the clip's start for one frame.
    fn at(&mut self, rel: i64) {
        self.app.sim.as_mut().expect("the simulated transport plays").0 = START + rel;
        self.frames(1);
    }

    /// Whether the view follows a playhead that goes from the cycle's first half to its second.
    fn follows(&mut self) -> bool {
        self.at(BAR / 8);
        let held = self.l().view;
        let mut moved = false;
        for k in [6, 7, 9, 14] {
            self.at(k * BAR / 8);
            moved |= self.l().view != held;
        }
        moved
    }

    fn well_mid(&self) -> (f32, f32) {
        super::rig::mid(self.l().well)
    }

    /// The wheel over the well, later in time or earlier, with the transport at `rel` when it turns.
    fn scroll_time(&mut self, later: bool, rel: i64) {
        self.app.sim.as_mut().unwrap().0 = START + rel;
        let p = self.well_mid();
        self.input("ui.scroll", json!({"x": p.0, "y": p.1, "unit": "line", "steps": 1, "dy": if later { -1 } else { 1 }}));
    }

    fn silence(&mut self, muted: bool, inactive: bool) {
        let (clip, track) = (self.clip, self.track);
        let s = self.app.engine.session_mut();
        s.find_clip_mut(clip).unwrap().muted = muted;
        s.track_mut(track).unwrap().inactive = inactive;
        self.frames(1);
    }
}

/// A scroll by the wheel, by Page Down and by a sideways ruler drag stops following, wherever the
/// playhead is; scrolling back, a cycle wrap and the repeats do not start it again.
#[test]
fn a_scroll_while_playing_stops_the_audio_editor_following() {
    for percent in [25, 49, 87] {
        let mut r = R::playing_close();
        assert!(r.follows(), "followed before the scroll");
        r.at(BAR / 8);
        let before = r.l().view.scroll;
        r.scroll_time(true, percent * BAR / 100);
        let held = r.l().view;
        assert!(held.scroll > before, "{percent}: the wheel scrolled");
        for k in 0..64 {
            r.at(k * BAR / 16);
            assert_eq!(r.l().view, held, "{percent}: the view stays where it was put");
        }
        for _ in 0..12 {
            if r.l().playhead.is_some() {
                break;
            }
            r.scroll_time(false, BAR / 8);
        }
        assert!(r.l().playhead.is_some(), "{percent}: back at the playhead");
        assert!(!r.follows(), "{percent}: scrolling back does not start it again");
    }
    let mut r = R::playing_close();
    r.click(r.well_mid());
    r.at(BAR / 8);
    r.key("PageDown", json!({}));
    assert!(!r.follows(), "Page Down");
    let mut r = R::playing_close();
    let from = super::rig::mid(r.l().ruler);
    r.at(BAR / 8);
    r.input("ui.drag", json!({"x": from.0, "y": from.1, "to_x": from.0 - 60.0, "to_y": from.1}));
    assert!(!r.follows(), "a sideways ruler drag");
}

/// Before the clip plays and while it is muted a scroll counts the same.
#[test]
fn a_scroll_before_the_audio_clip_plays_or_while_it_is_muted_stops_following_too() {
    let mut r = R::playing_close();
    r.scroll_time(true, -2 * BAR);
    let held = r.l().view;
    for k in 0..32 {
        r.at(k * BAR / 8);
        assert_eq!(r.l().view, held, "the clip plays and the view stays");
    }
    let mut r = R::playing_close();
    r.silence(true, false);
    r.scroll_time(true, BAR / 8);
    let held = r.l().view;
    r.silence(false, false);
    for k in 0..32 {
        r.at(k * BAR / 8);
        assert_eq!(r.l().view, held, "an unmute does not move the view");
    }
}

/// A zoom that keeps the playhead where following keeps it changes nothing, the keys' zoom about the
/// playhead included; one that puts it out of view stops following.
#[test]
fn a_zoom_stops_the_audio_editor_following_only_when_the_playhead_leaves_the_view() {
    let mut r = R::playing_close();
    r.click(r.well_mid());
    r.at(BAR / 8);
    r.key("+", json!({}));
    assert!(r.follows(), "+ zooms about the playhead");
    let zoom = |r: &mut R, x: f32| {
        let y = r.well_mid().1;
        r.at(BAR / 8);
        r.input("ui.zoom", json!({"x": x, "y": y, "factor": 3.0, "steps": 1}));
    };
    let mut r = R::playing_close();
    let x = r.l().playhead.unwrap();
    zoom(&mut r, x);
    assert!(r.follows(), "a pinch about the playhead");
    let mut r = R::playing_close();
    let x = r.l().well[2] - 4.0;
    zoom(&mut r, x);
    assert!(!r.follows(), "a pinch that leaves the playhead behind");
    // X goes back to the view before Zoom to Clip: a zoom by hand like any other.
    let mut r = R::playing_close();
    r.app.clip_editor.view.scroll = (START + BAR * 3 / 5) as f64;
    r.app.clip_editor.before_zoom = Some(r.app.clip_editor.view);
    r.half_bar();
    r.at(BAR / 8);
    r.app.clip_editor_zoom_back();
    r.frames(1);
    assert!(!r.follows(), "X to a view the playhead is not in");
}

/// What starts following again. Zoom to Clip shows the whole cycle, so the zoom that follows it is
/// put back by hand of the test, not of the user.
#[test]
fn a_start_a_locate_opening_and_zoom_to_clip_start_the_audio_editor_following_again() {
    type Resume = fn(&mut R);
    let ways: [(&str, Resume); 5] = [
        ("stop and play", |r| {
            r.app.run("transport.stop", json!({})).unwrap();
            r.frames(1);
            r.app.run("transport.play", json!({"from": 0})).unwrap();
        }),
        ("a locate", |r| {
            r.app.run("transport.locate", json!({"at": 0})).unwrap();
        }),
        ("a click on the ruler", |r| {
            let ruler = r.l().ruler;
            r.click((ruler[0] + 40.0, ruler[1] + 6.0));
        }),
        ("a double-click on the open clip", |r| {
            let clip: ClipId = r.clip;
            r.double_click(clip);
        }),
        ("Zoom to Clip", |r| r.app.clip_editor_zoom_to_clip()),
    ];
    for (what, resume) in ways {
        let mut r = R::playing_close();
        r.scroll_time(true, BAR / 8);
        assert!(!r.follows(), "{what}: stopped by the scroll");
        resume(&mut r);
        assert!(r.app.is_playing(), "{what}");
        r.half_bar();
        assert!(r.follows(), "{what}: followed again");
    }
}

/// Each editor keeps its own: a scroll in the audio editor leaves the piano roll following.
#[test]
fn the_editors_stop_following_apart() {
    let mut r = R::playing_close();
    r.scroll_time(true, BAR / 8);
    assert!(r.app.clip_editor.hand.stopped());
    assert!(!r.app.keys.hand.stopped());
}

/// With no moving playhead drawn, the keys' zoom keeps the standing edit cursor in place, not the
/// transport's hidden position; with neither in view, the view's center.
#[test]
fn the_keyboard_zoom_keeps_the_standing_cursor_when_no_playhead_moves() {
    for (muted, inactive) in [(true, false), (false, true)] {
        let mut r = R::playing_close();
        r.app.set_cursor(START + BAR * 3 / 8, None);
        r.silence(muted, inactive);
        r.at(BAR / 8);
        assert!(!r.l().playhead_moving);
        let x = r.l().playhead.expect("the standing cursor is in view");
        r.click(r.well_mid());
        r.at(BAR / 8);
        r.key("+", json!({}));
        let zoomed = r.l().playhead.expect("the cursor is still in view");
        assert!((zoomed - x).abs() < 0.5, "muted {muted}, inactive {inactive}: the cursor stays at {x}, not {zoomed}");
        // Out of view: about the center.
        r.half_bar();
        r.app.set_cursor(START + 3 * BAR, None);
        r.at(BAR / 8);
        let v = r.l().view;
        let center = v.scroll + v.span(r.l().well[2] - r.l().well[0]) / 2.0;
        r.app.clip_editor_zoom(0.5);
        let z = r.app.clip_editor.view;
        assert!((z.scroll + z.span(r.l().well[2] - r.l().well[0]) / 2.0 - center).abs() < 1.0, "about the center");
    }
}

/// A zoom already at its limit changes nothing, also where the playhead is out of view: the pinch, the
/// keys and the ruler.
#[test]
fn a_zoom_at_its_limit_does_not_stop_the_audio_editor_following() {
    for finest in [true, false] {
        let mut r = R::playing_close();
        r.click(r.well_mid());
        // Before the clip.
        r.at(-2 * BAR);
        let limits = r.l().zoom_limits;
        r.app.clip_editor.view.spp = if finest { limits.0 } else { limits.1 };
        r.app.clip_editor.view.scroll = START as f64;
        r.frames(1);
        assert_eq!(r.l().zoom_limits, limits);
        let held = r.l().view;
        let p = r.well_mid();
        r.input("ui.zoom", json!({"x": p.0, "y": p.1, "factor": if finest { 2.0 } else { 0.5 }, "steps": 1}));
        assert!(!r.app.clip_editor.hand.stopped(), "a pinch, finest {finest}");
        r.key(if finest { "+" } else { "-" }, json!({}));
        assert!(!r.app.clip_editor.hand.stopped(), "a key, finest {finest}");
        let from = super::rig::mid(r.l().ruler);
        r.input("ui.drag", json!({"x": from.0, "y": from.1, "to_x": from.0, "to_y": from.1 + if finest { 40.0 } else { -40.0 }}));
        assert!(!r.app.clip_editor.hand.stopped(), "the ruler, finest {finest}");
        let v = r.l().view;
        assert_eq!(v.spp, held.spp);
        assert!((v.scroll - held.scroll).abs() < 0.01 * v.spp, "the view stays: {v:?}");
        r.input("ui.zoom", json!({"x": p.0, "y": p.1, "factor": if finest { 0.5 } else { 2.0 }, "steps": 1}));
        assert!(r.app.clip_editor.hand.stopped(), "away from the limit, finest {finest}");
    }
}

/// On the bar ruler, 6 points sideways of the press make a drag a scroll, also when it comes back;
/// less is a zoom, judged when it is let go.
#[test]
fn a_bar_ruler_drag_is_a_scroll_from_six_points_sideways() {
    let ways: [(&[f32], bool); 5] = [(&[5.99], false), (&[-5.99], false), (&[6.0], true), (&[-6.0], true), (&[8.0, 0.0], true)];
    for (way, scrolls) in ways {
        let mut r = R::playing_close();
        r.at(BAR / 8);
        let from = super::rig::mid(r.l().ruler);
        let from = egui::pos2(from.0.round(), from.1.round());
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut events = vec![egui::Event::PointerMoved(from), button(from, true)];
        events.extend(way.iter().map(|dx| egui::Event::PointerMoved(from + egui::vec2(*dx, 10.0))));
        for event in events {
            r.app.synthetic.push(event);
            r.frames(1);
        }
        assert_eq!(r.app.clip_editor.hand.stopped(), scrolls, "{way:?}, held");
        r.app.synthetic.push(button(from + egui::vec2(way[way.len() - 1], 10.0), false));
        r.frames(2);
        assert!(r.l().playhead.is_some(), "{way:?}");
        assert_eq!(r.app.clip_editor.hand.stopped(), scrolls, "{way:?}, let go");
    }
}

/// A bar ruler zoom that comes back to where it was pressed leaves the view as it was: with the
/// playhead out of view too, following goes on.
#[test]
fn a_bar_ruler_zoom_there_and_back_does_not_stop_following() {
    for (way, stops) in [(&[30.0][..], true), (&[30.0, 0.0], false), (&[-30.0, 10.0, 0.0], false)] {
        let mut r = R::playing_close();
        // Before the clip.
        r.at(-2 * BAR);
        let held = r.l().view;
        let from = super::rig::mid(r.l().ruler);
        let from = egui::pos2(from.0.round(), from.1.round());
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut events = vec![egui::Event::PointerMoved(from), button(from, true)];
        events.extend(way.iter().map(|dy| egui::Event::PointerMoved(from + egui::vec2(0.0, *dy))));
        for event in events {
            r.app.synthetic.push(event);
            r.frames(1);
        }
        assert!(!r.app.clip_editor.hand.stopped(), "{way:?}, held");
        r.app.synthetic.push(button(from + egui::vec2(0.0, way[way.len() - 1]), false));
        r.frames(2);
        assert_eq!(r.l().view == held, !stops, "{way:?}: {held:?}, {:?}", r.l().view);
        assert_eq!(r.app.clip_editor.hand.stopped(), stops, "{way:?}, let go");
    }
}

/// X brings back the view from before Zoom to Clip, not that it was moved by hand: it counts as a zoom.
#[test]
fn going_back_from_zoom_to_clip_brings_back_only_the_view() {
    let mut r = R::playing_close();
    r.scroll_time(true, BAR / 8);
    assert!(r.app.clip_editor.hand.stopped());
    r.half_bar();
    let before = r.app.clip_editor.view;
    r.app.clip_editor_zoom_to_clip();
    r.at(BAR / 8);
    assert!(!r.app.clip_editor.hand.stopped());
    r.app.clip_editor_zoom_back();
    r.at(BAR / 8);
    assert_eq!(r.l().view, before);
    assert!(!r.app.clip_editor.hand.stopped(), "the playhead is in view");
}

/// X with the view already back where it was changes nothing, also with the playhead out of view.
#[test]
fn going_back_to_the_view_as_it_is_does_not_stop_following() {
    for back in [true, false] {
        let mut r = R::playing_close();
        let before = r.app.clip_editor.view;
        r.app.clip_editor_zoom_to_clip();
        // Before the clip.
        r.at(-2 * BAR);
        assert_ne!(r.l().view, before);
        if back {
            r.app.clip_editor.view = before;
            r.frames(1);
        }
        r.app.clip_editor_zoom_back();
        r.at(-2 * BAR);
        assert_eq!(r.l().view, before);
        assert_eq!(r.app.clip_editor.hand.stopped(), !back, "brought back by hand first: {back}");
    }
}
