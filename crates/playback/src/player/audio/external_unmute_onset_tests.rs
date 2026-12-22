//! Which notes sound when a hardware track becomes heard midway (#888): a note whose onset was
//! silenced stays silent, whatever silenced it, and its end is nobody's end; a note that began while
//! the track was heard goes on. The instrument's state is there before the next note that plays. Each
//! case runs with a button (a plan edited at the sample) and with silence by position (as a Mute lane).
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_rule_tests::Spans;
use super::unmute_tests::*;
use super::*;
use transit_midi::{CtrlKind, Note};

/// What silences the track; `None`: by position, as its Mute lane would.
type Way = Option<fn(&mut Session, On, bool)>;
const WAYS: [(&str, Way); 6] = [
    ("Mute", Some(|s, on, silent| mute(s, on.hardware, silent))),
    ("another track's Solo", Some(|s, on, silent| s.track_mut(on.other).unwrap().mixer.solo = silent)),
    ("the group's Mute", Some(|s, on, silent| mute(s, on.group, silent))),
    ("the VCA's Mute", Some(|s, on, silent| mute(s, on.vca, silent))),
    ("the group's VCA's Mute", Some(|s, on, silent| mute(s, on.group_vca, silent))),
    ("by position", None),
];

/// The sequences' clip with `extra` notes and a pedal put down in bar 3, silenced `way` over the
/// samples `silent`, played past the note at bar 5: all the port got.
fn played(extra: &[Note], way: Way, silent: std::ops::Range<i64>, block: usize) -> Vec<Vec<u8>> {
    let (mut s, on) = sequences(extra.to_vec());
    let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
    let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
    sequence.ctrls.push(ctrl(2 * BAR_T + 10, 0, CtrlKind::Cc(64), 127));
    let _spans = Spans::set(if way.is_none() { vec![(on.hardware.0, silent.start, silent.end)] } else { Vec::new() });
    let mut rig = Rig::new(s, block);
    for (at, on_or_off) in [(silent.start, true), (silent.end, false)] {
        if let Some(set) = way.filter(|_| !silent.is_empty()) {
            rig.play(at);
            rig.edit(|s| set(s, on, on_or_off));
        }
    }
    rig.play(5 * BAR);
    // Every clip note is over: nothing is held, and no end is still expected.
    let left = rig.external.held.iter().any(|h| h.open.iter().chain(&h.unsent).flatten().any(|&n| n > 0));
    assert!(!left && rig.external.sent.is_empty(), "the counts return to zero");
    rig.received()
}

/// The edges of the notes with keys 48 to 59, in the order they went out: true for a note-on.
fn edges(received: &[Vec<u8>]) -> Vec<(bool, u8)> {
    received.iter().filter(|m| m[0] & 0xE0 == 0x80 && (48..60).contains(&m[1])).map(|m| (m[0] == 0x90, m[1])).collect()
}

const ON: bool = true;
const OFF: bool = false;

/// Runs `check` for every way to silence and two block sizes.
fn every_way(check: impl Fn(&str, Way, usize)) {
    for (what, way) in WAYS {
        for block in [97, 512] {
            check(&format!("{what}, block {block}"), way, block);
        }
    }
}

/// The first and the last silent sample: a note on the first is silent and one just before it plays; a
/// note on the last is silent and one on the sample after it plays, on the state written meanwhile.
/// Nothing at all is sent for a silent one, no note-off either.
#[test]
fn a_note_plays_exactly_when_its_onset_is_heard() {
    let (from, to) = (2 * BAR_T + 960, 3 * BAR_T);
    let notes = [note(50, 0, from, 100), note(51, 0, to, 100)];
    every_way(|what, way, block| {
        for (first, second) in [(false, false), (false, true), (true, false), (true, true)] {
            // One sample later, the first note is before the silence and the second inside it.
            let silent = from * TICK + i64::from(first)..to * TICK + i64::from(!second);
            let got = played(&notes, way, silent, block);
            let want: Vec<(bool, u8)> = [(first, 50), (second, 51)].iter().filter(|n| n.0).flat_map(|&(_, key)| [(ON, key), (OFF, key)]).collect();
            assert_eq!(edges(&got), want, "{what}, first {first}, second {second}: {got:x?}");
            for (_, d) in attacks(&got, 0).iter().filter(|a| matches!(a.0, 51 | 64)) {
                from_bar_3(d);
            }
        }
    });
}

/// Unmuted midway through a note that began while silent: it is not started, and no end is sent for it;
/// the next note plays on the whole state, the pedal that went down meanwhile and is still down too.
#[test]
fn a_note_that_began_while_silent_stays_silent_and_the_next_one_has_its_state() {
    let notes = [note(50, 0, 2 * BAR_T + 960, 2 * BAR_T), note(51, 0, 3 * BAR_T + 960, 100)];
    every_way(|what, way, block| {
        let got = played(&notes, way, BAR + BAR / 2..3 * BAR, block);
        assert_eq!(edges(&got), [(ON, 51), (OFF, 51)], "{what}: {got:x?}");
        let next = attacks(&got, 0).into_iter().find(|a| a.0 == 51).unwrap().1;
        from_bar_3(&next);
        assert_eq!(next.cc[64], Some(127), "{what}: the pedal is down");
    });
}

/// A note that began while heard: silencing the track sends nothing for it, it is not started again
/// when the track is heard again, and it ends once, at its own end.
#[test]
fn a_note_that_began_while_heard_goes_on_through_the_silence_and_is_not_struck_again() {
    let notes = [note(50, 0, BAR_T + 10, 2 * BAR_T + 1_920), note(51, 0, 3 * BAR_T + 960, 100), note(52, 0, 3 * BAR_T + 2_880, 100)];
    every_way(|what, way, block| {
        let got = played(&notes, way, 2 * BAR..3 * BAR, block);
        assert_eq!(edges(&got), [(ON, 50), (ON, 51), (OFF, 51), (OFF, 50), (ON, 52), (OFF, 52)], "{what}: {got:x?}");
    });
}

/// Two notes of one pitch, the first silent and still nominally sounding when the second begins: the
/// second ends at its own end, before, with or after the first, whose end is not sent.
#[test]
fn a_silent_notes_end_does_not_end_the_note_that_plays_on_its_pitch() {
    let a = note(50, 0, 2 * BAR_T + 960, BAR_T + 960);
    // A's end is 1,920 ticks into bar 4; note 51 is before it, 52 after it, 53 later still.
    let marks = [note(51, 0, 3 * BAR_T + 1_440, 10), note(52, 0, 3 * BAR_T + 2_400, 10), note(53, 0, 3 * BAR_T + 3_360, 10)];
    let mark = |key: u8| [(ON, key), (OFF, key)];
    let end = [(OFF, 50)];
    every_way(|what, way, block| {
        for (length, at) in [(480, 0), (1_440, 1), (2_400, 2)] {
            let mut notes = vec![a, note(50, 0, 3 * BAR_T + 480, length)];
            notes.extend(marks);
            let got = played(&notes, way, BAR + BAR / 2..3 * BAR, block);
            let mut want = vec![(ON, 50)];
            for (k, key) in [51, 52, 53].into_iter().enumerate() {
                want.extend(end.iter().filter(|_| k == at));
                want.extend(mark(key));
            }
            assert_eq!(edges(&got), want, "{what}, {length} ticks: {got:x?}");
        }
    });
}

/// The silent note ends on the very sample the other begins, and the other begins on the first heard
/// sample while the silent one goes on: each time the one heard plays whole.
#[test]
fn a_note_beginning_on_a_silent_notes_end_or_on_the_opening_plays_whole() {
    let after = 3 * BAR_T + 480;
    let cases = [
        [note(50, 0, 2 * BAR_T + 960, after - (2 * BAR_T + 960)), note(50, 0, after, 1_440)],
        [note(50, 0, 2 * BAR_T + 960, 2 * BAR_T), note(50, 0, 3 * BAR_T, 1_920)],
        [note(50, 0, 2 * BAR_T + 960, BAR_T), note(50, 0, 3 * BAR_T, 1_920)],
    ];
    every_way(|what, way, block| {
        for (k, notes) in cases.iter().enumerate() {
            let marks = [note(51, 0, 3 * BAR_T + 1_440, 10), note(52, 0, 3 * BAR_T + 2_400, 10)];
            let got = played(&[&notes[..], &marks[..]].concat(), way, BAR + BAR / 2..3 * BAR, block);
            assert_eq!(edges(&got), [(ON, 50), (ON, 51), (OFF, 51), (OFF, 50), (ON, 52), (OFF, 52)], "{what}, case {k}: {got:x?}");
        }
    });
}

/// A note held through the silence and one of its pitch that began and ended inside it: the held one is
/// not cut there.
#[test]
fn a_silent_note_does_not_end_the_held_one_on_its_pitch() {
    let notes = [note(50, 0, BAR_T + 10, 2 * BAR_T + 1_920), note(50, 0, 2 * BAR_T + 100, 200), note(51, 0, 3 * BAR_T + 960, 100)];
    every_way(|what, way, block| {
        let got = played(&notes, way, 2 * BAR..3 * BAR, block);
        assert_eq!(edges(&got), [(ON, 50), (ON, 51), (OFF, 51), (OFF, 50)], "{what}: {got:x?}");
    });
}

/// The first note was heard and is still held when one of its pitch begins after the silence: what goes
/// out for the two is what goes out with no silence at all.
#[test]
fn a_held_note_and_a_later_one_on_its_pitch_pair_as_without_the_silence() {
    for length in [480, 2_400] {
        let notes = [note(50, 0, BAR_T + 10, 2 * BAR_T + 1_920), note(50, 0, 3 * BAR_T + 480, length), note(51, 0, 3 * BAR_T + 1_440, 10)];
        let want = edges(&played(&notes, None, 0..0, 512));
        assert_eq!(want.len(), 6);
        every_way(|what, way, block| {
            let got = played(&notes, way, 2 * BAR..3 * BAR, block);
            assert_eq!(edges(&got), want, "{what}, {length} ticks: {got:x?}");
        });
    }
}

/// A locate keeps its own rule: into a note that sounds there, on a heard track, the note starts; on a
/// silent one it does not, and the unmute after it does not start it either.
#[test]
fn a_locate_starts_what_sounds_there_and_an_unmute_after_it_does_not() {
    for silent in [false, true] {
        let (mut s, on) = sequences(vec![note(50, 0, 2 * BAR_T + 960, 2 * BAR_T)]);
        mute(&mut s, on.hardware, silent);
        let mut rig = Rig::new(s, 512);
        rig.play(BAR);
        rig.pos = 3 * BAR;
        rig.play(3 * BAR + 512);
        rig.edit(|s| mute(s, on.hardware, false));
        rig.play(5 * BAR);
        let want: &[(bool, u8)] = if silent { &[] } else { &[(ON, 50), (OFF, 50)] };
        assert_eq!(edges(&rig.received()), want, "silent {silent}");
    }
}
