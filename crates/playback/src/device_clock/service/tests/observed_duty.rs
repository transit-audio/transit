//! The refusal duty cycle of a recorded stamp trace (design section j; build plan commit 10).
use crate::device_clock::{ClockKey, Direction, Observation, Quality, Stamp};
use crate::record::start::observed::replay::{Report, duty_cycle};

fn summary(name: &str, open: u64, report: &Report) {
    let delays = report.delays_ns();
    let at = |q: f64| delays.get(((delays.len().max(1) - 1) as f64 * q) as usize).copied().unwrap_or(0) as f64 / 1e6;
    println!(
        "{name} open {open}: {} counted presses ({} cut by the end), {} Exact, refusals {:?}, duty cycle {:.4}, first second {:.4}, longest refused run {:.1} ms, delay median {:.2} / p99 {:.2} / max {:.2} ms, {} detections, intervals {:?}",
        report.counted_presses(),
        report.cut_presses(),
        report.exact(),
        report.refusals(),
        report.duty_cycle(),
        report.first_second_duty_cycle(),
        report.longest_refused_run_ns() as f64 / 1e6,
        at(0.5),
        at(0.99),
        at(1.0),
        report.detections,
        report.intervals
    );
}

/// The saved Focusrite trace: zero intervals and zero refusals for every block 9..=499 of each
/// open (the 982 windows); everything else logged.
#[test]
fn recording_start_refusal_duty_cycle() {
    for open in 0..2 {
        let report = duty_cycle(&super::observed_trace::focusrite(open));
        summary("focusrite_asio_trace.csv", open, &report);
        assert_eq!(report.detections, 0, "open {open}: zero intervals");
        for press in report.presses.iter().filter(|p| (9..=499).contains(&p.block)) {
            assert!(
                matches!(press.decided, Some((crate::record::start::observed::Decision::Exact { .. }, _))),
                "open {open}, block {}: {:?}",
                press.block,
                press.decided
            );
        }
    }
}

/// One trace file's input rows per open: the trace tool's 11 or 12 columns (`open, direction,
/// frames, backend callback, backend frame, host, callback_index, first_frame, nominal_rate,
/// quality, offset_uncertainty_ns[, discontinuity]`) or the saved six-column form (first frames
/// accumulated, quality estimated). Frameless rows are skipped; an index gap is a hole through
/// the next row's first frame.
fn parse(text: &str) -> Vec<(u64, Vec<Observation>)> {
    let mut opens: Vec<(u64, Vec<Observation>)> = Vec::new();
    let mut origins: Vec<(u64, i64, u64)> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let (Ok(open), Some(&"input")) = (f[0].parse::<u64>(), f.get(1)) else { continue };
        let frames: u32 = f[2].parse().unwrap_or(0);
        let (callback, frame, host): (i64, i64, u64) = (f[3].parse().unwrap(), f[4].parse().unwrap(), f[5].parse().unwrap());
        let at = origins.iter().position(|o| o.0 == open).unwrap_or_else(|| {
            origins.push((open, callback, 0));
            origins.len() - 1
        });
        let first_frame = f.get(7).and_then(|v| v.parse().ok()).unwrap_or(origins[at].2);
        origins[at].2 = first_frame + u64::from(frames);
        if frames == 0 {
            continue;
        }
        let rate = f.get(8).and_then(|v| v.parse().ok()).unwrap_or(48_000);
        let quality = match f.get(9).map(|q| q.to_ascii_lowercase().replace('_', "")) {
            Some(q) if q == "invalid" => Quality::Invalid,
            Some(q) if q == "arrival" => Quality::Arrival,
            Some(q) if q == "measured" => Quality::Measured,
            _ => Quality::BackendEstimate,
        };
        let discontinuity = f.get(11).is_some_and(|d| *d == "1");
        let origin = origins[at].1;
        let stamp = Stamp {
            host_callback_ns: host,
            backend_callback_ns: callback - origin,
            backend_frame_ns: frame - origin,
            quality: if discontinuity { Quality::Invalid } else { quality },
            offset_uncertainty_ns: f.get(10).and_then(|v| v.parse().ok()),
            discontinuity,
        };
        let key = ClockKey { generation: 9_000 + open, domain: 1, direction: Direction::Input };
        let observation = Observation { key, first_frame, frames, nominal_rate: rate, stamp };
        match opens.iter_mut().find(|(o, _)| *o == open) {
            Some((_, list)) => list.push(observation),
            None => opens.push((open, vec![observation])),
        }
    }
    opens
}

/// The directory mode for recorded Linux traces: `TRANSIT_STAMP_TRACES=<directory>` names the
/// files; each file and open is reported. Run by the coordinator only (`--ignored`).
#[test]
#[ignore = "replays recorded traces from TRANSIT_STAMP_TRACES"]
fn recording_start_refusal_duty_cycle_of_recorded_traces() {
    let Ok(directory) = std::env::var("TRANSIT_STAMP_TRACES") else {
        panic!("set TRANSIT_STAMP_TRACES to a directory of stamp traces");
    };
    let mut files: Vec<_> = std::fs::read_dir(directory).unwrap().filter_map(Result::ok).map(|e| e.path()).collect();
    files.sort();
    for path in files.iter().filter(|p| p.extension().is_some_and(|e| e == "csv")) {
        let text = std::fs::read_to_string(path).unwrap();
        for (open, observations) in parse(&text) {
            summary(&path.display().to_string(), open, &duty_cycle(&observations));
        }
    }
}

/// The parser reads the saved six-column trace exactly as the committed Focusrite reader does.
#[test]
fn the_trace_parser_reads_the_saved_six_column_form() {
    let parsed = parse(super::observed_trace::TRACE);
    for (open, observations) in parsed {
        let reference = super::observed_trace::focusrite(open);
        assert_eq!(observations.len(), reference.len());
        assert!(observations.iter().zip(&reference).all(|(a, b)| a.stamp == b.stamp && a.first_frame == b.first_frame && a.frames == b.frames));
    }
}
