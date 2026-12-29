//! Step entry: notes played on the MIDI keyboard go into the open clip at a cursor instead of
//! being recorded. A chord commits on its last note-off as one step; a rest advances the
//! cursor; Backspace takes the last step back. Every step is one `event.step_input` (or
//! `midi.note_delete`) command, so one undo step each. Session state only: never saved.

use super::{ClipView, Note, PPQ, StudioApp, clip_view, json};
use transit_engine::step_input::{StepAction, StepBinding, StepChord, StepControl, StepController};
use transit_model::ClipId;
use transit_playback::{PlayedMidi, PlayedNote};

/// What one entered step left behind, for Backspace.
#[derive(Debug, Clone)]
struct Entered {
    start: i64,
    /// Where the step ends (a rest has no notes to say so).
    end: i64,
    notes: Vec<Note>,
    /// A tie restores these note lengths when stepping back.
    before: Vec<Note>,
}

#[derive(Debug, Default)]
pub struct StepState {
    pub on: bool,
    /// The insertion point in ticks from the clip start.
    pub cursor: i64,
    /// Step length in ticks; the piano roll's grid when `None`.
    pub len: Option<i64>,
    /// Scroll the cursor into view on the next frame.
    pub(super) follow: bool,
    steps: Vec<Entered>,
    input: StepController,
    clock: Option<std::time::Instant>,
    pub(super) learning: Option<StepControl>,
    learned_down: Option<StepBinding>,
    keyboard_down: bool,
    /// A dialog held the app at this frame's step poll (#817): played controls and notes reach
    /// nothing behind it.
    dialog: bool,
    /// Bindings that were down when the holds were let go: their next "down" value is the same
    /// gesture still going (a streaming controller), not a fresh press, until an up arrives.
    wait_up: Vec<StepBinding>,
}

impl StepState {
    pub(crate) fn input_cancel_for_learn(&mut self, action: StepControl) {
        self.input.cancel();
        self.learning = Some(action);
        self.learned_down = None;
        // Whatever a dialog's let-go was waiting for is forgotten: a control still held from
        // before it can be learned by its first press.
        self.wait_up.clear();
    }

    /// Something the display must animate every frame: a pending chord or rest (the hold ramp)
    /// or a held pedal.
    pub(super) fn busy(&self) -> bool {
        self.input.is_pending() || self.input.pedal_down()
    }
}

/// Full-rate repaint interval while a hold, pedal or pending chord is animating.
pub(super) const STEP_ACTIVE_REPAINT: std::time::Duration = std::time::Duration::from_millis(16);
/// MIDI poll interval while Step is on and idle (#144). Holds and taps are timed from the ingress
/// worker's stamp (#136), so a slower poll delays pickup by at most this much and skews no timing.
pub(super) const STEP_POLL: std::time::Duration = std::time::Duration::from_millis(30);

/// The repaint delay Step entry wants: `None` leaves the idle policy alone (Step off).
pub(super) fn step_repaint_delay(step_on: bool, busy: bool) -> Option<std::time::Duration> {
    match (step_on, busy) {
        (false, _) => None,
        (true, true) => Some(STEP_ACTIVE_REPAINT),
        (true, false) => Some(STEP_POLL),
    }
}

/// A step length as the toolbar shows it.
pub fn length_label(ticks: i64) -> String {
    for (t, label) in [
        (PPQ * 4, "1/1"),
        (PPQ * 2, "1/2"),
        (PPQ, "1/4"),
        (PPQ / 2, "1/8"),
        (PPQ / 4, "1/16"),
        (PPQ / 8, "1/32"),
        (PPQ / 3, "1/8T"),
        (PPQ / 6, "1/16T"),
    ] {
        if t == ticks {
            return label.into();
        }
    }
    format!("{ticks}t")
}

impl StudioApp {
    /// Step entry is on and the piano roll shows the clip it enters into.
    pub fn step_active(&self) -> bool {
        self.keys.step.on && self.keys_shown()
    }

    pub fn step_len(&self) -> i64 {
        self.keys.step.len.unwrap_or_else(|| self.keys_step())
    }

    /// Turn Step on or off. On: start at the arrangement selection inside the clip, else the last
    /// empty-grid click (at least the clip start), else the playhead inside the clip, else the clip
    /// start. Off: forget the click.
    pub fn step_toggle(&mut self) {
        if self.keys.step.on {
            self.keys.step = StepState::default();
            self.keys.click_tick = None;
            return;
        }
        let Some(clip) = self.keys.clip else { return };
        let s = self.engine.session();
        let Some(cv) = clip_view(s, clip) else { return };
        let inside = |abs: i64| (abs >= cv.c0 && abs < cv.c0 + cv.len).then_some(abs - cv.c0);
        // In a clip in the pre-count zone too (ADR 0052): the insertion point read from the
        // session start, the playhead where it is.
        let sel = inside(s.tempo.samples_to_ticks(transit_engine::zone_read::selection(s).start, s.sample_rate));
        // The drawn (heard) playhead (ADR 0072 section 3): while a repeat plays, the one in the
        // cycle being edited (#966).
        let heard = s.tempo.samples_to_ticks(self.heard_position(), s.sample_rate);
        let head = inside(if self.is_playing() { cv.c0 + cv.place(s, self.heard_position()).at } else { heard });
        let cursor = sel.filter(|t| *t > 0).or(self.keys.click_tick.map(|t| t.max(0))).or(head.filter(|t| *t > 0)).unwrap_or(0);
        self.keys.step = StepState { on: true, cursor, follow: true, ..StepState::default() };
    }

    /// Notes played on the armed MIDI inputs since the last frame. One drain feeds both the
    /// piano roll's held keys and Step entry (each event reaches each exactly once).
    ///
    /// While a dialog holds the app (`modal`, #817) every held step control counts as let go
    /// before anything is advanced: the keyboard hold is cancelled here, ahead of the tick, so no
    /// repeat that came due since the dialog appeared is written behind it.
    pub(crate) fn step_poll(&mut self, modal: bool) {
        self.keys.step.dialog = modal;
        if modal {
            self.step_let_go();
        } else if !self.step_active() {
            self.keys.step.input.cancel();
        }
        let inputs: Vec<_> = self.engine.session().tracks.iter().map(|t| t.midi_input.clone()).collect();
        if inputs != self.keys.live_inputs {
            // A device was closed or reselected: its note-offs may never come.
            self.keys.live_inputs = inputs;
            self.live_clear();
        }
        // Holds and taps are timed from when the worker saw each event, not from this drain: with
        // the transport stopped the UI may not look for a while (#139).
        let base = *self.keys.step.clock.get_or_insert_with(std::time::Instant::now);
        #[allow(unused_mut)]
        let mut messages = self.player.as_ref().map(|p| p.take_played_midi_stamped()).unwrap_or_default();
        #[cfg(test)]
        messages.extend(std::mem::take(&mut self.keys.step_test_played).into_iter().map(|(m, ms)| (m, base + std::time::Duration::from_millis(ms))));
        for (message, at) in messages {
            // Played while an OS dialog blocked the UI thread (#817): shown, never entered.
            if self.keys.os_dialog_until.is_some_and(|until| at <= until) {
                self.live_display_only(message);
                continue;
            }
            let at_ms = at.saturating_duration_since(base).as_millis().min(u128::from(u64::MAX)) as u64;
            self.live_played_midi_at(message, at_ms);
        }
        let now = self.step_now_ms();
        self.step_tick_at(now);
    }

    /// Every held step control counts as let go: the keyboard hold, the controller (a pending
    /// chord or rest, the pedal) and a MIDI Learn release still to come. A fresh press is needed
    /// afterwards.
    pub(crate) fn step_let_go(&mut self) {
        self.step_keyboard_cancel();
        for held in self.keys.step.input.pressed() {
            if !self.keys.step.wait_up.contains(held) {
                self.keys.step.wait_up.push(*held);
            }
        }
        self.keys.step.input.cancel();
        self.keys.step.learned_down = None;
    }

    /// Now on the step clock as an instant (the pin in tests), to compare with a played event's stamp.
    pub(crate) fn step_stamp(&mut self) -> std::time::Instant {
        let base = *self.keys.step.clock.get_or_insert_with(std::time::Instant::now);
        #[cfg(test)]
        if let Some(ms) = self.keys.step_pin {
            return base + std::time::Duration::from_millis(ms);
        }
        std::time::Instant::now().max(base)
    }

    /// A played message that only the held-keys display may see.
    fn live_display_only(&mut self, message: PlayedMidi) {
        match message {
            PlayedMidi::Note(n) => {
                if let Some(v) = self.keys.live.get_mut(usize::from(n.pitch)) {
                    *v = if n.on { n.velocity.min(127) } else { 0 };
                }
                let (binding, down) = (StepBinding::Note(n.pitch), n.on && n.velocity > 0);
                if !self.step_wait_up(binding, down) && down {
                    self.step_wait_for_up(binding);
                }
            }
            PlayedMidi::Control { cc, value } => {
                let (binding, down) = (StepBinding::Cc(cc), value >= 64);
                if !self.step_wait_up(binding, down) && down {
                    self.step_wait_for_up(binding);
                }
            }
            PlayedMidi::Reset => self.live_clear(),
        }
    }

    #[cfg(test)]
    pub(crate) fn live_played_midi(&mut self, message: PlayedMidi) {
        let now = self.step_now_ms();
        self.live_played_midi_at(message, now);
    }

    pub(crate) fn live_played_midi_at(&mut self, message: PlayedMidi, now_ms: u64) {
        match message {
            PlayedMidi::Note(n) => self.live_midi_at(n, now_ms),
            PlayedMidi::Control { cc, value } => self.step_message_at(StepBinding::Cc(cc), value, now_ms),
            PlayedMidi::Reset => self.live_clear(),
        }
    }

    /// One played note: update the held keys, then Step entry.
    pub fn live_midi(&mut self, n: PlayedNote) {
        let now = self.step_now_ms();
        self.live_midi_at(n, now);
    }

    fn live_midi_at(&mut self, n: PlayedNote, now_ms: u64) {
        if let Some(v) = self.keys.live.get_mut(usize::from(n.pitch)) {
            *v = if n.on { n.velocity.min(127) } else { 0 };
        }
        self.step_midi_at(n, now_ms);
    }

    /// Let go of every live key (Stop, all notes off, input change).
    pub fn live_clear(&mut self) {
        self.keys.live = [0; 128];
        self.keys.step.input.cancel();
        self.keys.step.learned_down = None;
    }

    /// The keys held on the MIDI keyboard as (pitch, velocity), lowest first.
    pub fn live_keys(&self) -> Vec<(u8, u8)> {
        (0u8..128).zip(self.keys.live).filter(|(_, v)| *v > 0).collect()
    }

    /// One played note (the live MIDI path and the test hook): note-ons gather into a chord that
    /// is entered, as one step, at the last note-off.
    pub fn step_midi(&mut self, n: PlayedNote) {
        let now = self.step_now_ms();
        self.step_midi_at(n, now);
    }

    fn step_now_ms(&mut self) -> u64 {
        #[cfg(test)]
        if let Some(ms) = self.keys.step_pin {
            return ms;
        }
        self.keys.step.clock.get_or_insert_with(std::time::Instant::now).elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }

    /// Deterministic input hook shared by the live path and timing regression tests.
    pub(crate) fn step_midi_at(&mut self, n: PlayedNote, now_ms: u64) {
        self.step_message_at(StepBinding::Note(n.pitch), if n.on { n.velocity } else { 0 }, now_ms);
    }

    /// A bound control pressed while a dialog holds the app is not a fresh press after it: it
    /// waits for its up like one that was down when the dialog came up.
    fn step_wait_for_up(&mut self, binding: StepBinding) {
        let b = self.ui.keys.step_bindings;
        if [b.tie_rest, b.rest, b.back, b.tie].contains(&Some(binding)) && !self.keys.step.wait_up.contains(&binding) {
            self.keys.step.wait_up.push(binding);
        }
    }

    /// Whether `binding` is waiting for an up after a let-go; an up clears the wait. Called for
    /// every message, behind a dialog too: an up that lands there must not leave the control
    /// swallowing its next press.
    fn step_wait_up(&mut self, binding: StepBinding, down: bool) -> bool {
        let Some(at) = self.keys.step.wait_up.iter().position(|b| *b == binding) else { return false };
        if !down {
            self.keys.step.wait_up.swap_remove(at);
        }
        true
    }

    pub(crate) fn step_message_at(&mut self, binding: StepBinding, value: u8, now_ms: u64) {
        let down = match binding {
            StepBinding::Note(_) => value > 0,
            StepBinding::Cc(_) => value >= 64,
        };
        let waiting = self.step_wait_up(binding, down);
        if !self.step_active() || self.keys.step.dialog {
            self.keys.step.input.cancel();
            if self.keys.step.dialog && down {
                self.step_wait_for_up(binding);
            }
            return;
        }
        if waiting {
            return;
        }
        if self.keys.step.learned_down == Some(binding) {
            if !down {
                self.keys.step.learned_down = None;
            }
            return;
        }
        if down && let Some(action) = self.keys.step.learning.take() {
            self.ui.keys.step_bindings.learn(action, binding);
            self.keys.step.input.cancel();
            self.keys.step.learned_down = Some(binding);
            return;
        }
        if let Some(action) = self.keys.step.input.message(binding, value, now_ms, self.ui.keys.step_hold, self.ui.keys.step_bindings) {
            self.step_action(action);
        }
    }

    pub(crate) fn step_tick_at(&mut self, now_ms: u64) {
        if self.step_active()
            && !self.keys.step.dialog
            && let Some(action) = self.keys.step.input.poll(now_ms, self.ui.keys.step_hold)
        {
            self.step_action(action);
        }
    }

    pub(crate) fn step_keyboard_cancel(&mut self) {
        if std::mem::take(&mut self.keys.step.keyboard_down) {
            self.keys.step.input.cancel();
        }
    }

    pub(crate) fn step_keyboard_control(&mut self, down: bool) {
        let now = self.step_now_ms();
        self.step_keyboard_control_at(down, now);
    }

    /// [`Self::step_keyboard_control`] at `now` on the step clock (tests time it exactly).
    pub(crate) fn step_keyboard_control_at(&mut self, down: bool, now: u64) {
        self.keys.step.keyboard_down = down;
        if let Some(action) = self.keys.step.input.control(StepControl::TieRest, down, now, self.ui.keys.step_hold) {
            self.step_action(action);
        }
    }

    fn step_action(&mut self, action: StepAction) {
        match action {
            StepAction::Enter(chord) => self.step_enter_units(&chord.notes, chord.units),
            StepAction::Rest(units) => self.step_enter_units(&[], units),
            StepAction::Back => self.step_back(),
            StepAction::Tie => self.step_tie(&[], 1),
            StepAction::TieChord(mut chord) => {
                for (pitch, _) in &mut chord.notes {
                    *pitch = self.scale_entry(*pitch);
                }
                chord.notes.sort_unstable_by_key(|n| n.0);
                chord.notes.dedup_by_key(|n| n.0);
                let mut previous: Vec<_> = self.keys_notes().iter().filter(|n| n.end() == self.keys.step.cursor).map(|n| n.pitch).collect();
                previous.sort_unstable();
                previous.dedup();
                let wanted: Vec<_> = chord.notes.iter().map(|n| n.0).collect();
                if previous == wanted {
                    self.step_tie(&chord.notes, chord.units);
                } else {
                    self.step_enter_units(&chord.notes, chord.units);
                }
            }
        }
    }

    /// A looped clip keeps the step cursor inside its cycle: at or past `loop.end` it wraps to `loop.start`.
    fn step_wrap(&self, clip: ClipId, cursor: i64) -> i64 {
        match clip_view(self.engine.session(), clip) {
            Some(ClipView { cycle: Some((start, _)), len, .. }) if cursor >= len => start.max(0),
            _ => cursor,
        }
    }

    fn step_tie(&mut self, notes: &[(u8, u8)], units: u32) {
        let Some(clip) = self.keys.clip else { return };
        let Some(track) = self.keys_track() else { return };
        let Some(cv) = clip_view(self.engine.session(), clip) else { return };
        let at = self.keys.step.cursor;
        let Some(len) = self.step_len().checked_mul(i64::from(units)) else { return };
        let Some(end) = at.checked_add(len) else { return };
        let Some(abs) = cv.c0.checked_add(at) else { return };
        let before: Vec<_> = self.keys_notes().into_iter().filter(|n| n.end() == at).collect();
        let pitches: Vec<_> = notes.iter().map(|n| n.0).collect();
        let key = self.keys_merge_key();
        if self
            .keys_exec(
                "event.step_input",
                json!({"track": track.0, "clip": clip.0, "at": abs, "duration": len, "pitches": pitches, "tie": true, "advance": false}),
                &key,
            )
            .is_err()
        {
            return;
        }
        let after = before.iter().map(|n| Note { length: n.length + len, ..*n }).collect();
        self.keys.step.steps.push(Entered { start: at, end, notes: after, before });
        self.keys.step.cursor = self.step_wrap(clip, end);
        self.keys.step.follow = true;
    }

    pub(super) fn step_preview(&mut self) -> Option<StepChord> {
        if !self.step_active() {
            return None;
        }
        let now = self.step_now_ms();
        let mut chord = self.keys.step.input.preview(now, self.ui.keys.step_hold)?;
        for (pitch, _) in &mut chord.notes {
            *pitch = self.scale_entry(*pitch);
        }
        Some(chord)
    }

    pub fn step_rest(&mut self) {
        self.keys.step.input.cancel();
        self.step_enter(&[]);
    }

    pub fn step_set_len(&mut self, ticks: i64) {
        self.keys.step.len = Some(ticks.max(1));
    }

    /// Enter `notes` (pitch, velocity) at the cursor, or a rest when empty, and advance.
    fn step_enter(&mut self, notes: &[(u8, u8)]) {
        self.step_enter_units(notes, 1);
    }

    fn step_enter_units(&mut self, notes: &[(u8, u8)], units: u32) {
        let Some(clip) = self.keys.clip else { return };
        let Some(len) = self.step_len().checked_mul(i64::from(units)) else { return };
        let at = self.step_wrap(clip, self.keys.step.cursor);
        let Some(end) = at.checked_add(len) else { return };
        let s = self.engine.session();
        let Some((track, c)) = s.find_clip(clip) else { return };
        let Some(cv) = clip_view(s, clip) else { return };
        let Some(abs) = cv.c0.checked_add(at) else { return };
        let Some(abs_end) = abs.checked_add(len) else { return };
        // The extension rule of `event.step_input` stops at the next clip: say so instead.
        let next = s.track(track).and_then(|t| t.clips().iter().filter(|o| o.id != clip && o.start >= c.start).map(|o| o.start).min());
        if let Some(next) = next
            && end > cv.len
            && abs_end > s.tempo.samples_to_ticks(next, s.sample_rate)
        {
            self.status.set("Step entry stopped: the next clip starts here.");
            return;
        }
        let fixed = self.ui.keys.step_fixed.then_some(self.ui.keys.step_velocity.clamp(1, 127));
        let mut notes: Vec<(u8, u8)> = notes.iter().map(|(pitch, played)| (self.scale_entry(*pitch), fixed.unwrap_or(*played))).collect();
        notes.sort_unstable_by_key(|n| n.0);
        notes.dedup_by_key(|n| n.0);
        let pitches: Vec<u8> = notes.iter().map(|n| n.0).collect();
        let velocities: Vec<u8> = notes.iter().map(|n| n.1).collect();
        let key = self.keys_merge_key();
        let params = json!({"track": track.0, "clip": clip.0, "at": abs, "duration": len, "rest": notes.is_empty(),
            "pitches": pitches, "velocities": velocities, "advance": false});
        if self.keys_exec("event.step_input", params, &key).is_err() {
            return;
        }
        let entered = notes.iter().map(|(pitch, velocity)| Note {
            pitch: *pitch,
            velocity: *velocity,
            release_velocity: 64,
            channel: 0,
            start: at,
            length: len,
        });
        let wrapped = self.step_wrap(clip, end);
        let step = &mut self.keys.step;
        step.steps.push(Entered { start: at, end, notes: entered.collect(), before: Vec::new() });
        step.cursor = wrapped;
        step.follow = true;
    }

    /// Left and Right: move the cursor one step length back (`-1`) or forward (`1`) without
    /// editing anything; it stops at the clip start.
    pub fn step_move(&mut self, dir: i64) {
        let len = self.step_len();
        let step = &mut self.keys.step;
        step.input.cancel();
        step.cursor = step.cursor.saturating_add(dir.saturating_mul(len)).max(0);
        step.follow = true;
    }

    /// Home: the cursor to the clip start.
    pub fn step_home(&mut self) {
        self.keys.step.input.cancel();
        self.keys.step.cursor = 0;
        self.keys.step.follow = true;
    }

    /// End: the cursor to the end of the material: the last step entered this session or the last
    /// note already in the clip, whichever is later.
    pub fn step_end(&mut self) {
        self.keys.step.input.cancel();
        let entered = self.keys.step.steps.iter().map(|e| e.end).max().unwrap_or(0);
        let existing = self.keys_notes().iter().map(Note::end).max().unwrap_or(0);
        self.keys.step.cursor = entered.max(existing);
        self.keys.step.follow = true;
    }

    /// Backspace: delete the last entered step's notes and move the cursor back onto it; with no
    /// step left to take back, just move the cursor back one step.
    pub fn step_back(&mut self) {
        self.keys.step.input.cancel();
        let Some(clip) = self.keys.clip else { return };
        let Some(last) = self.keys.step.steps.last().cloned() else {
            self.keys.step.cursor = (self.keys.step.cursor - self.step_len()).max(0);
            self.keys.step.follow = true;
            return;
        };
        let idx = self.keys_sources(&last.notes);
        if !last.before.is_empty() {
            if idx.len() != last.notes.len() {
                self.status.set("Step back stopped: the tied notes have changed.");
                return;
            }
            let key = self.keys_merge_key();
            for (current, before) in last.notes.iter().zip(&last.before) {
                let indices = self.keys_sources(&[*current]);
                let Some(index) = indices.first() else { return };
                if self.keys_exec("midi.note_edit", json!({"clip": clip.0, "index": index, "length_ticks": before.length}), &key).is_err() {
                    return;
                }
            }
        } else if !idx.is_empty() {
            let key = self.keys_merge_key();
            if self.keys_exec("midi.note_delete", json!({"clip": clip.0, "indices": idx}), &key).is_err() {
                return;
            }
        }
        self.keys.step.steps.pop();
        self.keys.selection.clear();
        self.keys.step.cursor = last.start;
        self.keys.step.follow = true;
    }

    /// Scroll to keep the cursor on screen once after it moves; its position and extent in ticks.
    pub(super) fn step_cursor(&mut self, ppt: f64, width: f32) -> Option<(i64, i64)> {
        if !self.step_active() {
            return None;
        }
        let (cursor, len) = (self.keys.step.cursor, self.step_len());
        if std::mem::take(&mut self.keys.step.follow) {
            let visible = f64::from(width) / ppt;
            if (cursor as f64) < self.keys.scroll || (cursor + len) as f64 > self.keys.scroll + visible {
                self.keys.scroll = (cursor as f64 - visible * 0.25).max(0.0);
            }
        }
        Some((cursor, len))
    }
}

#[cfg(test)]
mod repaint_tests {
    use super::*;

    #[test]
    fn step_repaint_rule() {
        assert_eq!(step_repaint_delay(false, false), None, "Step off: the idle policy");
        assert_eq!(step_repaint_delay(false, true), None);
        assert_eq!(step_repaint_delay(true, false), Some(STEP_POLL));
        assert_eq!(STEP_POLL, std::time::Duration::from_millis(30));
        assert_eq!(step_repaint_delay(true, true), Some(STEP_ACTIVE_REPAINT));
    }

    #[test]
    fn busy_covers_the_pedal_and_clears_on_cancel() {
        use transit_engine::step_input::{HoldPrefs, StepBinding::Cc, StepBindings};
        let mut s = StepState::default();
        assert!(!s.busy());
        let (prefs, bindings) = (HoldPrefs::default(), StepBindings::default());
        s.input.message(Cc(64), 127, 0, prefs, bindings);
        assert!(s.busy(), "pedal held");
        s.input.message(Cc(64), 0, 10, prefs, bindings);
        s.input.cancel();
        assert!(!s.busy());
    }
}
