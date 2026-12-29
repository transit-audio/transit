//! `placement_matches_the_baseline` (ADR 0073 section 7): the proof every preparatory step S1 to
//! S5 owes, that the step changes nothing a musician can observe about where takes land. Passes
//! are recorded through the scripted native ASIO driver (`asio_rig`): the input a step per
//! 256-frame block whose every sample is an exact 256th, a plan delay `A` of 2,400 samples (five
//! 10 ms lookahead compressors, threshold 0 dB so they delay and never change a sample), for the
//! three placement references. Every pass goes through the host: an audio take, a MIDI take, a
//! cycle pass with laps, a punch in on the fly, a pass with automation written on the armed track,
//! an Autopunch pass (the host's plan given a punch range while it records, as Autopunch does), a
//! count-in with a pickup, and crash recovery killed before the latch and at three points after
//! it; the audio and MIDI passes also on a validated device clock.
//!
//! Each fixture prints one text snapshot: every clip of every track (playlist, start, length,
//! source offset) with its take file byte for byte (length and FNV-1a of the whole file) and
//! both channels' samples as exact runs; every MIDI note and controller in stored order (the
//! events sit off the 25-sample tick grid and two controllers share a tick, so a move of one
//! sample or a reorder shows); every automation point; the monitored output of both channels,
//! from the first block to the last; the status line; and the write-order trace (block by block:
//! the recovery plans and what they name, the journal's event lines, the take files present).
//! **What is compared and what is not:** the journal's render-overrun marks (`{"overrun":..}`
//! lines, ADR 0029: a block in which a render worker's strip was silence while the pass recorded)
//! are NOT counted in the trace: whether a worker overruns depends on the machine's load, not on
//! placement, so a count of them is never an expectation. They are reported on standard error
//! (`--nocapture` shows them) per fixture. Every other journal line (the header and every event
//! record) is counted and compared. Nothing else depends on wall-clock time or the machine: frames are counted, the journal and autosave
//! writers are flushed every block, a crash stops the take writer through a join
//! (`Recorder::kill_writer_for_test`), names carrying times are not printed, and every number is
//! an integer or an exact sample.
//!
//! **How a step uses it.** The base's snapshots are committed under `placement_baseline/`; a
//! step's head must print the same: `cargo test -p transit-ui-studio --lib -- placement_baseline`.
//! A difference fails, printing each differing fixture's first differing line and both texts. To
//! record a base, run the same with `TRANSIT_PLACEMENT_BASELINE=write` on the base with this file
//! and the take writer's test hook applied (they build there unchanged), in a target that never
//! built the head; write mode writes and then FAILS, so no run that writes is ever green. A chain
//! guards a step that intends no change with `git diff --exit-code <base> --
//! crates/ui-studio/src/audio_devices/placement_baseline/`. A step that intends a change (S5's
//! press lead) records its new snapshots the same way and lists every changed line with its reason.
//!
//! Not covered here, and where: the audio callback's allocation and work
//! (`crates/playback/tests/publication_contract.rs`); the order of writes within one block (a
//! recording fake of the writes is step S2's, the first step that adds a write); readers that
//! predate the new fields (`transit_engine::take_placement::tests`, `tests_placement_recovery`,
//! `transit_model`'s `placement_setting`).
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
    Autopunch,
    CountIn,
    /// Killed `n` duplex blocks after the Record (0: before the latch), then recovered.
    Crash(u32),
}

/// The device clock the driver's stamps give: none (the latch falls back to the duplex ordinal and
/// the take is approximate) or a validated one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    Degraded,
    Validated,
}

/// Every fixture: (reference, pass, clock).
fn fixtures() -> Vec<(Reference, Pass, Clock)> {
    let mut out = Vec::new();
    for r in [Reference::Heard, Reference::Monitored, Reference::Sent] {
        for p in [
            Pass::Audio,
            Pass::Midi,
            Pass::Cycle,
            Pass::PunchOnTheFly,
            Pass::Automation,
            Pass::Autopunch,
            Pass::Crash(0),
            Pass::Crash(3),
            Pass::Crash(12),
            Pass::Crash(25),
        ] {
            out.push((r, p, Clock::Degraded));
        }
        out.push((r, Pass::Audio, Clock::Validated));
        out.push((r, Pass::Midi, Clock::Validated));
    }
    out.push((Reference::Heard, Pass::CountIn, Clock::Degraded));
    out
}

fn name(r: Reference, p: Pass, c: Clock) -> String {
    let clock = if c == Clock::Validated { "-validated" } else { "" };
    format!("{r:?}-{p:?}{clock}").to_lowercase().replace(['(', ')'], "")
}

/// A step per block, `(block % 255 + 1) / 256`: exact in every sample format a take is written in.
fn signal(block: u32) -> f32 {
    f32::from(u8::try_from(block % 255).unwrap_or(0) + 1) / 256.0
}

/// The pass identity every fixture's pass takes (see [`rig`]).
const PASS_ID: u128 = 0x0073_0005_0000_0000_0000_0000_0000_0001;

/// The host time of the first block's callbacks on a validated clock.
const T0: u64 = 1_000_000_000;

/// 256 frames at 48 kHz, in nanoseconds, truncated per block (under 1 ns of jitter).
fn block_ns(block: u32) -> i64 {
    i64::from(block) * 256 * 1_000_000_000 / 48_000
}

/// A validated stamp, as a driver reporting its own clock gives it: the output presented 2 ms
/// after its callback, the input captured 1 ms before.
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

/// The plan delay's inserts: five compressors with 10 ms of lookahead, 480 samples each at 48 kHz,
/// threshold 0 dB, so the path is delayed and no sample changes.
fn latent_inserts(t: &mut T, track: TrackId) {
    let s = t.app.engine.session_mut();
    s.edit.delay_compensation = true;
    let m = &mut s.track_mut(track).unwrap().mixer;
    for slot in m.inserts.iter_mut().take(5) {
        let mut ins = transit_model::Insert::new("compressor");
        ins.params.insert("lookahead".into(), 10.0);
        ins.params.insert("threshold".into(), 0.0);
        *slot = Some(ins);
    }
}

fn new_track(t: &mut T, kind: &str, name: &str, format: Option<&str>) -> TrackId {
    let mut p = json!({"kind": kind, "name": name});
    if let Some(f) = format {
        p["format"] = json!(f);
    }
    TrackId(t.app.run("track.new", p).unwrap()["tracks"][0].as_u64().unwrap())
}

/// The session of a reference: a "Bed" audio track, the armed stereo "Take" audio track (and for
/// MIDI passes the armed "Keys", muted so its instrument adds nothing to the output), configured
/// as the reference resolves.
struct Rig {
    t: T,
    driver: ab::fake::FakeBackend,
    dir: transit_test_support::TestDir,
    clock: Clock,
    take: TrackId,
    keys: Option<TrackId>,
    block: u32,
    trace: Vec<String>,
    /// The monitored output, both channels, every block.
    out: [Vec<f32>; 2],
    /// A validated clock's stepped host time, installed for the clocks this thread starts.
    host: Option<(transit_playback::device_clock::stepped::HostClock, transit_playback::device_clock::stepped::Installed)>,
    /// Input blocks pumped with an invalid stamp (every input block of a degraded clock) into the
    /// input stream open now: what its clock's worker has counted once it took them all
    /// ([`Rig::input_pumped`]).
    unstamped: u64,
    /// Input streams the driver had opened when the last such block was pumped: a reopened input
    /// has a new clock, which counts from nothing.
    input_opens: usize,
}

fn rig(reference: Reference, midi: bool, clock: Clock, tag: &str) -> Rig {
    // Installed before the devices open, so their clocks read the stepped host time.
    let host = (clock == Clock::Validated).then(|| {
        let c = transit_playback::device_clock::stepped::HostClock::new(T0);
        let installed = transit_playback::device_clock::stepped::install(&c);
        (c, installed)
    });
    let driver = scarlett_driver();
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    let dir = transit_test_support::TestDir::new(&format!("placement-baseline-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    t.app.autosave_dir = Some(dir.join("Autosave"));
    let bed = new_track(&mut t, "audio", "Bed", None);
    let take = new_track(&mut t, "audio", "Take", Some("stereo"));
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
            let synth = new_track(&mut t, "instrument", "Synth", None);
            t.app
                .run(
                    "instrument.external",
                    json!({"track": synth.0, "port": {"backend": "winmm", "name": "Synth Out"}, "channel": 1, "return": "In 1", "manual_ms": 5.0}),
                )
                .unwrap();
            t.app.run("mix.mute", json!({"tracks": [synth.0], "value": true})).unwrap();
            t.app.run("track.input", json!({"tracks": [take.0], "input": "In 1"})).unwrap();
        }
    }
    let keys = midi.then(|| new_track(&mut t, if reference == Reference::Monitored { "instrument" } else { "midi" }, "Keys", None));
    if let Some(k) = keys {
        t.app.run("mix.mute", json!({"tracks": [k.0], "value": true})).unwrap();
    }
    let armed: Vec<u64> = std::iter::once(take.0).chain(keys.map(|k| k.0)).collect();
    t.app.run("mix.record_arm", json!({"tracks": armed, "value": true})).unwrap();
    // A fixed pass identity for the fixture's pass: a punch take's file carries it in its origin
    // descriptor (ADR 0073 amendment 2026-12-13, part 2), so the file's bytes, which the snapshot
    // hashes whole, do not depend on a random mint.
    t.app.test_pass_ids.push_back(Ok(transit_model::PassId::from_bits(PASS_ID)));
    Rig { t, driver, dir, clock, take, keys, block: 0, trace: Vec::new(), out: [Vec::new(), Vec::new()], host, unstamped: 0, input_opens: 0 }
}

impl Rig {
    /// Every pump of this rig calls it after an input block stamped as `clock` stamps: the rig
    /// keeps up with the input clock's worker. The rig pumps blocks far faster than a device
    /// delivers them, and a worker scheduled late would find its lane full: the observations of
    /// the blocks pumped meanwhile are dropped, and a start latched among them is refused, its
    /// take kept unplaced (`placement_rig`, #878). A degraded clock's blocks are counted and
    /// waited for there, per input stream, while the host has an input clock to wait for (none
    /// once it has given up a dead input, whose driver may go on calling back); a validated
    /// clock's are waited for one by one ([`Self::wait_for_the_clocks`]).
    #[track_caller]
    fn input_pumped(&mut self, clock: Clock) {
        if clock != Clock::Degraded {
            return;
        }
        let opens = self.driver.opens().iter().filter(|(direction, _)| *direction == ab::Direction::Input).count();
        if opens != self.input_opens {
            (self.input_opens, self.unstamped) = (opens, 0);
        }
        self.unstamped += 1;
        if self.t.app.recorder.as_mut().and_then(transit_playback::record::Recorder::clock_report).is_some() {
            super::placement_rig::keep_up_with_the_input_clock(&mut self.t, self.unstamped);
        }
    }

    /// `n` duplex blocks, as a duplex ASIO driver calls back (capture, then render, then the
    /// frame), the output kept and the write-order trace read after each.
    fn run(&mut self, n: usize) {
        for _ in 0..n {
            let (value, block, clock) = (signal(self.block), self.block, self.clock);
            if let Some((host, _)) = &self.host {
                host.set(T0 + u64::try_from(block_ns(block)).unwrap_or(0) + 1_000_000);
            }
            let driver = &self.driver;
            let out = std::thread::scope(|s| {
                s.spawn(|| {
                    // A validated clock on the output side too: the callback (this thread) presents
                    // output frame `f` at `T0 + 2 ms + f / 48 kHz`, as the output stamps say.
                    if clock == Clock::Validated {
                        transit_playback::Player::present_device_free_by_frame(Some(T0 + 2_000_000));
                    }
                    let data = [value; 512];
                    let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                    let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                    assert!(driver.pump_capture(256, stamp(clock, block, false), format, source));
                    let mut out = [0.0f32; 512];
                    driver.pump_render(256, stamp(clock, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
                    out
                })
                .join()
                .unwrap()
            });
            for frame in out.as_chunks::<2>().0 {
                self.out[0].push(frame[0]);
                self.out[1].push(frame[1]);
            }
            self.block += 1;
            self.input_pumped(clock);
            self.wait_for_the_clocks();
            self.t.frames(1);
            self.observe();
        }
    }

    /// On a validated clock: waits until the output's and the input's maintained clocks have a map
    /// that observed the block just pumped (their workers are threads; the stepped host time
    /// stands still meanwhile, so the wait decides only when, never what), as the device-clock
    /// tests do. A stall bound only ends a hung wait.
    fn wait_for_the_clocks(&mut self) {
        // A fit needs 100 ms of blocks (19 at 256 frames) before any map exists.
        if self.host.is_none() || self.block < 24 {
            return;
        }
        let frames = u64::from(self.block) * 256;
        let observed =
            |r: Option<transit_playback::device_clock::ClockReport>| r.and_then(|r| r.map).is_some_and(|m| *m.frame_range().end() >= frames + 4_800);
        // The shared stall guard (transit_rt::testing::stall, a deadlock bound no healthy run
        // reaches) polls the two reports; this helper reads no clock itself.
        let (player, recorder) = (self.t.app.player.as_ref(), &mut self.t.app.recorder);
        transit_rt::testing::stall::until("the validated device clocks observe the block just pumped", || {
            observed(player.and_then(transit_playback::Player::clock_report)) && recorder.as_mut().is_none_or(|r| observed(r.clock_report()))
        });
    }

    fn cmd(&mut self, id: &str, p: Value) {
        self.t.app.run(id, p).unwrap_or_else(|e| panic!("{id}: {e}"));
        self.trace.push(format!("block {}: {id}", self.block));
    }

    /// What the pass has written so far, recorded when it changes: the recovery plans and what
    /// they name, the journals' lines, the take files present. Both writers flush here, so what is
    /// on disk after a block never depends on the time a frame took (the journal otherwise flushes
    /// every 250 ms of wall-clock time).
    fn observe(&mut self) {
        if let Some(j) = self.t.app.midi_journal.as_mut() {
            let _ = j.flush();
        }
        if let Some(a) = self.t.app.autosaver.as_ref() {
            let _ = a.flush();
        }
        let (now, overruns) = written(&self.dir.join("Autosave"));
        if overruns.iter().any(|&n| n > 0) {
            eprintln!("placement harness: block {}: render-overrun marks {overruns:?} (reported, not compared)", self.block);
        }
        let last = self.trace.iter().rev().find_map(|l| l.split_once(": w ").map(|(_, w)| w.to_string()));
        if last.as_deref() != Some(now.as_str()) {
            self.trace.push(format!("block {}: w {now}", self.block));
        }
    }

    /// The MIDI events of every MIDI fixture on the Keys track, offsets since the latch, off the
    /// 25-sample tick grid: a note at 112 (tick 4.48) and one at 113 (4.52), so a move of one
    /// sample either way changes a tick; two controllers at one tick (1,013 and 1,014 are both
    /// tick 41), so a reorder shows; a note left held to the end.
    fn play(&mut self) {
        let Some(keys) = self.keys else { return };
        let latch = self.t.app.player.as_ref().unwrap().midi_recording_latch().expect("the MIDI pass latched").output_frame;
        use transit_mix::{Message, NoteId};
        let on = |key| Message::NoteOn { key, velocity: 100, id: NoteId::NONE };
        let off = |key| Message::NoteOff { key, velocity: 0, id: NoteId::NONE };
        let events = [
            (112, on(60)),
            (113, on(62)),
            (1_013, Message::Control { cc: 1, value: 40 }),
            (1_014, Message::Control { cc: 1, value: 41 }),
            (2_012, off(60)),
            (2_637, off(62)),
            (3_013, on(64)),
        ];
        for (offset, message) in events {
            let ev = transit_playback::midi_capture::CapturedEvent {
                frame: latch + offset,
                track: keys,
                channel: 0,
                message,
                approximate: false,
                lead: 0,
                tempo_shift: 0,
                unmapped: false,
                press: false,
                ticket: 0,
            };
            self.t.app.player.as_ref().unwrap().inject_midi_capture(ev);
        }
        self.trace.push(format!("block {}: notes played", self.block));
    }

    /// Plays the MIDI once the pass has latched.
    fn play_once_latched(&mut self, played: &mut bool) {
        if !*played && self.keys.is_some() && self.t.app.player.as_ref().and_then(|p| p.midi_recording_latch()).is_some() {
            self.play();
            *played = true;
        }
    }
}

/// The files of the autosave folder that a pass writes, in a form with no names or times.
/// What the pass has written: the compared text (plans, each journal's lines without its overrun
/// marks, take files) and each journal's overrun marks, which are reported but never compared.
fn written(root: &Path) -> (String, Vec<usize>) {
    let mut plans = Vec::new();
    let (mut journals, mut overruns, mut wavs) = (Vec::new(), Vec::new(), 0);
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
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                let marks = text.lines().filter(|l| l.starts_with("{\"overrun\"")).count();
                journals.push(text.lines().count() - marks);
                overruns.push(marks);
            } else if p.extension().is_some_and(|x| x == "wav") {
                wavs += 1;
            }
        }
    }
    (format!("{} journals {journals:?} wavs {wavs}", plans.join(" ")), overruns)
}

/// Samples as runs of (value in 256ths, count); a sample that is not an exact 256th is printed as
/// its bits, so a changed sample is never rounded onto a step.
fn sample_runs(samples: &[f32]) -> String {
    let mut out: Vec<(String, usize)> = Vec::new();
    for sample in samples {
        let scaled = sample * 256.0;
        let v = if scaled.to_bits() == scaled.trunc().to_bits() { format!("{}", scaled as i32) } else { format!("bits{:08x}", sample.to_bits()) };
        match out.last_mut() {
            Some((last, n)) if *last == v => *n += 1,
            _ => out.push((v, 1)),
        }
    }
    out.iter().map(|(v, n)| format!("{v}x{n}")).collect::<Vec<_>>().join(" ")
}

/// The monitored output as runs; past 1,500 runs (non-exact samples, as a click's are) the count
/// of runs and FNV-1a of every sample's bits instead.
fn output_runs(samples: &[f32]) -> String {
    let runs = sample_runs(samples);
    let n = runs.split(' ').count();
    if n <= 1_500 {
        return runs;
    }
    let bits: Vec<u8> = samples.iter().flat_map(|s| s.to_bits().to_le_bytes()).collect();
    format!("{n} runs fnv {:016x}", fnv(&bits))
}

/// FNV-1a over `bytes`.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// A take file byte for byte (length and hash of every byte, header included) and each channel's
/// samples as runs.
fn file_text(path: &Path) -> String {
    let Ok(bytes) = std::fs::read(path) else { return "unreadable".into() };
    let Ok((_, buffer)) = transit_audio_io::decode(&bytes, Some("wav")) else { return "undecodable".into() };
    let channels: Vec<String> = buffer.channels.iter().enumerate().map(|(c, s)| format!("ch{} {}", c + 1, sample_runs(s))).collect();
    format!("bytes {} fnv {:016x} {}", bytes.len(), fnv(&bytes), channels.join(" | "))
}

/// Every track's clips (with their files), MIDI and automation, in session order.
fn session_text(s: &transit_model::Session, folder: &Path) -> String {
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
                        out.push_str(&format!("  p{p} audio at {} len {} off {} name {}: {}\n", c.start, c.length, offset, c.name, file_text(&path)));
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
fn record(reference: Reference, pass: Pass, clock: Clock) -> String {
    let midi = matches!(pass, Pass::Midi | Pass::Crash(_) | Pass::Autopunch | Pass::CountIn);
    let mut r = rig(reference, midi, clock, &name(reference, pass, clock));
    r.run(if clock == Clock::Validated { 30 } else { 10 });
    match pass {
        Pass::Cycle => r.cmd("transport.loop", json!({"start": 0, "end": 7_680, "enabled": true})),
        Pass::Automation => r.cmd("mix.automation_mode", json!({"tracks": [r.take.0], "mode": "write"})),
        Pass::CountIn => {
            r.t.app.ui.count_in = true;
            r.t.app.ui.count_in_bars = 1;
            r.trace.push(format!("block {}: count-in 1 bar", r.block));
        }
        _ => {}
    }
    if pass == Pass::PunchOnTheFly {
        r.cmd("transport.play", json!({"from": 0}));
        r.run(10);
    }
    r.cmd("transport.record", json!({}));
    let mut played = false;
    // A count-in's pickup: played during the count-in, 1,000 samples before its end.
    if pass == Pass::CountIn {
        r.run(371);
        if let Some(keys) = r.keys {
            let frame = r.t.app.player.as_ref().unwrap().midi_recording_latch().map(|p| p.output_frame);
            r.trace.push(format!("block {}: pickup, latched {}", r.block, frame.is_some()));
            let now = u64::from(r.block) * 256;
            use transit_mix::{Message, NoteId};
            for (at, message) in [
                (now + 13, Message::NoteOn { key: 59, velocity: 90, id: NoteId::NONE }),
                (now + 1_513, Message::NoteOff { key: 59, velocity: 0, id: NoteId::NONE }),
            ] {
                let ev = transit_playback::midi_capture::CapturedEvent {
                    frame: at,
                    track: keys,
                    channel: 0,
                    message,
                    approximate: false,
                    lead: 0,
                    tempo_shift: 0,
                    unmapped: false,
                    press: false,
                    ticket: 0,
                };
                r.t.app.player.as_ref().unwrap().inject_midi_capture(ev);
            }
        }
    }
    let recording = match pass {
        Pass::Cycle => 70,
        Pass::Crash(n) => usize::try_from(n).unwrap(),
        _ => 25,
    };
    for k in 0..recording {
        r.run(1);
        r.play_once_latched(&mut played);
        if pass == Pass::Automation {
            let v = -30.0 + k as f32 * 0.5;
            r.t.app.set_value_merged(crate::fine::Target::Fader(r.take), v, None).unwrap();
        }
        if pass == Pass::Autopunch && k == 4 {
            // The range Autopunch latches with the pass (ADR 0069): the host's own plan carries it.
            if let Some(plan) = r.t.app.take_plan.as_mut() {
                plan.punch = Some(transit_time::Range::new(2_560, 4_864));
            }
            r.trace.push(format!("block {}: punch range [2560, 4864)", r.block));
        }
    }
    let folder = r.dir.join("Autosave").join(transit_engine::io::sanitize_name(&r.t.app.engine.session().name));
    // The output is compared exactly, except where a fader's dB gain (Write automation) or the
    // count-in's click make it a transcendental function's result, which may differ between
    // platforms' math libraries in the last bit: said so in the snapshot.
    let output = |r: &Rig| {
        if matches!(pass, Pass::Automation | Pass::CountIn) {
            return "output not compared: transcendental gains (fader dB or click)\n".to_string();
        }
        format!("output ch1 {}\noutput ch2 {}\n", output_runs(&r.out[0]), output_runs(&r.out[1]))
    };
    if let Pass::Crash(_) = pass {
        // The input's placement at the latch is made by the device clock's service thread: host
        // frames only (no more input) until it is, so what the host wrote from it (an External
        // Instrument return's shift) never depends on that thread's timing. A pass killed before
        // its latch has nothing to wait for.
        let placed = |t: &T| t.app.recorder.as_ref().is_none_or(|rec| rec.applied_start().is_none() || rec.latch_round_trip().is_some());
        if !placed(&r.t) {
            super::placement_rig::wait_for_a_thread(&mut r.t, "the latch's input placement is made", |t| placed(t));
        }
        if r.t.app.recorder.as_ref().is_some_and(|rec| rec.applied_start().is_some()) {
            // One more frame: the host writes what it read from the placement.
            r.t.frames(1);
        }
        // The process dies here. The take writer ends through a join once it has written all the
        // input delivered so far, with no final header; the autosave writer ends with what it
        // wrote; nothing of the pass is finalized. Recovery then reads exactly what was captured.
        if let Some(rec) = r.t.app.recorder.as_mut() {
            rec.kill_writer_for_test();
        }
        drop(r.t.app.autosaver.take());
        r.observe();
        let root = r.dir.join("Autosave");
        let mut text = format!("{}\nwrites\n{}\n{}", name(reference, pass, clock), r.trace.join("\n"), output(&r));
        let mut left = transit_engine::autosave::leftovers(&root);
        left.sort_by_key(|l| l.dir.clone());
        text.push_str(&format!("leftovers {}\n", left.len()));
        for l in &left {
            let mut e = transit_engine::Engine::default();
            match transit_engine::autosave::recover(&mut e, l) {
                Ok(rec) => {
                    text.push_str(&format!("recovered refused {:?} missing {}\n", rec.refused.is_some(), rec.missing.len()));
                    text.push_str(&session_text(e.session(), &folder));
                    let said: Vec<String> = e.messages_since(0).iter().map(ToString::to_string).collect();
                    text.push_str(&format!("said {said:?}\n"));
                }
                Err(err) => text.push_str(&format!("recovery failed: {err}\n")),
            }
        }
        return text;
    }
    r.cmd("transport.stop", json!({}));
    r.run(15);
    let status = r.t.app.status.to_string();
    format!(
        "{}\nwrites\n{}\nstatus {status}\n{}{}",
        name(reference, pass, clock),
        r.trace.join("\n"),
        output(&r),
        session_text(r.t.app.engine.session(), &folder)
    )
}

fn baseline_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/audio_devices/placement_baseline")
}

/// Compares a fixture's snapshot with the base's (`Ok`), or with `TRANSIT_PLACEMENT_BASELINE=write`
/// writes it and returns `Err`, so a writing run is never green.
fn matches_the_baseline(name: &str, text: &str) -> Result<(), String> {
    let file = baseline_dir().join(format!("{name}.txt"));
    if std::env::var("TRANSIT_PLACEMENT_BASELINE").is_ok_and(|v| v == "write") {
        std::fs::create_dir_all(baseline_dir()).unwrap();
        std::fs::write(&file, text).unwrap();
        return Err(format!("{name}: baseline written; run again without TRANSIT_PLACEMENT_BASELINE to compare"));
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
    // `TRANSIT_PLACEMENT_BASELINE_ONLY=<part of a name>` runs only the fixtures whose names hold it
    // (a run that skips any fails, so it is never mistaken for the whole harness).
    let only = std::env::var("TRANSIT_PLACEMENT_BASELINE_ONLY").ok();
    for (r, p, c) in fixtures() {
        if let Some(part) = only.as_deref().filter(|part| !name(r, p, c).contains(part)) {
            failures.push(format!("{}: skipped (only `{part}`)", name(r, p, c)));
            continue;
        }
        if let Err(why) = matches_the_baseline(&name(r, p, c), &record(r, p, c)) {
            failures.push(why);
        }
    }
    let first_lines: Vec<&str> = failures.iter().filter_map(|f| f.lines().next()).collect();
    assert!(failures.is_empty(), "{} fixture(s) differ from the base:\n{}\n\n{}", failures.len(), first_lines.join("\n"), failures.join("\n\n"));
}

#[path = "existing_curve_tests.rs"]
mod existing_curve_tests;

#[path = "followed_take_tests.rs"]
mod followed_take_tests;
/// The press lead through the host, on this rig (ADR 0073 rules 3.12 and 3.13; the S5 lane's tests).
#[path = "press_host_tests.rs"]
mod press_host_tests;
#[cfg(test)]
#[path = "press_return_host_tests.rs"]
mod press_return_host_tests;
#[path = "unplaced_host_tests.rs"]
mod unplaced_host_tests;

/// N7 through the host, on this rig.
#[path = "press_midi_host_tests.rs"]
mod press_midi_host_tests;

/// N7's failure isolation and combined report through the host, on this rig.
#[path = "press_isolation_host_tests.rs"]
mod press_isolation_host_tests;

/// Notes recorded while a MIDI clock is followed at another tempo than the session's, on this rig.
#[path = "followed_midi_compensation_tests.rs"]
mod followed_midi_compensation_tests;
