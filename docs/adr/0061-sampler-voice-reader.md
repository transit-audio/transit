<!-- transit-index
title: The Sampler's voice reader: four prepared octave levels per zone; bounded reads and a step limit of 32 with visible notices; measured quality and CPU gates; configurable prepared-storage budgets with atomic admission; acknowledged initial loading, continued live use of the adopted generation during edits, and an offline adoption barrier; accepted for #605, v0.8.0
-->
# ADR 0061: The Sampler's voice reader: octave levels and the shared reader

- **Status:** accepted by delegation on 2026-12-06, following judging round 3 of revision 9 and application of its settlement corrections. No product confirmation remains reserved to the maintainer; he may overturn the delegated rulings below. Acceptance approves the architecture and tradeoffs, not measured performance, quality, or implementation correctness. The step limit of 32 remains binding. Amended 2026-12-11 by the maintainer ("Split. P and S1 may land in v0.8.0 provided they do not compete with release-critical correctness work. S2 and S3 move to v0.8.1."): slices P and S1 are in v0.8.0 on that condition, and S2 and S3 move to v0.8.1; he answered "Confirm." on the release ruling as split. He confirmed the other delegated rulings provisionally on 2026-12-11 (confirmed provisionally, not final: he asked for any material tradeoffs not in the review summary first). Slice P must establish feasibility; slice S1 must establish the quality targets and select switching method A or B, or reopen the design. Implementation and release remain subject to the evidence and gates in this record.
- **Date:** 2026-11-13, revised 2026-12-06 (revision 10)
- **Implementation:** not started. Issue #605 (P1). The 0.7.x release line has ended, and the next release is v0.8.0. There is no earlier release for an interim Sampler fix. Split 2026-12-11: slices P and S1 are in v0.8.0, provided they do not compete with release-critical correctness work; S2 and S3 move to v0.8.1, so the complete sound fix ships in v0.8.1. Output-identical reader optimization may land separately as an implementation slice, without implying an earlier shipping release.
- **Reopen when:** slice P cannot show the ceilings of section 7 reachable on both reference machines; slice S1 finds that neither the instantaneous switch nor the crossfade fallback meets the switching contract (section 5), or that a steady-state target (section 6) is missed; the voice bench misses a ceiling after output-identical optimization; the configured memory policy requires automatic omission of zones or levels, cannot preserve atomic admission and recoverable failure, or cannot meet the readiness contract; the reference workstations are found to document a Sampler interpolation behavior this record chose differently.

## Context

### What a voice does today (main at e3ffc964)

- **The read.** `read` (`crates/sampler-core/src/voice.rs:147-158`) takes four taps from the playhead (`playhead.rs:187-196`) into the Catmull-Rom `cubic` (`reader.rs:101-110`). A whole frame returns the tap when finite and 0 when not; any other non-finite result is 0.
- **The step.** The step is `ratio · 2^(semitones/12)`, where `ratio` is the source rate over the session rate (`sampler.rs:775-784`, `voice.rs:226`). It is re-evaluated once per 12-frame modulation block. The matrix pitch branch clamps its modulated semitones to ±96 (`voice.rs:384-392`), and every step is capped at `MAX_STEP` = 256 (`lib.rs:65`). The position is an `f64` accumulated by the step (`playhead.rs:199-259`). `VOICES` = 64.
- **Notes reach zones two ways.** Notes reach zones through the key map, and through pads: `trigger_pad` (`sampler.rs:752`) starts the pad's zone at the pad's effective note without applying the zone's key range, which `check_pad` (`patch.rs:272`) permits.
- **Taps.** Each tap maps through ADR 0041's rule (`Playhead::tap`, `playhead.rs:166-183`). A voice loops only when its region has a loop and its play mode is Gate (`voice.rs:245`).
- **Loop crossfades.** The final X frames before a forward loop's exit blend two reads, `a + (b − a)·w` (`voice.rs:429-441`).
- **Ownership and controls.** `Links::sync` (`crates/mix/src/sampler_link.rs:282`) publishes a structural generation through `Publisher::publish` (`crates/dsp/src/plugins/sampler/handoff.rs:176`), synchronously in the compile.
  - The publisher distinguishes waiting and pending publications. The bank allows four live generations (`bank.rs:21`). The adapter's `adopt` (`adapter.rs:200`) can defer adoption while retained slots are occupied.
  - Matrix destinations and other slot parameters travel separately as live controls (`params.rs`) and are composed at adoption.
- **Limits.** 30 s and 32 MiB a source; 128 MiB distinct a patch (`crates/engine/src/cmd/sampler_patch.rs:44-48`). Linking refuses disk-backed media (`sampler_link.rs:83`).

### The reader that exists

ADR 0056 decision 8, as amended 2026-11-15, is built as `transit-resample`:
- A Kaiser-windowed sinc of 16 zero crossings a side, β = 0.1102·(80 − 8.7), with a table pair of 8,193 `f32` entries each (65,544 bytes).
- 32 taps at q ≤ 1 and about 2·16q above.
- A serial ascending `f32` sum, stateless, `no_std + alloc`, with domain 0 < q ≤ 32.
- Single-read bounds (8.4): passband error −73 dB below q = 1.5 and −78 dB from 1.5; alias −73.5 dB for 1 < q < 1.5 and −78 dB from 1.5.

Cost of one stereo read on a Ryzen 9 5900X, quiet ([2026-11-16 record](../benchmarks/2026-11-16-resampling-reader-cost-by-rate-ratio.md), #726): 0.33 % of a core at q = 0.5, 0.77 % at 1.0595, 1.36 % at 2 (about 283 ns a frame), 2.69 % at 4, 20.87 % at 32.

### Provisional observations (2026-11-26)

These come from a measurement program that is not committed yet; it is committed in slice S1, and until then they are provisional. Setup: a sine of amplitude 0.5, one second at the session rate, positions `64 + n·q`, amplitude through a 4-term Blackman-Harris window, dB relative to the input amplitude.

| Case | q | Probe | Cubic today | One reader read |
|---|---|---|---|---|
| 44.1 kHz sample, 48 kHz session, root key, 1 kHz | 0.91875 | tone | −0.00 dB | 0.00 dB |
| same, 10 kHz | 0.91875 | tone / image at 13.9 kHz | −0.38 / −26.89 dB | −0.00 / −96.03 dB |
| same, 20 kHz | 0.91875 | tone / image at 23.9 kHz | −4.44 / −8.26 dB | −0.38 / −27.46 dB (transition band) |
| 48 kHz sample, 44.1 kHz session, 10 kHz | 1.08844 | tone / image at 6.1 kHz | −0.28 / −29.36 dB | −0.00 / −96.94 dB |
| equal rates, +12 st, 15 kHz | 2 | alias at 18 kHz | −0.00 dB | −84.07 dB |
| equal rates, +24 st, 9 kHz | 4 | alias at 12 kHz | 0.00 dB | −107.03 dB |
| 44.1 kHz in 48 kHz, +12 st, 16 kHz | 1.8375 | alias at 16 kHz | −2.07 dB | −92.48 dB |

**Read cost, measured on a loaded machine.** The machine was running other builds, so these are not upper bounds. Each figure is one stereo read, the median of five runs of 48,000 frames; the cubic is read through the `RegionReader` trait object and the reader through `Planar`; read only, not two equivalent voice paths.

| q | Cubic | Reader |
|---|---|---|
| 0.91875 | 15.5 ns | 117.1 ns |
| 2 | 10.4 ns | 524.9 ns |
| 32 | 37.8 ns | 8,800.5 ns |

Extrapolated to 64 voices, the cubic takes 4.8 % to 11.6 % of a core. From the quiet record, a direct stretched read extrapolates to 87 % of a core for 64 voices at q = 2 and 1,336 % at q = 32. Even a reader exactly inside ADR 0056's per-clip budget permits 64 % at q = 2 and 1,024 % at q = 32.

## Decision

### 1. The rule

**`MAX_STEP` is 32** (binding; the maintainer's 2026-11-13 decision): a step that would exceed 32 plays at 32, with the notices of section 10.

**Which level a voice reads.** A voice at step q reads **level L** of its zone's prepared signal through ADR 0056's reader:
- **Level 0** (the mapped source itself) for 0 < q < 2.25, read at q itself. That includes every downward step (q < 1) on the reader's 32-tap path.
- **Levels 1 to 4** at **q' = q/2^L with 1 ≤ q' < 2.25.** Level 4 serves 16 ≤ q ≤ 32, at most q' = 2.

**Bounded work.** Outside a level transition, every read has at most 73 taps a channel at any legal step, and a voice makes at most two reads a frame (a loop crossfade's two heads). During a fallback-B transition (section 5), the old level's read has at most 129 taps for one block, with one extra read per crossfade head. The reader's kernel, table and arithmetic are unchanged.

### 2. The mapped signals

Notation: integer source frames j; region [S, E); loop [A, B) with P = B − A ≥ 2; `src(j)` the source sample; `mod` Euclidean. A voice **loops** exactly when its region has a loop and its play mode is Gate.

- **m_one** (no loop, or One Shot): `src(j)` for S ≤ j < E, otherwise 0.
- **m_post** (after the first wrap; every incoming crossfade read). For forward loops it is `src(A + (j − A) mod P)`; for ping-pong it is `src(reflect(j))`, as `playhead.rs:288-292` on [A, B − 1].
  - It is periodic with **M** = P (forward) or M = 2(P − 1) (ping-pong).
  - It is the same in both directions.
- **m_pre** (the first traversal, direction-specific):
  - Forward: `src(j)` for S ≤ j < B, `m_post(j)` for j ≥ B, and 0 for j < S.
  - Reverse: `src(j)` for A ≤ j < E, `m_post(j)` for j < A, and 0 for j ≥ E.

Every value of every mapped signal is a source sample inside [S, E) or 0.

### 3. Levels: construction and lookup

Let D = 2^L, L = 1 to 4. **Each level is one pass of ADR 0056's reader at q = D (at most 16, inside its domain) over a mapped signal.** A non-finite result is stored as 0 (the one finite policy, section 11).

- **Linear form.** Non-looping voices build it from m_one; looping voices build their first traversal from m_pre.
  - Origin O is the entry frame: S forward, E − 1 reverse.
  - Level L holds `g_L(u) = read(m, x = O + u·D, q = D)` for integer u (negative allowed) in [lo_L, hi_L].
  - **From m_one:** lo_L = ⌈(S − O)/D⌉ − 16 and hi_L = ⌊(E − 1 − O)/D⌋ + 16. The reader takes only taps with |x − j| < 16·D, so g_L is exactly 0 outside that range.
  - **From m_pre, forward:** hi_L = ⌊(B − 1 − O)/D⌋ + 66, with m_pre evaluated past B by its definition. The 66 covers the last pre-wrap position, the largest reach of any read of this level (under 64 level frames, from fallback B's old read at q' up to 4), and one more. Reverse is the mirror: lo_L = ⌈(A − O)/D⌉ − 66.
  - **Lookup** at playhead position x: the reader at position `(x − O)/D − lo_L` and rate q' over the stored g_L; taps outside the stored range read 0.
  - **Rounding.** The subtraction x − O can round. For |x − O| below 2^25 its error is at most 2^−29 source frames, and the division by D is exact. By ADR 0056 8.3's position-error formula that adds at most 2π·0.42·2^−29 ≈ 5·10⁻⁹ relative error, which is negligible against every target.
- **Periodic form.** Looping voices use it after the first wrap; every incoming crossfade read uses it.
  - It is stored at full source rate over one period: `p_L[r] = read(m_post, x = A + r, q = D)` for r in [0, M).
  - It is exactly periodic for any integer M, odd included.
  - **Lookup** at x: let g = ⌊x⌋ and `t_i = p_L[(g − A + i·D) mod M]`. The reader runs at position `x − g` divided by D, and rate q', over t. x − g is exact in binary64, and the grid is re-chosen from ⌊x⌋ at every read.
- **Which form.** A non-looping voice reads the linear form of m_one. A looping voice reads the linear form of m_pre until the playhead's `wrapped` flag is set, then the periodic form; incoming crossfade reads always use the periodic form.
- **Coverage: every zone prepares all four levels.** The enforced range bounds every step at 32, and level selection depends only on the step. Preparing levels 1 to 4 for every zone therefore covers:
  - pad notes outside the zone's key range;
  - matrix pitch routes and any other live control, automated or not;
  - a change of session rate (levels are in source coordinates);
  - voices that keep sounding across an edit (they hold their generation's prepared data until they end).

  The audio thread never builds, waits for or substitutes a level, and no control or automation path changes. The price is in section 8.
- **Keys and invalidation.** Prepared data is keyed by (pool audio identity, region, effective looping, loop mode and bounds, direction). A change of play mode, reverse, region or loop is a new key; pitch settings are not part of the key.

**Four properties, each with its own proof:**
1. **Region isolation.** Every mapped signal reads only `src(j)` with S ≤ j < E, and every level is a function of one mapped signal. Test: levels built from two sources that differ only outside the region are equal bit for bit.
2. **Periodicity.** Exact for any M, as above, and the playhead's loop arithmetic is untouched. Test: p_L against an independent `f64` evaluation of the same definition for M = 2, 3, 1,001 and a long loop, both directions.
3. **Approximation quality.** A voice read is two filters (the level's pass at D, then the read at q'), so ADR 0056's single-read bounds do not carry over. The composite has its own targets (section 6), measured in S1 including changing grid residues and fractional positions.
4. **First-wrap behavior.** ADR 0041's tap rule switches from m_pre to m_post at the first wrap, so the ideal output switches there too. The level reads switch on the same frame, and no bound on the difference between the two forms is claimed. Test: a two-frame loop and a loop with a loud intro, across the wrap, against the independent reference.

### 4. Level selection

- **At note start,** L = ⌊log2 q⌋, clamped to 0..4.
- **When the step changes** (only at a 12-frame block boundary), the voice keeps level L while 2^L ≤ q < 2^(L+1)·1.125; level 0 means q < 2.25, and level 4 means q ≤ 32. Otherwise it takes ⌊log2 q⌋.
- The band from 2^L to 2^L·1.125 is a hysteresis of 0.1699 octave, about 2.04 semitones, in which either level is valid.

### 5. Switching between levels: a candidate, a fallback and the contract that chooses

A level switch replaces one filtered representation with another. Their responses differ, above all in the transition band (0.42 to 0.58 of the output rate), which ADR 0056 does not bound. An analytic evaluation of the kernel (computed, not the `f32` implementation) gives an example: an interior tone at source frequency 0.23, crossing q = 2.25 upward, changes the reference's response by about 5.4·10⁻¹⁰ but changes the level 0 to level 1 read by about 0.0192, which is −34.3 dB relative to the input at the worst phase. So a switch can add a transient of its own, and statelessness does not prevent it.

- **Candidate A, instantaneous switch.** The voice switches on the block boundary at which the step changes. Every frame is one read of one level at its own bounded rate, so any legal jump is bounded. The −34 dB example suggests it may fail the transition-band cases below.
- **Fallback B, a crossfade between adjacent levels, named now.** B is defined by the **level difference**, never by the pitch interval. When the new level differs from the old by exactly one, the voice crossfades over 12 frames from the old level's read to the new level's read. Both reads use the new step and the same position, with weight `(k + 1)/12` and `a + (b − a)·w`; a non-finite blend result is 0.
  - **The old read stays bounded.** Downward, it reads at q'_old in [0.5, 1), or in (0, 1) when entering level 0, with at most 33 taps. Upward, it reads at q'_old in [2.25, 4), or [2.25, 4] when entering level 4 (4 exactly at step 32), with at most 129 taps, for one block.
  - **Its reach** is under 64 level frames, which the first-traversal halo of section 3 covers.
  - **A difference of two or more levels** switches instantaneously, as in A. That can be less than an octave: level 0 held at 2.24 jumps to level 2 at 4. A one-octave jump can change only one level. Instantaneous large-difference switches are an **explicitly accepted tradeoff**, measured and reported below, not a promise that they add no transient.
  - **Cost:** one extra read per crossfade head, for one block per transition. During a loop crossfade a voice then makes four reads (two old reads of up to 129 taps, two new of up to 73): about 384 tap contributions per channel per frame, under the stacked ceiling of section 7.
- **The contract** (slice S1, against the independent reference of section 6, rendered from the same step sequence and positions):
  - **Inputs.** A seeded integer white noise; tones whose output frequency at the boundary step lands in the passband (0.1, 0.3, 0.41 of the output rate) and in the transition band (0.43, 0.46, 0.5, 0.55); the example above (source 0.23 at q = 2.25). Each tone at 16 phases.
  - **Step sequences.**
    - **Square toggles** between 2^L·0.97 and 2^L·1.16, crossing both 2^L and 2^L·1.125, every 12 and every 60 frames, for L = 1 to 4. 2 s each.
    - **Vibrato** of ±3 and ±12 semitones centered on 2^L·1.06 at 0.5, 2 and 8 Hz. 2 s each. Steps above 32 are clipped at 32 by the enforced range, and the clipped frames are reported. A ±1-semitone vibrato spans less than the hysteresis and is not a crossing test.
    - **A glide** from 0.5 to 32 over 10 s.
    - **Random steps.** One step per 12-frame modulation block for 8,192 blocks (2.048 s), from a seeded integer generator. Each block holds the previous step with probability 1/4; otherwise it draws log-uniformly over [1/8, 32].
    - **Deterministic large-difference jumps,** each held 2,400 frames and repeated for 2 s: 1 ↔ 32, 2.24 ↔ 4 (level 0 ↔ 2), 0.5 ↔ 17, 2.25 ↔ 31.9.
    - **Verification.** The prototype counts level changes and verifies that each sequence crosses both thresholds as intended.
  - **Startup.** 4,096 discarded frames before every case, with the voice started inside the region away from its edges and the reference started identically.
  - **First-wrap transitions.** Each transition kind (A, B up, B down, and a two-level jump) occurs within 4 frames before the first wrap of a forward loop, and of a reverse loop, with the old level reading into the halo.
  - **Analysis.** Let e = voice − reference.
    - (a) **The switching error-power criterion:** the power of e below 0.42 of the output rate over the case's span, through a 4-term Blackman-Harris window, relative to the input's power. This is windowed in-band error power, not a peak click bound.
    - (b) The largest |e[n] − e[n − 1]| at transition frames (under B, every frame of the 12-frame crossfade), against the largest at other frames.
    - (c) **Reported peak:** the largest |e| over the 64 frames from each switch.
  - **Keeps A:** (a) at −60 dB or lower for every input and sequence, and (b) at transition frames at most twice (b) elsewhere.
  - **Else B,** run against the same contract.
  - **Else** this record reopens.
  - **Large-difference jumps** (instantaneous under A and B) remain subject to criterion (a): the −60 dB in-band error-power gate must hold over the random and deterministic jump sequences. Only (b) and (c) become reporting-only for them (the accepted tradeoff).

### 6. Quality targets (accepted targets, measured in slice S1 before slice S2)

These are targets, not guarantees; no public claim uses them before S1 passes.

- **Steady state.** Voice reads are compared with an independent `f64` reference: the exact Kaiser kernel stretched to the step, evaluated directly, written separately and not calling `transit-resample`. The comparison runs ADR 0056's dense protocol at every level and every test step of section 7.
  - Passband error at most −67 dB (two stages of −73 dB summed in amplitude) for content that plays at up to 0.42 of the output rate.
  - Alias output at most −72 dB for content that would play at 0.58 or above.
  - A missed target reopens the decision. Any proposed replacement includes the measured worst case and 0.5 dB margin and requires a new recorded delegated ruling and judging; it is not accepted automatically.
- **Switching:** the contract of section 5.
- **Constant response:** measured and stated, not assumed.

### 7. Budget (accepted design ceilings, not observed capabilities)

- **Ceilings.** **25 % of one Raspberry Pi 5 core** and **10 % of one Ryzen 9 5900X core** for **64 stereo voices at 48 kHz**. That covers reading, mapping, ordinary envelopes, gains and summation, with shaping off: 81.4 ns and 32.6 ns per stereo voice frame. On top of that:
  - shaping on: +15 points on the Pi 5, +6 on the desktop;
  - every voice in a loop crossfade: +20 / +8;
  - with fallback B, every voice in a level transition in the timed block: +20 / +8.
  - Fully stacked (shaping on, every voice crossfading and in a B transition: four reads, about 384 tap contributions per channel per frame): **80 % of a Pi 5 core, 32 % of a desktop core.** Slice P's projection includes this workload while B remains a candidate, and S3 measures it.
- **Workloads.**
  - Steps: 0.5, 0.91875, 1 (the direct path), 1.0595, 1.8375, 1.999, 2, 2.2499, 2.25, 2^L and 2^L·1.125 for L = 1 to 4, 31.9 and 32, and a requested 256 (playing at 32).
  - Arbitrary jumps every block.
  - Block sizes 32, 256 and 1,024 frames.
- **The bench.** `crates/sampler-core/tests/voice_cost.rs`, an ignored measurement test in the pattern of `crates/dsp/tests/macro_osc_cost.rs`, reports the median over 9 runs of the average block time. It verifies the workload before timing and never asserts a time. **Wall-clock figures are benchmark records, never test assertions.**
- **Release gate.** The Pi 5 and desktop figures **pass** their ceilings.
- **What it takes, proved first.** 283 ns per stereo read at q = 2 against about 25 ns of read allowance means about 11.3 times faster for 1 ≤ q' < 2.25, and about three times faster at q ≤ 1. That is required, not shown.
  - **Slice P proves it before slice S2,** with representative layouts (decimated linear reads, strided periodic reads through the modulo lookup, wraps) on both machines.
  - A change to the reader's summation order is an ADR 0056 amendment with its own quality and determinism decision.
  - If the projection still misses, this record reopens.
- **A miss of the bench** permits output-identical optimization; then #605 holds. There is no fallback to a direct stretched read and no second kernel.

### 8. Memory

All figures in this section are prepared storage; the original PCM is additional.

- **Per zone,** f32 per channel, with N region frames.
  - **Linear form:** Σ over L = 1..4 of (⌈N/D⌉ + 84) frames, under 0.94·N + 340. The 84 is the 16-frame halo on the entry side plus up to 66 on the exit side of a first traversal, and two for rounding.
  - **Periodic form:** 4·M frames.
  - **Totals:**
    - an unlooped zone: about 0.94 times its region;
    - a whole-length forward loop: about 5 times (0.9375·N + 4·N);
    - a whole-length ping-pong loop: about 9 times (0.9375·N + 8·(N − 1)).
  - Because every zone prepares all four levels, these hold whatever the zone's pitch settings.
  - A kit of disjoint unlooped slices adds about 0.94 copies of its source. Overlapping zones each pay their own share, and loops and halos add more.
- **Reservation.**
  - A build reserves its exact size before allocating.
  - If a reservation is temporarily blocked by reclaimable retained generations, preparation may wait cancellably for control-side collection and retry. A candidate that cannot fit after reclamation follows the budget-failure rules below; it does not retry indefinitely. Unattended budget and allocation failures return the structured error specified under Session loading.
  - A cancelled build releases its reservation when the worker stops; the worker checks between zones and every 65,536 frames.
  - One worker builds one zone at a time, with no construction storage beyond the final buffers.

**Configurable limits.** Source limits are unchanged. Prepared-storage limits are user-configurable local settings, initially 256 MiB per patch and 512 MiB per Sampler instance. These defaults are admission budgets, not demonstrated machine capacities or limits on total application memory. Original PCM and other application allocations are additional.

The instance budget counts every distinct prepared key held by retained or live generations, the candidate, and builds in flight or canceled but not yet stopped. Exact reservation before allocation remains mandatory. Shared keys are counted once.

Exceeding a budget does not automatically raise it, silence zones, remove levels, change pitch, or select another reader. The application reports the candidate's required prepared storage, the required aggregate reservation, and the configured limits. The user may change the limits and retry or cancel the operation. Increasing a limit does not guarantee allocation success.

**Atomic admission and command ordering.** A new kit or structural edit remains a pending command until complete preparation succeeds. Pending work does not change the committed document, its dirty state, or undo history. Commands and completions are serialized on the control side. A successful completion applies only its intended change to the current document after validating the session, instrument, and structural base identities; it never installs an old whole-session snapshot. Unrelated committed edits and recorded material are preserved. Commit creates one ordinary undo step and publishes the complete generation. Refusal, cancellation, or preparation failure creates no undo step and leaves the committed document unchanged.

A subsequent structural command for the same instrument waits in command order and is evaluated against the preceding command's committed result. Explicit replacement or cancellation may instead supersede pending work; the application identifies the canceled requests, including dependent queued requests. A superseded, canceled, or invalidated completion cannot commit or become audible.

Undo or Redo requested while structural commands are pending first cancels those commands and their dependent queued requests without moving the history cursor; the application reports that cancellation. Undo or Redo of a committed structural change uses the same preparation and admission rules, moving the history cursor only when the target patch is prepared successfully and without creating a new history entry. Failure leaves the document and history cursor unchanged.

**Saving and recovery.** An explicit Save requested while structural commands are pending offers to wait for their resolution or cancel them before saving. Canceling the Save itself leaves those commands pending. Save does not report that a pending edit has been saved. Autosave and recovery snapshots capture a consistent committed document without waiting for preparation; pending requests are excluded and are not replayed as committed edits after recovery. Pending edits remain visibly identified as uncommitted. A command that commits after a save snapshot makes the document dirty relative to that snapshot.

**Closing and session replacement.** Pending commands must be resolved or explicitly discarded before an interactive close or session replacement completes. Choosing to save uses the Save rule above. Once closing or replacement proceeds, the old session identity is invalidated so late completions cannot change either session. Cancellation and worker cleanup occur off the audio thread; buffers and reservations remain owned until no worker or generation uses them.

Temporary pressure from retained generations may delay preparation while normal retirement and control-side collection continue. The pending operation remains cancellable; it does not stop sounding voices to reclaim storage. A candidate that cannot fit even after reclaimable generations retire is reported as blocked by the configured budget rather than left waiting without explanation.

**Session loading.** An over-budget patch pauses interactive session loading with its required prepared storage, required aggregate reservation, and configured limits displayed. The user may change the limits and retry or cancel loading. No zone is automatically omitted. Cancellation or failure leaves the session file unchanged and does not replace the currently open session.

When no interactive recovery interface is available, including command-line rendering and unattended tests, a budget or allocation failure terminates the load with a structured error naming the affected instrument, required storage, configured limits, and failure reason. It does not wait for user input, raise a limit automatically, retry indefinitely, or continue with an older or partially silent patch. The caller may explicitly retry with changed limits. A failed command-line render returns a nonzero exit status.

Automatic recovery at launch preserves the recovery snapshot and recording journals when preparation fails. It either presents the interactive retry/cancel interface or returns the same structured failure; it does not mark recovery complete or delete recovery material because the load was attempted.

**Allocation failure.** Preparation uses fallible allocation. An interactive operation reports the failure and offers retry or cancellation; an operation without an interactive recovery interface returns the structured failure specified under Session loading. Failed preparation does not commit a pending edit or replace the currently open session. Reservations are released only when their buffers and workers are no longer using them. A prepared-storage budget does not guarantee that the operating system can satisfy an allocation.

**Changing limits.** A lower limit is refused if current reservations or an admitted patch exceed it. Changing a limit never evicts sounding data or changes the sound.

All four levels remain required for every admitted zone. Disk streaming remains the separate work described in section 12. No migration is required for this alpha change.

- **Build work and storage, worked examples** (stereo 48 kHz). These are estimates from today's reader, before P, not measurements; small halos are omitted, and post-P times are unmeasured, the high-rate construction reads above all.

| Example | Original PCM | Prepared storage | Estimated preparation |
|---|---:|---:|---:|
| 64 distinct 5 s unlooped samples | 117.2 MiB | 109.9 MiB | 8.5 s |
| One 30 s whole-length forward loop | 11.0 MiB | 54.2 MiB | 6.8 s |
| One 30 s whole-length ping-pong loop | 11.0 MiB | 98.2 MiB | 12.8 s |

  - **Exceeding the default 256 MiB.** Five such forward loops, or three such ping-pong loops, exceed the default per-patch limit although they fit today's source limits. One legal 20 s stereo 192 kHz whole-length ping-pong sample alone needs about 261.8 MiB.

### 9. Initial loading, live adoption, and offline readiness

**Targets and acknowledgement.** Each instance tracks its latest admitted structural generation and the control snapshot sequence composed into it at adoption. Readiness means that the audio side has adopted that target and acknowledged its identity to the control side. Publication alone is insufficient. Pending preparation and the currently adopted generation are shown separately.

**Initial loading.** Initial preparation is part of cancellable session or instrument loading, with progress shown there. Loading completes only after adoption is acknowledged. A new instrument is not presented as playable before that acknowledgement. A replacement kit uses the existing adopted generation while its candidate is prepared. Session-load failures and cancellations follow section 8. Initial adoption does not require a running audio device. When no audio callback owns the new instance, the loading driver uses the adoption-only service under exclusive ownership and collects retired generations on the control side. It never services the same instance concurrently with an audio callback. Loading failure or cancellation invalidates the load identity before any late completion can replace the current session.

**Live Play and Record.** Once initial loading is complete, live transport start does not wait for a pending structural edit. Live playback and notes continue using the currently adopted generation while the replacement is prepared, published, and awaiting adoption. An empty adopted patch remains silent. During preparation the application shows "Preparing samples; using previous version"; after preparation succeeds but before adoption is acknowledged it shows "Samples prepared; waiting to apply; using previous version". When the adopted patch is empty, the status also says "Previous patch is empty". Status is associated with the request and target generation: acknowledgement clears that target's waiting status, and refusal, cancellation, or failure replaces the affected request's pending status with its outcome. A stale outcome never clears the status of newer work.

A completed requested edit is adopted at a block boundary under the existing generation-slot and control-snapshot rules. Existing voices retain their generation's prepared data for their required lifetime; the existing patch-adoption fade behavior is unchanged. This is delayed application of the user's edit, not an automatic change of quality or pitch.

Pending commands, their cancellation and failure, and protection against stale completions follow section 8's atomic admission and command-ordering rules. Live controls retain their existing path and composition rules.

**Live notes before initial adoption.** Notes delivered before an instance has any adopted generation are discarded, never queued for a later attack. Note bookkeeping must prevent these discarded attacks from creating stuck or delayed notes. Normal loading does not advertise the instance as ready during this interval.

**Offline renders.** Export, bounce, and other offline rendering capture a fixed document and control snapshot. Pending structural commands must resolve before that snapshot is captured; subsequent edits do not alter the captured render target. If preparation of a requested edit or the captured target fails or is canceled, the render request fails or is canceled, respectively. It never silently continues as a render of the committed patch, an older generation, or a partially silent kit. Rendering the committed patch instead requires an explicit user choice or an explicit new request from an unattended caller, followed by capture of that target. Waiting is cancellable, and unattended failures follow section 8.

Every offline instance must acknowledge adoption of its captured target before the existing fixed run-in begins. The offline driver services adoption without processing blocks, collecting retired generations on the control side between service calls.

The adoption-only service takes pending controls, adopts when a retained slot is available, and returns retired generations. It renders nothing and advances no frame counter, voice, envelope, or modulation state. Its fingerprint-neutrality guarantee applies to fresh offline startup with no sounding voices. It does not apply to adoption on a sounding instance, where patch changes may initiate fades.

The unchanged run-in and print then proceed. Preparation duration therefore does not change the offline state at the first printed frame. Live device blocks continue advancing their frame counters while stopped, as before.

**Equality scope.** Play equals export only under the existing run-in contract: the same stable patch and control target is adopted before the run-in begins, the live chain runs stopped for exactly that run-in, and there is no live input or streaming underrun. Pending edits, live edits, stopped keyboard playing, underruns, and other stopped durations remain outside the claim.

Live Play or Record during preparation may begin with the previous generation and differ from an export of the completed edit. The audible adoption time of an edit is not independent of worker completion or generation-slot availability. No guarantee of reproducing that live edit timing from the final saved patch is made.

**Evidence.** Forced-handshake tests compare delayed and immediate preparation. Offline prints and first-frame fingerprints must match; live play must equal export under the stated equality contract. Additional tests cover live start and notes on the previous generation, initial-load acknowledgement, canceled and superseded completions, control-snapshot composition, and delayed adoption while retained slots are occupied. Tests inject completion events and never assert wall-clock outcomes.

### 10. The step limit in the application

- **On load.** Each Sampler instance computes, from saved settings only, which zones can exceed 32.
  - **Definitely:** some key in the zone's range, or a pad note bound to it, together with transpose, cents and the source rate, gives a step above 32.
  - **Possibly:** a matrix pitch route can raise it above 32.
  - The load note names the instruments and zones in each group.
- **Saved settings are preserved.** Transpose, cents, root, key range, pad notes and matrix amounts are stored and saved back unchanged; the limit applies only when a voice plays.
- **When it is reached later.** The core counts clamped voice starts and clamped modulation updates per zone in `Diagnostics`: fixed per-zone counters, lock-free like underruns.
  - When a zone's counter rises (through notes, pads, modulation, automation or live input alike), the control side latches a "Pitch limit reached" flag for that zone.
  - The flag shows on the zone in the Sampler panel and as a count on the device header.
  - It persists while the session is open, including when the panel is opened after the clamp happened; it is not saved.
  - It clears when the user dismisses it, or when that zone's pitch settings change.
  - It is a permanent diagnostic activated with the reader in S3, not an interim surface.
- **On export.** The export summary repeats the load note and names instruments whose clamp counters rose during the render.

### 11. Kept as they are

- **The playhead arithmetic.** Every loop, ping-pong, intro, crossfade and stop rule is unchanged, in level-0 coordinates. Trajectories and durations are unchanged for every voice whose step stays at or below 32; a voice that used to run faster than 32 now runs at 32, so its trajectory and duration change.
- **Accumulated positions.** Positions stay accumulated, as a Sampler-specific exception to ADR 0056 8.3, to keep established position behavior.
  - Contract: below 2^25 frames each addition rounds by at most 2^−29 frames, so 2^24 additions stay within 1/32 frame of the exact sum, before today's wrap and reflection arithmetic.
  - This is a position and rate-error contract, not a statement of reader accuracy. It is extended when disk sources lift the resident-length assumption.
- **Unchanged rules and arithmetic.** Zero outside a non-looping region, missed-tap counting and reverse entry at `end − 1` are unchanged. Gain arithmetic is unchanged, with no compensating gain or normalization.
- **Finite protection: one policy.** Source taps are not sanitized. The reader propagates a non-finite contributing sample into its sum, as it does today. Every completed filtered result that is non-finite is replaced by 0: a level entry at construction, a voice read, and a blend.
  - So a non-finite source sample zeroes every level entry whose construction pass reaches it. Later reads mix those zeros with valid entries rather than going silent.
  - At level 0 it silences every voice read whose taps reach it, where the cubic silenced four. A read has up to 73 source taps, or 129 during a B transition. These are taps per read, not a bound on how many consecutive output frames go silent: that number also depends on the step.
- **The direct path.** At level 0, with a step of exactly 1 and an integer position, the voice returns the source frame (0 if non-finite) without the reader.
  - Identity with today's render holds for a voice at equal rates with zero effective tuning and modulation.
  - It also holds wherever rate and pitch cancel to exactly 1, for example a 96 kHz sample 12 semitones down in a 48 kHz session.
- **One algorithm** for playback and export, and **no legacy cubic switch.**
- **Portability.** `transit-sampler-core` gains `transit-resample` with default features off and forwards `std`. The thumbv7em gate covers both crates; no MCU memory budget is claimed.

### 12. Disk-streamed zones (#271; proposed allocations, nothing deployed)

Linking refuses disk-backed media today; these are the bounds #271 must meet. ADR 0041's contracts are kept:
- A missing page plays zero for that voice frame; the voice advances; one underrun is counted per voice per process call; the current generation is requested; a stale window is never replayed.
- Offline export uses the fallible synchronous reader, latches the first error and fails naming the media.

**Layouts and units.** Prepared forms go to a working file, in pages of W = 16,384 stored frames. Level 0 is counted in source frames, a linear form in level frames, and a periodic form in source frames over one period.

**Pages per read** (simultaneous need):
- A linear form, or level 0 without a loop, touches at most 2 pages: at most 129 consecutive stored frames, B's old read included.
- Level 0 of a looping voice touches at most 4.
- A periodic form at level L reads up to 73 taps D frames apart, a span of at most 72·D + 1 stored frames (1,153 at level 4). B's wider old read (up to 129 taps) happens only on levels up to 3, where D ≤ 8, so its span stays at most 1,025.
  - A span shorter than M wraps at most once, so it touches at most 4 pages.
  - Otherwise the span covers the whole period.
- At most four reads (two crossfade heads, each on two levels during a fallback-B transition), so **16 windows a lease**. The pool is 64 × 16 × 16,384 × 2 × 4 bytes = 128 MiB.

**Requests,** which differ from simultaneous need:
- At every modulation grid point (every 12 frames), each voice computes the pages its reads need now and 12 frames ahead in its direction of travel, on its current level (and, with B, the transition's other level). That is at most 32 identities.
- **Coalescing before enqueue.** A voice first removes duplicates among its own identities (a fixed array of 32). The instance then merges equal identities across voices in a fixed open-addressed table of 2,048 slots per process call, keyed by (instance generation, source, form, level, page). The merged entry carries a 64-bit mask of the interested leases, and the streamer fills the page into every lease in that mask.
- **Rings by priority.** Each priority has its own fixed lock-free ring: current pages 1,024 entries, next pages 768, wrap targets 256 (2,048 in all, one maximal request batch). So a push is constant work.
  - The priorities are: the current frame of a sounding voice; the next 12 frames; a looping voice's wrap target within one page of its exit.
  - The streamer always drains the current ring first.
- **Overflow.** A push into a full ring is dropped. Equal priority keeps the older entries, and lower priorities never displace higher ones because the rings are separate. Overflow is expected when the streamer is delayed. A dropped current request ends in the miss rule if its page is absent at render.
- **Stale entries, validated per lease.** A merged entry's lease mask can span several voices and voice generations. So the entry keeps, for each lease in its mask, the voice generation and grid tick of that lease's request.
  - The streamer drops a lease from the mask when its voice has ended, changed generation, or issued a newer request for the same head.
  - It discards the entry only when the mask is empty.
  - It fills the page only into the leases still valid.
- **Replacement** is least recently used among a lease's windows not pinned by a current read.
- Page motion within a block beyond those predictions is covered by the next grid point's requests, or by the miss rule.

**Resident caches.** Per zone and level 0..4: the first 4,096 stored frames of the linear form from the entry, plus 73. Worst case 256 × 5 × 4,169 × 2 × 4 bytes ≈ 40.7 MiB.

**Tests.** A forced-handshake streamer that services a fixed number of requests per block, with voices moving across pages while changing levels. The miss counts and audio must equal a model of this contract, and an undelayed streamer must equal memory bit for bit.

### 13. What existing sessions will hear (for the release notes)

- **Unchanged:**
  - every gain setting and its arithmetic;
  - voices on the direct path;
  - trajectories of voices at or below 32.
- **Changed:**
  - every other rate-converted, transposed, detuned or pitch-modulated voice renders differently;
  - voices that exceeded 32 now play at 32, as section 10 shows in the application.

  The provisional single-read observations show the direction:
  - the top octave gets brighter (20 kHz from −4.44 to −0.38 dB for a 44.1 kHz sample in a 48 kHz session);
  - images and aliases fall far below their old levels within the stated bands, while transition-band content can still fold.

  The voice-output figures are S1's to state. Removing aliases removes their energy, so a bright sample pitched far up can measure quieter in RMS, with no general bound and no compensating gain.

Release-note text (paste-ready, to be finalized with S1's figures):

> ⚠️ **Sampler playback sounds different when a sample is pitched or plays at another sample rate.** The Sampler now converts with a band-limited reader instead of a four-point interpolator. A 44.1 kHz sample in a 48 kHz session keeps more of its top end and loses most of the faint image tones it had, and transposing up folds far less high content back down as aliases. Volume settings are unchanged, but a bright sample pitched far up can sound quieter, because the aliasing it used to add is mostly gone. Pitch now stops at 32 times the sample's speed: very high transpositions, especially of high-rate samples, play lower than before, and transit tells you on load, on export and while playing when that happens. A sample at the session's rate, played at its root key without tuning or modulation, sounds exactly as before. There is no setting to bring back the old sound.
>
> Samples are prepared during session or instrument loading. Prepared-sample memory budgets are configurable local settings, initially 256 MiB per patch and 512 MiB per instrument, in addition to original sample audio and other application memory. If preparation exceeds a budget or allocation fails, interactive loading offers retry or cancellation instead of silently omitting zones. During edits, Play, Record, and live notes continue using the previous version until the replacement is adopted; the application shows that status. An empty previous patch remains silent. Offline rendering waits for its chosen patch, so an export of the completed edit can differ from what played while the edit was pending.

### 14. Amendment ADR 0041 needs when this record is accepted

In Decided questions, the "Pitch and different sample rates" row needs two replacements:
- "resample in process with the existing four-point cubic arithmetic" becomes "resample in process through ADR 0061's voice reader (octave levels per zone and ADR 0056's reader)";
- "bounded to the existing maximum 256 source frames/output frame" becomes "bounded to 32 source frames/output frame (ADR 0061)".

The four-tap streaming sentences are replaced by section 12 when #271 lands.

## Departures from the 2026-11-13 decisions

The 2026-11-13 answers remain historical decisions. The following delegated rulings supersede the affected answers; the maintainer may overturn them.

| Earlier answer | Current ruling |
|---|---|
| CPU budgets in answers 1 and 4 | Accept section 7's baseline and additive ceilings, with both reference machines measured before release. |
| Interim reader in answer 2 | No separately shipping interim step exists before v0.8.0. Internal slices remain separate. |
| Range and enforcement in answers 3 and 5 | Keep the binding step limit of 32 and section 10's notices. |
| Memory policy in answers 6 and 8 | Keep reservation accounting; make budgets configurable and replace automatic silent-zone admission with atomic preparation and recoverable loading failure. |
| Preparation behavior in answer 7 | Prepare initial instruments during loading; use the adopted generation during live edits; retain the offline adoption barrier. |
| Milestones in answer 9 | The next release is v0.8.0. There is no earlier shipping milestone. |

## Evidence an implementation must carry

1. **Spectral pins,** each with the old cubic as its negative control: the 13.9 kHz image case, aliases an octave, two octaves and at 32 up. They are pinned only where IEEE-exact across platforms and proven with a Linux run before review.
2. **The steady-state sweep** of section 6.
3. **The switching contract** of section 5, with the threshold crossings verified.
4. **The four properties** of section 3, each by its own test, including One Shot on a loop-configured zone.
5. **Coverage.** A pad at note 108 on a zone with range 60..60 and root 60 (step 16), a matrix pitch route added by a live control while a note sounds, a session-rate change, and a voice that survives an edit. All play from prepared levels; the audio thread allocates nothing and waits for nothing.
6. **Prepared-key lifetime.** Data is shared across generations and released when its last generation retires.
7. **Independent references, never self-comparison.** `loops.rs` and `crossfade.rs` keep scalar references, rewritten independently. A reversed voice is compared with its own direction's reference.
8. **Positions** against an exact rational sequence; the x − O rounding bound.
9. **Finite protection and the direct path.**
10. **Readiness.** Initial loading completes only after adoption acknowledgement. Live Play, Record, and notes continue on the adopted generation during pending edits. Test delayed adoption, retained-slot pressure, control snapshots, and canceled or superseded completions. At fresh silent offline startup, adoption-only service leaves the frame counter and fingerprint unchanged. Delayed and immediate preparation produce equal prints and fingerprints. Play equals export under section 9's contract at three block sizes. Initial discarded attacks never replay.
11. **Memory lifecycle.** Test exact reservations across retained generations, a candidate, and canceled builds; configurable patch and instance budgets; refusal of invalid limit reductions; fallible allocation; atomic command failure; session-load cancellation and retry; and recovery without automatically silent zones or missing levels.
12. **The step-limit notices.** On load (definite and possible groups), the counters and the panel indication, and the export summary.
13. **Real time and gates.** No allocation or lock on the audio thread; the thumbv7em check of both core crates; the full workspace test.
14. **The goldens** that play a 44.1 kHz source in a 48 kHz session, re-pinned with a Linux run.
15. **The harness committed.**

## Slices (P and S1 in v0.8.0, S2 and S3 in v0.8.1 per the split of 2026-12-11; each lands alone)

| Slice | What | Keeps the design | Reopens it | After |
|---|---|---|---|---|
| **P** | Reader speed: output-identical work, then (only if needed) the summation-order amendment with its own decision; the feasibility bench on both machines, including the stacked four-read workload while B remains a candidate. The 0.7.x release line has ended, and the next release is v0.8.0. There is no earlier release for an interim Sampler fix. Slice P is in v0.8.0 (2026-12-11), provided it does not compete with release-critical correctness work; output-identical reader optimization may land separately as an implementation slice, without implying an earlier shipping release. | Projection inside both ceilings | Not, after the amendment route | this record accepted |
| **S1** | The harness: the voice bench and spectral program on today's cubic, and a test-only prototype of sections 3 to 5 measuring sections 5 and 6 against the independent reference; selects A or B | A or B meets the contract, and the steady-state targets are met | Neither switching method meets the contract, or a steady-state target is missed; any replacement target requires the recorded ruling and renewed judging specified in section 6. | this record accepted |
| **S2** | Preparation code with Evidence 4 to 6 and 11. **Inactive:** no preparation UI, delay, refusal or notice reaches a user while voices use the cubic | — | — | P, S1 |
| **S3** | Activation in one landing: voices on levels, the chosen switching, the direct path, finite protection, the step limit with its notices, publication with acknowledged initial loading and offline readiness, continued live use of the adopted generation during edits, configurable memory admission, recoverable loading failure, and pending-edit status, Evidence 1 to 3 and 7 to 15, the bench inside both ceilings, the Pi 5 pass, the release note | — | A ceiling missed after output-identical optimization | S2 |
| **S4** (with #271) | Section 12 | — | — | S3, #271 |

## Alternatives rejected

- **A direct stretched read in every voice:** the work grows with pitch.
- **The stretch held at a cap** (revision 3's S1).
- **Reading the old level at the new step for every transition** (revision 4): a jump from 1 to 32 asks a level for rates far outside the bounded range. Fallback B uses it only between adjacent levels, where it is bounded.
- **Preparing only the levels a zone's settings reach** (revision 5): pad notes outside the key range and live matrix routes escape it.
- **Cascaded levels:** more filter stages; one pass suffices with levels up to 16.
- **Whole-file levels:** neighbors' audio leaks in, and decimated loops round.
- **A shorter kernel for voices; a 2× oversampled source; keeping the cubic.**

## Delegated rulings the maintainer may overturn

1. **CPU:** Accept baseline ceilings of 25 % of one core on the smaller reference machine and 10 % of one core on the desktop reference machine identified in section 7, for 64 stereo voices at 48 kHz. The baseline covers reading, mapping, ordinary envelopes, gains and summation, with shaping off, corresponding to 81.4 ns and 32.6 ns per stereo voice frame. Additive allowances are +15 / +6 percentage points for shaping, +20 / +8 for every voice in a loop crossfade, and +20 / +8 for every voice in a fallback-B level transition. The fully stacked ceilings are 80 % / 32 %. Both reference machines must pass the applicable ceilings before release, using section 7's workloads and benchmark protocol. Slice P must establish feasibility before S2, including the stacked four-read workload while B remains a candidate; S3 measures the applicable workloads. These are engineering acceptance targets, not observed capabilities or worst-case scheduling guarantees. Benchmark times are reported measurements, never test assertions. A ceiling still missed after output-identical optimization reopens the decision; changing summation order requires the separate amendment specified in section 7. (Confirmed provisionally 2026-12-11; not final until the maintainer has the material tradeoffs not in the review summary.)
2. **Release:** Split (decided by the maintainer, 2026-12-11, and confirmed): slices P and S1 may land in v0.8.0, provided they do not compete with release-critical correctness work; slices S2 and S3 move to v0.8.1, which ships the complete sound fix. The ended 0.7.x line leaves no earlier release for an interim step.
3. **Quality:** Accept steady-state passband error at most -67 dB for content playing at up to 0.42 of the output rate, and alias output at most -72 dB for content that would play at 0.58 or above, measured against section 6's independent reference. For switching, criterion (a) requires windowed error power below 0.42 of the output rate, relative to input power, at -60 dB or lower for every specified input and sequence. Criterion (b) requires the largest sample-to-sample error step at transition frames to be at most twice the largest elsewhere; for fallback B, transition frames include every frame of its 12-frame crossfade. Criterion (c), the peak absolute error over the 64 frames from each switch, is reported rather than gated. Switches differing by two or more levels remain instantaneous under both methods and must still pass criterion (a), including the random and deterministic jump sequences; only their criterion (b) becomes reporting-only as well. Select A if it passes; otherwise test B against the same applicable gates. If neither passes, or a steady-state target is missed, reopen the decision. A replacement steady-state target requires the measured worst case, a 0.5 dB margin, a new recorded delegated ruling, and renewed judging. Windowed error power neither establishes inaudibility nor bounds peak clicks. (Confirmed provisionally 2026-12-11; not final until the maintainer has the material tradeoffs not in the review summary.)
4. **Memory:** Retain all four levels and exact reservation accounting. Make the 256 MiB patch and 512 MiB instance prepared-storage budgets configurable local settings; original sample audio and other application memory are additional. Do not automatically silence zones or reduce quality. Failed preparation preserves the committed patch and document. Interactive loading offers retry or cancellation; unattended loading returns the structured failure specified in section 8. Failed launch recovery preserves its snapshot and recording journals. (Confirmed provisionally 2026-12-11; not final until the maintainer has the material tradeoffs not in the review summary.)
5. **Readiness:** Initial loading completes only after adoption of the target generation and its composed control snapshot is acknowledged. Initial adoption can run without an audio device through exclusively owned adoption-only service. Before initial adoption, live notes are discarded without delayed attacks. During subsequent edits, live Play, Record, and notes continue on the adopted generation until the replacement is adopted; an empty adopted patch remains silent. Offline renders capture a fixed document and control target after pending commands resolve, then acknowledge adoption before the unchanged run-in. Cancellation or failure never silently substitutes the committed patch for the requested render target. Adoption-only service renders nothing and advances no frame counter, voice, envelope, or modulation state; fingerprint neutrality is claimed only for fresh offline startup with no sounding voices. Play equals export only when the same stable patch and control target is adopted before run-in, the live chain runs stopped for exactly that run-in, and there is no live input or streaming underrun. Pending or live edits, stopped keyboard playing, underruns, and other stopped durations are outside the equality claim. Preparation duration does not change a fresh offline print's initial state; live edit adoption timing remains dependent on completion and generation-slot availability. (Confirmed provisionally 2026-12-11; not final until the maintainer has the material tradeoffs not in the review summary.)

## History

- **Revisions 1 to 3 (2026-11-13)** built on ADR 0060's proposed reader, which was never accepted. The reader built since is ADR 0056 decision 8's. Revision 3 was settled, and the maintainer answered its questions (Departures).
- **Revision 4 (2026-11-26)** proposed octave levels. Its judging found six defects (transitions, coordinates, memory, speed, streaming, composite quality).
- **Revision 5** answered them. Its judging found five more:
  - a switch can add a transient (the −34.3 dB example);
  - reachable-level preparation missed pad notes and live controls;
  - readiness stopped short of adoption;
  - the step limit had no in-application notice;
  - streaming requests were counted in the wrong unit.

  It also confirmed 32 and v0.8.0 as binding.
- **Revision 6** answers them as follows:
  - switching becomes a measured choice between a candidate and a named fallback (section 5);
  - every zone prepares all four levels (section 3);
  - readiness is defined through adoption (section 9);
  - the step limit gets its notices (section 10);
  - streaming requests are coalesced with priorities (section 12).

  It also applies the judge's notes: the level-0 exception, the x − O rounding bound, the playhead qualification, the build-time split, the refusal at the patch limit, prepared versus total memory, and provisional observations.
- **Revision 6's judging** resolved reachability, the visible step limit and streaming, and accepted P and S1 as measurement gates. It found two more defects:
  - fallback B read past the first traversal's halo;
  - discarded offline pre-roll blocks advanced the adapter's frame counter, which sets free-running LFO phase.
- **Revision 7** answers them as follows:
  - the first-traversal halo is extended to 66 level frames, with memory and reservations updated, and transition tests just before both directions' first wraps;
  - B is defined by level difference, with corrected old-rate ranges;
  - adoption is serviced without processing blocks before the unchanged run-in;
  - play equals export is scoped to the existing run-in contract.

  It also applies the notes:
  - −60 dB stated as windowed in-band error power, and instant large-difference jumps as an accepted, measured tradeoff with deterministic cases and a reported peak;
  - unambiguous harness durations, the random-step distribution, and vibrato clipped at 32;
  - the stacked four-read workload and its ceilings;
  - the 73-tap exception, and one extra read per crossfade head;
  - one finite policy;
  - the reopening condition matched to silent zones;
  - the indicator's persistence and attribution;
  - the request rings' coalescing, priorities, overflow and stale removal;
  - worked memory and wait examples;
  - the confirmation list in MiB.

- **Revision 8 (2026-12-06)** records delegated rulings on the five confirmations and the amendments they require:
  - memory budgets become configurable local settings, with exact reservation kept and atomic admission instead of silent zones (section 8);
  - initial preparation belongs to cancellable loading, and live Play, Record and notes use the adopted generation while an edit is prepared (section 9);
  - the offline adoption barrier before the unchanged run-in is kept (section 9);
  - the release wording follows the end of the 0.7.x line: the complete sound fix ships in v0.8.0;
  - the maintainer may overturn the delegated rulings; the amended contracts require renewed judging.
- **Revision 9 (2026-12-06)** answers the judging of revision 8:
  - pending structural commands are serialized with other commands and apply only their intended change; Undo, Redo, Save, autosave, recovery and closing are specified for them (section 8);
  - unattended loads (command-line renders, tests, launch recovery) fail with a structured error and keep recovery material instead of waiting for a dialog (section 8);
  - initial adoption no longer needs an audio device (section 9);
  - the release note now describes configurable budgets, the loading pause and the previous-generation behavior (section 13);
  - the index title and slice S1's reopening condition follow the amended policy.
- **Revision 10 (2026-12-06)** answers the judging of revision 9 and is accepted by delegation after judging round 3:
  - an offline render never substitutes the committed patch for a canceled or failed target; the explicit fallback captures a new fixed target (section 9);
  - the live status distinguishes preparation, waiting for adoption and an empty previous patch, and follows the request identity so a stale outcome never clears newer status (section 9);
  - allocation and reservation failures name their interactive and unattended branches, and the reservation wait is bounded by the budget-failure rules (section 8);
  - the status states the acceptance by delegation and what acceptance does not certify;
  - the delegated CPU, Quality, Memory and Readiness rulings are self-contained, including the reporting-only measures and the stacked ceilings;
  - the title and the section 6 and 7 headings use the accepted terminology.

## Related

[ADR 0041](0041-sampler-one-instrument-three-views.md), [ADR 0056](0056-audio-clip-editor.md), [ADR 0055](0055-portable-math.md), [ADR 0037](0037-adaptable-core-small-hardware.md), [ADR 0035](0035-disk-backed-audio-sources.md). Issues #605, #474, #726, #237, #271, #495.
