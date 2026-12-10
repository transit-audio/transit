<!-- transit-index
title: Punch recording: Record during a take punches out and playback continues; an Autopunch range of its own on the ruler, beside the cycle range, limits what a pass places (Logic's shape, decided 2026-11-17); the whole pass is captured and the range decides what is heard, so the lead-in and the tail stay hidden in the take; an armed track hears its input only inside the range; with Cycle on every lap's range is a take; one added lifecycle phase, RecordEnding, amends ADR 0062
-->
# ADR 0069: Punch recording: punch out on the fly, and Autopunch over a range

- **Status:** accepted 2026-12-10 (issue #745, milestone v0.8.0; the punch range's shape decided by the maintainer on 2026-11-17: its own range on the ruler beside the cycle range, Logic as the reference for recording workflow; the maintainer's answers recorded 2026-12-10, section "Decided"; judged settled 2026-12-10; revision 7, which writes controller state at the edges as ordinary events on ADR 0071's same-time order (4.3), pending a judging round). Amends ADR 0062 (one added phase, section 9) and asks one wording change of ADR 0039 (section 8.3). Not built.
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
4. **The plan** carries `punch: Some(P)` (the existing field, given its production writer) and the latch as `start`, and `punch_in` for a punch-in while playing (4.3, S2). Nothing else in the plan changes.

### 4. What is captured and what is placed

1. **Capture runs for the whole pass**, from the latch (and the count-in, ADR 0052 decision 18.7) to the record-off or Stop, as today. Nothing is discarded at capture.
2. **Audio:** each piece is placed intersected with `P` (ADR 0052 decision 18.5: `[max(at, p0), min(at + len, p1))`, its offset advanced by `max(0, p0 − at)`; a piece left empty makes no clip). The lead-in, the count-in and anything after `p1` stay in the take file, hidden past the clip's edges, and a trim reveals them up to the file's ends and a neighbor's edge (ADR 0052 decision 18.1).
3. **MIDI:** the existing range rule (`midi_take.rs:217-260`): a note whose note-on lies in `P` is placed; a note held past `p1` ends at `p1`; a note whose note-on lies before `p0` is not placed, also when it is still held inside the range; controllers inside `P` are placed, those outside are not (the state they leave in force at an edge is carried as 4.3's controller-state rule says); no pickups (ADR 0052 decision 6). Overlap with existing MIDI clips follows today's rules on the placed range (one clip merges, several keep the old ones as the previous take; ADR 0052 decision 8).
   **Pedals at the edges.** A switch pedal (sustain CC 64, sostenuto CC 66, soft CC 67; down means a value of 64 or more) is one pedal per MIDI channel: the take's pedal events and an existing clip's pedal events on that channel drive the same pedal when they play. The rule works at the **effective edges** of each placed MIDI piece, never at the nominal range ends: its start `b` is where the placed piece begins (`p0`, or the latch when the pass latched inside the range) and its end `e` is where it ends (`min(p1, the pass's end)`, the same range the take builder cuts by, `midi_take.rs:221`; for a cycle pass, each lap's intersection with `P`; for a punch-out on the fly, the record-off's applied position, 1.5). The rule applies to every placed MIDI piece, also of a pass with no punch range (a punch-in on the fly ended by Record or Stop, whose `b` is its latch and `e` its end), so it lands with U1.
   - **What placement does to existing MIDI first** (today's rules, kept): when the take overlaps **one** existing MIDI clip it is **merged** into it (overdub): the existing notes and the existing pedal events inside the range stay as they were, so an existing note that started before `b` and ends after it keeps sounding through the range exactly as before, and the existing pedal events inside the range still act. When it overlaps several clips, or over a loop, the take is a clip of its own on the active playlist and the old clips stay as the previous take (ADR 0052 decision 8); the take's clip then ends at `e`, where playback already releases a clip's pedals at its end (`crates/mix/src/midi.rs:414-442`); the controller-state rule below writes the player's state at `b` and the old material's state at `e` (S2, S3).
   - **At `b`:** when the player holds the pedal at `b`, the take gets a pedal-down at the tick of `b`, at the player's held value (S2), so the notes played inside the range sound as they were played. If the existing clip's own pedal is already down there, the extra pedal-down changes nothing.
   - **At `e`, one rule:** the pedal on that channel becomes what the **existing clip's own data** says it is at `e` (its own events only, before the merge). Let *merged* be the pedal's state just before `e` from all events of the merged clip, and *own* the existing clip's own state at `e` (values are compared as written, half-pedal values included; S3 states the rule exactly, per destination channel against the old state on the track, with the pedal event at the first tick at or after `e`):
     - merged down, own up: a pedal-up is written at `e` (the take's pedal is released at the edge);
     - merged up, own down: a pedal-down is written at `e` (the existing performance's pedal is held again, so its sustain resumes for notes still held);
     - merged down, own down: nothing is written: the existing performance's pedal is still held and also sustains the punched notes until the existing pedal-up, exactly as one physical pedal would;
     - merged up, own up: nothing is written.
   - **The limit, stated plainly.** A note released while the pedal is down keeps sounding only while the pedal stays down. Once a pedal-up has released it (the player's own pedal-up inside the range, or a pedal-up written at `e`), no later pedal-down brings it back. With one pedal per channel, a punch over a pedaled passage can therefore shorten an existing note's sustain inside the range, and can lengthen a punched note's sustain to the existing performance's pedal-up after `e`. Recording on a channel of its own, or as a take of its own (several clips), avoids both.
   - **Worked examples** (an existing clip `[0, 192000)` on the same channel, punch `[48000, 96000)`):
     1. *The player presses the pedal at 60,000, plays a note at 72,000, releases the pedal at 100,000; the existing clip has no pedal.* The pedal-down at 60,000 and the note are placed; the pedal-up at 100,000 lies outside the range and is not placed. At `e` = 96,000: merged down, own up, so a pedal-up is written at 96,000; the note's sustain ends at 96,000.
     2. *As example 1, but the player punches out by hand at 80,000.* The effective end `e` is 80,000: the note (still held) ends at 80,000 by the take builder's cut, and at 80,000 merged is down and own is up, so the pedal-up is written at 80,000, not at 96,000. Nothing sustains past 80,000.
     3. *As example 1, and the existing clip also has a note on at 12,000, its own pedal-down at 24,000, its note-off at 36,000 and its own pedal-up at 144,000.* The existing note is released at 36,000 under its pedal and keeps sounding. At `e` = 96,000: merged down, own down, so nothing is written. The existing note keeps sounding until 144,000 as before, and the punched note from 72,000 is also sustained until 144,000 by the same pedal. Had the player released the pedal inside the range, at 90,000, that pedal-up would release both notes at 90,000; at 96,000 merged would be up and own down, so a pedal-down is written at 96,000, which holds notes still keyed but cannot bring back the existing note released at 36,000: the stated limit.

   **Controller state at the edges** (the maintainer, 2026-12-10: "Make sure MIDI controller state at punch-in, particularly sustain, is accounted for so playback reproduces the performance correctly"). Placement writes ordinary controller events, on ADR 0071's same-time order (its C1, required) and its chase (its C2: it makes locates on external destinations correct and is not needed for continuous playback). Nothing but events is stored.
   - **Resolution.** Controller events in transit sit on the tick grid: 960 ticks per quarter (`crates/time/src/tempo.rs:6`), with positions rounded to the nearest tick (`samples_to_ticks`, `crates/time/src/lib.rs:73-83`). At 48 kHz and 120 BPM a tick is 25 samples (0.52 ms). So an event written for a sample position lands within half a tick (12.5 samples) of it, and an event written "at the first tick at or after" a position lands at most one tick (25 samples) after it.
   - **Kinds.** Per recorded channel: each CC except 6, 38, 96 to 101 and 120 to 127 (ADR 0071 C2's list); pitch bend; channel pressure; program, with its bank select before it. Poly pressure is not carried. Pedals keep their written values, half-pedal values included.
   - **S1. The live snapshot (U1b).**
     - The player keeps, for each record-armed MIDI track, the live source's own value for every kind and channel: the last value its live input sent. For a pedal that is the live holder's own value, not the event table's combined maximum over holders (`crates/mix/src/events.rs:23-27`).
     - The table is fixed (1,840 entries, no allocation) and every admitted live event updates it, whether or not a pass is recording. Two live inputs on one track share it, as one live holder.
     - At the capture start (the latch, or the count-in start), the player writes the table into the capture and the MIDI journal as one snapshot record. It is a record kind of its own, not a timed event, so no rate conversion can fold it into the take: a timed event one frame early becomes session offset 0 with a 96 kHz device and a 48 kHz session (`crates/playback/src/player/device.rs:66-69`, `crates/engine/src/midi_journal.rs:402-404`).
     - A pass without a punch edge never reads the snapshot, so a recording from a stop places nothing from it and gains no controller-only clip.
   - **S2. Entry, at `b`.**
     - This applies to a piece that starts at a punch edge: `p0`, each lap's intersection start, or the latch of a punch-in while playing. The plan records the last as `Recording::punch_in` (`#[serde(default)]`), set by `pass_plan`'s Record-while-playing branch (`crates/ui-studio/src/host/recording.rs:153-165`). The journal header carries it beside `punch` (`crates/engine/src/midi_journal.rs:42, 76, 477`), so recovery rebuilds the same plan.
     - The player's state at `b` is the snapshot, folded in time order with the live events captured before `b`.
     - The take gets ordinary controller events at the tick of `b` (the tick the take builder gives an event at `b`): a pedal the player holds at `b`, at its held value, and the player's last sent value of every other kind. A kind the player has not sent since the table began is not written.
     - With ADR 0071 C1, these events precede the notes at that tick. In a clip of its own they are the clip's first-tick events; in a merged clip they go in at that tick.
     - The take carries the player's state, not the old material's. A pedal only the old clip held is not written: in a merged clip the old pedal events stay, and in a clip of its own the old piece before `b` releases its pedal at its end, as any clip end does.
   - **S3. Exit, at `e`.** The old material must resume with the state it had in force at `e` as the track played before the take was placed.
     - **Per destination channel, as the destination hears it** (ADR 0071 C2: every recorded channel is channel 1 on an internal instrument; the resolved channel on an external destination). Two states are compared there, both by C2's fold:
       - *new:* the state in force just before `e` on the track as placed, the take included; for a clip of its own, with the take's pedals up, because its clip end releases them at `e`;
       - *old:* the state in force at `e` on the track as it stood before placement, the last write before `e` in its visible content, so a modulation value an earlier clip set counts even when the clip under the punch never wrote it.
     - **What is restored:** every kind where the two differ. A pedal with no old write is up. Any other kind with no old write is not restored: the take's value persists, as any last-written controller does, and the chase agrees. Bank select and program are one group: if any of the three differs and the old material has a program in force, the old bank values in force (CC 0, then CC 32, each if written) and the old program are written together, bank first.
     - **On which recorded channel:** the channel of the old write a restore stands for; for a pedal restored up with no old write, the channel the new pedal was pressed on. Several restores at one tick are written in the order of the writes they stand for, so after channel resolution the last-written value lands last.
     - **Where:**
       - *pedals:* at the first tick at or after `e`, so a pedal restore never sounds before `e` and never supersedes the take's clip-end release (`crates/mix/src/midi.rs:423-439`);
       - *every other kind* (program with bank, pitch bend, channel pressure, the other controllers): at the tick of `e`, the tick the take builder gives position `e`, within half a tick of `e`, so ADR 0071 C1 sends it ahead of any old note on that tick;
       - *merged into one clip:* both go in the merged clip; *a clip of its own:* both go in the old piece that resumes at `e` (the right half of the split `place_clip` made), whose first tick is the tick of `e`. When no old piece resumes at `e`, nothing is written, as after any clip today.
     - **The holes this closes:** a pedal newly pressed in a merged take with no old pedal event is released at `e` (worked example 1); an old clip's held pedal that the split at `b` released is pressed again at `e` even when the player never touched sustain; an old winner on another recorded channel is restored where channel resolution makes it the value heard.
   - **S4. Cycle (U3).**
     - Each lap is a clip of its own. Its entry events come from the player's state at its `b`: the snapshot and every live event before it, earlier laps included.
     - The restore in the resumed piece is written once: every kind that differs for any lap is restored. Its values come from the old material, so it is the same whichever lap plays; for a lap where a kind already equals the old state, the restore repeats the value and changes nothing.
     - A comp piece cut from inside a lap does not carry the lap's entry events (ADR 0039 A.5; ADR 0071's known limit D1).
   - **Off-grid edges, exactly** (`e` = 96,010 at 48 kHz and 120 BPM: tick 3,840 is sample 96,000, tick 3,841 is 96,025).
     - *A clip of its own:* the take's notes still held end at its grid end, 96,000 (`grid_end`, `crates/mix/src/midi.rs:498-508`), and its clip-end release goes at 96,010.
       - Program, bank, bend and the other non-pedal restores go at the resumed piece's first tick, 96,000, and C1 sends them ahead of that piece's notes on the tick. So an old note at tick 3,840 attacks at 96,000 with the old program and bend. For the take's last 10 samples (96,000 to 96,010) the old values are in force, and only the tails of take notes released under its pedal sound there.
       - The pedal restore goes at 96,025, after the release at 96,010. The release ends every punched note held only by the take's pedal. For those 15 samples the pedal is up, so an old note whose key is released in that window is not sustained.
     - *Merged:* the non-pedal restores go at 96,000, ahead of the old notes on that tick. There is no clip end at `e`, so a punched note released under the take's pedal rings until the pedal restore at 96,025, up to one tick (25 samples) past `e`. If the old and new pedal are both down, nothing is restored and the note rings until the old pedal-up (the one-pedal limit above).
     - *At `b` = 48,010:* the take's first-tick events go at 48,000, half a tick early. The old piece before `b` ends its notes at its grid end, 48,000. Its clip-end release at 48,010 is superseded by the take's pedal-down at 48,000 when the player holds the pedal, so the pedal stays down; when the player does not, the release goes out.
   - **Notes held across `p0`** (choice 9 confirmed). A note the player started before `b` is not placed, so at playback it is silent, although it was heard live. An old note sounding across `b` keeps sounding when the take is merged. When the take is a clip of its own, the old piece ends at `b` and its note-off is sent at its grid end.
   - **The limits, stated plainly.**
     - Edges are honored to tick resolution, as above, not to the sample.
     - A locate cannot rebuild a note released under a pedal before the locate point.
     - Without ADR 0071 C2, a locate on an external destination sends no controller state; continuous playback is still correct.
     - An edit adopted while playing (Undo included) chases nothing until the next locate or wrap (`crates/mix/src/strip.rs:235-242`).
     - Inside a merged range, the take's and the old clip's events of one controller interleave, as one wheel would.
     - A restored sostenuto holds the notes keyed at the restore tick.
     - The take carries the player's state: a note the player played while only the old material's pedal held it was sustained while recording, and is not sustained in a take of its own.
   - **Worked example.** Setup: old clip `[0, 192000)` with its pedal down from 24,000 to 144,000; an earlier clip sets modulation 90 at 0, and the old clip writes none; a second clip at `[60000, 64000)` makes the take a clip of its own; punch `[48000, 96000)`.
     - The player holds the pedal from before Play, moves the wheel to 20 in the lead-in, plays a note from 60,000 (released at 70,000), and releases the pedal at 80,000.
     - At 48,000 the take gets a pedal-down and modulation 20, before its notes.
     - At 96,000 the take's clip end releases nothing, since its pedal is already up. The resumed old piece gets, at its first tick (96,000), a pedal-down (old value down, the take's up) and modulation 90 (the old value comes from the earlier clip; the take's was 20).
     - Played from 0, from 72,000 or from 120,000 (with C2 on an external destination), the old material sustains from 96,000 to 144,000 with modulation 90.
   - **Incumbents.** None documents controller state at punch edges (ADR 0071's Context); this rule is transit's own.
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
| U1 | **Punch out on the fly** (section 1, section 9 for C7 and the RE column; R7 placement while playing; MMC Record Exit; the simulated transport; the user guide; the release-note line). **Prerequisite engine change:** the record-off receipt returns its applied output frame qualified by the pass (1.5). The controller-state rule is U1b | Press Record while playing, then Record again: the take ends, playback carries on; press Record again for a second take | the matrix's RE column cell by cell, V4a included; the take's end equals the record-off's applied frame at buffer sizes 32, 256, 2048 when the receipt is collected three blocks late (audio and MIDI through one end; a stale receipt of another pass ignored); PlayExact and a ruler click arriving in RE are applied in order after placement; the status line's "Finishing the take" while they wait; two deferred Records cancel each other; the pedal rule at the effective end (4.3, example 2 without a range: a merged MIDI pass punched out by hand at 80,000 gets its pedal-up at 80,000); deferred work released in Stopped after a natural end and discarded after Stop; a fault during RE finalizes; tempo edits refused until placed |
| U1b | **Controller state at punch edges** (4.3, S1 to S3, for a punch-in while playing and every placed end; `Recording::punch_in` and the snapshot record through the plan and the journal). Lands after ADR 0071's installment 1 (C1); the rest of U1 does not wait for it | Hold the pedal and move the wheel, punch in while playing, release inside, punch out: playback from before, inside and after reproduces it | `punch_snapshot_carries_a_pedal_held_before_record`; `punch_snapshot_keeps_the_live_holder_value_not_the_combined_maximum` (an old clip holds 127, live holds 100 and releases before `b`: no entry pedal); `punch_controller_state_matches_the_performance_from_before_inside_and_after_the_range` (a fake instrument logs every controller message; the state per kind and channel is compared with the expected state, to tick resolution, at `b − 1`, `b`, inside, `e − 1`, `e`, `e + 1` and inside the resumed old material, for playback started before `b`, inside and after `e`; merged and own-clip shapes; pedal before `b` released inside, pressed inside and held at `e`, held across both; wheel and bend moved before `b` and returned inside; a program change before `b`); `punch_entry_events_precede_the_first_note_at_b`; `punch_restores_modulation_inherited_from_an_earlier_clip`; `punch_leaves_no_pedal_held_after_the_range`; `punch_off_grid_end_restores_the_pedal_at_the_next_tick_after_the_take_release` (`e` = 96,010: release at 96,010, pedal restore at 96,025, merged ring of at most one tick); `punch_restores_program_and_bend_before_a_resumed_old_note_at_an_off_grid_end` (an old note at tick 3,840 attacks at 96,000 with the old program and bend); `punch_releases_a_new_merged_pedal_with_no_old_pedal_event`; `punch_restores_an_old_held_pedal_the_player_never_touched`; `punch_restores_bank_and_program_together`; `punch_restore_follows_channel_resolution` (old bend +100 on channel 1 then +200 on channel 2, take +300 on channel 1: the instrument hears +200 after `e`); `punch_half_pedal_value_is_restored_as_written`; `punch_restored_values_at_one_tick_keep_their_write_order`; `punch_controller_state_is_identical_at_block_sizes_1_32_97_512_1024`; `punch_controller_state_in_a_bounce_matches_playback` (the MIDI bounce and an offline render); `punch_state_reaches_an_external_destination` (continuous play; locates with ADR 0071 C2); `punch_writes_no_parameter_number_controller_at_an_edge`; `punch_old_note_across_b_ends_at_b_in_a_clip_of_its_own_and_sounds_on_when_merged`; `punch_undo_removes_the_take_and_its_edge_events_in_one_step`; `a_recording_from_stopped_places_nothing_from_the_snapshot_with_a_96k_device_and_a_48k_session`; `recovered_punch_places_the_same_controller_state` (the journal's snapshot record and `punch_in`) |
| U2 | **Autopunch, Cycle off, complete:** the punch range and its commands (section 2), the ruler's punch strip and the Autopunch glyph (after their mockup), the Transport menu entries, the passes (sections 3, 4, 5, the P1 row, the pedal rule, ADR 0052 decision 18.5's intersection if not landed before), and the monitoring (section 6). The Autopunch control first becomes usable in this landing, with placement and monitoring both working. Autopunch with Cycle on is refused at Record with "Autopunch with Cycle is not available yet: turn one of them off." until U3 | Play a four-bar lead-in, record two bars only, hear the old take before and after and yourself inside; playback carries on after | `transport.punch` mirrors `transport.loop`'s cases; undo steps; the floor at the session start; 2.3; placed audio edges exactly `p0` and `p1` at buffer sizes 32 to 2048, with input latency; the lead-in and tail in the file and revealed by trim; MIDI notes and the pedal example of 4.3; the controller-state rule at `p0` and `p1` with a lead-in and a count-in before the range (the tests of U1b run over an Autopunch range, and 4.3's worked example); refusals of 3.3 and the Cycle refusal; P1 never fires before capture covers `p1` (a slow-writer fake); nothing inside the range; the monitoring switch's first ramp sample is the `p0` sample at every block size; Input Monitoring and Monitor Armed Tracks off cases; after a punch-out on the fly |
| U3 | **Autopunch with Cycle** (3.2, 4.4): the refusal of U2 removed; the ADR 0039 wording (8.3) once its owner rules | Loop four bars, record the middle two each lap, comp the laps | one take per non-empty lap intersection; the pedal rule per lap; `punch_cycle_each_lap_starts_with_its_own_entry_state` (each lap's entry events come from the player's state at its `b`, earlier laps included; a lap chosen later starts with its own; the resumed old piece's restore is the same whichever lap plays; a comp piece cut inside a lap carries no entry events, the stated limit); the lap limit; a lead-in over a comp crossfade does not refuse the pass (after 8.3) |

U1 is small and needs no new surface beyond its engine prerequisite. U1b waits for ADR 0071's installment 1 (C1); its installment 2 (C2) makes locates on external destinations correct and is not required. U2 depends on ADR 0052 decision 18.5's placement rule (slice 10 of that amendment), which it carries if that slice has not landed, and on the mockup of the ruler's punch strip. Conflicts: #733 M1 (the lifecycle matrix and tables: U1 waits for it), #784 T2 (punch during tempo changes: a recording latch clears the continuation, ADR 0066 section 5, and tempo edits are refused while engaged), ADR 0052's slices 8 to 11 (`recording.rs` placement).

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

## Decided (maintainer, 2026-12-10)

The maintainer: "Punch recording: all defaults. Make sure MIDI controller state at punch-in, particularly sustain, is accounted for so playback reproduces the performance correctly." The four open questions are decided as their recommended defaults; the controller-state requirement is section 4.3's controller-state rule.

1. **What is heard inside the range** (the issue's first point): Logic's auto input monitoring, section 6 (the old take until the punch, the input inside, the old take after), following Monitor Armed Tracks and the Input Monitoring button as today.
2. **MIDI across the edges** (the issue's second point): section 4.3, today's take builder: notes started inside the range only; a held note ends at `p1`; with the controller state at each edge as 4.3's controller-state rule says.
3. **The unused `punch` field** (the issue's third point): reused as the plan's punch range (3.4); it already drives placement, the MIDI cut, the live preview and recovery.
4. **Autopunch passes keep their lead-in and tail hidden in the take file** (section 4.2, ADR 0052's capture model), so a late entry or an early exit can be recovered by a trim. Not chosen: discarding what lies outside the range at placement to save disk.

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

## Revision 4 (2026-12-10): the maintainer's answers and the controller-state requirement

1. The four open questions moved to "Decided" as their defaults.
2. Section 4.3 gains the controller-state rule: an entry snapshot of live controller state at the capture start, entry state at each punch edge, the old material's own state restored at each placed end, and no edge event for poly pressure or the parameter-number controllers. Tests were added to U1, U2 and U3.
3. **Two settled rules changed, because the requirement cannot be met as they stood:**
   - The own-clip case of the pedal rule ("only the `b` rule below applies") left the old material after `e` without its pedal. *Case:* an old clip has its pedal down from 24,000 to 144,000, and a take of its own over `[48000, 96000)` cuts it. The resumed old piece's pedal-down lies before its left edge, so it neither plays nor chases (ADR 0052 decision 17), and the old notes after 96,000 lose their sustain. The resumed piece now gets the old material's own state at its first tick.
   - The take builder knew nothing played before the capture start (`midi_capture.rs:1-4`), so a pedal held when Record was pressed could not be in the take (the case in 4.3's entry snapshot). The player now keeps live controller state per armed track and adds it to the capture at its start.

## Revision 5 (2026-12-10, withdrawn by revision 6): controller state as clip entry state

The judging round on revision 4 found five criticals, all in the controller-state block. Each was checked in the code and confirmed:

1. At one sample a clip's note-ons are sent before its controllers (`midi.rs:382-482`), so an event written "before the other events at `b`" still followed a note at `b`.
2. The last live value is not what the destination had in force when an old clip moved the controller later.
3. With `e` off the tick grid (96,010), the resumed piece's first-tick pedal-down at 96,000 superseded the take's release (`midi.rs:423-437`), so the punched notes kept sounding.
4. The chase has one slot per kind for every channel (`midi.rs:861-914`), the instrument path drops the recorded channel (`midi.rs:192-214`), and an external destination gets no controller chase (`external_midi.rs:49-69`).
5. A snapshot event one frame early rounds to session offset 0 with a 96 kHz device and a 48 kHz session (`device.rs:66-69`, `midi_journal.rs:402-404`).

Rather than patch each, revision 5 changes the mechanism. Three were compared:

- **Clip entry state as data** (chosen): a clip carries the state in force at its start, applied at its start sample before its notes and on a locate, to every destination, per channel. It needs a model field, one playback step, a per-channel chase that reaches external destinations, and controllers before note-ons at one sample. A split stores the state in force at the cut in the right half, and a start trim lets its own hidden controllers after an anchor count. So splits, trims, comp cuts and the punch's resumed piece all start with their own state, at the sample, with no edge events. It changes ADR 0052 decision 17 and 17.10 and ADR 0039 A.5 (listed in 4.3).
- **Derive everything in the chase** from the track's content before a point: it still needs data for the take's state at `b`, which the track's content does not hold, and it needs edge events inside a merged clip. It also makes all hidden controllers count, which breaks ADR 0052 decision 8's silent count-in controllers. Rejected.
- **Keep edge events and fix playback around them**: same-sample order and the chase can be fixed, but events live on the tick grid while edges are sample-exact, so the off-grid exit fails. Copies and comp pieces would still lose their state. Rejected.

Revision 4's restore events at `e` in the resumed piece and its timed snapshot are withdrawn. The snapshot is now a record of its own holding the destination's state. The merged-clip events at `b` and `e` stay, and E3 orders them. Because the mechanism changes playback for every clip, it is its own record, ADR 0071; U1b depends on its three installments. *Correction (2026-12-10):* the first draft of this revision said a split hides the right half's earlier events. It does not: an unlooped split is a partition that drops them (`edit.rs:35-69`, ADR 0052 decision 17.5), so the split now stores the state at the cut (E5).

## Revision 6 (2026-12-10): ordinary events on a small footing

The judging round on revision 5 found three criticals, each confirmed by reading: a combined pedal value in the snapshot cannot tell the live holder's own value (an old clip holds 127, live holds 100 and releases before `b`); merged edge events still sit on the tick grid; and the exit restore lacked state inherited from earlier clips. ADR 0071's revision 1 (entry state stored on clips) drew seven more. Following the ruling to prefer the simpler rule and what the incumbents agree on, revision 6 withdraws clip entry state and writes only ordinary events: the player's own state at `b` from a snapshot of live values per holder (S1, S2), and the old material's state at `e` from the chase's fold over the track's visible content (S3), placed at tick resolution with the off-grid case stated exactly. It needs ADR 0071's same-time order (C1); ADR 0071's chase (C2) makes locates on external destinations correct. Revision 5's E1 to E5 and P1 to P5 are withdrawn.

## Revision 7 (2026-12-10): the exit rule

The judging round on revision 6 accepted the shape and found four criticals in S3, each confirmed by reading. Restoring only kinds the take wrote, and only kinds with an old write, left a newly pressed merged pedal down and an old held pedal unrestored. Comparing per recorded channel missed an old winner on another channel after channel resolution. Comparing bank and program separately could resend a bank without its program. And a program restored one tick after an off-grid `e` came after a resumed old note's attack. S3 now compares the state the destination hears, new against old, on every kind, with a pedal's missing old write read as up; restores bank and program as a group; and puts pedal restores at the first tick at or after `e` and every other restore at the tick of `e`, ahead of old notes there.

## Related

ADR 0062 (the typed transport lifecycle, amended by section 9), ADR 0052 (the pre-count zone: the capture model, decision 6's punch floor and no pickups, decision 18.5's placement intersection, 18.7's count-in audio), ADR 0026 (cycle recording stacks takes, the lap limit), ADR 0039 (takes and comping; section 8.3's wording), ADR 0066 (a recording latch clears the continuation; tempo edits refused while engaged), ADR 0011 (record arm and input monitor are runtime state), ADR 0043 (hardware sync). Issues #745, #739, #25, #442, #567, #734.
