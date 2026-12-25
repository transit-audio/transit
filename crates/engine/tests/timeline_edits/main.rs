//! Edits on the timeline: clips, selections, imports, the undo history and transport requests land where the
//! command says, as one undo step.

mod async_import;
mod consolidate_selection;
mod current_feet_frames_position;
mod edit_modes;
mod merge_at_cap;
mod place_source_rate;
mod session_transport;
mod split_to_mono;
mod transport_buttons;
mod trim_to_selection;
