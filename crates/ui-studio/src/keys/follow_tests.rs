//! The piano roll stays on the clip being edited (#785). Following the playhead pages the view only
//! while the playhead is inside what the editor shows (the open clips' spans, a looped clip's
//! repeats included); playback elsewhere in the song leaves the view where it is. A double-click on
//! a clip brings it into view, also when it is already the open clip, with the zoom and pitch kept.

use super::*;
use transit_midi::Sequence;
use transit_model::{ChannelFormat, Clip, Session, TrackKind};
use transit_time::Samples;

impl T {
    /// Samples at `ticks` from bar 1.
    fn samples(&self, ticks: i64) -> Samples {
        let s = self.app.engine.session();
        s.tempo.tick_to_samples(ticks, s.sample_rate)
    }

    /// The visible time range of the piano roll, in ticks from the open clip's start.
    fn view(&self) -> (f64, f64) {
        let l = &self.app.keys.layout;
        let w = f64::from(l.grid[2] - l.grid[0]) / l.px_per_tick;
        (l.scroll_ticks, l.scroll_ticks + w)
    }

    /// The open clip's first pass `0..clip_ticks` is wholly on screen.
    fn shows_clip(&self) -> bool {
        let (lo, hi) = self.view();
        lo <= 0.0 && hi >= self.clip_ticks() as f64
    }

    /// Double-click `clip` in the arrangement, below its name strip.
    fn double_click_clip(&mut self, clip: ClipId) {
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
    fn playhead_at(&mut self, ticks: i64) -> i64 {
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
    fn on_screen(&self, rel: i64) -> bool {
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
fn a_looped_clip_is_followed_through_its_repeats_and_not_past_them() {
    let (mut t, fill, bar) = report();
    let first = t.clip;
    // Open the fill, then the looped clip again (the report's way back).
    t.double_click_clip(fill);
    t.double_click_clip(first);
    assert!(t.shows_clip());
    // Zoomed in so bar 8 is off screen while bar 6 is shown.
    t.zoom_to(240.0);
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    // A repeat in bar 6 (inside the looped length, drawn as ghosts): followed.
    let rel = t.playhead_at(5 * bar + bar / 2);
    assert!(t.on_screen(rel), "the repeat at {rel} is followed: {:?}", t.view());
    // The fill clip at bar 8 is past the looped clip's end: the view stays.
    let held = t.view();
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
