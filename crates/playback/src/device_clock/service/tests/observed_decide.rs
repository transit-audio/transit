//! The observed decision on recorded and constructed stamps (build plan commit 9): the Focusrite
//! trace's 982 healthy windows place exactly from eighteen agreeing observations, steadily.
use crate::device_clock::Observation;
use crate::record::start::observed::{Decision, History, THREE_OUTCOMES, Verdict};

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
/// capture time, decided with the history through `c + 12`, is placed on the capture level:
/// Estimated (its capture phases span more than 2 ms): 982 windows. Stability for `c` in
/// 256..=499 against each open's detrended least-squares line of the capture phase: RMS at most
/// 30 µs. `decide` allocates nothing.
#[test]
fn the_focusrite_trace_places_its_982_healthy_windows_on_their_level() {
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
            // The three outcomes: this interface's capture phases sawtooth over 2.7 to 2.8 ms, so
            // every window is ESTIMATED on its level (the 2 ms Exact range is not met); before
            // the ruling, every one was Exact from 18 agreeing observations.
            let frame = match decision.verdict() {
                (Verdict::Estimated, Some(frame)) if THREE_OUTCOMES => frame,
                (Verdict::Exact, Some(frame)) if !THREE_OUTCOMES => frame,
                _ => panic!("open {open}, window {c}: {decision:?}"),
            };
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

/// Line 6 viii (b076c interpretation 6, corrected): three observations followed by a cut can have
/// no evaluable split, so agreement cannot stand in for an established level. At 4096 frames and
/// 48 kHz, capture stamps +10, 0 and +10 ms on blocks 0 to 2, block 3 Invalid, T = 127 ms: two of
/// the three agree although neither adjacent pair establishes. Unstable, never Exact.
#[test]
fn three_observations_before_a_cut_without_an_established_group_are_unstable() {
    use super::displaced::{Case, Kind, MS};
    use crate::record::start::observed::Refusal;
    let mut case = Case::new(4_096, 48_000, super::contract::ms(127), &[]);
    case.patterns = vec![(Kind::Capture, |k| if k == 0 || k == 2 { 10 * MS } else { 0 })];
    case.invalid = Some(|k| k == 3);
    let run = super::displaced_stream::record(&case);
    assert_eq!(run.truth, Some(6_096));
    let decided = run.stream.shadow.decided.map(|(decision, _)| decision);
    assert!(matches!(decided, Some(Decision::Refused(Refusal::Unstable(_)))), "{decided:?}");
}

/// Settlement counts back from the PROVISIONAL estimate `F̂` (design line 8; b076c interpretation
/// 10 corrected): at 1024 frames and 48 kHz a 20 ms dropout before block 10 leaves an interval;
/// later, every capture stamp sits 1 ms early except the eight provisional observations around
/// the start (four before its anchor, four from it), so the used set's median (ten of eighteen
/// early) puts `F` 48 frames after `F̂`. With the interval's final end 24 frames after `F̂ - R`,
/// the settling second before `F̂` is short (Changed) while the one before `F` would be met.
#[test]
fn a_start_settles_from_the_provisional_estimate_not_the_final_one() {
    use super::displaced::{Case, Kind, Shift};
    use super::observed_feed::{KEY, fed, feed};
    use crate::record::start::observed::Refusal;
    use crate::record::start::observed::{W_NS, WAIT_NS};
    const R: u64 = 48_000;
    /// The start's block (asserted below).
    const C: u64 = 70;
    let clean = Case::new(1_024, 48_000, 0, &[Shift::gap(20_000_000, 10)]);
    let since = |h: &History| h.store().records().iter().map(|r| r.end_frame).max().expect("the dropout leaves an interval");
    let end = since(&fed(&clean, 40));
    // F̂ = end + R - 24: the second before F̂ begins 24 frames before the interval's end.
    let f_hat = end + R - 24;
    let c = f_hat / 1_024;
    assert!(f_hat % 1_024 + 48 < 1_024, "F̂ and F lie in one block ({f_hat})");
    assert_eq!(C, c, "the near blocks are the start's");
    let mut case = clean.clone();
    case.patterns = vec![(Kind::Capture, |k| if (C - 4..C + 4).contains(&k) { 0 } else { -1_000_000 })];
    case.latch = case.true_ns(f_hat) - case.opened;
    // The pending start pins what it may reference (as the pump does before each drain).
    let mut history = History::new(KEY, 48_000);
    history.pin(case.at().saturating_sub(WAIT_NS + 2 * W_NS));
    feed(&mut history, &case, 0..c + 30);
    assert_eq!(since(&history), end, "the offsets add no interval");
    let now = case.stamp(c + 29).0;
    let decision = history.decide(case.at(), Some(now), now + 1_000_000_000);
    assert_eq!(decision, Decision::Refused(Refusal::Changed), "end {end}, F̂ {f_hat}");
}
