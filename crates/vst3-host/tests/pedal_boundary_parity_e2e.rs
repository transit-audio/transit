//! ADR 0059 R1-h through the VST3 adapter: pedals at CC 121, the panic and Stop. These cases
//! pinned the base's pedal records while pedal releases were not reconciled at these boundaries;
//! each case's `main` record was taken at the base commit 2e60c3a3 with the same sequence and still
//! shows the base's known pedal defects (a stale pedal-up lifting a later press; a queued value
//! pressing an ended pedal again). Now pedal releases move at CC 121 and settle at the panic and
//! Stop, and queued pedal value changes are validated at delivery (ADR 0059, Decision 1): `want` is
//! the record delivered now, and `why` says what changed (`want` is empty where the record is
//! still the base's, and the test then asserts the base's record).
//!
//! The fixture maps CC 64, 66, 67, 69 on channel 0 to parameters 100, 200, 300, 400 and CC 121 to
//! 600; only parameter points are compared.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;
use common::fixture_dir;

fn synth() -> Box<dyn Plugin> {
    let found = transit_vst3_host::scan_paths(&[fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == "Fixture Events").unwrap().id;
    let mut p = transit_vst3_host::create(&id).unwrap();
    p.prepare(48_000.0, 256, 2);
    assert!(p.load_state(b"REC"), "record mode");
    let _ = p.save_state();
    p
}

/// A parameter point at its absolute frame: (frame, parameter id, value x 1e6).
type Point = (u64, u32, i64);

fn log(p: &mut Box<dyn Plugin>, base: &mut u64) -> Vec<Point> {
    let state = p.save_state().unwrap();
    let at = state.windows(4).position(|w| w == b"REC1").expect("the record channel");
    let n = u32::from_le_bytes(state[at + 4..at + 8].try_into().unwrap()) as usize;
    let (mut out, mut call) = (Vec::new(), *base);
    for k in 0..n {
        let o = at + 8 + 16 * k;
        let f = |i: usize| f32::from_le_bytes(state[o + 4 * i..o + 4 * i + 4].try_into().unwrap());
        let (code, x, a, b) = (f(0) as u32, f(1) as u64, f(2) as u32, f(3) as i64);
        if code == 9 {
            call = *base;
            *base += x;
        } else if code == 4 {
            out.push((call + x, a % 1000, b));
        }
    }
    out
}

fn cc(n: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message: Message::Control { cc: n, value } }
}
fn note(on: bool, key: u8) -> PluginEvent {
    let message = if on { Message::NoteOn { key, velocity: 100, id: NoteId::NONE } } else { Message::NoteOff { key, velocity: 0, id: NoteId::NONE } };
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message }
}

/// The fixture's encoding of a 7-bit value: round(value / 127 x 1e6), stored as f32.
fn enc(value: u8) -> i64 {
    (f64::from(value) / 127.0 * 1e6).round() as f32 as i64
}

#[derive(Clone, Copy)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
    /// A call the adapter skips (no frames): what is queued moves to offset 0.
    Skip,
}

/// Plays one 256-frame block per entry on `p`: every point, sorted by frame and parameter.
fn play(p: &mut Box<dyn Plugin>, blocks: &[Vec<Step>]) -> Vec<Point> {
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
    out.sort_by_key(|x| (x.0, x.1));
    out
}

fn expect<T: PartialEq + std::fmt::Debug>(fails: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        fails.push(format!("{what}\n   got: {got:?}\n  want: {want:?}"));
    }
}

const KINDS: [(u8, u32); 4] = [(64, 100), (66, 200), (67, 300), (69, 400)];

/// One case: its blocks (a press delivered in block 1, the sequence after it) and what the base
/// delivered.
struct Case {
    name: &'static str,
    blocks: Vec<Vec<Step>>,
    main: Vec<Point>,
    want: Vec<Point>,
    why: &'static str,
}

fn cases(n: u8, pa: u32) -> Vec<Case> {
    let press = Step::At(0, cc(n, 127));
    let p0 = (0, pa, 1_000_000);
    // The other pedal of the two-pedal cases.
    let m = if n == 66 { 64 } else { 66 };
    let pm = if n == 66 { 100 } else { 200 };
    vec![
        Case {
            name: "CC 121 with a down-class value between it and the queued release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, 600, 0), (356, pa, enc(80)), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (257, 600, 0)],
            why: "A's release moves to CC 121's frame ahead of it; the down value after it is outside A's interval and discarded",
        },
        Case {
            name: "the panic with a down-class value between it and the queued release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::Panic]],
            main: vec![p0, (356, pa, enc(80)), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0)],
            why: "the panic settles A's release at the boundary and revokes A's values: the down value is discarded",
        },
        Case {
            name: "CC 121 with an up-class value 30 under the queued up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, 600, 0), (356, pa, enc(30)), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (257, 600, 0), (356, pa, enc(30))],
            why: "A's release moves ahead of CC 121; the up value 30 is handed, no other press being active",
        },
        Case {
            name: "the panic with an up-class value 30 under the queued up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Panic]],
            main: vec![p0, (356, pa, enc(30)), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (356, pa, enc(30))],
            why: "A's release settles at the boundary; the up value 30 is handed, no other press being active",
        },
        Case {
            name: "Stop with an up-class value 30 under the queued up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Stop]],
            main: vec![p0, (356, pa, enc(30)), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (356, pa, enc(30))],
            why: "A's release settles at the boundary; the up value 30 survives the reset and is handed, no other press being active",
        },
        Case {
            name: "a value after the release frame",
            blocks: vec![vec![press], vec![Step::At(220, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, 600, 0), (448, pa, 0), (476, pa, enc(80))],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (257, 600, 0)],
            why: "A's release moves ahead of CC 121; A's down value later is outside its interval and discarded",
        },
        Case {
            name: "a new press before the queued release with its value and up",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::At(150, cc(n, 127)), Step::At(160, cc(n, 90)), Step::At(170, cc(n, 0)), Step::At(0, cc(121, 0))],
            ],
            main: vec![p0, (256, 600, 0), (406, pa, 1_000_000), (416, pa, enc(90)), (426, pa, 0), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (257, 600, 0), (406, pa, 1_000_000), (416, pa, enc(90)), (426, pa, 0)],
            why: "A's release moves ahead of CC 121; B starts after the controller, so it is not ended, and its value and release are handed; no stale up at 448",
        },
        Case {
            name: "a value before CC 121",
            blocks: vec![vec![press], vec![Step::At(50, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(100, cc(121, 0))]],
            main: vec![p0, (306, pa, enc(80)), (356, 600, 0), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (306, pa, enc(80)), (356, pa, 0), (357, 600, 0)],
            why: "A's release moves ahead of CC 121; A's value before it is inside A's interval and handed",
        },
        Case {
            name: "CC 121, a queued up, a new press with a note under it, its own up next block",
            blocks: vec![
                vec![press],
                vec![
                    Step::At(192, cc(n, 0)),
                    Step::At(0, cc(121, 0)),
                    Step::At(24, cc(n, 127)),
                    Step::At(30, note(true, 60)),
                    Step::At(40, note(false, 60)),
                ],
                vec![Step::At(44, cc(n, 0))],
            ],
            main: vec![(0, pa, 1_000_000), (256, 600, 0), (280, pa, 1_000_000), (448, pa, 0), (556, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (257, 600, 0), (280, pa, 1_000_000), (556, pa, 0)],
            why: "A's release moves ahead of CC 121, so it no longer lifts B at 448",
        },
        Case {
            name: "the panic, a queued up, a new press with a note under it, its own up next block",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::Panic, Step::At(24, cc(n, 127)), Step::At(30, note(true, 60)), Step::At(40, note(false, 60))],
                vec![Step::At(44, cc(n, 0))],
            ],
            main: vec![(0, pa, 1_000_000), (280, pa, 1_000_000), (448, pa, 0), (556, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (280, pa, 1_000_000), (556, pa, 0)],
            why: "the panic settles A's release at the boundary, so it no longer lifts B at 448",
        },
        Case {
            name: "Stop, a queued up, a new press with a note under it, its own up next block",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::Stop, Step::At(24, cc(n, 127)), Step::At(30, note(true, 60)), Step::At(40, note(false, 60))],
                vec![Step::At(44, cc(n, 0))],
            ],
            main: vec![(0, pa, 1_000_000), (280, pa, 1_000_000), (448, pa, 0), (556, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, 0), (280, pa, 1_000_000), (556, pa, 0)],
            why: "Stop settles A's release at the boundary, so it no longer lifts B at 448",
        },
        Case {
            name: "a queued pedal-up of value 30, then CC 121",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 30)), Step::At(0, cc(121, 0))]],
            main: vec![(0, pa, 1_000_000), (256, 600, 0), (448, pa, enc(30))],
            want: vec![(0, pa, 1_000_000), (256, pa, enc(30)), (257, 600, 0)],
            why: "A's release (value 30, payload kept) moves ahead of CC 121",
        },
        Case {
            name: "two pedals' queued ups and CC 121, then new presses",
            blocks: vec![
                vec![press, Step::At(0, cc(m, 127))],
                vec![Step::At(192, cc(m, 0)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0)), Step::At(24, cc(n, 127)), Step::At(24, cc(m, 127))],
            ],
            main: vec![(0, pa, 1_000_000), (1, pm, 1_000_000), (256, 600, 0), (280, pa, 1_000_000), (281, pm, 1_000_000), (448, pm, 0), (449, pa, 0)],
            want: vec![(0, pa, 1_000_000), (1, pm, 1_000_000), (256, pm, 0), (257, pa, 0), (258, 600, 0), (280, pa, 1_000_000), (281, pm, 1_000_000)],
            why: "both releases move ahead of CC 121, in arrival order, so neither lifts the new presses",
        },
        Case {
            name: "CC 121 at the block's end with another pedal open",
            blocks: vec![
                vec![press, Step::At(0, cc(m, 127))],
                vec![Step::At(255, cc(n, 0)), Step::At(254, cc(121, 0))],
                vec![Step::At(10, cc(n, 127))],
            ],
            main: vec![(0, pa, 1_000_000), (1, pm, 1_000_000), (510, pm, 0), (511, 600, 0), (512, pa, 0), (522, pa, 1_000_000)],
            want: vec![(0, pa, 1_000_000), (1, pm, 1_000_000), (510, pa, 0), (511, pm, 0), (512, 600, 0), (522, pa, 1_000_000)],
            why: "the queued release moves to CC 121's frame, ahead of the release CC 121 implies for the open pedal (arrival order) and of the controller",
        },
        Case {
            name: "owned up 30 at 100, ordinary up 0 at 192, the panic and a skipped call",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Panic, Step::Skip]],
            main: vec![(0, pa, 1_000_000), (256, pa, 0)],
            want: vec![],
            why: "as on the base: the moved release keeps its arrival number, so the carry orders it before the up value",
        },
        Case {
            name: "owned up 30 at 100, ordinary up 0 at 192, Stop and a skipped call",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Stop, Step::Skip]],
            main: vec![(0, pa, 1_000_000), (256, pa, 0)],
            want: vec![],
            why: "as on the base: the moved release keeps its arrival number, so the carry orders it before the up value",
        },
        Case {
            name: "owned up 30 and ordinary up 0 at one frame, then the panic",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Panic]],
            main: vec![(0, pa, 1_000_000), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, enc(30)), (448, pa, 0)],
            why: "A's release (30) settles at the boundary; the up value 0 at 192 is handed, no other press being active",
        },
        Case {
            name: "owned up 30 and ordinary up 0 at one frame, then Stop",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Stop]],
            main: vec![(0, pa, 1_000_000), (448, pa, 0)],
            want: vec![(0, pa, 1_000_000), (256, pa, enc(30)), (448, pa, 0)],
            why: "A's release (30) settles at the boundary; the up value 0 at 192 survives the reset and is handed, no other press being active",
        },
    ]
}

#[test]
fn pedals_at_cc_121_the_panic_and_stop_against_the_base_records() {
    let mut fails = Vec::new();
    for (n, pa) in KINDS {
        for case in cases(n, pa) {
            let got = play(&mut synth(), &case.blocks);
            let what = format!("CC {n}, {} ({})", case.name, case.why);
            if case.want.is_empty() {
                expect(&mut fails, got, case.main, &what);
            } else {
                expect(&mut fails, case.want != case.main, true, &format!("{what}: differs from the base"));
                expect(&mut fails, got, case.want, &what);
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
