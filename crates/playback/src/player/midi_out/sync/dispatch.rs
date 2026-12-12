//! Dispatching the transport sender's scheduled messages and clock ticks through the caller's
//! send, in order, with the accounting of each outcome ([`Sender::dispatch`]).

use super::{Entry, Message, Outcome, Plan, Port, Sender, Wire};

impl Sender {
    /// Send what is due at `now_ns` through `send`, in order: sticky Stops first, then due messages
    /// and clock ticks by deadline (a tick first at an equal deadline) and scheduling order. The
    /// publication loss is checked before every message. Returns the number of send attempts, not
    /// counting clock ticks sent successfully (a tick that faults its port counts).
    pub fn dispatch(&mut self, now_ns: u64, send: &mut dyn FnMut(&Wire) -> Outcome) -> usize {
        let mut attempts = 0;
        self.readout = now_ns;
        for i in 0..self.ports.len() {
            self.prepare_clock(i, now_ns);
        }
        loop {
            self.check_loss();
            for i in 0..self.ports.len() {
                let Some(p) = self.ports.get_mut(i) else { continue };
                if !(p.sticky_stop && p.active && p.sending_enabled()) {
                    continue;
                }
                let wire = Wire { port: i, generation: p.generation, message: Message::Stop, deadline_ns: now_ns, late: false };
                attempts += 1;
                let draining = p.draining;
                let outcome = send(&wire);
                match outcome {
                    Outcome::Sent => {
                        p.sticky_stop = false;
                        Self::record_sent(p, Message::Stop, false, now_ns);
                    }
                    Outcome::Failed => p.counts.failed += 1,
                }
                if draining {
                    self.relinquish(i, outcome);
                }
            }
            // A port still owing its sticky Stop sends nothing else until the Stop has gone.
            let owing = |port: usize| self.ports.get(port).is_some_and(|p| p.sticky_stop);
            let due = self
                .queue
                .iter()
                .enumerate()
                .filter(|(_, e)| self.message_due(e) <= now_ns && !owing(e.wire.port))
                .min_by_key(|(_, e)| (e.wire.deadline_ns, e.order));
            // Every crossing a run ended by a Stop or a jump still owes goes before the next transport
            // message of its port, whatever that message's deadline ([`Self::owed_tick`]).
            if let Some((_, e)) = due
                && let Some(t) = self.owed_tick(e.wire.port).filter(|t| t.due <= now_ns)
            {
                if self.send_tick(e.wire.port, t, now_ns, send) {
                    attempts += 1;
                }
                continue;
            }
            // A clock tick precedes a transport message of an equal deadline: a run's last tick
            // goes before the jump's Stop; a start sequence's first tick is always a preparation
            // lead after its Start or Continue, and an idle tick never at or before a queued Stop.
            let tick = self.due_tick(now_ns).filter(|(_, t)| due.is_none_or(|(_, e)| t.deadline <= e.wire.deadline_ns));
            if let Some((port, tick)) = tick {
                if self.send_tick(port, tick, now_ns, send) {
                    attempts += 1;
                }
                continue;
            }
            let Some((index, _)) = due else { break };
            let entry = self.queue.remove(index);
            let wire = entry.wire;
            // A stopped SPP of a session reset since it was taken: the fence, read right before the
            // send (the logical cutoff; a store after this read does not recall the send).
            let reset = entry.reset.is_some_and(|generation| generation < self.fence_now());
            let Some(p) = self.ports.get_mut(wire.port) else { continue };
            if reset || wire.generation != p.generation || !p.active || !p.sending_enabled() {
                p.counts.canceled += 1;
                continue;
            }
            // Lateness is counted at dispatch too: a message scheduled in time may still go late.
            let wire = Wire { late: wire.late || now_ns > wire.deadline_ns, ..wire };
            attempts += 1;
            let draining = p.draining;
            let outcome = send(&wire);
            match outcome {
                Outcome::Sent => Self::record_sent(p, wire.message, wire.late, now_ns),
                Outcome::Failed => p.counts.failed += 1,
            }
            if draining {
                // A draining port's queue holds only its owed Stop.
                self.relinquish(wire.port, outcome);
            } else if outcome == Outcome::Failed {
                self.fault_port(wire.port);
            }
        }
        attempts
    }

    /// The earliest deadline scheduled, clock ticks included (0 when a sticky Stop is owed, a loss
    /// is not yet acted on or a port is to join the idle grid), for the worker's wait.
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        let unseen_loss = self.watch.as_ref().is_some_and(|w| w.lost() && w.dropped() != self.loss_seen);
        if unseen_loss || self.ports.iter().any(|p| p.sticky_stop && p.active && p.sending_enabled()) {
            return Some(0);
        }
        [self.queue.iter().map(|e| self.message_due(e)).min(), self.next_tick_deadline()].into_iter().flatten().min()
    }

    /// When a scheduled message may go: its deadline, or later while its port's next tick has an
    /// earlier or equal deadline but is held (the last tick went late): the tick goes first, so a
    /// held tick of a run never follows the Stop that ends it (review round 2, item 5); and never
    /// before a crossing its port still owes from a run a Stop or a jump ended ([`Self::owed_tick`]).
    fn message_due(&self, e: &Entry) -> u64 {
        let deadline = e.wire.deadline_ns;
        if let Some(t) = self.owed_tick(e.wire.port) {
            return deadline.max(t.due);
        }
        match self.next_tick(e.wire.port) {
            Some(t) if t.deadline <= deadline && t.due > deadline => t.due,
            _ => deadline,
        }
    }

    /// The next tick port `port` owes before any transport message (ADR 0066 section 6: transport
    /// bytes are ordered behind owed clocks; ADR 0043 amendment 2026-12-11, point 2): a running
    /// crossing of a run a Stop or a jump ended. Its `due` is the tick's effective send time as
    /// [`Self::next_tick`] computes it (its clamped deadline, in a recovery its mandated deadline),
    /// so the order is by dispatch, never by a computed time that can precede an owed Clock: with the
    /// clamp an owed crossing can be due after the boundary where the record's Stop is due.
    pub(super) fn owed_tick(&self, port: usize) -> Option<super::clock::Tick> {
        if !self.ports.get(port)?.clock.current_ended() {
            return None;
        }
        self.next_tick(port).filter(super::clock::Tick::is_running)
    }

    fn record_sent(p: &mut Port, message: Message, late: bool, now_ns: u64) {
        p.counts.sent += 1;
        p.counts.late += u64::from(late);
        p.last_sent = Some(message);
        match message {
            Message::Start | Message::Continue => {
                p.running = true;
                if p.bar_start.take().is_some() {
                    // A Pattern start's Start: the running clock its device waited with ends here;
                    // the run it starts takes over.
                    p.clock.end_waiting();
                }
                if !matches!(p.plan, Plan::Fault { .. }) {
                    p.plan = Plan::Running;
                }
                // The run this start begins may tick now, never before (its first tick at least the
                // minimum preparation lead after this send).
                p.clock.start_sent(now_ns);
            }
            Message::Stop => p.running = false,
            Message::SongPosition(_) | Message::Clock => {}
        }
    }
}
