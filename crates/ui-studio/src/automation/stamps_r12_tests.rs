//! Review r11 of #614 (coordination/codex-review-614-r11.md, items 1 and 2) executed through the
//! real mix and the real interface ([`Real`]), and the existing curve across a timing discontinuity
//! pinned per automation mode (the maintainer's "Do not introduce unintended curve edits", the r12
//! assessment, claude-b073-a1c3.md section Y). Test-only: nothing here changes the writer. Each
//! fixture asserts the correct behavior; one that fails today is `#[ignore]`d with the observed
//! wrong result in its reason.

use super::*;

/// One callback of one block: ridden, rendered at `pos`, everything rendered presented, released.
pub(super) fn step(m: &mut Real, t: &mut T, n: usize, pos: i64, vol: f32) {
    m.ride(t, vol, None);
    m.render(t, n, pos);
    m.present(m.k);
    m.deliver(t);
}

/// r11 item 1, a held cut Start duplicating a confirmed point: blocks of 64, W's stage 32 behind
/// (own latency 32), Main's latency 64 (the other track's insert), floor 0. The first block is
/// rendered and presented through output 62, then a Locate (discarding `[63, 64)`): the natural
/// floor Start and the Locate's cut Start both name application 32 (source 0, output 64). The next
/// block is rendered and presented (the natural Start leaves; the cut Start waits while its gap is
/// resident), then the Stop. Application 32 is written once.
#[test]
fn r11_1_a_held_cut_start_and_the_floor_start_write_one_point() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 0, false);
    m.own.store(32, Ordering::Relaxed);
    m.other.store(64, Ordering::Relaxed);
    m.ride(&mut t, -1.0, None);
    m.render(&mut t, 64, 0);
    m.present(63);
    m.locate();
    m.deliver(&mut t);
    step(&mut m, &mut t, 64, 64, -2.0);
    m.stop(&mut t);
    let again = m.again(&t);
    assert!(again.is_empty(), "r11 item 1: an application written more than once: {again:?}; reports {:?}", m.trace());
    assert_eq!(m.writes(&t, StampLane::Volume, 32).len(), 1, "application 32 written once; reports {:?}", m.trace());
}

/// r11 item 2, an unheard application written: blocks of 64, own latency 0; Main's latency 0, then
/// 32 from the second block (an idle restart of W's line); at render ordinal 128 W's own latency
/// rises to 96 (W's edge crossfades from 32 down to 0) and the fader moves; that block is rendered
/// and presented only through output 128, then the Stop. Application 128 reads source 32; its
/// nominal output 128 is presented but the new tap has zero gain there, and its old-tap occurrence
/// (output 160) is discarded: it was never heard, so it is not written.
#[test]
fn r11_2_an_application_heard_only_through_a_zero_gain_tap_is_not_written() {
    let mut t = T::new();
    let mut m = Real::new(&mut t, 0, false);
    step(&mut m, &mut t, 64, 0, -1.0);
    m.other.store(32, Ordering::Relaxed);
    step(&mut m, &mut t, 64, 64, -2.0);
    m.own.store(96, Ordering::Relaxed);
    m.ride(&mut t, -9.0, None);
    m.render(&mut t, 64, 128);
    m.present(129);
    m.deliver(&mut t);
    m.stop(&mut t);
    let w = m.writes(&t, StampLane::Volume, 128);
    assert!(w.is_empty(), "r11 item 2: application 128 (source 32) never heard, yet written at {w:?}; reports {:?}", m.trace());
}

/// The segment rule's zero-length break adds nothing a musician can see or hear: the same Write
/// ride (blocks of 64, W at no latency, an old point at -10 dB at 400) played once with no latency
/// change and once with Main's padding rising 0 to 512 at render ordinal 320 (W's line was idle,
/// so it restarts at 512 from silence: an empty line's restart). The ride holds its value from
/// block 15 on, so the later Stop (whose last presented application differs with the padding)
/// changes nothing below 960. Below 960 the two passes leave the identical lane: the same points
/// after the pass's thinning, the same value at every sample, and no boundary report at the
/// restart (no End or Start: a break with no gap writes none).
/// Negative control (by hand): the restart taken as a real break (`zero` false in `settle`): the
/// padded pass's lane has the End/Start pair and the old curve's guard around it.
#[test]
fn an_idle_restart_leaves_the_same_curve_as_no_restart() {
    let ride = |padded: bool| {
        let mut t = T::new();
        let mut m = Real::with_mode(&mut t, 0, false, "write", &[(400, -10.0)]);
        for j in 0..30i64 {
            if padded && j == 5 {
                m.other.store(512, Ordering::Relaxed);
            }
            let vol = if j < 15 { -1.0 - (j % 7) as f32 } else { -3.0 };
            step(&mut m, &mut t, 64, 64 * j, vol);
        }
        m.stop(&mut t);
        let tr = m.trace();
        (lane_now(&t, &m), tr)
    };
    let (plain, _) = ride(false);
    let (padded, tr) = ride(true);
    let lim = 960;
    let pts = |l: &transit_model::AutomationLane| l.points.iter().map(|p| (p.at, p.value)).filter(|p| p.0 < lim).collect::<Vec<_>>();
    assert_eq!(pts(&padded), pts(&plain), "the points below {lim}");
    let diff: Vec<(i64, f32, f32)> =
        (0..lim).map(|at| (at, plain.value_at(at, OLD), padded.value_at(at, OLD))).filter(|x| x.1.to_bits() != x.2.to_bits()).collect();
    assert!(diff.is_empty(), "the value at every sample below {lim}: first {:?}", diff.first());
    let boundaries: Vec<_> = tr.iter().filter(|x| matches!(x.0, StampKind::End | StampKind::Start) && !x.5 && x.3 > 0 && x.3 < lim).collect();
    assert!(boundaries.is_empty(), "no boundary at the restart: {boundaries:?}");
}

/// The lane's original curve and its curve now: equal at every position of `(lo, hi)`.
pub(super) fn same_inside(t: &T, m: &Real, before: &transit_model::AutomationLane, lo: i64, hi: i64) -> Vec<(i64, f32, f32)> {
    let now = t.app.engine.session().track(m.w).unwrap().lane(&AutoParam::Volume).cloned().unwrap();
    (lo + 1..hi).map(|at| (at, before.value_at(at, OLD), now.value_at(at, OLD))).filter(|x| (x.1 - x.2).abs() > 1e-4).collect()
}

pub(super) fn lane_now(t: &T, m: &Real) -> transit_model::AutomationLane {
    t.app.engine.session().track(m.w).unwrap().lane(&AutoParam::Volume).cloned().unwrap()
}

/// A Write, Latch or Touch pass over an old Volume point (-10 dB at `old`), blocks of 64, ridden
/// every block, stopped after 20 blocks, across one timing discontinuity at render ordinal 320:
/// `"none"`, `"locate"` (W at no latency; the block at 256 rendered and discarded by a Locate: its
/// span `[256, 320)` never heard) or `"latency"` (Main's padding 32, W's line live, rising to 300 at
/// 320: an unproven stretch). Returns the rig, the interface and the lane before the pass.
fn pass(mode: &str, cut: &str, old: i64) -> (T, Real, transit_model::AutomationLane) {
    let mut t = T::new();
    let mut m = Real::with_mode(&mut t, 0, false, mode, &[(old, -10.0)]);
    if cut == "latency" {
        m.other.store(32, Ordering::Relaxed);
    }
    let before = lane_now(&t, &m);
    for j in 0..20i64 {
        let vol = -1.0 - (j % 7) as f32;
        match (cut, j) {
            ("locate", 4) => {
                m.ride(&mut t, vol, None);
                m.render(&mut t, 64, 256);
                m.present(256);
                m.locate();
                m.deliver(&mut t);
            }
            ("latency", 5) => {
                m.other.store(300, Ordering::Relaxed);
                step(&mut m, &mut t, 64, 64 * j, vol);
            }
            _ => step(&mut m, &mut t, 64, 64 * j, vol),
        }
    }
    m.stop(&mut t);
    (t, m, before)
}

/// The written points below 2,000.
pub(super) fn shown(l: &transit_model::AutomationLane) -> Vec<(i64, f32)> {
    l.points.iter().map(|p| (p.at, p.value)).filter(|p| p.0 < 2_000).collect()
}

/// The existing curve across a Locate's discarded span, per mode: the span `[256, 320)` (never
/// heard) holds an old point (-10 dB at 288). The span keeps the existing curve exactly (its old
/// point, its value at every sample); the ride is written on both sides of it.
#[test]
fn the_existing_curve_across_a_locate_is_left_as_it_was_in_every_mode() {
    for mode in ["write", "latch", "touch"] {
        let (t, m, before) = pass(mode, "locate", 288);
        let now = lane_now(&t, &m);
        let pts = shown(&now);
        println!("{mode} locate: points {pts:?}");
        let diff = same_inside(&t, &m, &before, 255, 320);
        assert!(diff.is_empty(), "{mode}: the discarded span changed: first {:?}; points {pts:?}; reports {:?}", diff.first(), m.trace());
        assert!(now.points.iter().any(|p| p.at == 288 && p.value == -10.0), "{mode}: the old point at 288 kept: {pts:?}");
        assert!(pts.iter().any(|p| p.0 > 1 && p.0 < 256), "{mode}: the ride before the span written: {pts:?}");
        assert!(pts.iter().any(|p| p.0 >= 320), "{mode}: the ride after the span written: {pts:?}");
    }
}

/// The existing curve across a path latency change, per mode: an old point (-10 dB at 400) inside
/// the unproven stretch. In Latch and Touch, between the heard End before the stretch and the heard
/// Start after it, the existing curve is left exactly as it was (the guards beside the End and the
/// Start hold the old curve's own value there). Write mode is the bridge's fixture, below.
#[test]
fn the_existing_curve_across_a_latency_change_is_left_as_it_was_in_latch_and_touch() {
    for mode in ["latch", "touch"] {
        let (t, m, before) = pass(mode, "latency", 400);
        let tr = m.trace();
        let end = tr.iter().find(|x| x.0 == StampKind::End && !x.5).map(|x| x.2);
        let start = tr.iter().find(|x| x.0 == StampKind::Start && !x.5 && end.is_some_and(|e| x.2 > e)).map(|x| x.2);
        let (Some(end), Some(start)) = (end, start) else { panic!("{mode}: a heard End and a later heard Start: {tr:?}") };
        let now = lane_now(&t, &m);
        let pts = shown(&now);
        println!("{mode} latency: gap ({end}, {start}), points {pts:?}, omitted {}", m.omitted());
        let diff = same_inside(&t, &m, &before, end, start);
        assert!(diff.is_empty(), "{mode}: the gap ({end}, {start}) changed: first {:?}; points {pts:?}; reports {tr:?}", diff.first());
        assert!(end < 400 && 400 < start, "{mode}: the old point lies in the gap ({end}, {start})");
        assert!(now.points.iter().any(|p| p.at == 400 && p.value == -10.0), "{mode}: the old point at 400 kept: {pts:?}");
    }
}

/// Write-mode bridging (the maintainer's ruling of 2026-12-17: "linear bridging in Write mode only
/// ... interpolation between confirmed values, not invented confirmation"): the same pass as above
/// in Write mode, old points at -10 dB at 400 and -12 dB at 450 inside the unproven stretch. After
/// the pass no point lies strictly inside the gap between the heard segment End and the heard
/// segment Start (the old points and the guards are gone), and the value at every sample of the
/// gap is the straight line between the two boundary points, which are the values written there
/// from confirmation (the End's and the Start's). Nothing inside the gap is reported heard: the
/// gap's reports arrive unheard, and the stretch is counted once.
/// Negative control: the bridge off (`take_bridge` returning none): the old point at 400 is kept.
#[test]
fn a_write_pass_bridges_a_latency_gap_with_the_line_between_its_confirmed_values() {
    let mut t = T::new();
    let mut m = Real::with_mode(&mut t, 0, false, "write", &[(400, -10.0), (450, -12.0)]);
    m.other.store(32, Ordering::Relaxed);
    let unsettled0 = m.unsettled_count();
    for j in 0..20i64 {
        if j == 5 {
            m.other.store(300, Ordering::Relaxed);
        }
        step(&mut m, &mut t, 64, 64 * j, -1.0 - (j % 7) as f32);
    }
    m.stop(&mut t);
    let tr = m.trace();
    let end = tr.iter().find(|x| x.0 == StampKind::End && !x.5).map(|x| x.2);
    let start = tr.iter().find(|x| x.0 == StampKind::Start && !x.5 && end.is_some_and(|e| x.2 > e)).map(|x| x.2);
    let (Some(end), Some(start)) = (end, start) else { panic!("a heard End and a later heard Start: {tr:?}") };
    let now = lane_now(&t, &m);
    let pts = shown(&now);
    assert!(end < 400 && 450 < start, "the old points lie in the gap ({end}, {start})");
    let inside: Vec<_> = pts.iter().filter(|p| p.0 > end && p.0 < start).collect();
    assert!(inside.is_empty(), "no point inside the gap ({end}, {start}): {inside:?}; points {pts:?}");
    let ve = now.points.iter().find(|p| p.at == end).map(|p| p.value).unwrap_or_else(|| panic!("the End's point at {end}: {pts:?}"));
    let vs = now.points.iter().find(|p| p.at == start).map(|p| p.value).unwrap_or_else(|| panic!("the Start's point at {start}: {pts:?}"));
    let off: Vec<(i64, f32, f32)> = (end + 1..start)
        .map(|at| {
            let line = ve + (vs - ve) * (at - end) as f32 / (start - end) as f32;
            (at, line, now.value_at(at, OLD))
        })
        .filter(|x| (x.1 - x.2).abs() > 1e-4)
        .collect();
    assert!(off.is_empty(), "the gap is the line from {ve} at {end} to {vs} at {start}: first off {:?}", off.first());
    let heard_inside: Vec<_> = tr.iter().filter(|x| !x.5 && x.2 > end && x.2 < start).collect();
    assert!(heard_inside.is_empty(), "nothing inside the gap reported heard: {heard_inside:?}");
    assert_eq!(m.unsettled_count() - unsettled0, 1, "the gap announced once");
}

/// One pass is one undo step, with or without a discontinuity, in every mode: one Undo gives back
/// the lane exactly as it was before the pass; one Redo the lane as written. (r12 found it failing in
/// all nine cases; r13 traced that to the rig: its rides were plain `mix.volume` commands, each of
/// which ends the engine's merge gesture; the application's fader uses the merged value path, which
/// the rig now takes.)
#[test]
fn one_pass_is_one_undo_step_across_a_discontinuity() {
    let mut bad = Vec::new();
    for mode in ["write", "latch", "touch"] {
        for cut in ["none", "locate", "latency"] {
            let (mut t, m, before) = pass(mode, cut, 400);
            let written = lane_now(&t, &m);
            t.app.run("edit.undo", json!({})).unwrap();
            t.still(1);
            let undone = lane_now(&t, &m);
            t.app.run("edit.redo", json!({})).unwrap();
            t.still(1);
            let redone = lane_now(&t, &m);
            if undone != before || redone != written {
                bad.push(format!(
                    "{mode}/{cut}: after one Undo {:?} (before the pass {:?}); Redo restores the pass: {}",
                    shown(&undone),
                    shown(&before),
                    redone == written
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{}",
        bad.join(
            "
"
        )
    );
}

/// The r12 measurement (claude-b073-a1c3.md section Y, run by hand: `--ignored --nocapture`;
/// `TRANSIT_R7_WIDE=1` for the widened population): over the property's histories, per lane,
/// (H) heard applications the current writer did not write (all announced `unsettled` at this
/// head), as events (contiguous stretches) with their trigger, (D) applications never heard because
/// their output was discarded (not written; not lost under the contract), and the extra (H) a
/// segment rule without the idle-restart carve-out would add: the applications rendered before the
/// restart block but not presented when it rendered (`[P, c)`), heard and written today.
#[test]
#[ignore = "measurement: prints (H) and (D) per history; run with --ignored --nocapture"]
fn measure_heard_and_discarded() {
    use super::property::{history_with, judge, scenario};
    use transit_mix::write_oracle::run;
    let wide = std::env::var("TRANSIT_R7_WIDE").is_ok_and(|x| x == "1");
    let (mut events, mut d_total, mut idle_extra) = (Vec::new(), 0usize, Vec::new());
    let (mut hist_h, mut hist_d, mut hist_i) = (0usize, 0usize, 0usize);
    for seed in 0..200u64 {
        let mut t = T::new();
        let (m, shape) = history_with(seed, &mut t, wide);
        let s = scenario(&m);
        let truth = run(&s);
        let delay = |b: &Blk| (b.other.max(b.own) - b.own) as i64;
        // Block starts where W's path delay changed: (c, old delay, new delay, frontier when rendered).
        let changes: Vec<(i64, i64, i64, i64)> = m
            .blocks
            .windows(2)
            .zip(m.presenting.iter().skip(1))
            .filter(|(w, _)| delay(&w[0]) != delay(&w[1]))
            .map(|(w, p)| (w[1].k0, delay(&w[0]), delay(&w[1]), p.1))
            .collect();
        let (mut any_h, mut any_d, mut any_i) = (false, false, false);
        for lane in [StampLane::Volume, StampLane::Mute] {
            let f = judge(&m, &t, &s, &truth, lane, shape.floor);
            let p = lane.param();
            let mut u = f.unsettled.clone();
            u.sort_unstable();
            let mut j = 0;
            while j < u.len() {
                let a = u[j];
                while j + 1 < u.len() && u[j + 1] == u[j] + 1 {
                    j += 1;
                }
                let b = u[j];
                let near = changes.iter().any(|c| c.0 - 2 * MAXB as i64 <= b && a <= c.0 + 2 * MAXB as i64 + c.2.max(c.1));
                events.push((if near { "latency" } else { "discard" }, b - a + 1, seed));
                any_h = true;
                j += 1;
            }
            let named = |r: i64| m.block_of(r).is_some_and(|b| b.names(m.w, &p));
            let d = truth.iter().filter(|x| !x.heard && x.k >= shape.floor.max(0) && named(x.r)).count();
            d_total += d;
            any_d |= d > 0;
            for &(c, old, new, front) in &changes {
                if old == 0 && new > 0 {
                    let n = truth.iter().filter(|x| x.r >= front && x.r < c && x.heard && x.k >= shape.floor.max(0) && named(x.r)).count();
                    if n > 0 {
                        idle_extra.push((n as i64, seed));
                        any_i = true;
                    }
                }
            }
        }
        hist_h += usize::from(any_h);
        hist_d += usize::from(any_d);
        hist_i += usize::from(any_i);
    }
    let stats = |mut v: Vec<i64>| -> String {
        if v.is_empty() {
            return "none".into();
        }
        v.sort_unstable();
        let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        format!("n {} sum {} median {} p95 {} max {}", v.len(), v.iter().sum::<i64>(), at(0.5), at(0.95), at(1.0))
    };
    for kind in ["latency", "discard"] {
        let v: Vec<i64> = events.iter().filter(|e| e.0 == kind).map(|e| e.1).collect();
        let seeds: Vec<u64> = events.iter().filter(|e| e.0 == kind).map(|e| e.2).take(12).collect();
        println!("WIDE {wide} H-now {kind}: events {} seeds {seeds:?}", stats(v));
    }
    println!("WIDE {wide} histories with H-now {hist_h}, with D {hist_d}, D applications {d_total}");
    println!(
        "WIDE {wide} S1-naive idle-restart extra H: histories {hist_i}, {} seeds {:?}",
        stats(idle_extra.iter().map(|x| x.0).collect()),
        idle_extra.iter().map(|x| x.1).take(12).collect::<Vec<_>>()
    );
}

/// #847 (r13's Undo finding on the product path; the narrow scope the maintainer approved on
/// 2026-12-17): a press of one of the pass's own controls during a pass (the strip's or header's M,
/// S or R button and the fader's reset double-click, each a plain `app.run`; a MIDI-learned Mute,
/// which runs the same command from its press) joins the pass's undo step: one Undo gives back
/// every lane of the written track AND its pressed controls exactly as at the pass's start (the
/// first ride, before the pass, set the fader to -1 dB), in Write, Latch and Touch. Record arm is
/// not an undoable state in the engine (no Undo changes it), so its case checks only that the
/// press does not split the pass. Red before the fix for the Mute press (one Undo left Volume points 0 to 448 and the
/// guard at 449; undo steps ended "Set Volume", "Mute", "Add Automation Breakpoint").
/// Negative control: `pass_control` returning false: every press splits the pass again.
#[test]
fn one_undo_removes_a_whole_pass_with_its_own_controls_pressed_in_it() {
    let mut bad = Vec::new();
    for press in ["mute", "solo", "arm", "reset", "learned mute"] {
        for mode in ["write", "latch", "touch"] {
            let mut t = T::new();
            let mut m = Real::with_mode(&mut t, 0, false, mode, &[(400, -10.0)]);
            if press == "learned mute" {
                t.app
                    .run(
                        "midi.map",
                        json!({"source": {"port": "KeyStep", "channel": 1, "kind": "note", "number": 36}, "target": format!("track:{}:mute", m.w.0)}),
                    )
                    .unwrap();
                t.still(2);
            }
            let wid = m.w;
            let track = |t: &T| t.app.engine.session().track(wid).cloned().unwrap();
            let before = track(&t);
            let mut start = None;
            for j in 0..20i64 {
                let vol = -1.0 - (j % 7) as f32;
                m.ride(&mut t, vol, None);
                if j == 0 {
                    start = Some(track(&t));
                }
                if j == 8 {
                    let w = json!([m.w.0]);
                    match press {
                        "mute" => t.app.run("mix.mute", json!({"tracks": w, "value": true})).map(|_| ()),
                        "solo" => t.app.run("mix.solo", json!({"tracks": w, "value": true})).map(|_| ()),
                        "arm" => t.app.run("mix.record_arm", json!({"tracks": w, "value": true})).map(|_| ()),
                        "reset" => t.app.run("mix.volume", json!({"tracks": w, "db": 0.0})).map(|_| ()),
                        _ => {
                            t.app.midi_learn_apply((0, vec![transit_playback::MapMsg::Press { epoch: 0, index: 0, set: None }]), 1.0);
                            Ok(())
                        }
                    }
                    .unwrap();
                    t.still(1);
                }
                m.render(&mut t, 64, 64 * j);
                m.present(m.k);
                m.deliver(&mut t);
            }
            m.stop(&mut t);
            let after = track(&t);
            t.app.run("edit.undo", json!({})).unwrap();
            t.still(1);
            let undone = track(&t);
            let state = |x: &transit_model::Track| (x.mixer.mute, x.mixer.solo, x.mixer.volume_db.to_bits());
            let start = start.unwrap();
            if undone.automation != before.automation || state(&undone) != state(&start) {
                bad.push(format!(
                    "{press}/{mode}: after one Undo mixer {:?} (at the start {:?}, after the pass {:?}), automation restored {}; undo labels {:?}",
                    state(&undone),
                    state(&start),
                    state(&after),
                    undone.automation == before.automation,
                    t.app.engine.undo_history()
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{}",
        bad.join(
            "
"
        )
    );
}

/// #847, the narrow scope: an unrelated document edit made during a pass (renaming another track)
/// is its own undo step and does not split the pass. The history is ordered so that Undo takes the
/// whole pass first (the rename stays), and the next Undo takes the rename (the document as before
/// the pass). A snapshot history cannot keep the rename above the pass without splitting it, so the
/// rename's step is placed below the pass's ([`transit_engine::Engine::execute_beside_merge`]).
/// Negative control: the rename run as a plain command (the path before the fix): one Undo leaves
/// the pass's first part.
#[test]
fn an_unrelated_edit_during_a_pass_is_its_own_step_and_the_pass_stays_one() {
    for mode in ["write", "latch", "touch"] {
        let mut t = T::new();
        let mut m = Real::with_mode(&mut t, 0, false, mode, &[(400, -10.0)]);
        let other = t.app.engine.session().tracks.iter().map(|x| x.id).find(|id| *id != m.w).unwrap();
        let name = |t: &T| t.app.engine.session().track(other).unwrap().name.clone();
        let wid = m.w;
        let lanes = |t: &T| t.app.engine.session().track(wid).unwrap().automation.clone();
        let (name0, before) = (name(&t), lanes(&t));
        for j in 0..20i64 {
            m.ride(&mut t, -1.0 - (j % 7) as f32, None);
            if j == 8 {
                t.app.run("track.rename", json!({"track": other.0, "name": "Renamed during the pass"})).unwrap();
                t.still(1);
            }
            m.render(&mut t, 64, 64 * j);
            m.present(m.k);
            m.deliver(&mut t);
        }
        m.stop(&mut t);
        let written = lanes(&t);
        assert_ne!(written, before, "{mode}: the pass wrote");
        t.app.run("edit.undo", json!({})).unwrap();
        t.still(1);
        assert_eq!(lanes(&t), before, "{mode}: one Undo removes the whole pass; labels {:?}", t.app.engine.undo_history());
        assert_eq!(name(&t), "Renamed during the pass", "{mode}: the rename stays after the pass's Undo");
        t.app.run("edit.undo", json!({})).unwrap();
        t.still(1);
        assert_eq!(name(&t), name0, "{mode}: the next Undo takes the rename");
        assert_eq!(lanes(&t), before, "{mode}: and the lanes stay as before the pass");
        t.app.run("edit.redo", json!({})).unwrap();
        t.app.run("edit.redo", json!({})).unwrap();
        t.still(1);
        assert_eq!((name(&t), lanes(&t)), ("Renamed during the pass".to_string(), written), "{mode}: Redo twice restores both");
    }
}

/// The r13 measurement (claude-b073-a1c3.md section Z, run by hand: `--ignored --nocapture`;
/// `TRANSIT_R7_WIDE=1` for the widened population): over the property's histories, per lane, (H)
/// heard applications not written (announced `unsettled` or silent), as events (contiguous
/// stretches), each classed by the discontinuity next to it, in this order: a discarded occurrence
/// replayed by a later movement of the track's storage (`storage-movement`); a change of W's path
/// delay within two blocks (`idle-restart` when W's line was idle before it, else `latency-live`);
/// an occurrence within a block of a Locate's discarded interval (`locate`) or of the Stop's
/// frontier (`stop`); else `other`. The histories have no skipped block of the writing strip and
/// the rig asserts the ring dropped nothing, so `skipped-block` and `full-ring` are fixture-only
/// kinds here. (D) as in r12, only to show its exclusion.
#[test]
#[ignore = "measurement: prints (H) by kind of discontinuity; run with --ignored --nocapture"]
fn measure_heard_by_kind() {
    use super::property::{history_with, judge, scenario};
    use transit_mix::write_oracle::{Violation, run};
    let wide = std::env::var("TRANSIT_R7_WIDE").is_ok_and(|x| x == "1");
    let kinds = ["latency-live", "storage-movement", "idle-restart", "locate", "stop", "skipped-block", "full-ring", "other"];
    let mut events: Vec<(&str, i64, u64)> = Vec::new();
    let (mut d_total, mut hist_d) = (0usize, 0usize);
    let mut unsettled_counts = 0u64;
    for seed in 0..200u64 {
        let mut t = T::new();
        let (m, shape) = history_with(seed, &mut t, wide);
        let s = scenario(&m);
        let truth = run(&s);
        unsettled_counts += m.unsettled_count();
        let delay = |b: &Blk| (b.other.max(b.own) - b.own) as i64;
        let changes: Vec<(i64, i64, i64)> =
            m.blocks.windows(2).filter(|w| delay(&w[0]) != delay(&w[1])).map(|w| (w[1].k0, delay(&w[0]), delay(&w[1]))).collect();
        let in_discard = |q: i64| m.discards.iter().any(|d| q >= d.0 && q < d.1);
        let mut any_d = false;
        for lane in [StampLane::Volume, StampLane::Mute] {
            let f = judge(&m, &t, &s, &truth, lane, shape.floor);
            let mut h: Vec<i64> = f.unsettled.clone();
            h.extend(f.v.iter().filter_map(|v| if let Violation::HeardNotWritten(r) = v { Some(*r) } else { None }));
            h.sort_unstable();
            h.dedup();
            let mut j = 0;
            while j < h.len() {
                let a = h[j];
                while j + 1 < h.len() && h[j + 1] == h[j] + 1 {
                    j += 1;
                }
                let b = h[j];
                j += 1;
                let apps = || (a..=b).filter_map(|r| truth.get(usize::try_from(r).ok()?));
                let qs: Vec<i64> = apps().flat_map(|x| x.occurrences.iter().map(|o| o.1)).collect();
                let near_block = |p: i64| qs.iter().any(|q| (q - p).abs() <= MAXB as i64);
                let kind = if apps().any(|x| x.occurrences.iter().any(|o| in_discard(o.1))) {
                    "storage-movement"
                } else if let Some(c) = changes.iter().find(|c| c.0 - 2 * MAXB as i64 <= b && a <= c.0 + 2 * MAXB as i64 + c.1.max(c.2)) {
                    if c.1 == 0 { "idle-restart" } else { "latency-live" }
                } else if m.discards.iter().any(|d| near_block(d.0) || near_block(d.1)) {
                    "locate"
                } else if m.stopped.is_some_and(near_block) {
                    "stop"
                } else {
                    "other"
                };
                events.push((kind, b - a + 1, seed));
            }
            let p = lane.param();
            let named = |r: i64| m.block_of(r).is_some_and(|b| b.names(m.w, &p));
            let d = truth.iter().filter(|x| !x.heard && x.k >= shape.floor.max(0) && named(x.r)).count();
            d_total += d;
            any_d |= d > 0;
        }
        hist_d += usize::from(any_d);
    }
    let stats = |mut v: Vec<i64>| -> String {
        if v.is_empty() {
            return "events 0".into();
        }
        v.sort_unstable();
        let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        let ms = |x: i64| x as f64 / 48.0;
        format!(
            "events {} applications {} median {} ({:.1} ms) p95 {} ({:.1} ms) max {} ({:.1} ms)",
            v.len(),
            v.iter().sum::<i64>(),
            at(0.5),
            ms(at(0.5)),
            at(0.95),
            ms(at(0.95)),
            at(1.0),
            ms(at(1.0))
        )
    };
    for kind in kinds {
        let v: Vec<i64> = events.iter().filter(|e| e.0 == kind).map(|e| e.1).collect();
        let mut seeds: Vec<u64> = events.iter().filter(|e| e.0 == kind).map(|e| e.2).collect();
        seeds.dedup();
        let hist = {
            let mut h = seeds.clone();
            h.sort_unstable();
            h.dedup();
            h.len()
        };
        println!("WIDE {wide} H {kind}: histories {hist} {} seeds {:?}", stats(v), seeds.iter().take(12).collect::<Vec<_>>());
    }
    let all: Vec<i64> = events.iter().map(|e| e.1).collect();
    let mut hs: Vec<u64> = events.iter().map(|e| e.2).collect();
    hs.sort_unstable();
    hs.dedup();
    println!("WIDE {wide} H all: histories {} {}", hs.len(), stats(all));
    println!("WIDE {wide} D: applications {d_total} in {hist_d} histories; unsettled omissions counted {unsettled_counts}");
}
