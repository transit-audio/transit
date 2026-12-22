//! #880, #878: a REAL overflow of the input clock's observation lane, not a simulated loss. The
//! clock worker is held still ([`held::WorkerGate`]) while the driver delivers more blocks than the
//! lane holds and a recording starts among the blocks whose observations the full lane refuses.
//! This rig's stamps carry no host time, so only the input's own frame count can place the start,
//! and that count needs an unbroken history around it: the start is refused, said with its reason,
//! and what it captured is kept. Once the worker runs again the next recording in the same session
//! is placed exactly as in a session whose worker never stopped.
//!
//! Nothing here depends on speed. The worker is held and released by a lock, never by time; host
//! time is stepped and never moves, so no placement deadline can pass; every wait is for a state
//! only another thread's progress reaches.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::super::*;
use super::LANE_SLACK;
use transit_audio_backend as ab;
use transit_model::{ClipContent, TrackId, UnplacedTake};
use transit_playback::device_clock::{OBSERVATIONS, held, stepped};

/// The driver's block.
const BLOCK: u64 = 256;
/// Blocks before the worker is held.
const IDLE: u64 = 20;
/// Blocks the held worker misses before the Record press: the lane is full and refusing.
const BEFORE_PRESS: u64 = OBSERVATIONS as u64 + 22;
/// Device cycles between the refusal and the next press. The refused pass's Stop takes one to
/// apply and Record waits for it by design; a press before that starts a cycle or two late.
const STOP_SETTLES: u64 = 2;
/// Blocks recorded from the press on, the worker still held.
const TAKE: u64 = 40;
/// Blocks played after the refusal, before Stop.
const AFTER_REFUSAL: u64 = 10;
const LANE: u64 = OBSERVATIONS as u64;
/// The refusal's reason, as the product words it.
const REASON: &str = "the audio device reported no usable timing at the start";

/// The sample of input frame `frame`: every frame tells itself, exact in `f32`.
fn sample(frame: u64) -> f32 {
    frame as f32 / (1 << 20) as f32
}

/// The session, its driver and how much of the input it has seen.
struct Rig {
    t: T,
    driver: ab::fake::FakeBackend,
    gate: held::WorkerGate,
    take: TrackId,
    /// Blocks delivered so far.
    blocks: u64,
    _clock: stepped::Installed,
    _held: held::Installed,
    _dir: transit_test_support::TestDir,
}

/// The input clock's own counts as last published: observations its worker took (this rig's stamps
/// are invalid, and each is counted once) and observations the full lane refused.
fn taken_and_dropped(t: &mut T) -> (u64, u64) {
    let report = t.app.recorder.as_mut().and_then(transit_playback::record::Recorder::clock_report).expect("the input's clock");
    (report.fitting.invalid, report.publication.dropped)
}

impl Rig {
    fn new(tag: &str) -> Rig {
        let clock = stepped::HostClock::new(1_000_000_000);
        let gate = held::WorkerGate::default();
        let (clock, held) = (stepped::install(&clock), held::install(&gate));
        let driver = scarlett_driver();
        let again = driver.clone();
        let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
        let dir = transit_test_support::TestDir::new(&format!("clock-lane-overflow-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        t.app.autosave_dir = Some(dir.join("Autosave"));
        let made = t.app.run("track.new", json!({"kind": "audio", "name": "Take", "format": "mono"})).unwrap();
        let take = TrackId(made["tracks"][0].as_u64().unwrap());
        t.app.run("options.monitor_armed", json!({"value": false})).unwrap();
        t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
        Rig { t, driver, gate, take, blocks: 0, _clock: clock, _held: held, _dir: dir }
    }

    /// One device cycle: the input's block, then the output's, on a thread of the driver's own.
    fn cycle(&mut self) {
        let first = self.blocks * BLOCK;
        let data: Vec<f32> = (first..first + BLOCK).flat_map(|f| [sample(f); 2]).collect();
        let driver = &self.driver;
        std::thread::scope(|s| {
            s.spawn(|| {
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let n = BLOCK as usize;
                assert!(driver.pump_capture(n, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 2 * BLOCK as usize];
                driver.pump_render(n, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        self.blocks += 1;
    }

    /// `n` device cycles, a host frame after each. With the worker running (`keep_up`), every
    /// [`LANE_SLACK`] blocks the rig waits until it took every observation: the lane never fills.
    fn run(&mut self, n: u64, keep_up: bool) {
        for _ in 0..n {
            self.cycle();
            if keep_up && self.blocks.is_multiple_of(LANE_SLACK) {
                self.settle();
            }
            self.t.frames(1);
        }
    }

    /// Waits until the worker took every observation the lane did not refuse; returns the refused.
    fn settle(&mut self) -> u64 {
        let (t, blocks) = (&mut self.t, self.blocks);
        let mut dropped = 0;
        transit_rt::testing::stall::until("the clock worker took every observation in the lane", || {
            let (taken, refused) = taken_and_dropped(t);
            dropped = refused;
            taken + refused == blocks
        });
        dropped
    }

    /// The clips on the recording track.
    fn clips(&self) -> Vec<transit_model::Clip> {
        self.t.app.engine.session().track(self.take).unwrap().playlists.iter().flat_map(|p| p.clips.iter().cloned()).collect()
    }

    /// Records `TAKE` blocks with the worker keeping up, Stops, and returns where the take landed:
    /// its clip's start less the recording's, and the input frame that sounds at the clip's start
    /// less the first frame of the cycle after the press. The recording must have started on that
    /// frame: a late start fails here, however well its take is placed.
    fn placed_take(&mut self) -> (i64, i64) {
        let before = self.clips().len();
        let pressed = self.blocks * BLOCK;
        self.t.app.run("transport.record", json!({})).unwrap();
        self.run(TAKE, true);
        let t = &mut self.t;
        transit_rt::testing::stall::until("the start is placed, or its pass ends", || {
            t.frames(1);
            t.app.take_plan.is_none() || t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some())
        });
        assert!(t.app.take_plan.is_some(), "the start was not placed: {}", t.app.status.last_text());
        let start = t.app.recorder.as_ref().unwrap().applied_start().expect("recording started");
        assert_eq!(start.output_frame, pressed, "the recording started on the first frame after the press");
        t.app.run("transport.stop", json!({})).unwrap();
        self.run(15, true);
        let clips = self.clips();
        assert_eq!(clips.len(), before + 1, "one placed take: {}", self.t.app.status.last_text());
        let clip = clips.last().unwrap();
        let ClipContent::Audio { source, offset, .. } = &clip.content else { panic!("an audio take") };
        let path = std::path::PathBuf::from(&self.t.app.engine.session().source(*source).unwrap().path);
        let at_start = decoded(&path)[usize::try_from(*offset).unwrap()];
        let frame = (at_start * (1 << 20) as f32) as i64;
        (clip.start - start.position.sample, frame - i64::try_from(pressed).unwrap())
    }
}

/// The first channel of the WAV file at `path`.
fn decoded(path: &std::path::Path) -> Vec<f32> {
    let (_, buffer) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
    buffer.channels[0].clone()
}

/// The lane really overflows; the start it swallowed is refused and said, its audio kept; the next
/// recording in the same session is placed as if nothing had happened.
#[test]
fn a_start_among_dropped_observations_is_refused_kept_and_the_next_one_is_placed() {
    let mut rig = Rig::new("overflow");
    rig.run(IDLE, true);
    assert_eq!(rig.settle(), 0, "nothing dropped while the worker runs");

    let gate = rig.gate.clone();
    let held = gate.hold();
    rig.run(BEFORE_PRESS, false);
    let pressed = rig.blocks * BLOCK;
    rig.t.app.run("transport.record", json!({})).unwrap();
    rig.run(TAKE, false);
    assert!(rig.t.app.recorder.as_ref().unwrap().applied_start().is_some(), "the recording started while the worker was held");
    assert!(rig.t.app.take_plan.is_some(), "nothing refuses the start until the worker runs");
    drop(held);

    // (1) A real overflow: of the blocks delivered to a held worker, the lane kept its capacity and
    // refused every later one, the start's own among them.
    assert_eq!(rig.settle(), BEFORE_PRESS + TAKE - LANE, "observations dropped by the full lane");

    // The next block's observation shows the worker the hole.
    let held = gate.hold();
    rig.run(1, false);
    drop(held);
    let t = &mut rig.t;
    transit_rt::testing::stall::until("the refusal is said, or the start is placed", || {
        t.frames(1);
        t.app.status.last_text().contains(REASON) || t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some())
    });

    // (2) Refused, and the musician is told so at once with the reason. A refused start does not
    // end the recording: it goes on until Stop, whose report says it in the product's own sentence.
    assert!(t.app.status.last_text().contains(REASON), "the start was placed, not refused");
    assert!(t.app.take_plan.is_some(), "a refused start does not end the recording");
    rig.run(AFTER_REFUSAL, true);
    let t = &mut rig.t;
    t.app.run("transport.stop", json!({})).unwrap();
    transit_rt::testing::stall::until("Stop ends the pass", || {
        t.frames(1);
        t.app.take_plan.is_none()
    });
    let session = t.app.engine.session();
    let [UnplacedTake::File { path, reason, .. }] = session.unplaced_takes.as_slice() else {
        panic!("one take kept unplaced: {:?}", session.unplaced_takes)
    };
    assert_eq!(*reason, transit_engine::io::refused_start_reason(REASON), "the kept take is listed with the reason");
    let path = std::path::PathBuf::from(path);
    let unplaced = transit_playback::record::Unplaced { reason: REASON.into(), kept: vec![(rig.take, path.clone())], ..Default::default() };
    let said = crate::host::refused_start_note(&unplaced, false);
    let status = t.app.status.last_text();
    assert!(status.starts_with(&said), "the status line says {said:?} first: {status:?}");
    assert!(status.contains(&path.display().to_string()), "and names the kept file: {status:?}");
    assert_eq!(t.app.status.shown(), status, "that report is the line on screen");

    // (3) The audio is preserved, whole and unplaced: every frame from the press to Stop.
    assert!(rig.clips().is_empty(), "nothing is placed");
    let expected: Vec<f32> = (pressed..pressed + (TAKE + 1 + AFTER_REFUSAL) * BLOCK).map(sample).collect();
    let kept = decoded(&path);
    assert_eq!(kept.len(), expected.len(), "the kept file's length in frames");
    assert_eq!(kept.iter().zip(&expected).position(|(a, b)| a != b), None, "the first kept frame that is not what was played");

    // (4) Recovery: once the refused pass has stopped, the same session starts its next recording
    // on the press and places it, as the control does its first.
    rig.run(STOP_SETTLES, true);
    let dropped = rig.settle();
    let recovered = rig.placed_take();
    assert_eq!(rig.settle(), dropped, "nothing dropped since the worker caught up");
    assert_eq!(rig.t.app.engine.session().unplaced_takes.len(), 1, "the refused take stays kept");
    assert_eq!(recovered, (0, 0), "the first frame after the press sounds at the recording's start");
}

/// Control: the same session and the same blocks with a worker never held. Nothing is dropped and
/// the first recording is placed, where the recovered one above lands.
#[test]
fn the_same_session_with_a_running_worker_drops_nothing_and_places_its_first_take() {
    let mut rig = Rig::new("control");
    rig.run(IDLE + BEFORE_PRESS, true);
    assert_eq!(rig.placed_take(), (0, 0));
    assert_eq!(rig.settle(), 0, "nothing dropped");
    assert!(rig.t.app.engine.session().unplaced_takes.is_empty(), "nothing refused");
}
