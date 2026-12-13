//! Help > About transit: the wordmark, the version, the repository link, the licenses with the origin credit to SoundCraft
//! (#738: it lives with the other credits, not under the version), the
//! trademark notices (#737), the third-party credits and notices (the Macro Oscillator's, ADR 0033; libopus's, ADR 0048) and a button that copies the facts a bug report needs.

use crate::StudioApp;
use crate::arrange::{R4, r4};
use crate::theme::{SPACE, TOKENS};

/// The origin credit, in the licenses section with the other credits (#738): the whole line, and its three parts (the
/// middle one is the link).
const CREDIT: &str = "Based on SoundCraft by storytold (MIT or Apache 2.0)";
const CREDIT_BEFORE: &str = "Based on ";
const CREDIT_LINK: &str = "SoundCraft by storytold";
const CREDIT_AFTER: &str = " (MIT or Apache 2.0)";
const CREDIT_URL: &str = "https://github.com/storytold/soundcraft";
/// transit's own repository, linked under the version.
const REPO_LINK: &str = "github.com/transit-audio/transit";
const REPO_URL: &str = "https://github.com/transit-audio/transit";
const LICENSES: &str = "MIT OR Apache-2.0";
/// The ported DSP the app ships, credited by name (ADR 0033).
pub const THIRD_PARTY: &str =
    "Macro Oscillator: a port of Émilie Gillet's macro oscillator firmware and stmlib (MIT), by way of Oliver Rockstedt's Rust port (MIT)
Texture and Texture Synth: a port of Émilie Gillet's texture synthesizer firmware and stmlib (MIT)
Time Stretcher: a port of Émilie Gillet's texture processor firmware and stmlib (MIT)
Cross Modulator: a port of Émilie Gillet's meta-modulator firmware and stmlib (MIT)
Resonator: a port of Émilie Gillet's resonator firmware and stmlib (MIT)
Modal Voice: a port of Émilie Gillet's modal synthesizer firmware and stmlib (MIT)
Random Sequencer: a port of Émilie Gillet's random sampler firmware and stmlib (MIT)
Opus export and import: libopus 1.6.1, the Opus reference implementation, by the Xiph.Org Foundation and the Opus contributors (BSD 3-clause)";
/// Their license notices, verbatim.
pub const THIRD_PARTY_NOTICES: &str = concat!(
    include_str!("../../macro-osc/LICENSE-THIRD-PARTY"),
    "\n\n",
    include_str!("../../texture/LICENSE-THIRD-PARTY"),
    "\n\n",
    include_str!("../../granular/LICENSE-THIRD-PARTY"),
    "

",
    include_str!("../../modulator/LICENSE-THIRD-PARTY"),
    "

",
    include_str!("../../resonator/LICENSE-THIRD-PARTY"),
    "

",
    include_str!("../../modal-voice/LICENSE-THIRD-PARTY"),
    "

",
    include_str!("../../random-sequencer/LICENSE-THIRD-PARTY"),
    "

",
    include_str!("../../opus/LICENSE-THIRD-PARTY")
);
/// Trademark notices, worded as the owners' guidelines ask (#737): Steinberg's VST and ASIO usage guidelines
/// (section 15 of each) and Apple's trademark attribution example. The README, `ATTRIBUTION.md` and the site footer
/// carry the same lines; a test keeps all four in step.
pub const TRADEMARKS: &str = "VST is a registered trademark of Steinberg Media Technologies GmbH.
ASIO is a registered trademark of Steinberg Media Technologies GmbH.
Mac and macOS are trademarks of Apple Inc., registered in the U.S. and other countries and regions.";
/// The About window's content width in points. egui gave the window its default width (the window came out 340
/// wide), which wrapped the small-print paragraphs (the credits, the trademark lines, the privacy line) into many
/// short rows. 560 is wide enough that most credit lines stay on one row, and with the tool window's body padding
/// the window is about 594, which still fits a 1366x768 screen at 1x and a 1920x1080 screen at 150 percent (1280x720
/// points). Fixed, not a default, so the window does not change width with the content (a long version string, an
/// update notice).
const CONTENT_W: f32 = 560.0;
/// The window's height in points with the third-party notices collapsed, in its tallest case (measured at the width
/// above: about 606 with the always-shown privacy sentence, about 646 with an update notice too; was 513 before the
/// groups got their breathing room; plus room for the expanded header's own row): what is left of the screen below this
/// is the notices list's, from [`NOTICES_MIN_H`] up to [`NOTICES_MAX_H`].
const NOTICES_RESERVE_H: f32 = 652.0;
/// The least height the third-party notices list takes when it is expanded: it scrolls, and the window still fits
/// 1280x720 points with an update notice up.
const NOTICES_MIN_H: f32 = 60.0;
/// The most height the third-party notices list takes when it is expanded.
const NOTICES_MAX_H: f32 = 220.0;
/// Wordmark width in points.
const WORDMARK_W: f32 = 260.0;
/// Fine print: the design language's `label.caption` size (Sans 400 11), the smallest sans text.
const FINE_PRINT: f32 = 11.0;
/// The gap between the window's groups (two steps of the spacing scale).
const GROUP_GAP: f32 = 2.0 * SPACE;
/// The credits list's name column (19 steps of the spacing scale: "Texture and Texture Synth" fits).
const CREDIT_NAME_W: f32 = 19.0 * SPACE;

/// The About window's state and last frame's layout (for `ui.inspect` and tests).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AboutState {
    pub open: bool,
    /// The app's own version (the transit crate's), set at launch; empty falls back to this crate's.
    pub app_version: String,
    /// `<short sha> <date>` of the build, set at launch; empty when unknown.
    pub build: String,
    pub window: R4,
    pub wordmark: R4,
    /// The "transit <version>" line.
    pub version: String,
    pub repo: String,
    pub credit: String,
    pub licenses: String,
    pub third_party: String,
    pub trademarks: String,
    /// The "Third-party notices" header (click it to expand the list).
    pub notices: R4,
    pub copy: R4,
    pub close: R4,
    /// What the Copy button put on the clipboard last.
    pub copied: String,
}

/// "transit 0.1.0-alpha.1" (no git hash is embedded in the build).
pub fn version_line(app: &StudioApp) -> String {
    let v = if app.about.app_version.is_empty() { env!("CARGO_PKG_VERSION") } else { app.about.app_version.as_str() };
    format!("transit {v}")
}

/// The text "Copy version info" copies: version, repository, OS, and the audio device when one is open.
pub fn version_info(app: &StudioApp) -> String {
    let mut out = format!("{}\n{REPO_URL}\nOS: {} {}\n", version_line(app), std::env::consts::OS, std::env::consts::ARCH);
    match &app.player {
        Some(p) => {
            let frames = p.device_buffer.map_or("default".to_string(), |b| b.to_string());
            out += &format!(
                "Audio system: {}\nAudio device: {}\nSample rate: {} Hz\nCallback frames: {frames}\n",
                p.device_system, p.device_name, p.device_rate
            );
        }
        None => out += "Audio: no device open\n",
    }
    out
}

/// Draw the window while it is open.
pub fn window(app: &mut StudioApp, ctx: &egui::Context) {
    let info = version_info(app);
    let version = version_line(app);
    let mut s = std::mem::take(&mut app.about);
    s.window = [0.0; 4];
    if !s.open {
        app.about = s;
        return;
    }
    let mut open = true;
    let mut close = false;
    // The expanded list shrinks on a short screen so the whole window still fits it (1280x720 points at 150 percent).
    let notices_h = (ctx.content_rect().height() - NOTICES_RESERVE_H).clamp(NOTICES_MIN_H, NOTICES_MAX_H);
    let r = crate::theme::modal_window(ctx, "About transit")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_width(CONTENT_W);
            // One scheme: a centered header (the product), then groups that share the content's left edge, set apart by
            // GROUP_GAP; the fine print is last and smallest.
            ui.vertical_centered(|ui| {
                ui.add_space(SPACE);
                let (r, _) = ui.allocate_exact_size(egui::vec2(WORDMARK_W, WORDMARK_W / crate::icons::WORDMARK_ASPECT), egui::Sense::hover());
                s.wordmark = r4(crate::icons::paint_wordmark(ui.painter(), r.center().x, r.min.y, WORDMARK_W));
                ui.add_space(SPACE);
                s.version = version.clone();
                ui.label(egui::RichText::new(&s.version).strong().size(16.0).color(TOKENS.text));
                ui.add_space(SPACE / 2.0);
                if let Some(n) = &app.update.notice {
                    crate::update::notice_line(ui, n);
                    ui.add_space(SPACE / 2.0);
                }
                // The update check's privacy sentence always shows, with or without a notice: transparency does not
                // depend on an update being available.
                ui.label(egui::RichText::new(crate::update::PRIVACY).color(TOKENS.text_faint).size(FINE_PRINT));
                ui.add_space(SPACE / 2.0);
                s.repo = REPO_URL.to_string();
                ui.hyperlink_to(REPO_LINK, REPO_URL);
                ui.add_space(SPACE / 2.0);
                s.licenses = LICENSES.to_string();
                ui.label(egui::RichText::new(format!("Licensed {LICENSES}")).color(TOKENS.text_dim));
            });
            ui.add_space(GROUP_GAP);
            // Credits: a hanging list, the name in a fixed column and the description wrapping inside its own, so a
            // wrapped line never returns under the name.
            s.third_party = THIRD_PARTY.to_string();
            for line in THIRD_PARTY.lines() {
                let (name, what) = line.split_once(": ").unwrap_or(("", line));
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = SPACE;
                    ui.allocate_ui(egui::vec2(CREDIT_NAME_W, 0.0), |ui| {
                        ui.set_min_width(CREDIT_NAME_W);
                        ui.label(egui::RichText::new(name).color(TOKENS.text_dim).size(FINE_PRINT));
                    });
                    ui.add(egui::Label::new(egui::RichText::new(what).color(TOKENS.text_faint).size(FINE_PRINT)).wrap());
                });
            }
            ui.add_space(GROUP_GAP);
            s.trademarks = TRADEMARKS.to_string();
            ui.label(egui::RichText::new(TRADEMARKS).color(TOKENS.text_faint).size(FINE_PRINT));
            ui.add_space(SPACE);
            let notices = egui::CollapsingHeader::new("Third-party notices").id_salt("about_notices").show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(notices_h).show(ui, |ui| {
                    ui.label(egui::RichText::new(THIRD_PARTY_NOTICES).monospace().size(10.0).color(TOKENS.text_dim));
                });
            });
            s.notices = r4(notices.header_response.rect);
            ui.add_space(GROUP_GAP);
            ui.horizontal(|ui| {
                let copy = ui.button("Copy version info");
                s.copy = r4(copy.rect);
                if copy.clicked() {
                    ui.ctx().copy_text(info.clone());
                    s.copied = info.clone();
                }
                let b = ui.button("Close");
                s.close = r4(b.rect);
                close = b.clicked();
            });
            ui.add_space(GROUP_GAP);
            // The origin credit, last: the smallest, faintest line, with its link (the upstream license asks for the
            // notice to stay).
            s.credit = CREDIT.to_string();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(egui::RichText::new(CREDIT_BEFORE).color(TOKENS.text_faint).size(FINE_PRINT));
                ui.hyperlink_to(egui::RichText::new(CREDIT_LINK).size(FINE_PRINT), CREDIT_URL);
                ui.label(egui::RichText::new(CREDIT_AFTER).color(TOKENS.text_faint).size(FINE_PRINT));
            });
            ui.add_space(SPACE / 2.0);
        });
    if let Some(r) = r {
        s.window = r4(r.response.rect);
    }
    s.open = open && !close;
    app.about = s;
}
