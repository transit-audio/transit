//! ADR 0073 rule 2.3's hardware insert: an audio track recording the return of a hardware insert is
//! SENT by route, and its take is shifted by the delay the plan executes before that insert sends
//! (the strip's arrival, head and the running slots before it), counted at the session rate (rule
//! 3.3), fixed at the latch (definition 1.5), only for a send that runs (rule 2.3: "never a
//! provisioned or reported figure for a stage the path does not run"); while that take may be
//! shifted, automation writing on its track is refused (the ruling of 2026-12-14).
//!
//! The rig is the scripted native ASIO driver (256-frame blocks, 2 in, 2 out). "Fx" carries two
//! 10 ms lookahead compressors (960 samples at the 48 kHz session) before a hardware insert sending
//! to "Out 1-2" (the interface's only output path) and returning on "In 2"; "Take" (mono) records
//! "In 2".
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_audio_backend as ab;
use transit_engine::shifted_writing::ShiftOutlook;
use transit_model::TrackId;
use transit_time::Samples;

/// The compressors' delay at the 48 kHz session.
const SEND: Samples = 960;
/// A third compressor's: 10 ms.
const THIRD: Samples = 480;
const IDLE: u32 = 30;
/// Blocks of a one-bar count-in at 120 BPM (96,000 session frames at 48 kHz), and a margin.
const COUNT_IN_BLOCKS: u32 = 400;
/// The rig blocks around a count-in pass's latch, which lies at output frame 103,680 (block 405:
/// 30 idle blocks, the press, then the 375 blocks of the one-bar count-in).
const LATCH_BLOCKS: std::ops::RangeInclusive<u64> = 400..=410;
/// An input block whose ordinal the input history cannot carry: a declared break, which the duplex
/// ordinal's history check refuses as it refuses a hole left by a dropped observation (#878).
const LOST_ORDINAL: ab::Stamp = ab::Stamp::DISCONTINUITY;

/// Where the hardware insert sits and what happens during the pass.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Send {
    /// On "Fx" after the compressors, sending to "Out 1-2".
    #[default]
    Track,
    /// The same, its send output "Out 9-10", which this interface lacks (its return is present).
    Unavailable,
    /// On the master strip, the compressors on "Fx" feeding Main.
    Master,
}

/// What changes during a one-bar count-in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CountIn {
    /// Nothing: the count-in alone.
    Plain,
    /// A third compressor inserted before the hardware insert.
    ThirdCompressor,
    /// The hardware insert, bypassed at the press, turned on.
    InsertOn,
    /// "Take"'s input changed from "In 2" to "In 1".
    InputToIn1,
    /// "Take", recording "In 1" at the press, changed to "In 2".
    InputToIn2,
    /// The compressors, bypassed at the press, turned on.
    CompressorsOn,
}

/// Whether the External Instrument on "Synth" is in use.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Instrument {
    Active,
    /// Its track made inactive (its instrument and return kept).
    Inactive,
}

#[derive(Clone, Copy, Default)]
struct Setup {
    send: Send,
    /// The device's rate (0: 48 kHz, the session's).
    device_rate: u32,
    /// A one-bar count-in and what changes during it.
    count_in: Option<CountIn>,
    /// The hardware insert bypassed at the press.
    insert_bypassed: bool,
    /// The compressors bypassed at the press.
    compressors_bypassed: bool,
    /// "Take" records "In 1" at the press (an ordinary input: HEARD on Auto).
    on_in_1: bool,
    /// The hardware insert returns on "In 1-2" and "Take" is a stereo track recording "In 1-2".
    stereo: bool,
    /// "Synth", an External Instrument returning on "In 1" (22.8 ms set by hand).
    instrument: Option<Instrument>,
    /// "Take"'s pan control held in Write mode from the press to Stop.
    pan_held: bool,
    /// The input blocks around the latch arrive with no ordinal the history can carry, so the
    /// product refuses the start (#878): the pass is expected not to be placed.
    ordinal_lost_at_latch: bool,
    /// Only with `ordinal_lost_at_latch`.
    refusal: Refusal,
}

/// The refused start's reason, as the product words it.
const NO_TIMING: &str = "the audio device reported no usable timing at the start";
/// Twice the frames after which the stall watchdog ends a recording whose device delivers nothing
/// (2 s, 375 rig blocks).
const TWICE_THE_STALL: u32 = 750;

/// How a refused start and the threads around it are ordered, and what is said after it.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Refusal {
    /// As it comes: the automation notice in the latch's host frame, the refusal in a later one.
    #[default]
    AsItComes,
    /// The host frame of the latch runs only once the take writer has left the refusal, so the host
    /// takes the refusal and writes the automation notice in one frame.
    InTheLatchFrame,
    /// The take writer is held from the press until the host has waited [`TWICE_THE_STALL`] frames.
    WriterHeld,
    /// Once it is said, the musician takes hold of "Take"'s fader; the same in the next pass, after
    /// Stop.
    ThenTheFader,
    /// Once it is said, the input loses audio (the writer held until its queue is full).
    ThenLostInput,
    /// Once it is said, the MIDI output reports notes it withheld.
    ThenWithheldNotes,
    /// Once it is said, the musician asks for other audio devices, which a recording refuses.
    ThenACommand,
    /// Once it is said, the line is written, written again, cleared and left to age by anyone.
    ThenAnything,
}

/// What one pass left.
struct Pass {
    /// The seam's answer for "Take" from the press to Stop, consecutive repeats once.
    outlooks: Vec<ShiftOutlook>,
    /// "Take"'s shift in the plan once the pass latched.
    shift: Option<Samples>,
    /// Volume points on "Take" at the press and at Stop (its fader ridden in Write mode).
    points: (usize, usize),
    /// The refusal's events in the notice log after Stop.
    unavailable: usize,
    /// "Take"'s reference in the plan once the pass latched.
    reference: Option<transit_engine::take_placement::Reference>,
    /// Pan points on "Take" after Stop: before the recording start, and at or after it.
    pan: (usize, usize),
    /// Pan points on "Take" before the recording start, counted once the pass latched.
    pan_at_latch: usize,
    /// Every pass the product kept but did not place, with its reason.
    not_placed: Vec<String>,
    /// What the placement rigs' check fails with for this pass (None: every pass was placed).
    failure: Option<String>,
}

/// What the status line says of the refused start while "Take" still records.
fn refused_line() -> String {
    crate::host::still_recording_note(&format!("Recording start not placed: {NO_TIMING}."), &["Take".into()], &[])
}

/// The status line as the musician reads it.
fn line(t: &T) -> String {
    t.app.inspect(&t.ctx)["status"].as_str().unwrap().to_string()
}

/// The status line reads the refused start and then `beside`, and the bar paints that line.
#[track_caller]
fn assert_refused_beside(t: &mut T, tag: &str, beside: &str) {
    let want = format!("{} {beside}", refused_line());
    let want = want.trim_end();
    assert_eq!(line(t), want, "{tag}: the refusal stays in view");
    let shapes = crate::tests::frame_shapes(&mut t.app, &t.ctx, &mut t.time);
    assert!(!crate::tests::text_inks(&shapes, want).is_empty(), "{tag}: the bar paints {want:?}, the line is {:?}", line(t));
}

/// The notice that "Take" takes no automation during this recording.
fn automation_line() -> String {
    transit_engine::shifted_writing::writing_unavailable(&["Take".into()])
}

fn new_track(t: &mut T, kind: &str, name: &str, format: Option<&str>) -> TrackId {
    let mut p = json!({"kind": kind, "name": name});
    if let Some(f) = format {
        p["format"] = json!(f);
    }
    TrackId(t.app.run("track.new", p).unwrap()["tracks"][0].as_u64().unwrap())
}

fn compressor() -> transit_model::Insert {
    let mut ins = transit_model::Insert::new("compressor");
    ins.params.insert("lookahead".into(), 10.0);
    ins.params.insert("threshold".into(), 0.0);
    ins
}

fn pass(tag: &str, setup: Setup) -> Pass {
    let rate = if setup.device_rate == 0 { 48_000 } else { setup.device_rate };
    let driver =
        ab::fake::FakeBackend::new(ab::Format::new(rate, 2, ab::SampleFormat::I32)).named("ASIO", "Focusrite USB ASIO").with_capture(2, true);
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = Some(true);
    let dir = transit_test_support::TestDir::new(&format!("hardware-return-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let fx = new_track(&mut t, "audio", "Fx", Some("mono"));
    let take = new_track(&mut t, "audio", "Take", Some(if setup.stereo { "stereo" } else { "mono" }));
    if let Some(instrument) = setup.instrument {
        let synth = new_track(&mut t, "instrument", "Synth", None);
        let p = json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": "In 1", "manual_ms": 22.8});
        t.app.run("instrument.external", p).unwrap();
        if instrument == Instrument::Inactive {
            t.app.run("track.make_inactive", json!({"tracks": [synth.0], "inactive": true})).unwrap();
        }
    }
    if setup.send == Send::Master {
        t.app.run("track.new", json!({"kind": "master"})).unwrap();
    }
    let ret = if setup.stereo { "In 1-2" } else { "In 2" };
    let input = if setup.on_in_1 { "In 1" } else { ret };
    t.app.run("track.input", json!({"tracks": [take.0], "input": input})).unwrap();
    {
        let s = t.app.engine.session_mut();
        s.edit.delay_compensation = true;
        let m = &mut s.track_mut(fx).unwrap().mixer;
        for k in 0..2 {
            m.inserts[k] = Some(transit_model::Insert { bypass: setup.compressors_bypassed, ..compressor() });
        }
        let send = if setup.send == Send::Unavailable { "Out 9-10" } else { "Out 1-2" };
        let hardware = transit_model::Insert { bypass: setup.insert_bypassed, ..transit_model::Insert::hardware(send, ret) };
        if setup.send == Send::Master {
            let master = s.tracks.iter_mut().find(|t| t.kind == transit_model::TrackKind::Master).expect("a master strip");
            master.mixer.inserts[0] = Some(hardware);
        } else {
            m.inserts[3] = Some(hardware);
        }
    }
    t.app.run("options.monitor_armed", json!({"value": false})).unwrap();
    t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
    t.app.set_automation_mode(take, transit_model::AutomationMode::Write).unwrap();
    if setup.count_in.is_some() {
        t.app.ui.count_in = true;
        t.app.ui.count_in_bars = 1;
    }
    let mut gain = -12.0f32;
    let mut block = 0u64;
    let mut outlooks: Vec<ShiftOutlook> = Vec::new();
    let mut latch_seen = false;
    let mut run = |t: &mut T, n: u32, outlooks: &mut Vec<ShiftOutlook>| {
        for _ in 0..n {
            if setup.pan_held && t.app.record_engaged() {
                t.app.auto.stamps.seam_touch.push((take, crate::automation::Lane::Pan));
            }
            std::thread::scope(|s| {
                s.spawn(|| {
                    let data = [0.0f32; 512];
                    let format = ab::Format::new(rate, 2, ab::SampleFormat::F32);
                    let stamp = if setup.ordinal_lost_at_latch && LATCH_BLOCKS.contains(&block) { LOST_ORDINAL } else { ab::Stamp::INVALID };
                    assert!(driver.pump_capture(256, stamp, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                    let mut out = [0.0f32; 512];
                    driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
                })
                .join()
                .unwrap();
            });
            block += 1;
            super::placement_rig::keep_up_with_the_input_clock(t, block);
            let latched = |t: &T| t.app.recorder.as_ref().is_some_and(|r| r.applied_start().is_some());
            if setup.refusal == Refusal::InTheLatchFrame && !latch_seen && latched(t) {
                latch_seen = true;
                transit_rt::testing::stall::until("the take writer leaves the refusal for the host", || {
                    t.app.recorder.as_ref().is_some_and(transit_playback::record::Recorder::start_refusal_waits_for_test)
                });
                t.frames(1);
                let both = format!("{} {}", refused_line(), automation_line());
                assert_eq!(line(t), both, "{tag}: the refusal stays beside the notice of its own frame");
            } else {
                t.frames(1);
            }
            if t.app.record_engaged() {
                gain -= 0.01;
                t.app.set_value_merged(crate::fine::Target::Fader(take), gain, None).unwrap();
                let now = t.app.shifted_take(take).outlook;
                if outlooks.last() != Some(&now) {
                    outlooks.push(now);
                }
            }
        }
    };
    run(&mut t, IDLE, &mut outlooks);
    let points = |t: &T| t.app.engine.session().track(take).unwrap().lane(&transit_model::AutoParam::Volume).map_or(0, |l| l.points.len());
    let before = points(&t);
    t.app.run("transport.record", json!({})).unwrap();
    if setup.refusal == Refusal::WriterHeld {
        t.app.recorder.as_ref().expect("the input is open").hold_writer_for_test(true);
    }
    if let Some(edit) = setup.count_in {
        run(&mut t, 10, &mut outlooks);
        match edit {
            CountIn::Plain => {}
            CountIn::ThirdCompressor => t.app.engine.session_mut().track_mut(fx).unwrap().mixer.inserts[2] = Some(compressor()),
            CountIn::InsertOn => t.app.engine.session_mut().track_mut(fx).unwrap().mixer.inserts[3].as_mut().unwrap().bypass = false,
            CountIn::CompressorsOn => {
                for k in 0..2 {
                    t.app.engine.session_mut().track_mut(fx).unwrap().mixer.inserts[k].as_mut().unwrap().bypass = false;
                }
            }
            CountIn::InputToIn1 | CountIn::InputToIn2 => {
                let to = if edit == CountIn::InputToIn1 { "In 1" } else { "In 2" };
                t.app.run("track.input", json!({"tracks": [take.0], "input": to})).unwrap();
            }
        }
        run(&mut t, COUNT_IN_BLOCKS, &mut outlooks);
    }
    run(&mut t, 40, &mut outlooks);
    transit_rt::testing::stall::until("the pass latched on the host", || {
        t.frames(1);
        t.app.pass_heard_delay().is_some()
    });
    // An External Instrument's return is latched once the input placement at the latch gives its
    // round trip, and that placement is made by the device clock's service thread, not by a host
    // step: host frames only until it is made, so the outcome never depends on that thread's timing.
    if setup.instrument == Some(Instrument::Active) {
        super::placement_rig::wait_for_a_thread(&mut t, "the latch's input placement is made", |t| {
            t.app.take_plan.is_none() || t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some())
        });
        super::placement_rig::assert_starts_placed(&t, tag);
        assert!(
            t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some()),
            "{tag}: the pass ended before its latch placement was made, with no refusal said"
        );
    }
    // A refused start is said once the take writer meets the refusal (on its own thread), and the
    // recording goes on until Stop: host frames until it is said, or until the start is placed
    // instead (the other outcome, which fails at once).
    if setup.ordinal_lost_at_latch {
        let reason = "the audio device reported no usable timing at the start";
        let mut waited = 0;
        super::placement_rig::wait_for_a_thread(&mut t, "the refusal is said, or the start is placed", |t| {
            waited += 1;
            if waited == TWICE_THE_STALL
                && let Some(r) = &t.app.recorder
            {
                r.hold_writer_for_test(false);
            }
            line(t).contains(reason) || t.app.recorder.as_ref().is_some_and(|r| r.latch_round_trip().is_some())
        });
        assert!(line(&t).contains(reason), "{tag}: the start was placed, not refused");
        assert!(t.app.take_plan.is_some(), "{tag}: a refused start does not end the recording");
    }
    if setup.refusal == Refusal::ThenTheFader {
        assert!(!crate::mixer::begin_drag(&mut t.app, crate::fine::Target::Fader(take), 100.0), "{tag}: writing is refused");
        let both = format!("{} {}", refused_line(), automation_line());
        assert_eq!(line(&t), both, "{tag}: the refusal stays beside the notice of the fader");
    }
    if setup.refusal == Refusal::ThenLostInput {
        let lost = |t: &T| t.app.recorder.as_ref().map(transit_playback::record::Recorder::lost_ms).expect("recording");
        t.app.recorder.as_ref().expect("recording").hold_writer_for_test(true);
        // The queue holds four seconds of input, 750 blocks: no more than twice that fills it.
        for _ in 0..1_500 {
            if lost(&t) > 0 {
                break;
            }
            run(&mut t, 1, &mut outlooks);
        }
        assert!(lost(&t) > 0, "{tag}: the full queue lost input");
        let loss = format!("This take has lost {} ms of input so far; it keeps its timing with silence there.", lost(&t));
        assert_eq!(line(&t), format!("{} {loss}", refused_line()), "{tag}: the refusal stays beside the loss");
        t.app.recorder.as_ref().expect("recording").hold_writer_for_test(false);
    }
    if setup.refusal == Refusal::ThenWithheldNotes {
        let why = transit_mix::WithheldWhy::Restoring;
        t.app.say_withheld(vec![transit_playback::player::midi_out::WithheldOn { run: 1, track: take, port: 0, label: "Synth".into(), why }]);
        let withheld = "Some notes were not sent to Synth: restoring the synth's state took longer than 6 ms. Track: Take.";
        assert_refused_beside(&mut t, tag, withheld);
    }
    if setup.refusal == Refusal::ThenACommand {
        let answer = t.app.apply_audio(t.app.ui.audio.clone());
        assert_eq!(answer, Err(REFUSED_RECORDING.to_string()), "{tag}: the command answers for itself alone");
        assert_refused_beside(&mut t, tag, REFUSED_RECORDING);
    }
    if setup.refusal == Refusal::ThenAnything {
        t.app.status.set("Anything else said.");
        assert_refused_beside(&mut t, tag, "Anything else said.");
        t.app.status.say_again("Exporting 5%");
        assert_refused_beside(&mut t, tag, "Exporting 5%");
        t.app.status.clear();
        assert_refused_beside(&mut t, tag, "");
        // Eight seconds of the frame clock and more: the message ages out, the refusal does not.
        t.app.status.set("Anything else said.");
        let mut age = crate::status::StatusAge::default();
        for now in [0.0, crate::status::STATUS_SECS + 1.0] {
            age.tick(&mut t.app.status, now, 1);
        }
        assert_refused_beside(&mut t, tag, "");
        assert_eq!(t.app.status.last_shown().map(|(_, said)| said.clone()), Some(refused_line()), "{tag}: the diagnostics keep it");
    }
    run(&mut t, 2, &mut outlooks);
    // Every other pass is still recording when its shift is read: one that ended (a refusal is
    // said with its reason) would read no shift, which some passes expect.
    if !setup.ordinal_lost_at_latch {
        super::placement_rig::assert_starts_placed(&t, tag);
        assert!(t.app.take_plan.is_some(), "{tag}: the pass ended before its shift was read, with no refusal said");
    }
    let placement = t.app.take_plan.as_ref().and_then(|p| p.takes.iter().find(|k| k.track == take)).and_then(|k| k.placement);
    let (shift, reference) = (placement.and_then(|p| p.shift), placement.and_then(|p| p.reference));
    let start = t.app.recorder.as_ref().and_then(transit_playback::record::Recorder::applied_start).expect("recording started").position.sample;
    let after = points(&t);
    let pan_points = |t: &T| -> Vec<Samples> {
        t.app
            .engine
            .session()
            .track(take)
            .unwrap()
            .lane(&transit_model::AutoParam::Pan(0))
            .map_or_else(Vec::new, |l| l.points.iter().map(|p| p.at).collect())
    };
    let pan_at_latch = pan_points(&t).iter().filter(|&&at| at < start).count();
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, &mut outlooks);
    let unavailable = t.app.engine.notices().events().filter(|e| e.class.id == transit_engine::shifted_writing::UNAVAILABLE.id).count();
    let pan = pan_points(&t);
    let pan = (pan.iter().filter(|&&at| at < start).count(), pan.iter().filter(|&&at| at >= start).count());
    let not_placed = super::placement_rig::starts_not_placed(&t);
    let failure = super::placement_rig::start_not_placed_failure(&t, tag);
    assert!(!line(&t).contains(&refused_line()), "{tag}: after Stop its report has the line: {:?}", line(&t));
    if !setup.ordinal_lost_at_latch {
        super::placement_rig::assert_starts_placed(&t, tag);
    }
    if setup.refusal == Refusal::ThenTheFader {
        t.app.run("transport.record", json!({})).unwrap();
        assert!(!crate::mixer::begin_drag(&mut t.app, crate::fine::Target::Fader(take), 100.0), "{tag}: writing is refused");
        assert_eq!(line(&t), automation_line(), "{tag}: the next recording's start is not the refused one");
        t.app.run("transport.stop", json!({})).unwrap();
        run(&mut t, 15, &mut outlooks);
    }
    Pass { outlooks, shift, points: (before, after), unavailable, reference, pan, pan_at_latch, not_placed, failure }
}

/// A take recording a hardware insert's return that is shifted refuses automation
/// writing on its track (the ruling of 2026-12-14): never known unshifted during the take, latched
/// with the send delay, nothing written by the Write-mode ride, one notice.
#[test]
fn a_shifted_hardware_return_refuses_automation_writing() {
    let p = pass("refusal", Setup::default());
    assert_eq!(p.shift, Some(SEND), "shifted by the send delay");
    assert!(!p.outlooks.contains(&ShiftOutlook::KnownZero), "never unrestricted during the take: {:?}", p.outlooks);
    assert_eq!(p.outlooks.last(), Some(&ShiftOutlook::Latched(SEND)), "{:?}", p.outlooks);
    assert_eq!(p.points.1, p.points.0, "nothing written on the return's track during the take");
    assert_eq!(p.unavailable, 1, "one refusal notice for the track and pass");
}

/// The send delay is summed in session samples (the mix renders at the session rate),
/// so a 48 kHz session on a 96 kHz interface shifts the return by 960 session samples, not half.
#[test]
fn a_hardware_return_at_a_converted_rate_is_shifted_by_the_send_delay_in_session_samples() {
    let p = pass("converted", Setup { device_rate: 96_000, ..Setup::default() });
    assert_eq!(p.shift, Some(SEND), "the send delay in session samples");
}

/// A hardware insert whose send output this interface lacks does not run,
/// so nothing it would have sent is delayed: its return's take is not shifted.
#[test]
fn a_hardware_insert_that_does_not_send_shifts_nothing() {
    let p = pass("unavailable", Setup { send: Send::Unavailable, ..Setup::default() });
    assert_eq!(p.shift.unwrap_or(0), 0, "no send, no send delay");
}

/// The shift is fixed at the latch: a compressor inserted before the hardware insert
/// during the count-in is in force when recording begins, so the take is shifted by both.
#[test]
fn a_hardware_return_is_shifted_by_the_send_delay_at_the_latch() {
    let p = pass("count-in", Setup { count_in: Some(CountIn::ThirdCompressor), ..Setup::default() });
    assert_eq!(p.shift, Some(SEND + THIRD), "the send delay in force at the latch");
}

/// The shift follows the insert in force when recording begins, not the one at the press: a
/// hardware insert bypassed at the press and turned on during the count-in shifts its return by
/// the send delay. Control: left bypassed, it sends nothing and shifts nothing.
#[test]
fn a_hardware_insert_turned_on_during_the_count_in_shifts_its_return() {
    let on = pass("insert-on", Setup { count_in: Some(CountIn::InsertOn), insert_bypassed: true, ..Setup::default() });
    assert_eq!(on.shift, Some(SEND), "the send delay in force at the latch");
    let off = pass("insert-off", Setup { count_in: Some(CountIn::Plain), insert_bypassed: true, ..Setup::default() });
    assert_eq!(off.shift.unwrap_or(0), 0, "control: a bypassed insert sends nothing");
}

/// #878: a recording start the product refuses is said as refused, with the product's reason,
/// never read as a missing shift. The input blocks around the latch carry no ordinal (as when the
/// clock worker dropped their observations), and this rig's latch has no host time, so the start
/// is refused: the pass is kept but not placed, and the placement rigs' check fails naming why.
#[test]
fn a_start_refused_at_the_latch_is_reported_with_its_reason() {
    let setup = Setup { count_in: Some(CountIn::InsertOn), insert_bypassed: true, ordinal_lost_at_latch: true, ..Setup::default() };
    let p = pass("insert-on-lost", setup);
    let reason = "the audio device reported no usable timing at the start";
    assert_eq!(p.not_placed, vec![reason.to_string()], "the pass is kept but not placed, for the refusal's reason");
    let failure = p.failure.unwrap_or_default();
    assert!(
        failure.contains("the recording start was not placed") && failure.contains(reason),
        "said as a refused start, with its reason: {failure}"
    );
}

/// One pass whose start is refused, with the order and the events `refusal` names; what the status
/// line says meanwhile is checked where it happens ([`pass`]). The pass ends as any refused one.
fn refused_pass(tag: &str, refusal: Refusal) {
    let setup = Setup { count_in: Some(CountIn::InsertOn), insert_bypassed: true, ordinal_lost_at_latch: true, refusal, ..Setup::default() };
    let p = pass(tag, setup);
    assert_eq!(p.not_placed, vec![NO_TIMING.to_string()], "the pass is kept but not placed, for the refusal's reason");
}

/// #954: the host frame that takes the refusal also begins to refuse automation writing on the
/// track, whose notice used to replace the refusal, taken only once: nothing then said that the take
/// would not be placed. Both are said.
#[test]
fn a_refused_start_stays_said_beside_the_automation_notice_of_its_own_frame() {
    refused_pass("refusal-first", Refusal::InTheLatchFrame);
}

/// #954: taking hold of the recorded track's fader later in the take says that writing is refused,
/// beside the refused start. The next recording says the notice alone: the refusal was the last one's.
#[test]
fn a_refused_start_stays_said_when_the_fader_is_moved_until_its_recording_ends() {
    refused_pass("refusal-fader", Refusal::ThenTheFader);
}

/// #954: input lost later in the take is said beside the refused start.
#[test]
fn a_refused_start_stays_said_when_the_input_loses_audio() {
    refused_pass("refusal-loss", Refusal::ThenLostInput);
}

/// #954: a wait for a thread has no hidden end. The take writer is held for twice the frames the
/// stall watchdog allows a silent device; the rig waits, the recording goes on, and the refusal is
/// said once the writer runs.
#[test]
fn a_wait_for_the_take_writer_never_ends_the_recording() {
    refused_pass("writer-held", Refusal::WriterHeld);
}

/// The shift belongs to the input the take records: the take writer keeps the channels it began
/// with, so a take begun on the return ("In 2") is shifted by the send delay even when the track's
/// input is changed to "In 1" during the count-in. Control: a take begun on "In 1" and changed to
/// the return during the count-in records "In 1": an ordinary heard take, not the return.
#[test]
fn a_hardware_return_keeps_its_shift_when_the_input_changes_during_the_count_in() {
    use transit_engine::take_placement::Reference;
    let away = pass("input-away", Setup { count_in: Some(CountIn::InputToIn1), ..Setup::default() });
    assert_eq!((away.reference, away.shift), (Some(Reference::Sent), Some(SEND)), "the return it records, shifted by the send delay");
    let toward = pass("input-toward", Setup { count_in: Some(CountIn::InputToIn2), on_in_1: true, ..Setup::default() });
    assert_eq!(toward.reference, Some(Reference::Heard), "control: it records In 1, an ordinary input");
}

/// A delay that becomes positive during the count-in is visible to the first recording step's
/// write decision: a pan control held across the count-in and into recording writes nothing at or
/// after the recording start, whether the take records a hardware insert's return (its send delay
/// grows when the compressors before the insert turn on) or an ordinary input (its heard delay
/// grows). What was written before recording began is kept. Control: the same hold with no delay
/// added keeps writing after the start.
#[test]
fn a_delay_added_during_the_count_in_refuses_automation_from_the_recording_start() {
    let base = Setup { count_in: Some(CountIn::CompressorsOn), compressors_bypassed: true, pan_held: true, ..Setup::default() };
    let sent = pass("pan-sent", base);
    let heard = pass("pan-heard", Setup { on_in_1: true, ..base });
    assert_eq!(sent.shift, Some(SEND), "the return is shifted by the send delay at the latch");
    assert!(heard.shift.is_some_and(|s| s > 0), "the heard take is shifted: {:?}", heard.shift);
    assert_eq!((sent.pan.1, heard.pan.1), (0, 0), "no pan point at or after the recording start (hardware return, heard take)");
    // The count-in does not play the transport, so the hold writes nothing before the start here;
    // whatever was there at the latch is what Stop leaves.
    assert_eq!((sent.pan_at_latch, heard.pan_at_latch), (0, 0), "nothing written during the count-in");
    assert_eq!((sent.pan.0, heard.pan.0), (sent.pan_at_latch, heard.pan_at_latch), "the points before the start are kept");
    let control = pass("pan-control", Setup { count_in: Some(CountIn::Plain), ..base });
    assert_eq!(control.shift.unwrap_or(0), 0, "control: no delay in force");
    assert!(control.pan.1 > 0, "control: the held pan writes after the start: {:?}", control.pan);
}

/// Only an External Instrument that would place the take keeps a hardware insert from placing it:
/// one on an inactive track returning on "In 1" does not stop a running stereo hardware insert
/// returning on "In 1-2" from shifting the stereo take of "In 1-2" by its send delay.
#[test]
fn an_inactive_external_instrument_on_part_of_the_return_leaves_the_hardware_shift() {
    use transit_engine::take_placement::Reference;
    let p = pass("inactive-instrument", Setup { stereo: true, instrument: Some(Instrument::Inactive), ..Setup::default() });
    assert_eq!((p.reference, p.shift), (Some(Reference::Sent), Some(SEND)), "the hardware insert's send delay");
}

/// An active External Instrument returning on part of a hardware insert's return ("In 1" of
/// "In 1-2") places the stereo take of "In 1-2" itself: by its own latency (22.8 ms set by hand,
/// 1,094 samples, with no interface round trip in this rig), not by the insert's send delay.
#[test]
fn an_active_external_instrument_on_part_of_the_return_places_the_take() {
    use transit_engine::take_placement::Reference;
    let p = pass("active-instrument", Setup { stereo: true, instrument: Some(Instrument::Active), ..Setup::default() });
    assert_eq!((p.reference, p.shift), (Some(Reference::Sent), Some(1_094)), "the External Instrument's latency");
}

/// A hardware insert on the master strip sends what reaches Main: the
/// compressors on "Fx" delay it by 960. A witness, not fixed: the send walk visits no master strip
/// (masters process Main apart from the strips), so this return keeps today's position, late by
/// Main's arrival; walking the master chain is a change to the compensation walk, not to placement.
#[test]
#[ignore = "witness: a master hardware insert's return is not shifted (the send walk skips masters)"]
fn a_master_hardware_return_is_shifted_by_mains_arrival() {
    let p = pass("master", Setup { send: Send::Master, ..Setup::default() });
    assert_eq!(p.shift, Some(SEND), "Main's arrival before the master's slot");
}

/// #954: the MIDI output's line of the notes it withheld comes beside the refused start.
#[test]
fn a_refused_start_stays_said_beside_the_notes_the_midi_output_withheld() {
    refused_pass("refusal-withheld", Refusal::ThenWithheldNotes);
}

/// #954: a command's own answer comes beside the refused start, and is returned without it.
#[test]
fn a_refused_start_stays_said_beside_a_commands_answer() {
    refused_pass("refusal-command", Refusal::ThenACommand);
}

/// #954, the rule: the status line shows a refused start for as long as its recording runs, whoever
/// writes the line, clears it or lets it age out. After Stop the report has the line.
#[test]
fn a_refused_start_is_in_view_for_its_whole_recording_whatever_the_line_says() {
    refused_pass("refusal-anything", Refusal::ThenAnything);
}
