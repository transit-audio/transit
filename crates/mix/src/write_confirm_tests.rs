//! Commit 0 of #614's presentation across paths: four defects of the confirmed writes, each with
//! its red test (the judgment's minimal case) and a rig control that holds without the defect. The
//! maintainer's requirement they break: never overwrite unheard automation, never lose automation
//! that should have been written; an omission is announced, never silent.
#![allow(clippy::unwrap_used)]

use super::confirm::{DISCARDS, UNSURE};
use super::*;
use crate::heard_tests::Latent;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::AtomicUsize;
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
        rig.fakes.push((a, 0, Box::new(Latent(own))));
        s.track_mut(c).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((c, 0, Box::new(Latent(fig))));
        s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume];
        shape(&mut s, a);
        rig.publish(&s);
        let rx = rig.eng.write_stamps();
        rig.eng.confirm_write_stamps(true);
        Rig { rig, s, a, rx, k: 0, n, got: Vec::new() }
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
