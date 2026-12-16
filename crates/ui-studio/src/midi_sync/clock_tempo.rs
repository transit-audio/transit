//! The followed tempo on its real surfaces (clock follow slice 1, checkpoint 1a; ADR 0043
//! amendment 2026-12-07 (2) item 7 and the received-pulse design's display): while the effective
//! source's mode is Transport and Clock (states `missing`, `pending` and `following`), the
//! transport bar's tempo field is read-only and shows the followed tempo, and EXT's hover pane
//! gains a Tempo row after Mode. Only a build where Transport and Clock is available gets here (the
//! rig build, and tests).
//!
//! What is shown: the ingress worker's shown tempo (`follow::publish::Shown`: whole BPM from a
//! measured period only, with its hysteresis and rate bound), marked as an estimate. Before this
//! opening has a measurement (fewer than two distinct Clock stamps), the saved tempo at the start,
//! labeled as the saved tempo in the Tempo row (item 7's Waiting row): never a value the unit did
//! not measure. Transit itself still plays at the saved tempo in checkpoint 1a (playback is 1b).

use super::*;
use transit_playback::player::FollowState;

/// The tempo field's hover while it is read-only (ADR 0043 item 4.1's text).
pub(crate) const TEMPO_FOLLOWS: &str = "Tempo follows the external clock. Switch off EXT to change tempo.";

/// The followed tempo as the surfaces read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FollowedTempo {
    /// The worker's shown whole BPM (none before a measurement).
    pub shown: Option<u32>,
    /// The saved tempo at the start position.
    pub saved: f64,
}

impl FollowedTempo {
    /// The read-only tempo field's text (PROPOSED: `~120 BPM`; the saved fallback in the field's
    /// usual form).
    pub(crate) fn field(&self) -> String {
        match self.shown {
            Some(bpm) => format!("~{bpm} BPM"),
            None => format!("{:.2} BPM", self.saved),
        }
    }

    /// The EXT pane's Tempo row (PROPOSED: `~120 BPM (estimate)`; the fallback is item 7's text).
    pub(crate) fn row(&self) -> String {
        match self.shown {
            Some(bpm) => format!("~{bpm} BPM (estimate)"),
            None => format!("{} BPM (saved tempo until clock is measured)", trim_bpm(self.saved)),
        }
    }
}

/// A saved tempo without trailing zeros (120, 120.5, 120.25).
fn trim_bpm(bpm: f64) -> String {
    let text = format!("{bpm:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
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
        Some(FollowedTempo { shown: self.midi_sync.follow.clock.and_then(|s| s.clock.shown.bpm), saved })
    }

    /// Hands the clock follow choice to the Player and reads back what the worker published for
    /// the current source generation. Runs every frame after [`Self::push_sync_source`].
    pub(crate) fn push_clock_follow(&mut self) {
        let wanted = self.following_clock().then(|| {
            let bpm = self.engine.session().tempo.tempo_at_tick(0);
            (bpm > 0.0).then(|| (60e9 / (24.0 * bpm)).round() as u64)
        });
        let generation = self.midi_sync.follow.generation;
        let read: Option<FollowState> = self.player.as_ref().and_then(|player| {
            player.configure_clock_follow(wanted);
            wanted.and_then(|_| player.followed_clock()).filter(|s| s.generation == generation)
        });
        let tracker = &mut self.midi_sync.follow;
        let before = tracker.clock.and_then(|s| s.clock.shown.bpm);
        tracker.clock = read;
        let after = read.and_then(|s| s.clock.shown.bpm);
        if after != before
            && let Some(state) = read
        {
            log::info!(
                "clock follow: shown tempo {} (measured {:.3} BPM, {} clocks, {} gaps)",
                after.map_or_else(|| "none".to_owned(), |b| format!("~{b} BPM")),
                state.measured_bpm().unwrap_or(0.0),
                state.clock.received,
                state.clock.gaps
            );
        }
    }

    /// The `midi.sync` reply's `clock` object (only where Transport and Clock is available).
    pub(crate) fn clock_reply(&self) -> Value {
        let tempo = self.followed_tempo();
        let state = self.midi_sync.follow.clock.filter(|_| tempo.is_some());
        json!({
            "following": tempo.is_some(),
            "field": tempo.map(|t| t.field()),
            "tempo_row": tempo.map(|t| t.row()),
            "shown_bpm": state.and_then(|s| s.clock.shown.bpm),
            "measured_bpm": state.and_then(|s| s.measured_bpm()),
            "transport": state.map(|s| format!("{:?}", s.transport)),
            "clocks": state.map(|s| s.clock.received),
            "gaps": state.map(|s| s.clock.gaps),
        })
    }
}
