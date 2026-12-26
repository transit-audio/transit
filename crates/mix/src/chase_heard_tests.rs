//! The chase of a track that becomes heard while playing ([`ExternalChase::start_heard`], #888),
//! driven directly: which channels it restores, whose notes wait on it, the pending chase it takes
//! over, and the one allowance of a block played in parts.
#![allow(clippy::unwrap_used)]

use super::super::tests::{BEAT, add_clip, ctrl, ext_block, ext_track_on, messages};
use super::*;
use transit_midi::CtrlEvent;

fn channel(c: u8) -> MidiOutChannel {
    MidiOutChannel::Channel(c)
}

/// `n` writes of CC 74 over the first beats, on `c`.
fn dense(n: i64, c: u8) -> Vec<CtrlEvent> {
    (0..n).map(|k| ctrl(k % 3_000, c, CtrlKind::Cc(74), (k % 128) as i32)).collect()
}

fn index(s: &Session, t: TrackId) -> u32 {
    s.tracks.iter().position(|x| x.id == t).unwrap() as u32
}

fn open(chase: &mut ExternalChase, s: &Session, t: TrackId, at: i64) {
    chase.start_heard(index(s, t), s.track(t).unwrap(), at);
}

/// Tracks A (channel 1) and B (channel 2) on one port, with a program each; `more` writes on A.
fn two(more: i64) -> (Session, TrackId, TrackId, u64) {
    let mut s = Session::default();
    let a = ext_track_on(&mut s, "Synth", channel(0));
    let b = ext_track_on(&mut s, "Synth", channel(1));
    let mut ctrls = dense(more, 0);
    ctrls.push(ctrl(0, 0, CtrlKind::Program, 9));
    add_clip(&mut s, a, 0, 16 * BEAT, ctrls);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(0, 1, CtrlKind::Program, 3)]);
    let key = port_key(&s.track(a).unwrap().midi_output).unwrap();
    (s, a, b, key)
}

#[test]
fn only_the_channels_the_opened_track_wrote_are_restored() {
    let (s, a, _, _) = two(0);
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    assert_eq!(messages(ext_block(&mut chase, &s, &mut [], 6 * BEAT)), [vec![0xC0, 9]]);
    assert!(!chase.pending());
    // On recorded channels: the channels its clips wrote, not every one it could write.
    let mut s = s;
    let r = ext_track_on(&mut s, "Synth", MidiOutChannel::AsRecorded);
    add_clip(&mut s, r, 0, 16 * BEAT, vec![ctrl(0, 4, CtrlKind::Cc(1), 7)]);
    open(&mut chase, &s, r, 6 * BEAT);
    assert_eq!(messages(ext_block(&mut chase, &s, &mut [], 6 * BEAT)), [vec![0xB4, 1, 7]]);
    // Nothing written in any clip: nothing to chase, and nothing waits.
    let n = ext_track_on(&mut s, "Synth", channel(0));
    add_clip(&mut s, n, 0, 16 * BEAT, Vec::new());
    open(&mut chase, &s, n, 6 * BEAT);
    assert!(!chase.pending());
}

#[test]
fn while_the_port_is_read_only_the_opened_tracks_notes_wait() {
    let (s, a, b, key) = two(20_000);
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    assert!(ext_block(&mut chase, &s, &mut [], 6 * BEAT).is_empty(), "the reading spans blocks");
    assert!(chase.reading(key) && chase.waits(key, 0, a.0), "A waits for its state");
    assert!(!chase.waits(key, 0, b.0) && !chase.waits(key, 1, b.0), "B does not, on either channel");
    let mut pos = 6 * BEAT;
    let mut sent = Vec::new();
    while chase.pending() {
        pos += 512;
        sent.extend(messages(ext_block(&mut chase, &s, &mut [], pos)));
    }
    assert_eq!(sent.len(), 2, "the program and the filter, once: {sent:?}");
    assert!(!chase.waits(key, 0, a.0));
}

/// More state than a block's allowance: from its first message to its last only the opened track's
/// notes wait; a track beside it on the same channel plays on.
#[test]
fn while_the_state_goes_out_over_several_blocks_only_the_opened_tracks_notes_wait() {
    let mut s = Session::default();
    let a = ext_track_on(&mut s, "Synth", MidiOutChannel::AsRecorded);
    let b = ext_track_on(&mut s, "Synth", channel(15));
    let numbers = (7..32u8).chain(64..80).filter(|n| *n != 32);
    let ctrls: Vec<CtrlEvent> = numbers.flat_map(|n| (0..16).map(move |c| ctrl(0, c, CtrlKind::Cc(n), 9))).collect();
    let all = ctrls.len();
    assert!(all > CHASE_PER_BLOCK, "{all} messages");
    add_clip(&mut s, a, 0, 16 * BEAT, ctrls);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(0, 15, CtrlKind::Program, 3)]);
    let key = port_key(&s.track(a).unwrap().midi_output).unwrap();
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    let first = messages(ext_block(&mut chase, &s, &mut [], 6 * BEAT)).len();
    assert_eq!(first, CHASE_PER_BLOCK);
    assert!(chase.pending() && chase.waits(key, 15, a.0), "A waits for the rest");
    assert!(!chase.waits(key, 15, b.0), "B does not");
    // Another track opened meanwhile takes the chase over; B still depends on none of it.
    let c = ext_track_on(&mut s, "Synth", channel(3));
    add_clip(&mut s, c, 0, 16 * BEAT, vec![ctrl(0, 3, CtrlKind::Program, 4)]);
    open(&mut chase, &s, c, 6 * BEAT + 512);
    assert!(chase.waits(key, 15, a.0) && chase.waits(key, 3, c.0));
    assert!(!chase.waits(key, 15, b.0), "B does not after the takeover either");
}

/// The output refuses one message and takes the rest: the port is named, for the opened track alone or,
/// at a jump, for all its tracks; a part in which all was taken names none.
#[test]
fn a_refused_restoration_names_its_port_until_the_next_part() {
    let (s, a, _, key) = two(3);
    let refusing = |chase: &mut ExternalChase, refuse: usize| {
        let mut offered = 0;
        chase.block(&s, &mut ExternalOwnership::for_chase_tests(&mut []), 6 * BEAT, 512, |_, _, _| {
            offered += 1;
            offered > refuse
        });
        offered
    };
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    assert_eq!(refusing(&mut chase, 1), 2, "the program and the filter");
    assert_eq!((chase.refusals(), chase.opened()), (&[(key, false)][..], &[a.0][..]));
    open(&mut chase, &s, a, 6 * BEAT);
    assert_eq!(refusing(&mut chase, 0), 2);
    assert!(chase.refusals().is_empty());
    chase.start(&s, Jump::Locate, 6 * BEAT);
    assert!(refusing(&mut chase, 1) > 1);
    assert_eq!(chase.refusals(), [(key, true)]);
}

/// Silenced again before its state was read: nothing of it goes, and nothing stays pending.
#[test]
fn a_track_silenced_again_while_its_port_is_read_sends_nothing() {
    let (mut s, a, _, _) = two(20_000);
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    assert!(ext_block(&mut chase, &s, &mut [], 6 * BEAT).is_empty());
    s.track_mut(a).unwrap().mixer.mute = true;
    chase.stop_heard(a.0);
    assert!(!chase.pending());
}

/// A locate's chase still owes channel 2 its state (its reading spans blocks) when the muted track A
/// on channel 1 is opened: the one chase restores both, from the new position.
#[test]
fn an_opening_takes_over_what_a_pending_jump_still_owes_its_port() {
    let (mut s, a, b, key) = two(0);
    add_clip(&mut s, b, 0, 16 * BEAT, dense(20_000, 1));
    s.track_mut(a).unwrap().mixer.mute = true;
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Start, 6 * BEAT);
    assert!(ext_block(&mut chase, &s, &mut [], 6 * BEAT).is_empty(), "still reading");
    s.track_mut(a).unwrap().mixer.mute = false;
    open(&mut chase, &s, a, 6 * BEAT + 512);
    assert!(chase.waits(key, 1, b.0), "B's channel is still owed the jump's state");
    let mut got = Vec::new();
    let mut pos = 6 * BEAT + 512;
    while chase.pending() {
        chase.block(&s, &mut ExternalOwnership::for_chase_tests(&mut []), pos, 512, |_, jump, r| {
            assert_eq!(jump, Jump::Locate, "playback runs: at the block's instant, not at once");
            got.push(r);
            true
        });
        pos += 512;
    }
    assert_eq!(got.len(), 3, "A's program, B's program and filter: {got:?}");
}

/// A block played in parts has one allowance of reading and of messages, whatever is opened in it.
#[test]
fn the_parts_of_a_block_share_its_allowance() {
    let mut s = Session::default();
    let mut tracks = Vec::new();
    for p in 0..8 {
        let t = ext_track_on(&mut s, &format!("P{p}"), channel(0));
        add_clip(&mut s, t, 0, 16 * BEAT, dense(3_000, 0));
        tracks.push(t);
    }
    let mut chase = ExternalChase::new();
    let before = chase_scanned_events();
    chase.next_block();
    for (k, &t) in tracks.iter().enumerate() {
        let at = 6 * BEAT + 64 * k as i64;
        open(&mut chase, &s, t, at);
        chase.part(&s, &mut ExternalOwnership::for_chase_tests(&mut []), at, 64, |_, _, _| true);
    }
    assert!(chase_scanned_events() - before <= CHASE_SCAN_PER_BLOCK as u64);
    assert!(chase.pending(), "the rest goes in later blocks");
}

/// While an opening's state is read, the bank and program group of its channels is named as still to
/// come, and what plays there meanwhile does not cancel it; on the channels of a jump's own chase a
/// program is held here, as before.
#[test]
fn a_neighbors_program_does_not_cancel_a_group_still_to_come() {
    let (s, a, _, key) = two(20_000);
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    assert!(ext_block(&mut chase, &s, &mut [], 6 * BEAT).is_empty());
    assert_eq!(chase.banks_to_come(key), (1, 1));
    assert!(!chase.hold_program(key, 0, 40, 1), "it goes to the output, which keeps it behind the group");
    chase.played(key, &[0xB0, 0, 5]);
    chase.played(key, &[0xC0, 40]);
    let mut pos = 6 * BEAT;
    let mut sent = Vec::new();
    while chase.pending() {
        pos += 512;
        sent.extend(messages(ext_block(&mut chase, &s, &mut [], pos)));
    }
    assert!(sent.contains(&vec![0xC0, 9]), "{sent:?}");
    assert_eq!(chase.banks_to_come(key), (0, 0));
    chase.start(&s, Jump::Locate, 6 * BEAT);
    assert!(ext_block(&mut chase, &s, &mut [], 6 * BEAT).is_empty());
    assert_eq!(chase.banks_to_come(key), (0, 3), "a jump's own");
    assert!(chase.hold_program(key, 0, 40, 1));
}

/// The same for a neighbor whose clip events have owners (after a tempo change while playing): what it
/// wrote since the opening is found by the reading, and does not cancel the group either.
#[test]
fn an_owned_program_since_the_opening_does_not_cancel_a_group_still_to_come() {
    let (mut s, a, _, _) = two(20_000);
    let c = ext_track_on(&mut s, "Synth", channel(0));
    // 50 samples after the opening.
    add_clip(&mut s, c, 0, 16 * BEAT, vec![ctrl(6 * 960 + 2, 0, CtrlKind::Program, 40)]);
    let mut own = [(c, MidiOwnership::for_chase_tests(true, 0))];
    let mut chase = ExternalChase::new();
    open(&mut chase, &s, a, 6 * BEAT);
    let mut pos = 6 * BEAT;
    let mut sent = messages(ext_block(&mut chase, &s, &mut own, pos));
    assert!(sent.is_empty(), "the reading spans blocks");
    while chase.pending() {
        pos += 512;
        sent.extend(messages(ext_block(&mut chase, &s, &mut own, pos)));
    }
    assert!(sent.contains(&vec![0xC0, 9]), "{sent:?}");
}

/// Laps of `frames` from `at`: the messages of each lap, `opens` made heard 512 samples into every one.
fn laps(chase: &mut ExternalChase, s: &Session, at: i64, blocks: i64, count: usize, opens: &[TrackId]) -> Vec<Vec<Vec<u8>>> {
    let lap = |_| {
        chase.start(s, Jump::Wrap, at);
        let mut sent = messages(ext_block(chase, s, &mut [], at));
        opens.iter().for_each(|&t| open(chase, s, t, at + 512));
        for k in 1..blocks {
            sent.extend(messages(ext_block(chase, s, &mut [], at + 512 * k)));
        }
        sent
    };
    (0..count).map(lap).collect()
}

/// Two ports, each with more to read than a lap has room for: both are restored, again and again, whether
/// the laps are one block or two, and whether or not a track of each is made heard inside every lap.
#[test]
fn a_loop_shorter_than_the_readings_completes_each_of_them() {
    let mut s = Session::default();
    let tracks = ["One", "Two"].map(|name| {
        let t = ext_track_on(&mut s, name, channel(u8::from(name == "Two")));
        let mut ctrls = dense(20_000, 0);
        ctrls.push(ctrl(0, 0, CtrlKind::Program, 9));
        add_clip(&mut s, t, 0, 16 * BEAT, ctrls);
        t
    });
    for (blocks, opens) in [(1, &tracks[..0]), (2, &tracks[..0]), (2, &tracks[..1]), (2, &tracks[..]), (3, &tracks[..])] {
        let mut chase = ExternalChase::new();
        let sent = laps(&mut chase, &s, 6 * BEAT, blocks, 60, opens);
        for (from, to) in [(0, 30), (30, 60)] {
            for program in [[0xC0, 9], [0xC1, 9]] {
                let some = sent[from..to].iter().flatten().any(|m| m[..] == program);
                assert!(some, "{program:x?} in laps {from} to {to} of {blocks} blocks, {} opened", opens.len());
            }
        }
    }
}

/// What was read before an edit is not carried into the next lap, nor a reading of another position.
#[test]
fn a_reading_is_carried_on_only_for_the_same_position_and_session() {
    let (s, ..) = two(20_000);
    let at = 6 * BEAT;
    let laps_until = |between: &dyn Fn(&mut ExternalChase)| {
        let mut chase = ExternalChase::new();
        (1..20).find(|_| {
            let sent = laps(&mut chase, &s, at, 1, 1, &[]).concat();
            between(&mut chase);
            sent.contains(&vec![0xC0, 9])
        })
    };
    assert!(laps_until(&|_| {}).is_some());
    assert_eq!(laps_until(&ExternalChase::edited), None);
    assert_eq!(laps_until(&|chase| chase.start(&s, Jump::Locate, at + 1)), None);
    assert_eq!(laps_until(&|chase| chase.restart(at)), None);
}

/// The channels the output keeps a neighbor's programs back on stay named when the port's chase begins
/// again: the latch of a recording, or a tempo re-anchor. A program held here instead would go with the
/// group, ahead of one the output has kept since before.
#[test]
fn a_chase_begun_again_still_leaves_programs_to_the_output() {
    let (s, a, _, key) = two(20_000);
    let at = 6 * BEAT;
    for again in [|c: &mut ExternalChase, t: &Track, at| c.start_track(t, at), |c: &mut ExternalChase, _: &Track, at| c.restart(at)] {
        let mut chase = ExternalChase::new();
        open(&mut chase, &s, a, at);
        assert!(ext_block(&mut chase, &s, &mut [], at).is_empty());
        again(&mut chase, s.track(a).unwrap(), at + 512);
        assert_eq!(chase.banks_to_come(key).0, 1);
        assert!(!chase.hold_program(key, 0, 40, 1));
    }
}

/// Where a clip selected a bank or program of its own after a jump, no group is to come: live input is not
/// told to wait for one.
#[test]
fn a_clips_own_program_after_a_jump_ends_the_wait_of_live_input() {
    let (s, _, _, key) = two(20_000);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 6 * BEAT);
    assert!(ext_block(&mut chase, &s, &mut [], 6 * BEAT).is_empty());
    assert_eq!(chase.banks_to_come(key).1 & 1, 1);
    chase.played(key, &[0xB0, 0, 5]);
    chase.played(key, &[0xC0, 40]);
    assert_eq!(chase.banks_to_come(key).1 & 1, 0);
}

/// The two ports of [`a_loop_shorter_than_the_readings_completes_each_of_them`], one's track made heard in
/// every lap, so the other's reading stands aside through the rest of the lap. A tempo re-anchor, or the
/// track's own clips moved, makes it a reading of something else: it does not go on.
#[test]
fn a_reading_standing_aside_is_dropped_when_its_position_means_something_else() {
    let mut s = Session::default();
    let tracks = ["One", "Two"].map(|name| {
        let t = ext_track_on(&mut s, name, channel(u8::from(name == "Two")));
        let mut ctrls = dense(20_000, 0);
        ctrls.push(ctrl(0, 0, CtrlKind::Program, 9));
        add_clip(&mut s, t, 0, 16 * BEAT, ctrls);
        t
    });
    let at = 6 * BEAT;
    let aside_after = |then: &dyn Fn(&mut ExternalChase)| {
        let mut chase = ExternalChase::new();
        laps(&mut chase, &s, at, 1, 1, &tracks[1..]);
        assert!(chase.aside.key(at).is_some(), "it stands aside");
        then(&mut chase);
        chase.aside.key(at).is_some()
    };
    assert!(aside_after(&|_| {}));
    assert!(!aside_after(&|chase| chase.restart(at)));
    assert!(!aside_after(&|chase| chase.start_track(s.track(tracks[0]).unwrap(), at)));
}
