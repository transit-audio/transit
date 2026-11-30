//! ADR 0059 R1-b through the Resonator itself: the shared acceptance scenarios
//! (`instrument_queue/builtin_tests.rs`) read its own key, pedal and controller state.

use super::*;
use crate::plugins::instrument_queue::builtin_tests::{self as scenarios, Probe, View};

fn make() -> ResonatorInstrument {
    let mut r = ResonatorInstrument::new();
    r.prepare(48_000.0, 512, 2);
    r
}

impl Probe for ResonatorInstrument {
    fn holds(&self, key: u8) -> bool {
        self.held.get(usize::from(key)).copied().unwrap_or(false)
    }

    fn kept(&self, key: u8) -> bool {
        self.pedalled.get(usize::from(key)).copied().unwrap_or(false)
    }

    fn pedal_down(&self) -> bool {
        self.sustain
    }

    fn bend_wheel(&self) -> (f32, f32) {
        (self.bend, self.wheel)
    }

    fn queue(&self) -> View<'_> {
        scenarios::view(&self.events)
    }
}

#[test]
fn two_voices_of_one_key_end_at_a_full_allowance() {
    scenarios::two_voices_of_one_key_end_at_a_full_allowance(make);
}

#[test]
fn a_full_ledger_refuses_the_next_start() {
    scenarios::a_full_ledger_refuses_the_next_start(make);
}

#[test]
fn the_panic_releases_without_a_reset_and_stop_resets() {
    scenarios::the_panic_releases_without_a_reset_and_stop_resets(make);
}

#[test]
fn identified_and_anonymous_releases_keep_their_pairing() {
    scenarios::identified_and_anonymous_releases_keep_their_pairing(make);
}

#[test]
fn safety_controllers_take_their_slots() {
    scenarios::safety_controllers_take_their_slots(make);
}

/// With the shaper on, whose envelopes follow a key held or kept by the pedal, so the release
/// is audible (without it, a released and a kept note sound alike).
#[test]
fn pedal_cycles_keep_the_note_to_the_third_release() {
    scenarios::pedal_cycles_keep_the_note_to_the_third_release(|| {
        let mut r = ResonatorInstrument::new();
        assert!(r.set_param("shaper", 1.0));
        r.prepare(48_000.0, 512, 2);
        r
    });
}

#[test]
fn one_frame_keeps_arrival_order() {
    scenarios::one_frame_keeps_arrival_order(make);
}

#[test]
fn capacity_cases_refuse_nothing() {
    scenarios::capacity_cases_refuse_nothing(make);
}

#[test]
fn releases_are_accepted_at_a_full_allowance() {
    scenarios::releases_are_accepted_at_a_full_allowance(make);
}

#[test]
fn omni_pairs_across_channels() {
    scenarios::omni_pairs_across_channels(make);
}

/// Storage per instance: the queue's items and the ledger (24-byte items: 59,544 + 18,304 bytes).
#[test]
fn storage_is_accounted() {
    assert_eq!(scenarios::storage_is_accounted(make, 24), 77_848);
}

#[test]
fn an_early_offset_note_starts_then_releases() {
    scenarios::an_early_offset_note_starts_then_releases(make);
}

#[test]
fn controllers_act_across_channels() {
    scenarios::controllers_act_across_channels(make);
}

#[test]
fn the_panic_cancels_a_queued_press_with_its_values() {
    scenarios::the_panic_cancels_a_queued_press_with_its_values(make);
}

#[test]
fn the_panic_settles_queued_releases_at_its_boundary() {
    scenarios::the_panic_settles_queued_releases_at_its_boundary(make);
}

#[test]
fn the_panic_keeps_unrelated_events_at_their_frames() {
    scenarios::the_panic_keeps_unrelated_events_at_their_frames(make);
}

#[test]
fn a_safety_controller_settles_a_queued_release() {
    scenarios::a_safety_controller_settles_a_queued_release(make);
}

#[test]
fn a_safety_controller_moves_queued_releases_with_their_payload() {
    scenarios::a_safety_controller_moves_queued_releases_with_their_payload(make);
}

#[test]
fn a_boundary_cancels_the_values_of_the_pedal_it_ends() {
    scenarios::a_boundary_cancels_the_values_of_the_pedal_it_ends(make);
}
