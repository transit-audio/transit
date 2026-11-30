//! ADR 0059 R1-b through the Sampler itself: the shared acceptance scenarios
//! (`instrument_queue/builtin_tests.rs`) read the core's own voices (the note each plays, whether
//! its key is down, whether the pedal keeps it) and controllers; and what the Sampler adds: every
//! note the core gets carries its ledger entry's native id, and a stolen voice keeps its note owned.

use super::*;
use crate::event::{Message, NoteId};
use crate::plugins::instrument_queue::builtin_tests::{self as scenarios, BLOCK, Probe, View, off, on, render};
use crate::{SampleBuffer, SampleSource};
use std::sync::Arc;
use transit_sampler_core::patch::{PlayMode, Playback, Zone};
use transit_sampler_core::playhead::{LoopMode, Region};

const SR: f32 = 48_000.0;

/// A core-path Sampler at 48 kHz whose one zone plays every key: a looped sawtooth source (so its
/// pitch, and a pitch bend, is audible) in Gate mode with a 40 ms release, so a held or kept voice
/// sounds and a released one plays its tail.
fn make() -> Sampler {
    let mut s = Sampler::new();
    s.set_param(OUTPUT_PARAM, 0.0);
    s.prepare(SR, 512, 2);
    let mut p = s.enable_core(7);
    let frames = 4_800u64;
    let saw: Vec<f32> = (0..frames).map(|n| (n % 100) as f32 / 200.0 - 0.25).collect();
    let source: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: SR, channels: vec![saw] });
    let region = Region::whole(0, frames).looped(LoopMode::Forward, 100, frames - 100);
    let playback = Playback { mode: PlayMode::Gate, release_ms: 40.0, ..Playback::zone() };
    let spec = PatchSpec { sources: vec![source], zones: vec![Some(Zone { playback, ..Zone::new(region) })], ..PatchSpec::default() };
    p.publish(spec).unwrap();
    // The first block adopts the generation.
    let mut io = vec![vec![0.0f32; 64]; 2];
    s.process(&mut io, 64);
    // The control side's end stays alive for the instance's life (the generation stays current).
    std::mem::forget(p);
    s
}

impl Sampler {
    fn path(&self) -> &CorePath {
        self.core.as_deref().unwrap()
    }
}

impl Probe for Sampler {
    fn holds(&self, key: u8) -> bool {
        self.path().core().note_voices().any(|(_, k, _, held, _)| k == key && held)
    }

    fn kept(&self, key: u8) -> bool {
        self.path().core().note_voices().any(|(_, k, _, held, sustained)| k == key && !held && sustained)
    }

    fn pedal_down(&self) -> bool {
        self.path().core().pedal_bend_wheel().0
    }

    fn bend_wheel(&self) -> (f32, f32) {
        let (_, bend, wheel) = self.path().core().pedal_bend_wheel();
        (bend, wheel)
    }

    fn queue(&self) -> View<'_> {
        scenarios::view(self.path().events().queue())
    }

    fn carries(&self) -> bool {
        false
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

/// The core pairs by the ledger: every note it gets carries its entry's native id, so with key 60
/// struck as voice 42 and then anonymously, the anonymous note-off releases the anonymous voice
/// and leaves voice 42 sounding, whatever ids the host used.
#[test]
fn the_core_gets_each_entrys_native_id() {
    let mut s = make();
    assert!(s.event(0, &on(60, 42)));
    assert!(s.event(1, &on(60, PluginEvent::NO_ID)));
    render(&mut s, BLOCK, BLOCK);
    let natives: Vec<i32> = s.queue().ledger.iter().map(|(_, e)| e.native).collect();
    let mut ids: Vec<i32> = s.path().core().note_voices().map(|(_, _, id, _, _)| id).collect();
    ids.sort_unstable();
    let mut want = natives.clone();
    want.sort_unstable();
    assert_eq!(ids, want, "each voice carries its entry's native id");
    let anonymous = s
        .queue()
        .ledger
        .iter()
        .find(|(_, e)| matches!(e.owner, crate::plugins::instrument_queue::ledger::Owner::Note { voice: PluginEvent::NO_ID, .. }))
        .map(|(_, e)| e.native)
        .unwrap();
    assert!(s.event(0, &off(60, PluginEvent::NO_ID)));
    render(&mut s, BLOCK, BLOCK);
    let held: Vec<i32> = s.path().core().note_voices().filter(|v| v.3).map(|v| v.2).collect();
    assert_eq!(held.len(), 1, "one voice still held");
    assert_ne!(held[0], anonymous, "the anonymous off released the anonymous voice");
}

/// A voice stolen for a new note keeps its note owned (ADR 0059, R1-b): its late note-off is
/// admitted into its entry and frees it, and leaves the voice that took the slot sounding.
#[test]
fn a_stolen_voice_keeps_its_note_owned() {
    let mut s = make();
    let voices = transit_sampler_core::VOICES;
    for k in 0..voices as u32 + 1 {
        assert!(s.event(0, &on(20 + k as u8, PluginEvent::NO_ID)));
    }
    render(&mut s, BLOCK, BLOCK);
    assert!(s.path().core().diagnostics().steals >= 1, "a voice was stolen");
    assert!(!s.holds(20), "the oldest note's voice was stolen");
    assert_eq!(s.queue().ledger.outstanding(), voices + 1, "the stolen note is still owned");
    assert!(s.event(0, &off(20, PluginEvent::NO_ID)), "its late note-off is admitted");
    render(&mut s, BLOCK, BLOCK);
    assert_eq!(s.queue().ledger.outstanding(), voices, "and frees its entry");
    assert!((1..=voices as u8).all(|k| s.holds(20 + k)), "every other note still sounds");
}

/// The legacy note and MIDI byte paths go through the same ledger: a note-on by `note_on`, its
/// pedal by raw bytes, a velocity-0 note-on by raw bytes as its release.
#[test]
fn the_legacy_paths_are_owned_too() {
    let mut s = make();
    s.note_on(0, 60, 100);
    s.midi(0, [0xB0, 64, 127]);
    render(&mut s, BLOCK, BLOCK);
    assert_eq!(s.queue().ledger.outstanding(), 2);
    s.midi(0, [0x90, 60, 0]);
    render(&mut s, BLOCK, BLOCK);
    assert!(s.kept(60), "the pedal keeps the released note");
    s.midi(0, [0xB0, 64, 0]);
    render(&mut s, BLOCK, BLOCK);
    assert!(!s.kept(60) && !s.holds(60));
    assert_eq!(s.queue().ledger.outstanding(), 0);
    let ev = PluginEvent { channel: 0, note_id: -1, message: Message::NoteOn { key: 61, velocity: 0, id: NoteId::NONE } };
    assert!(s.event(0, &ev), "a velocity-0 note-on of nothing is accepted as nothing");
    assert!(s.queue().len == 0);
}

/// Storage per instance: the queue's items and the ledger, and the span the queue is copied into
/// for the core (24-byte items: 59,544 + 18,304 bytes; the span 2,481 16-byte events, 39,696).
#[test]
fn storage_is_accounted() {
    assert_eq!(scenarios::storage_is_accounted(make, 24), 77_848);
    assert_eq!(std::mem::size_of::<transit_sampler_core::event::Event>(), 16);
    assert_eq!(make().path().events().span_capacity(), crate::plugins::instrument_queue::builtin::QUEUE);
}

/// A Sampler with one one-shot zone over every key (the whole source plays once per note-on).
fn make_one_shot() -> Sampler {
    let mut s = Sampler::new();
    s.set_param(OUTPUT_PARAM, 0.0);
    s.prepare(SR, 512, 2);
    let mut p = s.enable_core(7);
    let frames = 2_400u64;
    let source: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: SR, channels: vec![vec![0.25; frames as usize]] });
    let playback = Playback { mode: PlayMode::OneShot, ..Playback::zone() };
    let spec =
        PatchSpec { sources: vec![source], zones: vec![Some(Zone { playback, ..Zone::new(Region::whole(0, frames)) })], ..PatchSpec::default() };
    p.publish(spec).unwrap();
    let mut io = vec![vec![0.0f32; 64]; 2];
    s.process(&mut io, 64);
    std::mem::forget(p);
    s
}

/// The shared early-offset scenario through a one-shot zone (a Gate note started and released at
/// one frame renders nothing here, a one-shot plays whole).
#[test]
fn an_early_offset_note_starts_then_releases() {
    scenarios::an_early_offset_note_starts_then_releases(make_one_shot);
}

/// ADR 0059, Decision 1 keeps a zero-length note (a drum hit): a one-shot note-on at frame 100
/// whose note-off was given frame 50 plays the whole one-shot, as the note-on alone does.
#[test]
fn an_early_offset_one_shot_sounds() {
    let play = |off_at: Option<u32>| {
        let mut s = make_one_shot();
        assert!(s.event(100, &on(60, PluginEvent::NO_ID)));
        if let Some(at) = off_at {
            assert!(s.event(at, &off(60, PluginEvent::NO_ID)));
        }
        let out = render(&mut s, 4_096, BLOCK);
        assert_eq!(s.queue().ledger.outstanding(), usize::from(off_at.is_none()));
        out
    };
    let early = play(Some(50));
    let alone = play(None);
    assert!(early.iter().any(|x| *x != 0.0), "the one-shot sounds");
    assert!(early.iter().map(|x| x.to_bits()).eq(alone.iter().map(|x| x.to_bits())), "the whole one-shot, as the note-on alone");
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
