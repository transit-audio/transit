//! Control-side transport admission, port naming and cancellation cutoffs.
use super::*;
use std::collections::BTreeMap;

/// One port opening's ordered input, delivered only to control.
#[derive(Clone, Debug)]
pub struct ButtonEvent {
    pub device: String,
    pub generation: u64,
    pub raw: transit_midi_io::TransportEnvelope,
}

#[derive(Default)]
pub(super) struct Buttons {
    active: bool,
    profiles: transit_model::TransportProfiles,
    sending: Vec<MidiOutPort>,
    pub(super) cutoffs: BTreeMap<u64, u64>,
    pub(super) sent: Vec<(u64, bool, Vec<transit_model::MidiSource>)>,
    /// Acknowledged guard updates so far ([`Native::update_guard`]).
    guard_revision: u64,
}

/// The outcome of the acknowledged guard-and-cutoff update (ADR 0043 section 5, installment 1c).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardUpdate {
    /// The guard is in force for exactly the given sending outputs on the control side, and the
    /// ingress worker's queue accepted its configuration (or it was unchanged). This is queue
    /// acceptance, not proof that the worker has applied it; the control-side admission filter and
    /// the cutoffs suppress the sending devices' buttons from the moment of the update either way.
    /// `revision` counts acknowledged updates; `cutoffs` are the input cutoffs taken before the
    /// change, as (port opening, offered sequence): older offers are refused.
    Acknowledged { revision: u64, cutoffs: Vec<(u64, u64)> },
    /// Not acknowledged: an output activation waiting on it stays pending and sends nothing. The
    /// guard fails closed meanwhile: inputs of both the previous and the requested sending outputs
    /// stay suppressed, and the cutoffs were taken.
    Pending(GuardPending),
}

/// The effective sync source as a guard configuration carries it (ADR 0043 amendment 2026-12-07
/// (2), item 3, rule 2): the source's input port and its source generation. A new generation is a
/// new source, even on the same port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardSource {
    pub port: transit_model::midi_sync::SyncPort,
    pub generation: u64,
}

impl GuardSource {
    /// The input `key` is this source's port.
    pub fn is(&self, key: &PortKey) -> bool {
        self.port.same_port(&transit_model::midi_sync::SyncPort {
            backend: key.backend.as_str().into(),
            name: key.name.clone(),
            ordinal: key.ordinal,
            id: key.id.clone(),
        })
    }
}

/// A guard configuration: the guard set (the outputs whose same-device inputs are suppressed) and
/// the effective source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct GuardConfig {
    set: Vec<MidiOutPort>,
    source: Option<GuardSource>,
}

/// An input's route in one configuration (item 3, rule 2): `follow` (the source, no output of its
/// device in the set), `blocked` (the source with an output of its device in the set: fail
/// closed), `suspended` (not the source, an output of its device in the set) or `buttons`; with the
/// source generation when it is the source.
fn route_in(key: &PortKey, config: &GuardConfig) -> (&'static str, Option<u64>) {
    let device = suspended_by(key, &config.set);
    match config.source.as_ref().filter(|s| s.is(key)) {
        Some(s) => (if device { "blocked" } else { "follow" }, Some(s.generation)),
        None => (if device { "suspended" } else { "buttons" }, None),
    }
}

/// The guard transition as control follows it (ADR 0043 amendment 2026-12-07 (2), item 3, rule 2):
/// every change of the requested guard configuration is a new **guard revision** of one rising
/// control-side sequence that never repeats while this MIDI side lives: each new guard request of
/// the current output worker when control reads it, and each change of the effective source. The
/// configuration **in force** is the configuration of the last revision whose acknowledged
/// guard-and-cutoff update was performed for it while it was the latest (the empty configuration
/// before any); a transition is **unresolved** from a new revision until the latest revision is
/// acknowledged, whatever the configurations contain; an input port is **affected** while its
/// route (or its source generation) differs between any two adjacent configurations from the one
/// in force to the latest.
#[derive(Debug, Clone, Default)]
pub(super) struct GuardTransition {
    /// The latest output worker request read: (output worker instance, request revision).
    read: Option<(u64, u64)>,
    /// The latest revision's configuration.
    requested: GuardConfig,
    in_force: GuardConfig,
    affected: Vec<PortKey>,
    unresolved: bool,
    /// The latest guard revision (0: none yet).
    revision: u64,
    /// The revision in force (0: the empty configuration).
    settled: u64,
}

/// The guard transition as the interface reads it, to derive each input's route (item 3, rule 2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardView {
    /// The guard set in force: an input of one of these outputs' devices is `suspended`.
    pub in_force: Vec<MidiOutPort>,
    /// The inputs whose route an unresolved transition moved: `blocked` until it resolves.
    pub affected: Vec<PortKey>,
    pub unresolved: bool,
    /// The effective source of the configuration in force.
    pub source: Option<GuardSource>,
    /// The in-force source port's current opening and its ingress cutoff, (opening, offered
    /// sequence), while that port is attached. Whether its transport messages are forwarded is
    /// control's own switch, which the input callback and the ingress worker read for every
    /// message, so an attached port is judged by the configuration control holds from the moment
    /// control holds it: no queued configuration has to be applied first (ADR 0043 amendment
    /// 2026-12-07 (2), item 3, rule 2's `pending` ends with the configuration in force).
    pub source_opening: Option<(u64, u64)>,
    /// The latest guard revision and the revision in force (control's rising sequence).
    pub revision: u64,
    pub settled: u64,
}

/// Whether the input `key` is suspended by the guard set `set` (an output of its device sends
/// Transport).
fn suspended_by(key: &PortKey, set: &[MidiOutPort]) -> bool {
    set.iter().any(|out| transit_model::same_midi_device(key.backend.as_str(), &key.name, &key.id, out))
}

/// Why a guard update is pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardPending {
    /// The MIDI side was in use (its owner could not be borrowed).
    Busy,
    /// The ingress worker refused the configuration (its queue was unavailable).
    Refused,
    /// This Player has no MIDI side.
    NoMidi,
}

impl Buttons {
    /// The guard update, staged: the cutoffs are already taken; `accepted` says whether the worker
    /// took the configuration computed for `sending`. Accepted, exactly `sending` suppresses;
    /// refused, the previous and the requested outputs both do until a later update is accepted.
    fn settle_guard(&mut self, previous: Vec<MidiOutPort>, sending: Vec<MidiOutPort>, accepted: bool) -> Option<u64> {
        if accepted {
            self.sending = sending;
            self.guard_revision += 1;
            return Some(self.guard_revision);
        }
        let mut both = previous;
        for out in sending {
            if !both.contains(&out) {
                both.push(out);
            }
        }
        self.sending = both;
        None
    }

    /// The cutoff of the opening `id` rises to `at` (it never falls).
    fn raise(&mut self, id: u64, at: u64) {
        let cutoff = self.cutoffs.entry(id).or_insert(0);
        *cutoff = (*cutoff).max(at);
    }

    fn admits(&self, key: &PortKey, generation: u64, seq: u64) -> bool {
        self.enabled(key) && seq >= self.cutoffs.get(&generation).copied().unwrap_or(0)
    }
    pub(super) fn enabled(&self, key: &PortKey) -> bool {
        self.active
            && self.profiles.get(&key.name).is_none_or(|p| p.transport_buttons)
            && !self.sending.iter().any(|out| transit_model::same_midi_device(key.backend.as_str(), &key.name, &key.id, out))
    }
}

impl Native {
    pub(crate) fn set_transport_learn(&self, on: bool) {
        self.worker.set_transport_learn(on);
    }
    pub(crate) fn retain_buttons(&self, events: &mut Vec<ButtonEvent>) {
        events.retain(|event| {
            self.inputs.iter().any(|input| {
                !input.closed
                    && !input.lost
                    && input.key.name == event.device
                    && !self.blocked(&input.key)
                    && input.attached.as_ref().is_some_and(|(id, _)| *id == event.generation && self.buttons.admits(&input.key, *id, event.raw.seq))
            })
        });
    }

    /// The input `key` is affected by an unresolved guard transition: `blocked`, its messages
    /// discarded on both paths until the latest revision is acknowledged (item 3, rule 2).
    fn blocked(&self, key: &PortKey) -> bool {
        self.guard_view.unresolved && self.guard_view.affected.contains(key)
    }

    /// The effective sync source (ADR 0043 amendment 2026-12-07 (2), item 3, rule 6): a change of
    /// it (appearance, disappearance, another port, a new source generation) is a new guard
    /// revision, settled through the acknowledged guard-and-cutoff update at the next service. An
    /// equal source changes nothing, so a caller may hand it over every frame.
    pub(crate) fn configure_sync_source(&mut self, source: Option<GuardSource>) {
        if self.guard_view.requested.source == source {
            return;
        }
        let set = self.guard_view.requested.set.clone();
        self.new_revision(GuardConfig { set, source });
    }

    /// A new guard revision requesting `config`: the inputs whose route or source generation it
    /// moves (from the previous revision's configuration) join the affected set, which stays until
    /// the latest revision is acknowledged.
    fn new_revision(&mut self, config: GuardConfig) {
        // Every input port known: enumerated, or open (a suspended device's input may be closed
        // while nothing else wants it).
        let known: Vec<PortKey> = self.status.inputs.iter().map(|p| p.key.clone()).chain(self.inputs.iter().map(|i| i.key.clone())).collect();
        for key in known {
            if route_in(&key, &self.guard_view.requested) != route_in(&key, &config) && !self.guard_view.affected.contains(&key) {
                self.guard_view.affected.push(key);
            }
        }
        self.guard_view.requested = config;
        self.guard_view.revision += 1;
        self.guard_view.unresolved = true;
    }

    /// Machine transport preferences. The sending list (the outputs whose same-device inputs are
    /// suppressed) is not written here: only the acknowledged guard update writes it
    /// ([`Native::update_guard`], ADR 0043 section 5), so a caller configuring buttons every frame
    /// can never undo an acknowledged guard.
    pub(crate) fn configure_buttons(&mut self, profiles: transit_model::TransportProfiles) {
        if self.buttons.active && self.buttons.profiles == profiles {
            return;
        }
        // Cut off even delayed publications, before changing the guard or switch.
        self.cut_inputs(None);
        self.buttons.profiles = profiles;
        self.buttons.active = true;
        self.sync_buttons();
        self.publish_switches();
    }

    /// Each attached input's switch, as control holds it now, on its boundary: the input callback
    /// reads it before publishing a transport copy and the ingress worker for every copy it scans,
    /// so the switch is in force for both at once, whether or not the worker's queue took the
    /// configuration (a refused or not yet applied one changes only the learned sources it
    /// carries). Called after every change of what [`Buttons::enabled`] reads.
    fn publish_switches(&self) {
        for input in &self.inputs {
            if let Some((_, boundary)) = &input.attached {
                boundary.set_transport_enabled(self.buttons.enabled(&input.key));
            }
        }
    }

    /// Takes the ingress cutoff on every input: each attached opening's cutoff rises to its offered
    /// sequence now, and an input whose open is in flight (open on the device thread, its reply
    /// not yet consumed) takes its cutoff when the reply attaches it, so nothing it offered before
    /// then is admitted. `exact`: (opening, sequence) of a message whose own position is the
    /// boundary for its opening (a followed Stop: what that port offered after it stays).
    /// Returns the attached openings' cutoffs taken now.
    fn cut_inputs(&mut self, exact: Option<(u64, u64)>) -> Vec<(u64, u64)> {
        let mut cutoffs = Vec::new();
        for input in &mut self.inputs {
            match &input.attached {
                Some((id, boundary)) => {
                    let at = match exact {
                        Some((opening, seq)) if opening == *id => seq,
                        _ => boundary.cutoff(),
                    };
                    self.buttons.raise(*id, at);
                    cutoffs.push((*id, at));
                }
                None if !input.closed && !input.failed && !input.lost => input.cut_on_attach = true,
                None => {}
            }
        }
        cutoffs
    }

    /// The hosted transport sender's guard request, settled (ADR 0043 section 5, installment 1d):
    /// when the output worker publishes a new request revision, perform the acknowledged
    /// guard-and-cutoff update for its sending outputs and hand the outcome back. A request whose
    /// outputs are the ones the guard already suppresses is acknowledged without a change: no guard
    /// change, so no new cutoff (the first request, with nothing sending, cuts off nothing a reopen
    /// carried over).
    /// A pending update is performed again at the next service; the sender's ports stay pending
    /// meanwhile and send nothing.
    ///
    /// Delivery (installment 1d part 2, the part 1 review's finding 6): the outcome is handed to the
    /// output worker through its retained mailbox, which cannot refuse it, so an acknowledged
    /// revision is never lost to a full control queue. A revision is scoped to the worker instance
    /// that numbered it: after a #760 adoption the fresh worker numbers from zero again, and its
    /// requests are settled as new.
    ///
    /// Revisions (ADR 0043 amendment 2026-12-07 (2), item 3, rule 2): a request read for the first
    /// time is a new revision, as is a change of the effective source
    /// ([`Native::configure_sync_source`]); the inputs whose route it moves join the affected set,
    /// which stays until the latest revision is acknowledged. A request equal to the guard in force
    /// is acknowledged without a cutoff only while no input is affected; with affected inputs the
    /// update is performed (and handed to the ingress worker's queue even when its configuration is
    /// unchanged) and its cutoffs are taken, so nothing an affected input offered before the
    /// acknowledgment is admitted. Each update is performed for the latest revision and its outcome
    /// is matched to that revision only (the update is synchronous: no other revision can be read
    /// between performing it and settling its outcome).
    pub(crate) fn settle_sync_guard(&mut self) {
        let status = self.out.sync_status();
        let worker_key = status.guard.as_ref().map(|(revision, _)| (status.instance, *revision));
        if let Some((revision, sending)) = &status.guard
            && self.guard_view.read != Some((status.instance, *revision))
        {
            self.guard_view.read = Some((status.instance, *revision));
            let source = self.guard_view.requested.source.clone();
            self.new_revision(GuardConfig { set: sending.clone(), source });
        }
        let worker_owed = worker_key.is_some_and(|key| self.sync_guard != Some(key));
        if !self.guard_view.unresolved && !worker_owed {
            return;
        }
        let performed_for = self.guard_view.revision;
        let config = self.guard_view.requested.clone();
        let unchanged = config.set == self.buttons.sending && config.source == self.guard_view.in_force.source;
        let update = if unchanged && self.guard_view.affected.is_empty() {
            GuardUpdate::Acknowledged { revision: self.buttons.guard_revision, cutoffs: Vec::new() }
        } else {
            let force = !self.guard_view.affected.is_empty();
            self.perform_guard(config.set.clone(), force)
        };
        let acknowledged = matches!(update, GuardUpdate::Acknowledged { .. });
        // The output worker's request is acknowledged by this update when it is unacknowledged:
        // an acknowledgment for a worker that is no longer this side's settles nothing.
        let mut current = true;
        if let (Some(key), true) = (worker_key, worker_owed) {
            current = self.out.sync_guard(key.0, key.1, update);
            if current && acknowledged {
                self.sync_guard = Some(key);
            }
        }
        if acknowledged && current && performed_for == self.guard_view.revision {
            // Acknowledged while it is the latest revision: in force, the transition resolved.
            self.guard_view.in_force = config;
            self.guard_view.settled = performed_for;
            self.guard_view.affected.clear();
            self.guard_view.unresolved = false;
        }
    }

    /// The guard transition for the interface's routes.
    pub(crate) fn guard_view(&self) -> GuardView {
        let source = self.guard_view.in_force.source.clone();
        let source_opening = source.as_ref().and_then(|s| {
            self.inputs.iter().filter(|i| !i.closed && !i.lost && s.is(&i.key)).find_map(|i| {
                let (id, _) = i.attached.as_ref()?;
                Some((*id, self.buttons.cutoffs.get(id).copied().unwrap_or(0)))
            })
        });
        GuardView {
            in_force: self.guard_view.in_force.set.clone(),
            affected: self.guard_view.affected.clone(),
            unresolved: self.guard_view.unresolved,
            source,
            source_opening,
            revision: self.guard_view.revision,
            settled: self.guard_view.settled,
        }
    }

    /// Clock follow (slice 1): `wanted` is control's choice for the effective source (`Some` with
    /// item 1.4's provisional period in nanoseconds per tick while its mode is Transport and Clock,
    /// else `None`). The ingress worker follows the in-force source's attached opening under the
    /// in-force source generation, so a source is followed only once its guard revision is in force;
    /// a change of the opening or the generation (or of the choice) hands the worker a new follower,
    /// a newly opened source. The provisional period is taken when the follower is made and does not
    /// reopen it. Control calls this every frame: an equal source changes nothing, and a hand-over
    /// the worker's queue refused is tried again.
    pub(crate) fn configure_clock_follow(&mut self, wanted: Option<Option<u64>>) {
        if wanted.is_none() && self.follow_sent.is_none() {
            // Nothing wanted and nothing handed over (every frame without a followed clock, every
            // frame of a default build): the guard view is not built.
            return;
        }
        let view = self.guard_view();
        let config = wanted.and_then(|provisional| {
            let source = view.source.as_ref()?;
            let (input, _) = view.source_opening?;
            Some(super::ingress::FollowConfig { input, generation: source.generation, provisional_ns_per_tick: provisional })
        });
        let identity = |c: &Option<super::ingress::FollowConfig>| c.map(|c| (c.input, c.generation));
        if identity(&config) != identity(&self.follow_sent) && self.worker.set_follow(config).is_ok() {
            self.follow_sent = config;
        }
    }

    /// The followed source's state as the ingress worker last published it.
    pub(crate) fn followed_clock(&self) -> Option<crate::player::follow::publish::FollowState> {
        self.worker.followed()
    }

    /// Clock follow (rig builds, slice 6): the source generation whose followed playback the
    /// callback stopped at Clock Lost, until a start or another source.
    #[cfg(feature = "clock-follow-rig")]
    pub(crate) fn follow_clock_lost(&self) -> Option<u64> {
        self.worker.follow_slot().and_then(|s| s.rendered().clock_lost)
    }

    /// The input port of the attached opening `id` (`None`: closed, lost or unknown).
    pub(crate) fn input_port(&self, id: u64) -> Option<PortKey> {
        self.inputs.iter().find(|i| !i.closed && !i.lost && i.attached.as_ref().is_some_and(|(open, _)| *open == id)).map(|i| i.key.clone())
    }

    pub(crate) fn sync_buttons(&mut self) {
        let wanted = self.wanted_buttons();
        if wanted != self.buttons.sent && self.worker.set_buttons(wanted.clone()).is_ok() {
            self.buttons_sent(wanted);
        }
    }

    /// The acknowledged guard-and-cutoff update (ADR 0043 section 5; the one path that writes the
    /// sending list, driven by [`Native::settle_sync_guard`]): the effective Transport outputs whose same-device inputs the button
    /// path suppresses. The input cutoffs are taken first, so no offer older than the change can be
    /// admitted under either configuration; then the worker's configuration for `sending` is
    /// queued. Only when the worker's queue accepts it (or it is unchanged) is the update
    /// acknowledged; acknowledgment does not mean the worker has executed it. Profiles stay as
    /// [`Native::configure_buttons`] set them.
    pub(crate) fn update_guard(&mut self, sending: Vec<MidiOutPort>) -> GuardUpdate {
        self.perform_guard(sending, false)
    }

    /// [`Native::update_guard`]; `force`: the configuration is handed to the ingress worker's queue
    /// even when it is unchanged (a revision that moves inputs is acknowledged only once that queue
    /// accepted it).
    fn perform_guard(&mut self, sending: Vec<MidiOutPort>, force: bool) -> GuardUpdate {
        let cutoffs = self.cut_inputs(None);
        let previous = std::mem::replace(&mut self.buttons.sending, sending.clone());
        let wanted = self.wanted_buttons();
        let accepted = (wanted == self.buttons.sent && !force) || self.worker.set_buttons(wanted.clone()).is_ok();
        if accepted && wanted != self.buttons.sent {
            self.buttons_sent(wanted);
        }
        let settled = self.buttons.settle_guard(previous, sending, accepted);
        // Refused, the previous and the requested outputs both suppress: their switches are off.
        self.publish_switches();
        match settled {
            Some(revision) => GuardUpdate::Acknowledged { revision, cutoffs },
            None => GuardUpdate::Pending(GuardPending::Refused),
        }
    }

    /// What the ingress worker is to hold for each attached input: its opening, whether its buttons
    /// are enabled, and its learned transport sources.
    fn wanted_buttons(&self) -> Vec<(u64, bool, Vec<transit_model::MidiSource>)> {
        self.inputs
            .iter()
            .filter_map(|input| {
                let (id, _) = input.attached.as_ref()?;
                let sources = if self.buttons.enabled(&input.key) {
                    self.buttons
                        .profiles
                        .get(&input.key.name)
                        .map(|p| {
                            p.mappings
                                .iter()
                                .filter(|m| {
                                    matches!(m.target.control, transit_model::Control::Transport(_))
                                        && m.source.port == input.key.name
                                        && m.validate().is_ok()
                                })
                                .map(|m| m.source.clone())
                                .collect()
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                Some((*id, self.buttons.enabled(&input.key), sources))
            })
            .collect()
    }

    /// The worker took `wanted`: the boundaries follow it, and an opening whose own entry changed is
    /// cut off (#733). An opening's entry is its (opening, buttons switch, learned transport
    /// sources) line; it changed when the configuration the worker held before (the last one it
    /// took) has a line for that opening and `wanted` has a different one. Its boundary switches to
    /// the new entry here, so the cutoff drawn at the same moment separates exactly the offers the
    /// old entry judged from those the new one judges. An opening whose line is unchanged keeps
    /// what it offered: nothing judges it differently, so another input attaching or detaching, or
    /// a refused configuration accepted later, cancels none of its buttons. An opening new to the
    /// worker takes no cutoff here: its attach took its own (`carried`, `cut_on_attach`). Guard and
    /// profile changes cut every input before they get here ([`Native::perform_guard`],
    /// [`Native::configure_buttons`]).
    fn buttons_sent(&mut self, wanted: Vec<(u64, bool, Vec<transit_model::MidiSource>)>) {
        for input in &self.inputs {
            if let Some((id, boundary)) = &input.attached {
                let before = self.buttons.sent.iter().find(|(port, _, _)| port == id);
                let changed = before.is_some_and(|before| wanted.iter().find(|(port, _, _)| port == id) != Some(before));
                let sources: Vec<_> = wanted
                    .iter()
                    .find(|(port, _, _)| port == id)
                    .into_iter()
                    .flat_map(|(_, _, sources)| sources)
                    .map(|s| transit_midi_io::TransportSource {
                        channel: s.channel,
                        note: s.kind == transit_model::SourceKind::Note,
                        number: s.number,
                    })
                    .collect();
                boundary.set_transport_enabled(self.buttons.enabled(&input.key));
                boundary.set_transport_sources(&sources);
                if changed {
                    self.buttons.raise(*id, boundary.cutoff());
                }
            }
        }
        self.buttons.sent = wanted;
    }

    /// Tests: the sending outputs the guard suppresses.
    #[cfg(test)]
    pub(crate) fn guard_sending(&self) -> Vec<MidiOutPort> {
        self.buttons.sending.clone()
    }

    /// Cancels every offer so far on every input ([`Native::cut_inputs`]): a Stop's cancellation,
    /// a lost lane, a session reset with the Player retained. An input whose open reply control
    /// has not consumed yet is covered too: its cutoff is taken when the reply attaches it.
    pub(crate) fn cancel_buttons(&mut self) {
        self.cut_inputs(None);
    }

    /// A followed Stop's ingress cancellation cutoff (ADR 0043 section 2, amended 2026-12-05;
    /// 2026-12-06 ruling 4), taken before its admission: every other input's offers so far are
    /// canceled ([`Native::cancel_buttons`]); on the source's own opening `opening` only what it
    /// offered before the Stop's sequence `seq` is (what it sent after the Stop, a Start that
    /// follows it in the same batch, stays).
    pub(crate) fn cancel_buttons_at_source_stop(&mut self, opening: u64, seq: u64) {
        self.cut_inputs(Some((opening, seq)));
    }

    pub(crate) fn take_buttons(&mut self) -> (bool, Vec<ButtonEvent>) {
        let (mut lost, events) = self.worker.take_transport();
        #[cfg(feature = "clock-follow-rig")]
        if lost {
            // A loss stops the transport (V5), so the log names which lane overflowed.
            log::warn!("MIDI transport: the worker's transport ring overflowed");
        }
        if self.before_boundary() {
            // Offered while no runtime was open (#760): the boundary's cutoffs refuse the rest.
            return (false, Vec::new());
        }
        for input in &self.inputs {
            if let Some((_, boundary)) = &input.attached {
                let input_lost = boundary.take_transport_loss();
                #[cfg(feature = "clock-follow-rig")]
                if input_lost {
                    log::warn!("MIDI transport: the transport lane of input {} overflowed", input.key.name);
                }
                lost |= input_lost && self.buttons.enabled(&input.key);
            }
        }
        if lost {
            self.cancel_buttons();
            return (true, Vec::new());
        }
        let mut out = Vec::new();
        for (id, raw) in events {
            let Some(input) = self.inputs.iter().find(|i| !i.closed && !i.lost && i.attached.as_ref().is_some_and(|(port, _)| *port == id)) else {
                continue;
            };
            if self.blocked(&input.key) || !self.buttons.admits(&input.key, id, raw.seq) {
                continue;
            }
            out.push(ButtonEvent { device: input.key.name.clone(), generation: id, raw });
        }
        // Preserve each opening's shared sequence; no ordering between devices is promised.
        out.sort_by_key(|event| (event.generation, event.raw.seq));
        (false, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_buttons_are_suspended_by_effective_same_device_transport_send() {
        let input = PortKey { backend: transit_midi_io::BackendId::Fake, name: "Controller".into(), ordinal: 0, id: String::new() };
        let mut buttons = Buttons { active: true, ..Default::default() };
        assert!(buttons.enabled(&input));
        buttons.sending.push(MidiOutPort { backend: "fake".into(), name: "Controller".into(), ..Default::default() });
        assert!(!buttons.enabled(&input), "even a stopped device cannot echo Start into transit");
        buttons.sending.clear();
        assert!(buttons.enabled(&input), "clock-only sending is not an effective Transport output");
        buttons.profiles.entry(input.name.clone()).or_default().transport_buttons = false;
        assert!(!buttons.enabled(&input));
    }

    #[test]
    fn guard_and_switch_cutoffs_refuse_delayed_offers_but_allow_fresh_openings() {
        let input = PortKey { backend: transit_midi_io::BackendId::Fake, name: "Controller".into(), ordinal: 0, id: String::new() };
        let mut buttons = Buttons { active: true, ..Default::default() };
        assert!(buttons.admits(&input, 1, 9));
        buttons.sending.push(MidiOutPort { backend: "fake".into(), name: "Controller".into(), ..Default::default() });
        buttons.cutoffs.insert(1, 10);
        assert!(!buttons.admits(&input, 1, 10));
        buttons.sending.clear();
        assert!(!buttons.admits(&input, 1, 9), "a delayed echo cannot escape after send is disabled");
        assert!(buttons.admits(&input, 1, 10));
        buttons.profiles.entry(input.name.clone()).or_default().transport_buttons = false;
        assert!(!buttons.admits(&input, 1, 11));
        buttons.cutoffs.insert(1, 12);
        buttons.profiles.entry(input.name.clone()).or_default().transport_buttons = true;
        assert!(!buttons.admits(&input, 1, 11));
        assert!(buttons.admits(&input, 1, 12));
        assert!(buttons.admits(&input, 2, 0), "a reconnected opening has its own sequence domain");
    }

    /// ADR 0043 section 5 (installment 1c): until the worker acknowledges a guard update, inputs of
    /// both the previous and the requested sending outputs stay suppressed; once acknowledged exactly
    /// the requested ones are, and offers older than the cutoffs taken before the change stay refused.
    #[test]
    fn a_guard_update_fails_closed_until_acknowledged_and_its_cutoffs_hold_back_old_echoes() {
        let key = |name: &str| PortKey { backend: transit_midi_io::BackendId::Fake, name: name.into(), ordinal: 0, id: String::new() };
        let out = |name: &str| MidiOutPort { backend: "fake".into(), name: name.into(), ..Default::default() };
        let (a, b) = (key("A"), key("B"));
        let mut buttons = Buttons { active: true, sending: vec![out("A")], ..Default::default() };
        assert!(!buttons.admits(&a, 1, 5) && buttons.admits(&b, 2, 5));
        // The update moves sending from A to B; the cutoffs were taken first (A at 10, B at 20).
        buttons.cutoffs.insert(1, 10);
        buttons.cutoffs.insert(2, 20);
        let previous = std::mem::replace(&mut buttons.sending, vec![out("B")]);
        assert_eq!(buttons.settle_guard(previous, vec![out("B")], false), None, "refused: pending");
        assert!(!buttons.admits(&a, 1, 11), "A's deactivation is pending: A stays suppressed");
        assert!(!buttons.admits(&b, 2, 21), "B's activation is pending: B is suppressed already");
        let previous = std::mem::replace(&mut buttons.sending, vec![out("B")]);
        assert_eq!(buttons.settle_guard(previous, vec![out("B")], true), Some(1), "acknowledged");
        assert!(buttons.admits(&a, 1, 11), "A's fresh offers are admitted once acknowledged");
        assert!(!buttons.admits(&a, 1, 9), "an echo queued before the change cannot escape");
        assert!(!buttons.admits(&b, 2, 21));
        let previous = std::mem::take(&mut buttons.sending);
        assert_eq!(buttons.settle_guard(previous, Vec::new(), true), Some(2), "revisions count acknowledgments");
        assert!(buttons.admits(&b, 2, 21) && !buttons.admits(&b, 2, 19));
    }
}
