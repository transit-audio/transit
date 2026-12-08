//! Device-free pad gestures, driven with synthetic pointer frames in logical points.

use super::*;
use egui::{Event, Modifiers, PointerButton, Vec2, vec2};

const SCALES: [f32; 3] = [1.0, 1.5, 2.0];
// Right, top, left, bottom, and the maximum corner. The second vector points outward.
const EDGES: [([f32; 2], [f32; 2]); 5] =
    [([1.0, 0.5], [1.0, 0.0]), ([0.5, 1.0], [0.0, -1.0]), ([0.0, 0.5], [-1.0, 0.0]), ([0.5, 0.0], [0.0, 1.0]), ([1.0, 1.0], [0.6, -0.8])];

struct Rig {
    ctx: egui::Context,
    norm: [f32; 2],
    time: f64,
    fine: bool,
}

fn rect() -> Rect {
    Rect::from_min_size(pos2(100.0, 100.0), Vec2::splat(PAD))
}

fn near(actual: [f32; 2], want: [f32; 2]) {
    for axis in 0..2 {
        assert!((actual[axis] - want[axis]).abs() < 0.00001, "{actual:?} != {want:?}");
    }
}

impl Rig {
    fn new(norm: [f32; 2], scale: f32, fine: bool) -> Self {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        let mut rig = Self { ctx, norm, time: 0.0, fine };
        rig.frame(Vec::new());
        rig.frame(Vec::new());
        assert_eq!(rig.ctx.pixels_per_point(), scale);
        rig
    }

    fn frame(&mut self, events: Vec<Event>) -> (bool, bool, bool) {
        self.time += 1.0 / 60.0;
        let mut events = events;
        events.insert(0, Event::ModifiersChanged(Modifiers { shift: self.fine, ..Modifiers::NONE }));
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 600.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut result = (false, false, false);
        let mut out = self.ctx.run_ui(raw, |ui| {
            let (response, new, accepted) = pad_input(ui, rect(), egui::Id::new("test_pad"), self.norm);
            result = (response.drag_started(), new.is_some(), accepted);
            if let Some(new) = new {
                self.norm = new;
            }
        });
        out.textures_delta.clear();
        result
    }

    fn button(&mut self, at: Pos2, pressed: bool) -> (bool, bool, bool) {
        self.frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers { shift: self.fine, ..Modifiers::NONE },
        }])
    }

    fn press(&mut self, at: Pos2) -> bool {
        self.frame(vec![Event::PointerMoved(at)]);
        self.button(at, true).2
    }
}

#[test]
fn outer_half_grabs_keep_the_offset_at_every_edge_and_scale() {
    let plot = rect().shrink(1.0);
    for scale in SCALES {
        for (initial, outward) in EDGES {
            let outward = vec2(outward[0], outward[1]);
            let center = display_well::to_screen(plot, initial);
            let press = center + outward * 6.0;
            assert!(!rect().contains(press));
            let grab = pad_grab(rect(), center, press);
            // Even one physical pixel of travel lowers a maximum (or raises a minimum).
            let first = -outward / scale;
            near(pad_grab_drag(initial, plot, press + first, first, false, grab).unwrap(), display_well::to_norm(plot, center + first));
            let mut rig = Rig::new(initial, scale, false);
            assert!(rig.press(press));
            near(rig.norm, initial);
            let mut starts = 0;
            let mut moves = 0;
            for step in 1..=20 {
                let travel = -outward * (step as f32 / scale);
                let (started, changed, _) = rig.frame(vec![Event::PointerMoved(press + travel)]);
                starts += usize::from(started);
                if changed {
                    moves += 1;
                    // Includes all travel before recognition, on the recognition frame itself.
                    near(rig.norm, display_well::to_norm(plot, center + travel));
                } else {
                    near(rig.norm, initial);
                }
            }
            assert_eq!(starts, 1);
            assert!(moves > 1);
            rig.button(press - outward * (20.0 / scale), false);
        }
    }
}

#[test]
fn bounding_strips_and_disc_corners_never_change_parameters() {
    let plot = rect().shrink(1.0);
    for scale in SCALES {
        for (initial, outward) in EDGES {
            let center = display_well::to_screen(plot, initial);
            let outward = vec2(outward[0], outward[1]);
            let tangent = vec2(-outward.y, outward.x);
            // Both points are in the bounding union: one along the edge, one near the disc's
            // bounding-box corner. Neither belongs to the actual disc or pad.
            let misses = if initial == [1.0, 1.0] {
                [center + vec2(8.0, -8.0), center + vec2(7.0, 30.0)]
            } else {
                [center + outward * 6.0 + tangent * 30.0, center + outward * 8.0 + tangent * 8.0]
            };
            for press in misses {
                assert!(!rect().contains(press));
                assert!(rect().union(Rect::from_center_size(center, Vec2::splat(2.0 * GRAB))).contains(press));
                let mut rig = Rig::new(initial, scale, false);
                assert!(!rig.press(press));
                for step in 1..=20 {
                    let (_, changed, accepted) = rig.frame(vec![Event::PointerMoved(press - outward * step as f32)]);
                    assert!(!changed && !accepted, "an invalid press cannot become valid by entering the pad");
                    near(rig.norm, initial);
                }
                rig.button(press - outward * 20.0, false);
            }
        }
    }
}

#[test]
fn elsewhere_in_the_pad_is_absolute_and_shift_counts_early_travel_once() {
    let plot = rect().shrink(1.0);
    for scale in SCALES {
        for fine in [false, true] {
            for on_dot in [false, true] {
                let initial = [0.5, 1.0];
                let center = display_well::to_screen(plot, initial);
                let press = if on_dot { center - vec2(0.0, 6.0) } else { plot.left_top() + vec2(30.0, 40.0) };
                let mut rig = Rig::new(initial, scale, fine);
                assert!(rig.press(press));
                let mut starts = 0;
                let mut waiting = 0;
                for step in 1..=20 {
                    let travel = vec2(0.0, step as f32 / scale);
                    let (started, changed, _) = rig.frame(vec![Event::PointerMoved(press + travel)]);
                    starts += usize::from(started);
                    if changed {
                        let want = if fine {
                            [initial[0], initial[1] - travel.y / plot.height() / 10.0]
                        } else {
                            display_well::to_norm(plot, if on_dot { center + travel } else { press + travel })
                        };
                        near(rig.norm, want);
                        // A stationary frame must not apply the recognition travel again.
                        rig.frame(Vec::new());
                        near(rig.norm, want);
                    } else {
                        waiting += 1;
                        near(rig.norm, initial);
                    }
                }
                assert_eq!(starts, 1);
                assert!(waiting > 0, "exercise travel before recognition");
                rig.button(press + vec2(0.0, 20.0 / scale), false);
            }
        }
    }
}

#[test]
fn grab_radius_is_inclusive_and_offset_mapping_clamps_the_center() {
    let plot = rect().shrink(1.0);
    let initial = [0.5, 1.0];
    let center = display_well::to_screen(plot, initial);
    let press = center - vec2(0.0, GRAB);
    assert!(matches!(pad_grab(rect(), center, press), PadGrab::Dot(_)));
    assert!(matches!(pad_grab(rect(), center, press - vec2(0.0, 0.01)), PadGrab::Rejected));
    let grab = pad_grab(rect(), center, press);
    for dy in [-20.0, 1.0, plot.height() + 20.0] {
        let travel = vec2(0.0, dy);
        near(pad_grab_drag(initial, plot, press + travel, travel, false, grab).unwrap(), [0.5, (1.0 - dy / plot.height()).clamp(0.0, 1.0)]);
    }
    let mut rig = Rig::new(initial, 1.0, false);
    assert!(rig.press(press));
    rig.frame(vec![Event::PointerMoved(press + vec2(0.0, 20.0))]);
    rig.button(press + vec2(0.0, 20.0), false);
    let before = rig.norm;
    let miss = pos2(rect().left() - 4.0, rect().center().y);
    assert!(!rig.press(miss), "a new press must not reuse the previous grab");
    rig.frame(vec![Event::PointerMoved(rect().center())]);
    near(rig.norm, before);
}
