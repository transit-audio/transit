//! ADR 0062 slice S2d on the scripted native ASIO driver (`asio_rig`): a driver reset handled as V3
//! feeds no fault (R13); the clock wait of an audio pass shows "Record pending" (B1); and recorded
//! audio across the Stop that ends a pass, and across a take-safe locate with deferred commands and
//! an edit in between, pinned with the values the base the slice changes produces for the same
//! script; and compatibility starts during the clock wait, which keep the cancelled pass until the
//! Stop or the start's own natural end (which retains the position MIDI Continue starts from), and
//! whose refusal ends it, as the base does (S2d's activation rule); and a clock wait behind queued
//! playback, which ends at that playback's natural end (O6). Commands and frames only, so
//! the same file builds on that base: the pinned values were printed by these tests, with the same
//! script and input, on a `git archive` copy of that base built in a fresh target, and the branch
//! printed the same. The child module `wait_cleanup` reads the lifecycle and is left out of the
//! base's copy.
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
fn an_audio_take_ended_by_stop_keeps_its_summary_and_warning() {
    let driver = scarlett_driver();
    let (mut t, _track, _dir) = armed_audio(&driver);
    t.app.test_approximate_at_finish = true;
    let mut block = 0;
    run_duplex(&mut t, &driver, 10, &mut block);
    t.app.run("transport.record", json!({})).unwrap();
    run_duplex(&mut t, &driver, 20, &mut block);
    t.app.run("transport.stop", json!({})).unwrap();
    let want = "Recorded 1 clip (0.1 s) on Audio 1. Recorded with approximate alignment: the audio device clock did not validate";
    assert_eq!(t.app.status, want, "right after the Stop");
    run_duplex(&mut t, &driver, 10, &mut block);
    assert_eq!(t.app.status, want, "after the Stop completed");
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

/// What a user sees while a compatibility start meets a clock wait: the status line, a pending
/// Play, playback, and whether the pass's take plan (its prepared resources) is still held.
type Seen = (String, bool, bool, bool);

fn seen(t: &T) -> Seen {
    (t.app.status.clone(), t.app.play_pending(), t.app.is_playing(), t.app.take_plan.is_some())
}

/// How a compatibility start meets the clock wait in [`wait_trace`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Meet {
    /// The receipt and the cancellation reach the host in the same step.
    Plain,
    /// The start's receipt is held for three frames: the host sees the cancellation first.
    Held,
    /// Input arrives on every frame after the start.
    InputAfter,
    /// The receipt is held, the user stops, records again, and the old receipt arrives during the
    /// new pass's wait.
    LateAfterNewPass,
}

/// An armed audio pass waiting for the device clock (its input has delivered nothing), then the
/// start command, six frames, the user's Stop and four frames: the trace from the command on
/// (consecutive repeats dropped), the clips on the track, and the take files left in the folder.
fn wait_trace(start: (&str, serde_json::Value), meet: Meet) -> (Vec<Seen>, usize, usize) {
    let driver = scarlett_driver();
    let (mut t, track, dir) = armed_audio(&driver);
    if start.0 == "transport.play_selection" {
        // The edit selection Play Edit reads: four 256-frame driver cycles long.
        t.app.run("edit.select", json!({"start": 48_000, "end": 49_024})).unwrap();
    }
    run(&mut t, &driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    assert!(!t.app.engine.transport.playing && t.app.take_plan.is_some(), "waiting: {}", t.app.status);
    let mut trace: Vec<Seen> = Vec::new();
    let mut see = |t: &T| {
        let s = seen(t);
        if trace.last() != Some(&s) {
            trace.push(s);
        }
    };
    let held = matches!(meet, Meet::Held | Meet::LateAfterNewPass);
    if held {
        t.app.player.as_ref().unwrap().hold_notices(true);
    }
    assert_eq!(t.app.run(start.0, start.1).unwrap()["transport"], "submitted");
    see(&t);
    let mut block = 0;
    for frame in 0..6 {
        if meet == Meet::InputAfter {
            run_duplex(&mut t, &driver, 1, &mut block);
        } else {
            run(&mut t, &driver, 1);
        }
        see(&t);
        if frame == 2 && meet == Meet::Held {
            t.app.player.as_ref().unwrap().hold_notices(false);
        }
    }
    if meet == Meet::LateAfterNewPass {
        t.app.run("transport.stop", json!({})).unwrap();
        see(&t);
        run(&mut t, &driver, 4);
        see(&t);
        t.app.run("transport.record", json!({})).unwrap();
        run(&mut t, &driver, 3);
        see(&t);
        t.app.player.as_ref().unwrap().hold_notices(false);
        for _ in 0..3 {
            run(&mut t, &driver, 1);
            see(&t);
        }
    }
    t.app.run("transport.stop", json!({})).unwrap();
    see(&t);
    for _ in 0..4 {
        run(&mut t, &driver, 1);
        see(&t);
    }
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name)).join("Audio Files");
    let files =
        std::fs::read_dir(&folder).map_or(0, |d| d.filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == "wav")).count());
    let clips = t.app.engine.session().track(track).unwrap().clips().len();
    (trace, clips, files)
}

fn x(status: &str, pending: bool, playing: bool, resources: bool) -> Seen {
    (status.to_string(), pending, playing, resources)
}

/// The base's trace for Play, Play/Stop and a Play from a position in the clock wait: "Play
/// pending" and pending, then "Playing" once the start's receipt is in, the pass's take held all
/// the while (the cancelled wait keeps the pass); the user's Stop then says "No audio clips placed"
/// and releases it.
fn kept_until_stop() -> Vec<Seen> {
    vec![
        x("Play pending", true, false, true),
        x("Playing", false, true, true),
        x("No audio clips placed", false, true, false),
        x("No audio clips placed", false, false, false),
    ]
}

/// A compatibility start during an audio pass's clock wait (S2d's activation rule: the cancelled
/// wait keeps the pass until the Stop), for every start the rule admits there: the trace, no clip
/// and no take file, as the base (pinned from its run of this script).
#[test]
fn a_compatibility_start_in_the_clock_wait_keeps_the_pass_until_stop() {
    for start in [("transport.play", json!({})), ("transport.toggle", json!({})), ("transport.play", json!({"from": 96_000}))] {
        let what = start.0;
        assert_eq!(wait_trace(start, Meet::Plain), (kept_until_stop(), 0, 0), "{what}");
    }
    // Play Edit over the edit selection: it plays the selection, and when its playback ends by
    // itself at the selection's end the kept pass ends there, as the base's natural end ended it
    // (the take released); the Stop then says "Stop pending" and "Stopped".
    assert_eq!(
        wait_trace(("transport.play_selection", json!({})), Meet::Plain),
        (
            vec![
                x("Play pending", true, false, true),
                x("Playing", false, true, true),
                x("No audio clips placed", false, false, false),
                x("Stop pending", false, false, false),
                x("Stopped", false, false, false),
            ],
            0,
            0
        )
    );
}

/// The other order (the cancellation seen before the start's receipt, which is held three frames),
/// and input arriving after the cancellation (no latch, no clip, no take file: the capture shut
/// down at the cancellation): as the base.
#[test]
fn the_kept_pass_in_either_order_and_with_input_after_the_cancellation() {
    let mut held = kept_until_stop();
    held.insert(1, x("Play pending", true, true, true));
    assert_eq!(wait_trace(("transport.play", json!({})), Meet::Held), (held, 0, 0), "cancellation first");
    assert_eq!(wait_trace(("transport.play", json!({})), Meet::InputAfter), (kept_until_stop(), 0, 0), "input after");
}

/// The old start's receipt held through the user's Stop and a new Record: it arrives during the new
/// pass's wait and changes nothing there. As the base, except the line during the new wait, which
/// says "Record pending" (B1) where the base said "Recording".
#[test]
fn a_late_receipt_of_the_old_start_changes_nothing_in_a_new_pass() {
    let (trace, clips, files) = wait_trace(("transport.play", json!({})), Meet::LateAfterNewPass);
    assert_eq!(
        trace[..5],
        [
            x("Play pending", true, false, true),
            x("Play pending", true, true, true),
            x("No audio clips placed", false, true, false),
            x("No audio clips placed", false, false, false),
            x("Record pending", true, false, true),
        ]
    );
    assert_eq!(trace.len(), 7, "{trace:?}");
    assert_eq!((trace[5].1, trace[5].2, trace[5].3), (false, false, true), "the new pass waits, its take held");
    assert_eq!((trace[6].clone(), clips, files), (x("No audio clips placed", false, false, false), 0, 0));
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
    assert_eq!(t.app.status, "Recorded 1 clip (0.1 s) on Audio 1. Recorded with approximate alignment: the audio device clock did not validate");
}

/// The newest compatibility start refused without a fault during the clock wait (S2d's activation
/// rule: the refusal ends the pass as the base's take collection did): Play Edit over an empty
/// selection at the timeline's last position (the audio thread refuses the range before it touches
/// the wait), and a Play from a position whose session plan a Low Latency change superseded before
/// it was prepared. The pass ends at the refusal: its take plan released and its empty take file
/// removed, nothing placed, the refusal on the line, nothing playing; the Stop then says "Stop
/// pending" and "Stopped". As the base (pinned from its run of this script).
#[test]
fn the_newest_starts_refusal_in_the_clock_wait_ends_the_pass() {
    let script = |refuse: &dyn Fn(&mut T)| {
        let driver = scarlett_driver();
        let (mut t, track, dir) = armed_audio(&driver);
        run(&mut t, &driver, 10);
        t.app.run("transport.record", json!({})).unwrap();
        run(&mut t, &driver, 5);
        assert!(!t.app.engine.transport.playing && t.app.take_plan.is_some(), "waiting: {}", t.app.status);
        let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name)).join("Audio Files");
        let files = || {
            std::fs::read_dir(&folder).map_or(0, |d| d.filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == "wav")).count())
        };
        assert_eq!(files(), 1, "the waiting take's file");
        let mut trace: Vec<Seen> = Vec::new();
        let mut see = |t: &T| {
            let s = seen(t);
            if trace.last() != Some(&s) {
                trace.push(s);
            }
        };
        refuse(&mut t);
        see(&t);
        for _ in 0..6 {
            run(&mut t, &driver, 1);
            see(&t);
        }
        t.app.run("transport.stop", json!({})).unwrap();
        see(&t);
        for _ in 0..4 {
            run(&mut t, &driver, 1);
            see(&t);
        }
        (trace, t.app.engine.session().track(track).unwrap().clips().len(), files())
    };
    let empty_selection_at_the_end = |t: &mut T| {
        t.app.run("edit.select", json!({"start": 1_i64 << 40, "end": 1_i64 << 40})).unwrap();
        assert_eq!(t.app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    };
    let superseded = |t: &mut T| {
        t.app.run("track.new", json!({"kind": "midi"})).unwrap();
        assert_eq!(t.app.run("transport.play", json!({"from": 96_000})).unwrap()["transport"], "submitted");
        t.app.run("options.low_latency", json!({"value": true})).unwrap();
    };
    let ended = |refusal: &str, then: Option<&str>| {
        let mut v = vec![x("Play pending", true, false, true), x(refusal, false, false, false)];
        v.extend(then.map(|s| x(s, false, false, false)));
        v.extend([x("Stop pending", false, false, false), x("Stopped", false, false, false)]);
        (v, 0, 0)
    };
    assert_eq!(script(&empty_selection_at_the_end), ended("The audio engine can't go there: the position is out of range.", None), "Play Edit");
    assert_eq!(
        script(&superseded),
        ended(
            "The audio engine rejected that change because the session changed under it.",
            Some("Low Latency on: 0 inserts bypassed, 0.0 ms saved")
        ),
        "superseded"
    );
}

/// A clock wait kept by a compatibility Play Edit (48000 to 49024): when that playback ends by
/// itself the pass ends (as above) and the position the Player came to rest at is the retained
/// position MIDI Continue starts from; the working cursor stays. As the base (pinned from its run
/// of this script): (retained, cursor, take plan held) at the end and three frames later, the
/// start Continue submits (pending Play, retained), and the positions published while it plays.
#[test]
fn a_kept_clock_waits_natural_end_retains_the_endpoint_for_continue() {
    let driver = scarlett_driver();
    let (mut t, _, _dir) = armed_audio(&driver);
    t.app.run("edit.select", json!({"start": 48_000, "end": 49_024})).unwrap();
    run(&mut t, &driver, 10);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, &driver, 5);
    assert!(!t.app.engine.transport.playing && t.app.take_plan.is_some(), "waiting: {}", t.app.status);
    assert_eq!(t.app.midi_transport.retained, 0);
    assert_eq!(t.app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    let mut played = false;
    for _ in 0..12 {
        run(&mut t, &driver, 1);
        played |= t.app.is_playing();
        if played && !t.app.is_playing() {
            break;
        }
    }
    assert!(played && !t.app.is_playing(), "{}", t.app.status);
    let ended = (t.app.midi_transport.retained, t.app.cursor(), t.app.take_plan.is_some());
    run(&mut t, &driver, 3);
    let later = (t.app.midi_transport.retained, t.app.cursor(), t.app.take_plan.is_some());
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: 1, seq: 1 };
    raw.bytes[0] = 0xfb;
    t.app.dispatch_midi_buttons(vec![transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }]);
    let start = (t.app.play_pending(), t.app.midi_transport.retained);
    let mut positions = Vec::new();
    for _ in 0..3 {
        run(&mut t, &driver, 1);
        positions.push(t.app.engine.transport.position);
    }
    assert_eq!((ended, later, start, positions), ((49_024, 0, false), (49_024, 0, false), (true, 49_024), vec![49_280, 49_536, 49_792]));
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
    assert_eq!(t.app.midi_transport.retained, 0);
    assert_eq!(t.app.run("transport.play_selection", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(t.app.run("transport.record", json!({})).unwrap()["transport"], "submitted");
    type W = (bool, bool, i64, i64, bool, bool, String);
    let mut trace: Vec<W> = Vec::new();
    let mut see = |t: &T| {
        let s = (
            t.app.is_playing(),
            t.app.play_pending(),
            t.app.midi_transport.retained,
            t.app.cursor(),
            t.app.engine.transport.recording,
            t.app.take_plan.is_some(),
            t.app.status.clone(),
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
    let start = (t.app.play_pending(), t.app.midi_transport.retained);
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
    assert_eq!((clips, files, t.app.status.as_str()), (0, 0, "Stopped"));
}
