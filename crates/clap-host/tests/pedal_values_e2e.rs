//! ADR 0059, Decision 1, "Pedals", through the CLAP adapter: queued pedal value changes are
//! validated at delivery, and pedal releases move at CC 121, the panic and Stop.
//!
//! A queued pedal value change keeps the reservation it was admitted under. At delivery, in
//! delivery order, a down-class value is handed only inside its own reservation's interval (start
//! handed, release not yet; the panic and Stop revoke an ended reservation's values), and an
//! up-class value only while no other reservation of its channel and pedal is active (an untied
//! one: while none is). Anything else is discarded and counted. CC 121 moves an already-queued
//! pedal release of its channel to its own frame, ahead of it; the panic and Stop settle queued
//! pedal releases at their boundary; each moved release keeps its own arrival number.
//!
//! Every case states the record the base delivered (`main`, taken at the base commit 2f6cf3ae with
//! the same sequence) and the record now delivered (`want`), for CC 64, 66, 67 and 69, with a press,
//! a value and a release of the same pedal on channel 1 admitted after the boundary as a control:
//! channel 1's record equals the base's in every case. Records are the plug-in's MIDI controller
//! messages (status, controller, value) and note events (channel x 1000 + key) at absolute frames,
//! in the order the plug-in applied them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;

fn plugin(block: usize) -> Box<dyn Plugin> {
    common::events_fixture_dir();
    let mut p = transit_clap_host::create("clap:org.soundcraft.test.events").unwrap();
    p.prepare(48_000.0, block, 2);
    assert!(p.load_state(b"CMD:log-start"), "the record channel");
    let _ = p.save_state();
    p
}

/// One applied event: (absolute frame, code, a): code 5 a MIDI message (a = its three bytes), 1 a
/// note-on and 2 a note-off (a = channel x 1000 + key).
type Rec = (u64, u8, i64);

fn log(p: &mut Box<dyn Plugin>, at: u64) -> Vec<Rec> {
    let state = p.save_state().unwrap();
    String::from_utf8_lossy(state.get(16..).unwrap_or(&[]))
        .lines()
        .filter_map(|l| l.strip_prefix("REC "))
        .filter_map(|l| {
            let f: Vec<i64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
            matches!(f[1], 1 | 2 | 5).then(|| (at + f[0] as u64, f[1] as u8, f[2]))
        })
        .collect()
}

fn cc(ch: u8, n: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: ch, note_id: PluginEvent::NO_ID, message: Message::Control { cc: n, value } }
}
fn note(on: bool, key: u8) -> PluginEvent {
    let message = if on { Message::NoteOn { key, velocity: 100, id: NoteId::NONE } } else { Message::NoteOff { key, velocity: 0, id: NoteId::NONE } };
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message }
}
/// A controller record on channel 0.
fn m(n: u8, v: u8) -> i64 {
    0xB0 << 16 | i64::from(n) << 8 | i64::from(v)
}
/// A controller record on channel 1.
fn m1(n: u8, v: u8) -> i64 {
    0xB1 << 16 | i64::from(n) << 8 | i64::from(v)
}

#[derive(Clone, Copy, Debug)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
    /// A call the adapter skips (no frames): what is queued moves to offset 0.
    Skip,
}

/// Plays one 256-frame block per entry, each processed as calls of `part` frames: a step at offset
/// `o` is admitted before the call that holds frame `o` (in the order listed; panics, Stops and
/// skipped calls before the block's first call).
fn play(p: &mut Box<dyn Plugin>, blocks: &[Vec<Step>], part: usize) -> Vec<Rec> {
    let mut out = Vec::new();
    for (k, block) in blocks.iter().enumerate() {
        let mut s = 0usize;
        while s < 256 {
            let n = part.min(256 - s);
            let mut io = vec![vec![0.0f32; n]; 2];
            for step in block {
                match *step {
                    Step::At(o, e) if (o as usize) >= s && ((o as usize) < s + n || s + n == 256) => {
                        assert!(p.event(o - s as u32, &e), "admitted: {e:?}");
                    }
                    Step::At(..) => {}
                    Step::Panic if s == 0 => p.all_notes_off(),
                    Step::Stop if s == 0 => {
                        p.all_notes_off();
                        p.reset();
                    }
                    Step::Skip if s == 0 => p.process(&mut io, 0),
                    _ => {}
                }
            }
            p.process(&mut io, n);
            out.extend(log(p, 256 * k as u64 + s as u64));
            s += n;
        }
    }
    assert_eq!(transit_clap_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    out
}

fn expect<T: PartialEq + std::fmt::Debug>(fails: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        fails.push(format!("{what}\n   got: {got:?}\n  want: {want:?}"));
    }
}

const KINDS: [u8; 4] = [64, 66, 67, 69];

/// One case: its blocks, what the base delivered, and what is delivered now.
struct Case {
    name: &'static str,
    blocks: Vec<Vec<Step>>,
    main: Vec<Rec>,
    want: Vec<Rec>,
}

/// Channel 1's control: a press and a value admitted after the case's steps in its second block,
/// and the release in a block of its own after the case's blocks.
fn with_control(mut blocks: Vec<Vec<Step>>, n: u8) -> Vec<Vec<Step>> {
    if let Some(b) = blocks.get_mut(1) {
        b.push(Step::At(5, cc(1, n, 127)));
        b.push(Step::At(60, cc(1, n, 90)));
    }
    blocks.push(vec![Step::At(0, cc(1, n, 0))]);
    blocks
}

fn channel(recs: &[Rec], status: i64) -> Vec<Rec> {
    recs.iter().copied().filter(|r| r.1 == 5 && r.2 >> 16 == status).collect()
}

fn run(cases: Vec<Case>, n: u8, fails: &mut Vec<String>) {
    for case in cases {
        let blocks = with_control(case.blocks, n);
        let got = play(&mut plugin(256), &blocks, 256);
        expect(fails, channel(&got, 0xB1), channel(&case.main, 0xB1), &format!("CC {n}, {}: channel 1 as on the base", case.name));
        expect(fails, got, case.want, &format!("CC {n}, {}", case.name));
    }
}

/// A case whose record is the base's.
fn same(name: &'static str, blocks: Vec<Vec<Step>>, main: Vec<Rec>) -> Case {
    Case { name, blocks, want: main.clone(), main }
}

/// The ruling's boundary table: A is a press delivered in block 1; D a down-class value, U an
/// up-class value, R A's release, B a press admitted after the boundary.
fn table(n: u8) -> Vec<Case> {
    let a = Step::At(0, cc(0, n, 127));
    let at = |o: u32, v: u8| Step::At(o, cc(0, n, v));
    let reset = |o: u32| Step::At(o, cc(0, 121, 0));
    vec![
        Case {
            name: "the panic: a queued down value of A is discarded; A's release at the boundary",
            blocks: vec![vec![a], vec![at(100, 80), Step::Panic]],
            main: vec![(0, 5, m(n, 127)), (256, 5, m(n, 0)), (261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (356, 5, m(n, 80)), (512, 5, m1(n, 0))],
            want: vec![(0, 5, m(n, 127)), (256, 5, m(n, 0)), (261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (512, 5, m1(n, 0))],
        },
        Case {
            name: "Stop: A's queued release before B, A's stale up discarded while B is down",
            blocks: vec![vec![a], vec![at(192, 0), at(200, 30), Step::Stop, at(24, 127)], vec![at(44, 0)]],
            main: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (280, 5, m(n, 127)),
                (316, 5, m1(n, 90)),
                (448, 5, m(n, 0)),
                (456, 5, m(n, 30)),
                (556, 5, m(n, 0)),
                (768, 5, m1(n, 0)),
            ],
            want: vec![
                (0, 5, m(n, 127)),
                (256, 5, m(n, 0)),
                (261, 5, m1(n, 127)),
                (280, 5, m(n, 127)),
                (316, 5, m1(n, 90)),
                (556, 5, m(n, 0)),
                (768, 5, m1(n, 0)),
            ],
        },
        Case {
            name: "CC 121: A's release moves ahead of it; A's down value after it is discarded",
            blocks: vec![vec![a], vec![at(100, 80), at(192, 0), reset(0)]],
            main: vec![
                (0, 5, m(n, 127)),
                (256, 5, m(121, 0)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (356, 5, m(n, 80)),
                (448, 5, m(n, 0)),
                (512, 5, m1(n, 0)),
            ],
            want: vec![(0, 5, m(n, 127)), (256, 5, m(n, 0)), (256, 5, m(121, 0)), (261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (512, 5, m1(n, 0))],
        },
        Case {
            name: "CC 121 after A's release: A's old down value later is discarded",
            blocks: vec![vec![a], vec![at(200, 80), at(50, 0), reset(100)]],
            main: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (306, 5, m(n, 0)),
                (316, 5, m1(n, 90)),
                (356, 5, m(121, 0)),
                (456, 5, m(n, 80)),
                (512, 5, m1(n, 0)),
            ],
            want: vec![(0, 5, m(n, 127)), (261, 5, m1(n, 127)), (306, 5, m(n, 0)), (316, 5, m1(n, 90)), (356, 5, m(121, 0)), (512, 5, m1(n, 0))],
        },
        Case {
            name: "CC 121 after A's release: A's old up value is discarded while B is down",
            blocks: vec![vec![a], vec![at(50, 0), at(200, 30), reset(100), at(150, 127)], vec![at(0, 0)]],
            main: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (306, 5, m(n, 0)),
                (316, 5, m1(n, 90)),
                (356, 5, m(121, 0)),
                (406, 5, m(n, 127)),
                (456, 5, m(n, 30)),
                (512, 5, m(n, 0)),
                (768, 5, m1(n, 0)),
            ],
            want: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (306, 5, m(n, 0)),
                (316, 5, m1(n, 90)),
                (356, 5, m(121, 0)),
                (406, 5, m(n, 127)),
                (512, 5, m(n, 0)),
                (768, 5, m1(n, 0)),
            ],
        },
        same(
            "CC 121 after A's release: A's old up value is handed with no other press",
            vec![vec![a], vec![at(50, 0), at(200, 30), reset(100)]],
            vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (306, 5, m(n, 0)),
                (316, 5, m1(n, 90)),
                (356, 5, m(121, 0)),
                (456, 5, m(n, 30)),
                (512, 5, m1(n, 0)),
            ],
        ),
        Case {
            name: "CC 121 at A's release frame: A's old down value later is discarded",
            blocks: vec![vec![a], vec![at(200, 80), at(100, 0), reset(100)]],
            main: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (356, 5, m(n, 0)),
                (356, 5, m(121, 0)),
                (456, 5, m(n, 80)),
                (512, 5, m1(n, 0)),
            ],
            want: vec![(0, 5, m(n, 127)), (261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (356, 5, m(n, 0)), (356, 5, m(121, 0)), (512, 5, m1(n, 0))],
        },
        Case {
            name: "CC 121 at A's release frame: A's old up value is discarded while B is down",
            blocks: vec![vec![a], vec![at(100, 0), at(200, 30), reset(100), at(150, 127)], vec![at(0, 0)]],
            main: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (356, 5, m(n, 0)),
                (356, 5, m(121, 0)),
                (406, 5, m(n, 127)),
                (456, 5, m(n, 30)),
                (512, 5, m(n, 0)),
                (768, 5, m1(n, 0)),
            ],
            want: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (356, 5, m(n, 0)),
                (356, 5, m(121, 0)),
                (406, 5, m(n, 127)),
                (512, 5, m(n, 0)),
                (768, 5, m1(n, 0)),
            ],
        },
        Case {
            // In this row's single 256-frame call CLAP separates nothing, so A's value is checked in
            // the same call as A's release, after it, and discarded there. A CLAP value can outlive a
            // successful release: with smaller native sub-calls, a processing error in a sub-call
            // after the one that delivered A's release ends the block, and the adapter carries the
            // values of the sub-calls not made. But carry puts such a value at offset 0 with its own
            // older arrival number, ahead of any press admitted afterwards, so that press has not
            // started at the value's position and a slot-based identity would discard it too. A
            // reused entry whose press starts before the old value needs the value to wait behind
            // later events, which VST3's separation (3b) gives: that case is in the VST3 table, and
            // the shared queue's reuse test covers it directly.
            name: "A's down value after A's release and the note safety controllers at the block's end is discarded in that call; a later press and the panic change nothing",
            blocks: vec![
                vec![a],
                vec![at(255, 100), at(254, 0), Step::At(254, cc(0, 120, 0)), Step::At(254, cc(0, 123, 0))],
                vec![at(0, 127), Step::Panic],
            ],
            main: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (510, 5, m(n, 0)),
                (510, 5, m(120, 0)),
                (510, 5, m(123, 0)),
                (511, 5, m(n, 100)),
                (512, 5, m1(n, 0)),
                (768, 5, m1(n, 0)),
            ],
            want: vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (510, 5, m(n, 0)),
                (510, 5, m(120, 0)),
                (510, 5, m(123, 0)),
                (512, 5, m1(n, 0)),
                (768, 5, m1(n, 0)),
            ],
        },
        same(
            "values of a press after CC 121 are handed",
            vec![vec![a], vec![reset(100), at(150, 127), at(170, 90), at(200, 0)]],
            vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (316, 5, m1(n, 90)),
                (356, 5, m(n, 0)),
                (356, 5, m(121, 0)),
                (406, 5, m(n, 127)),
                (426, 5, m(n, 90)),
                (456, 5, m(n, 0)),
                (512, 5, m1(n, 0)),
            ],
        ),
        same(
            "a value before CC 121 is handed; the implied release at the controller",
            vec![vec![a], vec![at(50, 80), reset(100)]],
            vec![
                (0, 5, m(n, 127)),
                (261, 5, m1(n, 127)),
                (306, 5, m(n, 80)),
                (316, 5, m1(n, 90)),
                (356, 5, m(n, 0)),
                (356, 5, m(121, 0)),
                (512, 5, m1(n, 0)),
            ],
        ),
        Case {
            name: "the panic: A's down value at offset 0, ahead of the owed release, is discarded",
            blocks: vec![vec![a], vec![at(0, 80), Step::Panic]],
            main: vec![(0, 5, m(n, 127)), (256, 5, m(n, 80)), (256, 5, m(n, 0)), (261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (512, 5, m1(n, 0))],
            want: vec![(0, 5, m(n, 127)), (256, 5, m(n, 0)), (261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (512, 5, m1(n, 0))],
        },
        Case {
            name: "an untied up value, the panic, then a press at an earlier frame: the value is discarded",
            blocks: vec![vec![], vec![at(200, 30), Step::Panic, at(100, 127)], vec![at(0, 0)]],
            main: vec![(261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (356, 5, m(n, 127)), (456, 5, m(n, 30)), (512, 5, m(n, 0)), (768, 5, m1(n, 0))],
            want: vec![(261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (356, 5, m(n, 127)), (512, 5, m(n, 0)), (768, 5, m1(n, 0))],
        },
    ]
}

#[test]
fn the_rulings_boundary_table_for_every_pedal_with_a_control_channel() {
    let mut fails = Vec::new();
    for n in KINDS {
        run(table(n), n, &mut fails);
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// The sequences found in the reviews after the table: notes under the pedal, carry through a
/// skipped call, and several pedals.
fn later(n: u8) -> Vec<Case> {
    let at = |o: u32, v: u8| Step::At(o, cc(0, n, v));
    let p = |c: u8, o: u32, v: u8| Step::At(o, cc(0, c, v));
    let on = |o: u32, k: u8| Step::At(o, note(true, k));
    let off = |o: u32, k: u8| Step::At(o, note(false, k));
    let c1 = [(261, 5, m1(n, 127)), (316, 5, m1(n, 90)), (512, 5, m1(n, 0))];
    let with = |x: &[Rec]| [x, &c1[..]].concat();
    let three = |boundary: Step| {
        vec![
            vec![p(64, 0, 127), p(66, 1, 127), p(67, 2, 127), on(3, 60)],
            vec![off(100, 60), p(64, 150, 0), p(66, 180, 0), p(67, 192, 0), boundary, Step::Skip],
        ]
    };
    let three_main = [
        (0, 5, m(64, 127)),
        (1, 5, m(66, 127)),
        (2, 5, m(67, 127)),
        (3, 1, 60),
        (256, 2, 60),
        (256, 5, m(64, 0)),
        (256, 5, m(66, 0)),
        (256, 5, m(67, 0)),
    ];
    vec![
        same(
            "a note-off and a pedal release, the panic and a skipped call: carried in arrival order as on the base",
            vec![vec![at(0, 127), on(0, 60)], vec![off(100, 60), at(192, 0), Step::Panic, Step::Skip]],
            with(&[(0, 5, m(n, 127)), (0, 1, 60), (256, 2, 60), (256, 5, m(n, 0))]),
        ),
        same(
            "a note-off and a pedal release, Stop and a skipped call: carried in arrival order as on the base",
            vec![vec![at(0, 127), on(0, 60)], vec![off(100, 60), at(192, 0), Step::Stop, Step::Skip]],
            with(&[(0, 5, m(n, 127)), (0, 1, 60), (256, 2, 60), (256, 5, m(n, 0))]),
        ),
        Case {
            name: "a note-off and a pedal release at one frame: both settle at the panic, in arrival order",
            blocks: vec![vec![at(0, 127), on(0, 60)], vec![off(192, 60), at(192, 0), Step::Panic]],
            main: [&[(0, 5, m(n, 127)), (0, 1, 60), (256, 2, 60)][..], &c1[..2], &[(448, 5, m(n, 0)), (512, 5, m1(n, 0))]].concat(),
            want: with(&[(0, 5, m(n, 127)), (0, 1, 60), (256, 2, 60), (256, 5, m(n, 0))]),
        },
        same("three pedal releases after a note-off, the panic and a skipped call: carried as on the base", three(Step::Panic), with(&three_main)),
        same("three pedal releases after a note-off, Stop and a skipped call: carried as on the base", three(Step::Stop), with(&three_main)),
        Case {
            name: "a cancelled press's down value after A's release is discarded at the panic (with a skipped call)",
            blocks: vec![vec![at(0, 127), on(0, 60)], vec![off(100, 60), at(150, 0), at(160, 127), at(170, 80), Step::Panic, Step::Skip]],
            main: with(&[(0, 5, m(n, 127)), (0, 1, 60), (256, 2, 60), (256, 5, m(n, 0)), (256, 5, m(n, 80))]),
            want: with(&[(0, 5, m(n, 127)), (0, 1, 60), (256, 2, 60), (256, 5, m(n, 0))]),
        },
        Case {
            name: "three notes: their offs and the pedal release settle at the panic in arrival order; a cancelled press's value is discarded",
            blocks: vec![
                vec![at(0, 127), on(0, 60), on(0, 62), on(0, 64)],
                vec![off(100, 62), off(150, 64), at(160, 0), at(170, 127), at(180, 80), off(200, 60), Step::Panic],
            ],
            main: [
                &[(0, 5, m(n, 127)), (0, 1, 60), (0, 1, 62), (0, 1, 64), (256, 2, 62), (256, 2, 64), (256, 2, 60)][..],
                &c1[..2],
                &[(416, 5, m(n, 0)), (436, 5, m(n, 80)), (512, 5, m1(n, 0))],
            ]
            .concat(),
            want: with(&[(0, 5, m(n, 127)), (0, 1, 60), (0, 1, 62), (0, 1, 64), (256, 2, 62), (256, 2, 64), (256, 5, m(n, 0)), (256, 2, 60)]),
        },
    ]
}

#[test]
fn the_later_sequences_for_every_pedal_with_a_control_channel() {
    let mut fails = Vec::new();
    for n in KINDS {
        run(later(n), n, &mut fails);
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Ordinary playing: no boundary. Every value is handed exactly as on the base.
fn ordinary(n: u8) -> Vec<Case> {
    let at = |o: u32, v: u8| Step::At(o, cc(0, n, v));
    let o2 = if n == 66 { 64 } else { 66 };
    let q = |o: u32, v: u8| Step::At(o, cc(0, o2, v));
    let other = |o: u32, c: u8| Step::At(o, cc(0, c, 0));
    vec![
        same(
            "press, values, release and an up value in one block",
            vec![vec![at(0, 127), at(10, 90), at(20, 100), at(30, 0), at(40, 20)]],
            vec![(0, 5, m(n, 127)), (10, 5, m(n, 90)), (20, 5, m(n, 100)), (30, 5, m(n, 0)), (40, 5, m(n, 20))],
        ),
        same(
            "values admitted before the release, batched after it",
            vec![vec![at(0, 127)], vec![at(10, 90), at(20, 100), at(30, 0)]],
            vec![(0, 5, m(n, 127)), (266, 5, m(n, 90)), (276, 5, m(n, 100)), (286, 5, m(n, 0))],
        ),
        same(
            "values just before, at and after the start",
            vec![vec![at(9, 30), at(10, 127), at(10, 90), at(11, 95), at(20, 0)]],
            vec![(9, 5, m(n, 30)), (10, 5, m(n, 127)), (10, 5, m(n, 90)), (11, 5, m(n, 95)), (20, 5, m(n, 0))],
        ),
        same(
            "a down value first at the start frame (it is the press)",
            vec![vec![at(10, 100), at(10, 127), at(20, 0)]],
            vec![(10, 5, m(n, 100)), (10, 5, m(n, 127)), (20, 5, m(n, 0))],
        ),
        same(
            "values just before, at and after the release",
            vec![vec![at(0, 127)], vec![at(29, 90), at(30, 95), at(30, 0), at(30, 20), at(31, 10)]],
            vec![(0, 5, m(n, 127)), (285, 5, m(n, 90)), (286, 5, m(n, 95)), (286, 5, m(n, 0)), (286, 5, m(n, 20)), (287, 5, m(n, 10))],
        ),
        same(
            "values around another controller's frame, both arrival orders",
            vec![
                vec![at(0, 127), Step::At(0, note(true, 60))],
                vec![at(49, 90), other(50, 1), at(50, 95), other(50, 123), at(50, 100), at(51, 110), at(60, 0)],
            ],
            vec![
                (0, 5, m(n, 127)),
                (0, 1, 60),
                (305, 5, m(n, 90)),
                (306, 5, m(1, 0)),
                (306, 5, m(n, 95)),
                (306, 2, 60),
                (306, 5, m(123, 0)),
                (306, 5, m(n, 100)),
                (307, 5, m(n, 110)),
                (316, 5, m(n, 0)),
            ],
        ),
        same(
            "a value through a skipped call",
            vec![vec![at(0, 127)], vec![at(0, 90), Step::Skip], vec![at(5, 100), at(20, 0)]],
            vec![(0, 5, m(n, 127)), (256, 5, m(n, 90)), (517, 5, m(n, 100)), (532, 5, m(n, 0))],
        ),
        same(
            "two pedals' presses waiting at the block's end with a value",
            vec![vec![at(255, 127), q(255, 127), q(255, 90)], vec![q(10, 0), at(20, 0)]],
            vec![(255, 5, m(n, 127)), (255, 5, m(o2, 127)), (255, 5, m(o2, 90)), (266, 5, m(o2, 0)), (276, 5, m(n, 0))],
        ),
        same(
            "press cycles with their values",
            vec![vec![at(0, 127), at(5, 90), at(10, 0), at(20, 127), at(25, 100), at(30, 0), at(35, 5)]],
            vec![(0, 5, m(n, 127)), (5, 5, m(n, 90)), (10, 5, m(n, 0)), (20, 5, m(n, 127)), (25, 5, m(n, 100)), (30, 5, m(n, 0)), (35, 5, m(n, 5))],
        ),
        same(
            "two pedals interleaved",
            vec![vec![at(0, 127), q(1, 127), at(10, 90), q(11, 100), at(20, 0), q(21, 80), q(30, 0)]],
            vec![
                (0, 5, m(n, 127)),
                (1, 5, m(o2, 127)),
                (10, 5, m(n, 90)),
                (11, 5, m(o2, 100)),
                (20, 5, m(n, 0)),
                (21, 5, m(o2, 80)),
                (30, 5, m(o2, 0)),
            ],
        ),
        same("untied up values only", vec![vec![at(5, 10), at(6, 20)]], vec![(5, 5, m(n, 10)), (6, 5, m(n, 20))]),
        same(
            "two values at one frame",
            vec![vec![at(0, 127), at(10, 90), at(10, 100), at(20, 0)]],
            vec![(0, 5, m(n, 127)), (10, 5, m(n, 90)), (10, 5, m(n, 100)), (20, 5, m(n, 0))],
        ),
    ]
}

/// The calls a block is processed in: the whole block, seven frames, one frame.
const PARTS: [usize; 3] = [256, 7, 1];

#[test]
fn ordinary_playing_reaches_the_plug_in_exactly_as_on_the_base_at_every_partition() {
    let mut fails = Vec::new();
    for n in KINDS {
        for part in PARTS {
            for case in ordinary(n) {
                let got = play(&mut plugin(part), &case.blocks, part);
                expect(&mut fails, got, case.main, &format!("CC {n}, calls of {part}, {}", case.name));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
