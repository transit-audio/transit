//! Where a take lies when the followed master moves the playback it records over, on the placement
//! harness's rig (its child, for that rig): the scripted native ASIO driver beside a fake MIDI clock at
//! 120 BPM, an armed audio track and an armed MIDI track in one pass.
//!
//! Every input block carries its own value, so the clip shows which block lies where. A take is right
//! when each block, and each note, lies where transit played what was heard as it was played: a fixed
//! time before it arrived. Around a jump that is not where transit played as it arrived: what arrives
//! just after the jump was played to what sounded before it. And a take is whole when every block and
//! note heard while transit played is in it once, and nothing heard while it stood still. It is cut to the frame where playback was heard to stop and start.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_playback::Player;
use transit_rt::testing::stall;

const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const CONTINUE: u8 = 0xfb;
const STOP: u8 = 0xfc;
/// The master's Clock the second Start or Continue precedes, in the middle of the take.
const JUMP: u64 = 150;
/// The Clocks a note is played at, three before the jump and three after it, and its first key.
const NOTES: [u64; 6] = [114, 126, 138, 162, 174, 186];
const FIRST_KEY: u8 = 60;
/// Keys only some takes play, their Clocks chosen by each.
const HELD: u8 = 72;
const PAUSED: u8 = 73;
/// What a note may lie off by, frames: it arrives anywhere in the block its position is read from the end of
/// (those before the jump lie within 78 frames of each other), and is placed to the tick.
const NOTE_OFF: i64 = 200;
/// What a block of audio may lie off by: its first frame is known exactly and audio is placed by the frame.
/// One for two roundings: the place its part begins at, and the published position it is compared with.
const AUDIO_OFF: i64 = 1;
/// How long before its arrival, in frames, an input frame was heard: the device's latency both ways and the
/// delay of the inserts of the rig. A whole number, as device and session have one rate. Where a take is cut is
/// judged by it to the frame, with nothing allowed: a cut is a count of input frames, so no position is read and
/// nothing is rounded. Playback starts and stops between two callbacks: each renders one block (256 frames, and no
/// cycle to cut it), and the follow step comes before it.
const HEARD: i64 = 2_800;

/// The devices: the audio driver, the master and the keyboard, all moved by [`Devices::block`].
struct Devices {
    driver: ab::fake::FakeBackend,
    host: transit_playback::device_clock::stepped::HostClock,
    midi: transit_playback::player::SteppedMidiClock,
    fake: Fake,
    drum: PortKey,
    keys: PortKey,
    block: u32,
    /// The master's tempo in BPM.
    tempo: f64,
    /// The next Clock and when it is due.
    clock: u64,
    next: f64,
    /// What the master sends beside its Clocks: (the Clock, how many ns before it, the message).
    master: Vec<Sent>,
    /// The position playback had after each block that played.
    played: Vec<(u32, i64)>,
    /// The block each note arrived for.
    noted: Vec<(u8, u32)>,
    /// The notes: (key, the Clock it is played at, the Clock it is released at).
    notes: Vec<(u8, u64, u64)>,
    /// The next input block has samples in it that are no numbers.
    invalid: bool,
}

/// The Clock a message of the master precedes, by how many ns, and the message.
type Sent = (u64, u64, Vec<u8>);

impl Devices {
    fn now(&self) -> u64 {
        T0 + u64::try_from(block_ns(self.block)).unwrap()
    }

    /// One duplex block with everything due before it, and no host step.
    fn block(&mut self, player: &Player) {
        let first = self.clock;
        while self.next <= self.now() as f64 {
            let (n, due) = (self.clock, self.next as u64);
            let drum = self.fake.input_port(&self.drum).unwrap();
            for (_, before, message) in self.master.iter().filter(|m| m.0 == n) {
                assert!(drum.deliver_at(0, due - before, message));
            }
            assert!(drum.deliver_at(0, due, &[CLOCK]));
            for &(key, on, off) in &self.notes {
                let bytes = if n == on { [0x90, key, 100] } else { [0x80, key, 0] };
                if n == on || n == off {
                    assert!(self.fake.input_port(&self.keys).unwrap().deliver_at(0, due, &bytes));
                }
                if n == on {
                    self.noted.push((key, self.block));
                }
            }
            self.clock += 1;
            self.next += 60e9 / (24.0 * self.tempo);
        }
        // The ingress worker is a thread: a whole pass of it, so what was delivered is in this block.
        if self.clock > first {
            let passes = player.midi_ingress_passes_for_test().unwrap();
            let passed = || player.midi_ingress_passes_for_test().unwrap() >= passes + 2;
            stall::until_every(std::time::Duration::ZERO, "the MIDI ingress worker passes", passed);
        }
        let (value, block, driver) = (signal(self.block), self.block, &self.driver);
        let value = if std::mem::take(&mut self.invalid) { f32::NAN } else { value };
        self.host.set(self.now() + 1_000_000);
        std::thread::scope(|s| {
            s.spawn(|| {
                Player::present_device_free_by_frame(Some(T0 + 2_000_000));
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                assert!(driver.pump_capture(256, stamp(Clock::Validated, block, false), format, source));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(Clock::Validated, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        if player.is_playing() {
            self.played.push((block, player.position()));
        }
        self.block += 1;
        self.midi.settle();
        self.midi.step_to(self.now().max(self.midi.now_ns()));
    }

    fn position(&self, block: u32) -> Option<i64> {
        self.played.iter().find(|p| p.0 == block).map(|p| p.1)
    }

    /// Where playback was `back` frames before the end of `block`; none while it stood still.
    fn position_before(&self, block: u32, back: i64) -> Option<i64> {
        let blocks = back.div_euclid(256);
        let at = self.position(u32::try_from(i64::from(block) - blocks).ok()?)?;
        Some(at - back.rem_euclid(256))
    }
}

/// The host beside the devices.
struct Followed {
    r: Rig,
    devices: Rc<RefCell<Devices>>,
    /// A take is being recorded, and the block the host finished the last one at.
    recording: bool,
    finished: u32,
}

impl Followed {
    /// The master `Drum` followed, `Keys` open, both tracks armed; the master has started, played two
    /// beats and stopped.
    fn new(tag: &str) -> Self {
        Self::at(tag, Reference::Heard, 120.0)
    }

    /// The same with the take placed by `reference` and the master at `tempo`.
    fn at(tag: &str, reference: Reference, tempo: f64) -> Self {
        let mut r = rig(reference, true, Clock::Validated, tag);
        r.run(30);
        let fake = Fake::default();
        let (drum, keys) = (fake.add_input("Drum"), fake.add_input("Keys"));
        let now = T0 + u64::try_from(block_ns(r.block)).unwrap();
        let midi = r.t.app.player.as_mut().unwrap().enable_midi_stepped_for_test(fake.io(), now);
        let port = json!({"backend": drum.backend.as_str(), "name": drum.name, "ordinal": drum.ordinal, "id": drum.id});
        let devices = Devices {
            driver: r.driver.clone(),
            host: r.host.as_ref().unwrap().0.clone(),
            midi,
            fake,
            drum,
            keys,
            block: r.block,
            tempo,
            clock: 0,
            next: f64::INFINITY,
            master: vec![(24, 1_000_000, vec![START]), (72, 1_000_000, vec![STOP])],
            played: Vec::new(),
            noted: Vec::new(),
            notes: (FIRST_KEY..).zip(NOTES).map(|(key, on)| (key, on, on + 6)).collect(),
            invalid: false,
        };
        let mut f = Self { r, devices: Rc::new(RefCell::new(devices)), recording: false, finished: 0 };
        f.until("both inputs are listed", |app| app.sync_world().inputs.len() == 2);
        f.r.cmd("midi.sync_input", json!({"port": port, "mode": "transport_and_clock"}));
        f.until("following", |app| app.follow_view(&app.sync_world()).state == "following");
        f.until("both inputs are open", |app| {
            let player = app.player.as_ref().unwrap();
            player.midi_guard_view().is_some_and(|g| g.source_opening.is_some()) && player.midi_status().is_ok_and(|s| s.open_inputs == 2)
        });
        f.until("the callback plays the session", |app| app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
        {
            let mut d = f.devices.borrow_mut();
            d.next = d.now() as f64;
        }
        f.until_clock(80);
        assert!(!f.r.t.app.is_playing(), "stopped by the master");
        f
    }

    /// `blocks` blocks, then one host step: the host was busy meanwhile.
    fn frame(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.devices.borrow_mut().block(self.r.t.app.player.as_ref().unwrap());
        }
        self.r.block = self.devices.borrow().block;
        self.r.wait_for_the_clocks();
        self.r.t.frames(1);
        let recording = self.r.t.app.take_plan.is_some();
        if self.recording && !recording {
            self.finished = self.r.block;
        }
        self.recording = recording;
    }

    fn until(&mut self, what: &str, ready: impl Fn(&crate::StudioApp) -> bool) {
        stall::until(what, || {
            self.frame(1);
            ready(&self.r.t.app)
        });
    }

    /// Host steps, one in four blocks (21 ms), until the master has sent `n` Clocks.
    fn until_clock(&mut self, n: u64) {
        while self.devices.borrow().clock < n {
            self.frame(4);
        }
    }

    /// Record pressed while the followed master plays, then `at_the_jump` from the master within one
    /// frame of the host, more than a beat into the take; the musician's Stop two beats later.
    fn record_over(self, at_the_jump: &[(u64, u8)]) -> Take {
        let messages: Vec<_> = at_the_jump.iter().map(|&(before, byte)| (JUMP, before, byte)).collect();
        let (f, pass) = self.record_over_messages(&messages, 13);
        f.judge(&pass, &f.r.t.app.engine.session_arc())
    }

    /// [`Self::record_over`] with each message before a Clock of its own, all of them within `blocks` blocks
    /// without a host step; the blocks from the one Record was pressed at up to the one Stop was.
    fn record_over_messages(mut self, messages: &[(u64, u64, u8)], blocks: usize) -> (Self, Range<u32>) {
        self.until_clock(108);
        assert!(self.r.t.app.is_playing(), "the master's Continue plays");
        self.r.cmd("transport.record", json!({}));
        let pressed = self.r.block;
        self.until_clock(JUMP - 2);
        self.devices.borrow_mut().master.extend(messages.iter().map(|&(clock, before, byte)| (clock, before, vec![byte])));
        while self.devices.borrow().clock < JUMP {
            self.frame(1);
        }
        self.frame(blocks);
        self.until_clock(200);
        let stopped = self.r.block;
        let _ = self.r.t.app.run("transport.stop", json!({}));
        for _ in 0..20 {
            self.frame(4);
        }
        assert!(self.r.t.app.take_plan.is_none(), "the pass ended: {}", self.r.t.app.status.last_text());
        (self, pressed..stopped)
    }

    /// What the clips of every playlist of `s` hold and where, against what was heard while transit played over
    /// the take. How long before its arrival a block or a note was heard is read off those that arrived
    /// before playback was cut: what they lie off by.
    fn judge(&self, pass: &Range<u32>, s: &transit_model::Session) -> Take {
        let d = self.devices.borrow();
        let mut stretches: Vec<(u32, u32)> = Vec::new();
        for &(block, _) in d.played.iter().filter(|p| p.0 >= pass.start) {
            match stretches.last_mut() {
                Some(last) if last.1 + 1 == block => last.1 = block,
                _ => stretches.push((block, block)),
            }
        }
        let resumed = stretches.get(1).and_then(|jumped| d.position(jumped.0));
        // (The block it is, or the note's key; the block it arrived in; where it lies).
        let (mut audio, mut notes, mut others) = (Vec::new(), Vec::new(), Vec::new());
        // The input frames each clip holds, counted since the device started.
        let mut frames: Vec<(i64, i64)> = Vec::new();
        for clip in s.all_clips() {
            match &clip.content {
                transit_model::ClipContent::Audio { source, offset, .. } => {
                    let path = &s.sources.iter().find(|x| x.id == *source).unwrap().path;
                    let (_, file) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
                    let file = &file.channels[0];
                    let (from, len) = (usize::try_from(*offset).unwrap(), usize::try_from(clip.end() - clip.start).unwrap());
                    // The values come round after 255 blocks: counted through the file, not from the clip.
                    let mut block = pass.start.saturating_sub(24);
                    let mut begins = None;
                    for i in 1..(from + len).min(file.len()) {
                        if file[i].to_bits() == file[i - 1].to_bits() || file[i].to_bits() == 0 {
                            continue;
                        }
                        // The first frame of a block: the next one that carries this value.
                        block = (block..block + 255).find(|&b| signal(b).to_bits() == file[i].to_bits()).expect("an input block's value");
                        if i >= from {
                            let into = i64::try_from(i - from).unwrap();
                            begins.get_or_insert(i64::from(block) * 256 - into);
                            audio.push((block, block, clip.start + into));
                        }
                    }
                    let begins = begins.expect("a clip in which an input block begins");
                    frames.push((begins, begins + clip.end() - clip.start));
                }
                transit_model::ClipContent::Midi { sequence } => {
                    let start = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
                    for note in &sequence.notes {
                        let sample = |tick: i64| s.tempo.tick_to_samples(start + tick, s.sample_rate);
                        let at = sample(note.start);
                        let arrived = d.noted.iter().find(|n| n.0 == note.pitch).unwrap().1;
                        if note.pitch < HELD {
                            notes.push((u32::from(note.pitch), arrived, at));
                        } else {
                            others.push((note.pitch, d.position(arrived).map(|p| at - p), sample(note.start + note.length).min(clip.end())));
                        }
                    }
                }
            }
        }
        let mut audio = Kept::of(&d, &stretches, pass, &audio, None, AUDIO_OFF);
        audio.cuts = Cuts::of(frames, &stretches, pass);
        let played: Vec<_> = d.noted.iter().filter(|n| n.0 < HELD).map(|n| (u32::from(n.0), n.1)).collect();
        let notes = Kept::of(&d, &stretches, pass, &notes, Some(&played), NOTE_OFF);
        let ends = stretches.iter().map(|s| d.position(s.1).unwrap()).collect();
        Take { resumed, audio, notes, others, ends, status: self.r.t.app.status.last_text() }
    }
}

/// The input frames a take holds, against those heard over each stretch of playback.
#[derive(Default, Debug)]
struct Cuts {
    /// What the clips hold, those that touch in the input as one.
    kept: Vec<(i64, i64)>,
    heard: Vec<(i64, i64)>,
}

impl Cuts {
    fn of(mut clips: Vec<(i64, i64)>, stretches: &[(u32, u32)], pass: &Range<u32>) -> Self {
        clips.sort_unstable();
        let mut kept: Vec<(i64, i64)> = Vec::new();
        for (from, to) in clips {
            match kept.last_mut() {
                Some(last) if last.1 == from => last.1 = to,
                _ => kept.push((from, to)),
            }
        }
        // The input frame that arrives with an output frame is the one of the block before.
        let arrives = |block: u32| i64::from(block) * 256 - 256 + HEARD;
        // Recording ends with what the musician's own Stop finds received.
        let received = i64::from(pass.end) * 256;
        let heard = stretches.iter().map(|s| (arrives(s.0), arrives(s.1 + 1).min(received))).filter(|(from, to)| from < to).collect();
        Self { kept, heard }
    }

    /// Each stretch is kept from its first frame to its last. The take itself may begin earlier: today it does
    /// with what was played, not heard, as Record latched.
    fn right(&self) -> bool {
        self.kept.len() == self.heard.len()
            && self.kept.iter().zip(&self.heard).enumerate().all(|(n, (k, h))| k.1 == h.1 && (k.0 == h.0 || n == 0 && k.0 < h.0))
    }
}

/// The blocks, or the notes, of a take against those heard over it. A block is told by its first frame; where
/// between two of those the clips are cut is in `cuts`.
#[derive(Default, Debug)]
struct Kept {
    /// How far from where playback was as it arrived each lies that arrived before playback was first cut.
    before: Vec<i64>,
    /// The middle one of those: as far as it is heard before it arrives.
    off: i64,
    /// As `before` for the others kept that were heard, from where playback was as they were heard. The same
    /// distance when they lie there.
    after: Vec<i64>,
    /// How many were heard over each stretch of playback, and how many more than that arrived after it.
    heard: Vec<(usize, usize)>,
    /// Heard while transit played, arrived before the musician's Stop, and in no clip; in more than one place;
    /// in a clip though transit stood still.
    missing: Vec<u32>,
    twice: Vec<u32>,
    unheard: Vec<u32>,
    /// Of the audio only.
    cuts: Cuts,
    allowed: i64,
}

impl Kept {
    /// `kept`: (which, the block it arrived in, where it lies). `arrived`: which arrived when; none for the
    /// input blocks, of which each arrives in its own.
    fn of(d: &Devices, stretches: &[(u32, u32)], pass: &Range<u32>, kept: &[(u32, u32, i64)], arrived: Option<&[(u32, u32)]>, allowed: i64) -> Self {
        let mut out = Self { allowed, heard: vec![(0, 0); stretches.len()], ..Self::default() };
        let cut = stretches.first().map_or(0, |s| s.1);
        out.before = kept.iter().filter(|k| k.1 <= cut).filter_map(|k| Some(k.2 - d.position(k.1)?)).collect();
        let mut sorted = out.before.clone();
        sorted.sort_unstable();
        out.off = sorted.get(sorted.len() / 2).copied().unwrap_or(0);
        let every: Vec<_> = (pass.start..d.block).map(|b| (b, b)).collect();
        for &(which, arrived) in arrived.unwrap_or(&every) {
            // Which block of playback it was heard over; the take begins with the block Record was pressed at.
            let blocks = u32::try_from((-out.off).div_euclid(256)).unwrap();
            let over = arrived.checked_sub(blocks).and_then(|b| stretches.iter().position(|s| (s.0..=s.1).contains(&b)));
            let places: Vec<_> = kept.iter().filter(|k| k.0 == which).map(|k| k.2).collect();
            let Some(over) = over else {
                // Heard as transit played but before Record latched: a take may begin with it, as it does today.
                let silence = d.position_before(arrived, -out.off).is_none();
                out.unheard.extend((!places.is_empty() && silence).then_some(which));
                continue;
            };
            out.heard[over].0 += 1;
            out.heard[over].1 += usize::from(arrived > stretches[over].1);
            match places.len() {
                // Recording ends at the musician's own Stop, so what arrives after it is in no take, whatever is
                // recorded over: here the last 2,800 frames heard.
                0 if arrived >= pass.end => {}
                0 => out.missing.push(which),
                1 => {}
                _ => out.twice.push(which),
            }
            if arrived > cut {
                let heard = d.position_before(arrived, -out.off).unwrap();
                out.after.extend(places.iter().map(|at| at - heard + out.off));
            }
        }
        out
    }

    /// All that is kept lies where it was heard.
    fn right(&self) -> bool {
        self.after.iter().chain(&self.before).all(|x| (x - self.off).abs() <= self.allowed)
    }

    /// And all that was heard is kept once, with nothing else.
    fn whole(&self) -> bool {
        self.right() && self.cuts.right() && self.missing.is_empty() && self.twice.is_empty() && self.unheard.is_empty()
    }

    fn says(&self) -> String {
        let ends = |v: &Vec<i64>| format!("{} from {:?} to {:?}", v.len(), v.iter().min(), v.iter().max());
        let which = |v: &Vec<u32>| format!("{} ({:?} to {:?})", v.len(), v.first(), v.last());
        format!(
            "off by: before {}, after {}; heard in each stretch, and arrived after it: {:?}; missing {}, twice {}, kept from silence {}; input frames kept {:?}, heard {:?}",
            ends(&self.before),
            ends(&self.after),
            self.heard,
            which(&self.missing),
            which(&self.twice),
            which(&self.unheard),
            self.cuts.kept,
            self.cuts.heard
        )
    }
}

/// A take: what of the sound played over it is kept, and where, as [`Followed::judge`] says.
#[derive(Debug)]
struct Take {
    /// Where playback went on after the first cut.
    resumed: Option<i64>,
    audio: Kept,
    notes: Kept,
    /// The notes of [`HELD`] and [`PAUSED`]: (key, how far it begins from where playback was as it arrived,
    /// where it ends).
    others: Vec<(u8, Option<i64>, i64)>,
    /// Where playback had got to at the end of each stretch.
    ends: Vec<i64>,
    status: String,
}

impl Take {
    fn says(&self) -> String {
        format!(
            "playback went on at {:?}; audio blocks {}; notes {}; other notes {:?}; playback ended at {:?}; status {:?}",
            self.resumed,
            self.audio.says(),
            self.notes.says(),
            self.others,
            self.ends,
            self.status
        )
    }

    /// The take up to the jump is right: a precondition, whatever follows.
    fn right_before(&self, what: &str) {
        assert!(self.audio.before.len() > 100 && self.notes.before.len() == 3, "{what}: {}", self.says());
        assert!(together(&self.audio.before, AUDIO_OFF) && together(&self.notes.before, NOTE_OFF), "{what}: before the jump: {}", self.says());
    }

    /// Every audio block the takes kept lies where it was heard.
    fn audio_right(&self) -> bool {
        self.audio.right()
    }

    /// All that was heard while transit played over the take is kept, once, where it was heard, and nothing else.
    fn whole(&self) {
        assert!((self.audio.off + HEARD).abs() <= AUDIO_OFF, "heard {HEARD} frames before it arrives: {}", self.says());
        assert!(self.audio.whole() && self.notes.whole(), "{}", self.says());
    }

    /// The take over `stretches` stretches of playback is whole. In each a block was heard, so all are kept.
    fn right_after(&self, stretches: usize) {
        self.whole();
        assert_eq!(self.audio.heard.len(), stretches, "{}", self.says());
        assert!(self.audio.heard.iter().all(|h| h.0 >= 8), "each stretch was heard: {}", self.says());
        assert_eq!(self.notes.after.len(), 3, "{}", self.says());
    }

    /// The one other note is [`HELD`], begins where it was played and ends where the first stretch of playback did.
    fn held_until_its_part_ended(&self) -> bool {
        matches!(self.others[..], [(HELD, Some(off), to)] if (off - self.notes.off).abs() <= NOTE_OFF && (to - self.ends[0]).abs() <= NOTE_OFF)
    }
}

fn together(off: &[i64], allowed: i64) -> bool {
    off.iter().max().zip(off.iter().min()).is_none_or(|(max, min)| max - min <= allowed)
}

#[path = "followed_end_tests.rs"]
mod followed_end_tests;

pub(super) const REPLACED_BY: [&str; 2] = ["session.new", "session.open"];

/// The session replaced by `command`, with both tracks armed in the new one.
pub(super) fn replace(r: &mut Rig, command: &str) {
    let path = r.dir.join("Other.transit").to_string_lossy().into_owned();
    r.cmd("session.save_as", json!({"path": path, "replace": true}));
    if command == "session.open" {
        r.cmd(command, json!({"path": path}));
        let named = |name: &str| r.t.app.engine.session().tracks.iter().find(|t| t.name == name).unwrap().id;
        (r.take, r.keys) = (named("Take"), Some(named("Keys")));
    } else {
        r.cmd(command, json!({}));
        r.take = new_track(&mut r.t, "audio", "Take", Some("stereo"));
        r.keys = Some(new_track(&mut r.t, "midi", "Keys", None));
    }
    let armed = [r.take.0, r.keys.unwrap().0];
    r.cmd("mix.record_arm", json!({"tracks": armed, "value": true}));
}

/// The master's Continue is applied by a callback after the reset's Stop has settled and just before the
/// host hands the new session over; then the master stops and continues within one host step while
/// transit records. Nothing told to the callback that late may end the new session's own place: the
/// playback would go back to the start under a take that runs on (#928). The take ends at the
/// Stop (#940), so only what was played before it is asserted here.
#[test]
fn a_take_in_a_session_continued_just_before_its_handover_lies_where_it_was_played() {
    for command in REPLACED_BY {
        let mut f = Followed::new("followed-take-handover");
        let (devices, continued) = (Rc::clone(&f.devices), Rc::new(RefCell::new(false)));
        let seen = Rc::clone(&continued);
        f.r.t.app.player.as_ref().unwrap().run_before_next_replacement_for_test(move |player| {
            let mut d = devices.borrow_mut();
            let next = d.clock + 1;
            d.master.push((next, 1_000_000, vec![CONTINUE]));
            for _ in 0..40 {
                d.block(player);
            }
            *seen.borrow_mut() = player.is_playing();
        });
        replace(&mut f.r, command);
        f.frame(1);
        assert!(*continued.borrow(), "{command}: the Continue plays before the handover");
        let take = f.record_over(&[(9_000_000, STOP), (1_000_000, CONTINUE)]);
        take.right_before(command);
        assert!(take.audio_right(), "{command}: {}", take.says());
        assert!(take.resumed.is_some_and(|at| at > 50_000), "{command}: goes on where it stopped: {}", take.says());
    }
}

/// A session the master continued, recorded over what it does `at_the_jump` within one frame of the host.
fn record_over(tag: &str, at_the_jump: &[(u64, u8)]) -> Take {
    let messages: Vec<_> = at_the_jump.iter().map(|&(before, byte)| (JUMP, before, byte)).collect();
    record_over_messages(tag, &messages, 13, &[])
}

/// [`record_over`] with the pause a master makes: the host does not look from before the first message
/// until after the last. `others`: notes beside the six, (key, on, off) in Clocks.
fn record_over_messages(tag: &str, messages: &[(u64, u64, u8)], blocks: usize, others: &[(u8, u64, u64)]) -> Take {
    let mut f = Followed::new(tag);
    f.devices.borrow_mut().notes.extend_from_slice(others);
    f.devices.borrow_mut().master.push((88, 1_000_000, vec![CONTINUE]));
    f.until_clock(90);
    let (f, pass) = f.record_over_messages(messages, blocks);
    let take = f.judge(&pass, &f.r.t.app.engine.session_arc());
    take.right_before(tag);
    take
}

/// After the master's second Start: played from the start again, and all that was played over it is kept
/// and lies where it was played.
fn right_after_a_restart(take: &Take, stretches: usize) {
    assert!(take.resumed.is_some_and(|at| at < 4_000), "played from the start again: {}", take.says());
    take.right_after(stretches);
}

/// The master sends Start while it plays and transit records, with no Stop before it.
#[test]
#[ignore = "#940: the take ends at the master's Start, and what was played after it is in none"]
fn a_take_over_a_start_without_a_stop_lies_where_it_was_played() {
    right_after_a_restart(&record_over("followed-take-start", &[(1_000_000, START)]), 2);
}

/// The master stops and starts again while transit records, and the host looks once.
#[test]
#[ignore = "#940: the take ends at the master's Stop, and what was played after its Start is in none"]
fn a_take_over_a_stop_and_start_within_one_frame_lies_where_it_was_played() {
    right_after_a_restart(&record_over("followed-take-restart", &[(9_000_000, STOP), (1_000_000, START)]), 2);
}

/// The master stops and continues while transit records, and the host looks once: playback goes on where
/// it stopped.
#[test]
#[ignore = "#940: the take ends at the master's Stop, and what was played after its Continue is in none"]
fn the_notes_of_a_take_go_on_as_long_as_its_audio_over_a_stop_and_continue() {
    record_over("followed-take-notes", &[(9_000_000, STOP), (1_000_000, CONTINUE)]).right_after(2);
}

/// The same with a pause of 112 ms between the two, many blocks long.
#[test]
#[ignore = "#940: the take ends at the master's Stop, and what was played after the pause is in none"]
fn a_take_over_a_pause_and_a_continue_lies_where_it_was_played() {
    record_over_messages("followed-take-pause", &[(150, 9_000_000, STOP), (155, 1_000_000, CONTINUE)], 40, &[]).right_after(2);
}

/// And with a Start after the pause.
#[test]
#[ignore = "#940: the take ends at the master's Stop, and what was played after the pause and the Start is in none"]
fn a_take_over_a_pause_and_a_start_lies_where_it_was_played() {
    let messages = [(150, 9_000_000, STOP), (155, 1_000_000, START)];
    right_after_a_restart(&record_over_messages("followed-take-pause-start", &messages, 40, &[]), 2);
}

/// A Start, then a Stop, a Continue and a Start again: four stretches of playback under one take, the two in
/// the middle a few blocks long, and each of them kept.
#[test]
#[ignore = "#940: the take ends at the first of the master's restarts, and what was played after it is in none"]
fn a_take_over_three_restarts_lies_where_it_was_played() {
    let messages = [(150, 1_000_000, START), (154, 9_000_000, STOP), (157, 1_000_000, CONTINUE), (160, 1_000_000, START)];
    right_after_a_restart(&record_over_messages("followed-take-four", &messages, 60, &[]), 4);
}

/// The master stops for good while the host is busy: the take ends where the playback did. All that was heard
/// until then is in it, also what arrived after the stop, and nothing after.
#[test]
fn a_take_ends_where_the_master_stopped_it_though_the_host_looks_later() {
    let take = record_over_messages("followed-take-stop", &[(150, 9_000_000, STOP)], 120, &[]);
    take.whole();
    assert!(take.audio.heard.len() == 1 && take.audio.heard[0].1 >= 8, "blocks heard before the stop arrive after it: {}", take.says());
}

/// A key held from before the master's Start until after it: the note is in the first take and ends where that
/// take's playback did. The second one does not take it up again.
#[test]
#[ignore = "#940: the take ends at the master's Start with the note held over it, and what was played after it is in none"]
fn a_note_held_over_a_restart_ends_with_its_part() {
    let take = record_over_messages("followed-take-held", &[(JUMP, 1_000_000, START)], 13, &[(HELD, 147, 165)]);
    right_after_a_restart(&take, 2);
    assert!(take.held_until_its_part_ended(), "{}", take.says());
}

/// A key played while the master stands still and released after it plays again: transit stood still, so there is
/// no place for the note and no take has it. The notes after it are whole.
#[test]
#[ignore = "#940: the take ends at the master's Stop, and the notes after the pause are in none"]
fn a_note_played_in_a_pause_is_in_no_take() {
    let messages = [(150, 9_000_000, STOP), (155, 1_000_000, START)];
    let take = record_over_messages("followed-take-paused-note", &messages, 40, &[(PAUSED, 152, 158)]);
    right_after_a_restart(&take, 2);
    assert!(take.others.is_empty(), "{}", take.says());
}

/// How two clips made by hand differ from the right ones.
#[derive(Clone, Copy, Default)]
struct Wrong {
    /// Blocks the first and the second one end early.
    short: (i64, i64),
    /// Blocks of what was heard after the playback stopped that the first one keeps.
    silence: i64,
    /// Frames the second one lies late.
    late: i64,
    /// Frames the first one ends late, and the second one begins late (in the file and in place) and ends late.
    cuts: (i64, i64, i64),
    /// Blocks the held note runs on past the playback's end.
    held: i64,
    /// Frames into the second one it is cut once more, into two that touch (0: not).
    cut: i64,
    /// The second one is on another playlist as well.
    doubled: bool,
    /// Blocks a third one holds, where they belong, of what was heard before the musician's Stop and received
    /// after it, from the second such block on.
    after_stop: i64,
}

/// A clip of `blocks` input blocks received after the take's end, where they were heard: from the second one
/// after `last`, the take's last clip, on, in a file made longer by them.
fn received_later(sources: &mut Vec<transit_model::Source>, last: &transit_model::Clip, pass: &Range<u32>, blocks: i64) -> transit_model::Clip {
    let mut clip = last.clone();
    let transit_model::ClipContent::Audio { source, offset, .. } = &mut clip.content else { panic!("audio") };
    let mut longer = sources.iter().find(|x| x.id == *source).unwrap().clone();
    let (_, mut file) = transit_audio_io::decode(&std::fs::read(&longer.path).unwrap(), Some("wav")).unwrap();
    let end = file.channels[0].len();
    assert_eq!(end as i64, *offset + last.length, "the file ends with the take");
    for channel in &mut file.channels {
        channel.extend((pass.end..).take(blocks as usize + 2).flat_map(|b| [signal(b); 256]));
    }
    let mut bytes = transit_audio_io::wav_float_header(2, 48_000, file.channels[0].len() as u64).unwrap();
    bytes.extend((0..file.channels[0].len()).flat_map(|i| file.channels.iter().flat_map(move |c| c[i].to_le_bytes())));
    longer.path = longer.path.replace(".wav", " longer.wav");
    std::fs::write(&longer.path, bytes).unwrap();
    longer.id = transit_model::SourceId(u64::MAX);
    *source = longer.id;
    sources.push(longer);
    *offset = end as i64 + 256;
    clip.start = last.end() + 256;
    clip.length = blocks * 256;
    clip
}

/// `s` with its takes gone on to the end of their files, as if nothing had ended them at the master's Start.
fn gone_on(s: &transit_model::Session) -> transit_model::Session {
    let mut s = s.clone();
    for clip in s.tracks.iter_mut().flat_map(|t| &mut t.playlists).flat_map(|p| &mut p.clips) {
        let transit_model::ClipContent::Audio { source, offset, .. } = &clip.content else { continue };
        let path = &s.sources.iter().find(|x| x.id == *source).unwrap().path;
        let (_, file) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
        clip.length = file.channels[0].len() as i64 - offset;
    }
    s
}

/// The judge accepts takes that are right: of what a take over a Start kept, two clips made by hand, on two
/// playlists, each from where its stretch of the playback was first heard, with the notes that belong there.
/// Also with the second cut in two, so that a clip begins more than 255 blocks into the file. It rejects the
/// one clip of a take that went on over the Start, and each way of being wrong. (What arrived in the 2,800
/// frames after the Start was played to what sounded before it, and is in the first clip.)
#[test]
fn the_judge_of_a_followed_take_accepts_two_takes_cut_where_the_playback_was_heard_to_jump() {
    let mut f = Followed::new("followed-take-judge");
    f.devices.borrow_mut().notes.push((HELD, 147, 165));
    f.devices.borrow_mut().master.push((88, 1_000_000, vec![CONTINUE]));
    f.until_clock(90);
    // The host does not look again before what is recorded over the second stretch is in the file.
    let (f, pass) = f.record_over_messages(&[(JUMP, 1_000_000, START)], 200);
    let recorded = gone_on(&f.r.t.app.engine.session_arc());
    let one = f.judge(&pass, &recorded);
    one.right_before("one clip");
    assert!(!one.audio_right(), "the one clip is wrong after the Start: {}", one.says());
    let by_hand = |wrong: Wrong| {
        let mut s = recorded.clone();
        let d = f.devices.borrow();
        let jumped = d.played.windows(2).find(|w| w[0].0 > pass.start && w[1].0 > w[0].0 + 1).unwrap()[1].0;
        let stopped = d.played.iter().rev().find(|p| p.0 < jumped).unwrap().0;
        let begins = d.position(jumped).unwrap() - 256;
        for track in &mut s.tracks {
            let Some(clip) = track.clips().first().cloned() else { continue };
            let (mut first, mut second, mut third) = (clip.clone(), clip.clone(), None);
            let mut late = None;
            match (&mut first.content, &mut second.content) {
                (transit_model::ClipContent::Audio { .. }, transit_model::ClipContent::Audio { offset, .. }) => {
                    // The playback's end lies in the clip where it was heard; the second stretch was heard
                    // one block later.
                    let until = d.position(stopped).unwrap() - clip.start;
                    let gap = i64::from(jumped - stopped - 1) * 256;
                    first.length = until + (wrong.silence - wrong.short.0) * 256 + wrong.cuts.0;
                    *offset += until + gap + wrong.cuts.1;
                    second.length = clip.length - until - gap - wrong.short.1 * 256 - wrong.cuts.1 + wrong.cuts.2;
                    second.start = begins + wrong.late + wrong.cuts.1;
                    if wrong.cut > 0 {
                        assert!((*offset + wrong.cut) / 256 > 255, "the values have come round in the file");
                        let mut rest = second.clone();
                        let transit_model::ClipContent::Audio { offset, .. } = &mut rest.content else { panic!("audio") };
                        *offset += wrong.cut;
                        rest.start += wrong.cut;
                        rest.length -= wrong.cut;
                        second.length = wrong.cut;
                        third = Some(rest);
                    }
                    if wrong.after_stop > 0 {
                        late = Some(received_later(&mut s.sources, &second, &pass, wrong.after_stop));
                    }
                }
                (transit_model::ClipContent::Midi { sequence: held }, transit_model::ClipContent::Midi { sequence }) => {
                    let note = held.notes[0];
                    let ticks = |sample: i64| s.tempo.samples_to_ticks(sample, s.sample_rate);
                    // As far from the playback as the notes before the jump.
                    let at = |key: u8| d.position(d.noted.iter().find(|n| n.0 == key).unwrap().1).unwrap() + one.notes.before[0];
                    let ended = d.position(stopped).unwrap();
                    held.notes.retain(|n| n.pitch < FIRST_KEY + 3);
                    let start = ticks(at(HELD)) - ticks(clip.start);
                    let length = ticks(ended + wrong.held * 256) - ticks(at(HELD));
                    held.notes.push(transit_midi::Note { pitch: HELD, start, length, ..note });
                    first.length = ended + wrong.held * 256 - clip.start;
                    second.start = begins;
                    sequence.notes =
                        (FIRST_KEY + 3..FIRST_KEY + 6).map(|pitch| transit_midi::Note { pitch, start: ticks(at(pitch) - begins), ..note }).collect();
                    second.length = 96_000;
                }
                // Clips of two kinds are never made here; left alone, they fail the judge below.
                _ => {}
            }
            let mut other = transit_model::Playlist::new("Take 1");
            other.clips.push(first);
            track.playlists.push(other);
            if wrong.doubled && matches!(second.content, transit_model::ClipContent::Audio { .. }) {
                let mut again = transit_model::Playlist::new("Take 2");
                again.clips.push(second.clone());
                track.playlists.push(again);
            }
            let active = track.playlists.iter_mut().find(|p| p.clips.iter().any(|c| c.id == clip.id)).unwrap();
            active.clips = std::iter::once(second).chain(third).chain(late).collect();
        }
        drop(d);
        f.judge(&pass, &s)
    };
    let two = by_hand(Wrong::default());
    eprintln!("two clips: {}", two.says());
    two.right_before("two clips");
    two.right_after(2);
    assert!(two.held_until_its_part_ended(), "{}", two.says());
    by_hand(Wrong { cut: 130 * 256, ..Wrong::default() }).right_after(2);
    // Each wrong in one way only: what it keeps lies right, and yet it is not whole.
    for (what, wrong, missing, unheard) in [
        ("the first 40 blocks short", Wrong { short: (40, 0), ..Wrong::default() }, 40, 0),
        ("the second 75 blocks short", Wrong { short: (0, 75), ..Wrong::default() }, 75, 0),
        ("either a block short", Wrong { short: (1, 1), ..Wrong::default() }, 2, 0),
        ("a block of the pause kept", Wrong { silence: 1, ..Wrong::default() }, 0, 1),
    ] {
        let take = by_hand(wrong);
        assert!(take.audio_right() && !take.audio.whole(), "{what}: {}", take.says());
        assert_eq!((take.audio.missing.len(), take.audio.unheard.len(), take.audio.twice.len()), (missing, unheard, 0), "{what}: {}", take.says());
    }
    let doubled = by_hand(Wrong { doubled: true, ..Wrong::default() });
    let second = two.audio.heard[1].0 - two.audio.heard[1].1;
    assert!(doubled.audio_right() && !doubled.audio.whole(), "the second twice: {}", doubled.says());
    assert_eq!((doubled.audio.twice.len(), doubled.audio.missing.len(), doubled.audio.unheard.len()), (second, 0, 0), "{}", doubled.says());
    // Cut away from where the playback was heard to stop or start, by less than a block: every block that begins
    // in what was heard is still there once, in its place.
    for cuts in [(-1, 0, 0), (-15, 0, 0), (-17, 0, 0), (-100, 0, 0), (1, 0, 0), (0, -100, 0), (0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, -100)] {
        let audio = by_hand(Wrong { cuts, ..Wrong::default() }).audio;
        assert!(audio.right() && audio.missing.is_empty() && audio.twice.is_empty() && audio.unheard.is_empty(), "{cuts:?}: {}", audio.says());
        assert!(!audio.cuts.right() && !audio.whole(), "cut {cuts:?} frames late: {}", audio.says());
    }
    // More than was recorded, in its right place: what was heard before the musician's Stop and received after it
    // is in no take, and nothing but the number of ranges tells this one from a right take.
    let late = by_hand(Wrong { after_stop: 4, ..Wrong::default() }).audio;
    assert!(late.right() && late.missing.is_empty() && late.twice.is_empty() && late.unheard.is_empty(), "{}", late.says());
    assert!(late.cuts.kept[..2] == two.audio.cuts.kept[..] && late.cuts.kept.len() == 3 && !late.whole(), "{}", late.says());
    for late in [2, -2, 256] {
        assert!(!by_hand(Wrong { late, ..Wrong::default() }).audio_right(), "{late} frames late");
    }
    let held = by_hand(Wrong { held: 1, ..Wrong::default() });
    assert!(!held.held_until_its_part_ended(), "held a block too long: {}", held.says());
}

/// Record pressed in the same frame as New or Open, with no clock followed: it records, or the status
/// line says why it does not.
#[test]
#[ignore = "#941: Record in the same frame as New or Open never records, and says nothing"]
fn a_record_in_the_frame_of_a_new_session_records_or_says_why_not() {
    for command in REPLACED_BY {
        let mut r = rig(Reference::Heard, true, Clock::Validated, "record-with-a-new-session");
        r.run(30);
        replace(&mut r, command);
        r.t.app.status.clear();
        let answer = r.t.app.run("transport.record", json!({}));
        r.run(60);
        let (phase, status) = (r.t.app.lifecycle.phase, r.t.app.status.last_text());
        let recording = matches!(phase, crate::host::lifecycle::TransportPhase::Recording { .. });
        assert!(recording || !status.is_empty(), "{command}: Record answered {answer:?}, then {phase:?}, status {status:?}");
    }
}
