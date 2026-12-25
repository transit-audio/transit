# UI

`crates/ui-studio` is transit's UI, and the only one: the legacy upstream UI crate was removed in #177.
UI code follows the same no-panic rule (`#![deny(clippy::unwrap_used, ...)]` in `lib.rs`).

## Vertical track zoom (ADR 0044)

`arrange/geometry.rs` owns `RowGeo`: per-track main heights, proportional take and automation
lane heights, cumulative tops and total stack heights. Headers end at the main height;
clips, recording overlays, lane headers, drop targets and scroll bounds use this geometry.
`arrange/track_height.rs` owns transient `HeightGesture` state and the bounded raw-wheel
accumulator. Geometry reads the preview; session queries continue to read committed heights.

`frame_logic.rs` owns frame and command dispatch. `before_height_command` flushes a changed
preview before ordinary UI commands. What the command changes decides, not where it comes from
(#847, ADR 0044's amendment proposed 2026-12-22), so a controller, a plug-in's editor or an
automation pass cannot cut a drag short:

| Command | The height gesture |
|---|---|
| A value (`value_change`: faders, pans, sends, trims, device parameters, macros, `automation.*`) | Goes on |
| Mute, solo, record arm, `transport.*`, Cycle, and the commands that only play or silence (`performance`, `PLAYBACK`) | Goes on |
| A query | Goes on |
| Tracks added, deleted, moved, grouped; zoom and scroll; another height command | Is committed first |
| Anything else: undo, save, selection, going to a marker, clip and note edits, devices, the automation mode | Is committed first |
| `session.new`, `open`, `close`, `revert` | Is dropped |

A new command that only changes a value belongs in `value_change`, one that only plays or silences
in `PLAYBACK`. Some things the app does by itself go around the boundary: `run_follow_up` selects a
placed take, a pass writes its points with `execute_merged`, and paging after the playhead and
scrolling back to a take's count-in pickups use `execute`. `query` takes every command that is
neither journaled, undoable nor a view command for a query, and five that write are registered so:
`file.commit_import`, `mix.insert_state`, `plugin.state_values`, `plugin.preset_save` and
`mix.sampler_kit_save`. They leave the gesture going today, so an import that finishes during a drag
adds its track while the drag goes on. `commit_height_preview` takes the gesture out of UI state
before executing one ordinary `track.height`; no-op and refusal never retry. Input boundaries use
pointer, modifier and focus events, without timers.
`automation/lane_height.rs` owns finite base validation and conversion between displayed
lane height and its transient base; `auto_lanes` and `auto_shown` retain their serde skips.

## Conventions

- **Shortcuts:** one table, `TABLE` in `crates/ui-studio/src/shortcuts.rs`. Handlers take their keys
  from the table, never from raw key reads. Tests enforce it:
  `every_handler_takes_its_keys_from_the_table` and
  `every_table_row_is_reachable_and_no_looser_row_shadows_it` in
  `crates/ui-studio/src/slice5_tests.rs`. Menus and Help > Keyboard Shortcuts render from the table.
- **Icons:** Lucide icons through `crates/ui-studio/src/icons.rs`, colored by theme token. The glyph
  guard `symbols_are_icons_not_text_glyphs` fails the build on a symbol typed as text.
- **Theme tokens:** every color comes from `TOKENS` in `crates/ui-studio/src/theme.rs` (dark and
  light sets, flat style). No literal colors in widgets.
- **Commands:** the UI calls `engine.execute` (`commands.md`); it does not edit the session
  directly.
- **Device lifetime:** `crates/ui-studio/src/audio_connection.rs` is the boundary; tests use
  `FakeConnection` to script devices without hardware (`audio_devices_tests.rs`).
- **Long work** (plug-in scan, import) runs off the UI thread. Known gap: a heavy plug-in create can
  still block it (`../../known-issues/README.md`).
- **Transport wait:** Play draws muted and pulses, with the reason as its tooltip, while a Play request is pending or a plug-in is still loading (`transport_wait()` in `transport.rs`, derived from `player_requests.play` and `Player::any_loading`). Clicks while pending are ignored; Stop cancels. The pulse reads as "about to start", so it stops (steady muted) while the wait is on a plug-in that is slow to load or not responding, and the tooltip names it ("Waiting for X to load (slow)" / "X not responding: it loads when the plug-in host returns").
- Known issue: `audio_devices_io.rs` reads Enter directly (`key_pressed`) in the rename field; it predates the shortcut gate's scan list and should move to a table row.
- **Loop handle** (`arrange.rs`, ADR 0019): drag the header's upper right. Modifiers: Shift no snap, Alt independent copies (Repeat), Ctrl/Cmd overwrite. Without Ctrl/Cmd a longer loop and its ghosts stop at the next clip; with it the clips under the new span are trimmed or removed (shaded while dragging; an edit-locked clip still stops it) in the same `clip.loop_to` undo step (`overwrite: true`). Shift is already no snap, so overwrite is on Ctrl/Cmd.
- **Devices row height** (`devices.rs`, #96): adaptive. `pane_height` is the tallest card's height (each card reports `card_size`; stock cards 116 pt, the External Instrument's `CARD_H`) plus the lane padding, never less than `PANE_H`. A card paints only inside its rect and has a minimum width (the External Instrument's `CARD_W`); the lane scrolls horizontally past the panel width as before.
- **Confirmations:** an action that destroys something the user cannot undo (deleting a plug-in
  preset) asks through `Services::confirm`, a `Fn(&str) -> bool` in the `Services` struct that the
  app injects (`crates/ui-studio/src/lib.rs`; the app's is a yes/no `rfd::MessageDialog` in
  `apps/transit/src/main.rs`). With `confirm` unset the action is refused with a status line, so
  nothing runs unasked. Tests supply a stub that records the question and answers
  (`plugin_header_tests.rs`); a test never opens a real dialog.
- **MIDI Monitor:** Window > MIDI Monitor (`window.midi_monitor`) and the transport bar's MIDI light; see `midi-monitor.md`.
- **Mixer ordering** (`mixer.rs`, #86): visible Aux strips (bus and FX returns) form a separate
  block after the other tracks, with a divider when both blocks are present. Each block keeps
  session order; routing folders remain inline with their member tracks. Hidden tracks and
  collapsed members remain omitted. The divider scrolls with the strips; Master stays pinned
  right. This changes only mixer presentation, never arranger order, routing or strip controls.
- Strings are American English.

## Clip fades and crossfades

Issue #63; code in `crates/ui-studio/src/fades.rs` (gestures) and `crates/model/src/clip.rs` (data).

- **Data:** an audio `Clip` has `fade_in` and `fade_out`, each a `Fade { len, shape, curvature }`.
  `len` is samples, clamped to the clip's length; `shape` is Linear, Equal Power (the default), S-Curve,
  Exponential or Logarithmic; `curvature` is a bend from -1 to 1, and zero keeps the shape exact.
  A fade of length 0 is no fade.
- **Gain:** `Fade::gain` is the one envelope the engine renders and the arranger draws; a fade-out
  uses `gain(1 - t)`. There is no separate crossfade object.
- **Crossfade:** a range across an abutting boundary (`ops::create_fades`, `edit.fades_create`) sets
  the earlier clip's fade-out and the later clip's fade-in over the overlap, extending each clip
  into the other's side by its unused source handle. Removing the fades trims overlapping
  neighbors back to the midpoint.
- **Gestures** (one undo step each): drag a top-corner handle inward for the length (Shift: no snap),
  Alt-drag to bend the curve, click for the shape menu, double-click to reset, drag to zero to
  remove. Dragging a fade across an abutting neighbor creates a crossfade; crossfade edges adjust
  both sides. The automatic crossfade preference is #72.
- Looped clips: fades follow the arrangement bounds, not each cycle ([ADR 0019](../../adr/0019-clip-internal-loops.md)).

## Tests

`crates/ui-studio/src/*_tests.rs` and `crates/ui-studio/tests/`. A UI feature needs a test through
the real handler, not only a unit test of a helper.

## Piano roll and looped clips (#137)

Logic and Live agree on the model: the editor shows the clip's own content, the loop cycle, with a
loop-end marker; edits change every repeat. Logic dims the repeats as ghosts, Live shows none.
`keys.rs` follows that (ADR 0019). For a clip with a valid `ClipLoop` the roll's span
(`KeysLayout::clip_ticks`) is `0..loop.end` (the first pass, ticks from `transit_mix::loop_frame`,
the same frame playback uses), not the arrangement length. A line labeled "Loop end" marks `loop.end`;
a tint covers the one-shot lead-in before `loop.start`; `loop.end..length` shows the cycle's notes
(those starting in `loop.start..loop.end`) as dimmed ghosts (`arrange::GHOST_ALPHA`) with thin cycle
dividers. Ghosts take no input; editing, selection, drag, paste, step entry and the CC lanes work in
`0..loop.end`, and a note placed past `loop.end` is `outside` as past a clip end. The scroll range is
unbounded, so the repeats can be scrolled to. The ruler's end handle sits at the arrangement length and
changes `Clip::length`, not the cycle. The readout is "Clip length 1.00 bars, looped to 4.00"
(`clip_length_text`). Layout fields for tests: `looped_to_ticks`, `loop_cycle`, `lead_in_ticks`,
`loop_ghosts`. Notes at negative ticks after a start trim are unchanged: they belong to the intro and
get no ghost unless inside the cycle.

## Piano roll note length (#100)

Drag either note edge to resize; the start edge keeps the end fixed (bounded at tick zero).
Plain edge drags keep the grid minimum when snap is enabled; turning snap off also permits one
tick. Each gesture is one undo step. The preview paints the selected notes' lengths in ticks
beside the pointer. The header's selected-note inspector accepts an exact positive integer Length
in ticks, committed on Enter or focus loss; multiple selection disables it. Invalid values leave
the notes unchanged. Step entry still uses its step length.

Modifier precedence (Ableton convention), one table:

| Gesture | Result |
| --- | --- |
| Alt + drag on a note edge | resize without snap (one-tick minimum) |
| Alt + Shift + drag on a note body | move (Ctrl: copy) without snap; free move only |
| Alt + drag on a note body | velocity (vertical), as before #100 |
| Shift + drag on a note body | normal snapped move; in scale mode, the chromatic override (#77) |
| velocity lane drag | velocity |

Alt+Shift never triggers the scale-mode chromatic override: Shift counts as chromatic only when
Alt is not held. The hover text states the same table. Tests in `keys_tests.rs` drive these controls through
real UI frames with injected time.

## Key and scale (#115)

The key is a root plus one flat list of named scales, in Ableton Live 12's names and order
(`Scale::ALL` in `crates/midi/src/scale.rs`; Logic Pro agrees on the shape). Each scale is a 12-bit
interval mask, and every consumer (constrain, scale-mode entry and fold, group transpose, the MCP
`midi` commands) asks `KeyScale::contains`, so a degree is the next set bit of the mask: five tones
make an octave in Minor Pentatonic, six in Whole Tone, eight in Half-whole Dim. Sessions store the
kebab-case id (`minor-pentatonic`); `major` and `minor` from older sessions load unchanged. In the
Pitch menu the Root grid and the scrollable, type-to-filter scale list sit side by side as inline
widgets, with no drop-down nested in the menu, which closed it. The menu closes only on a click outside it.

## Cycle and the loop region

Turning Cycle on (`options.loop_playback`, from the transport button, the menu or the shortcut)
derives the region from the selection (#140), in the same undo step as the switch: the span of
the selected clips (earliest start to latest end), else a non-empty time selection, in both cases
even when a region exists (`options::selection_span`). With nothing selected an existing region is
reused; with none, four bars from the bar containing the playhead (the UI passes `at`), cut at the
end of the content when that lies ahead. Turning Cycle off leaves `loop_range`, so the next toggle
reuses it. `transport.cycle_to_selection` (Transport > Set Cycle to Selection, Cmd+L) applies the
same derivation without toggling Cycle and errors with a status message when nothing is selected.
While clips are selected, every Cycle On and Set Cycle to Selection takes the clips' span, so a region dragged on the loop bar is replaced on the next Cycle On unless the clips are deselected first (Escape or click empty space); Select All counts as a clip selection. A clip selection is not a point: the clips' union range.
`EditState::cycle_range()` still falls back to the selection for a session that arrives with Cycle
on and no region; playback reads it unchanged.

The ruler shows the stored `loop_range` (never the selection): tinted in the loop hue while Cycle
is on (with the edges down the lanes and `overlay` outside the loop), only the parked brace in the
strip while off, nothing without a region (#326, design README "The loop"). The block is live (`loopbar::block`, sharing
`loopbar::gesture` with the 8 px strip): edges resize, the body moves, double-click toggles Cycle,
all as one `transport.loop`. A plain click on the block, or anywhere else on the ruler, locates.

## Mixer strip readability (#102)

The pan rotary shared by audio, instrument and Aux strips derives its travel ring, center tick
and pointer from the painted strip background and the theme's readable ink. Their contrast
ratios stay at 3:1, 4.5:1 and 7:1 (within color quantization) for selected and normal strips in
both appearances. Sends currently use linear sliders and text readouts, not another rotary.
The insert overflow label occupies its own row above Add; when only one row fits, the label
is clipped before a reserved Add cell on the right. The device chain still exposes every insert.
Real UI paint tests in `tests.rs`
check the colors against the painted backgrounds and the overflow text bounds against Add.

## FX channels, sends and deselect (#145)

`StudioApp::add_fx_channel` calls `new_fx_channel(None, ..)`: bus and FX channel only, never a
send (Logic's new aux, Live's new return). The strip's "+ Send > New FX Channel..." is
`add_send(.., NEW_FX)`, which calls `new_fx_channel(Some(track), -12.0)`: channel and send as one
undo step. `deselect_all` (Escape, `A::SelectNone`) and `click_empty(None, ..)` (empty space below
the lanes) clear clip and track selection plus `ui.focus_track`, but not `ui.cursor_track`: the
edit cursor keeps its track, so Paste, Split at cursor and New MIDI Clip still work (Logic and
Live behave the same). Highlights (mixer strip, arrange header) read `chosen_track()`
(`ui.focus_track`, else the first selected track); `focus_track()` still falls back to
`cursor_track` for cursor-based commands and the device chain. A click on an empty part of a
track lane still selects that track.

## Audio Devices sections and pending changes (#107, #108)

The window has a left sidebar (Ableton's Preferences shape) with three sections, one visible at a
time and each with its own scroll: System (audio system, backend, devices, rate, buffer size,
calibration), I/O paths, and Hardware inserts (Measure). The status lines (open, backend and
recovery lines, notes, requested versus running) and the Apply, Revert, Reconnect and Rescan row
sit below the sections and show in all of them. Ctrl+Tab and Ctrl+Shift+Tab (Cmd on macOS) cycle
the sections. The last section is kept per machine as `audio_devices_section` in `ui.json`
(`UiState`), never in the session. The window is sized from the screen (at most 780 by 640 points)
so it fits 1366 by 768; the test lays it out there and checks every control of every section.

A draft that differs from the running choices is pending, and nothing is opened by drafting it:

- A different audio system or backend shows "Driver change pending: press Apply to switch to
  <name>."; a different sample rate shows its own line; any other difference a general one.
  Apply is highlighted while anything is pending. Revert and Escape (with no list open) restore the
  running choices.
- The device, rate and buffer lists come from the selected system's enumeration, taken when the
  window opens or on Rescan: cpal systems and the JACK port groups are listed without opening a
  stream. A native ASIO driver is described only while open, so the driver that runs is probed (off
  the UI thread) and any other chosen driver shows the standard rates and buffers marked "updates
  after Apply". Listing again for the new driver happens after Apply, never on a draft change.
- The "Requested N, running at M" line follows the running device and is not part of the draft.

## Info panel and help catalog (#178)

`crates/ui-studio/src/help/` is the in-app help: Ableton's Info View and Logic's Quick Help, toggled
with Shift+? (both agree; Help > Info Panel is the menu item). A widget registers the control it
draws with `help::hover(ui, &response, Id::X)`; the panel (bottom-left, drawn last in the frame) shows
the entry of the last control the pointer was over and keeps it when the pointer goes to the panel to
press More. Circled question marks (`help::header_button`) exist only on the diagnostics windows'
headers, where nothing can be hovered. The text lives in `docs/help/*.toml`, not in Rust: see
[`../../help/README.md`](../../help/README.md). `help/map.rs` maps the Callback Telemetry rows and
the pieces of the Audio Devices status lines to ids; `cargo xtask help` is the gate. With the panel
on, `ui.inspect` has a `help` object with the entry shown and `targets`, the rect of every help
target drawn last frame, which tests use to hover a figure.
