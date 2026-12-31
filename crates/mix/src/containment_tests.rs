use super::*;
use crate::tests::{PlanRig, add_dc_track, render_block, session_with_dc, synth_session};
use transit_model::Insert;

struct Nan(Box<dyn Plugin>);

impl Plugin for Nan {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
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
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f32::NAN));
    }
}

#[test]
fn an_insert_that_puts_out_nan_is_taken_out_until_the_next_reset() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    let b = add_dc_track(&mut s, 0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[2] = Some(Insert::new("clap:test.nan"));
    // Without the instance the slot passes audio through.
    let mut dry = PlanRig::new(512);
    dry.publish(&s);
    let both = render_block(&mut dry, 0);
    let mut rig = PlanRig::new(512).fake(a, 2, Nan(transit_dsp::create("gain").unwrap()));
    rig.publish(&s);
    let only_b = render_block(&mut rig, 512);
    assert!(only_b > 0.3 && (only_b - both / 2.0).abs() < 1e-6, "{only_b} vs {both}");
    let failures = |rig: &PlanRig, t: TrackId| rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap();
    assert_eq!(failures(&rig, a), PluginFailures { count: 1, last: 2, ..PluginFailures::default() });
    assert_eq!(failures(&rig, b), PluginFailures::default());
    assert_eq!(render_block(&mut rig, 1024), only_b, "the track stays silent: what its insert was handed does not pass");
    rig.eng.reset();
    assert_eq!(render_block(&mut rig, 1536), only_b);
    assert_eq!(failures(&rig, a).count, 2);
}

#[test]
fn nan_from_an_instrument_or_a_master_insert_is_contained() {
    let mut s = synth_session(-6.0);
    let synth = s.tracks[0].id;
    s.track_mut(synth).unwrap().instrument = Some(Insert::new("clap:test.nan"));
    let b = add_dc_track(&mut s, 0.5, 48_000);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.nan"));
    let mut rig = PlanRig::new(512).fake(synth, INSTRUMENT_SLOT, Nan(transit_dsp::create("gain").unwrap()));
    // The master insert is absent in the first plan.
    let mut without = s.clone();
    without.track_mut(m).unwrap().mixer.inserts[0] = None;
    rig.publish(&without);
    let failures = |rig: &PlanRig, t: TrackId| rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap();
    let only_b = render_block(&mut rig, 0);
    assert!(only_b > 0.3, "{only_b}");
    assert_eq!(failures(&rig, synth), PluginFailures { count: 1, last: INSTRUMENT_SLOT, ..PluginFailures::default() });
    assert_eq!(failures(&rig, b), PluginFailures::default());
    rig.fakes.push((m, 0, Box::new(Nan(transit_dsp::create("gain").unwrap()))));
    rig.publish(&s);
    assert_eq!(render_block(&mut rig, 512), 0.0);
    assert_eq!(failures(&rig, m), PluginFailures { count: 1, last: 0, ..PluginFailures::default() });
    assert_eq!(render_block(&mut rig, 1024), 0.0, "the main mix stays silent: what the master's insert was handed does not pass");
}

/// Reports a processing error on each of its first `failing` blocks, as a CLAP host does
/// for `CLAP_PROCESS_ERROR` (its host already put the block out as silence).
struct Erring {
    inner: Box<dyn Plugin>,
    failing: u64,
    errors: u64,
}

impl Plugin for Erring {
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
        self.inner.process(io, frames);
        if self.failing > 0 {
            self.failing -= 1;
            self.errors += 1;
        }
    }
    fn process_errors(&self) -> u64 {
        self.errors
    }
}

/// #284: a plug-in-reported processing error reaches the strip's meter (the status line reads
/// it), and the plug-in stays in the signal path, unlike one that puts out NaN.
#[test]
fn a_reported_processing_error_is_counted_and_leaves_the_plugin_in() {
    let (mut s, a) = session_with_dc(0.5, 48_000);
    s.track_mut(a).unwrap().mixer.inserts[1] = Some(Insert::new("clap:test.erring"));
    let mut rig = PlanRig::new(512).fake(a, 1, Erring { inner: transit_dsp::create("gain").unwrap(), failing: 2, errors: 0 });
    rig.publish(&s);
    let failures = |rig: &PlanRig| rig.eng.meters().find(|(id, _)| *id == a).map(|(_, m)| m.plugin_failures).unwrap();
    let first = render_block(&mut rig, 0);
    assert_eq!(failures(&rig), PluginFailures { errors: 1, error_slot: 1, ..PluginFailures::default() });
    assert_eq!(render_block(&mut rig, 512), first);
    assert_eq!(failures(&rig).errors, 2);
    assert_eq!(render_block(&mut rig, 1024), first, "the plug-in stays in after its error");
    assert_eq!(failures(&rig), PluginFailures { errors: 2, error_slot: 1, ..PluginFailures::default() }, "no new error, nothing taken out");
}

// A failed plug-in silences its path (see the module docs of `containment`).

const BLOCK: usize = 480;
const LEN: usize = 96_000;
const TEST_ID: &str = "clap:test.contained";
/// The pad's gain: -40 dB.
const PAD: f32 = 0.01;

type Body = Box<dyn FnMut(&mut [Vec<f32>], usize, u64) + Send>;

/// A plug-in whose `process` is a closure over (channels, frames, call number). A reset leaves
/// the call number running, so a failure scripted for one call happens once.
struct Scripted {
    info: &'static transit_dsp::PluginInfo,
    body: Body,
    call: u64,
    key: Option<Arc<std::sync::Mutex<Vec<f32>>>>,
    outputs: bool,
    /// The gain reduction it reports.
    reduction: f32,
}

impl Plugin for Scripted {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.info
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        (self.body)(io, frames, self.call);
        self.call += 1;
    }
    fn process_with_key(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        if let Some(seen) = &self.key {
            seen.lock().unwrap().push(peak_of(key, frames));
        }
        self.process(io, frames);
    }
    fn gain_reduction_db(&self) -> f32 {
        self.reduction
    }
    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        if self.outputs { vec![transit_dsp::OutputDesc { index: 1, id: Some(2), name: "Second".into(), channels: 1 }] } else { Vec::new() }
    }
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        self.process(io, frames);
        for tap in taps.iter_mut() {
            tap.buf.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = SECOND));
        }
    }
}

fn scripted(body: impl FnMut(&mut [Vec<f32>], usize, u64) + Send + 'static) -> Scripted {
    Scripted { info: transit_dsp::plugin_info("gain").unwrap(), body: Box::new(body), call: 0, key: None, outputs: false, reduction: 0.0 }
}

/// Writes `f(input)` to every sample.
fn each(f: impl Fn(f32) -> f32 + Send + 'static) -> Scripted {
    scripted(move |io, frames, _| io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = f(*x))))
}

/// A -40 dB pad that, on call `at`, writes `bad` at frame 7 of channel `only` (of every channel
/// when `None`).
fn pad(at: u64, bad: f32, only: Option<usize>) -> Scripted {
    scripted(move |io, frames, call| {
        for (c, ch) in io.iter_mut().enumerate() {
            ch.iter_mut().take(frames).for_each(|x| *x *= PAD);
            if call == at && only.is_none_or(|k| k == c) {
                ch[7] = bad;
            }
        }
    })
}

/// A plug-in that writes `level` whatever it is handed, reports 3 dB of gain reduction, and keeps
/// the peak of each block it was handed.
fn generator(level: f32, handed: &Arc<std::sync::Mutex<Vec<f32>>>) -> Scripted {
    let handed = Arc::clone(handed);
    let body = scripted(move |io, frames, _| {
        handed.lock().unwrap().push(peak_of(io, frames));
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = level));
    });
    Scripted { reduction: 3.0, ..body }
}

fn peak_of(buf: &[Vec<f32>], frames: usize) -> f32 {
    buf.iter().flat_map(|c| c.iter().take(frames)).fold(0.0f32, |m, x| if x.abs() > m || x.is_nan() { x.abs() } else { m })
}

fn quiet_session() -> Session {
    let mut s = Session::default();
    s.edit.click = false;
    s
}

/// A stereo audio track playing `level` on both channels, straight to the main mix.
fn tone_track(s: &mut Session, level: f32) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let src = transit_model::SourceId(s.next_id + 10_000);
    let buf = transit_audio_io::AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; LEN]; 2] };
    s.pool.insert(src, Arc::new(transit_model::SourceAudio::new(buf)));
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", src, 0, 0, LEN as i64));
    tr.mixer.pan = vec![-1.0, 1.0];
    t
}

/// Renders `blocks` blocks from block number `from`: the main mix, channel-major.
fn run(rig: &mut PlanRig, from: usize, blocks: usize) -> Vec<Vec<f32>> {
    let mut all = vec![Vec::new(); 2];
    for b in from..from + blocks {
        let out = rig.render((b * BLOCK) as i64);
        for (a, o) in all.iter_mut().zip(&out) {
            a.extend_from_slice(o);
        }
    }
    all
}

fn silent(out: &[Vec<f32>]) -> bool {
    out.iter().flatten().all(|x| *x == 0.0)
}

fn last(out: &[Vec<f32>]) -> [f32; 2] {
    [*out[0].last().unwrap(), *out[1].last().unwrap()]
}

fn failures_of(rig: &PlanRig, t: TrackId) -> PluginFailures {
    rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.plugin_failures).unwrap()
}

fn meter_of(rig: &PlanRig, t: TrackId) -> StripMeter {
    rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.clone()).unwrap()
}

const SNAN: u32 = 0x7F80_0001;

/// The four values a plug-in can fail with.
fn bad_values() -> [(&'static str, f32); 4] {
    [("NaN", f32::NAN), ("signaling NaN", f32::from_bits(SNAN)), ("+inf", f32::INFINITY), ("-inf", f32::NEG_INFINITY)]
}

/// One bad sample from a -40 dB pad, in every channel or in one: the block is silence, and the
/// track stays silent from then on (the pad's input, 40 dB louder, is never heard) until the
/// engine is reset, when the pad is back.
#[test]
fn a_failed_pad_silences_its_track_until_the_reset() {
    for (name, bad) in bad_values() {
        for only in [None, Some(1)] {
            let mut s = quiet_session();
            let t = tone_track(&mut s, 0.5);
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
            let mut rig = PlanRig::new(BLOCK).fake(t, 0, pad(4, bad, only));
            rig.publish(&s);
            let before = run(&mut rig, 0, 4);
            assert_eq!(last(&before), [0.5 * PAD; 2], "{name} {only:?}: the pad at work");
            assert_eq!(failures_of(&rig, t), PluginFailures::default());
            let failing = run(&mut rig, 4, 1);
            assert!(silent(&failing), "{name} {only:?}: the failing block is silence in every channel");
            assert_eq!(failures_of(&rig, t), PluginFailures { count: 1, last: 0, ..PluginFailures::default() });
            let after = run(&mut rig, 5, 20);
            assert!(silent(&after), "{name} {only:?}: silent, never the pad's input: peak {}", peak_of(&after, 20 * BLOCK));
            assert_eq!(failures_of(&rig, t).count, 1, "taken out once");
            rig.eng.reset();
            let again = run(&mut rig, 25, 4);
            assert_eq!(last(&again), [0.5 * PAD; 2], "{name} {only:?}: the reset puts the pad back");
            assert_eq!(failures_of(&rig, t).count, 1);
        }
    }
}

/// The same on a master: the main mix is silence from the failing block on, and the master's and
/// the main mix's meters read nothing.
#[test]
fn a_failed_master_insert_silences_the_main_mix_until_the_reset() {
    for (name, bad) in bad_values() {
        let mut s = quiet_session();
        tone_track(&mut s, 0.5);
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        let mut rig = PlanRig::new(BLOCK).fake(m, 0, pad(4, bad, Some(0)));
        rig.publish(&s);
        let before = run(&mut rig, 0, 4);
        assert_eq!(last(&before), [0.5 * PAD; 2], "{name}");
        assert_eq!(meter_of(&rig, m).peak, [0.5 * PAD; 2]);
        let from_failure = run(&mut rig, 4, 21);
        assert!(silent(&from_failure), "{name}: peak {}", peak_of(&from_failure, 21 * BLOCK));
        assert_eq!(failures_of(&rig, m), PluginFailures { count: 1, last: 0, ..PluginFailures::default() }, "the master's own failure");
        assert_eq!(meter_of(&rig, m).peak, [0.0; 2], "{name}: the master's meter");
        assert_eq!(rig.eng.active_main_meter().peak, [0.0; 2], "{name}: the main mix's meter");
        rig.eng.reset();
        assert_eq!(last(&run(&mut rig, 25, 4)), [0.5 * PAD; 2], "{name}: back after the reset");
    }
}

/// A master insert after the failed one is handed silence, and what it makes of it is not heard.
#[test]
fn the_master_inserts_after_a_failed_one_are_not_heard() {
    let mut s = quiet_session();
    tone_track(&mut s, 0.5);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    for i in 0..2 {
        s.track_mut(m).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
    }
    let handed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut rig = PlanRig::new(BLOCK).fake(m, 0, pad(4, f32::NAN, None)).fake(m, 1, generator(0.3, &handed));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.3; 2]);
    let from_failure = run(&mut rig, 4, 21);
    assert!(silent(&from_failure), "peak {}", peak_of(&from_failure, 21 * BLOCK));
    let handed = handed.lock().unwrap().clone();
    assert!(handed[..4].iter().all(|x| *x == 0.5 * PAD), "{handed:?}");
    assert!(handed[4..].iter().all(|x| *x == 0.0), "silence from the failing block on: {handed:?}");
}

/// On an aux: what the aux passes is silent; a track beside it plays on.
#[test]
fn a_failed_insert_on_an_aux_silences_the_aux_alone() {
    let mut s = quiet_session();
    let bus = s.add_bus("Bus", ChannelFormat::Stereo);
    let a = tone_track(&mut s, 0.5);
    s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
    let b = tone_track(&mut s, 0.25);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    {
        let t = s.track_mut(aux).unwrap();
        t.mixer.input = Route::Bus(bus);
        t.mixer.pan = vec![-1.0, 1.0];
        t.mixer.inserts[0] = Some(Insert::new(TEST_ID));
    }
    let mut rig = PlanRig::new(BLOCK).fake(aux, 0, pad(4, f32::NAN, None));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.25 + 0.5 * PAD; 2]);
    let from_failure = run(&mut rig, 4, 21);
    assert!(from_failure.iter().flatten().all(|x| *x == 0.25), "only the other track");
    assert_eq!(failures_of(&rig, aux), PluginFailures { count: 1, last: 0, ..PluginFailures::default() });
    assert_eq!((failures_of(&rig, a).count, failures_of(&rig, b).count), (0, 0));
    assert_eq!(meter_of(&rig, aux).peak, [0.0; 2], "the aux's meter");
    assert_eq!(meter_of(&rig, b).peak, [0.25; 2]);
    rig.eng.reset();
    assert_eq!(last(&run(&mut rig, 25, 4)), [0.25 + 0.5 * PAD; 2]);
}

/// The second of three inserts fails. The first goes on running; the third is handed silence, and
/// what it makes of it (here a steady level of its own) is not heard.
#[test]
fn the_inserts_after_a_failed_one_are_handed_silence_and_are_not_heard() {
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    for i in 0..3 {
        s.track_mut(t).unwrap().mixer.inserts[i] = Some(Insert::new(TEST_ID));
    }
    let calls = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let handed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first = {
        let calls = Arc::clone(&calls);
        scripted(move |io, frames, _| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x *= 2.0));
        })
    };
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, first).fake(t, 1, pad(4, f32::NAN, Some(1))).fake(t, 2, generator(0.3, &handed));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.3; 2], "the third insert's own level");
    assert_eq!(meter_of(&rig, t).gain_reduction_db, 3.0, "and its gain reduction on the strip's meter");
    let from_failure = run(&mut rig, 4, 21);
    assert!(silent(&from_failure), "peak {}", peak_of(&from_failure, 21 * BLOCK));
    assert_eq!(failures_of(&rig, t), PluginFailures { count: 1, last: 1, ..PluginFailures::default() });
    let handed = handed.lock().unwrap().clone();
    assert_eq!(handed.len(), 25, "the third insert ran every block");
    assert!(handed[..4].iter().all(|x| *x == 0.5 * 2.0 * PAD), "{handed:?}");
    assert!(handed[4..].iter().all(|x| *x == 0.0), "silence from the failing block on: {handed:?}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 25, "the first insert ran every block");
    assert_eq!(meter_of(&rig, t).peak, [0.0; 2]);
    assert_eq!(meter_of(&rig, t).gain_reduction_db, 0.0);
}

/// The level of the instrument's second output.
const SECOND: f32 = 0.4;

/// What leaves a strip around a failed insert. Before it: an instrument output another track takes
/// (taken at the instrument slot) still plays. After it: the pre-fader send, the post-fader send
/// and the output are silent.
#[test]
fn sends_after_a_failed_insert_are_silent_and_an_output_taken_before_it_plays_on() {
    let mut s = quiet_session();
    let (pre, post) = (s.add_bus("Pre", ChannelFormat::Stereo), s.add_bus("Post", ChannelFormat::Stereo));
    let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
    {
        let t = s.track_mut(synth).unwrap();
        t.instrument = Some(Insert::new(TEST_ID));
        t.mixer.inserts[0] = Some(Insert::new(TEST_ID));
        t.mixer.output = Route::None;
        for (i, (bus, pre_fader)) in [(pre, true), (post, false)].into_iter().enumerate() {
            t.mixer.sends[i] = Some(transit_model::SendSlot { level_db: 0.0, pre_fader, ..transit_model::SendSlot::new(Route::Bus(bus)) });
        }
    }
    let taken = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Synth Second"));
    {
        let t = s.track_mut(taken).unwrap();
        t.mixer.input = Route::None;
        t.audio_from = Some(transit_model::AudioFrom {
            track: synth,
            slot: transit_model::SourceSlot::Instrument,
            plugin: TEST_ID.into(),
            plugin_name: String::new(),
            output: transit_model::OutputKey { index: 1, id: Some(2), name: "Second".into(), channels: 1 },
            parked: false,
        });
    }
    let instrument = Scripted { outputs: true, ..each(|_| 0.2) };
    let mut rig = PlanRig::new(BLOCK).fake(synth, INSTRUMENT_SLOT, instrument).fake(synth, 0, pad(4, f32::NAN, None));
    rig.publish(&s);
    let bus_peak = |rig: &PlanRig, bus| {
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        rig.eng.copy_bus_active(bus, BLOCK, &mut out);
        peak_of(&out, BLOCK)
    };
    let before = run(&mut rig, 0, 4);
    let second = last(&before);
    assert!(second[0] > 0.2 && second[0] <= SECOND, "the taken output on the main mix: {second:?}");
    assert_eq!((bus_peak(&rig, pre), bus_peak(&rig, post)), (0.2 * PAD, 0.2 * PAD), "both sends carry the padded signal");
    for b in 4..25 {
        let out = run(&mut rig, b, 1);
        assert_eq!(last(&out), second, "block {b}: the output taken before the failed insert plays on");
        assert_eq!((bus_peak(&rig, pre), bus_peak(&rig, post)), (0.0, 0.0), "block {b}: both sends are silent");
    }
    assert_eq!(failures_of(&rig, synth), PluginFailures { count: 1, last: 0, ..PluginFailures::default() });
    assert_eq!(meter_of(&rig, synth).peak, [0.0; 2]);
}

/// A key taken from the silenced strip, before or after its fader, is silence.
#[test]
fn a_key_taken_from_a_silenced_strip_is_silent() {
    for tap in [transit_model::Tap::Pre, transit_model::Tap::Post] {
        let mut s = quiet_session();
        let a = tone_track(&mut s, 0.5);
        s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        let b = tone_track(&mut s, 0.25);
        let mut keyed = Insert::new(TEST_ID);
        keyed.key = Some(transit_model::KeySource { from: transit_model::KeyFrom::Track(a), tap });
        s.track_mut(b).unwrap().mixer.inserts[0] = Some(keyed);
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let reader = Scripted { key: Some(Arc::clone(&seen)), ..each(|x| x) };
        let mut rig = PlanRig::new(BLOCK).fake(a, 0, pad(4, f32::NAN, None)).fake(b, 0, reader);
        rig.publish(&s);
        let _ = run(&mut rig, 0, 25);
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 25, "{tap:?}: the keyed insert ran with its key every block");
        assert_eq!(seen[3], 0.5 * PAD, "{tap:?}: the key before the failure: {seen:?}");
        assert!(seen[4..].iter().all(|x| *x == 0.0), "{tap:?}: silence from the failing block on: {seen:?}");
    }
}

/// An instrument that fails is the same rule from the head of the chain: an insert after it is not
/// heard, whatever it makes of the silence.
#[test]
fn a_failed_instrument_silences_its_strip_like_a_failed_insert() {
    let mut s = quiet_session();
    let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    {
        let t = s.track_mut(synth).unwrap();
        t.instrument = Some(Insert::new(TEST_ID));
        t.mixer.inserts[0] = Some(Insert::new(TEST_ID));
        t.mixer.pan = vec![-1.0, 1.0];
    }
    let handed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let instrument = scripted(|io, frames, call| {
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = 0.2));
        if call == 4 {
            io[0][7] = f32::NAN;
        }
    });
    let mut rig = PlanRig::new(BLOCK).fake(synth, INSTRUMENT_SLOT, instrument).fake(synth, 0, generator(0.3, &handed));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.3; 2]);
    let from_failure = run(&mut rig, 4, 21);
    assert!(silent(&from_failure), "peak {}", peak_of(&from_failure, 21 * BLOCK));
    assert_eq!(failures_of(&rig, synth), PluginFailures { count: 1, last: INSTRUMENT_SLOT, ..PluginFailures::default() });
    assert!(handed.lock().unwrap()[4..].iter().all(|x| *x == 0.0));
    rig.eng.reset();
    assert_eq!(last(&run(&mut rig, 25, 4)), [0.3; 2], "back after the reset");
}

/// Switching the failed insert off or bypassing it does not bring its input back: the track stays
/// silent until the reset. Taking the plug-in off the track does: its slot, and the failure, are gone.
#[test]
fn bypassing_a_failed_insert_does_not_bring_the_dry_signal_back() {
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, pad(4, f32::NAN, None));
    rig.publish(&s);
    let _ = run(&mut rig, 0, 6);
    let mut bypassed = s.clone();
    bypassed.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = true;
    rig.publish(&bypassed);
    assert!(silent(&run(&mut rig, 6, 10)), "bypassed");
    let mut off = s.clone();
    off.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().active = false;
    rig.publish(&off);
    assert!(silent(&run(&mut rig, 16, 10)), "switched off");
    let mut removed = s.clone();
    removed.track_mut(t).unwrap().mixer.inserts[0] = None;
    rig.publish(&removed);
    assert_eq!(last(&run(&mut rig, 26, 4)), [0.5; 2], "the plug-in is gone from the track");
}

/// The same with render workers, at each worker count (0: the pool with the callback rendering;
/// `None`: the host's count): the failure travels with its strip, a strip beside it plays on, and
/// the reset reaches the strip wherever it is.
#[test]
fn a_failed_pad_silences_its_track_at_every_render_worker_count() {
    let _switch = crate::strip_pool::switches();
    for workers in [Some(0), Some(1), Some(2), Some(4), Some(8), None] {
        let mut s = quiet_session();
        let a = tone_track(&mut s, 0.5);
        s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
        tone_track(&mut s, 0.25);
        let mut rig = PlanRig::new(BLOCK).fake(a, 0, pad(4, f32::NAN, Some(1)));
        match workers {
            Some(n) => assert_eq!(rig.eng.start_render_workers_with(64, n), n),
            None => assert!(rig.eng.start_render_workers(64) > 0),
        }
        rig.eng.set_strip_deadline(Some(std::time::Duration::from_secs(60)));
        rig.publish(&s);
        // The pool admits a strip to a worker once it has a cost history.
        rig.eng.seed_strip_costs(std::time::Duration::from_nanos(1));
        let pooled = |rig: &mut PlanRig, from: usize, blocks: usize| {
            MixEngine::force_graph(false);
            MixEngine::force_tail(false);
            MixEngine::force_serial(false);
            crate::render_pool::mark_audio_thread();
            let out = run(rig, from, blocks);
            MixEngine::force_serial(true);
            crate::render_pool::unmark_audio_thread();
            assert_eq!(rig.eng.block_overruns(), 0, "{workers:?} workers: no strip may miss its deadline");
            out
        };
        assert_eq!(last(&pooled(&mut rig, 0, 4)), [0.25 + 0.5 * PAD; 2], "{workers:?} workers: both tracks");
        let from_failure = pooled(&mut rig, 4, 21);
        assert!(from_failure.iter().flatten().all(|x| *x == 0.25), "{workers:?} workers: only the other track from the failing block on");
        assert_eq!(failures_of(&rig, a).count, 1, "{workers:?} workers");
        rig.eng.reset();
        assert_eq!(last(&pooled(&mut rig, 25, 4)), [0.25 + 0.5 * PAD; 2], "{workers:?} workers: the reset puts the pad back");
        assert_eq!(failures_of(&rig, a).count, 1, "{workers:?} workers");
    }
}

/// A burst at the float limit on two tracks is infinite on the main mix. The master's insert, which
/// only scales, puts out infinity and is taken out, so the main mix is silent; the failure says the
/// insert was handed a signal that was already out of range. The same for an aux's insert handed a
/// bus far out of range (finite), which overflows in arithmetic of its own.
#[test]
fn an_insert_handed_a_signal_already_out_of_range_is_not_named_as_the_cause() {
    let burst = || {
        scripted(|io, frames, call| io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = if call == 4 { f32::MAX } else { *x })))
    };
    let mut s = quiet_session();
    let (a, b) = (tone_track(&mut s, 0.25), tone_track(&mut s, 0.25));
    for t in [a, b] {
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    }
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(a, 0, burst()).fake(b, 0, burst()).fake(m, 0, each(|x| x * 0.1));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.5 * 0.1; 2]);
    let from_failure = run(&mut rig, 4, 21);
    assert!(silent(&from_failure), "the main mix is silent, not ten times louder: peak {}", peak_of(&from_failure, 21 * BLOCK));
    assert_eq!(failures_of(&rig, m), PluginFailures { count: 1, last: 0, last_input: true, ..PluginFailures::default() });
    assert_eq!((failures_of(&rig, a).count, failures_of(&rig, b).count), (0, 0), "the tracks' inserts put out finite samples");

    // An aux reading a bus at 1e30: its insert squares what it is handed.
    let mut s = quiet_session();
    let bus = s.add_bus("Bus", ChannelFormat::Stereo);
    let a = tone_track(&mut s, 0.25);
    s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
    s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    {
        let t = s.track_mut(aux).unwrap();
        t.mixer.input = Route::Bus(bus);
        t.mixer.pan = vec![-1.0, 1.0];
        t.mixer.inserts[0] = Some(Insert::new(TEST_ID));
    }
    let loud =
        scripted(|io, frames, call| io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = if call == 4 { 1.0e30 } else { *x })));
    let mut rig = PlanRig::new(BLOCK).fake(a, 0, loud).fake(aux, 0, each(|x| x * x));
    rig.publish(&s);
    assert_eq!(last(&run(&mut rig, 0, 4)), [0.25 * 0.25; 2]);
    let from_failure = run(&mut rig, 4, 21);
    assert!(silent(&from_failure), "peak {}", peak_of(&from_failure, 21 * BLOCK));
    assert_eq!(failures_of(&rig, aux), PluginFailures { count: 1, last: 0, last_input: true, ..PluginFailures::default() });
    assert_eq!(failures_of(&rig, a).count, 0, "the track's insert put out finite samples");
}

/// The limits of that wording. An insert that fails on a signal in range is named as the cause, on
/// a master too. And a track's own insert is still named when the track's source was already far
/// out of range: the source is overwritten in place, so the mix cannot tell.
#[test]
fn an_insert_that_fails_on_a_signal_in_range_is_named_and_so_is_a_tracks_own_insert() {
    let mut s = quiet_session();
    tone_track(&mut s, 0.5);
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(m, 0, pad(4, f32::INFINITY, None));
    rig.publish(&s);
    let _ = run(&mut rig, 0, 6);
    assert_eq!(failures_of(&rig, m), PluginFailures { count: 1, last: 0, last_input: false, ..PluginFailures::default() });

    let mut s = quiet_session();
    let t = tone_track(&mut s, 1.0e30);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, each(|x| x * x));
    rig.publish(&s);
    let out = run(&mut rig, 0, 6);
    assert!(silent(&out));
    assert_eq!(failures_of(&rig, t), PluginFailures { count: 1, last: 0, last_input: false, ..PluginFailures::default() });
}

/// An offline render follows the same rule and never resets the engine: the track is silent from
/// the failing block to the end of the file, and the render says which plug-in was taken out, on
/// which track and where.
#[test]
fn an_offline_render_is_silent_from_the_failure_on_and_reports_it() {
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new(TEST_ID));
    // The pad fails once, inside a block, half a second into the clip.
    let fails_at = 24_007usize;
    let range = Range::new(0, 48_000);
    let mut fakes: Vec<(TrackId, usize, Box<dyn Plugin>)> = Vec::new();
    let mut at = 0usize;
    let mut started = false;
    fakes.push((
        t,
        1,
        Box::new(scripted(move |io, frames, _| {
            // The run-in before the range is silence: the count starts with the clip.
            started |= io[0][..frames].iter().any(|x| *x != 0.0);
            for ch in io.iter_mut() {
                for (i, x) in ch.iter_mut().take(frames).enumerate() {
                    *x = if started && at + i == fails_at { f32::NAN } else { *x * PAD };
                }
            }
            if started {
                at += frames;
            }
        })),
    ));
    let mut make = |spec: &InstanceSpec, _: SlotGen| {
        fakes
            .iter()
            .position(|(track, slot, _)| (*track, *slot) == (spec.track, spec.slot))
            .map(|i| NewInstance { plugin: fakes.swap_remove(i).2, refused_state: false })
    };
    let mut render = RangeRender::build_with(&s, None, range, BLOCK, None, &mut make).unwrap();
    let mut all = vec![Vec::new(); 2];
    while let Some((block, n)) = render.next_block() {
        for (a, c) in all.iter_mut().zip(block) {
            a.extend_from_slice(&c[..n]);
        }
    }
    assert_eq!(all[0].len(), 48_000);
    assert_eq!(all[0][fails_at - BLOCK - 1], 0.5 * PAD, "the pad at work before it fails");
    let failing_block = fails_at / BLOCK * BLOCK;
    assert!(all.iter().all(|c| c[failing_block..].iter().all(|x| *x == 0.0)), "silent to the end of the range, never the pad's input");
    assert_eq!(render.taken_out(), vec![TakenOut { track: t, slot: 1, at: fails_at as Samples, input: false }]);
    assert!(render.failed_hosted_slots().is_empty(), "reported once, as taken out");
}

/// The slot keeps where its plug-in failed only while the plug-in is out: a reset forgets it.
#[test]
fn a_reset_forgets_where_a_plugin_failed() {
    let mut s = quiet_session();
    let t = tone_track(&mut s, 0.5);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new(TEST_ID));
    let mut rig = PlanRig::new(BLOCK).fake(t, 0, pad(4, f32::NAN, Some(1)));
    rig.publish(&s);
    let _ = run(&mut rig, 0, 6);
    assert_eq!(rig.eng.taken_out(), vec![TakenOut { track: t, slot: 0, at: (4 * BLOCK + 7) as Samples, input: false }]);
    rig.eng.reset();
    assert!(rig.eng.taken_out().is_empty());
}

#[path = "containment_recovery_tests.rs"]
mod recovery;
