//! Tests for the transport's tempo and meter fields: drag, type, wheel, the meter popup, one undo
//! step per gesture, no document change without a changed value, the grid following the tempo,
//! and what a tempo change does to MIDI clips, audio clips and automation. Driven like a user:
//! synthetic clicks, drags and keys through the control channel's input queue.

use crate::{Services, StudioApp};
use serde_json::{Value, json};
use transit_model::{ClipContent, TrackId};

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    /// X of every vertical bar line the last frame painted in the timeline.
    bar_xs: Vec<f32>,
}

fn mid(r: [f32; 4]) -> (f32, f32) {
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}

impl T {
    fn new() -> T {
        let app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
        let mut t = T { app, ctx: egui::Context::default(), time: 0.0, bar_xs: Vec::new() };
        t.frames(3);
        t
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.time += 1.0 / 60.0;
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 800.0))),
                time: Some(self.time),
                ..Default::default()
            };
            self.app.raw_input_hook(&mut raw);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
            self.bar_xs.clear();
            let color = crate::theme::TOKENS.grid_bar;
            for s in &out.shapes {
                collect_bars(&s.shape, color, &mut self.bar_xs);
            }
        }
    }

    fn input(&mut self, method: &str, p: Value) {
        let (req, _rx) = crate::ControlRequest::new(method, p);
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(30);
    }

    fn click(&mut self, at: (f32, f32)) {
        self.input("ui.click", json!({"x": at.0, "y": at.1}));
    }

    fn double(&mut self, at: (f32, f32)) {
        self.input("ui.click", json!({"x": at.0, "y": at.1, "count": 2}));
    }

    fn key(&mut self, key: &str) {
        self.input("ui.key", json!({"key": key}));
    }

    fn typed(&mut self, text: &str) {
        self.input("ui.text", json!({"text": text}));
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.input("ui.drag", json!({"x": from.0, "y": from.1, "to_x": to.0, "to_y": to.1}));
    }

    fn rect(&self, name: &str) -> (f32, f32) {
        mid(*self.app.arrange.layout.transport.get(name).unwrap_or_else(|| panic!("no transport rect {name}")))
    }

    fn undo_len(&self) -> usize {
        self.app.engine.undo_history().len()
    }

    fn bpm(&self) -> f64 {
        self.app.engine.session().tempo.tempos()[0].bpm
    }

    fn meter(&self) -> (u32, u32) {
        let m = self.app.engine.session().tempo.meters()[0];
        (m.numerator, m.denominator)
    }

    fn doc(&self) -> (bool, u64) {
        (self.app.engine.is_dirty(), self.app.engine.revision)
    }

    fn track(&mut self, p: Value) -> TrackId {
        let t = TrackId(self.app.run("track.new", p).unwrap()["tracks"][0].as_u64().unwrap());
        self.frames(3);
        t
    }
}

fn collect_bars(s: &egui::Shape, color: egui::Color32, out: &mut Vec<f32>) {
    match s {
        egui::Shape::Vec(v) => v.iter().for_each(|s| collect_bars(s, color, out)),
        egui::Shape::LineSegment { points, stroke } if stroke.color == color && (points[0].x - points[1].x).abs() < 0.01 => out.push(points[0].x),
        _ => {}
    }
}

#[test]
fn dragging_the_tempo_changes_it_in_one_undo_step() {
    let mut t = T::new();
    let before = t.undo_len();
    let at = t.rect("tempo");
    // Up 30 points is 10 BPM (3 points per BPM).
    t.drag(at, (at.0, at.1 - 30.0));
    assert!(t.bpm() > 120.0, "dragging up raises the tempo: {}", t.bpm());
    assert_eq!(t.undo_len(), before + 1, "the whole drag is one undo step");
    t.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(t.bpm(), 120.0);
}

#[test]
fn double_click_types_a_tempo_enter_commits_escape_cancels() {
    let mut t = T::new();
    let before = t.undo_len();
    let at = t.rect("tempo");
    t.double(at);
    t.typed("90");
    t.key("Enter");
    assert_eq!(t.bpm(), 90.0);
    assert_eq!(t.undo_len(), before + 1);
    let doc = t.doc();
    t.double(at);
    t.typed("150");
    t.key("Escape");
    assert_eq!(t.bpm(), 90.0, "Escape cancels");
    assert_eq!(t.undo_len(), before + 1);
    assert_eq!(t.doc(), doc);
    t.double(at);
    t.typed("93.456");
    t.key("Enter");
    assert_eq!(t.bpm(), 93.46, "two decimals");
}

#[test]
fn a_click_elsewhere_commits_a_typed_tempo_and_hands_the_keyboard_back() {
    // The one value-field rule (#484): Enter or a click elsewhere commits, Escape cancels.
    let mut t = T::new();
    let before = t.undo_len();
    let at = t.rect("tempo");
    t.double(at);
    t.typed("90");
    t.click((5.0, 790.0));
    assert_eq!(t.bpm(), 90.0, "a click elsewhere commits");
    assert_eq!(t.undo_len(), before + 1);
    assert!(t.app.tempo_ui.edit.is_none(), "the field closed");
    assert!(!t.ctx.egui_wants_keyboard_input(), "the keyboard is the app's again");
}

#[test]
fn a_typed_tempo_outside_20_to_999_clamps() {
    let mut t = T::new();
    let at = t.rect("tempo");
    t.double(at);
    t.typed("5000");
    t.key("Enter");
    assert_eq!(t.bpm(), 999.0);
    t.double(at);
    t.typed("3");
    t.key("Enter");
    assert_eq!(t.bpm(), 20.0);
    t.double(at);
    t.typed("fast");
    t.key("Enter");
    assert_eq!(t.bpm(), 20.0, "text that is not a number changes nothing");
}

#[test]
fn the_wheel_nudges_a_bpm_and_one_gesture_is_one_undo_step() {
    let mut t = T::new();
    let before = t.undo_len();
    let r = egui::Rect::from_center_size(egui::pos2(0.0, 0.0), egui::vec2(10.0, 10.0));
    t.app.wheel_tempo(1.0, false, false, r, 1.0);
    t.app.wheel_tempo(1.0, false, false, r, 1.1);
    assert_eq!(t.bpm(), 122.0);
    t.app.wheel_tempo(-1.0, true, false, r, 1.2);
    assert_eq!(t.bpm(), 121.99, "Shift is 0.01");
    assert_eq!(t.undo_len(), before + 1);
}

fn wheel_rect() -> egui::Rect {
    egui::Rect::from_center_size(egui::pos2(0.0, 0.0), egui::vec2(10.0, 10.0))
}

#[test]
fn the_wheel_steps_are_a_bpm_a_tenth_and_a_hundredth_and_shift_wins() {
    let mut t = T::new();
    let r = wheel_rect();
    t.app.wheel_tempo(1.0, false, false, r, 1.0);
    assert_eq!(t.bpm(), 121.0, "plain is 1 BPM");
    t.app.wheel_tempo(1.0, false, true, r, 1.1);
    assert_eq!(t.bpm(), 121.1, "Ctrl is 0.1");
    t.app.wheel_tempo(1.0, true, false, r, 1.2);
    assert_eq!(t.bpm(), 121.11, "Shift is 0.01");
    t.app.wheel_tempo(1.0, true, true, r, 1.3);
    assert_eq!(t.bpm(), 121.12, "Shift wins over Ctrl");
}

#[test]
fn tenths_stay_clean_over_many_notches_up_and_down() {
    let mut t = T::new();
    let r = wheel_rect();
    for i in 0..205 {
        t.app.wheel_tempo(1.0, false, true, r, 1.0 + f64::from(i) * 0.001);
    }
    assert_eq!(t.bpm(), 140.5, "205 tenths up from 120");
    assert_eq!(format!("{:.2}", t.bpm()), "140.50");
    for i in 0..205 {
        t.app.wheel_tempo(-1.0, false, true, r, 2.0 + f64::from(i) * 0.001);
    }
    assert_eq!(t.bpm(), 120.0, "and back down exactly");
    t.app.wheel_tempo(5.0, false, true, r, 3.0);
    assert_eq!(t.bpm(), 120.5);
}

#[test]
fn one_wheel_gesture_is_one_undo_step_whatever_modifiers_it_mixes() {
    let mut t = T::new();
    let before = t.undo_len();
    let r = wheel_rect();
    t.app.wheel_tempo(1.0, false, false, r, 1.0);
    t.app.wheel_tempo(2.0, false, true, r, 1.1);
    t.app.wheel_tempo(1.0, true, false, r, 1.2);
    t.app.wheel_tempo(-1.0, true, true, r, 1.3);
    assert_eq!(t.bpm(), 121.2);
    assert_eq!(t.undo_len(), before + 1, "plain, Ctrl and Shift nudges merge into one step");
}

#[test]
fn the_tenths_step_clamps_at_the_tempo_limits() {
    let mut t = T::new();
    let r = wheel_rect();
    t.app.set_tempo_at(0, 999.0, None);
    t.app.wheel_tempo(3.0, false, true, r, 1.0);
    assert_eq!(t.bpm(), 999.0);
    t.app.set_tempo_at(0, 20.0, None);
    t.app.wheel_tempo(-3.0, false, true, r, 5.0);
    assert_eq!(t.bpm(), 20.0);
    t.app.wheel_tempo(1.0, false, true, r, 9.0);
    assert_eq!(t.bpm(), 20.1);
}

#[test]
fn opening_the_field_and_committing_the_same_value_leaves_the_document_alone() {
    let mut t = T::new();
    t.frames(3);
    let doc = t.doc();
    let before = t.undo_len();
    let at = t.rect("tempo");
    t.double(at);
    t.key("Enter");
    assert_eq!(t.doc(), doc, "committing the value it already has changes nothing");
    t.double(at);
    t.typed("120");
    t.key("Enter");
    assert_eq!(t.doc(), doc);
    t.drag(at, (at.0, at.1));
    assert_eq!(t.doc(), doc);
    t.click(at);
    assert_eq!(t.doc(), doc, "a click is not an edit");
    let m = t.rect("meter");
    t.click(m);
    t.key("Enter");
    assert_eq!(t.doc(), doc, "committing the meter it already has changes nothing");
    assert_eq!(t.undo_len(), before);
}

/// Closing the window while the tempo field is open, after a save: the save question does not
/// ask, and neither does it after the field commits its unchanged text on a click elsewhere.
#[test]
fn an_open_tempo_field_at_close_after_a_save_does_not_ask() {
    let mut t = T::new();
    t.app.engine.mark_clean();
    let at = t.rect("tempo");
    t.double(at);
    assert!(t.app.tempo_ui.edit.is_some(), "the field is open");
    assert!(!t.app.unsaved_changes(), "an open field is no edit");
    t.click((5.0, 790.0));
    assert!(t.app.tempo_ui.edit.is_none(), "the field closed");
    assert!(!t.app.unsaved_changes(), "its unchanged text committed is no edit");
}

#[test]
fn the_meter_popup_sets_three_four_in_one_undo_step_by_typing_or_buttons() {
    let mut t = T::new();
    let before = t.undo_len();
    let m = t.rect("meter");
    t.click(m);
    assert!(t.app.tempo_ui.meter.is_some(), "a click opens the popup");
    t.typed("3/4");
    t.key("Enter");
    assert_eq!(t.meter(), (3, 4));
    assert_eq!(t.undo_len(), before + 1);
    assert!(t.app.tempo_ui.meter.is_none(), "Enter closes it");
    // Buttons: 6/8 is the numerator up three and /8, set once.
    t.click(m);
    let (dec, inc) = (t.rect("meter_dec"), t.rect("meter_inc"));
    t.click(inc);
    t.click(inc);
    t.click(inc);
    t.click(dec);
    t.click(inc);
    t.click(inc);
    let den8 = t.rect("meter_den_8");
    t.click(den8);
    assert_eq!(t.meter(), (3, 4), "the buttons draft; nothing is set yet");
    let set = t.rect("meter_set");
    t.click(set);
    assert_eq!(t.meter(), (7, 8));
    assert_eq!(t.undo_len(), before + 2);
    // Escape cancels; garbage is refused and the popup stays.
    t.click(m);
    t.typed("9/9");
    t.key("Enter");
    assert_eq!(t.meter(), (7, 8));
    assert!(t.app.tempo_ui.meter.is_some() && t.app.status.contains("not a meter"), "{}", t.app.status);
    t.key("Escape");
    assert!(t.app.tempo_ui.meter.is_none());
    assert_eq!(t.undo_len(), before + 2);
}

#[test]
fn the_grid_redraws_at_the_new_tempo() {
    let mut t = T::new();
    t.app.run("view.zoom_to", json!({"samples_per_px": 400.0})).ok();
    t.frames(3);
    let x0 = t.bar_xs.iter().copied().fold(f32::MAX, f32::min);
    let second = |xs: &[f32]| {
        let mut v = xs.to_vec();
        v.sort_by(f32::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        v[1] - v[0]
    };
    assert!(x0.is_finite() && t.bar_xs.len() > 2, "bar lines: {:?}", t.bar_xs);
    let bar_px = second(&t.bar_xs);
    let at = t.rect("tempo");
    t.double(at);
    t.typed("60");
    t.key("Enter");
    t.frames(3);
    let slow = second(&t.bar_xs);
    assert!((slow / bar_px - 2.0).abs() < 0.05, "half the tempo, bars twice as wide: {bar_px} -> {slow}");
}

#[test]
fn past_a_tempo_change_the_field_edits_that_change_and_says_so() {
    let mut t = T::new();
    t.app.run("event.tempo", json!({"bpm": 100.0, "at": 192_000})).unwrap();
    t.frames(3);
    let g0 = crate::tempo_edit::governing_tempo(&t.app);
    assert_eq!((g0.tick, g0.bpm), (0, 120.0));
    // Put the cursor in bar 4.
    let s = t.app.engine.session();
    let in_bar4 = s.tempo.samples_at_bar_beat(transit_time::BarBeat { bar: 4, beat: 1, tick: 0 }, s.sample_rate);
    t.app.set_cursor(in_bar4, None);
    t.frames(3);
    let g = crate::tempo_edit::governing_tempo(&t.app);
    assert_eq!((g.bar, g.bpm), (3, 100.0), "the event that governs bar 4 is the one at bar 3");
    let before = t.undo_len();
    let at = t.rect("tempo");
    t.double(at);
    t.typed("80");
    t.key("Enter");
    let tempos = t.app.engine.session().tempo.tempos().to_vec();
    assert_eq!(tempos.len(), 2);
    assert_eq!(tempos[0].bpm, 120.0, "bar 1 is untouched");
    assert_eq!(tempos[1].bpm, 80.0);
    assert_eq!(t.undo_len(), before + 1);
}

/// What a tempo change does to existing material: on a ticks-timebase track (instrument tracks
/// by default) the MIDI clip and the automation stay on their bars, so their sample positions
/// follow the new tempo, and the notes are ticks inside the clip; audio on a samples-timebase
/// track (the audio default) keeps its sample placement and plays at its recorded rate.
#[test]
fn a_tempo_change_moves_ticks_material_with_the_bars_and_leaves_samples_audio_in_place() {
    let mut t = T::new();
    let inst = t.track(json!({"kind": "instrument"}));
    let clip = t.app.run("midi.new_clip", json!({"tracks": [inst.0], "start": 96_000, "end": 384_000})).unwrap()["clip"].as_u64().unwrap();
    t.app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 960, "length_ticks": 480})).unwrap();
    let audio = t.track(json!({"kind": "audio"}));
    let dir = transit_test_support::TestDir::new("tempo");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("a.wav");
    std::fs::write(&wav, silent_wav(96_000)).unwrap();
    let plan = transit_engine::io::Recording {
        start: 96_000,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    };
    t.app.place_takes(&plan, vec![(audio, wav)], 192_000, 1);
    t.app.run("automation.write_range", json!({"track": inst.0, "param": "volume", "start": 96_000, "end": 192_000, "value": -6.0})).unwrap();
    t.frames(3);
    let snap = |t: &T| {
        let s = t.app.engine.session();
        let spans = |id: TrackId| s.track(id).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
        let notes = s
            .track(inst)
            .unwrap()
            .clips()
            .iter()
            .find_map(|c| match &c.content {
                ClipContent::Midi { sequence: m } => Some(m.notes.iter().map(|n| (n.start, n.length)).collect::<Vec<_>>()),
                _ => None,
            })
            .unwrap();
        let pts = s.track(inst).unwrap().automation.iter().flat_map(|l| l.points.iter().map(|p| p.at)).collect::<Vec<_>>();
        let note_s = s.tempo.tick_to_samples(960, s.sample_rate);
        (spans(inst), spans(audio), notes, pts, note_s)
    };
    let (m1, a1, n1, p1, ns1) = snap(&t);
    let at = t.rect("tempo");
    t.double(at);
    t.typed("60");
    t.key("Enter");
    let (m2, a2, n2, p2, ns2) = snap(&t);
    assert_eq!(m1, vec![(96_000, 288_000)]);
    assert_eq!(m2, vec![(192_000, 576_000)], "the MIDI clip stays on bars 2 to 4 at half the tempo");
    assert_eq!(a1, a2, "an audio clip keeps its sample placement and length (no time-stretch)");
    assert_eq!(n1, n2, "notes are ticks inside the clip");
    assert_eq!(p2, p1.iter().map(|p| p * 2).collect::<Vec<_>>(), "automation on the instrument track stays on its bars");
    assert_eq!(ns2, ns1 * 2, "so the same note sounds later in the song at half the tempo");
    let _ = std::fs::remove_dir_all(dir);
}

/// The timeline is locked on musical time (the maintainer, 2026-12-17): a tempo change leaves every
/// bar line where it was drawn (only zoom and scroll move them), and an unstretched audio clip
/// keeps its start on its bar while its length in bars follows the tempo. A one-bar clip saved at
/// 120 at bar 2, on an audio track of each timebase; the session's tempo set to 150 by hand: the
/// clip should start on bar 2 and span 1.25 bars, drawn on bar 2's line, 1.25 drawn bars wide, and
/// the bar lines should be drawn where they were. Every departure is collected and reported.
#[test]
#[ignore = "known defect on main: a tempo change redraws the bar grid (zoom is samples per pixel), and an audio clip on a samples-timebase track (the audio default) keeps its sample start, off its bar"]
fn a_tempo_change_by_hand_keeps_the_bar_grid_and_an_audio_clips_start_on_its_bar() {
    let mut t = T::new();
    t.app.run("view.zoom_to", json!({"samples_per_px": 400.0})).ok();
    let bar: i64 = 96_000;
    let mut clips = Vec::new();
    for (name, ticks) in [("Samples", false), ("Ticks", true)] {
        let track = t.track(json!({"kind": "audio", "format": "mono", "name": name}));
        if ticks {
            t.app.run("track.timebase", json!({"tracks": [track.0], "ticks": true})).unwrap();
        }
        let s = t.app.engine.session_mut();
        let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; bar as usize]] };
        let src = transit_engine::io::add_source(s, name, buf, None, transit_audio_io::FileFormat::Wav);
        let id = s.new_clip_id();
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::audio(id, name, src, 0, bar, bar));
        clips.push((name, id));
    }
    t.frames(3);
    let lines = |t: &T| {
        let mut v = t.bar_xs.clone();
        v.sort_by(f32::total_cmp);
        v.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        v
    };
    let grid_before = lines(&t);
    assert!(grid_before.len() > 3, "bar lines: {grid_before:?}");
    t.app.set_tempo_at(0, 150.0, None);
    t.frames(3);
    let grid_after = lines(&t);
    let mut departures = Vec::new();
    if grid_after != grid_before {
        departures.push(format!("the bar lines moved: {grid_before:?} -> {grid_after:?}"));
    }
    let bar_px = grid_after[2] - grid_after[1];
    let s = t.app.engine.session();
    let bar_ticks = 4.0 * transit_time::TICKS_PER_QUARTER as f64;
    for (name, id) in clips {
        let c = s.find_clip(id).unwrap().1;
        let in_bars = |x: i64| s.tempo.samples_to_ticks_f(x, s.sample_rate) / bar_ticks;
        let (start, len) = (in_bars(c.start), in_bars(c.end()) - in_bars(c.start));
        if (start - 1.0).abs() > 1e-6 {
            departures.push(format!("{name}: the clip starts at bar {:.4}, not on bar 2", start + 1.0));
        }
        if (len - 1.25).abs() > 1e-6 {
            departures.push(format!("{name}: the clip spans {len:.4} bars, not 1.25"));
        }
        let r = t.app.arrange.layout.clips.iter().find(|r| r.id == id.0).unwrap().rect;
        if !grid_after.iter().any(|x| (x - r[0]).abs() <= 1.0) {
            departures.push(format!("{name}: drawn from x {} on no bar line {grid_after:?}", r[0]));
        }
        let drawn = (r[2] - r[0]) / bar_px;
        if (drawn - 1.25).abs() > 0.01 {
            departures.push(format!("{name}: drawn {drawn:.4} drawn bars wide, not 1.25"));
        }
    }
    assert!(departures.is_empty(), "{departures:#?}");
}

fn silent_wav(frames: u32) -> Vec<u8> {
    let data = frames * 2;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + data).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(48_000u32.to_le_bytes());
    b.extend(96_000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(data.to_le_bytes());
    b.extend((0..frames).flat_map(|i| (((i % 200) as i16 - 100) * 100).to_le_bytes()));
    b
}

/// Press on `at`, move through `path` a frame at a time, release.
fn drag_path(t: &mut T, at: (f32, f32), path: &[(f32, f32)]) {
    use egui::{Event, PointerButton, pos2};
    let m = egui::Modifiers::NONE;
    let a = pos2(at.0, at.1);
    t.app.synthetic.push(Event::PointerMoved(a));
    t.app.synthetic.push(Event::PointerButton { pos: a, button: PointerButton::Primary, pressed: true, modifiers: m });
    t.frames(3);
    for p in path {
        t.app.synthetic.push(Event::PointerMoved(pos2(p.0, p.1)));
        t.frames(3);
    }
    let end = path.last().map_or(a, |p| pos2(p.0, p.1));
    t.app.synthetic.push(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: m });
    t.frames(5);
}

#[test]
fn a_drag_that_ends_where_it_began_leaves_no_undo_step() {
    let mut t = T::new();
    let doc = t.doc();
    let at = t.rect("tempo");
    drag_path(&mut t, at, &[(at.0, at.1 - 15.0), (at.0, at.1 - 30.0), (at.0, at.1 - 15.0), (at.0, at.1)]);
    assert_eq!(t.bpm(), 120.0);
    assert_eq!(t.undo_len(), 0, "120 -> 130 -> 120 is no edit");
    assert!(!t.doc().0, "and the document is clean: {:?} from {doc:?}", t.doc());
    // A drag that does end elsewhere is still one step.
    drag_path(&mut t, at, &[(at.0, at.1 - 15.0), (at.0, at.1 - 30.0)]);
    assert!(t.bpm() > 120.0);
    assert_eq!(t.undo_len(), 1);
}

#[test]
fn a_field_opened_before_a_tempo_change_edits_the_event_it_opened_on() {
    let mut t = T::new();
    t.app.run("event.tempo", json!({"bpm": 100.0, "at": 192_000})).unwrap();
    t.frames(3);
    let at = t.rect("tempo");
    t.double(at);
    assert!(t.app.tempo_ui.edit.is_some());
    // Playback crosses into bar 4 while the field is open.
    let s = t.app.engine.session();
    t.app.set_cursor(s.tempo.samples_at_bar_beat(transit_time::BarBeat { bar: 4, beat: 1, tick: 0 }, s.sample_rate), None);
    t.frames(3);
    assert_eq!(crate::tempo_edit::governing_tempo(&t.app).bpm, 100.0);
    t.typed("90");
    t.key("Enter");
    let tempos = t.app.engine.session().tempo.tempos().to_vec();
    assert_eq!((tempos[0].bpm, tempos[1].bpm), (90.0, 100.0), "the event under the playhead when it opened is the one edited");
}

#[test]
fn a_popup_opened_before_a_meter_change_edits_the_event_it_opened_on() {
    let mut t = T::new();
    t.app.run("event.meter", json!({"numerator": 6, "denominator": 8, "at": 192_000})).unwrap();
    t.frames(3);
    let m = t.rect("meter");
    t.click(m);
    let s = t.app.engine.session();
    t.app.set_cursor(s.tempo.samples_at_bar_beat(transit_time::BarBeat { bar: 4, beat: 1, tick: 0 }, s.sample_rate), None);
    t.frames(3);
    t.typed("3/4");
    t.key("Enter");
    let meters = t.app.engine.session().tempo.meters().to_vec();
    assert_eq!(((meters[0].numerator, meters[0].denominator), (meters[1].numerator, meters[1].denominator)), ((3, 4), (6, 8)));
}

#[test]
fn a_mid_song_meter_edit_changes_that_meter_and_later_ones_keep_their_bars() {
    let mut t = T::new();
    // 4/4 from bar 1, 6/8 from bar 3, 5/4 from bar 5.
    t.app.run("event.meter", json!({"numerator": 6, "denominator": 8, "at": 192_000})).unwrap();
    t.app.run("event.meter", json!({"numerator": 5, "denominator": 4, "at": 384_000})).unwrap();
    let bars = |t: &T| {
        let s = t.app.engine.session();
        s.tempo.meters().iter().map(|m| (s.tempo.bar_beat_at_tick(m.tick).bar, m.numerator, m.denominator)).collect::<Vec<_>>()
    };
    assert_eq!(bars(&t), [(1, 4, 4), (3, 6, 8), (5, 5, 4)]);
    // The playhead in bar 3: the popup edits the 6/8 event.
    let s = t.app.engine.session();
    t.app.set_cursor(s.tempo.samples_at_bar_beat(transit_time::BarBeat { bar: 3, beat: 2, tick: 0 }, s.sample_rate), None);
    t.frames(3);
    let before = t.undo_len();
    let m = t.rect("meter");
    t.click(m);
    t.typed("3/4");
    t.key("Enter");
    assert_eq!(bars(&t), [(1, 4, 4), (3, 3, 4), (5, 5, 4)], "the edited event stays at bar 3 and the later one at bar 5");
    assert_eq!(t.undo_len(), before + 1);
}

/// #778: a tempo outside the field's 20..999 (an imported 10 BPM; the engine takes 5..1000) used to
/// be clamped to 20 by an unchanged Enter. The field's own text, committed as it is, writes nothing.
#[test]
fn a_tempo_below_the_fields_range_survives_an_unchanged_enter_or_click_elsewhere() {
    let mut t = T::new();
    t.app.run("event.tempo", json!({"bpm": 10.0, "at": 0})).unwrap();
    t.frames(3);
    let (doc, before) = (t.doc(), t.undo_len());
    let at = t.rect("tempo");
    t.double(at);
    let opened = t.app.tempo_ui.edit.as_ref().map(|e| e.text.clone());
    t.key("Enter");
    assert_eq!(t.bpm(), 10.0, "the tempo after an unchanged Enter");
    t.double(at);
    t.click((5.0, 790.0));
    assert_eq!(t.bpm(), 10.0, "the tempo after an unchanged click elsewhere");
    assert!(t.app.tempo_ui.edit.is_none(), "the field closed");
    assert_eq!((t.doc(), t.undo_len()), (doc, before), "no document change, no undo step");
    assert_eq!(opened.as_deref(), Some("10.00"));
}

/// #778: the field opens on the stored tempo written exactly (the display rounds to hundredths);
/// committed as it is it writes nothing, and a typed tempo still commits once.
#[test]
fn a_tempo_with_three_decimals_opens_exactly_and_a_typed_tempo_commits_once() {
    use crate::tempo_edit::edit_text_bpm;
    assert_eq!((edit_text_bpm(120.0), edit_text_bpm(93.5), edit_text_bpm(93.456)), ("120.00".into(), "93.50".into(), "93.456".into()));
    let mut t = T::new();
    t.app.run("event.tempo", json!({"bpm": 93.456, "at": 0})).unwrap();
    t.frames(3);
    let (doc, before) = (t.doc(), t.undo_len());
    let at = t.rect("tempo");
    t.double(at);
    assert_eq!(t.app.tempo_ui.edit.as_ref().map(|e| e.text.as_str()), Some("93.456"));
    t.key("Enter");
    assert_eq!((t.bpm().to_bits(), t.doc(), t.undo_len()), (93.456f64.to_bits(), doc, before), "an unchanged Enter writes nothing");
    t.double(at);
    t.typed("100");
    t.key("Enter");
    assert_eq!((t.bpm(), t.undo_len()), (100.0, before + 1), "a typed tempo commits once");
}

#[test]
fn ctrl_drag_steps_the_tempo_by_a_tenth_of_a_bpm() {
    use egui::{Event, Modifiers, PointerButton, pos2};
    let mut t = T::new();
    let at = t.rect("tempo");
    let (a, b) = (pos2(at.0, at.1), pos2(at.0, at.1 - 15.0));
    let m = Modifiers::CTRL;
    t.app.synthetic.push(Event::PointerMoved(a));
    t.app.synthetic.push(Event::PointerButton { pos: a, button: PointerButton::Primary, pressed: true, modifiers: m });
    t.frames(3);
    t.app.synthetic.push(Event::PointerMoved(b));
    t.frames(3);
    t.app.synthetic.push(Event::PointerButton { pos: b, button: PointerButton::Primary, pressed: false, modifiers: m });
    t.frames(5);
    // A third of a point per step of 0.1 BPM: 15 points up is 0.5 BPM (a plain drag gives 5).
    assert_eq!(t.bpm(), 120.5, "a Ctrl drag of 15 points up moves half a BPM");
    assert_eq!(t.undo_len(), 1, "one undo step");
}

#[test]
fn the_tooltip_names_the_tenths_modifier_for_the_platform() {
    let win = crate::tempo_edit::tempo_tip("Tempo", false);
    let mac = crate::tempo_edit::tempo_tip("Tempo", true);
    assert!(win.contains("Ctrl for tenths") && !win.contains("Cmd"), "{win}");
    assert!(mac.contains("Cmd for tenths") && !mac.contains("Ctrl"), "{mac}");
}

/// #778 sweep: a typed tempo is stored as the field reads it (hundredths, 20..999: the field rounds
/// on purpose, as its drag and wheel do) and the field reopens on what was stored, so typing a
/// tempo the field can hold reopens on it.
#[test]
fn a_typed_tempo_reopens_on_what_was_stored() {
    let cases: [(&str, f64, &str); 9] = [
        ("100", 100.0, "100.00"),
        ("93.5", 93.5, "93.50"),
        ("140.25", 140.25, "140.25"),
        ("87.33", 87.33, "87.33"),
        ("60 BPM", 60.0, "60.00"),
        ("93.456", 93.46, "93.46"),
        ("20", 20.0, "20.00"),
        ("999", 999.0, "999.00"),
        ("1000", 999.0, "999.00"),
    ];
    let mut t = T::new();
    let at = t.rect("tempo");
    for (text, stored, reopened) in cases {
        t.double(at);
        t.typed(text);
        t.key("Enter");
        assert_eq!(t.bpm().to_bits(), stored.to_bits(), "{text:?} is stored as {}", t.bpm());
        t.double(at);
        assert_eq!(t.app.tempo_ui.edit.as_ref().map(|e| e.text.clone()).as_deref(), Some(reopened), "{text:?} reopens");
        t.key("Escape");
        assert!(t.app.tempo_ui.edit.is_none());
    }
}

/// A tempo whose exact text does not fit the field (an imported 93.4567891234) opens on the
/// display's hundredths with the exact tempo as the tooltip; opening and leaving it writes nothing
/// (the maintainer's decision, 2026-12-10).
#[test]
fn a_long_exact_tempo_opens_on_its_hundredths_and_writes_nothing() {
    for ppp in [1.0f32, 1.5] {
        let mut t = T::new();
        t.ctx.set_pixels_per_point(ppp);
        t.app.run("event.tempo", json!({"bpm": 93.456_789_123_4, "at": 0})).unwrap();
        t.frames(3);
        let (bits, doc, undo) = (t.bpm().to_bits(), t.doc(), t.undo_len());
        let at = t.rect("tempo");
        for how in ["Enter", "click"] {
            t.double(at);
            let e = t.app.tempo_ui.edit.clone().expect("the field opens");
            assert_eq!(e.text, "93.46", "{ppp}");
            assert_eq!(e.exact.as_deref(), Some("93.4567891234"), "{ppp}: the exact tempo is the tooltip");
            let font = crate::theme::mono(&t.ctx, 13.0);
            let need = crate::widgets::value_typing::text_width(&t.ctx, &e.text, font);
            assert!(need <= 92.0, "{ppp}: {} needs {need}", e.text);
            if how == "Enter" {
                t.key("Enter");
            } else {
                t.click((5.0, 790.0));
            }
            assert!(t.app.tempo_ui.edit.is_none(), "{ppp} {how}: closed");
            assert_eq!((t.bpm().to_bits(), t.doc(), t.undo_len()), (bits, doc, undo), "{ppp} {how}: nothing written");
        }
    }
}
