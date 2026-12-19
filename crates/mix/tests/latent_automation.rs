//! Automation of a stage behind latency (ADR 0058, amendment 2026-12-10, #614), installment A1: a
//! track's fader stage (Volume, the trim lane, the VCA term) and its Mute lane gate read their lanes
//! at the source position `Δ_f` samples of render ordinal behind (P.4, P.5), live and in a bounce.
//!
//! - The maintainer's gate (P.17): playback and the offline render sample-identical across block
//!   sizes, declared plug-in latencies and parallel routings.
//! - P.14.1 (the fader rows), 3, 6 (the fader), 11 and 12.
//!
//! Expected values come from the lanes' closed forms at source positions the tests compute from the
//! fixtures' known latencies, never from the code under test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/latent_automation.rs"]
mod fixture;

use fixture::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_mix::{Adoption, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, SlotGen};
use transit_model::{AutoParam, AutomationMode, ChannelFormat, Session, TrackId, TrackKind};
use transit_time::Range;

/// The maintainer's block sizes (P.17).
const GATE_BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];
/// No latency, a small odd one, one larger than a block (1, 32, 97 and 512), one larger than the
/// largest block.
const GATE_LATENCIES: [usize; 4] = [0, 37, 600, 1_500];
/// The record's block sizes (P.14).
const RECORD_BLOCKS: [usize; 7] = [1, 7, 64, 100, 256, 1024, 2048];

#[derive(Clone, Copy, Debug)]
enum Routing {
    /// A track straight to the main mix.
    Direct,
    /// A send to an aux, in parallel with the track's dry path to the main mix.
    SendToAux,
    /// Two tracks into one group.
    Group,
    /// The latent plug-in on the aux.
    LatentAux,
}

const ROUTINGS: [Routing; 4] = [Routing::Direct, Routing::SendToAux, Routing::Group, Routing::LatentAux];

/// The gate's range: it starts past timeline 0, so the first reads behind the latency reach lane
/// points before the range (P.13's backward extension).
const START: i64 = 2_000;
const LEN: usize = 8_192;

/// The fader lanes A1 moves, with points inside every latency window, across block edges, a group
/// (two points at one time) and a mute.
fn fader_lanes(s: &mut Session, t: TrackId, shift: i64) {
    let at = |x: i64| START + x + shift;
    let tr = s.track_mut(t).unwrap();
    tr.mixer.automation_mode = AutomationMode::Read;
    tr.automation.push(lane(
        AutoParam::Volume,
        &[
            (0, -3.0),
            (at(-700), -3.0),
            (at(31), 2.5),
            (at(97), -12.0),
            (at(1_023), -12.0),
            (at(2_048), -12.0),
            (at(2_048), 0.0),
            (at(5_000), -30.0),
            (at(6_001), -1.0),
        ],
    ));
    tr.automation.push(lane(trim(), &[(at(1_500), 0.0), (at(2_600), -6.0), (at(4_000), 1.5)]));
    tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (at(-300), 1.0), (at(-100), 0.0), (at(3_000), 1.0), (at(3_513), 0.0), (at(7_001), 1.0)]));
}

/// The gate's scene: `routing` with the latent insert of `latency`, every fader stage carrying lanes,
/// a VCA over the first track.
fn gate_scene(routing: Routing, latency: usize, compensation: bool) -> Session {
    let mut s = session(compensation);
    let len = START as usize + LEN + 4_000;
    let a = audio_track(&mut s, "A", &dense(len, 1));
    fader_lanes(&mut s, a, 0);
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    let v = s.track_mut(vca).unwrap();
    v.mixer.automation_mode = AutomationMode::Read;
    v.automation.push(lane(AutoParam::Volume, &[(START + 400, 0.0), (START + 1_700, -9.0)]));
    s.track_mut(a).unwrap().mixer.vca = Some(vca.0);
    match routing {
        Routing::Direct => s.track_mut(a).unwrap().mixer.inserts[0] = Some(delay(latency)),
        Routing::SendToAux => {
            let b = bus(&mut s, "Send");
            let x = summing(&mut s, TrackKind::Aux, "Aux", b, Vec::new());
            fader_lanes(&mut s, x, 211);
            let tr = s.track_mut(a).unwrap();
            tr.mixer.inserts[0] = Some(delay(latency));
            tr.mixer.sends[0] = send(b);
        }
        Routing::Group => {
            let g = bus(&mut s, "Group");
            let grp = summing(&mut s, TrackKind::Folder, "Group", g, Vec::new());
            fader_lanes(&mut s, grp, -45);
            let b = audio_track(&mut s, "B", &dense(len, 2));
            fader_lanes(&mut s, b, 333);
            s.track_mut(a).unwrap().mixer.inserts[0] = Some(delay(latency));
            s.track_mut(a).unwrap().mixer.output = transit_model::Route::Bus(g);
            s.track_mut(b).unwrap().mixer.output = transit_model::Route::Bus(g);
        }
        Routing::LatentAux => {
            let b = bus(&mut s, "Send");
            let x = summing(&mut s, TrackKind::Aux, "Aux", b, vec![delay(latency)]);
            fader_lanes(&mut s, x, -129);
            s.track_mut(a).unwrap().mixer.sends[0] = send(b);
        }
    }
    s
}

fn gate_range() -> Range {
    Range::new(START, START + LEN as i64)
}

/// P.17: live playback equals the offline render bit for bit at each block size, for every declared
/// latency and routing, with delay compensation on and off.
#[test]
fn playback_equals_the_offline_render_at_every_block_size_latency_and_routing() {
    let shared = Arc::new(AtomicUsize::new(0));
    for compensation in [true, false] {
        for routing in ROUTINGS {
            for latency in GATE_LATENCIES {
                let s = gate_scene(routing, latency, compensation);
                for block in GATE_BLOCKS {
                    let played = live(&s, gate_range(), block, &shared);
                    let bounced = offline(&s, gate_range(), block, &shared);
                    assert!(played[0].iter().any(|&x| x != 0.0), "{routing:?}, latency {latency}: the scene is heard");
                    assert_eq!(
                        first_difference(&played, &bounced),
                        None,
                        "{routing:?}, latency {latency}, block {block}, compensation {compensation}: playback against the bounce (channel, sample, played, bounced)"
                    );
                }
            }
        }
    }
}

/// P.17 across buffer sizes: playback at every block size equals one offline render (at 1024), so
/// the block size changes nothing anywhere in the matrix.
#[test]
fn playback_at_every_block_size_equals_one_offline_render() {
    let shared = Arc::new(AtomicUsize::new(0));
    for compensation in [true, false] {
        for routing in ROUTINGS {
            for latency in GATE_LATENCIES {
                let s = gate_scene(routing, latency, compensation);
                let bounced = offline(&s, gate_range(), 1024, &shared);
                for block in GATE_BLOCKS {
                    let played = live(&s, gate_range(), block, &shared);
                    assert_eq!(
                        first_difference(&played, &bounced),
                        None,
                        "{routing:?}, latency {latency}, block {block}, compensation {compensation}: playback against the bounce at 1024"
                    );
                }
            }
        }
    }
}

/// `10^(db/20)`, as the record's oracle states it.
fn gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// P.14.1, the fader rows: an impulse train behind latent inserts of 1,536 (slot 1) and 100 (slot 3)
/// samples; a step on each of the Volume lane, the trim lane and the VCA's Volume lane and a mute
/// and unmute, each between two impulses. Every impulse comes out with the gain its own source
/// position reads, at every block size and in a bounce. On the base every step lands 1,636 samples
/// early, on the impulses before it.
#[test]
fn each_fader_stage_lane_lands_on_the_audio_it_was_drawn_against() {
    const FIRST: usize = 1_000;
    const EVERY: usize = 500;
    const END: usize = 9_000;
    let mut s = session(true);
    let t = audio_track(&mut s, "Vocal", &impulses(END + 4_000, FIRST, EVERY, 0.5));
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.inserts[1] = Some(delay(1_536));
        tr.mixer.inserts[3] = Some(delay(100));
        tr.mixer.vca = Some(vca.0);
        tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (3_250, 0.0), (3_250, -6.0)]));
        tr.automation.push(lane(trim(), &[(0, 0.0), (4_250, 0.0), (4_250, -12.0)]));
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (6_250, 1.0), (7_250, 0.0)]));
    }
    let v = s.track_mut(vca).unwrap();
    v.mixer.automation_mode = AutomationMode::Read;
    v.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (5_250, 0.0), (5_250, -3.0)]));
    // The closed form at a source position: the dB sum of the three steps, times the gate (the mute's
    // 240-sample ramps end before the next impulse, so it is 0 or 1 at each).
    let expected = |p: usize| -> f64 {
        let db = if p > 3_250 { -6.0 } else { 0.0 } + if p > 4_250 { -12.0 } else { 0.0 } + if p > 5_250 { -3.0 } else { 0.0 };
        let muted = (6_250..7_250 + 240).contains(&p);
        if muted { 0.0 } else { 0.5 * gain(db) }
    };
    let shared = Arc::new(AtomicUsize::new(0));
    let range = Range::new(0, END as i64);
    let mut renders: Vec<(String, Vec<Vec<f32>>)> = RECORD_BLOCKS.iter().map(|&b| (format!("live {b}"), live(&s, range, b, &shared))).collect();
    renders.push(("bounce 1024".into(), offline(&s, range, 1024, &shared)));
    for (what, out) in &renders {
        for (c, ch) in out.iter().enumerate() {
            for (p, &y) in ch.iter().enumerate() {
                let on = p >= FIRST && (p - FIRST).is_multiple_of(EVERY);
                if !on {
                    assert_eq!(y, 0.0, "{what}, channel {c}: silence between impulses at {p}");
                    continue;
                }
                let want = expected(p);
                assert!((f64::from(y) - want).abs() <= 1e-6, "{what}, channel {c}: the impulse from {p} is {y}, its lanes give {want}");
            }
        }
    }
}

/// Drives one engine over `plays` (each a start position and a length; each after the first is a
/// jump, as a loop wrap or a Locate is) in blocks of at most `block`, never straddling a jump, and
/// returns the main mix's first channel per rendered sample.
fn drive(s: &Session, plays: &[(i64, usize)], block: usize) -> Vec<f32> {
    let shared = Arc::new(AtomicUsize::new(0));
    let (mut mix, _compiler) = engine(s, block, &shared);
    run_in(&mut mix, plays[0].0, 2);
    let mut out = vec![vec![0.0f32; block]; 2];
    let mut got = Vec::new();
    for &(start, len) in plays {
        let mut done = 0;
        while done < len {
            let n = block.min(len - done);
            mix.render_active(start + done as i64, n, &mut out);
            got.extend_from_slice(&out[0][..n]);
            done += n;
        }
    }
    got
}

/// The source position at ordinal `k` of `plays` (P.4: the oldest piece extends backward).
fn source(plays: &[(i64, usize)], k: i64) -> i64 {
    let mut k0 = 0i64;
    let mut last = (0i64, plays[0].0);
    for &(start, len) in plays {
        // Before the first play's start the first piece extends backward (k < 0 lands here too).
        if k < k0 + len as i64 {
            return start + (k - k0);
        }
        last = (k0, start);
        k0 += len as i64;
    }
    last.1 + (k - last.0)
}

/// P.14.3: a mute at the loop's end and none at its start, behind 4,800 samples of latency. After a
/// wrap (and after a Locate) the fader reads the end of the previous lap for 4,800 samples, so the
/// audio from there stays muted, and the first lap is not muted early. A `pos - Δ` read (no
/// history) or the base's `pos` fails it.
#[test]
fn a_loop_wrap_and_a_locate_read_the_history_behind_the_latency() {
    const LAT: usize = 4_800;
    let mut s = session(true);
    let t = audio_track(&mut s, "DC", &vec![0.5; 120_000]);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.inserts[0] = Some(delay(LAT));
    tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (94_000, 1.0)]));
    // The gate's count at read position x (decision 6): the audible samples of [x - 239, x].
    let gate = |x: i64| ((94_239 - x).clamp(0, 240) as f64 / 240.0) as f32;
    let scenarios: [&[(i64, usize)]; 2] = [
        // The loop [48,000, 96,000): one lap and 6,000 samples of the next.
        &[(48_000, 48_000), (48_000, 6_000)],
        // A Locate from 99,000 back to 20,000.
        &[(90_000, 9_000), (20_000, 7_000)],
    ];
    for plays in scenarios {
        let total: usize = plays.iter().map(|p| p.1).sum();
        let want: Vec<f32> = (0..total as i64)
            .map(|k| {
                // Before the latency has passed, the delay still holds the run-in's silence.
                if k < LAT as i64 {
                    return 0.0;
                }
                let x = source(plays, k - LAT as i64);
                let g = gate(x);
                if g == 0.0 { 0.0 } else { 0.5 * g }
            })
            .collect();
        for block in RECORD_BLOCKS {
            let got = drive(&s, plays, block);
            let bad = got.iter().zip(&want).position(|(a, b)| a.to_bits() != b.to_bits());
            assert_eq!(
                bad,
                None,
                "{plays:?}, block {block}: at ordinal {bad:?}: {:?}",
                bad.map(|k| (got[k], want[k], source(plays, k as i64 - LAT as i64)))
            );
        }
    }
}

/// Recompiles `s` and adopts it between blocks (a hand move's snapshot).
fn republish(mix: &mut MixEngine, compiler: &mut PlanCompiler, s: &Session, shared: &Arc<AtomicUsize>, generation: u64) {
    let mut make = |spec: &InstanceSpec, _: SlotGen| instance(s, spec, shared);
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(generation), &mut make).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
}

/// One event at a render ordinal that is a block boundary in every partition: a hand move (a new
/// snapshot), a loop wrap, a latency change of the latent insert, a Locate.
#[derive(Clone, Copy)]
enum Event {
    Move(f32),
    Jump(i64),
    Latency(usize),
}

/// P.14.6 (the fader): one event sequence (a hand move, a wrap, a latency change, a Locate, each at
/// a multiple of 1,024 ordinals) rendered in blocks of 1, 7, 64, 100, 256 and 1024 (a block never
/// straddles an event): the outputs are bit-equal. A piece boundary lands inside a 1,024 block
/// (the wrap at ordinal 8,192 read 1,536 samples later), so a read that does not start again there
/// differs from the 1-sample partition.
#[test]
fn the_fader_stage_is_partition_invariant_across_a_wrap_a_locate_and_a_latency_change() {
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &dense(80_000, 3));
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.inserts[0] = Some(shared_delay());
        tr.automation.push(lane(AutoParam::Volume, &[(0, -20.0), (40_000, 6.0)]));
        tr.automation.push(lane(trim(), &[(10_000, 0.0), (30_000, -9.0)]));
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (17_000, 1.0), (17_300, 0.0), (31_100, 1.0), (31_900, 0.0)]));
    }
    // One track: its edge into the main mix needs no delay, so the latency change moves no delay
    // line (an edge's crossfade is installment A2's), only the fader stage's reads and the audio.
    let events: [(usize, Event); 4] =
        [(4_096, Event::Move(-4.0)), (8_192, Event::Jump(10_240)), (12_288, Event::Latency(600)), (16_384, Event::Jump(30_000))];
    const TOTAL: usize = 24_576;
    let render = |block: usize| -> Vec<f32> {
        let shared = Arc::new(AtomicUsize::new(1_536));
        let mut s = s.clone();
        let (mut mix, mut compiler) = engine(&s, block, &shared);
        run_in(&mut mix, 10_240, 2);
        let mut out = vec![vec![0.0f32; block]; 2];
        let (mut got, mut right, mut k, mut pos, mut generation) = (Vec::new(), Vec::new(), 0usize, 10_240i64, 2u64);
        while k < TOTAL {
            for &(at, e) in &events {
                if at == k {
                    match e {
                        Event::Move(db) => {
                            s.track_mut(t).unwrap().mixer.volume_db = db;
                            republish(&mut mix, &mut compiler, &s, &shared, generation);
                            generation += 1;
                        }
                        Event::Jump(to) => pos = to,
                        Event::Latency(n) => shared.store(n, Ordering::Relaxed),
                    }
                }
            }
            let next = events.iter().map(|e| e.0).find(|&e| e > k).unwrap_or(TOTAL);
            let n = block.min(next - k);
            mix.render_active(pos, n, &mut out);
            got.extend_from_slice(&out[0][..n]);
            right.extend_from_slice(&out[1][..n]);
            k += n;
            pos += n as i64;
        }
        got.extend(right);
        got
    };
    let reference = render(1024);
    assert!(reference.iter().any(|&x| x != 0.0));
    for block in [1, 7, 64, 100, 256] {
        let got = render(block);
        let bad = got.iter().zip(&reference).position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(bad, None, "block {block} against 1024 (left then right; index {bad:?})");
    }
}

/// P.14.11: seventy Locates 1,024 samples apart inside one latency length of 100,000 samples (more
/// than the 64 pieces kept), then play on until the fader reads back across all of them: the same
/// output at every partition. The allocation half is `plan_alloc_probe`'s
/// `seventy_locates_inside_the_latency_allocate_nothing`.
#[test]
fn seventy_locates_inside_the_latency_are_deterministic_at_every_partition() {
    const LAT: usize = 100_000;
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &dense(400_000, 5));
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.inserts[0] = Some(delay(LAT));
        tr.automation.push(lane(AutoParam::Volume, &[(0, 0.0), (150_000, -30.0), (300_000, 0.0)]));
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (77_000, 1.0), (77_777, 0.0), (201_000, 1.0), (202_000, 0.0)]));
    }
    let mut plays: Vec<(i64, usize)> = (0..70i64).map(|j| ((j * 37_337) % 280_000, 1_024)).collect();
    plays.push((5_000, 110_000));
    let reference = drive(&s, &plays, 1024);
    assert!(reference[LAT..].iter().any(|&x| x != 0.0), "the fader is heard past the latency");
    for block in [7, 64, 256] {
        let got = drive(&s, &plays, block);
        let bad = got.iter().zip(&reference).position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(bad, None, "block {block} against 1024 at ordinal {bad:?}");
    }
}

/// P.14.12: a bounce equals playback while latency is settled, and with a latency change inside the
/// range the two differ only within that change's window (the claim does not cover it, L7). The
/// change is made by the test through the delay's shared handle just before the raw block at render
/// position `CHANGE`, in both renders (offline, its raw blocks start at multiples of the block from
/// the range start, as live's do, and each `next_block` renders one while the latency only grows).
#[test]
fn a_bounce_equals_playback_only_where_the_latency_is_settled() {
    const CHANGE: i64 = 6_144;
    const BLOCK: usize = 1024;
    let mut s = session(true);
    let t = audio_track(&mut s, "A", &dense(20_000, 6));
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.inserts[0] = Some(shared_delay());
        tr.automation.push(lane(AutoParam::Volume, &[(0, -12.0), (12_000, 3.0)]));
        tr.automation.push(lane(AutoParam::Mute, &[(0, 0.0), (5_000, 1.0), (5_600, 0.0), (7_000, 1.0), (7_300, 0.0)]));
    }
    let range = Range::new(0, 12_288);
    // Settled: both at 600 throughout.
    let settled = Arc::new(AtomicUsize::new(600));
    assert_eq!(first_difference(&live(&s, range, BLOCK, &settled), &offline(&s, range, BLOCK, &settled)), None, "settled latency");
    // A change from 600 to 1,536 at CHANGE: live, by the handle before that block.
    let played = {
        let shared = Arc::new(AtomicUsize::new(600));
        let (mut mix, _c) = engine(&s, BLOCK, &shared);
        run_in(&mut mix, 0, 2);
        let len = range.len() as usize;
        let mut aligned = vec![vec![0.0f32; len]; 2];
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        let mut pos = 0i64;
        while pos < range.end + 4_096 {
            if pos == CHANGE {
                shared.store(1_536, Ordering::Relaxed);
            }
            mix.render_active(pos, BLOCK, &mut out);
            let latency = mix.latency as i64;
            for i in 0..BLOCK {
                if let Ok(at) = usize::try_from(pos + i as i64 - latency)
                    && at < len
                {
                    for (a, c) in aligned.iter_mut().zip(&out) {
                        a[at] = c[i];
                    }
                }
            }
            pos += BLOCK as i64;
        }
        aligned
    };
    // Offline: the handle changes when the render reaches CHANGE (its blocks start at multiples of
    // BLOCK from the range start, as live's do).
    let bounced = {
        let shared = Arc::new(AtomicUsize::new(600));
        let mut make = |spec: &InstanceSpec, _: SlotGen| instance(&s, spec, &shared);
        let mut render = transit_mix::RangeRender::with_factory(&s, range, BLOCK, &mut make).unwrap();
        let mut out = vec![Vec::new(); 2];
        let mut emitted = 0usize;
        while let Some((chunk, n)) = render.next_block() {
            for (o, c) in out.iter_mut().zip(chunk) {
                o.extend_from_slice(&c[..n]);
            }
            emitted += n;
            // The next raw block starts at the emitted length plus the latency the render skips.
            if emitted as i64 + 600 >= CHANGE {
                shared.store(1_536, Ordering::Relaxed);
            }
        }
        out
    };
    // Outside [CHANGE - 1,536 - 240, CHANGE + 1,536 + 240) in timeline terms, equal bit for bit.
    let window = (CHANGE - 1_536 - 240) as usize..(CHANGE + 1_536 + 240) as usize;
    for (c, (a, b)) in played.iter().zip(&bounced).enumerate() {
        for (p, (x, y)) in a.iter().zip(b).enumerate() {
            if !window.contains(&p) {
                assert_eq!(x.to_bits(), y.to_bits(), "channel {c}, timeline {p}: outside the change's window");
            }
        }
    }
}
