//! ADR 0066 section 6 end to end: a tempo sweep during play through the real callback and the real
//! transport sender (the loop trace harness of the #733 loop fix), with pulse-counting receiver
//! models. The callback re-anchors at each adopted plan and publishes a Tempo record; the sender
//! numbers the clock straight on by beat under the new map, so a receiver's count stays on
//! transit's beats, with no Stop, no Song Position and no port fault. Time is injected: no device,
//! no wall clock.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, LATENCY, Trace, host_of, run_compensated, run_session, transit_pulse};
use super::*;
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::Session;
use transit_time::{Range, TICKS_PER_QUARTER as Q};

/// Frames between two steps of a hand sweep (50 ms at 48 kHz: one interface frame or so).
const STEP: u64 = 2_400;

/// A sweep from 50 to 250 BPM in 1 BPM steps during play from bar 3 beat 1, inside a four-bar
/// cycle from bar 1 when `looped` (each step keeping the cycle on its bars), on a port configured
/// `config`; then two quiet seconds.
fn sweep(config: PortConfig, looped: bool) -> Trace {
    sweep_every(config, looped, STEP)
}

/// [`sweep`] with `step` frames between two steps.
fn sweep_every(config: PortConfig, looped: bool, step: u64) -> Trace {
    let mut session = Session::default();
    session.tempo.set_tempo(0, 50.0).unwrap();
    let sr = session.sample_rate;
    let bar3 = session.tempo.tick_to_samples(8 * Q, sr);
    let cycle = Range { start: 0, end: session.tempo.tick_to_samples(16 * Q, sr) };
    let mut script = vec![(0, Action::Play { from: bar3, looped: looped.then_some(cycle) })];
    for (i, bpm) in (51..=250).enumerate() {
        script.push((48_000 + i as u64 * step, Action::Tempo { bpm: f64::from(bpm), cycle_bars: looped.then_some((0, 4)) }));
    }
    run_session(session, config, &script, 48_000 + 200 * step + 2 * 48_000)
}

/// Every running Clock a receiver counts, checked against transit: `(sent at, receiver pulse,
/// transit pulse at the Clock's presentation)`. A song-position receiver counts from its Song
/// Position (or zero at Start); a pattern receiver from its Start, so it is compared on the bar
/// (96 pulses).
fn counted(trace: &Trace, delay_ms: f64, pattern: bool) -> Vec<(u64, i64, f64)> {
    let (mut pulse, mut running, mut out) = (0i64, false, Vec::new());
    for s in &trace.sent {
        match s.message {
            Message::SongPosition(n) if !running && !pattern => pulse = i64::from(n) * 6,
            Message::Start => (running, pulse) = (true, 0),
            Message::Continue => running = true,
            Message::Stop => running = false,
            Message::Clock if running => {
                let presented = (s.deadline as i64 - (delay_ms * 1e6) as i64) as u64;
                out.push((s.at, pulse, transit_pulse(trace, presented).unwrap_or(f64::NAN)));
                pulse += 1;
            }
            _ => {}
        }
    }
    out
}

/// The receiver's count on transit's beats at every Clock, no fault, no Stop or Song Position
/// after the start (and none at a wrap in Pattern), every interval between half the smaller and
/// twice the larger local period, and one Tempo record per step.
fn assert_on_the_beat(name: &str, trace: &Trace, delay_ms: f64, pattern: bool, looped: bool) {
    assert_on_the_beat_counting(name, trace, delay_ms, pattern, looped, 750, 0.1);
}

/// [`assert_on_the_beat`] with at least `min` clocks counted (a sweep in 10 ms steps lasts two
/// seconds, not ten), each within `tolerance` pulses of transit's (under 1: the count only, for
/// clocks a run-limit bridge spaced evenly instead of on their beats, section 6).
fn assert_on_the_beat_counting(name: &str, trace: &Trace, delay_ms: f64, pattern: bool, looped: bool, min: usize, tolerance: f64) {
    assert_on_the_beat_after(name, trace, delay_ms, pattern, looped, min, tolerance, 200);
}

/// [`assert_on_the_beat_counting`] for a sweep of `steps` tempo steps.
#[allow(clippy::too_many_arguments)]
fn assert_on_the_beat_after(name: &str, trace: &Trace, delay_ms: f64, pattern: bool, looped: bool, min: usize, tolerance: f64, steps: usize) {
    assert_eq!(trace.counts.faults, 0, "{name}: no port fault");
    assert_eq!(trace.records.iter().filter(|r| r.3 == AppliedKind::Tempo).count(), steps, "{name}: one Tempo record per step");
    let counted = counted(trace, delay_ms, pattern);
    // In 50 ms steps: about 20 clocks a second at 50 BPM for the first second, 60 on average
    // through the sweep, 100 at 250 BPM after it.
    let messages: Vec<String> = trace
        .sent
        .iter()
        .filter(|s| s.message != Message::Clock)
        .map(|s| format!("{:?}@{:.1}", s.message, (s.at as f64 - trace.origin_ns as f64) / 1e6))
        .collect();
    assert!(counted.len() > min, "{name}: {} clocks counted; transport {messages:?}", counted.len());
    let mut worst = 0.0f64;
    for &(at, pulse, transit) in &counted {
        let d = pulse as f64 - transit;
        let off = if pattern { d - 96.0 * (d / 96.0).round() } else { d };
        worst = worst.max(off.abs());
        assert!(off.abs() < tolerance, "{name}: the receiver's pulse {pulse} at {at} against transit's {transit}");
    }
    // The running clock through the sweep: from shortly before the first Tempo record (after the
    // start, whose idle-to-running switch and catch-up have their own rules) to the end; an
    // interval across a transport message (a Song mode wrap's Stop, Song Position and Continue)
    // is a restart, not a running interval.
    let first = trace.records.iter().find(|r| r.3 == AppliedKind::Tempo).map_or(0, |r| r.0);
    let mut last: Option<&super::loop_trace_tests::Sent> = None;
    for s in trace.sent.iter().filter(|s| s.at + 200_000_000 > first) {
        if s.message != Message::Clock {
            last = None;
            continue;
        }
        if let Some(a) = last {
            let interval = s.deadline as f64 - a.deadline as f64;
            // The local period at a Clock: the tempo of the record in force at its presentation.
            let period = |c: &super::loop_trace_tests::Sent| {
                let presented = (c.deadline as i64 - (delay_ms * 1e6) as i64) as u64;
                let bpm = trace.records.iter().rev().find(|r| r.0 <= presented).map_or(50.0, |r| r.2.tempo_at_tick(0));
                60e9 / (24.0 * bpm)
            };
            let (pa, pb) = (period(a), period(s));
            assert!(interval >= pa.min(pb) / 2.0 - 1.0, "{name}: interval {interval} ns at {}, periods {pa} and {pb}", s.at);
            assert!(interval <= 2.0 * pa.max(pb) + 1.0, "{name}: interval {interval} ns at {}, periods {pa} and {pb}", s.at);
        }
        last = Some(s);
    }
    let transport: Vec<Message> = trace.sent.iter().filter(|s| s.message != Message::Clock).map(|s| s.message).collect();
    if pattern || !looped {
        let first = if pattern { vec![Message::Start] } else { transport.iter().take(2).copied().collect() };
        assert_eq!(transport, first, "{name}: nothing after the start ({worst} pulses at worst)");
    } else {
        assert!(!transport.contains(&Message::Start) || transport.iter().filter(|m| **m == Message::Start).count() <= 1, "{name}: {transport:?}");
    }
    let _ = LATENCY;
}

fn config(song_position: bool, delay_ms: f64) -> PortConfig {
    PortConfig { transport: true, song_position, clock: true, idle_clock: true, output_delay_ms: delay_ms }
}

/// The acceptance test of ADR 0066 section 8 (clock): a 50 to 250 BPM sweep in small steps during
/// play keeps a pulse-counting receiver on transit's beats, in every output mode, at Delay 0,
/// -100 ms and +100 ms.
#[test]
fn a_50_to_250_bpm_sweep_during_play_keeps_the_receiver_on_transits_beats() {
    for song in [false, true] {
        for delay in [0.0, -100.0, 100.0] {
            let name = format!("{} at Delay {delay} ms", if song { "Song" } else { "Pattern" });
            let trace = sweep(config(song, delay), false);
            assert_on_the_beat(&name, &trace, delay, !song, false);
        }
    }
}

/// The same inside a four-bar cycle that each step keeps on its bars (the brief's sweep: the bar
/// and beat stay inside the cycle, the clock count stays on transit's, no late-backlog fault).
/// Song mode at a positive Delay included: a wrap's restart whose bytes are due after the next
/// Tempo record keeps its sixteenth and its old-map deadline when that sixteenth was presented
/// before the record's boundary, so Tempo records arriving faster than the Delay never move it.
#[test]
fn a_50_to_250_bpm_sweep_during_play_keeps_the_receiver_on_transits_beats_inside_a_loop() {
    for song in [false, true] {
        for delay in [0.0, -100.0, 100.0] {
            let name = format!("{} in a cycle at Delay {delay} ms", if song { "Song" } else { "Pattern" });
            let trace = sweep(config(song, delay), true);
            assert_on_the_beat(&name, &trace, delay, !song, true);
            // Every record's position lies inside the cycle of its own map (the bar and beat stay
            // inside the four bars), and the cycle wraps.
            for (_, position, map, kind, _) in &trace.records {
                let end = map.tick_to_samples(16 * Q, transit_time::SampleRate::HZ_48000) as f64;
                assert!(*position >= 0.0 && *position <= end, "{name}: a {kind:?} record at {position} outside [0, {end}]");
            }
            assert!(trace.records.iter().any(|r| r.3 == AppliedKind::Wrap), "{name}: the cycle wraps");
        }
    }
}

/// Section 6's run limit through the callback (section 8: "a sweep at Delay +200 ms inside a
/// loop"): the sweep with a step every 10 ms (480 frames, one plan adopted per step) at Delay +200
/// ms, inside the four-bar cycle, so each Tempo run waits about 210 ms (the record lead plus the
/// Delay) for its first clock and some twenty records are queued at once, past the eight-run limit:
/// the newest queued run is dropped again and again (counted: `bridged`; each step makes one run,
/// its settling Basis record settling it in place), and the receiver's count still equals transit's: within a pulse at every Clock (the bridge's clocks are
/// evenly spaced, not on their beats) and on the beat once the sweep is over, with no fault in both
/// modes and no counted gap in Pattern. Base failure (before the bridge): each drop lost the
/// dropped run's crossings and counted a gap, and the receiver fell behind. Control: `queue`
/// discards the bridge (`bridge_into` returns `None`).
#[test]
fn repeated_drops_in_a_full_queue_lose_no_clock_through_the_callback_inside_a_loop() {
    for song in [false, true] {
        let name = format!("{} in a cycle at Delay 200 ms, a step every 10 ms", if song { "Song" } else { "Pattern" });
        let trace = sweep_every(config(song, 200.0), true, 480);
        assert!(trace.counts.bridged > 0, "{name}: the sweep reaches the run limit");
        // No gap counted for a dropped run. Pattern sends nothing at a wrap, so it counts none. A
        // Song wrap's restart counts one when the lead before the cycle's first sixteenth no
        // longer fits and it starts from a later one (`Sender::start`, seen: one in this sweep):
        // every gap is such a restart, a Song Position past sixteenth 0 after a wrap (the cycle
        // starts at bar 1), never a dropped run whose clocks could not be bridged.
        let skipped = trace.sent.iter().filter_map(|s| match s.message {
            Message::SongPosition(n) => Some(n),
            _ => None,
        });
        let skipped = skipped.skip(1).filter(|&n| n > 0).count() as u64;
        assert_eq!(trace.gaps, if song { skipped } else { 0 }, "{name}: every counted gap is a Song restart that skipped a sixteenth");
        // Two seconds of sweep from 50 BPM and two at 250: about 320 clocks. The count, not the
        // timing: inside a dropped span the bridge spaces its clocks evenly from the dropped run's
        // first crossing to the incoming record's boundary, which is not on a crossing, so a clock
        // there can come up to a period early (section 6, "Errors are timing only"; seen: 0.81).
        assert_on_the_beat_counting(&name, &trace, 200.0, !song, true, 280, 1.0);
        // The count is exact: once the sweep is over every Clock is on transit's beat again.
        let last_tempo = trace.records.iter().filter(|r| r.3 == AppliedKind::Tempo).map(|r| r.0).max().unwrap();
        let (mut early, mut late) = (0.0f64, 0.0f64);
        for (at, pulse, transit) in counted(&trace, 200.0, !song) {
            let d = pulse as f64 - transit;
            let off = if song { d } else { d - 96.0 * (d / 96.0).round() };
            (early, late) = (early.max(off), late.max(-off));
            if at > last_tempo + 500_000_000 {
                assert!(off.abs() < 0.1, "{name}: after the sweep the receiver's pulse {pulse} at {at} against transit's {transit}");
            }
        }
        // Limit (a) through the callback (a rising sweep, so each dropped span speeds up): a bridge
        // clock comes early, never late (within the 0.1 pulse of the presentation rounding), and
        // strictly less than a whole pulse early. That is the bound for any merged bridge whose
        // span runs at one tempo or slows: n clocks spread evenly over crossings a pulse apart come
        // at most (n - 1) / n of a pulse early, below 1 whatever n. It does NOT hold when the tempo
        // rises 2x or more inside one bridged span (1 pulse at 2x, 1.125 at 2.5x, 1.5 at 4x, the
        // count kept: `clock::bridge_tolerance_tests`); this sweep rises about 1.2x per bridge.
        // Measured here: 0.746 early, 0.002 late, both modes; asserted: the bound, not the measure.
        eprintln!("limit (a) through the callback, {name}: {early:.3} of a pulse early at worst, {late:.3} late");
        assert!(late < 0.1, "{name}: a bridge clock {late} of a pulse late");
        assert!(early < 1.0, "{name}: a bridge clock {early} of a pulse early");
    }
}

/// The settling record settles its run in place (ADR 0066 section 6; review r2, question 2, the
/// reviewer's worked case): a drag from 120 to 140 BPM in a third of a BPM per step, one plan per
/// interface frame (800 frames, about 16.7 ms: sixty plans in a second), at Delay +50 ms. Each
/// adopted plan publishes its Tempo record (unsettled) and, one block later, the settling Basis
/// record of ADR 0043's settlement rule; that record repeats the Tempo run's own progression, so it
/// settles that run instead of queuing a second one. The run lifetime (the 10 ms record lead plus
/// the Delay) then holds about four runs, so no run is dropped at the eight-run limit, and every
/// Clock is on transit's beat (within a tenth of a pulse), in both modes, with no fault or gap.
/// Base failure (two runs per step, about eight to nine queued): runs are dropped and bridged
/// (`bridged` above zero), and a merged bridge sends a clock up to (n-1)/n of a pulse early.
/// Control: `clock_settles` returns false.
#[test]
fn a_drag_of_sixty_plans_a_second_at_delay_50_ms_drops_no_run_and_keeps_every_clock_on_its_beat() {
    for song in [false, true] {
        let name = format!("{} at Delay 50 ms, sixty plans a second", if song { "Song" } else { "Pattern" });
        let mut session = Session::default();
        session.tempo.set_tempo(0, 120.0).unwrap();
        let bar3 = session.tempo.tick_to_samples(8 * Q, session.sample_rate);
        let mut script = vec![(0, Action::Play { from: bar3, looped: None })];
        for j in 1..=60u32 {
            script.push((48_000 + u64::from(j - 1) * 800, Action::Tempo { bpm: 120.0 + f64::from(j) / 3.0, cycle_bars: None }));
        }
        let trace = run_session(session, config(song, 50.0), &script, 48_000 + 60 * 800 + 2 * 48_000);
        assert_eq!(trace.gaps, 0, "{name}: no counted gap");
        assert_eq!(trace.counts.bridged, 0, "{name}: no run dropped at the run limit");
        assert!(trace.records.iter().filter(|r| r.3 == AppliedKind::Basis && r.4).count() >= 60, "{name}: a settling Basis record per step");
        assert_on_the_beat_after(&name, &trace, 50.0, !song, false, 150, 0.1, 60);
    }
}

/// Section 8's `a_tempo_edit_with_delay_compensation_keeps_audio_and_clock_on_the_same_beat`
/// (compensation above zero, the clock receiver model against the rendered audio): an instrument
/// track whose impulse fake sounds a note on every beat, and an audio track holding the latent fake
/// (20 ms), so the plan's delay compensation A is 960 samples and the instrument track waits that
/// long in its delay line: what the callback renders at position p is heard A after the frame
/// presenting p. Play from bar 3 at 120 BPM, a second later 90 BPM, then up to 150 in ten steps of
/// 50 ms, each a plan the callback re-anchors at; Delay 0, both modes. Every beat the output sounds
/// has a receiver beat (a Clock on a quarter of the receiver's count) within one frame of it, every
/// such Clock between the first and the last sounded beat has a sounded beat within one frame of it,
/// and every Clock's count is transit's beat at the frame it stands for (its deadline less A), with
/// no port fault. Base failure: none since the Tempo record (a guard of rule 1.7's compensation: a
/// record of the re-anchor carries the adopted plan's A, as any record does). Control: `name_plan`
/// in tempo.rs names the plan with compensation 0 (the Tempo record then tells the sender A = 0, so
/// the clocks after the edit go A early against the audio).
#[test]
fn a_tempo_edit_with_delay_compensation_keeps_audio_and_clock_on_the_same_beat() {
    use transit_midi::{Note, Sequence};
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, TrackKind};
    let latent = super::super::tests::fakes::LATENT as u64;
    let a_ns = latent as f64 * 1e9 / 48_000.0;
    for song in [false, true] {
        let name = format!("{} with {latent} samples of compensation", if song { "Song" } else { "Pattern" });
        let mut session = Session::default();
        session.tempo.set_tempo(0, 120.0).unwrap();
        let sr = session.sample_rate;
        let t = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let notes =
            (0..256).map(|b| Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: b * Q, length: Q / 4 }).collect::<Vec<_>>();
        let end = session.tempo.tick_to_samples(256 * Q, sr);
        let tr = session.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "beats", 0, end, Sequence { notes: notes.into(), ..Default::default() }));
        tr.instrument = Some(Insert::new("clap:test.impulse"));
        let held = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        session.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
        let bar3 = session.tempo.tick_to_samples(8 * Q, sr);
        let mut script = vec![(0, Action::Play { from: bar3, looped: None }), (48_000, Action::Tempo { bpm: 90.0, cycle_bars: None })];
        for j in 1..=10u32 {
            script.push((72_000 + u64::from(j) * STEP, Action::Tempo { bpm: 90.0 + 6.0 * f64::from(j), cycle_bars: None }));
        }
        let trace = run_compensated(session, config(song, 0.0), &script, 6 * 48_000, latent);
        assert_eq!(trace.counts.faults, 0, "{name}: no port fault");
        assert_eq!(trace.records.iter().filter(|r| r.3 == AppliedKind::Tempo).count(), 11, "{name}: one Tempo record per edit");
        // The beats the output sounds (each a unit sample) and the receiver's beats.
        let sounded: Vec<u64> = trace.heard.iter().filter(|h| h.1 > 0.5).map(|h| host_of(h.0)).collect();
        let beats: Vec<(u64, i64)> = counted_compensated(&trace, a_ns, !song).into_iter().filter(|c| c.1 % 24 == 0).map(|c| (c.0, c.1)).collect();
        assert!(sounded.len() >= 12, "{name}: {} beats sounded", sounded.len());
        let frame = 20_834;
        for &at in &sounded {
            let near = beats.iter().map(|b| b.0.abs_diff(at)).min().unwrap_or(u64::MAX);
            assert!(near <= frame, "{name}: a beat sounded at {at} ns has no receiver beat within a frame ({near} ns)");
        }
        let (first, last) = (sounded[0], *sounded.last().unwrap());
        for &(at, pulse) in beats.iter().filter(|b| b.0 + frame >= first && b.0 <= last + frame) {
            let near = sounded.iter().map(|s| s.abs_diff(at)).min().unwrap();
            assert!(near <= frame, "{name}: the receiver's beat (pulse {pulse}) at {at} ns has no sounded beat within a frame ({near} ns)");
        }
        for (at, pulse, transit) in counted_compensated(&trace, a_ns, !song) {
            let d = pulse as f64 - transit;
            let off = if song { d } else { d - 96.0 * (d / 96.0).round() };
            assert!(off.abs() < 0.1, "{name}: the receiver's pulse {pulse} at {at} against transit's {transit}");
        }
    }
}

/// Every running Clock a receiver counts: `(sent at, receiver pulse, transit pulse)`, transit's
/// taken at the frame the Clock stands for, its deadline less the compensation `a_ns` (Delay 0).
fn counted_compensated(trace: &Trace, a_ns: f64, pattern: bool) -> Vec<(u64, i64, f64)> {
    counted(trace, a_ns / 1e6, pattern)
}
