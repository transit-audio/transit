//! ADR 0059 R1-b through the Macro Oscillator itself: the shared acceptance scenarios
//! (`instrument_queue/builtin_tests.rs`) read its own key, pedal and controller state.

use super::*;
use crate::plugins::instrument_queue::builtin_tests::{self as scenarios, Probe, View};

fn make() -> MacroOscillator {
    let mut m = MacroOscillator::new();
    m.prepare(48_000.0, 512, 2);
    m
}

impl Probe for MacroOscillator {
    fn holds(&self, key: u8) -> bool {
        self.slots.iter().any(|s| s.notes.holds(key))
    }

    fn kept(&self, key: u8) -> bool {
        self.slots.iter().any(|s| s.notes.contains(key) && !s.notes.holds(key))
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

    fn note_ons(&self) -> Option<u64> {
        Some(self.counter)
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

#[test]
fn pedal_cycles_keep_the_note_to_the_third_release() {
    scenarios::pedal_cycles_keep_the_note_to_the_third_release(make);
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
/// A voice stolen for a new note keeps its note owned (ADR 0059, R1-b: stealing frees no
/// reservation): with two voices, 60 is stolen by 64, struck again (it takes a voice back), and
/// its first note's late note-off leaves the re-struck note sounding until its own note-off.
#[test]
fn a_stolen_voice_keeps_its_note_owned() {
    let mut m = MacroOscillator::new();
    m.set_param("voices", 1.0);
    m.prepare(48_000.0, 512, 2);
    for (at, key) in [(0u32, 60u8), (24, 62), (48, 64)] {
        assert!(m.event(at, &scenarios::on(key, PluginEvent::NO_ID)));
    }
    scenarios::render(&mut m, scenarios::BLOCK, scenarios::BLOCK);
    assert!(!m.holds(60), "60's voice was stolen by 64");
    assert_eq!(m.events.ledger().outstanding(), 3, "the stolen note is still owned");
    assert!(m.event(0, &scenarios::on(60, PluginEvent::NO_ID)), "60 struck again");
    scenarios::render(&mut m, scenarios::BLOCK, scenarios::BLOCK);
    assert!(m.holds(60));
    assert!(m.event(0, &scenarios::off(60, PluginEvent::NO_ID)), "the stolen note's late note-off");
    scenarios::render(&mut m, scenarios::BLOCK, scenarios::BLOCK);
    assert!(m.holds(60), "the re-struck note sounds on: the late off closed the stolen note");
    assert!(m.event(0, &scenarios::off(60, PluginEvent::NO_ID)));
    scenarios::render(&mut m, scenarios::BLOCK, scenarios::BLOCK);
    assert!(!m.holds(60), "its own note-off ends it");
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
