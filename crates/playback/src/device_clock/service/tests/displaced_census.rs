//! A CENSUS of every generated start (the original 15,123 and the widened population): each case's
//! outcome and the host time it resolved at, one line per case. A MEASUREMENT, not a gate (ignored;
//! run with `--ignored --nocapture`): two builds' censuses are compared line by line to count the
//! starts one refuses or delays that the other placed Exact.
use super::displaced_stream::record;
use super::displaced_sweep::generated;
use super::displaced_widened::{FAMILIES, widened};
use crate::record::start::observed::measured_strictly;

fn census(label: &str, strict: bool) {
    let run = |case: &super::displaced::Case| if strict { measured_strictly(|| record(case)) } else { record(case) };
    for period in [256, 1_024, 4_096] {
        for g in generated(period) {
            let r = run(&g.case);
            println!("{label}\t{period}\toriginal\t{}\t{:?}\t{:?}", g.what, r.outcome, r.resolved_at);
        }
        for family in FAMILIES {
            for w in widened(period, family) {
                let r = run(&w.case);
                println!("{label}\t{period}\t{family:?}\t{}\t{:?}\t{:?}", w.what, r.outcome, r.resolved_at);
            }
        }
    }
}

#[test]
#[ignore = "a measurement for the maintainer, not a gate"]
fn census_of_every_generated_start() {
    census("census", false);
}

/// The same census under the strict coverage variant (every member of a start's region judged
/// before Exact; `decide::measured_strictly`): what that variant would cost.
#[test]
#[ignore = "a measurement for the maintainer, not a gate"]
fn census_of_every_generated_start_strictly() {
    census("strict", true);
}
