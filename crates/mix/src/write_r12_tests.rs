//! Review r11 of #614 (coordination/codex-review-614-r11.md, items 3 and 4) executed through the
//! real mix (the r12 assessment, claude-b073-a1c3.md section Y). Test-only: nothing here changes
//! the writer. Each fixture asserts the correct behavior; one that fails today is `#[ignore]`d with
//! the observed wrong result in its reason.

use super::*;
use StampKind::{Applied, End, Start};

/// Renders `n` frames at render ordinal (and position) `k`.
fn render_n(rig: &mut PlanRig, k: i64, n: usize) {
    let mut out = vec![vec![0.0f32; n]; rig.eng.main_channels().max(2)];
    rig.eng.render_active(k, n, &mut out);
}

/// r11 item 3, release order on one track: B writes at zero latency through 63; at 64 Main's
/// padding becomes 32 (B's idle line restarts at 32: the carve-out), B moves, and track A starts
/// writing with its own latency 16. Rendered to 88, presented to 80, a Locate (A's application 64,
/// output 80, discarded and resident: A waits); rendered and presented to 128 (B's application 64,
/// output 96, released). Then B's own latency rises to 96. B's heard reports of each run arrive in
/// non-decreasing source order: no End is published behind an application already released.
/// (The same order appears without A or a Locate in the r11 item 2 fixture of ui-studio: Applied 64
/// at output 96, then End 63, after an idle restart and an own-latency rise.)
#[test]
#[ignore = "r11 item 3 CONFIRMED at a3ade465: B publishes (Applied 64, q 96, heard, run 1) then (End 63, q 63, heard, run 1): the End lands behind its run's newest read"]
fn r11_3_a_later_stretch_never_ends_a_run_behind_an_application_released() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    s.edit.click = false;
    let mut rig = PlanRig::new(64);
    let b = add_dc_track(&mut s, 0.5, 400_000);
    let a = add_dc_track(&mut s, 0.5, 400_000);
    let c = add_dc_track(&mut s, 0.5, 400_000);
    let (own_b, own_a, pad) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    for (t, fig) in [(b, &own_b), (a, &own_a), (c, &pad)] {
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((t, 0, Box::new(Latent(Arc::clone(fig)))));
    }
    s.track_mut(b).unwrap().mixer.writing = vec![AutoParam::Volume];
    rig.publish(&s);
    let mut rx = rig.eng.write_stamps();
    rig.eng.confirm_write_stamps(true);
    let mut got = Vec::new();
    render_n(&mut rig, 0, 64);
    rig.eng.presented_to(64);
    rig.eng.release_write_stamps();
    rx.drain(&mut got);
    pad.store(32, O::Relaxed);
    own_a.store(16, O::Relaxed);
    s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume];
    s.write_serial += 1;
    rig.publish(&s);
    render_n(&mut rig, 64, 24);
    rig.eng.presented_to(80);
    rig.eng.discard_unpresented();
    rig.eng.release_write_stamps();
    rx.drain(&mut got);
    render_n(&mut rig, 88, 40);
    rig.eng.presented_to(128);
    rig.eng.release_write_stamps();
    rx.drain(&mut got);
    let shown = |t: TrackId, got: &[WriteStamp]| -> Vec<(StampKind, i64, i64, bool, u64)> {
        got.iter()
            .filter(|x| x.track == t && matches!(x.kind, Applied | End | Start))
            .map(|x| (x.kind, x.ordinal.get(), x.output.get(), x.unheard, x.run))
            .collect()
    };
    let b_before = shown(b, &got);
    let a_before = shown(a, &got);
    own_b.store(96, O::Relaxed);
    s.write_serial += 1;
    rig.publish(&s);
    for k in [128, 192, 256, 320] {
        render_n(&mut rig, k, 64);
        rig.eng.presented_to(k + 64);
        rig.eng.release_write_stamps();
        rx.drain(&mut got);
    }
    rig.eng.reset();
    rig.eng.release_write_stamps();
    rx.drain(&mut got);
    let all = shown(b, &got);
    let heard: Vec<_> = all.iter().filter(|x| !x.3).copied().collect();
    for (i, x) in heard.iter().enumerate() {
        let newest = heard[..i].iter().filter(|y| y.4 == x.4).map(|y| y.1).max();
        assert!(
            newest.is_none_or(|n| x.1 >= n),
            "r11 item 3: B's {:?} at {} arrives below its run's read {newest:?}: B {all:?}; B before the rise {b_before:?}; A before {a_before:?}",
            x.0,
            x.1
        );
    }
}

/// r11 item 4, a cut record shared by the lanes after a dropped group: Volume and Mute written in
/// one 64-frame block, presented to 32, a Locate with ONE ring slot free: Volume's cut End at 31
/// fits (and records the cut at its application), Mute's cut End does not (dropped, counted, runs
/// broken). The ring is drained and the play stops at the same frontier: Mute's End at 31 is
/// published heard by then (the Stop's cut is not suppressed by Volume's record).
#[test]
#[ignore = "r11 item 4 CONFIRMED at a3ade465: dropped 1; after the Locate only (End, Volume, 31, heard); at the Stop Mute gets only (End, 63, unheard): no heard Mute End at 31"]
fn r11_4_a_dropped_lanes_cut_is_made_again_at_the_stop() {
    let mut r = Rig::new(64, 0, |s, a| s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume, AutoParam::Mute]);
    r.step();
    r.render();
    r.rig.eng.presented_to(32);
    r.release();
    {
        let w = r.rig.eng.stamps.as_mut().unwrap();
        while w.tx.slots() > 1 {
            w.tx.push(WriteStamp::new(StampKind::Took, 1, TrackId(999), StampLane::Volume, 0, SourceOrd::new(0))).unwrap();
        }
    }
    r.locate();
    r.release();
    let dropped = r.rx.dropped();
    let cut_ends: Vec<(StampLane, i64, bool)> =
        r.of(r.a).into_iter().filter(|x| x.kind == End).map(|x| (x.lane, x.ordinal.get(), x.unheard)).collect();
    r.stop();
    r.release();
    let all: Vec<(StampKind, StampLane, i64, bool)> = r.of(r.a).into_iter().map(|x| (x.kind, x.lane, x.ordinal.get(), x.unheard)).collect();
    let mute_end = all.iter().filter(|x| x.0 == End && x.1 == StampLane::Mute && x.2 == 31 && !x.3).count();
    assert_eq!(mute_end, 1, "r11 item 4: Mute's End at 31 published heard once; dropped {dropped}; Ends after the Locate {cut_ends:?}; all {all:?}");
}
