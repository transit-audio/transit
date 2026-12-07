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

/// The guard transition as control follows it (ADR 0043 amendment 2026-12-07 (2), item 3, rule 2;
/// installment 1e, where the effective source never changes): each new guard request of the
/// current output worker, when control reads it, is a new **guard revision**; the configuration
/// **in force** is the guard set of the last revision acknowledged while it was the latest (the
/// empty set before any); a transition is **unresolved** from a new revision until the latest
/// revision is acknowledged, whatever the sets contain; an input port is **affected** while its
/// route differs between any two adjacent configurations from the one in force to the latest.
#[derive(Debug, Clone, Default)]
pub(super) struct GuardTransition {
    /// The latest revision read: (output worker instance, request revision).
    read: Option<(u64, u64)>,
    /// The latest revision's guard set.
    requested: Option<Vec<MidiOutPort>>,
    in_force: Vec<MidiOutPort>,
    affected: Vec<PortKey>,
    unresolved: bool,
}

/// The guard transition as the interface reads it, to derive each input's route (item 3, rule 2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardView {
    /// The guard set in force: an input of one of these outputs' devices is `suspended`.
    pub in_force: Vec<MidiOutPort>,
    /// The inputs whose route an unresolved transition moved: `blocked` until it resolves.
    pub affected: Vec<PortKey>,
    pub unresolved: bool,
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
                    && input.attached.as_ref().is_some_and(|(id, _)| *id == event.generation && self.buttons.admits(&input.key, *id, event.raw.seq))
            })
        });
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
        for input in &self.inputs {
            if let Some((id, boundary)) = &input.attached {
                self.buttons.cutoffs.insert(*id, boundary.cutoff());
            }
        }
        self.buttons.profiles = profiles;
        self.buttons.active = true;
        self.sync_buttons();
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
    /// Revisions (ADR 0043 amendment 2026-12-07 (2), item 3, rule 2, installment 1e): a request read
    /// for the first time is a new revision; the inputs whose route it moves (compared with the
    /// previous revision's set) join the affected set, which stays until the latest revision is
    /// acknowledged. A request equal to the guard in force is acknowledged without a cutoff only
    /// while no input is affected; with affected inputs the update is performed and its cutoffs
    /// are taken, so nothing an affected input offered before the acknowledgment is admitted.
    pub(crate) fn settle_sync_guard(&mut self) {
        let status = self.out.sync_status();
        let Some((revision, sending)) = status.guard else { return };
        let key = (status.instance, revision);
        if self.sync_guard == Some(key) {
            return;
        }
        if self.guard_view.read != Some(key) {
            let previous = self.guard_view.requested.take().unwrap_or_else(|| self.guard_view.in_force.clone());
            // Every input port known: enumerated, or open (a suspended device's input may be
            // closed while nothing else wants it).
            let known = self.status.inputs.iter().map(|p| &p.key).chain(self.inputs.iter().map(|i| &i.key));
            for key in known {
                if suspended_by(key, &previous) != suspended_by(key, &sending) && !self.guard_view.affected.contains(key) {
                    self.guard_view.affected.push(key.clone());
                }
            }
            self.guard_view.read = Some(key);
            self.guard_view.requested = Some(sending.clone());
            self.guard_view.unresolved = true;
        }
        let update = if sending == self.buttons.sending && self.guard_view.affected.is_empty() {
            GuardUpdate::Acknowledged { revision: self.buttons.guard_revision, cutoffs: Vec::new() }
        } else {
            self.update_guard(sending.clone())
        };
        let acknowledged = matches!(update, GuardUpdate::Acknowledged { .. });
        // An acknowledgment for a worker that is no longer this side's settles nothing.
        if self.out.sync_guard(status.instance, revision, update) && acknowledged {
            self.sync_guard = Some(key);
            // Acknowledged while it is the latest revision read: in force, the transition resolved.
            self.guard_view.in_force = sending;
            self.guard_view.affected.clear();
            self.guard_view.unresolved = false;
        }
    }

    /// The guard transition for the interface's routes.
    pub(crate) fn guard_view(&self) -> GuardView {
        GuardView { in_force: self.guard_view.in_force.clone(), affected: self.guard_view.affected.clone(), unresolved: self.guard_view.unresolved }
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
        let mut cutoffs = Vec::new();
        for input in &self.inputs {
            if let Some((id, boundary)) = &input.attached {
                let cutoff = boundary.cutoff();
                self.buttons.cutoffs.insert(*id, cutoff);
                cutoffs.push((*id, cutoff));
            }
        }
        let previous = std::mem::replace(&mut self.buttons.sending, sending.clone());
        let wanted = self.wanted_buttons();
        let accepted = wanted == self.buttons.sent || self.worker.set_buttons(wanted.clone()).is_ok();
        if accepted && wanted != self.buttons.sent {
            self.buttons_sent(wanted);
        }
        match self.buttons.settle_guard(previous, sending, accepted) {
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

    /// The worker took `wanted`: the boundaries follow it, and a port it held before is cut off.
    fn buttons_sent(&mut self, wanted: Vec<(u64, bool, Vec<transit_model::MidiSource>)>) {
        for input in &self.inputs {
            if let Some((id, boundary)) = &input.attached {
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
                if self.buttons.sent.iter().any(|(port, _, _)| port == id) {
                    self.buttons.cutoffs.insert(*id, boundary.cutoff());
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

    pub(crate) fn cancel_buttons(&mut self) {
        for input in &self.inputs {
            if let Some((id, boundary)) = &input.attached {
                self.buttons.cutoffs.insert(*id, boundary.cutoff());
            }
        }
    }

    pub(crate) fn take_buttons(&mut self) -> (bool, Vec<ButtonEvent>) {
        let (mut lost, events) = self.worker.take_transport();
        if self.before_boundary() {
            // Offered while no runtime was open (#760): the boundary's cutoffs refuse the rest.
            return (false, Vec::new());
        }
        for input in &self.inputs {
            if let Some((_, boundary)) = &input.attached {
                let input_lost = boundary.take_transport_loss();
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
            if !self.buttons.admits(&input.key, id, raw.seq) {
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
