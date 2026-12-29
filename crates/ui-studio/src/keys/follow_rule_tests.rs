//! When the piano roll follows (ADR 0067 decision 9, amended for #966): for the clips that sound,
//! and until the view is moved by hand.

use super::*;
use transit_model::Session;

/// What stops a clip from sounding while the transport plays.
#[derive(Debug, Clone, Copy)]
enum Silence {
    Muted,
    Inactive,
}

impl T {
    fn silence(&mut self, clip: ClipId, by: Silence, on: bool) {
        let s: &mut Session = self.app.engine.session_mut();
        match by {
            Silence::Muted => s.find_clip_mut(clip).unwrap().muted = on,
            Silence::Inactive => {
                let track = s.find_clip(clip).unwrap().0;
                s.track_mut(track).unwrap().inactive = on;
            }
        }
    }

    /// The bar 1 clip looped to bar 4 in front, and a one-bar clip at bar 3 and one at bar 6, each
    /// on a track of its own. Returns those two and the bar.
    fn three_open(&mut self) -> ([ClipId; 2], i64) {
        let bar = self.loop_to_bars(0, 4);
        let clips = [2, 5].map(|at| {
            let track = self.app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
            let (a, b) = (self.samples(at * bar), self.samples((at + 1) * bar));
            let r = self.app.run("midi.new_clip", json!({"tracks": [track], "start": a, "end": b})).unwrap();
            ClipId(r["clip"].as_u64().unwrap())
        });
        let first = self.clip;
        self.app.run("edit.select", json!({"clips": [first.0, clips[0].0, clips[1].0]})).unwrap();
        assert!(self.app.open_keys(first));
        self.frames(3);
        assert_eq!((self.app.keys.layout.clip, self.app.keys.layout.clips.len()), (Some(first.0), 3));
        (clips, bar)
    }

    fn no_playhead(&self) -> bool {
        self.app.keys.layout.playhead.is_none() && self.app.keys.layout.playhead_repeat.is_none()
    }
}

/// A clip that makes no sound shows no moving playhead and is not followed, as in the audio editor;
/// from the frame it sounds again, it is.
#[test]
fn a_muted_clip_or_an_inactive_track_shows_no_moving_playhead_and_is_not_followed() {
    for by in [Silence::Muted, Silence::Inactive] {
        for looped in [false, true] {
            let mut t = T::open();
            let bar = if looped { t.loop_to_bars(0, 4) } else { t.clip_ticks() };
            t.view_bars(0.5);
            let held = t.view();
            let clip = t.clip;
            t.silence(clip, by, true);
            t.play();
            for k in 0..=40 {
                let rel = t.playhead_at(k * bar / 8);
                assert!(t.no_playhead(), "{by:?}, looped {looped}: no moving playhead at {rel}");
                assert_eq!(t.view(), held, "{by:?}, looped {looped}: the view stays at {rel}");
            }
            t.silence(clip, by, false);
            t.playhead_at(bar * 3 / 4);
            assert!(!t.no_playhead(), "{by:?}, looped {looped}: heard again");
            assert_ne!(t.view(), held, "{by:?}, looped {looped}: and followed");
        }
    }
}

/// Several clips open: a silent foreground folds nothing, and the clips that do sound are followed
/// at the transport's own position, from the earliest one's start up to the latest one's end, the
/// gap between them included.
#[test]
fn the_open_clips_that_sound_are_followed_when_the_foreground_does_not() {
    for by in [Silence::Muted, Silence::Inactive] {
        let mut t = T::open();
        let ([third, sixth], bar) = t.three_open();
        let first = t.clip;
        t.view_bars(1.01);
        let held = t.view();
        t.silence(first, by, true);
        t.play();
        // Bar 2: a repeat of the silent foreground, before the clips that sound.
        let rel = t.playhead_at(bar + bar / 2);
        assert_eq!(t.view(), held, "{by:?}: not followed at {rel}");
        assert!((t.drawn_playhead() - rel as f64).abs() < 2.0, "{by:?}: shown unfolded, at {}", t.drawn_playhead());
        assert_eq!(t.drawn_repeat(), None, "{by:?}");
        assert_eq!(t.view(), held);
        // The first tick of the bar 3 clip, the gap, the last tick of the bar 6 clip.
        for at in [2 * bar, 4 * bar + bar / 2, 6 * bar - bar / 16] {
            t.app.keys.scroll = 0.0;
            let rel = t.playhead_at(at);
            assert!(t.on_screen(rel), "{by:?}: followed at {rel}: {:?}", t.view());
        }
        // The bar 6 clip's end is outside.
        t.app.keys.scroll = 0.0;
        t.playhead_at(6 * bar);
        assert_eq!(t.view().0, 0.0, "{by:?}: past the last clip that sounds");
        // The bar 6 clip silent too: only the bar 3 clip's bar is followed.
        t.silence(sixth, by, true);
        t.playhead_at(5 * bar + bar / 2);
        assert_eq!(t.view().0, 0.0, "{by:?}: the bar 6 clip is silent");
        assert!(!t.no_playhead(), "{by:?}: another clip sounds, so the playhead moves");
        let rel = t.playhead_at(2 * bar + bar / 2);
        assert!(t.on_screen(rel), "{by:?}: {rel}");
        // None left.
        t.silence(third, by, true);
        let held = t.view();
        t.playhead_at(bar / 2);
        assert!(t.no_playhead(), "{by:?}: nothing open sounds");
        assert_eq!(t.view(), held, "{by:?}");
        // The foreground heard again folds and is followed on its cycle.
        t.silence(first, by, false);
        let rel = t.playhead_at(2 * bar + bar / 2);
        assert!(t.on_screen(rel - 2 * bar), "{by:?}: {rel}: {:?}", t.view());
    }
}

/// The view moved by hand while the transport plays (ADR 0067 decision 9, "Moving the view by hand").
impl T {
    /// A bar looped to `bars` bars, half a bar in view, playing near the clip's start.
    fn playing_close(bars: i64) -> (T, i64) {
        let mut t = T::open();
        let bar = t.loop_to_bars(0, bars);
        t.view_bars(0.5);
        t.play();
        t.playhead_at(bar / 8);
        (t, bar)
    }

    fn grid_mid(&self) -> (f32, f32) {
        mid(self.app.keys.layout.grid)
    }

    /// One wheel notch over the grid, sideways: later in time, or earlier. The transport is held at
    /// `at` for the frames the notch takes.
    fn scroll_time(&mut self, later: bool, at: i64) {
        let p = self.grid_mid();
        self.playhead_at(at);
        self.notch(p, json!({"dx": if later { -1 } else { 1 }}));
    }

    /// Whether the view follows a playhead that goes from the cycle's first half to its second.
    fn follows(&mut self, bar: i64) -> bool {
        self.playhead_at(bar / 8);
        let held = self.view();
        let mut moved = false;
        for k in [6, 7, 9, 14] {
            self.playhead_at(k * bar / 8);
            moved |= self.view() != held;
        }
        moved
    }
}

/// Any sideways scroll while the transport plays stops following, wherever the playhead then is: in
/// view, in the view's last 3 percent, or out of view. Scrolling back to it, a cycle wrap and the
/// clip's repeats do not start it again.
#[test]
fn a_sideways_scroll_while_playing_stops_following() {
    // Where the playhead is at the notch: early in the view, at its right edge, and out of it.
    for (what, percent) in [("in view", 25), ("at the edge", 49), ("out of view", 87)] {
        let (mut t, bar) = T::playing_close(4);
        assert!(t.follows(bar), "followed before the scroll");
        t.app.run("transport.stop", json!({})).unwrap();
        t.app.keys.scroll = 0.0;
        t.play();
        // Held on the view it scrolls: the frame that draws the playhead there does not page it.
        t.playhead_at(bar / 8);
        let at = t.samples(percent * bar / 100);
        t.app.sim.as_mut().unwrap().0 = at;
        let before = t.view().0;
        let p = t.grid_mid();
        t.notch(p, json!({"dx": -1}));
        let held = t.view();
        assert!(held.0 > before, "{what}: the wheel scrolled");
        for k in 0..64 {
            t.playhead_at(k * bar / 16);
            assert_eq!(t.view(), held, "{what}: the view stays where it was put");
        }
        // Back to the start of the cycle by hand, where the playhead is in view again.
        for _ in 0..12 {
            if t.view().0 <= (bar / 8) as f64 {
                break;
            }
            t.scroll_time(false, bar / 8);
        }
        assert!(t.on_screen(bar / 8), "{what}: {:?}", t.view());
        assert!(!t.follows(bar), "{what}: scrolling back does not start it again");
    }
}

/// A sideways scroll outside the clip or while the clip is silent counts the same: what plays next,
/// or an unmute, does not take the view away.
#[test]
fn a_scroll_before_the_clip_plays_or_while_it_is_muted_stops_following_too() {
    // The clip at bar 8, scrolled while bar 1 plays.
    let (mut t, fill, bar) = report_in_view();
    t.play();
    t.playhead_at(bar);
    let p = t.grid_mid();
    t.notch(p, json!({"dx": -1}));
    let held = t.view();
    for k in 0..16 {
        t.playhead_at(7 * bar + k * bar / 16);
        assert_eq!(t.view(), held, "the bar 8 clip plays and the view stays");
    }
    assert_eq!(t.app.keys.layout.clip, Some(fill.0));
    // Muted, scrolled, heard again.
    let (mut t, bar) = T::playing_close(4);
    let clip = t.clip;
    t.silence(clip, Silence::Muted, true);
    t.scroll_time(true, bar / 8);
    let held = t.view();
    t.silence(clip, Silence::Muted, false);
    for k in 0..32 {
        t.playhead_at(k * bar / 8);
        assert_eq!(t.view(), held, "an unmute does not move the view");
    }
}

/// Bar 8's one-bar clip open at half a bar's width, nothing else.
fn report_in_view() -> (T, ClipId, i64) {
    let mut t = T::open();
    let bar = t.clip_ticks();
    let (a, b) = (t.samples(7 * bar), t.samples(8 * bar));
    let r = t.app.run("midi.new_clip", json!({"tracks": [t.track.0], "start": a, "end": b})).unwrap();
    let clip = ClipId(r["clip"].as_u64().unwrap());
    assert!(t.app.open_keys(clip));
    t.view_bars(0.5);
    (t, clip, bar)
}

/// A zoom that keeps the playhead where following keeps it changes nothing; one that puts it out of
/// view, or where the view would page, stops following.
#[test]
fn a_zoom_stops_following_only_when_the_playhead_leaves_the_view() {
    let zoom = |t: &mut T, x: f32, factor: f64, at: i64| {
        let y = t.grid_mid().1;
        t.playhead_at(at);
        // Drawn at the held position in each frame the gesture takes.
        t.input("ui.zoom", json!({"x": x, "y": y, "factor": factor, "steps": 1}));
    };
    // About the playhead: it stays under the pointer.
    let (mut t, bar) = T::playing_close(4);
    let x = t.app.keys.layout.playhead.unwrap();
    zoom(&mut t, x, 1.5, bar / 8);
    assert!(t.follows(bar), "zoomed about the playhead: still followed");
    // In at the view's right end, from a bar's width: the playhead near its left leaves it.
    let (mut t, bar) = T::playing_close(4);
    t.view_bars(1.0);
    let right = t.app.keys.layout.grid[2] - 4.0;
    zoom(&mut t, right, 3.0, bar / 8);
    let held = t.view();
    assert!(!t.on_screen(bar / 8), "the zoom left the playhead out of view: {held:?}");
    assert!(!t.follows(bar), "and following stops");
    // In at the view's left end: the playhead goes past where the view pages, still on screen.
    let (mut t, bar) = T::playing_close(4);
    t.view_bars(1.0);
    let g = t.app.keys.layout.grid;
    t.playhead_at(bar / 2);
    let along = f64::from(t.app.keys.layout.playhead.unwrap() - g[0]) / f64::from(g[2] - g[0]);
    let at = t.samples(bar / 2);
    t.app.sim.as_mut().unwrap().0 = at;
    let y = t.grid_mid().1;
    t.input("ui.zoom", json!({"x": g[0] + 1.0, "y": y, "factor": 0.98 / along, "steps": 1}));
    assert!(!t.follows(bar), "past the paging threshold: following stops");
}

/// Scrolling pitches and zooming the key rows are not a move in time.
#[test]
fn a_vertical_scroll_or_zoom_never_stops_following() {
    let (mut t, bar) = T::playing_close(4);
    let p = t.grid_mid();
    let top = t.app.keys.layout.top_pitch;
    t.playhead_at(bar / 8);
    t.notch(p, json!({"dy": 1}));
    assert_ne!(t.app.keys.layout.top_pitch, top, "the pitches scrolled");
    assert!(t.follows(bar), "after a pitch scroll");
    let key_h = t.app.ui.keys.key_h;
    t.playhead_at(bar / 8);
    t.input("ui.scroll", json!({"x": p.0, "y": p.1, "dy": 60.0, "alt": true}));
    assert_ne!(t.app.ui.keys.key_h, key_h, "the key rows zoomed");
    assert!(t.follows(bar), "after a key row zoom");
}

/// A ruler drag that goes sideways scrolls, and counts as a scroll once it is let go; held, it stops
/// following as every gesture does. One that only goes down is a zoom.
#[test]
fn a_ruler_drag_that_scrolls_stops_following() {
    let (mut t, bar) = T::playing_close(4);
    let r = t.app.keys.layout.ruler;
    let from = mid(r);
    t.playhead_at(bar / 8);
    t.drag(from, (from.0 - 60.0, from.1), json!({}));
    let held = t.view();
    assert!(held.0 > 0.0, "the drag scrolled: {held:?}");
    assert!(!t.follows(bar), "following stops");
    // Straight down from the playhead: a zoom about it.
    let (mut t, bar) = T::playing_close(4);
    let x = t.app.keys.layout.playhead.unwrap();
    let ppq = t.app.ui.keys.px_per_quarter;
    t.playhead_at(bar / 8);
    t.drag((x, from.1), (x, from.1 + 20.0), json!({}));
    assert!(t.app.ui.keys.px_per_quarter > ppq, "the drag zoomed");
    assert!(t.follows(bar), "a zoom about the playhead changes nothing");
}

/// What starts following again: playing from stopped, a locate, and opening or revealing a clip. A
/// stop alone has nothing to follow, and what it left is gone at the next start.
#[test]
fn a_start_a_locate_and_opening_a_clip_start_following_again() {
    type Resume = fn(&mut T);
    let ways: [(&str, Resume); 5] = [
        ("stop and play", |t| {
            t.app.run("transport.stop", json!({})).unwrap();
            t.frames(1);
            t.play();
        }),
        ("a locate", |t| {
            t.app.run("transport.locate", json!({"at": 0})).unwrap();
        }),
        ("a click on the ruler", |t| {
            let r = t.app.keys.layout.ruler;
            t.click((r[0] + 40.0, r[1] + 6.0));
        }),
        ("a double-click on the open clip", |t| {
            let clip = t.clip;
            t.double_click_clip(clip);
        }),
        ("Ctrl+Alt+K twice", |t| {
            t.app.toggle_clip_editor();
            t.frames(2);
            t.app.toggle_clip_editor();
            t.frames(1);
        }),
    ];
    for (what, resume) in ways {
        let (mut t, bar) = T::playing_close(2);
        t.scroll_time(true, bar / 8);
        assert!(!t.follows(bar), "{what}: stopped by the scroll");
        resume(&mut t);
        assert!(t.app.is_playing(), "{what}");
        assert!(t.follows(bar), "{what}: followed again");
    }
    // Scrolled while stopped: nothing to stop.
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    t.view_bars(0.5);
    let p = t.grid_mid();
    t.notch(p, json!({"dx": -1}));
    t.play();
    assert!(t.follows(bar), "a scroll while stopped");
}

/// The other clip of the group brought to the front is a clip revealed.
#[test]
fn another_clip_brought_to_the_front_is_followed_again() {
    let mut t = T::open();
    let ([third, _], bar) = t.three_open();
    t.view_bars(0.5);
    t.play();
    t.scroll_time(true, bar / 8);
    assert!(!t.follows(bar));
    t.app.keys_follow(third);
    t.frames(1);
    let rel = t.playhead_at(2 * bar + bar * 3 / 4);
    assert!(t.on_screen(rel), "{rel}: {:?}", t.view());
}

/// A zoom is judged where the view follows: with a silent clip in front and another one playing, at
/// the transport's own position, not at the one folded into the silent clip's cycle.
#[test]
fn a_zoom_over_a_silent_foreground_is_judged_where_the_other_clip_plays() {
    for (keeps, along) in [(true, 2.5), (false, 0.0)] {
        let mut t = T::open();
        let (_, bar) = t.three_open();
        let first = t.clip;
        t.silence(first, Silence::Muted, true);
        t.view_bars(4.0);
        t.play();
        // Halfway into the bar 3 clip: folded, halfway into bar 1.
        let rel = t.playhead_at(2 * bar + bar / 2);
        let at = t.at(along * bar as f64, 60);
        t.input("ui.zoom", json!({"x": at.0 + 1.0, "y": at.1, "factor": 4.0, "steps": 1}));
        assert_eq!(t.on_screen(rel), keeps, "{:?}", t.view());
        assert_eq!(t.on_screen(bar / 2), !keeps, "{:?}", t.view());
        assert_eq!(t.app.keys.hand.stopped(), !keeps, "zoomed about bar {along}");
    }
}

/// At the left end of what the roll shows, the wheel and the ruler toward earlier time move nothing,
/// and following goes on. A notch that still has some way to go counts.
#[test]
fn a_scroll_held_at_the_left_end_does_not_stop_following() {
    let (mut t, bar) = T::playing_close(4);
    let p = t.grid_mid();
    t.app.keys.scroll = 0.0;
    t.playhead_at(bar / 8);
    t.notch(p, json!({"dx": 1}));
    assert_eq!(t.view().0, 0.0);
    assert!(!t.app.keys.hand.stopped(), "the wheel");
    let from = mid(t.app.keys.layout.ruler);
    t.playhead_at(bar / 8);
    t.drag(from, (from.0 + 60.0, from.1), json!({}));
    assert_eq!(t.view().0, 0.0);
    assert!(!t.app.keys.hand.stopped(), "the ruler");
    assert!(t.follows(bar));
    t.app.keys.scroll = 40.0;
    t.playhead_at(bar / 8);
    t.notch(p, json!({"dx": 1}));
    assert_eq!(t.view().0, 0.0);
    assert!(t.app.keys.hand.stopped(), "a notch that moved the view");
}

/// A pitch scroll on a trackpad drifts sideways a little: that is not a scroll in time. A scroll that
/// goes sideways as well is.
#[test]
fn a_little_sideways_drift_of_a_pitch_scroll_does_not_stop_following() {
    for (dx, stops) in [(-3.0, false), (3.0, false), (-30.0, true)] {
        let (mut t, bar) = T::playing_close(4);
        t.app.keys.scroll = (bar / 16) as f64;
        t.playhead_at(bar / 8);
        let p = t.grid_mid();
        let top = t.app.keys.layout.top_pitch;
        t.input("ui.scroll", json!({"x": p.0, "y": p.1, "dx": dx, "dy": 60.0}));
        assert_ne!(t.app.keys.layout.top_pitch, top, "the pitches scrolled");
        assert_eq!(t.app.keys.hand.stopped(), stops, "{dx} points sideways");
    }
}

/// The wheel's points sideways and down, a frame each, `None` a frame in which it rests: whether they
/// stopped following. egui passes on steps shorter than 8 points as they come and spreads longer ones.
fn wheel_stops(way: &[Option<(f32, f32)>]) -> bool {
    let (mut t, bar) = T::playing_close(4);
    t.app.keys.scroll = (bar / 16) as f64;
    t.playhead_at(bar / 8);
    let p = t.grid_mid();
    t.pointer(egui::Event::PointerMoved(egui::pos2(p.0, p.1)));
    for by in way {
        let held = t.view();
        let Some((dx, dy)) = by else {
            t.frames(1);
            assert_eq!(t.view(), held, "the wheel rests");
            continue;
        };
        let delta = egui::vec2(*dx, *dy);
        t.pointer(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, phase: egui::TouchPhase::Move, modifiers: Default::default() });
        assert_ne!(t.view().0, held.0, "{delta} moved the view in time");
    }
    assert!(t.on_screen(bar / 8), "the playhead stays in view");
    t.app.keys.hand.stopped()
}

/// A wheel scroll straight sideways is a scroll in time however short it is.
#[test]
fn a_short_scroll_straight_sideways_stops_following() {
    assert!(wheel_stops(&[Some((-3.0, 0.0))]));
    assert!(wheel_stops(&[Some((3.0, 0.0))]));
}

/// The drift of one scroll adds up while it lasts: the same drift after the wheel rested starts again.
#[test]
fn the_drift_of_a_pitch_scroll_starts_again_after_the_wheel_rests() {
    let drift = Some((-4.0, 6.0));
    assert!(wheel_stops(&[drift, drift]), "one scroll");
    assert!(!wheel_stops(&[drift, None, drift, None, drift]), "three scrolls");
}

/// Drift to one side and back is none.
#[test]
fn the_drift_of_a_pitch_scroll_there_and_back_cancels() {
    let (left, right) = (Some((5.0, 6.0)), Some((-5.0, 6.0)));
    assert!(!wheel_stops(&[left, right, left, right]));
    assert!(wheel_stops(&[left, right, right, right]), "it went on to one side");
}

/// A zoom already at its limit changes nothing, also where the playhead is out of view.
#[test]
fn a_zoom_at_its_limit_does_not_stop_following() {
    for (ppq, factor, dy) in [(800.0, 2.0, 40.0), (8.0, 0.5, -40.0)] {
        // Bar 1 plays, before the open clip.
        let (mut t, _, bar) = report_in_view();
        t.app.ui.keys.px_per_quarter = ppq;
        t.app.keys.scroll = 0.0;
        t.play();
        t.playhead_at(bar);
        let p = t.grid_mid();
        t.input("ui.zoom", json!({"x": p.0, "y": p.1, "factor": factor, "steps": 1}));
        assert_eq!((t.app.ui.keys.px_per_quarter, t.view().0), (ppq, 0.0));
        assert!(!t.app.keys.hand.stopped(), "a pinch at {ppq}");
        let from = mid(t.app.keys.layout.ruler);
        t.drag(from, (from.0, from.1 + dy), json!({}));
        assert!(!t.app.keys.hand.stopped(), "the ruler at {ppq}");
        // Back from the limit it is a zoom, and the playhead is out of view.
        t.input("ui.zoom", json!({"x": p.0, "y": p.1, "factor": 1.0 / factor, "steps": 1}));
        assert!(t.app.keys.hand.stopped(), "away from {ppq}");
    }
}

/// Zooming out at the left end changes only the zoom: with the playhead out of view it stops following.
#[test]
fn a_zoom_that_keeps_the_left_edge_stops_following() {
    // The loop has played out.
    let (mut t, bar) = T::playing_close(4);
    t.playhead_at(5 * bar);
    let held = t.view();
    assert!(!t.app.keys.hand.stopped());
    let p = t.grid_mid();
    t.input("ui.zoom", json!({"x": p.0, "y": p.1, "factor": 0.8, "steps": 1}));
    let v = t.view();
    assert!(held.0 == 0.0 && v.0 == 0.0 && v.1 > held.1, "{held:?}, {v:?}");
    assert!(t.app.keys.hand.stopped());
}

/// The pointer over the roll as it is, a frame an event.
impl T {
    fn pointer(&mut self, event: egui::Event) {
        self.app.synthetic.push(event);
        self.frames(1);
    }

    fn button(&mut self, pos: egui::Pos2, pressed: bool) {
        self.pointer(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }

    /// Presses the ruler and moves by each of `way` in turn.
    fn hold_ruler(&mut self, way: &[(f32, f32)]) -> egui::Pos2 {
        let from = mid(self.app.keys.layout.ruler);
        let from = egui::pos2(from.0.round(), from.1.round());
        self.pointer(egui::Event::PointerMoved(from));
        self.button(from, true);
        let mut at = from;
        for (dx, dy) in way {
            at = from + egui::vec2(*dx, *dy);
            self.pointer(egui::Event::PointerMoved(at));
        }
        at
    }
}

/// On the ruler, 6 points sideways of the press make a drag a scroll, at any time of it and to either
/// side; less is a zoom.
#[test]
fn a_ruler_drag_is_a_scroll_from_six_points_sideways() {
    let ways: [(&[(f32, f32)], bool); 6] = [
        (&[(5.99, 10.0)], false),
        (&[(-5.99, 10.0)], false),
        (&[(6.0, 10.0)], true),
        (&[(-6.0, 10.0)], true),
        (&[(8.0, 10.0), (0.0, 10.0)], true),
        (&[(-3.0, 10.0), (3.0, 10.0), (-3.0, 10.0)], false),
    ];
    for (way, scrolls) in ways {
        let (mut t, bar) = T::playing_close(4);
        t.app.keys.scroll = (bar / 16) as f64;
        t.playhead_at(bar / 8);
        let at = t.hold_ruler(way);
        assert_eq!(t.app.keys.hand.stopped(), scrolls, "{way:?}, held");
        t.button(at, false);
        t.frames(1);
        assert!(t.on_screen(bar / 8), "{way:?}: {:?}", t.view());
        assert_eq!(t.app.keys.hand.stopped(), scrolls, "{way:?}, let go");
    }
}

/// A straight ruler drag is judged when it is let go, at the view it leaves then.
#[test]
fn a_ruler_zoom_is_judged_when_it_is_let_go() {
    for (way, stops) in [(&[(0.0, 150.0)][..], true), (&[(0.0, 150.0), (0.0, 0.0)], false)] {
        let (mut t, bar) = T::playing_close(4);
        t.view_bars(2.0);
        t.playhead_at(bar / 8);
        let at = t.hold_ruler(&way[..1]);
        assert!(!t.on_screen(bar / 8), "zoomed past the playhead: {:?}", t.view());
        assert!(!t.app.keys.hand.stopped(), "not while it is held");
        for (dx, dy) in &way[1..] {
            t.pointer(egui::Event::PointerMoved(at + egui::vec2(*dx, *dy - way[0].1)));
        }
        let end = at + egui::vec2(0.0, way[way.len() - 1].1 - way[0].1);
        t.button(end, false);
        t.frames(1);
        assert_eq!(t.app.keys.hand.stopped(), stops, "{way:?}: {:?}", t.view());
    }
}

/// A ruler zoom that comes back to where it was pressed leaves the view as it was: with the playhead
/// out of view too, following goes on.
#[test]
fn a_ruler_zoom_there_and_back_does_not_stop_following() {
    for (way, stops) in [(&[(0.0, 30.0)][..], true), (&[(0.0, 30.0), (0.0, 0.0)], false), (&[(0.0, -30.0), (0.0, 10.0), (0.0, 0.0)], false)] {
        // Bar 1 plays, before the open clip.
        let (mut t, _, bar) = report_in_view();
        t.play();
        t.playhead_at(bar);
        let held = t.view();
        let at = t.hold_ruler(way);
        assert!(!t.app.keys.hand.stopped(), "{way:?}, held");
        t.button(at, false);
        t.frames(1);
        assert_eq!(t.view() == held, !stops, "{way:?}: {held:?}, {:?}", t.view());
        assert_eq!(t.app.keys.hand.stopped(), stops, "{way:?}, let go");
    }
}

/// Clicking a note of another open clip brings that clip to the front in the view as it is, still not
/// followed; the same clip selected in the arrangement is not news. Another one selected there is
/// followed.
#[test]
fn a_clip_brought_to_the_front_in_the_roll_keeps_the_view_moved_by_hand() {
    let mut t = T::open();
    let ([third, _], bar) = t.three_open();
    let first = t.clip;
    t.app.run("midi.note_add", json!({"clip": third.0, "pitch": 60, "start_ticks": bar / 4, "length_ticks": bar / 4})).unwrap();
    t.view_bars(4.0);
    t.play();
    t.scroll_time(true, bar / 8);
    assert!(t.app.keys.hand.stopped());
    let held = t.view().0;
    let note = 2 * bar + bar / 4;
    t.click(t.at((note + bar / 16) as f64, 60));
    assert_eq!(t.app.keys.layout.clip, Some(third.0), "in front");
    assert!((t.view().0 + (2 * bar) as f64 - held).abs() < 1.0, "the view stays: {:?}", t.view());
    assert!(t.app.keys.hand.stopped());
    t.app.keys_follow(third);
    t.frames(1);
    assert!(t.app.keys.hand.stopped(), "it is in front already");
    t.app.keys_follow(first);
    t.frames(1);
    assert!(!t.app.keys.hand.stopped());
    assert_eq!((t.app.keys.layout.clip, t.app.keys.layout.clips.len()), (Some(first.0), 3), "the group stays open");
}
