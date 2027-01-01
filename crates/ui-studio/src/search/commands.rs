//! The commands Search lists: the menu bar's entries, each with the menu that holds it, its
//! shortcut, whether it can run now and what it does, all through the same calls as the menus.
//! `search_tests` fails when the menus gain an entry that is missing here.

use crate::StudioApp;
use crate::edit_tools::Tool;
use crate::shortcuts::Action as A;
use serde_json::json;

type Test = fn(&StudioApp) -> bool;

/// One command.
pub(crate) struct Command {
    pub label: &'static str,
    /// The menu that holds it.
    pub menu: &'static str,
    /// Other words that find it.
    pub also: &'static str,
    pub action: Option<A>,
    /// Whether it can run now; a command without one always can.
    pub enabled: Option<Test>,
    /// Whether it is on, for a command that switches something.
    pub on: Option<Test>,
    pub run: fn(&mut StudioApp, &egui::Context),
}

const fn cmd(menu: &'static str, label: &'static str, run: fn(&mut StudioApp, &egui::Context)) -> Command {
    Command { label, menu, also: "", action: None, enabled: None, on: None, run }
}

impl Command {
    const fn key(mut self, action: A) -> Self {
        self.action = Some(action);
        self
    }

    const fn when(mut self, enabled: Test) -> Self {
        self.enabled = Some(enabled);
        self
    }

    const fn on(mut self, on: Test) -> Self {
        self.on = Some(on);
        self
    }

    const fn also(mut self, words: &'static str) -> Self {
        self.also = words;
        self
    }

    /// Its name in the saved list of recent commands: a place in [`COMMANDS`] changes with every
    /// entry added before it.
    pub fn saved_name(&self) -> String {
        format!("{}/{}", self.menu, self.label)
    }

    pub fn available(&self, app: &StudioApp) -> bool {
        self.enabled.is_none_or(|f| f(app))
    }
}

/// A clip tool of the Edit menu: its own label, key and refusal.
const fn tool(label: &'static str, action: A, enabled: Test, run: fn(&mut StudioApp, &egui::Context)) -> Command {
    cmd("Edit", label, run).key(action).when(enabled)
}

fn history(a: &StudioApp) -> bool {
    a.history_disabled_reason().is_none()
}

fn editors(a: &StudioApp) -> bool {
    !a.ui.plugin_windows.is_empty()
}

fn clip_selected(a: &StudioApp) -> bool {
    !a.engine.session().edit.selected_clips.is_empty()
}

fn updates(a: &StudioApp) -> bool {
    a.update_check_unavailable().is_none()
}

fn tracks_chosen(a: &StudioApp) -> bool {
    !a.chosen_tracks().is_empty()
}

pub(crate) const COMMANDS: &[Command] = &[
    cmd("File", "New", |a, _| a.run_or_ask("session.new", json!({}))).key(A::New).also("session"),
    cmd("File", "Open…", |a, _| a.open_dialog()).key(A::Open).also("session"),
    cmd("File", "Open Most Recent", |a, _| a.open_most_recent()).key(A::OpenRecent).when(|a| !a.ui.recent_files.is_empty()).also("session"),
    cmd("File", "Clear Recent Files", |a, _| a.ui.recent_files.clear()).when(|a| !a.ui.recent_files.is_empty()).also("menu"),
    cmd("File", "Session Settings…", |_, ctx| crate::menus::open_session_settings(ctx)).also("preferences"),
    cmd("File", "Save", |a, _| {
        a.save();
    })
    .key(A::Save)
    .also("session"),
    cmd("File", "Save As…", |a, _| {
        a.save_as();
    })
    .key(A::SaveAs)
    .also("session"),
    cmd("File", "Export Audio…", |a, _| a.open_bounce()).key(A::Bounce).also("bounce render mixdown stems"),
    cmd("File", "Export DAWproject…", |a, _| a.open_dawproject_export()),
    cmd("File", "Quit", |a, _| a.request_close()).also("exit close"),
    cmd("Edit", "Undo", |a, _| drop(a.run("edit.undo", json!({})))).key(A::Undo).when(history),
    cmd("Edit", "Redo", |a, _| drop(a.run("edit.redo", json!({})))).key(A::Redo).when(history),
    cmd("Edit", "Cut", |a, _| drop(a.copy_selected(true))).key(A::Cut),
    cmd("Edit", "Copy", |a, _| drop(a.copy_selected(false))).key(A::Copy),
    cmd("Edit", "Paste at Cursor", |a, _| drop(a.paste_at_cursor())).key(A::Paste),
    cmd("Edit", "Duplicate", |a, _| drop(a.duplicate_selected())).key(A::Duplicate),
    cmd("Edit", "Split at Cursor", |a, _| drop(a.split_at_cursor())).key(A::Split).also("cut separate"),
    cmd("Edit", "Delete", |a, _| drop(a.delete_selected())).key(A::Delete).also("remove"),
    cmd("Edit", "Bounce Clips in Place", |a, _| a.open_bounce_clips()).when(clip_selected).also("render"),
    tool(Tool::Join.label(), A::Join, |a| a.clip_tool_blocked(Tool::Join).is_none(), |a, _| drop(a.run_clip_tool(Tool::Join))).also("glue merge"),
    tool(Tool::Crop.label(), A::Crop, |a| a.clip_tool_blocked(Tool::Crop).is_none(), |a, _| drop(a.run_clip_tool(Tool::Crop))),
    tool(Tool::TrimStart.label(), A::TrimStart, |a| a.clip_tool_blocked(Tool::TrimStart).is_none(), |a, _| drop(a.run_clip_tool(Tool::TrimStart))),
    tool(Tool::TrimEnd.label(), A::TrimEnd, |a| a.clip_tool_blocked(Tool::TrimEnd).is_none(), |a, _| drop(a.run_clip_tool(Tool::TrimEnd))),
    tool(
        Tool::NudgeEarlier.label(),
        A::NudgeEarlier,
        |a| a.clip_tool_blocked(Tool::NudgeEarlier).is_none(),
        |a, _| drop(a.run_clip_tool(Tool::NudgeEarlier)),
    ),
    tool(
        Tool::NudgeLater.label(),
        A::NudgeLater,
        |a| a.clip_tool_blocked(Tool::NudgeLater).is_none(),
        |a, _| drop(a.run_clip_tool(Tool::NudgeLater)),
    ),
    cmd("Edit", "Undo History", |a, _| a.ui.show_history = true).key(A::UndoHistory),
    cmd("Track", "Add Mono Audio Track", |a, _| drop(a.add_audio_track("mono"))).key(A::NewAudioTrack).also("new"),
    cmd("Track", "Add Stereo Audio Track", |a, _| drop(a.add_audio_track("stereo"))).also("new"),
    cmd("Track", "Add Instrument Track", |a, _| drop(a.add_track("instrument"))).key(A::NewInstrumentTrack).also("new"),
    cmd("Track", "Add MIDI Track", |a, _| drop(a.add_track("midi"))).also("new"),
    cmd("Track", "Add FX Channel", |a, _| drop(a.add_fx_channel())).also("new aux return effect"),
    cmd("Track", "New MIDI Clip at Cursor", |a, _| drop(a.new_midi_clip(None))).also("add"),
    cmd("Track", "Remove Unused Buses", |a, _| drop(a.remove_unused_busses()))
        .when(|a| !crate::mixer::orphan_busses(&a.engine.session_arc()).is_empty()),
    cmd("Track", "Rename", |a, _| {
        a.rename_selected();
    })
    .key(A::Rename),
    cmd("Track", "Bounce in Place", |a, _| a.open_bounce_in_place()).key(A::BounceInPlace).also("render"),
    cmd("Track", "Make Active", |a, _| crate::menus::set_active(a, true)).when(|a| crate::menus::activity(a) == (true, false)).also("enable"),
    cmd("Track", "Make Inactive", |a, _| crate::menus::set_active(a, false)).when(|a| crate::menus::activity(a) == (true, true)).also("disable"),
    cmd("Track", "Show Hidden Tracks…", |a, _| a.open_hidden_tracks()).when(|a| a.engine.session().tracks.iter().any(|t| t.hidden)),
    cmd("Track", "New Group Track", |a, _| drop(a.new_group_track())).also("add folder"),
    cmd("Track", "Group Tracks", |a, _| drop(a.group_selected())).key(A::Group).when(tracks_chosen),
    cmd("Track", "Group into Rack", |a, _| {
        let tracks = a.chosen_tracks();
        let _ = a.group_into_rack(&tracks);
    })
    .when(|a| a.rackable(&a.chosen_tracks())),
    cmd("Track", "Ungroup", |a, _| {
        let groups = a.ungroup_targets();
        let _ = a.ungroup(&groups);
    })
    .key(A::Ungroup)
    .when(|a| !a.ungroup_targets().is_empty()),
    cmd("Track", "Edit Group…", |a, _| {
        let tracks = a.chosen_tracks();
        let _ = a.edit_group(&tracks);
    })
    .when(tracks_chosen),
    cmd("Automation", "Thin after write", |a, _| a.ui.thin_after_write = !a.ui.thin_after_write).on(|a| a.ui.thin_after_write),
    cmd("Automation", "Thin Focused Track", |a, _| drop(a.thin_focused())).when(|a| a.focus_track().is_some_and(|t| !a.pass_on(t))),
    cmd("View", "Browser", |a, _| a.ui.browser.show = !a.ui.browser.show).key(A::ToggleBrowser).on(|a| a.ui.browser.show).also("files"),
    cmd("View", "Mixer", |a, _| crate::menus::toggle_mixer(&mut a.ui)).key(A::ToggleMixer).on(|a| a.ui.show_mixer),
    cmd("View", "Devices", |a, _| crate::menus::toggle_devices(&mut a.ui)).key(A::ToggleDevices).on(|a| a.ui.show_devices),
    cmd("View", "Full Mixer Window", |a, _| a.ui.mixer_full = !a.ui.mixer_full).key(A::FullMixer).on(|a| a.ui.mixer_full),
    cmd("View", "Increase All Track Heights", |a, _| drop(a.run("track.height_zoom", json!({"direction": "in"})))).key(A::TrackHeightIn),
    cmd("View", "Decrease All Track Heights", |a, _| drop(a.run("track.height_zoom", json!({"direction": "out"})))).key(A::TrackHeightOut),
    cmd("View", "Reset Track Heights", |a, _| drop(a.run("track.height_reset", json!({})))),
    cmd("View", "Show Grid Lines", |a, _| drop(a.run("view.grid_lines", json!({})))).on(|a| a.engine.session().edit.grid_lines),
    cmd("View", "Grid Over Clips", |a, _| drop(a.run("view.grid_over_clips", json!({})))).on(|a| a.engine.session().edit.grid_over_clips),
    cmd("View", "Zoom Interface In", |a, ctx| a.set_interface_zoom(ctx, a.ui.ui_zoom * 1.1)).key(A::ZoomInterfaceIn).also("scale size"),
    cmd("View", "Zoom Interface Out", |a, ctx| a.set_interface_zoom(ctx, a.ui.ui_zoom / 1.1)).key(A::ZoomInterfaceOut).also("scale size"),
    cmd("View", "Reset Interface Zoom", |a, ctx| a.set_interface_zoom(ctx, 1.0)).key(A::ResetInterfaceZoom).also("scale size"),
    cmd("View", "Interface Zoom 100%", |a, ctx| a.set_interface_zoom(ctx, 1.0)).on(|a| (a.ui.ui_zoom - 1.0).abs() < 0.001).also("scale size"),
    cmd("View", "Interface Zoom 125%", |a, ctx| a.set_interface_zoom(ctx, 1.25)).on(|a| (a.ui.ui_zoom - 1.25).abs() < 0.001).also("scale size"),
    cmd("View", "Interface Zoom 150%", |a, ctx| a.set_interface_zoom(ctx, 1.5)).on(|a| (a.ui.ui_zoom - 1.5).abs() < 0.001).also("scale size"),
    cmd("View", "Interface Zoom 175%", |a, ctx| a.set_interface_zoom(ctx, 1.75)).on(|a| (a.ui.ui_zoom - 1.75).abs() < 0.001).also("scale size"),
    cmd("View", "Interface Zoom 200%", |a, ctx| a.set_interface_zoom(ctx, 2.0)).on(|a| (a.ui.ui_zoom - 2.0).abs() < 0.001).also("scale size"),
    cmd("Options", "Low Latency", |a, _| drop(a.run("options.low_latency", json!({})))).when(|a| !a.record_engaged()).on(|a| a.ui.low_latency),
    cmd("Options", "Middle C as C3", |a, _| drop(a.run("options.middle_c", json!({"value": "C3"})))).on(|a| a.ui.middle_c.label() == "C3"),
    cmd("Options", "Middle C as C4", |a, _| drop(a.run("options.middle_c", json!({"value": "C4"})))).on(|a| a.ui.middle_c.label() == "C4"),
    cmd("Window", "MIDI Monitor", |a, _| drop(a.run("window.midi_monitor", json!({"value": !a.ui.midi_monitor.open}))))
        .on(|a| a.ui.midi_monitor.open),
    cmd("Window", "MIDI Mappings", |a, _| drop(a.run("window.midi_mappings", json!({"value": !a.ui.midi_mappings.open}))))
        .on(|a| a.ui.midi_mappings.open)
        .also("learn controller"),
    cmd("Window", "Plug-in Windows Follow transit", |a, _| drop(a.run("window.editors_follow", json!({"value": !a.ui.editors_follow}))))
        .on(|a| a.ui.editors_follow),
    cmd("Window", "Close All Editors", |a, _| drop(a.run("window.close_editors", json!({})))).when(editors),
    cmd("Window", "Collapse All Editors", |a, _| drop(a.run("window.collapse_editors", json!({})))).when(editors),
    cmd("Window", "Expand All Editors", |a, _| drop(a.run("window.expand_editors", json!({})))).when(editors),
    cmd("Transport", "Play / Stop", |a, _| drop(a.run("transport.toggle", json!({})))).key(A::PlayStop),
    cmd("Transport", "Record", |a, _| drop(a.run("transport.record", json!({})))).key(A::Record),
    cmd("Transport", "Return to Zero", |a, _| drop(a.run("transport.rtz", json!({})))).key(A::ReturnToZero).also("start beginning"),
    cmd("Transport", "Cycle", |a, _| {
        let on = a.engine.session().edit.loop_playback;
        let _ = a.run("options.loop_playback", json!({"value": !on}));
    })
    .key(A::Cycle)
    .on(|a| a.engine.session().edit.loop_playback)
    .also("loop"),
    cmd("Transport", "Set Cycle to Selection", |a, _| drop(a.run("transport.cycle_to_selection", json!({})))).key(A::CycleToSelection).also("loop"),
    cmd("Transport", "Clear Loop", |a, _| crate::loopbar::clear(a)).when(|a| !a.engine.session().edit.loop_range.is_empty()).also("cycle"),
    cmd("Transport", "Count-in", |a, _| a.ui.count_in = !a.ui.count_in).on(|a| a.ui.count_in),
    cmd("Audio", "Audio Devices…", |a, _| a.open_audio_devices()).also("settings interface buffer latency midi"),
    cmd("Audio", "Reconnect Device", |a, _| a.reconnect_audio_devices())
        .when(|a| !a.record_engaged_flag() && (a.player.is_some() || a.audio_devices.fake.is_some())),
    cmd("Audio", "Monitor Armed Tracks", |a, _| drop(a.run("options.monitor_armed", json!({})))).on(|a| a.ui.monitor_armed),
    cmd("Audio", "Scan Plug-ins", |_, _| crate::plugin_scan::rescan()).also("plugins vst clap"),
    cmd("Help", "Keyboard Shortcuts", |a, _| a.ui.show_shortcuts = true).also("keys"),
    cmd("Help", "Info Panel", |a, _| a.help.toggle()).key(A::ToggleInfo).on(|a| a.help.open),
    cmd("Help", "Check for Updates…", |a, _| drop(a.run("help.check_updates", json!({})))).when(updates).also("version"),
    cmd("Help", "Check for New Versions on Launch", |a, _| a.ui.check_for_updates = !a.ui.check_for_updates)
        .when(updates)
        .on(|a| a.ui.check_for_updates)
        .also("update"),
    cmd("Help", "Debug Logging", |a, _| {
        let on = a.services.log.as_ref().is_some_and(|l| l.debug());
        let _ = a.run("help.debug_logging", json!({"on": !on}));
    })
    .when(|a| a.services.log.is_some())
    .on(|a| a.services.log.as_ref().is_some_and(|l| l.debug())),
    cmd("Help", "About transit…", |a, _| a.about.open = true).also("version"),
];
