//! The audio editor in the running UI, at 1.0 and 1.5 pixels per point (ADR 0067 step 3a): opening
//! and following, the layout, the mapping, the rulers, zoom and scroll, the playhead's follow
//! rule, the keyboard routes and Tab order. Injected events only; no player, no device, no file.

use super::rig::{BAR, R, add_source, mid, ramp};
use serde_json::json;
use transit_model::{ChannelFormat, Clip, ClipId, ClipLoop, Session, TrackKind};

const SCALES: [f32; 2] = [1.0, 1.5];

fn x_of(r: &R, pos: f64) -> f32 {
    let l = r.l();
    l.view.x(l.well[0], pos)
}

/// `double_click_opens_the_audio_editor_and_the_tab_is_editor`: a double-click on an audio body
/// opens the audio editor (not the piano roll), the Editor tab is pressed, the mixer pane gives
/// its place; Ctrl+Alt+K closes it and opens it again on the selected clip; the active tab closes it.
#[test]
fn double_click_opens_the_audio_editor_and_ctrl_alt_k_toggles_it() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp).open();
        let l = r.l();
        assert_eq!(l.clip, Some(r.clip.0), "{ppp}x");
        assert!(!r.app.keys_shown() && r.app.audio_editor_shown(), "{ppp}x: the audio half, not the piano roll");
        assert!(!r.app.mixer.layout.visible, "{ppp}x: the Editor replaces the lower panes");
        r.key("K", json!({"cmd": true, "alt": true}));
        assert!(!r.app.editor_shown(), "{ppp}x: Ctrl+Alt+K closes");
        r.key("K", json!({"cmd": true, "alt": true}));
        assert_eq!(r.l().clip, Some(r.clip.0), "{ppp}x: and opens it again on the selected clip");
        let tab = r.l().tabs[0];
        r.click(mid(tab));
        assert!(!r.app.editor_shown(), "{ppp}x: the active Editor tab closes it");
    }
}

/// A session with an audio clip at bar 2 and a MIDI clip at bar 5 on an instrument track, and a
/// second audio clip at bar 7.
fn mixed() -> (R, ClipId, ClipId) {
    let mut s = Session::default();
    let audio = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Drums"));
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    let src = add_source(&mut s, "breaks_120.wav", ramp(2, 4 * BAR as usize));
    let a = s.new_clip_id();
    assert!(transit_engine::edit::place_clip(&mut s, audio, Clip::audio(a, "breaks_120", src, 0, BAR, BAR)));
    let b = s.new_clip_id();
    assert!(transit_engine::edit::place_clip(&mut s, audio, Clip::audio(b, "fill_02", src, BAR, 6 * BAR, BAR)));
    let m = s.new_clip_id();
    assert!(transit_engine::edit::place_clip(&mut s, inst, Clip::midi(m, "Bass line", 4 * BAR, BAR, transit_midi::Sequence::default())));
    let mut r = R::with(s, audio, a, src);
    r.width = 1600.0;
    r.frames(3);
    (r, b, m)
}

/// `the_editor_follows_a_single_clip_selection` (ADR 0056 decision 1.4): while open, a click that
/// selects one clip shows it, switching to the piano roll for a MIDI clip and back; a Shift-click
/// (several selected) leaves the editor where it is.
#[test]
fn the_editor_follows_a_single_clip_selection() {
    for ppp in SCALES {
        let (r, b, m) = mixed();
        let mut r = r.ppp(ppp).open();
        assert!(r.l().active, "{ppp}x: a double-click gives the editor the keyboard");
        let rb = r.clip_rect(b);
        r.frames(40);
        r.click(mid(rb));
        assert_eq!(r.l().clip, Some(b.0), "{ppp}x: a click on another audio clip shows it");
        // The content follows; the keyboard stays with the arrangement (ADR 0067 7.1, B1).
        assert!(!r.l().active, "{ppp}x: following does not take the keyboard");
        let (view, spp) = (r.l().view, r.app.engine.session().edit.zoom.samples_per_px);
        r.key("Plus", json!({}));
        assert_eq!(r.l().view, view, "{ppp}x: + is not the editor's after a follow");
        assert!(r.app.engine.session().edit.zoom.samples_per_px < spp, "{ppp}x: + zooms the arrangement");
        // And back, so the clips stay where the clicks below expect them.
        r.key("Minus", json!({}));
        assert_eq!(r.app.engine.session().edit.zoom.samples_per_px, spp, "{ppp}x: − zooms the arrangement back");
        r.key("Escape", json!({}));
        assert!(r.app.engine.session().edit.selected_clips.is_empty(), "{ppp}x: Escape is the arrangement's Select None");
        let rm = r.clip_rect(m);
        r.frames(40);
        r.click(mid(rm));
        assert!(r.app.keys_shown() && r.app.keys.clip == Some(m), "{ppp}x: a MIDI clip switches to the piano roll");
        assert!(!r.app.audio_editor_shown());
        assert!(!r.app.keys.active, "{ppp}x: the piano roll does not take the keyboard on a follow");
        let ra = r.clip_rect(r.clip);
        r.frames(40);
        r.click(mid(ra));
        assert!(r.app.audio_editor_shown() && r.l().clip == Some(r.clip.0), "{ppp}x: back to the audio editor");
        assert!(!r.l().active);
        r.frames(40);
        r.click_mods(mid(rb), 1, json!({"shift": true}));
        assert_eq!(r.app.engine.session().edit.selected_clips.len(), 2);
        assert_eq!(r.l().clip, Some(r.clip.0), "{ppp}x: several selected: the editor stays");
        // Delete after a follow to the MIDI clip removes that clip from the session.
        r.frames(40);
        r.click(mid(r.clip_rect(m)));
        r.key("Delete", json!({}));
        assert!(r.app.engine.session().find_clip(m).is_none(), "{ppp}x: Delete removes the clicked MIDI clip");
    }
}

/// The piano roll's own regression (B1): with the roll on MIDI clip A, a click on MIDI clip B in
/// the arrangement shows B, and Delete, Ctrl+A, Ctrl+D, Up and Escape go to the arrangement.
#[test]
fn a_followed_piano_roll_leaves_the_arrangement_its_keys() {
    for ppp in SCALES {
        let mut s = Session::default();
        let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let mut ids = Vec::new();
        for k in 0..2 {
            let id = s.new_clip_id();
            let mut seq = transit_midi::Sequence::default();
            seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 });
            assert!(transit_engine::edit::place_clip(&mut s, inst, Clip::midi(id, "m", (1 + 2 * k) * BAR, BAR, seq)));
            ids.push(id);
        }
        let src = super::rig::add_source(&mut s, "x.wav", super::rig::ramp(1, 1000));
        let mut r = R::with(s, inst, ids[0], src).ppp(ppp);
        r.double_click(ids[0]);
        assert!(r.app.keys_shown() && r.app.keys.active, "{ppp}x: the double-click gives the roll the keyboard");
        r.frames(40);
        r.click(mid(r.clip_rect(ids[1])));
        assert_eq!(r.app.keys.clip, Some(ids[1]), "{ppp}x: the roll follows to B");
        assert!(!r.app.keys.active, "{ppp}x: and leaves the keyboard with the arrangement");
        // Up: a note selected in the roll does not move.
        let notes = |r: &R| match &r.app.engine.session().find_clip(ids[1]).unwrap().1.content {
            transit_model::ClipContent::Midi { sequence } => sequence.notes.to_vec(),
            _ => Vec::new(),
        };
        let before = notes(&r);
        r.app.keys.selection = before.clone();
        r.key("ArrowUp", json!({}));
        assert_eq!(notes(&r), before, "{ppp}x: Up is not the roll's");
        r.app.keys.selection.clear();
        let count = |r: &R| r.app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
        r.key("D", json!({"cmd": true}));
        assert_eq!(count(&r), 3, "{ppp}x: Ctrl+D duplicates the selected clip");
        r.key("A", json!({"cmd": true}));
        assert_eq!(r.app.engine.session().edit.selected_clips.len(), 3, "{ppp}x: Ctrl+A selects every clip");
        r.key("Escape", json!({}));
        assert!(r.app.engine.session().edit.selected_clips.is_empty() && r.app.keys_shown(), "{ppp}x: Escape is Select None; the roll stays");
        r.frames(40);
        r.click(mid(r.clip_rect(ids[1])));
        r.key("Delete", json!({}));
        assert!(r.app.engine.session().find_clip(ids[1]).is_none(), "{ppp}x: Delete removes B");
    }
}

/// The open mark (ADR 0067 decision 8): a 2 point bar inside the bottom of the clip the audio
/// editor shows, kept when the selection grows to several clips, gone when the editor closes or
/// the piano roll takes the tab.
#[test]
fn the_open_clip_carries_the_open_mark() {
    for ppp in SCALES {
        let (r, b, m) = mixed();
        let r = r.ppp(ppp);
        assert!(r.app.arrange.layout.open_mark.is_none(), "{ppp}x: nothing open, no mark");
        let mut r = r.open();
        let mark = r.app.arrange.layout.open_mark.expect("the open clip is marked");
        let c = r.clip_rect(r.clip);
        assert!((mark[3] - mark[1] - 2.0).abs() < 1e-3, "{ppp}x: 2 points tall: {mark:?}");
        assert!(mark[1] > c[1] && mark[3] <= c[3] && mark[0] >= c[0] && mark[2] <= c[2], "{ppp}x: inside the clip's bottom edge: {mark:?} in {c:?}");
        r.frames(40);
        r.click_mods(mid(r.clip_rect(b)), 1, json!({"shift": true}));
        assert!(r.app.arrange.layout.open_mark.is_some(), "{ppp}x: several selected, the mark stays");
        r.frames(40);
        r.click(mid(r.clip_rect(m)));
        assert!(r.app.arrange.layout.open_mark.is_none(), "{ppp}x: the piano roll has the tab");
    }
}

/// `the_stack_lays_out_by_the_records_table`: the editor's lanes in the running UI at pane 160 and
/// 340 points for 1, 2, 6 and 8 channels, at 1.0 and 1.5, equal the geometry the table pins
/// (geometry_tests), lanes at least 8 points, labels from 22.
#[test]
fn the_stack_lays_out_by_the_records_table() {
    for ppp in SCALES {
        for pane in [160.0f32, 340.0] {
            for ch in [1usize, 2, 6, 8] {
                let mut r = R::new(ch, 0, BAR, BAR).ppp(ppp);
                r.app.ui.keys.height = pane;
                let r = r.open();
                let l = r.l();
                assert!((l.pane[3] - l.pane[1] - pane).abs() < 0.01, "{ppp}x {pane}/{ch}: the pane {:?}", l.pane);
                let want = super::geometry::stack(pane, ch, false);
                assert_eq!(l.lanes.len(), ch, "{ppp}x {pane}/{ch}");
                for (got, w) in l.lanes.iter().zip(&want.lanes) {
                    let h = got.rect[3] - got.rect[1];
                    assert!((h - w.height).abs() < 0.02, "{ppp}x {pane}/{ch}: lane {h} for {}", w.height);
                    assert!(h >= 8.0 - 0.01);
                    assert_eq!(got.label.is_some(), ch > 1 && h >= 22.0, "{ppp}x {pane}/{ch}: label at {h}");
                }
                let well = l.well[3] - l.well[1];
                assert!((well - (pane - 33.0 - 14.0 - 20.0 - 12.0 - 16.0)).abs() < 0.02, "{ppp}x {pane}/{ch}: the well {well}");
            }
        }
    }
}

/// `the_narrow_header_keeps_the_tabs_and_snap`: in a narrow window the file line gives way first
/// and Zoom to Clip before the tabs and the Snap menu, which never overlap the name; the whole name
/// and file line stay in the tooltip text. Wide, everything is whole.
#[test]
fn the_narrow_header_keeps_the_tabs_and_snap() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp).open();
        let l = r.l();
        assert_eq!(l.name, l.name_full, "{ppp}x: wide, the name is whole");
        assert_eq!(l.file.as_deref(), Some(l.file_full.as_str()), "{ppp}x: wide, the file line is whole");
        assert!(l.zoom_button.is_some());
        for width in [900.0, 700.0, 560.0, 480.0] {
            r.width = width;
            r.frames(4);
            let l = r.l();
            let tabs_end = l.tabs[2][2];
            assert!(l.snap[2] <= l.header[2] && l.snap[0] > tabs_end, "{ppp}x {width}: the Snap menu is drawn after the tabs: {:?}", l.snap);
            if let Some(n) = l.name_rect {
                assert!(n[2] <= l.snap[0], "{ppp}x {width}: the name ends before the Snap menu");
            }
            if let Some(f) = l.file_rect {
                assert!(f[2] <= l.snap[0], "{ppp}x {width}: the file line ends before the Snap menu");
            }
            if let Some(z) = l.zoom_button {
                assert!(z[0] >= l.snap[2], "{ppp}x {width}: Zoom to Clip right of Snap");
            }
            // The order: no Zoom to Clip while the file line shows elided... the file line goes
            // first, so a hidden Zoom to Clip means no file line and a short name.
            if l.zoom_button.is_none() {
                assert!(l.file.is_none() && l.name.chars().count() <= 13, "{ppp}x {width}: {l:?}", l = (&l.file, &l.name));
            }
            if l.file.is_some() {
                assert_eq!(l.name, l.name_full, "{ppp}x {width}: the name is whole while the file line shows");
            }
            assert!(!l.name_full.is_empty() && l.file_full.contains("0:08.000"));
        }
    }
}

/// `the_region_plays_bright_and_the_source_is_dim`: each drawn column reads the frames the clip's
/// mapping reads at its position: inside the region bright, scaled by the clip gain; before and
/// after it dim through the unwrapped mapping; a looped clip's repeats wrap, and past its end the
/// source continues dim, unwrapped (ADR 0056 decision 2.1; Decided 10).
#[test]
fn the_region_plays_bright_and_the_source_is_dim() {
    for ppp in SCALES {
        for looped in [false, true] {
            let n = 4 * BAR;
            let offset = BAR / 2;
            let (start, length) = (BAR, if looped { 3 * BAR / 2 } else { BAR });
            let mut r = R::new(2, offset, start, length).ppp(ppp);
            {
                let s = r.app.engine.session_mut();
                let c = s.find_clip_mut(r.clip).unwrap();
                c.gain_db = -6.0;
                if looped {
                    c.looping = Some(ClipLoop { start: 0, end: BAR / 2 });
                }
            }
            let mut r = r.open();
            // The whole clip with its repeats in view (a looped clip opens on its first cycle).
            r.app.clip_editor.view = crate::clip_editor::view::View::fit(start, length, r.l().well[2] - r.l().well[0]);
            r.frames(2);
            let l = r.l();
            let (step, x0) = (l.view.spp / f64::from(ppp), l.well[0]);
            let g = r.app.engine.session().find_clip(r.clip).unwrap().1.gain_at(BAR / 4);
            let (mut bright, mut dim_before, mut dim_after) = (0, 0, 0);
            for c in &l.columns {
                let pos = l.view.pos(x0, c.x);
                let inside = pos >= start as f64 && pos < (start + length) as f64;
                // Keep away from the region's edges and the loop seams, where a column straddles two.
                let rel = pos - start as f64;
                let seam = |at: f64| (rel - at).abs() < 2.0 * step;
                if seam(0.0) || seam(length as f64) || (looped && (seam((BAR / 2) as f64) || seam(BAR as f64))) {
                    continue;
                }
                assert_eq!(c.region, inside, "{ppp}x looped={looped}: column at {pos} region={}", c.region);
                let frame = if inside {
                    let content = if looped { rel.rem_euclid((BAR / 2) as f64) } else { rel };
                    offset as f64 + content
                } else {
                    offset as f64 + rel
                };
                let scale = if inside { g } else { 1.0 };
                let mid_val = f64::from(c.lo + c.hi) / 2.0 / f64::from(scale);
                let read = mid_val * n as f64;
                assert!(
                    (read - frame).abs() <= step + 2.0,
                    "{ppp}x looped={looped}: at {pos} read frame {read}, the mapping reads {frame} (step {step})"
                );
                match (inside, pos < start as f64) {
                    (true, _) => bright += 1,
                    (false, true) => dim_before += 1,
                    (false, false) => dim_after += 1,
                }
            }
            assert!(bright > 50 && dim_before > 20 && dim_after > 20, "{ppp}x looped={looped}: {bright} bright, {dim_before} and {dim_after} dim");
            assert!(!l.polyline, "fitted, columns");
            if looped {
                assert!(l.loop_brace.as_ref().is_some_and(|(_, t)| !t.is_empty()), "the brace with its range");
                assert_eq!(l.cycle_lines.len(), 2, "{ppp}x: each later cycle start is a line: {:?}", l.cycle_lines);
            }
        }
    }
}

/// At one sample a column or less the waveform is a line through the samples (ADR 0056 decision
/// 2.3), and the zoom stops at 8 physical pixels a sample.
#[test]
fn sample_zoom_draws_a_line_and_stops_at_eight_pixels_a_sample() {
    for ppp in SCALES {
        let mut r = R::new(1, 0, BAR, BAR).ppp(ppp).open();
        for _ in 0..30 {
            r.key("Plus", json!({}));
        }
        let l = r.l();
        assert!(l.polyline, "{ppp}x: a line through the samples");
        assert!((l.view.spp - f64::from(ppp) / 8.0).abs() < 1e-9, "{ppp}x: the finest zoom {}", l.view.spp);
    }
}

/// `a_ruler_click_locates_snapped`: a click on the bar ruler or the source ruler puts the playhead
/// where it was clicked, snapped to the arrangement's grid; with Shift, unsnapped.
#[test]
fn a_ruler_click_locates_snapped() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp).open();
        let l = r.l().clone();
        let x = l.well[0] + (l.well[2] - l.well[0]) * 0.37;
        let at = l.view.pos(l.well[0], x).round() as i64;
        let s = r.app.engine.session().clone();
        let snapped = crate::automation::snap(&s, l.view.spp, &r.app.arrange.grid, at);
        assert_ne!(snapped, at, "the point is off the grid");
        r.click((x, (l.ruler[1] + l.ruler[3]) / 2.0));
        assert_eq!(r.app.cursor(), snapped, "{ppp}x: the bar ruler locates, snapped");
        r.click_mods((x, (l.source_ruler[1] + l.source_ruler[3]) / 2.0), 1, json!({"shift": true}));
        let got = r.app.cursor();
        assert!((got - at).abs() <= 1, "{ppp}x: the source ruler with Shift locates unsnapped: {got} for {at}");
    }
}

/// `zoom_scroll_and_zoom_to_clip`: + and − zoom about the playhead in view, Z fits the clip and X
/// returns, the button fits too, Page Up and Page Down move a view width, the wheel pans and
/// Ctrl+wheel (a pinch) zooms about the pointer, a vertical drag on the bar ruler zooms.
#[test]
fn zoom_scroll_and_zoom_to_clip() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp).open();
        let fitted = r.l().view;
        let width = r.l().well[2] - r.l().well[0];
        assert!((fitted.span(width) - BAR as f64 * 1.2).abs() < 1.0, "{ppp}x: opened fitted with 10 percent each side");
        r.app.set_cursor(BAR + BAR / 4, None);
        r.frames(2);
        let before_x = x_of(&r, (BAR + BAR / 4) as f64);
        r.key("Plus", json!({}));
        assert!((r.l().view.spp - fitted.spp / 2.0).abs() < 1e-9, "{ppp}x: + zooms in twice");
        assert!((x_of(&r, (BAR + BAR / 4) as f64) - before_x).abs() < 0.01, "{ppp}x: about the playhead");
        r.key("Minus", json!({}));
        assert!((r.l().view.spp - fitted.spp).abs() < 1e-9, "{ppp}x: − zooms back out");
        r.key("Plus", json!({}));
        r.key("Plus", json!({}));
        let zoomed = r.l().view;
        r.key("Z", json!({}));
        assert_eq!(r.l().view, fitted, "{ppp}x: Z zooms to the clip");
        r.key("X", json!({}));
        assert_eq!(r.l().view, zoomed, "{ppp}x: X returns");
        r.click(mid(r.l().zoom_button.expect("Zoom to Clip")));
        assert_eq!(r.l().view, fitted, "{ppp}x: the button zooms to the clip");
        // Page Up and Page Down need the keyboard in the editor (the button click gave it).
        r.key("PageDown", json!({}));
        assert!((r.l().view.scroll - (fitted.scroll + fitted.span(width))).abs() < 1e-6, "{ppp}x: a page later");
        r.key("PageUp", json!({}));
        assert!((r.l().view.scroll - fitted.scroll).abs() < 1e-6, "{ppp}x: a page earlier");
        let well = r.l().well;
        let at = mid(well);
        r.input("ui.scroll", json!({"x": at.0, "y": at.1, "dy": -120.0}));
        assert!(r.l().view.scroll > fitted.scroll, "{ppp}x: the plain wheel pans time");
        let v = r.l().view;
        let anchor = v.pos(well[0], at.0);
        r.input("ui.zoom", json!({"x": at.0, "y": at.1, "factor": 2.0}));
        let z = r.l().view;
        assert!((z.spp - v.spp / 2.0).abs() / v.spp < 1e-3, "{ppp}x: a pinch zooms in");
        assert!((z.x(well[0], anchor) - at.0).abs() < 0.5, "{ppp}x: about the pointer");
        let ruler = r.l().ruler;
        let from = (at.0, (ruler[1] + ruler[3]) / 2.0);
        r.input("ui.drag", json!({"x": from.0, "y": from.1, "to_x": from.0, "to_y": from.1 + 60.0}));
        assert!(r.l().view.spp < z.spp, "{ppp}x: dragging the bar ruler down zooms in");
    }
}

/// `playing_elsewhere_leaves_the_audio_editor_on_its_clip` (decision 9, the piano roll's #785
/// test's twin): playing from bar 1 past an open clip at bar 9 leaves the view on the clip while
/// the playhead is outside it; zoomed in, the view pages through the clip while the playhead is
/// inside it, and stays when it leaves; a muted clip and an inactive track never follow and show
/// no moving playhead.
#[test]
fn playing_elsewhere_leaves_the_audio_editor_on_its_clip() {
    let start = 8 * BAR;
    for case in ["plain", "muted", "inactive"] {
        let mut r = R::new(2, 0, start, BAR);
        {
            let s = r.app.engine.session_mut();
            if case == "muted" {
                s.find_clip_mut(r.clip).unwrap().muted = true;
            }
            if case == "inactive" {
                s.track_mut(r.track).unwrap().inactive = true;
            }
        }
        let mut r = r.open();
        // Zoomed in so the one-bar clip is wider than the view.
        for _ in 0..4 {
            r.key("Plus", json!({}));
        }
        let held = r.l().view;
        r.app.run("transport.play", json!({"from": 0})).unwrap();
        let mut at = 0;
        while at < start {
            r.app.sim.as_mut().expect("the simulated transport plays").0 = at;
            r.frames(1);
            assert_eq!(r.l().view, held, "{case}: playing at {at}, before the clip, the view stays");
            at += BAR / 2;
        }
        let mut pages = 0;
        let mut last = r.l().view;
        let mut at = start;
        while at < start + BAR {
            r.app.sim.as_mut().unwrap().0 = at;
            r.frames(1);
            assert_eq!(r.l().playhead_moving, case == "plain", "{case}: a moving playhead");
            if r.l().view != last {
                pages += 1;
                last = r.l().view;
            }
            if case == "plain" {
                let pos = r.app.engine.transport.position as f64;
                let w = r.l().well[2] - r.l().well[0];
                let v = r.l().view;
                assert!(pos >= v.scroll && pos <= v.scroll + v.span(w), "inside the clip the playhead {pos} is on screen: {v:?}");
            }
            at += BAR / 32;
        }
        if case == "plain" {
            assert!(pages >= 2, "the view paged through the clip: {pages}");
        } else {
            assert_eq!(pages, 0, "{case}: never follows");
        }
        let after = r.l().view;
        for k in 1..6 {
            r.app.sim.as_mut().unwrap().0 = start + BAR + k * BAR / 4;
            r.frames(1);
            assert_eq!(r.l().view, after, "{case}: past the clip the view stays");
        }
    }
}

/// The keyboard (decision 7): the Tab stops 3a has are the Snap menu, then Zoom to Clip (the tabs,
/// the chip and the name are no stops); Alt+Shift+Up and Down resize the pane by 20 points within
/// its limits; Escape gives the keyboard back to the arrangement, after which Z is not the editor's.
#[test]
fn keyboard_routes_and_tab_order() {
    for ppp in SCALES {
        let mut r = R::new(2, 0, BAR, BAR).ppp(ppp).open();
        let (snap, zoom) = (r.l().snap_id.unwrap(), r.l().zoom_id.unwrap());
        r.ctx.memory_mut(|m| m.request_focus(snap));
        r.frames(2);
        r.key("Tab", json!({}));
        assert_eq!(r.ctx.memory(|m| m.focused()), Some(zoom), "{ppp}x: Tab from Snap reaches Zoom to Clip");
        r.key("Tab", json!({"shift": true}));
        assert_eq!(r.ctx.memory(|m| m.focused()), Some(snap), "{ppp}x: Shift+Tab goes back");
        r.key("Tab", json!({"shift": true}));
        let back = r.ctx.memory(|m| m.focused());
        let tab_rects: Vec<[f32; 4]> = r.l().tabs.to_vec();
        if let Some(id) = back {
            let rect = r.ctx.read_response(id).map(|resp| resp.rect);
            for t in &tab_rects {
                assert!(rect.is_none_or(|rr| !rr.contains(egui::pos2((t[0] + t[2]) / 2.0, (t[1] + t[3]) / 2.0))), "{ppp}x: a tab is no Tab stop");
            }
            let chip = r.l().chip.unwrap();
            assert!(
                rect.is_none_or(|rr| !rr.contains(egui::pos2((chip[0] + chip[2]) / 2.0, (chip[1] + chip[3]) / 2.0))),
                "{ppp}x: the chip is no stop in 3a"
            );
        }
        // Pane height keys, from the shared Editor height.
        let well = r.l().well;
        r.click(mid(well));
        let h0 = r.app.ui.keys.height;
        r.key("ArrowUp", json!({"alt": true, "shift": true}));
        assert_eq!(r.app.ui.keys.height, h0 + 20.0, "{ppp}x: Alt+Shift+Up");
        for _ in 0..30 {
            r.key("ArrowDown", json!({"alt": true, "shift": true}));
        }
        assert_eq!(r.app.ui.keys.height, 160.0, "{ppp}x: down to 160");
        assert!((r.l().pane[3] - r.l().pane[1] - 160.0).abs() < 0.01);
        r.key("Escape", json!({}));
        assert!(!r.l().active, "{ppp}x: Escape gives the keyboard back");
        let v = r.l().view;
        r.key("Plus", json!({}));
        r.key("Z", json!({}));
        assert_eq!(r.l().view, v, "{ppp}x: the keys are the arrangement's again");
    }
}

/// `the_editor_draws_the_rendered_gain` (ADR 0056 9.6 h; ADR 0058 decision 13, slice G3): over a
/// constant source, each drawn column inside the region is the source scaled by the gain the render
/// applies at the clip sample under the column, bit for bit, through strongly curved fades, a static
/// gain and an envelope with a group sharing a time and a stretch at the floor. The expected value is
/// `transit_mix::render_clips`' output, so the drawing is held to what sounds.
#[test]
fn the_editor_draws_the_rendered_gain() {
    let level = 0.5f32;
    let (start, length) = (BAR, 2_000);
    for ppp in SCALES {
        // Opened on a bar-long clip (a 2,000-sample clip is too narrow to double-click), then
        // shortened and zoomed to.
        let mut r = R::new(1, 0, start, BAR).ppp(ppp).open();
        r.set_audio(Some(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4 * BAR as usize]] }));
        {
            let c = r.app.engine.session_mut().find_clip_mut(r.clip).unwrap();
            c.length = length;
            c.gain_db = -3.0;
            c.gain_env = vec![(0, -150.0), (150, -20.0), (1_000, 0.0), (1_000, -10.0), (1_999, 4.0)];
            c.fade_in = transit_model::Fade { len: 800, shape: transit_model::FadeShape::SCurve, curvature: 0.9 };
            c.fade_out = transit_model::Fade { len: 900, shape: transit_model::FadeShape::Exponential, curvature: -0.7 };
        }
        r.frames(2);
        r.key("Z", json!({}));
        // The track's clips through the render's clip path (no mixer stage after it).
        let sound = transit_mix::render_clips(r.app.engine.session(), r.track, transit_time::Range::new(start, start + length));
        let l = r.l();
        let x0 = l.well[0];
        // A column's gain is read at its centre's timeline position, `pos(x0) + (col + 0.5) · step`
        // (the column's index recovered from its drawn centre, which is rounded to f32).
        let step = l.view.spp / f64::from(ppp);
        let mut checked = 0;
        for c in l.columns.iter().filter(|c| c.region) {
            let col = (f64::from(c.x - x0) * f64::from(ppp) - 0.5).round();
            assert!((f64::from(x0) + (col + 0.5) / f64::from(ppp) - f64::from(c.x)).abs() < 1.0e-3, "{ppp}x: column {col} at {}", c.x);
            let rel = l.view.pos(x0, x0) + (col + 0.5) * step - start as f64;
            // A column whose centre sits on a sample boundary could name either sample.
            if (rel - rel.round()).abs() < 1.0e-6 || !(0.0..length as f64).contains(&rel) {
                continue;
            }
            let k = rel.floor() as usize;
            assert_eq!(
                c.hi.to_bits(),
                sound[0][k].to_bits(),
                "{ppp}x: the column at clip sample {k} draws {} where the render gives {}",
                c.hi,
                sound[0][k]
            );
            assert_eq!(c.lo.to_bits(), c.hi.to_bits(), "{ppp}x: a constant source draws one value a column");
            checked += 1;
        }
        assert!(checked > 100, "{ppp}x: {checked} columns compared");
    }
}
