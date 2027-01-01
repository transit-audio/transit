# User guide

## Appearance and interface size

**View > Appearance** lists **System**, **Dark**, and **Light**. v0.7.0 is dark only: Dark is
the graphite look of the device design language, and System and Light are shown unavailable
until a designed light theme follows. The choice is saved per machine in `ui.json`.

**View > Appearance > Interface zoom** shows the current zoom and offers **100%**, **125%**,
**150%**, **175%**, and **200%** presets. Zoom changes every widget and painted label, including
the arrangement, browser, mixer, and editor panels. It is saved per machine and restored at
startup; it does not change your session or create an undo step.

Press **Ctrl+=** or **Ctrl++** to enlarge the interface by a factor of 1.1, **Ctrl+-** to
reduce it by the same factor, and **Ctrl+0** to reset to 100%. On macOS, use Cmd instead
of Ctrl. Zoom is limited to 75% through 300%. Each change appears in the status line.
Plain **+**, **=**, and **-** still zoom the arrangement's timeline.

Interface zoom multiplies your operating system's display scale: 150% interface zoom on a
200% display uses three physical pixels per UI point. At 100%, transit follows the display
scale as before. Higher zoom leaves less space for panels; choose a smaller zoom if needed.
Plug-in editor windows follow the display scale, not this zoom (each one has its own Scale menu, see [Plug-in windows](#plug-in-windows)).

See the [shortcuts reference](shortcuts.md) and **Help > Keyboard Shortcuts** for key bindings.

## The window between runs

The main window opens the way you left it: its size, where it was, and maximized or full screen.
It is saved per machine in `ui.json` every two seconds while it changes and again when transit
quits, so a crash keeps it too. The first launch opens maximized. On macOS the window opens where
it was only on a screen that is still there: when its monitor is gone it opens centered on the
main screen, no larger than that screen. On Windows and Linux the window manager places it.

## Typing a value

Every value you can type (a knob's value, the Sampler's Start note, a mixer readout, the tempo)
follows one rule, as in Ableton Live and Logic Pro: **Enter** applies what you typed, a click
anywhere else applies it too and hands the keyboard back at once (so the browser's search, Space
and every shortcut work again), and **Escape** gives the typing up. Text the field cannot take
changes nothing and the reason shows; after Enter it stays in the field to fix.

## Lower panes: Editor, Mixer, Devices

The tabs under the arrangement toggle: click the **Editor** tab (or press Ctrl+Alt+K) to edit the
selected clip, MIDI in the piano roll and audio in the audio editor; with nothing selected or open
it shows an empty Editor that a click on a clip fills. Click the **Mixer** or **Devices** tab to show its pane,
and click it again to hide it. The two panes are independent and can both be open at once, the
Devices pane at the bottom and the Mixer above it; **View > Mixer**, **View > Devices** and their
shortcuts (Ctrl+Alt+M, Ctrl+Alt+L; Cmd+Alt on macOS) toggle them the same way. The tab strip
stays when no pane is shown, so a pane is one click away. With both open in a short window the
Mixer pane gives up height first so the arrangement keeps two track rows, down to the Mixer's
smallest height.

## Arrangement: track headers

Drag the edge between the track headers and the timeline to make the headers wider, from 236
points (the default and the narrowest) up to 480; the headers reflow as you drag, and the extra
width goes to the names. Double-click the edge to go back to 236. The width is kept on this
computer with the other view settings, not in the session. A name too long for its header ends in
an ellipsis; hover it to read it in full.

The track's automation mode sits on its header, just left of **A**: Off, Read, Touch, Latch or
Write, for every lane of the track. Click it to pick another mode (one undo step); right-clicking
**A** (or Shift+F10 while **A** has the keyboard focus), or **Automation Mode** in the track's
right-click menu, offers the same list. Touch, Latch and Write show whether the lanes are open or
not, in the red of a record-armed button; how depends on the header's height:

- **46 points and taller:** the word, filled red. Where the name needs the room (deep inside
  groups) the first letter (T, L, W), and narrower still a red dot on **A**.
- **24 to 45 points:** the letter, left of the header's buttons.

Off and Read show only on a header 46 points or taller, while the lanes are open (A on). On a
header under 46 points, hovering the name lists the mode too. A group's mode is its own bus's, not
its members'.

A ride on Volume, the trim lane or Mute is written where you heard it: transit waits until the
audio carrying each move has reached the output, and writes only moves that were heard. Moves whose
audio a Stop or a Locate cut off before it was heard are not written, and the automation there
stays as it was. Where transit cannot prove a move was heard, it keeps the earlier automation in
that stretch, ends the written ride cleanly on both sides of it, and says so once per pass on the
status line:

- while the signal path to Main changes (a plug-in changes its latency, delay compensation is
  switched, a route changes), from the first move not yet heard until the path has settled again;
- on a track whose output does not reach Main (no output, a direct hardware output, or a bus that
  nothing reads): rides on such a track are not written at all;
- when the audio device missed a callback or the write buffers were full.

Two limits of this release: with delay compensation off, a track routed through an aux whose
plug-ins add latency is judged by the master chain's latency alone, so around a Stop or a Locate up
to that aux's latency of moves that were never heard can still be written; and a VCA with no active
member writes its ride where you moved it, since nothing audible follows it.

Only Volume, trim and Mute lanes are read at the compensated position. Pan, send, plug-in parameter and
master fader lanes still play at the uncompensated position behind a latent plug-in
([known issue](known-issues/entries/issue-872.md), #872).

**Recording and writing automation on the same track (a limitation of this release).** When transit
moves a take so it lines up with what you heard through plug-in delay, or a hardware synth's return by
its External Instrument latency (see Recording a hardware synth), it does not write automation
on that track while it records: record the take first, then write the ride in a separate pass.
Record always starts. If the track is writing automation when you press it (Write mode, a control
you hold, or a Latch that is still writing), the writing stops there, what was already written
stays, and the status line says "Automation writing is unavailable on \<track> during
latency-compensated recording." The track keeps its automation mode and writes again after
recording stops. While recording, moving one of its mixer or device controls in Touch, Latch or
Write is refused with the same message; a change made in a plug-in's own window is saved in the
session (the plug-in and the session agree) but not written, and where that parameter already has
automation, the automation takes control again at its next read, as in Read mode; a wheel turn, a
typed value or switching the track to Write is made and not written. Other tracks, buses, playing back existing automation and
drawing points are not affected. Writing automation while recording on such a track is planned for
a later release (#829).

## Arrangement: track height

Drag the bottom edge of a track header to resize its main row from 24 to 440 points. No track
is ever shorter than 24 points, the height where its name and buttons fit on one line; a
session saved with shorter tracks opens with them at 24.
A clip draws its waveform or notes on a row taller than 28 points. On a shorter row it shows only
its name, and you can still move, trim and loop it. Take lanes are smaller than their track: they
show waveforms and notes once the track is 67 points or taller.
Hold **Alt** (Option on macOS) when starting the drag to resize every track together,
including hidden tracks and tracks inside collapsed folders. Selection does not change the target.
Returning to the starting height before release restores each original height.

Use **Alt+wheel** over a main track header or clip row to resize just the hovered track,
eight points per notch. Automation and take lanes follow their parent proportionally.
Drag an automation lane's bottom edge to change its proportion; collapsing and reopening
lanes keeps that proportion until the session closes.

In the arrangement, **Alt+=** or **Alt+-** steps every track to the next taller or shorter
preset (24, 46, 88, 132, 220 and 440 points); at 24 a further **Alt+-** leaves a track as it
is. **View > Track Height** offers **Increase All**, **Decrease All**, and
**Reset Track Heights**. Reset returns every track to 46 points, keeps lane proportions
and horizontal zoom, and can be undone. Each drag or wheel gesture makes one undo step.

Track heights are saved in the session. Sessions from older builds that used the default
height open at **88 points per track**; **Reset Track Heights** returns them to **46**.

## Arrangement: grid over clips

**View > Grid Over Clips** moves the grid above the clips instead of beneath them. The grid is one
structure, drawn once, carrying the tempo, meter and triplets of the project, so it reads the same
over empty lane space and over clips: the same lines at every zoom, with the clips sitting on it, so
timing edits can be judged by eye. It is off by default, which keeps the grid beneath the clips.
Ableton Live draws its grid through clips while Logic Pro draws it behind regions, so transit offers
both. The setting is saved in the session.

**View > Show Grid Lines** (on by default) shows or hides the grid's lines across the arrangement,
beneath the clips and over them; the ruler keeps its ticks and bar numbers and snapping still
follows the grid, as when you hide the grid in Ableton Live or Logic Pro. It is saved in the
session.

## Duplicating tracks

**Duplicate Track** (**Alt+Shift+D**) is in the **Track** menu and in a track header's right-click
menu. It copies the selected tracks; on the header of a track that is not selected, that track alone.
Each copy goes directly below its original, named "Keys.dup", and is selected. One Undo takes them all
back.

- **Everything comes along:** audio and MIDI clips with their fades, effects and hidden notes, all
  playlists, the instrument and MIDI effects, inserts, sends, input and output, volume, pan and
  automation. A plug-in's copy starts with the settings the original has at that moment; when a
  plug-in does not answer, the status line says that its stored settings were used. The copy is not
  armed or monitored, and MIDI Learn controllers stay with the original.
- **A group** is copied with its tracks, and gets a bus of its own.
- **Tracks duplicated together belong together:** a sidechain key, a MIDI input or an instrument
  output taken from a track in the selection comes from that track's copy. Duplicated alone, a track
  that takes an instrument's output has "No input", because an output feeds one track
  ([Instruments with more than one output](#instruments-with-more-than-one-output)).
- **A hardware insert** is copied switched off: a send path serves one insert.
- **A rack** plays at most 16 instruments: duplicating a member of a full one is refused.
- The Master can't be duplicated.

**Ctrl+D** stays Duplicate for clips.

### Copying tracks

**Copy Track** and **Paste Track** are in a track header's right-click menu. Copy Track takes the
selected tracks; on the header of a track that is not selected, that track alone. Paste Track places
them, in their order, below the track you clicked, or above the Master when you clicked that, with the
same content as Duplicate Track. One Undo takes them all back.

- **The copy is a snapshot:** it has the tracks as they were when you copied them, also after you
  changed or deleted them. You can paste it several times.
- **Clips follow the tempo:** after a tempo change the pasted clips are on the same bars, except
  time-locked clips and tracks that keep their sample positions.
- **In a group,** the pasted track joins the group; one that went to Main, or to the bus of the
  group it was in, now goes to this group's bus. Pasted outside, a track that went to its group's bus
  goes to Main. Any other output stays. A copied group is placed below the whole group you clicked in.
- **Sends and routing** keep their busses. A bus that was deleted is matched by its name, or made
  again without the FX channel that played it. A deleted sidechain or MIDI source stays disconnected.
- **A hardware insert** stays on when its send path is free, and is switched off when it is not.
- Copying a track replaces copied clips, and copying clips replaces a copied track. Opening another
  session drops the copied track.

## Locked clips

Right-click a clip in the arrangement and choose **Lock Position** (a time lock) or **Lock
Editing** (an edit lock); the same rows read **Unlock Position** and **Unlock Editing** while every
selected clip holds that lock. They act on the selected clips: a right-click on a clip outside the
selection selects it first, and a selection where only some clips hold the lock reads Lock and
locks them all. Each is one undo step, and neither has a keyboard shortcut. With the arrangement
focused, Shift+F10 opens the same menu for the selection. A locked clip shows a lock before its
name; hovering it says which lock it holds (on a clip too narrow for both, the name keeps the
room). Yes means the operation is allowed:

| Operation | Time lock | Edit lock |
|---|---|---|
| Move it (drag, nudge, shift) | No | No |
| Trim it, keeping its material in place | Yes | No |
| A range edit that splits or shortens it | No | No |
| Delete, Cut or Clear it when it is selected | Yes | No |
| Edit its contents (MIDI notes, fades, loop) | Yes | No |
| Rename it or color it | Yes | Yes |
| Have another clip placed over it | No | No |

Separate splits a time-locked clip and both pieces keep the lock; it is refused on an edit-locked
clip. Heal will not join a time-locked piece with one that is not. A time-locked clip keeps its
position in samples when the tempo changes; an edit-locked clip that is not also time-locked moves
with its bars, its notes, fades and loop with it, and a tempo change that would trim or shorten it
is refused. To change what a lock protects, unlock the clip first: there is no override.

An operation that would break a lock is refused whole: nothing changes and the status line says
why, naming the track: "Gtr has a locked clip where this would land" (a copy, paste, duplicate,
repeat, drop from the browser, import, bounce or render landing on it), "Gtr has a locked clip in
this range" (Cut or Clear over it), "Gtr has a locked clip in the comp edit" (choosing a take over
it, or choosing a locked take), or "Gtr has an edit-locked clip: unlock it to change it".

With a selection of locked and unlocked clips, an edit that changes each clip on its own applies
to the others and the edit-locked clips stay as they are: Delete, Cut, MIDI note edits (Transpose,
Quantize, velocity, duration), Separate, the trims, fades and Heal. It is one undo step, and the
status line says how many clips were kept and on which tracks ("Kept 1 edit-locked clip on Gtr:
unlock it to separate it"). Moves and nudges do the same with clips under either lock ("Kept 1
locked clip on Gtr: unlock it to move it"). With only locked clips selected, the edit is refused.
An edit made across clips together is refused whole when one of them is edit-locked, because
applying it to the others alone would give a different result from the one asked for: a crossfade
between a locked and an unlocked clip, or a Heal joining them.

The edit lock protects musical content, position and playback behavior, not descriptive metadata:
renaming and recoloring apply to every clip, locked or not.

Cut and Copy of selected clips take only those clips, whole, never another clip between them. A Cut
leaves the gaps empty.

While you drag, the clips that would land on a locked clip are hatched, and so is the clip in the
way. An overwriting loop drag stops at a locked clip.

A copy of a locked clip is locked the same way.

A recording pass that would land on a locked clip, in any of its loop passes, is not placed: the
take is kept in the unplaced takes and the status line says "Gtr has a locked clip where this pass
recorded". A MIDI overdub into an edit-locked clip is refused the same way; a time-locked clip
takes it. A track that holds an edit-locked clip is not deleted, and Flatten and Delete
Take never remove one: unlock it first.

## Piano roll

Click the ruler above the notes to set the playhead; drag it up or down to zoom.
Clicking empty grid clears the selection and marks where step entry begins; it never moves the playhead or where Play starts.

**While playing,** the piano roll scrolls along only while the playhead is inside the open clip. In a looped clip it stays on the cycle you are editing: through the repeats the playhead runs inside the cycle, from the loop's start to its end again and again. Zoom out to see the repeats and a second, dimmer playhead shows the one that is playing. If you scroll sideways by hand while it plays, or zoom so that the playhead goes out of view, the piano roll stops scrolling along and stays where you put it. It scrolls along again when you next start playback, move the playhead or open the clip again. Scrolling up and down through the pitches does not stop it.

**Scale mode.** The Pitch menu's Scale mode highlights a key and keeps new and dragged notes in it: a dragged note sits on the scale row nearest the pointer, moving to the next one as the pointer passes halfway, and a chord keeps its shape, an accidental keeping its offset above its scale tone. Fold to scale, or the F key, shows only the scale's rows and the rows that hold notes; in the folded view every row is a place a note can go. F replaces the old hold-Shift unfold: Shift only adds to the selection and never changes the rows or the scale. To enter or drag notes outside the scale, turn Scale mode off. The rows never move while a mouse button is held; a change waits for the release.

**Several clips.** Select several MIDI clips in the arrangement, then double-click one of them (or press Ctrl+Alt+K): they open together, up to the first 16 by track order and then clip time. The status line says how many were left out. The one you double-clicked is the foreground clip when admitted, named in the header with the count ("2 clips · Piano"). Each open clip has a bar in its color at the foot of the ruler and its notes in that color. Click a note of another clip, or its bar, to bring that clip to the foreground.
- A band selects notes across clips, and a move, resize, velocity drag, delete, transpose or quantize changes them all in one undo step. Notes stay in their own clips.
- A new note goes to the clip whose span you draw it in, the foreground first. Outside every open clip it is refused, and a status line says so.
- N toggles Focus Mode, or hold N for momentary focus: the other clips' notes dim, and only the foreground clip is edited. Double-click a note to focus its clip without deleting it. With one clip open, double-click still deletes the note.
- Step entry, the controller lane and the clip-end handle work on the foreground clip.
- A dialog (an in-app question, or a file picker or confirm box from the system) holds step entry like everything else: held keys, pedals, bound controls and chords are let go when it comes up, and nothing played or pressed behind it is entered. After it closes, press again: a key, pedal or controller still held does not resume, and a pedal still down must be pressed again to tie. A computer key held when the window loses focus is let go too, so press it again; MIDI step entry keeps working with another window in front.

**Controller lane.** The lane under the notes shows Velocity, a control change (Sustain, Mod wheel, Expression or any CC number) or **Pitch bend**, picked from the menu at its left; a channel field beside it picks the MIDI channel. The menu lists what the clip already holds first, with a count ("Pitch bend · 42"), and choosing one moves to a channel that holds it. Opening, switching or closing the lane never changes what the clip holds. Click or drag empty space to draw a point, drag a point to move it, right-click a point to delete it; **Shift-drag** across empty space draws a straight ramp, the same in every lane: in a controller lane a point on each grid step, replacing that kind's points on the channel in the span; in the Velocity lane every note whose stem the line crosses takes the line's velocity. Each gesture is one undo step. In every lane with points (pitch bend and CC), looking at a point or pressing it never changes its value. Dragging a point locks to one axis by how the drag starts: the first couple of pixels of movement pick time (sideways) or value (up or down), and the whole drag then keeps to that axis, so a move in time keeps the exact value however the hand wanders, and a value change keeps the exact time. The readout at the lane's top left says which axis the drag took; if it picked the wrong one, press Escape before letting go (nothing changes) or undo. Hold **Ctrl** (Cmd on macOS) as you press to move a point in time and value at once (in the lane Ctrl does not copy, as it does for notes). **Double-click a point** to type its exact value: Enter applies it (one undo step), Escape cancels, and Enter on the value it opened with changes nothing; clicking elsewhere in the lane applies the value and draws nothing, and a click anywhere else applies it and that control acts as usual; a control change takes 0 to 127.
- Pitch bend is drawn around a center line, the point of no bend, at its full 14-bit range (−8192 to 8191). A new point drawn on the center line is no bend; a drag that crosses the center line, or comes within a few pixels of it from farther out, snaps to no bend, and the readout says "snapped to center" while it does. A small bend already near the center is never snapped for being small: nudge it and it moves. Hold **Alt** to draw, drag or ramp without the center snap. The value field takes the raw value (−8192 to 8191), semitones (`1.5 st`, or `1,5 st`, stored as the nearest 14-bit value) when the instrument reports a Bend Range, or a percentage of full travel (`-25%`); beside the field it shows the value it will store. The readout at the lane's top left shows the bend under the pointer in semitones when the track's instrument has a **Bend Range** (the built-in Macro Oscillator, Resonator, Modal Voice and Texture Synth), otherwise as a percentage of full travel each way, followed by the raw value ("+1.00 st · 4096").
- **Also in this clip.** When a clip holds performance data the lane does not show (pitch bend while the lane shows something else, channel aftertouch, poly aftertouch, program changes), a small chip at the lane's top right names each kind with its count ("Also: Bend 12 · Aftertouch 40"). Click it to show pitch bend in the lane, or to delete one kind from the clip on every channel (one undo step). Aftertouch and program change get their own lanes in a later version.

## Audio clip editor

Double-click an audio clip (or select it and press Ctrl+Alt+K) and the Editor tab shows it, in
the same place and at the same height as the piano roll. While the Editor is open, a click that
selects one clip shows that clip, switching between the piano roll and the audio editor by the
clip's kind; selecting several clips leaves it where it is. The clip being edited carries a thin
blue bar along its bottom in the arrangement. This first version shows the clip; editing it in
the editor comes in the next steps.

- **The header** shows the clip's color and name, then the file: its name, the file's own sample
  rate, bit depth and channels as its header declares them (`44.1 kHz · 24 bit · stereo, played
  at 48 kHz` when the file's rate differs from the session's), and its length. While the file is
  read, or when it is missing or unreadable, only the channels and the length show; a recording
  not yet saved says `not saved yet`. In a narrow window the file line gives way first, then the
  name shortens; the whole text is in the tooltip.
- **The waveform** lies on the session's timeline under the bar ruler: the part of the file the
  clip plays is bright, the rest of the file before and after it is dim, also past the end of a
  looped clip. A looped clip shows its loop brace above the ruler and its repeats. Each channel
  has its own lane up to eight, labeled L and R or by number while the lanes are tall enough.
- **The rulers:** bars and beats above, the position in the file below. Click either to place the
  playhead there, snapped to the arrangement's grid (Shift: not snapped); drag the bar ruler up or
  down to zoom.
- **Zoom and scroll:** the wheel scrolls time, Ctrl+wheel or a pinch zooms about the pointer, +
  and − zoom about the playhead, **Z** (or the Zoom to Clip button) fits the clip (a looped clip's
  first cycle, as opening it does) and **X** goes back, Page Up and Page Down move a screen.
  Alt+Shift+Up and Alt+Shift+Down make the pane taller or shorter, and Escape gives the keyboard
  back to the arrangement.
- **While playing,** the editor scrolls along only while the playhead is inside the clip, as the
  piano roll does; a muted clip or an inactive track shows no moving playhead. In a looped clip it
  stays on the first cycle: through the repeats the playhead runs inside that cycle, and a second,
  dimmer one shows the repeat that is playing when it is on screen. If you scroll by hand
  while it plays, or zoom so that the playhead goes out of view, the editor stops scrolling along
  and stays where you put it. It scrolls along again when you next start playback, move the
  playhead, open the clip again or use Zoom to Clip.
- **Tags** at the top right of the waveform say what applies: `frozen`, `edit-locked`, `track
  inactive`, `muted`. A missing file is hatched with a card naming it.

## Trimming a MIDI clip

Dragging a MIDI clip's start edge later hides the notes and controller moves before the new start;
it does not delete them. Drag the start edge back out and they return exactly where they were
played. The start edge drags back as far as the session start (bar 1, or the start of a zone before
bar 1), or further when the clip's earliest hidden note or controller move is before that: then it
stops exactly at that event. Another clip on the track in the way stops the trim at that clip. A
looped clip's start stops at the session start. Edit > Trim Start to Cursor and Crop to Selection work the same way. A note
that starts before the edge is silent as a whole, even if it is still held after the edge: a chord
held across the edge stays silent until the edge is dragged back before it. The end edge already
worked this way: notes past it stay in the clip and do not play. The end edge and the loop handle of
a clip that ends before bar 1 stay before bar 1 when dragged; they no longer stretch the clip to bar 1.

Hidden notes are not drawn in the piano roll or on the clip, and Select All, quantize, transpose,
Duplicate and Delete leave them alone. The session file keeps them. A copy of the clip, a copied or
pasted range, a DAWproject export and a clip group file carry nothing the start edge hides; a
split gives each unlooped half the notes on its side.

Clear Loop on a looped clip whose start was trimmed, or dragging its loop handle back to the end
of the first cycle, leaves the notes before the start that the loop's repeats played. They are
hidden too: kept, and silent until the start edge is dragged back.

A session with hidden notes lists them for older builds. A build before 0.7.3 that reads session
markers warns when it opens one, because it plays hidden notes all at once at the clip's start.

## Note names: Middle C

**Options > Middle C** sets the name MIDI note 60 carries in every transit window: **C3** (the
default, as Logic and Live show it) or **C4** (scientific pitch, as a hardware tuner and most
notation show it). One key has one name everywhere: the piano roll's keys, the MIDI Monitor, the
MIDI Mappings table, the Sampler's note names, the Macro Oscillator's wave readout, the Tuner (its
note and its Reference caption, the A above middle C) and every note-named choice, such as the
Resonator's Tonic. A flip renames them in the next frame, including the MIDI Monitor's earlier
lines, so Copy gives one convention.

The setting is saved per computer and only changes names on screen. Sessions, presets, automation
and MIDI mappings keep MIDI numbers and sound the same. Commands from the assistant, MCP, the CLI or
the control protocol read note names as C3 = 60 whatever the setting, and MusicXML export keeps its
own convention (middle C is C4 there). The Random Sequencer's Octave numbers octaves the same way
as the rest of transit now: its default reads 2 under C3 (it read 3 before) and plays the same
notes.

## Cycle

Cycle (C, the transport button or Transport > Cycle On) only turns looping on and off; it never
moves the cycle region. Turning Cycle on reuses the region you already have, whether you dragged
it on the loop bar or set it earlier. Only when there is no region does Cycle On make one: from
the span of the selected clips (earliest start to latest end), else the selected time range, else
four bars from the bar holding the playhead, in one undo step with the switch. Cycle Off keeps
the region. To move the region to the current selection, use Transport > Set Cycle to Selection
(Ctrl+L, Cmd+L on macOS), which does not toggle Cycle.

## MIDI Monitor

Window > MIDI Monitor lists every MIDI message arriving on or leaving the open ports. The chips
choose which kinds are listed; **Real-time** covers the system messages (Start, Stop, Continue,
Song Position and the rest). MIDI Clock pulses, received or sent, have their own switch, **Show
clock pulses**, which works whatever Real-time says: off (the default), they stay out of the list
so the other messages do not scroll away, and the port line still shows the incoming Clock tempo
to its tenth with its lock state: **Acquiring** while transit measures it (`(measuring)` for the
first few seconds), **Locked** once four beats in a row were steady, and **Waiting** when no clock is
arriving, with the last measured tempo.
**Copy last 100 lines** and **Copy report** copy what the list shows, with the same filters, clock
setting and Pause; the report adds the port lines, the dropped-event counts and each line's bytes.

### Log to File

The window keeps the last 5000 lines, which is not enough for a timing report. **Log to File**
writes them to a file instead. It is off by default and turns itself off: it stops when you turn
it off, when you close the MIDI Monitor and when transit quits, and nothing is logged in the
background. While it is on the button stays lit and shows the file's size as it grows.

- **Where.** Each run makes a new file named `midi-monitor-<UTC date>-<UTC time>.log` in the
  `logs` folder of transit's settings folder, beside `transit.log`. Turning it on again makes
  another file; an old file is never appended to. **Logs are kept until you delete them**: transit
  never removes or shortens one by itself, however many pile up.
- **Show in folder** opens the file being written (or the last one) in your file manager, and
  the logs folder when there is no log yet; it is there whether or not a log is running.
- **Clear old logs…** deletes the MIDI Monitor's own logs, `midi-monitor-*.log`, in that
  folder, and nothing else: not `transit.log`, not other files, and never the log being written.
  The button shows how many files there are and their total size. Clicking it asks first, stating
  the count and the size and that this cannot be undone; Cancel (or Escape) deletes nothing. When
  the dialog is confirmed the window says what was deleted, and names any file it could not delete.
- **Size limit.** A file stops at 64 MB. The window says so and the file's last lines say so.
  Turn the toggle on again for a new file.
- **Lines.** The same lines the window shows, each with its bytes in brackets and its host time
  in nanoseconds (`host_ns`), as in Copy report. Clock pulses, received and sent, are always
  written, whatever **Show clock pulses** and the other filters say, because a timing report
  needs them; the window's list is unchanged. Filters, Pause and Learn never change the file.
- **Header.** The file starts with what a troubleshooter asks for first: the transit version and
  build, the operating system, the MIDI backend, every port with its direction, sync mode (for an
  output, the sync messages it sends) and delay, the audio device in use with its audio system,
  sample rate and buffer size, and the tempo and loop range when logging started. It also says
  how to read the lines: the window's filters, Pause and Learn do not apply; the time column is
  when the window took the event; `host_ns` is the event's own time (arrival for In, send for
  Out); which Middle C names the notes; and that SysEx rows give the first 64 bytes. Hardware
  names are written as the system reports them, with your account's user name, home folder and
  computer name replaced (`<user>`, `~`, `<computer>`) in the header and in every line. The
  header's **Hidden names** line lists which kinds were hidden (never the names themselves) and
  says when the computer's name was not found. On macOS, where the computer name and the name in
  front of its possessive ("Alex's MacBook") are also replaced, this has not been tested on a
  Mac yet: before you share a log, read the Hidden names line and look through the port names in
  the header and the lines for your computer's name or your own. Elsewhere, a device named
  after you in another form than your account name (a Bluetooth device called by your first
  name) keeps the name the system reports. It holds no folder path, and not its own location.
- **When something goes wrong** the window and the status line say so with the system's reason:
  the file cannot be created or written (a full disk, for one), or the file manager cannot open.
- **Lost events.** Writing happens on its own thread, away from the audio and MIDI threads, so it
  cannot disturb the timing it measures. If a line cannot be queued, or the Monitor's own buffer
  dropped events before they reached the log, they are counted: the window shows how many are
  missing from the file, and the file says the same where it happened and again in its last line.

## MIDI Mappings

Window > MIDI Mappings lists every controller mapping: the session's, and this computer's
controller profile (shown as Controller in the Scope column). Right-click a control and choose
**MIDI Learn** for the quick way when the control is on screen; the window adds and edits mappings
in the table itself.

- **Add mapping**, the row pinned under the list, opens a new row with its Target field ready.
  Click it or start typing to open the target picker: **Recent**, **Mixer** (each track's
  volume, pan, mute, solo, record arm and sends), **Devices** (each device's parameters, grouped
  as in the automation lane picker) and **Transport**. Typing searches all of them; Enter takes
  the first match. Choosing a target listens at once: move a knob or press a key and the mapping
  is stored, one undo step as with right-click learn, and the next new row is ready. After a
  device parameter, the next row's picker stays on that device (the chip in the field; its x lets
  go).
- No controller connected? Click **Port**, **Ch** or **Source** on the new row and type the
  source: the Port list holds the connected inputs and the ports saved mappings name, marked
  "(not connected)"; a note may be typed by name (C3, read with the Middle C setting) or number.
  A typed source is stored on Enter or when you leave the field with a changed value.
- **Editing a row:** click its Target to choose another target (the source and range stay),
  click Port, Ch or Source to retype the source, and choose Session or Controller in Scope to
  move it. A move is all or nothing (a target the other scope cannot take leaves the mapping
  where it was) and one undo step, even between Session and Controller: Undo puts it back where
  it came from. If a Controller mapping was added or changed since, and undoing (or redoing) the
  move would delete it, the Undo or Redo stops and the status line names that mapping: keep it and
  stop there, or remove it to go further. A transport row belongs to its port: moving or deleting it leaves the same
  button on another controller alone. Escape puts a field back; Escape on an empty new row
  discards it.
- **A source already in use:** the row waits, with a warning glyph, and offers **Replace**
  (which moves the source here and removes the other mappings) or **Cancel**; the hover names
  every mapping Replace removes (a source on any channel overlaps one per channel). Nothing is
  stored until Replace. Right-click MIDI Learn keeps replacing as it always has.
- **A target that already has a mapping:** the picker marks it with a link glyph (hover: its
  source); choosing it selects that row instead of adding a second one. A target has one mapping.
- A transport target belongs to this computer, so its Scope is Controller and cannot change. A
  Controller mapping to a track follows the strip, so it reads "Strip 2: Volume"; a Session
  mapping names the track.
- A plug-in mapping whose device is gone from its slot is dimmed with an unlink glyph and does
  nothing; click its Target to give it a new one.

## Transport from MIDI devices

Connected MIDI inputs honor MMC Play, Stop, Record, Pause, Fast Forward, Rewind and Locate,
plus MIDI Start, Stop, Continue and Song Position, without a mapping or an armed track.
Start and Play start at the edit cursor; Continue resumes the retained position. Song Position
and Locate move without starting. Clock messages do not change tempo.

In **Audio > Audio Devices > MIDI**, **Transport buttons** turns this off for one device.
**MMC device ID** selects an addressed ID from 0 to 126; broadcast 127 is always accepted.
Record still needs an armed track and uses the ordinary count-in and pre-roll.
**MMC Record Exit punches out and playback continues, as Record does while recording.**

For a controller that sends notes or CCs, choose **Learn Play**, **Learn Stop**, or another
transport target in that MIDI section, then press the controller button. You can also right-click
a transport button and choose **MIDI Learn for this controller (all sessions)**. Release before
pressing again: a held button fires once. Transport mappings take priority over overlapping
session mappings, which remain stored and are shown as overridden.

## Sending transport to MIDI devices

A drum machine, sequencer or arpeggiator that follows MIDI clock, Start, Stop, Continue and Song
Position can play and stop with transit, at transit's tempo. In **Audio > Audio Devices > MIDI**,
under **Send sync to MIDI devices**, each MIDI output has:

- **Clock**: sends MIDI clock (24 pulses per quarter note), so the device runs at transit's
  tempo, through tempo changes, loops and locates. Off by default. With Clock alone a device's
  LFOs or arpeggiator follow the tempo without being started or stopped.
- **Transport**: sends Start, Stop and Continue to that device. Off by default. Clock or Transport
  can be on for up to 16 outputs.
- **Song Position on locate**: sends song position when transit starts away from the top and at
  cycle jumps or locates while playing, so a device with a song or arranger mode starts where
  transit starts. MIDI song position counts in sixteenth notes: from a position between two of
  them, the device starts at the next one. Turn it off for a pattern device (a drum machine,
  groovebox or step sequencer, and for live playing): transit then starts it, stops it and gives it
  tempo, and never moves it. Press Play at the top and it starts with transit; press Play (or
  resume) anywhere else and transit plays at once while the device waits, stopped, for the next
  bar line, where its pattern starts at step 1; the row says "Waiting for the next bar line" until
  then, and a SYNC chip in the transport bar, left of the MIDI indicator, names the bar it starts on
  (SYNC · bar 5; hover it for each device), and with Clock on the device gets transit's clock
  meanwhile. At cycle jumps and locates while playing it gets nothing: its pattern plays straight on, whether or not its length fits the
  cycle. If a cycle holds no bar line, a device started inside it stays stopped. Make sure the
  device is stopped before you press Play: transit does not check or reset the device's own state,
  and a device that is already running may ignore Start and keep its own count, so its step 1 is
  not on transit's bar line. With Clock on, snap the cycle to the grid (a sixteenth, a triplet or
  coarser): a cycle dragged off the grid is not a whole number of clock pulses long, so one pulse
  interval per lap is short and the device drifts against transit's loop a little every lap.
- **Idle clock** (on by default, acts only with Clock): keeps sending clock while transit is
  stopped, so the device shows the tempo and an arpeggiator runs at it. It does not start or
  locate the device. A pattern device waiting for the next bar line after Play gets transit's
  clock for up to a bar even with Idle clock off, since transit is already playing. If the device has a sync or clock source setting, set it to its external
  MIDI input rather than automatic: a device set to choose automatically may keep its own clock
  until a Start arrives and ignore idle clock, while one set to external follows transit's tempo
  while stopped (on the device tested, within about a second). Idle clock follows your audio
  interface's clock (your computer's clock while the interface is paused or not running). Play
  starts at once, as always; as transit starts, the device sees one uneven gap between two clock
  pulses, up to two pulses long (a little longer above 500 BPM); with a negative Delay a few quicker pulses can follow. Reconnecting or changing the
  audio device keeps the idle clock's beat: the device misses the pulses during the change, then
  gets them on the same beat.
- **Delay**: sends this device's clock and transport later (positive) or earlier (negative), from
  -500 to 500 ms. Notes are not moved. A negative Delay larger than your output latency (plus any
  delay transit adds to line up plug-ins) is not reached in full yet: when you press Play, the
  device's clock starts late and catches up within a sixteenth. With more than that plus about
  three clock pulses (60 ms at 120 BPM), the rest stays late. A device that follows song position is back in place from the next locate
  or loop. A pattern device (Song Position on locate off) keeps that lateness through locates and
  loop passes, since nothing restarts it, until the next Play.

The rows apply at once, without Apply, and only while the transport is stopped with nothing
pending; while it runs they are disabled and their hover says why. They are saved on this machine,
not in the session. A device you unplug keeps its settings and shows "(disconnected)"; when it
returns it stays stopped (and gets no idle clock) until transit starts. Before bar 1, or past the
range MIDI song position can name, a device with Song Position on locate is held stopped and gets
no clock; with Clock alone it keeps getting clock there. A pattern device started before bar 1
starts at the first bar line playback reaches there, and playing into or out of that zone sends
it nothing.

When transit sends transport to a device whose own transport buttons reach transit through its
MIDI input, those buttons are suspended, so the device cannot start transit with its own echo; its
input row says "Transport buttons suspended: sending transport to this device".

If the timing behind a device's sync changes while it plays (or its clock would come late or
bunched), transit stops that device's clock and transport and shows **MIDI sync fault: resync
required** with a **Resync** button. Resync starts the device again with transit: with Song
Position on locate, at transit's position; off, at the next bar line it can still prepare for. While
transit is stopped it does not start the device (idle clock resumes); the device starts with
transit's next start. Pressing Play also clears the fault. For a device getting Clock alone the
card adds "The device's song position must be reset on the device itself."

A tempo change while transit plays keeps the playhead on its bar and beat: only the speed changes
from there, as in Live and Logic, whether you type the tempo, drag or scroll it, tap it, undo it, or
edit a tempo change earlier in the song (one later in the song takes effect when playback reaches
it). The metronome and MIDI clips stay on the beat and the loop stays on its bars. A device
following transit's clock gets its clock pulses numbered straight on at the new speed, so it stays
in step through a sweep from 50 to 250 BPM, in every output mode, with no Stop and no Song Position.
With a negative Delay, pulses already sent ahead at the old speed stay sent; after a large jump the
next few pulses come closer together (at most twice the new rate) or further apart (at most twice
the period) until they are back on the beat, and the device's count never slips. When tempo changes
arrive faster than the clock can keep up with them (a fast drag with a large positive Delay or a
large plug-in delay), the pulses of the skipped stretch still all go, evenly spaced instead of on
their beats, and are back on the beat from the newest change; the count never slips. A Stop, Song
Position or Continue that follows such pulses waits until they have gone.

Audio keeps playing unbroken through a tempo change. A track whose **Track Timebase** is samples
(the default for audio tracks) plays on in its own time, as if no tempo had changed, until the next
Play, Locate, loop wrap, Stop, end of play, count-in or punch-in; from then on it plays where its
clips are stored again. Until then it sits off the bar grid by as far as the playhead moved, and the
arrangement keeps drawing its clips where they are stored, so what it sounds is not under the
playhead. Its plug-ins still follow the new tempo. On a track whose timebase is ticks, an audio clip
that does not follow tempo and is sounding at the change plays on in its own time from where it
was, until its audio ends, the next clip on the track begins (where it stops as at an edit point,
which can click) or the next jump; a clip that has run out stays silent until the next jump or loop
lap rather than playing again. A MIDI note sounding across the change ends on its beat, and no note
is sent twice or left hanging.

Tempo is fixed while a take records (from Record through the count-in to Stop) and while a
real-time render runs: a tempo edit, an undo or redo of one, or a MIDI file imported with a tempo
map that differs from the session's is refused and the status line says why, once per drag or
wheel scroll.

## Following a MIDI device's transport

transit can also follow one external device: its Start, Stop, Continue and Song Position then run
transit's transport. In **Audio > Audio Devices > MIDI**, each MIDI input has a **Follow** row
under its Transport buttons row: choose **Transport** for the device to follow (one device at a
time: choosing one turns the others Off), or **Off**. The line **Sync source:** at the top of the
section names the chosen device. The row applies at once, only while the transport is stopped
with nothing pending, and is saved on this machine, not in the session.

Once a source is chosen, **EXT** appears in the transport bar, after the tempo and meter. Click it
while the transport is stopped to switch following on (lit) or off; right-click it to open Audio
Devices > MIDI. Hover over it for the source, its mode, the outputs transit sends to and what it is
doing now. Nothing appears there while transit is its own master.

While following:

- Start on the device plays from the cycle start (with Cycle on and the cycle at or after bar 1),
  otherwise from bar 1; Continue resumes where transit is; Stop stops and keeps the position for
  Continue; Song Position moves transit there without starting it.
- The device's Transport buttons switch must be on: with it off, its Start, Stop, Continue and
  Song Position are ignored, and EXT shows a warning triangle.
- Sending transport to that same device is suspended (its output row says "Sending is suspended:
  this device is the sync source."), so it cannot start itself through transit.
- A real-time bounce is refused ("Switch off EXT to render in real time: transit must run on its
  own transport."): switch EXT off first.
- If the device is unplugged, EXT shows a dashed edge and a warning triangle; your settings are
  kept, and nothing starts by itself when it returns.

With EXT off the device's buttons still work as ordinary transport buttons (Start plays from the
cursor). Recording still needs an armed track and Record engaged; Start from the device does not
arm or record on its own. Following with **Transport** uses the device's transport messages only:
transit keeps its own tempo.

### Following a MIDI clock: Transport and Clock

Choose **Transport and Clock** in the device's **Follow** row to follow its tempo as well: transit
plays at the tempo of the device's MIDI clock, with the device as the master. EXT switches it on
and off as for Transport. In this mode the device owns transit's transport:

- The device's Start plays from the cycle start (with Cycle on), otherwise from bar 1, on the
  device's first clock pulse; until that pulse arrives the status line says **Waiting for clock**.
  Its Continue resumes where transit stopped, on the device's beat. Its Stop stops transit at once
  and keeps the position for Continue. A Song Position from the device does not move or stop
  transit.
- Play in transit while the device is playing joins it on its beat (Play shows its pending look
  until transit joins). Play while the device is stopped waits: the status line says **Waiting for
  external start** and transit starts with the device's Start. Press Play or Stop again to stop
  waiting. If the device sends clock but transit has not seen it start, the status line says so:
  stop the device and start it again. Stop in transit stops transit; the device keeps playing.
- Record while the device is stopped does the same: nothing starts and there is no count-in;
  Record is lit, the status line says **Waiting for external start**, and the device's Start
  begins playback and the recording together. Record while playing punches in at the playhead.
  MIDI notes are placed at the positions transit was following when you played them. An audio
  take starts where you pressed Record and keeps its real length: it is not stretched, so with the
  device at another tempo than the session's its later beats drift off the session's grid by the
  tempo ratio.
- The recording ends where the device stops or moves playback: at its Stop, at a new Start or
  Continue after it (also a Start with no Stop before it), or at Clock lost. The take is kept and
  placed up to there. Recording does not go on after a restart, while playback does, so nothing you
  play from there on is recorded until you press Record again. The status line says "Recording
  stopped: the device you follow restarted. The take is kept up to there." (or "stopped"). After a
  restart a warning sign beside Record says it too; both stay until you press Stop or Record. When
  nothing was recorded before the end, or the take could not be placed, the line says that instead.
  A Song Position or a Continue sent while the device is running ends nothing.
- If transit is interrupted (a crash or a power cut) while it records this way, the next launch
  places the take up to its end, when transit had saved it, or else up to where transit last saw it
  recording, which it saves about four times a second. Anything recorded after that is not put on
  the timeline, because the device may have moved playback meanwhile, and the recovery message says
  so: the audio is still in the take's file, past the clip's edge, and notes stay in a copy of the
  take's MIDI journal in Audio Files, which transit cannot place yet. When transit was interrupted
  before it had saved anything of the take, its files are kept and listed as not placed.
- Record with Cycle on is refused while transit follows a clock: nothing is armed or started, and
  the status line says "Cannot record: Cycle is on while following an external clock. Switch Cycle
  off, then press Record." Cycle on means the Cycle button, with or without a cycle region.
  Following means Follow set to Transport and Clock with EXT on, whether or not the device is
  connected or sending its clock. From the moment Record is pressed until the take has ended
  (the wait for the device's Start included), Cycle cannot be switched on either: its button stays
  off and the status line says "Cannot switch Cycle on: Record is on while following an external
  clock. Press Stop, then switch Cycle on." The cycle region can still be set or moved meanwhile:
  dragging a new region on the loop bar sets the region, leaves Cycle off and says the same.
  Sync settings cannot be changed during a take, so following never begins under one. Playing a
  cycle while following, without recording, works as before.
- The tempo field shows the device's tempo, measured from its clock and refreshed a few times a
  second, and cannot be edited (its hover says "Tempo follows the external clock. Switch off EXT
  to change tempo."). EXT's hover shows it on a **Tempo** row under **Mode**.
- EXT is lit while transit follows, and its hover's title says what it is doing: **Following
  transport**, **Starting to follow**, **Source not connected** (dashed edge and a warning
  triangle when the device is unplugged) or **Clock lost**.
- **Clock lost**: when no clock pulse arrives from the device for a beat while it plays (its cable
  pulled, or its clock output switched off), transit stops. EXT shows its warning triangle, its
  hover says "Clock lost: no clock came from this device for a beat, so transit stopped." and
  "Stop the device and start it again.", and the status line says Clock lost. Play then waits for
  the device's Start; plugging the device back starts nothing by itself.
- Transit sends no sync while it follows a clock: every output set to send Clock or Transport is
  held, and its row says "Not sending sync while following an external clock." Sending resumes
  when following ends.
- Half speed and scrub are not available ("Half speed and scrub are not available while following
  an external clock.").

Limits of following a clock in this version (each in [Known issues](known-issues/README.md)):

- There is no mode that follows the clock alone without the device's Start and Stop, and transit
  does not follow the device's Song Position (song mode).
- No sync is sent while following (above).
- Cycle recording while following is refused, because the laps of a followed cycle cannot be
  told apart yet: switch Cycle off to record while following, or switch EXT off to record in a
  cycle.
- Recording from a stop: a note that arrives between the device's Start and its first clock pulse
  is left out of the take.
- The playhead and position readouts show the position transit is rendering, ahead of what you
  hear by the output latency.
- A punch-in's press lead (what you played between pressing Record and the take's start) is laid
  out at the session's tempo, so with the device at another tempo its length is off by the tempo
  ratio. If transit cannot place it through the audio device's timing (no output clock at the
  press), it is placed approximately and the log says so.
- A live audio take's rectangle grows with the followed playhead; the placed clip has the take's
  real length.
- An audio take is recorded unstretched and following does not change the session's tempo, so
  with the device at another tempo the take starts on the bar but its beats do not line up with
  the grid after that. Set the session tempo to the device's tempo before recording audio you
  want on the grid. MIDI takes follow the grid either way.
- Audio clips already in the session start on the followed grid and then play at their normal
  speed, so with the device at another tempo they run past their drawn end (and are cut by the
  next clip) or end early. The Min:Secs readout is measured at the session's tempo.

The switch, ID and learned assignments are saved by exact device name in this machine's
`ui.json`, under `midi_transport`. They carry across sessions and reconnects; they are never
saved in a session. Devices with the same name share these preferences.

## Striking a key again before its note-off

When a key is struck again before the note-off of its earlier note arrives (from a controller or
a MIDI effect), transit pairs each note-off with the oldest open note-on of that key and channel,
as Ableton Live and Logic Pro do. The new note-on ends the earlier note and starts the key again;
the earlier note's late note-off then closes that earlier note, and the new note plays on until
its own note-off. Before 0.7.1 the late note-off cut the new note short. On the external MIDI
outputs, Stop or a loop wrap now also ends a key whose overlapping notes have not all had their
note-off.

Overlapping notes of one key inside a clip are the exception and keep their 0.7.0 behavior: the
later note starts the key again and the first note-off ends it.

## MIDI input on an armed track

An armed or input-monitored MIDI or instrument track keeps the MIDI input it selects open for as
long as it selects it, whatever its instrument is doing: while the instrument loads, while you
replace it, if it failed to load, and when the track has none. A track without a working instrument
records what you play, silently, as Logic Pro and Ableton Live do; you hear it once an instrument is
in place. A track set to **All inputs** holds every connected MIDI input port while it is armed or
monitored; on a system whose MIDI driver lets only one program open a port at a time, other programs
cannot use those ports meanwhile. A port closes when no track, the MIDI Monitor, a MIDI mapping or a
transport button needs it any more, or when it is unplugged.

After you swap the instrument on an armed track, a pedal you are already holding is not passed to
the new instrument until you move it again; the next take still knows it is held.

## Notes played during the count-in

Notes you play on an armed MIDI or instrument track during the count-in are kept, as in Logic Pro,
wherever the recording starts, including bar 1 at the very start of the session. When you play
something during the count-in, the new clip covers the whole count-in: one bar of count-in gives a
clip that starts one bar before the record start, and every note stays exactly where you played
it, pickups before the downbeat included. Notes are not moved onto the beat. When you play nothing
during the count-in, the clip starts at the record start as before. Recording already starts at
the pre-roll start, so notes in the pre-roll are kept too. With Cycle on, the count-in notes belong
to the first take, whose clip covers the count-in; later laps are one loop each.

Recording from bar 1 with notes played during the count-in makes room before bar 1: the
**pre-count zone**. Its bars count down from bar 1 (bar 0, bar -1, and so on), its lanes are drawn
a little darker, Return to Zero (Home) goes to its start, Play from there plays the pickups, and an
audio or MIDI file export starts there. The zone lasts as long as a clip is in it: delete the clip
or move it to bar 1 or later and the session starts at bar 1 again (undo brings it back). You can
also record from the cursor in the zone, with a pre-roll that reaches into it, or with a cycle range
that starts in it. An audio take recorded from the zone is placed where it was recorded, before
bar 1 too, and so is every lap of a cycle take in the zone. An audio clip's start edge drags back
as far as the start of its file, into the zone too, and the zone grows to it. Moving, pasting or
copying an audio clip stops at the zone's start, as it does for MIDI clips; it never makes the zone
longer.

Because the clip now covers the whole count-in, a take recorded right after an earlier clip on the
same track overlaps it more often, and so merges into it (or starts a take stack) where it used to
start beside it.

A controller you move during the count-in (a sustain pedal, the mod wheel) is kept too. With a note
played, it is in the clip and sounds. With nothing played, it is kept hidden before the clip's start,
as a start trim hides notes; drag the start edge back to reveal it.

A note played before the count-in started (a key already going down as you pressed Record) is not
in the take, and the status line says how many such notes were not recorded. After a crash, the
recovery message says the same about the interrupted take.

A session with clips before bar 1 lists the `pre_count` need: transit builds from before this
feature warn when they open it, and moving its zone clips in one of those builds puts them on bar 1.
A session with an audio clip before bar 1 also lists the `audio_pre_count` need: builds that know
the zone only for MIDI warn when they open it, and moving that clip in one of them puts it on bar 1
with its audio starting later than it should.

## Punching in while playing

Press **Record** (**R** or **F9**) while the transport is playing and recording starts at the
playhead without stopping playback. Every record-enabled audio, MIDI and instrument track records
(inactive tracks do not); with none armed, nothing starts and the status line says so. There is no count-in and no pre-roll
in this case, because playback is already running; they apply when you press Record from a stop.

Over empty space the recording is simply a new clip. Over clips already on the track it lands as
a new take: audio keeps the old clips as the previous take, and the new take plays. MIDI merges
into the clip under it when there is just one and it is not looped; over several clips or a looped
clip, those stay as the previous take. With Cycle on, each lap is its own take. See [Takes and comping](#takes-and-comping).

Press **Record** again while the take records to punch out: the take ends where you pressed it and
playback carries on. Press Record once more for another take. **Stop** (**Space**) ends the take and
stops playback.

Placing the take takes a moment after you punch out. A command you give in that moment, such as
Play from a position or a click in the ruler, waits for it and then applies, in the order you gave
it; the status line says "Finishing the take" meanwhile. Pressing Record twice in that moment
cancels both presses ("Record cancelled"), and playback carries on.

Record does not punch into a selection or a marked range by itself: it starts at the playhead and
runs until you punch out or stop.

A MIDI take keeps your controller state at its edges. A pedal, the modulation wheel, pitch bend,
pressure, any other controller or a program change you held or set before you punched in (also
when you press Record while a loop plays) is part of the take from its first note, so it plays
back as you played it. Where older material resumes after the take, in the clip it merged into or
in the clip it was placed over, that material's own pedals, wheel, bend, pressure, other
controllers and program are restored: a pedal you still held when you punched out is released
there, and a pedal the old clip held is pressed again. Over a looped clip the take is a clip of its
own, and nothing is restored into the loop after it. Transit knows a controller's state from the
moment a track receives that MIDI input (armed or input-monitored), also across a reopen of the
audio device. A value you sent while no track received the input is not part of the take: your
instrument did not hear it either, so the take plays back as you heard it.

## Takes and comping

With Cycle on, Record keeps a take per lap until you press Record again (playback carries on) or
Stop; recording over clips keeps the old clips as the previous take. Press Record while the loop is already playing, anywhere in it, and the first
take runs from where you pressed it to the loop end, then each full lap is a take; audio and MIDI
are cut the same way. One recording records up to 10,000 laps (over five hours of a one-bar loop
in 4/4 at 120 BPM): when it completes its 10,000th lap, recording stops by itself as if you had
pressed Stop, every lap is a take, and the status line says the recording ended at its limit.
Press Record to go on with a new recording. A lap runs from one wrap to the next; the first runs
from where you pressed Record to the first wrap. On audio, a last lap shorter than an eighth of
the loop is not a take; the status line says how long it was, and it stays in the take file. On
MIDI, a last lap is a take when it holds any note or controller. Recording runs at normal speed only: Record is
refused while Half-Speed Playback runs (press Stop, then Record), and Half-Speed Playback is refused while
you record. The takes of one stretch of time form a stack, and the track plays one of them:
the newest when you stop. Takes work the same for audio and MIDI.

- **Take lanes.** After cycle recording the track's take lanes open under it: one lane per take,
  the newest on top, labeled **Take 1**, **Take 2** and so on. A take's clips are highlighted
  where it plays and dimmed elsewhere. Click **T** in the track header (or **Show Take Lanes** in
  the track's right-click menu) to show or hide the lanes; a clip with stacked takes also carries
  an "n takes" chip that does the same. Showing lanes only changes the view.
  Lane headers show the span each take plays in bars.beats (hover for the full list of multiple ranges), and arrangement clip labels include the take number without changing the stored clip name.
- **Choose a take.** Click a dimmed clip in a lane: that take plays over the clip's range, and the
  rest of the track keeps playing. Click a lane's label to play that take wherever it was
  recorded. A shorter take plays over its own range, with the longer take around it; choose the
  longer take back and it is one clip again, with its notes and fades whole. Each choice is one
  undo step.
- **Flatten Takes** (the lane menu at the label's right end, the track menu, or the clip menu for
  that stack) keeps what plays and removes the other takes. One undo brings them back.
- **Delete Take** (the lane menu) removes a take that is not playing, after asking: the
  question's **Delete Take** button, or Enter, confirms.
- A frozen track's takes cannot be changed: unfreeze it first. A frozen track cannot be armed
  for recording either: its R button says so on hover, and clicking it says so on the status line
  (a group's R skips it and names it). One armed before it was frozen can still be disarmed, but
  Record refuses to start while it is armed and frozen, naming it.
- **One number per recording.** Every track recorded together gives the same take number to the
  same lap, audio and MIDI alike: the next recording's first lap gets one more than the highest
  take number already under any of its tracks, and each later lap one more again. A track can
  therefore skip numbers (Take 1, Take 2, Take 4): a track added after the first recording, or one
  that sat out a recording, starts at the recording's number; a MIDI lap in which nothing was
  played, or an audio last lap too short to be a take, leaves its number unused on that track. The
  status line counts the recording's takes as the laps that made one, on every track.
  A first recording over empty space gets no number only when every track places one clip and all those clips belong to the first lap.
  A MIDI recording that merges into the one clip under it keeps that clip's number.
- **Sessions recorded before this build** keep their take numbers. Those were counted per track,
  so tracks recorded together may show different numbers for the same recording, and two
  recordings may carry the same number on two tracks; check the lanes. The next recording gets one
  number on all its tracks.
- **Crash recovery** gives the interrupted recording the take numbers Stop would have given it,
  audio and MIDI together, and places it as Stop does: the audio a recovered take covers, in a
  cycle's laps and inside a punch too, stays on the track as the previous take. Recovering again
  from a later autosave does not place the take a second time.
- **A recording that cannot be placed.** A recording that would need a take number past
  4,294,967,295, or whose audio or MIDI cannot go where it was recorded (its track was deleted, or it
  would keep the material under it on a frozen track as the previous take, and a frozen track
  cannot gain a take lane, or it would go on a frozen track at all: transit never unfreezes a
  track or renders it again for you), is not placed at all, neither its audio nor its MIDI: its take files are kept and listed
  as kept but not placed, its MIDI journal is kept on disk (and listed too), and the status line
  says "Recording kept but not placed:" and why.
  When transit successfully retains the recording in its autosave folder, it offers that refusal-time session again on later launches. Recovering it can refuse placement again; unfreezing or editing the recovered session does not update the retained snapshot. Without an autosave folder, or if retention fails, the original recording files remain on disk, but no separate recovery offer is guaranteed.
- **A recording whose MIDI journal crash recovery cannot use.** When recovery cannot use the MIDI journal of an
  interrupted recording (it is missing, is not a journal transit wrote, cannot be opened, or cannot be read), it does not
  place the audio without its MIDI. The journal is never deleted or changed, the recording is kept but not placed, and its
  readable audio takes are listed as unplaced takes. The take files remain in Audio Files. The status line says
  "Recording kept but not placed:" followed by the reason, for example "its MIDI journal is missing", and "Its take files remain
  in Audio Files"; the log adds "Restore journal access and retry recovery to place the pass, or import the audio by hand."
  A journal that the crash only cut off is not in this case: recovery places the complete records it holds and says how many
  events came back.

Swipe comping (picking a range from one take and the next range from another, with crossfades),
renaming or coloring takes and auditioning a lane are not in this version. Logic's Take Folder and
Live's Take Lanes work the same way for everything above.

## DAWproject interchange

**File > Open** opens a `.dawproject` as a new, untitled session with its tracks, mixer settings,
note clips, MIDI expression, tempo and meter, markers, and audio clips. The audio files come out of
the project file into the new session and are written to its Audio Files folder when you first save
it; each clip plays its file with no fades or stretching. An audio track gets the channel count the
project declares when transit has that width. A file whose channel count matches its track plays as
it is; a stereo file on a mono track plays the average of its two sides (the load report says so); a
file and track whose counts differ with more than two channels on either side are left out, never
folded.
Anything the importer does not support (fades, loops and stretching warps on audio clips, devices,
sends, groups, automation) is counted in the load report. So is a muted master channel: the Master
has no mute, so the project's master comes in playing, and a master whose only setting is its mute
adds no master track. An audio clip that cannot be imported,
or that links to audio elsewhere in the project (not played in this version), still covers the clips
under it with silence, and the report says so. Opening a project exported from transit
brings back its audio tracks; for instrument tracks the rendered sound is not imported; the notes play
through the default instrument.

**File > Export DAWproject…** writes those editable parts to a new `.dawproject`. Audible audio and
instrument tracks also include full-length 32-bit float WAV stems, rendered with the track's fader and
pan at their defaults (the project carries those) but with its inserts, sends, the auxes it feeds and
the master's processing in them, and each track is declared at its stem's channel count (the export
names any whose count changed). A mono track gets a one-channel stem and comes back at its level
only when it is sent straight to a two-channel main output, has no sends and no VCA, the master has
no inserts, trim or phase flip, and its rendered right side is silent; any other mono track gets a
stem as wide as the main output, is named in the result, and its panned level may not come back the
same; the devices themselves, routing, groups and parameter automation are
not exported separately, so opening the project elsewhere, or in transit again, does not rebuild that
processing. Track and master volume/pan automation is omitted in favor of the static
mixer values. The Master is always written as not muted: it has no mute. Muted and empty tracks have no stem; inactive tracks are omitted. A track whose group or
VCA is muted keeps its stem, silent as the track is in the mix, and so does one that reaches the main
output only through a muted group or aux; the export then ends by naming those tracks and what is
muted, except a track that has no way to the main output at all. Every muted group a track is inside
is named, nested ones included; along the routing only the first muted group or aux is, so unmute
what is named and export again to get the sound or the name of the next. External Instrument
audio cannot render offline; those tracks keep their MIDI and are named in the result. Solo is written
for each exported track as its own button stands (a solo-safe track, or one in a solo-safe group, is written as soloed while anything is
soloed); Solo on a group, VCA or aux is not carried, and the result names those tracks. The confirmation
dialog states these limits before choosing a location.

When the session has clips before bar 1 (the pre-count zone), the project starts at the bar line
where the zone begins: everything in it (clips, markers, tempo and meter changes) moves later by
those whole bars, so nothing sits before the project's start, and the stems start at that bar too.
Bar 1 falls that many bars into the project: one bar in for a one-bar zone. Opened again in transit,
such a project has no zone; its first bar is the zone's first bar. Without a zone nothing moves.
Markers before the export start are moved to the start, and the export says how many were moved.

## Export Audio

File > Export Audio… (Ctrl+Shift+R) writes the main mix or a bus over the selection, the cycle range or
the whole song, or one file per output path (**Stems by output path**). **Format** is WAV, AIFF or
FLAC, lossless at the bit depth you pick (16-bit, 24-bit or 32-bit float), or **Opus**, transit's
lossy format for sharing: small files that play in every browser, phone and messaging app.
A 32-bit float file keeps levels above 0 dBFS as they are; 16-bit and 24-bit files clip at full scale.

**Consolidated tracks** exports for another DAW: every audio, instrument and MIDI track gets one
stem from the start of the bar holding the session start (bar 1 without a pre-count zone) to the
content end, including leading silence, muted or inactive material, and any real-time delay or track offset. Every MIDI or instrument track, including an empty one,
gets a Standard MIDI File beside it. Rack clips, real-time properties, track offsets, clip edges,
muted clips and loop repetitions follow playback; MIDI effects remain represented by the audio stem
rather than generating new notes. A separate tempo-only SMF carries the session tempo, meter and
markers even when the session has no MIDI tracks. Stems include the track fader and pan and the
master chain. External Instrument audio, including audio on an inactive track, is left out only after
the usual explicit choice that names the track; its MIDI is kept. If an export stops partway through,
the result names any files that completed. The control channel command is `file.bounce_consolidated`
with `dir` and the ordinary format options.

When the session has clips before bar 1 (the pre-count zone), every stem, every MIDI file and the
tempo file start together at the bar line where the zone begins (the start of its first bar, even
when its first clip starts mid-bar), so they line up when imported at one position. Bar 1 then
falls that many whole bars into each file: one bar in for a one-bar zone. Without a zone the files
start at bar 1, as before.

The MIDI files of a consolidated export write each clip as it plays: a note that starts past the
clip's end is left out, a note held over the end stops there, and a looped clip's repeats are
written out. Muted tracks are included, and so is what a Mute lane silences, whether the Mute is the
track's own, its group's or its VCA's. Consolidated exports move markers before the export start to
the start and say how many were moved.

With Opus the bit depth row gives way to **Bitrate**: 96, 128, 160 (the default), 192 or 256 kb/s
for stereo; a mono bus offers 96 (the default), 128 or 160 kb/s.
The encoder is the reference libopus at its highest quality setting, with a variable bitrate that
stays near the rate you pick, so a three-minute song at 160 kb/s is about 3.6 MB. Opus files are
always 48 kHz: a session at another rate is converted as the file is written, and the file is
exactly as long as the range you exported. Opus is mono or stereo; a surround mix or path is refused
(fold it down to stereo, or export WAV or FLAC). The destination's extension follows the format
(`mix.wav` becomes `mix.opus`). transit does not export MP3: Opus sounds better at every bitrate,
and its encoder is BSD-licensed where MP3's is LGPL. Importing MP3 still works, and `.opus` files
import too.

The control channel command `file.bounce_stems` writes one file per audio, instrument and MIDI track
that is active and not muted, as each sounds in the mix. A stem that is silent because the track's group
or VCA, or a group or aux on every way from the track to the main output, is muted, by its button or by
Mute automation over the whole range, is named with the cause in the reply: `notice` says it in short and `silent_stems` lists every one. `file.export_dawproject` replies the
same. Consolidated tracks disregard every Mute, so they have nothing to say.

The control channel's `file.bounce_mix`, `file.bounce_stems`, `file.bounce_consolidated`,
`file.bounce_paths` and `file.export_clips` take `format: "opus"` and `bitrate` in kb/s (6 to 510; the dialog offers the
five above); a `path` ending in `.opus` picks Opus on its own.

## Bounce in Place

Choose **Track > Bounce in Place** (Commit, **Alt+Shift+C**) to print the focused track through
its inserts, before its fader. The print starts at bar 1 and ends two seconds after the last clip
on the track's playing take. Until prints can start before bar 1, this print (and Commit) leaves out
anything a track plays in the pre-count zone before bar 1; the source keeps it. With the source set
to Mute, Mute and deactivate, or Hide, the status line says when that part stops playing; choose
Leave to keep it sounding. There is no notice if the source track or all its clips before bar 1
were already muted. The source's clips and take stacks are always preserved.
Every print (Bounce in Place, Commit, Freeze and File > Export Audio) starts once every insert has already
been running for a few seconds, as live play from a stop does, so a plug-in's start-up does not
land in a print.

- **Destination:** **New track** creates **\<name> bounce** directly under the source and copies its
  volume, output, VCA and sends; the new track joins the source's group. **Existing track** adds the print to the playing take of a visible,
  unfrozen audio track other than the source. It overwrites material inside the printed range,
  preserving material outside it.
- **Source:** **Leave** keeps it unchanged. **Mute** (the default) mutes it only: it stays active
  and its plug-ins keep running; Mute means mute, as in Logic's Bounce in Place.
  **Mute and deactivate** mutes it and deactivates it, stopping its plug-ins while keeping it
  visible. **Hide** deactivates and hides it. To play a deactivated source again, choose
  **Track > Make Active**, **Make Active** in the track's header menu, or click the **inactive**
  tag on its header or mixer strip, and unmute it if needed. Inactive tracks have dimmed names and
  the tag in both views; in the arrangement their color bar turns gray, their clips become gray
  outlines, and the track is striped across its header and lane. A source that is already inactive is refused with "\<track> is inactive:
  Track > Make Active first", and nothing changes.

**Enter** bounces; **Esc** cancels. Choices are remembered for the current session. The destination
is focused after the bounce; one Undo restores the whole operation.

**Track > Show Hidden Tracks…** lists hidden tracks with **Show** beside each and **Show All**.
Showing restores visibility, including access to the takes, without changing mute or inactive
settings. The entry is disabled when no tracks are hidden.

To print only some clips, select them and choose **Bounce in Place** in the clip's right-click menu
or the **Edit** menu (Logic's Bounce Regions in Place). The form's second line gives the span, for
example "2 clips on 1 track, 1.1.1 to 9.1.1". On each track the print runs from the earliest
selected clip's start to the latest one's end, plus a two-second tail, and starts at the span's
start; clips outside the span are untouched. A span that starts in the pre-count zone prints from
bar 1: the zone's part is in the printed file, hidden before the new clip's start (prints do not
start before bar 1 yet; drag the start edge back to reveal it), and what plays from bar 1 on, a held note's tail included, is what the source
played. With **Mute** (the default), **Mute and deactivate** or **Hide**, what the source played
before bar 1 is no longer heard after the print, including unselected clips outside the printed
span. The status line says so unless that content was already muted; choose **Leave** to keep it
sounding, or Undo. Clips that end before bar 1, tail included, are refused, since nothing
of them would sound from bar 1. With clips on several tracks the print is one new
track per source track, placed under each source, so the existing-track choice is unavailable, and
one Undo restores them all. The source choice applies to the whole source track, not just the
span: Mute mutes the track, as in Logic. The Edit item is disabled with no clip selected.

The control channel offers `track.bounce` (alias `track.commit`) with
`{tracks?, destination?: "new" | <track id>, source?: "leave" | "mute" | "mute_deactivate" | "hide", range?: {start, length}}`;
defaults are `"new"`, `"mute"` and the whole track. `range` (session samples) prints only that span, placed at
`start`. `clip.bounce {clips?, destination?, source?}` prints the selected clips' spans as described above. `track.show_hidden {tracks?}` shows the given tracks, or all hidden tracks
when omitted. `track.hide {tracks, hidden: false}` also shows them.

## Quitting while a render runs

File > Quit or the window's close button while an export, a DAWproject export, a freeze, a flatten
or a Bounce in Place is rendering asks first, and nothing is cancelled until you answer. With no
unsaved changes the question is **Quit transit?**, with the line "An export is running. Quitting
cancels it." (it names what runs: "Freezing Bass is running.", "A DAWproject export is running."),
and **Quit** or **Cancel**. With unsaved changes it is the save question with the render named in
it, **Save changes to "Song"?**, "An export is running. Quitting cancels it. Your changes are lost
if you don't save them.", and **Don't Save**, **Cancel** or **Save and Quit**. Enter is the
highlighted button and Escape is Cancel. **Cancel** leaves everything as it was: the render keeps
going and the session is untouched (a take being recorded was stopped when you chose Quit, and is
kept). **Quit**, **Don't Save** and **Save and Quit** cancel the render (nothing it would have
applied is applied and no partial file stays), then save if asked and quit. If that save fails,
transit stays open and the status line says so, for example "Not saved: \<reason>. The export was
cancelled; transit stays open.": the cancelled render cannot be resumed, so start it again when you
are ready.

transit never quits on a question you have not answered. If the render finishes while the question
is up, the question stays and says so ("The export finished.", "The freeze finished."); a finished
freeze, flatten or bounce changes the session, so the question becomes the save question. During a
freeze, flatten, bounce or real-time export the question goes by the changes the session has
recorded; if, once the render is cancelled, transit finds a change only a plug-in held, it asks to
save, saying "The freeze was cancelled.", with **Stay Open** in place of Cancel. The control
channel's `app.quit` asks nothing: it cancels a running render and quits, as it always has.

## Audio setup

### Audio devices on Windows

On Windows the audio system decides how transit talks to the device: **WASAPI** opens through
transit's native WASAPI backend and **ASIO** through its native ASIO backend. There is no Backend
choice in **Audio > Audio Devices**. On WASAPI, **Take exclusive control of the device** opens the
device exclusively (other apps go silent while transit runs); shared is the default.

The ASIO list comes from the registry: transit lists every installed driver by name without loading
any of them. A driver is loaded only when transit opens it (on **Apply**, **Reconnect** or at startup
with ASIO saved), so its channel counts, rates and buffer sizes show once it is open; until then the
lists offer the standard choices. Loading a driver another app is using can take the interface away
from that app, so transit never does it just to list. With `--no-audio` no audio device is listed or opened
at all, so a second copy started that way never touches the driver the first one holds (a second
copy with audio on opens its saved device like the first). When transit quits it releases the driver
it holds before the process ends.

If the device does not open, transit says why and leaves it closed, with no other backend standing
in: the status line and Audio Devices read "The audio device did not open: \<reason>." Fix the cause
(close the driver's settings panel, plug the interface in, free it from another app), then change
a choice and press **Apply**, or press **Reconnect**. If a saved output or input is not connected,
the system's default opens instead and transit says so at startup and on Apply, for example
"Output “X” is not available; using “Y”."

### Audio on Linux: JACK and PipeWire

With the **JACK** audio system (Native JACK, under JACK 2 or PipeWire), transit is one JACK client
with ports `in_1`, `in_2`... and `out_1`, `out_2`... It links `out_N` to the output device's N-th
playback port and the input device's N-th capture port to `in_N`, unless you start it with
`TRANSIT_JACK_AUTOCONNECT=0`. Links you make yourself, in a graph tool or with `jack_connect`, are
yours: transit never explicitly disconnects one. (Closing transit's client, below, takes every
link of its ports with it; that is the server's rule for a client that goes away.)

transit sometimes has to close its client and open a new one: when the server's buffer size or
rate changes while the device runs (under PipeWire: another program forcing a buffer size, a forcing
program leaving, or the graph moving transit to another driver), when you press **Reconnect**, and
when you **Apply** in Audio Devices. When the device opens under PipeWire, transit links its ports
first and waits, at most half a second, for the buffer size the graph settles on, and it remembers
that size for the next open, so the device does not reopen just because it started; a size that
moves after the start costs one reopen, which then settles on the new size. Links other programs
made to transit's ports come back before the device settles, so a link that changes the buffer size
does not make it reopen again. A buffer size you chose that the graph does not run is shown as
declined, and the device runs at the size the graph runs. (This start behavior
has been checked against a simulated server only so far, not yet on a PipeWire desktop.) A buffer size or rate change still
stops the transport and ends a take: the take is kept up to there, the device reopens at the new
settings, and the links you made come back. Before the old client closes, transit notes which other
ports were linked to its ports, and links them again on the new client, under whatever name the
server gave it.

A link does not come back when its port no longer means the same thing: after you choose another
input or output device, links on that side are dropped, and a port whose device channel changed
(fewer channels, or the device lists its ports in another order) loses its links. A link to a port
that is no longer there as an audio port of the same direction (the program was closed) cannot be
made either, nor one to a port whose name is not valid UTF-8 (transit cannot be sure which port such
a name means), and under PipeWire a `jack.self-connect-mode` setting that refuses links to a
client's own ports keeps them from coming back. In each case the status line and Audio Devices say
which links were not restored, and the log names each one. If the server stopped during the
reopen, nothing comes back, even when it is running again by the time the new client opens. Two
limits: a server restart wholly inside the instant between closing the old client and opening the
new one is seen by neither, and the links are read just before the old client closes, so a link
you change in that same instant may not be caught.

#### Recording an application or a virtual device

The Input list shows the devices the server marks as hardware. To record what an application plays
(a browser, a streaming tool), a sink's monitor or a virtual source, tick **Show virtual devices**
under the Input list in **Audio > Audio Devices** (Native JACK only; off by default). The list then
also offers every program or virtual device that has audio output ports and no hardware ports,
each by its client name, for example "Firefox". transit's own client is never offered. Choose one
and press **Apply**, as for any input: transit links its ports to `in_1`, `in_2`... in the order the
server lists them, and its input paths ("In 1", "In 1-2"...) are its own. The checkbox only changes
what the list shows: ticking it reopens nothing, and an input you chose stays chosen and shown when
you untick it. With no input chosen, transit still opens a hardware input, never a virtual one.
A sink's monitor is listed as **System Audio (monitor of ...)**; when it is the monitor of the
output transit plays to, the entry adds ", transit's output": it is recorded but not monitored,
because monitoring it would play the output back into itself. Any other virtual device or monitor is
monitored once you turn on **Monitor this input** (see "Hearing an input that may carry playback").

Choosing a virtual device can make the server change its buffer size or rate; transit then stops,
keeps the take and reopens, as for any buffer size change. Another program's processing delay is
not known to transit and is not compensated.

An application playing several streams at once shows as one device whose ports can change from one
open to the next. transit remembers the ports a virtual device had when its paths were made. When
the device comes back with other ports, or the same ports in another order, every path over a port
that changed is listed as unavailable ("ports changed"): it is silent and refuses to record, and its
definition is kept. It works again when the original ports return, or when you press **Use the
current ports** on the I/O paths page while the transport is stopped. The same holds when a
name that was a hardware device comes back as a virtual one (its hardware ports gone, a monitor
left): paths made on the hardware, or brought over from an older build's table, are off until you
use the current ports. A track wider than its path also reads the ports after it; if one of those
changed, that track's input is off as a whole. transit can tell a changed
port name, not a different stream that reuses the same name. A hardware insert or External
Instrument measurement made through a virtual device, and a loopback calibration, apply only while
the device has the ports they were measured through; otherwise they say **Measure again**.

An input you chose that is not on the server, hardware or virtual, opens no input: the output keeps
running, and Audio Devices and the status line say "The chosen input "..." is not present; no input
opened. Use Reconnect when it is back." The Input list shows it as "... (not present: no input
opens)". transit never records from another device instead. When it is back, press **Reconnect**.

#### Hearing an input that may carry playback

On Linux an input can carry whatever the sound server connects to it, the computer's own playback
included. transit monitors an input as your tracks ask when it is a sound card chosen by its own
name (ALSA) or a hardware device in the JACK list. Every other input is recorded and metered but not
monitored until you say so: **default**, **pipewire**, **pulse** and the like on ALSA, the software
cards (Loopback, Dummy), a virtual device on Native JACK, and a card chosen by its name while another
card of the same name is connected, because transit cannot tell which of the two it opened. A track
that would otherwise be heard shows a small struck badge on its **I** button, and Audio Devices shows
**Monitor this input** under the Input list while the input is open (arm a track to open it; an
External Instrument with a return opens it too). To hear such an input:

1. Turn your speakers down.
2. Arm the track, open **Audio > Audio Devices** and tick **Monitor this input**.

It takes effect at once and holds for the input as it is open now. It is not saved: when the input
or the output closes or reopens (a device change, **Apply**, **Reconnect**) or you open a session, it
is off again. To hear a microphone without it, choose the sound card by its name in the Input list.
That can fail while a sound server holds the card: it is then missing from the list or does not open.
Release it there (for example, set its profile to Off in pavucontrol) or use **Monitor this input**.

Hardware that returns on such an input is silent until you tick the box: an External Instrument's
card says **Silent: the input is not monitored** and a hardware insert's card **Not monitored**.
Rendering in real time and **Measure** are refused meanwhile, so no file is written without the
hardware in it.

The monitor of the output the session plays to is never monitored where transit can tell (on
Native JACK). transit recognizes it by its name: when the server gives the monitor a name of its own,
such as "Built-in Audio Monitor" (PipeWire with `jack.merge-monitor` turned off), it gets **Monitor
this input** like any other and stays silent until you tick it. Leave it off for the output the
session plays to. transit does not see routing made outside it: a link made in a patchbay, or a stream
the sound server moves after you ticked the box, can bring the output back into an input that is
monitored. The same goes for a loopback channel of an interface.

### The playhead and output latency

While transit plays, the playhead and the position readouts show what Main is playing now: the
audio leaving your interface, as far as the audio system reports its output delay. Plug-ins that
report latency make transit render ahead of what you hear (delay compensation), and the interface
adds its own output delay; the playhead sits behind the render by both, so it lines up with the
sound. Commands that act "at the playhead" while playing act where the playhead is drawn: Add
Marker, Cycle on, Rewind and Fast Forward, the tempo and meter fields, step entry, slice placement
and the audio editor's zoom. A click on the ruler moves the playhead at once, and it waits there
until the new place is heard.

**Audio > Audio Devices > System** shows an **Output latency** line beside the Calibration line:
the interface's output delay as the driver reports it (transit does not verify it) plus the plug-in
delay compensation. When the audio system reports its buffer only, or no output delay at all, the
line says so, and the playhead may run ahead of the sound by what is not reported. A loopback
calibration times the round trip and is not used for the playhead.

After a change of what delays the audio (inserting, removing, reordering or bypassing a device, a
routing change, adding or deleting a track, freezing, Low Latency on or off, or a plug-in changing
its own latency), the row under the line says **Estimating: audio timing not settled** for a moment, from
under half a second in a small session to several seconds in a large one; meanwhile the playhead
may be off the sound by up to the compensation involved, and it waits in place while the
compensation grows. Fader, pan, mute, solo, parameter moves and clip edits change nothing here.
With **Delay Compensation** off that row says so: the playhead follows Main through the master
inserts only, and tracks with latent plug-ins sound later than it.

Meters, the metronome's visual pulse and the MIDI Monitor still run slightly ahead of the playhead,
and a punch in on the fly starts its take where the audio is rendered, up to the same delay after
the drawn playhead.

### Recording timing

The metronome is delayed with the music. When plug-ins report latency, transit renders ahead and
delays every track so they all reach your interface together; the click (and the count-in click)
goes through the same delay, so you hear each click on the beat of the music you hear. Hardware
following transit's MIDI clock plays with both.

What you record lands where you played it against that click and music:

- **Monitoring through transit** (Input Monitoring, Monitor Armed, an amp simulator or a software
  instrument on the track): you hear yourself through the same delay as the click and the music,
  and the take is placed as you heard it.
- **Monitoring off**, direct monitoring on your interface, or an acoustic instrument in the room:
  you play to the click and the music as they reach you, which is later than transit rendered
  them, so transit moves the take back by that delay. A MIDI track playing an external hardware
  synth is placed the same way.
- **A hardware synth's return** through an External Instrument is placed by the instrument's
  latency (see Recording a hardware synth).

Right-click a track's input-monitor button (I) for Recording timing: Auto, As heard or As
monitored; while the track is armed a letter beside R shows which one the take is placed by (H,
M, or S for a return of what transit sends). On Auto, an instrument track shows M, and so does a
MIDI track that does not send to an external port: its notes stay where transit scheduled them.
Choose As monitored when you play through transit and time yourself to what you hear back.
Choose As heard when you hear the instrument directly, and when you record the audio of a synth
that transit sequences from a MIDI track.

Takes recorded before this release stay where they are. With no latent plug-in in the session
nothing is delayed and audio takes do not move. Notes recorded from a MIDI track that plays an
external hardware synth are placed where you played them; earlier releases placed them where
transit scheduled them, about 3 ms later.

**With Delay Compensation off**, tracks are no longer delayed to line up: the click goes through
the master inserts only, so it lines up with tracks that have no latent plug-ins, and tracks with
latent plug-ins sound later than it. Takes recorded with monitoring off are moved back by the
master inserts' delay alone. Hardware following transit's MIDI clock is not delayed by the master
inserts: with a latent plug-in on the master (a lookahead limiter, for example) the hardware plays
ahead of the click by that plug-in's delay when you hear it from its own outputs, and lines up
again when you monitor it back through transit.

The metronome's visual pulse and the step lights still follow the rendered position, so with
latent plug-ins they flash slightly before the click you hear.

### Input and output paths

**Audio > Audio Devices > I/O paths** names channels of the open devices as paths ("In 1",
"In 1-2", "Out 3-4", or names you give them), and tracks, sends and inserts pick a path by name.
The heading names both devices with their channel counts, for example "Input: Scarlett 2i2 USB,
2 channels. Output: Scarlett 2i2 USB, 2 channels." A device with more than 32 channels opens them
all, but transit uses the first 32 and says so there.

Output paths and Main belong to the output device. Input paths belong to the input device that
actually opened: on ASIO the driver (input and output are one), on WASAPI the input Windows pairs
with the output, on JACK the chosen input port group (hardware or virtual), on ALSA and CoreAudio the input device.
Switching to another input brings that input's own paths; switching back brings the first ones
back. On ALSA and CoreAudio an input you chose that is not connected opens no input (Audio
Devices names it); transit never records from another device instead. When two connected input
devices have the same name, transit cannot tell them apart: the input opens with default paths,
nothing is saved for it and no measurement applies through it, and the heading says so.

A new input gets "In 1" per channel and the stereo pairs. When the input opens narrower than its
paths, the paths that need channels it lacks are listed as unavailable, with why, and kept; when it
opens wider again they work again, and the default paths of the new width that are missing are
added. A default you removed stays removed until the input opens wider than before. When inputs are
open and no input path can be used, the Inputs list says "No input paths" and offers **Add default
paths**, which adds the defaults that are missing and changes nothing else.

An input path is unavailable when it needs a channel the input does not have, when an output
path has the same name (rename one of them), or, on a JACK virtual device, when a port under it
changed (above). A track's input that names no input path of this
input is unavailable too, except a plain label such as "In 3" or "In 3-4", which reads those
channels while the input has them. A track on an unavailable input hears silence and refuses to
record, naming the input; it never records another channel. The session keeps the name, so the
machine it came from still finds it. The track's input menu marks unavailable paths and offers
numbered inputs up to channel 32. A hardware insert returning
on it runs dry, an External Instrument has no return, and measuring through it is refused.

A hardware insert or External Instrument measurement remembers the input it came back through and
is used only while that input is open; through another input, or one a figure from an older build
cannot name, the card says **Measure again** and the insert counts no latency, as an unmeasured
one does. A result waiting for **Keep** is dropped when the device, its input or the rate changes. Paths and measurements are saved on this
machine in ui.json, never in the session. So **Keep** is not an undo step, and Undo does not bring back a
measurement that Keep replaced; on an External Instrument's card the manual latency, MIDI Out and
Return are edits of the session, and each is one undo step.

A measurement also remembers the rate the audio device ran at and how transit timed its input. On a
device whose input and output run together (native ASIO, JACK) at 1x, transit lines the input up with
the output exactly, so the part of a round trip that comes from converting between the session's rate
and the device's is the same every time, and a measurement taken with the device at one rate stays
sample-aligned at another: that part is recomputed for the rate in use. The insert's card, the table in
Audio Devices and the External Instrument's card still add **measure again at this rate** when the
device runs at another rate than the measurement's, because the interface's own delay can change with
the rate. With input and output on separate streams (WASAPI, or an input on another device) the figure
is used as measured and says **measure again at this rate** whenever the device's rate or the input
timing differs from the measurement's.

After the transport plays at another speed with the interface at another rate than the session's, the
input timing stays changed until you stop (or locate) at 1x: until then measured figures are used as
measured and say **timing changed: stop at 1x, then measure again**, and a manual External Instrument
latency says **timing changed: stop at 1x, then check the manual latency**. With the interface at the
session's own rate there is no rate conversion to time, the input is read exactly as before, and these
hints never show; a figure measured with the interface at another rate still says **measure again at
this rate**. A measurement saved by v0.7.4 or older did not record the device's rate, so it
shows **measure again at this rate** at every rate, the session's own included, until you measure it
again once. A manual External Instrument latency is yours and is never changed.

Upgrading from v0.7.3 or older: output paths are kept. Input paths made by hand for an input that
was a different device from the output are not shown for that input; they stay in the settings
file, unused. A WASAPI input starts from the default paths. A measurement whose return input cannot
be established says **Measure again**. Going back to an older build: a table an older build
saved shows its own input half as it was; a table this build made has no input paths, which
v0.7.3 fills with the defaults, while v0.7.0 to v0.7.2 fill them only for a separately opened
input (ALSA, CoreAudio) and show none on ASIO, WASAPI and JACK until you add them.

### Low Latency mode

Turn on **Low Latency** in the transport bar or **Options** when playing an instrument or monitoring an input through a long effect chain. It temporarily bypasses eligible software audio inserts on armed or monitored tracks, their downstream buses, and the master. The master is included even when no track is armed. Inserts with the largest reported latency are bypassed first; equal latencies use stable track and insert identities.

Set **Low Latency limit** in **Audio > Audio Devices > System**. The limit is the cumulative added processing latency of each live route, in milliseconds; 0 ms removes all eligible positive-latency inserts. Instruments, MIDI effects, hardware inserts, and user bypass settings are preserved. Unrelated playback tracks stay compensated and can still determine the shared latency, so the limit is not a guarantee of total playing delay.

The button is lit while enabled and says pending until the prepared plan applies. Dimmed insert chips and device cards show **bypassed by Low Latency** only after adoption. The status line reports the number of bypasses and the reduction in shared latency once per toggle. Manual bypass remains in effect when the mode is turned off. Low Latency can't change during a take: while a recording is starting or under way, the button, the Options item and the limit are unavailable and say so, so the take keeps the timing it started with; change it before you record or after you stop.

The button tooltip and diagnostics show **Path latency**, the adopted shared/Main engine latency plus the device's reported output latency. This is not a physical round-trip measurement or a latency promise for an unpadded cue. Unknown device output latency is shown as unknown; with Delay Compensation off the figure is unavailable because paths are not aligned. Copy diagnostics includes the same readout.

The mode and limit are saved per machine in ui.json, never in the session or undo history. Offline export, freeze, commit, stems and Bounce in Place use the full user-enabled chain. A real-time render through the open Player temporarily requests the full chain and restores the machine preference afterward.

In **Audio > Audio Devices > I/O paths**, enable **Live (no shared padding)** on a named output other than Main to hear a cue as soon as its own sources align, without waiting for slower outputs.
The checkbox is saved on this machine, leaves inserts active, and is ignored by offline renders.

### Monitor Armed Tracks

**Audio > Monitor Armed Tracks** is on by default: an armed audio track is heard while the transport is stopped and while you record, and plays what it already holds during playback. Turn it off when your interface has its own direct monitoring, so you do not hear the input twice (once from the interface, once through transit). With it off, arming an audio track does not monitor it, recording is unchanged (the take still holds the input), the track plays what it already holds while you record, as an unarmed track does, and a track's **Input Monitoring** button (I) still monitors it when you turn that on. Either way, an armed audio track's meter shows its input level whenever the track is not playing its own material: while the transport is stopped and while you record. When the track is not monitored (the option off and Input Monitoring off), that reading is the input as the take records it, before the track's inserts and fader, and nothing you hear changes; when it is monitored, the meter shows the monitored input after the inserts and fader, as it always has. During playback that is not recording, the meter shows what the track plays. Instrument and MIDI tracks are not affected: an armed instrument track still plays what you play into it. Low Latency follows the same rule: a track that is not monitored does not count as a live path. Whenever an armed or monitored track switches between its input and what it otherwise plays (the option, Input Monitoring or arm turned on or off, a recording starting or stopping, the transport stopping), the switch fades over 5 ms instead of happening at once; when playback starts, the track's clips start at full level on their first sample. A frozen track plays its render and never monitors its input. The choice is saved on this machine in ui.json, never in the session, and opening a session does not change it.

## Sampling what the computer plays

To sample a browser video or another app, record it as you would a microphone. In
**Audio > Audio Devices**, open **I/O paths**, tick **Record what the computer plays** under
**System Audio**, choose the output to capture (the system default unless you pick one) and press
**Apply**. Then set an audio track's input to **System Audio**, arm it and record while the sound
plays. Dragging the recording into a sampler comes in a later release; until then the take is a
file in the project's Audio Files folder.

When System Audio captures the output the session itself plays to, or transit cannot tell the two
outputs apart (a session on an ASIO driver, for example), the input is recorded but not monitored,
because playing it back would feed that output into itself. An armed track records and shows its
input level as usual; a track with only **I** on records nothing and shows no level. A track that
would otherwise be heard carries a small struck badge on its **I** button whose hover says why, and
Audio Devices says the same under the System Audio status; you already hear what you are sampling
on that output.

transit compares the output it plays to with the output System Audio captures. It cannot see
routing outside transit: a virtual mixer, a virtual cable or the Windows **Listen to this device**
setting can still carry one output into the other, and monitoring System Audio would then play the
output back into itself. If your computer is set up that way, turn **Monitor Armed Tracks** and the
track's **I** off before you arm the track; recording is the same. An interface's own loopback
input, or a "Stereo Mix" input, is an ordinary input to transit and is monitored like one.

On Windows transit captures the output itself (WASAPI loopback), whatever driver the session uses,
at that output's own rate, converted to the session's. The capture follows that output's clock, not
your interface's: Audio Devices shows the latency it adds and the small drift transit measures and
corrects. A 5.1 or 7.1 output is folded to its front pair (the center channel, the dialogue, is
dropped, so a stereo output is the better pick), and the clip is not lined up with the rest of the
session, so move it into place by ear. If transit (or another app) has that output open in
exclusive mode, Windows refuses the capture and Audio Devices says so; pick another output or open
the device shared. The input itself opens with the track's input, so System Audio needs an input
device to ride on. On Linux the PipeWire or PulseAudio monitor of an output arrives as an input
already and is listed as **System Audio (monitor of ...)** where transit can tell; on Native JACK,
tick **Show virtual devices** to list monitors and applications (see "Recording an application or a
virtual device"); otherwise route the monitor to transit's input in pavucontrol's Recording tab or
in qpwgraph, with your speakers turned down first. Leave **Monitor this input** off while you
record the output the session plays to: you already hear it there. macOS needs a virtual audio
device for now.

System Audio records what the computer plays, as a loopback cable would. You are responsible for
the rights to what you record.

## Instruments with more than one output

Some instrument plug-ins, drum machines above all, have more outputs than the main one: a snare, a hat, a room. When an instrument declares them, its card in the Devices pane shows an **Outputs** button under the format line that says what is free: **9 extra outputs** while none is routed, **6 of 9 outputs free** once some have their own track, **All 9 outputs in use** when every one has. The card of an instrument with a single output has no button. The button is unavailable while the track is frozen, and reads **Feeds 3 tracks** when the plug-in is not loaded but tracks still wait for its outputs.

Click the button (or press Enter or Space on it) for the **New Track from Output** list, which opens upward: one row per output ("2 · Snare (stereo)"), up to twelve at a time before it scrolls; the arrow keys move through it. Pick a row and transit adds a receiving track after the instrument's track. A receiving track is an aux track fed by that one output; put effects on it, mix it and route it like any aux track. An output that already has a receiving track shows that track's name and cannot be picked again.

Things to know:

- The plug-in's main output usually still carries everything, the outputs you took included, until you tell the plug-in itself to stop sending them there. Until then a sound can be heard twice, once on the instrument's own track and once on its receiving track. The plug-in's own window is where that is set.
- Muting the instrument's own track keeps the receiving tracks playing. Mute a receiving track on its own to silence just that output.
- A receiving track cannot be recorded to audio yet ([#319](https://github.com/transit-audio/transit/issues/319)).

## Plug-in windows

On Windows, plug-in editor windows stay with transit's window: minimizing transit hides them and
restoring it brings them back where they were; returning to transit (Alt+Tab, its taskbar button
or a click on its window) brings them in front of it. They have no taskbar buttons of their own and
are not listed in Alt+Tab. Clicking a plug-in that already has its window open (its mixer insert,
its device card's title, or Open Instrument Editor) brings that window to the front instead of
opening a second one. To keep each plug-in window apart, with its own taskbar button, turn off
**Window > Plug-in Windows Follow transit**; the choice is saved per machine. A plug-in that stops
responding does not hold transit up: its window simply stops following until it answers again.
Windows a plug-in opens by itself (its own preset browser or a licensing dialog) are not grouped.
Returning to transit by clicking a plug-in window brings up only that window; the main window and
the other plug-in windows come up on your next click on the main window.

**Scale.** On a scaled Windows display (150% and so on) a plug-in window's menu (the ≡ button in
its header strip) has a **Scale** submenu: **Auto**, 50%, 75%, 100%, 125%, 150% and 200%. The choice
is remembered for that plug-in on this machine as soon as you pick it (it is not saved in the
session). Its first line says how the editor is drawn now:

- **Drawn by the plug-in at the host's factor**: the plug-in takes the scale transit sends and
  draws itself sharp at it. Auto sends the display's scale; a percentage sends that.
- **The plug-in's own zoom (no stretch)**: transit sends nothing; the plug-in's own zoom control
  sets its size.
- **Stretched by Windows**: for a plug-in that cannot take a scale from transit, Windows enlarges
  its 100% drawing to the display's scale (softer than a sharp drawing, but the right size). Only
  100% (its own drawing) and the display's scale are offered then; the other sizes are shown
  disabled with the reason. Some plug-ins (those drawn by the graphics card) show a black window
  when stretched: pick **The plug-in's own zoom** or **Automatic** to get the picture back.

Only **Stretched by Windows** stretches: a plug-in window is stretched only when that mode is the
one picked for it. Automatic never stretches, at any size. Auto picks the first for a plug-in that
takes the scale; a plug-in that cannot take it opens at its own size. If it is too small, choose
**Stretched by Windows** for that plug-in (a hint line in the submenu says so). In Automatic, a
percentage such a plug-in cannot draw itself is not applied: it keeps its own size, and the first
line and the hint say that the size needs **Stretched by Windows**. Some plug-ins take the scale and still draw at their own size: if one opens too
small, choose **Stretched by Windows** or **The plug-in's own zoom** in the same submenu (a hint
line appears when the plug-in kept its size). A new percentage applies at once where the plug-in
allows it; a change between drawn and stretched needs the editor's window made again, so transit
closes and reopens that editor by itself (the plug-in, its sound and its settings are not
touched). transit attempts to preserve the editor window’s position. If the plug-in still does not draw as picked, the
submenu's first line says what it draws. A plug-in is never scaled twice. On macOS the system scales plug-in windows
itself, and on Linux only plug-ins that take a scale from transit can be scaled; neither has the
header strip's menu yet.

A plug-in preset name may contain dots: **Save As** keeps the whole name and adds the file
extension after it, so "Bass v1.5" and "Bass v1.2" are two files (`Bass v1.5.vstpreset` and
`Bass v1.2.vstpreset`). Before 0.7.1 the name lost the part after its last dot, so two such names
could write one file.

On Linux, VST3 and CLAP editors open in an X11 window of transit's, from the track header, the
device card and the mixer slot, as on Windows. On a Wayland desktop they open through XWayland,
the X11 compatibility layer GNOME and KDE start by themselves: the plug-in sees X11 either way, so
nothing needs setting up. Windows plug-ins run through [yabridge](https://github.com/robbert-vdh/yabridge)
open their editors the same way (yabridge embeds the Windows editor in that X11 window). The
editor window takes the size the plug-in asks for and follows it when the plug-in resizes itself;
its scale is the desktop's (`Xft.dpi`, which GNOME and KDE set from their scaling setting). With
**Window > Plug-in Windows Follow transit** on, minimizing transit hides the editors and restoring
it brings them back, and they have no entry of their own in the taskbar. What does not work yet on
Linux: the editor window has no header strip (presets, Save, Bypass and MIDI Learn stay in the
device card and the mixer), keyboard focus can stay with the main window until you click into the
plug-in, and an editor keeps one scale on every monitor ([known issues K92 to K94](known-issues/README.md)).

## FX channels and sends

+ FX Channel (the mixer button, Track > Add FX Channel, or the arrangement quick-add) adds an FX channel and
its bus and nothing else: no track gets a send, whatever is selected. Sends come from a strip's
**+ Send** slot. Its **New FX Channel...** entry creates the channel and a send to it from that
strip at -12 dB, in one undo step, the way Logic and Live do it. Escape in the arrangement, or a
click on empty space below the tracks or in the mixer, deselects the clips and tracks: no mixer
strip or track header is highlighted. The edit cursor keeps its track, which stays the target of
cursor commands (Paste, Split, New MIDI Clip) and of the Devices pane until you click a track
again. Clicking a track header selects the track and clears the clip selection; the last click
decides what Delete removes. Deleting a group, several tracks or a track that holds clips asks
first, and the button says what goes (**Delete Track**, **Delete 3 Tracks**, **Delete Group**).
In every such question Enter presses the highlighted button and Escape cancels: in the
save-changes question Enter is **Save**.

Send levels, volume and send automation lanes and MIDI Learn's volume and send mappings use the
channel fader's scale and stop where it does, at +6 dB, as in Ableton Live and Logic Pro. A level
saved higher by an earlier build is kept and shown as it is (the control sits at the top) until you
change it; moving an automation point only in time keeps its value.

Track and master volume automation, the trim lane and a VCA's fader follow their lanes sample by
sample, so a breakpoint acts on its own sample and the level is the same at every audio buffer size
and in a bounce, as Ableton Live documents for volume automation and Logic Pro offers with Sample
Accurate Automation. Several points at one time read the first point's value at that time and the
last one's after it. A master fader stored above +12 dB plays at +12 dB.

## Main bus monitoring

The Master has a fader and no mute. The **M** on the main bus strip and on the Master's
arrangement header is grayed out and does nothing, and a MIDI control mapped to the Master's mute
changes nothing (the status line says "The Master has no mute."). The Master has no Mute
automation lane, and the MIDI Mappings window offers no mute for it. A session saved by an earlier
build may hold a Master mute or a Master Mute lane, neither of which ever silenced anything:
transit keeps them in the file as they are, shows neither, and plays, bounces and exports the
session as it always did.

The main bus strip (the rightmost strip in the mixer) has a monitoring set beside that M: **Mono**,
**Dim** and **Ref**. They change only what you hear from your speakers or headphones, after the
master fader. An export, a bounce, a freeze, a stem, a send and the meters never have them: a bounce made
with Mono or Dim on is identical to one made with them off. They are settings of this computer,
kept with the audio settings, not part of the session, and never an undo step.

- **Mono** sums the left and right sides to mono, each at -3 dB, to check how the mix holds up on
  one speaker. It works on a stereo main bus only: on a wider one it is grayed out and its hover
  text says why, and your choice comes back when the main bus is stereo again.
- **Dim** turns what you hear down 20 dB until you press it again.
- **Ref** plays at your stored reference listening level while it is on. **Alt+click** on Ref
  stores the current monitor level as the reference. The monitor level itself (0 dB, the default,
  down to silence) is set with the `mix.monitor` command for now; the master fader stays the mix
  level.

The line under the main bus's readouts, **INT**, is the integrated loudness of the mix in LUFS
(ITU-R BS.1770-4, gated, as streaming services measure it), running since the last reset. It
measures the mix after the master fader, before the metronome click joins it, not what Dim or Ref
make of it, so it reads the same as a render of the same program. Click it to reset it;
starting the transport from a stop resets it too. A dash means nothing loud enough has played
yet. Under the strip's name, the main bus shows the output path it plays on and the audio device
that path feeds ("Out 1-2 · Speakers"; the path alone while no device is open).

## A plug-in that stops responding

If a plug-in stops responding (its editor turns white), transit names it in a message. Plug-ins share one plug-in thread, so the others wait for it, and new plug-ins load one at a time after it. Audio keeps playing, **Save now** saves the session with each plug-in's last stored state, and **Hide \<plug-in>'s windows** hides the plug-in windows while transit waits; if the plug-in returns, everything works again and the hidden editors are closed (open them again from their slots), otherwise save and restart. End Task on the plug-in's window would end transit ([troubleshooting](troubleshooting.md#a-plug-in-stopped-responding)).

## A plug-in that puts out invalid audio

When a plug-in puts out invalid audio (a sample that is not a number, or is infinite), transit silences its track, and the status line names the plug-in and the track: "Tape Hiss on Keys put out invalid audio, so Keys is silenced. Press Stop to restore it, or remove the plug-in." On an aux or the Master, everything passing through is silent. The track stays silenced, and marked with a small circle-alert on its mixer strip, its track header and the plug-in's insert slot, until you press Stop (also when transit is already stopped) or remove or replace the plug-in; Play alone does not bring it back. Pointing at a mark says the same as the status line. An export is silent on that track from the failure on and its report names the plug-in, the track and the time; a real-time render starts with every track restored and names a plug-in that failed during it.

## Multicore mixer render

transit renders mixer strips on several CPU cores (one render worker per core, minus one for the
audio thread, at most eight). Each block gives the strips a deadline: a strip that misses it is
silent for that block and is counted under **Render worker figures** in Copy diagnostics
([troubleshooting](troubleshooting.md)). Sessions with sidechain keys render on the workers too,
through a dependency graph: a keyed strip starts once its key source has rendered. Strips that read
a live input or hardware (monitored audio tracks, External Instruments, hardware inserts) render on
the audio thread as before.

To render every strip on the audio thread instead, start transit with the environment variable
`TRANSIT_RENDER_POOL=0` (for example `set TRANSIT_RENDER_POOL=0` in a Windows command prompt
before `transit`, or `TRANSIT_RENDER_POOL=0 transit` on Linux and macOS). Do this when a plug-in
misbehaves on a worker thread: its track drops out, or keeps going silent while Strip overruns
(busy) keeps rising, as when a plug-in hangs ([known issue K89](known-issues/README.md)). Unset,
or `1`, uses the workers. An app opened from the Start menu, a desktop shortcut or Finder does not
see a shell variable, so set `TRANSIT_RENDER_POOL` as a user environment variable instead (Windows:
System Properties > Environment Variables; macOS: a launchd user environment or a shell launcher)
and restart transit. If only sessions with sidechain keys misbehave, set `TRANSIT_RENDER_GRAPH=0` the
same way instead: those sessions then render on the audio thread, and sessions without keys keep the
workers.

Set `TRANSIT_RENDER_TAIL=1` the same way to opt into rendering the aux and bus tail through the
graph (#174 slice 2). Unset or `0` keeps the serial tail, the default until the paired measurement;
other values are logged once and treated as unset. `TRANSIT_RENDER_GRAPH=0` disables the tail graph
even with this opt-in. Masters still render on the audio thread after the tail.

The tail graph requires a render pool, an audio-thread block without forced serial rendering,
both graph switches on, a worker slot for every task strip, and at least four phase-1 strips plus
live auxes combined. Live auxes count toward that threshold. Only an away tail strip forces the
tail recovery path regardless of the switches or counts; away phase-1 strips alone use the
existing recovery path.

## Instrument level and the track fader

Each built-in instrument has its own output level ahead of the track's fader: **Level** on the
Macro Oscillator, Modal Voice, Texture Synth and Resonator, and **Output** on the Sampler (the last
panel of the sections row, on every view). The fader starts at 0 dB, as in Ableton and Logic, so
the instrument's level is where a new track keeps its headroom: the synths and the Sampler all
start at -12 dB, which leaves room for chords and stacked hits before the mix reaches full scale. A
factory preset that sets no level loads at the same -12 dB. The Sampler's pads and zones keep their
own 0 dB Level as trims under Output. A session saved before this change plays an instrument
whose level was never set quieter: a synth whose Level knob was never moved by 6 dB (unless it was
added from the browser or a factory preset was recalled on it, which stored the level), a Sampler
by 12 dB. Raise its Level or Output, or the track's fader, once.

## Macro Oscillator

The Macro Oscillator is a built-in instrument (choose it from a track's instrument slot): up to 16
voices, or one mono voice, with 24 synthesis models, from virtual analog, waveshaping and FM through grain, additive,
wavetable, chords and speech to swarms, noise, string and modal physical models and three drums.
It is a port of Émilie Gillet's open-source macro oscillator firmware (MIT license), by way of
Oliver Rockstedt's Rust port (MIT): the digital synthesis is the original's, checked sample by
sample against her C++ code, but it is a port, not an emulation of the hardware module or its
analog stages. Their license notices are in **Help > About transit**.

- **Model** picks the synthesis model: the picker under the display lists all 24, numbered,
  Pitched first and Noise · Perc after, each button printing a short name (hover it for the full
  name); click one, then the arrow keys step through them (left and right one, up and down a row).
  The model card above the display shows the model's name and a one-line description.
  **Harmonics**, **Timbre** and **Morph** are the model's three tone controls (the large knobs under
  Tone); what each does depends on the model, and the knob labels, like the pad's axis names, change
  with it (the table below lists them; hover a control with the Info panel on, Shift+?, for a
  summary). The square pad beside the display sets Timbre (across)
  and Morph (up) together: drag it, hold Shift to move finely, double-click to return both to the
  middle. A route to Timbre or Morph shows on the pad as a dashed amber trail.
- **Playing**: a note opens the voice's low-pass gate at the note's velocity; releasing it closes
  the gate over **Decay**, and **LPG Color** sets how it closes (filtering as it fades at 0%, a plain
  fade and a longer release at 100%). The drum models ring out by themselves over **Decay**; the Chiptune model holds while its key is
  held and fades over **Decay** after it.
- **Voices** sets how many notes sound at once, 1 to 16 (8 by default); the lights under it show
  each voice (lit: a key holds it; half lit: its release is fading; dark: free), and the display
  above counts the voices sounding. A new note takes a
  free voice, else the quietest voice whose release is still fading, else the oldest held note, so
  the newest note always sounds. A released note fades over **Decay** on its own voice while you
  play on. Each voice has its own noise, so a chord on a noise model is not one noise in unison, and
  an export plays the same every time. Voices add, so wide chords are louder than one note: lower
  **Level** if they clip.
- **Mono, last note, legato** (**Voices** at 1): one note sounds at a time. A note played while another is held takes
  over without restarting the sound (legato); releasing it returns to the note still held. Notes
  played under the sustain pedal are legato too. A legato note takes its own velocity, so the level
  steps mid-phrase, as the original's level input does (Ableton's and Logic's legato modes keep the
  running envelope instead).
- **Pitch bend** spans **Bend Range** semitones (2 by default), **Tune** transposes, and the **mod
  wheel** adds up to 100% to the control **Mod Wheel** names (Timbre by default; Harmonics, Morph or
  Off).
- **Aux Mix** crossfades to the model's auxiliary output, a variation of the sound. **Level** is
  the output level; at 0 dB the instrument peaks at full scale (one LSB, 0.0003 dB, under 0 dBFS),
  and the -12 dB default leaves headroom for chords and the track fader.
- **Tuning**: the port plays at concert pitch, the A above middle C (MIDI 69) at 440 Hz. The original firmware's arithmetic is
  kept bit-exact in transit's code for its tests; the module itself plays in tune because its audio
  clock runs at the rate that arithmetic assumes.
- The voices run at 44.1, 48, 88.2 or 96 kHz. At other project rates they run at the nearest of
  these, still in tune, with their envelopes slightly faster or slower. Changing the model while a note
  sounds can click, as on the original.

### The 24 models

The models in the order of the picker (1 to 16 pitched, 17 to 24 noise and percussion). The last
three columns are what the Tone knobs are called while the model is selected.

| # | Model | Picker | What it is | Harmonics | Timbre | Morph |
|---|---|---|---|---|---|---|
| 1 | Filtered analog | Filtered | Analog waves through a resonant low-pass filter | Resonance | Cutoff | Wave and sub |
| 2 | Phase distortion | Phase | A sine bent by an asymmetric triangle modulator | Bend freq | Bend amount | Skew |
| 3 | Six-op FM 1 | 6-op 1 | Six-operator FM, first bank of 32 patches | Patch | Mod level | Env stretch |
| 4 | Six-op FM 2 | 6-op 2 | Six-operator FM, second bank of 32 patches | Patch | Mod level | Env stretch |
| 5 | Six-op FM 3 | 6-op 3 | Six-operator FM, third bank of 32 patches | Patch | Mod level | Env stretch |
| 6 | Wave terrain | Terrain | A 2D surface read along an elliptical path | Terrain | Path radius | Path offset |
| 7 | String machine | Strings | Divide-down string-machine chords with filter and chorus | Chord | Filter, chorus | Waveform |
| 8 | Chiptune | Chiptune | Square-wave chords with an arpeggiator and a triangle voice | Chord | Arp, inversion | Pulse or sync |
| 9 | Virtual analog | Analog | Two classic waves with sync and crossfade | Detune | Square shape | Saw shape |
| 10 | Waveshaper | Shaper | A triangle through a waveshaper and a wavefolder | Shaper wave | Fold amount | Asymmetry |
| 11 | FM | FM | Two sine operators modulating each other's phase | Ratio | FM index | Feedback |
| 12 | Grain | Grain | A formant oscillator built from windowed sine segments | Formant ratio | Formant pitch | Formant width |
| 13 | Additive | Additive | Sine harmonics shaped into a movable spectral bump | Bump count | Peak harmonic | Bump width |
| 14 | Wavetable | Wavetbl | Four banks of 8 by 8 waveforms, scanned by row and column | Bank | Row | Column |
| 15 | Chord | Chord | Four-note chords from analog or wavetable oscillators | Chord type | Inversion | Waveform |
| 16 | Speech | Speech | Vowel and word synthesis in several speech styles | Speech style | Formant shift | Phoneme, word |
| 17 | Swarm | Swarm | Eight enveloped saw grains in a drifting cloud | Pitch scatter | Density | Grain length |
| 18 | Filtered noise | Noise | Clocked noise through a resonant filter | Filter type | Clock rate | Resonance |
| 19 | Particle noise | Particle | Random dust clicks through filter networks | Pitch scatter | Density | Filter type |
| 20 | Inharmonic string | Pluck | A struck or plucked string, from tuned to inharmonic | Material | Brightness | Decay |
| 21 | Modal | Modal | A modal resonator struck by noise or dust | Material | Brightness | Decay |
| 22 | Bass drum | Kick | Analog-style kick: a punchy attack and a tuned body | Attack, drive | Brightness | Decay |
| 23 | Snare | Snare | Analog-style snare: shell modes plus filtered noise | Noise balance | Mode balance | Decay |
| 24 | Hi-hat | Hi-hat | Metallic square oscillators with a noise blend | Metal or noise | High-pass | Decay |

The three Six-op FM models are the same engine with a different bank of 32 patches; Harmonics picks
the patch, Timbre sets how hard the modulators drive, and Morph stretches the envelopes. Models 17
to 24 are noise and percussion: Material (models 20 and 21) runs from a tuned sound toward an
inharmonic one, and on the drums Morph is always the decay.

### Shaper and modulation matrix

Below the module's own controls, two section bars, **Shaper** and **Modulation**, carry the
TRANSIT EXTENSION tag: they are not part of the original module, and both are off by default (with
the shaper off and every matrix row Off, the instrument plays exactly as the module does). Click a
bar's title to show or hide its section (the choice is remembered per machine); until you choose,
a section shows while it is in use. The switch at the right of the Shaper bar turns the shaper on
and off, and a disabled Shaper that is shown dims and stays editable.

- **Shaper** switches on a section after each voice's low-pass gate, per voice: an **amp envelope**
  (Attack, Decay, Sustain, Release, and **Velocity**: how much velocity sets the level) that becomes
  the voice's envelope (the gate stays open and the note ends when the amp envelope's release
  does), and a **filter** (low, band or high pass; 12 or 24 dB; **Cutoff**, **Resonance**, **Drive**,
  **Key Track**) with its own envelope (**Env Amount**, up to six octaves, and its ADSR). The
  filter is the Filter effect's own, one per voice, so a chord's notes each get their own sweep.
  The curve above the filter's knobs is its exact response, with room over the highest resonance
  peak; drag the point on it to set the cutoff.
  Turning the shaper on or off applies to held notes at once, with a short crossfade and no new
  attack (on, a held note goes through the filter at its envelopes' current level); notes already
  released finish the way they started, so the switch does not click.
- **LFO 1** and **LFO 2**, per voice: Sine, Triangle, Saw, Square, Sample & hold or Smooth random;
  a **Rate** or, with **Sync**, a **Division** of the tempo (the divisions run in duration order, with triplets and dotted values where they fall); **Retrigger** (on: each new note starts
  the cycle; off: notes pick up the instrument's running LFO, so held notes move together);
  **Fade In** after each note; **Amount**. A synced LFO with Retrigger off follows the song position
  while the transport plays, so it lines up with the bars wherever playback starts. The envelopes
  and LFOs run whether or not the shaper is on: they reach the sound through the matrix. Known
  limit: the song position sets a synced LFO's phase, but Sample & hold and Smooth random values
  depend on the cycles before, so playback from bar 5 and an export from bar 1 can differ in those
  two shapes (the other four match).
- The **matrix** has 16 rows; the Modulation section shows the rows in use, one under another,
  and **Add route** shows the next free one. Drag a source chip (LFO 1, Velocity and the others)
  onto a knob to route it there in the first free row, then drag the row's amount bar; a knob with
  a route draws an amber ring over everything the route can reach, and the x at a row's end
  clears it. A source that swings both ways (an LFO, Key, Pitch bend, Random) rings both sides of
  the knob's value; one that runs one way (an envelope, Velocity, the wheel, a macro) rings the side
  its amount points to.
  While the instrument sounds, a dot on the ring shows where the modulation has the value now
  (the most recently played voice, held or still ringing out), with a pale trail along the ring for
  how far it moved since the screen last drew; past either end of the travel the dot rests at the
  stop, where the modulation clips. The knob's own pointer stays at the value you set or the
  automation sets: automation moves the control, modulation moves the dot. A silent or bypassed
  instrument, or an inactive track, shows the ring and no dot. Each
  row has a **Source**, a **Destination**, a **Via**, a **Curve** and an **Amount** (-100% to +100%): every 12 frames, for every voice,
  it adds amount × curve(source) × via to its destination. Sources: LFO 1 and 2, the amp and filter
  envelopes, velocity, the key (centered on middle C, MIDI 60), release velocity, aftertouch, poly
  aftertouch, the mod wheel, pitch bend, a random value per note, and the rack's eight macros when
  the track is in a rack. Destinations, at 100% and a full source: Pitch (24 semitones), Harmonics,
  Timbre, Morph and Decay (their whole travel), Level (silence to double), Cutoff (six octaves),
  Resonance, Filter env amount, LFO 1 and 2 rate (four octaves; a synced LFO follows the tempo),
  LFO 1 and 2 amount, and Pan (left to right). The curve (Linear, Exponential, S-curve, Equal power,
  Logarithmic: the clip fades' shapes) bends the source the same way on both sides of zero. A via
  scales the amount by a second source: an LFO 1 to Pitch row with the mod wheel as its via is
  vibrato that the wheel brings in.
- Sessions and presets saved before the matrix had a **Note to Macro** grid (velocity and key
  depths with a curve each); they open with those depths as the first matrix rows (Velocity or Key
  to Harmonics, Timbre, Morph or Decay) and sound exactly as before. The **Key Tracked Timbre**
  preset is one such row: Key to Timbre at +50%. A MIDI controller mapped to an old curve picks the
  same curves as before but now drives only the first row of its source; the load note says so.

The **Filter** insert is paraphonic: one filter after the voices are summed, with one envelope for
all held notes, after any instrument, built-in or hosted. This section is per voice and belongs to
the Macro Oscillator only: every note gets its own filter, envelopes and LFOs.

Ableton's Wavetable and Logic's ES2 and Alchemy route modulation through a matrix too; the via
column follows ES2's modulation router (Source, Via, Target), and Alchemy's modulation has one too.

Every control can be automated (lanes `plugin:instrument:<id>`, for example
`plugin:instrument:timbre`, or `plugin:instrument:mod1_amount` for the first matrix row's amount)
and mapped to a MIDI controller (right-click it). Presets: Init, Analog Bass (mono), Glass Bell,
Plucked String, Key Tracked Timbre, and your own: the title bar's arrows step through them, the
name field lists them (with Save As and Delete), and the save button writes over your own preset
(on a factory preset it opens the list to Save As). The editor is a floating window inside
transit's main window, so it minimizes and returns with it. Drag its title bar to move it, and double-click an empty part of the bar to fold the window down to the bar and back (Ableton Live folds a device the same way; the bar's controls keep working, and **Window > Collapse All Editors** and **Expand All Editors** do every window at once). Device windows size themselves to their content, with no resize handle, and re-fit when a section opens or closes; one that would run off the bottom of the screen moves up, and past that its body scrolls. It opens where you last left it (a second Macro Oscillator's window opens
beside the first). The body scrolls with the mouse wheel; to nudge a knob with the wheel, hold Ctrl
(Cmd on macOS). **Escape** closes the editor you last clicked in, and **Window > Close All
Editors** closes every editor, built-in and hosted. The link button in the title bar
(**Follow Selection**) makes the window show the Macro Oscillator of whichever track you focus,
as Logic's Link does; off, the window stays on its own instrument.

To give a Sampler pad its sample, drag a sample from the Files browser or from your file manager
onto a pad: the file dropped on a pad becomes that pad's sample, in one undo step. While you drag
from the browser, the pad under the pointer
is outlined. On the Slices view's empty bench or the Instrument view's empty key map, a file dragged
from the browser does what that view's Load… does (the slice loop, or a zone in the first free
slot), in one undo step, with the dashed well outlined while you hold it there; once the Slices
view has content it takes no drag. On an Instrument key map with zones, a file dragged over keys
no zone plays shows, dashed, the keys it will cover, and letting go makes a zone there (see below). A file or plug-in dropped elsewhere on a device window is ignored; the window takes the
drop, so nothing behind it is reached. Anywhere else, a browser drag lands on the track lane,
header, mixer strip or device chain where you let go. A file from the file manager lands the same
way: on the track under the pointer (at the pointer's time on its lane) or below the tracks on a
new track, several files one after another, and anywhere else at the cursor (a MIDI file imports
as MIDI). A track that takes no audio, or a file that is not audio transit imports, is refused
with the reason on the status line. A file keeps its channels: a stereo file dropped on a mono
track lands there as one stereo clip. A `.transit` or `.dawproject` file opens as the session,
asking first to save unsaved changes as File > Open does; dropped with other files, it opens alone
and the status line says how many were left out. On Windows a file manager drop lands where the pointer
is when you let go; on other platforms it lands as soon as the pointer moves after you let go (see
the known issues).

To split a stereo or wider clip into mono tracks, such as two microphones recorded onto one stereo
track, right-click it and choose **Split to Mono Tracks**: each channel goes to a new mono track
below the clip's track (`<track> L` and `<track> R`, numbered past stereo), with the clip's
timing, fades and gain, the original clip is muted, and the whole split is one undo step. The
two tracks of a stereo clip are panned hard left and hard right, so the split sounds as the
stereo track did at its default pan; the tracks of a wider clip start centered. The new tracks
take the track's volume, output and sends but not its inserts; when it has any, the status line
says they were not copied. Each channel becomes its own mono file, saved to `Audio Files`; a take
played from its file gets one mono WAV per channel beside it. Undoing the split leaves those mono
files on disk: transit does not delete audio files on undo.

Right-click a pad and choose **Clear pad** to empty it and reset its name, choke group, mute,
and solo. Delete or Backspace does the same for the selected pad while the Sampler window has
the keyboard and shows its pads; while a menu is open, the keys do nothing. A Sampler window folded
to its title bar shows no view, so none of its views' keys apply: they reach the arrangement and
the transport as if the window were closed (Space plays), and folding it ends a held audition. Its unused zone is removed with its level, pan, envelope, modulation and shaper settings, so the next sample loaded there starts from the defaults; audio files and other pads stay intact. One Undo
restores the whole edit. The trigger note stays as it was. **Reset note** appears in the same
menu only when the pad stores its own note; it returns that pad to the kit's start note plus
its position. A refused reset shows the engine's reason under the pads and changes nothing.

Newly imported Sampler samples keep their native sample rate and PCM. Playback converts the
rate and pitch together; start, end, slice, cue and loop positions count the source's own frames.
A 44.1 kHz sample therefore keeps 44,100 frames per second in a 48 kHz session. Envelope times
still follow the session rate. Older kits are unchanged: audio converted by an earlier alpha
build keeps that stored PCM and rate and plays as before. There is no migration or restoration
of the original unconverted audio; reimport a file to use its native PCM. Timeline audio imports
keep their existing conversion to the session rate.

The Sampler's **Instrument · Pads · Slices** switch changes only the view. It remembers the
choice for each instance while the app is open, including closing and reopening the editor.
Each view keeps its own selection when you return: Pads its pad and bank, Instrument its zone.

The **Instrument** view shows every zone on the key map: a rectangle over the keys and velocities
it plays, its root key and name in the corner and its root as a dot on its foot. The key map
always shows the whole keyboard, all 128 MIDI notes, so a zone's edge drags to any key and the
keys no zone plays stay in sight. A zone on a pad
shows as one key at full velocity with a dashed edge and a lock: it plays on the pad's note, so
its edges do not drag. Click a zone to select it. Drag a side edge to change its key range, the
top edge to change its highest velocity, or the dot to move its root; letting go is one undo step,
and Escape cancels the drag. A drag that the kit cannot take is outlined in red before you let go,
then snaps back with the reason under the key map. A group member's edge moves the whole group's
key range, and a round-robin layer's top edge moves all of its alternatives. A zone's edge fades
show as its fill fading toward the edge. With the Sampler window focused, the arrow keys select the
neighboring zone, Alt with the arrows nudges the waveform handle you last pressed (Shift for ten
frames), and Delete asks before removing the selected zone.

The **Zone** panel under the key map names the selected zone, its file, sample rate and length,
and its keys, velocities, root and edge fades: click `none` (or a width) to type the four fade
widths, key low, key high, velocity low and velocity high; Enter sends them as one undo step and
Escape gives the typing up. Its waveform shows the region between **S** and
**E** (drag either to move it, one undo step) and the loop in magenta. **Loop** sets Off, Forward
or Ping-pong, and **Crossfade** takes milliseconds at the sample's own rate (the tooltip shows the
frames); a crossfade works on forward loops only. When a shorter loop leaves less room than the
stored crossfade, a warning line says how much is used. A zone that plays a slice follows its
slice: its handles are locked and edited in the Slices view. Playback and Amp Envelope edit the
selected zone.

The **Group** panel beside it shows the selected zone's group: one row per velocity layer with its
round-robin alternatives as chips (click one to select that zone) and a **+** chip. On a layer the
**+** chip loads a sample you choose as the layer's next alternative; on a zone in no group it
makes the zone a group of its own; on a pad's zone it first asks, because the zone leaves its pad
(its notes still play the group): nothing changes until **Make group**. Alt-dragging a pad's zone
on the key map asks the same. **Round robin** picks Sequential or Random; while Random, the
**Seed** field and its dice button set the kit's random seed (0 is stored as 1); while Sequential
it shows a dash and the stored seed is kept. **Vel. sens.** sets the selected zone's velocity
sensitivity. While the panel asks about a pad's zone, Enter answers **Make group** and Escape
cancels. A layer with more alternatives than fit on one line continues on the next. Adding zones
from the view bar, SFZ import, and the Shaper and Modulation sections are not available yet.

With no zone, the key map is a drop target: drop an audio file anywhere on the view or choose
**Load…** to load it into the first empty zone (one undo step); a file the Sampler cannot take
shows the reason under the key map and nothing changes. With zones, drop an audio file on keys no
zone plays: it becomes a new zone over that whole run of free keys, rooted at the key you dropped
it on, at full velocity, in one undo step, and is selected. A pad's zone takes only its pad's key.
Dropping on keys a zone already plays is refused with the reason under the key map (layering
samples on the key map comes in a later release). **Load…** at the right of the key map's label
places a sample on the lowest run of free keys, rooted at its first C (or its lowest key); with
no free key it is unavailable. While a sample's waveform is still being
read, the zone waveform says `Analyzing…` and everything stays editable. When a zone's audio file
is missing, its waveform is hatched with a card naming the file; the zone keeps its place on the
map and in its group (relinking is not available yet). When the kit is full (256 zones, or eight
alternatives in a layer), the **+** chip still asks for a sample and the reason shows under the
key map.

The **Slices** view shows the kit's slice loop on the bench: the loop's waveform under a strip of
numbered flags, one per slice start (`S 1` is the loop start, `E` the loop's end), the set in use
(Auto or Manual) and its count, and the time from the loop start under it. Click the waveform to
select the slice under the pointer and hear it while you hold the button (its pad's note at the
piano roll's velocity; the song does not start), or click a slice's cell in the flag strip,
between two flags, to select it without playing; the line under the bench names it, its times,
its pad and that pad's note. Press Space or Enter to hear the selected slice while the Sampler
window has the keyboard. **Zoom** shows the loop at 1×, 2×, 4× or 8× around the selected slice,
with a scroll bar inside the bench past 1×; hover the bench to read the position in milliseconds
from the loop start. Times count the source's own frames at its own sample rate. Selecting,
playing, zooming and scrolling never change the kit. While the loop plays, whether from the bench,
Space, a pad, a MIDI keyboard or the song, a thin line moves through the waveform at the point you
hear, one line per sounding note, so you can see where a hit sits and place or nudge a marker on
it. It follows pitch, loops and reverse; a note outside the zoomed range shows no line, and the
bench does not scroll to follow.

Without a loop, drop an audio file on the bench or choose **Load…**. In **Manual**, double-click
the waveform to add a marker (a dashed line shows where it lands, and says `too close` where it
cannot), drag a marker's handle to move it (a click that does not move leaves it where it is and
plays nothing; Escape, or switching to another window, cancels the drag), click a flag to remove
its marker, and
double-click a slice's cell to name it. Left and Right select slices, Alt+Left and Alt+Right
nudge the selected marker a frame (Shift for ten), and Delete removes it. **SNAP 0×** snaps edits
to the nearest zero crossing. Each edit is one undo step. An edit in **Auto** first copies Auto's
markers to Manual in the same step, and a notice offers **Undo**.

In Auto, the **Detect** panel sets the source (cue points, transients or a grid), the sensitivity
and the grid. A change detects again after a moment and previews the result as dashed lines;
**Replace markers** takes it, **Keep current** drops it. **Use slices** puts the slices on pads
(**Slices to pads**, with a preview of the bank it fills) or writes them as a MIDI clip (**Create
clip**) at the selection's start on the track, else the edit cursor, else the playhead. A refusal
is shown in the engine's words; when the slices' keys no longer run in order, **Map slices to
keys** repairs them.

Under the panels, **Playback** and **Amp Envelope** edit the selected slice's pad zone, as on the
Pads view. **Off · Loop · Ping-pong** loops the selected slice over its whole length; choosing a
loop also sets Gate (it loops while held), so One-shot is greyed while the slice loops. Ping-pong
sets the crossfade to 0 in the same step. The crossfade field beside it (forward loops only) takes
milliseconds at the loop file's own sample rate; its tooltip gives the frames. Enter or a click
elsewhere sets it, on the slice you typed it for even when the click selects another slice. In any
of the view's fields, Escape gives the typing up and leaves the window open. When a later marker
edit makes the slice too short for its crossfade, the field keeps your value and a line says how
much is used. On the bench a looping slice shows a magenta band under its flag, `↻` or `⇄` after
its number, and its crossfade as a hatch at its end.

To fill a kit from a folder, choose **Load kit…** in the Pads bar. Pick a folder, review the
file count and pad range, then choose **Load kit**. Cancel leaves the kit unchanged. When the kit
already has loaded pads, transit asks what to do before anything changes: **Replace** makes the
folder the kit from pad A1 on, as it would load into an empty kit: each pad it fills is cleared
first (its name, choke group, mute, solo and settings go; its trigger note stays), a pad bound to
a slice is replaced like any other, and pads after the last file, the slice markers and the slice
loop stay as they are. A replaced sample leaves the session when nothing else uses it.
**Fill free pads** (the default, Enter) puts the files on the free pads and leaves the loaded pads
alone; it is unavailable, with the reason, when the folder has more files than free pads.
**Cancel** (Escape) changes nothing. The question previews the files and pads of each choice and
says how many loaded pads, and how many slices among them, Replace would replace. Either choice is
one undo step. **Expand to rack…** beside it is not available yet. A refusal
appears under the pads in the engine's words. Loading currently waits for the folder to finish
decoding, and transit does not respond until it has (a load with progress and cancel is planned
for the next release, #450). Through the control channel, use `mix.sampler_load_kit` with the track and `folder`,
and `preview: true` to see the assignments. WAV, AIFF and FLAC files
are ordered by filename without regard to case and placed on the first free pads, A1 through
D16. Occupied pads, including slices, stay as they are, unless you choose Replace (`replace: true`). Subfolders, hidden files, links and
other files are ignored; SFZ mappings are listed but never executed. Files stay where they are,
referenced by path: saving the session keeps those paths and copies nothing into Audio Files, also
for a kit saved by a newer transit, which this version keeps exactly as saved and plays as silence. The whole kit loads in one undo step. If it cannot fit, a file cannot be
read, or an audio limit is exceeded, nothing loads and the result names the reason and counts.
Folder loading currently accepts PCM WAV/AIFF and
FLAC files whose headers declare their length; preview checks headers, while loading also
checks the audio data.

Each Sampler kit has a **pad start note**: the note of pad A1, with every other pad on the next
note up (bank B starts 16 notes above A, C 32 and D 48). A new kit starts at MIDI note 36, the
General MIDI kick, where other DAWs put the first pad of their drum instruments, so drum
clips made elsewhere land on bank A; a kit saved before this setting existed keeps its pads on
MIDI note 60 and up. To match a pad controller whose first pad sends another note, set the start
note to that note instead of remapping the controller: use the **Start note** field before
Load kit in the bar above the pads (drag it up or down a semitone at a time, with Shift by octaves, or turn
Ctrl+wheel over it; double-click it to type a note name such as `C1` or `c#1`, or a MIDI number
from 0 to 64, then Enter or click elsewhere), or the `mix.sampler_pad_start` command. A change the kit cannot take, such as one
that would put a pad on a note another pad keeps, is refused, and the reason shows under the pads.
A pad whose note you set yourself keeps that note when the start note changes; the others move,
and keep their pitch. Clips are never changed: the notes they hold no longer reach the moved pads,
so transpose the pad clips by the distance you moved the start note (select their notes in the
piano roll and move them by that many semitones).

### Kit presets

The Sampler's presets are **kit files**. A kit file holds the whole kit: every pad (its name, note,
choke group, mute and solo), every zone and its settings, the slice loop with its markers, the
groups and round robin, and the pad start note. It does not hold the audio: each sample is
referenced by its file path, as the session references media. A sample in or below the kit file's
folder is stored relative to it, so the folder moves and copies as one; any other sample is stored
by its full path. Kit files end in `.tkit` and live in the `presets/sampler` folder of the settings
folder (Windows: `%APPDATA%\transit\presets\sampler`; macOS:
`~/Library/Application Support/transit/presets/sampler`; Linux: `~/.config/transit/presets/sampler`).
No factory kits ship.

The Sampler window's title bar works as on the other instruments. Click the name field to list your
kits, recall one, save the kit under a new name (type it in **Save As…** and press Enter or
**Save**) or delete the kit shown. The save button writes over the kit you last recalled or saved
in this window; until you have one, it opens the list for Save As. Save As onto the name of a kit
that already exists asks first (`Replace the kit file "808"?`, **Replace** or **Cancel**), and
deleting a kit asks too (`Delete the kit "808"?`, **Delete Kit** or **Cancel**; Enter does nothing
there, since a deleted kit file cannot be brought back, and Escape cancels). The arrows step to the previous
or next kit, wrapping at either end. A recall replaces the whole kit in one undo step, and a run of
arrow steps is one undo step back to the kit you had before the run. When the kit has loaded pads
(or any zone, or a slice loop) and you changed it since you last recalled or saved it, transit asks
first: `Replace the kit? 12 loaded pads will be replaced by "808".` **Replace** (Enter) or
**Cancel** (Escape, nothing changes). An unchanged kit is replaced without asking, since it is in a
file and undo brings it back. After a recall the view, the bank and the selected pad stay as they
were.

A sample that is not where the kit says, that changed since the kit was saved (another length or
sample rate), or that cannot be read is **missing**: its pad and zones load as saved and play
silence, and the rest of the kit loads. On the Pads view a missing pad is hatched and its tooltip
reads `Kick 01.wav is missing`; the Instrument and Slices views show the card naming the file. The
note under the pads names each missing file and the path transit looked for. To fix it, put the
file back at that path (or move the kit folder so relative paths resolve) and recall the kit again,
or load a sample onto the pad (drop it, or **Load…**), which keeps the pad's settings. Relinking is
not available yet. A kit made on Windows names Windows paths, which are missing on macOS and Linux,
and the reverse; a sample on a network share is found only when the kit file is on that same
share. A kit that cannot be recalled (saved by a newer transit, or not a kit) changes nothing, and
the reason shows under the pads.

Saving a preset, a kit file or a plug-in preset through the control channel (`track.save_preset`,
`mix.sampler_kit_save`, `plugin.preset_save`) never replaces an existing file unasked: the command
is refused with a message naming the file, and `replace: true` says the file may be replaced, as
`session.save_template` has it. The Sampler's kit browser asks before it writes over a kit file,
and the plug-in preset header's Save on the loaded preset is the explicit replace.

A **track preset** (`track.save_preset`) of a Sampler track holds its kit the same way: each sample
by its file, relative to the preset file when it is in or below the preset's folder. Loading the
preset (`track.load_preset`) finds the samples by those paths in any session; a sample that is not
found loads in the missing state and the status line names it. Saving is refused, with nothing
written, while a sample has no file yet (save the session first). A track preset saved before
0.7.1 named its samples by the old session's internal numbers, which mean nothing in another
session: its zones load missing, and the status line says `track preset "Bass": its Sampler samples
were saved by session id and cannot be found: load them again.` (an alpha break, nothing
converted). A track preset that holds an instrument retired in an earlier release, such as the old
Subtractive Synth, now loads exactly as an older session does, with the same notes.

**Save As Template** (`session.save_template`) leaves out the clips and the audio files, but keeps
the files the session's Sampler kits play, each by its full path as a kit file names them, so a
session started from the template plays its kits. Freezes are left out: a track frozen in the
session is live in the template. While a kit holds a sample with no file yet (a recording or a
dropped file before the session's first save), the template is refused with nothing written: save
the session first.

Through the control channel, `mix.sampler_kit_save` and `mix.sampler_kit_load` take any path (see
the control protocol's Sampler kit presets section). **Load kit…** in the Pads bar is different:
it fills the free pads from a folder of samples (its undo step is **Load Kit Folder**).

## Resonator

The Resonator is a built-in instrument (choose it from a track's instrument slot, beside the Macro
Oscillator): a physical-modeling resonator with six models. It is a port of Émilie Gillet's
open-source resonator firmware (MIT license), checked sample by sample against her C++ code
([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)); the notices are in
**Help > About transit**.

- **Model**: Modal (a bank of tuned modes: bars, bells, plates), Sympathetic Strings, Inharmonic
  String, FM Voice, Chord Strings (sympathetic strings tuned to a chord) and String and Reverb.
  **Structure**, **Brightness**, **Damping** and **Position** shape each one; on Chord Strings,
  Structure picks the chord.
- **Playing**: every note strikes the next voice in turn with the module's internal exciter while
  the others ring on (**Polyphony** 1, 2 or 4). The module takes one strike per 24-frame block, so
  the notes of a chord strike 0.5 ms apart, like a fast strum. The resonator has no gate: with the
  shaper off, a note-off or the sustain pedal does not stop a ringing voice and **Damping** decides
  how long it rings; with the shaper on, the amp envelope's release ends each note.
- **Accent** is how much velocity matters: a soft note darkens **Brightness** from that note on (one
  control for every voice, as on the module). **Tonic** is the note the sympathetic strings drone on
  at low Structure; a new note keeps its own pitch (MIDI 69 at 440 Hz), while voices still ringing shift with Tonic until they are struck again.
- **Tune**, **Bend Range** and the matrix's Pitch move every voice at once. The mod wheel and
  aftertouch work through the matrix.
- **Spread**: at polyphony 2 and 4 the module puts odd voices on one output and even voices on the
  other, so notes alternate between the sides at 100%; lower, each side takes in the other, down to
  the module's mono mix at 0% (50% by default).
- The shaper and the modulation matrix are the Macro Oscillator's (transit's addition, off by
  default). The shaper works on each voice: its amp envelope opens when the voice is struck and
  closes when that note's key is let go (the pedal holds it), so a short release ends only that
  note, and velocity sets only the new note's envelope level. Switched while a key is held, that
  note's voice takes it over at once with a short crossfade; other ringing voices keep their path
  until they are struck again. When a voice is struck again while it still rings, that remainder
  sounds through the new attack, as it does with the shaper off. At polyphony 1 the newest note
  owns the envelope: letting go of it releases the sound even while an earlier key is held. In the
  editor they sit behind the **Shaper** and **Modulation** section bars, open while in use; the
  matrix runs per voice for the shaper's destinations (from that voice's own note) and once for the
  whole instrument for the rest, from the newest note: Level and Pan included, so a Velocity to
  Level row moves every ringing note.
- **The editor** (the device card's editor button) is laid out like the Macro Oscillator's. The
  Model panel shows the model's name and description, a display of a fresh note at C3 held and
  rendered from your current settings, through the Shaper and the modulation as they are set (its
  outline over up to its first four seconds, and its strongest partials; on Chord
  Strings the readout names the chord Structure picks, such as `CHORD m7`), a pad that sets
  Brightness (across) and Damping (up), and the six models in a row. Beside it: Resonator (Tonic
  in its header, then the four macros, each with a line saying what it does for the model),
  Strike, Pitch, and Output with Voices and a line saying how the voices split between the sides.

The firmware runs at 48 kHz; in a 48 kHz session nothing is converted, and at other rates its
output is converted at the edge and the delay (35 samples at 44.1 kHz, 65 at 88.2 kHz, 70 at
96 kHz) goes to delay compensation. An instrument cannot take a track's audio as its exciter yet.
Presets: Struck Bell, Sympathetic Harp, Steel Pluck, FM Mallet, Strummed Chords, Ambient Pluck,
and your own.

## Texture Synth

The Texture Synth is a built-in instrument (choose it from a track's instrument slot, after the
Resonator): the synth of the [Texture](#texture) insert played from MIDI, what the module plays
when nothing is patched into it. It is a port of Émilie Gillet's open-source texture synthesizer
firmware (MIT license), checked sample by sample against her C++ code
([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)); the notices are in
**Help > About transit**.

- **What sounds**: a wavetable oscillator and grains of the same wavetables. **Time** picks where
  in the bank's 16 waves they read, **Bank** one of 12 banks (the module's Feedback knob), **Size**,
  **Shape** and **Pitch** the grains' length, envelope and transposition, each with a **Random**
  amount (right of center an even spread for each grain, left of center jumps). **Dry/Wet** balances the oscillator (dry) and the grains (wet); it is 100% wet by
  default, because the oscillator has no gate on the module and plays on at the last note's pitch.
  There is no recording buffer: the grains read the wavetables.
- **Playing**: one pitch at a time, with up to 32 grains inside. A key sets the pitch (MIDI 69 at
  440 Hz with **Pitch** at 0) and holds the module's seed gate while any key is held. **Density**
  decides what the gate does: left of center a steady stream of grains while the key is held (the
  first on the note), at the center one grain per note, right of center a random stream. With
  **Latch** on, the notes become a clock that Density divides (at the center no grain starts). A new key while one is held starts
  again at its pitch; letting it go returns to the newest key still held without restarting. Grains
  already started play out after the gate falls.
- **Freeze** holds the cloud: no new grains, the sounding ones keep their level. Saving with Freeze
  on stores the cloud with the session; it sounds again when the session opens (with the shaper on,
  it waits for a note to open the amp envelope). **Seed** is the module's button: held, grains flow
  whatever the keys do (with Latch on it does nothing). Freeze and Seed are parameters: automate them or map them to a pedal or a
  pad with MIDI Learn.
- **Quality** sets the resolution of the oscillator and the grains (Dirty Tape 4-bit, Clean Tape a
  16-bit oscillator with 6-bit grains, Vintage Digital 7-bit, Digital 16-bit). **Velocity** sets
  the level from each note (the module has no level input). **Bend Range** and the matrix's Pitch
  move the pitch; the mod wheel and aftertouch work through the matrix.
- The shaper and the modulation matrix are the Macro Oscillator's (transit's addition, off by
  default), on the instrument's output: the amp envelope opens at each note and closes when no key
  is held (the pedal holds it), which also gates the oscillator. The matrix reaches the module's
  controls: Time, Size, Shape, Density, Bank, Dry/Wet, Reverb and Pitch.
- **The editor** (the device card's editor button) is laid out like the Macro Oscillator's. The
  Cloud panel names the bank and says what the notes do at the current Density, Seed and Latch; it
  shows one cycle of the wave the grains read with the bank's 16 waves under it (and the range the
  grains' Random spreads them over), the grain lane (the grains a held key starts over two seconds
  with each grain's envelope), a pad that sets Time (across) and Size (up), one grain's envelope, and two rows
  of buttons: Bank (a button picks its bank; the default is bank 3's center; on the line between two
  banks the synth keeps the bank it came from, so both are marked) and Quality. The pictures are
  drawn from your settings through the synth's own code, not from the notes you play. The lane uses the base Size and Shape and does not model their randomness, Mono Grains or early grain stealing; its heights and overlap are illustrative. Beside it:
  Grains (Time, Size, Shape and Pitch, each with a line saying what it does now, over its Random
  knob; Mono Grains), Play (Density with its stream, Velocity, Bend, then Seed, which is on only
  while you hold it, Latch and Freeze) and Mix · Output. Automation or MIDI can also hold Seed on.

The synth runs at 48 kHz in the module's 12-frame blocks; in a 48 kHz session nothing is converted,
and at other rates its output is converted at the edge and the delay (35 samples at 22.05, 32 and
44.1 kHz, 65 at 88.2 kHz, 70 at 96 kHz, 129 at 176.4 kHz, 140 at 192 kHz) goes to delay
compensation. An instrument cannot take a track's audio yet. Presets: Grain Pad, Grain Pulse,
Frozen Cloud, Tape Keys, and your own.

## Modal Voice

The Modal Voice is a built-in instrument (choose it from a track's instrument slot, after the
Texture Synth): one exciter-and-resonator voice that you bow, blow or strike. It is a port of Émilie
Gillet's open-source modal synthesizer firmware (MIT license), checked sample by sample against her
C++ code ([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)); the notices are in
**Help > About transit**.

- **Playing**: the voice has a real gate. A key strikes and holds it; while it is up the bow and the
  blow keep sounding under **Contour** (percussive at the left, sustained at the right); the last
  key up releases the voice. A new note while one is held strikes again at the new pitch; letting go
  of it returns to the newest key still held without a new strike (mono legato, as in Ableton's and
  Logic's mono modes). The sustain pedal holds the gate as a key does.
- **Exciters**: **Bow** (a scratchy noise that also drives bowed waveguides on Modal) with its
  **Timbre**; **Blow** (breath noise; past two thirds a reed-pipe model overblows) with **Flow** and
  **Timbre**; **Strike** (past 80% the raw hit bleeds into the output) with **Mallet** (nine
  percussion samples, a mallet, a plectrum or bouncing particles) and **Timbre**.
- **Model**: Modal (52 tuned modes: membranes, bars, plates, bells), String (stiffness or a
  buzzing bridge by Geometry) or Chord Strings (five strings, Geometry picking one of eleven chords).
  **Geometry**, **Brightness**, **Damping** and **Position** shape the resonator.
- **Space** opens the stereo spread and then a reverb, which freezes from 175%.
- **Velocity** is the module's strength input: soft notes excite more gently, through the module's
  own accent curve (100% by default; at 0% every note plays at full strength). With the FM Pair the
  instrument fades the strength, and at Space of 10% or less the dry oscillator mix, down over
  100 ms once no key is held, so that voice is silent between notes (the module's own FM voice
  drones with nothing patched).
- **Tune**, **Bend Range** and the matrix's Pitch move the voice. The mod wheel and aftertouch work
  through the matrix; Aftertouch to Strength plays the module's pressure input.
- **FM Pair** (the last model) is the module's hidden voice: two FM oscillators through a filter
  swept by the envelope, slowly circling in the stereo field. The editor keeps every knob in its
  place and gives it that voice's name: Blow becomes **Osc 1** (Level, Ratio and FM amount from
  Level, Flow and Timbre), Strike **Osc 2**, Bow **Pair** (Detune from Bow Level, Feedback from Bow
  Timbre); the Resonator panel becomes **Filter · Motion**: Geometry the filter's shape (low pass,
  high pass, band pass) and resonance, Brightness its cutoff, Damping how much the envelope opens
  it, Position the rotation. The two Ratio knobs print the ratio they land on (`2.00:1`); a click
  on the ratio types the knob's percentage, not a ratio.
- The shaper and the modulation matrix are the Macro Oscillator's (transit's addition, off by
  default), on the instrument's output, following the gate.
- **The editor** opens in the same kind of window as the Macro Oscillator's. The **Voice** panel
  shows the model, and two displays drawn from your settings at C3 (not from the notes you play):
  what excites the resonator (the envelope the bow and the blow follow, and the strike) and, past
  the arrow, what rings (the modal bank's modes, each bar its weight at the pickup times how long
  it rings next to the lowest mode; the string's partials where it actually tunes them, so a stiff string's stretch shows, with idealized pickup weights, not measured levels; the chord's strings,
  named; on the FM Pair its filter). A pad sets Brightness and Damping together, and the model buttons put the three
  resonators on one row and the hidden FM Pair on its own. Beside it, the four resonator knobs
  say what they do for the current model, over **Play** (Velocity, Tune, Bend) and **Output**
  (Space, which names its range and marks the freeze at 175%, and Level). Under them sit
  **Contour** (with the gate line), **Bow**, **Blow** and **Strike**, the Mallet with a strip
  showing its four strike types. The Shaper and Modulation sections follow; the credit and the
  rate line are in the footer.

The firmware runs at 32 kHz; its output is converted to the session rate and the delay (49 samples
at 44.1 kHz, 53 at 48 kHz, 97 at 88.2 kHz, 105 at 96 kHz) goes to delay compensation. An instrument
cannot take a track's audio as its exciter yet. Presets: Bowed Glass, Breath Pipe, Struck Bar,
Temple Bell, Plucked Wire, Noise Pad, and your own.

## Filter

The Filter is a built-in insert effect (the device chain's **+**, or the mixer strip's insert
picker): a resonant multimode filter whose cutoff can follow the track's notes, so a plain
instrument such as the Macro Oscillator gets a classic subtractive sweep. It works after any
instrument, built-in or hosted.

- **Mode** (low pass, high pass, band pass, notch) and **Slope** (12 or 24 dB per octave),
  **Cutoff**, **Resonance** (no peak at 0%, a sharp peak at 100%; it does not self-oscillate),
  **Drive** (gain into a soft clipper before the filter; at 0 dB a signal up to full scale passes
  untouched) and **Output**. The curve at the top shows the response at the knob settings, with
  the range the envelope and the LFO reach shaded behind it.
- **Envelope**: an ADSR started by the track's notes, at the note's exact sample, after the
  track's MIDI effects. **Amount** moves the cutoff up (or, negative, down) by up to six octaves
  at the envelope's peak; **Velocity** sets how much a soft note sweeps less.
- **Paraphonic**: there is one filter and one envelope for the whole instrument, after its voices
  are summed. With **Retrigger** on Every note, each new note restarts the envelope for all the
  notes you hold, the classic paraphonic behavior; on Legato it restarts only when no note was
  held. The envelope releases when the last note (or the sustain pedal) lets go. Each voice does
  not get its own filter; for that the filter has to be inside the instrument.
- **LFO**: sine, triangle, saw, square or random steps, at a free **Rate** or, with **Sync**, one
  cycle per **Division** of the project tempo (bars, straight, triplet T or dotted D notes).
  **Amount** swings the cutoff both ways, up to six octaves at 100%; **Retrigger** restarts the
  cycle with the envelope.
- **Follower**: the input's level moves the cutoff (an auto-wah), with its own attack and release.
- **Key Track** moves the cutoff with the last note played: an octave per octave at 100%, none at
  middle C.
- **Amp**: with **Amp Env** on, a second ADSR from the same notes shapes the level, like a
  synthesizer's amplifier, with its own velocity amount. The track is then silent between notes.
  On an audio track or a rack strip, which has no notes, Amp Env on keeps the output silent.

The Filter hears the notes the track's instrument plays: on an audio track, or a rack's own
strip, the envelopes and key tracking do nothing (the LFO and the follower still work). A
bypassed Filter lets go of the notes it held and forgets them until the next note; "bypass all
EQ" also bypasses the Filter, since it is filed under EQ. Every control can be automated (lanes
`plugin:<insert letter>:<id>`, for example `plugin:a:cutoff` for the first insert) and mapped to a
MIDI controller. Presets:
Pluck, Wah, Paraphonic Brass, and your own from the panel's preset menu. Ableton's Auto Filter
and Logic's AutoFilter offer the follower and the LFO; the note-triggered envelope is transit's
addition ([ADR 0038](adr/0038-inserts-read-the-tracks-note-stream.md)).

## Texture

The Texture is a built-in insert effect (the device chain's **+**, or the mixer strip's insert
picker): a granular texture processor that records what comes into it and plays it back as clouds
of overlapping grains, or, with **Size** at the top, as a tape delay. It is a port of Émilie
Gillet's open-source texture synthesizer firmware (MIT), checked bit for bit against her code
([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)).

- **Grains**: **Time** (where a grain starts, newest to oldest audio), **Size** (its length:
  shortest a third of the way up, up to about four seconds toward the top, played backward below a
  third), **Shape** (its envelope) and **Pitch** (two octaves either way). Each has a **Random**
  knob under it, the module's attenuverter with nothing patched: right adds smooth random movement,
  left occasional jumps, the center none.
- **Density** starts grains at a steady rate left of center and at random right of it, faster
  toward either end, with none at the center. **Feedback** sends the output back into the
  recording, **Dry/Wet** balances the input and the grains, **Reverb** adds the module's reverb.
- **Play**: **Freeze** stops recording, so the grains keep playing what the buffer holds.
  **Seed** starts a grain while you press it (one per press with Density at the center) and keeps
  them coming while you hold it (automation or MIDI can hold it on too, and the open panel leaves
  that alone); **Latch** holds it down for you, so grains flow at the rate
  Density sets (on by default). **Trigger** is the seed input's gate for automation, heard when
  **Trig In** is on: its rises start grains, or with Latch on clock them and the delay.
- **The delay mode**: Size at the very top fades the grains out and a tape delay in. Time sets the
  delay, Density divides the clock that Seed taps (twice or more) or Trigger sends, and Size's
  Random sets the echoes' bandwidth. Frozen, the delay cuts the buffer into slices that Time picks.
- **Buffer**: **Quality** picks how the buffer records, each at the module's own rate: Digital
  (16-bit at 48 kHz), Vintage Digital (12-bit at 32 kHz), Clean Tape (12-bit grains at 24 kHz) and
  Dirty Tape (8-bit at 24 kHz, with wow and flutter); the lower qualities hold longer recordings.
  **Length** sizes the buffer from the module's 4 seconds (of Digital) up to 8. **Mono In** records
  the left input only, doubling the time held; **Mono Grains** plays one grain at a time.
- **Input**: **Gain** on Auto (the default) lets the module's input stage learn the input's level
  over its first seconds and hold it where the processor expects it; Manual uses **Level** (0 to
  32 dB) instead, for material that is already leveled.

The firmware runs at its own rate in every session: the Texture converts from the session rate and
back at its edges, so pitch, grain lengths and buffer times are the module's at 44.1, 88.2 or
96 kHz too. In a 48 kHz session the Digital and Clean Tape qualities need no conversion. The
conversion and the firmware's block delay the signal by a few milliseconds (11 samples at 48 kHz
with Digital, about 3 ms with Dirty Tape), which delay compensation makes up for. Changing
Quality, Mono In or Length restarts the firmware: the output fades out over 10 ms, the recording
starts over, and it fades back in. Every control can be automated (for example
`plugin:a:freeze`) and mapped to a MIDI controller. Presets: Granular Cloud, Frozen Pad (a dense,
slow cloud: press Freeze once it has heard what it should hold), Tape Delay, and your own.

## Time Stretcher

The Time Stretcher is a built-in insert effect (the device chain's **+**, or the mixer strip's
insert picker, under Pitch Shift): the pitch shifter and time stretcher of Émilie Gillet's
open-source texture processor firmware (MIT), checked bit for bit against her code
([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)). It records what comes into
it; two overlapping windows read the recording back at the pitch you set, each new window placed
where it lines up best with the one fading out, so the pitch moves without the speed and the read
position moves without the pitch. (The inherited two-tap Pitch Shifter was retired in the same release, so the Time Stretcher is
the pitch shifter now.)

- **Shift**: **Pitch** (two octaves either way, in semitones; a big jump glides there an octave per
  window), **Fine** (cents) and **Window** (the windows' length: short is grainy, long is smooth).
- **Color**: **Diffusion** smears the output, **Tone** closes a low-pass to the left of center and
  opens a high-pass to the right, **Feedback** sends the output back into the recording (an octave
  up then climbs), **Reverb** adds the module's reverb.
- **Stretch**: **Position** reads further back in the recording without changing the pitch.
  **Freeze** stops recording, so the windows keep reading what the buffer holds: move Position to
  scrub through it at its own pitch. **Trigger** restarts the read at the oldest audio, which then
  glides back to Position over the time since the last press (steady presses make a repeating
  stretch).
- **Buffer**: **Quality** picks how the buffer records, as on the module: Stereo (16-bit, 1 s),
  Mono (16-bit, 2 s), Lo-Fi Stereo and Lo-Fi Mono (8-bit at half the rate, 4 and 7 s). **Input**
  sets the level going in (-18 to +18 dB); there is no automatic gain, as on the module.
- **Dry/Wet** balances the input and the shifted signal; at 0 % the input passes at its level.

The firmware runs at 32 kHz, its own rate, in every session: the device converts from the session
rate and back at its edges, so the pitch and the buffer times are the module's at 44.1, 48 or
96 kHz. The conversion and the firmware's 32-frame block delay the signal by about 3.1 ms (151
samples at 48 kHz), the same for every quality, which delay compensation makes up for. Changing
Quality restarts the firmware: the output fades out over 10 ms, the recording starts over, and it
fades back in. The recording is not saved with the session. Every control can be automated and
mapped to a MIDI controller. Presets: Octave Shimmer, Sub Doubler, Stretch Pad, and your own.

## Cross Modulator

The Cross Modulator is a built-in insert effect that combines two signals: this track (the
modulator) and a carrier, which is the sidechain key you pick in its key picker (the same route the
compressor uses), or, with no key set, its own oscillator. It is a port of Émilie Gillet's
open-source meta-modulator firmware (MIT), checked bit for bit against her code
([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)).

- **Algorithm** (0 to 8) chooses how they combine: 0 Crossfade, 1 Cross-fold (their sum and product
  through a wavefolder), 2 Diode Ring (an analog ring modulator), 3 Digital Ring, 4 XOR (the two as
  16-bit words, bit by bit), 5 Comparator; between two positions the sound morphs from one to the
  next. Past 5 it crossfades into a 20-band **Vocoder**: this track's band envelopes shape the
  carrier's spectrum, and from 6 to 8 the release grows until the bands freeze. The line under the
  panel names where the knob sits. **Timbre** is the algorithm's own control (the vocoder's formant
  shift).
- **Carrier** and **Modulator** set the two inputs' levels into a soft saturator. **Carrier**: Auto
  takes the key when one is set, else the oscillator; Oscillator always takes the oscillator, the
  key then moving its pitch or phase. **Swap** makes the key the modulator and this track the
  carrier (for example, put it on a synth and key it from a voice to vocode the synth).
- **Oscillator**: **Shape** (Sine, Triangle, Saw for the algorithms; sawtooth, pulse and noise for
  the vocoder) and **Frequency** (65 Hz to 2.09 kHz).
- **Dry/Wet** and **Output**.

A stereo track runs two firmware instances, left with the key's left and right with its right. The
firmware runs at 96 kHz; the device converts from the session rate and back at its edges (the
Texture's converters), so the oscillator's pitch and the vocoder's bands are the module's at any
session rate. The delay (59 samples at 96 kHz, 97 at 44.1 kHz, 99 at 48 kHz) goes to delay
compensation. Every control can be automated and mapped to a MIDI controller. Presets: Ring Bell,
Vocoder, XOR Grit, and your own.

## Random Sequencer

The Random Sequencer is a built-in MIDI effect: add it with "+" in the MIDI Effects card of an
instrument track (or a rack), and it plays random notes into the instrument while the transport
runs. It is a port of Émilie Gillet's open-source random sampler firmware (MIT), checked bit for
bit against her code ([ADR 0033](adr/0033-built-in-instruments-mutable-instruments-port.md)). Its
controls sit in sections (Rhythm, Pitch, Loop, Velocity, Seed); click a section's header to show or
hide it. Right-click its name for the presets: Drifting Melody, Locked Loop, Sparse Random Bass.

- **Rhythm.** **Rate** is how often the clock ticks, as a note value of the song's tempo (4/1 to
  1/64, with dotted and triplet values); ticks stay on that grid when the tempo changes. **Model**
  decides at each tick which of two gates fire (Coin Toss, Clusters, Drums, Independent, Divider,
  Three States) and **Gate Bias** leans it. **Jitter** moves ticks early or late. A note lasts as
  long as its gate: **Gate Length** and **Length Random**. **Play** picks the voices: gate 1, gate
  2, both, the clock (a note every tick), or all three.
- **Pitch.** **Spread** and **Bias** shape where the pitches fall in the **Range** (2 or 5 octaves up
  from **Root** in **Octave**, or 10 around it); **Steps** keeps them to the **Scale** (every
  semitone at 0, then the scale, then ever fewer of its strongest notes, the root alone at 100%).
  **Pitch Mode** spreads the three voices' settings apart (Same, Bump, Tilt).
- **Loop.** **Deja Vu** repeats the random decisions: new at 0, an exact loop of **Loop Length**
  steps across its middle, shuffled above. **Freeze** locks the loop; **Deja Vu On** picks the gates,
  the pitches or both.
- **Velocity** and **Dynamics** set the notes' velocity and how far it varies.
- **Seed** picks the random sequence. With **Latch** on, every play start, locate and loop starts
  it over, so a passage plays the same notes each time; off, each pass differs. **Thru** lets the
  notes you play through as well.

The notes land on exact samples, the same at any buffer size, and every one ends when you stop.
Every control can be automated and mapped to a MIDI controller.

## Upgrading to 0.7.0

transit 0.7.0 stops writing the names it inherited from the SoundCraft fork into two kinds of file:
**clip group files** (`file.export_clip_groups` and `file.import_clip_groups`) and **track
presets** (`track.save_preset` and `track.load_preset`), which you reach through the assistant, MCP,
the control protocol or the CLI. Your sessions need nothing for this: a `.transit` file opens and
saves as before ([ADR 0049](adr/0049-inherited-file-identifiers-retire.md)).

**The old one-sample Sampler is gone (an alpha break).** Builds before 0.7.0 had a Sampler that
played one sample across the keyboard, with its own panel and a **New Kit** button. Every Sampler
is now a kit of pads. When you open an older session, each one-sample Sampler becomes an empty
Sampler kit: its sample assignment and its settings are dropped, and so are the automation lanes,
MIDI mappings, rack macro targets and user pages that pointed at those settings. Nothing is
converted. The sample file stays in the session (it is in the Clip List), so you can drop it onto
a pad again. The load notes name every affected track, for example:

- `track "Keys": the old one-sample Sampler was removed and is now an empty kit; its sample "Hit.wav" stays in the session's files and can be loaded onto a pad again; dropped 2 automation lanes, 1 MIDI mapping`
- `1 track had the old one-sample Sampler and now has an empty Sampler kit`

The session opens as modified, and the next save writes the empty kit. Tracks imported from an
older session (`file.import_session_data`) and track presets that hold the old Sampler get the
same empty kit; an import does not bring the sample file along. Built-in Sampler user presets held
only the old settings: each startup writes one log line per old preset, the files stay on disk, and
the Sampler does not list them. The Sampler's presets are now kit files ([Kit presets](#kit-presets)).
The control-channel commands `mix.sampler_load` and `mix.sampler_clear` are removed: use
`mix.sampler_zone_source` or `mix.sampler_load_kit`. A session saved by 0.7.0 and opened in
v0.6.2 or earlier warns that it needs `sampler_patch`, has a silent Sampler, and loses the empty
kit if saved there.

**What converts.** Any 0.7 release reads clip group files and track presets saved by older
versions, and writes every new one in transit's format. Reading an old file does not change it, so
in 0.7 the status line and the command's result (its `note` field) say what to do:

- `Clip Group.scgrp: saved before transit 0.7.0; import it and export the clips again to keep it opening in 0.8.0 and later`
- `Bass.json: saved before transit 0.7.0; load it and save it again to keep it opening in 0.8.0 and later`

To convert a clip group file, import it and export the imported clips again with
`file.export_clip_groups`. To convert a track preset, load it onto a track and save it again with
`track.save_preset`. New clip group files are named `.tclips` and new track presets
`.tpreset`; older files keep reading whatever their names, because transit goes by their
contents.

**0.8.0 and later refuse unconverted files.** From 0.8.0, transit reads only files in transit's
format. An older file is refused with:

> This file was saved by a version before transit 0.7.0. Open and save it in transit 0.7.0 first:
> https://github.com/transit-audio/transit/releases/tag/v0.7.0

**In one line:** before you move past 0.7, import each clip group file you want to keep and export
the clips again, and load each track preset you want to keep and save it again, in transit 0.7. If
you have already moved on, install any 0.7 release from the link, convert the files there, and go
back.

**File associations.** Session files register under a new type, `application/x-transit-session`,
and the installer updates it. On Linux, if you had chosen transit by hand as the app for `.transit`
files, choose it once more after upgrading.

## Retired built-in effects

transit retires the effects it inherited from the SoundCraft fork in stages
([ADR 0040](adr/0040-inherited-built-in-effects-retired-in-stages.md)). Stage 1, in v0.6.0, removes
twelve: Pitch Shifter, Drum Synth, Channel Strip, Maximizer, De-Esser, Rectifier, Lo-Fi, Time
Shift, Mod Delay, Chorus, Flanger and Phaser. They are not in the device chain's **+** menu, the
mixer strip's insert menu or the instrument menu any more, and the control commands and the
assistant refuse them.

A session saved by an older build that used one opens with that slot **empty**. The device's
settings go with it, and so do the MIDI mappings, automation lanes and rack macro targets that
pointed at it. Nothing else on the track changes. The status line reads "2 inserts used retired
built-in effects and were removed" ("1 insert used ... and was removed" for one), and the load report lists each track,
slot and device by name, for example `track "Vox", insert B: the retired Chorus was removed`. The
session opens as modified, so the removal shows when you save; until then the file still holds the
old devices. A track that used the Drum Synth keeps its clips and notes but has no instrument until
you choose one (the Macro Oscillator's drum models or the Sampler).

What to use instead: the **Compressor** in limiter mode for a Maximizer, the **EQ 7-Band** for a Channel Strip's filters and bands, the
**Macro Oscillator** for the Drum Synth, the **Gain** or **Trim** device for gain. The Pitch
Shifter and the modulation effects have their replacements coming (the ported Time Stretcher and
the Texture insert for echoes and grains).

A user preset file saved for a retired device is skipped, with a line in the log.

Stage 2 (Compressor/Limiter, Expander/Gate, EQ 7-Band and EQ 1-Band, Room and Plate Reverb,
Saturator and Gain) follows each device's replacement, with the same rule for old sessions, with
one change (amended 2026-11-12): the automation lanes, MIDI mappings and rack macro targets of a retired stage 2
device are kept, as lanes and mappings with no assigned parameter, so they can be assigned to a
replacement device's parameter later. Nothing plays from them, and an unassigned MIDI mapping does
not take over its controller, until you assign them.
From the release that retires the first stage 2 device, replacing or removing a plug-in also leaves its automation lanes and the mappings to its former parameters explicitly unassigned. Flatten keeps retained unassigned lanes and their curves; it removes the plug-in automation it rendered into audio. Retained mappings appear as unassigned in MIDI Mappings and in the macro's target list, with the former device and parameter names, and can be assigned to a new parameter.

## Recording a hardware synth

Record the External Instrument's return on an armed audio track (its input set to the instrument's
**Return**). With the instrument's latency on its card (measured with **Measure**, or set by hand), the
take is placed by that latency, so a note on bar 2 lands on the bar 2 line, where the rest of the mix
already plays it. A measurement taken at this rate, buffer and input timing places it without comment;
a latency set by hand or measured at other settings places it too, and the status line says the
timing is estimated and why. With no latency on the card the take is placed as before. An input on
another device than the output has no round trip to place it by: the take is placed as before and a
notice on it says so. Automation is not written on that track while it records (see Recording and
writing automation on the same track): write it after the take.

## Tuning a hardware synth

Add **Tuner** (an insert, listed under Other in the insert picker) to the track that carries the synth's audio: for an
External Instrument, put it on the return track, the one that records the synth's input. Play one
note and hold it. The panel shows the note with its octave, a meter from 50 cents flat to 50 cents
sharp that turns green within 3 cents, and the frequency in hertz. Tune the synth until the needle
sits in the green zone.

The audio passes through the Tuner unchanged and with no delay, so it can stay on the track while
you play. **Reference** sets the pitch of the A above middle C (415 to 466 Hz, 440 Hz by default; the Macro
Oscillator's concert pitch uses the same range) and **Hold** freezes the display on the last
reading. The Tuner hears the track's channels summed to one, so a synth on one side of a stereo
return reads at its full level, while a stereo pair in opposite phase cancels, as in any mono sum.
It also shows "No signal" while bypassed. It shows "No signal" when the input is quieter than -50 dBFS or has no clear pitch (a chord,
noise, a note that has not started); it follows one note at a time. The analysis runs only while the
Tuner's window is open, and not in the audio callback, so the device costs the mix nothing.
