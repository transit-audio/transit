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
use super::loop_trace_tests::{Action, Timing, host_of, run_timed};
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
