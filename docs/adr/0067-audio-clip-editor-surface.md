<!-- transit-index
title: Audio clip editor surface: the design hand-off ADR 0056 decision 16.2 waits on (the Editor pane's header strip, property column and waveform stack at the default 340 and minimum 160 point heights, at 1.0 and 1.5 scaling; the well's layers without a third color; every state; every gesture with its keyboard alternative); the editor follows the playhead only while it plays inside the open clip, as the piano roll does since #785; the arrangement keeps its geometry and marks the open clip; the record's slice 3 split into three small, user-testable installments; no model, mapping or arithmetic changes
-->
# ADR 0067: Audio clip editor surface

- **Status:** proposed 2026-12-10 (issue #515, milestone v0.8.0).
- **Amends:** [ADR 0056](0056-audio-clip-editor.md) decision 2.5 (when the view follows the playhead), decision 16.2 (the design hand-off, settled here), its slice 3 (split into 3a, 3b and 3c) and its minimum cut accordingly; the design language's Hatch rule (narrowed, decision 5.12).
- **Date:** 2026-12-10
- **Implementation:** not started. The installments are in decision 12.
- **Reopen when:** ADR 0056 or ADR 0063 changes a control this record lays out; the bottom pane height work (#516 step 3) gives each view its own height and the shared Editor height of decision 4.1 no longer fits; the property column cannot hold ADR 0063's Tempo group within the rule of decision 4.4; a test at 1.5 scaling shows a row, label or tag clipped at the minimum height; the incumbent DAWs are found to agree on a behavior this record chose differently.

## Why a new record

ADR 0056 settles the audio clip editor's model and engine in full: the clip-to-source mapping, reverse, the tape-style `Speed · Pitch` transpose, the reader, the loop, the bake rules, the commands, undo, the keyboard order and the slices. It leaves the surface to a design hand-off (decision 16.2), and every UI slice waits on it. A first hand-off was drawn against a superseded draft and reviewed as not ready to build from: it showed the stored rate in the header, a `Pitch` section, a different keyboard order, the loop drawn as if it did not repeat, its own grid instead of the arrangement's, a source ruler that ignored reverse and slip, new fade handles, a hatched cut end, a Notice for the shared-with-a-Sampler state, refusals in an editor note row, a missing card that understated what still works, and a MIDI header that dropped today's piano roll controls. Since then the piano roll gained a follow rule (#785) that ADR 0056 decision 2.5 predates, and ADR 0063 placed a Tempo group in the editor's property column.

This record is that hand-off as a contract: the layout, the layers, the states, the gestures and the installments. It changes no clip field, mapping, command, render rule or arithmetic. Where it restates a decision of ADR 0056, ADR 0058 or ADR 0063, the cited record governs.

## Context

- **Decided and binding** (not reopened here): one Editor tab for MIDI and audio, double-click or Ctrl+Alt+K, follows a single-clip selection, one audio clip at a time (ADR 0056 decision 1); the timeline axis, region bright and the rest of the source `ink.ghost`, two rulers, the header with the file's own format (decision 2); the properties and their commands (decision 3); `Speed · Pitch` with its label, tooltip and accessible names (decision 7.9); the loop in clip time with whole-sample cycles and the drift shown (decision 10); keyboard order, nudges, Escape and precedence (decision 16.3); snapping and the clip-local range (decision 17); audition is the transport (decision 18).
- **Gain and fades** render per sample in clip time, block-partition invariant, through ADR 0058's clip gain path, its slice G3, which also fixes #517. G3 has not landed. Until it does, the editor draws today's nominal `Clip::gain_at` with no claim of sample-exact agreement (ADR 0056 decision 9.4).
- **Follow Tempo** (ADR 0063) adds `Clip::tempo` and `Clip::warp`, a Tempo group in this property column (its decision 6.1), and refuses reverse and transpose on a following clip and Follow on a reversed or transposed one (its decision 1.11).
- **The bottom pane** today: the piano roll pane has a 33 point header band (`HEADER_BAND_H`), a default height of 340 and a minimum of 160 (`keys.rs`), resized by the drag strip on its top edge. #516 step 3 (one divider for every bottom view, each with its own height) is deferred.
- **The piano roll's follow rule after #785:** while playing it pages to keep the playhead on screen only while the playhead is inside what the editor shows (the open clips and the foreground clip's loop repeats); a double-click on the open clip brings it back into view and keeps the zoom.
- **Reference scaling:** 1.5 pixels per point. All sizes below are points; pixels at 1.5 follow by multiplication.

## Decision

### 1. What the editor edits (a map of the settled model)

No new field. The editor reaches each property through the command the cited record defines; each control appears in the installment that lands its command (decision 12), and is absent before it.

| Property | Stored | Control | Command | Record |
|---|---|---|---|---|
| Region start, end | `start`, `length` | region strip edges, Crop to Range | `edit.trim_clip {shuffle: false}` | 0056 3.2 |
| Slip | `anchor` | region strip body; arrangement slip chords | `clip.slip` | 0056 3.1 |
| Fades | `fade_in`, `fade_out` (`len`, `shape`, `curvature`) | handles on the wave, length fields, shape menus, Crossfade field | `edit.fades_create` and today's fade commands | 0056 3.3, 9; 0058 |
| Clip gain | `gain_db`, −144 (off) to +36 dB | Gain field, the gain line | `clip.gain` | 0056 3.4 |
| Gain envelope | `gain_env` | drawn read-only | none in this record | 0056 3.6 |
| Reverse | `reverse` | Reverse toggle | `clip.reverse` | 0056 6 |
| Speed · Pitch | `transpose` (−48..48 st), `fine` (−50..50 ct); the length follows the rate | Transpose and Fine value fields with drag | `clip.transpose` | 0056 7 |
| Loop | `looping` (clip time) | loop brace, Loop switch, Start and Length fields | `clip.set_loop`, `clip.clear_loop` | 0056 10; 0019 |
| Mute, name, color | existing | Mute toggle; header name and color chip | `edit.mute_clips`, `clip.rename`, `clip.color` | 0056 3 |
| Original tempo, Follow Tempo, mode | `tempo`, `warp` | the Tempo group (later) | `clip.set_tempo`, `clip.follow_tempo`, `clip.tempo_mode` | 0063 6 |

**With Follow Tempo** (once ADR 0063's surface lands): on a following clip the Reverse toggle and the `Speed · Pitch` fields are unavailable (the toggle's unavailable look), each hover giving the refusal's reason ("Switch Follow Tempo off to reverse this clip"); the Loop section edits `warp.looping` in bars and beats only (ADR 0063 decision 1.6), its samples and Min:Secs formats unavailable; on a reversed or transposed clip the Follow Tempo toggle is unavailable with its reason. `Speed · Pitch` (a fixed-rate clip's tape transpose) and the Re-Pitch mode (a following clip's tempo ratio) stay two controls for two states and are never shown editable together.

### 2. The order of evaluation (restated, not changed)

For each clip sample `p` in `0..length`, in this order: the loop wrap in clip time (ADR 0019's `content_pos`); the mapping to a source position (ADR 0056 decision 5.3: `anchor`, `offset` and the signed rate from `reverse`, `transpose`, `fine` and `stretch`), or, on a following clip, ADR 0063's follow mapping; the read (the direct index at rate 1, ADR 0056's reader otherwise, ADR 0063's Beats read for Beats); then clip gain, the static gain plus the envelope in dB times the fade-in and fade-out factors, evaluated per sample at clip time, independent of the block partition (ADR 0058 G3); then the track's channel fold and chain. Fades, the envelope, the loop range and the sync point are clip time and never move with the content (ADR 0056 decision 9.3). The editor draws through the same mapping and, once G3 lands, the same gain evaluator (ADR 0056 decision 9.6 h), so what it draws is what plays.

### 3. Shared by the source, owned by the clip

| Shared by every clip on a source (never edited by the editor) | Owned by each clip |
|---|---|
| the file, its pool audio and its peaks; the file's format read for the header (kept in memory, never saved); transients per sensitivity (memory only); WAV cue points; the missing-file state | every field of decision 1, `tempo` included (ADR 0063 decision 1.2); the editor's view state while that clip is open |

An edit in the editor changes one clip and no file; another clip on the same source is unaffected (ADR 0056 decision 4.1). Other clips of the source are not drawn (ADR 0056 decision 11.2).

### 4. Layout

1. **The pane.** The Editor tab keeps the piano roll's place and frame: it replaces the lower panes while shown, at one stored Editor height for both kinds (default 340, minimum 160, resized by today's drag strip), kept per machine as the piano roll's is. #516 step 3 may give the two kinds separate heights later.
2. **The header strip,** 33 high on `bg.titlebar` with a 1 px `line` under it. Left to right: the tabs **Editor**, Mixer, Devices (#311's rule: text in `text`, a 2 point `signal` underline when pressed, `text.faint` when not); a 1 px `line` divider; for an audio clip, a 10 point color chip in the clip's palette color (click opens today's clip color menu), the clip name in `label.hero` (double-click edits it in place), and the file line in `readout.display`: `file name · format · length`, with `· disk` for a disk-backed source. The format is ADR 0056 decision 2.9's string (`44.1 kHz · 24 bit · stereo, played at 48 kHz`; `48 kHz · 24 bit · mono`; `Opus · 48 kHz · stereo`; only channels and length while pending or missing; `not saved yet` for a recording not on disk). When the strip is too narrow the file line elides first from the file name, then the `played at` note; the clip name is cut last and never below its first 12 characters, the whole text in the tooltip. At the right: the Snap menu (decision 7) and a **Zoom to Clip** icon button (26 square, Lucide `scan`). No close button and no maximize button: the Editor tab and Ctrl+Alt+K close the pane, as they close the piano roll. **For a MIDI clip the header after the divider is today's piano roll header, unchanged** (title, `N clips ·` for several, `· Frozen (unfreeze to edit)`, Step, Velocity, Length, Quantize, the grid label and the audition switch); only the tab's name changes.
3. **The body** is the property column at the left (272 wide, 408 px at 1.5), a 1 px `line` and the waveform stack, which takes the rest (about 1,007 points in a 1,280 point window, which is 1920 px at 1.5).
4. **The property column** on `surface.panel`, 12 inset each side, rows of 24 controls at a 28 pitch, section labels (`label.section`) at an 18 pitch, labels in `label.control`, numbers in `type.value`, value fields 24 high (the dense field), toggles 24 high. Top to bottom:
   - **CLIP:** Gain (field, `0.0 dB`; Normalize at the row's right when slice 10 lands); Mute and Reverse toggles on one row.
   - **SPEED · PITCH:** one row, `Transpose` with its field (`−3 st`) and `Fine` with its field (`+12 ct`), each field 64 wide. The section title and both fields carry ADR 0056 decision 7.9's tooltip.
   - **FADES:** In (length field 88, shape menu 96), Out (the same), Crossfade (length field; `—` with its refusal reason on hover when the clip overlaps nothing, the custom marker when the partners differ, as the inspector strip shows them). Lengths are typed in the main counter's format (ADR 0056 decision 1.5).
   - **LOOP:** the Loop switch rides the section label's row at the right; Start and Length fields in the format the field menu picks (bars and beats by default; samples; Min:Secs). The drift (ADR 0056 decision 10.2) shows only while it applies, as a compact readout right of the Length field (`+0.24 smp/cyc` in `readout.display`), its full sentence (`+0.24 samples a cycle against the grid`) in the tooltip and the accessible value.
   - At the default 340 the four sections fit without scrolling (6 above, 74, 46, 102 and 74 tall: 302 of the 307 under the header). Below that the column scrolls with the floating scroll bar and a 12 point overflow fade. Each section label is a disclosure (the Section bar pattern's chevron) whose collapsed state is kept per machine; ADR 0063's Tempo group joins as a fifth section, collapsed by default when it would push the column past the pane.
5. **The waveform stack,** top to bottom:
   - **Brace strip,** 14 (`arrangement.loopStripHeight`), on `arrangement.ruler`: empty unless the clip loops, then the arrangement's loop brace (solid `loop`, Mono 9 `ink.dark` label `3.1 – 4.1 · 1 bar`). The strip is always reserved so the layout never jumps when a loop is set.
   - **Bar ruler,** 20, on `arrangement.ruler`: bar numbers in `readout.axis`, beat ticks in `arrangement.grid.beat` where a bar is wider than 64 points, the pre-count zone counted as the arrangement counts it. A click locates (snapped); a vertical drag zooms about the pointer (the piano roll's ruler rule).
   - **Region strip,** 12 (from slice 5): the region as a `signal` band at 22 percent with 2 point `signal` edges; the edges trim, the body slips (the move cursor), with a readout during the drag.
   - **The well:** `surface.inset`, one lane per channel up to 8 (a 1 px `line.inset` between lanes, a `line.inset` midline per lane, the lane label `L`, `R` or a channel number in Mono 500 10 `text.faint` 6 in from the lane's top left; a mono source has one lane and no label); above 8 channels one overlaid lane and a `12 ch` status tag. Lanes are never overlaid to save height: at the minimum height a stereo well is 65 points, two lanes of 32.
   - **Source ruler,** 16, on `bg.titlebar` with a 1 px `line` above: the source position in Min:Secs (`readout.axis`), the word `source` in `text.faint` at its left. It is drawn through the mapping: it moves with a slip, runs right to left on a reversed clip and is scaled on a transposed one.
   - At 340 the well is 245 tall (122 a lane in stereo); at 160 it is 65.

### 5. Layers in the well

Back to front, with no third color: values the user sets are `signal`, the loop is `loop`, the content is grey.

1. **Grid:** the arrangement's grid continued, the same lines at the same positions from the same grid setting (`arrangement.grid.bar`, `.beat`, `.sub`, adaptive density, triplets and meter changes), each lifted on `surface.inset` to the contrast it has on a lane.
2. **Loop band:** the first cycle `[ls, le)` at `sampler.waveform.loopBandAlpha` (0.1) of `loop`; each later cycle start a 1 point `loop` line at `alpha.loopEdge`.
3. **Source outside the region:** `ink.ghost`, drawn through the mapping as if the region covered the whole file. A looped clip draws nothing past its end (its end is the arrangement's loop handle, not a window onto more file).
4. **The region:** the wave in `text.muted`, scaled by the clip gain and the fades at each drawn clip sample (decision 2); a looped clip's repeats drawn as they play. At one sample a column or less the wave is a polyline (ADR 0056 decision 2.3).
5. **Region edges:** 1 point `signal` at 60 percent through the well.
6. **Fades:** the curves as 1.5 point `signal` lines across the whole well height from the region's corners, with the arrangement's fade handles and gestures (decision 7). One curve for all lanes.
7. **Gain line:** 1.5 point `signal` across the region between the fades, its height the gain on the mixer fader's taper (`fader.taper`, 0 dB at 0.14 of the well from the top; above +6 dB it holds the top edge), its value in Mono 500 10 `signal` above its right end. A gain envelope, when present, is a 1 point `text.muted` line through hollow 6 point points, with the 10 point `lock` glyph in `text.faint` at its first point and the tooltip "Gain envelope: shown, not editable yet".
8. **Transient ticks** (slice 9): 1 point `text.faint`, 6 tall on beats and 4 off, hanging from the well's top edge. **Cue flags** (slice 9): the Slices view's Auto flag, in a 16 point flag strip under the bar ruler that exists only while the source has cue points.
9. **Range:** `signal` at 12 percent over the well and 18 percent on the rulers, the arrangement's range look once #224 lands.
10. **Playhead:** 1 point `arrangement.cursor` through the rulers and the well.
11. **Status tags** (the Sampler's pattern: top right of the well, Mono 500 10 `text.muted`, 1 px `line.strong`, radius 3), at most two, stacked leftward.


12. **The hatch rule is narrowed.** The design language's hatch list item "beyond a clip's end in an editor" becomes "beyond a MIDI clip's end in the piano roll". In the audio editor the source beyond the region, and the part of a transposed clip cut at its neighbor, is dim, never hatched: it is still editable (a trim brings it back).

### 6. States

| State | What shows |
|---|---|
| No clip | the body reads "Double-click a clip, or select one, to edit it here." in `label.caption` |
| Header pending | only channels and length; the rest of the editor works |
| Analyzing (slice 9) | tag `Analyzing…`; no ticks yet; everything editable |
| Missing file | the well hatched with the Slices view's missing card: `<file> is missing` / `Everything but Normalize stays editable.`; header shows channels and length |
| Shared with a Sampler | tag `shared with a Sampler`; Reverse, the `Speed · Pitch` fields and Normalize unavailable, reasons on hover; the region strip body shows no slip cursor and a drag refuses with the reason in the status line |
| Disk-backed | `· disk` in the header; at the peaks' zoom limit the tag `disk peaks`; Reverse unavailable before slice 6c, its reason on hover |
| Reversed | Reverse on; wave and source ruler reversed; tag `reversed` |
| Transposed | the clip drawn at its new length; tag `−3 st · 0.84× speed` |
| Cut at the next clip | the cut part dim like the outside source; tag `cut at next clip`; the edit's status line says the end was cut |
| Looped | brace in the brace strip, band and cycle lines, repeats drawn |
| Muted clip | Mute on; the region wave at 40 percent (`alpha.disabledSection`), edges and fades unchanged; tag `muted`; no moving playhead |
| Inactive track or stopped transport | no moving playhead and no following (ADR 0056 decision 2.5); editing unaffected |
| A refused edit | the status line, as an error (Lucide `circle-alert` in `meter.hot`, the engine's words in `text`); no editor-local note row |
| Dragging (trim, slip, fade, gain, loop edge) | a readout on `surface.raised` in the status tag's face, the Slices view's drag tooltip; the field it changes shows its focus edge |
| Keyboard focus on a handle | the chrome focus ring (`chrome.focusRing`, 1.5, offset 2) around the handle |
| Following tempo (ADR 0063 slice 4) | decision 1's unavailable controls; the Loop section in bars and beats |
| Minimum height | the stack unchanged with a 65 point well; the column scrolls |

### 7. Gestures and their keyboard alternatives

Every gesture is one command at release and one undo step; Escape during a drag cancels it and writes nothing.

| Action | Pointer | Keyboard |
|---|---|---|
| Open the clip | double-click its body in the arrangement | select it, Ctrl+Alt+K |
| Close the Editor | the Editor tab | Ctrl+Alt+K |
| Leave the editor | click the arrangement | Escape (a second Escape, after a cancel) returns focus to the arrangement |
| Zoom | vertical drag on the bar ruler; Ctrl+wheel about the pointer | + and − (Editor scope); Z zooms to the range, or to the clip with no range; X returns |
| Zoom to the clip | the Zoom to Clip button | Z with no range |
| Scroll | wheel and Shift+wheel; the scroll bar | Page Up and Page Down by a view width |
| Locate | click a ruler (snapped) | the transport's keys |
| Trim (slice 5) | drag a region strip edge | Tab to Region start or end, arrows by the grid, Alt+arrows by one sample |
| Slip (slice 5) | drag the region strip body; Ctrl+Shift drag on Windows or Shift+Option drag on macOS in the arrangement | Tab to the region body, arrows, Alt+arrows |
| Fade length | drag the fade handle (shown on hover and focus) | Tab to Fade-in or Fade-out, arrows; or the length field |
| Fade curve | drag the curve's middle vertically (the arrangement's bend); double-click resets | the shape menu (Enter opens it) |
| Clip gain | drag the gain line vertically (Shift fine); double-click resets to 0 dB | Tab to the gain line, Up and Down by 0.5 dB, Alt by 0.1 dB; or the Gain field |
| Loop edges (slice 5) | drag the brace's edges; drag its body to move the loop | Tab to Loop start or end, arrows; or the fields |
| Loop on or off | the Loop switch | Space on the focused switch |
| Range (slice 5) | plain drag in the well | Shift+arrows from the edit point |
| Range actions (slice 5) | the well's context menu: Set Loop, Crop, Fade In, Fade Out, Split at Range, Zoom to Range | Shift+F10 opens the same menu |
| Reverse, Mute | the toggles | Tab to them, Space |
| Transpose, Fine | drag the field vertically; type | Tab, Up and Down by one step, type and Enter |
| Rename | double-click the header name | Tab to it, Enter, type, Enter |
| Snap | the Snap menu (shows the arrangement's grid, which it follows; transient and zero-crossing toggles and sensitivity from slice 9) | Ctrl+4 toggles the arrangement's snap; Shift during a drag bypasses it |

Tab order is ADR 0056 decision 16.3's: the property fields top to bottom, then region start, region end, loop start, loop end, fade-in, fade-out, gain line; a handle whose slice has not landed is not a stop. Precedence is decision 16.3's: a focused text field takes its keys first.

### 8. The arrangement while editing

The arrangement keeps its geometry, zoom and scroll; opening the editor never scrolls it. The open clip keeps its selection outline while selected and carries an **open mark**: a 2 point `signal` bar along the inside of its bottom edge, so it reads as open even when the selection moves to several clips (decision 1.4 of ADR 0056 leaves the editor on it). Edits made in the editor redraw the clip live; a range set in the editor is drawn on the clip's track in the arrangement as well. The arrangement's own playhead following is its own and is not changed by the editor's.

### 9. Following the playhead (amends ADR 0056 decision 2.5)

While the transport plays, the editor pages to keep the playhead on screen **only while the playhead is inside the open clip's span**, from its start to its end with loop repeats included; outside that span the view stays on the clip. It never follows while a gesture is held, and never for a muted clip, an inactive track or a stopped transport. Entering the span from outside pages to the playhead if the view shows another part of the clip. A double-click on the open clip scrolls it into view at its start with the opening margin and keeps the zoom. This is the piano roll's rule since #785, so the two halves of the Editor tab behave alike. Proven by `playing_elsewhere_leaves_the_audio_editor_on_its_clip`, the audio twin of the piano roll's follow test.

### 10. Undo

As ADR 0056 decision 15: one command and one undo step per gesture at release, per committed field (Enter or focus loss), per toggle, per menu pick; a run of keyboard nudges on one handle merges into one step; a cancelled drag or field writes nothing; a commit of the value already shown writes nothing (the value field rule). Zoom, scroll, the collapsed sections, the Editor height and the open clip are view state: never in the session, never undone. An undo that removes the open clip closes the audio editor (ADR 0056 decision 1.6); any other undo redraws it in place.

### 11. Accessibility

Every control, handle and field has an accessible name and value and a matching tooltip: `Gain, minus 3.0 dB`; `Fade in, 120 milliseconds, equal power`; `Region start, bar 5 beat 1`; `Loop, on, 1 bar`; `Speed and pitch, transpose, minus 3 semitones`; status tags are read as part of the well's name (`Waveform, reversed, cut at next clip`). Nothing is told by color alone: the open mark is a shape, the loop has its brace and label, refusals carry their glyph and words.

### 12. Installments

Each lands on its own, passes the gates, and is useful and testable by a user; a control whose installment has not landed is absent. ADR 0056 slice 2 (the shared waveform well, a pure move) is groundwork and comes first.

1. **3a, look (S, the first visible step).** The Editor tab's name; double-click on an audio body and Ctrl+Alt+K open it; follow the selection; the header with the chip, name and the file's own format; the waveform on the timeline through the mapping, region bright and the rest dim; the brace strip with the loop shown read-only; both rulers; zoom, scroll and Zoom to Clip; channel lanes; the playhead with decision 9's rule; the empty, pending and missing states; focus return; the open mark. No editing control. User test: open clips of several files and rates, read the header, play from elsewhere in the song.
2. **3b, the property column (M).** CLIP (Gain, Mute), FADES (lengths, shapes, Crossfade) and LOOP's switch and fields through existing commands; name and color in the header; the keyboard of decision 7 for the column; help entries. Opens ADR 0056 slice 4's parity check and lets ADR 0063 slice 4 add its group.
3. **3c, on the wave (S).** Fade handles and bend, the gain line drag, focus rings and nudges for those handles, the drag readouts. The gain line drag moves here from ADR 0056 slice 10 (Choice 4).
4. Then ADR 0056's slices unchanged: 5 (region strip, slip, loop brace editing, range), 6a and 6b (Reverse), 7a and 7b (`Speed · Pitch`), 8 (audition), 4 (inspector retired), and 6c, 9 and 10 as the burn allows. **Minimum cut for v0.8.0:** 2, 3a, 3b, 3c, 5, 6a, 6b, 7a, 7b and 8.

### 13. Design language additions

Documented in `docs/design/language` with tokens in the landing that builds each: the Editor tab bar and clip header (3a); the waveform well with its per-use values (slice 2); the brace strip, bar ruler and source ruler as the dual ruler (3a); the editor property column (3b); fade handles and the gain line on a wave and the drag readout (3c); the region strip (5); the open mark (3a); transient ticks and the ruler flag strip (9). A `clipEditor` token block: `{ "propertyColumnWidth": 272, "rowPitch": 28, "sectionPitch": 18, "braceStripHeight": 14, "barRulerHeight": 20, "regionStripHeight": 12, "sourceRulerHeight": 16, "regionEdgeAlpha": 0.6, "regionStripAlpha": 0.22, "rangeWellAlpha": 0.12, "rangeRulerAlpha": 0.18, "openMarkHeight": 2, "beatTickMinBarWidth": 64 }`. The hatch wording of decision 5.12.

## Choices for the maintainer

Each made by this draft; the alternative is kept.

1. **A companion record, not a rewrite of ADR 0056.** Alternative: an amendment section inside ADR 0056 (already 600 lines).
2. **One Editor height for MIDI and audio,** the piano roll's. Alternative: a height per kind now, ahead of #516 step 3.
3. **The follow rule of #785** (decision 9). Alternative: ADR 0056's original page-by-page following wherever the playhead goes.
4. **The gain line is draggable from 3c,** not from Normalize's slice 10. Alternative: field only until slice 10, as ADR 0056's slice list has it.
5. **Fade handles are the arrangement's** (round hover dot, curve bend, double-click reset), one curve across all lanes. Alternatives: a new always-visible handle; curves per lane.
6. **The gain line on the fader taper,** pinned at the top above +6 dB with the true value printed. Alternative: a dB-linear scale up to +36.
7. **The brace strip is always reserved.** Alternative: it appears only for looped clips and the stack shifts by 14.
8. **The drift as a compact readout** with the sentence in the tooltip. Alternative: a full caption row under Length (forces scrolling at 340).
9. **The Loop switch in its section label row,** so the column fits 340 without scrolling. Alternative: its own row.
10. **No close or maximize button in the header.** Alternative: both, as the first hand-off drew.
11. **The open mark** on the arrangement clip. Alternative: the selection outline only.
12. **A looped clip draws nothing past its end.** Alternative: the dim source continuing after the end.
13. **Muted shows the region at 40 percent with a tag.** Alternative: the region in `ink.ghost` (which collides with "outside the region").
14. **Disk-backed Reverse unavailable with its reason** before slice 6c. Alternative: enabled, refusing in the status line on click.
15. **Slice 3 split into 3a, 3b, 3c.** Alternative: one large slice as recorded.
16. **Z with no range zooms to the clip.** Alternative: Z does nothing without a range.

## Open questions (recommended default first)

1. **Gain line drag in 3c?** Default: yes (Choice 4).
2. **Follow rule:** default the #785 rule (Choice 3).
3. **Editor height:** default one height for both kinds (Choice 2).
4. **Open mark on the arrangement clip?** Default: yes (Choice 11).
5. **When the Tempo group arrives, collapse sections or widen the column?** Default: collapsible sections, Tempo collapsed when it would not fit.
6. **The macOS unsnapped-copy chord** (still open in ADR 0056): default Cmd+Shift drag, as recorded; needs a check on a Mac before slice 5.

## Consequences

- The UI slices of ADR 0056 can be briefed: each has its layout, states and gestures here.
- The first visible step is small and read-only, so the timeline axis, the header's format string and the follow rule reach a user before any editing control.
- The piano roll and the audio editor share one follow rule and one height.
- The hatch wording narrows; nothing else in the design language changes meaning.
- Two gestures reach the editor earlier than recorded (the gain line drag); none changes in the arrangement beyond ADR 0056's slip chords.

## Alternatives rejected

- **A file-time sample view:** ADR 0056 rejected it; trims must be seen against bars.
- **A Notice for the shared-with-a-Sampler state:** a Notice offers a way back; this offers none, so a status tag.
- **An editor-local note row for refusals:** a second carrier beside the status line; it overlapped fields in the first hand-off.
- **Overlaying stereo lanes at small heights:** ADR 0056 decision 2.4 keeps one lane per channel up to 8, and 32 points a lane still reads.
- **Hatching a transposed clip's cut end:** the hatch means "can't take input", and a trim restores that material.
- **A separate header for audio and MIDI:** the MIDI half stays today's piano roll header so nothing regresses.

## Related

[ADR 0019](0019-clip-internal-loops.md) (clip loops), [ADR 0045](0045-design-language-in-code.md) (the design language in code), [ADR 0056](0056-audio-clip-editor.md) (the audio clip editor), [ADR 0058](0058-one-gain-path-for-the-mixer.md) (clip gain per sample, G3), [ADR 0063](0063-clip-tempo-and-follow-tempo.md) (clip tempo and Follow Tempo). Issues #515, #516, #517, #224, #785.
