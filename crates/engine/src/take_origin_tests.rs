//! ADR 0073 amendment 2026-12-13, 4.2 and 4.3: every row of the matrix, the agreement rule and
//! `Q(n)` at converted rates.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::take_placement::ResolvedPlacement;
use transit_audio_io::take_origin::Fault;
use transit_model::PassId;

const PASS: u128 = 0x0123_4567_89AB_CDEF_0011_2233_4455_6677;

fn plan() -> Recording {
    let take = Take {
        placement: Some(ResolvedPlacement::ZERO),
        press_lead: vec![LeadPiece { at: 47_000, len: 1_000 }],
        press_frames: Some(1_000),
        ..Take::new(TrackId(42), PathBuf::from("Take_01.wav"), 1)
    };
    Recording {
        rate: 48_000,
        takes: vec![take],
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        midi_expected: false,
        latch_id: Some(LatchId { transport: 7, output_frame: 123_456 }),
        ..Recording::new(48_000)
    }
}

fn origin() -> TakeOrigin {
    TakeOrigin {
        flags: flags::FINALIZED,
        pass: PASS.to_le_bytes(),
        member: 0,
        session_rate: 48_000,
        latch: 48_000,
        lead_frames: 1_000,
        transport: 7,
        latch_output_frame: 123_456,
        track: 42,
        file_rate: 48_000,
    }
}

fn run(plan: &Recording, o: Origin) -> Outcome {
    reconcile(plan, 0, &plan.takes[0], o, 48_000)
}

fn placed(out: Outcome) -> Placed {
    match out {
        Outcome::Place(p) => p,
        other => panic!("expected placement, got {other:?}"),
    }
}

/// The linear lead from the verified latch: `latch − Q(L)` (the shift applies once, in placement).
fn linear(latch: Samples, len: Samples) -> Vec<LeadPiece> {
    vec![LeadPiece { at: latch - len, len }]
}

#[test]
fn matching_evidence_places_by_the_plans_pieces_exactly() {
    let p = placed(run(&plan(), Origin::Verified(origin())));
    assert_eq!(
        p,
        Placed { press_lead: plan().takes[0].press_lead.clone(), press_frames: Some(1_000), latch: Some(48_000), approximate: false, note: None }
    );
    // Pieces across a wrap keep their positions.
    let mut wrap = plan();
    wrap.takes[0].press_lead = vec![LeadPiece { at: 95_400, len: 600 }, LeadPiece { at: 47_600, len: 400 }];
    let p = placed(run(&wrap, Origin::Verified(origin())));
    assert_eq!((p.press_lead, p.approximate), (wrap.takes[0].press_lead.clone(), false));
}

#[test]
fn disagreeing_or_absent_pieces_give_the_files_lead_linearly_marked() {
    let est = |p: &Recording| placed(run(p, Origin::Verified(origin())));
    let want = Placed { press_lead: linear(48_000, 1_000), press_frames: Some(1_000), latch: Some(48_000), approximate: true, note: Some(ESTIMATED) };
    // Pieces absent.
    let mut none = plan();
    none.takes[0].press_lead.clear();
    none.takes[0].press_frames = None;
    assert_eq!(est(&none), want, "pieces absent");
    // Another lead length (the pieces sum to its Q, still not this file's).
    let mut other = plan();
    other.takes[0].press_frames = Some(900);
    other.takes[0].press_lead = vec![LeadPiece { at: 47_100, len: 900 }];
    assert_eq!(est(&other), want, "another raw lead");
    // The same lengths against another transport run, or another latch frame: stale.
    let mut stale = plan();
    stale.latch_id = Some(LatchId { transport: 8, output_frame: 123_456 });
    assert_eq!(est(&stale), want, "another transport");
    stale.latch_id = Some(LatchId { transport: 7, output_frame: 123_457 });
    assert_eq!(est(&stale), want, "another latch frame");
    // The plan's start is the requested position, not the latch (finding C): the file's latch wins.
    let mut requested = plan();
    requested.start = 47_990;
    assert_eq!(est(&requested), want, "a plan start that is not the verified latch");
    // The plan says the lead was dropped: the lead the file holds is kept.
    let mut dropped = plan();
    dropped.takes[0].press_dropped = true;
    assert_eq!(est(&dropped), want, "plan says dropped");
    // Pieces whose sum is right but one of them empty.
    let mut hollow = plan();
    hollow.takes[0].press_lead = vec![LeadPiece { at: 40_000, len: 0 }, LeadPiece { at: 47_000, len: 1_000 }];
    assert_eq!(est(&hollow), want, "an empty piece");
}

/// The file says that it is not placed (#846): no plan places it, agreeing or not.
#[test]
fn a_take_whose_file_says_not_placed_is_never_placed() {
    let o = TakeOrigin { flags: flags::FINALIZED | flags::PRESS_LOST | flags::NOT_PLACED, lead_frames: 0, ..origin() };
    let mut none = plan();
    none.takes[0].press_lead.clear();
    none.takes[0].press_frames = Some(0);
    for plan in [none, plan()] {
        assert!(matches!(run(&plan, Origin::Verified(o)), Outcome::Unplaced(_)));
    }
}

#[test]
fn a_zero_lead_places_from_the_latch_and_says_why() {
    let zero = TakeOrigin { flags: flags::FINALIZED | flags::ZERO_LEAD, lead_frames: 0, ..origin() };
    let mut none = plan();
    none.takes[0].press_lead.clear();
    none.takes[0].press_frames = Some(0);
    let exact = Placed { press_lead: Vec::new(), press_frames: Some(0), latch: Some(48_000), approximate: false, note: None };
    assert_eq!(placed(run(&none, Origin::Verified(zero))), exact, "a genuine zero");
    // The plan names a positive lead the file does not hold (P1 against a zero): never trusted.
    let p = placed(run(&plan(), Origin::Verified(zero)));
    assert_eq!((p.press_lead, p.latch, p.approximate), (Vec::new(), Some(48_000), true), "P1 never over the file's zero");
    // The press lost.
    let lost = TakeOrigin { flags: flags::FINALIZED | flags::PRESS_LOST, lead_frames: 0, ..origin() };
    let p = placed(run(&none, Origin::Verified(lost)));
    assert_eq!((p.press_lead.len(), p.approximate, p.note), (0, true, Some(LOST)));
    // A degraded clock alone: approximate, no loss said.
    let degraded = TakeOrigin { flags: zero.flags | flags::DEGRADED_CLOCK, ..zero };
    let p = placed(run(&none, Origin::Verified(degraded)));
    assert_eq!((p.approximate, p.note), (true, None));
}

#[test]
fn a_shortened_lead_says_its_beginning_was_unavailable() {
    let short = TakeOrigin { flags: flags::FINALIZED | flags::SHORTENED, ..origin() };
    let p = placed(run(&plan(), Origin::Verified(short)));
    // The lead the file holds agrees with the plan's pieces: it lies where it was played, though it is
    // not all there.
    assert_eq!((p.press_lead, p.approximate, p.note), (plan().takes[0].press_lead.clone(), false, Some(SHORTENED)));
    let degraded = TakeOrigin { flags: short.flags | flags::DEGRADED_CLOCK, ..short };
    assert!(placed(run(&plan(), Origin::Verified(degraded))).approximate, "its latch was estimated");
    let mut none = plan();
    none.takes[0].press_lead.clear();
    let p = placed(run(&none, Origin::Verified(short)));
    assert_eq!((p.press_lead, p.approximate, p.note), (linear(48_000, 1_000), true, Some(SHORTENED_ESTIMATED)));
}

#[test]
fn another_pass_or_member_is_never_placed_by_this_plan() {
    for o in [TakeOrigin { pass: (PASS + 1).to_le_bytes(), ..origin() }, TakeOrigin { member: 1, ..origin() }, TakeOrigin { track: 43, ..origin() }] {
        assert!(matches!(run(&plan(), Origin::Verified(o)), Outcome::Unplaced(_)), "{o:?}: same lengths, another take");
    }
    // A plan without an identity cannot be matched.
    let mut anon = plan();
    anon.pass_id = None;
    assert!(matches!(run(&anon, Origin::Verified(origin())), Outcome::Unplaced(_)));
}

#[test]
fn an_unverified_origin_never_applies_the_plans_pieces() {
    let unverified = Placed { approximate: true, note: Some(UNVERIFIED), ..Placed::default() };
    for o in [Origin::Pending, Origin::Unverified(Fault::Checksum), Origin::Unverified(Fault::Duplicate), Origin::Absent] {
        // Absent counts as unverified only where the pass expected the chunk (press_format).
        assert_eq!(placed(run(&plan(), o)), unverified, "{o:?}: kept from the latch, marked, no pieces");
        let mut no_latch = plan();
        no_latch.latch_id = None;
        assert!(matches!(run(&no_latch, o), Outcome::Unplaced(_)), "{o:?}: no trustworthy anchor: kept unplaced");
    }
    // A pending descriptor is never a confirmed zero: never placed exact.
    assert!(placed(run(&plan(), Origin::Pending)).approximate);
}

#[test]
fn a_legacy_take_places_as_its_plan_says() {
    let mut legacy = plan();
    legacy.press_format = false;
    assert_eq!(run(&legacy, Origin::Absent), Outcome::AsPlanned);
}

#[test]
fn q_rounds_to_the_nearest_session_sample_in_both_directions() {
    for (n, up, down) in [(1, 1, 1), (147, 160, 135), (1_000, 1_088, 919), (1_919, 2_089, 1_763), (4_410, 4_800, 4_052)] {
        assert_eq!(q(n, 44_100, 48_000), up, "{n} frames at 44.1 kHz in a 48 kHz session");
        assert_eq!(q(n, 48_000, 44_100), down, "{n} frames at 48 kHz in a 44.1 kHz session");
    }
    assert_eq!(q(u64::MAX, 1, 48_000), Samples::MAX, "saturates, never wraps");
    assert_eq!(q(5, 0, 48_000), 240_000, "a zero file rate is read as one, never a division by zero");
}

#[test]
fn a_converted_rate_lead_agrees_at_its_q() {
    // 1,919 frames at 44.1 kHz under a 48 kHz session: 2,089 session samples (2.4).
    let o = TakeOrigin { lead_frames: 1_919, file_rate: 44_100, ..origin() };
    let mut p = plan();
    p.rate = 44_100;
    p.takes[0].press_frames = Some(1_919);
    p.takes[0].press_lead = vec![LeadPiece { at: 48_000 - 2_089, len: 2_089 }];
    assert!(!placed(run(&p, Origin::Verified(o))).approximate);
    p.takes[0].press_lead = vec![LeadPiece { at: 48_000 - 1_919, len: 1_919 }];
    let est = placed(run(&p, Origin::Verified(o)));
    assert_eq!((est.press_lead, est.approximate), (linear(48_000, 2_089), true), "raw frames are not session samples");
}

/// A take that is placed is never called unplaced because a part of it is in another file: the
/// sentence says which part, how much, and where it is or that it is lost, and only what is true.
#[test]
fn a_part_that_is_not_in_the_take_is_said_with_its_size_and_its_place() {
    let file = PathBuf::from("Audio Files/Vox_01 unplaced.wav");
    let apart = Apart { placed: true, beginning: true, frames: 3_840, rate: 48_000, file: Some(file.clone()), held: 3_840, known: true };
    let shown = file.display();
    assert_eq!(
        apart_text(&apart),
        format!("The take was placed, but its first 3840 frames (80 ms) are not in it. They were kept in a separate file at {shown}.")
    );
    assert_eq!(
        apart_text(&Apart { beginning: false, held: 960, ..apart.clone() }),
        format!(
            "The take was placed, but its last 3840 frames (80 ms) are not in it. 2880 frames (60 ms) of them are lost; the others were kept in a separate file at {shown}."
        )
    );
    assert_eq!(
        apart_text(&Apart { placed: false, file: None, held: 0, ..apart.clone() }),
        "The take's file does not hold everything: its first 3840 frames (80 ms) are not in it. They are lost: they could not be written."
    );
    // Where the recording began is not known: what is counted is said, and that more may be missing.
    let said = apart_text(&Apart { known: false, ..apart });
    assert!(said.contains("3840 frames (80 ms)") && said.ends_with(" Whether more of it is missing is not known."), "{said}");
}
