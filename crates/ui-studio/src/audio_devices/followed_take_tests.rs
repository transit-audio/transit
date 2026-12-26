//! Where a take lies when the followed master moves the playback it records over, on the placement
//! harness's rig (its child, for that rig): the scripted native ASIO driver beside a fake MIDI clock at
//! 120 BPM, an armed audio track and an armed MIDI track in one pass.
//!
//! Every input block carries its own value, so the clip shows which block lies where. A take is right
//! when each block, and each note, lies where transit played what was heard as it was played: a fixed
//! time before it arrived. Around a jump that is not where transit played as it arrived: what arrives
//! just after the jump was played to what sounded before it.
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
    fn record_over(self, at_the_jump: &[(u64, u8)]) -> Take {
        let messages: Vec<_> = at_the_jump.iter().map(|&(before, byte)| (JUMP, before, byte)).collect();
        let (f, pressed) = self.record_over_messages(&messages, 13);
        f.judge(pressed, &f.r.t.app.engine.session_arc())
    }

    /// [`Self::record_over`] with each message before a Clock of its own, all of them within `blocks` blocks
    /// without a host step; the block Record was pressed at.
    fn record_over_messages(mut self, messages: &[(u64, u64, u8)], blocks: usize) -> (Self, u32) {
        self.until_clock(108);
        assert!(self.r.t.app.is_playing(), "the master's Continue plays");
        self.r.cmd("transport.record", json!({}));
        let pressed = self.r.block;
        self.until_clock(JUMP - 2);
        self.devices.borrow_mut().master.extend_from_slice(messages);
        while self.devices.borrow().clock < JUMP {
            self.frame(1);
        }
        self.frame(blocks);
        self.until_clock(200);
        let _ = self.r.t.app.run("transport.stop", json!({}));
        for _ in 0..20 {
            self.frame(4);
        }
        assert!(self.r.t.app.take_plan.is_none(), "the pass ended: {}", self.r.t.app.status.last_text());
        (self, pressed)
    }

    /// Where the clips of every playlist of `s` put what arrived, against where transit played what was
    /// heard then. How long before its arrival a block or a note was heard is read off those that arrived
    /// before the jump: what they lie off by.
    fn judge(&self, pressed: u32, s: &transit_model::Session) -> Take {
        let d = self.devices.borrow();
        // The jump: the first block that plays again after one that did not.
        let again = d.played.windows(2).find(|w| w[0].0 > pressed && w[1].0 > w[0].0 + 1);
        let jumped = again.map_or(u32::MAX, |w| w[1].0);
        let mut take = Take { resumed: d.position(jumped), ..Take::default() };
        // (The block it arrived for, where it lies).
        let (mut audio, mut notes) = (Vec::new(), Vec::new());
        for clip in s.all_clips() {
            match &clip.content {
                transit_model::ClipContent::Audio { source, offset, .. } => {
                    let path = &s.sources.iter().find(|x| x.id == *source).unwrap().path;
                    let (_, file) = transit_audio_io::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
                    let file = &file.channels[0];
                    let (from, len) = (usize::try_from(*offset).unwrap(), usize::try_from(clip.end() - clip.start).unwrap());
                    // The values come round after 255 blocks: counted through the file, not from the clip.
                    let mut block = pressed.saturating_sub(24);
                    for i in 1..(from + len).min(file.len()) {
                        if file[i].to_bits() == file[i - 1].to_bits() || file[i].to_bits() == 0 {
                            continue;
                        }
                        // The first frame of a block: the next one that carries this value.
                        block = (block..block + 255).find(|&b| signal(b).to_bits() == file[i].to_bits()).expect("an input block's value");
                        if i > from {
                            audio.push((block, clip.start + i64::try_from(i - from).unwrap()));
                        }
                    }
                }
                transit_model::ClipContent::Midi { sequence } => {
                    let start = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
                    for note in &sequence.notes {
                        let arrived = d.noted.iter().find(|n| n.0 == note.pitch).unwrap().1;
                        notes.push((arrived, s.tempo.tick_to_samples(start + note.start, s.sample_rate)));
                    }
                }
            }
        }
        for (what, offs) in [(&audio, &mut take.audio), (&notes, &mut take.notes)] {
            offs.0 = what.iter().filter(|w| w.0 < jumped).filter_map(|w| Some(w.1 - d.position(w.0)?)).collect();
            let mut before = offs.0.clone();
            before.sort_unstable();
            let Some(&off) = before.get(before.len() / 2) else { continue };
            for &(block, at) in what.iter().filter(|w| w.0 >= jumped) {
                // Off as those before the jump are, when it lies where what was heard was played.
                offs.1.extend(d.position_before(block, -off).map(|heard| at - heard + off));
            }
            take.unheard += what.iter().filter(|w| d.position_before(w.0, -off).is_none()).count();
        }
        take.status = self.r.t.app.status.last_text();
        take
    }
}

/// How far each audio block and each note lies from where transit played, those that arrived before the
/// jump from where it played then, those after it as [`Followed::judge`] says.
#[derive(Default, Debug)]
struct Take {
    /// Where playback went on after the jump.
    resumed: Option<i64>,
    audio: (Vec<i64>, Vec<i64>),
    notes: (Vec<i64>, Vec<i64>),
    /// Blocks and notes in a clip that were played while transit stood still.
    unheard: usize,
    status: String,
}

impl Take {
    fn says(&self) -> String {
        let ends = |v: &Vec<i64>| format!("{} from {:?} to {:?}", v.len(), v.iter().min(), v.iter().max());
        format!(
            "playback went on at {:?}; audio blocks lie off by: before {}, after {}; notes: before {}, after {}; {} played to silence; status {:?}",
            self.resumed,
            ends(&self.audio.0),
            ends(&self.audio.1),
            ends(&self.notes.0),
            ends(&self.notes.1),
            self.unheard,
            self.status
        )
    }

    /// The take up to the jump is right: a precondition, whatever follows.
    fn right_before(&self, what: &str) {
        assert!(self.audio.0.len() > 100 && self.notes.0.len() == 3, "{what}: {}", self.says());
        assert!(together(&self.audio.0) && together(&self.notes.0), "{what}: before the jump: {}", self.says());
    }

    /// Every audio block the takes kept after the jump lies as those before it. (A take that ended at the
    /// jump keeps none.)
    fn audio_right(&self) -> bool {
        together(&[&self.audio.0[..], &self.audio.1[..]].concat())
    }

    /// The MIDI goes on for as long as the audio does, and lies as before the jump.
    fn notes_right(&self) -> bool {
        together(&[&self.notes.0[..], &self.notes.1[..]].concat()) && (self.audio.1.is_empty() || self.notes.1.len() == 3)
    }

    /// What was played after the jump is kept, all of it where it was played.
    fn right_after(&self) {
        assert!(self.audio.1.len() > 100 && self.notes.1.len() == 3, "all of it is kept: {}", self.says());
        assert!(self.audio_right() && self.notes_right(), "{}", self.says());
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

/// [`record_over`] with the pause a master makes: the host does not look from before the first message
/// until after the last.
fn record_over_messages(tag: &str, messages: &[(u64, u64, u8)], blocks: usize) -> Take {
    let mut f = Followed::new(tag);
    f.devices.borrow_mut().master.push((88, 1_000_000, CONTINUE));
    f.until_clock(90);
    let (f, pressed) = f.record_over_messages(messages, blocks);
    let take = f.judge(pressed, &f.r.t.app.engine.session_arc());
    take.right_before(tag);
    take
}

/// After the master's second Start: played from the start again, and all that was played over it is kept
/// and lies where it was played.
fn right_after_a_restart(take: &Take) {
    assert!(take.resumed.is_some_and(|at| at < 4_000), "played from the start again: {}", take.says());
    take.right_after();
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
/// it stopped and the audio lies right, but the notes end at the Stop.
#[test]
#[ignore = "#940: after the master's Stop and Continue during a take, within one frame of the host, the notes are lost"]
fn the_notes_of_a_take_go_on_as_long_as_its_audio_over_a_stop_and_continue() {
    record_over("followed-take-notes", &[(9_000_000, STOP), (1_000_000, CONTINUE)]).right_after();
}

/// The same with a pause of 112 ms between the two, many blocks long.
#[test]
#[ignore = "#940: after the master's Stop, a pause and its Continue during a take, the audio lies the pause's length late and the notes are lost"]
fn a_take_over_a_pause_and_a_continue_lies_where_it_was_played() {
    record_over_messages("followed-take-pause", &[(150, 9_000_000, STOP), (155, 1_000_000, CONTINUE)], 40).right_after();
}

/// And with a Start after the pause.
#[test]
#[ignore = "#940: after the master's Stop, a pause and its Start during a take, the audio lies seconds away from where it was played and the notes are lost"]
fn a_take_over_a_pause_and_a_start_lies_where_it_was_played() {
    right_after_a_restart(&record_over_messages("followed-take-pause-start", &[(150, 9_000_000, STOP), (155, 1_000_000, START)], 40));
}

/// A Start, then a Stop, a Continue and a Start again: four stretches of playback under one take.
#[test]
#[ignore = "#940: after several of the master's restarts during a take, the audio lies away from where it was played and the notes are lost"]
fn a_take_over_three_restarts_lies_where_it_was_played() {
    let messages = [(150, 1_000_000, START), (154, 9_000_000, STOP), (157, 1_000_000, CONTINUE), (160, 1_000_000, START)];
    right_after_a_restart(&record_over_messages("followed-take-four", &messages, 60));
}

/// The master stops for good while the host is busy: the take ends where the playback did.
#[test]
#[ignore = "#940: after the master's Stop during a take, the audio goes on until the host looks"]
fn a_take_ends_where_the_master_stopped_it_though_the_host_looks_later() {
    let take = record_over_messages("followed-take-stop", &[(150, 9_000_000, STOP)], 120);
    assert!(take.unheard == 0, "{}", take.says());
}

/// The judge accepts takes that are right: of what a take over a Start kept, two clips made by hand, on two
/// playlists, each from where its stretch of the playback was first heard, with the notes that belong there.
/// It rejects the one clip there is, and the two with the second a block off. (What arrived in the 2,800
/// frames after the Start was played to what sounded before it, and is in the first clip.)
#[test]
fn the_judge_of_a_followed_take_accepts_two_takes_cut_where_the_playback_was_heard_to_jump() {
    let mut f = Followed::new("followed-take-judge");
    f.devices.borrow_mut().master.push((88, 1_000_000, CONTINUE));
    f.until_clock(90);
    let (f, pressed) = f.record_over_messages(&[(JUMP, 1_000_000, START)], 13);
    let recorded = f.r.t.app.engine.session_arc();
    let one = f.judge(pressed, &recorded);
    one.right_before("one clip");
    assert!(!one.audio_right(), "the one clip is wrong after the Start: {}", one.says());
    let by_hand = |second_off: i64| {
        let mut s = (*recorded).clone();
        let d = f.devices.borrow();
        let jumped = d.played.windows(2).find(|w| w[0].0 > pressed && w[1].0 > w[0].0 + 1).unwrap()[1].0;
        let stopped = d.played.iter().rev().find(|p| p.0 < jumped).unwrap().0;
        let begins = d.position(jumped).unwrap() - 256;
        for track in &mut s.tracks {
            let Some(clip) = track.clips().first().cloned() else { continue };
            let (mut first, mut second) = (clip.clone(), clip.clone());
            match (&mut first.content, &mut second.content) {
                (transit_model::ClipContent::Audio { .. }, transit_model::ClipContent::Audio { offset, .. }) => {
                    // The playback's end lies in the clip where it was heard; the second stretch was heard
                    // one block later.
                    first.length = d.position(stopped).unwrap() - clip.start;
                    let gap = i64::from(jumped - stopped - 1) * 256;
                    *offset += first.length + gap;
                    second.length = clip.length - first.length - gap;
                    second.start = begins + second_off;
                }
                (transit_model::ClipContent::Midi { .. }, transit_model::ClipContent::Midi { sequence }) => {
                    // As far from the playback as the notes before the jump.
                    second.start = begins + second_off;
                    let note = sequence.notes[0];
                    sequence.notes = (0..3)
                        .map(|k| {
                            let (pitch, arrived) = d.noted[3 + k];
                            let at = d.position(arrived).unwrap() + one.notes.0[0] - begins;
                            transit_midi::Note { pitch, start: s.tempo.samples_to_ticks(at, s.sample_rate), ..note }
                        })
                        .collect();
                    second.length = 96_000;
                }
                // Clips of two kinds are never made here; left alone, they fail the judge below.
                _ => {}
            }
            let mut other = transit_model::Playlist::new("Take 1");
            other.clips.push(first);
            track.playlists.push(other);
            let active = track.playlists.iter_mut().find(|p| p.clips.iter().any(|c| c.id == clip.id)).unwrap();
            active.clips = vec![second];
        }
        drop(d);
        f.judge(pressed, &s)
    };
    let two = by_hand(0);
    two.right_before("two clips");
    two.right_after();
    assert!(!by_hand(256).audio_right(), "a block off: {}", by_hand(256).says());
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
