//! The device-free step (ADR 0062 section 2, slice S2b): the transport part of `logic()` with no
//! window argument, in `logic`'s order (record section 10: MIDI transport buttons, receipts, the recording clock and lap
//! limit, device trouble, the render poll, the transport, then the write pass, session sync,
//! autosave and input). `logic` runs the same blocks in the same order, with its window work
//! between them, so a step here is what a frame does to the transport.

use crate::StudioApp;
use std::time::Duration;

impl StudioApp {
    /// The transport part of `logic()`. `frame_now` is the frame time `logic` reads from the
    /// window (seconds), `dt` the frame interval in seconds, `mono_now` the monotonic time the
    /// owed-Stop deadline is kept by (record section 4, Timing). No pointer is down.
    pub fn step_host(&mut self, frame_now: f64, dt: f64, mono_now: Duration) {
        self.step_host_pointer(false, frame_now, dt, mono_now);
    }

    /// [`Self::step_host`] with a pointer button down (`held`) or not, as `logic` passes it to the
    /// write pass: a test holds a mixer or header control across a step.
    pub fn step_host_pointer(&mut self, held: bool, frame_now: f64, dt: f64, mono_now: Duration) {
        self.host_now = mono_now;
        self.admission_frame_boundary();
        // As `logic` runs them after its control drain: MIDI transport buttons before the step (D7).
        self.midi_transport_feed();
        self.step_host_receipts();
        self.step_host_clock();
        self.step_host_devices();
        self.step_host_render();
        self.handle_transport(dt as f32);
        self.step_host_after(held, frame_now);
        self.player_requests.show_error(&mut self.status);
    }

    /// H1: the Player's idle work (editor edits; it services the runtime) and its notices.
    pub(crate) fn step_host_receipts(&mut self) {
        self.apply_editor_edits();
        self.poll_player();
    }

    /// H2: the recording clock follows the transport, then the lap limit.
    pub(crate) fn step_host_clock(&mut self) {
        self.update_midi_live();
        self.follow_kept_recording();
        // After the pass's clock followed the transport (in `update_midi_live`).
        self.end_recording_at_lap_limit();
    }

    /// H3: output trouble, input trouble and loss, notes the MIDI output withheld, a pending reopen.
    pub(crate) fn step_host_devices(&mut self) {
        self.watch_output();
        self.watch_input();
        self.watch_midi_withheld();
        self.step_reopen();
    }

    /// H3r: the real-time render's poll (`logic` runs it inside the bounce step), then the
    /// message of a render that left Rendering since the last H3r.
    pub(crate) fn step_host_render(&mut self) {
        if self.render_in_progress() {
            self.step_realtime();
        }
        self.show_render_message();
    }

    /// Whether the session needs the input open: a track is armed or monitored, or a return is live.
    pub(crate) fn input_wanted(&self) -> bool {
        self.engine.session().needs_live_input()
    }

    /// After the transport: the automation write pass (`held`: a pointer button is down; `now`:
    /// the frame time), the I/O and session sync once no play, locate or record admission is
    /// outstanding, autosave, and the live input a session needs.
    pub(crate) fn step_host_after(&mut self, held: bool, now: f64) {
        // A shift latched this step is in the plan before the write pass decides whether to write,
        // so the first recording step already refuses beside a shifted take (autosave below
        // follows it again, which changes nothing once latched).
        self.follow_heard_shifts();
        crate::automation::write_pass(self, held, now);
        if self.sync_allowed() {
            self.sync_io();
            self.sync_player_session();
            self.poll_low_latency();
        }
        self.autosave_changes();
        self.state_guard.pointer_down = held;
        self.autosave();
        self.release_metered_input();
        if self.recorder.is_none() && self.input_failure.is_none() && self.input_wanted() {
            self.ensure_input();
        }
    }
}
