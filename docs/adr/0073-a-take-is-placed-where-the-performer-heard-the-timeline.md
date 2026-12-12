<!-- transit-index
title: A take is placed where the performer heard the timeline: audio and MIDI captured at a moment are placed at the heard position of that moment (ADR 0072), which is today's placement less the plan's delay compensation A taken once, at the latch, for the whole pass; the lead before the latch, laps, punch edges, the pass's end, the count-in and the pre-count zone all follow from that one shift; a change of A during a pass marks the take approximate; Low Latency changes A and placement follows it; the #801 click fix and this rule land together; takes already recorded stay where they are
-->
# ADR 0073: A take is placed where the performer heard the timeline

- **Status:** proposed 2026-12-12, for judging (issue #801's related defect; milestone v0.8.0 if the maintainer keeps it there). Not built.
- **Date:** 2026-12-12
- **Implementation:** not started. Installments P1 to P3 in the Installments section. P1 lands in the same landing chain as the #801 click fix (section 5).
- **Reopen when:** the maintainer chooses a per-track "keep the monitored timing" placement (question 1); ADR 0072 changes its definition of the heard position or of `A`; a backend gains an output-only latency measurement (ADR 0072 rule 2.15), which does not change this rule but changes what "heard" is verified against; a tester reports takes landing early or late by a constant in a session with plug-in latency.

## Context

Facts were read at `main` 9dc69e96 and paths are under `crates/`, unless a branch is named. *Observed* means read in the code or a document, or measured by the run named; *inferred* means reasoned from what was read, not run.

### 1. How a take is placed today (observed)

- **The latch.** A record start publishes a `start::Point { host_ns, output_frame, position }` (`playback/src/player/audio/transport.rs:206-209`). `output_frame` is the output frame that presents the record start's **render** position (with the converter's lead, #724, #725); `host_ns` is that frame's presentation time through the output clock map (`start_basis`, `:12-25`). Nothing in it reads the plan's delay compensation.
- **Audio input.** The clock worker maps `host_ns` to the input frame captured at that time (`playback/src/record/start/mapping.rs:83-90`); without a valid input map it falls back to the duplex ordinal and marks the take approximate (`:92-110`). The take writer starts the file at that input frame (`record.rs:784-786`). The engine places the file's first sample at the plan's `start`, the latch position, and cuts laps and punch pieces from there (`engine/src/io/recording.rs:802`, `:848`, `take_pieces` `:1097-1120`, `take_laps::laps` with its `lead`).
- **MIDI input.** A live event is stamped with the output frame presented at its arrival host time plus the ingress lookahead (`player/audio.rs:660-668`; `LOOKAHEAD` = 128 frames, `player/native.rs:16`) and captured at that frame (`:684-697`). The journal turns it into session samples since the latch (`engine/src/midi_journal.rs:402`).
- **The clocks carry the device's delays, not the mix's.** Output stamps claim the presentation time of a frame; input stamps the capture time, corrected by a stored loopback calibration (`audio-backend/src/time.rs:31-46`; ADR 0072 Context section 3). So a sound played at host time `t` lands at the **render position presented at `t`**. The mix's compensation `A` (the active plan's `engine.latency`, ADR 0072 Context section 2) is subtracted nowhere in placement (searched `playback/src/record`, `playback/src/player/audio`, `engine/src/io`, `engine/src/midi_journal.rs`). Its only readers outside the mix are the applied-evidence publisher and the external MIDI sender, which sends a track's notes `A` late so they sound with the music (`player/audio/external.rs:484`, `delay_ns`); an External Instrument's notes are not delayed (`:144-146`).
- **What the performer hears at `t`.** Main's audio leaving the converter at `t` is the render position presented at `t` less `A`: ADR 0072 definitions 6 and 7 (the heard position). So today a take lands `A` after the place the performer heard when they played.
- **The click.** Until #801's fix the metronome is added to Main after the masters without compensation (`mix/src/active.rs:749-754` on the fix's base), so it is heard `A` **before** the music of its beat. A performer following the click plays at the render position and is placed on the beat; a performer following the music is placed `A` late. The fix (`fix/801-click-delay-compensation`, head 60c47908) delays the click by `A`, so the click is heard with the music, and both kinds of performer are then placed `A` late.

### 2. The reproduction (observed: one device-free run)

A throwaway test (written in a scratch checkout of `main` 9dc69e96 and not committed) opens a whole `Player` on the scripted native fake with capture (`FakeBackend::with_capture`, `pump_capture`; ASIO duplex, 48 kHz, 256-frame blocks, scripted `Stamp::INVALID`, so the start is placed by the duplex ordinal and the fake's round trip is zero: input frame `n` is captured when output frame `n` is presented). Session: a dry mono track with a unit impulse at timeline sample 48,000, panned left; a mono armed track on input 1, panned right; a fake plug-in (a gain reporting 2,400 samples, made through `PluginTestHooks`) on a third track or on the armed track. Pass 1 records from 0 and finds the output frame at which Main presents the impulse. Pass 2 repeats it with a unit impulse on input 1 at exactly that frame: a performer playing exactly to what they hear. The take's impulse index is its timeline position (the file's sample 0 is placed at the latch position 0).

| Latent plug-in | Low Latency | Monitor Armed | Plan `A` | Beat presented at | Take impulse placed at | Error |
|---|---|---|---|---|---|---|
| none (control) | off | off | 0 | 48,000 | 48,000 | **0** |
| unarmed track | off | off | 2,400 | 50,400 | 50,400 | **+2,400** |
| unarmed track | off | on | 2,400 | 50,400 | 50,400 | **+2,400** |
| armed track | off | on | 2,400 | 50,400 | 50,400 | **+2,400** |
| armed track | on (0 ms) | on | 0 (2,400 saved) | 48,000 | 48,000 | **0** |
| unarmed track | on (0 ms) | on | 2,400 | 50,400 | 50,400 | **+2,400** |

The control proves the fixture's round trip is zero, so the error is `A` and nothing else. With Monitor Armed on and the plug-in on another track, the performer's own monitored impulse left Main at 52,800: they heard themselves `A` after playing, aligned with the music of render position 50,400, which is where today's placement puts the take (section 6 of the Decision). With the plug-in on the armed track the fake reports latency without delaying, so its monitored timing is not representative and is not used.

### 3. What other records say

- **ADR 0015, Low Latency amendment rule 7:** "Do not restart capture or alter its latch/placement when publishing the plan." Rule 2: instruments, MIDI effects and hardware inserts are never bypassed, and "Unrelated high-latency playback tracks can still set L". The last row of the table confirms it: Low Latency does not touch a latent plug-in on a track that is not armed or monitored.
- **ADR 0069 section 4.6:** "Latency placement is today's: audio pieces are placed from the latch through the take writer's input alignment, and the intersection is taken on those timeline positions, so the placed edges are exactly `p0` and `p1`. MIDI events are stamped on the device-frame clock against the latch, as today."
- **ADR 0062 B9:** the recording clock and the live take preview keep the latch and the output-frame clock.
- **ADR 0058 P.8:** a written automation point is stamped at the read position of its stage where the move was applied, so playback reproduces what the move acted on. That is a different question (where a control change acted on audio) and is not changed here.
- **ADR 0072** (proposed, branch `docs/adr-heard-position`, judged settled except its section 4.2): defines the heard position, `A`, the block that presents a frame, and the approximate interval after a change of the latency table. Its section 3 keeps recording on the render position and names "punch in on the fly at the drawn playhead, with ADR 0069's input placement" as a later change.
- **ADR 0016 section 3, ADR 0015 section 5, ADR 0020:** the loopback calibration and the hardware insert and External Instrument measurements time a round trip. The loopback click is added to the device buffer by driver sample position, outside the plan (`playback/src/loop_probe.rs:1-12`), and the native backends apply it to the input stamps only (ADR 0072 Context section 3).

### 4. What the incumbent workstations document

- **One incumbent** (its current manual, read 2026-12-12): a per-track option, on by default when the track monitors its input, that "adjusts the timing of the recording to match what is heard through" its monitoring, recommended off "when recording acoustic instruments or relying on external monitoring"; and a separate option that drops compensation for input-monitored tracks, so they have "the lowest possible latency" at the cost of timing against compensated tracks. Whether its placement of a recording subtracts the plug-in delay of other tracks is **not stated** in the pages read: not verified.
- **The other incumbent:** the pages fetched returned only the guide's table of contents (a page on plug-in latencies exists). **Not verified.**
- So the "defer to the incumbents" rule gives no settled answer for the case here. The one documented option is about the performer's own monitored timing, which is question 1.

## Decision

### 1. Definitions

1. **`A`, heard position, block presenting a frame:** as ADR 0072 definitions 1 to 7. This record adds no other meaning of "heard".
2. **Latch block.** The block the mix renders whose first render sample is the latch's render position (the record start's `from`, or the render position at the latch's output frame for a record started while playing).
3. **`A_L`.** The `A` the mix reports for the latch block, in session samples. With delay compensation off it is 0 until installment P3 (rule 2.8).
4. **Today's position** of a captured sample or event: the session position the current code gives it (Context section 1): for audio, the latch position plus its distance from the take's first input frame; for MIDI, the latch position plus its session samples since the latch.

### 2. Rules

1. **The rule.** Every sample of an audio take and every event of a MIDI take is placed at its today's position less `A_L`. Because today's position of material captured at host time `t` is the render position presented at `t` (Context section 1, measured in section 2), this is the heard position at `t` (ADR 0072 definition 7) whenever `A` equals `A_L` for the `A` render samples before `t` and no Start or Locate falls inside them. Where `A` differs, rule 2.4 says what is promised. Where a Start falls inside them (the first `A_L` render samples of a pass started from a stop or after a count-in), Main was still presenting what preceded the start (the count-in, or the tail of earlier audio), and what was played then is placed before the latch position as the lead of rule 2.2, as ADR 0072 rule 2.6 holds the playhead at the start's position over the same samples. One rule for audio and MIDI, for every way a pass starts (from a stop, while playing, after a count-in, in the pre-count zone).
2. **Where the shift is applied.** Before any lap or punch arithmetic, never after it. For audio, the take's **origin** (the sample placed at the latch position) is `A_L` session samples after the take's first sample; the take writer and the input start mapping are unchanged. The `A_L` samples before the origin are lead material placed before the latch position, through the same `lead` that `take_laps::laps` takes for count-in pickups, and hidden past the clip's start edge (ADR 0052 decision 18.1: a trim reveals them). For MIDI, each event's offset since the latch is reduced by `A_L`; an event that lands before the latch position is a pickup under ADR 0052 decision 6's rules, as a count-in pickup is. At a converted rate the audio is converted to the session rate first (#442) and the origin is `A_L` session samples into the converted take; MIDI offsets are already in session samples. Nothing captured is discarded.
3. **What follows from that one shift.**
   - **Laps.** Laps are cut from the origin, so a lap boundary falls where the wrap was heard, not where it was rendered: material heard at the end of a lap, which is captured during the first `A_L` render samples after the wrap, belongs to the lap it was heard in. A loop shorter than `A_L` follows by the same arithmetic.
   - **Punch.** ADR 0069's intersection with the range `P` is taken on the shifted positions, so the placed edges stay exactly `p0` and `p1` (section 4.6's promise is kept, on new positions). The automatic punch-out's condition, "every armed audio take's writer holds input frames whose placed positions reach `p1`" (ADR 0069 section 5.1), reads placed positions, so it waits `A_L` more input.
   - **The pass's end.** The end of ADR 0069 section 1.5 (the latch-relative position of the record-off's applied frame) is reduced by `A_L` with everything else, because the record-off, too, was pressed at a heard moment.
   - **The count-in and the pre-count zone.** Count-in pickups are latch-relative and are reduced by `A_L` like everything else. With the #801 fix, a pickup played on the heard count-in click of beat `k` lands on beat `k` before the latch (bar 1, or the pre-count zone's negative timeline).
   - **The visible start edge** of a take is the latch position, as today, for every start, a punch in on the fly included. What was played in the `A_L` before the latch's render position was heard is in the hidden lead (question 3 asks whether the edge should move).
4. **A change of `A` during a pass: one constant, and the take is marked.** `A_L` is used for the whole pass. When any block rendered while the pass records reports an `A` different from `A_L`, the audio thread sets the pass's existing approximate mark (`start::Reader::mark_approximate`), and the host shows once per pass: "The plug-in delay changed during this take; the take's timing after the change may be off by up to <ms> ms", where `<ms>` is the largest difference seen. Material after a change of δ is placed δ late when `A` grew and δ early when it shrank; inside ADR 0072's approximate interval after the change the age of the music itself is not a single figure, and the record promises nothing there. **Why not track `A`:** placing each stretch by its own `A` would leave a gap or an overlap of δ at each change in the take's own audio, would need a piece per change, and inside the interval there is no exact value to track (ADR 0072 rule 2.3). A change during a take is rare (a plug-in changing its own latency, a structural edit, Low Latency toggled); one constant is what a musician can reason about: the take is where they played up to the change and off by the change after it, and it says so.
5. **Low Latency (ADR 0015 rule 7).** Low Latency changes `A` like any plan, and placement follows `A_L`: with the mode on before a pass, the shift is the reduced `A` (the fifth row of the reproduction: `A` = 0 and the take on the beat today, and under this rule). Toggled during a pass it is a change under rule 2.4. Rule 7's sentence is replaced (section 4).
6. **Input monitoring through compensated paths: what is placed, and what is not promised.** A track that monitors its input is padded to `A` like every path to Main, so the performer hears themselves `A` after playing (measured: 52,800 against a beat heard at 50,400; plus their own path's latency and the device's when those are real). The rule places the take where they played against the music they heard, so on playback the take sounds `A` earlier against the music than their monitored sound did while recording. Today's placement is the other reference: it reproduces the monitored timing (the take at the render position, where the monitored sound sat). This record chooses the played timing for every take (question 1 asks the maintainer). **Not promised:** that monitoring through a compensated mix is playable (Low Latency removes only eligible audio inserts on live paths, ADR 0015 rule 2; an instrument or an unrelated latent track keeps `A`); that a performer who plays ahead to line up a late monitor gets that alignment; anything about ADR 0015's live cue path, which skips padding and is heard earlier than Main.
7. **Hardware inserts, External Instruments and calibrated loops: no double correction.**
   - The **loopback calibration** corrects the input stamps for the device's round trip; its click is written into the device buffer outside the plan (Context section 3), so `A` is not in it. Calibration answers "when was this input sample at the jack"; this rule answers "what was Main presenting then". Each term is applied once.
   - A **hardware insert's** and an **External Instrument's** measured round trip is plan latency (ADR 0015 section 5, ADR 0020): it delays Main like a plug-in, so it is part of the `A` the performer hears through and belongs in the subtraction. Their returns are processed inside the mix and are not takes; nothing about their own alignment changes.
   - **Audio of a device that transit sequences**, recorded through an ordinary input: a track's external MIDI notes are sent `A` late (Context section 1), so the device sounds with the heard music, and with a calibrated input its audio is captured at the heard moment of its position and placed on it by this rule (today `A` late). An External Instrument's MIDI is not delayed by `A` (ADR 0020), so recording its return through an ordinary armed track, rather than through the External Instrument, lands `A` early under this rule; the External Instrument's own real-time render (ADR 0027) places its returns itself and is unchanged.
8. **Delay compensation off.** ADR 0072 rule 2.16 makes the heard position follow the master chain's latency `M` with compensation off. Placement uses `A_L` = 0 until installment P3, which uses `M` from ADR 0072's H1 report (with no master inserts `M` is 0 and nothing changes). A track's own latent path is heard later than Main by its own latency with compensation off, and no placement can follow every path.
9. **What does not change.** The latch, its output frame, its host time and the input start mapping; the take writer; capture (ADR 0052's one capture model); the recording clock and the live preview (ADR 0062 B9; the preview's growing edge runs `A` ahead of the placed take, limit L6); the device round trip terms; the MIDI ingress lookahead (limit L5); automation writing (ADR 0058 P.8).

### 3. Existing sessions and takes

Alpha, no migrations: takes already recorded stay where they are. A musician sees that takes recorded before the change in a session with plug-in latency sit `A` late against the music (by the `A` the session had when each was recorded, which nothing stored records), and takes recorded after it sit where they were played. Nothing in a saved session or a MIDI journal written before P1 changes meaning: the journal's new field (installment P1) defaults to 0, so a journal recovered after an update is placed as it was recorded (question 4 asks whether a manual "move earlier by the plug-in delay" command is wanted).

### 4. Text of other records (replacement wording; applied when this record is accepted)

- **ADR 0015, Low Latency amendment rule 7**, "Do not restart capture or alter its latch/placement when publishing the plan." becomes: "Do not restart capture or move the latch when publishing the plan. A take is placed by the delay compensation in force at its latch (ADR 0073); a toggle during a pass changes the compensation, and the take is marked approximate (ADR 0073 rule 2.4)."
- **ADR 0069 section 4.6** becomes: "Placement is ADR 0073's: audio pieces are placed from the latch through the take writer's input alignment, less the delay compensation at the latch, and the intersection is taken on those placed positions, so the placed edges are exactly `p0` and `p1`. MIDI events are stamped on the device-frame clock against the latch and placed less the same compensation."
- **ADR 0072 section 3**, the row "Recording: the latch, ...": unchanged (the latch stays a render-position event); add after its reason: "Where a take is placed is ADR 0073's: today's position less the compensation at the latch." The later change "Punch in on the fly at the drawn playhead" points at question 3 of ADR 0073.
- **ADR 0027 decision 1**'s reason for keeping the click out of a real-time render ("it is not delay-compensated") is no longer true after #801; the decision stands on "never part of a bounce". Recorded here because #801's builder found it; the wording belongs to that ADR's owner.

### 5. The click (#801) and the count-in: a landing constraint

The #801 fix and installment P1 land **in one landing chain and one push**, the #801 commits first, so that no state of `main` has one without the other:

- #801 alone: click followers land `A` late (they were right only because the click was early).
- P1 alone: click followers land `A` **early** (they play to a click heard `A` before the music, and the placement now subtracts `A`).
- Both: click followers and music followers land on the beat, and the count-in leads into bar 1 of the heard music.

The dev build for testers is made only from a state with both.

## Tests (device-free; the scripted fake with capture, `PluginTestHooks` for latency; each with a negative control)

| Test | Installment | Pins |
|---|---|---|
| `a_take_played_to_the_heard_beat_lands_on_the_beat`: section 2's rig, `A` = 2,400 on an unarmed track; the take's impulse lands at 48,000 exactly; also at blocks 64 and 1,024, at a 44.1 kHz device under a 48 kHz session (within one device frame), with Monitor Armed on and off. Negative control: `A_L` forced to 0 lands at 50,400 | P1 | rules 2.1, 2.2 |
| `a_session_without_latency_places_every_take_as_before`: `A` = 0; the take file and its placed clip are identical to the base's | P1 | rule 2.1 |
| `click_and_music_followers_land_on_the_beat_with_the_click_fix`: with #801's fix, an impulse on the heard click and one on the heard music both land on the beat; a count-in pickup on the heard click of the count-in's beat 3 lands on that beat before bar 1; the same in the pre-count zone | P1 | rule 2.3, section 5 |
| `a_midi_note_played_to_the_heard_beat_lands_on_the_beat`: scripted clocks, `A` = 2,400; a note arriving when the beat is presented on Main lands 128 frames after the beat (the ingress lookahead, kept as today, L5) instead of 2,528; a note in the lead is a pickup. Negative control: `A_L` = 0 | P1 | rules 2.1, 2.2 |
| `laps_are_cut_where_the_wrap_was_heard`: cycle `[48,000, 96,000)`, `A` = 2,400; impulses played on the heard loop start of laps 1 and 2 land at 48,000 in each lap's piece; material heard in the last 2,400 samples of lap 1 stays in lap 1 | P1 | rule 2.3 |
| `autopunch_edges_stay_exact_and_punch_out_waits_for_the_heard_end`: `p0` 60,000, `p1` 72,000, `A` = 2,400; placed edges exactly `p0` and `p1`; the automatic punch-out is not submitted until placed input reaches `p1` | P1 | rule 2.3, ADR 0069 4.6 and 5.1 |
| `the_lead_before_the_latch_is_kept_and_hidden`: the first `A_L` samples are in the take file, placed before the latch position, hidden, revealed by a start trim | P1 | rule 2.2 |
| `a_journal_without_the_compensation_field_reads_back_as_before` | P1 | section 3 |
| `low_latency_on_before_a_pass_places_by_the_reduced_delay`: the reproduction's rows 5 and 6 under the rule: both on the beat | P1 | rule 2.5 |
| `a_compensation_change_during_a_pass_marks_the_take`: a plug-in raising its latency by 960 mid-pass, and Low Latency toggled mid-pass; the take is approximate and the message names the largest difference; material before the change on the beat, after it 960 late. Negative control: no change, not marked | P2 | rule 2.4 |
| `a_calibrated_loop_is_not_corrected_twice`: a stored loop calibration and `A` = 2,400 with clock stamps (not `INVALID`); the take lands on the beat | P1 | rule 2.7 |
| `with_compensation_off_placement_follows_the_master_chain`: a master insert of latency `M` | P3 | rule 2.8 |

## Installments

Each lands with the full workspace test and the Linux run (placement is shared by every take).

- **P1 (playback, engine), the smallest change that makes the flagship session's takes land right.** The audio thread records `A_L` from the latch block's `engine.latency` and publishes it with the start stage before the take writer can place a frame (the writer already waits for the input start); the engine shifts the audio origin and the MIDI offsets by it (rules 2.1 to 2.3); the MIDI journal header gains `compensation` (`#[serde(default)]`, 0). Lands with #801 (section 5). Evidence: the P1 tests, the negative controls, the reproduction's table rerun under the rule (every row error 0), base-against-head identity for `A` = 0.
- **P2 (playback, ui-studio):** the approximate mark and the message of rule 2.4.
- **P3 (playback), after ADR 0072's H1:** compensation off uses `M` (rule 2.8).
- **Records:** section 4's wording, applied by the records' owner when this record is accepted.

## Known limits

- **L1.** One `A` per pass (rule 2.4): after a change the take is off by the change, and marked.
- **L2.** The rule is as good as the reported latencies: a plug-in that misreports its latency misplaces the take by the error, as it misaligns playback (ADR 0072 L6).
- **L3.** The device's own delays are as the backend reports them, or the loop calibration measures them (ADR 0072 L1 to L3). A take placed without valid clocks (the duplex-ordinal fallback) is already approximate and gets no device term; this record does not change that.
- **L4.** With compensation off, until P3, placement ignores the master chain's latency (rule 2.8).
- **L5.** MIDI keeps today's reference of "the frame the instrument is given": the ingress lookahead (128 frames, 2.7 ms at 48 kHz) stays in placement.
- **L6.** The live preview strip grows at the render position (ADR 0062 B9), `A` ahead of where the take will be placed; when the pass ends the clip appears `A` earlier than the preview's edge was.
- **L7.** Takes recorded before P1 stay `A` late (section 3).

## Alternatives rejected

- **Hold the click wrong** (land neither): click followers keep landing right and music followers `A` late; the count-in keeps leading into the wrong place. Rejected: both errors are audible in the maintainer's session.
- **Move the latch** (latch at the frame presenting `from + A`, input start mapped there): equivalent for a plain take, but the latch also drives the recording clock, the preview, punch state and Start publication (ADR 0062, ADR 0069), each of which would move; the shift at placement touches one place.
- **Track `A` through the pass** (rule 2.4, reasons there).
- **A user trim for recording offset:** a guess presented as a setting (ADR 0072 question 1's reasoning); the compensation is known exactly.

## Questions for the maintainer (each with a recommended default; not settled by this record)

1. **Monitored takes: played timing or monitored timing?** One incumbent keeps a monitored track's recording at its monitored timing by default and recommends switching that off for acoustic instruments and external monitoring. Default: **played timing for every take** (this record's rule), with no per-track option now: transit's monitored delay is the whole `A`, tens of milliseconds in the flagship session, which no performer plays ahead of; a per-track option can be added later without changing the rule for anyone who does not use it.
2. **Low Latency toggled while recording:** keep it allowed, as today, with the take marked (rule 2.4)? Default: **yes.**
3. **Punch in on the fly's visible edge:** stay at the latch position (today; the played material before it is in the hidden lead) or start at the heard position at the press? Default: **stay**, until ADR 0072's later change "punch in on the fly at the drawn playhead" is taken up.
4. **Takes recorded before the change:** offer a command that moves selected takes earlier by the session's current plug-in delay? Default: **no** (alpha, no migrations; the delay at recording time is not stored, so the command would guess).

## Related

- Issue #801 and its fix branch; #788 and ADR 0072; ADR 0015 (section 5, section 6, the Low Latency amendment); ADR 0016 section 3; ADR 0020; ADR 0027; ADR 0039; ADR 0052 decisions 6, 18.1, 18.7; ADR 0058 P.8; ADR 0062 B9; ADR 0069 sections 1.5, 4.6, 5.1.
