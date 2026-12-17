#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Input following's derivation (ADR 0043 amendment 2026-12-07 (2), item 8, 1f: Derivation,
//! Model, Commands, Render): the state over stored following, the request, mode availability,
//! connection, the Transport buttons switch and the guard configuration in force, with the route,
//! the Follow caption, the sync source line, EXT's look, its hover pane and the command reply read
//! from it and agreeing; the source generation; `midi.sync_follow` and `midi.sync_input` with
//! Transport; the suspended output; the real-time render's refusal. Runtime facts are injected.
use super::follow::*;
#[cfg(not(feature = "clock-follow-rig"))]
use super::tests::app;
use super::tests::{port, status, with, world};
use super::*;
use transit_playback::player::MidiGuardSource;

fn entry(name: &str, mode: &str) -> Value {
    json!({"port": {"backend": "fake", "name": name}, "mode": mode})
}

fn guard_following(app: &StudioApp) -> MidiGuardView {
    // In force and the port attached.
    MidiGuardView { source: app.midi_sync.follow.current.clone(), source_opening: Some((1, 0)), ..MidiGuardView::default() }
}

/// A world with `inputs` connected and `guard` as the configuration in force.
fn inputs(names: &[&str], guard: Option<MidiGuardView>) -> World {
    World { inputs: names.iter().map(|n| port(n)).collect(), guard, ..world(&[], status(vec![], vec![])) }
}

/// The state, route, caption of the source's row, source line, EXT look and pane title, and the
/// reply's follow block, for `stored` and the world `facts(app)` (built after the source was
/// handed over, so a guard can carry the current generation).
fn derive(stored: Value, facts: impl Fn(&StudioApp) -> World) -> (FollowView, Value, StudioApp) {
    let mut app = with(stored, inputs(&[], None));
    let first = facts(&app);
    app.push_sync_source(&first);
    let world = facts(&app);
    app.midi_sync.world = Some(world.clone());
    let view = app.follow_view(&world);
    let reply = app.sync_reply();
    (view, reply, app)
}

fn on(name: &str) -> Value {
    json!({"inputs": [entry(name, "transport")], "following": "transport"})
}

/// Item 3, rule 2's table and every surface reading it, one state at a time.
// A default-build fact (its unavailable state is Transport and Clock's); a rig build follows it.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn every_state_gives_its_route_caption_line_look_pane_and_reply() {
    struct Case {
        what: &'static str,
        stored: Value,
        facts: fn(&StudioApp) -> World,
        state: &'static str,
        route: Option<&'static str>,
        caption: Option<&'static str>,
        line: &'static str,
        look: Option<(bool, bool, bool)>,
        title: Option<&'static str>,
    }
    let connected: fn(&StudioApp) -> World = |_| inputs(&["Drum"], Some(MidiGuardView::default()));
    let following: fn(&StudioApp) -> World = |a| inputs(&["Drum"], Some(guard_following(a)));
    let cases = vec![
        Case {
            what: "none",
            stored: json!({}),
            facts: connected,
            state: "none",
            route: None,
            caption: None,
            line: "Sync source: none",
            look: None,
            title: None,
        },
        Case {
            what: "ambiguous across ports",
            stored: json!({"inputs": [entry("Drum", "transport"), entry("Keys", "transport")], "following": "transport"}),
            facts: connected,
            state: "ambiguous",
            route: None,
            caption: Some(CAPTION_SET_NOT_FOLLOWED),
            line: "Sync source: none",
            look: Some((false, true, false)),
            title: Some("No source"),
        },
        Case {
            what: "ambiguous by duplicate entries",
            stored: json!({"inputs": [entry("Drum", "transport"), entry("Drum", "transport")], "following": "transport"}),
            facts: connected,
            state: "ambiguous",
            route: None,
            caption: Some(CAPTION_SET_NOT_FOLLOWED),
            line: "Sync source: none",
            look: Some((false, true, false)),
            title: Some("No source"),
        },
        Case {
            what: "unavailable",
            stored: json!({"inputs": [entry("Drum", "transport_and_clock")], "following": "transport_and_clock"}),
            facts: connected,
            state: "unavailable",
            route: Some("buttons"),
            caption: Some(CAPTION_UNAVAILABLE),
            line: "Sync source: Drum · Transport and Clock (not available in this build)",
            look: Some((false, false, false)),
            title: Some("Not following"),
        },
        Case {
            what: "off, connected",
            stored: json!({"inputs": [entry("Drum", "transport")]}),
            facts: connected,
            state: "off",
            route: Some("buttons"),
            caption: Some(CAPTION_OFF),
            line: "Sync source: Drum · Transport · following off",
            look: Some((false, false, false)),
            title: Some("Not following"),
        },
        Case {
            what: "off, following naming another mode",
            stored: json!({"inputs": [entry("Drum", "transport")], "following": "transport_and_clock"}),
            facts: connected,
            state: "off",
            route: Some("buttons"),
            caption: Some(CAPTION_OFF),
            line: "Sync source: Drum · Transport · following off",
            look: Some((false, false, false)),
            title: Some("Not following"),
        },
        Case {
            what: "off, disconnected",
            stored: json!({"inputs": [entry("Drum", "transport")]}),
            facts: |_| inputs(&[], Some(MidiGuardView::default())),
            state: "off",
            route: Some("disconnected"),
            caption: Some(CAPTION_IN_DISCONNECTED),
            line: "Sync source: Drum (disconnected) · Transport · following off",
            look: Some((false, false, true)),
            title: Some("Not following"),
        },
        Case {
            what: "missing",
            stored: on("Drum"),
            facts: |_| inputs(&[], Some(MidiGuardView::default())),
            state: "missing",
            route: Some("disconnected"),
            caption: Some(CAPTION_IN_DISCONNECTED),
            line: "Sync source: Drum (disconnected) · Transport · following",
            look: Some((true, true, true)),
            title: Some("Source not connected"),
        },
        Case {
            what: "pending: nothing in force yet",
            stored: on("Drum"),
            facts: connected,
            state: "pending",
            route: Some("blocked"),
            caption: Some(CAPTION_PENDING),
            line: "Sync source: Drum · Transport · following",
            look: Some((true, false, false)),
            title: Some("Starting to follow"),
        },
        Case {
            what: "pending: an older generation in force",
            stored: on("Drum"),
            facts: |a| {
                let mut g = guard_following(a);
                if let Some(s) = &mut g.source {
                    s.generation -= 1;
                }
                inputs(&["Drum"], Some(g))
            },
            state: "pending",
            route: Some("blocked"),
            caption: Some(CAPTION_PENDING),
            line: "Sync source: Drum · Transport · following",
            look: Some((true, false, false)),
            title: Some("Starting to follow"),
        },
        Case {
            what: "pending: a draining output of its device in force",
            stored: on("Drum"),
            facts: |a| {
                let mut g = guard_following(a);
                g.in_force = vec![out_port(&port("Drum"))];
                inputs(&["Drum"], Some(g))
            },
            state: "pending",
            route: Some("blocked"),
            caption: Some(CAPTION_PENDING),
            line: "Sync source: Drum · Transport · following",
            look: Some((true, false, false)),
            title: Some("Starting to follow"),
        },
        Case {
            what: "following",
            stored: on("Drum"),
            facts: following,
            state: "following",
            route: Some("follow"),
            caption: Some(CAPTION_FOLLOWING),
            line: "Sync source: Drum · Transport · following",
            look: Some((true, false, false)),
            title: Some("Following transport"),
        },
    ];
    for c in cases {
        let (view, reply, app) = derive(c.stored.clone(), c.facts);
        let what = c.what;
        assert_eq!((view.state, view.route), (c.state, c.route), "{what}");
        let source = port("Drum");
        let mode = app.ui.midi_sync.inputs.iter().find(|i| i.port.same_port(&source)).map_or(SyncMode::Off, |i| i.mode);
        assert_eq!(view.input_caption(&source, mode, view.connected || c.state == "ambiguous"), c.caption, "{what}");
        assert_eq!(view.source_line(), c.line, "{what}");
        assert_eq!(view.ext_look().map(|l| (l.lit, l.warning, l.dashed)), c.look, "{what}");
        assert_eq!(c.look.map(|_| view.pane().title), c.title, "{what}");
        assert_eq!(view.pane().rows.last().map(|(l, _)| *l), Some("State"), "{what}: State is the last row");
        assert_eq!(reply["follow"]["state"], json!(c.state), "{what}");
        assert_eq!(reply["follow"]["route"], json!(c.route), "{what}");
        assert_eq!(reply["follow"]["effective"], json!(matches!(c.state, "missing" | "pending" | "following")), "{what}");
        assert_eq!(reply["follow"]["available"], json!(true));
        assert_eq!(app.ui.midi_sync.effective_source().is_some(), view.effective(), "{what}: the runtime reads the same derivation");
        assert_eq!(app.midi_sync.follow.current.is_some(), view.effective(), "{what}: the source handed to the Player");
    }
}

/// Following with the device's Transport buttons switch off: route `ignored`, EXT lit with the
/// triangle, the pane and caption of that row; with an output served, the pane's Outputs row and
/// its title.
#[test]
fn following_with_buttons_off_and_with_an_output_served() {
    let mut stored = on("Drum");
    stored["outputs"] = json!([{"port": {"backend": "fake", "name": "Pads"}, "transport": true}]);
    let (_, _, mut app) = derive(stored, |a| inputs(&["Drum"], Some(guard_following(a))));
    app.ui.midi_transport.entry("Drum".into()).or_default().transport_buttons = false;
    let mut w = inputs(&["Drum"], Some(guard_following(&app)));
    w.outputs = Some(vec![port("Pads")]);
    let view = app.follow_view(&w);
    assert_eq!((view.state, view.route), ("following", Some("ignored")));
    assert_eq!(view.input_caption(&port("Drum"), SyncMode::Transport, true), Some(CAPTION_FOLLOWING_IGNORED));
    assert_eq!(view.ext_look().map(|l| (l.lit, l.warning, l.dashed)), Some((true, true, false)));
    let pane = view.pane();
    assert_eq!((pane.warning, pane.title, pane.todo), (true, "Following, but buttons are off", Some("Turn on Transport buttons for this device.")));
    assert_eq!(
        pane.rows,
        vec![
            ("Source", "Drum".to_owned()),
            ("Mode", "Transport".to_owned()),
            ("Outputs", "Pads".to_owned()),
            (
                "State",
                "On, but this device's Transport buttons switch is off, so its Start, Stop, Continue and Song Position are ignored.".to_owned()
            ),
        ]
    );
    app.ui.midi_transport.entry("Drum".into()).or_default().transport_buttons = true;
    let pane = app.follow_view(&w).pane();
    assert_eq!((pane.warning, pane.title, pane.todo), (false, "Following and sending", None));
    assert_eq!(pane.rows[3], ("State", "On: Start, Stop, Continue and Song Position follow this device.".to_owned()));
}

/// The pane of `off` adds the route sentence; of `missing` and `ambiguous` their what-to-do line.
#[test]
fn the_pane_texts_of_off_missing_and_ambiguous() {
    let (view, _, _) = derive(json!({"inputs": [entry("Drum", "transport")]}), |_| inputs(&["Drum"], Some(MidiGuardView::default())));
    assert_eq!(
        view.pane().rows.last().unwrap().1,
        "Off: transit runs on its own clock and transport. This device's transport buttons still work: Start plays from the cursor."
    );
    let suspended = |_: &StudioApp| inputs(&["Drum"], Some(MidiGuardView { in_force: vec![out_port(&port("Drum"))], ..MidiGuardView::default() }));
    let (view, _, _) = derive(json!({"inputs": [entry("Drum", "transport")]}), suspended);
    assert_eq!(
        view.pane().rows.last().unwrap().1,
        "Off: transit runs on its own clock and transport. This device's transport buttons are suspended while transit sends transport to it."
    );
    let (view, _, _) = derive(on("Drum"), |_| inputs(&[], None));
    let pane = view.pane();
    assert_eq!(
        pane.rows,
        vec![
            ("Source", "Drum (disconnected)".to_owned()),
            ("Mode", "Transport".to_owned()),
            ("State", "Missing: the device is not connected. Your settings are kept.".to_owned()),
        ]
    );
    assert_eq!(pane.todo, Some("Plug it back in, or choose another source. Playback will not start by itself when it returns."));
    let (view, _, _) = derive(json!({"inputs": [entry("A", "transport"), entry("B", "transport")]}), |_| inputs(&["A", "B"], None));
    let pane = view.pane();
    assert_eq!(pane.rows, vec![("State", "More than one input is set to follow sync, so none is followed.".to_owned())]);
    assert_eq!(pane.todo, Some("Choose one."));
    assert_eq!(PANE_SETUP, "Set up in Audio Devices > MIDI");
}

/// Rule 6: a new source generation at the source's appearance, its disappearance, a change of
/// port, its port's reconnection and a new Player MIDI side; none for an unchanged frame or a
/// disconnection.
#[test]
fn the_source_generation_moves_at_each_change_of_the_effective_source_and_at_reconnection() {
    let mut app = with(json!({"inputs": [entry("Drum", "transport")]}), inputs(&["Drum"], None));
    let push = |app: &mut StudioApp, names: &[&str]| {
        let w = inputs(names, None);
        app.push_sync_source(&w);
        app.midi_sync.follow.current.as_ref().map(|s| s.generation)
    };
    assert_eq!(push(&mut app, &["Drum"]), None, "following off: no source");
    app.ui.midi_sync.following = Some(json!("transport"));
    let first = push(&mut app, &["Drum"]).unwrap();
    assert_eq!(push(&mut app, &["Drum"]), Some(first), "unchanged");
    assert_eq!(push(&mut app, &[]), Some(first), "a disconnection is not a new source");
    let back = push(&mut app, &["Drum"]).unwrap();
    assert!(back > first, "reconnection: a new generation");
    app.ui.midi_sync = serde_json::from_value(on("Keys")).unwrap();
    let moved = push(&mut app, &["Drum", "Keys"]).unwrap();
    assert!(moved > back, "another port");
    app.ui.midi_sync.following = None;
    assert_eq!(push(&mut app, &["Drum", "Keys"]), None);
    app.ui.midi_sync.following = Some(json!("transport"));
    assert!(push(&mut app, &["Drum", "Keys"]).unwrap() > moved, "gone and back: new");
    // Unknown inputs (the MIDI side busy) say nothing about the connection.
    let now = app.midi_sync.follow.current.clone();
    let busy = World { inputs_known: false, ..inputs(&[], None) };
    app.push_sync_source(&busy);
    let again = inputs(&["Drum", "Keys"], None);
    app.push_sync_source(&again);
    assert_eq!(app.midi_sync.follow.current.map(|s: MidiGuardSource| s.generation), now.map(|s| s.generation), "no reconnection invented");
}

/// `midi.sync_input` with Transport (rule 4) and `midi.sync_follow` (rule 3): following switched on
/// with a new choice, kept on a re-choice, removed with Off; follow toggles, takes a value, refuses
/// in item 4's order with the preferences and the file unchanged; each success hands the source
/// over at once (the reply's state).
// A default-build fact (Transport and Clock refused); a rig build offers it (app_follow_rig_tests).
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn the_input_choice_and_follow_commands_set_following_and_their_replies_show_it() {
    let mut app = with(json!({}), inputs(&["Drum", "Keys"], Some(MidiGuardView::default())));
    let p = |n: &str| json!({"backend": "fake", "name": n});
    assert_eq!(app.run("midi.sync_follow", json!({})).unwrap_err(), "No sync source is chosen. Choose one in Audio Devices > MIDI.");
    let reply = app.run("midi.sync_input", json!({"port": p("Drum"), "mode": "transport"})).unwrap();
    assert_eq!((reply["follow"]["state"].clone(), reply["follow"]["following"].clone()), (json!("pending"), json!(true)), "a new choice follows it");
    assert_eq!(app.ui.midi_sync.following, Some(json!("transport")));
    let reply = app.run("midi.sync_follow", json!({})).unwrap();
    assert_eq!((reply["follow"]["state"].clone(), reply["follow"]["following"].clone()), (json!("off"), json!(false)), "toggled off at once");
    let reply = app.run("midi.sync_input", json!({"port": p("Drum"), "mode": "transport"})).unwrap();
    assert_eq!(reply["follow"]["state"], json!("off"), "re-choosing the displayed mode keeps following off");
    let reply = app.run("midi.sync_follow", json!({"value": true})).unwrap();
    assert_eq!(reply["follow"]["state"], json!("pending"));
    let reply = app.run("midi.sync_follow", json!({"value": true})).unwrap();
    assert_eq!(reply["follow"]["following"], json!(true), "equal: unchanged");
    let reply = app.run("midi.sync_input", json!({"port": p("Keys"), "mode": "transport"})).unwrap();
    assert_eq!(reply["follow"]["source"]["name"], json!("Keys"), "another port: the others turn Off");
    assert_eq!(reply["follow"]["following"], json!(true), "chosen explicitly: followed");
    let reply = app.run("midi.sync_input", json!({"port": p("Keys"), "mode": "off"})).unwrap();
    assert_eq!((reply["follow"]["state"].clone(), app.ui.midi_sync.following.clone()), (json!("none"), None), "Off clears following");
    // Refusals of follow in order, before exclusive_ok, nothing changed.
    app.ui.midi_sync = serde_json::from_value(json!({"inputs": [entry("Drum", "transport"), entry("Keys", "transport")]})).unwrap();
    let before = app.ui.midi_sync.clone();
    app.engine.transport.playing = true;
    assert_eq!(app.run("midi.sync_follow", json!({})).unwrap_err(), "More than one input is set to follow sync. Choose one in Audio Devices > MIDI.");
    app.ui.midi_sync = serde_json::from_value(json!({"inputs": [entry("Drum", "transport_and_clock")]})).unwrap();
    assert_eq!(app.run("midi.sync_follow", json!({})).unwrap_err(), "Transport and Clock is not available in this build.");
    app.ui.midi_sync = serde_json::from_value(json!({"inputs": [entry("Drum", "transport")]})).unwrap();
    assert_eq!(app.run("midi.sync_follow", json!({})).unwrap_err(), "Stop the transport and finish pending work before changing sync settings.");
    assert_eq!(app.ui.midi_sync.following, None);
    let _ = before;
}

/// Twelve-6 ruling 6: an output of the effective source's device is never served; its row says so,
/// Resync is refused with its text, and the reply marks it suspended; an inert request (following
/// off) suspends nothing.
#[test]
fn an_output_of_the_source_device_is_suspended_while_the_source_is_effective() {
    let mut stored = on("Drum");
    stored["outputs"] =
        json!([{"port": {"backend": "fake", "name": "Drum"}, "transport": true}, {"port": {"backend": "fake", "name": "Pads"}, "transport": true}]);
    let mut w = inputs(&["Drum"], None);
    w.outputs = Some(vec![port("Drum"), port("Pads")]);
    let mut app = with(stored, w.clone());
    app.push_sync_source(&w);
    let served: Vec<String> = app.served_sync_outputs(&w).unwrap().into_iter().map(|o| o.port.name).collect();
    assert_eq!(served, ["Pads"]);
    let view = app.sync_view(&w);
    let drum = view.outputs.iter().find(|o| o.port.name == "Drum").unwrap();
    assert_eq!((drum.suspended, drum.served, drum.caption), (true, false, Some(Caption::Text(CAPTION_SUSPENDED))));
    assert_eq!(drum.resync_block.as_deref(), Some("Sending to Drum is suspended: this device is the sync source."));
    assert_eq!(app.sync_reply()["outputs"][0]["suspended"], json!(true));
    app.ui.midi_sync.following = None;
    let served: Vec<String> = app.served_sync_outputs(&w).unwrap().into_iter().map(|o| o.port.name).collect();
    assert_eq!(served, ["Drum", "Pads"], "following off: nothing suspended");
}

/// Item 6: a real-time render is refused while there is an effective source (missing, pending or
/// following), and admitted with an inert stored value (ambiguous, unavailable, off).
// A default-build fact (a stored Transport and Clock is inert); in a rig build it is an effective
// source, so the render is refused, as for any effective source.
#[cfg(not(feature = "clock-follow-rig"))]
#[test]
fn a_realtime_render_is_refused_only_while_there_is_an_effective_source() {
    for (stored, refused) in [
        (on("Drum"), true),
        (json!({"inputs": [entry("Drum", "transport")]}), false),
        (json!({"inputs": [entry("Drum", "transport_and_clock")], "following": "transport_and_clock"}), false),
        (json!({"inputs": [entry("Drum", "transport"), entry("Keys", "transport")], "following": "transport"}), false),
    ] {
        let mut app = app();
        app.ui.midi_sync = serde_json::from_value(stored.clone()).unwrap();
        let result = app.admit(crate::host::Cause::RenderStart(json!({})));
        let text = result.err().unwrap_or_default();
        assert_eq!(text == RENDER_REFUSED, refused, "{stored}: {text}");
    }
    assert_eq!(RENDER_REFUSED, "Switch off EXT to render in real time: transit must run on its own transport.");
}
