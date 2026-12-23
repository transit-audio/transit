//! The host's runtime-fault entry point (ADR 0062 section 4): when a Stop the host owes stays
//! unsent past its deadline, the host faults the runtime before its fault cleanup. Unused until
//! the lifecycle activates (slice S2d).

use super::Player;
use std::sync::atomic::Ordering;

impl Player {
    /// Fault the runtime as a device failure does: publish the runtime failure signal (closing
    /// admission for Main and the holder) and the device-gone flag (the next callback faults its
    /// audio and renders silence). Safe to call while the owner or the audio holder is borrowed:
    /// it borrows neither, only stores two atomics. Idempotent.
    pub fn fault_runtime(&self) {
        if let Some(signal) = &self.failure_signal {
            signal.fault();
        }
        self.fault.gone.store(true, Ordering::Release);
    }

    /// Test seam: the driver asks for a reset, as the backend's error callback reports it (the
    /// output stops, [`Self::reopen_cause`] says why), for a caller's device-free test of the
    /// app's reopen path.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn request_reset_for_test(&self) {
        self.latch_rebuild();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::super::{DeviceOutput, Player, PlayerError};
    use std::sync::Arc;
    use transit_model::Session;
    use transit_rt::testing::measure;

    #[test]
    fn fault_runtime_closes_admission_without_borrowing_the_owner() {
        let (player, access, _clock) = Player::prepare(Arc::new(Session::default()), 48_000, transit_model::IoMap::default()).unwrap();
        let mut callback = DeviceOutput::new(access, &player, 2);
        callback.fill(&mut [0.0f32; 128]);
        player.service().unwrap();
        player.play(0, None, None).unwrap();
        {
            // Main's owner and the audio holder are both borrowed: the fault still publishes.
            let owner = player.owner().unwrap();
            let held = callback.access.enter().unwrap();
            let ((), heap) = measure(|| player.fault_runtime());
            assert!(heap.is_zero(), "{heap:?}");
            assert!(owner.faulted(), "admission is closed through the runtime signal");
            assert!(held.plans.faulted());
        }
        assert_eq!(player.stop(), Err(PlayerError::Faulted));
        assert_eq!(player.play(0, None, None), Err(PlayerError::Faulted));
        let mut out = [0.75f32; 128];
        callback.fill(&mut out);
        assert_eq!(out, [0.0; 128], "the output is silent");
        assert!(!player.is_playing());
        assert!(player.trouble().is_some(), "the trouble is said once, as a lost device's is");
        player.fault_runtime();
        assert_eq!(player.stop(), Err(PlayerError::Faulted));
    }

    /// A start of `player` in progress, for the audio thread's side of it.
    fn waiting_start(player: &Player) -> (crate::record::start::Publisher, crate::record::start::Ticket) {
        let (mut control, publisher) = crate::record::start::pair(transit_mix::EngineEpoch(9));
        let ticket = control.prepare().unwrap().ticket();
        *player.record_start.borrow_mut() = Some(control);
        (publisher, ticket)
    }

    /// The output must deliver while a start waits for it, at each stage, and while the host waits for
    /// an answer: 2 s without a block is a stall then, and never while blocks arrive, however long the
    /// wait is. With nothing to wait for, an output at rest is no trouble.
    #[test]
    fn a_wait_for_the_output_is_trouble_only_when_no_block_arrives() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        for stage in ["pending", "counting in", "waiting", "stop awaited", "nothing"] {
            let (mut player, _access, _clock) = Player::prepare(Arc::new(Session::default()), 48_000, transit_model::IoMap::default()).unwrap();
            player.silent = false;
            if stage == "stop awaited" {
                player.await_blocks(true);
            } else if stage != "nothing" {
                let (mut publisher, ticket) = waiting_start(&player);
                assert!(match stage {
                    "counting in" => publisher.counting_in(ticket),
                    "waiting" => publisher.waiting(ticket),
                    _ => true,
                });
            }
            let origin = Instant::now();
            let at = |ms: u64| origin + Duration::from_millis(ms);
            for ms in (0..60_000).step_by(20) {
                player.fault.beats.fetch_add(1, Ordering::Relaxed);
                assert_eq!(player.trouble_at(at(ms)), None, "{stage}: blocks arrive, {ms} ms");
            }
            assert_eq!(player.trouble_at(at(61_979)), None, "{stage}: a millisecond short of 2 s");
            let expected = (stage != "nothing").then_some(crate::OutputTrouble::Stalled);
            assert_eq!(player.trouble_at(at(61_980)), expected, "{stage}");
        }
    }

    /// Two looks as far apart as a stall takes: a block in between says nothing of the output now, before
    /// the second look or after it. The next block does; without one it is silent, as any output.
    #[test]
    fn an_output_not_looked_at_for_two_seconds_is_unconfirmed_until_its_next_block() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        let origin = Instant::now();
        let at = |ms: u64| origin + Duration::from_millis(ms);
        for (gap, unconfirmed) in [(1_999, false), (2_000, true), (10_000, true)] {
            let (mut player, _access, _clock) = Player::prepare(Arc::new(Session::default()), 48_000, transit_model::IoMap::default()).unwrap();
            (player.silent, player.device_buffer, player.device_rate) = (false, Some(256), 48_000);
            let state = |ms: u64| (player.delivers_at(at(ms)), player.unconfirmed_at(at(ms)));
            let block = || player.fault.beats.fetch_add(1, Ordering::Relaxed);
            let expected = (!unconfirmed, unconfirmed);
            let _ = player.trouble_at(at(0));
            block();
            assert_eq!(state(gap), expected, "{gap}: before the look");
            let _ = player.trouble_at(at(gap));
            assert_eq!(state(gap + 5), expected, "{gap}: after it");
            let _ = player.trouble_at(at(gap + 16));
            assert_eq!(state(gap + 20), expected, "{gap}: another look, no block");
            assert_eq!(state(gap + 101), (false, false), "{gap}: silent by now");
            block();
            assert_eq!(state(gap + 25), (true, false), "{gap}: a block");
            let _ = player.trouble_at(at(gap + 32));
            assert_eq!(state(gap + 40), (true, false), "{gap}: seen by the look after it");
        }
    }

    /// An output is known to deliver only while the look that saw its last block is within 100 ms, or
    /// four of its blocks; and never once anything is wrong with it.
    #[test]
    fn an_output_is_known_to_deliver_by_its_last_block() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        let origin = Instant::now();
        let at = |ms: u64| origin + Duration::from_millis(ms);
        for (buffer, allowed) in [(None, 100), (Some(256), 100), (Some(4_800), 400)] {
            let (mut player, _access, _clock) = Player::prepare(Arc::new(Session::default()), 48_000, transit_model::IoMap::default()).unwrap();
            (player.silent, player.device_buffer, player.device_rate) = (false, buffer, 48_000);
            assert!(!player.delivers_at(at(0)), "never looked at");
            let _ = player.trouble_at(at(0));
            assert!(!player.delivers_at(at(0)), "no block was seen to come");
            player.fault.beats.fetch_add(1, Ordering::Relaxed);
            let _ = player.trouble_at(at(16));
            // Counted from the look at 16 ms, which saw it, whenever after 0 ms it came.
            let last = 16 + allowed;
            assert!(player.delivers_at(at(last)) && !player.delivers_at(at(last + 1)), "{buffer:?}");
            let _ = player.trouble_at(at(last + 1));
            assert!(!player.delivers_at(at(last + 1)), "{buffer:?}: a look is no block");
            player.fault.beats.fetch_add(1, Ordering::Relaxed);
            assert!(player.delivers_at(at(last + 2_000)), "{buffer:?}: a block since the last look");
            assert!(!player.delivers_at(at(last + 2_001)), "{buffer:?}: that look is as long ago as a stall");
        }
        type Flag = fn(&crate::Fault) -> &std::sync::atomic::AtomicBool;
        let flags: [Flag; 4] = [|f| &f.failed, |f| &f.gone, |f| &f.reset, |f| &f.driver_stalled];
        for flag in flags {
            let (player, _access, _clock) = Player::prepare(Arc::new(Session::default()), 48_000, transit_model::IoMap::default()).unwrap();
            assert!(player.silent && player.delivers_at(at(0)), "without a device the app is its own clock");
            flag(&player.fault).store(true, Ordering::Release);
            assert!(!player.delivers_at(at(0)));
        }
    }
}
