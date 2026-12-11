<!-- transit-index
title: The playhead shows the heard position: while playing, the playhead, its follow paging and the Bars-Beats and Min:Secs readouts show the timeline position of the audio leaving Main now, found from the output frame the device presents at the callback's host time and walked back through the transport history by the delay compensation of the block presenting that frame; a Start, a running Locate or a tempo re-anchor shows its position until its own frame is heard, and the shown heard frame never moves backward; every other reader, scheduling and placement keep the render position; the output figure is labeled as reported by the driver and not verified, never as measured
-->
# ADR 0072: The playhead shows the heard position

- **Status:** proposed 2026-12-11; **revision 2, 2026-12-11**, after the first judging round (changes listed in "Revision 2" at the end); for judging (issue #788, milestone v0.8.0). Not built.
- **Date:** 2026-12-11
- **Implementation:** not started. Two installments, in the Installments section.
- **Reopen when:** a backend gains an output-only latency measurement (an independent reference clock or an acoustic probe), which would let a figure be labeled verified (rule 2.13); a reader outside section 3's heard list is moved to the heard position (each later item of section 3 is its own change); or a tester reports the playhead visibly off the sound on Main on a backend this record labels as reported by the driver.

## Context

The maintainer's decision on #788 (2026-12-11): "Heard position. Investigate the actual output presentation timeline, including device buffering where measurable, rather than assuming subtracting total PDC alone is sufficient. Scheduling must retain its own correct time reference."

Facts were read at `main` 9dc69e96, and paths are under `crates/`. *Observed* means read in the code or a document. *Inferred* means not checked by a run. *Unverified* means the source was not read.

### 1. One published position, and who reads it (observed)

- The audio thread publishes one position. `Transport::consumed` (`playback/src/player/audio/transport.rs:491-515`) advances the timeline, pushes its segments into `History`, and stores the timeline's position at the next output frame in `Shared::position`, with `Shared::output_frame` and the play state. A start that leads in shows its own position until the frame that presents it (`hold`, `:503-510`, #725). The timeline's position at an output frame is the session position of the render sample the output converter presents there, its lead included; "mix PDC must not be subtracted again" (`playback/src/timeline_map.rs:1-3`).
- The history (`timeline_map.rs:69-96`, `:294-353`) is indexed by output frame and holds at most `SEGMENTS` = 64 segments. A playing segment advances `rate` session samples per output frame (a numerator over a denominator), and while playing one render sample of the mix is one session sample of advance. A loop wrap keeps the transport identity and adds a loop iteration; a Start, a Locate, a Stop and a loop retarget take a new identity. `History::locate` refuses a frame of another identity (`:343-349`).
- The host samples `Player::is_playing` and `Player::position` once per step as one pair (`ui-studio/src/host/drive.rs:458-466`) and publishes it as `engine.transport` (ADR 0062 B9). These are sequential reads, not an atomic snapshot, as B9 states. `StudioApp::position` (`ui-studio/src/lib.rs:745-747`) returns that position while playing and the cursor while stopped.
- Readers of that value. Directly: the arrangement's playhead line and follow paging (`ui-studio/src/arrange.rs:1161`, `:1254-1256`), the clip editor's moving playhead (`clip_editor/draw.rs:322`), the piano roll's playhead and paging (`keys/view.rs:217`), the write pass (`automation/pass.rs:49`), the MIDI Monitor's time column (`midi_monitor.rs:706-710`). Through `position()`: the transport bar's Bars-Beats and Min:Secs readouts (`transport.rs:246-251`), the metronome pulse (`metronome.rs:72`), automation display (`automation.rs:404`, `:678`), the recording preview before the latch (`arrange/recording_preview.rs:12`), punch in on the fly (`host/recording.rs:156`), the MIDI take's end without a live clock (`host/recording.rs:585`), step entry (`keys/step.rs:113`), the clip editor's zoom anchor (`clip_editor/keys.rs:77`), tempo edits at the playhead (`tempo_edit.rs:81`, `:90`), slice placement (`sampler_panel/slices/placement.rs:61`), Rewind and Fast Forward, and `transport.status` (`engine/src/cmd/transport.rs:95`). Split and Paste use the cursor (`actions.rs:284`, `:554`), not the playhead.
- **The defect.** The published position is the render position at the next output frame. It leads the sound on Main by two amounts: Main's delay compensation `A` (the active plan's `engine.latency`), and the device's output delay from that frame to the converter. Subtracting `A` alone would leave the second amount in.

### 2. What the mix does with A (observed)

- **One A per block.** The mix computes the device latency every block (`mix/src/active.rs:652-665`, `tail.rs:276-284`): Main's arrival plus the master inserts, or a slower compensated output path's arrival, whichever is longer, with Main padded to it less its inserts. So Main's audio at a block's output came from `A` render samples earlier, `A` being that block's value. With delay compensation off a strip's latency counts as 0 (`routing.rs:45`), so `A` is the master inserts' latency only, and a latent track sounds later by its own latency.
- **How a change of A reaches the audio.** Each edge into Main reads its strip's delay line through an `EdgeTap` (`mix/src/lib.rs:859-895`). A shorter delay starts at once; a longer one waits until the line holds the delay plus one block of history; either way the edge crossfades from the old age to the new over `XFADE` = 256 render samples (`lib.rs:743`, `:846`). So after an increase of `A` by `d`, Main repeats about `d` render samples of material (crossfaded), and after a decrease it skips `d`. During the crossfade Main is a blend of two ages, and an edge whose line lacks the history keeps the old age until it has it (at most the new delay plus one block).
- **Paths that are not Main's age.** Output paths marked live (cue mixes) keep their own arrival and are not padded to `A` (`mix/src/sink.rs:79`, `tail.rs:276-283`); hardware insert sends flush unaligned (`routing.rs:82`); every other output path of the device is padded to `A` and leaves with Main (ADR 0015 section 6).
- **The metronome** is added to Main after master processing at the block's render position, without delay compensation (`mix/src/active.rs:708-721`; ADR 0027). By reading, its click for a render position is heard `A` render samples before Main's music from that position (*inferred*; no run).
- **A Locate, a Stop, a count-in start and the transport's end** discard the pending block and restart the converter, so the frame a Locate applies at presents the first sample of a fresh render (`playback/src/player/audio.rs:536-560`). The mix's delay lines and plug-ins are not flushed at a Locate (`mix/src/events/engine.rs:296-308`), so the first `A` render samples after it still carry audio from before the target.

### 3. What each audio backend reports about output delay (observed in code; API documents read where cited)

Every backend hands the Player a `Stamp` per block (`audio-backend/src/time.rs:12-29`). For an output stream, `backend_frame_ns` is the backend's claim of when the block's first frame is presented, and `backend_frame_ns − backend_callback_ns` is the output delay it claims for that block. The device clock fit (`playback/src/device_clock.rs`) fits those stamps; `host_to_frame` (`:287-292`) maps a host time to the output frame presented then. So the presentation map carries whatever output delay each backend's stamps include. A stamp's `quality` can read Measured under a loop calibration; that describes the loop's bound, and the output's presentation time stays as the backend claimed it (`audio-wasapi/src/render_loop.rs:174-178`).

| Backend | Output frame time in the stamp | What the API documents, as read |
|---|---|---|
| Native ASIO | the buffer-switch time plus the driver's output latency from `getLatencies` (`audio-asio/src/engine.rs:560-563`) | Unverified: the SDK documents were not opened. Known issue K31 measured the driver's input plus output figures against a round-trip loop within 1 to 5 frames on one interface at 48 kHz; a round trip does not separate output from input. |
| Native WASAPI (shared and exclusive) | the QPC of `IAudioClock2::GetDevicePosition`, plus the current padding, plus `GetStreamLatency` (`audio-wasapi/src/render_loop.rs:181-190`, `com.rs:704-721`) | The device position is documented as the sample "currently playing through the speakers", and `GetStreamLatency` as "the maximum latency for the current stream"; whether adding it counts part of the pipeline twice is unresolved (L3). `GetDevicePosition` is documented for shared mode; the backend reads it in exclusive mode too. |
| Native JACK / PipeWire | the cycle start, with no port latency, until ADR 0021 slice 3 adds `playback_latency.max` (`audio-jack/src/engine.rs:433-437`) | Playback latency is documented as the time until data "will reach a port marked with JackPortIsTerminal". |
| cpal, Linux ALSA | the status timestamp plus `snd_pcm_delay` (cpal `src/host/alsa/mod.rs:939-944` at the pinned revision) | The delay is documented as "the overall latency from the write call to the final DAC". |
| cpal, macOS Core Audio | the callback host time plus one buffer, with cpal's own TODO on the delay (`src/host/coreaudio/macos/mod.rs:706-711`) | The device's and stream's latency properties exist; cpal reads neither. |

No source in transit measures output delay alone. The loopback calibration and the hardware insert and External Instrument Measure time a round trip (ADR 0016 section 3, ADR 0015 section 5, ADR 0020), and both native Windows backends apply the measured loop to the input side only (`render_loop.rs:174-178`, `audio-asio/src/engine.rs:533-539`).

Sources read on 2026-12-11: the platform API pages for `IAudioClient::GetStreamLatency`, `IAudioClock::GetPosition` and `IAudioClock2::GetDevicePosition`; the JACK latency API group; the alsa-lib `snd_pcm_delay` page; the platform page for `AVAudioIONode.presentationLatency`. The cpal source is the pinned revision.

### 4. What the other records already say

- **ADR 0043 section 5** schedules each sync deadline at `H_k = P(R(S_k)) + A/Fs + output_delay`. `P` is the presentation map of section 3, so the sender already aims at the time a position is heard on Main.
- **ADR 0058, amendment 2026-12-10** (accepted 2026-12-11; installment A1 on `feat/614-latent-automation-1`) owns every stage's read position, the write stamps and the write pass's floor. P.8 floors a pass at "the drawn playhead position where the pass began", and P.15 question 1 describes the written line as trailing the drawn playhead. This record changes none of it (section 4).
- **ADR 0066** re-anchors the transport at a tempo change during play as a new transport identity, publishes an `AppliedKind::Tempo` record at a boundary frame, and holds the shown position there (rule 1.4). It is not built at 9dc69e96.
- **ADR 0062 B9:** the readouts read one published playing-and-position pair; the recording clock and its live take preview keep their own latch and output-frame clock.

### 5. What the incumbent workstations document

Not established: no incumbent help page read for ADR 0058 or for this record says what the playhead shows against output latency. This record follows the maintainer's decision.

## Decision

### 1. Definitions

1. **Render position.** The transport timeline's session position at an output frame, as `Transport::consumed` publishes it today. Unchanged, and still what `engine.transport.position` and `StudioApp::position` return.
2. **Presented frame `f`.** The output frame the open output stream presents at the callback's host time: `host_to_frame(key, clock_now)` through the fitted clock map of that stream generation. It carries the output delay the backend's stamps include (Context section 3), no more.
3. **The compensation `A(f)`.** The `A` the mix applied to the block whose render sample the converter presents at `f` (rule 2.2). It belongs to the presented frame, never to a sample reached by walking back.
4. **Heard frame `g`.** The output frame that presented the render sample `A(f)` render samples before the one presented at `f`: walk back from `f` through the history's playing segments, counting each segment's frames at its own rate (`frames × rate` render samples), until `A(f)` render samples are counted. `g` is rounded to the nearest output frame.
5. **Heard position.** The session position at `g` (`Segment::session_at`): the timeline position of Main's audio leaving the converter at the callback's host time.
6. **Order.** Within one stream generation, heard records are ordered by their heard frame `g`, an output frame, which no wrap, Locate or tempo change makes go backward. "Backward" means a smaller `g`, never a smaller session position.

### 2. Rules

1. **Where it is computed.** On the audio thread, once per callback in `Transport::consumed`, after the history is updated. Allocation-free and bounded: the walk-back visits at most `SEGMENTS` segments and the `A` ring at most 16 entries.
2. **The `A` ring.** After each mix block the Player reads the mix's `latency` for that block. When it differs from the newest entry, the Player appends `(frame, A)` to a ring of 16 entries, `frame` being the output frame that presents the block's first render sample: the timeline's next output frame plus `Phase::ahead_after(pending, step)` (`player/audio/phase.rs:171-183`, the frame #725 and ADR 0066 rule 1.4 use). That is exact at equal rates and within one output frame at a converted rate. `A(f)` is the newest entry at or before `f`, and entries older than that one are dropped. When the ring is full the oldest entry is dropped; if that leaves no entry at or before `f`, `A(f)` is the oldest entry kept and the record is **approximate**.
3. **A change of `A`.** The heard frame follows `A(f)`, the new value, from the first frame presenting a block mixed with it. An increase by `d` moves `g` back by `d` render samples (the mix repeats that material), and rule 2.5 holds the shown record; a decrease moves `g` forward by `d` (the mix skips it), and the shown record jumps forward. For `XFADE` (256) render samples from that frame, and longer while an edge waits for history (at most the new `A` plus one block), Main blends two ages; the shown position is the new value's, at most `d` from the other age in the blend. This window is the only one in which the heard position does not name a single age of Main's audio.
4. **Without a valid presentation map** (stamps `Invalid`, a fit not converged, the first blocks of a stream, a frame outside the map's window): `f` is the timeline's next output frame minus the newest valid stamp's claimed output delay in frames, or minus nothing when there has been no valid stamp in this stream generation, and the record is approximate.
5. **Never backward.** The record shown keeps its heard frame `g_s`. A newly computed record with `g ≤ g_s` does not replace it; the first one with `g > g_s` does. This covers increases of `A` (rule 2.3) and refits of the clock map. A boundary (rule 2.6) and a new stream generation (rule 2.10) reset `g_s`.
6. **Boundaries: a Start, a running Locate, a tempo re-anchor.** Each is identified by the output frame `B` of its applied record: for a Start, the frame presenting its start (`hold.until`, #725), which covers a start from a stop, a Play while already playing and the end of a count-in; for a running Locate, its frame of application; once ADR 0066's T2 is built, a `Tempo` record's boundary frame. From the callback that applies it, the shown position is the record's position at `B`, until the first callback whose computed `g ≥ B`; from then on rule 2.5 applies, with `g_s` starting at `B`. A position that repeats across laps never releases a boundary; only `g ≥ B` does. After a Locate, `B` presents the first sample of a fresh render (Context section 2), so `g ≥ B` holds exactly when every counted render sample comes after the Locate, and the shown position is exact from then on. A wrap, a speed change and a loop retarget are not boundaries.
7. **Loop wraps.** The heard position follows the history across a wrap: the shown position returns to the loop start when the wrap's frame is heard. A loop shorter than `A` is walked back over as many laps as `A` spans.
8. **Beyond the history.** When the walk-back reaches the start of the history's oldest segment before counting `A(f)` (more than 63 segment boundaries in one latency window, as a very short loop can make), `g` is that segment's first frame and the record is approximate.
9. **Speed.** Each segment's frames count at its own rate, so a speed change inside the window, and half speed, need no special case.
10. **Stream generations.** A device change, a buffer-size change or a reopen is a new `ClockKey` and a new history. The record restarts: rule 2.4 applies until the new map is valid, and `g_s` is cleared. A frame is never mapped through another generation's map.
11. **Publication.** The audio thread writes one heard record per callback into a triple buffer (the `triple_buffer` crate the device clock service already uses, `playback/src/device_clock/service.rs:26-100`): the heard position, the heard frame `g`, playing (the transport's play state in that callback), approximate, the stream generation, and the claimed output delay of the newest valid stamp in nanoseconds. The writer never waits. The host reads the newest record once per step, right after the B9 pair (`refresh_playback`), and stores it as `engine.transport.heard`. `transport.status` gains a `heard_position` field; its `position` is unchanged.
12. **What the host shows.** The heard readers of section 3 show the heard record's position when B9's published playing and the record's playing are both true; the B9 position when B9 says playing and the record does not (the one step in which the two reads straddle a start); the cursor when B9 says stopped, as today. So **Stop and the natural end** show what they show today from the step in which B9 publishes stopped; the last `A` plus output delay of audio is not followed.
13. **Provenance.** Each backend declares how its output stamps know the output delay, and the Audio Devices line shows it (section 5):
    - **reported by the driver, not verified:** the stamp includes the driver's or the API's output figure (native ASIO, native WASAPI, cpal ALSA; native JACK once ADR 0021 slice 3 adds port latency). Nothing in transit checks the figure.
    - **buffer only:** the stamp counts the backend's buffering but not the device's own latency (cpal on macOS).
    - **not reported:** the stamp includes no output delay (native JACK before slice 3).
    - **verified** is reserved for a figure checked by an output-only measurement. No backend declares it, and a loop calibration does not change a declaration.
    Nothing is estimated to fill a gap.

### 3. What reads the heard position in this record, and what does not

The promise covers **Main and every output path padded to `A`** (ADR 0015 section 6). A live cue path is heard earlier than Main by `A` minus its own arrival, a hardware insert send is unaligned, and the click is heard at the presented frame of its own render position (Context section 2). The playhead does not follow those.

**Read the heard position (installment H2)**, through one accessor, `StudioApp::heard_position`, with rule 2.12's choice: the arrangement's playhead line and its follow paging (`arrange.rs:1161`, `:1254-1256`), the clip editor's moving playhead (`clip_editor/draw.rs:322`), the piano roll's playhead and its paging (`keys/view.rs:217`), and the transport bar's Bars-Beats and Min:Secs readouts (`transport.rs:246-251`).

**Keep the render position, unchanged.** They keep reading `engine.transport.position` or `StudioApp::position`, whose meaning does not change:

| Reader | Why it stays |
|---|---|
| MIDI note, clock and transport sending (ADR 0043) | Scheduling keeps its own reference; ADR 0043 already adds `A` and the presentation map. |
| Recording: the latch, the preview of the growing take (with and without the live clock), punch in on the fly, the MIDI take's end, lap counts | ADR 0062 B9 keeps the recording clock and its preview on the latch and output-frame clock; this record changes no placed value and no preview edge. |
| Automation: stage reads, write stamps, the write pass's position, run breaks and floor, a control's displayed value, the drawn lanes | ADR 0058 owns them (section 4). |
| Plug-in transport info | A plug-in processes the block being rendered. |
| The metronome pulse and the step light | The click is not delay-compensated, so Main's heard position would put the pulse `A` behind the click. |
| The MIDI Monitor's time column | A row's heard position needs the history at the row's host time; a separate change. |
| Meters | A separate change, with the rule below. |
| Step entry, tempo edit at the playhead, slice placement, the zoom anchor, Rewind and Fast Forward, `transport.status`'s `position` | Unchanged in this record. Split and Paste use the cursor. |

**Later changes, each its own issue, none part of this record's promise:**
- **Meters.** The rule for that change: a reading taken in the block whose first render sample is presented at output frame `F` (rule 2.2's key), at a stage with `D` render samples of delay still ahead of Main's output (`A` minus the stage's offset, ADR 0058 P.5), is shown at the first callback whose presented frame reaches `F + D × device_rate / (sample_rate × speed)`, the speed being the one in force at `F`. The presented frame already includes the device's output delay, which is not added again.
- **The MIDI Monitor's time column**, at the heard position of each row's host time.
- **The metronome pulse and the step light**, at the render position of the presented frame (device delay only, no `A`), together with whatever is decided about the click's offset from Main (Decisions, item 3).
- **Edits at the playhead** (step entry, tempo edit, slice placement, the zoom anchor) and Rewind and Fast Forward.

### 4. Agreement with ADR 0043 and ADR 0058

1. **ADR 0043.** With `A` constant and no boundary inside one latency window, the frame presented at the sender's deadline `H(S) = P(R(S)) + A/Fs` lies `A` render samples after the frame presenting `R(S)`, so the heard position there is `S`, within one output frame. Sync scheduling is unchanged.
2. **ADR 0058.** This record changes no read position, stamp, floor or rule of ADR 0058 and moves no automation reader. It does change what the playhead is drawn at, which ADR 0058's text calls "the drawn playhead" (P.8, P.11, P.15 questions 1 and 4). What that phrase means once the playhead shows the heard position is ADR 0058's decision, listed under Decisions, item 1. This record claims no order between the heard position and any read position.

### 5. What the user sees

1. **Audio Devices: an Output latency line** beside the Calibration line, read-only, in the same dim text. The device figure is the newest record's claimed output delay (rule 2.11); `A` is shown in milliseconds at the session rate. Its forms:
   - reported by the driver: "Output latency 12.4 ms: 5.3 ms as reported by the driver (not verified) plus 7.1 ms plug-in delay compensation. The playhead follows what Main plays by these figures."
   - buffer only: "Output latency at least 7.1 ms: this audio system reports its buffer but not the device's own latency, so the playhead may run ahead of the sound by that latency."
   - not reported: "Output latency 7.1 ms plug-in delay compensation; this audio system does not report its output latency, so the playhead may run ahead of the sound by it."
   - With a loop calibration stored, it adds: "Measure times the round trip; it does not separate output from input and is not used here."
   - While the record is approximate, it adds: "(estimating: audio timing not settled)".
   No form says measured or verified.
2. **No manual trim** (question 1).
3. **Nothing in the transport bar.** The playhead itself is the surface.
4. **The user guide** says: the playhead and the position readouts show what Main is playing now, as far as the audio system reports its output delay; a click on the ruler while playing moves the playhead at once, and it waits there until the new place is heard; meters, the metronome pulse, automation values and the MIDI Monitor still run slightly ahead of it.

## Tests (device-free: fake backends with scripted stamps, stepped host clocks)

| Test | Installment | Pins |
|---|---|---|
| `heard_position_subtracts_compensation_and_the_stamped_output_delay`: stamps claiming 256 frames of output delay, `A` = 1,636 at 48 kHz; at each callback the heard position is the session position 1,636 render samples before the presented frame's. #788's reproduction: a click through a path of known latency lies under the heard position at the host time its first sample is presented, to the frame | H1 | definitions 2 to 5, rule 2.1 |
| `heard_position_without_a_presentation_map_is_approximate`: with and without an earlier valid stamp | H1 | rule 2.4 |
| `compensation_is_taken_from_the_block_presenting_the_frame`: `A` changes mid-play; frames before the first frame presenting the new block use the old value, and from it the new; a 48 kHz session on a 44.1 kHz device within one output frame | H1 | definition 3, rule 2.2 |
| `a_compensation_increase_holds_the_shown_position_and_a_decrease_jumps_forward`: Low Latency on and off while playing; the hold lasts the increase in render samples, and the jump equals the decrease | H1 | rules 2.3, 2.5 |
| `more_compensation_changes_than_the_ring_holds_mark_the_record_approximate`: 17 changes inside one output delay | H1 | rule 2.2 |
| `heard_position_walks_back_across_a_loop_wrap`: loop `[48,000, 96,000)`, `A` = 4,800; for 4,800 render samples after the wrap the heard position is in the previous lap, and `g` increases throughout while the session position drops at the wrap | H1 | rules 2.5, 2.7, definition 6 |
| `a_loop_shorter_than_the_compensation_walks_back_over_several_laps`: a loop of 1,000 samples, `A` = 4,800 | H1 | rule 2.7 |
| `heard_position_beyond_the_kept_history_is_approximate`: a loop of 50 samples, `A` = 4,800 | H1 | rule 2.8 |
| `a_start_shows_its_position_until_its_frame_is_heard`: from a stop, while already playing, at the end of a count-in; at equal and converted rates | H1 | rule 2.6 |
| `a_running_locate_is_released_by_its_frame_not_its_position`: two Locates to the same position one lap apart; each releases at the first callback with `g ≥ B`, and the first `A` render samples after `B` (audio from before the Locate, still in the delay lines) never show | H1 | rule 2.6 |
| `the_shown_heard_frame_never_decreases_under_a_refit`: a scripted stamp step backward | H1 | rule 2.5 |
| `a_speed_change_inside_the_window_walks_back_at_each_segment_rate`: speed 1 to 0.5 inside one latency window, and steady half speed | H1 | rule 2.9 |
| `a_new_stream_generation_restarts_the_heard_record`: a device change and a buffer-size change | H1 | rule 2.10 |
| `with_compensation_off_the_heard_position_trails_by_the_master_inserts_only` | H1 | Context section 2, definition 3 |
| `sync_deadline_maps_back_to_its_position` | H1 | section 4.1 |
| `the_heard_record_is_computed_and_published_without_allocating`: through the callback, in the style of `playback/tests/publication_contract.rs` | H1 | rules 2.1, 2.11 |
| `each_backend_declares_its_output_provenance`: native ASIO, native WASAPI and cpal ALSA reported by the driver; cpal macOS buffer only; native JACK not reported; none verified | H1 | rule 2.13 |
| `the_playhead_and_position_readouts_read_the_heard_record`: a scripted Player whose heard and render positions differ; the five sites of section 3 draw and print the heard one | H2 | section 3, rule 2.12 |
| `every_other_reader_keeps_the_render_position`: the same Player; the recording preview, punch on the fly, the MIDI take's end, the write pass, automation display, the metronome pulse, the MIDI Monitor, step entry, tempo edit, slice placement, Rewind and `transport.status`'s `position` read the render position | H2 | section 3 |
| `the_host_shows_the_render_position_until_a_playing_heard_record_arrives` and `a_stop_and_a_natural_end_show_the_cursor_at_once` | H2 | rule 2.12 |
| `output_latency_line_states_its_source`: each form of section 5.1, with a calibration stored, and approximate; no form contains "measured" or "verified" | H2 | rule 2.13, section 5 |

Each new test carries a negative control, as the builder runbook requires.

## Installments

Each lands alone with the full suite.

- **H1 (playback, audio backends):** rules 2.1 to 2.11 and the declarations of rule 2.13: the `A` ring, the walk-back, the boundaries, the order, the triple-buffer publication and each backend's provenance. No interface reader changes, so nothing a user sees changes. The H1 tests.
- **H2 (ui-studio, user guide):** `engine.transport.heard`, `StudioApp::heard_position` and rule 2.12; the five sites of section 3 switch together, and the Output latency line (section 5) lands in the same step, so the playhead never moves without its source shown; the user guide text. The H2 tests. This closes #788's "Done when".
- **Outside this record:** the later changes of section 3; JACK port latency (ADR 0021 slice 3); the macOS figure (question 2); the WASAPI formula check (L3).

## Known limits

- **L1.** No output figure is verified. The playhead is as good as the backend's report, and the line says which kind it is.
- **L2.** macOS (cpal) counts one buffer only, and native JACK until ADR 0021 slice 3 counts none: the playhead leads the sound by the latency not reported (size unverified).
- **L3.** Native WASAPI adds `GetStreamLatency` to a position the API documents as already at the speakers. *Hypothesis:* part of the pipeline may be counted twice. The bounded check is one loopback run comparing the two formulas against the measured loop; it belongs to ADR 0016. Until then the figure is labeled as reported by the driver, not verified.
- **L4.** For `XFADE` render samples after a change of `A` (longer while an edge waits for history), Main blends two ages and the shown position names the newer value's (rule 2.3).
- **L5.** The display steps once per callback and is read once per interface step. There is no extrapolation.
- **L6.** `A` is what plug-ins report. A plug-in that misreports its latency moves the heard position by that error, as it moves the audio.
- **L7.** Meters, the metronome pulse, the step light, automation values and the MIDI Monitor stay on the render position, ahead of the playhead by `A` plus the output delay (section 3).

## Questions for the maintainer (defaults chosen by what a musician expects)

1. **A manual output latency trim?** Default: **no.** No measurement can tell the user which number to type, so a trim would be a guess presented as a setting.
2. **Fix the macOS figure at its source** by reading Core Audio's device and stream latency in the cpal path? Default: **yes, as its own issue after H2.** Until then the line says "buffer only".

## Decisions for the coordinator

1. **What ADR 0058's "drawn playhead" means once the playhead shows the heard position** (P.8's pass floor; P.15 questions 1 and 4). ADR 0058 owns the answer, and installment A1 is being built against it. Two readings:
   - **(a) The value the write pass reads today**, the render position where the pass began (`automation/pass.rs:49`); nothing in A1 changes. What a musician sees: the written ride begins a little to the right of where the playhead was drawn when the control was grabbed, by `A` plus the output delay; hand movement in that span is not kept, as P.8 already says of the first `Δ`.
   - **(b) The heard position where the pass began.** What a musician sees: the ride begins under the drawn playhead, holding the control's value there, and moves made at once are kept from that place. The write pass reads `engine.transport.heard` for its floor: an A1 code change after H2.
   Either way P.15 question 1's description "trails the drawn playhead" stops being true in steady play: the written line is drawn at stage read positions, which are later than the heard position by `A` minus the stage's offset plus the output delay, so it runs slightly ahead of the drawn playhead. ADR 0058's text needs a line in either case; this record's branch does not edit it.
2. **The other display readers stay on the render position after H2** (section 3, L7), so the automation lanes' displayed value, the metronome pulse and the meters run ahead of the playhead by `A` plus the output delay. Accept this for v0.8.0, or require some of section 3's later changes before v0.8.0.
3. **The click leads Main's music by `A`** (Context section 2: the click is added after master processing at the render position, without delay compensation; *inferred* by reading, not run). With 50 ms of plug-in delay on a track, the click would be heard about 50 ms before the beat it marks in the music. It is a defect in its own code path, found while checking this record: a task line on #788 or its own issue.

## Related

- Issue #788; #614 and ADR 0058's amendment of 2026-12-10; ADR 0015 section 6; ADR 0016 section 3 and known issue K31; ADR 0020; ADR 0021 decision 5 and slice 3; ADR 0027; ADR 0043 section 5; ADR 0062 B9; ADR 0066; ADR 0069.

## Revision 2 (2026-12-11), after the first judging round

1. **`A` across a change** (finding 1): `A` is the value of the block presenting the frame, not of the sample reached, so the lookup is no longer circular; the mix's tap behavior is stated (Context section 2) and the blend window named (rule 2.3, L4). The unsettled state is gone, because a block's own `A` is always the value the mix applied.
2. **Order and boundaries** (finding 2): records are ordered by heard output frame (definition 6), so wraps and tempo changes no longer conflict with "never backward"; a Start, a Locate and a tempo re-anchor release at their applied record's frame `B` (rule 2.6). The retained tempo maps are removed: a re-anchor is a boundary.
3. **Live cues and direct outputs** (finding 3): the promise is Main and the outputs padded to `A` (section 3); the earlier reopen condition about live cues is removed.
4. **Metronome** (finding 4): the pulse and the step light stay on the render position; the click's offset from Main is Decisions item 3.
5. **Meters** (finding 5): out of this record; the later change's rule is stated in device frames with one conversion (section 3).
6. **Recording** (finding 6): every recording reader, the preview included, stays on B9's clock (section 3); the deferral to ADR 0069 is removed.
7. **Automation** (finding 7): ADR 0058 is no longer reinterpreted; the meaning of its "drawn playhead" is Decisions item 1; the claim that the heard position is at or before every read position is removed.
8. **MIDI Monitor** (finding 8): its time column stays as it is; the improvement is a later change.
9. **Provenance** (finding 9): the labels say what transit knows: reported by the driver, not verified; buffer only; not reported; verified reserved (rule 2.13, section 5).
10. **The note:** the publication is one triple-buffer record (rule 2.11), with the host's rule for straddled reads (rule 2.12); `position()` keeps its meaning, so no other reader is reclassified and Split and Paste stay on the cursor; Stop and the natural end are stated (rule 2.12); tests added for loops shorter than `A`, speed changes inside the window, history exhaustion and allocation; two installments, with the provenance line in the same landing as the playhead.
