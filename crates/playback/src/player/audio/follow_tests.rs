//! Clock follow slice 1, checkpoint 1b, end to end: a scripted source through the worker-side feed
//! (`ingress/follow_feed.rs`) and the slot into the real audio callback, block by block (rig builds
//! only). The source: Clocks at 120 BPM with up to 0.5 ms of arrival jitter, the device's Start,
//! a step to 180 BPM, its Stop. The device clock is the test's linear presentation map (output
//! frame `f` is presented at `BASE + f / 48 kHz`); each callback runs `LATENCY` before its first
//! frame is presented and sees the inputs that arrived by then. No wall clock is read.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::follow::{Arrangement, FollowSlot};
use super::tests::{fixture_session, make};
use super::*;
use crate::player::ingress::follow_feed::{FeedConfig, FollowFeed};
use transit_midi_io::{ClockPulse, TransportEnvelope};
use transit_model::Session;

const RATE: f64 = 48_000.0;
const BLOCK: usize = 256;
const BASE: u64 = 1_000_000_000;
/// A callback runs this long before its first frame is presented.
const LATENCY: u64 = 5_000_000;
const P120: f64 = 60e9 / (24.0 * 120.0);
const P180: f64 = 60e9 / (24.0 * 180.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    Clock,
    Start,
    Stop,
}

/// The script: half a second of Clocks while stopped, the Start 1 ms before a Clock, `beats120`
/// beats at 120 and `beats180` at 180, and the Stop 2 ms after the last Clock (when `stop`).
/// Returns the inputs by arrival and the nominal (unjittered) time of every Clock after the Start.
fn script(beats120: u64, beats180: u64, jitter_ns: u64, stop: bool) -> (Vec<(u64, Ev)>, Vec<u64>) {
    let mut out = Vec::new();
    let mut running = Vec::new();
    let mut t = BASE as f64;
    let mut rng = 0x2545_f491_4f6c_dd1du64;
    let mut jitter = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % (2 * jitter_ns + 1)
    };
    for _ in 0..24 {
        out.push((t as u64 + jitter(), Ev::Clock));
        t += P120;
    }
    out.push((t as u64 - 1_000_000, Ev::Start));
    for k in 0..24 * (beats120 + beats180) {
        running.push(t as u64);
        out.push((t as u64 + jitter(), Ev::Clock));
        t += if k < 24 * beats120 { P120 } else { P180 };
    }
    if stop {
        out.push((*running.last().unwrap() + 2_000_000, Ev::Stop));
    }
    out.sort_by_key(|(at, _)| *at);
    (out, running)
}

struct Run {
    audio: Audio,
    control: Control<Command, ActionResult>,
    feed: FollowFeed,
    left: Vec<f32>,
    seq: u64,
    next: usize,
    /// Heap use of the callbacks measured ([`Run::block`] with `measure`).
    heap: Vec<transit_rt::testing::AllocStats>,
}

/// Host time presenting output frame `f`.
fn presented(f: u64) -> u64 {
    BASE + (f as f64 * 1e9 / RATE) as u64
}

impl Run {
    fn new() -> Self {
        let mut s = Session::default();
        s.edit.click = true;
        let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(s));
        control.service(&mut make);
        let slot = Arc::new(FollowSlot::default());
        audio.set_follow(Some(Arc::clone(&slot)));
        let feed = FollowFeed::new(FeedConfig { input: 1, generation: 1 }, slot);
        external::FRAME_PRESENTATION.set(Some(BASE));
        Self { audio, control, feed, left: Vec::new(), seq: 0, next: 0, heap: Vec::new() }
    }

    fn push(&mut self, ev: Ev, at: u64) {
        self.seq += 1;
        let seq = self.seq;
        match ev {
            Ev::Clock => self.feed.clock(ClockPulse { seq, ordinal: seq, host_ns: at }),
            Ev::Start | Ev::Stop => {
                let mut bytes = [0; 13];
                bytes[0] = if ev == Ev::Start { 0xfa } else { 0xfc };
                self.feed.transport(&TransportEnvelope { bytes, len: 1, seq, host_arrival_ns: at });
            }
        }
    }

    /// The output frame the next callback starts with.
    fn next_frame(&self) -> u64 {
        self.audio.transport.timeline.next_output()
    }

    /// Feeds what arrived before the next callback runs, then runs it (`measure`: under the
    /// allocation counter).
    fn block(&mut self, script: &[(u64, Ev)], measure: bool) {
        let now = presented(self.next_frame()).saturating_sub(LATENCY);
        while let Some(&(at, ev)) = script.get(self.next).filter(|(at, _)| *at <= now) {
            self.push(ev, at);
            self.next += 1;
        }
        self.feed.apply();
        let mut out = [0.0f32; BLOCK * 2];
        let mut fill = || self.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        if measure {
            let ((), heap) = transit_rt::testing::measure(fill);
            self.heap.push(heap);
        } else {
            fill();
        }
        self.left.extend(out.iter().step_by(2));
        self.control.service(&mut make);
    }

    /// Click onsets: output frames where the signal rises above the threshold after quiet.
    fn onsets(&self) -> Vec<u64> {
        let (threshold, quiet) = (0.02f32, 480usize);
        let mut onsets = Vec::new();
        let mut below = quiet;
        for (f, x) in self.left.iter().enumerate() {
            if x.abs() > threshold {
                if below >= quiet {
                    onsets.push(f as u64);
                }
                below = 0;
            } else {
                below += 1;
            }
        }
        onsets
    }
}

/// Each onset's received beat (the nearest 24th Clock after the Start, by nominal time) and its
/// phase error in nanoseconds (onset presentation minus that beat).
fn errors(onsets: &[u64], running: &[u64]) -> Vec<(usize, i64)> {
    let beats: Vec<i64> = running.iter().step_by(24).map(|&b| b as i64).collect();
    onsets
        .iter()
        .map(|&f| {
            let at = presented(f) as i64;
            let (b, beat) = beats.iter().enumerate().min_by_key(|(_, b)| (at - **b).unsigned_abs()).unwrap();
            (b, at - beat)
        })
        .collect()
}

/// Playback starts at the Start's first Clock, on phase; the click lands on the received beats with
/// an error that is bounded and does not accumulate over 300 beats at 120 and 120 at 180; the
/// Stop stops with no later Clock; the callback allocates nothing while following.
#[test]
fn followed_start_clock_and_stop_drive_the_click_on_the_received_beats() {
    let (beats120, beats180) = (300usize, 120usize);
    let (script, running) = script(beats120 as u64, beats180 as u64, 500_000, true);
    let stop_at = script.iter().find(|(_, e)| *e == Ev::Stop).unwrap().0;
    let mut run = Run::new();
    // Nothing plays until the callback has seen the Start's first Clock.
    let block_ns = (BLOCK as f64 * 1e9 / RATE) as u64;
    while !run.audio.transport.playing {
        let shown = presented(run.next_frame());
        run.block(&script, false);
        assert!(shown < BASE + 3_000_000_000, "never started");
        if run.audio.transport.playing {
            assert!(shown >= running[0] + LATENCY, "started before the callback could have seen the Start's first Clock");
            assert!(shown < running[0] + LATENCY + block_ns, "started later than the first callback after the Start's first Clock");
            assert!(matches!(run.audio.follow.arrangement, Arrangement::Playing { .. }));
            assert!(run.audio.follow.error.abs() < 1e-9, "the start is on phase by construction: {}", run.audio.follow.error);
        }
    }
    let start_frame = run.left.len() as u64 - BLOCK as u64;
    // Steady following under the allocation counter.
    for _ in 0..400 {
        run.block(&script, true);
    }
    while presented(run.next_frame()) < stop_at + 1_000_000_000 {
        run.block(&script, false);
    }
    assert!(run.heap.iter().all(|h| h.is_zero()), "following allocated on the callback");
    assert!(!run.audio.transport.playing, "the Stop did not stop playback");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (1, 1));
    // The Stop: the first callback that saw it stopped; no click after it.
    let onsets: Vec<u64> = run.onsets().into_iter().filter(|&f| f >= start_frame).collect();
    let last = *onsets.last().unwrap();
    assert!(presented(last) < stop_at + LATENCY + block_ns, "a click after the Stop: {}", presented(last) as i64 - stop_at as i64);
    let errs = errors(&onsets, &running);
    // Every beat once, in order, from the first (the start block's first frame is a fraction of a
    // tick after the downbeat, so the first click rings from its start).
    let beats: Vec<usize> = errs.iter().map(|(b, _)| *b).collect();
    assert_eq!(beats, (0..beats120 + beats180).collect::<Vec<_>>(), "every received beat clicks once");
    let ms = |ns: i64| ns as f64 / 1e6;
    let window = |from: usize, to: usize| {
        let e: Vec<i64> = errs[from..to].iter().map(|(_, e)| *e).collect();
        let mean = e.iter().sum::<i64>() as f64 / e.len() as f64;
        let worst = e.iter().map(|x| x.unsigned_abs()).max().unwrap();
        (ms(mean as i64), ms(worst as i64))
    };
    let early = window(4, 54);
    let late = window(beats120 - 50, beats120);
    let after = window(beats120 + 24, beats120 + beats180);
    eprintln!("phase error (ms, mean / worst): 120 early {early:?}, 120 late {late:?}, 180 after the step {after:?}");
    // MEASURED (see the coordination note); the bounds are the test's, not a product threshold.
    assert!(early.1 < BOUND_MS && late.1 < BOUND_MS && after.1 < BOUND_MS, "phase error beyond {BOUND_MS} ms");
    assert!((late.0 - early.0).abs() < DRIFT_MS, "the phase error accumulated: {early:?} then {late:?}");
}

/// The bound on any beat's phase error after settling, in ms (test bound, PROPOSED from the
/// measurement).
const BOUND_MS: f64 = 2.0;
/// The bound on the change of the mean error over 250 beats at a steady tempo, in ms.
const DRIFT_MS: f64 = 0.5;

/// Clocks stop arriving: playback runs on at the last rate (no expiry, nothing stops it) until the
/// master's Stop, which stops at once; a second Stop changes nothing (no rewind).
#[test]
fn clock_silence_runs_on_until_a_stop_and_a_second_stop_changes_nothing() {
    let (mut script, running) = script(8, 0, 0, false);
    let silent_from = *running.last().unwrap();
    let stop = silent_from + 3_000_000_000;
    script.push((stop, Ev::Stop));
    script.push((stop + 500_000_000, Ev::Stop));
    let mut run = Run::new();
    // Until the callback has adopted the last Clock (it runs `LATENCY` ahead of its presentation).
    while presented(run.next_frame()) < silent_from + LATENCY + 50_000_000 {
        run.block(&script, false);
    }
    assert!(run.audio.transport.playing);
    let rate = run.audio.follow.v_seg;
    while presented(run.next_frame()) < stop {
        run.block(&script, false);
        assert!(run.audio.transport.playing, "playback stopped while the clock was silent");
        assert!((run.audio.follow.v_seg - rate).abs() < 1e-15, "the rate moved with no Clock");
    }
    while presented(run.next_frame()) < stop + LATENCY + 100_000_000 {
        run.block(&script, false);
    }
    assert!(!run.audio.transport.playing, "the master's Stop did not stop the silent run");
    let parked = run.audio.transport.render_position;
    while presented(run.next_frame()) < stop + 1_000_000_000 {
        run.block(&script, false);
    }
    assert_eq!((run.audio.transport.playing, run.audio.transport.render_position), (false, parked), "the second Stop moved the transport");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (1, 1));
}
