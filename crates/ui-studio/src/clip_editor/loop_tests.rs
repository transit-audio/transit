//! A looped audio clip in the audio editor (#966): the view stays on the first cycle, the playhead
//! folds into it, and the repeat that plays carries a second, dimmer one.

use super::draw::folded;
use super::rig::{BAR, R};
use crate::theme::TOKENS;
use serde_json::json;
use transit_model::{Clip, ClipId, ClipLoop, SourceId};

const START: i64 = 8 * BAR;

/// A clip at bar 9 looping `start..end` out to `length`, its source read from `offset` (a slip),
/// open in the editor.
fn looped(start: i64, end: i64, length: i64, offset: i64) -> R {
    let mut r = R::new(2, offset, START, BAR);
    {
        let c = r.app.engine.session_mut().find_clip_mut(r.clip).unwrap();
        c.looping = Some(ClipLoop { start, end });
        c.length = length;
    }
    r.frames(2);
    r.app.run("view.scroll", json!({"to": START - BAR})).unwrap();
    r.frames(2);
    assert!(r.app.open_clip(r.clip));
    r.frames(2);
    r
}

impl R {
    fn width_pt(&self) -> f32 {
        self.l().well[2] - self.l().well[0]
    }

    /// The view `samples` wide from `from`.
    fn show(&mut self, from: i64, samples: i64) {
        self.app.clip_editor.view = super::view::View { spp: samples as f64 / f64::from(self.width_pt()), scroll: from as f64 };
        self.frames(1);
    }

    /// Play from `at` for one frame; where the playhead is then.
    fn play_at(&mut self, at: i64) -> i64 {
        self.app.sim.as_mut().expect("the simulated transport plays").0 = at;
        self.frames(1);
        self.app.heard_position()
    }

    /// The x of `pos` in the view last drawn, in a frame that did not page.
    fn px(&self, pos: i64) -> f32 {
        self.l().view.x(self.l().well[0], pos as f64)
    }
}

fn at(x: Option<f32>, want: f32) -> bool {
    x.is_some_and(|x| (x - want).abs() < 0.5)
}

#[test]
fn a_one_bar_audio_loop_keeps_its_bar_in_view_through_every_repeat() {
    for offset in [0, BAR / 3] {
        let mut r = looped(0, BAR, 4 * BAR, offset);
        r.show(START, BAR + BAR / 50);
        let held = r.l().view;
        r.app.run("transport.play", json!({"from": 0})).unwrap();
        for pass in 0..4 {
            for k in 0..32 {
                let pos = r.play_at(START + pass * BAR + k * BAR / 32);
                assert_eq!(r.l().view, held, "playing at {pos}: the view stays on the first cycle");
                assert!(at(r.l().playhead, r.px(pos - pass * BAR)), "at {pos}: {:?}", r.l().playhead);
                assert_eq!(r.l().playhead_repeat.is_some(), r.px(pos) <= r.l().well[2] && pass > 0, "at {pos}");
            }
        }
        for k in 0..4 {
            r.play_at(START + (4 + k) * BAR);
            assert_eq!(r.l().view, held, "past the last repeat the view stays");
            assert_eq!(r.l().playhead, None, "past the clip the playhead is off screen, not folded");
        }
        r.play_at(START - BAR / 2);
        assert_eq!((r.l().view, r.l().playhead), (held, None), "before the clip");
    }
}

#[test]
fn a_view_closer_than_the_audio_cycle_pages_inside_it_in_every_pass() {
    let mut r = looped(0, BAR, 4 * BAR, 0);
    r.show(START, 2 * BAR / 5);
    r.app.run("transport.play", json!({"from": 0})).unwrap();
    for pass in 0..4 {
        let mut pages = 0;
        let mut last = r.l().view;
        for k in 0..32 {
            let pos = (r.play_at(START + pass * BAR + k * BAR / 32) - pass * BAR) as f64;
            let v = r.l().view;
            let end = v.scroll + v.span(r.width_pt());
            assert!(pos >= v.scroll && pos <= end, "pass {pass}: {pos} is on screen: {v:?}");
            assert!(end <= (START + BAR) as f64 + 1e-3, "pass {pass}: the view ends at the loop end: {end}");
            pages += usize::from(v != last);
            last = v;
        }
        assert!(pages >= 2, "pass {pass} paged through the cycle: {pages}");
    }
}

#[test]
fn an_audio_repeat_on_screen_shows_a_second_dimmer_playhead() {
    let mut r = looped(BAR / 2, BAR, 4 * BAR, 0);
    r.show(START - BAR / 2, 5 * BAR);
    let held = r.l().view;
    r.app.run("transport.play", json!({"from": 0})).unwrap();
    let pos = r.play_at(START + BAR / 4);
    assert!(at(r.l().playhead, r.px(pos)) && r.l().playhead_repeat.is_none(), "the lead-in: one playhead");
    // A loop region of its own: the half bar from the clip's middle repeats.
    let pos = r.play_at(START + 2 * BAR + BAR / 4);
    assert_eq!(r.l().view, held);
    assert!(at(r.l().playhead, r.px(pos - 3 * BAR / 2)), "{:?} at {pos}", r.l().playhead);
    assert!(at(r.l().playhead_repeat, r.px(pos)), "{:?} at {pos}", r.l().playhead_repeat);
    let dim = TOKENS.cursor.gamma_multiply(crate::tokens::alpha::DISABLED_SECTION);
    assert!(dim.a() < TOKENS.cursor.a(), "the second one is dimmer");
    // Stopped, the standing cursor is where it was put, in a repeat too.
    r.app.run("transport.stop", json!({})).unwrap();
    r.app.set_cursor(START + 3 * BAR, None);
    r.frames(2);
    assert!(at(r.l().playhead, r.px(START + 3 * BAR)) && r.l().playhead_repeat.is_none());
}

/// The fold is the clip's own mapping: the folded time reads the frame the playing time reads, for
/// a lead-in, a loop start before the clip's, a slip and a stretch.
#[test]
fn the_audio_playhead_folds_to_the_time_that_reads_the_same_frame() {
    for (start, end) in [(0, 1000), (300, 1000), (-250, 700)] {
        let mut c = Clip::audio(ClipId(1), "loop", SourceId(1), 5_000, 48_000, 9_876);
        c.looping = Some(ClipLoop { start, end });
        c.stretch = 1.25;
        for rel in 0..c.length {
            let f = folded(&c, rel);
            assert!(f < end && (rel < end || f >= start), "{rel} folds to {f} inside {start}..{end}");
            assert_eq!(c.source_pos(f), c.source_pos_at(rel), "clip time {rel}");
        }
        assert_eq!((folded(&c, -1), folded(&c, c.length)), (-1, c.length), "outside the clip nothing folds");
        c.looping = None;
        assert_eq!(folded(&c, 5_000), 5_000, "nor in an unlooped clip");
    }
}

/// + while a repeat plays zooms about the playhead in the cycle, not the one in the repeat.
#[test]
fn zooming_while_a_repeat_plays_closes_in_on_the_cycle() {
    let mut r = looped(0, BAR, 4 * BAR, 0);
    r.show(START, 5 * BAR);
    r.app.run("transport.play", json!({"from": 0})).unwrap();
    let pos = r.play_at(START + 2 * BAR + BAR / 2);
    let x = r.px(pos - 2 * BAR);
    r.app.clip_editor_zoom(0.5);
    let zoomed = r.app.clip_editor.view;
    assert!((zoomed.x(r.l().well[0], (pos - 2 * BAR) as f64) - x).abs() < 0.01, "the folded playhead stays under the zoom");
    r.frames(1);
    assert_eq!(r.l().view, zoomed, "and nothing pages after it");
}

/// Every way the editor puts the view on a looped clip shows its first cycle: opening it (a
/// double-click on a repeat in the arrangement), Zoom to Clip, and a double-click on the open clip
/// after the view left it, at a zoom far closer than the long clip's opening margin.
#[test]
fn opening_zoom_to_clip_and_coming_back_show_the_first_cycle() {
    let mut r = looped(0, BAR, 32 * BAR, 0);
    let shows_cycle = |r: &R| {
        let v = r.l().view;
        v.scroll <= START as f64 && v.scroll + v.span(r.width_pt()) >= (START + BAR) as f64
    };
    let fitted = super::view::View::fit(START, BAR, r.width_pt());
    assert_eq!(r.l().view, fitted, "opened fitted to the cycle, not to its 32 bars");
    r.show(START + 5 * BAR, BAR);
    r.app.clip_editor_zoom_to_clip();
    r.frames(1);
    assert_eq!(r.l().view, fitted, "Zoom to Clip");
    r.show(START + 5 * BAR, 2 * BAR);
    let spp = r.l().view.spp;
    let c = r.clip_rect(r.clip);
    let t = r.app.arrange.layout.timeline;
    // Late in the clip as drawn, on its repeats.
    let x = c[2].min(t[2]) - 8.0;
    assert!(x > r.app.arrange.layout.timeline[0], "a repeat is on screen in the arrangement");
    r.frames(40);
    r.click_mods((x, (c[1] + c[3]) / 2.0 + 6.0), 2, json!({}));
    assert!(shows_cycle(&r), "back on the first cycle: {:?}", r.l().view);
    assert_eq!(r.l().view.spp, spp, "the zoom is kept");
    // Closer than the margin a fit leaves: the clip's start is still on screen.
    r.show(START + 5 * BAR, BAR / 20);
    r.frames(40);
    r.click_mods((x, (c[1] + c[3]) / 2.0 + 6.0), 2, json!({}));
    let v = r.l().view;
    assert!(v.scroll <= START as f64 && v.scroll + v.span(r.width_pt()) > START as f64, "the cycle's start is in view: {v:?}");
}

/// An unlooped clip seen far closer than a tenth of its length, the view elsewhere: a double-click
/// on it brings its start back into view.
#[test]
fn a_long_unlooped_clip_comes_back_into_view_at_a_close_zoom() {
    let mut r = R::new(2, 0, START, 4 * BAR);
    r.app.run("view.scroll", json!({"to": START - BAR})).unwrap();
    r.frames(2);
    assert!(r.app.open_clip(r.clip));
    r.frames(2);
    for span in [BAR / 20, BAR / 3, 5 * BAR] {
        r.show(START + 20 * BAR, span);
        let spp = r.l().view.spp;
        r.double_click(r.clip);
        let v = r.l().view;
        let margin = START as f64 - v.scroll;
        let most = (v.span(r.width_pt()) / 10.0).min(4.0 * BAR as f64 / 10.0);
        assert!((margin - most).abs() < 1.0, "{span} wide: the start a margin of {most} in, not {margin}");
        assert_eq!(v.spp, spp, "the zoom is kept");
    }
}

/// A one-bar loop at 140 BPM (82,285.71 samples, stored as 82,286) out to four bars, its start
/// trimmed by `cut`, as a split there leaves the right half, and opened afresh.
fn trimmed(cut: i64, want: (i64, i64)) -> R {
    const CYCLE: i64 = 82_286;
    let mut r = R::new(2, 0, START, CYCLE);
    let id = r.clip.0;
    r.app.run("clip.set_loop", json!({"clip": id, "start": 0, "end": CYCLE})).unwrap();
    r.app.run("clip.loop_to", json!({"clip": id, "to": START + 4 * CYCLE})).unwrap();
    r.app.run("edit.trim_clip", json!({"clip": id, "start": START + cut})).unwrap();
    let c = r.app.engine.session().find_clip(r.clip).unwrap().1;
    assert_eq!((c.start, c.looping), (START + cut, Some(ClipLoop { start: want.0, end: want.1 })), "the trim moves the loop");
    r.frames(2);
    assert!(r.app.open_clip(r.clip));
    r.frames(2);
    r
}

/// The editor on a trimmed loop: opening, Zoom to Clip and coming back all show the whole cycle,
/// the part before the clip's start included, and playing the clip through never moves the view.
fn keeps_its_whole_cycle(cut: i64, (lo, end): (i64, i64)) {
    let mut r = trimmed(cut, (lo, end));
    let (start, length) = {
        let c = r.app.engine.session().find_clip(r.clip).unwrap().1;
        (c.start, c.length)
    };
    let whole = super::view::View::fit(start + lo, end - lo, r.width_pt());
    assert_eq!(r.l().view, whole, "opened on one cycle and its margins");
    r.app.run("transport.play", json!({"from": 0})).unwrap();
    let frames = length / 800;
    let mut moved = 0;
    for k in 0..frames {
        let pos = r.play_at(start + k * 800);
        moved += usize::from(r.l().view != whole);
        if pos < start + length {
            let x = r.l().playhead.expect("the playhead is on screen in every pass");
            let at = whole.pos(r.l().well[0], x) - start as f64;
            assert!(at > lo as f64 - whole.spp && at < end as f64 + whole.spp, "at {pos} it stands in the cycle: {at}");
        }
    }
    assert_eq!(moved, 0, "the view moved in {moved} of {frames} frames");
    r.app.run("transport.stop", json!({})).unwrap();
    r.show(start + 2 * BAR, BAR);
    r.app.clip_editor_zoom_to_clip();
    r.frames(1);
    assert_eq!(r.l().view, whole, "Zoom to Clip");
    // Coming back, at a zoom the cycle just fits and at one far closer.
    for span in [(end - lo) * 6 / 5, BAR / 20] {
        r.show(start + 3 * BAR, span);
        assert!(r.app.open_clip(r.clip));
        r.frames(1);
        let v = r.l().view;
        let margin = (start + lo) as f64 - v.scroll;
        assert!(margin > 0.0 && margin <= v.span(r.width_pt()) / 10.0 + 1.0, "{span} wide: back at the cycle's start: {v:?}");
    }
}

/// Split on the bar 3 line at 140 BPM, one sample before the seam: the first pass is one sample.
#[test]
fn a_loop_split_on_a_bar_line_opens_on_its_whole_cycle_and_stays() {
    keeps_its_whole_cycle(164_571, (-82_285, 1));
}

/// Split three quarters into bar 2: a quarter of the cycle plays before the first repeat.
#[test]
fn a_loop_split_inside_a_bar_opens_on_its_whole_cycle_and_stays() {
    keeps_its_whole_cycle(82_286 + 61_714, (-61_714, 20_572));
}

/// A cycle longer than the clip a trim left, over a source shorter still: the zoom's bounds leave
/// room for the whole of it.
#[test]
fn a_cycle_longer_than_its_clip_still_fits_the_view() {
    let mut r = R::new(2, 0, START, BAR);
    {
        let c = r.app.engine.session_mut().find_clip_mut(r.clip).unwrap();
        c.looping = Some(ClipLoop { start: -8 * BAR, end: BAR / 4 });
        c.length = BAR / 2;
    }
    r.frames(2);
    assert!(r.app.open_clip(r.clip));
    r.frames(2);
    assert_eq!(r.l().view, super::view::View::fit(START - 8 * BAR, 8 * BAR + BAR / 4, r.width_pt()));
    // With no repeats the same loop plays nothing before the clip's start: the clip, whole.
    r.app.engine.session_mut().find_clip_mut(r.clip).unwrap().length = BAR / 8;
    r.app.clip_editor_zoom_to_clip();
    r.frames(1);
    assert_eq!(r.l().view, super::view::View::fit(START, BAR / 8, r.width_pt()));
}
