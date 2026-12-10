<!-- transit-index
title: MIDI clip entry state: a clip starts with the controller state it expects; a split, a start trim, a copy and a comp cut keep the state in force at the new edge as clip data, applied at the clip's start sample before its notes and on a locate, per channel, to internal and external destinations, sent only where the destination's value differs; at one sample a clip's controllers precede its note-ons
-->
# ADR 0071: MIDI clip entry state: a clip starts with the controller state it expects

- **Status:** proposed 2026-12-10, a design for judging; not built. Written for ADR 0069's punch recording (its revision 5 depends on it, section 4.3), and it fixes defects that exist today without punch (Context).
- **Date:** 2026-12-10
- **Implementation:** not started. Installments in the Installments section.
- **Reopen when:** clips gain per-note controllers (MPE or note expression); a controller lane is asked to show or edit the incoming state; an external device is found to misbehave on a chase burst; a clip format other than notes and steps is added.

## Context

Facts read at `main` 466bcd6e; paths are under `crates/` unless named. *Observed* means read in the code; *inferred* means not checked by a run or not fully traced. None of the defects below was reproduced by a run for this record.

### How playback treats controllers today (observed)

- **Clip events per block** come from `visit_clip_events` (`mix/src/midi.rs:372-482`) in two passes: first every clip's note-offs and clip-end pedal releases, then, clip by clip, the clip's note-ons followed by its controllers. `sorted_events` (`:50-75`) sorts by sample offset and keeps that traversal order at one offset.
- **Clip-end release:** a pedal (sustain, sostenuto, soft, hold 2) that a clip leaves held is released at the clip's end, unless another clip wrote that pedal later (`midi.rs:414-442`, slots `:525-543`).
- **The chase** (`chase_controllers`, `midi.rs:851-917`) runs only when the position jumps (a locate, a loop wrap) or a strip starts (`mix/src/active.rs:425-434`, `strip.rs:239-241`, `lib.rs:938`), only for an internal destination. It sends CC 121, then, for each controller number, pitch bend, channel pressure and program, the last value any clip on the track wrote before the position, in one slot per kind for all channels (`:861`). It skips poly pressure (`:877`) and every event the left edge hides (`:871`). It never runs at a clip start during continuous play.
- **The instrument path is channel-blind:** a clip controller goes to the instrument as a channel-1 message and the recorded channel is dropped (`midi.rs:192-214`).
- **An external destination** gets the clip events with their channels resolved, and on a jump only the notes sounding across the position restarted: no controller chase (`mix/src/external_midi.rs:49-69`; the driver, `playback/src/player/audio/external.rs:189-208`).
- **Hidden events** (ADR 0052 decision 17): an unlooped clip's events at negative ticks are kept and neither played nor chased (`left_hidden`, `midi.rs:518-523`).
- **A start trim** keeps what it cuts off at negative ticks (`trim_start`, `engine/src/edit.rs:70-103`).
- **A split of an unlooped clip is a partition:** each half keeps only the events on its side, and the right half's events before the cut are dropped, not hidden (`split_clip`, `engine/src/edit.rs:35-69`; ADR 0052 decision 17.5). `clear_range` and `place_clip` split through `separate_at` (`:105-170`, `:255-261`).
- **A copy drops hidden events** (`copy_range`, `edit.rs:173-184`; ADR 0052 decision 17.10).
- **Comping** cuts MIDI with `split_clip`'s partition and synthesizes no controller at a boundary (ADR 0039 A.5). It is not built at 466bcd6e: none of A.5's test names exist in the repository.
- **Live and clip events meet in the instrument's event table** (`mix/src/events.rs:20-29`): pedals are combined across sources as the maximum of the holders; every other controller passes through, so the last one delivered wins. Clip controllers then pass through the MIDI effect chain (`events.rs:838`).

### Defects this fixes that exist today

| # | Defect | Case | Cause | Status |
|---|---|---|---|---|
| D1 | **A split under a held pedal loses the pedal in the right half** | A clip holds sustain from bar 1 to bar 8; split at bar 4. From bar 4 the pedal is up, so every note the right half releases before bar 8 stops instead of ringing | The left half's end releases the pedal (`midi.rs:414-442`); the right half's pedal-down was dropped by the partition (`edit.rs:56-66`), so nothing presses it again, in continuous play or on a locate | Observed by reading; user-visible now: a task line |
| D2 | **A start trim past a program change, bend or controller loses it** | A clip starts with program 12 and bend +2000 at tick 0; trim its start one beat later. The clip now plays with whatever program and bend the track had | The trim hides the events (`edit.rs:70-103`), and hidden events neither play nor chase (`midi.rs:449, 871`) | Observed by reading; user-visible now: a task line |
| D3 | **A locate on an external destination sends no controller state** | A hardware synth track: a clip sets program 5 and mod 80 at bar 1; locate to bar 3. The synth keeps whatever program and mod it had | The external driver restarts sounding notes only (`external_midi.rs:49-69`) | Observed by reading; user-visible now: a task line |
| D4 | **Note-ons precede same-sample controllers** | A clip (an imported MIDI file is the common case) has program 30 and a note at tick 0. The note attacks with the previous program; the next note gets program 30. The same for a bend or a pedal-down at a note's tick | `visit_clip_events` emits a clip's note-ons before its controllers at one sample (`midi.rs:401-479`); a chase at that position does not cover it, because the chase sends only writes strictly before the position (`:896-901`) | Observed by reading; how a hosted plug-in orders two events at one offset is inferred (in arrival order); user-visible now: a task line |
| D5 | **Two channels through the one-slot chase** | Channel 1 has mod 100, channel 2 mod 20 | For an internal instrument the chase's result equals continuous play, because the instrument path is channel-blind (`midi.rs:192-214`). For an external destination there is no chase at all (D3) | Not a defect today; it would become one if D3 were fixed with the one-slot chase. Fixed here by the per-channel chase (E4) |
| D6 | **A comp boundary** | Comping the right take in at bar 4 where that take held a pedal from bar 2 | As D1 (`split_clip` partition; ADR 0039 A.5) | Inferred (comping is not built); arises when ADR 0039 slice 2.1 lands |
| D7 | **A copy of a trimmed clip** | Copy a clip whose trim hid a program change | The copy drops the hidden events (`edit.rs:173-184`), and the original never plays them either, so the copy sounds like the original | Not a defect today; it would become one once a trimmed clip's hidden controllers set its entry state, so E5 folds them before the copy drops them |
| D8 | **Punch edges** (ADR 0069) | A punch in the middle of a pedaled passage | The take's start and the resumed old material need the state in force at the edges | Arises only with punch |

## Decision

### 1. The model (E1)

**1.1 The field.** A new pure-data type in `transit-midi` (`midi/src/entry.rs`, beside `Sequence`, no session dependency):

```rust
/// The controller state a MIDI clip expects at its start (ADR 0071).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryState {
    /// Content tick from which the clip's own hidden controllers count toward its entry state.
    /// Moves with the clip's events (section 2). Skipped in the file when 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub anchor: i64,
    /// Values in force at the clip's start, sorted by (channel, kind), one per (channel, kind).
    /// Skipped in the file when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<EntryValue>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryValue { pub channel: u8, pub kind: CtrlKind, pub value: i32 }
```

`ClipContent::Midi` gains `#[serde(default, skip_serializing_if = "EntryState::is_default")] entry: EntryState`. Values use `CtrlEvent`'s encoding (`midi/src/sequence.rs:29-49`): pitch bend centered at 0, the others 0..=127.

- **Kinds carried** (*the kinds that hold a state*): per channel 0..=15, each CC 0..=119 except the parameter-number controllers CC 6, 38, 96, 97, 98, 99, 100 and 101 (a data entry value means nothing without its parameter selected first, and replaying a selection out of order would retarget it); pitch bend; channel pressure; program. That is 112 + 3 = 115 kinds per channel, 1,840 in all. Not carried: poly pressure (it belongs to one sounding note), CC 120 to 127 (channel mode messages, which a take never keeps, `engine/src/midi_take.rs:171-181`). `Clip::sanitize` drops a value of a kind not carried, clamps values to range, and keeps the first of duplicate (channel, kind) entries.
- **Old sessions.** No migration (alpha). A session without the field reads as `EntryState::default()`: anchor 0, no values.
- **Compatibility marker.** `Session::needs()` lists `midi_entry_state` while any clip has a non-default entry state, and `KNOWN_NEEDS` gains it (ADR 0023), so an older build warns that parts may sound different.

**1.2 The effective entry state.** A clip's *effective* entry state is its `values`, then, in tick order, its own controller events of the kinds carried whose stored tick `t` satisfies `anchor ≤ t < 0` in an unlooped clip (the ones its left edge hides), each replacing the value of its (channel, kind). A validly looped clip's negative ticks are loop material, not hidden (ADR 0052 decision 17, `left_edge_hides`), so its effective entry state is its `values` alone.

**1.3 A session without the field plays as today wherever today was right.** With anchor 0 and no values the effective entry state is empty, so nothing is sent at a clip start. A clip an older build trimmed keeps its hidden controllers before anchor 0, silent as today (D2 stays for such a clip until its next start trim or split, which sets the anchor). The count-in controllers of a take (ADR 0052 decision 8) lie before anchor 0 and stay silent. What does change for every session is section 3's order at one sample (D4) and the per-channel chase on external destinations (D3), both fixes.

### 2. How edits move the anchor and set the values (E5)

| Edit | Entry state |
|---|---|
| **Split** (`split_clip`, also through `separate_at`, `clear_range`, `place_clip`, recording placement, comp cuts) | The left half keeps its entry state. The right half's `values` become the left side's effective state at the cut: the original's effective entry state followed by its visible controllers before the cut (for a looped clip, the controllers playback has sent before the cut, cycles included); its anchor becomes 0. So the right half starts with the state the music had there |
| **Start trim later** (`trim_start`: the trim drag, Trim to Selection, Trim Start to Insertion, the retime squeeze) | The anchor shifts with the events (`anchor −= shift`). The controllers the trim hides then lie in `[anchor, 0)` and count (1.2) |
| **Start trim earlier** (trim back) | The anchor shifts with the events (`anchor += shift`). Revealed controllers play again, and a range `[anchor, 0)` that becomes empty adds nothing. A trim back to where the clip was restores the original effective state exactly |
| **End trim** | Unchanged |
| **Move** (in time, to another track or playlist) | Unchanged: the content travels whole |
| **Duplicate, copy and paste of whole clips** (`edit.copy_clips`, Alt-drag, `clip.loop` copies) and **copy of a range** (`copy_range`) | Before the copy drops the hidden events (ADR 0052 decision 17.10), the copy's `values` become its effective entry state, and its anchor becomes 0. So a copy sounds like its original |
| **Overdub merge** (`midi_take::merge`) | The existing clip's anchor shifts with its events (`+ shift`, `midi_take.rs:545-551`). The incoming take's entry state is not carried (a punch writes what it needs as events, ADR 0069 4.3 P3) |
| **Consolidate** (`consolidate_midi`) | The result's entry state is the first part's effective entry state at the range start. Every later part's effective entry state is written as controller events at that part's start tick in the merged sequence (section 3 orders them before the notes at that sample); the off-grid sample exactness of a later part's start is lost in a single clip, a stated limit |
| **Take join** (`takes_join`) | The joined clip keeps the left piece's entry state. The right piece's values are dropped where they equal the joined content's state at the join (the case after a split, which the join undoes), and otherwise written as controller events at the join tick |
| **Quantize, transpose, velocity, duration and other event edits** | The anchor does not move; hidden events stay untouched (ADR 0052 decisions 17.4 and 17.13) |
| **Any edit that maps every event tick through one function** (a retime or conform that rescales ticks) | The anchor is mapped through the same function |
| **Reverse** | Not offered for MIDI at 466bcd6e |
| **Undo, redo** | Restore the whole content, entry state included |

**Step clips (ADR 0070).** A step clip has an entry state like any MIDI clip; it is not derived from the pattern. Step clips refuse split and start trim (ADR 0070 5.9), so their anchor does not move; whole-clip copies keep it; `clip.to_steps` and `clip.to_notes` keep it, as they keep `sequence.ctrls`.

**The surface.** Entry state is derived data with no new surface: the piano roll and the controller lanes draw a clip's own events as today, and entry state is neither shown nor editable (open question 4).

**Files.**
- **MIDI file export** (`file.export_midi`, `clip_as_played`) and the **DAWproject export** (`io/dawproject_export.rs`) write a clip's effective entry state as controller events at the clip's start tick, before its notes at that tick, so another application hears the same start. Import (MIDI file, DAWproject) creates clips with the default entry state.
- **Clip presets or library items:** none exist at 466bcd6e (searched `crates/engine/src`).

### 3. Playback (E2, E3)

**3.1 The order at one sample**, for every clip that plays at that sample on the track:

1. every clip's note-offs and clip-end releases (today's first pass);
2. the effective entry state of each clip that starts at that sample, in playlist order;
3. every clip's controllers;
4. every clip's note-ons.

Items 2 and 3 before 4 are the change (D4). A note-off still comes before a note-on of the same pitch, and a clip-end release before the next clip's pedal-down, as today. The passes stay allocation-free.

**3.2 Where the entry state is applied.** At the clip's start sample, `clip.start`, sample-exact, not on the tick grid. A clip whose start falls between ticks (its grid start up to half a tick earlier, `grid_start`, `midi.rs:492-496`) still applies its entry state at `clip.start`, after the previous clip's end release there. For the clip-end release's supersession test (`midi.rs:423-437`), an entry value counts as a write at `clip.start`; a value at the releasing clip's end sample is not before that end, so it does not suppress the release, and the release then the entry value are sent in that order.

**3.3 Sent only where the destination differs.** The player keeps a **destination table** per destination: the value in force for every (channel, kind) carried, or *unknown*.
- **Owner and size.** For an internal instrument, the instrument slot's event table owns it (`mix/src/events.rs`), prepared by the plan compiler and retired with the instance as the note and pedal tables are. For an external destination, the external driver owns it per track (`playback/src/player/audio/external.rs`, beside `held`). Fixed size: 1,840 entries of an `i16` value and a known bit, about 4 KB per destination. No allocation, lock or log on the audio thread.
- **Updated** by every message of a kind carried that reaches the destination: clip controllers, entry states, chase messages and live input, in delivery order, so the last one delivered wins. For the switch pedals the table holds what the event table delivered, the maximum of the holders (`events.rs:23-27`). On an internal instrument the table is kept at the point where clip events enter the event table, before the MIDI effect chain, which is also where entry state enters (3.6).
- **Reset to unknown** on Stop, on a panic (All Notes Off, ADR 0062's C11), when the instrument is replaced (a new slot has a new table), when the track's MIDI output is rerouted, when an external port is reconnected, and on a Player replacement. After the CC 121 a locate sends to an internal instrument (E4), the kinds that Reset All Controllers resets are set to their reset values in the table (MIDI recommended practice RP-015: modulation 0, expression 127, pedals 0, pitch bend centered, channel pressure 0; RP-015 was not re-read for this record), and the others are kept.
- **The rule.** An entry value or a chase value is sent only when the table holds a different value or *unknown*. A clip's own controller events are always sent, as today.

**3.4 Locate, loop wrap, render start (E4).** The chase computes, at the position, per destination channel, for every kind carried, the last write on the track before the position, counting each clip's effective entry state as written at its start sample and each clip's own visible controllers at their samples (the clip-end release rule for pedals as today, `midi.rs:859-906`), and each clip's entry state also when the position is exactly its start. Destination channel: for an external destination, the recorded channel as its `MidiOutChannel` resolves it; for an internal instrument, channel 1 for every recorded channel, so the last write per kind wins as it does in continuous play. Then it sends, in channel and kind order (bank select CC 0 and 32 before program), every value that differs from the table (3.3):
- to an internal instrument after the CC 121 it sends today (open question 1 keeps it);
- to an external destination with no CC 121 (open question 1), before the notes it restarts.
The chase still skips hidden events before each clip's anchor. A loop wrap is a jump and chases the same way.

**3.5 Clips on a track.**
- **Adjacent clips:** the left clip's releases, then the right clip's entry state, then its controllers and notes (3.1).
- **Overlapping clips** on one playlist: each clip's entry state applies at its own start; two starting at one sample apply in playlist order, so the later one wins.
- **Take lanes:** only the active playlist plays (`Track::clips`), so only its clips' entry states apply.
- **A gap between clips:** the state persists, as on hardware: nothing is reset at a clip's end except the pedals it leaves held (today's rule).
- **A loop inside a clip** (ADR 0019): the entry state applies once, at the clip's start; each cycle replays the clip's own events as today (open question 3).
- **Before bar 1 and the pre-count zone:** a clip that starts at a negative position applies its entry state there. Count-in controllers lie before anchor 0 and stay silent (ADR 0052 decision 8).

**3.6 Through the chain and the routing.**
- **MIDI effects** (ADRs 0057 and 0064): entry state enters where clip controllers enter, before the MIDI effect chain (`events.rs:838`), so an effect sees it as it sees a clip controller.
- **MIDI routing between tracks** (ADR 0065): what is routed is the source's chain output, so a source clip's entry state reaches the destination track like the source's clip controllers. Whether the destination's chase covers the source track's clips today was not traced (inferred): installment 3 tests it and makes it so.
- **Per-note controllers:** clips hold none (`Note` has no expression), and poly pressure is not carried; MPE from a hosted MIDI plug-in (ADR 0064) is that plug-in's output, not clip data.
- **Hosted, built-in and external instruments** receive the same messages; an instrument that ignores a controller ignores its entry value.
- **Live input** merges with playback in the event table: pedals as the maximum of the holders, every other kind last one wins (`events.rs:20-29`), confirmed by reading. Live messages update the destination table (3.3).

**3.7 Offline bounce** uses the same render path and order, so a bounce equals playback, at every block size.

### 4. What it costs

- **Bytes.** `EntryValue` is 8 bytes in memory (channel, kind tag and number, `i32` value); the file writes about 45 bytes of JSON per value. A clip split under a held pedal and a moved wheel carries 2 to 5 values; the worst case, every kind on every channel, is 1,840 values (about 15 KB in memory, 80 KB in the file). A clip that never needed one carries nothing and saves byte-identically to today.
- **Work at a clip start** (audio thread): folding the effective state is O(the clip's values + its controllers in `[anchor, 0)`) into a scratch table of 1,840 entries preallocated per strip, then at most 1,840 comparisons with the destination table. No allocation. A builder may cache the effective state in the plan instead; the bound is the same.
- **Work per locate:** today's chase already scans every controller of every clip on the track before the position; the entry states add each clip's values to that scan. Output: at most 115 messages to an internal instrument (one per kind, channel-blind) and at most 1,840 to an external destination.
- **The flood case on a 31.25 kbaud port.** A three-byte message takes 0.96 ms. The worst case, 1,840 messages, is about 1.8 s of output and fits the output queue (`QUEUE` 4096, `playback/src/player/midi_out.rs:27`); notes queued after it are late by that much. It needs a session whose clips write every kind on every channel. The rules that keep a real locate short: only kinds some clip on the track wrote are ever sent (no defaults are filled in), and only values that differ from the destination table (3.3). A session using sustain, mod wheel, bend and program on one channel sends at most 4 messages, about 4 ms. Whether to spread a burst is open question 5.

### 5. Accepted rules this changes

1. **ADR 0052 decision 17.1.** Quoted: "The rest is hidden: kept in the file, not played, not sent to an external output, not chased, not consolidated, not bounced." Replacement: "The rest is hidden: kept in the file, not played, not sent to an external output, not chased, not consolidated, not bounced. The one exception is a hidden controller of a kind ADR 0071 carries whose tick is at or after the clip's entry anchor: it sets the clip's entry state, which is applied at the clip's start (ADR 0071). Hidden notes never sound, and controllers before the anchor (a count-in's, decision 8) stay silent."
2. **ADR 0052 decision 17.5.** Quoted: "**Split stays a partition.** `split_clip` gives each half the notes on its side, as today; a split is a cut, not a trim (decided by the maintainer)." Replacement: the same, followed by "The right half's entry state is the state in force at the cut (ADR 0071, section 2)."
3. **ADR 0052 decision 17.10.** Quoted: "**A copy is a cut, not a trim.** `copy_range` (`crates/engine/src/edit.rs`) drops, for a clip that is not looped, the notes and controllers before the copied range's start". Replacement: the same, with "after first folding its hidden controllers at or after the entry anchor into the copy's entry state (ADR 0071, section 2), so a copy sounds like its original" added after "range's start".
4. **ADR 0039 A.5.** Quoted: "Comping adds no controller chase or reset: pitch bend, program and other controller state follow the resulting event stream, and a controller from the right take before the cut is not synthesized at the boundary." Replacement: "Comping adds no controller reset. Each right piece starts with its entry state (ADR 0071): the controller state its own take had in force at the cut, applied at the boundary sample after the left piece's releases. Nothing from the other take is synthesized." Its test `midi_boundary_preserves_pitch_bend_and_program_stream_semantics` then asserts the right piece's entry state.
5. **ADR 0043 (hardware sync):** nothing. Clock, transport and Song Position messages are unaffected; a chase to an external port that also carries clock goes out with the block's messages, as clip events do today.
6. **ADR 0062 (the lifecycle):** no phase or cell changes; Stop and a panic reset the destination tables (3.3).
7. **ADR 0065 (MIDI routing):** no rule changes; installment 3 makes the destination's chase follow what its routing plays (3.6).

### 6. Known limits

- A locate cannot rebuild a note whose key was released before the locate point while a pedal still held it: the chase restores the pedal, not the released note.
- An internal instrument receives every channel on channel 1, so two channels' values of one controller meet there as they do in continuous play.
- An edit adopted while playing (Undo included) releases notes but does not send controllers (`mix/src/strip.rs:235-242`): a changed entry state is heard from the next clip start, locate or wrap.
- A clip trimmed earlier than its anchor (the right half of a split, trimmed back) applies its entry values at its new start, ahead of the cut where they were in force.
- A clip an older build trimmed keeps its hidden controllers silent until its next start trim or split (1.3).
- Consolidate turns later parts' entry states into events on the tick grid (section 2).
- A sostenuto applied as entry state holds the notes keyed when it is applied; a program applied at a clip start reloads the sound where the instrument does so (only when it differs, 3.3).

## Installments

Each lands alone with the full local gates. Tests are device-free; external destinations use the fake external output; instruments use a fake that logs every message with its offset.

| # | What | A user can test | Tests |
|---|---|---|---|
| 1 | **Same-sample order** (3.1 without item 2): controllers before note-ons at one sample, for internal and external destinations, in playback and bounce | Import a MIDI file whose tracks set a program at tick 0: the first note plays the right sound | `controllers_precede_note_ons_at_one_sample`; `a_program_change_at_a_clip_start_applies_to_its_first_note` (internal and fake external); `note_offs_and_clip_end_releases_still_come_first`; `same_sample_order_is_identical_at_block_sizes_1_32_97_512_1024`; `bounce_keeps_the_same_sample_order` |
| 2 | **Entry state**: the model and marker (section 1), every edit of section 2, the destination tables (3.3), application at a clip's start (3.2, 3.5, 3.6) for internal and external destinations, MIDI and DAWproject export | Split a clip under a held pedal: the right half still rings. Trim a clip's start past its program change: it keeps the program. Copy the trimmed clip: the copy sounds the same | `a_session_without_entry_state_plays_as_before` (the event logs of the existing fixtures equal the base's, apart from installment 1's order); `entry_state_round_trips_and_is_not_written_when_empty`; `the_midi_entry_state_need_warns_an_older_build`; `a_split_under_a_held_pedal_keeps_the_pedal_down_in_the_right_half`; `a_start_trim_past_a_program_change_still_applies_it_at_the_clip_start`; `a_trim_back_restores_the_original_entry_state`; `a_count_in_controller_before_the_anchor_stays_silent`; `a_copy_of_a_trimmed_clip_plays_like_the_original`; `an_edit_that_maps_ticks_maps_the_anchor`; `consolidate_keeps_each_part_s_entry_state`; `a_join_after_a_split_drops_the_redundant_entry_state`; `undo_restores_entry_state`; `entry_state_follows_the_previous_clip_release_at_an_off_grid_start` (a clip start at 96,010 at 48 kHz and 120 BPM); `entry_values_are_sent_only_where_the_destination_differs`; `the_destination_table_resets_on_stop_panic_instrument_replacement_reroute_and_reconnect`; `entry_state_reaches_a_fake_external_destination`; `entry_state_enters_before_the_midi_effect_chain`; `overlapping_clips_apply_entry_state_in_playlist_order`; `a_looped_clip_applies_entry_state_once`; `entry_state_playback_is_identical_at_block_sizes_1_32_97_512_1024`; `bounce_equals_playback_with_entry_state`; `midi_export_writes_entry_state_at_the_clip_start`; `step_clip_conversion_keeps_entry_state` |
| 3 | **The per-channel chase** (3.4) for internal and external destinations, routed destinations included | Locate into the middle of a hardware synth's clip: the synth gets the clip's program, mod and pedal | `a_locate_into_a_clip_chases_per_channel_on_an_external_destination`; `two_channels_keep_their_values_on_an_external_destination_after_a_locate`; `an_internal_chase_equals_continuous_play_across_channels`; `a_locate_chase_counts_entry_states`; `a_locate_sends_only_differing_values`; `a_locate_burst_is_bounded_by_the_kinds_written`; `a_loop_wrap_chases_like_a_locate`; `a_routed_destination_chases_its_source_clips` |

ADR 0069's U1b needs all three: installment 1 for the events a punch writes inside a merged clip, installment 2 for the take's and the resumed piece's entry state, installment 3 for a locate inside and after a punch.

## Open questions (defaults chosen by what a musician expects)

1. **Reset All Controllers at a locate.** Default: an internal instrument still gets CC 121 before the chase, as today; an external destination does not (hardware may reset things the session never set), and gets only the values that differ. Stop sends what it sends today.
2. **Audition.** Default: starting playback inside a clip, from the piano roll or anywhere, is a locate and chases; auditioning single notes from the piano roll or a pad sends no entry state.
3. **A loop inside a clip.** Default: the entry state applies once, at the clip's start; cycles replay the clip's own events, as a hardware loop would.
4. **Show the incoming state.** Default: not shown. Alternative: a controller lane draws the incoming value as a dim stub at the clip's left edge.
5. **Spread a chase burst on an external port.** Default: no; only values that differ are sent, back to back, before the block's notes.

## Related

ADR 0052 (decisions 8, 17), ADR 0039 (A.5), ADR 0019 (clip loops), ADR 0069 (punch recording, its 4.3 depends on this record), ADR 0070 (step clips), ADR 0057 and 0064 (MIDI effects), ADR 0065 (MIDI routing), ADR 0062 (the lifecycle), ADR 0043 (hardware sync), ADR 0023 (compatibility markers). Issue #745.
