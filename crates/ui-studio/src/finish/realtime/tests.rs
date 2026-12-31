//! File > Bounce in real time (ADR 0027) with the Player's render faked: the question's three
//! choices, the refusals shown before starting, the spec handed to the Player, the progress
//! window's "bar N of M" and Cancel, the transport refusal, and the outcome on the status line.

use super::{CANCELLED, FakeRender, REFUSED_TRANSPORT};
use crate::{Services, StudioApp};
use serde_json::json;
use transit_model::TrackId;
use transit_playback::realtime_render::{RealtimeError, Rendered};

struct T {
    app: StudioApp,
    ctx: egui::Context,
    time: f64,
    track: TrackId,
    dir: transit_test_support::TestDir,
}

impl T {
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
        }
    }

    fn click(&mut self, r: [f32; 4]) {
        assert_ne!(r, [0.0; 4], "nothing to click");
        let (req, _rx) = crate::ControlRequest::new("ui.click", json!({"x": (r[0] + r[2]) / 2.0, "y": (r[1] + r[3]) / 2.0}));
        let ctx = egui::Context::default();
        let _ = crate::control::handle_for_test(&mut self.app, &ctx, &req);
        self.frames(6);
    }

    fn fake(&mut self) -> &mut FakeRender {
        self.app.finish.realtime.fake.as_mut().unwrap()
    }

    /// Open File > Bounce for the whole song to `mix.wav` and ask: the External Instrument question.
    fn ask(&mut self) {
        self.app.open_bounce();
        let path = self.dir.join("mix.wav").to_string_lossy().into_owned();
        if let Some(f) = &mut self.app.finish.bounce_form {
            f.path = path;
            f.range = crate::finish::BounceRange::Whole;
        }
        assert!(self.app.start_bounce().is_err(), "the question comes first");
        self.frames(3);
    }
}

/// A Model D track (MIDI to "MODEL D", return In 1, 20 ms set by hand) with a two-bar clip and a
/// faked real-time render.
fn rig() -> T {
    let mut app = StudioApp::new(transit_engine::Engine::default(), None, Services::default());
    app.engine.set_io_map(transit_model::IoMap::for_device("ASIO", "Focusrite USB ASIO", 2, 2));
    let r = app.run("track.new", json!({"kind": "instrument", "name": "Model D"})).unwrap();
    let track = TrackId(r["tracks"][0].as_u64().unwrap());
    app.run("instrument.external", json!({"track": track.0, "port": {"backend": "winmm", "name": "MODEL D"}, "return": "In 1", "manual_ms": 20.0}))
        .unwrap();
    // Two bars at 120 bpm, 4/4.
    app.run("midi.new_clip", json!({"tracks": [track.0], "start": 0, "end": 192_000})).unwrap();
    app.finish.realtime.fake = Some(FakeRender::default());
    let dir = transit_test_support::TestDir::new("rt-ui");
    std::fs::create_dir_all(&dir).unwrap();
    let mut t = T { app, ctx: egui::Context::default(), time: 0.0, track, dir };
    t.frames(3);
    t
}

#[test]
fn render_in_real_time_runs_shows_bars_and_cancel_releases() {
    let mut t = rig();
    t.ask();
    assert_eq!(t.app.finish.realtime_blocker, None, "nothing stands in the way");
    t.click(t.app.finish.realtime_button);
    assert!(t.app.finish.external_question.is_none());
    let spec = t.fake().started.last().cloned().expect("the Player was asked to render");
    assert_eq!((spec.start, spec.len, spec.main_channels), (0, 192_000, 2));
    assert_eq!(spec.stems.len(), 1);
    assert_eq!((spec.stems[0].track, spec.stems[0].channels.as_slice(), spec.stems[0].latency), (t.track, &[0u16][..], 960));
    assert_eq!(spec.preroll, 960, "the pre-roll is max(C, one block)");
    t.frames(2);
    let of = 2;
    assert_eq!(t.app.realtime_progress().map(|p| (p.0, p.1)), Some((1, of)), "bar 1 of {of}");
    t.fake().done = 191_999;
    t.frames(2);
    assert_eq!(t.app.realtime_progress().map(|p| (p.0, p.1)), Some((of, of)), "the last bar");
    assert_eq!(super::progress_text(2, 3), "Rendering in real time\u{2026} bar 2 of 3");
    // The transport is the render's while it plays.
    assert_eq!(t.app.run("transport.play", json!({})).unwrap_err(), REFUSED_TRANSPORT);
    assert!(t.app.run("session.new", json!({})).is_err(), "a session-replacing command waits for the render");
    let cancel = t.app.finish.cancel;
    t.click(cancel);
    assert_eq!(t.fake().cancelled, 1);
    assert!(t.app.finish.realtime.running.is_none());
    assert_eq!(t.app.status, CANCELLED);
    assert!(t.app.dialog.is_none());
}

#[test]
fn a_finished_or_failed_render_is_said_on_the_status_line() {
    let mut t = rig();
    t.ask();
    t.app.finish.bounce_form.as_mut().unwrap().realtime_stems = true;
    t.click(t.app.finish.realtime_button);
    let running = t.app.finish.realtime.running.clone().unwrap();
    assert!(running.stems[0].ends_with("mix - Model D.wav"), "{:?}", running.stems);
    t.fake().result = Some(Ok(Rendered { frames: 192_000, latency: 960, peak: 0.5 }));
    t.frames(3);
    assert!(t.app.finish.realtime.running.is_none());
    assert!(t.app.status.starts_with("Rendered in real time to ") && t.app.status.contains("and 1 stem"), "{}", t.app.status);
    assert_eq!(t.app.finish.layout.last_bounce.as_ref().unwrap()["realtime"], json!(true));
    // A failure says why and writes nothing.
    t.ask();
    t.click(t.app.finish.realtime_button);
    t.fake().result = Some(Err(RealtimeError::Overrun { blocks: 1 }));
    t.frames(3);
    assert_eq!(t.app.status, "Render failed: the file writer fell behind and 1 block of audio was dropped. Nothing was written: render again.");
    assert!(t.app.finish.realtime.running.is_none());
}

/// A finished render in which a plug-in was taken out says so with its result, in the words an
/// offline export's report uses: the track, the plug-in by its name and its slot, what happened,
/// where, and that the track is silent from there on. The bounce it leaves carries the entries.
/// A render that reports nothing says nothing more.
#[test]
fn a_finished_render_says_which_plugin_silenced_which_track_and_where() {
    use transit_mix::{Contained, ContainedCause};
    use transit_playback::realtime_render::SilencedTrack;
    let mut t = rig();
    let keys = transit_model::TrackId(t.app.run("track.new", json!({"kind": "audio", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
    let pad = transit_model::TrackId(t.app.run("track.new", json!({"kind": "audio", "name": "Pad"})).unwrap()["tracks"][0].as_u64().unwrap());
    t.app.engine.session_mut().track_mut(keys).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
    t.app.engine.session_mut().track_mut(pad).unwrap().mixer.inserts[2] = Some(transit_model::Insert::new("plate_reverb"));
    let (gain, reverb) = (transit_dsp::plugin_info("gain").unwrap().name, transit_dsp::plugin_info("plate_reverb").unwrap().name);
    let done = Rendered { frames: 192_000, latency: 960, peak: 0.5 };
    t.ask();
    t.click(t.app.finish.realtime_button);
    t.fake().silenced = vec![
        SilencedTrack { track: keys, by: Contained { slot: 0, cause: ContainedCause::Invalid, at: Some(72_000) } },
        SilencedTrack { track: pad, by: Contained { slot: 2, cause: ContainedCause::Input, at: Some(3 * 48_000 + 24) } },
    ];
    t.fake().result = Some(Ok(done));
    t.frames(3);
    let said = t.app.status.to_string();
    let entries = [
        format!("Keys: {gain} (insert 1) put out invalid audio at 0:01.500; the track is silent from there on."),
        format!("Pad: {reverb} (insert 3) was fed invalid or far too loud audio at 0:03.000; the track is silent from there on."),
    ];
    assert!(said.starts_with("Rendered in real time to "), "{said}");
    assert!(said.ends_with(&format!("dBFS). {} {}", entries[0], entries[1])), "{said}");
    assert_eq!(t.app.finish.layout.last_bounce.as_ref().unwrap()["plugin_issues"], json!(entries));

    // The next render reports nothing: nothing of the last one is said again.
    t.ask();
    t.click(t.app.finish.realtime_button);
    t.fake().result = Some(Ok(done));
    t.frames(3);
    let said = t.app.status.to_string();
    assert!(said.starts_with("Rendered in real time to ") && said.ends_with("dBFS)."), "{said}");
    assert!(t.app.finish.layout.last_bounce.as_ref().unwrap().get("plugin_issues").is_none());
}

/// ADR 0027 decision 2: every refusal is shown in the question before starting, the button is off,
/// and "Render without hardware (offline, faster)" stays.
#[test]
fn each_refusal_is_shown_before_starting() {
    let mut t = rig();
    let blocked = |t: &mut T| {
        t.ask();
        let why = t.app.finish.realtime_blocker.clone().expect("a reason");
        let _ = t.app.bounce_in_realtime();
        assert!(t.app.finish.realtime.running.is_none() && t.fake().started.is_empty(), "{why}: nothing started");
        t.app.cancel_bounce();
        why
    };
    t.fake().no_device = true;
    assert_eq!(blocked(&mut t), "No audio device");
    t.fake().no_device = false;
    t.fake().output_only = true;
    assert_eq!(blocked(&mut t), "Needs a duplex device");
    t.fake().output_only = false;
    t.fake().measuring = true;
    assert_eq!(blocked(&mut t), "A measurement is running: wait for it or cancel it.");
    t.fake().measuring = false;
    crate::host::testing::set_guard_playing(&mut t.app, true);
    assert_eq!(blocked(&mut t), "Stop the transport to render in real time.");
    crate::host::testing::set_guard_playing(&mut t.app, false);
    t.app.run("instrument.external", json!({"track": t.track.0, "manual_ms": null})).unwrap();
    assert_eq!(blocked(&mut t), "Model D is not measured: measure it, or render uncompensated (its notes land late by the round trip)");
    // Accepting "uncompensated" lifts it.
    t.ask();
    t.app.finish.bounce_form.as_mut().unwrap().uncompensated = true;
    t.frames(2);
    assert_eq!(t.app.finish.realtime_blocker, None);
    t.app.bounce_in_realtime().unwrap();
    assert_eq!(t.fake().started.last().unwrap().stems[0].latency, 0, "uncompensated: C is 0");
    t.app.cancel_bounce();
    t.fake().started.clear();
    t.app.run("instrument.external", json!({"track": t.track.0, "return": ""})).unwrap();
    assert_eq!(blocked(&mut t), "Choose the return input of Model D");
    t.app.run("instrument.external", json!({"track": t.track.0, "return": "In 9"})).unwrap();
    assert_eq!(blocked(&mut t), "Return In 9 of Model D is not on this interface");
    // The offline alternative is still there.
    t.ask();
    let without = t.app.finish.external_buttons.0;
    t.click(without);
    assert!(t.fake().started.is_empty(), "offline: the Player was not asked");
    assert!(t.app.status.contains("Left out: Model D") || t.app.status.starts_with("Exported to"), "{}", t.app.status);
}

/// All MIDI Notes Off during a render cancels it (release, no file) instead of letting it finish
/// with the notes cut off; the other transport commands are refused while it plays.
#[test]
fn all_notes_off_cancels_the_render_and_transport_moves_are_refused() {
    let mut t = rig();
    t.ask();
    t.click(t.app.finish.realtime_button);
    assert!(t.app.finish.realtime.running.is_some());
    for id in ["transport.pause", "transport.rewind", "transport.fast_forward", "transport.go_to_end", "transport.loop"] {
        assert_eq!(t.app.run(id, json!({})).unwrap_err(), REFUSED_TRANSPORT, "{id}");
    }
    assert!(t.app.finish.realtime.running.is_some(), "a refused command leaves the render running");
    t.app.run("event.all_notes_off", json!({})).unwrap();
    assert_eq!(t.fake().cancelled, 1, "the Player's render was cancelled");
    assert!(t.app.finish.realtime.running.is_none());
    assert_eq!(t.app.finish.realtime.ended.as_deref(), Some(super::CANCELLED_PANIC));
    t.frames(3);
    assert!(t.app.dialog.is_none());
}

/// A render from the pre-count zone (ADR 0052): the Whole range starts at the session start, and
/// "bar N of M" counts the zone's bars with the ruler's numbering (bar -1 and 0 are the first two).
#[test]
fn a_render_from_the_pre_count_zone_counts_its_bars() {
    const BAR: i64 = 96_000;
    let mut s = transit_model::Session::default();
    let t = s.add_track(transit_model::TrackKind::Midi, transit_model::ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    assert!(transit_engine::edit::place_clip(&mut s, t, transit_model::Clip::midi(id, "m", -2 * BAR, 3 * BAR, Default::default())));
    let mut app = StudioApp::new(transit_engine::Engine::new(s), None, Services::default());
    app.open_bounce();
    let mut f = app.finish.bounce_form.clone().unwrap();
    f.range = crate::finish::BounceRange::Whole;
    assert_eq!(app.form_range(&f), Some((-2 * BAR, BAR)), "the whole song from the session start");
    app.finish.realtime.fake = Some(FakeRender::default());
    app.finish.realtime.running = Some(super::Rendering {
        path: "mix.wav".into(),
        stems: Vec::new(),
        range: transit_time::Range::new(-2 * BAR, BAR),
        tracks: Vec::new(),
        uncompensated: Vec::new(),
        sample_rate: transit_time::SampleRate::default(),
    });
    // Bars -1, 0 and 1: the last sample (BAR - 1) is in bar 1, so the range covers three bars.
    let s = app.engine.session();
    assert_eq!(s.tempo.bar_beat_at(-2 * BAR, s.sample_rate).bar, -1, "the render starts in bar -1");
    let of = 3;
    assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((1, of)), "bar -1 is the first");
    app.finish.realtime.fake.as_mut().unwrap().done = 144_000;
    assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((2, of)), "bar 0 is the second");
    app.finish.realtime.running = None;
}

/// "bar N of M" counts the bars the range covers (ADR 0027): a range ending on a bar line (two
/// bars, 0 to 192 000 at 120 bpm) reads "of 2", not "of 3", because its last sample is still in
/// bar 2; a range ending inside a bar counts that bar.
#[test]
fn progress_counts_the_bars_the_range_covers() {
    const BAR: i64 = 96_000;
    let mut app = StudioApp::new(transit_engine::Engine::new(transit_model::Session::default()), None, Services::default());
    app.finish.realtime.fake = Some(FakeRender::default());
    for (end, bars) in [(2 * BAR, 2), (BAR, 1), (3 * BAR / 2, 2)] {
        app.finish.realtime.running = Some(super::Rendering {
            path: "mix.wav".into(),
            stems: Vec::new(),
            range: transit_time::Range::new(0, end),
            tracks: Vec::new(),
            uncompensated: Vec::new(),
            sample_rate: transit_time::SampleRate::default(),
        });
        assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((1, bars)), "a range 0 to {end} covers {bars} bars");
    }
    app.finish.realtime.running = None;
}

/// At tempos whose bar lines fall between samples, nearest-tick rounding keeps a bar-line start
/// in that bar. The exclusive end is treated as the last bar only when it is not itself a bar line.
#[test]
fn progress_keeps_barline_boundaries_at_133_bpm() {
    let mut session = transit_model::Session::default();
    session.tempo.set_tempo(0, 133.0).unwrap();
    let start_tick = session.tempo.bar_start_tick(3);
    let current_tick = session.tempo.bar_start_tick(4);
    let end_tick = session.tempo.bar_start_tick(5);
    let start = session.tempo.tick_to_samples(start_tick, session.sample_rate);
    let current = session.tempo.tick_to_samples(current_tick, session.sample_rate);
    let end = session.tempo.tick_to_samples(end_tick, session.sample_rate);
    assert_eq!(session.tempo.bar_beat_at(start, session.sample_rate).bar, 3);
    assert_eq!(
        session.tempo.bar_beat_at(end - 1, session.sample_rate),
        session.tempo.bar_beat_at(end, session.sample_rate),
        "the preceding sample also rounds to the bar line"
    );
    assert_eq!(session.tempo.bar_beat_at(end, session.sample_rate).bar, 5);
    assert_eq!(session.tempo.bar_beat_at(end + 1, session.sample_rate).bar, 5, "the next sample still rounds to the bar line");

    let mut app = StudioApp::new(transit_engine::Engine::new(session), None, Services::default());
    app.finish.realtime.fake = Some(FakeRender::default());
    app.finish.realtime.running = Some(super::Rendering {
        path: "mix.wav".into(),
        stems: Vec::new(),
        range: transit_time::Range::new(start, end),
        tracks: Vec::new(),
        uncompensated: Vec::new(),
        sample_rate: transit_time::SampleRate::default(),
    });
    assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((1, 2)), "the start is bar 3 of 2");
    app.finish.realtime.fake.as_mut().unwrap().done = u64::try_from(current - start).unwrap();
    assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((2, 2)), "the current position is bar 4 of 2");
    app.finish.realtime.running.as_mut().unwrap().range.end -= 1;
    app.finish.realtime.fake.as_mut().unwrap().done = 0;
    assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((1, 2)), "one sample before the bar line excludes bar 5");
    app.finish.realtime.running.as_mut().unwrap().range.end = end;
    app.finish.realtime.running.as_mut().unwrap().range.end += 1;
    assert_eq!(app.realtime_progress().map(|p| (p.0, p.1)), Some((1, 3)), "one sample past the bar line includes bar 5");
}

/// #864: with EXT on, a real-time render is refused up front, the transport stopped or not, and
/// the question says why before anything starts. With EXT off the render starts.
#[test]
fn ext_on_refuses_a_realtime_render_while_stopped() {
    let mut t = rig();
    let port = transit_model::midi_sync::SyncPort { backend: "winmm".into(), name: "Drum".into(), ordinal: 0, id: "drum".into() };
    let mode = transit_model::midi_sync::SyncMode::TransportAndClock;
    t.app.ui.midi_sync.transact(&[transit_model::midi_sync::SyncChange::InputMode { port, mode }], true).unwrap();
    t.app.ui.midi_sync.set_following(Some(true), true).unwrap();
    assert!(t.app.ui.midi_sync.effective_source().is_some(), "EXT is on");
    t.ask();
    assert_eq!(t.app.finish.realtime_blocker.as_deref(), Some(crate::midi_sync::follow::RENDER_REFUSED));
    assert!(t.app.bounce_in_realtime().is_err());
    assert!(t.fake().started.is_empty(), "nothing started");
    t.app.cancel_bounce();
    // EXT off: the render starts again.
    t.app.ui.midi_sync.set_following(Some(false), true).unwrap();
    t.ask();
    assert_eq!(t.app.finish.realtime_blocker, None);
    t.app.run("instrument.external", json!({"track": t.track.0, "manual_ms": 20.0})).unwrap();
    t.app.bounce_in_realtime().unwrap();
    assert_eq!(t.fake().started.len(), 1);
}
