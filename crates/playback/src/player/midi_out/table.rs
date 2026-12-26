//! Which port and channel a track's events go to (#888). While playing that is the plan's to say, not
//! control's: control hands over the destinations of a session it has just requested, and the audio
//! side plays the plan compiled from it later. So control writes each plan's destinations in the book
//! before it publishes the plan, and the audio side announces the plan it plays in the ring its events
//! use ([`Kind::Plan`]). The ring's order is the order of the change: no event can be sent to a place
//! its plan did not mean, whichever of the two is late.
//!
//! A track that moves keeps two entries for as long as it takes: the place it left, with everything
//! pushed for it, until the instant of the change, when what sounds there ends; and the new one.
//!
//! What control asks for holds at once while stopped (live input is echoed with no plan playing), and
//! for good where no plan is ever announced. Live input always follows it at once: whether it is echoed,
//! and whether a Mute or a Solo silences it, which a Mute lane changes with no plan (#818).
use super::*;

impl Track {
    /// The place a track left while playing.
    pub(super) fn left(&self) -> bool {
        self.key != self.destination.track.0
    }
}

impl Worker {
    pub(super) fn track_at(&mut self, destination: Destination) -> Track {
        let port = self.port_index(&destination.port);
        Track {
            key: destination.track.0,
            destination,
            port,
            held: Held::default(),
            used: 0,
            last: 0,
            hold: 0,
            echo_floor: 0,
            withheld: [[0; 128]; 16],
            opened: 0,
            ready: [0; 16],
        }
    }

    /// Control asks for these destinations, those of the session it requested last.
    pub(super) fn request(&mut self, destinations: Vec<Destination>) {
        self.requested = Some(destinations.clone());
        if self.plan.is_none() {
            self.set_destinations(destinations);
            return;
        }
        for i in 0..self.tracks.len() {
            let Some(id) = self.tracks.get(i).map(|t| t.destination.track) else { continue };
            // A track the session no longer has there echoes nothing.
            let asked = destinations.iter().find(|d| d.track == id);
            // The silence first: what waits when the route ends is judged by it.
            if let (Some(d), Some(track)) = (asked, self.tracks.get_mut(i)) {
                track.destination.silent = d.silent;
            }
            self.set_echo(i, asked.is_some_and(|d| d.echo));
        }
    }

    /// Live input is echoed to track `i`, or no longer: what the echo holds then ends.
    pub(super) fn set_echo(&mut self, i: usize, echo: bool) {
        let Some(was) = self.tracks.get_mut(i).map(|t| std::mem::replace(&mut t.destination.echo, echo)) else { return };
        if was
            && !echo
            && let Some(mut track) = self.take_track(i)
        {
            self.end_echo(&track);
            self.release_track(&mut track, Some(Origin::Echo), false);
            self.put_track(i, track);
        }
    }

    /// The audio side plays `plan` from the instant of `event` on.
    pub(super) fn adopt(&mut self, plan: transit_mix::PlanGeneration, event: &OutEvent) {
        // Also after a measurement made while stopped, whose notes begin a run of their own.
        let starts = self.plan.is_none();
        self.next_run();
        let Some(book) = self.sync.book() else { return };
        let Some(table) = book.destinations(plan) else {
            // Control writes them before it publishes a plan.
            log::error!("MIDI output: plan {} has no destinations", plan.get());
            return;
        };
        self.plan = Some(plan);
        let mut table = table.to_vec();
        if let Some(requested) = &self.requested {
            for d in &mut table {
                let asked = requested.iter().find(|r| r.track == d.track);
                d.echo = asked.is_some_and(|r| r.echo);
                d.silent = asked.map_or(d.silent, |r| r.silent);
            }
        }
        if starts {
            // Nothing of a plan sounds or is scheduled: at once.
            if !self.tracks.iter().map(|t| &t.destination).eq(&table) {
                self.set_destinations(table);
            }
            return;
        }
        for i in 0..self.tracks.len() {
            let Some(track) = self.tracks.get(i).filter(|t| !t.left()) else { continue };
            let (id, at, channel) = (track.destination.track, &track.destination.port, track.destination.channel);
            let same = table.iter().find(|d| d.track == id && d.port == *at && d.channel == channel).cloned();
            let silent = table.iter().find(|d| d.track == id).map(|d| d.silent);
            if let (Some(silent), Some(track)) = (silent, self.tracks.get_mut(i)) {
                track.destination.silent = silent;
            }
            match same {
                Some(d) => {
                    self.set_echo(i, d.echo);
                    if let Some(track) = self.tracks.get_mut(i) {
                        track.destination = d;
                    }
                }
                None => self.leave(i, event),
            }
        }
        for d in table {
            if !self.tracks.iter().any(|t| t.key == d.track.0) {
                let track = self.track_at(d);
                self.tracks.push(track);
            }
        }
        self.settle_ports();
    }

    /// Track `i` has another place, or none, from the instant of `event` on: its entry keeps what was
    /// pushed for it under a key of its own, and ends behind that ([`Self::finish_leaving`]).
    pub(super) fn leave(&mut self, i: usize, event: &OutEvent) {
        self.left += 1;
        let key = u64::MAX - self.left;
        let now = self.now();
        let Some(mut track) = self.take_track(i) else { return };
        // The live route moves with the track at once, whatever its output offset: what it holds ends now.
        self.end_echo(&track);
        self.release_track(&mut track, Some(Origin::Echo), false);
        let id = std::mem::replace(&mut track.key, key);
        let delay = if track.destination.device { 0 } else { event.delay_ns };
        let at = if event.at_ns == 0 { now } else { event.at_ns.saturating_add(delay) };
        let at = at.saturating_add_signed(track.destination.offset_ns).max(track.last).max(track.hold);
        track.destination.echo = false;
        self.put_track(i, track);
        let scheduled = self
            .pending
            .iter_mut()
            .chain(self.waiting.iter_mut().map(opening::Waiting::item_mut))
            .chain(self.owed.iter_mut().map(opening::Owed::item_mut));
        for p in scheduled.filter(|p| p.event.track == id) {
            p.event.track = key;
        }
        self.schedule(at, Origin::Playback, OutEvent { kind: Kind::Release, track: key, ..*event });
    }

    /// The place `i` a track left ends: the note-offs and pedals up it is owed go out, nothing more
    /// (another track may play the channel), and its entry goes. A note there still waiting for its
    /// state is withheld and reported; the state itself is dropped, but for what [`Self::hand_over`] keeps.
    pub(super) fn finish_leaving(&mut self, i: usize, arrival: u64) {
        let Some(key) = self.tracks.get(i).map(|t| t.key) else { return };
        self.hand_over(key);
        self.end_opening(key, arrival);
        if let Some(mut track) = self.take_track(i) {
            self.release_track(&mut track, None, false);
        }
        self.settle_ports();
    }

    /// Everything was released: no place that was left has anything to end.
    pub(super) fn forget_left(&mut self) {
        self.tracks.retain(|t| !t.left());
    }
}
