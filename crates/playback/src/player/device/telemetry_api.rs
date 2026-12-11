//! The Player's stream telemetry: the output callback's counters, the device loop's, the live
//! engine's render-worker faults (ADR 0029), and a MIDI pass's overrun marks for its journal.

use super::{Player, telemetry};

impl Player {
    /// Start the since-open peak load over; the output callback applies it at its next block.
    pub fn reset_peak_load(&self) {
        self.fault.telemetry.reset_peak();
    }
    pub fn callback_telemetry(&self) -> telemetry::CallbackTelemetry {
        telemetry::CallbackTelemetry { backend: self.backend_stats(), strip_faults: self.strip_faults(), ..self.fault.telemetry.snapshot() }
    }
    /// The device loop's counters of the output stream (relaxed reads: call from the UI or control
    /// side), when the backend keeps them; the native WASAPI backend does, cpal does not.
    pub fn backend_stats(&self) -> Option<telemetry::StreamStats> {
        self.stream.as_ref().and_then(|stream| stream.stats())
    }
    /// The live engine's render-worker stream faults (strip overruns by cause, late results,
    /// deferred-MIDI overflows and silences, suspect strips; ADR 0029), `None` while the strips
    /// render serially (render workers are the default; `TRANSIT_RENDER_POOL=0` renders serially).
    /// Relaxed reads.
    pub fn strip_faults(&self) -> Option<transit_mix::StripFaults> {
        self.owner().ok().and_then(|owner| owner.strip_faults())
    }
    /// Moves the write stamps the live engine reported since the last call into `out`, oldest first
    /// (ADR 0058, amendment 2026-12-10, P.8: where each lane a write pass named took its new value).
    /// Nothing while no runtime is open. Never waits for the audio side.
    pub fn take_write_stamps(&self, out: &mut Vec<transit_mix::WriteStamp>) {
        if let Ok(owner) = self.owner() {
            owner.take_write_stamps(out);
        }
    }
    /// The write stamps the live engine dropped because its ring was full (limit L9), 0 while no
    /// runtime is open. A new runtime counts from 0.
    pub fn write_stamps_dropped(&self) -> u64 {
        self.owner().ok().map_or(0, |owner| owner.write_stamps_dropped())
    }
    /// The times the live engine went from playing to stopped, 0 while no runtime is open (a new
    /// runtime counts from 0). Once it moves past the value read while playing, every write stamp
    /// of that play is ready for [`Player::take_write_stamps`] (ADR 0058 P.8).
    pub fn write_stamp_stops(&self) -> u64 {
        self.owner().ok().map_or(0, |owner| owner.write_stamp_stops())
    }
    /// Posts a render measurement request (#174; docs/contributing/knowledge/render-graph-measurement.md):
    /// the live engine captures its counters at a later block's entry. False without render
    /// workers, or while a request or response is outstanding. Never waits for the audio side.
    pub fn request_render_measurement(&self, identity: u64) -> bool {
        self.owner().ok().is_some_and(|owner| owner.request_render_measurement(identity))
    }
    /// Copies and acknowledges the render measurement response, if one has arrived.
    pub fn read_render_measurement(&self) -> Option<transit_rt::worker_set::queue::Measurement> {
        self.owner().ok().and_then(|owner| owner.read_render_measurement())
    }
    /// The overrun marks of the MIDI pass under way (blocks in which render-worker strips were
    /// silence while it recorded, ADR 0029), oldest first, for its take journal. Drains the
    /// capture queue like [`Player::midi_recording_snapshot`]; nothing is consumed.
    pub fn midi_recording_overruns(&self) -> Vec<crate::midi_capture::OverrunMark> {
        let Ok(mut capture) = self.capture.try_borrow_mut() else { return Vec::new() };
        let Some(capture) = capture.as_mut() else { return Vec::new() };
        capture.poll();
        capture.marks().to_vec()
    }
}
