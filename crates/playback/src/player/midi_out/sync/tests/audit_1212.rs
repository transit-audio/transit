//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands. The fixture of `tests.rs`: 48 kHz, every
//! record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock_bridge::delayed;
use super::*;

/// How far ahead of its presentation a record is observed (the record lead).
const LEAD_NS: u64 = 10_000_000;

fn map(bpm: f64) -> Arc<TempoMap> {
    Arc::new(TempoMap::new(bpm, 4, 4).unwrap())
}

/// Dispatch up to the time `event` is observed (one lead before its frame), then observe it.
fn feed(rig: &mut Rig, wires: &mut Vec<Wire>, now: &mut u64, event: AppliedEvent) {
    let observed = host(event.output_frame) - LEAD_NS;
    wires.extend(rig.run_all(*now, observed));
    *now = observed;
    rig.feed(event, observed);
}

// Audit 2026-12-12 A4-F1. 125 BPM (a sixteenth is 5,760 samples), Transport and Song Position
// on, Clock off, Delay +100 ms, the receiver already running. A playing Locate presents sample
// 5,280 at frame 96,000 (the report's 100 ms): its Stop is due 100 ms later, and sixteenth 1's
// preparation cannot fit after it, so the sender names sixteenth 2. At the next adoption boundary,
// 480 frames later, the tempo becomes 62.5 BPM, the playhead exactly on sixteenth 1 (now sample
// 11,520), in an unsettled Tempo record; a settled Basis record follows 240 frames later. The wire
// must send the Locate's Stop before its Song Position and Continue, name the sixteenth that
// follows the Stop, and leave the receiver running.
#[test]
#[ignore = "audit 2026-12-12 A4-F1: reproduces a defect; unignore with the fix"]
fn a_tempo_edit_during_a_playing_locate_keeps_the_stop_before_the_song_position_and_continue() {
    let mut rig = Rig::new(delayed(song(), 100.0));
    rig.map = map(125.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let (mut wires, mut now) = (Vec::new(), H0);
    feed(&mut rig, &mut wires, &mut now, record(1, AppliedKind::Locate, 5_280, true, 96_000));
    rig.map = map(62.5);
    let mut tempo = record(2, AppliedKind::Tempo, 11_520, true, 96_480);
    tempo.settled = false;
    feed(&mut rig, &mut wires, &mut now, tempo);
    feed(&mut rig, &mut wires, &mut now, record(3, AppliedKind::Basis, 11_760, true, 96_720));
    wires.extend(rig.run_all(now, now + 2_000_000_000));
    let after_start: Vec<(Message, u64)> = sent(&wires).into_iter().filter(|(m, _)| *m != Message::Clock).collect();
    eprintln!("A4-F1 observed wire after the Start: {after_start:?}");
    let mut running = false;
    for (m, _) in &after_start {
        match m {
            Message::Start | Message::Continue => running = true,
            Message::Stop => running = false,
            _ => {}
        }
    }
    let stop = after_start.iter().position(|(m, _)| *m == Message::Stop).expect("the Locate's Stop");
    let spp = after_start.iter().position(|(m, _)| matches!(m, Message::SongPosition(_))).expect("the Locate's Song Position");
    let cont = after_start.iter().position(|(m, _)| *m == Message::Continue).expect("the Locate's Continue");
    assert_eq!(after_start[stop].1, host(96_000) + 100_000_000, "the Stop at the Locate's frame plus the Delay");
    assert!(stop < spp && spp < cont, "Stop, then Song Position, then Continue: {after_start:?}");
    assert_eq!(after_start[spp].0, Message::SongPosition(2), "the sixteenth after the Stop: {after_start:?}");
    assert!(running, "the receiver ends running, as local playback does: {after_start:?}");
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault");
}

/// The control for the A4-F1 reproduction: the same playing Locate with no tempo edit sends its
/// Stop at the Locate's frame plus the Delay, then Song Position 2 and Continue, and the receiver
/// ends running.
#[test]
fn a_playing_locate_at_a_late_sixteenth_stops_then_names_the_next_one() {
    let mut rig = Rig::new(delayed(song(), 100.0));
    rig.map = map(125.0);
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let (mut wires, mut now) = (Vec::new(), H0);
    feed(&mut rig, &mut wires, &mut now, record(1, AppliedKind::Locate, 5_280, true, 96_000));
    feed(&mut rig, &mut wires, &mut now, record(2, AppliedKind::Basis, 5_520, true, 96_240));
    wires.extend(rig.run_all(now, now + 2_000_000_000));
    let after_start: Vec<Message> = sent(&wires).into_iter().map(|(m, _)| m).filter(|m| *m != Message::Clock).collect();
    assert_eq!(after_start, [Message::Start, Message::Stop, Message::SongPosition(2), Message::Continue]);
    assert_eq!(rig.sender.counts(0).faults, 0, "no fault");
}
