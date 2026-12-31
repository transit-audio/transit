//! The output thread's worker: its loop and wait, control, ports, the rings' drain, scheduling, sending and releases.
use super::*;

fn origin_index(origin: Origin) -> usize {
    match origin {
        Origin::Playback => 0,
        Origin::Echo => 1,
    }
}

fn label(port: &MidiOutPort) -> String {
    if port.ordinal == 0 { port.name.clone() } else { format!("{} #{}", port.name, u64::from(port.ordinal) + 1) }
}

/// A controller coming back to rest: pitch bend at center, mod wheel (CC 1), channel pressure or
/// poly pressure at 0. A silenced track may send these, as it may a pedal-up, so a device is not left
/// bent or modulated by what was played before the track went silent.
pub(super) fn returns_to_rest(message: &[u8]) -> bool {
    match *message {
        [status, 0, 64] if status & 0xF0 == 0xE0 => true,
        [status, 1, 0] if status & 0xF0 == 0xB0 => true,
        [status, _, 0] if status & 0xF0 == 0xA0 => true,
        [status, 0] if status & 0xF0 == 0xD0 => true,
        _ => false,
    }
}

/// Whether `track` sends live input `message`, its channel as it came, with its live `route` on or off:
/// the rule [`Worker::echoes`] answers by, and [`Worker::end_echo`] for a route that just ended.
pub(super) fn sends_live(track: &Track, route: bool, message: &[u8]) -> bool {
    let d = &track.destination;
    let [status, key, ..] = *message else { return route && (!d.silent || returns_to_rest(message)) };
    let channel = usize::from(d.channel.resolve(status & 0x0F) & 0x0F);
    let held = &track.held;
    let echo = origin_index(Origin::Echo);
    // While the route is on, the key-up of a key that was not sent (pressed in a silence) is not
    // either: it would end the note of its pitch that a clip plays. Nor does a pedal pressed in the
    // silence lift the clip's. A late echo for a track no longer armed or monitored may only end
    // things; live input on a track the mix silences may also bring a controller back to rest.
    match (status & 0xF0, key) {
        (0x80 | 0x90, _) if route && transit_midi_io::is_release(message) => {
            held.notes[echo].get(channel).and_then(|c| c.get(usize::from(key & 0x7F))).is_some_and(|&n| n > 0)
        }
        (0xB0, _) if route && d.silent && pedal(message).is_some() => {
            transit_midi_io::is_release(message) && held.holds_pedal(echo, message, channel)
        }
        _ => transit_midi_io::is_release(message) || (route && (!d.silent || returns_to_rest(message))),
    }
}

impl Worker {
    pub(super) fn new(
        io: MidiIo,
        origin: HostOrigin,
        receive: Receiver<Control>,
        playback: rtrb::Consumer<OutEvent>,
        echo: rtrb::Consumer<OutEvent>,
        counters: Arc<Counters>,
        shared: Arc<Shared>,
    ) -> Self {
        let reset_fence = Arc::clone(&shared.reset_fence);
        Self {
            io,
            origin,
            receive,
            playback,
            echo,
            counters,
            shared,
            watcher: None,
            last_poll: None,
            ports: Vec::new(),
            tracks: Vec::new(),
            pending: Vec::with_capacity(PENDING),
            owed: Vec::new(),
            waiting: Vec::new(),
            banks: Vec::new(),
            refused: Vec::new(),
            seq: 0,
            requested: None,
            plan: None,
            left: 0,
            error: None,
            dirty: true,
            releases: Vec::with_capacity(MAX_DESTINATIONS),
            track_releases: Vec::with_capacity(MAX_DESTINATIONS),
            monitor: None,
            #[cfg(any(test, feature = "test-hooks"))]
            clock: None,
            sync: sync_host::SyncHost::new(reset_fence),
            rates: Vec::new(),
            withheld_on: Vec::with_capacity(2 * MAX_DESTINATIONS),
            run: 0,
            stopped: true,
        }
    }

    pub(super) fn now(&self) -> u64 {
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(clock) = &self.clock {
            return clock.now_ns();
        }
        self.origin.now_ns().unwrap_or(0)
    }

    pub(super) fn run(&mut self) {
        while !self.shared.stop.load(Ordering::Acquire) {
            #[cfg(any(test, feature = "test-hooks"))]
            if self.shared.stall.load(Ordering::Acquire) {
                self.shared.stalled.store(true, Ordering::Release);
                while self.shared.stall.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                self.shared.stalled.store(false, Ordering::Release);
            }
            #[cfg(any(test, feature = "test-hooks"))]
            let asked = self.clock.as_ref().map(stepped::MidiClock::begin);
            self.control();
            self.drain();
            self.sync_drain();
            if self.last_poll.is_none_or(|last| last.elapsed() >= PORT_POLL) {
                self.last_poll = Some(Instant::now());
                self.poll_ports();
            }
            self.check_lost();
            // Equal-deadline sync precedes new note-ons (ADR 0043 section 5).
            self.sync_dispatch();
            self.send_due();
            if self.dirty {
                self.publish();
            }
            #[cfg(any(test, feature = "test-hooks"))]
            if let (Some(clock), Some(asked)) = (&self.clock, asked) {
                clock.end(asked, self.next_due());
            }
            self.wait();
        }
        // Exit (application quit, device reopen): what is still due now goes out, then every
        // held note and pedal is released on every open port, and every sync receiver that may
        // run gets its Stop.
        self.control();
        self.drain();
        self.sync_release();
        self.pending.clear();
        self.forget_openings();
        self.release_all(true);
        self.publish();
    }

    /// The next instant something is to be sent, or decided.
    pub(super) fn next_due(&self) -> Option<u64> {
        [self.pending.first().map(|p| p.deadline), self.sync_next(), self.opening_due()].into_iter().flatten().min()
    }

    fn wait(&self) {
        #[cfg(any(test, feature = "test-hooks"))]
        if let Some(clock) = &self.clock {
            clock.wait();
            return;
        }
        let Some(next) = self.next_due() else {
            if self.tracks.is_empty() && !self.sync_live() {
                // No external destination: nothing on the rings needs sending. Wake for the port
                // poll (the picker's list), or when Main configures, panics or stops.
                std::thread::park_timeout(PORT_POLL);
            } else {
                // `sleep` uses a high-resolution timer on Windows; a park timeout rounds to the
                // system timer tick, which can be 15.6 ms.
                std::thread::sleep(Duration::from_millis(1));
            }
            return;
        };
        let now = self.now();
        let wait = next.saturating_sub(now);
        if wait > SPIN_NS {
            // The rings are polled at least every millisecond, which bounds echo latency.
            std::thread::sleep(Duration::from_nanos((wait - SPIN_NS).min(1_000_000)));
        } else if wait > 0 {
            std::thread::yield_now();
        }
    }

    fn control(&mut self) {
        loop {
            match self.receive.try_recv() {
                Ok(Control::Destinations(destinations)) => self.request(destinations),
                Ok(Control::Panic) => self.panic_now(),
                Ok(Control::ReleaseEcho { track, generation }) => self.release_echo(track.0, generation),
                Ok(Control::ReleaseTrack(track)) => self.release_track_now(track.0),
                Ok(Control::SyncOutputs(outputs, absent)) => self.sync_outputs(outputs, absent),
                Ok(Control::WireRates(rates)) => {
                    self.rates = rates;
                    for i in 0..self.ports.len() {
                        let rate = self.ports.get(i).map(|p| self.rate_of(&p.key));
                        if let (Some(p), Some(rate)) = (self.ports.get_mut(i), rate) {
                            p.rate = rate;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.shared.stop.store(true, Ordering::Release);
                    break;
                }
            }
        }
        // The sender's retained control, after the outputs it may refer to.
        self.sync_mail();
        // What Main could not queue while this thread was away.
        if self.shared.panic_pending.swap(false, Ordering::AcqRel) {
            self.panic_now();
        }
        if self.shared.releases_pending.swap(false, Ordering::AcqRel) {
            {
                let mut shared = self.shared.releases.lock().unwrap_or_else(PoisonError::into_inner);
                std::mem::swap(&mut *shared, &mut self.releases);
            }
            let mut releases = std::mem::take(&mut self.releases);
            for &(track, generation) in &releases {
                self.release_echo(track, generation);
            }
            releases.clear();
            self.releases = releases;
        }
        if self.shared.track_releases_pending.swap(false, Ordering::AcqRel) {
            {
                let mut shared = self.shared.track_releases.lock().unwrap_or_else(PoisonError::into_inner);
                std::mem::swap(&mut *shared, &mut self.track_releases);
            }
            let mut releases = std::mem::take(&mut self.track_releases);
            for &track in &releases {
                self.release_track_now(track);
            }
            releases.clear();
            self.track_releases = releases;
        }
    }

    /// What the ring already holds is scheduled first, so a note-on pushed before the release
    /// cannot go out after it; then `track`'s scheduled playback is dropped and its notes end.
    fn release_track_now(&mut self, track: u64) {
        self.drain();
        self.pending.retain(|p| !(p.origin == Origin::Playback && p.event.track == track && p.event.kind.for_track()));
        self.end_opening(track, u64::MAX);
        self.waiting.retain(|w| !w.is_of(track));
        if let Some(i) = self.tracks.iter().position(|t| t.key == track)
            && let Some(mut t) = self.take_track(i)
        {
            self.release_track(&mut t, None, true);
            t.last = 0;
            t.hold = 0;
            self.put_track(i, t);
        }
    }

    pub(super) fn panic_now(&mut self) {
        self.pending.retain(|p| p.origin == Origin::Echo);
        self.forget_openings();
        self.release_all(true);
        self.forget_left();
        self.tracks.iter_mut().for_each(|t| (t.last, t.hold) = (0, 0));
    }

    /// An echo route of `track` was revoked: what it already pushed goes out first, so its
    /// note-on cannot follow the release; then its notes and pedals end, and echo events stamped
    /// with an older generation (checked against the route before the revocation, pushed after
    /// it) are dropped from now on.
    pub(super) fn release_echo(&mut self, track: u64, generation: u64) {
        self.drain();
        self.send_due();
        if let Some(i) = self.tracks.iter().position(|t| t.key == track)
            && let Some(mut t) = self.take_track(i)
        {
            self.end_echo(&t);
            t.echo_floor = t.echo_floor.max(generation);
            self.release_track(&mut t, Some(Origin::Echo), false);
            self.put_track(i, t);
        }
    }

    pub(super) fn set_destinations(&mut self, destinations: Vec<Destination>) {
        // A track whose port or channel changes (or that goes internal) first releases what it
        // holds on the old destination; an offset change alone keeps its notes.
        let mut kept: Vec<Track> = Vec::with_capacity(destinations.len());
        let old = std::mem::take(&mut self.tracks);
        for mut track in old {
            match destinations.iter().find(|d| d.track == track.destination.track) {
                Some(d) if d.port == track.destination.port && d.channel == track.destination.channel => {
                    track.destination.silent = d.silent;
                    if track.destination.echo && !d.echo {
                        // Disarmed or unmonitored: the key-up will not be echoed.
                        self.end_echo(&track);
                        self.release_track(&mut track, Some(Origin::Echo), false);
                    }
                    track.destination = d.clone();
                    kept.push(track);
                }
                _ => {
                    let waited = self.drop_opening(track.destination.track.0, u64::MAX);
                    (0..waited).for_each(|_| self.withhold_on(track.destination.track.0, track.port, WithheldWhy::Restoring));
                    self.waiting.retain(|w| !w.is_of(track.key));
                    self.release_track(&mut track, None, true);
                    self.pending.retain(|p| p.event.track != track.destination.track.0 || !p.event.kind.for_track());
                    track.last = 0;
                    track.hold = 0;
                }
            }
        }
        for d in destinations {
            if kept.iter().any(|t| t.destination.track == d.track) {
                continue;
            }
            kept.push(self.track_at(d));
        }
        self.tracks = kept;
        self.settle_ports();
    }

    /// The table changed: ports nothing uses are closed, used ones opened.
    pub(super) fn settle_ports(&mut self) {
        // Close ports no destination and no sync output uses any more.
        let used: Vec<bool> = (0..self.ports.len()).map(|i| self.port_used(i)).collect();
        for (i, port) in self.ports.iter_mut().enumerate() {
            if !used.get(i).copied().unwrap_or(false) {
                port.handle = None;
                port.used = 0;
                port.state = DestinationState::Pending;
            }
        }
        self.open_missing(true);
        self.dirty = true;
    }

    /// A track's destination or a sync output uses the port: it is kept open.
    fn port_used(&self, port: usize) -> bool {
        self.tracks.iter().any(|t| t.port == port) || self.sync.uses(port)
    }

    pub(super) fn port_index(&mut self, port: &MidiOutPort) -> usize {
        let backend = self.io.backend();
        let key = PortKey { backend, name: port.name.clone(), ordinal: port.ordinal, id: port.id.clone() };
        let foreign = port.backend != backend.as_str();
        if let Some(i) = self.ports.iter().position(|p| p.key == key && p.foreign == foreign) {
            return i;
        }
        // A port of another backend (a session from another OS) is kept and stays missing.
        let state = if foreign { DestinationState::Missing } else { DestinationState::Pending };
        let rate = self.rate_of(&key);
        let sent = transit_mix::SentState::new();
        self.ports.push(Port {
            key,
            label: label(port),
            handle: None,
            state,
            used: 0,
            foreign,
            sent,
            rate,
            wire_free: 0,
            ready: [0; 16],
            down: [0; PEDALS.len()],
        });
        self.ports.len() - 1
    }

    /// The wire rate control named for the port `key` ([`Control::WireRates`]); DIN when none.
    fn rate_of(&self, key: &PortKey) -> WireRate {
        self.rates.iter().find(|(p, _)| p.name == key.name && p.ordinal == key.ordinal && p.id == key.id).map_or(WireRate::Din, |r| r.1)
    }

    /// Opens every used port without a handle. With `retry_failed` false, a port that failed to
    /// open is not retried (it waits for a hot-plug change).
    pub(super) fn open_missing(&mut self, retry_failed: bool) {
        for i in 0..self.ports.len() {
            if !self.port_used(i) {
                continue;
            }
            let Some(port) = self.ports.get_mut(i) else { continue };
            if port.handle.is_some() || port.foreign {
                continue;
            }
            if matches!(port.state, DestinationState::Failed(_)) && !retry_failed {
                continue;
            }
            match self.io.open_output(&port.key) {
                Ok(mut handle) => {
                    // A device that comes back (or a port opened for the first time) starts clean. The
                    // pedals go up first: a synth holds its notes through All Notes Off while one is down.
                    for channel in 0..16u8 {
                        let used = port.used & (1 << channel) != 0;
                        for (number, down) in PEDALS.into_iter().zip(&mut port.down) {
                            let was = *down & (1 << channel) != 0;
                            if (was || (used && number == 64)) && handle.send(&[0xB0 | channel, number, 0]).is_ok() {
                                *down &= !(1 << channel);
                            }
                        }
                        if used {
                            let _ = handle.send(&[0xB0 | channel, 123, 0]);
                        }
                    }
                    port.handle = Some(handle);
                    port.state = DestinationState::Connected;
                    // What the device held before is unknown now (its reset above is not recorded).
                    port.sent.clear();
                    port.ready = [0; 16];
                }
                Err(transit_midi_io::MidiIoError::PortNotFound(_)) => port.state = DestinationState::Missing,
                Err(error) => port.state = DestinationState::Failed(error.to_string()),
            }
            self.dirty = true;
        }
    }

    pub(super) fn poll_ports(&mut self) {
        if self.watcher.is_none() {
            match self.io.watcher() {
                Ok(watcher) => self.watcher = Some(watcher),
                Err(error) => {
                    self.error = Some(error.to_string());
                    self.dirty = true;
                    return;
                }
            }
        }
        let Some(watcher) = &mut self.watcher else { return };
        match watcher.poll() {
            Ok(changes) => {
                let added = changes.iter().any(|c| matches!(c, transit_midi_io::PortChange::Added(p) if p.direction == Direction::Output));
                if !changes.is_empty() {
                    self.dirty = true;
                }
                if self.error.take().is_some() {
                    self.dirty = true;
                }
                // Disconnections flagged by this poll are handled by check_lost; a returning
                // port reopens here.
                self.check_lost();
                // A used port without a handle is retried on every poll, not only when the port
                // list changes: an old output thread stuck in a driver at a device reopen may
                // still hold it, and the open succeeds once that thread lets go.
                let unopened =
                    (0..self.ports.len()).any(|i| self.ports.get(i).is_some_and(|p| p.handle.is_none() && !p.foreign) && self.port_used(i));
                if added || unopened {
                    self.open_missing(true);
                }
            }
            Err(error) => {
                self.error = Some(error.to_string());
                self.dirty = true;
            }
        }
    }

    /// A port flagged disconnected (by any watcher of this `MidiIo`) is closed and marked missing;
    /// what its tracks held is forgotten (nothing can be sent to a device that is gone) and its
    /// scheduled events are dropped as they come due.
    fn check_lost(&mut self) {
        for i in 0..self.ports.len() {
            let lost = self.ports.get(i).and_then(|p| p.handle.as_ref()).is_some_and(OutputHandle::is_disconnected);
            if lost {
                self.lose(i);
            }
        }
    }

    fn lose(&mut self, port: usize) {
        if let Some(p) = self.ports.get_mut(port) {
            p.handle = None;
            p.state = DestinationState::Missing;
            // Nothing is known of a device that is gone, or of what it holds when it comes back; the
            // pedals it was sent down it may well hold (`Port::down`).
            p.sent.clear();
            p.ready = [0; 16];
        }
        self.owed.retain(|o| !o.goes_to(port));
        for track in self.tracks.iter_mut().filter(|t| t.port == port) {
            track.held = Held::default();
        }
        self.dirty = true;
    }

    pub(super) fn drain(&mut self) {
        let now = self.now();
        while let Ok(event) = self.playback.pop() {
            match event.kind {
                Kind::Stop => {
                    // Scheduled playback is audio that will not be heard: drop it, then release.
                    self.pending.retain(|p| p.origin == Origin::Echo);
                    self.forget_openings();
                    self.banks.clear();
                    self.refused.clear();
                    self.release_playback_and_reset();
                    self.forget_left();
                    self.tracks.iter_mut().for_each(|t| (t.last, t.hold) = (0, 0));
                    // What was sent is known only since Stop (ADR 0071 C2): a wrap compares with what
                    // went out after the next start.
                    self.ports.iter_mut().for_each(|p| {
                        p.sent.clear();
                        p.ready = [0; 16];
                    });
                    // The run's withheld report stays until the next run starts, so a report made
                    // just before Stop is still there for the host to read.
                    self.stopped = true;
                    self.dirty = true;
                    // Nothing plays, so nothing depends on the plan: what control asked for holds.
                    // The plan goes also when control has asked for nothing yet.
                    let played = self.plan.take().is_some();
                    if let Some(requested) = self.requested.clone().filter(|_| played) {
                        self.set_destinations(requested);
                    }
                }
                Kind::Release => {
                    self.next_run();
                    self.jump_refusals();
                    // One release per destination at the wrap instant plus that destination's
                    // offset, so a delayed destination ends its lap where its notes do.
                    // Playback scheduled at or after the jump belongs to a block the transport
                    // discarded (a locate drops its rendered-ahead block): it never sounds.
                    // A bare destination's notes carry the mix's delay compensation; an External
                    // Instrument's do not, so each releases on its own clock.
                    for i in 0..self.tracks.len() {
                        let Some(track) = self.tracks.get_mut(i) else { continue };
                        let id = track.key;
                        let delay = if track.destination.device { 0 } else { event.delay_ns };
                        let at = if event.at_ns == 0 { now } else { event.at_ns.saturating_add(delay) };
                        let deadline = at.saturating_add_signed(track.destination.offset_ns);
                        // The next lap is queued after the release, never before it.
                        track.last = deadline;
                        track.hold = 0;
                        let gone = |p: &Pending| p.origin == Origin::Playback && p.event.track == id && p.deadline >= deadline;
                        self.bank_taken_back(gone);
                        self.pending.retain(|p| !gone(p));
                        let release = OutEvent { kind: Kind::Release, track: id, ..event };
                        self.schedule(deadline, Origin::Playback, release);
                    }
                }
                Kind::Plan(plan) => self.adopt(plan, &event),
                Kind::Banks { port, clips, live } => self.await_banks(event.track, port, clips, live),
                Kind::Opened => {
                    let seq = self.seq;
                    if let Some(t) = self.tracks.iter_mut().find(|t| t.key == event.track) {
                        t.opened = seq;
                    }
                }
                Kind::Message | Kind::Restore { .. } | Kind::RestorePatch { .. } | Kind::Withheld { .. } => {
                    self.next_run();
                    let Some(track) = self.tracks.iter_mut().find(|t| t.key == event.track) else {
                        if matches!(event.kind, Kind::Withheld { .. }) && self.tracks.len() >= MAX_DESTINATIONS {
                            self.unserved(event.track);
                        }
                        continue;
                    };
                    let at = if event.at_ns == 0 { now } else { event.at_ns };
                    // Per track, deadlines never go backwards (see `Track::last`); with equal
                    // deadlines the arrival order holds, so a note-off never overtakes its note-on.
                    // A note of the track waiting behind a restoration (`Track::hold`) holds the
                    // later arrivals behind it, each keeping its own musical deadline for the bound.
                    let due = at.saturating_add_signed(track.destination.offset_ns).max(track.last.min(now.saturating_add(CLAMP_CAP_NS)));
                    track.last = due;
                    let deadline = due.max(track.hold);
                    let port = track.port;
                    let awaited = if matches!(event.kind, Kind::RestorePatch { .. }) { self.bank_came(port, event.bytes[0] & 0x0F) } else { 0 };
                    self.schedule_at(Pending { deadline, due, waited: false, seq: 0, arrival: 0, awaited, origin: Origin::Playback, event });
                }
            }
        }
        while let Ok(event) = self.echo.pop() {
            if event.kind == Kind::Message {
                if event.delay_ns != 0 && self.tracks.iter().any(|t| t.key == event.track && event.delay_ns < t.echo_floor) {
                    self.counters.stale_echo.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                // Live input goes out now, ahead of anything scheduled later.
                self.schedule(now, Origin::Echo, event);
            }
        }
    }

    pub(super) fn schedule(&mut self, deadline: u64, origin: Origin, event: OutEvent) {
        self.schedule_at(Pending { deadline, due: deadline, waited: false, seq: 0, arrival: 0, awaited: 0, origin, event });
    }

    /// Schedules `pending` at its `deadline`, after everything already scheduled there.
    pub(super) fn schedule_at(&mut self, mut pending: Pending) {
        let (deadline, event) = (pending.deadline, pending.event);
        if self.pending.len() >= PENDING && !event.protected() {
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            self.refuse_patch(&pending);
            return;
        }
        self.seq += 1;
        pending.seq = self.seq;
        if pending.arrival == 0 {
            pending.arrival = self.seq;
        }
        // Sorted by (deadline, seq): equal instants keep arrival order (offs before ons).
        let at = self.pending.partition_point(|p| (p.deadline, p.seq) <= (deadline, pending.seq));
        self.pending.insert(at, pending);
    }

    pub(super) fn send_due(&mut self) {
        let now = self.now();
        // A note that waits for a restoration due in this pass is scheduled again behind it, so the
        // pass runs again (a note waits at most once; the bound keeps the rest for the next turn).
        for _ in 0..4 {
            if !self.send_batch(now) {
                break;
            }
        }
        self.end_waits();
        self.send_openings(self.now());
    }

    /// One pass over what is due at `now`; true when something was scheduled again at or before it.
    fn send_batch(&mut self, now: u64) -> bool {
        let due = self.pending.partition_point(|p| p.deadline <= now);
        if due == 0 {
            return false;
        }
        let mut batch: std::collections::VecDeque<Pending> = self.pending.drain(..due).collect();
        // An opening's restorations wait behind everything else due ([`opening`]).
        let mut added = Vec::new();
        if batch.iter().any(|p| p.event.yields()) {
            let (owed, rest) = batch.into_iter().partition::<Vec<_>, _>(|p| p.event.yields());
            added.extend(owed.into_iter().filter_map(|p| self.owe(p)));
            batch = rest.into();
        }
        self.order_restoration(batch.make_contiguous());
        let mut again = false;
        while let Some(p) = batch.pop_front() {
            let late = now.saturating_sub(p.due);
            if p.origin == Origin::Playback && late > LATE_NS {
                self.counters.late.fetch_add(1, Ordering::Relaxed);
            }
            self.counters.max_late_ns.fetch_max(late, Ordering::Relaxed);
            let Some(i) = self.tracks.iter().position(|t| t.key == p.event.track) else { continue };
            match p.event.kind {
                Kind::Release if self.tracks.get(i).is_some_and(Track::left) => {
                    self.vacate(p.event.track);
                    let Some(deadline) = self.still_queued(p.event.track, now) else {
                        self.finish_leaving(i, p.arrival);
                        continue;
                    };
                    // What it holds ends now; its entry stays for what a neighbor waits behind.
                    if let Some(mut track) = self.take_track(i) {
                        self.release_track(&mut track, None, false);
                        self.put_track(i, track);
                    }
                    self.schedule_at(Pending { deadline, ..p });
                }
                Kind::Release => {
                    self.end_opening(p.event.track, p.arrival);
                    if let Some(mut track) = self.take_track(i) {
                        self.release_track(&mut track, Some(Origin::Playback), false);
                        self.put_track(i, track);
                    }
                }
                Kind::Message => {
                    self.clip_selects(i, &p);
                    if self.queues(i, &p) || self.meets_group_of(i, &p, &batch) {
                        self.wait_turn(i, p);
                    } else if p.origin == Origin::Echo {
                        self.play(i, &p);
                    } else if let Some(until) = self.restoration_ahead(i, &p, &batch) {
                        again |= self.wait_for(i, p, until, &mut batch) <= now;
                    } else {
                        self.play(i, &p);
                    }
                }
                Kind::Restore { quiet } => {
                    self.supersede(i, &p);
                    self.restore(i, p.event, quiet);
                }
                Kind::RestorePatch { quiet, group } => {
                    self.supersede(i, &p);
                    self.group_goes(i, &p);
                    self.restore_patch(i, p.event, quiet, group);
                }
                Kind::Withheld { why } => self.withhold(i, why),
                Kind::Stop | Kind::Opened | Kind::Plan(_) | Kind::Banks { .. } => {}
            }
        }
        if !added.is_empty() {
            self.merge_owed(added);
        }
        again
    }

    pub(super) fn take_track(&mut self, i: usize) -> Option<Track> {
        if i < self.tracks.len() { Some(self.tracks.swap_remove(i)) } else { None }
    }

    pub(super) fn put_track(&mut self, i: usize, track: Track) {
        self.tracks.push(track);
        let last = self.tracks.len() - 1;
        self.tracks.swap(i, last);
    }

    /// Whether live input `message` of track `i` is sent, its channel as it came. The one answer to it:
    /// what is not sent may not wait, hold anything back or stand for a value owed ([`opening`]).
    pub(super) fn echoes(&self, i: usize, message: &[u8]) -> bool {
        self.tracks.get(i).is_some_and(|track| sends_live(track, track.destination.echo, message))
    }

    /// One message for track `i`: channel resolved (echo keeps or rewrites the input channel as
    /// the destination says; playback arrives resolved), held state tracked, then sent.
    pub(super) fn deliver(&mut self, i: usize, origin: Origin, event: OutEvent) {
        let mut bytes = event.bytes;
        let status = bytes[0];
        if !(0x80..0xF0).contains(&status) || (origin == Origin::Echo && !self.echoes(i, event.message())) {
            return;
        }
        let Some(track) = self.tracks.get_mut(i) else { return };
        if origin == Origin::Echo {
            bytes[0] = (status & 0xF0) | track.destination.channel.resolve(status & 0x0F);
        }
        let message = bytes.get(..usize::from(event.len).min(3)).unwrap_or(&[]);
        let channel = usize::from(bytes[0] & 0x0F);
        let held = &mut track.held;
        let o = origin_index(origin);
        if let Some(on) = pedal(message).and_then(|p| held.pedals[o].get_mut(p)) {
            if transit_midi_io::is_release(message) {
                *on &= !(1 << channel);
            } else {
                *on |= 1 << channel;
            }
        }
        match (bytes[0] & 0xF0, message) {
            (0x90, [_, key, velocity]) if *velocity > 0 => {
                if let Some(open) = held.notes[o].get_mut(channel).and_then(|c| c.get_mut(usize::from(key & 0x7F))) {
                    *open = open.saturating_add(1);
                }
            }
            (0x80 | 0x90, [_, key, _]) => {
                if let Some(open) = held.notes[o].get_mut(channel).and_then(|c| c.get_mut(usize::from(key & 0x7F))) {
                    *open = open.saturating_sub(1);
                }
            }
            (0xB0, [_, 120 | 123, _]) => {
                if let Some(c) = held.notes[o].get_mut(channel) {
                    *c = [0; 128];
                }
            }
            _ => {}
        }
        let message = message.to_vec();
        let port = track.port;
        track.used |= 1 << channel;
        if !self.send(port, &message) {
            // Not sent: the device does not hold the note either.
            if let Some(track) = self.tracks.get_mut(i)
                && message.first().is_some_and(|s| s & 0xF0 == 0x90)
                && message.get(2).is_some_and(|v| *v > 0)
                && let Some(open) =
                    track.held.notes[o].get_mut(channel).and_then(|c| c.get_mut(usize::from(message.get(1).copied().unwrap_or(0) & 0x7F)))
            {
                *open = open.saturating_sub(1);
            }
        }
    }

    /// A chase message for track `i` (ADR 0071 C2), sent as playback; at a wrap (`quiet`) not sent
    /// when the port was last sent that value, so a lap does not repeat a controller burst.
    fn restore(&mut self, i: usize, event: OutEvent, quiet: bool) {
        let Some(track) = self.tracks.get(i) else { return };
        if quiet && self.ports.get(track.port).is_some_and(|p| p.sent.holds(event.message())) {
            return;
        }
        self.deliver(i, Origin::Playback, OutEvent { kind: Kind::Message, ..event });
        self.restored(i, event.bytes[0]);
    }

    /// A restoration message went out on track `i`'s port, on the channel of `status`: that
    /// channel's state is in force once the port's bytes so far have left.
    fn restored(&mut self, i: usize, status: u8) {
        let Some(port) = self.tracks.get(i).map(|t| t.port) else { return };
        if let Some(p) = self.ports.get_mut(port)
            && let Some(ready) = p.ready.get_mut(usize::from(status & 0x0F))
        {
            *ready = p.wire_free;
        }
    }

    /// The chase's bank and program group for track `i`: its messages, decided once at the group's
    /// send time (at a wrap against what the port was last sent), then sent as playback in order.
    fn restore_patch(&mut self, i: usize, event: OutEvent, quiet: bool, group: transit_mix::BankProgram) {
        let Some(track) = self.tracks.get(i) else { return };
        let channel = event.bytes[0] & 0x0F;
        let sent = quiet.then(|| self.ports.get(track.port).map(|p| p.sent.patch(channel))).flatten();
        for (bytes, len) in group.messages(channel, sent.as_ref()).into_iter().flatten() {
            self.deliver(i, Origin::Playback, OutEvent { kind: Kind::Message, bytes, len, ..event });
            self.restored(i, channel);
        }
    }

    /// Sends on `port`; false when the port is not open or the send failed (then it is lost).
    pub(super) fn send(&mut self, port: usize, message: &[u8]) -> bool {
        if transit_mix::on_audio_thread() {
            // Never: this thread is not an audio thread. Counted so tests can prove it.
            self.counters.audio_thread_sends.fetch_add(1, Ordering::Relaxed);
        }
        let now = self.now();
        let Some(p) = self.ports.get_mut(port) else { return false };
        let Some(handle) = p.handle.as_mut() else {
            self.counters.unsent.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        match handle.send(message) {
            Ok(()) => {
                // Channel messages only: a transport byte (0xFA...) names no channel, and must not
                // make the exit and the panic send All Notes Off to a sync-only port.
                if let Some(status) = message.first().filter(|s| (0x80..0xF0).contains(*s)) {
                    p.used |= 1 << (status & 0x0F);
                    p.sent.record(message);
                    if let Some(down) = pedal(message).and_then(|k| p.down.get_mut(k)) {
                        if transit_midi_io::is_release(message) {
                            *down &= !(1 << (status & 0x0F));
                        } else {
                            *down |= 1 << (status & 0x0F);
                        }
                    }
                }
                // The bytes queue behind what the port is still putting on the wire.
                p.wire_free = p.wire_free.max(now).saturating_add(p.rate.byte_ns().saturating_mul(message.len() as u64));
                self.counters.sent.fetch_add(1, Ordering::Relaxed);
                #[cfg(any(test, feature = "test-hooks"))]
                if let Some(clock) = &self.clock {
                    clock.record(&p.label, message);
                }
                if let Some(tap) = self.monitor.as_mut().filter(|tap| tap.enabled() && tap.admits(message)) {
                    let now = self.origin.now_ns().unwrap_or(0);
                    tap.push(MonitorEvent::message(Dir::Out, port as u16, now, message));
                }
                true
            }
            Err(error) => {
                self.error = Some(format!("{}: {error}", p.label));
                self.lose(port);
                false
            }
        }
    }

    /// Note-offs for what `track` holds (from `origin`, or both), and each pedal up that is down;
    /// with `all_off` also Sustain off and All Notes Off on every channel its port was used on.
    pub(super) fn release_track(&mut self, track: &mut Track, origin: Option<Origin>, all_off: bool) {
        let port = track.port;
        let origins: &[Origin] = match origin {
            Some(Origin::Playback) => &[Origin::Playback],
            Some(Origin::Echo) => &[Origin::Echo],
            None => &[Origin::Playback, Origin::Echo],
        };
        for &o in origins {
            let i = origin_index(o);
            for channel in 0..16u8 {
                // One off for each key with a note-on still open (as before: a looped or stacked
                // key gets one off, not one per note-on; Stop and the panic add All Notes Off).
                let open = track.held.notes[i][usize::from(channel)];
                for (key, n) in (0u8..).zip(open) {
                    if n > 0 {
                        self.send(port, &[0x80 | channel, key, 64]);
                    }
                }
                for (number, on) in PEDALS.into_iter().zip(track.held.pedals[i]) {
                    if on & (1 << channel) != 0 {
                        self.send(port, &[0xB0 | channel, number, 0]);
                    }
                }
            }
            track.held.notes[i] = [[0; 128]; 16];
            track.held.pedals[i] = [0; PEDALS.len()];
            if o == Origin::Playback {
                // A withheld note's off belongs to what ends here: none is owed any more.
                track.withheld = [[0; 128]; 16];
            }
        }
        if all_off {
            for channel in 0..16u8 {
                if track.used & (1 << channel) != 0 {
                    self.send(port, &[0xB0 | channel, 64, 0]);
                    self.send(port, &[0xB0 | channel, 123, 0]);
                }
            }
            track.used = 0;
        }
    }

    /// Stop: what playback holds is ended on every destination, then each used port gets
    /// Sustain off and All Notes Off on its used channels (once per port, not per track).
    fn release_playback_and_reset(&mut self) {
        self.release_all(true);
    }

    fn release_all(&mut self, all_off: bool) {
        let mut tracks = std::mem::take(&mut self.tracks);
        for track in &mut tracks {
            self.release_track(track, None, false);
        }
        self.tracks = tracks;
        if all_off {
            for port in 0..self.ports.len() {
                let used = self.ports.get(port).map_or(0, |p| p.used);
                for channel in 0..16u8 {
                    if used & (1 << channel) != 0 {
                        self.send(port, &[0xB0 | channel, 64, 0]);
                        self.send(port, &[0xB0 | channel, 123, 0]);
                    }
                }
            }
        }
    }

    pub(super) fn publish(&mut self) {
        self.dirty = false;
        let sync = self.sync_status();
        *self.shared.sync.lock().unwrap_or_else(PoisonError::into_inner) = sync;
        let ports = self.watcher.as_ref().map(|w| w.ports().filter(|p| p.direction == Direction::Output).cloned().collect()).unwrap_or_default();
        let tracks = self
            .tracks
            .iter()
            .filter(|t| !t.left())
            .map(|t| {
                let port = self.ports.get(t.port);
                TrackOutput {
                    track: t.destination.track,
                    port: port.map(|p| p.label.clone()).unwrap_or_default(),
                    state: port.map_or(DestinationState::Missing, |p| p.state.clone()),
                }
            })
            .collect();
        let mut status = self.shared.status.lock().unwrap_or_else(PoisonError::into_inner);
        let labels = self.ports.iter().map(|p| p.label.clone()).collect();
        let withheld_on = self
            .withheld_on
            .iter()
            .map(|&(run, track, port, why)| WithheldOn {
                run,
                track: TrackId(track),
                port,
                label: self.ports.get(port).map(|p| p.label.clone()).unwrap_or_default(),
                why,
            })
            .collect();
        *status = (ports, tracks, self.error.clone(), labels, withheld_on);
    }
}
