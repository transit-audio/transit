//! The Devices row's horizontal navigation (ADR 0057 14.7, slice K2a; the behavior decided by the
//! maintainer on 2026-12-02): a chain wider than the lane scrolls sideways by the wheel, Shift and
//! the wheel, a horizontal gesture and the floating scroll bar in the pane's lower padding; a
//! device drag near the lane's edge scrolls; the device just added or moved is scrolled into view;
//! cards outside the lane are neither drawn nor hit-tested; the track tab stays put; the offset is
//! per track. Every case runs at 1.0 and at 1.5 pixels per point (the reference display scale).

use crate::devices_row::{Reveal, reveal_offset};
use crate::tests::*;
use crate::tokens::chrome;
use egui::{Event, Modifiers};

const SCALES: [f32; 2] = [1.0, 1.5];

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    t: TrackId,
}

impl Rig {
    /// An audio track with `n` Gain inserts, focused, its device row drawn at `ppp`.
    fn new(ppp: f32, n: usize) -> Self {
        let (mut app, ctx, time, t) = mixer_app();
        for _ in 0..n {
            app.add_device(t, "gain").unwrap();
        }
        app.focus(t);
        ctx.set_pixels_per_point(ppp);
        let mut rig = Rig { app, ctx, time, t };
        rig.frames(4);
        assert_eq!(rig.ctx.pixels_per_point(), ppp);
        // Each add scrolled its device into view; start every case from the row's left end.
        assert!(rig.app.mixer.device_reveal.is_none());
        rig.app.mixer.device_scroll.insert(t, 0.0);
        rig.frames(2);
        rig
    }

    fn frames(&mut self, n: usize) {
        frames(&mut self.app, &self.ctx, n, &mut self.time);
    }

    fn layout(&self) -> crate::mixer::DevicesLayout {
        self.app.mixer.devices.clone()
    }

    fn lane(&self) -> [f32; 4] {
        self.app.mixer.devices.lane
    }

    fn max(&self) -> f32 {
        let l = self.lane();
        (self.app.mixer.devices.content_width - (l[2] - l[0])).max(0.0)
    }

    /// The inserts' cards, in slot order.
    fn inserts(&self) -> Vec<crate::mixer::DeviceCard> {
        self.app.mixer.devices.cards.iter().filter(|c| c.slot.is_some()).cloned().collect()
    }

    /// Wheel `delta` with `mods` with the pointer at `at`, then frames until the scroll settles
    /// (egui spreads a wheel step over a few frames). Bounded by a frame count, not a clock.
    fn wheel(&mut self, at: (f32, f32), delta: egui::Vec2, mods: Modifiers) {
        self.app.synthetic.push(Event::PointerMoved(egui::pos2(at.0, at.1)));
        self.app.synthetic.push(Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers: mods, phase: egui::TouchPhase::Move });
        play_queue(&mut self.app, &self.ctx, &mut self.time);
        let mut last = f32::NAN;
        for _ in 0..120 {
            self.frames(1);
            let now = self.app.mixer.devices.scroll;
            if now == last {
                break;
            }
            last = now;
        }
    }
}

fn inside(outer: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= outer[0] - 0.01 && inner[1] >= outer[1] - 0.01 && inner[2] <= outer[2] + 0.01 && inner[3] <= outer[3] + 0.01
}

/// `inner` is whole within the lane's span along the row (the scroll axis).
fn in_lane(lane: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= lane[0] - 0.01 && inner[2] <= lane[2] + 0.01
}

fn zero(r: [f32; 4]) -> bool {
    r == [0.0; 4]
}

#[test]
fn reveal_offset_moves_the_least_that_shows_the_item_whole() {
    // A view of 100 scrolled to 50 shows 50..150.
    assert_eq!(reveal_offset(50.0, 60.0, 30.0, 100.0), 50.0, "already whole: unchanged");
    assert_eq!(reveal_offset(50.0, 20.0, 30.0, 100.0), 20.0, "cut at the left: its left edge at the view's");
    assert_eq!(reveal_offset(50.0, 140.0, 30.0, 100.0), 70.0, "cut at the right: its right edge at the view's");
    assert_eq!(reveal_offset(50.0, 300.0, 30.0, 100.0), 230.0, "far right");
    assert_eq!(reveal_offset(50.0, 140.0, 150.0, 100.0), 140.0, "wider than the view: its left edge");
}

/// Ten inserts at a 1400-point window overflow the lane: the bar shows in the pane's lower padding
/// under the cards, the last insert is outside the lane and is neither drawn nor hit-tested, and a
/// vertical wheel over the row scrolls it sideways until the last insert is whole and live. The
/// track tab stays put and the pane keeps its height.
#[test]
fn a_chain_wider_than_the_lane_scrolls_by_the_wheel_and_every_card_is_reachable() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 10);
        let lane = r.lane();
        let area = r.layout().area;
        assert!(r.max() > 0.0, "ten inserts overflow the lane at {ppp}");
        assert_eq!(r.layout().scroll, 0.0);
        let bar = r.layout().bar.expect("an overflowing row shows its scroll bar");
        assert!(bar.track[1] >= lane[3] - 0.01 && bar.track[3] <= area[3] + 0.01, "the bar lies in the lower padding: {:?} lane {lane:?}", bar.track);
        assert!(bar.thumb[0] >= lane[0] && bar.thumb[2] <= lane[2], "the handle stays in the lane's span");
        let cards = r.inserts();
        assert_eq!(cards.len(), 10);
        let last = cards.last().unwrap().clone();
        assert!(last.rect[0] > lane[2], "the last insert starts past the lane: {:?}", last.rect);
        assert!(!last.visible, "a card outside the lane is not drawn");
        assert!(zero(last.bypass_button) && zero(last.remove_button) && zero(last.editor_button) && zero(last.drag_handle), "and has no hit target");
        let height = area[3] - area[1];
        // A vertical wheel over the row scrolls it to the end.
        let over = ((lane[0] + lane[2]) / 2.0, (lane[1] + lane[3]) / 2.0);
        for _ in 0..12 {
            r.wheel(over, egui::vec2(0.0, -400.0), Modifiers::NONE);
        }
        assert!((r.layout().scroll - r.max()).abs() < 0.5, "the wheel reaches the end: {} of {}", r.layout().scroll, r.max());
        let last = r.inserts().last().unwrap().clone();
        assert!(last.visible && in_lane(lane, last.rect), "the last insert is whole in the lane: {:?} {lane:?}", last.rect);
        assert!(!zero(last.bypass_button) && inside(last.rect, last.bypass_button));
        assert_eq!(r.lane(), lane, "the track tab and the lane stay put while the row scrolls");
        assert_eq!(r.layout().area[3] - r.layout().area[1], height, "scrolling never changes the pane's height");
        // Its controls work there: bypass it.
        click(&mut r.app, mid(last.bypass_button));
        r.frames(4);
        assert!(
            r.app.engine.session().track(r.t).unwrap().mixer.inserts[9].as_ref().unwrap().bypass,
            "the last insert's bypass works after scrolling"
        );
        // The first insert has left the lane on the other side.
        let first = r.inserts()[0].clone();
        assert!(!first.visible && first.rect[2] < lane[0], "the first insert is scrolled out: {:?}", first.rect);
    }
}

/// A horizontal gesture, and Shift with the vertical wheel, scroll the row too.
#[test]
fn a_horizontal_gesture_and_shift_with_the_wheel_scroll_the_row() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 10);
        let lane = r.lane();
        let over = ((lane[0] + lane[2]) / 2.0, lane[1] + 20.0);
        r.wheel(over, egui::vec2(-120.0, 0.0), Modifiers::NONE);
        let after_h = r.layout().scroll;
        assert!(after_h > 0.0, "a horizontal gesture scrolls the row at {ppp}");
        r.wheel(over, egui::vec2(0.0, -120.0), Modifiers::SHIFT);
        assert!(r.layout().scroll > after_h, "Shift and the wheel scroll it further: {} after {after_h}", r.layout().scroll);
    }
}

/// Dragging the bar's handle scrolls the row by the proportional amount.
#[test]
fn dragging_the_scroll_bar_reaches_the_last_insert() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 10);
        let lane = r.lane();
        let bar = r.layout().bar.unwrap();
        assert_eq!(bar.thumb_width, chrome::SCROLL_REST);
        let from = mid(bar.thumb);
        let to = (lane[2] + 40.0, from.1);
        hold_drag(&mut r.app, &r.ctx, &mut r.time, from, to, Modifiers::NONE);
        assert_eq!(r.layout().bar.unwrap().thumb_width, chrome::SCROLL_HOVER, "dragging widens the handle");
        release_at(&mut r.app, &r.ctx, &mut r.time, to, Modifiers::NONE);
        assert!((r.layout().scroll - r.max()).abs() < 0.5, "dragging the handle to the end reaches the end: {} of {}", r.layout().scroll, r.max());
        let last = r.inserts().last().unwrap().clone();
        assert!(last.visible && in_lane(lane, last.rect), "the last insert is whole: {:?}", last.rect);
    }
}

/// The row of a chain that fits shows no bar and does not scroll.
#[test]
fn a_chain_that_fits_has_no_bar_and_does_not_scroll() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 2);
        assert_eq!(r.max(), 0.0);
        assert!(r.layout().bar.is_none());
        let lane = r.lane();
        r.wheel(((lane[0] + lane[2]) / 2.0, lane[1] + 20.0), egui::vec2(0.0, -400.0), Modifiers::NONE);
        assert_eq!(r.layout().scroll, 0.0);
        assert!(r.inserts().iter().all(|c| c.visible));
    }
}

/// A device added at the end of a long chain is scrolled into view, whole.
#[test]
fn an_added_device_is_scrolled_into_view() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 9);
        assert_eq!(r.layout().scroll, 0.0);
        r.app.add_device(r.t, "gain").unwrap();
        r.frames(3);
        let lane = r.lane();
        let last = r.inserts().last().unwrap().clone();
        assert_eq!(last.slot, Some(9));
        assert!(last.visible && in_lane(lane, last.rect), "the new device is whole in the lane at {ppp}: {:?} {lane:?}", last.rect);
        assert!(r.layout().scroll > 0.0);
        assert!(r.app.mixer.device_reveal.is_none(), "the request is spent");
    }
}

/// A card whose editor is opened from its card is scrolled into view, whole: with the row
/// scrolled so the first insert is cut at the lane's left edge, its Edit button opens the
/// editor and the row moves back by the least amount.
#[test]
fn a_card_whose_editor_opens_from_it_is_scrolled_whole() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 10);
        let lane = r.lane();
        let first = r.inserts()[0].clone();
        // Cut the first insert by 60 points at the left.
        let x0 = first.rect[0] - lane[0];
        r.app.mixer.device_scroll.insert(r.t, x0 + 60.0);
        r.frames(3);
        let cut = r.inserts()[0].clone();
        assert!(cut.visible && cut.rect[0] < lane[0], "the first insert is cut at the left: {:?}", cut.rect);
        let eb = cut.editor_button;
        click(&mut r.app, (lane[0] + 10.0_f32.min((eb[2] - lane[0]) / 2.0), (eb[1] + eb[3]) / 2.0));
        r.frames(4);
        assert!(r.app.ui.plugin_windows.contains(&(r.t, 0)), "the editor opened");
        assert!((r.layout().scroll - x0).abs() < 0.5, "the row moved back by the least amount: {} vs {x0}", r.layout().scroll);
        assert!(in_lane(lane, r.inserts()[0].rect));
    }
}

/// Nothing outside the lane takes a click: with the first insert half under the track tab's
/// margin, a click on the part of its power button left of the lane does not bypass it.
#[test]
fn no_hit_target_outside_the_visible_lane() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 10);
        let lane = r.lane();
        let x0 = r.inserts()[0].rect[0] - lane[0];
        r.app.mixer.device_scroll.insert(r.t, x0 + 40.0);
        r.frames(3);
        let first = r.inserts()[0].clone();
        let pb = first.bypass_button;
        assert!(pb[2] < lane[0], "its power button lies left of the lane: {pb:?} {lane:?}");
        click(&mut r.app, mid(pb));
        r.frames(3);
        assert!(!r.app.engine.session().track(r.t).unwrap().mixer.inserts[0].as_ref().unwrap().bypass, "a click outside the lane does nothing");
        // Every recorded control of a drawn card lies inside its card.
        for c in r.inserts().iter().filter(|c| c.visible) {
            for b in [c.bypass_button, c.remove_button, c.editor_button, c.drag_handle] {
                assert!(inside(c.rect, b), "control {b:?} leaves card {:?}", c.rect);
            }
        }
    }
}

/// Dragging a device's title to the lane's right edge scrolls the row, and the drop moves the
/// device to the end of the chain, which is then scrolled into view.
#[test]
fn a_reorder_drag_near_the_lanes_edge_scrolls_the_row() {
    for ppp in SCALES {
        let mut r = Rig::new(ppp, 10);
        let lane = r.lane();
        let first = r.inserts()[0].clone();
        let uid = r.app.engine.session().track(r.t).unwrap().mixer.inserts[0].as_ref().unwrap().uid.get();
        let from = mid(first.drag_handle);
        let edge = (lane[2] - 4.0, from.1);
        hold_drag(&mut r.app, &r.ctx, &mut r.time, from, edge, Modifiers::NONE);
        for _ in 0..240 {
            if (r.layout().scroll - r.max()).abs() < 0.5 {
                break;
            }
            r.app.synthetic.push(Event::PointerMoved(egui::pos2(edge.0, edge.1)));
            r.frames(1);
        }
        assert!((r.layout().scroll - r.max()).abs() < 0.5, "the drag at the edge scrolls to the end: {} of {}", r.layout().scroll, r.max());
        release_at(&mut r.app, &r.ctx, &mut r.time, edge, Modifiers::NONE);
        r.frames(3);
        let ins = r.app.engine.session().track(r.t).unwrap().mixer.inserts.clone();
        assert_eq!(ins[9].as_ref().map(|i| i.uid.get()), Some(uid), "the device moved to the end");
        let moved = r.inserts().last().unwrap().clone();
        assert!(moved.visible && in_lane(lane, moved.rect), "and is in view: {:?}", moved.rect);
    }
}

/// The offset is per track, kept while another track is focused.
#[test]
fn the_offset_is_per_track() {
    let mut r = Rig::new(1.0, 10);
    let other = r.app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().map(TrackId).unwrap();
    r.app.focus(r.t);
    r.app.mixer.device_scroll.insert(r.t, 300.0);
    r.frames(3);
    assert_eq!(r.layout().scroll, 300.0);
    r.app.focus(other);
    r.frames(3);
    assert_eq!(r.layout().scroll, 0.0, "the other track's row is not scrolled");
    r.app.focus(r.t);
    r.frames(3);
    assert_eq!(r.layout().scroll, 300.0, "the first track's offset is kept");
    // A request for another track is dropped, not applied here.
    r.app.reveal_device(other, Reveal::Instrument);
    r.frames(2);
    assert!(r.app.mixer.device_reveal.is_none());
    assert_eq!(r.layout().scroll, 300.0);
}
