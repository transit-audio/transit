//! Step 4.2 of #614's presentation across paths (design b.5, "Coalescence of kinds"): at most one
//! Start and one End per `(track, stage, lane, r)`, whichever arrived first, through the real mix.
//! A discard's cut at the read where the writer's own material jump already reported the same
//! boundary is not made a second time, whether the natural report was held before the cut, after
//! it, or already published in an earlier release.

use super::*;

/// The heard reports of `kind` of the writing track at source ordinal `k`.
fn heard(r: &Rig, kind: StampKind, k: i64) -> Vec<WriteStamp> {
    r.of(r.a).into_iter().filter(|x| x.kind == kind && x.ordinal.get() == k && !x.unheard).collect()
}

/// A writing track reaching Main 64 samples after its stage (another track's insert reports 64),
/// 64-sample blocks: block 0 reads position 0 (source ordinals 0 to 63, output 64 to 127), block 1
/// jumps to position 5,000 (its End at `k` 63, output 127; its Start at `k` 64, output 128).
fn jumped() -> Rig {
    let mut r = Rig::new(64, 64, |_, _| {});
    r.step();
    r.render();
    r.rig.render(5_000);
    r.k += 64;
    r
}

/// The natural Start held BEFORE the cut: presented to 100 when the converter restarts, so the
/// Locate's cut Start lies at output 128, where block 1's own jump Start (already held) is. One
/// heard Start at `k` 64.
/// Red at c9352a38: the cut is held after the natural Start (equal rank), and the forward-only
/// scan never sees it: two Starts. Negative control: the scan forward-only (entries after the cut).
#[test]
fn a_natural_and_a_cut_boundary_coalesce_in_either_order() {
    // The natural Start held first.
    let mut r = jumped();
    r.rig.eng.presented_to(100);
    r.locate();
    r.rig.render(5_064);
    r.k += 64;
    r.present();
    r.release();
    // The play's end decides what still waits on its storage (step 4.7).
    r.stop();
    r.release();
    let starts = heard(&r, StampKind::Start, 64);
    assert_eq!(starts.len(), 1, "one Start at 64: {:?}", r.of(r.a));
    // The cut held first: no delay after the stage, block 0 presented to 32 when the converter
    // restarts, so the cut Start lies at output 64, which no block has rendered yet (held unbound);
    // block 1 then jumps to 5,000 and its own Start at `k` 64 (output 64) is held after the cut.
    let mut r = Rig::new(64, 0, |_, _| {});
    r.step();
    r.render();
    r.rig.eng.presented_to(32);
    r.locate();
    r.rig.render(5_000);
    r.k += 64;
    r.present();
    r.release();
    r.stop();
    r.release();
    let starts = heard(&r, StampKind::Start, 64);
    assert_eq!(starts.len(), 1, "one Start at 64 (cut held first): {:?}", r.of(r.a));
}

/// The natural End ALREADY PUBLISHED: block 1's End at output 127 is presented and released before
/// the converter restarts with the frontier at 128 and block 2 rendered: the discard `[128, 192)`
/// cuts an End at output 127, the very application the writer already ended. One End at `k` 63.
/// Red at c9352a38: two heard Ends at `k` 63, the second the cut (the earlier release had published
/// the natural one; no held-store scan can see it). Negative control: the earlier-release check removed.
#[test]
fn a_cut_end_where_the_writer_already_ended_the_run_is_not_made_again() {
    let mut r = jumped();
    r.rig.eng.presented_to(128);
    r.release();
    r.rig.render(5_064);
    r.k += 64;
    r.locate();
    r.rig.render(5_128);
    r.k += 64;
    r.present();
    r.release();
    let ends = heard(&r, StampKind::End, 63);
    assert_eq!(ends.len(), 1, "one End at 63: {:?}", r.of(r.a));
}
