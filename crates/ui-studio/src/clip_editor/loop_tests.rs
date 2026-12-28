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
