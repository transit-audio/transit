//! ADR 0059 R1-h through the VST3 adapter: when a boundary (CC 121, the panic, Stop) moves an
//! owned pedal release from its frame F to the boundary's frame B, the queued ordinary value
//! changes of that pedal in (B, F] belonged to the state the release ends: they are cancelled with
//! the move (up to the first queued press of that pedal after B), so the plug-in's final pedal
//! state and value are no worse than before the move, when the release at F followed and repaired
//! them. Values after F, values at or before B, and a later press's values are untouched.
//!
//! Each case states main's record (taken at the base commit 2e60c3a3 with the same sequence) as
//! its documented baseline and checks that the final pedal value here equals main's. The fixture
//! maps CC 64, 66, 67, 69 on channel 0 to parameters 100, 200, 300, 400 and CC 121 to 600.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, PluginEvent};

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

/// The fixture's encoding of a 7-bit value: round(value / 127 x 1e6), stored as f32.
fn enc(value: u8) -> i64 {
    (f64::from(value) / 127.0 * 1e6).round() as f32 as i64
}

#[derive(Clone, Copy)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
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
            }
        }
        p.process(&mut io, 256);
        out.extend(log(p, &mut base));
    }
    assert_eq!(transit_vst3_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    out.sort_by_key(|x| (x.0, x.1));
    out
}

/// The pedal's last value after `points` (CC 121 resets it to 0), x 1e6.
fn last(points: &[Point], pa: u32) -> i64 {
    let mut v = 0;
    for &(_, a, b) in points {
        if a == pa {
            v = b;
        } else if a == 600 {
            v = 0;
        }
    }
    v
}

fn allowance_full(p: &mut Box<dyn Plugin>) -> bool {
    let all = (0..1024).all(|_| p.event(0, &PluginEvent { channel: 5, note_id: PluginEvent::NO_ID, message: Message::Control { cc: 1, value: 1 } }));
    all && !p.event(0, &PluginEvent { channel: 5, note_id: PluginEvent::NO_ID, message: Message::Control { cc: 1, value: 1 } })
}

fn expect<T: PartialEq + std::fmt::Debug>(fails: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        fails.push(format!("{what}\n   got: {got:?}\n  want: {want:?}"));
    }
}

const KINDS: [(u8, u32); 4] = [(64, 100), (66, 200), (67, 300), (69, 400)];

/// One case: its blocks (a press delivered in block 1, the sequence in block 2), what main
/// delivered, and what this branch must deliver.
struct Case {
    name: &'static str,
    blocks: Vec<Vec<Step>>,
    main: Vec<Point>,
    want: Vec<Point>,
}

fn cases(n: u8, pa: u32) -> Vec<Case> {
    let press = Step::At(0, cc(n, 127));
    let p0 = (0, pa, 1_000_000);
    vec![
        Case {
            name: "CC 121 with a down-class value between it and the moved release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, 600, 0), (356, pa, enc(80)), (448, pa, 0)],
            want: vec![p0, (256, pa, 0), (257, 600, 0)],
        },
        Case {
            name: "the panic with a down-class value between it and the moved release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::Panic]],
            main: vec![p0, (356, pa, enc(80)), (448, pa, 0)],
            want: vec![p0, (256, pa, 0)],
        },
        Case {
            name: "CC 121 with an up-class value 30 under the moved up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, 600, 0), (356, pa, enc(30)), (448, pa, 0)],
            want: vec![p0, (256, pa, 0), (257, 600, 0)],
        },
        Case {
            name: "the panic with an up-class value 30 under the moved up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Panic]],
            main: vec![p0, (356, pa, enc(30)), (448, pa, 0)],
            want: vec![p0, (256, pa, 0)],
        },
        Case {
            name: "Stop with an up-class value 30 under the moved up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Stop]],
            main: vec![p0, (356, pa, enc(30)), (448, pa, 0)],
            want: vec![p0, (256, pa, 0)],
        },
        Case {
            name: "a value after the old release frame (inherited: ends as on main)",
            blocks: vec![vec![press], vec![Step::At(220, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, 600, 0), (448, pa, 0), (476, pa, enc(80))],
            want: vec![p0, (256, pa, 0), (257, 600, 0), (476, pa, enc(80))],
        },
        Case {
            name: "a new press inside (B, F) with its value and up (kept)",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::At(150, cc(n, 127)), Step::At(160, cc(n, 90)), Step::At(170, cc(n, 0)), Step::At(0, cc(121, 0))],
            ],
            main: vec![p0, (256, 600, 0), (406, pa, 1_000_000), (416, pa, enc(90)), (426, pa, 0), (448, pa, 0)],
            want: vec![p0, (256, pa, 0), (257, 600, 0), (406, pa, 1_000_000), (416, pa, enc(90)), (426, pa, 0)],
        },
        Case {
            name: "a value at or before B (kept)",
            blocks: vec![vec![press], vec![Step::At(50, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(100, cc(121, 0))]],
            main: vec![p0, (306, pa, enc(80)), (356, 600, 0), (448, pa, 0)],
            want: vec![p0, (306, pa, enc(80)), (356, pa, 0), (357, 600, 0)],
        },
    ]
}

#[test]
fn a_moved_pedal_release_takes_the_values_it_used_to_follow_and_ends_no_worse_than_main() {
    let mut fails = Vec::new();
    for (n, pa) in KINDS {
        for case in cases(n, pa) {
            let mut p = synth();
            let got = play(&mut p, &case.blocks);
            expect(&mut fails, last(&got, pa), last(&case.main, pa), &format!("CC {n}, {}: final pedal value as on main", case.name));
            expect(&mut fails, got, case.want, &format!("CC {n}, {}: the record", case.name));
            expect(&mut fails, allowance_full(&mut p), true, &format!("CC {n}, {}: the ordinary allowance is full again", case.name));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
