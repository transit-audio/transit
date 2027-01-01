//! The ingress worker's pump: one pass over the inputs, routing, mapping and monitoring, and its teardown.
use super::*;

impl Pump {
    pub(super) fn tap(&mut self, message: Message) {
        let message = match message {
            Message::NoteOn { key, velocity, .. } => PlayedMidi::Note(PlayedNote { pitch: key, velocity, on: true }),
            Message::NoteOff { key, .. } => PlayedMidi::Note(PlayedNote { pitch: key, velocity: 0, on: false }),
            Message::Control { cc: 120 | 123, .. } => PlayedMidi::Reset,
            Message::Control { cc, value } => PlayedMidi::Control { cc, value },
            _ => return,
        };
        if !self.shared.tap_lost.load(Ordering::Acquire) && self.tap.push((message, std::time::Instant::now())).is_err() {
            self.shared.tap_lost.store(true, Ordering::Release);
        }
    }
}
/// Tests: the states of `Shared::hold_scan` ([`Worker::hold_scan`]).
#[cfg(any(test, feature = "test-hooks"))]
pub(super) const HOLD_OFF: u8 = 0;
#[cfg(any(test, feature = "test-hooks"))]
pub(super) const HOLD_ARMED: u8 = 1;
#[cfg(any(test, feature = "test-hooks"))]
pub(super) const HOLD_HELD: u8 = 2;

impl Pump {
    /// Tests: an armed hold stops this pass here, after the queued updates were taken and before
    /// the transport scan, until it is released (or the worker is stopped).
    #[cfg(any(test, feature = "test-hooks"))]
    fn hold_before_scan(&self) {
        if self.shared.hold_scan.compare_exchange(HOLD_ARMED, HOLD_HELD, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        while self.shared.hold_scan.load(Ordering::Acquire) == HOLD_HELD && !self.shared.stop.load(Ordering::Acquire) {
            std::thread::park_timeout(std::time::Duration::from_millis(1));
        }
    }

    /// One pass; true when it popped at least one event.
    pub(super) fn step(&mut self) -> bool {
        let mut worked = false;
        // Drop only raw ring consumers here, never the native device handles.
        self.inputs.retain(|input| {
            let keep = input.healthy();
            if !keep {
                self.shared.recovered.fetch_add(1, Ordering::Relaxed);
                // A port that went away took its routes with it (#134): a held pedal is gone.
                if input.live || input.routes.iter().any(|(permit, _)| permit.admits()) {
                    self.shared.tap_lost.store(true, Ordering::Release);
                }
            }
            keep
        });
        for _ in 0..sources::PORTS {
            match self.receive.try_recv() {
                Ok(Update::Buttons(mut buttons)) => {
                    // Each input's learned sources are moved in (swapped with what it held, which
                    // goes with the update), never copied: no allocation here.
                    for input in &mut self.inputs {
                        match buttons.iter_mut().find(|(id, _, _)| *id == input.id) {
                            Some((_, _, sources)) => std::mem::swap(&mut input.buttons, sources),
                            None => input.buttons.clear(),
                        }
                    }
                }
                Ok(Update::Input(input)) => {
                    if self.inputs.len() < sources::PORTS && input.healthy() {
                        let mut input = input;
                        // A stream slot no attached input holds (one is free: fewer than PORTS
                        // are attached), so its controller state has a row of its own.
                        let free = (0..sources::PORTS).find(|slot| !self.inputs.iter().any(|i| usize::from(i.stream) == *slot));
                        input.stream = free.and_then(|slot| u16::try_from(slot).ok()).unwrap_or(u16::MAX);
                        if let Some(monitor) = &self.monitor {
                            input.mon.slot = monitor.shared().claim(input.id).map(|slot| (Arc::clone(monitor.shared()), slot));
                            let counters = input.consumer.counters();
                            input.mon.sysex_dropped = counters.sysex_capture_dropped;
                            input.mon.sysex_truncated = counters.sysex_truncated;
                            // Capture starts here, not at the per-step switch below: the port's
                            // routes are acknowledged later in this loop, and whatever is sent
                            // after the acknowledgment must already be captured (E73).
                            if monitor.enabled() {
                                input.mon.set_capture(true, &mut input.consumer);
                            }
                        }
                        self.inputs.push(*input);
                    }
                }
                Ok(Update::Echo(echo)) => self.echo = Some(echo),
                Ok(Update::Monitor(tap)) => {
                    // A replacement monitor (the Player's after a reopen, #760): every input held
                    // across it publishes its rates into the new one's slots.
                    for input in &mut self.inputs {
                        if let Some((shared, slot)) = input.mon.slot.take() {
                            shared.release(slot);
                        }
                        input.mon.slot = tap.shared().claim(input.id).map(|slot| (Arc::clone(tap.shared()), slot));
                    }
                    self.monitor = Some(tap);
                }
                Ok(Update::Maps(maps)) => self.maps = Some(maps),
                Ok(Update::Lane(lane)) => self.lane = Some(*lane),
                Ok(Update::Follow(mut source)) => {
                    if let Some(writer) = self.follow.take().and_then(|mut old| old.withdraw()) {
                        self.follow_writer = Some(writer);
                    }
                    match &mut source {
                        Some(source) => source.lend(self.follow_writer.take()),
                        None => self.follow_display.clear(),
                    }
                    self.follow = source;
                }
                Ok(Update::FollowWriter(writer)) => {
                    // Another callback slot. The follower here gives the old one's writer up (that
                    // slot has no source now) and is not lent the new one: it feeds the display until
                    // the follower behind this update replaces it.
                    if let Some(old) = self.follow.as_deref_mut() {
                        drop(old.withdraw());
                    }
                    self.follow_writer = writer;
                }
                Ok(Update::Resume { token, cutoffs }) => {
                    for input in &mut self.inputs {
                        if let Some((_, cutoff)) = cutoffs.iter().find(|(id, _)| *id == input.id) {
                            input.mon.map_next = input.mon.map_next.max(*cutoff);
                            input.mon.capture.next = input.mon.capture.next.max(*cutoff);
                        }
                        input.mon.held.fill(0);
                        input.mon.captured = [0; 32];
                    }
                    self.resumed = self.resumed.max(token);
                    #[cfg(test)]
                    self.shared.resumed.fetch_max(token, Ordering::AcqRel);
                }
                Ok(Update::Routes { id, routes, applied }) => {
                    if let Some(input) = self.inputs.iter_mut().find(|input| input.id == id) {
                        for (old, old_route) in &input.routes {
                            match routes.iter().find(|(new, _)| old.token() == new.token()) {
                                None => {
                                    // Revoked (removal, disarm, monitor off): whatever it held is
                                    // gone, so step entry resets (#134).
                                    // Main invalidates the old permit before it sends the update (a new
                                    // token, then this), so `admits()` is already false here: the
                                    // edge is whether the port was live at the last pass.
                                    if input.live || old.admits() {
                                        self.shared.tap_lost.store(true, Ordering::Release);
                                    }
                                    old.invalidate();
                                }
                                // A channel filter change can strand a held pedal the same way.
                                Some((_, new_route)) if new_route.channels != old_route.channels => {
                                    self.shared.tap_lost.store(true, Ordering::Release);
                                }
                                Some(_) => {}
                            }
                        }
                        // A muted port (#99) admits nothing until Main clears the flag; routes
                        // sent after that start a fresh count.
                        if input.guard.muted() {
                            for (permit, _) in &routes {
                                if input.live || permit.admits() {
                                    self.shared.tap_lost.store(true, Ordering::Release);
                                }
                                permit.invalidate();
                            }
                        } else if input.guard.storm.tripped() {
                            input.guard.reset();
                        }
                        input.routes = routes;
                        // The acknowledgment stands for a port the monitor captures from, also when
                        // the monitor was switched on after the port was attached (E73).
                        if self.monitor.as_ref().is_some_and(Tap::enabled) && !input.mon.capturing {
                            input.mon.set_capture(true, &mut input.consumer);
                        }
                        applied.store(true, Ordering::Release);
                        #[cfg(test)]
                        if let Some(hook) = &mut self.after_routes_applied {
                            hook();
                        }
                    } else {
                        for (permit, _) in routes {
                            permit.invalidate();
                        }
                    }
                }
                Err(_) => break,
            }
        }
        // Every other way a route stops admitting (a storm mute, Main closing a port or
        // invalidating its permits, a disarm) is seen here as the edge from admitting to not, so
        // one check covers them all (#134). Controls the route held are never released by it.
        for input in &mut self.inputs {
            let now = input.routes.iter().any(|(permit, _)| permit.admits());
            if input.live && !now {
                self.shared.tap_lost.store(true, Ordering::Release);
            }
            input.live = now;
        }
        for _ in 0..action_lane::NOTE_CAPACITY {
            let Some(receipt) = self.lane.as_mut().and_then(action_lane::Control::reclaim) else { break };
            let accepted = receipt.outcome == Outcome::Applied
                && matches!(
                    receipt.handler_result,
                    Some(ActionResult::MidiBuffered)
                        | Some(ActionResult::MidiBufferedApproximate)
                        | Some(ActionResult::Event(
                            EventOutcome::Queued
                                | EventOutcome::QueuedLate { .. }
                                | EventOutcome::ReleaseAdvanced { .. }
                                | EventOutcome::Coalesced
                                | EventOutcome::Unmatched
                        ))
                );
            if accepted && receipt.handler_result == Some(ActionResult::MidiBufferedApproximate) {
                self.shared.approximate.fetch_add(1, Ordering::Relaxed);
            }
            if !accepted {
                self.shared.refused.fetch_add(1, Ordering::Relaxed);
                if receipt.payload.raw.is_release() {
                    for (permit, _) in self.inputs.iter().flat_map(|input| &input.routes) {
                        let token = permit.token();
                        if token.port() == receipt.payload.source.port
                            && token.generation() == receipt.payload.source.generation
                            && permit.admits_sequence(receipt.payload.raw.seq)
                            && !matches!(receipt.outcome, Outcome::Stopped | Outcome::NotesReleased)
                        {
                            permit.invalidate();
                            // Main rebuilds the route and may cancel what follows (#74): step
                            // entry gets a Reset rather than waiting on a pedal-up.
                            self.shared.tap_lost.store(true, Ordering::Release);
                        }
                    }
                }
            }
        }
        // Zero cost while the monitor is off: the only per-step work is one flag compare per input,
        // and the callback's SysEx capture is switched off with it.
        let on = self.monitor.as_ref().is_some_and(Tap::enabled);
        for input in &mut self.inputs {
            if input.mon.capturing != on {
                input.mon.set_capture(on, &mut input.consumer);
            }
        }
        if let Some(tap) = self.monitor.as_mut().filter(|tap| tap.enabled()) {
            for input in &mut self.inputs {
                input.mon.watch(tap, input.id, &mut input.consumer);
            }
        }
        // The clock follower of every input (ADR 0043 amendment 2026-12-10 (2), item 1.3). A Clock
        // sends nothing to the audio thread, so it does not count as work that needs the linger.
        // The followed source (clock follow slice 1): its port's horizon is read before either of
        // its lanes is (the ordering rule of `follow_source`).
        if let Some(follow) = self.follow.as_deref_mut()
            && let Some(input) = self.inputs.iter().find(|i| i.id == follow.config.input)
        {
            follow.begin(input.consumer.horizon());
        }
        for input in &mut self.inputs {
            let source = self.follow.as_deref_mut().filter(|f| f.config.input == input.id);
            input.mon.follow_clock(input.id, &mut input.consumer, source);
        }
        // MIDI Learn (ADR 0028): zero cost without mappings or an armed learn (two loads and a
        // flag). Otherwise every open port is read without popping, so a controller no track
        // listens to still maps, and each message is seen once (`map_next`). A port with an
        // admitting route is matched where it is popped instead, so nothing arriving between this
        // pass and the pop is missed and a consumed message never reaches the route.
        // A mapping sees only what arrived at or after its input's cutoff when it was first queued
        // (`midi_map::Entry::from_seq`, #760), on every input, however the matcher was on or off
        // before: a backlog from before a mapping existed never drives it, and a message after it
        // always can. Learn candidates come from the transport scan above (#160).
        // An audio device handover (#760) suspends matching, learning and capture until its
        // boundary; what the worker published before it took the suspension up is in the ring now.
        #[cfg(any(test, feature = "test-hooks"))]
        self.hold_before_scan();
        let suspend = self.shared.suspend.load(Ordering::Acquire);
        let suspended = suspend > self.resumed;
        if suspended {
            self.shared.suspend_seen.store(suspend, Ordering::Release);
        }
        let learning = self.shared.learn.load(Ordering::Acquire);
        for input in &mut self.inputs {
            let Input { id, consumer, mon, boundary, .. } = input;
            let mut source = self.follow.as_deref_mut().filter(|f| f.config.input == *id);
            consumer.scan_transport(|raw, independent| {
                // The followed source sees every transport-lane copy of its port, in the scan.
                if independent && let Some(source) = source.as_deref_mut() {
                    source.transport(&raw);
                }
                let short = InputEvent {
                    bytes: [raw.bytes[0], raw.bytes[1], raw.bytes[2]],
                    len: raw.len,
                    seq: raw.seq,
                    host_arrival_ns: raw.host_arrival_ns,
                    backend_time_us: 0,
                };
                // Suspended (#760) with Learn not armed, nothing will capture this message once the
                // worker resumes (the resume clears what Learn held), so its transport copy is
                // forwarded now, as it would be then, and marked seen: control admits it only
                // when it follows the boundary.
                let forward = suspended && !learning && raw.seq >= mon.capture.next;
                let captured = if suspended {
                    if forward {
                        mon.capture.next = raw.seq.saturating_add(1);
                    }
                    None
                } else if raw.seq >= mon.capture.next {
                    mon.capture.next = raw.seq.saturating_add(1);
                    let captured = transport::capture(mon, *id, short, &mut self.map_out, &self.shared);
                    if let Some(consume) = captured
                        && !mon.capture.remember(raw.seq, consume)
                    {
                        self.transport_out.fail();
                    }
                    captured
                } else {
                    mon.capture.disposition(raw.seq)
                };
                // Suspended (#760) with Learn armed, a transport copy is not forwarded: what
                // follows the boundary is captured (Learn) or not once the worker resumes, from the
                // musical copy it keeps; what precedes it has no effect either way.
                if independent && (!suspended || forward) && raw.bytes[0] != 0xf8 && captured.is_none() && boundary.transport_enabled() {
                    self.transport_out.push(*id, raw);
                    worked = true;
                }
            });
        }
        if let Some(follow) = self.follow.as_deref_mut() {
            follow.apply(&mut self.follow_display);
        }
        let pass_on = !suspended
            && (learning
                || self.maps.as_deref().is_some_and(|maps| !maps.is_empty())
                || self.inputs.iter().any(|i| !i.buttons.is_empty() || i.mon.capture.pending() || i.mon.captured.iter().any(|bits| *bits != 0)));
        if pass_on {
            for input in &mut self.inputs {
                if input.routes.iter().any(|(permit, _)| permit.admits()) {
                    continue;
                }
                map_pass(input, self.maps.as_deref(), &mut self.map_out, &self.shared);
            }
        }
        // A fixed amount of work even under continuous MIDI traffic. Round-robin
        // across ports prevents one input backlog from starving another release.
        for _ in 0..BATCH {
            if self.inputs.is_empty() {
                break;
            }
            self.cursor %= self.inputs.len();
            let Some(input) = self.inputs.get_mut(self.cursor) else { break };
            self.cursor += 1;
            if !input.healthy() {
                for (permit, _) in &input.routes {
                    permit.invalidate();
                }
                continue;
            }
            // An input can attach before its initial routing update arrives.
            // Preserve that backlog; each new route's raw cutoff rejects older
            // offers once the worker applies it. Admission is not application.
            if !input.routes.iter().any(|(permit, _)| permit.admits()) {
                // The MIDI Monitor still sees what this port receives, without taking it from the
                // ring (a route attached later keeps its backlog); a ring more than half full of
                // events already shown is trimmed so the port keeps accepting.
                let watched = true;
                if let Some(tap) = self.monitor.as_mut().filter(|tap| tap.enabled()) {
                    let Input { id, consumer, mon, .. } = input;
                    consumer.for_each_pending(|raw| mon.tap(tap, *id, raw));
                }
                // MIDI Learn has seen everything pending too (above), so the trim loses nothing.
                if watched && input.consumer.len() > MONITOR_TRIM {
                    let mut seen: usize = 0;
                    input.consumer.for_each_pending(|raw| {
                        if raw.seq < input.mon.capture.next {
                            seen += 1;
                        }
                    });
                    input.consumer.discard(seen.saturating_sub(MONITOR_TRIM / 2));
                }
                continue;
            }
            if input.consumer.peek().is_some_and(|raw| raw.seq >= input.mon.capture.next) {
                continue;
            }
            let Some(raw) = input.consumer.pop() else { continue };
            worked = true;
            if let Some(tap) = &mut self.monitor {
                input.mon.tap(tap, input.id, &raw);
            }
            #[cfg(test)]
            let detect = !self.shared.storm_off.load(Ordering::Relaxed);
            #[cfg(not(test))]
            let detect = true;
            // Only a port with an echo route can loop, so only those are watched.
            let echoing = input.routes.iter().any(|(permit, route)| route.echo && permit.admits());
            if detect && echoing && input.guard.note(raw.host_arrival_ns, raw.bytes, raw.len) {
                // A feedback storm (#99): the port stops admitting now. Main sees its routes
                // revoked, which releases what they hold (the instrument's notes, and the echo's
                // on the output port), and keeps them off until the user re-enables the port.
                input.guard.muted.store(true, Ordering::Release);
                for (permit, _) in &input.routes {
                    permit.invalidate();
                }
                self.shared.storms.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let age = input.consumer.age_ns(&raw);
            self.shared.latency_last_ns.store(age, Ordering::Relaxed);
            self.shared.latency_max_ns.fetch_max(age, Ordering::Relaxed);
            self.shared.offered.fetch_add(1, Ordering::Relaxed);
            let Some((channel, message)) = decode(raw) else {
                self.shared.filtered.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            // MIDI Learn: match here, so a message is matched exactly once and a mapped one
            // (without pass-through) never reaches the routes.
            let mut consumed = false;
            if pass_on {
                if raw.seq >= input.mon.map_next {
                    input.mon.map_next = raw.seq.saturating_add(1);
                    if let Some(consume) = input.mon.capture.consume(raw.seq) {
                        consumed = consume || transport::mapped(&input.buttons, &raw);
                    } else if transport::mapped(&input.buttons, &raw) {
                        consumed = true;
                    } else {
                        consumed = match_one(input.id, channel, message, raw.seq, self.maps.as_deref(), &mut self.map_out, &self.shared);
                    }
                } else if let Some(maps) = self.maps.as_deref() {
                    consumed = transport::mapped(&input.buttons, &raw) || midi_map::consumes(maps, input.id, channel, message, raw.seq);
                } else {
                    consumed = transport::mapped(&input.buttons, &raw);
                }
            }
            if consume_notes(&mut input.mon, channel, message, consumed) {
                self.shared.filtered.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let mut tapped = false;
            let mut reset_step = false;
            for (permit, route) in &input.routes {
                // The echo route generation is read before the route check: a revocation after
                // it leaves this event older than the release, so the output thread drops it.
                let generation = self.echo.as_ref().map_or(0, super::midi_out::Producer::echo_generation);
                if !permit.admits_sequence(raw.seq) {
                    self.shared.cancelled.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                if route.channels & (1 << channel) == 0 {
                    self.shared.filtered.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                // Step entry (#74) is control-rate and must see every message a route admits, even
                // one the lane then sheds: a pedal-up shed after its pedal-down got through would
                // leave the step editor holding the pedal.
                tapped = true;
                #[cfg(test)]
                if let Some(hook) = &mut self.between_check_and_push {
                    hook();
                }
                // Channel-mode messages (CC 120 to 127: All Sound Off, Reset All Controllers, Local
                // Control, All Notes Off, Omni and Mono/Poly) are never echoed (#99): sent back to a
                // device that merges its In to its Out, they returned and went out again forever.
                if route.echo
                    && !channel_mode(message)
                    && let Some(echo) = &mut self.echo
                {
                    let pushed = echo.push(super::midi_out::OutEvent {
                        kind: super::midi_out::Kind::Message,
                        track: route.target.0.0,
                        at_ns: raw.host_arrival_ns,
                        bytes: raw.bytes,
                        len: raw.len,
                        delay_ns: generation,
                    });
                    if pushed && route.self_echo {
                        input.guard.echoed(raw.host_arrival_ns, raw.bytes, raw.len);
                    }
                }
                let release = raw.is_release();
                let credits = self.lane.as_ref().map_or(0, action_lane::Control::note_credits);
                if credits == 0 || (!release && credits <= RELEASE_RESERVE) {
                    self.shared.shed.fetch_add(1, Ordering::Relaxed);
                    if release {
                        permit.invalidate();
                        reset_step = true;
                    }
                    continue;
                }
                let token = permit.token();
                let packet = Packet {
                    engine: route.engine,
                    target: route.target,
                    source: Source { port: token.port(), channel, generation: token.generation() },
                    message,
                    raw,
                    stream: crate::live_controllers::Stream { slot: input.stream, id: input.id },
                    lookahead: route.lookahead,
                    deliver: route.deliver,
                };
                if self.lane.as_mut().is_some_and(|lane| lane.send_note(packet, if release { NoteKind::Off } else { NoteKind::On }).is_ok()) {
                    self.shared.admitted.fetch_add(1, Ordering::Relaxed);
                } else {
                    self.shared.shed.fetch_add(1, Ordering::Relaxed);
                    permit.invalidate();
                    reset_step |= release;
                }
            }
            if tapped {
                self.tap(message);
            }
            // A shed release revokes the route: Main rebuilds it and cancels what the old one
            // still held, so a pedal-up behind it may never reach the tap (#74). Step entry gets
            // a Reset instead (the tap's loss path), after the message above.
            if reset_step {
                self.shared.tap_lost.store(true, Ordering::Release);
            }
        }
        worked
    }
}
impl Drop for Pump {
    fn drop(&mut self) {
        self.shared.finished.store(true, Ordering::Release);
        // Close admission for every input before reclaiming any worker storage.
        for (permit, _) in self.inputs.iter().flat_map(|input| &input.routes) {
            permit.invalidate();
        }
        for _ in 0..sources::PORTS {
            match self.receive.try_recv() {
                Ok(Update::Input(input)) => drop(input),
                Ok(Update::Echo(echo)) => drop(echo),
                Ok(Update::Monitor(tap)) => drop(tap),
                Ok(Update::Maps(maps)) => drop(maps),
                Ok(Update::Buttons(buttons)) => drop(buttons),
                Ok(Update::Lane(lane)) => drop(lane),
                Ok(Update::Follow(source)) => drop(source),
                Ok(Update::FollowWriter(writer)) => drop(writer),
                Ok(Update::Resume { .. }) => {}
                Ok(Update::Routes { routes, .. }) => {
                    for (permit, _) in routes {
                        permit.invalidate();
                    }
                }
                Err(_) => break,
            }
        }
    }
}

/// CC 120 to 127, the channel-mode messages.
fn channel_mode(message: Message) -> bool {
    matches!(message, Message::Control { cc: 120..=127, .. })
}

/// One input's pending messages for the MIDI Learn matcher: the armed learn takes the next
/// candidate (once), everything else is matched against the snapshot.
fn map_pass(input: &mut Input, maps: Option<&Snapshot>, out: &mut rtrb::Producer<MapEvent>, shared: &Shared) {
    let Input { id, consumer, mon, buttons, .. } = input;
    let id = *id;
    consumer.for_each_pending(|raw| {
        if raw.seq < mon.map_next || raw.seq >= mon.capture.next {
            return;
        }
        mon.map_next = raw.seq.saturating_add(1);
        let Some((channel, message)) = decode(*raw) else { return };
        if mon.capture.consume(raw.seq).is_none() && !transport::mapped(buttons, raw) {
            match_one(id, channel, message, raw.seq, maps, out, shared);
        }
    });
}

/// One message (input sequence number `seq`) against the snapshot: only mappings that existed when
/// it arrived see it. Returns whether a mapping consumes it.
fn match_one(id: u64, channel: u8, message: Message, seq: u64, maps: Option<&Snapshot>, out: &mut rtrb::Producer<MapEvent>, shared: &Shared) -> bool {
    let mut push = |event: MapEvent| {
        let sent = out.push(event).is_ok();
        if sent {
            shared.map_pushed.fetch_add(1, Ordering::Relaxed);
        } else {
            shared.map_dropped.fetch_add(1, Ordering::Relaxed);
        }
        sent
    };
    maps.is_some_and(|maps| midi_map::handle(maps, id, channel, message, seq, &mut push))
}

/// Pairs note-offs with consumed note-ons: a note-on is consumed when `mapped`, and its note-off is
/// consumed exactly then, whatever the mappings are by then. Returns whether to consume `message`.
fn consume_notes(mon: &mut Mon, channel: u8, message: Message, mapped: bool) -> bool {
    let (key, on) = match message {
        Message::NoteOn { key, .. } => (key, true),
        Message::NoteOff { key, .. } => (key, false),
        _ => return mapped,
    };
    let word = usize::from(channel & 15);
    let bit = 1u128 << (key & 127);
    let was = mon.held[word] & bit != 0;
    if on && mapped {
        mon.held[word] |= bit;
    } else {
        mon.held[word] &= !bit;
    }
    if on { mapped } else { was }
}

pub(super) fn decode(raw: InputEvent) -> Option<(u8, Message)> {
    let status = raw.bytes[0];
    if !(0x80..0xf0).contains(&status) || raw.len != if status & 0xe0 == 0xc0 { 2 } else { 3 } {
        return None;
    }
    if raw.message().iter().skip(1).any(|byte| *byte > 127) {
        return None;
    }
    let (a, b) = (raw.bytes[1], raw.bytes[2]);
    let message = match status & 0xf0 {
        0x80 => Message::NoteOff { key: a, velocity: b, id: NoteId::NONE },
        0x90 if b == 0 => Message::NoteOff { key: a, velocity: 0, id: NoteId::NONE },
        0x90 => Message::NoteOn { key: a, velocity: b, id: NoteId::NONE },
        0xa0 => Message::PolyPressure { key: a, value: b, id: NoteId::NONE },
        0xb0 => Message::Control { cc: a, value: b },
        0xc0 => Message::Program { program: a },
        0xd0 => Message::ChannelPressure { value: a },
        0xe0 => Message::PitchBend { value: u16::from(a) | (u16::from(b) << 7) },
        _ => return None,
    };
    Some((status & 0x0f, message))
}
