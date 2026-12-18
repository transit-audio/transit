//! Written automation behind latency (ADR 0058, amendment 2026-12-10, #614), installment A1: a hand
//! move's snapshot names the lanes a write pass is writing, and the mix reports, at the first sample
//! it renders under that snapshot, each named lane's read position there (P.8). A point written at
//! the report lands on the audio the move acted on.
//!
//! - P.14.10 (the mix's parts): the stamp of a move behind `Δ_f` = 1,536 adopted three blocks after
//!   the interface sampled the position, at every block size; after a wrap, the previous lap's end;
//!   a VCA ride at offset 0, which replays exactly on a member with no latency and later by the
//!   offset on a latent one; stopped, nothing; a snapshot replaced before it rendered, nothing.
//! - The maintainer's gate (P.17) for written automation: a fader move written during playback
//!   through a latent path, then played back and bounced, lands on the same audio at block sizes 1,
//!   32, 97, 512 and 1024 and latencies 0, 37, 600 and 1,500.
//!
//! Expected positions are computed here from the fixtures' known latencies and render positions,
//! never read from the code under test. The ring's capacity and the dropped count are unit tests
//! (`write_stamp_tests.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/latent_automation.rs"]
mod fixture;

use fixture::*;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use transit_mix::{Adoption, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, SlotGen, StampKind, StampLane, WriteStamp, WriteStamps};
use transit_model::{AutoParam, AutomationMode, ChannelFormat, Session, TrackId, TrackKind};
use transit_time::Range;

/// The maintainer's block sizes (P.17).
const GATE_BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];
/// No latency, a small odd one, one larger than a block (1, 32, 97 and 512), one larger than the
/// largest block.
const GATE_LATENCIES: [usize; 4] = [0, 37, 600, 1_500];
/// The record's block sizes (P.14).
const RECORD_BLOCKS: [usize; 7] = [1, 7, 64, 100, 256, 1024, 2048];

/// The range played: it starts past timeline 0 (reads behind the latency reach before it).
const START: i64 = 2_000;
const LEN: usize = 8_192;

/// Audio with no zero sample, so the first sample a gain change touches always differs.
fn nonzero(len: usize) -> Vec<f32> {
    (0..len).map(|i| (((i * 17 + 5) % 127) as f32 - 63.5) / 1024.0).collect()
}

/// A stereo track of nonzero audio behind a pure delay of `latency` (none at 0), reading.
fn scene(latency: usize) -> (Session, TrackId) {
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &nonzero(40_000));
    if latency > 0 {
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(delay(latency));
    }
    (s, t)
}

/// `s` as a write pass step's snapshot: `lanes` of `t` named under step `serial`.
fn naming(s: &Session, serial: u64, t: TrackId, lanes: &[AutoParam]) -> Session {
    let mut s = s.clone();
    s.write_serial = serial;
    s.track_mut(t).unwrap().mixer.writing = lanes.to_vec();
    s
}

/// Recompiles `s` and adopts it between blocks (a hand move's snapshot).
fn republish(mix: &mut MixEngine, compiler: &mut PlanCompiler, s: &Session, shared: &Arc<AtomicUsize>, generation: u64) {
    let mut make = |spec: &InstanceSpec, _: SlotGen| instance(s, spec, shared);
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(generation), &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
}

fn drain(rx: &mut WriteStamps) -> Vec<WriteStamp> {
    let mut v = Vec::new();
    rx.drain(&mut v);
    v
}

/// A live pass: `before` adopted and run in at the range start, played from `START` in blocks of
/// `block`; at the first block boundary at or after `START + move_after`, `after` (the hand move's
/// snapshot) is adopted. Returns the main mix aligned by the mix's latency (index 0 is `START`), the
/// render position where the move was adopted, and every stamp reported.
fn pass(before: &Session, after: &Session, block: usize, move_after: i64) -> (Vec<Vec<f32>>, i64, Vec<WriteStamp>) {
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, mut compiler) = engine(before, block, &shared);
    let mut rx = mix.write_stamps();
    run_in(&mut mix, START, 2);
    let mut stamps = drain(&mut rx);
    assert!(stamps.is_empty(), "stopped, nothing is reported: {stamps:?}");
    let mut aligned = vec![vec![0.0f32; LEN]; 2];
    let mut out = vec![vec![0.0f32; block]; 2];
    let (mut pos, mut moved) = (START, None);
    loop {
        if moved.is_none() && pos >= START + move_after {
            republish(&mut mix, &mut compiler, after, &shared, 2);
            moved = Some(pos);
        }
        mix.render_active(pos, block, &mut out);
        stamps.extend(drain(&mut rx));
        let latency = mix.latency as i64;
        for i in 0..block {
            if let Ok(at) = usize::try_from(pos + i as i64 - latency - START)
                && at < LEN
            {
                for (a, c) in aligned.iter_mut().zip(&out) {
                    a[at] = c[i];
                }
            }
        }
        pos += block as i64;
        if pos - latency >= START + LEN as i64 {
            break;
        }
    }
    (aligned, moved.unwrap(), stamps)
}

fn first_index(a: &[Vec<f32>], b: &[Vec<f32>]) -> Option<usize> {
    first_difference(a, b).map(|(_, i, ..)| i)
}

/// The maintainer's gate for written automation (P.17), and P.14.10's replay: a fader move from 0 to
/// -12 dB made during playback through a delay of `latency`, adopted at the first block boundary
/// 4,000 samples into the range, is stamped at that render position less the latency (the fader
/// stage's `Δ_f`, the track taking no bus input); live, the move first touches the audio from the
/// stamp; the point written there (a step from 0 dB just before it to -12 dB at it) first touches
/// the same audio when played back at the same block size and when bounced, and playback and the
/// bounce of the written lane are sample-identical.
///
/// Fails on the base: no stamp is reported (the engine has no ring), and with a stamp at the render
/// position the written step touches the audio `latency` samples later than the live move did.
/// Negative control: in `StampWriter::report`, report with `delta` 0 for every track (the stamp
/// becomes the render position): every latency but 0 fails the stamp and the onset checks.
#[test]
fn a_fader_move_written_through_a_latent_path_replays_and_bounces_on_the_audio_it_moved() {
    for latency in GATE_LATENCIES {
        let (s, t) = scene(latency);
        let before = naming(&s, 1, t, &[AutoParam::Volume]);
        let mut moved_s = naming(&s, 2, t, &[AutoParam::Volume]);
        moved_s.track_mut(t).unwrap().mixer.volume_db = -12.0;
        let shared = Arc::new(AtomicUsize::new(0));
        let still = live(&s, Range::new(START, START + LEN as i64), 1024, &shared);
        for block in GATE_BLOCKS {
            let ctx = format!("latency {latency}, block {block}");
            let (played, at_render, stamps) = pass(&before, &moved_s, block, 4_000);
            let ours: Vec<&WriteStamp> = stamps.iter().filter(|x| x.serial == 2 && x.kind == StampKind::Applied).collect();
            assert_eq!(ours.len(), 1, "{ctx}: one report for the move: {stamps:?}");
            let x = ours[0];
            assert_eq!((x.track, x.lane), (t, StampLane::Volume), "{ctx}");
            assert_eq!(x.at, at_render - latency as i64, "{ctx}: the stamp is the fader stage's read position at the first sample under the move");
            let onset = usize::try_from(x.at - START).unwrap();
            assert_eq!(first_index(&played, &still), Some(onset), "{ctx}: live, the move first touches the audio from the stamp");
            // The written point, played back and bounced.
            let mut written = s.clone();
            written.track_mut(t).unwrap().automation.push(lane(AutoParam::Volume, &[(x.at - 1, 0.0), (x.at, -12.0)]));
            let range = Range::new(START, START + LEN as i64);
            let back = live(&written, range, block, &shared);
            let bounce = offline(&written, range, block, &shared);
            assert_eq!(first_difference(&back, &bounce), None, "{ctx}: playback of the written lane equals its bounce");
            assert_eq!(first_index(&back, &still), Some(onset), "{ctx}: the written point first touches the audio the move touched");
            assert_eq!(first_difference(&back, &offline(&written, range, 1024, &shared)), None, "{ctx}: playback equals the bounce at 1,024");
        }
    }
}

/// P.14.10: a scripted move behind `Δ_f` = 1,536, published so that its snapshot is adopted three
/// blocks after the interface sampled the position, is stamped at the read position of the first
/// sample under it (not where the interface sampled), at every block size of the record.
///
/// Fails on the base: no report. Negative control: in `MixEngine::adopt_plan`, do not call
/// `adopted` (no report at all); or report at the block after the first (stamp one block late).
#[test]
fn a_move_adopted_three_blocks_after_the_interface_sampled_is_stamped_at_its_first_sample() {
    let (s, t) = scene(1_536);
    let before = naming(&s, 1, t, &[AutoParam::Volume, AutoParam::Mute]);
    let mut moved = naming(&s, 2, t, &[AutoParam::Volume, AutoParam::Mute]);
    moved.track_mut(t).unwrap().mixer.volume_db = -6.0;
    for block in RECORD_BLOCKS {
        let sampled = START + 512;
        // The interface sampled the position at the block starting at `sampled` or after it; the
        // snapshot is adopted three blocks later.
        let b = block as i64;
        let first = START + (512 + b - 1) / b * b;
        let (_, at_render, stamps) = pass(&before, &moved, block, first - START + 3 * block as i64);
        assert_eq!(at_render, first + 3 * block as i64, "block {block}: adopted three blocks after the sample");
        let ours: Vec<&WriteStamp> = stamps.iter().filter(|x| x.serial == 2 && x.kind == StampKind::Applied).collect();
        assert_eq!(ours.iter().map(|x| x.lane).collect::<Vec<_>>(), vec![StampLane::Volume, StampLane::Mute], "block {block}: {stamps:?}");
        for x in ours {
            assert_eq!(x.at, at_render - 1_536, "block {block}: the read position of the first sample under the move");
            assert_ne!(x.at, sampled - 1_536, "block {block}: not where the interface sampled");
        }
    }
}

/// P.8's example and P.14.10: loop `[48,000, 96,000)`, fader offset 1,536, a move first applied at
/// render position 48,100 just after a wrap: the report is 94,564, the end of the previous lap (the
/// audio the move acted on came from there).
///
/// Fails on the base: no report. Negative control: in `StampWriter::report`, stamp `pos - delta`
/// (ignore the history): the report is 46,564.
#[test]
fn just_after_a_wrap_a_move_is_stamped_at_the_previous_laps_end() {
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &nonzero(100_000));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(delay(1_536));
    let before = naming(&s, 1, t, &[AutoParam::Volume]);
    let mut moved = naming(&s, 2, t, &[AutoParam::Volume]);
    moved.track_mut(t).unwrap().mixer.volume_db = -6.0;
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, mut compiler) = engine(&before, 100, &shared);
    let mut rx = mix.write_stamps();
    run_in(&mut mix, 90_000, 2);
    let mut out = vec![vec![0.0f32; 100]; 2];
    // The lap's last 6,000 samples, the wrap to 48,000, then 100 samples of the new lap.
    for pos in (90_000..96_000).step_by(100).chain([48_000]) {
        mix.render_active(pos, 100, &mut out);
    }
    republish(&mut mix, &mut compiler, &moved, &shared, 2);
    mix.render_active(48_100, 100, &mut out);
    let stamps = drain(&mut rx);
    let ours: Vec<i64> = stamps.iter().filter(|x| x.serial == 2 && x.kind == StampKind::Applied).map(|x| x.at).collect();
    assert_eq!(ours, vec![94_564], "{stamps:?}");
}

/// P.9 and P.14.10: a VCA ride is stamped at offset 0 (the render position where it took effect),
/// whatever its members' latencies. Written there, it replays exactly on a member with no latency
/// and 4,800 samples later on a member with offset 4,800 (limit L5): live, the move acted on the
/// latent member's audio from 4,800 before the stamp; played back, the point acts on its audio from
/// the stamp.
///
/// Fails on the base: no report. Negative control: in `StampWriter::report`, give a VCA the fader
/// offset of its first member (the stamp is 4,800 early).
#[test]
fn a_vca_ride_is_stamped_at_offset_zero_and_replays_later_on_a_latent_member() {
    const BLOCK: usize = 64;
    let range = Range::new(START, START + LEN as i64);
    let shared = Arc::new(AtomicUsize::new(0));
    for latency in [0usize, 4_800] {
        let (mut s, t) = scene(latency);
        let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
        s.track_mut(t).unwrap().mixer.vca = Some(v.0);
        let before = naming(&s, 1, v, &[AutoParam::Volume]);
        let mut moved = naming(&s, 2, v, &[AutoParam::Volume]);
        moved.track_mut(v).unwrap().mixer.volume_db = -12.0;
        // Late enough that the latent member's audio under the move is inside the range.
        let (played, at_render, stamps) = pass(&before, &moved, BLOCK, 6_000);
        let ours: Vec<&WriteStamp> = stamps.iter().filter(|x| x.serial == 2 && x.kind == StampKind::Applied).collect();
        assert_eq!(ours.len(), 1, "latency {latency}: {stamps:?}");
        assert_eq!((ours[0].track, ours[0].at), (v, at_render), "latency {latency}: offset 0");
        let mut written = s.clone();
        written.track_mut(v).unwrap().automation.push(lane(AutoParam::Volume, &[(at_render - 1, 0.0), (at_render, -12.0)]));
        let still = live(&s, range, BLOCK, &shared);
        let back = live(&written, range, BLOCK, &shared);
        let live_onset = first_index(&played, &still).map(|i| i as i64 + START);
        let back_onset = first_index(&back, &still).map(|i| i as i64 + START);
        assert_eq!(live_onset, Some(at_render - latency as i64), "latency {latency}: live, the move acted on the member's audio from Δ before");
        assert_eq!(back_onset, Some(at_render), "latency {latency}: played back, the point acts on the audio from the stamp");
    }
}

/// P.8: stopped, nothing is reported; a snapshot replaced before it rendered a sample reports
/// nothing (its value never took effect), and the snapshot that replaced it reports once.
///
/// Negative control: in `StampWriter::report`, drop the `stopped` return (the stopped block reports).
#[test]
fn stopped_or_replaced_before_a_sample_nothing_is_reported() {
    let (s, t) = scene(600);
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), 64, &shared);
    let mut rx = mix.write_stamps();
    let mut out = vec![vec![0.0f32; 64]; 2];
    mix.monitor_only = true;
    republish(&mut mix, &mut compiler, &naming(&s, 1, t, &[AutoParam::Volume]), &shared, 2);
    mix.render_active(10_000, 64, &mut out);
    assert!(drain(&mut rx).is_empty(), "stopped");
    mix.monitor_only = false;
    mix.render_active(10_000, 64, &mut out);
    assert!(drain(&mut rx).is_empty(), "the stopped block took the report: nothing later");
    republish(&mut mix, &mut compiler, &naming(&s, 2, t, &[AutoParam::Volume]), &shared, 3);
    republish(&mut mix, &mut compiler, &naming(&s, 3, t, &[AutoParam::Volume]), &shared, 4);
    mix.render_active(10_064, 64, &mut out);
    mix.render_active(10_128, 64, &mut out);
    let got: Vec<(u64, i64)> = drain(&mut rx).iter().filter(|x| x.kind == StampKind::Applied).map(|x| (x.serial, x.at)).collect();
    assert_eq!(got, vec![(3, 10_064 - 600)], "only the snapshot that rendered, once");
}

/// Review of A1 (holds closed at real reads, the lead-in flagged by the mix): a Volume lane named
/// behind `Δ_f` reports, at the first sample under its step, a read before the first sample played
/// since Play, flagged lead-in; where a Locate reaches its stage, the last read before it (End) and
/// the first after (Start); at Stop, the last read of the last playing block (End) and then Stopped
/// with the step in force. At every block size of the record, with offsets 0 and 1,536.
///
/// Negative control: in `StampWriter::lanes`, skip the End and Start pair (a jump reports nothing).
#[test]
fn a_locate_and_a_stop_report_where_a_latent_stage_read_last() {
    for latency in [0usize, 1_536] {
        for block in RECORD_BLOCKS {
            let ctx = format!("latency {latency}, block {block}");
            let (s, t) = scene(latency);
            let shared = Arc::new(AtomicUsize::new(0));
            let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), block, &shared);
            let mut rx = mix.write_stamps();
            run_in(&mut mix, 10_000, 2);
            republish(&mut mix, &mut compiler, &naming(&s, 5, t, &[AutoParam::Volume]), &shared, 2);
            let mut out = vec![vec![0.0f32; block]; 2];
            let b = block as i64;
            let mut pos = 10_000;
            while pos < 20_000 {
                mix.render_active(pos, block, &mut out);
                pos += b;
            }
            let located = pos;
            pos = 30_000;
            let mut played = 0;
            while played < 3_000 {
                mix.render_active(pos, block, &mut out);
                pos += b;
                played += b;
            }
            mix.monitor_only = true;
            mix.render_active(pos, block, &mut out);
            mix.render_active(pos, block, &mut out);
            let got: Vec<(StampKind, i64, bool, u64)> = drain(&mut rx).iter().map(|x| (x.kind, x.at, x.lead_in, x.serial)).collect();
            let l = latency as i64;
            let mut want = vec![(StampKind::Applied, 10_000 - l, l > 0, 5)];
            if l > 0 {
                // The stage's first read of played audio (review 3, C4).
                want.push((StampKind::Start, 10_000, false, 5));
            }
            want.extend([(StampKind::End, located - 1, false, 5), (StampKind::Start, 30_000, false, 5)]);
            want.push((StampKind::End, 30_000 + played - 1 - l, false, 5));
            want.push((StampKind::Stopped, 0, false, 5));
            assert_eq!(got, want, "{ctx}");
        }
    }
}

/// Review 3, C4: a vocal behind a latent EQ in Write with the fader still: the pass's first step is
/// published a couple of blocks after Play, so behind a latency longer than that its only Applied
/// report is a lead-in read; the mix then reports the stage's first read of played audio (render
/// ordinal 0, the Play position) as Start, and at Stop the last read as End. At buffers 64, 256 and
/// 1024 and latencies 0, 1,536 and 3,072.
///
/// Negative control: in `StampWriter::lanes`, skip the crossing report.
#[test]
fn a_still_latent_lane_reports_its_first_read_of_played_audio() {
    const PLAY: i64 = 96_000;
    for block in [64usize, 256, 1024] {
        for latency in [0usize, 1_536, 3_072] {
            let ctx = format!("latency {latency}, block {block}");
            let (s, t) = scene(latency);
            let shared = Arc::new(AtomicUsize::new(0));
            let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), block, &shared);
            let mut rx = mix.write_stamps();
            run_in(&mut mix, PLAY, 2);
            let mut out = vec![vec![0.0f32; block]; 2];
            let b = block as i64;
            let mut pos = PLAY;
            // Two blocks play before the first step's snapshot is adopted.
            for _ in 0..2 {
                mix.render_active(pos, block, &mut out);
                pos += b;
            }
            let named = pos - PLAY;
            republish(&mut mix, &mut compiler, &naming(&s, 7, t, &[AutoParam::Volume]), &shared, 2);
            while pos < PLAY + 20_000 {
                mix.render_active(pos, block, &mut out);
                pos += b;
            }
            mix.monitor_only = true;
            mix.render_active(pos, block, &mut out);
            let got: Vec<(StampKind, i64, bool)> = drain(&mut rx).iter().map(|x| (x.kind, x.at, x.lead_in)).collect();
            let l = latency as i64;
            let mut want = vec![(StampKind::Applied, PLAY + named - l, named < l)];
            if named < l {
                want.push((StampKind::Start, PLAY, false));
            }
            want.push((StampKind::End, pos - 1 - l, false));
            want.push((StampKind::Stopped, 0, false));
            assert_eq!(got, want, "{ctx}");
        }
    }
}

/// `before` with `t`'s Volume at `db`, named under step `serial`.
fn at_db(s: &Session, serial: u64, t: TrackId, db: f32) -> Session {
    let mut x = naming(s, serial, t, &[AutoParam::Volume]);
    x.track_mut(t).unwrap().mixer.volume_db = db;
    x
}

/// Review 3, the hard step: a 6 dB first move glides over 20 ms (decision 7). The mix reports the
/// glide's start (the move's Applied report, 6.02 dB above the new target: the old value) and where
/// it lands (GlideEnd, 959 samples on). Written there, the lane holds the old value up to the move
/// and reaches the new one where the glide landed: played back, it equals the live render bit for bit
/// outside the glide (to 1e-6), and inside it differs only by the shape: the lane interpolates in
/// dB, the hand glide in gain, at most 4.3 % of the signal for a 6 dB move (the gain-linear and
/// dB-linear curves between 1 and 10^(-6/20)). Behind 1,536 samples, at the maintainer's block sizes.
///
/// Negative control: in `StampWriter::lanes`, report no GlideEnd.
#[test]
fn a_moves_glide_is_reported_at_both_ends_and_replays_as_it_was_heard() {
    const L: i64 = 1_536;
    let (s, t) = scene(L as usize);
    let range = Range::new(START, START + LEN as i64);
    let shared = Arc::new(AtomicUsize::new(0));
    let still = live(&s, range, 1024, &shared);
    for block in GATE_BLOCKS {
        let (played, at_render, stamps) = pass(&naming(&s, 1, t, &[AutoParam::Volume]), &at_db(&s, 2, t, -6.0), block, 4_000);
        let ours: Vec<&WriteStamp> = stamps.iter().filter(|x| x.serial == 2).collect();
        let kinds: Vec<StampKind> = ours.iter().map(|x| x.kind).collect();
        assert_eq!(kinds, vec![StampKind::Applied, StampKind::GlideEnd], "block {block}: {ours:?}");
        let (y, g) = (ours[0].at, ours[1].at);
        assert_eq!(y, at_render - L, "block {block}");
        assert_eq!(g, y + 959, "block {block}: the glide lands on its 960th sample");
        assert!((f64::from(ours[0].glide_db) - 6.0).abs() < 1e-4, "block {block}: the glide starts at the old value: {}", ours[0].glide_db);
        let mut written = s.clone();
        written.track_mut(t).unwrap().automation.push(lane(AutoParam::Volume, &[(y, -6.0 + ours[0].glide_db), (g, -6.0)]));
        let back = live(&written, range, block, &shared);
        for (c, (p, q)) in played.iter().zip(&back).enumerate() {
            for (i, (&a, &b)) in p.iter().zip(q).enumerate() {
                let x = START + i as i64;
                let bound = if (y..=g).contains(&x) { 0.043 * f64::from(still[c][i].abs()) + 1e-6 } else { 1e-6 };
                assert!(f64::from((a - b).abs()) <= bound, "block {block}, channel {c}, {x}: live {a}, written {b}");
            }
        }
    }
}

/// The hard step's edges: moves faster than the glide (each new move's report says where the glide
/// stood, and only the last move's glide lands: no stale end), and a glide a loop wrap interrupts
/// (End says where it stood, Start where it goes on, GlideEnd lands after the wrap). One GlideEnd
/// per completed glide: the reports are bounded by the moves, not by the blocks.
///
/// Negative control: in `Glide::db`, report 0 (the End and Start lose where the glide stood).
#[test]
fn a_glide_interrupted_by_a_move_or_a_wrap_reports_where_it_stood() {
    let (s, t) = scene(0);
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, mut compiler) = engine(&naming(&s, 1, t, &[AutoParam::Volume]), 32, &shared);
    let mut rx = mix.write_stamps();
    run_in(&mut mix, START, 2);
    let mut out = vec![vec![0.0f32; 32]; 2];
    let mut pos = START;
    let mut play = |mix: &mut MixEngine, pos: &mut i64, n: i64| {
        for _ in 0..n / 32 {
            mix.render_active(*pos, 32, &mut out);
            *pos += 32;
        }
    };
    play(&mut mix, &mut pos, 2_016);
    let y1 = pos;
    republish(&mut mix, &mut compiler, &at_db(&s, 2, t, -6.0), &shared, 2);
    play(&mut mix, &mut pos, 480);
    let y2 = pos;
    republish(&mut mix, &mut compiler, &at_db(&s, 3, t, -12.0), &shared, 3);
    play(&mut mix, &mut pos, 480);
    let wrap = pos;
    pos = 50_000;
    play(&mut mix, &mut pos, 2_048);
    let got = drain(&mut rx);
    let at =
        |kind: StampKind, serial: u64| got.iter().filter(|x| x.kind == kind && x.serial == serial).map(|x| (x.at, x.glide_db)).collect::<Vec<_>>();
    assert_eq!(at(StampKind::GlideEnd, 2), vec![], "the first move's glide never lands: no stale end");
    let a2 = at(StampKind::Applied, 3);
    assert_eq!(a2.len(), 1);
    let (h, t3) = (1.0 + (10f64.powf(-0.3) - 1.0) * 480.0 / 960.0, 10f64.powf(-0.6));
    assert_eq!(a2[0].0, y2);
    assert!((f64::from(a2[0].1) - 20.0 * (h / t3).log10()).abs() < 1e-3, "the second move starts where the first glide stood: {a2:?}");
    let end = at(StampKind::End, 3);
    let start = at(StampKind::Start, 3);
    assert_eq!(end.len(), 1);
    assert_eq!(end[0].0, wrap - 1);
    assert!(end[0].1 > 0.0 && end[0].1 < a2[0].1, "End says where the glide stood: {end:?}");
    assert_eq!(start[0].0, 50_000);
    assert!(start[0].1 > 0.0 && start[0].1 < end[0].1, "Start says where the glide goes on, one sample further: {start:?}");
    assert_eq!(at(StampKind::GlideEnd, 3), vec![(50_000 + 959 - 480, 0.0)], "the glide lands after the wrap");
    assert_eq!(got.iter().filter(|x| x.kind == StampKind::GlideEnd).count(), 1, "one report per completed glide");
    let _ = y1;
}

/// ADR 0072 section 4.2 with ADR 0058 P.8 ("the mix reports the lane's first read of played audio
/// (render ordinal 0; with H2, the floor's ordinal)"): a pass whose floor is the heard position's
/// ordinal `F` (here 3,000: the pass began after Play, behind the output) names a still Volume lane
/// on a track behind `latency`. Every report whose source ordinal lies below `F` is flagged (not
/// written), and the stage's read at ordinal `F` (the place the pass began) is reported as Start,
/// so the hold begins there; at Stop the last read is End. A floor of 0 is A1's crossing exactly.
/// At buffers 64, 256 and 1024 and latencies 0, 1,536 and 3,072.
///
/// Negative control: in `StampWriter::lanes`, cross at ordinal 0 (A1's crossing, the render floor):
/// no Start at `PLAY + F`, and the flags compare with 0.
#[test]
fn a_still_lane_reports_its_first_read_at_the_pass_floor() {
    const PLAY: i64 = 96_000;
    for floor in [0i64, 3_000] {
        for block in [64usize, 256, 1024] {
            for latency in [0usize, 1_536, 3_072] {
                let ctx = format!("floor {floor}, latency {latency}, block {block}");
                let (s, t) = scene(latency);
                let shared = Arc::new(AtomicUsize::new(0));
                let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), block, &shared);
                let mut rx = mix.write_stamps();
                run_in(&mut mix, PLAY, 2);
                let mut out = vec![vec![0.0f32; block]; 2];
                let b = block as i64;
                let mut pos = PLAY;
                for _ in 0..2 {
                    mix.render_active(pos, block, &mut out);
                    pos += b;
                }
                let named = pos - PLAY;
                let mut step = naming(&s, 7, t, &[AutoParam::Volume]);
                step.write_floor = floor;
                republish(&mut mix, &mut compiler, &step, &shared, 2);
                while pos < PLAY + 20_000 {
                    mix.render_active(pos, block, &mut out);
                    pos += b;
                }
                mix.monitor_only = true;
                mix.render_active(pos, block, &mut out);
                let got: Vec<(StampKind, i64, bool)> = drain(&mut rx).iter().map(|x| (x.kind, x.at, x.lead_in)).collect();
                let l = latency as i64;
                let below = named - l < floor;
                let mut want = vec![(StampKind::Applied, PLAY + named - l, below)];
                if below {
                    want.push((StampKind::Start, PLAY + floor, false));
                }
                want.push((StampKind::End, pos - 1 - l, false));
                want.push((StampKind::Stopped, 0, false));
                assert_eq!(got, want, "{ctx}");
            }
        }
    }
}

/// The grab rule (ADR 0058 P.8 and P.11 as amended 2026-12-13; review N2 of #788): a lane ramping
/// -48 dB over two bars at 120 BPM (12 dB/s) on a track behind 1,536 samples, in Touch. The UI
/// grabs the fader with the value it showed at the heard playhead, 5,568 samples (116 ms) before
/// the stage's read when the UI sampled it, and the snapshot is adopted three blocks after that
/// (delayed adoption). The mix takes the grab's origin from the Volume in force at the stage where
/// the snapshot takes effect and reports it (Took, at the stage's read there), and applies the
/// displacement from it. With zero displacement the gain does not step at the takeover: the output
/// against the same render reading the lane is 0 dB there and then falls behind the lane by its
/// slope only (the hold keeps the value taken over); with a displacement of -0.5 dB the hold lands
/// 0.5 dB below that. At blocks 64, 256 and 1024.
///
/// Negative control: in `fader::grabbed`, return `None` (the held static volume is the value shown
/// at the heard playhead): the output steps by about 1.4 dB plus three blocks of slope.
#[test]
fn a_grab_takes_its_origin_where_the_stage_takes_the_control_over() {
    const LATENCY: usize = 1_536;
    const PLAY: i64 = 2_000;
    let lane_at = |x: i64| -48.0 * x as f64 / 192_000.0;
    for block in [64usize, 256, 1024] {
        for d in [0.0f32, -0.5] {
            let ctx = format!("block {block}, displacement {d}");
            let (mut s, t) = scene(LATENCY);
            s.track_mut(t).unwrap().automation.push(lane(AutoParam::Volume, &[(0, 0.0), (192_000, -48.0)]));
            let render = |touch: bool| {
                let mut s = s.clone();
                s.track_mut(t).unwrap().mixer.automation_mode = if touch { AutomationMode::Touch } else { AutomationMode::Read };
                let shared = Arc::new(AtomicUsize::new(0));
                let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), block, &shared);
                let mut rx = mix.write_stamps();
                run_in(&mut mix, PLAY, 2);
                let mut out = vec![vec![0.0f32; block]; 2];
                let mut left = Vec::new();
                let b = block as i64;
                let mut pos = PLAY;
                // The UI samples the heard playhead here; the snapshot is adopted three blocks later.
                let sampled = PLAY + 12_000 / b * b;
                let adopt = sampled + 3 * b;
                while pos < PLAY + 20_000 {
                    if touch && pos == adopt {
                        let shown = lane_at(sampled - LATENCY as i64 - 5_568) as f32;
                        let mut step = naming(&s, 7, t, &[AutoParam::Volume]);
                        let m = &mut step.track_mut(t).unwrap().mixer;
                        m.touched = vec![AutoParam::Volume];
                        m.grab = Some(transit_model::Grab { id: 1, shown_db: shown });
                        m.volume_db = shown + d;
                        republish(&mut mix, &mut compiler, &step, &shared, 2);
                    }
                    mix.render_active(pos, block, &mut out);
                    left.extend_from_slice(&out[0]);
                    pos += b;
                }
                (left, drain(&mut rx), adopt)
            };
            let (reading, _, _) = render(false);
            let (grabbed, reports, adopt) = render(true);
            let x0 = adopt - LATENCY as i64;
            let took: Vec<&WriteStamp> = reports.iter().filter(|x| x.kind == StampKind::Took).collect();
            assert_eq!(took.len(), 1, "{ctx}: one takeover reported: {reports:?}");
            assert_eq!((took[0].grab, took[0].at), (1, x0), "{ctx}: at the stage's read where the snapshot took effect");
            assert!(
                (f64::from(took[0].origin_db) - lane_at(x0)).abs() < 1e-4,
                "{ctx}: origin {} is the lane there {}",
                took[0].origin_db,
                lane_at(x0)
            );
            let ratio_db = |n: i64| {
                let i = usize::try_from(n - PLAY).unwrap();
                20.0 * (f64::from(grabbed[i]) / f64::from(reading[i])).abs().log10()
            };
            assert!(ratio_db(adopt).abs() < 0.01, "{ctx}: no step where the stage takes over ({} dB)", ratio_db(adopt));
            for n in [adopt + 1_000, adopt + 2_000, adopt + 4_000] {
                let want = f64::from(d) + 12.0 * (n - adopt) as f64 / 48_000.0;
                assert!((ratio_db(n) - want).abs() < 1e-3, "{ctx}: at {n} the hold is {} dB from the lane, want {want}", ratio_db(n));
            }
        }
    }
}

/// ADR 0058 P.8 (review 3: "a new move before the glide lands starts from where the glide stood"),
/// measured for the A1/H2 integration (the tempo test's 0.1067-quarter error): a fader moved at
/// every block, a new step each block, each move restarting the 20 ms glide (decision 7) before
/// the last one landed. Each Applied report's glide start (its step's value plus `glide_db`) is
/// the gain the stage actually applied on the sample before the report's `at`, to 1e-3 dB: the
/// written ride follows the glide as heard, one report per move, each where its move took effect.
///
/// Negative control: in `StampWriter::lanes`, report an Applied glide at its first sample
/// (`glide.db(0)`) instead of its start (`glide.start_db()`): off by one sample of the glide.
#[test]
fn continuous_moves_report_where_each_glide_starts() {
    const BLOCK: usize = 512;
    let (s, t) = scene(0);
    let shared = Arc::new(AtomicUsize::new(0));
    let range = Range::new(START, START + 12 * BLOCK as i64);
    let still = live(&s, range, BLOCK, &shared);
    let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), BLOCK, &shared);
    let mut rx = mix.write_stamps();
    run_in(&mut mix, START, 2);
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    let mut left = Vec::new();
    let value = |serial: u64| -40.0 + (serial - 1) as f32 * 0.05;
    for b in 0..12u64 {
        republish(&mut mix, &mut compiler, &at_db(&s, b + 1, t, value(b + 1)), &shared, b + 2);
        mix.render_active(START + (b as i64) * BLOCK as i64, BLOCK, &mut out);
        left.extend_from_slice(&out[0]);
    }
    let db_at = |x: i64| {
        let i = usize::try_from(x - START).unwrap();
        20.0 * (f64::from(left[i]) / f64::from(still[0][i])).abs().log10()
    };
    for x in drain(&mut rx).iter().filter(|x| x.kind == StampKind::Applied && x.serial > 1) {
        let reported = f64::from(value(x.serial) + x.glide_db);
        assert!(
            (reported - db_at(x.at - 1)).abs() < 1e-3,
            "serial {}: the reported glide start {reported} is not the gain before {} ({})",
            x.serial,
            x.at,
            db_at(x.at - 1)
        );
    }
}

/// The grab rule on a track with no Volume lane (review of the A1/H2 integration, B1: the common
/// first pass on a fresh track). The fader stands at 0 dB; the UI grabs it (showing 0 dB) and its
/// first drag frame moves it by `d` = -3 dB, both in one snapshot. The origin is what the stage
/// applied before that snapshot, 0 dB, not the snapshot's own static volume: in Touch the stage
/// applies 0 + d = -3 dB (the output, after the glide, is 3 dB below the still render) and Took
/// reports 0; in Latch (the stage reads the lane, none, so it applies the static -3) Took reports
/// 0 as well, so the interface's rebase changes nothing.
/// Negative control: the origin read from the snapshot's static volume (the code before the fix):
/// Touch applies -6 dB and both report -3.
#[test]
fn a_grab_on_a_track_with_no_volume_lane_counts_its_first_frame_once() {
    const BLOCK: usize = 256;
    const PLAY: i64 = 2_000;
    for touch in [true, false] {
        let ctx = if touch { "Touch" } else { "Latch" };
        let (s, t) = scene(0);
        let render = |grab: bool| {
            let mut s = s.clone();
            s.track_mut(t).unwrap().mixer.automation_mode = if touch { AutomationMode::Touch } else { AutomationMode::Latch };
            let shared = Arc::new(AtomicUsize::new(0));
            let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), BLOCK, &shared);
            let mut rx = mix.write_stamps();
            run_in(&mut mix, PLAY, 2);
            let mut out = vec![vec![0.0f32; BLOCK]; 2];
            let mut left = Vec::new();
            let mut pos = PLAY;
            while pos < PLAY + 8_192 {
                if grab && pos == PLAY + 2_048 {
                    let mut step = naming(&s, 7, t, &[AutoParam::Volume]);
                    let m = &mut step.track_mut(t).unwrap().mixer;
                    if touch {
                        m.touched = vec![AutoParam::Volume];
                    }
                    m.grab = Some(transit_model::Grab { id: 1, shown_db: 0.0 });
                    m.volume_db = -3.0;
                    republish(&mut mix, &mut compiler, &step, &shared, 2);
                }
                mix.render_active(pos, BLOCK, &mut out);
                left.extend_from_slice(&out[0]);
                pos += BLOCK as i64;
            }
            (left, drain(&mut rx))
        };
        let (still, _) = render(false);
        let (grabbed, reports) = render(true);
        let took: Vec<&WriteStamp> = reports.iter().filter(|x| x.kind == StampKind::Took).collect();
        assert_eq!(took.len(), 1, "{ctx}: {reports:?}");
        assert!(took[0].origin_db.abs() < 1e-6, "{ctx}: the origin is what the stage applied before the grab, 0 dB: {}", took[0].origin_db);
        let i = 6_000;
        let db = 20.0 * (f64::from(grabbed[i]) / f64::from(still[i])).abs().log10();
        assert!((db + 3.0).abs() < 1e-3, "{ctx}: the stage applies the drag once, -3 dB: {db}");
    }
}

/// The grab rule (ADR 0058 P.11: the origin is the Volume in force at the stage), for a Touch
/// re-grab inside the return ramp (review of the integration, round 2, R2-2): a Volume lane at
/// -20 dB, the fader held at -6 dB and released, so the stage returns from -6 to the lane; about
/// halfway through the return the fader is grabbed again with no displacement. The stage takes
/// over at the ramp's blend there, with no step, and the Took's origin is that blend: whatever
/// value the grab names as shown, the released value or, as the mixer fader and the arrange header
/// send it, the lane at the heard playhead (review round 3: the return's base is the return's own,
/// not the control's).
/// First run on the code before 5c245138 (also its control): "block 64: origin -20 is the blend
/// -12.998541562399065": the origin read from the lane alone, the held parameter's return not
/// seen, so the stage glides to the lane. With the lane as shown, 5c245138 still steps (round 3).
#[test]
fn a_touch_regrab_inside_the_return_ramp_starts_from_the_ramps_blend() {
    const PLAY: i64 = 2_000;
    for (shown, what) in [(-6.0f32, "shown: the released value"), (-20.0, "shown: the lane at the heard playhead, as the interface sends it")] {
        for block in [64usize, 256, 1024] {
            let ctx = format!("block {block}, {what}");
            let (mut s, t) = scene(0);
            s.track_mut(t).unwrap().automation.push(lane(AutoParam::Volume, &[(0, -20.0), (192_000, -20.0)]));
            let b = block as i64;
            let release = PLAY + 4_096 / b * b;
            let regrab = release + 4_800 / b * b;
            let render = |touch: bool| {
                let mut s = s.clone();
                s.track_mut(t).unwrap().mixer.automation_mode = if touch { AutomationMode::Touch } else { AutomationMode::Read };
                let shared = Arc::new(AtomicUsize::new(0));
                let (mut mix, mut compiler) = engine(&naming(&s, 0, t, &[]), block, &shared);
                let mut rx = mix.write_stamps();
                run_in(&mut mix, PLAY, 2);
                let mut out = vec![vec![0.0f32; block]; 2];
                let mut left = Vec::new();
                let mut pos = PLAY;
                while pos < PLAY + 16_384 {
                    if touch && (pos == PLAY || pos == release || pos == regrab) {
                        let mut step = naming(
                            &s,
                            if pos == PLAY {
                                1
                            } else if pos == release {
                                2
                            } else {
                                3
                            },
                            t,
                            &[AutoParam::Volume],
                        );
                        let m = &mut step.track_mut(t).unwrap().mixer;
                        // The grab's first frame: the shown value plus no displacement.
                        m.volume_db = if pos == regrab { shown } else { -6.0 };
                        if pos != release {
                            m.touched = vec![AutoParam::Volume];
                        }
                        if pos == regrab {
                            m.grab = Some(transit_model::Grab { id: 1, shown_db: shown });
                        }
                        republish(
                            &mut mix,
                            &mut compiler,
                            &step,
                            &shared,
                            if pos == PLAY {
                                2
                            } else if pos == release {
                                3
                            } else {
                                4
                            },
                        );
                    }
                    mix.render_active(pos, block, &mut out);
                    left.extend_from_slice(&out[0]);
                    pos += b;
                }
                (left, drain(&mut rx))
            };
            let (reading, _) = render(false);
            let (touched, reports) = render(true);
            let above = |n: i64| {
                let i = usize::try_from(n - PLAY).unwrap();
                20.0 * (f64::from(touched[i]) / f64::from(reading[i])).abs().log10()
            };
            assert!((above(release - 1) - 14.0).abs() < 0.01, "{ctx}: held at -6 dB before the release ({} dB above the lane)", above(release - 1));
            let before = above(regrab - 1);
            assert!(before > 2.0 && before < 12.0, "{ctx}: returning at the re-grab ({before} dB above the lane)");
            // The stage holds the blend from the takeover (past the 20 ms hand glide, decision 7): no
            // jump to the lane.
            for n in [regrab, regrab + 2_000, regrab + 6_000] {
                assert!((above(n) - before).abs() < 0.05, "{ctx}: held at the blend from the takeover: {before} dB, at {n} {} dB", above(n));
            }
            let took: Vec<&WriteStamp> = reports.iter().filter(|x| x.kind == StampKind::Took).collect();
            assert_eq!(took.len(), 1, "{ctx}: one takeover: {reports:?}");
            assert!(
                (f64::from(took[0].origin_db) - (-20.0 + before)).abs() < 0.05,
                "{ctx}: origin {} is the blend {}",
                took[0].origin_db,
                -20.0 + before
            );
        }
    }
}
