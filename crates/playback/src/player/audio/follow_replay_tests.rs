//! Replays a master's Clocks and transport, by arrival time, through today's follower and the
//! callback's follow state, and measures what a gap in the Clocks does to the tempo and to the
//! rendered position.
//!
//! The input is a recorded clock trace named by `TRANSIT_CLOCK_TRACES` (one file, or a folder of
//! `.txt` files), read from where it is; without the variable that test says so and returns. The
//! figures are printed and nothing about them is asserted. The runner itself is checked on a
//! synthetic stream.
//!
//! One trace line per driver callback: `callback trace: ... arrival_ns <ns> bytes <hex> ...`; every
//! other line is ignored.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{Arrangement, Step};
use super::follow_blocks::{Blocks, Worker, block_ns, followed};
use crate::player::follow::received::{EXPIRY_TICKS, Input, Received, bpm_of_period};

/// A callback runs this long before its first frame is presented.
const LATENCY: u64 = 5_000_000;
/// Clocks the figures after a gap cover: from the returning Clock to the 24th after it.
const AFTER: usize = 24;
/// An interval this many periods long is a gap.
const GAP_PERIODS: f64 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    Clock,
    Start,
    Stop,
    Continue,
}

/// The Clocks and transport messages of a trace, by arrival. Real-time bytes stand alone in a
/// callback or inside another message; either way each is one message.
fn parse(text: &str) -> Vec<(u64, Ev)> {
    let mut out = Vec::new();
    for line in text.lines().filter(|l| l.starts_with("callback trace:")) {
        let mut words = line.split_whitespace();
        let Some(at) = words.by_ref().skip_while(|w| *w != "arrival_ns").nth(1).and_then(|w| w.parse().ok()) else { continue };
        for byte in words.skip_while(|w| *w != "bytes").skip(1) {
            out.push((
                at,
                match byte {
                    "f8" => Ev::Clock,
                    "fa" => Ev::Start,
                    "fb" => Ev::Continue,
                    "fc" => Ev::Stop,
                    _ => continue,
                },
            ));
        }
    }
    out
}

/// A Clock as the unit left it: its arrival, the measured period and the period in use.
#[derive(Clone, Copy, Debug)]
struct Tick {
    at: u64,
    measured: Option<f64>,
    used: Option<f64>,
    /// Its silence was past the limit: the count before it is lost.
    expired: bool,
}

/// What one gap did, from the returning Clock to the [`AFTER`]th Clock after it.
#[derive(Clone, Copy, Debug)]
struct Gap {
    /// The returning Clock's index.
    clock: usize,
    long_ns: u64,
    expired: bool,
    /// The period in use before it.
    before: f64,
    /// Clocks of the [`AFTER`] with a current measurement.
    current: usize,
    /// The longest measured period in the window (the lowest tempo).
    slowest: Option<f64>,
    /// Clocks counted by integrating the period in use over the measured intervals, less the Clocks
    /// that came (the long interval itself is left out).
    drift: f64,
    /// Ticks the callback rendered over the same time, less the Clocks that came; none when playback
    /// was not running throughout.
    rendered: Option<f64>,
    /// The lowest rate rendered in the window, as a period.
    slowest_rendered: Option<f64>,
}

struct Replay {
    ticks: Vec<Tick>,
    steps: u64,
    gaps: Vec<Gap>,
    /// Each start and stop of followed playback: the presentation time of its block.
    playback: Vec<(u64, &'static str)>,
    /// Each instruction: its arrival, the instruction, the tick its count resumed at (a Start's or a
    /// Continue's first Clock), and the periods in use at the first four Clocks after it.
    instructions: Vec<(u64, Ev, Option<u64>, Vec<Option<f64>>)>,
}

/// A master that never says Start is given one before its first Clock: a stopped source has no
/// position, and its silence is never judged.
fn replay(events: &[(u64, Ev)]) -> Replay {
    let mut events = events.to_vec();
    if let Some(&(first, _)) = events.first()
        && !events.iter().any(|(_, e)| *e == Ev::Start)
    {
        events.insert(0, (first, Ev::Start));
    }
    let (ticks, steps, instructions) = unit(&events);
    let (path, playback) = callback(&events);
    let gaps = ticks
        .windows(2)
        .enumerate()
        .filter_map(|(i, w)| {
            let (before, long_ns) = (w[0].used?, w[1].at - w[0].at);
            let window = ticks.get(i + 1..=i + 1 + AFTER)?;
            (long_ns as f64 > GAP_PERIODS * before).then(|| gap(i + 1, before, long_ns, window, &path))
        })
        .collect();
    Replay { ticks, steps, gaps, playback, instructions }
}

type Instructions = Vec<(u64, Ev, Option<u64>, Vec<Option<f64>>)>;

/// The unit alone, Clock by Clock.
fn unit(events: &[(u64, Ev)]) -> (Vec<Tick>, u64, Instructions) {
    let mut unit = Received::open(None);
    let (mut ticks, mut instructions) = (Vec::new(), Instructions::new());
    for &(at, ev) in events {
        match ev {
            Ev::Clock => {
                let outcome = unit.apply(Input::Clock { stamp_ns: at, receipt_ns: at });
                ticks.push(Tick { at, measured: unit.estimate(), used: unit.period(), expired: outcome.expired });
                if let Some((_, _, tick, periods)) = instructions.last_mut()
                    && periods.len() < 4
                {
                    if periods.is_empty() {
                        *tick = unit.reference().map(|r| r.newest());
                    }
                    periods.push(unit.period());
                }
            }
            Ev::Start | Ev::Stop | Ev::Continue => {
                unit.apply(match ev {
                    Ev::Start => Input::Start,
                    Ev::Stop => Input::Stop,
                    _ => Input::Continue,
                });
                instructions.push((at, ev, None, Vec::new()));
            }
        }
    }
    (ticks, unit.steps(), instructions)
}

/// The follower and the callback, block by block: the position at each block's end while playing,
/// and the starts and stops.
fn callback(events: &[(u64, Ev)]) -> (Vec<(u64, f64)>, Vec<(u64, &'static str)>) {
    let (Some(first), Some(last)) = (events.first(), events.last()) else { return Default::default() };
    let (_slot, mut worker, mut blocks): (_, Worker, Blocks) = followed();
    worker.pass();
    let mut t = first.0;
    blocks.block(t);
    let (mut path, mut playback) = (Vec::new(), Vec::new());
    let mut next = events.iter().peekable();
    while t < last.0 + LATENCY + block_ns() {
        while let Some((at, ev)) = next.next_if(|(at, _)| *at + LATENCY <= t) {
            match ev {
                Ev::Clock => worker.clock(*at),
                Ev::Start => worker.start(),
                Ev::Stop => worker.stop(),
                Ev::Continue => worker.resume(),
            };
        }
        worker.pass();
        match blocks.block(t) {
            Step::Start(_) => playback.push((t, "start")),
            Step::Stop => playback.push((t, if blocks.follow.lost.is_some() { "clock lost" } else { "stop" })),
            _ => {}
        }
        if let Arrangement::Playing { q, .. } = blocks.follow.arrangement {
            // Clock ticks from the top of the arrangement.
            let q = q - blocks.follow.shift;
            path.push((t + block_ns(), q));
        }
        t += block_ns();
    }
    (path, playback)
}

fn gap(clock: usize, before: f64, long_ns: u64, window: &[Tick], path: &[(u64, f64)]) -> Gap {
    let after = &window[..AFTER];
    let counted: f64 = window.windows(2).map(|w| (w[1].at - w[0].at) as f64 / w[0].used.unwrap_or(before)).sum();
    let (from, to) = (window[0].at, window[AFTER].at);
    // The rendered position at a time inside the path: between two consecutive blocks' ends.
    let at = |t: u64| {
        path.windows(2)
            .find(|w| (w[0].0..=w[1].0).contains(&t) && w[1].0 - w[0].0 == block_ns())
            .map(|w| w[0].1 + (w[1].1 - w[0].1) * (t - w[0].0) as f64 / block_ns() as f64)
    };
    let inside: Vec<_> = path.iter().filter(|(t, _)| (from..=to).contains(t)).copied().collect();
    let unbroken = inside.windows(2).all(|w| w[1].0 - w[0].0 == block_ns());
    let rates = inside.windows(2).map(|w| block_ns() as f64 / (w[1].1 - w[0].1));
    Gap {
        clock,
        long_ns,
        expired: window[0].expired,
        before,
        current: after.iter().filter(|t| t.measured.is_some()).count(),
        slowest: after.iter().filter_map(|t| t.measured).max_by(f64::total_cmp),
        drift: counted - AFTER as f64,
        rendered: at(from).zip(at(to)).filter(|_| unbroken).map(|(a, b)| b - a - AFTER as f64),
        slowest_rendered: rates.max_by(f64::total_cmp).filter(|_| unbroken),
    }
}

fn print(name: &str, r: &Replay) {
    let origin = r.ticks.first().map_or(0, |t| t.at);
    let s = |at: u64| (at as f64 - origin as f64) / 1e9;
    let bpm = |p: Option<f64>| p.map_or("none".to_string(), |p| format!("{:.1}", bpm_of_period(p)));
    let current = r.ticks.iter().filter(|t| t.measured.is_some()).count();
    println!("== {name}: {} Clocks, {current} with a current tempo, {} steps adopted", r.ticks.len(), r.steps);
    for g in &r.gaps {
        println!(
            "  gap {:.1} ms at {:.3} s{} ({} BPM before): current {} of {AFTER}, lowest {} BPM, drift {:+.2} Clocks; rendered: lowest {} BPM, drift {}",
            g.long_ns as f64 / 1e6,
            s(r.ticks[g.clock].at),
            if g.expired { ", count lost" } else { "" },
            bpm(Some(g.before)),
            g.current,
            bpm(g.slowest),
            g.drift,
            bpm(g.slowest_rendered),
            g.rendered.map_or("not playing throughout".to_string(), |d| format!("{d:+.2} Clocks")),
        );
    }
    for (at, ev, tick, periods) in &r.instructions {
        let tempos: Vec<String> = periods.iter().map(|p| bpm(*p)).collect();
        let next = r.ticks.iter().find(|t| t.at >= *at).map(|t| (t.at - at) as f64 / 1e6);
        let last = r.ticks.iter().rfind(|t| t.at < *at).map(|t| (at - t.at) as f64 / 1e6);
        println!("  {ev:?} at {:.3} s: last Clock {last:?} ms before, next {next:?} ms after at tick {tick:?}, BPM then {tempos:?}", s(*at));
    }
    println!("  playback: {:?}", r.playback.iter().map(|(at, what)| format!("{what} {:.3}", s(*at))).collect::<Vec<_>>());
}

#[test]
fn recorded_clock_traces_replay_through_the_follower() {
    let Some(path) = std::env::var_os("TRANSIT_CLOCK_TRACES").map(std::path::PathBuf::from) else {
        println!("TRANSIT_CLOCK_TRACES is not set: no recorded trace to replay");
        return;
    };
    let mut files: Vec<std::path::PathBuf> =
        if path.is_dir() { std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()).collect() } else { vec![path.clone()] };
    files.retain(|p| p.extension().is_some_and(|e| e == "txt"));
    files.sort();
    let named = files.iter().map(|p| (p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), std::fs::read_to_string(p).unwrap()));
    for (name, events) in traces(named).unwrap_or_else(|why| panic!("{}: {why}", path.display())) {
        print(&name, &replay(&events));
    }
}

/// The events of each named trace; an error when there is nothing to replay in any of them.
fn traces(files: impl Iterator<Item = (String, String)>) -> Result<Vec<(String, Vec<(u64, Ev)>)>, &'static str> {
    let traces: Vec<_> = files.map(|(name, text)| (name, parse(&text))).collect();
    if traces.is_empty() {
        return Err("no .txt file");
    }
    if traces.iter().all(|(_, events)| events.is_empty()) {
        return Err("no trace line with a Clock or a transport message");
    }
    Ok(traces)
}

/// A wrong folder or file is not a clean run. One trace with nothing in it, among others, is.
#[test]
fn nothing_to_replay_is_an_error() {
    let file = |text: &str| ("trace".to_string(), text.to_string());
    let clock = "callback trace: arrival_ns 80 bytes f8\n";
    assert_eq!(traces([].into_iter()).unwrap_err(), "no .txt file");
    assert_eq!(traces([file(""), file("# notes\n")].into_iter()).unwrap_err(), "no trace line with a Clock or a transport message");
    assert_eq!(traces([file(""), file(clock)].into_iter()).unwrap()[1].1, [(80, Ev::Clock)]);
}

#[test]
fn a_trace_line_gives_its_real_time_bytes_and_every_other_line_gives_nothing() {
    let text = "# header arrival_ns 5 bytes f8\n\
                callback trace: opening 1 callback 1 backend_us 1000 arrival_ns 70 bytes fa\n\
                callback trace: opening 1 callback 2 backend_us 1000 arrival_ns 80 bytes f8\n\
                callback trace: opening 1 callback 3 backend_us 2000 arrival_ns 90 bytes 90 40 40\n\
                callback trace: opening 1 callback 4 backend_us 3000 arrival_ns 95 bytes f0 40 f8 40 f7\n\
                callback trace: opening 1 callback 5 backend_us 4000 arrival_ns 99 bytes fc\n\
                clock trace: end opening 1 callbacks 5 records 5 lost 0\n";
    assert_eq!(parse(text), [(70, Ev::Start), (80, Ev::Clock), (95, Ev::Clock), (99, Ev::Stop)]);
}

/// The runner on a stream whose truth is known: 20 ms per Clock with one interval of 100 ms (four
/// Clocks lost before they reached transit), and one of 700 ms, past the silence limit.
#[test]
fn a_replay_finds_each_gap_and_measures_the_clocks_after_it() {
    let (mut at, mut events) = (1_000_000_000_u64, Vec::new());
    for n in 0..400 {
        events.push((at, Ev::Clock));
        at += match n {
            149 => 100_000_000,
            299 => 700_000_000,
            _ => 20_000_000,
        };
    }
    let r = replay(&events);
    print("synthetic", &r);
    let facts: Vec<_> = r.gaps.iter().map(|g| (g.clock, g.long_ns / 1_000_000, g.expired, g.current)).collect();
    assert_eq!(facts, [(150, 100, false, 24), (300, 700, true, 23)]);
    assert!(700_000_000.0 > EXPIRY_TICKS as f64 * r.gaps[1].before, "the second gap is past the limit");
    // Playback runs through the first gap and ends as Clock Lost in the second.
    assert_eq!(r.playback.iter().map(|(_, what)| *what).collect::<Vec<_>>(), ["start", "clock lost"]);
    assert_eq!((r.gaps[0].rendered.is_some(), r.gaps[1].rendered), (true, None));
}

/// The figures of a gap on a short trace whose truth follows from the step rules: 20 ms per Clock with
/// one interval of 100 ms. The tempo in use after the gap is 20 (the late Clock is held out), then
/// 60, 44 and 20 again, so the 24 intervals count as 1 + 20/60 + 20/44 + 21 Clocks. The rendered
/// drift has no such sum (the callback holds and then corrects by at most a hundredth): its value is
/// the present one, and `the_figures_of_a_hand_made_path` checks how it is taken.
#[test]
fn a_replayed_gap_has_the_drift_and_the_lowest_tempo_the_step_rules_give() {
    let ms = [
        0, 20, 40, 60, 80, 100, 120, 140, 160, 180, 200, 300, 320, 340, 360, 380, 400, 420, 440, 460, 480, 500, 520, 540, 560, 580, 600, 620, 640,
        660, 680, 700, 720, 740, 760, 780, 800,
    ];
    let mut text = "callback trace: arrival_ns 1000000000 bytes fa\n".to_string();
    for at in ms {
        text += &format!("callback trace: arrival_ns {} bytes f8\n", 1_000_000_000_u64 + at * 1_000_000);
    }
    let r = replay(&parse(&text));
    print("typed", &r);
    let [g] = r.gaps[..] else { panic!("one gap: {:?}", r.gaps) };
    let rounded = |x: f64| (x * 1e6).round() / 1e6;
    assert_eq!((g.clock, g.long_ns, g.expired, g.current), (11, 100_000_000, false, AFTER));
    assert_eq!((g.before, g.slowest.map(rounded)), (20e6, Some(60e6)));
    assert_eq!(rounded(g.drift), rounded(20.0 / 60.0 + 20.0 / 44.0 - 2.0));
    assert_eq!(g.rendered.map(rounded), Some(-1.569_998));
    assert_eq!(g.slowest_rendered, Some(f64::INFINITY), "it holds");
}

/// The figures alone, on Clocks and a rendered path made by hand: the tempo in use is 25 ms for one
/// interval of 20 and right for the rest (a fifth of a Clock short), and the path runs at three
/// quarters of the master's rate, so it is six Clocks short of 24. A path with a hole has no
/// rendered figures.
#[test]
fn the_figures_of_a_hand_made_path() {
    let tick = |n: u64, used: f64| Tick { at: 1_000_000_000 + n * 20_000_000, measured: Some(used), used: Some(used), expired: false };
    let window: Vec<Tick> = (0..=AFTER as u64).map(|n| tick(n, if n == 3 { 25e6 } else { 20e6 })).collect();
    let mut path: Vec<(u64, f64)> = (0..120).map(|n| (990_000_000 + n * block_ns(), 7.0 + n as f64 * block_ns() as f64 * 0.75 / 20e6)).collect();
    let rounded = |x: f64| (x * 1e6).round() / 1e6;
    let figures = |g: Gap| (g.current, g.slowest, rounded(g.drift), g.rendered.map(rounded), g.slowest_rendered.map(|p| (p / 1e3).round()));
    assert_eq!(figures(gap(1, 20e6, 100_000_000, &window, &path)), (AFTER, Some(25e6), -0.2, Some(-6.0), Some(26_667.0)));
    path.remove(60);
    assert_eq!(figures(gap(1, 20e6, 100_000_000, &window, &path)), (AFTER, Some(25e6), -0.2, None, None));
}
