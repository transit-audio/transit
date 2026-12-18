//! The delay after each writing stage to Main output (`D_after`, the #614 judgment's C3 rule:
//! "classify the application's output at `q = r + D_after`"), carried by every report as its output
//! ordinal `q` ([`WriteStamp::output`]): a strip reaches Main `A − Δ` after its fader (`q = k + A`,
//! the plan's compensation; with delay compensation off, the master chain's latency `M`, ADR 0072
//! rule 2.16); a master's level stage reaches it after the inserts of the masters that follow it; a
//! VCA's lane after its member path with the least delay.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::heard_tests::Latent;
use crate::tests::{PlanRig, add_dc_track};
use std::sync::atomic::AtomicUsize;
use transit_model::{ChannelFormat, Insert};

const N: usize = 512;

/// A pass-through insert in `slot` of `t` reporting `l` samples of latency.
fn latent(rig: &mut PlanRig, s: &mut Session, t: TrackId, slot: usize, l: usize) {
    s.track_mut(t).unwrap().mixer.inserts[slot] = Some(Insert::new("gain"));
    rig.fakes.push((t, slot, Box::new(Latent(Arc::new(AtomicUsize::new(l))))));
}

/// The session's first master, made when it has none.
fn master(s: &mut Session) -> TrackId {
    match s.tracks.iter().find(|t| t.kind == TrackKind::Master) {
        Some(t) => t.id,
        None => s.add_track(TrackKind::Master, ChannelFormat::Stereo, None),
    }
}

/// A session with compensation `pdc`, the click off, and a rig on it.
fn session(pdc: bool) -> (Session, PlanRig) {
    let mut s = Session::default();
    s.edit.delay_compensation = pdc;
    s.edit.click = false;
    (s, PlanRig::new(N))
}

/// Publishes `s` with the pass's first step, plays four blocks from 0, and returns the reports.
fn play(mut rig: PlanRig, mut s: Session) -> Vec<WriteStamp> {
    rig.publish(&s);
    let mut rx = rig.eng.write_stamps();
    // The pass's first step, adopted with the ring in place: every named lane reports at the first
    // block.
    s.write_serial = 1;
    rig.publish(&s);
    for b in 0..4 {
        rig.render(b * N as i64);
    }
    let mut v = Vec::new();
    rx.drain(&mut v);
    v
}

/// The delays `q − k` the reports of `t` carry (one per distinct value, in order).
fn afters(v: &[WriteStamp], t: TrackId) -> Vec<i64> {
    let mut d: Vec<i64> = v
        .iter()
        .filter(|x| x.track == t && !matches!(x.kind, StampKind::Stopped | StampKind::Took))
        .map(|x| x.output.get() - x.ordinal.get())
        .collect();
    d.dedup();
    d
}

/// A master's level stage is followed by the inserts of every master after it, never by its own
/// (they run before its level stage). Two masters: the first with 200 samples of inserts, the second
/// with 300; an audio track 16 behind its fader. Compensation on: the track reaches Main 516 after
/// its source (`A` = 16 + 200 + 300), the first master 300 after its level stage, the last 0.
/// Compensation off: the track reaches it after the master chain alone (`M` = 500; nothing is
/// offset), the masters as before (their inserts still delay Main).
/// Negative control: every master at 0 (the reading before this change): the first master's 300 is
/// missing.
#[test]
fn a_masters_level_stage_reaches_main_after_the_later_masters_inserts() {
    for (pdc, track_after) in [(true, 516i64), (false, 500)] {
        let (mut s, mut rig) = session(pdc);
        let a = add_dc_track(&mut s, 0.5, 400_000);
        latent(&mut rig, &mut s, a, 0, 16);
        let m1 = master(&mut s);
        latent(&mut rig, &mut s, m1, 0, 200);
        let m2 = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        latent(&mut rig, &mut s, m2, 0, 300);
        for t in [a, m1, m2] {
            s.track_mut(t).unwrap().mixer.writing = vec![AutoParam::Volume];
        }
        let got = play(rig, s);
        assert_eq!(afters(&got, a), vec![track_after], "compensation {pdc}: the track");
        assert_eq!(afters(&got, m1), vec![300], "compensation {pdc}: the first master");
        assert_eq!(afters(&got, m2), vec![0], "compensation {pdc}: the last master");
    }
}

/// A VCA's lane takes effect at each member's fader, so its output occurrence is the one through
/// the member path with the least delay after the fader (one applicable path). Members 960 and 0
/// behind their faders, a third track (not a member) 2,400 behind, a master with 300 of inserts.
/// Compensation on: `A` = 2,700, the members reach Main 1,740 and 2,700 after their faders: the
/// VCA's reports carry 1,740. Compensation off: 300 (the master chain). A VCA with no member keeps
/// its own position (no member path: recorded as a gap in the note).
/// Negative control: the VCA at 0: 1,740 missing.
#[test]
fn a_vcas_lane_reaches_main_through_its_least_delayed_member() {
    for (pdc, vca_after) in [(true, 1_740i64), (false, 300)] {
        let (mut s, mut rig) = session(pdc);
        let a = add_dc_track(&mut s, 0.5, 400_000);
        latent(&mut rig, &mut s, a, 0, 960);
        let b = add_dc_track(&mut s, 0.5, 400_000);
        let c = add_dc_track(&mut s, 0.5, 400_000);
        latent(&mut rig, &mut s, c, 0, 2_400);
        let m = master(&mut s);
        latent(&mut rig, &mut s, m, 0, 300);
        let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
        for t in [a, b] {
            s.track_mut(t).unwrap().mixer.vca = Some(v.0);
        }
        s.track_mut(v).unwrap().mixer.writing = vec![AutoParam::Volume];
        let got = play(rig, s);
        assert_eq!(afters(&got, v), vec![vca_after], "compensation {pdc}");
    }
}

/// The ordinary-track shortcut `q = k + A` equals the general calculation `q = r + D_after` from the
/// executed routing state (the render ordinal where the fader applied, `r = k + Δ`; the delay of
/// the strip's edge into Main, Main's arrival less the strip's output latency; every master's
/// inserts after it) on every block of every fixture: latency 0, 1, 16, 17, 18 and 960 before the
/// writing fader, another track 0, 960 or 2,400 behind (Main's padding after the fader), a master
/// with 0 or 300 of inserts, compensation on and off. Each report also carries the shortcut.
/// Negative control: the reports' delay taken from the device latency (the reading before this
/// change, Main's arrival alone with compensation off): the compensation-off fixtures fail (0, not
/// the master chain's 300).
#[test]
fn the_ordinary_track_shortcut_equals_the_general_calculation() {
    let mut blocks = 0;
    for pdc in [true, false] {
        for before in [0usize, 1, 16, 17, 18, 960] {
            for other in [0usize, 960, 2_400] {
                for chain in [0usize, 300] {
                    let (mut s, mut rig) = session(pdc);
                    let a = add_dc_track(&mut s, 0.5, 400_000);
                    latent(&mut rig, &mut s, a, 0, before);
                    let c = add_dc_track(&mut s, 0.5, 400_000);
                    latent(&mut rig, &mut s, c, 0, other);
                    let m = master(&mut s);
                    latent(&mut rig, &mut s, m, 0, chain);
                    s.track_mut(a).unwrap().mixer.writing = vec![AutoParam::Volume];
                    general::take();
                    let got = play(rig, s);
                    let rows = general::take();
                    assert_eq!(rows.len(), 4, "one row a block");
                    for g in &rows {
                        assert_eq!(g.track, a, "the writing track's rows only");
                        assert_eq!(g.shortcut, g.general, "{pdc} {before} {other} {chain}: {g:?}");
                        blocks += 1;
                    }
                    let want = rows[0].shortcut - rows[0].k0;
                    assert_eq!(afters(&got, a), vec![want], "{pdc} {before} {other} {chain}");
                    let main = if pdc { before.max(other) + chain } else { chain };
                    assert_eq!(want, main as i64, "{pdc} {before} {other} {chain}");
                }
            }
        }
    }
    assert_eq!(blocks, 2 * 6 * 3 * 2 * 4);
}
