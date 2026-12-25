<!-- transit-index
title: Per-strip job slots for the multicore strip render: one atomic state (`Idle`, `Published`, `Claimed`, `Reclaimed`, `Done`) and a block generation per strip; claim and reclaim are mutually exclusive compare-and-swaps from `Published`; only `Done` of the current block is mixed, once; overrun, admission, deferred-MIDI and quarantine policies from #124; slice 1 (the slot protocol in `transit-rt`) proves gates 1 and 2 for the slot
-->
# ADR 0029: Per-strip job slots for the multicore strip render

- **Status:** accepted 2026-10-29 (issue #124; proposed 2026-10-27). Slice 1, the slot protocol, is implemented in `transit-rt` `strip_jobs`; slice 2, the worker set and the deadline policy, in `transit-rt` `worker_set`; slice 3, the deferred-MIDI ring and the continuity test instrument, in `transit-rt` `midi_defer`; slice 4, the wiring into the live render path, in `crates/mix` `strip_pool`. The render workers are the default since 2026-10-29; `TRANSIT_RENDER_POOL=0` renders serially (deviation 18). Evidence: the gate 6 measurement on the reference hardware, 2026-10-28 ([benchmark](../benchmarks/2026-10-28-scarlett-render-workers-gate-6.md)), with #168 and #169 fixed after it, and the #130 endurance run, 2026-10-29 (eight hours at 64 frames with the workers on: the click sample-stable, no drift, no backend errors). Amended 2026-10-29 for #174: dependency-aware scheduling, see the amendment at the end; its slice 1 is implemented (section 10) and, since 2026-10-29, the default for keyed plans: they render through the task graph, `TRANSIT_RENDER_GRAPH=0` renders them serially (deviation 19; evidence: the section 8 measurement on the reference hardware, [benchmark](../benchmarks/2026-10-29-scarlett-keyed-session-graph-vs-serial.md), the gain-reduction regression of #179 and the scheduling-condition equivalence of #210). Slices 3 and 4 of the amendment remain proposed. Section 11 (slice 2, the tail) is implemented behind `TRANSIT_RENDER_TAIL=1`; the serial tail remains the default pending the paired measurement. Amendment for #742 accepted 2026-11-17: complete state records shorten the scheduling-condition gate's post-fault window; see the end.
- **Date:** 2026-10-27
- **Amends:** [ADR 0012](0012-midi-device-layer.md) gate G1 and [ADR 0013](0013-unsafe-only-in-transit-rt.md) (the lock-free fan-out it names as a `transit-rt` residual)
- **Reopen when:** the slot needs a field written outside its transitions, a second publisher appears, or a later slice cannot keep the callback's bound with this state machine.

## Context

The render pool (`crates/mix/src/render_pool.rs`) is rayon: its injector allocates every ~63 pushes, the callback waits on a latch, and a starved worker makes a late block. Serial was the realtime default on that evidence. #124 replaces it with a fixed worker set owned by `transit-rt`, and froze six correctness gates on 2026-10-27 (issue body, "Correctness gates", and the design notes of 2026-10-26 and 2026-10-27). This ADR records the ownership protocol those gates rest on.

## Decision

Each strip has one `JobSlot`: an `AtomicU8` state and an `AtomicU64` generation (the block it was published for), plus a fault counter written only on a refused transition. A `JobSet` is a `Box<[JobSlot]>` of fixed capacity (the most strips), built once off the audio path; nothing after construction allocates. The callback is the only publisher; workers only claim and complete.

| From | Operation | To | Who | Ordering on success | Refused (counted fault) when |
|---|---|---|---|---|---|
| `Idle` | `publish(g)` | `Published` | callback | Release (generation and inputs visible to the claimer) | not `Idle`; `g` not newer than the slot's last |
| `Published` | `try_claim()` | `Claimed` + `ClaimToken` | worker | CAS, Acquire | never; a lost race is `None` |
| `Published` | `reclaim()` | `Reclaimed` | callback | CAS, Acquire | never; a lost race is `false` |
| `Claimed` | `complete(token)` | `Done` | the claiming worker | CAS, Release (the worker's writes) | not `Claimed`; a token passed to another slot (its own slot still completes) |
| `Done`, generation `g` | `consume(g)` returns `Ready` | `Idle` | callback | Acquire | `Done` with a generation newer than `g` |
| `Done`, older generation | `consume(g)` returns `Stale` | unchanged | callback | Acquire | |
| `Done`, `Reclaimed` | `retire()` | `Idle` | callback | Acquire (a late worker's writes before buffer reuse) | from `Idle`, `Published` or `Claimed` |

**Gate 1 invariant.** Per publish at most one of claim and reclaim succeeds: both are a CAS from `Published`, and `Published` is re-entered only by a publish, which needs `Idle`, which only the callback reaches, from `Done` or `Reclaimed`. The token is the only way to complete, so a worker that lost the claim cannot.

**Per-block rule** (#124, follow-up 2). At each block the callback reads every slot first: `Idle`, publish; `Done`, retire unread (a late result) and publish; `Claimed`, skip the strip and count an overrun. At the deadline it reclaims the unstarted (within the admission limit) and renders them inline, consumes what is `Done` for this block, and counts what is still `Claimed` as an overrun.

**Policies decided in #124, recorded here.** Overrun, admission and retirement are implemented by slice 2 (`worker_set`); deferred MIDI by slice 3 (`midi_defer`, rules below); the default is slice 4.

| Policy | Rule |
|---|---|
| Overrun | A claimed strip is never canceled, re-run or rendered inline. The callback waits for `Done` no later than its deadline; past it the strip is silence for the block, a counted stream fault, and the slot is republished only after `Done` is observed and retired. Holding the block instead (a late block, no gap) becomes an option only if the bench shows it is ever better. |
| Admission | The callback reclaims only as many unstarted strips as fit in the time left, by each strip's measured cost; the rest are overruns. A starved pool degrades to serial with gaps, never to a late block. **Amended (#168, deviation 16):** the measured cost is the strip's worst case, a strip with no history or a recent overrun is never reclaimed for an inline render. |
| Deferred MIDI | Events of a skipped block carry forward to the next processed block at offset 0, in order, in a fixed-capacity per-strip ring; a collapsed on/off pair gets the off one sample later; on overflow note-ons and ordinary controllers go first, the release class (note-off, sustain-off, All Notes Off, All Sound Off) stays, and past that the queue becomes All Sound Off + All Notes Off. Overflows are counted; recording is unaffected (capture at ingress and device) with an overrun marker in the take journal. |
| Retirement | Engine retirement gives each outstanding slot a bounded wait, then quarantines: the worker thread is abandoned, the instance never freed or reused, the fault logged with the plug-in's name. |
| Default | Serial stays the default unless the bench meets gate 6. **Met (2026-10-29):** the render workers are the default; `TRANSIT_RENDER_POOL=0` renders serially (deviation 18). |

## Deferred MIDI (slice 3, `midi_defer`)

A `DeferSet` holds one `DeferRing` per strip, each a fixed buffer of the caller's capacity (at least 2), allocated in `DeferSet::new`; nothing after it allocates. The event is a 24-byte `Copy` struct: `status`, `data1`, `data2`, `offset` (the sample offset within its block), `block` (the generation it belonged to, stamped on defer and kept on delivery) and `tag` (slice 4: an opaque caller value the ring carries unchanged through defer, the overflow compaction, the end-of-block carry and delivery; `Event::NO_TAG` from the constructors and on every event a silence generates). The mix crate keeps each event's identity (source, sender note id, binding, due frame) in a side table and puts its index in the tag, so a carried note-off still ends the voice its note-on started.

**One producer, one consumer, one thread.** The audio callback defers after a block and drains at a later block; `defer_block`, `deliver` and `drain_into` take `&mut self`, so the ring needs no atomics and no lock. Only the fault counters (`DeferStats`, shared through an `Arc` cloned off the audio path) are atomics, readable from any thread.

| Step | Rule |
|---|---|
| Who defers | `should_defer(outcome)` is true only for `Overrun(Busy)` and `Overrun(Unstarted)`; `defer_for` checks it. A `Late` strip's worker consumed its block's events; `Faulted` is replaced; `Mixed`, `Inline`, `NotPublished`, `Pending` have nothing to carry. |
| Landing | An event of block `g` at offset `o` lands in block `now` at `o - (now - g) * block_len`, clamped to `0..=block_len - 1` (`landing`). An event of a skipped block is in the past, so it lands at offset 0. |
| Order | Delivery keeps the original order, across several skipped blocks too; offsets never decrease (an event lands no earlier than the one delivered before it). `deliver` delivers the deferred events and then the block's live events under the same rule. |
| Collapsed pair | A note-off (or note-on with velocity 0) that would land on the sample of the note-on of the same channel and key delivered in the same call moves one sample later. |
| End of block | If that would pass `block_len - 1`, the note-off and every event behind it (live events included, deferred with generation `now`) stay in the ring for the next processed block, where they land at offset 0. No zero-length note, no reordering; counted as `carried`. |
| Overflow | When a block's events do not fit, the oldest events outside the release class are dropped (note-ons, ordinary controllers, pitch bend, pressure, program changes), the new block's own only after every older one; the release class stays: note-off, note-on velocity 0, CC 64 below 64 (sustain off), CC 66 below 64 (sostenuto off), CC 120, CC 123. One pass over the ring and the new events. |
| Silence | If the release class alone does not fit, the ring's content is discarded and the strip is silenced on every channel the discarded events used plus the strip's own (`set_channel`, channel 1 by default): a 16-bit channel mask, no stored events. Events deferred while silenced are dropped and their channels join the mask. The next drain emits, per channel in the mask (lowest first), CC 120 All Sound Off, CC 123 All Notes Off and CC 64 = 0 at offset 0 (CC 120 does not lift a held sustain pedal on a real instrument), then the block's live events, and clears the mask. Nothing allocates. |
| Counters | Per strip and for the set: `deferred`, `dropped` (every event the overflow rule discarded, the silence's included), `silences`, `carried`; `overflow_faults` = dropped + silences; `refused` for a strip out of range. |

The continuity test instrument (`midi_defer::testing::ContinuityInstrument`, feature `testing`) processes blocks given their transport position, records holes (transport time never processed), overlaps, every event with the sample it landed on, out-of-block and unsorted offsets, orphan note-offs, zero-length notes and restrikes, and reports stuck notes and pedals. Its trace and hole lists are preallocated, so it can sit on an allocation-armed path in slice 4.

## Preconditions for callers

The slot enforces its transitions; these rules are the caller's, and the executor's refutation review checks them.

| Rule | Detail |
|---|---|
| Single publisher | `publish`, `reclaim`, `consume`, `retire` and `JobSet::begin` only from the audio callback; `state`, `counts`, `faults` and `for_each_pending` from anywhere. Workers only `try_claim`/`try_claim_next` and complete. |
| Buffer ownership follows the slot state, by convention | Touch a strip's buffers and instance only while holding its `ClaimToken`, after a successful `reclaim`, or after `consume` returned `Ready` (until the next publish). Never on `state() == Done` alone: a `Done` result is read only through `consume`. |
| Faults are failures | `faults()` counts refused transitions in every build; tests outside `transit-rt` assert `faults() == 0` (inside it, a refusal already fails the test). |
| One `WorkerSet`, owned by the callback | Its block methods (`begin_block`, `publish`, `wake`, `finish`) take `&mut self`, which makes the single publisher a compile-time rule; `stats`, `outcomes` and `jobs` are reads. |
| Inputs only when not busy, after `begin_block` | Write a strip's inputs only after this block's `begin_block`, before its `publish`, and only when `is_busy(strip)` is false: a busy strip's buffers belong to a worker until a later `begin_block` retires its result. |
| Mix only `Mixed` and `Inline`, in the window | After `finish`, a strip is mixed only when its `Outcome` is `Mixed` or `Inline`; `Overrun` is silence; `Faulted` is silence. Read a strip's outputs only between `finish` and that strip's next `publish`, and read the outcomes before the next `begin_block` (which resets them). |
| Never republish a faulted instance | A strip whose runner panicked (a `Faulted` outcome, or a late result that panicked, seen at a later `begin_block`) is suspect: `publish` refuses it (`PublishRefused::Suspect`) until the caller has replaced the instance and called `clear_suspect`. |
| The inline closure must not panic | An unwind through `finish` leaves the block unresolved; the caller catches inside the closure (as `guarded` does in `crates/mix`). |
| Never drop a `WorkerSet` on the audio thread | `Drop` runs `shutdown`, which sleeps while it waits (up to 1 s); retire the set through the garbage path. |
| Defer only what the strip missed; deliver before its next render | Defer with `defer_for` (or `defer_block` after `should_defer`) after `finish`, with the events the block would have delivered; at the strip's next processed block call `deliver` with that block's live events before its `publish` (or `drain_into`, then live events no earlier than `Drained::floor`, and none while events are carried). |
| Never reuse a quarantined instance | A strip named in a `Quarantine` report keeps its instance and buffers alive and unused for the life of the process. |

## Slice 4: the wiring (`crates/mix` `strip_pool`)

An engine has render workers only after `MixEngine::start_render_workers` (control thread; cores minus one, at most `MAX_RENDER_WORKERS`, promoted once at start unless `TRANSIT_RENDER_NO_PRIORITY=1`). Playback starts them unless `TRANSIT_RENDER_POOL=0` set `FORCE_SERIAL` (the opt-out, deviation 18); the per-block path is taken only while `serial_forced()` is off, the plan has no sidechain key and phase 1 has at least `PARALLEL_STRIPS` strips (or a strip is still away). Offline renders never have workers (they keep Rayon's global pool). The rayon render pool and its process-global are removed. No `unsafe`: each strip index has a cell, a `Mutex<Job>` holding a spare strip and the block's inputs, taken only with `try_lock`.

**One block** (`StripPool::render`, after `render_active` cleared the busses and aligned keys):

1. `begin_block(g)`. A strip whose worker has finished (no longer busy) comes home: its late result was retired unread by `begin_block`.
2. Per phase-1 strip: deliver its deferred MIDI (ring, then the live events taken while it was away) into its instrument's queue; a strip that reads the live input or the hardware renders on the callback; a strip still away is published only to be skipped (`Overrun(Busy)`); otherwise it is sent into its cell (the table keeps a spare with the strip's routing state and identity) and published.
3. `wake(published)`; the callback renders its own strips while the workers run.
4. `finish(deadline, inline)`; the inline closure renders the strip from its cell exactly as the serial path does (`guarded(process_strip)`).
5. `Mixed` and `Inline` strips come home (their job must carry this generation, else silence and a counted fault); `Overrun(Unstarted)` comes home unrendered (its queue keeps its events); `Overrun(Late)` stays away; `Faulted` comes home silent and suspect. The mixdown measures and routes only strips that are home and not silent. The live MIDI of `Busy` strips goes to `defer_for`.

**Tempo-map sub-blocks (#254).** Each is a complete keyed or plain render block with a new worker generation; all share one deadline resolved from the original host block, and host block/overrun/overshoot counts count once (each strip under its first overrun cause), while worker execution figures retain the sub-block attempts.

**Deadline.** `start + period * share`, where `start` is `Instant::now()` at `render_active`'s entry and the period is `frames / sample rate` of the block. The share is 150% of the period when the device's callback period is 1.5 ms or less (up to 72 frames at 48 kHz, so 64 frames gets 150% and 128 gets 100%) and 100% above it (`transit_mix::default_strip_deadline_percent`, the default share below); `TRANSIT_STRIP_DEADLINE_PERCENT` overrides it at every size for measurement. Below 100 the rest of the period covers the auxes, the masters, the output copy and the driver; at 100 and above they run after the strips' deadline, inside the driver's slack. `MixEngine::set_strip_deadline` overrides it for tests and the bench; while a test arms the deterministic deadline (section 8), neither applies.

**Deadline share, a measurement knob (#172).** `TRANSIT_STRIP_DEADLINE_PERCENT` sets the strips' share of the period, a whole number from 25 to 300 (anything else is logged once and ignored). It is read once per process where the engine starts its render workers, kept by the pool (no clock or environment read on the callback), logged beside the worker count, and printed in the diagnostics report's `Strip deadline` row. It moves the one deadline: `finish` waits to it and the inline admission measures the time left to it, measured as today (from the device callback's entry when playback passes one with `MixEngine::set_block_deadline`, which it computes with the engine's share, `MixEngine::strip_deadline_percent`, through the same rule, `strip_deadline_share`). It has no effect with the pool off. Above 100 the callback can run past its period while it waits for a slow strip, which is what serial does with the same spike. It exists so the gate 6 runs on the Scarlett can be repeated at other shares (the bench takes it too); set, it overrides the default share below at every buffer size, and the report row and the log say so (`Strip deadline: 75% of the period (TRANSIT_STRIP_DEADLINE_PERCENT)`).

**Default share (#172, decided 2026-10-28).** The maintainer's decision of 2026-10-28: 150% of the period when the block period is at most 1.5 ms, 100% above; 64 and 128 frames at 48 kHz are the measured instances. `TRANSIT_STRIP_DEADLINE_PERCENT` still overrides it for measurement. Without the override the share follows the device's callback period (`default_strip_deadline_percent(frames, rate)`, the 1.5 ms line inclusive). At 48 kHz that is 64 frames (1.33 ms) against 128 (2.67 ms), the two sizes measured; the line itself falls at 72 frames (exactly 1.5 ms), so 65 to 72 frames at 48 kHz also get 150%; 64 frames at 44.1 kHz (1.45 ms) and 128 at 96 kHz (1.33 ms) get 150%. The rule is in time, not frames, because what the strips have to fit in is the period. The pool is built before the device opens (the engine's largest block at its plan's rate stands in), so playback hands the engine each callback's device frames and rate before its blocks (`MixEngine::set_device_block`, from the callback's thread-local entry record, in `plan_bridge::Audio::set_callback_deadline` before the block's deadline is computed, so a changed callback gets the new share in its first block): a new length or rate resolves the share again, the same pair costs one compare, and nothing on the callback reads the environment, a clock or the allocator for it. A reopen at another buffer size builds a new engine and pool, and a driver that changes its buffer without a reopen is followed at its next callback. The share follows each callback's actual length, so a driver that delivers variable lengths around the threshold changes the deadline per callback and nothing else. The report row says the share in effect and where it came from (`Strip deadline: 150% of the period (default for 64 frames at 48 kHz)`), and so does the log at the pool's construction and at the device's open. The measurement (Scarlett, 48 kHz, build `ee038d33`, pool on, ten minutes per run; [benchmark](../benchmarks/2026-10-28-scarlett-render-workers-gate-6.md#share-runs)):

| run | strip overrun blocks at 75 / 100 / 150 | longest callback at 75 / 100 / 150 |
|---|---|---|
| 64 idle | 1,565 / 406 / 73 | 2.5 / 2.0 / 3.1 ms |
| 64 under compile | 2,081 / 594 / 111 | 2.2 / 2.6 / 3.0 ms |
| 128 idle | 47 / 18 / 33 | 2.8 / 26.7 (one unattributed event) / 4.3 ms |
| 128 under compile | 73 / 29 / 18 | 4.1 / 4.1 / 4.3 ms |

At 64 frames the share is the lever: the holes fall about twenty-fold from 75 to 150 while the longest callback stays at 2 to 3 ms, and every run that kept its log had 0 driver overloads and 0 stream errors; at 128 the three shares are within noise of each other. The maintainer's listening pass (64 frames, 150%, about six minutes, the last part under a full workspace compile) was smooth until the compile pegged every core, and the slight break-up then was the audio thread itself preempted (a 4.9 ms wake gap, outside any share; 0 driver overloads, 0 stream errors). Rationale: at small buffers a callback that runs late inside the driver's slack is the trade the hardware already absorbs, while a dropped strip is a guaranteed hole; at larger buffers the holes are already rare and the full period is the principled line.

**Caller preconditions, where each is honored.**

| Precondition | Where |
|---|---|
| Single publisher | `StripPool` owns the `WorkerSet`; only `render_active` (the callback) and `adopt_plan`/`render_workers_settled` (the callback, between blocks) reach it. |
| Buffer ownership follows the slot | A strip's state moves into its cell before `publish` and back only after `finish` resolved it (or, between blocks, when its slot is no longer `Claimed`; see deviation 12); every access takes the cell's lock with `try_lock`. |
| Faults are failures | `StripFaults::conflicts` counts refused borrows, wrong-generation results and refused publisher calls; the tests assert 0. |
| Inputs only when not busy, after `begin_block` | Delivery and `send` happen after `begin_block` and only for a strip that is home (a busy strip is always away). |
| Mix only `Mixed` and `Inline`, in the window | `is_silent`/`is_away` gate the meter and `route_into`; outcomes are read before the next `begin_block`. |
| Never republish a faulted instance | A suspect strip stays silent until its strip's generation changes (a new instance from a plan, ADR 0007's per-plug-in replacement), then `clear_suspect`. |
| The inline closure must not panic | `Job::render` uses `guarded`. |
| Never drop a `WorkerSet` on the audio thread | `into_retired` (control thread) shuts the workers down with a 500 ms bound and brings every strip home; a worker that does not return is quarantined and logged with its track and plug-ins. |
| Defer only what the strip missed; deliver before its next render | `defer_for` after `finish` for every strip with live events (it defers only `Busy` and `Unstarted`); `deliver` after `begin_block`, before that strip's `publish`. |
| Never reuse a quarantined instance | Its strip stays in its cell, leaked with the worker's state; `Retired::instances` leaves it out. |

**While a strip is away** the engine's other entry points cannot reach its instrument. `queue_event` checks what it can without it (epoch, port, binding, transport), tags the event with its identity and parks it in the strip's live buffer (`Queued`); a seek, reset, All Notes Off, transport change or revocation is a pending flag applied when the strip is back; Stop, panic and All Notes Off also drop every parked event (a parked note-on never starts after Stop). A plan is adopted only when every strip is home (`RejectReason::StripsInFlight`; playback defers the publication while `render_workers_settled` is false), and the parked MIDI is delivered into the instances before the moves.

**Stream faults.** `StripFaults` (overruns by cause, late results, inline and callback renders, refused inline renders by reason (deviation 16), faulted renders, suspect blocks, protocol faults, deferred-MIDI events, overflows and silences) reaches `CallbackTelemetry::strip_faults` and the diagnostics report beside the over-budget callbacks (`docs/troubleshooting.md`, "Render worker figures"). `MixEngine::block_overruns` feeds the take journal: while a MIDI pass records, a block with an overrun leaves an `{"overrun":{"frame","strips"}}` line. The take is unaffected: MIDI is captured at admission (`player/audio.rs`, `service_midi`), before any render, and audio by the input callback (`record.rs`).

**What is measured.** `crates/mix/tests/render_headroom.rs` (ignored; release): serial and workers at 64 and 128 frames, idle and under load, late blocks per 2000, render time p50/p95/p99/max, overruns by cause, inline renders, continuity holes and stuck notes; dev-machine numbers in [the 2026-10-27 benchmark](../benchmarks/2026-10-27-ryzen-5900x-render-workers-serial-vs-pool.md). They were not the decision: the default stayed serial until the maintainer's run on the reference hardware (the Scarlett at 64 and 128, ADR 0012 G1) showed the workers at least as reliable on deadlines (gate 6, met 2026-10-28; the default flipped 2026-10-29). Finding: under a full CPU load the workers path had late blocks (3 to 39 per 2000, up to 18 ms) with no overrun counted, because `finish` yielded between sweeps and on Windows `yield_now` hands the core to normal-priority threads for a quantum. Fixed in the slice 4 review (deviation 4 amended: spin bounded by the deadline): the same rows read 0 late blocks. The strips' deadline is now measured from the device callback's entry (`MixEngine::set_block_deadline`), and a wait that ends more than 100 µs past it is counted (`deadline_overshoots`).

## Correctness gates (#124) and what slices 1, 2 and 3 prove

| Gate | Requirement | Slice 1 (`strip_jobs`) | Slice 2 (`worker_set`) | Slice 3 (`midi_defer`) | Later slices must prove |
|---|---|---|---|---|---|
| 1 Exclusive execution | one executor per publish | **Proven for the slot:** threaded claim/reclaim race with injected spins and yields; free-running per-block test with a reentry guard; exhaustive operation sequences (depth 8, two actors) against the table | **Proven for the worker set:** real parked workers and the inline path under one reentry guard and a strictly growing generation check per strip; free-running, 1500 blocks in each of five configurations (1, 2, 3, 3 and 5 workers) with random spins, strips slower than a block and stalls released up to 20 blocks later; the payload hand-off checked in both directions through the workers | not affected (the ring is the callback's own state) | slice 4: the real strip processor under the same guard; the payload orderings on an ARM runner or under loom |
| 2 No incomplete or stale audio | only `Done` of this generation is mixed | **Proven for the slot:** `Ready` only for `Done` of this generation and only once; `Stale` retired unread; exhaustive per-block interleavings over three blocks | **Proven for the set:** `Mixed` only from `consume` returning `Ready`, cross-checked against the generation the executor ran; `Unstarted` and `Busy` strips never executed for the block; late results retired unread at the next `begin_block` (`late_results`) | not affected | slice 4: the mixdown reads a strip only on `Mixed` or `Inline` |
| 3 Bounded waiting and storage | no wait past the deadline; admission; event ring | groundwork only: every operation is wait-free and allocation-free (allocation-armed test) | **Proven:** `finish` never waits on a `Claimed` slot past its deadline (one stalled strip of eight: it returns after the deadline and less than 200 ms past it, the strip is `Overrun(Late)`, skipped next block as `Overrun(Busy)`, and resumes after release); admission from a per-strip cost EWMA (inline renders at most budget / cost, a strip that cannot fit never started, overshoot at most one strip's cost; with time to spare every unstarted strip is rendered inline); zero allocations on `begin_block`, `publish`, `wake` and `finish` and in the worker loop between runner calls, and no allocation retiring an idle set | **Proven for the ring:** fixed capacity per strip from construction; every defer and drain bounded by capacity plus the events passed; zero allocations on defer (empty, past capacity with the drop pass, silence, while silenced) and on drain and deliver (empty, full, silenced, with the end-of-block carry) under the allocation-armed helper | slice 4: the starved gate and block-time percentiles on the bench |
| 4 MIDI and state discontinuities | carry-forward and overflow rules | none | none (the set reports `Overrun(Busy)`, the hook slice 3 needs) | **Proven for the ring, driven directly:** order and offsets from one and two skipped blocks (offset 0, original order across blocks); the clamp at `block_len - 1` and non-decreasing offsets; the collapsed pair split by one sample (per channel and key, across blocks, across deferred and live); the on-at-last-sample off carried to the next block with the events behind it; overflow drops the non-release class oldest first and keeps the release class; past that the silence covers every channel the discarded and the dropped-while-silenced events used plus the strip's own, each with All Sound Off, All Notes Off and sustain off at offset 0, the flag set and cleared by the drain, counters exact (`carried` equal to what the ring kept); the release class, CC 66 off included; `should_defer` true only for `Busy` and `Unstarted`; 300 random runs through the continuity instrument with skipped runs of 1 to 4 blocks: zero stuck notes and pedals, every off strictly after its on, every event exactly once in played order, one hole per skipped block; 300 overflowing runs (capacity 2 to 8, three channels, sustain pedal presses): zero stuck notes and pedals, some silences covering several channels, delivered a subsequence of played, delivered + dropped = played + the events the silences emitted; both property tests also pass on seeds 5000 to 6500 (`TRANSIT_MIDI_DEFER_SEEDS`) | slice 4: the wiring in `crates/mix` (defer on `Busy` and `Unstarted`, `deliver` before the strip's next publish, the conversion to and from `PluginEvent` keeping voice ids), the overflow counters as stream faults next to overruns, the take-journal overrun marker (recording unaffected), and the continuity instrument driven through a real worker set with injected stalls; on the bench, a sustained synth note through a forced overrun resumes without a stuck note |
| 5 Retirement | bounded wait, quarantine | none (a dropped token leaves the slot `Claimed`, which quarantine will detect) | **Proven:** `shutdown(bound)` returns an idle set at once; with a stalled worker it returns within the bound plus slack, reports the worker and its strip and leaves the slot `Claimed`, and the released worker later finishes into leaked state without harm; a runner panic is caught, the slot completed and the strip reported `Faulted` | not affected | slice 4: the engine retires through it and logs the plug-in's name; a quarantined instance is never reused |
| 6 Measured improvement | bench, continuity | none | none | the continuity instrument (holes, stuck notes, event trace), driven directly | slice 4: wiring into `crates/mix` behind the serial default, the #124 test matrix, the measurement, the continuity instrument through a real worker set with injected stalls, and the default decision |

### What slice 4 proves (`crates/mix/tests/render_workers.rs`, `crates/mix/src/render_pool.rs` tests)

| Gate | Slice 4 |
|---|---|
| 1 Exclusive execution | **Proven for the real strip processor:** six continuity instruments through a real worker set for 3000 paced blocks with worker stalls of 2 to 10 ms injected; a reentry guard in each instance and the cells' `try_lock` (zero refused borrows). The payload orderings on an ARM runner or under loom stay open. |
| 2 No incomplete or stale audio | **Proven:** only `Mixed`/`Inline` strips whose job carries this block's generation are mixed; serial and workers bit-identical over 40 blocks of 16 strips with inserts. |
| 3 Bounded waiting and storage | **Proven on the callback:** zero allocations and frees over 1200 blocks with stalls, overruns, inline renders and parked MIDI; **measured** on the dev machine (see above); the starved gate on the maintainer's hardware is open. |
| 4 MIDI and state discontinuities | **Proven through the mix:** zero stuck notes and pedals, zero orphan offs, restrikes, zero-length notes and unsorted events over 3000 blocks of live notes and sustain; a ring overflowing while a strip is away drops and silences without leaving anything stuck; a stop while a strip is away drops what was parked for it. Every hole in an instrument's time equals a counted `Busy` or `Unstarted` overrun (samples = overruns × block). |
| 5 Retirement | **Proven:** retirement returns within the bound with a worker stalled inside a plug-in for 4 s, quarantines it (its instance is not handed back) and brings every other strip home; a plan waits while a strip is away and is adopted once it is back. |
| 6 Measured improvement | **Met on the reference hardware.** The Scarlett at 64 and 128 frames, idle and under compile: over-budget callbacks fall by a factor of 65 to 645 with the workers ([gate 6 benchmark](../benchmarks/2026-10-28-scarlett-render-workers-gate-6.md)); the #130 endurance run held eight hours at 64 frames with the workers on (the click sample-stable, no drift, no backend errors). The workers are the default since 2026-10-29. |

## Notes for slices 3 and 4 (from the slice 2 review)

- Slice 3 (done): defer MIDI only for `Overrun(Busy)` and `Overrun(Unstarted)`; a `Late` strip's worker consumed its events (`should_defer`).
- Slice 4 (done): the ring's event carries a caller tag; the mix crate keeps each event's identity in a per-strip side table and admits it again into the instrument's queue with it. A silence releases every source the instrument holds (`release_all`), not only the channels the ring saw.
- Slice 4: pass `wake(count)` the number of strips published; read outcomes before the next `begin_block`; retire the set (and quarantined instances) through the garbage path, never on the audio thread; on Linux `SCHED_FIFO` a `yield_now` in `finish` can hand the core to a same-priority worker, so keep the workers at or below cores minus one, or below the callback's priority, and measure it. **Amended (slice 4 review):** `finish` no longer yields (deviation 4). On Linux `SCHED_FIFO` a `sched_yield` buys nothing anyway (it yields only to a same-priority thread, never to the load); keep the workers at or below cores minus one and one priority step below the callback, and measure on Linux and on the Scarlett before the default.
- The busy skip in `wake` is ordered against the worker's `current = 0` by a `SeqCst` fence on each side (store-buffering pattern); a slice that changes either side keeps the pair.

## Deviations from #124

| # | #124 says | Implemented | Why |
|---|---|---|---|
| 1 | `retire` is `Done -> Idle` | `consume` returning `Ready` is itself the `Done -> Idle` transition; `retire` covers an unread `Done` and `Reclaimed` | "ready once" without a field written outside the transitions |
| 2 | a stale `Done` is a counted fault | a stale `Done` is the normal overrun path (`Stale`, retired unread); the fault is a `Done` newer than the block asked for | a strip skipped at block N+1 whose worker finishes before the deadline read is `Done(N)` at N+1 by design |
| 3 | a debug assertion in tests | a refused transition asserts only in `transit-rt`'s own tests (`cfg(test)`); everywhere else, debug builds included, it is counted | no panic on the audio thread of a debug build |
| 4 | the callback waits for `Done` up to the deadline (no wait policy given) | `finish` sweeps the open slots; after a sweep without progress it spins (32 `spin_loop` hints) and sweeps again, checking the clock once per sweep; never a yield, a lock, a park or a sleep (amended in the slice 4 review: it used to call `yield_now` after 64 spinning sweeps) | a yield on Windows is `SwitchToThread`, which hands the core to any ready thread, normal-priority load included, for up to a scheduler quantum: under load that made late blocks with no overrun counted (measured, slice 4). A spin can starve a worker that shares the callback's core, but only until the deadline: the worst case is a counted `Late` or `Unstarted` overrun, the honest failure. A park would need a wake from the worker on every completion |
| 5 | at the deadline, overrun the rest | an unstarted strip the admission limit refused stays claimable by the workers until the deadline; at the deadline it is reclaimed and retired unrendered (`Overrun(Unstarted)`) | a worker that started it after the deadline would hold the strip into the next block and turn one overrun into two |
| 6 | a worker unwinding from a plug-in panic leaves the slot `Claimed`: catch it and quarantine | the worker loop catches the panic, completes the slot and reports the strip `Faulted` (`runner_panics`); the worker lives on; the strip is suspect (also for a panic in a late result) and is not published again until the caller replaces the instance (`clear_suspect`) | the thread is sound after a caught panic; only the instance is suspect, and quarantine is for threads that cannot be joined |
| 7 | at block start a `Claimed` slot is skipped and counted | `begin_block` marks the strip busy; the overrun is counted when the caller publishes it (`Published::Skipped`, `Overrun(Busy)`), and its result is retired only at a later `begin_block`, even if the worker finishes mid-block | a strip the plan no longer renders is not counted; results are never retired mid-block |
| 8 | carried events land "at offset 0" | at offset 0, then non-decreasing in original order: a collapsed off one sample later, everything after it no earlier | a block's events are delivered sorted, and a later event may not overtake an earlier one |
| 9 | (not stated) | an off that cannot be split from its on before the block ends waits for the next processed block with every event behind it, live ones included | no zero-length note and no reordering; reachable only when about `block_len` collapsed pairs pile up in one block |
| 10 | "the queue becomes All Sound Off + All Notes Off" | All Sound Off, All Notes Off and sustain off (CC 64 = 0), generated at the drain for every channel the discarded events used (and those dropped while silenced) plus the strip's own; events deferred while silenced are dropped until the drain | the discarded events may hold note-offs and pedal releases on any channel, so one channel left notes stuck on the others (the slice 3 review reproduced 228 stuck notes over 300 seeds); CC 120 does not lift a held pedal, so the sustain off is sent explicitly |
| 11 | release class: note-off, sustain-off, All Notes Off, All Sound Off | those, plus note-on velocity 0 and sostenuto off (CC 66 below 64); the other pedals (soft, hold 2) are droppable | a dropped sostenuto-off leaves its held notes sounding like a dropped sustain-off; soft and hold 2 release no note |
| 12 | (slice 4) read a strip's buffers only through `consume` | between blocks (`render_workers_settled`, before an adoption) an away strip whose slot is no longer `Claimed` is taken back from its cell and its parked MIDI is delivered into its instrument at once (review F1: otherwise the next event, admitted directly, overtook it); its slot stays `Done` until `begin_block` retires it unread; an event for a home strip that still holds parked events parks behind them | without it a strip that is late every other block would keep a plan from ever being adopted; the cell's mutex orders the worker's writes, and a slot that is not `Claimed` is never touched by a worker again until the next publish |
| 13 | (slice 4) `defer_for` after `finish` with the block's events | the mix crate admits live events between blocks, so an event for a strip that is away is parked when it arrives, in the strip's live buffer; at the strip's next processed block `deliver` lands it (exact offset in its own block), and for a `Busy` strip `defer_for` moves the buffer into the ring after `finish` | `queue_event` runs before the block; the strip may come home at `begin_block` |
| 14 | (slice 4) every phase-1 strip through the set | strips that read the live input or the hardware (monitored audio tracks, External Instruments, hardware inserts) render on the callback while the workers run; a plan with sidechain keys rendered serially until the task graph became its default (deviation 19) | a worker strip reads nothing the next block rewrites (live input, keys, busses) |
| 15 | (slice 4) a deferred event lands at its landing offset | it is admitted again at `max(landing, its own due frame)` against the block's first frame; an `Unstarted` strip's events stay in its instrument's queue and, overdue at its next block, an off that would land on its on's sample moves one sample later (the queue's delivery, overdue entries only) | the queue's own late delivery would put an on and its off on one sample |
| 16 | admission by "each strip's measured cost" (#168: the gate 6 run on the Scarlett, 64 frames under load, had one 41.2 ms callback: a plug-in's one-time load of about 40 ms on its first render after the device opened, rendered inline) | an inline render cannot be bounded once started, so the callback reclaims an unstarted strip only when, in this order: it has a cost history (a strip whose processing chain has never been rendered is never rendered inline: `NoHistory`); it has not overrun in the last `OVERRUN_BAR_BLOCKS` = 8 blocks (an `Overrun(Late)`, an `Overrun(Busy)` or an inline render that ended past its deadline bars it; an `Overrun(Unstarted)` does not: `RecentOverrun`); time is left; and its worst case fits in the time left (`WorstCase`). The worst case is a per-strip decaying maximum beside the EWMA, both `AtomicU64` nanoseconds updated by every worker and inline render: a longer render replaces it, otherwise each render moves it 1/`WORST_DECAY` = 1/64 of the way down to the EWMA, never below (40 ms over a 0.1 ms EWMA is under 1 ms after about 240 renders). The history belongs to the chain a strip index holds, not to the index: both figures and the bar reset with a new set (a device reopen), with `clear_suspect` (a replaced instance), and with `reset_history`, which `crates/mix` calls before a publish when the strip's chain identity (the strip state's generation and each instrument and insert instance's generation) differs from the one it last published at that index (a plug-in loaded or replaced, a track inserted, removed or reordered); they survive every publish of the same chain (amended after the refutation review, finding C1: the first version kept the history per index, so a plug-in loaded while the device stayed open inherited the old instance's history and its first render could run inline). A refused strip stays claimable by the workers until the deadline, then is `Overrun(Unstarted)`. Refusals are counted by reason, once per strip per block (`Stats::inline_refused_*`, `StripFaults::inline_refused_*`, the diagnostics report). | the EWMA started at zero, so on the first blocks after a device open (a new set) every strip was admitted whatever it cost, and the first real render of a heavy plug-in, its one-time load, landed on the callback whenever the workers woke late: ADR 0029's bound did not hold for inline renders (gate 3). A strip's history is the only evidence an inline render fits; a maximum, not an average, because one spike is what breaks the deadline. A decaying maximum rather than the maximum of the last N renders: one word per strip, an O(1) update, and a spike that fades rather than vanishing when it leaves a window. Unstarted does not bar, because no render took place (it says nothing of the strip's cost) and a bar it renewed would keep a strip the workers do not reach barred for good. Residual: an inline render slower than any the chain has had still overshoots the deadline by its excess; with history required per chain, that is no longer a plug-in's first render |
| 17 | "no other field of the slot is written outside these transitions" (#169: the gate 6 runs at 64 frames had 580 strip overrun blocks in ten minutes idle and 1,932 under a compile, against 23 and 86 at 128 frames, and the report could not say which strips, how late the late results were, or how long the workers took to wake) | unchanged for the slot: `JobSlot` gains no field. Diagnostic stamps sit beside the cost figures, in one 64-byte line per strip (`worker_set::figures`: the EWMA and worst case, moved there, the publish and completion stamps, and overruns busy, late and unstarted and inline renders per strip), as nanoseconds since the set's construction. The publisher writes a strip's publish stamp (one clock read per block, at the block's first publish, shared by every strip published in it) before the slot's Release publish; the claiming worker reads it after its Acquire claim and records the wake latency against its claim time. The worker writes its completion stamp before its Release complete; the publisher reads it after the Acquire retire of a result `finish` counted `Late` and records how far it is past the deadline `finish` was given (kept per strip from `finish`, no clock read). Two histograms per set (up to 50 µs, 100 µs, 200 µs, 500 µs, 1 ms, 2 ms, more). Informational: no protocol decision (publish, claim, reclaim, admission, the overrun bar, retirement, quarantine) reads a stamp, a count or a histogram | each stamp is ordered by a transition that already exists, so the protocol gains no ordering and no state. The worker's stamps are the two clock reads that already time its render (the cost history), so it adds none; the callback adds one per block. Per strip rather than per slot because the slot's fields stay the protocol's alone; histograms per set because seven buckets twice per strip would add two cache lines per strip, and the question they answer (how late, how slow to wake) is the pool's, not a strip's |
| 18 | the default is the bench's call; the opt-out is not specified | `TRANSIT_RENDER_POOL` keeps its name with the meaning reversed: unset or `1` is the render workers, `0` renders serially (as `MixEngine::force_serial(true)` does), anything else is logged once and leaves the workers on; `SOUNDCRAFT_RENDER_POOL` stays an alias when it is unset. **Amended 2026-11-08 (#374):** the `SOUNDCRAFT_RENDER_POOL` and `SOUNDCRAFT_RENDER_NO_PRIORITY` aliases are removed; `TRANSIT_RENDER_POOL` and `TRANSIT_RENDER_NO_PRIORITY` are the only names. Read once per process, where the first engine is made, never on the audio thread (`render_pool_setting`, `init_render_switch`). Plans with sidechain keys render through the task graph (deviation 19), and strips that read the live input or the hardware still render on the callback (deviation 14) | a plug-in that misbehaves on a worker thread, or a hang that keeps its strip away (K89), needs a way back to the measured serial path without a rebuild; one variable whose old `1` still means the workers keeps existing launch scripts right |
| 19 | (#174) a plan with sidechain keys renders serially (deviation 18) | slice 1 of the amendment below, implemented 2026-10-29, default for keyed plans (section 10; `TRANSIT_RENDER_GRAPH=0` is the opt-out, and keyed plans then render serially, byte for byte as before the flip): one task per phase-1 strip, an edge from every key source, published only when every key is ready; a missed key skips its dependents, counted upstream-missed at the origin | a session with one keyed compressor gets nothing from the workers; the graph keeps the slot protocol, the bounded wait and the single publisher |

Additions, not deviations: `publish` checks `Idle` before it writes the generation (the single-publisher precondition makes that race-free) and refuses a generation that is not newer; `retire` from `Idle` or `Published` is refused too.

## Consequences

- No `unsafe` in the protocol; slots hold no buffers. Buffer and instance ownership follows the slot state and is enforced by the caller (the later executor), which is where its refutation review must look.
- `loom` was not added (a new dev-dependency in the unsafe crate is the owner's call). The exhaustive tests interleave whole operations, which is complete for this slot because each operation is one atomic read-modify-write on the state; Slice 2 adds parking, wake-ups and the buffer hand-off through the slots; its threaded tests run on x86 only, which cannot catch a weakened ordering on the payload.
- Slice 2 adds no `unsafe` and no dependency. Parking is `std::thread::park`/`unpark` with a per-worker woken flag: only the flag ends a park, so a spurious return or a stray unpark only loops, and a wake before the park is never lost. The shutdown join polls `JoinHandle::is_finished` against the bound.
- Slice 4 adds no `unsafe` either: `crates/mix` shares a strip with a worker through a `Mutex` cell taken only with `try_lock` (a checked borrow that never waits; the slot protocol already gives the strip to one thread, so a refused borrow is a counted protocol fault). The mutex is also what orders a worker's writes before the callback's reads of the strip.
- The WSL gate's starved re-run names `transit-playback`, `transit-plugin-host` and `transit-ui-studio`; the race tests here run starved only once `transit-rt` is added to that list.

## Related

- Issue #124 (body, gates, design notes 2026-10-26 and 2026-10-27); #1 (unified render schedule); #8.
- [ADR 0009](0009-refutation-review-before-every-push.md): refutation review before merge.

## Amendment (#174): dependency-aware scheduling (proposed 2026-10-29; slice 1 implemented and the default for keyed plans, 2026-10-29)

Before slice 1, a plan with a sidechain key rendered serially (deviation 18, K88; since 2026-10-29 it renders through the task graph, deviation 19), and the auxes, busses and masters are a serial tail after the strips, so a session with one keyed compressor got nothing from the workers. This amendment borrows the dependency model of a task-graph scheduler (main inputs, sends and sidechain sources compiled into one execution graph) and keeps every protection above. It is the design #174 required before code; slice 1 is implemented (section 10) and the default for keyed plans, slices 2 to 4 are not.

### 1. The execution graph

- **Nodes are tasks.** Slice 1: one task per phase-1 strip. Slice 2: one task per aux, bus and master as well (the serial tail becomes graph nodes).
- **Edges** run from every key source to its keyed task (slice 1) and, in slice 2, from every send and bus input to its receiver. `PlanCompiler::describe` compiles them next to the `KeySpec` edges it already builds from `render_rows` (the same cut cycles, the same rule that an inactive track's keys are not honored), into a fixed per-plan table: each task's input count and its dependents. Nothing on the callback allocates for it.
- **Publication.** A task is published only when every input it needs is ready for this block: a per-task counter, reset at `begin_block` to its input count and decremented as each source is consumed. Independent branches run at once; dependent ones keep their order. The callback stays the only publisher: when its `finish` sweep consumes a source, it copies that source's key into each dependent's key entries (`KeyBank::fill_deferred`; the early-key delay is left pending and runs when the strip renders, `KeyBank::apply_pending`, so a strip taken back unrendered leaves its key line untouched), then publishes and wakes each dependent whose counter reached zero. Workers still only claim and complete.
- **Pinned tasks.** A task that reads the live input or the hardware (`reads_input`: monitored audio tracks, External Instruments, hardware inserts) stays pinned to the callback. When its inputs are ready, the task is queued for callback rendering under section 11's batch order; its newly ready dependents are started before the next queued callback render.
- **The serial path stays.** `PlanTables::layers` and the per-layer `run_strips` in `render_active` remain the serial render (`TRANSIT_RENDER_POOL=0`, offline renders, and keyed plans with `TRANSIT_RENDER_GRAPH=0`; the default flipped under section 8 on 2026-10-29).

### 2. Completion identity

A result unlocks downstream work only when three values match: the **graph generation** (stamped by the compiler on the task table, new with every adopted plan), the **task identity** (the task index, its chain identity as `chain_identity` in `strip_pool` computes it, and a hash of its input edges), and the **block generation** `g`. The job records all three when it renders (today's `rendered` stamp, widened). `consume(g)` returning `Ready` is necessary, not sufficient: any mismatch is a stale result, retired unread and counted as a conflict (`StripFaults::conflicts`, as a wrong-generation result is today), and its dependents are skipped for the block as upstream-missed. This is the slot protocol's rule (only `Done` of this generation is read) extended from strip to task.

The #168 reset generalizes as follows: the cost history and the overrun bar belong to the chain (`WorkerSet::reset_history` on a chain change, unchanged); the completion identity also covers the edges, so a changed edge set makes an in-flight result stale without discarding the cost history of an unchanged chain.

**A graph change while a worker owns an old task.** A plan is still adopted only when every task is home (`RejectReason::StripsInFlight`, `render_workers_settled`), and deviation 12 still takes back a task whose slot is no longer `Claimed`. A `Claimed` task therefore keeps its old graph until its worker completes; the next `begin_block` retires that result unread, and the task's first block under the new graph renders afresh. Should a later path ever adopt a graph around an away task, the identity check is what keeps its result out of the new graph.

### 3. The failure rule

A dependent sees each input in one of three states:

| Input | What the dependent does |
|---|---|
| Ready: consumed for this block with a matching identity, or rendered on the callback this block | its key is filled from this block's buffer; once every input is ready, the task is published |
| Late or unavailable: `Overrun(Late)`, `Overrun(Unstarted)`, `Overrun(Busy)`, `Faulted`, suspect, or a stale result | the dependent is not published this block: silence, counted upstream-missed, and the miss propagates to its own dependents; unrelated branches keep rendering |
| Still running: claimed by a worker, the deadline not reached | the dependent waits, unpublished; the worker keeps exclusive ownership of the source's processor and buffers; at the deadline the source is `Late` and the dependent is upstream-missed |

A compressor is never fed last block's key and never runs without its key: a missed key skips the whole keyed task, not just its insert. A dependent that becomes ready but does not fit the time left is admitted or refused by the existing rule (deviation 16) and counted under its own cause. The key alignment stays (`KeyBank::align`): an early key is delayed in its `KeyEntry`, a late key delays the receiver through its `KeyIn`. In slice 1 a tail aux keyed from a phase-1 strip that missed is skipped by the same rule.

### 4. Attributed failure propagation

Per task, by cause: late, busy, unstarted, and upstream-missed (a new `OverrunCause`, recorded with the origin task: the first source in the branch that missed on its own). The #169 per-strip rows keep naming the origin's track; a dependent's row shows its upstream-missed count and the origin it came from. The report and the take journal count the upstream cause once, at its origin: one late key source with three dependents is one overrun at the source plus three upstream-missed skips, not four overruns.

### 5. State continuity on a skip

A dependent skipped while its own processor was free is treated as an overrun:

- **Deferred MIDI.** The `midi_defer` rules (slice 3) apply as to `Overrun(Busy)`: `should_defer` accepts the upstream-missed cause, the block's live events go to the ring (`defer_for`), and they land at offset 0 of the task's next processed block.
- **Held notes.** A skipped instrument's held notes stay held; the ring carries the block's events, note-offs included, under the overflow and silence rules.
- **Delay-line history.** Kept. A skipped task's lines (its path delay lines, its `KeyIn` lines and its `KeyEntry` lines) are neither written nor idled for the block (`KeyLine::idle` zeroes the line before its next write, which is a reset), so the next processed block continues from the history before the skip. The block's output is silence; the state is not reset.
- **A late strip.** Its own state advances: its worker's render completes (its plug-ins, lines and MIDI move on for the block), and only its output is retired unread.
- **Meters and automation.** Both advance as if the block were silent: automation is read at each block's own position (nothing catches up), and the meter reads a silent block.
- **Not retried.** The skipped task is not rendered later in the block, not rendered inline when a late source arrives, and not run twice in the next block to catch up; the missed audio is not recovered; a late source's result is retired unread at the next `begin_block`, as today.

### 6. What is not borrowed

The compared scheduler waits for every job. transit does not: the bounded wait to the strips' deadline (`finish`), the busy-worker skip across callback boundaries (the per-block rule, deviation 7) and the job-slot ownership rules (the transition table, the caller preconditions, gates 1 to 5) stay exactly as stated above. The graph decides only when a task is published.

### 7. Slices

Each slice ships on its own, behind the gates in section 8.

1. **Sidechain-aware strip scheduling.** One task per phase-1 strip, with an edge from every key source. The current routing restrictions stay (no key from a bus or an aux onto a phase-1 track; auxes, busses and masters remain the serial tail). The graph path replaces the `keys.is_empty()` condition in `render_active`, behind a process-wide opt-in read once like `TRANSIT_RENDER_POOL` until section 8's measurement, then by default. At the end of slice 1, K88's "a session with sidechain keys renders serially" is retired, and the matching sentence of deviation 18 with it.
2. Aux and bus scheduling: section 11.
3. **Generalized routing.** The bus/aux-to-audio-track key restriction is lifted.
4. **Critical-path prioritization** and splitting at expensive inserts, only if measured to matter. With one task per strip and at least as many workers as strips it does not; dependencies and pinned tasks can make it matter with fewer strips, so measure first.

### 8. Gates

Before each slice lands, and again before the graph path becomes the default for keyed plans:

- **Equivalence.** Serial and graph renders of the corpus sessions (`crates/model/tests/corpus`) and of the keyed sessions in `crates/mix/tests/render_equivalence/sidechain.rs` are bit-exact, as gate 2 already requires of the strips. The mixdown's order does not change, so no tolerance is stated; a slice that needs one states it in this ADR first.
- **Sidechain impulse alignment.** An impulse on a key source and on the keyed strip reaches the keyed insert on the same sample under the graph as on the serial path, with an early key, a late key, and plug-in latency on either side.
- **Allocation-free callback.** Zero allocations and frees on the callback over a keyed plan with stalls, upstream-missed skips and inline renders (the allocation-armed helper).
- **Deterministic late workers.** A worker held on a barrier, never a clock: a key source that is late, busy or unstarted gives its dependents upstream-missed and nothing else; a graph change while a worker owns an old task waits until it is home, then the old result is retired unread and no dependent under the new graph reads it; a forced identity mismatch is retired unread and counted; zero stuck notes through the continuity instrument across upstream-missed skips.
- **Scheduling-condition equivalence (#210).** For any stall schedule, not only the clean path: a seeded schedule (which strip is held in which block, for how many blocks; the test's input, replayed exactly) is realized through deterministic seams only (a hold inside the strip's render on a worker, released by the test; a held strip's cost history that refuses an inline render; a deadline that no clock reaches while it is armed (`MixEngine::hold_until_alone`, also with nothing held, until `MixEngine::clock_deadline`): it comes once only the held strips are unresolved and, with workers, each is claimed by one (E72, 2026-11-05)), through two workers (a held strip `Late`, then `Busy`) and through none (`Unstarted`). Per keyed topology of `sidechain.rs` and `render_graph.rs` (the corpus sessions with a key edge included), the continuity session, and a key edge added or removed while a worker holds an old task: the strips that miss a block are exactly the counted skips (busy, late, unstarted, upstream-missed, by strip and block); the graph render equals, on every sample, the serial render with exactly those blocks muted (a skipped strip not rendered, its keys not filled, its lines neither written nor idled, its MIDI held; a late strip rendered and its output dropped); and every home strip's state digest (plug-in state such as the compressor's envelope, the key alignment and delay compensation lines with their write positions, delivered and pending MIDI in section 14's canonical form, and the rest of section 14's strip inventory) is the same in both at every block boundary (64-bit digests of the record stream: evidence, with a collision estimate of about 2^-64 per comparison under a hash-distribution assumption). A failing seed is shrunk to a minimal schedule, printed as a Rust literal for a named regression test. State no complete record reads is covered by a post-fault window stated per case: the render runs past the last hold for the maximum tail-plus-latency contribution defined in section 14, plus plan latency, rounded upward to blocks and bounded below by eight blocks; a record is complete only when section 13's evidence holds for its registry entry, and the mix's strip state is covered by section 14's gate. `crates/mix/tests/sched_equivalence.rs`; the seams behind the `testing` feature of `transit-mix`, `transit-dsp` and the crates it forwards the feature to, over the `transit-state-record` codec; the schedule and its shrinker in `transit-rt` `worker_set::schedule`. Its first run (2026-10-29) found one defect, fixed the same day (9c32400e, with its three minimal schedules as regressions): a strip published with an early key and then taken back `Unstarted` had its key entry's line written for the block it did not render, a block ahead of its own signal.
- **E49.** No test asserts a scheduling or real-clock outcome; a test that renders four or more strips calls `MixEngine::force_serial(true)` unless it tests the workers.
- **Measurement.** The default flips only on a measurement on the reference hardware: the gate 6 session with one key edge added (Solid Bus Comp keyed from the Battery 4 strip, saved as its own file and named in the benchmark), serial against the graph, at 64 and 128 frames, idle and under compile, ten minutes per run, at the default share. Compare over-budget callbacks, the longest callback, strip overrun blocks by cause (upstream-missed apart), deadline overshoots and worker wake with the gate 6 record: the pool rows (2 / 45 / 3 / 2 over-budget callbacks at 64 idle, 64 under compile, 128 idle, 128 under compile) and the share runs at the default share (73 and 111 overrun blocks at 64 frames, 18 and 29 at 128). **Measured 2026-10-29** (build `46ce24f1`, Scarlett over native ASIO at 48 kHz, eight workers, default share, ten minutes per row, idle only; [benchmark](../benchmarks/2026-10-29-scarlett-keyed-session-graph-vs-serial.md)): at 64 frames serial (the keyed fallback) 14,388 over-budget callbacks (2.9%), longest 42.1 ms, against the graph 364 (0.08%), longest 2.1 ms, 43 blocks with a strip overrun (46 strip overruns: 38 busy, 8 late); at 128 frames serial 107 (0.045%), longest 49.3 ms, against the graph 14 (0.006%), longest 3.3 ms, 24 blocks with a strip overrun (26 strip overruns: 17 busy, 8 late, 1 unstarted); 0 upstream-missed skips, 0 driver overloads and 0 stream errors in every row. No run under compile was made: the maintainer accepted the idle-only measurement together with the two correctness gates, the gain-reduction trace of #179 and the scheduling-condition equivalence of #210, in place of the under-compile rows. With #179 and #210 passing, the graph path became the default for keyed plans (deviation 19).

### 9. Reopen when

A task needs a second publisher (a worker publishing its dependents), an edge cannot be expressed as a buffer ready for this block (feedback, a delay-free cycle), the skip rule loses more audio than serial in a measurement on the reference hardware, or slice 4's critical path is measured to matter.

### 10. Slice 1 as built (2026-10-29)

The default for keyed plans since 2026-10-29 (after section 8's measurement, #179 and #210), behind a process-wide switch read once where the engine starts its render workers: `TRANSIT_RENDER_GRAPH` (`crates/mix` `graph`: `render_graph_setting`, a pure parse; `init_graph_switch`; `MixEngine::force_graph` for tests and the bench). Unset or `1` is the graph; `0` is the opt-out: keyed plans render serially, byte for byte as before the flip (the plain pool path, now always handed an empty key bank, runs only for plans without keys); anything else is logged once and leaves the graph on. Built behind the opt-in `TRANSIT_RENDER_GRAPH=1` first; the default flipped in its own commit. K88 says the path is the default and names the opt-out.

| Piece | Where |
|---|---|
| The task table: per task its input count, its dependents, the hash of its input edges and the graph generation; only edges `from < to` | `transit-rt` `task_graph::TaskGraph` |
| The per-block run state (one counter, one state and at most one queued step per task, sized with the plan) and the driver (the wave, pinned tasks after the wake, the sweep, the failure rule) behind a `GraphHost` | `task_graph::GraphRun`, `task_graph::drive` |
| `finish` cut at each resolution so the callback can publish dependents in between (the same sweep, admission, spin and deadline); `forgo` (ready only in the deadline phase: not published, `Unstarted`); `skip_upstream` (`OverrunCause::UpstreamMissed`, counted apart, the origin in the per-strip figures) | `worker_set::stepwise` (`WorkerSet::poll`, `forgo`, `skip_upstream`, `block_report`) |
| `should_defer` accepts `UpstreamMissed` | `midi_defer` |
| The plan's graph: an edge from each key source strip of an earlier layer to its keyed strip (what the serial per-layer fill honors; a key from the same or a later layer fills silence on both paths); a new generation per table built; the run state | `crates/mix` `graph::strip_graph`, `PlanTables::graph` |
| The graph path of the fan-out: the host (fill the strip's keys from its sources, send it, lend its keys to its job, stamp the job; take a result home and check its stamp; skip) | `strip_pool::graph` (`StripPool::render_graph`) |
| Completion identity: the job's `Stamp` (graph generation, `task_identity` of the index, the chain identity and the edge hash, block generation) | `strip_pool::Stamp`, `graph::task_identity` |
| Keys while a strip is away: the entry's buffers, line, scratch and `pending` (the early-key delay still to run, `fill_deferred`, applied once as the strip renders, `apply_pending`) lent to the job's bank (`KeyBank::lend`, `take_back`; vector swaps, nothing allocated); a `KeyIn` keeps its own scratch (it used the strip's `outbuf`, which stays in the table while the strip is away) | `key` |
| A tail aux keyed from a phase-1 strip that missed is skipped (not processed, not metered, not routed) | `render_active` |
| Report rows: `Strip skips, upstream missed`; a skipped strip's row ends with `upstream missed N (from <origin>)` | `ui-studio` `telemetry` |

Deviations from sections 1 to 8:

| # | The amendment says | Built | Why |
|---|---|---|---|
| A1 | the graph generation is stamped by the compiler, new with every adopted plan | a process-wide counter, new with every table the compiler builds; a plan adopted without new tables keeps the table it shares, edges included | the table is what the identity protects; tables are built only off the audio path |
| A2 | a dependent of a missed source is counted upstream-missed | unless a worker still holds it: then it is `Overrun(Busy)`, its own cause (counted and barred as any busy strip) | its own overrun would have skipped it anyway; counting it upstream-missed would hide a slow strip behind its source |
| A3 | a dependent that becomes ready but does not fit is admitted or refused by deviation 16 | one ready only at or past the deadline (its source taken in a sweep that began at or past it, rendered inline past it, resolved in the deadline phase, or a pinned source whose render ran past it) is not started or published at all (`forgo`, counted `Unstarted`; a pinned dependent too, K88), and no worker is woken past the deadline (amended after the refutation review, finding 2: the first version published such dependents, which a sweeping worker could claim) | a worker that started it after the deadline would hold it into the next block (deviation 5) |
| A4 | the deferred MIDI of a skipped dependent goes to the ring (`defer_for`) | a home strip's events are already in its instrument's queue (delivered before the block) and stay there, delivered overdue at its next processed block (deviation 15); the ring takes only what was parked for an away strip; `should_defer` accepts the cause for that case | the same path an `Unstarted` strip takes; nothing is delivered twice |
| A5 | the meter reads a silent block | a skipped strip is not measured that block, as an overrun-silenced strip is not | one rule for every silent strip of the pool path |
| A6 | (not stated) | the graph path is taken only when phase 1 has no more strips than the pool has cells (256), else serial; `align_keys` leaves a strip a worker holds as it went away (its keys and chain are in its cell) | strips past the cells have no slot to skip; a keyed strip's delays must not be recomputed from the spare the table holds while it is away |
| A7 | gate: the allocation-armed callback test extended to the graph path | new tests on the graph path (`crates/mix/tests/render_graph.rs`, `transit-rt` `worker_set::graph_tests`), the existing pool test unchanged | the graph needs a keyed plan; the existing test keeps guarding the keyless path |
| A8 | an aux keyed from a strip that missed is skipped (slice 1) | also an aux keyed from an aux skipped by that rule, in tail order (a per-aux flag of the plan, set each block; refutation review, finding 1: a skipped aux keeps its last block's buffer, so the aux keyed from it ran on a stale key) | a compressor is never fed last block's key |
| B1 | (#174) a task whose required dependency missed is skipped, and the miss propagates | Direct strip-key dependencies are hard. Contributions to audio buses and key buses are soft: a missing contribution is omitted from the current-block sum. A consumer waits until every contribution visible in serial order has resolved, then reads that sum, including an all-zero sum. Missing contributions do not make the bus unavailable. | The serial render with the missed source muted is the reference (#210). Skipping a whole group for one source would be strictly worse than the serial path and interrupt the group's state. |
| B2 | Admission (deviation 16): no inline render without history or after a recent overrun | For aux tasks only, a home task may render directly on the callback without history, and an unclaimed published task is reclaimed at the deadline regardless of the ordinary history and recent-overrun restrictions. | Tail progress: the serial tail always rendered every aux. A claimed slot is never touched, and phase-1 admission is unchanged. |
| B3 | A3: a dependent ready only at or past the deadline is forgone, pinned ones too | A pinned (callback, input-reading) phase-1 strip ready at or past the deadline passes the same ownership, panic and suspect checks and renders on the callback; an unpinned one is still forgone. | A3's reason (a worker would hold the strip into the next block) does not apply to a strip that holds no worker. This removes K88's silent monitored-track case. |

Gates (section 8) as tested: equivalence, serial against the graph through two workers and through none (inline only), bit-exact, on nine keyed sessions of `sidechain.rs`'s kind (post and pre-fader keys, either declaration order, a chain of two keys, a bus key onto an aux, latency on either side of a key) and on the five corpus sessions as saved and with a key edge added (`render_graph.rs`); the duck's onset on the same sample with an early key, a late key and latency on either side; zero allocations on the callback (`render_graph.rs` with worker stalls, upstream-missed skips and inline renders; the rt driver with the fake executor); deterministic late workers: with the fake executor a source late, busy and unstarted, a stale result, a graph change while a worker holds an old task (`worker_set::graph_tests`), and through the real strips a source held inside its plug-in on the one worker while a pinned strip waits on observable state (`strip_pool::graph_tests`: late, busy, unstarted, a forced identity mismatch, a plan refused while the task is away and adopted once it is home, the dependents' own and key-entry delay lines neither written nor idled across the skip and continuing after), a skipped dependent's MIDI held and delivered at offset 0 with the off one sample later (`render_graph.rs`); continuity through the continuity instrument with stalls on the key sources: zero stuck notes and every hole a counted busy or unstarted overrun or upstream-missed skip. The parse of the switch is a pure function (`graph::tests`). After the refutation review: the transitive tail skip (`strip_pool::graph_tests::an_aux_keyed_from_a_skipped_aux_is_skipped_too`, a probe on the second aux's keyed insert sees no key in the skipped block) and the deadline phase through `drive` (`worker_set::graph_tests::dependents_ready_after_the_deadline_are_forgone_unpublished`). The measurement on the reference hardware was made 2026-10-29 (section 8); the graph path is the default for keyed plans since. The opt-out (`TRANSIT_RENDER_GRAPH=0` with the workers on) renders the keyed sessions bit-exact to the serial path with no block through the pool (`render_graph.rs`, `the_opt_out_renders_the_keyed_sessions_serially_with_the_workers_on`).

### 11. Slice 2: the aux and bus tail as graph nodes (implemented, opt-in; proposed 2026-11-02)

**Tasks.**
- Besides one task per phase-1 strip (slice 1), a plan's graph has a barrier task MIX, and a render task and a commit task for every row of the aux region `strips[phase1..aux_end]`.
- MIX, commits and the tasks of inactive aux rows are control tasks: no worker slot, never published, never forgone, and no strip result. Inactive rows resolve as no-op tasks, and their bus-reader markers stay part of routing analysis.
- MIX runs the phase-1 delay-compensation walk (`fold_latency`) and the phase-1 mixdown in table order, as the serial path does.
- A commit meters one aux and routes it (`route_into`).
- A live aux's render task owns the worker slot of its table index.
- Masters remain callback work after the graph's block, in track order.
- Tasks are numbered in topological order: phase-1 strips, MIX, then each aux row's render followed by its commit. Every edge goes from a lower number to a higher one.
- The task table maps tasks to worker slots, and the driver calls the worker set only for tasks with a slot.
- Duplicate edges are merged; a merged edge is hard if any part is hard.

**Edges.**
- A hard edge (a direct strip key) works as in sections 1 and 3: the dependent waits for a usable result, and a miss skips the dependent and propagates.
- A soft edge (a contribution or an order) is satisfied by any resolution of its source.
- Every phase-1 task feeds MIX softly. MIX feeds every aux render softly. A strip key source feeds its keyed aux hard.
- For reader k, commit(w) feeds render(k) softly only for retained writers w < k of k's input bus or key bus.
- For a key bus, render(k) feeds commit(w) softly for retained writers w > k.
- An aux's render feeds its own commit softly.
- For each actual destination (a bus, Main, an output path or a hardware-insert send sink), each aux commit depends softly on the commit of the previous aux writer of that destination in table order.
- Routing edges the walk drops (feedback into a bus already read) create no dependency.

So every sum is added in table order, every bus read sees exactly the contributions the serial order gives it, and the mixdown's order does not change (section 8, no tolerance). Only render tasks can fail, so the origin of an upstream-missed skip is always a render task with a slot.

**Starting a task: the open and the closed window.** The driver starts each ready task through the host with a window: Open before the deadline, Closed at or after it. In both windows the host checks these in order, before mutating any input:
1. A task that does not render is ready.
2. An away strip is Busy while a worker holds it, otherwise unavailable. A failed return home is unavailable and never becomes a callback render.
3. A home strip carrying a retained panic is unavailable.
4. A suspect strip is unavailable.
5. After a block abort, a tail render is unavailable.
6. A pinned strip (one that reads the live input or the hardware) fills its keys and renders on the callback.

Then the window decides:
- **Closed, unpinned phase-1 strip:** forgone (A3), with no key filled and no line advanced.
- **Every aux that will execute** prepares its current-block keys, whatever the fit decision, once the checks succeed.
- **Aux in the Closed window, or in the Open window without a fit or when alone:** prepares and renders on the callback. That render applies the pending key delays exactly once before processing, and reads its input bus from the plan synchronously, with no snapshot.
- **Aux that fits and is not alone (Open window only):** makes the same preparation, then copies its input snapshot, is sent, has its keys and snapshot lent, is stamped and is published.

Rules that hold in every case:
- No forgone or unavailable task prepares or advances keys.
- Nothing is published in the Closed window. An attempt asserts in rt tests and is counted as misuse elsewhere (deviation 3).
- In the Closed window, Busy is recorded as a skip without a wake.
- A claimed strip is never touched or rerun.
- An already published aux renders inline only after a successful Published-to-Reclaimed transition. The deadline admits that transition through a per-slot flag, which the publisher sets before each tail publish and which is cleared at every block start.
- After a poll sweep resolves no task, if its sampled time is before the deadline and it observed no `Claimed` slot among this block's pending publications, the callback attempts to reclaim the first observed unclaimed tail task flagged for deadline rendering, in publication order. This attempt bypasses history, recent-overrun and worst-case checks. Only a successful `Published -> Reclaimed` CAS permits rendering and increments `inline_pre`; losing the CAS never permits a callback render. The testing `no_reclaim` override suppresses this attempt. (Amended 2026-11-12, the reclaim of a lone unclaimed aux; see the amendments below.)
- The driver starts every ready task of a batch before executing its queued callback render tasks. If the batch published work and the wake-time clock read is before the deadline, it calls `wake` before those renders; otherwise it issues no wake. Queued callback renders run lowest task number first (amended 2026-11-12, the batch order; see the amendments below).
- During deadline resolution, a result already consumable as current-block `Done` is taken. If reclaim loses and the second consume also finds no result, `WorkerSet::claimed_at_deadline` records `Late` without further waiting. The aux contributes zero for this block, its eventual result is retired unread, and subsequent blocks skip it as Busy while its worker still holds it.

**Publication and cost history.**
- An aux is published only in the Open window, and only when `worst > 0 && worst + TAIL_WAKE_MARGIN <= left`. `worst` is its recorded worst case; `left` is the time to the deadline at the decision; `TAIL_WAKE_MARGIN` is 50 µs, a provisional scheduling allowance chosen by the builder from the gate 6 wake measurement (under 50 µs for 99.99% of claims in the [gate 6 share runs](../benchmarks/2026-10-28-scarlett-render-workers-gate-6.md#share-runs); at 64 frames and 96 kHz, 50 microseconds is 7.5 percent of the roughly 667 microsecond period). Equality satisfies the cost guard; the ownership, availability, pinned-task and lone-aux rules still apply. (Amended 2026-11-12, the wake margin: `worst <= left` before.) A lone ready aux is not published: when nothing published this block is pending and no other render task of the batch is waiting to start or queued for the callback, it renders on the callback (amended 2026-11-12, the lone-aux rule; this avoids publishing and waking for work with no other pending or queued render task to overlap).
- Every direct callback render of an aux records its cost exactly once, while the callback owns the strip, through the same update that worker and reclaimed-inline renders use (the estimate and the decaying maximum). A cold aux therefore acquires history.
- A chain change resets that history before the decision (#168).
- The fit guard is a scheduling heuristic based on measured render cost, not a completion guarantee. Queueing between publication and claim, preemption, render-cost variation and failures can still silence an aux.
- The callback never waits for a claimed worker beyond the shared deadline. Callback-owned tail work may continue after that deadline and may make the callback later than the serial-tail baseline. The comparison is established by measurement, not by this contract.

**Usable result.**
- A published render's result is usable when all of these hold: the job stamp matches (graph generation; task identity, which is the slot, the chain identity and the hash of its input edges and their kinds; block); its outcome is a consumed Mixed or a reclaimed Inline; and its strip, once home, holds no retained panic.
- A direct callback render records the current graph, task and block identity after it runs, and is usable under the same panic condition.
- Only a usable result resolves hard dependents successfully.
- MIX, commits and inactive-row tasks resolve as control tasks.

**Panics.** In this section, the *checkpoint* means: resume any retained home-strip panic in phase-1, then tail, then master order, without touching worker-owned strips.
- **Usability.** A strip carrying a captured panic has no usable result, even if its job stamp matches and its outcome is Mixed or Inline. It is neither committed nor used as a key source. Its hard dependents fail and its soft dependents resolve normally.
- **Return.** Returning a strip transfers ownership before any pending processor operation is applied. If it carries a retained panic, the return applies no reset, delivers no event and makes no other processor call on it.
- **Settlement outside a drive.** Settlement that brings home a strip carrying a retained panic completes its ownership, key and snapshot cleanup, then runs the checkpoint before returning to its caller. No deferred delivery, processor operation or plan adoption may intervene.
- **Adoption and reset.** Plan adoption runs the checkpoint after its own settlement and before parked delivery, processor moves or attachment work. A reset runs it before resetting any processor. A retained panic must never be separated from a processor that remains eligible for reuse.
- **Render block entry.** The checkpoint also runs at the entry of every render block, on every path, before any processor call, as a defensive check.
- **MIX.** No plug-in call made by MIX may unwind through the driver. MIX guards the latency preparation of each aux and each master, keeping any payload in that strip and never replacing an existing one. A retained panic prevents any further processor call on that strip. If latency preparation captures a panic, MIX latches a block abort and stops before routing; the remaining tail renders resolve as unavailable and their commits as no-ops; and the driver finishes normally.
- **Panics captured during a drive** stay retained until that drive and its ownership cleanup finish, then resume at the checkpoint before master processing or output publication.
- **Ownership of payloads.** Other payloads stay owned until their established transfer or retirement path handles them. A late worker's panic is inspected only after its strip is legally home.
- **Suspect instances.** Preparation never calls a suspect instance awaiting replacement; its latency walk uses the strip's retained latency.
- **Faults.** A captured strip panic is distinct from a worker-set runner fault (Faulted, suspect). Neither permits further processing of the damaged result.
- **One executor.** Claim and reclaim exclude each other for one publication, so one attempt never has two executors.

**Commit.** A commit always resolves, but meters and routes only a live, home strip with a usable current-block result. Otherwise it does no metering, routing, delay-tap write or delay-tap idle. A skipped strip's meter stays unchanged (A5).

**Buffer ownership.**
- No worker writes a bus, Main or an output path. Sums are written only by the callback, in MIX and in commits.
- A worker reads only its strip, its job, its lent keys and its lent input snapshot.
- A snapshot keeps its source bus's format and every one of its channels, has capacity for the plan's largest block, and holds no host-export buffer.
- Snapshots are allocated per live aux reader with the plan, not per pool cell or per bus. Active and prepared plans hold their own.
- A snapshot comes back on every path a lent key comes back on. A quarantined job keeps its lent snapshot with its strip for the worker's lifetime.
- A callback render of an aux reads the plan's bus directly.

**Skipped and prepared state.**
- A skipped render (upstream miss, Busy, unavailable, forgone) gets no processing, delay-line advance, metering or routing.
- Block-start preparation (parameter application and latency queries for key alignment and for MIX) is allowed only on home instances that are neither suspect nor panicked, and may happen before a later upstream miss is known.
- A Late render advances its DSP state; only its output is discarded (section 5).
- A source with no usable result contributes nothing to the sums it feeds, and those sums' readers still render (B1).
- A strip-key miss skips its dependents.
- A skipped aux contributes zero, never its last block's buffer. A block of zeros can click.

**Delay compensation while an aux is away.** The walk keeps the latency an away strip carried when it left; it does not recompute an away aux's insert latency from the table's spare. A home aux's latency is recomputed by the walk at every MIX, including the first block after an adoption.

**Identity and plan changes.**
- A plan is adopted only when every task's strip is home, and after the checkpoint.
- An aux held by a worker keeps its old graph until it completes. Settlement between blocks or the next `begin_block` retires its result unread, and its first block under the new graph renders with a fresh snapshot and the new latency.
- A changed edge set changes the edge hash and makes an in-flight result stale, without discarding the cost history of an unchanged chain.
- The plan description covers the tail topology (per aux-region row: liveness, input bus and format, key sources, actual destinations). Actual destinations are configured, resolved, retained routes, independent of current send level, mute, solo or automation values. A routing change that alters the tail graph therefore always builds new tables, and the compiler never keeps tables whose tail dependencies or snapshot associations are obsolete.

**Switches and eligibility.**
- `TRANSIT_RENDER_TAIL` is read once, like `TRANSIT_RENDER_GRAPH`. Unset means off until the default flip (a separately reviewed commit after the measurement) and on after it; `1` is on; `0` is off; any other value is logged once and treated as unset.
- A block takes the tail graph when all of these hold: a pool exists (zero workers included), the block renders on the audio thread, the strips are not forced serial, both the graph and the tail switch are on, every task strip has a worker slot, and phase 1 plus the live auxes number at least `PARALLEL_STRIPS`.
- `TRANSIT_RENDER_GRAPH=0` turns the tail graph off too; a `TRANSIT_RENDER_TAIL=1` beside it is logged once and ignored.
- As built for the flip (2026-11-12, #174): the parse is a pure function (`graph::render_tail_setting`, `graph::tail_switch` with the default as a parameter, so the `0` opt-out of the flipped default is tested now); the default lives in one constant (`graph::TAIL_DEFAULT`, `false` until the flip commit); one startup line says which tail is in effect and why; the diagnostics report's `Render path` row names the last block's path and why the tail graph is on, off, or not taken.
- A block also takes the tail graph whenever a tail strip is away, whatever the switches and counts say.
- When only phase-1 strips are away, the existing recovery path and its capacity rules apply.
- No out-of-range slot reaches the worker set, and a refused block opening never processes or routes an away placeholder.

**Attribution and queue accounting.**
- An aux's own overruns (late, busy) and its upstream-missed skips are counted per task, with its track name and the origin.
- Tail renders on the callback, and deadline reclaims of published auxes, are counted apart.
- Slice 1's separate count of skipped tail auxes is folded into the upstream-missed count.
- Per-attempt queue accounting is informational: no scheduling or ownership decision reads it.
- The counter definitions, snapshot protocol and measurement acceptance rule are maintained in [docs/contributing/knowledge/render-graph-measurement.md](../contributing/knowledge/render-graph-measurement.md), linked here and committed with this amendment.

**Gates.** Section 8's gates, extended to tail topologies, plus the slice 2 regressions:
- bit-exact serial and graph renders through two workers and through none;
- send/return impulse alignment, with an aux held by a worker leaving every other path's arrival unchanged;
- zero callback allocations through the tail;
- deterministic late workers on aux tasks, including deadline-ready auxes that are busy, suspect or keyed;
- key preparation in every branch;
- the fit predicate tested directly with injected budgets;
- the scheduling-condition gate with aux holds, against the serial render with the same strips muted and the B1 rule;
- aux panic paths, including MIX's latency preparation, panics returned through settlement, and settlement followed by adoption or reset;
- the measurement mailbox under a slow reader.

The measurement and its acceptance rule are in the linked document.

**Amendments of 2026-11-12 (#174; open items before the default flips: #635).** Three scheduling rules are stated below. The batch order also changes eligible keyed phase-1 graph rendering with the tail off. The special aux reclaim, wake-margin publication guard and lone-aux rule apply when executing the tail graph, including recovery while a tail strip remains away. `TAIL_DEFAULT` remains `false`. Tail-off audio equivalence is covered by `render_graph.rs::serial_and_graph_renders_of_the_keyed_sessions_are_bit_exact` and `serial_and_graph_renders_of_the_corpus_sessions_are_bit_exact`, through two workers and zero workers against serial rendering. These fixtures establish bit-identical samples without misses; they do not establish identical scheduling or deadline outcomes.
- *The batch order.* Every batch, the initial wave and work released by a resolved task, follows the start, conditional-wake and queued-render order above. After each queued callback render, the driver starts newly ready tasks and performs the same conditional wake before selecting the next queued render. Control tasks execute during the starts. Bus and destination sums retain the order enforced by their edges.
- *The reclaim of a lone unclaimed aux, and the wake margin.* After a poll sweep resolves no task, if its sampled time is before the deadline and it observed no `Claimed` slot among this block's pending publications, the callback attempts to reclaim the first observed unclaimed tail task flagged for deadline rendering, in publication order. This attempt bypasses history, recent-overrun and worst-case checks. Only a successful `Published -> Reclaimed` CAS permits rendering and increments `inline_pre`; losing the CAS never permits a callback render. The testing `no_reclaim` override suppresses this attempt. An aux is published only when `worst + TAIL_WAKE_MARGIN <= left`, with `TAIL_WAKE_MARGIN` = 50 µs. The margin is the builder's choice from the measured worker wake figure (under 50 µs for 99.99% of claims in the gate 6 record), pending the maintainer's confirmation. The deadline-resolution policy above is unchanged; `WorkerSet::claimed_at_deadline` centralizes the `Late` classification.

Open before the default flips (#635): this special reclaim does not cover two pending returns when one is observed `Claimed` and the other fails ordinary admission. The second remains claimable, including during deadline resolution; a second worker can win that claim and leave its contribution silent for the block. The single-slot racing-poll fixture proves exclusive execution in both claim/reclaim orders, not prevention of this two-return outcome.
- *The lone-aux rule.* A ready aux that would run alone (nothing published this block pending, no other render task of the batch waiting to start or queued for the callback) is rendered on the callback, not published.

**As-built deviations.**
- B3 changes the default (tail off) deadline behavior for a pinned monitored dependent whose source finishes at the deadline: main forgoes it, while this slice renders it with its current key, the intended K88 fix.
- `WorkerSet::settle_between_blocks` lets mix settle the measurement mailbox without opening a new block, so ownership, keys and snapshots return before capture.
- Published work abandoned by a drive that never finished is counted as `unclaimed_at_deadline` when reclaimed at the next boundary, so every published attempt remains in the conservation partition.
- Storage accounting includes input snapshots and a conservative tail graph bound, so it may reject a plan the old estimate admitted while the limits remain unchanged.
- The serial path runs panic checkpoints between key layers, so a later layer cannot consume a source that captured a panic.
- Review fixes propagate newly captured source panics through capacity fallback and deliver parked home MIDI there, because recovery must preserve hard-key failure and deferred-event delivery.
- The returns-and-groups test corpus uses gain instead of a delay on Return B because this tree has no native delay plug-in; it is scheduling evidence, not the hosted measurement session.
- The `strip_panics_order` tests follow this section's ordering (reset resumes the retained payload and adoption resumes before moving processors), because their previous expectations allowed processor reuse before panic reporting.

## Amendment (#742): complete state records shorten the post-fault window (accepted 2026-11-17)

Section 8's scheduling-condition gate compares a digest of every home strip's state at every block boundary. State that no print reads is covered by a post-fault window: the render continues past the last hold for the longest declared tail and latency of the case's plug-ins, plus the plan's latency (`post_fault_window`, `crates/mix/tests/common/sched.rs`). Most corpus plug-ins have no print, so each corpus case renders 20 s (the Macro Oscillator's tail floor) or 30 s (Resonator, Modal Voice) after its last hold. That is 1,302,320 compared-render blocks per run of the corpus test (section 18), and the figure grows with every release's corpus sessions. The test has outgrown the Realtime CI job's limit (#742).

This amendment does four things:
- It defines one lossless state record and its codec.
- It lets a registry entry declare its record complete, but only behind an exhaustive, reviewed inventory with executable witnesses.
- It gives the mix's own per-strip state a gate of its own.
- It counts only state without a complete record in the window.

Coverage goes up. A complete record is compared, by digest, at every block. The window only hopes a difference reaches the output in time, and some state outlasts any declared tail (a frozen Time Stretcher buffer, for one).

### 12. The record, the codec and the claim

**Complete** means: for instances with identical configuration that receive identical later calls, the record encodes every piece of state that can influence any later output sample or emitted event, under any later input, event, parameter change, transport or reset. A piece of state may be left out only when it is justified as a bit-exact function of recorded state and configuration, or as unobservable. The parameter values the instance holds are state.

**Configuration** means: the registry entry, the sample rate, the maximum block, the channel count, and any loaded content (a sample, a patch, a state blob).

**The codec crate.** The codec lives in a new crate, `transit-state-record`:
- It is `no_std`, has no dependencies, sits at L0, and is standalone. It holds both the writer and the reader, with their round-trip tests.
- Every crate that uses it does so through its `testing` feature only, as an optional normal dependency (`testing = ["dep:transit-state-record", ...]`, forwarded through the dependencies that already exist from `transit-dsp` and `transit-mix`). It may also appear as a dev-dependency. It is never a default feature.
- It is not added to `FOUNDATION`.
- `cargo xtask layers` gains a narrowly enforced exception, `TESTING_ONLY` = `transit-state-record`. Any crate, standalone or not, may name it only:
  - as a dev-dependency; or
  - as an optional normal dependency that no feature other than `testing` enables, with `testing` absent from `default`.

  Extend xtask's deserialized `Dependency` with `optional`, `rename` and requested `features`, and `Package` with its features map. Check dependency aliases and feature reachability, including implicit dependency features and indirect default activation. Reject non-testing activation and normal/build dependency requests that enable these testing paths outside testing-feature forwarding. Run TESTING_ONLY before the EXEMPT and DEV_ONLY early exits; test allowed dev/testing uses and these forbidden activation paths.
- `docs/contributing/knowledge/layering.md`: replace the standalone rule's first sentence with: "The standalone crates listed in `STANDALONE` may have workspace dependencies only on `FOUNDATION` crates, as dev-dependencies, or on `transit-state-record` as an optional normal dependency enabled solely through their non-default `testing` feature. The named `TESTING_ONLY` check enforces that codec restriction for every crate." Add `state-record` to the L0 table and change sampler-core's "its only workspace dependency" to "its only production workspace dependency."

**The seam** (feature `testing`, never on the audio path; there is no non-testing record path) adds three items to both `Plugin` and `midi_fx::MidiEffect`:
- `fingerprint(&self, w: &mut transit_state_record::Writer<'_>)` writes the record. The `Writer` wraps any `core::hash::Hasher` and emits words through `write_u64` only. The default writes no state.
- `print_complete(&self) -> bool`, default `false`, is the declaration. It belongs to the registry entry: the same for every configuration, parameter set and point in an instance's life. The gate checks that at every boundary.
- `restore_print(&mut self, r: &mut transit_state_record::Reader<'_>) -> bool`, default `false`, sets state from a record. An entry that declares completeness implements it.

Why this form:
- The window needs the claim from the configured instance before the compared render (section 14).
- An associated constant would make `Plugin` unusable as `Box<dyn Plugin>`, and a marker trait cannot be queried through one.
- An empty default never reads as complete. An entry whose output depends on no state may declare an *empty state payload* complete (its configuration child is still written), explicitly, under the same evidence.
- Hosted plug-ins keep the default.

**The encoding.** A record is a sequence of 64-bit words, made of items.
- Each item is a header word followed by its payload. The header's top 8 bits are the tag, and its low 56 bits are the *logical element count* (1 for a scalar).
- The tags:

  | Tag | Item | Payload words |
  |---|---|---|
  | 1 | unsigned integer, up to 64 bits | 1, zero-extended |
  | 2 | signed integer, up to 64 bits | 1, sign-extended two's complement |
  | 3 | bool | 1, value 0 or 1 |
  | 4 | f32 | 1, its bits zero-extended |
  | 5 | f64 | 1 |
  | 6 | run of `count` f32 | ceil(count / 2): two f32 values per word, first in the low half. For odd counts, the unused final high half must be zero; for even counts, it contains the final value, which may itself be zero. |
  | 7 | run of `count` bytes | ceil(count / 8), little-endian, the last word zero-padded |
  | 8 | run of `count` unsigned integers | `count` |
  | 9 | child record | `count` words, the child's whole encoding |

- An enum is its discriminant (tag 1), followed by that variant's fields.
- A value with a logical sentinel is a presence bool (tag 3), followed by the value only when it is present. The mix's `Applied` cache, whose `f32::NAN` means "never pushed", is encoded this way: a presence bool, then the finite value under tag 4.
- A record is two child items: a configuration child (entry id, sample-rate bits, maximum block, channel count, and an identifier digest of the loaded content), then the state child.
- A child reader is limited to its child's words and must consume exactly all of them (child exhaustion). The top-level reader must consume the whole record (top-level exhaustion).
- Restore fails (`false`) on any of these: a tag or count other than the one expected, a short stream, nonzero padding, an out-of-range bool, a narrowed integer that does not fit, a non-finite float under tags 4 to 6, a child or top level that is not exhausted, or a configuration child that differs from the receiving instance's.
- The content digest is an identifier with collision risk, so it is not the transplant's proof of identical configuration. The harness builds A and B from one configuration value and compares that value's fields directly.
- Floats are recorded only under tags 4 to 6, through typed helpers. The wire format cannot detect `to_bits()` written under an integer tag; the reviewed inventory polices that, and this record does not claim otherwise.

**Two comparisons, named separately.**
- (a) The transplant gate compares lossless records, exactly.
- (b) The scheduling test compares, per block and strip part, a 64-bit digest of the same word stream, produced by the mix's print hasher while the record is written.
  - On main that hasher is the word-wise `PrintHasher` (one mixing step per 64-bit word), which replaced byte-wise FNV-1a 64 on 2026-11-17 (#742). Since push 2 it is the codec's `Digest`, which the writer feeds directly (`Writer::digest`: no dynamic call per word); the digest of a stream is the same value through either path.
  - For either one, about 2^-64 per comparison is an estimate that rests on assuming the digests of different streams behave as independent uniform 64-bit values. It is not a proven bound, and digest equality is evidence, not proof.
  - Audio is compared exactly over the (shortened) window.
  - The scheduling test stores no lossless records. Each print costs O(state bytes) in words, headers included. It allocates only in the testing build, never on the real-time path: the vector `strip_prints` returns and, for a strip whose events the render workers' pool parked, the parked list, the ledger copy and the list of events left unadmitted. Tag-6 runs halve the payload calls; they are not one call per chunk.

**Rules per kind of state.** Each rule is an inventory obligation.
- Random numbers: the generator's state.
- Smoothers and ramps: the current value, the target, and any step count or remaining length.
- Voices: every voice, sounding or not; the allocator's order; held-key and sustain bookkeeping; queued events.
- Pending parameter events.
- Counters since construction or reset, including partial internal blocks.
- Lookahead and delay lines: the whole buffer and every position.
- Filter memories, including oversampling, resampling, DC-blocking and stateful denormal guards. A threshold flush has no state.
- Dormant state: engines, models and modes not selected now.
- Memory the instance owns and lends to its parts, when a later block reads it before writing it.
- Caches and lazily built tables are allowed only in two cases: initialized deterministically and never mutated afterward (the Macro Oscillator's `static ALGORITHMS: OnceLock`), or a bit-exact function of the record and configuration that restore re-derives. Restore never keeps the receiving instance's own value of a derived field.
- Shared, history-dependent mutable state makes the entry ineligible. That covers a `static`, a thread-local, an atomic or queue shared with anything outside the instance, and a seed from the clock or an address.
- Buffers the host provides (block audio, a sidechain key, the transport, rack macros, a note view) are inputs. What the instance keeps from them is state.

**The Sampler is not eligible under this amendment.** Its processing pops the audio end of a handoff it shares with the control side's `Publisher` (`sampler/handoff.rs`): pending publications (`adopt`), the control queue (`take_controls`), and retirement backpressure. A full retirement queue keeps generations and blocks the next adoption, so that state is future-observable and lives outside the instance. The universal instance-only rule stands; the Sampler's declaration stays `false`; and a quiescent fixture cannot license an entry-wide claim. Completing it needs a later amendment, which would extend the recorded boundary to the publisher with a safe snapshot and restore and an identical external-input contract (section 15, task line; section 17).

### 13. Completeness evidence

**The inventory is the proof.** A complete declaration requires a reviewed, recursive inventory of future-observable state. Every field of the plug-in, and of every project-owned type it owns, is in one of three classes:
- encoded;
- justified in a comment as a bit-exact function of named recorded state and configuration;
- justified in a comment as unobservable.

Record functions destructure `Self { .. }` exhaustively with no rest pattern, and match every enum variant with an exhaustive payload pattern, so a new field does not compile until someone decides its treatment. `restore_print` does the same. The functions live in the defining module, so private fields are reachable, and a port's record code lives in the port.

Standard-library containers are logical containers. For a `Vec`, `Box`, `Arc` or array, the inventory records the logical length, every logical element (dormant voices included), and capacity only where behavior depends on it. Allocation addresses and ownership machinery are unobservable. Immutable loaded content (samples, resources) is configuration.

State behind a trait object is visited as concrete fields wherever the owner holds them concretely. The Macro Oscillator's engine bank holds each engine as a concrete field, and every engine is recorded that way, dormant ones included; the `dyn Engine` view that `get()` lends is not the record. Where only a trait object exists, the trait carries record and restore, and each implementation is inventoried.

**Witnesses.** Transplant tests and omission mutations are executable witnesses for the inventory. Passing them alone does not prove completeness: a finite set of cases cannot exclude state observable only beyond its continuations, state equal under every generated history, state overwritten before it is exercised, state shared by both instances, or a field missing from the mutation list. Every derived or unobservable justification names the witness case that exercises it, and an unresolved obligation leaves the declaration `false`.

**The transplant harness** is `crates/dsp/tests/print_completeness.rs`. It enumerates registry entries, not Rust types (Room and Plate Reverb are one type and two entries), plus built-in MIDI effects, and covers each entry whose `print_complete` is `true`.
- **Configurations:** 44.1, 48 and 96 kHz, crossed with one and two channels; maximum block 256, with history block lengths from 1 to 256. Named fixtures for loaded content.
- **Each case:**
  1. A reaches the boundary T through its history. B is either fresh or reaches T through a different history.
  2. A's record is taken losslessly. B restores it, consumes every word, and re-records exactly the same words.
  3. Both instances run the same continuation. The records must be equal at every block boundary, and the outputs bit-identical (for a MIDI effect, the emitted events with their offsets). A non-finite output sample fails the case.
- **Boundaries and their obligations.** The boundaries are a coverage checklist. Each applicable boundary carries its own named continuation obligation, and its history runs as long as reaching the boundary needs (no common cap). Each witness asserts that its named boundary was reached and its continuation obligation completed. An inapplicable boundary requires a code-backed explanation. A reset, retrigger or mode switch that overwrites the target state cannot serve as its observation witness; use a continuation that reads it first, or an overwrite proof with a mutation/poison witness.

  | Boundary T | The continuation must |
  |---|---|
  | 1. after `prepare`, before any `process` | run the first blocks with notes and parameter changes (first-block and lazy initialization) |
  | 2. after `reset` | the same, then release every note |
  | 3. every voice sounding, one stolen | steal again, then release all, until every voice is idle |
  | 4. inside release tails | Continue the restored release to its end without retriggering; in a separate branch, retrigger during release, release again, and run to idle. |
  | 5. mid-ramp | change the target again mid-ramp, then run until the ramp completes, plus one block |
  | 6. after a mode or engine switch, dormant state non-default | Revisit each dormant engine or mode with activating input/events and exercise its declared surviving-state spans; explicitly prove any state reset before read. |
  | 7. At the implementation's tiny-feedback/flush boundary after burst and silence; require retained subnormal state only where reachable. | Continue through the actual flush or decay endpoint, then apply a small input. |
  | 8. inside an internal block | cross at least two internal-block edges with odd block lengths |
  | 9. events, parameter points or carries pending | deliver every one (run past the latest due frame), plus one block |
  | 10. after a second `prepare` at another rate | Meet boundary 1's obligation at the second rate before preparing at the third rate; then meet it again. |
  | 11. Key released while sustain remains down | Preserve the sustained note through processing, release the pedal, then run to idle; include held and pedal-only keys together for Macro Oscillator. |
  | entry-specific: a frozen recording, a delay line, a generator | unfreeze and replay the whole recording span; read every line position (the line's span plus latency); draw from the generator |

  One duration calculator, fed the spans the inventory declares (line lengths, release times, recording spans) at the case's rate, turns each obligation into frames. A generic common continuation is not allowed.
- **Report.** The gate prints per entry and per witness: history frames, continuation frames, `process` calls, and bytes recorded. These actual counts are the cost evidence.
- **Illustrative cost.** There is no general bound. Plate Reverb's predelay line (250 ms plus 4 samples) is 94 blocks at 96 kHz, so its line witness needs at least 96 blocks plus latency. The granular processor documents recording spans of 1.02 to 7.42 s, and 7.42 s at 96 kHz is 2,783 blocks for a replay witness. Loaded-content fixtures multiply cases. By comparison, 64 full-tail cases of just the three longest-tail instruments would cost 1,920,128 instance-blocks. Instance-blocks are not session blocks, and neither figure is a wall-time prediction.

**Negative controls.**
- Permanent: a fixture entry (a smoother, a delay line, a counter, a generator) and one variant per field that leaves the field out of record and restore. The harness must fail each variant and pass the full entry, in every workspace test.
- Per declaration: one mutation per inventoried field or group, each recorded in the result note with the boundary and case that fail. An uncaught mutation is resolved by a witness that catches it, or by an unobservable justification that review accepts; until then the declaration stays `false`. The reviewer repeats mutations of their own choosing.
- Exactness: comparisons run in-process and bit for bit, and transit sets no floating-point mode. The builder runs the harness on Linux before review, and it runs on every CI platform in the workspace test.

### 14. The mix's strip state, and the window rule

**The mix-state gate.** `crates/mix/tests/strip_state/strip_state_completeness.rs` is a recursive inventory, a logical-state comparison and targeted omission controls. It does no restoration. Plug-in internals are not its subject: they stay with each entry's declaration and its fallback window.
- **Inventory.** The strip's record functions destructure, exhaustively: `Strip`, `PluginSlot`, `InstrumentEvents` (with `Queued`, `NoteEntry`, `PedalEntry`), `MidiFxHost`, `NoteDelay`, `NoteView`, `KeyIn`, the key bank entries, the mix `DelayLine`, `EdgeTap`, `TouchRamps`, `ClipFxTable`, `ClipFx` and `Applied`.
- The strip print gains a fourth digest part, `strip`, for the slot and strip fields. The field treatment, checked against the code:

  | Fields | Treatment |
  |---|---|
  | `Strip::generation`, `track`, `id`, `layout`, `sink_routes`, `mode_bypass`, `key_pre`; `PluginSlot::generation`, `layout`, `ch`, `suspendable`, the test id | configuration of an identical adopted plan (asserted equal, encoded in the configuration child) |
  | `Strip::plugins`, `instrument`, `chase`, `edited`, `muted`, `key_in`, `tap`, `tap_pre`, `edges`, `touch` (every slot and `last`), `clip_fx` | encoded, recursively |
  | `Strip::latency` | encoded: it survives ownership transfer (`table.latency = cell.latency`) and a blocked aux skips its recomputation |
  | `Strip::pdc_out`, `pdc_pos` | encoded (an inactive strip returns from `pdc_visit` before assigning them, so no overwrite proof holds) |
  | `Strip::buf`, `pre`, `scratch`, `clipbuf`, `outbuf` | unobservable, each by its own overwrite-before-read argument naming its write site, witnessed by a poison control: one of two identical renders fills the buffer with a fixed pattern between blocks, and the outputs and digests must stay identical. Poison one buffer at a time with finite nonzero values verified to change its prior contents, preserving lengths and capacities. Exercise each claimed read path, including mono scratch, and assert that the witness reaches it. Mono `scratch`'s proof names the instrument's contract to overwrite its second output channel, and its witness poisons `scratch` on a mono strip with an instrument |
  | `Strip::meter`, `gr`, `failures`' report counters; `PluginSlot::tap`, `sample_tap` | output only (panels and reports) |
  | `Strip::rendered` | the pool's protocol stamp: legitimately different between graph and serial, covered by property 1 and the conflict count |
  | `Strip::hw`, `ext` | each `HwSlot`'s spec (`slot`, `sink`, `sink_width`, `src`, `latency`, `measured`) and its send buffers' shape, and the `ExtSlot`'s spec (`src`, `latency`): configuration of an identical adopted plan, in the configuration child. `HwSlot::live`: encoded (it decides whether `flush` sums the send into its sink); the send while live: encoded; the send while not live: unobservable (`flush` reads it only while live, and `run`, the one place that sets `live`, first writes every channel's `..frames`), poison witness on a fake duplex device whose input is a fixed pattern (`poisoning_an_idle_hardware_send_changes_no_output_and_no_print`); `ExtSlot` keeps nothing between blocks. Inventoried in push 2 (the push 1 pins and the scope assertion for these strips are gone) |
  | `Strip::panic` | scope assertion: a retained payload fails the case before any comparison; payloads are never compared |
  | `PluginSlot::applied` | encoded with the presence sentinel (section 12); `mismatch` is telemetry |
  | `PluginSlot::raw_latency` | encoded (its value feeds control-side latency decisions) |
  | `PluginSlot::failed`, `errors_seen`, `fresh`, `quiet`, `output_silent`, `woken`, `parameter_pass`, `events`, `note_delay` | encoded |
  | `ClipFx`: `eq`, `comp` (each a slot, recursively), `eq_on`, `comp_on`, `gain_db`, `lazy`; `sr` and `ch` | encoded; `sr` and `ch` are configuration |
  | `MidiFxHost`: the stages, `len`, `clock`, `frames`, `out`, `given` and `given_len`, `retry` and `retry_len`, `epoch` (it decides whether a release is swallowed), `notes` | encoded; `epoch` and `clock` are kept as logical values |
  | `MidiFxHost`: `capturing`, `a`/`a_len`, `b`, `merged` | Assert `capturing == false` and `a_len == 0`. The unused `a` contents and retained `b`/`merged` storage are unobservable only by individual overwrite-before-read proofs and poison witnesses; do not assert that `b` or `merged` is empty. |
  | `MidiFxHost::counts`; `InstrumentEvents::status` | telemetry |
  | `NoteDelay`: `source`, `len`, the live prefix `carry[..len]`, `clock`, `order`, `stand_in`, `skipped` | encoded |
  | `NoteView`: `len`, `events[..len]`, `full` (it refuses later starts) | encoded |
  | `InstrumentEvents`: delivered state (notes' `used`, `source`, `key`, `sender`, `voice`, `retry_release`; pedals' `used`, `source`, `cc`, `down`, `value`, `retry_release`; `holders`, `sent`, `writers`, `next_voice`, `rack_ports`, `in_rack`, `fx`) | encoded |
  | `InstrumentEvents`: the queue and its admission bookkeeping (`Queued::due`, `action`, `cost`; `non_release`; notes' `ons`, `open`, `release_queued`, `last_on`; pedals' `downs`, `release_queued`, `last_down`) | the logical admission ledger and queue, encoded as stated in the canonical pending form below |
  | Key entries: `lent`, `line`, `want`, `pending`, and `buf`'s first `pending` frames while `pending > 0`; `buf` otherwise and `scratch` | encoded; the rest unobservable by overwrite proof and poison witness. After the strip graph's drive, every home entry's `pending` is cleared (`KeyBank::forget_home_pending`, a plain store per entry; push 2, replacing push 1's per-strip clear for a strip taken back `Unstarted` or faulted, so the protocol-fault paths are covered too: a failed send, a lend that could not be made, a job that never rendered): by then a strip that rendered took its frames, so a strip that missed the block holds what a strip that was never sent holds: every later read of `pending` or `buf` (`apply_pending`, a lend, a keyed insert's `get`) follows a new fill of the strip's keys in the block that renders it, which overwrites both, so the clear changes no output. A forgone strip is never filled (A3). Regression: `sched_equivalence.rs`, `regression_a_keyed_strip_taken_back_unstarted_forgets_its_pending_key`; the scheduling gate asserts after every block that no home key entry holds pending frames. The idle line's contents: poison witness (`poisoning_idle_key_lines_changes_no_output_and_no_print`, a key entry's line idle, then alive) |
  | Key entries: `spec` (`keyed`, `id`, `slot`, `from`, `pre`, `ch`) | configuration of an identical adopted plan, written with each entry in the lines part |
  | `KeyIn`: `slot`, `want`, `ran`, `line`; `scratch` | encoded; `scratch` unobservable (`KeyLine::apply` writes it through `read_x`, which clears and refills every channel, before the copy back reads it), poison witness; the line's contents while idle as for the mix `DelayLine` below, poison witness (`poisoning_idle_key_lines_changes_no_output_and_no_print`, a `KeyIn` line idle, then alive) |
  | The mix `DelayLine`: `idx`, `len`, `placeholder`, `live`, `written`, `fresh`, the channel count, and the ring's contents while `live`; the contents while idle | encoded; the idle contents unobservable (`DelayLine::write` clears an idle ring before writing it, `read_x` reads nothing from an idle line, `take_history` hands an idle line on as idle), poison witness: a latent strip's idle lines poisoned, then its edges delayed so the line comes alive and its first write clears the ring |
  | `ClipFx` modules (`eq`, `comp`): each slot's configuration fields and state fields as for `PluginSlot` | configuration in the configuration child, state in the state child, the module's plug-in record in the plugins part |
  | `Applied::heap`'s length | encoded (it chooses the long-map view of the values); inline values past `len` and a short map's heap are refilled with the sentinel whenever the length changes, so they are unobservable |

  The builder checks this table against the code before building. A field the code holds that is not in the table is classified in the same change.
- **The canonical pending form.** A worker's pool parks an away strip's events outside its queue and readmits them later, so raw fields legitimately differ.
  - The canonical form is one ordered sequence: the queue, then the pool's deferred ring, then an away strip's live events. Each entry gives its source, transport, message and action. A deferred ring's safety release is its own entry, carrying its silence mask: delivery calls `release_instrument` for it, not ordinary controller delivery.
  - Due times are relative to the strip's next block start. An overdue event's nominal due time is normalized to that start; a future due time is preserved.
  - Both representations deliver under the same rules: offsets never decrease, and a note-off moves one sample past its note-on or waits, with everything behind it, for the next block (spill). Equal canonical sequences therefore deliver equal events at equal offsets.
  - Queue, deferred ring and live events define readmission order. Canonicalization also applies due-sorted insertion, admission/coalescing rules and the explicit safety-release action before claiming equal delivery. The note and pedal ledgers keep table order, and a queued action names its entry by table index: `release_instrument` and an all-notes-off release in table order, so the order reaches the output. A serial and a worker render that differ only in table order are a finding, not something to canonicalize away.
  - The gate asserts, for each event whose raw timestamp the form omits, that it was due at or before the next block start.
  - Encode the logical note/pedal admission ledger, including unmatched-on `open` counts, retry-related release flags and retained `last_on`/`last_down` timing, even when the queue is empty. Encode queued admission costs and action targets (table indexes, as above). Normalize queued-only reservations together with deferred readmissions: parked events are admitted into a copy of the ledger through the engine's own admission before the ledger is written. Derive only fields proved reconstructible: check queue counts and costs against the actual queued representation, not against still-parked events. Include omission controls for a coalesced same-key off, a retained timestamp and a re-strike charge.
- **Targeted omission controls.** For each encoded field or group, a test drives two strips into states that differ only in that field and requires their records to differ: an `epoch` after a chain edit, a `retry` entry, an `Applied` entry and its sentinel, a `NoteDelay` stand-in, a `full` note view, a pending rack exit, a touch ramp mid-flight, a retained `latency`, a key with `pending > 0`, a `ClipFx` module toggle. Mutating the field out of the record must fail that test.
- **When it lands.** The gate lands in push 1 of slice 1, with every plug-in declaration `false`. A scheduling-test divergence exposed by the larger record is a defect to hunt to its cause, not a field to drop.

**The window rule.**
- The case's contributions come from its configured, loaded instances: the instances the rig's compiled plan holds after the latency probe block, read through a testing seam (`MixEngine::strip_plugin_facts`: for each audio instance, registry entry, tail, latency and `print_complete`, including clip modules; for each effective MIDI-chain instance, registry entry and `print_complete`, associated with its owning instrument, including rack effects). The current helper builds instances with no content, so an empty Sampler reads a zero tail; that cannot stand for a loaded kit.
- The window counts the tail plus latency of every instance whose record is not complete. A strip whose effective MIDI effect chain holds an effect without a complete record also counts its instrument's tail and latency.
- When everything is complete, the window is `WINDOW` (eight blocks), or the plan's latency in whole blocks if that is longer.
- Digests are compared at every block for every home strip; audio is compared exactly over the shortened render.
- **Pinning.** The test pins the set of (corpus session, registry entry) pairs whose record is not complete, rack MIDI chains and clip-effect modules included, and fails when the computed set differs. The corpus test prints each case's window and the pairs that set it.
- **Coverage never drops.** An incomplete instance keeps the full-tail render, and a release corpus session pays it for each incomplete pair it adds.

### 15. Slices (task lines of #742)

Each slice lands on its own with main green. Any change to the seam, the codec or a shared DSP primitive runs the full workspace test.

1. **Infrastructure, mix-state gate and the first plug-in**, in two pushes.
   - **Push 1** leaves its builder no design decision:
     - `transit-state-record`, with its writer, reader and round-trip tests.
     - Its `LAYERS` row (L0) and `STANDALONE` entry, the `TESTING_ONLY` check and its tests, and the `layering.md` sentence (section 12).
     - The seam on `Plugin` and `MidiEffect`, defaults as in section 12.
     - Migration of *every* existing writer to the one stream, with no other record path left: the mix's `line_print`, `edge_print`, `KeyLine`, `KeyIn` and `KeyBank::fingerprint_of`, `InstrumentEvents`' seam and the pool's `pending_midi` (both into the canonical pending form); `transit-dsp`'s `Smoother`, `DelayLine`, `Biquad`, dynamics, filter, utility, sampler and sampler adapter; `transit-sampler-core`'s sampler, voice and selection; a new testing-only `Shaper` writer for the four filter memories currently exposed by `Shaper::filter_bits`, replacing sampler-core's raw-bit hashing of that accessor; `transit-parametric-eq`'s chain and gain-match prints; and the test fixtures (`sched.rs`'s Hold and Delay, `workers.rs`'s continuity instrument, a new writer for the testing MIDI Delay's `samples` field). Retain parametric-eq's chain and gain-match migration: their unit tests consume these prints even though current strips do not. Adapt those test sinks without dropping compared fields. Add `strip` to scheduling divergence diagnostics while retaining whole-StripPrint equality.
     - `strip_prints` computing the four digest parts over the stream.
     - The mix-state gate with its inventory table, canonical pending form, scope assertions, poison witnesses and omission controls.
     - The transplant harness with its boundary obligations, duration calculator, report and permanent negative controls.
     - `strip_plugin_facts`, the window rule from loaded instances, the session-keyed pinned set and the per-case report.

     Every declaration stays `false`, so no window changes.
   - **Push 2:** the Macro Oscillator, which sets the window of 14 of the 19 cases. Its record covers the adapter (event queue, partial firmware block and position, smoother, controllers, counter, allocator, every slot's voice) and the port (every engine of the bank as a concrete field, random generators, envelopes, trigger delay, post-processors, tuning). It turns `true` only with its inventory, witnesses and mutation record. Push 2 also inventories `HwSlot` and `ExtSlot` (section 14's `Strip::hw`, `ext` row) before any features case may leave its fallback window. As built: the port's record is `transit_macro_osc::record` (testing only; every type in its defining module, by one exhaustive destructuring), the adapter's `macro_osc_record.rs`, the witness set `print_completeness/macro_osc.rs`. Within section 13's classes, the record leaves out a dormant engine's state that the engine's `reset()` rewrites in full (every switch calls it before the engine renders: unobservable, an overwrite argument at each type's record and a poison witness per engine), and the six-operator patches and the speech frames (derived: restore rebuilds them with the port's own `unpack_bank` and `load`; their unread parts unobservable); the harness poisons the restored instance's unobservable state after the restore and after every block (`Entry::poison`) against the unpoisoned A.
2. **Plate and Room Reverb, Filter, Compressor and Expander/Gate, Gain and Trim** complete their state encoding and restoration, then declare completeness after all state obligations pass. Today's prints are partial. As built: the records sit beside their types (`reverb_record.rs`, one record for both reverb entries; `filter/record.rs`, with the note table's and the follower's in `filter/mods.rs`; `dynamics_record.rs`; `utility_record.rs`), the witness sets in `print_completeness/reverb.rs`, `filter.rs`, `dynamics.rs` and `utility.rs`. Within section 13's classes: the reverbs encode every field, each pre-delay line, diffuser and feedback line whole (about 28,500 to 35,400 words per instance at 44.1 and 48 kHz, 60,100 and 70,700 at 96 kHz); the Filter encodes its pending events and the note entries in use, leaves the queue past its count and the free entries' fields out as unobservable (poison witness), and re-derives its envelope rates, follower coefficients and LFO increment from the restored parameters and transport; the Compressor's and the Expander/Gate's meter readings are unobservable (written at the end of every block, read only by the meter getters; poison witness), and the gate's detector release coefficient is configuration (a function of the rate alone); Gain and Trim keep no rate, so their configuration child writes it as 0 (the smoother's coefficient is encoded). A smoother's coefficient is encoded with it, though for these entries it is a function of the configuration. With slice 2 every corpus case's window falls to `WINDOW` (eight blocks), except the v0.7.0 to v0.7.4 features cases, which keep the loaded Sampler's contribution (29 blocks); the pinned set holds the EQ 7-Band, Saturator, Tuner and Sampler pairs.
3. **Resonator and Modal Voice.** As built: each port records through its own `record` module (the Macro Oscillator's machinery; the Modal Voice uses the Resonator's), the instruments in `resonator_record.rs` and `modal_voice_record.rs`, the witness sets `print_completeness/resonator.rs` and `modal_voice.rs`, and the ports' own transplant witnesses (`tests/record_witnesses.rs`) for state the instruments never set (bypass, a seed, the runaway guard, the Resonator's strum rule and odd polyphony). Within section 13's classes: the Resonator leaves out the modal resonators, strings and pluckers outside the read set of the configured model and polyphony, in the fields their re-initialization rewrites in full (whenever a model or polyphony change marks the part dirty, `configure_resonators` re-initializes, before any read, every element the configured model reads: the modal resonators `..polyphony`, or all eight strings and their LFOs and the pluckers `..polyphony` for a string model, or the FM voices `..polyphony`); both leave out their block buffers; the Modal Voice leaves out what its `process` writes before reading (the patch's panel controls, the note), what nothing reads (its meters), and, under the instrument's obligation to write them before every part block, its controls and dry share; both reverbs are encoded whole.
4. **Time Stretcher.** As built: the processor records through `transit_granular::record`, the device in `time_stretcher_record.rs`, the witness set `print_completeness/time_stretcher.rs` (a frozen recording scrubbed and replayed whole, at the stereo and the longest quality); the recording is encoded whole within each buffer's live extent (the memory past it is unobservable: every read and write stays inside, and `init` clears exactly a new extent), about 16,000 to 18,000 words per instance.
5. **The MIDI effects:** Random Sequencer, Transpose and Velocity. As built: the records sit in each effect's module, the witness set and its runner for the `MidiEffect` seam in `print_completeness/midi_fx.rs` (emitted events with their offsets compared every block); the Random Sequencer's held transport and sample rate are unobservable under the host's contract to give both before every `process`. The section's forecast that after slices 3 to 5 the v0.6.0 features case falls to the structural window assumed slice 2; with slice 2 not landed, all five v0.6.0 to v0.7.3 features cases fall to Plate Reverb's window: 633 blocks (its 632 plus the Time Stretcher's 151-sample plan latency), the entry that sets the earlier cases' 632. The four later features cases keep the Sampler's pin, and the zero-tail entries remain incomplete until slice 6.
6. **EQ 7-Band, Saturator and Tuner**, plus any other entry a corpus clip-effect module or rack chain brings. Afterwards the pinned set holds only the (session, `sampler`) pairs of the v0.7.0 to v0.7.3 features sessions, each pinned with the reason "publisher handoff outside the instance (#742)", and the hardware and External Instrument pairs only if push 2's inventory of them is not done. As built: no other entry was needed (a clip's EQ module is EQ 7-Band and its compressor module the Compressor, complete since slice 2; no corpus rack chain brings another). The records sit beside their types (`eq_record.rs`, one record for the generic equalizer and so for both EQ 7-Band and EQ 1-Band, which share it; `harmonic_record.rs`; `tuner_record.rs`), the witness sets in `print_completeness/eq.rs`, `saturator.rs` and `tuner.rs`. Within section 13's classes: the equalizers encode the parameters, every parameter's smoother, every channel's sections whole and the output gain smoother; the smoothed values the last design read are derived (bit for bit each smoother's current value, re-derived by restore), and the designed coefficients are unobservable (written right before their one read; poison witness). The Saturator encodes the parameters, its four smoothers and every channel's DC blocker and tone low-pass memories, kept while either stage is switched out; the DC blocker's pole is configuration (10 Hz at the session rate), and the tone coefficient is derived from the tone parameter and the rate; it does not oversample. The Tuner's record is its two parameter values (no output depends on them; the configuration child writes rate, maximum block and channels as 0, none of which it keeps); its input ring is the slot's `sample_tap` (section 14: output only) and its pitch analysis runs on the UI thread, both outside the instance. Records are 241 words (mono) and 313 (stereo) for EQ 7-Band, 60 and 68 for EQ 1-Band, 47 and 51 for the Saturator and 14 for the Tuner, at every rate. The harness also compares every parameter's readback (`Plugin::param`, which the mix takes as an automation lane's base value) after the restore and after every block: without it, leaving the Tuner's parameters out of record and restore went uncaught. The corpus windows do not change (each of these entries has no tail or latency); their state is now compared by digest at every block. The pinned set holds the (session, `sampler`) pairs of the v0.7.0 to v0.7.4 features sessions, with the reason above in the table's comment.
7. **The Realtime CI job limit** returns from 75 to 45 minutes, only on whole-job evidence from the slowest runner.

**Follow-on task line for #742:** "Sampler: a later ADR 0029 amendment extends the recorded boundary to the Sampler's publisher handoff (pending publications, control queue, retirement backpressure) with a safe snapshot and restore and an identical external-input contract; owner: the slice that takes it, raised by section 17." Until then the Sampler pairs pay their fallback window.

Chorus and Maximizer, named in #742, are retired (ADR 0040) and render in no corpus case. #742's task lines for cheaper print hashing and for the MIDI print overlap push 1's migration. Whichever lands second carries the other forward, and cost figures name the combined revision measured.

### 16. What changes in sections 5 and 8

- **Section 8**, in the #210 bullet:
  - The sentence "State no fingerprint reads (the corpus sessions' effects and synths) is covered by a post-fault window stated per case: the render runs past the last hold for the longest tail and latency of the case's plug-ins plus the plan's latency." becomes: "State no complete record reads is covered by a post-fault window stated per case: the render runs past the last hold for the maximum tail-plus-latency contribution defined in section 14, plus plan latency, rounded upward to blocks and bounded below by eight blocks; a record is complete only when section 13's evidence holds for its registry entry, and the mix's strip state is covered by section 14's gate."
  - "every home strip's state fingerprint (... delivered and pending MIDI) is the same in both at every block boundary" becomes "every home strip's state digest (... delivered and pending MIDI in section 14's canonical form, and the rest of section 14's strip inventory) is the same in both at every block boundary (64-bit digests of the record stream: evidence, with a collision estimate of about 2^-64 per comparison under a hash-distribution assumption)".
  - "the seams behind the `testing` feature of `transit-mix` and `transit-dsp`" becomes "the seams behind the `testing` feature of `transit-mix`, `transit-dsp` and the crates it forwards the feature to, over the `transit-state-record` codec".
- **Section 5** keeps every sentence. Its rules are what the gates check.
- **Unchanged:** the seeds; the sessions and the added key edge; the built-in topologies with `BLOCKS` = 48 and `WINDOW` = 8; holds in blocks 2 to 40; worker counts two and none; the hold handshakes and the deterministic deadline (E72); the serial reference with counted skips muted; properties 1 to 3 and the shrinker.

### 17. Reopen when

- an entry's state cannot be rebuilt from its own record; a hosted plug-in enters the corpus;
- the Sampler pairs' fallback window becomes a material share of the gate's time (over a quarter of the corpus test's compared-render blocks or of its measured duration): this raises the Sampler task line's amendment. With a fully loaded 44.1 kHz Sampler, the four Sampler cases' extra window is about 4 × (89 − 8) / 1,236 = 26 percent of the final corpus blocks, so this trigger can raise the Sampler follow-on right after the completion slices; that is intended;
- a defect reaches the output past a complete record (the escape record names the gate class the evidence lacked);
- with every eligible corpus record complete, the combined scheduling-plus-completeness gate measures more than ten minutes on the slowest CI runner. This is a measurement criterion, not a timing assertion in any test. The first combined measurement establishes numeric baselines for recorded bytes, peak memory and available runner memory headroom; later recorded bytes or peak memory above 150% of baseline, or headroom below 50% of baseline, also reopen.
- the per-block record cost outweighs the shortened render.

### 18. Expected cost

The figures below are compared-render blocks at 48 kHz with 256-frame blocks, holds in blocks 2 to 40, 4 seeds, 2 worker counts and 2 renders per check. The corpus test also renders one latency-probe block per case (19).

Today's windows:
- 3,750 blocks for 14 cases (the Macro Oscillator's 960,000 samples, plan latency 0).
- 5,627 blocks for the five features cases (Modal Voice's 1,440,000 + 2 × 53 samples, plus the Time Stretcher's 151-sample plan latency).

The figures:
- **Today:** 4 × 2 × 2 × (14 × 3,790 + 5 × 5,667) = 1,302,320.
- **After slice 1, for example:** the v0.3.2 and v0.4.0 demo cases are set by their Plate Reverb (decay 2.5 s, pre-delay 20 ms, 3.37 s): 632 window blocks, 672 per render.
- **After slices 1 to 6, with the Sampler false:**
  - 15 cases at 40 + 8 = 48 blocks.
  - The v0.7.0 to v0.7.3 features cases keep the loaded Sampler's contribution. From the corpus patch, the longest zone is a one-shot of 14,000 source frames plus a 150 ms release. With the 151-sample plan latency, that is 21,351 samples (84 window blocks) for a 48 kHz source, or 22,589 (89) for a 44.1 kHz source: 124 to 129 blocks per render. The corpus kit's 14,000-frame zone uses a 44.1 kHz source (the corpus file), so 129 is the figure for this kit.
  - In total, 4 × 2 × 2 × (15 × 48 + 4 × 124..129) = 19,456 to 19,776, about 1/66 of today.
  - These Sampler figures are conditional on loaded sources, not the current test's measured result: the rig does not attach decoded audio today (`Session::pool` is skipped on load), so the test's printed windows give the exact figure, which is lower while the sources do not load, and the case says so.
  - A new corpus session without a Sampler then adds 768 blocks, instead of 60,640 or 90,672.
- **Unchanged:** the built-in topologies, 67,584.

What these figures exclude:
- Records cost O(state bytes) per strip and block, headers included, and complete port records are larger than today's prints.
- Until the cheaper-hashing change of 2026-11-17 (#742) the test also built readable states every block (`strip_states` in `record`); they are now built only for a failure report.
- The block reduction is not a runtime prediction. Cost evidence names the combined revision it measured.

### 19. Judging round 1: responses

1. **Claim.** Accepted.
   - The claim is on lossless records; digests are evidence.
   - Denormal-guard state, counters, caches, pending parameters and configuration identity are added to the rules.
   - Immutable deterministic tables are allowed; shared mutable state is prohibited.
2. **Seam.** Accepted.
   - No new dependency apart from the testing-only codec crate (round 2, V-5).
   - The encoding is defined once.
   - The gate enumerates registry entries and configurations.
   - The O(state bytes) per-block cost is stated.
3. **Evidence.** Accepted.
   - An exhaustive, reviewed inventory is the proof; transplants and mutations are witnesses.
   - Per-boundary witnesses replace the 64 full-tail cases, and the gate reports actual counts.
   - An unresolved obligation keeps the declaration `false`.
4. **Mix.** Accepted. A dedicated mix-state gate (section 14).
5. **Slice 1.** Accepted.
   - Two pushes, with every declaration `false` in push 1.
   - Slice 2's wording is replaced.
   - Cost evidence names the combined revision.
6. **Sections 16 to 18.** Accepted.
   - The contribution wording, compared-render blocks, probe blocks and the 5,627 derivation.
   - No "every record complete" claim.
   - The combined gate's duration, bytes and memory; not a runtime prediction; whole-job evidence before the CI limit returns.

### 20. Judging round 2: responses

1. **Sampler handoff.** Decided: the universal instance-only rule stands and the Sampler stays `false` (section 12).
   - Slice 4 is the Time Stretcher alone.
   - Slice 6's pinned set ends holding the Sampler pairs, with their reason.
   - The fallback comes from the loaded instance (section 14).
   - The completion is a follow-on task line, raised by section 17.
   - The figures are recomputed (section 18).
2. **Codec placement.** Decided: one testing-only crate, `transit-state-record`, at L0, with an enforced `TESTING_ONLY` exception and the `layering.md` sentence quoted with its addition. There are no per-crate copies and no conformance-of-copies test; round-trip tests remain.
3. **Codec details.** Accepted.
   - Logical counts, and tag 6's ceil(count / 2) words with odd-count padding.
   - Sign-extended signed values.
   - Child framing apart from top-level exhaustion.
   - Configuration child and state payload; an empty state payload, not an empty record.
   - Configuration equality established outside the digest.
   - `Applied`'s sentinel as a presence bool.
   - Raw-bit floats policed by the inventory, not claimed impossible.
   - The single-word detection claim removed, and the 2^-64 figure an estimate under a stated assumption, naming the hasher on main and the pending change.
   - Payload calls halved, not one per chunk.
   - All existing writers migrate in push 1, and no non-testing path exists.
4. **Witness coverage.** Accepted.
   - The boundaries are a checklist, each with its own continuation obligation and a common duration calculator only.
   - The bound is replaced by an illustrative calculation (reverb predelay at 96 kHz, granular spans), and the gate reports actual counts.
   - The logical-container exception is added.
   - Dormant engines are visited as concrete fields.
5. **Mix inventory.** Accepted, field by field (the section 14 table):
   - retained `latency` and `pdc_out`/`pdc_pos` encoded;
   - per-buffer overwrite proofs with poison witnesses;
   - `raw_latency`, `ch`, `suspendable` and the identity fields classified;
   - the MIDI host's boundary invariants;
   - `NoteDelay::len` and its live prefix, and `NoteView::len`;
   - the queue and note and pedal bookkeeping;
   - `mismatch` as telemetry;
   - touch slots and `last`;
   - `ClipFx` itself;
   - keys with `pending > 0`;
   - scope assertions for hardware, External Instrument and panic payloads.

   The canonical form is replaced with the proposed wording, a per-event assertion, safety releases and checked bookkeeping. The mix gate is stated as inventory, logical comparison and omission controls, with no restoration.
6. **Window and pinning.** Accepted.
   - (session, entry) pairs, rack chains and clip modules included.
   - Contributions from configured, loaded instances.
7. **Sections 17 and 18.** Accepted.
   - Ten minutes is a measurement criterion.
   - Numeric memory and headroom baselines come from the first combined measurement.
8. **Push 1.** Accepted. Every item of point 6 is explicit in slice 1's push 1.

### 21. Judging round 3: responses

1. §12 metadata sentence: applied as written.
2. §12 layering instruction: applied as written, with the path `docs/contributing/knowledge/layering.md` as the bullet's lead.
3. §12 tag-6 payload cell: applied as written.
4. §13 witness assertions and the boundary 4, 6, 7 and 10 cells: applied as written. The sustain row is added as boundary 11.
5. §14 buffer cell: applied as written. The mono `scratch` proof also names the instrument's second-output-channel contract and its witness.
6. §14 MIDI host cell: applied as written.
7. §14 admission ledger and readmission order: applied as written. The ledger text replaces the derivation bullet, the admission row points to it, and safety releases are stated as calling `release_instrument`.
8. §14 facts parenthesis: applied as written.
9. §15 migration list: applied as written, including `strip` in the scheduling divergence diagnostics with whole-StripPrint equality kept.
10. §17 baseline sentence: applied as written. Section 17 also states the Sampler's 26 percent share and that the trigger is intended. Section 18 states that the Sampler figures are conditional on loaded sources and that the kit's source rate is 44.1 kHz.

### 22. Rulings during push 1 (2026-11-17)

- **W-1.** Hardware inserts and External Instruments: a corpus case with one is pinned with the reason "hardware and External Instrument slot state not inventoried (#742)" and keeps today's full fallback window; the scope assertion fails only a case whose window the window rule shortened (`Topology::shortened`); the opt-in tail test's fixed eight-block window is unchanged and not bound by it; `HwSlot` and `ExtSlot` are inventoried in push 2.
- **W-2.** A key entry's `pending` is cleared when its strip is taken back `Unstarted` or faulted (no path reads it before the next fill), and stays encoded with `buf[..pending]`; a named regression covers the zero-worker case the inventory exposed.
- **W-3.** The canonical ledger keeps table order (release paths walk the tables in order); a table-order difference between the serial and worker renders is a finding.
- **W-4.** Section 16's edits to section 8 are applied in push 1 (section 5 keeps every sentence).

### 23. Rulings during push 2 (2026-11-18)

Applications of sections 12 and 13; no judging round was run. Judged by the coordinator, with two independent code reviews.

- **X-1.** The W-1 pins and the scope assertion are removed: the hardware-insert and External Instrument slots are inventoried (spec in the configuration child; `live`, and the send buffer while live, in the state child; the idle send unobservable with a poison witness).
- **X-2.** After each driver's drive, every home key entry's `pending` is cleared, replacing W-2's per-strip clear, so the protocol-fault paths are covered; the scheduling gate asserts it after every block.
- **X-3.** The Macro Oscillator declares completeness. Unobservable by overwrite proof and permanent poison witness: the slots' last-block outputs; the voice's block buffers; the voice's decay envelope (guarded by a testing assertion that the adapter sets no modulation amount the envelope scales, except Timbre on the chiptune model where the port zeroes its weight); in every engine other than the selected one, exactly the fields that engine's `reset()` rewrites in full on a switch; speech frames at and past the loaded bank's frame count. Derived and rebuilt on restore: the loaded bank's speech frames and the six-operator patches.
- **X-4.** The speech-frame claim rests on a precondition: no integrated word bank has an empty word, and each has fewer frames than the frame capacity. A test pinning it is owed (#742).
- **X-5.** Section 17's cost line was raised by this push and answered by shrinking the record: the first build's record (about 171,000 words per instance) made the one-seed corpus test 3.2 times slower; at about 47,600 words it measures 225 s against 187 s. **Corrected 2026-11-18:** this entry first accepted the landing because "the full scheduling test binary measures 901 s against 975 s before the push". That was wall time on a 24-CPU machine, where the binary's tests run side by side and only the longest one counts. On the 4-core Windows CI runner the same binary went from 780 s to 1,441 s with this push (Realtime job: Windows 19 to 31 minutes, Intel Mac 36 to 35, limit 75). The push raised the total work; it is within the limit and stays landed, and the excess is the five features cases that keep the Modal Voice window until slices 3 to 5. Later slices are measured by the CI test step or by summed per-test time, not by local wall time. Digesting complete records less often than every block stays an open option for a judging round.
