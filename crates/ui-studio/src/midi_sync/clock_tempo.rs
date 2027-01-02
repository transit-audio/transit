//! The followed tempo on its real surfaces (clock follow slice 1, checkpoint 1a; ADR 0043
//! amendment 2026-12-07 (2) item 7 and the received-pulse design's display): while the effective
//! source's mode is Transport and Clock (states `missing`, `pending` and `following`), the
//! transport bar's tempo field is read-only and shows the followed tempo, and EXT's hover pane
//! gains a Tempo row after Mode.
//!
//! What is shown: the tempo of the last second's Clocks, refreshed at most four times a second
//! (the worker's shown value; playback keeps the unit's estimate untouched), in the tempo field's
//! usual form; while that window is short, the unit's estimate. Before the unit has measured
//! anything, the saved tempo at the start; after a Stop or with the clock silent, the last shown
//! value.

use super::*;
use transit_playback::player::{FollowRead, FollowState};

/// The tempo field's hover while it is read-only (ADR 0043 item 4.1's text).
pub(crate) const TEMPO_FOLLOWS: &str = "Tempo follows the external clock. Switch off EXT to change tempo.";

/// How far before the tracked tempo's entry a streamed clip is primed while following and stopped:
/// a tempo that moves before the start and a Continue's snap to the master's beat (at most half a
/// beat, 0.5 s at 60 BPM) land the entry up to this much earlier; a ring holds two seconds from
/// the primed place, so an entry up to 1.25 s later (the start's render lead included) is ready too.
const PRIME_MARGIN_S: f64 = 0.75;

/// The followed tempo as the surfaces read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FollowedTempo {
    /// The shown tempo in BPM (none before the unit measured).
    pub shown: Option<f64>,
    /// The saved tempo at the start position.
    pub saved: f64,
}

impl FollowedTempo {
    /// The text of the read-only tempo field and of EXT's Tempo row: the tempo field's usual form.
    pub(crate) fn text(&self) -> String {
        format!("{:.2} BPM", self.shown.unwrap_or(self.saved))
    }
}

/// The followed state the surfaces show after this frame's `read`, for the source generation
/// `generation`, given the state `kept` from the frame before. A state of this generation is
/// shown. When nothing is followed, nothing is shown. When the read could not be made, or gave
/// another generation's state, what was shown for this generation stays.
pub(crate) fn shown_after(read: FollowRead, kept: Option<FollowState>, generation: u64) -> Option<FollowState> {
    match read {
        FollowRead::State(state) if state.generation == generation => Some(state),
        FollowRead::State(_) | FollowRead::NotReadableNow => kept.filter(|s| s.generation == generation),
        FollowRead::NothingFollowed => None,
    }
}

/// What a frame read of the followed clock: `player` asks the Player, and gives `None` when there
/// is no Player. While no clock is to be followed, nothing is followed, whatever a worker still
/// shows, and the Player is not asked. While one is and there is no Player, nothing could be
/// read: that is not a worker saying that nothing is followed, so what was shown stays.
pub(crate) fn frame_read(following: bool, player: impl FnOnce() -> Option<FollowRead>) -> FollowRead {
    if !following {
        return FollowRead::NothingFollowed;
    }
    player().unwrap_or(FollowRead::NotReadableNow)
}

/// Inserts the Tempo row after Mode (or before State when there is no Mode row).
pub(crate) fn with_tempo(mut pane: follow::Pane, row: String) -> follow::Pane {
    let at = pane.rows.iter().position(|(label, _)| *label == "Mode").map_or_else(|| pane.rows.len().saturating_sub(1), |i| i + 1);
    pane.rows.insert(at.min(pane.rows.len()), ("Tempo", row));
    pane
}

impl StudioApp {
    /// The effective source's mode is Transport and Clock: transit follows its clock.
    pub(crate) fn following_clock(&self) -> bool {
        self.ui.midi_sync.effective_source().is_some_and(|i| i.mode == SyncMode::TransportAndClock)
    }

    /// The followed tempo while [`Self::following_clock`], else `None`.
    pub(crate) fn followed_tempo(&self) -> Option<FollowedTempo> {
        if !self.following_clock() {
            return None;
        }
        let saved = self.engine.session().tempo.tempo_at_tick(0);
        Some(FollowedTempo { shown: self.midi_sync.follow.clock.and_then(|s| s.shown_bpm()), saved })
    }

    /// Tells the callback whether transit follows a clock and whether the master owns transport,
    /// as the settings now are. Every frame hands this over ([`Self::push_clock_follow`]); it is
    /// also said before transport requests are submitted, so a request made in the host step that
    /// ended following (or the steps before the ingress worker has taken that end) is serviced
    /// as transit's own: Record records and Play plays. Two atomic stores.
    pub(crate) fn push_follow_intent(&self) {
        if let Some(player) = &self.player {
            player.set_follows_clock(self.following_clock());
            player.set_master_owns_transport(self.master_owns_transport(self.followed_source().is_some()));
        }
    }

    /// Hands the clock follow choice to the Player and reads back what the worker published for
    /// the current source generation. Runs every frame after [`Self::push_sync_source`].
    pub(crate) fn push_clock_follow(&mut self) {
        let wanted = self.following_clock().then(|| {
            let bpm = self.engine.session().tempo.tempo_at_tick(0);
            (bpm > 0.0).then(|| (60e9 / (24.0 * bpm)).round() as u64)
        });
        let generation = self.midi_sync.follow.generation;
        // The cycle Play would loop: while following, the callback starts at its start and loops it
        // on the master's clock (slice 3; L1: a change reaches it at once).
        let cycle = self.wanted_loop();
        // Where the session stands: a Continue starts there when the session replaced another one and
        // was not followed yet (#928).
        let resume = self.retained();
        // The master owns transport whenever a local Play would wait for it (follow_wait), its
        // source present or missing: a Record from stopped then waits for the master's Start too.
        let owned = self.master_owns_transport(self.followed_source().is_some());
        if let Some(player) = &self.player {
            player.set_follow_cycle(cycle);
            player.set_followed_session_position(resume);
            player.set_master_owns_transport(owned);
            player.set_follows_clock(wanted.is_some());
            player.configure_clock_follow(wanted);
        }
        let read = frame_read(wanted.is_some(), || self.player.as_ref().map(transit_playback::Player::followed_clock));
        // Clock Lost (slice 6): the callback stopped followed playback of this generation for lack
        // of clock; said once on the status line as it happens (the EXT pane keeps saying it).
        {
            let lost = wanted.is_some() && self.player.as_ref().and_then(transit_playback::Player::follow_clock_lost) == Some(generation);
            if lost && !self.midi_sync.follow.lost {
                self.status.set(super::follow::CLOCK_LOST_NOTE);
            }
            self.midi_sync.follow.lost = lost;
        }
        // A read that could not be made leaves the last state of this generation shown; a worker
        // that follows nothing empties it. The tracked tempo is in clock follow's log line
        // (playback).
        self.midi_sync.follow.clock = shown_after(read, self.midi_sync.follow.clock, generation);
        self.prime_followed_disk();
        self.follow_wait_frame();
    }

    /// Clock follow (slice 3; owed from slice 2): while following and stopped, long
    /// takes streamed from disk are primed where the master's next Start (the cycle start, else
    /// bar 1) or Continue (the retained position, which the playhead shows while stopped) would
    /// enter them at the source's tempo ([`Self::priming_tempo`]), less [`PRIME_MARGIN_S`], so a
    /// Start or Continue landing inside one is not late. Primed again only when one of the two
    /// places or the tempo (to a tenth of a BPM) changes.
    fn prime_followed_disk(&mut self) {
        let Some(bpm) = self.priming_tempo().filter(|_| !self.is_playing()) else {
            self.midi_sync.follow.primed = None;
            return;
        };
        let start = self.wanted_loop().map_or(0, |c| c.start.max(0));
        let retained = self.engine.transport.position;
        let key = (start, retained, (bpm * 10.0).round() as i64);
        if self.midi_sync.follow.primed == Some(key) {
            return;
        }
        self.midi_sync.follow.primed = Some(key);
        let s = self.engine.session();
        let margin = s.sample_rate.samples(PRIME_MARGIN_S);
        let late: usize = [start, retained].iter().map(|&at| transit_model::disk::prime_followed(s, at, bpm, margin)).sum();
        if late > 0 {
            log::info!("{late} disk-backed clips were not ready for the followed master's Start or Continue");
        }
    }

    /// The tempo streamed clips are primed for while transit follows a clock: the followed
    /// source's tracked tempo, and while it has none, the last one it was tracked at. It has none
    /// while its port is away and, once the port is back, until the new opening's Clocks are
    /// measured. This only keeps a tempo that was measured: on a first connection, before any
    /// was, there is none and nothing is primed, and a master that returns at another tempo is
    /// primed for at the old one until the new one is measured. Forgotten when no clock is
    /// followed and when another port becomes the source. For priming only: no surface shows it
    /// (they show no tempo of a source that is away), and playback never reads it.
    fn priming_tempo(&mut self) -> Option<f64> {
        let follow = &mut self.midi_sync.follow;
        let Some(port) = self.ui.midi_sync.effective_source().filter(|i| i.mode == SyncMode::TransportAndClock).map(|i| &i.port) else {
            follow.priming_tempo = None;
            return None;
        };
        if follow.priming_tempo.as_ref().is_some_and(|(of, _)| !of.same_port(port)) {
            follow.priming_tempo = None;
        }
        if let Some(tracked) = follow.clock.and_then(|s| s.tracked_bpm()) {
            match &mut follow.priming_tempo {
                Some((_, bpm)) => *bpm = tracked,
                None => follow.priming_tempo = Some((port.clone(), tracked)),
            }
        }
        follow.priming_tempo.as_ref().map(|(_, bpm)| *bpm)
    }

    /// The `midi.sync` reply's `clock` object (only where Transport and Clock is available).
    pub(crate) fn clock_reply(&self) -> Value {
        let tempo = self.followed_tempo();
        let state = self.midi_sync.follow.clock.filter(|_| tempo.is_some());
        json!({
            "following": tempo.is_some(),
            "field": tempo.map(|t| t.text()),
            "bpm": state.and_then(|s| s.shown_bpm()),
            "tracked_bpm": state.and_then(|s| s.tracked_bpm()),
            "transport": state.map(|s| format!("{:?}", s.transport)),
            "clocks": state.map(|s| s.clock.received),
            "gaps": state.map(|s| s.clock.gaps),
        })
    }
}
