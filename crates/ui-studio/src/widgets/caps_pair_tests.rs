//! The two-role pair placement (`caps_pair`): the cap height it assumes is the shipped Plex
//! fonts' own, and its baselines put the caps of two sizes on one center, on whole pixels, at
//! 1.0, 1.5 and 2.0 pixels per point. Also the reader the places that use it share: the painted
//! runs of a frame, with where each baseline and start sits.

use super::caps_pair::{PLEX_CAP_HEIGHT, pair_baselines, snap};
use crate::tokens::TypeRole;
use egui::epaint::{ClippedShape, Shape};

pub(crate) const PPPS: [f32; 3] = [1.0, 1.5, 2.0];

/// One painted text: where its first baseline sits and the extent of its glyph advances.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    pub text: String,
    pub baseline: f32,
    pub left: f32,
    pub right: f32,
}

fn collect(shape: &Shape, out: &mut Vec<Run>) {
    match shape {
        Shape::Text(t) => {
            if let Some(row) = t.galley.rows.first()
                && let (Some(g), Some(last)) = (row.row.glyphs.first(), row.row.glyphs.last())
            {
                out.push(Run {
                    text: t.galley.text().to_string(),
                    baseline: t.pos.y + row.pos.y + g.pos.y,
                    left: t.pos.x + row.pos.x + g.pos.x,
                    right: t.pos.x + row.pos.x + last.pos.x + last.advance_width,
                });
            }
        }
        Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
        _ => {}
    }
}

/// Every text a frame painted, in paint order.
pub(crate) fn runs(shapes: &[ClippedShape]) -> Vec<Run> {
    let mut out = Vec::new();
    shapes.iter().for_each(|s| collect(&s.shape, &mut out));
    out
}

/// The vertical center of a run's caps, by the Plex cap height of `role`'s size.
pub(crate) fn caps_center(run: &Run, role: &TypeRole) -> f32 {
    run.baseline - PLEX_CAP_HEIGHT * role.size / 2.0
}

fn on_pixel(v: f32, ppp: f32) -> bool {
    (v * ppp - (v * ppp).round()).abs() < 1e-3
}

/// The shared checks of a two-role pair (`what` names the case): both caps centered on
/// `center_y` within the half pixel a whole-pixel baseline can be off by, so within a pixel of
/// each other at most, every baseline and start on a whole device pixel.
pub(crate) fn assert_pair(what: &str, ppp: f32, center_y: f32, a: (&Run, &TypeRole), b: (&Run, &TypeRole)) {
    let tol = 0.5 / ppp + 1e-3;
    let (ac, bc) = (caps_center(a.0, a.1), caps_center(b.0, b.1));
    assert!((ac - bc).abs() <= tol, "{what} at {ppp}: caps centers {ac} ({}) vs {bc} ({})", a.0.text, b.0.text);
    assert!((ac - center_y).abs() <= tol, "{what} at {ppp}: caps center {ac} ({}) vs the line's {center_y}", a.0.text);
    // The second role snaps off the first's snapped baseline, so it may be a whole pixel from the center.
    assert!((bc - center_y).abs() <= 2.0 * tol, "{what} at {ppp}: caps center {bc} ({}) vs the line's {center_y}", b.0.text);
    for r in [a.0, b.0] {
        assert!(on_pixel(r.baseline, ppp), "{what} at {ppp}: the baseline of {} is on a pixel ({})", r.text, r.baseline);
        assert!(on_pixel(r.left, ppp), "{what} at {ppp}: the start of {} is on a pixel ({})", r.text, r.left);
    }
}

/// The `sCapHeight` of a TrueType file's `OS/2` table, in font units, and its units per em.
fn os2_cap_height(font: &[u8]) -> (u16, u16) {
    let u16_at = |o: usize| u16::from_be_bytes([font[o], font[o + 1]]);
    let i16_at = |o: usize| i16::from_be_bytes([font[o], font[o + 1]]);
    let u32_at = |o: usize| u32::from_be_bytes([font[o], font[o + 1], font[o + 2], font[o + 3]]) as usize;
    let table = |tag: &[u8; 4]| {
        (0..usize::from(u16_at(4)))
            .map(|i| 12 + i * 16)
            .find(|&o| &font[o..o + 4] == tag)
            .map(|o| u32_at(o + 8))
            .unwrap_or_else(|| panic!("a {} table", String::from_utf8_lossy(tag)))
    };
    let (head, os2) = (table(b"head"), table(b"OS/2"));
    assert!(u16_at(os2) >= 2, "an OS/2 table with sCapHeight (version 2 or later)");
    (u16::try_from(i16_at(os2 + 88)).unwrap(), u16_at(head + 18))
}

#[test]
fn the_cap_height_is_the_bundled_fonts() {
    let fonts: [&[u8]; 5] = [
        include_bytes!("../../../../apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf"),
        include_bytes!("../../../../apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-Medium.ttf"),
        include_bytes!("../../../../apps/transit/assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf"),
        include_bytes!("../../../../apps/transit/assets/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf"),
        include_bytes!("../../../../apps/transit/assets/fonts/ibm-plex-mono/IBMPlexMono-Medium.ttf"),
    ];
    // The files' own metric: every face's `sCapHeight` over its units per em.
    for (i, f) in fonts.iter().enumerate() {
        let (cap, upem) = os2_cap_height(f);
        assert!((f32::from(cap) / f32::from(upem) - PLEX_CAP_HEIGHT).abs() < 1e-4, "face {i}: sCapHeight {cap} of {upem} units per em");
    }
    // Through the font API the layout tests use: the "H" egui rasterizes at 400 points is as tall as
    // the cap height says (the glyph bitmap, whole texels at the 1 pixel per point scale).
    let ctx = egui::Context::default();
    ctx.set_fonts(crate::fonts::bundled_for_tests());
    let mut height = 0.0;
    for _ in 0..3 {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::theme::probe_fonts(ui.ctx());
            for role in [&crate::tokens::TAG, &crate::tokens::chrome::BUTTON_FONT] {
                let mut job = role.job(ui.ctx(), "H", egui::Color32::WHITE);
                job.sections[0].format.font_id.size = 400.0;
                let g = ui.painter().layout_job(job);
                height = g.rows[0].row.glyphs[0].uv_rect.size.y;
                let em = height / 400.0;
                assert!(height == 0.0 || (em - PLEX_CAP_HEIGHT).abs() < 0.01, "the H bitmap of {:?} is {em} em tall", role.family);
            }
        });
        out.textures_delta.clear();
    }
    assert!(height > 0.0, "the glyph was rasterized");
}

#[test]
fn the_pair_baselines_share_a_caps_center_on_whole_pixels() {
    let roles = [(&crate::tokens::TAG, &crate::tokens::chrome::BUTTON_FONT), (&crate::tokens::chrome::BUTTON_FONT, &crate::tokens::TAG)];
    for ppp in PPPS {
        for (a, b) in roles {
            for center in [20.0, 71.0, 71.3, 100.75] {
                let (ba, bb) = pair_baselines(ppp, center, a, b);
                let (ca, cb) = (ba - PLEX_CAP_HEIGHT * a.size / 2.0, bb - PLEX_CAP_HEIGHT * b.size / 2.0);
                assert!((ca - cb).abs() <= 0.5 / ppp + 1e-3, "caps centers {ca} vs {cb} at {ppp} (center {center})");
                assert!((ca - center).abs() <= 0.5 / ppp + 1e-3, "the first role's caps center {ca} vs {center} at {ppp}");
                assert!(snap(ppp, ba) == ba && snap(ppp, bb) == bb, "baselines {ba}, {bb} are on pixels at {ppp}");
            }
        }
    }
}
