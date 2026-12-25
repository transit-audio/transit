//! The controller chase through `External` (ADR 0071 C2), the cases the worker-level tests leave
//! out: a note on a channel whose chase continues in a later block is withheld on the audio side
//! (never pushed, its note-off never pushed); a port lost and reopened while playing starts unknown,
//! so the next wrap restores what the device had; a track moved to another port while stopped gets
//! its state on that port at the next Play. The playback path runs end to end where a device's
//! bytes matter: `External`, the ring, and the real worker passing on host times the test chooses
//! ([`Wire`]).
#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::player::midi_out::wire::Wire;
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{ChannelFormat, Clip, MidiOutChannel, MidiOutPort, TrackId, TrackKind};

/// Host time of session sample 0, and a whole number of nanoseconds per sample.
const H0: u64 = 1_000_000_000;
const NS: u64 = 1_000;
/// Samples per tick at 120 BPM and 48 kHz.
const TICK: i64 = 25;
const BLOCK: usize = 512;

fn cc(tick: i64, channel: u8, number: u8, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel, kind: CtrlKind::Cc(number), value }
}

fn note(pitch: u8, channel: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel, start, length }
}

fn port(name: &str) -> MidiOutPort {
    MidiOutPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

/// A MIDI track on `port`, channel `channel` (zero-based), one clip at 0 holding `ctrls` and `notes`.
fn add_track(s: &mut Session, port: &MidiOutPort, channel: u8, ctrls: Vec<CtrlEvent>, notes: Vec<Note>) -> TrackId {
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let cid = s.new_clip_id();
    let seq = Sequence { notes: notes.into(), ctrls };
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 480_000, seq));
    track.midi_output = MidiOutput::External { port: port.clone(), channel: MidiOutChannel::Channel(channel), offset_ms: 0.0 };
    t
}

/// A block at `position`, presented at host time `H0 + rendered` samples: host time runs on with the
/// frames rendered, never with the song position (a wrap or a Play from an earlier place).
fn block(playing: bool, position: i64, rendered: u64) -> Block {
    Block {
        playing,
        position,
        frames: BLOCK,
        host_ns: Some(H0 + rendered * NS),
        delay_ns: 0,
        ns_per_frame: NS as f64,
        plan: PlanGeneration::from_raw(1),
    }
}

/// Controller numbers the chase restores as plain values, in its order, without the bank pair, the
/// pedals, data entry and the parameter numbers: 74 a channel, more than the chase's allowance of
/// one block (256) across four channels.
fn many_controllers() -> Vec<u8> {
    (1u8..=83).filter(|n| !matches!(n, 6 | 32 | 38 | 64..=69)).collect()
}

/// A note on a channel whose chase still continues in a later block cannot have its state in time:
/// `External` withholds it (a `Withheld` marker, never the note-on) and never pushes its note-off; a
/// later note on the same channel, after the chase finished, goes out as usual. Control: with the
/// withhold arm removed from `External::block_owned`, the first note-ons go out as messages.
#[test]
fn a_note_whose_channel_chase_continues_is_withheld_with_its_off_on_the_audio_side() {
    let synth = port("Synth");
    let mut s = Session::default();
    let at = 960 * TICK; // tick 960: the play position
    let numbers = many_controllers();
    for channel in 0u8..4 {
        let ctrls = numbers.iter().map(|&n| cc(0, channel, n, 40 + i32::from(channel))).collect();
        add_track(&mut s, &synth, channel, ctrls, vec![note(60, channel, 960, 240), note(64, channel, 960 + 480, 240)]);
    }
    let (out, mut rx) = crate::player::midi_out::test_ring(8192);
    let mut external = External::new(out);
    let mut pushed: Vec<(i64, Kind, [u8; 3])> = Vec::new();
    let mut pos = at;
    while pos < at + 480 * TICK + 480 * TICK {
        external.block(&s, block(true, pos, pos as u64));
        while let Ok(e) = rx.pop() {
            let sample = if e.at_ns == 0 { -1 } else { ((e.at_ns - H0) / NS) as i64 };
            pushed.push((sample, e.kind, e.bytes));
        }
        pos += BLOCK as i64;
    }
    let restored = pushed.iter().filter(|(_, k, _)| matches!(k, Kind::Restore { .. } | Kind::RestorePatch { .. })).count();
    assert_eq!(restored, 4 * numbers.len(), "the whole chase goes out, over more than one block");
    for channel in 0u8..4 {
        let first_on = [0x90 | channel, 60, 100];
        // Read in the first block: the reason is the restoration's length, not transit's reading.
        let withheld: Vec<_> = pushed.iter().filter(|(_, k, b)| *k == Kind::Withheld { why: WithheldWhy::Restoring } && *b == first_on).collect();
        assert_eq!(withheld.len(), 1, "channel {channel}: the first note is reported withheld once: {withheld:?}");
        assert!(
            !pushed.iter().any(|(_, k, b)| *k == Kind::Message && b[0] & 0x0F == channel && b[1] == 60),
            "channel {channel}: neither the withheld note-on nor its note-off is pushed"
        );
        let later: Vec<u8> =
            pushed.iter().filter(|(_, k, b)| *k == Kind::Message && b[0] & 0x0F == channel && b[1] == 64).map(|(_, _, b)| b[0] & 0xF0).collect();
        assert_eq!(later, [0x90, 0x80], "channel {channel}: the next note, after the chase, plays with its off");
    }
}

/// A port lost while playing and reopened: the device starts unknown, so the next wrap's quiet chase
/// sends the controller the device had before (it would skip a value the port was known to hold),
/// ahead of the first note. Through `External` into the real worker. Control: with `lose` and
/// `open_missing` keeping the port's sent state, the wrap after the reopen sends nothing.
#[test]
fn a_port_lost_and_reopened_mid_play_is_restored_at_the_next_wrap() {
    let synth = port("Synth");
    let mut s = Session::default();
    let t = add_track(&mut s, &synth, 0, vec![cc(0, 0, 74, 90)], vec![note(60, 0, 1000, 240)]);
    let (mut wire, out) = Wire::new("Synth", &[(t.0, MidiOutChannel::Channel(0), 0)]);
    // The worker watches its ports from its first poll on, as its loop does.
    wire.poll();
    let mut external = External::new(out);
    // Whole blocks, so the last block ends on the loop's end and the jump back is a wrap.
    let (start, end) = (48 * BLOCK as i64, 96 * BLOCK as i64);
    let mut rendered = 0u64;
    let mut lap = |external: &mut External, wire: &mut Wire, first: bool| {
        if !first {
            external.mark_wrap(end);
        }
        let mut pos = start;
        while pos < end {
            external.block(&s, block(true, pos, rendered));
            wire.pass(H0 + rendered * NS);
            pos += BLOCK as i64;
            rendered += BLOCK as u64;
        }
        wire.pass(H0 + rendered * NS);
    };
    let filter = |r: &[Vec<u8>]| r.iter().filter(|m| m[..] == [0xB0, 74, 90]).count();
    lap(&mut external, &mut wire, true);
    assert_eq!(filter(&wire.received()), 1, "Play restores the filter: {:?}", wire.received());
    lap(&mut external, &mut wire, false);
    assert_eq!(filter(&wire.received()), 1, "a wrap does not resend what the device has");
    wire.unplug();
    wire.poll();
    wire.plug();
    wire.poll();
    let before = wire.received().len();
    lap(&mut external, &mut wire, false);
    let after = wire.received()[before..].to_vec();
    let filter_at = after.iter().position(|m| m[..] == [0xB0, 74, 90]);
    let note_at = after.iter().position(|m| m[..] == [0x90, 60, 100]);
    assert!(filter_at.is_some(), "the reopened device is restored at the next wrap: {after:?}");
    assert!(filter_at < note_at, "before the first note: {after:?}");
}

/// A track moved to another port while stopped: the next Play restores its state on the new port
/// before its first note, and the old port gets nothing more. Control: with no chase at a start
/// from Stop in `External::block_owned`, the new port gets the note without its filter.
#[test]
fn a_port_changed_while_stopped_gets_the_state_at_the_next_play() {
    let (a, b) = (port("A"), port("B"));
    let mut s = Session::default();
    let t = add_track(&mut s, &a, 0, vec![cc(0, 0, 74, 90)], vec![note(60, 0, 1000, 240)]);
    let (mut wire, out) = Wire::new("A", &[(t.0, MidiOutChannel::Channel(0), 0)]);
    let to_b = wire.add_port("B");
    let mut external = External::new(out);
    let start = 48 * BLOCK as i64;
    let mut rendered = 0u64;
    let mut play = |external: &mut External, wire: &mut Wire, s: &Session, from: i64| {
        let mut pos = from;
        while pos < from + 480 * TICK {
            external.block(s, block(true, pos, rendered));
            wire.pass(H0 + rendered * NS);
            pos += BLOCK as i64;
            rendered += BLOCK as u64;
        }
        external.block(s, block(false, pos, rendered));
        wire.pass(H0 + rendered * NS);
        rendered += BLOCK as u64;
        rendered
    };
    let stopped = play(&mut external, &mut wire, &s, start);
    assert!(wire.received().iter().any(|m| m[..] == [0xB0, 74, 90]), "port A had the filter");
    let a_before = wire.received().len();
    if let MidiOutput::External { port, .. } = &mut s.track_mut(t).unwrap().midi_output {
        *port = b.clone();
    }
    wire.route(&[(t.0, to_b.clone(), MidiOutChannel::Channel(0))]);
    wire.pass(H0 + stopped * NS);
    play(&mut external, &mut wire, &s, start);
    let on_b = wire.received_on(&to_b);
    let filter_at = on_b.iter().position(|m| m[..] == [0xB0, 74, 90]);
    let note_at = on_b.iter().position(|m| m[..] == [0x90, 60, 100]);
    assert!(filter_at.is_some() && note_at.is_some() && filter_at < note_at, "port B: the filter, then the note: {on_b:?}");
    assert!(
        !wire.received()[a_before..].iter().any(|m| m[0] & 0xF0 == 0x90 || m[..] == [0xB0, 74, 90]),
        "port A gets no note or chase after the move: {:?}",
        &wire.received()[a_before..]
    );
}

/// A session too large for one block's reading (16 ports, one track each, 1,000 controller writes
/// before the play position, a note every 20 ticks from it): the chase spreads over several
/// blocks, and across the continuation every note-on on a port either goes out after every
/// restoration message of its port (its state in force) or is withheld (a `Withheld` marker, never
/// the note-on), and every note-off pushed ends a note-on pushed. Control: with the withhold arm
/// removed from `External::block_owned`, a note-on goes out before its port's restoration.
#[test]
fn across_a_chase_spread_over_blocks_every_note_plays_with_its_state_or_is_withheld() {
    let mut s = Session::default();
    let at = 960 * TICK;
    let numbers = [1u8, 2, 4, 7, 10, 11, 71, 74, 91, 93];
    for p in 0..16u8 {
        let ctrls = (0..100usize)
            .flat_map(|w| numbers.iter().enumerate().map(move |(k, &n)| cc(((w * 10 + k) % 960) as i64, 0, n, ((w + k) % 128) as i32)))
            .collect();
        let notes = (0..30).map(|k| note(60 + (k % 12) as u8, 0, 960 + k * 20, 10)).collect();
        add_track(&mut s, &port(&format!("Port {p}")), 0, ctrls, notes);
    }
    let (out, mut rx) = crate::player::midi_out::test_ring(65_536);
    let mut external = External::new(out);
    // (block, track, kind, bytes) in push order.
    let mut pushed: Vec<(usize, u64, Kind, [u8; 3])> = Vec::new();
    let mut pos = at;
    let mut n = 0;
    while pos < at + 30 * 20 * TICK + 480 * TICK {
        external.block(&s, block(true, pos, (pos - at) as u64));
        while let Ok(e) = rx.pop() {
            pushed.push((n, e.track, e.kind, e.bytes));
        }
        pos += BLOCK as i64;
        n += 1;
    }
    let restore = |k: &Kind| matches!(k, Kind::Restore { .. } | Kind::RestorePatch { .. });
    let blocks: std::collections::BTreeSet<usize> = pushed.iter().filter(|(_, _, k, _)| restore(k)).map(|e| e.0).collect();
    assert!(blocks.len() > 1, "the chase spreads over several blocks: {blocks:?}");
    let mut withheld = 0;
    let mut played = 0;
    for t in &s.tracks {
        let id = t.id.0;
        let restores: Vec<usize> = pushed.iter().enumerate().filter(|(_, e)| e.1 == id && restore(&e.2)).map(|(i, _)| i).collect();
        assert_eq!(restores.len(), numbers.len(), "track {id}: its ten values restored once");
        let last = *restores.last().unwrap();
        let mut open = [0u32; 128];
        for (i, e) in pushed.iter().enumerate().filter(|(_, e)| e.1 == id) {
            match (e.2, e.3[0] & 0xF0) {
                (Kind::Withheld { .. }, _) => withheld += 1,
                (Kind::Message, 0x90) if e.3[2] > 0 => {
                    assert!(i > last, "track {id}: a note-on left before its port's state: {e:?}");
                    open[usize::from(e.3[1])] += 1;
                    played += 1;
                }
                (Kind::Message, 0x80) => {
                    let o = &mut open[usize::from(e.3[1])];
                    assert!(*o > 0, "track {id}: a note-off for a note never sent: {e:?}");
                    *o -= 1;
                }
                _ => {}
            }
        }
        assert!(open.iter().all(|&o| o == 0), "track {id}: every note played ended");
    }
    assert!(withheld > 0 && played > 0, "some notes withheld during the continuation ({withheld}), the rest played ({played})");
    assert_eq!(withheld + played, 16 * 30, "every note either played or withheld");
}

/// What `External` pushed, as the messages they become at the output: a message as is, a bank and
/// program group as its messages (sent whole, nothing yet known of the port); markers left out.
fn as_messages(pushed: &[OutEvent]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for e in pushed {
        match e.kind {
            Kind::Message | Kind::Restore { .. } => out.push(e.message().to_vec()),
            Kind::RestorePatch { group, .. } => {
                out.extend(group.messages(e.bytes[0] & 0x0F, None).into_iter().flatten().map(|(b, len)| b[..usize::from(len)].to_vec()));
            }
            _ => {}
        }
    }
    out
}

/// Play from Stop at a clip's start: a note on its first sample and more than a block's reading of
/// controller writes later in the clip, none before the start, so nothing needs restoring. The note
/// goes out on time; so does a note on another port that has nothing to restore either.
#[test]
fn a_first_note_needing_no_restoration_plays_on_time_whatever_the_clip_writes_later() {
    let mut s = Session::default();
    let later = (0..9_000).map(|k| cc(1 + k / 2, 0, 74, (k % 128) as i32)).collect();
    add_track(&mut s, &port("Synth"), 0, later, vec![note(60, 0, 0, 240)]);
    add_track(&mut s, &port("Drums"), 9, Vec::new(), vec![note(36, 9, 0, 240)]);
    let (out, mut rx) = crate::player::midi_out::test_ring(65_536);
    let mut external = External::new(out);
    external.block(&s, block(true, 0, 0));
    let pushed: Vec<OutEvent> = std::iter::from_fn(|| rx.pop().ok()).collect();
    let withheld: Vec<[u8; 3]> = pushed.iter().filter(|e| matches!(e.kind, Kind::Withheld { .. })).map(|e| e.bytes).collect();
    assert_eq!(withheld, [] as [[u8; 3]; 0], "nothing withheld");
    for on in [[0x90, 60, 100], [0x99, 36, 100]] {
        assert!(pushed.iter().any(|e| e.kind == Kind::Message && e.bytes == on), "{on:?} goes out in the first block");
    }
}

/// Play from Stop onto a program written exactly at the position, with a bank select and program
/// before it and more controller history before the position than one block's reading: the program
/// reaches the output after the bank that selects it (never bankless), and the note after it plays
/// with that patch.
#[test]
fn a_program_at_the_play_position_goes_out_with_its_bank_when_the_reading_spans_blocks() {
    let mut s = Session::default();
    let at = 960;
    let program = |tick: i64, value: i32| CtrlEvent { tick, channel: 0, kind: CtrlKind::Program, value };
    let mut ctrls = vec![cc(0, 0, 0, 1), cc(0, 0, 32, 2), program(0, 3)];
    ctrls.extend((0..9_000).map(|k| cc(1 + k % 900, 0, 74, (k % 128) as i32)));
    ctrls.push(program(at, 7));
    add_track(&mut s, &port("Synth"), 0, ctrls, vec![note(64, 0, at + 480, 240)]);
    let (out, mut rx) = crate::player::midi_out::test_ring(65_536);
    let mut external = External::new(out);
    let mut pushed = Vec::new();
    let mut pos = at * TICK;
    while pos < (at + 960) * TICK {
        external.block(&s, block(true, pos, (pos - at * TICK) as u64));
        pushed.extend(std::iter::from_fn(|| rx.pop().ok()));
        pos += BLOCK as i64;
    }
    let wire = as_messages(&pushed);
    let seven = wire.iter().position(|m| m[..] == [0xC0, 7]).expect("program 7 goes out");
    let bank = |cc: u8| wire[..seven].iter().rev().find(|m| m[0] == 0xB0 && m[1] == cc).map(|m| m[2]);
    assert_eq!((bank(0), bank(32)), (Some(1), Some(2)), "the bank that selects program 7 goes before it: {:?}", &wire[..seven.min(8)]);
    let on = wire.iter().position(|m| m[..] == [0x90, 64, 100]).expect("the note plays");
    assert!(on > seven, "the note after its program");
}

/// The pushes of the blocks from `from` (render position) until `until`, Play from Stop at `from`.
fn play_blocks(s: &Session, from: i64, until: i64) -> Vec<OutEvent> {
    let (out, mut rx) = crate::player::midi_out::test_ring(65_536);
    let mut external = External::new(out);
    let mut pushed = Vec::new();
    let mut pos = from;
    while pos < until {
        external.block(s, block(true, pos, (pos - from) as u64));
        pushed.extend(std::iter::from_fn(|| rx.pop().ok()));
        pos += BLOCK as i64;
    }
    pushed
}

/// The first-note case of a clip that is looped: Play from Stop at the clip's start, a note on its
/// first sample, more than a block's reading of controller writes later in the clip (in its first
/// cycle, none before the start): nothing needs restoring. The note goes out in the first block, and
/// so does a note on another port, and one on another channel of the same port, with nothing
/// written at all.
#[test]
fn a_first_note_needing_no_restoration_plays_on_time_in_a_looped_clip() {
    let mut s = Session::default();
    let later = (0..9_000).map(|k| cc(1 + k / 2, 0, 74, (k % 128) as i32)).collect();
    let synth = add_track(&mut s, &port("Synth"), 0, later, vec![note(60, 0, 0, 240)]);
    let clip = s.track_mut(synth).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
    clip.looping = Some(transit_model::ClipLoop { start: 0, end: 480_000 });
    add_track(&mut s, &port("Synth"), 1, Vec::new(), vec![note(62, 1, 0, 240)]);
    add_track(&mut s, &port("Drums"), 9, Vec::new(), vec![note(36, 9, 0, 240)]);
    let (out, mut rx) = crate::player::midi_out::test_ring(65_536);
    let mut external = External::new(out);
    external.block(&s, block(true, 0, 0));
    let pushed: Vec<OutEvent> = std::iter::from_fn(|| rx.pop().ok()).collect();
    let withheld: Vec<[u8; 3]> = pushed.iter().filter(|e| matches!(e.kind, Kind::Withheld { .. })).map(|e| e.bytes).collect();
    assert_eq!(withheld, [] as [[u8; 3]; 0], "nothing withheld");
    for on in [[0x90, 60, 100], [0x91, 62, 100], [0x99, 36, 100]] {
        assert!(pushed.iter().any(|e| e.kind == Kind::Message && e.bytes == on), "{on:?} goes out in the first block");
    }
}

/// A port whose state genuinely takes more than a block to read (9,000 controller writes before the
/// play position) beside destinations with nothing written at all (another port; another channel of
/// the same port): those play their first notes in the first block, as main does; only the reading
/// port's own channel may wait (withheld, "still reading").
#[test]
fn a_destination_with_nothing_written_plays_on_time_beside_a_long_reading() {
    let mut s = Session::default();
    let at = 960;
    let before = (0..9_000).map(|k| cc(k % 900, 0, 74, (k % 128) as i32)).collect();
    add_track(&mut s, &port("Synth"), 0, before, vec![note(60, 0, at, 240)]);
    add_track(&mut s, &port("Synth"), 1, Vec::new(), vec![note(62, 1, at, 240)]);
    add_track(&mut s, &port("Drums"), 9, Vec::new(), vec![note(36, 9, at, 240)]);
    let (out, mut rx) = crate::player::midi_out::test_ring(65_536);
    let mut external = External::new(out);
    external.block(&s, block(true, at * TICK, 0));
    let pushed: Vec<OutEvent> = std::iter::from_fn(|| rx.pop().ok()).collect();
    for on in [[0x91, 62, 100], [0x99, 36, 100]] {
        assert!(pushed.iter().any(|e| e.kind == Kind::Message && e.bytes == on), "{on:?} goes out in the first block: {pushed:?}");
    }
    let synth = pushed.iter().find(|e| e.bytes == [0x90, 60, 100]).map(|e| e.kind);
    assert!(
        matches!(synth, Some(Kind::Withheld { why: WithheldWhy::Reading }) | Some(Kind::Message)),
        "the reading port's own note waits on the reading or plays: {synth:?}"
    );
}

/// The messages `External` pushed in a Play from `at` ticks across a reading that spans blocks.
fn landing_wire(ctrls: Vec<CtrlEvent>, at: i64) -> Vec<Vec<u8>> {
    let mut s = Session::default();
    add_track(&mut s, &port("Synth"), 0, ctrls, vec![note(64, 0, at + 480, 240)]);
    as_messages(&play_blocks(&s, at * TICK, (at + 960) * TICK))
}

/// Controller history: bank 1/2 and program 3 at tick 0, then more writes than one block's reading.
fn long_history() -> Vec<CtrlEvent> {
    let mut ctrls = vec![cc(0, 0, 0, 1), cc(0, 0, 32, 2), CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Program, value: 3 }];
    ctrls.extend((0..9_000).map(|k| cc(1 + k % 900, 0, 74, (k % 128) as i32)));
    ctrls
}

/// At the play position the clip selects only the bank's MSB (CC 0 = 3), then program 7; the LSB in
/// force there is the 2 written before. The program should reach the output with the whole bank
/// that selects it: CC 0 = 3 (playback's) and CC 32 = 2 (the chase's) both before it. Today CC 32
/// never goes: a documented limitation (docs/known-issues/entries/chase-partial-bank-at-jump.md),
/// kept as the failing witness for the later bank-state design.
#[test]
#[ignore = "documented 0.8.0 limitation: a program after a partial bank select at the jump, in a reading that spans blocks, goes out without the other bank byte (known issue chase-partial-bank-at-jump; later bank-state work)"]
fn a_program_after_a_partial_bank_select_at_the_jump_goes_out_with_the_whole_bank() {
    let at = 960;
    let mut ctrls = long_history();
    ctrls.push(cc(at, 0, 0, 3));
    ctrls.push(CtrlEvent { tick: at, channel: 0, kind: CtrlKind::Program, value: 7 });
    let wire = landing_wire(ctrls, at);
    let seven = wire.iter().position(|m| m[..] == [0xC0, 7]).expect("program 7 goes out");
    let bank = |cc: u8| wire[..seven].iter().rev().find(|m| m[0] == 0xB0 && m[1] == cc).map(|m| m[2]);
    assert_eq!((bank(0), bank(32)), (Some(3), Some(2)), "the bank that selects program 7 goes before it: {:?}", &wire[..seven.min(8)]);
    let on = wire.iter().position(|m| m[..] == [0x90, 64, 100]).expect("the note plays");
    assert!(on > seven, "the note after its program");
}

/// Program 7 at the play position is held while the reading spans blocks; 5 ticks later (same
/// block) playback selects bank 4/5 and program 8 itself. Program 8 is the patch from then on: the
/// held program 7 never goes out after it.
#[test]
fn a_held_program_never_goes_out_after_a_newer_program_from_playback() {
    let at = 960;
    let mut ctrls = long_history();
    ctrls.push(CtrlEvent { tick: at, channel: 0, kind: CtrlKind::Program, value: 7 });
    ctrls.extend([cc(at + 5, 0, 0, 4), cc(at + 5, 0, 32, 5), CtrlEvent { tick: at + 5, channel: 0, kind: CtrlKind::Program, value: 8 }]);
    let wire = landing_wire(ctrls, at);
    let programs: Vec<u8> = wire.iter().filter(|m| m[0] == 0xC0).map(|m| m[1]).collect();
    assert_eq!(programs.last(), Some(&8), "program 8 is the last program sent: {programs:?}");
    let eight = wire.iter().position(|m| m[..] == [0xC0, 8]).unwrap();
    let bank = |cc: u8| wire[..eight].iter().rev().find(|m| m[0] == 0xB0 && m[1] == cc).map(|m| m[2]);
    assert_eq!((bank(0), bank(32)), (Some(4), Some(5)), "program 8 on its own bank");
}

/// Drives `s` from `from` (render position) for `blocks` blocks through `External` into `wire`, the
/// worker passing at each block's host time, then once a second later; `rendered` runs on.
fn drive(external: &mut External, wire: &mut Wire, s: &Session, from: i64, blocks: usize, rendered: &mut u64) {
    let mut pos = from;
    for _ in 0..blocks {
        external.block(s, block(true, pos, *rendered));
        wire.pass(H0 + *rendered * NS);
        pos += BLOCK as i64;
        *rendered += BLOCK as u64;
    }
    wire.pass(H0 + *rendered * NS + 1_000_000_000);
}

/// Two tracks on one port and channel. Track A (output offset +50 ms) writes CC 0 = 3 then program
/// 7 exactly at the play position, behind more controller history than one block reads, so the
/// reading finishes a few blocks after the jump; track B (no offset) selects bank 4/5 and program 8
/// half a millisecond after A's program is due on the device (this harness runs a sample a
/// microsecond, so a block is 0.512 ms): after the reading finished, before anything A pushed in a
/// later block is due. On the device, program 8 is the patch from then on: program 7 never reaches
/// the wire after it.
#[test]
fn a_program_from_playback_is_never_followed_on_the_wire_by_an_earlier_jumps_program() {
    let mut s = Session::default();
    let at = 960;
    let synth = port("Synth");
    let mut ctrls = long_history();
    ctrls.push(cc(at, 0, 0, 3));
    ctrls.push(CtrlEvent { tick: at, channel: 0, kind: CtrlKind::Program, value: 7 });
    let a = add_track(&mut s, &synth, 0, ctrls, Vec::new());
    if let MidiOutput::External { offset_ms, .. } = &mut s.track_mut(a).unwrap().midi_output {
        *offset_ms = 50.0;
    }
    // 50.5 ms of host time after the jump: 50,500 samples, 2,020 ticks.
    let eight = at + 2_020;
    let later = vec![cc(eight, 0, 0, 4), cc(eight, 0, 32, 5), CtrlEvent { tick: eight, channel: 0, kind: CtrlKind::Program, value: 8 }];
    let b = add_track(&mut s, &synth, 0, later, vec![note(64, 0, eight + 40, 240)]);
    let (mut wire, out) = Wire::new("Synth", &[(a.0, MidiOutChannel::Channel(0), 50_000_000), (b.0, MidiOutChannel::Channel(0), 0)]);
    let mut external = External::new(out);
    let mut rendered = 0;
    drive(&mut external, &mut wire, &s, at * TICK, 110, &mut rendered);
    let received = wire.received();
    let programs: Vec<u8> = received.iter().filter(|m| m[0] == 0xC0).map(|m| m[1]).collect();
    assert!(programs.contains(&8), "program 8 reaches the wire: {programs:?}");
    assert_eq!(programs.last(), Some(&8), "nothing selects program 7 after program 8: {programs:?}");
}

/// A loop whose start writes CC 0 = 3 then program 7 (bank 1/2 latched before it, more controller
/// history before the loop than one block reads); inside the lap the clip selects bank 1/2 and
/// program 7 again, so at the end of each lap program 7 of bank 1 sounds. At the quiet wrap the
/// device must get program 7 after CC 0 = 3 (the receiver selects bank 3's patch only on the program
/// change): through `External` into the real worker, whose quiet comparison skips what the device
/// has.
#[test]
fn a_quiet_wrap_onto_a_bank_msb_and_program_sends_the_program() {
    let mut s = Session::default();
    // Whole blocks: the loop starts at block 25 (tick 512) and is 40 blocks long.
    let (start, end) = (25 * BLOCK as i64, 65 * BLOCK as i64);
    let l = start / TICK;
    let program = |tick: i64, value: i32| CtrlEvent { tick, channel: 0, kind: CtrlKind::Program, value };
    let mut ctrls = vec![cc(0, 0, 0, 1), cc(0, 0, 32, 2), program(0, 3)];
    ctrls.extend((0..9_000).map(|k| cc(1 + k % 500, 0, 74, (k % 128) as i32)));
    ctrls.extend([cc(l, 0, 0, 3), program(l, 7), cc(l + 200, 0, 0, 1), cc(l + 200, 0, 32, 2), program(l + 200, 7)]);
    let t = add_track(&mut s, &port("Synth"), 0, ctrls, vec![note(64, 0, l + 300, 40)]);
    let (mut wire, out) = Wire::new("Synth", &[(t.0, MidiOutChannel::Channel(0), 0)]);
    let mut external = External::new(out);
    let mut rendered = 0;
    let blocks = ((end - start) / BLOCK as i64) as usize;
    drive(&mut external, &mut wire, &s, start, blocks, &mut rendered);
    let before = wire.received().len();
    external.mark_wrap(end);
    drive(&mut external, &mut wire, &s, start, blocks, &mut rendered);
    let lap = wire.received()[before..].to_vec();
    let msb = lap.iter().position(|m| m[..] == [0xB0, 0, 3]).expect("the wrap's CC 0 = 3 reaches the wire");
    let seven = lap.iter().skip(msb).position(|m| m[..] == [0xC0, 7]);
    let reselect = lap.iter().position(|m| m[..] == [0xB0, 0, 1]);
    assert!(
        seven.is_some_and(|p| reselect.is_none_or(|r| msb + p < r)),
        "program 7 follows CC 0 = 3 at the wrap, before the lap selects bank 1 again: {:?}",
        &lap[..lap.len().min(12)]
    );
}
