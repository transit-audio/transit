//! #846, a clock worker that does not run for longer than the take writer's pre-start history
//! holds. The start is applied; its mapping can only be published once the worker runs. Until then
//! the writer drains the capture into a bounded history (four seconds), which lets go of its oldest
//! frames: the take's own beginning.
//!
//! The input is opened by the recorder itself on a scripted driver, with its real clock worker held
//! still by [`held::WorkerGate`], and the blocks go through the real input callback and the take
//! writer's own functions. The writer's loop is stepped here, one drain per block, so how much it
//! drained while the worker was held is a number of blocks, never a time.
//!
//! Two contracts are pinned apart, each at both buffer sizes; which one binds awaits the
//! maintainer's ruling:
//! - **every frame**: every frame captured from the applied start is in the take, placed or not;
//! - **reported**: a take may lose its beginning, but its reason then says how much, in frames and
//!   milliseconds. Never a silent truncation.
//!
//! The first implies the second. Neither holds today. The last test is the same loss on a punch's
//! press lead, on a take that is placed.
use super::*;
use crate::device_clock::{Quality, Stamp, held, stepped};
use transit_audio_backend as ab;

const RATE: u64 = 48_000;
const T0: u64 = 1_000_000_000;
/// The frames the pre-start history holds: four seconds, as in a recorder.
const HELD_FRAMES: u64 = 4 * RATE;
/// The start lies this many frames after the first frame captured after arm.
const START: u64 = 200;
/// The punch: pressed 40 ms before arm, latched 100 ms after it, so that the history, which lets go
/// of the first 80 ms after arm, still holds the latch itself.
const PRESS_BEFORE_ARM: u64 = 1_920;
const PUNCH_START: u64 = 4_800;
/// Blocks after the worker runs again.
const AFTER: u64 = 2;

fn ns(frames: u64) -> u64 {
    frames * 1_000_000_000 / RATE
}

fn ms(frames: u64) -> f64 {
    frames as f64 * 1e3 / RATE as f64
}

/// Mono frames whose value is their device frame, scaled into range.
fn frames(range: std::ops::Range<u64>) -> Vec<f32> {
    range.map(|f| f as f32 / 1e6).collect()
}

/// An input whose clock worker the test holds.
struct Input {
    recorder: Recorder,
    fake: ab::fake::FakeBackend,
    clock: stepped::HostClock,
    gate: held::WorkerGate,
    block: u64,
    /// Blocks delivered so far.
    blocks: u64,
}

impl Input {
    fn open(block: u64) -> Input {
        let (clock, gate) = (stepped::HostClock::new(T0), held::WorkerGate::default());
        let _installed = (stepped::install(&clock), held::install(&gate));
        let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
        let fake = ab::fake::FakeBackend::new(format).named("ALSA", "pipewire").with_capture(1, false);
        let recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
        Input { recorder, fake, clock, gate, block, blocks: 0 }
    }

    /// The next block: frame `f` was captured at host time `T0` plus `f`'s duration, and the block
    /// is delivered as its last frame ends.
    fn deliver(&mut self) {
        let first = self.blocks * self.block;
        let callback = ns(first + self.block);
        self.clock.set(T0 + callback + 1_000_000);
        let stamp = Stamp {
            host_callback_ns: T0 + callback,
            backend_callback_ns: callback as i64,
            backend_frame_ns: ns(first) as i64,
            quality: Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        };
        let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
        let data = frames(first..first + self.block);
        assert!(self.fake.pump_capture(self.block as usize, stamp, format, &mut ab::fake::SliceSource { data: &data, channels: 1 }));
        self.blocks += 1;
    }

    /// Waits until the running worker's map has observed the last block: the lane is empty.
    fn settle(&mut self) {
        let delivered = self.blocks * self.block;
        let recorder = &mut self.recorder;
        transit_rt::testing::stall::until("the input's clock worker observes the last block", || {
            recorder.clock_report().unwrap().map.is_some_and(|map| *map.frame_range().end() >= delivered + RATE / 10)
        });
    }
}

/// What a pass kept.
struct Pass {
    /// The kept file's frames (none: no file).
    kept: Option<Vec<f32>>,
    /// Why it is kept not placed (none: it is placed).
    not_placed: Option<String>,
    error: Option<String>,
    /// The start's input frame, when the worker placed it.
    placed_at: Option<u64>,
    /// The first frame captured after arm, and the end of the last block the capture admitted.
    armed_at: u64,
    end: u64,
    /// The start's input frame as applied: the host time it was given, on the scripted line.
    start: u64,
    /// Frames the writer drained while the worker was held.
    behind: u64,
    /// The writer's decision on the press lead (a punch only).
    press: Option<press::PressDecision>,
}

/// One pass: the worker runs for the 1.2 s before arm, is held from arm while the writer drains
/// `behind` blocks, then runs again and decides the start; `AFTER` more blocks follow, then Stop.
fn pass(tag: &str, block: u64, behind: u64) -> Pass {
    pass_with(tag, block, behind, START, None)
}

/// [`pass`] with the start `start_after` frames after the first frame captured after arm and, for a
/// punch in on the fly, its press `pressed_before` frames before that frame.
fn pass_with(tag: &str, block: u64, behind: u64, start_after: u64, pressed_before: Option<u64>) -> Pass {
    let mut input = Input::open(block);
    let warm = (RATE + RATE / 5).div_ceil(block);
    for k in 1..=warm {
        input.deliver();
        // Well under the observation lane's capacity, and past the 100 ms a first map needs.
        if k.is_multiple_of(100) || k == warm {
            input.settle();
        }
    }
    let gate = input.gate.clone();
    let held = gate.hold();

    let path = transit_test_support::TestDir::file(tag, "wav");
    let kept_apart = transit_model::refused_start_file(&path);
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&kept_apart);
    let mut takes = vec![TakeWriter::create(TrackId(1), vec![0], path.to_path_buf(), RATE as u32).unwrap()];
    input.recorder.shared.start_capture();
    let armed_at = input.blocks * block;
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(846));
    let reader = match pressed_before {
        Some(before) => control.prepare_pressed(start::Press { host_ns: T0 + ns(armed_at - before), fallback: None }),
        None => control.prepare(),
    }
    .unwrap();
    let input_start = input.recorder.clock.as_mut().unwrap().prepare_recording(reader.clone()).unwrap();
    let watch = input_start.watch();
    let history = start::History::for_input(RATE as u32, 1).with_early_cap(RATE / 10);
    let mut writer = Some(WriterStart::new(reader.clone(), history, input_start));
    let point = start::Point {
        host_ns: T0 + ns(armed_at + start_after),
        output_frame: 9_000,
        position: crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 },
    };
    assert!(publisher.start_placed(reader.ticket(), point, None, false), "the start is applied as the take is armed");

    let mut end = armed_at;
    let mut step = |input: &mut Input, takes: &mut Vec<TakeWriter>| {
        if input.recorder.shared.armed() {
            end = (input.blocks + 1) * block;
        }
        input.deliver();
        let mut drained = Vec::new();
        let _ = input.recorder.shared.drain_capture(&mut drained);
        write_block(&input.recorder.shared, &mut writer, takes, &drained, 1);
    };
    for _ in 0..behind {
        step(&mut input, &mut takes);
    }
    assert_eq!((watch.frame(), takes[0].frames), (Ok(None), 0), "nothing is decided or written while the worker is held");
    drop(held);
    // The worker's bounded wait passes on the stepped clock, if its evidence leaves it waiting.
    let clock = input.clock.clone();
    transit_rt::testing::stall::until("the released worker decides the start", || {
        clock.set(clock.now_ns() + 5_000_000);
        watch.frame() != Ok(None)
    });
    let placed_at = watch.frame().ok().flatten();
    for _ in 0..AFTER {
        step(&mut input, &mut takes);
    }
    input.recorder.shared.stop_capture();
    assert_eq!(input.recorder.shared.dropped.load(Ordering::Relaxed), 0, "the capture ring refused nothing: the writer kept up");
    let ((done, error), refused) = close_pass(takes, writer);
    let not_placed = refused.as_ref().map(|u| u.reason.clone()).or_else(|| input.recorder.shared.unplaced.lock().unwrap().clone());
    let file = done.first().map(|(_, file)| file.clone()).or_else(|| refused.and_then(|u| u.kept.first().map(|(_, file)| file.clone())));
    let kept = file.map(|file| decode(&file).remove(0));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&kept_apart);
    let press = input.recorder.press_decision();
    Pass { kept, not_placed, error, placed_at, armed_at, end, start: armed_at + start_after, behind: behind * block, press }
}

impl Pass {
    /// The input frame the kept audio begins at, once it is known to be one unbroken run of the
    /// input up to the last block (`end`: nothing kept).
    fn begins_at(&self, tag: &str) -> u64 {
        assert_eq!(self.error, None, "{tag}: the take is not a failed one");
        let kept = self.kept.as_deref().unwrap_or_default();
        let from = self.end - kept.len() as u64;
        assert!(kept == frames(from..self.end), "{tag}: the kept audio is the input's, unbroken, from frame {from} to the end");
        if let (None, Some(at)) = (&self.not_placed, self.placed_at) {
            assert!(at.abs_diff(self.start) <= 1, "{tag}: placed at input frame {at}, not {}", self.start);
        }
        from
    }

    /// What happened, for a failure.
    fn story(&self, tag: &str, from: u64) -> String {
        let listed = self.not_placed.as_ref().map_or("placed".to_string(), |why| format!("kept, not placed, for {why:?}"));
        let (arm, start) = (from.saturating_sub(self.armed_at), from.saturating_sub(self.start));
        format!(
            "{tag}: the writer drained {} frames ({:.0} ms) while the clock worker was held; the take is {listed}; it begins {arm} frames ({:.1} ms) after the first frame captured after arm and {start} frames ({:.1} ms) after its applied start",
            self.behind,
            ms(self.behind),
            ms(arm),
            ms(start)
        )
    }

    /// Contract "every frame": nothing captured from the applied start on is missing. The input's
    /// timing gives the start within a frame.
    fn assert_every_frame(&self, tag: &str) {
        let from = self.begins_at(tag);
        assert!(from <= self.start + 1, "{}: captured audio is missing from the take", self.story(tag, from));
    }

    /// Contract "reported": a take that begins after its applied start names the loss in its
    /// reason. The loss is counted as a not placed take's contents are, from the first frame
    /// captured after arm: frames (digit grouping allowed) and whole milliseconds.
    fn assert_loss_is_reported(&self, tag: &str) {
        let from = self.begins_at(tag);
        if from <= self.start + 1 {
            return;
        }
        let lost = from - self.armed_at;
        let said = self.not_placed.clone().unwrap_or_default().replace(',', "");
        let names = |number: String| said.split(|c: char| !c.is_ascii_digit()).any(|word| word == number);
        assert!(
            names(lost.to_string()) && names(format!("{:.0}", ms(lost))),
            "{}: its reason does not say that {lost} frames ({:.0} ms) are missing",
            self.story(tag, from),
            ms(lost)
        );
    }
}

/// The issue's case: 5,760-frame blocks (120 ms at 48 kHz), 34 of them drained while the worker is
/// held, 3,840 frames more than the history holds.
fn large(tag: &str) -> Pass {
    const BLOCK: u64 = 5_760;
    const BEHIND: u64 = 34;
    assert_eq!(BEHIND * BLOCK - HELD_FRAMES, 3_840);
    pass(tag, BLOCK, BEHIND)
}

/// The same span at 64-frame blocks. The observation lane (128 blocks, 171 ms here) also overflows
/// long before the history does; the observations it kept are the ones around the start.
fn small(tag: &str) -> Pass {
    const BLOCK: u64 = 64;
    const BEHIND: u64 = 3_060;
    assert_eq!(BEHIND * BLOCK - HELD_FRAMES, 3_840);
    pass(tag, BLOCK, BEHIND)
}

/// Pins the contract "every frame" (the issue's "Captured audio is always kept"). Whether it or
/// "reported" binds awaits a ruling.
#[test]
#[ignore = "#846: reproduces a defect (a held clock worker costs the take its first frames); unignore with the fix"]
fn a_worker_held_past_the_history_at_a_large_buffer_keeps_every_frame_from_the_start() {
    large("starved-large-every").assert_every_frame("5,760-frame blocks");
}

/// Pins the contract "every frame", at the small buffer. Whether it or "reported" binds awaits a
/// ruling.
#[test]
#[ignore = "#846: reproduces a defect (a held clock worker costs the take its first frames); unignore with the fix"]
fn a_worker_held_past_the_history_at_a_small_buffer_keeps_every_frame_from_the_start() {
    small("starved-small-every").assert_every_frame("64-frame blocks");
}

/// Pins only the contract "reported" (the ruling's "Silent truncation is not acceptable"): the
/// beginning may be missing if the take's reason says how much. Whether this is enough, or "every
/// frame" binds, awaits a ruling.
#[test]
#[ignore = "#846: reproduces a defect (a take that lost its first frames does not say so); unignore with the fix"]
fn a_worker_held_past_the_history_at_a_large_buffer_reports_a_missing_beginning() {
    large("starved-large-said").assert_loss_is_reported("5,760-frame blocks");
}

/// Pins only the contract "reported", at the small buffer. Whether this is enough, or "every
/// frame" binds, awaits a ruling.
#[test]
#[ignore = "#846: reproduces a defect (a take that lost its first frames does not say so); unignore with the fix"]
fn a_worker_held_past_the_history_at_a_small_buffer_reports_a_missing_beginning() {
    small("starved-small-said").assert_loss_is_reported("64-frame blocks");
}

/// The same loss on a punch in on the fly, whose take is placed: held from arm, the worker maps the
/// latch once the history has let go of the press lead's first frames, and the take starts at the
/// earliest frame left.
///
/// Pins the contract "every frame" for a press lead. Unlike the takes above this one is not silent:
/// the writer's decision and the file's descriptor say SHORTENED, and Stop tells the musician that
/// the beginning was unavailable (ADR 0073 amendment 2026-12-13, part 5), without the amount. The
/// maintainer approved keeping a shortened lead (2026-12-15), so whether the missing frames are a
/// defect at all awaits a ruling; the shortening itself is pinned as it is by
/// `a_latch_placed_after_the_buffer_let_go_of_the_leads_start_keeps_what_it_holds_shortened`.
#[test]
#[ignore = "#846: a held clock worker shortens a punch's press lead on a placed take (reported, without the amount); awaits a ruling"]
fn a_worker_held_past_the_history_keeps_a_placed_punchs_whole_press_lead() {
    let pass = pass_with("starved-punch", 5_760, 34, PUNCH_START, Some(PRESS_BEFORE_ARM));
    let from = pass.begins_at("a punch");
    assert_eq!(pass.not_placed, None, "the punch's take is placed");
    let decision = pass.press.expect("the writer decided the press lead");
    let press = pass.armed_at - PRESS_BEFORE_ARM;
    let missing = from.saturating_sub(press);
    assert!(
        missing <= 1,
        "the writer drained {} frames ({:.0} ms) while the clock worker was held; the punch's take is placed, but the first {missing} frames ({:.1} ms) after its press are missing: {} of {} lead frames kept; the writer's decision says shortened: {}",
        pass.behind,
        ms(pass.behind),
        ms(missing),
        decision.lead_frames,
        PRESS_BEFORE_ARM + PUNCH_START,
        decision.flags & transit_audio_io::take_origin::flags::SHORTENED != 0
    );
}

/// Control: the same pass with the worker held for as many whole blocks as the history holds. The
/// start is decided as late as the history allows and nothing is lost: a take not placed holds
/// everything captured after arm. At the large block, whose observations all fit the lane, the take
/// is placed.
#[test]
fn a_worker_held_within_the_history_loses_nothing() {
    for (tag, block) in [("5,760-frame blocks", 5_760), ("64-frame blocks", 64)] {
        let pass = pass(&format!("starved-within-{block}"), block, HELD_FRAMES / block);
        pass.assert_every_frame(tag);
        let from = pass.begins_at(tag);
        if pass.not_placed.is_some() {
            assert_eq!(from, pass.armed_at, "{tag}: not placed, from the first frame captured after arm");
        } else {
            assert_eq!(Some(from), pass.placed_at, "{tag}: placed, from its start");
        }
        if block == 5_760 {
            assert_eq!(pass.not_placed, None, "{tag}: placed");
        }
    }
}
