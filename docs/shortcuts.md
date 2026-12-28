# Keyboard shortcuts

**Help > Keyboard Shortcuts** lists every binding, grouped by scope, with a search field.
The keymap is defined in `crates/ui-studio/src/shortcuts.rs`. Ctrl means Cmd on macOS.
Global shortcuts apply anywhere unless a text field or dialog has the keyboard. An open menu or dropdown list
holds the keyboard as system menus do: no other shortcut acts until it closes (Escape closes it).

## Info panel

| Scope | Action | Keys |
|---|---|---|
| Global | Info Panel | Shift+? |

Ableton's Info View and Logic's Quick Help both use Shift+?. The panel sits bottom-left and explains the control or figure under the pointer, with its key and a More button for the docs page. Help > Info Panel does the same.

## Search

| Scope | Action | Keys |
|---|---|---|
| Global | Search | Ctrl+F, Ctrl+K |
| Search | Next Result | Down |
| Search | Previous Result | Up |
| Search | Take Result | Enter |
| Search | Close Search | Escape |

Ctrl+F or Ctrl+K puts the cursor in the search box of the transport bar. See the
[user guide](user-guide.md#search).

## Context menus

| Scope | Action | Keys |
|---|---|---|
| Global | Open Context Menu | Shift+F10 |

The context-menu gesture of Windows, GNOME and KDE: it opens the right-click menu of the control
that has the keyboard focus, under the control. Today that is **A** on a track header, whose menu
sets the track's automation mode. macOS has no such key; Ctrl-click or a right-click opens the menu
there.

## Device editors

| Scope | Action | Keys |
|---|---|---|
| Device editor | Close Editor | Escape |

Escape closes the device editor window you last clicked in or opened; a click outside every
editor window hands the keyboard back to the views. A value being typed in a knob's field, an open
list or a dialog keeps Escape for itself. **Window > Close All Editors** closes every editor.

## Sampler

| Scope | Action | Keys |
|---|---|---|
| Sampler | Clear pad | Delete, Backspace |
| Sampler | Audition slice | Space, Enter |
| Sampler | Cancel pad or zone drag | Escape |
| Sampler slices | Previous slice / Next slice | Left / Right |
| Sampler slices | Nudge marker earlier / later | Alt+Left / Alt+Right |
| Sampler slices | Nudge marker earlier / later ×10 | Alt+Shift+Left / Alt+Shift+Right |
| Sampler slices | Remove slice marker | Delete |
| Sampler slices | Cancel marker drag | Escape |
| Sampler instrument | Previous zone / Next zone | Left / Right |
| Sampler instrument | Zone above / Zone below | Up / Down |
| Sampler instrument | Nudge handle earlier / later | Alt+Left / Alt+Right |
| Sampler instrument | Nudge handle earlier / later ×10 | Alt+Shift+Left / Alt+Shift+Right |
| Sampler instrument | Remove zone | Delete |
| Sampler instrument | Make group | Enter |
| Sampler instrument | Cancel make group | Escape |

The focused Sampler's selected pad is cleared in one undo step. A text field, open menu, or
dialog keeps the keys for itself. Right-click a pad for **Clear pad** and, when it stores its
own note, **Reset note**. Escape during a pad drag cancels it and sends nothing (the pads stay
as they were); otherwise it closes the window as usual.

On the Slices view, Space or Enter plays the selected slice's pad at the piano roll's audition
velocity for as long as the key is held, while the Sampler window has the keyboard (the window
you last clicked); elsewhere Space plays the song and Enter returns to zero.

The Sampler slices keys act on the Slices view's bench under the same rule. Left and Right select
the previous and next slice. The nudges move the selected slice's start marker by one frame (ten
with Shift) in Manual, one undo step each. Delete removes the selected slice's start marker, never
the loop start. Escape cancels a marker drag in progress and sends nothing; otherwise it closes the
window as usual. The keys never reach the arrangement while the Slices view has the keyboard.

On the Instrument view, Escape cancels a key-map edge, root or waveform handle drag in progress
and sends nothing; otherwise it closes the window as usual. Left and Right select the zone beside
the selected one on the key map, Up and Down the next velocity layer over the same keys. The
nudges move the zone waveform's handle you last pressed (S until then) by one frame (ten with
Shift), one undo step each; a slice's handles stay locked. Delete asks before it removes the
selected zone (Undo brings it back); when the kit cannot lose that zone (a lower round-robin
alternative while a higher one exists), the question says so first. While the Group panel asks
about making a pad's zone a group, Enter answers Make group and Escape cancels without closing
the window. A text field, a dialog, or another window having the keyboard
keeps these keys; while a menu or other popup is open they do nothing, and they never reach the
arrangement while the Instrument view has the keyboard.

## Interface and arrangement zoom

| Scope | Action | Keys |
|---|---|---|
| Global | Zoom Interface In | Ctrl+=, Ctrl+Plus, Ctrl+Shift+Plus |
| Global | Zoom Interface Out | Ctrl+- |
| Global | Reset Interface Zoom | Ctrl+0 |
| Arrangement | Zoom In | +, =, Shift+Plus |
| Arrangement | Zoom Out | - |
| Arrangement | Increase Track Heights | Alt+=, Alt+Plus (without Shift) |
| Arrangement | Decrease Track Heights | Alt+- |

Plus means the **+** key (including a numeric keypad); Shift+Plus covers keyboards where
typing **+** takes Shift. Interface zoom multiplies or divides the current size by 1.1,
within 75% to 300%; reset restores 100%. The setting is saved per machine. Plain arrangement
zoom changes the timeline scale, while interface zoom changes all widgets and painted text.
Increase and Decrease Track Heights step every track to the next preset (24, 46, 88, 132, 220
and 440 points); 24 points is the smallest track height, where Decrease leaves a track as it is.

Preset sizes and the current value are in **View > Appearance > Interface zoom**.
See the [user guide](user-guide.md) for display scaling and plug-in editor behavior.

## Audio editor

| Scope | Action | Keys |
|---|---|---|
| Global | Editor | Ctrl+Alt+K |
| Audio editor | Zoom In | +, =, Shift+Plus |
| Audio editor | Zoom Out | - |
| Audio editor | Zoom to Clip | Z |
| Audio editor | Zoom Back | X |
| Audio editor | Scroll Earlier a Page | PageUp |
| Audio editor | Scroll Later a Page | PageDown |
| Audio editor | Taller Pane | Alt+Shift+Up |
| Audio editor | Shorter Pane | Alt+Shift+Down |
| Audio editor | Return to the Arrangement | Escape |

Ctrl+Alt+K shows or hides the Editor tab for the selected clip: the piano roll for MIDI, the audio
editor for audio. The audio editor's keys apply while it has the keyboard (after opening it or clicking in it) and
no text field does; they run before the arrangement's, so + and − zoom the editor there. + and −
zoom about the playhead when it is in view, else about the view's center. Z fits the clip (Ableton
Live's Z, which zooms to the selection; the editor has no range yet) and X returns to the view
before it. Alt+Shift+Up and Down resize the pane by 20 points, from 160 up to the window's limit;
the piano roll shares the height. Escape gives the keyboard back to the arrangement without closing
the editor.

## Piano roll

| Scope | Action | Keys |
|---|---|---|
| Piano roll | Fold to Scale On / Off | F |

F is Ableton Live's key for Fold in the MIDI editor. It runs the same command as **Fold to scale** in the
piano roll's Pitch menu, so the menu, the command and the key always agree; with Scale mode off the
setting is kept and a status line says it applies once Scale mode is on. A typed field keeps F for itself.

The lane under the notes (Velocity, a control change or pitch bend) takes the same pointer gestures in
every kind: Shift-drag across empty space draws a straight ramp (controller points on each grid step;
in the Velocity lane, the velocities of the notes the line spans), one undo step. Alt while drawing,
dragging or ramping a bend leaves out the snap to the center line. Double-click a point to type its
value; Enter applies, Escape cancels without closing the piano roll.
