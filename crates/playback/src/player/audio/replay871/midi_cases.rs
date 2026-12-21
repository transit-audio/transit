//! MIDI take placement: a live note's host arrival becomes an output frame through the fitted
//! output map's host-to-frame conversion (`Audio::service_midi`), or, with no valid map, the
//! consumed output ordinal marked approximate. A recording pass captures the frame it was given.
//!
//! The streams run at 32 kHz, 128-frame blocks every 4 ms exactly, so the output fit is exact in
//! binary once its window holds 64 points (a frame is 31,250 ns; half a frame 15,625 ns) and an
//! arrival can be put exactly at a half frame. The session renders at 32 kHz too. Frozen per note:
//! the packet's result, the captured frame, its approximate and unmapped marks. The session
//! position of a captured note is the host's arithmetic over these frames and is not driven here.
use super::placement_cases::Placement;
use super::synth::{DAW, MS, Mod, OPENED};
use super::{first_difference, read_fixture, witness};

/// The host time the exact 32 kHz output map maps to output frame `k` (presented 2.5 ms after
/// frame `k`'s device time: 0.5 ms wake plus 2 ms presentation).
const fn frame_host(k: u64) -> u64 {
    OPENED + 2_500_000 + k * 31_250
}

fn midi(name: &'static str, note: &str) -> Placement {
    let mut p = Placement::bare(name, note);
    p.s.note("o and i: 32 kHz, 128-frame blocks every 4 ms; o presented 2 ms after its callback; session at 32 kHz with an instrument track");
    p.o.rate = 32_000;
    p.o.frames = 128;
    p.i.rate = 32_000;
    p.i.frames = 128;
    p.from = "32000";
    p.until = OPENED + 2_200 * MS;
    p
}

/// Send `(key, arrival)` notes, each 1 ms after it arrives.
fn notes(s: &mut super::synth::Script, notes: &[(u64, u64)]) {
    for (n, (key, host)) in notes.iter().enumerate() {
        s.at(host + MS, DAW, format!("daw.midi host={host} key={key} on=1 seq={n} lookahead=0"));
    }
}

/// Arrivals on a valid map: at a whole frame, exactly at a half frame (rounds half away from zero,
/// to the later frame), and 1 ns either side of the half.
#[test]
fn replay871_midi_arrivals_on_a_valid_map() {
    let p = midi("replay871_midi_arrivals_on_a_valid_map", "Record at 2.1 s; notes at frame 41520 (2.3 s), at 41520.5 and 1 ns either side of it");
    let half = frame_host(41_520) + 15_625;
    witness(&p.build(false, "session.rate=32000 session.instrument=1", |s| {
        notes(s, &[(65, frame_host(41_520)), (60, half - 1), (62, half), (64, half + 1)])
    }));
}

/// Arrivals with no valid map: output observations are lost from callback 312 (2.25 s) to 411, the
/// map expires, and notes arriving at 2.5 s take the consumed output ordinal, marked approximate.
#[test]
fn replay871_midi_arrivals_without_a_map() {
    let mut p = midi("replay871_midi_arrivals_without_a_map", "Record at 2.1 s; output observations lost from 2.25 s to 2.65 s; notes at 2.5 s");
    p.o.mods = (312..412).map(|k| (k, Mod::Lost)).collect();
    let at = OPENED + 1_000 * MS;
    witness(&p.build(false, "session.rate=32000 session.instrument=1", |s| notes(s, &[(60, at + 500 * MS), (62, at + 520 * MS)])));
}

/// A refit after the notes were placed: the output clock steps +5 ms at callback 400 (2.6 s); the
/// notes captured at 2.3 s, checked before and after, do not move.
#[test]
fn replay871_midi_refit_after_a_note() {
    let mut p = midi("replay871_midi_refit_after_a_note", "Record at 2.1 s; notes at 2.3 s; the output clock steps +5 ms at 2.6 s");
    p.o.mods = vec![(400, Mod::Step(5_000_000))];
    let half = frame_host(41_520) + 15_625;
    let script = p.build(false, "session.rate=32000 session.instrument=1", |s| {
        notes(s, &[(60, half), (62, frame_host(41_600))]);
        s.at(OPENED + 1_550 * MS, DAW, "daw.check".to_string());
    });
    witness(&script);
    let expected = read_fixture("replay871_midi_refit_after_a_note.expected");
    let takes =
        |text: &str| text.lines().filter(|l| l.contains(" daw.midi-take ")).map(|l| l.split_once(' ').unwrap().1.to_string()).collect::<Vec<_>>();
    let all = takes(&expected);
    assert_eq!(all.len(), 4, "two notes at each of two checks: {all:?}");
    assert!(first_difference(&all[..2].join("\n"), &all[2..].join("\n")).is_none(), "a captured note moved after the refit: {all:?}");
}
