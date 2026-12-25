//! The grab rule (ADR 0058 P.8 and P.11 as amended with ADR 0073 on 2026-12-13): before takeover
//! a control displays its lane at the heard playhead; a relative Touch or Latch drag of an engine-
//! stamped control takes its origin from the value in force at the stage when the grab takes
//! effect, and the user's displacement is applied from that origin. A grab with zero displacement
//! introduces no gain change of its own. The control follows the acquired value while held, and
//! the origin holds for the whole gesture, delayed snapshot adoption included. Explicit absolute
//! entry and reset stay absolute; the heard playhead does not move on takeover.
//!
//! Installment A1 stamps Volume, the trim lane and Mute; the relative drags of those are the
//! Volume fader and the track header's Volume readout (Mute is a toggle, absolute; the trim lane has
//! no relative control of its own). The UI names the grab in the snapshot (`Mixer::grab`, its
//! identity and the value the control showed); the mix takes the origin where the stage takes the
//! control over and reports it (`StampKind::Took`); the UI then rebases the gesture on it, and each
//! point the pass writes for an earlier step of the gesture is moved by the same rebase.

use super::*;
use transit_mix::WriteStamp;
use transit_model::Grab;

/// The grabs of the running session: the next identity, and each grab's origin as the mix reported
/// it.
#[derive(Debug, Default)]
pub(crate) struct Grabs {
    serial: u64,
    /// Kept until the pass ends: a report of an earlier step of the gesture can arrive after the
    /// drag ended, and is converted from its grab's origin.
    origins: HashMap<u64, f32>,
    /// Grabs whose drag ended before the mix's Took arrived: still named, so the late Took rebases
    /// the released value; ended at that Took or when the pass ends.
    ending: Vec<(TrackId, u64)>,
}

/// A relative drag of `track`'s Volume control begins, the control showing `shown_db`. In Touch or
/// Latch the drag becomes a grab; in any other mode it stays absolute, as before.
pub(crate) fn begin(app: &mut StudioApp, track: TrackId, shown_db: f32) {
    use AutomationMode as M;
    let relative = app.engine.session().track(track).is_some_and(|t| matches!(t.mixer.automation_mode, M::Touch | M::Latch | M::TouchLatch));
    if !relative {
        return;
    }
    app.auto.grabs.serial += 1;
    let id = app.auto.grabs.serial;
    app.engine.set_grab(track, Some(Grab { id, shown_db }));
}

/// The drag of `track`'s Volume control ended. While a pass runs and the mix has not yet reported
/// the grab's origin, the grab stays named until its Took (which rebases the released value) or
/// the pass's end (review of the integration, N1).
pub(crate) fn end(app: &mut StudioApp, track: TrackId) {
    let Some(g) = app.engine.session().track(track).and_then(|t| t.mixer.grab) else { return };
    if super::stamps::passing_start(app) && !app.auto.grabs.origins.contains_key(&g.id) {
        app.auto.grabs.ending.push((track, g.id));
        return;
    }
    app.engine.set_grab(track, None);
}

/// No button is down after a frame was drawn: a drag that is still open lost its control before the
/// button came up (its strip or header went away), so it ends here. Kept, it would count as a touch
/// at the next press anywhere (#847).
pub(crate) fn let_go(app: &mut StudioApp) {
    if let Some(m) = app.mixer.gesture.take()
        && let crate::fine::Target::Fader(track) = m.target
    {
        end(app, track);
    }
    if let Some(crate::arrange::Gesture::Volume { track, .. }) = &app.arrange.gesture {
        let track = *track;
        app.arrange.gesture = None;
        end(app, track);
    }
}

/// The pass ended: every grab still waiting for its Took ends, and no origin is kept.
pub(super) fn pass_ended(app: &mut StudioApp) {
    for (track, id) in std::mem::take(&mut app.auto.grabs.ending) {
        if app.engine.session().track(track).and_then(|t| t.mixer.grab).is_some_and(|g| g.id == id) {
            app.engine.set_grab(track, None);
        }
    }
    app.auto.grabs.origins.clear();
}

/// The grab a pending point of `track`'s `lane` belongs to: its identity and the value its control
/// showed when the step was taken.
pub(super) fn of(app: &StudioApp, track: TrackId, lane: transit_mix::StampLane) -> Option<(u64, f32)> {
    if lane != transit_mix::StampLane::Volume {
        return None;
    }
    app.engine.session().track(track)?.mixer.grab.map(|g| (g.id, g.shown_db))
}

/// The value a point of a step taken under `grab` writes: the step's value moved from the value its
/// control showed to the grab's origin, once the mix has reported it (else as taken).
pub(super) fn value(grabs: &Grabs, grab: Option<(u64, f32)>, v: f32) -> f32 {
    match grab.and_then(|(id, shown)| grabs.origins.get(&id).map(|o| (*o, shown))) {
        Some((origin, shown)) => origin + (v - shown),
        None => v,
    }
}

/// A Took report: the mix took grab `x.grab`'s origin at `x.at`. The gesture is rebased on it: the
/// control's value moves by the origin less what it showed (the displacement is kept), the grab
/// names the origin as what the control shows, and the drag in progress goes on from there.
pub(super) fn took(app: &mut StudioApp, x: &WriteStamp) {
    app.auto.grabs.origins.insert(x.grab, x.origin_db);
    let Some(g) = app.engine.session().track(x.track).and_then(|t| t.mixer.grab).filter(|g| g.id == x.grab) else { return };
    if g.shown_db.to_bits() == x.origin_db.to_bits() {
        end_if_released(app, x);
        return;
    }
    let v = app.engine.session().track(x.track).map_or(0.0, |t| t.mixer.volume_db);
    let rebased = x.origin_db + (v - g.shown_db);
    app.engine.set_grab(x.track, Some(Grab { id: g.id, shown_db: x.origin_db }));
    let _ = app.set_value_merged(crate::fine::Target::Fader(x.track), rebased, None);
    if let Some(mut m) = app.mixer.gesture.filter(|m| m.target == crate::fine::Target::Fader(x.track)) {
        let k = |db: f32| 1.0 - crate::widgets::fader::taper(db);
        m.raw = (m.raw - k(g.shown_db) + k(x.origin_db)).clamp(0.0, 1.0);
        app.mixer.gesture = Some(m);
    }
    if let Some(crate::arrange::Gesture::Volume { track, start_db }) = &mut app.arrange.gesture
        && *track == x.track
    {
        *start_db += x.origin_db - g.shown_db;
    }
    end_if_released(app, x);
}

/// A grab whose drag ended before its Took: the Took has rebased the released value, so it ends.
fn end_if_released(app: &mut StudioApp, x: &WriteStamp) {
    if let Some(i) = app.auto.grabs.ending.iter().position(|e| *e == (x.track, x.grab)) {
        app.auto.grabs.ending.remove(i);
        app.engine.set_grab(x.track, None);
    }
}
