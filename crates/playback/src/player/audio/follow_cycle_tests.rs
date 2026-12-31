//! Clock follow slice 3, end to end: the cycle while following (ADR 0043 follow amendment 5.6, rig
//! builds only). The slice 1 harness (the ingress worker's follower, the callback's slot and
//! `Audio::fill` block by block, the device clock the test's presentation line) with the host's
//! wanted cycle handed to the callback as the host hands it (`Shared::follow_cycle`). A 120 BPM
//! session with Cycle on from bar 3, followed at 180 and at 60; each case on a device at its nominal
//! 48 kHz and on the rig's device (44.1 kHz nominal, true 45,115 Hz, 128-frame callbacks, under
//! both presentation sources). The master's Start starts at the cycle start; transit's arrangement
//! wraps at the cycle end on its own grid while the followed count runs on, so every beat and every
//! wrap lands on the master's Clock it belongs to.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_model::{AutoParam, AutomationMode, ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};
use transit_time::{Range, TempoMap};

/// One beat and one bar of the 120 BPM session, in samples.
const BEAT: i64 = 24_000;
const BAR: i64 = 4 * BEAT;
/// The cycle starts at bar 3.
const CYCLE_START: i64 = 2 * BAR;
/// The bound on a beat's or a wrap's presentation against the master's Clock it belongs to: 2 ms
/// (the click's settled phase bound in `follow_tests`).
const BOUND_NS: f64 = 2_000_000.0;

/// The device conditions every case runs under: (nominal rate, callback frames, true rate,
/// presentation source).
const DEVICES: [(u32, usize, f64, Presentation); 3] =
    [(48_000, 256, 48_000.0, Presentation::Map), (44_100, 128, 45_115.0, Presentation::Map), (44_100, 128, 45_115.0, Presentation::Entry)];

/// A master at `bpm`: Clocks from `BASE` arriving 0.3 ms after their nominal time, the Start 1 ms
/// before the Clock at 0.5 s, and the extra transport `events` (seconds from `BASE`); Clocks for
/// `seconds`.
fn master(bpm: f64, seconds: f64, events: &[(f64, Ev)]) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        if !started && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.extend(events.iter().map(|&(s, e)| (BASE + (s * 1e9) as u64, e)));
    out.sort_by_key(|(at, _)| *at);
    out
}

/// The arrival times of the master's Clocks, and the index of the first after `instant`.
fn clocks(script: &[(u64, Ev)]) -> Vec<u64> {
    script.iter().filter(|(_, e)| *e == Ev::Clock).map(|(t, _)| *t).collect()
}
fn first_after(clocks: &[u64], instant: u64) -> usize {
    clocks.iter().position(|&c| c > instant).unwrap()
}

/// A run on `device` of session `s` with the cycle `[CYCLE_START, CYCLE_START + len)` handed over.
fn run(s: Session, len: i64, device: (u32, usize, f64, Presentation)) -> Run {
    let (rate, callback, actual, clock) = device;
    let mut run = Run::with_device(clock, s, rate);
    run.callback = callback;
    super::external::FRAME_NS.set(Some(1e9 / actual));
    run.audio.shared.follow_cycle.set(Some(Range { start: CYCLE_START, end: CYCLE_START + len }));
    run
}

/// Renders until the next callback's first frame is presented at or after `to`.
fn until(run: &mut Run, script: &[(u64, Ev)], to: u64) {
    while run.presented_at(run.next_frame()) < to {
        run.block(script, false);
    }
}

/// Output frames where the signal rises above the threshold after quiet (the click's blips).
fn onsets(left: &[f32]) -> Vec<usize> {
    let (threshold, quiet) = (0.02f32, 400usize);
    let (mut out, mut below) = (Vec::new(), quiet);
    for (f, x) in left.iter().enumerate() {
        if x.abs() > threshold {
            if below >= quiet {
                out.push(f);
            }
            below = 0;
        } else {
            below += 1;
        }
    }
    out
}

/// The cycle lengths the cases loop: one bar, two bars, and three and a half beats (not a whole
/// number of beats), in samples, with their length in Clock ticks.
const LOOPS: [(&str, i64, u64); 3] = [("one bar", BAR, 96), ("two bars", 2 * BAR, 192), ("3.5 beats", 7 * BEAT / 2, 84)];

/// `a_cycle_wraps_on_transits_grid_while_the_count_runs_on` (ADR 0043 follow amendment 11.2): with
/// Cycle on from bar 3, the master's Start starts transit at bar 3 on the master's first Clock; the
/// arrangement then wraps at every cycle end. Transit's beat `k` of a lap is the master's Clock
/// `lap * L + 24 k` after the Start's first (L the cycle in Clocks): with a cycle of whole beats
/// every click lands on a master beat; with 3.5 beats the arrangement jumps and its beats land half
/// a beat off the master's beats, still on its Clocks (the master's pulse). Every expected beat
/// clicks exactly once (no double at a wrap, none dropped after it), within 2 ms of its Clock.
#[test]
fn a_cycle_wraps_on_transits_grid_while_the_count_runs_on() {
    for (bpm, wraps) in [(180.0, 20.0), (60.0, 5.0)] {
        for (name, len, ticks) in LOOPS {
            for device in DEVICES {
                cycle_clicks(bpm, wraps, name, len, ticks, device);
            }
        }
    }
    super::external::FRAME_NS.set(None);
}

fn cycle_clicks(bpm: f64, wraps: f64, name: &str, len: i64, ticks: u64, device: (u32, usize, f64, Presentation)) {
    let tick_s = 60.0 / (24.0 * bpm);
    let seconds = 0.6 + wraps * ticks as f64 * tick_s + 0.3;
    let script = master(bpm, seconds, &[]);
    let clocks = clocks(&script);
    let start = script.iter().find(|(_, e)| *e == Ev::Start).unwrap().0;
    let first = first_after(&clocks, start);
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    s.edit.click = true;
    let mut run = run(s, len, device);
    let end = BASE + ((seconds - 0.25) * 1e9) as u64;
    until(&mut run, &script, end);
    let what = format!("{bpm} BPM, {name}, device {device:?}");
    // The arrangement position wraps; the count it follows does not.
    assert!(run.audio.follow.shift >= ticks as f64 * (wraps - 1.0).floor(), "{what}: the cycle did not wrap ({})", run.audio.follow.shift);
    // From the Start's second beat: the start is on phase, a render lead after the master's first
    // Clock (ADR 0043 follow amendment 5.2), so its first beat only rings in from before.
    let expected: Vec<u64> = (1..)
        .map(|j: u64| (j, clocks.get(first + j as usize).copied()))
        .take_while(|(_, c)| c.is_some_and(|c| c < end - 100_000_000))
        .filter(|(j, _)| (j % ticks).is_multiple_of(24))
        .map(|(_, c)| c.unwrap())
        .collect();
    let got: Vec<u64> =
        onsets(&run.left).into_iter().map(|f| run.presented_at(f as u64)).filter(|&t| t > clocks[first + 12] && t < end - 100_000_000).collect();
    let errors: Vec<f64> = got.iter().zip(&expected).map(|(&g, &e)| g as f64 - e as f64).collect();
    let worst = errors.iter().fold(0.0f64, |w, x| w.max(x.abs()));
    eprintln!("{what}: {} beats, {} clicks, worst {:.3} ms", expected.len(), got.len(), worst / 1e6);
    assert_eq!(got.len(), expected.len(), "{what}: {} clicks for {} beats (a double or a dropped beat at a wrap)", got.len(), expected.len());
    // Settled from 2.5 s (as `follow_rate_tests`): under the Entry presentation the device's true
    // rate is measured from one second of callbacks, and until then the follower runs at the
    // nominal rate with its correction capped at 1 percent (slice 1's known start-up; not the cycle).
    let settled = BASE + 2_500_000_000;
    for (k, (e, &at)) in errors.iter().zip(&expected).enumerate() {
        let bound = if at >= settled { BOUND_NS } else { 10.0 * BOUND_NS };
        assert!(e.abs() < bound, "{what}: beat {k} clicked {:.3} ms from its Clock", e / 1e6);
    }
}

/// A mono track whose clips play ramp sources: source `i` of clip A is `(i + 1) / 2^24`, of clip B
/// `-(i + 1) / 2^24` (every sample tells its clip and its index). A, one beat long, starts at the
/// cycle start; B, four beats long, starts on the cycle's last beat and crosses its end.
fn clips(len: i64) -> Session {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    for (id, sign) in [(SourceId(31), 1.0f32), (SourceId(32), -1.0)] {
        let ramp = (0..8 * BEAT).map(|i| sign * (i + 1) as f32 / 16_777_216.0).collect();
        s.pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
    }
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let clips = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips;
    clips.push(Clip::audio(a, "a", SourceId(31), 0, CYCLE_START, BEAT));
    clips.push(Clip::audio(b, "b", SourceId(32), 0, CYCLE_START + len - BEAT, 4 * BEAT));
    s
}

/// A run of one clip's content in the output: its sign (`1` A, `-1` B), its first and last frame,
/// and the device frame its source index 0 falls on (inferred from a frame inside the run, so a
/// converter's ringing at the run's edges does not matter).
#[derive(Clone, Copy, Debug)]
struct Seg {
    sign: i32,
    first: usize,
    last: usize,
    zero: f64,
}

/// The runs of one sign at least 200 frames long; `g` the track's gain into the left channel and
/// `ratio` the source samples per device frame (render rate over the device's nominal rate).
fn segments(left: &[f32], g: f32, ratio: f64) -> Vec<Seg> {
    let sign = |x: f32| {
        if x.abs() < 1e-9 {
            0
        } else if x > 0.0 {
            1
        } else {
            -1
        }
    };
    let mut out = Vec::new();
    let mut f = 0;
    while f < left.len() {
        let s = sign(left[f]);
        let mut e = f;
        while e + 1 < left.len() && sign(left[e + 1]) == s {
            e += 1;
        }
        if s != 0 && e - f >= 200 {
            let mid = f + 100;
            let index = f64::from(left[mid].abs() / g) * 16_777_216.0 - 1.0;
            out.push(Seg { sign: s, first: f, last: e, zero: mid as f64 - index / ratio });
        }
        f = e + 1;
    }
    out
}

/// At every wrap: B, sounding across the cycle end, plays at unit speed up to the wrap and never
/// after it (cut there), and A, at the cycle start, plays its first sample on the wrap frame, which
/// is presented within 2 ms of the master's Clock at the cycle end. The Start begins with A, on
/// phase: its sample 0 falls on the Start's first Clock (the cycle start; the start's render lead
/// enters A that far in, ADR 0043 follow amendment 5.2). After a Stop inside the cycle, a Continue
/// resumes inside it, and the next wrap is again on its Clock. On the 48 kHz device (no converter)
/// the wrap frame is exact: A's sample 0 on it, B's last sample on the frame before.
#[test]
fn at_a_wrap_the_clip_across_the_end_is_cut_and_the_clip_at_the_start_begins_on_the_wrap_frame() {
    for bpm in [180.0, 60.0] {
        for device in DEVICES {
            clip_wraps(bpm, BAR, 96, device);
        }
    }
    super::external::FRAME_NS.set(None);
}

fn clip_wraps(bpm: f64, len: i64, ticks: u64, device: (u32, usize, f64, Presentation)) {
    let what = format!("{bpm} BPM, device {device:?}");
    let ratio = 48_000.0 / f64::from(device.0);
    // Edges: exact without a converter; within the converter's filter with one.
    let edge = if device.0 == 48_000 { 0.5 } else { 8.0 };
    let lap_s = ticks as f64 * 60.0 / (24.0 * bpm);
    // Six laps, a Stop two and a half beats into the seventh, the Continue a second later.
    let stop_s = 0.5 + 6.0 * lap_s + 2.5 * 60.0 / bpm;
    let script = master(bpm, stop_s + 1.0 + 3.0 * lap_s, &[(stop_s, Ev::Stop), (stop_s + 1.0, Ev::Continue)]);
    let clocks = clocks(&script);
    let start = script.iter().find(|(_, e)| *e == Ev::Start).unwrap().0;
    let first = first_after(&clocks, start);
    let mut run = run(clips(len), len, device);
    let stop_at = BASE + (stop_s * 1e9) as u64;
    until(&mut run, &script, stop_at - 20_000_000);
    let onset = run.left.iter().position(|x| x.abs() > 1e-9).expect("nothing sounded");
    // The track's gain into the left channel, from A's growth over a thousand frames.
    let g = (run.left[onset + 1_100] - run.left[onset + 100]) * 16_777_216.0 / (1_000.0 * ratio as f32);
    let segs = segments(&run.left, g, ratio);
    let a: Vec<Seg> = segs.iter().copied().filter(|s| s.sign == 1).collect();
    assert_eq!(segs[0].sign, 1, "{what}: the Start did not begin with the clip at the cycle start");
    let early = run.presented_at(a[0].zero.round() as u64) as f64 - clocks[first] as f64;
    assert!(early.abs() < BOUND_NS, "{what}: the Start's A sounded {:.3} ms from the master's first Clock", early / 1e6);
    assert_eq!(a.len(), 7, "{what}: {} laps of A in six laps and the Start", a.len());
    for (lap, w) in a.iter().skip(1).enumerate() {
        let b = segs.iter().rev().find(|s| s.sign == -1 && s.last < w.first + 64).unwrap();
        // B is cut at the wrap: its run ends where A's begins, and A begins on the wrap frame.
        assert!((b.last as f64 + 1.0 - w.zero).abs() <= edge + 1.0, "{what}: wrap {lap}: B ends at {}, A begins at {:.1}", b.last, w.zero);
        // B played at unit speed from its own start to the wrap: its last index is the frames since.
        let k = f64::from(run.left[b.last - 100].abs() / g) * 16_777_216.0 - 1.0;
        assert!((k - (b.last as f64 - 100.0 - b.zero) * ratio).abs() < 2.0, "{what}: wrap {lap}: B is not at unit speed ({k})");
        let late = run.presented_at(w.zero.round() as u64) as f64 - clocks[first + (lap + 1) * ticks as usize] as f64;
        assert!(late.abs() < BOUND_NS, "{what}: wrap {lap} presented {:.3} ms from its Clock", late / 1e6);
        if device.0 == 48_000 {
            let at = w.first;
            let index = f64::from(run.left[at] / g) * 16_777_216.0 - 1.0;
            assert!(
                index.abs() < 0.05 && run.left[at - 1] < 0.0,
                "{what}: wrap {lap}: frame {at} plays A at {index}, the frame before {}",
                run.left[at - 1]
            );
        }
        // Nothing of B in the lap after the wrap before B's own start on its last beat.
        let next_b = segs.iter().find(|s| s.sign == -1 && s.first > w.first);
        if let Some(nb) = next_b {
            assert!((nb.zero - nb.first as f64).abs() <= edge + 1.0, "{what}: wrap {lap}: B sounds on after the wrap");
        }
    }
    // The Stop inside the seventh lap, then the Continue.
    until(&mut run, &script, stop_at + 500_000_000);
    assert!(!run.audio.transport.playing, "{what}: the Stop stopped");
    let retained = run.audio.follow.retained.unwrap();
    let (qa, qb) = (2.0 * 96.0, 2.0 * 96.0 + ticks as f64);
    assert!((qa..qb).contains(&retained), "{what}: retained {retained} outside the cycle [{qa}, {qb})");
    let stopped = run.left.len();
    let cont = BASE + ((stop_s + 1.0) * 1e9) as u64;
    until(&mut run, &script, cont + ((2.0 * lap_s) * 1e9) as u64);
    let super::follow::Arrangement::Playing { base, .. } = run.audio.follow.arrangement else { panic!("{what}: the Continue did not resume") };
    assert!((qa..qb).contains(&base), "{what}: the Continue resumed at {base}, outside the cycle");
    assert!((base - retained).abs() <= 12.0, "{what}: the Continue resumed at {base}, not near the retained {retained}");
    // The first wrap after the Continue: the cycle end is `qb - base` Clocks after its first.
    let cont_first = first_after(&clocks, cont);
    let segs = segments(&run.left, g, ratio);
    let w = segs.iter().find(|s| s.sign == 1 && s.first > stopped).unwrap_or_else(|| panic!("{what}: no wrap after the Continue"));
    let late = run.presented_at(w.zero.round() as u64) as f64 - clocks[cont_first + (qb - base) as usize] as f64;
    assert!(late.abs() < BOUND_NS, "{what}: the wrap after the Continue presented {:.3} ms from its Clock", late / 1e6);
    eprintln!("{what}: start {:.3} ms, six wraps, Continue at {base} (retained {retained}), its wrap {:.3} ms", early / 1e6, late / 1e6);
}

/// The lanes at a wrap: a DC track at full level whose fader falls to -30 dB and whose Mute lane
/// turns on exactly at the cycle end. While the cycle loops no frame reads past its end: the level
/// never falls and the track is never muted, over several laps at 180 and 60.
#[test]
fn no_lane_value_from_past_the_cycle_end_is_read_while_looping() {
    for bpm in [180.0, 60.0] {
        for device in DEVICES {
            lanes(bpm, device);
        }
    }
    super::external::FRAME_NS.set(None);
}

fn lanes(bpm: f64, device: (u32, usize, f64, Presentation)) {
    let what = format!("{bpm} BPM, device {device:?}");
    let end = CYCLE_START + BAR;
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(41), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 40 * BAR as usize]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(41), 0, 0, 40 * BAR));
    tr.mixer.automation_mode = AutomationMode::Read;
    let volume = tr.lane_mut(&AutoParam::Volume);
    for (at, db) in [(0, 0.0), (end - 1, 0.0), (end, -30.0)] {
        volume.set_point(at, db);
    }
    let mute = tr.lane_mut(&AutoParam::Mute);
    for (at, on) in [(0, 0.0), (end, 1.0)] {
        mute.set_point(at, on);
    }
    let lap_s = 4.0 * 60.0 / bpm;
    let seconds = 0.6 + 5.0 * lap_s;
    let script = master(bpm, seconds + 0.3, &[]);
    let mut run = run(s, BAR, device);
    until(&mut run, &script, BASE + (seconds * 1e9) as u64);
    assert!(run.audio.follow.shift >= 4.0 * 96.0, "{what}: the cycle did not wrap");
    let onset = run.left.iter().position(|x| *x != 0.0).expect("nothing sounded");
    // The converter's settling at the start: from 10 ms after the onset.
    let from = onset + (device.2 / 100.0) as usize;
    let full = run.left[from..].iter().copied().fold(0.0f32, f32::max);
    let low = run.left[from..].iter().copied().fold(f32::MAX, f32::min);
    eprintln!("{what}: level {low} to {full} over {} frames", run.left.len() - from);
    assert!(low > full * 0.9, "{what}: a frame read past the cycle end (level {low} against {full})");
}

/// The published playhead (what the arrangement's cursor and Bars|Beats read) stays inside the
/// cycle across its wraps (the render lead's frames still show the lap they belong to), and a
/// SetLoop the host sends while following plays (Cycle changed on the Playing host, L1) does not
/// engage the timeline's own unit-rate loop, which would wrap the playhead on its own grid.
#[test]
fn the_playhead_stays_in_the_cycle_across_wraps_and_a_set_loop_does_not_loop_the_timeline() {
    for bpm in [180.0, 60.0] {
        for device in DEVICES {
            playhead(bpm, device);
        }
    }
    super::external::FRAME_NS.set(None);
}

fn playhead(bpm: f64, device: (u32, usize, f64, Presentation)) {
    let what = format!("{bpm} BPM, device {device:?}");
    let seconds = 0.6 + 5.0 * 4.0 * 60.0 / bpm;
    let script = master(bpm, seconds + 0.3, &[]);
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    s.edit.click = true;
    let mut run = run(s, BAR, device);
    let (mut shown, mut sent) = (Vec::new(), false);
    while run.presented_at(run.next_frame()) < BASE + (seconds * 1e9) as u64 {
        run.block(&script, false);
        // Within the first lap: the host's SetLoop for the same cycle (Cycle touched while playing).
        if !sent && run.presented_at(run.next_frame()) > BASE + 800_000_000 {
            let cycle = Range { start: CYCLE_START, end: CYCLE_START + BAR };
            run.control.send_action(super::Command::SetLoop(Some(cycle), super::next_loop_revision()), true).unwrap();
            sent = true;
        }
        if run.audio.transport.playing && run.presented_at(run.next_frame()) > BASE + 600_000_000 {
            shown.push(run.audio.shared.read_position().unwrap().0);
        }
    }
    assert!(run.audio.follow.shift >= 4.0 * 96.0, "{what}: the cycle did not wrap");
    let (low, high) = (shown.iter().min().copied().unwrap(), shown.iter().max().copied().unwrap());
    eprintln!("{what}: playhead {low} to {high} over {} blocks", shown.len());
    assert!(low >= CYCLE_START && high <= CYCLE_START + BAR, "{what}: the playhead left the cycle: {low} to {high}");
    assert!(high > CYCLE_START + BAR * 3 / 4, "{what}: the playhead never reached the cycle's last beat ({high})");
}
