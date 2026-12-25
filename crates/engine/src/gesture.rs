//! Merged gestures: consecutive steps of one continuous gesture (a fader drag, a knob turn, a
//! tempo wheel or drag) collapse into one undo step, and a tempo gesture converts every step from
//! the gesture's start (see [`retime`]).

use crate::{Engine, EngineError, Result, TempoGesture, retime};
use serde_json::Value;
use std::sync::Arc;
use transit_model::Session;

impl Engine {
    /// Execute as part of a continuous gesture (fader drag, knob turn, slider): consecutive calls
    /// with the same `key` collapse into a single undo step.
    pub fn execute_merged(&mut self, id: &str, params: &Value, key: &str) -> Result<Value> {
        let key = self.merge_hold.clone().unwrap_or_else(|| key.to_string());
        let continuing = self.merge_key.as_ref() == Some(&key);
        let before_len = self.undo.len();
        let pushes = self.undo_pushes;
        // A continuing command pushes a step only to have it popped below, so keep room for it:
        // at `history_limit` the push would otherwise drop the oldest step for nothing.
        let limit = self.history_limit;
        if continuing {
            self.history_limit = limit.saturating_add(1);
        }
        // A tempo step converts from the gesture's start while nothing else has moved the material
        // since the last step, so dragging never trims audio for good and rounding never compounds.
        let gesture = self
            .tempo_gesture
            .take()
            .filter(|g| continuing && g.key == key && (Arc::ptr_eq(&g.result, &self.doc) || retime::same_material(&g.result, &self.doc)));
        let before = Arc::clone(&self.doc);
        self.retime_base = gesture.as_ref().map(|g| Arc::clone(&g.source));
        self.retimed = false;
        let r = self.execute(id, params);
        self.retime_base = None;
        self.history_limit = limit;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                self.tempo_gesture = gesture;
                return Err(self.tempo_refusal_once(e, &key));
            }
        };
        self.tempo_refused = None;
        if std::mem::take(&mut self.retimed) {
            let journal_len = self.journal.len();
            // The journal keeps one step per gesture, which replays from the gesture's start.
            if let Some(g) = &gesture
                && journal_len == g.journal_len + 1
                && g.journal_len > 0
                && self.journal.get(g.journal_len - 1).is_some_and(|j| j.0 == id)
            {
                self.journal.remove(g.journal_len - 1);
            }
            let source = gesture.map_or(before, |g| g.source);
            self.tempo_gesture = Some(TempoGesture { key: key.clone(), source, result: Arc::clone(&self.doc), journal_len: self.journal.len() });
        } else if let Some(g) = gesture.filter(|g| retime::same_material(&g.result, &self.doc)) {
            // A step that left the musical material alone (an automation write on a
            // samples-timebase track during a pass, say) keeps the tempo gesture going.
            self.tempo_gesture = Some(TempoGesture { result: Arc::clone(&self.doc), ..g });
        }
        // Whether a step was pushed comes from the push counter, which still moves at the cap
        // where the stack length stays put.
        if continuing && self.undo_pushes == pushes + 1 && before_len > 0 {
            // Drop the step just pushed; the earlier one still holds the pre-gesture document.
            self.undo.pop();
        }
        if self.undo.len() > limit {
            let excess = self.undo.len() - limit;
            self.undo.drain(..excess);
        }
        // The gesture starts with its first step: a first command that changed nothing pushed none,
        // and continuing from it would fold the next one into the step before the gesture.
        self.merge_key = (continuing || self.undo_pushes != pushes).then_some(key);
        Ok(r)
    }

    /// While `key` is held, every `execute_merged` gesture takes it instead of its own, so they
    /// all join one undo step (an automation pass and whatever is dragged during it).
    pub fn hold_merge(&mut self, key: Option<&str>) {
        if self.merge_hold.as_deref() != key {
            self.merge_hold = key.map(str::to_string);
        }
    }

    /// Run a plain document command (`run`) while a held gesture is open (an automation pass,
    /// [`Engine::hold_merge`]), as its own undo step that does not end the gesture. A snapshot
    /// history cannot keep the step on top of the gesture's without splitting it, so the step is
    /// placed BELOW it: the command's step restores the document from before the gesture, and the
    /// gesture's step restores the document now with the gesture's own changes taken out
    /// (`revert(now, before the command, before the gesture)`: the gesture's own changes are
    /// what differs between the last two, since every earlier command was taken out of the
    /// gesture's base the same way). Undo then takes the whole gesture first, then the
    /// command. With no gesture step open (nothing merged yet, or no hold) this is `run` alone.
    /// Returns the command's result and whether its step was placed below the gesture's.
    pub fn execute_beside_merge(
        &mut self,
        run: impl FnOnce(&mut Engine) -> Result<Value>,
        revert: impl FnOnce(&Session, &Session, &Session) -> Session,
    ) -> Result<(Value, bool)> {
        self.beside(None, run, revert)
    }

    /// [`Engine::execute_merged`] for a gesture that is not part of the held one (a drag of a
    /// control the automation pass does not write): it never takes the held key. Its steps with
    /// one `key` are one undo step, placed below the held gesture's as
    /// [`Engine::execute_beside_merge`] places a plain command's, until [`Engine::end_beside`]. Not
    /// for a tempo gesture, whose steps convert from its start. Returns the command's result and
    /// whether it ran below an open held gesture.
    pub fn execute_merged_beside(
        &mut self,
        id: &str,
        params: &Value,
        key: &str,
        revert: impl FnOnce(&Session, &Session, &Session) -> Session,
    ) -> Result<(Value, bool)> {
        if self.merge_key.is_some() && self.merge_key == self.merge_hold {
            return self.beside(Some(key), |e| e.execute(id, params), revert);
        }
        // The held gesture has no step yet: an ordinary gesture of its own. Its step is the newest,
        // so it is right below the held gesture's when that one begins, and can go on there.
        let hold = self.merge_hold.take();
        let r = self.execute_merged(id, params, key);
        self.merge_hold = hold;
        let r = r?;
        let newest = self.undo.last().filter(|_| self.merge_key.as_deref() == Some(key));
        self.merge_beside = newest.map(|h| (key.to_string(), Arc::clone(&h.doc)));
        Ok((r, false))
    }

    /// Run a command beside the held gesture: see [`Engine::execute_beside_merge`]. With `key`, it
    /// goes on with the step of that key right below the held gesture's, if it is there.
    fn beside(
        &mut self,
        key: Option<&str>,
        run: impl FnOnce(&mut Engine) -> Result<Value>,
        revert: impl FnOnce(&Session, &Session, &Session) -> Session,
    ) -> Result<(Value, bool)> {
        let open = self.merge_key.clone().filter(|k| self.merge_hold.as_ref() == Some(k));
        // A step is known by the document it restores: a step placed or taken away since then
        // leaves another one there.
        let below = self.undo.len().checked_sub(2).and_then(|i| self.undo.get(i));
        let goes_on =
            open.is_some() && self.merge_beside.as_ref().zip(below).is_some_and(|((k, doc), h)| Some(k.as_str()) == key && Arc::ptr_eq(doc, &h.doc));
        let (pushes, len) = (self.undo_pushes, self.undo.len());
        // Going on pushes a step only to drop it below: keep room for it, as `execute_merged` does.
        let limit = self.history_limit;
        if goes_on {
            self.history_limit = limit.saturating_add(1);
        }
        let r = run(self);
        self.history_limit = limit;
        let r = r?;
        let Some(open) = open else { return Ok((r, false)) };
        let mut placed = false;
        if self.undo_pushes == pushes + 1 && self.undo.len() >= 2 {
            let (Some(own), Some(gesture)) = (self.undo.pop(), self.undo.pop()) else { return Ok((r, false)) };
            let gesture_before = Arc::new(revert(&self.doc, &own.doc, &gesture.doc));
            if !goes_on {
                self.merge_beside = key.map(|k| (k.to_string(), Arc::clone(&gesture.doc)));
                self.undo.push(crate::HistoryEntry { doc: Arc::clone(&gesture.doc), ..own });
            }
            self.undo.push(crate::HistoryEntry { doc: gesture_before, ..gesture });
            placed = true;
        }
        // The gesture goes on (its next step merges into its own entry, still the newest) when the
        // command's step was placed below it or the command left the history as it was. A command
        // that moved the history under the gesture (an Undo or a Redo) ends it, as any document
        // change did before: what the gesture does next is a new step.
        if placed || (self.undo_pushes == pushes && self.undo.len() == len) {
            self.merge_key = Some(open);
        }
        Ok((r, placed))
    }

    /// End a gesture beside the held one ([`Engine::execute_merged_beside`]): the next one is a
    /// step of its own. The held gesture goes on.
    pub fn end_beside(&mut self) {
        self.merge_beside = None;
    }

    /// Name the held gesture's step `label` and leave the gesture open (part of an automation pass
    /// ended, the pass goes on). Returns whether one is open.
    pub fn label_held(&mut self, label: &str) -> bool {
        if self.merge_key.is_none() || self.merge_key != self.merge_hold {
            return false;
        }
        let Some(step) = self.undo.last_mut() else { return false };
        step.label = label.to_string();
        true
    }

    /// End a gesture started with `execute_merged`.
    pub fn end_merge(&mut self) {
        self.merge_key = None;
        self.merge_beside = None;
        self.tempo_gesture = None;
        self.tempo_refused = None;
    }

    /// For commands that changed the tempo map from `old`: keep musical material on its bars
    /// (see [`retime`]). Within a merged gesture it converts from the gesture's start.
    pub(crate) fn retime_after_tempo(&mut self, id: &str, old: &transit_time::TempoMap) -> Result<()> {
        // ADR 0066 rule 1.10: a held map refuses before the retime can (see `tempo_command_refused`).
        if let Some(refused) = self.tempo_command_refused(old) {
            return Err(refused);
        }
        self.retimed = true;
        let base = self.retime_base.clone();
        let s = self.session_mut();
        let r = match &base {
            Some(b) => {
                retime::restore_material(s, b);
                retime::retime_to_tempo(s, &b.tempo)
            }
            None => retime::retime_to_tempo(s, old),
        };
        r.map_err(|m| EngineError::BadParams(id.to_string(), m))
    }
}
