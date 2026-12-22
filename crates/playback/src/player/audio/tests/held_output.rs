//! #846 with #880: an output clock worker that does not run, on a session whose input is a device
//! of its own. The output's map expires 100 ms after its newest observation, whatever the
//! observation lane still holds; Record then waits a second of output frames for a map and fails.
//! The input's driver delivers all along and its own clock stays current: what is missing is where
//! the performance goes, not the performance.
//!
//! Everything but the devices is real: the audio thread's own transport and callback, both clock
//! workers, the recorder's input callback and its take writer. The output's worker is held still by
//! [`held::WorkerGate`]; host time is stepped, one block a cycle, so the second of waiting is
//! output frames, never time spent here.
//!
//! The contract: input delivered after Record was accepted is kept. A start that cannot be placed
//! keeps it not placed, with a reason.
use super::*;
use crate::device_clock::{self, MaintainedClock, OBSERVATIONS, Observer, Quality, Stamp, held, stepped};
use crate::record::Recorder;
use transit_audio_backend as ab;
use transit_model::TrackId;

const RATE: u64 = 48_000;
const T0: u64 = 1_000_000_000;
const BLOCK: u64 = 512;
/// Cycles before Record with both workers running (1.17 s: the input's evidence for a start).
const WARM: u64 = 110;
/// Cycles the output's worker has missed at the press: 128 ms, past its map's 100 ms.
const EXPIRE: u64 = 12;
/// Cycles after the press at most: past the second a start waits, and with [`EXPIRE`] still within
/// the observation lane, so no observation is dropped in this module.
const PASS: u64 = 110;
const _: () = assert!(EXPIRE + PASS <= OBSERVATIONS as u64 && PASS * BLOCK > RATE);

fn ns(frames: u64) -> u64 {
    frames * 1_000_000_000 / RATE
}

fn ms(frames: u64) -> u64 {
    frames * 1_000 / RATE
}

/// Mono frames whose value is their device frame, scaled into range.
fn frames(range: std::ops::Range<u64>) -> Vec<f32> {
    range.map(|f| f as f32 / 1e6).collect()
}

/// The stamp of block `k` on either device: called back as the block's last frame ends, its first
/// input frame captured a block before that, its first output frame presented a block after.
fn stamp(k: u64, direction: Direction) -> Stamp {
    let callback = ns((k + 1) * BLOCK);
    let frame = if direction == Direction::Input { ns(k * BLOCK) } else { ns((k + 2) * BLOCK) };
    Stamp {
        host_callback_ns: T0 + callback,
        backend_callback_ns: callback as i64,
        backend_frame_ns: frame as i64,
        quality: Quality::BackendEstimate,
        offset_uncertainty_ns: None,
        discontinuity: false,
    }
}

/// An output and an input that are two devices, each with its own clock worker.
struct Rig {
    clock: stepped::HostClock,
    /// Holds the output's worker only.
    gate: held::WorkerGate,
    output: MaintainedClock,
    observer: Observer,
    control: Control<Command, ActionResult>,
    audio: Audio,
    starts: start::Control,
    recorder: Recorder,
    input: ab::fake::FakeBackend,
    /// Cycles so far.
    cycles: u64,
}

/// What became of a pass.
struct Kept {
    takes: usize,
    audio: Option<Vec<f32>>,
    reason: Option<String>,
    problem: Option<String>,
}

impl Rig {
    fn new() -> Rig {
        let (clock, gate) = (stepped::HostClock::new(T0), held::WorkerGate::default());
        let _stepped = stepped::install(&clock);
        let (callback, reader) = device_clock::stream_clock(Direction::Output, RATE as u32).unwrap();
        let output = {
            let _held = held::install(&gate);
            MaintainedClock::start(reader).unwrap()
        };
        let input =
            ab::fake::FakeBackend::new(ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32)).named("ALSA", "pipewire").with_capture(1, false);
        let recorder = Recorder::open_through(&crate::AudioConfig::default(), &input).unwrap();
        let (control, mut audio, _shared) = fixture(RATE as u32);
        let (starts, publisher) = start::pair(transit_mix::EngineEpoch(1));
        audio.transport.record_start = publisher;
        audio.transport.clock_key = output.key();
        Rig { clock, gate, output, observer: callback.observer, control, audio, starts, recorder, input, cycles: 0 }
    }

    /// One block of each device. The output's callback reads its clock's newest snapshot as the
    /// audio thread's reader does: a map only while it is valid at the callback's host time.
    fn cycle(&mut self) {
        let k = self.cycles;
        self.clock.set(T0 + ns((k + 1) * BLOCK) + 1_000_000);
        let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
        let data = frames(k * BLOCK..(k + 1) * BLOCK);
        let mut source = ab::fake::SliceSource { data: &data, channels: 1 };
        assert!(self.input.pump_capture(BLOCK as usize, stamp(k, Direction::Input), format, &mut source));
        assert!(self.observer.record(BLOCK as usize, stamp(k, Direction::Output)), "cycle {k}: the output's lane takes every observation");
        self.audio.transport.clock_map = self.output.report().map;
        self.audio.transport.clock_now = Some(self.clock.now_ns());
        fill(&mut self.audio, &mut [0.0; 2 * BLOCK as usize]);
        self.control.service(&mut make);
        self.cycles += 1;
    }

    /// Cycles once, and every fourth cycle waits until the running workers have observed it.
    fn run(&mut self, output_runs: bool) {
        self.cycle();
        // A first map needs 100 ms of observations.
        if self.cycles < 16 || !self.cycles.is_multiple_of(4) {
            return;
        }
        let end = self.cycles * BLOCK + RATE / 10;
        let observed = |map: Option<device_clock::ClockMap>| map.is_some_and(|map| *map.frame_range().end() >= end);
        let (recorder, output) = (&mut self.recorder, &mut self.output);
        transit_rt::testing::stall::until("the running clock workers observe the last block", || {
            observed(recorder.clock_report().unwrap().map) && (!output_runs || observed(output.report().map))
        });
    }

    /// Record from the session's start into a take at `path`: prepared by the recorder, sent to
    /// the audio thread, applied at the next callback.
    fn press(&mut self, path: &std::path::Path) -> start::Reader {
        let reader = self.starts.prepare().unwrap();
        self.recorder.prepare_origin(vec![(TrackId(1), vec![0], path.to_path_buf())], reader.clone(), None).unwrap();
        let record = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
        self.control.send_action(record, true).unwrap();
        reader
    }

    /// Stop: the take writer ends and hands over what it kept.
    fn finish(self) -> Kept {
        let Rig { clock, control, audio, mut recorder, .. } = self;
        // A placement's bounded wait passes on the stepped clock.
        transit_rt::testing::stall::until("the start's placement is decided", || {
            clock.set(clock.now_ns() + 5_000_000);
            !recorder.placement_pending()
        });
        let (takes, problem) = recorder.finish();
        let refused = recorder.take_unplaced();
        let reason = refused.as_ref().map(|u| u.reason.clone()).or_else(|| recorder.unplaced());
        let file = takes.first().map(|(_, file)| file.clone()).or_else(|| refused.and_then(|u| u.kept.first().map(|(_, file)| file.clone())));
        let audio_kept = file.map(|file| {
            let samples = transit_audio_io::decode(&std::fs::read(&file).unwrap(), None).unwrap().1.channels.remove(0);
            std::fs::remove_file(&file).unwrap();
            samples
        });
        control.retire(audio.plans, audio.actions);
        Kept { takes: takes.len(), audio: audio_kept, reason, problem }
    }
}

/// Record pressed while the output's worker does not run. The input delivers every block and its
/// own clock is current, so the performance can be captured; only its placement cannot be known.
#[test]
#[ignore = "#846: reproduces a defect (without an output clock a separate input's performance is not kept at all); unignore with the fix"]
fn a_record_press_without_an_output_clock_keeps_what_a_separate_input_delivered() {
    let mut rig = Rig::new();
    for _ in 0..WARM {
        rig.run(true);
    }
    let gate = rig.gate.clone();
    let held = gate.hold();
    for _ in 0..EXPIRE {
        rig.run(false);
    }
    assert!(rig.output.report().map.is_none(), "the output's map has expired");
    let path = transit_test_support::TestDir::file("held-output", "wav");
    let armed_at = rig.cycles * BLOCK;
    let reader = rig.press(&path);
    let mut waited = false;
    for _ in 0..PASS {
        rig.run(false);
        waited |= reader.status() == start::Status::Waiting;
        if matches!(reader.status(), start::Status::Failed(_)) {
            break;
        }
    }
    // What was possible: the input delivered every frame, and its clock never went.
    let end = rig.cycles * BLOCK;
    assert_eq!(rig.recorder.input_history().committed().map(|c| c.end), Some(end), "the input delivered every block");
    assert!(rig.recorder.clock_report().unwrap().map.is_some(), "the input's own clock is current");
    let ended = reader.status();
    drop(held);
    let kept = rig.finish();
    let pass = format!(
        "Record waited for the output's clock: {waited}; the start ended {ended:?} after {} ms, with every observation still in the lane; the input delivered {} frames ({} ms) after the press",
        ms(end - armed_at),
        end - armed_at,
        ms(end - armed_at)
    );
    // The stated cause, before the contract: a start that ended for any other reason is a fault of
    // this rig, not the reproduction (a start that kept the performance may end otherwise). That the
    // map expired with no observation dropped is asserted where each is offered ([`Rig::cycle`]).
    assert!(waited, "Record waits for the output's clock: {pass}");
    if kept.audio.is_none() {
        assert_eq!(ended, start::Status::Failed(start::StartFailure::Clock), "nothing kept, and not for the clock: {pass}");
    }
    let Some(audio) = kept.audio else {
        panic!("{pass}; nothing was kept: {} takes, reason {:?}, problem {:?}", kept.takes, kept.reason, kept.problem)
    };
    assert_eq!(audio.len() as u64, end - armed_at, "{pass}; the kept frames");
    assert!(audio == frames(armed_at..end), "{pass}; the kept audio is what was played");
    assert!(kept.reason.is_some(), "{pass}; kept not placed, with a reason");
}

/// Control: the same devices and the same press with both workers running. The start applies on the
/// output's map and the take is placed at the input frame captured when it was presented.
#[test]
fn the_same_press_with_an_output_clock_records_and_places_the_take() {
    let mut rig = Rig::new();
    for _ in 0..WARM + EXPIRE {
        rig.run(true);
    }
    let path = transit_test_support::TestDir::file("running-output", "wav");
    let reader = rig.press(&path);
    // Long enough for the evidence after the start that places it.
    for _ in 0..60 {
        rig.run(true);
    }
    let start::Status::Started(point) = reader.status() else { panic!("the start applied: {:?}", reader.status()) };
    let end = rig.cycles * BLOCK;
    let kept = rig.finish();
    assert_eq!((kept.takes, &kept.reason, &kept.problem), (1, &None, &None), "one placed take");
    let audio = kept.audio.unwrap();
    let first = end - audio.len() as u64;
    let presented = (point.host_ns - T0) * RATE / 1_000_000_000;
    assert!(first.abs_diff(presented) <= 1, "the take begins at input frame {first}; the start was presented at {presented}");
    assert!(audio == frames(first..end), "every frame from the start on");
}
