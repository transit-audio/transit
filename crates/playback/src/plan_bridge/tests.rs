//! Exercise the production bridge, compiler and engine without opening a device.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::panic)]

use crate::{MeterSnapshot, plan_bridge, publication::Service, record::InputRing};
use std::sync::{Arc, Mutex};
use transit_audio_io::AudioBuffer;
use transit_mix::{CompileError, DeviceGeneration, EnvelopeState, InstanceSpec, NewInstance, PlanGeneration, PlanLimits, RenderTarget, SlotGen};
use transit_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use transit_rt::testing::measure;

#[global_allocator]
static ALLOC: transit_rt::testing::CountingAlloc = transit_rt::testing::CountingAlloc;

fn target() -> RenderTarget {
    RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 }
}

fn make(spec: &InstanceSpec, _: SlotGen) -> Option<NewInstance> {
    transit_mix::create_instance(&spec.id, spec.state.as_deref(), 48_000.0, 512, spec.ch)
}

fn session(format: ChannelFormat) -> Session {
    let mut s = Session::default();
    s.outputs[0].format = format;
    let track = s.add_track(TrackKind::Audio, format, None);
    let channels = (0..format.channels()).map(|i| vec![(i + 1) as f32 * 0.1; 8192]).collect();
    s.pool.insert(SourceId(5), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    let clip = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", SourceId(5), 0, 0, 8192));
    s
}

fn adopt(audio: &mut plan_bridge::Audio) {
    let (result, stats) = measure(|| audio.service(&mut super::callback_scope(), true));
    assert_eq!(result, Service::Returned);
    assert!(stats.is_zero(), "adoption: {stats:?}");
}

#[test]
fn coalescing_and_stalled_control_bound_construction_and_retirement() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let mut s = session(ChannelFormat::Stereo);
    s.tracks[0].mixer.inserts.push(Some(Insert::new("gain")));
    let first = Arc::new(s.clone());
    let weak = Arc::downgrade(&first);
    control.request(first, None);
    let mut constructed = 0;
    let mut factory = |spec: &InstanceSpec, generation| {
        constructed += 1;
        make(spec, generation)
    };
    assert!(control.prepare(&mut factory).unwrap());
    for i in 0..100 {
        let mut edit = s.clone();
        edit.name = format!("edit {i}");
        control.request(Arc::new(edit), None);
        assert!(!control.prepare(&mut factory).unwrap());
    }
    adopt(&mut audio);
    assert_eq!(control.active(), PlanGeneration::EMPTY);
    assert_eq!(audio.engine().session().name, s.name);
    assert!(!control.prepare(&mut factory).unwrap(), "a returned but unreclaimed credit stays spent");
    assert!(matches!(control.poll(), Some(super::ReturnReport { state: EnvelopeState::Returned { .. }, .. })));
    assert!(control.prepare(&mut factory).unwrap());
    adopt(&mut audio);
    assert_eq!(audio.engine().session().name, "edit 99");
    assert!(weak.upgrade().is_some(), "old session is still held by the return envelope");
    control.poll();
    assert!(weak.upgrade().is_none());
    assert_eq!(constructed, 1, "no speculative instance construction while the credit is spent");
    control.retire(audio);
}

#[test]
fn a_layout_change_waits_for_the_boundary_and_cannot_readmit_within_one_callback() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Surround51)), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    let ((), stats) = measure(|| audio.render(0, 512));
    assert!(stats.is_zero(), "render/meters: {stats:?}");
    let old = audio.output().to_vec();
    let fold = *audio.fold();
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    control.prepare(&mut make).unwrap();
    let mut callback = super::callback_scope();
    let (_, stats) = measure(|| {
        for _ in 0..4 {
            assert_eq!(audio.service(&mut callback, false), Service::Empty);
        }
    });
    assert!(stats.is_zero());
    assert_eq!(audio.output(), old);
    assert_eq!(audio.fold(), &fold);
    assert_eq!(audio.service(&mut callback, true), Service::Returned);
    control.poll();
    control.request(Arc::new(session(ChannelFormat::Surround51)), None);
    control.prepare(&mut make).unwrap();
    assert_eq!(audio.service(&mut callback, true), Service::Empty, "same device callback, next conversion chunk");
    assert_eq!(audio.output().len(), 2);
    adopt(&mut audio);
    assert_eq!(audio.output().len(), 6);
    control.retire(audio);
}

#[test]
fn input_storage_and_ring_owners_return_with_the_displaced_plan() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let s = Arc::new(session(ChannelFormat::Stereo));
    let first = InputRing::new(3, 48_000);
    let weak = Arc::downgrade(&first);
    control.request(Arc::clone(&s), Some(first));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    assert_eq!(audio.engine().input.len(), 3);
    control.request(Arc::clone(&s), Some(InputRing::new(1, 48_000)));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    assert_eq!(audio.engine().input.len(), 1);
    assert!(weak.upgrade().is_some());
    control.poll();
    assert!(weak.upgrade().is_none(), "last ring owner released on control");
    control.request(s, None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    assert!(audio.engine().input.is_empty());
    control.retire(audio);
}

#[test]
fn meter_snapshots_follow_confirmed_layout_and_clear_without_audio_heap_work() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let s = session(ChannelFormat::Surround51);
    let id = s.tracks[0].id;
    control.request(Arc::new(s), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    let ((), stats) = measure(|| audio.render(0, 128));
    assert!(stats.is_zero(), "{stats:?}");
    let mut meters = MeterSnapshot::default();
    control.copy_meters(&mut meters);
    assert!(meters.tracks.is_empty(), "adoption has not yet been confirmed to control");
    control.poll();
    control.copy_meters(&mut meters);
    assert_eq!(meters.main.peaks.len(), 6);
    assert_eq!(meters.tracks[&id].peaks.len(), 6);
    assert!(meters.main.peak[0] > 0.09);
    let ((), stats) = measure(|| audio.clear_meters());
    assert!(stats.is_zero());
    control.copy_meters(&mut meters);
    assert_eq!(meters.main.peak, [0.0; 2]);
    control.request(Arc::new(Session::default()), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    control.copy_meters(&mut meters);
    assert!(!meters.tracks.contains_key(&id));
    control.retire(audio);
}

/// A master insert taken out after it was handed a mix that was already out of range: the control
/// side's snapshot carries that with the failure, so the status line does not blame the insert.
#[test]
fn meter_snapshots_say_a_failed_insert_was_handed_audio_out_of_range() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let mut s = Session::default();
    s.pool.insert(SourceId(7), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![f32::MAX; 4096]; 2] })));
    for _ in 0..2 {
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let clip = s.new_clip_id();
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "loud", SourceId(7), 0, 0, 4096));
    }
    // Two tracks at the float limit sum to infinity on the main mix, which the master's Gain passes on.
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    control.request(Arc::new(s), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    let ((), stats) = measure(|| audio.render(0, 128));
    assert!(stats.is_zero(), "{stats:?}");
    control.poll();
    let mut meters = MeterSnapshot::default();
    control.copy_meters(&mut meters);
    let failures = meters.tracks[&master].plugin_failures;
    assert_eq!((failures.count, failures.last, failures.last_input), (1, 0, true));
    control.retire(audio);
}

/// The snapshot says which plug-in silenced a strip and why for as long as the strip is silenced,
/// in one word a reader cannot tear, and stops saying it with the first block after the reset. The
/// callback publishes it without heap work.
#[test]
fn meter_snapshots_say_which_plugin_silenced_a_strip_until_the_reset() {
    use transit_mix::{Contained, ContainedCause, INSTRUMENT_SLOT};
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let mut s = Session::default();
    s.pool.insert(SourceId(7), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![f32::MAX; 4096]; 2] })));
    let mut tracks = Vec::new();
    for _ in 0..2 {
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let clip = s.new_clip_id();
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "loud", SourceId(7), 0, 0, 4096));
        tracks.push(track);
    }
    // Two tracks at the float limit sum to infinity on the main mix, which the master's Gain passes on.
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    control.request(Arc::new(s), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    let mut meters = MeterSnapshot::default();
    control.copy_meters(&mut meters);
    assert_eq!(meters.tracks[&master].contained, None, "before a block is rendered");
    let ((), stats) = measure(|| audio.render(0, 128));
    assert!(stats.is_zero(), "{stats:?}");
    control.copy_meters(&mut meters);
    let fed = Some(Contained { slot: 0, cause: ContainedCause::Input, at: Some(0) });
    assert_eq!(meters.tracks[&master].contained, fed, "with the position of the first invalid sample");
    assert_eq!(meters.tracks[&tracks[0]].contained, None, "the tracks are not silenced");
    // Past the clips nothing is out of range, and the master is still silenced.
    audio.render(8192, 128);
    control.copy_meters(&mut meters);
    assert_eq!(meters.tracks[&master].contained, fed);
    let ((), stats) = measure(|| {
        audio.reset();
        audio.render(8192, 128);
    });
    assert!(stats.is_zero(), "{stats:?}");
    control.copy_meters(&mut meters);
    assert_eq!(meters.tracks[&master].contained, None, "the reset brought the master back");
    // Every value survives the word it is published in.
    for contained in [
        None,
        Some(Contained { slot: 0, cause: ContainedCause::Invalid, at: Some(0) }),
        Some(Contained { slot: 9, cause: ContainedCause::Input, at: Some(-48_000) }),
        Some(Contained { slot: 9, cause: ContainedCause::Input, at: Some(i64::MAX) }),
        Some(Contained { slot: INSTRUMENT_SLOT, cause: ContainedCause::Error, at: None }),
    ] {
        let at = contained.and_then(|c| c.at).unwrap_or(super::NO_POSITION);
        assert_eq!(super::contained_of(super::contained_word(contained), at), contained);
    }
    control.retire(audio);
}

/// #395: the per-channel RMS rides the same publication as the peaks: the control side's snapshot
/// carries it per channel (and the stereo pair), the callback publishes it without heap work, and
/// clearing zeroes it.
#[test]
fn meter_snapshots_carry_the_rms_per_channel() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let channels = vec![vec![0.25f32; 48_000], vec![-0.5f32; 48_000]];
    s.pool.insert(SourceId(6), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    let clip = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(6), 0, 0, 48_000));
    control.request(Arc::new(s), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    // 300 ms at 48 kHz is 14 400 frames: 32 blocks of 512 fill the window.
    let ((), stats) = measure(|| {
        for block in 0..32i64 {
            audio.render(block * 512, 512);
        }
    });
    assert!(stats.is_zero(), "{stats:?}");
    control.poll();
    let mut meters = MeterSnapshot::default();
    control.copy_meters(&mut meters);
    let m = &meters.tracks[&track];
    assert_eq!(m.rms_channels.len(), 2);
    assert!((m.rms_channels[0] - 0.25).abs() < 1e-4 && (m.rms_channels[1] - 0.5).abs() < 1e-4, "{:?}", m.rms_channels);
    assert_eq!(m.rms, [m.rms_channels[0], m.rms_channels[1]]);
    assert_eq!(meters.main.rms_channels.len(), meters.main.peaks.len());
    assert!(meters.main.rms[0] > 0.1, "the main bus: {:?}", meters.main.rms);
    let ((), stats) = measure(|| audio.clear_meters());
    assert!(stats.is_zero());
    control.copy_meters(&mut meters);
    assert_eq!((meters.tracks[&track].rms, meters.main.rms), ([0.0; 2], [0.0; 2]));
    control.retire(audio);
}

#[test]
fn target_and_storage_limits_reject_before_factories_or_active_changes() {
    let (mut control, audio) = plan_bridge::pair(target(), PlanLimits { tracks: 0, ..PlanLimits::default() });
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    assert!(matches!(control.prepare(&mut |_, _| panic!("factory must not run")), Err(CompileError::ResourceLimit { .. })));
    control.request(Arc::new(Session::new("other rate", transit_time::SampleRate::new(44_100).unwrap())), None);
    assert!(matches!(control.prepare(&mut |_, _| panic!("factory must not run")), Err(CompileError::TargetMismatch { .. })));
    assert_eq!(control.active(), PlanGeneration::EMPTY);
    control.retire(audio);

    let (mut control, audio) = plan_bridge::pair(target(), PlanLimits::default());
    let input = InputRing::new(1, 48_000);
    // A corrupted public channel descriptor must not cause unbounded preparation.
    input.channels.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
    control.request(Arc::new(Session::default()), Some(input));
    assert!(matches!(control.prepare(&mut |_, _| panic!("factory must not run")), Err(CompileError::ResourceLimit { what: "playback storage", .. })));
    control.retire(audio);
}

#[test]
fn rejected_instances_keep_their_binding_when_reused_and_status_never_crosses_generations() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let mut s = session(ChannelFormat::Stereo);
    s.tracks[0].mixer.inserts.push(Some(Insert::new("gain")));
    let s = Arc::new(s);
    control.request(Arc::clone(&s), None);
    control.prepare(&mut make).unwrap();
    let binding = control.pending_bindings().unwrap();
    audio.mix = transit_mix::MixEngine::realtime(RenderTarget { device: DeviceGeneration(2), ..target() });
    adopt(&mut audio);
    assert!(matches!(control.poll(), Some(super::ReturnReport { state: EnvelopeState::Rejected { .. }, .. })));
    assert_eq!(control.active(), PlanGeneration::EMPTY);
    assert!(control.active_bindings().is_empty());
    assert!(control.take_released().is_empty(), "refused instance is retained in the bounded compiler pool");
    audio.mix = transit_mix::MixEngine::realtime(target());
    control.request(Arc::clone(&s), None);
    control.prepare(&mut |_, _| panic!("pooled instance must be reused")).unwrap();
    assert_eq!(control.pending_bindings().unwrap(), binding);
    adopt(&mut audio);
    control.poll();
    audio.render(0, 64); // queue one old-generation report without polling it
    let old_generation = control.active();
    control.request(s, None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    audio.render(64, 64); // old report still occupies the one-slot status queue
    control.poll();
    assert!(control.status().is_none(), "old report was discarded, not attributed to the newly confirmed plan");
    let ((), stats) = measure(|| audio.render(128, 64));
    assert!(stats.is_zero());
    control.poll();
    let report = control.status().unwrap();
    assert_eq!(report.generation, control.active());
    assert!(report.generation > old_generation);
    assert_eq!(control.active_bindings(), binding);
    control.retire(audio);
}

struct Tracked {
    inner: Box<dyn transit_dsp::Plugin>,
    drops: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    /// Panics on a note release (armed to unwind inside an adoption's commit).
    panic_release: Option<Arc<std::sync::atomic::AtomicBool>>,
    panic_processing: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl transit_dsp::Plugin for Tracked {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, rate: f32, block: usize, channels: usize) {
        self.inner.prepare(rate, block, channels);
    }
    fn reset(&mut self) {
        assert!(!self.panic_processing.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)), "reset after torn adoption");
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.inner.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        assert!(!self.panic_processing.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)), "process after torn adoption");
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        assert!(!self.panic_processing.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)), "note after torn adoption");
        self.inner.note_on(offset, note, velocity);
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        assert!(!self.panic_release.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)), "injected release adoption fault");
        assert!(!self.panic_processing.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)), "release after torn adoption");
        self.inner.note_off(offset, note);
    }
    fn all_notes_off(&mut self) {
        assert!(
            !self.panic_processing.as_ref().is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)),
            "all-notes-off after torn adoption"
        );
        self.inner.all_notes_off();
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.drops.lock().unwrap().push(std::thread::current().id());
    }
}

#[test]
fn shutdown_recovers_queued_returned_rejected_and_live_instances_on_control() {
    for stage in 0..5 {
        let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
        let mut s = session(ChannelFormat::Stereo);
        s.tracks[0].mixer.inserts.push(Some(Insert::new("clap:test.owned")));
        let drops = Arc::new(Mutex::new(Vec::new()));
        control.request(Arc::new(s), None);
        control
            .prepare(&mut |spec, _| {
                let mut inner = transit_dsp::create("gain")?;
                inner.prepare(48_000.0, 512, spec.ch);
                Some(NewInstance {
                    plugin: Box::new(Tracked { inner, drops: Arc::clone(&drops), panic_release: None, panic_processing: None }),
                    refused_state: false,
                })
            })
            .unwrap();
        let bindings = control.pending_bindings().unwrap();
        if stage == 4 {
            audio.mix = transit_mix::MixEngine::realtime(RenderTarget { device: DeviceGeneration(2), ..target() });
        }
        if stage != 0 {
            // The owner stays on control in production; this harness returns the entire
            // endpoint without dropping it on the spawned rendering thread.
            audio = std::thread::spawn(move || {
                let (_, stats) = measure(|| {
                    if stage == 3 {
                        audio.return_pending(&mut super::callback_scope());
                    } else {
                        audio.service(&mut super::callback_scope(), true);
                    }
                });
                (audio, stats)
            })
            .join()
            .map(|(audio, stats)| {
                assert!(stats.is_zero(), "{stats:?}");
                audio
            })
            .unwrap();
        }
        if stage == 2 {
            control.poll();
        }
        assert!(drops.lock().unwrap().is_empty());
        let released = control.retire(audio);
        assert_eq!(released, bindings);
        assert_eq!(*drops.lock().unwrap(), [std::thread::current().id()]);
    }
}

#[test]
fn an_adoption_unwind_keeps_the_outer_envelope_until_control_teardown() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(track).unwrap().instrument = Some(Insert::new("sampler"));
    // A clip note held from frame 0, so the instrument's note table has an open note.
    let mut seq = transit_midi::Sequence::default();
    seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 40_000 });
    let clip = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(clip, "held", 0, 96_000, seq));
    let drops = Arc::new(Mutex::new(Vec::new()));
    let fault = Arc::new(AtomicBool::new(false));
    let forbid = Arc::new(AtomicBool::new(false));
    control.request(Arc::new(s.clone()), None);
    control
        .prepare(&mut |spec, _| {
            let mut inner = transit_dsp::create(&spec.id)?;
            inner.prepare(48_000.0, 512, spec.ch);
            Some(NewInstance {
                plugin: Box::new(Tracked {
                    inner,
                    drops: Arc::clone(&drops),
                    panic_release: Some(Arc::clone(&fault)),
                    panic_processing: Some(Arc::clone(&forbid)),
                }),
                refused_state: false,
            })
        })
        .unwrap();
    adopt(&mut audio);
    control.poll();
    let live = control.active_bindings();
    // The clip's note sounds on the instrument; the next plan makes its track inactive, so the
    // commit voids the instrument after the tables and the session swapped, and the release it
    // sends unwinds (where the retired one-sample Sampler took its sample, #455).
    audio.render(0, 64);
    s.track_mut(track).unwrap().inactive = true;
    control.request(Arc::new(s), None);
    control.prepare(&mut |_, _| panic!("instance must be reused")).unwrap();
    fault.store(true, Ordering::Relaxed);
    audio = std::thread::spawn(move || {
        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audio.service(&mut super::callback_scope(), true))).is_err();
        (audio, failed)
    })
    .join()
    .map(|(audio, failed)| {
        assert!(failed);
        audio
    })
    .unwrap();
    assert!(audio.engine().faulted());
    forbid.store(true, Ordering::Relaxed);
    let (mut actions, mut action_audio) = crate::action_lane::pair(&control);
    actions.send_action(1u8, Some(audio.engine().active().generation)).unwrap();
    actions.send_note(2u8, crate::action_lane::NoteKind::Off).unwrap();
    let (result, stats) = measure(|| {
        action_audio.service(&mut crate::action_lane::callback_scope(), &mut audio, &mut |_, _| panic!("torn bridge must refuse action handlers"))
    });
    assert!(stats.is_zero());
    assert!(result.faulted);
    assert!(actions.retire(action_audio).iter().all(|r| r.outcome == crate::action_lane::Outcome::Faulted));
    let ((), stats) = measure(|| {
        audio.reset();
        audio.all_notes_off();
        audio.flush_releases(128);
        audio.live_note(track, 60, 100);
        audio.live_note(track, 60, 0);
    });
    assert!(stats.is_zero());
    assert!(drops.lock().unwrap().is_empty());
    assert!(control.poll().is_none(), "in-flight envelope remains anchored on the audio endpoint after unwind");
    let (result, stats) = measure(|| audio.return_pending(&mut super::callback_scope()));
    assert_eq!(result, Service::Returned);
    assert!(stats.is_zero());
    assert!(drops.lock().unwrap().is_empty());
    let report = control.poll().unwrap();
    assert!(report.torn);
    assert_eq!(report.state, EnvelopeState::Pending);
    assert!(control.faulted());
    assert!(control.pending_bindings().is_none());
    let issued = control.issued;
    control.request(Arc::new(session(ChannelFormat::Stereo)), Some(InputRing::new(2, 48_000)));
    let (result, stats) = measure(|| control.prepare(&mut |_, _| panic!("factory must not run after torn adoption")));
    assert!(matches!(result, Err(CompileError::Faulted)));
    assert!(stats.is_zero(), "fault refusal must precede allocating playback storage or consuming the request");
    assert_eq!(control.issued, issued);
    assert!(control.latest.is_some());
    let released = control.retire(audio);
    assert_eq!(released, live);
    assert_eq!(*drops.lock().unwrap(), [std::thread::current().id()]);
}

#[test]
fn the_device_adapter_carries_one_budget_across_conversion_chunks_and_fault_returns() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    control.prepare(&mut make).unwrap();
    let mut callback = crate::OutputCallback::new(2);
    let mut device = vec![0.0f32; 40_000]; // three real scratch-conversion chunks
    let mut chunks = 0;
    callback.fill_with(&mut device, |_, budget, _actions| {
        if chunks == 0 {
            assert_eq!(audio.service(budget, true), Service::Returned);
            // Emulate control running between chunks. Its allocations are not callback work.
            control.poll();
            control.request(Arc::new(session(ChannelFormat::Surround51)), None);
            control.prepare(&mut make).unwrap();
        } else {
            let (result, stats) = measure(|| audio.return_pending(budget));
            assert_eq!(result, Service::Empty, "fault-return must respect the same device budget");
            assert!(stats.is_zero());
            assert_eq!(audio.service(budget, true), Service::Empty);
        }
        chunks += 1;
    });
    assert_eq!(chunks, 3);
    assert!(control.poll().is_none());
    assert_eq!(audio.output().len(), 2);
    callback.fill_with(&mut device[..128], |_, budget, _actions| {
        audio.return_pending(budget);
    });
    let report = control.poll().unwrap();
    assert_eq!(report.state, EnvelopeState::Pending);
    assert!(!report.torn);
    control.retire(audio);
}

#[test]
fn prolonged_render_ahead_deferral_is_counted_once_per_actual_callback() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    control.prepare(&mut make).unwrap();
    let mut callback = crate::OutputCallback::new(2);
    let mut device = vec![0.0f32; 40_000];
    let ((), stats) = measure(|| {
        for _ in 0..10 {
            callback.fill_with(&mut device, |_, budget, _actions| {
                audio.service(budget, false);
            });
        }
    });
    assert!(stats.is_zero());
    let telemetry = control.deferral_telemetry();
    assert_eq!(telemetry.deferred_callbacks, 10);
    assert_eq!(telemetry.current_age_callbacks, 10);
    assert_eq!(telemetry.maximum_age_callbacks, 10);
    assert!(telemetry.published_generation > telemetry.admitted_generation);
    callback.fill_with(&mut device[..128], |_, budget, _actions| {
        audio.service(budget, true);
    });
    let telemetry = control.deferral_telemetry();
    assert_eq!(telemetry.current_age_callbacks, 0);
    assert_eq!(telemetry.maximum_age_callbacks, 10);
    assert_eq!(telemetry.published_generation, telemetry.admitted_generation);
    control.retire(audio);
}

#[test]
fn returning_an_unadopted_plan_spends_the_callback_budget_before_a_new_publication() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    control.prepare(&mut make).unwrap();
    let mut callback = crate::OutputCallback::new(2);
    let mut device = vec![0.0f32; 40_000];
    let mut chunks = 0;
    callback.fill_with(&mut device, |_, budget, _actions| {
        if chunks == 0 {
            assert_eq!(audio.return_pending(budget), Service::Returned);
            assert_eq!(control.poll().unwrap().state, EnvelopeState::Pending);
            control.request(Arc::new(session(ChannelFormat::Surround51)), None);
            control.prepare(&mut make).unwrap();
        }
        assert_eq!(audio.service(budget, true), Service::Empty);
        chunks += 1;
    });
    assert_eq!(chunks, 3);
    assert_eq!(audio.engine().active().generation, PlanGeneration::EMPTY);
    callback.fill_with(&mut device[..128], |_, budget, _actions| {
        assert_eq!(audio.service(budget, true), Service::Returned);
    });
    assert_eq!(audio.output().len(), 6);
    control.poll();
    control.retire(audio);
}

#[test]
fn displaced_input_storage_returns_in_the_same_envelope() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let s = Arc::new(session(ChannelFormat::Stereo));
    control.request(Arc::clone(&s), Some(InputRing::new(3, 48_000)));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    let previous = audio.engine().input.as_ptr();
    control.request(s, Some(InputRing::new(1, 48_000)));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    assert!(control.port.reclaim_one(|env| {
        assert_eq!(env.buffers.input_storage.len(), 3);
        assert_eq!(env.buffers.input_storage.as_ptr(), previous);
        control.compiler.reclaim(env.plan);
    }));
    control.retire(audio);
}

#[test]
fn stale_status_cannot_change_the_compilers_delay_capacity_hints() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let s = Arc::new(session(ChannelFormat::Stereo));
    control.request(Arc::clone(&s), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    let stale = control.active();
    control.request(Arc::clone(&s), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    audio
        .status_tx
        .push(super::StatusReport {
            device_generation: control.target.device,
            sample_rate: control.target.sample_rate,
            generation: stale,
            status: transit_mix::PlanStatus { capacity_exceeded: 1, required_latency: 16_384, ..Default::default() },
        })
        .unwrap();
    control.poll();
    let base = control.active();
    let env = control.compiler.compile(s, base, base.checked_next().unwrap(), &mut make).unwrap();
    assert!(!env.plan().is_structural(), "a stale delay hint must not cause a structural rebuild");
    control.compiler.reclaim(env);
    control.retire(audio);
}

#[test]
fn a_rejected_plan_cannot_replace_output_input_fold_or_meter_owners() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Surround51)), Some(InputRing::new(3, 48_000)));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    audio.render(0, 128);
    let mut previous_meters = MeterSnapshot::default();
    control.copy_meters(&mut previous_meters);
    let previous_output = audio.output().to_vec();
    let previous_fold = *audio.fold();
    let previous_input = Arc::as_ptr(audio.buffers.input.as_ref().unwrap());
    control.request(Arc::new(session(ChannelFormat::Stereo)), Some(InputRing::new(1, 48_000)));
    control.prepare(&mut make).unwrap();
    // Deliberately corrupt the target on control to exercise atomic rejection.
    audio.mix = transit_mix::MixEngine::realtime(RenderTarget { device: DeviceGeneration(2), ..target() });
    adopt(&mut audio);
    assert_eq!(audio.output(), previous_output);
    assert_eq!(*audio.fold(), previous_fold);
    assert_eq!(Arc::as_ptr(audio.buffers.input.as_ref().unwrap()), previous_input);
    assert!(matches!(control.poll().unwrap().state, EnvelopeState::Rejected { .. }));
    let mut meters = MeterSnapshot::default();
    control.copy_meters(&mut meters);
    assert_eq!(meters.main, previous_meters.main);
    assert_eq!(meters.tracks, previous_meters.tracks);
    control.retire(audio);
}

#[test]
fn public_stop_handler_reaches_the_plugin_before_ack_and_faults_both_classes_on_unwind() {
    use crate::action_lane::{self, Event, NoteKind, Outcome};
    use std::sync::atomic::{AtomicBool, Ordering};
    for panic in [false, true] {
        let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        session.track_mut(track).unwrap().instrument = Some(Insert::new("clap:test.stop"));
        let drops = Arc::new(Mutex::new(Vec::new()));
        let fault = Arc::new(AtomicBool::new(false));
        control.request(Arc::new(session), None);
        control
            .prepare(&mut |spec, _| {
                let mut inner = transit_dsp::create("gain")?;
                inner.prepare(48_000.0, 512, spec.ch);
                Some(NewInstance {
                    plugin: Box::new(Tracked { inner, drops: Arc::clone(&drops), panic_release: None, panic_processing: Some(Arc::clone(&fault)) }),
                    refused_state: false,
                })
            })
            .unwrap();
        adopt(&mut audio);
        control.poll();
        audio.set_processing(false, true, false);
        let (mut actions, mut lane) = action_lane::pair(&control);
        let stop = actions.stop().unwrap();
        actions.send_action(1, None).unwrap();
        actions.send_note(2, NoteKind::On).unwrap();
        fault.store(panic, Ordering::Relaxed);
        let mut stopped = false;
        let mut handler = |event, bridge: &mut plan_bridge::Processing<'_>| {
            if matches!(event, Event::Stop { .. }) {
                bridge.all_notes_off();
                bridge.set_processing(true, false, false);
                stopped = true;
                assert_eq!(actions.recovery_progress().0.get(), 0, "no acknowledgement before handler returns");
            }
        };
        if panic {
            assert!(
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    lane.service(&mut action_lane::callback_scope(), &mut audio, &mut handler)
                }))
                .is_err(),
                "the actual plugin must be called inside service"
            );
            assert!(!stopped);
            assert_eq!(actions.recovery_progress().0.get(), 0);
            let (report, stats) =
                measure(|| lane.service(&mut action_lane::callback_scope(), &mut audio, &mut |_, _| panic!("faulted handler replay")));
            assert!(report.faulted);
            assert!(stats.is_zero());
            let receipts = actions.retire(lane);
            assert_eq!(receipts.len(), 2);
            assert!(receipts.iter().all(|r| r.outcome == Outcome::Faulted));
        } else {
            let (report, stats) = measure(|| lane.service(&mut action_lane::callback_scope(), &mut audio, &mut handler));
            assert!(!report.faulted);
            assert!(stats.is_zero());
            assert!(stopped && !audio.engine().recording && audio.engine().monitor_only);
            assert_eq!(actions.recovery_progress().0, stop);
            let receipts = actions.retire(lane);
            assert_eq!(receipts.len(), 2);
            assert!(receipts.iter().all(|r| r.outcome == Outcome::Applied));
        }
        fault.store(false, Ordering::Relaxed);
        control.retire(audio);
        assert_eq!(*drops.lock().unwrap(), [std::thread::current().id()]);
    }
}

#[test]
fn a_control_fault_returns_a_publication_without_adopting_it_even_at_a_drained_boundary() {
    for ready in [false, true] {
        let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
        control.request(Arc::new(session(ChannelFormat::Stereo)), None);
        control.prepare(&mut make).unwrap();
        adopt(&mut audio);
        control.poll();
        let generation = audio.engine().active().generation;
        control.request(Arc::new(session(ChannelFormat::Surround51)), None);
        control.prepare(&mut make).unwrap();
        control.fault();
        let (result, heap) = measure(|| audio.service(&mut super::callback_scope(), ready));
        assert_eq!(result, Service::Returned);
        assert!(heap.is_zero());
        assert_eq!(audio.engine().active().generation, generation);
        assert_eq!(audio.output().len(), 2);
        assert!(matches!(control.poll().unwrap().state, EnvelopeState::Pending));
        control.retire(audio);
    }
}

#[test]
fn direct_render_after_a_control_fault_zeroes_the_requested_output_and_meters() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    audio.render(0, 64);
    assert!(audio.output().iter().any(|c| c[..64].iter().any(|&v| v != 0.0)));
    control.fault();
    let ((), heap) = measure(|| audio.render(64, 64));
    assert!(heap.is_zero());
    assert!(audio.output().iter().all(|c| c[..64].iter().all(|&v| v == 0.0)));
    let mut meters = MeterSnapshot::default();
    control.copy_meters(&mut meters);
    assert!(meters.main.peak.iter().all(|&v| v == 0.0));
    control.retire(audio);
}

/// K22: the frames a live input queued before the plan adopted it are not a delay in front of
/// the reader. A paired ring (capture then render in one callback) holding `N` frames at adoption
/// gives the plan this cycle's capture on the first render, with no backlog left; a later plan
/// that keeps the same ring does not realign it.
#[test]
fn an_adopted_input_reads_the_newest_capture_whatever_queued_before() {
    const N: usize = 448;
    const BLOCK: usize = 64;
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let s = Arc::new(session(ChannelFormat::Stereo));
    let ring = InputRing::with_pairing(1, 48_000, true);
    ring.push(&[0.5; N]);
    control.request(Arc::clone(&s), Some(Arc::clone(&ring)));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    let mut block = [0.0f32; BLOCK];
    block[5] = 1.0;
    ring.push(&block);
    let ((), stats) = measure(|| audio.render(0, BLOCK));
    assert!(stats.is_zero(), "{stats:?}");
    assert_eq!(audio.input()[0][..BLOCK], block, "the first render reads this cycle's capture, not the {N} frames before it");
    assert_eq!(ring.buffered_input_frames(), 0);
    assert_eq!(ring.telemetry().discarded_frames, N as u64);
    // A stall queues one more block; a new plan with the same ring keeps the reader where it is.
    ring.push(&[0.0; BLOCK]);
    control.request(Arc::clone(&s), Some(Arc::clone(&ring)));
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    ring.push(&block);
    audio.render(BLOCK as i64, BLOCK);
    assert_eq!(ring.buffered_input_frames(), BLOCK, "only a newly attached ring aligns");
    assert_eq!(audio.input()[0][..BLOCK], [0.0; BLOCK]);
    control.poll();
    control.retire(audio);
}

/// #172 (review item 2): the callback's length and rate reach the engine before the block's
/// deadline is computed (`Audio::set_callback_deadline`, which `player/audio.rs` calls before every
/// block), so a callback whose length changed gets the new share's deadline in that same block,
/// not one block later. Injected entry, lengths and rates; no device, no clock decision; the call
/// is allocation-free whether the share changes or not.
#[test]
fn a_callback_of_another_length_gets_the_new_share_in_its_first_block() {
    let (control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    // A pool with no worker thread unless `pair` already started the real ones.
    audio.mix.start_render_workers_with(16, 0);
    assert!(audio.mix.strip_faults().is_some(), "the share belongs to the render workers");
    // The rule decides, whatever `TRANSIT_STRIP_DEADLINE_PERCENT` the process was started with.
    audio.mix.set_strip_deadline_override(None);
    let entry = std::time::Instant::now();
    for (frames, rate, percent) in [(128usize, 48_000u32, 100u32), (128, 48_000, 100), (64, 48_000, 150), (128, 48_000, 100), (128, 96_000, 150)] {
        let period = std::time::Duration::from_nanos(frames as u64 * 1_000_000_000 / u64::from(rate));
        crate::telemetry::enter_callback_at(entry, frames, rate);
        let (deadline, stats) = measure(|| audio.set_callback_deadline(period));
        assert!(stats.is_zero(), "{frames} frames at {rate} Hz: {stats:?}");
        assert_eq!(audio.mix.strip_deadline_percent(), percent, "{frames} frames at {rate} Hz");
        assert_eq!(deadline, Some(entry + transit_mix::strip_deadline_share(period, percent)), "{frames} frames at {rate} Hz: this block's deadline");
    }
    crate::telemetry::leave_callback();
    control.retire(audio);
}

#[test]
fn low_latency_status_from_another_device_is_discarded() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    control.request(Arc::new(session(ChannelFormat::Stereo)), None);
    control.prepare(&mut make).unwrap();
    adopt(&mut audio);
    control.poll();
    audio
        .status_tx
        .push(super::StatusReport {
            device_generation: transit_mix::DeviceGeneration(control.target.device.0 + 1),
            sample_rate: control.target.sample_rate,
            generation: control.active(),
            status: transit_mix::PlanStatus { engine_latency: 123, low_latency: true, ..Default::default() },
        })
        .unwrap();
    control.poll();
    assert!(control.status().is_none());
    control.retire(audio);
}

/// Each plan's hardware MIDI destinations are kept until the output has played a later plan, however
/// many plans were issued or skipped between; plans that change none share an entry (#888).
#[test]
fn a_plans_destinations_are_found_until_a_later_plan_plays() {
    let table = |channel: u8| {
        vec![crate::player::midi_out::Destination {
            track: transit_model::TrackId(1),
            port: transit_model::MidiOutPort::default(),
            channel: transit_model::MidiOutChannel::Channel(channel),
            offset_ns: 0,
            echo: false,
            silent: false,
            device: false,
        }]
    };
    let plan = PlanGeneration::from_raw;
    let book = plan_bridge::MapBook::default();
    assert!(book.destinations(plan(1)).is_none());
    for (generation, channel) in [(1, 0), (2, 0), (3, 1), (4, 2), (5, 2), (6, 3)] {
        book.issue_destinations(plan(generation), table(channel));
    }
    for (generation, channel) in [(1, 0), (2, 0), (3, 1), (5, 2), (5, 2), (6, 3), (9, 3)] {
        assert_eq!(book.destinations(plan(generation)).as_deref(), Some(&table(channel)[..]), "plan {generation}");
    }
}

/// ADR 0043 section 5 (installment 1d part 2, the part 1 review's finding 7): an issued plan's tempo
/// map is in the map book before the plan is published, so the callback can never adopt a plan (and
/// publish a record naming it) whose map the transport sender cannot find.
#[test]
fn an_issued_plans_tempo_map_is_in_the_book_before_the_callback_can_adopt_it() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let book = Arc::new(plan_bridge::MapBook::default());
    control.set_map_book(Arc::clone(&book));
    let mut s = session(ChannelFormat::Stereo);
    s.tempo = transit_time::TempoMap::new(90.0, 4, 4).unwrap();
    control.request(Arc::new(s), None);
    assert!(control.prepare(&mut make).unwrap());
    let issued = control.issued;
    assert_ne!(audio.engine().active().generation, issued, "not adopted yet");
    let map = book.get(issued).expect("the map is in the book before the publication can be adopted");
    assert_eq!(map.tempo_at_tick(0), 90.0);
    adopt(&mut audio);
    assert_eq!(audio.engine().active().generation, issued);
    control.retire(audio);
}

/// A plan's hardware MIDI destinations are in the book before the plan is published (#888), so the
/// output finds them however soon the callback plays it: `Control::prepare` checks it at the
/// publication itself, for a first plan and for one that changes them.
#[test]
fn an_issued_plans_destinations_are_in_the_book_before_it_is_published() {
    let (mut control, mut audio) = plan_bridge::pair(target(), PlanLimits::default());
    let book = Arc::new(plan_bridge::MapBook::default());
    control.set_map_book(Arc::clone(&book));
    let mut s = session(ChannelFormat::Stereo);
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    for channel in [0, 4] {
        s.track_mut(t).unwrap().midi_output = transit_model::MidiOutput::External {
            port: transit_model::MidiOutPort::default(),
            channel: transit_model::MidiOutChannel::Channel(channel),
            offset_ms: 0.0,
        };
        control.request(Arc::new(s.clone()), None);
        assert!(control.prepare(&mut make).unwrap());
        assert_ne!(audio.engine().active().generation, control.issued, "not adopted yet");
        let table = crate::player::midi_out::Destination::of_session(&s, 0);
        assert_eq!(table.len(), 1);
        assert!(book.names(control.issued, &table), "channel {channel}");
        adopt(&mut audio);
        control.poll();
    }
    control.retire(audio);
}

/// The map book's retention (round 2 review, item 0b): the active plan's map however many newer
/// plans are issued, plus the newest `MAP_BOOK` other plans, whether or not the active plan is
/// itself the newest (negative control: the earlier rule kept eight in all, so the eighth newest
/// other plan was evicted).
#[test]
fn the_map_book_keeps_the_active_plan_and_the_newest_other_plans() {
    let g = PlanGeneration::from_raw;
    let map = || Arc::new(transit_time::TempoMap::default());
    let book = plan_bridge::MapBook::default();
    let active = g(1);
    for n in 1..=12 {
        book.issue(g(n), map(), active);
    }
    let kept: Vec<u64> = (0..=12).filter(|&n| book.get(g(n)).is_some()).collect();
    let newest: Vec<u64> = (13 - plan_bridge::MAP_BOOK as u64..=12).collect();
    assert_eq!(kept, [vec![1], newest].concat(), "the active plan and the newest {} others", plan_bridge::MAP_BOOK);
    // The active plan among the newest: the newest `MAP_BOOK` others and it.
    let book = plan_bridge::MapBook::default();
    for n in 1..=12 {
        book.issue(g(n), map(), g(n));
    }
    let kept: Vec<u64> = (0..=12).filter(|&n| book.get(g(n)).is_some()).collect();
    assert_eq!(kept, (12 - plan_bridge::MAP_BOOK as u64..=12).collect::<Vec<_>>());
}

/// The plans of `range` kept by `book`.
fn kept(book: &plan_bridge::MapBook, range: std::ops::RangeInclusive<u64>) -> Vec<u64> {
    range.filter(|&n| book.get(PlanGeneration::from_raw(n)).is_some()).collect()
}

/// ADR 0066 section 6, "The map book": a reader held behind its records across twenty plan issues
/// (the callback adopting each, so the control side names each active in turn) finds every map
/// its records can name; once it has consumed a record naming plan 15, the maps of plans before 15
/// go but for the newest [`plan_bridge::MAP_BOOK`] others; once it ends, its watermark is withdrawn
/// and the book keeps by issue order alone (expected on the base: maps 2 to 12 evicted at the
/// twentieth issue, the issue-order rule; negative control: `issue` ignores the watermarks).
#[test]
fn the_map_book_keeps_a_map_until_the_sender_has_consumed_its_records() {
    let g = PlanGeneration::from_raw;
    let map = || Arc::new(transit_time::TempoMap::default());
    let book = Arc::new(plan_bridge::MapBook::default());
    book.issue(g(1), map(), g(1));
    let reader = book.watch().expect("a free watermark slot");
    for n in 2..=21 {
        book.issue(g(n), map(), g(n));
    }
    assert_eq!(kept(&book, 1..=21), (1..=21).collect::<Vec<_>>(), "every map a record still to come can name");
    reader.consumed(g(15));
    book.issue(g(22), map(), g(22));
    assert_eq!(kept(&book, 1..=22), (14..=22).collect::<Vec<_>>(), "plans from 15 on, the newest eight others and the active one");
    drop(reader);
    for n in 23..=30 {
        book.issue(g(n), map(), g(n));
    }
    assert_eq!(kept(&book, 1..=30), (22..=30).collect::<Vec<_>>(), "no reader: the active plan and the newest eight others");
}

/// The bound: a reader that never consumes holds the book at [`plan_bridge::MAP_BOOK_BOUND`] maps
/// besides the active plan's; past it the oldest is evicted and a reader that asks for it finds
/// nothing (the worker then observes the record under a plan it cannot match and the sender faults
/// the port: fails closed). The active plan's map is never the one evicted. Expected on the base:
/// it keeps nine maps; negative control: the bound check dropped from `issue` (every map from the
/// watermark kept).
#[test]
fn a_reader_beyond_the_map_book_bound_fails_closed() {
    let g = PlanGeneration::from_raw;
    let map = || Arc::new(transit_time::TempoMap::default());
    let book = Arc::new(plan_bridge::MapBook::default());
    book.issue(g(1), map(), g(1));
    let _reader = book.watch().expect("a free watermark slot");
    for n in 2..=70 {
        book.issue(g(n), map(), g(n));
    }
    let bound = plan_bridge::MAP_BOOK_BOUND as u64;
    assert_eq!(kept(&book, 1..=70), (70 - bound..=70).collect::<Vec<_>>(), "the newest {bound} others and the active plan");
    assert!(book.get(g(1)).is_none(), "the reader's plan 1 is evicted: it fails closed");
    // The active plan held at 1 (the callback adopted nothing new) while 70 more are issued: its
    // map stays, the others are bounded.
    let book = Arc::new(plan_bridge::MapBook::default());
    book.issue(g(1), map(), g(1));
    let _reader = book.watch().expect("a free watermark slot");
    for n in 2..=71 {
        book.issue(g(n), map(), g(1));
    }
    assert_eq!(kept(&book, 1..=71), [vec![1], (72 - bound..=71).collect()].concat(), "the active plan's map is never evicted");
}

/// A new reader's watermark is 0 from when it starts until it consumes its first record (2026-12-11:
/// before, the plan the control side last named active): every map is kept however many plans are
/// issued before its first record (within the bound); the active plan's map is kept throughout.
/// Expected on the base: only the newest eight others and the active plan (no watermark);
/// negative control: `watch` leaves the slot free.
#[test]
fn the_map_book_keeps_the_active_map_and_a_new_workers_watermark_before_its_first_record() {
    let g = PlanGeneration::from_raw;
    let map = || Arc::new(transit_time::TempoMap::default());
    let book = Arc::new(plan_bridge::MapBook::default());
    for n in 1..=5 {
        book.issue(g(n), map(), g(3));
    }
    let reader = book.watch().expect("a free watermark slot");
    for n in 6..=30 {
        book.issue(g(n), map(), g(n.min(20)));
    }
    assert_eq!(kept(&book, 1..=30), (1..=30).collect::<Vec<_>>(), "every map, until the reader's first record");
    // Each reader its own watermark: the lowest decides.
    let second = book.watch().expect("a second slot");
    second.consumed(g(30));
    book.issue(g(31), map(), g(31));
    assert_eq!(kept(&book, 1..=31), (1..=31).collect::<Vec<_>>(), "the first reader has consumed nothing yet");
    drop(reader);
    book.issue(g(32), map(), g(32));
    assert_eq!(kept(&book, 1..=32), (24..=32).collect::<Vec<_>>(), "the second reader consumed plan 30: the newest eight others");
}

/// Known limit (h) removed (ADR 0066 section 6, "The map book", 2026-12-11): the control side has
/// named plan 3 active, but the callback had not adopted it yet when it published a record naming
/// plan 2, still unread when a new reader binds. Nine further issues (the newest-eight rule alone
/// would evict plan 2) and the reader still finds plan 2's map, then, once it consumed that record
/// and a newer one, the old maps go. Base failure: plan 2 evicted (the watermark started at the
/// active plan 3), the worker failing closed (a Stop on a Transport port). Control: `watch` stores
/// the active plan in the claimed slot (the base's rule).
#[test]
fn a_record_published_before_the_active_plans_adoption_keeps_its_map_for_a_reader_that_binds_after_it() {
    let g = PlanGeneration::from_raw;
    let map = || Arc::new(transit_time::TempoMap::default());
    let book = Arc::new(plan_bridge::MapBook::default());
    book.issue(g(1), map(), g(1));
    book.issue(g(2), map(), g(2));
    // Plan 3 issued and named active; the callback still plays plan 2 and publishes a record
    // naming it, which the reader that binds now will read first.
    book.issue(g(3), map(), g(3));
    let reader = book.watch().expect("a free watermark slot");
    for n in 4..=12 {
        book.issue(g(n), map(), g(n));
    }
    assert!(book.get(g(2)).is_some(), "the record's plan 2 is kept for the reader that has not read it");
    reader.consumed(g(2));
    reader.consumed(g(12));
    book.issue(g(13), map(), g(13));
    assert_eq!(kept(&book, 1..=13), (5..=13).collect::<Vec<_>>(), "after its records: the active plan and the newest eight others");
}
