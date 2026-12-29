//! The piano roll stays on the clip being edited (#785). Following the playhead pages the view only
//! while the playhead is inside what the editor shows (the open clips' spans, a looped clip's
//! repeats included); playback elsewhere in the song leaves the view where it is. A double-click on
//! a clip brings it into view, also when it is already the open clip, with the zoom and pitch kept.
//! In a looped clip the view stays on the cycle being edited, never on the repeats (#966).

use super::*;
use transit_midi::Sequence;
use transit_model::{ChannelFormat, Clip, Session, TrackKind};
use transit_time::Samples;

impl T {
    /// Samples at `ticks` from bar 1.
    pub(super) fn samples(&self, ticks: i64) -> Samples {
        let s = self.app.engine.session();
        s.tempo.tick_to_samples(ticks, s.sample_rate)
    }

    /// The visible time range of the piano roll, in ticks from the open clip's start.
    pub(super) fn view(&self) -> (f64, f64) {
        let l = &self.app.keys.layout;
        let w = f64::from(l.grid[2] - l.grid[0]) / l.px_per_tick;
        (l.scroll_ticks, l.scroll_ticks + w)
    }

    /// The open clip's first pass `0..clip_ticks` is wholly on screen.
    pub(super) fn shows_clip(&self) -> bool {
        let (lo, hi) = self.view();
        lo <= 0.0 && hi >= self.clip_ticks() as f64
    }

    /// Double-click `clip` in the arrangement, below its name strip.
    pub(super) fn double_click_clip(&mut self, clip: ClipId) {
        let r = self.app.arrange.layout.clips.iter().find(|c| c.id == clip.0).expect("clip on the arrangement").rect;
        let tl = self.app.arrange.layout.timeline;
        assert!(r[0] >= tl[0] && r[2] <= tl[2], "the clip is on screen in the arrangement: {r:?} in {tl:?}");
        // A pause first, as a hand makes: two double-clicks inside egui's triple-click window
        // (twice the double-click delay) read as a triple click, which opens nothing.
        self.frames(40);
        self.click_n(mid(r), 2, json!({}));
        assert_eq!(self.app.keys.layout.clip, Some(clip.0), "the double-clicked clip is open");
    }

    /// Move the simulated transport (no player) to `ticks` from bar 1 and draw one frame. Returns
    /// where the published playhead is then, in ticks from the open clip's start (the frame's
    /// advance is in it).
    pub(super) fn playhead_at(&mut self, ticks: i64) -> i64 {
        let at = self.samples(ticks);
        self.app.sim.as_mut().expect("the simulated transport plays").0 = at;
        self.frames(1);
        self.playhead()
    }

    /// The published playhead in ticks from the open clip's start; the transport must be playing.
    fn playhead(&self) -> i64 {
        assert!(self.app.is_playing(), "still playing");
        let s = self.app.engine.session();
        s.tempo.samples_to_ticks(self.app.engine.transport.position, s.sample_rate) - self.app.keys.layout.clip_start_ticks
    }

    /// The playhead `rel` (ticks from the open clip's start) is on screen.
    pub(super) fn on_screen(&self, rel: i64) -> bool {
        let (lo, hi) = self.view();
        (rel as f64) >= lo && (rel as f64) <= hi
    }
}

/// The report's arrangement: bar 1's one-bar clip looped out to the end of bar 7, and a separate
/// unlooped one-bar clip with a fill at bar 8. Returns the harness (the bar 1 clip open) and the
/// bar 8 clip.
fn report() -> (T, ClipId, i64) {
    let mut t = T::open();
    let bar = t.clip_ticks();
    t.add(60, 0, bar / 4);
    t.loop_to_bars(0, 7);
    let (a, b) = (t.samples(7 * bar), t.samples(8 * bar));
    let r = t.app.run("midi.new_clip", json!({"tracks": [t.track.0], "start": a, "end": b})).unwrap();
    let fill = ClipId(r["clip"].as_u64().unwrap());
    for k in 0..4 {
        t.app.run("midi.note_add", json!({"clip": fill.0, "pitch": 38, "start_ticks": bar / 2 + k * bar / 8, "length_ticks": bar / 16})).unwrap();
    }
    t.frames(3);
    (t, fill, bar)
}

#[test]
fn playing_from_bar_one_leaves_the_piano_roll_on_the_clip_at_bar_eight() {
    let (mut t, fill, bar) = report();
    t.double_click_clip(fill);
    assert!(t.shows_clip(), "opened on the bar 8 clip: {:?}", t.view());
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    t.frames(1);
    assert!(t.app.is_playing());
    // Play on, a frame at a time, from bar 1 to past the bar 8 clip's end.
    let bar_s = t.samples(bar);
    while t.app.engine.transport.position < 9 * bar_s {
        t.frames(1);
        assert!(t.shows_clip(), "playhead at {}: the view {:?} left the clip being edited", t.app.engine.transport.position, t.view());
    }
    assert_eq!(t.app.keys.layout.clip, Some(fill.0));
}

#[test]
fn double_clicking_the_open_clip_brings_it_back_into_view_with_zoom_and_pitch_kept() {
    let (mut t, fill, bar) = report();
    t.double_click_clip(fill);
    // Zoom in, scroll the pitches, then move the view far from the clip (as playback on main did).
    t.zoom_to(180.0);
    t.app.keys.top = 90.0;
    t.app.keys.scroll = -(6 * bar) as f64;
    t.frames(2);
    assert!(!t.shows_clip(), "the view is away from the clip: {:?}", t.view());
    let (zoom, top) = (t.app.ui.keys.px_per_quarter, t.app.keys.layout.top_pitch);
    t.double_click_clip(fill);
    assert!(t.shows_clip(), "a double-click on the open clip brings it back: {:?}", t.view());
    assert_eq!(t.app.ui.keys.px_per_quarter, zoom, "the zoom is kept");
    assert_eq!(t.app.keys.layout.top_pitch, top, "the pitch scroll is kept");
}

#[test]
fn the_playhead_entering_the_edited_clip_is_followed_and_paged_through_it() {
    let (mut t, fill, bar) = report();
    t.double_click_clip(fill);
    // Zoomed in so the one-bar clip is wider than the view: following has to page.
    t.zoom_to(800.0);
    let (lo, hi) = t.view();
    let w = hi - lo;
    assert!(w < bar as f64 / 2.0, "the view is narrower than half the clip: {w}");
    // The view on the middle of the clip; the playhead plays in from bar 1.
    t.app.keys.scroll = bar as f64 / 2.0;
    t.frames(1);
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    let c0 = 7 * bar;
    let mut at = 0;
    while at < c0 - bar / 4 {
        let rel = t.playhead_at(at);
        assert!(rel < 0, "before the clip: {rel}");
        assert_eq!(t.view().0, bar as f64 / 2.0, "before the clip (at {rel}) the view stays");
        at += bar / 4;
    }
    // Inside the clip the playhead stays on screen; the view pages as it goes.
    let mut pages = 0;
    let mut last = t.view().0;
    let mut at = c0;
    while at < c0 + bar - bar / 32 {
        let rel = t.playhead_at(at);
        assert!(t.on_screen(rel), "inside the clip the playhead {rel} is on screen: {:?}", t.view());
        if t.view().0 != last {
            pages += 1;
            last = t.view().0;
        }
        at += bar / 32;
    }
    assert!(pages >= 2, "the view paged through the clip: {pages}");
    // Past the clip's end the view stays on the clip's last page.
    let held = t.view().0;
    let mut rel = 0;
    for k in 0..8 {
        rel = t.playhead_at(c0 + bar + k * bar / 4);
        assert!(rel >= bar, "past the clip: {rel}");
        assert_eq!(t.view().0, held, "past the clip (at {rel}) the view stays");
    }
    assert!(!t.on_screen(rel), "the playhead {rel} went off screen and was not followed");
}

#[test]
fn a_looped_clip_stays_on_its_cycle_through_its_repeats_and_past_them() {
    let (mut t, fill, bar) = report();
    let first = t.clip;
    // Open the fill, then the looped clip again (the report's way back).
    t.double_click_clip(fill);
    t.double_click_clip(first);
    assert!(t.shows_clip());
    // Zoomed in so bars 6 and 8 are off screen while bar 1 is shown.
    t.zoom_to(240.0);
    let held = t.view();
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    // A repeat in bar 6 (inside the looped length, drawn as ghosts): the view stays on bar 1.
    let rel = t.playhead_at(5 * bar + bar / 2);
    assert!(!t.on_screen(rel), "the repeat at {rel} is not paged to: {:?}", t.view());
    assert_eq!(t.view(), held, "the view stays on the cycle");
    // The fill clip at bar 8 is past the looped clip's end: the view stays.
    for k in 0..8 {
        let rel = t.playhead_at(7 * bar + k * bar / 4);
        assert!(!t.on_screen(rel), "the playhead {rel} is off screen");
        assert_eq!(t.view(), held, "past the looped length the view stays");
    }
}

#[test]
fn a_clip_at_bar_one_is_followed_from_the_start_of_the_song() {
    let mut t = T::open();
    let bar = t.clip_ticks();
    t.app.keys.scroll = (3 * bar) as f64;
    t.frames(1);
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    let rel = t.playhead_at(bar / 8);
    assert!(rel > 0 && rel < bar, "in the clip: {rel}");
    assert!(t.on_screen(rel), "the playhead in the clip is followed: {:?}", t.view());
}

/// A session with a one-bar MIDI clip in the pre-count zone (bar 0) and one at bar 8, the piano
/// roll on the bar 0 clip.
fn zone() -> (T, ClipId, i64) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let bar = transit_time::TICKS_PER_QUARTER * 4;
    let bar_s = s.tempo.tick_to_samples(bar, s.sample_rate);
    let mut ids = Vec::new();
    for start in [-bar_s, 7 * bar_s] {
        let id = s.new_clip_id();
        let mut seq = Sequence::default();
        seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: bar / 4 });
        assert!(transit_engine::edit::place_clip(&mut s, track, Clip::midi(id, "m", start, bar_s, seq)));
        ids.push(id);
    }
    let mut app = StudioApp::new(transit_engine::Engine::new(s), None, Services::default());
    app.ui.show_mixer = true;
    app.ui.show_devices = false;
    let mut t = T { app, ctx: egui::Context::default(), time: 0.0, width: 1400.0, painted_text: Vec::new(), shapes: Vec::new(), track, clip: ids[0] };
    t.frames(3);
    assert!(t.app.open_keys(ids[0]));
    t.frames(3);
    (t, ids[1], bar)
}

#[test]
fn a_clip_in_the_pre_count_zone_opens_in_view_and_is_followed_only_while_inside_it() {
    let (mut t, later, bar) = zone();
    assert_eq!(t.app.keys.layout.clip_start_ticks, -bar);
    assert!(t.shows_clip(), "the pre-count clip is in view: {:?}", t.view());
    t.app.run("transport.play", json!({"from": t.samples(-bar)})).unwrap();
    let rel = t.playhead_at(-bar + bar / 2);
    assert!(t.on_screen(rel) && t.shows_clip(), "playing through the pre-count clip at {rel}: {:?}", t.view());
    // Bar 8's clip plays: the view stays on the pre-count clip.
    let held = t.view();
    for k in 0..8 {
        let rel = t.playhead_at(7 * bar + k * bar / 8);
        assert!(!t.on_screen(rel), "the playhead {rel} is off screen");
        assert_eq!(t.view(), held, "bar 8 playing");
    }
    assert!(t.app.engine.session().find_clip(later).is_some());
}

/// Following the playhead does not page the view under a lane point drag (it would cancel the drag:
/// the lane's geometry changes under it). Negative control: drop `!app.keys.cc.dragging()` from
/// the paging condition in `view.rs` (the view pages and the drag commits nothing).
#[test]
fn following_the_playhead_does_not_page_under_a_lane_point_drag() {
    let (mut t, fill, bar) = report();
    t.double_click_clip(fill);
    t.zoom_to(800.0);
    t.app.keys.scroll = bar as f64 / 2.0;
    t.frames(1);
    let clip = transit_model::ClipId(t.app.keys.layout.clip.expect("the fill is open"));
    let tick = bar / 2 + bar / 16;
    t.app.run("midi.cc_add", json!({"clip": clip.0, "kind": "pitch_bend", "tick": tick, "value": 2000})).unwrap();
    t.app.keys.cc.kind = crate::keys::LaneKind::Ctrl(transit_midi::CtrlKind::PitchBend);
    t.frames(2);
    let r = t.app.keys.layout.cc.points.first().expect("the bend is on screen").1;
    let p = egui::pos2((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    let press = egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() };
    t.app.synthetic.extend([egui::Event::PointerMoved(p), press, egui::Event::PointerMoved(p + egui::vec2(100.0, 0.0))]);
    t.frames(5);
    let view = t.view().0;
    let c0 = 7 * bar;
    for at in [c0, c0 + bar / 2, c0 + bar - bar / 32] {
        t.playhead_at(at);
        assert_eq!(t.view().0, view, "no paging while the point is dragged");
    }
    let to = p + egui::vec2(100.0, 0.0);
    t.app.synthetic.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    t.frames(3);
    let ClipContent::Midi { sequence } = &t.app.engine.session().find_clip(clip).unwrap().1.content else { panic!("a MIDI clip") };
    let moved = sequence.ctrls.iter().find(|c| c.kind == transit_midi::CtrlKind::PitchBend).copied().unwrap();
    assert_eq!(moved.value, 2000);
    assert_ne!(moved.tick, tick, "the drag committed: {moved:?}");
}

impl T {
    /// The drawn playhead's tick from the open clip's start.
    pub(super) fn drawn_playhead(&self) -> f64 {
        self.tick_at(self.app.keys.layout.playhead.expect("a moving playhead"))
    }

    /// The dimmer playhead's tick, when it is drawn.
    pub(super) fn drawn_repeat(&self) -> Option<f64> {
        self.app.keys.layout.playhead_repeat.map(|x| self.tick_at(x))
    }

    /// The tick drawn at `x`, in a frame that did not page (the published scroll is the next
    /// frame's).
    fn tick_at(&self, x: f32) -> f64 {
        let l = &self.app.keys.layout;
        l.scroll_ticks + f64::from(x - l.grid[0]) / l.px_per_tick
    }

    /// Zoom so the grid is `bars` bars wide, the view at the clip's start.
    pub(super) fn view_bars(&mut self, bars: f32) {
        let g = self.app.keys.layout.grid;
        self.zoom_to((g[2] - g[0]) / (4.0 * bars));
        self.app.keys.scroll = 0.0;
        self.frames(1);
    }

    pub(super) fn play(&mut self) {
        self.app.run("transport.play", json!({"from": 0})).unwrap();
    }

    /// Full-height vertical lines painted at `x` in the last frame: their width and color.
    fn lines_at(&self, x: f32) -> Vec<(f32, egui::Color32)> {
        let l = &self.app.keys.layout;
        let (top, bottom) = (l.ruler[1], l.velocity[3]);
        self.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::LineSegment { points: [a, b], stroke }
                    if (a.x - x).abs() < 0.01 && (b.x - x).abs() < 0.01 && (a.y - top).abs() < 0.01 && (b.y - bottom).abs() < 0.01 =>
                {
                    Some((stroke.width, stroke.color))
                }
                _ => None,
            })
            .collect()
    }
}

/// Within a point of `want` at the drawn zoom.
fn near(t: &T, got: f64, want: i64) -> bool {
    (got - want as f64).abs() * t.app.keys.layout.px_per_tick < 1.0
}

/// #966's report: a one-bar clip looped to four bars, bar 1 filling the view. Through the repeats
/// the view stays and the playhead shows at the matching tick of bar 1.
#[test]
fn a_one_bar_loop_keeps_its_bar_in_view_through_every_repeat() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    t.view_bars(1.01);
    let held = t.view();
    t.play();
    for pass in 0..4 {
        for k in 0..32 {
            let rel = t.playhead_at(pass * bar + k * bar / 32);
            assert!(rel >= pass * bar && rel < (pass + 1) * bar, "in bar {}: {rel}", pass + 1);
            assert_eq!(t.view(), held, "the playhead at {rel}: the view stays on bar 1");
            assert!(near(&t, t.drawn_playhead(), rel - pass * bar), "at {rel} the playhead shows at {}", t.drawn_playhead());
            assert_eq!(t.drawn_repeat().is_some(), pass > 0 && t.on_screen(rel), "a second playhead at {rel} only in a repeat on screen");
        }
    }
    // After the last repeat: the view stays, and the playhead is where it is.
    for k in 0..4 {
        let rel = t.playhead_at(4 * bar + k * bar);
        assert_eq!(t.view(), held, "past the clip at {rel}");
        assert!(near(&t, t.drawn_playhead(), rel), "past the clip the playhead is not folded");
    }
}

/// Zoomed in closer than the cycle the view still follows inside it, the same in every pass, and
/// never shows past the loop end.
#[test]
fn a_view_closer_than_the_cycle_pages_inside_it_in_every_pass() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    t.view_bars(0.5);
    let w = t.view().1 - t.view().0;
    t.play();
    // Inside bar 1, past 97 percent of the view: it pages as before.
    let rel = t.playhead_at(bar * 49 / 100);
    assert!((t.view().0 - (rel as f64 - w * 0.05)).abs() < 1e-6, "paged 5 percent in: {:?} at {rel}", t.view());
    let mut passes = Vec::new();
    for pass in 0..4 {
        let mut pages = Vec::new();
        for k in 0..32 {
            let rel = t.playhead_at(pass * bar + k * bar / 32);
            let (lo, hi) = t.view();
            let at = (rel - pass * bar) as f64;
            assert!(at >= lo && at <= hi, "the position {at} inside the cycle is on screen: {:?}", (lo, hi));
            assert!(hi <= bar as f64 + 1e-6, "the view {lo}..{hi} ends at the loop end {bar}");
            if pages.last() != Some(&lo) {
                pages.push(lo);
            }
        }
        passes.push(pages.len());
    }
    assert!(passes.iter().all(|n| *n >= 3), "paged through the bar in every pass: {passes:?}");
}

/// Zoomed out over the repeats, the playhead also shows in the repeat it is in, thinner and in the
/// repeats' own dimmed color.
#[test]
fn a_repeat_on_screen_shows_a_second_dimmer_playhead() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    t.view_bars(5.0);
    let held = t.view();
    t.play();
    let rel = t.playhead_at(bar / 3);
    assert!(near(&t, t.drawn_playhead(), rel));
    assert_eq!(t.drawn_repeat(), None, "one playhead in the first pass");
    for pass in 1..4 {
        let rel = t.playhead_at(pass * bar + bar / 3);
        assert_eq!(t.view(), held);
        assert!(near(&t, t.drawn_playhead(), rel - pass * bar), "the main playhead is in the cycle");
        assert!(near(&t, t.drawn_repeat().expect("the repeat is on screen"), rel), "the second one in the repeat");
        let l = &t.app.keys.layout;
        let (main, second) = (t.lines_at(l.playhead.unwrap()), t.lines_at(l.playhead_repeat.unwrap()));
        assert_eq!(main, [(1.5, crate::theme::TOKENS.accent)]);
        assert_eq!(second, [(1.0, crate::keys::ghost_colors().1)], "thinner and dimmer");
    }
    t.playhead_at(4 * bar + bar / 3);
    assert_eq!(t.drawn_repeat(), None, "past the last repeat there is one playhead");
}

/// The fold is the clip's own loop: a loop shorter than the clip after a lead-in, a loop over the
/// clip's first half, and one whose start a trim put before the clip's.
#[test]
fn the_playhead_folds_by_the_loop_region_not_the_clip_length() {
    let bar = transit_time::TICKS_PER_QUARTER * 4;
    let (h, q) = (bar / 2, bar / 4);
    // Loop start and end, then a position and where it plays in the cycle.
    let cases = [
        (h, bar, [(q, q), (bar + q, h + q), (2 * bar + q, h + q), (3 * bar + h + q, h + q)]),
        (0, h, [(q, q), (h + q, q), (bar + q, q), (3 * bar + h, 0)]),
        (-q, h, [(q, q), (h + q / 2, -q / 2), (h + q, 0), (bar + q, -q)]),
    ];
    for (start, end, at) in cases {
        let mut t = T::open();
        // The clip at bar 3, so a cycle that starts before it has room on screen.
        let looping = transit_model::ClipLoop { start: t.samples(start), end: t.samples(end) };
        let (at_bar_3, length) = (t.samples(2 * bar), t.samples(4 * bar));
        let id = t.clip;
        {
            let c = t.app.engine.session_mut().find_clip_mut(id).unwrap();
            c.start = at_bar_3;
            c.looping = Some(looping);
            c.length = length;
        }
        t.frames(2);
        t.view_bars(6.0);
        t.app.keys.scroll = -bar as f64;
        t.frames(1);
        assert_eq!(t.app.keys.layout.loop_cycle, Some((start, end)));
        t.play();
        for (pos, want) in at {
            let rel = t.playhead_at(2 * bar + pos);
            let want = want + rel - pos;
            let x = t.drawn_playhead();
            assert!(near(&t, x, want), "loop {start}..{end}: the playhead at {rel} shows at {x}, wanted {want}");
            assert_eq!(t.drawn_repeat().is_some(), pos >= end, "loop {start}..{end} at {rel}: a second playhead only in a repeat");
        }
        // Off the clip on both sides nothing folds.
        for pos in [bar + h, 6 * bar + q] {
            let rel = t.playhead_at(pos);
            assert!(near(&t, t.drawn_playhead(), rel), "outside the clip at {rel}");
        }
    }
}

/// Following stays off while a gesture is held, in a repeat too.
#[test]
fn a_held_gesture_stops_paging_in_a_repeat() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    t.view_bars(0.5);
    t.play();
    t.app.keys.gesture = Some(crate::keys::KeysGesture::Band { press: egui::Pos2::ZERO, additive: false });
    let held = t.view();
    for at in [bar * 3 / 4, bar + bar * 3 / 4, 3 * bar + bar / 2] {
        t.app.keys.gesture = Some(crate::keys::KeysGesture::Band { press: egui::Pos2::ZERO, additive: false });
        t.playhead_at(at);
        assert_eq!(t.view(), held, "no paging under a gesture at {at}");
    }
    t.app.keys.gesture = None;
    t.playhead_at(bar + bar * 3 / 4);
    assert_ne!(t.view(), held, "following resumes after it");
}

/// Several clips open: the foreground's loop decides. The bar 1 clip looped to bar 4 with another
/// track's clip at bar 3 beside it and a third at bar 6.
#[test]
fn with_several_clips_open_the_foreground_loop_decides() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    let r = t.app.run("track.new", json!({"kind": "instrument"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let mut add = |at: i64| {
        let (a, b) = (t.samples(at * bar), t.samples((at + 1) * bar));
        ClipId(t.app.run("midi.new_clip", json!({"tracks": [track], "start": a, "end": b})).unwrap()["clip"].as_u64().unwrap())
    };
    let (third, sixth) = (add(2), add(5));
    let first = t.clip;
    t.app.run("edit.select", json!({"clips": [first.0, third.0, sixth.0]})).unwrap();
    assert!(t.app.open_keys(first));
    t.frames(3);
    assert_eq!((t.app.keys.layout.clip, t.app.keys.layout.clips.len()), (Some(first.0), 3));
    t.view_bars(1.01);
    let held = t.view();
    t.play();
    // Bar 3 is a repeat of the foreground, though another open clip plays there.
    let rel = t.playhead_at(2 * bar + bar / 2);
    assert_eq!(t.view(), held);
    assert!(near(&t, t.drawn_playhead(), rel - 2 * bar));
    // Bar 6 is past the foreground's repeats and inside another open clip: followed, as before.
    let rel = t.playhead_at(5 * bar + bar / 2);
    assert!(t.on_screen(rel), "{rel}: {:?}", t.view());
    // The unlooped bar 3 clip in front: bar 3 is followed there, unfolded.
    t.app.keys_follow(third);
    t.app.keys.scroll = (3 * bar) as f64;
    t.frames(1);
    let rel = t.playhead_at(2 * bar + bar / 2);
    assert!(t.on_screen(rel), "{rel}: {:?}", t.view());
    assert_eq!(t.drawn_repeat(), None);
}

/// Two clips open, the view on the bar 6 one, where the looped one only repeats: a click on the
/// looped clip in the arrangement brings it to the front and the view to its cycle.
#[test]
fn a_looped_clip_brought_to_the_front_shows_its_cycle() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 8);
    let track = t.app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let (a, b) = (t.samples(5 * bar), t.samples(6 * bar));
    let sixth = ClipId(t.app.run("midi.new_clip", json!({"tracks": [track], "start": a, "end": b})).unwrap()["clip"].as_u64().unwrap());
    let first = t.clip;
    t.app.run("edit.select", json!({"clips": [first.0, sixth.0]})).unwrap();
    assert!(t.app.open_keys(sixth));
    t.frames(2);
    t.view_bars(1.5);
    assert_eq!(t.view().0, 0.0, "on the bar 6 clip");
    t.app.run("edit.select", json!({"clips": [first.0]})).unwrap();
    t.app.editor_follow(first);
    t.frames(2);
    assert_eq!((t.app.keys.layout.clip, t.app.keys.layout.clips.len()), (Some(first.0), 2), "in front, the group kept");
    assert!(t.shows_clip(), "the view shows the cycle, not the repeats at bar 6: {:?}", t.view());
    // With its cycle in view already, bringing a clip forward moves nothing.
    t.app.keys.scroll = bar as f64 / 2.0;
    t.app.keys_follow(sixth);
    t.app.keys_follow(first);
    t.frames(1);
    assert_eq!(t.view().0, bar as f64 / 2.0);
}

/// Every way of opening a looped clip shows its editable cycle, the transport playing a repeat or
/// not: a double-click on the repeated part in the arrangement, the same on the clip already open
/// after the view went to the repeats by hand, Ctrl+Alt+K, and following a selection. Paging to
/// the repeats fails the playing half: the frame after opening left the cycle.
#[test]
fn opening_a_looped_clip_shows_its_editable_cycle() {
    for playing in [false, true] {
        let (mut t, fill, bar) = report();
        let first = t.clip;
        t.zoom_to(180.0);
        if playing {
            t.play();
            t.playhead_at(4 * bar + bar / 2);
        }
        let repeats = |t: &mut T| {
            t.app.keys.scroll = (3 * bar) as f64;
            if !playing {
                t.frames(1);
                assert!(!t.shows_clip(), "the view is on the repeats by hand: {:?}", t.view());
            }
        };
        let double_click_a_repeat = |t: &mut T| {
            let r = t.app.arrange.layout.clips.iter().find(|c| c.id == first.0).unwrap().rect;
            t.frames(40);
            // Bar 6 of 7.
            t.click_n((r[0] + (r[2] - r[0]) * 5.5 / 7.0, (r[1] + r[3]) / 2.0), 2, json!({}));
            assert_eq!(t.app.keys.layout.clip, Some(first.0));
        };
        repeats(&mut t);
        double_click_a_repeat(&mut t);
        assert!(t.shows_clip(), "playing {playing}: a double-click on a repeat of the open clip: {:?}", t.view());

        assert!(t.app.open_keys(fill));
        t.frames(2);
        double_click_a_repeat(&mut t);
        assert!(t.shows_clip(), "playing {playing}: a double-click on a repeat opens the cycle: {:?}", t.view());

        repeats(&mut t);
        t.app.run("edit.select", json!({"clips": [first.0]})).unwrap();
        t.app.toggle_clip_editor();
        t.frames(1);
        assert!(!t.app.keys.layout.visible, "Ctrl+Alt+K hid the editor");
        t.app.toggle_clip_editor();
        t.frames(1);
        assert!(t.shows_clip(), "playing {playing}: Ctrl+Alt+K opens on the cycle: {:?}", t.view());

        assert!(t.app.open_keys(fill));
        t.frames(2);
        t.app.run("edit.select", json!({"clips": [first.0]})).unwrap();
        t.app.editor_follow(first);
        t.frames(1);
        assert_eq!(t.app.keys.layout.clip, Some(first.0));
        assert!(t.shows_clip(), "playing {playing}: following the selection: {:?}", t.view());
    }
}

/// A looped clip split three quarters into bar 2: a quarter of the cycle plays before the first
/// repeat, and the rest of it lies before the clip's start. Opening the clip, a double-click on it
/// after the view left it and bringing it to the front of a group all show the whole cycle, and
/// playing the clip through never moves the view.
#[test]
fn a_loop_split_inside_a_bar_opens_on_its_whole_cycle_and_stays() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 8);
    let first = t.clip;
    let cut = bar + bar * 3 / 4;
    t.app.run("edit.trim_clip", json!({"clip": first.0, "start": t.samples(cut)})).unwrap();
    t.frames(2);
    let (lo, end) = (-bar * 3 / 4, bar / 4);
    assert_eq!((t.app.keys.layout.clip_start_ticks, t.app.keys.layout.loop_cycle), (cut, Some((lo, end))));
    t.view_bars(1.01);
    let on_cycle = |t: &T| t.view().0 == lo as f64 && t.view().1 >= end as f64;
    // Another clip open, then this one.
    let track = t.app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let (a, b) = (t.samples(6 * bar), t.samples(7 * bar));
    let other = ClipId(t.app.run("midi.new_clip", json!({"tracks": [track], "start": a, "end": b})).unwrap()["clip"].as_u64().unwrap());
    assert!(t.app.open_keys(other));
    t.frames(2);
    assert!(t.app.open_keys(first));
    t.frames(1);
    assert!(on_cycle(&t), "opened on the cycle: {:?}", t.view());
    t.app.keys.scroll = (3 * bar) as f64;
    t.frames(1);
    t.double_click_clip(first);
    assert!(on_cycle(&t), "back on the cycle: {:?}", t.view());
    let held = t.view();
    t.play();
    let mut moved = 0;
    for k in 0..200 {
        let rel = t.playhead_at(cut + k * bar / 32);
        moved += usize::from(t.view() != held);
        assert!(rel >= 8 * bar - cut || t.on_screen(t.drawn_playhead() as i64), "at {rel} the playhead is in the cycle");
    }
    assert_eq!(moved, 0, "the view moved in {moved} of 200 frames");
    t.app.run("transport.stop", json!({})).unwrap();
    // The group's bar 7 clip in front, where this one only repeats, then this one.
    t.app.run("edit.select", json!({"clips": [first.0, other.0]})).unwrap();
    assert!(t.app.open_keys(other));
    t.frames(2);
    t.app.keys.scroll = 0.0;
    t.frames(1);
    t.app.keys_follow(first);
    t.frames(1);
    assert_eq!((t.app.keys.layout.clip, t.app.keys.layout.clips.len()), (Some(first.0), 2));
    assert!(on_cycle(&t), "in front on its cycle: {:?}", t.view());
}

/// Step entry switched on while a repeat plays starts at the playhead drawn in the cycle, as it
/// does in the first pass; past the clip, and stopped in a repeat, at the clip's start.
#[test]
fn step_entry_started_in_a_repeat_starts_at_the_playhead_in_the_cycle() {
    let mut t = T::open();
    let bar = t.loop_to_bars(0, 4);
    t.app.run("edit.select", json!({"clips": []})).unwrap();
    t.app.engine.session_mut().edit.selection = Default::default();
    t.play();
    let started = |t: &mut T| {
        t.app.step_toggle();
        let cursor = t.app.keys.step.cursor;
        t.app.step_toggle();
        assert!(!t.app.keys.step.on);
        cursor
    };
    for pass in 0..4 {
        t.playhead_at(pass * bar + bar / 3);
        let drawn = t.drawn_playhead();
        let cursor = started(&mut t);
        assert!(cursor > bar / 4 && near(&t, drawn, cursor), "pass {pass}: from {cursor}, the playhead at {drawn}");
    }
    t.playhead_at(5 * bar + bar / 3);
    assert_eq!(started(&mut t), 0, "past the clip");
    t.app.run("transport.stop", json!({})).unwrap();
    let at = t.samples(2 * bar + bar / 3);
    t.app.set_cursor(at, None);
    t.app.engine.session_mut().edit.selection = Default::default();
    t.frames(1);
    assert_eq!(started(&mut t), 0, "stopped in a repeat, where no playhead is drawn in the cycle");
}

/// A trimmed loop at bar 1, open in the piano roll, its cycle running from three quarters of a bar
/// before the song's start: at a view of one bar and of four and a half, the playhead is on screen
/// in every frame of six bars, and the note before bar 1 is drawn and can be clicked.
fn plays_in_view_at_bar_one(t: &mut T, clip: ClipId, bar: i64) {
    let (lo, end) = (-bar * 3 / 4, bar / 4);
    assert_eq!((t.app.keys.layout.clip, t.app.keys.layout.clip_start_ticks), (Some(clip.0), 0));
    assert_eq!(t.app.keys.layout.loop_cycle, Some((lo, end)));
    for bars in [1.01, 4.5] {
        t.view_bars(bars);
        t.app.open_keys(clip);
        t.frames(2);
        let g = t.app.keys.layout.grid;
        t.play();
        let mut lost = Vec::new();
        for k in 0..6 * 32 {
            let rel = t.playhead_at(k * bar / 32);
            if !t.app.keys.layout.playhead.is_some_and(|x| x >= g[0] && x <= g[2]) {
                lost.push(rel);
            }
        }
        assert!(lost.is_empty(), "{bars} bars wide: no playhead on screen in {} of 192 frames, first at {:?}", lost.len(), lost.first());
        t.app.run("transport.stop", json!({})).unwrap();
        // Scrolled as far left as it goes, the view starts at the cycle's start and no earlier.
        t.app.keys.scroll = (-10 * bar) as f64;
        t.frames(2);
        assert_eq!(t.view().0, lo as f64, "{bars} bars wide");
        let note = t.app.keys.layout.notes.iter().find(|n| n.start == lo).expect("the note before bar 1 is drawn").rect;
        assert!(note[0] >= g[0] && note[2] <= g[2] && note[1] >= g[1] && note[3] <= g[3], "{note:?} in {g:?}");
        t.frames(40);
        t.click(mid(note));
        t.frames(2);
        let selected: Vec<_> = t.app.keys.layout.notes.iter().filter(|n| n.selected).map(|n| n.start).collect();
        assert_eq!(selected, [lo], "{bars} bars wide: a click takes the note before bar 1");
    }
}

/// The start of a trimmed loop set to bar 1.
#[test]
fn a_trimmed_loop_at_bar_one_plays_in_view() {
    let mut t = T::open();
    let bar = t.clip_ticks();
    // An unlooped clip at bar 1 has nothing earlier to show: its view stops at bar 1.
    t.app.keys.scroll = -bar as f64;
    t.frames(2);
    assert_eq!(t.view().0, 0.0);
    t.add(60, 0, bar / 8);
    t.loop_to_bars(0, 8);
    let clip = t.clip;
    t.app.run("edit.trim_clip", json!({"clip": clip.0, "start": t.samples(bar + bar * 3 / 4)})).unwrap();
    t.app.engine.session_mut().find_clip_mut(clip).unwrap().start = 0;
    t.frames(2);
    plays_in_view_at_bar_one(&mut t, clip, bar);
}

/// The same by hand: a looped clip split inside bar 2 and its right half moved to bar 1.
#[test]
fn the_right_half_of_a_split_loop_moved_to_bar_one_plays_in_view() {
    let mut t = T::open();
    let bar = t.clip_ticks();
    t.add(60, 0, bar / 8);
    t.loop_to_bars(0, 8);
    let cut = t.samples(bar + bar * 3 / 4);
    t.app.run("edit.separate", json!({"tracks": [t.track.0], "at": cut})).unwrap();
    let right = {
        let s = t.app.engine.session();
        let track = s.tracks.iter().find(|x| x.id == t.track).unwrap();
        track.clips().iter().find(|c| c.start == cut).expect("the right half").id
    };
    t.app.run("edit.move_clips", json!({"clips": [right.0], "to": 0})).unwrap();
    t.frames(2);
    assert!(t.app.open_keys(right));
    t.frames(2);
    plays_in_view_at_bar_one(&mut t, right, bar);
}
