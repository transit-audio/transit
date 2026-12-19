//! ADR 0066 open question 2 (the maintainer, 2026-12-11: "Automation measurement with T2"; ruled:
//! a fader move stays at the musical moment it was made): automation WRITTEN during play across a
//! tempo edit. The write pass stamps each point with the host's transport position, which follows
//! the Player's readout; in the interface steps between the edit (the document's map changes at
//! once, `retime` moving the points already written) and the Player's re-anchor, that position is a
//! sample of the old map, which the host now puts on its beat under the new one. Device-free
//! Player, stepped blocks, no wall clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_model::{AutoParam, TrackId};
use transit_playback::Player;
use transit_time::TempoMap;

/// Frames per `Player::step_device_free`.
const BLOCK: i64 = 512;

fn step(app: &mut StudioApp, n: usize) {
    for _ in 0..n {
        app.player.as_ref().unwrap().step_device_free();
        app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    }
}

/// The volume points of track `t` (sample, value).
fn points(app: &StudioApp, t: TrackId) -> Vec<(i64, f32)> {
    app.engine.session().track(t).unwrap().lane(&AutoParam::Volume).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
}

/// A point's musical position (quarter notes) under `map`.
fn quarters(map: &TempoMap, at: i64) -> f64 {
    map.samples_f_to_ticks_f(at as f64, transit_time::SampleRate::HZ_48000) / transit_time::TICKS_PER_QUARTER as f64
}

/// Play from bar 1 at `from` BPM on a MIDI track (ticks timebase: its automation follows the beat)
/// in Write, the fader moving every block. After `edit` blocks the tempo becomes `to` from bar 1
/// while playing; `edit` blocks more, then Stop.
///
/// With installment A1 the Volume lane is stamped by the mix: "a written point's position is the
/// read position the mix reports where the move was applied" (ADR 0058 P.8), and each report
/// carries the identity of the tempo map its block was rendered under, from which the interface
/// converts it (P.8's tempo-map generation, with ADR 0066 T2). A move made at a step takes effect
/// when its snapshot is adopted, one block later here, and its written value is the hand glide as
/// heard (decision 7: each move restarts the 20 ms glide from where it stood), so neither the
/// Player's position at the step nor the step's value identifies a point any more (measured
/// 2026-12-13: every report sat exactly where its move took effect; matching points by value
/// against the glide's values had produced a false 0.1067-quarter error). So the reference is the
/// mix's report: for each point, the report it was written at, and the error between the point's
/// beat in the final document and that report's beat under the map the report names, in quarter
/// notes. Returns the worst errors for reports rendered under the old map and placed before the
/// edit, those rendered under the old map and placed after it (between the edit and the
/// re-anchor), and those rendered under the new map, and how many points lie between.
fn written_across_an_edit(from: f64, to: f64, edit: usize) -> ([f64; 3], usize) {
    let engine = Engine::default();
    let player = Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    // Every point kept: the ramp is a straight line the thinning after the pass would reduce.
    app.ui.thin_after_write = false;
    step(&mut app, 3);
    if from != 120.0 {
        app.run("event.tempo", json!({"bpm": from, "at": 0})).unwrap();
        step(&mut app, 3);
    }
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    let t = TrackId(t);
    app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "write"})).unwrap();
    step(&mut app, 3);
    let old = app.engine.session().tempo.clone();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.player.as_ref().unwrap().is_playing() {
            break;
        }
        step(&mut app, 1);
    }
    // (the step's number, Player position, played under the edited map?) per block.
    let mut blocks: Vec<(u64, i64, bool)> = Vec::new();
    let (mut edited, mut reanchored) = (false, false);
    let mut last = app.player.as_ref().unwrap().position();
    let mut placed_before_edit = 0;
    for b in 0..2 * edit {
        if b == edit {
            app.run("event.tempo", json!({"bpm": to, "at": 0})).unwrap();
            edited = true;
            placed_before_edit = app.auto.stamps.placed.len();
        }
        let value = -40.0 + b as f32 * 0.05;
        app.set_value_merged(crate::fine::Target::Fader(t), value, None).unwrap();
        step(&mut app, 1);
        let at = app.player.as_ref().unwrap().position();
        // The Player's position moves one block per step, except at the re-anchor: from then on
        // it plays the edited map.
        if edited && at - last != BLOCK {
            reanchored = true;
        }
        last = at;
        // The newest pending point is this step's: its report says where its move took effect.
        let serial = app.auto.stamps.pending_serials().last().copied().unwrap_or(0);
        blocks.push((serial, at, reanchored));
    }
    app.run("transport.stop", json!({})).unwrap();
    step(&mut app, 3);
    assert!(reanchored, "the Player re-anchored");
    let new = app.engine.session().tempo.clone();
    let pts = points(&app, t);
    assert!(pts.len() > edit / 2, "the pass wrote points: {}", pts.len());
    // Every report of this track's Volume the interface placed, and where: its beat in the final
    // document against the beat where the report says the move took effect, under the map it
    // names (ADR 0058 P.8; ADR 0066 T2). The document's points are written at these positions.
    let (old_fp, new_fp) = (old.fingerprint(), new.fingerprint());
    let placed: Vec<(usize, transit_mix::WriteStamp, i64)> = app
        .auto
        .stamps
        .placed
        .iter()
        .enumerate()
        .filter(|(_, (x, _))| x.track == t && x.lane == transit_mix::StampLane::Volume)
        .map(|(i, (x, at))| (i, *x, *at))
        .collect();
    // A report placed before the edit is in the old document map's positions (the edit's retime
    // then moved the point with the lane); one placed after it, in the new map's.
    let placed_beat = |i: usize, at: i64| quarters(if i < placed_before_edit { &old } else { &new }, at);
    let sample = 1.0 / 48_000.0 * to / 60.0;
    for (at, _) in &pts {
        let q = quarters(&new, *at);
        assert!(placed.iter().any(|(i, _, a)| (placed_beat(*i, *a) - q).abs() <= sample + 1e-9), "the point at {at} sits at a placed report's beat");
    }
    let (mut worst, mut between) = ([0.0f64; 3], 0);
    for (i, x, at) in &placed {
        assert!(x.map == old_fp || x.map == new_fp, "report {i} names a map of this pass: {x:?}");
        let under_new = x.map == new_fp;
        let audio = quarters(if under_new { &new } else { &old }, x.at);
        let err = (placed_beat(*i, *at) - audio).abs();
        let k = if under_new {
            2
        } else if *i >= placed_before_edit {
            between += 1;
            1
        } else {
            0
        };
        worst[k] = worst[k].max(err);
    }
    // Where each move took effect against where the user made it (review of the integration, N5):
    // the step's Applied report lies at or after the Player's position at the step, by at most
    // one block of adoption, on the beat line (each position under the map it is a sample of).
    let block_q = BLOCK as f64 / 48_000.0 * from.max(to) / 60.0;
    let mut matched = 0;
    for (_, x, _) in placed.iter().filter(|(_, x, _)| x.kind == transit_mix::StampKind::Applied) {
        let Some(&(_, played, under_new)) = blocks.iter().find(|b| b.0 == x.serial) else { continue };
        let step = quarters(if under_new { &new } else { &old }, played);
        let took = quarters(if x.map == new_fp { &new } else { &old }, x.at);
        assert!(
            took >= step - 1e-9 && took - step <= block_q + 1e-9,
            "step {}: its move took effect {:.6} quarters after the user's step (a block is {block_q:.6})",
            x.serial,
            took - step
        );
        matched += 1;
    }
    assert!(matched > edit, "steps matched to their reports: {matched}");
    (worst, between)
}

/// ADR 0066 open question 2, ruled (2026-12-11: a fader move stays at the musical moment it was
/// made): automation written during play across a tempo edit lands on the beat the audio was on,
/// before, between the edit and the Player's re-anchor, and after, within one interface frame's
/// worth of audio (a block) at the final tempo: 120 to 60 BPM, 90 to 120 BPM and 120 to 240 BPM,
/// edited early (after 40 blocks) and late in the song (after 400). Base failure (measured
/// 2026-12-11, printed then): 120 to 60 BPM after 40 blocks, the one point between was 0.459
/// quarters (458.67 ms at 60 BPM) early, the distance the re-anchor moved the playhead, growing
/// with how far into the song the edit is made.
///
/// With installment A1 (see `written_across_an_edit`) the Volume points sit at the mix's reports,
/// each converted from the map it names: every point lands on its report's beat to within one
/// sample (the position's rounding), and some reports rendered under the old map are placed after
/// the edit (the between interval is exercised). Control (run 2026-12-13): `report_position` not
/// converting at all: 120 to 60 BPM after 40 blocks, a point between is 0.448 quarters off its
/// report's beat. (Ignoring only `x.map` passes: these reports are Applied, and the step's
/// snapshot map they fall back to is the map they were rendered under; the jump test in
/// `stamps_tests` is the one where `x.map` alone decides.)
#[test]
fn automation_written_across_a_tempo_edit_during_play_stays_on_its_beat() {
    for (from, to) in [(120.0, 60.0), (90.0, 120.0), (120.0, 240.0)] {
        for edit in [40usize, 400] {
            let (worst, between) = written_across_an_edit(from, to, edit);
            // One block of audio, in quarter notes at the final tempo.
            let block = BLOCK as f64 / 48_000.0 * to / 60.0;
            eprintln!(
                "{from} to {to} BPM after {edit} blocks: worst error before {:.4}, between ({between} points) {:.4}, after {:.4} quarters (a block is {block:.4})",
                worst[0], worst[1], worst[2]
            );
            // One sample of audio, in quarter notes at the final tempo: the position's rounding.
            let sample = 1.0 / 48_000.0 * to / 60.0;
            for (w, when) in worst.iter().zip(["before", "between the edit and the re-anchor", "after"]) {
                assert!(
                    *w <= sample + 1e-9 && *w <= block + 1e-9,
                    "{from} to {to} BPM after {edit} blocks, {when}: a point {w:.6} quarters off its report's beat (a sample is {sample:.6})"
                );
            }
            assert!(between > 0, "{from} to {to} BPM after {edit} blocks: reports rendered under the old map were placed after the edit");
        }
    }
}
