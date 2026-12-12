//! #808 (ADR 0068 decisions 2.2 and 4.1): a receiving track moved from one output of a multi-output
//! instrument to another output of the same width plays the new output from the first frame of the
//! first block after the adoption, as a fresh compilation of that session does. The receiver keeps
//! its bus and the bus keeps its width, so the plan's structure must identify each taken output by
//! its source and output index (`Desc::outputs`), and the routed set the instrument is handed
//! follows the routes. The switch is a hard cut at the block boundary of the adoption, as any
//! other input change of a track.
//!
//! Each scenario runs serially (no pool), on the pool path with no worker (0), with 1, 2, 4 and 8
//! render workers, and with the host's default count; each count is its own test.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::outputs_tests::{LEVELS, MultiOut, Seen, scene};
use crate::tests::PlanRig;
use transit_dsp::OutputSet;
use transit_model::OutputKey;

const BLOCK: usize = 64;
const NAMES: [&str; 3] = ["Snare", "Hat", "Tom"];
const WIDTHS: [u16; 3] = [1, 2, 2];
const SNARE: usize = 0;
const HAT: usize = 1;
const TOM: usize = 2;

/// How the strips render.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Workers {
    /// No pool: the callback renders every strip.
    Serial,
    /// The pool with exactly this many workers (0: the pool path with the callback rendering).
    Count(usize),
    /// The pool at the host's detected count (`start_render_workers`).
    Default,
}

/// The fake's output `k` (0 Snare, 1 Hat, 2 Tom) as the session names it.
fn key(k: usize) -> OutputKey {
    OutputKey { index: k as u32 + 1, id: Some(100 + k as u32 + 1), name: NAMES[k].into(), channels: WIDTHS[k] }
}

/// Output `k`'s samples for the block starting at fake frame `from` (zero latency).
fn shape(k: usize, from: u64) -> Vec<f32> {
    (from..from + BLOCK as u64).map(|n| LEVELS[k] * (1 + n % 5) as f32).collect()
}

/// The scene `base` with only the receivers in `takes` connected, each to the output given;
/// `heard` is routed to Main (its first channel reaches Main's left at unity), the others nowhere.
/// Every plan of a test derives from one `base`, so the instrument keeps its insert uid (a new
/// `scene` would be a fresh instrument, a new instance).
fn session(base: &(Session, TrackId, [TrackId; 3]), takes: &[(usize, usize)], heard: Option<usize>) -> (Session, TrackId, [TrackId; 3]) {
    let (mut s, src, rs) = base.clone();
    for (r, t) in rs.iter().enumerate() {
        let tr = s.track_mut(*t).unwrap();
        match takes.iter().find(|(x, _)| *x == r) {
            Some((_, k)) => tr.audio_from.as_mut().unwrap().output = key(*k),
            None => tr.audio_from = None,
        }
        tr.mixer.output = if heard == Some(r) { Route::Main } else { Route::None };
    }
    (s, src, rs)
}

/// A rig rendering with `workers`, the global render switches set per block and restored.
struct Run {
    rig: PlanRig,
    workers: Workers,
    pos: i64,
}

impl Run {
    fn new(workers: Workers, plugin: impl Plugin + 'static, src: TrackId) -> Self {
        Self::with_rig(workers, PlanRig::new(BLOCK).fake(src, INSTRUMENT_SLOT, plugin))
    }

    /// A run on `rig` (its fakes given), with `workers`.
    fn with_rig(workers: Workers, mut rig: PlanRig) -> Self {
        match workers {
            Workers::Serial => {}
            Workers::Count(n) => {
                rig.eng.start_render_workers_with(64, n);
            }
            Workers::Default => {
                rig.eng.start_render_workers(64);
            }
        }
        rig.eng.set_strip_deadline(Some(std::time::Duration::from_secs(60)));
        Run { rig, workers, pos: 0 }
    }

    fn publish(&mut self, s: &Session) {
        self.rig.publish(s);
        self.seed();
    }

    /// The pool admits a strip to a worker once it has a cost history (a new plan has none).
    fn seed(&mut self) {
        if !matches!(self.workers, Workers::Serial) {
            self.rig.eng.seed_strip_costs(std::time::Duration::from_nanos(1));
        }
    }

    fn switches(&self, on: bool) {
        if !matches!(self.workers, Workers::Serial) {
            MixEngine::force_graph(false);
            MixEngine::force_tail(false);
            MixEngine::force_serial(!on);
            if on {
                crate::render_pool::mark_audio_thread();
            } else {
                crate::render_pool::unmark_audio_thread();
            }
        }
    }

    /// Renders the next block: Main's left channel.
    fn block(&mut self) -> Vec<f32> {
        self.switches(true);
        let out = self.rig.render(self.pos);
        self.switches(false);
        assert_eq!(self.rig.eng.block_overruns(), 0, "{:?}: no strip may miss its deadline", self.workers);
        self.pos += BLOCK as i64;
        out[0].clone()
    }
}

/// Main's left channel of `blocks` blocks of `s` compiled fresh (a new plan and instance).
fn fresh(s: &Session, src: TrackId, blocks: usize) -> Vec<Vec<f32>> {
    let mut rig = PlanRig::new(BLOCK).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default()));
    rig.publish(s);
    (0..blocks).map(|b| rig.render((b * BLOCK) as i64)[0].clone()).collect()
}

/// Plays `plans` in turn, `per` blocks each, with `workers`; checks every block of every plan
/// against `want(plan, first frame)` and against a fresh compilation of that plan's session at the
/// same frames.
fn play(workers: Workers, src: TrackId, plans: &[Session], per: usize, want: &dyn Fn(usize, u64) -> Vec<f32>) {
    let _switch = crate::strip_pool::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut run = Run::new(workers, MultiOut::new(0, None, Seen::default()), src);
    let total = plans.len() * per;
    for (p, s) in plans.iter().enumerate() {
        run.publish(s);
        let reference = fresh(s, src, total);
        for b in 0..per {
            let at = p * per + b;
            let from = (at * BLOCK) as u64;
            let got = run.block();
            assert_eq!(got, want(p, from), "{workers:?}: plan {p}, block {b} (frames {from}..)");
            assert_eq!(got, reference[at], "{workers:?}: plan {p}, block {b}: a fresh compilation of the plan's session");
        }
    }
}

/// Hat, then Tom, then Hat again on the same receiver while playing: each block after an adoption
/// carries the new output from its first frame.
pub(crate) fn hat_to_tom_to_hat(workers: Workers) {
    let base = scene();
    let (hat, src, _) = session(&base, &[(1, HAT)], Some(1));
    let (tom, _, _) = session(&base, &[(1, TOM)], Some(1));
    let outs = [HAT, TOM, HAT];
    play(workers, src, &[hat.clone(), tom, hat], 2, &|p, from| shape(outs[p], from));
}

/// Two receivers swap Hat and Tom in one adoption: each plays its new output (checked one receiver
/// at a time, the other routed nowhere; the taps and routed set do not depend on that).
pub(crate) fn two_receivers_swap_outputs(workers: Workers) {
    let base = scene();
    for heard in [1, 2] {
        let (before, src, _) = session(&base, &[(1, HAT), (2, TOM)], Some(heard));
        let (after, _, _) = session(&base, &[(1, TOM), (2, HAT)], Some(heard));
        let outs = if heard == 1 { [HAT, TOM] } else { [TOM, HAT] };
        play(workers, src, &[before, after], 2, &|p, from| shape(outs[p], from));
    }
}

/// One adoption releases Tom from one receiver and moves the other from Hat to Tom.
pub(crate) fn moved_to_an_output_just_released(workers: Workers) {
    let base = scene();
    let (before, src, _) = session(&base, &[(1, HAT), (2, TOM)], Some(1));
    let (after, _, _) = session(&base, &[(1, TOM)], Some(1));
    let outs = [HAT, TOM];
    play(workers, src, &[before, after], 2, &|p, from| shape(outs[p], from));
}

/// A switch between outputs of different widths (mono Snare and stereo Hat on the stereo
/// receiver), both ways: each block matches a fresh compilation of its plan's session.
pub(crate) fn different_width_switch(workers: Workers) {
    let base = scene();
    let (hat, src, _) = session(&base, &[(1, HAT)], Some(1));
    let (snare, _, _) = session(&base, &[(1, SNARE)], Some(1));
    let outs = [HAT, SNARE, HAT];
    play(workers, src, &[hat.clone(), snare, hat], 2, &|p, from| shape(outs[p], from));
}

/// Undo of the switch: the earlier snapshot published again (what the engine's undo restores,
/// whole) brings Hat back from the first block after its adoption.
pub(crate) fn undo_of_the_switch(workers: Workers) {
    let base = scene();
    let (before, src, rs) = session(&base, &[(1, HAT)], Some(1));
    let snapshot = before.clone();
    let mut edited = before.clone();
    edited.track_mut(rs[1]).unwrap().audio_from.as_mut().unwrap().output = key(TOM);
    let outs = [HAT, TOM, HAT];
    play(workers, src, &[before, edited, snapshot], 2, &|p, from| shape(outs[p], from));
}

/// The routed set the instrument is handed follows the switch (decision 4.1): Hat's output
/// deactivated and Tom's activated at the adoption, and back.
pub(crate) fn activation_follows_the_switch(workers: Workers) {
    let base = scene();
    let _switch = crate::strip_pool::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (hat, src, _) = session(&base, &[(1, HAT)], Some(1));
    let (tom, _, _) = session(&base, &[(1, TOM)], Some(1));
    let (fake, sets, _) = crate::route_outputs_tests::routed_fake();
    let mut run = Run::new(workers, fake, src);
    let set = |k: usize| OutputSet::from_indices([k as u32 + 1]);
    for (s, want) in [(&hat, vec![set(HAT)]), (&tom, vec![set(HAT), set(TOM)]), (&hat, vec![set(HAT), set(TOM), set(HAT)])] {
        run.publish(s);
        run.block();
        assert_eq!(*sets.lock().unwrap(), want, "{workers:?}");
    }
}

/// Real-time rule: adopting the switch and playing the blocks after it allocates nothing on the
/// audio thread (the plans are compiled and reclaimed on the calling, control, side).
pub(crate) fn switch_allocates_nothing(workers: Workers) {
    let base = scene();
    let _switch = crate::strip_pool::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (hat, src, _) = session(&base, &[(1, HAT)], Some(1));
    let (tom, _, _) = session(&base, &[(1, TOM)], Some(1));
    let mut run = Run::new(workers, MultiOut::new(0, None, Seen::default()), src);
    run.publish(&hat);
    run.block();
    for (s, k) in [(&tom, TOM), (&hat, HAT)] {
        run.rig.issued += 1;
        let next = PlanGeneration::from_raw(run.rig.issued);
        let active = run.rig.comp.active();
        let mut env = run.rig.comp.compile(Arc::new(s.clone()), active, next, &mut |_, _| None).unwrap();
        let mut out = vec![vec![0.0f32; BLOCK]; run.rig.eng.main_channels().max(2)];
        let mut blocks = [[0.0f32; BLOCK]; 3];
        let (adopted, stats) = transit_rt::testing::measure(|| {
            let adopted = run.rig.eng.adopt_plan(&mut env);
            run.seed();
            for b in &mut blocks {
                *b = run.block_counted(&mut out);
            }
            adopted
        });
        run.rig.comp.reclaim(env);
        assert_eq!(adopted, Adoption::Adopted);
        assert_eq!(stats.allocs, 0, "{workers:?}: the adoption and the blocks after it allocated: {stats:?}");
        let from = (run.pos as u64) - 3 * BLOCK as u64;
        for (b, got) in blocks.iter().enumerate() {
            assert_eq!(got[..], shape(k, from + (b * BLOCK) as u64)[..], "{workers:?}: block {b} after the adoption");
        }
    }
}

impl Run {
    /// [`Run::block`] into `out`, prepared before counting, returning Main's left channel in a
    /// fixed array, so neither the render nor the copy allocates.
    fn block_counted(&mut self, out: &mut [Vec<f32>]) -> [f32; BLOCK] {
        self.switches(true);
        self.rig.eng.render_active(self.pos, BLOCK, out);
        self.switches(false);
        let mut first = [0.0f32; BLOCK];
        first.copy_from_slice(&out[0][..BLOCK]);
        self.pos += BLOCK as i64;
        first
    }
}

/// A second multi-output instrument: the fake with every taken output doubled (exactly), so its
/// samples tell it from the first source's.
struct Doubled(MultiOut);

impl Plugin for Doubled {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, block: usize, ch: usize) {
        self.0.prepare(sr, block, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        self.0.outputs()
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.0.process(io, frames);
    }
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        self.0.process_outputs(io, taps, frames);
        for c in taps.iter_mut().flat_map(|tap| tap.buf.iter_mut()) {
            for v in c.iter_mut().take(frames) {
                *v *= 2.0;
            }
        }
    }
}

/// A rig with source A (the plain fake) and source B (the doubled one).
fn two_source_rig(a: TrackId, b: TrackId) -> PlanRig {
    PlanRig::new(BLOCK).fake(a, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default())).fake(
        b,
        INSTRUMENT_SLOT,
        Doubled(MultiOut::new(0, None, Seen::default())),
    )
}

/// A receiver taking Hat of source A, then Hat of source B (the same output index and width, the
/// same receiving bus), then A again, while playing: each block after an adoption carries the new
/// source's output from its first frame, as a fresh compilation of that plan does. Kills a tap
/// identity without its source (only the output index and bus would compare equal).
pub(crate) fn receiver_moved_between_two_sources(workers: Workers) {
    let _switch = crate::strip_pool::SWITCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut base, a, rs) = scene();
    let unread = base.track(a).unwrap().mixer.output.clone();
    let b = base.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums 2"));
    {
        let t = base.track_mut(b).unwrap();
        t.instrument = Some(transit_model::Insert::new(crate::outputs_tests::PLUGIN));
        t.mixer.output = unread;
    }
    let (from_a, _, _) = session(&(base.clone(), a, rs), &[(1, HAT)], Some(1));
    let mut from_b = from_a.clone();
    from_b.track_mut(rs[1]).unwrap().audio_from.as_mut().unwrap().track = b;
    let plans = [(&from_a, 1.0f32), (&from_b, 2.0), (&from_a, 1.0)];
    let per = 2;
    let total = plans.len() * per;
    let mut run = Run::with_rig(workers, two_source_rig(a, b));
    for (p, (s, gain)) in plans.iter().enumerate() {
        run.publish(s);
        let mut fresh = two_source_rig(a, b);
        fresh.publish(s);
        let reference: Vec<Vec<f32>> = (0..total).map(|k| fresh.render((k * BLOCK) as i64)[0].clone()).collect();
        for k in 0..per {
            let at = p * per + k;
            let from = (at * BLOCK) as u64;
            let got = run.block();
            let want: Vec<f32> = shape(HAT, from).iter().map(|v| v * gain).collect();
            assert_eq!(got, want, "{workers:?}: plan {p}, block {k} (frames {from}..): source {}", if *gain == 1.0 { "A" } else { "B" });
            assert_eq!(got, reference[at], "{workers:?}: plan {p}, block {k}: a fresh compilation of the plan's session");
        }
    }
}

macro_rules! at_every_count {
    ($($name:ident),* $(,)?) => {$(
        mod $name {
            use super::Workers;
            #[test]
            fn serial() {
                super::$name(Workers::Serial);
            }
            #[test]
            fn workers_0() {
                super::$name(Workers::Count(0));
            }
            #[test]
            fn workers_1() {
                super::$name(Workers::Count(1));
            }
            #[test]
            fn workers_2() {
                super::$name(Workers::Count(2));
            }
            #[test]
            fn workers_4() {
                super::$name(Workers::Count(4));
            }
            #[test]
            fn workers_8() {
                super::$name(Workers::Count(8));
            }
            #[test]
            fn workers_default() {
                super::$name(Workers::Default);
            }
        }
    )*};
}

at_every_count!(
    hat_to_tom_to_hat,
    two_receivers_swap_outputs,
    moved_to_an_output_just_released,
    different_width_switch,
    undo_of_the_switch,
    activation_follows_the_switch,
    switch_allocates_nothing,
    receiver_moved_between_two_sources,
);
