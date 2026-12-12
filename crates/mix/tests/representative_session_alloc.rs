//! The audio thread allocates nothing while it renders a representative session, from its very
//! first block: a hardware insert with live input, an External Instrument, lookahead compressors,
//! a keyed compressor (key from another track), a send into a bus read by an aux with a latent
//! insert, and a frozen track. Every block is measured, block 0 included, at several host block
//! sizes, through a Stop and Play, a Locate, loop wraps (a block split at the loop end) and the
//! adoption of a structural plan during playback. Compile and reclaim run unmeasured, as on the
//! control thread.
//!
//! Two configurations: serial (no render workers, every strip on the callback's thread), and with
//! render workers as the live engine starts them (`start_render_workers`, the default), where a
//! callback with four or more strips takes the strip pool path, as a device callback does. The
//! count covers the callback's thread only: the render workers' own threads are not counted here.
//!
//! Each callback goes through the shared `rt_callback`, which marks the thread as the audio
//! thread, as the device callback marks its own: an unmarked thread renders a run of four or more
//! strips on Rayon's global pool (the offline path, `run_strips`), and that pool allocates: its
//! registry on first use, then a new block of its job queue every 63 jobs. The engine's test guard
//! refuses a count taken there (the last test).
//!
//! The binary installs `transit_rt::testing::CountingAlloc` and counts the test thread only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/rt_callback.rs"]
mod rt_callback;

use rt_callback::{Callback, rt_callback, rt_callback_with_workers};
use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_mix::{
    Adoption, DeviceGeneration, InstanceSpec, MixEngine, PlanCompiler, PlanEnvelope, PlanGeneration, PlanLimits, RenderTarget, TransportEpoch,
    plan_sinks,
};
use transit_model::{
    ChannelFormat, Clip, Frozen, HardwareLatency, Insert, IoMap, KeyFrom, KeySource, MidiOutChannel, MidiOutPort, MidiOutput, Route, SendSlot,
    Session, SourceAudio, SourceId, Tap, TrackId, TrackKind,
};
use transit_rt::testing::{CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const SR: u32 = 48_000;
const AT: usize = 2400;
const LEN: usize = 8_192;
/// The fake device's round trip: not a multiple of any block size below.
const D: usize = 700;
const SEND: &str = "Out 3-4";
const RET: &str = "In 3-4";
/// The loop of the wrap phase: its end falls inside a block for every block size but 1.
const LOOP: (usize, usize) = (2_000, 5_001);

/// A stereo audio track playing a 0.5 impulse at `AT` on both channels.
fn impulse_track(s: &mut Session, name: &str) -> TrackId {
    let mut sig = vec![0.0f32; LEN];
    sig[AT] = 0.5;
    let src = SourceId(s.next_id + 10_000);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![sig.clone(), sig] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let cid = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(cid, "imp", src, 0, 0, LEN as i64));
    tr.mixer.pan = vec![-1.0, 1.0];
    t
}

fn lookahead() -> Insert {
    let mut c = Insert::new("compressor");
    c.params.insert("lookahead".into(), 5.0);
    c
}

/// The session, and its Dry track (the plan adoption edits it).
fn representative() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let dry = impulse_track(&mut s, "Dry");
    let outboard = impulse_track(&mut s, "Outboard");
    s.track_mut(outboard).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let latent = impulse_track(&mut s, "Latent");
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    {
        let tr = s.track_mut(latent).unwrap();
        tr.mixer.inserts[0] = Some(lookahead());
        let mut keyed = Insert::new("compressor");
        keyed.key = Some(KeySource { from: KeyFrom::Track(dry), tap: Tap::Post });
        tr.mixer.inserts[1] = Some(keyed);
        tr.mixer.sends[0] = Some(SendSlot { level_db: -6.0, ..SendSlot::new(Route::Bus(bus)) });
    }
    {
        let tr = s.track_mut(aux).unwrap();
        tr.mixer.input = Route::Bus(bus);
        tr.mixer.inserts[0] = Some(lookahead());
    }
    let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
    {
        let tr = s.track_mut(synth).unwrap();
        let mut ins = Insert::external("In 1-2");
        ins.external.as_mut().unwrap().manual_ms = Some(500.0 * 1000.0 / SR as f32);
        tr.instrument = Some(ins);
        tr.midi_output = MidiOutput::External {
            port: MidiOutPort { backend: "fake".into(), name: "SYNTH".into(), ordinal: 0, id: String::new() },
            channel: MidiOutChannel::Channel(0),
            offset_ms: 0.0,
        };
    }
    let frozen = impulse_track(&mut s, "Frozen");
    let render = SourceId(s.next_id + 20_000);
    s.pool.insert(render, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![vec![0.0; LEN]; 2] })));
    s.track_mut(frozen).unwrap().freeze = Some(Frozen { source: render, start: 0, length: LEN as i64, hash: 0, revision: 0, latency: 300 });
    (s, dry)
}

fn io() -> IoMap {
    let mut io = IoMap::for_device("test", "fake duplex", 4, 4);
    io.set_hardware_latency(HardwareLatency {
        send: SEND.into(),
        ret: RET.into(),
        round_trip_frames: D as u32,
        rate: SR,
        measured_at: 1,
        input_device: String::new(),
        input_ports: Vec::new(),
        device_rate: 0,
        normalized_frames: None,
    });
    io
}

/// The engine on the fake duplex device: every output channel comes back on the same input
/// channel `D` device frames later.
struct Rig {
    mix: MixEngine,
    compiler: PlanCompiler,
    block: usize,
    generation: u64,
    out: Vec<Vec<f32>>,
    /// Where each sink channel goes on the device.
    dest: Vec<u16>,
    main_w: usize,
    /// The device's output per channel, indexed by device frame (preallocated).
    device: Vec<Vec<f32>>,
    /// Device frames played so far.
    t: usize,
    /// Callbacks rendered so far, for the failure message.
    blocks: usize,
    /// The render workers' reader (with workers), and their figures at the last check.
    workers: Option<transit_mix::StripFaultsReader>,
    seen: [transit_mix::WorkerHeapFigures; transit_mix::MAX_RENDER_WORKERS],
}

impl Rig {
    fn new(s: &Session, block: usize, frames: usize, workers: bool) -> Self {
        let io = io();
        let target =
            RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: block as u32, out_channels: io.outputs, in_channels: io.inputs };
        let mut compiler = PlanCompiler::new(target, PlanLimits::default());
        compiler.set_io(Arc::new(io.clone()));
        let sinks = plan_sinks(s, &io, io.outputs);
        let main_w = transit_mix::main_channels(s);
        let mut mix = MixEngine::realtime(target);
        mix.input = vec![vec![0.0; block]; usize::from(io.inputs)];
        if workers {
            // As the live engine starts them (playback's plan bridge), off the audio thread.
            assert!(mix.start_render_workers(s.tracks.len()) > 0, "this machine runs render workers");
        }
        let workers = mix.strip_faults();
        Rig {
            mix,
            compiler,
            block,
            generation: 0,
            out: vec![vec![0.0f32; block]; main_w + sinks.channels()],
            dest: sinks.destinations(),
            main_w,
            device: vec![vec![0.0; frames + 2 * block]; usize::from(io.outputs)],
            t: 0,
            blocks: 0,
            workers,
            seen: Default::default(),
        }
    }

    /// Control thread: compiles `s` as the next plan.
    fn compile(&mut self, s: &Session) -> PlanEnvelope {
        self.generation += 1;
        let block = self.block;
        let mut maker = |spec: &InstanceSpec, _: transit_mix::SlotGen| {
            transit_mix::create_instance(&spec.id, spec.state.as_deref(), SR as f32, block, spec.ch)
                .map(|n| transit_mix::NewInstance { plugin: n.plugin, refused_state: false })
        };
        self.compiler.compile(Arc::new(s.clone()), self.compiler.active(), PlanGeneration::from_raw(self.generation), &mut maker).unwrap()
    }

    /// Strip renders the render workers have done so far (0 without workers).
    fn worker_renders(&self) -> u64 {
        self.workers.as_ref().map_or(0, |w| w.worker_heap().iter().map(|f| f.renders).sum())
    }

    /// Control thread: takes back what an adoption displaced.
    fn reclaim(&mut self, env: PlanEnvelope) {
        self.compiler.reclaim(env);
    }

    /// One device callback of `self.block` frames: `before` (the transport's work on the audio
    /// thread, such as a reset or a plan adoption), then the session from `pos`, split where
    /// `wrap` says (`(frames before the loop end, the loop start)`). Asserts it allocated and
    /// freed nothing, naming the callback.
    fn callback(&mut self, phase: &str, pos: usize, wrap: Option<(usize, usize)>, before: impl FnOnce(&mut MixEngine)) {
        let (block, t) = (self.block, self.t);
        for (c, input) in self.mix.input.iter_mut().enumerate() {
            for (i, x) in input.iter_mut().enumerate() {
                *x = (t + i).checked_sub(D).map_or(0.0, |k| self.device[c][k]);
            }
        }
        let phase = format!("{phase}, position {pos}");
        let (mix, out, workers, seen) = (&mut self.mix, &mut self.out, self.workers.as_ref(), &mut self.seen);
        rt_callback_with_workers(Callback { index: self.blocks, phase: &phase, block }, workers, seen, || {
            before(mix);
            match wrap {
                // Two renders in one callback, as the transport issues them at a loop end (what
                // the device hears of the head is not this test's subject).
                Some((head, start)) => {
                    mix.render_active(pos as i64, head, out);
                    mix.set_transport_epoch(TransportEpoch(1_000 + t as u64));
                    mix.render_active(start as i64, block - head, out);
                }
                None => mix.render_active(pos as i64, block, out),
            }
        });
        for (k, &d) in self.dest.iter().enumerate() {
            for i in 0..block {
                self.device[usize::from(d)][t + i] += self.out[self.main_w + k][i];
            }
        }
        self.t += block;
        self.blocks += 1;
    }
}

fn play_representative_session(block: usize, workers: bool) {
    // At least 60 callbacks and 4,096 frames per phase: more than 200 callbacks in all.
    let per_phase = 60.max(4_096usize.div_ceil(block));
    let frames = 5 * per_phase * block + block;
    let (mut s, dry) = representative();
    let mut rig = Rig::new(&s, block, frames, workers);
    // The first plan is adopted in the first callback, as the device's first callback does.
    let mut env = rig.compile(&s);
    let mut pos = 0;
    // With workers, callback 0 waits for every strip (the deterministic deadline): no strip has a
    // cost history yet, so the admission rule refuses every unpinned one inline and a worker must
    // render it. That makes the worker check below check something, whatever the host's load.
    rig.mix.hold_until_alone(&[]);
    rig.callback("first block, adopting the first plan", pos, None, |mix| assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted));
    rig.mix.clock_deadline();
    rig.reclaim(env);
    if workers {
        let (phase1, _) = rig.mix.strip_phases();
        let unpinned = (0..phase1).filter(|&i| !rig.mix.strip_pinned(i)).count();
        assert!(unpinned > 0, "the session has strips a worker can take");
        assert!(
            rig.worker_renders() >= unpinned as u64,
            "callback 0: every unpinned strip ({unpinned}) rendered on a worker: {}",
            rig.worker_renders()
        );
    }
    pos += block;
    for _ in 1..per_phase {
        rig.callback("play", pos, None, |_| {});
        pos += block;
    }
    assert!(rig.mix.latency >= D, "the hardware insert's round trip is counted: the session's elements are live ({})", rig.mix.latency);

    // Stop and Play from where it stopped: a reset and a new transport epoch on the audio thread.
    rig.callback("stop and play", pos, None, |mix| {
        mix.reset();
        mix.set_transport_epoch(TransportEpoch(2));
    });
    pos += block;
    for _ in 1..per_phase {
        rig.callback("play after stop", pos, None, |_| {});
        pos += block;
    }

    // Locate while playing.
    pos = 1_234;
    rig.callback("locate", pos, None, |mix| mix.set_transport_epoch(TransportEpoch(3)));
    pos += block;
    for _ in 1..per_phase {
        rig.callback("play after locate", pos, None, |_| {});
        pos += block;
    }

    // Loop wraps: each callback that reaches the loop end continues from the loop start.
    pos = LOOP.0;
    let mut wraps = 0;
    for _ in 0..per_phase {
        if pos + block > LOOP.1 {
            let head = LOOP.1 - pos;
            if head == 0 {
                rig.callback("loop wrap", LOOP.0, None, |mix| mix.set_transport_epoch(TransportEpoch(4 + wraps as u64)));
            } else {
                rig.callback("loop wrap", pos, Some((head, LOOP.0)), |_| {});
            }
            pos = LOOP.0 + block - head;
            wraps += 1;
        } else {
            rig.callback("loop", pos, None, |_| {});
            pos += block;
        }
    }
    assert!(wraps > 0, "the loop phase wrapped");

    // A structural edit during playback: a lookahead compressor on the dry track changes the
    // plan's latency; the plan is adopted in a callback.
    s.track_mut(dry).unwrap().mixer.inserts[0] = Some(lookahead());
    // As playback does, the plan is adopted only once every strip is home from the render workers.
    let mut env = rig.compile(&s);
    let mut waited = 0;
    // The edited Dry strip starts again with no history: its first render is a worker's (waited
    // for, as at callback 0).
    rig.mix.hold_until_alone(&[]);
    let before = rig.worker_renders();
    loop {
        let mut adopted = false;
        rig.callback("plan adoption", pos, None, |mix| {
            if mix.render_workers_settled() {
                adopted = mix.adopt_plan(&mut env) == Adoption::Adopted;
            }
        });
        pos += block;
        waited += 1;
        if adopted {
            rig.mix.clock_deadline();
            if workers {
                assert!(rig.worker_renders() > before, "the plan adoption: the edited strip rendered on a worker");
            }
            break;
        }
        assert!(waited < per_phase, "the plan was adopted within a phase");
    }
    rig.reclaim(env);
    for _ in waited..per_phase {
        rig.callback("play after adoption", pos, None, |_| {});
        pos += block;
    }
    assert!(rig.blocks > 200, "{} callbacks", rig.blocks);
    assert_eq!(rig.mix.status().capacity_exceeded, 0, "the plan's delay lines hold the round trip");
    if workers {
        let reader = rig.mix.strip_faults().expect("render workers");
        let pool = reader.snapshot();
        assert!(pool.blocks > 0, "the strip pool rendered: {pool:?}");
        // Every strip home: a render that finished after the last callback is counted too.
        transit_rt::testing::stall::until("every strip home", || rig.mix.render_workers_settled());
        let heap = reader.worker_heap();
        // Which strips a worker takes and which the callback renders inline is decided by timing
        // (admission, the finish sweep), so how many renders each worker did is reported, not
        // asserted; what any of them allocated is asserted.
        println!("block size {block}, per render worker (renders, first render, all renders): {heap:?}");
        for (k, w) in heap.iter().enumerate() {
            assert!(w.total.is_zero(), "render worker {k} allocated or freed while rendering: {w:?}");
        }
    }
}

#[test]
fn the_representative_session_allocates_nothing_at_one_frame_blocks() {
    play_representative_session(1, false);
}

#[test]
fn the_representative_session_allocates_nothing_at_32_frame_blocks() {
    play_representative_session(32, false);
}

#[test]
fn the_representative_session_allocates_nothing_at_97_frame_blocks() {
    play_representative_session(97, false);
}

#[test]
fn the_representative_session_allocates_nothing_at_512_frame_blocks() {
    play_representative_session(512, false);
}

#[test]
fn the_representative_session_allocates_nothing_at_1024_frame_blocks() {
    play_representative_session(1_024, false);
}

/// The engine's test guard: a count taken while this session's strips render on an unmarked thread
/// measures the offline path, and is refused with a message that says so.
#[test]
#[should_panic(expected = "measuring the offline path")]
fn counting_an_unmarked_render_of_four_strips_is_refused_as_the_offline_path() {
    let (s, _) = representative();
    let mut rig = Rig::new(&s, 256, 4 * 256, false);
    let mut env = rig.compile(&s);
    assert_eq!(rig.mix.adopt_plan(&mut env), Adoption::Adopted);
    rig.reclaim(env);
    assert!(!transit_mix::on_audio_thread());
    let _ = measure(|| rig.mix.render_active(0, 256, &mut rig.out));
}

/// The shared callback check puts the thread's mark back when the callback unwinds: a failing
/// test leaves no thread marked as the audio thread for the next test on it.
#[test]
fn a_callback_that_unwinds_leaves_the_thread_unmarked() {
    assert!(!transit_mix::on_audio_thread());
    let unwound = std::panic::catch_unwind(|| rt_callback(Callback { index: 0, phase: "unwinding", block: 1 }, || panic!("inside the callback")));
    assert!(unwound.is_err());
    assert!(!transit_mix::on_audio_thread(), "the mark is restored on unwind");
}

#[test]
fn with_render_workers_the_representative_session_allocates_nothing_at_one_frame_blocks() {
    play_representative_session(1, true);
}

#[test]
fn with_render_workers_the_representative_session_allocates_nothing_at_32_frame_blocks() {
    play_representative_session(32, true);
}

#[test]
fn with_render_workers_the_representative_session_allocates_nothing_at_97_frame_blocks() {
    play_representative_session(97, true);
}

#[test]
fn with_render_workers_the_representative_session_allocates_nothing_at_512_frame_blocks() {
    play_representative_session(512, true);
}

#[test]
fn with_render_workers_the_representative_session_allocates_nothing_at_1024_frame_blocks() {
    play_representative_session(1_024, true);
}
