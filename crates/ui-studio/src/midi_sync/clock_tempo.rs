//! The followed tempo on its real surfaces (clock follow slice 1, checkpoint 1a; ADR 0043
//! amendment 2026-12-07 (2) item 7 and the received-pulse design's display): while the effective
//! source's mode is Transport and Clock (states `missing`, `pending` and `following`), the
//! transport bar's tempo field is read-only and shows the followed tempo, and EXT's hover pane
//! gains a Tempo row after Mode. Only a build where Transport and Clock is available gets here (the
//! rig build, and tests).
//!
//! What is shown: the tempo of the last second's Clocks, refreshed at most four times a second
//! (the worker's shown value; playback keeps the unit's estimate untouched), in the tempo field's
//! usual form; while that window is short, the unit's estimate. Before the unit has measured
//! anything, the saved tempo at the start; after a Stop or with the clock silent, the last shown
//! value.

use super::*;
use transit_playback::player::FollowState;

/// The tempo field's hover while it is read-only (ADR 0043 item 4.1's text).
pub(crate) const TEMPO_FOLLOWS: &str = "Tempo follows the external clock. Switch off EXT to change tempo.";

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
        #[cfg(feature = "clock-follow-rig")]
        let cycle = self.wanted_loop();
        let read: Option<FollowState> = self.player.as_ref().and_then(|player| {
            #[cfg(feature = "clock-follow-rig")]
            player.set_follow_cycle(cycle);
            player.configure_clock_follow(wanted);
            wanted.and_then(|_| player.followed_clock()).filter(|s| s.generation == generation)
        });
        // A read that overlapped a publication returns nothing: the last state of this generation
        // stays shown. The tracked tempo is logged once a second by the rig's log line (playback).
        let kept = self.midi_sync.follow.clock.filter(|s| wanted.is_some() && s.generation == generation);
        self.midi_sync.follow.clock = read.or(kept);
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
