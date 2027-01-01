//! The Player's MIDI Learn surface (ADR 0028): hand the ingress worker the mappings, arm a
//! learn, keep the pickup cells current and take the events the worker published.

use super::Player;
use crate::player::{MapHeard, MapMsg, MapSpec};

impl Player {
    /// Transport learning captures a held button until release; continuous learn keeps its behavior.
    pub fn set_transport_learn(&self, on: bool) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            m.set_transport_learn(on);
        }
    }
    /// Revalidate deferred control messages after Stop acknowledgment or a port/configuration change.
    pub fn retain_midi_buttons(&self, events: &mut Vec<crate::ButtonEvent>) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            m.retain_buttons(events);
        } else {
            events.clear();
        }
    }

    /// Machine transport preferences. The effective Transport outputs whose same-device inputs are
    /// suppressed reach the guard only through the acknowledged guard update, which the MIDI side
    /// performs for the hosted transport sender at every service (ADR 0043 section 5); this call
    /// cannot overwrite them.
    pub fn configure_midi_buttons(&self, profiles: transit_model::TransportProfiles) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.configure_buttons(profiles);
            m.sync_buttons();
        }
    }

    /// The sync outputs and their switches for the hosted transport sender (ADR 0043 section 5),
    /// and `absent`: the configured sending outputs whose device is not connected (an output
    /// reconnect's hold lasts only while its port is listed there, ADR 0043 section 6). Sent to the
    /// output worker when it changed; without MIDI it does nothing.
    pub fn configure_midi_sync(&self, outputs: Vec<crate::player::SyncOutput>, absent: Vec<transit_model::MidiOutPort>) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.configure_sync_absent(outputs, absent);
        }
    }

    /// The effective sync source for the guard (ADR 0043 amendment 2026-12-07 (2), item 3, rule
    /// 6): a change is a new guard revision, settled through the acknowledged guard-and-cutoff
    /// update; until then the inputs it moves are `blocked`. An equal source changes nothing, so the
    /// host hands it over every frame; without MIDI or while busy it does nothing (the next frame
    /// hands it over again).
    pub fn configure_midi_sync_source(&self, source: Option<crate::player::MidiGuardSource>) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.configure_sync_source(source);
        }
    }

    /// Clock follow (slice 1): `Some(provisional)` while the effective source's mode is Transport
    /// and Clock (item 1.4's provisional period, nanoseconds per tick), else `None`. The ingress
    /// worker follows the in-force source's opening once its guard revision is in force. The host
    /// hands it over every frame; without MIDI or while busy it does nothing.
    pub fn configure_clock_follow(&self, wanted: Option<Option<u64>>) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.configure_clock_follow(wanted);
        }
    }

    /// The followed source's state as the ingress worker last published it (clock follow slice
    /// 1). Nothing is followed when the worker follows no source. Without a MIDI side, while it is
    /// busy, or when a publication kept overlapping the read, the answer is that it could not be
    /// read now: no worker said that nothing is followed, so the caller keeps what it had.
    #[must_use]
    pub fn followed_clock(&self) -> crate::player::FollowRead {
        use crate::player::FollowRead;
        match self.midi.try_borrow() {
            Ok(midi) => midi.as_ref().map_or(FollowRead::NotReadableNow, crate::player::native::Native::followed_clock),
            Err(_) => FollowRead::NotReadableNow,
        }
    }

    /// Clock follow (slice 6): the source generation whose followed playback stopped at
    /// Clock Lost (no Clock for a beat while playing), until the next start or another source;
    /// `None` without MIDI, while busy, or when nothing was lost.
    #[must_use]
    pub fn follow_clock_lost(&self) -> Option<u64> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().and_then(crate::player::native::Native::follow_clock_lost))
    }

    /// An explicit Resync of a sync output (ADR 0043 section 5) for the fault identity (`worker`,
    /// `count`) read from the worker's published record, and its admission outcome (ADR 0043
    /// amendment 2026-12-07 (2), item 4, check 10): admitted means left in the worker's mailbox,
    /// not that recovery happened.
    pub fn resync_midi_sync(&self, port: transit_model::MidiOutPort, worker: u64, count: u64) -> crate::player::SyncResyncAdmission {
        use crate::player::SyncResyncAdmission as A;
        use crate::player::midi_out::sync_host::ResyncAdmission;
        match self.midi.try_borrow_mut() {
            Err(_) => A::Busy,
            Ok(mut midi) => match midi.as_mut().and_then(|m| m.resync(port, worker, count)) {
                None => A::NoMidi,
                Some(ResyncAdmission::Admitted) => A::Admitted,
                Some(ResyncAdmission::NotServed) => A::NotServed,
                Some(ResyncAdmission::MailboxFull) => A::MailboxFull,
            },
        }
    }

    /// A real-time render's admission fences Resync (item 4): every request still in the output
    /// worker's mailbox is canceled and published stale. Returns how many (0 without MIDI or busy;
    /// the host calls it inside its admission, where nothing else borrows the MIDI side).
    pub fn cancel_midi_sync_resyncs(&self) -> usize {
        self.midi.try_borrow_mut().ok().and_then(|mut m| m.as_mut().map(crate::player::native::Native::cancel_resyncs)).unwrap_or(0)
    }

    /// The hosted transport sender's state as its worker last published it, telling a Player
    /// without a MIDI output worker from a busy MIDI side (item 5, caption rows 4 and 5).
    pub fn midi_sync_read(&self) -> crate::player::SyncRead {
        use crate::player::SyncRead;
        match self.midi.try_borrow() {
            Err(_) => SyncRead::Busy,
            Ok(midi) => match midi.as_ref() {
                Some(m) if m.sync_running() => SyncRead::Status(m.sync_status()),
                _ => SyncRead::NoMidi,
            },
        }
    }

    /// The current MIDI output worker's instance (the one whose status [`Self::midi_sync_read`]
    /// reads), `None` without MIDI or while the MIDI side is busy.
    pub fn midi_sync_instance(&self) -> Option<u64> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(crate::player::native::Native::sync_instance))
    }

    /// The host's newest stopped position (ADR 0043 section 5) for the hosted transport sender's
    /// stopped SPP. Retained for the worker; without MIDI, or busy, it does nothing (no stopped SPP:
    /// the next ordered start carries the position).
    pub fn stopped_midi_sync(&self, locate: crate::player::midi_out::sync::StoppedLocate) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.sync_stopped(locate);
        }
    }

    /// The idle tempo for the hosted sender's idle clock (ADR 0043 section 5, "Idle grid"): the
    /// session tempo map's tempo at the stopped position ([`crate::player::midi_out::sync::idle_tempo`]),
    /// handed to the output worker when it changed; the worker latches it at the next idle tick.
    /// Without MIDI, or busy, it does nothing (the next frame hands it over again).
    /// The wire rate of each named MIDI output (a port not named is DIN), for the controller
    /// chase's estimate of when a synth's restored state has reached it (ADR 0071 C2). An unchanged
    /// list is not sent again, so the host hands it over every frame; without MIDI or while busy
    /// it does nothing (the next frame hands it over again).
    pub fn configure_midi_wire_rates(&self, rates: Vec<(transit_model::MidiOutPort, crate::player::midi_out::WireRate)>) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.wire_rates(rates);
        }
    }

    pub fn idle_tempo_midi_sync(&self, bpm: f64) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.sync_idle_tempo(bpm);
        }
    }

    /// Whether the hosted transport sender already has this stopped position (or a newer one), so
    /// [`Self::stopped_midi_sync`] would do nothing with it: the caller skips converting it. Also
    /// true without MIDI or while busy (the hand-over would do nothing either).
    pub fn midi_sync_stopped_taken(&self, reset_generation: u64, revision: u64) -> bool {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.sync_stopped_taken(reset_generation, revision))).unwrap_or(true)
    }

    /// The host admitted session reset generation `reset_generation` (ADR 0043 section 5): the
    /// hosted transport sender cancels stopped SPP work of an older generation at every fence read
    /// after this store; an SPP whose read preceded it may still be in flight (the fence is the
    /// logical cutoff, not proof of wire delivery). A shared borrow, so it is refused only inside
    /// another MIDI call on this thread.
    pub fn fence_midi_sync(&self, reset_generation: u64) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            m.sync_fence(reset_generation);
        }
    }

    /// The hosted transport sender's reset fence now (caller integration tests).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn midi_sync_fence(&self) -> Option<u64> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(crate::player::native::Native::sync_fence_now))
    }

    /// The guard transition (ADR 0043 amendment 2026-12-07 (2), item 3, rule 2): the guard set in
    /// force, the affected inputs and whether a transition is unresolved; `None` without MIDI or
    /// while busy.
    pub fn midi_guard_view(&self) -> Option<crate::player::MidiGuardView> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(crate::player::native::Native::guard_view))
    }

    /// The hosted transport sender's state as its worker last published it.
    pub fn midi_sync_status(&self) -> crate::player::SyncStatus {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.sync_status())).unwrap_or_default()
    }

    /// Move the application evidence published since the last call into `out`, oldest first (the
    /// host's ledger lane, ADR 0043 section 5). Returns the lane's sticky loss.
    pub fn drain_applied(&self, out: &mut Vec<crate::player::applied::AppliedEvent>) -> bool {
        self.applied.try_borrow_mut().ok().and_then(|mut lane| lane.as_mut().map(|lane| lane.drain(out))).unwrap_or(false)
    }

    /// The host's ledger lane: the playback runtime publishing into it and the records it has
    /// dropped so far (`None`: no lane, or it is in use).
    pub fn applied_lane(&self) -> Option<(u64, u64)> {
        self.applied.try_borrow().ok().and_then(|lane| lane.as_ref().map(|lane| (lane.runtime(), lane.dropped())))
    }

    /// The acknowledged guard-and-cutoff update (ADR 0043 section 5, installment 1c): the effective
    /// Transport outputs whose same-device inputs the button path suppresses, acknowledged only once
    /// the ingress worker's queue accepted the configuration (queue acceptance, not proof that the
    /// worker applied it). Busy, refused or without MIDI it is pending, and
    /// an output activation waiting on it sends nothing. Unused until the record's activation;
    /// [`Player::configure_midi_buttons`] is unchanged.
    pub fn update_midi_guard(&self, sending: Vec<transit_model::MidiOutPort>) -> crate::player::MidiGuardUpdate {
        use crate::player::{MidiGuardPending, MidiGuardUpdate};
        match self.midi.try_borrow_mut() {
            Err(_) => MidiGuardUpdate::Pending(MidiGuardPending::Busy),
            Ok(mut midi) => match midi.as_mut() {
                Some(m) => m.update_guard(sending),
                None => MidiGuardUpdate::Pending(MidiGuardPending::NoMidi),
            },
        }
    }

    /// Cancel already offered button traffic before a local Stop or preference change.
    pub fn cancel_midi_buttons(&self) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.cancel_buttons();
        }
    }

    /// A followed sync source's Stop, before its admission: its ingress cancellation cutoff. Every
    /// other input's offers so far are canceled as by [`Player::cancel_midi_buttons`]; on the
    /// source's own opening `generation` (the Stop's [`crate::ButtonEvent::generation`]) only what
    /// it offered before the Stop's sequence `seq`. Nothing happens while the MIDI side is busy.
    pub fn cancel_midi_buttons_at_source_stop(&self, generation: u64, seq: u64) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.cancel_buttons_at_source_stop(generation, seq);
        }
    }

    /// The input port of the opening `generation` a [`crate::ButtonEvent`] names: its identity
    /// (backend, name, ordinal, id), so a caller tells apart ports that share a name. `None` when
    /// that opening is closed or lost (its offers are refused anyway), without MIDI, or while busy.
    pub fn midi_input_port(&self, generation: u64) -> Option<transit_midi_io::PortKey> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().and_then(|m| m.input_port(generation)))
    }

    /// Loss requires safe Stop/finalization; queued starts have already been invalidated.
    pub fn take_midi_buttons(&self) -> (bool, Vec<crate::player::native::ButtonEvent>) {
        self.midi.try_borrow_mut().ok().and_then(|mut m| m.as_mut().map(|m| m.take_buttons())).unwrap_or_default()
    }

    /// Replaces the MIDI Learn mappings the ingress worker matches. The ports they name are
    /// opened. An equal list changes nothing, so a frame-by-frame caller costs a comparison.
    pub fn set_midi_mappings(&self, specs: Vec<MapSpec>) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.set_mappings(specs);
        }
    }

    /// The epoch of the list last given to [`Player::set_midi_mappings`]; events carry it.
    pub fn midi_map_epoch(&self) -> u32 {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.map_epoch())).unwrap_or(0)
    }

    /// What the worker heard of each mapping of the list (how many messages matched, the last
    /// knob value, whether pickup has caught the control), in its order: why a knob moves nothing.
    pub fn midi_map_heard(&self) -> Vec<MapHeard> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.map_heard())).unwrap_or_default()
    }

    /// Whether each mapping's input port is open for the worker (in the list's order); `None`
    /// until the worker has the list (or without MIDI).
    pub fn midi_map_ports_open(&self) -> Option<Vec<bool>> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().and_then(|m| m.map_ports_open()))
    }

    /// Arms or disarms MIDI Learn. Armed, every present input port is opened and the worker
    /// forwards the next CC or note-on exactly once.
    pub fn set_midi_learn(&self, armed: bool) {
        if let Ok(mut midi) = self.midi.try_borrow_mut()
            && let Some(m) = midi.as_mut()
        {
            m.set_learn(armed);
        }
    }

    /// Once a frame: each mapped control's value as the session has it and how many mapped events
    /// of it have been applied, in the order of the list. Pickup compares against these.
    pub fn sync_midi_map(&self, values: &[(f32, u32)]) {
        if let Ok(midi) = self.midi.try_borrow()
            && let Some(m) = midi.as_ref()
        {
            m.sync_map_values(values);
        }
    }

    /// The MIDI Learn events published since the last call, oldest first.
    pub fn take_midi_map_events(&self) -> Vec<MapMsg> {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.take_map_events())).unwrap_or_default()
    }

    /// Tells this Player's MIDI side from the one an audio reconnect replaces (0 without MIDI).
    pub fn midi_map_generation(&self) -> u32 {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.map_generation())).unwrap_or(0)
    }

    /// A counter that grows whenever the MIDI Learn worker published something (a value, a press,
    /// a candidate). The UI compares it between frames to repaint only when there is news.
    pub fn midi_map_activity(&self) -> u64 {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.map_activity())).unwrap_or(0)
    }

    /// Whether the worker is armed to forward a learn candidate.
    pub fn midi_learn_armed(&self) -> bool {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.learn_armed())).unwrap_or(false)
    }

    /// Button presses and learn candidates the worker could not queue (the UI was not draining).
    pub fn midi_map_dropped(&self) -> u64 {
        self.midi.try_borrow().ok().and_then(|m| m.as_ref().map(|m| m.map_dropped())).unwrap_or(0)
    }
}
