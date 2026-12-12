//! `placement_matches_the_baseline` (ADR 0073 section 7): the proof every preparatory step S1 to
//! S5 owes, that the step changes nothing a musician can observe about where takes land. A fixed
//! set of passes is recorded through the scripted native ASIO driver (`asio_rig`), the input a
//! step per 256-frame block whose every sample is an exact 256th, for the three placement
//! references with a plan delay `A` of 2,400 samples (five 10 ms lookahead compressors): an audio
//! take, a MIDI take, a cycle pass with laps, a punch in on the fly, a pass with automation written
//! on the armed track, crash recovery killed at several points of a pass, and (through the engine,
//! which is where a punch range is placed until Autopunch lands) an Autopunch audio and MIDI pass.
//!
//! Each fixture prints one text snapshot: every clip of every track (playlist, start, length,
//! source offset) with its take file's samples as exact runs (so a take file must be the base's
//! sample for sample, not only its clip), every MIDI note and controller, every automation point,
//! the status line, and the write-order trace of the pass (from frame to frame: the recovery plan
//! written, the takes and journal it names, the journal's lines, the take files present). Nothing
//! in it depends on wall-clock time or the machine: frames are counted, journal and take file
//! names are not printed (a journal's name carries the time), and every number is an integer.
//!
//! **How a step uses it.** The snapshots of the base the steps build on are committed under
//! `placement_baseline/` next to this file; a step's head must print the same. Run
//! `cargo test -p transit-ui-studio placement_baseline`; a difference fails with both texts. To
//! record a baseline, run the same with `TRANSIT_PLACEMENT_BASELINE=write` on a `git archive` copy
//! of the base (this file and the folder copied in, built in a fresh target): the file uses
//! commands, frames and engine calls that the base has, so it builds there unchanged. A step that
//! intends a change (S5's press lead) records its new snapshot the same way and says which lines
//! changed and why. A step adds fixtures by adding a `Fixture` row.
//!
//! What this does not cover, and where it is covered: the audio callback's allocation and work
//! (`crates/playback/tests/publication_contract.rs`, unchanged by S1, run by the gate); a zero-shift
//! journal and plan read by a reader without the new fields
//! (`transit_engine::take_placement::tests`, and the base's own run of these fixtures: it reads
//! the plans and journals the head writes in the crash fixtures only if the gate runner points it
//! at them, see the result note).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::path::{Path, PathBuf};
use transit_audio_backend as ab;
use transit_model::TrackId;

/// The references, as the track configurations that resolve to them (ADR 0073 rule 3.1's `Auto`
/// defaults and section 2.3's route rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reference {
    /// An armed audio track not monitored through transit (Monitor Armed Tracks off); the plan's
    /// delay comes from another track's inserts.
    Heard,
    /// An armed audio track monitored through its own latent inserts, and an armed instrument.
    Monitored,
    /// An armed audio track whose input is the return of an External Instrument in the session.
    Sent,
}

/// What a fixture records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    Audio,
    Midi,
    Cycle,
    PunchOnTheFly,
    Automation,
    /// Killed `n` duplex blocks after the Record, then recovered from the autosave folder.
    Crash(u32),
}

const REFERENCES: [Reference; 3] = [Reference::Heard, Reference::Monitored, Reference::Sent];
const PASSES: [Pass; 8] =
    [Pass::Audio, Pass::Midi, Pass::Cycle, Pass::PunchOnTheFly, Pass::Automation, Pass::Crash(3), Pass::Crash(12), Pass::Crash(25)];

/// One driver cycle per frame, as a duplex ASIO driver calls back: the capture block (every
/// sample `signal(block)`), then the render block, then the frame.
fn run_duplex(t: &mut T, driver: &ab::fake::FakeBackend, n: usize, block: &mut u32) {
    for _ in 0..n {
        let value = signal(*block);
        *block += 1;
        std::thread::scope(|s| {
            s.spawn(|| {
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                assert!(driver.pump_capture(256, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 2 }));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, ab::Stamp::INVALID, &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            });
        });
        t.frames(1);
    }
}

/// A step per block, `(block % 255 + 1) / 256`: exact in every sample format a take is written in.
fn signal(block: u32) -> f32 {
    f32::from(u8::try_from(block % 255).unwrap_or(0) + 1) / 256.0
}

/// The plan delay's inserts: five compressors with 10 ms of lookahead, 480 samples each at 48 kHz.
fn latent_inserts(t: &mut T, track: TrackId) {
    let s = t.app.engine.session_mut();
    s.edit.delay_compensation = true;
    let m = &mut s.track_mut(track).unwrap().mixer;
    for slot in 0..5 {
        let mut ins = transit_model::Insert::new("compressor");
        ins.params.insert("lookahead".into(), 10.0);
        m.inserts[slot] = Some(ins);
    }
}

fn new_track(t: &mut T, kind: &str, name: &str) -> TrackId {
    TrackId(t.app.run("track.new", json!({"kind": kind, "name": name})).unwrap()["tracks"][0].as_u64().unwrap())
}

/// The session of a reference: a "Bed" audio track, the armed "Take" audio track (and for MIDI
/// passes the armed "Keys"), configured as the reference resolves.
struct Rig {
    t: T,
    driver: ab::fake::FakeBackend,
    dir: transit_test_support::TestDir,
    take: TrackId,
    keys: Option<TrackId>,
    block: u32,
    trace: Vec<String>,
}

fn rig(reference: Reference, midi: bool, tag: &str) -> Rig {
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new(&format!("placement-baseline-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let bed = new_track(&mut t, "audio", "Bed");
    let take = new_track(&mut t, "audio", "Take");
    match reference {
        Reference::Heard => {
            latent_inserts(&mut t, bed);
            t.app.run("options.monitor_armed", json!({"value": false})).unwrap();
        }
        Reference::Monitored => {
            latent_inserts(&mut t, take);
            t.app.run("options.monitor_armed", json!({"value": true})).unwrap();
        }
        Reference::Sent => {
            latent_inserts(&mut t, bed);
            let synth = new_track(&mut t, "instrument", "Synth");
            t.app
                .run(
                    "instrument.external",
                    json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": "In 1", "manual_ms": 5.0}),
                )
                .unwrap();
            t.app.run("track.input", json!({"tracks": [take.0], "input": "In 1"})).unwrap();
        }
    }
    let keys = midi.then(|| new_track(&mut t, if reference == Reference::Monitored { "instrument" } else { "midi" }, "Keys"));
    let armed: Vec<u64> = std::iter::once(take.0).chain(keys.map(|k| k.0)).collect();
    t.app.run("mix.record_arm", json!({"tracks": armed, "value": true})).unwrap();
    Rig { t, driver, dir, take, keys, block: 0, trace: Vec::new() }
}

impl Rig {
    /// `n` duplex blocks, the write-order trace read after each.
    fn run(&mut self, n: usize) {
        for _ in 0..n {
            run_duplex(&mut self.t, &self.driver, 1, &mut self.block);
            self.observe();
        }
    }

    fn cmd(&mut self, id: &str, p: Value) {
        self.t.app.run(id, p).unwrap_or_else(|e| panic!("{id}: {e}"));
        self.trace.push(format!("block {}: {id}", self.block));
    }

    /// What the pass has written so far, recorded when it changes: the recovery plans and what
    /// they name, the journals' lines, the take files present.
    fn observe(&mut self) {
        // Both writers flush here, so what is on disk after a block never depends on the time a
        // frame took (the journal otherwise flushes every 250 ms of wall-clock time).
        if let Some(j) = self.t.app.midi_journal.as_mut() {
            let _ = j.flush();
        }
        if let Some(a) = self.t.app.autosaver.as_ref() {
            let _ = a.flush();
        }
        let line = format!("block {}: {}", self.block, written(&self.dir.join("Autosave")));
        if self.trace.last().map(|l| l.split_once(": ").map(|(_, w)| w.to_string())) != Some(line.split_once(": ").map(|(_, w)| w.to_string())) {
            self.trace.push(line);
        }
    }

    /// Notes on the Keys track, `(offset since the latch, pitch, on)`.
    fn play(&mut self, notes: &[(u64, u8, bool)]) {
        let Some(keys) = self.keys else { return };
        let latch = self.t.app.player.as_ref().unwrap().midi_recording_latch().expect("the MIDI pass latched").output_frame;
        for &(offset, key, on) in notes {
            let message = if on {
                transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
            } else {
                transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
            };
            let ev = transit_playback::midi_capture::CapturedEvent { frame: latch + offset, track: keys, channel: 0, message, approximate: false };
            self.t.app.player.as_ref().unwrap().inject_midi_capture(ev);
        }
    }
}

/// The files of the autosave folder that a pass writes, in a form with no names or times.
fn written(root: &Path) -> String {
    let mut plans = Vec::new();
    let (mut journals, mut wavs) = (Vec::new(), 0);
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == "recording.json") {
                let v: Value = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
                plans.push(format!(
                    "plan(takes {}, journal {}, placed {})",
                    v["takes"].as_array().map_or(0, Vec::len),
                    !v["midi_journal"].is_null(),
                    v["midi_placed"].as_bool().unwrap_or(false)
                ));
            } else if p.extension().is_some_and(|x| x == "midijournal") {
                journals.push(std::fs::read_to_string(&p).map_or(0, |s| s.lines().count()));
            } else if p.extension().is_some_and(|x| x == "wav") {
                wavs += 1;
            }
        }
    }
    format!("{} journals {journals:?} wavs {wavs}", plans.join(" "))
}

/// The samples of channel 1 of `path` as runs of (value in 256ths, frames); a sample that is not
/// an exact 256th is printed as its bits, so a changed sample is never rounded onto a step.
fn runs(path: &Path) -> String {
    let Ok(bytes) = std::fs::read(path) else { return "unreadable".into() };
    let Ok((_, buffer)) = transit_audio_io::decode(&bytes, Some("wav")) else { return "undecodable".into() };
    let mut out: Vec<(String, usize)> = Vec::new();
    for sample in buffer.channels.first().map(Vec::as_slice).unwrap_or_default() {
        let scaled = sample * 256.0;
        let v = if scaled.to_bits() == scaled.trunc().to_bits() { format!("{}", scaled as i32) } else { format!("bits{:08x}", sample.to_bits()) };
        match out.last_mut() {
            Some((last, n)) if *last == v => *n += 1,
            _ => out.push((v, 1)),
        }
    }
    out.iter().map(|(v, n)| format!("{v}x{n}")).collect::<Vec<_>>().join(" ")
}

/// Every track's clips (with their files' samples), MIDI and automation, in session order.
/// `killed`: the session recovered after a kill, whose take files hold what the take writer had
/// written by then. That writer polls its input every 10 ms of wall-clock time, so how far a file
/// reached at the kill is the machine's, not the pass's: such a clip prints its start, offset, its
/// file's first step and whether it covers exactly what the file holds, never its length.
fn session_text(s: &transit_model::Session, folder: &Path, killed: bool) -> String {
    let mut out = String::new();
    for tr in &s.tracks {
        out.push_str(&format!("track {} {:?} active playlist {}\n", tr.name, tr.kind, tr.active_playlist));
        for (p, pl) in tr.playlists.iter().enumerate() {
            let mut clips = pl.clips.clone();
            clips.sort_by_key(|c| (c.start, c.id.0));
            for c in &clips {
                match &c.content {
                    transit_model::ClipContent::Audio { source, offset, .. } => {
                        let path = s.source(*source).map(|x| PathBuf::from(&x.path)).unwrap_or_default();
                        let path = if path.is_absolute() { path } else { folder.join(path) };
                        let text = runs(&path);
                        if killed {
                            let first = text.split(' ').next().unwrap_or_default().split('x').next().unwrap_or_default().to_string();
                            let held: i64 = text.split(' ').filter_map(|r| r.rsplit('x').next()?.parse::<i64>().ok()).sum();
                            let covers = c.length + offset == held;
                            out.push_str(&format!(
                                "  p{p} audio at {} off {} name {}: first {first} covers the file {covers}\n",
                                c.start, offset, c.name
                            ));
                        } else {
                            out.push_str(&format!("  p{p} audio at {} len {} off {} name {}: {text}\n", c.start, c.length, offset, c.name));
                        }
                    }
                    transit_model::ClipContent::Midi { sequence: seq } => {
                        out.push_str(&format!("  p{p} midi at {} len {} name {}\n", c.start, c.length, c.name));
                        for n in &seq.notes {
                            out.push_str(&format!(
                                "    note {} at {} len {} vel {}/{}\n",
                                n.pitch, n.start, n.length, n.velocity, n.release_velocity
                            ));
                        }
                        for x in &seq.ctrls {
                            out.push_str(&format!("    ctrl {:?} at {} = {}\n", x.kind, x.tick, x.value));
                        }
                    }
                }
            }
        }
        for lane in &tr.automation {
            let pts: Vec<String> = lane.points.iter().map(|p| format!("{}:{:08x}", p.at, p.value.to_bits())).collect();
            out.push_str(&format!("  auto {:?} {}\n", lane.param, pts.join(" ")));
        }
    }
    let unplaced: Vec<String> = s.unplaced_takes.iter().map(|u| u.to_string()).collect();
    out.push_str(&format!("unplaced {}\n", unplaced.len()));
    out
}

/// Records one fixture and prints its snapshot.
fn record(reference: Reference, pass: Pass) -> String {
    let midi = matches!(pass, Pass::Midi | Pass::Crash(_));
    let tag = format!("{reference:?}-{pass:?}").to_lowercase().replace(['(', ')'], "");
    let mut r = rig(reference, midi, &tag);
    r.run(10);
    match pass {
        Pass::Cycle => r.cmd("transport.loop", json!({"start": 0, "end": 7_680, "enabled": true})),
        Pass::Automation => r.cmd("mix.automation_mode", json!({"tracks": [r.take.0], "mode": "write"})),
        _ => {}
    }
    if pass == Pass::PunchOnTheFly {
        r.cmd("transport.play", json!({"from": 0}));
        r.run(10);
    }
    r.cmd("transport.record", json!({}));
    let recording = match pass {
        Pass::Cycle => 70,
        Pass::Crash(n) => usize::try_from(n).unwrap(),
        _ => 25,
    };
    let mut played = false;
    for k in 0..recording {
        r.run(1);
        // Played once the MIDI pass has latched, so the offsets are since its latch.
        if !played && r.keys.is_some() && r.t.app.player.as_ref().and_then(|p| p.midi_recording_latch()).is_some() {
            r.play(&[(100, 60, true), (2_000, 60, false), (3_000, 64, true)]);
            r.trace.push(format!("block {}: notes played", r.block));
            played = true;
        }
        if pass == Pass::Automation {
            let v = -30.0 + k as f32 * 0.5;
            r.t.app.set_value_merged(crate::fine::Target::Fader(r.take), v, None).unwrap();
        }
    }
    let folder = r.dir.join("Autosave").join(transit_engine::io::sanitize_name(&r.t.app.engine.session().name));
    if let Pass::Crash(_) = pass {
        // The process dies here: nothing is finalized, nothing more is written.
        r.observe();
        let root = r.dir.join("Autosave");
        let Rig { mut t, dir, trace, .. } = r;
        // The autosave writer ends with what it had written (its folder lock goes with it, as
        // with the process); the rest of the app is never dropped, so nothing is finalized.
        drop(t.app.autosaver.take());
        std::mem::forget(t);
        let mut text = format!("{reference:?} {pass:?}\nwrites\n{}\n", trace.join("\n"));
        let mut left = transit_engine::autosave::leftovers(&root);
        left.sort_by_key(|l| l.dir.clone());
        for l in &left {
            let mut e = transit_engine::Engine::default();
            match transit_engine::autosave::recover(&mut e, l) {
                Ok(rec) => {
                    text.push_str(&format!("recovered refused {:?} missing {}\n", rec.refused.is_some(), rec.missing.len()));
                    text.push_str(&session_text(e.session(), &folder, true));
                    let said: Vec<String> = e.messages_since(0).iter().map(ToString::to_string).collect();
                    text.push_str(&format!("said {said:?}\n"));
                }
                Err(err) => text.push_str(&format!("recovery failed: {err}\n")),
            }
        }
        drop(dir);
        return text;
    }
    r.cmd("transport.stop", json!({}));
    r.run(15);
    let status = r.t.app.status.to_string();
    format!("{reference:?} {pass:?}\nwrites\n{}\nstatus {status}\n{}", r.trace.join("\n"), session_text(r.t.app.engine.session(), &folder, false))
}

/// An Autopunch pass as the engine places a plan with a punch range (until ADR 0069's Autopunch
/// lands on the base, the protocol plan's and crash recovery's path): a take file of the same
/// exact steps over 30 blocks, latched at 24,000 with the range [26,000, 30,000), and its MIDI.
fn autopunch() -> String {
    let dir = transit_test_support::TestDir::new("placement-baseline-autopunch");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = transit_engine::Engine::default();
    let take = TrackId(e.execute("track.new", &json!({"name": "Take", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let keys = TrackId(e.execute("track.new", &json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
    let path = dir.join("Take_01.wav");
    let frames: Vec<f32> = (0..30u32).flat_map(|b| std::iter::repeat_n(signal(b), 256)).collect();
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames.len() as u64).unwrap();
    bytes.extend(frames.iter().flat_map(|v| v.to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    // Built from JSON so the same file reads at the base and at a head with more plan fields.
    let plan: transit_engine::io::Recording = serde_json::from_value(json!({
        "start": 24_000, "pass": null, "punch": {"start": 26_000, "end": 30_000}, "rate": 48_000,
        "takes": [{"track": take.0, "path": path, "channels": 1}], "count_in": 0
    }))
    .unwrap();
    let placed = transit_engine::io::place_pass(&mut e, &plan, vec![(take, path.clone())], true, None);
    let ev = |offset, msg| transit_engine::midi_take::RecEvent { track: keys, channel: 0, offset, msg };
    use transit_engine::midi_take::Msg;
    let events = [
        ev(1_000, Msg::NoteOn { pitch: 60, velocity: 90 }),
        ev(2_500, Msg::NoteOn { pitch: 62, velocity: 90 }),
        ev(3_000, Msg::NoteOff { pitch: 60, velocity: 0 }),
        ev(5_000, Msg::NoteOff { pitch: 62, velocity: 0 }),
        ev(7_000, Msg::NoteOn { pitch: 64, velocity: 90 }),
    ];
    let midi = transit_engine::midi_take::place_midi_recording_wrapping(&mut e, &plan, &events, 7_680, None);
    let said: Vec<String> = e.messages_since(0).iter().map(ToString::to_string).collect();
    format!("autopunch audio {} midi {}\n{}said {said:?}\n", placed.audio.len(), midi.len(), session_text(e.session(), &dir, false))
}

fn baseline_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/audio_devices/placement_baseline")
}

/// Compares a fixture's snapshot with the base's, or records it with
/// `TRANSIT_PLACEMENT_BASELINE=write`.
fn matches_the_baseline(name: &str, text: &str) -> Result<(), String> {
    let file = baseline_dir().join(format!("{name}.txt"));
    if std::env::var("TRANSIT_PLACEMENT_BASELINE").is_ok_and(|v| v == "write") {
        std::fs::create_dir_all(baseline_dir()).unwrap();
        std::fs::write(&file, text).unwrap();
        return Ok(());
    }
    let want = std::fs::read_to_string(&file).map_err(|e| format!("{name}: no baseline at {} ({e}); record it on the base", file.display()))?;
    let want = want.replace("\r\n", "\n");
    if want == text {
        Ok(())
    } else {
        let first = want.lines().zip(text.lines()).position(|(a, b)| a != b).unwrap_or(want.lines().count().min(text.lines().count()));
        Err(format!("{name}: differs from the baseline at line {}:\n--- base\n{want}\n--- head\n{text}", first + 1))
    }
}

/// The harness: every fixture through the rig, each compared with the base's snapshot. Every
/// difference is reported, not only the first.
#[test]
fn placement_matches_the_baseline() {
    let mut failures = Vec::new();
    for reference in REFERENCES {
        for pass in PASSES {
            let name = format!("{reference:?}-{pass:?}").to_lowercase().replace(['(', ')'], "");
            if let Err(why) = matches_the_baseline(&name, &record(reference, pass)) {
                failures.push(why);
            }
        }
    }
    if let Err(why) = matches_the_baseline("autopunch", &autopunch()) {
        failures.push(why);
    }
    assert!(failures.is_empty(), "{} fixture(s) differ from the base:\n{}", failures.len(), failures.join("\n\n"));
}
