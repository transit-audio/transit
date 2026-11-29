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
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, Message, MixEngine, NewInstance, PlanCompiler, PlanEnvelope, PlanGeneration, PlanLimits, PluginEvent,
    RangeRender, RenderTarget, SlotGen, mark_audio_thread, render_track_pre_fader_timed,
};
use transit_model::{
    AutoParam, AutomationLane, AutomationPoint, ChannelFormat, Clip, Frozen, Insert, KeyFrom, KeySource, MidiEffectSlot, Route, Session, SourceAudio,
    SourceId, Tap, TrackId, TrackKind,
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
        let instrument = self.id == CLICKS;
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
            CLICKS | READER => {
                let id = if spec.id == CLICKS { CLICKS } else { READER };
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
            mix: MixEngine::realtime(target(rate)),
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

/// 120 BPM at 96 kHz: 50 frames a tick. A note every 24,000 frames from frame 5,000.
fn notes_96k() -> Vec<i64> {
    (0..12).map(|k| 100 + 480 * k).collect()
}

#[test]
fn deferred_activation_keeps_every_block_compensated_through_an_increase_and_a_decrease() {
    // The effect's parameter goes from 960 to 9,600 and back, at 96 kHz; the first plan's lines
    // hold 8,192 (960 needs no more), so 9,600 needs replacement lines. Each new plan is compiled
    // while the old one keeps playing, and adopted at a later block start, between notes.
    let (s960, _) = two_paths(96_000, &notes_96k(), &[960.0]);
    let (s9600, _) = two_paths(96_000, &notes_96k(), &[9_600.0]);
    let mut rig = Rig::new(96_000);
    rig.publish(&s960);
    let (raise_at, up_at, lower_at, down_at) = (312 * BLOCK, 348 * BLOCK, 500 * BLOCK, 629 * BLOCK);
    let end = 1_160 * BLOCK;
    let mut pending = None;
    let mut blocks = Vec::new();
    while (rig.pos as usize) < end {
        let pos = rig.pos as usize;
        if pos == raise_at {
            pending = Some(rig.compile(&s9600));
        } else if pos == lower_at {
            pending = Some(rig.compile(&s960));
        } else if pos == up_at || pos == down_at {
            rig.adopt(pending.take().unwrap());
        }
        blocks.push((pos, rig.block()));
    }
    for (pos, (latency, clamped)) in blocks {
        let want = if (up_at..down_at).contains(&pos) { 9_600 } else { 960 };
        assert_eq!((latency, clamped), (want, false), "the block at {pos}: compensated for what plays, never clamped");
    }
    // Every note meets the other path's at its frame plus the latency in force when it played: the
    // compensation steps once, at each adoption, and never misaligns a note.
    let want: Vec<(usize, f32)> = (0..12usize)
        .map(|k| {
            let n = 5_000 + 24_000 * k;
            (n + if (up_at..down_at).contains(&n) { 9_600 } else { 960 }, 1.0)
        })
        .collect();
    assert_eq!(nonzero(&rig.left), want);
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
fn a_note_reader_after_the_instrument_hears_each_note_on_the_frame_the_instrument_rendered_it() {
    let notes = |chain: &[f32]| {
        let mut s = session(48_000);
        let a = clicks_track(&mut s, &NOTES_48K, chain);
        s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new(READER));
        let mut rig = Rig::new(48_000);
        rig.publish(&s);
        (0..48).for_each(|_| _ = rig.block());
        let on = |v: Vec<(u64, PluginEvent)>| {
            v.into_iter().filter(|(_, e)| matches!(e.message, Message::NoteOn { .. })).map(|(f, _)| f).collect::<Vec<_>>()
        };
        (on(rig.heard_by(CLICKS)), on(rig.heard_by(READER)), rig.mix.latency)
    };
    assert_eq!(notes(&[]), (vec![1_000, 5_000, 10_000], vec![1_000, 5_000, 10_000], 0));
    let (instrument, reader, latency) = notes(&[480.0]);
    assert_eq!(latency, 480, "the track is compensated for the chain");
    assert_eq!(instrument, [1_480, 5_480, 10_480], "the chain delays what reaches the instrument by 480");
    assert_eq!(reader, instrument, "the reader gets each note on the instrument's frame: no 480 added");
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
    // Frozen with that latency, the track plays its render: the chain is not counted again.
    s.pool.insert(SourceId(60), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4_800]; 2] })));
    let tr = s.track_mut(a).unwrap();
    tr.freeze = Some(Frozen { source: SourceId(60), start: -480, length: 4_800, hash: tr.freeze_hash(), revision: 0, latency: 480 });
    let mut rig = Rig::new(48_000);
    rig.publish(&s);
    let blocks: Vec<(usize, bool)> = (0..4).map(|_| rig.block()).collect();
    assert!(blocks.iter().all(|b| *b == (480, false)), "the frozen track's latency only: {blocks:?}");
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
