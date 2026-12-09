<!-- transit-index
title: A tempo change during play keeps the beat: when the audio callback adopts a plan whose tempo map differs from the one it plays, it re-anchors the transport at that block boundary so the playhead, the loop and the play end keep their musical position and only the rate changes from there; nothing is discarded or reset; a new applied record kind carries the jump so the MIDI clock continues by beat with no offset; a tempo-map change is refused while a take is engaged or a real-time render runs; offline bounce is unchanged
-->
# ADR 0066: A tempo change during play keeps the beat

- **Status:** proposed 2026-12-09, for a judging round (issue #784, milestone v0.8.0). Amends ADR 0043's Amendment 2026-12-09 item 4 and the sync output modes amendment (2026-12-09 (2)) where section 9 says so. The choices listed under "Decided by delegation" are the maintainer's to overturn.
- **Date:** 2026-12-09
- **Implementation:** not started. Installments in section 8, kept as a checklist in #784.
- **Reopen when:** ADR 0043 slice 3 builds its runtime musical map (section 4 of that record) and a beats-primary transport (option B below) becomes the cheaper way to hold both rules; tempo ramps (continuous tempo between events) enter the tempo map; a capture shows that Ableton Live and Logic Pro agree on a behavior at the instant of a tempo change that this record chose differently (section 2 marks what is inferred); the audio track timebase default (open question 1) is changed; recording across a tempo change (installment T5) is scheduled.

## Why a new record

No record owns the transport's position. ADR 0062 owns the transport lifecycle on the host side (phases, requests, capabilities), not the callback's timeline. ADR 0043 owns what the sync outputs send for a given transport, and its 2026-12-09 item 4 was written to live with today's behavior. ADR 0052 owns the pre-count zone's signed positions. The tempo map and the retime of material on a tempo edit have no record of their own (they are described in `crates/engine/src/retime.rs`'s module documentation). The rule here is a transport rule that several records lean on, so it gets its own number and amends the two ADR 0043 texts that depend on the old behavior.

## Context

Facts read at `main` f0ce829f. Paths are under `crates/`; `P/` is `crates/playback/src/`.

### 1. How each part represents position today

- **The callback's transport is in session samples.** `Transport` (`P/player/audio.rs:121-162`) holds `render_position: Samples` (the first sample of the next block to render), a `timeline_map::Timeline` (`P/timeline_map.rs:107-117`) whose position is a rational number of session samples advanced per consumed output frame at a fixed `Rate` (session over device rate times speed, not tempo), `looped: Option<Range>` and `end: Option<Samples>`, all samples. The timeline advances in `consumed` (`P/player/audio/transport.rs:491-515`) and wraps at the loop end in `Timeline::advance` and `wrap` (`P/timeline_map.rs:220-291`); the render side wraps in `render_next` (`P/player/audio/render.rs:36-48`) and advances `render_position` by the block (`:168-172`). No tempo appears anywhere in the transport.
- **The plan handed to the callback carries the session, and with it the tempo map.** The control side writes each plan's map into the `MapBook` before publishing the plan (`P/plan_bridge.rs:324-357`). The callback adopts a plan only between blocks, when no rendered block is pending (`plans.service(plans, self.pending == 0)`, `P/player/audio/render.rs:285`, and after each consumed block, `:305`; adoption itself `P/plan_bridge.rs:783-811`, at most once per callback). Adopting a plan touches neither the timeline nor `render_position`; while playing it publishes a Basis record (`applied_basis`, `P/player/audio.rs:436-450`).
- **The mix derives everything musical from the sample position, per block, with no memory.** `render_active` splits a block at tempo and meter changes (`mix/src/tempo_split.rs:13-55`, `time/src/tempo.rs:83-95`); plug-ins get their transport from the session's map at the block's sample (`transport_at`, `mix/src/automation.rs:240-258`); MIDI clip notes are found per block by their on and off samples under the session's map (`schedule_notes`, `mix/src/midi.rs:26`; `played_note`, `:251`); the metronome click is computed per block from the map at the block's sample (`click::render`, `mix/src/click.rs:35-57`); automation is a pure function of the absolute sample (ADR 0058). Clip-derived events queued past the block carry a transport epoch and are cancelled when it changes (`mix/src/events.rs:153-155`, `mix/src/events/engine.rs:296-308`).
- **The tempo map** holds step changes in ticks (960 per quarter) and maps tick 0 to sample 0 (`time/src/tempo.rs:5-6, 41-46, 232-274`); every position before the first change, including the pre-count zone's negative positions, is on one linear segment through tick 0 (ADR 0052 section 2). Conversions scan the events linearly (`tick_to_samples_f`, `samples_to_ticks_f`); the click already calls them several times per block on the audio thread.
- **Clips and the loop: samples in the document, retimed by the engine.** Positions are stored in samples. A tempo command (`event.tempo`, `event.tempo_constant`, `event.tempo_remove`, `event.tempo_scale` and the tempo operations, `engine/src/cmd/event.rs:12-31, 117-152`) calls `retime_after_tempo` (`engine/src/lib.rs:1126-1138`), which re-places musical material from the gesture's base so a drag does not accumulate rounding (`retime_base`, `:240`). What moves (`engine/src/retime.rs:1-18, 106-145`): on ticks-timebase tracks, clip starts and automation (a MIDI clip is musical end to end; an audio clip keeps its length and audio, so it is not stretched), markers, key changes, the selections and the loop range (`:138-140`). What stays: samples-timebase tracks, time-locked clips (Logic's Lock SMPTE Position), **the playhead**, the song start, pre- and post-roll. A new audio track is samples timebase; MIDI and instrument tracks are ticks (`model/src/track.rs:343`, `ticks_timebase: kind.is_midi()`). Following clips (ADR 0063, not built) will be musical end to end on any track.
- **The loop reaches the callback separately from the plan.** The host compares the loop it wants (`wanted_loop`, `ui-studio/src/host/transport.rs:164-170`) with the loop it last sent and, on the next interface step, admits a SetLoop (`retarget_loop`, `:175-194`; `Command::SetLoop`, `P/player/audio.rs:48`). After a tempo edit the new plan and the SetLoop arrive at different callbacks, in either order.
- **Recording in progress is placed by a linear sample clock from the latch.** The pass clock is the latch's session sample plus the output frames consumed since (`pass_clock`, `ui-studio/src/host/recording.rs:453-459`); MIDI events are captured with their device frame (`P/midi_capture.rs`) and the journal keeps frames and the latch (`engine/src/midi_journal.rs:28-40, 86-93`); laps are cut by the loop's sample length. A take does not exist in the document until it is placed, so `retime` never sees it.
- **The pre-count zone** is negative samples and ticks (ADR 0052 section 2); its tempo is bar 1's (section 3).
- **The typed transport lifecycle** (ADR 0062) names the phases; `record_engaged` is RecordPending, CountIn, WaitingForClock, Recording and StopPending Resume (`ui-studio/src/host/lifecycle/readers.rs:22-31`); the real-time render is the Rendering phase. Engine guards read capabilities (`blocked_while_recording`, `engine/src/lib.rs:904-906`).
- **Readouts.** The callback stores the consumed position in samples (`shared.position`, `P/player/audio/transport.rs:510`); the host copies it into `engine.transport.position` (`publish_pair`, `ui-studio/src/host/drive.rs:473-481`); the interface formats Bars|Beats through the session's map. The stopped playhead is saved as `edit.playhead`, samples (`model/src/session.rs:208-209`), and `retime` does not move it.
- **Applied records and the clock sender.** Every transport change is published with its output frame, session position, plan and compensation (`AppliedKind`, `P/player/audio/applied.rs:85-109`). The sender continues a running clock across a Basis, speed or loop record by the next-tick rule (`clock_continue`, `P/player/midi_out/sync/clock.rs:869-895`; `react`, `sync/schedule.rs:70-104`): the next crossing keeps its session sample and the crossings after it are numbered on, with a sub-tick shift (ADR 0043, Amendment 2026-12-09 item 4).
- **Real-time render and offline bounce.** The real-time render taps the live callback by position and fails when the position jumps (`Failure::Jumped`, `P/realtime_render.rs:266-268`). The offline bounce renders a session snapshot with no live transport.

**What this produces (issue #784, traced device-free at f0ce829f).** A playhead B beats past the start of a single-tempo session moves to B times new over old tempo. 60 to 120 BPM at bar 3 beat 1 moves it 8 beats, onto the end of a four-bar loop; each 1 BPM step there moves it 3.2 clock pulses. A receiver counting MIDI clock is out of step by the accumulated jump (69 pulses for 60 to 90 BPM in steps). A beat the jump carries behind the render position is never clicked. Pushed past the loop end the playhead plays on instead of wrapping (`Timeline::set_loop`'s rule for a position past a new end, `P/timeline_map.rs:180-197`; read from the code, not traced).

### 2. What Ableton Live and Logic Pro document

Read from the vendors' manuals on the web; "documented" means the manual says it, "inferred" that it follows from what the manual says, "not documented" that neither says it.

- **The playhead across a tempo change during play: not documented by either.** Live: "Live will respond to tap tempo changes immediately" and tempo can be automated "to create smooth or sudden tempo changes along the song timeline" (Live 12 manual, Audio Clips, Tempo, and Warping, 9.1). Logic's tempo pages describe the Tempo track and Tempo List only. The evidence for "keep the musical position" is the maintainer's observation (2026-12-09): a hand sweep of Live's tempo from 50 to 250 BPM during play stayed locked on a hardware sequencer following Live's clock, and smooth.
- **Positions are musical by default.** Logic, documented: "A change in the project tempo moves the events"; Lock SMPTE Position keeps events at an absolute time "when tempo changes are made" (Logic Pro user guide, Lock and unlock events' SMPTE positions). Logic 9.1.6, documented: "If you change the tempo at a particular project position, the length of regions at, and after, this position changes", and "You won't hear a difference in the playback speed of the imported audio." Live: unwarped clips' anchoring in bars is reported in user forums only (secondary).
- **Audio that does not follow tempo.** Live, documented: "When the Warp switch is off, the sample plays at its original tempo, unaffected by the Set's current tempo." Logic, documented: audio regions with Flex and Follow off "keep their original tempo, and do not conform to the project tempo"; "MIDI regions always follow the project tempo." What a playing unwarped clip does at the instant of the change: not documented by either.
- **The loop or cycle across a tempo change:** not documented by either (Logic shows the locators "in both beats and time formats"). Inferred from "positions are musical": the cycle stays on its bars, as transit's `retime` already does.
- **Tempo changes while recording.** Live, documented: "Live allows you to change the tempo at any time before, after and even during recording" (Recording New Clips, 19.4). Logic, documented: "All tempo changes made when Logic Pro is in record mode are stored as tempo change events on the Tempo track", behind the project setting "Allow tempo change recording". What happens to an audio take spanning the change: not documented by either.
- **MIDI clock output across a tempo change:** not documented by either beyond "Live can send MIDI Clock messages" and Logic's "Every time you start playback, a Song Position Pointer (SPP) message is also sent."

The two agree, as far as they document, that positions are musical and that unfollowing audio keeps its own speed. The maintainer's decision for #784 (follow what they agree on: a tempo change during play keeps the playhead's musical position and changes the rate from there) rests on the observed Live behavior, not on a manual sentence.

## Decision

### 1. The rule

1. **Musical position is kept.** While the transport plays, when the callback adopts a plan whose tempo map differs from the active plan's, the transport is re-anchored at that adoption boundary: the first output frame presenting the first block rendered under the new plan presents the same musical position (the same fractional tick) that it would have presented under the old plan. From that frame on, positions advance under the new map.
2. **What is re-anchored, and by which function.** Every transport position the callback holds: `render_position`, the timeline's position at the boundary, `looped`'s start and end, `end`, and a waiting start's `from`. Each position P under the old map M0 becomes P' under the new map M1 with the engine's own conversion: `to_samples(M1.tick_to_samples_f(M0.samples_to_ticks_f(P)))`, which equals `retime::Conversion::at` (`engine/src/retime.rs:79-94`), so the callback's loop equals the loop `retime` wrote into the document, to the sample. The playhead keeps the sub-sample remainder in the timeline's fraction (the timeline is rational), so a sweep of many edits does not accumulate rounding; `render_position` takes the rounded value.
3. **Nothing else changes.** The pending block is not discarded, the output converter is not restarted, no plug-in or instrument is reset, no all-notes-off is sent, the speed is unchanged, and loop engagement is preserved: a playhead before the loop end is before the re-anchored loop end (the conversion is monotonic), one exactly at an engaged loop end stays pre-wrap. The transport identity (epoch) advances, as a speed change does, so clip-derived note-ons queued under the old map are cancelled and re-derived under the new one; releases stay queued (`mix/src/events.rs:1118-1126`).
4. **An edit after the playhead moves nothing.** When the two maps agree up to the playhead, P' equals P exactly (the conversion sums the same prefix in the same order, `engine/src/retime.rs:24-31`): today's behavior. A Tempo record (rule 5) is still published, because the map the sender schedules with changed.
5. **A new applied record kind, Tempo.** The re-anchor is published as `AppliedKind::Tempo` at the boundary frame with the new position, in place of the Basis record that adoption publishes today. It names the new plan. Its meaning for every consumer: the musical position is continuous at this frame; the session sample is not.
6. **It does not depend on which command changed the map.** Typed, wheel, drag, tap, a learned controller, a tempo operation, a tempo-event drag or delete, undo, redo: the callback compares maps, not commands.
7. **Stopped.** A tempo edit while stopped keeps the stopped playhead on its beat too: `retime` moves `edit.playhead` with the selections, and a parked Player's position is re-anchored at adoption by the same function (rule 2). Delegated (choice 5).
8. **Refused while a take is engaged or a real-time render runs.** A document change that changes the tempo map (any command, undo or redo) is refused while `record_engaged` is true (count-in included) or the lifecycle is Rendering, with a status message and the map unchanged. Recording across a tempo change is installment T5, not decided here.
9. **Offline bounce is unaffected.** It renders a snapshot with no live transport; its output is bit-identical before and after this record.

Measured property that the tests hold this rule to: at every output frame of a play that crosses N tempo adoptions, the presented tick differs from the tick obtained by integrating the tempo in force for each rendered block by less than one sample's worth of ticks, independent of N.

### 2. What the user hears and sees at the instant

- **MIDI and instrument tracks, the metronome, following audio (ADR 0063) and automation:** continuous. The playhead is on the same beat, so each note's on and off, each click and each automation value are where they were in beats; a note sounding across the change ends on its beat at the new tempo. The click is stateless and reads the same continuous tick, so no beat is skipped or doubled; blocks already rendered under the old plan keep their clicks, and they are presented before the boundary.
- **Audio clips that do not follow tempo** play what is under the playhead. On a ticks-timebase track the clip's start stayed on its bar (`retime`) and the playhead is on its beat, so the read point inside a clip that is playing moves by its elapsed part times the tempo ratio minus one. On a samples-timebase track (the default for an audio track) and for a time-locked clip, the clip stayed in time and the playhead moved in time, so the read point moves by the playhead's whole move. Either way the move is heard as a cut, the same cut a locate makes. No fade is added (no unasked processing). Before this record the samples-timebase case was continuous and the ticks-timebase case jumped; the move now goes where the musical grid puts it. Delegated (choices 2 and 3); open question 1.
- **Tails and delay compensation.** Reverbs, delays and every plug-in tail continue (nothing is reset). The mix renders ahead by its compensation; the boundary is at the render position, so what is heard is continuous in beats at the boundary frame plus the compensation, exactly as rendered.
- **Disk-backed sources** (ADR 0035): a read point that moves past a clip's ring misses until the ring refills, as after a locate. The host primes the disk at the re-anchored position when it sees the Tempo record (installment T2).
- **Readouts.** Bars|Beats is continuous; Min:Secs and timecode jump by the playhead's move (inferred to match Logic, where positions are musical and the time display follows them).

### 3. Edits before and after the playhead, several tempo events, undo and redo

- Before the playhead (including bar 1's tempo in a single-tempo session): the playhead keeps its tick; its sample moves.
- After the playhead: nothing moves (rule 1.4); the new tempo takes effect when playback reaches it.
- Several tempo events: the conversion goes through each map piecewise; only the musical position at the boundary matters, so any combination of edits before and after is one re-anchor per adoption.
- Several edits adopted at once (the callback adopts at most one plan per callback and skips plans it never adopted): the conversion is from the plan it played to the plan it adopts, never through the skipped ones.
- Undo and redo during play are map changes like any other: undoing a tempo edit returns the playhead to the same beat under the old map (its sample returns to where it would have been).
- The pre-count zone: the conversion is linear through tick 0 before the first event, so a playhead in the zone keeps its negative tick.
- Meter edits do not change the sample-to-tick mapping (ticks count quarters) and do not re-anchor.

### 4. The loop and the play end

The loop is re-anchored in the callback with the plan (rule 1.2), never by a separate SetLoop: the host, after a tempo edit that `retime` applied to the loop, records the loop it sent as the re-anchored one (`loop_seen`), so no SetLoop races the plan. Because the conversion is monotonic and identical to `retime`'s, a playhead inside the loop stays inside it and wraps at the loop end every lap, at any step size. The play end (`end`, a Play Selection's stop point) is re-anchored the same way. A user's own loop change still travels as a SetLoop, as today.

### 5. Recording, count-in and the real-time render

- **While a take is engaged (count-in included), a tempo-map change is refused** (rule 1.8). The pass clock, the journal, the lap cuts and recovery all assume a linear sample clock from the latch; a re-anchor mid-pass would place everything after it off its beat. Live documents allowing tempo changes during recording; this is a recorded departure until T5.
- **T5 (not scheduled, for the maintainer):** MIDI recording across a tempo change: the pass is placed through the applied records (Start, Wrap, Tempo) instead of a linear clock from the latch, each event converted to its tick under the map in force when it was captured; the journal carries the Tempo records so recovery places the same. An audio take spanning a tempo change stays refused until a take can carry the map it was recorded under (with ADR 0063's Follow Tempo); recorded audio is time and cannot sit on the grid on both sides otherwise.
- **The real-time render** would fail with `Jumped` at a re-anchor; a tempo edit during it is refused instead (rule 1.8).
- **Punch:** a punch-in on the fly makes `record_engaged` true from that point; before it, tempo edits re-anchor as in play.

### 6. MIDI clock

A Tempo record continues the running clock **by beat**: crossing k is model tick 40 k under the record's map, with no next-tick shift (ADR 0043 item 4's D and E are zero by construction, because the musical position did not move). Crossings already sent are never retimed; crossings of the old run after the record's frame are timed under the new map. The interval across the change lies between the old and the new period, so the spacing rule (half the smaller local period) never faults. A pulse-counting receiver therefore stays on transit's beats with a new period from the next crossing: no offset, no Stop, no Song Position, in every output mode. A Tempo record that arrives while a start is unsent replans that start at the same musical position under the new map (the Basis rule of the #733 loop fix, applied by tick). When a ninth run would be queued (2026-12-09 item 6), a Tempo run never makes a gap: the run before it is extended to the newer record's frame instead of being dropped, so no crossing is lost; its crossings in that stretch are timed under the older map (delegated, choice 9).

### 7. Real-time cost and where it lives

- **Audio thread:** at each adoption while playing, one map comparison (pointer identity when the control side reuses the map, else a slice compare bounded by the tempo events) and at most five conversions, each a linear scan of the tempo events the click already makes per block. No allocation, lock or wait. The old plan is still held at adoption (it travels back in the envelope, `P/plan_bridge.rs:794-811`), so both maps are at hand.
- **Below the interface crate:** the rule lives in `transit-playback` (the callback) and `transit-engine` (the guard, the stopped playhead). The host's part is one `loop_seen` update and a disk prime, both re-expressed when the host moves to its own crate (ADR 0062, deferred move); another front end gets the behavior from playback and the engine alone.
- **The boundary frame with a rate converter:** at equal rates the timeline has consumed exactly to `render_position` at adoption. With a converter running ahead, the timeline reaches the re-anchored position at the frame presenting the new block by the lead mechanism Play already uses (`Timeline::lead_in` and `Transport::hold`, `P/timeline_map.rs:199-212`, #725).

### 8. Installments

Each lands on its own with its tests and negative controls (runbook rules). Crates in parentheses.

- **T1, the guards (engine).** Refuse a tempo-map change while `record_engaged` or Rendering, in `execute` and in undo and redo; `retime` moves `edit.playhead`. Tests: `a_tempo_edit_while_a_take_records_is_refused_and_the_map_is_unchanged`, `undo_of_a_tempo_edit_while_recording_is_refused`, `a_tempo_edit_during_a_count_in_is_refused`, `a_tempo_edit_during_a_real_time_render_is_refused`, `a_tempo_edit_while_stopped_keeps_the_stopped_playhead_on_its_beat`. Small.
- **T2, the re-anchor (playback; host one line).** Rules 1.1 to 1.7 in the callback; `AppliedKind::Tempo`; the host's `loop_seen` and disk prime; `retime.rs`'s module documentation says the playhead keeps its beat. Device-free tests through the real callback: `a_tempo_edit_before_the_playhead_keeps_its_tick`, `a_tempo_edit_after_the_playhead_moves_nothing`, `several_tempo_events_re_anchor_through_both_maps`, `undo_and_redo_during_play_return_the_playhead_to_its_tick`, `a_tempo_edit_in_the_pre_count_zone_keeps_its_tick`, `a_sweep_of_two_hundred_steps_stays_within_one_sample_of_its_tick`, `a_sweep_inside_a_loop_wraps_at_the_loop_end_every_lap` (60 to 120 at bar 3 beat 1 in a four-bar loop, today's failing case), `a_tempo_edit_keeps_the_pending_block_and_resets_nothing`, `the_metronome_clicks_every_beat_through_a_50_to_250_sweep` (onset count equals beat count, none doubled), `a_note_sounding_across_a_tempo_edit_ends_on_its_beat`, `the_loop_arrives_with_the_plan_and_no_set_loop_follows`, `offline_bounce_is_bit_identical_before_and_after` (an in-process comparison). Medium.
- **T3, the clock (playback, sender).** Section 6. The acceptance test, through the real callback and sender with the pulse-counting receiver models (built on the loop trace harness of the #733 loop fix): `a_50_to_250_bpm_sweep_during_play_keeps_the_receiver_on_transits_beats`, in small steps, in every output mode, with the variant `_inside_a_loop`; each asserts the receiver's count equals transit's crossing count at every beat, no port fault, no counted gap and no lost pulse. Also `a_tempo_record_while_a_start_is_unsent_keeps_the_starts_beat` and `a_ninth_record_in_a_sweep_extends_the_previous_run_and_loses_no_crossing`. The acceptance case "while recording" is `a_sweep_while_recording_is_refused_and_the_receiver_stays_on_beat` until T5. Medium.
- **T4, documentation.** The user guide: what a tempo change during play does, what audio that does not follow tempo does, and that tempo is fixed while recording. ADR 0043's two texts per section 9.
- **Hardware check by the maintainer:** a hand sweep from 50 to 250 BPM during play inside a loop, on the hardware sequencer used for the comparison, stays smooth and locked; the metronome never drops a click.
- **T5 (not scheduled):** section 5.

### 9. What this supersedes

- **ADR 0043, Amendment 2026-12-09, item 4:** for a Tempo record, the next-tick rule and its count offset are replaced by section 6 (continuation by beat, no shift). Its sentences from "A receiver that counts song position keeps counting from where it was" to "An edit after the playhead changes nothing before it" no longer describe transit. Basis records (a plan change with the same tempo map), speed and loop records keep item 4's rule, whose D and E are zero when the map did not move. The item 4 entry of that amendment's delegated list (accepting the receiver's offset) is superseded.
- **ADR 0043, Amendment 2026-12-09 (2), sync output modes:** the section 3 bullet "Tempo edits while playing" is replaced by: "A tempo edit while playing keeps transit's musical position (ADR 0066); the run continues by beat with a new period, in every mode, and the receiver's count stays on transit's beats." The Known limits entry beginning "In Pattern (and Song: position at start), a tempo edit before the playhead" is removed; its last sentence names this question.
- **`retime.rs`'s module documentation:** "the playhead" leaves the list of what stays.

## Options considered

| | A. Re-anchor at adoption (chosen) | A2. Engine retimes the playhead and sends a Locate | B. Beats primary, samples derived | C. Tempo edits during play apply from the playhead forward |
|---|---|---|---|---|
| Heard at the instant | MIDI, click, automation continuous; unfollowing audio cut at its new read point; tails continue | as A plus a locate: pending block discarded, converter restarted, a sync locate per edit | as A | nothing moves; the edit lands as a new tempo event at the playhead |
| Edit after the playhead | no move (exact) | no move | no move | as typed |
| Edit before the playhead | playhead keeps its beat | keeps its beat, one UI frame late | keeps its beat | rewritten into an event at the playhead: the document is not what was typed; contradicts Live's global song tempo |
| Loop | re-anchored with the plan, wraps exactly | plan and Locate race the SetLoop | musical by construction | unchanged |
| Recording | refused; T5 later | refused | placement rewritten in ticks | allowed, but the edit is rewritten |
| Undo and redo | symmetric | symmetric, each a locate | symmetric | undo removes an event the user never placed |
| MIDI clock | continuous by beat, no offset | Song modes get Stop, SPP, Continue per edit; Pattern sends nothing but the run restarts | continuous | continuous (nothing moved) |
| Metronome | every beat | gaps at locates | every beat | every beat |
| Real-time render, offline bounce | render refused during edits; bounce identical | as A | bounce identical; render path rewritten | identical |
| Real-time cost | a compare and five conversions per adoption | none on audio; one locate per edit | ticks-to-samples per block for every consumer | none |
| Crates, size | playback, engine, host one line, sender; medium | engine, host; small, but a locate per edit and a race | playback (timeline, history, placement), sender, mix boundary, recording, every sample-position test; very large | engine; small |
| Risk | the boundary frame with a converter; loop engagement; disk misses | audible discontinuity per step of a sweep; ordering race | rewrite of the callback's core during the v0.8.0 sync gate | changes what an edit means |

A2 makes every step of a sweep a locate. B is the general form and ADR 0043 section 4 already plans a runtime musical map for clock follow; it can replace A when that lands, and A does not block it (reopen condition). C keeps the callback untouched but rewrites the user's edit and departs from both conventions. A is the smallest design that keeps the beat everywhere the musical grid owns position, and it is one function applied at one boundary.

## Consequences

- A tempo sweep during play keeps MIDI, the click, automation and hardware following transit's clock on the beat, inside a loop and out.
- Audio that does not follow tempo is cut at each tempo step while it plays; on a default audio track that cut is the playhead's whole move. Following clips (ADR 0063) and warped material avoid it.
- Tempo is fixed while a take is engaged and during a real-time render until T5.
- The sync output modes' worst known limit (a Pattern device out of step until the next Stop and Play) disappears at its source.

## Alternatives rejected

- **Leave the transport in samples and fix the clock sender alone** (count by transit's moved beat, sending Song Position or restarting): the click, the loop wrap and the readout would still jump; it moves the defect to the receiver.
- **Hold tempo edits made during play until Stop:** not live; contradicts both conventions.
- **Keep a playing unfollowing audio clip continuous until its next start:** needs per-clip voice state the stateless mix (ADR 0058) does not have; open question 1 keeps the question.

## Decided by delegation; the maintainer may overturn

1. A new ADR rather than an amendment (why at the top).
2. Unfollowing audio on a ticks-timebase track plays what is under the playhead (a cut at the instant, no fade). Alternative: keep its read point continuous until its next start.
3. Samples-timebase and time-locked audio jump by the playhead's move (Logic's Lock SMPTE Position semantics, inferred). Alternative: the same as choice 2's alternative.
4. Tempo-map changes refused while a take is engaged (count-in included) and during a real-time render, until T5. Alternative: allow MIDI only once T5 lands (Live allows both).
5. The stopped playhead keeps its beat too.
6. The playhead's sub-sample remainder carried in the timeline.
7. A loop moved by a tempo edit travels with the plan; the host sends no SetLoop for it.
8. The transport epoch advances at a re-anchor (clip-derived note-ons queued under the old map cancelled, releases kept), as a speed change does.
9. A Tempo run never drops crossings at the eight-run limit; the previous run is extended instead.
10. No Song Position or Stop for any mode at a tempo edit.
11. Option A now; option B re-examined when ADR 0043 slice 3 builds its runtime map.

## Open questions

1. **The audio track timebase default.** New audio tracks are samples timebase (inherited from Pro Tools). Logic places regions musically by default and Live's arrangement clips start on bars (forum reports). With this record, the default decides whether an audio clip under the playhead is cut by its elapsed share or by the playhead's whole move. Not decided here.
2. **The instant in Live and Logic.** What a playing unwarped clip does at the moment of a tempo change is documented by neither; a capture from each would settle choices 2 and 3.
3. **Releases queued under the old map.** A clip note-off already queued past the block keeps its old-map time and may end a note early by up to the queue's reach; T2's test `a_note_sounding_across_a_tempo_edit_ends_on_its_beat` decides whether releases must be re-derived too.
4. **Automation writing during a tempo edit.** A point written in the interface frame between the edit and the readout of the re-anchored position is stamped with an old-map sample; whether that frame matters is for T2 to measure.
5. **Whether v0.8.0 needs T5.** The issue's acceptance names recording; this record refuses instead.
