//! ADR 0059 R1-h through the CLAP adapter: pedals at CC 121, the panic and Stop. These cases
//! pinned the base's pedal records while pedal releases were not reconciled at these boundaries;
//! each case's `main` record was taken at the base commit 2e60c3a3 with the same sequence and still
//! shows the base's known pedal defects (a stale pedal-up lifting a later press; a queued value
//! pressing an ended pedal again). Now pedal releases move at CC 121 and settle at the panic and
//! Stop, and queued pedal value changes are validated at delivery (ADR 0059, Decision 1): `want` is
//! the record delivered now, and `why` says what changed (`want` is empty where the record is
//! still the base's, and the test then asserts the base's record).
//!
//! Controllers reach the plug-in as MIDI on its note port; only the MIDI events are compared.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, NoteId, PluginEvent};

mod common;

fn plugin() -> Box<dyn Plugin> {
    common::events_fixture_dir();
    let mut p = transit_clap_host::create("clap:org.soundcraft.test.events").unwrap();
    p.prepare(48_000.0, 256, 2);
    assert!(p.load_state(b"CMD:log-start"), "the record channel");
    let _ = p.save_state();
    p
}

/// A MIDI event at its absolute frame: (frame, the three bytes).
type Midi = (u64, i64);

fn log(p: &mut Box<dyn Plugin>, at: u64) -> Vec<Midi> {
    let state = p.save_state().unwrap();
    String::from_utf8_lossy(state.get(16..).unwrap_or(&[]))
        .lines()
        .filter_map(|l| l.strip_prefix("REC "))
        .filter_map(|l| {
            let f: Vec<i64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
            (f[1] == 5).then(|| (at + f[0] as u64, f[2]))
        })
        .collect()
}

fn cc(n: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message: Message::Control { cc: n, value } }
}
fn note(on: bool, key: u8) -> PluginEvent {
    let message = if on { Message::NoteOn { key, velocity: 100, id: NoteId::NONE } } else { Message::NoteOff { key, velocity: 0, id: NoteId::NONE } };
    PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message }
}

fn midi(n: u8, v: u8) -> i64 {
    0xB0 << 16 | i64::from(n) << 8 | i64::from(v)
}

#[derive(Clone, Copy)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
    /// A call the adapter skips (no frames): what is queued moves to offset 0.
    Skip,
}

fn play(p: &mut Box<dyn Plugin>, blocks: &[Vec<Step>]) -> Vec<Midi> {
    let mut out = Vec::new();
    let mut io = vec![vec![0.0f32; 256]; 2];
    for (k, block) in blocks.iter().enumerate() {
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
        out.extend(log(p, 256 * k as u64));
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

/// One case: its blocks (a press delivered in block 1, the sequence after it) and what the base
/// delivered.
struct Case {
    name: &'static str,
    blocks: Vec<Vec<Step>>,
    main: Vec<Midi>,
    want: Vec<Midi>,
    why: &'static str,
}

fn cases(n: u8) -> Vec<Case> {
    let press = Step::At(0, cc(n, 127));
    let (p0, reset) = ((0, midi(n, 127)), midi(121, 0));
    // The other pedal of the two-pedal cases.
    let m = if n == 66 { 64 } else { 66 };
    vec![
        Case {
            name: "CC 121 with a down-class value between it and the queued release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, reset), (356, midi(n, 80)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (256, reset)],
            why: "A's release moves to CC 121's frame ahead of it; the down value after it is outside A's interval and discarded",
        },
        Case {
            name: "the panic with a down-class value between it and the queued release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::Panic]],
            main: vec![p0, (356, midi(n, 80)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0))],
            why: "the panic settles A's release at the boundary and revokes A's values: the down value is discarded",
        },
        Case {
            name: "CC 121 with an up-class value 30 under the queued up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, reset), (356, midi(n, 30)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (256, reset), (356, midi(n, 30))],
            why: "A's release moves ahead of CC 121; the up value 30 is handed, no other press being active",
        },
        Case {
            name: "the panic with an up-class value 30 under the queued up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Panic]],
            main: vec![p0, (356, midi(n, 30)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (356, midi(n, 30))],
            why: "A's release settles at the boundary; the up value 30 is handed, no other press being active",
        },
        Case {
            name: "Stop with an up-class value 30 under the queued up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Stop]],
            main: vec![p0, (356, midi(n, 30)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (356, midi(n, 30))],
            why: "A's release settles at the boundary; the up value 30 survives the reset and is handed, no other press being active",
        },
        Case {
            name: "a value after the release frame",
            blocks: vec![vec![press], vec![Step::At(220, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, reset), (448, midi(n, 0)), (476, midi(n, 80))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (256, reset)],
            why: "A's release moves ahead of CC 121; A's down value later is outside its interval and discarded",
        },
        Case {
            name: "a new press before the queued release with its value and up",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::At(150, cc(n, 127)), Step::At(160, cc(n, 90)), Step::At(170, cc(n, 0)), Step::At(0, cc(121, 0))],
            ],
            main: vec![p0, (256, reset), (406, midi(n, 127)), (416, midi(n, 90)), (426, midi(n, 0)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (256, reset), (406, midi(n, 127)), (416, midi(n, 90)), (426, midi(n, 0))],
            why: "A's release moves ahead of CC 121; B starts after the controller, so it is not ended, and its value and release are handed; no stale up at 448",
        },
        Case {
            name: "a value before CC 121",
            blocks: vec![vec![press], vec![Step::At(50, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(100, cc(121, 0))]],
            main: vec![p0, (306, midi(n, 80)), (356, reset), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (306, midi(n, 80)), (356, midi(n, 0)), (356, reset)],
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
            main: vec![(0, midi(n, 127)), (256, reset), (280, midi(n, 127)), (448, midi(n, 0)), (556, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (256, reset), (280, midi(n, 127)), (556, midi(n, 0))],
            why: "A's release moves ahead of CC 121, so it no longer lifts B at 448",
        },
        Case {
            name: "the panic, a queued up, a new press with a note under it, its own up next block",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::Panic, Step::At(24, cc(n, 127)), Step::At(30, note(true, 60)), Step::At(40, note(false, 60))],
                vec![Step::At(44, cc(n, 0))],
            ],
            main: vec![(0, midi(n, 127)), (280, midi(n, 127)), (448, midi(n, 0)), (556, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (280, midi(n, 127)), (556, midi(n, 0))],
            why: "the panic settles A's release at the boundary, so it no longer lifts B at 448",
        },
        Case {
            name: "Stop, a queued up, a new press with a note under it, its own up next block",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::Stop, Step::At(24, cc(n, 127)), Step::At(30, note(true, 60)), Step::At(40, note(false, 60))],
                vec![Step::At(44, cc(n, 0))],
            ],
            main: vec![(0, midi(n, 127)), (280, midi(n, 127)), (448, midi(n, 0)), (556, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 0)), (280, midi(n, 127)), (556, midi(n, 0))],
            why: "Stop settles A's release at the boundary, so it no longer lifts B at 448",
        },
        Case {
            name: "a queued pedal-up of value 30, then CC 121",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 30)), Step::At(0, cc(121, 0))]],
            main: vec![(0, midi(n, 127)), (256, reset), (448, midi(n, 30))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 30)), (256, reset)],
            why: "A's release (value 30, payload kept) moves ahead of CC 121",
        },
        Case {
            name: "two pedals' queued ups and CC 121, then new presses",
            blocks: vec![
                vec![press, Step::At(0, cc(m, 127))],
                vec![Step::At(192, cc(m, 0)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0)), Step::At(24, cc(n, 127)), Step::At(24, cc(m, 127))],
            ],
            main: vec![
                (0, midi(n, 127)),
                (0, midi(m, 127)),
                (256, reset),
                (280, midi(n, 127)),
                (280, midi(m, 127)),
                (448, midi(m, 0)),
                (448, midi(n, 0)),
            ],
            want: vec![
                (0, midi(n, 127)),
                (0, midi(m, 127)),
                (256, midi(m, 0)),
                (256, midi(n, 0)),
                (256, reset),
                (280, midi(n, 127)),
                (280, midi(m, 127)),
            ],
            why: "both releases move ahead of CC 121, in arrival order, so neither lifts the new presses",
        },
        Case {
            name: "CC 121 at the block's end with another pedal open",
            blocks: vec![
                vec![press, Step::At(0, cc(m, 127))],
                vec![Step::At(255, cc(n, 0)), Step::At(254, cc(121, 0))],
                vec![Step::At(10, cc(n, 127))],
            ],
            main: vec![(0, midi(n, 127)), (0, midi(m, 127)), (510, midi(m, 0)), (510, reset), (511, midi(n, 0)), (522, midi(n, 127))],
            want: vec![(0, midi(n, 127)), (0, midi(m, 127)), (510, midi(n, 0)), (510, midi(m, 0)), (510, reset), (522, midi(n, 127))],
            why: "the queued release moves to CC 121's frame, ahead of the release CC 121 implies for the open pedal (arrival order) and of the controller",
        },
        Case {
            name: "owned up 30 at 100, ordinary up 0 at 192, the panic and a skipped call",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Panic, Step::Skip]],
            main: vec![(0, midi(n, 127)), (256, midi(n, 30)), (256, midi(n, 0))],
            want: vec![],
            why: "as on the base: the moved release keeps its arrival number, so the carry orders it before the up value",
        },
        Case {
            name: "owned up 30 at 100, ordinary up 0 at 192, Stop and a skipped call",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Stop, Step::Skip]],
            main: vec![(0, midi(n, 127)), (256, midi(n, 30)), (256, midi(n, 0))],
            want: vec![],
            why: "as on the base: the moved release keeps its arrival number, so the carry orders it before the up value",
        },
        Case {
            name: "owned up 30 and ordinary up 0 at one frame, then the panic",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Panic]],
            main: vec![(0, midi(n, 127)), (448, midi(n, 30)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 30)), (448, midi(n, 0))],
            why: "A's release (30) settles at the boundary; the up value 0 at 192 is handed, no other press being active",
        },
        Case {
            name: "owned up 30 and ordinary up 0 at one frame, then Stop",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 30)), Step::At(192, cc(n, 0)), Step::Stop]],
            main: vec![(0, midi(n, 127)), (448, midi(n, 30)), (448, midi(n, 0))],
            want: vec![(0, midi(n, 127)), (256, midi(n, 30)), (448, midi(n, 0))],
            why: "A's release (30) settles at the boundary; the up value 0 at 192 survives the reset and is handed, no other press being active",
        },
    ]
}

#[test]
fn pedals_at_cc_121_the_panic_and_stop_against_the_base_records() {
    let mut fails = Vec::new();
    for n in KINDS {
        for case in cases(n) {
            let got = play(&mut plugin(), &case.blocks);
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
