<!-- transit-index
title: Takes are placed by a per-take placement reference latched at the pass's start: HEARD (the performer timed an action to what Main presented: today's position less the delay compensation of the block presenting the latch), MONITORED (the performer timed the sound they monitored through transit: today's position, unchanged), SENT (the input answers what transit sent: today's position less the send path's own delay, zero for an External Instrument); the reference is a per-track model field with automatic defaults by what the track is; a take is marked approximate when its timing is not settled; Low Latency is refused while recording; takes already recorded stay where they are
-->
# ADR 0073: Takes are placed by a per-take placement reference

- **Status:** proposed 2026-12-12; **revision 2**, 2026-12-12, after the first judging round (changes listed in "Revision 2" at the end); for judging (issue #801's related defect, milestone v0.8.0 if the maintainer keeps it there). Not built.
- **Date:** 2026-12-12
- **Implementation:** not started. Installments P1 to P5 in the Installments section; section 7 says what v0.8.0 would and would not fix, and judges whether P1 can be built in time.
- **Reopen when:** a performer reports a take placed where they did not play under the reference this record chose for that track's kind; ADR 0072 changes its definition of the heard position, of `A` or of its approximate interval; a backend gains an output-only latency measurement (ADR 0072 rule 2.15); transit gains recording from an internal tap (a bus or a track's output), which needs a tap-specific reference (rule 3.7).

## Context

Facts were read at `main` 9dc69e96 and paths are under `crates/`, unless a branch is named. *Observed* means read in the code or a document, or measured by the run named; *inferred* means reasoned from what was read, not run.

### 1. How a take is placed today (observed)

- **The latch.** A record start publishes `start::Point { host_ns, output_frame, position }` (`playback/src/player/audio/transport.rs:206-209`). `output_frame` presents the record start's **render** position; `host_ns` is that frame's presentation time (`start_basis`, `:12-25`). For a start (`from` given) the latch frame is `next_output + ahead`, the first frame of the next block at equal rates; for a record while playing it is the next consumed frame while the block already rendered keeps playing ("Punching in preserves already-rendered audio", `:229`), so the latch frame can lie inside a block rendered before the record, and at a converted rate inside any block. Loop positions repeat, so a position does not identify a block.
- **Audio input.** The clock worker maps `host_ns` to the input frame captured then (`playback/src/record/start/mapping.rs:83-90`), or falls back to the duplex ordinal and marks the take approximate (`:92-110`). The take writer starts the file at that input frame (`record.rs:784-786`); input before it is not kept (`start::History::push`). The engine places the file's first sample at the plan's `start` (`engine/src/io/recording.rs:802`) and cuts laps from there with zero lead (`take_pieces`, `:1097-1120`, calling `take_laps::laps` with `lead` 0 at `:1101`).
- **MIDI input.** A live event is stamped with the output frame presented at its arrival plus the ingress lookahead (`player/audio.rs:660-668`; `LOOKAHEAD` = 128 frames, `player/native.rs:16`), which is the frame the instrument is given it, and captured there (`:684-697`). The journal turns it into session samples since the latch (`engine/src/midi_journal.rs:402`). The take builder (`engine/src/midi_take.rs:136-158`): a punch keeps offsets ≥ 0; with a count-in of `n` it keeps offsets ≥ `-n` and, without a note-on pickup, hides the events before 0; with no count-in (`Some(0)`) it drops every offset < 0 (`:150-151`).
- **What is sent, and when** (`player/audio/external.rs:118-122`, `Block::host_for`): a bare external MIDI track's notes for render position `R` are stamped `P(R) + A` (`delay_ns`), "so the synth stays with the delayed mix"; an External Instrument's are stamped `P(R)`, "whose return the plan compensates" (ADR 0020 decision 2). A hardware insert's send leaves unaligned (ADR 0015 section 6): what it sends at render `R` is the audio at its slot, whose source position is `R` less the latency of the inserts before it on that strip (`U`).
- **The clocks carry the device's delays, not the mix's.** Output stamps claim a frame's presentation time; input stamps its capture time, corrected by a stored loopback calibration, whose click is written into the device buffer outside the plan (`playback/src/loop_probe.rs:1-12`; `audio-backend/src/time.rs:31-46`). So material captured at host time `t` gets **today's position**: the render position presented at `t`. The mix's compensation `A` (ADR 0072) is subtracted nowhere in placement.
- **Monitoring.** A track that monitors its input is padded to `A` like every path to Main, and a live MIDI note is rendered by its instrument at the frame it is given. So what the performer monitors of themselves at `t` sounds with the accompaniment of the render position presented at `t`: today's position.
- **The click.** Until #801's fix the click is added after the masters without compensation and heard `A` before the music of its beat. The fix (`fix/801-click-delay-compensation`, head 60c47908) delays it by the plan's device latency (`device`: `A` with compensation on, 0 with it off).

### 2. The reproduction (observed: one device-free run)

A throwaway test, written in a scratch checkout of `main` 9dc69e96 and not committed, opens a whole `Player` on the scripted native fake with capture (ASIO duplex, 48 kHz, 256-frame blocks, `Stamp::INVALID`, so the start is placed by the duplex ordinal and the fake's round trip is zero). A dry track plays a unit impulse at 48,000 (panned left); a mono armed track records input 1 (panned right); a fake plug-in reporting 2,400 samples sits on a third track or on the armed track. Pass 1 finds the output frame where Main presents the impulse; pass 2 feeds an input impulse at exactly that frame.

| Latent plug-in | Low Latency | Monitor Armed | Plan `A` | Beat presented at | Take placed at | Error |
|---|---|---|---|---|---|---|
| none (control) | off | off | 0 | 48,000 | 48,000 | **0** |
| unarmed track | off | off | 2,400 | 50,400 | 50,400 | **+2,400** |
| unarmed track | off | on | 2,400 | 50,400 | 50,400 | **+2,400** |
| armed track | off | on | 2,400 | 50,400 | 50,400 | **+2,400** |
| armed track | on (0 ms) | on | 0 (2,400 saved) | 48,000 | 48,000 | **0** |
| unarmed track | on (0 ms) | on | 2,400 | 50,400 | 50,400 | **+2,400** |

With Monitor Armed on and the plug-in on another track, the performer's monitored impulse left Main at 52,800, with the accompaniment of render position 50,400: today's position is where the monitored sound sat. (With the plug-in on the armed track the fake reports latency without delaying, so that row's monitored timing is not representative.) The first judging round confirmed the arithmetic for a performer timing an action to settled Main audio or to the fixed click, and for MIDI: an event placed at 50,528 today (the beat plus `A` plus the lookahead) belongs at 48,128.

### 3. What other records say

- **ADR 0015, Low Latency amendment rule 7:** "Toggling while recording is allowed. ... Do not restart capture or alter its latch/placement when publishing the plan." Rule 2: instruments, MIDI effects and hardware inserts are never bypassed; "Unrelated high-latency playback tracks can still set L" (the sixth row above).
- **ADR 0069 section 4.6:** "Latency placement is today's: audio pieces are placed from the latch through the take writer's input alignment ... so the placed edges are exactly `p0` and `p1`. MIDI events are stamped on the device-frame clock against the latch, as today." Section 5.1's automatic punch-out (at `ae8f8aa3` on the punch branch, `ui-studio/src/host/autopunch.rs:98`) waits for `clock.reach ≥ p1` and for the audio writer's placed reach (`takes_reach`, `:130-136`, true for a MIDI-only pass). Section 6 switches the armed track's monitoring by source position inside `P`.
- **ADR 0052, amendment 2026-11-26, decision 18.6** (accepted; slices 8 to 11 not built): audio captured before the latch lies in the file before the take's origin `L_s`; laps are cut over `F − L_s` with lead 0 and `L_s` is added to every piece's offset; the pass end is `max(0, takes_end − L_s)`; crash recovery forwards `audio_lead` with the plan's takes. That is the mechanism this record needs for an origin inside the file.
- **ADR 0058 P.8** (being rebuilt on `feat/614-latent-automation-1`, installment A1): a written point is stamped at its stage's read position where the move was applied. **ADR 0072 section 4.2** (decided by the maintainer 2026-12-12): the write pass's start is the heard position, and nothing before a lane's first stamped point is overwritten.
- **ADR 0072** (accepted 2026-12-12, `docs/adr-heard-position` head 6a69102c, not built): definitions of `A`, the block key (the output frame presenting a block's first render sample), the heard position, the `A` ring (rule 2.2) and the approximate interval after any change of the latency table (definition 4, rule 2.3).
- **ADR 0027:** a real-time bounce places Main at `s + A` and each return stem at `s + C`; it is not a take and is not changed here.

### 4. What the incumbent workstations document

- **One incumbent's current manual** (read 2026-12-12; mixing chapter, "Keep Monitoring Latency in Recording" track toggles): on by default when a track monitors its input, it "adjusts the timing of the recording to match what is heard through" the program's monitoring; the manual recommends leaving it on "when recording software instruments or effects" and switching it off "when recording acoustic instruments or relying on external monitoring". A separate option drops compensation for input-monitored tracks for the lowest monitoring latency.
- **The other incumbent's archived manual** (its 9.1.6 user manual, chapter 41 section 3, cited by the first judging round): documents recordings landing late when monitoring through delayed plug-in paths, and correct placement with software monitoring off. Whether its current version behaves the same is **not verified**: the current guide pages fetched for this record returned only a table of contents.
- **Not verified for either:** whether a recording on a track that is not monitored through the program subtracts the plug-in delay of other tracks.
- Both documented behaviors distinguish a performance timed against what the program played back to the performer from one timed against the accompaniment: this record's MONITORED and HEARD.

## Decision

### 1. Definitions

1. **`A`, block key, heard position, approximate interval:** ADR 0072's definitions 1 to 7 and rules 2.2 and 2.3. This record adds no other meaning of "heard".
2. **Latch block and `A_L`.** The latch block is the rendered block whose output-frame interval (from its key up to the next block's key) contains the latch's output frame, found in ADR 0072's `A` ring (rule 2.2: keys strictly increasing, discarded blocks removed), never by position. `A_L` is its `A`, in session samples. A latch frame before the oldest retained key uses the oldest entry and marks the take approximate (ADR 0072 rule 2.2's lookup).
3. **Today's position** of captured material: the position the current code gives it (Context section 1): the render position presented at its capture time, or for MIDI at the frame the instrument is given it.
4. **Shift `s`.** What a take subtracts from today's positions, fixed at the pass's latch, per take.

### 2. The three placement references

Each take of a pass has one reference, resolved on the host when the pass is prepared and latched for the pass with its shift:

1. **HEARD:** the performer timed an action to what Main presented (an acoustic or directly monitored source; a controller played without monitoring a latent path through transit). `s = A_L`. Placed material lands at the heard position of its capture time (ADR 0072 definition 7) while `A` is settled at `A_L` (rule 3.4).
2. **MONITORED:** the performer timed the sound they monitored through transit against the accompaniment (a keyboard player on an internal instrument; a guitarist through an amp simulator on the armed track). `s = 0`: today's position is where their monitored sound sat against the accompaniment (Context section 1, measured in section 2), so playback preserves what they heard. `A` already contains the latency of the instrument or insert they monitored through, as compensation the whole mix shares; nothing is added for it, which would count it twice.
3. **SENT:** the input answers what transit sent; it is not a user choice and follows from the route. `s` is the send path's own delay from the render position to the moment of sending, never a blanket `A`:

   | Case | Sent at | Returns at (residual hardware delay `h`) | Today's position | `s` | Placed |
   |---|---|---|---|---|---|
   | External Instrument, its return recorded on an ordinary armed track | `P(R)` | `P(R) + h` | `R + h` | 0 | `R + h`: today's, right to `h` |
   | Hardware insert, its return recorded on an ordinary armed track | `P(R)`, carrying source position `R − U` | `P(R) + h` | `R + h` | `U` | `R − U + h`; today `U` late |
   | A bare external MIDI track's synth, its audio recorded on an ordinary input | `P(R) + A` | `P(R) + A + h` | `R + A + h` | — | not identifiable from the route (the input is ordinary): the track's own reference applies; HEARD places it at `R + h`, right to `h` (what the destination offset is for); MONITORED leaves it `A` late |

   With `A` = 2,400 and `h` = 240, HEARD applied to the first row would place the return at `R − 2,160`: the judging round's case, and the reason SENT exists. A take is SENT when its armed track's input path is the return path of a hardware insert or an External Instrument in the session (by path name, the per-machine I/O map); when both name it, the External Instrument wins (its MIDI is the performance being recorded).

### 3. Rules

1. **The per-track field and its defaults.** `Mixer.placement: Placement` in `crates/model/src/mixer.rs`, `enum Placement { Auto, Heard, Monitored }`, `#[serde(default, skip_serializing_if = "Placement::is_auto")]` (absent in every existing file, which is `Auto`). It is a document field with undo, like the track's other mixer settings; it does not touch ADR 0011's runtime arm and monitor state. At the pass's preparation the host resolves each take: SENT when the route says so (section 2.3), whatever the field; otherwise `Heard` and `Monitored` as set; `Auto` resolves to:
   - **MONITORED** for an instrument track (its live MIDI is heard through its instrument), and for an audio track that monitors its input through transit (Monitor Armed on, or its input monitor on) while its own path to Main holds a running reported latency (a non-bypassed insert with latency above 0) at the pass's preparation;
   - **HEARD** otherwise: an audio track not monitored through transit, or monitored with no latency on its own path; a MIDI track with an external destination (the performer hears the external device, whose live input is echoed without `A`).
   The control's place in the interface is a later installment (P4); until then every track is `Auto`.
2. **Audio: one origin inside the file.** The take's origin (the sample placed at the latch position) is `s` session samples after its first sample, using ADR 0052 decision 18.6's mechanism with `audio_lead = L_s + s` (`L_s` is ADR 0052's count-in audio, 0 until its slices are built): laps are cut over `F − L_s − s` with lead 0 and `L_s + s` is added to every piece's offset, so a lap boundary falls where the wrap was heard; the pass end is `max(0, takes_end − L_s − s)`. The `s` samples before the origin stay in the file, hidden before the clip's start edge and revealed by a start trim (ADR 0052 decision 18.1). Nothing captured is discarded. **A take no longer than `s`** holds only what was played before the latch was heard; it is placed at `start − s` with its full length, visible, rather than dropped. At a converted rate the take is converted to the session rate first (#442) and `s` is counted there.
3. **MIDI: shifted bounds, hidden lead, visible pickups.** Each event's offset `o` (session samples since the latch) is placed at `o − s`. The take builder classifies by `o`, unshifted: a note-on with `o < 0` was played during the count-in and is a pickup as today; an event with `0 ≤ o < s` was played after the latch but before the latch was heard and is **lead**: it is kept, placed at `o − s < 0`, and hidden before the clip's start edge, unless the take has a pickup, in which case the clip opens at the count-in start as today and the lead is visible after the pickups. The retention bounds are on `o`, unshifted: with a count-in of `n`, events with `o ≥ −n` are kept; with no count-in (`Some(0)`), events with `o ≥ 0` are kept, so `midi_take.rs:150-151` loses nothing played after the latch; a punch keeps `o ≥ 0` and then cuts by its range on the placed positions. Example: with `s` = 2,400, a note at `o` = 1,400 is placed at −1,000, hidden, not dropped.
4. **When timing is not settled, the take is marked approximate.** A constant `A` does not prove the age of Main's audio (ADR 0072 rule 2.3). A HEARD take is marked approximate (`start::Reader::mark_approximate`, shown as today's approximate takes are) when any block presenting its pass, from the latch to the pass's end, lies in an approximate interval of ADR 0072 rule 2.3, or presents a frame whose `A` differs from `A_L`. Until ADR 0072's installment H1 builds that interval, P1 uses a **conservative equivalent** from signals the mix reports today: the take is marked when, between the last mix reset before the latch (Stop, the transport's end, a count-in's entry: `MixEngine::reset`) and the pass's end, any of these occurs: a block's `A` differs from `A_L`; a structural plan is adopted (`PreparedPlan::is_structural`); a plug-in's raw latency revision advances (`observe_raw`); the block's input alignment state (`duplex`, `aligned`) changes; a pooled strip misses a block. It marks more takes than H1 will (a punch in long after a latency change, for example). P1 must show by test that a mix reset leaves every tap at its target over empty lines, which is what makes the reset a valid start for the span; if it does not, the span starts at the transport's last start from a stop instead, and the test says which. The host shows once per pass: "The audio timing was not settled during this take; its placement may be off by up to <ms> ms", where `<ms>` is the largest difference of `A` seen, or "an unknown amount" when the cause is not a change of `A`. After a settled change of δ, material lands δ late when `A` grew and δ early when it shrank. MONITORED and SENT takes are not marked by this rule (their placement does not read `A`).
5. **Low Latency is refused while recording.** `options.low_latency` (toggle and limit) is refused while a pass is engaged (`record_engaged`, ADR 0062): "Low Latency can't change during a take." Spontaneous latency changes (a plug-in's own report, a structural edit) still happen and are marked by rule 3.4. With the mode on before a pass, `A_L` is the reduced total (the fifth row of the reproduction).
6. **Punch.** ADR 0069's intersection with `P` is taken on the placed positions, so the placed edges are exactly `p0` and `p1` for every reference. The automatic punch-out (ADR 0069 section 5.1) requires both the pass clock's reach less the pass's largest HEARD shift, and every audio take's placed reach (`placed_reach` less its own `s`), to reach `p1`; a MIDI-only pass waits on the shifted clock, so it never ends `s` before the heard punch end. **Punch in on the fly** (no range): the visible start edge of a HEARD take is the heard position at the press. P1 places it at the earliest captured material, the heard position at the latch's host time (`start − s`), which follows the press by the command's admission delay (one or two callbacks); reaching the press itself needs input kept from before the latch (ADR 0052's capture, P5). MONITORED and SENT takes keep the latch position. **Monitoring inside `P`** (ADR 0069 section 6) still switches by source position: for a HEARD take the performer stops hearing their input `s` before the placed material reaches `p1`, and heard it for `s` before `p0` while playing material placed outside `P` (L7; ADR 0069's monitoring rule is not changed here).
7. **What is not a take.** A real-time bounce (ADR 0027) aligns Main by `A` and returns by `C` itself and is unchanged. Takes are captured from device input channels; a future recording from an internal tap (a bus or a track output) has its own delay to the tap and needs a tap-specific reference, not one of these three.
8. **Delay compensation off.** `A_L` is the mix's reported total, 0 with compensation off, which is also the delay #801's click applies (`device`), so the click and HEARD placement agree in every landing. ADR 0072 rule 2.16 follows the master chain's latency `M` with compensation off; if placement moves to `M` (P5), the click's delay moves to `M` in the same landing, or click followers land `M` early.
9. **Automation recorded with a take.** P.8 stamps a move where it acted: on the armed track's stages, a move that acted on its monitored input at render `R` is stamped `R` (with zero latency before the stage), while a HEARD take places that input at `R − s`. So the points a write pass stamps **on the stages of a track whose HEARD take monitored its input during the pass** are placed less the same `s` when the pass ends, and ADR 0072 section 4.2's rule then applies to the shifted points (nothing before the lane's first stamped point is overwritten). Points on every other lane, and on a track that played its clips rather than its input, are not moved. This needs A1's engine stamps; on `main` the write pass stamps the published render position (P.8 "Today"), already not tied to the take, and P1 changes nothing there (P3).
10. **Crash recovery and publication order.** `Recording.takes[i]` gains `placement: Option<ResolvedPlacement>` (`{ reference: Heard | Monitored | Sent, shift: Option<Samples> }`, `#[serde(default)]`). The host writes the reference into the recovery plan at preparation with `shift: None`; the audio thread publishes `A_L` with the start stage once the block containing the latch frame has rendered (the stage's `compensation`, set once); the host then writes each take's `shift` into the recovery plan and, for MIDI, the journal header's per-track shift (`#[serde(default)]`), before anything is placed. Normal completion and recovery read the same fields. A plan with no `placement` (written before P1) recovers as today. A recovered HEARD take whose `shift` is `None` (a crash between the latch and that write, about one host step) is placed with shift 0 and marked approximate, with the message "This take's timing was recovered without its plug-in delay." The kept-pass path (`kept_pass_place.rs`) reads the same fields.
11. **What does not change.** The latch, its output frame and host time; the input start mapping and the take writer; capture; the recording clock and the live preview (ADR 0062 B9; for a HEARD take the preview's growing edge runs `s` ahead of the placed take, L6); the device round trip terms; the MIDI ingress lookahead (L5); the External Instrument real-time render.

### 4. Existing sessions and takes

Alpha, no migrations: takes already recorded stay where they are, and every track loads as `Auto`. A musician sees that takes recorded before the change on audio tracks in a session with plug-in latency sit `A` late against the music (by the `A` the session had then, which nothing stored records), and takes recorded after it sit where they were played. No command moves old takes by the current delay (section 8). The release notes say this.

### 5. Text of other records (replacement wording; applied when this record is accepted)

- **ADR 0015, Low Latency amendment rule 7:** "Toggling while recording is allowed." becomes "Toggling while recording is refused (ADR 0073 rule 3.5)."; "Do not restart capture or alter its latch/placement when publishing the plan." becomes "Do not restart capture or move the latch when publishing the plan; placement follows ADR 0073."
- **ADR 0069 section 4.6** becomes: "Placement is ADR 0073's: each take is placed by its placement reference from the latch through the take writer's input alignment, and the intersection is taken on the placed positions, so the placed edges are exactly `p0` and `p1`. MIDI events are stamped on the device-frame clock against the latch and placed by the same reference." Section 5.1's condition reads "the pass clock's reach and every audio take's placed reach, each less its placement shift, reach `p1`".
- **ADR 0072 section 3**, row "Recording: ...": add "Where a take is placed is ADR 0073's." Its later change "Punch in on the fly at the drawn playhead" is ADR 0073 rule 3.6.
- **ADR 0027 decision 1**'s reason for keeping the click out of a real-time render ("it is not delay-compensated") is no longer true after #801; the decision stands on "never part of a bounce" (for that record's owner).

### 6. The click (#801): the landing constraint

With the fix, click and music are heard together. Takes on HEARD tracks are then right only with P1; MONITORED and SENT takes do not read the click's timing and are right or wrong as today with or without it. So:

- **#801 with P1** (one landing chain, one push, #801's commits first): every reference is right for click followers and music followers.
- **#801 without P1:** HEARD-type takes played to the click move from right to `A` late; HEARD-type takes played to the music stay `A` late, as today; MONITORED and SENT takes are unchanged.
- **P1 without #801:** HEARD-type takes played to the click land `A` early. Never landed alone.

Which of the first two ships in v0.8.0 is question 1.

### 7. What v0.8.0 would and would not fix

**P1, the smallest first installment** (playback, engine, model, ui-studio host): HEARD for audio takes and for MIDI takes on external-destination tracks; MONITORED and SENT resolved and left at today's position; the field with `Auto` only; the conservative marking; Low Latency refused; the recovery fields; the automatic punch-out condition (in the same landing as ADR 0069's U1/U2 if those land first). Its parts: (a) ADR 0072 rule 2.2's `A` ring (built ahead of H1, which then reuses it) and `A_L` published with the start stage; (b) the model field and the host's resolution (needing a Player query for "running latency on this track's own path", from the Low Latency selection's path sums, ADR 0015 rule 2); (c) ADR 0052 decision 18.6's origin arithmetic in `take_pieces`, `pass_end` and recovery, with `L_s` = 0; (d) the MIDI bounds of rule 3.3; (e) the recovery fields and order of rule 3.10; (f) the marking of rule 3.4; (g) the refusal of rule 3.5.

**With P1, v0.8.0 would fix:** audio takes on tracks not monitoring a latent path of their own (a vocal or a guitar recorded against the flagship session's latent instrument) land where they were played against the music and the click; sequenced external synths recorded on HEARD tracks land on their notes; nothing played after the latch is lost.

**It would not fix, with or without P1:** the per-track control in the interface (P4: `Auto` decides); MONITORED takes keep today's placement, which is right for them but not a user's choice; marking is the conservative signal set, not ADR 0072's interval (H1); punch in on the fly starts at the latch's heard position, not the press (P5); a hardware insert's return recorded on a track stays `U` late (P2); compensation off ignores `M` (P5); automation written with a monitored HEARD take replays `s` late against it (P3, after A1).

**Buildability judgment: P1 is not buildable and reviewable inside five days** alongside the punch installments U1/U2 and the tempo fix T2, which touch the same code (`engine/src/io/recording.rs`, `midi_take.rs`, the host's recording and autopunch modules, the start stage and `render_next`). Each part is small, but (c) is the unbuilt half of ADR 0052's amendment, (e) and (f) are new paths in crash recovery and on the audio thread, (b) needs a new Player query, and every part needs a judged test with a negative control. A misplaced or lost recording is worse than a documented offset. The options for v0.8.0 are question 1.

### 8. Decided (under the maintainer's delegation, 2026-12-12; the coordinator and the first judging round agree)

1. **References:** HEARD and MONITORED are both offered per track, with the automatic defaults of rule 3.1; SENT follows from the route. The interface control is a later installment; the model field and defaults are specified now.
2. **Low Latency** is refused while recording (rule 3.5).
3. **Punch in on the fly:** the visible start edge is the heard position at the press (rule 3.6, reached in P5; P1 comes within the command's delay).
4. **No command** shifts older takes by the current delay.

## Tests (device-free: the scripted fake with capture, `PluginTestHooks` for latency, scripted clocks; each with a negative control)

| Test | Installment | Pins |
|---|---|---|
| `a_heard_take_played_to_the_presented_beat_lands_on_it`: section 2's rig, `A` = 2,400 on an unarmed track, Monitor Armed off; the take's impulse at 48,000 exactly; blocks 64, 256 and 1,024; a 44.1 kHz device under a 48 kHz session within one device frame. Negative control: `s` forced to 0 places it at 50,400 | P1 | rules 2.1, 3.2 |
| `a_punch_latched_inside_a_pending_block_takes_that_blocks_compensation`: `A` changes from 960 to 2,400 at a block boundary while playing; a record while playing whose latch frame lies inside the block rendered before the change; at equal and converted rates; inside a loop whose position repeats. Negative control: lookup by position | P1 | definition 1.2 |
| `monitored_and_sent_takes_are_placed_as_before`: an instrument track's MIDI take; an audio track monitoring through a latent insert; an External Instrument's return recorded on an armed audio track (`A` = 2,400, scripted `h` = 240: placed at `R + 240`); each identical in placement to the base. Negative control: HEARD forced places the return at `R − 2,160` | P1 | sections 2.2, 2.3, rule 3.1 |
| `auto_resolves_by_what_the_track_is`: each case of rule 3.1, and SENT over an explicit `Heard`; a session without the field loads as `Auto` and saves without it | P1 | rule 3.1 |
| `the_lead_is_kept_hidden_and_a_short_take_is_placed`: the first `s` samples in the file before the origin, hidden and revealed by a trim; laps cut where the wrap was heard (cycle `[48,000, 96,000)`: impulses on the heard loop start of laps 1 and 2 at 48,000 in each piece); a take of 1,000 samples with `s` = 2,400 placed at `start − 2,400`, visible | P1 | rule 3.2 |
| `no_midi_event_is_lost_to_the_shift`: an external-destination MIDI track, `s` = 2,400: a note at `o` = 1,400 placed at −1,000 and hidden with no count-in; with a pickup during a one-bar count-in, the clip opens at the count-in start and the lead is visible; a punch keeps every `o ≥ 0` inside its range. Negative control: the builder's bounds on `o − s` drop the note | P1 | rule 3.3 |
| `a_midi_note_played_to_the_presented_beat_lands_on_it`: placed at the beat plus the 128-frame lookahead (48,128), not 50,528 | P1 | rules 2.1, 3.3, L5 |
| `the_autopunch_end_waits_for_the_heard_punch_end`: MIDI-only, audio-only and mixed passes, `p1` 72,000, `s` = 2,400; the record-off is not submitted before both shifted reaches pass `p1`; placed edges exactly `p0`, `p1`. Negative control: the unshifted clock ends the MIDI-only pass 2,400 early | P1 (with U1/U2) | rule 3.6 |
| `an_unsettled_take_is_marked`: one case per signal of rule 3.4 during the pass, and a latency change before the latch with no reset since; the message's figure; the reset-start check of rule 3.4. Negative control: a steady session marks nothing | P1 | rule 3.4 |
| `low_latency_is_refused_while_recording` | P1 | rule 3.5 |
| `a_heard_take_recovers_as_it_completes`: a crash after the shift was written recovers the same pieces as completion, audio-only and MIDI; a crash before it recovers with shift 0, approximate, and the message; a plan written before P1 recovers as today | P1 | rule 3.10 |
| `click_and_music_followers_land_on_the_beat`: with #801, impulses on the heard click and on the heard music land on the beat; a count-in pickup on the heard click of beat 3 lands on beat 3 before bar 1 | P1 with #801 | section 6 |
| `a_calibrated_loop_is_not_corrected_twice`: a stored calibration with clock stamps, `A` = 2,400: on the beat | P1 | Context section 1 |
| `a_hardware_insert_return_is_placed_at_its_source_position`: `U` = 960 before the insert | P2 | section 2.3 |
| `automation_written_with_a_monitored_heard_take_moves_with_it` | P3 (after A1) | rule 3.9 |
| `the_placement_control_sets_the_field` | P4 | rule 3.1 |
| `punch_on_the_fly_starts_at_the_press`; `with_compensation_off_click_and_placement_follow_m` | P5 | rules 3.6, 3.8 |

## Installments

Each lands with the full workspace test and the Linux run (placement is shared by every take).

- **P1:** section 7's parts (a) to (g) and the P1 tests; with #801 in one landing chain, or as question 1 decides.
- **P2:** SENT for hardware insert returns (`s = U`, from the plan's slot latency sums).
- **P3 (after ADR 0058's A1):** automation with a monitored HEARD take (rule 3.9).
- **P4 (ui-studio):** the per-track control, its help entry, and its default shown as "Auto (Heard)" or "Auto (Monitored)".
- **P5:** punch in on the fly at the press (input kept from before the latch, ADR 0052's capture); compensation off by `M` together with the click (rule 3.8); rule 3.4 moves to ADR 0072's interval once H1 has landed.

## Known limits

- **L1.** One shift per take: after a settled change of `A` during a pass the take is off by the change, and marked (rule 3.4).
- **L2.** Placement is as good as the reported latencies (ADR 0072 L6) and the device's reported or calibrated delays (ADR 0072 L1 to L3). A take placed without valid clocks is approximate already and gets no device term.
- **L3.** `Auto` decides by what the track is; a performer who times differently from their track's default needs the field (P4).
- **L4.** P1's marking cannot see a delay a plug-in does not report, or a change it has no signal for; ADR 0072's interval (H1) has the same limit for unreported delay.
- **L5.** MIDI keeps "the frame the instrument is given": the 128-frame lookahead stays in placement.
- **L6.** The live preview grows at the render position (ADR 0062 B9); a HEARD take appears `s` earlier than the preview's edge when the pass ends.
- **L7.** ADR 0069's punch monitoring switches by source position, `s` away from a HEARD take's placed edges.
- **L8.** A hardware insert's return recorded on a track is `U` late until P2; a sequenced external synth recorded on a MONITORED track stays `A` late (section 2.3).
- **L9.** Takes recorded before P1 stay where they are (section 4).

## Alternatives rejected

- **One universal reference** (revision 1: HEARD for every take): moves monitored performances `A` early and External Instrument returns `A` early (section 2).
- **Move the latch:** the latch drives the recording clock, the preview, the punch state and Start publication (ADR 0062, ADR 0069); the shift at placement touches placement only.
- **Track `A` through a pass:** a gap or overlap of δ at each change in the take's own audio, a piece per change, and no exact value inside ADR 0072's interval to track.
- **A user recording offset:** a guess presented as a setting; the compensation is known exactly.

## Question for the maintainer (with a recommended default; not settled by this record)

1. **v0.8.0, given section 7's judgment:** (a) land #801 and P1 together after v0.8.0, with v0.8.0 keeping today's click (heard `A` before the music) and a known issue; (b) land #801 alone in v0.8.0, with the known issue "takes recorded on audio tracks in a session with plug-in delay land late by that delay until a later update", and P1 after; (c) attempt P1 for v0.8.0 and move the feature cut. Recommended: **(b)**. In the flagship session the click today is about 76 ms ahead of the music it counts, which no one can play to, so click followers barely exist there and (b) regresses almost no one; (b) fixes what every musician hears; it puts no recording at risk; the offset it leaves is the one every music follower already has, documented with its size. (a) keeps an unusable click for the release. (c) puts unjudged placement code into a release whose recordings cannot be replaced. This reverses revision 1's "land together" for v0.8.0 only, and says so.

## Related

- Issue #801 and its fix branch; #788 and ADR 0072; #745 and ADR 0069; #441 and ADR 0052's amendment 2026-11-26; #614 and ADR 0058 P.8; ADR 0011; ADR 0015 (section 5, section 6, the Low Latency amendment); ADR 0016 section 3; ADR 0020; ADR 0027; ADR 0062 B9.

## Revision 2 (2026-12-12), after the first judging round

1. **External Instrument returns** (critical 1): SENT, with the send paths derived from `external.rs:118-122` (section 2.3's table); today's placement is right for them and is kept; a hardware insert's return is `U` late today (P2).
2. **Monitored performance** (critical 2): MONITORED keeps today's position, which is where the monitored sound sat (measured); nothing is added for the instrument's or insert's own latency, which `A` already holds. Per-track field with defaults (rule 3.1).
3. **The latch block** (critical 3): found by output-frame interval in ADR 0072's `A` ring, never by position (definition 1.2).
4. **The audio lead** (critical 4): revision 1 relied on a mechanism not built on the base; P1 builds ADR 0052 decision 18.6's origin arithmetic (rule 3.2) and carries it through the pass end, short takes and recovery.
5. **MIDI lead** (critical 5): bounds and classification on the unshifted offset, lead hidden, pickups visible; `midi_take.rs:150-151` loses nothing (rule 3.3).
6. **Automatic punch-out** (critical 6): the shifted clock and the shifted audio reach, MIDI-only included (rule 3.6).
7. **Approximate timing** (critical 7): marking lands with P1, from ADR 0072's interval or a conservative signal set until H1 (rule 3.4).
8. **Recovery** (critical 8): per-take reference and shift persisted in the recovery plan and the journal, with a publication order and legacy defaults (rule 3.10).
9. **Compensation off** (critical 9): placement and the click use the same quantity in every landing (rule 3.8).
10. **Automation** (critical 10): points stamped on the stages of a track whose HEARD take monitored its input move with the take (rule 3.9, P3).
11. **Notes:** the punch monitoring mismatch stated (L7); bounces and internal taps excluded (rule 3.7); incumbents restated as the judging round cited them (Context section 4); the release notes carry section 4; the maintainer's four answers recorded (section 8); scope and buildability stated (section 7).
