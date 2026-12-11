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
//!
//! The ADR 0058 slice G2 cost benchmarks (decision 17 and its amendment, test 12), the same way:
//! `... -- pans [tracks] [seconds] [runs]`: `tracks` mono tracks into the stereo main mix, each with a
//! pan lane holding a breakpoint every 20 ms (moving: alternating -0.8 and +0.6, so it moves in every
//! block; flat: every point at +0.2), budget 1.5 % / 6 %.
//! `... -- sends [tracks] [seconds] [runs]`: `tracks` stereo tracks, two post-fader sends each to two
//! stereo busses (each read by a stereo aux into the main mix), every send level on a lane with a
//! breakpoint in every block (moving: alternating -6 and -18 dB; flat: -6 dB), and every track's Mute
//! lane toggling every 50 ms (flat: never muted), budget 3 % / 12 %. Default 31 pairs for both.
//!
//! The ADR 0058 slice G3 cost benchmark (decision 13's clip cost, decision 17, test 12), the same way,
//! once per fade shape: `... -- clips [tracks] [seconds] [runs]`: `tracks` (default 100) stereo tracks,
//! each holding one stereo clip of constant input over the whole range with both fades of that shape
//! curved (+0.5 in, -0.5 out) and overlapping across the whole clip and a gain envelope with a
//! breakpoint every 20 ms (alternating -6 and -18 dB), against the same clips with no fade and no
//! envelope; there is no fade cache, so the path is uncached. The figure is per clip (the paired
//! difference divided by `tracks`), budget 0.5 % / 2 % of one core (104.17 ns a sample). Default 31
//! pairs. `... -- clips-flat [tracks] [seconds] [runs]` times the clips with no fade and no envelope
//! alone (the median of `runs`), for the comparison with the base build (no slower beyond 5 %).

use std::sync::Arc;
use std::time::Instant;
use transit_audio_io::AudioBuffer;
use transit_model::{
    AutoParam, AutomationLane, AutomationMode, ChannelFormat, Clip, Fade, FadeShape, Insert, Session, SourceAudio, SourceId, TrackKind,
};
use transit_time::{Range, SampleRate};

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mode = raw.first().map(String::as_str);
    if mode == Some("law") {
        // Diagnostics: the cost of the pan law `build_matrix` calls (ADR 0058's G2 briefing item).
        let n = 10_000_000u32;
        let t0 = Instant::now();
        let mut acc = 0.0f32;
        for k in 0..n {
            let (l, r) = transit_dsp::pan::gains(std::hint::black_box((k % 2001) as f32 / 1000.0 - 1.0), transit_dsp::pan::PanLaw::Minus3);
            acc += l + r;
        }
        println!("pan law (-3 dB): {:.2} ns a call ({acc})", t0.elapsed().as_secs_f64() * 1e9 / f64::from(n));
        return;
    }
    if let Some(m @ ("gain" | "pans" | "sends" | "clips" | "clips-flat")) = mode {
        let args: Vec<usize> = raw.iter().skip(1).filter_map(|a| a.parse().ok()).collect();
        let (tracks, secs) = (args.first().copied().unwrap_or(100), args.get(1).copied().unwrap_or(30));
        let runs = args.get(2).copied();
        return match m {
            "gain" => paired_bench("G1 gain path", [2.0, 8.0], tracks, secs, runs.unwrap_or(7), 1, &gain_session),
            "pans" => paired_bench("G2 pans", [1.5, 6.0], tracks, secs, runs.unwrap_or(31), 1, &pan_session),
            "sends" => paired_bench("G2 sends and gates", [3.0, 12.0], tracks, secs, runs.unwrap_or(31), 1, &send_session),
            "clips" => {
                for shape in FadeShape::ALL {
                    let name = format!("G3 clip, {} fades", shape.label());
                    paired_bench(&name, [0.5, 2.0], tracks, secs, runs.unwrap_or(31), tracks, &|n, secs, rate, _, moving| {
                        clip_session(n, secs, rate, moving.then_some(shape))
                    });
                }
            }
            _ => flat_clips(tracks, secs, runs.unwrap_or(31)),
        };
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

/// G2's pan workload at `rate` Hz (see the module docs); `block` is unused (the lane's breakpoints are
/// every 20 ms, which moves the lane in every block).
fn pan_session(tracks: usize, secs: usize, rate: u32, _block: usize, moving: bool) -> Session {
    let mut s = Session { sample_rate: SampleRate::new(rate).expect("rate"), ..Session::default() };
    let frames = rate as usize * secs;
    let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![0.25; frames]] };
    s.pool.insert(SourceId(1_000_002), Arc::new(SourceAudio::new(buf)));
    let step = rate as usize / 50;
    for k in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let tr = s.track_mut(t).expect("track");
        if let Some(p) = tr.playlist_mut() {
            p.clips.push(Clip::audio(id, "c", SourceId(1_000_002), 0, 0, frames as i64));
        }
        tr.mixer.automation_mode = AutomationMode::Read;
        let mut lane = AutomationLane::new(AutoParam::Pan(0));
        let shift = (k * 37 % step) as i64;
        for j in 0..=frames / step {
            let at = (j * step) as i64 + shift;
            if at < frames as i64 {
                lane.set_point(
                    at,
                    if !moving {
                        0.2
                    } else if j % 2 == 1 {
                        0.6
                    } else {
                        -0.8
                    },
                );
            }
        }
        tr.automation.push(lane);
    }
    s
}

/// G2's sends-and-gates workload at `rate` Hz (see the module docs).
fn send_session(tracks: usize, secs: usize, rate: u32, block: usize, moving: bool) -> Session {
    let mut s = Session { sample_rate: SampleRate::new(rate).expect("rate"), ..Session::default() };
    let frames = rate as usize * secs;
    let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![0.25; frames]; 2] };
    s.pool.insert(SourceId(1_000_003), Arc::new(SourceAudio::new(buf)));
    let busses = [s.add_bus("A", ChannelFormat::Stereo), s.add_bus("B", ChannelFormat::Stereo)];
    for b in busses {
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).expect("aux").mixer.input = transit_model::Route::Bus(b);
    }
    let toggle = rate as usize / 20;
    // Diagnostics only (not the record's workload): `G2_PART=sends` keeps the mute lanes flat,
    // `G2_PART=mutes` the send lanes.
    let part = std::env::var("G2_PART").unwrap_or_default();
    let (sends_move, mutes_move) = (part != "mutes", part != "sends");
    for k in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let id = s.new_clip_id();
        let tr = s.track_mut(t).expect("track");
        if let Some(p) = tr.playlist_mut() {
            p.clips.push(Clip::audio(id, "c", SourceId(1_000_003), 0, 0, frames as i64));
        }
        tr.mixer.automation_mode = AutomationMode::Read;
        for (i, b) in busses.into_iter().enumerate() {
            let mut snd = transit_model::SendSlot::new(transit_model::Route::Bus(b));
            snd.level_db = -6.0;
            tr.mixer.sends[i] = Some(snd);
            let mut lane = AutomationLane::new(AutoParam::SendLevel(i as u8));
            let shift = ((k * 7 + i * 31) % block) as i64;
            for j in 0..=frames / block {
                let at = (j * block) as i64 + shift;
                if at < frames as i64 {
                    lane.set_point(at, if moving && sends_move && j % 2 == 1 { -18.0 } else { -6.0 });
                }
            }
            tr.automation.push(lane);
        }
        let mut mute = AutomationLane::new(AutoParam::Mute);
        let shift = (k * 13 % toggle) as i64;
        for j in 0..=frames / toggle {
            let at = (j * toggle) as i64 + shift;
            if at < frames as i64 {
                mute.set_point(at, if moving && mutes_move && j % 2 == 1 { 1.0 } else { 0.0 });
            }
        }
        tr.automation.push(mute);
    }
    s
}

/// G3's workload at `rate` Hz (see the module docs): `tracks` stereo tracks, each with one stereo clip
/// of constant input over `secs` seconds; with `fades`, both fades of that shape curved and covering
/// the whole clip and an envelope with a breakpoint every 20 ms, else neither.
fn clip_session(tracks: usize, secs: usize, rate: u32, fades: Option<FadeShape>) -> Session {
    let mut s = Session { sample_rate: SampleRate::new(rate).expect("rate"), ..Session::default() };
    let frames = rate as usize * secs;
    let buf = AudioBuffer { sample_rate: rate, channels: vec![vec![0.25; frames]; 2] };
    s.pool.insert(SourceId(1_000_004), Arc::new(SourceAudio::new(buf)));
    let step = rate as usize / 50;
    for k in 0..tracks {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let id = s.new_clip_id();
        let mut clip = Clip::audio(id, "c", SourceId(1_000_004), 0, 0, frames as i64);
        if let Some(shape) = fades {
            clip.fade_in = Fade { len: frames as i64, shape, curvature: 0.5 };
            clip.fade_out = Fade { len: frames as i64, shape, curvature: -0.5 };
            let shift = k * 37 % step;
            clip.gain_env = (0..=frames / step).map(|j| ((j * step + shift) as i64, if j % 2 == 1 { -18.0 } else { -6.0 })).collect();
        }
        if let Some(p) = s.track_mut(t).expect("track").playlist_mut() {
            p.clips.push(clip);
        }
    }
    s
}

/// The clips of [`clip_session`] with no fade and no envelope, alone: the median render time of `runs`
/// at each rate (for the comparison of the same command on the base build).
fn flat_clips(tracks: usize, secs: usize, runs: usize) {
    one_core();
    for (rate, block) in [(48_000u32, 256usize), (192_000, 1024)] {
        let s = clip_session(tracks, secs, rate, None);
        let range = Range::new(0, (rate as usize * secs) as i64);
        let times: Vec<f64> = (0..runs)
            .map(|_| {
                let t0 = Instant::now();
                let out = transit_mix::render_range(&s, range, block);
                let el = t0.elapsed().as_secs_f64();
                assert!(out.iter().flatten().any(|x| *x != 0.0), "the session sounds");
                el
            })
            .collect();
        println!(
            "clips with no fade and no envelope: {tracks} tracks, {} kHz, {block}-sample blocks, {secs} s, {runs} runs: median {:.4} s",
            rate / 1000,
            median(times)
        );
    }
}

/// One core: the strips render serially (the offline render otherwise spreads strips over rayon's
/// threads, which `force_serial` does not stop). Once per process.
fn one_core() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        transit_mix::MixEngine::force_serial(true);
        if let Err(e) = rayon::ThreadPoolBuilder::new().num_threads(1).build_global() {
            eprintln!("render_bench: could not limit rayon to one thread: {e}");
        }
    });
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

/// Renders the flat and the moving session `make` builds in `runs` interleaved pairs at 48 kHz in
/// 256-sample blocks and at 192 kHz in 1,024-sample blocks, serially, and prints the minimum and the
/// median paired difference as a share of one core against `budgets` (48 kHz, 192 kHz), divided by
/// `per` (the number of identical units the session holds, for a per-unit figure; 1 otherwise).
#[allow(clippy::too_many_arguments)]
fn paired_bench(
    name: &str,
    budgets: [f64; 2],
    tracks: usize,
    secs: usize,
    runs: usize,
    per: usize,
    make: &dyn Fn(usize, usize, u32, usize, bool) -> Session,
) {
    one_core();
    for (rate, block, budget) in [(48_000u32, 256usize, budgets[0]), (192_000, 1024, budgets[1])] {
        let range = Range::new(0, (rate as usize * secs) as i64);
        let sessions = [make(tracks, secs, rate, block, false), make(tracks, secs, rate, block, true)];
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
        let share = |d: f64| d / secs as f64 * 100.0 / per.max(1) as f64;
        let (low, mid) = (share(diffs.iter().copied().fold(f64::INFINITY, f64::min)), share(median(diffs.clone())));
        println!(
            "{name}: {tracks} tracks, {} kHz, {block}-sample blocks, {secs} s, {runs} pairs: flat median {:.3} s, moving median {:.3} s, paired differences {:?} s; minimum {low:.3} %, median {mid:.3} % of one core{} (budget {budget} %): {}",
            rate / 1000,
            median(flat.clone()),
            median(moving.clone()),
            diffs.iter().map(|d| (d * 1000.0).round() / 1000.0).collect::<Vec<_>>(),
            if per > 1 { format!(" per unit ({per} units; {:.2} ns a sample)", mid / 100.0 * 1e9 / f64::from(rate)) } else { String::new() },
            if mid <= budget { "within" } else { "OVER" }
        );
    }
}
