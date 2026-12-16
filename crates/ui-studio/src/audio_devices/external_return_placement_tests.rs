//! The External Instrument case the maintainer recorded by hand (2026-12-16, preview ff4a6d26;
//! coordination/owed-073-external-instrument-case.md): an External Instrument with a stored
//! latency C, its return recorded on a separate audio track. The mix delays every other path by C
//! so the return sounds in time; the recorded take must land on the note, as a take behind plug-in
//! latency does (exactly: ADR 0073's `a_heard_take_played_to_the_presented_beat_lands_on_it`
//! expects its sample exactly).
//!
//! The rig is the placement harness's scripted native ASIO driver (48 kHz, 256-frame blocks, a
//! device round trip of zero). The synth is modeled by its definition of C (ADR 0020 decision 2,
//! `transit_playback::external_probe`): a note sent at render frame R sounds on the return in the
//! live input block the plan reads while rendering R + C. Two passes, identical but for the
//! instrument: a zero-latency instrument whose note's onset is captured at frame G, and the
//! maintainer's instrument (22.8 ms) whose onset for the same note is captured at G + C. The
//! second take's onset must land where the first one's does.
//!
//! **Not met on this line (ignored, with the reason):** recording placement here applies no shift
//! to any take (the host writes `ResolvedPlacement::ZERO`, `host/recording.rs`; shifts are S6's),
//! and ADR 0073 rule 2.3 resolves this route (the armed track's input is the External
//! Instrument's return) to SENT with `s` = 0, "today's placement stands": the return lands at
//! `R + h`, C late in this rig. Reported to the coordinator as a gap in the design's coverage;
//! nothing is built for it here.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::path::PathBuf;
use transit_audio_backend as ab;
use transit_model::TrackId;

/// The maintainer's measured latency.
const LATENCY_MS: f32 = 22.8;

/// Blocks before the Record press, and from the press to the block whose input carries the
/// zero-latency instrument's onset.
const IDLE: u32 = 10;
const BEFORE_ONSET: u32 = 12;

fn new_track(t: &mut T, kind: &str, name: &str, format: Option<&str>) -> TrackId {
    let mut p = json!({"kind": kind, "name": name});
    if let Some(f) = format {
        p["format"] = json!(f);
    }
    TrackId(t.app.run("track.new", p).unwrap()["tracks"][0].as_u64().unwrap())
}

/// What one pass left: Main's compensation while it recorded, and where the take's onset sits on
/// the timeline (the clip's start plus the onset's file frame less the clip's source offset).
struct Landing {
    compensation: u32,
    onset: i64,
}

/// One pass: an External Instrument with `manual_ms` on "Synth", its return "In 1" recorded on
/// the armed audio track "Take"; the return's onset captured at device frame `onset_frame`.
fn pass(tag: &str, manual_ms: f32, onset_frame: u64) -> Landing {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new(&format!("external-return-placement-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let synth = new_track(&mut t, "instrument", "Synth", None);
    t.app
        .run(
            "instrument.external",
            json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": "In 1", "manual_ms": manual_ms}),
        )
        .unwrap();
    let take = new_track(&mut t, "audio", "Take", Some("stereo"));
    t.app.run("track.input", json!({"tracks": [take.0], "input": "In 1"})).unwrap();
    t.app.run("mix.record_arm", json!({"tracks": [take.0], "value": true})).unwrap();
    let mut block = 0u32;
    let mut compensation = 0;
    let mut run = |t: &mut T, n: u32, compensation: &mut u32| {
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
            t.frames(1);
            *compensation = (*compensation).max(t.app.engine.path_latency.engine);
        }
    };
    run(&mut t, IDLE, &mut compensation);
    t.app.run("transport.record", json!({})).unwrap();
    run(&mut t, 40, &mut compensation);
    t.app.run("transport.stop", json!({})).unwrap();
    run(&mut t, 15, &mut compensation);
    let folder = dir.join("Autosave").join(transit_engine::io::sanitize_name(&t.app.engine.session().name));
    let s = t.app.engine.session();
    let clips: Vec<_> = s.track(take).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).collect();
    assert_eq!(clips.len(), 1, "one take on Take: {tag}");
    let c = clips[0];
    let transit_model::ClipContent::Audio { source, offset, .. } = &c.content else { panic!("an audio take: {tag}") };
    let path = PathBuf::from(&s.source(*source).unwrap().path);
    let path = if path.is_absolute() { path } else { folder.join(path) };
    let (_, buffer) = transit_audio_io::decode(&std::fs::read(&path).unwrap(), Some("wav")).unwrap();
    let at = buffer.channels[0].iter().position(|x| x.abs() > 0.25).unwrap_or_else(|| panic!("the onset is in the take: {tag}"));
    Landing { compensation, onset: c.start + i64::try_from(at).unwrap() - offset }
}

/// The maintainer's setup: the onset of a 22.8 ms External Instrument's return, recorded on an
/// audio track, lands on the note, where a zero-latency instrument's onset for the same note
/// lands.
#[test]
#[ignore = "gap in ADR 0073's coverage, reported (coordination/owed-073-external-instrument-case.md): no shift on this line, and SENT gives an External Instrument's return s = 0"]
fn an_external_instruments_return_recorded_on_an_audio_track_lands_on_the_note() {
    let mut ext = transit_model::Insert::external("In 1");
    ext.external.as_mut().unwrap().manual_ms = Some(LATENCY_MS);
    let c = u64::from(ext.external.as_ref().unwrap().manual_frames(48_000).unwrap());
    assert_eq!(c, 1_094, "22.8 ms at 48 kHz");
    let g = u64::from(IDLE + BEFORE_ONSET) * 256 + 100;
    let zero = pass("zero", 0.0, g);
    let his = pass("his", LATENCY_MS, g + c);
    assert_eq!(zero.compensation, 0, "a zero-latency instrument adds no compensation");
    assert_eq!(u64::from(his.compensation), c, "the mix delays every other path by C, as on his build");
    assert_eq!(his.onset, zero.onset, "the return's onset lands on the note (C = {c}: {} late)", his.onset - zero.onset);
}
