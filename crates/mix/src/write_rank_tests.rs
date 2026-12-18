//! Step 4.2 of #614's presentation across paths (design b.5, "Same-sample rank"): at one
//! application of one track the held entries leave as Start, Applied, GlideEnd, End, whether the
//! cut was held by a discard (a Locate, a Stop) or by an unproven stretch. The interface writes an
//! End with the value in force when it arrives, so a cut End after an Applied of the same sample
//! carries the new value; a cut Start before it begins the run the Applied's point belongs to.

use super::*;

/// The published reports as (kind, source ordinal).
fn kinds(rx: &mut WriteStamps) -> Vec<(StampKind, i64)> {
    let mut got = Vec::new();
    rx.drain(&mut got);
    got.iter().map(|x| (x.kind, x.ordinal.get())).collect()
}

/// The discard path (review of step 4.1, C1, at the writer): track 1 reaches Main 64 samples after
/// its stage. Block A reads source ordinals 0 to 63 (output 64 to 127), block B 64 to 127 (output
/// 128 to 191) with a new step: its Applied at 64 is held at output 128. Presented to 100, the
/// converter restarts: `[100, 128)` is discarded, so the Locate's Start lies at output 128, the
/// Applied's own application. The Start leaves before the Applied.
/// Red at 88f47088: the cut is held after the Applied (equal place), so it is published after it.
/// Negative control: the rank ignored in `insert` ("cuts placed after an equal-ordinal Applied").
#[test]
fn a_cut_start_precedes_an_applied() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(confirm::Evidence { after: 64, ..evidence(0, 0, 1, 1) });
    w.confirm.note(confirm::Evidence { after: 64, ..evidence(64, 64, 2, 1) });
    assert!(w.confirm.hold(WriteStamp::new(StampKind::Applied, 2, TrackId(1), StampLane::Volume, 64, SourceOrd::new(64)).reaching(64)));
    w.confirm.rendered_to(128);
    w.confirm.presented_to(100);
    w.discard_unpresented();
    w.confirm.rendered_to(192);
    w.confirm.presented_to(192);
    w.release();
    assert_eq!(kinds(&mut rx), vec![(StampKind::End, 35), (StampKind::Start, 64), (StampKind::Applied, 64)]);
}

/// The unproven-stretch path: an Applied held at source ordinal 120 (block from 100, no delay
/// after the stage), then the stretch's cut End at 120 (the track's last presented read before an
/// unproven stretch). The End leaves after the Applied, so the interface ends the run with the
/// value the Applied put in force there.
/// Red at 88f47088: `insert_at_source` puts the cut before the first report reading 120 or later,
/// so the End leaves first and carries the old value.
/// Negative control: the rank ignored in `insert_at_source`.
#[test]
fn a_cut_at_an_applied_sample_carries_the_new_value() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(evidence(100, 1_000, 5, 7));
    assert!(w.confirm.hold(WriteStamp::new(StampKind::Applied, 5, TrackId(1), StampLane::Volume, 1_020, SourceOrd::new(120))));
    assert!(w.confirm.hold_cut(TrackId(1), 120, 120, false));
    w.confirm.rendered_to(164);
    w.confirm.presented_to(164);
    w.release();
    assert_eq!(kinds(&mut rx), vec![(StampKind::Applied, 120), (StampKind::End, 120)]);
}

/// Rank by application (design b.4 claim 4, b.5: each track's held entries in `(play, r, rank)`
/// order): an unproven stretch's cut takes its place among its track's held entries by the
/// application it names, not by its source ordinal. Block C reads source ordinals from 100 (applied
/// from render ordinal 100) and holds an Applied at `k` 130 (`r` 130); block D rereads from 110
/// after a stage offset increase (applied from 300) and holds an Applied at `k` 120 (`r` 310). The
/// stretch's cut End at `k` 125, made from D (`r` 315), leaves after both applications. (Restated
/// for the segment rule: a cut is named by its APPLICATION, so the fixture passes `r` 315 where it
/// passed the source ordinal 125; the published End is the same.)
/// Red at 1fbb2240: keyed by source ordinal, the End goes before C's Applied at 130.
/// Negative control: the source-ordinal key restored in `insert_at_source`.
#[test]
fn a_stretch_cut_takes_its_place_by_application_not_by_source_ordinal() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(evidence(100, 1_000, 5, 7));
    let c = WriteStamp::new(StampKind::Applied, 5, TrackId(1), StampLane::Volume, 1_030, SourceOrd::new(130));
    assert!(w.confirm.hold(c.of_application(0, 130, EvRef { slot: 0, generation: 1 })));
    w.confirm.note(confirm::Evidence { r0: 300, ..evidence(110, 2_000, 9, 11) });
    let d = WriteStamp::new(StampKind::Applied, 9, TrackId(1), StampLane::Volume, 2_010, SourceOrd::new(120));
    assert!(w.confirm.hold(d.of_application(0, 310, EvRef { slot: 1, generation: 2 })));
    assert!(w.confirm.hold_cut(TrackId(1), 315, 125, false));
    w.confirm.rendered_to(174);
    w.confirm.presented_to(174);
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    assert_eq!(
        got.iter().map(|x| (x.kind, x.ordinal.get(), x.app.r)).collect::<Vec<_>>(),
        vec![(StampKind::Applied, 130, 130), (StampKind::Applied, 120, 310), (StampKind::End, 125, 315)]
    );
}
