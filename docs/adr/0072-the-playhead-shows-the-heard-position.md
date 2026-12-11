<!-- transit-index
title: The playhead shows the heard position: the timeline position of the audio leaving the main output now, found from the output frame the device presents at this host time (the backend's presentation stamp), walked back through the transport history by Main's delay compensation; the playhead, position readouts, meters, the metronome pulse, the step light and the MIDI Monitor show it; MIDI and clock sending, recording placement, automation reading and writing and every edit that places material keep the render position; each figure is labeled by its source (reported, partial, not reported), never a guess shown as measured; a Start or Locate shows its target at once and holds until it is heard
-->
# ADR 0072: The playhead shows the heard position

- **Status:** proposed 2026-12-11, for judging (issue #788, milestone v0.8.0). Not built.
- **Date:** 2026-12-11
- **Implementation:** not started. Installments in the Installments section.
- **Reopen when:** a backend gains an output-only latency measurement (a second, independent reference clock or an acoustic probe), which would add a measured source to rule 3; a "live" cue path that skips sink padding is built (ADR 0015 section 6), which would give one device two heard positions; or a tester reports the playhead visibly off the sound on a backend this record labels as reported.

## Context

The maintainer's decision on #788 (2026-12-11): "Heard position. Investigate the actual output presentation timeline, including device buffering where measurable, rather than assuming subtracting total PDC alone is sufficient. Scheduling must retain its own correct time reference."

Facts were read at `main` 9dc69e96, and paths are under `crates/`. *Observed* means read in the code or a document. *Inferred* means not checked by a run. *Unverified* means the source was not read.

### 1. One published position, and who reads it (observed)

- The audio thread publishes one position. `Transport::consumed` (`playback/src/player/audio/transport.rs:491-515`) advances the timeline, pushes its segments into `History`, and stores the timeline's position at the next output frame in `Shared::position`. It also stores `next_output` in `Shared::output_frame` and the play state. A start that leads in shows its own position until the frame that presents it (`hold`, `:503-510`, #725). The header of `playback/src/timeline_map.rs:1-3` says that the caller supplies the phase at the converter's consumed output, including its sample-rate converter delay, and that "mix PDC must not be subtracted again".
- `Player::position` (`playback/src/player/device.rs:412-414`) reads that atomic. The host samples it with the play state as one pair (`ui-studio/src/host/drive.rs:458-466`, `refresh_playback`) and publishes it as `engine.transport` (ADR 0062 B9). `StudioApp::position` (`ui-studio/src/lib.rs:744-747`) returns that pair's position while playing and the cursor while stopped.
- Readers of that one value:

| Reader | Where | Kind |
|---|---|---|
| Playhead, follow paging, Bars-Beats readout | `ui-studio/src/transport.rs:246`, the arrangement | display |
| Metronome beat pulse | `ui-studio/src/metronome.rs:72` | display |
| A control's value under automation | `ui-studio/src/automation.rs:404` | display |
| Automation lanes, drawn | `ui-studio/src/automation.rs:678` | display |
| MIDI Monitor position column | `ui-studio/src/midi_monitor.rs:706-710` (sampled when the row is ingested, not at the event's host time) | display |
| Recording preview (the growing take) | `ui-studio/src/arrange/recording_preview.rs:12` | display |
| Step-entry head, zoom anchor, tempo edit at the playhead, slice placement at the playhead | `keys/step.rs:113`, `clip_editor/keys.rs:77`, `tempo_edit.rs:81,90`, `sampler_panel/slices/placement.rs:61` | edits placed where the user looks |
| Automation write pass, its position and its run breaks | `ui-studio/src/automation/pass.rs:49` (ADR 0058's amendment of 2026-12-10 moves stamping into the engine, P.8) | placement |
| Punch in on the fly, the take's start | `ui-studio/src/host/recording.rs:156` | placement |
| The MIDI take's end without a live clock | `ui-studio/src/host/recording.rs:585` | placement |

- Not readers: hardware sync sending schedules from applied records (`player/audio/applied.rs`, ADR 0043 section 5), and recording latches and lap counts use `output_frame` and `record::start::Point` (`player/device.rs:415-421`, `record/start.rs:84-88`, `:411`). `place_host_event` (`timeline_map.rs:370-384`) has no production caller today.
- **The defect.** The published position is the render position at the next output frame. It leads the sound by two amounts. The first is Main's delay compensation `A`: the active plan's `engine.latency`, which is Main's arrival plus the master chain. ADR 0015 section 6 pads every output path of the device to it, and `render.rs:191-197` says that "a sample rendered at frame R is heard at P(R) + A / r". The second is the device's own output delay from that frame to the converter. Subtracting `A` alone would leave the second amount in.

### 2. What each audio backend reports about output delay (observed in code; API documents read where cited)

Every backend hands the Player a `Stamp` per block (`audio-backend/src/time.rs:12-29`). For an output stream, `backend_frame_ns` is the backend's claim of when the block's first frame is presented. The device clock fit (`playback/src/device_clock.rs`) fits those stamps, and its `frame_to_host` and `host_to_frame` (`:281-290`) map output frames to host time and back. So the presentation map already carries whatever output delay each backend's stamp includes. Separately, `Achieved::latency` and `Stream::latency` (`audio-backend/src/lib.rs:153`, `:540`) report a figure for display.

| Backend | Output frame time in the stamp | `Stream::latency` | What the API documents | Provenance (rule 3) |
|---|---|---|---|---|
| Native ASIO | buffer-switch time from the driver's sample position plus the driver's output latency from `getLatencies` (`audio-asio/src/engine.rs:512-513`, `:560-563`) | the driver's output figure (`audio-asio/src/session.rs:334-343`) | Unverified: the ASIO SDK's documents were not opened for this record. Measured instead: by sample position the driver's figures agree with the measured loop within 1 to 5 frames at 48 kHz on the one interface measured (known issue K31), and 44.1 kHz and other drivers are unverified. | reported |
| Native WASAPI (shared and exclusive) | the QPC of `IAudioClock2::GetDevicePosition` plus the current padding plus `GetStreamLatency` (`audio-wasapi/src/render_loop.rs:173-186`, `com.rs:631`, `:704-721`, ADR 0016 section 3) | `GetStreamLatency` (`com.rs:1198`) | The Windows API reference documents the device position as is "the stream position of the sample that is currently playing through the speakers". It documents `GetStreamLatency` as "the maximum latency for the current stream", for sizing writes, and does not say what it adds after the position. `GetDevicePosition` "only applies to shared-mode streams", yet the backend reads it in exclusive mode too. | reported, with an evidence gap (Limits L4) |
| Native JACK / PipeWire | the cycle start, with no port latency; ADR 0021 slice 3 adds `playback_latency.max` (`audio-jack/src/engine.rs:433-437`; ADR 0021 decision 5) | `None` (`audio-jack/src/session/stream.rs:53-56`); the startup line prints the ports' playback latency (`startup.rs:96-108`) | JACK defines playback latency as "how long until the data written to the buffer of port will reach a port marked with JackPortIsTerminal", valid once the port is connected and the latency callback has run. | not included until slice 3, then reported |
| cpal, Linux ALSA | the status timestamp plus `snd_pcm_delay` (cpal `src/host/alsa/mod.rs:939-944` at the pinned revision) | `None` (`playback/src/backend/cpal.rs:453-455`) | ALSA defines the playback delay as the time a frame written now "will take to be actually audible ... the overall latency from the write call to the final DAC". | reported |
| cpal, macOS Core Audio | the callback host time plus one buffer; cpal's own comment reads "TODO: Need a better way to get delay, for now we assume a double-buffer offset" (`src/host/coreaudio/macos/mod.rs:706-711`) | `None` | The platform reference documents that an output's presentation latency "corresponds to `kAudioDevicePropertyLatency` and `kAudioStreamPropertyLatency`". cpal reads neither. Whether the safety offset belongs in the total is disputed on the platform's developer mailing list and unverified here. | partial |

Sources read on 2026-12-11: the Windows API reference pages for `IAudioClient::GetStreamLatency`, `IAudioClock::GetPosition` and `IAudioClock2::GetDevicePosition`; the JACK API group "Managing and determining latency"; the alsa-lib PCM interface page (`snd_pcm_delay`); the platform reference page for `AVAudioIONode.presentationLatency`. The cpal source is the pinned revision in the local cargo checkout.

### 3. Measured corrections (observed)

- **The loopback calibration** (ADR 0016 section 3, `Calibration`, `audio-backend/src/time.rs:31-46`) measures the round trip only. Both native Windows backends apply the whole measured loop to the input side and leave the output's presentation time alone. WASAPI "keeps its presentation time and only claims the bound" (`render_loop.rs:165-170`). ASIO's capture stamp is the callback plus the driver's output figure minus the loop (`engine.rs:533-539`). JACK follows the same rule (ADR 0021 decision 5).
- **The hardware insert and External Instrument Measure** (ADR 0015 section 5, ADR 0020) also measures a round trip: output, hardware and input together.
- So no source in transit measures output delay alone. A loop shows the sum of output and input, and splitting it needs an assumption. This record does not split it (rule 3).

### 4. What the other records already say

- **ADR 0043 section 5** schedules each sync deadline at "the audible Main reference, `H_k = P(R(S_k)) + A/Fs * 1e9 + output_delay_ms*1e6`". `P` is the presentation map of section 2, so the sender already aims at the time a position is heard. The heard position defined here is that mapping's inverse.
- **ADR 0058, amendment 2026-12-10** (accepted 2026-12-11; installment A1 on branch `feat/614-latent-automation-1`) defines a per-strip source position and, for each stage, a read position `s(k − Δ)` (P.4, P.5). It stamps written points where the engine applied them (P.8). It floors a pass at "the drawn playhead position where the pass began". In P.11 it records the playhead relation as this issue, and it decides that the written line is drawn at the stamps (P.15, question 1).
- **ADR 0066** keeps bar and beat across a tempo re-anchor at a block boundary (section 1). Its rule 1.4 holds the shown position over a converter lead.
- **ADR 0062 B9:** every readout reads one published playing-and-position pair.

### 5. What the incumbent workstations document

Not established. The one incumbent page on delay compensation that ADR 0058 tried returned HTTP 403, and no incumbent help page read for that record or this one says what the playhead shows against output latency. This record follows the maintainer's decision.

## Decision

### 1. Definitions

1. **Render position.** The position the engine schedules with: the transport timeline's session position at an output frame, as `Transport::consumed` publishes it today, including the converter lead. It is unchanged and keeps every scheduling use (section 3).
2. **Presented frame.** For a host time `t`, the output frame the open output stream presents at `t`: `host_to_frame(key, t)` through the fitted clock map of that stream generation. It carries whatever output delay the backend's stamp includes (Context section 2).
3. **Heard position** at host time `t`: the session position of the rendered sample that sits `A` rendered samples before the one at the presented frame. It is found by walking back `A` rendered samples through the transport `History` from the presented frame, counting each playing segment's frames at its own rate (`Segment::rate`). `A` is Main's delay compensation as the mix applied it to the block that rendered that sample (rule 2.6). The heard position is therefore the timeline position of the audio leaving Main's converter at `t`.
4. **One heard position per Player.** ADR 0015 section 6 pads every output path of the open device to one shared latency, so Main and every direct output of that device are heard together. Hardware sends flush unaligned by design and are not followed.

### 2. Rules

1. **Where it is computed.** The audio thread computes the heard position in `Transport::consumed`, for `t` equal to that callback's host time (`clock_now`). It has the history, the clock map and `A` there. The work is allocation-free and bounded by `SEGMENTS`. It needs one new lookup that resolves a frame across transport epochs, because `History::locate` refuses another epoch (`timeline_map.rs:343-349`).
2. **What is published.** Beside today's render position, the Player publishes a heard record: the heard position, the play state, the host time it holds for, the provenance (rule 3) and whether `A` is settled under the active plan (`applied.rs`, "settled"). The host samples the two as one pair per frame, as B9 requires today. `engine.transport.position` becomes the heard position. The render position is published as `engine.transport.render_position`, which only the placement readers of section 3 read, by that name.
3. **Provenance, and what is subtracted.** A device term is subtracted only when the backend's stamp includes it. Nothing is estimated to fill a gap. Each backend declares one of three provenances for its output stamps, shown to the user (section 5):
   - **reported:** the stamp includes the API's output figure, which the API documents as reaching the converter (native ASIO, native WASAPI, cpal ALSA, native JACK once ADR 0021 slice 3 adds port latency);
   - **partial:** the stamp counts buffering but not the device's own latency (cpal on macOS);
   - **not included:** the stamp has no output delay (native JACK before slice 3).
   No provenance is ever "measured", because no source measures output alone (Context section 3). A loopback calibration does not change the output side, and the readout says so.
4. **Without a valid presentation map** (stamps `Invalid`, a fit not converged, the first blocks of a stream, `presents()` false): the presented frame is `next_output` minus `Achieved::latency` in frames when the backend reported one, and `next_output` otherwise. The heard record is marked **approximate**, as ADR 0043 marks a lost presentation map. An approximate heard position is still displayed.
5. **Never backward between jumps.** Between two heard jumps (rule 2.8), the displayed heard position never decreases. A refit that would move it back holds it until the computed value passes it.
6. **The `A` of the rendered sample.** The Player keeps a ring of up to 16 changes of `A`, each stored as the output frame from which the new value applies. The walk-back uses the value in force at the sample it reaches. An `A` not yet measured under a newly adopted plan uses the last measured value and marks the record unsettled. Low Latency mode, a plug-in reporting a new latency and a plan adoption are all `A` changes. More than 16 changes inside one latency window use the oldest one kept (Limits L6).
7. **Start.** On a Start from `X`, the displayed position is `X` at once and holds there until the heard position reaches `X`. Then it moves. Before that moment, the walk-back reaches frames before the play began, which belong to no playing segment. This extends the existing #725 hold.
8. **Locate while playing.** The displayed position jumps to the target at once and holds there until the target is heard, as a Start does. The musician sees the click answered at once, and the playhead never runs ahead of the sound. The sound before the target finishes playing out for one latency.
9. **Loop wrap and natural end.** These follow the heard position. The playhead wraps when the wrap is heard, because the history holds both laps. At a natural end, the play state turns false when the end is heard.
10. **Stop.** At Stop the displayed position returns to the cursor, as today (`lib.rs:744-747`). The tail of audio still in the device for one output delay is not followed.
11. **Tempo re-anchor (ADR 0066).** Heard samples rendered before a re-anchor belong to the old tempo map. The heard record carries the plan generation of the segment it was read from. The host keeps the tempo maps of the last four plan generations (`Arc` clones on the control side) and converts a heard sample to ticks under its own generation's map. For display, that becomes the same tick under the document's current map. So Bars-Beats never jumps at the boundary, which keeps ADR 0066's promise at the heard position. A heard sample whose map is no longer kept holds the display at the re-anchor's new position until the heard position passes it.
12. **Device change, buffer-size change, reopen.** A new stream generation is a new `ClockKey`. The heard position never maps one generation's frames through another's map. Until the new stream's map is valid, rule 2.4 applies. A buffer-size change or a driver latency change (ASIO's `kAsioLatenciesChanged`, a JACK latency callback) invalidates the next stamp, as today. The provenance and figure shown are re-read from the new stream.
13. **Speed other than 1.** The walk-back counts rendered samples at each segment's rate, so `A` is converted at the speed in force where it is walked. Half speed works with no special case.

### 3. What shows the heard position, and what keeps the render position

| Thing | Reference | Why |
|---|---|---|
| Playhead, follow paging, Bars-Beats and Min:Secs readouts | heard | The playhead is where the sound is. |
| A control's displayed value under automation, the drawn lanes | heard | The control shows the value acting on what is heard (ADR 0058 P.11's "drawn playhead"). |
| Meters and level readouts, peak hold included | heard (rule 3.1) | A meter that moves before the sound reads as wrong. |
| Metronome beat pulse, the step sequencer's current-step light (ADR 0070), any future indicator of what is sounding | heard | These say what is sounding now. |
| MIDI Monitor position column | heard, at the event's own host time (rule 3.2) | The column says where in the song the message happened. |
| Recording preview (the growing take's right edge) | heard | The performer plays to what is heard. |
| Edits made "at the playhead" while playing (step entry, tempo edit at the playhead, slice placement, zoom anchor) | heard | The user aims at what is seen and heard. |
| MIDI note sending, clock and transport sending (ADR 0043) | render, through the applied records | Sending must land on time against the device clock; ADR 0043 already adds `A` and the presentation map, so its deadlines meet the heard position by construction. |
| Recording placement: the latch, punch on the fly's start, the MIDI take's end, lap counts | render | These place material through their own alignment (ADR 0015, 0016, 0020, 0069). This record changes no placed value. |
| Automation playback (stage read positions) | render, per ADR 0058 P.4 and P.5 | ADR 0058 owns where each stage reads. |
| Automation writing: stamps, run breaks, the pass start | render, per ADR 0058 P.8 | The stamps come from the engine. The pass start is the render position where the pass began (rule 4.2). |
| Plug-in transport info (`transport_at`) | render | A plug-in processes the block being rendered. |

1. **Meters.** A meter reading is tagged with the output frame of the block it was taken in and with its stage's offset (the strip's fader offset `Δ_f` of ADR 0058 P.5, or `A` for the main and master meters). It is shown once the presented frame reaches the tagged frame plus `A` minus the stage's offset, plus the device output delay included in the presented frame. The interface keeps a bounded queue of readings: up to 64, with the oldest dropped. Because the rule works in frames, it holds while stopped too, when input monitoring renders. Until ADR 0058 A1 exposes `Δ_f` per strip, `Δ_f` is 0, so a latent strip's meter shows late by its own latency (Limits L7).
2. **The MIDI Monitor.** A row's position is the heard position at the row's `host_ns`: arrival for inputs, send time for outputs (`player/monitor.rs:36-54`). It is evaluated from the newest heard record at or before that host time, advanced by the elapsed host time at that record's rate, and never carried past a jump that record does not cover. A row outside the kept records shows the wall clock, as a stopped row does now.

### 4. Agreement with ADR 0043 and ADR 0058

1. **ADR 0043.** For a position `S` with output delay 0, the heard position at the sender's deadline `H(S) = P(R(S)) + A/Fs` is `S`, within one output frame. A clock tick therefore goes out as the playhead crosses its beat. Per-port output delay moves the send, never the playhead. Sync scheduling keeps the render reference and is unchanged.
2. **ADR 0058.** ADR 0058 owns every stage's read position, the write stamps, the pass floor, and Touch and Latch. This record changes none of them. Two clarifications follow from this record:
   - P.8's "the drawn playhead position where the pass began" is read as **the render position where the pass began**. This is the value it had when ADR 0058 was accepted. With the heard position, the floor would admit stamps from before the place where play began, which P.15 question 4 refuses.
   - P.15 question 1's decision stands: the written line is drawn at the stamps. Its description changes: a stamp is a stage read position, later on the timeline than the heard position by the latency after that stage (`A − Δ + device delay`). So while a pass runs, **the written line leads the drawn playhead by that amount** instead of trailing it. The line is drawn where the move acted on the audio, which reaches the ear slightly later.
   - At any instant, the heard position is at or before every read position on Main's path, because each stage's `Δ` is at most `A`.
3. A one-line cross-reference to this record goes into ADR 0058 P.8 and P.11 when installment H2 lands. It is left out of this record's branch so that branch does not edit a record another branch is building against.

### 5. What the user sees

1. **Audio Devices: an Output latency line** beside the Calibration line, read-only and in the same dim text style. Its forms:
   - reported: "12.4 ms: 5.3 ms reported by the driver + 7.1 ms plug-in delay compensation. The playhead follows what you hear."
   - partial: "≥ 7.1 ms: this audio system reports its buffer but not the device's own latency, so the playhead may run slightly ahead of the sound."
   - not included: "7.1 ms plug-in delay compensation; output latency not reported by this audio system, so the playhead may run ahead of the sound by it."
   - When a loop calibration exists, it adds: "Measure times the round trip; it does not separate output from input and is not used here."
   - While approximate (rule 2.4), it adds: "(estimating: audio timing not settled)".
   No figure is ever labeled measured.
2. **No manual trim** (question 1).
3. **Nothing in the transport bar.** The playhead itself is the surface.
4. **The user guide** says that the playhead shows what is heard and lags a click on the ruler only through the hold of rules 2.7 and 2.8.

### 6. Recording and input latency: the boundary

Input latency is the mirror question, and it is out of scope. Recording placement is owned by ADR 0016 (input stamps carry the measured loop), ADR 0015 (input alignment), ADR 0020 (a print at `R − (C + I)`) and ADR 0069 (punch). This record keeps every value those paths read, under the name `render_position`. It notes one item for their owners. Punch in on the fly reads the published position today (`recording.rs:156`) as the take's start, so whether the drawn start of a punch on the fly should be the heard position belongs to ADR 0069, not here.

## Tests (device-free: fake backends with scripted stamps, stepped host clocks)

- `heard_position_subtracts_compensation_and_reported_output_latency`: fake output stamps with a 256-frame output delay, `A` = 1,636 at 48 kHz, played from 0. At host time `t`, the heard position equals the render position at the presented frame minus 1,636. #788's own reproduction: a click through a path with known latency is heard under the published heard position at the host time its first sample is presented, to the frame.
- `heard_position_walks_back_across_a_loop_wrap`: the loop `[48,000, 96,000)`, `A` = 4,800. For one latency after the wrap, the heard position reads the end of the previous lap.
- `heard_position_holds_at_a_start_until_the_start_is_heard` and `heard_position_jumps_to_a_locate_target_and_holds_until_it_is_heard`.
- `heard_position_never_moves_backward_between_jumps_under_a_refit`: a scripted stamp step backward.
- `heard_position_follows_the_compensation_of_the_rendered_sample`: Low Latency on and off during play; also more than 16 changes inside one window.
- `heard_position_without_a_presentation_map_uses_the_reported_figure_and_is_approximate`, and `heard_position_without_a_reported_figure_subtracts_compensation_only`.
- `heard_position_keeps_bar_and_beat_across_a_tempo_reanchor`: ADR 0066's 120 to 60 BPM example with `A` = 4,800. Bars-Beats is continuous at every presented frame.
- `heard_position_restarts_on_a_new_stream_generation`: a device change and a buffer-size change.
- `heard_position_at_half_speed_walks_back_compensation_at_the_segment_rate`.
- `sync_deadline_maps_back_to_its_position` (ADR 0043 agreement, rule 4.1).
- `placement_readers_read_the_render_position`: punch on the fly, the MIDI take's end and the write pass's start, unchanged by `A` and the output delay.
- `meters_show_a_reading_when_its_audio_is_heard` and `midi_monitor_rows_show_the_heard_position_at_their_host_time`.
- `output_latency_line_states_its_source`: reported, partial, not included, calibrated loop present, approximate.

Each new test carries a negative control, as the builder runbook requires.

## Installments

- **H1 (playback):** rules 1 and 2. The heard record is computed and published, the cross-epoch lookup and the `A` ring are added, and the backends declare provenance. No reader changes. Tests 1 to 9 and the sync agreement test.
- **H2 (ui-studio):** `engine.transport.position` becomes the heard position, and `render_position` is added and taken by the placement readers. Display readers as listed in section 3, plus the tempo-map generations of rule 2.11. Test `placement_readers_read_the_render_position`. This installment closes #788's "Done when".
- **H3:** meters (rule 3.1) and the MIDI Monitor (rule 3.2).
- **H4:** the Output latency line (section 5), the user guide text, and the ADR 0058 cross-reference lines.
- **Outside this record:** JACK port latency in stamps (ADR 0021 slice 3). The macOS output figure from `kAudioDevicePropertyLatency` and `kAudioStreamPropertyLatency` (question 2). The WASAPI presentation formula check (L4).

## Known limits

- **L1.** No output figure is measured. The playhead is as good as the backend's report, and the readout says which.
- **L2.** macOS (cpal) counts one buffer only. The playhead leads the sound by the device's and stream's own latency, of unknown size (unverified).
- **L3.** Native JACK, until ADR 0021 slice 3, includes no output delay. The playhead leads by the server's playback latency, which the startup line prints.
- **L4.** Native WASAPI adds `GetStreamLatency` to a position the API documents as already at the speakers. *Hypothesis:* part of the pipeline may be counted twice. The documented alternative is frames written minus the device position, at the position's QPC. `GetDevicePosition` is documented for shared mode only but is read in exclusive mode. The bounded check is one loopback run comparing the two formulas against the measured loop. It belongs to ADR 0016.
- **L5.** The display steps once per callback and is sampled once per interface frame, as today. There is no extrapolation.
- **L6.** More than 64 history segments, or more than 16 `A` changes, inside one latency window hold or use the oldest kept value.
- **L7.** Until ADR 0058 A1 exposes `Δ_f`, a latent strip's meter shows late by its own latency.
- **L8.** `A` is what plug-ins report. A plug-in that misreports its latency moves the heard position by that error, as it moves the audio.
- **L9.** A bare MIDI-out track's external synth adds its own response time, which no figure covers. ADR 0043's per-port output delay is for sync only.

## Questions for the maintainer (defaults chosen by what a musician expects)

1. **A manual output latency trim?** Default: **no.** No measurement can tell the user which number to type, so a trim would be a guess presented as a setting. The partial and not-included cases are fixed at their source (question 2, ADR 0021 slice 3).
2. **Fix the macOS figure at its source** by reading Core Audio's device and stream latency in the cpal path (a small patch to the pinned fork, or a native backend later)? Default: **yes, as its own issue after H2.** Until then the line says "partial".

## Related

- Issue #788; #614 and ADR 0058's amendment of 2026-12-10; ADR 0015 section 6; ADR 0016 section 3 and known issue K31; ADR 0020; ADR 0021 decision 5 and slice 3; ADR 0043 section 5; ADR 0062 B9; ADR 0066; ADR 0069; ADR 0070.
