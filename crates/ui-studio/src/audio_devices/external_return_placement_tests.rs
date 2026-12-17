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

/// What a pass sets up besides the armed "Take" on "In 1".
#[derive(Clone, Copy, Default)]
struct Setup {
    /// The instrument on "Synth" is an External Instrument returning on "In 1" with this manual
    /// latency (None: "Synth" holds no External Instrument, so "In 1" is no return).
    manual_ms: Option<f32>,
    /// Also arm an ordinary mono audio track "Other" on "In 2" (the onset is on both channels).
    other: bool,
    /// Record while already playing (a punch in on the fly) instead of from stop.
    punch: bool,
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
    found.unwrap_or_else(|| panic!("the onset is in a clip: {tag}"))
}

/// One pass on `clock`: the return's onset captured at device frame `onset_frame`.
fn pass(tag: &str, clock: Clock, setup: Setup, onset_frame: u64) -> Landing {
    let host = (clock == Clock::Validated).then(|| {
        let c = transit_playback::device_clock::stepped::HostClock::new(T0);
        let installed = transit_playback::device_clock::stepped::install(&c);
        (c, installed)
    });
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new(&format!("external-return-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let synth = new_track(&mut t, "instrument", "Synth", None);
    if let Some(ms) = setup.manual_ms {
        t.app
            .run(
                "instrument.external",
                json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": "In 1", "manual_ms": ms}),
            )
            .unwrap();
    }
    let take = new_track(&mut t, "audio", "Take", Some("stereo"));
    t.app.run("track.input", json!({"tracks": [take.0], "input": "In 1"})).unwrap();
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
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, 40, &mut compensation);
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, &mut compensation);
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name));
    let onset = onset_of(&t, &folder, take, tag);
    let other = other.map(|o| onset_of(&t, &folder, o, tag));
    Landing { compensation, onset, other, status: t.app.status.last_text() }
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

/// Which takes: the same input recorded while "Synth" holds no External Instrument is an ordinary
/// take, placed as today (`C` late in this rig); in a mixed pass the ordinary track armed beside
/// the return keeps today's placement while the return lands on the note. Negative control: a
/// shift applied to every armed take moves the ordinary one too.
#[test]
fn only_an_external_instruments_return_is_shifted_and_a_mixed_pass_keeps_the_ordinary_take() {
    let g = onset_frame();
    let zero = pass("w-zero", Clock::Degraded, Setup { manual_ms: Some(0.0), ..Setup::default() }, g);
    let plain = pass("w-plain", Clock::Degraded, Setup { manual_ms: None, ..Setup::default() }, g + C as u64);
    assert_eq!(plain.onset, zero.onset + C, "no External Instrument: an ordinary take, today's placement");
    let mixed = pass("w-mixed", Clock::Degraded, Setup { manual_ms: Some(LATENCY_MS), other: true, ..Setup::default() }, g + C as u64);
    assert_eq!(mixed.onset, zero.onset, "the return lands on the note");
    assert_eq!(mixed.other, Some(zero.onset + C), "the ordinary take beside it keeps today's placement");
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
