//! ADR 0015 slice (d): hardware inserts. A fake duplex device plays the sinks back on its input a
//! known number of frames later, so a hardware insert is a delay of that many frames. With the
//! round trip measured the insert reports it and delay compensation lines the strip up with a
//! parallel dry track, sample for sample. Unmeasured, the insert reports nothing and the strip is
//! late by the round trip (documented). With no capture stream the insert passes the signal
//! through dry.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use transit_audio_io::AudioBuffer;
use transit_mix::{
    Adoption, DeviceGeneration, HardwareState, InstanceSpec, MixEngine, PlanCompiler, PlanGeneration, PlanLimits, RenderTarget, hardware_report,
    plan_sinks, unresolved_routes,
};
use transit_model::{
    ChannelFormat, Clip, Frozen, HardwareLatency, Insert, IoMap, KeyFrom, KeySource, MidiOutChannel, MidiOutPort, MidiOutput, Route, SendSlot,
    Session, SourceAudio, SourceId, Tap, TrackId, TrackKind,
};
use transit_rt::testing::{AllocStats, CountingAlloc, measure};

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const SR: u32 = 48_000;
const BLOCK: usize = 256;
const AT: usize = 2400;
const LEN: usize = 8_192;
/// The fake device's round trip: more than a block, not a multiple of one.
const D: usize = 700;
const SEND: &str = "Out 3-4";
const RET: &str = "In 3-4";

fn session() -> Session {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    s
}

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

fn target(io: &IoMap) -> RenderTarget {
    RenderTarget { device: DeviceGeneration(1), sample_rate: SR, max_block: BLOCK as u32, out_channels: io.outputs, in_channels: io.inputs }
}

fn io(measured: Option<usize>) -> IoMap {
    let mut io = IoMap::for_device("test", "fake duplex", 4, 4);
    if let Some(frames) = measured {
        io.set_hardware_latency(HardwareLatency {
            send: SEND.into(),
            ret: RET.into(),
            round_trip_frames: frames as u32,
            rate: SR,
            measured_at: 1,
            input_device: String::new(),
            input_ports: Vec::new(),
            device_rate: 0,
            normalized_frames: None,
        });
    }
    io
}

struct Rendered {
    /// Main's first channel from sample 0 of the render.
    main: Vec<f32>,
    latency: usize,
    /// The main mix's compensation after each block.
    latencies: Vec<usize>,
    /// What the device played on its channel 2 (the first channel of "Out 3-4").
    sent: Vec<f32>,
    /// Whether each block was a change of the latency table (ADR 0072 definition 4).
    changes: Vec<bool>,
    /// Each block's `S`.
    bounds: Vec<usize>,
    /// What each block's render allocated (asserted empty by [`render_full`]).
    #[allow(dead_code)]
    allocs: Vec<AllocStats>,
}

/// Renders `s` on the fake device. `duplex` feeds the input from the device output `delay` frames
/// earlier; otherwise the mix gets no input at all.
fn render(s: &Session, io: &IoMap, duplex: bool, delay: usize) -> Rendered {
    render_on(s, io, duplex, delay, 2, Some)
}

/// [`render`] on a device as wide as `io`: input channel `c` is cabled from output `cable(c)`, and
/// `Rendered::sent` is what output `sent` played.
fn render_on(s: &Session, io: &IoMap, duplex: bool, delay: usize, sent: usize, cable: impl Fn(usize) -> Option<usize>) -> Rendered {
    render_on_mode(s, io, duplex, delay, sent, cable, false)
}

fn render_on_mode(s: &Session, io: &IoMap, duplex: bool, delay: usize, sent: usize, cable: impl Fn(usize) -> Option<usize>, mode: bool) -> Rendered {
    render_full(s, io, (duplex, &|_| false), delay, sent, cable, mode)
}

/// [`render_on_mode`] with each block's live input marked aligned with the #709 term in force
/// when `live.1` says so for the block's index.
fn render_full(
    s: &Session,
    io: &IoMap,
    live: (bool, &dyn Fn(usize) -> bool),
    delay: usize,
    sent: usize,
    cable: impl Fn(usize) -> Option<usize>,
    mode: bool,
) -> Rendered {
    render_for(s, io, live, delay, (sent, cable), mode, 0)
}

/// [`render_full`] for at least `min_frames` of output.
fn render_for(
    s: &Session,
    io: &IoMap,
    live: (bool, &dyn Fn(usize) -> bool),
    delay: usize,
    (sent, cable): (usize, impl Fn(usize) -> Option<usize>),
    mode: bool,
    min_frames: usize,
) -> Rendered {
    let (duplex, aligned) = live;
    let (outs, ins) = (usize::from(io.outputs), usize::from(io.inputs));
    MixEngine::force_serial(true);
    let mut mix = MixEngine::realtime(target(io));
    let mut compiler = PlanCompiler::new(target(io), PlanLimits::default());
    compiler.set_io(Arc::new(io.clone()));
    compiler.set_low_latency(mode.then_some(0.0));
    let mut maker = |spec: &InstanceSpec, _: transit_mix::SlotGen| {
        transit_mix::create_instance(&spec.id, spec.state.as_deref(), SR as f32, BLOCK, spec.ch)
            .map(|n| transit_mix::NewInstance { plugin: n.plugin, refused_state: false })
    };
    let mut env = compiler.compile(Arc::new(s.clone()), compiler.active(), PlanGeneration::from_raw(1), &mut maker).unwrap();
    assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
    compiler.reclaim(env);
    let sinks = plan_sinks(s, io, io.outputs);
    let dest = sinks.destinations();
    let main_w = transit_mix::main_channels(s);
    let mut out = vec![vec![0.0f32; BLOCK]; main_w + sinks.channels()];
    // The device's output stream, per device channel, from sample 0.
    let mut device: Vec<Vec<f32>> = vec![Vec::new(); outs];
    let (mut main, mut pos, mut latency, mut latencies) = (Vec::new(), 0usize, 0usize, Vec::new());
    let (mut changes, mut bounds, mut allocs) = (Vec::new(), Vec::new(), Vec::new());
    while main.len() < (LEN + latency + 2 * D).max(min_frames) {
        mix.input_aligned = aligned(pos / BLOCK);
        mix.input = if duplex {
            (0..ins)
                .map(|c| (0..BLOCK).map(|i| (pos + i).checked_sub(delay).and_then(|k| device[cable(c)?].get(k)).copied().unwrap_or(0.0)).collect())
                .collect()
        } else {
            Vec::new()
        };
        let (_, allocations) = measure(|| mix.render_active(pos as i64, BLOCK, &mut out));
        if min_frames == 0 {
            assert_eq!(allocations, AllocStats::default(), "hardware rendering allocates and frees nothing");
        }
        allocs.push(allocations);
        latency = mix.latency;
        latencies.push(latency);
        changes.push(mix.heard_block().changed);
        bounds.push(mix.heard_block().s);
        main.extend_from_slice(&out[0]);
        for c in &mut device {
            c.extend(std::iter::repeat_n(0.0, BLOCK));
        }
        for (k, &d) in dest.iter().enumerate() {
            for i in 0..BLOCK {
                device[usize::from(d)][pos + i] += out[main_w + k][i];
            }
        }
        pos += BLOCK;
    }
    assert_eq!(mix.status().capacity_exceeded, 0, "the plan's delay lines hold the round trip");
    Rendered { main, latency, latencies, sent: device.swap_remove(sent), changes, bounds, allocs }
}

fn hits(x: &[f32]) -> Vec<usize> {
    x.iter().enumerate().filter(|(_, v)| v.abs() > 1e-3).map(|(i, _)| i).collect()
}

fn dry_baseline() -> (f32, usize) {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let r = render(&s, &io(None), false, 0);
    let h = hits(&r.main);
    (r.main[h[0]], h[0])
}

#[test]
fn the_insert_delays_the_strip_by_the_round_trip_and_sends_the_signal_out() {
    let (level, at) = dry_baseline();
    assert_eq!(at, AT);
    let mut s = session();
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!(r.latency, D, "the insert reports the measured round trip");
    assert_eq!(hits(&r.main), [AT + D], "the strip output is its input delayed by the round trip");
    assert_eq!(r.main[AT + D], level, "and nothing else changed: unity through the send and the return");
    assert_eq!(hits(&r.sent), [AT], "the signal left on the send path at its own time");
    assert_eq!(r.sent[AT], 0.5);
}

#[test]
fn compensation_lines_the_insert_up_with_a_parallel_dry_track() {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!(hits(&r.main), [AT + D], "both tracks land on the same sample");
    // The two sum: a dry track alone would be half as loud.
    let (level, _) = dry_baseline();
    assert!((r.main[AT + D] - 2.0 * level).abs() < 1e-6);
    // Compensation off: no alignment and no latency reported.
    s.edit.delay_compensation = false;
    let off = render(&s, &io(Some(D)), true, D);
    assert_eq!(hits(&off.main), [AT, AT + D]);
}

/// #709 (ADR 0015, Amendment 2026-11-16 on the converter term, rules 5 and 6): the device rate a
/// figure was measured at is provenance for the "measure again at this rate" hint only. With no
/// term in force, a figure stored without a device rate, one measured at the session's rate and one
/// measured with the device at another rate are all used as stored: the plan reports the same
/// latency and renders the same output, bit for bit, as the figure from before the field existed.
#[test]
fn the_device_rate_of_a_figure_changes_neither_its_latency_nor_the_output() {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let base = render(&s, &io(Some(D)), true, D);
    assert_eq!((base.latency, hits(&base.main)), (D, vec![AT + D]), "the figure without a device rate aligns as measured");
    for device_rate in [SR, 44_100, 96_000] {
        let mut map = io(None);
        map.set_hardware_latency(HardwareLatency { device_rate, ..io(Some(D)).hardware_latency[0].clone() });
        let r = render(&s, &map, true, D);
        assert_eq!(r.latency, D, "device rate {device_rate}: not adjusted");
        let first = r.main.iter().zip(&base.main).position(|(a, b)| a.to_bits() != b.to_bits());
        assert_eq!(first, None, "device rate {device_rate}: first differing frame");
        let report = hardware_report(&s, &map, 4, 4, true, SR);
        assert_eq!((report[0].state.clone(), report[0].latency), (HardwareState::Ready, Some(D as u32)));
    }
}

/// #709 (ADR 0015, Amendment 2026-11-16, rule 5 and the acceptance list): a figure with term
/// provenance (measured at 48 kHz on a 44.1 kHz device: the total 700 with the term 34, normalized
/// 666) is used with the running term (0 on a 48 kHz device) in exactly the blocks whose live input
/// was aligned with the term in force, and as measured in every other block: a latency and its
/// alignment are adopted together. A loop of 666 frames lines up with the dry track while aligned.
#[test]
fn a_term_figure_is_used_in_exactly_the_aligned_blocks_and_the_measured_total_elsewhere() {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let mut map = io(None);
    let normalized = D as u32 - transit_model::converter_term(SR, 44_100);
    assert_eq!(normalized, 666);
    map.set_hardware_latency(HardwareLatency { device_rate: 44_100, normalized_frames: Some(normalized), ..io(Some(D)).hardware_latency[0].clone() });
    map.device_rate = Some(SR);
    let aligned = render_full(&s, &map, (true, &|_| true), 666, 2, Some, false);
    assert_eq!((aligned.latency, hits(&aligned.main)), (666, vec![AT + 666]), "the term figure, lined up");
    let measured = render_full(&s, &map, (true, &|_| false), D, 2, Some, false);
    assert_eq!((measured.latency, hits(&measured.main)), (D, vec![AT + D]), "not aligned: the measured total");
    // Changing every few blocks: each block's compensation follows that block's input.
    let mixed = render_full(&s, &map, (true, &|b| b % 5 < 2), 666, 2, Some, false);
    for (b, l) in mixed.latencies.iter().enumerate() {
        assert_eq!(*l, if b % 5 < 2 { 666 } else { D }, "block {b}");
    }
    let report = hardware_report(&s, &map, 4, 4, true, SR);
    assert_eq!((report[0].latency, report[0].aligned_latency), (Some(D as u32), Some(666)));
    // A figure without term provenance never gains the term, aligned or not.
    let mut plain = io(Some(D));
    plain.device_rate = Some(44_100);
    let r = render_full(&s, &plain, (true, &|_| true), D, 2, Some, false);
    assert_eq!((r.latency, hits(&r.main)), (D, vec![AT + D]));
}

/// `a_hardware_latency_switch_opens_an_interval` (ADR 0072 definition 4 (c)), the mix's part: a
/// hardware insert whose measured and term figures differ (700 and 666), playing with live input;
/// the input's alignment switching on (block 12) and off again (block 24, an alignment loss) moves
/// the round trip with no plan and no plug-in report, and each switch block is a change, while the
/// steady blocks before them are not. (Half speed and the return to speed 1 reach the mix as the same
/// alignment flag.) Negative control: the slot's figure read without the block's input state
/// (`round_trip(false)` in `slot_latency` and `run_slot`) reports both switch blocks unchanged.
#[test]
fn a_hardware_latency_switch_opens_an_interval() {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let mut map = io(None);
    let normalized = D as u32 - transit_model::converter_term(SR, 44_100);
    map.set_hardware_latency(HardwareLatency { device_rate: 44_100, normalized_frames: Some(normalized), ..io(Some(D)).hardware_latency[0].clone() });
    map.device_rate = Some(SR);
    let r = render_full(&s, &map, (true, &|b| (12..24).contains(&b)), D, 2, Some, false);
    assert_eq!((r.latencies[11], r.latencies[12], r.latencies[24]), (D, 666, D));
    assert!(!r.changes[0], "a stream's first block seeds (ADR 0072 rule 2.3)");
    for (b, want) in [(10, false), (11, false), (12, true), (22, false), (23, false), (24, true)] {
        assert_eq!(r.changes[b], want, "block {b}");
    }
}

#[test]
fn an_unmeasured_insert_reports_nothing_and_the_strip_is_late() {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let r = render(&s, &io(None), true, D);
    assert_eq!(r.latency, 0);
    assert_eq!(hits(&r.main), [AT, AT + D], "uncompensated: the outboard track is late by the round trip");
    let report = hardware_report(&s, &io(None), 4, 4, true, SR);
    assert_eq!(report.len(), 1);
    assert_eq!((report[0].state.clone(), report[0].latency), (HardwareState::Unmeasured, None));
    let report = hardware_report(&s, &io(Some(D)), 4, 4, true, SR);
    assert_eq!((report[0].state.clone(), report[0].latency), (HardwareState::Ready, Some(D as u32)));
}

#[test]
fn without_a_capture_stream_the_insert_passes_the_signal_through_dry() {
    let mut s = session();
    impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let r = render(&s, &io(Some(D)), false, 0);
    assert_eq!(r.latency, 0, "an inactive insert adds no latency");
    assert_eq!(hits(&r.main), [AT]);
    assert!(hits(&r.sent).is_empty(), "nothing is sent while the insert is inactive");
    let report = hardware_report(&s, &io(Some(D)), 4, 0, false, SR);
    assert_eq!(report[0].state, HardwareState::NoInput);
}

#[test]
fn bypass_and_missing_paths_pass_the_signal_through_dry() {
    let mut s = session();
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = true;
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!((hits(&r.main), r.latency), (vec![AT], 0));
    assert!(hits(&r.sent).is_empty());
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware("Nowhere", RET));
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!(hits(&r.main), [AT]);
    assert_eq!(unresolved_routes(&s, &io(None), 4), ["Nowhere"]);
    assert_eq!(hardware_report(&s, &io(None), 4, 4, true, SR)[0].state, HardwareState::MissingSend);
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, "In 9"));
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!(hits(&r.main), [AT]);
    assert_eq!(hardware_report(&s, &io(None), 4, 4, true, SR)[0].state, HardwareState::MissingReturn);
}

#[test]
fn the_send_path_is_a_sink_of_the_plan() {
    let mut s = session();
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let p = plan_sinks(&s, &io(None), 4);
    assert_eq!(p.sinks.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), [SEND]);
    assert_eq!(p.destinations(), [2, 3]);
}

#[test]
fn a_disabled_insert_passes_the_signal_through_dry_claims_no_sink_and_reports_why() {
    let mut s = session();
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().hardware.as_mut().unwrap().disabled = Some("send path in use by Other".into());
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!((hits(&r.main), r.latency), (vec![AT], 0), "dry, no latency");
    assert!(hits(&r.sent).is_empty(), "nothing is sent");
    assert!(plan_sinks(&s, &io(None), 4).sinks.is_empty(), "a disabled insert's send path is no sink");
    let report = hardware_report(&s, &io(Some(D)), 4, 4, true, SR);
    assert_eq!((report[0].state.clone(), report[0].latency), (HardwareState::Disabled("send path in use by Other".into()), None));
}

/// The TASCAM Model 12 over native ASIO opens 12 inputs and 10 outputs: an insert on its last pairs
/// ("Out 9-10" cabled back to "In 11-12") sends on device channels 8 and 9, returns on 10 and 11,
/// and is compensated like one on the first channels.
#[test]
fn an_insert_on_the_last_channels_of_a_12_in_10_out_device_sends_and_returns_there() {
    let mut io = IoMap::for_device("ASIO", "Model Mixer ASIO Driver", 12, 10);
    io.set_hardware_latency(HardwareLatency {
        send: "Out 9-10".into(),
        ret: "In 11-12".into(),
        round_trip_frames: D as u32,
        rate: SR,
        measured_at: 1,
        input_device: String::new(),
        input_ports: Vec::new(),
        device_rate: 0,
        normalized_frames: None,
    });
    let mut s = session();
    let dry = impulse_track(&mut s, "Dry");
    let t = impulse_track(&mut s, "Outboard");
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::hardware("Out 9-10", "In 11-12"));
    let cable = |input: usize| (input >= 10).then(|| input - 2);
    let r = render_on(&s, &io, true, D, 8, cable);
    assert_eq!(r.latency, D, "the measured round trip is reported");
    assert_eq!(hits(&r.main), [AT + D], "the dry track is compensated to the outboard one");
    assert_eq!(hits(&r.sent), [AT], "the signal left on output 9");
    assert_eq!(plan_sinks(&s, &io, 10).destinations(), [8, 9]);
    let report = hardware_report(&s, &io, 10, 12, true, SR);
    assert_eq!((report[0].state.clone(), report[0].latency), (HardwareState::Ready, Some(D as u32)));
    // A stem on the last pair leaves on the same channels (ADR 0015 output paths).
    s.track_mut(t).unwrap().mixer.inserts[0] = None;
    s.track_mut(dry).unwrap().mixer.output = transit_model::Route::Hardware("Out 9-10".into());
    assert_eq!(plan_sinks(&s, &io, 10).destinations(), [8, 9]);
}

/// Master hardware uses the same fake duplex cable as the ordinary-track regressions above.
#[test]
fn master_hardware_sends_returns_and_counts_in_shared_latency_without_editing_the_session() {
    let mut s = session();
    impulse_track(&mut s, "Main source");
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master"));
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let before = s.to_json().unwrap();
    let r = render(&s, &io(Some(D)), true, D);
    assert_eq!(hits(&r.sent), [AT], "the master's hardware send leaves at Main's arrival");
    assert_eq!(hits(&r.main), [AT + D], "Main is the actual hardware return");
    assert_eq!(r.main[AT + D], r.sent[AT], "unity round trip");
    assert_eq!(r.latency, D, "M includes the master hardware round trip");
    let report = hardware_report(&s, &io(Some(D)), 4, 4, true, SR);
    assert_eq!(report.len(), 1);
    assert_eq!((report[0].track, report[0].state.clone(), report[0].latency), (master, HardwareState::Ready, Some(D as u32)));
    assert_eq!(s.to_json().unwrap(), before);
    let loaded = Session::from_json(&before).unwrap();
    assert_eq!(loaded.to_json().unwrap(), before, "the complete saved session survives load unchanged");

    // A direct output skips the master but waits for its round trip: proves the M term in L.
    let direct = impulse_track(&mut s, "Direct");
    s.track_mut(direct).unwrap().mixer.output = transit_model::Route::Hardware("Out 5-6".into());
    let mut map = IoMap::for_device("test", "fake duplex", 4, 6);
    map.hardware_latency = io(Some(D)).hardware_latency;
    let direct = render_on(&s, &map, true, D, 4, Some);
    assert_eq!(hits(&direct.sent), [AT + D]);
    assert_eq!(hits(&direct.main), [AT + D]);
    assert_eq!(direct.latency, D);
}

#[test]
fn master_hardware_missing_paths_and_no_input_are_reported_and_dry() {
    let mut s = session();
    impulse_track(&mut s, "Source");
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    for (send, ret, duplex, state) in [
        ("Nowhere", RET, true, HardwareState::MissingSend),
        (SEND, "In 9", true, HardwareState::MissingReturn),
        (SEND, RET, false, HardwareState::NoInput),
    ] {
        s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::hardware(send, ret));
        let report = hardware_report(&s, &io(Some(D)), 4, 4, duplex, SR);
        assert_eq!(report.len(), 1, "master hardware has a report even when unavailable");
        assert_eq!(report[0].state, state);
        let r = render(&s, &io(Some(D)), duplex, D);
        assert_eq!((hits(&r.main), r.latency), (vec![AT], 0));
        assert!(hits(&r.sent).is_empty());
        if send == "Nowhere" {
            assert_eq!(unresolved_routes(&s, &io(Some(D)), 4), ["Nowhere"]);
        }
    }
}

#[test]
fn master_hardware_is_dry_in_offline_deliverables() {
    let mut s = session();
    impulse_track(&mut s, "Source");
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let map = io(Some(D));
    assert_eq!(hits(&render(&s, &map, true, D).main), [AT + D], "first establish a working live loop");
    let mut offline = transit_mix::RangeRender::try_new_paths(&s, transit_time::Range { start: 0, end: LEN as i64 }, BLOCK, &map).unwrap();
    let (mut main, mut sent) = (Vec::new(), Vec::new());
    while let Some((out, n)) = offline.next_block() {
        main.extend_from_slice(&out[0][..n]);
        sent.extend_from_slice(&out[2][..n]);
    }
    assert_eq!(hits(&main), [AT]);
    assert!(hits(&sent).is_empty());
}

#[test]
fn low_latency_preserves_actual_master_hardware_send_and_return() {
    let mut s = session();
    impulse_track(&mut s, "Input");
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let mut software = Insert::new("compressor");
    software.params.insert("lookahead".into(), 4.0);
    s.track_mut(master).unwrap().mixer.inserts[1] = Some(software);
    let io = io(Some(D));
    let on = render_on_mode(&s, &io, true, D, 2, Some, true);
    assert_eq!(hits(&on.main), [AT + D]);
    assert_eq!(hits(&on.sent), [AT]);
    assert_eq!(on.latency, D);
    let off = render_on_mode(&s, &io, true, D, 2, Some, false);
    assert_eq!(hits(&off.main), [AT + D + 192]);
    assert_eq!(off.latency, D + 192);
}

/// ADR 0072 (the failure the builder feared most): a session whose terms are counted at more than
/// one site (align, the strip's own sum, the aux and master notes) never settles if any figure
/// differs between them. A representative session, played with live input and no edit: a hardware
/// insert, an External Instrument, latent built-in inserts, a keyed insert (key from another
/// track), a send into a bus read by an aux with a latent insert, and a frozen track. After the
/// first blocks no block is a change, for longer than the interval `W` of the last change plus a
/// margin, so the record becomes exact and stays exact. Negative control: `KeyBank::align`
/// counting a plug-in's figure plus one (a site that disagrees) makes every block a change.
#[test]
fn a_representative_session_settles_and_stays_exact() {
    let mut s = session();
    let dry = impulse_track(&mut s, "Dry");
    let outboard = impulse_track(&mut s, "Outboard");
    s.track_mut(outboard).unwrap().mixer.inserts[0] = Some(Insert::hardware(SEND, RET));
    let latent = impulse_track(&mut s, "Latent");
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let lookahead = || {
        let mut c = Insert::new("compressor");
        c.params.insert("lookahead".into(), 5.0);
        c
    };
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
    let r = render_for(&s, &io(Some(D)), (true, &|_| false), D, (2, Some), false, 400 * BLOCK);
    assert!(r.latency >= D, "the hardware insert's round trip is in A ({})", r.latency);
    let last = r.changes.iter().rposition(|c| *c).unwrap_or(0);
    assert!(last < 8, "the table settles in the first blocks; the last change was block {last}: {:?}", &r.changes[..last.min(40) + 1]);
    let s_old = last.checked_sub(1).map_or(0, |i| r.bounds[i]);
    let w = 2 * (s_old + r.bounds[last]) + transit_mix::EDGE_CROSSFADE + 2 * BLOCK;
    let quiet = last * BLOCK + w;
    let blocks = r.changes.len();
    assert!(blocks * BLOCK > quiet + 20 * BLOCK, "rendered past the interval ({quiet}) with a margin: {} frames", blocks * BLOCK);
    // Allocation is not this test's subject: this session's render allocates (274 allocations in
    // its first block, and 1,520 bytes every 63 blocks with the External Instrument in it), which no
    // element alone shows in its first block; reported apart from ADR 0072 (see the result note).
}
