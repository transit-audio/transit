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
