# Audio benchmarks

The harness behind the gate of [ADR 0016](../adr/0016-native-wasapi-backend.md) (section 5). It lives in
`tools/audio-bench` and runs through `cargo xtask audio-bench`. It drives a backend through the
`transit-audio-backend` trait only, so the cpal and native backends are
measured by identical code, and by host time only.

Hardware numbers are notes, never CI gates. Fake-device results prove the harness logic, not any
hardware (see `../contributing/evidence/hardware-and-ci.md`). The fake mode runs inside `cargo xtask ci`.

- [2026-11-15: Macro Oscillator sound-quality audit](2026-11-15-macro-oscillator-sound-quality-audit.md) — first and second passes: classified fold/shift components, engine references with clamp limits, isolated truncation and control/envelope measurements; no decision.
- [2026-11-16: band-limited reader cost by rate ratio](2026-11-16-resampling-reader-cost-by-rate-ratio.md) — reader alone and clip path at q 0.5 to 32 against the ADR 0056 budget; over budget above about q 1.06 (#726).
- [2026-12-10: Macro Oscillator live modulation cost](2026-12-10-macro-oscillator-live-modulation-cost.md) — the knob markers' per-block fold and copy, before and after #653, interleaved; not measurable above the noise.
- [2026-12-10: Multiband Dynamics cost](2026-12-10-multiband-dynamics-cost.md) — stereo at 48 kHz against the Compressor/Limiter: 3.37 times, inside ADR 0053's target of four (#448).

## What each record decided

A benchmark is only worth keeping if something followed from it. Each row names the question, the decision, and where that decision lives.

| Date | Hardware | Question | Decision | Where it lives |
| --- | --- | --- | --- | --- |
| 2026-10-22 | Ryzen 9 5900X, Focusrite Scarlett 2i2 | How much latency do WASAPI shared, exclusive and ASIO add on this interface? | The roughly 248 ms shared-mode round trip is the Windows shared path through the driver, not the backend; the same cable over the interface's ASIO driver is 23 ms, so tracking latency on Windows is exclusive mode or ASIO, which is why transit has a native WASAPI exclusive path and a native ASIO backend. | [ADR 0016](../adr/0016-native-wasapi-backend.md) slice (e); [known issues](../known-issues/README.md) K24, K26 |
| 2026-10-22 | Ryzen 9 5900X, TASCAM Model 12 | Do the shared, exclusive and ASIO paths hold on a mixer-style USB interface? | The opposite of the Scarlett: shared is fast (60 to 73 ms) and exclusive slow (about 275 ms), so exclusive-mode latency is a property of the driver, not of WASAPI. transit therefore opens shared by default, offers exclusive as a checkbox, and steps down to shared when an exclusive open fails; the unit's silent-return quirk became a tracked issue. | [ADR 0016](../adr/0016-native-wasapi-backend.md); [known issues](../known-issues/README.md) K27, K31 |
| 2026-10-23 | Ryzen 9 5900X, Focusrite Scarlett 2i2 (ASIO) | Do the driver-reported latencies match the measured click round trip? | Measure by sample position and show the driver figure beside it, not in place of it. | [Known issue](../known-issues/README.md) K31 |
| 2026-10-24 | Ryzen 9 5900X, Behringer Model D over the TASCAM Model 12 and the Scarlett | How late does a hardware synth's audio arrive after a MIDI note is sent? | Onset latency is measurable and repeatable; the bench limits it exposed were fixed. | Issue #71; [ADR 0020](../adr/0020-external-instrument-device.md) |
| 2026-10-24 | Ryzen 9 5900X, Behringer Model D on the Scarlett (ASIO) | If every note is sent early by the measured latency, do onsets land on the grid? | Yes at 64 and 128 frames with the measured compensation; a deliberately wrong value misses, as the control predicted. | Issue #71; [ADR 0020](../adr/0020-external-instrument-device.md) |
| 2026-10-24 | Ryzen 9 5900X, Behringer Model D on the Scarlett (native ASIO) | Which latency does the External Instrument Measure store, and where does a note land? | The stored value includes the input ring backlog, so the Measure refuses a run during which the backlog changed; the backlog became zero by construction. | [ADR 0020](../adr/0020-external-instrument-device.md); known issue K22 (closed, #88) |
| 2026-10-27 | Ryzen 9 5900X, no audio device | Do render workers beat the serial renderer at engine level? | Not a decision: dev-machine numbers only. They sized the fixture and led to the spin-wait fix in the worker finish. | [record](2026-10-27-ryzen-5900x-render-workers-serial-vs-pool.md); [ADR 0029](../adr/0029-strip-job-slots.md) |
| 2026-10-28 | Ryzen 9 5900X, Focusrite Scarlett through the device callback | Do render workers hold up against serial through the real device? | Serial stayed the default at first, pending the inline bound and per-strip diagnostics; superseded on 2026-10-29 when the workers became the default. | [ADR 0029](../adr/0029-strip-job-slots.md); issues #124, #168, #169, #172 |
| 2026-10-28/29 | Ryzen 9 5900X, Focusrite Scarlett at 64 frames | Does the pool survive eight hours of recording with a hardware synth over MIDI? | It did, which with gate 6 made the render workers the default. This record has no file here; it is the closing comment on issue #130. | [Issue #130](https://github.com/transit-audio/transit/issues/130); [ADR 0029](../adr/0029-strip-job-slots.md) |
| 2026-10-29 | Ryzen 9 5900X, Focusrite Scarlett 2i2 (native ASIO) | Does a session with a sidechain key keep the workers' benefit through the dependency graph? | Yes: the keyed plan through the graph lands where the unkeyed pool rows did (64: 364 over budget vs 14,388 serial; 128: 14 vs 107), the compressor never missed its key; the two gates it waited on, the gain-reduction regression #179 and DSP equivalence under seeded stall schedules #210, passed, and the keyed default flipped in v0.4.1. | [record](2026-10-29-scarlett-keyed-session-graph-vs-serial.md); ADR 0029 amendment, #174, #179, #210 |
| 2026-10-30 | Ryzen 9 5900X, no audio device | What does one Macro Oscillator voice cost per host block? | Not a decision: the budget racks start from. 5 to 70 us per 256-frame block at 48 kHz (median 28 us, 0.5% of one core; Modal the dearest at 1.3%), linear in the voices sounding; a free voice costs nothing. | [crate README](../../crates/macro-osc/README.md#render-cost-per-voice); [ADR 0033](../adr/0033-built-in-instruments-mutable-instruments-port.md) note, #196 |
| 2026-11-03 | No hardware (a design decision) | How does transit follow and send hardware MIDI transport and clock? | Not a measurement. One selected MIDI input follows transport and optionally 24-ppqn clock, with the tempo filtered from tick-count phase and a visible lock or freewheel state; each output sends Clock, Transport and Song Position against device-clock deadlines; preferences are per machine; four gated slices and a hardware loopback diagnostic decide when it ships. Amended through 2026-12 with the sync settings surface and rulings on faults, reopen, retained position and stopped-source Stop. Send and follow are in v0.8.0. | [ADR 0043](../adr/0043-hardware-sync-transport-and-clock.md); #93, #183, #320, #733 |
| 2026-11-07 | Ryzen 9 5900X, Focusrite Scarlett 2i2 (ASIO) | Does loading and releasing the driver, or leaving it unreleased at process exit, disturb the interface while desktop audio plays? | No, in 11 clean cycles and one abandoned load. The 2026-11-07 incidents needed a second process loading the driver while transit streamed through it, so the fix removes every load made only to list devices, and no known-issues entry was added. | [record](2026-11-07-ryzen-5900x-scarlett-2i2-asio-load-release.md); issue #363 |
| 2026-11-07 | Ryzen 9 5900X, Windows audio endpoints (Focusrite Scarlett 2i2, TASCAM Model 12, onboard and virtual devices) | Does the native WASAPI enumerator list the same endpoints, defaults, buffer sizes and sample rates as cpal? | Yes: the same six outputs and three inputs, the same defaults, buffer sizes and rates (only the input order differs), so Windows could open audio through native WASAPI or native ASIO only, with no cpal fallback. | [record](../contributing/evidence/2026-11-07-cpal-native-wasapi-name-equality.md); [ADR 0046](../adr/0046-retire-cpal-from-windows-builds.md) slice 3; K111 |
| 2026-11-12 | Windows reference machine, no audio device | Can every gain the mixer applies be evaluated per sample from its closed form and stay inside the cost budget? | Yes in design, with one measured fallback. Every gain is a pure function of the session snapshot and the timeline sample, so a block is only a loop bound and the output does not depend on block size. The per-sample conversion missed its cost budget at the first slice, so the fader stage steps geometrically in f64, anchored (decision 17); each slice measures its own budget with the render benchmark. Amended 2026-12-08 for the stepped stage and send levels, and for solo through folders and VCAs. | [ADR 0058](../adr/0058-one-gain-path-for-the-mixer.md) (Measured figures); #501, #608, #609, #610, #526 |
| 2026-11-15 | Ryzen 9 5900X, no audio device | What signal-quality limits does the Macro Oscillator show through the played instrument, before any rendering change? | Not a decision: an audit that classifies the observed components as alias, partial or floor, with engine references and clamp limits, and it says where the first slice (#715) and the quality work (#716) start. | [record](2026-11-15-macro-oscillator-sound-quality-audit.md); #716, #715 |
| 2026-11-16 | No hardware (a design decision) | What is the truth for starts, stops, recording and the real-time render? | Not a measurement. One typed transport phase: every Player request is a tracked fact until retired, transport changes are admitted synchronously, engine guards read named capabilities, the record start publishes its stage through its ticket, and status text is arbitrated per transition. It lands before hardware sync slice 1 and the code stays out of the window types. Ruled 2026-12-11: low-latency options wait until sync is allowed. | [ADR 0062](../adr/0062-session-host.md); #739 |
| 2026-11-16 | Ryzen 9 5900X, no audio device | What does the band-limited reader cost by rate ratio, against the ADR 0056 budget of max(1, q/2) percent of one core? | Not yet a decision: the reader alone is over budget above about q 1.06 (10.70% against 8.23% at q 16.47, 20.87% against 16% at q 32) and the clip path from q 1.0595 up. #726 brings both inside the budget or amends it with the measured figure; it blocks #605. | [record](2026-11-16-resampling-reader-cost-by-rate-ratio.md); [ADR 0056](../adr/0056-audio-clip-editor.md) decision 8.8; #726, #605 |
| 2026-11-26 | Ryzen 9 5900X, no audio device (a fake device in tests) | At a device rate other than the session's, can a hardware insert or External Instrument measurement stay sample-aligned when the device later runs at another rate, and what happens at the session's own rate? | The part of the round trip that comes from rate conversion is recomputed for the rate in use on a paired device at 1x. At equal rates the input keeps the ordinary read and the converter term is 0, and the "timing changed" hint never shows. A measurement used at another rate than it was taken at still says "measure again at this rate", because the interface's own delay can change with the rate, which no fake device can show. | [ADR 0015](../adr/0015-io-routing-abstraction.md) decision 11; [known issue](../known-issues/entries/issue-709.md); #709 |
| 2026-11-26 | No hardware (a design decision) | Where does an audio clip start, and what is kept, when audio plays during a record count-in? | Not a measurement: a decision for work not built yet. An audio clip's start trim may reach its file start, into the pre-count zone, and audio played during the count-in is kept in the take's file before the clip's start. | [ADR 0052](../adr/0052-pre-count-zone.md) decision 18; #442 |
| 2026-11-26 | No hardware (a design decision) | How does an audio clip carry its own tempo and follow the project tempo? | Not a measurement: a decision for work not built yet. An audio clip stores its original tempo, Follow Tempo is off on every import, the first visible cut ships Beats and Re-Pitch, and Smooth waits for a listening verdict. | [ADR 0063](../adr/0063-clip-tempo-and-follow-tempo.md); #336 |
| 2026-11-26 | No hardware (a design decision) | Where may a split or start-trimmed stretched clip keep its place in the file, and what bounds a clip's start? | Not a measurement. A clip reads its source through one mapping with an anchor; the normal form that folds the anchor into the offset applies to fixed-rate clips, and the signed start bound is about what the mapping can represent, not where audio may be placed. Built in v0.7.6 (the `clip_anchor` need). | [ADR 0056](../adr/0056-audio-clip-editor.md) decision 5, amended at slice 1; #554 |
| 2026-11-26 | No hardware (a design decision) | What MIDI devices should help artists find progressions and melodies, and what does the MIDI effect host guarantee them? | Not a measurement. One Chord device, an Arpeggiator locked to the song grid and a centered Humanize with a stored seed; Stop ends everything a device holds; a MIDI effect can report latency for delay compensation; a chain edit ends the track's notes and lifts the pedal; a block's new notes per effect are capped at 384. Amended 2026-11-27 to build hosting first (ADR 0064). The host parts shipped in v0.7.6; the devices are not built yet. | [ADR 0057](../adr/0057-midi-devices-chord-arpeggiator-humanize.md); #671 |
| 2026-11-26 | No hardware (a design decision) | What happens to a note or a sustain pedal press when an instrument refuses events or a plug-in call fails? | Not a measurement. One ownership rule from the mix down to every instrument adapter: accepting a note-on or a pedal press reserves its release, starts may be refused and owned releases never; a hosted instrument that reports a processing error is silent until Stop. Shipped in v0.7.6 for the built-in instruments and hosted VST3 and CLAP instruments. | [ADR 0059](../adr/0059-midi-event-delivery-under-refusal.md) |
| 2026-11-27 | No hardware (a design decision) | How does a hosted VST3 or CLAP plug-in's note output reach an instrument? | Not a measurement. A plug-in qualifies by capability (any note output transit can read), whatever its category; the scan probes each class in a child process of its own, so a probe that fails never removes a listing; a hosted stage runs in the MIDI effect chain under ADR 0057's host guarantees. Groundwork shipped in v0.7.6 with no menu. | [ADR 0064](../adr/0064-hosted-midi-plug-ins-in-the-midi-effect-chain.md); #671 |
| 2026-11-27 | No hardware (a design decision) | How does one track's MIDI drive instruments on other tracks? | Not a measurement. A destination instrument track takes its MIDI from one source track, after the source's MIDI effect chain; one source feeds any number of destinations; a routed destination sounds while armed or while its saved Listen switch is on. External ports follow in their own record. The model and commands shipped in v0.7.6 with no menu. | [ADR 0065](../adr/0065-midi-routing-between-tracks.md); #671 |
| 2026-12-06 | No hardware (a design decision) | How does the Sampler's voice read its source at high pitch steps without aliasing, and what limits it? | Not a measurement. Four prepared octave levels per zone, bounded reads and a step limit of 32 with visible notices; quality and CPU ceilings are measured gates, prepared-storage budgets are configurable with atomic admission, and the initial load is acknowledged. Slices P and S1 are in v0.8.0; the rest follows. | [ADR 0061](../adr/0061-sampler-voice-reader.md); #605 |
| 2026-12-07 | Ryzen 9 5900X, no audio device | What does the Resonator's shaper per voice add to one instance's cost per host block? | Not a decision: the cost the amendment accepted. A median 6% to 13% more per 256-frame block at 48 and 44.1 kHz, shaper off or on (up to 1.45 times and 68 us in the worst cell); at four voices with the shaper on and sixteen rows, 3.7% of one core's block at 48 kHz and 4.0% at 44.1 kHz; no model exceeds 4.9%. Measured on a loaded machine, so single cells under about 10% are noise. | [ADR 0033](../adr/0033-built-in-instruments-mutable-instruments-port.md) amendment 2026-12-07 (decision 8), #780 |
| 2026-12-09 | No hardware (a design decision) | What does a tempo change during play do to the playhead and to what is sounding? | Not a measurement. The transport re-anchors at the block boundary, so the playhead keeps its musical position and only the rate changes; a track running in samples plays on in its own time until the next jump; nothing is discarded or reset; a tempo-map change is refused while a take is engaged or a real-time render runs. | [ADR 0066](../adr/0066-a-tempo-change-during-play-keeps-the-beat.md); #784 |
| 2026-12-10 | Ryzen 9 5900X, no audio device | What do the knob markers' live modulation (#653) cost the Macro Oscillator per host block? | Not a decision: the cost the feature adds. Not measurable above the noise at four voices, sixteen rows and the shaper on (best minimum 103.21 us before, 101.38 us after, 102.32 us with the per-block copy, about 1.9% of one core at 48 kHz); nothing allocates or locks. | [record](2026-12-10-macro-oscillator-live-modulation-cost.md); #653 |
| 2026-12-10 | Ryzen 9 5900X, no audio device | Is Multiband Dynamics inside ADR 0053's CPU target (at most four times the Compressor/Limiter, stereo at 48 kHz)? | Yes: 1.023% against 0.304% of one core, 3.37 times, measured interleaved on a loaded machine. The exact per-sample gain conversion of ADR 0055 stays; no fast variant is needed. With a gliding crossover's coefficients recomputed every sample (ADR 0053 amendment, slice 1), a continuous sweep of both crossovers costs about 1.25 times the device at rest. | [record](2026-12-10-multiband-dynamics-cost.md); [ADR 0053](../adr/0053-multiband-dynamics.md) decision 11; #448 |
| 2026-12-10 | No hardware (a design decision) | What does the audio clip editor look like, and when does it follow the playhead? | Not a measurement. The Editor pane's header strip, property column and waveform stack are specified at the default and minimum heights at 1.0 and 1.5 scaling, with every state and gesture and its keyboard route. The editor follows the playhead only while it plays inside the open clip, as the piano roll does. No model, mapping or render change. | [ADR 0067](../adr/0067-audio-clip-editor-surface.md) (amends [ADR 0056](../adr/0056-audio-clip-editor.md)); #515 |
| 2026-12-10 | No hardware (a design decision) | How does an instrument with several outputs reach the mixer? | Not a measurement. An extra output bus feeds an aux track chosen in that track's input picker, one source per track and no channel matrix, the shape ADR 0065 uses for MIDI. | [ADR 0068](../adr/0068-multi-output-instruments.md); #365 |
| 2026-12-10 | No hardware (a design decision) | How does a musician punch out while recording, and punch in over a range? | Not a measurement. Record during a take punches out and playback continues; an Autopunch range of its own on the ruler, beside the cycle range, limits what a pass places. The whole pass is captured and the range decides what is heard, so the lead-in and the tail stay hidden in the take. | [ADR 0069](../adr/0069-punch-recording.md); #745 |
| 2026-12-10 | No hardware (a design decision) | What is a step sequencer clip, and how does it become notes? | Not a measurement. A MIDI clip holds either notes or a step pattern, expanded to ordinary notes off the audio thread by one pure function. Chance is drawn per loop pass from a seed stored with the clip, and converting either way is one undo step that never drops a note. | [ADR 0070](../adr/0070-step-sequencer-clips.md); #443 |
| 2026-12-11 | No hardware (a design decision) | In what order do same-time MIDI events play, and what does a locate send to a device? | Not a measurement. At one sample, note-offs and clip-end releases come first, then controllers (bank select, then program, then the rest), then note-ons. On a locate, a wrap and a start of playback the chase sends the last write before the position per channel, to internal and external destinations, bank and program together. | [ADR 0071](../adr/0071-midi-controller-chase-and-same-time-order.md) |
| 2026-12-12 | No hardware (a design decision) | Which moment does a recorded take line up with? | Not a measurement. Each take is placed by a placement reference latched at the pass's start: heard (what the performer timed to hear), monitored (the sound through transit) or sent (what transit sent). The first two are a per-track setting the musician can change before recording; the fixed lookahead bias is removed from recorded MIDI placement. | [ADR 0073](../adr/0073-takes-are-placed-by-a-per-take-placement-reference.md); #801 |
| 2026-12-12 | No hardware (a design decision) | Which position does the playhead show while playing? | Not a measurement. The playhead, its follow paging, the position readouts and every command that acts at the playhead use the timeline position of the audio leaving Main now; scheduling, recording, meters and the metronome pulse keep the render position. The output figure is labeled as reported by the driver, not verified. Accepted, not built. | [ADR 0072](../adr/0072-the-playhead-shows-the-heard-position.md); #788 |
| 2026-12-25 | No hardware (a design decision) | Does a controller's fader move, or a mapped Mute, Solo, Arm or transport action, end a track height drag that is under way? | Not a measurement. No: values, mute, solo, arm and transport leave a height gesture going. Built. | [ADR 0044](../adr/0044-vertical-track-zoom.md) amendment 2026-12-22; #847 |
| 2026-12-29 | No hardware (a design decision) | What do the editors show and follow while a looped clip plays through its repeats? | Not a measurement. A looped clip's editable span is its cycle, and both editors stay on it, with a second, dimmer playhead at the transport position during a repeat. Built. | [ADR 0067](../adr/0067-audio-clip-editor-surface.md) amendment 2026-12-28; #966 |
| 2026-12-30 | No hardware (a design decision) | Where does a recording made while following an external clock end? | Not a measurement. Where following takes the playback away: at the master's Stop, at a Start with no Stop before it, or where the clock or its source is lost; a Continue ends nothing by itself. Built. | [ADR 0039](../adr/0039-takes-and-comping.md) amendment 2026-12-28; #940 |

## Method

Every figure comes from the host clock reading (`HostOrigin`, a monotonic `Instant`; QPC on
Windows) taken at callback entry, as the backend reports it in `Stamp::host_callback_ns`.

- **Achieved period.** The median block size in frames, and in ms at the stream rate. The requested
  period is only a request; a backend may refuse it or round it. If the blocks vary, the table shows
  the range. Compare backends at their own achieved period, never at a common requested one.
- **Jitter.** The deviation of the arrival interval of consecutive render callbacks from the achieved
  period: p50, p95 and max, in ms. The first 8 callbacks are left out (drivers deliver them back to
  back while they fill their buffers).
- **Xruns.** The trait reports none today, so an xrun is a sustained drift step: the arrival of each
  block is compared with when its frames were due (the first arrival after the warm-up plus the frames
  delivered since, at the nominal rate), the straight line of the device clock's rate error is removed
  by least squares, and each step of the residual of more than half a period (low percentile, p25, of the next
  window against that of the previous one, windows of 8 callbacks) counts once. Bursty delivery
  (a two-period wait, then two callbacks back to back) is a spike that returns to the baseline and
  counts nothing; a skipped buffer leaves the stream behind wall time for good and counts one. The
  render stream also counts every callback whose body time exceeded the period, because on ASIO a
  host-side overrun does not change the callback cadence. Both are reported on the render stream and
  the capture stream (`out/in`; the capture side has no body-time count). "Xruns/min" is the render
  count over the measured span. The Notes column counts calls of the backends' error callbacks, invalid
  stamps and any log entries lost to a full log. A drift step is evidence of lost frames, not proof of
  an audible glitch, and a backend that buffers more deeply may hide an underrun from this method.
  On the native WASAPI backend the "render backend:" and "capture backend:" lines are the direct figures.
- **Callback time.** Wall time spent in the harness's render callback (p50, p95, in us). The harness
  callback does almost nothing, so this is the floor of the backend's own overhead as seen from
  inside the callback, not a CPU load figure.
- **Round trip** (with `--loopback`). The render callback writes silence except for a click every
  500 ms: a one-sample impulse followed by a 1 ms raised-cosine burst of a 3 kHz tone (peak 0.5, about
  -6 dBFS; a tone so that an AC-coupled input passes it). The harness records the host time at the
  entry of the render callback that emitted each click and the click's frame offset in that block. The
  capture callback runs a matched filter (normalized correlation against the known click, with an
  energy floor of -14 dB relative to the emitted level) and records the host time at the entry of the
  capture callback that carried it and the frame offset. Round trip = (capture host time + offset /
  rate) - (render host time + offset / rate), reported as min / median / p95 in ms and in frames.
  Render and capture are separate streams, so this works for any backend that can open both, with no
  shared clock beyond the host clock.
  - **Bias.** Both ends are callback arrival times, so the figure includes the dispatch jitter of both
    callbacks: read the spread (min to p95) as the uncertainty. It is not a calibrated latency. A
    device-position round trip is an additional native-backend column for later.
  - Pairing accepts round trips up to 450 ms. The audio thread allocates nothing and takes no locks;
    fixed-size logs are filled while the stream runs and analyzed after it stops.

## Loopback cabling

Connect an output of the interface to one of its inputs with a short cable (or use the interface's
software loopback channel if its driver exposes one as an input). The channels are 1-based:
`--out-ch 1 --in-ch 1` means output 1 to input 1. Turn the input gain down to unity or lower, do not
engage phantom power or a pad that changes the level a lot, and keep the monitor level low (the click
is audible on the monitors that share the output). Check that the table says the click was found
(`n of n` after the round trip); "no click detected" means the cable, the channel numbers or the
levels are wrong.

## Command lines

Close other audio programs first. Run each command from the repository root. The harness builds in
release; the first run compiles. `--seconds 120` for a baseline, the default 20 for a check.
`--system` and `--device` take the names the app shows in Audio Devices; `--list-devices --system X`
prints them without opening a stream. The ASIO runs use `--backend asio` (native ASIO, on by default in the harness).

Focusrite Scarlett 2i2 (2 in, 2 out), once per period 32, 64 and 128 (and a re-run of each with a 70
percent CPU load running elsewhere, as ADR 0016 section 5 asks):

```
cargo xtask audio-bench --backend asio --device "Focusrite USB ASIO"  --period 64 --seconds 120 --loopback --out-ch 1 --in-ch 1 --out docs/benchmarks/<date>-<machine>.md
cargo xtask audio-bench --backend cpal --system WASAPI --device "Speakers (Focusrite USB Audio)" --in-device "Line (Focusrite USB Audio)" --period 64 --seconds 120 --loopback --out-ch 1 --in-ch 1 --out docs/benchmarks/<date>-<machine>.md
```

TASCAM Model 12 (loopback on one output / input pair, for example output 1 to input 1):

```
cargo xtask audio-bench --backend asio --device "TASCAM MODEL 12"  --period 64 --seconds 120 --loopback --out-ch 1 --in-ch 1 --out docs/benchmarks/<date>-<machine>.md
cargo xtask audio-bench --backend cpal --system WASAPI --device "<output endpoint of the Model 12>" --in-device "<input endpoint of the Model 12>" --period 64 --seconds 120 --loopback --out-ch 1 --in-ch 1 --out docs/benchmarks/<date>-<machine>.md
```

The device names above are examples; use `--list-devices`. WASAPI lists each endpoint of an interface
separately (a render endpoint and a capture endpoint), hence `--in-device`; ASIO is one device for
both directions. `--out` appends rows to an existing file that has the table, so one file can hold a
session. Without `--loopback` the round trip columns read `n/a`.

## Calibrating the native backend

The native WASAPI backend stamps its streams as `Measured` only for a device pair whose loopback
round trip was measured in the stamps' own time (ADR 0016 slice d; method in
`../contributing/knowledge/clocks.md`). With the output cabled to an input of the same interface,
close the app and run, from the repository root, once per rate and buffer size the app uses
(`--period` and `--rate` are part of the calibration's key; the record matches when `--in-device`
names the app's Paired input, or, with Paired input on Automatic, the input the app pairs
automatically with that output, compared without regard to case; a run that names no input
matches Automatic only if the record names none):

```
cargo run -p audio-bench --release -- --backend wasapi --loopback --out-device "<Scarlett out>" --in-device "<Scarlett in>" --settings "%APPDATA%\transit\ui.json"
```

It prints the round trip in frames and ms with its uncertainty (`+-` the spread of the per-click
round trips plus one frame) and merges it into `audio.calibrations` of that file. The app must be
closed: it rewrites its `audio` block from memory when it saves. The fake mode proves the logic
without a device: `cargo xtask audio-bench --backend fake --loopback --seconds 3`. A run that
detects too few clicks prints the peak level of every input channel (`-inf dBFS` is a silent
channel); the clicks play at -6 dBFS and a detection needs about -20 dBFS on the input channel
(`--in-ch`), so a quieter or silent channel points to the cable, the channel or the input gain.

## Exclusive mode

`--mode exclusive` (with `--backend wasapi`) opens both streams in WASAPI exclusive mode, which skips
the Windows audio engine and runs at the driver's period: for example
`cargo run -p audio-bench --release -- --backend wasapi --mode exclusive --period 128 --loopback --out-device "<Scarlett out>" --in-device "<Scarlett in>"`.
While it runs it holds the device and every other app on it is silenced; a device another app holds
exclusively fails with "in use", and one whose Advanced settings forbid exclusive control says so. The
Notes column gives the format and period the driver granted ("exclusive, i32/24 valid, 128 fr"), and
with `--settings` the calibration is stored under the mode `exclusive`, apart from the shared one
(see `../contributing/knowledge/wasapi-modes.md`). The fake backend accepts the flag as if shared.
Without `--period` the stream runs at the device's default period; a smaller `--period` is honored as
asked, and the table shows what it costs.

On the Focusrite Scarlett 2i2 (2026-10-22, [run](2026-10-22-ryzen-5900x-scarlett-2i2.md)) exclusive mode
at the 480-frame (10 ms) default is clean but its round trip is still about 223 ms in host time (203 ms
+-12 ms calibrated in stamp time), against 248 ms shared and 23 ms through ASIO on the same cable. So on
this device the roughly 200 ms sits inside the Focusrite WDM driver, not in the Windows audio engine,
and ASIO stays its low-latency path. Below the default the driver signals only every other period
(992 output xruns in 6 s at 144 frames, 213 at 256; known issue K25).

The hardware tests open the owner's default endpoints and stay `#[ignore]`d; run them by hand:

```
cargo test -p transit-audio-wasapi -- --ignored hardware_ --nocapture
cargo test -p transit-playback -- --ignored hardware_ --nocapture
```

Without a device (what CI runs; opens no audio device and finishes at once, in virtual time):

```
cargo xtask audio-bench --backend fake --seconds 2 --loopback --out target/fake.md
```

Also record, once per interface, `GetSharedModeEnginePeriod` (default, fundamental, minimum and
maximum period in frames) from the Windows audio engine and paste it under the table; the harness
does not read it yet (it arrives with the native backend).

Runs: [2026-10-22 AMD Ryzen 9 5900X, Scarlett 2i2, WASAPI shared (native and cpal), WASAPI exclusive, ASIO buffer sweep, re-measured with the drift detector, native ASIO sweep](2026-10-22-ryzen-5900x-scarlett-2i2.md); [2026-10-22 AMD Ryzen 9 5900X, TASCAM Model 12, WASAPI shared (native and cpal), WASAPI exclusive and mixed modes, native ASIO](2026-10-22-ryzen-5900x-tascam-model12.md); [2026-10-23 AMD Ryzen 9 5900X, Scarlett 2i2, ASIO driver-reported vs measured round trip (K31)](2026-10-23-ryzen-5900x-scarlett-2i2-asio-reported-vs-measured.md); [2026-10-24 AMD Ryzen 9 5900X, Behringer Model D over the TASCAM Model 12 and the Scarlett 2i2, MIDI-to-audio onset latency (#71)](2026-10-24-behringer-model-d-midi-to-audio-onset-latency.md); [2026-10-24 AMD Ryzen 9 5900X, Behringer Model D on the Scarlett 2i2, placement with the measured compensation (#71)](2026-10-24-behringer-model-d-placement-with-compensation.md); [2026-10-24 AMD Ryzen 9 5900X, Behringer Model D on the Scarlett 2i2, External Instrument Measure: input ring backlog, placement in the app, Cancel (#71)](2026-10-24-external-instrument-measure-c-domain.md); [2026-10-28 AMD Ryzen 9 5900X, Focusrite Scarlett over native ASIO at 48 kHz, render workers against serial, gate 6 (#124)](2026-10-28-scarlett-render-workers-gate-6.md).

## MIDI-to-audio onset latency

`--midi-roundtrip` (issue #71) times a hardware synth played over MIDI: the note goes out of a MIDI
output port and the synth's audio comes back into an input of the interface. It measures the
**end-to-end MIDI-to-audio onset latency** of that chain:

    L = MIDI delivery + synth response + audio input

L is the effective compensation offset for the chain: what an External Instrument track needs to
land the synth on the grid. It does **not** isolate MIDI transport accuracy. The instant the OS and
the interface actually transmit the bytes is not observable here. The send instant is
sample-accurate only in the scheduling and timestamp sense. No audio output is in the chain, so the
driver's output latency plays no part. The input side is counted from the driver's position time,
so "audio input" means the driver's input latency plus any constant offset between the driver's
position time and its callback dispatch. The run also prints L minus the driver's reported input
latency, as an *estimate* of MIDI delivery plus synth response. The driver's figure is unverified
(known issue K31), and the dispatch offset is not in it.

Wiring: the interface's (or a USB) MIDI out goes to the synth's MIDI in, and the synth's audio out
goes to an interface input (`--in 1`, or `--in 1,2` to sum a stereo pair). Set the synth to a patch
with its **fastest attack and shortest release**, no delay or reverb, no arpeggiator, and receiving on
`--midi-channel`. Turn its volume and the input gain so a note peaks well above the noise (around
-20 to -6 dBFS). Keep the monitors low. Close transit and other audio programs, then run from the
repository root:

```
cargo run -p audio-bench --release -- --midi-roundtrip --midi-out "<port name or part>" --midi-channel 1 --in 1 --backend asio --device "<ASIO driver>" --rate 44100 --buffer 256 --trials 10 --gap-ms 1500 --json docs/benchmarks/<date>-<machine>-<synth>.json
```

Native ASIO only: both ends are counted in the driver's sample positions. Defaults: note 60,
velocity 100, 10 trials, 1500 ms gap, 1000 ms window (`--max-ms`), 0.5 ms limit on the clock fit's
standard error at a send (`--max-fit-error-ms`; it replaced `--max-fit-residual-ms`, which the
Model D runs used), one unmeasured warm-up note (`--no-warmup` skips it). The gap must outlast the
synth's release. On a Behringer Model D a 750 ms gap left the pre-send window at about -67 dBFS
against a -86 dBFS floor.

Method:

- **Send instant.** The control thread reads the host clock (`HostOrigin`, QPC) right before the
  send call. The bench's position clock turns it into the device's sample position: a least-squares
  line of the capture blocks' arrival time against their first sample position, over the last 2 s of
  blocks (never fewer than 32), with points far outside the spread dropped once. It is the same
  reference as the app's ClockFitter input map (device sample position against capture-callback
  arrival time), over a longer window; the app's MIDI output thread schedules on the output
  presentation map, which slice 3 of #71 has to reconcile. It converges where
  the app's fitter (about 64 points, 2 ms residual limit) does not: the Scarlett 2i2 at buffer 256,
  whose buffers arrive with about one block of scatter. The app's fitter is fed the same blocks and
  printed beside it ("the app's clock map ... valid at k of n sends"). The warm-up waits for 1 s of
  fit. If no fit comes within 3 s, the error gives the block count, the arrival spacing against the
  block length, the fit scatter and the fitted rate.
- **Fit figures.** Three are printed. The *clock-fit scatter* is the largest distance of a block from
  the line: how irregular the arrivals are, and **not a bound on the send offset** (the line averages
  over hundreds of blocks). The *standard error at the send* is the line's own uncertainty at the
  send position, the send-position uncertainty. The *leave-last-out prediction error* is the newest
  block against the line fitted without it. A trial whose standard error is above
  `--max-fit-error-ms` is skipped before any note is sent; more than half skipped refuses the run. A
  constant offset of the arrivals (the driver's dispatch delay) is in the line and in every L alike;
  no fit sees it. The send call's own time is inside L, because the instant is read before the call.
- **Warm-up note.** One note is played and released before trial 1 and not measured, so a
  first-note effect of the port or the synth stays out of the trials.
- **Onset.** The input is recorded by sample position. The detector takes a 0.25 ms causal envelope
  (the mean absolute value). Its threshold is the noise floor plus 12 dB (never below -60 dBFS). The
  floor is the lowest envelope peak of the 100 ms reference window before the first note and of
  every trial's 100 ms pre-send window, so a tail in one window (a previous run's note) does not set
  it; at the end every onset is found again against that floor. The detector finds the first crossing,
  then refines it to the first sample where the envelope exceeds 10 percent of the attack's peak
  within the next 20 ms. That refined sample is the onset. The distance between the two crossings is
  printed as the detector's uncertainty. It bounds the late side only: the true start, before the
  threshold crossing, is not bounded. A trial whose onset lies more than 1 ms after its crossing
  gets a slow-attack warning.
- **Detector bias.** The onset is late by the attack's rise to 10 percent of its peak, plus up to one
  envelope window less one sample (11 samples at 48 kHz) of envelope lag. The run prints this bias
  on its own line. It is part of L, and nothing is subtracted for it. A fast attack keeps it to a
  sample or two.
- **Per trial.** A pre-send window more than 6 dB above the floor gets a warning, and the trial
  waits another gap and reads it again once. If it is still above, the trial runs with its threshold
  raised to 12 dB over that window (a release still sounding must not count as the onset). A pre-send
  window above -20 dBFS is refused: raise `--gap-ms` or shorten the release. A trial with no onset
  within `--max-ms` is also refused, with the level heard. That points to the channel, the port, the
  input or the level.
- **Safety.** Every exit path sends the note-off and All Notes Off (CC 123) on the channel: errors, a
  refusal and Ctrl+C included. The Ctrl+C handler only sets flags. The first press stops the run,
  which releases the note and exits with status 130. A stop seen before a note-on means that note is
  never sent, including a Ctrl+C during the device open. A further press exits at once only while
  no note-on is outstanding. While one is, the press waits for the release. Closing the console
  window, killing the process or a power loss are not covered. In those cases, silence the synth by
  hand.

The output lists every trial (samples, ms, detector uncertainty). It then gives the distribution:
mean, median, min, max and standard deviation, with the trials beyond 2 standard deviations listed
separately as outliers. There is no pass or fail. USB MIDI moves in 1 ms frames, so a spread of
about 1 ms is expected. Last come the input-latency estimate and the exact command. `--json` writes
the same figures, every trial and the command line.

Results entry (one per synth and chain; keep the JSON next to this README):

```
### <Synth>, <MIDI interface or port> -> <audio interface> input <n>, <rate> Hz, buffer <frames>
- Date, machine: <date>, <CPU>, <OS>
- Patch: <name; attack, release>
- Effective compensation offset: mean <x> ms (<n> samples), median <x> ms, min <x>, max <x>, std dev <x> ms, n = <n>
- Outliers: <none | trial k, ...>; detector uncertainty max <n> samples
- Driver input latency <n> samples; estimated delivery + synth response <x> ms (estimate)
- Command: `<as printed>`; JSON: [<file>](<file>)
```

## Placement against the grid

`--placement` (issue #71) checks a compensation instead of measuring one: does sending each note
early by the measured offset put the synth's onsets on the grid? It schedules a pattern of note-ons
at intended device sample positions P (default 8 notes, 500 ms apart, the first 250 ms after
scheduling), sends each at P minus the compensation, finds each onset O as the round trip does, and
reports the placement error per note:

    E = O - P   (samples and ms)

With `--compensation` it plays the pattern twice and prints the two runs side by side:
**uncompensated** (sent at P; E is the round trip L of each note) and **compensated** (sent the
compensation early; E is what is left). Then the mean, median, standard deviation, min and max of
each run, and one reading line, "compensated placement within +-X ms" (the largest |E| of the
compensated run). Without `--compensation` it plays once and suggests the mean as the compensation.

```
cargo run -p audio-bench --release -- --placement --compensation <samples, or <ms>ms> --midi-out "<port name or part>" --midi-channel 1 --in 1 --backend asio --device "<ASIO driver>" --rate 44100 --buffer 256 --json docs/benchmarks/<date>-<machine>-<synth>-placement.json
```

Options beside the round trip's (all but `--trials`): `--compensation 1070` (samples) or
`--compensation 24.3ms`; `--pattern-ms 0,500,1250,...` (onsets from the pattern's start, increasing,
at least 50 ms apart) or `--pattern-count <n> --pattern-spacing-ms <ms>`; `--lead-ms` (default 250).
The compensation must stay within the lead either way, or the run is refused before anything opens:
a positive one at or above the lead would be due before it was scheduled, a negative one beyond it
would send every note more than the lead after its position. `--gap-ms` is the wait after
the warm-up note and between the two runs. Each note is held 100 ms (at most half the smallest
spacing).

How the sends are timed: each deadline is the host time of P minus the compensation by the
bench's position clock, recomputed from the freshest fit while waiting, and the wait is the MIDI
output thread's: sleep until 300 us before the deadline, then yield until it has come. How late
each send landed against its deadline is printed ("sends against their deadlines"); it is inside E.

How to read it:

- **Uncompensated E** is the round trip of each note: it should agree with `--midi-roundtrip`'s L on
  the same chain within the run-to-run spread.
- **Compensated E** should sit near 0, within the synth's attack variation and the clock's noise
  (the detector's late bias of a sample or two remains, as in L). A mean clearly away from 0 means
  the offset is wrong for this chain, rate or buffer; the mean of the uncompensated run is the better
  figure.
- **The spread** of the compensated run is the synth plus the clock; it is what no stored offset can
  remove. The detector, fit and warning lines are the round trip's.
- A note whose pre-send window (the 100 ms before it, or a quarter of the spacing) is more than 6 dB
  above the floor gets a warning: the previous note's release was still sounding. Its threshold is
  raised over it; for a long release, raise `--pattern-spacing-ms`.

Safety is the round trip's: one guard releases the note on every path, and the same Ctrl+C rules.

## Call for testers

Hardware numbers from other machines are the most useful addition to this folder. See
[How to help](../../README.md#how-to-help) for what to run and send, and file results with the
[measurement issue template](https://github.com/transit-audio/transit/issues/new?template=measurement.md).

### Measured on

| Interface | Driver paths measured | Run | Contributed |
|---|---|---|---|
| Focusrite Scarlett 2i2 | WASAPI shared and exclusive, ASIO (cpal and native) | [2026-10-22](2026-10-22-ryzen-5900x-scarlett-2i2.md) | |
| TASCAM Model 12 | WASAPI shared and exclusive, ASIO (native) | [2026-10-22](2026-10-22-ryzen-5900x-tascam-model12.md) | |
| | | | |
| | | | |

## Results

The gate is fixed by amendment to ADR 0016 after this baseline is filled in (starting value: a round
trip within 1.5 ms of ASIO at 64 frames). Fill one row per run; keep the raw `--out` files next to
this README as `<date>-<machine>.md`.

| Backend | System | Device | Period req. (frames) | Period achieved | Rate (Hz) | Jitter p50 / p95 / max (ms) | Xruns (out/in) | Xruns/min | Callback p50 / p95 (us) | Round trip min / median / p95 (ms) | Round trip (frames) | Machine | OS | Date (UTC) | Notes |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---|---|
| | | | | | | | | | | | | | | | |

`GetSharedModeEnginePeriod`:

| Interface | Default | Fundamental | Minimum | Maximum |
|---|---:|---:|---:|---:|
| Scarlett 2i2 | | | | |
| TASCAM Model 12 | | | | |
