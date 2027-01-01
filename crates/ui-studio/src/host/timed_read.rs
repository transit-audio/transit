//! The timed autosave and its read of hosted plug-in states (issue #574, rounds 2 and 3).
//!
//! Every two minutes the hosted plug-ins' live states are read into the session, also when it is
//! clean, so a plug-in that never says its state changed is still protected, and the session is
//! copied to the autosave folder when it changed since the last timed copy.
//!
//! - **Deferred, not dropped:** the read waits while the transport plays (a slow state read would
//!   stall the playing UI) and while a gesture is open (the automation write pass, a held control,
//!   a plug-in parameter being moved): storing a state ends the gesture's merge and would split its
//!   undo step in two. It waits as well while a hosted plug-in's own nested loop (its popup menu,
//!   macOS) runs the frame. It runs on the first frame after Stop or after the gesture closes. While
//!   recording nothing runs.
//! - **Clean** here means: nothing changed the session since the last timed read except that read
//!   (no edit, no undo or redo, no plug-in notice), or it is saved and unmodified.
//! - **Noise:** when a plug-in's bytes changed and a stable read is possible
//!   ([`StudioApp::stable_read`]) and this read covered every plug-in, the changed ones are read
//!   once more at once, and the engine learns the byte positions where the two reads disagree
//!   (`transit_engine` `dirty.rs`). Only that immediate pair teaches it: two reads two minutes apart
//!   cannot tell a plug-in's noise from a user working in its own window. A plug-in whose editor
//!   window is open is not read again and teaches nothing here: a control held in that window is
//!   no gesture the host can see. The save question still learns from it.
//! - **Noisy** plug-in: one whose state bytes changed on two timed reads in a row while the session
//!   was clean in that sense, so with no notice and no parameter edit (the bytes carry a timestamp,
//!   an id, a window position). Unless the engine can mask its noise, the timed read skips it for
//!   the rest of the session, which bounds the false "modified" it causes to one per plug-in; it is
//!   still read before saves, Quit, New, Open and every drop (the full capture), so the save
//!   question still sees its changes. A plug-in whose noise the engine masks is not skipped: its
//!   noise does not make the session modified, and a real change of it does, so the autosave
//!   captures it.
//! - **Writes:** the autosave writes when the session is modified and changed since the last timed
//!   copy. A masked difference is noise only (every byte at a learned varying position), so a
//!   copy not written for it loses nothing but those bytes.

use super::plugin_state::STILL_UPDATING;
use super::*;
use std::time::{Duration, Instant};

/// How long a refused timed read waits before it tries again.
const RETRY: Duration = Duration::from_secs(10);
/// How often the timed autosave runs.
const INTERVAL: Duration = Duration::from_secs(120);
/// Changes in a row on a clean session that make a plug-in noisy.
const NOISY_AFTER: u8 = 2;

/// The hosted device at `slot` of track `t` (`INSTRUMENT_SLOT`: its instrument).
fn device_at(s: &transit_model::Session, t: TrackId, slot: usize) -> Option<&transit_model::Insert> {
    let tr = s.track(t)?;
    if slot == transit_mix::INSTRUMENT_SLOT { tr.instrument.as_ref() } else { tr.mixer.inserts.get(slot)?.as_ref() }
}

impl StudioApp {
    /// The timed autosave (see the module docs). Timed by the wall clock: egui's stands still while
    /// the window is hidden.
    pub(crate) fn autosave(&mut self) {
        let Some(dir) = self.autosave_dir.clone() else { return };
        let now = Instant::now();
        let last = *self.last_autosave.get_or_insert(now);
        if self.record_engaged_flag() {
            return;
        }
        if now.duration_since(last) >= INTERVAL {
            self.last_autosave = Some(now);
            self.state_guard.read_due = self.hosts_live_plugins();
            self.state_guard.write_due = true;
        }
        if self.state_guard.read_due {
            // Not inside a plug-in's own nested loop (its popup menu, macOS) either: that reads
            // every plug-in's state while one of them is in its own event handler.
            if self.is_playing()
                || self.gesture_open()
                || self.state_guard.retry_at.is_some_and(|at| now < at)
                || transit_playback::plugin_main_thread_nested()
            {
                return;
            }
            if self.read_states_timed().is_err() {
                self.state_guard.retry_at = Some(now + RETRY);
                return;
            }
            self.state_guard.read_due = false;
            self.state_guard.retry_at = None;
        }
        if std::mem::take(&mut self.state_guard.write_due)
            && self.engine.is_dirty()
            && self.engine.revision != self.state_guard.timed_rev
            && self.autosave_to(&dir)
        {
            self.state_guard.timed_rev = self.engine.revision;
            self.state_guard.timed_writes += 1;
        }
    }

    /// Whether a gesture is open that a state store would split: the automation write pass, the
    /// pointer held down, or a plug-in parameter being moved.
    fn gesture_open(&self) -> bool {
        self.state_guard.pointer_down || self.engine.merge_held() || !self.auto.touches.is_empty()
    }

    /// Whether two reads of a plug-in's state one right after the other can differ only by its own
    /// noise: no Play, Locate or Record pending, not playing or recording, no gesture open (the
    /// timed read's conditions), and no plug-in loading. Automation, a control held in the
    /// plug-in's window or a load in progress would otherwise teach the engine that real values are
    /// noise (`transit_engine` `dirty.rs`).
    pub(crate) fn stable_read(&self) -> bool {
        self.sync_allowed()
            && !self.is_playing()
            && !self.record_engaged_flag()
            && !self.gesture_open()
            && !self.player.as_ref().is_some_and(transit_playback::Player::any_loading)
    }

    /// The timed read: the live hosted states but the noisy ones the engine cannot mask, read
    /// within [`Guard::timed_budget`](super::state_guard::Guard) (see
    /// [`super::state_guard::TIMED_READ_BUDGET`]) and stored where they changed; the changed ones
    /// are read again at once to learn their noise (see the module docs). Refused, with no change,
    /// while Play, Locate or Record is pending or the audio side has not applied the current
    /// document. A plug-in left out keeps its stored state and is read next time.
    pub(crate) fn read_states_timed(&mut self) -> Result<(), String> {
        let action_pending = !self.sync_allowed();
        if action_pending || !self.sync_player_session() {
            return Err(STILL_UPDATING.into());
        }
        let session = self.engine.session_arc();
        let g = &self.state_guard;
        let clean = self.engine.plugin_notices() == g.notices_seen && (g.read_rev == Some(self.engine.revision) || !self.engine.is_dirty());
        let skip: Vec<(TrackId, usize)> = session
            .tracks
            .iter()
            .flat_map(|t| {
                let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(i, ins)| ins.as_ref().map(|ins| (i, ins)));
                inserts
                    .chain(t.instrument.as_ref().map(|ins| (transit_mix::INSTRUMENT_SLOT, ins)))
                    .map(move |(slot, ins)| (t.id, slot, ins.uid.get()))
            })
            .filter(|(t, _, uid)| g.noisy.contains(&(*t, *uid)) && self.engine.state_noise_positions(*t, *uid).is_none())
            .map(|(t, slot, _)| (t, slot))
            .collect();
        let stable = self.stable_read();
        let Some(p) = &self.player else { return Ok(()) };
        let budget = self.state_guard.timed_budget;
        let read = p.capture_states_timed(&session, budget, &skip);
        // The immediate second read, of the changed plug-ins only, when this read covered every
        // plug-in (so the read's cursor moving is harmless). A plug-in whose own editor window is
        // open teaches nothing here: the user may be holding a control in it, which the host does
        // not see as a gesture (the save question still learns from it).
        let mut second = None;
        if stable && let Ok((first, true)) = &read {
            let mut changed = self.changed_states(first);
            changed.retain(|&(t, slot, _)| !p.editor_open(t, slot));
            if !changed.is_empty() {
                let unchanged = first.iter().map(|(t, slot, _)| (*t, *slot)).filter(|k| !changed.iter().any(|(t, slot, _)| (*t, *slot) == *k));
                let others: Vec<(TrackId, usize)> = skip.iter().copied().chain(unchanged).collect();
                if let Ok((again, _)) = p.capture_states_timed(&session, budget, &others) {
                    second = Some((changed, again));
                }
            }
        }
        let read = read.map(|(states, _all)| states);
        if let (Some((changed, again)), Ok(first)) = (&second, &read) {
            self.learn_state_noise(changed, first, again);
        }
        if let Ok(states) = &read {
            for (t, slot, data) in states {
                let Some(ins) = device_at(&session, *t, *slot) else { continue };
                let key = (*t, ins.uid.get());
                let changed = ins.state_bytes().as_deref() != Some(&data[..]);
                let streak = self.state_guard.streak.entry(key).or_insert(0);
                *streak = if clean && changed { streak.saturating_add(1) } else { 0 };
                if *streak >= NOISY_AFTER && self.state_guard.noisy.insert(key) {
                    log::info!("{}: its state changes on every timed read; unless its noise is known, the timed read skips it", ins.plugin);
                }
            }
        }
        self.store_plugin_states(read)?;
        self.state_guard.read_rev = Some(self.engine.revision);
        self.state_guard.notices_seen = self.engine.plugin_notices();
        Ok(())
    }
}
