//! ADR 0062 slice S2d on the scripted native ASIO driver (`asio_rig`): a driver reset handled as V3
//! feeds no fault (R13); the clock wait of an audio pass shows "Record pending" (B1); and recorded
//! audio across the Stop that ends a pass, and across a take-safe locate with deferred commands and
//! an edit in between, pinned with the values the base the slice changes produces for the same
//! script; a Play from a position after the latch (ignored since S2e, D2: the take keeps its
//! samples); and a clock wait behind queued playback, which ends at that playback's natural end
//! (O6). Commands and frames only, so the same file builds on that base: the pinned values were
//! printed by these tests, with the same script and input, on a `git archive` copy of that base
//! built in a fresh target, and the branch printed the same. The child module `wait_cleanup` (D1
//! and D2 in the clock wait, slice S2e) reads the lifecycle and is left out of the base's copy.
use super::*;
use transit_audio_backend as ab;

#[path = "s2d_wait_cleanup_tests.rs"]
mod wait_cleanup;

/// One driver cycle per frame, as a duplex ASIO driver calls back: the capture block (every
/// sample `value(block)`, counting from `*block`), then the render block, then the frame.
fn run_duplex(t: &mut T, driver: &ab::fake::FakeBackend, n: usize, block: &mut u32) {
    for _ in 0..n {
        let value = signal(*block);
        *block += 1;
        std::thread::scope(|s| {
            s.spawn(|| {
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            });
        });
        t.frames(1);
    }
}

/// The input signal: a step per block, `(block + 1) / 256` (a different value for each of the
/// first 255 blocks, so a take shifted by whole blocks never matches; each a multiple of 1/256,
/// exact in every sample format a take can be written in).
fn signal(block: u32) -> f32 {
    f32::from(u8::try_from(block % 255).unwrap_or(0) + 1) / 256.0
}

/// What a take of whole capture blocks `blocks` holds: one run of 256 frames per block, each
/// block's value in 256ths.
fn blocks(blocks: std::ops::Range<u32>) -> Vec<(i32, usize)> {
    blocks.map(|b| (i32::try_from(b % 255).unwrap_or(0) + 1, 256)).collect()
}

/// The rig with one armed, monitored audio track recording into a scratch folder.
fn armed_audio(driver: &ab::fake::FakeBackend) -> (T, transit_model::TrackId, transit_test_support::TestDir) {
    let again = driver.clone();
    let mut t = asio_rig(driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new("s2d-rig");
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let track = transit_model::TrackId(t.app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
    t.app.run("mix.record_arm", json!({"tracks": [track.0], "value": true})).unwrap();
    (t, track, dir)
}

/// Each audio clip on `track` in timeline order: its start, length, source offset, and channel 1
/// of its file as runs of (value in 256ths, frames), every sample compared exactly.
fn takes(t: &T, track: transit_model::TrackId, dir: &std::path::Path) -> Vec<(i64, i64, i64, Vec<(i32, usize)>)> {
    let s = t.app.engine.session();
    let mut clips = s.track(track).unwrap().clips().to_vec();
    clips.sort_by_key(|c| c.start);
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&s.name));
    clips
        .iter()
        .map(|c| {
            let transit_model::ClipContent::Audio { source, offset, .. } = c.content else { panic!("an audio take") };
            let path = std::path::PathBuf::from(&s.source(source).unwrap().path);
            let path = if path.is_absolute() { path } else { folder.join(path) };
            let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let (_, buffer) = transit_audio_io::decode(&bytes, Some("wav")).unwrap();
            let mut runs: Vec<(i32, usize)> = Vec::new();
            for sample in &buffer.channels[0] {
                // Every input value is a multiple of 1/256, exact in every sample format the take can
                // be written in: each decoded sample must be such a value exactly (its bits equal
                // its whole number of 256ths), so a changed sample is never rounded onto one.
                let scaled = sample * 256.0;
                assert_eq!(scaled.to_bits(), scaled.trunc().to_bits(), "a sample that is not an exact 256th: {sample}");
                let steps = scaled as i32;
                match runs.last_mut() {
                    Some((value, n)) if *value == steps => *n += 1,
                    _ => runs.push((steps, 1)),
                }
            }
            (c.start, c.length, offset, runs)
        })
        .collect()
}

/// V3 with no R13: a driver reset retires the transport as a fault does, without the fault. A
/// Player call that the reset runtime refuses while the reopen waits feeds no fault either, so a
/// start says the reopen, not the fault; the reopened device plays.
#[test]
fn a_driver_reset_feeds_no_fault_and_a_start_says_the_reopen() {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    run(&mut t, &driver, 10);
    t.app.run("transport.play", json!({})).unwrap();
    run(&mut t, &driver, 10);
    assert!(t.app.is_playing());
    assert!(inject(&driver, ab::Direction::Output, ab::StreamError::ResetRequested));
    assert!(inject(&driver, ab::Direction::Input, ab::StreamError::ResetRequested));
    run(&mut t, &driver, 1);
    assert!(t.app.reopen.pending() && !t.app.is_playing(), "{}", t.app.status);
    // The reset runtime refuses every call (its runtime is faulted by the device's loss).
    let _ = t.app.run("event.all_notes_off", json!({}));
    assert_eq!(
        t.app.run("transport.play", json!({})),
        Err("The audio device is reopening after the driver reset; try again in a moment.".to_string()),
        "the reopen's refusal, not the fault's"
    );
    run(&mut t, &driver, 20);
    assert_eq!(driver.opens().len(), 4, "reopened");
    t.app.run("transport.play", json!({})).unwrap();
    run(&mut t, &driver, 10);
    assert!(t.app.is_playing(), "{}", t.app.status);
}

/// B1 (the clock-wait half): an audio pass whose input has delivered nothing has no duplex input
/// position and no clock map to place the take by, so its start waits for the device clock. While
/// it waits the line says "Record pending" and the transport does not report recording; once the
/// input delivers, the start latches and it does.
#[test]
fn b1_an_audio_pass_waiting_for_the_device_clock_shows_record_pending() {
    let driver = scarlett_driver();
    let (mut t, _, _dir) = armed_audio(&driver);
    run(&mut t, &driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    assert_eq!(t.app.status, "Record pending", "the clock wait");
    assert_eq!(t.app.run("transport.status", json!({})).unwrap()["recording"], false, "not recording while it waits");
    let mut block = 0;
    run_duplex(&mut t, &driver, 5, &mut block);
    assert_eq!(t.app.run("transport.status", json!({})).unwrap()["recording"], true, "latched: {}", t.app.status);
    t.app.run("transport.stop", json!({})).unwrap();
    run_duplex(&mut t, &driver, 5, &mut block);
}

/// Recorded audio across the Stop that ends the pass (Stop first, then the record-off): the take's
/// position, length and every sample equal what the base the slice changes records for the same
/// input and script (captured there with this script; see the module comment).
#[test]
fn recorded_audio_across_the_stop_matches_the_base() {
    let driver = scarlett_driver();
    let (mut t, track, dir) = armed_audio(&driver);
    t.app.engine.session_mut().track_mut(track).unwrap().mixer.input_monitor = true;
    let mut block = 0;
    run_duplex(&mut t, &driver, 10, &mut block);
    t.app.run("transport.record", json!({})).unwrap();
    run_duplex(&mut t, &driver, 20, &mut block);
    t.app.run("transport.stop", json!({})).unwrap();
    run_duplex(&mut t, &driver, 10, &mut block);
    // The base: one take at 0, 5120 frames: capture blocks 10 to 29 whole (20 blocks), the ones
    // captured from the Record's frame on.
    assert_eq!(takes(&t, track, &dir), vec![(0, 5120, 0, blocks(10..30))]);
}

/// An audio take ended by Stop with a placement warning (its start aligned without a validated
/// device clock): the line says what was recorded and the warning, right after the Stop and after
/// the Stop completed, as the base says it for the same script.
#[test]
fn an_audio_take_ended_by_stop_keeps_its_summary_and_its_start_note() {
    let driver = scarlett_driver();
    let (mut t, _track, _dir) = armed_audio(&driver);
    t.app.test_approximate_at_finish = true;
    let mut block = 0;
    run_duplex(&mut t, &driver, 10, &mut block);
    t.app.run("transport.record", json!({})).unwrap();
    run_duplex(&mut t, &driver, 20, &mut block);
    t.app.run("transport.stop", json!({})).unwrap();
    let want = "Recording start estimated from the audio device's timing. Track: Audio 1. Recorded 1 clip (0.1 s) on Audio 1";
    assert_eq!(t.app.status, want, "right after the Stop");
    run_duplex(&mut t, &driver, 10, &mut block);
    assert_eq!(t.app.status, want, "after the Stop completed");
    // A second estimated take on the same opened input (the recorder's own opening, not a test
    // stand-in): recorded, not said again (ruling R-C).
    t.app.run("transport.record", json!({})).unwrap();
    run_duplex(&mut t, &driver, 20, &mut block);
    t.app.run("transport.stop", json!({})).unwrap();
    run_duplex(&mut t, &driver, 10, &mut block);
    assert!(t.app.status.starts_with("Recorded 1 clip") && !t.app.status.contains("estimated"), "{}", t.app.status);
    assert_eq!(t.app.start_outcomes.len(), 2, "{:?}", t.app.start_outcomes);
    assert!(t.app.start_outcomes.iter().all(|o| o.starts_with("Estimated on Audio 1")), "{:?}", t.app.start_outcomes);
}

/// Recorded audio across a take-safe locate (a Locate while recording), with an edit and a deferred
/// Play made while the resume waits: the edit stays, the Play is deferred, the pass resumes at the
/// target, and both takes' positions, lengths and samples equal the base's for the same script.
#[test]
fn recorded_audio_across_a_take_safe_locate_matches_the_base() {
    let driver = scarlett_driver();
    let (mut t, track, dir) = armed_audio(&driver);
    t.app.engine.session_mut().track_mut(track).unwrap().mixer.input_monitor = true;
    let mut block = 0;
    run_duplex(&mut t, &driver, 10, &mut block);
    t.app.run("transport.record", json!({})).unwrap();
    run_duplex(&mut t, &driver, 20, &mut block);
    t.app.run("transport.locate", json!({"at": 96_000})).unwrap();
    // While the resume waits for the audio side.
    t.app.run("options.click", json!({"value": true})).unwrap();
    assert_eq!(t.app.run("transport.play", json!({})).unwrap()["transport"], "deferred");
    run_duplex(&mut t, &driver, 20, &mut block);
    assert_eq!(t.app.run("transport.status", json!({})).unwrap()["recording"], true, "resumed: {}", t.app.status);
    assert!(t.app.engine.session().edit.click, "the edit made meanwhile stays");
    t.app.run("transport.stop", json!({})).unwrap();
    run_duplex(&mut t, &driver, 10, &mut block);
    // The base: the first take as at a Stop; the resumed one at the target, 4608 frames: capture
    // blocks 32 to 49 whole (18 blocks).
    assert_eq!(takes(&t, track, &dir), vec![(0, 5120, 0, blocks(10..30)), (96_000, 4608, 0, blocks(32..50))]);
}

/// The latch wins: input arrives and the start latches before a Play from a position (the pass
/// records on); the Stop places the take with its actual samples where the base places them.
#[test]
fn when_the_latch_wins_the_take_keeps_its_samples() {
    let driver = scarlett_driver();
    let (mut t, track, dir) = armed_audio(&driver);
    run(&mut t, &driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    let mut block = 0;
    run_duplex(&mut t, &driver, 5, &mut block);
    assert!(t.app.engine.transport.recording, "{}", t.app.status);
    t.app.run("transport.play", json!({"from": 96_000})).unwrap();
    run_duplex(&mut t, &driver, 10, &mut block);
    t.app.run("transport.stop", json!({})).unwrap();
    run_duplex(&mut t, &driver, 5, &mut block);
    assert_eq!(takes(&t, track, &dir), vec![(0, 3840, 0, blocks(0..15))]);
    assert_eq!(t.app.status, "Recording start estimated from the audio device's timing. Track: Audio 1. Recorded 1 clip (0.1 s) on Audio 1");
}

/// A clock wait with `from` present while earlier queued playback still runs: from stopped, Play
/// Edit (48000 to 49024) and Record before any frame, count-in off; the audio side applies the Play,
/// then the Record waits for the device clock while the selection plays. When the selection ends by
/// itself the pass ends there: the endpoint retained (the cursor stays), the take plan released;
/// input arriving afterwards starts no recording (no clip, no take file), and Continue starts at
/// the endpoint. As the base (pinned from its run of this script), except the line while the wait
/// plays, which says "Record pending" and not recording (B1) where the base says "Recording".
#[test]
fn a_clock_wait_behind_queued_playback_ends_at_its_natural_end() {
    let driver = scarlett_driver();
    let (mut t, track, dir) = armed_audio(&driver);
    t.app.run("edit.select", json!({"start": 48_000, "end": 49_024})).unwrap();
    run(&mut t, &driver, 10);
    assert_eq!(t.app.retained(), 0);
    assert_eq!(t.app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(t.app.run("transport.record", json!({})).unwrap()["transport"], "submitted");
    type W = (bool, bool, i64, i64, bool, bool, String);
    let mut trace: Vec<W> = Vec::new();
    let mut see = |t: &T| {
        let s = (
            t.app.is_playing(),
            t.app.play_pending(),
            t.app.retained(),
            t.app.cursor(),
            t.app.engine.transport.recording,
            t.app.take_plan.is_some(),
            t.app.status.to_string(),
        );
        if trace.last() != Some(&s) {
            trace.push(s);
        }
    };
    see(&t);
    for _ in 0..10 {
        run(&mut t, &driver, 1);
        see(&t);
    }
    let mut block = 0;
    for _ in 0..6 {
        run_duplex(&mut t, &driver, 1, &mut block);
        see(&t);
    }
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: 1, seq: 1 };
    raw.bytes[0] = 0xfb;
    t.app.dispatch_midi_buttons(vec![transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }]);
    let start = (t.app.play_pending(), t.app.retained());
    let mut positions = Vec::new();
    for _ in 0..3 {
        run(&mut t, &driver, 1);
        positions.push(t.app.engine.transport.position);
    }
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, &driver, 4);
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name)).join("Audio Files");
    let files =
        std::fs::read_dir(&folder).map_or(0, |d| d.filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == "wav")).count());
    let clips = t.app.engine.session().track(track).unwrap().clips().len();
    let w = |playing: bool, pending: bool, retained: i64, resources: bool, status: &str| {
        (playing, pending, retained, 0, false, resources, status.to_string())
    };
    let want = vec![
        w(false, true, 0, true, "Record pending"),
        w(true, false, 0, true, "Record pending"),
        w(false, false, 49_024, false, "No audio clips placed"),
    ];
    assert_eq!((trace, start, positions), (want, (true, 49_024), vec![49_280, 49_536, 49_792]));
    // The Continue's note, said before the Stop, stays above "Stop pending", and the frontier
    // writes no "Stopped" over it (record section 12, tables D 5).
    assert_eq!((clips, files, t.app.status.shown()), (0, 0, "Transport from Controller: Continue"));
}
