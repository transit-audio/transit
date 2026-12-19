//! Commit 0 of #614's presentation across paths: four defects of the confirmed writes, each with
//! its red test (the judgment's minimal case) and a rig control that holds without the defect. The
//! maintainer's requirement they break: never overwrite unheard automation, never lose automation
//! that should have been written; an omission is announced, never silent.
#![allow(clippy::unwrap_used)]

use super::confirm::{DISCARDS, EVIDENCE, UNSURE};
use super::*;
use crate::heard_tests::Latent;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::{AtomicUsize, Ordering as O};
use transit_model::Insert;

/// A writing dc track `a` whose insert reports `own` samples (its fader stage's offset), and another
/// track whose insert reports `other` (Main's padding), compensation on, presentation confirmed. The
/// test drives rendering, presentation, the converter's discards and the release itself.
struct Rig {
    rig: PlanRig,
    s: Session,
    a: TrackId,
    rx: WriteStamps,
    /// The render ordinal of the next block.
    k: i64,
    n: usize,
    /// The writing track's own insert latency, and the other track's (Main's padding).
    own: Arc<AtomicUsize>,
    other: Arc<AtomicUsize>,
    got: Vec<WriteStamp>,
}

impl Rig {
    fn new(n: usize, other: usize, shape: impl FnOnce(&mut Session, TrackId)) -> Rig {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        let mut rig = PlanRig::new(n);
        let a = add_dc_track(&mut s, 0.5, 400_000);
        let c = add_dc_track(&mut s, 0.5, 400_000);
        let own = Arc::new(AtomicUsize::new(0));
        let fig = Arc::new(AtomicUsize::new(other));
        s.track_mut(a).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((a, 0, Box::new(Latent(Arc::clone(&own)))));
        s.track_mut(c).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((c, 0, Box::new(Latent(Arc::clone(&fig)))));
        s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume];
        shape(&mut s, a);
        rig.publish(&s);
        let rx = rig.eng.write_stamps();
        rig.eng.confirm_write_stamps(true);
        Rig { rig, s, a, rx, k: 0, n, own, other: fig, got: Vec::new() }
    }

    /// A new step: every named lane reports its Applied at the next block's first read.
    fn step(&mut self) {
        self.s.write_serial += 1;
        let s = self.s.clone();
        self.rig.publish(&s);
    }

    /// One block rendered (not yet presented).
    fn render(&mut self) {
        self.rig.render(self.k);
        self.k += self.n as i64;
    }

    /// Everything rendered so far was given to the device.
    fn present(&mut self) {
        self.rig.eng.presented_to(self.k);
    }

    /// The end of a callback whose fill succeeded: the decided reports are published and drained.
    fn release(&mut self) {
        self.rig.eng.release_write_stamps();
        self.rx.drain(&mut self.got);
    }

    /// A block under a new step, presented and released.
    fn block(&mut self) {
        self.step();
        self.render();
        self.present();
        self.release();
    }

    /// The converter restarts (a Locate): what was rendered past the frontier is discarded.
    fn locate(&mut self) {
        self.rig.eng.discard_unpresented();
    }

    /// The mix's reset (a Stop): the play ends; the next block begins a new play at ordinal 0.
    fn stop(&mut self) {
        self.rig.eng.reset();
        self.k = 0;
    }

    /// `t`'s reports (no Took or Stopped), in arrival order.
    fn of(&self, t: TrackId) -> Vec<WriteStamp> {
        self.got.iter().filter(|x| x.track == t && !matches!(x.kind, StampKind::Stopped | StampKind::Took)).copied().collect()
    }

    /// `t`'s Applied report at source ordinal `k` (exactly one).
    fn applied(&self, t: TrackId, k: i64) -> WriteStamp {
        let v: Vec<WriteStamp> = self.of(t).into_iter().filter(|x| x.kind == StampKind::Applied && x.ordinal.get() == k).collect();
        assert_eq!(v.len(), 1, "one Applied at {k}: {v:?}");
        v[0]
    }
}

/// `n` Locates, each discarding one rendered, unpresented block (a nonempty interval), each followed
/// by a presented block.
fn fill_discards(r: &mut Rig, n: usize) {
    for _ in 0..n {
        r.step();
        r.render();
        r.locate();
        r.block();
    }
}

/// D1, the Locate: the discard table holds 32 intervals of the play; a 33rd Locate's interval
/// cannot be recorded. An application whose output lies inside it was never presented: it must
/// arrive unheard (no point), and the loss is counted.
/// Defect at bba8fa86: the interval is not recorded, the report counts as presented once the
/// frontier passes it, and it is published heard (unheard automation overwritten).
#[test]
fn d1_an_application_in_a_locate_the_discard_table_cannot_hold_arrives_unheard() {
    let mut r = Rig::new(512, 0, |_, _| {});
    r.block();
    fill_discards(&mut r, DISCARDS);
    let omitted = r.rx.omitted();
    r.step();
    let kx = r.k;
    r.render();
    r.locate();
    r.block();
    let x = r.applied(r.a, kx);
    assert!(x.unheard, "the Applied at {kx} (output {}) was discarded by the 33rd Locate: {x:?}", x.output.get());
    assert_eq!(r.rx.omitted() - omitted, 1, "the overflow is counted once");
}

/// D1, the Stop behind 960 samples of padding: with the table full, the Stop's discard (everything
/// past the frontier) cannot be recorded. Every report of the play whose output was not presented
/// must arrive unheard, and the loss is counted.
#[test]
fn d1_a_latent_tail_at_a_stop_the_discard_table_cannot_hold_arrives_unheard() {
    let mut r = Rig::new(512, 960, |_, _| {});
    r.block();
    r.block();
    fill_discards(&mut r, DISCARDS);
    let omitted = r.rx.omitted();
    r.step();
    let ky = r.k;
    r.render();
    r.present();
    r.release();
    let p = r.k;
    r.stop();
    r.release();
    let x = r.applied(r.a, ky);
    assert!(x.output.get() >= p, "the rig: its output {} lies past the frontier {p}", x.output.get());
    let heard: Vec<WriteStamp> = r.of(r.a).into_iter().filter(|x| x.output.get() >= p && !x.unheard).collect();
    assert!(heard.is_empty(), "never presented (output at or past {p}), yet heard: {heard:?}");
    assert_eq!(r.rx.omitted() - omitted, 1, "the overflow is counted once");
}

/// D1, cut publication: the 32nd Locate is recorded and holds its Start at the first output past
/// it; before that output is presented a 33rd Locate (the table full) discards it too. The Start
/// lies in what was never presented: it is not made, and the application there arrives unheard.
/// Defect at bba8fa86: the 33rd interval is not recorded; the Start and the application are
/// published heard.
#[test]
fn d1_a_cut_inside_a_discard_the_table_cannot_hold_is_not_made() {
    let mut r = Rig::new(512, 0, |_, _| {});
    r.block();
    fill_discards(&mut r, DISCARDS - 1);
    let p = r.k;
    r.step();
    r.render();
    r.locate();
    let r1 = r.k;
    r.step();
    r.render();
    r.locate();
    r.block();
    let heard: Vec<WriteStamp> = r.of(r.a).into_iter().filter(|x| (p..r.k - 512).contains(&x.output.get()) && !x.unheard).collect();
    assert!(heard.is_empty(), "never presented ({p} to {}), yet heard (the 32nd Locate's Start at {r1} among them?): {heard:?}", r.k - 512);
    assert!(r.applied(r.a, r1).unheard);
}

/// D1's rig control (holds at bba8fa86): with room in the table (the interval is the 32nd), the same
/// Locate and the same Stop deliver the application unheard and count nothing.
#[test]
fn d1_control_with_room_in_the_discard_table_the_same_applications_arrive_unheard() {
    let mut r = Rig::new(512, 0, |_, _| {});
    r.block();
    fill_discards(&mut r, DISCARDS - 1);
    r.step();
    let kx = r.k;
    r.render();
    r.locate();
    r.block();
    assert!(r.applied(r.a, kx).unheard);
    assert_eq!(r.rx.omitted(), 0);
    let mut r = Rig::new(512, 960, |_, _| {});
    r.block();
    r.block();
    fill_discards(&mut r, DISCARDS - 1);
    r.step();
    let ky = r.k;
    r.render();
    r.present();
    r.release();
    let p = r.k;
    r.stop();
    r.release();
    assert!(r.applied(r.a, ky).unheard);
    assert!(r.of(r.a).iter().filter(|x| x.output.get() >= p).all(|x| x.unheard));
    assert_eq!(r.rx.omitted(), 0);
}

/// `extra` writing tracks routed nowhere besides `a`, also routed nowhere.
fn unrouted(extra: usize) -> impl FnOnce(&mut Session, TrackId) {
    move |s, a| {
        s.track_mut(a).unwrap().mixer.output = Route::None;
        for _ in 0..extra {
            let t = add_dc_track(s, 0.5, 50_000);
            s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume];
            s.track_mut(t).unwrap().mixer.output = Route::None;
        }
    }
}

/// Every writing track's reports that arrived heard.
fn heard_writes(r: &Rig) -> Vec<WriteStamp> {
    r.got.iter().filter(|x| !x.unheard && !matches!(x.kind, StampKind::Stopped | StampKind::Took)).copied().collect()
}

/// D3: 65 writing tracks routed nowhere open 65 unproven stretches in one play; the 65th finds the
/// table full and makes every later report of the play unproven (`muted`). A Stop and a Play in one
/// callback (no release between): the new play's tracks, still routed nowhere, open their stretches
/// before the release has forgotten the old play's. Their reports must arrive unheard, and counted.
/// Defect at bba8fa86: the old play's `muted` makes `open` record nothing for the new play, and
/// the release clears it; the new play's reports are published heard.
#[test]
fn d3_a_play_begun_in_the_stops_callback_keeps_its_unproven_reports_unheard() {
    let mut r = Rig::new(512, 0, unrouted(UNSURE));
    r.block();
    r.block();
    r.stop();
    r.step();
    r.render();
    r.present();
    r.release();
    r.block();
    r.stop();
    r.release();
    let heard = heard_writes(&r);
    assert!(heard.is_empty(), "routed nowhere, yet heard: {} reports, first {:?}", heard.len(), heard.first());
    assert_eq!(r.rx.unrouted(), 2 * (UNSURE as u64 + 1), "one omission per track and play");
}

/// D3's rig control (holds at bba8fa86): the same plays with a release between the Stop and the
/// Play: every report arrives unheard, and each track's omission is counted per play.
#[test]
fn d3_control_with_a_release_between_the_plays_every_report_arrives_unheard() {
    let mut r = Rig::new(512, 0, unrouted(UNSURE));
    r.block();
    r.block();
    r.stop();
    r.release();
    r.block();
    r.block();
    r.stop();
    r.release();
    assert!(heard_writes(&r).is_empty());
    assert_eq!(r.rx.unrouted(), 2 * (UNSURE as u64 + 1));
}

/// D2: another track's insert raises Main's padding from 0 to 2,400 at 2,048: `a`'s path changes,
/// and its stretch closes at 2,560 with a Start (C) held until its output (4,960) is presented.
/// Before that, `a`'s own insert rises to 1,000, so the block at 3,072 (D, a new step) reads source
/// ordinals 2,072 to 2,583 again, 2,560 among them, and opens a renewed unproven stretch.
/// No Start may be built from D (its step, its run), and none may be published inside the
/// uncertainty D opened.
/// Defect at bba8fa86: the Start is made at release from the newest evidence reading 2,560 (D's),
/// and nothing checks it against the renewed stretch.
#[test]
fn d2_a_held_start_is_never_rebuilt_from_a_block_that_reads_its_ordinal_again() {
    let mut r = Rig::new(512, 0, |_, _| {});
    r.block();
    r.block();
    r.block();
    r.block();
    r.other.store(2_400, O::Relaxed);
    r.block();
    r.block();
    let start: Vec<WriteStamp> = r.of(r.a);
    let c_serial = r.s.write_serial;
    r.own.store(1_000, O::Relaxed);
    r.block();
    let d_serial = r.s.write_serial;
    for _ in 0..8 {
        r.block();
    }
    let starts: Vec<WriteStamp> = r.of(r.a).into_iter().filter(|x| x.kind == StampKind::Start && !x.unheard).collect();
    let d_built: Vec<&WriteStamp> = starts.iter().filter(|x| x.serial == d_serial).collect();
    assert!(
        d_built.is_empty(),
        "a Start built from D (step {d_serial}; C's step {c_serial}): {d_built:?}\nbefore D: {start:?}\nall: {:?}",
        r.of(r.a)
    );
    let inside: Vec<&WriteStamp> = starts.iter().filter(|x| (2_072..2_584).contains(&x.ordinal.get())).collect();
    assert!(inside.is_empty(), "a Start inside the renewed uncertainty: {inside:?}\nall: {:?}", r.of(r.a));
}

/// D2, validated against what was discarded: a Locate holds its Start at the first output past its
/// interval; a second Locate before that output is presented discards it too (both recorded). The
/// Start lies in what was never presented: it is not made, and the application there arrives
/// unheard.
/// Defect at bba8fa86: a Locate's cut is made at release without checking the discards: a heard
/// Start inside the second interval.
#[test]
fn d2_a_locates_start_inside_a_later_discard_is_not_made() {
    let mut r = Rig::new(512, 0, |_, _| {});
    r.block();
    r.block();
    let p = r.k;
    r.step();
    r.render();
    r.locate();
    let r1 = r.k;
    r.step();
    r.render();
    r.locate();
    r.block();
    let heard: Vec<WriteStamp> = r.of(r.a).into_iter().filter(|x| (p..r.k - 512).contains(&x.output.get()) && !x.unheard).collect();
    assert!(heard.is_empty(), "never presented ({p} to {}), yet heard (the first Locate's Start at {r1}?): {heard:?}", r.k - 512);
    assert!(r.applied(r.a, r1).unheard);
    assert_eq!(r.rx.omitted(), 0, "both discards proven: nothing omitted");
}

#[path = "write_rank_tests.rs"]
mod rank;

#[path = "write_identity_tests.rs"]
mod identity;

#[path = "write_coalesce_tests.rs"]
mod coalesce;

#[path = "write_group_tests.rs"]
mod group;

#[path = "write_r12_tests.rs"]
mod r12;

/// One block of evidence of track 1, by hand: its reads start at `x`, source ordinals at `k0`.
fn evidence(k0: i64, x: Samples, serial: u64, run: u64) -> confirm::Evidence {
    let mut segs = confirm::Segments::default();
    segs.note(0, x);
    confirm::Evidence {
        play: 0,
        track: TrackId(1),
        k0: SourceOrd::new(k0),
        after: 0,
        frames: 64,
        segs,
        glide: Glide::NONE,
        serial,
        map: 0,
        floor: SourceOrd::PLAY_START,
        run: [run; 2],
        lanes: [Some(StampLane::Volume), None, None],
        seq: 0,
        r0: k0,
        app_play: 0,
        slot: 0,
        ended: 0,
        cut: [[0; 2]; 3],
    }
}

/// D2 at the writer: an unproven stretch's Start held at source ordinal 120 (its block C, step 5,
/// read 1,000 at 100) is released after a block D (step 9, read 2,000 at 110) reads 120 again with
/// nothing else changing. The Start is C's: step 5, run 7, read 1,020.
/// Defect at bba8fa86: it is D's (step 9, run 11, read 2,010).
#[test]
fn d2_a_held_cut_is_made_from_the_evidence_it_was_held_with() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(evidence(100, 1_000, 5, 7));
    assert!(w.confirm.hold_cut(TrackId(1), 120, 120, true));
    w.confirm.note(evidence(110, 2_000, 9, 11));
    w.confirm.rendered_to(174);
    w.confirm.presented_to(174);
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    assert_eq!(got.iter().map(|x| (x.kind, x.serial, x.run, x.at, x.ordinal.get())).collect::<Vec<_>>(), vec![(StampKind::Start, 5, 7, 1_020, 120)]);
}

/// JUDGE3's clarification of D2 at the writer: a Locate's Start lies at the first output ordinal
/// past the discarded interval, which no block has rendered yet when it is held. It is made from
/// the first block that renders that output (step 2), never from a later block covering it again
/// (step 3).
#[test]
fn d2_a_locates_start_is_made_from_the_first_block_that_renders_it() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    w.confirm.note(evidence(0, 0, 1, 1));
    w.confirm.rendered_to(64);
    w.confirm.presented_to(32);
    w.discard_unpresented();
    w.confirm.note(evidence(64, 5_000, 2, 2));
    w.confirm.note(evidence(64, 9_000, 3, 3));
    w.confirm.rendered_to(128);
    w.confirm.presented_to(128);
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    assert_eq!(
        got.iter().map(|x| (x.kind, x.serial, x.at, x.ordinal.get())).collect::<Vec<_>>(),
        vec![(StampKind::End, 1, 31, 31), (StampKind::Start, 2, 5_000, 64)]
    );
}

/// D4: a large device buffer: the callback after a Locate renders 70 blocks of 64 before any of them
/// is presented. The Locate cut `a` with an End (released with the Locate's own callback, its
/// evidence kept) and a Start at the first output past the discarded interval, made from the first
/// block rendered after it. 32 more tracks begin writing at the Locate, so by the time that block
/// is presented the evidence ring (2,048 blocks) has replaced it: the Start cannot be made. That is
/// one counted omission, and `a`'s next report begins a fresh run.
/// Defect at bba8fa86: the missing Start returns silently: nothing counted, the run goes on.
#[test]
fn d4_a_start_whose_evidence_is_gone_is_counted_and_breaks_the_run() {
    let (fillers, blocks) = (32, 70);
    let mut ids = Vec::new();
    let mut r = Rig::new(64, 0, |s, _| {
        for _ in 0..fillers {
            ids.push(add_dc_track(s, 0.5, 50_000));
        }
    });
    for _ in 0..8 {
        r.block();
    }
    r.step();
    r.render();
    let p = r.k - 64;
    r.locate();
    r.release();
    let end: Vec<WriteStamp> = r.of(r.a).into_iter().filter(|x| x.kind == StampKind::End && x.output.get() == p - 1).collect();
    assert_eq!(end.len(), 1, "the rig: the End at the last presented read was delivered: {:?}", r.of(r.a));
    let end = end[0];
    assert!(!end.unheard);
    for t in &ids {
        r.s.track_mut(*t).unwrap().mixer.writing = vec![AutoParam::Volume];
    }
    let omitted = r.rx.omitted();
    r.step();
    assert!(blocks * (fillers + 1) > EVIDENCE, "the rig: the evidence ring turns over");
    for _ in 0..blocks {
        r.render();
    }
    r.present();
    r.release();
    let after: Vec<WriteStamp> = r.of(r.a).into_iter().skip_while(|x| *x != end).skip(1).filter(|x| !x.unheard).collect();
    assert!(!after.is_empty(), "the rig: a later heard report");
    assert!(after.iter().all(|x| x.output.get() >= p + 64), "the rig: nothing heard inside the discard: {after:?}");
    assert_eq!(r.rx.omitted() - omitted, 1, "the missing Start is one counted omission; after the End: {after:?}");
    assert_ne!(after[0].run, end.run, "the next report begins a fresh run: {:?} after {end:?}", after[0]);
}

/// D4 on an unproven stretch, at the writer: the stretch's Start, held at source ordinal 120 and
/// bound to its block (step 5, run 7), loses that block to 2,048 newer blocks of another track
/// before its output is presented. One counted omission, no Start, and the track's next report
/// (run 7 as the writer made it) arrives in a fresh run.
/// Defect at bba8fa86: the missing Start returns silently: nothing counted, run 7 goes on.
#[test]
fn d4_a_stretchs_start_whose_evidence_is_gone_is_counted_and_breaks_the_run() {
    let (mut w, mut rx) = StampWriter::new();
    w.confirm.on = true;
    // The writer has issued runs up to 7 (a writer's reports only carry runs it issued).
    for _ in 0..7 {
        w.break_runs();
    }
    w.confirm.note(evidence(100, 1_000, 5, 7));
    assert!(w.confirm.hold_cut(TrackId(1), 120, 120, true));
    for j in 0..EVIDENCE {
        let k = 164 + 64 * i64::try_from(j).unwrap();
        w.confirm.note(confirm::Evidence { track: TrackId(2), ..evidence(k, 0, 6, 8) });
    }
    let x = WriteStamp { run: 7, ..WriteStamp::new(StampKind::Applied, 5, TrackId(1), StampLane::Volume, 1_050, SourceOrd::new(150)) };
    assert!(w.confirm.hold(x.reaching(0)));
    w.confirm.rendered_to(1_000);
    w.confirm.presented_to(1_000);
    w.release();
    let mut got = Vec::new();
    rx.drain(&mut got);
    assert_eq!(got.iter().map(|x| (x.kind, x.ordinal.get())).collect::<Vec<_>>(), vec![(StampKind::Applied, 150)]);
    assert_eq!(rx.omitted(), 1, "the missing Start is one counted omission");
    assert_ne!(got[0].run, 7, "the next report begins a fresh run");
}

/// D4's exclusion (holds at bba8fa86): a Locate's Start that no block ever renders, because the
/// track stops writing at the Locate (a genuinely unnamed boundary, not lost evidence), is no
/// omission: nothing is counted.
#[test]
fn d4_a_start_no_block_ever_rendered_is_no_omission() {
    let mut r = Rig::new(512, 0, |_, _| {});
    r.block();
    r.block();
    r.step();
    r.render();
    r.locate();
    r.s.track_mut(r.a).unwrap().mixer.writing.clear();
    r.block();
    r.block();
    assert!(r.of(r.a).iter().any(|x| x.kind == StampKind::End && !x.unheard), "the rig: the End was delivered");
    assert!(!r.of(r.a).iter().any(|x| x.kind == StampKind::Start), "no Start: nothing rendered it");
    assert_eq!(r.rx.omitted(), 0);
}

/// What decides one play's reports in the reset tests: its steps (serials), the frontier at its
/// Stop, the discarded intervals the table recorded, and where its poisoned hull begins.
struct PlayLog {
    serials: (u64, u64),
    frontier: i64,
    discards: Vec<(i64, i64)>,
    hull: Option<i64>,
}

/// Every published report of the writing tracks is heard exactly when its play presented its output
/// and nothing of that play's discards or frozen hull covers it.
fn check_plays(r: &Rig, plays: &[PlayLog]) -> Vec<(usize, usize)> {
    let mut seen = vec![(0usize, 0usize); plays.len()];
    for x in r.got.iter().filter(|x| !matches!(x.kind, StampKind::Stopped | StampKind::Took)) {
        let j = plays.iter().position(|p| (p.serials.0..=p.serials.1).contains(&x.serial)).unwrap_or_else(|| panic!("no play for {x:?}"));
        let (p, q) = (&plays[j], x.output.get());
        let heard = q < p.frontier && !p.discards.iter().any(|(a, b)| (*a..*b).contains(&q)) && p.hull.is_none_or(|h| q < h);
        assert_eq!(!x.unheard, heard, "play {} (frontier {}, hull {:?}): {x:?}", j + 1, p.frontier, p.hull);
        if heard {
            seen[j].0 += 1;
        } else {
            seen[j].1 += 1;
        }
    }
    seen
}

/// Repeated resets before release (JUDGE3's clarification of commit 0), behind 960 samples of
/// padding: play 1 fills the discard table and its Stop's discard overflows (its hull is frozen);
/// play 2 begins in that Stop's callback, finds the table still full of play 1's intervals, so its
/// Locate and its own Stop overflow too (hull frozen); play 3 begins in that callback as well; only
/// then does a release run. Each play's frozen decision applies to its own held entries; play 3,
/// and play 4 after an ordinary Stop, start fresh: play 4's Locate is recorded and cut. With
/// `saturate`, 15 more writing tracks fill the report ring (nothing is drained until play 3), so
/// reports are dropped (counted) across the resets; every report that is published still obeys its
/// own play. (The built release never waits for ring space: a full ring drops and counts.)
fn repeated_resets(saturate: bool) {
    let extra = if saturate { 15 } else { 0 };
    let mut r = Rig::new(512, 960, |s, _| {
        for _ in 0..extra {
            let t = add_dc_track(s, 0.5, 400_000);
            s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume];
        }
    });
    let release = |r: &mut Rig| {
        if saturate {
            r.rig.eng.release_write_stamps();
        } else {
            r.release();
        }
    };
    let mut plays = Vec::new();
    // Play 1: the table filled, then a Stop whose discard it cannot hold.
    let s0 = r.s.write_serial + 1;
    let mut discards = Vec::new();
    r.block();
    r.block();
    for _ in 0..DISCARDS {
        r.step();
        let p = r.k;
        r.render();
        r.locate();
        discards.push((p, r.k));
        r.step();
        r.render();
        r.present();
        release(&mut r);
    }
    r.step();
    r.render();
    r.present();
    release(&mut r);
    plays.push(PlayLog { serials: (s0, r.s.write_serial), frontier: r.k, discards, hull: Some(r.k) });
    r.stop();
    // Play 2, in the same callback: a Locate and a Stop, both past the full table; no release.
    let s0 = r.s.write_serial + 1;
    for _ in 0..4 {
        r.step();
        r.render();
        r.present();
    }
    r.step();
    let p2 = r.k;
    r.render();
    r.locate();
    r.step();
    r.render();
    r.present();
    plays.push(PlayLog { serials: (s0, r.s.write_serial), frontier: r.k, discards: Vec::new(), hull: Some(p2) });
    r.stop();
    // Play 3, in the same callback; the first release since play 1's Stop.
    let s0 = r.s.write_serial + 1;
    r.step();
    r.render();
    r.present();
    release(&mut r);
    r.release();
    for _ in 0..3 {
        r.block();
    }
    plays.push(PlayLog { serials: (s0, r.s.write_serial), frontier: r.k, discards: Vec::new(), hull: None });
    r.stop();
    r.release();
    // Play 4, after an ordinary Stop: a Locate the table records, cut and confirmed as usual.
    let s0 = r.s.write_serial + 1;
    r.block();
    r.block();
    r.step();
    let p4 = r.k;
    r.render();
    r.locate();
    let r4 = r.k;
    r.block();
    r.block();
    r.block();
    plays.push(PlayLog { serials: (s0, r.s.write_serial), frontier: r.k, discards: vec![(p4, r4)], hull: None });
    r.stop();
    r.release();
    let seen = check_plays(&r, &plays);
    // The rig: each play has heard and unheard reports published (saturated, play 2's were all
    // dropped: the ring was full from play 1 until the release in play 3).
    let full = |(h, u): &(usize, usize)| *h > 0 && *u > 0;
    assert!(seen.iter().enumerate().all(|(j, s)| full(s) || (saturate && j == 1 && *s == (0, 0))), "{seen:?}");
    let s4 = plays[3].serials;
    let fresh = r.of(r.a).iter().any(|x| x.kind == StampKind::Start && !x.unheard && (s4.0..=s4.1).contains(&x.serial));
    assert!(fresh, "play 4's Locate was recorded and cut: a heard Start");
    assert_eq!(saturate, r.rx.dropped() > 0, "the rig: the ring saturated exactly in the saturated variant");
}

#[test]
fn resets_before_release_keep_each_plays_frozen_decision_and_start_fresh() {
    repeated_resets(false);
}

#[test]
fn resets_before_release_with_the_report_ring_saturated_keep_each_plays_frozen_decision() {
    repeated_resets(true);
}

/// The unproven tail across repeated resets: 65 writing tracks routed nowhere, three plays begun in
/// one callback each after a Stop with no release between, then an ordinary fourth: no report of
/// any play is ever heard, and every track's omission is counted in every play.
#[test]
fn resets_before_release_never_publish_an_unproven_tail_heard() {
    let mut r = Rig::new(512, 0, unrouted(UNSURE));
    r.block();
    r.block();
    r.stop();
    r.step();
    r.render();
    r.present();
    r.stop();
    r.step();
    r.render();
    r.present();
    r.release();
    r.block();
    r.stop();
    r.release();
    r.block();
    r.block();
    r.stop();
    r.release();
    assert!(heard_writes(&r).is_empty(), "{:?}", heard_writes(&r).first());
    assert_eq!(r.rx.unrouted(), 4 * (UNSURE as u64 + 1));
}
