//! Step 4.3 (#614, design b.5, point groups on the mix side): the reports of one track, stage, lane
//! and application that leave in one release form a group; `group_end` marks its last report; the
//! ring admits a group whole or not at all; the CR4 `ended` record and the CR5 cut record are set
//! only when the whole group was accepted.

use super::*;
use StampKind::{Applied, End, Start, Took};
use StampLane::{Mute, Volume};

/// A report of track 1 on `lane` about application `r` (play 0, its own source ordinal).
fn of(kind: StampKind, lane: StampLane, r: i64) -> WriteStamp {
    WriteStamp::new(kind, 1, TrackId(1), lane, r, SourceOrd::new(r))
}

/// Fills the ring until `free` slots are left.
fn fill(w: &mut StampWriter, free: usize) {
    while w.tx.slots() > free {
        w.tx.push(of(Took, Volume, 0)).unwrap();
    }
}

/// `xs` held, everything up to 128 rendered and presented.
fn held(w: &mut StampWriter, xs: &[WriteStamp]) {
    w.confirm.on = true;
    for x in xs {
        assert!(w.confirm.hold(*x));
    }
    w.confirm.rendered_to(128);
    w.confirm.presented_to(128);
}

/// Two lanes, one application (120) with a Start and an Applied on each, then each lane's End at
/// 127: per lane, the Start and the Applied are one group (the Applied ends it), each End a group of
/// one. The other lane's reports between them neither join nor end a group.
/// Negative control: every report a group of one: the Starts arrive with `group_end`.
#[test]
fn a_groups_last_report_on_its_lane_ends_it() {
    let (mut w, mut rx) = StampWriter::new();
    held(
        &mut w,
        &[of(Start, Volume, 120), of(Start, Mute, 120), of(Applied, Volume, 120), of(Applied, Mute, 120), of(End, Volume, 127), of(End, Mute, 127)],
    );
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    let shown: Vec<_> = got.iter().map(|x| (x.kind, x.lane, x.app.r, x.group_end)).collect();
    let mut volume: Vec<_> = shown.iter().filter(|x| x.1 == Volume).copied().collect();
    let mute: Vec<_> = shown.iter().filter(|x| x.1 == Mute).copied().collect();
    assert_eq!(volume, vec![(Start, Volume, 120, false), (Applied, Volume, 120, true), (End, Volume, 127, true)], "{shown:?}");
    volume.iter_mut().for_each(|x| x.1 = Mute);
    assert_eq!(mute, volume, "{shown:?}");
}

/// The ring has one free slot and the release's first group has two reports: none of it is
/// published (never a Start without its Applied), both are counted as dropped and every run is
/// broken; the group after it, a single End, fits no more either and is dropped the same way.
/// Negative control: admission per report: the Start goes alone.
#[test]
fn the_ring_admits_a_group_whole_or_not_at_all() {
    let (mut w, mut rx) = StampWriter::new();
    fill(&mut w, 1);
    held(&mut w, &[of(Start, Volume, 120), of(Applied, Volume, 120)]);
    let epoch = w.epoch;
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    assert!(got.iter().all(|x| x.kind == Took), "only the filler: {:?}", got.iter().filter(|x| x.kind != Took).collect::<Vec<_>>());
    assert_eq!(rx.dropped(), 2);
    assert!(w.epoch > epoch, "every run broken");
}

/// CR4 on acceptance: the writer's End at a kept block's last application (163) records that
/// block's boundary only when its group went to the ring. With no room it is dropped and nothing is
/// recorded (a later cut must not take the End as published); with room it is recorded.
/// Negative control: the record set when the End is held (before this step): recorded although
/// dropped.
#[test]
fn the_writers_end_is_recorded_only_when_its_group_is_accepted() {
    for room in [false, true] {
        let (mut w, mut rx) = StampWriter::new();
        w.confirm.on = true;
        w.confirm.note(evidence(100, 1_000, 5, 7));
        let ev = EvRef { slot: 0, generation: 1 };
        fill(&mut w, usize::from(room));
        assert!(w.push(of(End, Volume, 163).of_application(0, 163, ev)));
        w.confirm.rendered_to(164);
        w.confirm.presented_to(164);
        w.release();
        let mut got = Vec::new();
        rx.drain(&mut got);
        assert_eq!(w.confirm.kept(ev).map(|e| e.ended), Some(u8::from(room)), "room {room}");
    }
}

/// CR5 on acceptance: a Locate's cut End (at 31, from the kept block) records the cut made at its
/// application only when its group went to the ring.
/// Negative control: the record set when the cut is made, before the ring took it.
#[test]
fn a_cut_is_recorded_only_when_its_group_is_accepted() {
    for room in [false, true] {
        let (mut w, mut rx) = StampWriter::new();
        w.confirm.on = true;
        w.confirm.note(evidence(0, 0, 1, 1));
        w.confirm.rendered_to(64);
        w.confirm.presented_to(32);
        w.discard_unpresented();
        fill(&mut w, usize::from(room));
        w.release();
        let mut got = Vec::new();
        rx.drain(&mut got);
        let ev = EvRef { slot: 0, generation: 1 };
        assert_eq!(w.confirm.kept(ev).map(|e| e.cut[0][0]), Some(if room { 32 } else { 0 }), "room {room}");
    }
}
