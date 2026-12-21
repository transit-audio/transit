//! Negative controls: each group of witnesses is shown to fail when what it freezes changes. A
//! perturbed input moves the frozen output (fit, latch, evidence); the frozen horizon reads and the
//! frozen half-way conversions are checked against the alternatives a changed constant or rounding
//! rule would give. No production code is altered for them.
use super::{FORMAT, first_difference, fixtures, parse, read_fixture, replay};

/// Replay a committed trace with `edit` applied to its parsed events; the first line where the
/// replay differs from the committed expectation (None: no difference).
fn perturbed(name: &str, edit: impl Fn(&mut super::Event) -> bool) -> Option<String> {
    let mut trace = parse(&read_fixture(&format!("{name}.trace")));
    let edited = trace.events.iter_mut().map(edit).filter(|e| *e).count();
    assert!(edited > 0, "{name}: the control edited nothing");
    first_difference(&read_fixture(&format!("{name}.expected")), &replay(&trace))
}

fn shift(e: &mut super::Event, key: &str, by: i64) {
    let value: i64 = e.fields[key].parse().unwrap();
    e.fields.insert(key.to_string(), (value + by).to_string());
}

/// Fit group: one host stamp 1 ns later changes the frozen fit (its published bits).
#[test]
fn replay871_control_fit_detects_a_one_nanosecond_stamp_change() {
    let d = perturbed("replay871_steady_backend_estimate_output", |e| {
        let hit = e.kind == "obs" && e.fields["first_frame"] == "10240";
        if hit {
            shift(e, "host", 1);
        }
        hit
    })
    .expect("a 1 ns change of one stamp must change the frozen output");
    assert!(d.contains(" map o ") || d.contains(" read o ") || d.contains(" f2h ") || d.contains(" h2f "), "the fit's output moved first: {d}");
}

/// Fit group: the frozen horizon witness pins the 100 ms horizon to the nanosecond at both ends,
/// so a horizon constant (or validity check) changed by 1 ns either way changes a frozen line:
/// reads at valid_until and one past it, and conversions on the snapshot at observed_at less one,
/// observed_at, valid_until and one past it.
#[test]
fn replay871_control_horizon_reads_pin_the_constant() {
    let text = read_fixture("replay871_horizon_edges.expected");
    let reads: Vec<bool> = text.lines().filter(|l| l.contains(" read o ")).map(|l| !l.contains(" map=none ")).collect();
    // The plain reads at valid_until less one, at it and one past it, then the final snapshot read.
    assert_eq!(&reads[reads.len() - 4..], &[true, true, false, true], "a map read through valid_until and not after");
    let last: Vec<&str> = text.lines().rev().filter(|l| l.contains(" f2h o ")).take(4).collect();
    let results: Vec<bool> = last.iter().rev().map(|l| l.ends_with("error=Stale")).collect();
    assert_eq!(results, [true, false, false, true], "conversions Stale before observed_at and after valid_until only: {last:?}");
}

/// The value a half-way conversion gives under three rounding rules: half away from zero (the
/// contract), half to even and half toward zero.
fn rules(x: f64) -> [i128; 3] {
    let away = x.round() as i128;
    let even = x.round_ties_even() as i128;
    let toward = if x.fract().abs() == 0.5 { x.trunc() as i128 } else { away };
    [away, even, toward]
}

/// Rounding group: every half-way query of the rounding witness is frozen at half away from zero
/// on the signed local delta (checked against the published map's own origin, offset and period),
/// and enough of them publish a value another rule would not (so a changed rule fails).
#[test]
fn replay871_control_rounding_half_away_from_zero() {
    let text = read_fixture("replay871_rounding_at_a_half.expected");
    let mut maps = std::collections::BTreeMap::new();
    let (mut forward, mut inverse) = (0, 0);
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let field = |key: &str| tokens.iter().find_map(|t| t.strip_prefix(&format!("{key}="))).unwrap_or_else(|| panic!("{key} in {line}"));
        if tokens.get(1) == Some(&"map") {
            maps.insert(
                tokens[2].to_string(),
                (
                    field("frame_origin").parse::<i128>().unwrap(),
                    field("host_origin").parse::<i128>().unwrap(),
                    f64::from_bits(u64::from_str_radix(field("offset"), 16).unwrap()),
                    f64::from_bits(u64::from_str_radix(field("npf"), 16).unwrap()),
                ),
            );
        }
        let Some(&kind) = tokens.get(1).filter(|k| **k == "f2h" || **k == "h2f") else { continue };
        let (fo, ho, offset, npf) = maps[tokens[2]];
        let result = tokens.last().unwrap();
        if kind == "f2h" {
            let local = offset + (field("frame").parse::<i128>().unwrap() - fo) as f64 * npf;
            if local.fract().abs() != 0.5 {
                continue;
            }
            let [away, even, toward] = rules(local);
            assert_eq!(result.parse::<i128>().unwrap(), ho + away, "{line}");
            // Counted where another rule would publish another value.
            forward += usize::from(away != even || away != toward);
        } else {
            let local = ((field("host").parse::<i128>().unwrap() - ho) as f64 - offset) / npf;
            if local.fract().abs() != 0.5 {
                continue;
            }
            let [away, even, toward] = rules(local);
            let at = |delta: i128| if delta < 0 { "error=OutsideWindow".to_string() } else { (fo + delta).to_string() };
            assert_eq!(*result, at(away), "{line}");
            inverse += usize::from(at(even) != at(away) || at(toward) != at(away));
        }
    }
    assert!(forward >= 4 && inverse >= 4, "half-way probes that tell the rules apart: {forward} forward, {inverse} inverse");
}

/// Placement group: every output stamp 1 us later moves the latch's host time, and the frozen
/// latch line differs.
#[test]
fn replay871_control_placement_detects_a_moved_latch() {
    let name = "replay871_heard_take_on_valid_stamps";
    let mut trace = parse(&read_fixture(&format!("{name}.trace")));
    for e in trace.events.iter_mut().filter(|e| e.kind == "obs" && e.stream.as_deref() == Some("o")) {
        for key in ["host", "bcb", "bfr"] {
            shift(e, key, 1_000);
        }
    }
    let got = replay(&trace);
    let latch =
        |text: &str| text.lines().filter(|l| l.contains(" daw.status Started")).map(|l| l.split_once(' ').unwrap().1.to_string()).collect::<Vec<_>>();
    let want = latch(&read_fixture(&format!("{name}.expected")));
    assert!(!want.is_empty(), "the witness latched");
    assert_ne!(latch(&got), want, "a 1 us move of the output clock moves the frozen latch");
}

/// Placement group: without the displaced capture stamp the estimated witness's evidence changes
/// (the frozen placement line differs).
#[test]
fn replay871_control_placement_detects_changed_evidence() {
    let name = "replay871_estimated_on_a_displaced_capture";
    let mut trace = parse(&read_fixture(&format!("{name}.trace")));
    // The displaced block: the one input observation whose callback-to-capture distance differs.
    let gap = |e: &super::Event| e.fields["bcb"].parse::<i64>().unwrap() - e.fields["bfr"].parse::<i64>().unwrap();
    let inputs: Vec<usize> =
        (0..trace.events.len()).filter(|&i| trace.events[i].kind == "obs" && trace.events[i].stream.as_deref() == Some("i")).collect();
    // The usual distance: the median of all.
    let mut gaps: Vec<i64> = inputs.iter().map(|&i| gap(&trace.events[i])).collect();
    gaps.sort_unstable();
    let usual = gaps[gaps.len() / 2];
    // Floored device times move the distance by a nanosecond; the displacement is 2.05 ms.
    let displaced: Vec<usize> = inputs.iter().copied().filter(|&i| (gap(&trace.events[i]) - usual).abs() > 1_000_000).collect();
    assert_eq!(displaced.len(), 1, "one displaced capture stamp");
    shift(&mut trace.events[displaced[0]], "bfr", -2_050_000);
    let got = replay(&trace);
    let want = read_fixture(&format!("{name}.expected"));
    assert!(first_difference(&want, &got).is_some(), "removing the displacement must change the frozen output");
    let placed =
        |text: &str| text.lines().filter(|l| l.contains(" daw.placed ")).map(|l| l.split_once(' ').unwrap().1.to_string()).collect::<Vec<_>>();
    assert_ne!(placed(&got), placed(&want), "the evidence line moved");
}

/// The comparison itself: a perturbed expectation is reported at its line.
#[test]
fn replay871_control_a_perturbed_expectation_is_reported() {
    let name = "replay871_steady_backend_estimate_output";
    let want = read_fixture(&format!("{name}.expected"));
    let got = replay(&parse(&read_fixture(&format!("{name}.trace"))));
    assert!(first_difference(&want, &got).is_none());
    let line = want.lines().position(|l| l.contains(" map o ")).expect("a map line");
    let mut lines: Vec<String> = want.lines().map(str::to_string).collect();
    lines[line] = lines[line].replacen("rev=", "rev=9", 1);
    let d = first_difference(&(lines.join("\n") + "\n"), &got).expect("the comparison sees the edit");
    assert!(d.starts_with(&format!("line {}:", line + 1)), "{d}");
}

/// Every committed fixture is synthetic and self-contained: the format line first, a synthetic host
/// origin, ASCII only, no local path, and every file belongs to a witness of this module.
#[test]
fn replay871_fixtures_are_synthetic_and_self_contained() {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let path = entry.unwrap().path();
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        if file == "README.md" {
            continue;
        }
        let text = read_fixture(&file);
        assert!(text.starts_with(&format!("format {FORMAT}\n")), "{file}: the format line");
        assert!(text.is_ascii(), "{file}: ASCII only");
        for marker in [":\\", ":/", "/home/", "/Users/", "\\Users\\", "AppData", "@"] {
            assert!(!text.contains(marker), "{file}: holds {marker:?}");
        }
        if let Some(stem) = file.strip_suffix(".trace") {
            assert!(text.contains("\nhost-origin synthetic\n"), "{file}: a synthetic host origin");
            names.push(stem.to_string());
        } else {
            assert!(file.ends_with(".expected"), "{file}: only traces and expectations");
        }
    }
    names.sort();
    let module = [
        include_str!("fit_cases.rs"),
        include_str!("placement_cases.rs"),
        include_str!("duplex_cases.rs"),
        include_str!("midi_cases.rs"),
        include_str!("tie_cases.rs"),
        include_str!("loop_cases.rs"),
        include_str!("restart_cases.rs"),
        include_str!("baseline_cases.rs"),
    ]
    .concat();
    for name in &names {
        assert!(module.contains(&format!("\"{name}\"")), "{name}: a fixture no witness writes");
        assert!(fixtures().join(format!("{name}.expected")).exists(), "{name}: no expectation");
    }
    assert!(names.len() >= 20, "{} traces", names.len());
}

/// The trace header's compatibility profile is the code's: a later change of a constant cannot be
/// re-recorded under a stale header (the header and every fixture change with it).
#[test]
fn replay871_profile_header_matches_the_code() {
    assert_eq!(super::synth::PROFILE, crate::device_clock::service::replay871::profile_from_code());
    for entry in std::fs::read_dir(fixtures()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "trace") {
            let text = read_fixture(path.file_name().unwrap().to_str().unwrap());
            assert!(
                text.contains(&format!(
                    "
profile {}
",
                    super::synth::PROFILE
                )),
                "{}: the profile line",
                path.display()
            );
        }
    }
}
