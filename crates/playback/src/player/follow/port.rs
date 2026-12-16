//! One attached input port's clock follower on the ingress worker (ADR 0043 amendment
//! 2026-12-10 (2), items 1.2 to 1.5): it drains the port's sync lane, turns a gap in the clock
//! ordinals into the lane-loss policy, runs the estimator and hands every snapshot to `publish`.

use super::estimator::{Estimator, Policy, Snapshot};
use transit_midi_io::{ClockPulse, InputConsumer, SYNC_CAPACITY};

#[derive(Default)]
pub struct PortFollow {
    estimator: Estimator,
    /// The ordinal of the last Clock taken from the lane (0: none yet).
    ordinal: u64,
}

impl PortFollow {
    /// A follower whose estimator applies `policy` (3b makes the source port's a
    /// [`Policy::Source`]).
    #[must_use]
    pub fn new(policy: Policy) -> Self {
        Self { estimator: Estimator::new(policy), ordinal: 0 }
    }

    #[must_use]
    pub fn estimator(&self) -> &Estimator {
        &self.estimator
    }

    pub fn estimator_mut(&mut self) -> &mut Estimator {
        &mut self.estimator
    }

    /// One Clock from the lane. A gap in the ordinals is exactly a lost Clock (item 1.2); a gap in
    /// `seq` alone is not (notes and every other message consume it too).
    pub fn push(&mut self, pulse: ClockPulse, opening: u64) -> Snapshot {
        if pulse.ordinal != self.ordinal.wrapping_add(1) {
            self.estimator.lane_loss();
        }
        self.ordinal = pulse.ordinal;
        self.estimator.push(pulse.host_ns, opening)
    }

    /// Drains up to one lane's worth of Clocks, handing each Clock and the snapshot after it to
    /// `publish`. Returns how many were taken. Bounded, allocation-free and lock-free.
    pub fn drain(&mut self, consumer: &mut InputConsumer, opening: u64, mut publish: impl FnMut(ClockPulse, &Snapshot)) -> usize {
        // The sticky flag only says the lane was full; the ordinals say where, so it is cleared here
        // and the gap does the work when the next Clock arrives.
        let _ = consumer.take_sync_loss();
        let mut taken = 0;
        for _ in 0..SYNC_CAPACITY {
            let Some(pulse) = consumer.pop_clock() else { break };
            let snapshot = self.push(pulse, opening);
            publish(pulse, &snapshot);
            taken += 1;
        }
        taken
    }
}
