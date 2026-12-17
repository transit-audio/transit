//! #837: a phase-1 strip's latency while its render misses the block. A latent strip ("Bed", a
//! 2,400-sample insert, silent) is forced to miss its first renders on the pool paths: held inside
//! its plug-in on a render worker (`Late`, then `Busy`), or taken back unrendered with no worker
//! to claim it (`Unstarted`; with no cost history the callback never renders it inline). Meanwhile a monitored strip ("Monitor", its own 240-sample delay,
//! pinned to the callback) plays its live input into Main, delayed by Main's arrival less its own
//! latency. Main's compensation must include Bed's latency from the first block: the monitored
//! output and Main's arrival equal, block for block, those of the same session rendered serially
//! (where every strip renders in every block).
//!
//! Deterministic: the miss is forced by the hold (released by the test, never by a clock), by the
//! cost history (Bed is never rendered inline while it is to miss) and by the deterministic
//! deadline (`MixEngine::hold_until_alone`); the only clock is a stall bound that turns a hang into
//! a failure.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::graph_tests::{Hold, STALL, as_callback};
use super::*;
use crate::render_path::{PATH_TAIL, PATH_WORKERS};
use crate::tests::PlanRig;
use transit_model::Insert;

const BLOCK: usize = 256;
/// Bed's latency (the issue's fixture: five 480-sample lookahead compressors).
const BED: usize = 2_400;
/// The monitored strip's own latency (the issue's fixture: a 5 ms offset at 48 kHz).
const OWN: usize = 240;
const BLOCKS: usize = 24;
/// Blocks Bed misses: the first, then two more (`Late` then `Busy`, or `Unstarted` each time).
const MISSED: usize = 3;
const INPUT: f32 = 0.25;

/// A pure delay of `n` samples that reports it as its latency (its line is made with it: a test's
/// instance arrives prepared).
struct Delay {
    inner: Box<dyn Plugin>,
    n: usize,
    line: Vec<Vec<f32>>,
    at: usize,
}

impl Plugin for Delay {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.line.iter_mut().for_each(|l| l.fill(0.0));
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let mut at = self.at;
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(line) = self.line.get_mut(c) else { continue };
            at = self.at;
            for x in ch.iter_mut().take(frames) {
                std::mem::swap(x, &mut line[at]);
                at = (at + 1) % self.n;
            }
        }
        self.at = at;
    }
    fn latency(&self) -> usize {
        self.n
    }
}

fn gain() -> Box<dyn Plugin> {
    crate::create_instance("gain", None, 48_000.0, BLOCK, 1).unwrap().plugin
}

/// Bed (an insert), Monitor (input monitoring, an insert) and two muted monitoring tracks: four
/// phase-1 strips, so the block takes the pool path.
fn session() -> (Session, TrackId, TrackId) {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let bed = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Bed"));
    let mon = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Monitor"));
    for name in ["One", "Two"] {
        // Pinned to the callback (it reads the input) and muted: Bed is the only strip a worker
        // renders, so one worker held inside it leaves nothing else unrendered.
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let t = s.track_mut(t).unwrap();
        t.mixer.input_monitor = true;
        t.mixer.mute = true;
    }
    s.track_mut(bed).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    let m = s.track_mut(mon).unwrap();
    m.mixer.input_monitor = true;
    m.mixer.inserts[0] = Some(Insert::new("gain"));
    (s, bed, mon)
}

/// Bed's latent insert, held while `hold` is set.
fn held(hold: &Arc<AtomicBool>) -> Hold {
    Hold { inner: gain(), latency: BED, hold: Arc::clone(hold), entered: Arc::default() }
}

/// Monitor's own delay.
fn delay() -> Delay {
    Delay { inner: gain(), n: OWN, line: vec![vec![0.0; OWN]; 2], at: 0 }
}

/// [`session`] published: Bed's insert the latent one (held when asked), Monitor's its delay.
fn rig(hold: &Arc<AtomicBool>) -> (PlanRig, TrackId) {
    let (s, bed, mon) = session();
    let mut rig = PlanRig::new(BLOCK).fake(bed, 0, held(hold)).fake(mon, 0, delay());
    rig.publish(&s);
    rig.eng.input = vec![vec![INPUT; BLOCK]];
    (rig, bed)
}

/// Bed's latency before the insert change: not 0, so a rule that only fills a figure of 0 (a strip
/// never rendered) leaves the replaced chain's.
const OLD: usize = 100;

/// [`session`] published with Bed's insert an [`OLD`]-sample one (never held), and the session that
/// replaces it with a new insert (a new identity, so a fresh instance): the latent one, held when
/// asked.
fn rig_before_a_change(hold: &Arc<AtomicBool>) -> (PlanRig, TrackId, Session) {
    let (s, bed, mon) = session();
    let old = Hold { inner: gain(), latency: OLD, hold: Arc::default(), entered: Arc::default() };
    let mut rig = PlanRig::new(BLOCK).fake(bed, 0, old).fake(mon, 0, delay());
    rig.publish(&s);
    rig.eng.input = vec![vec![INPUT; BLOCK]];
    rig.fakes.push((bed, 0, Box::new(held(hold))));
    let mut next = s;
    next.track_mut(bed).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    (rig, bed, next)
}

/// One block: Main's left channel and Main's arrival.
fn block(rig: &mut PlanRig, b: usize) -> (Vec<f32>, usize) {
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    rig.eng.render_active((b * BLOCK) as i64, BLOCK, &mut out);
    (out.swap_remove(0), rig.eng.main_arrival)
}

/// The same session rendered serially (no pool): every strip renders in every block.
fn reference(make: MakeRig) -> Vec<(Vec<f32>, usize)> {
    let (mut rig, _) = make(&Arc::default());
    (0..BLOCKS).map(|b| block(&mut rig, b)).collect()
}

/// A published session whose Bed is held while the flag is set, and Bed's track.
type MakeRig = fn(&Arc<AtomicBool>) -> (PlanRig, TrackId);

/// The first sample index (over the whole run) that is not silent.
fn onset(run: &[(Vec<f32>, usize)]) -> Option<usize> {
    run.iter().flat_map(|(o, _)| o.iter()).position(|x| *x != 0.0)
}

/// How Bed misses its first [`MISSED`] blocks.
#[derive(Clone, Copy, Debug)]
enum Miss {
    /// Held on a worker: `Late` in the first block, `Busy` after, then released.
    Held,
    /// No worker claims it: taken back unrendered (`Unstarted`), then rendered inline.
    Unstarted,
}

fn run(miss: Miss, workers: usize, tail: bool) {
    run_session(miss, workers, tail, rig, BED, "");
}

/// [`run`] for the session `make` publishes, whose serial render has Main arrive at `arrival` in
/// every block (Monitor first heard there); `what` names the session in a failure.
fn run_session(miss: Miss, workers: usize, tail: bool, make: MakeRig, arrival: usize, what: &str) {
    let _switch = crate::strip_pool::switches();
    MixEngine::force_tail(tail);
    let want = reference(make);
    assert_eq!(onset(&want), Some(arrival), "the reference: Monitor is heard at Main's arrival (its own {OWN} plus {})", arrival - OWN);
    assert!(want.iter().all(|(_, a)| *a == arrival), "the reference: Main arrives at {arrival} in every block: {want:?}");
    let hold = Arc::new(AtomicBool::new(matches!(miss, Miss::Held)));
    let (mut rig, bed) = make(&hold);
    assert_eq!(rig.eng.start_render_workers_with(16, workers), workers);
    let at = rig.eng.strip_index(bed).unwrap();
    // No cost history: never rendered inline while it is to miss, only by a worker.
    let release = Arc::clone(&hold);
    let (got, outcomes, paths) = as_callback(move || {
        rig.eng.set_block_deadline(None);
        rig.eng.set_strip_deadline(Some(STALL));
        let (mut got, mut outcomes, mut paths) = (Vec::new(), Vec::new(), Vec::new());
        for b in 0..BLOCKS {
            if b == MISSED {
                match miss {
                    Miss::Held => {
                        release.store(false, Ordering::Release);
                        let t0 = Instant::now();
                        while rig.eng.strip_claimed(at) {
                            assert!(t0.elapsed() < STALL, "the worker never returned");
                            std::thread::yield_now();
                        }
                    }
                    Miss::Unstarted => rig.eng.set_strip_cost(at, Duration::from_nanos(1)),
                }
                rig.eng.set_strip_deadline(Some(STALL));
            }
            if b < MISSED && matches!(miss, Miss::Unstarted) && !tail {
                // The plain path with no worker: the deterministic deadline would wait for its far
                // end (it decides nothing without a worker), so the block's own deadline is now.
                // Bed has no worker and no cost history: `Unstarted` whatever the clock says.
                rig.eng.clock_deadline();
                rig.eng.set_strip_deadline(Some(Duration::ZERO));
            } else {
                // Missing: the deadline comes once only Bed is unresolved; after, every strip is
                // waited for.
                let held = [at];
                rig.eng.hold_until_alone(if b < MISSED { &held[..] } else { &[] });
            }
            got.push(block(&mut rig, b));
            outcomes.push(rig.eng.strip_outcomes()[at]);
            paths.push(rig.eng.strip_faults().unwrap().snapshot().render_path & 0xff);
        }
        rig.eng.clock_deadline();
        release.store(false, Ordering::Release);
        let PlanRig { eng, .. } = rig;
        drop(eng.into_retired());
        (got, outcomes, paths)
    });
    MixEngine::force_tail(crate::graph::TAIL_DEFAULT);
    let path = if tail { PATH_TAIL } else { PATH_WORKERS };
    assert!(paths.iter().all(|p| *p == path), "every block on path {path}: {paths:?}");
    let missed: Vec<Outcome> = match miss {
        Miss::Held => std::iter::once(Outcome::Overrun(OverrunCause::Late))
            .chain(std::iter::repeat_n(Outcome::Overrun(OverrunCause::Busy), MISSED - 1))
            .collect(),
        Miss::Unstarted => vec![Outcome::Overrun(OverrunCause::Unstarted); MISSED],
    };
    assert_eq!(outcomes[..MISSED].iter().map(|o| o.unwrap()).collect::<Vec<_>>(), missed, "Bed misses its first blocks: {outcomes:?}");
    assert!(outcomes[MISSED..].iter().all(|o| matches!(o, Some(Outcome::Mixed | Outcome::Inline))), "then renders: {outcomes:?}");
    compare(&got, &want, &format!("{what}{miss:?}, {workers} workers, {}", if tail { "tail graph" } else { "render workers" }));
}

/// `got` equals `want` block for block: Main's arrival and the monitored output, sample for sample.
fn compare(got: &[(Vec<f32>, usize)], want: &[(Vec<f32>, usize)], what: &str) {
    let arrivals: Vec<usize> = got.iter().map(|(_, a)| *a).collect();
    for (b, ((o, a), (w, wa))) in got.iter().zip(want).enumerate() {
        assert!(
            a == wa && o == w,
            "{what}: block {b}: Main arrives at {a} (want {wa}); Monitor is first heard at sample {:?} (want {:?}); \
             Main's arrival per block: {arrivals:?}",
            onset(got),
            onset(want),
        );
    }
}

macro_rules! counts {
    ($($name:ident: $miss:expr, $workers:expr, $tail:expr;)*) => {
        $(
            #[test]
            fn $name() {
                run($miss, $workers, $tail);
            }
        )*
    };
}

counts! {
    a_strip_held_on_1_worker_keeps_its_latency_in_mains_compensation: Miss::Held, 1, false;
    a_strip_held_on_2_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 2, false;
    a_strip_held_on_4_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 4, false;
    a_strip_held_on_8_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 8, false;
    an_unstarted_strip_keeps_its_latency_in_mains_compensation: Miss::Unstarted, 0, false;
    on_the_tail_graph_a_strip_held_on_1_worker_keeps_its_latency_in_mains_compensation: Miss::Held, 1, true;
    on_the_tail_graph_a_strip_held_on_2_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 2, true;
    on_the_tail_graph_a_strip_held_on_4_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 4, true;
    on_the_tail_graph_a_strip_held_on_8_workers_keeps_its_latency_in_mains_compensation: Miss::Held, 8, true;
    on_the_tail_graph_an_unstarted_strip_keeps_its_latency_in_mains_compensation: Miss::Unstarted, 0, true;
}

/// Blocks Bed plays its plain gain before the change.
const BEFORE: usize = 4;

/// After an insert change: Bed plays an [`OLD`]-sample insert, then the next plan replaces it with a
/// fresh 2,400-sample one, and Bed's first render under that plan misses (held on a worker:
/// `Late`, then `Busy`). The adoption moves Bed's running state into the new strip, with the figure
/// its old chain reported ([`OLD`]); Main's compensation counts the new chain's 2,400 from the plan's
/// first block, as the serial reference (where Bed renders) does. A device change or a reset
/// reaches the delay walk the same way: an adoption whose new chain has not rendered yet.
fn after_an_insert_change(workers: usize, tail: bool) {
    let _switch = crate::strip_pool::switches();
    MixEngine::force_tail(tail);
    let want = {
        let (mut rig, _, next) = rig_before_a_change(&Arc::default());
        let mut out: Vec<(Vec<f32>, usize)> = (0..BEFORE).map(|b| block(&mut rig, b)).collect();
        rig.publish(&next);
        out.extend((BEFORE..BLOCKS).map(|b| block(&mut rig, b)));
        out
    };
    assert!(want[..BEFORE].iter().all(|(_, a)| *a == OWN) && want[BEFORE..].iter().all(|(_, a)| *a == BED), "the reference: {want:?}");
    let hold = Arc::new(AtomicBool::new(false));
    let (mut rig, bed, next) = rig_before_a_change(&hold);
    assert_eq!(rig.eng.start_render_workers_with(16, workers), workers);
    let release = Arc::clone(&hold);
    let (got, outcomes, paths) = as_callback(move || {
        rig.eng.set_block_deadline(None);
        rig.eng.set_strip_deadline(Some(STALL));
        let (mut got, mut outcomes, mut paths) = (Vec::new(), Vec::new(), Vec::new());
        for b in 0..BLOCKS {
            if b == BEFORE {
                rig.publish(&next);
                assert!(rig.fakes.is_empty(), "the new insert is a fresh instance: the latent one");
                release.store(true, Ordering::Release);
            }
            let at = rig.eng.strip_index(bed).unwrap();
            if b == BEFORE + MISSED {
                release.store(false, Ordering::Release);
                let t0 = Instant::now();
                while rig.eng.strip_claimed(at) {
                    assert!(t0.elapsed() < STALL, "the worker never returned");
                    std::thread::yield_now();
                }
            }
            let held = [at];
            let missing = (BEFORE..BEFORE + MISSED).contains(&b);
            rig.eng.hold_until_alone(if missing { &held[..] } else { &[] });
            got.push(block(&mut rig, b));
            outcomes.push(rig.eng.strip_outcomes()[at]);
            paths.push(rig.eng.strip_faults().unwrap().snapshot().render_path & 0xff);
        }
        rig.eng.clock_deadline();
        release.store(false, Ordering::Release);
        let PlanRig { eng, .. } = rig;
        drop(eng.into_retired());
        (got, outcomes, paths)
    });
    MixEngine::force_tail(crate::graph::TAIL_DEFAULT);
    let path = if tail { PATH_TAIL } else { PATH_WORKERS };
    assert!(paths.iter().all(|p| *p == path), "every block on path {path}: {paths:?}");
    let missed = [Outcome::Overrun(OverrunCause::Late), Outcome::Overrun(OverrunCause::Busy), Outcome::Overrun(OverrunCause::Busy)];
    assert_eq!(outcomes[BEFORE..BEFORE + MISSED].iter().map(|o| o.unwrap()).collect::<Vec<_>>(), missed, "{outcomes:?}");
    assert!(
        outcomes
            .iter()
            .enumerate()
            .filter(|(b, _)| !(BEFORE..BEFORE + MISSED).contains(b))
            .all(|(_, o)| matches!(o, Some(Outcome::Mixed | Outcome::Inline))),
        "Bed renders in every other block: {outcomes:?}"
    );
    compare(&got, &want, &format!("after an insert change, {workers} workers, {}", if tail { "tail graph" } else { "render workers" }));
}

macro_rules! changes {
    ($($name:ident: $workers:expr, $tail:expr;)*) => {
        $(
            #[test]
            fn $name() {
                after_an_insert_change($workers, $tail);
            }
        )*
    };
}

changes! {
    after_an_insert_change_a_strip_held_on_1_worker_counts_its_new_latency: 1, false;
    after_an_insert_change_a_strip_held_on_2_workers_counts_its_new_latency: 2, false;
    after_an_insert_change_a_strip_held_on_4_workers_counts_its_new_latency: 4, false;
    after_an_insert_change_a_strip_held_on_8_workers_counts_its_new_latency: 8, false;
    on_the_tail_graph_after_an_insert_change_a_strip_held_on_1_worker_counts_its_new_latency: 1, true;
    on_the_tail_graph_after_an_insert_change_a_strip_held_on_8_workers_counts_its_new_latency: 8, true;
}

/// A multi-output instrument ("Drums", [`BED`] samples of instrument latency, silent: its one
/// impulse is past the run) whose second output a receiving aux takes and plays into Main; its
/// main output goes to a bus nothing reads, so Main's compensation counts Drums' latency only
/// through the taken output's arrival (`Strip::head`). With Monitor and the two muted monitoring
/// tracks: four phase-1 strips, so the pool path.
fn taken_output_rig(_: &Arc<AtomicBool>) -> (PlanRig, TrackId) {
    use crate::outputs_tests::{MultiOut, Seen, scene};
    let (mut s, src, rs) = scene();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s.track_mut(rs[1]).unwrap().mixer.output = Route::Main;
    let mon = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Monitor"));
    let m = s.track_mut(mon).unwrap();
    m.mixer.input_monitor = true;
    m.mixer.inserts[0] = Some(Insert::new("gain"));
    for name in ["One", "Two"] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let t = s.track_mut(t).unwrap();
        t.mixer.input_monitor = true;
        t.mixer.mute = true;
    }
    let drums = MultiOut::new(BED, Some(1 << 40), Seen::default());
    let mut rig = PlanRig::new(BLOCK).fake(src, INSTRUMENT_SLOT, drums).fake(mon, 0, delay());
    rig.publish(&s);
    rig.eng.input = vec![vec![INPUT; BLOCK]];
    (rig, src)
}

/// Review of b608fcfc (#837, the `head` gap): a source whose first renders miss (`Unstarted`: no
/// worker, no cost history) keeps its taken outputs' arrival, its instrument's latency, in the
/// delay walk, so the receiving track and Main's compensation are as in the serial render from the
/// first block (Main at [`BED`], Monitor first heard there), never 0 then a crossfade.
#[test]
fn an_unstarted_source_keeps_its_taken_outputs_arrival_in_mains_compensation() {
    run_session(Miss::Unstarted, 0, false, taken_output_rig, BED, "taken output, ");
}

#[test]
fn on_the_tail_graph_an_unstarted_source_keeps_its_taken_outputs_arrival_in_mains_compensation() {
    run_session(Miss::Unstarted, 0, true, taken_output_rig, BED, "taken output, ");
}

/// Bed's compressor lookahead as saved (10 ms: 480 samples at 48 kHz) and as its Read automation
/// lane holds it from sample zero (5 ms: 240, the monitored strip's own latency).
const SAVED_MS: f32 = 10.0;
const LANE_MS: f32 = 5.0;
/// Low Latency's limit: far above every path here, so it bypasses nothing.
const NO_BYPASS_MS: f64 = 1_000.0;

/// [`session`] with Bed's latency from a built-in compressor (slot A, a real instance) whose saved
/// lookahead its automation lane overrides from sample zero, held on its worker by a zero-latency
/// insert after it (slot B). Published under Low Latency, whose compile applies the saved values to
/// a fresh instance before any render (so it reports the saved lookahead until the lane's value is
/// applied): the case a block-start parameter changes the figure the chain reports.
fn lookahead_rig(hold: &Arc<AtomicBool>) -> (PlanRig, TrackId) {
    use transit_model::{AutoParam, AutomationLane, AutomationMode, AutomationPoint};
    let (mut s, bed, mon) = session();
    let t = s.track_mut(bed).unwrap();
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), SAVED_MS);
    t.mixer.inserts[0] = Some(comp);
    t.mixer.inserts[1] = Some(Insert::new("gain"));
    t.mixer.automation_mode = AutomationMode::Read;
    let mut lane = AutomationLane::new(AutoParam::Plugin { slot: 0, param: "lookahead".into() });
    lane.points.push(AutomationPoint { at: 0, value: LANE_MS });
    t.automation.push(lane);
    let gate = Hold { inner: gain(), latency: 0, hold: Arc::clone(hold), entered: Arc::default() };
    let mut rig = PlanRig::new(BLOCK).fake(bed, 1, gate).fake(mon, 0, delay());
    rig.comp.set_low_latency(Some(NO_BYPASS_MS));
    rig.publish(&s);
    rig.eng.input = vec![vec![INPUT; BLOCK]];
    (rig, bed)
}

/// Review finding 1 (#837): the figure a block's preparation notes for a strip is the one a render
/// of that block reports, its block-start parameters applied: Bed's compressor at its lane's 5 ms
/// (240), never its saved 10 ms (480), while Bed's first renders miss. The serial render has Main
/// arrive at 240 in every block; a figure of 480 makes Monitor late, then a crossfade back.
fn block_start_lookahead(miss: Miss, workers: usize, tail: bool) {
    run_session(miss, workers, tail, lookahead_rig, OWN, "block-start lookahead, ");
}

macro_rules! lookahead {
    ($($name:ident: $miss:expr, $workers:expr, $tail:expr;)*) => {
        $(
            #[test]
            fn $name() {
                block_start_lookahead($miss, $workers, $tail);
            }
        )*
    };
}

lookahead! {
    a_held_strip_counts_its_lookahead_at_the_lanes_block_start_value_on_1_worker: Miss::Held, 1, false;
    a_held_strip_counts_its_lookahead_at_the_lanes_block_start_value_on_2_workers: Miss::Held, 2, false;
    a_held_strip_counts_its_lookahead_at_the_lanes_block_start_value_on_4_workers: Miss::Held, 4, false;
    a_held_strip_counts_its_lookahead_at_the_lanes_block_start_value_on_8_workers: Miss::Held, 8, false;
    an_unstarted_strip_counts_its_lookahead_at_the_lanes_block_start_value: Miss::Unstarted, 0, false;
    on_the_tail_graph_a_held_strip_counts_its_lookahead_at_the_lanes_block_start_value_on_1_worker: Miss::Held, 1, true;
    on_the_tail_graph_a_held_strip_counts_its_lookahead_at_the_lanes_block_start_value_on_8_workers: Miss::Held, 8, true;
    on_the_tail_graph_an_unstarted_strip_counts_its_lookahead_at_the_lanes_block_start_value: Miss::Unstarted, 0, true;
}

/// The block's `S` (ADR 0072 definition 4) for a run of [`BLOCKS`] blocks.
fn s_of(rig: &mut PlanRig) -> Vec<usize> {
    (0..BLOCKS)
        .map(|b| {
            block(rig, b);
            rig.eng.heard_block().s
        })
        .collect()
}

/// On the recording-placement line a strip's latency terms observe what its render counts (ADR
/// 0072 definition 4 (c)), and the render starts the strip's sum again. The block's preparation
/// (#837) reads the chain's latency WITHOUT observing it: were it to observe, a strip whose render
/// misses the block (here taken back unrendered, `Unstarted`, so it stays home and is gathered)
/// would add its terms once more in every missed block with no render to reset them, and the
/// block's `S` would grow past the serial render's: an approximate bound wider than any delay
/// held. The latency here is a latent instrument's (the head of the strip, where an External
/// Instrument's and a frozen track's are counted) and a latent insert's.
#[test]
fn a_strip_whose_render_misses_the_block_adds_its_latency_terms_to_s_at_most_once() {
    for (make, what) in [(taken_output_rig as MakeRig, "latent instrument"), (rig as MakeRig, "latent insert")] {
        let _switch = crate::strip_pool::switches();
        MixEngine::force_tail(false);
        let want = s_of(&mut make(&Arc::default()).0);
        let (mut rig, bed) = make(&Arc::default());
        assert_eq!(rig.eng.start_render_workers_with(16, 0), 0);
        let at = rig.eng.strip_index(bed).unwrap();
        let (got, outcomes) = as_callback(move || {
            let (mut got, mut outcomes) = (Vec::new(), Vec::new());
            for b in 0..BLOCKS {
                if b < MISSED {
                    // No worker and no cost history: taken back unrendered whatever the clock says.
                    rig.eng.clock_deadline();
                    rig.eng.set_strip_deadline(Some(Duration::ZERO));
                } else {
                    if b == MISSED {
                        rig.eng.set_strip_cost(at, Duration::from_nanos(1));
                    }
                    rig.eng.set_strip_deadline(Some(STALL));
                    rig.eng.hold_until_alone(&[]);
                }
                block(&mut rig, b);
                got.push(rig.eng.heard_block().s);
                outcomes.push(rig.eng.strip_outcomes()[at]);
            }
            rig.eng.clock_deadline();
            let PlanRig { eng, .. } = rig;
            drop(eng.into_retired());
            (got, outcomes)
        });
        assert!(
            outcomes[..MISSED].iter().all(|o| *o == Some(Outcome::Overrun(OverrunCause::Unstarted))),
            "{what}: the strip misses its first blocks: {outcomes:?}"
        );
        assert!(want.iter().all(|s| *s >= BED), "{what}: the serial render counts the strip's latency in S: {want:?}");
        for (b, (g, w)) in got.iter().zip(&want).enumerate() {
            assert!(
                g <= w,
                "{what}: block {b}: S is {g}, past the serial render's {w}: the missed strip's terms were added again; S per block {got:?}, serial {want:?}"
            );
        }
    }
}
