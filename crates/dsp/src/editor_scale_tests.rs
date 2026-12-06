//! The Scale decision (issue #153) for each kind of editor the issue names, the no-double-factor
//! rule over every input, and the setting's saved form.

#![allow(clippy::unwrap_used)]

use super::*;

const SETTINGS_MODES: [Option<ScaleMode>; 4] = [None, Some(ScaleMode::HostFactor), Some(ScaleMode::PluginZoom), Some(ScaleMode::WindowsStretch)];

fn win(support: ScaleSupport, display: f64) -> ScaleInputs {
    ScaleInputs { support, display, platform: Platform::Windows, kept_size: false, stretch_available: true }
}

fn set(step: ScaleStep, mode: Option<ScaleMode>) -> EditorScale {
    EditorScale { step, mode }
}

fn enabled(plan: &ScalePlan) -> Vec<ScaleStep> {
    plan.steps.iter().filter(|(_, e)| *e).map(|(s, _)| *s).collect()
}

fn every_setting() -> Vec<EditorScale> {
    let mut out = Vec::new();
    for step in all_steps() {
        for mode in SETTINGS_MODES {
            out.push(set(step, mode));
        }
    }
    out
}

/// The first kind: an editor that takes the host's factor draws itself sharp at the display's
/// scale under Auto, and at a chosen percentage otherwise; nothing is stretched.
#[test]
fn an_editor_that_takes_the_factor_draws_itself_at_the_display_scale_or_the_chosen_step() {
    let auto = decide(EditorScale::default(), win(ScaleSupport::Accepts, 1.5));
    assert_eq!((auto.factor, auto.stretch, auto.mode), (Some(1.5), None, ScaleMode::HostFactor));
    assert_eq!(enabled(&auto).len(), 7, "every step");
    assert_eq!(auto.reason, None);
    assert_eq!(auto.in_use, "In use: drawn by the plug-in at 150%");
    let chosen = decide(set(ScaleStep::Percent(200), None), win(ScaleSupport::Accepts, 1.5));
    assert_eq!((chosen.factor, chosen.stretch), (Some(2.0), None));
    let small = decide(set(ScaleStep::Percent(75), None), win(ScaleSupport::Accepts, 1.0));
    assert_eq!(small.factor, Some(0.75));
}

/// The second kind (K74): Auto never stretches. Under Auto an editor that refuses the factor keeps
/// its own drawing, as before #153, and a hint says that Stretched by Windows is there to try and
/// can show black; the stretch is the user's pick only (the mode, or the display's percentage).
/// The sizes on offer are its own 100 percent and the display's; the other steps are disabled
/// with a reason.
#[test]
fn an_editor_that_refuses_keeps_its_own_drawing_under_auto_and_is_stretched_only_when_picked() {
    let auto = decide(EditorScale::default(), win(ScaleSupport::Refuses, 1.5));
    assert_eq!((auto.factor, auto.stretch, auto.mode), (None, None, ScaleMode::PluginZoom), "Auto never stretches");
    assert_eq!(enabled(&auto), [ScaleStep::Auto, ScaleStep::Percent(100), ScaleStep::Percent(150)]);
    assert!(auto.reason.as_deref().unwrap().contains("it keeps its own drawing (100%); 150% needs Stretched by Windows"), "{:?}", auto.reason);
    assert_eq!(auto.in_use, "In use: the plug-in's own drawing (100%)");
    let hint = auto.hint.as_deref().unwrap();
    assert!(hint.contains("Stretched by Windows") && hint.contains("150%") && hint.contains("black"), "{hint}");
    let picked = decide(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)), win(ScaleSupport::Refuses, 1.5));
    assert_eq!((picked.factor, picked.stretch, picked.mode), (None, Some(1.5), ScaleMode::WindowsStretch), "the mode picked");
    assert_eq!(picked.in_use, "In use: stretched by Windows to 150%");
    assert_eq!(picked.hint, None);
    let own = decide(set(ScaleStep::Percent(100), None), win(ScaleSupport::Refuses, 1.5));
    assert_eq!((own.factor, own.stretch, own.mode), (None, None, ScaleMode::PluginZoom), "100%: its own drawing");
    assert!(picked.reason.as_deref().unwrap().contains("100% (its own drawing) or the display's 150%"), "{:?}", picked.reason);
    // Only the explicit mode stretches: the display's 150% in the automatic mode is not realized,
    // and the in-use line and the hint say so; with the mode picked it is stretched.
    let display = decide(set(ScaleStep::Percent(150), None), win(ScaleSupport::Refuses, 1.5));
    assert_eq!((display.factor, display.stretch, display.step), (None, None, ScaleStep::Percent(150)));
    assert_eq!(display.in_use, "In use: the plug-in's own drawing (100%; 150% needs Stretched by Windows)");
    assert!(display.hint.as_deref().unwrap().contains("150% is not drawn in Automatic mode: choose Stretched by Windows"), "{:?}", display.hint);
    let display = decide(set(ScaleStep::Percent(150), Some(ScaleMode::WindowsStretch)), win(ScaleSupport::Refuses, 1.5));
    assert_eq!(display.stretch, Some(1.5));
    // A step it cannot offer (saved when the editor was another kind) acts as Auto: not stretched.
    let other = decide(set(ScaleStep::Percent(200), None), win(ScaleSupport::Refuses, 1.5));
    assert_eq!((other.step, other.stretch), (ScaleStep::Auto, None));
    let other = decide(set(ScaleStep::Percent(200), Some(ScaleMode::WindowsStretch)), win(ScaleSupport::Refuses, 1.5));
    assert_eq!((other.step, other.stretch), (ScaleStep::Auto, Some(1.5)), "unless the stretch is the mode picked");
    // At a display of 125% the offered sizes are 100 and 125.
    assert_eq!(
        enabled(&decide(EditorScale::default(), win(ScaleSupport::Refuses, 1.25))),
        [ScaleStep::Auto, ScaleStep::Percent(100), ScaleStep::Percent(125)]
    );
    // The host factor cannot be chosen for it; picking it anyway acts as automatic (no stretch).
    let forced = decide(set(ScaleStep::Auto, Some(ScaleMode::HostFactor)), win(ScaleSupport::Refuses, 1.5));
    assert!(forced.mode_unavailable);
    assert_eq!((forced.factor, forced.stretch), (None, None));
    assert!(forced.modes.iter().any(|(m, ok)| *m == ScaleMode::HostFactor && ok.is_err()));
}

/// On a display at 100% there is nothing to stretch: the refusing editor keeps its own drawing.
#[test]
fn nothing_is_stretched_on_a_display_at_100_percent() {
    let p = decide(EditorScale::default(), win(ScaleSupport::Refuses, 1.0));
    assert_eq!((p.factor, p.stretch, p.mode), (None, None, ScaleMode::PluginZoom));
    assert_eq!(enabled(&p), [ScaleStep::Auto, ScaleStep::Percent(100)]);
    assert_eq!(p.hint, None, "nothing to suggest at 100%");
}

/// The third kind: an editor that accepts the factor and keeps its size. Auto cannot tell it from
/// the first kind (accepted is not applied), so it sends the factor and a hint names the other
/// modes; the user can then pick the Windows stretch or the plug-in's own zoom, and neither sends
/// a factor.
#[test]
fn an_editor_that_accepts_and_ignores_the_factor_can_be_stretched_or_left_to_its_own_zoom() {
    let mut inputs = win(ScaleSupport::Accepts, 1.5);
    inputs.kept_size = true;
    let auto = decide(EditorScale::default(), inputs);
    assert_eq!((auto.factor, auto.stretch, auto.mode), (Some(1.5), None, ScaleMode::HostFactor));
    assert!(auto.hint.as_deref().unwrap().contains("Stretched by Windows"), "{:?}", auto.hint);
    let stretched = decide(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)), inputs);
    assert_eq!((stretched.factor, stretched.stretch, stretched.mode), (None, Some(1.5), ScaleMode::WindowsStretch));
    assert_eq!(stretched.hint, None);
    let zoom = decide(set(ScaleStep::Percent(150), Some(ScaleMode::PluginZoom)), inputs);
    assert_eq!((zoom.factor, zoom.stretch, zoom.mode), (None, None, ScaleMode::PluginZoom));
    assert_eq!(enabled(&zoom), [ScaleStep::Auto], "its own zoom control sets the size");
    assert!(zoom.reason.as_deref().unwrap().contains("own zoom"));
    // No hint at a factor of 1 (nothing to ignore), nor without the kept size.
    assert_eq!(decide(EditorScale::default(), ScaleInputs { display: 1.0, ..inputs }).hint, None);
    assert_eq!(decide(EditorScale::default(), win(ScaleSupport::Accepts, 1.5)).hint, None);
}

/// An editor whose mode sends no factor was not asked: it may still take one, so the host factor
/// stays on offer and Automatic asks it.
#[test]
fn an_editor_not_asked_keeps_the_host_factor_on_offer() {
    let p = decide(EditorScale::default(), win(ScaleSupport::Unasked, 1.5));
    assert_eq!((p.factor, p.mode), (Some(1.5), ScaleMode::HostFactor));
    assert!(p.modes.iter().all(|(_, ok)| ok.is_ok()));
}

/// The rule for every input: never a factor and a stretch together; no factor to an editor that
/// refused; a stretch only on Windows and only with the display's scale; macOS gets neither.
#[test]
fn no_factor_is_ever_applied_twice() {
    let supports = [ScaleSupport::Accepts, ScaleSupport::Refuses, ScaleSupport::Unasked];
    let platforms = [Platform::Windows, Platform::MacOs, Platform::Linux];
    for setting in every_setting() {
        for support in supports {
            for platform in platforms {
                for display in [1.0, 1.25, 1.5, 1.75, 2.0] {
                    for kept_size in [false, true] {
                        let inputs = ScaleInputs { support, display, platform, kept_size, stretch_available: true };
                        let p = decide(setting, inputs);
                        let what = format!("{setting:?} {inputs:?} -> {p:?}");
                        assert!(p.factor.is_none() || p.stretch.is_none(), "factor and stretch: {what}");
                        assert!(p.factor.is_none() || support != ScaleSupport::Refuses, "a factor to an editor that refused: {what}");
                        if let Some(s) = p.stretch {
                            assert_eq!(platform, Platform::Windows, "{what}");
                            assert!(near(s, display), "Windows stretches by the display's scale only: {what}");
                        }
                        if platform == Platform::MacOs {
                            assert_eq!((p.factor, p.stretch), (None, None), "{what}");
                        }
                        // Auto never stretches; the stretch is only ever the user's pick.
                        if setting.is_default() {
                            assert_eq!(p.stretch, None, "Auto stretched: {what}");
                        }
                        // Stretched implies the explicit mode: nothing else ever stretches.
                        if p.stretch.is_some() {
                            assert_eq!(setting.mode, Some(ScaleMode::WindowsStretch), "a stretch the user did not pick: {what}");
                        }
                        assert_eq!(p.steps.len(), 7, "{what}");
                        let disabled = p.steps.iter().any(|(_, e)| !e);
                        assert!(!disabled || p.reason.is_some(), "a disabled step without a reason: {what}");
                        let m = menu(setting, inputs, None);
                        let checked_steps = m.iter().take(9).filter(|e| matches!(e, ScaleEntry::Choice { checked: true, .. })).count();
                        assert_eq!(checked_steps, 1, "one step checked: {what}");
                    }
                }
            }
        }
    }
}

/// Linux: only an editor that takes the factor can be scaled; there is no stretch.
#[test]
fn on_linux_only_an_editor_that_takes_the_factor_is_scaled() {
    let linux = |support| ScaleInputs { support, display: 1.5, platform: Platform::Linux, kept_size: false, stretch_available: true };
    let takes = decide(set(ScaleStep::Percent(125), None), linux(ScaleSupport::Accepts));
    assert_eq!((takes.factor, takes.stretch), (Some(1.25), None));
    assert!(takes.modes.iter().any(|(m, ok)| *m == ScaleMode::WindowsStretch && *ok == Err("Windows only")));
    let refuses = decide(EditorScale::default(), linux(ScaleSupport::Refuses));
    assert_eq!((refuses.factor, refuses.stretch, refuses.mode), (None, None, ScaleMode::PluginZoom));
    assert_eq!(enabled(&refuses), [ScaleStep::Auto]);
    assert!(refuses.reason.as_deref().unwrap().starts_with("On Linux only editors that take a scale"));
    let stretch = decide(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)), linux(ScaleSupport::Accepts));
    assert!(stretch.mode_unavailable);
    assert_eq!(stretch.stretch, None);
}

/// macOS scales editors itself: the menu says so and every choice is disabled.
#[test]
fn on_macos_the_menu_says_the_system_scales_and_disables_every_choice() {
    let inputs = ScaleInputs { support: ScaleSupport::Accepts, display: 2.0, platform: Platform::MacOs, kept_size: false, stretch_available: true };
    let p = decide(set(ScaleStep::Percent(150), Some(ScaleMode::HostFactor)), inputs);
    assert!(enabled(&p).is_empty());
    assert_eq!(p.in_use, "In use: scaled by macOS");
    let m = menu(EditorScale::default(), inputs, None);
    assert!(m.iter().all(|e| !matches!(e, ScaleEntry::Choice { enabled: true, .. })), "{m:?}");
    assert!(m.contains(&ScaleEntry::Info("macOS scales plug-in editors itself: transit does not change their size".into())));
}

/// An open editor takes a new factor at once. A stretch turned on or off, or a factor withdrawn:
/// Requires a new window; until the automatic reopen runs, the current window keeps its existing scale.
/// The menu says so.
#[test]
fn a_new_factor_applies_at_once_and_a_stretch_or_a_withdrawn_factor_on_the_next_open() {
    let w = win(ScaleSupport::Accepts, 1.5);
    let at = |s: EditorScale| decide(s, w);
    let auto = at(EditorScale::default());
    assert_eq!(applies(&auto, &at(set(ScaleStep::Percent(200), None))), Applies::Now);
    assert_eq!(applies(&auto, &at(set(ScaleStep::Percent(150), None))), Applies::Unchanged, "the same factor");
    assert_eq!(applies(&auto, &at(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)))), Applies::NextOpen);
    assert_eq!(applies(&auto, &at(set(ScaleStep::Auto, Some(ScaleMode::PluginZoom)))), Applies::NextOpen, "a factor cannot be taken back");
    let zoom = at(set(ScaleStep::Auto, Some(ScaleMode::PluginZoom)));
    assert_eq!(applies(&zoom, &auto), Applies::Now, "a factor sent to an editor that can take one");
    let r = win(ScaleSupport::Refuses, 1.5);
    let stretched = decide(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)), r);
    let own = decide(set(ScaleStep::Percent(100), None), r);
    assert_eq!(applies(&stretched, &own), Applies::NextOpen);
    // The menu of an open stretched editor whose setting now asks for its own drawing.
    let m = menu(set(ScaleStep::Percent(100), None), r, Some(&stretched));
    assert_eq!(m[0], ScaleEntry::Info("In use: stretched by Windows to 150%".into()));
    assert_eq!(m[1], ScaleEntry::Info("Next open: the plug-in's own drawing (100%)".into()));
}

/// The menu: the in-use line, Auto with the display's scale, the steps and modes with the setting
/// each stores, disabled steps with the reason line.
#[test]
fn the_menu_lists_steps_and_modes_with_the_setting_each_picks() {
    let m = menu(EditorScale::default(), win(ScaleSupport::Refuses, 1.5), None);
    let choices: Vec<(String, EditorScale, bool, bool)> = m
        .iter()
        .filter_map(|e| match e {
            ScaleEntry::Choice { label, value, checked, enabled } => Some((label.clone(), *value, *checked, *enabled)),
            _ => None,
        })
        .collect();
    assert_eq!(choices[0], ("Auto (150%)".into(), EditorScale::default(), true, true));
    assert_eq!(choices[1], ("50%".into(), set(ScaleStep::Percent(50), None), false, false));
    assert_eq!(choices[3], ("100%".into(), set(ScaleStep::Percent(100), None), false, true));
    assert_eq!(choices[7], ("Automatic: The plug-in's own zoom (no stretch)".into(), EditorScale::default(), true, true));
    assert_eq!(
        choices[8],
        (
            "Drawn by the plug-in at the host's factor (the plug-in does not take a scale from the host)".into(),
            set(ScaleStep::Auto, Some(ScaleMode::HostFactor)),
            false,
            false
        )
    );
    assert_eq!(choices[10], ("Stretched by Windows".into(), set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)), false, true));
    assert_eq!(choices.len(), 11);
    let n = m.len();
    assert!(matches!(&m[n - 2], ScaleEntry::Info(r) if r.contains("needs Stretched by Windows")), "the reason line");
    assert!(matches!(&m[n - 1], ScaleEntry::Info(h) if h.contains("Stretched by Windows") && h.contains("black")), "the hint last");
}

/// The saved form: `{"step": "auto" | <percent>, "mode": null | "host_factor" | ...}`; a missing
/// key takes its default, and a value that is not one of these does not load (as every other
/// preference: the settings loader keeps that field at its default).
#[test]
fn the_setting_round_trips_and_unknown_values_do_not_load() {
    for s in every_setting() {
        let v = serde_json::to_value(s).unwrap();
        assert_eq!(serde_json::from_value::<EditorScale>(v).unwrap(), s);
    }
    assert_eq!(
        serde_json::to_value(set(ScaleStep::Percent(150), Some(ScaleMode::WindowsStretch))).unwrap(),
        serde_json::json!({"step": 150, "mode": "windows_stretch"})
    );
    assert_eq!(serde_json::to_value(EditorScale::default()).unwrap(), serde_json::json!({"step": "auto", "mode": null}));
    assert_eq!(serde_json::from_value::<EditorScale>(serde_json::json!({})).unwrap(), EditorScale::default());
    for odd in [serde_json::json!({"step": 333}), serde_json::json!({"step": "huge"}), serde_json::json!({"mode": "sideways"})] {
        assert!(serde_json::from_value::<EditorScale>(odd.clone()).is_err(), "{odd} loads");
    }
}

/// A Windows that cannot host the DPI-unaware container (before 1803): no stretch is offered, and
/// a refusing editor keeps its own drawing with the reason said.
#[test]
fn without_the_mixed_hosting_windows_offers_no_stretch() {
    let inputs = ScaleInputs { stretch_available: false, ..win(ScaleSupport::Refuses, 1.5) };
    let p = decide(EditorScale::default(), inputs);
    assert_eq!((p.factor, p.stretch, p.mode), (None, None, ScaleMode::PluginZoom));
    assert!(p.modes.iter().any(|(m, ok)| *m == ScaleMode::WindowsStretch && *ok == Err("needs Windows 10 version 1803 or later")));
    assert!(p.reason.as_deref().unwrap().contains("cannot stretch"));
}

/// One editor's state through an open, a change while open, a DPI change and a menu pick.
#[test]
fn the_editor_state_follows_an_open_a_change_a_dpi_change_and_a_pick() {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    // Auto on an editor with the call: ask with the display's factor; it accepts.
    let first = s.before_open(1.5, true);
    assert_eq!(first.factor, Some(1.5));
    let plan = s.opened(Some((true, false)));
    assert_eq!((plan.factor, plan.stretch), (Some(1.5), None));
    assert!(s.log_line().starts_with("accepts a factor: yes; factor in use: 1.5; Windows stretch: none; in use: drawn by the plug-in at 150%"));
    // 200% while open: sent at once.
    let (applies, wanted) = s.set_setting(EditorScale { step: ScaleStep::Percent(200), mode: None });
    assert_eq!((applies, wanted.factor), (Applies::Now, Some(2.0)));
    s.applied(true, false);
    assert_eq!(s.in_use.as_ref().unwrap().factor, Some(2.0));
    // A chosen percentage stays on a DPI change.
    assert_eq!(s.dpi_changed(1.25), None);
    // Back to Auto, then a DPI change sends the new display scale.
    let _ = s.set_setting(EditorScale::default());
    s.applied(true, false);
    assert_eq!(s.dpi_changed(2.0), Some(2.0));
    // Stretched by Windows while open: next open, and the menu says so.
    let (applies, _) = s.set_setting(EditorScale { mode: Some(ScaleMode::WindowsStretch), ..EditorScale::default() });
    assert_eq!(applies, Applies::NextOpen);
    let entries = s.menu().to_vec();
    assert!(matches!(&entries[1], ScaleEntry::Info(t) if t == "Next open: stretched by Windows to 200%"), "{entries:?}");
    // A pick maps the entry's index to the setting it stores; a disabled or info entry is none.
    let idx = entries.iter().position(|e| matches!(e, ScaleEntry::Choice { label, .. } if label == "75%")).unwrap();
    assert_eq!(s.pick(idx), None, "75% is not offered while stretched");
    let auto = entries.iter().position(|e| matches!(e, ScaleEntry::Choice { label, .. } if label.starts_with("Automatic"))).unwrap();
    assert_eq!(s.pick(auto), Some(EditorScale::default()));
    assert_eq!(s.pick(0), None, "the in-use line");
    // Closed and opened again: the stretch is in use; the factor is not asked (the mode sends none).
    s.closed();
    let again = s.before_open(1.5, true);
    assert_eq!(again.factor, None);
    let plan = s.opened(None);
    assert_eq!((plan.factor, plan.stretch), (None, Some(1.5)));
    // An editor without the call refuses without being asked, and under Auto keeps its own drawing.
    let mut r = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    assert_eq!(r.before_open(1.5, false).stretch, None);
    assert_eq!(r.opened(None).factor, None);
    assert!(
        r.log_line().starts_with("accepts a factor: no; factor in use: none; Windows stretch: none; in use: the plug-in's own drawing (100%)"),
        "{}",
        r.log_line()
    );
}

fn open_accepting(display: f64) -> ScaleState {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    assert_eq!(s.before_open(display, true).factor, Some(display));
    s.opened(Some((true, false)));
    s
}

fn first_line(s: &mut ScaleState) -> String {
    match &s.menu()[0] {
        ScaleEntry::Info(t) => t.clone(),
        e => panic!("{e:?}"),
    }
}

/// Review of #153, item 2: a stretch picked while open.
/// Requires a new window; until the automatic reopen runs, the current window keeps its existing scale.
/// A DPI change meanwhile acts on what is applied (the host factor), not on the pending choice: moved to a
/// 200% monitor and back, the editor gets 2 and then 1.5 again, and the menu and the log say host
/// factor throughout.
#[test]
fn a_pending_stretch_leaves_the_open_editor_at_the_host_factor_through_dpi_changes() {
    let mut s = open_accepting(1.5);
    let (applies, _) = s.set_setting(EditorScale { step: ScaleStep::Auto, mode: Some(ScaleMode::WindowsStretch) });
    assert_eq!(applies, Applies::NextOpen);
    assert_eq!(s.dpi_changed(2.0), Some(2.0));
    s.dpi_answer(true, false);
    assert_eq!(first_line(&mut s), "In use: drawn by the plug-in at 200%");
    assert!(matches!(&s.menu()[1], ScaleEntry::Info(t) if t == "Next open: stretched by Windows to 200%"));
    assert!(s.log_line().contains("factor in use: 2; Windows stretch: none; in use: drawn by the plug-in at 200%"), "{}", s.log_line());
    assert_eq!(s.dpi_changed(1.5), Some(1.5), "back on the 150% monitor the editor gets 1.5 again");
    s.dpi_answer(true, false);
    assert_eq!(first_line(&mut s), "In use: drawn by the plug-in at 150%");
    let p = s.in_use.as_ref().unwrap();
    assert_eq!((p.factor, p.stretch, p.mode), (Some(1.5), None, ScaleMode::HostFactor));
}

/// Review of #153, item 3: a live percentage the editor refuses leaves its factor as it was and is
/// recorded, so no later factor goes to it (neither a pick nor a DPI change).
#[test]
fn a_refused_live_factor_changes_nothing_on_screen_and_stops_later_factors() {
    let mut s = open_accepting(1.5);
    let (applies, wanted) = s.set_setting(EditorScale { step: ScaleStep::Percent(200), mode: None });
    assert_eq!((applies, wanted.factor), (Applies::Now, Some(2.0)));
    s.applied(false, false);
    let p = s.in_use.as_ref().unwrap();
    assert_eq!((p.factor, p.stretch, p.mode), (Some(1.5), None, ScaleMode::HostFactor), "the factor it took stays; no stretch appears");
    assert!(s.log_line().starts_with("accepts a factor: no; factor in use: 1.5; Windows stretch: none"));
    let (applies, wanted) = s.set_setting(EditorScale::default());
    assert_eq!((applies, wanted.factor), (Applies::NextOpen, None), "no factor to an editor that refused");
    assert_eq!(s.dpi_changed(2.0), None, "nor on a DPI change");
}

/// Review of #153, item 3: a refusal during a DPI change is recorded and the old factor stays.
#[test]
fn a_refusal_during_a_dpi_change_is_recorded_and_the_old_factor_stays() {
    let mut s = open_accepting(1.5);
    assert_eq!(s.dpi_changed(2.0), Some(2.0));
    s.dpi_answer(false, false);
    assert_eq!(s.in_use.as_ref().unwrap().factor, Some(1.5));
    assert_eq!(first_line(&mut s), "In use: drawn by the plug-in at 150%");
    assert_eq!(s.dpi_changed(1.25), None, "no factor after a refusal");
}

/// VST3's answer after `attached` is kept: a refusal there is recorded and stops later factors.
#[test]
fn the_answer_after_attached_is_kept() {
    let mut s = open_accepting(1.5);
    s.after_attach(false, false);
    assert_eq!(s.support, Some(ScaleSupport::Refuses));
    assert_eq!(s.in_use.as_ref().unwrap().factor, Some(1.5), "what was taken before attached stays");
    assert_eq!(s.dpi_changed(2.0), None);
    let mut k = open_accepting(1.5);
    k.after_attach(true, true);
    assert!(k.in_use.as_ref().unwrap().hint.is_some(), "a size kept after attached gives the hint");
}

/// The every-input rule against the per-editor state: for every opening setting, every kind of
/// editor, every pick while open, DPI changes and every answer, what is in use never has a factor
/// and a stretch together, the stretch never turns on or off while open, and no factor is asked
/// for after a refusal.
#[test]
fn no_factor_is_applied_twice_through_the_editor_state() {
    let answers = [Some(true), Some(false), None];
    for open in every_setting() {
        for kind in answers {
            for pick in every_setting() {
                for reply in [true, false] {
                    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, setting: open, ..ScaleState::default() };
                    let first = s.before_open(1.5, kind.is_some());
                    let answer = first.factor.and(kind).map(|a| (a, false));
                    let plan = s.opened(answer);
                    let stretched = plan.stretch.is_some();
                    let what = format!("{open:?} {kind:?} -> {pick:?} reply {reply}");
                    let check = |s: &ScaleState, what: &str| {
                        let p = s.in_use.as_ref().unwrap();
                        assert!(p.factor.is_none() || p.stretch.is_none(), "{what}: {p:?}");
                        assert_eq!(p.stretch.is_some(), stretched, "{what}: the stretch changed while open");
                    };
                    check(&s, &what);
                    let factor_before = s.in_use.as_ref().unwrap().factor;
                    let (applies, wanted) = s.set_setting(pick);
                    if applies == Applies::Unchanged && pick != open {
                        // A pick equal to what is in use (the same factor, the same stretch) is
                        // in use at once with its own policy.
                        let p = s.in_use.as_ref().unwrap();
                        assert_eq!((p.step, p.factor), (wanted.step, factor_before), "{what}: the policy of an equal pick");
                    }
                    if applies == Applies::Now {
                        assert!(s.support != Some(ScaleSupport::Refuses) && wanted.factor.is_some(), "{what}");
                        s.applied(reply, false);
                    }
                    check(&s, &what);
                    for d in [2.0, 1.5, 1.25] {
                        let refused = s.support == Some(ScaleSupport::Refuses);
                        if let Some(f) = s.dpi_changed(d) {
                            assert!(!refused, "{what}: a factor after a refusal");
                            assert_eq!(f, d);
                            s.dpi_answer(reply, false);
                        }
                        check(&s, &what);
                    }
                }
            }
        }
    }
}

/// Review round 3, finding 1: a pick with the same factor (Auto on a 150% display, then 150%)
/// changes nothing on screen but is in use at once: on a 200% display no factor is sent, the
/// editor stays at 150%, and the menu checks 150% with "In use" at 150%. The reverse (fixed 150%,
/// then Auto) follows the display: factor 2 is sent.
#[test]
fn a_pick_with_the_same_factor_takes_its_policy_at_once() {
    let mut s = open_accepting(1.5);
    let (applies, _) = s.set_setting(EditorScale { step: ScaleStep::Percent(150), mode: None });
    assert_eq!(applies, Applies::Unchanged, "nothing to send");
    assert_eq!(s.dpi_changed(2.0), None, "a fixed 150% does not follow the display");
    assert_eq!(first_line(&mut s), "In use: drawn by the plug-in at 150%");
    let checked: Vec<String> = s
        .menu()
        .iter()
        .filter_map(|e| match e {
            ScaleEntry::Choice { label, checked: true, .. } => Some(label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(checked[0], "150%", "{checked:?}");
    let mut r = ScaleState {
        stretch_available: true,
        platform: Platform::Windows,
        setting: EditorScale { step: ScaleStep::Percent(150), mode: None },
        ..ScaleState::default()
    };
    r.before_open(1.5, true);
    r.opened(Some((true, false)));
    assert_eq!(r.set_setting(EditorScale::default()).0, Applies::Unchanged);
    assert_eq!(r.dpi_changed(2.0), Some(2.0), "Auto follows the display");
    r.dpi_answer(true, false);
    assert_eq!(first_line(&mut r), "In use: drawn by the plug-in at 200%");
}

/// Review round 3, note 5: the kept-size hint follows the latest answer after a DPI change.
#[test]
fn the_kept_size_hint_follows_a_dpi_change() {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    s.before_open(1.5, true);
    s.opened(Some((true, true)));
    assert!(s.in_use.as_ref().unwrap().hint.is_some(), "accepted 1.5 and kept its size");
    assert_eq!(s.dpi_changed(2.0), Some(2.0));
    s.dpi_answer(true, false);
    assert_eq!(s.in_use.as_ref().unwrap().hint, None, "it resized for 2.0: no hint");
}

/// Auto never stretches, through the per-editor state: a refusing editor opened under Auto keeps
/// its own drawing, its menu says Automatic is its own drawing and hints at the stretch; the user's
/// pick of Stretched by Windows:
/// Requires a new window; until the automatic reopen runs, the current window keeps its existing scale.
/// The open after it stretches the editor, as before.
#[test]
fn under_auto_a_refusing_editor_keeps_its_own_drawing_and_the_stretch_is_the_users_pick() {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    assert!(s.auto());
    assert_eq!(s.before_open(1.5, true).factor, Some(1.5), "asked with the display's factor");
    let plan = s.opened(Some((false, false)));
    assert_eq!((plan.factor, plan.stretch, plan.mode), (None, None, ScaleMode::PluginZoom));
    let entries = s.menu().to_vec();
    assert_eq!(entries[0], ScaleEntry::Info("In use: the plug-in's own drawing (100%)".into()));
    assert!(
        entries
            .iter()
            .any(|e| matches!(e, ScaleEntry::Choice { label, checked: true, .. } if label == "Automatic: The plug-in's own zoom (no stretch)"))
    );
    assert!(matches!(entries.last(), Some(ScaleEntry::Info(h)) if h.contains("black")), "{entries:?}");
    let pick = EditorScale { step: ScaleStep::Auto, mode: Some(ScaleMode::WindowsStretch) };
    assert!(!ScaleState { setting: pick, ..ScaleState::default() }.auto());
    assert_eq!(s.set_setting(pick).0, Applies::NextOpen);
    assert!(matches!(&s.menu()[1], ScaleEntry::Info(t) if t == "Next open: stretched by Windows to 150%"));
    s.closed();
    assert_eq!(s.before_open(1.5, true).factor, None);
    assert_eq!(s.opened(None).stretch, Some(1.5), "stretched once picked");
    // Reopened under Auto again: its own drawing, not stretched.
    s.closed();
    let _ = s.set_setting(EditorScale::default());
    s.before_open(1.5, true);
    assert_eq!(s.opened(Some((false, false))).stretch, None);
}

/// Under Auto the factor goes again after `attached` whatever the first answer was (the open as
/// before #153); an editor that refused it before `attached` and takes it after is drawn at it.
#[test]
fn under_auto_an_editor_that_takes_the_factor_only_after_attached_is_drawn_at_it() {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    s.before_open(1.5, true);
    s.opened(Some((false, false)));
    s.after_attach(true, false);
    let p = s.in_use.as_ref().unwrap();
    assert_eq!((p.factor, p.stretch, p.mode), (Some(1.5), None, ScaleMode::HostFactor));
    assert_eq!(p.in_use, "In use: drawn by the plug-in at 150%");
    assert_eq!(s.dpi_changed(2.0), Some(2.0), "it follows the display from now on");
    // Refused both times: its own drawing stays.
    let mut r = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    r.before_open(1.5, true);
    r.opened(Some((false, false)));
    r.after_attach(false, false);
    let p = r.in_use.as_ref().unwrap();
    assert_eq!((p.factor, p.stretch), (None, None));
}

/// Review round 2 of the follow-up: on a 150% display, an editor that refuses the factor with
/// Stretched by Windows and 150% picked is stretched; picking Automatic then keeps the 150% step
/// but nothing stretches any more, neither on the next open nor later: only the explicit mode
/// stretches.
#[test]
fn automatic_after_a_picked_stretch_at_150_percent_does_not_stretch_also_on_the_next_open() {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    let _ = s.set_setting(EditorScale { step: ScaleStep::Percent(150), mode: Some(ScaleMode::WindowsStretch) });
    s.before_open(1.5, false);
    assert_eq!(s.opened(None).stretch, Some(1.5), "stretched while the mode is picked");
    let auto = s.menu().iter().position(|e| matches!(e, ScaleEntry::Choice { label, .. } if label.starts_with("Automatic"))).unwrap();
    let picked = s.pick(auto).unwrap();
    assert_eq!(picked, EditorScale { step: ScaleStep::Percent(150), mode: None }, "Automatic keeps the step");
    let (applies, wanted) = s.set_setting(picked);
    assert_eq!((applies, wanted.stretch), (Applies::NextOpen, None));
    assert!(matches!(&s.menu()[1], ScaleEntry::Info(t) if t == "Next open: the plug-in's own drawing (100%; 150% needs Stretched by Windows)"));
    s.closed();
    s.before_open(1.5, false);
    let plan = s.opened(None);
    assert_eq!((plan.factor, plan.stretch, plan.mode), (None, None, ScaleMode::PluginZoom), "not stretched on the next open");
    assert!(plan.hint.as_deref().unwrap().contains("Stretched by Windows"));
    s.closed();
    s.before_open(1.5, false);
    assert_eq!(s.opened(None).stretch, None, "nor on the one after");
}

/// The "Next open" line, if any, of the state's menu.
fn next_open_line(s: &mut ScaleState) -> Option<String> {
    s.menu().iter().find_map(|e| match e {
        ScaleEntry::Info(t) if t.starts_with("Next open: ") => Some(t.clone()),
        _ => None,
    })
}

/// A refusing editor open under Auto on a 150% display (its own drawing).
fn open_refusing() -> ScaleState {
    let mut s = ScaleState { stretch_available: true, platform: Platform::Windows, ..ScaleState::default() };
    s.before_open(1.5, true);
    s.opened(Some((false, false)));
    s
}

/// Issue #153, the maintainer's decision: a pick the open editor can take only by opening again
/// asks for exactly one reopen. Before it is taken the menu still says what the next open applies
/// (the reopen has not run); after the reopen the picked mode is in use and the line is gone; the
/// same setting sent again asks for nothing more.
#[test]
fn a_pick_that_needs_a_new_window_asks_for_one_reopen() {
    let mut s = open_refusing();
    assert_eq!(s.reopen, Reopen::Idle);
    let stretch = set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch));
    assert_eq!(s.set_setting(stretch).0, Applies::NextOpen);
    assert_eq!(s.reopen, Reopen::Wanted);
    assert_eq!(next_open_line(&mut s).as_deref(), Some("Next open: stretched by Windows to 150%"), "not reopened yet");
    assert!(s.take_reopen(), "asked once");
    assert!(!s.take_reopen(), "and only once");
    // The host closes and opens the editor through its usual close and open.
    s.closed();
    assert_eq!(s.reopen, Reopen::Reopening, "the reopen's own close keeps it going");
    assert_eq!(s.before_open(1.5, true).factor, None);
    let plan = s.opened(None);
    assert_eq!((plan.factor, plan.stretch), (None, Some(1.5)), "the pick is in use");
    assert_eq!(s.reopen, Reopen::Reopened);
    assert_eq!(first_line(&mut s), "In use: stretched by Windows to 150%");
    assert_eq!(next_open_line(&mut s), None);
    assert_eq!(s.set_setting(stretch).0, Applies::Unchanged, "the same setting again");
    assert!(!s.take_reopen());
}

/// No reopen when the pick applies at once or changes nothing on screen, nor for a setting that
/// reaches a closed editor (its next open applies it).
#[test]
fn no_reopen_for_a_live_pick_an_unchanged_one_or_a_closed_editor() {
    let mut s = open_accepting(1.5);
    assert_eq!(s.set_setting(set(ScaleStep::Percent(200), None)).0, Applies::Now);
    s.applied(true, false);
    assert!(!s.take_reopen(), "applied at once");
    assert_eq!(s.set_setting(set(ScaleStep::Percent(200), Some(ScaleMode::HostFactor))).0, Applies::Unchanged);
    assert!(!s.take_reopen(), "nothing changes on screen");
    s.closed();
    assert_eq!(s.set_setting(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch))).0, Applies::NextOpen);
    assert!(!s.take_reopen(), "closed: the next open applies it");
}

/// The plug-in refused (its window could not be stretched after all): after the one reopen the
/// in-use line says what it draws, no "Next open" line promises another try, and no second
/// reopen is asked for, not even when the header is sent again.
#[test]
fn after_a_refused_reopen_the_in_use_line_stays_and_nothing_reopens_again() {
    let mut s = open_refusing();
    let stretch = set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch));
    let _ = s.set_setting(stretch);
    assert!(s.take_reopen());
    s.closed();
    s.before_open(1.5, true);
    s.opened(None);
    s.stretch_failed();
    assert_eq!(first_line(&mut s), "In use: the plug-in's own drawing (100%; the stretch failed)");
    assert_eq!(next_open_line(&mut s), None, "no promise of another try");
    assert!(!s.take_reopen(), "never a second reopen for one pick");
    let _ = s.set_setting(stretch);
    assert!(!s.take_reopen());
    // Picking what is on screen (its own zoom) changes nothing and asks for nothing.
    assert_eq!(s.set_setting(set(ScaleStep::Auto, Some(ScaleMode::PluginZoom))).0, Applies::Unchanged, "own drawing is what is on screen");
    assert!(!s.take_reopen());
}

/// The editor closed for another reason before the reopen ran: nothing is reopened, and its next
/// open (by the user) applies the setting. A pick back to what is on screen before the reopen
/// runs cancels it.
#[test]
fn a_reopen_not_taken_is_dropped_by_a_close_or_a_pick_back() {
    let mut s = open_refusing();
    let stretch = set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch));
    let _ = s.set_setting(stretch);
    s.closed();
    assert!(!s.take_reopen(), "closed meanwhile");
    s.before_open(1.5, true);
    assert_eq!(s.opened(None).stretch, Some(1.5), "the user's next open applies it");
    assert_eq!(s.reopen, Reopen::Idle);
    let mut s = open_refusing();
    let _ = s.set_setting(stretch);
    assert_eq!(s.set_setting(EditorScale::default()).0, Applies::Unchanged, "picked back");
    assert!(!s.take_reopen());
    assert_eq!(next_open_line(&mut s), None);
}

/// A DPI change (a monitor move or a new display scale) while the reopen is on its way: the
/// reopen still runs once, and the reopened editor is decided for the display it opens on.
#[test]
fn a_dpi_change_before_the_reopen_runs_leaves_one_reopen_for_the_new_display() {
    let mut s = open_accepting(1.5);
    let _ = s.set_setting(set(ScaleStep::Auto, Some(ScaleMode::WindowsStretch)));
    assert_eq!(s.dpi_changed(2.0), Some(2.0), "the open editor at the host factor follows the move");
    s.dpi_answer(true, false);
    assert_eq!(next_open_line(&mut s).as_deref(), Some("Next open: stretched by Windows to 200%"));
    assert!(s.take_reopen());
    assert!(!s.take_reopen());
    s.closed();
    s.before_open(2.0, true);
    assert_eq!(s.opened(None).stretch, Some(2.0));
    assert_eq!(next_open_line(&mut s), None);
}
