use super::*;
use transit_model::AutomationLane;

/// The write pass, once per frame. While playing: tracks in Write write their volume and the
/// control being moved; Touch writes the control while it is held; Latch keeps writing it after
/// release until Stop or until the track leaves Latch ([`release_left_latches`]). Points go in every
/// [`WRITE_STEP_S`] with `from`, which replaces what the pass runs over. The whole pass, and whatever
/// is dragged during it, is one undo step.
/// `held`: a pointer button is down this frame; `now`: the frame time (seconds). Taken as values,
/// not from the window, so the device-free step runs it too (ADR 0062 section 2).
///
/// A lane the mix stamps (Volume, the trim lane, Mute, with a Player open) is not written at the
/// step's transport position: its point waits for the mix's report of where the value took effect
/// ([`super::stamps`], ADR 0058 P.8). Every such lane is named in each snapshot the pass publishes,
/// and a snapshot is published only when a named value or the names changed: a still hand publishes
/// nothing, and its hold is closed where the mix reports it ended.
///
/// A hold that no move follows is closed where the pass stops or jumps (a loop wrap or a Locate)
/// and where the lane stops being written (its track leaves the mode): the lane's last point is
/// written at the hold's end, so a Write or Latch pass replaces everything it ran over, and nothing
/// else (#826).
pub(crate) fn write_pass(app: &mut StudioApp, held: bool, now: f64) {
    use AutomationMode as M;
    // Until a session replacement's Stop is in, what plays is the old session: nothing of it is
    // written into the new one.
    let playing = app.is_playing() && !app.reset_stop_outstanding();
    app.auto.touches.retain(|x| x.fresh || (x.hold == Hold::Pointer && held) || matches!(x.hold, Hold::Until(u) if now <= u));
    // Beside a take that may be shifted every run on the track ends and its held controls are let
    // go at every host step, before the write cadence below and before the mix is told what is
    // held, so a refusal that begins and ends between two write steps leaves no run across it (ADR
    // 0073 amendment 2026-12-14, section 3.2; the pass's preparation does the same at the press).
    if app.record_engaged() {
        for t in app.auto.shift_pass.clone() {
            if app.shift_refuses(t) {
                app.break_shifted_runs(t);
            }
        }
    }
    release_left_latches(app);
    sync_touched(app, held, now);
    let any = app.engine.session().tracks.iter().any(|t| matches!(t.mixer.automation_mode, M::Write | M::Touch | M::Latch | M::TouchLatch));
    let may = playing && any;
    app.engine.hold_merge(may.then_some(PASS));
    // A tempo edit moves the runs of bar-timebase lanes with their points (review 4, C6); then the
    // points whose moves the mix has reported go in: each report is where a value took effect
    // while playing (P.8).
    stamps::follow_tempo(app);
    stamps::receive(app);
    let stopped = std::mem::take(&mut app.auto.stopped);
    if !may {
        // Stopped: nothing new is written, and a click leaves no pulse for the next Play. The
        // reports of what played before the Stop reached the mix are still written (P.8).
        app.auto.touches.iter_mut().for_each(|x| x.fresh = false);
        if stamps::wait_for_stop(app) {
            // Gestures made while the pass waits join its undo step.
            app.engine.hold_merge(Some(PASS));
        } else {
            finish(app);
        }
        return;
    }
    if stopped || stamps::waiting(app) {
        // Played again before this ran, or before the last pass's reports were all in: that pass
        // ends first.
        finish(app);
    }
    // A track whose Write ended while others go on: thin what it wrote.
    let done: Vec<TrackId> = app
        .auto
        .passed
        .iter()
        .copied()
        .filter(|id| {
            !app.engine.session().track(*id).is_some_and(|t| matches!(t.mixer.automation_mode, M::Write | M::Touch | M::Latch | M::TouchLatch))
        })
        .collect();
    if !done.is_empty() {
        // Their runs end first, so the thinning sees all of what they wrote.
        let runs = unstamped_runs(app, |k| done.contains(&k.0));
        end_runs(app, &runs);
        app.auto.passed.retain(|id| !done.contains(id));
        thin_after_pass(app, &done, true);
    }
    if app.auto.origin.is_none() {
        app.auto.origin = Some(app.engine.session_arc());
    }
    stamps::begin(app);
    let pos = app.engine.transport.position;
    let step = app.engine.session().sample_rate.samples(WRITE_STEP_S);
    // A step writes (or names) every lane the pass writes; a frame between steps names only the
    // stamped lanes whose value changed.
    let mut stepping = true;
    if let Some(last) = app.auto.last_at {
        if pos < last || pos - last > step * WRITE_GAP_STEPS {
            // A loop or a locate (forward: a new segment, so the skipped range is not cleared):
            // the next points start a new run. A stamped lane's runs follow its reports instead,
            // which reach the jump only when the audio does. A hold the interface stamps is closed
            // where it ran to before the jump.
            let open: Vec<(TrackId, String)> = app.auto.skipped.keys().filter(|k| !app.auto.stamps.stamped(k)).cloned().collect();
            close_holds(app, &open);
            let stamped: Vec<(TrackId, String)> = app.auto.last.keys().filter(|k| app.auto.stamps.stamped(k)).cloned().collect();
            app.auto.last.retain(|k, _| stamped.contains(k));
            app.auto.last_v.retain(|k, _| stamped.contains(k));
            app.auto.skipped.retain(|k, _| stamped.contains(k));
            app.auto.ended.clear();
        } else if pos - last < step {
            stepping = false;
        }
    }
    if stepping {
        app.auto.last_at = Some(pos);
    }
    let mut touched: Vec<(TrackId, Lane)> = gesture_lane(app).filter(|_| held).into_iter().collect();
    touched.extend(app.auto.touches.iter().map(|x| (x.track, x.lane.clone())));
    #[cfg(test)]
    touched.append(&mut app.auto.stamps.seam_touch);
    let s = app.engine.session_arc();
    if stepping {
        for x in &mut app.auto.touches {
            x.fresh = false;
        }
        // Touch stops writing on release: the next touch is a new segment, so the automation
        // between the touches is not cleared and the written span ends here (for a stamped lane,
        // after the points still waiting for their reports).
        let mut released: Vec<(TrackId, String)> = app.auto.last.keys().cloned().collect();
        released.extend(app.auto.stamps.named_keys());
        released.sort_unstable();
        released.dedup();
        released.retain(|(id, lane)| {
            s.track(*id).is_some_and(|t| t.mixer.automation_mode == M::Touch) && !touched.iter().any(|(i, l)| i == id && l.id() == *lane)
        });
        // A still hold of the lane (a fader Write held before its track went to Touch) is written
        // up to where it ran to. A lane the mix stamps has its hold closed by its report.
        let still: Vec<(TrackId, String)> = released.iter().filter(|k| !app.auto.stamps.stamped(k)).cloned().collect();
        close_holds(app, &still);
        for k in released {
            if !app.auto.stamps.stamped(&k) || stamps::release(app, &k) {
                app.auto.last.remove(&k);
                app.auto.last_v.remove(&k);
                app.auto.skipped.remove(&k);
            }
        }
    }
    let mut writes: Vec<(TrackId, Lane)> = Vec::new();
    for t in &s.tracks {
        let mine: Vec<Lane> = touched.iter().filter(|(id, _)| *id == t.id).map(|(_, l)| l.clone()).collect();
        match t.mixer.automation_mode {
            M::Write => {
                writes.push((t.id, Lane::Volume));
                writes.extend(mine.into_iter().filter(|l| *l != Lane::Volume).map(|l| (t.id, l)));
            }
            M::Touch => writes.extend(mine.into_iter().map(|l| (t.id, l))),
            M::Latch | M::TouchLatch => {
                for l in mine {
                    if !app.auto.latched.contains(&(t.id, l.id())) {
                        app.auto.latched.push((t.id, l.id()));
                    }
                }
                writes.extend(app.auto.latched.iter().filter(|(id, _)| *id == t.id).filter_map(|(id, l)| Lane::parse(l).map(|l| (*id, l))));
            }
            _ => {}
        }
    }
    if stepping {
        // A lane this step does not write (its track left the mode, a control let go in Write)
        // stops being written: its run ends, so a later one leaves what lies between them (#826).
        let dropped = unstamped_runs(app, |k| !writes.iter().any(|(id, l)| *id == k.0 && l.id() == k.1));
        end_runs(app, &dropped);
    }
    let mut stamped: Vec<stamps::Write> = Vec::new();
    for (id, lane) in writes {
        let Some(t) = s.track(id) else { continue };
        if !lane.valid(t) {
            continue;
        }
        // Beside a take that may be shifted nothing is written on the track for the rest of the
        // pass (ADR 0073 Part 4 as amended for v0.8.0; ruling 1 of 2026-12-14).
        if app.shift_refuses(id) {
            app.end_shifted_run(id, &lane);
            continue;
        }
        let v = lane.static_value(t);
        let held_lane = touched.iter().any(|(i, l)| *i == id && *l == lane);
        if let Some(stamp) = stamps::stamp_lane(app, t, &lane) {
            stamped.push(stamps::Write { track: id, lane, stamp, value: v, held: held_lane });
        } else if stepping {
            write_point(app, &s, id, &lane, pos, v, held_lane);
        }
    }
    drop(s);
    stamps::step(app, stamped, stepping);
}

/// Writes the end of each of `keys`' holds (where its value last held, the hold's last step or
/// report) as the lane's last point, so the pass replaces what it ran over up to there.
fn close_holds(app: &mut StudioApp, keys: &[(TrackId, String)]) {
    let s = app.engine.session_arc();
    for key in keys {
        let (Some(hold), Some(v), Some(lane)) = (app.auto.skipped.get(key).copied(), app.auto.last_v.get(key).copied(), Lane::parse(&key.1)) else {
            continue;
        };
        write_point(app, &s, key.0, &lane, hold, v, true);
    }
}

/// The open runs of the lanes the pass itself gives positions (the mix ends those of a lane it
/// stamps where it stops being named, [`stamps`]), of the lanes `pick` takes, in order.
fn unstamped_runs(app: &StudioApp, pick: impl Fn(&(TrackId, String)) -> bool) -> Vec<(TrackId, String)> {
    let auto = &app.auto;
    let mut v: Vec<_> = auto.last.keys().filter(|k| !auto.stamps.stamped(k) && !auto.ended.contains(*k) && pick(k)).cloned().collect();
    v.sort_unstable();
    v
}

/// Each of `keys`' runs ends where it was last written, a still hold where it ran to: the lane's
/// next point starts a new run and clears nothing between the two (#826). Where the lane last wrote
/// is kept until then ([`AutoState::last`]).
fn end_runs(app: &mut StudioApp, keys: &[(TrackId, String)]) {
    close_holds(app, keys);
    for k in keys {
        app.auto.skipped.remove(k);
        app.auto.ended.insert(k.clone());
    }
}

/// Every run of track `t` that the pass itself gives positions ends ([`end_runs`]): the track is
/// about to leave its writing mode.
pub(super) fn end_track_runs(app: &mut StudioApp, t: TrackId) {
    let runs = unstamped_runs(app, |k| k.0 == t);
    end_runs(app, &runs);
}

impl AutoState {
    /// Playback stopped: called where every Stop and every natural end goes through (the simulated
    /// transport's `complete_stop`; with a Player, the lifecycle entering Stopped, or the
    /// `resume_check` of a locate while recording, which never enters it), not where the
    /// write pass next looks, since the transport can play again before that (a sequencer's restart
    /// sends Stop, Song Position and Continue together). The latches end here, with what is left of
    /// a plug-in editor's last move; the pass ends when the write pass next runs, before it writes
    /// anything for the new playback.
    pub(crate) fn playback_stopped(&mut self) {
        self.latched.clear();
        self.touches.retain(|x| !matches!(x.hold, Hold::Until(_)));
        self.stopped = true;
    }

    /// Nothing of a pass is kept: what it wrote and where, its open holds, its latches, and how long a
    /// save question has waited for it (the next pass gets a Stop and a wait of its own,
    /// [`question_waits`]).
    fn forget_pass(&mut self) {
        self.passed.clear();
        self.spans.clear();
        self.origin = None;
        self.last.clear();
        self.last_v.clear();
        self.skipped.clear();
        self.ended.clear();
        self.latched.clear();
        self.last_at = None;
        self.question_wait = 0;
    }
}

/// The lanes latched on a track last until Stop ([`AutoState::playback_stopped`]) or until the track
/// leaves Latch: back in Latch, each lane waits for a new touch. A touch made in Read or Off, before
/// the track entered Latch, is not one: what is left of a plug-in editor's or a mapped knob's last
/// move ([`Hold::Until`]) is let go at the entry, and a click already released latches nothing; a
/// control the pointer still holds is a touch. A ride that Touch or Write is writing already goes on
/// into Latch without a gap.
/// Called at every mode change (a track can leave and return between two frames) and every frame, for
/// the changes that come another way.
pub(crate) fn release_left_latches(app: &mut StudioApp) {
    use AutomationMode as M;
    let latch = |m: M| matches!(m, M::Latch | M::TouchLatch);
    let modes: Vec<(TrackId, M)> = app.engine.session().tracks.iter().map(|t| (t.id, t.mixer.automation_mode)).collect();
    let now: Vec<TrackId> = modes.iter().filter(|x| latch(x.1)).map(|x| x.0).collect();
    let auto = &mut app.auto;
    auto.latched.retain(|k| now.contains(&k.0));
    let entered = |id: TrackId| now.contains(&id) && !auto.in_writing.contains(&id);
    auto.touches.retain(|x| !(entered(x.track) && matches!(x.hold, Hold::Until(_))));
    auto.touches.iter_mut().filter(|x| entered(x.track)).for_each(|x| x.fresh = false);
    auto.in_writing = modes.iter().filter(|x| latch(x.1) || matches!(x.1, M::Touch | M::Write)).map(|x| x.0).collect();
}

/// The pass ends: what it wrote is thinned as part of its undo step, and nothing of it is kept.
fn finish(app: &mut StudioApp) {
    stamps::end(app);
    let open: Vec<(TrackId, String)> = app.auto.skipped.keys().cloned().collect();
    close_holds(app, &open);
    if app.auto.writing {
        app.auto.writing = false;
        let tracks = std::mem::take(&mut app.auto.passed);
        thin_after_pass(app, &tracks, true);
        app.engine.end_merge();
    }
    app.auto.forget_pass();
}

/// The session was replaced: the pass that was running, or waiting for its last reports, belonged to
/// the old one, and the new one reuses its track ids. Nothing of it is written: no open hold, no
/// report still on its way, no thinning. What the old session keeps is written before the question
/// that asks to save it ([`question_waits`]).
pub(crate) fn discard(app: &mut StudioApp) {
    app.auto.writing = false;
    app.auto.stopped = false;
    app.auto.touches.clear();
    app.auto.in_writing.clear();
    app.auto.forget_pass();
    stamps::discard(app);
    app.engine.hold_merge(None);
    app.engine.end_merge();
}

/// One point of `lane` on track `id` at `pos` with value `v`, after the lane's last point of this
/// run (`from`, which the point's command clears up to it). A value that has not moved since the
/// last point writes nothing unless the control is `held`, and remembers where the hold ran to;
/// the first move after a hold closes the hold at its old value first. Returns whether a point
/// was written.
pub(super) fn write_point(app: &mut StudioApp, s: &Session, id: TrackId, lane: &Lane, pos: Samples, v: f32, held: bool) -> bool {
    // Beside a take that may be shifted nothing is written on the track for the rest of the pass,
    // a report of a step heard before the refusal included (ADR 0073 Part 4 as amended for v0.8.0).
    if app.shift_refuses(id) {
        return false;
    }
    let Some(t) = s.track(id) else { return false };
    let key = (id, lane.id());
    if app.auto.ended.remove(&key) {
        // The lane's run ended before this point: a new one starts here.
        app.auto.last.remove(&key);
        app.auto.last_v.remove(&key);
        app.auto.skipped.remove(&key);
    }
    let mut from = app.auto.last.get(&key).copied();
    let started = from.is_none();
    let mut ok = true;
    if let Some(old) = app.auto.last_v.get(&key).copied() {
        if !held && (old - v).abs() <= f32::EPSILON {
            // Still: no point, but remember where the hold ran to.
            app.auto.skipped.insert(key, pos);
            return false;
        }
        if let Some(hold) = app.auto.skipped.remove(&key) {
            // The value moved after a hold: close the hold at its old value first.
            for (cmd, p) in lane.set_cmds(t, hold, old, from) {
                ok &= app.execute_merged(cmd, &p, PASS).is_ok();
            }
            from = Some(hold);
        }
    }
    app.auto.skipped.remove(&key);
    // A Write-mode bridge (a segment's Start after its End): the run begins at the End's point, so
    // the command clears the gap between them and the curve there is the line between the two.
    // The End's point must still be where it was written: an edit that moved it since (a clip edit
    // the automation follows, a hand edit) leaves no bridge.
    let bridged = if from.is_none() { app.auto.stamps.take_bridge(&key, pos) } else { None };
    let bridged = bridged.filter(|e| lane.points(t).iter().any(|p| p.0 == *e));
    if from.is_none() && bridged.is_none() {
        // A run begins: the curve before it stays as it was.
        ok &= guard(app, id, lane, pos.saturating_sub(1));
    }
    for (cmd, p) in lane.set_cmds(t, pos, v, from.or(bridged)) {
        ok &= app.execute_merged(cmd, &p, PASS).is_ok();
    }
    if !ok {
        return false;
    }
    app.auto.last_v.insert(key.clone(), v);
    app.auto.writing = true;
    let segs = app.auto.spans.entry(key.clone()).or_default();
    match segs.last_mut() {
        Some(seg) if !started => seg.1 = seg.1.max(pos),
        _ => segs.push((pos, pos)),
    }
    open_plugin_lane(app, id, lane);
    if !app.auto.passed.contains(&id) {
        app.auto.passed.push(id);
    }
    app.auto.points_written += 1;
    app.auto.last.insert(key, pos);
    // The curve after the run's newest point stays as it was until the run goes on (its next point
    // clears this guard, which lies between them).
    guard(app, id, lane, pos.saturating_add(1));
    app.auto.pass_mark = app.engine.revision;
    true
}

/// The run's newest point at `pos`, written again by a later report of the same application (#614
/// paths, design b.5 item 4): its value is set in place, so the lane keeps one point there, and its
/// trailing guard is placed again beside it in the current map. A value that has not moved writes nothing unless the control is `held`
/// (the hold then runs from it, as [`write_point`] marks it).
pub(super) fn update_point(app: &mut StudioApp, s: &Session, id: TrackId, lane: &Lane, pos: Samples, v: f32, held: bool) {
    if app.shift_refuses(id) {
        return;
    }
    let Some(t) = s.track(id) else { return };
    let key = (id, lane.id());
    if !held && app.auto.last_v.get(&key).is_some_and(|old| (old - v).abs() <= f32::EPSILON) {
        app.auto.skipped.insert(key, pos);
        return;
    }
    app.auto.skipped.remove(&key);
    let mut ok = true;
    for (cmd, p) in lane.set_cmds(t, pos, v, Some(pos)) {
        ok &= app.execute_merged(cmd, &p, PASS).is_ok();
    }
    if ok {
        app.auto.last_v.insert(key, v);
        // The curve after the point stays as it was from the very next sample: the guard
        // `write_point` placed beside it may have moved apart from it since (a tempo edit retimes
        // each point on its own), so it is restored in the current document map (review of step
        // 4.1, C2). Where the guard is still beside the point this changes nothing.
        guard(app, id, lane, pos.saturating_add(1));
        app.auto.pass_mark = app.engine.revision;
    }
}

/// Whether a run boundary (an End or a Start) at `pos` would land below the newest position the
/// lane's current run has reached (its last written point, or the sample a still value held to).
/// Such a boundary is never applied (review B1 of #614 paths): it would write a value that was in
/// force later at an earlier position, shrink the written span and let a guard of the old curve into
/// the ride already written. The mix sends no such report (an unproven stretch starts no earlier
/// than its run's first read), so a debug build asserts it, unless a test delivers one on purpose.
/// An Applied report behind the previous one continues its run where it falls (the run breaks only
/// where the mix reports a jump), so it is not judged here.
pub(super) fn behind(app: &mut StudioApp, key: &(TrackId, String), pos: Samples) -> bool {
    let Some(last) = app.auto.last.get(key).copied() else { return false };
    let newest = app.auto.skipped.get(key).copied().map_or(last, |h| h.max(last));
    if pos >= newest {
        return false;
    }
    #[cfg(test)]
    {
        app.auto.stamps.behind += 1;
        if app.auto.stamps.seam_behind {
            return true;
        }
    }
    debug_assert!(pos >= newest, "a write-pass point at {pos} below its run's newest position {newest} on {key:?}");
    true
}

/// Curve protection (#614, the bounded design's C3; the curve ruling): a written run changes the
/// lane's curve only inside itself. Beside a run's first point and after its newest one, a guard
/// point at `at` holds the value the lane had there when the pass began, made by
/// [`transit_model::AutomationLane::guard`] (the automation trim's construction) from that lane, never
/// from the lane as written since, so writing a stretch again accumulates no rounding. It goes in
/// through the pass's own command (`automation.set_point`, the pass's undo step). No guard where the
/// lane was empty when the pass began (there was no curve to keep), where it had a point at `at`
/// (that point and its group's order are kept as they are), at a negative position, or inside a
/// stretch this pass has written to the lane (performed data is never overwritten). Nothing here
/// counts confirmations: a guard follows the points written, however their reports were proven.
/// Returns whether every guard command applied.
fn guard(app: &mut StudioApp, id: TrackId, lane: &Lane, at: Samples) -> bool {
    let key = (id, lane.id());
    if at < 0 || app.auto.spans.get(&key).is_some_and(|v| v.iter().any(|&(a, b)| at >= a && at <= b)) {
        return true;
    }
    let Some(t) = app.auto.origin.as_ref().and_then(|s| s.track(id)).cloned() else { return true };
    let mut ok = true;
    for id_str in lane.param_ids(&t) {
        let Some(param) = AutoParam::parse(&id_str) else { continue };
        let Some(old) = t.lane(&param).filter(|l| !l.points.is_empty() && !l.points.iter().any(|p| p.at == at)) else { continue };
        // The lane has points, so the default is never read.
        let g = old.guard(at, 0.0);
        let p = json!({"track": id.0, "param": id_str, "at": g.at, "value": g.value});
        ok &= app.execute_merged("automation.set_point", &p, PASS).is_ok();
    }
    ok
}

/// The lane of the mixer control or track-header volume being dragged, if any.
fn gesture_lane(app: &StudioApp) -> Option<(TrackId, Lane)> {
    let header = match &app.arrange.gesture {
        Some(crate::arrange::Gesture::Volume { track, .. }) => Some((*track, Lane::Volume)),
        _ => None,
    };
    app.mixer.gesture.map(|g| Lane::of_target(g.target)).or(header)
}

/// Most held parameters `sync_touched` reports for one track (a hosted macro can touch many at
/// once). Bounds what each publish carries and what the mix scans per lane read; past it the oldest
/// touches count as released.
const MAX_HELD: usize = 64;

/// #188: tells the engine which parameters of Touch tracks the user holds now (`Mixer::touched`,
/// runtime state), every frame, playing or not, so the mix stops reading their lanes while they
/// are held and ramps back to them on release. Held means the pointer is down on the control, or a
/// hosted editor sent the parameter less than `HOSTED_HOLD_S` ago; a click whose pointer is
/// already up (`fresh`) writes its point but holds nothing. At most [`MAX_HELD`] per track, the
/// newest kept.
fn sync_touched(app: &mut StudioApp, pointer: bool, now: f64) {
    let mut held: Vec<(TrackId, Lane)> = gesture_lane(app).filter(|_| pointer).into_iter().collect();
    let holds = |x: &ParamTouch| match x.hold {
        Hold::Pointer => pointer,
        Hold::Until(u) => now <= u,
    };
    held.extend(app.auto.touches.iter().filter(|x| holds(x)).map(|x| (x.track, x.lane.clone())));
    let s = app.engine.session_arc();
    let want: Vec<(TrackId, Vec<AutoParam>)> = s
        .tracks
        .iter()
        .filter_map(|t| {
            let mut ps: Vec<AutoParam> = if t.mixer.automation_mode == AutomationMode::Touch {
                held.iter().filter(|(id, l)| *id == t.id && l.valid(t)).flat_map(|(_, l)| l.params(t)).collect()
            } else {
                Vec::new()
            };
            // Touches are kept in the order they began: drop the oldest past the cap.
            ps.drain(..ps.len().saturating_sub(MAX_HELD));
            (ps != t.mixer.touched).then_some((t.id, ps))
        })
        .collect();
    drop(s);
    if !want.is_empty() {
        app.engine.set_touched(&want);
    }
}

/// A plug-in lane that has just taken its first point opens under the track's other lanes, when
/// the track's automation is showing.
fn open_plugin_lane(app: &mut StudioApp, t: TrackId, lane: &Lane) {
    let id = lane.id();
    if matches!(lane, Lane::Plugin { .. }) && app.ui.auto_shown.contains(&t) && !app.ui.auto_lanes.iter().any(|v| v.track == t && v.lane == id) {
        app.ui.auto_lanes.push(LaneView { track: t, lane: id, height: LANE_H });
    }
}

/// The tolerance of every thinning (the engine's default, passed explicitly so the dry run agrees).
const THIN_TOLERANCE: f32 = 0.1;

/// How many points `automation.thin` would remove from `lane` (within `range`), without touching
/// the document: a thin that removes nothing must not enter the undo history.
fn removable(lane: Option<&AutomationLane>, range: Option<(Samples, Samples)>) -> usize {
    let Some(l) = lane else { return 0 };
    let mut part = l.clone();
    if let Some((a, b)) = range {
        part.points.retain(|p| p.at >= a && p.at <= b);
    }
    part.thin(THIN_TOLERANCE)
}

/// `automation.thin` with the default tolerance on exactly what a pass wrote: per lane, per written
/// time span, so hand-drawn points outside it and the track's other lanes stay as they are. It runs
/// under the pass's merge key. Nothing happens when it would remove nothing, or when an Undo has
/// taken the pass off the stack (a Thin step would wipe Redo). When an edit or a mode change has
/// already closed the pass's undo step it would be a step of its own, so (with `squash`) it is
/// folded into the pass if nothing came after the pass, and otherwise left as a separate step
/// named "Thin".
pub(super) fn thin_after_pass(app: &mut StudioApp, tracks: &[TrackId], squash: bool) {
    let mut plan: Vec<(TrackId, String, Samples, Samples)> = Vec::new();
    let mut wrote = false;
    {
        let s = app.engine.session_arc();
        for id in tracks {
            let keys: Vec<(TrackId, String)> = app.auto.spans.keys().filter(|k| k.0 == *id).cloned().collect();
            for k in keys {
                let Some(segs) = app.auto.spans.remove(&k) else { continue };
                wrote = true;
                let (Some(t), Some(lane)) = (s.track(k.0), Lane::parse(&k.1)) else { continue };
                for (start, end) in segs.into_iter().filter(|(a, b)| b > a) {
                    for param in lane.param_ids(t) {
                        if removable(AutoParam::parse(&param).and_then(|p| t.lane(&p)), Some((start, end))) > 0 {
                            plan.push((k.0, param, start, end));
                        }
                    }
                }
            }
        }
    }
    // The session handle is dropped: holding it would make every command copy the document.
    if !wrote || app.engine.can_redo() {
        return;
    }
    let contiguous = app.engine.revision == app.auto.pass_mark;
    let top0 = app.engine.undo_label().map(str::to_string);
    let mut removed = 0;
    if app.ui.thin_after_write {
        for (id, param, start, end) in plan {
            let p = json!({"tracks": [id.0], "param": param, "start": start, "end": end, "tolerance": THIN_TOLERANCE});
            if let Ok(r) = app.execute_merged("automation.thin", &p, PASS) {
                removed += r["removed"].as_u64().unwrap_or(0) as usize;
            }
        }
        app.auto.thinned = removed;
    }
    // The thins share the pass's merge key, so they add at most one step: a "Thin" on top of a
    // stack that did not end in one.
    let added = usize::from(app.engine.undo_label() == Some("Thin") && top0.as_deref() != Some("Thin"));
    let plural = if removed == 1 { "" } else { "s" };
    if squash && contiguous {
        // The pass is one step labeled for what it is, thinned or not.
        // While the pass goes on (one of its tracks left) its step is only named: folding ends it.
        let named = added == 0 && app.engine.label_held("Write Automation");
        let n = (added + 1).min(app.engine.undo_history().len());
        if n > 0 && !named {
            let _ = app.engine.squash_undo(n, "Write Automation");
        }
        if removed > 0 {
            app.status.set(format!("Thinned the write pass: {removed} point{plural} removed"));
        }
    } else if added > 0 {
        app.status.set(format!(
            "Thinned the write pass as its own step (Thin), since the pass is no longer the newest step: {removed} point{plural} removed"
        ));
    } else if removed > 0 {
        app.status.set(format!("Thinned the write pass: {removed} point{plural} removed"));
    }
}

impl StudioApp {
    /// The time spans the running pass has written to `t`, over all its lanes (tests).
    #[cfg(test)]
    pub(crate) fn pass_spans(&self, t: TrackId) -> Vec<(Samples, Samples)> {
        let mut v: Vec<_> = self.auto.spans.iter().filter(|(k, _)| k.0 == t).flat_map(|(_, s)| s.iter().copied()).collect();
        v.sort_unstable();
        v
    }

    /// A write pass is recording on `t` (Thin Focused Track waits for it).
    pub fn pass_on(&self, t: TrackId) -> bool {
        self.auto.writing && self.auto.passed.contains(&t)
    }

    /// Automation > Thin Focused Track: thin the focused track's lanes now, one undo step.
    pub fn thin_focused(&mut self) -> Result<usize, String> {
        let Some(t) = self.focus_track() else { return Err("No focused track".into()) };
        if self.pass_on(t) {
            return Err("A write pass is running on this track; stop it first".into());
        }
        let s = self.engine.session_arc();
        let any = s.track(t).is_some_and(|tr| tr.automation.iter().any(|l| removable(Some(l), None) > 0));
        drop(s);
        if !any {
            self.status.set("Nothing to thin");
            return Ok(0);
        }
        let r = self.run("automation.thin", json!({"tracks": [t.0], "tolerance": THIN_TOLERANCE}))?;
        let n = r["removed"].as_u64().unwrap_or(0) as usize;
        self.status.set(format!("Thinned the automation: {n} point{} removed", if n == 1 { "" } else { "s" }));
        Ok(n)
    }
}

/// A control the user is moving ran a command under the pass's merge key: it is part of the pass,
/// so the pass is still the newest step.
pub(crate) fn note_pass_edit(app: &mut StudioApp) {
    if app.auto.writing {
        app.auto.pass_mark = app.engine.revision;
    }
}

/// Whether a track in `mode` is written by a pass.
fn writes(mode: AutomationMode) -> bool {
    matches!(mode, AutomationMode::Write | AutomationMode::Touch | AutomationMode::Latch | AutomationMode::TouchLatch)
}

/// Whether the tracks a command names (`tracks`, or `track`) are all being written (in Write,
/// Touch, Latch or Touch-Latch). `None` when it names none.
fn names_written(app: &StudioApp, params: &serde_json::Value) -> Option<bool> {
    let one = params.get("track").map(std::slice::from_ref);
    let ids = params.get("tracks").and_then(serde_json::Value::as_array).map(Vec::as_slice).or(one).filter(|v| !v.is_empty())?;
    let s = app.engine.session();
    Some(ids.iter().all(|v| v.as_u64().and_then(|n| s.track(TrackId(n as _))).is_some_and(|t| writes(t.mixer.automation_mode))))
}

/// #847, the pass's own controls: a Mute, Solo, Record Arm or Volume command (a strip or header
/// button, the fader's reset double-click, a MIDI-learned press) whose tracks are all being written
/// is part of the pass: it joins the pass's undo step.
fn pass_control(app: &StudioApp, id: &str, params: &serde_json::Value) -> bool {
    matches!(id, "mix.mute" | "mix.solo" | "mix.record_arm" | "mix.volume") && names_written(app, params) == Some(true)
}

/// The merged commands of the controls an automation lane can have (a drag, a wheel, a sweep, a
/// preset's values).
pub(crate) fn lane_control(id: &str) -> bool {
    matches!(
        id,
        "mix.volume"
            | "mix.pan"
            | "mix.send_level"
            | "mix.insert_param"
            | "mix.insert_params"
            | "mix.instrument_param"
            | "mix.midi_effect_param"
            | "rack.macro"
    )
}

/// #847: a merged command that is no part of the pass while it holds the undo merge, so it runs
/// beside it ([`run_beside_pass`]): a step of a control ([`lane_control`]) on a track that is not
/// being written, and on any track a device edit no lane records (a rack's zones and macro ranges,
/// the Sampler's pads and zones). The controls of a written track join the pass.
pub(crate) fn beside_pass(app: &StudioApp, id: &str, params: &serde_json::Value) -> bool {
    app.engine.merge_held()
        && (matches!(id, "rack.zone" | "rack.macro_map")
            || id.starts_with("mix.sampler_")
            || (lane_control(id) && names_written(app, params) == Some(false)))
}

/// A merged command that ran under the pass's key was a written track's control: the pass is still
/// the newest step ([`note_pass_edit`]).
pub(crate) fn note_merged(app: &mut StudioApp, id: &str, params: &serde_json::Value) {
    if app.engine.merge_held() && lane_control(id) && names_written(app, params) == Some(true) {
        note_pass_edit(app);
    }
}

/// #847: a merged command of a gesture beside the pass ([`beside_pass`]): the gesture is one undo
/// step of its own below the pass's ([`transit_engine::Engine::execute_merged_beside`]), until it
/// ends ([`transit_engine::Engine::end_beside`]).
pub(crate) fn run_beside_pass(app: &mut StudioApp, id: &str, params: &serde_json::Value, key: &str) -> transit_engine::Result<serde_json::Value> {
    beside(app, id, params, key, pass_revert)
}

fn beside(
    app: &mut StudioApp,
    id: &str,
    params: &serde_json::Value,
    key: &str,
    revert: fn(&Session, &Session, &Session) -> Session,
) -> transit_engine::Result<serde_json::Value> {
    let (r, below) = app.engine.execute_merged_beside(id, params, key, revert)?;
    if below {
        note_pass_edit(app);
    }
    Ok(r)
}

/// `now` goes back to `before` where the pass set it (`prior` differs from `before`) and the
/// command left it as the pass set it.
fn back<V: PartialEq + Clone>(now: &mut V, prior: &V, before: &V) {
    if prior != before && now == prior {
        now.clone_from(before);
    }
}

type Params = std::collections::BTreeMap<String, f32>;

/// [`back`] for each parameter on its own: a device the command also changed keeps that change.
fn params_back(now: &mut Params, prior: &Params, before: &Params) {
    for k in prior.keys().chain(before.keys()) {
        if prior.get(k) != before.get(k) && now.get(k) == prior.get(k) {
            match before.get(k) {
                Some(v) => now.insert(k.clone(), *v),
                None => now.remove(k),
            };
        }
    }
}

/// [`back`] for a device: what the pass can set (its parameters, and the preset name with them).
/// A device that is not the same one in all three (put in, or in place of another) is the
/// command's.
fn device_back(now: &mut transit_model::Insert, prior: &transit_model::Insert, before: &transit_model::Insert) {
    if now.uid.get() == prior.uid.get() && prior.uid.get() == before.uid.get() {
        params_back(&mut now.params, &prior.params, &before.params);
        back(&mut now.preset, &prior.preset, &before.preset);
    }
}

/// #847: the document `now` (after an unrelated command) with the running pass's own changes taken
/// out; `prior` the document just before that command, `before` the pass's base (the document the
/// pass began from, with every earlier unrelated command already in it), so what differs between
/// those two is the pass's. A track's lanes go back to `before` where the pass changed them, a
/// track that has left its writing mode since included. Each control the pass can change goes back
/// only where the pass set it (`prior` differs from `before`) and the command left it as the pass
/// set it: a command for another track is unrelated in whole, side effects on a written track
/// included (an exclusive Solo clearing the written track's Solo stays with that command). Sends,
/// devices, MIDI effects and macros are taken one by one, so a command that adds or changes one
/// leaves the others to the pass; a device or MIDI effect is known by its identity, wherever the
/// command moved it.
fn pass_revert(now: &Session, prior: &Session, before: &Session) -> Session {
    reverted(now, prior, before, false)
}

/// [`pass_revert`] after an edit of automation points by hand: a lane the pass wrote goes back with
/// that edit in it ([`with_edit`]).
fn pass_revert_points(now: &Session, prior: &Session, before: &Session) -> Session {
    reverted(now, prior, before, true)
}

/// Each lane the pass changed goes back to `before`, with the command's edit of its points in it if
/// they were edited by hand (`hand`). The lanes the pass left alone stay as the command left them.
fn lanes_back(now: &mut Vec<AutomationLane>, prior: &[AutomationLane], before: &[AutomationLane], hand: bool) {
    let of = |lanes: &[AutomationLane], p: &AutoParam| lanes.iter().find(|l| l.param == *p).cloned();
    let written: Vec<AutoParam> = before
        .iter()
        .chain(prior.iter().filter(|l| !before.iter().any(|b| b.param == l.param)))
        .map(|l| l.param.clone())
        .filter(|p| of(prior, p) != of(before, p))
        .collect();
    for p in written {
        let old = of(before, &p);
        let lane = match (hand, of(prior, &p), of(now, &p)) {
            (true, prior, Some(edited)) if prior.as_ref() != Some(&edited) => Some(with_edit(old, prior.as_ref(), edited)),
            _ => old,
        };
        let at = now.iter().position(|l| l.param == p);
        match (at, lane) {
            (Some(i), Some(l)) => now[i] = l,
            (Some(i), None) => {
                now.remove(i);
            }
            (None, Some(l)) => now.push(l),
            (None, None) => {}
        }
    }
}

/// The lane `old` with the edit that made `edited` of `prior` applied to its points: those the edit
/// took away go, those it placed come in, in place of what stood at their positions. A point the
/// pass wrote and the edit only took away was never in `old`.
fn with_edit(old: Option<AutomationLane>, prior: Option<&AutomationLane>, edited: AutomationLane) -> AutomationLane {
    let had = prior.map_or(&[][..], |l| l.points.as_slice());
    let mut lane = old.unwrap_or_else(|| AutomationLane { points: Vec::new(), ..edited.clone() });
    lane.points.retain(|q| edited.points.contains(q) || !had.contains(q));
    let placed: Vec<_> = edited.points.into_iter().filter(|q| !had.contains(q)).collect();
    lane.points.retain(|q| !placed.iter().any(|n| n.at == q.at));
    for q in placed {
        let i = lane.points.partition_point(|x| x.at <= q.at);
        lane.points.insert(i, q);
    }
    lane
}

/// What [`pass_revert`] and [`pass_revert_points`] share.
fn reverted(now: &Session, prior: &Session, before: &Session, hand: bool) -> Session {
    let mut s = now.clone();
    for t in &mut s.tracks {
        let (Some(p), Some(b)) = (prior.track(t.id), before.track(t.id)) else { continue };
        lanes_back(&mut t.automation, &p.automation, &b.automation, hand);
        if let (Some(n), Some(p), Some(b)) = (&mut t.instrument, &p.instrument, &b.instrument) {
            device_back(n, p, b);
        }
        for n in &mut t.midi_effects {
            let same = |f: &&transit_model::MidiEffectSlot| f.uid.get() == n.uid.get();
            if let (Some(p), Some(b)) = (p.midi_effects.iter().find(same), b.midi_effects.iter().find(same)) {
                params_back(&mut n.params, &p.params, &b.params);
            }
        }
        if let (Some(n), Some(p), Some(b)) = (&mut t.rack, &p.rack, &b.rack) {
            for ((n, p), b) in n.macros.iter_mut().zip(&p.macros).zip(&b.macros) {
                back(&mut n.value, &p.value, &b.value);
            }
        }
        let (n, p, b) = (&mut t.mixer, &p.mixer, &b.mixer);
        back(&mut n.automation_mode, &p.automation_mode, &b.automation_mode);
        back(&mut n.volume_db, &p.volume_db, &b.volume_db);
        back(&mut n.pan, &p.pan, &b.pan);
        for ((n, p), b) in n.sends.iter_mut().zip(&p.sends).zip(&b.sends) {
            if let (Some(n), Some(p), Some(b)) = (n, p, b)
                && n.target == p.target
                && p.target == b.target
            {
                back(&mut n.level_db, &p.level_db, &b.level_db);
                back(&mut n.pan, &p.pan, &b.pan);
            }
        }
        for n in n.inserts.iter_mut().flatten() {
            let same = |i: &&transit_model::Insert| i.uid.get() == n.uid.get();
            if let (Some(p), Some(b)) = (p.inserts.iter().flatten().find(same), b.inserts.iter().flatten().find(same)) {
                device_back(n, p, b);
            }
        }
        back(&mut n.mute, &p.mute, &b.mute);
        back(&mut n.solo, &p.solo, &b.solo);
        back(&mut n.record_arm, &p.record_arm, &b.record_arm);
    }
    s
}

/// #847: a document command made while a write pass holds the undo merge. The pass's own
/// controls join the pass's step (merged under its key); any other command is its own undo step,
/// placed below the pass's ([`transit_engine::Engine::execute_beside_merge`]), so the pass stays one
/// step: Undo takes the whole pass first, then that command. `exec` runs the command.
pub(crate) fn run_in_pass(
    app: &mut StudioApp,
    id: &str,
    params: &serde_json::Value,
    exec: impl FnOnce(&mut transit_engine::Engine) -> transit_engine::Result<serde_json::Value>,
) -> transit_engine::Result<serde_json::Value> {
    if pass_control(app, id, params) {
        let r = app.engine.execute_merged(id, params, PASS);
        note_pass_edit(app);
        return r;
    }
    let (r, placed) = app.engine.execute_beside_merge(exec, pass_revert)?;
    if placed {
        // The pass is still the newest step (its thinning folds into it at its end).
        note_pass_edit(app);
    }
    Ok(r)
}

/// Whether a write pass holds the undo merge (the frame must not end it), a stopped pass waiting
/// for the mix's last reports included (a gesture made during that wait joins the pass's step).
pub(crate) fn passing(app: &StudioApp) -> bool {
    app.auto.writing || stamps::waiting(app)
}

/// Whether the session has automation played that is not in it yet: a pass that is writing (a
/// control that has not moved is written where its hold ends), that has named a lane to the mix, or
/// that waits for the mix's last reports. It is a change to save, whatever the document says.
pub(crate) fn unfinished(app: &StudioApp) -> bool {
    app.auto.writing || stamps::waiting(app) || app.auto.stamps.named_keys().next().is_some()
}

/// How many frames a save question waits for the pass to end: the Stop's own time and the reports'
/// (`stamps::STOP_WAIT_FRAMES`). Past it (a device that no longer answers) the question shows anyway.
const QUESTION_WAIT_FRAMES: u32 = 60;

/// Leaving the session (New, Open, Quit) asks to save it: the question waits, not shown, until the
/// running pass has ended, so what was played is in the session that Save writes. As for a take,
/// playback stops first. Each pass gets one Stop and one bounded wait: the count starts again where
/// a pass ends ([`AutoState::forget_pass`]), so a pass that begins while the question waits or shows
/// (Play from a controller) is stopped and waited for too. Returns whether the question waits this
/// frame.
pub(crate) fn question_waits(app: &mut StudioApp) -> bool {
    // A real-time render owns the transport: its own question says what quitting does to it.
    if !unfinished(app) || app.render_in_progress() {
        app.auto.question_wait = 0;
        return false;
    }
    if app.auto.question_wait >= QUESTION_WAIT_FRAMES {
        return false;
    }
    if app.auto.question_wait == 0 && app.is_playing() {
        let _ = app.admit(crate::host::Cause::Stop);
    }
    app.auto.question_wait += 1;
    true
}

/// Whether a plug-in's own editor is moving a parameter: its last value came less than
/// `HOSTED_HOLD_S` ago. The app sees no pointer over such an editor, so this is what keeps a run of
/// its values one gesture across the frames between them.
pub(crate) fn hosted_touch(app: &StudioApp, now: f64) -> bool {
    app.auto.touches.iter().any(|x| matches!(x.hold, Hold::Until(u) if now <= u))
}

impl StudioApp {
    /// One command of an edit of automation points by hand (a drag, a double-click, Delete), merged
    /// under `key`. During a write pass the edit is a step of its own beside the pass, on a written
    /// lane too (#847).
    pub(super) fn execute_point_edit(&mut self, id: &str, params: &serde_json::Value, key: &str) -> transit_engine::Result<serde_json::Value> {
        if !self.engine.merge_held() {
            return self.execute_ui_merged(id, params, key);
        }
        self.before_height_command(id);
        let result = beside(self, id, params, key, pass_revert_points);
        let _ = self.admit(crate::host::Cause::Commands);
        result
    }

    /// Ends the control gesture in progress (a release, a finished wheel or sweep, an idle frame):
    /// the next one is an undo step of its own. During a write pass only a gesture beside the pass
    /// ends (#847): the pass's step stays open until the pass ends. So it does while a moved
    /// control of a written track waits for the pass's next write step, which opens the pass with
    /// the point of that move.
    pub(crate) fn end_gesture(&mut self) {
        let s = self.engine.session();
        let opening = self.engine.merge_held()
            && self.auto.touches.iter().any(|x| x.fresh && s.track(x.track).is_some_and(|t| writes(t.mixer.automation_mode)));
        if opening || passing(self) {
            self.engine.end_beside();
        } else {
            self.engine.end_merge();
        }
    }
}
