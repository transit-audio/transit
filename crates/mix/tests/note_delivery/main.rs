//! Note delivery: every note, pedal and controller reaches each instrument, rack member and note
//! reader on its frame, and every start gets exactly one release.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/pedal_edges.rs"]
mod pedal_edges;
#[path = "../common/pedal_values.rs"]
mod pedal_values;
#[path = "../support/reader_skip.rs"]
mod support;
#[path = "../common/voice_ids.rs"]
mod voice_ids;
#[path = "../common/voice_releases.rs"]
mod voice_releases;

mod clip_edit_releases;
mod filter_note_latency;
mod hosted_stage_engine;
mod insert_notes;
mod instrument_event_clips;
mod instrument_event_notes;
mod instrument_event_pedals;
mod instrument_event_retries;
mod instrument_events;
mod instrument_processing_error;
mod midi_effects;
mod owned_admission;
mod rack;
mod rack_tuner;
mod random_sequencer;
mod reader_generation;
mod reader_skip;
mod reader_skip_golden;
