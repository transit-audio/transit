<!--
transit-index
title: Step sequencer clips: a MIDI clip holds either notes or a step pattern (rows keyed by pitch, per-step velocity, chance, repeat, nudge and length, per-row length, rate, mute and solo); the engine expands the pattern to ordinary notes off the audio thread with one pure function, chance is drawn per loop pass from a seed stored with the clip, conversion each way is one undo step that never drops a note, and the clip editor's Step Sequencer view is laid out on the arrangement grid
-->
# ADR 0070: Step sequencer clips

- **Status:** accepted 2026-12-10 (issue #443); surface design and its six decisions (listed at the end) approved by the maintainer 2026-12-10; judged settled 2026-12-10; the maintainer answered the four open questions on 2026-12-10 (their defaults, for the first implementation; section "Decided (maintainer, 2026-12-10): the open questions"); not built yet. Revision 2 (2026-12-10) answers judging round 1. It adds compatibility markers, the retained-values rule, a rule for every command that writes notes, a complete steps-to-notes count, and safe installments. Revision 3 (2026-12-10) answers judging round 2. It withdraws the loop-edge wrap: a hit nudged outside the clip does not play and is shown as such. It counts that case at conversion, and adds an explicit history policy for undo, redo and squash (2.7). Revision 4 (2026-12-10) answers judging round 3. It makes span changes and tempo gestures re-expand inside the command, and gives the guard a per-clip rule that accepts them (2.5). It adds the collision cause and an enumeration that makes the conversion count exact by construction (4.3). Revision 5 (2026-12-10) records the maintainer's answers and the requirement that the sequencer not be coupled to the Sampler: row names come from one key query, and only that query names the Sampler (1.3).
- **Date:** 2026-12-10
- **Amends:** nothing in another record. It adds two fields to `transit_midi::Note` and two fields to `ClipContent::Midi`, `steps` and `chance_seed` (section 1). Both are skipped in the file at their defaults. A session that uses neither steps nor chance saves byte-identically to today. It adds two compatibility markers under ADR 0023 (section 1.2). It renames the piano roll's Step button (section 7).
- **Implementation:** not started. The installments are in section 10 and will be kept as a checklist in #443.
- **Mockup:** [`docs/design/step-sequencer-mockup.html`](../design/step-sequencer-mockup.html). Where the mockup and this text differ, this text wins.
- **Reopen when:**
  - a user needs to split, start-trim, join or comp-cut a step clip without converting it first (section 5.9);
  - a capture shows that seeded chance gives audibly patterned results;
  - the expansion cap (section 2.6) is reached by a real session;
  - per-row direction or swing is asked for.

## Why a new record

The repository was searched before writing: `docs/adr` on `main` 5a6a13af, and every `docs/adr-*` and `adr/*` branch. No record covers the step sequencer, a clip "format", or chance. The related records are:

- **ADR 0019, clip internal loops.** It defines the loop that every row restarts with.
- **ADR 0039, takes and comping.** It governs MIDI overdub and take placement.
- **ADR 0041, Sampler: one instrument, three views.** Its pads and slices name the rows on a Sampler kit track, through the key query of 1.3.
- **ADR 0051, one note namer.** It supplies the pitch row names.
- **ADR 0052, pre-count zone.** Its decision 17 is the hidden left edge of an unlooped MIDI clip.
- **ADRs 0057 and 0064, MIDI effects.** These are downstream of the clip, and this record does not change them.

The step format is session content, so it needs a record (issue #443: "Needs a decision record first").

## Context

These facts were read at `main` 5a6a13af. Paths are under `crates/`.

- **Clip content.** A MIDI clip's content is `ClipContent::Midi { sequence: Sequence }` (`model/src/clip.rs:86-99`). The enum is serialized with serde's default external tagging (`{"Midi": {...}}`).
  - `Sequence` holds `notes: Vec<Note>` and `ctrls: Vec<CtrlEvent>` (`midi/src/sequence.rs:53-58`).
  - `Note` holds `pitch`, `velocity` (1..=127), `release_velocity`, `channel`, `start` and `length`. `start` and `length` are in ticks from the clip start, and `length > 0` (`:5-18`).
  - There are 960 ticks per quarter (`time/src/tempo.rs:6`).
- **Clip timing.** `Clip.length`, `Clip.start` and `Clip.looping` are in samples (`model/src/clip.rs:150-200`).
  - A looped clip plays `0..end` once, then cycles `start..end` until its length runs out (ADR 0019, `ClipLoop` doc at `:101-108`).
  - `scale_mode` is a per-clip editing aid "that does not change the performed MIDI stream" (`:159-160`).
- **Playback reads notes on the audio thread.** It reads `sequence.notes` straight from the published session (`mix/src/midi.rs`: `notes_across`, and the block walker from `:384`). Loop cycles come from `note_spans` (`:284-320`).
  - The first play is emitted directly. Repeat cycles are numbered `k >= 1` ("1 is the first repeat", `cycle_at`, `:751-755`).
  - The walker allocates nothing and takes no lock.
- **Copy-on-write session.** The engine owns the session behind an `Arc`, copy-on-write (`engine/src/lib.rs:5`). The audio side adopts whole published sessions (plans), never partial edits.
- **MIDI overdub.** It merges into the one MIDI clip covering the recorded range. With several clips in the way, it duplicates the playlist (`engine/src/midi_take.rs:8-15`).
- **Piano roll layout** (`ui-studio/src/keys.rs:56-68`, `keys/view.rs`):
  - keyboard column `KEY_W` 52, header band `HEADER_BAND_H` 33 (controls 24, centered), ruler `RULER_H` 20, velocity lane `VEL_H` 52, minimum pane `MIN_H` 160;
  - tabs `Piano Roll · Mixer · Devices` (`switcher`, `keys/view.rs:275-300`);
  - a `Step` button for MIDI-keyboard step entry (`keys/view.rs:440-517`), with its own shortcut scope `Scope::Step` (`shortcuts.rs:25-26`).
- **Fold to scale.** Folding hides empty rows, never rows that hold notes (`keys/scale.rs:150-152`).
- **Shortcuts are scoped** (`shortcuts.rs:18-45`). A new scope can reuse keys bound elsewhere.
- **Design tokens.** A test mirrors `docs/design/language/tokens.json` in `ui-studio/src/tokens.rs`, in both directions (ADR 0045). A token can therefore land only together with its code.

## Decision

### 1. The model

**1.1 Types.** These are new types in `transit-midi` (`midi/src/steps.rs`). They are pure data with no session dependency, so another host can use them.

```rust
pub struct StepPattern {
    pub steps: u16,          // clip step count, 1..=128, default 16
    pub rate: StepRate,      // clip rate, default S16
    pub rows: Vec<StepRow>,  // sorted by pitch ascending, unique pitch
}
pub struct StepRow {
    pub pitch: u8,                 // the row's key: 0..=127
    pub length: Option<u16>,       // None follows StepPattern::steps; else 1..=128
    pub rate: Option<StepRate>,    // None follows StepPattern::rate
    pub mute: bool,                // default false
    pub solo: bool,                // default false
    pub cells: Vec<StepCell>,      // index = step index; len <= 128; missing = default cell
}
pub struct StepCell {
    pub on: bool,        // default false
    pub velocity: u8,    // 1..=127, default 100
    pub chance: u8,      // 1..=100 percent, default 100
    pub repeat: u8,      // 1..=8, default 1
    pub nudge: i16,      // -3840..=3840 in 1/3840 of a step (±100 %), default 0
    pub length: u32,     // 1..=128*3840 in 1/3840 of a step, default 3840 (1.00 step)
}
pub enum StepRate { S32, S16, S8, S4, S2, S1, T16, T8, T4, T2 }
// ticks: S32 120, S16 240, S8 480, S4 960, S2 1920, S1 3840, T16 160, T8 320, T4 640, T2 1280
```

- Rates are note values, not fractions of a bar. In 3/4, a 16-step row at `S16` lasts 4/3 bars. The row is drawn against the bar grid like everything else (section 6.3).
- **Nudge and length** are stored in units of 1/3840 of a step.
  - Every offered rate's tick length divides 3840. A whole number of ticks therefore converts to units and back to the same ticks at every rate, triplets included, which is what notes-to-steps produces (4.1).
  - The reverse is not exact: an arbitrary unit value need not be a whole number of ticks (at 1/16, one unit is 1/16 of a tick). The expansion rounds such values to ticks half away from zero (2.3), and that rounding is the defined behavior.
  - The surface produces whole-percent nudges and lengths in hundredths of a step (6.14), which are not always whole ticks; they play as rounded by 2.3.
  - Changing a row's rate keeps the stored units, so nudge and length stay the same share of a step and their ticks rescale.
- **Display:**
  - nudge prints as a signed integer percent of a step (`+8%`, `−12%`, `0%`), rounded half away from zero;
  - length prints as steps with two decimals (`1.00`);
  - typing takes these same units.
- **Step clip.** `ClipContent::Midi` gains `steps: Option<StepPattern>` and `chance_seed: u32`.
  - A clip whose `steps` is `Some` is a step clip.
  - A clip whose `steps` is `None` is a note clip, exactly as today.
  - `chance_seed` belongs to the content, not to the pattern, so a note clip made from a step clip keeps it (section 4.3).
- **Notes gain two fields.**
  - `chance: u8` (1..=100, default 100).
  - `draw: u32` (default 0). This is the note's key for the chance draw (section 3).
  - A note with `chance == 100` plays exactly as today, whatever its `draw`.

**1.2 Storage.** Alpha rule: no migration shims.

- **Serialization:**
  - `steps` is skipped when `None`; `chance_seed` is skipped when 0;
  - `Note.chance` is skipped when 100; `Note.draw` is skipped when 0;
  - in a `StepRow`, `length`/`rate` are skipped when `None`, `mute`/`solo` when false, and trailing default cells are not written;
  - a cell is written as an object with only its non-default fields (`{}` for a default cell inside the run). `StepRate` is written as its display name (`"1/16"`, `"1/2T"`).
- A session that uses neither feature therefore saves byte-identically to today. A session with step clips or chance notes does not, by design.
- **Notes of a step clip are derived.** For a step clip, `sequence.notes` is written as the current expansion, so readers that do not know steps play what the clip plays. On load, a build that knows steps discards any notes stored for a step clip and replaces them with the expansion (section 2.5). The stored notes are never a second source of truth.
- **Compatibility markers** (ADR 0023 decision 2). Two entries are added to `Session::needs()` and `Session::KNOWN_NEEDS` together, each with a round-trip test with and without it:
  - `step_clips`, written while any clip has `steps`;
  - `note_chance`, written while any stored note has `chance < 100`. The saved expansion of a step clip counts, so a step clip with chance writes both.
- **Older builds.** A build with the markers that does not know these entries warns once on load, in ADR 0023's words: parts may be missing or sound different, and saving can drop them. It then plays the saved notes: every chance note plays on every pass, and the pattern is dropped if it saves. Opening such a file in an older build is never silent: the clip plays its saved expansion and the warning names the features.
  - `sequence.ctrls` of a step clip are saved and played as today. The step view does not show them in the first version.
- **Loading clamps.** Every out-of-range value is clamped to its range on load (`Clip::sanitize`):
  - a row pitch repeated in a pattern keeps the first row only;
  - rows are re-sorted by pitch;
  - cells past index 127 are dropped (a hand-edited file only).
- **Example:**

```json
"content": {"Midi": {"sequence": {"notes": [], "ctrls": []}, "chance_seed": 2861330101,
  "steps": {"steps": 16, "rate": "1/16", "rows": [
    {"pitch": 36, "cells": [{"on": true, "velocity": 118}, {}, {}, {"on": true, "velocity": 70}]},
    {"pitch": 42, "length": 12, "cells": [{"on": true, "chance": 50, "repeat": 3}]}]}}}
```

**1.3 Which rows exist and what they keep.**

- **A cell keeps its values while off.** Turning off a cell with velocity 118 and repeat 3 and turning it on again restores velocity 118 and repeat 3.
- **When a row is stored.** A row is stored while it holds any cell with a non-default value (on, or off with retained values) or any non-default row setting. Turning off a row's last on cell therefore keeps the row.
- **When a row is pruned:**
  - a command leaves every cell at its defaults and every row setting at its default (for example Clear Steps, 6.14, over the whole row);
  - `step.row_clear`;
  - `clip.to_notes`, which removes the whole pattern (4.3).
- **Trailing default cells** are not written to the file. Nothing else prunes.

The rows the view shows are derived and never stored:

- **One key query, not the Sampler** (the maintainer, 2026-12-10: "Ensure the sequencer isn't unnecessarily coupled to the Sampler and can be used with other MIDI and instrument tracks"). A step clip is a MIDI clip format whose rows are pitches. Row names and tags come from one query, `transit_model::keys::track_keys(session, track) -> TrackKeys`: a new module in `transit-model` (layer 2), giving `drum_kit: bool` and, per pitch, an optional name and an optional tag. Its sources, in order:
  - a Sampler kit (the track's instrument, `Track::instrument`, `model/src/track.rs:278`, is a Sampler with at least one pad or slice loaded, ADR 0041): `drum_kit` is true, and each loaded pad's or slice's trigger note gets the pad's name in ADR 0041's naming order (today `pad_name`, `ui-studio/src/sampler_panel/behavior.rs:37`, which moves to the query's module to be shared rather than copied) and its label as the tag (`A1`, `pad_label`, `model/src/pad_notes.rs:32`);
  - any other track: `drum_kit` is false and there are no names. A hosted plug-in's own note names, where its format offers them, would be a later source of this same query; they are not in this record.
- **The query is the only code that names the Sampler.** The pattern model and `expand` (`transit-midi`), the step commands, the refresh and guard of 2.5, playback and the step view call the query or nothing. Layering (`xtask/src/main.rs:59-119`): transit-model already holds the Sampler's patch data (`Insert::sampler_patch`, `model/src/mixer.rs:581`) and the note namer it needs from transit-midi (L0); the engine (L4) and ui-studio (L6) already depend on transit-model. No crate gains a dependency, and transit-midi stays standalone.
- **Drum-kit track** (`drum_kit` true). One row per named key, keyed by its pitch and named from the query. Also every stored row whose pitch has no name, named `<note name> · no pad`.
- **Other tracks:** another built-in instrument, a hosted plug-in instrument, an External Instrument (hardware over MIDI), or a MIDI track with no instrument. One row per pitch 0..=127, named by the note namer (ADR 0051). With the clip's scale mode on and Fold on, only in-scale pitches show, plus every stored row with a cell on (the piano roll's fold rule, `keys/scale.rs:150-152`). This is the default row set for a track that is not a drum kit because it is the simplest: nothing is stored and nothing is guessed from the notes present or the last-played note; it is the piano roll's own row set and fold rule, and every pitch is reachable on an empty clip. A General-MIDI-style drum set would name rows that a melodic instrument does not play.
- **What each kind of track gets.** Every place where this record touched a kit:

| Place | Drum-kit track | Any other track |
|---|---|---|
| Rows shown (1.3) | One per named key, plus stored rows without one | 128 pitch rows, with the fold rule |
| Row names and tags (1.3, 6.5) | The kit's names, pad labels, `· no pad` | Note names, scale degrees |
| Rows created (`step.cells_set`, `clip.to_steps`, 1.4, 4.1) | By pitch; the instrument is not asked | The same |
| Model fields and commands (1.1, 1.4) | None names an instrument | The same |
| Expansion, chance, playback (2, 3, 5.1) | `expand` reads only the pattern and span; notes play on channel 1 through the normal note path, to a built-in, hosted or external destination | The same |
| The conversion count `new_rows` (4.1 d) | Pitches with no named key | Always 0 |
| Default scroll (6.13) | Lowest named key | Middle C |
| New-clip default (decided question 2) | A step clip, unless the preference is off | A note clip |
| Row mute and solo (decided 5) | Clip data, apart from the pad's own mute and solo | Clip data |
- **Order.** Lowest pitch at the bottom (maintainer, decision 3).
- **Kit changes.** Changing the kit never changes the pattern. Rows are keyed by pitch, and names and the `no pad` mark follow the kit as it is now.

**1.4 Commands.** These are engine commands on the control protocol. Each user gesture is one undo step, with the piano roll's merge-key rule.

| Command | Arguments | Effect |
|---|---|---|
| `step.cells_set` | `clip`, `cells: [{pitch, index, on?, velocity?, chance?, repeat?, nudge?, length?}]` | Sets the fields given; creates the row if needed; refuses an index ≥ the row's length |
| `step.row_set` | `clip`, `pitch`, `length?: n\|null`, `rate?: name\|null`, `mute?`, `solo?` | `null` returns the value to following the clip |
| `step.row_clear` | `clip`, `pitch` | Removes the row's cells and settings |
| `step.clip_set` | `clip`, `steps?`, `rate?` | Changes the clip defaults |
| `step.clip_new` | `track`, `start?`, `end?` (as `midi.new_clip`) | Creates an empty step clip with the defaults and its seed (3.3) |
| `clip.to_steps_preview` | `clip` | Read-only: the counts of section 4.1 |
| `clip.to_steps` | `clip` | Converts notes to steps (section 4.1) |
| `clip.to_notes` | `clip` | Converts steps to notes (section 4.3) |

- `step.*` (except `step.clip_new`) on a note clip is refused with "Not a step clip".
- **Scripting-only until surfaced.** `step.clip_new`, `clip.to_steps_preview`, `clip.to_steps` and `clip.to_notes` land in installment 1 as listed control-protocol commands that no menu or button shows. `docs/control-protocol.md` marks them "scripting only" until installments 2 and 4 surface them (section 10).
- `clip.to_steps` on a step clip is refused with "Already a step clip", and `clip.to_notes` on a note clip with "Already notes".
- **Shortening.** Shortening a row's length (or the clip steps a row follows) keeps the cells at indexes ≥ the new length in the session and in the saved file, so lengthening it again brings them back. They are not expanded while out of range and cannot be edited; `step.cells_set` refuses them.

### 2. Expansion: steps to notes, one pure function

**2.1 Signature.** `transit_midi::steps::expand(pattern: &StepPattern, span: i64) -> Expansion`, where `Expansion { notes: Vec<Note>, capped: bool }`. `span` is the content span in ticks (2.2). The function returns at most 65,536 notes: when the full result is larger it keeps the first 65,536 in `Sequence::sort` order and sets `capped` (2.6). It reads nothing else: no session, no clock, no random state.

**2.2 The span.**

- `E` is the clip's loop end for a validly looped clip, and the clip length for an unlooped clip, both in samples from the clip start.
- `span = ticks(clip.start + E) − ticks(clip.start)`, using the session tempo map.
- The expansion covers content ticks `[0, span)`. Playback then maps time to content exactly as for every MIDI clip (ADR 0019).
- **Restarts.** Every row restarts at content tick 0. A loop whose start is 0 (the default) therefore restarts every row at each pass. A loop whose start `S > 0` replays content `S..E` like any MIDI clip does: rows then resume from their positions at `S`, not from their first step. This record makes no special case for it, and the view shows it truthfully.

**2.3 The algorithm.** For each stored row `r`, in pitch order:

1. **Skip silent rows.** Skip `r` if `r.mute`, or if any row of the pattern has `solo` and `r.solo` is false.
2. **Row values.** Let:
   - `L = r.length.unwrap_or(pattern.steps)`, `R = ticks(r.rate.unwrap_or(pattern.rate))`;
   - `k` run over occurrences `0, 1, 2, …` while `k·R < span`;
   - `i = k mod L`, and `c` = cell `i` (the default cell if missing). Skip if `!c.on`.
3. **The step.** Let:
   - `base = k·R + round(c.nudge · R / 3840)`;
   - `n = c.repeat`, `slot = R / n` (real division);
   - `D = round(c.length · R / 3840)` ticks.
4. **One hit.** If `n == 1`: one note at `base` lasting `max(1, D)`.
5. **Repeats.** If `n > 1`: `n` notes at `base + round(j · slot)` for `j = 0..n`. Each lasts `max(1, round(min(c.length, 3840) · slot / 3840))`. A repeated step's length is capped at one slot: repeats never tie.
6. **Note fields.** Every note gets `pitch = r.pitch`, `velocity = c.velocity` (the same for every repeat hit: no ramp), `release_velocity = 64`, `channel = 0`, `chance = c.chance` and `draw = (r.pitch as u32) << 16 | (k as u32 & 0xFFFF)`. All hits of one step therefore share one draw. Occurrences 65,536 apart in one row share a key; that needs a row over 2,700 bars long at 1/32 and is accepted.
7. **Edges: nothing wraps.** The expansion depends only on the pattern and the span, never on whether or where the clip loops.
   - A hit (a step's single hit, or one hit of a repeat) whose start is before 0, or at or after `span`, is not emitted.
   - The other hits of the same step are still emitted.
   - Every end above `span` becomes `span`, and a note whose length is then < 1 is not emitted.
   - The surface shows every hit that is not emitted (6.4, 6.9), so this is never a silent loss.
   - A player who wants a hit just before the loop point puts it on the last step with no late nudge, or nudges that step early, or lengthens the clip.
8. **Resolve overlaps in the row.** Sort the row's notes by start. When two starts are equal, keep only the note from the larger `k`; for equal `k` (repeats) this cannot happen. Each note's end is clamped to the next note's start, so a pitch never overlaps itself. A length over 1 step thus "ties into following steps" until the next hit of the row.

Rounding is half away from zero throughout. The result is then sorted with `Sequence::sort`.

**2.4 Worked examples (these are test vectors for installment 1).**

- Pattern: steps 16, rate 1/16 (R = 240), span 3840. One row, pitch 42.
- Cell 14: on, velocity 84, repeat 3, length 3840, nudge 0.
- Expected: three notes at 3360, 3440 and 3520, each 80 ticks long, all velocity 84, draw `42 << 16 | 14`.
- With nudge +480 (+12.5 %), the starts become 3390, 3470 and 3550.
- **Edge vectors:**
  - Cell 15, on, nudge +3840 (+100 %), repeat 1: its start would be 3840 = `span`, so no note is emitted. In a looped or an unlooped clip alike, the cell draws in the does-not-play state.
  - Cell 15, nudge +1920 (+50 %), repeat 2: the hits would be at 3720 and 3840. One note is emitted at 3720, lasting 120 ticks; the second hit is not emitted and its column draws as not playing.
  - Cell 0, nudge −960 (−25 %): its start would be −60, so no note is emitted.

Installment 1 adds vectors for each rule in 2.3, including a 1/2T row and a 5-step row.

**2.5 Where it runs: never on the audio thread.**

- The engine keeps one invariant after every committed document change: **for every step clip, `sequence.notes == expand(steps, span).notes` under the session's current tempo map and sample rate.**
- **Inputs.** A step clip's expansion has exactly two inputs: its pattern and its span (2.2).
  - The span is a number of ticks computed from the clip's start and its loop end or length in samples, under the tempo map.
  - It therefore changes when the clip's length or loop changes, and when the tempo map changes under a clip whose length in samples does not follow the bars. That is a time-locked clip or a clip on a samples-timebase track (`retime.rs:12-13`), or a ticks-timebase clip that the retime trims at the clip after it (`retime.rs:15-18`).
- **The refresh.** One engine function, `refresh_step_clips(doc)`, sets `sequence.notes = expand(steps, span).notes` for every step clip whose notes differ from that. It is idempotent, and it runs:
  1. at the end of `retime_after_tempo` (`gesture.rs:93-108`), after `restore_material` and `retime_to_tempo`, inside the tempo command, so every tempo command and every step of a tempo gesture already carries the expansion for its new span;
  2. at the end of the MIDI file import's own retime (`io/midi.rs:25`);
  3. in `execute_scoped`, after the command body and the guard below and before `validate_edit`'s other checks and before any history change, for every forward command;
  4. on load.
- **The guard (forward commands only).** In `execute_scoped`, after the command body and before the refresh of step 3, for every clip that is a step clip both before and after the command:
  - if the clip's pattern or span differs from before, the command is accepted for that clip, whatever it wrote to the notes. The refresh then replaces them with the expansion of the new state. A command that changes a span (an end trim that dropped notes past the new end, say) cannot leave its own note writes behind.
  - otherwise the clip's notes must equal its notes before the command, or the expansion of the current state. Any other value means the command wrote notes behind the pattern. It is refused and rolled back with "\<command label\> does not apply to step clips; convert the clip to notes first."
  - It also refuses any command other than `clip.to_notes` that leaves a clip with the same id but without its `steps`.
  - The guard does not run for the history commands of 2.7 (`edit.undo`, `edit.redo`, `edit.squash_undo`).
  - It runs before `execute_scoped` touches the undo stack (`push_undo` is on the Ok branch, `lib.rs:975-1000`), so a refused forward command leaves the document and both history stacks as they were.
  - This catches every command that writes notes, including ones added after this record. Section 5.11 says which commands instead edit the pattern.
- **Tempo gestures.** Inside a merged tempo gesture, `retime_after_tempo` first restores the gesture's original material (`restore_material`, which holds the notes expanded at the gesture's starting tempo). It then retimes to the new map and runs the refresh (step 1). Restoring that material is a restoration of a recorded state, which satisfies the invariant for the same inductive reason as undo (2.7). The refresh makes the command's result satisfy it for the new span, so the guard sees either a changed span (accepted) or the current expansion (accepted).
- **Test, installment 1** (the judging case). A one-second, time-locked step clip on a ticks-timebase track, all sixteen 1/16 cells on:
  - at 120 BPM it expands to 8 notes (span 1920 ticks);
  - one tempo-wheel step to 121 BPM through `execute_merged` gives 9 notes (span 1936);
  - the next step to 122 BPM commits with the expansion for span 1952 (9 notes);
  - the whole gesture is one undo step: undo returns 8 notes at 120 BPM, and redo returns 9 notes at 122 BPM.
  - A further case moves the tempo by 0.01 BPM, so the span stays the same in ticks while the restored material holds the starting expansion. It must commit too.
- **Commands that change a step clip's span without touching its pattern**, found at 5a6a13af. Every one re-expands through the refresh, and the guard accepts it because the span changed. A command missing from this list is still covered by refresh step 3.
  - **Tempo:** `event.tempo`, `event.tempo_remove`, `event.tempo_scale`, `event.tempo_constant` (`event.rs:12-31, 124, 150`), `event.tempo_linear`, `event.tempo_parabolic`, `event.tempo_s_curve` (`tempo_curve`, `event_more.rs:224`), `event.tempo_stretch` (`event_more.rs:250`), each also as a merged gesture step; `file.import_midi` when it adopts the file's tempo map (`io/midi.rs:25`).
  - **Length and loop:** end trims (`edit.trim_end_to_insertion`, `edit.trim_clip` at the end edge); `clip.loop`, `clip.clear_loop`, `clip.unloop` and loop-range edits; `clip.conform_to_tempo`; any retime trim of a clip at the clip after it.
  - **Not span changes:**
    - `clip.time_lock` and `track.timebase` change no span when toggled; they only decide how later tempo edits move the clip;
    - `event.meter` changes no tick-to-sample mapping (`event.rs:154-162`);
    - no command changes the session sample rate at 5a6a13af.
- **Cost.** A tempo-wheel step re-expands every step clip whose span changed. Each expansion is bounded by the 65,536-note cap (2.6) and runs on the engine's command path, never on the audio thread.
- A debug assertion in the engine's command commit checks the invariant. An installment-1 property test runs random command sequences and asserts it.

**2.6 Cap.**

- A command whose result would give a step clip a `capped` expansion (more than 65,536 notes) is refused with "Too many steps for this clip length: loop the clip or shorten it". The session is unchanged.
- This applies to every input change in 2.5, including a length or tempo edit.
- Load never refuses. A loaded step clip whose expansion is `capped` keeps its pattern, plays the 65,536 notes `expand` returned, and the status line shows a warning naming the clip. Its next edit must bring it under the cap or is refused.

**2.7 History: undo, redo and squash.**

- **Exempt from the guard.** Undo, redo and squash restore recorded document states (`Engine::undo`, `Engine::redo`, `lib.rs:696-728`; `Engine::squash_undo`, `:901`) and are exempt from the guard of 2.5, because every recorded state already satisfies the invariant.
- **Why every recorded state satisfies it.** The proof is by induction over the history:
  - the document after load or new satisfies it, because load re-expands (2.5);
  - a forward command commits only with every step clip re-expanded, and the guard ensures that only the expansion wrote those notes; the state it replaces (pushed as the undo entry) satisfied it by induction;
  - undo and redo only swap the current document with a recorded one; squash only merges entries and restores none.
  - The invariant depends on the expansion function, which is constant within a build. History is never saved, so a recorded state never meets another build's expansion.
- **Undoing a conversion.** Undo of `clip.to_steps` restores the note clip as it was, and undo of `clip.to_notes` restores the step clip, its pattern and its seed. Redo repeats each.
- **A prerequisite fix, in installment 1.** Today, if any validator in `validate_edit` refused an `edit.undo` or `edit.redo`, `execute_scoped` would roll back the document but not the undo and redo stacks, which `undo()` and `redo()` have already moved. This is the "builder's hazard" named in the #784 T1 review (`coordination/claude-review-b784-t1-r1.md`); that change showed its own validator cannot fire there. Installment 1 makes `execute_scoped` snapshot both stacks before running a history command and restore them on any refusal or panic. The exemption above means the step guard cannot trigger this; the fix closes it for the other validators.
- **Tests** (installment 1):
  - change a step's velocity from 100 to 110, then undo (the expansion is back to 100) and redo (110);
  - `clip.to_steps` then undo then redo, and `clip.to_notes` then undo then redo, each comparing the whole clip content with the recorded state;
  - a history command refused by another validator leaves both stacks unchanged.

### 3. Chance

**3.1 The draw.** A note with `chance < 100` plays in pass `p` if and only if `chance_draw(seed, draw, p) % 100 < chance`, where:

```text
splitmix64(x): x += 0x9E3779B97F4A7C15; z = x;
               z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9;
               z = (z ^ (z >> 27)) * 0x94D049BB133111EB;
               return z ^ (z >> 31)                       (wrapping u64 arithmetic)
chance_draw(seed, draw, p) = (splitmix64(seed as u64 ^ splitmix64((draw as u64) << 32 | (p as u32) as u64)) >> 32) as u32
```

- `seed` is the clip's `chance_seed`.
- The draw is keyed by the seed, the row (its pitch), the step occurrence `k` and the pass. Two occurrences of one cell inside one span (a 12-step row in a 16-step span) therefore draw independently. The hits of one step that are emitted all lie inside one span, so they are heard in the same pass with the same key and play or skip together. Hits outside the span are not emitted (2.3 rule 7), so they never draw.
- Installment 1 pins at least eight vectors of `chance_draw`.

**3.2 The pass.**

- `p = 0` for the clip's first play through its content.
- `p = k` for loop repeat cycle `k` (1 is the first repeat), the numbering `note_spans` and `LoopFrame::cycle_at` already use (`mix/src/midi.rs:751-770`).
- An unlooped clip has only pass 0.
- The pass depends only on the position inside the clip, so locating anywhere plays the same thing as playing from the clip's start.
- **Transport Cycle.** It does not advance the pass. Each time the transport cycles over the same clip region, the same draws are heard (decided question 1; a setting for it is a follow-up).
- **On the audio thread.** The walker computes `chance_draw` for each note with `chance < 100` as it emits that note's span for a pass. It costs two hashes, with no allocation and no state.
- **Note-offs.** A note-off is sent only for a note-on that was sent.

**3.3 The seed** (choice C1).

- The seed is stored per clip in `chance_seed`, and it is not shown in the first version.
- It is set when a clip becomes a step clip (`step.clip_new`, `clip.to_steps`) if the seed is 0. A note clip keeps a seed of 0, and its notes all have chance 100, until a conversion gives it one.
- The seed is `(splitmix64(clip id) >> 32) as u32`, or 1 if that is 0. Clip ids are unique in a session, so two new clips get different seeds deterministically, with no new session field.
- Copy, duplicate, `clip.loop` copies and paste keep the seed, so a copy plays the same draws as its original (decided question 4).
- A "Reseed" command that gives a clip a new seed is a follow-up tracked on #443, not in this record's installments.

**3.4 Renders and exports.**

- **Fixed sound.** Every consumer that turns the clip into fixed sound applies 3.1 with the pass each note falls in: bounce in place, freeze, real-time render and offline export. The result is the same as playback from the clip's start, on every run.
- **Exports of notes cannot carry a per-pass draw.**
  - This covers the standard MIDI file and the project interchange export, which writes a looped clip's content once with its loop (`io/dawproject_export.rs`).
  - For a clip holding any note with `chance < 100`, both exporters write the clip unrolled: each pass's notes are resolved by 3.1, with the pass identity of 3.2, and are written without chance and without a loop.
  - Clips without chance notes export as today.
- **Baked notes never draw again.** They carry no chance, so re-importing an export gives plain notes that play exactly what the export resolved.

**3.5 Downstream.** Chance is decided before MIDI effects. Humanize, arpeggiator, chord and hosted MIDI plug-ins (ADRs 0057, 0064) see only the notes that play.

### 4. Conversion: one undo step each way

**4.1 Notes to steps** (`clip.to_steps`).

- **Refusal: notes outside the span.** It is refused when the clip stores any note outside content ticks `[0, span)`: one hidden by ADR 0052's left edge, or past the loop end or clip length. The refusal reads "The clip holds n notes outside its visible range. Trim or loop it to include them first." Nothing is dropped.
- **Rate.**
  - The clip rate becomes 1/16 if `ceil(span / 240) ≤ 128`.
  - Otherwise it becomes the first of 1/8, 1/4, 1/2 or 1/1 whose step count fits in 128.
  - If none fits (span over 128 whole notes), conversion is refused: "Too long to convert: shorten the clip to 128 whole notes or less."
  - Clip steps become `ceil(span / R)`.
- **Mapping each note.** For each note:
  - row = its pitch (a row is created for every pitch present, with or without a pad);
  - `k = min(floor(start / R + 1/2), steps − 1)`;
  - `nudge = (start − k·R) · 3840 / R` (exact; within ±1920 except on the last step, where a note in its second half gets up to +3839);
  - `length = min(note.length · 3840 / R, 128·3840)`;
  - `velocity` and `chance` copied, `repeat = 1`, `on = true`.
- **Merges.** When several notes land on one `(pitch, k)`, they merge into one step:
  - the earliest note's nudge;
  - the highest velocity;
  - the lowest chance;
  - the length spanning from the earliest start to the latest end, capped.
- **What the preview counts** (`clip.to_steps_preview`, the warning card):
  - (a) `merged`: notes absorbed by merges;
  - (b) `shortened`: notes whose expansion would end earlier than the note does: longer than 128 steps, ending past the span, or overlapping the next note of the same pitch (2.3 rule 8 ends it at that note's start). The preview computes this by expanding the converted pattern and comparing, so a note counted nowhere plays exactly as before;
  - (c) `release_or_channel`: notes whose release velocity is not 64 or whose channel is not 1;
  - (d) `new_rows`: pitches with no named key on a drum-kit track (1.3);
  - (e) the rate, when it is not 1/16.
- **When the card shows.** If (a), (b) and (c) are all zero, the switch converts at once and reports (d) and (e) in the notice. Otherwise the warning card of section 6.10 opens, and conversion happens only on its default action.
- **Per-row rates** are never recovered: every row follows the clip rate after conversion.
- **Controllers** stay in `sequence.ctrls` unchanged.
- **Chance keys change.** A converted note's `draw` is replaced by the step key of 2.3, so a note that had chance draws differently afterward. The notice says "chance draws are new" when any converted note had `chance < 100`.

**4.2 Undo.** Each conversion is one undo step named "Convert to Steps" or "Convert to Notes". Undo restores the previous content exactly, including the seed. Undo and redo of either conversion follow the history policy of 2.7.

**4.3 Steps to notes** (`clip.to_notes`).

- The new `sequence.notes` is the expansion itself, with `chance` and `draw` preserved, and `chance_seed` stays on the content. What plays is therefore identical before and after, in every pass. This is never lossy for what plays.
- What does not survive is named in the notice, and the counts are exact:
  - **What does not play, counted exactly.** Every stored on cell either contributes all of its hits or is counted, as follows.
    - **Part 1, steps that contribute no note,** by the first cause that applies: "n steps that do not play were left out (a in muted or solo-silenced rows, b beyond a row's length, c past the clip's end, d nudged outside the clip, e hidden by another hit of the same row, f beyond the note cap)".
    - **Part 2, hits not played from steps that contribute at least one note:** "n hits nudged outside the clip, m hits hidden by another hit of the same row, q hits beyond the note cap".
    - `clip.to_notes` returns these counts, by cause and part, in its result.
  - **The enumeration** (why the count is exact by construction). Walking 2.3 rule by rule, a stored on cell can lose hits only here:
    - **Rule 1** (silent rows): every on cell of a muted or solo-silenced row. Cause a.
    - **Rule 2** (occurrences): a cell at index `i ≥ L` is never reached (cause b). A cell with `i < L` and `i·R ≥ span` has no occurrence inside the span (cause c). Otherwise the cell has at least one occurrence, and each occurrence yields `n` potential hits.
    - **Rules 3 to 6** compute positions and fields and drop nothing.
    - **Rule 7** (edges): a potential hit starting before 0 or at or after `span` is not emitted (cause d). The end clamp cannot drop a hit: an emitted hit starts at or before `span − 1`, so its clamped length is at least 1.
    - **Rule 8** (overlaps): a hit whose start equals another hit's start in the same row, from a larger `k`, is removed (cause e). Clamping an end to the next start shortens but never removes, because the starts left are strictly increasing.
    - **The cap** (2.6): in a loaded clip whose expansion is `capped`, the hits after the first 65,536 in sort order are removed (cause f).
    - There is no other place where a hit is removed. Every potential hit is therefore emitted or counted under exactly one of d, e or f. Every on cell without a potential hit is counted under a, b or c. A cell all of whose potential hits are removed counts in part 1 under the first of d, e or f that removed one of them; otherwise its removed hits count in part 2.
  - **Test vectors** (installment 1 through `clip.to_notes`; installment 4 through the notice), all at span 3840 and 1/16:
    - cell 15 on at +100 % gives part 1, d = 1;
    - cell 0 on at +100 % and cell 1 on with no nudge, both starting at 240, give one note at 240 (from cell 1) and part 1, e = 1;
    - cell 15 at +50 % with repeat 2 gives part 2, one hit nudged outside the clip;
    - a 12-step row with cell 13 on gives part 1, b = 1;
    - a 16-step row in an 8-step span with cell 10 on gives part 1, c = 1.
  - the values of off cells ("retained values of n off steps");
  - row lengths and rates, and row mute and solo settings;
  - repeats, now baked into notes ("n repeats became m notes").
- No card opens before this conversion. The notice with Undo follows it. `clip.to_notes` returns every count of this list in its result, so installment 1 can test the counts before the notice exists.

**4.4 The piano roll and a step clip.**

- A double-click on a step clip opens the clip editor in the Step Sequencer view. The format switch then shows Step Sequencer; choosing Piano Roll runs 4.3.
- When several clips are opened together (#329), step clips are left out. The status line reports "n step clips left out", the way it reports clips beyond 16.
- The arrangement draws a step clip's body from `sequence.notes`, which is the expansion. Chance notes are drawn as if they always play. A 10 pt step-format glyph precedes the clip name (6.11).

### 5. Playback path and interactions

- **5.1 One path.** A step clip plays through the normal note path from its expansion. There is no second playback path and no new real-time code, apart from the chance test of 3.2.
- **5.2 Edits during playback.** These follow the rule for any MIDI clip edit during playback. A changed note that is sounding receives its note-off by the existing edited-clip handling. A pattern edit is heard from the next published session.
- **5.3 Quantize and swing are refused on step clips** (choice C2), with "Quantize does not apply to step clips; set Nudge instead". This covers the piano roll's Quantize, its swing, and any arrangement-level quantize of selected clips. Steps already sit on the grid, and a nudge-scaling quantize is a possible follow-up.
- **5.4 Scale mode and Fold.** These change the rows shown (1.3) and the degree column (6.5), never the output.
- **5.5 MIDI effects and real-time properties** (transpose, delay, MIDI Track Offset) apply unchanged, after expansion and chance.
- **5.6 Recording never writes into a step clip** (choice C3). Where MIDI overdub would merge into the one clip covering the range (`midi_take.rs:8-9`), a step clip counts as "a clip in the way". The playlist is duplicated, the take is a new note clip, and the step clip stays as the previous take (ADR 0039). Step entry from a MIDI keyboard (Step Input) is unavailable in the step view.
- **5.7 Takes and comping.** A step clip can be a take in a stack and can be chosen as a whole. A comp that would cut a step clip at a range boundary is refused under 5.9.
- **5.8 Clip loop and length.** End trim, loop on or off, loop end changes and clip length changes are allowed. They change `span`, and the expansion follows (2.5), subject to the cap (2.6).
- **5.9 Edits that move the content origin or cut the content are refused on step clips** (choice C4): split, start trim, join or glue, MIDI consolidate, and comp cuts. The refusal reads "Convert the clip to notes first", and nothing changes. Moving, copying, duplicating, deleting, muting, `clip.loop` and bounce in place work. Whole-clip copies (copy, paste, duplicate, repeat, `clip.loop`, moves between playlists or tracks) copy the `steps`, the seed and the derived notes together.
- **5.10 MIDI file import** makes note clips, as today.
- **5.11 Every command that writes notes.** These were found at `main` 5a6a13af by searching `crates/engine/src` for writes to `sequence.notes`. Each one either edits the pattern or is refused on a step clip. The guard of 2.5 refuses any write this table misses. A command over several clips is refused as a whole when any of them is refused.

| Command | On a step clip |
|---|---|
| `event.transpose` (`midi_op`, `event.rs:45`) | **Edits the pattern:** every row's pitch moves by the semitones, cells and settings kept. Refused, with "Transposing would move a row out of range", if any row would leave 0..=127 (the note operation clamps, which would merge rows). |
| `event.change_velocity` with Set, Add, Scale or Limit (`event.rs:313`) | **Edits the pattern:** the same operation is applied to the velocity of every stored cell, on or off, clamped to 1..=127. Every expanded note's velocity is its cell's, so what plays matches the note operation exactly. |
| `event.change_velocity` with Ramp | Refused: a ramp over time has no single value per cell. |
| `event.quantize` (`event.rs:300`) | Refused (5.3, choice C2). |
| `event.change_duration` (`event.rs:326`) | Refused. |
| `event.remove_duplicate_notes` (`event.rs:65`) | Allowed. It never changes a step clip, because the expansion has no duplicates (2.3 rule 8). |
| `event.midi_note` (`event.rs:331`), `event.step_input` (`event_more.rs:440`) | Refused. |
| `event.select_split_notes` (`event_more.rs:263`) | Refused (it removes notes from the clip). |
| `event.restore_performance`, `event.flatten_performance` | Refused. |
| `midi.note_add`, `midi.note_edit`, `midi.note_delete`, `midi.chord_add`, `midi.notes_move`, `midi.notes_transpose`, `midi.notes_constrain` (`cmd/midi.rs`) | Refused. These address expansion notes by index; the step view edits cells instead. |
| `edit.paste_merge_midi` (`edit_more.rs:448`) | Refused when the target is a step clip. A step clip copied and merged into a note clip pastes its expansion, with chance and draw kept; the draws then follow the target clip's seed. |
| `track.write_midi_rtp` (`track_more.rs:440`) | Refused when the track holds any step clip ("Convert step clips to notes first"). |
| Split, start trim, heal, consolidate, take join, comp cuts, and `event.insert_time` / `event.cut_time` where they cut or shift content inside a step clip (`edit.rs:50, 88, 215`, `takes_join.rs:80`) | Refused (5.9, choice C4). |
| MIDI overdub merge (`midi_take.rs`) | Not refused: takes the "clip in the way" path (5.6, choice C3). |
| `midi.cc_add`, `midi.cc_edit`, `midi.cc_delete`, `midi.cc_ramp`, `midi.ctrl_clear` | Allowed: controllers are not derived (1.2). |
| Commands that create new clips from other sources (`midi.new_clip`, `file.import_midi`, `event.retrospective_record`, `mix.slice_to_midi`, audio to MIDI) | Unaffected: they make note clips. |

### 6. The surface

All sizes are in points. The reference case is 1.5 pixels per point, and every size below is checked there.

**6.1 Place.** The clip editor occupies the bottom pane as the piano roll does.

- **Tabs.** The pane tabs are `Clip · Mixer · Devices` (the first tab was "Piano Roll"; maintainer, decision 1).
- **The header band (33).** From left to right it holds:
  - the tabs and a separator;
  - the clip swatch and name;
  - the format switch `Piano Roll · Step Sequencer` (the design language's view-switch variant, Sans 500 12);
  - a flexible gap;
  - the value-mode control `VEL · CHANCE · REPEAT · NUDGE · LENGTH` (segmented, Mono 500 11);
  - `Steps` with its field (the clip step count);
  - `Rate` with its dropdown (clip rate, straight and triplet: maintainer, decision 6);
  - `Audition` (an option toggle).
- **Header controls** are 24 high and centered, the dense control height.
- **Narrow panes.** At widths where the header does not fit, it wraps to the piano roll's two-row narrow form (`keys/view.rs:82`).

**6.2 Regions below the header.**

- **Ruler** (20), with its left corner over the row-header column.
- **Row-header column** (252 wide) beside the step grid.
- **Value lane** (64) at the foot, 1 pt `line` above it.
- **Rows** are 28 high at every pane height. The pane scrolls vertically when the rows do not fit.

**6.3 The grid.**

- **Time.** Steps are laid out in time: x = content tick × points per tick, one zoom for all rows. The horizontal zoom and scroll are the piano roll's, and the view initially fits the span.
- **Grid lines.** Bar (`grid.bar`), beat and sub-beat (`grid.sub`) lines from the arrangement grid run through every row, under the cells, including meter changes.
- **Lanes.** The lane under row `n` alternates `lane` / `lane.alt`. An out-of-scale row that holds a cell is the loop hue at 12 percent (the piano roll's rule).
- **Cells.** A cell covers `[k·R, (k+1)·R)` clamped to the span, inset 1.5 on each side and 3 top and bottom, radius 3.

**6.4 Cell states.** Every state has a non-color cue.

| State | Look | Non-color cue |
|---|---|---|
| Off | `surface.raised`, 1 px `line` | — |
| Off, on a beat | fill `#262A30`, 1 px `line.strong` | Stronger edge |
| On | `signal` at 22 % body, 1 px `signal` at 55 %. A solid `signal` 90 % fill from the bottom, its height = the mode value, with a 2 px `signal` top | Fill height. The value printed (Mono 500 9, `text`) when the cell is ≥ 28 wide |
| Chance < 100 | Top edge 2 px dotted `text` | Dotted edge |
| Repeat n > 1 | The fill splits into n columns with 2 gaps (VEL mode); a 4 high split strip at the foot in other modes | Columns |
| Nudge ≠ 0 | An 8 pt `▸` (later) or `◂` (earlier) in `text` at the foot; NUDGE mode draws a 2 px `text` line at the hit's position in the cell | Glyph |
| Length > 1 (LENGTH mode) | Horizontal bar, with `→` after the value | Arrow |
| Ghost (cycles after the first) | `signal` 16 % fill, 50 % edge (on), or a `line.inset` edge (off). No value printed | Lower contrast and no label, plus the restart marker |
| Selected | 2 px `selection.outline` ring | Ring |
| Row muted or silenced by solo | Cells at 45 % opacity, fill `ink.ghost` (the fader's muted fill) | Lit M toggle, or the solo state; the name at 40 % |
| Past the span | Hatch (`hatch` token), behind a 2 px `text` span-end line | Hatch |
| Does not play (every hit nudged outside the span, 2.3 rule 7) | Body and fill in `ink.ghost`, with a 1.5 px dashed `text.muted` edge. Its tooltip reads "Does not play: nudged past the clip's end", or "…before the clip's start" | Dashed edge plus the tooltip. The accessible name adds "does not play, nudged outside the clip" |
| Hidden (every hit removed by 2.3 rule 8: another hit of the same row starts at the same tick) | The does-not-play look. Its tooltip reads "Does not play: another hit of this row starts at the same time (step j)" | Dashed edge plus the tooltip. The accessible name adds "does not play, hidden by step j" |
| Partly plays (some hits outside the span or hidden) | The columns of hits that do not play are drawn in the does-not-play look; the others as on | Dashed columns |

**6.5 Row header** (252 × 28, `header` fill; `header.selected` for the row holding the selection).

- From left to right:
  - pad tag in Mono 500 9, `text.faint`, 22 wide (the key query's tag, 1.3: `A1` for a kit pad; the scale degree `1`, `b3`, `♮7` for pitch rows; `—` for no pad);
  - name in Sans 500 12 with ellipsis and a full-name tooltip;
  - M and S toggles, 24 square (mute inverts, solo fills `signal`);
  - length (30 wide);
  - rate (44 wide).
- **Following vs set.** A value that follows the clip prints bare in `text.faint`. A set value is a field: `surface.inset`, 1 px `line`, `text`. Shape and color, never color alone.
- **Out-of-scale rows** print the name in the loop hue and `♮` before the degree.

**6.6 Restart marker.** At each cycle start after a row's first: a 2 pt `text.muted` bar the row's height minus 4, with a 6 × 8 flag at its top. Its tooltip reads "\<row\> starts cycle n here (L steps of R)".

**6.7 Playhead.**

- One 1 pt `cursor` line in time across the ruler and the rows, with the ruler's head.
- Under each row, a 3 pt `cursor` bar under the cell of that row's first cycle that is sounding now (cell `floor(p/R) mod L`). These are the per-row positions.

**6.8 Line-up readout** (ruler corner, `readout.axis`).

- `LCM` = the least common multiple of `L·R` over the rows that sound (not muted, solo respected).
- With `B` the bar length in ticks at the clip's start meter and `b = 3840 / denominator`, the corner prints:
  - `Rows line up every bar` if `LCM == B`;
  - `every N bars` if `B` divides `LCM`;
  - `every N beats` if `b` divides `LCM`;
  - otherwise `every N.NN beats`.
- If `LCM > span`, it appends ` · the clip loop restarts them first`.
- It prints `Rows line up after more than 999 bars` above that.
- When the pane scrolls, the corner prints `Rows a–b of n · ` before the readout.

**6.9 Value lane** (maintainer, decision 2).

- The lane shows the selected row's occurrences in the span as stems in the header's mode:
  - velocity 1..127;
  - chance 1..100 %;
  - repeat as 8 discrete stops;
  - nudge bipolar from a center line, ±100 %;
  - length 0..4 steps, with longer lengths pinned at the top and their value printed.
- Ghost occurrences are stems in `ink.ghost` and do not take input.
- A hit that does not play (2.3 rule 7 or rule 8) draws its stem dashed in `text.muted`, with the same tooltip as its cell. Its value can still be edited, and the lane's field shows the value with "(does not play)" after it.
- **Lane header (252):** `label.section` "\<MODE\> · \<row\>"; then "Step n" and a field with the selected cell's value. Click the field to type; Enter applies, Escape cancels.
- **Folding.** The lane folds when the pane is under 220 tall, and returns at 220 or more unless the user folded it with the corner chevron. The fold is a per-user view setting, never in the session.

**6.10 Warning card** (the design language's warning: triangle-alert in `text`, `surface.raised`, 1 px `line.strong`, radius 5). It opens under the header band of the piano roll when `clip.to_steps_preview` counts (a), (b) or (c).

- **Message.** One sentence per nonzero count, in this order:
  - "Converting to steps merges n notes into a step they share with another hit on the same row."
  - "n notes end earlier: they were longer than 128 steps, ran past the clip's end, or overlapped the next note of the same pitch."
  - "n notes lose their release velocity or MIDI channel."
  - "n notes on pitches with no pad get their own rows."
  - "Steps follow the clip rate of R."
- **Actions.** `Convert to Steps` (the default button) and `Keep Piano Roll`.
- **Marking.** The notes in (a) are ringed in the roll with a 1.5 px dashed `text` ring. Red is never used: red edges mean errors.
- **Dismissal.** The card goes on either action, on Escape, or on any edit.

**6.11 Notice after conversion.** The design language's Notice (info glyph, `text`, one `Undo`), with the counts of 4.1 or 4.3. It goes at the next edit. In the arrangement, the step-format glyph is a 10 pt 2 × 2 grid of squares (two filled, two outlined) in the clip's name ink, before the name.

**6.12 Compact.** At the minimum pane height of 160 (the piano roll's):

- rows stay 28 high and every control keeps its size;
- the lane is folded (6.9);
- the corner prints the visible row range;
- in-cell drag still edits the mode's value.

**6.13 Default scroll.** On opening, the view scrolls so that the lowest row holding an on cell sits at the bottom. If there is none:

- a drum-kit track (1.3) shows its lowest named key at the bottom;
- other tracks show middle C (60) in the lower third.

Large kits (up to 128 rows) scroll; the scrollbar is 6 wide in `line.strong`.

**6.14 Gestures.** Every gesture has a keyboard alternative in the new shortcut scope `StepSequencer`, which is active while the step view has focus. Each binding is added to `shortcuts.rs` and `docs/shortcuts.md`.

| Gesture | Pointer | Keyboard | Command |
|---|---|---|---|
| Toggle a step | Click a first-cycle cell | Enter on the step cursor | `step.cells_set` |
| Move the step cursor | — | Arrow keys | — |
| Select without toggling | Shift-click (adds) | Shift+Arrow extends | — |
| Paint on or off along a row | Horizontal drag from a cell (the first cell's new state, applied to each cell crossed) | — (Enter per step) | One `step.cells_set` per gesture |
| Change the shown value | Vertical drag on an on cell (Shift: fine) | Ctrl+Up/Down one unit; Ctrl+Shift+Up/Down ten units (length: 0.25 / 1.00 step) | `step.cells_set` |
| Reset the shown value | Double-click a cell | Ctrl+0 | `step.cells_set` |
| Turn selected steps off (values kept) | — | Delete | `step.cells_set` |
| Clear selected steps (every value back to its default) | Context menu Clear Steps | Shift+Delete | `step.cells_set` |
| Next or previous value mode | Click a mode | `]` / `[` | View state |
| Ghost cell | Click selects its source cell, which flashes for 600 ms | — | — |
| Mute or solo a row | Click M or S | Tab to the toggle, Enter | `step.row_set` |
| Row length or rate | Drag or type; double-click returns to following the clip | Tab, type, Enter | `step.row_set` |
| Audition a row | Click its name | Ctrl+Enter on the step cursor's row | Audition path |
| Lane value | Drag across stems; click a height | The lane field: type, Enter | `step.cells_set` |
| Switch format | Click the switch | Tab, Enter | `clip.to_steps` / `clip.to_notes` |

- **Gesture rules.**
  - A drag decides between paint and value by its first 4 points of movement: more horizontal is paint, otherwise value.
  - A new cell turned on gets velocity 100 and the other cell defaults, unless the cell already holds stored values: an off cell keeps its values (choice C5).
  - With Audition on, turning a step on plays its row once.
- **Accessible names** (egui's widget info, read by screen readers):
  - a cell: "\<row\>, step i of L, on|off, velocity v, chance c percent, repeat n, nudge ±x percent, length y steps";
  - a ghost cell: "\<row\>, step i of L, cycle m, repeat of step i";
  - row fields: "\<row\> length, L steps, follows clip|set" and "\<row\> rate, R, follows clip|set";
  - the switch: "Clip format, Piano Roll|Step Sequencer";
  - the lane field: "\<mode\> of \<row\> step i".

### 7. Names

- **Nudge, not offset.** The per-step timing value is **Nudge**, a signed share of the step from −100 % to +100 %. The range is ±100 % rather than ±50 % so that a note played in the second half of a clip's last step converts without loss (4.1).
- **Clip.** The first pane tab is **Clip**.
- **Step Input.** The piano roll's existing **Step** button becomes **Step Input**, along with its tooltip and Help text. The shortcut scope `Scope::Step` is renamed `Scope::StepInput`, so the new `Scope::StepSequencer` cannot be mistaken for it.
- **Step Sequencer** is the view.

### 8. Chance in the piano roll

**First version.**

- Notes keep `chance` and `draw` through every piano roll edit: move, copy, paste, resize, transpose and quantize of note clips.
- New notes get 100 and 0.
- A note with `chance < 100` draws the same 2 px dotted `text` top edge as a step.
- Its hover tooltip adds "Chance c%".
- Chance cannot be edited in the piano roll.

**Follow-up.** A chance lane in the piano roll's switchable controller lane (`keys/cc.rs`), scoped as a named follow-up issue that is filed when installment 5 lands. It edits `Note.chance`, and gives a note `draw` = its index-stable key `pitch << 16 | (start / 240) & 0xFFFF` the first time its chance drops below 100.

### 9. Design language additions

These land in `docs/design/language/README.md` and `tokens.json` in the installment that first draws them (section 10 names which), never before and never later. The tokens test requires the code and the file to change together.

- **Components:**
  - step cell (6.4);
  - step row header (6.5);
  - cycle restart marker (6.6);
  - per-row now-bar (6.7);
  - line-up readout (6.8);
  - value lane, as a generalization of the velocity lane (6.9);
  - scale-degree column and the `♮` mark (6.5);
  - step-format glyph (6.11);
  - dashed conversion ring (6.10).
- **The format switch** is the view-switch variant's second use.
- **Tokens:**
  - `stepSeq.rowHeight` 28, `stepSeq.headerWidth` 252, `stepSeq.laneHeight` 64, `stepSeq.laneFoldBelow` 220;
  - `stepSeq.cell.inset` 1.5, `stepSeq.cell.radius` 3, `stepSeq.cell.onBodyAlpha` 0.22, `stepSeq.cell.fillAlpha` 0.9;
  - `stepSeq.cell.ghostFillAlpha` 0.16 and `stepSeq.cell.ghostLineAlpha` 0.5 (the piano roll's ghost alphas, `keys.rs:414-415`, named once);
  - `stepSeq.cell.valueLabelMinWidth` 28, `stepSeq.nowBar` 3, `stepSeq.restartBar` 2, `stepSeq.restartFlag` [6, 8], `stepSeq.spanEnd` 2.

### 10. Installments

Each installment lands on its own and passes the full gate alone. No installment exposes step content before the protections that keep it safe: the guard, the command rules and the refusals all land with the model.

1. **Model, protections and scripting, no UI.**
   - Scope:
     - the `transit-midi` types, `expand` (with the edge rule of 2.3 rule 7: nothing wraps) and `chance_draw`;
     - the history policy of 2.7, with the prerequisite stack fix and its tests;
     - the refresh and the per-clip guard of 2.5, with the tempo-gesture test and the list of span-changing commands each tested once;
     - the counts of 4.3 in `clip.to_notes`'s result, with the enumeration's test vectors;
     - the `Note` fields, `ClipContent::Midi.steps` and `chance_seed`;
     - save and load with the saved expansion (1.2), and the `step_clips` and `note_chance` markers;
     - the engine invariant (2.5), the guard (2.5) and the cap (2.6);
     - every rule of 5.11, the refusals of 5.3 and 5.9, and the overdub path of 5.6;
     - the chance test in the playback walker and in every render, and the unrolled exports of 3.4;
     - the commands of 1.4, including `step.clip_new` and the three conversion commands as listed scripting-only commands;
     - the key query of 1.3 (`clip.to_steps_preview` counts `new_rows` through it).
   - Tests:
     - the vectors of 2.4 (including the edge vectors) and 3.1;
     - the property test of 2.5, and a test per row of 5.11;
     - save and load round trips, the marker tests of ADR 0023, and "a session with neither feature saves byte-identically";
     - `a_step_clip_expands_to_the_same_midi_on_every_track_kind`: one pattern on a track with no instrument, with a built-in instrument that is not a kit, with a hosted plug-in instrument (a fake), with an External Instrument and on a Sampler kit track gives identical `sequence.notes`, and the playback walker sends the same note events on each (the instrument path and `external_midi_events` alike, the channel resolved by the destination);
     - `track_keys_on_every_track_kind`: the query gives the kit's names and tags and `drum_kit` on a Sampler kit track, and no names and `drum_kit` false on each other kind, a Sampler whose pads and slices are all empty included;
     - `step_modules_name_no_sampler_item`: a layering assertion in `cargo xtask layers`, beside its source check of unsafe modules (`xtask/src/main.rs:256-285`): `crates/midi/src/steps.rs`, the engine's step command and refresh modules and the step view's modules contain no `sampler` identifier or path, so the key query is the only route to kit data. The crate rule already keeps transit-midi standalone (`xtask/src/main.rs:99-116`); this assertion covers the modules inside crates that depend on the Sampler's crates for other reasons.
   - Until installment 2, the arrangement draws a step clip as an ordinary MIDI clip. Opening it shows its expansion in the piano roll, where every edit is refused by the guard with its message.
   - User-testable through the control protocol: `step.clip_new`, `step.cells_set`, play, `clip.to_notes`.
2. **Read-only step view.**
   - Scope:
     - the Clip tab and the format switch (it shows the format; switching is not offered yet);
     - opening a step clip in the step view instead of the piano roll;
     - the step view drawing every element of section 6 except editing, the warning card and the lane;
     - the arrangement glyph, the "step clips left out" status, and the Step Input rename;
     - `step.clip_new` surfaced as Clip > New Step Clip.
   - Design language entries and tokens for what it draws:
     - the step cell, row header, restart marker, now-bar, line-up readout, scale-degree column and step-format glyph;
     - `stepSeq.rowHeight`, `stepSeq.headerWidth`, all `stepSeq.cell.*`, `stepSeq.nowBar`, `stepSeq.restartBar`, `stepSeq.restartFlag` and `stepSeq.spanEnd`.
   - Tests: `step_view_rows_and_names_on_every_track_kind` (a Sampler kit track shows its named keys with their names and pad tags and its stored rows without a key as `· no pad`; a track with no instrument, with a built-in instrument that is not a kit, with a hosted plug-in instrument and with an External Instrument each show the 128 pitch rows with note names and the fold rule; the default scroll of 6.13 on each).
3. **Editing.**
   - Every gesture of 6.14 except the lane, with keyboard bindings, accessible names and `docs/shortcuts.md`.
   - The row headers become editable, along with the header `Steps` and `Rate` and Audition.
   - The new-clip default of decided question 2 and its preference, with a test that a new clip is a step clip on a drum-kit track with the preference on, and a note clip with it off and on every other track kind.
   - It draws nothing new, so it adds no tokens.
4. **Conversion surfaced.**
   - The switch converts, with the warning card (6.10) and the notices (6.11).
   - Chance is shown read-only in the piano roll (section 8).
   - The dashed conversion ring is added to the design language.
5. **Value lane.**
   - The lane with its typed field and fold rule.
   - Its design language entry and the tokens `stepSeq.laneHeight` and `stepSeq.laneFoldBelow`.
   - File the chance-lane follow-up (Reseed is already tracked on #443).

### 11. Housekeeping this record owes

- **The generated ADR index is not regenerated by this branch.** Regenerating it is owed at landing (ADR 0050).
- **`docs/shortcuts.md`, the Help entries and the user guide** change with installments 2 to 5, each in its own installment.
- **#443's body** is updated to match sections 3, 4 and 7. The coordinator has the replacement text.

## Options considered

- **Store notes and steps both, with steps as an overlay.** This was rejected: two sources of truth for what plays, which drift on any edit outside the step view.
- **Expand on the audio thread or in the plan compiler.** This was rejected: it would be a second playback path, and allocation where none is allowed.
- **Unroll every pass on the control side, so chance is resolved without a hash on the audio thread.** This was rejected:
  - the note count scales with clip length times passes;
  - it makes a looped step clip's content no longer cycle like every other MIDI clip;
  - the hash costs two multiplications per chance note per pass.
- **Key the draw by the note index.** This was rejected: indexes shift after each edit (plan 06, section 1). Pitch and occurrence are stable.
- **Count transport Cycle passes.** This was rejected for the first version: it is hidden state, so a bounce would no longer match what was heard from the clip start (decided question 1).
- **Nudge in integer percent.** This was rejected: it is lossy at 1/16, a 2.4-tick resolution. Units of 1/3840 of a step are exact for every rate.
- **Wrap a hit nudged outside the span to the other side of the loop** (revision 2). This was withdrawn in revision 3:
  - it made the expansion depend on the loop state, which `expand(pattern, span)` cannot see;
  - a single wrap fails for loops shorter than the nudge;
  - it split one step's repeat hits across two passes, so they drew differently.
- **Nudge limited to ±50 %.** This was rejected: a note in the second half of the clip's last step has no following step to belong to, so it could not convert without moving.
- **A folded pattern layout** (each row drawn once at its own width, with its own moving playhead). This is deferred: the grid is the arrangement's backbone, and the time layout keeps that.

## Consequences

- **Every playback, render and export path** that reads MIDI notes gains the chance test. A note clip with no chance notes behaves exactly as today.
- **Step clips refuse** split, start trim, join, consolidate, comp cuts, quantize and recording merges until converted.
- **Saved files** of step clips hold the pattern and its expansion. The expansion is ignored on load by builds that know steps, and is what older builds play.
- **Commands that write notes** either edit the pattern or are refused on step clips (5.11). A guard refuses any that were missed.
- **Re-expansion** runs on every tempo map change for every step clip, bounded by the cap.

## Decided (maintainer, 2026-12-10)

1. The first pane tab becomes **Clip**, with the `Piano Roll · Step Sequencer` switch after the clip name.
2. The detail surface is the **value lane** with a typed field. In-cell vertical drag works in every mode.
3. Rows are ordered **lowest note at the bottom**, as in the piano roll.
4. **Ghost cycles are display only.** A click on a ghost selects its source step.
5. **Row mute and solo are clip data**, separate from the Sampler pad's own mute and solo.
6. Row rates in the first version are **straight and triplet only**: 1/32 to 1/1, and 1/16T, 1/8T, 1/4T and 1/2T.

## Choices made by the author (product choices, not technical necessities; the maintainer may overturn)

Each choice below changes what a player hears, can edit, or keeps. None is forced by the code.

- **C1.** A copied step clip plays the same chance outcomes as its original, and nobody can see or change a clip's random seed until a later Reseed command.
- **C2.** Quantize and swing do nothing to a step clip: they are refused with a message, and the player moves hits with Nudge instead.
- **C3.** Recording MIDI over a step clip never adds notes to it: the recording becomes a new take beside it, and the step clip stays as it was.
- **C4.** A step clip cannot be split, trimmed from its start, joined or comp-cut until it is converted to notes. The player is told so and nothing changes.
- **C5.** Turning a step off and on again brings back its velocity, chance, repeat, nudge and length. Clear Steps is the way to reset them.
- **C6.** These limits and defaults were chosen without a source:
  - 128 steps per row and 128 rows;
  - repeats up to 8;
  - nudge up to a whole step either way;
  - length up to 128 steps;
  - a 65,536-note cap per clip;
  - new steps at velocity 100;
  - a 4-point drag threshold;
  - the lane folding below 220 points;
  - a 600 ms flash when a ghost is clicked.
- **C7.** Ratchet hits never overlap: a repeated step's hits are each at most one slot long, two hits landing on the same instant in a row play once, and every step plays on MIDI channel 1 with release velocity 64. The hidden hit's step is drawn as not playing, with a tooltip naming the step that hides it.
- **C8.** Converting a long recorded take to steps uses 1/16 steps unless the clip is longer than 128 sixteenths, in which case it uses coarser steps and says so.
- **C9.** Opening several clips at once in the piano roll leaves out step clips, and says how many.
- **C10.** If a clip loops from somewhere other than its start, its rows pick up where they were at the loop start instead of starting again from step 1.
- **C11.** A hit nudged outside the clip (late past its end, or early before its start) does not play and does not wrap to the other side of the loop. Its step is drawn as "does not play", with a tooltip saying why.

## Decided (maintainer, 2026-12-10): the open questions

The maintainer: "Step sequencer: all defaults for the initial implementation. Track configurable chance variation across transport cycles, Reseed, and split/start-trim support as future enhancements. Ensure the sequencer isn't unnecessarily coupled to the Sampler and can be used with other MIDI and instrument tracks." Each question is decided as its default for the first implementation; the coupling requirement is 1.3.

1. **Transport Cycle passes do not vary chance.** The same region plays the same draws on every Cycle pass, and only clip loop passes vary. The record stays deterministic, and a bounce matches the clip-start playback.
2. **A new MIDI clip is a note clip (Piano Roll)**, as the issue proposed. On a track whose instrument declares itself a drum kit (`drum_kit` of the key query, 1.3; in the first version only a Sampler kit does), the surface's new-clip gestures make a step clip (`step.clip_new`) instead of a note clip (`midi.new_clip`), unless the per-user preference "New clips on drum kit tracks are step clips" (on by default) is off. The commands never look at the instrument: the surface chooses. Keyed on the query's general property, this needs no machinery beyond the query, and no code names the Sampler for it. It lands in installment 3, when the step view can edit: a new clip opening in a view that cannot edit it would be an interim surface. Which clips can switch was not open: every MIDI clip can.
3. **Step clips refuse split and start trim in the first version** (C4). Making them work needs a pattern origin field (a follow-up).
4. **Copies keep the seed**, so a copied clip repeats its original's chance outcomes, until Reseed lands.

## Follow-ups (tracked on #443)

Future enhancements the maintainer named on 2026-12-10, tracked as lines on #443, not open questions of this record:

1. **Chance variation across transport Cycle passes**, as a setting (decided question 1 stays the default).
2. **Reseed:** a command that gives a clip a new chance seed (3.3).
3. **Split and start trim of a step clip**, with a pattern origin (5.9, decided question 3).
