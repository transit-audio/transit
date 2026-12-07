//! The Bank and Quality buttons: a tag (Mono 10) and its name (Sans 12) sit by their caps on the
//! button's vertical center, not by their line boxes, with both baselines and both starts on whole
//! device pixels, at 1.0, 1.5 and 2.0 pixels per point in the shipped fonts.

use super::test_rig::T;
use crate::tokens::{self, chrome::BUTTON_FONT};
use crate::widgets::caps_pair_tests::{PPPS, Run, assert_pair, runs};

#[test]
fn a_tag_and_its_name_share_the_buttons_caps_center_on_whole_pixels() {
    let (mut t, tr) = T::open();
    for ppp in PPPS {
        t.ctx.set_pixels_per_point(ppp);
        t.frames(4);
        let c = t.panel(tr).cloud;
        let painted = runs(&t.shapes);
        let mut checked = 0;
        for b in c.banks.iter().chain(&c.qualities).filter(|b| !b.tag.is_empty()) {
            let inside = |r: &Run| r.baseline > b.rect[1] && r.baseline < b.rect[3] && r.left >= b.rect[0] && r.left < b.rect[2];
            let tag = painted.iter().find(|r| r.text == b.tag && inside(r)).unwrap_or_else(|| panic!("{} painted in its button", b.tag));
            let name = painted.iter().find(|r| r.text == b.name && inside(r)).unwrap_or_else(|| panic!("{} painted in its button", b.name));
            assert_pair(&format!("{} {}", b.tag, b.name), ppp, (b.rect[1] + b.rect[3]) / 2.0, (tag, &tokens::TAG), (name, &BUTTON_FONT));
            checked += 1;
        }
        assert!(checked > 0, "some picker button carries a tag");
    }
}
