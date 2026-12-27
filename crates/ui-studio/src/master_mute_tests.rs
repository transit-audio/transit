//! The Master has no mute (#944; ADR 0058 decision 12): its level stage is a fader alone, so the
//! interface offers no control that claims to silence it. Its M is a ghost in the mixer and in
//! the arrangement header (in place, never lit, no click); no Mute lane is offered for it; the
//! Mute command and a mapped MIDI control skip it. What an earlier build stored (the mute on, a
//! Mute lane, a mapping, an open lane view) stays where it is and is not shown. Each check runs
//! the same steps on an ordinary track, where the mute works.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::arrange::TrackRow;
use crate::automation::{Lane, LaneView, choices};
use crate::mixer::StripLayout;
use crate::tests::*;
use crate::widgets::toggle::Lit;
use transit_model::{AutoParam, AutomationLane, Control, ControlTarget, Mapping, MidiSource, SourceKind, Strip, TrackHeight, TrackKind};
use transit_playback::MapMsg;

const NOTICE: &str = "The Master has no mute.";

fn master(app: &mut StudioApp) -> TrackId {
    let t = new_track(app, json!({"kind": "master"}));
    assert_eq!(app.engine.session().track(t).unwrap().kind, TrackKind::Master);
    t
}

/// An app showing the arrangement alone, with the audio track Gtr and a Master.
fn arrangement() -> (StudioApp, egui::Context, f64, TrackId, TrackId) {
    let mut app = app();
    app.ui.show_mixer = false;
    app.ui.show_devices = false;
    let a = new_track(&mut app, json!({"kind": "audio", "format": "stereo", "name": "Gtr"}));
    let m = master(&mut app);
    let ctx = egui::Context::default();
    let mut time = 0.0;
    frames(&mut app, &ctx, 3, &mut time);
    (app, ctx, time, a, m)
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

fn row(app: &StudioApp, t: TrackId) -> TrackRow {
    app.arrange.layout.tracks.iter().find(|r| r.id == t.0).cloned().unwrap_or_else(|| panic!("row {t:?} is shown"))
}

fn status(app: &StudioApp) -> Option<String> {
    app.status.message().map(|m| m.text.clone())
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
    assert_ne!(status(&app).as_deref(), Some(NOTICE), "it ran no command: nothing answered it");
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

/// Where a row's M sits against its S, and its size: the layout the header keeps.
fn m_place(r: &TrackRow) -> [f32; 4] {
    [r.solo[0] - r.mute[0], r.mute[1] - r.solo[1], r.mute[2] - r.mute[0], r.mute[3] - r.mute[1]]
}

#[test]
fn the_masters_m_in_the_arrangement_is_a_ghost_in_its_place_at_both_header_heights() {
    for compact in [false, true] {
        let (mut app, ctx, mut time, a, m) = arrangement();
        store_mute(&mut app, m);
        if compact {
            let mut s = app.engine.session().clone();
            for t in [a, m] {
                s.track_mut(t).unwrap().height = TrackHeight::Mini;
            }
            app.engine.replace_session(s);
        }
        frames(&mut app, &ctx, 3, &mut time);
        let (ra, rm) = (row(&app, a), row(&app, m));
        assert_eq!(rm.height < 46.0, compact, "the header under test: {}", rm.height);
        assert!(rm.mute[2] > rm.mute[0] && rm.mute[3] > rm.mute[1], "compact {compact}: M keeps its place: {:?}", rm.mute);
        assert_eq!(m_place(&rm), m_place(&ra), "compact {compact}: left of S, the size of a track's M");
        assert_eq!((rm.mute_lit, rm.mute_available), (Lit::Off, false), "compact {compact}: a ghost, not lit by the stored mute");
        assert_eq!((ra.mute_lit, ra.mute_available), (Lit::Off, true), "compact {compact}");
        // A click on the ghost changes nothing in the Master and is no undo step.
        let before = app.engine.session().track(m).unwrap().clone();
        let undo = undo_len(&mut app);
        click(&mut app, mid(rm.mute));
        frames(&mut app, &ctx, 5, &mut time);
        assert_eq!(*app.engine.session().track(m).unwrap(), before, "compact {compact}");
        assert_eq!(undo_len(&mut app), undo, "compact {compact}");
        assert_eq!(row(&app, m).mute_lit, Lit::Off, "compact {compact}");
        assert_ne!(status(&app).as_deref(), Some(NOTICE), "compact {compact}: it ran no command, so nothing answered it");
        // Control: the track's M takes the click and lights.
        // The click lands a frame or two after it is sent; the row is repainted after that.
        click(&mut app, mid(ra.mute));
        frames(&mut app, &ctx, 5, &mut time);
        assert!(app.engine.session().track(a).unwrap().mixer.mute, "compact {compact}");
        assert_eq!(row(&app, a).mute_lit, Lit::On, "compact {compact}");
    }
}

/// The lane ids the picker offers for `t`.
fn offered(app: &mut StudioApp, t: TrackId) -> Vec<String> {
    let s = app.engine.session_arc();
    choices(app, &s, s.track(t).unwrap()).into_iter().map(|c| c.2).collect()
}

/// The lanes drawn under `t`.
fn drawn(app: &StudioApp, t: TrackId) -> Vec<String> {
    app.auto.layout.lanes.iter().filter(|l| l.track == t.0).map(|l| l.lane.clone()).collect()
}

#[test]
fn no_mute_lane_is_offered_for_the_master_and_a_stored_one_is_kept_and_not_shown() {
    let (mut app, ctx, mut time, a, m) = arrangement();
    let mute = Lane::Mute.id();
    assert!(offered(&mut app, a).contains(&mute), "a track is offered its Mute lane");
    let for_master = offered(&mut app, m);
    assert!(for_master.contains(&Lane::Volume.id()) && !for_master.contains(&mute), "{for_master:?}");
    // What an earlier build left: the lane in the session, and its view open under the track.
    for t in [a, m] {
        store_mute(&mut app, t);
        app.ui.auto_shown.push(t);
        app.ui.auto_lanes.push(LaneView { track: t, lane: Lane::Volume.id(), height: 60.0 });
        app.ui.auto_lanes.push(LaneView { track: t, lane: mute.clone(), height: 60.0 });
    }
    frames(&mut app, &ctx, 4, &mut time);
    assert_eq!(drawn(&app, a), [Lane::Volume.id(), mute.clone()], "a track's Mute lane is drawn");
    assert_eq!(drawn(&app, m), [Lane::Volume.id()], "the Master's is not");
    // "+" on the Master's lane opens another parameter, never Mute.
    app.add_lane(m, &Lane::Volume.id());
    frames(&mut app, &ctx, 4, &mut time);
    let lanes = drawn(&app, m);
    assert!(lanes.len() == 2 && !lanes.contains(&mute), "{lanes:?}");
    // Nothing was deleted: the session holds the mute and the lane, and the view state its entry.
    assert_eq!(stored(&app, m), (true, 1));
    assert!(app.ui.auto_lanes.iter().any(|v| v.track == m && v.lane == mute), "{:?}", app.ui.auto_lanes);
}

/// The Mute command with no tracks named acts on the selection, as a key bound to it would.
#[test]
fn mute_over_a_selection_of_the_master_and_two_tracks_mutes_the_two_and_says_why_the_master_is_skipped() {
    let (mut app, ctx, mut time, a, m) = arrangement();
    let b = new_track(&mut app, json!({"kind": "audio", "format": "stereo", "name": "Bass"}));
    let mut s = app.engine.session().clone();
    s.edit.selected_tracks = vec![a, b, m];
    app.engine.replace_session(s);
    frames(&mut app, &ctx, 3, &mut time);
    let muted = |app: &StudioApp| [a, b, m].map(|t| app.engine.session().track(t).unwrap().mixer.mute);
    app.run("mix.mute", json!({})).unwrap();
    frames(&mut app, &ctx, 3, &mut time);
    assert_eq!(muted(&app), [true, true, false], "the two tracks are muted, the Master is skipped");
    assert_eq!(status(&app).as_deref(), Some(NOTICE));
    assert_eq!(row(&app, m).mute_lit, Lit::Off);
    // The second press unmutes the two: the Master does not hold the press at "mute".
    app.run("mix.mute", json!({})).unwrap();
    frames(&mut app, &ctx, 3, &mut time);
    assert_eq!(muted(&app), [false, false, false]);
}

#[test]
fn a_stored_mapping_to_the_masters_mute_is_kept_does_nothing_and_says_so_once() {
    let (mut app, ctx, mut time, a, m) = arrangement();
    // The mappings are put in the session as an earlier build left them.
    let source = |number| MidiSource { port: "Pads".into(), channel: Some(0), kind: SourceKind::Note, number };
    let mut s = app.engine.session().clone();
    for (t, number) in [(m, 36), (a, 37)] {
        s.midi_mappings.set(Mapping::new(source(number), ControlTarget { strip: Strip::Track(t), control: Control::Mute })).unwrap();
    }
    app.engine.replace_session(s);
    frames(&mut app, &ctx, 2, &mut time);
    assert_eq!(app.midi_learn.resolved_len(), 2);
    let mappings = app.engine.session().midi_mappings.clone();
    let undo = undo_len(&mut app);
    // The first press says why nothing happens.
    app.midi_learn_apply((0, vec![MapMsg::Press { epoch: 0, index: 0, set: None }]), 1.0);
    assert_eq!(status(&app).as_deref(), Some(NOTICE));
    app.status.clear();
    // Later presses say nothing: a toggle press, presses that set it on and off, as a button and
    // a key send them, and presses frames later.
    for set in [None, Some(true), Some(false), None] {
        app.midi_learn_apply((0, vec![MapMsg::Press { epoch: 0, index: 0, set }]), 1.0);
        frames(&mut app, &ctx, 2, &mut time);
        assert!(!app.engine.session().track(m).unwrap().mixer.mute, "{set:?}");
        assert_eq!(status(&app), None, "{set:?}");
    }
    assert_eq!(undo_len(&mut app), undo, "no undo step");
    assert_eq!(app.engine.session().midi_mappings, mappings, "the mapping stays in the session");
    // Control: the mapping to the track's mute works.
    app.midi_learn_apply((0, vec![MapMsg::Press { epoch: 0, index: 1, set: None }]), 1.1);
    assert!(app.engine.session().track(a).unwrap().mixer.mute);
    // A mapping that was forgotten and comes back (another session opened, an undo) is told again.
    app.status.clear();
    let with = app.engine.session().clone();
    let mut without = with.clone();
    without.midi_mappings.remove(&ControlTarget { strip: Strip::Track(m), control: Control::Mute });
    for s in [without, with] {
        app.engine.replace_session(s);
        frames(&mut app, &ctx, 2, &mut time);
    }
    app.midi_learn_apply((0, vec![MapMsg::Press { epoch: 0, index: 0, set: None }]), 1.2);
    assert_eq!(status(&app).as_deref(), Some(NOTICE));
}

/// The key of the entry the Info panel shows with the pointer at `at`.
fn help_at(app: &mut StudioApp, ctx: &egui::Context, time: &mut f64, at: (f32, f32)) -> Option<String> {
    send_control(app, "ui.move", json!({"x": at.0, "y": at.1}));
    frames(app, ctx, 10, time);
    app.help.layout.id.clone()
}

/// The ghost never shows the entry that says M silences the track: on the Master the Info panel
/// says that there is no mute.
#[test]
fn the_ghosts_hover_help_says_that_the_master_has_no_mute() {
    let (mut app, ctx, mut time, a) = mixer_app();
    master(&mut app);
    full_mixer(&mut app, &ctx, &mut time);
    app.help.toggle();
    frames(&mut app, &ctx, 3, &mut time);
    let main = app.mixer.layout.master.clone().expect("the main bus");
    assert_eq!(help_at(&mut app, &ctx, &mut time, mid(main.mute)).as_deref(), Some("mixer_strip.master_mute"));
    assert!(app.help.layout.text.starts_with("The Master has no mute"), "{}", app.help.layout.text);
    let channel = strip(&app, a).mute;
    assert_eq!(help_at(&mut app, &ctx, &mut time, mid(channel)).as_deref(), Some("mixer_strip.mute"), "a channel's M keeps its entry");
    for compact in [false, true] {
        let (mut app, ctx, mut time, a, m) = arrangement();
        if compact {
            let mut s = app.engine.session().clone();
            s.track_mut(m).unwrap().height = TrackHeight::Mini;
            app.engine.replace_session(s);
        }
        app.help.toggle();
        frames(&mut app, &ctx, 3, &mut time);
        let ghost = row(&app, m).mute;
        assert_eq!(help_at(&mut app, &ctx, &mut time, mid(ghost)).as_deref(), Some("arrange_header.master_mute"), "compact {compact}");
        assert!(app.help.layout.text.starts_with("The Master has no mute"), "compact {compact}: {}", app.help.layout.text);
        let track = row(&app, a).mute;
        assert_eq!(help_at(&mut app, &ctx, &mut time, mid(track)).as_deref(), Some("arrange_header.mute"), "a track's M keeps its entry");
    }
}
