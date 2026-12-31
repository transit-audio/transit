//! Clock follow's log: a line when the followed source changes, then a line at each change of the
//! master's transport and of transit's starts and stops, and (debug level only) one a second
//! while a source is followed. Control thread only; it reads the callback's slot, which the
//! ingress worker's follower publishes.

use crate::player::audio::follow::{FollowSlot, MasterTransport, Why};
use crate::player::follow::received::bpm_of_period;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct FollowLog {
    following: Option<(u64, u64)>,
    last: Option<(MasterTransport, u64, u64, Why)>,
    logged: Option<Instant>,
}

impl FollowLog {
    /// `following`: the (input, generation) the worker was handed, if any.
    pub(super) fn service(&mut self, following: Option<(u64, u64)>, slot: &FollowSlot) {
        if self.following != following {
            self.following = following;
            self.last = None;
            log::info!("clock follow: following {following:?} (input, generation)");
        }
        if following.is_none() {
            return;
        }
        let snapshot = slot.read().ok().flatten();
        let rendered = slot.rendered();
        let key = (snapshot.map_or(MasterTransport::Stopped, |s| s.transport), rendered.starts, rendered.stops, rendered.why);
        let second = self.logged.is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
        let changed = self.last != Some(key);
        if !changed && !second {
            return;
        }
        self.last = Some(key);
        self.logged = Some(Instant::now());
        let tick = snapshot.and_then(|s| s.clock.ticks).map_or(-1, |n| n as i64 - 1);
        let bpm = snapshot.and_then(|s| s.clock.period_ns).map_or(0.0, bpm_of_period);
        // A change is logged at info; the once-a-second line while nothing changed only at debug.
        let level = if changed { log::Level::Info } else { log::Level::Debug };
        log::log!(
            level,
            "clock follow: master {:?} origin {} gen {} tick {tick} tempo {bpm:.2} BPM; callback gen {} blocks {} missed reads {} why {:?} presentation {:?} t-pulse {:.3} ms; transit starts {} stops {} position {:.2} ticks rate {:.6} ticks/frame phase error {:.3} ticks",
            key.0,
            snapshot.map_or_else(
                || "none".to_owned(),
                |s| match (s.master.start_seq, s.master.continue_seq) {
                    (Some(seq), _) => format!("Start(seq {seq})"),
                    (None, Some(seq)) => format!("Continue(seq {seq})"),
                    (None, None) if s.master.origin.is_some() => "SongPosition".to_owned(),
                    _ => "none".to_owned(),
                }
            ),
            snapshot.map_or(0, |s| s.generation),
            rendered.generation,
            rendered.blocks,
            rendered.missed,
            rendered.why,
            rendered.presentation,
            rendered.since_pulse_ns as f64 / 1e6,
            rendered.starts,
            rendered.stops,
            rendered.q,
            rendered.v_seg,
            rendered.error
        );
    }
}
