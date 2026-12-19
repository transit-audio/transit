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

#[derive(Clone, Copy, Default)]
struct Setup {
    send: Send,
    /// The device's rate (0: 48 kHz, the session's).
    device_rate: u32,
    /// A one-bar count-in, a third compressor inserted before the hardware insert during it.
    count_in_edit: bool,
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
    let take = new_track(&mut t, "audio", "Take", Some("mono"));
    if setup.send == Send::Master {
        t.app.run("track.new", json!({"kind": "master"})).unwrap();
    }
    t.app.run("track.input", json!({"tracks": [take.0], "input": "In 2"})).unwrap();
    {
        let s = t.app.engine.session_mut();
        s.edit.delay_compensation = true;
        let m = &mut s.track_mut(fx).unwrap().mixer;
        m.inserts[0] = Some(compressor());
        m.inserts[1] = Some(compressor());
        let send = if setup.send == Send::Unavailable { "Out 9-10" } else { "Out 1-2" };
        if setup.send == Send::Master {
            let master = s.tracks.iter_mut().find(|t| t.kind == transit_model::TrackKind::Master).expect("a master strip");
            master.mixer.inserts[0] = Some(transit_model::Insert::hardware(send, "In 2"));
        } else {
            m.inserts[3] = Some(transit_model::Insert::hardware(send, "In 2"));
        }
    }
    t.app.run("options.monitor_armed", json!({"value": false})).unwrap();
    t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
    t.app.set_automation_mode(take, transit_model::AutomationMode::Write).unwrap();
    if setup.count_in_edit {
        t.app.ui.count_in = true;
        t.app.ui.count_in_bars = 1;
    }
    let mut gain = -12.0f32;
    let mut outlooks: Vec<ShiftOutlook> = Vec::new();
    let mut run = |t: &mut T, n: u32, outlooks: &mut Vec<ShiftOutlook>| {
        for _ in 0..n {
            std::thread::scope(|s| {
                s.spawn(|| {
                    let data = [0.0f32; 512];
                    let format = ab::Format::new(rate, 2, ab::SampleFormat::F32);
                    assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                    let mut out = [0.0f32; 512];
                    driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
                })
                .join()
                .unwrap();
            });
            t.frames(1);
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
    if setup.count_in_edit {
        run(&mut t, 10, &mut outlooks);
        t.app.engine.session_mut().track_mut(fx).unwrap().mixer.inserts[2] = Some(compressor());
        run(&mut t, COUNT_IN_BLOCKS, &mut outlooks);
    }
    run(&mut t, 40, &mut outlooks);
    transit_rt::testing::stall::until("the pass latched on the host", || {
        t.frames(1);
        t.app.pass_heard_delay().is_some()
    });
    run(&mut t, 2, &mut outlooks);
    let shift = t.app.take_plan.as_ref().and_then(|p| p.takes.iter().find(|k| k.track == take)).and_then(|k| k.placement).and_then(|p| p.shift);
    let after = points(&t);
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, &mut outlooks);
    let unavailable = t.app.engine.notices().events().filter(|e| e.class.id == transit_engine::shifted_writing::UNAVAILABLE.id).count();
    Pass { outlooks, shift, points: (before, after), unavailable }
}

/// Review B6: a take recording a hardware insert's return that is shifted refuses automation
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

/// Review B4: the send delay is summed in session samples (the mix renders at the session rate),
/// so a 48 kHz session on a 96 kHz interface shifts the return by 960 session samples, not half.
#[test]
fn a_hardware_return_at_a_converted_rate_is_shifted_by_the_send_delay_in_session_samples() {
    let p = pass("converted", Setup { device_rate: 96_000, ..Setup::default() });
    assert_eq!(p.shift, Some(SEND), "the send delay in session samples");
}

/// Review B5, first half: a hardware insert whose send output this interface lacks does not run,
/// so nothing it would have sent is delayed: its return's take is not shifted.
#[test]
fn a_hardware_insert_that_does_not_send_shifts_nothing() {
    let p = pass("unavailable", Setup { send: Send::Unavailable, ..Setup::default() });
    assert_eq!(p.shift.unwrap_or(0), 0, "no send, no send delay");
}

/// Review B3: the shift is fixed at the latch: a compressor inserted before the hardware insert
/// during the count-in is in force when recording begins, so the take is shifted by both.
#[test]
fn a_hardware_return_is_shifted_by_the_send_delay_at_the_latch() {
    let p = pass("count-in", Setup { count_in_edit: true, ..Setup::default() });
    assert_eq!(p.shift, Some(SEND + THIRD), "the send delay in force at the latch");
}

/// Review B5, second half: a hardware insert on the master strip sends what reaches Main: the
/// compressors on "Fx" delay it by 960. A witness, not fixed: the send walk visits no master strip
/// (masters process Main apart from the strips), so this return keeps today's position, late by
/// Main's arrival; walking the master chain is a change to the compensation walk, not to placement.
#[test]
#[ignore = "witness: a master hardware insert's return is not shifted (the send walk skips masters)"]
fn a_master_hardware_return_is_shifted_by_mains_arrival() {
    let p = pass("master", Setup { send: Send::Master, ..Setup::default() });
    assert_eq!(p.shift, Some(SEND), "Main's arrival before the master's slot");
}
