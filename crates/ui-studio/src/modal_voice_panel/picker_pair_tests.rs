//! The model picker's buttons ("01 Modal"): the number (Mono 10) and the name (Sans 12) sit by their
//! caps on the button's vertical center, not by their line boxes, with both baselines and both
//! starts on whole device pixels, at 1.0, 1.5 and 2.0 pixels per point in the shipped fonts. The
//! horizontal layout is the picker's own: the name follows the number by the number gap.

use super::test_rig::T;
use crate::tokens::{self, chrome::BUTTON_FONT};
use crate::widgets::caps_pair_tests::{PPPS, assert_pair, runs};

#[test]
fn the_number_and_the_name_share_the_buttons_caps_center_on_whole_pixels() {
    let (mut t, tr) = T::open();
    for ppp in PPPS {
        t.ctx.set_pixels_per_point(ppp);
        t.frames(4);
        let h = t.panel(tr).ins.hero;
        assert!(h.picker.len() > 1, "the picker is on screen");
        let painted = runs(&t.shapes);
        for ((m, b, _), (name, nr)) in h.picker.iter().zip(&h.picker_names) {
            let number = format!("{:02}", m + 1);
            let inside = |r: &crate::widgets::caps_pair_tests::Run| r.baseline > b[1] && r.baseline < b[3] && r.left >= b[0] && r.left < b[2];
            let num = painted.iter().find(|r| r.text == number && inside(r)).unwrap_or_else(|| panic!("{number} painted in its button"));
            let nm = painted.iter().find(|r| r.text == *name && inside(r)).unwrap_or_else(|| panic!("{name} painted in its button"));
            let what = format!("{number} {name}");
            assert_pair(&what, ppp, (b[1] + b[3]) / 2.0, (num, &tokens::TAG), (nm, &BUTTON_FONT));
            // The picker's own horizontal layout: the name starts one number gap after the number
            // (a pixel snap either side), and the layout struct names the rect it painted.
            let gap = nm.left - num.right;
            assert!((gap - crate::instrument_editor::hero::NUMBER_GAP).abs() <= 1.0 / ppp + 0.05, "{what} at {ppp}: the number gap is {gap}");
            assert!((nr[0] - nm.left).abs() < 0.02, "{what} at {ppp}: the name's rect {nr:?} starts at {}", nm.left);
        }
    }
}
