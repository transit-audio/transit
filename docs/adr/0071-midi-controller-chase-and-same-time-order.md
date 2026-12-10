<!-- transit-index
title: MIDI controller chase and same-time order: at one sample, note-offs and clip-end releases come first, then controllers (bank select, then program, then the rest), then note-ons; on a locate, a wrap and a start of playback the chase sends, per channel, the last write before the position in the track's visible content, to internal and external destinations, bank and program together; nothing else changes
-->
# ADR 0071: MIDI controller chase and same-time order

- **Status:** proposed 2026-12-10, revision 2, a smaller design after the judging round; not built. Revision 1 proposed controller state stored on each clip ("entry state"); it is withdrawn (History).
- **Date:** 2026-12-10
- **Implementation:** not started. Installments in the Installments section.
- **Reopen when:** the maintainer asks for the narrow split fix named in question 1; clips gain per-note controllers (MPE or note expression); an external device is found to misbehave on a chase burst.

## Context

Facts read at `main` 466bcd6e; paths are under `crates/` unless named. *Observed* means read in the code; *inferred* means not traced. No defect below was reproduced by a run; the judging round confirmed D1 to D4 by reading.

### How playback treats controllers today (observed)

- **Clip events per block** come from `visit_clip_events` (`mix/src/midi.rs:372-482`) in two passes: first every clip's note-offs and clip-end pedal releases, then, clip by clip, the clip's note-ons followed by its controllers. `sorted_events` (`:50-75`) sorts by sample offset and keeps that traversal order at one offset.
- **Clip-end release:** a pedal (sustain, sostenuto, soft, hold 2) that a clip leaves held is released at the clip's end, unless another clip wrote that pedal later (`midi.rs:414-442`).
- **The chase** (`chase_controllers`, `midi.rs:851-917`) runs when the position jumps (a locate, a loop wrap) or a strip starts (`mix/src/active.rs:425-434`, `strip.rs:239-241`, `lib.rs:938`), and only for an internal destination. It sends CC 121, then, for each controller number, pitch bend, channel pressure and program, the last value any clip on the track wrote before the position. It keeps one slot per kind for all channels (`:861`) and chases a pedal up when the clip that wrote it ended before the position (`:901-906`). It skips poly pressure (`:877`) and hidden events (`:871`), and sends in slot order: CC 0 to 127, then bend, pressure and program.
- **The instrument path is channel-blind:** a clip controller reaches the instrument as a channel-1 message (`midi.rs:192-214`).
- **An external destination** gets clip events on resolved channels. On a jump or a start, only the sounding notes are restarted; there is no controller chase (`mix/src/external_midi.rs:49-69`; `playback/src/player/audio/external.rs:189-208`).
- **Hidden events** (ADR 0052 decision 17) neither play nor chase. A start trim hides events (`engine/src/edit.rs:70-103`). A split of an unlooped clip is a partition that drops the right half's earlier events (`split_clip`, `edit.rs:35-69`; decision 17.5).

### The defects

| # | Defect | Case | Cause | This record |
|---|---|---|---|---|
| D1 | A split under a held pedal loses the pedal in the right half | A clip holds sustain from bar 1 to bar 8; split it at bar 4. From bar 4 the pedal is up | The left half's end releases it (`midi.rs:414-442`); the partition dropped the right half's pedal-down (`edit.rs:56-66`) | Not fixed: a known limit (C3) |
| D2 | A start trim past a program change, bend or controller loses it | Trim a clip's start past its tick-0 program change. It plays with the track's previous program | Hidden events neither play nor chase (`midi.rs:449, 871`) | Not fixed: a known limit (C3) |
| D3 | A locate on an external destination sends no controller state | A hardware synth clip sets program 5 and mod 80 at bar 1; locate to bar 3. The synth keeps what it had | Only notes are chased (`external_midi.rs:49-69`) | Fixed (C2) |
| D4 | Note-ons precede same-sample controllers | An imported MIDI file sets program 30 and plays a note at tick 0. The note attacks with the previous program | One clip's pass emits note-ons before controllers (`midi.rs:401-479`); the chase sends only writes strictly before the position (`:896-901`) | Fixed (C1) |

### What the incumbent DAWs document

These were read from the vendors' help pages and manuals for this record; quotes and links are in the project's research notes.
- One incumbent documents a chase by event type (notes, sustained notes, program change, pitch bend, three groups of controllers, aftertouch), on playback start and on a cycle jump, with optional reset messages before it.
- A second documents a chase of events that can optionally reach controllers outside the part under the cursor.
- A third documents a chase of notes only.
- None documents any of these: controller state stored per clip; anything for controllers at a split or a trimmed start; a reset at a region's end; controller state at punch edges; the order of a controller and a note at one position. One documents that a bank select is sent before its program change.
- A user of another DAW reports the same split loss as D1. This is a secondary report, not read first-hand.

## Decision

### C1. Same-time order

At one sample position, for the clips that play there on a track:

1. every clip's note-offs and clip-end releases (today's first pass);
2. every clip's controllers: first bank select (CC 0, then CC 32), then program changes, then every other controller in its stored order;
3. every clip's note-ons.

A note-off still precedes a note-on of the same pitch, and a clip-end release still precedes the next clip's pedal-down, as today. The order holds for internal and external destinations, in playback and in every render, and stays allocation-free.

**This change is deliberate.** Existing material with a controller and a note on one tick will play differently: a program change, bend or pedal-down at a note's tick now reaches the instrument before that note instead of just after it. That is the order a musician means when the two share a position, and the order a MIDI file implies. A session that relied on the old order (a bend meant to start just after an attack, written on the attack's tick) must move the controller one tick later.

### C2. Chase

On a locate, a loop wrap and a start of playback (including a render's start), for each track:

- **The value per kind** is the last write before the position in the track's visible content, along the timeline: the state that playback from the session start would have at that position. This covers a loop wrap too (the state before the loop start on the timeline), as the incumbent that documents a cycle-jump chase does. A pedal from a clip that ended at or before the position is chased up, as today. Hidden events do not chase: ADR 0052 decisions 8 and 17 stand unchanged.
- **Kinds:**
  - each controller number, except the parameter-number controllers CC 6, 38 and 96 to 101 (a data-entry value sent without its parameter selected first would be written into whatever parameter the device has selected) and the channel mode messages CC 120 to 127 (commands, not state);
  - pitch bend, channel pressure and program.
  - Poly pressure is not chased, as today. Today's chase does send CC 6, 38, 96 to 101 and 120 to 127 when a clip holds them; leaving them out is a change.
- **Per channel.**
  - *External destination:* per destination channel, meaning the recorded channel as the track's MIDI output resolves it. The value is the last write in time among the recorded channels that resolve there.
  - *Internal instrument:* every channel resolves to channel 1, as in continuous play, so the last write in time per kind wins. This is today's single slot, which already equals continuous play on the channel-blind instrument path.
- **Bank and program as one group.** On each destination channel where a program is in force, the bank select values in force (CC 0, then CC 32, each if written) are sent immediately before the program. Bank select is never chased without its program: a bank select written with no program after it is not chased.
- **Order and destinations.**
  - An internal instrument gets CC 121 first, as today, then the values.
  - An external destination gets no CC 121 (question 2). It gets the values at the block's first sample, before the block's own events and before the notes the chase restarts.
  - A muted external track sends no chase, as it sends no notes.
  - Values are sent in channel order. Within a channel: bank and program, then the controllers in number order, then pitch bend and channel pressure.
- **Only what the content writes.** Nothing is chased that no visible event on the track wrote before the position. No default values are filled in.

**Burst size on an external port.**
- Per channel, the chase sends at most one message per kind the track's content writes. That is at most 115 kinds (112 controllers, bend, pressure, program) plus two bank selects: 117 messages per channel, 1,872 for 16 channels.
- A three-byte message takes 0.96 ms on a 31.25 kbaud port, so the theoretical worst case is about 1.8 s. It fits the output queue (`QUEUE` 4096, `playback/src/player/midi_out.rs:27`) and delays the notes behind it by that much. It needs content that writes every kind on every channel.
- A track with sustain, modulation, bend, program and bank on two channels sends 12 messages, about 11.5 ms.
- No pacing is added: the burst is bounded by what the content writes, and a real session's burst lasts a few milliseconds.

### C3. Nothing else changes

- No state is stored on clips.
- Clip ends release held pedals, as today.
- Splits, trims, copies, comp cuts and every other edit behave as today.
- ADR 0052 decisions 8 and 17 and ADR 0039 A.5 stand unchanged.

**Known limits that stay.** The incumbents document nothing for either of the first two.

- **D1, a split under a held pedal:** the right half plays with the pedal up from the cut. Workaround: draw a pedal-down at the right half's first tick, or move the pedal event so the half that needs it contains it.
- **D2, a start trim past a controller or program:** the trimmed clip plays with the state in force on the track. Workaround: draw the value at the clip's first tick, or trim less.
- **Released notes after a locate:** a note already released under a pedal before the locate point is not rebuilt. The chase restores the pedal, not the released note.
- **Channels on an internal instrument:** every channel arrives on channel 1, so two channels' values of one controller meet there, as in continuous play.
- **Edits while playing:** an edit adopted while playing (Undo included) releases notes but does not chase (`mix/src/strip.rs:235-242`). The change is heard from the next controller event, locate or wrap.
- **Routed destinations:** what a routed destination (ADR 0065) is chased with was not traced. C2 covers each track's own content.

## Installments

Each lands alone with the full local gates. Tests are device-free; the external destination is the fake external output; the instrument is a fake that logs every message with its offset.

| # | What | A user can test | Tests |
|---|---|---|---|
| 1 | **C1**, same-time order, in playback and every render | Import a MIDI file that sets a program at tick 0: the first note plays the right sound | `controllers_precede_note_ons_at_one_sample`; `bank_select_then_program_then_other_controllers_at_one_sample`; `a_program_change_at_a_clip_start_applies_to_its_first_note` (internal and fake external); `note_offs_and_clip_end_releases_still_come_first`; `same_sample_order_is_identical_at_block_sizes_1_32_97_512_1024`; `bounce_keeps_the_same_sample_order` |
| 2 | **C2**, the chase for internal and external destinations | Locate into the middle of a hardware synth's clip: the synth gets the clip's program, modulation and pedal | `a_locate_into_a_clip_chases_controllers_on_an_external_destination`; `playback_start_chases_an_external_destination`; `a_loop_wrap_chases_like_a_locate`; `two_channels_chase_separately_on_an_external_destination`; `channels_resolved_to_one_output_channel_chase_the_last_write`; `an_internal_chase_equals_continuous_play_across_channels`; `the_chase_sends_bank_and_program_together_in_order`; `a_bank_select_without_a_program_is_not_chased`; `the_chase_skips_hidden_events_and_count_in_controllers`; `the_chase_skips_parameter_number_and_channel_mode_controllers`; `a_pedal_from_an_ended_clip_chases_up`; `a_muted_external_track_sends_no_chase`; `the_chase_burst_is_bounded_by_the_kinds_written`; `chase_is_identical_at_block_sizes_1_32_97_512_1024`; `bounce_equals_playback_with_the_chase` |

ADR 0069's U1b needs installment 1. Installment 2 makes its locates correct on external destinations.

## Questions for the maintainer (defaults chosen by what a musician expects)

1. **D1 and D2: a narrow fix later, or expected behavior?** Default: accepted as known limits, since the incumbents document nothing and a secondary report shows the same loss elsewhere. Named here but not designed: a split could write one pedal-down at the right half's first tick when the pedal is down at the cut (one visible, editable event, at tick resolution).
2. **CC 121 on an external destination before a chase.** Default: no. An internal instrument keeps it, as today.
3. **Chase kinds.** Default: every kind C2 lists. Alternative: leave the pedals out of the chase on external destinations (one incumbent reportedly skips pedal-type controllers in its chase).

## History: the withdrawn designs

- **Revision 1: entry state stored on each clip.** Per-channel values and an anchor, applied at the clip's start sample, with per-destination comparison tables and a rule for every edit. Withdrawn after its judging round, which found:
  - on an off-grid clip start, the clip's first event could still precede the entry state;
  - a split's release-then-entry pair still cut sustained voices;
  - suppressing unchanged values lost pedal ownership, and lost bank select with its program;
  - values sorted per channel lost the order of writes across channels;
  - one comparison point could not represent routed, shared or effect-transformed destinations;
  - consolidate lost releases.
  Two designs in a row drew long finding lists. The simpler rule and what the incumbents agree on (a chase on start and jump, nothing at clip edges) replace them.
- **Writing controller events at the edges only** (ADR 0069 revision 4) and **deriving all state in the chase from hidden content** were compared in ADR 0069's revision 5 section. Neither is used here.

## Related

ADR 0052 (decisions 8, 17), ADR 0039 (A.5), ADR 0069 (punch recording; its 4.3 depends on C1), ADR 0065 (MIDI routing), ADR 0043 (hardware sync: clock and transport messages are unaffected). Issue #745.
