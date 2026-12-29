<!-- transit-index
title: Audio clip editor surface: the design hand-off ADR 0056 decision 16.2 waits on (the Editor pane's header strip, property column and waveform stack at the default 340 and minimum 160 point heights, at 1.0 and 1.5 scaling; the well's layers without a third color; every state and how states combine; every gesture with its keyboard route); the editor follows the playhead only while it plays inside the open clip, as the piano roll does since #785; the arrangement keeps its geometry and marks the open clip; the record's slice 3 split into a format-probe step and three small, user-testable installments; no model, mapping, render or arithmetic change
-->
# ADR 0067: Audio clip editor surface

- **Status:** accepted 2026-12-10 (proposed 2026-12-10, issue #515, milestone v0.8.0); revised after judging round 1 (Revision 2, below); design approved by the maintainer 2026-12-10 with the ten decisions at their defaults (Decided, below; Revision 3); judged settled 2026-12-10 after the judging rounds. Amendment 2026-12-28 (#966, following and fitting a looped clip) proposed; see "Amendment 2026-12-28" at the end.
- **Amends:** [ADR 0056](0056-audio-clip-editor.md) decision 2.5 (when the view follows the playhead; which position it follows and the second playhead in a looped clip, with the amendment of 2026-12-28 once accepted), decision 2.3 (the opening fit of a clip with repeats and the widest zoom, with that amendment once accepted), decision 2.4 (channel lane labels may be hidden on short lanes, decision 4.6), decision 16.2 (the design hand-off, settled here), decision 16.3 (the Tab order completed with the stops its own text names, decision 7.3), its slice 3 (split into 3a0, 3a, 3b and 3c), the scheduling of the loop fields (slice 5 to 3b) and of ruler locating (slice 8 to 3a), and its minimum cut accordingly, with every dependency edge that named slice 3 replaced (decision 12); reads ADR 0063 slice 4's dependency on "ADR 0056 slice 3" as 3b; the design language's Hatch rule (narrowed, decision 5.13). Each takes effect when this record is accepted; the maintainer's decisions on them are recorded under Decided (maintainer, 2026-12-10).
- **Date:** 2026-12-10
- **Implementation:** in progress. The installments are in decision 12. ADR 0056 slice 2 (the shared waveform well) is built. Step 3a0 is built: `transit_audio_io::probe_format` reads a file's own rate, channels, exact declared bit depth (`AudioInfo::bits`, empty when undeclared or lossy) and codec (`AudioInfo::codec`) header only for WAV, AIFF and FLAC and through `probe` over the file's first 4 MiB for the rest, and `transit_audio_io::FormatProbes` runs it on a worker thread and keeps each answer in memory per key (`crates/audio-io/src/format_probe.rs`). Step 3a is built (`crates/ui-studio/src/clip_editor/`): the Editor tab, double-click and Ctrl+Alt+K opening an audio clip, following a single-clip selection (the piano roll too), the header with the file's own format from 3a0, the waveform on the timeline through the mapping with the lanes of decision 4.6, the brace, bar ruler, region strip and source ruler, ruler locating, zoom, scroll and Zoom to Clip, the follow rule of decision 9, the 3a states and tags, the pane-resize keys and the open mark; the shared well gained lanes, the timeline columns and the sample-zoom polyline; `clipEditor` joined `tokens.json` with 3a's values and the approved mockup joined `docs/design/language/mockups`.
- **Reopen when:** ADR 0056, ADR 0058 or ADR 0063 changes a control, a state or an order this record restates; the bottom pane height work (#516 step 3) gives each view its own height and the shared Editor height of decision 4.1 no longer fits; the property column cannot hold ADR 0063's Tempo group within the rule of decision 4.4; a test at 1.5 scaling shows a row, label or tag clipped at the minimum height; the incumbent DAWs are found to agree on a behavior this record chose differently.

## Why a new record

ADR 0056 settles the audio clip editor's model and engine in full: the clip-to-source mapping, reverse, the tape-style `Speed · Pitch` transpose, the reader, the loop, the bake rules, the commands, undo, the keyboard order and the slices. It leaves the surface to a design hand-off (decision 16.2), and every UI slice waits on it. A first hand-off was drawn against a superseded draft and reviewed as not ready to build from (the stored rate in the header, a `Pitch` section, its own keyboard order, a loop drawn as if it did not repeat, its own grid, a source ruler that ignored reverse and slip, new fade handles, a hatched cut end, a Notice for the shared-with-a-Sampler state, refusals in an editor note row, a missing card that understated what still works, and a MIDI header without today's piano roll controls). Since then the piano roll gained a follow rule (#785) that ADR 0056 decision 2.5 predates, and ADR 0063 placed a Tempo group in the editor's property column.

This record is that hand-off as a contract: the layout, the layers, the states, the gestures and the installments. **It changes no clip field, mapping, command, render rule or arithmetic.** Where it restates a decision of ADR 0056, ADR 0058 or ADR 0063, the cited record governs, and a difference between the restatement and the cited text is a defect in this record.

## Context

- **Decided and binding** (not reopened here): one Editor tab for MIDI and audio, double-click or Ctrl+Alt+K, follows a single-clip selection, one audio clip at a time (ADR 0056 decision 1); the timeline axis, the region bright and the rest of the source drawn dim before and after it, two rulers, the header with the file's own format read off the UI thread (decision 2); the properties and their commands (decision 3); fade handles and gestures are the arrangement's (decision 2.6); `Speed · Pitch` with its label, tooltip and accessible names (decision 7.9); the fixed-rate loop in clip time with whole-sample cycles and the drift shown (decision 10); the keyboard order, nudges, Escape and precedence (decision 16.3); snapping and the clip-local range (decision 17); audition is the transport (decision 18).
- **Gain and fades** are ADR 0058's arithmetic (decision 13), carried by its slice G3, which also fixes #517. G3 has not landed. Until it does, playback interpolates `Clip::gain_at` over 32-sample segments (`gain_segments`, `crates/mix/src/clips.rs`) and the editor draws today's nominal `gain_at` with no claim of sample-exact agreement (ADR 0056 decision 9.4).
- **Follow Tempo** (ADR 0063) adds `Clip::tempo` and `Clip::warp`, a Tempo group in this property column (its decision 6.1), a following loop stored in ticks relative to the anchor point (its decisions 1.5 and 1.6), a cached Smooth read (its decisions 3.4 to 3.8), and refuses reverse and transpose on a following clip and Follow on a reversed or transposed one (its decision 1.11).
- **The bottom pane** today: the piano roll pane has a 33 point header band (`HEADER_BAND_H`), a default height of 340 and a minimum of 160 (`keys.rs`), resized by the drag strip on its top edge. #516 step 3 (one divider for every bottom view, each with its own height) is deferred.
- **The piano roll's follow rule after #785:** while playing it pages to keep the playhead on screen only while the playhead is inside what the editor shows (the open clips and the foreground clip's loop repeats); a double-click on the open clip brings it back into view and keeps the zoom.
- **The arrangement's wheel** (`arrange.rs`, `scroll_and_zoom`): wheel scrolls the rows, Shift+wheel or a sideways swipe scrolls time, Ctrl+wheel or a pinch zooms.
- **Reference scaling:** 1.5 pixels per point. All sizes below are points; where a size matters at 1.5 the pixels are given.

## Decision

### 1. What the editor edits (a map of the settled model)

No new field. The editor reaches each property through the command the cited record defines; each control appears in the installment that lands it (decision 12) and is absent before it.

| Property | Stored | Control | Command | Record |
|---|---|---|---|---|
| Region start, end | `start`, `length` | region strip edges, Crop to Range | `edit.trim_clip {shuffle: false}` | 0056 3.2 |
| Slip | `anchor` | region strip body; arrangement slip chords | `clip.slip` | 0056 3.1 |
| Fades | `fade_in`, `fade_out` (`len`, `shape`, `curvature`) | handles and curves on the wave, length fields, shape menus, Crossfade field | `edit.fades_create` and today's fade commands | 0056 2.6, 3.3, 9; 0058 13 |
| Clip gain | `gain_db`, −144 (off) to +36 dB | Gain field, the gain line | `clip.gain` | 0056 3.4 |
| Gain envelope | `gain_env` | drawn read-only | none in this record | 0056 3.6 |
| Reverse | `reverse` | Reverse toggle | `clip.reverse` | 0056 6 |
| Speed · Pitch | `transpose` (−48..48 st), `fine` (−50..50 ct); the length follows the rate | Transpose and Fine value fields with drag | `clip.transpose` | 0056 7 |
| Loop, fixed-rate clip | `looping` (clip time) | loop brace, Loop switch, Start and Length fields | `clip.set_loop`, `clip.clear_loop` | 0056 10; 0019 |
| Loop, following clip | `warp.looping` (ticks relative to the anchor point) | the same controls | ADR 0063's loop edit | 0063 1.6, 5 |
| Mute, name, color | existing | Mute toggle; header name and color chip | `edit.mute_clips`, `clip.rename`, `clip.color` | 0056 3 |
| Original tempo, Follow Tempo, mode | `tempo`, `warp` | the Tempo group (later) | `clip.set_tempo`, `clip.follow_tempo`, `clip.tempo_mode` | 0063 6 |

**With Follow Tempo** (once ADR 0063's surface lands): on a following clip the Reverse toggle and the `Speed · Pitch` fields are unavailable, each hover and accessible description giving the refusal's reason ("Switch Follow Tempo off to reverse this clip"); on a reversed or transposed clip the Follow Tempo toggle is unavailable with its reason. `Speed · Pitch` (a fixed-rate clip's tape transpose) and the Re-Pitch mode (a following clip's tempo ratio) are two controls for two states and are never editable together. The following loop's Start and Length fields take bars and beats only (decision 13's delegated detail: a loop stored in ticks has no exact sample or Min:Secs value to show; this is a surface restriction, not a consequence of the storage).

### 2. The order of evaluation (restated from the cited records; nothing here is normative)

**Fixed-rate clips** (no `warp`), for each clip sample `k` in `0..length`, as `render_clip` and its helpers do it on `transit/main` and as ADR 0058 decision 13 keeps it:

1. the loop wrap in clip time (ADR 0019's `content_pos`);
2. the mapping to a source position (ADR 0056 decision 5.3: `anchor`, `offset` and the signed rate from `reverse`, `transpose`, `fine` and `stretch`);
3. the read of each source channel (the direct index at rate 1, ADR 0056's reader otherwise; for a disk-backed source the streamer's ring holds the reader's output);
4. **the channel fold** to the destination width (`render_clip`'s channel-width law: destination channel `j` averages source channels `j`, `j + width`, ...; narrower sources duplicate cyclically);
5. **then the clip gain**, applied to the read and folded sample: ADR 0058 decision 13's `out += v · Gc(k)` with `v` the read (and folded) sample once G3 lands, and today `gain_segments`' interpolated `gain_at` multiplied into the folded sample;
6. the sum into the track's buffer, then the track's chain.

**Following clips** (ADR 0063) replace steps 1 to 3 only: Re-Pitch reads ADR 0063's follow mapping through ADR 0056's reader (its decision 3.1); Beats is its live read at rate 1 (decision 3.2); Smooth reads the clip's rendered cache entry at rate 1 by clip time, with the Re-Pitch reading as the stand-in while the entry is pending (decisions 3.4 to 3.8). Steps 4 to 6 are the same; fades, gain and the envelope are applied after the read and are not part of a Smooth render (ADR 0063 decision 3.6).

**What moves with the content:** fades, the gain envelope and the sync point are clip time on every clip and never move with a slip (ADR 0056 decision 9.3; ADR 0063 decision 1.10). A fixed-rate loop is clip time and stays with the window on a slip (ADR 0056 decisions 3.1 and 6.4). A following loop is stored in ticks relative to the anchor point `P = start + anchor`, and a slip changes the anchor (ADR 0063 decisions 1.5 and 1.6), so on a following clip the loop moves with the content.

The editor draws through the same mapping and reads, and, once G3 lands, the same gain evaluator (ADR 0056 decision 9.6 h), so what it draws is what plays.

### 3. Shared by the source, owned by the clip

| Shared by every clip on a source (never edited by the editor) | Owned by each clip |
|---|---|
| the file, its pool audio and its peaks; the file's format read for the header (kept in memory, never saved); transients per sensitivity (memory only); WAV cue points; the missing-file state | every field of decision 1, `tempo` included (ADR 0063 decision 1.2); the editor's view state while that clip is open |

An edit in the editor changes one clip and no file; another clip on the same source is unaffected (ADR 0056 decision 4.1). Other clips of the source are not drawn (ADR 0056 decision 11.2).

### 4. Layout

1. **The pane.** The Editor tab keeps the piano roll's place and frame: it replaces the lower panes while shown, at one stored Editor height for both kinds (default 340, minimum 160, resized by today's drag strip or the keys of decision 7), kept per machine as the piano roll's is (Decided 1).
2. **The header strip,** 33 high on `bg.titlebar` with a 1 px `line` under it. Left to right: the tabs **Editor**, Mixer, Devices (#311's rule: text in `text`, a 2 point `signal` underline when pressed, `text.faint` when not); a 1 px `line` divider; for an audio clip, a 10 point color chip in the clip's palette color (it opens today's clip color menu), the clip name in `label.hero` (double-click or Enter edits it in place), and the file line in `readout.display`: `file name · format · length`, with `· disk` for a disk-backed source. The format is ADR 0056 decision 2.9's string (`44.1 kHz · 24 bit · stereo, played at 48 kHz`; `48 kHz · 24 bit · mono`; `Opus · 48 kHz · stereo`; only channels and length while pending or missing; `not saved yet` for a recording not on disk). At the right: the Snap menu (decision 7) and a **Zoom to Clip** icon button (26 square, Lucide `scan`). No close or maximize button: the Editor tab and Ctrl+Alt+K close the pane, as they close the piano roll.
   - **When the strip is too narrow,** items give way in this order, each fully before the next: the file line elides from its file name, then from its format, then disappears; the clip name elides to its first 12 characters and an ellipsis; then Zoom to Clip hides (Z still zooms to the clip); then the clip name elides further, down to the color chip alone. The tabs and the Snap menu never give way. Every elided text is whole in its tooltip and accessible name.
   - **For a MIDI clip** the header after the divider is today's piano roll header, unchanged (title, `N clips ·` for several, `· Frozen (unfreeze to edit)`, Step, Velocity, Length, Quantize, the grid label and the audition switch); only the tab's name changes.
3. **The body** is the property column at the left (272 wide, 408 px at 1.5), a 1 px `line`, and the waveform stack, which takes the rest (about 1,007 points in a 1,280 point window, which is 1,920 px at 1.5). **In 3a the property column is absent** and the stack takes the full width; it arrives with 3b.
4. **The property column** on `surface.panel`, 12 inset each side, rows of 24 controls at a 28 pitch, section labels (`label.section`) at an 18 pitch, labels in `label.control`, numbers in `type.value`, value fields 24 high (the dense field), toggles 24 high. Top to bottom:
   - **CLIP:** Gain (field, `0.0 dB`; Normalize at the row's right when slice 10 lands); Mute and Reverse toggles on one row (Reverse from slice 6b).
   - **SPEED · PITCH** (from slice 7b): one row, `Transpose` with its field (`−3 st`) and `Fine` with its field (`+12 ct`), each field 64 wide. The section title and both fields carry ADR 0056 decision 7.9's tooltip.
   - **FADES:** In (length field 88, shape menu 96), Out (the same), Crossfade (length field; `—` with its refusal reason on hover when the clip overlaps nothing, the custom marker when the partners differ, as the inspector strip shows them). Lengths are typed in the main counter's format (ADR 0056 decision 1.5).
   - **LOOP:** the Loop switch rides the section label's row at the right; Start and Length fields, and right of the Start field a compact Format menu (the dense dropdown, 72 wide, reading `bars`, `samples` or `min:sec`) that sets the format of both fields (bars and beats by default; on a following clip it reads `bars` and is unavailable, its reason on hover). The drift (ADR 0056 decision 10.2) shows only while it applies, as a compact readout right of the Length field (`+0.24 smp/cyc` in `readout.display`), its full sentence (`+0.24 samples a cycle against the grid`) in the tooltip and the accessible value.
   - At the default 340, with every section open, the four sections fit without scrolling (6 above, 74, 46, 102 and 74 tall: 302 of the 307 under the header). Below that the column scrolls with the floating scroll bar and a 12 point overflow fade. Each section label is a compact disclosure (the Section bar's chevron and collapse behavior at the 18 point label height, no switch except Loop's) whose collapsed state is kept per machine. ADR 0063's Tempo group joins as a fifth section; the sections collapse to make room, the Tempo section starting collapsed when it would not fit (Decided 8).
5. **The waveform stack,** top to bottom:
   - **Brace strip,** 14 (`arrangement.loopStripHeight`), on `arrangement.ruler`: empty unless the clip loops, then the arrangement's loop brace (solid `loop`, Mono 9 `ink.dark` label `3.1 – 4.1 · 1 bar`). Always reserved, so the layout never jumps when a loop is set.
   - **Bar ruler,** 20, on `arrangement.ruler`: bar numbers in `readout.axis`, beat ticks in `arrangement.grid.beat` where a bar is wider than 64 points, the pre-count zone counted as the arrangement counts it. A click locates (snapped, from 3a); a vertical drag zooms about the pointer (the piano roll's ruler rule).
   - **Cue strip,** 16 (slice 9): the Slices view's Auto flags, present only while the source has cue points and the minimum-height rule of item 6 allows it.
   - **Region strip,** 12, always reserved. From 3a to slice 5 it is a display only: the region as a `signal` band at 22 percent, no edges, no hover, no cursor, no hit target. From slice 5 it gains 2 point `signal` edges that trim and a body that slips (the move cursor), with a readout during the drag.
   - **The well:** `surface.inset`, one lane per channel up to 8 (a 1 px `line.inset` between lanes, a `line.inset` midline per lane, a lane label `L`, `R` or the channel number in Mono 500 10 `text.faint`, 6 in from the lane's top left, under the rule of item 6; a mono source has one lane and no label); above 8 channels one overlaid lane and an `N ch` status tag. Lanes are never overlaid to save height and the well never scrolls vertically.
   - **Source ruler,** 16, on `bg.titlebar` with a 1 px `line` above: the source position in Min:Secs (`readout.axis`), the word `source` in `text.faint` at its left. It is drawn through the mapping: it moves with a slip, runs right to left on a reversed clip and is scaled on a transposed one.
6. **Heights and channels.** The well is the pane height minus 33 (header), 14, 20, 12 and 16, minus 16 more while the cue strip shows: at 340 it is 245 points (367.5 px at 1.5), at 160 it is 65 points (97.5 px). Lanes share the well equally: each lane's allocation is the well height divided by the number of lanes, and the 1 px separator between lanes and each lane's midline are painted inside those allocations, so they take no height of their own (with seven separators added on top, eight lanes at 160 would be 7.25 points, under the minimum). The rules (points; pixels at 1.5 in brackets):
   - **A lane is at least 8 points** [12 px]. Eight channels fit the 65 point minimum well at 8.1 points [12.2 px] a lane, so no pane height at or above 160 needs scrolling or overlay.
   - **Lane labels show only while a lane is at least 22 points** [33 px] tall (the 10 point label, its 6 point inset and 6 points of wave below it). Below that the labels are not drawn; each lane's channel name is in its hover tooltip and in its accessible name (`Channel 3 of 8`). **This amends ADR 0056 decision 2.4**, which has every lane labeled: its first sentence gains "a lane shorter than 22 points draws no label, and its channel name is in the lane's tooltip and accessible name (ADR 0067 decision 4.6)". Everything else in 0056's decision 2.4 stands.
   - **The cue strip shows only while the well keeps at least `max(24, 8 × lanes)` points after it.** At 160 that admits up to 6 channels (49 points left); with 7 or 8 channels at 160 the strip is hidden, the cue points stay snap targets, and the Snap menu carries the line "Cue flags hidden: the pane is too short".
   - **Worked numbers** (points; at 1.5 multiply every figure by 1.5 for pixels; the cue columns assume the source has cue points; the cue threshold is `max(24, 8 × lanes)`: 24, 24, 48 and 64 for 1, 2, 6 and 8 channels):

     | Pane | Channels | Lane without cue strip | Cue strip shown? | Lane with the cue rule | Labels |
     |---:|---:|---:|:---:|---:|:---|
     | 160 | 1 | 65 | yes | 49 | none for mono |
     | 160 | 2 | 32.50 | yes | 24.50 | yes |
     | 160 | 6 | 10.83 | yes | 8.17 | no |
     | 160 | 8 | 8.13 | no | 8.13 | no |
     | 340 | 1 | 245 | yes | 229 | none for mono |
     | 340 | 2 | 122.50 | yes | 114.50 | yes |
     | 340 | 6 | 40.83 | yes | 38.17 | yes |
     | 340 | 8 | 30.63 | yes | 28.63 | yes |

### 5. Layers in the well

Back to front, with no third color: values the user sets are `signal`, the loop is `loop`, the content is grey.

1. **Grid:** the arrangement's grid continued, the same lines at the same positions from the same grid setting (`arrangement.grid.bar`, `.beat`, `.sub`, adaptive density, triplets and meter changes), each lifted on `surface.inset` to the contrast it has on a lane.
2. **Loop band:** the first cycle at `sampler.waveform.loopBandAlpha` (0.1) of `loop`; each later cycle start a 1 point `loop` line at `alpha.loopEdge`.
3. **Source outside the region:** `ink.ghost`, before and after the region, drawn through the mapping as if the region covered the whole file (ADR 0056 decision 2.1), for looped clips too: after a looped clip's end the dim source continues as the unwrapped mapping reads it.
4. **The region:** the wave in `text.muted`, scaled by the clip gain and the fades at each drawn clip sample (decision 2); a looped clip's repeats drawn as they play. At one sample a column or less the wave is a polyline (ADR 0056 decision 2.3).
5. **Region edges:** 1 point `signal` at 60 percent through the well.
6. **Fades:** the curves as 1.5 point `signal` lines across the whole well height from the region's corners, one curve for all lanes, with the arrangement's handles and gestures (required by ADR 0056 decision 2.6).
7. **Gain line:** 1.5 point `signal` across the whole region, from its start to its end, through any fades (overlapping fades included), at the static gain's height on the mixer fader's taper (`fader.taper`: 0 dB at 0.14 of the well from the top; at or above +6 dB it holds the top edge); its value in Mono 500 10 `signal` above its right end, always the true value. A gain envelope, when present, is a 1 point `text.muted` line through hollow 6 point points, with the 10 point `lock` glyph in `text.faint` at its first point and the tooltip "Gain envelope: shown, not editable yet".
8. **Transient ticks** (slice 9): 1 point `text.faint`, 6 tall on beats and 4 off, hanging from the well's top edge.
9. **Range:** `signal` at 12 percent over the well and 18 percent on the rulers, the arrangement's range look once #224 lands.
10. **Playhead:** 1 point `arrangement.cursor` through the rulers and the well.
11. **Status tags** (the Sampler's pattern: top right of the well, Mono 500 10 `text.muted`, 1 px `line.strong`, radius 3), in the order and overflow rule of decision 6.2.
12. **Hit priority** where targets overlap in the well, highest first: a fade handle (6 point radius), a fade curve's bend (5 points either side of the curve, the arrangement's `CURVE_HIT`), the gain line (4 points either side), then a plain drag, which selects a range (from slice 5). In the region strip: an edge (6 points) before the body.
13. **The hatch rule is narrowed.** The design language's hatch list item "beyond a clip's end in an editor" becomes "beyond a MIDI clip's end in the piano roll". In the audio editor the source beyond the region, and the part of a transposed clip cut at its neighbor, is dim, never hatched: it is still editable (a trim brings it back).

### 6. States

1. **Each state on its own:**

| State | What shows |
|---|---|
| No clip | the body reads "Double-click a clip, or select one, to edit it here." in `label.caption` |
| Header pending | only channels and length; the rest of the editor works |
| Analyzing (slice 9) | tag `Analyzing…`; no ticks yet; everything editable |
| Missing file | the well hatched with the Slices view's missing card: `<file> is missing` / `Normalize needs the file to measure it.`; the header shows channels and length; every other control keeps its own state (decision 6.3) |
| Shared with a Sampler | tag `shared with a Sampler`; Reverse, the `Speed · Pitch` fields and Normalize unavailable; the region strip body shows no slip cursor and a drag refuses with the reason in the status line |
| Disk-backed | `· disk` in the header; at the peaks' zoom limit the tag `disk peaks`; Reverse unavailable before slice 6c |
| Frozen track or edit-locked clip | tag `frozen` or `edit-locked`; every editing control unavailable and the handles not drawn as targets (no hover, no cursor, no Tab stop); fields stay in the Tab order, read-only, announcing their value and the reason ("Unfreeze the track to edit this clip"; "The clip is locked for editing"); zoom, scroll, locate and the range drawing still work, the range actions refuse |
| Reversed | Reverse on; wave and source ruler reversed; tag `reversed` |
| Transposed | the clip drawn at its new length; tag `−3 st · 0.84× speed` |
| Cut at the next clip | the cut part dim like the outside source; tag `cut at next clip` (decision 6.4); the edit's status line says the end was cut |
| Looped | brace in the brace strip, band and cycle lines, repeats drawn |
| Muted clip | Mute on; the region wave at 40 percent (`alpha.disabledSection`), edges and fades unchanged; tag `muted`; no moving playhead |
| Inactive track | tag `track inactive`; no moving playhead and no following; editing as the track's state allows |
| Stopped transport | no moving playhead and no following; no tag (the transport bar shows the state) |
| A refused edit | the status line, as an error (Lucide `circle-alert` in `meter.hot`, the engine's words in `text`); no editor-local note row |
| Dragging (trim, slip, fade, bend, gain, loop edge) | a readout on `surface.raised` in the status tag's face, the Slices view's drag tooltip; the field it changes shows its focus edge |
| Keyboard focus on a handle | the chrome focus ring (`chrome.focusRing`, 1.5, offset 2) around the handle |
| Following tempo (ADR 0063 slice 4) | decision 1's unavailable controls; the Loop fields in bars and beats |
| Minimum height | decision 4.6: a 65 point well, lanes at least 8, labels from 22, the cue strip by its rule; the column scrolls |

2. **Tags, when several apply,** in this priority, highest drawn rightmost: `frozen` or `edit-locked`, `shared with a Sampler`, `track inactive`, `muted`, `cut at next clip`, the transposed tag, `reversed`, `Analyzing…`, `disk peaks`, `N ch`. As many as fit in half the well's width are drawn, at most three; the rest fold into one `+n` tag whose tooltip lists them. The well's accessible name lists every tag in priority order (`Waveform, muted, cut at next clip, minus 3 semitones at 0.84 times speed, reversed`).
3. **Unavailable for several reasons.** Each restriction makes its own controls unavailable. When one control is unavailable for more than one reason, its hover and accessible description give the first in this order: frozen, edit-locked, shared with a Sampler, following tempo, disk-backed before slice 6c, missing file (Normalize only). The missing card speaks only for Normalize.
4. **`cut at next clip` is feedback, not inferred.** It shows after a transpose (or a batch) whose result the engine reported as cut by a neighbor (ADR 0056 decision 7.2), and stays until the clip's next edit, until another clip is shown, or until the editor closes. It is view state: nothing is stored, and a clip that merely ends at a neighbor after a trim shows no tag.

### 7. Gestures and their keyboard routes

Every gesture is one command at release and one undo step; Escape during a drag cancels it and writes nothing. Shift during a drag bypasses snapping (ADR 0056 decision 17.1), except the arrangement slip, whose unsnapped form is ADR 0056 decision 3.1's chord (Ctrl+Alt+Shift on Windows, Cmd+Option+Shift on macOS); there ADR 0056 governs.

1. **The table.**

| Action | Pointer | Keyboard |
|---|---|---|
| Open the clip | double-click its body in the arrangement | select it, Ctrl+Alt+K |
| Close the Editor | the Editor tab | Ctrl+Alt+K |
| Leave the editor | click the arrangement | Escape (a second Escape, after a cancel) returns focus to the arrangement |
| Resize the pane | drag the pane's top edge | Alt+Shift+Up and Alt+Shift+Down by 20 points within 160 and the maximum, while the Editor has focus (checked against the shortcut table in 3a; a conflict found there is settled by amendment, not by dropping the route) |
| Zoom | vertical drag on the bar ruler; Ctrl+wheel or a pinch about the pointer | + and − (Editor scope) about the anchor of item 3; Z zooms to the range, or to the clip with no range; X returns |
| Zoom to the clip | the Zoom to Clip button | Z with no range |
| Scroll time | over the waveform stack: wheel, Shift+wheel or a sideways swipe (the stack has no rows, so the plain wheel pans time too); the scroll bar | Page Up and Page Down by one view width (decision 7.3) |
| Scroll the property column | wheel over the column; its scroll bar | moving focus scrolls the focused control into view |
| Locate | click a ruler (snapped; from 3a) | the transport's keys |
| Trim (slice 5) | drag a region strip edge | focus Region start or Region end, arrows by the grid, Alt+arrows by one sample |
| Slip (slice 5) | drag the region strip body; the arrangement's slip chords | focus the Region body, arrows by the grid, Alt+arrows by one sample |
| Fade length | drag the fade handle (shown on hover and focus) | focus Fade-in or Fade-out, Left and Right by the grid, Alt by one sample; or the length field |
| Fade curve | drag the curve's middle vertically (the arrangement's bend, curvature −1 to 1); double-click resets shape and bend | focus Fade-in or Fade-out, Up and Down change the curvature by 0.05, Alt by 0.01, within −1 to 1; Backspace resets shape and bend; the shape menu sets the shape and keeps the curvature (`fades::set_shape`) |
| Clip gain | drag the gain line vertically (decision 7.2); double-click resets to 0 dB | focus the Gain line, Up and Down by 0.5 dB, Alt by 0.1 dB; or the Gain field |
| Loop edges (slice 5) | drag the brace's edges; drag its body to move the loop (on a following clip each edge lands on a whole tick, ADR 0063 decision 1.6) | focus Loop start or Loop end; on a fixed-rate clip arrows move by the grid and Alt+arrows by one sample; on a following clip arrows move by the grid and Alt+arrows by one tick (1/960 of a quarter note; 25 samples at 48 kHz and 120 BPM), never by a sample; or the fields (from 3b) |
| Loop field format (3b) | the Format menu right of Loop Start | focus the Format menu (a Tab stop after Start), Enter, Space or Alt+Down opens it, Up and Down move, Enter picks, Escape closes without a change |
| Fade shape (3b) | the In and Out shape menus | focus the menu (a Tab stop after its length field), Enter, Space or Alt+Down opens its list with the current shape checked, Up and Down move, Enter picks (the curvature is kept), Escape closes without a change; Up and Down on a closed menu change nothing |
| Loop on or off (3b) | the Loop switch | Space on the focused switch |
| Range (slice 5) | plain drag in the well | Shift+arrows from the edit point of item 3 |
| Range actions (slice 5) | the well's context menu: Set Loop, Crop, Fade In, Fade Out, Split at Range, Zoom to Range | Shift+F10 opens the same menu |
| Reverse, Mute | the toggles | focus, Space |
| Transpose, Fine | drag the field vertically; type | focus, Up and Down by one step, type and Enter |
| Rename | double-click the header name | focus the name, Enter, type, Enter |
| Color | click the chip | focus the chip, Enter or Space opens the color menu, arrows choose, Enter picks, Escape closes |
| Collapse a section | click its label | focus the label, Enter or Space toggles, Left collapses, Right expands |
| Snap | the Snap menu (it shows and sets the arrangement's grid; from slice 9 the transient and zero-crossing toggles and the sensitivity) | focus the Snap button, Enter opens it, arrows move, Space or Enter toggles a check, Up and Down change the sensitivity field by 0.05; Ctrl+4 toggles the arrangement's snap without opening it |

2. **The gain drag is relative.** It starts from the stored gain, never from the pointer's position, so a gain of +24 dB stays +24 dB until the pointer moves. While the line is below +6 dB the change follows the fader taper for the pointer's movement; at or above +6 dB, where the line holds the top edge, each point of movement is 0.25 dB. Shift scales the movement to one tenth. The result clamps to −144 (off) and +36 dB, as `clip.gain` does.
3. **Anchors.** Keyboard zoom keeps the playhead's position fixed when the playhead is in view, otherwise the view's center. The edit point for Shift+arrows is the transport position when it lies inside the open clip, otherwise the clip's start; the first Shift+arrow sets the range from there by one grid step (Alt one sample). Page Up and Page Down belong to the waveform stack whenever the editor has focus and no text field is focused; a focused text field keeps them (ADR 0056 decision 16.3's precedence).
4. **The Tab order,** complete (it completes ADR 0056 decision 16.3, which lists the property fields and the handles and also names the region as an arrow target): the header's color chip, clip name, Snap button and Zoom to Clip; then the property column top to bottom, each section's label (its disclosure) before its controls, in row order (Gain; Mute, Reverse; Transpose, Fine; Fade In length, In shape, Fade Out length, Out shape, Crossfade; the Loop switch on the label row; Loop Start, Format, Length); then the handles: Region start, Region end, Region body, Loop start, Loop end, Fade-in, Fade-out, Gain line. A control or handle whose installment has not landed is not a stop; a handle that is not a target in the current state (decision 6) is not a stop; the controls of a collapsed section are not stops (its label stays one); a header control hidden by the narrow-header rule of decision 4.2 is not a stop; an unavailable control is a stop, read-only, announcing its value and reason (decision 6); a control scrolled out of the property column's view is a stop and scrolls into view when focused. Precedence is ADR 0056 decision 16.3's: a focused text field takes its keys first.

### 8. The arrangement while editing

The arrangement keeps its geometry, zoom and scroll; opening the editor never scrolls it. The open clip keeps its selection outline while selected and carries an **open mark** (Decided 5): a 2 point `signal` bar along the inside of its bottom edge, so it reads as open even when the selection moves to several clips (ADR 0056 decision 1.4 leaves the editor on it). Edits made in the editor redraw the clip live; a range set in the editor is drawn on the clip's track in the arrangement as well. The arrangement's own playhead following is its own and is not changed by the editor's.

### 9. Following the playhead (amends ADR 0056 decision 2.5; Decided 2)

While the transport plays, the editor pages to keep the playhead on screen **only while the playhead is inside the open clip's span**, from its start to its end with loop repeats included; outside that span the view stays on the clip. It never follows while a gesture is held, and never for a muted clip, an inactive track or a stopped transport. Entering the span from outside pages to the playhead if the view shows another part of the clip. A double-click on the open clip scrolls it into view at its start with the opening margin and keeps the zoom. This is the piano roll's rule since #785, so the two halves of the Editor tab behave alike. Proven by `playing_elsewhere_leaves_the_audio_editor_on_its_clip`, the audio twin of the piano roll's follow test.

### 10. Undo

As ADR 0056 decision 15: one command and one undo step per gesture at release, per committed field (Enter or focus loss), per toggle, per menu pick; a run of keyboard nudges on one handle merges into one step; a cancelled drag or field writes nothing; a commit of the value already shown writes nothing (the value field rule). Zoom, scroll, the collapsed sections, the Editor height, the `cut at next clip` tag and the open clip are view state: never in the session, never undone. An undo that removes the open clip closes the audio editor (ADR 0056 decision 1.6); any other undo redraws it in place.

### 11. Accessibility

What this record claims, and no more: every control, handle and field it lays out has an accessible name and current value through egui's accessibility output and a matching tooltip (`Gain, minus 3.0 dB`; `Fade in, 120 milliseconds, equal power, bend plus 30 percent`; `Region start, bar 5 beat 1`; `Loop, on, 1 bar`; `Speed and pitch, transpose, minus 3 semitones`; lanes `Channel 3 of 8`; the well with its tags, decision 6.2); every action in decision 7.1's table has the keyboard route listed there, and an action added later is not covered until its row is added; an unavailable control states its reason (decision 6.3); a refusal is in the status line, which the accessibility output carries. Nothing is told by color alone: the open mark is a shape, the loop has its brace and label, refusals carry their glyph and words. The UI evidence of 3a to 3c checks each name, value and route at 1.0 and 1.5.

### 12. Installments

Each lands on its own and passes the gates; a control whose installment has not landed is absent. ADR 0056 slice 2 (the shared waveform well, a pure move, checked in the Sampler's views) comes first.

0. **3a0, the format probe (S, audio-io, no UI).** ADR 0056 decision 2.9's read of the file's own format off the UI thread: `transit_audio_io::probe_metadata` (header only) for WAV, AIFF and FLAC and `probe` for the rest, with the probe result extended to keep the exact declared bit depth and the codec (today's `AudioInfo::sample_format` buckets bit depths and cannot supply them); an unavailable depth is omitted, never inferred; results kept in memory per source. Tested by unit fixtures (a 20-bit FLAC reports 20 bit). No session change.
1. **3a, look (S, the first visible step).** The Editor tab's name; double-click on an audio body and Ctrl+Alt+K open it; follow the selection; the header with the chip, name and the file's own format from 3a0; the waveform on the timeline through the mapping, region bright and the source dim before and after; the brace strip with the loop shown read-only; the region strip as a display; both rulers, with ruler-click locating (moved here from ADR 0056 slice 8; Play Region and Loop Range stay in slice 8); zoom, scroll and Zoom to Clip; channel lanes by decision 4.6; the playhead with decision 9's rule; the empty, pending, missing, frozen and edit-locked, muted and inactive states; the pane-resize keys; focus return; the open mark. No property column and no editing control. User test: open clips of several files and rates, read the header, play from elsewhere in the song.
2. **3b, the property column (M).** CLIP (Gain, Mute), FADES (lengths, shapes, Crossfade), LOOP's switch and fields (moved here from ADR 0056 slice 5; the brace's drag stays in slice 5), the section disclosures, name and color in the header; the keyboard of decision 7 for these; help entries. Opens ADR 0056 slice 4's parity check and lets ADR 0063 slice 4 add its group.
3. **3c, on the wave (S).** Fade handles with length and bend by pointer and keyboard, the gain line drag (moved here from ADR 0056 slice 10, Decided 3), focus rings, the drag readouts.
4. Then ADR 0056's other slices, their scope unchanged except the moves above. **Every edge that named the unsplit slice 3 is replaced** as follows (the edges that did not name it stand as ADR 0056 records them: 6a and 7a after 1; 6c after 6a and 7a):
   - **3a0** after nothing (audio-io only); **3a** after 2 and 3a0; **3b** after 3a; **3c** after 3b.
   - **4** (inspector retired): after 3b, where ADR 0056 had 3, and the maintainer's parity confirmation of 3b.
   - **5** (region strip editing, slip, loop brace editing, range): after 1 and 3c, where ADR 0056 had 1 and 3.
   - **6b** (Reverse toggle): after 6a and 3b, where ADR 0056 had 6a and 3.
   - **7b** (`Speed · Pitch` fields): after 7a and 3b, where ADR 0056 had 7a and 3.
   - **8** (Play Region, Loop Range; ruler locating moved to 3a): after 3a, where ADR 0056 had 3; Loop Range still after 5.
   - **9** (transients, cues, snap toggles): after 3a, where ADR 0056 had 3; its snapping applies to whichever handles have landed.
   - **10** (Normalize; the gain line drag moved to 3c): after 1 and 3b, where ADR 0056 had 1 and 3.
   - **ADR 0063 slice 4** (the Tempo group), whose dependency names "ADR 0056 slice 3 (the editor shell)": read as 3b, where the property column it joins arrives.
   **Minimum cut for v0.8.0:** 2, 3a0, 3a, 3b, 3c, 5, 6a, 6b, 7a, 7b and 8.

### 13. Delegated design details

Settled here by delegation; the maintainer may overturn any of them:

1. **This is a companion record,** not an amendment section inside ADR 0056 (already 600 lines).
2. **The brace strip and the region strip are always reserved,** so the stack never shifts when a loop is set or slice 5 lands.
3. **The drift is a compact readout** with its sentence in the tooltip, not a caption row (which would force scrolling at 340).
4. **The Loop switch sits in its section label row,** so the column fits 340.
5. **No close or maximize button** in the header.
6. **A muted clip's region draws at 40 percent with a tag,** not in `ink.ghost`, which would collide with the dim outside source.
7. **Reverse on a disk-backed source is unavailable with its reason** before slice 6c, not enabled-and-refused.
8. **One fade curve across all lanes** (ADR 0056 decision 2.6 requires the arrangement's handles and gestures; the single curve is the only addition).
9. **The following loop's fields take bars and beats only.**
10. **The plain wheel pans time over the waveform stack** (it has no rows); the hit priority, lane minimums, label threshold, cue strip rule, tag order, anchors and the relative gain drag of decisions 4.6, 5.12, 6.2, 7.2 and 7.3.

A `clipEditor` token block joins `tokens.json` in the landing that builds each part: `{ "propertyColumnWidth": 272, "rowPitch": 28, "sectionPitch": 18, "braceStripHeight": 14, "barRulerHeight": 20, "cueStripHeight": 16, "regionStripHeight": 12, "sourceRulerHeight": 16, "laneMinHeight": 8, "laneLabelMinHeight": 22, "regionEdgeAlpha": 0.6, "regionStripAlpha": 0.22, "rangeWellAlpha": 0.12, "rangeRulerAlpha": 0.18, "openMarkHeight": 2, "beatTickMinBarWidth": 64, "gainDragDbPerPointAboveTaper": 0.25, "fadeBendKeyStep": 0.05, "paneResizeKeyStep": 20 }`. The design language documents, each with the landing that builds it: the Editor tab bar and clip header and the open mark (3a); the waveform well with its per-use values (slice 2); the dual ruler with the brace, cue and region strips (3a); the editor property column and the compact disclosure (3b); fade handles, the gain line on a wave and the drag readout (3c); the region strip's editing look (5); transient ticks and cue flags in the editor (9); the hatch wording of decision 5.13.

## Decided (maintainer, 2026-12-10)

The maintainer reviewed the revised mockup and the decisions below and approved the design ("Step seq and audio editor designs approved"), each decision at the draft's default:

1. **One pane height.** The audio editor and the piano roll share one Editor height (decision 4.1).
2. **Following.** While playing, the editor scrolls along only when the playhead is inside the clip being edited, the piano roll's behavior since #785 (decision 9).
3. **Early gain dragging.** The gain line on the waveform can be dragged from 3c; it does not wait for the Normalize slice (decisions 7.2 and 12).
4. **Gain line height.** The gain line sits where a mixer fader would put that gain; at or above +6 dB it stays at the top with the real value printed (decision 5.7).
5. **Open mark.** The clip being edited shows a 2 point `signal` bar along its bottom in the arrangement (decision 8).
6. **Installments.** ADR 0056's slice 3 ships as the format-probe step 3a0 and three small steps, 3a (look), 3b (property column) and 3c (handles on the wave) (decision 12).
7. **Z with nothing selected** zooms to the whole clip (decision 7.1).
8. **Tempo section.** When ADR 0063's Tempo group arrives, the sections collapse to make room, Tempo starting collapsed when it would not fit; the column does not widen (decision 4.4).
9. **The macOS unsnapped copy** stays Cmd+Shift drag, as ADR 0056 decision 3.1 records. The check on a Mac is still owed before slice 5 is briefed; a failed check reopens this point only.
10. **The dim source past a looped clip's end stays** (ADR 0056 decision 2.1, as decision 5.3 draws it). The proposed amendment to draw nothing there is declined.

## Consequences

- The UI slices of ADR 0056 can be briefed: each has its layout, states, combinations and keyboard routes here.
- The first visible step is small and read-only, so the timeline axis, the header's format string and the follow rule reach a user before any editing control.
- The piano roll and the audio editor share one follow rule and one height.
- The hatch wording narrows; nothing else in the design language changes meaning.
- Scheduling moves: the format probe becomes its own step; ruler locating moves from slice 8 to 3a; the loop switch and fields from slice 5 to 3b; the gain line drag from slice 10 to 3c.

## Alternatives rejected

- **A file-time sample view:** ADR 0056 rejected it; trims must be seen against bars.
- **A Notice for the shared-with-a-Sampler state:** a Notice offers a way back; this offers none, so a status tag.
- **An editor-local note row for refusals:** a second carrier beside the status line; it overlapped fields in the first hand-off.
- **Overlaying lanes or scrolling the well at small heights:** ADR 0056 decision 2.4 keeps one lane per channel up to 8, and the 8 point minimum lets eight lanes fit the minimum pane.
- **Hatching a transposed clip's cut end:** the hatch means "can't take input", and a trim restores that material.
- **A separate header for audio and MIDI:** the MIDI half stays today's piano roll header so nothing regresses.
- **Inferring `cut at next clip` from the geometry:** a clip trimmed to end at a neighbor would show it falsely; ADR 0056 keeps no memory of an uncut length.

## Revision 2 (after judging round 1, 2026-12-10)

- **Evaluation order:** decision 2 restated as `render_clip` and ADR 0058 decision 13 have it (the channel fold, then the clip gain on the folded sample); the earlier text put the gain before the fold, which this record never meant to change. Following clips' reads, Smooth's cached read included, added; the loop's behavior under a slip scoped to fixed-rate and following clips.
- **Source beyond a looped clip:** drawn dim as ADR 0056 decision 2.1 says; drawing nothing there is now an open question, a proposed amendment, with 0056's rule as the default.
- **Minimum height:** lanes at least 8 points, labels from 22, the cue strip's condition, with figures at 1.0 and 1.5 (decision 4.6).
- **Keyboard:** a keyboard route for fade curvature, the color menu, the section disclosures, pane resizing and the Snap menu; the complete Tab order; the accessibility claim limited to what the record lays out.
- **Rules added:** the region strip before slice 5; no property column in 3a; the narrow-header order; the gain line through fades and the hit priority; the relative gain drag and Shift's scale; wheel and Page Up/Down; the zoom anchor and the edit point; Shift and ADR 0056's slip chords; `cut at next clip` as feedback; tag priority and overflow; frozen and edit-locked; inactive versus stopped; combined restrictions; the format probe as step 3a0; the scheduling moves.
- **Choices:** split into Decisions for the maintainer and Delegated design details; the arrangement's fade handles noted as required by ADR 0056 decision 2.6.

## Revision 3 (maintainer approval, 2026-12-10)

- The ten Decisions for the maintainer are decided at their defaults and stated under Decided (maintainer, 2026-12-10); the open question (drawing nothing past a looped clip's end) is closed by Decided 10, keeping ADR 0056 decision 2.1. Wording that left these pending is replaced throughout. The status stays proposed until the next judging round passes.
- The approved mockup joins `docs/design/language/mockups` with the first build slice (3a), as the repository's convention for approved mockups is (#778), not with this record.

## Revision 4 (after judging round 2, 2026-12-10)

- Following-loop keyboard nudges by one tick (Alt+arrows), never by a sample; fixed-rate loops keep one sample (decision 7.1).
- The amendment to ADR 0056 decision 2.4 written out: short lanes may hide their labels (decision 4.6).
- Lane separators and midlines painted inside the lane allocations, taking no height; the worked numbers for 160 and 340 points and 1, 2, 6 and 8 channels (decision 4.6).
- Keyboard: the Loop Format menu and the fade shape menus get Tab stops and opening and selection keys; collapsed sections' controls and hidden header controls leave the Tab order (decisions 4.4, 7.1, 7.4).
- Installments: every edge that named the unsplit slice 3 replaced explicitly, ADR 0063 slice 4 included (decision 12).

## Amendment 2026-12-28: a looped clip stays on its editable cycle (#966)

- **Status:** proposed 2026-12-28; revised three times, last on 2026-12-29, after three independent judging rounds. The text above stays in force until this is accepted; each text below then replaces the one it names.
- **Changes:** decisions 9, 5.10 and 7.3, Decided 2 and Decided 7, and the Consequences line on the shared follow rule; [ADR 0056](0056-audio-clip-editor.md) decision 2.3 (the audio editor opens on a clip's editable span, and the zoom range) and decision 2.5 (while following is eligible, the audio editor follows the position in the editable span and marks the transport position separately during a repeat). One limit of MIDI Quantize is written down with them. **Decided 7 is the maintainer's decision of 2026-12-10** ("Z with nothing selected zooms to the whole clip"), so replacing it needs the maintainer's word.
- **Not changed:** the clip, its loop, playback and render; the arrangement's playhead and following; ADR 0056 decision 2.5's rule that a muted clip, an inactive track or a stopped transport draws no moving playhead.

**Decision 9**, replace the whole paragraph with:

> **The editable span** of a clip with repeats (a valid loop that ends before the clip does) is its editable cycle: from the clip's start, or the loop's start when a split or a start trim left that earlier, to the loop's end. It holds any lead-in before the loop, and a partial last repeat does not shorten it. The editable span of any other clip is the whole clip.
>
> **The primary playhead.** The audio editor draws a moving playhead while the transport plays, the clip is unmuted and its track is active. Otherwise it draws the standing edit cursor, unfolded, when in view, and no second playhead. For a moving playhead, use the heard transport position. Inside the clip's half-open arrangement span, the primary position is the clip start plus the content position given by ADR 0019's loop mapping. Outside that span it is the heard transport position itself. Draw the primary line when its position is in view. In a repeat, also draw a dimmer line at the heard transport position when that position is in view and differs from the primary position. Folding identifies the source content being played. Fades, gain envelopes and automation retain their arrangement-time positions.
>
> **Following.** While following is enabled, the transport is playing inside the eligible follow span and no editor gesture is held, page horizontally without changing zoom when the primary position is before the view's left edge or beyond 97 percent of its width. Place the primary position 5 percent of a view width from the left. In a clip with repeats, if the cycle end is already in view, keep the view until the primary position falls before its left edge. Limit the new left edge to at most the greater of the editable span's start and its end minus one view width. A view wider than the cycle may show repeats. Automatic following never targets a repeat's transport position. Entering the span, locating within it and wrapping a cycle all use this rule.
>
> For audio, the eligible follow span is the open clip's half-open arrangement span when the clip is unmuted and its track active, and is empty otherwise. For MIDI, use the span defined below, including when only one clip is open. Unmuted on an active track is all that eligibility asks: whether notes play or a level is heard does not matter. Test membership using the heard transport position. Apply the cycle-end hold and left-edge cap only while following an eligible foreground cycle inside its arrangement span. Otherwise use ordinary paging without that cap.
>
> **Moving the view by hand.** A horizontal scroll by hand while the transport plays suspends following, wherever the primary position then is. During playback, evaluate a horizontal zoom against the resulting view using the same left-edge, 97-percent and cycle-end tests as automatic paging. Suspend following if that calculation would request a page, disregarding follow-span membership and the gesture guard. When no moving playhead is drawn, use the heard position mapped as it would be if the foreground clip were eligible. When only another open clip is eligible, use the unfolded position the roll then shows. This calculation does not change the keyboard zoom anchor defined by decision 7.3. A horizontal scroll takes precedence over a zoom in the same frame. Pitch-axis scrolling and zooming never suspend following. Each editor keeps this state for itself, and it is never saved.
>
> **Thresholds.** A view changes in time with any change of its horizontal zoom, or when its left edge moves by more than 0.01 logical points. Wheel travel of at most 0.1 points on an axis in one frame does nothing on that axis, and neither does a zoom factor within 0.0001 of 1. The wheel rests in a frame with no more than that on both axes and in the zoom, and with neither Alt nor Command+Shift (Ctrl+Shift on Windows and Linux) held, which make the wheel zoom the pitches. The scroll distance, at which sideways movement makes a gesture a horizontal scroll, is 6 points.
>
> **What counts.** Judge wheel and pinch input from each frame's combined deltas, except for the sideways wheel travel that the piano roll adds up below. Test each zoom key and X for a change of the view in time. Page Up and Page Down in the audio editor always move the view, by its width, and count as horizontal scrolls. Judge a ruler zoom by comparing the views at press and release. Decide suspension once per frame, for a zoom against the resulting view. A view unchanged in time suspends nothing, unless a ruler drag has already counted as a horizontal scroll. So a scroll toward earlier time at the left end of what the roll shows, a zoom already at its limit and a ruler zoom released where it was pressed suspend nothing.
>
> **The wheel in the piano roll.** A frame of wheel travel that changes the view in time counts at once as a horizontal scroll if it goes at least as far sideways as up or down. The signed sideways travel of the wheel frames that change the view in time also adds up, and counts as a horizontal scroll once the sum reaches the scroll distance to either side. Reset the sum when following resumes, or when the wheel rests while the pointer is over the roll, its bar ruler included.
>
> **The bar ruler.** On either editor's bar ruler, measure horizontal displacement in logical points from the original press. Once its absolute value has reached the scroll distance and the drag has changed the view in time, classify the gesture as a horizontal scroll, even if it subsequently returns. Otherwise classify it as a horizontal zoom at release and apply the zoom suspension rule to the resulting view. No paging occurs while the gesture is held. A click remains a locate wherever the ruler assigns locating.
>
> **Following again.** Following resumes in both editors on an effective transition into playback or an accepted transport locate. Apply [ADR 0043](0043-hardware-sync-transport-and-clock.md)'s transport disposition before deciding whether a received clock message resumes following. A Start or Continue received while already playing has no effect. An accepted Song Position locate while playing resumes following. Ignored, refused and duplicate messages do not. Ordinary clock advancement, transport cycle wraps and clip repetitions do not resume following, nor do unmuting a clip and scrolling back to the playhead. Opening or revealing a clip resumes following in its editor, and Zoom to Clip in the audio editor. X, back from Zoom to Clip, restores the view only and is judged as a zoom.
>
> Outside the eligible follow span, while stopped, or while the audio clip is muted or its track inactive, playback changes neither scroll nor zoom.
>
> **Fitting.** Opening a different audio clip and Zoom to Clip fit its editable span with a margin of 10 percent of that span on each side, subject to the zoom limits. Revealing the same clip, including by double-clicking it again or reopening it while its view is retained, keeps the zoom and scrolls to the start of the editable span with the opening margin on the left. Cap that left margin at 10 percent of the current view width, so the clip is never left off screen at a close zoom. This holds for a clip with or without repeats.
>
> **The piano roll.** Opening or revealing MIDI clips keeps horizontal zoom and places the earlier of the earliest open clip's start and the foreground clip's editable-span start at the left edge, without a margin. The piano roll has no Zoom to Clip command.
>
> The foreground clip determines the editable cycle and the folded and unfolded playhead positions. Derive the cycle and its phase from ADR 0019's playback frame, including its empty-first-pass and sample-frame exceptions, and display the resulting positions in ticks. A MIDI playback frame with an empty first pass remains a loop. Its editable cycle may lie wholly before the clip's arrangement start. Playback can begin in a repetition at the clip's first sample. Permit the piano roll to scroll to the earlier of the session start and the foreground editable-cycle start. Derive phase and repeat positions from the playback frame, including sample-frame fallback, before converting them for display. Sessions saved by earlier builds hold such loops: a split on a bar line could leave one. Only a foreground clip with repeats folds the playhead, and only inside its arrangement span.
>
> With several clips open, the follow span is the half-open interval from the earliest eligible open clip's start to the latest eligible end, including intervening gaps. Count the foreground clip to its arrangement end and each other clip to the earlier of its first-pass end and arrangement end. A clip behind the foreground with an empty first pass counts up to its own start, never backwards from it. A clip is eligible when unmuted on an active track. An ineligible foreground clip supplies no folded playhead. Where another open clip is eligible, follow the unfolded transport position. With no eligible clip, draw no moving playhead and do not follow. The gesture and manual-navigation rules above apply to both editors.
>
> Selecting a note or clip bar within the piano roll may change the foreground while preserving the arrangement-time viewport and its suspension state. Selecting a different open clip in the arrangement resumes following in the roll and preserves the group. If only that clip's repetitions lie in view, return to its editable cycle. Selecting the existing foreground alone does not resume following. Explicit opening or revealing, including double-clicking the open clip, uses the opening rule and resumes following in that editor.

**Quantize in a looped MIDI clip** (#991). Quantize and its preview respect the earliest editable tick, including negative ticks retained by a split or trim. For a note starting before the repeating cycle's exclusive end, quantization does not move its onset to or beyond that end: it stops at the cycle's last playable tick. It is not wrapped to the start, which would change its place in the music. A note already stored outside these limits is not brought back by them. A note moved by hand may be put on the cycle's end or past it, where it does not play.

**Known limits.** In the piano roll, separate small sideways drifts during mainly vertical scrolling can move the view without suspending following. Within one uninterrupted scroll, opposite sideways movements cancel until the signed total reaches the scroll distance in either direction. Quantize at the start of the cycle of a loop with a lead-in can still change how many times a note is heard, as a drag does; and Quantize onto the end of a clip with no loop still silences the note.

**Precedent for moving the view by hand.** Ableton Live 12 documents that horizontal scrolling in the Arrangement View pauses Follow ([manual](https://www.ableton.com/en/live-manual/12/arrangement-view/)). Logic Pro documents that Catch can be turned on again by starting playback and by moving the playhead ([Catch settings](https://support.apple.com/en-mide/guide/logicpro/lgcp237ca5ad/mac)); its exact rule for suspending Catch on a scroll by hand is not established. Transit's gesture thresholds and resume events are its own decisions.

**Decision 5.10**, replace with:

> **Playhead:** the primary playhead of decision 9 is a 1 point `arrangement.cursor` line through the rulers and the well. The second playhead is the same line at 40 percent (`alpha.disabledSection`), drawn only where it differs from the primary one.

**Decision 7.3**, replace the first sentence with:

> Keyboard zoom keeps the primary playhead, or the standing edit cursor when no moving playhead is drawn, at its current horizontal screen position. Use the moving primary position when the transport plays and the clip is unmuted on an active track, even when its line is outside the viewport. Otherwise use the standing cursor. If the chosen position is outside the viewport, use the center. The second playhead is never the anchor.

**Decided 2**, replace with:

> **Following.** While playback is eligible for following under decision 9 and following is not suspended, the editor follows the primary position in the editable span. While an eligible foreground loop is playing, automatic paging targets its editable position. The piano roll otherwise follows the eligible composite span under decision 9 (#966).

**Decided 7**, replace with:

> **Z with no time range selected** fits a clip with repeats to its editable cycle and any other clip whole (decisions 7.1 and 9, #966).

**Consequences**, replace "The piano roll and the audio editor share one follow rule and one height." with:

> The piano roll and the audio editor share the Editor height, the primary-position paging algorithm and the manual-navigation suspension rule. Their opening behavior and the piano roll's multi-clip follow span are specified in decision 9.

**ADR 0056 decision 2.3**, replace "The view opens with the region fitted and 10 percent margin each side." with:

> Opening a different audio clip fits its editable span with 10 percent of that span on either side, subject to the zoom limits. Revealing a retained view follows ADR 0067 decision 9.

In the same decision, replace "Zoom runs from the whole source in the width to 8 physical pixels per sample" with the text below; the rest of that sentence, on the polyline, stays:

> The widest zoom accommodates the greater of the whole source, the whole arrangement region with its opening margins, and the editable span with its opening margins. The finest zoom is 8 physical pixels per sample, subject to the disk-backed source limit of decision 14.

**Evidence.** The tests run the editors' real frames and input on a simulated transport, or the Player with no device where a clock or an applied start is the subject. Files are under `crates/ui-studio/src` unless a crate is named.

| What | Tests |
|---|---|
| A one-bar loop stays in view through every repeat | `a_one_bar_loop_keeps_its_bar_in_view_through_every_repeat` |
| Trimmed and split loops at bar 1 | `a_trimmed_loop_at_bar_one_plays_in_view`, `the_right_half_of_a_split_loop_moved_to_bar_one_plays_in_view` |
| Paging, and where a zoom suspends: 97 percent, past it, the cycle's end in view | `follow.rs`, `a_playhead_leaves_the_view_past_97_percent_unless_the_cycle_ends_in_it` among them |
| The left margin of a revealed audio clip | `a_long_unlooped_clip_comes_back_into_view_at_a_close_zoom` |
| Muted and inactive MIDI clips, alone and in front of clips that are eligible | `a_muted_clip_or_an_inactive_track_shows_no_moving_playhead_and_is_not_followed`, `the_open_clips_that_sound_are_followed_when_the_foreground_does_not`, `a_zoom_over_a_silent_foreground_is_judged_where_the_other_clip_plays` |
| Playback outside the open audio clip | `playing_elsewhere_leaves_the_audio_editor_on_its_clip` |
| A scroll by hand, in both editors | `a_sideways_scroll_while_playing_stops_following`, `a_scroll_while_playing_stops_the_audio_editor_following` |
| A zoom by hand, in both editors | `a_zoom_stops_following_only_when_the_playhead_leaves_the_view`, `a_zoom_stops_the_audio_editor_following_only_when_the_playhead_leaves_the_view` |
| Gestures that move nothing | `a_scroll_held_at_the_left_end_does_not_stop_following`, `a_little_sideways_drift_of_a_pitch_scroll_does_not_stop_following`, `a_zoom_at_its_limit_does_not_stop_following`, `a_zoom_at_its_limit_does_not_stop_the_audio_editor_following`, `a_ruler_zoom_there_and_back_does_not_stop_following`, `a_bar_ruler_zoom_there_and_back_does_not_stop_following` |
| Which wheel steps count: short and straight sideways, drift after a rest, drift there and back | `a_short_scroll_straight_sideways_stops_following`, `the_drift_of_a_pitch_scroll_starts_again_after_the_wheel_rests`, `the_drift_of_a_pitch_scroll_there_and_back_cancels` |
| A zoom that keeps the left edge | `a_zoom_that_keeps_the_left_edge_stops_following` |
| The ruler: 5.99 and 6 points to both sides, there and back, and the zoom judged at release | `a_ruler_drag_is_a_scroll_from_six_points_sideways`, `a_ruler_zoom_is_judged_when_it_is_let_go`, `a_bar_ruler_drag_is_a_scroll_from_six_points_sideways` |
| Following again | `a_start_a_locate_and_opening_a_clip_start_following_again`, `a_start_a_locate_opening_and_zoom_to_clip_start_the_audio_editor_following_again`, `a_start_and_a_locate_of_the_player_let_the_editors_follow_again` |
| A followed clock: Continue, Song Position while playing, Start from stopped, and Start and Continue while playing | `the_followed_clocks_continue_and_song_position_let_the_editors_follow_again`, `the_followed_clocks_start_lets_the_editors_follow_again_only_from_stopped` |
| A clip brought to the front in the roll and in the arrangement | `a_clip_brought_to_the_front_in_the_roll_keeps_the_view_moved_by_hand`, `another_clip_brought_to_the_front_is_followed_again` |
| Each editor for itself, and X | `the_editors_stop_following_apart`, `going_back_from_zoom_to_clip_brings_back_only_the_view`, `going_back_to_the_view_as_it_is_does_not_stop_following` |
| Keyboard zoom about the standing cursor, and the center | `the_keyboard_zoom_keeps_the_standing_cursor_when_no_playhead_moves` |
| Loops with no first pass, in front and behind | `a_loop_with_no_first_pass_is_shown_as_playback_repeats_it`, `a_loop_with_no_first_pass_behind_the_front_clip_is_followed_up_to_its_start` |
| Cycles that repeat by samples | `a_cycle_off_the_tick_grid_is_drawn_where_playback_repeats_it` |
| The playback frame against the note-ons playback sends | `loop_content_tests.rs` in `transit-mix` |
| Quantize's limits, in the edit and in the preview | `quantize_never_moves_a_note_before_the_cycle`, `quantize_never_moves_a_note_onto_the_end_of_the_cycle` in `transit-engine`; `the_quantize_preview_stops_at_the_cycle_as_the_edit_does`, `the_quantize_preview_stops_before_the_end_of_the_cycle_as_the_edit_does` |

## Related

[ADR 0019](0019-clip-internal-loops.md) (clip loops), [ADR 0045](0045-design-language-in-code.md) (the design language in code), [ADR 0056](0056-audio-clip-editor.md) (the audio clip editor), [ADR 0058](0058-one-gain-path-for-the-mixer.md) (clip gain per sample, G3), [ADR 0063](0063-clip-tempo-and-follow-tempo.md) (clip tempo and Follow Tempo). Issues #515, #516, #517, #224, #785.
