//! Clock follow slice 1, end to end: a scripted source through the ingress worker's follower
//! (`ingress/follow_source.rs`, the one that also feeds the tempo display's readout) and the
//! callback's slot into the real audio callback, block by block . The source: Clocks at 120 BPM with up to 0.5 ms of arrival jitter, the device's Start,
//! a step to 180 BPM, its Stop. The device clock is the test's linear presentation map (output
//! frame `f` is presented at `BASE + f / 48 kHz`); each callback runs `LATENCY` before its first
//! frame is presented and sees the inputs that arrived by then. No wall clock is read.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::{Arrangement, FollowSlot, Presentation, Why};
use super::tests::{fixture_session, make};
use super::*;
use crate::player::follow::publish::{FollowState, Readout, ReadoutWriter};
use crate::player::follow::received::{Observed, WINDOW_INTERVALS};
use crate::player::ingress::follow_source::{FollowConfig, FollowSource};
use transit_midi_io::{ClockPulse, TransportEnvelope};
use transit_model::Session;

pub(super) const RATE: f64 = 48_000.0;
pub(super) const BLOCK: usize = 256;
pub(super) const BASE: u64 = 1_000_000_000;
/// A callback runs this long before its first frame is presented.
pub(super) const LATENCY: u64 = 5_000_000;
const P120: f64 = 60e9 / (24.0 * 120.0);
pub(super) const P180: f64 = 60e9 / (24.0 * 180.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ev {
    Clock,
    Start,
    Stop,
    Continue,
    /// A Song Position (F2) at this sixteenth.
    SongPosition(u16),
}

/// The script: half a second of Clocks while stopped, the Start 1 ms before a Clock, `beats120`
/// beats at 120 and `beats180` at 180, and the Stop 2 ms after the last Clock (when `stop`).
/// Returns the inputs by arrival and the nominal (unjittered) time of every Clock after the Start.
fn script(beats120: u64, beats180: u64, jitter_ns: u64, stop: bool) -> (Vec<(u64, Ev)>, Vec<u64>) {
    script_at((120.0, beats120), (180.0, beats180), jitter_ns, stop)
}

/// [`script`] at any two tempos: half a second of Clocks at the first while stopped, the Start,
/// `a.1` beats at `a.0` BPM and `b.1` at `b.0`, the Stop.
pub(super) fn script_at(a: (f64, u64), b: (f64, u64), jitter_ns: u64, stop: bool) -> (Vec<(u64, Ev)>, Vec<u64>) {
    let (pa, pb) = (60e9 / (24.0 * a.0), 60e9 / (24.0 * b.0));
    let (beats120, beats180) = (a.1, b.1);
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
    while t < BASE as f64 + 0.5e9 {
        out.push((t as u64 + jitter(), Ev::Clock));
        t += pa;
    }
    out.push((t as u64 - 1_000_000, Ev::Start));
    for k in 0..24 * (beats120 + beats180) {
        running.push(t as u64);
        out.push((t as u64 + jitter(), Ev::Clock));
        t += if k < 24 * beats120 { pa } else { pb };
    }
    if stop {
        out.push((*running.last().unwrap() + 2_000_000, Ev::Stop));
    }
    out.sort_by_key(|(at, _)| *at);
    (out, running)
}

pub(super) struct Run {
    pub(super) audio: Audio,
    pub(super) control: Control<Command, ActionResult>,
    /// The ingress worker's follower: it publishes to the readout (the display's) and the slot.
    pub(super) source: FollowSource,
    readout: Readout,
    /// The worker's writer of the readout.
    pub(super) display: ReadoutWriter,
    pub(super) slot: Arc<FollowSlot>,
    pub(super) left: Vec<f32>,
    seq: u64,
    /// The sync lane's Clock ordinal.
    ordinal: u64,
    next: usize,
    /// Heap use of the callbacks measured ([`Run::block`] with `measure`).
    heap: Vec<transit_rt::testing::AllocStats>,
    /// The device's rate: output frame `f` is presented at `BASE + f / device_rate`.
    device_rate: u32,
    /// Output frames per callback.
    pub(super) callback: usize,
}

/// Host time presenting output frame `f`.
pub(super) fn presented(f: u64) -> u64 {
    BASE + (f as f64 * 1e9 / RATE) as u64
}

impl Run {
    /// `clock`: where the callback's presentation time comes from. ESCAPED DEFECT (rig, 2026-12-16,
    /// f4bf6e42): the first build was tested only with a valid device clock map, the test's
    /// always-valid presentation line; on the rig the callback never started. Every scenario here
    /// runs under each source the device path can have.
    fn new(clock: Presentation) -> Self {
        let mut s = Session::default();
        s.edit.click = true;
        Self::with_session(clock, s)
    }

    /// [`Run::new`] playing `s` (its own click setting).
    pub(super) fn with_session(clock: Presentation, s: Session) -> Self {
        Self::with_device(clock, s, 48_000)
    }

    /// [`Run::with_session`] on a device running at `device_rate` Hz (the render rate stays
    /// 48 kHz; the converter runs between them).
    pub(super) fn with_device(clock: Presentation, s: Session, device_rate: u32) -> Self {
        let (mut control, mut audio, _shared) = fixture_session(device_rate, Arc::new(s));
        control.service(&mut make);
        let slot = Arc::new(FollowSlot::default());
        audio.set_follow(Some(Arc::clone(&slot)));
        let readout = Readout::default();
        let display = readout.writer().expect("a new readout has no writer yet");
        let config = FollowConfig { input: 1, generation: 1, provisional_ns_per_tick: None };
        let mut source = FollowSource::new(config);
        source.lend(FollowSlot::writer(&slot));
        // The map: the frame-derived presentation line. The entry: no map, the callback's entry
        // host time on the same line (the device path's fallback when its clock never fits).
        external::FRAME_PRESENTATION.set((clock == Presentation::Map).then_some(BASE));
        external::FRAME_CLOCK_BASE.set((clock == Presentation::Entry).then_some(BASE));
        Self {
            audio,
            control,
            source,
            readout,
            display,
            slot,
            left: Vec::new(),
            seq: 0,
            ordinal: 0,
            next: 0,
            heap: Vec::new(),
            device_rate,
            callback: BLOCK,
        }
    }

    fn push(&mut self, ev: Ev, at: u64) {
        self.seq += 1;
        let seq = self.seq;
        match ev {
            Ev::Clock => {
                self.ordinal += 1;
                self.source.clock(ClockPulse { seq, ordinal: self.ordinal, host_ns: at });
            }
            Ev::Start | Ev::Stop | Ev::Continue => {
                let mut bytes = [0; 13];
                bytes[0] = match ev {
                    Ev::Start => 0xfa,
                    Ev::Continue => 0xfb,
                    _ => 0xfc,
                };
                self.source.transport(&TransportEnvelope { bytes, len: 1, seq, host_arrival_ns: at });
            }
            Ev::SongPosition(p) => {
                let mut bytes = [0; 13];
                bytes[..3].copy_from_slice(&[0xf2, (p & 0x7f) as u8, (p >> 7 & 0x7f) as u8]);
                self.source.transport(&TransportEnvelope { bytes, len: 3, seq, host_arrival_ns: at });
            }
        }
    }

    /// Host time presenting output frame `f` at the device's rate.
    pub(super) fn presented_at(&self, f: u64) -> u64 {
        BASE + (f as f64 * external::FRAME_NS.get().unwrap_or(1e9 / f64::from(self.device_rate))) as u64
    }

    /// The output frame the next callback starts with.
    pub(super) fn next_frame(&self) -> u64 {
        self.audio.transport.timeline.next_output()
    }

    /// Whether what came at host time `at` has arrived when the next callback runs.
    #[cfg(debug_assertions)]
    pub(super) fn arrives(&self, at: u64) -> bool {
        at <= self.presented_at(self.next_frame()).saturating_sub(LATENCY)
    }

    /// Offers the worker what arrived before the next callback runs.
    pub(super) fn offer(&mut self, script: &[(u64, Ev)]) {
        let now = self.presented_at(self.next_frame()).saturating_sub(LATENCY);
        while let Some(&(at, ev)) = script.get(self.next).filter(|(at, _)| *at <= now) {
            self.push(ev, at);
            self.next += 1;
        }
        // Everything offered so far is in the lanes (the port's horizon).
        self.source.begin(self.seq + 1);
    }

    /// Feeds what arrived before the next callback runs, in one worker pass, then runs it (`measure`:
    /// under the allocation counter).
    pub(super) fn block(&mut self, script: &[(u64, Ev)], measure: bool) {
        self.offer(script);
        self.source.apply(&mut self.display);
        // A driver's reused buffer: the block starts dirty and the callback must overwrite all of it.
        let mut out = vec![0.0f32; self.callback * 2];
        super::tests::dirty(&mut out);
        let fails = self.audio.fail_next_fill;
        let mut fill =
            || assert_eq!(self.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).is_err(), fails);
        if measure {
            let ((), heap) = transit_rt::testing::measure(fill);
            self.heap.push(heap);
        } else {
            fill();
        }
        super::tests::assert_overwritten(&out);
        self.left.extend(out.iter().step_by(2));
        self.control.service(&mut make);
    }

    /// The heap use of the callbacks run under the allocation counter.
    pub(super) fn measured(&self) -> &[transit_rt::testing::AllocStats] {
        &self.heap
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
    for clock in [Presentation::Map, Presentation::Entry] {
        start_clock_and_stop(clock);
    }
}

fn start_clock_and_stop(clock: Presentation) {
    let (beats120, beats180) = (300usize, 120usize);
    let (script, running) = script(beats120 as u64, beats180 as u64, 500_000, true);
    let stop_at = script.iter().find(|(_, e)| *e == Ev::Stop).unwrap().0;
    let mut run = Run::new(clock);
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
            assert_eq!(run.audio.follow.presentation, clock, "the presentation source");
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
    eprintln!("{clock:?}: phase error (ms, mean / worst): 120 early {early:?}, 120 late {late:?}, 180 after the step {after:?}");
    // MEASURED (see the coordination note); the bounds are the test's, not a product threshold.
    assert!(early.1 < BOUND_MS && late.1 < BOUND_MS && after.1 < BOUND_MS, "phase error beyond {BOUND_MS} ms");
    assert!((late.0 - early.0).abs() < DRIFT_MS, "the phase error accumulated: {early:?} then {late:?}");
}

/// The bound on any beat's phase error after settling, in ms (test bound, PROPOSED from the
/// measurement).
const BOUND_MS: f64 = 2.0;
/// The bound on the change of the mean error over 250 beats at a steady tempo, in ms.
const DRIFT_MS: f64 = 0.5;

/// Clocks stop arriving (CHANGED EXPECTATION, slice 6: it ran on at the last rate until a Stop):
/// playback stops at Clock Lost, one beat after the last Clock (the expiry) and within two blocks
/// of it, at the rate it had (the rate never moves with no Clock); the master's two Stops after it
/// change nothing (no rewind, no second stop).
#[test]
fn clock_silence_stops_at_clock_lost_and_the_masters_stops_after_change_nothing() {
    for clock in [Presentation::Map, Presentation::Entry] {
        silence_then_stops(clock);
    }
}

fn silence_then_stops(clock: Presentation) {
    let (mut script, running) = script(8, 0, 0, false);
    let silent_from = *running.last().unwrap();
    let stop = silent_from + 3_000_000_000;
    script.push((stop, Ev::Stop));
    script.push((stop + 500_000_000, Ev::Stop));
    let mut run = Run::new(clock);
    // Until the callback has adopted the last Clock (it runs `LATENCY` ahead of its presentation).
    while presented(run.next_frame()) < silent_from + LATENCY + 50_000_000 {
        run.block(&script, false);
    }
    assert!(run.audio.transport.playing);
    let rate = run.audio.follow.v_seg;
    let expiry = silent_from + (24.0 * P120) as u64;
    let block_ns = (BLOCK as f64 * 1e9 / RATE) as u64;
    while run.audio.transport.playing {
        let shown = presented(run.next_frame());
        assert!((run.audio.follow.v_seg - rate).abs() < 1e-15, "the rate moved with no Clock");
        run.block(&script, false);
        assert!(shown < expiry + 2 * block_ns, "Clock Lost did not stop playback within two blocks of the expiry");
        if !run.audio.transport.playing {
            assert!(shown + 2 * block_ns > expiry, "stopped before the expiry (one beat without a Clock)");
        }
    }
    assert_eq!(run.slot.rendered().clock_lost, Some(1), "the callback did not report Clock Lost");
    let parked = run.audio.transport.render_position;
    while presented(run.next_frame()) < stop + 1_000_000_000 {
        run.block(&script, false);
    }
    assert_eq!((run.audio.transport.playing, run.audio.transport.render_position), (false, parked), "a Stop after Clock Lost moved the transport");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (1, 1));
}

/// The callback's snapshot and the display's readout are one publication of the same follower:
/// the same generation, clock (ticks, period), master transport and master position.
fn same_publication(state: &FollowState, snapshot: &super::follow::FollowSnapshot) -> bool {
    use super::follow::MasterTransport;
    let transport = match state.transport {
        Observed::Running => MasterTransport::Running,
        Observed::StartPending | Observed::ContinuePending => MasterTransport::Pending,
        Observed::Stopped => MasterTransport::Stopped,
    };
    snapshot.generation == state.generation
        && snapshot.clock.ticks == state.clock.ticks
        && snapshot.clock.period_ns == state.clock.period_ns
        && snapshot.transport == transport
        && snapshot.master.origin == state.master_position.origin.map(|o| o.tick)
        && snapshot.master.start_seq == state.master_position.start_seq
        && snapshot.master.anchor == state.master_position.anchor
}

/// The joined slice in one run: the tempo the display reads (the readout) is 120 and then 180 within
/// the estimate's own tolerance (the script's jitter span over the unit's 12-interval window), while
/// the click lands on every received beat in step; at every block the callback's snapshot and the
/// display's state are the same publication.
#[test]
fn the_display_reads_120_then_180_while_the_click_lands_on_every_beat_from_one_publication() {
    let (beats120, beats180) = (60usize, 60usize);
    let jitter = 500_000u64;
    let (script, running) = script(beats120 as u64, beats180 as u64, jitter, true);
    let stop_at = script.iter().find(|(_, e)| *e == Ev::Stop).unwrap().0;
    let step_at = running[24 * beats120];
    let tolerance = |bpm: f64| bpm * (2 * jitter) as f64 / (WINDOW_INTERVALS as f64 * 60e9 / (24.0 * bpm));
    let mut run = Run::new(Presentation::Map);
    let (mut at120, mut at180) = (Vec::new(), Vec::new());
    let mut start_frame = None;
    while presented(run.next_frame()) < stop_at + 1_000_000_000 {
        run.block(&script, false);
        if start_frame.is_none() && run.audio.transport.playing {
            start_frame = Some(run.left.len() as u64 - BLOCK as u64);
        }
        let (Some(state), Ok(Some(snapshot))) = (run.readout.read().state(), run.slot.read()) else { continue };
        assert!(same_publication(&state, &snapshot), "two publications: {state:?} {snapshot:?}");
        let (Some(bpm), Some(newest)) = (state.tracked_bpm(), state.clock.newest_ns) else { continue };
        // Read once the window holds only one tempo's intervals (13 Clocks after the Start or the step).
        if newest > running[24] && newest < step_at {
            at120.push(bpm);
        } else if newest > running[24 * beats120 + 24] && state.transport == Observed::Running {
            at180.push(bpm);
        }
    }
    let worst = |v: &[f64], bpm: f64| v.iter().map(|b| (b - bpm).abs()).fold(0.0, f64::max);
    let (w120, w180) = (worst(&at120, 120.0), worst(&at180, 180.0));
    eprintln!(
        "display: {} reads at 120 (worst {w120:.3} BPM, bound {:.3}), {} at 180 (worst {w180:.3} BPM, bound {:.3})",
        at120.len(),
        tolerance(120.0),
        at180.len(),
        tolerance(180.0)
    );
    assert!(at120.len() > 100 && at180.len() > 100, "too few reads: {} {}", at120.len(), at180.len());
    assert!(w120 <= tolerance(120.0), "the display at 120 beyond the estimate's tolerance: {w120}");
    assert!(w180 <= tolerance(180.0), "the display at 180 beyond the estimate's tolerance: {w180}");
    // The display keeps the last tracked tempo after the Stop.
    let stopped = run.readout.read().state().unwrap();
    assert_eq!(stopped.transport, Observed::Stopped);
    assert!(stopped.tracked_bpm().is_some_and(|b| (b - 180.0).abs() <= tolerance(180.0)), "{stopped:?}");
    // Playback in step the whole time: every beat clicks once, each within the bound.
    assert!(!run.audio.transport.playing, "the Stop did not stop playback");
    let onsets: Vec<u64> = run.onsets().into_iter().filter(|&f| f >= start_frame.unwrap()).collect();
    let errs = errors(&onsets, &running);
    let beats: Vec<usize> = errs.iter().map(|(b, _)| *b).collect();
    assert_eq!(beats, (0..beats120 + beats180).collect::<Vec<_>>(), "every received beat clicks once");
    let settled = errs[4..beats120].iter().chain(&errs[beats120 + 24..]).map(|(_, e)| e.unsigned_abs()).max().unwrap();
    eprintln!("click phase error worst after settling: {:.3} ms", settled as f64 / 1e6);
    assert!((settled as f64 / 1e6) < BOUND_MS, "phase error beyond {BOUND_MS} ms");
}

/// The pulses' stamps on another timebase than the callback's presentation (an hour apart): the
/// callback never jumps the transport to a position far from the Start and never faults; it says
/// why (`Implausible`), under each presentation source.
#[test]
fn stamps_on_another_timebase_never_start_and_never_fault() {
    for clock in [Presentation::Map, Presentation::Entry] {
        let (script, _) = script(8, 0, 0, true);
        let hour = 3_600_000_000_000u64;
        let mut run = Run::new(clock);
        while run.next < script.len() {
            let now = presented(run.next_frame()).saturating_sub(LATENCY);
            while let Some(&(at, ev)) = script.get(run.next).filter(|(at, _)| *at <= now) {
                // Delivered on time, stamped an hour late.
                run.push(ev, at + hour);
                run.next += 1;
            }
            run.block(&[], false);
            assert!(!run.audio.transport.playing, "{clock:?}: started from a pulse an hour away");
        }
        assert_eq!(run.audio.follow.starts, 0);
        assert!(matches!(run.audio.follow.why, Why::Implausible | Why::Waiting), "{clock:?}: {:?}", run.audio.follow.why);
    }
}

/// ESCAPED DEFECT (rig, 2026-12-16, f4bf6e42; class: "the callback's state outlives the source it
/// was about"): the followed source reconfigured while transit runs (the same port bound again
/// under a new identity, or another port) is a new source with a new generation and a new received
/// unit, whose anchors count from one again. Its next Start must play, under each presentation
/// source, whether the reconfiguration comes while stopped or while following plays.
#[test]
fn a_source_reconfigured_live_plays_on_its_next_start() {
    for clock in [Presentation::Map, Presentation::Entry] {
        for (input, while_playing) in [(1, false), (2, false), (1, true), (2, true)] {
            reconfigured(clock, input, while_playing);
        }
    }
}

fn reconfigured(clock: Presentation, input: u64, while_playing: bool) {
    let label = format!("{clock:?}, input {input}, while playing {while_playing}");
    let (first, _) = script(8, 0, 0, !while_playing);
    let mut run = Run::new(clock);
    let end = first.last().unwrap().0 + 500_000_000;
    while presented(run.next_frame()) < end {
        run.block(&first, false);
    }
    assert_eq!(run.audio.follow.starts, 1, "{label}: the first source's Start");
    assert_eq!(run.audio.transport.playing, while_playing, "{label}");
    // The reconfiguration, as the worker applies it: the old follower withdrawn, the new one installed.
    let writer = run.source.withdraw();
    let config = FollowConfig { input, generation: 2, provisional_ns_per_tick: None };
    run.source = FollowSource::new(config);
    run.source.lend(writer);
    run.next = 0;
    let quiet = presented(run.next_frame()) + 200_000_000;
    while presented(run.next_frame()) < quiet {
        run.block(&[], false);
    }
    assert!(!run.audio.transport.playing, "{label}: following went on from a source that is gone");
    // The new source: the same script a second later on the timeline.
    let shift = quiet + 1_000_000_000 - BASE;
    let second: Vec<(u64, Ev)> = first.iter().map(|&(at, e)| (at + shift, e)).collect();
    let started = second.iter().find(|(_, e)| *e == Ev::Start).unwrap().0;
    while presented(run.next_frame()) < started + 500_000_000 {
        run.block(&second, false);
    }
    assert!(run.audio.transport.playing, "{label}: the new source's Start did not play (why {:?})", run.audio.follow.why);
    assert_eq!(run.audio.follow.starts, 2, "{label}");
}

/// Transport edges faster than callbacks and presses at 2 to 5 a second (rig run 3: "I can't get
/// it to start following again"): (a) a Stop then a Start between two callbacks restarts from the
/// top on the new anchor; (b) a Start then a Stop between two callbacks starts nothing; (c) ten
/// seconds of alternation: 50 ms after every press transit plays exactly when the master runs, and
/// after the last Stop it is stopped; (d) every master Stop that ends followed playback is counted.
#[test]
fn transport_edges_between_callbacks_and_rapid_presses_keep_transit_with_the_master() {
    for clock in [Presentation::Map, Presentation::Entry] {
        rapid_edges(clock);
    }
}

fn rapid_edges(clock: Presentation) {
    // Clocks for 14 s at 120; the presses: alternation at 200 to 500 ms, then the two
    // sub-callback pairs (a block is 5.3 ms), then a last Start and Stop.
    let mut presses: Vec<(u64, Ev)> = Vec::new();
    let mut at = BASE + 500_000_000;
    let gaps = [200u64, 350, 500, 250, 450, 300, 200, 400, 500, 220];
    let mut start = true;
    while at < BASE + 10_500_000_000 {
        presses.push((at, if start { Ev::Start } else { Ev::Stop }));
        start = !start;
        at += gaps[presses.len() % gaps.len()] * 1_000_000;
    }
    if !start {
        presses.push((at, Ev::Stop));
        at += 300_000_000;
    }
    // (b) Start then Stop 1 ms apart, between two callbacks.
    let b = at;
    presses.push((b, Ev::Start));
    presses.push((b + 1_000_000, Ev::Stop));
    // A Start, then (a) Stop then Start 1 ms apart while playing.
    let a = b + 300_000_000;
    presses.push((a, Ev::Start));
    presses.push((a + 400_000_000, Ev::Stop));
    presses.push((a + 401_000_000, Ev::Start));
    let last_stop = a + 1_400_000_000;
    presses.push((last_stop, Ev::Stop));
    let mut script: Vec<(u64, Ev)> = presses.clone();
    let mut t = BASE as f64;
    while (t as u64) < last_stop + 1_000_000_000 {
        script.push((t as u64, Ev::Clock));
        t += P120;
    }
    script.sort_by_key(|(at, _)| *at);
    let mut run = Run::new(clock);
    let mut running = false;
    let mut checks = 0;
    let mut stops_by_master = 0u64;
    for (i, &(when, ev)) in presses.iter().enumerate() {
        let next = presses.get(i + 1).map_or(u64::MAX, |p| p.0);
        let was_playing = run.audio.transport.playing;
        let stops_before = run.audio.follow.stops;
        // 50 ms after the press, unless the next press comes sooner.
        let check = when + 50_000_000;
        while presented(run.next_frame()) < check.min(next) {
            run.block(&script, false);
        }
        running = ev == Ev::Start;
        if check < next {
            checks += 1;
            assert_eq!(run.audio.transport.playing, running, "{clock:?}: 50 ms after the {ev:?} at {} ms", (when - BASE) / 1_000_000);
            if ev == Ev::Stop && was_playing {
                assert_eq!(run.audio.follow.stops, stops_before + 1, "{clock:?}: (d) the master's Stop was not counted");
                stops_by_master += 1;
            }
        }
    }
    while presented(run.next_frame()) < last_stop + 500_000_000 {
        run.block(&script, false);
    }
    assert!(!running && !run.audio.transport.playing, "{clock:?}: playing after the last Stop");
    assert!(checks > 20, "{clock:?}: {checks} checks");
    let f = &run.audio.follow;
    assert_eq!(f.starts, f.stops, "{clock:?}: starts {} stops {} (every start ended)", f.starts, f.stops);
    assert!(stops_by_master > 10);
}

/// The master's pause gesture (the Digitakt's Play while playing sends Stop, again sends Continue):
/// Stop retains transit's position (it is not reset); Continue resumes there on the master's beat
/// grid from the Continue's first Clock; a second Stop changes nothing; a Start plays from the top.
#[test]
fn stop_retains_and_continue_resumes_on_the_masters_grid_and_start_returns_to_the_top() {
    for clock in [Presentation::Map, Presentation::Entry] {
        pause_and_resume(clock);
    }
}

fn pause_and_resume(clock: Presentation) {
    let at = |s: f64| BASE + (s * 1e9) as u64;
    let mut script = vec![
        (at(0.51), Ev::Start),
        (at(4.51), Ev::Stop),
        (at(5.01), Ev::Stop),
        (at(6.01), Ev::Continue),
        (at(9.01), Ev::Stop),
        (at(10.01), Ev::Start),
    ];
    let mut t = BASE as f64;
    while t < at(12.0) as f64 {
        script.push((t as u64 + 300_000, Ev::Clock));
        t += P120;
    }
    script.sort_by_key(|(at, _)| *at);
    let mut run = Run::new(clock);
    let until = |run: &mut Run, script: &[(u64, Ev)], to: u64| {
        while presented(run.next_frame()) < to {
            run.block(script, false);
        }
    };
    until(&mut run, &script, at(4.4));
    assert!(run.audio.transport.playing, "{clock:?}: the Start played");
    until(&mut run, &script, at(4.6));
    assert!(!run.audio.transport.playing, "{clock:?}: the Stop stopped");
    let kept = run.audio.follow.retained.expect("the Stop retains the position");
    assert!((kept - 4.0 * 48.0).abs() < 3.0, "{clock:?}: retained {kept} ticks, not about 4 s at 120 BPM (192)");
    until(&mut run, &script, at(5.9));
    assert_eq!(run.audio.follow.retained, Some(kept), "{clock:?}: the second Stop moved the retained position");
    assert!(!run.audio.transport.playing);
    until(&mut run, &script, at(6.1));
    assert!(run.audio.transport.playing, "{clock:?}: the Continue did not resume (why {:?})", run.audio.follow.why);
    let Arrangement::Playing { q, base } = run.audio.follow.arrangement else { panic!("not following") };
    assert!((base - kept).abs() <= 12.0 && base % 24.0 == 0.0, "{clock:?}: resumed at {base}, retained {kept}: on the master's beat grid");
    assert!(q > base && q < base + 6.0, "{clock:?}: q {q} right after the Continue's first Clock");
    until(&mut run, &script, at(9.1));
    let resumed = run.audio.follow.retained.unwrap();
    assert!((resumed - (kept + 3.0 * 48.0)).abs() < 13.0, "{clock:?}: three more seconds from the retained position: {resumed}");
    until(&mut run, &script, at(10.1));
    let Arrangement::Playing { q, base } = run.audio.follow.arrangement else { panic!("the Start did not play") };
    assert!(base == 0.0 && q < 6.0, "{clock:?}: a Start plays from the top: q {q}");
    assert_eq!((run.audio.follow.starts, run.audio.follow.stops), (3, 2), "{clock:?}");
}

/// The playhead the UI reads while following (item 3 of the rig's second round): at a followed 180
/// BPM against the session's 120 the published position advances at 1.5 times the session rate
/// (the musical position, not the unit-rate timeline); after the master's Stop it stays where
/// transit stopped; after the Continue it resumes from there; after a Start it is at the top.
#[test]
fn the_published_playhead_moves_at_the_followed_rate_stays_at_a_stop_and_resumes() {
    for clock in [Presentation::Map, Presentation::Entry] {
        published_playhead(clock);
    }
}

fn published_playhead(clock: Presentation) {
    let at = |s: f64| BASE + (s * 1e9) as u64;
    let mut script = vec![(at(0.51), Ev::Start), (at(4.51), Ev::Stop), (at(6.01), Ev::Continue), (at(9.01), Ev::Stop), (at(10.01), Ev::Start)];
    let mut t = BASE as f64;
    while t < at(12.0) as f64 {
        script.push((t as u64 + 300_000, Ev::Clock));
        t += P180;
    }
    script.sort_by_key(|(at, _)| *at);
    let mut run = Run::new(clock);
    assert_eq!(run.audio.plans.engine().session().tempo.tempo_at_tick(0), 120.0, "the session's tempo");
    let until = |run: &mut Run, script: &[(u64, Ev)], to: u64| {
        while presented(run.next_frame()) < to {
            run.block(script, false);
        }
        run.audio.shared.position.load(Ordering::Relaxed)
    };
    // Session samples per second of the followed 180 against the saved 120.
    let rate = |a: i64, b: i64, seconds: f64| (b - a) as f64 / seconds / RATE;
    let (a, b) = (until(&mut run, &script, at(2.0)), until(&mut run, &script, at(4.0)));
    let playing = rate(a, b, 2.0);
    eprintln!("{clock:?}: playhead rate while following 180 against 120: {playing:.4} x");
    assert!((playing - 1.5).abs() < 0.01, "{clock:?}: the playhead moves at {playing} times the session rate, not 1.5");
    let stopped = until(&mut run, &script, at(4.7));
    assert!(!run.audio.transport.playing, "{clock:?}: the Stop stopped");
    let kept = run.audio.follow.retained.unwrap();
    assert_eq!(stopped, (kept * 1000.0).round() as i64, "{clock:?}: the playhead is where following stopped (q {kept} at 1000 samples a tick)");
    assert_eq!(until(&mut run, &script, at(5.9)), stopped, "{clock:?}: the playhead stays while stopped");
    // How late each start is: the first presented frame playing minus the first Clock after the
    // instruction (the Continue's and the Start's paths compared on one deterministic loop).
    let first_clock = |after: u64| script.iter().find(|(t, e)| *t > after && *e == Ev::Clock).map(|(t, _)| *t).unwrap();
    let late = |run: &mut Run, script: &[(u64, Ev)], instruction: u64| {
        while !run.audio.transport.playing {
            run.block(script, false);
        }
        presented(run.next_frame()) as i64 - BLOCK as i64 * 1_000_000_000 / RATE as i64 - first_clock(instruction) as i64
    };
    let continue_late = late(&mut run, &script, at(6.01));
    let resumed = until(&mut run, &script, at(6.2));
    assert!(run.audio.transport.playing, "{clock:?}: the Continue resumed");
    assert!((resumed - stopped).abs() < 24 * 1000, "{clock:?}: resumed at {resumed}, stopped at {stopped}: from there (within the beat grid)");
    let (a, b) = (until(&mut run, &script, at(6.5)), until(&mut run, &script, at(8.5)));
    let again = rate(a, b, 2.0);
    assert!((again - 1.5).abs() < 0.01, "{clock:?}: after the Continue the playhead moves at {again} times");
    until(&mut run, &script, at(10.0));
    let start_late = late(&mut run, &script, at(10.01));
    eprintln!("{clock:?}: first playing block presented after the first Clock: Continue {continue_late} ns, Start {start_late} ns");
    assert!(
        continue_late.abs() < 2 * BLOCK as i64 * 1_000_000_000 / RATE as i64,
        "{clock:?}: the Continue played {continue_late} ns after its first Clock"
    );
    assert!(
        (continue_late - start_late).abs() < BLOCK as i64 * 1_000_000_000 / RATE as i64,
        "{clock:?}: the Continue's path is slower than the Start's"
    );
    let top = until(&mut run, &script, at(10.1));
    assert!(
        run.audio.transport.playing && (0..12 * 1000).contains(&top),
        "{clock:?}: a Start plays from the top (90 ms in: about 6.5 ticks): playhead {top}"
    );
}

/// The maintainer's envelope (2026-12-16): following is tested from 30 to 300 BPM. A Start at 30
/// and a Start at 300: every received beat clicks once and the click is on the beat from the
/// second (MEASURED; the bound is the test's).
#[test]
fn a_start_at_thirty_and_at_three_hundred_bpm_stays_on_the_beat() {
    for (a, b) in [((30.0, 16), (30.0, 8)), ((300.0, 120), (300.0, 24))] {
        let (first, _) = envelope(Presentation::Map, a, b);
        assert!(first.1 < BOUND_MS, "a Start at {} BPM: phase error {first:?} ms (mean, worst) beyond {BOUND_MS} ms", a.0);
    }
}

/// An instant step between 30 and 300 BPM settles on the beat (the Round 4 defect, fixed in slice 5
/// by the coordinator's ruling: the unit adopts the step within two Clock intervals (one, for a
/// speed-up of more than half a period) instead of after its 12-interval window, and the bound
/// keeps transit from running past Clocks the slowed master has not sent, so no beat clicks twice).
/// The rig's device conditions and the measured lag, hold and recovery: `follow_step_tests`.
#[test]
fn a_step_between_thirty_and_three_hundred_bpm_settles_on_the_beat() {
    let settled: Vec<_> =
        [((30.0, 16), (300.0, 120)), ((300.0, 120), (30.0, 16))].into_iter().map(|(a, b)| (a.0, b.0, envelope(Presentation::Map, a, b).1)).collect();
    assert!(
        settled.iter().all(|(_, _, after)| after.1 < BOUND_MS),
        "settled phase error (from, to, (mean, worst) ms) beyond {BOUND_MS} ms: {settled:?}"
    );
}

/// Runs a Start at `a.0` BPM for `a.1` beats, a step to `b.0` for `b.1` beats and the Stop;
/// returns the phase error (ms, mean and worst) at the first tempo from its second beat, and at
/// the second from two seconds (at least four beats) after the step.
fn envelope(clock: Presentation, a: (f64, u64), b: (f64, u64)) -> ((f64, f64), (f64, f64)) {
    let (script, running) = script_at(a, b, 500_000, true);
    let stop_at = script.iter().find(|(_, e)| *e == Ev::Stop).unwrap().0;
    let mut run = Run::new(clock);
    while !run.audio.transport.playing {
        assert!(presented(run.next_frame()) < BASE + 3_000_000_000, "{a:?}: never started");
        run.block(&script, false);
    }
    let started = presented(run.next_frame()) as i64 - BLOCK as i64 * 1_000_000_000 / RATE as i64;
    let start_frame = run.left.len() as u64 - BLOCK as u64;
    while presented(run.next_frame()) < stop_at + 1_000_000_000 {
        run.block(&script, false);
    }
    assert!(!run.audio.transport.playing, "{a:?}: the Stop did not stop playback");
    // A click the master never played: the next beat after its last Clock, when the Stop reaches
    // the callback only after that beat was rendered (rendering runs a callback's latency and a
    // block ahead of presentation, so at 300 BPM, a tick of 8.3 ms, the beat one tick after the
    // last Clock is already out when a Stop 2 ms after that Clock arrives). Counted and bounded.
    let last_clock = *running.last().unwrap();
    let block_ns = BLOCK as u64 * 1_000_000_000 / RATE as u64;
    let (onsets, extra): (Vec<u64>, Vec<u64>) =
        run.onsets().into_iter().filter(|&f| f >= start_frame).partition(|&f| presented(f) < last_clock + 1_000_000);
    assert!(extra.len() <= 1, "{a:?} then {b:?}: {} clicks after the master's last Clock", extra.len());
    assert!(extra.iter().all(|&f| presented(f) < stop_at + LATENCY + block_ns), "{a:?} then {b:?}: a click after the Stop reached the callback");
    let errs = errors(&onsets, &running);
    let beats: Vec<usize> = errs.iter().map(|(b, _)| *b).collect();
    let (na, nb) = (a.1 as usize, b.1 as usize);
    assert_eq!(beats, (0..na + nb).collect::<Vec<_>>(), "{a:?} then {b:?}: every received beat clicks once");
    let ms = |ns: i64| ns as f64 / 1e6;
    let window = |from: usize, to: usize| {
        let e: Vec<i64> = errs[from..to].iter().map(|(_, e)| *e).collect();
        let mean = e.iter().sum::<i64>() as f64 / e.len() as f64;
        (ms(mean as i64), ms(e.iter().map(|x| x.unsigned_abs()).max().unwrap() as i64))
    };
    // Settled: from the second beat at the first tempo; after the step, from the beat that is two
    // seconds (or four beats, whichever is later) past it.
    let settle_b = ((2.0 * b.0 / 60.0).ceil() as usize).max(4);
    let first = window(1, na);
    let step = window(na, na + settle_b);
    let after = window(na + settle_b, na + nb);
    eprintln!(
        "{clock:?}: {} -> {} BPM: start {:.3} ms after the first Clock; phase error (ms, mean / worst): at {} {first:?}, the step's first {settle_b} beats {step:?}, at {} after them {after:?}; clicks after the last Clock {}",
        a.0,
        b.0,
        ms(started - running[0] as i64),
        a.0,
        b.0,
        extra.len()
    );
    (first, after)
}
