//! The Master has no mute (#944; ADR 0058 decision 12): its level stage is a fader alone, so the
//! interface offers no control that claims to silence it. Its M is a ghost in the mixer and in
//! the arrangement header (in place, never lit, no click); no Mute lane is offered for it; the
//! Mute command and a mapped MIDI control skip it. What an earlier build stored (the mute on, a
//! Mute lane, a mapping, an open lane view) stays where it is and is not shown. Each check runs
//! the same steps on an ordinary track, where the mute works.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::mixer::StripLayout;
use crate::tests::*;
use transit_model::{AutoParam, AutomationLane, TrackKind};

fn master(app: &mut StudioApp) -> TrackId {
    let t = new_track(app, json!({"kind": "master"}));
    assert_eq!(app.engine.session().track(t).unwrap().kind, TrackKind::Master);
    t
}

/// Stores on `t` what an earlier build could: the mute on, and a Mute lane holding it on.
fn store_mute(app: &mut StudioApp, t: TrackId) {
    let mut s = app.engine.session().clone();
    let tr = s.track_mut(t).unwrap();
    tr.mixer.mute = true;
    let mut lane = AutomationLane::new(AutoParam::Mute);
    lane.set_point(0, 1.0);
    tr.automation.push(lane);
    app.engine.replace_session(s);
}

/// The stored mute of `t` and the points of its Mute lane.
fn stored(app: &StudioApp, t: TrackId) -> (bool, usize) {
    let tr = app.engine.session().track(t).unwrap();
    (tr.mixer.mute, tr.lane(&AutoParam::Mute).map_or(0, |l| l.points.len()))
}

/// A rect relative to its strip's top left corner.
fn within(s: &StripLayout, r: [f32; 4]) -> [f32; 4] {
    [r[0] - s.rect[0], r[1] - s.rect[1], r[2] - s.rect[0], r[3] - s.rect[1]]
}

#[test]
fn the_main_bus_m_is_the_ghost_of_a_main_bus_without_a_fader_and_takes_no_click() {
    let (mut app, ctx, mut time, a) = mixer_app();
    full_mixer(&mut app, &ctx, &mut time);
    // Without a master track the main bus strip already shows a ghosted M.
    let bare = app.mixer.layout.master.clone().expect("the main bus");
    let ghost = bare.toggles[0].clone();
    assert_eq!((ghost.text.as_str(), ghost.on, ghost.available), ("M", false, false));
    let m = master(&mut app);
    frames(&mut app, &ctx, 4, &mut time);
    let main = app.mixer.layout.master.clone().expect("the main bus");
    assert_eq!(main.track, m.0, "the master's strip");
    let t = main.toggles[0].clone();
    assert_eq!((t.text.as_str(), t.on, t.available), ("M", false, false), "the same ghost");
    assert_eq!((t.fill, t.ink, t.border), (ghost.fill, ghost.ink, ghost.border), "painted the same");
    assert_eq!(within(&main, t.rect), within(&bare, ghost.rect), "in the same place on the strip");
    assert_eq!(main.mute, t.rect);
    // Its row is the one a channel's M has (the main bus is wider, and so are its toggles).
    let ch = strip(&app, a);
    assert_eq!((main.mute[1], main.mute[3]), (ch.mute[1], ch.mute[3]));
    assert_eq!(main.toggles.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["M", "Mono", "Dim", "Ref"], "the monitoring set stays");
    // A click on it does nothing: no stored value, no undo step.
    let undo = undo_len(&mut app);
    click(&mut app, mid(main.mute));
    frames(&mut app, &ctx, 4, &mut time);
    assert!(!app.engine.session().track(m).unwrap().mixer.mute, "the click set nothing");
    assert_eq!(undo_len(&mut app), undo, "and is no undo step");
    // A right-click offers no MIDI mapping for it.
    right_click(&mut app, mid(main.mute));
    frames(&mut app, &ctx, 4, &mut time);
    assert!(app.midi_learn.menu.is_empty(), "{:?}", app.midi_learn.menu);
    // Control: a channel's M offers the mapping and takes the click.
    right_click(&mut app, mid(ch.mute));
    frames(&mut app, &ctx, 4, &mut time);
    assert!(!app.midi_learn.menu.is_empty(), "a channel's M has the MIDI Learn menu");
    crate::tests::key(&mut app, "escape");
    frames(&mut app, &ctx, 4, &mut time);
    click(&mut app, mid(ch.mute));
    frames(&mut app, &ctx, 4, &mut time);
    assert!(app.engine.session().track(a).unwrap().mixer.mute, "a channel's M mutes");
    assert!(strip(&app, a).toggles[0].on);
}

#[test]
fn a_stored_master_mute_is_not_painted_on_the_main_bus() {
    let (mut app, ctx, mut time, a) = mixer_app();
    let m = master(&mut app);
    full_mixer(&mut app, &ctx, &mut time);
    let plain = app.mixer.layout.master.clone().expect("the main bus");
    let channel = strip(&app, a);
    store_mute(&mut app, m);
    store_mute(&mut app, a);
    frames(&mut app, &ctx, 4, &mut time);
    let main = app.mixer.layout.master.clone().expect("the main bus");
    assert_eq!(stored(&app, m), (true, 1), "the session holds the mute and the lane");
    assert_eq!((main.toggles[0].on, main.toggles[0].available), (false, false), "M is not lit");
    assert_eq!(main.name_color, plain.name_color, "the name is not dimmed");
    assert_eq!(main.fader_layout.as_ref().map(|f| f.muted), Some(false), "the fader is not painted as muted");
    assert_eq!(main.fader_layout.as_ref().map(|f| f.cap_fill), plain.fader_layout.as_ref().map(|f| f.cap_fill));
    // Control: the same stored state on a channel is painted: M lit, the name dimmed, the fader muted.
    let muted = strip(&app, a);
    assert!(muted.toggles[0].on);
    assert_ne!(muted.name_color, channel.name_color);
    assert_eq!(muted.fader_layout.as_ref().map(|f| f.muted), Some(true));
}
