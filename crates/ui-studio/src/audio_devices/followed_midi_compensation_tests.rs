//! Where a recorded note lies when transit follows a MIDI clock at another tempo than the session's, on
//! the placement harness's rig (its child, for that rig): the scripted native ASIO driver beside a fake
//! MIDI clock and a fake keyboard, every time stepped.
//!
//! A note belongs at the session position the performer heard as they played it. The rig knows it without
//! the recorder: the driver presents output frame `f` at `T0 + 2 ms + f / 48 kHz`, a track placed as heard
//! was timed to the frame rendered [`DELAY`] before, and the playhead read after every block says which
//! session sample each rendered frame plays.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_rt::testing::stall;

const CLOCK: u8 = 0xf8;
const START: u8 = 0xfa;
const CONTINUE: u8 = 0xfb;
const STOP: u8 = 0xfc;
/// The session's plan delay (`latent_inserts`: five compressors of 480 samples).
const DELAY: f64 = 2_400.0;
/// How far a clip's note may lie from the position heard: half a tick (12.5 samples at the session's
/// 120 BPM; notes are stored in ticks), and one sample for the playhead's and the stamp's rounding.
const HALF_A_TICK: f64 = 13.5;

fn port(p: &PortKey) -> serde_json::Value {
    json!({"backend": p.backend.as_str(), "name": p.name, "ordinal": p.ordinal, "id": p.id})
}

struct Followed {
    r: Rig,
    midi: transit_playback::player::SteppedMidiClock,
    fake: Fake,
    drum: PortKey,
    keyboard: PortKey,
    synth: PortKey,
    /// The next Clock's number, when it is due, and the master's tempo.
    clock: u64,
    next: f64,
    bpm: f64,
    /// What the master sends 1 ms before a Clock: (the Clock's number, the message).
    master: Vec<(u64, u8)>,
    /// Keys still to play: (host time, message), in order.
    keys: std::collections::VecDeque<(u64, [u8; 3])>,
    /// The playhead after each block that played: (the next output frame, its session sample).
    played: Vec<(u64, i64)>,
}

impl Followed {
    /// The master `Drum` followed at `bpm` and running, `Keys` armed: a MIDI track that plays an external
    /// instrument, placed as `placement` says.
    fn new(tag: &str, bpm: f64, placement: &str) -> Self {
        let mut r = rig(Reference::Heard, true, Clock::Validated, tag);
        r.run(30);
        let fake = Fake::default();
        let (drum, keyboard, synth) = (fake.add_input("Drum"), fake.add_input("Keyboard"), fake.add_output("Synth"));
        let now = T0 + u64::try_from(block_ns(r.block)).unwrap();
        let midi = r.t.app.player.as_mut().unwrap().enable_midi_stepped_for_test(fake.io(), now);
        let drum_port = port(&drum);
        let mut f = Self {
            r,
            midi,
            fake,
            drum,
            keyboard,
            synth,
            clock: 0,
            next: f64::INFINITY,
            bpm,
            master: vec![(24, START)],
            keys: std::collections::VecDeque::new(),
            played: Vec::new(),
        };
        f.until("both inputs are listed", |app| app.sync_world().inputs.len() == 2);
        f.route(placement);
        f.r.cmd("midi.sync_input", json!({"port": drum_port, "mode": "transport_and_clock"}));
        f.until("following", |app| app.follow_view(&app.sync_world()).state == "following");
        f.until("both inputs are open", |app| {
            let player = app.player.as_ref().unwrap();
            player.midi_guard_view().is_some_and(|g| g.source_opening.is_some()) && player.midi_status().is_ok_and(|s| s.open_inputs == 2)
        });
        f.until("the callback plays the session", |app| app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
        f.next = f.now() as f64;
        f
    }

    /// `Keys` plays the external instrument and is placed as `placement` says.
    fn route(&mut self, placement: &str) {
        let keys = self.r.keys.unwrap().0;
        self.r.cmd("midi.output", json!({"track": keys, "port": port(&self.synth), "channel": 1}));
        self.r.cmd("mix.placement", json!({"track": keys, "value": placement}));
    }

    fn now(&self) -> u64 {
        T0 + u64::try_from(block_ns(self.r.block)).unwrap()
    }

    /// One duplex block with everything due before it, then one host step.
    fn block(&mut self) {
        let now = self.now();
        let mut sent = false;
        while self.next <= now as f64 {
            let (due, drum) = (self.next as u64, self.fake.input_port(&self.drum).unwrap());
            for &(_, message) in self.master.iter().filter(|m| m.0 == self.clock) {
                assert!(drum.deliver_at(0, due - 1_000_000, &[message]));
            }
            assert!(drum.deliver_at(0, due, &[CLOCK]));
            self.clock += 1;
            self.next += 60e9 / (24.0 * self.bpm);
            sent = true;
        }
        while self.keys.front().is_some_and(|k| k.0 <= now) {
            let (at, bytes) = self.keys.pop_front().unwrap();
            assert!(self.fake.input_port(&self.keyboard).unwrap().deliver_at(0, at, &bytes));
            sent = true;
        }
        // The ingress worker is a thread: a whole pass of it, so what was delivered is in this block.
        if sent {
            let player = self.r.t.app.player.as_ref().unwrap();
            let passes = player.midi_ingress_passes_for_test().unwrap();
            stall::until("the MIDI ingress worker passes", || player.midi_ingress_passes_for_test().unwrap() >= passes + 2);
        }
        self.r.run(1);
        let player = self.r.t.app.player.as_ref().unwrap();
        if player.is_playing() {
            self.played.push((u64::from(self.r.block) * 256, player.position()));
        }
        self.midi.settle();
        self.midi.step_to(self.now().max(self.midi.now_ns()));
    }

    fn until(&mut self, what: &str, ready: impl Fn(&crate::StudioApp) -> bool) {
        stall::until(what, || {
            self.block();
            ready(&self.r.t.app)
        });
    }

    fn until_clock(&mut self, n: u64) {
        while self.clock < n {
            self.block();
        }
    }

    /// Key `key` played `after` ns from now and released 100 ms later: its host time.
    fn play(&mut self, key: u8, after: u64) -> u64 {
        let at = self.now() + after;
        self.keys.extend([(at, [0x90, key, 100]), (at + 100_000_000, [0x80, key, 0])]);
        self.keys.make_contiguous().sort_by_key(|k| k.0);
        at
    }

    /// The session sample rendered at output frame `frame`, from the playhead on both sides of it.
    fn position_at(&self, frame: f64) -> f64 {
        let k = self.played.windows(2).find(|w| w[0].0 as f64 <= frame && frame <= w[1].0 as f64).expect("a frame that played");
        let ((f0, p0), (f1, p1)) = (k[0], k[1]);
        p0 as f64 + (frame - f0 as f64) * (p1 - p0) as f64 / (f1 - f0) as f64
    }

    /// The output frame presented at host time `at`.
    fn presented(at: u64) -> f64 {
        (at - T0 - 2_000_000) as f64 * 48_000.0 / 1e9
    }

    /// Where the pass's clip put each key's note-on.
    fn placed(&self) -> Vec<(u8, i64)> {
        let s = self.r.t.app.engine.session_arc();
        let mut out = Vec::new();
        for clip in s.track(self.r.keys.unwrap()).unwrap().clips() {
            if let transit_model::ClipContent::Midi { sequence } = &clip.content {
                let start = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
                out.extend(sequence.notes.iter().map(|n| (n.pitch, s.tempo.tick_to_samples(start + n.start, s.sample_rate))));
            }
        }
        out
    }

    /// Record pressed while the master plays, `keys` played from half a second on, then Stop: how far each
    /// note lies from the position heard as it was played (`delay`: how long before it that was rendered).
    fn record(&mut self, keys: &[(u8, u64)], delay: f64) -> Vec<(u8, f64)> {
        self.until_clock(60);
        let from = self.clock;
        assert!(self.r.t.app.is_playing(), "the master plays");
        self.r.cmd("transport.record", json!({}));
        self.until_clock(from + 20);
        let played: Vec<_> = keys.iter().map(|&(key, after)| (key, self.play(key, after))).collect();
        self.until_clock(from + 90);
        assert!(self.keys.is_empty(), "every key was played");
        self.r.cmd("transport.stop", json!({}));
        for _ in 0..60 {
            self.block();
        }
        assert!(self.r.t.app.take_plan.is_none(), "the pass ended: {}", self.r.t.app.status.last_text());
        let placed = self.placed();
        eprintln!("placed {placed:?}; status {:?}", self.r.t.app.status.last_text());
        assert_eq!(placed.len(), keys.len(), "every note is in the clip");
        played
            .iter()
            .map(|&(key, at)| {
                let note = placed.iter().find(|n| n.0 == key).expect("the note is in the clip").1;
                (key, note as f64 - self.position_at(Self::presented(at) - delay))
            })
            .collect()
    }
}

/// Keys at times on no Clock, block or tick grid.
const KEYS: [(u8, u64); 4] = [(60, 3_300_000), (62, 151_700_000), (64, 333_100_000), (65, 547_900_000)];

/// The master runs at 150 BPM in a 120 BPM session, steadily, and the track is placed as heard: every note
/// lies at the position heard when it was played, as with the master at 120 BPM.
#[test]
fn a_note_placed_as_heard_lies_where_it_was_heard_at_another_tempo_than_the_sessions() {
    for bpm in [120.0, 150.0] {
        let mut f = Followed::new(&format!("followed-heard-{bpm}"), bpm, "heard");
        let off = f.record(&KEYS, DELAY);
        eprintln!("master at {bpm}: notes lie off by {off:?}");
        assert!(off.iter().all(|o| o.1.abs() <= HALF_A_TICK), "master at {bpm}: samples from the position heard, by key: {off:?}");
    }
}

/// The same with the track placed as monitored: its keys play an external instrument at once, so a note
/// lies at the position rendered as it was played, with no delay taken off, at either tempo.
#[test]
fn a_note_placed_as_monitored_lies_where_it_was_played_at_another_tempo_than_the_sessions() {
    for bpm in [120.0, 150.0] {
        let mut f = Followed::new(&format!("followed-monitored-{bpm}"), bpm, "monitored");
        let off = f.record(&KEYS, 0.0);
        eprintln!("master at {bpm}: notes lie off by {off:?}");
        assert!(off.iter().all(|o| o.1.abs() <= HALF_A_TICK), "master at {bpm}: samples from the position rendered, by key: {off:?}");
    }
}

/// The master at 150 BPM stops, New or Open replaces the session, and the master's Continue plays the new
/// one from its start (#928): a take recorded then lies where it was heard. What the audio thread kept of
/// where the session before played is not the new playback's.
#[test]
fn a_note_placed_as_heard_in_a_session_that_replaced_a_followed_one_lies_where_it_was_heard() {
    for command in followed_take_tests::REPLACED_BY {
        let mut f = Followed::new(&format!("followed-replaced-{command}"), 150.0, "heard");
        f.master.extend([(60, STOP), (96, CONTINUE)]);
        f.until_clock(64);
        assert!(!f.r.t.app.is_playing(), "{command}: the master stopped");
        let before = f.played.len();
        followed_take_tests::replace(&mut f.r, command);
        if command == "session.new" {
            // The new session as the rig's first one: as much delay, and the track's port and placement.
            let bed = new_track(&mut f.r.t, "audio", "Bed", None);
            latent_inserts(&mut f.r.t, bed);
            let keys = f.r.keys.unwrap().0;
            f.r.cmd("mix.mute", json!({"tracks": [keys], "value": true}));
            f.route("heard");
        }
        f.until("the callback plays the new session", |app| app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
        f.until_clock(108);
        let start = f.played.get(before).expect("the Continue plays").1;
        assert!((0..12_000).contains(&start), "{command}: played from the new session's start, not from the old one's place: {start}");
        let off = f.record(&KEYS, DELAY);
        eprintln!("{command}, master at 150: notes lie off by {off:?}");
        assert!(off.iter().all(|o| o.1.abs() <= HALF_A_TICK), "{command}: samples from the position heard, by key: {off:?}");
    }
}

/// A punch in while the master plays: a note played after the Record press and before the pass latches a
/// block later. It keeps its frames as captured, so it lies late by the time from where it was heard to the
/// latch times the tempo's difference (599 samples here; the notes after the latch are right). Those frames
/// reach the take before the audio thread knows the latch or the delay it was heard with.
#[test]
#[ignore = "witness: a note between the Record press and the latch of a punch is placed as if the master ran at the session's tempo"]
fn a_note_played_between_the_record_press_and_the_latch_lies_where_it_was_heard() {
    let mut f = Followed::new("followed-press-150", 150.0, "heard");
    f.until_clock(60);
    f.r.cmd("transport.record", json!({}));
    let at = f.play(60, 100_000);
    f.until_clock(150);
    f.r.cmd("transport.stop", json!({}));
    for _ in 0..60 {
        f.block();
    }
    let placed = f.placed();
    let note = placed.iter().find(|n| n.0 == 60).expect("the note is in the clip").1;
    let off = note as f64 - f.position_at(Followed::presented(at) - DELAY);
    assert!(off.abs() <= HALF_A_TICK, "{off} samples from the position heard");
}
