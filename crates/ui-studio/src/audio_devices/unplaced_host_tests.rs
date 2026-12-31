//! #846 through the host, on the placement harness's rig (its child, for that rig): what an audio
//! recording whose start is never applied, or is refused by the audio thread, keeps, and what the
//! status line says of it while it records and once it ends.
//!
//! No outcome depends on a thread's timing: the watchdogs run on the rig's stepped clock, one block
//! per host frame, and the take writer is joined at Stop.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::press_host_tests::pump;
use super::*;
use transit_model::UnplacedTake;

#[path = "unplaced_host_tests/count_in_failures.rs"]
mod count_in_failures;
#[path = "unplaced_host_tests/count_in_stop.rs"]
mod count_in_stop;
#[path = "unplaced_host_tests/dead_output.rs"]
mod dead_output;
#[path = "unplaced_host_tests/dead_output_reset.rs"]
mod dead_output_reset;
#[path = "unplaced_host_tests/dead_output_words.rs"]
mod dead_output_words;
#[path = "unplaced_host_tests/save_questions.rs"]
mod save_questions;
#[path = "unplaced_host_tests/session_position.rs"]
mod session_position;

/// Blocks pumped at most while a watchdog of 2 s (375 blocks) is waited for.
const WATCHDOG: usize = 600;

/// `n` input blocks with no output callback: the output died, a separate input goes on. The host's
/// frame after each.
fn pump_input(r: &mut Rig, n: usize) {
    for _ in 0..n {
        let (value, block) = (signal(r.block), r.block);
        let driver = &r.driver;
        std::thread::scope(|s| {
            s.spawn(|| {
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                assert!(driver.pump_capture(256, stamp(Clock::Degraded, block, false), format, source));
            })
            .join()
            .unwrap();
        });
        r.block += 1;
        r.input_pumped(Clock::Degraded);
        r.t.frames(1);
    }
}

/// The one kept file the session lists, and what the entry says.
fn listed(r: &Rig) -> (PathBuf, String) {
    let [entry @ UnplacedTake::File { path, .. }] = r.t.app.engine.session().unplaced_takes.as_slice() else {
        panic!("one take kept unplaced: {:?}; the status says {:?}", r.t.app.engine.session().unplaced_takes, r.t.app.status.last_text())
    };
    (PathBuf::from(path), entry.to_string())
}

/// The first channel of a file.
fn decoded(path: &Path) -> Vec<f32> {
    let (_, buffer) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
    buffer.channels[0].clone()
}

/// Record pressed while playing, just after the output stopped calling back: the start is never
/// taken up. When the watchdog ends the pass, the audio is kept, not placed, and the line that says
/// why the recording stopped says that too, with the file; never that a take is kept up to there.
#[test]
fn a_punch_after_the_output_died_is_kept_and_the_line_that_ends_it_says_where() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "dead-output-punch");
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.play", json!({"from": 0}));
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    let armed = r.block;
    for _ in 0..WATCHDOG {
        if r.t.app.take_plan.is_none() {
            break;
        }
        pump_input(&mut r, 1);
    }
    assert!(r.t.app.take_plan.is_none(), "the watchdog ended the pass");
    let (kept, _) = listed(&r);
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Recording stopped: "), "{status}");
    assert!(!status.contains("The take is kept up to there"), "no take is on the timeline: {status}");
    assert!(status.contains("not placed") && status.contains(&kept.display().to_string()), "kept, and where: {status}");
    assert!(status.ends_with("Use Audio \u{203a} Reconnect Device."), "and what to do: {status}");
    let (audio, after) = (decoded(&kept), usize::try_from(r.block - armed).unwrap() * 256);
    assert!(audio.len() >= after, "{} frames kept, {after} captured after Record", audio.len());
    let expected: Vec<f32> = (armed..r.block).flat_map(|b| [signal(b); 256]).collect();
    assert!(audio[audio.len() - after..] == expected[..], "every frame captured after Record, in order");
}

/// The Player's own failure of the start in progress, as the audio thread publishes it: the ticket
/// first, then (with the next block) the refused receipt of the Record.
fn fail_start(r: &Rig) {
    let player = r.t.app.player.as_ref().unwrap();
    assert!(player.fail_record_start_for_test(transit_playback::record::start::StartFailure::Position), "a start in progress");
}

/// A start that failed while an audio take records does not end the recording, whichever the host
/// hears of first, the failed stage or the Record's refusal, and with both or with one: it is said
/// once, the pass goes on, the line's state is true, and Stop keeps every frame, not placed.
#[test]
fn a_failed_start_of_an_audio_take_goes_on_until_stop_whichever_is_heard_first() {
    for (stage_first, tag) in [(false, "failed-start-receipt"), (true, "failed-start-stage")] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, tag);
        pump(&mut r, 10);
        r.t.app.player.as_ref().unwrap().hold_notices(stage_first);
        r.cmd("transport.record", json!({}));
        let armed = r.block;
        assert_eq!(r.t.app.state_text_now(), Some("Record pending"), "{tag}");
        fail_start(&r);
        pump(&mut r, 4);
        r.t.app.player.as_ref().unwrap().hold_notices(false);
        pump(&mut r, 4);
        assert!(r.t.app.take_plan.is_some() && r.t.app.record_engaged(), "{tag}: the recording goes on");
        assert!(!r.t.app.lifecycle.requests.tracked().record, "{tag}: the refused Record is retired");
        let status = r.t.app.status.last_text();
        assert!(status.starts_with("Recording could not start: "), "{tag}: {status}");
        assert!(status.contains("The audio on Take is still being recorded"), "{tag}: {status}");
        assert_eq!(r.t.app.state_text_now(), Some("Recording, not placed"), "{tag}: true after the message is gone too");
        assert_eq!(r.t.app.status.state(), Some("Recording, not placed"), "{tag}: and shown");
        // Well past the message, and past the output's wait: nothing but Stop ends it.
        pump(&mut r, 60);
        assert!(r.t.app.take_plan.is_some(), "{tag}: until Stop");
        let end = r.block;
        r.cmd("transport.stop", json!({}));
        for _ in 0..WATCHDOG {
            if r.t.app.take_plan.is_none() {
                break;
            }
            pump(&mut r, 1);
        }
        let (kept, entry) = listed(&r);
        let status = r.t.app.status.last_text();
        assert!(status.contains("not placed") && status.contains(&kept.display().to_string()), "{tag}: kept, and where: {status}");
        assert!(entry.contains("the recording is complete"), "{tag}: {entry}");
        assert_ne!(r.t.app.state_text_now(), Some("Recording, not placed"), "{tag}: over");
        let audio = decoded(&kept);
        let expected: Vec<f32> = (armed..end).flat_map(|b| [signal(b); 256]).collect();
        assert!(audio.len() >= expected.len(), "{tag}: {} frames kept of {}", audio.len(), expected.len());
        // After the frames before the arm, if the pass has any (whole blocks, each its own value).
        let whole = (0..=audio.len() - expected.len()).step_by(256).any(|at| audio[at..at + expected.len()] == expected[..]);
        assert!(whole, "{tag}: every frame from Record on, in order");
    }
}

/// #954: that the start failed stays on the status line while its recording goes on, before a later
/// notice of the recording and before a command's own answer, in the bar too. After Stop it is gone
/// and the report has the line.
#[test]
fn a_failed_start_stays_said_beside_a_notice_and_a_commands_answer_until_stop() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "failed-start-stays");
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    fail_start(&r);
    pump(&mut r, 4);
    let why = crate::host::start_failure_text(transit_playback::StartFailure::Position);
    let failed = crate::host::still_recording_note(&why, &["Take".into()], &[]);
    // The line as the UI reports it, and whether the bar paints exactly that.
    let read = |r: &mut Rig| {
        let line = r.t.app.inspect(&r.t.ctx)["status"].as_str().unwrap().to_string();
        let shapes = crate::tests::frame_shapes(&mut r.t.app, &r.t.ctx, &mut r.t.time);
        assert!(!crate::tests::text_inks(&shapes, &line).is_empty(), "the bar paints the line: {line:?}");
        line
    };
    assert_eq!(read(&mut r), failed, "said once");
    let notice = r.t.app.shift_notice(&[r.take]);
    assert_eq!(read(&mut r), format!("{failed} {notice}"), "the failed start stays beside a later notice");
    let answer = r.t.app.apply_audio(r.t.app.ui.audio.clone()).unwrap_err();
    assert_eq!(answer, REFUSED_RECORDING, "the command answers for itself alone");
    assert_eq!(read(&mut r), format!("{failed} {answer}"), "the failed start stays beside a command's answer");
    assert!(r.t.app.take_plan.is_some(), "the recording goes on until Stop");
    r.cmd("transport.stop", json!({}));
    ended(&mut r);
    let (kept, _) = listed(&r);
    let line = read(&mut r);
    assert!(!line.contains(&failed), "gone after Stop: {line}");
    assert!(line.contains("not placed") && line.contains(&kept.display().to_string()), "the report has the line: {line}");
}

/// The same with a MIDI track armed too: MIDI has nothing to record against without a start, and
/// the line says so by its track, beside the audio that goes on.
#[test]
fn a_failed_start_of_a_mixed_pass_says_that_its_midi_is_not_recorded() {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "failed-start-mixed");
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    fail_start(&r);
    pump(&mut r, 4);
    assert!(r.t.app.take_plan.is_some(), "the recording goes on");
    let status = r.t.app.status.last_text();
    assert!(status.contains("The audio on Take is still being recorded"), "{status}");
    assert!(status.contains("The MIDI on Keys is not being recorded."), "{status}");
    r.cmd("transport.stop", json!({}));
    pump(&mut r, 10);
    let _ = listed(&r);
}

/// A Record from stop with a one-bar count-in (two seconds), `blocks` blocks into it: the first
/// block since Record.
fn counting_in(r: &mut Rig, blocks: usize) -> u32 {
    r.t.app.ui.count_in = true;
    r.t.app.ui.count_in_bars = 1;
    pump(r, 10);
    r.cmd("transport.record", json!({}));
    let armed = r.block;
    pump(r, blocks);
    assert!(r.t.app.player.as_ref().unwrap().count_in().is_some(), "still counting in");
    armed
}

/// The pass ends within the watchdog's bound.
fn ended(r: &mut Rig) {
    for _ in 0..WATCHDOG {
        if r.t.app.take_plan.is_none() {
            return;
        }
        pump(r, 1);
    }
    panic!("the pass did not end: {}", r.t.app.status.last_text());
}

/// The kept file holds the input's blocks `from..to`, in order.
fn holds(r: &Rig, from: u32, to: u32) {
    let (kept, _) = listed(r);
    let status = r.t.app.status.last_text();
    assert!(status.contains("not placed") && status.contains(&kept.display().to_string()), "kept, and where: {status}");
    let expected: Vec<f32> = (from..to).flat_map(|b| [signal(b); 256]).collect();
    let audio = decoded(&kept);
    assert!(audio.len() >= expected.len(), "{} frames kept of {}", audio.len(), expected.len());
    let whole = (0..=audio.len() - expected.len()).step_by(256).any(|at| audio[at..at + expected.len()] == expected[..]);
    assert!(whole, "every frame since Record, in order");
}

/// The musician's own commands that cancel a count-in keep nothing of it: Stop, Pause, the
/// Play/Stop key and Record again. No file is listed or left.
#[test]
fn the_musicians_cancel_of_a_count_in_keeps_nothing_whichever_command_it_is() {
    for command in ["transport.stop", "transport.pause", "transport.toggle", "transport.record"] {
        let mut r = rig(Reference::Heard, false, Clock::Degraded, &format!("count-in-{command}"));
        counting_in(&mut r, 20);
        let take = r.t.app.take_plan.as_ref().unwrap().takes[0].path.clone();
        r.cmd(command, json!({}));
        ended(&mut r);
        assert_eq!(r.t.app.engine.session().unplaced_takes, Vec::new(), "{command}");
        assert!(!transit_model::refused_start_file(&take).exists(), "{command}: no file is left");
    }
}

/// The start fails during the count-in; the musician then presses Stop, still in what looks like
/// that count-in. The failure came first: everything since Record is kept, not placed, and said.
#[test]
fn stop_after_the_start_failed_in_its_count_in_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-failed");
    let armed = counting_in(&mut r, 20);
    fail_start(&r);
    pump(&mut r, 4);
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Recording could not start: "), "{status}");
    let end = r.block;
    r.cmd("transport.stop", json!({}));
    ended(&mut r);
    holds(&r, armed, end);
}

/// The output stops calling back during the count-in and the watchdog ends the pass: no command of
/// the musician's did, so everything since Record is kept.
#[test]
fn an_output_that_dies_in_the_count_in_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-dead-output");
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    let armed = counting_in(&mut r, 20);
    for _ in 0..WATCHDOG {
        if r.t.app.take_plan.is_none() {
            break;
        }
        pump_input(&mut r, 1);
    }
    assert!(r.t.app.take_plan.is_none(), "the watchdog ended the pass");
    holds(&r, armed, r.block);
}

/// Record from stop on an output that is dead already: no transport ever starts. The watchdog ends
/// that pass too, and the audio is kept.
#[test]
fn a_record_from_stop_on_a_dead_output_ends_and_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "dead-output-stopped");
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    let armed = r.block;
    for _ in 0..WATCHDOG {
        if r.t.app.take_plan.is_none() {
            break;
        }
        pump_input(&mut r, 1);
    }
    assert!(r.t.app.take_plan.is_none(), "the watchdog ended the pass");
    // It stays: what the dead runtime refuses from then on does not take the line.
    let end = r.block;
    pump_input(&mut r, 10);
    let status = r.t.app.status.last_text();
    assert!(status.starts_with("Recording stopped: ") && !status.contains("faulted"), "{status}");
    holds(&r, armed, end);
}

/// The driver asks for a reset during the count-in, a device fault the host answers by ending the
/// pass: everything captured until then is kept.
#[test]
fn a_driver_reset_in_the_count_in_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-reset");
    let armed = counting_in(&mut r, 20);
    let end = r.block;
    assert!(inject(&r.driver, ab::Direction::Output, ab::StreamError::ResetRequested));
    r.t.frames(1);
    assert!(r.t.app.take_plan.is_none(), "the reset ended the pass");
    let (kept, _) = listed(&r);
    let expected: Vec<f32> = (armed..end).flat_map(|b| [signal(b); 256]).collect();
    let audio = decoded(&kept);
    assert!(audio.len() >= expected.len() && audio[audio.len() - expected.len()..] == expected[..], "every frame since Record");
}

/// A stop the host requires (as when a followed clock or a session's transport goes away) is not
/// the musician's: the count-in's audio is kept.
#[test]
fn a_stop_the_host_requires_in_the_count_in_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-host-stop");
    let armed = counting_in(&mut r, 20);
    let end = r.block;
    let _ = r.t.app.admit(crate::host::Cause::Stop);
    ended(&mut r);
    holds(&r, armed, end);
}

/// The device whose clock and transport the host follows through its transport buttons goes away in
/// the count-in (more of its messages are lost than the host can hold): the host stops, the musician
/// did not, and the audio is kept. A device followed under Transport and Clock has no count-in to
/// lose its clock in: `record_from_stopped_while_following_waits_for_the_devices_start_and_latches_with_it`.
#[test]
fn a_transport_source_lost_in_the_count_in_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-source-lost");
    let armed = counting_in(&mut r, 20);
    let end = r.block;
    let raw = transit_midi_io::TransportEnvelope { bytes: [0xfa, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], len: 1, host_arrival_ns: 0, seq: 0 };
    let event = transit_playback::ButtonEvent { device: "Drum".into(), generation: 999, raw };
    r.t.app.test_midi_buttons.extend(std::iter::repeat_n(event, transit_playback::TRANSPORT_CAPACITY + 1));
    ended(&mut r);
    let (kept, _) = listed(&r);
    let expected: Vec<f32> = (armed..end).flat_map(|b| [signal(b); 256]).collect();
    let audio = decoded(&kept);
    let whole = (0..=audio.len().saturating_sub(expected.len())).step_by(256).any(|at| audio[at..].starts_with(&expected));
    assert!(whole, "every frame since Record, in order");
}

/// Replacing the session during the count-in ends the pass through the reset, not through the
/// musician's cancel: the file with everything since Record stays.
#[test]
fn a_replaced_session_in_the_count_in_keeps_the_audio() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "count-in-replaced");
    let armed = counting_in(&mut r, 20);
    let take = r.t.app.take_plan.as_ref().unwrap().takes[0].path.clone();
    let end = r.block;
    let plan = r.t.app.take_plan.as_ref().unwrap();
    let (track, rate) = (plan.takes[0].track, r.t.app.engine.session().sample_rate.hz());
    let name = r.t.app.engine.session().track(track).unwrap().name.clone();
    // The new session uses the same track number for something else.
    let mut other = transit_model::Session::default();
    while other.track(track).is_none() {
        other.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, Some("Unrelated"));
    }
    r.t.app.engine.replace_session(other);
    let _ = r.t.app.admit(crate::host::Cause::Commands);
    ended(&mut r);
    let audio = decoded(&transit_model::refused_start_file(&take));
    let expected: Vec<f32> = (armed..end).flat_map(|b| [signal(b); 256]).collect();
    assert!(audio.len() >= expected.len() && audio[audio.len() - expected.len()..] == expected[..], "every frame since Record");
    let facts = r.t.app.engine.session().unplaced_takes[0].audio().expect("stored").clone();
    assert_eq!((facts.track, facts.track_name.as_deref(), facts.session_rate), (None, Some(name.as_str()), rate));
    let names: Vec<String> = r.t.app.engine.notices().events().map(|event| event.subject.name().to_string()).collect();
    assert!(names.iter().any(|said| said.starts_with(&format!("{name} ("))), "by the name it was recorded under: {names:?}");
    assert!(!names.iter().any(|said| said.contains("Unrelated")), "never the new session's track: {names:?}");
}

/// Everything a list of kept takes shows is in the session after a real pass whose start failed: how
/// it is placed, that it is complete, why it is kept, and the file's own facts, which survive a save
/// and a reopen.
#[test]
fn a_kept_take_of_a_real_pass_has_every_fact_a_list_shows() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "kept-facts");
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    fail_start(&r);
    pump(&mut r, 20);
    r.cmd("transport.stop", json!({}));
    ended(&mut r);
    let (kept, _) = listed(&r);
    let entry = r.t.app.engine.session().unplaced_takes[0].clone();
    let facts = entry.audio().expect("stored").clone();
    assert_eq!(entry.completeness(), transit_model::Completeness::Complete, "{entry}");
    assert_eq!((facts.cause, facts.placement), (Some(transit_model::KeptFor::StartFailed), transit_model::TakePlacement::NotPlaced));
    assert_eq!((facts.rate, facts.position), (48_000, None));
    assert_eq!(usize::try_from(facts.frames).unwrap(), decoded(&kept).len());
    assert!(facts.track.is_some_and(|t| r.t.app.engine.session().track(t).is_some()), "its track is named");
    let read: UnplacedTake = serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
    assert_eq!(read, entry);
}

/// The input's next block arrives while the pass that ends next waits for its writer.
fn a_block_at_the_writers_join(r: &mut Rig) -> f32 {
    let (driver, block) = (r.driver.clone(), r.block);
    r.block += 1;
    // Counted, not waited for: the block is pumped later, from the writer's join.
    r.unstamped += 1;
    r.t.app.test_at_writer_join = Some(Box::new(move |_| {
        std::thread::spawn(move || {
            let data = [signal(block); 512];
            let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
            assert!(driver.pump_capture(256, stamp(Clock::Degraded, block, false), format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
        })
        .join()
        .unwrap();
    }));
    signal(block)
}

/// The refused recording's `value` block is in its kept file, listed with that reason and kind, and
/// said with the file.
fn kept_as_refused(r: &Rig, value: f32) {
    assert!(r.t.app.take_plan.is_none(), "nothing records");
    let (kept, entry) = listed(r);
    assert!(entry.contains(transit_playback::record::start::START_REFUSED), "{entry}");
    let facts = r.t.app.engine.session().unplaced_takes[0].audio().expect("stored").clone();
    assert_eq!(facts.cause, Some(transit_model::KeptFor::StartRefused));
    assert!(decoded(&kept).ends_with(&[value; 256]), "the block captured after the arm");
    let events: Vec<String> = r.t.app.engine.notices().events().map(|event| event.reason.clone()).collect();
    assert!(events.iter().any(|said| said.contains(&kept.display().to_string())), "noticed: {events:?}");
}

/// Record is refused by the Player when it is submitted, one block having arrived since the take was
/// armed: the block is kept, listed with that reason and kind, and said with its file.
#[test]
fn a_record_refused_at_submission_keeps_and_lists_what_was_captured() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "refused-submission");
    pump(&mut r, 10);
    r.t.app.player.as_ref().unwrap().refuse_for_test(transit_playback::player::TestRefusal::Record, true);
    let value = a_block_at_the_writers_join(&mut r);
    assert!(r.t.app.run("transport.record", json!({})).is_err(), "refused");
    pump(&mut r, 4);
    kept_as_refused(&r, value);
}

/// Audio and MIDI are armed together and the MIDI side cannot be prepared: Record is refused with the
/// audio take already armed. It does not go on recording unseen; what it captured is kept.
#[test]
fn a_record_whose_midi_cannot_be_prepared_keeps_and_lists_the_audio() {
    let mut r = rig(Reference::Heard, true, Clock::Degraded, "refused-midi");
    pump(&mut r, 10);
    r.t.app.player.as_ref().unwrap().refuse_for_test(transit_playback::player::TestRefusal::PrepareMidi, true);
    let value = a_block_at_the_writers_join(&mut r);
    assert!(r.t.app.run("transport.record", json!({})).is_err(), "refused");
    assert!(r.t.app.test_at_writer_join.is_none(), "the armed take was finished");
    pump(&mut r, 4);
    kept_as_refused(&r, value);
}
