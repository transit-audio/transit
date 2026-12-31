#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::{Services, StudioApp, UiState};

fn ev(dir: Dir, status: u8, d1: u8, d2: u8) -> MonitorEvent {
    MonitorEvent::message(dir, 1, 5_000_000_000, &[status, d1, d2][..if status >= 0xF8 { 1 } else { 3 }])
}

#[test]
fn every_message_class_decodes() {
    let table: &[(MonitorEvent, Class, &str)] = &[
        (ev(Dir::In, 0x90, 60, 100), Class::Note, "Note On C3 (60) vel 100"),
        (ev(Dir::In, 0x80, 60, 64), Class::Note, "Note Off C3 (60) vel 64"),
        (ev(Dir::In, 0x93, 61, 0), Class::Note, "Note Off C#3 (61) vel 0"),
        (ev(Dir::In, 0xA0, 60, 40), Class::Touch, "Poly Aftertouch C3 (60) 40"),
        (ev(Dir::In, 0xB0, 64, 127), Class::Cc, "CC 64 Sustain 127"),
        (ev(Dir::In, 0xB0, 0, 3), Class::Cc, "CC 0 Bank Select 3"),
        (ev(Dir::In, 0xB0, 1, 9), Class::Cc, "CC 1 Mod Wheel 9"),
        (ev(Dir::In, 0xB0, 7, 100), Class::Cc, "CC 7 Volume 100"),
        (ev(Dir::In, 0xB0, 10, 64), Class::Cc, "CC 10 Pan 64"),
        (ev(Dir::In, 0xB0, 11, 1), Class::Cc, "CC 11 Expression 1"),
        (ev(Dir::In, 0xB0, 74, 20), Class::Cc, "CC 74 Brightness 20"),
        (ev(Dir::In, 0xB0, 120, 0), Class::Cc, "CC 120 All Sound Off 0"),
        (ev(Dir::In, 0xB0, 123, 0), Class::Cc, "CC 123 All Notes Off 0"),
        (ev(Dir::In, 0xB0, 127, 0), Class::Cc, "CC 127 Poly On 0"),
        (ev(Dir::In, 0xB0, 21, 5), Class::Cc, "CC 21 5"),
        (ev(Dir::In, 0xC0, 5, 0), Class::Program, "Program 5"),
        (ev(Dir::In, 0xD0, 33, 0), Class::Touch, "Channel Aftertouch 33"),
        (ev(Dir::In, 0xE0, 0, 64), Class::Touch, "Pitch Bend +0"),
        (ev(Dir::In, 0xE0, 0, 0), Class::Touch, "Pitch Bend -8192"),
        (ev(Dir::In, 0xE0, 127, 127), Class::Touch, "Pitch Bend +8191"),
        (MonitorEvent::sysex(Dir::In, 1, 0, 42), Class::SysEx, "SysEx 42 bytes"),
        (ev(Dir::In, 0xF1, 0x12, 0), Class::RealTime, "MTC Quarter Frame"),
        (ev(Dir::In, 0xF2, 0x10, 0x01), Class::RealTime, "Song Position 144"),
        (ev(Dir::In, 0xF3, 4, 0), Class::RealTime, "Song Select 4"),
        (ev(Dir::In, 0xF6, 0, 0), Class::RealTime, "Tune Request"),
        (ev(Dir::In, 0xF8, 0, 0), Class::Clock, "Clock"),
        (ev(Dir::In, 0xFA, 0, 0), Class::RealTime, "Start"),
        (ev(Dir::In, 0xFB, 0, 0), Class::RealTime, "Continue"),
        (ev(Dir::In, 0xFC, 0, 0), Class::RealTime, "Stop"),
        (ev(Dir::In, 0xFE, 0, 0), Class::RealTime, "Active Sensing"),
        (ev(Dir::In, 0xFF, 0, 0), Class::RealTime, "System Reset"),
    ];
    for (e, class, text) in table {
        assert_eq!(describe(e, transit_midi::MiddleC::C3), (*class, (*text).to_string()), "{e:?}");
    }
}

#[test]
fn time_formats_as_minutes_seconds_millis() {
    assert_eq!(time_text(0), "0:00.000");
    assert_eq!(time_text(61_234_000_000), "1:01.234");
    assert_eq!(time_text(7_200_000_000_000), "120:00.000");
}

fn locked(bpm: f64) -> Option<ClockView> {
    Some(ClockView { lock: Lock::Locked, bpm: Some(bpm), measuring: false })
}

fn ports() -> Vec<PortReport> {
    let p =
        |dir, id, name: &str, clock, sensing| PortReport { state: PortState::Open, tracks: Vec::new(), dir, id, name: name.into(), clock, sensing };
    vec![p(Dir::In, 1, "Keys", locked(120.0), true), p(Dir::Out, 1, "Synth OUT", None, false), p(Dir::In, 2, "Pads", None, false)]
}

fn state_with(events: &[MonitorEvent]) -> State {
    let mut s = State::default();
    s.learn_ports(&ports());
    for e in events {
        s.push(e);
    }
    s
}

fn on_port(mut e: MonitorEvent, port: u16) -> MonitorEvent {
    e.port = port;
    e
}

fn sample() -> State {
    state_with(&[
        ev(Dir::In, 0x90, 60, 100),            // Keys ch 1 note
        ev(Dir::In, 0xB1, 74, 20),             // Keys ch 2 cc
        on_port(ev(Dir::In, 0xE2, 0, 64), 2),  // Pads ch 3 pitch bend
        ev(Dir::In, 0xFA, 0, 0),               // Keys start
        ev(Dir::Out, 0x90, 60, 100),           // Synth OUT ch 1 note
        MonitorEvent::sysex(Dir::In, 2, 0, 7), // Pads sysex
        on_port(ev(Dir::In, 0xC4, 9, 0), 2),   // Pads ch 5 program
    ])
}

fn texts(s: &State, f: &Filters) -> Vec<String> {
    s.rows.iter().filter(|r| passes(f, false, r)).map(|r| r.text.clone()).collect()
}

#[test]
fn filter_combinations() {
    let s = sample();
    let all = Filters::default();
    assert_eq!(texts(&s, &all).len(), 7);
    let types = |notes, cc, touch, program, sysex, real_time| Filters { notes, cc, touch, program, sysex, real_time, ..all.clone() };
    assert_eq!(texts(&s, &types(true, false, false, false, false, false)).len(), 2);
    assert_eq!(texts(&s, &types(false, true, false, false, false, false)), ["CC 74 Brightness 20"]);
    assert_eq!(texts(&s, &types(false, false, true, false, false, false)), ["Pitch Bend +0"]);
    assert_eq!(texts(&s, &types(false, false, false, true, false, false)), ["Program 9"]);
    assert_eq!(texts(&s, &types(false, false, false, false, true, false)), ["SysEx 7 bytes"]);
    assert_eq!(texts(&s, &types(false, false, false, false, false, true)), ["Start"]);
    // Direction.
    assert_eq!(texts(&s, &Filters { dir: DirFilter::Out, ..all.clone() }), ["Note On C3 (60) vel 100"]);
    assert_eq!(texts(&s, &Filters { dir: DirFilter::In, ..all.clone() }).len(), 6);
    // Devices: hidden ones go, new ones stay.
    let hide = |names: &[&str]| Filters { hidden_ports: names.iter().map(|n| (*n).to_string()).collect(), ..all.clone() };
    assert_eq!(texts(&s, &hide(&["Pads", "Synth OUT"])).len(), 3);
    assert_eq!(texts(&s, &hide(&["Keys", "Pads", "Synth OUT"])).len(), 0);
    // Channels: a mask; channel-less messages go once any filter is on.
    let ch = |mask: u16| Filters { channels: mask, ..all.clone() };
    assert_eq!(texts(&s, &ch(0b10)), ["CC 74 Brightness 20"]);
    assert_eq!(texts(&s, &ch(0b1)).len(), 2);
    assert_eq!(texts(&s, &ch(0b10000)), ["Program 9"]);
    assert_eq!(texts(&s, &ch(0)).len(), 0);
    // Text matches decoded text and hex, any case.
    let text = |t: &str| Filters { text: t.into(), ..all.clone() };
    assert_eq!(texts(&s, &text("cc 74")), ["CC 74 Brightness 20"]);
    assert_eq!(texts(&s, &text("c3")).len(), 2);
    assert_eq!(texts(&s, &text("START")), ["Start"]);
    assert_eq!(texts(&s, &text("90 3c")).len(), 2, "hex bytes match too");
    assert_eq!(texts(&s, &text("  ")).len(), 7, "blank text is no filter");
    // Combined.
    let combo = Filters { dir: DirFilter::In, channels: 0b11, notes: true, cc: false, hidden_ports: vec!["Pads".into()], ..all };
    assert_eq!(texts(&s, &combo), ["Note On C3 (60) vel 100"]);
}

#[test]
fn rows_carry_raw_bytes_and_keys_for_the_highlight() {
    let s = sample();
    let hex: Vec<String> = s.rows.iter().map(Row::hex).collect();
    assert_eq!(hex, ["90 3C 64", "B1 4A 14", "E2 00 40", "FA", "90 3C 64", "F0", "C4 09"]);
    let keys: Vec<Option<u8>> = s.rows.iter().map(|r| r.key).collect();
    assert_eq!(keys, [Some(60), Some(74), None, None, Some(60), None, None]);
}

#[test]
fn spotlight_catches_the_next_input_message_only() {
    let mut s = State::default();
    s.learn_ports(&ports());
    s.push(&ev(Dir::In, 0x90, 60, 100));
    assert_eq!(s.learn, Learn::Off, "not armed: nothing is caught");
    s.learn = Learn::Armed;
    s.push(&ev(Dir::Out, 0x90, 61, 100));
    assert_eq!(s.learn, Learn::Armed, "an output message is not what the controller sent");
    s.push(&on_port(ev(Dir::In, 0xB2, 74, 99), 2));
    let Learn::Caught(row) = &s.learn else { panic!("{:?}", s.learn) };
    assert_eq!((row.port.as_str(), row.channel, row.text.as_str()), ("Pads", 2, "CC 74 Brightness 99"));
    s.push(&ev(Dir::In, 0x90, 62, 100));
    assert!(matches!(&s.learn, Learn::Caught(r) if r.key == Some(74)), "the first message stays until dismissed");
}

#[test]
fn pause_counts_the_events_behind_the_view() {
    let mut s = sample();
    assert_eq!(s.behind(), 0);
    s.paused_at = Some(s.next_seq - 1);
    s.push(&ev(Dir::In, 0x90, 70, 100));
    s.push(&ev(Dir::In, 0x90, 71, 100));
    assert_eq!(s.behind(), 2);
    assert_eq!(s.rows.len(), 9, "the ring keeps capturing while the view is frozen");
    let shown = s.copy_lines(&Prefs::default());
    assert_eq!(shown.lines().count(), 7);
}

#[test]
fn port_header_lines() {
    let mut p = ports().remove(0);
    let tracks = vec!["Piano".to_string(), "Bass".to_string()];
    assert_eq!(
        port_line(&p, &tracks, 12.4, 0.5),
        "Keys (In) · open · tracks: Piano, Bass · 12 msg/s · Clock 120.0 BPM, Locked · Active Sensing present"
    );
    p.clock = None;
    p.sensing = false;
    assert_eq!(port_line(&p, &[], 0.0, 3.0), "Keys (In) · open · no track listens · 0 msg/s");
    assert_eq!(port_line(&p, &[], 0.0, 10.0), "Keys (In) · open · no track listens · 0 msg/s · no data in 10 s");
    p.state = PortState::Missing;
    assert_eq!(port_line(&p, &[], 0.0, 99.0), "Keys (In) · closed: missing (unplugged?)");
    p.state = PortState::Failed;
    assert!(port_line(&p, &[], 0.0, 0.0).contains("could not be opened"));
    let out = ports().remove(1);
    assert_eq!(port_line(&out, &[], 0.0, 99.0), "Synth OUT (Out) · open");
}

#[test]
fn silent_ports_are_flagged_after_ten_seconds() {
    let mut s = State::default();
    s.learn_ports(&ports());
    let name = |id: u64| format!("T{id}");
    s.refresh_ports(100.0, &name);
    assert!(!s.port_lines[2].contains("no data"), "{:?}", s.port_lines);
    s.refresh_ports(111.0, &name);
    // Keys has Clock and Active Sensing, so it is alive; Pads is silent.
    assert!(!s.port_lines[0].contains("no data"), "{:?}", s.port_lines);
    assert!(s.port_lines[2].contains("no data in 11 s"), "{:?}", s.port_lines);
}

#[test]
fn message_rate_closes_each_second() {
    let mut r = Rate::default();
    r.add(30);
    r.tick(0.5);
    assert_eq!(r.per_sec, 0.0, "not yet a second");
    r.tick(1.0);
    assert_eq!(r.per_sec, 30.0);
    r.tick(2.0);
    assert_eq!(r.per_sec, 0.0);
}

#[test]
fn copy_text_is_plain_aligned_lines_of_the_last_hundred_visible_rows() {
    let events: Vec<MonitorEvent> = (0..150u64)
        .map(|n| {
            let mut e = ev(Dir::In, 0x90, (n % 100) as u8, 100);
            e.host_ns = n * 1_000_000;
            e
        })
        .collect();
    let s = state_with(&events);
    let text = s.copy_lines(&Prefs::default());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 100);
    let sp = |n: usize| " ".repeat(n);
    assert_eq!(
        lines[0],
        format!("  0:00.050  In   Keys{}1  Note On {} (50) vel 100", sp(17), transit_midi::note_name(50, transit_midi::MiddleC::C3))
    );
    assert_eq!(
        lines[99],
        format!("  0:00.149  In   Keys{}1  Note On {} (49) vel 100", sp(17), transit_midi::note_name(49, transit_midi::MiddleC::C3))
    );
    assert!(!text.ends_with('\n'));
    let s = state_with(&[ev(Dir::Out, 0x90, 60, 1), ev(Dir::In, 0xFA, 0, 0), ev(Dir::In, 0xFC, 0, 0)]);
    let all = s.copy_lines(&Prefs::default());
    assert_eq!(
        all,
        format!(
            "  0:05.000  Out  Synth OUT{}1  Note On C3 (60) vel 1\n  0:05.000  In   Keys{}--  Start\n  0:05.000  In   Keys{}--  Stop",
            sp(12),
            sp(16),
            sp(16)
        )
    );
    let mut paused = s;
    paused.paused_at = Some(1);
    assert_eq!(paused.copy_lines(&Prefs::default()).lines().count(), 2, "rows after the pause are not copied");
    paused.paused_at = None;
    let no_real_time = Prefs { filters: Filters { real_time: false, ..Filters::default() }, ..Prefs::default() };
    assert_eq!(paused.copy_lines(&no_real_time).lines().count(), 1);
    assert_eq!(copy_text(&paused.shown(&Prefs::default()), 1), format!("  0:05.000  In   Keys{}--  Stop", sp(16)));
}

#[test]
fn the_report_lists_ports_drops_and_the_last_lines_with_hex() {
    let s = sample();
    let lines = vec!["Keys (In) · open".to_string(), "Synth OUT (Out) · open".to_string()];
    let report = report_text(&lines, (3, 1), &s.shown(&Prefs::default()));
    assert!(report.starts_with("transit MIDI Monitor report\n\nPorts:\n  Keys (In) · open\n  Synth OUT (Out) · open\n"), "{report}");
    assert!(report.contains("\nDropped events: 3 in, 1 out\n"));
    assert!(report.contains("Last 200 lines listed in the window:\n"));
    assert!(report.contains("Note On C3 (60) vel 100  [90 3C 64]"), "{report}");
    assert_eq!(report.lines().filter(|l| l.contains('[')).count(), 7);
    assert!(report_text(&[], (0, 0), &[]).contains("(none open)"));
    // Only the newest 200.
    let mut many = State::default();
    for n in 0..300u64 {
        let mut e = ev(Dir::In, 0x90, 60, 100);
        e.host_ns = n * 1_000_000;
        many.push(&e);
    }
    assert_eq!(many.report(&Prefs::default()).lines().filter(|l| l.contains('[')).count(), REPORT_LINES);
}

#[test]
fn the_buffer_keeps_the_newest_rows() {
    let mut s = State::default();
    for n in 0..(MAX_ROWS as u64 + 10) {
        let mut e = ev(Dir::In, 0x90, 60, 100);
        e.host_ns = n;
        s.push(&e);
    }
    assert_eq!(s.rows.len(), MAX_ROWS);
    assert_eq!(s.rows.front().unwrap().host_ns, 10, "the oldest were evicted");
    assert_eq!(s.rows.back().unwrap().host_ns, MAX_ROWS as u64 + 9);
}

#[test]
fn port_colors_are_stable_and_differ() {
    let s = state_with(&[]);
    assert_eq!(s.port_color("Keys"), s.port_color("Keys"));
    assert_ne!(s.port_color("Keys"), s.port_color("Synth OUT"));
    assert_ne!(s.port_color("Keys"), s.port_color("Pads"));
}

#[test]
fn led_lights_on_a_new_count_then_decays() {
    let mut led = Led::default();
    assert_eq!(led.level(5, 10.0), 0.0, "the first reading is only a baseline");
    assert_eq!(led.level(5, 10.1), 0.0);
    assert_eq!(led.level(6, 11.0), 1.0, "a message lights it fully");
    let half = led.level(6, 11.0 + LED_DECAY_SECS / 2.0);
    assert!((half - 0.5).abs() < 0.01, "{half}");
    assert!(led.level(6, 11.0 + LED_DECAY_SECS) < 0.001, "dark after about 120 ms");
    // A steady stream keeps it lit.
    let mut lit_frames = 0;
    for i in 0..60u64 {
        let t = 20.0 + i as f64 / 60.0;
        if led.level(100 + i, t) > 0.9 {
            lit_frames += 1;
        }
    }
    // timing: floor-ok synthetic time steps (60 of them), no clock; a count of the loop above
    assert!(lit_frames >= 59, "{lit_frames}");
    assert!(led.level(159, 22.0) < 0.001, "counter unchanged: unlit");
}

#[test]
fn led_tooltip_names_the_last_port_and_message() {
    let none = Activity::default();
    assert!(led_tip(&none, "", transit_midi::MiddleC::C3).starts_with("No MIDI input yet"));
    let a = Activity { count: 4, port: 1, bytes: [0xB0, 74, 12] };
    assert_eq!(led_tip(&a, "Keys", transit_midi::MiddleC::C3), "Keys: CC 74 Brightness 12. Click to open the MIDI Monitor.");
    let start = Activity { count: 1, port: 1, bytes: [0xFA, 0, 0] };
    assert_eq!(led_tip(&start, "Keys", transit_midi::MiddleC::C3), "Keys: Start. Click to open the MIDI Monitor.");
}

#[test]
fn prefs_are_saved_with_the_ui_state_and_old_files_still_load() {
    let ui = UiState {
        midi_monitor: Prefs {
            open: true,
            filters: Filters {
                dir: DirFilter::In,
                hidden_ports: vec!["Pads".into()],
                channels: 0b1010,
                notes: false,
                text: "cc 74".into(),
                ..Filters::default()
            },
            show_clock: true,
            autoscroll: false,
            size: [800.0, 300.0],
        },
        ..UiState::default()
    };
    let back: UiState = serde_json::from_value(serde_json::to_value(&ui).unwrap()).unwrap();
    assert_eq!(back.midi_monitor, ui.midi_monitor);
    let mut old = serde_json::to_value(UiState::default()).unwrap();
    old.as_object_mut().unwrap().remove("midi_monitor");
    let loaded: UiState = serde_json::from_value(old).unwrap();
    assert_eq!(loaded.midi_monitor, Prefs::default());
    assert!(!Prefs::default().open, "the window starts closed");
}

pub(super) fn frame(ctx: &egui::Context, app: &mut StudioApp, t: f64) {
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
        time: Some(t),
        ..Default::default()
    };
    app.raw_input_hook(&mut raw);
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
}

#[test]
fn the_window_menu_and_command_open_and_close_it_without_audio() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    assert!(!app.ui.midi_monitor.open);
    assert_eq!(app.run("window.midi_monitor", json!({})).unwrap()["open"], true);
    let ctx = egui::Context::default();
    for i in 0..3 {
        frame(&ctx, &mut app, 1.0 + f64::from(i) / 60.0);
    }
    let inspect = app.inspect(&ctx);
    assert_eq!(inspect["midi_monitor"]["open"], true);
    assert!(inspect["midi_monitor"]["window"][2].as_f64().unwrap() > 100.0, "the window was drawn: {}", inspect["midi_monitor"]);
    assert!(app.arrange.bar_menu.iter().any(|m| m.label == "Window"), "the Window menu is in the bar");
    assert_eq!(app.run("window.midi_monitor", json!({"value": false})).unwrap()["open"], false);
    frame(&ctx, &mut app, 2.0);
    assert_eq!(app.inspect(&ctx)["midi_monitor"]["window"][2].as_f64().unwrap(), 0.0);
    assert_eq!(app.run("window.midi_monitor", json!({})).unwrap()["open"], true, "without value it flips");
}

#[test]
fn the_header_led_is_drawn_with_audio_and_a_click_opens_the_window() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.player = Some(transit_playback::Player::prepare_device_free(std::sync::Arc::new(app.engine.session().clone())).unwrap());
    let ctx = egui::Context::default();
    for i in 0..3 {
        frame(&ctx, &mut app, 1.0 + f64::from(i) / 60.0);
    }
    let led = app.inspect(&ctx)["midi_monitor"]["led"].clone();
    let n = |i: usize| led[i].as_f64().unwrap();
    assert!(n(2) - n(0) > 20.0 && n(3) - n(1) > 10.0, "the LED has a place in the transport bar: {led}");
    assert!(n(0) > 1000.0, "at the right of the bar: {led}");
    assert!(n(1) < f64::from(crate::theme::TRANSPORT_H) + 30.0, "in the top bar area: {led}");
    let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": (n(0) + n(2)) / 2.0, "y": (n(1) + n(3)) / 2.0}));
    let _ = crate::control::handle_for_test(&mut app, &egui::Context::default(), &req);
    for i in 0..30 {
        frame(&ctx, &mut app, 2.0 + f64::from(i) / 60.0);
    }
    assert!(app.ui.midi_monitor.open, "a click on the LED opens the MIDI Monitor");
}

/// While no MIDI arrives, the unlit LED waits for the app's idle MIDI poll before it looks again:
/// an idle window with audio redraws about ten times a second, not 25 (#91's 40 ms poll, less
/// egui's predicted frame time, set the idle redraw rate of the whole window).
#[test]
fn an_unlit_led_asks_for_no_redraw_sooner_than_the_idle_midi_poll() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.player = Some(transit_playback::Player::prepare_device_free(std::sync::Arc::new(app.engine.session().clone())).unwrap());
    let ctx = egui::Context::default();
    for i in 0..30 {
        frame(&ctx, &mut app, 1.0 + f64::from(i) / 60.0);
    }
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
        time: Some(1.5),
        ..Default::default()
    };
    app.raw_input_hook(&mut raw);
    let out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    let led = app.inspect(&ctx)["midi_monitor"]["led"].clone();
    assert!(led[2].as_f64().unwrap() > led[0].as_f64().unwrap(), "the LED is drawn: {led}");
    let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap();
    // egui takes its predicted frame time (1/60 s here) off every requested delay.
    let poll = crate::midi_learn::IDLE_POLL.saturating_sub(std::time::Duration::from_secs_f32(1.0 / 60.0));
    // timing: value the repaint delay the app requests (a computed interval), not a measured duration
    assert!(delay + std::time::Duration::from_millis(1) >= poll, "idle and unlit: the next redraw in {delay:?}, not sooner than {poll:?}");
}

#[test]
fn an_audio_reconnect_keeps_the_monitor_on_for_an_open_window() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    let new_player = |app: &StudioApp| transit_playback::Player::prepare_device_free(std::sync::Arc::new(app.engine.session().clone())).unwrap();
    app.player = Some(new_player(&app));
    app.run("window.midi_monitor", json!({"value": true})).unwrap();
    let ctx = egui::Context::default();
    frame(&ctx, &mut app, 1.0);
    assert!(app.player.as_ref().unwrap().midi_monitor_enabled(), "the window turns the taps on");
    // What a reconnect does: a new Player, whose monitor starts off.
    app.player = Some(new_player(&app));
    assert!(!app.player.as_ref().unwrap().midi_monitor_enabled());
    frame(&ctx, &mut app, 1.1);
    assert!(app.player.as_ref().unwrap().midi_monitor_enabled(), "the next frame turns them on again");
    app.run("window.midi_monitor", json!({"value": false})).unwrap();
    frame(&ctx, &mut app, 1.2);
    assert!(!app.player.as_ref().unwrap().midi_monitor_enabled());
}

#[test]
fn removed_ports_remain_closed_and_reopening_replaces_the_closed_row() {
    let mut s = state_with(&[]);
    s.learn_ports(&[]);
    s.refresh_ports(3.0, &|_| String::new());
    assert_eq!(s.ports.len(), 3);
    assert!(s.port_lines.iter().all(|l| l.contains("closed: missing")));
    assert!(s.ports.iter().all(|p| p.clock.is_none() && !p.sensing));
    s.learn_ports(&ports());
    s.refresh_ports(4.0, &|_| String::new());
    assert_eq!(s.ports.len(), 3);
    assert!(s.ports.iter().all(|p| p.state == PortState::Open));
    let mut failed = ports();
    failed[0].state = PortState::Failed;
    s.learn_ports(&failed);
    s.refresh_ports(5.0, &|_| String::new());
    assert!(s.port_lines[0].contains("closed: could not be opened"));
}

#[test]
fn learn_scrolls_to_filtered_paused_row_and_flash_expires_without_restarting() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.ui.midi_monitor.open = true;
    app.ui.midi_monitor.autoscroll = false;
    app.ui.midi_monitor.filters.text = "never matches".into();
    for _ in 0..250 {
        app.midi_monitor.push(&ev(Dir::In, 0x90, 60, 100));
    }
    app.midi_monitor.paused_at = Some(0);
    app.midi_monitor.learn = Learn::Armed;
    app.midi_monitor.push(&ev(Dir::In, 0xB0, 74, 55));
    let seq = app.midi_monitor.rows.back().unwrap().seq;
    for _ in 0..250 {
        app.midi_monitor.push(&ev(Dir::In, 0x90, 60, 100));
    }
    let ctx = egui::Context::default();
    frame(&ctx, &mut app, 10.0);
    frame(&ctx, &mut app, 10.01);
    assert_eq!(app.midi_monitor.drawn_spotlight, Some(seq), "the caught row bypasses pause and filters and is drawn");
    assert!(app.midi_monitor.spotlight_level(seq, 10.01) > 0.9);
    let paint_ctx = egui::Context::default();
    let mut paint = paint_ctx.run_ui(egui::RawInput { time: Some(10.01), ..Default::default() }, |ui| {
        let mut hover = None;
        let row = app.midi_monitor.rows.iter().find(|r| r.seq == seq).unwrap();
        row_ui(ui, row, &app.midi_monitor, &egui::FontId::monospace(12.0), 7.0, &mut hover, 18.0);
    });
    paint.textures_delta.clear();
    let flash = TOKENS.accent.gamma_multiply(0.5 * app.midi_monitor.spotlight_level(seq, 10.01));
    assert!(paint.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == flash)), "the row renderer paints the flash");
    assert_eq!(app.midi_monitor.spotlight_scroll, None, "one scroll request consumed");
    frame(&ctx, &mut app, 12.0);
    assert_eq!(app.midi_monitor.spotlight_level(seq, 12.0), 0.0);
    assert_eq!(app.midi_monitor.spotlight_at.unwrap().1, 10.0, "drawing never restarts the flash");
    app.ui.midi_monitor.filters = Filters::default();
    app.midi_monitor.paused_at = None;
    app.midi_monitor.learn = Learn::Armed;
    frame(&ctx, &mut app, 13.0);
    app.midi_monitor.push(&ev(Dir::In, 0xB0, 74, 56));
    let next = app.midi_monitor.rows.back().unwrap().seq;
    for _ in 0..500 {
        app.midi_monitor.push(&ev(Dir::In, 0x90, 60, 100));
    }
    frame(&ctx, &mut app, 14.0);
    frame(&ctx, &mut app, 14.01);
    assert_eq!(app.midi_monitor.drawn_spotlight, Some(next), "scroll reaches the middle of a thousand-row list with Follow off");
}

#[test]
fn time_uses_transport_during_playback_and_retains_each_rows_timestamp() {
    let mut s = State::default();
    let e = ev(Dir::In, 0x90, 60, 100);
    s.push_at(&e, Some(61.25));
    s.push_at(&e, Some(-2.0));
    s.wall_clock_ms = Some(45_296_789);
    s.push_at(&e, None);
    assert_eq!(s.rows[0].time, "1:01.250");
    assert_eq!(s.rows[1].time, "-0:02.000");
    assert_eq!(s.rows[2].time, "12:34:56.789Z");
    assert_eq!(wall_time(86_400_001), "00:00:00.001Z");
    assert!(line(&s.rows[0]).contains("1:01.250"));
    assert!(s.report(&Prefs::default()).contains("-0:02.000"));
    assert!(s.report(&Prefs::default()).contains("host_ns=5000000000"));
}

#[test]
fn sysex_rows_and_reports_show_the_bounded_prefix_and_search_it() {
    use transit_playback::player::monitor::SysEx;
    let mut event = MonitorEvent::sysex(Dir::In, 1, 1, 100);
    event.sysex_id = 4;
    let mut payload = SysEx { dir: Dir::In, id: 4, bytes: [0x31; 64], len: 64 };
    payload.bytes[0] = 0xF0;
    payload.bytes[63] = 0x42;
    let mut s = State::default();
    s.push_captured(&event, None, Some(&payload));
    let row = &s.rows[0];
    assert_eq!(row.raw_len, 64);
    assert!(row.text.contains("100 bytes (first 64 shown)"));
    assert!(row.hex().starts_with("F0 31"));
    assert!(row.hex().ends_with("31 42"));
    assert_eq!(row.hex().split_whitespace().count(), 64);
    assert!(passes(&Filters { text: "31 42".into(), ..Filters::default() }, false, row));
    assert!(s.report(&Prefs::default()).contains(&format!("[{}]", row.hex())));
    payload.dir = Dir::Out;
    s.push_captured(&event, None, Some(&payload));
    assert_eq!(s.rows[1].raw_len, 1, "an unrelated direction must never attach its payload");
}

/// ADR 0043 amendment 2026-12-10 (2), installment 3a: the port line shows the displayed tempo to its
/// tenth and the lock state, the last measured tempo while Waiting, and nothing before a Clock.
#[test]
fn the_port_line_shows_the_clock_tempo_and_its_lock_state() {
    let view = |lock, bpm, measuring| ClockView { lock, bpm, measuring };
    assert_eq!(clock_text(&view(Lock::Locked, Some(120.0), false)), "Clock 120.0 BPM, Locked");
    assert_eq!(clock_text(&view(Lock::Acquiring, Some(126.3), true)), "Clock 126.3 BPM (measuring), Acquiring");
    assert_eq!(clock_text(&view(Lock::Acquiring, Some(126.3), false)), "Clock 126.3 BPM, Acquiring");
    assert_eq!(clock_text(&view(Lock::Waiting, Some(120.0), false)), "Clock Waiting, 120.0 BPM (last measured)");
    assert_eq!(clock_text(&view(Lock::Waiting, None, false)), "Clock Waiting");
    let mut p = ports().remove(0);
    p.sensing = false;
    p.clock = Some(view(Lock::Waiting, Some(120.0), false));
    assert_eq!(port_line(&p, &[], 0.0, 0.0), "Keys (In) · open · no track listens · 0 msg/s · Clock Waiting, 120.0 BPM (last measured)");
    // Negative control: a port that never received a Clock says nothing about one.
    p.clock = None;
    assert_eq!(port_line(&p, &[], 0.0, 0.0), "Keys (In) · open · no track listens · 0 msg/s");
}

/// A port whose clock is lost (Waiting) no longer counts as busy; a live clock does.
#[test]
fn a_waiting_clock_does_not_keep_a_port_busy() {
    let mut s = state_with(&[]);
    let mut keys = ports().remove(0);
    keys.sensing = false;
    keys.clock = Some(ClockView { lock: Lock::Waiting, bpm: Some(120.0), measuring: false });
    s.learn_ports(&[keys.clone()]);
    s.refresh_ports(0.0, &|_| String::new());
    s.refresh_ports(11.0, &|_| String::new());
    assert!(s.port_lines[0].contains("no data in 11 s"), "{:?}", s.port_lines);
    keys.clock = locked(120.0);
    s.learn_ports(&[keys]);
    s.refresh_ports(12.0, &|_| String::new());
    assert!(!s.port_lines[0].contains("no data in"), "{:?}", s.port_lines);
}

/// #326: a port that could not open or vanished is an error, a quiet open input a warning.
#[test]
fn port_lines_read_as_errors_warnings_or_plain() {
    use crate::chrome::Severity;
    let port = |state| PortReport { state, tracks: vec![], dir: Dir::In, id: 1, name: "KeyStep".into(), clock: None, sensing: false };
    assert_eq!(port_severity(&port(PortState::Failed), "KeyStep (in) · closed: could not be opened"), Some(Severity::Error));
    assert_eq!(port_severity(&port(PortState::Missing), "KeyStep (in) · closed: missing (unplugged?)"), Some(Severity::Error));
    assert_eq!(port_severity(&port(PortState::Open), "KeyStep (in) · open · no data in 12 s"), Some(Severity::Warning));
    // Negative control: an open port with traffic is a plain line.
    assert_eq!(port_severity(&port(PortState::Open), "KeyStep (in) · open · 30 msg/s"), None);
}

pub(super) fn click(app: &mut StudioApp, at: (f32, f32)) {
    let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": at.0, "y": at.1}));
    let _ = crate::control::handle_for_test(app, &egui::Context::default(), &req);
}

pub(super) fn centre(r: [f32; 4]) -> (f32, f32) {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}

fn bar_after(ctx: &egui::Context, app: &mut StudioApp, from: f64) -> FilterBar {
    for i in 0..4 {
        frame(ctx, app, from + f64::from(i) / 60.0);
    }
    app.midi_monitor.filter_bar.clone().expect("the filter bar was drawn")
}

#[test]
fn the_filter_bar_is_the_kit_a_segmented_direction_option_toggles_and_chrome_combos() {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.run("window.midi_monitor", json!({"value": true})).unwrap();
    let ctx = egui::Context::default();
    let bar = bar_after(&ctx, &mut app, 1.0);
    assert_eq!(bar.dir.segments.len(), 3, "In + Out | In | Out");
    assert_eq!(bar.dir.selected, 0);
    assert_eq!(bar.types.len(), 6);
    let labels: Vec<&str> = bar.types.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(labels, ["Notes", "CC", "Pitch/Touch", "Program", "SysEx", "Real-time"]);
    for t in &bar.types {
        assert!(t.on, "{}: every class starts shown", t.text);
        assert_eq!(
            (t.fill, t.ink, t.border),
            (crate::theme::TOKENS.toggle_option_fill, crate::theme::TOKENS.signal, crate::theme::TOKENS.signal),
            "{}: the option look, not a solid signal button",
            t.text
        );
    }
    for combo in [bar.devices, bar.channels] {
        assert_eq!(combo[3] - combo[1], crate::tokens::chrome::CONTROL_HEIGHT, "a chrome combo is the control height: {combo:?}");
    }
    // The behavior is unchanged: a class toggles, the direction picks.
    click(&mut app, centre(bar.types[0].rect));
    let bar = bar_after(&ctx, &mut app, 2.0);
    assert!(!app.ui.midi_monitor.filters.notes && !bar.types[0].on, "Notes toggled off");
    assert!(bar.types[1].on, "and only Notes");
    click(&mut app, centre(bar.dir.segments[2]));
    let bar = bar_after(&ctx, &mut app, 3.0);
    assert_eq!((app.ui.midi_monitor.filters.dir, bar.dir.selected), (DirFilter::Out, 2));
    // Negative control: a click beside the controls changes nothing.
    click(&mut app, (bar.types[5].rect[2] + 300.0, bar.types[5].rect[1] - 40.0));
    let again = bar_after(&ctx, &mut app, 4.0);
    assert_eq!((app.ui.midi_monitor.filters.dir, again.dir.selected, again.types[0].on), (DirFilter::Out, 2, false));
}

/// The dialog layout gate (#735) on the MIDI Monitor, at 1x and 1.5x, with the longest realistic
/// content: very long port names in every state, a caught row in large type with its Dismiss
/// button, a paused view, dropped events and truncated SysEx counts, and a long filter text.
#[test]
fn the_monitor_window_keeps_its_buttons_whole_with_the_longest_content() {
    let layer = crate::layout_gate::window("MIDI Monitor");
    for zoom in crate::layout_gate::SCALES {
        let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        let ctx = egui::Context::default();
        crate::layout_gate::watch(&ctx, layer);
        app.ui.ui_zoom = zoom;
        app.ui.midi_monitor.open = true;
        app.ui.midi_monitor.size = [0.0, 0.0];
        app.ui.midi_monitor.filters.text = "a filter text that is much longer than the box that shows it".into();
        let long = "Very Long Controller Port Name With A Manufacturer And A Model Number ";
        let states = [PortState::Open, PortState::Failed, PortState::Missing];
        let ports: Vec<PortReport> = (0..6u16)
            .map(|i| PortReport {
                state: states[usize::from(i) % 3],
                tracks: Vec::new(),
                dir: if i % 2 == 0 { Dir::In } else { Dir::Out },
                id: i,
                name: format!("{}{i}", long.repeat(2)),
                clock: Some(ClockView { lock: Lock::Acquiring, bpm: Some(1000.0), measuring: true }),
                sensing: true,
            })
            .collect();
        // The longest clock text (installment 3a of the clock follow amendment) on every line.
        app.midi_monitor.port_lines = ports
            .iter()
            .map(|p| format!("{} (in) · open · no data in 12 s · Clock 1000.0 BPM (measuring), Acquiring · Active Sensing present", p.name))
            .collect();
        app.midi_monitor.ports = ports;
        app.midi_monitor.dropped = (123_456_789, 987_654_321);
        app.midi_monitor.sysex_truncated = 4_000_000;
        for _ in 0..40 {
            app.midi_monitor.push(&ev(Dir::In, 0xB0, 74, 55));
        }
        app.midi_monitor.paused_at = Some(0);
        app.midi_monitor.learn = Learn::Armed;
        app.midi_monitor.push(&ev(Dir::In, 0xE0, 127, 127));
        frame(&ctx, &mut app, 1.0);
        for i in 1..6 {
            frame(&ctx, &mut app, 1.0 + f64::from(i) / 60.0);
        }
        assert_eq!(ctx.pixels_per_point(), zoom);
        assert!(matches!(app.midi_monitor.learn, Learn::Caught(_)), "the Dismiss button is drawn");
        crate::layout_gate::assert_clean(&ctx, layer);
    }
}

/// What the window lists, as the report's plain lines would read.
fn listed_lines(s: &State, prefs: &Prefs) -> Vec<String> {
    s.shown(prefs).into_iter().map(line).collect()
}

/// The lines of a report's row section (each carries its hex in brackets), without the hex and
/// host time.
fn report_rows(report: &str) -> Vec<String> {
    report.lines().filter(|l| l.contains("  [")).map(|l| l.split("  [").next().unwrap_or_default().to_string()).collect()
}

/// A sync session's tail: the useful rows, then more sent Clock pulses than the report holds.
fn sync_session() -> State {
    let mut events = vec![
        ev(Dir::Out, 0xF2, 0x10, 0x01),
        ev(Dir::Out, 0xFB, 0, 0),
        MonitorEvent::sysex(Dir::In, 1, 5_000_000_000, 12),
        ev(Dir::In, 0x90, 60, 100),
        ev(Dir::In, 0x80, 60, 0),
    ];
    events.extend((0..300).map(|n| ev(if n % 3 == 0 { Dir::In } else { Dir::Out }, 0xF8, 0, 0)));
    state_with(&events)
}

/// "Copy report" holds what the window lists (issue #733, from a hardware sync session): with
/// "Show clock pulses" off the window hid the Clock pulses, but the report took the last 200 rows
/// as captured, so it was all Clock and the Song Position, Continue, SysEx and notes on screen
/// were missing from it. Pause too: the report holds the frozen view, not what arrived after it.
#[test]
fn the_report_and_copy_hold_what_the_window_lists() {
    let mut s = sync_session();
    let prefs = Prefs::default();
    assert!(!prefs.show_clock && prefs.filters.real_time, "the defaults: clock pulses hidden, Real-time on");
    let listed = listed_lines(&s, &prefs);
    let report = s.report(&prefs);
    assert_eq!(report_rows(&report), listed, "{report}");
    for want in ["Song Position 144", "Continue", "SysEx 12 bytes", "Note On C3 (60) vel 100", "Note Off C3 (60) vel 0"] {
        assert!(report.contains(want), "{want} is listed, so it is in the report: {report}");
    }
    assert!(!report.contains("Clock\n") && !report.lines().any(|l| l.contains("  Clock  [")), "{report}");
    assert_eq!(s.copy_lines(&prefs), listed.join("\n"), "Copy last 100 lines holds the listed rows too");
    // Paused: the newer rows are behind the view and in neither.
    s.paused_at = Some(s.next_seq - 1);
    s.push(&ev(Dir::In, 0x90, 62, 100));
    let frozen = s.report(&prefs);
    assert_eq!(report_rows(&frozen), listed, "the paused report is the frozen view");
    // Shown, the Clock rows are listed and reported; the report keeps the newest 200 listed.
    s.paused_at = None;
    let shown = Prefs { show_clock: true, ..Prefs::default() };
    let listed = listed_lines(&s, &shown);
    assert_eq!(report_rows(&s.report(&shown)), listed[listed.len() - REPORT_LINES..]);
}

/// "Show clock pulses" decides alone whether Clock rows are listed, in both directions and
/// whatever "Real-time" says; "Real-time" covers the other system messages (issue #733: with
/// Real-time on, the checkbox made no difference). Rows captured while the option was on follow
/// it when it is turned off.
#[test]
fn show_clock_pulses_works_with_real_time_on_and_off() {
    let s = state_with(&[ev(Dir::In, 0xFA, 0, 0), ev(Dir::In, 0xF8, 0, 0), ev(Dir::Out, 0xF8, 0, 0), ev(Dir::In, 0x90, 60, 100)]);
    let texts = |real_time: bool, show_clock: bool| -> Vec<String> {
        let prefs = Prefs { show_clock, filters: Filters { real_time, ..Filters::default() }, ..Prefs::default() };
        s.shown(&prefs).iter().map(|r| r.text.clone()).collect()
    };
    let note = "Note On C3 (60) vel 100";
    assert_eq!(texts(true, false), ["Start", note]);
    assert_eq!(texts(true, true), ["Start", "Clock", "Clock", note]);
    assert_eq!(texts(false, true), ["Clock", "Clock", note]);
    assert_eq!(texts(false, false), [note]);
}
