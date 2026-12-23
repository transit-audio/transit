//! THE QUALIFICATION MEASUREMENT of the three outcomes (design note b076e, section f; the
//! maintainer's ruling of 2026-12-16: "Measure and report the magnitude and frequency of estimated
//! placement errors") over the REALISTIC PLACEMENT QUALIFICATION population: every generated start
//! (the original 15,123 and the widened 16,796, which admits only streams the code's own backends
//! can deliver: `Case::stream_valid`, redefined from their conventions in b076j), judged by the S-D oracle, counted by outcome, with the error of
//! every Estimated start against the generator's truth. It PRINTS the tables and PINS the counts;
//! an Exact the oracle rejects fails it. Malformed backward-timestamp streams (a host stamp
//! stepping back, one backend stamp stepping back beyond the tolerance alone) are not counted here:
//! they are the robustness fixtures of `displaced_witness.rs`.
//!
//! Each start is recorded and judged once: the sweep of a population at a period (`displaced_sweep.rs`,
//! `displaced_widened.rs`) makes its own assertions and returns its tally for the census. The sweeps'
//! tests are the rows of the table here.
use super::displaced_sweep::{Tally, sweep};
use super::displaced_widened::widened_sweep;

macro_rules! census {
    ($(#[$doc:meta])* $($sweep:ident($period:literal) as $test:ident: $population:literal, $counts:expr;)+) => {
        $(#[$doc])*
        const PINNED: [(&str, u64, [usize; 3]); 6] = [$(($population, $period, $counts)),+];

        $(
            #[test]
            fn $test() {
                assert_census($population, $period, &$sweep($period));
            }
        )+
    };
}

// Each row is one sweep: the test that records the population at the period, judges it and checks
// its census against the counts beside it. A sweep has no other test, so none runs without its
// census, and removing one removes its row
// ([`the_census_pins_every_population_at_every_period`] then fails).
census! {
    /// Outcome counts per (population, period): (Exact, Estimated, Unplaced), MEASURED on the
    /// conventions-based population (b076j: small backsteps, restarts, all-zero invalid stamps and the
    /// START convention admitted). b076i's idealized filter gave 150 / 423 / 1,689 (256 frames),
    /// 222 / 498 / 2,593 (1,024) and 333 / 557 / 3,016 (4,096); before any filter the widened
    /// population also held streams no backend delivers (host stamps stepping backward, backend capture
    /// times stepping back beyond the tolerance alone, blocks ending after a callback that is not their
    /// stamp): 275 / 668 / 3,557, 314 / 690 / 3,707 and 396 / 746 / 3,718, every Estimated start beyond
    /// 5 ms among them.
    sweep(256) as displaced_input_stamps_meet_the_observed_placement_oracle_at_256_frames: "original", [18, 223, 4_637];
    widened_sweep(256) as widened_displacements_meet_the_observed_placement_oracle_at_256_frames: "widened", [382, 770, 3_172];
    sweep(1_024) as displaced_input_stamps_meet_the_observed_placement_oracle_at_1024_frames: "original", [18, 252, 4_764];
    widened_sweep(1_024) as widened_displacements_meet_the_observed_placement_oracle_at_1024_frames: "widened", [473, 831, 4_544];
    sweep(4_096) as displaced_input_stamps_meet_the_observed_placement_oracle_at_4096_frames: "original", [19, 120, 5_072];
    widened_sweep(4_096) as widened_displacements_meet_the_observed_placement_oracle_at_4096_frames: "widened", [627, 892, 5_105];
}

/// The oracle's passing classes of an Exact and an Unplaced start ("estimated" is its own).
const EXACT: [&str; 5] = ["clean", "E1", "E5", "far", "settling edge"];
const UNPLACED: [&str; 3] = ["refused", "no timing", "no subsequent"];

/// The displacement's magnitude of a generated case, from its description (`Kind ±ns x...`); none
/// for a clean control.
fn magnitude(what: &str) -> Option<u64> {
    what.split_whitespace().find_map(|word| word.trim_start_matches(['-', '+']).parse::<u64>().ok().filter(|&ns| ns >= 1_000_000))
}

/// Median, 95th percentile and maximum of `errors` (absolute frames).
fn spread(errors: &mut [u64]) -> (u64, u64, u64) {
    if errors.is_empty() {
        return (0, 0, 0);
    }
    errors.sort_unstable();
    let at = |q: usize| errors[((errors.len() - 1) * q).div_ceil(100)];
    (at(50), at(95), at(100))
}

/// Print one population's table; its (Exact, Estimated, Unplaced) counts.
fn report(label: &str, period: u64, tally: &Tally) -> [usize; 3] {
    let count = |classes: &[&str]| classes.iter().map(|c| tally.classes.get(c).copied().unwrap_or(0)).sum::<usize>();
    let counts = [count(&EXACT), count(&["estimated"]), count(&UNPLACED)];
    println!(
        "census {label} {period}: {} starts; Exact {}, Estimated {}, Unplaced {}; oracle failures {}",
        tally.cases,
        counts[0],
        counts[1],
        counts[2],
        tally.failed()
    );
    let ms = |frames: u64, rate: u64| frames as f64 * 1_000.0 / rate as f64;
    for (name, filter) in [("all", None), ("2.1 ms", Some(2_100_000)), ("3.1 ms", Some(3_100_000)), ("20.1 ms", Some(20_100_000))] {
        let chosen: Vec<&(i64, u64, String)> =
            tally.estimated.iter().filter(|(_, _, what)| filter.is_none_or(|ns| magnitude(what) == Some(ns))).collect();
        let mut errors: Vec<u64> = chosen.iter().map(|(error, _, _)| error.unsigned_abs()).collect();
        let mut errors_ms: Vec<f64> = chosen.iter().map(|(error, rate, _)| ms(error.unsigned_abs(), *rate)).collect();
        errors_ms.sort_by(f64::total_cmp);
        let above = errors_ms.iter().filter(|&&e| e > 2.0).count();
        let above5 = errors_ms.iter().filter(|&&e| e > 5.0).count();
        let exact_zero = errors.iter().filter(|&&e| e == 0).count();
        let (median, p95, max) = spread(&mut errors);
        let q = |p: usize| errors_ms.get(((errors_ms.len().max(1) - 1) * p).div_ceil(100)).copied().unwrap_or(0.0);
        println!(
            "census {label} {period} estimated error, {name}: n {}, on the truth {exact_zero}, median {median} frames ({:.3} ms), p95 {p95} frames ({:.3} ms), max {max} frames ({:.3} ms), above 2 ms {above}, above 5 ms {above5}",
            errors.len(),
            q(50),
            q(95),
            q(100)
        );
    }
    // Every Estimated start more than 5 ms from its truth, by its case (the shapes behind the
    // largest errors, for the qualification report).
    for (error, rate, what) in tally.estimated.iter().filter(|(error, rate, _)| ms(error.unsigned_abs(), *rate) > 5.0) {
        println!("census {label} {period} estimated beyond 5 ms: {error} frames ({:.3} ms): {what}", ms(error.unsigned_abs(), *rate));
    }
    counts
}

/// The census of one population at one period, from the tally its sweep judged: print the table,
/// then no Exact with an oracle failure, no oracle failure at all, and the [`PINNED`] counts.
fn assert_census(label: &str, period: u64, tally: &Tally) {
    let counts = report(label, period, tally);
    // Exact with an oracle failure: none (every failure is logged by kind).
    tally.log(&format!("census {label} {period}"));
    let exact_failures = tally.failures.values().flatten().filter(|line| line.contains(": Exact(")).count();
    assert_eq!(exact_failures, 0, "census {label} {period}: Exact with an oracle failure");
    assert_eq!(tally.failed(), 0, "census {label} {period}: oracle failures");
    let pinned = PINNED.iter().find(|&&(l, p, _)| l == label && p == period).map(|&(_, _, counts)| counts);
    assert_eq!(Some(counts), pinned, "census {label} {period}: [Exact, Estimated, Unplaced]");
}

/// The table holds each population at each period once, and every generated start.
#[test]
fn the_census_pins_every_population_at_every_period() {
    let rows = PINNED.map(|(label, period, _)| (label, period));
    let periods = [256, 1_024, 4_096].map(|period| [("original", period), ("widened", period)]);
    assert_eq!(rows.as_slice(), periods.as_flattened());
    let starts = |label| PINNED.iter().filter(|(l, ..)| *l == label).flat_map(|(_, _, counts)| counts).sum::<usize>();
    assert_eq!((starts("original"), starts("widened")), (15_123, 16_796));
}
