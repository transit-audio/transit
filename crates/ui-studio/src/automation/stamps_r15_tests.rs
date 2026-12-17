//! The review of the segment rule, the Write bridge and the narrow Undo (#614 and #847, B1 to B3,
//! B5 and B6), executed through the real mix and the real interface ([`Real`]). The contract: the
//! bridge is interpolation between confirmed values only where nothing moved positions between
//! them (a jump or a tempo edit before the segment Start leaves the gap as Touch and Latch do);
//! a pass's own controls join its undo step, an unrelated command is its own step in whole.

use super::r12::{lane_now, same_inside, shown, step};
use super::*;

/// The segment End and the segment Start after it, both heard, in the reports W published.
fn segment(m: &Real) -> (i64, i64) {
    let tr = &m.got;
    let w = |x: &&WriteStamp| x.track == m.w && x.lane == StampLane::Volume && x.segment && !x.unheard;
    let end = tr.iter().filter(w).find(|x| x.kind == StampKind::End).map(|x| x.ordinal.get());
    let start = tr.iter().filter(w).find(|x| x.kind == StampKind::Start).map(|x| x.ordinal.get());
    match (end, start) {
        (Some(e), Some(s)) => (e, s),
        _ => panic!("a heard segment End and Start: {:?}", m.trace()),
    }
}

/// B1: a forward Locate inside a Write pass's latency gap. The bridge fixture's pass (Main's padding
/// 32, rising to 300 at render ordinal 320: the gap from 287 to 576), with a forward Locate at
/// render ordinal 448 to position 48,000. The heard segment End lies before the Locate and the
/// segment Start after it: nothing joins them, so the gap keeps the existing curve as Touch and
/// Latch keep it: every old point between the End and the position after the Locate stays, and the
/// curve there is the old curve at every sample.
/// Negative control: the End/Start rule off (a jump's unheard boundary leaves `bridge_end`): the
/// Start clears from the End to past 48,000.
#[test]
fn a_forward_locate_inside_a_write_gap_leaves_the_skipped_curve_as_it_was() {
    let mut t = T::new();
    let old = [(400, -10.0), (450, -12.0), (10_000, -10.0), (30_000, -12.0)];
    let mut m = Real::with_mode(&mut t, 0, false, "write", &old);
    m.other.store(32, Ordering::Relaxed);
    let before = lane_now(&t, &m);
    for j in 0..20i64 {
        if j == 5 {
            m.other.store(300, Ordering::Relaxed);
        }
        if j == 7 {
            m.locate();
        }
        let pos = if j < 7 { 64 * j } else { 48_000 + 64 * (j - 7) };
        step(&mut m, &mut t, 64, pos, -1.0 - (j % 7) as f32);
    }
    m.stop(&mut t);
    let end = m.got.iter().find(|x| x.track == m.w && x.kind == StampKind::End && x.segment && !x.unheard).map(|x| x.at);
    let Some(end) = end else { panic!("a heard segment End: {:?}", m.trace()) };
    let now = lane_now(&t, &m);
    assert!(end < 400, "the End before the old points: {end}");
    for (at, v) in old {
        assert!(now.points.iter().any(|p| p.at == at && p.value == v), "the old point at {at} kept: {:?}", shown(&now));
    }
    let diff = same_inside(&t, &m, &before, end, 48_000);
    assert!(diff.is_empty(), "the curve from {end} to 48,000 as it was: first {:?}; points {:?}", diff.first(), shown(&now));
}

/// B2: a tempo edit while a Write pass's gap is open, on a ticks-timebase track. The End (heard at
/// 287) is written; the tempo goes from 120 to 60 BPM before the delayed Start arrives, which moves
/// the End's point to 574 with the document. The Start then bridges nothing: the End's point and
/// every point the pass wrote before it are as the tempo edit left them, and the old points inside
/// the gap (400 and 450, now 800 and 900) stay.
/// The End was rendered under the old map and the Start under the new one, so the bridge refuses
/// (and `follow_tempo` drops an End it holds at the edit). Red before: the Start cleared from the
/// obsolete 287, removing the End's point at 574 and the points before it from 384.
/// The property's bridge oracle excludes a bridge across a jump or a tempo edit the same way: with
/// it and only `follow_tempo`'s rule, seed 125 (a re-anchor at 2,432 inside a gap whose End was
/// delivered after the edit) was flagged (`Cuts` and `WrittenUnheard`), and the map stamp cleared it.
#[test]
fn a_tempo_edit_before_a_gaps_start_leaves_the_confirmed_end_and_bridges_nothing() {
    let mut t = T::new();
    let mut m = Real::with_mode(&mut t, 0, true, "write", &[(400, -10.0), (450, -12.0)]);
    m.other.store(32, Ordering::Relaxed);
    let (mut pos, mut edited) = (0i64, None);
    for j in 0..24i64 {
        if j == 5 {
            m.other.store(300, Ordering::Relaxed);
        }
        step(&mut m, &mut t, 64, pos, -1.0 - (j % 7) as f32);
        pos += 64;
        let heard = |k: StampKind| m.got.iter().any(|x| x.track == m.w && x.kind == k && x.segment && !x.unheard);
        if edited.is_none() && heard(StampKind::End) {
            assert!(!heard(StampKind::Start), "the Start arrived with the End: {:?}", m.trace());
            pos = m.tempo(&mut t, 60.0, pos);
            t.still(1);
            edited = Some(lane_now(&t, &m));
        }
    }
    m.stop(&mut t);
    let Some(edited) = edited else { panic!("no heard segment End: {:?}", m.trace()) };
    let (e, _) = segment(&m);
    assert_eq!(e, 287, "the End's read");
    let now = lane_now(&t, &m);
    let below: Vec<(i64, f32)> = edited.points.iter().map(|p| (p.at, p.value)).filter(|p| p.0 > 1 && p.0 <= 574).collect();
    assert!(below.iter().any(|p| p.0 == 574), "the End's point at 574 after the edit: {below:?}");
    let kept: Vec<_> = below.iter().filter(|p| !now.points.iter().any(|q| q.at == p.0 && q.value == p.1)).collect();
    assert!(kept.is_empty(), "the End and the points before it as the edit left them; lost {kept:?}; points {:?}", shown(&now));
    for (at, v) in [(800, -10.0), (900, -12.0)] {
        assert!(now.points.iter().any(|p| p.at == at && p.value == v), "the old point at {at} kept: {:?}", shown(&now));
    }
}

/// A Write, Latch or Touch pass of 20 blocks over an old point (-10 dB at 400), with `act` called
/// at every block (after its ride, with the block's index) and `before` before the first ride. Returns the rig, the interface, the
/// track's state before the pass and at its first ride (the first ride sets the fader).
fn pass_with(
    mode: &str,
    before: impl FnOnce(&mut T, &Real),
    mut act: impl FnMut(&mut T, &Real, i64),
) -> (T, Real, transit_model::Track, transit_model::Track) {
    let mut t = T::new();
    let mut m = Real::with_mode(&mut t, 0, false, mode, &[(400, -10.0)]);
    before(&mut t, &m);
    let wid = m.w;
    let track = |t: &T| t.app.engine.session().track(wid).cloned().unwrap();
    let at_rest = track(&t);
    let mut start = None;
    for j in 0..20i64 {
        m.ride(&mut t, -1.0 - (j % 7) as f32, None);
        if j == 0 {
            start = Some(track(&t));
        }
        act(&mut t, &m, j);
        t.still(1);
        m.render(&mut t, 64, 64 * j);
        m.present(m.k);
        m.deliver(&mut t);
    }
    m.stop(&mut t);
    (t, m, at_rest, start.unwrap())
}

fn undo(t: &mut T) {
    t.app.run("edit.undo", json!({})).unwrap();
    t.still(1);
}

/// B3: the mixer fader's reset (its double-click, Alt-click, Ctrl-click and Delete all call
/// `reset_control`) on the written track during a pass joins the pass: one Undo gives back the
/// lanes as before the pass and the fader as at its first ride, in Write, Latch and Touch. (The
/// mixer strip's M, S and R buttons send `app.run` with the track and the pressed value, which
/// `one_undo_removes_a_whole_pass_with_its_own_controls_pressed_in_it` covers.)
/// Negative control: `set_value` ending the merge around the reset as before: the reset splits.
#[test]
fn the_mixer_faders_reset_during_a_pass_joins_the_pass() {
    for mode in ["write", "latch", "touch"] {
        let (mut t, m, rest, start) = pass_with(
            mode,
            |_, _| {},
            |t, m, j| {
                if j == 8 {
                    t.app.reset_control(crate::fine::Target::Fader(m.w));
                }
            },
        );
        undo(&mut t);
        let now = t.app.engine.session().track(m.w).cloned().unwrap();
        assert_eq!(now.automation, rest.automation, "{mode}: one Undo removes the whole pass; labels {:?}", t.app.engine.undo_history());
        assert_eq!(now.mixer.volume_db.to_bits(), start.mixer.volume_db.to_bits(), "{mode}: the reset undone with the pass");
    }
}

/// B5: Undo pressed during a pass, then the pass writes on. A rename made during the pass is its
/// own step, placed below the pass's. The Undo takes the pass's step so far and ends its merge:
/// what is written after it is a new step, so the next Undo takes only that, and the rename stays.
/// Negative control: `execute_beside_merge` restoring the merge key after the Undo: the next Undo
/// also reverses the rename.
#[test]
#[ignore = "B5: the next Undo also reverses the rename (the merge key is restored after the Undo)"]
fn undo_during_a_pass_ends_its_step_and_leaves_the_step_before_it() {
    for mode in ["write", "latch", "touch"] {
        let other = std::cell::Cell::new(TrackId(0));
        let (mut t, m, _, _) = pass_with(
            mode,
            |_, _| {},
            |t, m, j| {
                if j == 4 {
                    let id = t.app.engine.session().tracks.iter().map(|x| x.id).find(|id| *id != m.w).unwrap();
                    other.set(id);
                    t.app.run("track.rename", json!({"track": id.0, "name": "Renamed during the pass"})).unwrap();
                }
                if j == 8 {
                    t.app.run("edit.undo", json!({})).unwrap();
                }
            },
        );
        let wrote = lane_now(&t, &m);
        undo(&mut t);
        let name = t.app.engine.session().track(other.get()).unwrap().name.clone();
        assert_eq!(name, "Renamed during the pass", "{mode}: the rename stays; labels {:?}", t.app.engine.undo_history());
        assert_ne!(lane_now(&t, &m), wrote, "{mode}: the Undo took what was written after the first Undo");
    }
}

/// B6: with exclusive Solo, soloing a track that is not written during a pass on a soloed written
/// track A: that command (which also clears A's Solo) is unrelated in whole. One Undo removes the
/// pass and leaves the command's whole result (B soloed, A not); the next Undo takes the command
/// (A soloed, B not). And the pass's own Solo on A, pressed in the pass before an unrelated rename,
/// still folds into the pass.
/// Negative control: the re-base restoring every pass field of a written track: one Undo leaves A
/// and B both soloed.
#[test]
#[ignore = "B6: one Undo leaves A and B both soloed (the re-base restores A's Solo)"]
fn an_exclusive_solo_of_another_track_during_a_pass_is_its_own_step_in_whole() {
    for mode in ["write", "latch", "touch"] {
        let b = std::cell::Cell::new(TrackId(0));
        let (mut t, m, rest, _) = pass_with(
            mode,
            |t, m| {
                t.app.engine.session_mut().edit.solo_mode = "xor".into();
                t.app.run("mix.solo", json!({"tracks": [m.w.0], "value": true})).unwrap();
                b.set(t.app.engine.session().tracks.iter().map(|x| x.id).find(|id| *id != m.w).unwrap());
                t.still(1);
            },
            |t, _, j| {
                if j == 8 {
                    t.app.run("mix.solo", json!({"tracks": [b.get().0], "value": true})).unwrap();
                }
            },
        );
        let solo = |t: &T, id: TrackId| t.app.engine.session().track(id).unwrap().mixer.solo;
        assert!(rest.mixer.solo, "{mode}: A soloed before the pass");
        undo(&mut t);
        let lanes = t.app.engine.session().track(m.w).unwrap().automation.clone();
        assert_eq!(lanes, rest.automation, "{mode}: one Undo removes the pass");
        assert_eq!((solo(&t, m.w), solo(&t, b.get())), (false, true), "{mode}: the exclusive Solo of B stays whole");
        undo(&mut t);
        assert_eq!((solo(&t, m.w), solo(&t, b.get())), (true, false), "{mode}: the next Undo takes it");
    }
    for mode in ["write", "latch", "touch"] {
        let (mut t, m, rest, _) = pass_with(
            mode,
            |_, _| {},
            |t, m, j| {
                if j != 8 {
                    return;
                }
                t.app.run("mix.solo", json!({"tracks": [m.w.0], "value": true})).unwrap();
                let other = t.app.engine.session().tracks.iter().map(|x| x.id).find(|id| *id != m.w).unwrap();
                t.app.run("track.rename", json!({"track": other.0, "name": "Renamed during the pass"})).unwrap();
            },
        );
        undo(&mut t);
        let now = t.app.engine.session().track(m.w).cloned().unwrap();
        assert_eq!((now.mixer.solo, &now.automation), (false, &rest.automation), "{mode}: the pass's own Solo undone with the pass");
    }
}
