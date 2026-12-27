//! Where a take lies when the followed master moves the playback it records over, on the placement
//! harness's rig (its child, for that rig): the scripted native ASIO driver beside a fake MIDI clock at
//! 120 BPM, an armed audio track and an armed MIDI track in one pass.
//!
//! Every input block carries its own value, so the clip shows which block lies where. A take is right
//! when each block, and each note, lies one fixed distance from where transit played as it arrived.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use std::cell::RefCell;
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
/// What a block or a note may lie off by: a note is placed to the tick, and a block's position is read
/// at its end.
const EXACT: i64 = 200;

/// The devices: the audio driver, the master and the keyboard, all moved by [`Devices::block`].
struct Devices {
    driver: ab::fake::FakeBackend,
    host: transit_playback::device_clock::stepped::HostClock,
    midi: transit_playback::player::SteppedMidiClock,
    fake: Fake,
    drum: PortKey,
    keys: PortKey,
    block: u32,
    /// The next Clock and when it is due.
    clock: u64,
    next: f64,
    /// What the master sends beside its Clocks: (the Clock, how many ns before it, the message).
    master: Vec<(u64, u64, u8)>,
    /// The position playback had after each block that played.
    played: Vec<(u32, i64)>,
    /// The block each note arrived for.
    noted: Vec<(u8, u32)>,
}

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
            for (_, before, byte) in self.master.iter().filter(|m| m.0 == n) {
                assert!(drum.deliver_at(0, due - before, &[*byte]));
            }
            assert!(drum.deliver_at(0, due, &[CLOCK]));
            for (key, &on) in (FIRST_KEY..).zip(&NOTES) {
                let bytes = if n == on { [0x90, key, 100] } else { [0x80, key, 0] };
                if n == on || n == on + 6 {
                    assert!(self.fake.input_port(&self.keys).unwrap().deliver_at(0, due, &bytes));
                }
                if n == on {
                    self.noted.push((key, self.block));
                }
            }
            self.clock += 1;
            self.next += 60e9 / (24.0 * 120.0);
        }
        // The ingress worker is a thread: a whole pass of it, so what was delivered is in this block.
        if self.clock > first {
            let passes = player.midi_ingress_passes_for_test().unwrap();
            let passed = || player.midi_ingress_passes_for_test().unwrap() >= passes + 2;
            stall::until_every(std::time::Duration::ZERO, "the MIDI ingress worker passes", passed);
        }
        let (value, block, driver) = (signal(self.block), self.block, &self.driver);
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
}

/// The host beside the devices.
struct Followed {
    r: Rig,
    devices: Rc<RefCell<Devices>>,
}

impl Followed {
    /// The master `Drum` followed, `Keys` open, both tracks armed; the master has started, played two
    /// beats and stopped.
    fn new(tag: &str) -> Self {
        let mut r = rig(Reference::Heard, true, Clock::Validated, tag);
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
            clock: 0,
            next: f64::INFINITY,
            master: vec![(24, 1_000_000, START), (72, 1_000_000, STOP)],
            played: Vec::new(),
            noted: Vec::new(),
        };
        let mut f = Self { r, devices: Rc::new(RefCell::new(devices)) };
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
    fn record_over(mut self, at_the_jump: &[(u64, u8)]) -> Take {
        self.until_clock(108);
        assert!(self.r.t.app.is_playing(), "the master's Continue plays");
        self.r.cmd("transport.record", json!({}));
        let pressed = self.r.block;
        self.until_clock(JUMP - 2);
        self.devices.borrow_mut().master.extend(at_the_jump.iter().map(|&(before, byte)| (JUMP, before, byte)));
        while self.devices.borrow().clock < JUMP {
            self.frame(1);
        }
        let busy_from = self.devices.borrow().block;
        self.frame(13);
        self.until_clock(200);
        let _ = self.r.t.app.run("transport.stop", json!({}));
        for _ in 0..20 {
            self.frame(4);
        }
        assert!(self.r.t.app.take_plan.is_none(), "the pass ended: {}", self.r.t.app.status.last_text());
        self.judge(pressed, busy_from)
    }

    /// Where the pass's clips put what arrived, against where transit played as it did.
    fn judge(&self, pressed: u32, busy_from: u32) -> Take {
        let (d, s) = (self.devices.borrow(), self.r.t.app.engine.session_arc());
        // The jump: the first block that plays again after one that did not.
        let again = d.played.windows(2).find(|w| w[1].0 > busy_from && w[1].0 > w[0].0 + 1);
        let jumped = again.expect("the master's second Start or Continue plays")[1].0;
        let mut take = Take { resumed: d.position(jumped), ..Take::default() };
        for clip in s.tracks.iter().flat_map(transit_model::Track::clips) {
            match &clip.content {
                transit_model::ClipContent::Audio { source, offset, .. } => {
                    let path = &s.sources.iter().find(|x| x.id == *source).unwrap().path;
                    let (_, audio) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
                    let audio = &audio.channels[0];
                    let (from, len) = (usize::try_from(*offset).unwrap(), usize::try_from(clip.end() - clip.start).unwrap());
                    let mut block = pressed.saturating_sub(24);
                    for i in from + 1..(from + len).min(audio.len()) {
                        if audio[i].to_bits() == audio[i - 1].to_bits() || audio[i].to_bits() == 0 {
                            continue;
                        }
                        // The first frame of a block: the next one that carries this value.
                        block = (block..block + 255).find(|&b| signal(b).to_bits() == audio[i].to_bits()).expect("an input block's value");
                        if let Some(at) = d.position(block) {
                            let off = clip.start + i64::try_from(i - from).unwrap() - at;
                            if block < jumped { take.audio.0.push(off) } else { take.audio.1.push(off) }
                        }
                    }
                }
                transit_model::ClipContent::Midi { sequence } => {
                    let start = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
                    for note in &sequence.notes {
                        let arrived = d.noted.iter().find(|n| n.0 == note.pitch).unwrap().1;
                        let off = s.tempo.tick_to_samples(start + note.start, s.sample_rate) - d.position(arrived).unwrap();
                        if arrived < jumped { take.notes.0.push(off) } else { take.notes.1.push(off) }
                    }
                }
            }
        }
        take.status = self.r.t.app.status.last_text();
        take
    }
}

/// How far each audio block and each note lies from where transit played as it arrived, before the jump
/// and after it.
#[derive(Default, Debug)]
struct Take {
    /// Where playback went on after the jump.
    resumed: Option<i64>,
    audio: (Vec<i64>, Vec<i64>),
    notes: (Vec<i64>, Vec<i64>),
    status: String,
}

impl Take {
    fn says(&self) -> String {
        let ends = |v: &Vec<i64>| format!("{} from {:?} to {:?}", v.len(), v.iter().min(), v.iter().max());
        format!(
            "playback went on at {:?}; audio blocks lie off by: before {}, after {}; notes: before {}, after {}; status {:?}",
            self.resumed,
            ends(&self.audio.0),
            ends(&self.audio.1),
            ends(&self.notes.0),
            ends(&self.notes.1),
            self.status
        )
    }

    /// The take up to the jump is right: a precondition, whatever follows.
    fn right_before(&self, what: &str) {
        assert!(self.audio.0.len() > 100 && self.notes.0.len() == 3, "{what}: {}", self.says());
        assert!(together(&self.audio.0) && together(&self.notes.0), "{what}: before the jump: {}", self.says());
    }

    /// Every audio block the take kept after the jump lies as those before it. (A take that ended at the
    /// jump keeps none.)
    fn audio_right(&self) -> bool {
        together(&[&self.audio.0[..], &self.audio.1[..]].concat())
    }

    /// The MIDI goes on for as long as the audio does, and lies as before the jump.
    fn notes_right(&self) -> bool {
        together(&[&self.notes.0[..], &self.notes.1[..]].concat()) && (self.audio.1.is_empty() || self.notes.1.len() == 3)
    }
}

fn together(off: &[i64]) -> bool {
    off.iter().max().zip(off.iter().min()).is_none_or(|(max, min)| max - min <= EXACT)
}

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
/// playback would go back to the start under a take that runs on (#928). The notes played after the jump
/// are lost in every session (#940), so only those before it are asserted here.
#[test]
fn a_take_in_a_session_continued_just_before_its_handover_lies_where_it_was_played() {
    for command in REPLACED_BY {
        let mut f = Followed::new("followed-take-handover");
        let (devices, continued) = (Rc::clone(&f.devices), Rc::new(RefCell::new(false)));
        let seen = Rc::clone(&continued);
        f.r.t.app.player.as_ref().unwrap().run_before_next_replacement_for_test(move |player| {
            let mut d = devices.borrow_mut();
            let next = d.clock + 1;
            d.master.push((next, 1_000_000, CONTINUE));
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
    let mut f = Followed::new(tag);
    f.devices.borrow_mut().master.push((88, 1_000_000, CONTINUE));
    f.until_clock(90);
    let take = f.record_over(at_the_jump);
    take.right_before(tag);
    take
}

/// After the master's second Start: played from the start again, and what the take kept lies where it
/// was played. A take that ended at the Start is right too.
fn right_after_a_restart(take: &Take) {
    assert!(take.resumed.is_some_and(|at| at < 4_000), "played from the start again: {}", take.says());
    assert!(take.audio_right() && take.notes_right(), "{}", take.says());
}

/// The master sends Start while it plays and transit records, with no Stop before it.
#[test]
#[ignore = "#940: after the master's Start during a take, the audio lies seconds away from where it was played and the notes are lost"]
fn a_take_over_a_start_without_a_stop_lies_where_it_was_played() {
    right_after_a_restart(&record_over("followed-take-start", &[(1_000_000, START)]));
}

/// The master stops and starts again while transit records, and the host looks once.
#[test]
#[ignore = "#940: after the master's Stop and Start during a take, the audio lies seconds away from where it was played and the notes are lost"]
fn a_take_over_a_stop_and_start_within_one_frame_lies_where_it_was_played() {
    right_after_a_restart(&record_over("followed-take-restart", &[(9_000_000, STOP), (1_000_000, START)]));
}

/// The master stops and continues while transit records, and the host looks once: playback goes on where
/// it stopped and the audio lies right, but the notes end at the Stop. (A take that ended
/// at the Stop is right too.)
#[test]
#[ignore = "#940: after the master's Stop and Continue during a take, within one frame of the host, the notes are lost"]
fn the_notes_of_a_take_go_on_as_long_as_its_audio_over_a_stop_and_continue() {
    let take = record_over("followed-take-notes", &[(9_000_000, STOP), (1_000_000, CONTINUE)]);
    assert!(take.audio_right(), "the audio: {}", take.says());
    assert!(take.notes_right(), "the notes: {}", take.says());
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
