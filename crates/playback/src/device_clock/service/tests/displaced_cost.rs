//! THE USABILITY COST of excursion detection (the sweep ruling, section 5: "A musician on a separate
//! input may have a recording stopped and kept unplaced when a short timing excursion is observed.
//! That is a real usability cost and should be measured"). A MEASUREMENT, not a gate (ignored; run
//! with `--ignored --nocapture`): every sweep case is recorded twice on the same thread, once with
//! excursion detection off (the decision as it was at `4d0b7fe8`) and once as built, and every start
//! placed Exact before and refused now is counted by period and rate, by displacement kind, size and
//! length, and by latch position. Nothing is asserted beyond the run itself.
use super::displaced_stream::{Outcome, record};
use super::displaced_sweep::generated;
use crate::record::start::observed::measured_without_excursions;
use std::collections::BTreeMap;

#[test]
#[ignore = "a measurement for the maintainer, not a gate"]
fn the_usability_cost_of_refusing_excursions() {
    let mut by_rate: BTreeMap<(u64, u64), (usize, usize, usize)> = BTreeMap::new();
    let mut by_shift: BTreeMap<(u64, String, i64, u64), usize> = BTreeMap::new();
    let mut by_latch: BTreeMap<(u64, String), usize> = BTreeMap::new();
    let mut other_changes = Vec::new();
    for period in [256, 1_024, 4_096] {
        for g in generated(period) {
            let before = measured_without_excursions(|| record(&g.case)).outcome;
            let now = record(&g.case).outcome;
            let entry = by_rate.entry((period, g.case.rate)).or_default();
            entry.0 += 1;
            if matches!(before, Outcome::Exact(_)) {
                entry.1 += 1;
            }
            match (before, now) {
                (Outcome::Exact(_), Outcome::Refused(_)) => {
                    entry.2 += 1;
                    if let Some((kind, ns, len)) = g.shift {
                        *by_shift.entry((period, format!("{kind:?}"), ns, len)).or_default() += 1;
                    }
                    let latch = ["Before", "Within", "After"].iter().find(|l| g.what.contains(*l)).copied().unwrap_or("other");
                    *by_latch.entry((period, latch.to_string())).or_default() += 1;
                }
                (a, b) if a != b => other_changes.push(format!("{period} {}: {a:?} -> {b:?}", g.what)),
                _ => {}
            }
        }
    }
    println!("cost by period and rate: (cases, Exact before, Exact before now refused)");
    for ((period, rate), (cases, exact, refused)) in &by_rate {
        println!("cost {period} {rate}: {cases} cases, {exact} Exact before, {refused} now refused");
    }
    println!("cost by displacement (period, kind, signed ns, length in blocks): refused");
    for ((period, kind, ns, len), n) in &by_shift {
        println!("cost shift {period} {kind} {ns} x{len}: {n}");
    }
    for ((period, latch), n) in &by_latch {
        println!("cost latch {period} {latch}: {n}");
    }
    println!("other outcome changes: {}", other_changes.len());
    for line in &other_changes {
        println!("cost other: {line}");
    }
}
