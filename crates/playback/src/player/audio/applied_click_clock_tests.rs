//! The maintainer's acceptance (ADR 0073 amendment A2.1, as the judge revised it), its clock half:
//! with delay compensation ON, the running MIDI Clock's deadline for a beat (ADR 0043 section 5:
//! the presentation of the beat's render frame plus `A`, port delay 0) is the presentation of that
//! beat's metronome click, which #801 delays by the same `A`. Through the real callback and the
//! real transport sender (the loop trace harness); time injected, nothing opened. A plan whose
//! compensation `A` is 960 (`clap:test.latent` on a silent track), the click the only sound;
//! callbacks of 32, 128 and 512 frames. Tolerance: one output-device frame (the sender rounds a
//! deadline to the device frame, ADR 0043).
//!
//! With compensation OFF the deadline carries no `A` (the plan's device latency is 0) while the
//! click follows the master chain's `M` (ADR 0073 rule 3.9): the gap `M` is pinned by
//! `compensation_off_the_clock_does_not_follow_the_master_chain`, as the record rules it (ADR 0073
//! section 5, the ADR 0043 bullet: "At zero port delay the clock precedes the click by `M`. No
//! universal coincidence is promised in that mode."); nothing in the sender changes.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Line, Timing, host_of, run_timed};
use crate::player::midi_out::sync::{Message, PortConfig};
use transit_model::{ChannelFormat, Insert, Session, TrackKind};

/// One output-device frame at 48 kHz, nanoseconds (rounded up).
const FRAME_NS: u64 = 20_834;
/// The fixture's latent plug-in (`tests::fakes::LATENT`).
const A: u64 = 960;

/// A session with the click on and one silent track holding `clap:test.latent`.
fn session(pdc: bool) -> Session {
    let mut s = Session::default();
    s.edit.click = true;
    s.edit.delay_compensation = pdc;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(t).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    s
}

/// The click's onsets in the heard frames: the frame before the first nonzero one after at least
/// 64 silent frames (a blip's first sample is sin 0 = 0).
fn onsets(heard: &[(u64, f32)]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut last: Option<u64> = None;
    for &(frame, _) in heard {
        if last.is_none_or(|l| frame > l + 64) {
            out.push(frame - 1);
        }
        last = Some(frame);
    }
    out
}

/// The click onsets on samples of at least `threshold`: the frame before the first such sample after
/// at least 100 ms below it (a blip lasts 30 ms; its decaying tail dips under the threshold between
/// its zero crossings, which must not start a new onset; beats are 500 ms apart).
fn onsets_above(heard: &[(u64, f32)], threshold: f32, rate: u32) -> Vec<u64> {
    let gap = u64::from(rate) / 10;
    let mut out = Vec::new();
    let mut last: Option<u64> = None;
    for &(frame, v) in heard {
        if v.abs() < threshold {
            continue;
        }
        if last.is_none_or(|l| frame > l + gap) {
            out.push(frame - 1);
        }
        last = Some(frame);
    }
    out
}

/// The deadline of every running Clock after the Start, in order.
fn clocks(sent: &[super::loop_trace_tests::Sent]) -> Vec<u64> {
    let mut running = false;
    let mut out = Vec::new();
    for s in sent {
        match s.message {
            Message::Start => running = true,
            Message::Stop => running = false,
            Message::Clock if running => out.push(s.deadline),
            _ => {}
        }
    }
    out
}

fn run(pdc: bool, block: usize, compensation: u64) -> (Vec<u64>, Vec<u64>) {
    let config = PortConfig { transport: true, clock: true, ..PortConfig::default() };
    let script = [(0, Action::Play { from: 0, looped: None })];
    let trace = run_timed(session(pdc), config, &script, 4 * 24_000 + 8_192, compensation, Timing { block, ..Timing::default() });
    (onsets(&trace.heard), clocks(&trace.sent))
}

#[test]
fn the_clock_deadline_of_a_beat_is_its_click() {
    for block in [32usize, 128, 512] {
        let (clicks, clocks) = run(true, block, A);
        assert!(clicks.len() >= 4 && clocks.len() > 3 * 24, "block {block}: clicks {clicks:?}, {} clocks", clocks.len());
        for (b, &click) in clicks.iter().take(4).enumerate() {
            let deadline = clocks[24 * b];
            let presented = host_of(click);
            assert!(
                deadline.abs_diff(presented) <= FRAME_NS,
                "block {block} beat {b}: clock {deadline} ns, click presented {presented} ns (frame {click}): {} ns apart",
                deadline.abs_diff(presented)
            );
        }
    }
}

/// Compensation off with a latent master insert (`M` = 960): the plan's device latency is 0, so
/// the Clock's deadline is the beat's render presentation, while the click follows the master
/// chain and is presented `M` later (ADR 0073 rule 3.9; the master insert delays all of Main). The
/// gap is the record's ruling (ADR 0073 section 5, the ADR 0043 bullet: "At zero port delay the
/// clock precedes the click by `M`. No universal coincidence is promised in that mode."). Fails
/// before rule 3.9: the click
/// then sits on the clock, `M` before the music it counts.
#[test]
fn compensation_off_the_clock_does_not_follow_the_master_chain() {
    let mut s = session(false);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    let config = PortConfig { transport: true, clock: true, ..PortConfig::default() };
    let script = [(0, Action::Play { from: 0, looped: None })];
    let trace = run_timed(s, config, &script, 4 * 24_000 + 8_192, 0, Timing::default());
    let (clicks, clocks) = (onsets(&trace.heard), clocks(&trace.sent));
    assert!(clicks.len() >= 4, "{clicks:?}");
    for (b, &click) in clicks.iter().take(4).enumerate() {
        let gap = host_of(click) as i64 - clocks[24 * b] as i64;
        let m = (A * 62_500).div_ceil(3) as i64;
        assert!((gap - m).abs() <= FRAME_NS as i64, "beat {b}: the click {gap} ns after the clock, M is {m} ns");
    }
}

/// The same tie on a device at another rate than the session (44.1 and 96 kHz under 48 kHz) and
/// with a reported output latency (a 7.2 ms presentation offset on the device's line): each beat's
/// first Clock deadline is within one device frame of its click's presentation, A = 960 session
/// samples. The offset moves the click and the deadline alike (both read the one presentation
/// map); the converted rate checks that the sender's A (session samples) and the click line's A
/// (session samples, rendered and converted) agree in host time. Controls: as the 48 kHz test.
#[test]
fn the_clock_deadline_of_a_beat_is_its_click_at_converted_rates_and_with_output_latency() {
    for line in [
        Line { rate: 44_100, ..Line::default() },
        Line { rate: 96_000, ..Line::default() },
        Line { rate: 48_000, offset_ns: 7_200_000, ..Line::default() },
        Line { rate: 44_100, offset_ns: 7_200_000, ..Line::default() },
    ] {
        let config = PortConfig { transport: true, clock: true, ..PortConfig::default() };
        let script = [(0, Action::Play { from: 0, looped: None })];
        let frames = (4 * 24_000 + 8_192) * u64::from(line.rate) / 48_000;
        let trace = run_timed(session(true), config, &script, frames, A, Timing { block: 128, line, ..Timing::default() });
        // At a converted rate no threshold is read: each click's render frame is recovered from the
        // converted output (the 48 kHz run's waveform read through the same band-limited reader,
        // `click_matrix_tests::crossing`), and its presentation crossing calculated from it.
        let converted = line.rate != 48_000;
        let clicks: Vec<f64> = if converted {
            let reference = run_timed(session(true), config, &script, 4 * 24_000 + 8_192, A, Timing { block: 128, ..Timing::default() });
            let at48 = onsets(&reference.heard);
            let dense: std::collections::HashMap<u64, f32> = trace.heard.iter().copied().collect();
            let rough = onsets_above(&trace.heard, 0.02, line.rate);
            let waves = super::click_matrix_tests::waveforms(&reference.heard, &at48);
            waves
                .iter()
                .zip(&rough)
                .map(|(w, &r)| {
                    let (o, diff) = super::click_matrix_tests::crossing(&dense, w, line.rate, (r as i64 * 48_000).div_euclid(i64::from(line.rate)));
                    assert!(diff <= super::click_matrix_tests::SAME, "{line:?}: no render frame reproduces the click (best {o}, {diff})");
                    o as f64 * f64::from(line.rate) / 48_000.0
                })
                .collect()
        } else {
            onsets(&trace.heard).into_iter().map(|f| f as f64).collect()
        };
        let clocks = clocks(&trace.sent);
        let frame_ns = 1_000_000_000u64.div_ceil(u64::from(line.rate));
        assert!(clicks.len() >= 4 && clocks.len() > 3 * 24, "{line:?}: clicks {clicks:?}, {} clocks", clocks.len());
        for (b, &click) in clicks.iter().take(4).enumerate() {
            let (deadline, presented) = (clocks[24 * b], line.host_at(click).round() as u64);
            assert!(
                deadline.abs_diff(presented) <= frame_ns,
                "{line:?} beat {b}: clock {deadline} ns, click {presented} ns, {} ns apart",
                deadline.abs_diff(presented)
            );
        }
    }
}
