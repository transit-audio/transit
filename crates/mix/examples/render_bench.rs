//! Offline mix throughput on a synthetic many-track session:
//! `cargo run --release -p transit-mix --example render_bench -- [tracks] [seconds]`
//!
//! The ADR 0058 slice G1 cost benchmark (decision 17, test 12):
//! `cargo run --release -p transit-mix --example render_bench -- gain [tracks] [seconds] [runs]`
//! renders `tracks` (default 100) stereo tracks of constant input with no inserts, every fader on a
//! Volume lane that moves in every block, and the same session with every lane flat, at 48 kHz in
//! 256-sample blocks and at 192 kHz in 1,024-sample blocks, serially, in `runs` interleaved pairs
//! (default 7, the order alternating), and prints the minimum and the median paired difference as a
//! share of one core against G1's budget (2 % / 8 %).

use std::sync::Arc;
use std::time::Instant;
use transit_audio_io::AudioBuffer;
use transit_model::{AutoParam, AutomationLane, AutomationMode, ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use transit_time::{Range, SampleRate};

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().map(String::as_str) == Some("gain") {
        let args: Vec<usize> = raw.iter().skip(1).filter_map(|a| a.parse().ok()).collect();
        return gain_bench(args.first().copied().unwrap_or(100), args.get(1).copied().unwrap_or(30), args.get(2).copied().unwrap_or(7));
    }
    let args: Vec<usize> = raw.iter().filter_map(|a| a.parse().ok()).collect();
    let tracks = args.first().copied().unwrap_or(64);
    let secs = args.get(1).copied().unwrap_or(30);
    let mut s = Session::default();
    let frames = 48_000 * secs;
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![(0..frames).map(|i| ((i as f32) * 0.01).sin() * 0.1).collect()] };
    s.pool.insert(SourceId(1_000_000), Arc::new(SourceAudio::new(buf)));
    for i in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let tr = s.track_mut(t).expect("track");
        if let Some(p) = tr.playlist_mut() {
            p.clips.push(Clip::audio(id, "c", SourceId(1_000_000), 0, 0, frames as i64));
        }
        // Every track gets an EQ and a compressor, every 4th a reverb.
        if std::env::var_os("NO_FX").is_none() {
            tr.mixer.inserts[0] = Some(Insert::new("eq_7band"));
        }
        if std::env::var_os("NO_FX").is_none() {
            tr.mixer.inserts[1] = Some(Insert::new("compressor"));
        }
        if i % 4 == 0 && std::env::var_os("NO_FX").is_none() {
            tr.mixer.inserts[2] = Some(Insert::new("plate_reverb"));
        }
    }
    let t0 = Instant::now();
    let out = transit_mix::render_range(&s, Range::new(0, frames as i64), 512);
    let el = t0.elapsed().as_secs_f64();
    let peak = out.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, v| m.max(v.abs()));
    println!("{tracks} tracks × {secs} s with EQ+comp (+reverb on 1/4): rendered in {el:.2} s → {:.1}× realtime (peak {peak:.2})", secs as f64 / el);
}

/// G1's workload at `rate` Hz: `tracks` stereo tracks of constant input, no inserts, each fader on a
/// Volume lane with a breakpoint in every block (offset per track); `moving` alternates the points
/// between -6 and -18 dB (every block moves), else every point is -6 dB (the same lane, static: every
/// block takes the constant path).
fn gain_session(tracks: usize, secs: usize, rate: u32, block: usize, moving: bool) -> Session {
    let mut s = Session { sample_rate: SampleRate::new(rate).expect("rate"), ..Session::default() };
    let frames = rate as usize * secs;
    let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![0.25; frames]; 2] };
    s.pool.insert(SourceId(1_000_001), Arc::new(SourceAudio::new(buf)));
    for k in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let id = s.new_clip_id();
        let tr = s.track_mut(t).expect("track");
        if let Some(p) = tr.playlist_mut() {
            p.clips.push(Clip::audio(id, "c", SourceId(1_000_001), 0, 0, frames as i64));
        }
        tr.mixer.automation_mode = AutomationMode::Read;
        let mut lane = AutomationLane::new(AutoParam::Volume);
        let shift = (k * 7 % block) as i64;
        for j in 0..=frames / block {
            let at = (j * block) as i64 + shift;
            if at < frames as i64 {
                lane.set_point(at, if moving && j % 2 == 1 { -18.0 } else { -6.0 });
            }
        }
        tr.automation.push(lane);
    }
    s
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

fn gain_bench(tracks: usize, secs: usize, runs: usize) {
    // One core: the strips render serially (the offline render otherwise spreads strips over rayon's
    // threads, which `force_serial` does not stop).
    transit_mix::MixEngine::force_serial(true);
    if let Err(e) = rayon::ThreadPoolBuilder::new().num_threads(1).build_global() {
        eprintln!("render_bench: could not limit rayon to one thread: {e}");
    }
    for (rate, block, budget) in [(48_000u32, 256usize, 2.0f64), (192_000, 1024, 8.0)] {
        let range = Range::new(0, (rate as usize * secs) as i64);
        let sessions = [gain_session(tracks, secs, rate, block, false), gain_session(tracks, secs, rate, block, true)];
        let (mut flat, mut moving) = (Vec::new(), Vec::new());
        // Paired and interleaved, the order alternating from pair to pair, so a slow moment of a
        // shared machine lands in both halves of one pair and neither half always runs first.
        for run in 0..runs {
            let time = |moving_session: bool| {
                let t0 = Instant::now();
                let out = transit_mix::render_range(&sessions[usize::from(moving_session)], range, block);
                let el = t0.elapsed().as_secs_f64();
                assert!(out.iter().flatten().any(|x| *x != 0.0), "the session sounds");
                el
            };
            let (f, m) = if run % 2 == 0 {
                let f = time(false);
                (f, time(true))
            } else {
                let m = time(true);
                (time(false), m)
            };
            flat.push(f);
            moving.push(m);
        }
        let diffs: Vec<f64> = moving.iter().zip(&flat).map(|(m, f)| m - f).collect();
        let share = |d: f64| d / secs as f64 * 100.0;
        let (low, mid) = (share(diffs.iter().copied().fold(f64::INFINITY, f64::min)), share(median(diffs.clone())));
        println!(
            "G1 gain path: {tracks} stereo tracks, {} kHz, {block}-sample blocks, {secs} s, {runs} pairs: flat median {:.3} s, moving median {:.3} s, paired differences {:?} s; minimum {low:.3} %, median {mid:.3} % of one core (budget {budget} %): {}",
            rate / 1000,
            median(flat.clone()),
            median(moving.clone()),
            diffs.iter().map(|d| (d * 1000.0).round() / 1000.0).collect::<Vec<_>>(),
            if mid <= budget { "within" } else { "OVER" }
        );
    }
}
