//! ADR 0059 R1 through the CLAP adapter's native translation and processing boundary (review
//! round 3): the events plug-in logs every event it applies through its record channel (the
//! parameter log, read with the saved state), apart from its audio output, so blocks down to one
//! frame can be inspected. CLAP delivers in one time-sorted list in arrival order at one offset, so
//! nothing is separated or delayed: every event arrives at its own frame, and the expected native
//! sequences below are exact. Notes are CLAP note events with the entry's note id; controllers are
//! MIDI messages on the note port.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;

const EVENTS: &str = "clap:org.soundcraft.test.events";

fn plugin(block: usize) -> Box<dyn Plugin> {
    common::events_fixture_dir();
    let mut p = transit_clap_host::create(EVENTS).unwrap();
    p.prepare(48_000.0, block, 2);
    assert!(p.load_state(b"CMD:log-start"), "the record channel");
    let _ = p.save_state();
    p
}

/// One applied event at its absolute frame: (frame, code, a, b) as the fixture logs it.
type Rec = (u64, u32, i64, i64);

/// The events applied since the last read, the current call starting at frame `at`.
fn log(p: &mut Box<dyn Plugin>, at: u64) -> Vec<Rec> {
    let state = p.save_state().unwrap();
    String::from_utf8_lossy(state.get(16..).unwrap_or(&[]))
        .lines()
        .filter_map(|l| l.strip_prefix("REC "))
        .map(|l| {
            let f: Vec<i64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
            (at + f[0] as u64, f[1] as u32, f[2], f[3])
        })
        .collect()
}

fn ev(channel: u8, message: Message) -> PluginEvent {
    PluginEvent { channel, note_id: PluginEvent::NO_ID, message }
}
fn on(channel: u8, key: u8) -> PluginEvent {
    ev(channel, Message::NoteOn { key, velocity: 100, id: NoteId::NONE })
}
fn off(channel: u8, key: u8) -> PluginEvent {
    ev(channel, Message::NoteOff { key, velocity: 0, id: NoteId::NONE })
}
fn cc(channel: u8, n: u8, v: u8) -> PluginEvent {
    ev(channel, Message::Control { cc: n, value: v })
}
/// A controller as the MIDI record's `a`.
fn midi(channel: u8, n: u8, v: u8) -> i64 {
    i64::from(0xB0 | channel) << 16 | i64::from(n) << 8 | i64::from(v)
}

/// Plays `script` through `p` in blocks of `size` for `total` frames: the records and the refused.
fn play(p: &mut Box<dyn Plugin>, script: &[(u64, PluginEvent)], size: usize, total: u64) -> (Vec<Rec>, usize) {
    let (mut recs, mut refused, mut at, mut next) = (Vec::new(), 0, 0u64, 0);
    let mut io = vec![vec![0.0f32; size], vec![0.0f32; size]];
    while at < total {
        let n = (size as u64).min(total - at);
        while let Some(&(f, e)) = script.get(next) {
            if f >= at + n {
                break;
            }
            refused += usize::from(!p.event((f - at) as u32, &e));
            next += 1;
        }
        p.process(&mut io, n as usize);
        recs.extend(log(p, at));
        at += n;
    }
    assert_eq!(transit_clap_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    (recs, refused)
}

/// Held notes (by note id), sounding under the sustain pedal, and pedals down, after `recs`.
#[derive(Default, Debug, PartialEq)]
struct Voices {
    held: BTreeSet<i64>,
    sustained: BTreeSet<i64>,
    down: BTreeSet<(i64, i64)>,
}

fn replay(recs: &[Rec]) -> Voices {
    let mut v = Voices::default();
    for &(_, code, a, b) in recs {
        match code {
            1 => {
                v.held.insert(b);
            }
            2 => {
                if v.held.remove(&b) && v.down.contains(&(a / 1000, 64)) {
                    v.sustained.insert(b);
                }
            }
            5 => {
                let (ch, n, val) = ((a >> 16) & 0x0F, (a >> 8) & 0x7F, a & 0x7F);
                match n {
                    64 | 66 | 67 | 69 if val >= 64 => {
                        v.down.insert((ch, n));
                    }
                    64 | 66 | 67 | 69 => {
                        v.down.remove(&(ch, n));
                        if n == 64 {
                            v.sustained.clear();
                        }
                    }
                    121 => v.down.retain(|d| d.0 != ch),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    v
}

const SIZES: [usize; 4] = [1, 7, 64, 512];

#[test]
fn five_press_cycles_sustain_a_note_to_the_third_release_at_every_size_and_through_skipped_calls() {
    let mut script = Vec::new();
    for c in 0..5u64 {
        script.push((c * 20, cc(0, 64, 127)));
        script.push((c * 20 + 10, cc(0, 64, 0)));
    }
    script.push((5, on(0, 60)));
    script.push((45, off(0, 60)));
    script.sort_by_key(|(f, _)| *f);
    for size in SIZES {
        let mut p = plugin(size);
        let (recs, refused) = play(&mut p, &script, size, 128);
        assert_eq!(refused, 0);
        // Every event at its own frame, in order: CLAP separates nothing.
        let frames: Vec<u64> = recs.iter().map(|r| r.0).collect();
        assert_eq!(frames, script.iter().map(|s| s.0).collect::<Vec<_>>(), "size {size}");
        let id = recs.iter().find(|r| r.1 == 1).unwrap().3;
        // The note ends at the third release (frame 50), not at its off (45).
        let upto = |f: u64| replay(&recs.iter().filter(|r| r.0 <= f).copied().collect::<Vec<_>>());
        assert!(upto(49).sustained.contains(&id), "sustained through frame 49 at size {size}");
        assert_eq!(upto(50), Voices::default(), "released by the third pedal-up at size {size}");
    }
    // Three skipped calls: each cycle arrives at offset 0 of the next call, in arrival order.
    let mut p = plugin(64);
    let mut io = vec![vec![0.0f32; 64]; 2];
    for _ in 0..3 {
        for e in [cc(0, 64, 127), cc(0, 64, 0), cc(0, 66, 127), cc(0, 66, 0)] {
            assert!(p.event(0, &e));
        }
        p.process(&mut io, 0);
    }
    p.process(&mut io, 64);
    let recs = log(&mut p, 0);
    let want: Vec<Rec> = [midi(0, 64, 127), midi(0, 64, 0), midi(0, 66, 127), midi(0, 66, 0)].repeat(3).into_iter().map(|a| (0, 5, a, 0)).collect();
    assert_eq!(recs, want, "every edge of the three skipped cycles at offset 0, in arrival order");
}

#[test]
fn every_pair_of_controller_borne_voice_events_arrives_at_its_frame_in_arrival_order() {
    let kinds: [(u8, u8); 7] = [(64, 127), (66, 127), (67, 127), (69, 127), (120, 0), (121, 0), (123, 0)];
    let pedal = |n: u8| matches!(n, 64 | 66 | 67 | 69);
    for a in kinds {
        for b in kinds {
            if a.0 == b.0 {
                continue;
            }
            let mut p = plugin(64);
            let (recs, refused) = play(&mut p, &[(3, cc(2, a.0, a.1)), (3, cc(2, b.0, b.1))], 64, 64);
            assert_eq!(refused, 0);
            // CC 121 after a press also releases that pedal: the implied release, then the reset.
            let mut want = vec![midi(2, a.0, a.1)];
            if b.0 == 121 && pedal(a.0) {
                want.push(midi(2, a.0, 0));
            }
            want.push(midi(2, b.0, b.1));
            let got: Vec<i64> = recs.iter().map(|r| r.2).collect();
            assert!(recs.iter().all(|r| r.0 == 3 && r.1 == 5), "{a:?} {b:?}: {recs:?}");
            assert_eq!(got, want, "{a:?} then {b:?}");
        }
    }
}

#[test]
fn capacity_cases_deliver_every_release_reset_and_start_in_order_at_every_size() {
    for size in SIZES {
        // 200 sounding notes; 200 offs over frames 1..=200, then 200 ons over 201..=400.
        let mut p = plugin(size);
        let mut script = Vec::new();
        let key = |k: u16| ((k % 16) as u8, (k / 16) as u8);
        for k in 0..200u16 {
            script.push((0, on(key(k).0, key(k).1)));
        }
        for k in 0..200u16 {
            script.push((1 + u64::from(k), off(key(k).0, key(k).1)));
        }
        for k in 0..200u16 {
            script.push((201 + u64::from(k), on(key(k).0, 20 + key(k).1)));
        }
        let (recs, refused) = play(&mut p, &script, size, 512);
        assert_eq!(refused, 0, "200/200 at size {size}");
        let first: Vec<Rec> = recs.iter().filter(|r| r.0 == 0).copied().collect();
        let offs: Vec<Rec> = recs.iter().filter(|r| r.1 == 2).copied().collect();
        let later: Vec<Rec> = recs.iter().filter(|r| r.1 == 1 && r.0 > 0).copied().collect();
        assert_eq!(first.len(), 200);
        for k in 0..200usize {
            let (ch, kk) = key(k as u16);
            assert_eq!((offs[k].0, offs[k].2), (1 + k as u64, i64::from(ch) * 1000 + i64::from(kk)), "off {k} at size {size}");
            assert_eq!(offs[k].3, first[k].3, "off {k} carries its on's note id");
            assert_eq!((later[k].0, later[k].2), (201 + k as u64, i64::from(ch) * 1000 + 20 + i64::from(kk)), "on {k}");
        }
        assert_eq!(replay(&recs).held.len(), 200, "the replacement notes sound");
        // 256 notes and 64 pedals held; 96 x CC 121 on channel 0, each followed by presses of its
        // four pedals, one event a frame.
        let mut p = plugin(size);
        let mut script = Vec::new();
        for k in 0..256u16 {
            script.push((0, on((k % 16) as u8, (k / 16) as u8)));
        }
        for ch in 0..16u8 {
            for n in [64, 66, 67, 69] {
                script.push((0, cc(ch, n, 127)));
            }
        }
        let mut f = 1u64;
        let mut want: Vec<(u64, i64)> = Vec::new();
        for _ in 0..96 {
            script.push((f, cc(0, 121, 0)));
            for n in [64, 66, 67, 69] {
                want.push((f, midi(0, n, 0))); // the implied releases, oldest first, before the reset
            }
            want.push((f, midi(0, 121, 0)));
            f += 1;
            for n in [64, 66, 67, 69] {
                script.push((f, cc(0, n, 127)));
                want.push((f, midi(0, n, 127)));
                f += 1;
            }
        }
        let (recs, refused) = play(&mut p, &script, size, 1024);
        assert_eq!(refused, 0, "96 x CC 121 at size {size}");
        let got: Vec<(u64, i64)> = recs.iter().filter(|r| r.0 > 0 && r.1 == 5 && (r.2 >> 16) & 0x0F == 0).map(|r| (r.0, r.2)).collect();
        assert_eq!(got, want, "channel 0's resets, releases and presses at size {size}");
        assert_eq!(recs.iter().filter(|r| r.0 == 0).count(), 256 + 64, "the held notes and pedals");
    }
}

/// The MIDI-only variant (notes as MIDI bytes, no note ids), with the record channel on.
fn midi_plugin(block: usize) -> Box<dyn Plugin> {
    common::events_fixture_dir();
    let mut p = transit_clap_host::create("clap:org.soundcraft.test.events-midi").unwrap();
    p.prepare(48_000.0, block, 2);
    assert!(p.load_state(b"CMD:log-start"), "the record channel");
    let _ = p.save_state();
    p
}

/// Plays one 256-frame block per entry of `blocks`, its events admitted in the order listed (at
/// their offsets in that block): the records of every block.
fn blocks(p: &mut Box<dyn Plugin>, blocks: &[&[(u32, PluginEvent)]]) -> Vec<Rec> {
    let mut recs = Vec::new();
    let mut io = vec![vec![0.0f32; 256]; 2];
    for (k, events) in blocks.iter().enumerate() {
        for (offset, e) in *events {
            assert!(p.event(*offset, e), "admitted: {e:?}");
        }
        p.process(&mut io, 256);
        recs.extend(log(p, 256 * k as u64));
    }
    assert_eq!(transit_clap_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    recs
}

/// Records a mismatch instead of stopping, so one run shows every case's native record.
fn expect<T: PartialEq + std::fmt::Debug>(fails: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        fails.push(format!("{what}\n   got: {got:?}\n  want: {want:?}"));
    }
}

/// A note-on and a note-off of key 60 on channel 0 as MIDI bytes.
const ON_60: i64 = 0x903C64;
const OFF_60: i64 = 0x80_3C_00;

/// Voices of key 60 on channel 0 a MIDI-only plug-in holds after `recs` up to frame `f`: `stacking`
/// releases one voice per note-off; otherwise a note-off ends every voice of its key.
fn midi_voices(recs: &[Rec], f: u64, stacking: bool) -> u32 {
    let mut n = 0u32;
    for r in recs.iter().filter(|r| r.0 <= f && r.1 == 5) {
        match r.2 {
            ON_60 => n += 1,
            OFF_60 => n = if stacking { n.saturating_sub(1) } else { 0 },
            a if a == midi(0, 120, 0) || a == midi(0, 123, 0) => n = 0,
            _ => {}
        }
    }
    n
}

/// One step of a block: an event admitted at its offset, All MIDI Notes Off (the panic), or Stop's
/// share (All MIDI Notes Off, then `reset`).
#[derive(Clone, Copy)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
    /// A call the adapter skips (no frames): what is queued moves to offset 0, in arrival order.
    Skip,
}

/// [`blocks`] with panics and Stops between admissions.
fn steps(p: &mut Box<dyn Plugin>, blocks: &[&[Step]]) -> Vec<Rec> {
    let mut recs = Vec::new();
    let mut io = vec![vec![0.0f32; 256]; 2];
    for (k, block) in blocks.iter().enumerate() {
        for step in *block {
            match *step {
                Step::At(offset, e) => assert!(p.event(offset, &e), "admitted: {e:?}"),
                Step::Panic => p.all_notes_off(),
                Step::Stop => {
                    p.all_notes_off();
                    p.reset();
                }
                Step::Skip => p.process(&mut io, 0),
            }
        }
        p.process(&mut io, 256);
        recs.extend(log(p, 256 * k as u64));
    }
    assert_eq!(transit_clap_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    recs
}

/// ADR 0059, Decision 4: the panic (and Stop, which does what the panic does before its reset)
/// releases everything owned at its own boundary, so a note-off already queued for a later frame
/// of a note it releases is settled there: delivered at offset 0 of the next call (after CLAP's
/// reset, at Stop), never at its old frame, where it would end a note admitted after the boundary.
/// With note ids and as MIDI bytes. (Pedal releases are not moved at these boundaries yet:
/// pedal_boundary_parity_e2e.rs pins them to the base.)
#[test]
fn the_panic_and_stop_settle_a_queued_note_off_so_later_playing_is_untouched() {
    let mut fails = Vec::new();
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        // Note A, its off queued at 192, the boundary, note B on the same key at 24, B's off at 556.
        let script: [&[Step]; 3] =
            [&[Step::At(0, on(0, 60))], &[Step::At(192, off(0, 60)), boundary, Step::At(24, on(0, 60))], &[Step::At(44, off(0, 60))]];
        let recs = steps(&mut plugin(256), &script);
        let ons: Vec<i64> = recs.iter().filter(|r| r.1 == 1).map(|r| r.3).collect();
        let (a, b) = (ons.first().copied().unwrap_or(-1), ons.get(1).copied().unwrap_or(-1));
        expect(
            &mut fails,
            recs,
            vec![(0, 1, 60, a), (256, 2, 60, a), (280, 1, 60, b), (556, 2, 60, b)],
            &format!("note ids, {what}: A's off at offset 0 with its id, nothing at 448"),
        );
        let recs = steps(&mut midi_plugin(256), &script);
        expect(
            &mut fails,
            recs.clone(),
            vec![(0, 5, ON_60, 0), (256, 5, OFF_60, 0), (280, 5, ON_60, 0), (556, 5, OFF_60, 0)],
            &format!("MIDI bytes, {what}: one off for each on, A's at offset 0"),
        );
        for stacking in [true, false] {
            let got = (midi_voices(&recs, 555, stacking), midi_voices(&recs, 556, stacking));
            expect(&mut fails, got, (1, 0), &format!("MIDI bytes, {what}, stacking {stacking}: B sounds from 280 until its own off at 556"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059, Decisions 1 and 3b, for notes with CC 123 and CC 120, with note ids and as MIDI
/// bytes: note A's off is
/// queued at 192 when the controller at 0 ends A; it reaches the plug-in at the controller's frame
/// (with A's id where ids exist), ahead of it, and nothing is sent at 192. Note B on the same key
/// starts at 24 and ends at its own off (48, or in the next block): MIDI bytes carry no id, so a
/// note-off left at 192 would end B there.
#[test]
fn all_notes_off_and_all_sound_off_supersede_a_queued_note_off() {
    let mut fails = Vec::new();
    for n in [123u8, 120] {
        for held in [false, true] {
            let second: &[(u32, PluginEvent)] = if held {
                &[(192, off(0, 60)), (0, cc(0, n, 0)), (24, on(0, 60))]
            } else {
                &[(192, off(0, 60)), (0, cc(0, n, 0)), (24, on(0, 60)), (48, off(0, 60))]
            };
            let third: &[(u32, PluginEvent)] = if held { &[(44, off(0, 60))] } else { &[] };
            let b_off = if held { 556 } else { 304 };
            // Note ids (CLAP note events).
            let mut p = plugin(256);
            let recs = blocks(&mut p, &[&[(0, on(0, 60))], second, third]);
            let ons: Vec<&Rec> = recs.iter().filter(|r| r.1 == 1).collect();
            let (a, b) = (ons[0].3, ons[1].3);
            assert_ne!(a, b);
            expect(
                &mut fails,
                recs,
                vec![(0, 1, 60, a), (256, 2, 60, a), (256, 5, midi(0, n, 0), 0), (280, 1, 60, b), (b_off, 2, 60, b)],
                &format!("note ids, CC {n}, B held: {held}: A's off at the controller's frame with its id, nothing at 448"),
            );
            // MIDI bytes.
            let mut p = midi_plugin(256);
            let recs = blocks(&mut p, &[&[(0, on(0, 60))], second, third]);
            expect(
                &mut fails,
                recs.clone(),
                vec![(0, 5, ON_60, 0), (256, 5, OFF_60, 0), (256, 5, midi(0, n, 0), 0), (280, 5, ON_60, 0), (b_off, 5, OFF_60, 0)],
                &format!("MIDI bytes, CC {n}, B held: {held}: one off for each on, A's at the controller's frame"),
            );
            for stacking in [true, false] {
                let what = format!("MIDI bytes, CC {n}, B held: {held}, stacking {stacking}: B sounds from 280 until its own off at {b_off}");
                expect(&mut fails, (midi_voices(&recs, b_off - 1, stacking), midi_voices(&recs, b_off, stacking)), (1, 0), &what);
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// One applied event with its velocity: (frame, code, a, b, velocity x 1e6), from the record
/// channel's fifth field (zero for all but notes).
type Rec5 = (u64, u32, i64, i64, i64);

/// [`blocks`], keeping each record's velocity.
fn blocks5(p: &mut Box<dyn Plugin>, blocks: &[&[(u32, PluginEvent)]]) -> Vec<Rec5> {
    let mut recs = Vec::new();
    let mut io = vec![vec![0.0f32; 256]; 2];
    for (k, events) in blocks.iter().enumerate() {
        for (offset, e) in *events {
            assert!(p.event(*offset, e), "admitted: {e:?}");
        }
        p.process(&mut io, 256);
        let state = p.save_state().unwrap();
        recs.extend(String::from_utf8_lossy(state.get(16..).unwrap_or(&[])).lines().filter_map(|l| l.strip_prefix("REC ")).map(|l| {
            let f: Vec<i64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
            (256 * k as u64 + f[0] as u64, f[1] as u32, f[2], f[3], f[4])
        }));
    }
    recs
}

fn off_vel(channel: u8, key: u8, velocity: u8) -> PluginEvent {
    ev(channel, Message::NoteOff { key, velocity, id: NoteId::NONE })
}

/// Several note-offs one controller moves are delivered in their arrival order (each keeps its own
/// arrival number), whatever frames they were queued at, and each keeps its release velocity (with
/// the note's id, and in the MIDI bytes): offs queued as 64 at 150, 60 at 200, 62 at 100 arrive at
/// the controller's frame as 64, 60, 62.
#[test]
fn moved_note_offs_keep_arrival_order_and_payload() {
    let mut fails = Vec::new();
    let first: &[(u32, PluginEvent)] = &[(0, on(0, 60)), (0, on(0, 62)), (0, on(0, 64))];
    let second: &[(u32, PluginEvent)] = &[(150, off_vel(0, 64, 90)), (200, off_vel(0, 60, 90)), (100, off_vel(0, 62, 90)), (0, cc(0, 123, 0))];
    let recs = blocks5(&mut plugin(256), &[first, second]);
    let ids: Vec<i64> = recs.iter().filter(|r| r.1 == 1).map(|r| r.3).collect();
    let v90 = (90.0f64 / 127.0 * 1e6).round() as i64;
    let id = |k: i64| ids.get(((k - 60) / 2) as usize).copied().unwrap_or(-1);
    let mut want: Vec<Rec5> = [64i64, 60, 62].iter().map(|k| (256, 2, *k, id(*k), v90)).collect();
    want.push((256, 5, midi(0, 123, 0), 0, 0));
    expect(&mut fails, recs.into_iter().filter(|r| r.0 >= 256).collect::<Vec<_>>(), want, "note ids: offs at 256 in arrival order, velocity kept");
    let recs = blocks(&mut midi_plugin(256), &[first, second]);
    let got: Vec<Rec> = recs.into_iter().filter(|r| r.0 >= 256).collect();
    let want: Vec<Rec> = vec![(256, 5, 0x80_40_5A, 0), (256, 5, 0x80_3C_5A, 0), (256, 5, 0x80_3E_5A, 0), (256, 5, midi(0, 123, 0), 0)];
    expect(&mut fails, got, want, "MIDI bytes: offs at 256 in arrival order, velocity 90 kept");
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// 704 notes sound; their offs are queued at 192; then 96 CC 123 arrive at frames 95 down to 0, so
/// every controller ends the same notes again at an earlier frame. The plug-in gets every off once,
/// at frame 0 with its note's id, in arrival order (here also reservation order), ahead of the last controller; every
/// other controller at its own frame; nothing at 192.
#[test]
fn descending_controllers_deliver_every_queued_off_once_ahead_of_the_earliest() {
    let mut p = plugin(256);
    let key = |k: u16| (k % 128) as u8;
    let first: Vec<(u32, PluginEvent)> = (0..704u16).map(|k| (0, on(0, key(k)))).collect();
    let mut second: Vec<(u32, PluginEvent)> = (0..704u16).map(|k| (192, off(0, key(k)))).collect();
    second.extend((0..96u32).rev().map(|f| (f, cc(0, 123, 0))));
    let recs = blocks(&mut p, &[&first, &second]);
    let ons: Vec<Rec> = recs.iter().filter(|r| r.0 < 256).copied().collect();
    assert_eq!(ons.len(), 704);
    let mut want: Vec<Rec> = ons.iter().map(|r| (256, 2, r.2, r.3)).collect();
    want.extend((0..96u64).map(|f| (256 + f, 5, midi(0, 123, 0), 0)));
    let got: Vec<Rec> = recs.iter().filter(|r| r.0 >= 256).copied().collect();
    assert_eq!(got, want);
}

/// The events a controller does not move keep their relative order around the releases it moves:
/// at one frame, controllers and an unmoved release (of a note whose start comes after the
/// controller) are interleaved with moved releases in arrival order; after the move, the unmoved
/// ones are still in that order at that frame.
#[test]
fn unmoved_events_keep_their_order_around_moved_releases() {
    let second: &[(u32, PluginEvent)] = &[
        (200, cc(0, 1, 1)),
        (200, off(0, 60)),
        (150, on(0, 64)),
        (200, off(0, 64)),
        (200, cc(0, 1, 2)),
        (200, off(0, 62)),
        (200, cc(0, 1, 3)),
        (100, cc(0, 123, 0)),
    ];
    let recs = blocks(&mut plugin(256), &[&[(0, on(0, 60)), (0, on(0, 62))], second]);
    let ids: Vec<i64> = recs.iter().filter(|r| r.1 == 1).map(|r| r.3).collect();
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    let got: Vec<Rec> = recs.into_iter().filter(|r| r.0 >= 256).collect();
    let want = vec![
        (356, 2, 60, a),
        (356, 2, 62, b),
        (356, 5, midi(0, 123, 0), 0),
        (406, 1, 64, c),
        (456, 5, midi(0, 1, 1), 0),
        (456, 2, 64, c),
        (456, 5, midi(0, 1, 2), 0),
        (456, 5, midi(0, 1, 3), 0),
    ];
    assert_eq!(got, want);
}

/// What a safety controller does not end keeps its queued release where it is: a note whose start
/// comes after the controller, a note of another channel, a note at CC 121 and a press at CC 123,
/// and a release at the controller's own frame (ahead of it, in arrival order).
#[test]
fn a_safety_controller_moves_only_the_releases_of_what_it_ends() {
    let mut fails = Vec::new();
    // A note whose start comes after the controller (150 > 100) is not ended by it.
    let recs = blocks(&mut plugin(256), &[&[(150, on(0, 60)), (192, off(0, 60)), (100, cc(0, 123, 0))]]);
    let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
    expect(&mut fails, recs, vec![(100, 5, midi(0, 123, 0), 0), (150, 1, 60, a), (192, 2, 60, a)], "a later start keeps its off after it");
    // Another channel's note.
    let recs = blocks(&mut plugin(256), &[&[(0, on(1, 60))], &[(192, off(1, 60)), (0, cc(0, 123, 0))]]);
    let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
    expect(&mut fails, recs, vec![(0, 1, 1060, a), (256, 5, midi(0, 123, 0), 0), (448, 2, 1060, a)], "channel 1's off stays at 448");
    // CC 121 ends no note, CC 123 no press.
    let recs = blocks(&mut plugin(256), &[&[(0, on(0, 60))], &[(192, off(0, 60)), (0, cc(0, 121, 0))]]);
    let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
    expect(&mut fails, recs, vec![(0, 1, 60, a), (256, 5, midi(0, 121, 0), 0), (448, 2, 60, a)], "CC 121 leaves a note-off at 448");
    let recs = blocks(&mut plugin(256), &[&[(0, cc(0, 64, 127))], &[(192, cc(0, 64, 0)), (0, cc(0, 123, 0))]]);
    expect(
        &mut fails,
        recs,
        vec![(0, 5, midi(0, 64, 127), 0), (256, 5, midi(0, 123, 0), 0), (448, 5, midi(0, 64, 0), 0)],
        "CC 123 leaves a pedal-up at 448",
    );
    // A release at the controller's frame, admitted before it, stays ahead of it.
    let recs = blocks(&mut plugin(256), &[&[(0, on(0, 60))], &[(100, off(0, 60)), (100, cc(0, 123, 0))]]);
    let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
    expect(&mut fails, recs, vec![(0, 1, 60, a), (356, 2, 60, a), (356, 5, midi(0, 123, 0), 0)], "an off at the controller's frame");
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn an_edge_and_a_note_at_every_frame_arrive_at_their_frames_with_nothing_refused() {
    for total in [1204u64, 4000] {
        let mut script = Vec::new();
        for f in 0..total {
            let key = ((f / 2) % 128) as u8;
            if f % 2 == 0 {
                script.push((f, cc(0, 64, 127)));
                script.push((f, on(0, key)));
            } else {
                script.push((f, cc(0, 64, 0)));
                script.push((f, off(0, key)));
            }
        }
        for size in SIZES {
            let mut p = plugin(size);
            let (recs, refused) = play(&mut p, &script, size, total);
            // CLAP orders the pair in one list at its frame: nothing waits, nothing is refused.
            assert_eq!(refused, 0, "{total} frames at size {size}");
            assert_eq!(recs.len(), script.len());
            for (r, (f, e)) in recs.iter().zip(&script) {
                assert_eq!(r.0, *f, "{total} at size {size}");
                let kind = match e.message {
                    Message::Control { cc, value } => (5, midi(0, cc, value)),
                    Message::NoteOn { key, .. } => (1, i64::from(key)),
                    Message::NoteOff { key, .. } => (2, i64::from(key)),
                    m => panic!("{m:?}"),
                };
                assert_eq!((r.1, r.2), kind, "frame {f}");
            }
            assert_eq!(replay(&recs), Voices::default());
        }
    }
}

/// ADR 0059 R1-h, a moved note-off through a skipped call carries as on the base: the moved
/// note-off keeps its place among the events admitted before the boundary (its arrival number),
/// so the skipped call's carry delivers exactly what the base delivers. The scripts: CC 123 with a
/// later note of the key queued before it, and the panic with poly pressure queued after the off.
/// With note ids and as MIDI bytes; each case states the base's record (taken at 2e60c3a3 with the
/// same script).
#[test]
fn a_moved_note_off_through_a_skipped_call_carries_as_on_the_base() {
    let mut fails = Vec::new();
    let pressure = ev(0, Message::PolyPressure { key: 60, value: 64, id: NoteId::NONE });
    let p64 = (64.0f64 / 127.0 * 1e6).round() as i64;
    let cc123 = midi(0, 123, 0);
    let first: &[Step] = &[Step::At(0, on(0, 60))];
    let with_cc: &[Step] =
        &[Step::At(192, off(0, 60)), Step::At(220, on(0, 60)), Step::At(240, off(0, 60)), Step::At(100, cc(0, 123, 0)), Step::Skip];
    let with_panic: &[Step] = &[Step::At(192, off(0, 60)), Step::At(150, pressure), Step::Panic, Step::Skip];
    for (what, second) in [("CC 123", with_cc), ("the panic", with_panic)] {
        let recs = steps(&mut plugin(256), &[first, second]);
        let ids: Vec<i64> = recs.iter().filter(|r| r.1 == 1).map(|r| r.3).collect();
        let (a, b) = (ids.first().copied().unwrap_or(-1), ids.get(1).copied().unwrap_or(-1));
        let main: Vec<Rec> = if what == "CC 123" {
            vec![(0, 1, 60, a), (256, 2, 60, a), (256, 1, 60, b), (256, 2, 60, b), (256, 5, cc123, 0)]
        } else {
            vec![(0, 1, 60, a), (256, 2, 60, a), (256, 3, 60, p64)]
        };
        expect(&mut fails, recs, main, &format!("note ids, {what}: the record equals the base's"));
        let recs = steps(&mut midi_plugin(256), &[first, second]);
        let main: Vec<Rec> = if what == "CC 123" {
            vec![(0, 5, ON_60, 0), (256, 5, OFF_60, 0), (256, 5, ON_60, 0), (256, 5, OFF_60, 0), (256, 5, cc123, 0)]
        } else {
            vec![(0, 5, ON_60, 0), (256, 5, OFF_60, 0), (256, 5, 0xA0_3C_40, 0)]
        };
        expect(&mut fails, recs, main, &format!("MIDI bytes, {what}: the record equals the base's"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// A moved note-off beside an already-queued pedal-up at the panic and Stop (rounds 8 and 10):
/// (i) through a skipped call the carry delivers exactly what the base delivers (A's off, then the
/// up, at frame 0); (ii) with both queued at 192 and no skipped call, both are settled at the
/// boundary (frame 0) in their arrival order, A's off then the up, since the panic and Stop move
/// queued pedal releases as well as note-offs (ADR 0059, Decision 1): the base delivers both at
/// 192. The pedal ends up and the note ends as on the base, and no event of the pair arrives later
/// than on the base. Each case states the base's record (taken at 2e60c3a3 with the same script).
#[test]
fn a_moved_note_off_beside_a_queued_pedal_up_carries_as_on_the_base_and_moves_only_without_a_skipped_call() {
    let mut fails = Vec::new();
    let (up, down) = (midi(0, 64, 0), midi(0, 64, 127));
    let first: &[Step] = &[Step::At(0, cc(0, 64, 127)), Step::At(0, on(0, 60))];
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let carried: &[Step] = &[Step::At(100, off(0, 60)), Step::At(192, cc(0, 64, 0)), boundary, Step::Skip];
        let same_frame: &[Step] = &[Step::At(192, off(0, 60)), Step::At(192, cc(0, 64, 0)), boundary];
        for (case, second) in [("(i) through a skipped call", carried), ("(ii) at one frame", same_frame)] {
            let recs = steps(&mut plugin(256), &[first, second]);
            let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
            let start: Vec<Rec> = vec![(0, 5, down, 0), (0, 1, 60, a)];
            let (tail, main_tail): ([Rec; 2], [Rec; 2]) = if case.starts_with("(i)") {
                ([(256, 2, 60, a), (256, 5, up, 0)], [(256, 2, 60, a), (256, 5, up, 0)])
            } else {
                ([(256, 2, 60, a), (256, 5, up, 0)], [(448, 2, 60, a), (448, 5, up, 0)])
            };
            let want: Vec<Rec> = start.iter().copied().chain(tail).collect();
            let main: Vec<Rec> = start.iter().copied().chain(main_tail).collect();
            let what = format!("{what}, {case}");
            expect(&mut fails, replay(&recs), replay(&main), &format!("{what}: the pedal ends up and the note ends, as on the base"));
            for code in [2u32, 5] {
                let at = |r: &[Rec]| r.iter().filter(|x| x.1 == code && x.0 >= 256).map(|x| x.0).max().unwrap_or(0);
                expect(&mut fails, at(&recs) <= at(&main), true, &format!("{what}: event {code} no later than on the base"));
            }
            expect(&mut fails, recs, want, &format!("{what}: the record"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// A moved note-off after controller-borne voice events queued after it, through a skipped call
/// (rounds 9 and 10): (a) three pedal-ups already queued after note A's off; (b) a CC 123 queued
/// after it; (c) an open pedal's release the boundary itself owes. The moved note-off keeps its
/// place among the events admitted before the boundary, so the carry delivers exactly what the base
/// delivers (round 9's differences are gone). Each case states the base's record (taken at
/// 2e60c3a3 with the same script).
#[test]
fn a_moved_note_off_before_queued_controller_events_through_a_skipped_call_carries_as_on_the_base() {
    let mut fails = Vec::new();
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let three_first: &[Step] = &[Step::At(0, cc(0, 64, 127)), Step::At(1, cc(0, 66, 127)), Step::At(2, cc(0, 67, 127)), Step::At(3, on(0, 60))];
        let three: &[Step] =
            &[Step::At(100, off(0, 60)), Step::At(150, cc(0, 64, 0)), Step::At(180, cc(0, 66, 0)), Step::At(192, cc(0, 67, 0)), boundary, Step::Skip];
        let cc_first: &[Step] = &[Step::At(0, on(0, 60))];
        let cc_second: &[Step] = &[Step::At(100, off(0, 60)), Step::At(150, cc(0, 123, 0)), boundary, Step::Skip];
        let owed_first: &[Step] = &[Step::At(0, cc(0, 64, 127)), Step::At(1, on(0, 60))];
        let owed_second: &[Step] = &[Step::At(100, off(0, 60)), boundary, Step::Skip];
        let cases: [(&str, &[Step], &[Step]); 3] = [
            ("(a) three queued pedal-ups", three_first, three),
            ("(b) a queued CC 123", cc_first, cc_second),
            ("(c) an owed pedal release", owed_first, owed_second),
        ];
        for (case, first, second) in cases {
            let recs = steps(&mut plugin(256), &[first, second]);
            let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
            let (start, after): (Vec<Rec>, Vec<Rec>) = if case.starts_with("(a)") {
                (
                    vec![(0, 5, midi(0, 64, 127), 0), (1, 5, midi(0, 66, 127), 0), (2, 5, midi(0, 67, 127), 0), (3, 1, 60, a)],
                    vec![(256, 5, midi(0, 64, 0), 0), (256, 5, midi(0, 66, 0), 0), (256, 5, midi(0, 67, 0), 0)],
                )
            } else if case.starts_with("(b)") {
                (vec![(0, 1, 60, a)], vec![(256, 5, midi(0, 123, 0), 0)])
            } else {
                (vec![(0, 5, midi(0, 64, 127), 0), (1, 1, 60, a)], vec![(256, 5, midi(0, 64, 0), 0)])
            };
            let main: Vec<Rec> = start.iter().copied().chain([(256, 2, 60, a)]).chain(after.iter().copied()).collect();
            expect(&mut fails, recs, main, &format!("{what}, {case}: the record equals the base's"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059 R1-h, a moved note-off keeps its carried order (round 10): sustain down and note A were
/// delivered; A's off at 100, sustain up at 150, a second press at 160 and value 80 at 170 are
/// queued; the panic (or Stop), a skipped call, a normal call. The panic cancels the unhanded
/// second press, and value 80, a value of that cancelled press, is discarded at delivery (ADR 0059,
/// Decision 1, "Pedals"; the base delivered it after the up, leaving the pedal down with no
/// reservation; Stop's reset drops it on both). The moved note-off keeps its place among the events
/// admitted before the boundary, so the carry delivers A's off, then the up, at frame 0, and A ends.
/// With note ids and as MIDI bytes; each case states the base's record (taken at 2e60c3a3 with the
/// same script) and what is delivered now.
#[test]
fn a_moved_note_off_keeps_its_carried_order_so_a_later_pedal_value_cannot_sustain_it() {
    let mut fails = Vec::new();
    let (down, up, eighty) = (midi(0, 64, 127), midi(0, 64, 0), midi(0, 64, 80));
    let first: &[Step] = &[Step::At(0, cc(0, 64, 127)), Step::At(0, on(0, 60))];
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let second: &[Step] = &[
            Step::At(100, off(0, 60)),
            Step::At(150, cc(0, 64, 0)),
            Step::At(160, cc(0, 64, 127)),
            Step::At(170, cc(0, 64, 80)),
            boundary,
            Step::Skip,
        ];
        // The base's tail: the up and, at the panic, value 80. Now: the up alone (80 discarded).
        let main_tail: &[(u64, i64)] = if what == "panic" { &[(256, up), (256, eighty)] } else { &[(256, up)] };
        let tail: &[(u64, i64)] = &[(256, up)];
        let recs = steps(&mut plugin(256), &[first, second]);
        let a = recs.iter().find(|r| r.1 == 1).map_or(-1, |r| r.3);
        let mut want: Vec<Rec> = vec![(0, 5, down, 0), (0, 1, 60, a), (256, 2, 60, a)];
        want.extend(tail.iter().map(|&(f, m)| (f, 5, m, 0)));
        let mut main: Vec<Rec> = vec![(0, 5, down, 0), (0, 1, 60, a), (256, 2, 60, a)];
        main.extend(main_tail.iter().map(|&(f, m)| (f, 5, m, 0)));
        let v = replay(&recs);
        expect(&mut fails, (v.held.is_empty(), v.sustained.is_empty()), (true, true), &format!("note ids, {what}: A ended"));
        expect(&mut fails, v.down.is_empty(), true, &format!("note ids, {what}: no pedal down"));
        expect(&mut fails, replay(&main).down.is_empty(), what != "panic", &format!("note ids, {what}: the base left the pedal down at the panic"));
        expect(&mut fails, recs, want, &format!("note ids, {what}: the record"));
        let recs = steps(&mut midi_plugin(256), &[first, second]);
        let mut want: Vec<Rec> = vec![(0, 5, down, 0), (0, 5, ON_60, 0), (256, 5, OFF_60, 0)];
        want.extend(tail.iter().map(|&(f, m)| (f, 5, m, 0)));
        expect(&mut fails, recs, want, &format!("MIDI bytes, {what}: the record"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059 R1-h, several moved note-offs keep their own arrival numbers (round 11): sustain down
/// and notes 60, 62, 64 (reserved in that order) were delivered; off 62 at 100, off 64 at 150,
/// sustain up at 175 and off 60 at 200 are queued; the panic (or Stop); a skipped call. The moved
/// offs are carried in their arrival order among the events admitted before the boundary, so the
/// plug-in receives exactly the base's record: off 62, off 64, the up, off 60. In the extension (up
/// at 160, a press at 170 the panic cancels, value 80 at 180) value 80 belongs to the cancelled
/// press and is discarded at delivery (ADR 0059, Decision 1, "Pedals"): every note ends and the
/// pedal is up, where the base delivered 80 and ended with the pedal down, owned by nothing, and 60
/// sustained under it. Native notes and MIDI bytes; within-frame order as delivered. Each case
/// states the base's complete record (taken at 2e60c3a3 with the same script).
#[test]
fn several_moved_note_offs_carry_in_arrival_order_as_on_the_base() {
    let mut fails = Vec::new();
    let (down, up, eighty) = (midi(0, 64, 127), midi(0, 64, 0), midi(0, 64, 80));
    let first: &[Step] = &[Step::At(0, cc(0, 64, 127)), Step::At(0, on(0, 60)), Step::At(0, on(0, 62)), Step::At(0, on(0, 64))];
    for (what, boundary) in [("panic", Step::Panic), ("stop", Step::Stop)] {
        let three: &[Step] =
            &[Step::At(100, off(0, 62)), Step::At(150, off(0, 64)), Step::At(175, cc(0, 64, 0)), Step::At(200, off(0, 60)), boundary, Step::Skip];
        let ext: &[Step] = &[
            Step::At(100, off(0, 62)),
            Step::At(150, off(0, 64)),
            Step::At(160, cc(0, 64, 0)),
            Step::At(170, cc(0, 64, 127)),
            Step::At(180, cc(0, 64, 80)),
            Step::At(200, off(0, 60)),
            boundary,
            Step::Skip,
        ];
        for (case, second) in [("three notes", three), ("with a cancelled press and its value", ext)] {
            // Stop's reset drops the down-class value 80 on both; at the panic the base delivered it
            // (its record had (256, 5, eighty, 0) before off 60) and now it is discarded at delivery.
            if case.starts_with("with") && what == "panic" {
                let based: Vec<Rec> = vec![
                    (0, 5, down, 0),
                    (0, 1, 60, 1),
                    (0, 1, 62, 2),
                    (0, 1, 64, 3),
                    (256, 2, 62, 2),
                    (256, 2, 64, 3),
                    (256, 5, up, 0),
                    (256, 5, eighty, 0),
                    (256, 2, 60, 1),
                ];
                let (now, base) = (replay(&steps(&mut plugin(256), &[first, second])), replay(&based));
                expect(
                    &mut fails,
                    (now.sustained.len(), now.down.is_empty()),
                    (0, true),
                    &format!("{what}, {case}: every note ends, the pedal is up"),
                );
                expect(
                    &mut fails,
                    (base.sustained.len(), base.down.is_empty()),
                    (1, false),
                    &format!("{what}, {case}: the base's record left 60 sustained"),
                );
            }
            let recs = steps(&mut plugin(256), &[first, second]);
            let mut main: Vec<Rec> =
                vec![(0, 5, down, 0), (0, 1, 60, 1), (0, 1, 62, 2), (0, 1, 64, 3), (256, 2, 62, 2), (256, 2, 64, 3), (256, 5, up, 0)];
            main.push((256, 2, 60, 1));
            expect(&mut fails, recs, main, &format!("note ids, {what}, {case}: the record (the base's without value 80)"));
            let recs = steps(&mut midi_plugin(256), &[first, second]);
            let mut main: Vec<Rec> = vec![
                (0, 5, down, 0),
                (0, 5, ON_60, 0),
                (0, 5, 0x903E64, 0),
                (0, 5, 0x904064, 0),
                (256, 5, 0x80_3E_00, 0),
                (256, 5, 0x80_40_00, 0),
                (256, 5, up, 0),
            ];
            main.push((256, 5, OFF_60, 0));
            expect(&mut fails, recs, main, &format!("MIDI bytes, {what}, {case}: the record (the base's without value 80)"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// ADR 0059 R1-h, moved note-offs at CC 120 and CC 123 (round 11): (a) a note-on at the
/// controller's frame admitted before it, its off queued for 192: the off moves to the controller's
/// frame after its own start and ahead of the controller (the base delivers it at 192); (b) two
/// held notes, off 62 queued at 150 and off 60 at 200, then the controller at 0: both move to 0 in
/// their arrival order, off 62 then off 60, ahead of the controller (the base delivers them at 150
/// and 200 after it). Native notes and MIDI bytes; within-frame order as delivered. Each case
/// states the base's record (taken at 2e60c3a3 with the same script).
#[test]
fn moved_note_offs_at_cc_120_and_123_follow_their_start_and_their_arrival_order() {
    let mut fails = Vec::new();
    for n in [120u8, 123] {
        let ctl = midi(0, n, 0);
        let start: &[Step] = &[Step::At(100, on(0, 60)), Step::At(192, off(0, 60)), Step::At(100, cc(0, n, 0))];
        let recs = steps(&mut plugin(256), &[start]);
        let _main: Vec<Rec> = vec![(100, 1, 60, 0), (100, 5, ctl, 0), (192, 2, 60, 0)];
        expect(
            &mut fails,
            recs,
            vec![(100, 1, 60, 0), (100, 2, 60, 0), (100, 5, ctl, 0)],
            &format!("note ids, CC {n}: a start at the controller's frame"),
        );
        let recs = steps(&mut midi_plugin(256), &[start]);
        expect(
            &mut fails,
            recs,
            vec![(100, 5, ON_60, 0), (100, 5, OFF_60, 0), (100, 5, ctl, 0)],
            &format!("MIDI bytes, CC {n}: a start at the controller's frame"),
        );
        let held: &[Step] = &[Step::At(0, on(0, 60)), Step::At(0, on(0, 62))];
        let offs: &[Step] = &[Step::At(150, off(0, 62)), Step::At(200, off(0, 60)), Step::At(0, cc(0, n, 0))];
        let recs = steps(&mut plugin(256), &[held, offs]);
        let _main: Vec<Rec> = vec![(0, 1, 60, 0), (0, 1, 62, 1), (256, 5, ctl, 0), (406, 2, 62, 1), (456, 2, 60, 0)];
        expect(
            &mut fails,
            recs,
            vec![(0, 1, 60, 0), (0, 1, 62, 1), (256, 2, 62, 1), (256, 2, 60, 0), (256, 5, ctl, 0)],
            &format!("note ids, CC {n}: offs in arrival order"),
        );
        let recs = steps(&mut midi_plugin(256), &[held, offs]);
        expect(
            &mut fails,
            recs,
            vec![(0, 5, ON_60, 0), (0, 5, 0x903E64, 0), (256, 5, 0x80_3E_00, 0), (256, 5, OFF_60, 0), (256, 5, ctl, 0)],
            &format!("MIDI bytes, CC {n}: offs in arrival order"),
        );
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
