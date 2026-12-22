//! MIDI take placement: a live note's host arrival becomes an output frame through the fitted
//! output map's host-to-frame conversion (`Audio::service_midi`), or, with no valid map, the
//! consumed output ordinal marked approximate. A recording pass captures the frame it was given.
//!
//! The output runs at 32 kHz in 512-frame blocks every 16 ms exactly (the input at 1024 frames):
//! its equally spaced integer stamps make the output fit exact in binary (a frame is 31,250 ns;
//! half a frame 15,625 ns), so an arrival can be put exactly at a half frame. The session renders at 32 kHz too. Frozen per note:
//! the packet's result, the captured frame, its approximate and unmapped marks. The session
//! position of a captured note is the host's arithmetic over these frames and is not driven here.
use super::placement_cases::{LEAD, Placement, callback_at};
use super::synth::{DAW, MS, Mod, OPENED};
use super::{first_difference, read_fixture, witness};

/// The output frame presented 200 ms after Record (the lead-in's end).
const NOTE: u64 = (LEAD + 200 * MS - 2_500_000) / 31_250;

/// The host time the exact 32 kHz output map maps to output frame `k` (presented 2.5 ms after
/// frame `k`'s device time: 0.5 ms wake plus 2 ms presentation).
const fn frame_host(k: u64) -> u64 {
    OPENED + 2_500_000 + k * 31_250
}

fn midi(name: &'static str, note: &str) -> Placement {
    let mut p = Placement::bare(name, note);
    p.s.note("o: 32 kHz, 512-frame blocks every 16 ms, presented 2 ms after its callback; i: 32 kHz, 1024-frame blocks; session at 32 kHz with an instrument track");
    p.o.rate = 32_000;
    p.o.frames = 512;
    p.i.rate = 32_000;
    p.i.frames = 1_024;
    p.from = "32000";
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
    let p = midi(
        "replay871_midi_arrivals_on_a_valid_map",
        "notes 200 ms after Record: at a whole frame, at the next half frame and 1 ns either side of it",
    );
    let half = frame_host(NOTE) + 15_625;
    witness(&p.build(false, "session.rate=32000 session.instrument=1", |s| {
        notes(s, &[(65, frame_host(NOTE)), (60, half - 1), (62, half), (64, half + 1)])
    }));
}

/// Arrivals with no valid map: output observations are lost from 100 ms to 400 ms after Record, the
/// map expires, and notes arriving 300 ms after Record take the consumed output ordinal, marked
/// approximate.
#[test]
fn replay871_midi_arrivals_without_a_map() {
    let mut p =
        midi("replay871_midi_arrivals_without_a_map", "output observations lost from 100 ms to 400 ms after Record; notes 300 ms after Record");
    let (from, to) = (callback_at(&p.o, p.record + 100 * MS), callback_at(&p.o, p.record + 400 * MS));
    p.o.mods = (from..to).map(|k| (k, Mod::Lost)).collect();
    p.until = p.record + 450 * MS;
    let at = p.record + 300 * MS;
    witness(&p.build(false, "session.rate=32000 session.instrument=1", |s| notes(s, &[(60, at), (62, at + 20 * MS)])));
}

/// A refit after the notes were placed: the output clock steps +5 ms 300 ms after Record; the notes
/// captured 200 ms after Record, checked before and after, do not move.
#[test]
fn replay871_midi_refit_after_a_note() {
    let mut p = midi("replay871_midi_refit_after_a_note", "notes 200 ms after Record; checked at 260 ms; the output clock steps +5 ms at 300 ms");
    p.o.mods = vec![(callback_at(&p.o, p.record + 300 * MS), Mod::Step(5_000_000))];
    p.until = p.record + 450 * MS;
    let half = frame_host(NOTE) + 15_625;
    let check = p.record + 260 * MS;
    let script = p.build(false, "session.rate=32000 session.instrument=1", |s| {
        notes(s, &[(60, half), (62, frame_host(NOTE + 80))]);
        s.at(check, DAW, "daw.check".to_string());
    });
    witness(&script);
    let expected = read_fixture("replay871_midi_refit_after_a_note.expected");
    let takes =
        |text: &str| text.lines().filter(|l| l.contains(" daw.midi-take ")).map(|l| l.split_once(' ').unwrap().1.to_string()).collect::<Vec<_>>();
    let all = takes(&expected);
    assert_eq!(all.len(), 4, "two notes at each of two checks: {all:?}");
    assert!(first_difference(&all[..2].join("\n"), &all[2..].join("\n")).is_none(), "a captured note moved after the refit: {all:?}");
}
