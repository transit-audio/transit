use super::*;

/// The clock service keeps the map current as callbacks run; a test that runs thousands of frames
/// refits one that covers the frames around `frame`.
pub(super) fn track_clock(audio: &mut Audio, rate: u32, frame: u64) {
    use crate::device_clock::{ClockFitter, Observation, Quality, Stamp};
    let key = audio.transport.clock_key;
    let mut fitter = ClockFitter::new(key);
    let step = u64::from(rate / 250);
    let n = (frame / step).max(30);
    for i in n - 30..=n {
        let ns = i * 4_000_000;
        let _ = fitter.observe(Observation {
            key,
            first_frame: i * step,
            frames: rate / 250,
            nominal_rate: rate,
            stamp: Stamp {
                host_callback_ns: 1_000_000_000 + ns,
                backend_callback_ns: ns as i64,
                backend_frame_ns: ns as i64,
                quality: Quality::BackendEstimate,
                offset_uncertainty_ns: None,
                discontinuity: false,
            },
        });
    }
    audio.transport.clock_map = fitter.map();
    audio.transport.clock_now = Some(1_000_000_000 + n * 4_000_000);
}

/// A count-in fixture: a clocked recorder waiting for a ticket, the default session (120 bpm, 4/4).
fn counting(from: Samples, bars: i64) -> (Control<Command, ActionResult>, Audio, Arc<Shared>, start::Control, start::Reader) {
    counting_on(48_000, Session::default(), from, bars)
}

/// [`counting`] on a device at `rate` Hz with `session` (the plan runs at 48 kHz).
fn counting_on(
    rate: u32,
    session: Session,
    from: Samples,
    bars: i64,
) -> (Control<Command, ActionResult>, Audio, Arc<Shared>, start::Control, start::Reader) {
    let (mut control, mut audio, shared) = fixture_session(rate, Arc::new(session));
    fill(&mut audio, &mut [0.0; 8]);
    control.service(&mut make);
    let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    recording_clock(&mut audio, rate);
    let reader = start.prepare().unwrap();
    reader.mark_audio();
    let count_in = CountIn { frames: bars * 4 * 24_000, beat: 24_000, per_bar: 4 };
    let command = Command::Record { ticket: reader.ticket(), from: Some(from), end: None, looped: None, count_in: Some(count_in) };
    control.send_action(command, true).unwrap();
    (control, audio, shared, start, reader)
}

/// Audible frames (either channel) in a stereo callback buffer.
fn loud(out: &[f32]) -> usize {
    out.as_chunks::<2>().0.iter().filter(|f| f[0].abs() > 1e-6 || f[1].abs() > 1e-6).count()
}

#[test]
fn count_in_clicks_for_exactly_the_bar_then_play_and_the_recording_latch_start_on_that_sample() {
    // 700 frames per callback does not divide 96,000: the hand-over happens inside a callback.
    for (from, callback) in [(0, 480usize), (0, 700), (96_000, 700)] {
        let (mut control, mut audio, shared, _start, reader) = counting(from, 1);
        let first = audio.transport.timeline.next_output();
        let mut out = vec![0.0f32; callback * 2];
        let mut frames = 0usize;
        let mut clicked = 0usize;
        let mut after = 0usize;
        while matches!(reader.status(), start::Status::Pending | start::Status::CountingIn | start::Status::Waiting) && frames < 200_000 {
            let now = audio.transport.timeline.next_output();
            track_clock(&mut audio, 48_000, now);
            fill(&mut audio, &mut out);
            control.service(&mut make);
            if matches!(reader.status(), start::Status::CountingIn | start::Status::Waiting) {
                // Parked at the start: the position does not move and nothing is playing.
                assert!(!audio.transport.playing && !audio.transport.recording);
                assert_eq!(shared.position.load(Ordering::Relaxed), from);
                let (left, total) = (shared.metro.count_in_left.load(Ordering::Relaxed), shared.metro.count_in_total.load(Ordering::Relaxed));
                assert_eq!(total, 96_000);
                // Rendered block by block, so it runs ahead of the callbacks by at most one block.
                assert!((0..=96_000).contains(&left), "{left}");
                clicked += loud(&out);
            } else {
                after = loud(&out);
            }
            frames += callback;
        }
        let start::Status::Started(point) = reader.status() else {
            panic!(
                "never latched: {:?} frames={frames} from={from} cb={callback} left={}",
                reader.status(),
                shared.metro.count_in_left.load(Ordering::Relaxed)
            )
        };
        // The latch is the output frame 96,000 samples after the command was applied, at the start.
        assert_eq!(point.output_frame, first + 96_000);
        assert_eq!(point.position, timeline_map::Position { sample: from, fraction: 0, denominator: 1 });
        assert!(audio.transport.playing && audio.transport.recording);
        assert!(clicked > 4 * 100, "four beats of click, got {clicked} audible frames");
        assert!(clicked <= 4 * 1_440 + 8, "click blips only, got {clicked}");
        // Material from the start sample: the default session has none and the click option is off.
        assert_eq!(after, 0);
        assert_eq!(shared.metro.count_in_left.load(Ordering::Relaxed), 0);
        control.retire(audio.plans, audio.actions);
    }
}

/// #724: the recording latch is the output frame that presents the start sample, at a converted
/// device rate as at equal rates. The click runs on through the latch (the session's click is on),
/// so the first played beat's click must sit on the latch exactly as the count-in's first click
/// sits on the output frame the count-in began at: the same click shape, its peak the same number
/// of output frames after each. The bar keeps its whole length in output frames: 96,000 session
/// frames are 88,200 output frames at 44.1 kHz and 192,000 at 96 kHz.
#[test]
fn the_latch_presents_the_start_sample_at_a_converted_rate_too() {
    let peak = |out: &[f32], from: usize| {
        let window = &out[from..from + 600];
        window.iter().enumerate().fold((0, 0.0f32), |best, (k, v)| if v.abs() > best.1 { (k, v.abs()) } else { best }).0
    };
    for (rate, callback, bar) in [
        (48_000u32, 480usize, 96_000),
        (48_000, 700, 96_000),
        (44_100, 441, 88_200),
        (44_100, 700, 88_200),
        (44_100, 128, 88_200),
        (96_000, 512, 192_000),
        (96_000, 700, 192_000),
    ] {
        let mut session = Session::default();
        session.edit.click = true;
        let (mut control, mut audio, _shared, _start, reader) = counting_on(rate, session, 0, 1);
        let first = audio.transport.timeline.next_output();
        let mut out = vec![0.0f32; callback * 2];
        let mut heard = Vec::new();
        let mut latch = None;
        while heard.len() < 3 * rate as usize {
            let now = audio.transport.timeline.next_output();
            track_clock(&mut audio, rate, now);
            fill(&mut audio, &mut out);
            control.service(&mut make);
            heard.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            if let start::Status::Started(point) = reader.status() {
                latch.get_or_insert(point.output_frame);
            }
        }
        let latch = latch.unwrap_or_else(|| panic!("{rate} {callback}: never latched")) - first;
        assert_eq!(latch, bar, "{rate} on a callback of {callback}: the count-in's length in output frames");
        assert_eq!(peak(&heard, latch as usize), peak(&heard, 0), "{rate} on a callback of {callback}: the played click against the latch");
        control.retire(audio.plans, audio.actions);
    }
}

/// #724: what sounds across the latch stays continuous at every device rate: the converter runs
/// on through it. A steady 1 kHz sine from a track's Signal Generator (the count-in click at zero
/// gain) moves by no more from one output frame to the next around the latch than it does anywhere
/// in the bar.
#[test]
fn a_tone_sounding_across_the_latch_has_no_step_at_any_rate() {
    for (rate, callback) in [(44_100u32, 441usize), (44_100, 128), (48_000, 480), (48_000, 700), (96_000, 512)] {
        let mut session = Session::default();
        session.edit.click = false;
        let track = session.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Stereo, None);
        session.track_mut(track).unwrap().mixer.inserts.push(Some(transit_model::Insert::new("signal_generator")));
        let (mut control, mut audio, shared, _start, reader) = counting_on(rate, session, 0, 1);
        shared.metro.gain.store(0.0f32.to_bits(), Ordering::Relaxed);
        let first = audio.transport.timeline.next_output();
        let mut out = vec![0.0f32; callback * 2];
        let mut heard = Vec::new();
        let mut latch = None;
        while heard.len() < 3 * rate as usize {
            let now = audio.transport.timeline.next_output();
            track_clock(&mut audio, rate, now);
            fill(&mut audio, &mut out);
            control.service(&mut make);
            heard.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            if let start::Status::Started(point) = reader.status() {
                latch.get_or_insert(point.output_frame);
            }
        }
        let latch = (latch.unwrap_or_else(|| panic!("{rate} {callback}: never latched")) - first) as usize;
        let step = |range: std::ops::Range<usize>| heard[range].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        // Steady: from a quarter of a second in (the level has settled) to well before the latch.
        let normal = step(rate as usize / 4..latch - rate as usize / 10);
        let across = step(latch - 200..latch + 200);
        assert!(normal > 0.005, "{rate}: the tone sounds during the count-in ({normal})");
        assert!(across <= normal * 1.001, "{rate} on a callback of {callback}: a step of {across} at the latch against {normal}");
        control.retire(audio.plans, audio.actions);
    }
}

#[test]
fn count_in_click_is_four_beats_of_one_bar_with_the_accent_first() {
    let (mut control, mut audio, _, _start, reader) = counting(0, 1);
    let mut out = vec![0.0f32; 480 * 2];
    let mut blips = Vec::new();
    for call in 0..200 {
        fill(&mut audio, &mut out);
        control.service(&mut make);
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if peak > 0.0 && call % 50 == 0 {
            blips.push(peak);
        }
    }
    assert_eq!(blips.len(), 4, "a click on each beat");
    assert!(blips[0] > blips[1] && (blips[1] - blips[2]).abs() < 1e-3, "beat 1 is accented: {blips:?}");
    assert!(matches!(reader.status(), start::Status::CountingIn | start::Status::Waiting | start::Status::Started(_)));
    control.retire(audio.plans, audio.actions);
}

#[test]
fn stopping_during_the_count_in_leaves_no_take_and_no_sounding_click() {
    let (mut control, mut audio, shared, start, reader) = counting(0, 2);
    let mut out = vec![0.0f32; 480 * 2];
    for _ in 0..60 {
        fill(&mut audio, &mut out);
        control.service(&mut make);
    }
    assert!(shared.metro.count_in_left.load(Ordering::Relaxed) > 0);
    // Main: cancel the start, then Stop.
    start.cancel();
    control.stop().unwrap();
    fill(&mut audio, &mut out);
    assert_eq!(reader.status(), start::Status::Cancelled);
    assert!(audio.transport.count_in.is_none() && !audio.transport.playing && !audio.transport.recording);
    assert_eq!(shared.metro.count_in_left.load(Ordering::Relaxed), 0);
    // Well past where the count-in would have ended: still silent, still cancelled, still stopped.
    for _ in 0..400 {
        fill(&mut audio, &mut out);
        assert_eq!(loud(&out), 0, "no click after Stop");
    }
    assert_eq!(reader.status(), start::Status::Cancelled);
    assert!(!audio.transport.playing && !audio.transport.recording);
    control.retire(audio.plans, audio.actions);
}

#[test]
fn a_cancelled_ticket_stops_the_count_in_from_starting_play() {
    let (control, mut audio, _shared, start, reader) = counting(0, 1);
    let mut out = vec![0.0f32; 480 * 2];
    for _ in 0..10 {
        fill(&mut audio, &mut out);
    }
    start.cancel();
    for _ in 0..300 {
        fill(&mut audio, &mut out);
    }
    assert_eq!(reader.status(), start::Status::Cancelled);
    assert!(!audio.transport.playing && !audio.transport.recording);
    control.retire(audio.plans, audio.actions);
}

#[test]
fn a_failed_start_at_the_end_of_the_count_in_is_reported_and_leaves_the_transport_parked() {
    let (control, mut audio, _shared, _start, reader) = counting(0, 1);
    let mut out = vec![0.0f32; 480 * 2];
    for _ in 0..20 {
        fill(&mut audio, &mut out);
    }
    // The clock map is lost during the count-in, and never comes back.
    audio.transport.clock_map = None;
    for _ in 0..300 {
        fill(&mut audio, &mut out);
    }
    assert_eq!(reader.status(), start::Status::Failed(StartFailure::Clock));
    assert!(!audio.transport.playing && !audio.transport.recording && audio.transport.count_in.is_none());
    control.retire(audio.plans, audio.actions);
}

#[test]
fn a_loop_set_during_the_count_in_is_the_one_the_recording_starts_with() {
    let (mut control, mut audio, _shared, _start, reader) = counting(0, 1);
    let mut out = vec![0.0f32; 480 * 2];
    for _ in 0..10 {
        fill(&mut audio, &mut out);
    }
    control.send_action(Command::SetLoop(Some(Range { start: 0, end: 4_800 }), crate::player::audio::next_loop_revision()), true).unwrap();
    for call in 0..300 {
        let now = audio.transport.timeline.next_output();
        track_clock(&mut audio, 48_000, now);
        fill(&mut audio, &mut out);
        control.service(&mut make);
        if matches!(reader.status(), start::Status::Started(_)) {
            let _ = call;
            break;
        }
    }
    assert!(matches!(reader.status(), start::Status::Started(_)), "{:?}", reader.status());
    assert_eq!(audio.transport.looped, Some(Range { start: 0, end: 4_800 }));
    control.retire(audio.plans, audio.actions);
}

/// Note messages an instrument was given, and how often it was reset.
#[derive(Default)]
struct Given {
    notes: Vec<(bool, u8)>,
    resets: usize,
}

struct Witness {
    inner: Box<dyn transit_dsp::Plugin>,
    given: Arc<Mutex<Given>>,
}

impl transit_dsp::Plugin for Witness {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.given.lock().unwrap().resets += 1;
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.inner.process(io, frames);
    }
    fn event(&mut self, _offset: u32, ev: &transit_dsp::event::PluginEvent) -> bool {
        match ev.message {
            transit_dsp::event::Message::NoteOn { key, .. } => self.given.lock().unwrap().notes.push((true, key)),
            transit_dsp::event::Message::NoteOff { key, .. } => self.given.lock().unwrap().notes.push((false, key)),
            _ => {}
        }
        true
    }
}

/// A count-in rig whose instrument track holds two notes while playing (ADR 0057, 5.11): its
/// MIDI effect is the test generator (one note, key 60, from the first playing frame, held while
/// playing and while stopped) with Latch on, which holds the note of the clip (key 64, ticks 0 to
/// 60) after the clip releases it, as a latched chord.
fn held_notes_rig() -> (Control<Command, ActionResult>, Audio, Arc<Mutex<Given>>, start::Control, start::Reader) {
    use transit_midi::{Note, Sequence};
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, MidiEffectSlot, TrackKind};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let track = s.track_mut(t).unwrap();
    track.instrument = Some(Insert::new("clap:test.witness"));
    let mut fx = MidiEffectSlot::new("midi_test_generator");
    fx.params.insert("latch".into(), 1.0);
    track.midi_effects.push(fx);
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 64, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 60 });
    track.playlist_mut().unwrap().clips.push(Clip::midi(ClipId(1), "held", 0, 4 * 24_000, seq));
    let given = Arc::new(Mutex::new(Given::default()));
    let (mut control, mut audio, _shared) = fixture(48_000);
    control.request(Arc::new(s), None).unwrap();
    let mut factory = |spec: &InstanceSpec, generation: SlotGen| {
        if spec.id == "clap:test.witness" {
            let inner = transit_dsp::create("gain")?;
            Some(NewInstance { plugin: Box::new(Witness { inner, given: Arc::clone(&given) }), refused_state: false })
        } else {
            make(spec, generation)
        }
    };
    control.service(&mut factory);
    fill(&mut audio, &mut [0.0; 960]);
    control.service(&mut factory);
    let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    recording_clock(&mut audio, 48_000);
    let reader = start.prepare().unwrap();
    reader.mark_audio();
    (control, audio, given, start, reader)
}

/// ADR 0057, 5.11 (slice P2): a record count-in entered while the transport plays ends playback,
/// so it takes Stop's mix reset before its parked blocks: every note a MIDI effect generated or
/// latched ends and nothing sounds again while it counts in. One entered while stopped changes
/// nothing: no reset, nothing given.
#[test]
fn a_count_in_entered_while_playing_takes_stops_reset_and_one_entered_while_stopped_changes_nothing() {
    let count_in = |reader: &start::Reader| Command::Record {
        ticket: reader.ticket(),
        from: Some(48_000),
        end: None,
        looped: None,
        count_in: Some(CountIn { frames: 96_000, beat: 24_000, per_bar: 4 }),
    };
    let mut out = vec![0.0f32; 480 * 2];

    let (mut control, mut audio, given, _start, reader) = held_notes_rig();
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    for _ in 0..20 {
        fill(&mut audio, &mut out);
    }
    let (resets, seen) = {
        let mut g = given.lock().unwrap();
        g.notes.sort_unstable();
        assert_eq!(g.notes, [(true, 60), (true, 64)], "playing: the generated note and the latched clip note sound");
        (g.resets, g.notes.len())
    };
    control.send_action(count_in(&reader), true).unwrap();
    fill(&mut audio, &mut out);
    assert_eq!(reader.status(), start::Status::CountingIn);
    assert!(!audio.transport.playing);
    {
        let mut g = given.lock().unwrap();
        assert_eq!(g.resets - resets, 1, "Stop's reset reaches the instrument once");
        g.notes[seen..].sort_unstable();
        assert_eq!(g.notes[seen..], [(false, 60), (false, 64)], "both held notes end before the parked blocks");
    }
    for _ in 0..40 {
        fill(&mut audio, &mut out);
    }
    assert_eq!(reader.status(), start::Status::CountingIn);
    assert_eq!(given.lock().unwrap().notes.len(), seen + 2, "nothing sounds again while it counts in");
    control.retire(audio.plans, audio.actions);

    let (mut control, mut audio, given, _start, reader) = held_notes_rig();
    let resets = given.lock().unwrap().resets;
    control.send_action(count_in(&reader), true).unwrap();
    for _ in 0..40 {
        fill(&mut audio, &mut out);
    }
    assert_eq!(reader.status(), start::Status::CountingIn);
    let g = given.lock().unwrap();
    assert_eq!((g.resets, g.notes.len()), (resets, 0), "entered while stopped: no reset, nothing given");
    drop(g);
    control.retire(audio.plans, audio.actions);
}

#[test]
fn metronome_gain_scales_the_click_and_changing_it_allocates_nothing() {
    let peak_of_beat_two = |gain: f32| {
        let (control, mut audio, shared, _start, _reader) = counting(0, 1);
        let mut out = vec![0.0f32; 480 * 2];
        let mut peak = 0.0f32;
        for call in 0..60 {
            if call == 49 {
                // Between callbacks, as Main would: one atomic store.
                let ((), heap) = measure(|| shared.metro.gain.store(gain.to_bits(), Ordering::Relaxed));
                assert!(heap.is_zero());
            }
            let ((), heap) = measure(|| fill(&mut audio, &mut out));
            assert!(heap.is_zero(), "{heap:?}");
            if call >= 50 {
                peak = peak.max(out.iter().fold(0.0f32, |m, v| m.max(v.abs())));
            }
        }
        control.retire(audio.plans, audio.actions);
        peak
    };
    let (full, quarter) = (peak_of_beat_two(1.0), peak_of_beat_two(0.25));
    assert!(full > 0.0 && (quarter / full - 0.25).abs() < 0.02, "{full} {quarter}");
}

/// ADR 0062 section 6: the audio thread publishes the record start's stage as it goes: CountingIn
/// while the bar clicks, Waiting while the start waits for the device clock, Started at the latch;
/// Failed with its reason when the wait runs out; Cancelled when a transport action withdraws it.
#[test]
fn the_record_stage_follows_count_in_wait_start_fail_and_cancel() {
    let mut out = vec![0.0f32; 480 * 2];
    // The bar, then a clock wait (the map is lost during the count-in), then the start.
    let (mut control, mut audio, _shared, _start, reader) = counting(0, 1);
    assert_eq!(reader.status(), start::Status::Pending, "not applied yet");
    fill(&mut audio, &mut out);
    control.service(&mut make);
    assert_eq!(reader.status(), start::Status::CountingIn);
    audio.transport.clock_map = None;
    let mut seen = vec![reader.status()];
    for _ in 0..400 {
        fill(&mut audio, &mut out);
        control.service(&mut make);
        if seen.last() != Some(&reader.status()) {
            seen.push(reader.status());
        }
        if reader.status() != start::Status::CountingIn {
            break;
        }
    }
    assert_eq!(seen, [start::Status::CountingIn, start::Status::Waiting], "the bar ends into the clock wait");
    assert!(!audio.transport.playing && !audio.transport.recording, "parked while it waits");
    for _ in 0..50 {
        let now = audio.transport.timeline.next_output();
        track_clock(&mut audio, 48_000, now);
        fill(&mut audio, &mut out);
        control.service(&mut make);
        if reader.status() != start::Status::Waiting {
            break;
        }
    }
    assert!(matches!(reader.status(), start::Status::Started(_)), "{:?}", reader.status());
    assert!(audio.transport.playing && audio.transport.recording);
    control.retire(audio.plans, audio.actions);

    // A wait that runs out fails with its reason: the bar (200 callbacks) and the one-second wait
    // (100 more) are over well within 400.
    let (control, mut audio, _shared, _start, reader) = counting(0, 1);
    fill(&mut audio, &mut out);
    audio.transport.clock_map = None;
    for _ in 0..400 {
        fill(&mut audio, &mut out);
    }
    assert_eq!(reader.status(), start::Status::Failed(StartFailure::Clock));
    control.retire(audio.plans, audio.actions);

    // A Locate withdraws the count-in on the audio thread, without Main's cancel.
    let (mut control, mut audio, _shared, _start, reader) = counting(0, 2);
    fill(&mut audio, &mut out);
    control.service(&mut make);
    assert_eq!(reader.status(), start::Status::CountingIn);
    control.send_action(Command::Locate(0), true).unwrap();
    fill(&mut audio, &mut out);
    control.service(&mut make);
    assert_eq!(reader.status(), start::Status::Cancelled);
    assert!(audio.transport.count_in.is_none() && !audio.transport.recording);
    control.retire(audio.plans, audio.actions);
}

/// E-2 (ADR 0062, the S2b amendment, decided for S2d): a Record whose ticket Main cancelled before
/// the audio thread applied it (a Stop or Locate right after Record) is refused when it is applied:
/// the transport is not parked at the count-in's start and no count-in sounds. The same Record not
/// cancelled parks there and clicks, as before.
#[test]
fn a_record_cancelled_before_it_is_applied_neither_parks_nor_clicks() {
    // The normal start first: unaffected before and after.
    for cancel in [false, true] {
        let (mut control, mut audio, shared, start, reader) = counting(96_000, 1);
        if cancel {
            start.cancel();
        }
        let mut out = vec![0.0f32; 480 * 2];
        let mut clicked = 0;
        for _ in 0..20 {
            fill(&mut audio, &mut out);
            control.service(&mut make);
            clicked += loud(&out);
        }
        if cancel {
            assert_eq!(reader.status(), start::Status::Cancelled);
            assert!(audio.transport.count_in.is_none(), "no count-in");
            assert_eq!(shared.position.load(Ordering::Relaxed), 0, "not parked at the count-in's start");
            assert_eq!(shared.metro.count_in_left.load(Ordering::Relaxed), 0);
            assert_eq!(clicked, 0, "no click");
        } else {
            assert_eq!(reader.status(), start::Status::CountingIn);
            assert_eq!(shared.position.load(Ordering::Relaxed), 96_000, "parked at the count-in's start");
            assert!(clicked > 0, "the count-in clicks");
        }
        assert!(!audio.transport.playing && !audio.transport.recording);
        control.retire(audio.plans, audio.actions);
    }
}

/// E-2 on the clock-wait path: an audio pass with no device clock to place it by and no duplex
/// input position waits for the clock. Cancelled by Main before it is applied, it does not arm
/// the wait; not cancelled, it waits, as before.
#[test]
fn a_record_cancelled_before_it_is_applied_does_not_arm_the_clock_wait() {
    // The normal start first: unaffected before and after.
    for cancel in [false, true] {
        let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(Session::default()));
        fill(&mut audio, &mut [0.0; 8]);
        control.service(&mut make);
        let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
        audio.transport.record_start = publisher;
        let reader = start.prepare().unwrap();
        reader.mark_audio();
        let command = Command::Record { ticket: reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
        control.send_action(command, true).unwrap();
        if cancel {
            start.cancel();
        }
        let mut out = vec![0.0f32; 480 * 2];
        fill(&mut audio, &mut out);
        control.service(&mut make);
        if cancel {
            assert_eq!(reader.status(), start::Status::Cancelled);
            assert!(audio.transport.waiting.is_none(), "the wait is not armed");
        } else {
            assert_eq!(reader.status(), start::Status::Waiting);
            assert!(audio.transport.waiting.is_some(), "waiting for the clock");
        }
        assert!(!audio.transport.playing && !audio.transport.recording);
        control.retire(audio.plans, audio.actions);
    }
}

/// #801 through the real callback: a plan whose delay compensation is [`fakes::LATENT`] (an empty
/// track holding `clap:test.latent`), a dry track playing a unit impulse on bar 1's first three
/// beats (panned hard right) and the click on. The count-in's four clicks and bar 1's clicks come
/// out evenly spaced, each `LATENT` after its beat's frame, and bar 1's clicks sit on bar 1's
/// impulses: the count-in leads into the music the player hears. Base failure: the clicks are
/// `LATENT` early against the impulses.
#[test]
fn the_count_in_and_the_click_land_on_the_music_with_delay_compensation() {
    use transit_model::{ChannelFormat, Clip, ClipId, Insert, SourceAudio, SourceId, TrackKind};
    let latent = fakes::LATENT;
    let mut session = Session::default();
    session.edit.click = true;
    let mut beats = vec![0.0f32; 2 * 24_000 + 1];
    for b in 0..3 {
        beats[b * 24_000] = 1.0;
    }
    session.pool.insert(SourceId(801), Arc::new(SourceAudio::new(transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![beats] })));
    let dry = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tr = session.track_mut(dry).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(ClipId(801), "beats", SourceId(801), 0, 0, 2 * 24_000 + 1));
    tr.mixer.pan = vec![1.0];
    let held = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    session.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    for callback in [480usize, 700] {
        let (mut control, mut audio, _shared, _start, reader) = counting_on(48_000, session.clone(), 0, 1);
        let first = audio.transport.timeline.next_output();
        let mut out = vec![0.0f32; callback * 2];
        let (mut left, mut right) = (Vec::new(), Vec::new());
        let mut latch = None;
        while left.len() < 96_000 + 3 * 24_000 {
            let now = audio.transport.timeline.next_output();
            track_clock(&mut audio, 48_000, now);
            fill(&mut audio, &mut out);
            control.service(&mut make);
            left.extend(out.as_chunks::<2>().0.iter().map(|f| f[0]));
            right.extend(out.as_chunks::<2>().0.iter().map(|f| f[1]));
            if let start::Status::Started(point) = reader.status() {
                latch.get_or_insert(point.output_frame);
            }
        }
        assert_eq!(latch.map(|l| l - first), Some(96_000), "callback {callback}: the latch presents bar 1's render");
        // The click alone is on the left: an onset is the sample before the first nonzero one after
        // at least 64 silent samples (a blip's first sample is sin 0 = 0).
        let mut clicks = Vec::new();
        let mut quiet = usize::MAX;
        for (i, v) in left.iter().enumerate() {
            if *v != 0.0 {
                if quiet >= 64 && i > 0 {
                    clicks.push(i - 1);
                }
                quiet = 0;
            } else {
                quiet = quiet.saturating_add(1);
            }
        }
        let music: Vec<usize> = right.iter().enumerate().filter(|(_, v)| v.abs() > 0.75).map(|(i, _)| i).collect();
        let want: Vec<usize> = (0..7).map(|b| b * 24_000 + latent).collect();
        assert_eq!(music, want[4..], "callback {callback}: bar 1's music, delayed by the plan's compensation");
        assert_eq!(clicks, want, "callback {callback}: the count-in and bar 1's clicks with the music");
        control.retire(audio.plans, audio.actions);
    }
}
