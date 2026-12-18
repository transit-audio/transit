//! #614 design commit 3, observation: what each edge, line, strip and send executed, read back from
//! the strips of a plan rig (serial render, fakes only) after constructed blocks. Nothing here reads
//! a verdict: the observation decides nothing yet.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::heard_tests::Latent;
use crate::sched_seam::Mute;
use crate::tests::{PlanRig, add_dc_track};
use crate::write_observe::{Seen, SlotKind};
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_model::{Insert, SendSlot};

fn figure(n: usize) -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(n))
}

fn session() -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s
}

fn latent_track(s: &mut Session, rig: &mut PlanRig, slots: &[&Arc<AtomicUsize>]) -> TrackId {
    let t = add_dc_track(s, 0.25, 48_000);
    for (i, f) in slots.iter().enumerate() {
        s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new("gain"));
        rig.fakes.push((t, i, Box::new(Latent(Arc::clone(f)))));
    }
    t
}

fn strip(rig: &PlanRig, t: TrackId) -> &Strip {
    let p = rig.eng.plan.as_deref().unwrap();
    &p.tables.strips[p.tables.strip_of(t).unwrap()]
}

/// Renders `n` blocks of `block` frames from `*pos`.
fn run(rig: &mut PlanRig, pos: &mut i64, block: usize, n: usize) {
    for _ in 0..n {
        rig.render(*pos);
        *pos += block as i64;
    }
}

/// `the_final_crossfade_block_is_not_steady` (design j.3, JUDGE2 item 5): a dry track's output edge
/// waits for a latent track on Main; the latent figure falls 300 to 100, so the edge crossfades over
/// four 64-sample blocks. The read observed on the fourth (where the tap's `left` reaches 0 and the
/// step resets `from`) is `(300, 100, 192)`: moving, never steady, although the tap's own state
/// after the step reads `(100, 100)`. The block after it is the first steady one. The observation
/// survives the strips' gather (`observe_raw` takes the aggregated flag, not the edge term).
/// Negative control: the edge term recorded from the tap's state after the step.
#[test]
fn the_final_crossfade_block_is_not_steady() {
    const BLOCK: usize = 64;
    let mut rig = PlanRig::new(BLOCK);
    let slow = figure(300);
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&slow]);
    let dry = add_dc_track(&mut s, 0.25, 48_000);
    rig.publish(&s);
    let mut pos = 0;
    run(&mut rig, &mut pos, BLOCK, 16);
    let st = strip(&rig, dry);
    let o = st.obs_route.edges[0];
    assert!(o.steady(st.obs_route.routed_at), "settled: {o:?}");
    assert_eq!((o.read.from, o.read.to), (300, 300));
    slow.store(100, Ordering::Relaxed);
    let mut seen = Vec::new();
    for _ in 0..5 {
        run(&mut rig, &mut pos, BLOCK, 1);
        let st = strip(&rig, dry);
        let o = st.obs_route.edges[0];
        seen.push(((o.read.from, o.read.to, o.read.done), o.steady(st.obs_route.routed_at)));
        assert!(!st.heard.changed, "the gather took the aggregated flag");
    }
    assert_eq!(
        seen,
        vec![((300, 100, 0), false), ((300, 100, 64), false), ((300, 100, 128), false), ((300, 100, 192), false), ((100, 100, 256), true)],
        "the final crossfade block is moving; the next is steady"
    );
    let tap = strip(&rig, dry).edges[0];
    assert_eq!((tap.from, tap.eff, tap.left), (100, 100, 0), "the tap's own state after a step looks settled");
}

/// `a_changing_sibling_send_keeps_the_outputs_proof`, the observation's part (design a.6, JUDGE2
/// item 2): a track's output waits for a fixed 1,000-sample track on Main while its post-fader send
/// shares a bus with a latent track whose figure falls 300 to 100, so only the send crossfades. In
/// every block the output's edge term stays steady while the send's moves, and the aggregated flag
/// of ADR 0072 is set. Negative control: the aggregated flag folded into every edge term.
#[test]
fn a_changing_sibling_send_keeps_the_outputs_observation_steady() {
    const BLOCK: usize = 64;
    let mut rig = PlanRig::new(BLOCK);
    let (fixed, moving) = (figure(1_000), figure(300));
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&fixed]);
    let bus = s.add_bus("B", ChannelFormat::Mono);
    let c = latent_track(&mut s, &mut rig, &[&moving]);
    s.track_mut(c).unwrap().mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let a = add_dc_track(&mut s, 0.25, 48_000);
    s.track_mut(a).unwrap().mixer.sends[0] = Some(SendSlot { level_db: -6.0, ..SendSlot::new(Route::Bus(bus)) });
    rig.publish(&s);
    let mut pos = 0;
    run(&mut rig, &mut pos, BLOCK, 24);
    let st = strip(&rig, a);
    assert_eq!((st.obs_route.edges[0].read.to, st.obs_route.edges[1].read.to), (1_000, 300));
    moving.store(100, Ordering::Relaxed);
    let mut changed = false;
    for b in 0..5 {
        rig.eng.heard.begin_block();
        run(&mut rig, &mut pos, BLOCK, 1);
        changed |= rig.eng.heard_block().changed;
        let st = strip(&rig, a);
        let sub = st.obs_route.routed_at;
        assert!(st.obs_route.edges[0].steady(sub), "block {b}: the output is steady: {:?}", st.obs_route.edges[0]);
        assert_eq!(st.obs_route.edges[1].steady(sub), b == 4, "block {b}: the send: {:?}", st.obs_route.edges[1]);
    }
    assert!(changed, "the aggregated flag moved with the sibling send");
}

/// `equal_total_delay_substitutions_are_changes` (design j.3, a.6): totals are never compared. Two
/// inserts swap figures (300, 0) to (0, 300): the strip's total is unchanged, its epoch advances once
/// and then holds. Reordering two instances of equal latency (an adoption) advances it; so does
/// replacing one instance with another of identical latency. A steady block advances nothing.
/// Negative control: the epoch advanced on a changed total only.
#[test]
fn equal_total_delay_substitutions_are_visible() {
    const BLOCK: usize = 256;
    let mut rig = PlanRig::new(BLOCK);
    let (a, b) = (figure(300), figure(0));
    let mut s = session();
    let t = latent_track(&mut s, &mut rig, &[&a, &b]);
    rig.publish(&s);
    let mut pos = 0;
    run(&mut rig, &mut pos, BLOCK, 4);
    let epoch = |rig: &PlanRig| strip(rig, t).obs_proc.epoch;
    let e0 = epoch(&rig);
    run(&mut rig, &mut pos, BLOCK, 2);
    assert_eq!(epoch(&rig), e0, "steady blocks advance nothing");
    a.store(0, Ordering::Relaxed);
    b.store(300, Ordering::Relaxed);
    run(&mut rig, &mut pos, BLOCK, 1);
    assert_eq!(strip(&rig, t).latency, 300, "the total is unchanged");
    assert_eq!(epoch(&rig), e0 + 1, "the latency moved between two inserts");
    run(&mut rig, &mut pos, BLOCK, 2);
    assert_eq!(epoch(&rig), e0 + 1);
    // Equal latencies reordered (the instances move with their slots).
    a.store(300, Ordering::Relaxed);
    run(&mut rig, &mut pos, BLOCK, 2);
    let e1 = epoch(&rig);
    s.track_mut(t).unwrap().mixer.inserts.swap(0, 1);
    rig.publish(&s);
    run(&mut rig, &mut pos, BLOCK, 1);
    assert_eq!(strip(&rig, t).latency, 600);
    assert_eq!(epoch(&rig), e1 + 1, "equal latencies reordered");
    run(&mut rig, &mut pos, BLOCK, 2);
    // One instance replaced by another of identical latency.
    let e2 = epoch(&rig);
    let before = strip(&rig, t).obs_proc.terms[1];
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    rig.fakes.push((t, 0, Box::new(Latent(figure(300)))));
    rig.publish(&s);
    run(&mut rig, &mut pos, BLOCK, 1);
    let after = strip(&rig, t).obs_proc.terms[1];
    assert_eq!((before.kind, after.kind, before.latency, after.latency), (SlotKind::Running, SlotKind::Running, Some(300), Some(300)));
    assert_ne!(before.instance, after.instance, "a new instance");
    assert_eq!(strip(&rig, t).latency, 600);
    assert_eq!(epoch(&rig), e2 + 1, "an instance replaced at identical latency");
}

/// A strip skipped by the render (here the seam's skip of a phase-1 strip, as recovery and the pool
/// skip one) keeps a stale routing stamp, so its stale edges are never taken for this sub-block's
/// (design a.6, `a_skipped_strip_is_absent_not_steady`); the block after it, it is stamped again.
/// The executed-sample count (design e) leaves out the skipped block. Negative control: the routing
/// stamp written for a skipped strip.
#[test]
fn a_skipped_strip_is_visible_through_its_stamps() {
    const BLOCK: usize = 256;
    let mut rig = PlanRig::new(BLOCK);
    let latent = figure(700);
    let mut s = session();
    let other = latent_track(&mut s, &mut rig, &[&latent]);
    let t = add_dc_track(&mut s, 0.25, 48_000);
    rig.publish(&s);
    let mut pos = 0;
    run(&mut rig, &mut pos, BLOCK, 4);
    let stamps = |rig: &PlanRig, t| {
        let st = strip(rig, t);
        (st.obs_route.routed_at, st.obs_proc.processed_at, st.obs_route.executed)
    };
    let (r0, p0, x0) = stamps(&rig, t);
    assert_eq!((r0, p0, x0), (stamps(&rig, other).0, r0, 4 * BLOCK as u64), "routed and processed in the same sub-block");
    let table = rig.eng.plan.as_deref().unwrap().tables.strip_of(t).unwrap();
    rig.eng.mute_next_block(&[(table, Mute::Skip)]);
    run(&mut rig, &mut pos, BLOCK, 1);
    let (r1, _, x1) = stamps(&rig, t);
    let now = stamps(&rig, other).0;
    assert_eq!((now, r1, x1), (r0 + 1, r0, x0), "the skipped strip keeps its stamp and its count");
    assert!(!strip(&rig, t).obs_route.edges[0].steady(now), "its stale edge is not steady now");
    rig.eng.mutes.clear();
    run(&mut rig, &mut pos, BLOCK, 1);
    let (r2, p2, x2) = stamps(&rig, t);
    assert_eq!((r2, p2, x2), (r0 + 2, r0 + 2, x0 + BLOCK as u64));
}

/// `a_muted_strip_with_an_open_pre_fader_send_witnesses_open` (design j.3, JUDGE2 item 1): a muted
/// track (its gate exactly 0, so the summing stage skips the send) with a pre-fader send at 0 dB:
/// the send's own factor is observed Open over every sample, in the skipped branch. Muting the send
/// itself then ramps its own gate through the moving branch: each sample is Open until the gate
/// reaches exactly 0 and Closed from there, at a sample inside a block (sample precision, design
/// Q7). Negative controls: the strip factor folded into the witness; the witness decided per block.
#[test]
fn a_muted_strip_with_an_open_pre_fader_send_witnesses_open() {
    const BLOCK: usize = 256;
    let mut rig = PlanRig::new(BLOCK);
    let mut s = session();
    let bus = s.add_bus("Cue", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let t = add_dc_track(&mut s, 0.25, 48_000);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.mute = true;
    tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(bus)) });
    rig.publish(&s);
    let mut pos = 0;
    run(&mut rig, &mut pos, BLOCK, 8);
    let log = strip(&rig, t).obs_route.logs[0];
    let at = strip(&rig, t).obs_route.routed_ord;
    assert_eq!(log.observed_to, at + BLOCK as i64);
    assert!((at..at + BLOCK as i64).all(|n| log.at(n) == Seen::Open), "muted strip, open send: {log:?}");
    assert_eq!(log.at(at + BLOCK as i64), Seen::Pending);
    // The send's own mute: its gate ramps to exactly 0 inside a block.
    s.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    rig.publish(&s);
    let ord0 = at + BLOCK as i64;
    let end = ord0 + 8 * BLOCK as i64;
    run(&mut rig, &mut pos, BLOCK, 8);
    let log = strip(&rig, t).obs_route.logs[0];
    let closed = (ord0..end).find(|&n| log.at(n) == Seen::Closed).expect("the send closes");
    assert!(closed > ord0 && (closed - ord0) % BLOCK as i64 != 0, "closed at a sample inside a block: {}", closed - ord0);
    assert!((ord0..closed).all(|n| log.at(n) == Seen::Open), "open until its gate reaches 0");
    assert!((closed..end).all(|n| log.at(n) == Seen::Closed), "closed from there");
}

/// `a_send_closed_by_its_own_factor_is_closed_whatever_the_strip_gate` (design j.3, JUDGE2 item 1):
/// a send muted by its own mute is Closed with the strip's gate open and with it closed; a block in
/// which the send is not evaluated (its strip skipped) is unobserved, never Open. Negative control:
/// the witness from the summed gain (strip factor included).
#[test]
fn a_send_closed_by_its_own_factor_is_closed_whatever_the_strip_gate() {
    const BLOCK: usize = 256;
    for strip_muted in [false, true] {
        let mut rig = PlanRig::new(BLOCK);
        let mut s = session();
        let bus = s.add_bus("Cue", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let t = add_dc_track(&mut s, 0.25, 48_000);
        let tr = s.track_mut(t).unwrap();
        tr.mixer.mute = strip_muted;
        tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, mute: true, ..SendSlot::new(Route::Bus(bus)) });
        rig.publish(&s);
        let mut pos = 0;
        run(&mut rig, &mut pos, BLOCK, 8);
        let st = strip(&rig, t);
        let (log, at) = (st.obs_route.logs[0], st.obs_route.routed_ord);
        assert!((at..at + BLOCK as i64).all(|n| log.at(n) == Seen::Closed), "strip muted {strip_muted}: {log:?}");
        // The strip skipped for a block: its send is not observed there.
        let table = rig.eng.plan.as_deref().unwrap().tables.strip_of(t).unwrap();
        rig.eng.mute_next_block(&[(table, Mute::Skip)]);
        run(&mut rig, &mut pos, BLOCK, 1);
        rig.eng.mutes.clear();
        run(&mut rig, &mut pos, BLOCK, 1);
        let log = strip(&rig, t).obs_route.logs[0];
        let hole = at + BLOCK as i64;
        assert!((hole..hole + BLOCK as i64).all(|n| log.at(n) == Seen::Unknown), "the skipped block is unobserved: {log:?}");
        assert_eq!(log.at(hole + BLOCK as i64), Seen::Closed);
    }
}

/// The edge log keeps at most `SPANS` spans: a further one drops the oldest, raises `valid_from`
/// past it (Unknown there, never Open) and counts a capacity event (design d.3: a capacity loss, not
/// movement). A destination change starts the log again.
#[test]
fn an_edge_log_beyond_its_spans_is_a_counted_capacity_event() {
    use crate::write_observe::{EdgeLog, SPANS};
    let mut log = EdgeLog::default();
    log.begin((false, 3, false), 1_000);
    for _ in 0..=SPANS {
        log.run(10, true);
        log.run(10, false);
    }
    assert_eq!(log.evicted, 1);
    assert_eq!((log.at(1_000), log.at(1_010), log.at(1_020), log.at(1_035)), (Seen::Unknown, Seen::Open, Seen::Closed, Seen::Open));
    let end = log.observed_to;
    log.begin((false, 4, false), end);
    assert_eq!((log.at(end - 1), log.valid_from), (Seen::Unknown, end), "a new destination starts again");
}

/// The `pre_send_mute_render_is_unchanged` fixture (#614 design j.3, item 6): delay compensation on;
/// a writing track with a 480-sample insert (its fader offset above zero), a pre-fader send at 0 dB
/// to a cue aux on Main, and Mute automation toggling; a 960-sample track pads Main. The render's
/// Main output over 40 blocks of 256 samples, FNV-1a 64 over every sample's bits.
fn pre_send_mute_render_hash() -> (u64, usize) {
    use std::sync::atomic::AtomicUsize;
    const BLOCK: usize = 256;
    let mut rig = crate::tests::PlanRig::new(BLOCK);
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let pad = crate::tests::add_dc_track(&mut s, 0.125, 48_000);
    s.track_mut(pad).unwrap().mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
    rig.fakes.push((pad, 0, Box::new(crate::heard_tests::Latent(Arc::new(AtomicUsize::new(960))))));
    let bus = s.add_bus("Cue", ChannelFormat::Mono);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let w = crate::tests::add_dc_track(&mut s, 0.25, 48_000);
    let tr = s.track_mut(w).unwrap();
    tr.mixer.inserts[0] = Some(transit_model::Insert::new("gain"));
    tr.mixer.sends[0] = Some(transit_model::SendSlot { level_db: 0.0, pre_fader: true, ..transit_model::SendSlot::new(Route::Bus(bus)) });
    tr.automation.push(crate::fader_tests::lane(AutoParam::Mute, &[(0, 0.0), (1_500, 1.0), (3_000, 0.0), (5_111, 1.0), (7_000, 0.0)]));
    rig.fakes.push((w, 0, Box::new(crate::heard_tests::Latent(Arc::new(AtomicUsize::new(480))))));
    rig.publish(&s);
    let (mut h, mut quiet): (u64, usize) = (0xcbf2_9ce4_8422_2325, 0);
    for b in 0..40 {
        for ch in rig.render(b * BLOCK as i64) {
            quiet += usize::from(ch.iter().all(|x| *x == 0.0));
            for x in ch {
                for byte in x.to_bits().to_le_bytes() {
                    h ^= u64::from(byte);
                    h = h.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
    }
    (h, quiet)
}

/// `pre_send_mute_render_is_unchanged` (design j.3 item 6, the unchanged-render regression the
/// reviews require): the fixture above renders bit for bit what it rendered before the observation
/// existed. The hash was recorded at 74809c2a (the commit before the observation), from a
/// `git archive` copy built in a fresh target. The render must not be silent (its moves are heard).
#[test]
fn pre_send_mute_render_is_unchanged() {
    let (hash, quiet) = pre_send_mute_render_hash();
    assert!(quiet < 80, "the fixture plays: {quiet} silent channel blocks of 80");
    assert_eq!(hash, 0xa05e_9350_1bd2_189d, "the render changed: {hash:#018x}");
}

/// A longer delay waits for history (design a.6, the edge term; F05): a dry track's output edge
/// follows a latent track whose figure goes 2,000, then 100, then (after a reset idles the line)
/// back to 2,000 while the line holds less history than 2,000 samples plus a block. While it waits
/// it reads the old delay with the new one asked (`want` differs from `to`): never steady. Once the
/// line holds the history, it crossfades.
#[test]
fn a_growing_delay_waits_for_history_and_is_not_steady() {
    const BLOCK: usize = 256;
    let mut rig = PlanRig::new(BLOCK);
    let slow = figure(2_000);
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&slow]);
    let dry = add_dc_track(&mut s, 0.25, 48_000);
    rig.publish(&s);
    let mut pos = 0;
    run(&mut rig, &mut pos, BLOCK, 1);
    slow.store(100, Ordering::Relaxed);
    run(&mut rig, &mut pos, BLOCK, 2);
    rig.eng.reset();
    run(&mut rig, &mut pos, BLOCK, 2);
    slow.store(2_000, Ordering::Relaxed);
    let mut seen = Vec::new();
    for _ in 0..12 {
        run(&mut rig, &mut pos, BLOCK, 1);
        let st = strip(&rig, dry);
        let o = st.obs_route.edges[0];
        seen.push((o.read.from, o.read.to, o.read.want, o.steady(st.obs_route.routed_at)));
    }
    let waiting = seen.iter().take_while(|x| x.1 == 100).count();
    assert!(waiting >= 1 && seen[..waiting].iter().all(|x| x.2 == 2_000 && !x.3), "waits, asked 2,000, never steady: {seen:?}");
    assert_eq!((seen[waiting].0, seen[waiting].1), (100, 2_000), "then crossfades: {seen:?}");
}

/// The observation's storage per strip (made with the strip on the control thread and charged to
/// `PlanLimits` through `compile::strip_bytes`): printed for the hand-back's measurement, and the
/// charge is exactly the two stores.
#[test]
fn the_observation_store_sizes() {
    use crate::write_observe::{BYTES, EdgeLog, ProcObs, RouteObs};
    let (route, proc_, log) = (size_of::<RouteObs>(), size_of::<ProcObs>(), size_of::<EdgeLog>());
    println!("OBSERVATION_BYTES route {route} (edge log {log} x {}), processing {proc_}, total {BYTES}", transit_model::SEND_SLOTS);
    assert_eq!(BYTES, route + proc_);
    let with = crate::compile::strip_bytes(1, 256, 0, 0, 0).unwrap();
    assert!(with >= BYTES + size_of::<Strip>(), "charged with the strip");
}
