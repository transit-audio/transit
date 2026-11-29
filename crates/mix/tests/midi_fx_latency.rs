//! MIDI effect latency through the plan compiler and the engine (ADR 0057, decision 7, slice P4),
//! with the test-only latent effect (`midi_test_latent`): it reports its `latency` parameter and
//! delays every event by the latency the adopted plan provisions for it, as centered Humanize does
//! with every shift 0. So a compensated mix with it is the mix without it, `L` samples later, and
//! an offline render with it is the render without it.
//!
//! The instruments here play 0.5 on both channels at each note-on's offset; two instrument tracks
//! play the same clip, one through the chain, so a click on the second path meets the first's
//! only when delay compensation holds it back by exactly the chain's latency (1.0 where they
//! meet, 0.5 twice where they do not).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use transit_audio_io::AudioBuffer;
use transit_dsp::Plugin;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_mix::{
    Adoption, Arrival, DeviceGeneration, Due, EngineEpoch, EventLimits, EventOutcome, INSTRUMENT_SLOT, InstanceSpec, InstrumentEvent, Message,
    MixEngine, NewInstance, NoteId, PlanCompiler, PlanEnvelope, PlanGeneration, PlanLimits, PluginEvent, RangeRender, RenderFrame, RenderTarget,
    SlotGen, Source, mark_audio_thread, render_track_pre_fader_timed,
};
use transit_model::{
    AutoParam, AutomationLane, AutomationPoint, ChannelFormat, Clip, ClipContent, Frozen, Insert, KeyFrom, KeySource, MidiEffectSlot, Route, Session,
    SourceAudio, SourceId, Tap, TrackId, TrackKind,
};
use transit_rt::testing::{AllocStats, CountingAlloc, measure};
use transit_time::{Range, SampleRate};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const BLOCK: usize = 256;

/// What a plug-in received: (its id, absolute render frame, event).
type Heard = Arc<Mutex<Vec<(&'static str, u64, PluginEvent)>>>;

/// As an instrument (`clap:test.clicks`): writes down every event at its absolute render frame and
/// plays 0.5 on both channels at each note-on's offset. As an insert that reads the track's notes
/// (`clap:test.reader`): writes them down and passes its audio.
struct Clicks {
    id: &'static str,
    heard: Heard,
    pending: Vec<(u32, PluginEvent)>,
    rendered: u64,
}

impl Plugin for Clicks {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let instrument = self.id != READER;
        if instrument {
            for c in io.iter_mut() {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
        }
        let mut heard = self.heard.lock().unwrap();
        for (o, e) in self.pending.drain(..) {
            heard.push((self.id, self.rendered + u64::from(o), e));
            if instrument && matches!(e.message, Message::NoteOn { .. }) {
                for c in io.iter_mut() {
                    if let Some(x) = c.get_mut(o as usize) {
                        *x = 0.5;
                    }
                }
            }
        }
        self.rendered += frames as u64;
    }
    fn event(&mut self, offset: u32, ev: &PluginEvent) -> bool {
        self.pending.push((offset, *ev));
        true
    }
    fn reads_track_notes(&self) -> bool {
        self.id == READER
    }
}

/// A keyed insert (`clap:test.keymix`) that adds its key's first channel to every channel.
struct KeyMix;

impl Plugin for KeyMix {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        &transit_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
    fn process_with_key(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        let Some(k) = key.first() else { return };
        for c in io.iter_mut() {
            for (x, y) in c.iter_mut().zip(k).take(frames) {
                *x += *y;
            }
        }
    }
    fn has_key_input(&self) -> bool {
        true
    }
}

const CLICKS: &str = "clap:test.clicks";
const READER: &str = "clap:test.reader";
const KEYMIX: &str = "clap:test.keymix";

fn factory(heard: &Heard) -> impl FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance> + use<> {
    let heard = Arc::clone(heard);
    move |spec: &InstanceSpec, _| {
        let plugin: Box<dyn Plugin> = match spec.id.as_str() {
            KEYMIX => Box::new(KeyMix),
            CLICKS | CLICKS_B | READER => {
                let id = [CLICKS, CLICKS_B, READER].into_iter().find(|id| *id == spec.id)?;
                Box::new(Clicks { id, heard: Arc::clone(&heard), pending: Vec::with_capacity(4096), rendered: 0 })
            }
            _ => return None,
        };
        Some(NewInstance { plugin, refused_state: false })
    }
}

/// A session at `rate` with delay compensation on and no click.
fn session(rate: u32) -> Session {
    let mut s = Session { sample_rate: SampleRate::new(rate).unwrap(), ..Session::default() };
    s.edit.click = false;
    s.edit.delay_compensation = true;
    s
}

/// An instrument track playing `notes` (start ticks, ten ticks long) on the click instrument,
/// hard-panned at unity, with latent effects of `chain` (latency, bypassed).
fn clicks_track(s: &mut Session, notes: &[i64], chain: &[f32]) -> TrackId {
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut seq = transit_midi::Sequence::default();
    for &start in notes {
        seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 0, channel: 0, start, length: 10 });
    }
    let cid = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new(CLICKS));
    tr.mixer.pan = vec![-1.0, 1.0];
    tr.playlist_mut().unwrap().clips.push(Clip::midi(cid, "notes", 0, 2_000_000, seq));
    for &latency in chain {
        let mut fx = MidiEffectSlot::new("midi_test_latent");
        fx.params.insert("latency".into(), latency);
        tr.midi_effects.push(fx);
    }
    t
}

/// The two-path session: track A plays `notes` through `chain`, track B the same notes with none.
fn two_paths(rate: u32, notes: &[i64], chain: &[f32]) -> (Session, TrackId) {
    let mut s = session(rate);
    let a = clicks_track(&mut s, notes, chain);
    clicks_track(&mut s, notes, &[]);
    (s, a)
}

fn target(rate: u32) -> RenderTarget {
    RenderTarget { device: DeviceGeneration(5), sample_rate: rate, max_block: BLOCK as u32, out_channels: 0, in_channels: 0 }
}

/// A realtime engine with its compiler, fed the way playback feeds it.
struct Rig {
    mix: MixEngine,
    comp: PlanCompiler,
    heard: Heard,
    issued: u64,
    pos: i64,
    io: Vec<Vec<f32>>,
    /// The main mix's left channel so far.
    left: Vec<f32>,
}

impl Rig {
    fn new(rate: u32) -> Rig {
        Rig {
            mix: MixEngine::realtime_with_events(target(rate), EngineEpoch::FIRST, EventLimits::default()),
            comp: PlanCompiler::new(target(rate), PlanLimits::default()),
            heard: Arc::default(),
            issued: 0,
            pos: 0,
            io: vec![vec![0.0; BLOCK]; 2],
            left: Vec::with_capacity(1 << 20),
        }
    }

    /// Compiles `s` (control thread) without adopting it.
    fn compile(&mut self, s: &Session) -> PlanEnvelope {
        self.issued += 1;
        let mut make = factory(&self.heard);
        self.comp.compile(Arc::new(s.clone()), self.comp.active(), PlanGeneration::from_raw(self.issued), &mut make).unwrap()
    }

    fn adopt(&mut self, mut env: PlanEnvelope) {
        assert_eq!(self.mix.adopt_plan(&mut env), Adoption::Adopted);
        self.comp.reclaim(env);
    }

    fn publish(&mut self, s: &Session) {
        let env = self.compile(s);
        self.adopt(env);
    }

    /// One block; returns the engine's latency and whether a delay line clamped in it.
    fn block(&mut self) -> (usize, bool) {
        self.mix.render_active(self.pos, BLOCK, &mut self.io);
        self.left.extend_from_slice(&self.io[0]);
        self.pos += BLOCK as i64;
        (self.mix.latency, self.mix.status().capacity_exceeded > 0)
    }

    /// Queues a live event for `track`'s instrument at render frame `at`.
    fn send(&mut self, track: TrackId, at: u64, message: Message) -> EventOutcome {
        let target = self.comp.active_bindings().into_iter().find(|b| b.0 == track && b.1 == INSTRUMENT_SLOT).unwrap();
        self.mix.queue_event(&InstrumentEvent {
            engine: EngineEpoch::FIRST,
            target,
            due: Due::Frame(RenderFrame(at)),
            transport: None,
            source: Source { port: 1, channel: 0, generation: 1 },
            message,
            arrival: Arrival { host_ns: 0, sequence: 0 },
        })
    }

    fn heard_by(&self, id: &str) -> Vec<(u64, PluginEvent)> {
        self.heard.lock().unwrap().iter().filter(|(i, ..)| *i == id).map(|(_, f, e)| (*f, *e)).collect()
    }
}

/// Every nonzero sample of `x`: (frame, value).
fn nonzero(x: &[f32]) -> Vec<(usize, f32)> {
    x.iter().enumerate().filter(|(_, v)| **v != 0.0).map(|(i, v)| (i, *v)).collect()
}

/// An offline render (the main mix's left channel) of `s` over `0..len`.
fn offline(s: &Session, len: i64) -> Vec<f32> {
    let heard: Heard = Arc::default();
    let mut make = factory(&heard);
    let mut r = RangeRender::with_factory(s, Range::new(0, len), BLOCK, &mut make).unwrap();
    let mut out = Vec::new();
    while let Some((chunk, n)) = r.next_block() {
        out.extend_from_slice(&chunk[0][..n]);
    }
    out
}

/// 120 BPM at 48 kHz: 25 frames a tick.
const NOTES_48K: [i64; 3] = [40, 200, 400];

#[test]
fn a_latent_effect_shifts_its_tracks_compensation_by_exactly_its_latency_from_the_first_plan() {
    let blocks = 48;
    let run = |chain: &[f32]| {
        let (s, _) = two_paths(48_000, &NOTES_48K, chain);
        // A fresh engine and compiler: the first plan, with a fresh instance of every stage.
        let mut rig = Rig::new(48_000);
        rig.publish(&s);
        let per_block: Vec<(usize, bool)> = (0..blocks).map(|_| rig.block()).collect();
        let revision = rig.mix.status().raw_latency_revision;
        (rig.left, per_block, revision, offline(&s, 12_000))
    };
    let (plain, plain_blocks, _, plain_offline) = run(&[]);
    assert_eq!(nonzero(&plain), [(1_000, 1.0), (5_000, 1.0), (10_000, 1.0)], "both paths' clicks meet at the notes' frames");
    assert!(plain_blocks.iter().all(|b| *b == (0, false)));
    let (fx, fx_blocks, revision, fx_offline) = run(&[480.0]);
    assert!(fx_blocks.iter().all(|b| *b == (480, false)), "480 compensated, unclamped, from the first block: {fx_blocks:?}");
    assert_eq!(revision, 0, "the first plan read the fresh stage's real figure: no later plan was asked for");
    assert_eq!(nonzero(&fx), [(1_480, 1.0), (5_480, 1.0), (10_480, 1.0)], "the second path is held back by exactly 480");
    assert_eq!(fx[480..], plain[..plain.len() - 480], "playback: the mix without the chain, 480 samples later");
    assert!(fx[..480].iter().all(|x| *x == 0.0));
    assert_eq!(nonzero(&plain_offline), [(1_000, 1.0), (5_000, 1.0), (10_000, 1.0)]);
    assert_eq!(fx_offline, plain_offline, "an offline render with the chain is the render without it, bit for bit");
}

/// The instrument of the transition test's peer path: a second click instrument, written down
/// under its own id.
const CLICKS_B: &str = "clap:test.clicks.b";

/// The transition test's frames, relative to its first block (96 kHz, 256-frame blocks): the
/// increase's adoption, the decrease's, and the end.
const UP: u64 = 64 * BLOCK as u64;
const DOWN: u64 = UP + 128 * BLOCK as u64;
const END: u64 = DOWN + 64 * BLOCK as u64;
/// ADR 0057 decision 7's tap-transition bound for this configuration: the increase reads the old
/// delay alone over `[0, FILL_UP)` after adoption (history fill: lines of 8,192 retain 8,448
/// frames, 9,600 needs 9,856), then crossfades over `[FILL_UP, FILL_UP + 256)`; the decrease
/// crossfades over `[0, 256)`.
const FILL_UP: u64 = 1_280;
const XFADE: u64 = 256;

/// The latency the stage is provisioned with for an event entering it at `q`.
fn provisioned_at(q: u64) -> u64 {
    if (UP..DOWN).contains(&q) { 9_600 } else { 960 }
}

/// The engine's crossfade from `a` to `b`, `j` samples in (decision 7: `old + (new − old) ×
/// min(j / 256, 1)`), in the same `f32` operations.
fn blend(a: f32, b: f32, j: u64) -> f32 {
    let g = (j as f32 / XFADE as f32).min(1.0);
    a + (b - a) * g
}

/// The independent oracle of the peer path's output at `t` (frames from the first block), from
/// its undelayed clicks `x`: 960 late until the increase's crossfade, the blend over it, 9,600
/// late until the decrease, its blend, then 960 late.
fn peer(x: &dyn Fn(i64) -> f32, t: u64) -> f32 {
    let at = |d: u64| x(t as i64 - d as i64);
    if t < UP + FILL_UP {
        at(960)
    } else if t < UP + FILL_UP + XFADE {
        blend(at(960), at(9_600), t - UP - FILL_UP)
    } else if t < DOWN {
        at(9_600)
    } else if t < DOWN + XFADE {
        blend(at(9_600), at(960), t - DOWN)
    } else {
        at(960)
    }
}

/// "Provisioned, never reported" is not this test's to prove: here the stored parameter reaches
/// the running stage only with the plan that provisions it, so the two figures are equal in every
/// block. `a_stage_plays_with_its_provisioned_latency_never_the_one_it_reports` (the host) and
/// `a_figure_no_plan_provisions_never_reaches_the_effects_timing` (the engine, an automation lane)
/// put a reported figure before the stage ahead of its plan and carry that control.
#[test]
fn a_latency_change_on_the_same_stage_follows_the_engines_tap_transition_sample_for_sample() {
    // One session: track A plays live notes through one latent stage (960), track B (the peer
    // path, which needs the compensating delay) the same or other notes with no chain. The same
    // stage's stored parameter goes to 9,600 and back, in cloned snapshots; each plan is compiled
    // ten blocks before its adoption frame and adopted there. 96 kHz, 256-frame blocks; the first
    // plan's lines hold 8,192 and are full by the increase.
    let mut s = session(96_000);
    let a = clicks_track(&mut s, &[], &[960.0]);
    let b = clicks_track(&mut s, &[], &[]);
    s.track_mut(b).unwrap().instrument = Some(Insert::new(CLICKS_B));
    let uid = s.track(a).unwrap().midi_effects[0].uid;
    let mut raised = s.clone();
    raised.track_mut(a).unwrap().midi_effects[0].params.insert("latency".into(), 9_600.0);
    let lowered = s.clone();
    for snapshot in [&raised, &lowered] {
        assert_eq!(snapshot.track(a).unwrap().midi_effects[0].uid, uid, "the same stage: only its stored parameter changes");
    }
    // The note-ons: (frame, on A, on B).
    let mut events: Vec<(u64, bool, bool)> = Vec::new();
    // Increase. Paired probes the old delay reads in each history-fill block, at its offset 128.
    for k in 0..5 {
        events.push((UP + 128 + 256 * k - 960, true, true));
    }
    // Peer probes of the crossfade: the old contribution at offsets 0 and 128, the new at 1, 255
    // and just after it (256); and a click the old delay would read just after it.
    for j in [0, 128] {
        events.push((UP + FILL_UP + j - 960, false, true));
    }
    for j in [1, 255, 256] {
        events.push((UP + FILL_UP + j - 9_600, false, true));
    }
    events.push((UP + FILL_UP + XFADE - 960, false, true));
    // A pre-adoption note on A alone: it entered under 960 and keeps its due frame (unmatched).
    events.push((UP - 100, true, false));
    // Post-adoption paired notes, met once the peer read is settled.
    events.push((UP + 2_000, true, true));
    events.push((UP + 3_000, true, true));
    // Decrease: the old contribution at offsets 0, 1, 128 and 255, the new at 64 and 200, both just
    // after (256), a pre-adoption note on A alone, and post-adoption paired notes.
    for j in [0, 1, 128, 255, 256] {
        events.push((DOWN + j - 9_600, false, true));
    }
    for j in [64, 200, 256] {
        events.push((DOWN + j - 960, false, true));
    }
    events.push((DOWN - 100, true, false));
    events.push((DOWN + 2_000, true, true));
    events.push((DOWN + 3_000, true, true));
    events.sort_unstable();

    let mut rig = Rig::new(96_000);
    rig.publish(&s);
    let base = rig.mix.next_frame().0;
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let mut pending = None;
    while (rig.pos as u64) < END {
        let pos = rig.pos as u64;
        if pos + 10 * BLOCK as u64 == UP {
            pending = Some(rig.compile(&raised));
        } else if pos + 10 * BLOCK as u64 == DOWN {
            pending = Some(rig.compile(&lowered));
        } else if pos == UP || pos == DOWN {
            if pos == UP {
                assert!(rig.mix.has_pending_events(), "the note that entered at UP - 100 waits in the stage's carry");
            }
            rig.adopt(pending.take().unwrap());
        }
        for &(q, on_a, on_b) in events.iter().filter(|(q, ..)| (pos..pos + BLOCK as u64).contains(q)) {
            for (track, yes) in [(a, on_a), (b, on_b)] {
                if yes {
                    assert_eq!(rig.send(track, base + q, Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE }), EventOutcome::Queued);
                }
            }
        }
        let (latency, clamped) = rig.block();
        let want = if (UP..DOWN).contains(&pos) { 9_600 } else { 960 };
        assert_eq!((latency, clamped), (want, false), "block at {pos}: the provisioned target, never clamped");
        left.extend_from_slice(&rig.io[0]);
        right.extend_from_slice(&rig.io[1]);
    }
    assert_eq!(left, right);

    // The latent fixture delivers each note at its input frame plus the latency provisioned when
    // it entered the stage, not the one in force when it emerges.
    let on = |id: &str| -> Vec<u64> {
        rig.heard_by(id).into_iter().filter(|(_, e)| matches!(e.message, Message::NoteOn { .. })).map(|(f, _)| f).collect()
    };
    let mut want_a: Vec<u64> = events.iter().filter(|e| e.1).map(|e| e.0 + provisioned_at(e.0)).filter(|f| *f < END).collect();
    want_a.sort_unstable();
    assert_eq!(on(CLICKS), want_a, "A: input frame plus the latency provisioned at entry");
    assert!(on(CLICKS).contains(&(UP + 860)), "the pending note survived the parameter change's adoption");
    let want_b: Vec<u64> = events.iter().filter(|e| e.2).map(|e| e.0).collect();
    assert_eq!(on(CLICKS_B), want_b, "B: each note at its frame");

    // Every output sample against the oracle: A's clicks plus the peer path.
    let x = |n: i64| if n >= 0 && events.iter().any(|e| e.2 && e.0 as i64 == n) { 0.5f32 } else { 0.0 };
    let clicks_a = |t: u64| if want_a.contains(&t) { 0.5f32 } else { 0.0 };
    let expect: Vec<f32> = (0..END).map(|t| clicks_a(t) + peer(&x, t)).collect();
    let first = left.iter().zip(&expect).position(|(g, w)| g.to_bits() != w.to_bits());
    assert_eq!(first.map(|t| (t, left[t], expect[t])), None, "(frame, engine, oracle) of the first differing sample");

    // The probes, by hand. History fill: the old delay meets A's notes that entered before the
    // adoption (1.0); the one entering after it (offset 1,152) is heard on B alone, at once.
    let at = |t: u64| left[t as usize];
    for k in 0..4 {
        assert_eq!(at(UP + 128 + 256 * k), 1.0, "fill block {k}");
    }
    assert_eq!(at(UP + 1_152), 0.5, "a pair entering in the fill window: B through the old delay, alone");
    assert_eq!(at(UP + 192 + 9_600), 1.0, "and both under the new timing later (B read again by the new delay)");
    // The crossfade: old 0.5 × (1 − j/256), new 0.5 × j/256; just after it, the new delay alone.
    assert_eq!(
        [at(UP + FILL_UP), at(UP + FILL_UP + 1), at(UP + FILL_UP + 128), at(UP + FILL_UP + 255), at(UP + FILL_UP + 256)],
        [0.5, 0.5 / 256.0, 0.25, 0.5 * 255.0 / 256.0, 0.5]
    );
    assert_eq!(at(UP + 860), 0.5, "the pre-adoption note on A keeps its due frame, unmatched");
    assert_eq!((at(UP + 11_600), at(UP + 12_600)), (1.0, 1.0), "post-adoption pairs meet");
    // Fixture-specific (this isolated, finite-delay click fixture, not a general guarantee): every
    // sample from the first full block after max(Ttap, 960, 9,600) = 9,600, at 9,728, is under the
    // new timing alone.
    for t in UP + 9_728..DOWN {
        let new_a = if events.iter().any(|e| e.1 && e.0 >= UP && e.0 + 9_600 == t) { 0.5 } else { 0.0 };
        assert_eq!(at(t), new_a + x(t as i64 - 9_600), "frame {t}: the new timing alone");
    }
    // Decrease: old contributions fade out over [0, 256), new ones fade in, the new delay alone after.
    assert_eq!([at(DOWN), at(DOWN + 1), at(DOWN + 128), at(DOWN + 255)], [0.5, 0.5 * 255.0 / 256.0, 0.25, 0.5 / 256.0]);
    assert_eq!([at(DOWN + 64), at(DOWN + 200), at(DOWN + 256)], [0.125, 0.5 * 200.0 / 256.0, 0.5]);
    assert_eq!(at(DOWN + 9_500), 0.5, "the pre-adoption note on A entered under 9,600 and keeps its due frame, unmatched");
    assert_eq!((at(DOWN + 2_960), at(DOWN + 3_960)), (1.0, 1.0), "post-adoption pairs meet");
}

#[test]
fn a_figure_no_plan_provisions_never_reaches_the_effects_timing() {
    // The stored value is 960, so the plans provision 960; an automation lane makes the running
    // effect report 4,800 from its first block. It keeps playing 960 late, compensated, and the
    // observation asks once for a plan. A plan provisioning 4,800 (the stored value raised) then
    // moves it.
    let lane = |s: &mut Session, a: TrackId| {
        let mut lane = AutomationLane::new(AutoParam::Plugin { slot: AutoParam::midi_effect_slot(0).unwrap(), param: "latency".into() });
        lane.points.push(AutomationPoint { at: 0, value: 4_800.0 });
        s.track_mut(a).unwrap().automation.push(lane);
    };
    // Notes at frames 1,000 and 10,000: none in the window a latency increase at 6,144 repeats.
    let notes = [40, 400];
    let (mut s, a) = two_paths(48_000, &notes, &[960.0]);
    lane(&mut s, a);
    let mut rig = Rig::new(48_000);
    rig.publish(&s);
    let early: Vec<(usize, bool)> = (0..24).map(|_| rig.block()).collect();
    assert!(early.iter().all(|b| *b == (960, false)), "{early:?}");
    assert_eq!(rig.mix.status().raw_latency_revision, 1, "the reported 4,800 differs from the provisioned 960, once");
    assert_eq!(nonzero(&rig.left), [(1_960, 1.0)], "the note plays 960 late and meets the other path");
    let (mut raised, _) = two_paths(48_000, &notes, &[4_800.0]);
    lane(&mut raised, a);
    rig.publish(&raised);
    let late: Vec<(usize, bool)> = (0..40).map(|_| rig.block()).collect();
    assert!(late.iter().all(|b| *b == (4_800, false)), "{late:?}");
    assert_eq!(nonzero(&rig.left), [(1_960, 1.0), (14_800, 1.0)], "the next note plays 4,800 late, compensated");
}

#[test]
fn a_keyed_insert_after_the_chain_meets_its_key() {
    // An audio track (not in the mix) holds an impulse at frame 3,000; the instrument track plays a
    // note at frame 3,000 through a 480-sample chain, then an insert that adds its key, taken from
    // the audio track. Aligned, the key's impulse lands on the note's click.
    let mut s = session(48_000);
    let a = clicks_track(&mut s, &[120], &[480.0]);
    let mut imp = vec![0.0f32; 12_000];
    imp[3_000] = 0.5;
    s.pool.insert(SourceId(50), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp.clone(), imp] })));
    let k = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let cid = s.new_clip_id();
    let kt = s.track_mut(k).unwrap();
    kt.playlist_mut().unwrap().clips.push(Clip::audio(cid, "key", SourceId(50), 0, 0, 12_000));
    kt.mixer.pan = vec![-1.0, 1.0];
    kt.mixer.output = Route::None;
    let mut keyed = Insert::new(KEYMIX);
    keyed.key = Some(KeySource { from: KeyFrom::Track(k), tap: Tap::Post });
    s.track_mut(a).unwrap().mixer.inserts[0] = Some(keyed);
    assert_eq!(nonzero(&offline(&s, 12_000)), [(3_000, 1.0)], "the key meets the click on the note's frame");
    let mut rig = Rig::new(48_000);
    rig.publish(&s);
    let blocks: Vec<(usize, bool)> = (0..24).map(|_| rig.block()).collect();
    assert!(blocks.iter().all(|b| *b == (480, false)), "{blocks:?}");
    assert_eq!(nonzero(&rig.left), [(3_480, 1.0)], "playback: the same, 480 later");
}

#[test]
fn a_note_reader_after_the_instrument_hears_each_event_on_the_frame_the_instrument_rendered_it() {
    // Every kind of event the reader is given (note-ons, note-offs and the sustain pedal here),
    // compared whole with what the instrument accepted of those kinds.
    let heard = |chain: &[f32]| {
        let mut s = session(48_000);
        let a = clicks_track(&mut s, &NOTES_48K, chain);
        let tr = s.track_mut(a).unwrap();
        tr.mixer.inserts[0] = Some(Insert::new(READER));
        if let ClipContent::Midi { sequence } = &mut tr.playlist_mut().unwrap().clips[0].content {
            sequence.ctrls.push(CtrlEvent { tick: 100, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
            sequence.ctrls.push(CtrlEvent { tick: 300, channel: 0, kind: CtrlKind::Cc(64), value: 0 });
        }
        let mut rig = Rig::new(48_000);
        rig.publish(&s);
        (0..48).for_each(|_| _ = rig.block());
        let kinds =
            |e: &PluginEvent| matches!(e.message, Message::NoteOn { .. } | Message::NoteOff { .. } | Message::Control { cc: 64 | 120 | 123, .. });
        let instrument: Vec<(u64, PluginEvent)> = rig.heard_by(CLICKS).into_iter().filter(|(_, e)| kinds(e)).collect();
        (instrument, rig.heard_by(READER), rig.mix.latency)
    };
    let summary = |v: &[(u64, PluginEvent)]| -> Vec<(u64, &'static str)> {
        v.iter()
            .map(|(f, e)| {
                let k = match e.message {
                    Message::NoteOn { .. } => "on",
                    Message::NoteOff { .. } => "off",
                    _ => "pedal",
                };
                (*f, k)
            })
            .collect()
    };
    let want = |d: u64| -> Vec<(u64, &'static str)> {
        let mut v = vec![(1_000 + d, "on"), (1_250 + d, "off"), (2_500 + d, "pedal"), (5_000 + d, "on"), (5_250 + d, "off")];
        v.extend([(7_500 + d, "pedal"), (10_000 + d, "on"), (10_250 + d, "off")]);
        v
    };
    let (instrument, reader, latency) = heard(&[]);
    assert_eq!((summary(&instrument), latency), (want(0), 0));
    assert_eq!(reader, instrument);
    let (instrument, reader, latency) = heard(&[480.0]);
    assert_eq!(latency, 480, "the track is compensated for the chain");
    assert_eq!(summary(&instrument), want(480), "the chain delays every event that reaches the instrument by 480");
    assert_eq!(reader, instrument, "the reader gets every event, whole, on the instrument's frame: no 480 added");
}

#[test]
fn a_frozen_track_records_the_chains_latency_and_its_effects_report_nothing_while_frozen() {
    let mut s = session(48_000);
    let a = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(a).unwrap();
    tr.instrument = Some(Insert::new("macro_oscillator"));
    assert_eq!(render_track_pre_fader_timed(&s, a, Range::new(0, 4_800)).1, 0);
    let mut fx = MidiEffectSlot::new("midi_test_latent");
    fx.params.insert("latency".into(), 480.0);
    s.track_mut(a).unwrap().midi_effects.push(fx);
    assert_eq!(render_track_pre_fader_timed(&s, a, Range::new(0, 4_800)).1, 480, "the freeze latency includes the chain's");
    // Frozen as Freeze stores it (its render on the timeline from 0, latency 480), with the chain
    // still in the session, the two-path mix plays exactly as it did live: the chain is not
    // counted again. The render is the click instrument's (0.5 on both channels at each note).
    let (live, a) = two_paths(48_000, &NOTES_48K, &[480.0]);
    let run = |s: &Session| {
        let mut rig = Rig::new(48_000);
        rig.publish(s);
        let blocks: Vec<(usize, bool)> = (0..48).map(|_| rig.block()).collect();
        assert!(blocks.iter().all(|b| *b == (480, false)), "the track's latency once: {blocks:?}");
        rig.left
    };
    let mut frozen = live.clone();
    let mut render = vec![0.0f32; 12_000];
    for n in [1_000, 5_000, 10_000] {
        render[n] = 0.5;
    }
    frozen.pool.insert(SourceId(60), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![render.clone(), render] })));
    let tr = frozen.track_mut(a).unwrap();
    tr.freeze = Some(Frozen { source: SourceId(60), start: 0, length: 12_000, hash: tr.freeze_hash(), revision: 0, latency: 480 });
    let live_out = run(&live);
    assert_eq!(nonzero(&live_out), [(1_480, 1.0), (5_480, 1.0), (10_480, 1.0)]);
    assert_eq!(run(&frozen), live_out, "the frozen track's output, not silent, equals the live chain's");
}

#[test]
fn the_chains_latency_allocates_nothing_on_the_audio_thread() {
    // Rendering a latent chain with notes flowing (the provisioning given every block, the
    // observation after it), and adopting a plan with a new provisioning, allocate nothing.
    MixEngine::force_serial(true);
    mark_audio_thread();
    let (s, _) = two_paths(48_000, &NOTES_48K, &[480.0]);
    let (raised, _) = two_paths(48_000, &NOTES_48K, &[960.0]);
    let mut rig = Rig::new(48_000);
    rig.publish(&s);
    rig.heard.lock().unwrap().reserve(4096);
    let ((), stats) = measure(|| {
        (0..24).for_each(|_| _ = rig.block());
    });
    assert_eq!(stats, AllocStats::default(), "the provisioning and the observation are fixed storage");
    let mut env = rig.compile(&raised);
    let (adopted, stats) = measure(|| {
        let a = rig.mix.adopt_plan(&mut env);
        (0..24).for_each(|_| _ = rig.block());
        a
    });
    assert_eq!(adopted, Adoption::Adopted);
    assert_eq!(stats, AllocStats::default(), "a plan with a new provisioning is adopted and played without allocating");
    rig.comp.reclaim(env);
    // The note at 5,000 played before the adoption (at 6,144): 480 late; the next 960 late.
    assert_eq!(nonzero(&rig.left), [(1_480, 1.0), (5_480, 1.0), (10_000 + 960, 1.0)]);
}
