//! Clock follow slice 4 (rig builds; ADR 0043 follow amendment items 5.1, 5.8, 5.9 and 10.3): a
//! local Play while transit follows under Transport and Clock, where the master owns transport.
//! The host submits nothing to the Player (the callback stays the transport's one authority): with
//! the master known to be running (the follower saw its Start or Continue on this opening and its
//! count runs) Play asks the callback to JOIN it on its grid (`Player::request_follow_join`), shown
//! as "Play pending" until the callback plays; otherwise transit WAITS for the master's Start
//! ("Waiting for external start", XS): Play shows its pending look, the status line says so, with
//! item 5.9 a's Note when the device sends clock that transit has not seen start. The master's
//! Start starts transit (the callback, as always); a second Play/Stop toggle or a Stop cancels the
//! wait; a change of the sync source ends it with item 5.1's Note.

use super::*;
use transit_engine::TransportRequest;
use transit_playback::player::Observed;

/// The wait's state text (item 10.3).
pub(crate) const WAITING: &str = "Waiting for external start";
/// Item 5.2's state text: the master's Start (or Continue) waits for its first Clock.
pub(crate) const WAITING_FOR_CLOCK: &str = "Waiting for clock";
/// Item 5.9 a's Note: clock arrives and no Start was seen on this opening, or a Stop since.
pub(crate) const NOT_SEEN_STARTING: &str =
    "The device is sending clock but transit has not seen it start. Start the device; if it is already playing, stop it and start it again.";
/// Item 5.1's refusal of Half speed and Scrub while following (item 5.7).
pub(crate) const SPEED_REFUSED: &str = "Half speed and scrub are not available while following an external clock.";
/// Item 5.9 b's Note: the master was known to be running, but its position was lost (Clock Lost).
pub(crate) const POSITION_LOST: &str = "transit lost the device's position. Stop the device and start it again.";
/// Item 5.1's Note when the source stops being effective while transit waits.
pub(crate) const SOURCE_CHANGED: &str = "Stopped waiting: the sync source changed.";

/// What a local Play left pending while the master owns transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Wait {
    /// The callback joins the running master at its next block.
    Join,
    /// Waiting for the master's Start (XS{Play}).
    External,
}

impl StudioApp {
    /// The master is known to be running (item 5.8): the follower's published state for this
    /// generation has a running master with a running anchor.
    pub(crate) fn master_known_running(&self) -> bool {
        !self.midi_sync.follow.lost
            && self.midi_sync.follow.clock.is_some_and(|s| s.transport == Observed::Running && s.master_position.anchor.is_some())
    }

    /// ADR 0043 item 5.2 (with 10.3): the master's Start or Continue was received and waits for its
    /// first Clock, transit stopped: the status line says "Waiting for clock" until that Clock or
    /// a Stop.
    pub(crate) fn waiting_for_clock(&self) -> bool {
        self.master_owns_transport(self.midi_sync.follow.current.is_some())
            && !self.player.as_ref().is_some_and(transit_playback::Player::is_playing)
            && self.midi_sync.follow.clock.is_some_and(|s| matches!(s.transport, Observed::StartPending | Observed::ContinuePending))
    }

    /// A local Play is pending while following: Play shows its pending look.
    pub(crate) fn follow_wait(&self) -> Option<Wait> {
        self.midi_sync.follow.wait
    }

    /// A local transport request while the master owns transport. Play, PlayExact, PlaySelection
    /// and the Play/Stop toggle from stopped are taken here (true): a join or the wait, never a
    /// Player submission; while waiting, the toggle cancels the wait and the others do nothing.
    /// Stop and Pause cancel a wait and go on to the lifecycle as before (false). Half speed and
    /// Scrub are refused (true).
    pub(crate) fn follow_local_request(&mut self, r: &TransportRequest) -> bool {
        if !self.master_owns_transport(self.followed_source().is_some()) {
            return false;
        }
        let playing = self.player.as_ref().is_some_and(transit_playback::Player::is_playing);
        match r {
            TransportRequest::Play | TransportRequest::PlayExact(_) | TransportRequest::PlaySelection | TransportRequest::TogglePlay if !playing => {
                match (self.midi_sync.follow.wait, r) {
                    (Some(_), TransportRequest::TogglePlay) => self.midi_sync.follow.wait = None,
                    (Some(_), _) => {}
                    (None, _) if self.master_known_running() => {
                        if let Some(player) = &self.player {
                            player.request_follow_join();
                        }
                        self.midi_sync.follow.wait = Some(Wait::Join);
                    }
                    (None, _) => {
                        self.midi_sync.follow.wait = Some(Wait::External);
                        self.show_state();
                        if self.midi_sync.follow.lost {
                            self.status.set(POSITION_LOST);
                        } else if self.midi_sync.follow.clock.is_some_and(|s| s.clock.estimated) {
                            self.status.set(NOT_SEEN_STARTING);
                        }
                        return true;
                    }
                }
                self.show_state();
                true
            }
            // Item 5.7: refused while following, in every phase (the wait included), with item 5.1's
            // text; phase, speed and positions unchanged; nothing submitted.
            TransportRequest::HalfSpeed | TransportRequest::Scrub(_) => {
                self.status.set(SPEED_REFUSED);
                self.admission.note_refused(SPEED_REFUSED);
                true
            }
            TransportRequest::Stop | TransportRequest::Pause => {
                if self.midi_sync.follow.wait.take().is_some() {
                    self.show_state();
                }
                false
            }
            _ => false,
        }
    }

    /// Every frame (after the followed state is read): the wait ends when transit plays; a join
    /// whose master is no longer known to be running waits for its Start instead; a change of the
    /// sync source ends the wait with its Note.
    pub(crate) fn follow_wait_frame(&mut self) {
        let clock_wait = self.waiting_for_clock();
        if clock_wait != self.midi_sync.follow.clock_wait {
            self.midi_sync.follow.clock_wait = clock_wait;
            self.show_state();
        }
        let Some(wait) = self.midi_sync.follow.wait else { return };
        let changed = !self.master_owns_transport(self.followed_source().is_some());
        let next = if changed || self.player.as_ref().is_some_and(transit_playback::Player::is_playing) {
            None
        } else if wait == Wait::Join && !self.master_known_running() {
            Some(Wait::External)
        } else {
            Some(wait)
        };
        if next != Some(wait) {
            self.midi_sync.follow.wait = next;
            self.show_state();
            if changed {
                self.status.set(SOURCE_CHANGED);
            }
        }
    }
}
