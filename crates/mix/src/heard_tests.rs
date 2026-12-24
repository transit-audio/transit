//! ADR 0072 installment H1, the mix side: each block reports whether any delay element changed
//! (definition 4 (a) to (e)) and its bound `S`. The Player's interval, ring and records are in
//! `transit-playback` (`heard`); these tests pin what the mix reports for each case the record
//! names, through a plan rig (serial render, fakes only).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::sched_seam::Mute;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::{AtomicUsize, Ordering};
use transit_model::{Insert, SendSlot};

const BLOCK: usize = 256;

/// A pass-through insert whose reported latency the test sets between blocks; it fails (writes a
/// non-finite sample, which the strip contains by silencing it and counting its figure 0) while
/// its figure is `FAIL`.
pub(crate) struct Latent(pub(crate) Arc<AtomicUsize>);

const FAIL: usize = usize::MAX;

impl Plugin for Latent {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::texture::TEXTURE_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], _: usize) {
        if self.0.load(Ordering::Relaxed) == FAIL
            && let Some(x) = io.first_mut().and_then(|c| c.first_mut())
        {
            *x = f32::NAN;
        }
    }
    fn latency(&self) -> usize {
        match self.0.load(Ordering::Relaxed) {
            FAIL => 1_000,
            n => n,
        }
    }
}

fn figure(n: usize) -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(n))
}

/// A session with delay compensation on and no click.
fn session() -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s
}

/// A dc track with a latent insert in each of `slots` (the fakes are given to `rig`).
fn latent_track(s: &mut Session, rig: &mut PlanRig, slots: &[&Arc<AtomicUsize>]) -> TrackId {
    let t = add_dc_track(s, 0.25, 48_000);
    for (i, f) in slots.iter().enumerate() {
        s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new("gain"));
        rig.fakes.push((t, i, Box::new(Latent(Arc::clone(f)))));
    }
    t
}

/// Renders one block at `*pos` and advances it: the block's report.
fn block(rig: &mut PlanRig, pos: &mut i64) -> HeardBlock {
    rig.render(*pos);
    *pos += BLOCK as i64;
    rig.eng.heard_block()
}

/// Renders until a block reports no change (at most 16 blocks): the delay elements are steady.
fn settle(rig: &mut PlanRig, pos: &mut i64) {
    for _ in 0..16 {
        if !block(rig, pos).changed {
            return;
        }
    }
    panic!("the mix never reported a steady block");
}

/// `a_series_swap_of_latencies_opens_an_interval`, the mix's part: two inserts in series change
/// `(D, 0)` to `(0, D)` in one block. `A`, the strip's total and every edge target are unchanged;
/// the block is a change by the strip latency terms (definition 4 (c)), and the next is not.
/// Negative control: `Term::see` not marking a changed figure (comparing totals and edge targets
/// only) reports the swap block unchanged.
#[test]
fn a_series_swap_of_latencies_opens_an_interval() {
    const D: usize = 300;
    let mut rig = PlanRig::new(BLOCK);
    let (a, b) = (figure(D), figure(0));
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&a, &b]);
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    let before = rig.eng.heard_block();
    assert_eq!((before.latency, rig.eng.latency), (D, D));
    a.store(0, Ordering::Relaxed);
    b.store(D, Ordering::Relaxed);
    let swap = block(&mut rig, &mut pos);
    assert_eq!(swap.latency, D, "the total is unchanged");
    assert!(swap.changed, "the swap of two terms is a change");
    assert!(swap.s >= 2 * D, "S counts each term at the larger of its two figures: {}", swap.s);
    assert!(!block(&mut rig, &mut pos).changed, "and the table is steady after it");
}

/// `a_latency_change_with_the_total_unchanged_opens_an_interval`, the mix's part: a track insert
/// on a path that is not the slowest rises by Δ while `A` stays; that block is a change (its term,
/// and its edge's target, definition 4 (a) and (c)). A rise beyond the edge's line capacity makes
/// every block it clamps in a change until a plan grows the line. Negative control: ignoring the
/// strips' gather in `EngineHeard::end_sub` (comparing `A` only) reports the rise unchanged.
#[test]
fn a_latency_change_with_the_total_unchanged_opens_an_interval() {
    const SLOW: usize = 2_000;
    let mut rig = PlanRig::new(BLOCK);
    let (slow, fast) = (figure(SLOW), figure(100));
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&slow]);
    latent_track(&mut s, &mut rig, &[&fast]);
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    fast.store(600, Ordering::Relaxed);
    let rise = block(&mut rig, &mut pos);
    assert_eq!(rise.latency, SLOW, "A is unchanged");
    assert!(rise.changed, "a term and an edge target moved");
    settle(&mut rig, &mut pos);
    // The slow path's line holds what its plan provisioned: a figure far beyond it clamps.
    slow.store(SLOW, Ordering::Relaxed);
    fast.store(SLOW + 300_000, Ordering::Relaxed);
    for _ in 0..4 {
        let clamped = block(&mut rig, &mut pos);
        assert!(clamped.changed, "every clamped block is a change");
    }
    assert!(rig.eng.status().capacity_exceeded > 0, "the clamp is reported for the next plan");
}

/// `reordering_two_equal_delays_opens_an_interval`, the mix's part: two inserts of equal latency D
/// swapped while playing. Every latency, edge delay and `A` = 2D is unchanged, and the instances
/// move with their slots (their last figures with them); the structural plan's first sub-block is
/// a change by definition 4 (e), and only that one. Negative control: `adopt_plan` not marking
/// the structural plan reports the adoption block unchanged.
#[test]
fn reordering_two_equal_delays_opens_an_interval() {
    const D: usize = 400;
    let mut rig = PlanRig::new(BLOCK);
    let (a, b) = (figure(D), figure(D));
    let mut s = session();
    let t = latent_track(&mut s, &mut rig, &[&a, &b]);
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    s.track_mut(t).unwrap().mixer.inserts.swap(0, 1);
    rig.publish(&s);
    let first = block(&mut rig, &mut pos);
    assert_eq!(first.latency, 2 * D);
    assert!(first.changed, "the structural plan's first sub-block is a change");
    assert!(!block(&mut rig, &mut pos).changed, "only its first");
}

/// `rerouting_a_track_between_busses_is_structural` (H1-D): a track's output, then a send, moved
/// from one bus to another whose path to Main has the same delay (each read by an aux with an
/// insert of latency D). No tap's delay moves (the track's edges into either bus are 0, each aux's
/// edge into Main is 0), no line starts or stops, no term changes and `A` = D stays: definition 4
/// (a) to (d) see nothing, so only the plan being structural (e) marks the block. Negative
/// control: `describe` without the strips' destinations issues a Session-only plan and the block
/// after the move reports no change.
#[test]
fn rerouting_a_track_between_busses_is_structural() {
    const D: usize = 400;
    let mut rig = PlanRig::new(BLOCK);
    let mut s = session();
    let (b1, b2) = (s.add_bus("One", ChannelFormat::Stereo), s.add_bus("Two", ChannelFormat::Stereo));
    for b in [b1, b2] {
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let tr = s.track_mut(aux).unwrap();
        tr.mixer.input = Route::Bus(b);
        tr.mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((aux, 0, Box::new(Latent(figure(D)))));
    }
    let t = add_dc_track(&mut s, 0.25, 48_000);
    {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.output = Route::Bus(b1);
        tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(b1)) });
    }
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    for (what, output, send) in [("the output", b2, b1), ("a send", b2, b2)] {
        let tr = s.track_mut(t).unwrap();
        tr.mixer.output = Route::Bus(output);
        tr.mixer.sends[0].as_mut().unwrap().target = Route::Bus(send);
        rig.issued += 1;
        let mut make = |spec: &InstanceSpec, _: SlotGen| create_instance(&spec.id, spec.state.as_deref(), 48_000.0, BLOCK, spec.ch);
        let mut env = rig.comp.compile(Arc::new(s.clone()), rig.comp.active(), PlanGeneration::from_raw(rig.issued), &mut make).unwrap();
        let structural = env.plan().is_structural();
        assert_eq!(rig.eng.adopt_plan(&mut env), Adoption::Adopted);
        rig.comp.reclaim(env);
        let b = block(&mut rig, &mut pos);
        assert_eq!(b.latency, D, "{what}: A unchanged");
        assert!(b.changed, "{what}: the move opens an interval, through the structural plan alone");
        assert!(!block(&mut rig, &mut pos).changed, "{what}: and only that block");
        assert!(structural, "{what} moved to another bus: a structural plan");
    }
}

/// `a_plan_that_moves_a_delay_opens_an_interval`, the mix's part: each plan or switch that moves a
/// delay element while playing makes the next block a change, and a Session-only plan from a fader
/// move, a mute, a solo or a parameter move does not. Negative control: comparing `A` alone
/// (`EngineHeard::end_sub` ignoring the strips and the structural flag) misses the moved route,
/// whose `A` is unchanged.
#[test]
fn a_plan_that_moves_a_delay_opens_an_interval() {
    const D: usize = 500;
    let mut rig = PlanRig::new(BLOCK);
    let latent = figure(D);
    let mut s = session();
    let slow = latent_track(&mut s, &mut rig, &[&latent]);
    let bus = s.add_bus("Bus", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let dry = add_dc_track(&mut s, 0.25, 48_000);
    s.track_mut(dry).unwrap().mixer.sends[0] = Some(SendSlot { level_db: -6.0, ..SendSlot::new(Route::Bus(bus)) });
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);

    // Session-only plans open nothing.
    let quiet: [(&str, fn(&mut Session, TrackId)); 4] = [
        ("a fader move", |s, t| s.track_mut(t).unwrap().mixer.volume_db = -3.0),
        ("a mute", |s, t| s.track_mut(t).unwrap().mixer.mute = true),
        ("a solo", |s, t| s.track_mut(t).unwrap().mixer.solo = true),
        ("a parameter move", |s, t| {
            s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("gain".into(), -2.0);
        }),
    ];
    for (what, edit) in quiet {
        edit(&mut s, slow);
        rig.publish(&s);
        assert!(!block(&mut rig, &mut pos).changed, "{what}: a Session-only plan moves no delay");
    }

    // Each of these moves a delay element.
    let moving: [(&str, fn(&mut Session, TrackId, TrackId)); 5] = [
        ("compensation off", |s, _, _| s.edit.delay_compensation = false),
        ("compensation on", |s, _, _| s.edit.delay_compensation = true),
        ("a send switched pre to post", |s, _, dry| s.track_mut(dry).unwrap().mixer.sends[0].as_mut().unwrap().pre_fader = true),
        ("a route moved", |s, _, dry| s.track_mut(dry).unwrap().mixer.output = Route::Bus(s.busses[0].id)),
        // What freezing does to a track with no populated inserts: the frozen session clears its
        // insert vector (`Session::with_frozen_audio`), whose length the plan's structure records.
        ("a track with no populated inserts frozen", |s, _, dry| s.track_mut(dry).unwrap().mixer.inserts.clear()),
    ];
    for (what, edit) in moving {
        edit(&mut s, slow, dry);
        rig.publish(&s);
        assert!(block(&mut rig, &mut pos).changed, "{what}: a change");
        settle(&mut rig, &mut pos);
    }

    // A latent plug-in removed, then added again (fresh instance).
    s.track_mut(slow).unwrap().mixer.inserts[0] = None;
    rig.publish(&s);
    assert!(block(&mut rig, &mut pos).changed, "a latent plug-in removed");
    settle(&mut rig, &mut pos);
    s.track_mut(slow).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    rig.fakes.push((slow, 0, Box::new(Latent(figure(D)))));
    rig.publish(&s);
    assert!(block(&mut rig, &mut pos).changed, "a latent plug-in added");
    settle(&mut rig, &mut pos);
}

/// `a_strip_skipped_for_a_gap_resumes_inside_an_interval`, the mix's part: a strip with a delayed
/// edge misses a whole block, then runs again; the block it resumes in is a change (its lines
/// advance and its taps step after a sub-block in which they did not, definition 4 (a), (b)).
/// The resume also reports a gap (rule 2.3, L4: the error is unknown), and a line idled by
/// `reset` or by needing no delay (cleared before its next write) does not. Negative control:
/// `DelayLine::write` and `EdgeTap::step` not comparing the stored sub-block number report the
/// resume unchanged; `gap` set without `self.live` reports gaps after every idle line.
#[test]
fn a_strip_skipped_for_a_gap_resumes_inside_an_interval() {
    let mut rig = PlanRig::new(BLOCK);
    let latent = figure(700);
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&latent]);
    add_dc_track(&mut s, 0.25, 48_000);
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    // The dry strip (table index 1) has the delayed edge: it waits for the latent one.
    rig.eng.mute_next_block(&[(1, Mute::Skip)]);
    assert!(!block(&mut rig, &mut pos).changed, "the skipped block observes nothing of the strip");
    let resume = block(&mut rig, &mut pos);
    assert!(resume.changed, "the resume is a change");
    assert!(resume.gap, "with retained samples: its error is not bounded by S");
    let after = block(&mut rig, &mut pos);
    assert!(!after.changed && !after.gap);
}

/// `a_strip_skipped_in_one_sub_block_resumes_inside_an_interval`, the mix's part: a host block
/// rendered as two sub-blocks, driven as two direct `render_sub_block` calls (no seam skips a strip
/// in one sub-block of a `render_active` only); the strip with the delayed edge is skipped in the
/// first and runs in the second, where its line resumes: the first sub-block observes nothing, the
/// second is a change, and its one gap is the skipped strip's. Negative control (run): a counter
/// advanced once per host block: both sub-blocks share one number, so the block is still a change
/// (the other strip's taps look resumed) but no gap is seen: the gap count fails.
#[test]
fn a_strip_skipped_in_one_sub_block_resumes_inside_an_interval() {
    let mut rig = PlanRig::new(BLOCK);
    let latent = figure(700);
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&latent]);
    add_dc_track(&mut s, 0.25, 48_000);
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    let half = BLOCK / 2;
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    rig.eng.heard.begin_block();
    rig.eng.mute_next_block(&[(1, Mute::Skip)]);
    rig.eng.render_sub_block(pos, half, &mut out, 0);
    assert!(!rig.eng.heard_block().changed, "the first sub-block, the strip skipped, observes nothing");
    rig.eng.mutes.clear();
    rig.eng.render_sub_block(pos + half as i64, half, &mut out, half);
    assert!(rig.eng.heard_block().changed, "the second sub-block resumes the strip's line");
    // The skipped strip's line kept its samples through the first sub-block: one gap, its own
    // (the other strip writes no line here). Under a counter advanced once per host block both
    // sub-blocks share a number, the skipped strip's line looks consecutive and no gap is seen,
    // while the other strip's taps look resumed: `changed` alone cannot tell the two apart.
    assert_eq!(rig.eng.heard_block().gaps, 1, "the gap is the skipped strip's");
}

/// `with_compensation_off_the_heard_position_follows_the_master_chain`, the mix's part: with
/// compensation off and a master insert of latency M, the block reports M (rule 2.16) while the
/// device latency stays 0; a latent track does not enter it. Negative control: reporting the
/// device latency (`DeviceLatency::heard` = `device`) gives 0.
#[test]
fn with_compensation_off_the_heard_position_follows_the_master_chain() {
    const M: usize = 320;
    let mut rig = PlanRig::new(BLOCK);
    let (m, track) = (figure(M), figure(900));
    let mut s = session();
    s.edit.delay_compensation = false;
    latent_track(&mut s, &mut rig, &[&track]);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    rig.fakes.push((master, 0, Box::new(Latent(Arc::clone(&m)))));
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    let b = rig.eng.heard_block();
    assert_eq!((b.latency, b.compensated, rig.eng.latency), (M, false, 0), "M, not the device latency");
    m.store(M + 10, Ordering::Relaxed);
    let moved = block(&mut rig, &mut pos);
    assert!(moved.changed && moved.latency == M + 10, "a change of the master chain is a change of the heard compensation");
}

/// Rule 2.3 ("a Start, a Locate and a stream generation's first block change no table, so they open
/// no interval") kept with definition 4. The engine's first sub-block seeds what every element
/// compares with: all of them are new and hold no samples. A Stop's reset clears and idles the
/// strips' lines between two sub-blocks, so their next advance follows the previous sub-block and
/// their taps restart at the same delay: no change, with nothing seeded (checked: a reset that
/// seeded them changed no outcome of this test). A structural plan adopted at that boundary is
/// still a change. Negative control: `EngineHeard::end_sub` not seeding the engine's first
/// sub-block (the stream's first block reports a change).
#[test]
fn a_stream_start_and_a_quick_stop_then_play_open_no_interval() {
    let mut rig = PlanRig::new(BLOCK);
    let (a, b) = (figure(700), figure(700));
    let mut s = session();
    let t = latent_track(&mut s, &mut rig, &[&a, &b]);
    add_dc_track(&mut s, 0.25, 48_000);
    rig.publish(&s);
    let mut pos = 0;
    for k in 0..8 {
        assert!(!block(&mut rig, &mut pos).changed, "the stream's first blocks: block {k}");
    }
    // Stop, then Play from elsewhere at once.
    rig.eng.reset();
    pos = 96_000;
    for k in 0..8 {
        assert!(!block(&mut rig, &mut pos).changed, "a quick Stop then Play: block {k}");
    }
    // A structural plan at a reset's boundary still opens one.
    rig.eng.reset();
    s.track_mut(t).unwrap().mixer.inserts.swap(0, 1);
    rig.publish(&s);
    assert!(block(&mut rig, &mut pos).changed, "a structural plan is a change, reset or not");
}

/// `every_input_of_an_edge_delay_opens_an_interval`, the mix's part for the appendix rows a plan
/// rig reaches (the rest are their own tests: the compensation switch, routes and pre/post in
/// `a_plan_that_moves_a_delay_opens_an_interval`, input alignment in `hardware_insert.rs`, a skip
/// in the two gap tests, a clamp in `a_latency_change_with_the_total_unchanged...`; the render
/// pool's blocked preparation and a keyed strip away are not reached here). Each input changed
/// alone opens an interval through the term it moves: an insert's bypass and its active flag
/// (Session-only plans: the term counts 0), and a slot's failure in the running plan (its figure
/// then counts 0). Negative control: `process_strip` not observing a skipped slot (`see(0)`
/// removed on the bypassed/failed paths) misses all three.
#[test]
fn every_input_of_an_edge_delay_opens_an_interval() {
    let mut rig = PlanRig::new(BLOCK);
    let (a, slow) = (figure(300), figure(900));
    let mut s = session();
    let t = latent_track(&mut s, &mut rig, &[&a]);
    latent_track(&mut s, &mut rig, &[&slow]);
    rig.publish(&s);
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    for (what, edit) in [
        ("bypass on", (|i: &mut Insert| i.bypass = true) as fn(&mut Insert)),
        ("bypass off", |i| i.bypass = false),
        ("inactive", |i| i.active = false),
        ("active", |i| i.active = true),
    ] {
        edit(s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap());
        rig.publish(&s);
        let b = block(&mut rig, &mut pos);
        assert!(b.changed, "{what}: a change");
        assert_eq!(b.latency, 900, "{what}: A unchanged (the slow path)");
        settle(&mut rig, &mut pos);
    }
    a.store(FAIL, Ordering::Relaxed);
    assert!(block(&mut rig, &mut pos).changed, "a slot failing in the running plan");
    assert!(!block(&mut rig, &mut pos).changed, "and steady after");
}

/// `rebuilt_elements_mark_their_first_observation`: a hardware insert's and an External
/// Instrument's slots and a key line are rebuilt by every structural plan (no identity carried
/// across plans), so their first observation is a change, whatever figure it sees. Negative
/// control: a `Term` that starts with the figure it is built for (no first-observation change).
#[test]
fn rebuilt_elements_mark_their_first_observation() {
    use crate::hardware::{HwSlot, HwSpec};
    let mut heard = crate::heard::StripHeard::default();
    let spec = HwSpec { slot: 0, sink: Some(0), sink_width: 2, src: vec![0, 1], latency: 700, aligned_latency: 666, measured: true };
    let mut hw = vec![HwSlot::new(spec, BLOCK)];
    let ins = Some(Insert::hardware("Out 3-4", "In 3-4"));
    assert_eq!(crate::hardware::slot_latency(&ins, &mut hw, 0, true, false, &mut heard), Some(700));
    assert!(std::mem::take(&mut heard.changed), "a rebuilt hardware insert's first observation");
    crate::hardware::slot_latency(&ins, &mut hw, 0, true, false, &mut heard);
    assert!(!heard.changed, "then steady");
    let mut ext = crate::external::ExtSlot::new(crate::external::ExtSpec { src: vec![0], latency: 960, aligned_latency: 960 });
    let fig = ext.latency(true, false);
    ext.counted.see(fig, &mut heard);
    assert!(std::mem::take(&mut heard.changed), "a rebuilt External Instrument's first observation");
    let mut line = crate::key::KeyLine::new(2, 1_024, BLOCK);
    let mut buf = vec![vec![0.0f32; BLOCK]; 2];
    let mut scratch: Vec<Vec<f32>> = (0..2).map(|_| Vec::with_capacity(BLOCK)).collect();
    line.apply(100, &mut buf, &mut scratch, BLOCK, crate::heard::FIRST_SUB + 7, &mut heard);
    assert!(std::mem::take(&mut heard.changed), "a rebuilt key line's first advance and step");
    line.apply(100, &mut buf, &mut scratch, BLOCK, crate::heard::FIRST_SUB + 8, &mut heard);
    assert!(!heard.changed, "then steady");
}

/// `a_hardware_latency_switch_opens_an_interval`, the External Instrument half (the hardware
/// insert half is in `tests/delay_compensation/hardware_insert.rs`): an External Instrument whose `latency` and
/// `aligned_latency` differ, counted by the strip's head sum as the block's input state selects:
/// aligned input, the return to unaligned input (half speed or an alignment loss reach the mix as
/// the same flag), and no live input each switch the figure with no plan and no plug-in report,
/// and each is a change; the same state again is not. Negative control: `head_latency` reading
/// `x.latency(duplex, false)` (the input state left out) misses the aligned switch.
#[test]
fn an_external_instrument_latency_switch_opens_an_interval() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track(t).unwrap();
    let mut st = Strip::new();
    st.ext = Some(crate::external::ExtSlot::new(crate::external::ExtSpec { src: vec![0], latency: 960, aligned_latency: 900 }));
    let mut step = |duplex: bool, aligned: bool| {
        st.heard.terms = 0;
        let fig = crate::strip::head_latency(track, &mut st, duplex, aligned);
        (fig, std::mem::take(&mut st.heard.changed))
    };
    assert_eq!(step(true, false), (960, true), "the first observation");
    assert_eq!(step(true, false), (960, false), "steady");
    assert_eq!(step(true, true), (900, true), "aligned input: the term figure");
    assert_eq!(step(true, true), (900, false));
    assert_eq!(step(true, false), (960, true), "an alignment loss");
    assert_eq!(step(false, false), (0, true), "no live input");
}

/// `a_keyed_strip_returning_after_w_moves_its_key_delay_inside_an_interval`, the mix's part: a
/// strip with a keyed insert (key from another track whose latency is reported by a fake) misses
/// blocks (the serial seam's skip stands in for a stalled render worker: its keys are not filled
/// and it does not render), the key source's latency changes meanwhile, and the strip returns long
/// after: the block it returns in is a change, by its key line resuming after a gap and its tap
/// moving to the new delay, with the gap flag set. Only the key line is delayed in this session
/// (both strips' edges into Main are 0), so nothing else can mark it. Negative control: key lines
/// not observed (`KeyLine::apply` writing into a scratch `StripHeard`) reports the return
/// unchanged.
#[test]
fn a_keyed_strip_returning_after_w_moves_its_key_delay_inside_an_interval() {
    use transit_model::{KeyFrom, KeySource, Tap};
    let mut rig = PlanRig::new(BLOCK);
    let source_figure = figure(300);
    let mut s = session();
    let source = latent_track(&mut s, &mut rig, &[&source_figure]);
    let keyed = add_dc_track(&mut s, 0.25, 48_000);
    let mut comp = Insert::new("compressor");
    comp.key = Some(KeySource { from: KeyFrom::Track(source), tap: Tap::Post });
    s.track_mut(keyed).unwrap().mixer.inserts[0] = Some(comp);
    rig.publish(&s);
    let at = rig.eng.strip_index(keyed).unwrap();
    let mut pos = 0;
    settle(&mut rig, &mut pos);
    for k in 0..40 {
        if k == 10 {
            source_figure.store(600, Ordering::Relaxed);
        }
        rig.eng.mute_next_block(&[(at, Mute::Skip)]);
        let b = block(&mut rig, &mut pos);
        if k > 12 {
            assert!(!b.changed, "skipped block {k}: steady while the keyed strip is away");
        }
    }
    let back = block(&mut rig, &mut pos);
    assert!(back.changed, "the keyed strip's return moves its key delay: a change");
    assert!(back.gap, "its key line kept samples through the gap");
    settle(&mut rig, &mut pos);
}

/// The render-pool path (ADR 0029; the device callback's path for four or more strips): a pooled
/// strip that misses blocks and resumes is a change with a gap, as on the serial path
/// (`a_strip_skipped_for_a_gap_resumes_inside_an_interval`). Five phase-1 strips on an engine with
/// a pool of no worker, rendered on a thread marked as the audio thread, on the render workers'
/// path (asserted by the report's render-path code). First phase, deterministic: a strip with no
/// cost history is never rendered inline and the deadline is zero, so every strip misses those
/// blocks. Second phase: their histories are seeded (1 ns) under a 60 s deadline, which is a stall
/// guard (a strip is refused inline only if the callback stalled that long), and they render again;
/// that block is a change with gaps (the delayed strips' lines kept their samples). Negative control
/// (run): `DelayLine::write` without its sub-block compare: `changed` stays true through the edge
/// taps' own sub-block compare, and the gap count is what fails (0, not at least 1).
#[test]
fn a_pooled_strip_skipped_and_resumed_is_a_change_with_a_gap() {
    let _switch = crate::strip_pool::switches();
    let mut rig = PlanRig::new(BLOCK);
    let latent = figure(700);
    let mut s = session();
    latent_track(&mut s, &mut rig, &[&latent]);
    for _ in 0..4 {
        add_dc_track(&mut s, 0.25, 48_000);
    }
    rig.publish(&s);
    let mut pos = 0;
    // First, steady on the serial path (the lines hold their delays).
    settle(&mut rig, &mut pos);
    rig.eng.start_render_workers_with(64, 0);
    // A deadline already passed while the strips have no history: nothing waits for a worker that
    // does not exist, and nothing is rendered inline.
    rig.eng.set_strip_deadline(Some(std::time::Duration::ZERO));
    MixEngine::force_serial(false);
    mark_audio_thread();
    for _ in 0..4 {
        block(&mut rig, &mut pos);
    }
    rig.eng.seed_strip_costs(std::time::Duration::from_nanos(1));
    rig.eng.set_strip_deadline(Some(std::time::Duration::from_secs(60)));
    let back = block(&mut rig, &mut pos);
    let taken = rig.eng.strip_faults().unwrap().snapshot().render_path & 0xff;
    let steady = (0..8).map(|_| block(&mut rig, &mut pos)).last().unwrap();
    unmark_audio_thread();
    MixEngine::force_serial(true);
    assert!(
        [crate::render_path::PATH_WORKERS, crate::render_path::PATH_TAIL].contains(&taken),
        "the render workers' path or its tail graph, not serial ({taken})"
    );
    assert!(back.changed, "the pooled strips' return is a change");
    assert!(back.gap && back.gaps >= 1, "their lines kept samples through the gap: {back:?}");
    assert!(!steady.changed, "steady once they render every block again");
}

/// ADR 0072 rule 2.12 with ADR 0058 A1 (section 4.2: "the ordinal field of the heard record is
/// added by whichever of H1 and A1 lands second"): each host block reports the render ordinal and
/// the render position of its first sample and whether it played, so the Player can name the
/// ordinal of the heard sample. Played blocks count on across a Locate (ordinals are not
/// positions), a block split by a tempo change reports its first sub-block's ordinal, a stopped
/// block does not play and does not count, and a Stop (reset) starts the count again at 0.
/// Negative control: reporting every sub-block's ordinal (the last one wins) puts the split block's
/// ordinal at its second sub-block's.
#[test]
fn each_block_reports_the_render_ordinal_of_its_first_sample() {
    let mut rig = PlanRig::new(BLOCK);
    let mut s = session();
    add_dc_track(&mut s, 0.25, 48_000);
    s.tempo.set_tempo(0, 120.0).unwrap();
    s.tempo.set_tempo(64, 150.0).unwrap();
    let split = s.tempo.tick_to_samples(64, s.sample_rate);
    rig.publish(&s);
    let at = |rig: &mut PlanRig, pos: i64| {
        rig.render(pos);
        let b = rig.eng.heard_block();
        (b.ordinal, b.position, b.playing)
    };
    assert_eq!(at(&mut rig, 0), (0, 0, true));
    assert_eq!(at(&mut rig, 256), (256, 256, true));
    // A Locate: the position jumps, the ordinal counts on.
    assert_eq!(at(&mut rig, 10_000), (512, 10_000, true));
    // A block straddling the tempo change renders in two sub-blocks: its first sample's ordinal.
    assert_eq!(at(&mut rig, split - 100), (768, split - 100, true), "the block's first sub-block");
    assert_eq!(at(&mut rig, split + 156), (1_024, split + 156, true));
    // Stopped: nothing is played or counted.
    rig.eng.monitor_only = true;
    let (_, _, playing) = at(&mut rig, split + 412);
    assert!(!playing, "a stopped block does not play");
    rig.eng.monitor_only = false;
    assert_eq!(at(&mut rig, split + 412), (1_280, split + 412, true), "a stopped block counts nothing");
    // Stop: the count begins again.
    rig.eng.reset();
    assert_eq!(at(&mut rig, 48_000), (0, 48_000, true));
}
