//! ADR 0073 step S2 with the placement switch on (the test seam; it is off in every product build):
//! the simplest HEARD take. An armed audio track not monitored through transit records while a
//! 20 ms plug-in (two 10 ms lookahead compressors, 960 samples at 48 kHz) sits on another track, so
//! Main presents every beat 960 samples later than a session without it. A hit played on the beat
//! heard is captured 960 frames later than the same hit in the session without the plug-in, and
//! must land where that one lands, exactly (`a_heard_take_played_to_the_presented_beat_lands_on_it`,
//! the record's Tests section).
//!
//! The rig is the placement harness's scripted native ASIO driver (48 kHz, 256-frame blocks, a
//! device round trip of zero), as `external_return_placement_tests` drives it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::path::PathBuf;
use transit_audio_backend as ab;
use transit_engine::shifted_writing::ShiftOutlook;
use transit_model::TrackId;

/// Blocks before the Record press, and from the press to the block whose input carries the hit in
/// the session without the plug-in.
const IDLE: u32 = 10;
const BEFORE_ONSET: u32 = 12;

/// The plug-in's delay: two compressors with 10 ms of lookahead at 48 kHz.
const A: u64 = 960;

fn new_track(t: &mut T, kind: &str, name: &str, format: Option<&str>) -> TrackId {
    let mut p = json!({"kind": kind, "name": name});
    if let Some(f) = format {
        p["format"] = json!(f);
    }
    TrackId(t.app.run("track.new", p).unwrap()["tracks"][0].as_u64().unwrap())
}

fn latent_inserts(t: &mut T, track: TrackId) {
    let s = t.app.engine.session_mut();
    s.edit.delay_compensation = true;
    let m = &mut s.track_mut(track).unwrap().mixer;
    for slot in m.inserts.iter_mut().take(2) {
        let mut ins = transit_model::Insert::new("compressor");
        ins.params.insert("lookahead".into(), 10.0);
        ins.params.insert("threshold".into(), 0.0);
        *slot = Some(ins);
    }
}

/// How a pass is set up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Setup {
    /// No plug-in anywhere: the beat heard is the beat rendered.
    Dry,
    /// The plug-in on "Bed"; "Take" not monitored (Monitor Armed Tracks off): HEARD.
    Heard,
    /// The plug-in on "Take" itself, monitored through it (Monitor Armed Tracks on): MONITORED.
    Monitored,
    /// No plug-in until the plug-in on "Bed" is inserted two host steps before the Record press,
    /// with no block rendered between (its plan requested, none of it presented): "Take" HEARD.
    DelayBeforePress,
    /// A one-bar count-in; no plug-in at the press; the plug-in on "Bed" inserted during the
    /// count-in, before the latch: "Take" HEARD.
    DelayInCountIn,
}

/// Blocks of a one-bar count-in at 120 BPM (96,000 frames), and a margin.
const COUNT_IN_BLOCKS: u32 = 400;

/// What one pass left: Main's compensation while it recorded, and where the take's hit sits on the
/// timeline (the clip's start plus the hit's file frame less the clip's source offset).
struct Landing {
    compensation: u32,
    onset: i64,
    /// What the automation refusal's seam said for Take, from the press on, each change once.
    outlooks: Vec<ShiftOutlook>,
    /// The notice-only lookback the seam gave at the press.
    lookback: transit_time::Samples,
}

/// One pass of `setup` with the switch `apply`; the hit captured at device frame `onset_frame`.
fn pass(tag: &str, setup: Setup, apply: bool, onset_frame: u64) -> Landing {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.placement.test_apply = Some(apply);
    let dir = transit_test_support::TestDir::new(&format!("heard-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let bed = new_track(&mut t, "audio", "Bed", None);
    let take = new_track(&mut t, "audio", "Take", Some("stereo"));
    match setup {
        Setup::Dry | Setup::DelayBeforePress | Setup::DelayInCountIn => {
            t.app.run("options.monitor_armed", json!({"value": false})).unwrap();
        }
        Setup::Heard => {
            latent_inserts(&mut t, bed);
            t.app.run("options.monitor_armed", json!({"value": false})).unwrap();
        }
        Setup::Monitored => {
            latent_inserts(&mut t, take);
            t.app.run("options.monitor_armed", json!({"value": true})).unwrap();
        }
    }
    t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
    let mut block = 0u32;
    let mut compensation = 0;
    let mut outlooks: Vec<ShiftOutlook> = Vec::new();
    let note = |t: &T, outlooks: &mut Vec<ShiftOutlook>| {
        let now = t.app.shifted_take(take).outlook;
        if outlooks.last() != Some(&now) {
            outlooks.push(now);
        }
    };
    let mut run = |t: &mut T, n: u32, compensation: &mut u32, outlooks: &mut Vec<ShiftOutlook>| {
        for _ in 0..n {
            let first = u64::from(block) * 256;
            let mut data = [0.0f32; 512];
            if (first..first + 256).contains(&onset_frame) {
                let i = usize::try_from(onset_frame - first).unwrap();
                data[2 * i] = 0.5;
                data[2 * i + 1] = 0.5;
            }
            std::thread::scope(|s| {
                s.spawn(|| {
                    let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                    assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                    let mut out = [0.0f32; 512];
                    driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
                })
                .join()
                .unwrap();
            });
            block += 1;
            super::placement_rig::keep_up_with_the_input_clock(t, u64::from(block));
            t.frames(1);
            *compensation = (*compensation).max(t.app.engine.path_latency.engine);
            if t.app.record_engaged() {
                note(t, outlooks);
            }
        }
    };
    let mut idle = Vec::new();
    run(&mut t, IDLE, &mut compensation, &mut idle);
    if setup == Setup::DelayBeforePress {
        latent_inserts(&mut t, bed);
        t.frames(2);
    }
    if setup == Setup::DelayInCountIn {
        t.app.ui.count_in = true;
        t.app.ui.count_in_bars = 1;
    }
    t.app.run("transport.record", json!({})).unwrap();
    note(&t, &mut outlooks);
    let lookback = t.app.shifted_take(take).press_lead;
    if setup == Setup::DelayInCountIn {
        run(&mut t, 10, &mut compensation, &mut outlooks);
        assert!(
            t.app.take_plan.as_ref().is_some_and(|p| p.takes.iter().all(|k| k.placement.is_some_and(|p| p.shift.is_none()))),
            "still counting in"
        );
        latent_inserts(&mut t, bed);
        run(&mut t, COUNT_IN_BLOCKS, &mut compensation, &mut outlooks);
    }
    run(&mut t, 40, &mut compensation, &mut outlooks);
    if apply {
        // The heard delay reaches the plan on the host once the audio thread published it: waited
        // for itself, never assumed after a number of blocks. A pass that ended first (a refused
        // start) is said with its reason below.
        transit_rt::testing::stall::until("the heard shift is latched into the plan", || {
            t.frames(1);
            t.app.take_plan.as_ref().is_none_or(|p| p.takes.iter().all(|k| k.placement.is_some_and(|p| p.shift.is_some())))
        });
        super::placement_rig::assert_starts_placed(&t, tag);
        assert!(t.app.take_plan.is_some(), "{tag}: the pass ended before its heard shift was read, with no refusal said");
        note(&t, &mut outlooks);
    }
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, &mut compensation, &mut idle);
    super::placement_rig::assert_starts_placed(&t, tag);
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name));
    let s = t.app.engine.session();
    let clips: Vec<_> = s.track(take).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).collect();
    assert_eq!(clips.len(), 1, "one take on Take: {tag}");
    let c = clips[0];
    let transit_model::ClipContent::Audio { source, offset, .. } = &c.content else { panic!("an audio take: {tag}") };
    let path = PathBuf::from(&s.source(*source).unwrap().path);
    let path = if path.is_absolute() { path } else { folder.join(path) };
    let (_, buffer) = transit_audio_io::decode(&std::fs::read(&path).unwrap(), Some("wav")).unwrap();
    let at = buffer.channels[0].iter().position(|x| x.abs() > 0.25).unwrap_or_else(|| panic!("the hit is in the take: {tag}"));
    Landing { compensation, onset: c.start + i64::try_from(at).unwrap() - offset, outlooks, lookback }
}

/// The hit played on the beat heard, monitoring off, a 20 ms plug-in on another track: it lands
/// where the same hit lands in the session without the plug-in, exactly. Control (the switch off,
/// the shift forced to zero, main's placement): 960 samples late.
#[test]
fn a_heard_take_played_to_the_presented_beat_lands_on_it() {
    let g = u64::from(IDLE + BEFORE_ONSET) * 256 + 100;
    let dry = pass("dry", Setup::Dry, true, g);
    let heard = pass("heard", Setup::Heard, true, g + A);
    let control = pass("heard-off", Setup::Heard, false, g + A);
    assert_eq!(dry.compensation, 0, "no plug-in, no compensation");
    assert_eq!(u64::from(heard.compensation), A, "the plug-in sets A = 960");
    assert_eq!(heard.onset, dry.onset, "on the beat heard ({} late)", heard.onset - dry.onset);
    assert_eq!(control.onset - dry.onset, 960, "control: the shift forced to zero lands it A late");
    // The automation refusal's seam: a HEARD take may be shifted from the press until D_L is
    // latched, then is placed with it (the switch on); with the switch off it is placed with no
    // shift and nothing is refused.
    assert_eq!(heard.outlooks, vec![ShiftOutlook::Possible, ShiftOutlook::Latched(960)], "switch on");
    assert_eq!(control.outlooks, vec![ShiftOutlook::KnownZero], "switch off");
    assert_eq!(dry.outlooks, vec![ShiftOutlook::KnownZero], "no plug-in in the plan at the press and D_L = 0: never refused");
}

/// MONITORED (the armed track monitored through its own latent plug-in): shift 0, so the take lands
/// exactly where it does with the switch off (today's placement, where the monitored sound sat).
/// Control: the HEARD take of the test above moves by 960 with the switch; this one does not move.
#[test]
fn a_monitored_take_is_placed_as_today() {
    let g = u64::from(IDLE + BEFORE_ONSET) * 256 + 100;
    let on = pass("monitored-on", Setup::Monitored, true, g + A);
    let off = pass("monitored-off", Setup::Monitored, false, g + A);
    assert_eq!(u64::from(on.compensation), A);
    assert_eq!(on.onset, off.onset, "MONITORED keeps today's placement");
}

/// The automation refusal's seam at a press in a session whose plan holds no delay (the ruling on
/// the zero-latency refusal: known unshifted when the compensation of the plan the Record starts
/// with is 0). A plug-in inserted host steps before the press, none of it presented yet, is in that plan: the take
/// may be shifted from the press (lookback 960), then is latched with it. One inserted during a
/// count-in, after the press, is not: the take is known unshifted from the press and its latch takes
/// the new delay, so the refusal begins at the latch (the known issue of a timing change during a
/// take: a ride written from the press to the latch stays where it was written).
#[test]
fn a_delay_in_the_plan_at_the_press_may_shift_the_take_and_one_added_after_it_refuses_from_the_latch() {
    let g = u64::from(IDLE + BEFORE_ONSET) * 256 + 100;
    let before = pass("delay-before-press", Setup::DelayBeforePress, true, g + A);
    assert_eq!(u64::from(before.compensation), A);
    assert_eq!(u64::try_from(before.lookback).unwrap(), A, "the plan the Record starts with holds the plug-in");
    assert_eq!(before.outlooks, vec![ShiftOutlook::Possible, ShiftOutlook::Latched(960)]);
    let g = u64::from(IDLE + COUNT_IN_BLOCKS - 25 + BEFORE_ONSET) * 256 + 100;
    let counted = pass("delay-in-count-in", Setup::DelayInCountIn, true, g + A);
    assert_eq!(u64::from(counted.compensation), A);
    assert_eq!(counted.lookback, 0, "no delay in the plan at the press");
    assert_eq!(counted.outlooks, vec![ShiftOutlook::KnownZero, ShiftOutlook::Latched(960)], "known unshifted until the latch takes 960");
}
