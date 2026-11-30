//! ADR 0059, Decision 1, "Pedals", through the VST3 adapter: queued pedal value changes are
//! validated at delivery, and pedal releases move at CC 121, the panic and Stop.
//!
//! A queued pedal value change keeps the reservation it was admitted under. At delivery, in
//! delivery order (after 3b's separation and carry), a down-class value is handed only inside its
//! own reservation's interval (start handed, release not yet; the panic and Stop revoke an ended
//! reservation's values), and an up-class value only while no other reservation of its channel and
//! pedal is active (an untied one: while none is). Anything else is discarded and counted. CC 121
//! moves an already-queued pedal release of its channel to its own frame, ahead of it; the panic
//! and Stop settle queued pedal releases at their boundary; each moved release keeps its own
//! arrival number.
//!
//! Every case states the record the base delivered (`main`, taken at the base commit 2f6cf3ae with
//! the same sequence) and the record now delivered (`want`), for CC 64, 66, 67 and 69, with a press,
//! a value and a release of the same pedal on channel 1 admitted after the boundary as a control:
//! channel 1's record equals the base's in every case. The fixture maps CC 64, 66, 67, 69 on channel
//! c to parameters 100, 200, 300, 400 + c, and CC 1, 120, 121, 123 to 800, 500, 600, 700 + c. A
//! record is (absolute frame, code, a, b): code 4 a parameter point (a = parameter, b = value x
//! 1e6), 1 a note-on and 2 a note-off (a = key, b = 0). Within one frame, note events keep the
//! order of the event list and points follow them by parameter (separate queues have no order).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;
use common::fixture_dir;

fn synth(block: usize) -> Box<dyn Plugin> {
    let found = transit_vst3_host::scan_paths(&[fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == "Fixture Events").unwrap().id;
    let mut p = transit_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, block, 2);
    assert!(p.load_state(b"REC"), "record mode");
    let _ = p.save_state();
    p
}

type Rec = (u64, u8, u32, i64);

fn log(p: &mut Box<dyn Plugin>, base: &mut u64) -> Vec<Rec> {
    let state = p.save_state().unwrap();
    let at = state.windows(4).position(|w| w == b"REC1").expect("the record channel");
    let n = u32::from_le_bytes(state[at + 4..at + 8].try_into().unwrap()) as usize;
    let (mut out, mut call) = (Vec::new(), *base);
    for k in 0..n {
        let o = at + 8 + 16 * k;
        let f = |i: usize| f32::from_le_bytes(state[o + 4 * i..o + 4 * i + 4].try_into().unwrap());
        let (code, x, a, b) = (f(0) as u32, f(1) as u64, f(2) as u32, f(3) as i64);
        match code {
            9 => {
                call = *base;
                *base += x;
            }
            4 => out.push((call + x, 4, a % 1000, b)),
            1 | 2 => out.push((call + x, code as u8, a % 1000, 0)),
            _ => {}
        }
    }
    out
}

fn cc(ch: u8, n: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: ch, note_id: PluginEvent::NO_ID, message: Message::Control { cc: n, value } }
}
fn note(on: bool, key: u8) -> PluginEvent {
    let message = if on { Message::NoteOn { key, velocity: 100, id: NoteId::NONE } } else { Message::NoteOff { key, velocity: 0, id: NoteId::NONE } };
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message }
}

/// The fixture's encoding of a 7-bit value: round(value / 127 x 1e6), stored as f32.
fn enc(value: u8) -> i64 {
    (f64::from(value) / 127.0 * 1e6).round() as f32 as i64
}

/// The parameter of pedal `n` on channel 0.
fn par(n: u8) -> u32 {
    match n {
        64 => 100,
        66 => 200,
        67 => 300,
        _ => 400,
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
    /// A call the adapter skips (no frames): what is queued moves to offset 0.
    Skip,
}

/// Plays one 256-frame block per entry (its steps first, in the order listed), the plug-in
/// prepared for calls of at most `part` frames, so a block is that many sub-calls.
fn play(p: &mut Box<dyn Plugin>, blocks: &[Vec<Step>]) -> Vec<Rec> {
    let (mut base, mut out) = (0u64, Vec::new());
    let mut io = vec![vec![0.0f32; 256]; 2];
    for block in blocks {
        for step in block {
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
        out.extend(log(p, &mut base));
    }
    assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    // Notes first in list order, then points by parameter, per frame (a stable sort).
    out.sort_by_key(|r| (r.0, r.1 == 4, if r.1 == 4 { r.2 } else { 0 }));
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

/// A case whose record is the base's.
fn same(name: &'static str, blocks: Vec<Vec<Step>>, main: Vec<Rec>) -> Case {
    Case { name, blocks, want: main.clone(), main }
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

fn channel(recs: &[Rec], param: u32) -> Vec<Rec> {
    recs.iter().copied().filter(|r| r.1 == 4 && r.2 == param).collect()
}

fn run(cases: Vec<Case>, n: u8, fails: &mut Vec<String>) {
    for case in cases {
        let blocks = with_control(case.blocks, n);
        let got = play(&mut synth(256), &blocks);
        let c1 = par(n) + 1;
        expect(fails, channel(&got, c1), channel(&case.main, c1), &format!("CC {n}, {}: channel 1 as on the base", case.name));
        expect(fails, got, case.want, &format!("CC {n}, {}", case.name));
    }
}

fn c(name: &'static str, blocks: Vec<Vec<Step>>, main: Vec<Rec>, want: Vec<Rec>) -> Case {
    Case { name, blocks, main, want }
}

/// The ruling's boundary table: A is a press delivered in block 1; D a down-class value, U an
/// up-class value, R A's release, B a press admitted after the boundary.
fn table(n: u8) -> Vec<Case> {
    let (pa, pa1) = (par(n), par(n) + 1);
    let a = Step::At(0, cc(0, n, 127));
    let at = |o: u32, v: u8| Step::At(o, cc(0, n, v));
    let reset = |o: u32| Step::At(o, cc(0, 121, 0));
    vec![
        c(
            "the panic: a queued down value of A is discarded; A's release at the boundary",
            vec![vec![a], vec![at(100, 80), Step::Panic]],
            vec![
                (0, 4, pa, enc(127)),
                (256, 4, pa, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(80)),
                (512, 4, pa1, enc(0)),
            ],
            vec![(0, 4, pa, enc(127)), (256, 4, pa, enc(0)), (261, 4, pa1, enc(127)), (316, 4, pa1, enc(90)), (512, 4, pa1, enc(0))],
        ),
        c(
            "Stop: A's queued release before B, A's stale up discarded while B is down",
            vec![vec![a], vec![at(192, 0), at(200, 30), Step::Stop, at(24, 127)], vec![at(44, 0)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (280, 4, pa, enc(127)),
                (316, 4, pa1, enc(90)),
                (448, 4, pa, enc(0)),
                (456, 4, pa, enc(30)),
                (556, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (256, 4, pa, enc(0)),
                (261, 4, pa1, enc(127)),
                (280, 4, pa, enc(127)),
                (316, 4, pa1, enc(90)),
                (556, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
        ),
        c(
            "CC 121: A's release moves ahead of it; A's down value after it is discarded",
            vec![vec![a], vec![at(100, 80), at(192, 0), reset(0)]],
            vec![
                (0, 4, pa, enc(127)),
                (256, 4, 600, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(80)),
                (448, 4, pa, enc(0)),
                (512, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (256, 4, pa, enc(0)),
                (257, 4, 600, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "CC 121 after A's release: A's old down value later is discarded",
            vec![vec![a], vec![at(200, 80), at(50, 0), reset(100)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (306, 4, pa, enc(0)),
                (316, 4, pa1, enc(90)),
                (356, 4, 600, enc(0)),
                (456, 4, pa, enc(80)),
                (512, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (306, 4, pa, enc(0)),
                (316, 4, pa1, enc(90)),
                (356, 4, 600, enc(0)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "CC 121 after A's release: A's old up value is discarded while B is down",
            vec![vec![a], vec![at(50, 0), at(200, 30), reset(100), at(150, 127)], vec![at(0, 0)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (306, 4, pa, enc(0)),
                (316, 4, pa1, enc(90)),
                (356, 4, 600, enc(0)),
                (406, 4, pa, enc(127)),
                (456, 4, pa, enc(30)),
                (512, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (306, 4, pa, enc(0)),
                (316, 4, pa1, enc(90)),
                (356, 4, 600, enc(0)),
                (406, 4, pa, enc(127)),
                (512, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
        ),
        same(
            "CC 121 after A's release: A's old up value is handed with no other press",
            vec![vec![a], vec![at(50, 0), at(200, 30), reset(100)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (306, 4, pa, enc(0)),
                (316, 4, pa1, enc(90)),
                (356, 4, 600, enc(0)),
                (456, 4, pa, enc(30)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "CC 121 at A's release frame: A's old down value later is discarded",
            vec![vec![a], vec![at(200, 80), at(100, 0), reset(100)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(0)),
                (357, 4, 600, enc(0)),
                (456, 4, pa, enc(80)),
                (512, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(0)),
                (357, 4, 600, enc(0)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "CC 121 at A's release frame: A's old up value is discarded while B is down",
            vec![vec![a], vec![at(100, 0), at(200, 30), reset(100), at(150, 127)], vec![at(0, 0)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(0)),
                (357, 4, 600, enc(0)),
                (406, 4, pa, enc(127)),
                (456, 4, pa, enc(30)),
                (512, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(0)),
                (357, 4, 600, enc(0)),
                (406, 4, pa, enc(127)),
                (512, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
        ),
        c(
            "A's down value waits past the call behind CC 120 and CC 123 (3b) after A's release; a press then reuses A's freed entry and the panic cancels it: A's value is discarded",
            vec![vec![a], vec![at(255, 100), at(254, 0), Step::At(254, cc(0, 120, 0)), Step::At(254, cc(0, 123, 0))], vec![at(0, 127), Step::Panic]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (510, 4, pa, enc(0)),
                (511, 4, 500, enc(0)),
                (512, 4, pa, enc(100)),
                (512, 4, pa1, enc(0)),
                (512, 4, 700, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (510, 4, pa, enc(0)),
                (511, 4, 500, enc(0)),
                (512, 4, pa1, enc(0)),
                (512, 4, 700, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
        ),
        c(
            "A's down value waits past the call after A's release; a note on channel 2 reuses A's freed entry and starts before it: A's value is still A's, discarded",
            vec![
                vec![a],
                vec![
                    Step::At(254, cc(0, 120, 0)),
                    Step::At(254, cc(0, 123, 0)),
                    Step::At(254, cc(0, 123, 0)),
                    Step::At(254, cc(0, 123, 0)),
                    at(254, 100),
                    at(253, 0),
                ],
                vec![Step::At(
                    0,
                    PluginEvent { channel: 2, note_id: PluginEvent::NO_ID, message: Message::NoteOn { key: 60, velocity: 100, id: NoteId::NONE } },
                )],
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (509, 4, pa, enc(0)),
                (510, 4, 500, enc(0)),
                (511, 4, 700, enc(0)),
                (512, 1, 60, 0),
                (512, 4, 700, enc(0)),
                (513, 4, pa, enc(100)),
                (513, 4, 700, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (509, 4, pa, enc(0)),
                (510, 4, 500, enc(0)),
                (511, 4, 700, enc(0)),
                (512, 1, 60, 0),
                (512, 4, 700, enc(0)),
                (513, 4, 700, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
        ),
        same(
            "values of a press after CC 121 are handed",
            vec![vec![a], vec![reset(100), at(150, 127), at(170, 90), at(200, 0)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(0)),
                (357, 4, 600, enc(0)),
                (406, 4, pa, enc(127)),
                (426, 4, pa, enc(90)),
                (456, 4, pa, enc(0)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        same(
            "a value before CC 121 is handed; the implied release at the controller",
            vec![vec![a], vec![at(50, 80), reset(100)]],
            vec![
                (0, 4, pa, enc(127)),
                (261, 4, pa1, enc(127)),
                (306, 4, pa, enc(80)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(0)),
                (357, 4, 600, enc(0)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        same(
            "the panic: A's down value at offset 0, ahead of the owed release, is discarded",
            vec![vec![a], vec![at(0, 80), Step::Panic]],
            vec![(0, 4, pa, enc(127)), (256, 4, pa, enc(0)), (261, 4, pa1, enc(127)), (316, 4, pa1, enc(90)), (512, 4, pa1, enc(0))],
        ),
        c(
            "an untied up value, the panic, then a press at an earlier frame: the value is discarded",
            vec![vec![], vec![at(200, 30), Step::Panic, at(100, 127)], vec![at(0, 0)]],
            vec![
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (356, 4, pa, enc(127)),
                (456, 4, pa, enc(30)),
                (512, 4, pa, enc(0)),
                (768, 4, pa1, enc(0)),
            ],
            vec![(261, 4, pa1, enc(127)), (316, 4, pa1, enc(90)), (356, 4, pa, enc(127)), (512, 4, pa, enc(0)), (768, 4, pa1, enc(0))],
        ),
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
    let (pa, pa1) = (par(n), par(n) + 1);
    let at = |o: u32, v: u8| Step::At(o, cc(0, n, v));
    let p = |c: u8, o: u32, v: u8| Step::At(o, cc(0, c, v));
    let on = |o: u32, k: u8| Step::At(o, note(true, k));
    let off = |o: u32, k: u8| Step::At(o, note(false, k));
    let three = |boundary: Step| {
        vec![
            vec![p(64, 0, 127), p(66, 1, 127), p(67, 2, 127), on(3, 60)],
            vec![off(100, 60), p(64, 150, 0), p(66, 180, 0), p(67, 192, 0), boundary, Step::Skip],
        ]
    };
    vec![
        same(
            "a note-off and a pedal release, the panic and a skipped call: carried in arrival order as on the base",
            vec![vec![at(0, 127), on(0, 60)], vec![off(100, 60), at(192, 0), Step::Panic, Step::Skip]],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, pa, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        same(
            "a note-off and a pedal release, Stop and a skipped call: carried in arrival order as on the base",
            vec![vec![at(0, 127), on(0, 60)], vec![off(100, 60), at(192, 0), Step::Stop, Step::Skip]],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, pa, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "a note-off and a pedal release at one frame: both settle at the panic, in arrival order",
            vec![vec![at(0, 127), on(0, 60)], vec![off(192, 60), at(192, 0), Step::Panic]],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (256, 2, 60, 0),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (448, 4, pa, enc(0)),
                (512, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, pa, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        same(
            "three pedal releases after a note-off, the panic and a skipped call: carried as on the base",
            three(Step::Panic),
            vec![
                (0, 4, 100, enc(127)),
                (1, 4, 200, enc(127)),
                (2, 4, 300, enc(127)),
                (3, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, 100, enc(0)),
                (258, 4, 200, enc(0)),
                (259, 4, 300, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        same(
            "three pedal releases after a note-off, Stop and a skipped call: carried as on the base",
            three(Step::Stop),
            vec![
                (0, 4, 100, enc(127)),
                (1, 4, 200, enc(127)),
                (2, 4, 300, enc(127)),
                (3, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, 100, enc(0)),
                (258, 4, 200, enc(0)),
                (259, 4, 300, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "a cancelled press's down value after A's release is discarded at the panic (with a skipped call)",
            vec![vec![at(0, 127), on(0, 60)], vec![off(100, 60), at(150, 0), at(160, 127), at(170, 80), Step::Panic, Step::Skip]],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, pa, enc(80)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (256, 2, 60, 0),
                (257, 4, pa, enc(0)),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
        c(
            "three notes: their offs and the pedal release settle at the panic in arrival order; a cancelled press's value is discarded",
            vec![
                vec![at(0, 127), on(0, 60), on(0, 62), on(0, 64)],
                vec![off(100, 62), off(150, 64), at(160, 0), at(170, 127), at(180, 80), off(200, 60), Step::Panic],
            ],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (1, 1, 62, 0),
                (1, 1, 64, 0),
                (256, 2, 62, 0),
                (256, 2, 64, 0),
                (256, 2, 60, 0),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (416, 4, pa, enc(0)),
                (436, 4, pa, enc(80)),
                (512, 4, pa1, enc(0)),
            ],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (1, 1, 62, 0),
                (1, 1, 64, 0),
                (256, 2, 62, 0),
                (256, 2, 64, 0),
                (257, 4, pa, enc(0)),
                (258, 2, 60, 0),
                (261, 4, pa1, enc(127)),
                (316, 4, pa1, enc(90)),
                (512, 4, pa1, enc(0)),
            ],
        ),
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
    let pa = par(n);
    let o2 = if n == 66 { 64 } else { 66 };
    let po = par(o2);
    let at = |o: u32, v: u8| Step::At(o, cc(0, n, v));
    let q = |o: u32, v: u8| Step::At(o, cc(0, o2, v));
    let other = |o: u32, c: u8| Step::At(o, cc(0, c, 0));
    vec![
        same(
            "press, values, release and an up value in one block",
            vec![vec![at(0, 127), at(10, 90), at(20, 100), at(30, 0), at(40, 20)]],
            vec![(0, 4, pa, enc(127)), (10, 4, pa, enc(90)), (20, 4, pa, enc(100)), (30, 4, pa, enc(0)), (40, 4, pa, enc(20))],
        ),
        same(
            "values admitted before the release, batched after it",
            vec![vec![at(0, 127)], vec![at(10, 90), at(20, 100), at(30, 0)]],
            vec![(0, 4, pa, enc(127)), (266, 4, pa, enc(90)), (276, 4, pa, enc(100)), (286, 4, pa, enc(0))],
        ),
        same(
            "values just before, at and after the start",
            vec![vec![at(9, 30), at(10, 127), at(10, 90), at(11, 95), at(20, 0)]],
            vec![(9, 4, pa, enc(30)), (10, 4, pa, enc(90)), (11, 4, pa, enc(95)), (20, 4, pa, enc(0))],
        ),
        same(
            "a down value first at the start frame (it is the press)",
            vec![vec![at(10, 100), at(10, 127), at(20, 0)]],
            vec![(10, 4, pa, enc(127)), (20, 4, pa, enc(0))],
        ),
        same(
            "values just before, at and after the release",
            vec![vec![at(0, 127)], vec![at(29, 90), at(30, 95), at(30, 0), at(30, 20), at(31, 10)]],
            vec![(0, 4, pa, enc(127)), (285, 4, pa, enc(90)), (286, 4, pa, enc(20)), (287, 4, pa, enc(10))],
        ),
        same(
            "values around another controller's frame, both arrival orders",
            vec![
                vec![at(0, 127), Step::At(0, note(true, 60))],
                vec![at(49, 90), other(50, 1), at(50, 95), other(50, 123), at(50, 100), at(51, 110), at(60, 0)],
            ],
            vec![
                (0, 4, pa, enc(127)),
                (1, 1, 60, 0),
                (305, 4, pa, enc(90)),
                (306, 2, 60, 0),
                (306, 4, pa, enc(95)),
                (306, 4, 800, enc(0)),
                (307, 4, pa, enc(110)),
                (307, 4, 700, enc(0)),
                (316, 4, pa, enc(0)),
            ],
        ),
        same(
            "a value through a skipped call",
            vec![vec![at(0, 127)], vec![at(0, 90), Step::Skip], vec![at(5, 100), at(20, 0)]],
            vec![(0, 4, pa, enc(127)), (256, 4, pa, enc(90)), (517, 4, pa, enc(100)), (532, 4, pa, enc(0))],
        ),
        same(
            "two pedals' presses waiting at the block's end with a value",
            vec![vec![at(255, 127), q(255, 127), q(255, 90)], vec![q(10, 0), at(20, 0)]],
            vec![(255, 4, pa, enc(127)), (256, 4, po, enc(90)), (266, 4, po, enc(0)), (276, 4, pa, enc(0))],
        ),
        same(
            "press cycles with their values",
            vec![vec![at(0, 127), at(5, 90), at(10, 0), at(20, 127), at(25, 100), at(30, 0), at(35, 5)]],
            vec![
                (0, 4, pa, enc(127)),
                (5, 4, pa, enc(90)),
                (10, 4, pa, enc(0)),
                (20, 4, pa, enc(127)),
                (25, 4, pa, enc(100)),
                (30, 4, pa, enc(0)),
                (35, 4, pa, enc(5)),
            ],
        ),
        same(
            "two pedals interleaved",
            vec![vec![at(0, 127), q(1, 127), at(10, 90), q(11, 100), at(20, 0), q(21, 80), q(30, 0)]],
            vec![
                (0, 4, pa, enc(127)),
                (1, 4, po, enc(127)),
                (10, 4, pa, enc(90)),
                (11, 4, po, enc(100)),
                (20, 4, pa, enc(0)),
                (21, 4, po, enc(80)),
                (30, 4, po, enc(0)),
            ],
        ),
        same("untied up values only", vec![vec![at(5, 10), at(6, 20)]], vec![(5, 4, pa, enc(10)), (6, 4, pa, enc(20))]),
        same(
            "two values at one frame (one point per parameter and offset)",
            vec![vec![at(0, 127), at(10, 90), at(10, 100), at(20, 0)]],
            vec![(0, 4, pa, enc(127)), (10, 4, pa, enc(100)), (20, 4, pa, enc(0))],
        ),
    ]
}

/// The sub-calls a block is processed in: the whole block, seven frames, one frame.
const PARTS: [usize; 3] = [256, 7, 1];

#[test]
fn ordinary_playing_reaches_the_plug_in_exactly_as_on_the_base_in_every_partition() {
    let mut fails = Vec::new();
    for n in KINDS {
        for part in PARTS {
            for case in ordinary(n) {
                let got = play(&mut synth(part), &case.blocks);
                expect(&mut fails, got, case.main, &format!("CC {n}, sub-calls of {part}, {}", case.name));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
