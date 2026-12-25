//! What plays around a silence on a hardware track, note by note (the maintainer's ruling of
//! 2026-12-22, #818, #888): "A note whose onset occurred while muted remains silent when the track
//! becomes audible midway through that note"; no note-on is made up for it and its note-off goes
//! nowhere; one that began while the track was heard ends at its own end. The same by a Mute lane, by
//! the button, by a Solo elsewhere, and by a group's or a VCA's Mute. A locate into a note starts it,
//! as before.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_tests::*;
use super::*;
use transit_midi::Note;

/// What silences the track of [`sequences`], pressed and released at each edge.
type Press = fn(&mut Session, On, bool);

const PRESSES: [(&str, Press); 5] = [
    ("its Mute button", |s, on, silent| mute(s, on.hardware, silent)),
    ("a Solo elsewhere", |s, on, silent| s.track_mut(on.other).unwrap().mixer.solo = silent),
    ("its group's Mute", |s, on, silent| mute(s, on.group, silent)),
    ("its VCA's Mute", |s, on, silent| mute(s, on.vca, silent)),
    ("its group's VCA's Mute", |s, on, silent| mute(s, on.group_vca, silent)),
];

/// `from..to` in samples of a session, played on from where the stretch before ended, or after a locate.
type Stretch = (i64, i64, Session);

/// `s` from 0 to `until`, silent over `from..to` by `press`: an edit at each edge.
fn pressed(s: &Session, on: On, press: Press, (from, to): (i64, i64), until: i64) -> Vec<Stretch> {
    [(0, from, false), (from, to, true), (to, until, false)]
        .map(|(a, b, silent)| {
            let mut s = s.clone();
            press(&mut s, on, silent);
            (a, b, s)
        })
        .to_vec()
}

/// `s` with a Mute lane on `t`, muted over `span`.
fn with_lane(s: &Session, t: transit_model::TrackId, span: (i64, i64)) -> Session {
    let mut s = s.clone();
    mute_lane(&mut s, t, &[span]);
    s
}

/// What the output gets: the sample since the first one played, and the event.
fn pushed(stretches: &[Stretch], frames: usize) -> Vec<(i64, OutEvent)> {
    let (out, mut rx) = crate::player::midi_out::test_ring(4096);
    let mut external = External::new(out);
    let (mut got, mut rendered) = (Vec::new(), 0u64);
    for (plan, (from, to, session)) in (1..).zip(stretches) {
        let mut pos = *from;
        while pos < *to {
            let frames = frames.min(usize::try_from(to - pos).unwrap());
            let block = Block {
                playing: true,
                position: pos,
                frames,
                host_ns: Some(H0 + rendered * NS),
                delay_ns: 0,
                ns_per_frame: NS as f64,
                plan: PlanGeneration::from_raw(plan),
            };
            external.block(session, block);
            got.extend(std::iter::from_fn(|| rx.pop().ok()).map(|e| (((e.at_ns.max(H0) - H0) / NS) as i64, e)));
            pos += frames as i64;
            rendered += frames as u64;
        }
    }
    got
}

/// The note messages of `events` for keys 70 and up: sample, note-on or not, key, velocity.
fn notes(events: &[(i64, OutEvent)]) -> Vec<(i64, bool, u8, u8)> {
    let mut notes: Vec<_> = events
        .iter()
        .filter(|(_, e)| e.kind == Kind::Message && e.bytes[0] & 0xE0 == 0x80 && e.bytes[1] >= 70)
        .map(|(at, e)| (*at, e.bytes[0] & 0xF0 == 0x90, e.bytes[1], e.bytes[2]))
        .collect();
    notes.sort_by_key(|n| (n.0, n.2));
    notes
}

/// `want` is what plays of `s` silent over `span`, however it is silenced: by each press, and by a lane
/// on the track, its group, its VCA and its group's VCA, with the blocks cut at the edges and running on
/// over them. Every way hands the output the same events for the same frames.
fn plays(what: &str, s: &Session, on: On, span: (i64, i64), want: &[(i64, bool, u8, u8)]) {
    let until = 6 * BAR;
    for frames in [97, 512] {
        let first = pushed(&pressed(s, on, PRESSES[0].1, span, until), frames);
        assert_eq!(notes(&first), want, "{what}, {}, blocks of {frames}", PRESSES[0].0);
        for (how, press) in PRESSES {
            assert_eq!(pushed(&pressed(s, on, press, span, until), frames), first, "{what}, {how}, blocks of {frames}");
        }
        for t in [on.hardware, on.group, on.vca, on.group_vca] {
            let lane = with_lane(s, t, span);
            let cut = [(0, span.0, lane.clone()), (span.0, span.1, lane.clone()), (span.1, until, lane.clone())];
            assert_eq!(pushed(&cut, frames), first, "{what}, a lane on {t:?}, blocks of {frames}");
            assert_eq!(pushed(&[(0, until, lane)], frames), first, "{what}, a lane on {t:?} inside blocks of {frames}");
        }
    }
}

fn on_at(tick: i64, key: u8, velocity: u8) -> (i64, bool, u8, u8) {
    (tick * TICK, true, key, velocity)
}

fn off_at(tick: i64, key: u8, velocity: u8) -> (i64, bool, u8, u8) {
    (tick * TICK, false, key, velocity)
}

/// The tick a silence begins near, in bar 2, and the one it ends near, in bar 4, after the clip's
/// program and controllers at bar 3.
const CLOSE: i64 = BAR_T + 13;
const OPEN: i64 = 3 * BAR_T + 7;

/// A note on the sample the track opens plays, on its state; with the opening a sample later it does
/// not. One on the sample the track closes does not play; with the closing a sample later it does. One
/// that does not play sends no note-off.
#[test]
fn an_onset_plays_exactly_when_the_track_is_heard_on_its_own_sample() {
    let long = 2 * BAR_T;
    let (s, on) = sequences(vec![note(70, 0, CLOSE, long), note(71, 0, OPEN, 480), note(72, 0, OPEN - 1, 480), note(73, 0, OPEN + 1, 480)]);
    let after = [on_at(OPEN + 1, 73, 100), off_at(OPEN + 480, 71, 64), off_at(OPEN + 481, 73, 64)];
    let at_the_edges = [&[on_at(OPEN, 71, 100)][..], &after].concat();
    plays("edges on the onsets", &s, on, (CLOSE * TICK, OPEN * TICK), &at_the_edges);
    let a_sample_later = [on_at(CLOSE, 70, 100), on_at(OPEN + 1, 73, 100), off_at(OPEN + 481, 73, 64), off_at(CLOSE + long, 70, 64)];
    let mut want = a_sample_later.to_vec();
    want.sort_by_key(|n| (n.0, n.2));
    plays("edges a sample after the onsets", &s, on, (CLOSE * TICK + 1, OPEN * TICK + 1), &want);
    // On the wire: the note on the opening's sample is behind the whole state.
    for t in [on.hardware, on.group, on.vca, on.group_vca] {
        let mut rig = Rig::new(with_lane(&s, t, (CLOSE * TICK, OPEN * TICK)), 512);
        rig.play(4 * BAR);
        let got = attacks(&rig.received(), 0);
        assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [60, 71, 73], "a lane on {t:?}");
        got[1..].iter().for_each(|a| from_bar_3(&a.1));
    }
}

/// Notes of one key that overlap across the silence's edges, each told by its release velocity: `A`
/// (11) begins first, `B` (22) second.
#[test]
fn overlapping_notes_of_one_key_across_a_silence_each_end_on_their_own_note_off() {
    let of = |key: u8, start: i64, end: i64, release_velocity: u8| Note { release_velocity, ..note(key, 0, start, end - start) };
    let (silent, before, late) = (2 * BAR_T + 960, CLOSE - 480, OPEN + 960);
    let span = (CLOSE * TICK, OPEN * TICK);
    let (a, b) = (11, 22);
    // The key, both notes, and what plays.
    let cases = [
        ("A silent, ends while B sounds", (silent, OPEN + 1_440), (late, OPEN + 1_920), vec![on_at(late, 70, 100), off_at(OPEN + 1_920, 70, b)]),
        ("A silent, ends after B", (silent, OPEN + 1_920), (late, OPEN + 1_440), vec![on_at(late, 70, 100), off_at(OPEN + 1_440, 70, b)]),
        ("A silent, ends as B begins", (silent, late), (late, OPEN + 1_440), vec![on_at(late, 70, 100), off_at(OPEN + 1_440, 70, b)]),
        ("A silent, B on the opening's sample", (silent, OPEN + 480), (OPEN, OPEN + 960), vec![on_at(OPEN, 70, 100), off_at(OPEN + 960, 70, b)]),
        ("A heard before, B silent and shorter", (before, OPEN + 1_440), (silent, late), vec![on_at(before, 70, 100), off_at(OPEN + 1_440, 70, a)]),
        ("A heard before, B silent and longer", (before, late), (silent, OPEN + 1_440), vec![on_at(before, 70, 100), off_at(late, 70, a)]),
        (
            "A heard before and ending in the silence, B silent",
            (before, silent + 240),
            (silent, late),
            vec![on_at(before, 70, 100), off_at(silent + 240, 70, a)],
        ),
        ("both silent", (silent, late), (silent + 240, OPEN + 1_440), vec![]),
    ];
    for (what, first, second, want) in cases {
        let (s, on) = sequences(vec![of(70, first.0, first.1, a), of(70, second.0, second.1, b)]);
        plays(what, &s, on, span, &want);
        // And at the port, by a lane inside blocks: the same notes in the same order.
        let mut rig = Rig::new(with_lane(&s, on.group, span), 512);
        rig.play(6 * BAR);
        let sent: Vec<Vec<u8>> = rig.received().into_iter().filter(|m| m[0] & 0xE0 == 0x80 && m[1] == 70).collect();
        let want: Vec<Vec<u8>> = want.iter().map(|&(_, on, key, velocity)| vec![if on { 0x90 } else { 0x80 }, key, velocity]).collect();
        assert_eq!(sent, want, "{what}: the port");
    }
}

/// A locate into the middle of a note starts it there, on its state, as it always did: also where the
/// note began while a Mute lane silenced the track, when the track is heard at the landing. Landing in
/// the silence starts nothing, and the opening after it does not either. The same from Stop.
#[test]
fn a_locate_into_a_note_starts_it_where_the_track_is_heard() {
    let (s, on) = sequences(vec![note(70, 0, 2 * BAR_T + 960, 2 * BAR_T)]);
    let span = (CLOSE * TICK, OPEN * TICK);
    let (heard, silent, until) = (OPEN * TICK + 5_000, OPEN * TICK - 5_000, 6 * BAR);
    for frames in [97, 512] {
        for t in [on.hardware, on.group, on.vca, on.group_vca] {
            let lane = with_lane(&s, t, span);
            for from in [None, Some(BAR / 2)] {
                // Played from the top first, for a locate; at once from the landing, for a start.
                let to = |s: &Session, landing: i64| {
                    let played = from.unwrap_or(0);
                    let stretches: Vec<Stretch> = from.map(|f| (0, f, s.clone())).into_iter().chain([(landing, until, s.clone())]).collect();
                    (pushed(&stretches, frames), played)
                };
                let what = format!("a lane on {t:?}, played before {from:?}, blocks of {frames}");
                let (with_no_lane, played) = to(&s, heard);
                let off = 4 * BAR_T + 960;
                assert_eq!(notes(&with_no_lane), [(played, true, 70, 100), (played + off * TICK - heard, false, 70, 64)], "{what}: no lane");
                assert_eq!(to(&lane, heard).0, with_no_lane, "{what}: landing where it is heard");
                assert_eq!(notes(&to(&lane, silent).0), [], "{what}: landing in the silence");
            }
        }
    }
}
