//! The Player's MIDI input readouts: played notes for step entry, the MIDI Monitor and the MIDI status.
use super::*;

impl Player {
    /// Notes played on armed MIDI inputs since the last call (the UI's step entry); empty without MIDI.
    pub fn take_played_notes(&self) -> Vec<super::PlayedNote> {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            return m.take_notes();
        }
        Vec::new()
    }
    /// Ordered note/control input for step entry. Shares its drain with `take_played_notes`.
    pub fn take_played_midi(&self) -> Vec<super::PlayedMidi> {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            return m.take_midi();
        }
        Vec::new()
    }
    /// The same, each stamped with the instant the ingress worker saw it (#139).
    pub fn take_played_midi_stamped(&self) -> Vec<(super::PlayedMidi, std::time::Instant)> {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            return m.take_midi_stamped();
        }
        Vec::new()
    }
    /// Switches the MIDI Monitor taps (#91). Off by default: the ingress and output threads copy
    /// nothing while it is off.
    pub fn set_midi_monitor(&self, enabled: bool, show_clock: bool) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            m.set_monitor(enabled, show_clock);
        }
    }
    /// Whether the MIDI Monitor taps are on in this Player (a new Player after an audio
    /// reconnect starts with them off).
    pub fn midi_monitor_enabled(&self) -> bool {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.monitor_enabled())).unwrap_or(false)
    }
    /// Input activity for the header LED (Clock and Active Sensing excluded): the counter, and
    /// the port name and bytes of the last message. Works with the monitor window closed, for
    /// the ports open for routing.
    pub fn midi_activity(&self) -> (super::monitor::Activity, String) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            return m.monitor_activity();
        }
        Default::default()
    }
    /// Appends the MIDI Monitor's pending events (inputs and outputs, ordered by time, at most
    /// `max` per direction) to `events`; the report lists the ports and the dropped counts.
    pub fn take_midi_monitor(&self, events: &mut Vec<super::monitor::MonitorEvent>, max: usize) -> super::monitor::Report {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            return m.take_monitor(events, max);
        }
        super::monitor::Report::default()
    }
    pub fn midi_status(&self) -> Result<super::MidiStatus, PlayerError> {
        let midi = self.midi.try_borrow().map_err(|_| PlayerError::Busy)?;
        let mut status =
            midi.as_ref().map_or_else(|| super::MidiStatus { error: self.midi_error.clone(), ..Default::default() }, super::native::Native::status);
        let report = self.clock_report();
        status.timing_settled = report.is_some_and(|report| report.settled);
        let map = report.and_then(|report| report.map);
        status.timing_quality = map.map(|map| map.quality);
        status.timing_uncertainty_ns = map.and_then(|map| map.offset_uncertainty_ns);
        Ok(status)
    }
}
