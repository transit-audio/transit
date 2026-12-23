<!-- transit-index
title: MIDI controller chase and same-time order: at one sample, note-offs and clip-end releases come first, then controllers (bank select, then program, then the rest), then note-ons; on a locate, a wrap and a start of playback the chase sends, per channel, the last write before the position in the track's visible content, to internal and external destinations, bank and program together; nothing else changes
-->
# ADR 0071: MIDI controller chase and same-time order

- **Status:** accepted 2026-12-11; proposed 2026-12-10 and judged settled 2026-12-10 after three rounds, its final findings corrected; the maintainer answered all three questions on 2026-12-11 (see Questions for the maintainer); not built.
- **Date:** 2026-12-10
- **Implementation:** not started. Installments in the Installments section; installment 2 waits for no decision, only its turn in the table's order.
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
2. every clip's controllers: first bank select (CC 0, then CC 32), then program changes, then every other controller except polyphonic key pressure, in its stored order;
3. every clip's note-ons;
4. every clip's polyphonic key pressure, which belongs to a sounding note and so follows the note-ons.

Amended 2026-12-11: step 4 is new, and step 2 excludes polyphonic key pressure. A note whose on and off fall on one sample keeps on-then-off, and both sit with the note-ons. Within each step, a rack's clips follow the member's own.

A note-off still precedes a note-on of the same pitch, and a clip-end release still precedes the next clip's pedal-down, as today. The order holds for internal and external destinations, in playback and in every render, and stays allocation-free.

**This change is deliberate.** Existing material with a controller and a note on one tick will play differently: a program change, bend or pedal-down at a note's tick now reaches the instrument before that note instead of just after it. That is the order a musician means when the two share a position, and the order a MIDI file implies. A session that relied on the old order (a bend meant to start just after an attack, written on the attack's tick) must move the controller one tick later.

### C2. Chase

On a locate, a loop wrap and a start of playback (including a render's start), for each **destination**: an internal instrument, or an external port and destination channel.

- **The value per kind** is the last write before the position along the timeline, in the visible content of every track that reaches the destination and is heard there: the state that playback from the session start would have at that position. A loop wrap uses the state before the loop start on the timeline, as the incumbent that documents a cycle-jump chase does. A pedal from a clip that ended at or before the position is chased up, as today. Hidden events do not chase: ADR 0052 decisions 8 and 17 stand unchanged.
- **Kinds:**
  - each controller number, except the parameter-number controllers CC 6, 38 and 96 to 101 (a data-entry value sent without its parameter selected first would be written into whatever parameter the device has selected) and the channel mode messages CC 120 to 127 (commands, not state);
  - pitch bend, channel pressure and program.
  - Poly pressure is not chased, as today. Today's chase does send CC 6, 38, 96 to 101 and 120 to 127 when a clip holds them; leaving them out is a change.
- **Channels as the destination hears them.** A write counts on the channel it reaches: for an external destination, the recorded channel as the track's MIDI output resolves it; for an internal instrument, channel 1 for every recorded channel, because the instrument path drops the recorded channel (`mix/src/midi.rs:192-214`). So the value per kind is the last write in time across every recorded channel that reaches that destination channel.
- **Shared external destinations.** Two tracks on one port and resolved channel form one destination: the value sent is the last write in time across every such track, sent once. A muted track, or a track excluded by another track's solo, contributes nothing and sends nothing in the chase, release-valued controllers included.
- **The clip-end release agrees with the chase.** Today the clip-end release's supersede test compares writes on the same recorded channel (`midi.rs:423-439`), while the instrument hears every channel as one. *Case:* clip A holds sustain on recorded channel 1; an overlapping clip B presses sustain later on channel 2; A ends first. A's release passes the test, reaches the instrument and releases B's pedal too, yet a locate after A's end chases B's pedal down. The fix, in installment 1 with the same-time order (both are rules for what goes out at one sample): the supersede test compares writes that reach the same destination channel (every channel for an internal instrument, the resolved channel for an external destination). Continuous play and the chase then agree.
- **Bank and program as one group.** On each destination channel where a program is in force, the bank select values in force (CC 0, then CC 32, each if written) are sent immediately before the program. Bank select is never chased without its program: a bank select written with no program after it is not chased.
- **Order.** Per destination channel, in this fixed order: pedals, then bank and program, then pitch bend, then channel pressure, then the other controllers by number.
  - An internal instrument gets CC 121 first, as today, then the values, all before the block's own events.
  - An external destination gets no CC 121 (question 2).
- **Only what the content writes.** Nothing is chased that no visible event wrote before the position. No default values are filled in.

**Burst size and the shared output ring.**
- **Per destination channel:** at most one message per kind, so at most 115: 112 controllers (bank select included), pitch bend, channel pressure and program. **Per port** (16 channels): at most 1,840 messages. **Session-wide**: 1,840 per port in use.
- **Time on the wire:** a three-byte message takes 0.96 ms on a 31.25 kbaud port, so a port's worst case is about 1.8 s. Ports send in parallel.
- **The ring.** External messages share one playback ring of 4,096 slots, of which 256 are reserved for releases (`playback/src/player/midi_out.rs:27-30, 117-125`). When it is full, a new non-release message is dropped and counted; a release can still use the reserve. Three ports' worst-case chases would not fit.
- **The rule: a fixed allowance per block.** On external destinations, a chase pushes at most 256 messages per block in all (the ring is shared by every port), at the block's start, before the block's own events. What does not fit continues at the start of the following blocks in the fixed order above. The release reserve is never used by a chase: chase messages are ordinary messages.
- **Continuation state** is kept per destination channel: a cursor into the fixed order, the jump position, and a bit per kind marking kinds playback has sent since the jump. It is fixed state with no allocation. A new jump (locate, wrap or start) resets it and restarts the chase, a wrap arriving mid-continuation included; Stop retires it.
  - A pending value whose kind playback has since sent is skipped. Bank and program stay one group here too: a program sent by playback while its chase group is pending cancels the whole group, so no bank select is left without its program.
  - A pending chase never sends a value from a track that has since become muted or solo-excluded.
- **What it costs, stated exactly.** The ring holds 3,840 ordinary messages (4,096 less the 256-slot release reserve). Without a chase, an ordinary message is dropped (and counted) when a block's ordinary messages plus the backlog the consumer has not yet taken exceed 3,840. With a chase in progress, that happens when they exceed 3,584 (3,840 less the 256-message allowance), and the backlog may include earlier chase messages. This is today's full-ring behavior, dropped and counted, reached slightly sooner; releases keep their reserve. A session's largest possible chase, 1,840 messages per port in use, takes `ceil(1,840 × ports / 256)` blocks to push: 8 blocks per port, about 43 ms with 256-frame blocks at 48 kHz. Each port still needs about 1.8 s on the wire for such a chase. Realistic sessions send tens of messages per locate: sustain, modulation, bend, program and bank on two channels is 12 messages, about 11.5 ms.
- An internal instrument receives at most 115 chase messages directly, not through the ring.

#### Proposed amendment 2026-12-22 (#888): a hardware track that becomes heard while playing

*Proposed, not accepted.* C2 chases on a locate, a loop wrap and a start. It adds a fourth occasion, for external destinations only: a hardware track that was silent (muted or soloed out by any rule of ADR 0058 decision 6, or not a hardware track until now) and is heard from a position on, whatever caused it.

- **What is chased:** the destination channels the track wrote before that position, with C2's value per kind (the last write across every heard track that reaches the destination), order, allowance per block and continuation. Other channels of the port, and other ports, get nothing.
- **Quiet, as a loop wrap:** a value the port was last sent is not sent again. The exception: when the opening takes over a locate's or a start's chase that has not finished, that chase's remaining values are sent whether the port has them or not, as the jump would have sent them.
- **Notes (maintainer's ruling, 2026-12-22):** a note whose onset occurred while muted remains silent when the track becomes audible midway through that note. The required instrument state is restored before the next eligible note, and no note-on is synthesized for an onset suppressed by mute. This holds for the track's Mute, its automation, a Solo released, a group's and a VCA's Mute alike, and for a track that was not a hardware track until now. An onset on the first silent sample is silent, one on the first heard sample plays. A note that began while the track was heard is not touched by the silence: nothing is sent when it is silenced or heard again, and its note-off goes out once, at its own end. A locate, a start and a loop wrap keep their own rule: they start the notes sounding across their position.
- **Ends:** a note that was not sent has no note-off. Of two notes of one pitch and channel, one sent and one not, the end of the unsent one is not sent either, so it does not cut the other short: which note an end belongs to is told by the sample it began at. When an edit or a tempo change has moved the notes meanwhile, a held note ends at the latest with the last note of its pitch the clips still sound there: late, never left on. Two overlapping notes of one pitch that were both sent are one sounding key at the instrument, as they always were: each sends its own note-off, and what the first of them ends is the instrument's choice.
- **The track that became heard pays, not its neighbors.** Everything else due on the port goes first, and a restoration message is handed to the port only when nothing is on its wire. A neighbor's message is therefore behind at most the one message already leaving (0.96 ms on a 31.25 kbaud port), is never withheld for the opening's sake, and keeps its order against the neighbor's other messages. The opened track's own notes wait for their channel's state, and that track's later messages wait behind them: late within C2's bound, else withheld and reported, as after a locate.
- **A block is played in parts,** cut where a hardware track's silence changes inside it, at most eight. The limit is shared and counts places, not tracks: the different samples of the block where the silence of any hardware track changes (a group's Mute that silences many members at one sample is one). A block is cut at the first seven. A limit for each track would need a walk of all tracks per change. All parts draw on the one allowance of messages and reading; the walk of the tracks' clips and the look at who is silent run once a part, so at most eight times an uncut block's. After the seventh cut a track that is silenced still falls silent on time, and one that becomes heard after missing anything in its silence does so late: its notes that begin from there to the block's end are withheld and reported, and the next block restores its state and plays it.
- **A chase already pending on the port** is taken over from the new position with what it still owes. A port never has more than one.
- **Shared channel:** two tracks on one port and channel share one instrument state; that is the nature of MIDI, not a choice of the chase. A neighbor's note goes out on time and plays on whatever state the channel has at that moment: while the opening's state is leaving, part of it may be in force. The chase restores the state of the track that became heard; where its program or a controller is the later write, the other tracks on that channel play on it from then on, as they would had the track never been silent. A value a neighbor writes after the opening stands, and the older one does not follow it. A bank select and program change group is one indivisible unit on its channel. A neighbor's bank select or program on the same channel, playback's or live, waits for the opening's whole group, and everything that arrives later on that channel, whichever track it is of, waits behind it: late, never on the wrong bank. The group then goes ahead of everything else the opening owes, so the wait is bounded by what was already due ahead of the program on that wire: the message leaving, every group owed on its channel, and each note of the opened track that was due before the program and needs an earlier group. Nothing due after it on its channel goes first; what other channels have due meanwhile keeps its time and adds its own. A group is at most five messages of 14 bytes (the bank that selected the program, the program, the bank latched since). On a DIN port (320 us a byte) a message on the wire and a full group take 5.44 ms; with one such note 6.40 ms, with three 8.32 ms; two full groups and one note take 10.88 ms; the usual group of 8 bytes and no note, 3.52 ms. A second group is kept only when a note between the two needs the first. A neighbor's program can therefore go more than 6 ms late: it is late, never withheld, and so are the neighbor's notes behind it. No limit makes any of it leave faster. A note of the opened track that would start more than 6 ms late is withheld and adds nothing. A note of the opened track that still waits for its own state when a later program leaves is withheld and reported. **Other channels:** a neighbor on another channel never has more than the message already on the wire ahead of it because of an opening, also while a group or a program that waited for it is leaving.
- **What is owed is bounded.** A track silenced and heard again faster than its state leaves owes each value once: a newer one replaces the older, unless a waiting message between the two needs it. Past 4,096 values on one port the notes that keep older ones are withheld and reported.
- **A track that leaves its port** gives the state another opened track there waits for to that track, on the channels its output can play. A pedal held down (sustain, sostenuto, soft, hold 2; value 64 or more) is dropped instead: only the track that wrote it would lift it, and it plays elsewhere now.
- **A restoration the ring refused** counts as not told: the notes of the tracks that depend on it are withheld and reported, and their state is chased again in the next part.
- **What a sounding note may notice:** the restored state can reach a channel where notes sound, of a neighbor or of the track itself (a note it held on through the silence). A sustain pedal restored up ends notes the pedal held, as it would have at its own time; whether a program change cuts, changes or leaves a sounding note is the synth's choice, and is on the hardware checklist.
- **A track moved to another port or channel while playing** is chased at the new place, on the same terms, and starts no note there. A note sounding at the move was heard, so this is not the case of a suppressed onset: it ended at the old place, and its note-on belongs there. One whose onset was silent stays silent at the new place too.
- **The place changes with the plan.** Control writes each plan's destinations down before it publishes the plan, and the audio side announces the plan it plays in the ring its events use. The output changes a track's port or channel there and nowhere else while playing: what was pushed before the announcement plays at the old place, what follows it at the new one, and control being early or late changes nothing. The old place gets the note-offs and pedals it is owed at the instant of the change, and no All Notes Off, since another track may play the channel. While stopped, what control asks for holds at once. Rejected: naming the intended port in every event (the output would still hold two truths and lose the old plan's notes while they disagree), and the audio side as the only source of the destination (a port is a name, and live echo needs one with no plan playing).
- **More ports than are chased at once** (64): the tracks on a port that found no room stay silent, their notes withheld and reported, until another port's chase ends and theirs begins, whichever of its tracks asks, one with no controllers of its own included. This holds for a locate, a loop wrap and a start too.
- **More hardware tracks than the output serves** (256): a track past them sends nothing, its notes are reported, and what it wrote is not counted as any channel's state.
- **Live input that is not sent changes nothing.** What is played on a silent track (but for the end of a key or pedal that was sent, and a controller's return to rest) neither replaces a value owed nor waits nor holds a note back. The key-up of a key pressed in the silence is not sent either, so it does not end a clip's note of that pitch. The same rule decides what of the input still waiting goes when its live route ends.

Known limits of this amendment:

- **Live notes do not wait for the state.** Only the notes of clips wait for what an opening restores. A key played within the few milliseconds after an unmute can sound on the state the channel had before. Live playing is never held for alignment.
- **A live bank select on either side of a group.** A bank select played live that has already gone out when an opening's group leaves is replaced by the group's: a live program that follows it selects from the group's bank. A bank select that arrives while the group is owed waits for it and is safe.
- **A sustain pedal across the unmute.** The press of a sustain pedal (CC 64) in the silence is not sent, but its pedal-up after the unmute is, and can lift the pedal the opening restored for a clip. A live pedal-up lifts a clip's pedal on a track that was never muted too.
- **A program chosen by hand while muted is dropped.** Live input on a silent track selects nothing, and nothing remembers it: after the unmute the instrument has the program the clips wrote, or, if they wrote none, the last one that was sent.

### C3. Nothing else changes

- No state is stored on clips.
- Clip ends release held pedals, as today.
- Splits, trims, copies, comp cuts and every other edit behave as today.
- ADR 0052 decisions 8 and 17 and ADR 0039 A.5 stand unchanged.

**Known limits that stay.** The incumbents document nothing for either of the first two.

- **D1, a split under a held pedal** (accepted as a known limit for v0.8.0, 2026-12-11; the narrow fix is tracked for v0.8.1): the right half plays with the pedal up from the cut. Workaround: draw a pedal-down at the right half's first tick, or move the pedal event so the half that needs it contains it.
- **D2, a start trim past a controller or program** (accepted as a known limit for v0.8.0, 2026-12-11; retained as an explicit follow-up): the trimmed clip plays with the state in force on the track. Workaround: draw the value at the clip's first tick, or trim less.
- **The clip-end release in an exported MIDI file** (amended 2026-12-11): the clip-end release compares writes per destination channel and goes out on the recorded channel of the last write to that destination pedal. An exported MIDI file of an internal track therefore carries one release per pedal, not one per recorded channel: clip A holds sustain on channel 1, an overlapping clip B presses it later on channel 2, A ends first; the export has no CC 64 0 on channel 1, so a multitimbral receiver of the file holds channel 1's sustain. Playback on the instrument is right (one pedal, released at B's end).
- **Released notes after a locate:** a note already released under a pedal before the locate point is not rebuilt. The chase restores the pedal, not the released note.
- **Channels on an internal instrument:** every channel arrives on channel 1, so two channels' values of one controller meet there; the chase and, after installment 1, the clip-end release treat them the same way.
- **Edits while playing:** an edit adopted while playing (Undo included) releases notes but does not chase (`mix/src/strip.rs:235-242`). The change is heard from the next controller event, locate or wrap.
- **Routed destinations:** what a routed destination (ADR 0065) is chased with was not traced. C2 covers each track's own content.

## Installments

Each lands alone with the full local gates. Tests are device-free; the external destination is the fake external output; the instrument is a fake that logs every message with its offset.

| # | What | A user can test | Tests |
|---|---|---|---|
| 1 | **C1**, same-time order, in playback and every render, and the clip-end supersede test by destination channel | Import a MIDI file that sets a program at tick 0: the first note plays the right sound | `controllers_precede_note_ons_at_one_sample`; `bank_select_then_program_then_other_controllers_at_one_sample`; `a_program_change_at_a_clip_start_applies_to_its_first_note` (internal and fake external); `note_offs_and_clip_end_releases_still_come_first`; `same_sample_order_is_identical_at_block_sizes_1_32_97_512_1024`; `bounce_keeps_the_same_sample_order`; `a_clip_end_release_is_superseded_by_a_later_write_on_another_recorded_channel_on_an_internal_instrument` |
| 2 | **C2**, the chase per destination for internal and external destinations, shared external destinations, and the per-block allowance with its continuation | Locate into the middle of a hardware synth's clip: the synth gets the clip's program, modulation and pedal | `a_locate_into_a_clip_chases_controllers_on_an_external_destination`; `playback_start_chases_an_external_destination`; `a_loop_wrap_chases_like_a_locate`; `two_channels_chase_separately_on_an_external_destination`; `channels_resolved_to_one_output_channel_chase_the_last_write`; `an_internal_chase_equals_continuous_play_across_channels`; `the_chase_sends_bank_and_program_together_in_order`; `a_bank_select_without_a_program_is_not_chased`; `the_chase_skips_hidden_events_and_count_in_controllers`; `the_chase_skips_parameter_number_and_channel_mode_controllers`; `a_pedal_from_an_ended_clip_chases_up`; `muted_and_solo_excluded_tracks_send_no_chase` (release-valued controllers included); `two_tracks_on_one_port_and_channel_chase_the_last_write_across_tracks` (program 5 at bar 3 on one track, program 1 at bar 1 on the other: a locate to bar 4 leaves program 5); `a_chase_pushes_at_most_256_messages_per_block_and_continues_in_later_blocks`; `a_chase_never_uses_the_release_reserve`; `a_continued_chase_skips_kinds_playback_already_sent`; `a_program_sent_by_playback_cancels_its_pending_bank_and_program_group`; `a_pending_chase_sends_nothing_from_a_newly_muted_or_solo_excluded_track`; `a_wrap_mid_continuation_restarts_the_chase`; `stop_retires_a_pending_chase`; `the_chase_order_is_pedals_bank_and_program_bend_pressure_then_controllers`; `the_chase_burst_is_bounded_by_the_kinds_written`; `chase_is_identical_at_block_sizes_1_32_97_512_1024`; `bounce_equals_playback_with_the_chase` |

ADR 0069's U1b needs installment 1 (the same-time order and the destination-channel release test); installment 2 (the chase) makes locates correct.

## Questions for the maintainer (defaults chosen by what a musician expects)

1. **D1 and D2: a narrow fix later, or expected behavior?** Default: accepted as known limits, since the incumbents document nothing and a secondary report shows the same loss elsewhere. **Resolved 2026-12-11:** both are known limits for v0.8.0; the narrow D1 fix is tracked for v0.8.1 and D2 is retained as an explicit follow-up. Named here but not designed: a split could write one pedal-down at the right half's first tick when the pedal is down at the cut (one visible, editable event, at tick resolution).
2. **CC 121 on an external destination before a chase.** Default: no. An internal instrument keeps it, as today. **Resolved 2026-12-11:** no.
3. **Chase kinds.** Default: every kind C2 lists. Alternative: leave the pedals out of the chase on external destinations (one incumbent reportedly skips pedal-type controllers in its chase). **Resolved 2026-12-11:** yes, the chase covers pedals and every other kind C2 lists, to external hardware.

## History: the withdrawn designs and the judging rounds

- **Controller state stored on each clip** (revision 1: per-channel values and an anchor applied at the clip's start sample, with per-destination comparison tables and a rule for every edit). Withdrawn: an off-grid clip's first event could still precede it; a split's release-then-entry pair still cut sustained voices; suppressing unchanged values lost pedal ownership and bank select with its program; per-channel values lost the order of writes across channels; one comparison point could not represent routed, shared or effect-transformed destinations; consolidate lost releases.
- **Controller events at the edges only**, with playback unchanged: same-sample order and the missing external chase defeated it. **All state derived in the chase from hidden content**: it would make a count-in's hidden controllers sound (ADR 0052 decision 8) and still needs data for a punch.
- **Judging rounds** (2026-12-10). Round 1 withdrew stored clip state for this smaller design, which follows what the incumbents agree on: a chase on start and jump, nothing at clip edges. Round 2 put the chase per destination channel, with shared destinations and the clip-end release test by destination channel. Round 3 replaced a no-drop promise with the per-block allowance and its stated cost, and moved the release test into installment 1.

## Related

ADR 0052 (decisions 8, 17), ADR 0039 (A.5), ADR 0069 (punch recording; its 4.3 depends on C1), ADR 0065 (MIDI routing), ADR 0043 (hardware sync: clock and transport messages are unaffected). Issue #745.
