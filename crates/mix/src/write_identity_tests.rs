//! Step 4.2 of #614's presentation across paths (design b.3 to b.5): the application identity on
//! every report and cut, the same-sample rank of the held entries, coalescence of a cut with a
//! report of the same kind, and runs per stage. No verdict changes here: these tests pin what the
//! writer says about each application, and in which order.

use super::*;

/// The application `x` names, against what made it: `r` is its source ordinal plus the stage's
/// offset `delta`, the stage follows the lane, and the evidence it names is the kept block of its
/// track that read its source ordinal at `r`.
fn assert_application(w: &StampWriter, x: &WriteStamp, delta: i64) {
    let k = x.ordinal.get();
    assert_eq!(x.app.r, k + delta, "r of {x:?}");
    assert_eq!((x.app.lane, x.app.stage), (x.lane, Stage::of(x.lane)), "{x:?}");
    assert_eq!(x.app.play, w.play, "{x:?}");
    let e = w.confirm.kept(x.app.ev).unwrap_or_else(|| panic!("no kept evidence for {x:?}"));
    let i = k - e.k0.get();
    assert!(e.track == x.track && (0..e.frames as i64).contains(&i), "evidence {:?} does not read {k}: {x:?}", (e.track, e.k0, e.frames));
    assert_eq!(e.r0 + i, x.app.r, "the evidence's application at {k}: {x:?}");
}

/// Every report a writing track makes names its application: a dc track writing Volume and Mute
/// behind a 480-sample insert (its fader and gate stages read 480 behind, compensation on), over
/// new steps, presented and released block by block.
#[test]
fn every_report_names_its_application() {
    let mut r = Rig::new(512, 0, |s, a| s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume, AutoParam::Mute]);
    r.own.store(480, O::Relaxed);
    for _ in 0..4 {
        r.block();
    }
    r.got.clear();
    for _ in 0..4 {
        r.block();
    }
    let xs = r.of(r.a);
    assert!(xs.iter().any(|x| x.lane == StampLane::Mute) && xs.iter().any(|x| x.lane == StampLane::Volume), "{xs:?}");
    let w = r.rig.eng.stamps.as_ref().unwrap();
    for x in &xs {
        assert_application(w, x, 480);
    }
}

/// D2 under `AppId` (design j.3, `an_offset_increase_rereading_k_cuts_from_the_original_application`):
/// an unproven stretch's Start held at source ordinal 120 of block C (render ordinals from 100, no
/// offset) is released after block D reads 120 again under an offset of 190 (render ordinals from
/// 300). The Start is C's application: `r` 120, C's slot and generation; never D's (`r` 310).
/// And a Locate's cuts name the blocks they were made from: the End the block before the
/// interval, the Start the first block rendering past it.
#[test]
fn an_offset_increase_rereading_k_cuts_from_the_original_application() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(evidence(100, 1_000, 5, 7));
    assert!(w.confirm.hold_cut(TrackId(1), 120, 120, true));
    w.confirm.note(confirm::Evidence { r0: 300, ..evidence(110, 2_000, 9, 11) });
    w.confirm.rendered_to(174);
    w.confirm.presented_to(174);
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    let c = AppId { play: 0, r: 120, stage: Stage::Fader, lane: StampLane::Volume, ev: EvRef { slot: 0, generation: 1 } };
    assert_eq!(got.iter().map(|x| (x.kind, x.app)).collect::<Vec<_>>(), vec![(StampKind::Start, c)]);

    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(confirm::Evidence { r0: 1_000, ..evidence(0, 0, 1, 1) });
    w.confirm.rendered_to(64);
    w.confirm.presented_to(32);
    w.discard_unpresented();
    w.confirm.note(confirm::Evidence { r0: 2_064, ..evidence(64, 5_000, 2, 2) });
    w.confirm.note(confirm::Evidence { r0: 3_064, ..evidence(64, 9_000, 3, 3) });
    w.confirm.rendered_to(128);
    w.confirm.presented_to(128);
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    let app = |r, slot, generation| AppId { play: 0, r, stage: Stage::Fader, lane: StampLane::Volume, ev: EvRef { slot, generation } };
    assert_eq!(
        got.iter().map(|x| (x.kind, x.ordinal.get(), x.app)).collect::<Vec<_>>(),
        vec![(StampKind::End, 31, app(1_031, 0, 1)), (StampKind::Start, 64, app(2_064, 1, 2))]
    );
}
