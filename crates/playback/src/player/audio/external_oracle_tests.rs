//! An independent oracle for the external controller chase (ADR 0071 C2): two histories built
//! apart from the chase's own code.
//!
//! * The **timeline history** derives what every attack must hear from the fixture's writes by a
//!   deliberately plain traversal: writes in time order, session track order at one sample, and on
//!   one track at one sample bank selects before the program (the output's same-time order, which
//!   the oracle assumes); a program selects from the bank latched when it is written; nothing
//!   unwritten has a default.
//! * The **device history** replays only what the fake port actually received from the real
//!   output worker, in order: every controller value, the bank latch, the program and the bank that
//!   selected it, pitch bend, channel pressure, and a Reset All Controllers' effect.
//!
//! Every expected attack (known from the fixture, so an omitted note is caught) must be delivered,
//! in order, onto the required state of every kind the chase restores; and at a loop wrap nothing
//! is sent that changes nothing (an absolute controller, bend or pressure equal to the device's
//! value, or a program reload of the patch already sounding). The playback path runs end to end:
//! `External` on the audio side, the ring, and the worker passing synchronously on host times the
//! test chooses ([`Wire`]).
//!
//! The player follows a transport script (play spans, which make starts and locates; wraps; Stop),
//! with host time taken from the frames rendered, never from the song position, a constant output
//! offset and per-block delay compensation and host-time availability.
//!
//! What this oracle does not check: timing (a send's instant is the worker pass that sent it; only
//! order and state are checked); a lone bank select sent again at a wrap; the wrap check where a
//! wrap's sends do not go out at the wrap's own instant (an output offset, delay compensation,
//! unknown host time); live echo; several ports and several channels.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::player::midi_out::wire::Wire;
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{ChannelFormat, Clip, MidiOutChannel, MidiOutPort, TrackKind};

const H0: u64 = 1_000_000_000;
const NS: u64 = 1_000;
/// Samples per tick at 120 BPM and 48 kHz.
const TICK: i64 = 25;

/// One controller write: session track index, tick, kind, value (a bend's signed value).
#[derive(Clone, Copy, Debug)]
struct Write {
    track: usize,
    tick: i64,
    kind: CtrlKind,
    value: i32,
}

fn w(track: usize, tick: i64, kind: CtrlKind, value: i32) -> Write {
    Write { track, tick, kind, value }
}

/// A controller the chase restores as a value (ADR 0071 C2 and the controller categories): not a
/// parameter-number or channel mode controller, and not a note prefix (CC 84, CC 88).
fn restored(cc: usize) -> bool {
    !matches!(cc, 6 | 38 | 84 | 88 | 96..=101 | 120..=127)
}

/// The state the oracle follows on one channel. `None`: never written (the timeline) or unknown
/// (the device).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct State {
    /// Every controller number; CC 0 and CC 32 are the bank latch.
    cc: [Option<u8>; 128],
    /// The 14-bit bend as sent (center 8192).
    bend: Option<u16>,
    pressure: Option<u8>,
    program: Option<u8>,
    /// The bank latch when the program was selected.
    selecting: [Option<u8>; 2],
    /// Per controller number, then bend and pressure: the value was heard after the last program
    /// change (the program-change ruling treats every value sent before it as unknown, so a wrap
    /// sending it again changes something transit can know of).
    fresh: [bool; 130],
}

impl Default for State {
    fn default() -> Self {
        Self { cc: [None; 128], bend: None, pressure: None, program: None, selecting: [None; 2], fresh: [false; 130] }
    }
}

impl State {
    fn apply(&mut self, kind: CtrlKind, value: i32) {
        let v7 = u8::try_from(value.clamp(0, 127)).unwrap();
        match kind {
            CtrlKind::Cc(121) => {
                // Reset All Controllers: what it resets is unknown to the oracle; bank and program stay.
                for (n, c) in self.cc.iter_mut().enumerate() {
                    if n != 0 && n != 32 {
                        *c = None;
                    }
                }
                (self.bend, self.pressure) = (None, None);
            }
            CtrlKind::Cc(n) => self.cc[usize::from(n & 0x7F)] = Some(v7),
            CtrlKind::Program => (self.program, self.selecting) = (Some(v7), [self.cc[0], self.cc[32]]),
            CtrlKind::PitchBend => self.bend = Some(u16::try_from(value.saturating_add(8192).clamp(0, 16383)).unwrap()),
            CtrlKind::ChannelPressure => self.pressure = Some(v7),
            CtrlKind::PolyPressure(_) => {}
        }
    }

    /// The device state after `message` (channel 1 only; anything else is not followed).
    fn hear(&mut self, message: &[u8]) {
        match *message {
            [0xC0, ..] => self.fresh = [false; 130],
            [0xB0, cc, _] => self.fresh[usize::from(cc & 0x7F)] = true,
            [0xE0, ..] => self.fresh[128] = true,
            [0xD0, ..] => self.fresh[129] = true,
            _ => {}
        }
        match *message {
            [0xB0, cc, v] => self.apply(CtrlKind::Cc(cc), i32::from(v)),
            [0xC0, p, ..] => self.apply(CtrlKind::Program, i32::from(p)),
            [0xD0, p, ..] => self.apply(CtrlKind::ChannelPressure, i32::from(p)),
            [0xE0, lsb, msb] => self.apply(CtrlKind::PitchBend, (i32::from(lsb) | (i32::from(msb) << 7)) - 8192),
            _ => {}
        }
    }

    /// Where the device (`self`) misses what the timeline `required`: every restored kind written
    /// equal, and the program's selecting bank where the timeline wrote one.
    fn misses(&self, required: &Self) -> Option<String> {
        let mut wrong = Vec::new();
        for (n, (have, want)) in self.cc.iter().zip(required.cc.iter()).enumerate() {
            if restored(n) && want.is_some() && have != want {
                wrong.push(format!("CC {n}"));
            }
        }
        if required.bend.is_some() && self.bend != required.bend {
            wrong.push("bend".into());
        }
        if required.pressure.is_some() && self.pressure != required.pressure {
            wrong.push("pressure".into());
        }
        if required.program.is_some() && self.program != required.program {
            wrong.push("program".into());
        }
        for (i, name) in ["selecting MSB", "selecting LSB"].into_iter().enumerate() {
            if required.program.is_some() && required.selecting[i].is_some() && self.selecting[i] != required.selecting[i] {
                wrong.push(name.into());
            }
        }
        (!wrong.is_empty()).then(|| format!("{wrong:?}: device {}, required {}", self.brief(), required.brief()))
    }

    /// The written part, for messages.
    fn brief(&self) -> String {
        let cc: Vec<(usize, u8)> = self.cc.iter().enumerate().filter_map(|(n, v)| v.map(|v| (n, v))).collect();
        format!("cc {cc:?} bend {:?} pressure {:?} program {:?} selecting {:?}", self.bend, self.pressure, self.program, self.selecting)
    }

    /// Whether `message` at a wrap changes nothing on this device (`required` is the loop start's
    /// state, for a program reload).
    fn changeless(&self, message: &[u8], required: &Self) -> bool {
        match *message {
            [0xB0, cc, v] if restored(usize::from(cc)) && cc != 0 && cc != 32 => self.fresh[usize::from(cc)] && self.cc[usize::from(cc)] == Some(v),
            [0xE0, lsb, msb] => self.fresh[128] && self.bend == Some(u16::from(lsb) | (u16::from(msb) << 7)),
            [0xD0, p, ..] => self.fresh[129] && self.pressure == Some(p),
            // A reload of the patch already sounding with the right latch.
            [0xC0, ..] => {
                self.program == required.program
                    && self.selecting == required.selecting
                    && [self.cc[0], self.cc[32]] == [required.cc[0], required.cc[32]]
            }
            _ => false,
        }
    }
}

/// One move of the transport the player makes, in ticks.
#[derive(Clone, Copy, Debug)]
enum Move {
    /// Play `from..to`: a start when nothing plays (the first move, or after [`Move::Stop`]), else
    /// a locate from where playback stands, forward or backward.
    Play(i64, i64),
    /// The loop wraps: playback stands at the loop's end and plays `start..end` again.
    Wrap,
    /// Stop: one stopped block where playback stands; host time runs on.
    Stop,
}

/// `laps` laps of the loop from its start: the first a start, each later one a wrap.
fn laps(laps: usize) -> Vec<Move> {
    let mut moves = vec![Move::Play(LOOP.0, LOOP.1)];
    moves.extend(std::iter::repeat_n(Move::Wrap, laps.saturating_sub(1)));
    moves
}

/// The loop of the written fixtures, in ticks.
const LOOP: (i64, i64) = (1920, 2880);

/// What a block carries besides its position: the mix's delay compensation and whether host time
/// is known (`false`: the block has none, as when the device clock is unavailable).
#[derive(Clone, Copy, Debug)]
struct Timing {
    delay_ns: u64,
    host_known: bool,
}

/// Every block: no delay compensation, host time known.
fn steady(_move: usize, _tick: i64) -> Timing {
    Timing { delay_ns: 0, host_known: true }
}

/// A written schedule on one port and channel: controller writes on `tracks` tracks, notes on
/// track 0, a loop `start..end` (ticks), the transport's `moves`, every track's output offset, and
/// each block's timing from its move's index and its first tick.
#[derive(Clone, Debug)]
struct Fixture {
    tracks: usize,
    writes: Vec<Write>,
    /// (tick, pitch), each 100 ticks long.
    notes: Vec<(i64, u8)>,
    start: i64,
    end: i64,
    moves: Vec<Move>,
    offset_ms: f32,
    timing: fn(usize, i64) -> Timing,
}

impl Fixture {
    fn new(tracks: usize, writes: Vec<Write>, notes: Vec<(i64, u8)>, moves: Vec<Move>) -> Self {
        Self { tracks, writes, notes, start: LOOP.0, end: LOOP.1, moves, offset_ms: 0.0, timing: steady }
    }

    fn session(&self) -> (Session, Vec<u64>) {
        let mut s = Session::default();
        let mut ids = Vec::new();
        for k in 0..self.tracks {
            let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            s.track_mut(t).unwrap().midi_output = MidiOutput::External {
                port: MidiOutPort { name: "A".into(), ..MidiOutPort::default() },
                channel: MidiOutChannel::Channel(0),
                offset_ms: self.offset_ms,
            };
            let ctrls: Vec<CtrlEvent> =
                self.writes.iter().filter(|w| w.track == k).map(|w| CtrlEvent { tick: w.tick, channel: 0, kind: w.kind, value: w.value }).collect();
            let notes: Vec<Note> = if k == 0 {
                self.notes
                    .iter()
                    .map(|&(tick, pitch)| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start: tick, length: 100 })
                    .collect()
            } else {
                Vec::new()
            };
            let cid = s.new_clip_id();
            let last = self.moves.iter().filter_map(|&m| self.span(m)).map(|(_, to)| to).max().unwrap_or(self.end);
            let length = (last.max(self.end) + 960) * TICK;
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, length, Sequence { notes: notes.into(), ctrls }));
            ids.push(t.0);
        }
        (s, ids)
    }

    /// The timeline history: the state in force just before `tick`. Writes go in time order; at one
    /// sample, session track order; on one track at one sample, bank selects before the program
    /// (the output's same-time order), whatever order the clip lists them in.
    fn required(&self, tick: i64) -> State {
        let mut order: Vec<&Write> = self.writes.iter().filter(|w| w.tick < tick).collect();
        order.sort_by_key(|w| (w.tick, w.track, matches!(w.kind, CtrlKind::Program)));
        let mut state = State::default();
        for w in order {
            state.apply(w.kind, w.value);
        }
        state
    }

    /// The ticks a move plays (`None` for Stop).
    fn span(&self, m: Move) -> Option<(i64, i64)> {
        match m {
            Move::Play(from, to) => Some((from, to)),
            Move::Wrap => Some((self.start, self.end)),
            Move::Stop => None,
        }
    }

    /// The attacks the content plays, in order: each move's notes in the ticks it plays.
    fn attacks(&self) -> Vec<(i64, u8)> {
        let mut out = Vec::new();
        for (from, to) in self.moves.iter().filter_map(|&m| self.span(m)) {
            out.extend(self.notes.iter().copied().filter(|&(t, _)| t >= from && t < to));
        }
        out
    }

    /// The host time of each wrap's first block when this fixture's sends at a wrap go out at the
    /// wrap's own instant (no output offset, no delay compensation, host time known); else none, and
    /// the wrap check does not apply.
    fn wrap_instants(&self, wraps: Vec<u64>) -> Vec<u64> {
        let plain = self.offset_ms == 0.0
            && self.moves.iter().enumerate().all(|(k, &m)| {
                self.span(m).is_none_or(|(from, to)| {
                    (from..to).all(|tick| {
                        let t = (self.timing)(k, tick);
                        t.delay_ns == 0 && t.host_known
                    })
                })
            });
        if plain { wraps } else { Vec::new() }
    }
}

/// The oracle's player: the audio side (`External`) and the real worker on a fake port, with host
/// time taken from the frames rendered (a device's clock: it never goes back at a wrap, a locate or
/// a Stop), apart from the song position.
struct Player<'a> {
    f: &'a Fixture,
    s: Session,
    wire: Wire,
    external: External,
    rendered: u64,
}

impl Player<'_> {
    /// One block of move `k` at sample `pos`: the host time it is presented at.
    fn block(&mut self, k: usize, pos: i64, frames: usize, playing: bool) -> u64 {
        let host = H0 + self.rendered * NS;
        let timing = (self.f.timing)(k, pos.div_euclid(TICK));
        // Everything of earlier blocks due by now goes out before this block's instant, so a send
        // at a wrap's own instant is the wrap's.
        self.wire.pass(host - 1);
        let b = Block {
            playing,
            position: pos,
            frames,
            host_ns: timing.host_known.then_some(host),
            delay_ns: timing.delay_ns,
            ns_per_frame: NS as f64,
            plan: PlanGeneration::from_raw(1),
        };
        self.external.block(&self.s, b);
        self.wire.pass(host);
        self.rendered += frames as u64;
        host
    }
}

/// Plays the fixture's moves through the real worker: what the port received with the instant of
/// each send, and the host time of each wrap.
fn play(f: &Fixture, block: usize) -> (Vec<(u64, Vec<u8>)>, Vec<u64>) {
    let (s, ids) = f.session();
    let offset_ns = (f64::from(f.offset_ms) * 1e6) as i64;
    let destinations: Vec<(u64, MidiOutChannel, i64)> = ids.iter().map(|&id| (id, MidiOutChannel::Channel(0), offset_ns)).collect();
    let (wire, out) = Wire::new("A", &destinations);
    let mut p = Player { f, s, wire, external: External::new(out), rendered: 0 };
    let mut wraps = Vec::new();
    // Where playback stands (samples), `None` while stopped.
    let mut at: Option<i64> = None;
    for (k, &m) in f.moves.iter().enumerate() {
        let Some((from, to)) = f.span(m) else {
            p.block(k, at.unwrap_or(0), block, false);
            at = None;
            continue;
        };
        // A move never starts inside a note: what a jump restarts there is not the oracle's.
        assert!(!f.notes.iter().any(|&(t, _)| t < from && from < t + 100), "move {k} starts inside a note");
        if matches!(m, Move::Wrap) {
            assert_eq!(at, Some(f.end * TICK), "a wrap is made at the loop's end");
            p.external.mark_wrap(f.end * TICK);
        }
        let (mut pos, end) = (from * TICK, to * TICK);
        while pos < end {
            let frames = block.min(usize::try_from(end - pos).unwrap());
            let host = p.block(k, pos, frames, true);
            if matches!(m, Move::Wrap) && pos == from * TICK {
                wraps.push(host);
            }
            pos += frames as i64;
        }
        at = Some(end);
    }
    p.wire.pass(u64::MAX);
    let log = p.wire.log();
    assert_eq!(log.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>(), p.wire.received(), "the log is what the port received");
    (log, f.wrap_instants(wraps))
}

/// The oracle: every expected attack delivered once, in order, onto the required state; nothing
/// changeless sent at a wrap.
fn check(f: &Fixture, log: &[(u64, Vec<u8>)], wraps: &[u64]) -> Result<(), String> {
    let mut device = State::default();
    let mut expected = f.attacks().into_iter();
    let loop_start = f.required(f.start);
    for (k, (at, m)) in log.iter().enumerate() {
        if wraps.contains(at) && device.changeless(m, &loop_start) {
            return Err(format!("send {k} at a wrap changes nothing: {m:x?} onto {}", device.brief()));
        }
        if let [0x90, pitch, velocity] = *m.as_slice()
            && velocity > 0
        {
            let Some((tick, want)) = expected.next() else { return Err(format!("send {k}: an attack the content does not play: {m:x?}")) };
            if pitch != want {
                return Err(format!("send {k}: attack {pitch} where {want} at tick {tick} was due"));
            }
            if let Some(miss) = device.misses(&f.required(tick)) {
                return Err(format!("send {k}: the attack at tick {tick} hears the wrong state: {miss}"));
            }
        }
        device.hear(m);
    }
    match expected.next() {
        Some((tick, pitch)) => Err(format!("the attack {pitch} at tick {tick} was never delivered")),
        None => Ok(()),
    }
}

const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];

fn every_block_size_passes(f: &Fixture) {
    for block in BLOCKS {
        let (log, wraps) = play(f, block);
        if let Err(e) = check(f, &log, &wraps) {
            panic!("block {block}: {e}\nfixture {f:?}\nlog {log:x?}");
        }
    }
}

// The oracle's own controls: it must reject an omitted attack, an attack on the wrong state and a
// changeless send at a wrap, from hand-made device histories.

fn hand_fixture() -> Fixture {
    Fixture::new(1, vec![w(0, 0, CtrlKind::Cc(1), 2), w(0, 0, CtrlKind::Program, 5)], vec![(1920, 60)], laps(2))
}

#[test]
fn the_oracle_accepts_a_correct_history_and_rejects_an_omitted_attack() {
    let f = hand_fixture();
    let on = vec![0x90, 60, 100];
    let good = [(1, vec![0xC0, 5]), (1, vec![0xB0, 1, 2]), (1, on.clone()), (9, on.clone())];
    assert_eq!(check(&f, &good, &[9]), Ok(()));
    let omitted = [(1, vec![0xC0, 5]), (1, vec![0xB0, 1, 2]), (1, on.clone())];
    assert!(check(&f, &omitted, &[9]).unwrap_err().contains("never delivered"));
    let extra = [(1, vec![0xC0, 5]), (1, vec![0xB0, 1, 2]), (1, on.clone()), (9, on.clone()), (9, on)];
    assert!(check(&f, &extra, &[9]).unwrap_err().contains("does not play"));
}

#[test]
fn the_oracle_selects_a_program_from_the_bank_written_on_its_own_sample_on_its_track() {
    // Listed program first, bank second, on one track at one tick: the bank still selects it.
    let f = Fixture { writes: vec![w(0, 30, CtrlKind::Program, 5), w(0, 30, CtrlKind::Cc(0), 2)], ..hand_fixture() };
    assert_eq!((f.required(31).program, f.required(31).selecting), (Some(5), [Some(2), None]));
    // On a later track at that tick, the bank latches after the program (session track order).
    let f = Fixture { tracks: 2, writes: vec![w(0, 30, CtrlKind::Program, 5), w(1, 30, CtrlKind::Cc(0), 2)], ..hand_fixture() };
    assert_eq!((f.required(31).selecting, f.required(31).cc[0]), ([None, None], Some(2)));
}

#[test]
fn the_oracle_rejects_a_wrong_state_and_a_changeless_send_at_a_wrap() {
    let f = hand_fixture();
    let on = vec![0x90, 60, 100];
    let unchased = [(1, vec![0xC0, 5]), (1, on.clone()), (9, on.clone())];
    assert!(check(&f, &unchased, &[9]).unwrap_err().contains("CC 1"));
    let loud = [(1, vec![0xC0, 5]), (1, vec![0xB0, 1, 2]), (1, on.clone()), (9, vec![0xB0, 1, 2]), (9, on.clone())];
    assert!(check(&f, &loud, &[9]).unwrap_err().contains("changes nothing"));
    let reload = [(1, vec![0xC0, 5]), (1, vec![0xB0, 1, 2]), (1, on.clone()), (9, vec![0xC0, 5]), (9, on)];
    assert!(check(&f, &reload, &[9]).unwrap_err().contains("changes nothing"));
}

#[test]
fn the_oracle_follows_bend_pressure_and_pedals_and_ignores_what_the_chase_does_not_restore() {
    let f = Fixture::new(
        1,
        vec![
            w(0, 0, CtrlKind::PitchBend, -8192),
            w(0, 0, CtrlKind::ChannelPressure, 40),
            w(0, 0, CtrlKind::Cc(64), 127),
            w(0, 0, CtrlKind::Cc(84), 60),
            w(0, 0, CtrlKind::Cc(6), 2),
        ],
        vec![(1920, 60)],
        laps(1),
    );
    let on = vec![0x90, 60, 100];
    let good = [(1, vec![0xE0, 0, 0]), (1, vec![0xD0, 40]), (1, vec![0xB0, 64, 127]), (1, on.clone())];
    assert_eq!(check(&f, &good, &[]), Ok(()));
    let bent = [(1, vec![0xE0, 0, 64]), (1, vec![0xD0, 40]), (1, vec![0xB0, 64, 127]), (1, on.clone())];
    assert!(check(&f, &bent, &[]).unwrap_err().contains("bend"));
    let dry = [(1, vec![0xE0, 0, 0]), (1, vec![0xD0, 40]), (1, on)];
    assert!(check(&f, &dry, &[]).unwrap_err().contains("CC 64"));
}

// The situations of main's external path before the chase (assessment section 1): each a fixture
// on one hardware synth's port and channel.

/// Every kind a musician's test clip writes before the play position: a filter (CC 74), sustain
/// down, bank 2 then program 7, a pitch bend and channel pressure; notes from tick 1920.
fn before_the_position() -> Vec<Write> {
    vec![
        w(0, 10, CtrlKind::Cc(74), 30),
        w(0, 20, CtrlKind::Cc(64), 127),
        w(0, 30, CtrlKind::Cc(0), 2),
        w(0, 40, CtrlKind::Program, 7),
        w(0, 50, CtrlKind::PitchBend, 4000),
        w(0, 60, CtrlKind::ChannelPressure, 90),
    ]
}

fn play_from_stop(writes: Vec<Write>) -> Fixture {
    Fixture::new(1, writes, vec![(1920, 60), (2160, 62)], vec![Move::Play(1920, 2400)])
}

/// Play from Stop with a filter written before the position: the first attack hears it.
fn filter_before_play() -> Fixture {
    play_from_stop(vec![w(0, 10, CtrlKind::Cc(74), 30)])
}

/// Play from Stop with the sustain pedal down before the position.
fn sustain_before_play() -> Fixture {
    play_from_stop(vec![w(0, 20, CtrlKind::Cc(64), 127)])
}

/// Play from Stop with bank 2's program 7 selected before the position.
fn patch_before_play() -> Fixture {
    play_from_stop(vec![w(0, 30, CtrlKind::Cc(0), 2), w(0, 40, CtrlKind::Program, 7)])
}

/// Play from Stop with a pitch bend in force before the position.
fn bend_before_play() -> Fixture {
    play_from_stop(vec![w(0, 50, CtrlKind::PitchBend, 4000)])
}

/// A locate while playing, from bar 1 into a part with everything written before it.
fn locate_into_everything() -> Fixture {
    // Written between the part bar 1 plays and the locate's position, so playback never sends them.
    let mut writes: Vec<Write> = before_the_position().into_iter().map(|x| Write { tick: x.tick + 1000, ..x }).collect();
    // Bar 1 plays with other values, so the device leaves bar 1 holding them.
    writes.extend([w(0, 0, CtrlKind::Cc(74), 100), w(0, 1, CtrlKind::PitchBend, 0)]);
    Fixture::new(1, writes, vec![(0, 48), (1920, 60)], vec![Move::Play(0, 240), Move::Play(1920, 2400)])
}

/// A loop whose start has the sustain pedal down (pressed before the loop), played from bar 1 and
/// wrapped twice: every lap's attack needs the pedal down.
fn sustain_across_the_loop_point() -> Fixture {
    Fixture::new(1, vec![w(0, 20, CtrlKind::Cc(64), 127)], vec![(1920, 60), (2400, 62)], vec![Move::Play(0, 2880), Move::Wrap, Move::Wrap])
}

/// A filter swept inside the loop: every lap must start at the value in force at the loop start.
fn filter_swept_inside_the_loop() -> Fixture {
    let writes = vec![w(0, 10, CtrlKind::Cc(74), 20), w(0, 2000, CtrlKind::Cc(74), 60), w(0, 2600, CtrlKind::Cc(74), 110)];
    Fixture::new(1, writes, vec![(1920, 60), (2400, 62)], laps(3))
}

/// A program and a note on one tick (ADR 0071 C1, on main): the program goes first.
fn program_on_the_notes_tick() -> Fixture {
    Fixture::new(1, vec![w(0, 1920, CtrlKind::Cc(0), 1), w(0, 1920, CtrlKind::Program, 3)], vec![(1920, 60)], laps(1))
}

#[test]
fn a_program_on_a_notes_own_tick_precedes_it() {
    every_block_size_passes(&program_on_the_notes_tick());
}

// The situations main's external path got wrong before the chase: each attack now hears the
// required state at every block size.

#[test]
fn play_from_stop_restores_a_filter_a_pedal_a_patch_and_a_bend_written_before_it() {
    for f in [filter_before_play(), sustain_before_play(), patch_before_play(), bend_before_play()] {
        every_block_size_passes(&f);
    }
}

#[test]
fn a_locate_while_playing_restores_everything_written_before_it() {
    every_block_size_passes(&locate_into_everything());
}

#[test]
fn a_pedal_held_across_the_loop_point_stays_down_from_lap_two() {
    every_block_size_passes(&sustain_across_the_loop_point());
}

#[test]
fn a_filter_swept_inside_the_loop_restarts_at_the_loop_start_value_every_lap() {
    every_block_size_passes(&filter_swept_inside_the_loop());
}

// Transport fixtures: host time runs on with the frames rendered while the song position jumps.

/// One track on one channel whose loop start needs modulation 20 and bank 1's program 5, while the
/// loop's own lap leaves modulation 90 and bank 2's program 7; past the loop's end the content
/// writes 20 and bank 1's program 5 again. Notes in the loop only; `moves` are the transport's.
fn locate_fixture(moves: Vec<Move>) -> Fixture {
    let (start, end) = LOOP;
    let writes = vec![
        w(0, 0, CtrlKind::Cc(1), 20),
        w(0, 10, CtrlKind::Cc(0), 1),
        w(0, 20, CtrlKind::Program, 5),
        w(0, start + 100, CtrlKind::Cc(1), 90),
        w(0, start + 150, CtrlKind::Cc(0), 2),
        w(0, start + 160, CtrlKind::Program, 7),
        w(0, end + 40, CtrlKind::Cc(1), 20),
        w(0, end + 50, CtrlKind::Cc(0), 1),
        w(0, end + 60, CtrlKind::Program, 5),
    ];
    Fixture::new(1, writes, vec![(start, 60), (start + 240, 62), (start + 600, 64)], moves)
}

/// (a) Playback starts past the loop's end, then a backward locate to the loop's start, then two
/// wraps.
fn backward_locate_then_wraps() -> Fixture {
    let (start, end) = LOOP;
    locate_fixture(vec![Move::Play(end + 100, end + 300), Move::Play(start, end), Move::Wrap, Move::Wrap])
}

/// (b) Forward locates inside the loop and past its end, back by a locate, wraps.
fn forward_locates_then_wraps() -> Fixture {
    let (start, end) = LOOP;
    locate_fixture(vec![
        Move::Play(start, start + 50),
        Move::Play(start + 400, end),
        Move::Wrap,
        Move::Play(end + 100, end + 300),
        Move::Play(start, end),
        Move::Wrap,
        Move::Wrap,
    ])
}

/// (c) Stop, then Play at an earlier position: inside the loop, and again after playing past it.
fn stop_then_play_earlier() -> Fixture {
    let (start, end) = LOOP;
    locate_fixture(vec![
        Move::Play(start, start + 500),
        Move::Stop,
        Move::Play(start, end),
        Move::Wrap,
        Move::Play(end + 100, end + 300),
        Move::Stop,
        Move::Play(start, end),
        Move::Wrap,
        Move::Wrap,
    ])
}

#[test]
fn locates_wraps_and_stops_restore_the_loop_start_and_no_wrap_repeats_what_the_device_has() {
    for f in [backward_locate_then_wraps(), forward_locates_then_wraps(), stop_then_play_earlier()] {
        every_block_size_passes(&f);
    }
}

// The three defects of an audio-side memory of what was sent (#791, pinned as KNOWN DEFECTs on the
// earlier branch): with the memory in the output thread, recorded in send order, each passes.

/// Round two's F1 on bank select `cc`: before a loop, bank 1 selects program 5 and bank 3 is
/// latched. Inside it, relative to its start, track A writes bank 2 at tick 6 and bank 3 at 14,
/// track B program 5 at 10, track C bank 1 at 2 (all in one block from 512 frames). Continuous play
/// leaves bank 2's program 5 sounding with bank 3 latched, so every wrap must select bank 1's
/// program 5 again before the attack on the loop's first sample.
fn shared_bank_fixture(cc: u8) -> Fixture {
    let (start, _) = LOOP;
    let bank = CtrlKind::Cc(cc);
    let writes = vec![
        w(0, 0, bank, 1),
        w(0, 1, CtrlKind::Program, 5),
        w(0, 2, bank, 3),
        w(0, start + 6, bank, 2),
        w(0, start + 14, bank, 3),
        w(1, start + 10, CtrlKind::Program, 5),
        w(2, start + 2, bank, 1),
    ];
    Fixture::new(3, writes, vec![(start, 60)], laps(3))
}

#[test]
fn a_shared_channels_bank_is_the_one_that_selected_the_program_in_send_order() {
    for cc in [0, 32] {
        every_block_size_passes(&shared_bank_fixture(cc));
    }
}

const F2_START: i64 = 1920;

/// Round two's F2: one track, a constant 3 ms output offset, the loop start needing modulation 20.
/// In the first lap playback sends 20 with 22 ms of delay compensation; the compensation then drops
/// to 0 and 90 goes 5 ms later. The worker clamps 90 behind 20 and the device ends at 90.
fn compensation_drop_fixture() -> Fixture {
    let (start, end) = (F2_START, F2_START + 3840);
    let wm = |tick: i64, value: i32| w(0, tick, CtrlKind::Cc(1), value);
    Fixture {
        start,
        end,
        offset_ms: 3.0,
        timing: compensation_drop,
        ..Fixture::new(
            1,
            vec![wm(0, 20), wm(start + 100, 20), wm(start + 300, 90)],
            vec![(start, 60)],
            vec![Move::Play(start, end), Move::Wrap, Move::Wrap],
        )
    }
}

/// 22 ms of delay compensation until 200 ticks into the first lap, none after.
fn compensation_drop(k: usize, tick: i64) -> Timing {
    Timing { delay_ns: if k == 0 && tick < F2_START + 200 { 22_000_000 } else { 0 }, host_known: true }
}

#[test]
fn a_drop_in_delay_compensation_leaves_the_wrap_deciding_on_what_the_device_ended_with() {
    every_block_size_passes(&compensation_drop_fixture());
}

/// The zero-stamp case: host time known for the first lap and the first wrap, then unknown from
/// 200 ticks into the second lap on; playback's 90 then goes with stamp 0, sent at once.
fn unknown_host_fixture() -> Fixture {
    let (start, _) = LOOP;
    let wm = |tick: i64, value: i32| w(0, tick, CtrlKind::Cc(1), value);
    Fixture { timing: host_lost, ..Fixture::new(1, vec![wm(0, 20), wm(start + 300, 90)], vec![(start, 60)], laps(3)) }
}

/// Host time known until 200 ticks into the second lap (move 1), unknown after.
fn host_lost(k: usize, tick: i64) -> Timing {
    Timing { delay_ns: 0, host_known: k == 0 || (k == 1 && tick < LOOP.0 + 200) }
}

#[test]
fn a_host_time_lost_during_play_leaves_the_wrap_deciding_on_what_was_sent() {
    every_block_size_passes(&unknown_host_fixture());
}

/// A pedal pressed and then eased below 64 by its clip before a locate: the device must end at the
/// eased value (the half-pedal case; on an external port the last write is what the device holds).
#[test]
fn a_pedal_eased_below_64_after_its_press_is_restored_at_its_eased_value() {
    let (start, end) = LOOP;
    let f = Fixture::new(
        1,
        vec![w(0, 100, CtrlKind::Cc(64), 127), w(0, 200, CtrlKind::Cc(64), 40)],
        vec![(start, 60)],
        vec![Move::Play(0, 50), Move::Play(start, end), Move::Wrap],
    );
    every_block_size_passes(&f);
}

/// A small deterministic generator (no randomness at run time beyond the seed).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n.max(1)
    }
}

/// A schedule from `seed`: one to three tracks on one channel; modulation, filter, sustain, bend,
/// bank selects and programs on any track; small value ranges so unchanged and changed wraps both
/// occur; nothing written on a note's own tick.
fn generated(seed: u64) -> Fixture {
    let mut r = Lcg(seed.wrapping_add(0x9E37_79B9));
    let (start, end) = LOOP;
    let notes = vec![(start, 60), (start + 240, 62), (start + 600, 64)];
    let tracks = 1 + r.next(3) as usize;
    let mut writes = vec![w(0, 10, CtrlKind::Cc(0), r.next(2) as i32), w(0, 20, CtrlKind::Program, r.next(3) as i32)];
    for _ in 0..(2 + r.next(12)) {
        let track = r.next(tracks as u64) as usize;
        let (kind, value) = match r.next(7) {
            0 => (CtrlKind::Cc(1), r.next(3) as i32),
            1 => (CtrlKind::Cc(74), r.next(3) as i32),
            2 => (CtrlKind::Cc(64), [0, 127][r.next(2) as usize]),
            3 => (CtrlKind::PitchBend, [-8192, 0, 4000][r.next(3) as usize]),
            4 => (CtrlKind::Cc(0), r.next(2) as i32),
            5 => (CtrlKind::Cc(32), r.next(2) as i32),
            _ => (CtrlKind::Program, r.next(3) as i32),
        };
        let mut tick = r.next(end as u64) as i64;
        if notes.iter().any(|&(t, _)| t == tick) {
            tick += 1;
        }
        writes.push(w(track, tick, kind, value));
    }
    Fixture::new(tracks, writes, notes, laps(3))
}

#[test]
fn every_generated_attack_hears_the_required_state_and_no_wrap_sends_what_changes_nothing() {
    for seed in 0..24 {
        let f = generated(seed);
        for block in BLOCKS {
            let (log, wraps) = play(&f, block);
            assert_eq!(wraps.len(), 2);
            if let Err(e) = check(&f, &log, &wraps) {
                panic!("seed {seed}, block {block}: {e}\nfixture {f:?}\nlog {log:x?}");
            }
        }
    }
}

/// A track silenced by its muted group (#818) sends no chase state at a start, a locate or a wrap,
/// release-valued controllers included; unmuted, the same session chases everything.
#[test]
fn a_track_muted_by_its_group_sends_no_chase_state() {
    let mut f = locate_into_everything();
    f.writes.push(w(0, 1500, CtrlKind::Cc(64), 0));
    f.moves.push(Move::Wrap);
    f.end = 2400;
    let state = |log: &[(u64, Vec<u8>)]| log.iter().filter(|(_, m)| matches!(m[0] & 0xF0, 0xB0 | 0xC0 | 0xD0 | 0xE0)).count();
    for muted in [false, true] {
        let (mut s, ids) = f.session();
        let group = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        s.track_mut(group).unwrap().mixer.mute = muted;
        s.track_mut(transit_model::TrackId(ids[0])).unwrap().folder = Some(group);
        let (wire, out) = Wire::new("A", &[(ids[0], MidiOutChannel::Channel(0), 0)]);
        let mut p = Player { f: &f, s, wire, external: External::new(out), rendered: 0 };
        for (k, m) in [(0, (0, 240)), (1, (1920, 2400))] {
            let (mut pos, end) = (m.0 * TICK, m.1 * TICK);
            while pos < end {
                p.block(k, pos, 512, true);
                pos += 512;
            }
        }
        p.wire.pass(u64::MAX);
        let sent = state(&p.wire.log());
        if muted {
            assert_eq!(sent, 0, "{:x?}", p.wire.log());
        } else {
            assert!(sent >= 6, "the same track unmuted chases: {:x?}", p.wire.log());
        }
    }
}

/// Stop in the middle of a bend, then Play from a later position whose bend in force is the
/// center: the first note is in tune. (Play from before any bend is written sends no bend: no
/// default is filled in, ADR 0071 C2.)
#[test]
fn play_after_a_stop_in_the_middle_of_a_bend_is_in_tune() {
    let writes = vec![w(0, 100, CtrlKind::PitchBend, 6000), w(0, 600, CtrlKind::PitchBend, 0)];
    let f = Fixture::new(1, writes, vec![(1920, 60)], vec![Move::Play(0, 300), Move::Stop, Move::Play(1920, 2400)]);
    every_block_size_passes(&f);
    let (log, _) = play(&f, 97);
    let at_attack = log.iter().position(|(_, m)| m[0] == 0x90).unwrap();
    assert_eq!(log[..at_attack].iter().rev().find(|(_, m)| m[0] == 0xE0).unwrap().1, vec![0xE0, 0, 64], "centered before the note");
}
