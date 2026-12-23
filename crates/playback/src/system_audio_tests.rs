use super::*;
use std::collections::VecDeque;
use std::ops::Range;
use transit_audio_backend::fake::{FakeBackend, SliceSource};
use transit_rt::testing::measure;

/// A ring, its observation queue and its counters as `try_open` makes them, for driving the reader
/// directly.
fn ring(rate: u32) -> (rtrb::Producer<f32>, rtrb::Producer<rate::Obs>, Source) {
    let (producer, queue) = rtrb::RingBuffer::new(ring_samples(rate));
    let (stamp_producer, stamps) = rtrb::RingBuffer::new(STAMPS);
    (producer, stamp_producer, Source { queue, stamps, status: Arc::new(Status::default()), rate })
}

/// Push `frames` frames of a `hz` sine at `rate`, continuing from frame `start`, both sides equal.
fn push_sine(producer: &mut rtrb::Producer<f32>, start: u64, frames: u64, hz: f64, rate: u32) {
    for n in start..start + frames {
        let x = (std::f64::consts::TAU * hz * n as f64 / f64::from(rate)).sin() as f32;
        producer.push(x).unwrap();
        producer.push(x).unwrap();
    }
}

/// Convert one second of a 1 kHz sine from `from` to `to` in 128-frame device blocks, the producer
/// keeping pace at the nominal ratio (deterministically: no threads, no clocks, no timestamps),
/// and return the left side of the output.
fn convert(from: u32, to: u32) -> (Vec<f32>, Arc<Status>) {
    let (mut producer, _, mut source) = ring(from);
    let status = Arc::clone(&source.status);
    let mut resampler = Resampler::new(from, to);
    let mut pushed = 0u64;
    let mut out = Vec::new();
    let mut block = vec![0.0; 256];
    // The endpoint is ahead by twice the margin: more than the target (margin, one packet and one
    // callback), so the reader primes on the first block.
    let lead = 2 * target_frames(from) as u64;
    for i in 0..(u64::from(to) / 128 + 20) {
        let due = (i + 1) * 128 * u64::from(from) / u64::from(to) + lead;
        push_sine(&mut producer, pushed, due - pushed, 1_000.0, from);
        pushed = due;
        resampler.begin(&mut source, 128, None);
        resampler.pull(&mut source.queue, &mut block, &status);
        out.extend(block.as_chunks::<2>().0.iter().map(|f| f[0]));
    }
    (out, status)
}

/// Rising zero crossings in `x`.
fn rising(x: &[f32]) -> usize {
    x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
}

#[test]
fn the_endpoint_rate_converts_to_the_device_rate_44k1_to_48k_and_96k() {
    for to in [48_000, 96_000] {
        let (out, status) = convert(44_100, to);
        // Skip the priming block; then exactly one second of output at the device rate.
        let second = &out[256..256 + to as usize];
        let cycles = rising(second);
        assert!((999..=1_001).contains(&cycles), "44.1 kHz to {to}: a 1 kHz sine has {cycles} cycles in a second");
        let peak = second.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((0.99..=1.0).contains(&peak), "44.1 kHz to {to}: peak {peak}");
        assert_eq!(status.underrun.load(Ordering::Relaxed), 0, "44.1 kHz to {to}: the reader never ran dry");
        let drift = f64::from(status.drift_deci_ppm.load(Ordering::Relaxed)) / 10.0;
        assert!(drift.abs() < 50.0, "44.1 kHz to {to}: nominal clocks show {drift} ppm");
    }
}

#[test]
fn equal_rates_pass_the_samples_through() {
    let (mut producer, _, mut source) = ring(48_000);
    let status = Arc::clone(&source.status);
    let mut resampler = Resampler::new(48_000, 48_000);
    // The target: the 30 ms margin, one 10 ms packet (none seen yet) and the 128-frame callback.
    let target = target_frames(48_000) + packet_frames(48_000) + 128;
    for n in 0..target {
        producer.push(n as f32).unwrap();
        producer.push(-(n as f32)).unwrap();
    }
    let mut block = vec![0.0; 2 * 128];
    resampler.begin(&mut source, 128, None);
    assert_eq!(resampler.target, target);
    resampler.pull(&mut source.queue, &mut block, &status);
    for (n, frame) in block.as_chunks::<2>().0.iter().enumerate() {
        // At the target fill the trim is zero: the step is exactly 1, every position a whole frame,
        // and the frames come through as queued, bit for bit (#603).
        assert_eq!((frame[0].to_bits(), frame[1].to_bits()), ((n as f32).to_bits(), (-(n as f32)).to_bits()), "frame {n}: {frame:?}");
    }
    assert_eq!(status.discarded.load(Ordering::Relaxed), 0);
}

/// Equal nominal rates whose clocks show no drift (no observation moves the estimate, and the ring
/// stays at its target in lockstep) keep a zero trim: every frame passes through bit for bit, for
/// as long as it runs, whatever the read pieces, and the reading allocates nothing (#603).
#[test]
fn equal_nominal_rates_with_zero_drift_pass_every_bit_through() {
    let (mut producer, _, mut source) = ring(48_000);
    let status = Arc::clone(&source.status);
    let mut resampler = Resampler::new(48_000, 48_000);
    // Deterministic IEEE-exact noise, with the awkward values at the start.
    let mut state = 7u32;
    let mut next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / 8_388_608.0 - 1.0
    };
    let mut input: Vec<f32> = (0..2 * 48_000 * 3).map(|_| next()).collect();
    input[..6].copy_from_slice(&[-0.0, 0.0, f32::from_bits(1), -1.0, 1.0, f32::MIN_POSITIVE]);
    let target = target_frames(48_000) + packet_frames(48_000) + 128;
    let mut pushed = 0;
    let mut push = |producer: &mut rtrb::Producer<f32>, frames: usize| {
        for &x in &input[2 * pushed..2 * (pushed + frames)] {
            producer.push(x).unwrap();
        }
        pushed += frames;
    };
    push(&mut producer, target);
    // Allocated before the measured callbacks: the test's own collection must not count.
    let mut out = Vec::with_capacity(2 * 128 * 1_000);
    let mut block = vec![0.0f32; 2 * 128];
    for i in 0..1_000 {
        let ((), heap) = measure(|| {
            resampler.begin(&mut source, 128, None);
            for piece in [1usize, 31, 96] {
                resampler.pull(&mut source.queue, &mut block[..2 * piece], &status);
                out.extend_from_slice(&block[..2 * piece]);
            }
        });
        assert!(heap.is_zero(), "callback {i}: the reader allocated {heap:?}");
        assert_eq!(resampler.trim, 0.0, "callback {i}: lockstep at the target keeps the trim at zero");
        push(&mut producer, 128);
    }
    let first = out.iter().zip(&input).position(|(a, b)| a.to_bits() != b.to_bits());
    assert_eq!(first, None, "first sample that did not pass through");
    assert_eq!(status.underrun.load(Ordering::Relaxed), 0);
}

/// The anchor rule (#603): a trim change moves the step at the next output frame and never the
/// position. Driven with a step that jumps at every callback (up to the 2,000 ppm limit and back,
/// and steps a hair apart) and reads cut into uneven pieces: the next position after a step change
/// is the one before it, bit for bit; the positions advance by the step at every frame, across
/// pieces and callbacks; and a 1 kHz tone comes out within the reader's passband bound of the tone
/// at those positions at every frame (a jump of a thousandth of a frame would be 0.5·ω·0.001 =
/// 6.5e-5 off, half the bound, and anything audible far more).
#[test]
fn a_trim_change_bends_the_position_and_never_moves_it() {
    use transit_math::f64 as m;
    const AMPLITUDE: f64 = 0.5;
    let tone = |n: f64| AMPLITUDE * m::sin(core::f64::consts::TAU * 1_000.0 * n / 48_000.0);
    let (mut producer, _, mut source) = ring(48_000);
    let status = Arc::clone(&source.status);
    let mut resampler = Resampler::new(48_000, 48_000);
    let mut pushed = 0u64;
    let mut push = |producer: &mut rtrb::Producer<f32>, frames: u64| {
        for n in pushed..pushed + frames {
            let x = tone(n as f64) as f32;
            producer.push(x).unwrap();
            producer.push(-x).unwrap();
        }
        pushed += frames;
    };
    push(&mut producer, 4_000);
    resampler.begin(&mut source, 128, None);
    assert!(resampler.primed);
    let steps = [1.0, 1.002, 0.998, 1.0 + 1e-12, 1.000_05, 0.999_95, 1.001_234_567, 0.998_765_432_1, 1.0];
    let bound = 10f64.powf(-73.0 / 20.0) * AMPLITUDE + 1e-6;
    let mut block = vec![0.0f32; 2 * 128];
    let (mut worst, mut checked) = (0.0f64, 0);
    let mut expected: Option<f64> = None;
    for (i, &step) in steps.iter().cycle().take(600).enumerate() {
        let before = resampler.absolute_position();
        resampler.set_step(step);
        assert_eq!(resampler.absolute_position().to_bits(), before.to_bits(), "callback {i}: the step change moved the position");
        for piece in [5usize, 64, 59] {
            for _ in 0..piece {
                let at = resampler.absolute_position();
                if let Some(e) = expected {
                    assert!((at - e).abs() < 1e-9, "callback {i}: position {at}, expected {e}");
                }
                expected = Some(at + step);
                resampler.pull(&mut source.queue, &mut block[..2], &status);
                // The first frames read the silence before the ring's front.
                if at > 2_000.0 {
                    let want = tone(at);
                    worst = worst.max((f64::from(block[0]) - want).abs()).max((f64::from(block[1]) + want).abs());
                    checked += 1;
                }
            }
        }
        push(&mut producer, 128);
    }
    eprintln!("trim changes: worst error against the tone {worst:.3e} over {checked} frames (bound {bound:.3e})");
    assert!(checked > 70_000);
    assert!(worst <= bound, "an output frame was {worst:.3e} off the tone at its position (bound {bound:.3e})");
    assert_eq!(status.underrun.load(Ordering::Relaxed), 0);
}

/// F5 of the #601 review: a resync (a ring four targets full) jumps ahead in the stream, and the
/// reader starts there with the stream's own frames behind its position, not silence: a 1 kHz tone
/// is within the reader's passband bound of the tone at every output frame right after the resync.
#[test]
fn a_resync_starts_with_the_streams_frames_behind_the_position() {
    use transit_math::f64 as m;
    const AMPLITUDE: f64 = 0.5;
    // A 44.1 kHz endpoint into a 48 kHz device: the positions after the resync are fractional, where
    // silence behind them would show (at a ratio near 1 they sit almost on whole frames).
    let tone = |n: f64| AMPLITUDE * m::sin(core::f64::consts::TAU * 1_000.0 * n / 44_100.0);
    let (mut producer, _, mut source) = ring(44_100);
    let status = Arc::clone(&source.status);
    let mut resampler = Resampler::new(44_100, 48_000);
    let mut pushed = 0u64;
    let mut push = |producer: &mut rtrb::Producer<f32>, frames: u64| {
        for n in pushed..pushed + frames {
            let x = tone(n as f64) as f32;
            producer.push(x).unwrap();
            producer.push(x).unwrap();
        }
        pushed += frames;
    };
    push(&mut producer, 4_000);
    resampler.begin(&mut source, 128, None);
    let mut frame = [0.0f32; 2];
    for _ in 0..300 {
        resampler.pull(&mut source.queue, &mut frame, &status);
    }
    // A burst far over four targets (about 7,500 frames): the next callback resynchronizes.
    push(&mut producer, 12_000);
    let before = status.discarded.load(Ordering::Relaxed);
    resampler.begin(&mut source, 128, None);
    assert!(status.discarded.load(Ordering::Relaxed) > before, "the ring resynchronized");
    let bound = 10f64.powf(-73.0 / 20.0) * AMPLITUDE + 1e-6;
    let mut worst = 0.0f64;
    for _ in 0..256 {
        let at = resampler.absolute_position();
        resampler.pull(&mut source.queue, &mut frame, &status);
        worst = worst.max((f64::from(frame[0]) - tone(at)).abs());
    }
    assert!(worst <= bound, "an output frame after the resync was {worst:.3e} off the tone (bound {bound:.3e})");
    assert_eq!(status.underrun.load(Ordering::Relaxed), 0);
}

/// The issue's case through the drift servo (#603): a 15 kHz tone at 48 kHz captured by an endpoint
/// whose clock runs 0, 50 and 1,000 ppm fast against the 48 kHz device, read in 128-frame callbacks
/// for 10 s. The tone's level in 100 ms windows (after the first second) stays within 0.1 dB of the
/// tone's own and within 0.1 dB from window to window, the issue's bound (the reader's passband
/// error bound, -73 dB, would allow 0.004 dB). Linear interpolation swung it by up to 5 dB.
#[test]
fn a_15_khz_tone_keeps_its_level_in_every_window_at_any_drift() {
    for ppm in [0.0, 50.0, 1_000.0] {
        let run = simulate_with(&|_| ppm, 128, 0.0, 10.0, Opts { tone_hz: Some(15_000.0), ..Opts::default() });
        run.print_hash(&format!("15 kHz at {ppm} ppm"));
        assert_eq!((run.dry, run.zeros, run.discarded), (0, 0, 0), "{ppm} ppm: the ring ran dry or resynchronized");
        let start = run.output.iter().position(|x| *x != 0.0).expect("the reader primed") + 48_000;
        let windows: Vec<f64> = run.output[start..]
            .as_chunks::<4_800>()
            .0
            .iter()
            .map(|w| {
                let power = w.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>() / w.len() as f64;
                // The tone's amplitude is 0.5: its power is 0.125.
                10.0 * (power / 0.125).log10()
            })
            .collect();
        let (low, high) = windows.iter().fold((f64::MAX, f64::MIN), |(l, h), x| (l.min(*x), h.max(*x)));
        eprintln!("15 kHz at {ppm} ppm: level {low:+.4} to {high:+.4} dB over {} windows of 100 ms", windows.len());
        assert!(windows.len() >= 85, "{ppm} ppm: {} windows", windows.len());
        assert!(high - low <= 0.1, "{ppm} ppm: the level swings {:.3} dB", high - low);
        assert!(low >= -0.1 && high <= 0.1, "{ppm} ppm: the level is {low:+.3} to {high:+.3} dB");
    }
}

#[test]
fn a_silent_endpoint_reads_as_zeros_without_waiting_or_allocating() {
    let (mut state, mut tap) = reserve(2, 48_000);
    let (mut producer, _stamps, source) = ring(48_000);
    let status = Arc::clone(&source.status);
    let device: Vec<f32> = (0..2 * 480).map(|n| n as f32).collect();
    let mut seen = Vec::new();
    // Before the capture is attached, and after it with nothing queued: every widened frame
    // carries zeros on the pair, the device's own channels pass through untouched, and taking the
    // capture from its slot allocates nothing.
    let silent_pass = |tap: &mut Tap| {
        let ((), heap) = measure(|| {
            for _ in 0..50 {
                tap.begin(480, ab::Stamp::INVALID);
                tap.widen(&device, &mut |offset, wide| {
                    assert_eq!(wide.len() % 4, 0);
                    for (k, frame) in wide.as_chunks::<4>().0.iter().enumerate() {
                        assert_eq!(&frame[..2], &device[(offset + k) * 2..(offset + k) * 2 + 2]);
                        assert_eq!(&frame[2..], &[0.0, 0.0]);
                    }
                });
            }
        });
        assert!(heap.is_zero(), "the input callback's System Audio work allocated: {heap:?}");
    };
    silent_pass(&mut tap);
    let SystemAudio::Pending(slot) = &mut state else { panic!("the pair is reserved") };
    assert!(slot.push(source).is_ok());
    silent_pass(&mut tap);
    // Packets arrive, then stop again (the endpoint fell silent): audio, then zeros, never a stall.
    // The target is the margin, one packet and the 480-frame callback.
    let target = (target_frames(48_000) + packet_frames(48_000) + 480) as u64;
    push_sine(&mut producer, 0, target + 480, 1_000.0, 48_000);
    tap.begin(480, ab::Stamp::INVALID);
    tap.widen(&device, &mut |_, wide| seen.extend(wide.as_chunks::<4>().0.iter().map(|f| f[2])));
    assert!(seen.iter().any(|x| x.abs() > 0.5), "the queued audio is read once the ring reaches its target");
    seen.clear();
    for _ in 0..8 {
        tap.begin(480, ab::Stamp::INVALID);
        tap.widen(&device, &mut |_, wide| seen.extend(wide.as_chunks::<4>().0.iter().map(|f| f[2])));
    }
    assert!(seen[seen.len() - 480..].iter().all(|x| *x == 0.0), "a ring that ran dry reads as zeros");
    assert!(status.underrun.load(Ordering::Relaxed) > 0, "running dry after reading is counted");
}

/// What one drift simulation saw.
#[derive(Debug, Default)]
struct Run {
    /// Times the reader ran dry after priming, and the frames of zeros it gave after priming.
    dry: u64,
    zeros: u64,
    /// Frames discarded after priming (priming itself discards down to the target).
    discarded: u64,
    /// The fill at callback start over the late half, as a fraction of the target.
    late_fill: (f64, f64),
    /// The largest of `|trim| - (1.3 |true drift| + 100 ppm)` after the settling time, in ppm
    /// (negative: inside the bound), and the largest `|trim|`.
    trim_excess: f64,
    max_trim: f64,
    /// The reported drift over the late half, in ppm (lowest, highest).
    reported: (f64, f64),
    /// The reported drift at every callback after the settling time, in ppm (lowest, highest).
    reported_settled: (f64, f64),
    /// The fill at callback start after the settling time, as a fraction of the target.
    fill_settled: (f64, f64),
    target: usize,
    /// The reported drift's largest error after the settling time, in ppm, and the time it was
    /// more than 20 ppm off.
    worst_error: f64,
    over_s: f64,
    /// The left side of every output frame, with [`Opts::tone_hz`].
    output: Vec<f32>,
    /// The reader's state after every [`Resampler::begin`] and every [`Resampler::pull`], hashed in
    /// order ([`trace`]).
    trace: Fnv,
}

/// FNV-1a over 64-bit words, low byte first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    fn word(&mut self, word: u64) {
        for byte in word.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn float(&mut self, x: f64) {
        self.word(x.to_bits());
    }
}

/// Everything the reader carries between output frames, and the ring's fill: the exact bits.
fn trace(hash: &mut Fnv, resampler: &Resampler, queue: &rtrb::Consumer<f32>) {
    // No `..`: a new field is hashed here, or named below with the reason it is not.
    let Resampler {
        anchor,
        fraction,
        n,
        consumed,
        primed,
        started,
        target,
        fill,
        integral,
        trim,
        step,
        // Never written by the pull. Fixed when the reader is made or retuned:
        nominal: _,
        device_rate: _,
        behind: _,
        base: _,
        table: _,
        // Written by `begin` alone after that, which no reader is part of: `packet` and `callback`
        // go into `target`, and `device_frames` through `rate` into `trim` and `step`, all hashed.
        packet: _,
        callback: _,
        device_frames: _,
        rate: _,
    } = resampler;
    hash.word(*anchor as u64);
    hash.float(*fraction);
    hash.word(*n);
    hash.word(*consumed);
    hash.word(u64::from(*primed) | u64::from(*started) << 1);
    hash.word(*target as u64);
    for x in [fill, integral, trim, step] {
        hash.float(*x);
    }
    hash.word(queue.slots() as u64);
}

impl Run {
    /// A hash of the exact bits of every field.
    fn hash(&self) -> u64 {
        // No `..`: a new field has to be hashed too.
        let Run {
            dry,
            zeros,
            discarded,
            late_fill,
            trim_excess,
            max_trim,
            reported,
            reported_settled,
            fill_settled,
            target,
            worst_error,
            over_s,
            output,
            trace,
        } = self;
        let mut hash = Fnv::default();
        for word in [*dry, *zeros, *discarded, *target as u64] {
            hash.word(word);
        }
        for (low, high) in [late_fill, reported, reported_settled, fill_settled] {
            hash.float(*low);
            hash.float(*high);
        }
        for x in [trim_excess, max_trim, worst_error, over_s] {
            hash.float(*x);
        }
        hash.word(output.len() as u64);
        for x in output {
            hash.word(u64::from(x.to_bits()));
        }
        hash.word(trace.0);
        hash.0
    }

    /// Print the row's hash (`--nocapture` or `--show-output`): two builds whose lines agree saw
    /// the same run, bit for bit. Compared between builds on one machine, never pinned.
    fn print_hash(&self, label: &str) {
        println!("hash | {label} | {:016x}", self.hash());
    }
}

/// Run the reader for `seconds` of simulated device time against an endpoint whose clock runs
/// `ppm(t)` fast (negative: slow) against the device's: both at 48 kHz, the device's input in
/// `cb`-frame callbacks, the endpoint's capture in 480-frame packets, each delivered up to
/// `jitter_ms` (deterministic pseudo-random, in order) after its last frame was captured. The
/// packets carry the QPC time of their first frame; the callbacks are stamped as an ASIO driver
/// stamps them: `backend_frame_ns` is the device's own sample position at the nominal rate
/// (exactly nominal whatever the interface's clock does) and `host_callback_ns` is the QPC when the
/// block arrived. The device is the time base; [`Opts`] adds QPC skew, an endpoint stall, late
/// device callbacks and device arrival jitter. Deterministic sample counts and synthetic
/// timestamps, no clocks, no threads; the reader starts from an empty ring.
fn simulate(ppm: &dyn Fn(f64) -> f64, cb: usize, jitter_ms: f64, seconds: f64) -> Run {
    simulate_with(ppm, cb, jitter_ms, seconds, Opts::default())
}

/// What [`simulate_with`] adds to the plain run.
#[derive(Clone, Copy, Default)]
struct Opts<'a> {
    /// QPC runs this many ppm fast against the device.
    qpc_ppm: f64,
    /// An endpoint stall of `(start, length)` seconds: it delivers nothing, counts no frames and
    /// sets no discontinuity flag.
    stall: Option<(f64, f64)>,
    /// Late device callbacks `(first, every, delay)` in seconds: the first callback due at or after
    /// `first` (then every `every` seconds) arrives `delay` late, and the callbacks due inside the
    /// delay arrive with it, back to back (an ASIO buffer switch or a WASAPI wake that ran late
    /// and caught up). The frames are not lost: the device's clock ran on.
    late: Option<(f64, f64, f64)>,
    /// No late event is scheduled at or after this time (seconds): a spell of lateness that ends.
    late_stop: Option<f64>,
    /// Each device callback arrives 0 to this many ms after its first frame (uniform,
    /// deterministic, held in order).
    device_jitter_ms: f64,
    /// The device callback whose first frame is at `t` arrives `delay(t)` seconds late as well (a
    /// lag, a spell that eases off, a lasting offset), held in order like the rest.
    delay: Option<&'a dyn Fn(f64) -> f64>,
    /// The endpoint captures a sine of this frequency at amplitude 0.5 (in its own clock) instead
    /// of a constant 0.25, and the run keeps the output.
    tone_hz: Option<f64>,
}

/// The simulation's stand-in for [`BandLimited`]: it computes no samples (the frame stays zeros).
/// Positions, the dry check, the ring's commits and the servo are the shipped code either way; the
/// tests in `system_audio_reader_tests.rs` hold the two to the same run, bit for bit.
struct PositionsOnly;

impl FrameReader for PositionsOnly {
    fn read(_: &band_limited::SincTable, _: &Pairs<'_>, _: f64, _: f64, _: &mut [f32; 2]) {}
}

/// [`simulate_as`] with the shipped reader where the run keeps its output ([`Opts::tone_hz`]), and
/// without the sample calculation where the output is dropped unread.
fn simulate_with(ppm: &dyn Fn(f64) -> f64, cb: usize, jitter_ms: f64, seconds: f64, opts: Opts) -> Run {
    if opts.tone_hz.is_some() {
        simulate_as::<BandLimited>(ppm, cb, jitter_ms, seconds, opts)
    } else {
        simulate_as::<PositionsOnly>(ppm, cb, jitter_ms, seconds, opts)
    }
}

fn simulate_as<R: FrameReader>(ppm: &dyn Fn(f64) -> f64, cb: usize, jitter_ms: f64, seconds: f64, opts: Opts) -> Run {
    const RATE: f64 = 48_000.0;
    const PACKET: u64 = 480;
    const SETTLE_S: f64 = 30.0;
    let (mut producer, mut stamps, mut source) = ring(48_000);
    let status = Arc::clone(&source.status);
    let mut resampler = Resampler::new(48_000, 48_000);
    let mut out = vec![0.0f32; 2 * PIECE];
    let qpc = |t: f64| t * (1.0 + opts.qpc_ppm * 1e-6);
    // The endpoint's own time: device time less the stall so far, and the way back.
    let (stall_at, stall_len) = opts.stall.unwrap_or((f64::MAX, 0.0));
    let alive = |t: f64| t - (t - stall_at).clamp(0.0, stall_len);
    let device_time = |a: f64| if a < stall_at { a } else { a + stall_len };
    let origin = std::time::Instant::now();
    // The endpoint's frame position at the last callback instant, and that instant (device time
    // and the endpoint's own).
    let (mut ep_at, mut t_at, mut a_at) = (0.0f64, 0.0f64, 0.0f64);
    // The next packet to complete, its first frame's endpoint time, the pending deliveries.
    let (mut next, mut first_a, mut last_delivery, mut seed) = (0u64, 0.0f64, 0.0f64, 0x2680_u64);
    let mut pending: VecDeque<(f64, rate::Obs)> = VecDeque::new();
    // The next late event, the end of the current one, the device's arrival jitter and the last
    // arrival (arrivals stay in order).
    let (mut next_late, late_every, late_delay) = opts.late.unwrap_or((f64::MAX, f64::MAX, 0.0));
    let late_stop = opts.late_stop.unwrap_or(f64::MAX);
    let (mut late_until, mut device_seed, mut arrived) = (f64::MIN, 0x5eed_u64, 0.0f64);
    let mut run = Run {
        late_fill: (f64::MAX, 0.0),
        trim_excess: f64::MIN,
        reported: (f64::MAX, f64::MIN),
        reported_settled: (f64::MAX, f64::MIN),
        fill_settled: (f64::MAX, 0.0),
        ..Run::default()
    };
    let callbacks = (seconds * RATE / cb as f64) as u64;
    let mut primed_discard = None;
    for k in 0..callbacks {
        let t = (k * cb as u64) as f64 / RATE;
        // When the callback whose first frame is at `t` arrives: late inside a late event, plus
        // jitter, never before the previous one. The endpoint runs and delivers up to then.
        if t >= next_late && next_late < late_stop {
            late_until = t + late_delay;
            next_late += late_every;
        }
        let mut now = (if t < late_until { late_until } else { t }) + opts.delay.map_or(0.0, |delay| delay(t));
        if opts.device_jitter_ms > 0.0 {
            device_seed = device_seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            now += (device_seed >> 11) as f64 / (1u64 << 53) as f64 * opts.device_jitter_ms * 1e-3;
        }
        now = now.max(arrived);
        arrived = now;
        // The endpoint's clock from the previous instant to this one, at the drift of the interval.
        let a_now = alive(now);
        let ep = ep_at + (a_now - a_at) * RATE * (1.0 + ppm(t_at) * 1e-6);
        // Packets completed by now: their completion time by interpolation, then their delivery.
        while ((next + 1) * PACKET) as f64 <= ep {
            let done_a = a_at + (((next + 1) * PACKET) as f64 - ep_at) / (ep - ep_at) * (a_now - a_at);
            let done = device_time(done_a);
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let jitter = (seed >> 11) as f64 / (1u64 << 53) as f64 * jitter_ms * 1e-3;
            last_delivery = (done + jitter).max(last_delivery);
            let obs = rate::Obs {
                first_frame: next * PACKET,
                frames: PACKET as u32,
                time_ns: (qpc(device_time(first_a)) * 1e9) as i64,
                kind: rate::Kind::Position,
                domain: rate::Domain::Qpc,
            };
            pending.push_back((last_delivery, obs));
            (next, first_a) = (next + 1, done_a);
        }
        (ep_at, t_at, a_at) = (ep, now, a_now);
        while pending.front().is_some_and(|(due, _)| *due <= now) {
            let Some((_, obs)) = pending.pop_front() else { break };
            for n in obs.first_frame..obs.first_frame + PACKET {
                let x = opts.tone_hz.map_or(0.25, |hz| (0.5 * (std::f64::consts::TAU * hz * n as f64 / RATE).sin()) as f32);
                let _ = producer.push(x);
                let _ = producer.push(x);
            }
            let _ = stamps.push(obs);
        }
        let fill = source.queue.slots() / 2;
        let was_primed = resampler.primed;
        let stamp = ab::Stamp {
            host_callback_ns: (qpc(now) * 1e9) as u64,
            backend_callback_ns: (t * 1e9) as i64,
            backend_frame_ns: (t * 1e9) as i64,
            quality: ab::Quality::BackendEstimate,
            offset_uncertainty_ns: None,
            discontinuity: false,
        };
        resampler.begin(&mut source, cb, callback_time(stamp, origin));
        trace(&mut run.trace, &resampler, &source.queue);
        let primed_now = resampler.primed;
        if primed_now && primed_discard.is_none() {
            primed_discard = Some(status.discarded.load(Ordering::Relaxed));
        }
        let mut left = cb;
        while left > 0 {
            let n = left.min(PIECE);
            resampler.pull_with::<R>(&mut source.queue, &mut out[..2 * n], &status);
            trace(&mut run.trace, &resampler, &source.queue);
            if opts.tone_hz.is_some() {
                run.output.extend(out[..2 * n].as_chunks::<2>().0.iter().map(|f| f[0]));
            }
            left -= n;
        }
        if (was_primed || primed_now) && !resampler.primed {
            run.dry += 1;
        }
        let true_ppm = ppm(t);
        let trim = resampler.trim * 1e6;
        run.max_trim = run.max_trim.max(trim.abs());
        if t >= SETTLE_S {
            run.trim_excess = run.trim_excess.max(trim.abs() - (1.3 * true_ppm.abs() + 100.0));
            let reported = f64::from(status.drift_deci_ppm.load(Ordering::Relaxed)) / 10.0;
            run.reported_settled = (run.reported_settled.0.min(reported), run.reported_settled.1.max(reported));
            let error = (reported - true_ppm).abs();
            run.worst_error = run.worst_error.max(error);
            if error > 20.0 {
                run.over_s += cb as f64 / RATE;
            }
            let f = fill as f64 / resampler.target as f64;
            run.fill_settled = (run.fill_settled.0.min(f), run.fill_settled.1.max(f));
        }
        if t >= seconds / 2.0 {
            let f = fill as f64 / resampler.target as f64;
            run.late_fill = (run.late_fill.0.min(f), run.late_fill.1.max(f));
            let reported = f64::from(status.drift_deci_ppm.load(Ordering::Relaxed)) / 10.0;
            run.reported = (run.reported.0.min(reported), run.reported.1.max(reported));
        }
    }
    run.zeros = status.underrun.load(Ordering::Relaxed);
    run.discarded = status.discarded.load(Ordering::Relaxed) - primed_discard.unwrap_or(0);
    run.target = resampler.target;
    run
}

/// Whether the release-only points of the callback-size sweeps run: with `TRANSIT_RELEASE_SWEEPS`
/// set (release qualification, `release.yml`; docs/contributing/evidence/gates.md, "Release-only
/// sweeps"). The push gate keeps the sizes whose regimes differ: 128 frames (many callbacks per
/// packet), 480 (lined up with the 480-frame packets), 1440 for the drift (three packets per
/// callback: the size most sensitive to the fill loop's gain) and 4096 or 8192 (longer than a
/// packet).
fn release_sweeps() -> bool {
    std::env::var_os("TRANSIT_RELEASE_SWEEPS").is_some()
}

/// True (skip, and say so) for a release-only point when the release sweeps are off.
fn release_only(what: &str) -> bool {
    let skip = !release_sweeps();
    if skip {
        println!("{what}: runs in release qualification only (TRANSIT_RELEASE_SWEEPS=1)");
    }
    skip
}

/// The callback sizes of the push gate (see [`release_sweeps`]).
const DEFAULT_SIZES: [usize; 4] = [128, 480, 4_096, 8_192];

/// `all`, less the sizes outside [`DEFAULT_SIZES`] unless the release sweeps run.
fn sizes(all: &[usize]) -> Vec<usize> {
    all.iter().copied().filter(|cb| release_sweeps() || DEFAULT_SIZES.contains(cb)).collect()
}

/// One test per group of a suite's rows, so the rows run in parallel: `module` holds the tests,
/// each of which runs `rows(from..to)`. The groups have to cover the rows once, in order (checked
/// at compile time). With `release "what"` the module runs in release qualification only.
macro_rules! in_groups {
    ($module:ident $(, release $what:literal)?: $rows:expr, $len:expr; $($name:ident = $from:literal..$to:literal),+ $(,)?) => {
        mod $module {
            use super::*;

            const _: () = {
                let mut next = 0;
                $(
                    assert!($from == next && $to > $from, "the groups follow one another");
                    next = $to;
                )+
                assert!(next == $len, "the groups hold every row");
            };

            fn skipped() -> bool {
                [$(release_only($what))?].contains(&true)
            }

            $(
                #[test]
                fn $name() {
                    if !skipped() {
                        ($rows)($from..$to);
                    }
                }
            )+
        }
    };
}

/// The drifts every callback size is run at, in ppm (constant), plus the step from 0 to -900 ppm
/// at two minutes (`None`).
const DRIFTS: [Option<f64>; 10] =
    [Some(0.0), Some(50.0), Some(-50.0), Some(200.0), Some(-200.0), Some(500.0), Some(-500.0), Some(1_000.0), Some(-1_000.0), None];

/// The rows of [`assert_drifts_at`]: every drift without packet jitter, then with it.
const DRIFT_ROWS: usize = 2 * DRIFTS.len();

fn drift_rows() -> Vec<(f64, Option<f64>)> {
    [0.0, 3.0].into_iter().flat_map(|jitter_ms| DRIFTS.map(|drift| (jitter_ms, drift))).collect()
}

/// Run every drift at callback size `cb`, with and without 0 to 3 ms of packet jitter, for ten
/// simulated minutes (twelve for the step), and assert: no dry event and no frame of zeros after
/// priming, the fill at callback start inside 0.6 to 1.4 of the target over the late half, the
/// trim inside 1.3 times the true drift plus 100 ppm after 30 s, and the reported drift within 5 %
/// of the true figure or 20 ppm, whichever is larger, over the late half.
fn assert_drifts_at(cb: usize, rows: Range<usize>) {
    for &(jitter_ms, drift) in &drift_rows()[rows] {
        let (ppm, seconds, label): (Box<dyn Fn(f64) -> f64>, f64, String) = match drift {
            Some(p) => (Box::new(move |_| p), 600.0, format!("cb {cb}, {p:+} ppm, jitter {jitter_ms} ms")),
            None => (Box::new(|t| if t < 120.0 { 0.0 } else { -900.0 }), 720.0, format!("cb {cb}, 0 to -900 ppm at 120 s, jitter {jitter_ms} ms")),
        };
        let end = ppm(seconds);
        let run = simulate(&*ppm, cb, jitter_ms, seconds);
        run.print_hash(&label);
        assert_eq!((run.dry, run.zeros), (0, 0), "{label}: ran dry after priming: {run:?}");
        assert_eq!(run.discarded, 0, "{label}: resynchronized: {run:?}");
        assert!(run.late_fill.0 > 0.6 && run.late_fill.1 < 1.4, "{label}: the fill wanders: {run:?}");
        assert!(run.trim_excess <= 0.0, "{label}: the trim exceeds 1.3 x the drift + 100 ppm: {run:?}");
        let tolerance = (end.abs() * 0.05).max(20.0);
        assert!(run.reported.0 >= end - tolerance && run.reported.1 <= end + tolerance, "{label}: reported drift off: {run:?}");
    }
}

macro_rules! drifts {
    ($($module:ident: $cb:literal $(, release $what:literal)?;)+) => {$(
        in_groups! {
            $module $(, release $what)?: |rows| assert_drifts_at($cb, rows), DRIFT_ROWS;
            no_packet_jitter_up_to_200_ppm = 0..5,
            no_packet_jitter_500_ppm_and_beyond = 5..10,
            packet_jitter_of_3_ms_up_to_200_ppm = 10..15,
            packet_jitter_of_3_ms_500_ppm_and_beyond = 15..20,
        }
    )+};
}

// 1440 frames are in the push gate: three packets per callback, the only size that caught the fill
// loop's gain raised to 450 ppm (the trim left its bound at 0 ppm).
drifts! {
    drift_at_128_frame_callbacks: 128;
    drift_at_256_frame_callbacks: 256, release "drift at 256-frame callbacks";
    drift_at_480_frame_callbacks_lined_up_with_the_packets: 480;
    drift_at_512_frame_callbacks: 512, release "drift at 512-frame callbacks";
    drift_at_960_frame_callbacks_lined_up_with_the_packets: 960, release "drift at 960-frame callbacks";
    drift_at_1024_frame_callbacks: 1_024, release "drift at 1024-frame callbacks";
    drift_at_1440_frame_callbacks: 1_440;
    drift_at_2048_frame_callbacks: 2_048, release "drift at 2048-frame callbacks";
    drift_at_4096_frame_callbacks: 4_096;
}

/// QPC against the device, and the endpoint's true drift, in ppm: the rows of
/// [`assert_qpc_skew_at`].
const SKEWS: [f64; 6] = [50.0, -50.0, 300.0, -300.0, 1_000.0, -1_000.0];
const SKEW_ENDPOINTS: [f64; 3] = [0.0, 200.0, -200.0];

/// ASIO-style device stamps (the position at the nominal rate, exactly) while QPC runs against the
/// interface by `qpc_ppm`: the estimate must time the input by QPC (the host callback time), the
/// clock the loopback packets are on, so the endpoint's true drift reads whatever QPC does. The
/// true drifts here are 0 and +-200 ppm; each runs five simulated minutes.
fn assert_qpc_skew_at(cb: usize, rows: Range<usize>) {
    let all = SKEWS.map(|qpc_ppm| SKEW_ENDPOINTS.map(|true_ppm| (qpc_ppm, true_ppm)));
    for &(qpc_ppm, true_ppm) in &all.as_flattened()[rows] {
        let label = format!("cb {cb}, QPC {qpc_ppm:+} ppm against the device, endpoint {true_ppm:+} ppm");
        let run = simulate_with(&|_| true_ppm, cb, 0.0, 300.0, Opts { qpc_ppm, ..Opts::default() });
        run.print_hash(&label);
        println!(
            "row | {label} | worst error {:.1} ppm | reported after 30 s {:.1}..{:.1} | max trim {:.0} | trim excess {:+.0} | dry {} zeros {} discarded {}",
            run.worst_error, run.reported_settled.0, run.reported_settled.1, run.max_trim, run.trim_excess, run.dry, run.zeros, run.discarded
        );
        assert_eq!((run.dry, run.zeros), (0, 0), "{label}: ran dry after priming: {run:?}");
        assert_eq!(run.discarded, 0, "{label}: resynchronized: {run:?}");
        assert!(run.late_fill.0 > 0.6 && run.late_fill.1 < 1.4, "{label}: the fill wanders: {run:?}");
        assert!(run.trim_excess <= 0.0, "{label}: the trim exceeds 1.3 x the drift + 100 ppm: {run:?}");
        let tolerance = (true_ppm.abs() * 0.05).max(20.0);
        assert!(run.reported.0 >= true_ppm - tolerance && run.reported.1 <= true_ppm + tolerance, "{label}: reported drift off: {run:?}");
    }
}

macro_rules! qpc_skews {
    ($($module:ident: $cb:literal $(, release $what:literal)?;)+) => {$(
        in_groups! {
            $module $(, release $what)?: |rows| assert_qpc_skew_at($cb, rows), SKEWS.len() * SKEW_ENDPOINTS.len();
            qpc_50_ppm_off = 0..6,
            qpc_300_ppm_off = 6..12,
            qpc_1000_ppm_off = 12..18,
        }
    )+};
}

qpc_skews! {
    asio_position_stamps_with_qpc_skewed_against_the_device_at_128_frame_callbacks: 128;
    asio_position_stamps_with_qpc_skewed_against_the_device_at_512_frame_callbacks: 512, release "QPC skew at 512-frame callbacks";
    asio_position_stamps_with_qpc_skewed_against_the_device_at_2048_frame_callbacks: 2_048, release "QPC skew at 2048-frame callbacks";
}

/// A loopback that pauses and resumes without a discontinuity flag: a step in time with no frames
/// inside the estimate's window. The line restarts at the step and the estimate is held, so the
/// reported drift stays inside its bound and the trim never leaves its own, whatever the stall.
#[test]
fn a_stalled_endpoint_without_a_discontinuity_flag_neither_moves_the_reading_nor_pins_the_trim() {
    for cb in [480, 2_048] {
        for stall_s in [0.5, 2.0, 8.0] {
            for true_ppm in [0.0, -200.0] {
                let label = format!("cb {cb}, stall {stall_s} s, endpoint {true_ppm:+} ppm");
                let run = simulate_with(&|_| true_ppm, cb, 0.0, 200.0, Opts { stall: Some((60.003, stall_s)), ..Opts::default() });
                run.print_hash(&label);
                println!(
                    "row | {label} | worst error {:.1} ppm | reported after 30 s {:.1}..{:.1} | max trim {:.0} | trim excess {:+.0} | dry {} zeros {} discarded {}",
                    run.worst_error, run.reported_settled.0, run.reported_settled.1, run.max_trim, run.trim_excess, run.dry, run.zeros, run.discarded
                );
                // One dry event: the stall's own silence. Then audio again, nothing resynchronized
                // beyond the priming that follows it.
                assert_eq!(run.dry, 1, "{label}: more than the stall's own silence: {run:?}");
                let silence = (stall_s * 48_000.0) as u64 + 2 * run.target as u64 + 2 * cb as u64;
                assert!(run.zeros <= silence, "{label}: more silence than the stall and one priming: {run:?}");
                assert!(run.discarded <= cb as u64 + 2 * 480, "{label}: resynchronized: {run:?}");
                assert!(run.late_fill.0 > 0.6 && run.late_fill.1 < 1.4, "{label}: the fill wanders after the stall: {run:?}");
                assert!(run.trim_excess <= 0.0, "{label}: the trim left its bound: {run:?}");
                let tolerance = (true_ppm.abs() * 0.05).max(20.0);
                assert!(
                    run.reported_settled.0 >= true_ppm - tolerance && run.reported_settled.1 <= true_ppm + tolerance,
                    "{label}: the reading moved: {run:?}"
                );
            }
        }
    }
}

/// The late events `(label, first, every)`, the lateness in ms and the endpoint's true drift in
/// ppm: the rows of [`assert_late_callbacks_at`].
const LATE_PATTERNS: [(&str, f64, f64); 3] = [("once at 60 s", 60.0, f64::MAX), ("every 5 s", 1.0, 5.0), ("every 1.5 s", 1.0, 1.5)];
const LATE_MS: [f64; 3] = [45.0, 60.0, 120.0];
const LATE_ENDPOINTS: [f64; 2] = [0.0, -1_000.0];

/// Late input callbacks: one block arrives `delay` late and the blocks due inside the delay arrive
/// with it, then the line is back on time (the device's clock never stopped, so nothing is lost).
/// Once at 60 s, and from the start every 5 s and every 1.5 s, at 45 ms (under the 50 ms stall
/// slack), 60 ms and 120 ms, endpoint 0 and -1000 ppm, 200 simulated seconds. An arrival-timed
/// line ignores the late point, so: no dry event, nothing discarded, the reported drift at every
/// callback after 30 s within 5 % or 20 ppm of the true figure, and the trim never at its clamp.
/// The trim's bound here is 1.3 x the drift + 300 ppm after 30 s, not + 100: the fill loop sees
/// the ring a late block found (up to 3.8 targets for one callback) and its proportional term
/// answers it for a moment (at most 263 ppm at 0 ppm, 8192-frame callbacks, 120 ms late).
fn assert_late_callbacks_at(cb: usize, rows: Range<usize>) {
    let all = LATE_PATTERNS.map(|pattern| LATE_MS.map(|delay_ms| LATE_ENDPOINTS.map(|true_ppm| (pattern, delay_ms, true_ppm))));
    for &((pattern, first, every), delay_ms, true_ppm) in &all.as_flattened().as_flattened()[rows] {
        let label = format!("cb {cb}, {delay_ms} ms late {pattern}, endpoint {true_ppm:+} ppm");
        let run = simulate_with(&|_| true_ppm, cb, 0.0, 200.0, Opts { late: Some((first, every, delay_ms * 1e-3)), ..Opts::default() });
        run.print_hash(&label);
        println!(
            "row | {label} | worst error {:.1} ppm | reported after 30 s {:.1}..{:.1} | max trim {:.0} | trim excess {:+.0} | dry {} zeros {} discarded {}",
            run.worst_error, run.reported_settled.0, run.reported_settled.1, run.max_trim, run.trim_excess, run.dry, run.zeros, run.discarded
        );
        assert_eq!((run.dry, run.zeros), (0, 0), "{label}: ran dry after priming: {run:?}");
        assert_eq!(run.discarded, 0, "{label}: resynchronized: {run:?}");
        assert!(run.max_trim < MAX_TRIM_PPM, "{label}: the trim reached its clamp: {run:?}");
        assert!(run.trim_excess <= 200.0, "{label}: the trim exceeds 1.3 x the drift + 300 ppm: {run:?}");
        let tolerance = (true_ppm.abs() * 0.05).max(20.0);
        assert!(
            run.reported_settled.0 >= true_ppm - tolerance && run.reported_settled.1 <= true_ppm + tolerance,
            "{label}: the reading moved: {run:?}"
        );
    }
}

macro_rules! late_callbacks {
    ($($module:ident: $cb:literal $(, release $what:literal)?;)+) => {$(
        in_groups! {
            $module $(, release $what)?: |rows| assert_late_callbacks_at($cb, rows), LATE_PATTERNS.len() * LATE_MS.len() * LATE_ENDPOINTS.len();
            once_at_60_s = 0..6,
            every_5_s = 6..12,
            every_1500_ms = 12..18,
        }
    )+};
}

late_callbacks! {
    late_input_callbacks_at_128_frames_neither_move_the_reading_nor_pin_the_trim: 128, release "late callbacks at 128 frames";
    late_input_callbacks_at_480_frames_neither_move_the_reading_nor_pin_the_trim: 480;
    late_input_callbacks_at_960_frames_neither_move_the_reading_nor_pin_the_trim: 960, release "late callbacks at 960 frames";
    late_input_callbacks_at_2048_frames_neither_move_the_reading_nor_pin_the_trim: 2_048, release "late callbacks at 2048 frames";
    late_input_callbacks_at_8192_frames_neither_move_the_reading_nor_pin_the_trim: 8_192;
}

/// Spells of lateness that last 300 ms or more and then end, 200 simulated seconds, endpoint 0 and
/// -1000 ppm. At 128, 480 and 960 frames, "chained": from 60 s a late event of 45 ms every 50 ms
/// for 0.5 s, or of 30 ms every 35 ms for 1 s, so no callback is back on time until the spell
/// ends (a busy machine whose wakes all run late). At 8192 frames, two, three or four callbacks in
/// a row 30 or 60 ms late. The spell's points lie above the device line's lower envelope and have
/// no weight in its fit, and the spell is too short to be a lasting offset, so nothing restarts
/// and the bound needs no extra settling: the reported drift at every callback after 30 s, spell
/// included, within 5 % or 20 ppm (the jitter rows' tolerance). Also: no dry event, nothing discarded, the trim
/// never at its clamp and within 1.3 x the drift + 400 ppm after 30 s. The +400 is the fill loop
/// again (see the late rows): four 60 ms-late 8192-frame callbacks in a row show it the ring a
/// late block found four times running (at most 303 ppm at 0 ppm).
fn assert_spells_at(cb: usize, spells: &[(&str, f64, f64, f64)]) {
    for &(pattern, every, delay_ms, length) in spells {
        for true_ppm in [0.0, -1_000.0] {
            let label = format!("cb {cb}, {pattern}, endpoint {true_ppm:+} ppm");
            let opts = Opts { late: Some((60.0, every, delay_ms * 1e-3)), late_stop: Some(60.0 + length), ..Opts::default() };
            let run = simulate_with(&|_| true_ppm, cb, 0.0, 200.0, opts);
            run.print_hash(&label);
            println!(
                "row | {label} | worst error {:.1} ppm | reported after 30 s {:.1}..{:.1} | max trim {:.0} | trim excess {:+.0} | dry {} zeros {} discarded {}",
                run.worst_error, run.reported_settled.0, run.reported_settled.1, run.max_trim, run.trim_excess, run.dry, run.zeros, run.discarded
            );
            assert_eq!((run.dry, run.zeros), (0, 0), "{label}: ran dry after priming: {run:?}");
            assert_eq!(run.discarded, 0, "{label}: resynchronized: {run:?}");
            assert!(run.max_trim < MAX_TRIM_PPM, "{label}: the trim reached its clamp: {run:?}");
            assert!(run.trim_excess <= 300.0, "{label}: the trim exceeds 1.3 x the drift + 400 ppm: {run:?}");
            let tolerance = (true_ppm.abs() * 0.05).max(20.0);
            assert!(
                run.reported_settled.0 >= true_ppm - tolerance && run.reported_settled.1 <= true_ppm + tolerance,
                "{label}: the reading moved: {run:?}"
            );
        }
    }
}

/// The chained spells at 10 to 20 ms callbacks: `(label, every, delay ms, length s)`.
const CHAINED: [(&str, f64, f64, f64); 2] =
    [("45 ms late every 50 ms for 0.5 s", 0.05, 45.0, 0.5), ("30 ms late every 35 ms for 1 s", 0.035, 30.0, 1.0)];

#[test]
fn a_chained_spell_of_lateness_that_ends_at_128_frames_neither_moves_the_reading_nor_pins_the_trim() {
    assert_spells_at(128, &CHAINED);
}

#[test]
fn a_chained_spell_of_lateness_that_ends_at_480_frames_neither_moves_the_reading_nor_pins_the_trim() {
    assert_spells_at(480, &CHAINED);
}

#[test]
fn a_chained_spell_of_lateness_that_ends_at_960_frames_neither_moves_the_reading_nor_pins_the_trim() {
    if release_only("chained spells at 960 frames") {
        return;
    }
    assert_spells_at(960, &CHAINED);
}

#[test]
fn late_8192_frame_callbacks_in_a_row_neither_move_the_reading_nor_pin_the_trim() {
    // One late event per callback period, stopped just before the (n + 1)th.
    let period = 8_192.0 / 48_000.0;
    let mut spells = Vec::new();
    for (n, name) in [(2.0, "two"), (3.0, "three"), (4.0, "four")] {
        for delay_ms in [30.0, 60.0] {
            spells.push((format!("{name} callbacks in a row {delay_ms} ms late"), delay_ms, n * period - 1e-6));
        }
    }
    let spells: Vec<(&str, f64, f64, f64)> = spells.iter().map(|(label, delay_ms, length)| (label.as_str(), period, *delay_ms, *length)).collect();
    assert_spells_at(8_192, &spells);
}

/// Input callbacks that arrive 0 to `jitter_ms` after their first frame (uniform), with 0 to 3 ms
/// of packet jitter as well, endpoint 0, +200 and -1000 ppm, five simulated minutes: no dry event,
/// nothing discarded, the trim inside its bound, and the reported drift at every callback after
/// 30 s within 5 % or `bound_ppm`, whichever is larger.
fn assert_device_jitter_at(cb: usize, jitter_ms: f64, bound_ppm: f64) {
    for true_ppm in [0.0, 200.0, -1_000.0] {
        let label = format!("cb {cb}, device arrival jitter {jitter_ms} ms, endpoint {true_ppm:+} ppm");
        let run = simulate_with(&|_| true_ppm, cb, 3.0, 300.0, Opts { device_jitter_ms: jitter_ms, ..Opts::default() });
        run.print_hash(&label);
        println!(
            "row | {label} | worst error {:.1} ppm | reported after 30 s {:.1}..{:.1} | max trim {:.0} | trim excess {:+.0} | dry {} zeros {} discarded {}",
            run.worst_error, run.reported_settled.0, run.reported_settled.1, run.max_trim, run.trim_excess, run.dry, run.zeros, run.discarded
        );
        assert_eq!((run.dry, run.zeros), (0, 0), "{label}: ran dry after priming: {run:?}");
        assert_eq!(run.discarded, 0, "{label}: resynchronized: {run:?}");
        assert!(run.trim_excess <= 0.0, "{label}: the trim left its bound: {run:?}");
        let tolerance = (true_ppm.abs() * 0.05).max(bound_ppm);
        assert!(
            run.reported_settled.0 >= true_ppm - tolerance && run.reported_settled.1 <= true_ppm + tolerance,
            "{label}: the reading wanders: {run:?}"
        );
    }
}

#[test]
fn input_arrival_jitter_of_one_and_three_milliseconds_at_480_frames() {
    assert_device_jitter_at(480, 1.0, 20.0);
    assert_device_jitter_at(480, 3.0, 20.0);
}

#[test]
fn input_arrival_jitter_of_one_and_three_milliseconds_at_960_frames() {
    if release_only("arrival jitter at 960 frames") {
        return;
    }
    assert_device_jitter_at(960, 1.0, 20.0);
    assert_device_jitter_at(960, 3.0, 20.0);
}

#[test]
fn input_arrival_jitter_of_one_and_three_milliseconds_at_8192_frames() {
    if release_only("arrival jitter at 8192 frames") {
        return;
    }
    assert_device_jitter_at(8_192, 1.0, 20.0);
    assert_device_jitter_at(8_192, 3.0, 20.0);
}

#[test]
fn the_status_figure_is_the_estimate_clamped_to_the_trim_limit() {
    assert_eq!(reported_deci_ppm(Some(0.5), 0.0), 20_000, "a forced estimate of +500 000 ppm reads +2000.0");
    assert_eq!(reported_deci_ppm(Some(-0.5), 0.0), -20_000);
    assert_eq!(reported_deci_ppm(Some(-1e-3), 3e-5), -10_000, "a valid estimate is shown, not the integral");
    assert_eq!(reported_deci_ppm(None, 3e-5), 300, "before the estimate: the integral term");
}

#[test]
fn the_target_covers_one_callback_one_packet_and_the_margin() {
    let run = simulate(&|_| 0.0, 2_048, 0.0, 5.0);
    run.print_hash("target at 2048 frames");
    assert_eq!(run.target, 1_440 + 2_048 + 480);
    let run = simulate(&|_| 0.0, 128, 0.0, 5.0);
    run.print_hash("target at 128 frames");
    assert_eq!(run.target, 1_440 + 128 + 480);
}

#[test]
fn the_feed_folds_the_mix_to_stereo_and_counts_a_full_ring_only_once_read() {
    assert_eq!(fold_to_stereo(&[]), (0.0, 0.0));
    assert_eq!(fold_to_stereo(&[0.5]), (0.5, 0.5));
    assert_eq!(fold_to_stereo(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]), (0.1, 0.2), "the front pair of a 5.1 mix");
    let status = Status::default();
    let (mut producer, mut queue) = rtrb::RingBuffer::<f32>::new(4);
    push_frames(&mut producer, &status, &[0.1, 0.2, 0.3, f32::NAN, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0, 1.1, 1.2], 6);
    assert_eq!((queue.pop(), queue.pop(), queue.pop(), queue.pop()), (Ok(0.1), Ok(0.2), Ok(0.7), Ok(0.8)));
    assert_eq!(status.overflow.load(Ordering::Relaxed), 0, "nothing reads yet: a full ring before the input starts is not a loss");
    status.reading.store(true, Ordering::Relaxed);
    push_frames(&mut producer, &status, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6], 2);
    assert_eq!(status.overflow.load(Ordering::Relaxed), 1);
    assert_eq!(f32::from_bits(status.peak[0].load(Ordering::Relaxed)), 0.7);
}

#[test]
fn the_latency_report_is_the_stream_plus_the_ring_target() {
    // Before the reader has seen a callback: the 30 ms margin and one 10 ms packet.
    assert_eq!(path_latency(Some(Duration::from_millis(10)), 48_000, 0), Duration::from_millis(50));
    assert_eq!(path_latency(None, 44_100, 0), Duration::from_nanos(1_764 * 1_000_000_000 / 44_100));
    // Then the reader's target: with 2048-frame callbacks, 1440 + 2048 + 480 frames at 48 kHz.
    assert_eq!(path_latency(Some(Duration::from_millis(10)), 48_000, 3_968), Duration::from_nanos(10_000_000 + 3_968 * 1_000_000_000 / 48_000));
    let off = SystemAudio::Off.report(48_000);
    assert_eq!((off.state, off.latency_ms), ("off", None));
}

fn loopback_fake() -> FakeBackend {
    FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32))
        .with_loopback(ab::Format::new(44_100, 2, ab::SampleFormat::F32))
        .with_latency(Duration::from_millis(10))
}

#[test]
fn open_starts_a_loopback_of_the_chosen_output_and_reports_it() {
    let fake = loopback_fake();
    let opened = open_on(&fake, Some("Speakers"));
    assert_eq!(fake.loopback_opens(), [Some("Speakers".to_owned())]);
    let (SystemAudio::Running(_), Some(source)) = (&opened.state, opened.source) else { panic!("System Audio runs") };
    assert_eq!(source.rate, 44_100, "the endpoint's mix rate");
    let frames: Vec<f32> = (0..2 * 2_000).map(|n| if n % 2 == 0 { 0.5 } else { -0.25 }).collect();
    assert!(fake.pump_loopback(2_000, &mut SliceSource { data: &frames, channels: 2 }), "the loopback stream was started");
    let report = opened.state.report(48_000);
    assert_eq!((report.state, report.text.as_str(), report.rate, report.device_rate), ("running", "Speakers", 44_100, 48_000));
    assert_eq!(report.peak, [0.5, 0.25]);
    let latency = report.latency_ms.unwrap();
    assert!((latency - 50.0).abs() < 0.1, "10 ms stream + 30 ms margin + one 10 ms packet: {latency}");
    assert_eq!(source.queue.slots(), 2 * 2_000);
}

#[test]
fn an_exclusive_owner_refuses_and_audio_devices_says_why() {
    let fake = loopback_fake();
    let why = "Windows refuses to capture Speakers while it is open in exclusive mode (by transit or another app). Open the device shared, or choose another output for System Audio.";
    fake.fail_next_loopback(ab::OpenError::InUse(why.into()));
    let opened = open_on(&fake, None);
    assert!(opened.source.is_none());
    let report = opened.state.report(48_000);
    assert_eq!(report.state, "refused");
    assert!(report.text.contains("open in exclusive mode"), "{}", report.text);
    assert!(report.text.contains("choose another output for System Audio"), "{}", report.text);
}

#[test]
fn off_unless_asked_for() {
    let opened = open(&AudioConfig::default());
    assert!(matches!(opened.state, SystemAudio::Off) && opened.source.is_none());
}

#[test]
fn linux_monitor_sources_are_named_as_system_audio() {
    let label = |name: &str| monitor_label(name, &[]);
    assert_eq!(label("Monitor of Built-in Audio Analog Stereo").as_deref(), Some("System Audio (monitor of Built-in Audio Analog Stereo)"));
    assert_eq!(
        label("alsa_output.pci-0000_00_1f.3.analog-stereo.monitor").as_deref(),
        Some("System Audio (monitor of pci-0000_00_1f.3.analog-stereo)")
    );
    assert_eq!(label("bluez_output.AA_BB.1.monitor").as_deref(), Some("System Audio (monitor of bluez_output.AA_BB.1)"));
    let ports = vec!["monitor_FL".to_owned(), "monitor_FR".to_owned()];
    assert_eq!(monitor_label("Built-in Audio Analog Stereo", &ports).as_deref(), Some("System Audio (monitor of Built-in Audio Analog Stereo)"));
    let mixed = vec!["capture_FL".to_owned(), "monitor_FR".to_owned()];
    assert_eq!(monitor_label("Scarlett 2i2 USB", &mixed), None, "a group with real capture ports is an interface");
    for plain in ["pulse", "default", "Scarlett 2i2 USB", "system", "Monitor of ", ".monitor"] {
        assert_eq!(label(plain), None, "{plain}");
    }
}

#[test]
fn the_recorder_appends_the_pair_after_the_device_inputs_without_allocating() {
    let device = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
    let fake = FakeBackend::new(device).with_capture(2, false).with_loopback(ab::Format::new(48_000, 2, ab::SampleFormat::F32));
    let plan = ab::Backend::plan_capture(&fake, &ab::InputWish::default()).unwrap();
    let mut recorder = crate::record::Recorder::build(&fake, &plan.endpoint, &plan.attempts[0], None, None, true).unwrap();
    recorder.start().unwrap();
    assert_eq!(recorder.system_audio_report().state, "pending", "the pair is reserved; the loopback opens after the output");
    recorder.attach_system_audio(open_on(&fake, None));
    assert_eq!((recorder.channels, recorder.device_channels(), recorder.system_channel()), (4, 2, Some(2)));
    assert_eq!(recorder.monitor.system_channel(), Some(2), "the plan's table learns where the pair is from the ring");
    // The target is the margin, one packet and the 480-frame callback (2400 frames): six packets.
    let browser: Vec<f32> = (0..480).flat_map(|_| [0.5, -0.5]).collect();
    for _ in 0..6 {
        assert!(fake.pump_loopback(480, &mut SliceSource { data: &browser, channels: 2 }));
    }
    let mic: Vec<f32> = (0..480).flat_map(|_| [0.1, 0.2]).collect();
    let (pumped, heap) = measure(|| fake.pump_capture(480, ab::Stamp::INVALID, device, &mut SliceSource { data: &mic, channels: 2 }));
    assert!(pumped);
    assert!(heap.is_zero(), "the input callback with System Audio allocated: {heap:?}");
    let mut out = vec![vec![0.0; 480]; 4];
    recorder.monitor.pop_into(&mut out, 480, 48_000);
    assert_eq!([out[0][100], out[1][100], out[2][100], out[3][100]], [0.1, 0.2, 0.5, -0.5]);
    let refused = SystemAudio::Refused("no".into());
    assert_eq!(refused.report(48_000).state, "refused");
}

#[test]
fn a_refused_loopback_leaves_the_pair_silent_and_the_input_running() {
    let device = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
    let fake = FakeBackend::new(device).with_capture(2, false).with_loopback(device);
    fake.fail_next_loopback(ab::OpenError::InUse("held exclusively".into()));
    let plan = ab::Backend::plan_capture(&fake, &ab::InputWish::default()).unwrap();
    let mut recorder = crate::record::Recorder::build(&fake, &plan.endpoint, &plan.attempts[0], None, None, true).unwrap();
    recorder.start().unwrap();
    recorder.attach_system_audio(open_on(&fake, None));
    assert_eq!(recorder.system_audio_report().state, "refused", "Audio Devices says why; the session's input is not failed");
    let mic: Vec<f32> = (0..480).flat_map(|_| [0.1, 0.2]).collect();
    assert!(fake.pump_capture(480, ab::Stamp::INVALID, device, &mut SliceSource { data: &mic, channels: 2 }));
    let mut out = vec![vec![1.0; 480]; 4];
    recorder.monitor.pop_into(&mut out, 480, 48_000);
    assert_eq!([out[0][10], out[1][10], out[2][10], out[3][10]], [0.1, 0.2, 0.0, 0.0], "the device's inputs run; the pair is silence");
    let plain = crate::record::Recorder::build(&fake, &plan.endpoint, &plan.attempts[0], None, None, false).unwrap();
    assert_eq!((plain.channels, plain.system_channel(), plain.system_audio_report().state), (2, None, "off"));
}

#[path = "system_audio_spell_tests.rs"]
mod spells;

#[path = "system_audio_reader_tests.rs"]
mod reader;
