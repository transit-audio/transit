<!-- transit-index
title: Takes are placed by a per-take placement reference latched at the pass's start: HEARD (the performer timed an action to what Main presented: today's position less the heard delay of ADR 0072 at the latch), MONITORED (the performer timed the sound they monitored through transit: today's position), SENT (the input answers what transit sent: today's position less the delay the code applies on that send path); HEARD and MONITORED are a per-track setting the musician sees and can change before recording; every take with a nonzero shift gets input-following punch monitoring and moves the automation that acted on its input; a take is marked approximate with ADR 0072's accumulated bound; a punch in on the fly keeps what was played from the press; Low Latency is refused while recording; built in five preparatory steps that change no placement, then activated in one push with the #801 click fix
-->
# ADR 0073: Takes are placed by a per-take placement reference

- **Status:** proposed 2026-12-12; revisions 2 and 3, 2026-12-12, after the first and second judging rounds; **revision 4**, 2026-12-12, after the third (changes listed in "Revision 4" at the end); for judging (issue #801's related defect, milestone v0.8.0: the maintainer moved the release so that takes land right in it). Not built.
- **Date:** 2026-12-12
- **Implementation:** not started. Steps S1 to S5 prepare and change no placement; S6 activates, in one push with the #801 click fix (section 7).
- **Reopen when:** a performer reports a take placed where they did not play under the reference their track showed; ADR 0072 changes its definition of the heard position, of `A(f)` or of its approximate interval; a send path's applied delay changes (section 2.3's table is then rederived); a backend gains an output-only latency measurement (ADR 0072 rule 2.15); transit gains recording from an internal tap, which needs its own reference (rule 3.8).

## Context

Facts were read at `main` 9dc69e96 and paths are under `crates/`, unless a branch is named. *Observed* means read in the code or a document, or measured by the run named; *inferred* means reasoned from what was read, not run.

### 1. How a take is placed today (observed)

- **The latch.** A record start publishes `start::Point { host_ns, output_frame, position }` (`playback/src/player/audio/transport.rs:206-209`). `output_frame` presents the record start's **render** position; `host_ns` is that frame's presentation time (`start_basis`, `:12-25`). For a record while playing the latch is the next consumed frame while the block already rendered keeps playing ("Punching in preserves already-rendered audio", `:229`), so the latch frame can lie inside a block rendered before the record, and at a converted rate inside any block. Loop positions repeat.
- **Audio input.** The clock worker maps `host_ns` to the input frame captured then (`playback/src/record/start/mapping.rs:83-90`), or falls back to the duplex ordinal and marks the take approximate (`:92-110`). The writer keeps a bounded history from the recorder's arm (`record/start.rs:425-445`, `History`) and, once the start is known, drains it from the start frame (`:497-512`): input before the start frame is discarded, and a start before the first frame retained after arm fails (`OUTSIDE_HISTORY`, `:514`) or, within one input block, moves to that frame and marks the take approximate (#587, `:494-506`). The engine places the file's first sample at the plan's `start` (`engine/src/io/recording.rs:802`), cuts laps with zero lead (`take_pieces`, `:1097-1120`; `take_laps::laps` at `:1101`), and cuts every piece at bar 1 (`from_bar_one`, `:1066-1080`, which drops a piece wholly before 0). An audio clip's start trim stops at 0 (`edit.rs:543-549`).
- **MIDI input.** A live event is stamped with the output frame presented at its arrival plus the ingress lookahead (`player/audio.rs:660-668`; `LOOKAHEAD` = 128 frames, `player/native.rs:16`) and captured only "while the transport records, and during a record count-in" (`:677-689`): nothing between a Record press while playing and its latch. The journal turns it into session samples since the latch (`engine/src/midi_journal.rs:402`). The take builder (`engine/src/midi_take.rs:136-158`) drops every offset < 0 with no count-in (`:150-151`).
- **What each send path delays, as executed.** An external MIDI destination's events come from `external_midi_events` (`mix/src/external_midi.rs:53-65`), which reads the track's clips directly (`sorted_clip_events`) and runs no MIDI effect; they are stamped `P(R) + A` for a bare external MIDI track and `P(R)` for an External Instrument (`player/audio/external.rs:118-122`, `Block::host_for`). A hardware insert's send leaves unaligned (ADR 0015 section 6) carrying the audio at its slot, whose age is the strip's input arrival (`routing.rs:34-41`, `pdc_visit`'s `arrive`: an aux's is its bus's), its head latency (`strip.rs:643-646`: a frozen chain, an instrument, an External Instrument), the MIDI chain's latency when the strip holds an instrument fed by it (`strip.rs:653-655`, `midi_latency`, added beside `head_latency` in `key.rs:407`), and the slots before it.
- **The clocks carry the device's delays, not the mix's.** Output stamps claim a frame's presentation time; input stamps its capture time, corrected by a stored loopback calibration written outside the plan (`playback/src/loop_probe.rs:1-12`). So material captured at host time `t` gets **today's position**: the render position presented at `t`.
- **Monitoring.** A track monitoring its input is padded to `A` like every path to Main, and a live MIDI note is rendered by its instrument at the frame it is given: what the performer monitors of themselves at `t` sounds with the accompaniment of today's position.
- **The click.** Until #801's fix the click is heard `A` before the music of its beat. The fix (`fix/801-click-delay-compensation`, head 60c47908) writes each blip at its render frame plus the plan's device latency `device`: `A` with compensation on, 0 with it off although the master inserts still delay Main by `M`.

### 2. The reproduction (observed: one device-free run)

A throwaway test, written in a scratch checkout of `main` 9dc69e96 and not committed, opens a whole `Player` on the scripted native fake with capture (ASIO duplex, 48 kHz, 256-frame blocks, `Stamp::INVALID`, round trip zero). A dry track plays a unit impulse at 48,000; a mono armed track records input 1; a fake plug-in reporting 2,400 samples sits on a third track or on the armed track. Pass 1 finds the output frame where Main presents the impulse; pass 2 feeds an input impulse at exactly that frame.

| Latent plug-in | Low Latency | Monitor Armed | Plan `A` | Beat presented at | Take placed at | Error |
|---|---|---|---|---|---|---|
| none (control) | off | off | 0 | 48,000 | 48,000 | **0** |
| unarmed track | off | off | 2,400 | 50,400 | 50,400 | **+2,400** |
| unarmed track | off | on | 2,400 | 50,400 | 50,400 | **+2,400** |
| armed track | off | on | 2,400 | 50,400 | 50,400 | **+2,400** |
| armed track | on (0 ms) | on | 0 (2,400 saved) | 48,000 | 48,000 | **0** |
| unarmed track | on (0 ms) | on | 2,400 | 50,400 | 50,400 | **+2,400** |

With the plug-in on another track and Monitor Armed on, the performer's monitored impulse left Main at 52,800, with the accompaniment of render position 50,400: today's position is where the monitored sound sat. The first judging round confirmed the arithmetic for audio and for MIDI (50,528 today, 48,128 heard).

### 3. What other records say

- **ADR 0072** (accepted; H1 in progress on `feat/788-h1-heard-record`): the block key; `A(f)` (definition 5: `A`, or `M` with compensation off); the `A` ring (rule 2.2); the approximate interval and its error, "for overlapping changes, by at most the sum of `S` over every table reported since the record was last exact", unbounded after a strip's gap (rule 2.3, L4); section 4.2 (decided): the write pass's start is the heard position with the render ordinal of the heard sample; reports compare by ordinal; nothing before a lane's first stamped point is overwritten; the floor and the drawn playhead switch together in H2.
- **ADR 0058 P.4 and P.8** (accepted; A1 on `feat/614-latent-automation-1`): every rendered sample has a render ordinal `k`; a written point is stamped at a real engine report, the read position of its stage where the move was applied.
- **ADR 0015, Low Latency rule 7:** toggling while recording is allowed; placement is not altered.
- **ADR 0069** (accepted; U1 and U2 on `feat/745-punch-1`, `feat/745-punch-2` head b38b4e2e): 4.6 places "from the latch through the take writer's input alignment"; 5.1's automatic punch-out; 6.1 switches the armed track between input and clips by source position in `P`, with the maintainer's count-in decision; 6.2's in-block 5 ms crossfade.
- **ADR 0052, amendment 2026-11-26** (accepted, slices 8 to 11 not built; slices 8 and 11 being built on `feat/052-s8-takes-before-the-session-start`): 18.6's origin `L_s` inside the file; slice 8, audio start trims into the zone; slice 10, the recorder's lead before the latch; slice 11, takes before bar 1 as clips in the zone. Its order: "8 before 9, 10 and 11; then 9, 10, 11".
- **ADR 0027:** a real-time bounce aligns Main and returns itself; not a take.

### 4. What the incumbent workstations document

- **One incumbent's current manual** (read 2026-12-12; mixing chapter, "Keep Monitoring Latency in Recording" track toggles): a per-track toggle, on by default when the track monitors its input, reached by its toggles or by right-clicking the track's monitor buttons; it "adjusts the timing of the recording to match what is heard through" the program's monitoring; leave it on "when recording software instruments or effects", switch it off "when recording acoustic instruments or relying on external monitoring". transit's MONITORED is that toggle on, HEARD off.
- **The other incumbent's archived manual** (9.1.6, chapter 41 section 3, cited by the first judging round): recordings land late when monitoring through delayed plug-in paths, correctly with software monitoring off. Current behavior **not verified**.
- **Not verified for either:** placement of an unmonitored recording against other tracks' plug-in delay; placement of sequenced hardware's return; automation written during a take; what is kept between a punch press and its start.

## Decision

### 1. Definitions

1. **Block key, `A(f)`, heard position, approximate interval, render ordinal:** ADR 0072's definitions 3 to 7 and rules 2.2 and 2.3; ADR 0058 P.4's ordinal `k`. No other meaning of "heard".
2. **Heard delay `D(f)`:** ADR 0072's `A(f)`: `A` with compensation on, `M` with it off. The one quantity HEARD subtracts and the click is delayed by (rule 3.9).
3. **Latch entry and `D_L`.** The ring entry whose output-frame interval (its key up to the next entry's key) contains the latch's output frame, never found by position. `D_L` is its `D`, in session samples. A latch frame before the oldest retained key uses the oldest entry and the take is approximate.
4. **Today's position:** the position the current code gives captured material (Context section 1).
5. **Shift `s`:** what a take subtracts from today's positions, fixed at the latch, per take. **A shifted take** is any take with `s` ≠ 0, whatever its reference.
6. **Press:** the host time `t_p` at which the interface step handling Record (or a mapped controller's arrival time, `host_arrival_ns`) admits a punch in on the fly.

### 2. The three placement references

Each take of a pass has one reference, resolved on the host when the pass is prepared and latched with its shift.

1. **HEARD:** the performer timed an action to what Main presented: an acoustic or directly monitored source, or a device heard from its own speaker. `s = D_L`.
2. **MONITORED:** the performer timed the sound they monitored through transit against the accompaniment. `s = 0`: today's position is where the monitored sound sat (measured), so playback preserves what they heard. `A` already holds the latency of what they monitored through; nothing is added for it.
3. **SENT:** the input answers what transit sent; it follows from the route (the armed track's input path is the return path of a hardware insert or an External Instrument in the session, by path name; the External Instrument wins when both name it). **`s` is the delay the code applies on that send path, as executed, never a provisioned or reported figure for a stage the path does not run:**

   | Send path | Delay applied between source position and send, as executed | `s` |
   |---|---|---|
   | External Instrument's MIDI | none: `external_midi_events` reads clips directly, no MIDI effect runs (`mix/src/external_midi.rs:53-65`); stamped `P(R)` (`player/audio/external.rs:118-122`) | **0** (today's placement stands) |
   | Hardware insert at slot `k` of strip `X` | `arrive(X)` (`routing.rs:34-41`; an aux's bus arrival, so upstream track and bus latency) + `head_latency(X)` (`strip.rs:643-646`) + `midi_latency(X)` (`strip.rs:653-655`, as `key.rs:407` adds it) + the latency of `X`'s active slots before `k`, each with any keyed pre-slot delay (ADR 0015 section 4), as the block's strip sums count them | that sum |
   | Bare external MIDI track's notes | `A` (`external.rs:118-122`, `delay_ns`) | not SENT: no route links the destination to an input; the recording track's setting applies (HEARD lands it right; guidance in rule 3.2) |

   A return lands at the source position its send carried plus the residual hardware delay `h`. Examples (`A` = 2,400, `h` = 240, sent at render `R`): an External Instrument's return lands at `R + 240`, today's placement (HEARD would give `R − 2,160`); a hardware insert first on an aux fed by a track with a 2,400 plug-in carries source position `R − 2,400` and lands at `R − 2,160` (today `R + 240`, 2,400 late); a hardware insert after an internal instrument fed by a 480-sample MIDI chain carries `R − 480` (plus the instrument's own latency) and lands there plus 240 (today 480 late, and later by the instrument's latency). With compensation off every SENT take is approximate.

### 3. Rules

1. **The per-track setting.** `Mixer.placement: Placement` (`crates/model/src/mixer.rs`), `enum Placement { Auto, Heard, Monitored }`, `#[serde(default, skip_serializing_if = "Placement::is_auto")]`; a document field with undo; ADR 0011's arm and monitor state untouched. Command `mix.placement {track, value: "auto" | "heard" | "monitored"}`, help id `TrackPlacement => "track.placement"`. It lives on the track's input-monitor control (`arrange/tracks.rs:157`, `compact_header.rs:30`, the mixer strip) as its context menu: "Recording timing: Auto (<resolved>) / As heard / As monitored", whose help says: **As heard**: "the take lands where you played against the music you heard: voices, acoustic instruments, and anything you hear directly rather than through transit"; **As monitored**: "the take plays back as you heard yourself through transit: software instruments and effects you play through". `Auto` defaults: MONITORED for an instrument track, and for an audio track monitoring its input through transit while its own path to Main holds a running reported latency; HEARD otherwise, including a MIDI track with an external destination. While armed, a track shows a badge beside its record button, `H`, `M` or `S`, with its hover; the pass latches what the badge shows; a change during a pass applies to the next.
2. **Related tracks and guidance.** transit cannot see that a MIDI track and an audio track carry one performance, so it does not tie them silently. When a pass arms an external-destination MIDI track with an audio track whose resolved references differ, the host shows once: "<MIDI track> records as heard and <audio track> as monitored; set them alike if they record one performance." Both can also resolve wrong alike, with no notice; the menu's help and the user guide therefore say: **"Choose As monitored when you play through transit and time yourself to what you hear back. Choose As heard when you hear the instrument directly, and when you record the audio of a synth that transit sequences from a MIDI track."** The External Instrument ties MIDI and return by route and is recommended for a hardware synth played and recorded at once.
3. **Audio: one origin inside the file.** The take's origin (the sample placed at the latch position) is `L_s + L_p + s` session samples after its first sample (`L_s`: ADR 0052's count-in audio; `L_p`: the press lead, rule 3.13), by ADR 0052 decision 18.6's arithmetic with `audio_lead = L_s + L_p + s`: laps cut over `F − audio_lead` with lead 0, `audio_lead` added to every piece's offset, the pass end `max(0, takes_end − audio_lead)`. Material before the origin stays in the file, hidden before the clip's start edge and revealed by a start trim, except the press lead, which is visible (rule 3.13). Nothing captured is discarded. Rates: converted first (#442), `s` counted at the session rate.
4. **Negative positions** (settled): S6 requires ADR 0052 slices 8 and 11: no take dropped at bar 1, every lead revealable into the zone, a take wholly before bar 1 is a clip in the zone.
5. **MIDI bounds** (settled): offsets placed at `o − s`; classification and retention on `o` unshifted; events with `0 ≤ o < s` are lead, kept and hidden unless the take has a pickup; nothing played after the latch (or, rule 3.13, after the press) is dropped.
6. **Approximate marking carries ADR 0072's accumulated bound** (S6 depends on H1; no fallback). H1's ring entry carries, beside `(key, A, approximate)`, the accumulated bound of rule 2.3 since the record was last exact (the sum of `S` over every table reported since then) and an `unknown` flag (a strip resumed from a gap inside the interval, ADR 0072 L4). If H1 lands without those two fields, S2 adds them. A shifted take is marked approximate when the latch's entry, or any entry presenting a frame of the pass, is approximate or has a `D` other than `D_L`; this includes an interval already open at the latch, whatever change opened it. Its bound is the largest accumulated bound among those entries plus the largest `|D − D_L|`, and it is unknown when any of them is unknown. The host shows once per pass: "The audio timing was not settled during this take; its placement may be off by up to <ms> ms" or "... off by an unknown amount". With compensation off every shifted take is approximate (ADR 0072 rule 2.16). A MONITORED take (`s` = 0) reads no delay and is not marked by this rule.
7. **Low Latency is refused while recording** (decided): `options.low_latency` is refused while `record_engaged`: "Low Latency can't change during a take."
8. **What is not a take.** A real-time bounce (ADR 0027) is unchanged. Takes come from device inputs; an internal tap needs its own reference.
9. **One delay for the click and for placement, in every landing.** HEARD placement subtracts `D(f)`; the click is delayed by `D(f)` of the block rendering its beat. The click fix's change: where `render_sub_block` passes `device` to the click line it passes `device` with compensation on (equal to `engine.latency`) and H1's master-chain sum `M` with it off. The click fix therefore lands after H1, in S6's push.
10. **Automation that acted on a shifted take's input moves with it, by ordinal.**
    - **Provenance at the source sample.** The strip's monitoring gate records, by render ordinal, where its input weight changes (a bounded ring of transitions per armed strip; transitions are rare and the ring is preallocated). An A1 report names the ordinal `k` of the source sample its move acted on (ADR 0072 section 4.2's source ordinal, through the stage's latency, as A1 computes it). The report is **input-sourced** when the gate's input weight at `k` is above zero, whatever the block the report came from and however the stage's latency places it.
    - **Shift by ordinal, then floor, then map.** An input-sourced report on a stage of the track recording a shifted take has its ordinal moved to `k − s` (ordinals count render samples in playback order, so the move crosses wraps and Locates the way the audio did). The pass floor is applied after the move: a moved report whose ordinal is below the pass start's ordinal is not written. The moved ordinal is mapped to a session position through the transport history (A1's ordinal-to-position mapping). **Nothing is backfilled**: before the lane's first stamped point the lane is as it was (ADR 0072 section 4.2). Example (the third round's): heard start 48,000, `A` = 2,400, stage latency 960, admission advance 256: the moved report maps to 47,296, below the floor's ordinal, and is not written; the lane keeps its old value there.
    - Reports that are not input-sourced, and every lane of every other track and bus, are written where A1 writes them. This holds for every shifted take, SENT included (a fader ride on a track recording a hardware return).
    - **The mixed-source compromise, stated plainly:** where input and clips both sound (the 5 ms crossfades, and with a nonzero shift the `s` after `p1`, rule 3.11), one lane point cannot reproduce both contributions. Input takes priority: the point moves with the input, and the clips' share hears that move `s` early for that span (up to `s` plus 5 ms).
11. **Punch monitoring for every shifted take** (amends ADR 0069 section 6 as written at b38b4e2e). The input and the clips get separate weights on every take with `s` ≠ 0, whatever its reference; with `s` = 0 the two switches fall on one sample, as built.
    - **6.1, replacement of its first sentence:** "Monitor Armed Tracks on: during an Autopunch pass, a record-armed audio track hears its clips while their source position (the position its clips are read at) lies outside `P`, and hears its input while the pass is engaged and the input's placed position (its source position less the take's placement shift, ADR 0073) lies in `P`; before `p0` (the lead-in) and from `p1` on it plays its clips. With a shift of 0 the two switches fall on the same sample."
    - **6.1, the count-in decision, kept explicitly:** during an Autopunch count-in the armed track hears its live input, as a stopped armed track does; from the lead-in's first sample its clips ramp in over the 5 ms ramp, and its input follows its placed position, which lies before `p0` through the lead-in. **The lead-in from a stop with no count-in** starts the same way.
    - **6.2, replacement of its first sentence:** "The switches use the existing monitoring crossfade (`monitor_gate.rs`, 5 ms), one ramp for the clips and one for the input: the clips' ramp starts on the sample whose source position is `p0` (out) or `p1` (in); the input's on the sample whose placed position is `p0` (in) or `p1` (out); each inside the block, on the same sample at every buffer size."
    - **The monitoring compromises, stated:** with `s` above 5 ms, the entry is the clips' fade-out followed by `s` of that track silent before the input's fade-in; the exit is the input and the clips both at full level for `s` after the clips' fade-in. Neither clicks; both follow from hearing exactly the old take that will play and exactly the input that will be placed.
    - `monitor_gate.rs` gains the second weight; `Command::Record::punch` gains the shift.
12. **Crash recovery and publication order** (settled): `Recording.takes[i].placement: Option<ResolvedPlacement>` with `reference` and `shift: Option<Samples>`, and `press_lead: Option<Samples>` (rule 3.13), `#[serde(default)]`; references at preparation; `D_L` and the press lead published with the start stage; an immediate write of the shifts and leads to the recovery plan and the MIDI journal header before anything is placed; a take whose shift is missing recovers with shift 0, approximate, with "This take's timing was recovered without its plug-in delay." A plan written before S1 recovers as today.
13. **Punch in on the fly keeps what was played from the press.** The press `t_p` (definition 1.6) is stamped when Record is admitted and travels with the record command; the clock worker maps it to an input frame as it maps the latch. The writer starts the take at the press frame instead of the latch frame (`History::set_start`), so nothing played between the press and the latch is discarded; `L_p` is the press-to-latch distance in session samples, and the press lead is **visible**: the clip's start edge is the press's position less `s` (the heard position at the press for a HEARD take; the press's render position for a MONITORED or SENT take). MIDI: while a punch start is pending (from the press to the latch), `service_midi` captures as it does while recording (`player/audio.rs:677-689` gains the pending state), stamped as today; such events have `o < 0` and are kept as press lead, visible. **What retains the input:** the writer's `History` holds input from the recorder's arm (`record/start.rs:425-445`). The pass's arm must precede the press frame; S5 arms the recorder for every record-armed track while the transport plays, so its history covers any press; a press frame before the first retained frame is a defect, never moved by the #587 tolerance. This is ADR 0052 slice 10's recorder lead in its smallest form (the history's start before the latch, and an origin inside the file); slice 10's count-in parts (histories longer than four seconds) are not needed. **The resolution of the press** is the interface step that admits it (or the controller's arrival time): transit has no earlier timestamp of a click.
14. **Automatic punch-out** (settled): the pass clock's reach less the pass's largest shift, and every audio take's placed reach less its own `s`, must reach `p1`.
15. **What does not change.** The latch, its output frame and host time; the input start mapping; capture; the recording clock and the live preview (ADR 0062 B9: a shifted take's preview edge runs `s` ahead, L6); the device round trip terms; the MIDI lookahead (L5); the External Instrument real-time render.

### 4. Existing sessions and takes

Alpha, no migrations: takes already recorded stay where they are, and every track loads as `Auto`. What a musician finds in a session with plug-in latency depends on how each take was recorded, which nothing stored says: a take played to the music on what is now a HEARD track sits `A` late (the `A` of its time); one played to the click (heard `A` early before #801) sits where it was played; a MONITORED take and an External Instrument return sit where they belong; a hardware insert's return sits late by its path delay; a punch in on the fly lacks what was played before its latch. Takes recorded after S6 sit by the reference their track showed. No command moves old takes (decided). The release notes say this, in these terms.

### 5. Text of other records (replacement wording; applied when this record is accepted)

- **ADR 0015, Low Latency rule 7:** "Toggling while recording is allowed." becomes "Toggling while recording is refused (ADR 0073 rule 3.7)."; "Do not restart capture or alter its latch/placement when publishing the plan." becomes "Do not restart capture or move the latch when publishing the plan; placement follows ADR 0073."
- **ADR 0069 section 4.6** becomes: "Placement is ADR 0073's: each take is placed by its placement reference from the latch through the take writer's input alignment, and the intersection is taken on the placed positions, so the placed edges are exactly `p0` and `p1`. MIDI events are stamped on the device-frame clock against the latch and placed by the same reference." Section 5.1's condition reads "the pass clock's reach and every audio take's placed reach, each less its placement shift, reach `p1`". Sections 6.1 and 6.2: rule 3.11's text.
- **ADR 0072 section 3**, row "Recording: ...": add "Where a take is placed is ADR 0073's." Its later change "Punch in on the fly at the drawn playhead" is ADR 0073 rule 3.13. Rule 2.2's ring entry gains the accumulated bound and the unknown flag (rule 3.6).
- **ADR 0058 P.8:** add after "Before the pass start": "During a recording pass, a report whose source sample was the monitored input of a track recording a take placed with a shift is moved by that shift in render ordinals before the floor is applied (ADR 0073 rule 3.10)."
- **ADR 0052, the order of slices 8 to 11:** "Order: 8 before 9, 10 and 11; then 9 (prints first ...), 10, 11." becomes "Order: 8 before 9, 10 and 11; 11 and 10 may land before 9 (ADR 0073 needs 8 and 11, and the history start of 10 in the form of its rule 3.13); 9 lands any time after 8."
- **ADR 0027 decision 1**'s reason ("it is not delay-compensated") is no longer true after #801; the decision stands on "never part of a bounce" (for that record's owner).

### 6. The click (#801): the landing constraint

The #801 fix (with rule 3.9's change) and S6 land in **one landing chain and one push**, #801's commits first, so that no state of `main` has one without the other.

### 7. Steps and dependencies

**Proof obligation for S1 to S5:** `placement_matches_the_baseline`: a fixed set of passes (HEARD, MONITORED and SENT fixtures with `A` = 2,400: an audio take, a MIDI take, a cycle pass, an Autopunch pass, a punch in on the fly, a pass with automation written on the armed track, a crash-recovered pass) is recorded at the step's base and at its head through the scripted fake; the placed clips (start, offset, length, lap), the MIDI events, the automation points and the monitored output are identical. Every step keeps today's placement until S6.

| Step | What it changes in the code | Tests (each with a negative control) | Depends on |
|---|---|---|---|
| **S1** Schema and arithmetic, zero shifts | `Mixer.placement` (read by nothing yet); `Recording.takes[i].placement` and `press_lead`, the journal header's per-track shift, all `#[serde(default)]`; `audio_lead` with `s` and `L_p` (always 0 here) in `take_pieces`, `pass_end`, recovery and `kept_pass_place.rs`; the MIDI bounds on unshifted offsets; the publication order of rule 3.12 with zero values | Old sessions and plans load and save unchanged; the arithmetic with injected nonzero `s` (unit level): laps where heard, lead hidden, a note at `o` = 1,400 placed at −1,000 (negative control: bounds on `o − s` drop it); recovery reads the same fields as completion; the baseline | none |
| **S2** Observation, not applied | `D_L` from H1's ring at the latch entry (with the accumulated bound and unknown flag, added if H1 lacks them); the host's resolution of each take's reference and SENT shift (section 2.3's table) and the own-path latency query; all logged and written to the recovery plan as `observed` fields, placement still using 0 | Latch inside a pending block, at converted rates, in a repeating loop (negative control: lookup by position); each row of section 2.3's table, including the 480-sample MIDI chain and the aux (negative control: slots-only sum leaves the aux 2,400 short); the External Instrument at 0 with a latent MIDI effect on its track (negative control: provisioned `L_midi` gives 480); the baseline | H1 (after T2) |
| **S3** Dual monitoring gates, zero shifts | `monitor_gate.rs`'s second weight; `Command::Record::punch` carries a shift (0) | With an injected shift: the input sounds exactly for placed `P`, the clips exactly outside it, at every block size; the count-in and lead-in exceptions; `s` = 0 switches on one sample as at b38b4e2e (negative control: one gate leaves the last `s` unmonitored); the baseline | U1, U2 |
| **S4** Source-aware automation, zero shifts | The gate's transition ring by ordinal; A1's reports carry input provenance at their source ordinal; the shift-floor-map path with `s` = 0 | With an injected shift: an input-sourced report moves by ordinal across a loop wrap; the third round's 47,296 case is not written and nothing before the first stamped point changes; a delayed fader still processing clips after the input gate opens is not input-sourced (negative control: per-block classification moves it); the baseline | A1; H2 (the heard floor) |
| **S5** Press-to-latch retention | The press stamp on the record command; the clock worker maps it; the writer starts at the press frame with `L_p` placed visibly at 0 shift; the recorder armed for every record-armed track while playing; MIDI captured while a punch start is pending | An attack 40 ms before the latch is in the take at its press-relative position (negative control: today's writer discards it); a MIDI note between press and latch is kept; a press before the first retained frame fails loudly (negative control: the #587 move); the baseline except the press lead, which is the intended change and the only one | S1 |
| **S6** Activation, one push with #801 | The setting's menu, badge and notice; the resolved shifts applied to placement, punch gates, automation and the punch-out condition; the approximate mark and message; Low Latency refused; the click's heard delay in #801's commits | Every test of the Tests section | S1 to S5; ADR 0052 slices 8 and 11; H2; #801 rebased |

**Full landing order:** T2 (#784) → H1 (#788) → H2 (#788); in parallel: A1 (#614); U1 → U2 (#745); ADR 0052 slice 8 → slice 11. S1 lands first of the steps, any time; S2 after H1; S3 after U2; S4 after A1 and H2; S5 after S1; S6 after every one of these, in one push with #801. No step has a cycle: H2 needs H1 and T2; A1 needs neither; ADR 0072 section 4.2 lets A1 and H2 land in either order.

### 8. Decided (under the maintainer's delegation, 2026-12-12)

1. HEARD and MONITORED per track with visible defaults; SENT by route.
2. Low Latency refused while recording.
3. Punch in on the fly: the start edge is the heard position at the press, and what was played from the press is kept (rule 3.13).
4. No command shifts older takes.
5. Scope (the maintainer: "Move the dates and build it"): the release moves so that S6 and #801 land together, designed to settled, built and reviewed.

## Tests (S6; device-free: the scripted fake with capture, `PluginTestHooks`, scripted clocks; each with a negative control)

| Test | Pins |
|---|---|
| `a_heard_take_played_to_the_presented_beat_lands_on_it`: section 2's rig at blocks 64, 256 and 1,024 and at 44.1 kHz under 48 kHz: 48,000 exactly. Negative control: `s` = 0 gives 50,400 | rules 2.1, 3.3 |
| `monitored_and_sent_takes_land_right`: an instrument's MIDI take and an audio track monitoring through a latent insert equal the baseline; an External Instrument's return at `R + 240`, also with a latent MIDI effect on its track; a hardware insert first on an aux fed by a 2,400 plug-in at `R − 2,160`; a hardware insert after a 480-sample MIDI chain and an instrument at its carried source position plus 240. Negative controls: HEARD forced on the External Instrument (`R − 2,160` instead of `R + 240`); the sum without `midi_latency` (480 late) | section 2.3 |
| `the_setting_is_visible_and_decides`: each default; overrides; the badge equals the latched reference; undo; old files load as `Auto` | rule 3.1 |
| `related_tracks_that_differ_are_announced` | rule 3.2 |
| `a_take_near_the_session_start_is_kept_and_revealable`: bar 1, `s` = 2,400, with and without a zone; a 1,000-sample take a visible clip at −2,400 | rule 3.4 |
| `no_midi_event_is_lost_to_the_shift`, `a_midi_note_played_to_the_presented_beat_lands_on_it` (48,128) | rule 3.5 |
| `a_take_in_an_approximate_interval_is_marked_with_its_accumulated_bound`: two overlapping changes whose bound is the sum; a gap before the latch whose interval covers the take ("unknown amount"); a bypass and a route move with the total unchanged. Negative control: the latest change's bound alone | rule 3.6 |
| `low_latency_is_refused_while_recording` | rule 3.7 |
| `the_click_and_placement_use_one_delay`: compensation on and off with `M` = 960; a count-in pickup on beat 3. Negative control: `device` (0) with compensation off | rule 3.9, section 6 |
| `automation_that_acted_on_the_input_moves_with_the_take`: a HEARD take and a SENT aux-return take; a ride on the armed track's fader moves by ordinal and replays on the input it acted on; a ride on another track does not move; the post-`p1` overlap: input priority, stated discrepancy | rule 3.10 |
| `shifted_punch_monitoring_follows_the_placed_range`: HEARD and SENT with `s` = 2,400; MONITORED on one sample | rule 3.11 |
| `the_autopunch_end_waits_for_the_heard_punch_end`: MIDI-only, audio-only, mixed | rule 3.14 |
| `a_punch_in_on_the_fly_keeps_the_attack_from_the_press`: HEARD and MONITORED; audio and MIDI; the clip's edge at the press's position less `s` | rule 3.13 |
| `a_take_recovers_as_it_completes`: with and without the shift written; with a press lead | rule 3.12 |
| `a_calibrated_loop_is_not_corrected_twice` | Context section 1 |

## Known limits

- **L1.** One shift per take: after a settled change of the delay during a pass the take is off by the change, and marked.
- **L2.** Placement is as good as the reported latencies (ADR 0072 L6) and the device's reported or calibrated delays (ADR 0072 L1 to L3).
- **L3.** `Auto` cannot know how the performer listens; it is a visible default (rule 3.1), and two related tracks can resolve wrong alike (rule 3.2's guidance).
- **L4.** A shifted take with compensation off is always approximate.
- **L5.** MIDI keeps the 128-frame lookahead in placement.
- **L6.** A shifted take appears `s` earlier than the live preview's edge when the pass ends.
- **L7.** Automation where input and clips both sound moves with the input; the clips' share hears it `s` early for up to `s` plus 5 ms after `p1` (rule 3.10).
- **L8.** The press is as precise as the interface step that admits it (rule 3.13).
- **L9.** Takes recorded before S6 stay where they are (section 4).

## Alternatives rejected

- **One universal reference** (revision 1), **`Auto` without a visible control** (revision 2), **a conservative fallback mark** (revision 2): see revisions 2 and 3.
- **SENT shifts from provisioned or reported figures** (revision 3's External Instrument `L_midi`): the path does not run the stage, so the return would move early.
- **Shifting automation by position:** crosses the floor and loop boundaries (rule 3.10's example).
- **One activation without preparatory steps:** too broad for one review; the steps let each mechanism be proved against an unchanged baseline first.
- **Move the latch; track the delay through a pass; land the click fix alone or neither:** as revisions 2 and 3 recorded.

## Related

- Issue #801 and its fix branch; #788 and ADR 0072; #784 and ADR 0066; #745 and ADR 0069; #441 and ADR 0052's amendment 2026-11-26; #614 and ADR 0058 P.4 and P.8; ADR 0011; ADR 0015; ADR 0016 section 3; ADR 0020; ADR 0027; ADR 0062 B9.

## Revision 2 and 3 (2026-12-12), after the first and second judging rounds

Revision 2 introduced per-take references, the latch lookup by output frame, the origin arithmetic, the MIDI bounds, the shifted punch-out and recovery fields. Revision 3 made the reference a visible per-track setting, required ADR 0052 slices 8 and 11, used ADR 0072's interval, put one delay on the click and placement, brought automation and punch monitoring into the first installment, and recorded the maintainer's scope decision.

## Revision 4 (2026-12-12), after the third judging round

1. **Hardware SENT** (R1.1): the running MIDI-chain term `midi_latency` (`strip.rs:653-655`, `key.rs:407`) is in the sum.
2. **External Instrument**: `s` is the executed delay, 0 (`external_midi_events` runs no MIDI effect); section 2.3 is a table of executed delays per path; the test expectation is replaced.
3. **Every shifted take** gets both mechanisms (monitoring weights, automation), SENT included; one-sample switches only at `s` = 0 (rules 3.10, 3.11).
4. **Automation by ordinal** (R1.10): shift ordinals, then the floor, then map through history; no backfill; the third round's 47,296 example (rule 3.10).
5. **Provenance at the source sample**, through stage latency; the mixed-source compromise stated with its duration (rule 3.10, L7).
6. **The accumulated bound and the unknown flag**, including intervals open at the latch (rule 3.6).
7. **Press-to-latch retention** in the first activation, in the smallest form of slice 10's mechanism (rule 3.13, S5).
8. **H2 before activation** (section 7).
9. **Notes:** the guidance for related tracks (rule 3.2); ADR 0052's slice order amended (section 5); the monitoring compromises and the count-in and lead-in exceptions stated (rule 3.11).
10. **Steps:** the first installment split into S1 to S6 with the baseline proof obligation and the full landing order (section 7).
