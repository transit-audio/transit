//! ADR 0073 amendment 2026-12-13, test 8.1 (the crash-prefix enumeration), group 1 rerun at a
//! nonzero shift (S5's S6 precondition "every enumeration group rerun at a nonzero injected shift"):
//! a punch in on the fly recorded from an External Instrument's return (ADR 0073 amendment
//! 2026-12-16), its take placed by `s = max(0, C − T)` = 240 samples. Every prefix of the writes the
//! REAL take writer makes is crossed with every plan the host can have on disk at that point and
//! recovered through the real autosave recovery.
//!
//! The plans are the ones the host writes for such a take (host/external_return.rs, host/press.rs):
//! prepared (reference SENT, shift not latched yet); the writer's decision landed before the shift
//! (`T` not known yet); the shift latched before the decision; both, the press lead's pieces not yet
//! (they are written only once every shift is latched, walked back by the take's own shift); all
//! three (what Stop places); and the disagreeing plans of group 1 (a wrong length, a stale latch,
//! another pass) and none.
//!
//! The oracle is the live take's placement: a returned frame the file holds at file frame `f` lands
//! at `latch − s − L + f` whenever the plan carries the shift (the take with its press lead and the
//! shift's stretch between them: one clip from file offset 0), and at `latch − L + f` with the
//! missing-shift sentence when the crash came before the shift was written (rule 3.12). Every frame
//! the file holds is placed once; what is said, once.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{
    BOUNDARY, CHANNELS, Desc, LATCH, LEAD, OTHER_PASS, OUTPUT_FRAME, PASS, Plan as AudioPlan, RATE, SCRIPT, TRANSPORT, crash_points, named, prefix,
    recover_with, recovered_lead_said, samples_hold, state, vox_id, writes,
};
use transit_audio_io::take_origin::flags;
use transit_engine::io::{Recording, Take};
use transit_engine::take_placement::{LatchId, LeadPiece, Reference, ResolvedPlacement};
use transit_model::PassId;
use transit_playback::record::press::PressDecision;
use transit_playback::record::write_log::Step;

/// The take's latched shift: the sent-* fixtures' manual 5 ms at 48 kHz with no round trip.
pub(crate) const SHIFT: i64 = 240;

const ESTIMATED: &str = transit_engine::take_placement::PRESS_ESTIMATED_NOTE;

/// What a crash-recovered take of `reference` whose shift was not written says, counted: a return
/// (SENT) its own sentence (rule 3.12 in the terms of the amendment of 2026-12-16) and never the
/// plug-in-delay one; a HEARD take the plug-in-delay sentence (rule 3.12) and never the return's.
fn missing_said(reference: Reference, said: &[String]) -> usize {
    use transit_engine::take_placement::{MISSING_SHIFT_NOTE, RETURN_RECOVERED_NOTE};
    let (own, other) =
        if reference == Reference::Sent { (RETURN_RECOVERED_NOTE, MISSING_SHIFT_NOTE) } else { (MISSING_SHIFT_NOTE, RETURN_RECOVERED_NOTE) };
    assert!(!said.iter().any(|m| m.as_str() == other), "not the other reference's sentence: {said:?}");
    said.iter().filter(|m| m.as_str() == own).count()
}

/// The plans the host can have on disk for a return take at a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Prepared: reference SENT, the shift not latched (`None`), no latch, no lead.
    Prepared,
    /// The writer's decision landed (latch identity, raw lead), the shift not yet (`T` unknown).
    Unlatched,
    /// The shift latched, the decision not yet.
    ShiftOnly,
    /// The decision and the shift, the pieces not yet.
    DecisionOnly,
    /// Everything: the decision, the shift and the pieces walked back by it (what Stop places).
    Decided,
    /// As decided, a lead one frame longer.
    WrongLength,
    /// As decided, another transport run's latch.
    StaleLatch,
    /// As decided, another pass.
    OtherPass,
    /// No plan.
    Missing,
}

pub(crate) const PLANS: [Plan; 9] = [
    Plan::Prepared,
    Plan::Unlatched,
    Plan::ShiftOnly,
    Plan::DecisionOnly,
    Plan::Decided,
    Plan::WrongLength,
    Plan::StaleLatch,
    Plan::OtherPass,
    Plan::Missing,
];

impl Plan {
    /// The shift is in the plan.
    fn latched(self) -> bool {
        !matches!(self, Plan::Prepared | Plan::Unlatched)
    }

    /// The writer's decision is in the plan.
    fn decided(self) -> bool {
        !matches!(self, Plan::Prepared | Plan::ShiftOnly | Plan::Missing)
    }
}

/// The plan `kind` for `take` placed by `reference`, its decision naming `lead` frames.
pub(crate) fn plan(kind: Plan, reference: Reference, take: Take, lead: u64) -> Option<Recording> {
    let len = i64::try_from(lead).unwrap() + i64::from(kind == Plan::WrongLength);
    let mut take = take;
    take.placement = Some(ResolvedPlacement { reference: Some(reference), shift: kind.latched().then_some(SHIFT) });
    if kind.decided() {
        take.press_frames = Some(lead + u64::from(kind == Plan::WrongLength));
        if len > 0 && kind != Plan::DecisionOnly && kind.latched() {
            // The host walks the lead back by the take's own shift (host/press.rs).
            take.press_lead = vec![LeadPiece { at: LATCH - SHIFT - len, len }];
        }
    }
    let pass = if kind == Plan::OtherPass { OTHER_PASS } else { PASS };
    let transport = if kind == Plan::StaleLatch { TRANSPORT + 1 } else { TRANSPORT };
    (kind != Plan::Missing).then(|| Recording {
        takes: vec![take],
        rate: RATE,
        count_in: Some(0),
        pass_id: Some(PassId::from_bits(pass)),
        press_format: true,
        latch_id: kind.decided().then_some(LatchId { transport, output_frame: OUTPUT_FRAME }),
        ..Recording::new(if kind.decided() { LATCH } else { crate::crash_enum_audio_tests::ESTIMATE })
    })
}

/// The decision a punch from the return writes: its lead `lead` frames, `extra` flags.
pub(crate) fn decision(lead: u64, extra: u16) -> PressDecision {
    PressDecision { flags: flags::FINALIZED | extra, lead_frames: lead, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME }
}

/// Every crash point of `steps` crossed with every plan of `plans` for a take placed by `reference`
/// (a return's SENT, or HEARD at the same shift), checked against the live take's placement; returns the recoveries made and the complete frame counts the finalized descriptor
/// reached, ascending, each once.
pub(crate) fn enumerate(tag: &str, reference: Reference, decision: &PressDecision, steps: &[Step], plans: &[Plan]) -> (usize, Vec<u64>) {
    let calls = writes(vox_id(), decision, steps);
    let mut n = 0;
    let mut reached = Vec::new();
    for (k, torn) in crash_points(&calls) {
        let file = prefix(&calls, k, torn);
        let (desc, frames) = state(&calls, &file);
        if desc == Desc::Final && !reached.contains(&frames) {
            reached.push(frames);
        }
        for &kind in plans {
            let t = format!("{tag}-{k}-{}-{kind:?}", torn.unwrap_or(0));
            let bytes = (k > 0 || torn.is_some()).then_some(file.as_slice());
            let r = recover_with(&t, bytes, |vox, path| plan(kind, reference, Take::new(vox, path, CHANNELS), decision.lead_frames));
            let ctx = format!("{t}: descriptor {desc:?}, {frames} frames: recovered {r:?}");
            let ctx = ctx.as_str();
            n += 1;
            if desc != Desc::NoHeader {
                assert!(r.after.is_some(), "the take file is kept: {ctx}");
            }
            let placeable = desc == Desc::Final && frames > 0 && !matches!(kind, Plan::OtherPass | Plan::Missing);
            if !placeable {
                assert!(r.clips.is_empty(), "no clip is invented: {ctx}");
                if frames > 0 {
                    let audio_kind = if kind == Plan::Missing { AudioPlan::Missing } else { AudioPlan::Decided };
                    assert!(named(&r, audio_kind), "the kept file is said with its path and listed once: {ctx}");
                }
                continue;
            }
            let lead = i64::try_from(decision.lead_frames).unwrap();
            let shift = if kind.latched() { SHIFT } else { 0 };
            let f = i64::try_from(frames).unwrap();
            // With no press lead the take's origin is the frame placed at the latch: what came
            // before it (the shift's stretch) is hidden lead (rule 3.3), unless that is all there is.
            let want = if lead == 0 && f > shift { vec![(LATCH, f - shift, shift)] } else { vec![(LATCH - shift - lead, f, 0)] };
            assert_eq!(r.clips, want, "placed as the live take is: {ctx}");
            assert!(samples_hold(&r, frames), "the recovered samples are the ones written: {ctx}");
            assert!(r.refused.is_none(), "{ctx}");
            assert_eq!(
                missing_said(reference, &r.said),
                usize::from(!kind.latched()),
                "the missing shift said exactly when it was not written: {ctx}"
            );
            let once = |s: &str| r.said.iter().filter(|m| m.as_str() == s).count();
            let lost = decision.flags & flags::PRESS_LOST != 0;
            if lost {
                assert_eq!(once(transit_engine::take_placement::PRESS_LEAD_LOST_NOTE), 1, "the loss is said once: {ctx}");
            } else {
                assert_eq!(once(ESTIMATED), usize::from(kind != Plan::Decided), "estimated once exactly without the agreeing plan: {ctx}");
                // The punch point is the frame placed at the latch: `s` after the lead in the file.
                let punch = decision.lead_frames + u64::try_from(shift).unwrap();
                recovered_lead_said(&r.said, f, RATE, frames, punch, ctx);
            }
        }
    }
    reached.sort_unstable();
    (n, reached)
}

/// Group 1's script (256/320-frame blocks) at the return's shift: every prefix against every plan.
#[test]
fn every_prefix_of_a_shifted_return_punch_recovers_where_the_live_take_lands() {
    let (n, reached) = enumerate("ret", Reference::Sent, &decision(LEAD, 0), &SCRIPT, &PLANS);
    assert_eq!(reached, vec![0, 128, 256, 384, 512, 640, 768, 896, 1_024, 1_152, 1_280, 1_440, 1_600], "the complete frame counts reached");
    assert_eq!(n, 26 * PLANS.len(), "26 crash points against every plan (exact)");
}

/// Group 1's latch-crossing script at the return's shift (F = L − 1, L, L + 1).
#[test]
fn every_prefix_of_a_shifted_return_punch_crossing_the_latch_recovers_where_the_live_take_lands() {
    let (n, reached) = enumerate("ret-edge", Reference::Sent, &decision(LEAD, 0), &BOUNDARY, &PLANS);
    assert_eq!(reached, vec![0, 372, 744, 872, LEAD - 1, LEAD, LEAD + 1, 1_301, 1_600], "the complete frame counts reached");
    assert_eq!(n, 19 * PLANS.len(), "19 crash points against every plan (exact)");
}

/// The script that crosses the end of the shift's stretch one frame at a time: the file ends at
/// `L + s − 1`, `L + s` and `L + s + 1` (the last frame placed before the latch, the frame placed at
/// it, the one after), and inside the stretch (S5-7: a file ending inside the shift's stretch).
pub(crate) const STRETCH: [Step; 10] = [
    Step::Publish,
    Step::Audio(999),
    Step::Audio(1),
    Step::Audio(1),
    Step::Audio(238),
    Step::Audio(1),
    Step::Audio(1),
    Step::Header,
    Step::Audio(359),
    Step::Header,
];

#[test]
fn every_prefix_of_a_shifted_return_punch_crossing_the_shifts_stretch_recovers_where_the_live_take_lands() {
    let (n, reached) = enumerate("ret-stretch", Reference::Sent, &decision(LEAD, 0), &STRETCH, &PLANS);
    let s = u64::try_from(SHIFT).unwrap();
    assert_eq!(
        reached,
        vec![0, 500, 999, LEAD, LEAD + 1, 1_120, LEAD + s - 1, LEAD + s, LEAD + s + 1, 1_421, 1_600],
        "the complete frame counts reached"
    );
    // Thirteen writes (the creation header, the descriptor, seven audio writes, two header rewrites
    // of two writes each): fourteen whole prefixes and seven torn (the four one-frame writes and the
    // two 8-byte `data` chunk headers have no half plus four bytes).
    let calls = writes(vox_id(), &decision(LEAD, 0), &STRETCH);
    let points = crash_points(&calls).len();
    assert_eq!(points, 21, "the crash points of the script");
    assert_eq!(n, points * PLANS.len(), "every crash point against every plan (exact)");
}

/// A punch from the return whose lead was refused (a zero lead, the press lost): every prefix
/// against the plans the disk can hold then.
#[test]
fn every_prefix_of_a_shifted_return_punch_whose_lead_was_refused_recovers_at_its_shifted_latch() {
    let steps = [Step::Publish, Step::Audio(1), Step::Audio(299), Step::Header, Step::Audio(300), Step::Header];
    let plans = [Plan::Prepared, Plan::Unlatched, Plan::ShiftOnly, Plan::DecisionOnly, Plan::Missing];
    let (n, reached) = enumerate("ret-lost", Reference::Sent, &decision(0, flags::PRESS_LOST), &steps, &plans);
    assert_eq!(reached, vec![0, 1, 151, 300, 450, 600], "the complete frame counts reached");
    assert_eq!(n, 16 * plans.len(), "every crash point against every plan (exact)");
}
