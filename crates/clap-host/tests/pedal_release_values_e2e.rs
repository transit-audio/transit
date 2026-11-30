//! ADR 0059 R1-h through the CLAP adapter: when a boundary (CC 121, the panic, Stop) moves an
//! owned pedal release from its frame F to the boundary's frame B, the queued ordinary value
//! changes of that pedal in (B, F] belonged to the state the release ends: they are cancelled with
//! the move (up to the first queued press of that pedal after B), so the plug-in's final pedal
//! state and value are no worse than before the move, when the release at F followed and repaired
//! them. Values after F, values at or before B, and a later press's values are untouched.
//!
//! Each case states main's record (taken at the base commit 2e60c3a3 with the same sequence) as
//! its documented baseline and checks that the final pedal value here equals main's. Controllers
//! reach the plug-in as MIDI on its note port.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use transit_dsp::Plugin;
use transit_dsp::event::{Message, PluginEvent};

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

fn midi(n: u8, v: u8) -> i64 {
    0xB0 << 16 | i64::from(n) << 8 | i64::from(v)
}

#[derive(Clone, Copy)]
enum Step {
    At(u32, PluginEvent),
    Panic,
    Stop,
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
            }
        }
        p.process(&mut io, 256);
        out.extend(log(p, 256 * k as u64));
    }
    assert_eq!(transit_clap_host::UNTRANSLATED.load(std::sync::atomic::Ordering::Relaxed), 0);
    out
}

/// Pedal `n`'s last value after `events` (CC 121 resets it to 0).
fn last(events: &[Midi], n: u8) -> i64 {
    let mut v = 0;
    for &(_, a) in events {
        let (c, val) = ((a >> 8) & 0x7F, a & 0x7F);
        if c == i64::from(n) {
            v = val;
        } else if c == 121 {
            v = 0;
        }
    }
    v
}

fn allowance_full(p: &mut Box<dyn Plugin>) -> bool {
    let one = PluginEvent { channel: 5, note_id: PluginEvent::NO_ID, message: Message::Control { cc: 1, value: 1 } };
    let all = (0..1024).all(|_| p.event(0, &one));
    all && !p.event(0, &one)
}

fn expect<T: PartialEq + std::fmt::Debug>(fails: &mut Vec<String>, got: T, want: T, what: &str) {
    if got != want {
        fails.push(format!("{what}\n   got: {got:?}\n  want: {want:?}"));
    }
}

const KINDS: [u8; 4] = [64, 66, 67, 69];

/// One case: its blocks (a press delivered in block 1, the sequence in block 2), what main
/// delivered, and what this branch must deliver.
struct Case {
    name: &'static str,
    blocks: Vec<Vec<Step>>,
    main: Vec<Midi>,
    want: Vec<Midi>,
}

fn cases(n: u8) -> Vec<Case> {
    let press = Step::At(0, cc(n, 127));
    let (p0, reset) = ((0, midi(n, 127)), midi(121, 0));
    vec![
        Case {
            name: "CC 121 with a down-class value between it and the moved release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, reset), (356, midi(n, 80)), (448, midi(n, 0))],
            want: vec![p0, (256, midi(n, 0)), (256, reset)],
        },
        Case {
            name: "the panic with a down-class value between it and the moved release",
            blocks: vec![vec![press], vec![Step::At(100, cc(n, 80)), Step::At(192, cc(n, 0)), Step::Panic]],
            main: vec![p0, (356, midi(n, 80)), (448, midi(n, 0))],
            want: vec![p0, (256, midi(n, 0))],
        },
        Case {
            name: "CC 121 with an up-class value 30 under the moved up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, reset), (356, midi(n, 30)), (448, midi(n, 0))],
            want: vec![p0, (256, midi(n, 0)), (256, reset)],
        },
        Case {
            name: "the panic with an up-class value 30 under the moved up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Panic]],
            main: vec![p0, (356, midi(n, 30)), (448, midi(n, 0))],
            want: vec![p0, (256, midi(n, 0))],
        },
        Case {
            name: "Stop with an up-class value 30 under the moved up",
            blocks: vec![vec![press], vec![Step::At(192, cc(n, 0)), Step::At(100, cc(n, 30)), Step::Stop]],
            main: vec![p0, (356, midi(n, 30)), (448, midi(n, 0))],
            want: vec![p0, (256, midi(n, 0))],
        },
        Case {
            name: "a value after the old release frame (inherited: ends as on main)",
            blocks: vec![vec![press], vec![Step::At(220, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(0, cc(121, 0))]],
            main: vec![p0, (256, reset), (448, midi(n, 0)), (476, midi(n, 80))],
            want: vec![p0, (256, midi(n, 0)), (256, reset), (476, midi(n, 80))],
        },
        Case {
            name: "a new press inside (B, F) with its value and up (kept)",
            blocks: vec![
                vec![press],
                vec![Step::At(192, cc(n, 0)), Step::At(150, cc(n, 127)), Step::At(160, cc(n, 90)), Step::At(170, cc(n, 0)), Step::At(0, cc(121, 0))],
            ],
            main: vec![p0, (256, reset), (406, midi(n, 127)), (416, midi(n, 90)), (426, midi(n, 0)), (448, midi(n, 0))],
            want: vec![p0, (256, midi(n, 0)), (256, reset), (406, midi(n, 127)), (416, midi(n, 90)), (426, midi(n, 0))],
        },
        Case {
            name: "a value at or before B (kept)",
            blocks: vec![vec![press], vec![Step::At(50, cc(n, 80)), Step::At(192, cc(n, 0)), Step::At(100, cc(121, 0))]],
            main: vec![p0, (306, midi(n, 80)), (356, reset), (448, midi(n, 0))],
            want: vec![p0, (306, midi(n, 80)), (356, midi(n, 0)), (356, reset)],
        },
    ]
}

#[test]
fn a_moved_pedal_release_takes_the_values_it_used_to_follow_and_ends_no_worse_than_main() {
    let mut fails = Vec::new();
    for n in KINDS {
        for case in cases(n) {
            let mut p = plugin();
            let got = play(&mut p, &case.blocks);
            expect(&mut fails, last(&got, n), last(&case.main, n), &format!("CC {n}, {}: final pedal value as on main", case.name));
            expect(&mut fails, got, case.want, &format!("CC {n}, {}: the record", case.name));
            expect(&mut fails, allowance_full(&mut p), true, &format!("CC {n}, {}: the ordinary allowance is full again", case.name));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
