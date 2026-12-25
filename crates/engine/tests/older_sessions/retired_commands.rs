//! Retirement removes inert commands from discovery and execution while old state stays readable (#734).

use serde_json::json;
use transit_engine::{Engine, EngineError, catalog, command_specs, find_command};

const RETIRED: &[&str] = &[
    "event.renumber_bars",
    "setup.midi_input_filter",
    "setup.midi_input_devices",
    "edit.tool",
    "edit.marker_lane_move_up",
    "edit.marker_lane_move_down",
    "edit.marker_lane_extend_up",
    "edit.marker_lane_extend_down",
    "view.ruler",
    "view.sub_counter",
    "track.pin",
    "options.quickpunch",
    "options.link_track_edit",
    "options.insertion_follows_playback",
    "options.mirrored_midi",
    "options.markers_follow_edit",
    "options.layered_editing",
    "options.countoff",
    "options.midi_merge",
    "options.pre_fader_metering",
    "options.destructive_record",
    "options.trackpunch",
    "options.scrolling",
    "options.keyboard_focus",
    "options.post_roll",
    "view.edit_comments",
    "view.edit_mic_preamps",
    "view.edit_instruments",
    "view.edit_inserts_ae",
    "view.edit_inserts_fj",
    "view.edit_sends_ae",
    "view.edit_sends_fj",
    "view.edit_io",
    "view.edit_object",
    "view.edit_realtime_properties",
    "view.edit_track_color",
    "view.edit_marker_controls",
    "view.edit_pinned_tracks",
    "view.edit_all",
    "view.edit_minimal",
    "view.ruler_timecode2",
    "view.ruler_markers2",
    "view.ruler_markers3",
    "view.ruler_markers4",
    "view.ruler_markers5",
    "view.ruler_all_markers",
    "view.ruler_all",
    "view.ruler_minimal",
    "view.ruler_tempo_editor",
    "view.ruler_key_staff",
    "view.marker_track_lane",
    "view.marker_ruler_lines",
    "view.marker_folder_lines",
    "view.marker_ruler_lane_color",
    "view.marker_track_lane_color",
    "view.midi_input_display",
    "view.midi_editor_clip_effects",
    "view.clip_sync_point",
    "view.clip_processing_state",
    "view.clip_name",
    "view.clip_channel_name",
    "view.clip_scene_take",
    "view.clip_rating",
    "view.clip_overlap_shadows",
    "view.clip_transparency",
    "view.clip_overwrite_indicator",
    "view.clip_copy_move_indicators",
    "view.clip_gain_line",
    "view.clip_gain_info",
    "view.clip_effects_status",
    "view.clip_ara_note_overlay",
    "view.clip_time_current",
    "view.clip_time_original",
    "view.clip_time_user",
    "view.clip_time_none",
    "view.clip_all_channels",
    "view.waveform_overlapped_crossfades",
    "view.automation_trim_playlist",
    "view.automation_composite_playlist",
    "view.expanded_sends_all",
    "view.expanded_sends_none",
    "view.expanded_send_a",
    "view.expanded_send_b",
    "view.expanded_send_c",
    "view.expanded_send_d",
    "view.expanded_send_e",
    "view.expanded_send_f",
    "view.expanded_send_g",
    "view.expanded_send_h",
    "view.expanded_send_i",
    "view.expanded_send_j",
    "view.track_number",
    "view.track_transcription_lane",
    "view.transport_counters",
    "view.transport_midi_controls",
    "view.transport_synchronization",
    "view.transport_ableton_link",
    "view.transport_output_meters",
    "view.transport_expanded",
    "track.object",
    "options.destructive_punch",
    "options.transport_online",
    "options.dynamic_transport",
    "options.marker_target_follows_selection",
    "options.midi_thru",
    "options.auto_spot_clips",
    "options.keyboard_lock",
    "options.calibration_mode",
    "options.midi_live_mode",
    "options.low_latency_monitoring",
    "setup.hardware",
    "setup.disk_allocation",
    "setup.peripherals",
    "setup.external_timecode_offset",
    "setup.midi_studio",
    "setup.midi_beat_clock",
    "setup.transcription_settings",
    "file.get_info",
    "edit.snap_to_grid",
];

const RETIRED_MENUS: &[&str] = &[
    "Event > Renumber Bars...",
    "Setup > MIDI > MIDI Input Filter...",
    "Setup > MIDI > MIDI Input Devices...",
    "Edit > Selection > Move Edit Selection To Marker Lane Above",
    "Edit > Selection > Move Edit Selection To Marker Lane Below",
    "Edit > Selection > Extend Edit Selection To Marker Lane Above",
    "Edit > Selection > Extend Edit Selection To Marker Lane Below",
    "View > Rulers > Rulers",
    "Options > QuickPunch",
    "Options > Link Track and Edit Selection",
    "Options > Insertion Follows Playback",
    "Options > Mirrored MIDI Editing",
    "Options > Markers Follow Edit",
    "Options > Layered Editing",
    "Options > Pre-Fader Metering",
    "Options > Destructive Record",
    "Options > TrackPunch",
    "Options > Edit Window Scrolling > Edit Window Scrolling",
    "View > Edit Window Views > Comments",
    "View > Edit Window Views > Mic Preamps",
    "View > Edit Window Views > Instruments",
    "View > Edit Window Views > Inserts A-E",
    "View > Edit Window Views > Inserts F-J",
    "View > Edit Window Views > Sends A-E",
    "View > Edit Window Views > Sends F-J",
    "View > Edit Window Views > I/O",
    "View > Edit Window Views > Object",
    "View > Edit Window Views > Real-Time Properties",
    "View > Edit Window Views > Track Color",
    "View > Edit Window Views > Marker Controls",
    "View > Edit Window Views > Pinned Tracks",
    "View > Edit Window Views > All",
    "View > Edit Window Views > Minimal",
    "View > Rulers > Timecode 2",
    "View > Rulers > Markers 2",
    "View > Rulers > Markers 3",
    "View > Rulers > Markers 4",
    "View > Rulers > Markers 5",
    "View > Rulers > All Marker Rulers",
    "View > Rulers > All",
    "View > Rulers > Minimal",
    "View > Rulers > Tempo > Tempo Editor",
    "View > Rulers > Key Signature > Key Signature Staff",
    "View > Marker Displays > Track Lane",
    "View > Marker Displays > Ruler Lines",
    "View > Marker Displays > Folder Lines",
    "View > Marker Displays > Ruler Lane Color",
    "View > Marker Displays > Track Lane Color",
    "View > Other Displays > MIDI Input Display",
    "View > Other Displays > Lower Dock > MIDI Editor > Clip Effects",
    "View > Clip > Sync Point",
    "View > Clip > Processing State",
    "View > Clip > Name",
    "View > Clip > Channel Name",
    "View > Clip > Scene And Take",
    "View > Clip > Rating",
    "View > Clip > Overlap Shadows",
    "View > Clip > Transparency",
    "View > Clip > Overwrite Indicator",
    "View > Clip > Copy/Move Indicators",
    "View > Clip > Clip Gain Line",
    "View > Clip > Clip Gain Info",
    "View > Clip > Clip Effects Status",
    "View > Clip > ARA Note Overlay",
    "View > Clip > Current Time",
    "View > Clip > Original Time Stamp",
    "View > Clip > User Time Stamp",
    "View > Clip > No Time",
    "View > Clip > Display on All Channels",
    "View > Waveforms > Overlapped Crossfades",
    "View > Automation > Trim Playlist",
    "View > Automation > Composite Playlist",
    "View > Expanded Sends > All",
    "View > Expanded Sends > None",
    "View > Expanded Sends > Send A",
    "View > Expanded Sends > Send B",
    "View > Expanded Sends > Send C",
    "View > Expanded Sends > Send D",
    "View > Expanded Sends > Send E",
    "View > Expanded Sends > Send F",
    "View > Expanded Sends > Send G",
    "View > Expanded Sends > Send H",
    "View > Expanded Sends > Send I",
    "View > Expanded Sends > Send J",
    "View > Track Number",
    "View > Track Transcription Lane",
    "View > Transport > Counters",
    "View > Transport > MIDI Controls",
    "View > Transport > Synchronization",
    "View > Transport > Ableton Link",
    "View > Transport > Output Meters",
    "View > Transport > Expanded",
    "Options > DestructivePunch",
    "Options > Transport Online",
    "Options > Dynamic Transport",
    "Options > Marker Target Follows First Selected Track",
    "Options > MIDI Thru",
    "Options > Auto-Spot Clips",
    "Options > Edit/Tool Mode Keyboard Lock",
    "Options > Calibration Mode",
    "Options > MIDI Live Mode",
    "Options > Low Latency Monitoring",
    "Setup > Hardware...",
    "Setup > Disk Allocation...",
    "Setup > Peripherals...",
    "Setup > External Timecode Offset...",
    "Setup > MIDI > MIDI Studio...",
    "Setup > MIDI > MIDI Beat Clock...",
    "Setup > Transcription Settings...",
    "File > Get Info...",
    "Options > Edit Window Scrolling > No Scrolling",
    "Options > Edit Window Scrolling > After Playback",
    "Options > Edit Window Scrolling > Page",
    "Options > Edit Window Scrolling > Continuous",
    "Options > Edit Window Scrolling > Center Playhead",
    "View > Rulers > Bars|Beats",
    "View > Rulers > Min:Secs",
    "View > Rulers > Timecode",
    "View > Rulers > Feet+Frames",
    "View > Rulers > Samples",
    "View > Rulers > Meter",
    "View > Rulers > Markers",
    "View > Rulers > Chord Symbols",
];

#[test]
fn retired_commands_are_not_advertised_or_executable() {
    let mut engine = Engine::default();
    let before = engine.session_arc();
    for &id in RETIRED {
        assert!(find_command(id).is_none(), "{id} is still discoverable");
        assert!(!command_specs().iter().any(|spec| spec.id == id));
        assert!(matches!(engine.execute(id, &json!({})), Err(EngineError::UnknownCommand(name)) if name == id));
        assert_eq!(engine.session(), before.as_ref());
    }
    for menu in RETIRED_MENUS {
        assert!(!catalog::catalog().contains(menu), "{menu} is still advertised");
    }
    assert!(engine.journal.is_empty());
}

#[test]
fn retired_setters_leave_legacy_session_settings_readable() {
    let mut session = transit_model::Session::default();
    let edit = &mut session.edit;
    edit.tool = transit_model::Tool::from_id("pencil").unwrap();
    edit.rulers = vec!["markers3".into(), "timecode2".into()];
    edit.sub_counter = Some(transit_time::TimeFormat::Timecode);
    edit.quickpunch = true;
    edit.link_track_edit = true;
    edit.insertion_follows_playback = true;
    edit.mirrored_midi = true;
    edit.markers_follow_edit = true;
    edit.layered_editing = true;
    edit.countoff = true;
    edit.midi_merge = true;
    edit.pre_fader_metering = true;
    edit.record_mode = "trackpunch".into();
    edit.scrolling = "continuous".into();
    edit.keyboard_focus = "groups".into();
    edit.post_roll = 123_456;
    for key in ["edit_view.comments", "view.clip.rating", "expanded_send.j", "object.1", "options.midi_thru", "midi.beat_clock", "edit.snap_to_grid"]
    {
        edit.set_flag(key, true);
    }
    for key in ["selection.marker_lane.top", "sync.external_offset", "peripherals.controller", "midi.beat_clock.offset"] {
        edit.values.insert(key.into(), 3.0);
    }
    for key in
        ["disk.root=Recordings", "disk.track.1=Vocals", "midi.studio.devices=Keys", "midi.beat_clock.destination=Synth", "transcription.language=en"]
    {
        edit.flags.insert(key.into());
    }
    let track = session.add_track(transit_model::TrackKind::Audio, transit_model::ChannelFormat::Mono, Some("Legacy"));
    session.track_mut(track).unwrap().pinned = true;
    let text = session.to_json().unwrap();
    let restored = transit_model::Session::from_json(&text).unwrap();
    assert_eq!(restored.edit, session.edit);
    assert!(restored.track(track).unwrap().pinned);
    let mut engine = Engine::new(restored);
    let before = engine.session_arc();
    for &id in RETIRED {
        assert!(matches!(engine.execute(id, &json!({})), Err(EngineError::UnknownCommand(_))));
    }
    assert_eq!(engine.session(), before.as_ref());
}
