//! The controller chase's restoration against the notes around it at the output worker (ADR 0071
//! C2; the first-note rulings): a jump's release still ends the note before it when both go out in
//! one late pass; a note on a channel another track restores later waits for that state within the
//! bound, or is withheld and reported beyond it; a note struck again inside a withheld note keeps
//! its own length. The worker runs on the stepped clock; no hardware MIDI is opened.
use super::chase_wire_tests::{Content, burst, note_on};
use super::*;

const B: u64 = 1_000 * MS;

fn note_off(track: u64, at_ns: u64, channel: u8, key: u8) -> OutEvent {
    message(track, at_ns, [0x80 | channel, key, 64])
}

fn restore(track: u64, at_ns: u64, bytes: [u8; 3]) -> OutEvent {
    OutEvent { kind: Kind::Restore { quiet: false }, track, at_ns, bytes, len: 3, delay_ns: 0 }
}

/// The chase's bank and program group of `channel` for `track`: `program`, no bank.
fn patch(track: u64, at_ns: u64, channel: u8, program: u8) -> OutEvent {
    let group = transit_mix::BankProgram { program: Some(program), ..transit_mix::BankProgram::default() };
    OutEvent { kind: Kind::RestorePatch { quiet: false, group }, ..restore(track, at_ns, [0xB0 | channel, 0, 0]) }
}

/// A jump's release at `at_ns` (each destination adds its offset).
fn release(at_ns: u64) -> OutEvent {
    OutEvent { kind: Kind::Release, at_ns, ..OutEvent::default() }
}

/// The note-ons on `wire` with no note-off (or note-on of velocity 0, or All Notes Off) for their
/// channel and key after them, as (channel, key).
fn unended(wire: &[Vec<u8>]) -> Vec<(u8, u8)> {
    let mut open: Vec<(u8, u8)> = Vec::new();
    for m in wire {
        let (status, channel) = (m[0] & 0xF0, m[0] & 0x0F);
        match (status, m.get(1).copied(), m.get(2).copied()) {
            (0x90, Some(key), Some(velocity)) if velocity > 0 => open.push((channel, key)),
            (0x80 | 0x90, Some(key), _) => {
                if let Some(i) = open.iter().position(|&o| o == (channel, key)) {
                    open.remove(i);
                }
            }
            (0xB0, Some(123), _) => open.retain(|&(c, _)| c != channel),
            _ => {}
        }
    }
    open
}

/// The note messages on the Scheduler's port with the instant each left.
fn notes(s: &Scheduler) -> Vec<(u64, Vec<u8>)> {
    s.clock.sent_to("Synth OUT").into_iter().filter(|(_, m)| matches!(m[0] & 0xF0, 0x80 | 0x90)).collect()
}

/// A locate shortly before the loop end: a restoration and the note behind it are due at B, the
/// wrap's release at B + 1 ms, and the worker passes once after both (ordinary lateness). The release
/// must still end the note: what is sent keeps the deadlines' order across the release.
#[test]
fn a_release_due_after_a_restored_note_still_ends_it_when_both_go_out_in_one_pass() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    for e in [restore(1, B, [0xB3, 74, 90]), note_on(1, B, 3, 60), release(B + MS)] {
        assert!(s.playback.push(e));
    }
    let wire = s.at(B + MS);
    assert_eq!(unended(&wire), [], "every note-on has its note-off after it: {wire:?}");
    assert_eq!(wire, [vec![0xB3, 74, 90], vec![0x93, 60, 100], vec![0x83, 60, 64]]);
}

/// On one track, channel and key: a long note at B is withheld (a full restore, 6.4 ms on DIN); the
/// same key struck again at B + 100 ms (after the restore) for 100 ms; the long note ends at B + 1 s.
/// The audible note lasts its own 100 ms, and nothing is sent for the withheld one.
#[test]
fn a_key_struck_again_inside_a_withheld_note_keeps_its_own_length() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let events = [note_on(1, B, 0, 60), note_on(1, B + 100 * MS, 0, 60), note_off(1, B + 200 * MS, 0, 60), note_off(1, B + 1_000 * MS, 0, 60)];
    for e in burst(1, B, 1, Content::Full).into_iter().chain(events) {
        assert!(s.playback.push(e));
    }
    for t in [B, B + 100 * MS, B + 200 * MS, B + 1_000 * MS] {
        s.at(t);
    }
    assert_eq!(s.worker.counters.withheld.load(Ordering::Relaxed), 1, "the long note is withheld");
    assert_eq!(notes(&s), [(B + 100 * MS, vec![0x90, 60, 100]), (B + 200 * MS, vec![0x80, 60, 64])], "the audible note lasts 100 ms");
}

/// The other way round: the withheld note ends inside the one struck after it (B to B + 200 ms, and
/// B + 100 ms to B + 1 s, one track, channel and key). The audible note sounds to its own end.
#[test]
#[ignore = "#888: the note-off of a withheld note ends a later note of its pitch early"]
fn a_withheld_note_that_ends_inside_a_later_one_does_not_cut_it_short() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 0)]);
    let events = [note_on(1, B, 0, 60), note_on(1, B + 100 * MS, 0, 60), note_off(1, B + 200 * MS, 0, 60), note_off(1, B + 1_000 * MS, 0, 60)];
    for e in burst(1, B, 1, Content::Full).into_iter().chain(events) {
        assert!(s.playback.push(e));
    }
    for t in [B, B + 100 * MS, B + 200 * MS, B + 1_000 * MS] {
        s.at(t);
    }
    assert_eq!(s.worker.counters.withheld.load(Ordering::Relaxed), 1, "the first note is withheld");
    let ends: Vec<u64> = notes(&s).into_iter().filter(|(_, m)| m[0] == 0x80).map(|(t, _)| (t - B) / MS).collect();
    assert_eq!(ends, [1_000], "the audible note, struck at 100 ms, ends at 1,000 ms and not with the withheld one at 200 ms");
}

/// Two tracks on one port and channel: "A" (offset `a_ms`) holds the program the chase restores,
/// "B" (offset 0) the note at the locate. The wire: what left and when, and the worker's (late,
/// withheld) counts.
fn shared_channel(a_ms: i64) -> (Vec<(u64, Vec<u8>)>, Scheduler) {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, a_ms), destination(2, key, MidiOutChannel::AsRecorded, 0)]);
    for e in [patch(1, B, 0, 5), note_on(2, B, 0, 60), note_off(2, B + 200 * MS, 0, 60)] {
        assert!(s.playback.push(e));
    }
    for t in (0..=200).map(|ms| B + ms * MS) {
        s.at(t);
    }
    let wire = s.clock.sent_to("Synth OUT");
    (wire, s)
}

/// A shared channel whose restoration lands 3 ms after the dependent note (the other track's output
/// offset): the note waits for it, within the bound, and plays with the program in force: the
/// program first, the note right behind it on the wire (late within the bound, counted), its off
/// after it.
#[test]
fn a_note_waits_within_the_bound_for_its_channels_restoration_from_another_track() {
    let (wire, s) = shared_channel(3);
    let program = wire.iter().position(|(_, m)| m[0] == 0xC0).expect("the program went out");
    let on = wire.iter().position(|(_, m)| m[0] == 0x90).expect("the note went out");
    assert!(program < on, "the program before the note: {wire:?}");
    assert_eq!(wire[program].0, B + 3 * MS, "the restoration keeps its own deadline");
    assert_eq!(unended(&wire.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>()), []);
    let c = &s.worker.counters;
    assert_eq!((c.restore_late.load(Ordering::Relaxed), c.withheld.load(Ordering::Relaxed)), (1, 0), "late within the bound");
}

/// The same with a 10 ms offset: waiting does not fit the 6 ms bound, so the note is withheld and
/// reported (its off is not sent); the program still goes out at its own time.
#[test]
fn beyond_the_bound_a_note_whose_channel_another_track_restores_later_is_withheld_and_reported() {
    let (wire, s) = shared_channel(10);
    assert_eq!(wire, [(B + 10 * MS, vec![0xC0, 5])], "the program alone, no note sent in the wrong state");
    assert_eq!(s.worker.counters.withheld.load(Ordering::Relaxed), 1);
    assert_eq!(s.worker.withheld_on.len(), 1, "the track and port reported");
}

/// One DIN byte (31.25 kbaud, ten bits).
const DIN_BYTE_NS: u64 = 320_000;

/// A shared channel whose restoration (four controllers, 3.84 ms on DIN) lands 5 ms after the first
/// dependent note (the other track's output offset): that note waits behind it; a second note on the
/// same track and channel arrives 2 ms after the first, while the first still waits. The bound is
/// measured from each note's own musical deadline: neither may start on the wire more than 6 ms after
/// it (each is late within the bound or withheld), whatever the wait did to its track's later
/// arrivals.
#[test]
fn a_note_arriving_while_its_track_waits_keeps_its_own_deadline_for_the_bound() {
    let mut s = Scheduler::new(|key| vec![destination(1, key, MidiOutChannel::AsRecorded, 5), destination(2, key, MidiOutChannel::AsRecorded, 0)]);
    s.clock.send_takes("Synth OUT", DIN_BYTE_NS);
    for cc in [74, 71, 1, 7] {
        assert!(s.playback.push(restore(1, B, [0xB0, cc, 90])));
    }
    assert!(s.playback.push(note_on(2, B, 0, 60)));
    s.at(B);
    assert!(s.playback.push(note_on(2, B + 2 * MS, 0, 62)));
    s.at(B + 2 * MS);
    for e in [note_off(2, B + 100 * MS, 0, 60), note_off(2, B + 102 * MS, 0, 62)] {
        assert!(s.playback.push(e));
    }
    s.at(B + 5 * MS);
    for t in (10..=300).map(|ms| B + ms * MS) {
        s.at(t);
    }
    let musical = |key: u8| if key == 60 { B } else { B + 2 * MS };
    let ons: Vec<(u64, u8)> = notes(&s).into_iter().filter(|(_, m)| m[0] == 0x90).map(|(t, m)| (t, m[1])).collect();
    for &(at, key) in &ons {
        assert!(
            at.saturating_sub(musical(key)) <= RESTORE_BOUND_NS,
            "note {key} started {} ns after its own musical deadline (bound {RESTORE_BOUND_NS}): {ons:?}",
            at.saturating_sub(musical(key))
        );
    }
    let c = &s.worker.counters;
    assert_eq!(ons.len() as u64 + c.withheld.load(Ordering::Relaxed), 2, "each note played or withheld");
    assert!(c.max_restore_late_ns.load(Ordering::Relaxed) <= RESTORE_BOUND_NS, "a note counted late within the bound was later than it");
    let wire: Vec<Vec<u8>> = s.clock.sent_to("Synth OUT").into_iter().map(|(_, m)| m).collect();
    assert_eq!(unended(&wire), []);
}

/// A shared channel: a bare MIDI track ("A", stamped with the mix's 22 ms delay compensation, as
/// `External` stamps a bare destination) holds the program the jump restores; an External Instrument
/// track ("B", not compensated) plays the note at the jump on the same port and channel. The
/// restoration is stamped 22 ms after the note, but belongs to the same jump: the note may not
/// leave before it. Beyond the bound it is withheld and reported, never played on the old patch.
#[test]
fn a_note_waits_for_a_compensated_tracks_restoration_of_the_same_jump_or_is_withheld() {
    let mut s = Scheduler::new(|key| {
        let instrument = Destination { device: true, ..destination(2, key, MidiOutChannel::AsRecorded, 0) };
        vec![destination(1, key, MidiOutChannel::AsRecorded, 0), instrument]
    });
    for e in [patch(1, B + 22 * MS, 0, 5), note_on(2, B, 0, 60), note_off(2, B + 200 * MS, 0, 60)] {
        assert!(s.playback.push(e));
    }
    for t in (0..=200).map(|ms| B + ms * MS) {
        s.at(t);
    }
    let wire = s.clock.sent_to("Synth OUT");
    let program = wire.iter().position(|(_, m)| m[0] == 0xC0).expect("the program went out");
    if let Some(on) = wire.iter().position(|(_, m)| m[0] == 0x90) {
        assert!(program < on, "the note left before its channel's program: {wire:?}");
    }
    let c = &s.worker.counters;
    assert_eq!(c.withheld.load(Ordering::Relaxed), 1, "22 ms is beyond the bound: withheld: {wire:?}");
    assert_eq!(s.worker.withheld_on.len(), 1, "the track and port reported");
    assert_eq!(unended(&wire.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>()), []);
}
