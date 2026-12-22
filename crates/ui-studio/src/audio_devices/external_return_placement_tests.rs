//! The External Instrument case the maintainer recorded by hand (2026-12-16, preview ff4a6d26;
//! coordination/owed-073-external-instrument-case.md), and ADR 0073's amendment of 2026-12-16 that
//! answers it: an External Instrument's return recorded on an audio track is placed by the
//! instrument's latency `C`, less the interface round trip `T` today's position already removes:
//! `s = max(0, C − T)`.
//!
//! The rig is the scripted native ASIO driver (48 kHz, 256-frame blocks, paired). The synth is
//! modeled by its definition of C (ADR 0020 decision 2, `transit_playback::external_probe`): a note
//! sent at render frame R sounds on the return in the live input block the plan reads while
//! rendering R + C. A pass with a zero-latency instrument whose onset is captured at device frame
//! G shows where render frame G − T lands (today's position removes `T`); the note of a pass whose
//! instrument has latency C is captured at G + C and must land on render frame G: the zero pass's
//! onset plus `T`, **exactly** (sample for sample, as ADR 0073's
//! `a_heard_take_played_to_the_presented_beat_lands_on_it` expects its sample).
//!
//! Two clocks: no validated device clock (the latch falls back to the duplex ordinal: `T` = 0),
//! and a validated one whose stamps present the output 2 ms after the callback and capture the
//! input 1 ms before it: `T` = 3 ms = 144 frames.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::path::PathBuf;
use transit_audio_backend as ab;
use transit_model::TrackId;

/// The maintainer's measured latency.
const LATENCY_MS: f32 = 22.8;
/// 22.8 ms at 48 kHz.
const C: i64 = 1_094;
/// The validated rig's round trip: output presented 2 ms after its callback, input captured 1 ms
/// before it.
const T_VALIDATED: i64 = 144;

/// Blocks before the Record press, and from the press to the block whose input carries the
/// zero-latency instrument's onset.
const IDLE: u32 = 30;
const BEFORE_ONSET: u32 = 12;
const T0: u64 = 1_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Clock {
    Degraded,
    Validated,
}

/// A measured figure stored for "Synth Out" returning on "In 1" (no manual latency), as the card's
/// Measure keeps it: 1,094 frames (22.8 ms), eight notes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Measured {
    /// At this rate and buffer, steady, its term provenance matching the alignment in force.
    Current,
    /// At another buffer (128 frames against the rig's 256): stale.
    Stale,
    /// At this rate and buffer, its term provenance the other one (another converter alignment).
    OtherAlignment,
    /// At this rate and buffer, kept through Keep although unsteady: the review's eight latencies
    /// (seven of 1,000 frames, one of 1,136), whose spread of 48.08 frames is stored rounded to 48.
    Unsteady,
}

/// The review's eight latencies: a spread above 1 ms at 48 kHz that rounds to exactly 1 ms.
const UNSTEADY: [u64; 8] = [1_000, 1_000, 1_000, 1_000, 1_000, 1_000, 1_000, 1_136];

/// What the card's Measure keeps of [`UNSTEADY`]: (stored spread, judged unsteady).
fn unsteady_kept() -> (u32, bool) {
    let summary = transit_playback::onset::summarize(&UNSTEADY).unwrap();
    let m = transit_playback::external_probe::Measured {
        frames: u32::try_from(C).unwrap(),
        spread: summary.std_dev,
        found: 8,
        sent: 8,
        latencies: UNSTEADY.to_vec(),
        backlog: None,
        term: false,
    };
    crate::external_measure::kept_spread(&m, 48_000)
}

/// The armed "Take"'s input.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Input {
    /// "In 1", picked explicitly.
    #[default]
    In1,
    /// Left as a new track has it: no route stored, shown "In 1" (or "In 1-2" when stereo).
    Default,
    /// The path or label named.
    Named(&'static str),
}

/// What a pass sets up besides the armed "Take" on "In 1".
#[derive(Clone, Copy, Default)]
struct Setup {
    /// The instrument on "Synth" is an External Instrument returning on "In 1" with this manual
    /// latency (None: "Synth" holds no External Instrument, so "In 1" is no return, unless one of
    /// the next two is set).
    manual_ms: Option<f32>,
    /// An External Instrument with no manual latency and this measurement stored.
    measured: Option<Measured>,
    /// An External Instrument with no manual latency and no measurement (no latency known).
    unmeasured: bool,
    /// Also arm an ordinary mono audio track "Other" on "In 2" (the onset is on both channels).
    other: bool,
    /// Record while already playing (a punch in on the fly) instead of from stop.
    punch: bool,
    /// The duplex input's capture and render run on callbacks of their own (native WASAPI's two
    /// loops): the strip's reader keeps a block of slack behind the newest capture block.
    independent: bool,
    /// The External Instrument's return as its command spells it (None: "In 1", the track's input).
    ret: Option<&'static str>,
    /// A second External Instrument "Synth 2" after "Synth" in track order, returning on the same
    /// input with this manual latency.
    second_ms: Option<f32>,
    /// The start is expected not to be placed: no clip is looked for (the onset reads 0).
    unplaced: bool,
    /// "Take"'s input.
    input: Input,
    /// "Take" is a mono track (else stereo).
    mono: bool,
}

/// Sets `take`'s input as `input` says (nothing for the default).
fn set_input(t: &mut T, take: TrackId, input: Input) {
    let name = match input {
        Input::In1 => "In 1",
        Input::Default => return,
        Input::Named(name) => name,
    };
    t.app.run("track.input", json!({"tracks": [take.0], "input": name})).unwrap();
}

fn new_track(t: &mut T, kind: &str, name: &str, format: Option<&str>) -> TrackId {
    let mut p = json!({"kind": kind, "name": name});
    if let Some(f) = format {
        p["format"] = json!(f);
    }
    TrackId(t.app.run("track.new", p).unwrap()["tracks"][0].as_u64().unwrap())
}

fn block_ns(block: u32) -> i64 {
    i64::from(block) * 256 * 1_000_000_000 / 48_000
}

fn stamp(clock: Clock, block: u32, output: bool) -> ab::Stamp {
    if clock == Clock::Degraded {
        return ab::Stamp::INVALID;
    }
    let callback = block_ns(block);
    let frame = if output { callback + 2_000_000 } else { callback - 1_000_000 };
    ab::Stamp {
        host_callback_ns: T0 + u64::try_from(callback).unwrap_or(0),
        backend_callback_ns: callback,
        backend_frame_ns: frame,
        quality: ab::Quality::BackendEstimate,
        offset_uncertainty_ns: None,
        discontinuity: false,
    }
}

/// What one pass left: Main's compensation while it recorded, where each armed track's onset
/// sits on the timeline (the clip's start plus the onset's file frame less the clip's source
/// offset), the take's placement as the plan carried it, and the status line.
struct Landing {
    compensation: u32,
    onset: i64,
    other: Option<i64>,
    status: String,
    /// The recording outcomes said as notices: (class id, track, reason).
    notices: Vec<(String, String, String)>,
    /// The lines the return's recognition and placement logged.
    log: Vec<String>,
}

fn onset_of(t: &T, folder: &std::path::Path, track: TrackId, tag: &str) -> i64 {
    let s = t.app.engine.session();
    let clips: Vec<_> = s.track(track).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).collect();
    let mut found = None;
    for c in clips {
        let transit_model::ClipContent::Audio { source, offset, .. } = &c.content else { continue };
        let path = PathBuf::from(&s.source(*source).unwrap().path);
        let path = if path.is_absolute() { path } else { folder.join(path) };
        let (_, buffer) = transit_audio_io::decode(&std::fs::read(&path).unwrap(), Some("wav")).unwrap();
        if let Some(at) = buffer.channels[0].iter().position(|x| x.abs() > 0.25) {
            let at = i64::try_from(at).unwrap();
            if at >= *offset && found.is_none() {
                found = Some(c.start + at - offset);
            }
        }
    }
    found.unwrap_or_else(|| {
        panic!(
            "the onset is in a clip: {tag}: status {:?}, clips {}",
            t.app.status.last_text(),
            s.track(track).unwrap().playlists.iter().map(|p| p.clips.len()).sum::<usize>()
        )
    })
}

/// The one recording notice a degraded-clock pass says of "Take": its start was estimated from the
/// audio device's timing (the observed start's Estimated outcome, said once per opened input).
fn start_estimated() -> Vec<(String, String, String)> {
    let class = transit_engine::recording_notice::START_ESTIMATED.id.0.to_string();
    vec![(class, "Take".to_string(), transit_engine::recording_notice::START_ESTIMATED_TEXT.to_string())]
}

/// One pass on `clock`: the return's onset captured at device frame `onset_frame`.
fn pass(tag: &str, clock: Clock, setup: Setup, onset_frame: u64) -> Landing {
    let host = (clock == Clock::Validated).then(|| {
        let c = transit_playback::device_clock::stepped::HostClock::new(T0);
        let installed = transit_playback::device_clock::stepped::install(&c);
        (c, installed)
    });
    let driver = if setup.independent { scarlett_driver().with_independent_callbacks() } else { scarlett_driver() };
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new(&format!("external-return-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let synth = new_track(&mut t, "instrument", "Synth", None);
    let ret = setup.ret.unwrap_or("In 1");
    if let Some(ms) = setup.manual_ms {
        t.app
            .run(
                "instrument.external",
                json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": ret, "manual_ms": ms}),
            )
            .unwrap();
    } else if setup.measured.is_some() || setup.unmeasured {
        t.app
            .run("instrument.external", json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": "In 1"}))
            .unwrap();
    }
    if let Some(ms) = setup.second_ms {
        let second = new_track(&mut t, "instrument", "Synth 2", None);
        let p = json!({"track": second.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 2, "return": "In 1", "manual_ms": ms});
        t.app.run("instrument.external", p).unwrap();
    }
    let take = new_track(&mut t, "audio", "Take", Some(if setup.mono { "mono" } else { "stereo" }));
    set_input(&mut t, take, setup.input);
    let mut armed = vec![take.0];
    let other = setup.other.then(|| {
        let o = new_track(&mut t, "audio", "Other", None);
        t.app.run("track.input", json!({"tracks": [o.0], "input": "In 2"})).unwrap();
        armed.push(o.0);
        o
    });
    t.app.run("mix.record_arm", json!({"tracks": armed, "value": true})).unwrap();
    let mut block = 0u32;
    let mut compensation = 0;
    let mut run = |t: &mut T, n: u32, compensation: &mut u32| {
        for _ in 0..n {
            if let Some((h, _)) = &host {
                h.set(T0 + u64::try_from(block_ns(block)).unwrap_or(0) + 1_000_000);
            }
            let first = u64::from(block) * 256;
            let mut data = [0.0f32; 512];
            if (first..first + 256).contains(&onset_frame) {
                let i = usize::try_from(onset_frame - first).unwrap();
                data[2 * i] = 0.5;
                data[2 * i + 1] = 0.5;
            }
            std::thread::scope(|s| {
                s.spawn(|| {
                    if clock == Clock::Validated {
                        transit_playback::Player::present_device_free_by_frame(Some(T0 + 2_000_000));
                    }
                    let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                    assert!(driver.pump_capture(256, stamp(clock, block, false), format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                    let mut out = [0.0f32; 512];
                    driver.pump_render(256, stamp(clock, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
                })
                .join()
                .unwrap();
            });
            block += 1;
            // A degraded clock's blocks carry invalid stamps: the rig keeps up with the input clock
            // worker by counting them (a validated one's wait below follows its maps instead).
            if clock == Clock::Degraded {
                super::placement_rig::keep_up_with_the_input_clock(t, u64::from(block));
            }
            if host.is_some() && block >= 24 {
                let frames = u64::from(block) * 256;
                let observed = |r: Option<transit_playback::device_clock::ClockReport>| {
                    r.and_then(|r| r.map).is_some_and(|m| *m.frame_range().end() >= frames + 4_800)
                };
                let (player, recorder) = (t.app.player.as_ref(), &mut t.app.recorder);
                transit_rt::testing::stall::until("the validated device clocks observe the block just pumped", || {
                    observed(player.and_then(transit_playback::Player::clock_report)) && recorder.as_mut().is_none_or(|r| observed(r.clock_report()))
                });
            }
            t.frames(1);
            *compensation = (*compensation).max(t.app.engine.path_latency.engine);
        }
    };
    if setup.punch {
        run(&mut t, IDLE - 6, &mut compensation);
        t.app.run("transport.play", json!({"from": 0})).unwrap();
        run(&mut t, 6, &mut compensation);
    } else {
        run(&mut t, IDLE, &mut compensation);
    }
    // A measurement stored for the open input just before the press, under the alignment then in
    // force, as the card keeps one; the take reads it at its preparation.
    if let Some(kind) = setup.measured {
        let alignment = t.app.player.as_ref().unwrap().input_alignment();
        let running_rate = t.app.player.as_ref().map(transit_playback::Player::running_device_rate);
        let current = transit_model::hint_alignment(alignment, 48_000, running_rate) == transit_model::Alignment::Valid;
        // The key's buffer is the one the open device reports (0 when it does not say one).
        let running = t.app.engine.io_map().buffer.unwrap_or(0);
        assert_ne!(running, 128, "the stale figure's buffer differs from the rig's");
        let m = transit_model::ExternalLatency {
            port_id: String::new(),
            port_name: "Synth Out".into(),
            ret: "In 1".into(),
            rate: 48_000,
            buffer: if kind == Measured::Stale { 128 } else { running },
            frames: u32::try_from(C).unwrap(),
            spread_frames: if kind == Measured::Unsteady { unsteady_kept().0 } else { 10 },
            notes: 8,
            measured_at: 1,
            input_device: String::new(),
            input_ports: Vec::new(),
            device_rate: 48_000,
            normalized_frames: (current != (kind == Measured::OtherAlignment)).then_some(u32::try_from(C).unwrap()),
            unsteady: kind == Measured::Unsteady && unsteady_kept().1,
        };
        assert!(t.app.engine.store_external_latency(m), "the measurement is stored for the open input");
    }
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, 40, &mut compensation);
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, &mut compensation);
    if !setup.unplaced {
        super::placement_rig::assert_starts_placed(&t, tag);
    }
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name));
    let onset = if setup.unplaced { 0 } else { onset_of(&t, &folder, take, tag) };
    let other = other.map(|o| onset_of(&t, &folder, o, tag));
    let notices = t
        .app
        .engine
        .notices()
        .events()
        .filter(|e| transit_engine::recording_notice::is_recording(e))
        .map(|e| {
            let subject = match &e.subject {
                transit_engine::notice::Subject::Track { name, .. } => name.clone(),
                other => format!("{other:?}"),
            };
            (e.class.id.0.to_string(), subject, e.reason.clone())
        })
        .collect();
    Landing { compensation, onset, other, status: t.app.status.last_text(), notices, log: t.app.external_return_log.clone() }
}

fn onset_frame() -> u64 {
    u64::from(IDLE + BEFORE_ONSET) * 256 + 100
}

/// The maintainer's setup with no validated clock (`T` = 0): the onset of a 22.8 ms External
/// Instrument's return, recorded on an audio track, lands on the note, where a zero-latency
/// instrument's onset for the same note lands. Negative control: `s` = 0 (the base) gives 1,094
/// frames late.
#[test]
fn an_external_instruments_return_recorded_on_an_audio_track_lands_on_the_note() {
    let mut ext = transit_model::Insert::external("In 1");
    ext.external.as_mut().unwrap().manual_ms = Some(LATENCY_MS);
    assert_eq!(i64::from(ext.external.as_ref().unwrap().manual_frames(48_000).unwrap()), C, "22.8 ms at 48 kHz");
    let g = onset_frame();
    let zero = pass("zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let his = pass("his", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), ..Setup::default() }, g + C as u64);
    assert_eq!(zero.compensation, 0, "a zero-latency instrument adds no compensation");
    assert_eq!(i64::from(his.compensation), C, "the mix delays every other path by C, as on his build");
    assert_eq!(his.onset, zero.onset, "the return's onset lands on the note (C = {C}: {} late)", his.onset - zero.onset);
}

/// With a validated clock (`T` = 144): `C` above `T` lands on the note (`s = C − T`); `C` equal to
/// `T` lands on it as today (`s` = 0); `C` below `T` (1 ms, 48 frames) is placed as today, at its
/// mapped capture position, never later (the floor; the gap `T − C` early is the amendment's
/// accepted one). Negative controls: `s = C` (the round trip removed twice) lands the first case
/// `T` early; the unfloored `C − T` lands the third `T − C` later than its capture position.
#[test]
fn an_external_return_with_a_round_trip_lands_on_the_note_and_never_after_its_capture() {
    let g = onset_frame();
    let zero = pass("v-zero", Clock::Validated, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let note = zero.onset + T_VALIDATED;
    let above = pass("v-above", Clock::Validated, Setup { manual_ms: Some(LATENCY_MS), ..Setup::default() }, g + C as u64);
    assert_eq!(above.onset, note, "C above T: on the note ({} off)", above.onset - note);
    let equal = pass("v-equal", Clock::Validated, Setup { manual_ms: Some(3.0), ..Setup::default() }, g + T_VALIDATED as u64);
    assert_eq!(equal.onset, note, "C equal to T: on the note, as today ({} off)", equal.onset - note);
    let below = pass("v-below", Clock::Validated, Setup { manual_ms: Some(1.0), ..Setup::default() }, g + 48);
    assert_eq!(below.onset, zero.onset + 48, "C below T: at its mapped capture position, as today");
}

/// The strip's reader of an input whose capture and render run on callbacks of their own keeps
/// one 256-frame block of slack behind the newest capture block's beginning (the monitor ring's
/// unpaired alignment), so the frame it reads at the latch is a block earlier than the duplex
/// ordinal: `T` is the validated stamps' round trip plus that block. The note is where the strip
/// reads the zero-latency onset: the zero pass's onset plus that `T`. On validated stamps: such a
/// device publishes no duplex ordinal, so without its own timing its start is not placed (the
/// observed start). Negative control: `T` taken to the newest capture block's beginning (the
/// ordinal) lands the take one block early.
#[test]
fn a_return_through_independent_capture_and_render_callbacks_lands_on_the_note() {
    const SLACK: i64 = 256;
    let g = onset_frame();
    let setup = |ms: f32| Setup { manual_ms: Some(ms), independent: true, ..Setup::default() };
    let zero = pass("i-zero", Clock::Validated, setup(0.0), g);
    let his = pass("i-his", Clock::Validated, setup(LATENCY_MS), g + C as u64);
    let t = T_VALIDATED + SLACK;
    assert_eq!(his.onset, zero.onset + t, "on the note the strip plays ({} off): {} {:?}", his.onset - zero.onset - t, his.status, his.notices);
    assert!(his.status.contains("Timing estimated on Take: placed by Synth's latency set by hand"), "{}", his.status);
    assert!(!his.status.contains("round trip estimated"), "the reader's position was known: {}", his.status);
}

/// An Unplaced start (the observed start's refusal: independent callbacks publish no duplex ordinal,
/// and degraded stamps give no timing of their own): the return is neither shifted nor said to be;
/// no clip is placed, so nothing about its latency, its round trip or its device is claimed.
#[test]
fn an_unplaced_return_start_claims_no_shift() {
    let setup = Setup { manual_ms: Some(LATENCY_MS), independent: true, unplaced: true, ..Setup::default() };
    let l = pass("i-unplaced", Clock::Degraded, setup, onset_frame() + C as u64);
    let status = l.status;
    assert!(!status.contains("Timing estimated") && !status.contains("latency"), "nothing claimed: {status}");
    let latency = transit_engine::recording_notice::LATENCY_NOT_APPLIED.id.0;
    assert!(!l.notices.iter().any(|n| n.0 == latency), "no latency notice: {:?} ({status})", l.notices);
}

/// Which takes: the same input recorded while "Synth" holds no External Instrument is an ordinary
/// take, placed as today (`C` late in this rig: no plug-in delay, so its HEARD shift `D_L` is 0);
/// in a mixed pass the ordinary track armed beside the return is not a return: unmonitored, it is
/// HEARD and moved back by `D_L`, the plan's compensation `A`, which here is the instrument's `C`
/// (the only latency in the session), so it lands on the note too, by its own rule. Negative
/// control: a shift applied to every armed take moves the ordinary one too.
#[test]
fn only_an_external_instruments_return_is_shifted_and_a_mixed_pass_keeps_the_ordinary_take() {
    let g = onset_frame();
    let zero = pass("w-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let plain = pass("w-plain", Clock::Degraded, Setup { manual_ms: None, ..Setup::default() }, g + C as u64);
    assert_eq!(plain.onset, zero.onset + C, "no External Instrument: an ordinary take, today's placement");
    let mixed = pass("w-mixed", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), other: true, ..Setup::default() }, g + C as u64);
    assert_eq!(mixed.onset, zero.onset, "the return lands on the note");
    assert_eq!(mixed.compensation, u32::try_from(C).unwrap(), "the plan's compensation A is the instrument's C");
    assert_eq!(mixed.other, Some(zero.onset), "the ordinary take beside it is HEARD: moved back by D_L = A = C");
}

/// What the automation refusal's seam said for "Take" through one punched pass in Write mode, and
/// what the pass wrote (see [`refusal_pass`]).
struct Refusal {
    /// The seam's answer at each step from the Record press to Stop, consecutive repeats once.
    outlooks: Vec<transit_engine::shifted_writing::ShiftOutlook>,
    /// The notice-only lookback the seam gave at the press.
    lookback: transit_time::Samples,
    /// Volume points on "Take" at the press and at Stop.
    points: (usize, usize),
    /// Every status text said during the pass.
    said: Vec<String>,
    /// The refusal's events in the notice log after Stop.
    unavailable: usize,
}

/// A punch in on the fly on "Take" (stereo on "In 1", or `take` as (format, input)) in Write mode,
/// its fader ridden through the pass; with `manual_ms`, "Synth" is an External Instrument returning
/// on `ret` with that latency, else "In 1" is no return. With `resume`, a take-safe locate halfway
/// through resumes the pass.
fn refusal_pass(tag: &str, manual_ms: Option<f32>, resume: bool, ret: &str) -> Refusal {
    refusal_pass_on(tag, manual_ms, resume, ret, ("stereo", Input::In1), None)
}

/// [`refusal_pass`] on `take`, with "Take"'s recording timing set to `placement` when given.
fn refusal_pass_on(tag: &str, manual_ms: Option<f32>, resume: bool, ret: &str, take: (&str, Input), placement: Option<&str>) -> Refusal {
    use transit_engine::shifted_writing::ShiftOutlook;
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new(&format!("external-return-refusal-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let synth = new_track(&mut t, "instrument", "Synth", None);
    if let Some(ms) = manual_ms {
        let p = json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": ret, "manual_ms": ms});
        t.app.run("instrument.external", p).unwrap();
    }
    let (format, input) = take;
    let take = new_track(&mut t, "audio", "Take", Some(format));
    set_input(&mut t, take, input);
    if let Some(value) = placement {
        t.app.run("mix.placement", json!({"track": take.0, "value": value})).unwrap();
    }
    t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
    t.app.set_automation_mode(take, transit_model::AutomationMode::Write).unwrap();
    let mut gain = -12.0f32;
    let mut block = 0u64;
    let mut run = |t: &mut T, n: u32, ride: bool, gain: &mut f32| {
        for _ in 0..n {
            // On a thread of its own, as a driver calls: a callback marks its thread as an audio
            // thread, whose panics the engine's hook keeps quiet, so pumped on the test's own
            // thread a failing assertion would fail without its message.
            std::thread::scope(|s| {
                s.spawn(|| {
                    let data = [0.0f32; 512];
                    let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                    assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                    let mut out = [0.0f32; 512];
                    driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
                })
                .join()
                .unwrap();
            });
            block += 1;
            super::placement_rig::keep_up_with_the_input_clock(t, block);
            if ride {
                *gain -= 0.5;
                t.app.set_value_merged(crate::fine::Target::Fader(take), *gain, None).unwrap();
            }
            t.frames(1);
        }
    };
    run(&mut t, IDLE - 6, false, &mut gain);
    t.app.run("transport.play", json!({"from": 0})).unwrap();
    run(&mut t, 6, true, &mut gain);
    let points = |t: &T| t.app.engine.session().track(take).unwrap().lane(&transit_model::AutoParam::Volume).map_or(0, |l| l.points.len());
    let before = points(&t);
    t.app.run("transport.record", json!({})).unwrap();
    let lookback = t.app.shifted_take(take).press_lead;
    let mut outlooks: Vec<ShiftOutlook> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    for i in 0..40 {
        if resume && i == 20 {
            // The first pass latched before the resume (its placement is made by the device clock's
            // service thread, which an observed start may let wait for the input's timing): waited
            // for, so the resumed pass's own "may be shifted" is seen apart from the first's.
            transit_rt::testing::stall::until("the first pass's latch placement is made", || {
                t.frames(1);
                t.app.take_plan.is_none() || t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some())
            });
            super::placement_rig::assert_starts_placed(&t, tag);
            assert!(
                t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some()),
                "{tag}: the first pass ended before its latch placement was made, with no refusal said"
            );
            t.frames(1);
            let now = t.app.shifted_take(take).outlook;
            if outlooks.last() != Some(&now) {
                outlooks.push(now);
            }
            t.app.run("transport.locate", json!({"at": 96_000})).unwrap();
        }
        let now = t.app.shifted_take(take).outlook;
        if outlooks.last() != Some(&now) {
            outlooks.push(now);
        }
        let text = t.app.status.last_text();
        if !text.is_empty() && said.last() != Some(&text) {
            said.push(text);
        }
        run(&mut t, 1, true, &mut gain);
    }
    // The input's placement at the latch (which gives `T`) is made by the device clock's service
    // thread: host frames only until it is, then the seam's last answer, so the outcome never
    // depends on that thread's timing.
    if manual_ms.is_some() {
        transit_rt::testing::stall::until("the latch's input placement is made", || {
            t.frames(1);
            t.app.take_plan.is_none() || t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some())
        });
        super::placement_rig::assert_starts_placed(&t, tag);
        assert!(
            t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some()),
            "{tag}: the pass ended before its latch placement was made, with no refusal said"
        );
        t.frames(1);
        let now = t.app.shifted_take(take).outlook;
        if outlooks.last() != Some(&now) {
            outlooks.push(now);
        }
    }
    let after = points(&t);
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, false, &mut gain);
    super::placement_rig::assert_starts_placed(&t, tag);
    let unavailable = t.app.engine.notices().events().filter(|e| e.class.id == transit_engine::shifted_writing::UNAVAILABLE.id).count();
    Refusal { outlooks, lookback, points: (before, after), said, unavailable }
}

/// The automation refusal (ADR 0073 refusal amendment; the maintainer's ruling of 2026-12-14) is
/// active for the take activation shifts: a take recording an External Instrument's return reports
/// "may be shifted" from its press (before `T` is known), then its latched shift; the notice-only
/// lookback is the instrument's `C`; the Write-mode ride writes nothing on it during the take and
/// the notice names the track; a resumed pass (a take-safe locate) reports "may be shifted" again
/// from its own preparation. Negative control: the same pass on an input no External Instrument
/// returns on, recorded As monitored, is known unshifted, and Write writes. On Auto that take is
/// HEARD (unmonitored), but the plan the Record starts with holds no delay (no plug-in in this rig):
/// it is known unshifted from the press and its latch takes `D_L` = 0, so it stays so.
#[test]
fn a_return_take_refuses_automation_writing_from_the_press_and_a_resumed_pass_too() {
    use transit_engine::shifted_writing::ShiftOutlook::{KnownZero, Latched, Possible};
    let ret = refusal_pass("ret", Some(LATENCY_MS), false, "In 1");
    assert_eq!(ret.outlooks.first(), Some(&Possible), "may be shifted from the press: {:?}", ret.outlooks);
    assert_eq!(ret.outlooks.last(), Some(&Latched(C)), "then the latched shift (T = 0): {:?}", ret.outlooks);
    assert!(!ret.outlooks.contains(&KnownZero), "never unrestricted during the take: {:?}", ret.outlooks);
    assert_eq!(ret.lookback, C, "the notice-only lookback is the instrument's C");
    assert_eq!(ret.points.1, ret.points.0, "nothing written on the return's track during the take");
    let notice = "Automation writing is unavailable on Take during latency-compensated recording.";
    assert!(ret.said.iter().any(|s| s.starts_with(notice)), "the refusal is said, naming the track: {:?}", ret.said);
    assert_eq!(ret.unavailable, 1, "one notice event for the track and pass");
    let resumed = refusal_pass("resumed", Some(LATENCY_MS), true, "In 1");
    let possible = resumed.outlooks.iter().filter(|o| **o == Possible).count();
    assert_eq!(possible, 2, "the resumed pass may be shifted from its own preparation: {:?}", resumed.outlooks);
    assert_eq!(resumed.outlooks.last(), Some(&Latched(C)), "and is latched again: {:?}", resumed.outlooks);
    assert_eq!(resumed.points.1, resumed.points.0, "nothing written across the resume");
    let heard = refusal_pass("plain-heard", None, false, "In 1");
    assert_eq!(heard.outlooks, vec![KnownZero], "an unmonitored take on Auto is HEARD, with no delay in the plan at the press and D_L = 0");
    assert_eq!(heard.lookback, 0, "no compensation at the press");
    let plain = refusal_pass_on("plain", None, false, "In 1", ("stereo", Input::In1), Some("monitored"));
    assert_eq!(plain.outlooks, vec![KnownZero], "a take As monitored is known unshifted");
    assert_eq!(plain.lookback, 0);
    assert!(plain.points.1 > plain.points.0, "Write writes beside an ordinary take ({:?})", plain.points);
    assert!(!plain.said.iter().any(|s| s.starts_with(notice)), "and nothing is refused: {:?}", plain.said);
    assert_eq!(plain.unavailable, 0);
}

/// In a session where nothing is shifted (no plug-in delay: the compensation is 0 when the pass is
/// prepared), an unmonitored take on Auto (HEARD) never costs the musician an automation Write run:
/// the seam answers it known unshifted from the press, the ride beside it is written and no refusal
/// is said. Negative control: the same take answering "may be shifted" until its latch ends the run
/// and says the refusal.
#[test]
fn a_heard_take_in_a_session_with_no_delay_keeps_its_write_run_and_says_nothing() {
    use transit_engine::shifted_writing::ShiftOutlook::KnownZero;
    let heard = refusal_pass("zero-delay-heard", None, false, "In 1");
    assert_eq!(heard.lookback, 0, "no compensation at the press");
    assert_eq!(heard.outlooks, vec![KnownZero], "nothing can shift the take: known unshifted from the press");
    assert!(heard.points.1 > heard.points.0, "Write writes beside it ({:?})", heard.points);
    let notice = "Automation writing is unavailable on Take";
    assert!(!heard.said.iter().any(|s| s.starts_with(notice)), "nothing is refused: {:?}", heard.said);
    assert_eq!(heard.unavailable, 0, "no refusal in the notice log");
}

/// A punch in on the fly: the return recorded from the press lands on the note too, its press
/// lead walked back by the same shift; a manual figure says its timing is estimated, naming the
/// track and the instrument. Negative control: the press lead walked back by 0 leaves the lead a
/// clip of its own, overlapping the take.
#[test]
fn a_punch_in_on_the_fly_lands_on_the_note_and_a_manual_figure_is_said_estimated() {
    let g = onset_frame();
    let zero = pass("p-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), punch: true, ..Setup::default() }, g);
    let his = pass("p-his", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), punch: true, ..Setup::default() }, g + C as u64);
    assert_eq!(his.onset, zero.onset, "the punched return lands on the note ({} off)", his.onset - zero.onset);
    assert!(his.status.contains("Timing estimated on Take: placed by Synth's latency set by hand"), "{}", his.status);
    assert!(!zero.status.contains("Timing estimated on Take"), "no claim without a shift: {}", zero.status);
}

/// The outcome fixtures (ADR 0073 amendment 2026-12-16, section 3), on the maintainer's setup with
/// a MEASURED figure (Measure on the card, 22.8 ms): a current measurement places the take on the
/// note and nothing is said; a stale one (measured at 128 frames, the rig runs 256) and one
/// measured under the other converter alignment place it on the note and say why its timing is
/// estimated, naming the track and the instrument; no latency known places it as today (`C` late
/// here, `s` = 0) and says nothing. Controls: the current figure says nothing where the stale and
/// the other-alignment ones do; the unmeasured pass sits exactly `C` after the measured ones.
#[test]
fn a_measured_return_lands_on_the_note_said_only_when_its_figure_is_not_current() {
    let g = onset_frame();
    let zero = pass("m-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let at = g + C as u64;
    let current = pass("m-current", Clock::Degraded, Setup { measured: Some(Measured::Current), ..Setup::default() }, at);
    assert_eq!(i64::from(current.compensation), C, "the mix counts the measured C");
    assert_eq!(current.onset, zero.onset, "a current measurement: on the note ({} off)", current.onset - zero.onset);
    assert!(!current.status.contains("Timing estimated"), "nothing said of a current measurement: {}", current.status);
    // The degraded clock's start is Estimated (main's observed start): its own notice, once, and
    // no notice of the return's.
    assert_eq!(current.notices, start_estimated(), "no recording notice of the return's");
    let stale = pass("m-stale", Clock::Degraded, Setup { measured: Some(Measured::Stale), ..Setup::default() }, at);
    assert_eq!(stale.onset, zero.onset, "a stale measurement places the take by it");
    assert!(stale.status.contains("Timing estimated on Take: placed by Synth's latency measured at 48 kHz / 128"), "{}", stale.status);
    assert_eq!(stale.notices, start_estimated(), "the estimate is the report's sentence, no notice of its own");
    let other = pass("m-other", Clock::Degraded, Setup { measured: Some(Measured::OtherAlignment), ..Setup::default() }, at);
    assert_eq!(other.onset, zero.onset, "measured under another alignment: placed by it");
    assert!(
        other.status.contains("Timing estimated on Take: placed by Synth's latency measured under another converter alignment"),
        "{}",
        other.status
    );
    let none = pass("m-none", Clock::Degraded, Setup { unmeasured: true, ..Setup::default() }, at);
    assert_eq!(none.compensation, 0, "no latency known: the mix counts none");
    assert_eq!(none.onset, zero.onset + C, "no latency known: today's placement, the capture position");
    assert!(!none.status.contains("Timing estimated") && !none.status.contains("latency"), "nothing claimed: {}", none.status);
    assert_eq!(none.notices, start_estimated(), "no recording notice of the return's");
}

/// A return named in another case than the track's input ("in 1" against "In 1": one path, as the
/// I/O map resolves both) is recognized: placed on the note, and automation writing on its track is
/// refused from the press. Negative control: recognition by spelling leaves it 1,094 late.
#[test]
fn a_return_spelled_in_another_case_is_recognized_shifted_and_its_automation_refused() {
    use transit_engine::shifted_writing::ShiftOutlook::{KnownZero, Possible};
    let g = onset_frame();
    let zero = pass("c-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let his = pass("c-his", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), ret: Some("in 1"), ..Setup::default() }, g + C as u64);
    assert_eq!(his.onset, zero.onset, "on the note ({} off)", his.onset - zero.onset);
    let refused = refusal_pass("c-refused", Some(LATENCY_MS), false, "in 1");
    assert_eq!(refused.outlooks.first(), Some(&Possible), "may be shifted from the press: {:?}", refused.outlooks);
    assert!(!refused.outlooks.contains(&KnownZero), "never unrestricted: {:?}", refused.outlooks);
    assert_eq!(refused.points.1, refused.points.0, "nothing written on the return's track");
}

/// A measurement kept through Keep because its notes were unsteady is placed by and said estimated
/// for that reason, though its stored spread (48.08 frames rounded to 48) reads exactly 1 ms.
/// Negative control: judging by the rounded spread says nothing.
#[test]
fn a_kept_unsteady_measurement_is_estimated_where_its_rounded_spread_reads_steady() {
    assert_eq!(unsteady_kept(), (48, true), "the review's spread rounds to 48 and needed Keep");
    let g = onset_frame();
    let zero = pass("u-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let kept = pass("u-kept", Clock::Degraded, Setup { measured: Some(Measured::Unsteady), ..Setup::default() }, g + C as u64);
    assert_eq!(kept.onset, zero.onset, "placed by it, on the note");
    assert!(kept.status.contains("Timing estimated on Take: placed by Synth's latency measured unsteady"), "{}", kept.status);
}

/// Two External Instruments returning on one input with different latencies: which one's MIDI plays
/// into the take is not known at the press, so the first by track order places it ("Synth", 22.8
/// ms) and its timing is said estimated, naming why. Control: alone, "Synth"'s figure says only
/// its own source.
#[test]
fn two_external_instruments_on_one_return_place_by_the_first_and_say_it_is_estimated() {
    let g = onset_frame();
    let zero = pass("two-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let two = pass("two", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), second_ms: Some(10.0), ..Setup::default() }, g + C as u64);
    assert_eq!(two.onset, zero.onset, "placed by the first instrument's latency ({} off)", two.onset - zero.onset);
    let said = "Timing estimated on Take: placed by Synth's latency set by hand (the first of 2 External Instruments returning on In 1)";
    assert!(two.status.contains(said), "{}", two.status);
}

/// The maintainer's session of 2026-12-18: a new mono audio track left on its default input (no
/// route stored, its dropdown reading "In 1") records device channel 1, the Return "In 1": its take
/// lands on the note, exactly, the refusal seam answers "may be shifted" then the latched shift, and
/// automation writing on it is refused. On main it landed `C` late (the take not recognized).
#[test]
fn a_mono_take_left_on_its_default_input_records_the_return_and_lands_on_the_note() {
    use transit_engine::shifted_writing::ShiftOutlook::{KnownZero, Latched, Possible};
    let g = onset_frame();
    let zero = pass("d-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let default = Setup { input: Input::Default, mono: true, ..Setup::default() };
    let zero_default = pass("d-zero-default", Clock::Degraded, Setup { manual_ms: Some(0.0), ..default }, g);
    assert_eq!(zero_default.onset, zero.onset, "the default input captures the note where \"In 1\" does");
    let his = pass("d-his", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), ..default }, g + C as u64);
    assert_eq!(his.onset, zero.onset, "on the note ({} late)", his.onset - zero.onset);
    let placed = "recording: Take placed by Synth's latency: C 1094 frames (22.8 ms), T 0 frames (0.0 ms, ";
    assert!(his.log.iter().any(|l| l.starts_with(placed) && l.ends_with("shift 1094 frames (22.8 ms)")), "the placement is logged: {:?}", his.log);
    let refused = refusal_pass_on("d-refused", Some(LATENCY_MS), false, "In 1", ("mono", Input::Default), None);
    assert_eq!(refused.outlooks.first(), Some(&Possible), "may be shifted from the press: {:?}", refused.outlooks);
    assert_eq!(refused.outlooks.last(), Some(&Latched(C)), "then the latched shift: {:?}", refused.outlooks);
    assert!(!refused.outlooks.contains(&KnownZero), "never unrestricted: {:?}", refused.outlooks);
    assert_eq!(refused.points.1, refused.points.0, "nothing written on the return's track");
    assert_eq!(refused.unavailable, 1, "the refusal is said once");
}

/// Which takes, by the device channels a take records (as the take planner resolves its input)
/// against the Return's: a mono take on "In 1" explicitly (as before) and a mono take on the left
/// side of a stereo Return "In 1-2" record that instrument's return and land on the note; a mono
/// take on "In 2" with the Return on "In 1" is an ordinary take (HEARD, moved back by `D_L` = `A`
/// = `C` here, so on the note by its own rule and not by the instrument's; the onset is on
/// both channels) and the log says why; a stereo take on "In 1-2" over a mono Return "In 1" records
/// the return and another input: placed by the instrument, its timing said estimated. Controls
/// (run by hand): recognition by path name leaves the stereo-Return row `C` late; recognition of
/// `Route::Hardware` inputs only leaves the default-input fixture `C` late.
#[test]
fn a_take_is_a_return_when_the_channels_it_records_are_the_returns() {
    let g = onset_frame();
    let zero = pass("r-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let at = g + C as u64;
    let his = Setup { manual_ms: Some(LATENCY_MS), mono: true, ..Setup::default() };
    let explicit = pass("r-explicit", Clock::Degraded, Setup { input: Input::Named("In 1"), ..his }, at);
    assert_eq!(explicit.onset, zero.onset, "explicit \"In 1\": on the note ({} off)", explicit.onset - zero.onset);
    let left = pass("r-left", Clock::Degraded, Setup { input: Input::Named("In 1"), ret: Some("In 1-2"), ..his }, at);
    assert_eq!(left.onset, zero.onset, "a mono take on one side of a stereo Return: on the note ({} off)", left.onset - zero.onset);
    let apart = pass("r-apart", Clock::Degraded, Setup { input: Input::Named("In 2"), ..his }, at);
    assert_eq!(apart.onset, zero.onset, "\"In 2\" against a Return on \"In 1\": an ordinary take, HEARD, moved back by D_L = A = C");
    let why = "recording: Take is recorded as an ordinary take, not an External Instrument's return: channels differ: it records input 2 and Synth's Return In 1 is input 1";
    assert!(apart.log.iter().any(|l| l == why), "the log says why: {:?}", apart.log);
    assert!(!apart.status.contains("Timing estimated"), "nothing claimed: {}", apart.status);
    let wide = pass("r-wide", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), input: Input::Named("In 1-2"), ..Setup::default() }, at);
    assert_eq!(wide.onset, zero.onset, "a stereo take over a mono Return: placed by the instrument ({} off)", wide.onset - zero.onset);
    let said = "Timing estimated on Take: placed by Synth's latency set by hand (the take also records inputs outside In 1)";
    assert!(wide.status.contains(said), "{}", wide.status);
}
