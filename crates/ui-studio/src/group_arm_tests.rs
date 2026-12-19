//! A group's R and I (#779) through real pointer clicks on the arrangement's group header (full
//! and compact) and the group's mixer strip, at 1.0 and 1.5 pixels per point: none, some and all
//! on; nested groups; a group with MIDI and audio members; a group with nothing to arm; the state
//! after a member is pressed on its own; a record edit group reaching outside the folder; the
//! command on a selected group; a press during a recording; the header's controls apart at the
//! narrowest header. Also the header's S (#818), which is the folder's own solo, unlike R and I.
#![allow(clippy::unwrap_used)]

use crate::StudioApp;
use crate::arrange::{R4, TrackRow};
use crate::widgets::toggle::Lit;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use serde_json::json;
use transit_model::{Group, GroupId, TrackHeight, TrackId, TrackKind};

struct Rig {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
}

impl Rig {
    fn new(zoom: f32) -> Rig {
        let mut app = crate::tests::app();
        app.ui.show_mixer = false;
        app.ui.show_devices = false;
        app.ui.ui_zoom = zoom;
        Rig { app, ctx: egui::Context::default(), time: 0.0 }
    }

    fn track(&mut self, kind: &str, name: &str) -> TrackId {
        let v = self.app.run("track.new", json!({"kind": kind, "name": name})).unwrap();
        TrackId(v["tracks"][0].as_u64().unwrap())
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        self.app.raw_input_hook(&mut raw);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    fn row(&self, id: TrackId) -> &TrackRow {
        self.app.arrange.layout.tracks.iter().find(|r| r.id == id.0).unwrap_or_else(|| panic!("row {id:?} is shown"))
    }

    /// A real click in the middle of `rect`: move, press, release a frame apart, then a frame to show it.
    fn click(&mut self, rect: R4) {
        assert!(rect[2] > rect[0] && rect[3] > rect[1], "a control to click: {rect:?}");
        let p = pos2((rect[0] + rect[2]) * 0.5, (rect[1] + rect[3]) * 0.5);
        self.frame(vec![
            Event::PointerMoved(p),
            Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        ]);
        self.frame(vec![Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
        self.frames(2);
    }

    fn armed(&self, t: TrackId) -> bool {
        self.app.engine.session().track(t).unwrap().mixer.record_arm
    }

    fn monitored(&self, t: TrackId) -> bool {
        self.app.engine.session().track(t).unwrap().mixer.input_monitor
    }
}

/// The group "Group 1" (`band`): Kick and Snare (audio), Keys (MIDI), and the nested group
/// "Guitars" holding Gtr (audio). Click (audio) stays outside.
struct Band {
    r: Rig,
    band: TrackId,
    guitars: TrackId,
    kick: TrackId,
    snare: TrackId,
    keys: TrackId,
    gtr: TrackId,
    click: TrackId,
}

fn band(zoom: f32) -> Band {
    let mut r = Rig::new(zoom);
    let kick = r.track("audio", "Kick");
    let snare = r.track("audio", "Snare");
    let keys = r.track("midi", "Keys");
    let guitars = r.track("audio", "Guitars");
    let gtr = r.track("audio", "Gtr");
    let click = r.track("audio", "Click");
    let band = r.app.group_tracks(&[kick, snare, keys, guitars]).unwrap();
    // Groups made in the interface are one level deep; a nested group comes from the model.
    let mut s = r.app.engine.session().clone();
    s.track_mut(guitars).unwrap().kind = TrackKind::Folder;
    s.track_mut(gtr).unwrap().folder = Some(guitars);
    let at = s.track_index(guitars).unwrap() + 1;
    let moved = s.tracks.remove(s.track_index(gtr).unwrap());
    s.tracks.insert(at, moved);
    r.app.engine.replace_session(s);
    r.frames(3);
    assert_eq!((r.row(guitars).depth, r.row(gtr).depth), (1, 2));
    Band { r, band, guitars, kick, snare, keys, gtr, click }
}

#[test]
fn the_group_headers_r_arms_none_or_some_members_all_and_all_of_them_none() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        let members = [b.kick, b.snare, b.keys, b.gtr];
        assert_eq!((b.r.row(b.band).arm_lit, b.r.row(b.guitars).arm_lit), (Lit::Off, Lit::Off), "{zoom}x");
        // None armed: a click arms every member that records, the nested group's too.
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| b.r.armed(*t)), "{zoom}x: every member armed");
        assert!(!b.r.armed(b.band) && !b.r.armed(b.guitars), "{zoom}x: the groups get no arm state");
        assert!(!b.r.armed(b.click), "{zoom}x: a track outside the group");
        assert_eq!((b.r.row(b.band).arm_lit, b.r.row(b.guitars).arm_lit), (Lit::On, Lit::On), "{zoom}x");
        // All armed: a click disarms them all.
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| !b.r.armed(*t)), "{zoom}x: every member disarmed");
        assert_eq!(b.r.row(b.band).arm_lit, Lit::Off, "{zoom}x");
        // A member armed on its own: the group shows partial, its nested group still off.
        b.r.click(b.r.row(b.snare).arm);
        assert!(b.r.armed(b.snare));
        assert_eq!((b.r.row(b.band).arm_lit, b.r.row(b.guitars).arm_lit), (Lit::Partial, Lit::Off), "{zoom}x");
        // Partial: a click arms the rest.
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| b.r.armed(*t)), "{zoom}x: the rest armed");
        assert_eq!(b.r.row(b.band).arm_lit, Lit::On);
        // The nested group's own R acts on its member only.
        b.r.click(b.r.row(b.guitars).arm);
        assert!(!b.r.armed(b.gtr) && b.r.armed(b.kick), "{zoom}x: Guitars disarmed Gtr alone");
        assert_eq!((b.r.row(b.band).arm_lit, b.r.row(b.guitars).arm_lit), (Lit::Partial, Lit::Off), "{zoom}x");
        assert!(
            b.r.app.engine.journal.iter().any(|(id, p)| id == "mix.record_arm" && p["tracks"] == json!([b.band.0])),
            "the group's press ran the arm command on the group"
        );
    }
}

#[test]
fn the_group_headers_i_monitors_its_audio_members_and_says_which_it_skipped() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        b.r.click(b.r.row(b.band).monitor);
        assert!([b.kick, b.snare, b.gtr].iter().all(|t| b.r.monitored(*t)), "{zoom}x: the audio members monitor");
        assert!(!b.r.monitored(b.keys) && !b.r.monitored(b.band) && !b.r.monitored(b.guitars), "{zoom}x");
        assert_eq!(b.r.app.status.last_text(), "Skipped 1 track in Group 1 without input monitoring: Keys.", "{zoom}x");
        assert_eq!(b.r.row(b.band).monitor_lit, Lit::On);
        // A member turned off on its own: partial; a click turns it back on, the next all off.
        b.r.click(b.r.row(b.gtr).monitor);
        assert_eq!((b.r.row(b.band).monitor_lit, b.r.row(b.guitars).monitor_lit), (Lit::Partial, Lit::Off), "{zoom}x");
        b.r.click(b.r.row(b.band).monitor);
        assert!(b.r.monitored(b.gtr), "{zoom}x: the rest turned on");
        b.r.click(b.r.row(b.band).monitor);
        assert!([b.kick, b.snare, b.gtr].iter().all(|t| !b.r.monitored(*t)), "{zoom}x: all off");
        assert_eq!(b.r.row(b.band).monitor_lit, Lit::Off);
    }
}

#[test]
fn a_group_with_nothing_to_arm_shows_unavailable_buttons_and_the_command_says_why() {
    for zoom in [1.0, 1.5] {
        let mut r = Rig::new(zoom);
        let delay = r.track("aux", "Delay");
        let fx = r.app.group_tracks(&[delay]).unwrap();
        r.frames(3);
        let before = r.app.engine.journal.len();
        r.click(r.row(fx).arm);
        r.click(r.row(fx).monitor);
        assert!(!r.app.engine.journal[before..].iter().any(|(id, _)| id.starts_with("mix.")), "{zoom}x: an unavailable button runs nothing");
        assert_eq!((r.row(fx).arm_lit, r.row(fx).monitor_lit), (Lit::Off, Lit::Off));
        // The command on the selected group (the group header clicked) says why nothing changed.
        let name = r.row(fx).name_rect;
        r.click([name[0], name[1], name[0] + 30.0, name[3]]);
        assert_eq!(r.app.engine.session().edit.selected_tracks, vec![fx], "{zoom}x: the group is selected");
        r.app.run("mix.record_arm", json!({})).unwrap();
        assert_eq!(r.app.status.last_text(), "No track in Group 1 can record.");
        r.app.run("mix.input_monitor", json!({})).unwrap();
        assert_eq!(r.app.status.last_text(), "No track in Group 1 has input monitoring.");
        assert!(!r.armed(delay) && !r.monitored(delay));
    }
}

#[test]
fn the_arm_command_on_a_selected_group_arms_its_members() {
    let mut b = band(1.0);
    let name = b.r.row(b.band).name_rect;
    b.r.click([name[0], name[1], name[0] + 30.0, name[3]]);
    assert_eq!(b.r.app.engine.session().edit.selected_tracks, vec![b.band]);
    b.r.app.run("mix.record_arm", json!({})).unwrap();
    assert!([b.kick, b.snare, b.keys, b.gtr].iter().all(|t| b.r.armed(*t)));
    b.r.frames(2);
    assert_eq!(b.r.row(b.band).arm_lit, Lit::On);
}

#[test]
fn the_groups_mixer_strip_shows_and_drives_the_same_state() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        b.r.app.ui.show_mixer = true;
        b.r.frames(3);
        let strip = |r: &Rig, t: TrackId| r.app.mixer.layout.strips.iter().find(|s| s.track == t.0).cloned().unwrap();
        let toggle = |r: &Rig, t: TrackId, label: &str| strip(r, t).toggles.iter().find(|x| x.text == label).cloned().unwrap();
        assert!(toggle(&b.r, b.band, "R").available && toggle(&b.r, b.band, "I").available, "{zoom}x");
        b.r.click(strip(&b.r, b.band).arm);
        assert!([b.kick, b.snare, b.keys, b.gtr].iter().all(|t| b.r.armed(*t)), "{zoom}x: the strip's R armed every member");
        let r = toggle(&b.r, b.band, "R");
        assert!(r.on && r.partial.is_none(), "{zoom}x: on");
        b.r.click(strip(&b.r, b.kick).arm);
        let r = toggle(&b.r, b.band, "R");
        assert!(!r.on && r.partial.is_some(), "{zoom}x: partial after a member's own R: {r:?}");
        let bar = r.partial.unwrap();
        assert!(bar[0] > r.rect[0] && bar[2] < r.rect[2] && bar[3] < r.rect[3] && bar[1] > r.rect[1], "{zoom}x: the bar inside the button");
        b.r.click(strip(&b.r, b.band).monitor);
        assert!([b.kick, b.snare, b.gtr].iter().all(|t| b.r.monitored(*t)) && !b.r.monitored(b.keys), "{zoom}x: the strip's I");
        assert!(toggle(&b.r, b.band, "I").on);
    }
}

#[test]
fn group_header_controls_stay_apart_at_the_narrowest_header() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        // A third level: Gtr becomes a group holding Amp.
        let amp = b.r.track("audio", "Amp");
        let mut s = b.r.app.engine.session().clone();
        s.track_mut(b.gtr).unwrap().kind = TrackKind::Folder;
        s.track_mut(amp).unwrap().folder = Some(b.gtr);
        let at = s.track_index(b.gtr).unwrap() + 1;
        let moved = s.tracks.remove(s.track_index(amp).unwrap());
        s.tracks.insert(at, moved);
        b.r.app.engine.replace_session(s);
        b.r.app.ui.header_width = 236.0;
        b.r.frames(3);
        let apart = |a: R4, c: R4| a[2] <= c[0] || c[2] <= a[0] || a[3] <= c[1] || c[3] <= a[1];
        for g in [b.band, b.guitars, b.gtr] {
            let row = b.r.row(g).clone();
            let controls =
                [("I", row.monitor), ("R", row.arm), ("S", row.solo), ("M", row.mute), ("A", row.automation), ("disclosure", row.disclosure)];
            for (i, (an, a)) in controls.iter().enumerate() {
                assert!(a[2] > a[0], "{zoom}x depth {}: {an} is drawn", row.depth);
                for (cn, c) in &controls[i + 1..] {
                    // At 160 points the chevron reached under A from depth 2 (#779); the narrowest
                    // header is 236 now (#516), and A sits clear of it down to depth 7.
                    assert!(apart(*a, *c), "{zoom}x depth {}: {an} {a:?} overlaps {cn} {c:?}", row.depth);
                }
                assert!(a[2] <= row.header[2] + 0.01, "{zoom}x depth {}: {an} inside the header", row.depth);
            }
        }
    }
}

#[test]
fn the_compact_group_headers_r_and_i_drive_the_members() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        let mut s = b.r.app.engine.session().clone();
        for t in [b.band, b.kick, b.snare, b.keys, b.guitars, b.gtr, b.click] {
            s.track_mut(t).unwrap().height = TrackHeight::Mini;
        }
        b.r.app.engine.replace_session(s);
        b.r.frames(3);
        assert_eq!(b.r.row(b.band).height, 24.0, "{zoom}x: the compact header");
        let members = [b.kick, b.snare, b.keys, b.gtr];
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| b.r.armed(*t)) && !b.r.armed(b.click), "{zoom}x: the compact R armed every member");
        assert_eq!(b.r.row(b.band).arm_lit, Lit::On, "{zoom}x");
        b.r.click(b.r.row(b.snare).arm);
        assert_eq!(b.r.row(b.band).arm_lit, Lit::Partial, "{zoom}x: partial after a member's own R");
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| b.r.armed(*t)), "{zoom}x: partial: the rest armed");
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| !b.r.armed(*t)), "{zoom}x: all off");
        b.r.click(b.r.row(b.band).monitor);
        assert!([b.kick, b.snare, b.gtr].iter().all(|t| b.r.monitored(*t)) && !b.r.monitored(b.keys), "{zoom}x: the compact I");
        assert_eq!(b.r.app.status.last_text(), "Skipped 1 track in Group 1 without input monitoring: Keys.", "{zoom}x");
        assert_eq!(b.r.row(b.band).monitor_lit, Lit::On, "{zoom}x");
    }
}

/// A record edit group linking Kick (in the folder) to Click (outside it): Click follows the
/// group's press, but the group's button shows and decides from the folder's members only.
#[test]
fn a_record_edit_group_reaches_outside_the_folder_but_not_into_the_groups_state() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        let mut s = b.r.app.engine.session().clone();
        let id = GroupId(s.alloc());
        s.groups.push(Group {
            id,
            name: "Drums".into(),
            letter: 'a',
            members: vec![b.kick, b.click],
            edit: true,
            mix: true,
            active: true,
            color: [0, 0, 0],
            attributes: vec!["record".into()],
        });
        b.r.app.engine.replace_session(s);
        b.r.frames(2);
        let members = [b.kick, b.snare, b.keys, b.gtr];
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| b.r.armed(*t)) && b.r.armed(b.click), "{zoom}x: Click follows Kick");
        // Every folder member armed, Click disarmed: the group shows all on, and a press disarms both.
        b.r.app.engine.session_mut().track_mut(b.click).unwrap().mixer.record_arm = false;
        b.r.frames(2);
        assert_eq!(b.r.row(b.band).arm_lit, Lit::On, "{zoom}x: Click is not part of the group's state");
        b.r.click(b.r.row(b.band).arm);
        assert!(members.iter().all(|t| !b.r.armed(*t)) && !b.r.armed(b.click), "{zoom}x: the press disarmed both");
    }
}

/// A device-free host, a few blocks in.
fn host() -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), crate::Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    let at = app.host_now;
    app.step_host(0.0, 0.0, at);
}

/// While recording, a group's press is applied as a track's own R press is (neither refuses):
/// a group of two MIDI tracks, one armed and recording, and a lone MIDI track. Arm changes are accepted during recording and count-in. They update session flags and live-input behavior, but the prepared pass keeps its original capture targets; newly armed tracks are recorded only when a subsequent pass is prepared. This
/// test checks acceptance and the flags only.
#[test]
fn a_group_press_during_a_recording_follows_the_tracks_own_button() {
    use crate::host::lifecycle::TransportPhase;
    let dir = transit_test_support::TestDir::new("group-arm-recording");
    let mut app = host();
    app.autosave_dir = Some(dir.join("Autosave"));
    let new = |app: &mut StudioApp| TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let (m1, m2, lone) = (new(&mut app), new(&mut app), new(&mut app));
    let g = app.group_tracks(&[m1, m2]).unwrap();
    app.run("mix.record_arm", json!({"tracks": [m1.0], "value": true})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    for _ in 0..400 {
        if matches!(app.lifecycle.phase, TransportPhase::Recording { .. }) {
            break;
        }
        step(&mut app);
    }
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "recording: {:?}", app.lifecycle.phase);
    let own = app.run("mix.record_arm", json!({"tracks": [lone.0], "value": true}));
    let group = app.run("mix.record_arm", json!({"tracks": [g.0]}));
    assert!(own.is_ok() && group.is_ok(), "neither press is refused: {own:?} {group:?}");
    let s = app.engine.session();
    assert!(s.track(lone).unwrap().mixer.record_arm, "a track's own press applies while recording");
    assert!(s.track(m1).unwrap().mixer.record_arm && s.track(m2).unwrap().mixer.record_arm, "the group's press armed the rest");
    for _ in 0..5 {
        step(&mut app);
    }
    assert!(matches!(app.lifecycle.phase, TransportPhase::Recording { .. }), "still recording: {:?}", app.lifecycle.phase);
}

/// A frozen member that is off cannot be armed (#25): it does not count toward the group's state
/// (the others all armed show the group on), and a frozen member armed before its freeze counts as
/// armed, so the group's press disarms it. A frozen track's own R says why on hover.
#[test]
fn a_frozen_member_counts_only_when_armed_and_its_own_r_says_why() {
    use transit_model::{ChannelFormat, Frozen, Session, SourceId};
    let mut s = Session::default();
    let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Band"));
    let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
    let snare = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Snare"));
    for t in [kick, snare] {
        s.track_mut(t).unwrap().folder = Some(g);
    }
    s.track_mut(kick).unwrap().freeze = Some(Frozen { source: SourceId(999), start: 0, length: 10, hash: 0, revision: 0, latency: 0 });
    s.track_mut(snare).unwrap().mixer.record_arm = true;
    let of = |s: &Session| crate::group_arm::of(s, s.track(g).unwrap()).unwrap();
    assert_eq!((of(&s).arm, of(&s).can_arm), (Lit::On, true), "the one member a press can arm is armed");
    let tip = |s: &Session, t| crate::group_arm::frozen_arm_tip(s.track(t).unwrap());
    assert_eq!(tip(&s, kick), Some("Frozen: unfreeze this track to arm it for recording"));
    assert_eq!(tip(&s, snare), None);
    s.track_mut(kick).unwrap().mixer.record_arm = true;
    assert_eq!(of(&s).arm, Lit::On, "armed before its freeze: it counts");
    assert_eq!(tip(&s, kick), Some("Frozen: this track cannot record until it is unfrozen. Click to disarm"));
    s.track_mut(snare).unwrap().mixer.record_arm = false;
    assert_eq!(of(&s).arm, Lit::Partial);
}

#[test]
fn the_group_buttons_name_eligible_members_and_the_arm_commands_claim_no_shortcut() {
    use crate::group_arm::GroupButtons;
    for (arm, monitor) in [(Lit::Off, Lit::Off), (Lit::On, Lit::On), (Lit::Partial, Lit::Partial)] {
        let g = GroupButtons { arm, monitor, can_arm: true, can_monitor: true };
        for is_arm in [true, false] {
            let tip = g.tip(is_arm);
            assert!(!tip.contains("every track"), "the tip says every track: {tip}");
            if !matches!(tip, t if t.starts_with("Some tracks")) {
                assert!(tip.contains("every eligible member"), "{tip}");
            }
        }
    }
    // Nothing binds Shift+R or Shift+I to these commands, so the registry claims no key for them.
    for id in ["mix.record_arm", "mix.input_monitor"] {
        assert_eq!(transit_engine::find_command(id).unwrap().shortcut, None, "{id}");
    }
}

/// #818: the group header's S is the folder's own solo, not a shortcut for the members' S like R
/// and I: a click sets the folder's solo alone (the solo rule makes every member heard), so each
/// member's S keeps showing its own state; a second click clears it, and a member soloed on its
/// own before stays soloed.
#[test]
fn the_group_headers_s_solos_the_folder_alone_and_leaves_the_members_own_solos() {
    for zoom in [1.0, 1.5] {
        let mut b = band(zoom);
        let soloed = |r: &Rig| -> Vec<TrackId> { r.app.engine.session().tracks.iter().filter(|t| t.mixer.solo).map(|t| t.id).collect() };
        b.r.click(b.r.row(b.snare).solo);
        assert_eq!(soloed(&b.r), [b.snare], "{zoom}x: Snare soloed on its own");
        b.r.click(b.r.row(b.band).solo);
        let mut want = vec![b.band, b.snare];
        want.sort_by_key(|t| b.r.app.engine.session().track_index(*t));
        assert_eq!(soloed(&b.r), want, "{zoom}x: the group's S sets the folder's solo and no member's");
        b.r.click(b.r.row(b.band).solo);
        assert_eq!(soloed(&b.r), [b.snare], "{zoom}x: released, Snare's own solo stands");
    }
}
