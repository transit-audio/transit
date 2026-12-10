<!-- transit-index
title: Punch recording: Record during a take punches out and playback continues; an Autopunch range of its own on the ruler, beside the cycle range, limits what a pass places (Logic's shape, decided 2026-11-17); the whole pass is captured and the range decides what is heard, so the lead-in and the tail stay hidden in the take; an armed track hears its input only inside the range; with Cycle on every lap's range is a take; one added lifecycle phase, RecordEnding, amends ADR 0062
-->
# ADR 0069: Punch recording: punch out on the fly, and Autopunch over a range

- **Status:** proposed 2026-12-10, revision 3 after two judging rounds (issue #745, milestone v0.8.0; the punch range's shape decided by the maintainer on 2026-11-17: its own range on the ruler beside the cycle range, Logic as the reference for recording workflow). Amends ADR 0062 (one added phase, section 9) and asks one wording change of ADR 0039 (section 8.3). Judged settled 2026-12-10; awaiting the maintainer's answers to the product questions listed in the record; not built.
- **Date:** 2026-12-10
- **Implementation:** not started. Installments in the Installments section. Most of the capture side exists: the plan's `punch` field (`crates/engine/src/io/recording.rs:97`), its use in placement coverage (`:845-870`), the MIDI cut (`crates/engine/src/midi_take.rs:217-222`), the live preview (`live_span`, `recording.rs:1234`) and their tests; only a production writer is missing (`Recording::new` sets `None`, `:140`; the host sets `self.punch = None` on every branch of `pass_plan`, `crates/ui-studio/src/host/recording.rs:151-183`).
- **Reopen when:** users ask for a punch that stops the transport at its end (a post-roll stop); users ask to hear their input during the lead-in by default; a hardware sync mode (ADR 0043) needs a punch state of its own; ADR 0039's recording-over-a-comp integration (its slice 2.5) changes how a pass's range is preflighted.

## Context

Facts read at `main` 5a6a13af; paths are under `crates/` unless named. *Observed* means read in the code or a cited page; *inferred* means not checked.

### Today

- **Record while recording stops the transport** (*observed*): ADR 0062's matrix gives C7 Record in Recording `STp!, deferred discarded` (`docs/adr/0062/tables.md`, row C7; `ui-studio/src/host/lifecycle/matrix.rs:361`). The user guide says so ("There is no punch out that keeps playing", `docs/user-guide.md`, Punching in while playing). MMC Record Exit also ends recording and stops playback (user guide, Transport from MIDI devices).
- **Record while playing punches in on the fly** at the playhead with no count-in and no pre-roll (`pass_plan`, `host/recording.rs:153-165`; ADR 0062's `RP punch`).
- **Record from a stop** starts at the cursor less the pre-roll when Pre/Post Roll is on (`lead_in`, `edit.pre_roll`, default two seconds, `crates/model/src/session.rs:577`), after a count-in when one is set (`count_in_for`); with Cycle on it loops the cycle range and stacks a take per lap until Stop or the lap limit (ADR 0026). Today the pre-roll is part of the take: the pass's start is the pre-roll's start (`record_start = from`, `host/recording.rs:181`).
- **Capture keeps everything; placement decides what is heard** (ADR 0052's one capture model: "a trimmed edge hides and never destroys"). ADR 0052 decision 18.5 (accepted, not built: slices 8 to 11) makes placement intersect each piece with the punch range itself, so "a punch never shows the lead", and removes the `edit.trim_to_fill_selection` call that could reveal it. The MIDI take builder already keeps a punch's range: a note-on outside it is not placed, a note held past its end ends at the edge, and a punch takes no pickups (`midi_take.rs:135-141, 217-260`; ADR 0052 decision 6).
- **Monitoring** (*observed*): a record-armed audio track hears its input when its Input Monitoring button is on, or when Audio > Monitor Armed Tracks is on and the transport is stopped or recording (`mix/src/strip.rs:98`); a switch crossfades input and clips over the 5 ms switch ramp (`mix/src/monitor_gate.rs`, #730). While playing without recording, an armed track plays its clips.
- **Inherited fields**: `EditState::quickpunch` and `record_mode` (from the engine's ancestry) are stored and unread; `options.quickpunch` is a retired command. They are not binding.

### What the incumbent DAWs document

- **Logic Pro** (archived 10.4 help, "Punch in and out of audio recordings", https://help.apple.com/logicpro/mac/10.4/en.lproj/lgcpb19bfd0d.html, read for this record): "The autopunch area is indicated by a red stripe in the middle third of the ruler"; it is set by dragging "the Punch In and Punch Out locators in the ruler"; "Drag the cycle area into the autopunch area to quickly match the autopunch area to the cycle range." With auto input monitoring on, "This setting allows you to hear the input signal only during the actual recording; before and afterward you'll hear the previously recorded audio on the track"; "If auto input monitoring is turned off, you can always hear the input signal." "Any audio input received before the punch-in or after the punch-out point streams through Logic Pro as usual, but is not recorded." With cycle mode, "On each cycle pass, only events or audio that falls within the area defined by the autopunch locators is recorded." Quick Punch-In: "recording occurs in the background from the moment you start playback." Only the archived page was read; the current guide's page returned navigation only.
- **Ableton Live** (Live 12 manual, Recording New Clips, https://www.ableton.com/en/live-manual/12/recording-new-clips/, read for this record): "The punch-in point is identical to the Arrangement Loop's start position", "The punch-out point is identical to the Arrangement Loop's end position", each with its own switch; "When you are recording into the Arrangement Loop, Live retains the audio recorded during each pass"; with a count-in set, "Live will not begin recording until the count-in is complete"; armed tracks are monitored by default ("auto-monitoring").
- **Where they agree**, as the issue states: a range on the ruler marks where recording happens; playback starts before it so the lead-in is heard; recording engages at the range start and disengages at its end while playback continues; Record during a take drops out and keeps playing. They differ on the range (Logic's own range, Ableton's loop brace); the maintainer chose Logic's.
- **Not established** (no page read says): what either does with a MIDI note held across a punch edge; whether either keeps the audio outside the range as a recoverable handle in the autopunch case (Logic's Quick Punch-In records in the background; whether its autopunch region can be extended was not read); where playback starts when Record is pressed with the playhead inside or after the range; whether either stops at the range's end.

## Decision

### 1. Punch out on the fly

1. **Record pressed while recording punches out and playback continues.** The pass's capture ends at the frame where the audio thread applies the record-off; the take is placed while the transport keeps playing (section 9's RecordEnding phase). This holds for every pass: an open pass, a cycle pass (the pass ends, the cycle keeps playing) and an Autopunch pass before its range ends.
2. **Stop** still ends the take and stops playback, as today.
3. **Punching in again** is Record while playing, as today: a new pass with its own pass identity and take number (ADR 0039 amendment 2026-12-06).
4. **MMC Record Exit** follows the Record button: it punches out and playback continues.
5. **The pass's end** is the latch-relative position, in session samples, of the output frame at which the audio thread applied the record-off, stored in `plan.end`; the audio cut and the MIDI cut both use that one end (#567's rule). *Observed:* that frame cannot be recovered today: `Player::samples_since(latch)` reads the current consumed-frame counter (`playback/src/player/device.rs`), so read three 256-frame blocks after an application at frame 96,000 it reports 96,768; and the record-off's receipt carries only its outcome (`Outcome::Applied`, `playback/src/action_lane.rs:39-64`). **Prerequisite (an engine change, installment U1):** the record-off's receipt returns its applied output frame, qualified by the pass's record-start ticket (through the receipt's result), and the host converts it to the latch-relative end with the same conversion `samples_since` uses. A receipt for another pass's ticket never sets this pass's end.
6. **Changed behavior,** named in the release notes with the warning triangle: "Record during a take now punches out and playback continues; Stop ends the take and stops."

### 2. The punch range

1. **Its own range.** `EditState::punch_range: Range` (empty means none) and `EditState::autopunch: bool`, saved with the session (`#[serde(default)]`), beside `loop_range` and `loop_playback`. The range floors at the session start (ADR 0052 decision 6). An older build ignores both fields; no `needs` marker, because an older build plays the session the same and only does not autopunch.
2. **Commands,** mirroring `transport.loop`: `transport.punch {start?, end?, enabled?}` ("Set Punch Range"; both ends or neither; an empty or reversed pair ordered, an empty one clears), `transport.punch_to_selection` ("Set Punch Range to Selection"), `transport.punch_to_cycle` ("Set Punch Range to Cycle"). Each changes the document only when something changes, so each change is one undo step and a no-op leaves none (as `transport.loop`, `crates/engine/src/cmd/transport.rs:44-75`).
3. **Turning Autopunch on with no range** sets the range from the timeline selection when there is one, else from the cycle range when one is set, else is refused with "Set a punch range first: drag in the ruler's punch strip." (section 7).
4. **Edits during a pass.** A punch range or Autopunch change while a pass is engaged (`record_engaged`) applies to the next pass; the engaged pass keeps the range it latched with (its plan's `punch`). The status line says "The punch range changes for the next take."

### 3. Where an Autopunch pass starts

With Autopunch on and a range `P = [p0, p1)`:

1. **From a stop, Cycle off:** playback starts at `S = max(session start, min(cursor, p0) − pre-roll)`, the pre-roll counted only when Pre/Post Roll is on; the count-in, when set, plays before `S` exactly as today (`count_in_for(S)`). The pass latches at `S`. So with the cursor before the range the lead-in starts at the cursor; with the cursor inside or after the range the lead-in starts at the range less the pre-roll.
2. **From a stop, Cycle on:** the pass starts at the cycle start after any count-in and loops, as ADR 0026 says. Refused when the punch range and the cycle range do not intersect: "The punch range lies outside the cycle range."
3. **While playing:** the pass latches at the playhead, as a punch-in on the fly does today. Refused when Cycle is off and the playhead is at or past `p1`: "The playhead is past the punch range."
4. **The plan** carries `punch: Some(P)` (the existing field, given its production writer) and the latch as `start`. Nothing else in the plan changes.

### 4. What is captured and what is placed

1. **Capture runs for the whole pass**, from the latch (and the count-in, ADR 0052 decision 18.7) to the record-off or Stop, as today. Nothing is discarded at capture.
2. **Audio:** each piece is placed intersected with `P` (ADR 0052 decision 18.5: `[max(at, p0), min(at + len, p1))`, its offset advanced by `max(0, p0 − at)`; a piece left empty makes no clip). The lead-in, the count-in and anything after `p1` stay in the take file, hidden past the clip's edges, and a trim reveals them up to the file's ends and a neighbor's edge (ADR 0052 decision 18.1).
3. **MIDI:** the existing range rule (`midi_take.rs:217-260`): a note whose note-on lies in `P` is placed; a note held past `p1` ends at `p1`; a note whose note-on lies before `p0` is not placed, also when it is still held inside the range; controllers inside `P` are placed, those outside are not; no pickups (ADR 0052 decision 6). Overlap with existing MIDI clips follows today's rules on the placed range (one clip merges, several keep the old ones as the previous take; ADR 0052 decision 8).
   **Pedals at the edges.** A switch pedal (sustain CC 64, sostenuto CC 66, soft CC 67; down means a value of 64 or more) is one pedal per MIDI channel: the take's pedal events and an existing clip's pedal events on that channel drive the same pedal when they play. The rule works at the **effective edges** of each placed MIDI piece, never at the nominal range ends: its start `b` is where the placed piece begins (`p0`, or the latch when the pass latched inside the range) and its end `e` is where it ends (`min(p1, the pass's end)`, the same range the take builder cuts by, `midi_take.rs:221`; for a cycle pass, each lap's intersection with `P`; for a punch-out on the fly, the record-off's applied position, 1.5). The rule applies to every placed MIDI piece, also of a pass with no punch range (a punch-in on the fly ended by Record or Stop, whose `b` is its latch and `e` its end), so it lands with U1.
   - **What placement does to existing MIDI first** (today's rules, kept): when the take overlaps **one** existing MIDI clip it is **merged** into it (overdub): the existing notes and the existing pedal events inside the range stay as they were, so an existing note that started before `b` and ends after it keeps sounding through the range exactly as before, and the existing pedal events inside the range still act. When it overlaps several clips, or over a loop, the take is a clip of its own on the active playlist and the old clips stay as the previous take (ADR 0052 decision 8); the take's clip then ends at `e`, where playback already releases a clip's pedals at its end, and only the `b` rule below applies.
   - **At `b`:** if the player's pedal is held at `b` (pressed before the edge and not yet released), the take gets a pedal-down at `b`, so the notes played inside the range sound as they were heard. If the existing clip's own pedal is already down there, the extra pedal-down changes nothing.
   - **At `e`, one rule:** the pedal on that channel becomes what the **existing clip's own data** says it is at `e` (its own events only, before the merge). Let *merged* be the pedal's state just before `e` from all events of the merged clip, and *own* the existing clip's own state at `e`:
     - merged down, own up: a pedal-up is written at `e` (the take's pedal is released at the edge);
     - merged up, own down: a pedal-down is written at `e` (the existing performance's pedal is held again, so its sustain resumes for notes still held);
     - merged down, own down: nothing is written: the existing performance's pedal is still held and also sustains the punched notes until the existing pedal-up, exactly as one physical pedal would;
     - merged up, own up: nothing is written.
   - **The limit, stated plainly.** A note released while the pedal is down keeps sounding only while the pedal stays down. Once a pedal-up has released it (the player's own pedal-up inside the range, or a pedal-up written at `e`), no later pedal-down brings it back. With one pedal per channel, a punch over a pedaled passage can therefore shorten an existing note's sustain inside the range, and can lengthen a punched note's sustain to the existing performance's pedal-up after `e`. Recording on a channel of its own, or as a take of its own (several clips), avoids both.
   - **Worked examples** (an existing clip `[0, 192000)` on the same channel, punch `[48000, 96000)`):
     1. *The player presses the pedal at 60,000, plays a note at 72,000, releases the pedal at 100,000; the existing clip has no pedal.* The pedal-down at 60,000 and the note are placed; the pedal-up at 100,000 lies outside the range and is not placed. At `e` = 96,000: merged down, own up, so a pedal-up is written at 96,000; the note's sustain ends at 96,000.
     2. *As example 1, but the player punches out by hand at 80,000.* The effective end `e` is 80,000: the note (still held) ends at 80,000 by the take builder's cut, and at 80,000 merged is down and own is up, so the pedal-up is written at 80,000, not at 96,000. Nothing sustains past 80,000.
     3. *As example 1, and the existing clip also has a note on at 12,000, its own pedal-down at 24,000, its note-off at 36,000 and its own pedal-up at 144,000.* The existing note is released at 36,000 under its pedal and keeps sounding. At `e` = 96,000: merged down, own down, so nothing is written. The existing note keeps sounding until 144,000 as before, and the punched note from 72,000 is also sustained until 144,000 by the same pedal. Had the player released the pedal inside the range, at 90,000, that pedal-up would release both notes at 90,000; at 96,000 merged would be up and own down, so a pedal-down is written at 96,000, which holds notes still keyed but cannot bring back the existing note released at 36,000: the stated limit.
4. **Cycle:** every lap's piece is intersected with `P`; each lap whose intersection is not empty is a take of the pass, numbered by lap index as ADR 0039's amendment 2026-12-06 says (a punch does not renumber laps); the lap limit applies (ADR 0026).
5. **Nothing inside the range:** a pass that places nothing says "Nothing was recorded inside the punch range" and leaves the session unchanged.
6. **Latency placement** is today's: audio pieces are placed from the latch through the take writer's input alignment, and the intersection is taken on those timeline positions, so the placed edges are exactly `p0` and `p1`. MIDI events are stamped on the device-frame clock against the latch, as today.
7. **The edges are hard, and may click.** No fade is added at `p0` or `p1` (no unasked processing). A hard edge cuts the waveform where it is, so an edge that falls on sound may click; a fade or a comp crossfade is the user's to add. The user guide says this in those words. Over an existing take the edges are hard comp boundaries (section 8).

### 5. Ending an Autopunch pass

1. **Cycle off:** when the pass has captured through `p1`, the host punches out by itself (section 9, row P1): it submits the record-off and the take is placed while playback continues, as section 1 does by hand. "Captured through `p1`" means both: the recording clock shows the pass has run past `p1`, and every armed audio take's writer holds input frames whose placed positions reach `p1` (the take writer publishes its latch-relative count of written frames for this, an atomic read by the host step; a MIDI-only pass needs the recording clock alone). So the punch-out never cuts the range short, whatever the buffer size or the input latency, and the placed end is exactly `p1` by section 4.
2. **Cycle on:** no automatic punch-out; the pass runs until Record (section 1), Stop, or the lap limit.
3. **Playback continues** after the range until Stop. The inherited `post_roll` is not used.

### 6. Monitoring

1. **Monitor Armed Tracks on:** during an Autopunch pass, a record-armed audio track hears its input exactly while the pass is engaged and the track's source position (the position its clips are read at) lies in `P`; before `p0` (the lead-in) and from `p1` on, it plays its clips. With Cycle on this repeats every lap. This is Logic's auto input monitoring.
2. **The switch** is the existing monitoring crossfade (`monitor_gate.rs`, 5 ms), with its ramp starting on the sample whose source position is `p0` (toward the input) or `p1` (toward the clips), inside the block, so the switch falls on the same sample at every buffer size. (Today a switch is seen at a block's start; the punch edges need the in-block start.)
3. **Input Monitoring on** (the track's button): the input is heard throughout, as today ("If auto input monitoring is turned off, you can always hear the input signal").
4. **Monitor Armed Tracks off:** unchanged: only the button monitors.
5. **A pass without a punch range** monitors as today (the input from the latch).
6. **After a punch-out** (by hand or by section 5), the track plays its clips again, over the switch ramp, from the block in which the record-off is applied. The newly placed take is heard from the plan that contains it on.
7. MIDI and instrument tracks are not affected: they play their live input as today; the range limits only what is placed.

### 7. The surface, in words (the ruler's punch strip gets a mockup before its installment)

- **The ruler's punch strip:** a thin strip under the loop strip. A range shows as a red band when Autopunch is on and a dim band when off. Drag in the empty strip to make a range; drag an edge to move it; drag the band to move the range; snapping as the loop strip snaps. Right-click: Set Punch Range to Selection, Set Punch Range to Cycle, Clear Punch Range.
- **The transport bar:** an Autopunch toggle glyph beside Cycle (no text), lit when on; its tip names the range ("Autopunch 9.1.1 to 11.1.1"). The Record button: during an Autopunch pass it pulses while the playhead is outside the range and is lit inside it; outside a pass, unchanged.
- **The Transport menu:** Autopunch (toggle), Set Punch Range to Selection, Set Punch Range to Cycle. No default shortcut (the command audit, #734, assigns keys).
- **The user guide's** "Punching in while playing" section grows to cover sections 1 to 6, including: "A punch edge is a hard cut and may click if it falls on sound; add a fade at the edge if it does."

### 8. Takes, comping, undo

1. **A punched pass over existing material** lands as a new take, as recording over clips does today: the track's playlist is duplicated first (`new_take`), the new take plays over `P`, and the old material plays around it (ADR 0039). In the take lanes the new take covers only `P`; its edges are hard boundaries (ADR 0039 amendment 2026-12-07's boundary marks); a comp crossfade at an edge is the user's to add.
2. **Undo:** each pass is one "Record" undo step, its placement intersection inside it (ADR 0052 18.5 folds it); a punch range change is its own step (2.2). A punch-out on the fly followed by a punch-in is two passes and two steps.
3. **ADR 0039's interim refusal** (S.11.2, and 2.5 item 2) preflights a pass's "untrimmed range", the union of its pieces "before any punch trim". For an Autopunch pass that range includes the lead-in, which is never placed, so a comp crossfade inside the lead-in would refuse a pass whose range does not touch it. **Wording asked of ADR 0039** (its owner rules on it): "For a pass with a punch range, the untrimmed range is the union of its pieces intersected with the punch range (ADR 0052 decision 18.5), because nothing outside that range is placed." (Choice 6.)

### 9. Amendment to ADR 0062: the RecordEnding phase

Written under ADR 0062 section 14's checklist for added states. On acceptance, its implementer applies this to `docs/adr/0062-session-host.md` (section 3's enum and section 5's table) and `docs/adr/0062/tables.md` (a column and row P1); until then this section governs. #733 M1 may be editing those tables; the application waits for it.

1. **Payload and resources.** `RecordEnding { latch: Point, count_in: Option<CountIn> }`, carrying `Recording`'s payload unchanged. It owns the pass's prepared resources until finalization, as `Recording` does. It is entered from `Recording` only.
2. **Tracked requests.** Entering it submits the record-off (an existing fact kind, section 4 of ADR 0062) and tracks it; the record-off's receipt retires it as today. A record-off submission that fails without a fault is handled as R8 below. No start group is opened.
3. **Capabilities.** `record_engaged` true (RecordEnding joins `record_engaged`'s phase list in ADR 0062 section 8, so tempo edits stay refused until the take is placed, ADR 0066 section 1, rule 10); `finalizing` true (the record-off is tracked); `work_outstanding` true; `exclusive_ok` false.
4. **State text:** none; the Record button is off from entry; the status outcome after placement is "Playing".
5. **Held and deferred work: one rule.** Every command that starts, records or moves playback arriving in RecordEnding (C1 Play, C2 PlayExact, C3 PlaySelection, C7 Record, C8 Locate, C13 a ruler click) is **deferred**, in arrival order, under ADR 0062's 32-entry bound (the 33rd is refused with that bound's text); nothing is ignored and nothing is held. The deferred commands are released once, in order, in the phase RecordEnding leaves to, and each then has that phase's cell: after R7 into Playing, Play has no effect, PlayExact and PlaySelection start a new group there, Record punches in on the fly, Locate locates; after O6 (playback ended by itself) into Stopped, they act as from a stop (PlayExact starts there, Record starts a pass from a stop with its count-in, Locate moves the cursor). Every exit that stops the transport by command or trouble (C4 to C6, R8, V1, V2, V5) or replaces the session (C12) discards them, as a Stop does everywhere in ADR 0062; a fault or a Player retirement (R13, V3, V4b) discards them with every other fact. A musician who presses Play-from-here or clicks the ruler right after punching out is therefore honored, a moment later. **While commands wait,** the status line reads "Finishing the take" (with the count when more than one command waits, "Finishing the take: 2 commands waiting"); there is no other surface. **Replay is the ordinary lifecycle, in order:** each released command goes through ADR 0062's admission in the phase the previous one left, so a deferred PlayExact followed by a deferred Locate starts and then locates. **Two Records:** a Record arriving while a Record is already deferred removes both (the user pressed Record on and off again; the status line says "Record cancelled"), because replaying the second through ADR 0062's cell would meet the first while it is still RecordPending, where Record cancels the pass and stops the transport (C7 in RP, `STp!`); removing the pair leaves playback running and records nothing, which is what pressing Record twice means.
6. **The new cells.** Column **RE** (RecordEnding) for every existing event, and the changed **R** cell of C7:

| Event | R (changed) | RE |
|---|---|---|
| C1 Play, C2 PlayExact, C3 PlaySelection | unchanged | def (9.5) |
| C4 TogglePlay, C5 Stop, C6 Pause | unchanged | STp!, deferred discarded (the record-off already tracked is not submitted again) |
| C7 Record | **RE**; record-off submitted and tracked (was STp!, deferred discarded) | def (9.5) |
| C8 Locate(at), C13 ruler click | unchanged | def (9.5) |
| C9 HalfSpeed | unchanged | Th |
| C10 Scrub, C11 AllNotesOff | unchanged | as every column |
| C12 ResetSession | unchanged | STz! |
| R1 to R6, R9 to R12 | unchanged | as the R column |
| R7 record-off applied (its receipt carries the applied frame, 1.5) | unchanged | `!` without a Stop (the take is placed with the pass's end of 1.5); then Playing when fresh playback is observed, else Stopped; deferred released once, in order, in that phase (9.5) |
| R8 record-off refused | unchanged | STp!, Tp; deferred discarded |
| R13, V3, V4b | unchanged | as the R column (every fact retired; the pass finalized; deferred discarded) |
| V4a Player replacement requested | unchanged (Td) | Td: refused with `REFUSED_RECORDING`, phase and facts kept, as in the R column; the user can retry once the take is placed |
| O1 to O5 (older tickets only in RE) | unchanged | — |
| O6 Player stopped by itself | unchanged | S!; retained := the observed position; the pass's end is the record-off's applied frame if its receipt has arrived, else the observed stop position as today; deferred released once, in order, in Stopped (9.5) |
| O7 | unchanged | — |
| E1 render start | unchanged | Tx |
| E2 to E5, W1, H2 | unchanged | — |
| V1 output trouble, V2 input trouble, V5 MIDI transport lost | unchanged | STp!, deferred discarded, msg (V5: as R) |
| V6 input loss reported | unchanged | msg |
| L1 wanted loop changed | unchanged | as R: keep only the latest wanted-loop fact |
| T1 lap limit | unchanged | — |
| **P1 Autopunch end captured** (new row: the current pass has a punch range, Cycle is off, and section 5.1's condition holds; checked in H4 and admission step 3 with the fresh observation) | **RE**; record-off submitted and tracked | — |

   Every other column of P1 is `—`. P1 is checked after the stage observations (O1 to O7) and before the receipts' queued effects run (step 4), so a Stop or a fault observed in the same step wins.
7. **Cancellation.** Local Stop, Pause and Toggle: STp! (above). Session replacement: STz!. Device failure and driver reset: as Recording. Preparation failure: not applicable (nothing is prepared on entry). Hardware sync (ADR 0043) adds no cell here; a selected source's Stop is a Stop.
8. **Invariant additions.** RecordEnding implies a tracked or just-refused record-off and an unfinalized pass. Stopped still implies no pass.
9. **The simulated transport** (ADR 0062 tables B) gains Record-while-recording as an immediate punch-out: the simulated pass is finalized and the simulation keeps playing.

### 10. Real-time and engine rules

- The audio thread learns the pass's punch range with the record start (the plan's `punch`), for monitoring only (section 6); capture does not read it. No allocation; the monitoring switch is the existing counter with an in-block start offset.
- The engine's placement uses ADR 0052 decision 18.5's intersection; the `trim_to_fill_selection` calls go with it (decision 18.5 removes them).
- Crash recovery places a recovered Autopunch pass with its plan's `punch`, as the plan path already does.

## Installments

Each lands alone with the full local gates. Device-free tests use the fake input carrying the frame index as integer-valued samples (ADR 0052 decision 18's gate) and the lifecycle's device-free step (ADR 0062 S2b).

| # | What | A user can test | Tests |
|---|---|---|---|
| U1 | **Punch out on the fly** (section 1, section 9 for C7 and the RE column; R7 placement while playing; MMC Record Exit; the simulated transport; the user guide; the release-note line). **Prerequisite engine change:** the record-off receipt returns its applied output frame qualified by the pass (1.5) | Press Record while playing, then Record again: the take ends, playback carries on; press Record again for a second take | the matrix's RE column cell by cell, V4a included; the take's end equals the record-off's applied frame at buffer sizes 32, 256, 2048 when the receipt is collected three blocks late (audio and MIDI through one end; a stale receipt of another pass ignored); PlayExact and a ruler click arriving in RE are applied in order after placement; the status line's "Finishing the take" while they wait; two deferred Records cancel each other; the pedal rule at the effective end (4.3, example 2 without a range: a merged MIDI pass punched out by hand at 80,000 gets its pedal-up at 80,000); deferred work released in Stopped after a natural end and discarded after Stop; a fault during RE finalizes; tempo edits refused until placed |
| U2 | **Autopunch, Cycle off, complete:** the punch range and its commands (section 2), the ruler's punch strip and the Autopunch glyph (after their mockup), the Transport menu entries, the passes (sections 3, 4, 5, the P1 row, the pedal rule, ADR 0052 decision 18.5's intersection if not landed before), and the monitoring (section 6). The Autopunch control first becomes usable in this landing, with placement and monitoring both working. Autopunch with Cycle on is refused at Record with "Autopunch with Cycle is not available yet: turn one of them off." until U3 | Play a four-bar lead-in, record two bars only, hear the old take before and after and yourself inside; playback carries on after | `transport.punch` mirrors `transport.loop`'s cases; undo steps; the floor at the session start; 2.3; placed audio edges exactly `p0` and `p1` at buffer sizes 32 to 2048, with input latency; the lead-in and tail in the file and revealed by trim; MIDI notes and the pedal example of 4.3; refusals of 3.3 and the Cycle refusal; P1 never fires before capture covers `p1` (a slow-writer fake); nothing inside the range; the monitoring switch's first ramp sample is the `p0` sample at every block size; Input Monitoring and Monitor Armed Tracks off cases; after a punch-out on the fly |
| U3 | **Autopunch with Cycle** (3.2, 4.4): the refusal of U2 removed; the ADR 0039 wording (8.3) once its owner rules | Loop four bars, record the middle two each lap, comp the laps | one take per non-empty lap intersection; the pedal rule per lap; the lap limit; a lead-in over a comp crossfade does not refuse the pass (after 8.3) |

U1 is small and needs no new surface beyond its engine prerequisite. U2 depends on ADR 0052 decision 18.5's placement rule (slice 10 of that amendment), which it carries if that slice has not landed, and on the mockup of the ruler's punch strip. Conflicts: #733 M1 (the lifecycle matrix and tables: U1 waits for it), #784 T2 (punch during tempo changes: a recording latch clears the continuation, ADR 0066 section 5, and tempo edits are refused while engaged), ADR 0052's slices 8 to 11 (`recording.rs` placement).

## Out of scope

- A post-roll stop at the range's end (the inherited `post_roll`), and `EditState::quickpunch` and `record_mode`, which stay stored and unread.
- Hearing the input during the lead-in by default (Monitor Armed Tracks off or the Input Monitoring button does it).
- A replace mode for MIDI (today's merge and take rules apply on the placed range).
- Punch on tracks armed or disarmed in the middle of a pass (ADR 0039 adds no mid-pass arming).
- Hardware sync states (ADR 0043) beyond treating a sync Stop as a Stop.

## Consequences

- A band can hear the lead-in, drop in for one line, and drop out while playback carries on, by hand or by a range.
- Record during a take no longer stops the transport: a changed behavior, in the release notes.
- An Autopunch take keeps its lead-in and tail hidden in the file, recoverable by a trim, never heard unless revealed.
- The pre-roll stops being part of an Autopunch take (it still is part of an open pass, as today).
- The lifecycle gains one phase; ADR 0062's tables gain one column and one row.

## Alternatives rejected

- **The loop brace as the punch range** (Ableton's shape): decided against by the maintainer on 2026-11-17, so a band can loop four bars and record two.
- **Engaging and disengaging capture on the audio thread at the range edges.** Exact too, but it adds a capture state the take writer, the MIDI journal and crash recovery would all have to learn, and it throws away the lead-in; capturing the whole pass and placing the range uses the plumbing that exists and keeps the hidden handles.
- **Stopping the transport at the punch-out.** Neither incumbent's documented behavior; the issue's convention keeps playback running.
- **A fade at the punch edges.** An audible change nobody asked for; a comp crossfade is the user's to add.

## Choices for the maintainer

Each was made where nothing settled it; the alternative is named.

1. **Where an Autopunch pass starts from a stop** (3.1): from `min(cursor, p0)` less the pre-roll. Alternative: always from the cursor (with the cursor inside the range, recording starts mid-range).
2. **MMC Record Exit punches out and playback continues** (1.4). Alternative: keep it stopping the transport.
3. **Turning Autopunch on with no range** takes the selection, then the cycle (2.3). Alternative: refuse until a range is drawn.
4. **A range edited during a pass applies to the next pass** (2.4). Alternative: the engaged pass follows the edit.
5. **Record while playing past the range with Cycle off is refused** (3.3). Alternative: an ordinary punch-in on the fly that ignores the range.
6. **ADR 0039's untrimmed range for a punch pass** is the punch-intersected range (8.3). Alternative: keep the whole pass's range, so a comp crossfade in the lead-in refuses the pass.
7. **The Record button pulses outside the range during an Autopunch pass** (section 7). Alternative: lit for the whole pass.
8. **No default shortcut** for Autopunch (section 7). Alternative: assign one now.
9. **A MIDI note started before `p0` and held into the range is not placed** (4.3, today's code). Alternative: place it starting at `p0`.
10. **The pedals the edge rule covers** are sustain, sostenuto and soft (CC 64, 66, 67), down at 64 or more (4.3). Alternative: sustain only.
11. **Commands during RecordEnding are deferred and replayed in order** (9.5), never dropped. Alternative: refuse them with "Finishing the take".
12. **A second deferred Record cancels the first** (9.5) rather than being replayed through C7 in RecordPending, which would stop the transport. Alternative: replay both through the ordinary cells.
13. **The pedal rule follows the existing clip's own pedal state at each placed end** (4.3), one pedal per channel. Alternative: write the punch on a channel of its own (isolated voices), which changes what the player recorded.

## Open questions

1. **What is heard inside the range** (the issue's first point). Recommended default: Logic's auto input monitoring, section 6 (the old take until the punch, the input inside, the old take after), following Monitor Armed Tracks and the Input Monitoring button as today.
2. **MIDI across the edges** (the issue's second point). Recommended default: section 4.3, today's take builder: notes started inside the range only; a held note ends at `p1`.
3. **The unused `punch` field** (the issue's third point). Recommended default: reuse it as the plan's punch range (3.4); it already drives placement, the MIDI cut, the live preview and recovery.
4. **Autopunch passes keep their lead-in and tail hidden in the take file.** Recommended default: yes (section 4.2, ADR 0052's capture model), so a late entry or an early exit can be recovered by a trim. Alternative: discard what lies outside the range at placement, saving disk.

## Revision 2 responses (first judging round, 2026-12-10, REVISE with four criticals)

Each finding was checked against the code and ADR 0062's tables first and confirmed.

1. **RecordEnding against the full table** (confirmed: V4a had no RE cell; 9.5 said deferred while C1 to C3 said no effect). V4a is Td as in the R column. One rule (9.5): every command that starts, records or moves playback is deferred in order and released in the phase RecordEnding leaves to (Playing after R7, Stopped after a natural end), discarded on a Stop, a session replacement or a fault.
2. **The applied endpoint** (confirmed: `samples_since` reads the current counter; the receipt carries only `Outcome::Applied`). The record-off receipt returns its applied frame, qualified by the pass's ticket, used by both cuts (1.5); a named prerequisite engine change of U1.
3. **Sustain with MIDI overdub** (confirmed: a pedal-up outside the range is dropped and a merged clip ends where the destination ends). Pedal state is written at both edges and the destination's own pedal state restored at `p1` (4.3), with the round's example worked.
4. **Half-built installments.** Range, commands, placement and monitoring land together in U2, the first landing where Autopunch is usable; Autopunch with Cycle is refused with a message until U3.
5. **Clicks.** 4.7 and the user guide's text say a hard edge may click and a fade is the user's to add.

## Revision 3 responses (second judging round, 2026-12-10, REVISE with two criticals; the coordinator's rulings applied)

1. **The effective endpoint** (confirmed: the take builder cuts MIDI at `min(p1, end)`, `midi_take.rs:221`, while the pedal-up was written at the nominal `p1`). The rule now works at each placed piece's effective start and end: a punch-out on the fly, a shortened pass, each lap's intersection (4.3, example 2).
2. **One pedal per channel.** Replaced by one rule: at each placed end the pedal becomes what the existing clip's own data says it is there (four cases), with the player's held pedal written at the start; what merging leaves of existing notes and pedal data inside the range is stated (they stay: one clip in the way merges, today's rule; the coordinator's wording that the range replaces existing MIDI does not match the record's placement rule, so the record keeps merge and says so); the judge's two examples and the early punch-out are worked; the limit (a released note cannot be revived by a later pedal-down) is stated with its avoidance.
3. **Notes.** The status line shows "Finishing the take" while commands wait; replay goes through the ordinary lifecycle in order; two deferred Records cancel each other rather than stopping the transport through C7 in RecordPending (9.5).

## Related

ADR 0062 (the typed transport lifecycle, amended by section 9), ADR 0052 (the pre-count zone: the capture model, decision 6's punch floor and no pickups, decision 18.5's placement intersection, 18.7's count-in audio), ADR 0026 (cycle recording stacks takes, the lap limit), ADR 0039 (takes and comping; section 8.3's wording), ADR 0066 (a recording latch clears the continuation; tempo edits refused while engaged), ADR 0011 (record arm and input monitor are runtime state), ADR 0043 (hardware sync). Issues #745, #739, #25, #442, #567, #734.
