//! The observed decision on recorded and constructed stamps (build plan commit 9): the Focusrite
//! trace's 982 healthy windows place exactly from eighteen agreeing observations, steadily.
use crate::device_clock::Observation;
use crate::record::start::observed::{Decision, History};

/// The paired capture time of the middle of `o`'s block (the trace's own timing), in ns.
fn middle(o: &Observation) -> u64 {
    let paired = i128::from(o.stamp.host_callback_ns) + i128::from(o.stamp.backend_frame_ns) - i128::from(o.stamp.backend_callback_ns);
    u64::try_from(paired + i128::from(o.frames / 2) * 1_000_000_000 / 48_000).unwrap()
}

/// The capture phase of `o` in ns.
fn phase(o: &Observation) -> f64 {
    let paired = o.stamp.host_callback_ns as f64 + o.stamp.backend_frame_ns as f64 - o.stamp.backend_callback_ns as f64;
    paired - o.first_frame as f64 * 1e9 / 48_000.0
}

/// For every callback `c` in 9..=499 of each open, a start at the middle of `c` by its paired
/// capture time, decided with the history through `c + 12`, is Exact with N = 18, all 18 within
/// the agreement limit and nothing held by trailing consistency: 982 windows. Stability for `c` in
/// 256..=499 against each open's detrended least-squares line of the capture phase: RMS at most
/// 30 µs. `decide` allocates nothing.
#[test]
fn the_focusrite_trace_places_its_982_healthy_windows_exactly() {
    let mut windows = 0;
    for open in 0..2 {
        let observations = super::observed_trace::focusrite(open);
        // The least-squares line of the capture phase over all 512 points.
        let n = observations.len() as f64;
        let xs: Vec<f64> = observations.iter().map(|o| o.first_frame as f64).collect();
        let ys: Vec<f64> = observations.iter().map(phase).collect();
        let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
        let slope = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum::<f64>() / xs.iter().map(|x| (x - mx).powi(2)).sum::<f64>();
        let mut history = History::new(observations[0].key, 48_000);
        let mut fed = 0;
        let (mut squares, mut count, mut worst) = (0.0, 0, 0.0f64);
        for c in 9..=499usize {
            while fed <= c + 12 {
                history.push(observations[fed]);
                fed += 1;
            }
            let t = middle(&observations[c]);
            let now = observations[c + 12].stamp.host_callback_ns;
            let (decision, stats) = transit_rt::testing::measure(|| history.decide(t, Some(now), now + 1_000_000_000));
            assert!(stats.is_zero(), "decide allocated: {stats:?}");
            let Decision::Exact { frame, n, agree, .. } = decision else {
                panic!("open {open}, window {c}: {decision:?}");
            };
            assert_eq!((n, agree), (18, 18), "open {open}, window {c}");
            windows += 1;
            if c >= 256 {
                // The placement's capture level against the detrended line at the placed frame.
                let level = t as f64 - frame as f64 * 1e9 / 48_000.0;
                let line = my + slope * (frame as f64 - mx);
                let error = level - line;
                squares += error * error;
                count += 1;
                worst = worst.max(error.abs());
            }
        }
        let rms = (squares / f64::from(count)).sqrt();
        println!("open {open}: RMS {:.1} µs, maximum {:.1} µs over {count} windows (frame-rounded levels)", rms / 1e3, worst / 1e3);
        assert!(rms <= 30_000.0, "open {open}: RMS {rms} ns");
    }
    assert_eq!(windows, 982);
}
