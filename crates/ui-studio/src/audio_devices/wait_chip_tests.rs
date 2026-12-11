//! The sync waiting chip in the transport bar (#733): its two text forms and the hover lines, the
//! states that show it and the ones that do not, the bar number the transport's readout would name
//! (through a meter change), and the bar's layout at 1.0, 1.5 and 2.0 pixels per point. Runtime
//! facts are injected; no device is listed or opened.
use super::*;
use crate::midi_sync::{Read, World, out_port};
use transit_model::midi_sync::SyncPort;
use transit_playback::player::midi_out::sync::{Counts, Status};
use transit_playback::player::{SyncOpenState, SyncPortStatus, SyncStatus};

fn port(name: &str) -> SyncPort {
    SyncPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

/// Outputs sending Transport; `pattern` turns Song Position on locate off.
fn stored(names: &[&str], pattern: bool) -> Value {
    json!({"outputs": names.iter().map(|n| json!({"port": {"backend": "fake", "name": n}, "transport": true, "song_position": !pattern})).collect::<Vec<_>>()})
}

fn hosted(name: &str, status: Status, bar_target: Option<i64>) -> SyncPortStatus {
    SyncPortStatus {
        port: out_port(&port(name)),
        status,
        label: None,
        bar_target,
        counts: Counts::default(),
        open: Some(SyncOpenState::Open),
    }
}

fn facts(names: &[&str], ports: Vec<SyncPortStatus>) -> World {
    World {
        backend: Some("fake".into()),
        outputs: Some(names.iter().map(|n| port(n)).collect()),
        inputs: Vec::new(),
        inputs_known: true,
        read: Read::Status(SyncStatus { instance: 7, ports, ..SyncStatus::default() }),
        guard: None,
        worker: None,
    }
}

/// The app has `stored` outputs and these hosted statuses; frames run so the bar draws.
fn set(t: &mut T, stored: Value, names: &[&str], ports: Vec<SyncPortStatus>) {
    t.app.ui.midi_sync = serde_json::from_value(stored).unwrap();
    t.app.midi_sync.world = Some(facts(names, ports));
    t.frames(3);
}

fn chip(t: &T) -> Option<crate::midi_sync::wait_chip::WaitDrawn> {
    t.app.midi_sync.wait_drawn.clone()
}

/// The first sample inside bar `bar` of the session's tempo map, as the sender publishes it.
fn bar_sample(t: &T, bar: i64) -> i64 {
    let s = t.app.engine.session();
    (s.tempo.tick_to_samples_f(s.tempo.bar_start_tick(bar), s.sample_rate) + 0.5).ceil() as i64
}

/// Fails on main: there is no chip (`wait_drawn` and the module do not exist; with the module but
/// no wiring the chip is `None`). Control: replace `text_bar(n)` in `Waiting::text` with
/// `TEXT_WAITING`, or the sixteenth line's text with the bar line's.
#[test]
fn the_chip_names_the_bar_or_just_waiting_and_the_hover_says_what_each_output_waits_for() {
    let mut t = T::new();
    let three = bar_sample(&t, 3);
    set(&mut t, stored(&["Out"], true), &["Out"], vec![hosted("Out", Status::WaitingForBar, Some(three))]);
    let c = chip(&t).expect("the chip shows while an output waits for a bar line");
    assert_eq!(c.text, "SYNC · bar 3");
    assert_eq!(c.hover, "Out: waiting for the next bar line (bar 3). It starts on step 1 there.");
    assert!(!c.text.contains("EXT"), "EXT is the external clock's chip");
    // Look: neutral, never the record red, never an error edge.
    let tk = &crate::theme::TOKENS;
    assert_eq!((c.fill, c.border, c.ink), (tk.surface_raised, tk.line_strong, tk.text));
    assert!(c.fill != tk.record && c.border != tk.record);
    // Song mode: a sixteenth.
    set(&mut t, stored(&["Out"], false), &["Out"], vec![hosted("Out", Status::WaitingForSixteenth, None)]);
    let c = chip(&t).expect("the chip shows while an output waits for a sixteenth");
    assert_eq!(c.text, "SYNC · waiting");
    assert_eq!(c.hover, "Out: waiting for the next sixteenth to start.");
    // A bar wait whose bar the status does not name.
    set(&mut t, stored(&["Out"], true), &["Out"], vec![hosted("Out", Status::WaitingForBar, None)]);
    let c = chip(&t).unwrap();
    assert_eq!(c.text, "SYNC · waiting");
    assert_eq!(c.hover, "Out: waiting for the next bar line. It starts on step 1 there.");
    // A sixteenth and a bar line at once: the bar form.
    let five = bar_sample(&t, 5);
    set(
        &mut t,
        stored(&["A", "B"], true),
        &["A", "B"],
        vec![hosted("A", Status::WaitingForSixteenth, None), hosted("B", Status::WaitingForBar, Some(five))],
    );
    assert_eq!(chip(&t).unwrap().text, "SYNC · bar 5");
}

/// Fails on main like the test above. Control: in `sync_waiting` drop the `o.effective.transport`
/// filter (the Transport-off case shows), or add `Status::Running` to the waiting statuses.
#[test]
fn the_chip_is_not_shown_for_any_state_that_is_not_waiting_nor_with_transport_off() {
    let mut t = T::new();
    let at = bar_sample(&t, 3);
    for status in [
        Status::Running,
        Status::Stopped,
        Status::GuardPending,
        Status::Fault,
        Status::NoPresentation,
        Status::Starting,
        Status::Off,
        Status::OutsideSppRange,
    ] {
        set(&mut t, stored(&["Out"], true), &["Out"], vec![hosted("Out", status, Some(at))]);
        assert_eq!(chip(&t), None, "{status:?}");
        assert!(!t.app.arrange.layout.transport.contains_key("sync_wait"), "{status:?}");
    }
    // Transport off (Clock alone) while the status still says waiting.
    let clock_only = json!({"outputs": [{"port": {"backend": "fake", "name": "Out"}, "transport": false, "clock": true, "song_position": false}]});
    set(&mut t, clock_only, &["Out"], vec![hosted("Out", Status::WaitingForBar, Some(at))]);
    assert_eq!(chip(&t), None, "Transport off");
    // No player or no status at all: nothing waits.
    set(&mut t, stored(&["Out"], true), &["Out"], vec![]);
    assert_eq!(chip(&t), None, "not hosted");
    // An offline render never shows it.
    set(&mut t, stored(&["Out"], true), &["Out"], vec![hosted("Out", Status::WaitingForBar, Some(at))]);
    assert!(chip(&t).is_some());
    let world = t.app.sync_world();
    let mut view = t.app.sync_view(&world);
    view.rendering = true;
    assert!(t.app.sync_waiting(&view).outputs.is_empty(), "rendering");
    // It goes when the Start is sent.
    set(&mut t, stored(&["Out"], true), &["Out"], vec![hosted("Out", Status::Running, None)]);
    assert_eq!(chip(&t), None);
}

/// Fails on main like the first test. Control: join the lines with a space, or list only the first
/// waiting output.
#[test]
fn the_hover_has_one_line_per_waiting_output_by_its_display_name() {
    let mut t = T::new();
    let at = bar_sample(&t, 2);
    let names = ["Drum", "Synth", "Idle"];
    set(
        &mut t,
        stored(&names, true),
        &names,
        vec![
            hosted("Drum", Status::WaitingForBar, Some(at)),
            hosted("Synth", Status::WaitingForSixteenth, None),
            hosted("Idle", Status::Running, None),
        ],
    );
    let c = chip(&t).unwrap();
    assert_eq!(
        c.hover,
        "Drum: waiting for the next bar line (bar 2). It starts on step 1 there.\nSynth: waiting for the next sixteenth to start."
    );
    assert_eq!(c.text, "SYNC · bar 2");
}

/// Fails on main like the first test. Control: name the bar from a constant 4/4 length (or from
/// the first meter) instead of the session's tempo map: bar 7 reads as another number.
#[test]
fn the_bar_number_is_the_transports_through_a_meter_change() {
    let mut t = T::new();
    let bar5 = t.app.engine.session().tempo.bar_start_tick(5);
    t.app.engine.session_mut().tempo.set_meter(bar5, 3, 4).unwrap();
    t.frames(2);
    let seven = bar_sample(&t, 7);
    // The same sample under a constant 4/4 map is not bar 7: the meter change matters.
    let plain = transit_time::TempoMap::default();
    let s = t.app.engine.session();
    assert_ne!(plain.bar_beat_at(seven, s.sample_rate).bar, 7, "the fixture's meter change moves the bar line");
    set(&mut t, stored(&["Out"], true), &["Out"], vec![hosted("Out", Status::WaitingForBar, Some(seven))]);
    assert_eq!(chip(&t).unwrap().text, "SYNC · bar 7");
    // And it is what the readout names at that position.
    let readout = crate::transport::bars_beats(&t.app, seven);
    assert!(readout.trim_start().starts_with("7."), "{readout}");
}

/// Fails on main: no chip rect. Control: allocate the chip in the bar's left-to-right flow before
/// the meter (the other controls move), or give it a height other than the bar's buttons.
#[test]
fn the_chip_moves_no_other_control_and_overlaps_none_at_each_zoom_and_sits_right_of_ext() {
    for zoom in [1.0_f32, 1.5, 2.0] {
        let mut t = T::new();
        t.app.ui.ui_zoom = zoom;
        t.screen = egui::vec2(1920.0, 1080.0) / zoom;
        t.frames(3);
        // EXT shows too: an input follows a source.
        let input = json!({"port": {"backend": "fake", "name": "Drum"}, "mode": "transport"});
        let mut both = stored(&["Out"], true);
        both["inputs"] = json!([input]);
        both["following"] = json!("transport");
        let at = bar_sample(&t, 3);
        let mut world = facts(&["Out"], vec![hosted("Out", Status::Running, None)]);
        world.inputs = vec![port("Drum")];
        t.app.ui.midi_sync = serde_json::from_value(both.clone()).unwrap();
        t.app.midi_sync.world = Some(world.clone());
        t.frames(3);
        assert_eq!(chip(&t), None, "{zoom} ppp");
        let before = t.app.arrange.layout.transport.clone();
        assert!(before.contains_key("ext"), "{zoom} ppp: EXT shows");
        // The wait begins.
        world.read = Read::Status(SyncStatus { instance: 7, ports: vec![hosted("Out", Status::WaitingForBar, Some(at))], ..SyncStatus::default() });
        t.app.midi_sync.world = Some(world);
        t.frames(3);
        let c = chip(&t).expect("the chip shows");
        let after = t.app.arrange.layout.transport.clone();
        for (name, r) in &before {
            let now = after.get(name).unwrap_or_else(|| panic!("{zoom} ppp: {name} left the bar"));
            assert!(r.iter().zip(now).all(|(a, b)| (a - b).abs() < 0.01), "{zoom} ppp: {name} moved {r:?} -> {now:?}");
        }
        let chip_rect = after["sync_wait"];
        assert!((chip_rect[3] - chip_rect[1] - 28.0).abs() < 0.5, "{zoom} ppp: the bar's button height");
        for (name, r) in &before {
            assert!(r[2] <= chip_rect[0] + 0.5 || r[0] >= chip_rect[2] - 0.5, "{zoom} ppp: {name} {r:?} overlaps the chip {chip_rect:?}");
        }
        let ext = before["ext"];
        assert!(ext[2] <= chip_rect[0], "{zoom} ppp: EXT is left of the chip: {ext:?} {chip_rect:?}");
        assert!(chip_rect[2] <= t.screen.x + 0.5, "{zoom} ppp: inside the window");
        assert!(!c.text.contains("EXT"));
        // It goes again without moving anything.
        t.app.midi_sync.world.as_mut().unwrap().read = Read::Status(SyncStatus {
            instance: 7,
            ports: vec![hosted("Out", Status::Running, None)],
            ..SyncStatus::default()
        });
        t.frames(3);
        assert_eq!(chip(&t), None, "{zoom} ppp");
        assert_eq!(t.app.arrange.layout.transport, before, "{zoom} ppp: the bar is as it was");
    }
}
