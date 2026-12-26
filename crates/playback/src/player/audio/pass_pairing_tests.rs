//! The table of open notes: each rule on its own, and any traffic against the true list of attacks.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;

/// A pause under way, then what `pause` does in it, then the restart.
fn restarted(pause: impl FnOnce(&mut Pairing)) -> Pairing {
    let mut p = Pairing::new();
    p.boundary(true);
    p.boundary(false);
    pause(&mut p);
    p.boundary(true);
    p
}

#[test]
fn a_note_and_its_release_in_one_part_belong_together_and_overlaps_are_paired_as_ever() {
    let mut p = Pairing::new();
    p.boundary(true);
    assert_eq!((p.attack(0, 0, 60), p.release(0, 0, 60)), (Attack::Note, Release::Ends));
    assert_eq!((p.attack(0, 0, 60), p.attack(0, 0, 60)), (Attack::Note, Attack::Note));
    assert_eq!((p.release(0, 0, 60), p.release(0, 0, 60), p.release(0, 0, 60)), (Release::Ends, Release::Ends, Release::Nothing));
}

/// A note held over a stop ended with its part: its release in the next one ends nothing.
#[test]
fn a_release_after_the_restart_of_a_note_from_before_it_ends_nothing() {
    let mut p = Pairing::new();
    p.boundary(true);
    assert_eq!(p.attack(0, 0, 60), Attack::Note);
    p.boundary(false);
    p.boundary(true);
    assert_eq!(p.release(0, 0, 60), Release::Nothing);
    assert_eq!((p.attack(0, 0, 60), p.release(0, 0, 60)), (Attack::Note, Release::Ends), "the key is at rest again");
}

/// A note played in a pause, released after the restart: before, during and after a new note on its key,
/// and never.
#[test]
fn the_release_of_a_note_played_in_a_pause_never_ends_a_new_one() {
    let held = |p: &mut Pairing| assert_eq!(p.attack(2, 9, 60), Attack::Note);
    // Before the new note.
    let mut p = restarted(held);
    assert_eq!(p.release(2, 9, 60), Release::Nothing);
    assert_eq!((p.attack(2, 9, 60), p.release(2, 9, 60)), (Attack::Note, Release::Ends));
    // During it, or after it: the two releases cannot be told apart.
    let mut p = restarted(held);
    assert_eq!(p.attack(2, 9, 60), Attack::Unplaced);
    assert_eq!((p.release(2, 9, 60), p.release(2, 9, 60)), (Release::Nothing, Release::Nothing));
    assert_eq!((p.attack(2, 9, 60), p.release(2, 9, 60)), (Attack::Note, Release::Ends), "nothing is open: told apart again");
    // Never: until something clears the key, no note on it is placed. Its neighbors are.
    let mut p = restarted(held);
    for _ in 0..3 {
        assert_eq!((p.attack(2, 9, 60), p.release(2, 9, 60)), (Attack::Unplaced, Release::Nothing));
    }
    assert_eq!((p.attack(2, 9, 61), p.attack(2, 8, 60), p.attack(3, 9, 60)), (Attack::Note, Attack::Note, Attack::Note));
    p.clear_channel(2, 9);
    assert_eq!((p.attack(2, 9, 60), p.release(2, 9, 60)), (Attack::Note, Release::Ends));
}

/// What arrived with the master's start is taken into the part with its release.
#[test]
fn a_note_taken_into_the_part_is_ended_by_its_release() {
    let mut p = restarted(|p| {
        let _ = p.attack(0, 0, 60);
        let _ = (p.attack(0, 0, 62), p.attack(0, 0, 62));
    });
    p.taken_into_part(0, 0, 60);
    p.taken_into_part(0, 0, 62);
    p.taken_into_part(0, 0, 64);
    assert_eq!(p.release(0, 0, 60), Release::Ends);
    assert_eq!(p.release(0, 0, 62), Release::Nothing, "two were open: which one was taken cannot be told");
    assert_eq!(p.release(0, 0, 64), Release::Nothing);
}

/// 128 attacks on one key in a pause and 127 releases: the count says none is open, one is. Its release,
/// after the restart and a new note, must not end the new note. The key is told apart again only by a clear.
#[test]
fn a_key_with_more_attacks_than_can_be_counted_stays_ambiguous_until_it_is_cleared() {
    let overflow = |p: &mut Pairing| {
        for _ in 0..128 {
            let _ = p.attack(5, 3, 60);
        }
        for _ in 0..127 {
            assert_eq!(p.release(5, 3, 60), Release::Nothing);
        }
    };
    let clears: [fn(&mut Pairing); 3] = [|p| p.clear_channel(5, 3), |p| p.clear_input(5), Pairing::clear];
    for clear in clears {
        let mut p = restarted(overflow);
        assert_eq!(p.attack(5, 3, 60), Attack::Unplaced, "not placed, and reported");
        assert_eq!(p.release(5, 3, 60), Release::Nothing, "the pause's last release");
        assert_eq!(p.release(5, 3, 60), Release::Nothing);
        for _ in 0..200 {
            assert_eq!((p.attack(5, 3, 60), p.release(5, 3, 60)), (Attack::Unplaced, Release::Nothing));
        }
        clear(&mut p);
        assert_eq!((p.attack(5, 3, 60), p.release(5, 3, 60)), (Attack::Note, Release::Ends));
    }
    // Within one part too.
    let mut p = Pairing::new();
    p.boundary(true);
    for _ in 0..127 {
        assert_eq!(p.attack(5, 3, 60), Attack::Note);
    }
    assert_eq!(p.attack(5, 3, 60), Attack::Unplaced);
    assert_eq!(p.release(5, 3, 60), Release::Nothing);
}

/// Each clear reaches what it names and nothing beside it, wherever in the table that lies.
#[test]
fn a_clear_reaches_its_own_keys_only() {
    let all = |p: &mut Pairing| {
        for (input, channel, key) in [(0, 0, 0), (0, 15, 127), (63, 0, 0), (63, 15, 127)] {
            let _ = p.attack(input, channel, key);
        }
    };
    let open = |p: &mut Pairing| [(0, 0, 0), (0, 15, 127), (63, 0, 0), (63, 15, 127)].map(|(i, c, k)| p.release(i, c, k) == Release::Ends);
    let mut p = Pairing::new();
    p.boundary(true);
    all(&mut p);
    p.clear_channel(0, 15);
    assert_eq!(open(&mut p), [true, false, true, true]);
    all(&mut p);
    p.clear_input(63);
    assert_eq!(open(&mut p), [true, true, false, false]);
    all(&mut p);
    p.clear();
    assert_eq!(open(&mut p), [false; 4]);
    // What there is not is never placed, and touches nothing.
    for (input, channel, key) in [(64, 0, 0), (u16::MAX, 0, 0), (0, 16, 0), (0, 0, 128)] {
        assert_eq!((p.attack(input, channel, key), p.release(input, channel, key)), (Attack::Unplaced, Release::Nothing));
        p.clear_channel(input, channel);
        p.clear_input(input);
    }
    assert!(p.keys.iter().all(|k| *k == Key::default()));
}

/// Any traffic on a few keys, with boundaries, clears and long runs of attacks, against the true list of
/// attacks open. A release ends one of them, which one nobody knows: so the table may say that a note is
/// ordinary, or that a release ends one, only when every attack open is of the present stretch.
#[test]
fn a_note_is_never_placed_while_an_attack_of_another_stretch_is_open() {
    let mut p = Pairing::new();
    let mut open: [Vec<u32>; 3] = Default::default();
    let mut rng = 0x2545_f491_4f6c_dd1du64;
    let mut below = move |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) % n
    };
    let (mut stretch, mut in_part, mut run) = (0u32, false, (0u8, 0u64, true));
    let (mut placed, mut unplaced, mut ended, mut overflowed) = (0, 0, 0, 0);
    for _ in 0..400_000 {
        if run.1 == 0 {
            // A run of one kind of message on one key.
            let long = below(40) == 0;
            run = (u8::try_from(below(3)).unwrap(), if long { below(160) } else { below(4) } + 1, below(2) == 0);
        }
        run.1 -= 1;
        let (key, on) = (run.0, run.2);
        let list = &mut open[usize::from(key)];
        if on {
            let known = list.iter().all(|s| *s == stretch) && (in_part || list.is_empty()) && list.len() < 127;
            let attack = p.attack(7, 7, key);
            assert!(attack == Attack::Unplaced || known, "stretch {stretch}: placed over {list:?}");
            overflowed += usize::from(list.len() == 127);
            list.push(stretch);
            if attack == Attack::Note { placed += 1 } else { unplaced += 1 }
        } else {
            let release = p.release(7, 7, key);
            assert!(
                release == Release::Nothing || (!list.is_empty() && list.iter().all(|s| *s == stretch)),
                "stretch {stretch}: ends one of {list:?}"
            );
            ended += usize::from(release == Release::Ends);
            if !list.is_empty() {
                let which = usize::try_from(below(list.len() as u64)).unwrap();
                list.swap_remove(which);
            }
        }
        match below(400) {
            0..=9 => {
                in_part = !in_part;
                stretch += 1;
                p.boundary(in_part);
            }
            10 => {
                p.clear_channel(7, 7);
                open.iter_mut().for_each(Vec::clear);
            }
            _ => {}
        }
    }
    assert!(placed > 10_000 && unplaced > 10_000 && ended > 10_000 && overflowed > 50, "{placed} {unplaced} {ended} {overflowed}");
}

#[test]
fn the_table_is_half_a_mebibyte() {
    assert_eq!(std::mem::size_of_val(&*Pairing::new().keys), 512 * 1024);
}
