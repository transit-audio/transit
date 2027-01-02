//! The SoundCraft session document.
//!
//! A [`Session`] is pure data: tracks with playlists of clips, the mixer (inserts, sends, routing,
//! automation), tempo/meter, memory locations and groups. Audio sample data lives in
//! [`SourcePool`] behind `Arc`s, so cloning a session for undo is cheap.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod audio_from;
mod automation;
pub mod b64;
mod clip;
mod clip_map;
pub mod device_pages;
#[cfg(test)]
mod device_pages_tests;
pub mod fade_law;
mod frozen_recording;
pub mod gain_lane;
pub use frozen_recording::FrozenRecording;
pub mod disk;
mod ids;
mod input_map;
mod io_map;
pub mod legacy;
pub mod legacy_effects;
pub mod legacy_mapping;
pub mod legacy_sampler;
pub mod legacy_synth;
pub use legacy_synth::DEFAULT_INSTRUMENT;
mod markers;
mod meter_notes;
mod midi_effect;
mod midi_input;
mod midi_map;
pub mod midi_transport;
pub use midi_transport::{TransportControl, TransportPrefs, TransportProfiles};
mod midi_output;
mod midi_route;
pub mod midi_sync;
pub use midi_sync::SyncPrefs;
mod mixer;
pub mod pad_notes;
pub mod parts_file;
#[cfg(test)]
mod pre_count_tests;
mod rack;
mod route_graph;
pub mod sampler_fades;
pub mod sampler_groups;
pub mod sampler_loops;
pub mod sampler_patch;
pub mod sampler_portable;
mod sampler_validate;
pub use sampler_patch::SamplerPatch;
mod session;
pub mod slicing;
mod source;
mod takes;
mod track;
mod track_group;
mod unplaced_take;
pub use unplaced_take::{
    Capture, Completeness, KeptAudio, KeptFor, PassId, TakePart, TakePlacement, UnplacedTake, earlier_audio_file, refused_start_file,
};

pub use audio_from::{AudioFrom, AudioRouteState, EffectiveInput, OutputKey, SourceSlot};
pub use automation::{AutoParam, AutomationLane, AutomationMode, AutomationPoint};
pub use clip::{
    Clip, ClipContent, ClipGain, ClipLoop, Fade, FadeShape, MAX_STRETCH, MIN_CYCLE, MIN_STRETCH, WholeFades, clip_load_note, envelope_db,
    is_clip_load_note, snap_stretch,
};
pub use clip_map::{MAX_ANCHOR, new_clip_domain_problem};
pub use device_pages::{DeviceRef, MAX_USER_PAGES, PagesError, UserPage};
pub use ids::{BusId, ClipId, GroupId, MarkerId, SourceId, TrackId};
pub use input_map::{InputMap, adopt_input, adopt_input_ports};
pub use io_map::{
    Alignment, ExternalLatency, ExternalLookup, ExternalSource, HardwareLatency, InputUnavailable, IoDirection, IoError, IoMap, IoPath, LatencyHint,
    MAX_DEVICE_CHANNELS, MAX_PATH_WIDTH, SYSTEM_AUDIO_PATH, converter_term, default_input_paths, hint_alignment, input_channel, is_system_audio,
    live_input_channel, manual_hint, measured_hint, rate_hint, resolve_input,
};
pub use markers::{Group, MarkerKind, MemoryLocation};
pub use meter_notes::{is_meter_status_note, meter_note_to_show};
pub use midi_effect::{MAX_MIDI_EFFECTS, MIDI_EFFECT_SLOT, MidiEffectSlot};
pub use midi_input::{MidiInput, MidiPort};
pub use midi_map::{Control, ControlTarget, MapMode, Mapping, MappingSet, MidiSource, Resolved, Scope, SourceKind, Strip, resolve};
pub use midi_output::{MAX_MIDI_OUT_OFFSET_MS, MidiOutChannel, MidiOutPort, MidiOutput, device_name, device_of_id, same_midi_device};
pub use midi_route::{
    HARDWARE_NOT_YET, MidiFrom, RouteState, destination_problem, destination_refusal, freeze_refusal, new_hardware_route, route_load_notes,
    sends_to_hardware, source_problem, source_refusal, takes_route_refusal,
};
pub use mixer::{
    Bus, ChannelFormat, EXTERNAL_GAIN_DB, EXTERNAL_INSTRUMENT_PLUGIN, ExternalInstrument, Grab, HARDWARE_PLUGIN, HardwareInsert, INSERT_SLOTS,
    Insert, InsertUid, KeyFrom, KeySource, MAX_EXTERNAL_LATENCY_MS, Mixer, OutputPath, Placement, Route, SEND_SLOTS, SendSlot, Speaker, SurroundPan,
    Tap, fader_db_to_pos, fader_pos_to_db,
};
pub use rack::{
    MACRO_SLOT, MAX_RACK_MEMBERS, Macro, MacroMapping, ParamRange, RACK_MACROS, Rack, RackMember, Zone, macro_index, macro_param,
    shape as macro_shape,
};
pub use route_graph::{
    EdgeKind, HardwareConflict, Layering, RouteChange, RouteCycle, RouteEdge, RouteGraph, RouteNode, RouteScratch, describe_cycle,
    disable_hardware_conflicts, hardware_conflict, hardware_problem, new_cycle, new_hardware_problem, would_create_cycle, would_create_cycle_all,
};
pub use session::{
    BUNDLE_EXTENSION, BitDepthSetting, EditMode, EditState, FEET_FRAMES_START, MAX_COMMENT_CHARS, MAX_NAME_CHARS, SESSION_EXTENSION, Session,
    SessionError, SessionId, Tool, UNPLACED_NOTE, ZoomState, ZoomToggle, counted, is_session_file, limit_name, plural, truncate_chars, unknown_needs,
    unknown_needs_note,
};
pub use source::{Source, SourceAudio, SourcePool};
pub use takes::{StackTake, TakeStack, same_material};
pub use track::{Frozen, Playlist, TRACK_COLORS, Track, TrackHeight, TrackKind};

pub use transit_time as time;
