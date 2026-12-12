//! The Band detail section bar (README, Multiband Dynamics: a section bar without a switch under
//! the hero), collapsed with its summary: each band's ratios and base times. Its open panel (the
//! legend and the four detail knobs per band) is slice 5. Until then nothing about it suggests it
//! opens (the maintainer's rule: nothing is exposed before it is real): the row draws the section
//! bar's title and its collapsed summary where the kit's bar places them, with no chevron, no hover
//! or pressed state, no click target and no keyboard focus stop. Slice 5 swaps it for the kit's
//! section bar (`widgets::section_bar`) with its collapse button.

use super::{BANDS, Dev, MultibandLayout};
use crate::StudioApp;
use crate::theme::TOKENS;
use crate::tokens;
use crate::widgets::{self, r4, section_bar};
use egui::{Align2, Rect, Ui, pos2};

/// The Band detail row as last drawn: its rect, the title's and the summary's (the summary clipped
/// to the row).
#[derive(Debug, Clone, Default)]
pub struct DetailRecord {
    pub bar: [f32; 4],
    pub title: [f32; 4],
    pub summary: [f32; 4],
}

/// The collapsed summary: per band its Down and Up ratios and its base Attack and Release as their
/// knobs print them, the bands three spaces apart (`Low 8.0:1 / 3.0:1 · 35.0 ms / 120 ms   Mid …`).
pub fn summary(app: &StudioApp, dev: Dev) -> String {
    BANDS
        .iter()
        .map(|(id, name)| {
            let t = |field: &str| dev.text(app, &format!("{id}_{field}"));
            format!("{name} {} / {} · {} / {}", t("ratio_down"), t("ratio_up"), t("attack"), t("release"))
        })
        .collect::<Vec<_>>()
        .join("   ")
}

/// The row into `rect`: the title where the kit's bar puts it after its chevron's room, then the
/// summary 8 after the title (the kit's gap), in `readout.display` and `text.faint`, clipped to the
/// row. Paint only: nothing here senses the pointer or takes focus.
pub(crate) fn bar(app: &StudioApp, ui: &Ui, dev: Dev, rect: Rect, out: &mut MultibandLayout) {
    let t = &TOKENS;
    let text = summary(app, dev);
    let p = ui.painter();
    let cy = rect.center().y;
    let title = widgets::role_text(
        p,
        &tokens::TITLE_SECTION_BAR,
        "Band detail",
        t.text,
        Align2::LEFT_CENTER,
        pos2(rect.min.x + section_bar::CHEVRON + 4.0, cy),
    );
    let x = title.max.x + 8.0;
    let clip = Rect::from_x_y_ranges(x..=rect.max.x, rect.y_range());
    let sr = widgets::role_text(
        &p.with_clip_rect(clip.intersect(p.clip_rect())),
        &tokens::READOUT_DISPLAY,
        &text,
        t.text_faint,
        Align2::LEFT_CENTER,
        pos2(x, cy),
    );
    out.detail = DetailRecord { bar: r4(rect), title: r4(title), summary: r4(sr.intersect(clip)) };
    out.summary = text;
}
