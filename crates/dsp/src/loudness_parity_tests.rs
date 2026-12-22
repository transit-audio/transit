//! Parity gate for the live loudness meter (#869): [`LiveLoudness`] against the frozen pre-#869 copy
//! ([`Legacy`]) and the bounce's offline integrator ([`LoudnessMeter`], the independent reference).
//!
//! Every comparison is on bits: the `integrated_lufs()` reading as `f32` bits (`None` included) and the
//! `gated_blocks()` count. The shipping meter and the frozen one are fed the same planar blocks in lockstep and
//! compared after every `process` call, so a reading that is right only at the end of a program still fails.
//! The offline meter is compared at the end of each program. Nothing is loosened: one differing bit fails.
//!
//! What this verifies and what it cannot: every arithmetic step of the shipping meter is the frozen one's and
//! the offline one's, in the same order, except the base-10 logarithm in the LUFS conversion, which is the
//! library's portable one (`libm`) on the live side and the platform's in the frozen and offline meters. The
//! two logarithms can differ in the last bit of an `f64`; the readings are `f32`, so a difference shows only
//! where that last bit decides the `f32` rounding. Equal bits are therefore established by these tests on the
//! platforms CI runs, not guaranteed by construction for every input.
//!
//! Summary rows print as `PARITY|...` (run with `--nocapture`). Test only.

use crate::MIN_DB;
use crate::loudness::LiveLoudness;
use crate::loudness_parity_legacy::Legacy;
use crate::meter::LoudnessMeter;

const RATES: [u32; 5] = [44_100, 48_000, 88_200, 96_000, 192_000];

type Planar = Vec<Vec<f32>>;
/// A reading as bits, and the gated block count.
type Out = (Option<u32>, u64);

// ---------------------------------------------------------------- signals

struct Lcg(u64);
impl Lcg {
    /// Fixed 64-bit LCG (Knuth MMIX constants); 24 high bits mapped to [-1, 1).
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 40) as f32) / 8_388_608.0 - 1.0
    }
}

fn dbfs(db: f64) -> f32 {
    10f64.powf(db / 20.0) as f32
}
fn secs(sr: u32, s: f64) -> usize {
    (f64::from(sr) * s).round() as usize
}
fn sine(sr: u32, ch: usize, hz: f64, amp: f32, n: usize) -> Planar {
    (0..ch)
        .map(|c| (0..n).map(|i| (f64::from(amp) * (std::f64::consts::TAU * hz * i as f64 / f64::from(sr) + 0.37 * c as f64).sin()) as f32).collect())
        .collect()
}
fn noise(seed: u64, ch: usize, amp: f32, n: usize) -> Planar {
    (0..ch)
        .map(|c| {
            let mut g = Lcg(seed.wrapping_add(7_919 * c as u64 + 1));
            (0..n).map(|_| amp * g.next()).collect()
        })
        .collect()
}
fn silence(ch: usize, n: usize) -> Planar {
    vec![vec![0.0; n]; ch]
}
fn cat(parts: &[Planar]) -> Planar {
    let ch = parts.first().map_or(0, Vec::len);
    (0..ch).map(|c| parts.iter().flat_map(|p| p[c].iter().copied()).collect()).collect()
}
fn truncate(io: &Planar, n: usize) -> Planar {
    io.iter().map(|c| c[..n.min(c.len())].to_vec()).collect()
}

// ---------------------------------------------------------------- meters

fn live_out(m: &LiveLoudness) -> Out {
    (m.integrated_lufs().map(f32::to_bits), m.gated_blocks())
}
fn legacy_out(m: &Legacy) -> Out {
    (m.integrated_lufs().map(f32::to_bits), m.gated_blocks())
}
fn offline_out(m: &LoudnessMeter) -> Out {
    let v = m.integrated_lufs();
    ((v != MIN_DB).then_some(v.to_bits()), m.gated_blocks())
}

/// Calls `f` with consecutive `block`-frame slices of `io`.
fn chunks(io: &Planar, block: usize, mut f: impl FnMut(&[Vec<f32>], usize)) {
    let n = io.first().map_or(0, Vec::len);
    let mut p = 0;
    while p < n {
        let e = (p + block).min(n);
        let part: Planar = io.iter().map(|c| c[p..e].to_vec()).collect();
        f(&part, e - p);
        p = e;
    }
}

/// Feeds the shipping and the frozen meter the same blocks; equal after every call.
fn lockstep(label: &str, live: &mut LiveLoudness, old: &mut Legacy, io: &Planar, block: usize) -> Out {
    let mut at = 0;
    chunks(io, block, |p, n| {
        live.process(p, n);
        old.process(p, n);
        at += n;
        assert_eq!(live_out(live), legacy_out(old), "{label} block {block}: after frame {at}");
    });
    live_out(live)
}

/// One program through all three meters, fresh, at each block size; returns the shipping meter's result.
fn case(label: &str, sr: f32, ch: usize, io: &Planar, blocks: &[usize]) -> Out {
    let mut last = (None, 0);
    for &b in blocks {
        let (mut live, mut old) = (LiveLoudness::new(sr, ch), Legacy::new(sr, ch));
        assert_eq!(live_out(&live), (None, 0), "{label}: a new meter reads nothing");
        last = lockstep(label, &mut live, &mut old, io, b);
        let mut off = LoudnessMeter::new(sr, ch);
        chunks(io, b, |p, n| off.process(p, n));
        assert_eq!(last, offline_out(&off), "{label} block {b}: live against offline");
    }
    last
}

fn summary(name: &str, runs: usize) {
    println!("PARITY|{name}|programs {runs}|bit-identical to the pre-#869 meter at every block and to the offline meter at the end");
}

// ---------------------------------------------------------------- programs

#[test]
fn parity_silence_and_no_reading_before_the_first_gated_block() {
    let mut runs = 0;
    for sr in RATES {
        let f = sr as f32;
        assert_eq!(case("silence", f, 2, &silence(2, secs(sr, 3.0)), &[512]), (None, 0));
        assert_eq!(case("-90 dBFS sine", f, 2, &sine(sr, 2, 1000.0, dbfs(-90.0), secs(sr, 3.0)), &[512]), (None, 0));
        assert_eq!(case("-85 dBFS noise", f, 1, &noise(1, 1, dbfs(-85.0), secs(sr, 3.0)), &[512]), (None, 0));
        assert_eq!(case("empty", f, 2, &silence(2, 0), &[512]), (None, 0));
        let full = sine(sr, 2, 1000.0, dbfs(-20.0), secs(sr, 0.5));
        let (sub, four) = (secs(sr, 0.1), secs(sr, 0.1) * 4);
        for n in [1, sub, 3 * sub, four - 1, four, four + 1, four + sub - 1, four + sub] {
            let out = case(&format!("first block n {n}"), f, 2, &truncate(&full, n), &[512, 1]);
            assert_eq!(out.1, (n / sub).saturating_sub(3) as u64, "{sr} n {n}");
        }
        runs += 12;
    }
    summary("silence_and_first_block", runs);
}

#[test]
fn parity_steady_sines() {
    let mut runs = 0;
    for sr in RATES {
        for ch in [1usize, 2] {
            for db in [-80.0, -66.0, -60.0, -45.0, -30.0, -23.0, -14.0, -6.0, -1.0] {
                for hz in [60.0, 1000.0, 9000.0] {
                    case(&format!("{sr} {ch}ch {db} dBFS {hz} Hz"), sr as f32, ch, &sine(sr, ch, hz, dbfs(db), secs(sr, 2.0)), &[512]);
                    runs += 1;
                }
            }
        }
    }
    summary("steady_sines", runs);
}

/// A steady sine in 0.01 dB steps across the absolute gate; every step a separate program.
fn near_the_absolute_gate(name: &str, rates: &[u32]) {
    let mut runs = 0;
    for &sr in rates {
        for ch in [1usize, 2] {
            for k in 0..=140 {
                let db = -67.0 + f64::from(k) * 0.01;
                case(&format!("{sr} {ch}ch {db:.2} dBFS"), sr as f32, ch, &sine(sr, ch, 1000.0, dbfs(db), secs(sr, 1.5)), &[512]);
                runs += 1;
            }
        }
    }
    summary(name, runs);
}

/// The full 0.01 dB sweep at 44.1, 48 and 96 kHz. The exact flip amplitude at every rate, 88.2 and 192 kHz
/// included, is `parity_absolute_gate_flip_point_is_the_same_amplitude`'s.
#[test]
fn parity_near_the_absolute_gate() {
    near_the_absolute_gate("near_absolute_gate", &[44_100, 48_000, 96_000]);
}

#[test]
#[ignore = "exhaustive: the absolute gate sweep at all five rates (slow in the test profile); run on demand"]
fn parity_near_the_absolute_gate_every_rate() {
    near_the_absolute_gate("near_absolute_gate_every_rate", &RATES);
}

/// The amplitude at which each meter first accepts a single 400 ms block, bisected on the f32 bit pattern.
#[test]
fn parity_absolute_gate_flip_point_is_the_same_amplitude() {
    for sr in RATES {
        for ch in [1usize, 2] {
            let mk = |x: f32| sine(sr, ch, 1000.0, x, secs(sr, 0.4));
            let flip = |blocks: &dyn Fn(f32) -> u64| {
                let (mut lo, mut hi) = (dbfs(-85.0).to_bits(), dbfs(-62.0).to_bits());
                assert_eq!((blocks(f32::from_bits(lo)), blocks(f32::from_bits(hi))), (0, 1));
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if blocks(f32::from_bits(mid)) == 1 { hi = mid } else { lo = mid }
                }
                hi
            };
            let live = flip(&|x| {
                let mut m = LiveLoudness::new(sr as f32, ch);
                m.process(&mk(x), usize::MAX);
                m.gated_blocks()
            });
            let old = flip(&|x| {
                let mut m = Legacy::new(sr as f32, ch);
                m.process(&mk(x), usize::MAX);
                m.gated_blocks()
            });
            let off = flip(&|x| {
                let mut m = LoudnessMeter::new(sr as f32, ch);
                m.process(&mk(x), secs(sr, 0.4));
                m.gated_blocks()
            });
            println!("PARITY_FLIP|{sr}|{ch}ch|live {live:#x} pre-#869 {old:#x} offline {off:#x}");
            assert_eq!((live, live), (old, off), "{sr} {ch}ch");
            for x in [live - 1, live, live + 1] {
                case(&format!("flip {x:#x}"), sr as f32, ch, &mk(f32::from_bits(x)), &[512]);
            }
        }
    }
}

/// A loud segment, then a quieter one zoomed onto the level where the relative gate starts to keep it: three
/// passes of `points` intervals, each narrowing onto the largest jump of the reading. With `every_pass` every
/// point of every pass goes through all three meters; without it the first two passes only locate the edge with
/// the shipping meter, and the last pass, the one straddling the gate edge, goes through all three.
fn near_the_relative_gate(name: &str, rates: &[u32], points: usize, every_pass: bool) {
    let mut runs = 0;
    for &sr in rates {
        for (loud_s, quiet_s) in [(1.0, 1.0), (2.0, 3.0), (0.5, 4.0)] {
            let ch = 2;
            let mk = |x: f32| cat(&[sine(sr, ch, 1000.0, dbfs(-20.0), secs(sr, loud_s)), sine(sr, ch, 1000.0, x, secs(sr, quiet_s))]);
            let (mut lo, mut hi) = (dbfs(-50.0), dbfs(-24.0));
            for pass in 0..3 {
                let pts: Vec<f32> = (0..=points).map(|k| lo + (hi - lo) * (k as f32 / points as f32)).collect();
                let full = every_pass || pass == 2;
                let reads: Vec<f32> = pts
                    .iter()
                    .map(|&x| {
                        let out = if full {
                            runs += 1;
                            case(&format!("{sr} {loud_s}/{quiet_s} amp {x:e}"), sr as f32, ch, &mk(x), &[512])
                        } else {
                            let mut m = LiveLoudness::new(sr as f32, ch);
                            m.process(&mk(x), usize::MAX);
                            live_out(&m)
                        };
                        out.0.map_or(-200.0, f32::from_bits)
                    })
                    .collect();
                let jump = (1..reads.len()).max_by(|&a, &b| (reads[a] - reads[a - 1]).abs().total_cmp(&(reads[b] - reads[b - 1]).abs())).unwrap_or(1);
                (lo, hi) = (pts[jump - 1], pts[jump]);
            }
        }
    }
    summary(name, runs);
}

/// 44.1, 48 and 96 kHz, 16 intervals a pass, all three meters on the pass that straddles the gate edge.
#[test]
fn parity_near_the_relative_gate() {
    near_the_relative_gate("near_relative_gate", &[44_100, 48_000, 96_000], 16, false);
}

#[test]
#[ignore = "exhaustive: the relative gate zoom at four rates, 32 intervals a pass, every pass through all three meters (slow in the test profile); run on demand"]
fn parity_near_the_relative_gate_every_pass() {
    near_the_relative_gate("near_relative_gate_every_pass", &[44_100, 48_000, 96_000, 192_000], 32, true);
}

#[test]
fn parity_loud_then_quiet_programs() {
    let mut runs = 0;
    for sr in RATES {
        for (loud, quiet) in [(-14.0, -40.0), (-14.0, -24.0), (-14.0, -23.0), (-23.0, -34.0), (-23.0, -32.9), (-30.0, -60.0), (-14.0, -75.0)] {
            let f = sr as f32;
            case("sine", f, 2, &cat(&[sine(sr, 2, 1000.0, dbfs(loud), secs(sr, 2.0)), sine(sr, 2, 1000.0, dbfs(quiet), secs(sr, 4.0))]), &[512]);
            case("noise", f, 2, &cat(&[noise(3, 2, dbfs(loud), secs(sr, 2.0)), noise(4, 2, dbfs(quiet), secs(sr, 4.0))]), &[512]);
            let io =
                cat(&[sine(sr, 2, 1000.0, dbfs(quiet), secs(sr, 3.0)), sine(sr, 2, 1000.0, dbfs(loud), secs(sr, 1.0)), silence(2, secs(sr, 1.0))]);
            case("quiet, loud, silence", f, 2, &io, &[512]);
            runs += 3;
        }
    }
    summary("loud_then_quiet", runs);
}

/// Blocks louder than the top bin (+20 LUFS) keep their exact energy in the top bin, as before (#870 leaves
/// that behavior as it is).
#[test]
fn parity_blocks_louder_than_plus_20_lufs() {
    let mut runs = 0;
    for sr in RATES {
        let f = sr as f32;
        for db in [22.0, 23.0, 23.5, 23.8, 24.0, 24.5, 30.0, 40.0] {
            case("sine", f, 1, &sine(sr, 1, 1000.0, dbfs(db), secs(sr, 2.0)), &[512]);
            case("noise", f, 2, &noise(5, 2, dbfs(db), secs(sr, 2.0)), &[512]);
            runs += 2;
        }
        case("+35 then -14", f, 2, &cat(&[sine(sr, 2, 1000.0, dbfs(35.0), secs(sr, 1.0)), sine(sr, 2, 1000.0, dbfs(-14.0), secs(sr, 3.0))]), &[512]);
        runs += 1;
    }
    summary("louder_than_plus_20", runs);
}

#[test]
fn parity_noise() {
    let mut runs = 0;
    for sr in RATES {
        for ch in [1usize, 2] {
            for (i, db) in [-90.0, -75.0, -60.0, -50.0, -30.0, -20.0, -10.0, -3.0, 0.0].into_iter().enumerate() {
                case(&format!("{sr} {ch}ch {db}"), sr as f32, ch, &noise(100 + i as u64, ch, dbfs(db), secs(sr, 3.0)), &[512]);
                runs += 1;
            }
        }
    }
    summary("noise", runs);
}

/// Every width the main bus can have, with a different level per channel so the 5.1 weights (LFE 0,
/// surrounds 1.41) matter, and a program where only channel 3 (the 5.1 LFE) is loud.
#[test]
fn parity_channel_counts() {
    let mut runs = 0;
    for sr in [44_100u32, 48_000, 96_000] {
        for ch in [1usize, 2, 3, 4, 6, 8, 12, 16] {
            let f = sr as f32;
            let io: Planar = (0..ch).map(|c| sine(sr, 1, 220.0 * (c as f64 + 1.0), dbfs(-40.0 + 3.0 * c as f64), secs(sr, 2.0)).remove(0)).collect();
            case("sines", f, ch, &io, &[512]);
            case("noise", f, ch, &noise(9, ch, dbfs(-24.0), secs(sr, 2.0)), &[512]);
            let mut one = silence(ch, secs(sr, 2.0));
            one[3.min(ch - 1)] = sine(sr, 1, 60.0, dbfs(-10.0), secs(sr, 2.0)).remove(0);
            case("one loud channel", f, ch, &one, &[512]);
            runs += 3;
        }
    }
    summary("channel_counts", runs);
}

/// The caller hands fewer buffers than the meter's width (the missing channels are silent and their filters
/// do not run), or more (the extra ones are ignored), or buffers of different lengths (the shortest wins).
#[test]
fn parity_buffers_narrower_wider_or_shorter_than_the_meter() {
    let sr = 48_000u32;
    let (mut live, mut old) = (LiveLoudness::new(sr as f32, 6), Legacy::new(sr as f32, 6));
    let six = noise(81, 6, dbfs(-20.0), secs(sr, 2.0));
    lockstep("six", &mut live, &mut old, &six, 512);
    lockstep("two of six", &mut live, &mut old, &noise(82, 2, dbfs(-18.0), secs(sr, 2.0)), 333);
    lockstep("six again", &mut live, &mut old, &six, 128);
    lockstep("ten of six", &mut live, &mut old, &noise(83, 10, dbfs(-26.0), secs(sr, 2.0)), 512);
    // No buffers at all still advances time with silence, frames as the caller says.
    for _ in 0..40 {
        live.process(&[], 4_800);
        old.process(&[], 4_800);
        assert_eq!(live_out(&live), legacy_out(&old), "no buffers");
    }
    let mut uneven = noise(84, 6, dbfs(-12.0), secs(sr, 1.0));
    uneven[4].truncate(1_000);
    for _ in 0..20 {
        live.process(&uneven, 48_000);
        old.process(&uneven, 48_000);
        assert_eq!(live_out(&live), legacy_out(&old), "uneven buffers");
    }
    assert!(live.gated_blocks() > 0);
    summary("narrow_wide_short_buffers", 1);
}

#[test]
fn parity_lengths_ending_mid_window_and_block_sizes() {
    let mut runs = 0;
    for sr in RATES {
        let sub = secs(sr, 0.1);
        let full = noise(31, 2, dbfs(-22.0), sub * 12);
        for k in 3..=11usize {
            for d in [0isize, -1, 1, (sub / 2) as isize, 7] {
                let n = ((k * sub) as isize + d) as usize;
                case(&format!("{sr} len {n}"), sr as f32, 2, &truncate(&full, n), &[64, 128, 512, 4096]);
                runs += 4;
            }
        }
        case(&format!("{sr} odd length"), sr as f32, 2, &noise(32, 2, dbfs(-18.0), 7 * sub + 12_347), &[1, 64, 128, 512, 4096, 777, 100_000]);
        runs += 7;
    }
    summary("lengths_and_block_sizes", runs);
}

/// Rates beyond the usual ones: 100 ms ties and fractions, the extremes, fractional `f32` rates, and rates
/// the meter does not accept (below 1 kHz, non-finite: the 48 kHz fallback; above 1.536 MHz: clamped).
#[test]
fn parity_other_sample_rates() {
    let mut runs = 0;
    let odd = [
        1_000.0f32,
        1_004.99,
        1_005.0,
        1_005.01,
        8_000.0,
        11_025.0,
        12_345.0,
        22_050.0,
        32_000.0,
        44_100.5,
        47_999.9,
        176_400.0,
        384_000.0,
        768_000.0,
        1_535_999.0,
        1_536_000.0,
    ];
    let refused = [999.9f32, 0.0, -48_000.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1_536_001.0, 4.0e6];
    for f in odd.into_iter().chain(refused) {
        let sr = if f.is_finite() && f >= 1_000.0 { f.min(1_536_000.0).round() as u32 } else { 48_000 };
        let (live, old) = (LiveLoudness::new(f, 2), Legacy::new(f, 2));
        assert_eq!(live.sample_rate().to_bits(), old.sample_rate().to_bits(), "{f}");
        let secs_here = if sr > 400_000 { 1.0 } else { 2.0 };
        case(&format!("{f} sine"), f, 2, &sine(sr, 2, 100.0, dbfs(-23.0), secs(sr, secs_here)), &[512]);
        case(&format!("{f} noise"), f, 1, &noise(41, 1, dbfs(-30.0), secs(sr, secs_here)), &[512]);
        runs += 2;
    }
    summary("other_sample_rates", runs);
}

/// Non-finite input samples are zeroed before the K-weighting filter, as before.
#[test]
fn parity_non_finite_input() {
    let mut runs = 0;
    for sr in [44_100u32, 48_000, 192_000] {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for count in [1usize, 100] {
                let mut io = sine(sr, 2, 1000.0, dbfs(-20.0), secs(sr, 3.0));
                let at = secs(sr, 1.0);
                for i in 0..count {
                    io[0][at + i] = bad;
                }
                case(&format!("{sr} {bad} x{count}"), sr as f32, 2, &io, &[512]);
                runs += 1;
            }
            assert_eq!(case(&format!("{sr} all {bad}"), sr as f32, 2, &vec![vec![bad; secs(sr, 2.0)]; 2], &[512]), (None, 0));
            runs += 1;
        }
    }
    summary("non_finite_input", runs);
}

// ---------------------------------------------------------------- negative controls

/// The gate can fail: a meter one surround weight off, one at another rate, or one that skipped a reset
/// reads differently from the shipping meter on the same program.
#[test]
fn parity_harness_discriminates() {
    let sr = 48_000u32;
    let io = noise(51, 6, dbfs(-24.0), secs(sr, 3.0));
    let run_live = || {
        let mut m = LiveLoudness::new(sr as f32, 6);
        chunks(&io, 512, |p, n| m.process(p, n));
        live_out(&m)
    };
    let run_old = |mut m: Legacy| {
        chunks(&io, 512, |p, n| m.process(p, n));
        legacy_out(&m)
    };
    let reference = run_live();
    assert_eq!(run_old(Legacy::new(sr as f32, 6)), reference);
    let mut w = [0.0f32; 16];
    w[..6].copy_from_slice(&[1.0, 1.0, 1.0, 0.0, 1.40, 1.41]);
    assert_ne!(run_old(Legacy::with_weights(sr as f32, 6, w)), reference, "surround weight 1.40");
    w[..6].copy_from_slice(&[1.0, 1.0, 1.0, 1.0, 1.41, 1.41]);
    assert_ne!(run_old(Legacy::with_weights(sr as f32, 6, w)), reference, "LFE weight 1");
    assert_ne!(run_old(Legacy::new(44_100.0, 6)), reference, "44.1 kHz steps");
    let mut skipped = Legacy::new(sr as f32, 6);
    chunks(&noise(52, 6, dbfs(-14.0), secs(sr, 2.0)), 512, |p, n| skipped.process(p, n));
    assert_ne!(run_old(skipped), reference, "no reset after a louder program");
}

#[path = "loudness_parity_reset_tests.rs"]
mod reset;

#[path = "loudness_parity_cost_tests.rs"]
mod cost;

#[path = "loudness_parity_callback_tests.rs"]
mod callback;

/// The library meter on its own: samples on zero-weight lanes past the last weighted one, finite or not, leave
/// the reading and the count exactly as zeros there do. The shipping meter always writes zeros on those lanes;
/// this pins the library's side of that contract at whatever revision is pinned.
#[test]
fn library_ignores_any_sample_on_trailing_zero_weight_lanes() {
    use transit_audio_loudness::Integrated;
    for active in [1usize, 2, 6, 8] {
        let mut w = [0.0f32; 16];
        w[..active].fill(1.0);
        let io = noise(61, active, dbfs(-20.0), secs(48_000, 3.0));
        let run = |junk: f32| {
            let mut m = Box::new(Integrated::<16>::new(48_000, w).expect("valid"));
            for n in 0..io[0].len() {
                let frame: [f32; 16] = std::array::from_fn(|c| io.get(c).map_or(junk, |ch| ch[n]));
                m.push(&frame);
            }
            (m.integrated_lufs().map(f32::to_bits), m.gated_blocks())
        };
        let zeros = run(0.0);
        assert!(zeros.1 > 0);
        for junk in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, 1.0, -0.5] {
            assert_eq!(run(junk), zeros, "{active} active, {junk} on the trailing lanes");
        }
    }
}
