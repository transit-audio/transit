//! Settledness and invalidation when the path changes (the #614 judgment's C3, steps 4 and 6, and
//! the maintainer's concession: "Accept explicitly reported automation omissions when presentation
//! cannot be established during path transitions. Preserve the existing automation in those regions
//! and break the written run cleanly."). A Player confirms presentation; here every rendered sample
//! is presented at the end of its block (an equal-rate device that consumed it).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::heard_tests::Latent;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::AtomicUsize;
use transit_model::{ChannelFormat, Insert};

const N: usize = 512;

/// A writing dc track `a` (no latency of its own) and another track `c` whose insert reports
/// `other` samples (Main's padding after `a`'s fader), compensation on, presentation confirmed.
struct Pass {
    rig: PlanRig,
    s: Session,
    a: TrackId,
    rx: WriteStamps,
    /// The render ordinal of the next block.
    k: i64,
    other: Arc<AtomicUsize>,
    got: Vec<WriteStamp>,
    /// Frames per block.
    n: usize,
}

impl Pass {
    fn new(other: usize, shape: impl FnOnce(&mut Session, TrackId)) -> Pass {
        Pass::with(N, other, shape)
    }

    /// [`Pass::new`] rendering blocks of `n` frames.
    fn with(n: usize, other: usize, shape: impl FnOnce(&mut Session, TrackId)) -> Pass {
        let mut s = Session::default();
        s.edit.delay_compensation = true;
        s.edit.click = false;
        let mut rig = PlanRig::new(n);
        let a = add_dc_track(&mut s, 0.5, 400_000);
        let c = add_dc_track(&mut s, 0.5, 400_000);
        let fig = Arc::new(AtomicUsize::new(other));
        s.track_mut(c).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
        rig.fakes.push((c, 0, Box::new(Latent(Arc::clone(&fig)))));
        s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume];
        shape(&mut s, a);
        rig.publish(&s);
        let rx = rig.eng.write_stamps();
        rig.eng.confirm_write_stamps(true);
        Pass { rig, s, a, rx, k: 0, other: fig, got: Vec::new(), n }
    }

    /// One block under a new step (every named lane reports its Applied at the block's first
    /// read); everything rendered is presented and the decided reports released.
    fn block(&mut self) {
        self.render();
        self.rig.eng.presented_to(self.k);
        self.rig.eng.release_write_stamps();
        self.rx.drain(&mut self.got);
    }

    /// One block under a new step, rendered and not yet presented.
    fn render(&mut self) {
        self.s.write_serial += 1;
        let s = self.s.clone();
        self.rig.publish(&s);
        self.rig.render(self.k);
        self.k += self.n as i64;
    }

    /// One device callback of `blocks` blocks, as a Player renders it: `each(self, k)` before the
    /// block at render ordinal `k`; the device takes everything at the callback's end, and the
    /// decided reports are released.
    fn callback(&mut self, blocks: usize, mut each: impl FnMut(&mut Pass, i64)) {
        for _ in 0..blocks {
            each(self, self.k);
            self.render();
        }
        self.rig.eng.presented_to(self.k);
        self.rig.eng.release_write_stamps();
        self.rx.drain(&mut self.got);
    }

    fn blocks(&mut self, n: usize) {
        for _ in 0..n {
            self.block();
        }
    }

    /// A Stop (the mix's reset: the play ends, the delay lines are cleared, the render ordinals
    /// begin again), its reports released; the next play starts at position 0.
    fn stop(&mut self) {
        self.rig.eng.reset();
        self.k = 0;
        self.rig.eng.release_write_stamps();
        self.rx.drain(&mut self.got);
    }

    /// `t`'s reports as (kind, source ordinal, unheard), in arrival order.
    fn of(&self, t: TrackId) -> Vec<(StampKind, i64, bool)> {
        self.got
            .iter()
            .filter(|x| x.track == t && !matches!(x.kind, StampKind::Stopped | StampKind::Took))
            .map(|x| (x.kind, x.ordinal.get(), x.unheard))
            .collect()
    }
}

use StampKind::{Applied, End, Start};
const H: bool = false;
const U: bool = true;

/// Main's padding after the writing fader drops from 960 to 0 at render ordinal 2,048 (the other
/// track's plug-in stops reporting latency): the writing track's edge into Main crossfades to the
/// new delay. Every application whose output had not been presented when the path changed (`q =
/// k + 960 >= 2,048`, so `k >= 1,088`) is unproven, and so is everything until the first block
/// that renders wholly on the settled new path (2,560). The ride ends at the last presented read
/// (End 1,087), the stretch keeps its old automation (its reports arrive unheard), the run starts
/// again at 2,560 with a real value, and one omission is counted. Every application before and
/// after is written (Applied heard).
/// Negative control: no invalidation (the path change ignored): 1,536 and 2,048 arrive heard.
#[test]
fn a_path_change_omits_the_unproven_stretch_and_writes_the_rest() {
    let mut p = Pass::new(960, |_, _| {});
    p.blocks(4);
    p.other.store(0, std::sync::atomic::Ordering::Relaxed);
    p.blocks(4);
    p.stop();
    let want = vec![
        (Applied, 0, H),
        (Applied, 512, H),
        (Applied, 1_024, H),
        (End, 1_087, H),
        (Applied, 1_536, U),
        (Applied, 2_048, U),
        (Start, 2_560, H),
        (Applied, 2_560, H),
        (Applied, 3_072, H),
        (Applied, 3_584, H),
        (End, 4_095, H),
    ];
    assert_eq!(p.of(p.a), want);
    assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (1, 0, 0), "one omission, for the path change");
}

/// The reverse: the padding rises to 960 at 2,048 from 480 (the line is live: the tap crossfades).
/// The ride ends at its last read presented on the old path (End 1,567: `k = 2,048 - 480`), the
/// block that moved is omitted, and the run starts again at 2,560, the first block wholly on the
/// settled path, going on behind 960 samples of delay; the Stop clears the delay lines, so the last
/// presented read ends it (End 4,671) and what follows is unheard (a proven discard, not an
/// omission). (The rise from 0, an idle line's restart, was a row here until the coordinator's
/// carve-out of 2026-12-16: it is steady now, below.)
/// Negative control: no invalidation: 2,048 arrives heard.
#[test]
fn a_path_that_grows_its_delay_is_unproven_until_it_has_settled() {
    {
        let (from, end) = (480usize, 1_567i64);
        let mut p = Pass::new(from, |_, _| {});
        p.blocks(4);
        p.other.store(960, std::sync::atomic::Ordering::Relaxed);
        p.blocks(7);
        p.stop();
        let want = vec![
            (Applied, 0, H),
            (Applied, 512, H),
            (Applied, 1_024, H),
            (Applied, 1_536, H),
            (End, end, H),
            (Applied, 2_048, U),
            (Start, 2_560, H),
            (Applied, 2_560, H),
            (Applied, 3_072, H),
            (Applied, 3_584, H),
            (Applied, 4_096, H),
            (Applied, 4_608, H),
            (End, 4_671, H),
            (Applied, 5_120, U),
            (End, 5_631, U),
        ];
        assert_eq!(p.of(p.a), want, "from {from}");
        assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (1, 0, 0), "from {from}");
    }
}

/// The coordinator's carve-out from C3 (2026-12-16; the real-writer property's seeds 67, 75, 81 and
/// 121): the padding rises to 960 at 2,048 from 0. The writing strip's output edge read at delay 0,
/// so its line was idle (nothing of an earlier block resident in it); the line restarts at 960 from
/// silence with no crossfade, and the delay after the stage grows by exactly the edge's growth.
/// Every application is heard once (before the change at delay 0, after it at 960): all are
/// written, no stretch opens, nothing is cut but the Stop's End, nothing is counted.
/// Negative control: the carve-out off (the restart taken as a change): End 2,047, 2,048 unheard,
/// one omission (the row this case had in the test above).
#[test]
fn an_idle_line_restarting_at_a_longer_delay_is_steady() {
    let mut p = Pass::new(0, |_, _| {});
    p.blocks(4);
    p.other.store(960, std::sync::atomic::Ordering::Relaxed);
    p.blocks(7);
    p.stop();
    let want = vec![
        (Applied, 0, H),
        (Applied, 512, H),
        (Applied, 1_024, H),
        (Applied, 1_536, H),
        (Applied, 2_048, H),
        (Applied, 2_560, H),
        (Applied, 3_072, H),
        (Applied, 3_584, H),
        (Applied, 4_096, H),
        (Applied, 4_608, H),
        (End, 4_671, H),
        (Applied, 5_120, U),
        (End, 5_631, U),
    ];
    assert_eq!(p.of(p.a), want);
    assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (0, 0, 0));
}

/// The hole an idle restart leaves in the track's output (the real-writer property's seeds 29, 108,
/// 115 and 121 once the carve-out was in): the padding rises 0 to 960 at 2,048, the restart block
/// renders (its output from 3,008) and the play stops with everything rendered presented (2,560).
/// Nothing of the track lies in `[2,048, 3,008)`, so the track's last presented read is the last before the restart: the
/// Stop's cut End is made there (End 2,047 heard) and the restart block's report is unheard.
/// Negative control: the cut End only where a block's output covers `from - 1` (the rule before
/// the hole): no heard End, and the run's last point is the Applied at 1,536.
#[test]
fn a_stop_in_an_idle_restarts_hole_ends_the_run_at_its_last_presented_read() {
    let mut p = Pass::new(0, |_, _| {});
    p.blocks(4);
    p.other.store(960, std::sync::atomic::Ordering::Relaxed);
    p.render();
    p.rig.eng.presented_to(p.k);
    p.stop();
    let want =
        vec![(Applied, 0, H), (Applied, 512, H), (Applied, 1_024, H), (Applied, 1_536, H), (End, 2_047, H), (Applied, 2_048, U), (End, 2_559, U)];
    assert_eq!(p.of(p.a), want);
    assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (0, 0, 0));
}

/// What the carve-out still takes as unproven, inside the same run: after an idle restart (0 to
/// 300 at 1,024), a live line's change (300 to 600 at 2,048, a crossfade) opens a stretch whose
/// reads below the restart were made under the delay before it. Blocks of 512, every block
/// presented at its end, so the frontier at 2,048 is 2,048: `P - 300 = 1,748` (the reads from the
/// restart's 1,024 on were made under 300): the ride ends at 1,747, one omission is counted.
/// Negative control: the carve-out widened to any delay change: no End at 1,747, nothing counted.
#[test]
fn a_live_line_change_after_an_idle_restart_is_still_unproven() {
    let mut p = Pass::new(0, |_, _| {});
    p.blocks(2);
    p.other.store(300, std::sync::atomic::Ordering::Relaxed);
    p.blocks(2);
    p.other.store(600, std::sync::atomic::Ordering::Relaxed);
    p.blocks(4);
    p.stop();
    let heard: Vec<(StampKind, i64)> = p.of(p.a).into_iter().filter(|x| !x.2 && x.0 != Applied).map(|x| (x.0, x.1)).collect();
    assert_eq!(heard.first(), Some(&(End, 1_747)), "{:?}", p.of(p.a));
    assert_eq!(p.rx.unsettled(), 1);
}

/// A settled path never omits: 960 samples of padding throughout, every application written, the
/// Stop's cut at the last presented read, nothing counted.
/// Negative control: every block taken as a change (the delay compared with itself shifted): an
/// omission is counted.
#[test]
fn a_settled_path_writes_every_presented_application_and_counts_nothing() {
    let mut p = Pass::new(960, |_, _| {});
    p.blocks(6);
    p.stop();
    let want = vec![
        (Applied, 0, H),
        (Applied, 512, H),
        (Applied, 1_024, H),
        (Applied, 1_536, H),
        (Applied, 2_048, H),
        (End, 2_111, H),
        (Applied, 2_560, U),
        (End, 3_071, U),
    ];
    assert_eq!(p.of(p.a), want);
    assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (0, 0, 0));
}

/// A strip whose output does not reach Main (no output; a direct hardware output that no device
/// takes in this rig) has no path whose presentation this design can establish: every report
/// arrives unheard (nothing is written, the old curve stays), nothing is cut, and one omission is
/// counted per play, under its own reason.
/// Negative control: an unrouted strip taken as settled: its Applied reports arrive heard.
#[test]
fn a_strip_not_routed_to_main_writes_nothing_and_counts_one_omission_per_play() {
    for route in [Route::None, Route::Hardware("Out 3-4".into())] {
        let mut p = Pass::new(0, |s, a| s.track_mut(a).unwrap().mixer.output = route.clone());
        p.blocks(3);
        p.stop();
        p.blocks(2);
        p.stop();
        let want =
            vec![(Applied, 0, U), (Applied, 512, U), (Applied, 1_024, U), (End, 1_535, U), (Applied, 0, U), (Applied, 512, U), (End, 1_023, U)];
        assert_eq!(p.of(p.a), want, "{route:?}");
        assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (0, 2, 0), "{route:?}");
    }
}

/// A strip routed to an aux whose output reaches Main is proven through both edges: written like a
/// Main-routed strip, nothing counted.
/// Negative control: a bus route taken as unrouted: an omission is counted.
#[test]
fn a_strip_through_a_settled_aux_is_written() {
    let mut p = Pass::new(0, |s, a| {
        let bus = s.add_bus("Aux", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
    });
    p.blocks(3);
    p.stop();
    let want = vec![(Applied, 0, H), (Applied, 512, H), (Applied, 1_024, H), (End, 1_535, H)];
    assert_eq!(p.of(p.a), want);
    assert_eq!((p.rx.unsettled(), p.rx.unrouted(), p.rx.omitted()), (0, 0, 0));
}

/// The coordinator's ruling on a VCA with no live member: its ride reaches no audible path, so
/// there is no presentation to prove and nothing unheard to protect: its reports keep `q = k` and
/// are written as presented, and no omission is announced.
/// Negative control: a VCA without members taken as unproven: an omission is counted.
#[test]
fn a_vca_with_no_live_member_keeps_its_own_position_and_omits_nothing() {
    let mut v = TrackId(0);
    let mut p = Pass::new(960, |s, _| {
        v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
        s.track_mut(v).unwrap().mixer.writing = vec![AutoParam::Volume];
    });
    p.blocks(3);
    p.stop();
    let want = vec![(Applied, 0, H), (Applied, 512, H), (Applied, 1_024, H), (End, 1_535, H)];
    assert_eq!(p.of(v), want);
    assert!(p.got.iter().filter(|x| x.track == v).all(|x| x.output == OutputOrd::new(x.ordinal.get())), "q = k");
    assert_eq!(p.rx.unsettled() + p.rx.unrouted() + p.rx.omitted(), 0);
}

/// An inactive VCA controls no member (ADR 0058 decision 6, amended 2026-12-14), so its ride is that
/// of a VCA with no live member whatever its members' routes: `q = k`, heard, no omission.
#[test]
fn an_inactive_vca_keeps_its_own_position_whatever_its_members_routes() {
    for output in [Route::Main, Route::None] {
        let mut v = TrackId(0);
        let mut p = Pass::new(960, |s, a| {
            v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
            s.track_mut(v).unwrap().mixer.writing = vec![AutoParam::Volume];
            s.track_mut(v).unwrap().inactive = true;
            let member = s.track_mut(a).unwrap();
            member.mixer.writing.clear();
            member.mixer.output = output.clone();
            member.mixer.vca = Some(v.0);
        });
        p.blocks(3);
        p.stop();
        let want = vec![(Applied, 0, H), (Applied, 512, H), (Applied, 1_024, H), (End, 1_535, H)];
        assert_eq!(p.of(v), want, "{output:?}");
        assert!(p.got.iter().filter(|x| x.track == v).all(|x| x.output == OutputOrd::new(x.ordinal.get())), "q = k, {output:?}");
        assert_eq!(p.rx.unsettled() + p.rx.unrouted() + p.rx.omitted(), 0, "{output:?}");
    }
}

/// A VCA's lane is proven through a settled member path only: with one member routed to Main and
/// one not routed, its reports go through the routed member; with only the unrouted member, the
/// VCA has members but no proven path, so its reports arrive unheard and one omission is counted
/// (unrouted: its only member reaches no output).
/// Negative control: the minimum taken over every live member regardless of its path: the
/// unrouted-only VCA's reports arrive heard.
#[test]
fn a_vca_is_proven_through_a_settled_member_only() {
    for routed in [true, false] {
        let mut v = TrackId(0);
        let mut p = Pass::new(0, |s, a| {
            v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
            s.track_mut(v).unwrap().mixer.writing = vec![AutoParam::Volume];
            s.track_mut(a).unwrap().mixer.writing.clear();
            let b = add_dc_track(s, 0.5, 400_000);
            s.track_mut(b).unwrap().mixer.output = Route::None;
            s.track_mut(b).unwrap().mixer.vca = Some(v.0);
            if routed {
                s.track_mut(a).unwrap().mixer.vca = Some(v.0);
            }
        });
        p.blocks(3);
        p.stop();
        let u = !routed;
        let want = vec![(Applied, 0, u), (Applied, 512, u), (Applied, 1_024, u), (End, 1_535, u)];
        assert_eq!(p.of(v), want, "routed member {routed}");
        assert_eq!((p.rx.unsettled(), p.rx.unrouted()), (0, u64::from(!routed)), "routed member {routed}");
    }
}

/// Review B1 of #614 paths (commits 0 to 3), the mix's half: two unproven stretches open for one
/// track inside one device callback (128-sample blocks, a 2,048-frame callback over `[1,024,
/// 3,072)`, the frontier 1,024 from the callback before). Main's padding rises 32 to 300 at 1,152
/// (stretch 1 from `1,024 - 32 = 992`: the ride ends at its last presented read, End 991; the
/// padding starts at 32, not 0, since the coordinator's carve-out of 2026-12-16: a rise from 0
/// restarts an idle line and opens no stretch, and this case needs two); the path settles and
/// the stretch closes (a Start, its run's first read); the padding rises again, 300 to 600, at
/// 1,792. Every read before the second run's first read was either presented under the earlier
/// delay (frontier 1,024 at padding 0) or lies in stretch 1, so stretch 2 starts no earlier than
/// that first read. Its End must never land inside the first run: the heard reports of each run
/// arrive in non-decreasing source order, and the first run ends exactly at 991.
/// Negative control: `from` not clamped to the run's first read (`P - D_after` taken with the
/// current delay for reads made under an earlier one): stretch 2 starts at 724 and blocks the End
/// at 991, and its own End at 723 is published heard after the first run's Applied at 896.
#[test]
fn a_second_stretch_in_one_callback_never_ends_the_earlier_run_below_its_reads() {
    let mut p = Pass::with(128, 32, |_, _| {});
    p.callback(8, |_, _| {});
    p.callback(16, |p, k| match k {
        1_152 => p.other.store(300, std::sync::atomic::Ordering::Relaxed),
        1_792 => p.other.store(600, std::sync::atomic::Ordering::Relaxed),
        _ => {}
    });
    p.callback(16, |_, _| {});
    p.stop();
    let heard: Vec<WriteStamp> = p.got.iter().filter(|x| x.track == p.a && !x.unheard && matches!(x.kind, Applied | End | Start)).copied().collect();
    let shown: Vec<(StampKind, i64, u64)> = heard.iter().map(|x| (x.kind, x.ordinal.get(), x.run)).collect();
    for (i, x) in heard.iter().enumerate() {
        let newest = heard[..i].iter().filter(|y| y.run == x.run).map(|y| y.ordinal.get()).max();
        assert!(
            newest.is_none_or(|n| x.ordinal.get() >= n),
            "{:?} at {} arrives below its run's read {newest:?}: {shown:?}",
            x.kind,
            x.ordinal.get()
        );
    }
    let r0 = heard[0].run;
    let ends: Vec<i64> = heard.iter().filter(|x| x.run == r0 && x.kind == End).map(|x| x.ordinal.get()).collect();
    assert_eq!(ends, vec![991], "the first run ends at its last presented read: {shown:?}");
}

/// The segment rule, S2' (restated from step 4.7's per-entry `unsettled` flag, which no longer
/// exists): 300 samples of padding (the writing strip's line is live), two blocks presented, the
/// third rendered and discarded by a Locate (its Applied 1,024 has `q` 1,324 in `[1,024, 1,536)`).
/// Nothing is held: the discarded application is final at once, unheard and not flagged. With the
/// padding steady nothing is counted. With the padding rising to 960 while the discarded audio may
/// still be in the strip's line (the longer delay can replay it at a presented output), ONE
/// `unsettled` omission is counted for the movement, beside the one the rise's own unproven
/// stretch counts (a live line's crossfade).
/// Negative control: the movement count off (`storage_moved` returning at once): the moving case
/// counts 1.
#[test]
fn a_discarded_application_is_final_at_once_and_its_storage_moving_is_counted_once() {
    for moves in [false, true] {
        let mut p = Pass::new(300, |_, _| {});
        p.blocks(2);
        p.render();
        p.rig.eng.discard_unpresented();
        p.rig.eng.release_write_stamps();
        p.rx.drain(&mut p.got);
        let x = p.got.iter().find(|x| x.track == p.a && x.kind == Applied && x.ordinal.get() == 1_024).copied();
        assert_eq!(x.map(|x| x.unheard), Some(true), "moves {moves}: final at once, unheard");
        p.blocks(2);
        if moves {
            p.other.store(960, std::sync::atomic::Ordering::Relaxed);
        }
        p.blocks(6);
        let counted = p.rx.unsettled();
        p.stop();
        assert_eq!(counted, if moves { 2 } else { 0 }, "moves {moves}: the omissions counted");
    }
}

/// The segment rule, S2' (restated from step 4.7's per-track holds, which no longer exist): two
/// writing tracks, `a` behind 300 samples of padding (its line is live) and `c`, whose own insert
/// reports those 300 samples (its line into Main is idle). The third block is discarded by a
/// Locate: `a`'s Applied 1,024 (`q` 1,324) is decided unheard at once (nothing waits while it is
/// resident), and `c`'s Applied at the next block is released with that block; `a`'s Applied 1,024
/// leaves before anything of `a` after it.
/// Negative control: `a`'s discarded Applied held while resident (the step 4.7 wait): it is not
/// delivered with the Locate's release.
#[test]
fn a_discarded_application_is_decided_at_once_and_delays_no_track() {
    let mut c = TrackId(0);
    let mut p = Pass::new(300, |s, a| {
        c = s.tracks.iter().map(|t| t.id).find(|t| *t != a).unwrap();
        s.track_mut(c).unwrap().mixer.writing = vec![AutoParam::Volume];
    });
    p.blocks(2);
    p.render();
    p.rig.eng.discard_unpresented();
    p.rig.eng.release_write_stamps();
    p.rx.drain(&mut p.got);
    assert!(p.of(p.a).contains(&(Applied, 1_024, U)), "a's discarded Applied 1,024 is decided unheard at once: {:?}", p.of(p.a));
    p.block();
    // `c` reads 300 samples ahead (its own latency): its block at 1,536 is source ordinal 1,236.
    assert!(p.of(c).contains(&(Applied, 1_236, H)), "c's block at 1,536 is released with it: {:?}", p.of(c));
    p.blocks(6);
    p.stop();
    let a = p.of(p.a);
    let at = a.iter().position(|x| x.0 == Applied && x.1 == 1_024).unwrap_or_else(|| panic!("a's Applied 1,024 delivered: {a:?}"));
    assert!(a[..at].iter().all(|x| x.1 < 1_024), "nothing of a after it is released before it: {a:?}");
}

/// The segment rule, S2', for a gap no report carries (restated from step 4.7's flag on the cut
/// Start, which no longer exists; the real-writer property's seed 98): the third block is rendered
/// and only its first 412 samples presented before a Locate, so `[1,436, 1,536)` is discarded:
/// applications in the middle of a block, carried only by the discard's cut pair (End before,
/// Start at 1,536). The cut Start is published heard and unflagged in both cases. Steady padding:
/// nothing counted. Padding rising to 960 while the gap may still be in the strip's line: one
/// omission for the rise's own unproven stretch and ONE for the storage movement over the
/// discarded gap.
/// Negative control: the movement count off: the moving case counts 1.
#[test]
fn a_discarded_gaps_storage_moving_is_counted_once_and_its_cut_start_is_unflagged() {
    for moves in [false, true] {
        let mut p = Pass::new(300, |_, _| {});
        p.blocks(2);
        p.render();
        p.rig.eng.presented_to(p.k - 100);
        p.rig.eng.discard_unpresented();
        p.rig.eng.release_write_stamps();
        p.rx.drain(&mut p.got);
        p.blocks(2);
        if moves {
            p.other.store(960, std::sync::atomic::Ordering::Relaxed);
        }
        p.blocks(6);
        let counted = p.rx.unsettled();
        p.stop();
        let starts: Vec<(i64, bool)> =
            p.got.iter().filter(|x| x.track == p.a && x.kind == Start && x.output.get() == 1_536).map(|x| (x.ordinal.get(), x.unheard)).collect();
        assert_eq!(starts.iter().map(|x| x.1).collect::<Vec<_>>(), vec![false], "moves {moves}: {starts:?}");
        assert_eq!(counted, if moves { 2 } else { 0 }, "moves {moves}: the omissions counted");
    }
}

/// The review of #614 r8 (codex-review-614-r8.md), (c), the wrong recorded value, as stated: 48
/// kHz, blocks of 64; 64 samples at 0 dB; the writing strip skipped for one block (the scheduling
/// seam's skip, as recovery and the pool skip a strip) while the session adopts -6 dB; two more
/// blocks rendered; everything presented; the Stop. The fader's glide toward -6 dB runs from the
/// block the strip resumes in. The confirmed End at source ordinal 255 must write what was heard
/// there: the step's value plus where the glide stood, as the interface reads the reports (the
/// value of the newest Applied's step; its glide only when that Applied moved the lane and named a
/// glide start), against the level the strip actually played at 255 (decoded from Main: the other
/// track's constant share taken out; the writing strip's share at sample 10 is 0 dB).
/// Red at c8c6d00c exactly as the review derived it: the skipped block reported the step's Applied
/// at 64 with the stale idle glide (0), so the End wrote -6 dB where -0.598 dB was heard. Now the
/// skipped block reports nothing (the run's cached End at 63 closes it) and the Applied is reported
/// at 128, where the stage applied the step and its glide started (+6 dB from the target).
/// Negative control: a skipped strip reported as if processed: -6 dB again.
#[test]
fn a_skipped_block_writes_the_value_heard_after_it() {
    let mut p = Pass::with(64, 0, |_, _| {});
    let mut out = Vec::new();
    for b in 0..4 {
        if b < 2 {
            p.s.track_mut(p.a).unwrap().mixer.volume_db = if b == 0 { 0.0 } else { -6.0 };
            p.s.write_serial += 1;
        }
        let s = p.s.clone();
        p.rig.publish(&s);
        if b == 1 {
            let table = p.rig.eng.plan.as_deref().unwrap().tables.strip_of(p.a).unwrap();
            p.rig.eng.mute_next_block(&[(table, crate::sched_seam::Mute::Skip)]);
        }
        out.extend_from_slice(&p.rig.render(p.k)[0]);
        p.rig.eng.mutes.clear();
        p.k += 64;
        p.rig.eng.presented_to(p.k);
        p.rig.eng.release_write_stamps();
        p.rx.drain(&mut p.got);
    }
    p.stop();
    let other = out[64 + 10];
    let own = out[10] - other;
    let heard = |i: usize| 20.0 * ((out[i] - other) / own).log10();
    let step = |serial: u64| if serial <= 1 { 0.0f32 } else { -6.0 };
    let (mut value, mut serial, mut gliding) = (None, 0, false);
    let mut written = None;
    for x in p.got.iter().filter(|x| x.track == p.a && x.lane == StampLane::Volume) {
        match x.kind {
            Applied => {
                let moved = x.serial != serial;
                serial = x.serial;
                value = Some(step(x.serial));
                if moved {
                    gliding = x.glide_db != 0.0;
                }
            }
            StampKind::GlideEnd => gliding = false,
            End if x.ordinal.get() == 255 && !x.unheard => written = value.map(|v| v + if gliding { x.glide_db } else { 0.0 }),
            _ => {}
        }
    }
    let shown: Vec<_> = p
        .got
        .iter()
        .filter(|x| x.track == p.a && x.lane == StampLane::Volume)
        .map(|x| (x.kind, x.ordinal.get(), x.serial, x.glide_db, x.unheard))
        .collect();
    let w = written.unwrap_or_else(|| panic!("no heard End at 255: {shown:?}"));
    assert!((w - heard(255)).abs() < 0.05, "written {w} dB at 255, heard {} dB: {shown:?}", heard(255));
}
