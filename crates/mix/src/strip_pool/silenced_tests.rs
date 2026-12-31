//! A plug-in taken out on a render worker. The strips here are rendered by the workers, never by
//! the callback (they have no cost history, so the callback does not render them inline, and
//! every block waits for all of them), and each plug-in records the thread it ran on, so the
//! tests prove where the failing block ran: the strip is silenced there as on the callback, at 1,
//! 2, 4 and 8 workers, and the reset brings it back, also when a worker still holds the strip at
//! the reset. The same session through the task graph that also mixes the bus tail, where the
//! callback renders strips beside the workers, is silenced, named and reset the same way.
//!
//! Deterministic: the workers are waited for by the deterministic deadline
//! (`MixEngine::hold_until_alone`), the held strip is released by the test, and the only clock is
//! a stall bound that turns a hang into a failure.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::graph_tests::{Hold, STALL, as_callback};
use super::*;
use crate::render_path::{PATH_TAIL, PATH_WORKERS};
use crate::tests::PlanRig;
use std::sync::Mutex;
use std::thread::ThreadId;
use transit_audio_io::AudioBuffer;
use transit_model::{Insert, SourceAudio, SourceId};

const BLOCK: usize = 256;
const LEN: usize = 48_000;
const STRIPS: usize = 6;
/// What the insert behind strip 4's failing insert adds to every sample, whatever it is handed.
const HUM: f32 = 0.125;

/// The thread each call of a strip's plug-in ran on: `(strip, call, thread)`.
type Seen = Arc<Mutex<Vec<(usize, u64, ThreadId)>>>;

/// Passes its input with `hum` added, records where each call ran, and writes NaN on the calls in
/// `fail`.
struct Marked {
    inner: Box<dyn Plugin>,
    strip: usize,
    fail: &'static [u64],
    hum: f32,
    call: u64,
    seen: Seen,
}

impl Plugin for Marked {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.seen.lock().unwrap().push((self.strip, self.call, std::thread::current().id()));
        io[0][..frames].iter_mut().for_each(|x| *x += self.hum);
        if self.fail.contains(&self.call) {
            io[0][3] = f32::NAN;
        }
        self.call += 1;
    }
}

fn gain() -> Box<dyn Plugin> {
    crate::create_instance("gain", None, 48_000.0, BLOCK, 1).unwrap().plugin
}

/// A mono track playing `level`, with one insert.
fn dc_track(s: &mut Session, k: usize, level: f32) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let src = SourceId(900 + k as u64);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; LEN]] })));
    let id = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", src, 0, 0, LEN as i64));
    track.mixer.inserts[0] = Some(Insert::new("gain"));
    t
}

/// One block: Main's left channel.
fn block(rig: &mut PlanRig, b: usize) -> Vec<f32> {
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    rig.eng.render_active((b * BLOCK) as i64, BLOCK, &mut out);
    out.swap_remove(0)
}

fn all(out: &[f32], want: f32) -> bool {
    out.iter().all(|x| (x - want).abs() < 1e-6)
}

fn contained(rig: &PlanRig, t: TrackId) -> Option<(usize, ContainedCause)> {
    rig.eng.meters().find(|(id, _)| *id == t).and_then(|(_, m)| m.contained).map(|c| (c.slot, c.cause))
}

/// Six strips, each with its own level; strips 1 and 4 put out NaN in their fourth block and again
/// in the third block after the reset, and strip 4 has a second insert behind the failing one
/// that adds a hum to whatever it is handed. Every plug-in call runs on a render worker. From
/// the failing block on Main carries the other four strips exactly, with nothing of the hum; the
/// reset brings both back in its first block; the second failure silences them again.
fn a_failure_on_a_render_worker(workers: usize, tail: bool) {
    let _switch = crate::strip_pool::switches();
    MixEngine::force_tail(tail);
    const FAILING: [usize; 2] = [1, 4];
    let level = |k: usize| 0.5 / (1u32 << k) as f32 + if k == 4 { HUM } else { 0.0 };
    let mut s = Session::default();
    s.edit.click = false;
    let seen: Seen = Arc::default();
    let mut rig = PlanRig::new(BLOCK);
    let mut tracks = Vec::new();
    for k in 0..STRIPS {
        let t = dc_track(&mut s, k, 0.5 / (1u32 << k) as f32);
        let fail: &'static [u64] = if FAILING.contains(&k) { &[3, 6] } else { &[] };
        rig = rig.fake(t, 0, Marked { inner: gain(), strip: k, fail, hum: 0.0, call: 0, seen: Arc::clone(&seen) });
        if k == 4 {
            s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("gain"));
            rig = rig.fake(t, 1, Marked { inner: gain(), strip: k, fail: &[], hum: HUM, call: 0, seen: Arc::clone(&seen) });
        }
        tracks.push(t);
    }
    rig.publish(&s);
    assert_eq!(rig.eng.start_render_workers_with(16, workers), workers);
    let ids = tracks.clone();
    let (blocks, named, paths, callback) = as_callback(move || {
        rig.eng.set_block_deadline(None);
        rig.eng.set_strip_deadline(Some(STALL));
        let mut blocks = Vec::new();
        let mut paths = Vec::new();
        let mut named = Vec::new();
        let mut names = |rig: &PlanRig| named.push(ids.iter().map(|t| contained(rig, *t)).collect::<Vec<_>>());
        for b in 0..14 {
            if b == 8 {
                rig.eng.reset();
                names(&rig);
            }
            // No strip is held: every block waits for every strip, whichever thread renders it.
            rig.eng.hold_until_alone(&[]);
            blocks.push(block(&mut rig, b));
            paths.push(rig.eng.strip_faults().unwrap().snapshot().render_path & 0xff);
            if matches!(b, 2 | 3 | 7 | 8 | 13) {
                names(&rig);
            }
        }
        rig.eng.clock_deadline();
        let PlanRig { eng, .. } = rig;
        drop(eng.into_retired());
        (blocks, named, paths, std::thread::current().id())
    });
    MixEngine::force_tail(crate::graph::TAIL_DEFAULT);
    let path = if tail { PATH_TAIL } else { PATH_WORKERS };
    assert!(paths.iter().all(|p| *p == path), "{workers} workers: every block on path {path}: {paths:?}");

    // Where the plug-ins ran: never on the callback, on no more threads than there are workers.
    // (In the task graph the callback takes strips beside the workers, so there the path alone
    // is checked.)
    let seen = seen.lock().unwrap().clone();
    let threads: std::collections::HashSet<ThreadId> = seen.iter().map(|(_, _, t)| *t).collect();
    assert!(!seen.is_empty());
    if !tail {
        assert!(!threads.contains(&callback), "{workers} workers: a plug-in ran on the callback");
        assert!(threads.len() <= workers, "{workers} workers: {} threads rendered", threads.len());
        for k in FAILING {
            assert!(
                seen.iter().any(|(strip, call, t)| (*strip, *call) == (k, 3) && *t != callback),
                "{workers} workers: strip {k} failed on a worker"
            );
        }
    }

    // A mono strip reaches Main's left through the pan law: the first block gives the factor.
    let sum: f32 = (0..STRIPS).map(level).sum();
    let full = blocks[0][BLOCK - 1];
    assert!(full > 0.5 * sum && full <= sum, "all six strips play: {full}");
    let rest = full * (0..STRIPS).filter(|k| !FAILING.contains(k)).map(level).sum::<f32>() / sum;
    for (b, out) in blocks.iter().enumerate() {
        // Blocks 0 to 2 and, after the reset, 8 and 9 (the plug-ins' calls 4 and 5): everything.
        let want = if b < 3 || b == 8 || b == 9 { full } else { rest };
        assert!(all(out, want), "{workers} workers: block {b} is {} (want {want})", out[BLOCK - 1]);
    }
    let silenced: Vec<Option<(usize, ContainedCause)>> = (0..STRIPS).map(|k| FAILING.contains(&k).then_some((0, ContainedCause::Invalid))).collect();
    let none = vec![None; STRIPS];
    // After blocks 2, 3 and 7; at the reset; after blocks 8 and 13.
    assert_eq!(named, [none.clone(), silenced.clone(), silenced.clone(), none.clone(), none, silenced], "{workers} workers");
}

macro_rules! counts {
    ($($name:ident: $workers:expr, $tail:expr;)*) => {
        $(
            #[test]
            fn $name() {
                a_failure_on_a_render_worker($workers, $tail);
            }
        )*
    };
}

counts! {
    a_failure_on_a_render_worker_is_silenced_there_and_reset_with_1_worker: 1, false;
    a_failure_on_a_render_worker_is_silenced_there_and_reset_with_2_workers: 2, false;
    a_failure_on_a_render_worker_is_silenced_there_and_reset_with_4_workers: 4, false;
    a_failure_on_a_render_worker_is_silenced_there_and_reset_with_8_workers: 8, false;
    a_failure_in_the_tail_graph_is_silenced_and_reset_with_2_workers: 2, true;
    a_failure_in_the_tail_graph_is_silenced_and_reset_with_8_workers: 8, true;
}

/// A reset while a render worker still holds a silenced strip. Strip 0's first insert fails in its
/// third block; in the fifth the worker is held inside the insert behind it, the block ends
/// without the strip, and the reset comes while the strip is away. Released, the strip is reset
/// when it is back: its plug-in runs again and it plays as before, with nothing named.
#[test]
fn a_reset_reaches_a_silenced_strip_a_render_worker_still_holds() {
    let _switch = crate::strip_pool::switches();
    MixEngine::force_tail(false);
    let mut s = Session::default();
    s.edit.click = false;
    let seen: Seen = Arc::default();
    let bed = dc_track(&mut s, 0, 0.5);
    s.track_mut(bed).unwrap().mixer.inserts[1] = Some(Insert::new("gain"));
    for name in ["One", "Two", "Three"] {
        // Pinned to the callback (they read the input) and muted: the pool path, with the one
        // worker free for Bed.
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let t = s.track_mut(t).unwrap();
        t.mixer.input_monitor = true;
        t.mixer.mute = true;
    }
    let hold = Arc::new(AtomicBool::new(false));
    let mut rig = PlanRig::new(BLOCK).fake(bed, 0, Marked { inner: gain(), strip: 0, fail: &[2], hum: 0.0, call: 0, seen: Arc::clone(&seen) }).fake(
        bed,
        1,
        Hold { inner: gain(), latency: 0, hold: Arc::clone(&hold), entered: Arc::default() },
    );
    rig.publish(&s);
    rig.eng.input = vec![vec![0.0; BLOCK]];
    assert_eq!(rig.eng.start_render_workers_with(16, 1), 1);
    let at = rig.eng.strip_index(bed).unwrap();
    let release = Arc::clone(&hold);
    let (blocks, away, named, callback) = as_callback(move || {
        rig.eng.set_block_deadline(None);
        rig.eng.set_strip_deadline(Some(STALL));
        let mut blocks = Vec::new();
        let mut named = Vec::new();
        for b in 0..4 {
            rig.eng.hold_until_alone(&[]);
            blocks.push(block(&mut rig, b));
            named.push(contained(&rig, bed));
        }
        // The worker is held inside the insert behind the failed one: the block ends without Bed.
        release.store(true, Ordering::Release);
        rig.eng.hold_until_alone(&[at]);
        blocks.push(block(&mut rig, 4));
        let away = (rig.eng.strip_outcomes()[at], rig.eng.strip_claimed(at));
        rig.eng.reset();
        release.store(false, Ordering::Release);
        let t0 = Instant::now();
        while rig.eng.strip_claimed(at) {
            assert!(t0.elapsed() < STALL, "the worker never returned");
            std::thread::yield_now();
        }
        for b in 5..10 {
            rig.eng.hold_until_alone(&[]);
            blocks.push(block(&mut rig, b));
            named.push(contained(&rig, bed));
        }
        rig.eng.clock_deadline();
        let PlanRig { eng, .. } = rig;
        drop(eng.into_retired());
        (blocks, away, named, std::thread::current().id())
    });
    MixEngine::force_tail(crate::graph::TAIL_DEFAULT);
    let playing = blocks[1][BLOCK - 1];
    assert!(playing > 0.1 && all(&blocks[0], playing) && all(&blocks[1], playing), "Bed plays: {playing}");
    assert!(all(&blocks[2], 0.0) && all(&blocks[3], 0.0) && all(&blocks[4], 0.0), "silenced from its third block");
    assert_eq!(away, (Some(Outcome::Overrun(OverrunCause::Late)), true), "the fifth block ended with Bed still on the worker");
    let failed = Some((0, ContainedCause::Invalid));
    assert_eq!(named[..4], [None, None, failed, failed]);
    assert!(all(&blocks[8], playing) && all(&blocks[9], playing), "back after the reset: {} then {}", blocks[8][0], blocks[9][0]);
    assert_eq!(named[named.len() - 2..], [None, None], "and nothing is named");
    let seen = seen.lock().unwrap().clone();
    assert!(seen.iter().all(|(_, _, t)| *t != callback), "Bed is rendered by the worker throughout");
    assert!(seen.iter().any(|(_, call, _)| *call >= 3), "the failed plug-in runs again after the reset: {seen:?}");
}
