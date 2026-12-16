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

/// Runs per stage (design b.5, "Runs per `(track, stage)`"): one material jump reaches a track
/// writing Volume, the trim lane and Mute at once (64-sample blocks, no delay after the stage;
/// block 0 reads position 0, block 1 jumps to 5,000). Each stage ends its run and begins a new one
/// exactly once: the fader stage's two lanes end one run and share their one new run, and the gate
/// stage's Mute begins a run of its own.
/// Red at 3e0a1a6b: one run per track, the Mute's Start carries the fader stage's new run.
/// Negative control: one run per track (a Start renews one run for every stage).
#[test]
fn simultaneous_lane_boundaries_cut_each_stage_once() {
    let mut r = Rig::new(64, 0, |s, a| s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume, StampLane::Trim.param(), AutoParam::Mute]);
    r.step();
    r.render();
    r.rig.render(5_000);
    r.k += 64;
    r.present();
    r.release();
    let xs = r.of(r.a);
    let run = |kind: StampKind, lane: StampLane| {
        let k = if kind == StampKind::End { 63 } else { 64 };
        let v: Vec<&WriteStamp> = xs.iter().filter(|x| x.kind == kind && x.lane == lane && x.ordinal.get() == k).collect();
        assert_eq!(v.len(), 1, "one {kind:?} of {lane:?} at {k}: {xs:?}");
        v[0].run
    };
    let (ev, et, em) = (run(StampKind::End, StampLane::Volume), run(StampKind::End, StampLane::Trim), run(StampKind::End, StampLane::Mute));
    let (sv, st, sm) = (run(StampKind::Start, StampLane::Volume), run(StampKind::Start, StampLane::Trim), run(StampKind::Start, StampLane::Mute));
    assert_eq!(ev, et, "the fader stage's lanes end one run");
    assert_eq!(sv, st, "the fader stage begins one new run for both its lanes");
    assert!(sv != ev && sm != em, "each stage begins a new run: fader {ev} to {sv}, gate {em} to {sm}");
    assert_ne!(sm, sv, "the gate stage begins a run of its own, not the fader stage's");
}

/// I3 in the writer itself (review of step 4.1, producer identity limits: "a jump at the floor
/// crossing gives one application two Starts"): 512-sample blocks, the writing track's stage 1,024
/// behind (its insert), the pass's floor at source ordinal 512, and the material jumping at render
/// ordinal 512 (block 1 renders position 5,000). The stage reads that jump at its block from render
/// ordinal 1,536, whose first read is source ordinal 512: the floor crossing and the jump at one
/// read. The writer reports one Start there (at most one Start per `(track, stage, lane, r)`).
/// Red at fe1fdebd: two Starts at 512 (the jump's and the crossing's), each beginning a new run.
/// Negative control: the crossing's Start made whatever the jump reported.
#[test]
fn a_jump_at_the_floor_crossing_reports_one_start() {
    let mut r = Rig::new(512, 0, |s, _| s.write_floor = 512);
    r.own.store(1_024, O::Relaxed);
    r.step();
    r.rig.render(0);
    for pos in [5_000, 5_512, 6_024, 6_536] {
        r.rig.render(pos);
    }
    r.k += 5 * 512;
    r.present();
    r.release();
    let starts: Vec<WriteStamp> = r.of(r.a).into_iter().filter(|x| x.kind == StampKind::Start && x.ordinal.get() == 512).collect();
    assert_eq!(starts.len(), 1, "one Start at the floor crossing's jump: {:?}", r.of(r.a));
}
