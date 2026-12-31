//! Band detail and the panel as a whole (#448; README, Multiband Dynamics, "Band detail", "The ratio
//! line" and "Gestures, keys and names"): opening it by the bar and by a ratio line, its knobs read
//! back from the engine's document, the effective times, the cards; and that every parameter of the
//! device has a control on the panel, each with its help entry and its place in the focus order.

use super::test_rig::{T, info, mid};
use super::{BANDS, MultibandLayout, detail};
use crate::theme::TOKENS;
use crate::tokens::{layout as space, multiband as mb};
use transit_model::TrackId;

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.02
}

fn height(p: &MultibandLayout) -> f32 {
    p.window[3] - p.window[1]
}

fn opened() -> (T, TrackId) {
    let (mut t, tr) = T::open();
    let at = mid(t.panel(tr).detail.button);
    t.click(at, 1);
    assert!(t.panel(tr).detail.open);
    (t, tr)
}

#[test]
fn the_bar_opens_and_closes_band_detail_and_only_the_window_grows() {
    for ppp in [1.0, 1.5] {
        let (mut t, tr) = T::open();
        t.ctx.set_pixels_per_point(ppp);
        t.frames(3);
        let (closed, undo) = (t.panel(tr), t.undo_len());
        assert_eq!(closed.detail.middle.as_ref().unwrap().0, closed.summary, "collapsed: the summary");
        let at = mid(closed.detail.button);
        t.click(at, 1);
        let p = t.panel(tr);
        assert!(p.detail.open && t.undo_len() == undo, "a view choice, not an edit");
        assert!(p.detail.middle.as_ref().unwrap().0.starts_with("Ratios, attack and release per band"));
        assert_eq!((p.hero, p.strip, p.detail.bar), (closed.hero, closed.strip, closed.detail.bar), "the front keeps its size and place");
        let front = |p: &MultibandLayout| p.knobs.iter().take(9).map(|k| (k.param.clone(), k.knob.rect)).collect::<Vec<_>>();
        assert_eq!(front(&p), front(&closed));
        let panel = p.detail.panel;
        assert!(close(panel[1], p.detail.bar[3] + mb::DETAIL_GAP) && close(panel[0], p.hero[0]) && close(panel[2], p.hero[2]));
        assert!(close(height(&p) - height(&closed), mb::DETAIL_GAP + panel[3] - panel[1]), "@{ppp}: the window takes it in");
        assert!((p.footer[1] - panel[3] - space::WINDOW_PADDING).abs() <= 0.5, "@{ppp}: the footer under it, to the window's whole points");
        assert_eq!((height(&closed), height(&p)), (609.0, 760.0), "@{ppp}: the README's heights");
        // The cards sit under their columns; everything of theirs is inside them.
        for ((card, (band, name)), knobs) in p.detail.cards.iter().zip(BANDS).zip(p.knobs[9..].chunks(4)) {
            let col = p.column(band).unwrap();
            assert!(close(card.rect[0], col[0]) && close(card.rect[2], col[2]), "{name} @{ppp}");
            assert!(close(card.rect[1], panel[1] + mb::DETAIL_PADDING[0]) && card.rect[3] <= panel[3] - mb::DETAIL_PADDING[2] + 0.02, "{name}");
            assert_eq!(knobs.iter().map(|k| k.label.as_str()).collect::<Vec<_>>(), ["Down Ratio", "Up Ratio", "Attack", "Release"]);
            assert!(knobs.windows(2).all(|k| close(mid(k[1].knob.dial).0 - mid(k[0].knob.dial).0, mb::DETAIL_SLOT)), "{name}: 56 apart");
            assert!(
                knobs.iter().all(|k| k.knob.rect[1] > card.rect[1] && close(k.knob.rect[3], card.rect[3] - mb::DETAIL_CARD_PADDING[1])),
                "{name}"
            );
        }
        // The legend in its column, its lines one under the other.
        let legend = &p.detail.legend;
        assert_eq!(legend.len(), 4);
        let left = panel[0] + mb::DETAIL_PADDING[1];
        assert!(
            legend.iter().all(|(s, r)| r[0] >= left - 0.51 && r[2] <= left + mb::DETAIL_LEGEND + 0.51 && r[3] <= panel[3] && !s.is_empty()),
            "{legend:?}"
        );
        assert!(legend.windows(2).all(|l| l[0].1[3] <= l[1].1[1]), "{legend:?}");
        t.click(at, 1);
        assert_eq!((t.panel(tr).detail.open, height(&t.panel(tr))), (false, height(&closed)));
    }
}

#[test]
fn a_ratio_line_prints_the_ratios_and_opens_band_detail_and_keeps_it_open() {
    for (band, (id, _)) in BANDS.into_iter().enumerate() {
        let (mut t, tr) = T::open();
        t.set(tr, &format!("{id}_ratio_down"), 8.0);
        t.set(tr, &format!("{id}_ratio_up"), 3.0);
        let b = t.panel(tr).bands[band].clone();
        let (text, r, ink) = b.ratios;
        assert_eq!(text, "\u{2193} 8.0:1 \u{b7} \u{2191} 3.0:1");
        assert_eq!(ink, TOKENS.text_faint);
        assert!(close(mid(r).0, mid(b.column).0) && close(r[1], b.group[3] + mb::RATIO_GAP) && close(r[3] - r[1], mb::RATIO_HEIGHT));
        t.send("ui.move", serde_json::json!({"x": mid(r).0, "y": mid(r).1}));
        assert_eq!(t.panel(tr).bands[band].ratios.2, TOKENS.text_muted, "hovered");
        for _ in 0..2 {
            t.click(mid(r), 1);
            assert!(t.panel(tr).detail.open, "open, and a second click keeps it open");
        }
    }
    let font = crate::tokens::READOUT_DISPLAY;
    let t = T::new();
    let id = font.font_id(&t.ctx);
    assert!(t.ctx.fonts_mut(|f| f.has_glyphs(&id, "\u{2193}\u{2191}\u{b7}")), "the shipped font has the arrows");
}

#[test]
fn every_detail_knob_reads_and_writes_its_parameter() {
    let (mut t, tr) = opened();
    for (band, _) in BANDS {
        for (field, _) in detail::KNOBS {
            let id = format!("{band}_{field}");
            let p = info().param(&id).unwrap();
            t.set(tr, &id, p.from_normalized(0.25));
            let k = t.panel(tr).knob(&id).unwrap().clone();
            assert!((k.knob.pointer_deg - crate::widgets::knob::angle(0.25)).abs() < 0.5, "{id} shows the stored value");
            let (was, undo) = (t.param(tr, &id), t.undo_len());
            let dial = mid(k.knob.dial);
            t.drag(dial, (dial.0, dial.1 - 40.0), false);
            assert!(t.param(tr, &id) > was && t.undo_len() == undo + 1, "{id}: {} after {was}", t.param(tr, &id));
            t.click(dial, 2);
            assert_eq!(t.param(tr, &id), p.default, "{id}: a double-click resets");
        }
    }
    // Typed as they print.
    for (id, text, want) in [("low_ratio_down", "4:1", 4.0), ("mid_attack", "12.5", 12.5), ("high_release", "250 ms", 250.0)] {
        let v = mid(t.panel(tr).knob(id).unwrap().knob.value);
        t.click(v, 1);
        t.retype(text);
        t.key("Enter");
        assert_eq!(t.param(tr, id), want, "{id} typed {text:?}");
    }
}

#[test]
fn attack_and_release_show_the_time_in_use_while_time_scales_them() {
    let (mut t, tr) = opened();
    t.set(tr, "low_attack", 35.0);
    t.set(tr, "low_release", 1_000.0);
    let (closed, card) = (height(&t.panel(tr)), t.panel(tr).detail.cards[0].clone());
    assert_eq!(card.effective, ["", ""], "at x1.00");
    for (time, want) in [(0.5, ["\u{2192} 17.5 ms", "\u{2192} 500 ms"]), (10.0, ["\u{2192} 350 ms", "\u{2192} 10.0 s"])] {
        t.set(tr, "time", time);
        let p = t.panel(tr);
        assert_eq!(p.detail.cards[0].effective, want, "x{time}");
        assert_eq!(t.painted(&p.detail.cards[0].effective[0]).len(), 1, "painted under Low's Attack");
        assert_eq!(height(&p), closed, "the row is always there: the window keeps its height");
        assert_eq!((t.row(tr, "low_attack").value.as_str(), t.param(tr, "low_attack")), ("35.0 ms", 35.0), "the knob stays on the base time");
    }
}

#[test]
fn a_band_that_is_off_dims_its_card_alone() {
    let (mut t, tr) = opened();
    t.set(tr, "mid_on", 0.0);
    let dims = |t: &T| t.panel(tr).detail.cards.iter().map(|c| c.opacity).collect::<Vec<_>>();
    assert_eq!(dims(&t), [1.0, crate::tokens::alpha::DISABLED_SECTION, 1.0]);
    let dial = mid(t.panel(tr).knob("mid_attack").unwrap().knob.dial);
    let was = t.param(tr, "mid_attack");
    t.drag(dial, (dial.0, dial.1 - 40.0), false);
    assert!(t.param(tr, "mid_attack") > was, "still editable");
    t.app.toggle_bypass(tr, super::test_rig::SLOT).unwrap();
    t.frames(2);
    assert_eq!((dims(&t), t.panel(tr).opacity), (vec![1.0; 3], crate::tokens::alpha::DISABLED_SECTION), "bypassed: the panel dims once");
}

/// The device's panel is whole: each parameter a user can set has exactly one control on it, with a help
/// entry, and that control writes this parameter and no other (what it writes is each control's own
/// test's). A device that gains a parameter fails here until the panel draws it.
#[test]
fn every_parameter_of_the_device_has_one_working_control_with_a_help_entry() {
    let (mut t, tr) = opened();
    let mut rows: Vec<String> = t.window(tr).rows.iter().map(|r| r.param.clone()).collect();
    let mut all: Vec<String> = info().params.iter().map(|p| p.id.to_string()).collect();
    rows.sort();
    all.sort();
    assert_eq!(rows, all);
    let stored = |t: &T| info().params.iter().map(|p| (p.id, t.param(tr, p.id))).collect::<Vec<_>>();
    for id in all {
        let h = super::help(&id).unwrap_or_else(|| panic!("{id} has no help entry"));
        assert!(crate::help::entry(h).is_some(), "{id}: {} is not in the catalog", h.key());
        // Used where it is drawn: a button clicked, a knob or a handle dragged up and to the right, or
        // the other way where the default is the parameter's highest value.
        let (before, at) = (stored(&t), mid(t.row(tr, &id).control));
        if id.ends_with("_solo") || id.ends_with("_on") {
            t.click(at, 1);
        } else {
            let p = info().param(&id).unwrap();
            let by = if p.default < p.max { 20.0 } else { -20.0 };
            t.drag(at, (at.0 + by, at.1 - by), false);
        }
        let after = stored(&t);
        let wrote: Vec<&str> = before.iter().zip(&after).filter(|(b, a)| b != a).map(|(b, _)| b.0).collect();
        assert_eq!(wrote, [id.as_str()], "what the control of {id} wrote");
        t.set(tr, &id, info().param(&id).unwrap().default);
    }
}

/// Tab goes through the handles and buttons by identity, whatever the thresholds' order on the scale,
/// and each says its parameter and its value.
#[test]
fn tab_visits_the_handles_and_buttons_in_the_designs_order_by_name() {
    let (mut t, tr) = T::open();
    t.set(tr, "low_thr_down", -50.0);
    t.set(tr, "low_thr_up", -10.0);
    let mut seen: Vec<String> = Vec::new();
    // Once around the whole app, the window's controls among the rest.
    for _ in 0..600 {
        for pressed in [true, false] {
            let key = egui::Key::Tab;
            t.app.synthetic.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() });
        }
        t.frames(2);
        seen.append(&mut t.focused);
        if seen.last().is_some_and(|s| s.starts_with("High ratios")) {
            break;
        }
    }
    let want = [
        "Low \u{b7} Mid crossover: 90.0 Hz",
        "Mid \u{b7} High crossover: 2.50 kHz",
        "Low Solo",
        "Low On",
        "Low Down Threshold: \u{2212}50.0 dB",
        "Low Up Threshold: \u{2212}10.0 dB",
        "Low ratios: down 2.0:1, up 1.0:1. Open Band detail",
        "Mid Solo",
        "Mid On",
        "Mid Down Threshold",
        "Mid Up Threshold",
        "Mid ratios",
        "High Solo",
        "High On",
        "High Down Threshold",
        "High Up Threshold",
        "High ratios",
    ];
    let mut rest = seen.iter();
    for name in want {
        assert!(rest.any(|s| s.starts_with(name)), "{name} in its place among {seen:#?}");
    }
}
