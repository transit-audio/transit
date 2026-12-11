//! The piano roll's pitch bend lane and "this clip also holds" commands at the engine (#676): the
//! controller commands with `kind`, at full 14-bit resolution, and `midi.ctrl_clear`.
use serde_json::json;
use transit_engine::Engine;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{ClipContent, ClipId};

fn setup() -> (Engine, ClipId) {
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"kind":"instrument"})).unwrap()["tracks"][0].clone();
    let id = e.execute("midi.new_clip", &json!({"tracks":[track], "start":0, "end":96000})).unwrap()["clip"].as_u64().unwrap();
    (e, ClipId(id))
}

fn points(e: &Engine, clip: ClipId) -> Vec<CtrlEvent> {
    let ClipContent::Midi { sequence } = &e.session().find_clip(clip).unwrap().1.content else { panic!() };
    sequence.ctrls.clone()
}

fn bend(tick: i64, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::PitchBend, value }
}

/// Fails on the base: `midi.cc_add` ignores `kind` and refuses a missing `controller`.
/// Negative control: `CtrlKind::PitchBend => -8192..=8191` becomes `0..=127` in `CtrlKind::values`.
#[test]
fn pitch_bend_points_add_move_delete_and_undo_keep_every_14_bit_value() {
    let (mut e, clip) = setup();
    for (tick, value) in [(0, -8192), (240, 8191), (480, 1), (720, -1), (960, 4097)] {
        e.execute("midi.cc_add", &json!({"clip":clip.0,"kind":"pitch_bend","tick":tick,"value":value})).unwrap();
    }
    let added = points(&e, clip);
    assert_eq!(added, [(0, -8192), (240, 8191), (480, 1), (720, -1), (960, 4097)].map(|(t, v)| bend(t, v)));
    let before = e.undo_pushes();
    e.execute("midi.cc_edit", &json!({"clip":clip.0,"kind":"pitch_bend","index":2,"tick":1200,"value":-4095})).unwrap();
    assert_eq!(points(&e, clip).last(), Some(&bend(1200, -4095)));
    assert_eq!(e.undo_pushes(), before + 1);
    e.execute("midi.cc_edit", &json!({"clip":clip.0,"kind":"pitch_bend","index":0,"tick":0})).unwrap();
    assert_eq!(points(&e, clip)[0], bend(0, -8192), "a move in time alone keeps the value exactly");
    e.execute("midi.cc_delete", &json!({"clip":clip.0,"kind":"pitch_bend","index":1})).unwrap();
    assert!(!points(&e, clip).contains(&bend(240, 8191)));
    assert!(e.undo());
    assert!(e.undo());
    assert!(e.undo());
    assert_eq!(points(&e, clip), added);
    assert!(e.redo());
    assert_eq!(points(&e, clip).last(), Some(&bend(1200, -4095)));
}

/// Fails on the base: the bend add is refused as a missing `controller` (so the first `unwrap`
/// panics). Negative control: drop the `old.kind.name() != name` refusal in `cc::edit`.
#[test]
fn controller_commands_address_only_the_kind_they_name_and_refuse_out_of_range_bends() {
    let (mut e, clip) = setup();
    e.execute("midi.cc_add", &json!({"clip":clip.0,"tick":0,"controller":1,"value":64})).unwrap();
    e.execute("midi.cc_add", &json!({"clip":clip.0,"kind":"pitch_bend","tick":480,"value":-1234})).unwrap();
    let original = points(&e, clip);
    let undo = e.undo_pushes();
    for (command, params) in [
        ("midi.cc_add", json!({"kind":"pitch_bend","tick":0,"value":8192})),
        ("midi.cc_add", json!({"kind":"pitch_bend","tick":0,"value":-8193})),
        ("midi.cc_add", json!({"kind":"bend","tick":0,"value":0})),
        ("midi.cc_add", json!({"kind":"poly_pressure","tick":0,"value":0})),
        ("midi.cc_edit", json!({"kind":"pitch_bend","index":0,"value":0})),
        ("midi.cc_edit", json!({"kind":"pitch_bend","index":1,"value":8192})),
        ("midi.cc_edit", json!({"index":1,"value":0})),
        ("midi.cc_delete", json!({"kind":"pitch_bend","index":0})),
        ("midi.cc_delete", json!({"index":1})),
        ("midi.ctrl_clear", json!({})),
        ("midi.ctrl_clear", json!({"kind":"program"})),
        ("midi.ctrl_clear", json!({"kind":"pitch_bend","channel":16})),
    ] {
        let mut p = params;
        p["clip"] = json!(clip.0);
        assert!(e.execute(command, &p).is_err(), "{command} {p} must be refused");
        assert_eq!(points(&e, clip), original);
        assert_eq!(e.undo_pushes(), undo);
    }
}

/// Fails on the base: `midi.ctrl_clear` does not exist. Negative control: drop
/// `&& !transit_mix::left_hidden(clip, c.tick)` from `cc::clear`'s filter.
#[test]
fn ctrl_clear_deletes_one_kind_per_step_and_leaves_hidden_and_other_events() {
    let (mut e, clip) = setup();
    let events = [
        CtrlEvent { tick: -10, channel: 0, kind: CtrlKind::ChannelPressure, value: 9 },
        CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(1), value: 5 },
        CtrlEvent { tick: 10, channel: 0, kind: CtrlKind::ChannelPressure, value: 90 },
        CtrlEvent { tick: 20, channel: 1, kind: CtrlKind::ChannelPressure, value: 80 },
        CtrlEvent { tick: 30, channel: 0, kind: CtrlKind::PolyPressure(60), value: 70 },
        CtrlEvent { tick: 40, channel: 0, kind: CtrlKind::Program, value: 12 },
        bend(50, 2000),
    ];
    if let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(clip).unwrap().content {
        sequence.ctrls = events.to_vec();
    }
    let undo = e.undo_pushes();
    let r = e.execute("midi.ctrl_clear", &json!({"clip":clip.0,"kind":"channel_pressure","channel":1})).unwrap();
    assert_eq!(r["deleted"], 1);
    let r = e.execute("midi.ctrl_clear", &json!({"clip":clip.0,"kind":"channel_pressure"})).unwrap();
    assert_eq!(r["deleted"], 1, "the hidden event at -10 stays");
    assert_eq!(e.undo_pushes(), undo + 2);
    let left = points(&e, clip);
    assert_eq!(left, [events[0], events[1], events[4], events[5], events[6]]);
    for kind in ["poly_pressure", "program", "pitch_bend"] {
        e.execute("midi.ctrl_clear", &json!({"clip":clip.0,"kind":kind})).unwrap();
    }
    assert_eq!(points(&e, clip), [events[0], events[1]]);
    for _ in 0..5 {
        assert!(e.undo());
    }
    assert_eq!(points(&e, clip), events);
}

/// A recorded bend gesture keeps every 14-bit value through record, edit, undo, save and load, and
/// sounds. Fails on the base: the bend edit is refused ("not a CC point").
/// Negative control: in `cc::edit`, `value: value(p, old.kind, ...)` becomes `CtrlKind::Cc(0)`'s range.
#[test]
fn a_recorded_bend_survives_edit_undo_disk_roundtrip_and_playback() {
    use transit_engine::{
        io,
        midi_take::{self, Msg, RecEvent},
    };
    use transit_model::TrackId;
    use transit_time::Range;
    let mut e = Engine::default();
    let track =
        TrackId(e.execute("track.new", &json!({"kind":"instrument","instrument":"macro_oscillator"})).unwrap()["tracks"][0].as_u64().unwrap());
    let events = [
        (0, Msg::NoteOn { pitch: 60, velocity: 100 }),
        (2000, Msg::PitchBend { value: 8192 }),
        (4000, Msg::PitchBend { value: 12289 }),
        (6000, Msg::PitchBend { value: 16383 }),
        (8000, Msg::PitchBend { value: 0 }),
        (10000, Msg::PitchBend { value: 8191 }),
        (40000, Msg::NoteOff { pitch: 60, velocity: 64 }),
    ]
    .map(|(offset, msg)| RecEvent { track, channel: 0, offset, msg });
    let plan = io::Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48000,
        takes: vec![],
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
    };
    let clip = midi_take::place_midi_recording(&mut e, &plan, &events, 48000)[0];
    let original = points(&e, clip);
    assert_eq!(original.iter().map(|c| (c.kind, c.value)).collect::<Vec<_>>(), [0, 4097, 8191, -8192, -1].map(|v| (CtrlKind::PitchBend, v)));
    let render = |e: &Engine| transit_mix::render_range(e.session(), Range::new(0, 48000), 256);
    let recorded = render(&e);
    e.execute("midi.cc_edit", &json!({"clip":clip.0,"kind":"pitch_bend","index":2,"value":0})).unwrap();
    assert_ne!(render(&e), recorded, "the bend must affect audible playback");
    assert!(e.undo());
    assert_eq!(points(&e, clip), original);
    assert_eq!(render(&e), recorded);
    let dir = transit_test_support::TestDir::new("bend");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("bend.transit");
    e.execute("session.save_as", &json!({"path":file})).unwrap();
    let mut loaded = Engine::default();
    loaded.execute("session.open", &json!({"path":file})).unwrap();
    assert_eq!(points(&loaded, clip), original);
    assert_eq!(render(&loaded), recorded);
    std::fs::remove_dir_all(dir).unwrap();
}
