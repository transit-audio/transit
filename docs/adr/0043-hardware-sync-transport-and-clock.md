<!-- transit-index
title: Hardware sync: one selected MIDI input follows transport and optionally 24-ppqn clock; tick-count phase, filtered tempo and visible lock/freewheel state; per-output Clock, transport and Song Position with device-clock deadlines; runtime beat mapping and device-timestamped recording; per-machine preferences; four gated slices and a hardware loopback diagnostic; amendment 2026-12-06: slice 1 rulings on fault precedence, reopen refusal, retained position, stopped source Stop, cutoff identity, feedback eligibility, applied epoch and inactive stored source selection
-->
# ADR 0043: Hardware sync: transit follows and sends MIDI transport and clock

- **Status:** accepted 2026-11-03 (maintainer decision; proposed 2026-11-03, two judging rounds plus one amendment round for the idle clock); amendment 2026-12-05 accepted by delegation after three judging rounds: the final transport lifecycle (ADR 0062) and the pre-count zone (ADR 0052); amendment 2026-12-06 accepted by delegation after two judging rounds: slice 1 rulings on silent points; the maintainer may overturn the three delegated decisions listed in the 2026-12-05 amendment and the four listed in the 2026-12-06 amendment; amendment 2026-12-07 (2) accepted by delegation after four judging rounds, the maintainer may overturn its listed delegated decisions: the sync settings surface, the EXT toggle and activation order; amendment 2026-12-09 accepted by delegation after two judging rounds of the text and four review rounds of the code, the maintainer may overturn its listed delegated decisions: slice 2 clock-send policies and installment 2b; amendment 2026-12-09 (2) accepted 2026-12-09, the modes, the Pattern default, nothing at a cycle wrap in Pattern and the settings surface by the maintainer and the remaining choices by delegation after three judging rounds, the maintainer may overturn its listed delegated decisions: sync output modes after Logic's documented MIDI clock modes, Pattern by default; amendment 2026-12-09 (3) accepted by delegation, 2026-12-09, after two review rounds of the code, the maintainer may overturn its listed rulings and decide its open question on a start aligned to the idle grid: installment 2b part 1 (idle clock in device frames, audio-device handovers, the start from idle); amendment 2026-12-10 accepted 2026-12-10 by the coordinator under the maintainer's delegation, open to his reversal, judged settled with its recorded limits, which await the maintainer's explicit acceptance: modes installment M1, points the record leaves open; amendment 2026-12-10 (2) accepted 2026-12-10, the design and the maintainer's decisions (who owns the transport, the join on a local Play, clock with no Start seen, Clock only, no automatic start or join, clips starting on their bar while following) by the maintainer, judged settled 2026-12-10; its delegated rulings and stated limits await his explicit acceptance; not built: slice 3 clock follow; see the amendments at the end
- **Date:** 2026-11-03
- **Scope:** maintainer decision, issues [#93](https://github.com/transit-audio/transit/issues/93), [#183](https://github.com/transit-audio/transit/issues/183) and #320; transport buttons, transport follow, clock follow and clock/transport send.
- **Reopen when:** the reference rig cannot meet the measured jitter budget; the filter cannot follow the admitted tempo ramps without audible corrections; recorded material cannot retain its musical placement under the runtime map; or a second synchronization protocol needs to arbitrate the source.

## Context

Hardware sequencers must be able to start transit, set its tempo, and follow its transport.
The compatibility rig is a keyboard controller over USB, which can send and receive clock and
transport. A loop through its own ports exercises both directions. This is synchronization of
musical time, not a replacement for the audio interface's sample clock.

Today `Session::tempo` is a `transit_time::TempoMap` (960 model ticks per quarter), stored by
`crates/model/src/session.rs`. Its implementation is in `crates/time/src/tempo.rs`, not model.
`TransportStatus` reports playing, recording and session-sample position; `TempoGesture` in
`crates/engine/src/lib.rs` belongs to document editing and retiming. Neither is a clock follower.
`cmd/transport.rs` queues host requests (`transport.play {from}` queues one PlayExact, not a
Locate followed by Play), and the host admits them through ADR 0062's transport lifecycle
(`crates/ui-studio/src/host/admission.rs`, the Player Port in `host/player_port.rs`).
Playback applies them through the bounded action lane;
`player/audio.rs`, `player/audio/phase.rs` and `timeline_map.rs` distinguish rendered-ahead audio
from consumed device frames. Locate discards pending rendered audio and changes the transport
epoch; a loop wraps session position without rewinding the device clock.

The input parser in `crates/midi-io/src/ring.rs` separates interleaved real-time bytes from
channel messages and stamps them with `host_arrival_ns`. On this base it **offers** F8/FA/FB/FC
and F2 to the input ring; they are ignored for musical playback, not dropped by the parser.
Slice 0 added a bounded transport copy of FA/FB/FC/F2 and complete MMC envelopes
(`TransportEnvelope`, `crates/midi-io/src/transport.rs`; framed in `ring.rs`), forwarded by the
ingress worker (`crates/playback/src/player/ingress.rs`) and decoded on the interface thread
(`crates/ui-studio/src/midi_transport.rs`). F8 has no sync lane yet; section 6's lane is future work.
The [Monitor](../contributing/knowledge/midi-monitor.md) already observes them. Its display-only
`ClockRate` and one-second expiry are not a follower. [MIDI Learn](../contributing/knowledge/midi-learn.md)
matches notes/CCs; sync must work with no learned mapping, note route or Monitor window.

[MIDI output](../contributing/knowledge/midi-output.md) schedules host deadlines derived from
device presentation frames. This is sample-resolution scheduling, not proof of sample-accurate
USB delivery. [ADR 0020](0020-external-instrument-device.md) distinguishes the plan presentation
instant from Main's delay compensation A; [ADR 0027](0027-external-instrument-real-time-render.md)
owns hardware rendering. Neither contract can be replaced with UI time or input FIFO depth.
Live-input monitor alignment (#88) is not a clock fit; K14, K31, K44, K46 and K50 remain relevant
limits in [known issues](../known-issues/README.md). This base has no row explicitly naming
#185 or a zero-length MIDI note defect; retain the actual device-placement and short-note
regressions rather than inventing a closed status for either.

The policies below address hardware sequencers, drum machines, keyboard transport controllers, tempo-driven arpeggiators and clocked effects. Protocol requirements and transit’s explicit compatibility choices determine their behavior. Another application’s defaults do not establish a rule for transit.

## Decision

### 1. Clock domains and one authority

Use named coordinates and retain clock keys, epochs, quality and uncertainty at each conversion.
`H` is integer monotonic host nanoseconds from the Player's shared host origin, the same origin
used by MIDI recording. `D` is the output device's monotonically consumed sample ordinal at
device rate `Fd`; capture has its own ordinal and map. `S` is session samples at session rate
`Fs`, with seeks and cycle wraps. `q` is quarter notes, obtained from the active tempo map.
Render frames `R` can lead `D`; callback number is none of these coordinates.

Incoming MIDI clock `C_in` is a count of F8 messages, 24 pulses per quarter, each stamped at
arrival on the MIDI input thread as `H_n`, before worker or UI delay. Convert arrival H through
the same `ClockMap::host_to_frame` and historical placement machinery as recording. Do not
reinterpret a WinMM timestamp as H or as D. Arrival stamps retain `Arrival` quality and USB/driver
uncertainty even with a good audio map. Outgoing `C_out` is a series of quarter-note crossings,
mapped to D and then through `ClockMap::frame_to_host` to output-thread deadlines. While stopped,
the idle grid in section 5 supplies tempo-only crossings; it does not advance S or song q.

| Mode | Transport authority | Tempo and musical phase authority | Audio scheduling and recording |
|---|---|---|---|
| Internal (all sync inputs Off) | Local transport, including enabled MIDI transport buttons | Saved session tempo map: S to q | Device D; existing rate conversion and historical D to S mapping |
| External transport only (Transport) | Chosen input's Start/Stop/Continue/SPP; local Stop always works | Saved session tempo map; F8 has no effect | Device D, as internal |
| External clock (Transport and Clock) | Chosen input's transport; local Stop always works | Incoming tick count anchors q; filtered tempo interpolates between ticks; runtime external map replaces saved tempo events | Device D remains the sample clock; historical D/S/q segments place events |

In every mode, enabled idle output uses the active tempo without advancing song position.
Its time anchor is D with an open audio stream, otherwise H; this adds no transport authority.

Only one input is the active sync source; transport buttons do not select a source. Setting a
second port to a non-Off mode turns the former one Off in the same preferences transaction.
There is no first-message-wins arbitration.
Source/mode/offset changes are accepted only while stopped and after a take has finalized.
**Amended 2026-12-05.** Source, mode and sync-offset changes require the host's `exclusive_ok`
capability (ADR 0062 section 8: Stopped with nothing tracked, owed, held or deferred, not
finalizing, not faulted, not rendering). A false playing readout alone does not admit them.

If a source, mode or sync-offset change fails `exclusive_ok`, leave the entire preference transaction unchanged and report **Stop the transport and finish pending work before changing sync settings.** Before slice 3’s matrix amendment and gates are complete, Transport and Clock is unavailable through the UI, command API and restored preferences. Reject an attempted activation with **Transport and Clock is not available in this build.** A saved request for that mode remains stored but inactive; it must not silently become Transport-only or activate an external wait. F8 cannot release a slice-1 start.

Source generation and offered-sequence cutoff, session reset generation, Player runtime identity
and action sequence, applied transport epoch, and output sync generation are distinct identities;
none substitutes for another. Session replacement cancels sync-owned waiting, held and deferred
work before receipt delivery can release it.
Opening a session always starts stopped; record engagement is never persisted (ADR 0011).

### 2. Following transport

**Transport buttons** are on by default for every connected input, including inputs with no
note route or learned mapping. Slice 0 opens these inputs and handles MMC, FA/FB/FC and SPP
before clock follow exists. The [2026-11-04 amendment](#amendment-2026-11-04-transport-buttons-from-midi-devices)
defines the button state table: Start plays from the cursor, Continue from retained position,
Stop stops, and SPP locates without starting. F8 has no effect on tempo until slice 3.
The per-device switch and learned targets live in section 6's machine store.

The following **sync-follow** modes are separate from that switch. Off means no sync source,
not disabled buttons. Once explicitly selected, a port's enabled FA/FB/FC/SPP goes exactly once
through the selected-source admission below, instead of the button path. Transport buttons off
ignores that port's transport messages in either path; it does not disable F8 clock reception.
Other devices' enabled buttons act as local controls; in clock-follow mode their Play/Record
waits for the selected source just like the UI. MMC remains a button protocol, not a clock source.
Standalone MMC Play/Deferred Play and learned Play wait in that mode even from the selected
source's port; F8 alone cannot release them. Equivalent paired MMC/FA uses the selected-source
FA path exactly once, including its first-following-F8 rule.

**Amended 2026-12-05.** Selected-source transport is admitted through ADR 0062's single host
admission boundary (its section 7), using source-aware events in its lifecycle matrix, not a
second transport state machine. Duplicate filtering precedes command selection. Every admitted
Player action is submitted through the Player Port and tracked until retirement. Commands retain
Submitted, Held, Deferred, NoEffect and refusal outcomes; Held and Deferred do not promise
eventual execution. Source-aware means a selected-source message is not mapped blindly onto the
host's ordinary commands: Start does not use ordinary cursor Play, which substitutes the cycle
start or pre-roll; Stop does not use the host's Stop, whose Park and stopped cells return to zero
(ADR 0062 tables A, C5). Other devices, MMC and learned buttons remain local controls under the
same admission, with their duplicate filtering; they gain no source authority.

Audio/MIDI settings show **Off / Transport / Transport and Clock** per input port, default Off.
A selected port is opened even without a note route. The transport bar shows **Internal**,
**Transport: <port>**, or **External <bpm> · <port> · <state>**. The state is Waiting, Acquiring,
Locked, Freewheel or Missing; position uncertainty is an additional explicit warning.

| Message from the selected port | Operation |
|---|---|
| Start, FA | From stopped, locate to the enabled, nonempty cycle's start only when that start is at or after sample zero; otherwise locate to sample zero, then play. Sample zero is bar 1, not `Session::start()` (amended 2026-12-05; decided by delegation). This cycle-start interpretation is an intentional transit convention; wire Start means song zero. The start is a source-aware exact start at that target, never ordinary cursor Play. |
| Continue, FB | From stopped, resume the host's retained position, including a preceding SPP and a position before bar 1; do not return to the cycle start. Continue is not a Song Position message (amended 2026-12-05; decided by delegation). |
| Stop, FC | Cancel a pending start; stop and finalize recording through the normal stop path; retain position for Continue. Release playback notes and external destinations. |
| Song Position Pointer, F2 low high | `p = low + 128*high`, `q = p/4`, model tick `240*p`. Locate to that absolute sixteenth using the active map; do not wrap it into the cycle. Seeking at/past the cycle end follows today's play-through rule. SPP remains an absolute nonnegative sixteenth address from bar 1; it never acquires a session-start offset. |

**Followed Start and cycles before bar 1 (decided by delegation).** Compute the effective cycle using `wanted_loop()`: floor its start at the current `Session::start()`, keep its end, and discard an empty range or a range disabled by Cycle. A followed Start uses that effective start when it is nonnegative, otherwise sample zero. It bypasses pre-roll and retains the effective cycle unchanged. It does not trim the cycle to bar 1 or disable Cycle.

For an effective cycle `[a,b)` wholly at or after bar 1 (`0 <= a < b`), Start begins at `a` and every wrap returns to `a`. For a cycle straddling bar 1 (`a < 0 < b`), Start begins at zero; the first lap runs from zero to `b`, and every subsequent wrap returns to `a`, including the negative portion. For a cycle wholly before bar 1 (`a < b <= 0`), Start begins at zero, at or beyond the cycle end, so playback proceeds forward without engaging or wrapping that cycle. A cycle ending exactly at zero belongs to this last case.

Continue resolves the retained position at admission, floored at the current `Session::start()`, and retains the effective cycle. Starting before the cycle end engages it; starting at or beyond the end plays through. Thus Continue can play and loop wholly before bar 1 even though Start cannot begin there. Removing the zone can floor a retained position or invalidate an effective cycle, but never rewrites the stored cycle merely to follow Start. SPP remains an absolute nonnegative address from bar 1.

| Effective cycle | Followed Start | Wraps | Transport output with Song Position enabled |
|---|---|---|---|
| Wholly at/after bar 1 | Effective cycle start | Return to cycle start | Existing representability and ordered-resync rules |
| Straddles bar 1 | Bar 1 | Return to negative cycle start | Stop at each negative wrap; resume automatically on a prepared representable sixteenth after re-entry |
| Wholly before bar 1, including end exactly zero | Bar 1 | None from this Start; play-through | Normal nonnegative output rules |
| Wholly before bar 1, entered by negative Continue | Retained negative position | Normal cycle wraps | Receiver remains stopped throughout those negative laps |

Apply the selected-source matrix below before duplicate filtering: Rendering refusals, faulted-start refusals and Reset's cells take precedence. Start, Continue and Stop use that matrix's phase-specific NoEffect and cancellation rules, not the observed playing flag alone. Suppress SPP against a pending position operation only under the ordering and identity rules in “pending-locate equivalence” below. Suppress SPP against the current position only when phase is certain and no admitted position operation or start continuation can move the transport elsewhere before that intention is realized. Do not deduplicate against a last-SPP value remembered after playback has advanced: SPP p, advance, SPP p locates back to p. In a phase where SPP is eligible, count uncertainty prevents duplicate suppression even at the same numerical position; only an admitted phase-reset operation clears uncertainty and restarts acquisition. An ignored or refused SPP does neither. Do not implement these as toggles. An SPP does not itself start playback. Malformed or incomplete F2 is counted and ignored; a real-time byte between its two data bytes remains independent. An SPP received while playing is tolerated as an explicit locate, even though transit never transmits SPP to a receiver that it has left running.

**Amended 2026-12-05: SPP in each phase.** SPP is admitted like ADR 0062's Locate (tables A,
C8): stopped, it updates the position; in StartPending it updates the cursor and retained
position without moving the pending start; while Playing it submits a tracked Locate; in the
record phases it uses the take-safe Resume; in Park it changes Park's target; in Resume it
retargets the Resume directly; in Reset it has no effect; in Rendering it is refused (Tn).

**Slice-1 selected-source matrix.** These rules extend ADR 0062’s existing phases; slice 1 adds no external-start wait or first-F8 wait. After ingress validation and cancellation supersession, Rendering refuses every eligible selected-source Start, Continue, Stop and SPP with Tn before duplicate filtering. Reset ignores Start, Continue and SPP; Stop follows the Reset rule in “selected-source Stop while a Stop is pending” below. A fault refuses every start with the existing fault text.

In Stopped, Start and Continue admit one source-aware exact playback start. In StartPending, Playing, RecordPending, CountIn, WaitingForClock and Recording they are NoEffect; in particular they never cancel a count-in, join a start group, restart playback or create another recording ticket. In Park they use its one held-start slot: retain the message kind and its source, port and reset generations, not a prematurely resolved target; a newer eligible start replaces that slot. Resolve Start’s effective cycle target or Continue’s retained position only when Park completes and the held request is admitted. In Resume, Start and Continue are NoEffect because the existing record operation already owns the restart; they do not consume deferred slots. Generation, cutoff and feedback eligibility are checked again before a held start is released.

In StartPending, Playing, RecordPending, CountIn, WaitingForClock and Recording, selected-source Stop uses the corresponding C5 stopping and finalization behavior, retaining the applied stop position through Park `AtCursor`; its StopPending exceptions are specified in “selected-source Stop while a Stop is pending” below. SPP uses C8’s effects in every phase. Reset’s NoEffect and Rendering’s refusal take precedence over SPP uncertainty handling. In a phase where SPP is eligible, uncertainty prevents duplicate suppression; only an admitted phase-reset operation clears that uncertainty.

Transport-only mode keeps local Record’s ordinary meaning. It does not create a stopped “Record engaged, waiting for Start” state. Arming alone does not make a followed Start or Continue record. An existing RecordPending, CountIn, WaitingForClock, Recording or Resume operation keeps its ticket and take-safe-locate rules. Preparing Record while waiting for an external start belongs to slice 3’s separately amended matrix.

The inherited phase texts, capabilities, receipt and stage rules, one-held-start bound, 32-deferred-command bound, and their refusal texts remain authoritative. Selected-source events do not create a second transport queue outside those bounds. The existing bounded ingress queue and its loss recovery remain separate from the lifecycle’s held and deferred storage.

**Amended 2026-12-05: pending-locate equivalence.** Represent each pending position operation with its target, operation order, source generation and reset generation, plus the originating Player runtime/action identity and applied transport epoch where it has a Player submission. Park and Resume targets have continuation identities; they are not fictitious submitted Player Locates. Suppress an equivalent SPP only when the matching operation remains the effective latest position intention and no later admitted operation can move the transport elsewhere before that intention is realized. In particular, pending Locate A, Locate B, SPP A must admit the final A; finding an older outstanding A is insufficient. Retirement removes only the corresponding operation. Retargeting Park or Resume replaces that continuation’s target. Count uncertainty prevents equivalence suppression in phases where SPP is eligible.

At `3c6ad243`, `Ledger::locate` in `crates/ui-studio/src/host/lifecycle/ledger.rs` stores only a sequence, and `midi_locate_pending` in `crates/ui-studio/src/host/transport.rs` approximates its target from retained position. ADR 0062 section 14 requires sequence-and-target tracking. Verify that requirement after S2g and complete any missing target tracking in slice 1, together with this record’s additional identities and ordering rule; do not treat the current approximation as satisfying the final design.

**Amended 2026-12-05: selected-source Stop while a Stop is pending.** Selected-source Stop applies its ingress cancellation cutoff and supersession before receipt delivery. Preserve the pre-supersession phase and its required Stop action across that drain. In Park it drops the held start and preserves the existing Park destination; it neither requests Return to Zero nor submits an additional Stop solely because another source Stop arrived. Existing submitted and owed Stops remain required. In Resume it cancels the restart and deferred commands, enters Park with `end=AtCursor`, and submits a new Stop or owes it under ADR 0062 D-1, even if an earlier Stop is tracked or owed. In Reset it remains Reset and re-sends Stop, exactly as ADR 0062 table A C5/STz: successful submission adds a tracked Stop; nonfaulting refusal adds or preserves the owed obligation with the earliest unsent deadline; a fault takes R13. Reset completion waits for all required Stops and no owed Stop. A stopped source Stop with no cancelable work is a no-op. None of these cases invokes second-Stop Return to Zero. A required Stop is executed exactly once for the admitted event, even if receipt delivery completes the previous continuation in the same admission. Today’s button path queues remaining events during every StopPending kind (`dispatch_midi_buttons` in `crates/ui-studio/src/midi_transport.rs`, through `midi_stop_pending`); selected-source Stop must instead reach supersession before that continuation can restart.

Transport-only mode applies a start at the next admitted action boundary without waiting for F8.
Clock-follow mode prepares on Start/Continue and begins at the device frame of the first
following F8 plus the input delay (tick zero at the chosen start, then tick one a period later).
If that frame is already behind rendered audio,
apply at the earliest unrendered boundary, report late frames, and slew toward the source; never
backdate captured data. Clocks while stopped may acquire tempo but do not advance song position.

**Recording:** external Start/Continue records only when at least one track is armed **and**
the user has engaged Record. Record in Transport and Clock mode prepares the ticket and displays
**Waiting for external start**; arming alone never records. This requires deliberate recording engagement for hardware transport control; MIDI Start carries no record bit. External starts
bypass the local count-in. A duplicate Start during a take is ignored, not a restart or a
discard. Stop finalizes the take and clears Record engagement; arm states remain. For a real
locate during a take, finalize the current pass first, then locate, and resume a fresh pass if
Record remains engaged. Preserve both passes in the Record operation; use ticket cancellation
and acknowledge finalization before starting the next one. If preparation fails, stay stopped
with the take preserved and the reason visible. No SPP may throw away a take.

**Amended 2026-12-05: the sync waits in the lifecycle.** "Waiting for external start" and
"source Start/Continue received, waiting for its first following F8" are distinct sync lifecycle
states, distinct also from ADR 0062's device-clock WaitingForClock (a recording start waiting for
a valid device clock, `crates/playback/src/player/audio.rs`). Before enabling Transport and
Clock, extend the lifecycle matrix under ADR 0062 section 14: define each state's payload and
resource ownership, every command/receipt/stage/device-event cell, capabilities, state text,
precedence, held/deferred bounds and cancellation paths. A prepared ticket is not a submitted
Record fact. Only successful Player submission creates that fact; only the ticket's Started point
makes recording true. Stage delivery precedes receipt interpretation, and later receipts never
regress the phase. A Stop cancels the record-start ticket before its own submission can fail
(`Player::stop`, `crates/playback/src/player/device.rs`), so failure handling reads the ticket's
stage rather than assuming nothing happened.

Selected-source recording starts bypass count-in and pre-roll explicitly; they do not temporarily
change the user's settings. Take-safe locate waits for all required Stops, no owed Stop, retired
record-off and fresh stopped playback before preparing the next pass. Cancellation and failure
preserve already captured takes and finalize resources once. Slice 1 adopts these ticket and
Resume rules; the two clock waits are slice 3's, and their matrix design is settled in an
amendment round before that slice, not by its builder.

Local Play/Record in clock-follow mode waits for the source; local Stop is immediate and cancels
queued starts using the source generation and offered-sequence cutoff. Fresh external messages
after that cutoff may start again. In transport-only mode local controls keep their usual meaning.
Half-speed and scrub are refused in clock-follow mode; leave external sync while stopped to use
them. **Amended 2026-12-05.** Clock-follow mode is entered only through `exclusive_ok`, at Normal
speed. HalfSpeed and Scrub refusals leave phase, speed and positions unchanged. Internal and
Transport-only modes retain half-speed playback; recording at half speed remains refused
(`prepare_pass`, `crates/ui-studio/src/host/recording.rs`). Outgoing clock follows the applied
span's speed and presentation mapping, not nominal BPM alone. Every transition outside
StartPending or Playing obeys ADR 0062's Normal-speed invariant (section 3), which is enforced
after ADR 0062 S2g. MIDI Learn transport mappings do not consume or duplicate system sync messages.

A port may still carry notes and controllers normally. Real-time bytes are stripped out of the
channel stream by the existing parser and dispatched separately; they do not become notes, echo
traffic or recorded MIDI channel events. No track is implicitly armed, monitored or muted.

### 3. Clock estimator, lock and drift

Run the estimator on the MIDI ingress worker, never on the audio callback. All arithmetic below
uses injected arrival stamps and a supplied readout time. Admit 5..1000 quarter notes/minute,
the tempo map's range; reject nonfinite or nonpositive results instead of clamping bad input
into apparent lock. Keep 25 ordered stamps (24 intervals, one quarter-note window):

```text
N = 24; M = 4
d_i = H_i - H_(i-1)
m = median(d_i)
MAD = median(abs(d_i - m))
J = max(3*MAD, 0.10*m, 200000 ns)
I = { i in last 24 intervals : d_i > 0 and abs(d_i - m) <= J }
T_hat = sum(d_i for i in I) / |I|                 # ns per MIDI tick
B_hat = 60e9 / (24*T_hat)                        # quarter notes/minute
A_n = median(H_i + (n-i)*T_hat for i in I)        # filtered H of tick n
D_n = host_to_frame(A_n + input_delay_ms*1e6)
q_n = q_start + n/24                            # unwrapped quarter position
q_target(D) = q_n + (D-D_n) * B_hat/(60*Fd)
```

Evaluate the estimate after every tick with a full window; complete-beat boundaries below govern
lock evaluation, not estimate updates. For an even-sized set, median is the mean of the two
middle values. The interval filter is not a guarantee that every delayed arrival is rejected:
the 2 ms perturbation in the gate remains inside J. Accept up to 0.5 BPM transient error for
ticks 120 through 144 of that exact fixture, returning to the 0.2 BPM steady-state envelope
at tick 145 (25 ticks after the perturbation). The paired long/short intervals cancel while
both remain in the window, but each window edge exposes one of them. This finite window
response is preferable here to treating a plausible arrival delay as a lost pulse. Neither
the independent source-phase bound nor the continuous-phase rule gets a transient exception.

With fewer than 18 accepted intervals retain the last valid estimate and show Acquiring;
before the first full window, a median of available positive intervals is provisional only.
Outlier rejection affects the estimate, **not the tick count**: every received F8 increments
the running count exactly once, even when its interval is rejected. Never silently create ticks
to explain a long gap. A nonincreasing stamp, a known ring loss, or (after acquisition) an
interval outside `[0.5*T_hat, 1.5*T_hat]` makes position uncertain: an omitted/extra pulse cannot
be distinguished from transport or driver trouble. Drop phase lock and freewheel; reacquire
tempo from a fresh window, but require SPP or Stop then Start to reestablish absolute phase.
A sustained large tempo step can therefore require resync; gradual ramps within this band do not.
Start resets `n=0` and `q_start` to its chosen start; Continue resets them to the retained
unwrapped phase. SPP resets them to `q=p/4`, clears count uncertainty and starts acquisition
again. The first subsequent F8 anchors that position rather than advancing it by one tick.

Every 24 new intervals evaluate a complete beat. A consistent beat has at least 22 accepted
intervals, `MAD/m <= 0.05`, an estimate within 2% of the previous complete beat, valid device
mapping, no count uncertainty, and phase error at most 2 ms expressed as device samples.
Lock after **M = 4 consecutive consistent beats** (the first complete beat seeds the comparison
and counts as beat one if its other checks pass; the next three also satisfy the 2% check).
Any failed beat returns to Acquiring; counter/port/clock generation changes reset the streak.
Tempo can lock while stopped, but song phase is established only by the start/SPP rules.
The indicator reports musical lock and timestamp quality separately; Locked never means
calibrated sub-millisecond wire timing.

**Position follows count, not integration of the displayed BPM.** At each applied block boundary
let `q_play` be the continuous unwrapped rendered musical phase. The controller uses:

```text
v = B_hat/(60*Fd)                               # quarters per device sample
e = q_target(D_block) - q_play
W = 24*T_hat*Fd/1e9                             # one beat, device samples
v_block = v + clamp(e/W, -0.01*v, +0.01*v)
q_next = q_play + block_device_frames*v_block
phase_error_samples = e/v
```

The +/-1% term corrects drift over time; feed-forward `v` follows tempo ramps. Evaluate the
target at the device presentation frame of the audio being prepared, including converter
phase, not the UI cursor or the most recently consumed frame regardless of render lead.
An anchor update changes rate, never assigns `q_play = q_target`. Thus phase discontinuity
from drift correction is zero, tighter than **X = 1 ms** (`ceil(Fd/1000)` samples). Start from
stopped, an explicit locate/SPP and a normal cycle wrap are intentional discontinuities, not
drift correction. The underlying tick count stays unwrapped across cycles; only the session
view wraps, with a new loop iteration and the existing release/chase semantics. Large errors
remain visible and slew; lock is not declared merely because BPM looks stable.

**Clock loss:** when `H_now - H_last > 24*T_hat` (strictly more than one beat), unlock and show
**Freewheel: clock lost, last <bpm>**. Continue playing and recording at the last valid tempo
with the phase-correction term removed until Stop; never switch to the saved tempo mid-take.
Before any valid tempo, Waiting uses the saved tempo at the start position as a provisional
fallback, clearly labeled. An unplug marks Missing and uses the same freewheel policy.
Returning pulses recover tempo but cannot certify the missing count; require an explicit
position reset as above. This supersedes #93's early suggestion to fall back to session tempo.
Freewheel preserves an ongoing hardware-synchronized performance and its take when pulses disappear. The one-beat timeout and the requirement for an explicit position reset are transit policies.

### 4. Active tempo, rendering and recording

Transport and Clock mode disables saved tempo events and tempo editing from acquisition through freewheel;
Locked displays **External <bpm>**. Keep the saved tempo map intact. Use a runtime piecewise map
of `(D, S, q, rate, transport epoch, loop iteration)`; each adopted block extends the last
segment continuously with `v_block`. Device frames still advance audio at Fs/Fd; the rate
correction changes musical phase and the beat grid, not the hardware sample rate or the pitch
of every audio clip. S remains the elapsed session-sample coordinate between locates/wraps;
q is read through the runtime map, not by applying the saved map to S in Transport and Clock mode.
For a locate outside retained history, extrapolate from the current pass's latest tempo segment
to obtain S, then establish a new epoch at the requested q. Before any external segment exists,
use the saved map for this initial coordinate only. Cycle boundaries are musical addresses:
crossing the cycle's end q wraps to its start S/q and increments the iteration, even when the
actual elapsed sample length differs from the saved map's loop length. Do not also wrap at the
old sample end. Runtime history is keyed by epoch/iteration so two visits to one beat cannot
alias. Source changes while stopped preserve the current musical position under the new map.

This needs render plumbing, not repeated `tempo.set` commands or `TempoGesture` edits. At plan
preparation derive immutable musical addresses from the document's map for ticks-timebase clip
starts, MIDI content, loop boundaries and automation. Evaluate those addresses against the
runtime map while following; keep samples-timebase and time-locked material in S. As in
`engine::retime`, audio clip starts may follow beats but audio lengths and file offsets do not
stretch automatically. A held MIDI note, pedal release or automation point must not be replayed
when a new anchor is adopted. Meter events stay musical; split at meter/tempo boundaries with
ADR 0038's `render_span` rule and supply the same followed quarter/bar position and effective
tempo (`60*Fd*v_block`) to built-ins, hosted plug-ins, automation, LFOs, sequencers and metronome.
The UI's incoming BPM is B_hat; diagnostics may also show the small phase-corrected rate.

Record input **as today against D** with the record-start ticket and clock fit. Keep both the
original event stamp/device frame and the applied historical D/S/q segment; MIDI-to-beats
conversion uses the segment at the event, never today's estimate or worker wake time. A delayed
drain across a ramp, seek or cycle must yield the same result as immediate drain. MIDI takes
store the resulting musical ticks in today's clip representation; a ticks-timebase clip's
stored start is converted back through the saved map for persistence, and through the runtime
map for live playback. Samples-timebase placement remains sample based. Raw audio retains its
device-aligned samples and duration. Cut cycle takes at the actual applied wrap, not an assumed
constant-tempo loop duration. Preserve controller-only passes and enforce paired note-off order
and a minimum one-sample audible duration before quantizing to stored ticks. If stored note
endpoints round to the same model tick, retain at least one model tick; do not create a
zero-length note or reorder a controller across its neighboring note.

**Amended 2026-12-05: the rate converter.** Converter integration follows the amended ADR 0017
and ADR 0052 contracts. Preserve `Phase::reach`'s remaining-callback bound and exact rational
converter phase (`crates/playback/src/player/audio/phase.rs`). Determine late ingress against
audio already rendered through the converter's reach, not merely consumed D. Count-in completion
runs the converter on; the recording latch uses `Transport::record_ahead`/`Timeline::lead_in` and
`Phase::ahead`'s nearest-output-frame rule (ADR 0052's 2026-11-16 amendment). Outgoing tick
crossings retain this record's separate round-up rule. Filter look-ahead is not an additional
timeline offset. Preserve the documented distinctions between a running exact start, Locate,
count-in entry and Stop/end converter handling. CountIn ends through the ticket stage, never
because a UI counter reaches zero or a host step notices elapsed time. A host step may miss the
entire count-in without changing its latch or captured pickups.

The recording journal must retain the applied mapping segments needed for recovery, in an
additive, versioned journal extension; old journals keep their old interpretation. Flush those
segments with event batches on control and retain journals until the autosave contains the
take. Exhausted history/storage stops the pass through normal finalization with a recoverable
take and an explicit fault, rather than guessing beats or dropping captured audio. This is a
slice-3 gate, not a later recording follow-up. No audio FIFO backlog is used to infer phase:
live-input alignment (#88) concerns monitoring; the device placement contract concerns recording.

External tempo history is runtime state, not a newly saved session tempo track. Leaving Transport
and Clock mode while stopped restores the saved map: MIDI retains its recorded beats, raw audio retains
its duration, and playback at a different saved tempo need not reproduce the original live
performance. Show that limitation in help. Capturing a reusable external tempo map is later
work. Offline render uses the saved map and sends no sync; refuse it while Transport and Clock
mode is active with an explanation to leave that mode first.

**Amended 2026-12-05: the real-time render (decided by delegation).** This replaces the sentence
"ADR 0027 real-time bounce also requires internal mode in this scope, so an external Stop/SPP
cannot invalidate its fixed-range capture." ADR 0027 real-time render requires Internal sync mode
and `exclusive_ok` at admission, and owns Rendering until ADR 0062's settlement or retirement
completes (section 11); sync-mode changes stay refused until then, not merely until the writer
finishes. Incoming Start, Stop, Continue and SPP are refused through Tn during Rendering (today's
text "Rendering in real time: cancel the render first", `crates/ui-studio/src/finish/realtime.rs`)
and never alter its fixed-range capture. "Local Stop always works" (section 1) applies to ordinary
transport and sync waits; Rendering uses its existing Cancel and All Notes Off rules.

An Internal real-time render may send enabled transport and clock from its own applied transport
spans under section 5. Its submitted or owed Stops are not successful wire-state transitions.
Offline render sends no sync. An output sync fault retains section 5's port-local behavior and
does not independently cancel the render.

### 5. Sending clock and transport

Each output port has **Clock** and **Transport** switches, both off by default, and **Song
Position on locate**, default on when Transport is enabled (inactive otherwise). **Idle clock**
defaults on and is effective only when that port's Clock is on. It sends F8 while stopped so
hardware can display tempo and run an arpeggiator at that tempo. Clock alone serves devices
whose LFOs need tempo without transport. Transport alone sends state and position without F8.
Ports used only for sync are opened by the output worker independently of tracks.

While playing, generate ticks from actual applied transport spans, not a sleeping BPM timer. In internal or
transport-only mode the crossings are `q_k = k/24`, model tick `40*k`, converted through the
session tempo map including changes mid-bar. Use exact fractional crossings and round once to
the first device frame at or after the crossing; never sum rounded tick intervals. Under
external clock, derive crossings from the applied runtime map, regenerating the followed phase
for other devices rather than forwarding input F8 arrival jitter.

The callback publishes bounded Copy spans with transport/port generations, converter phase,
map revision, A and the device presentation mapping. The output worker enumerates the 24-ppqn
crossings and queues deadlines on the existing output path. Default sync deadline is the audible
Main reference, `H_k = P(R(S_k)) + A/Fs * 1e9 + output_delay_ms*1e6` at unit playback speed;
use the span's rate conversion for other speeds. This is the bare-output convention in
ADR 0020, **not** an External Instrument's uncompensated note stamp. Per-port output delay can
compensate a particular hardware chain; it never borrows a track's offset or changes note stamps.
If a deadline has already passed, send once as late and count it; do not claim the requested
negative offset was achieved. Loss of a valid presentation map is labeled approximate and
disqualifies a timing benchmark, as it does for note output.

**Amended 2026-12-05: which readout the sender uses.** After ADR 0062 S2g, host-side sync policy
and display read the single published playing/position pair established by S2g; retained
Continue position comes from the host position owner. The sender derives running deadlines and
discontinuities from callback-published applied spans, not from UI polling, lifecycle phase or
independently sampled Player flags. Stopped idle tempo reads the published stopped position while
its time grid remains anchored in D or H. (Before S2g the host still samples the Player's
playing flag and position separately, `observed` in `crates/ui-studio/src/host/drive.rs`, and the
retained position lives in `midi_transport.rs`; slice 1 does not build on either.)

**Idle grid:** the control or MIDI output scheduler thread generates idle ticks, never the audio
callback. Use the same sample-resolution deadline queue and per-port output delay as running
sync. The grid is a tempo oscillator, not a rendered span or a song-position counter. Internal
and Transport-only modes use the saved map's tempo at the stopped playhead; Transport and Clock
uses the followed tempo when Locked and the last valid tempo in Freewheel/Missing. During
Acquiring use the latest valid estimate, retaining the last valid tempo if no new estimate is
valid; before any valid estimate use the labeled saved-tempo fallback from section 3.

With an open, advancing audio stream anchor the grid to consumed device frames D, using its
clock key and D-to-H fit even though transport render time is stopped. With no audio stream use
monotonic H in integer nanoseconds, from an origin owned by the sync service that survives
Player replacement. Bridge a Player's H origin explicitly; never reinterpret a new origin.
At first activation seed an exact fractional grid origin at the supplied D or H readout; its
first tick is one period later. All ports share the underlying grid and apply their own delay;
enabling another port joins its next future crossing without resetting other ports.
Periods are `60*Fd/(24*B)` samples or `60e9/(24*B)` ns. Accumulate exact fractional crossings,
round each deadline up once (at most one sample or one ns), and retain the fractional remainder.
Use D-to-H plus output delay while device-anchored and H plus output delay otherwise. There is
no rendered Main reference to add A to while idle; the running handoff below aligns to Main.
On running-to-idle handoff, seed from the last running crossing's compensated presentation
instant and exact fractional phase, so dropping the render reference does not subtract A or
move the next deadline. Keep the current A revision for fault detection while sending.

A tempo edit, stopped locate into another tempo, or adopted followed-tempo update takes effect
at the next tick: keep that next deadline, latch the latest valid B there, and use its period
for the interval starting at that tick. Admit only that one future idle tick, so no train of
old-tempo ticks is queued. This also makes a stopped tempo change deterministic and continuous.

**Audio-device handover:** serialize open/close with dispatch. At an orderly close convert the
exact next D crossing through the last valid fit into H before retiring that clock, cancel its
unsent device-generation entry, and requeue that same ordinal once in H. At open keep H until
the new D-to-H fit is valid, then convert that same next crossing into the new D domain. Preserve
its host deadline, fractional phase and per-port delay (applied exactly once), within one new
domain unit of rounding; never reset the grid, duplicate a tick or catch up skipped ticks.
These explicit, continuous handovers are the only clock-key-change exception to the fault rule
below. An unexpected reset, missing bridge, expired fit or spacing violation uses that fault
rule; an open but invalid device map is approximate and cannot pass device-timing signoff.
Closing the MIDI output device/port itself stops idle output and cancels its queued generation;
closing only the audio stream hands the still-open MIDI port to H.

Idle F8 carries no song position and implies no transport state. No ticks between Stop and a
later Start/Continue count toward song position, with Song Position either on (Song) or off
(Pattern). The receiver contract is Start resetting to song start on the next Clock, regardless
of the number of prior idle ticks. Stop still releases external destinations and sends FC when
Transport is on; eligible idle ticks continue after FC under the idle generation, with no replay
of canceled running ticks. Clock off, Idle clock off while stopped, port closure, feedback
suspension and the fault cancellation window suppress idle ticks. Transport off alone does not.

**Deadline changes and port faults:** clock ticks never use the note path's `Track::last`
deadline clamp. Each port retains a sync generation, the last successfully sent tick ordinal,
and the last admitted tick's immutable deadline and local period. Check crossings in tick order
before inserting them into the deadline-sorted queue. Never retime already queued ticks when
a later span changes its map. A change of A in any applied span while sending faults that port's
sync, even if its next deadline would still be increasing. A continuous map revision is allowed
only if each new deadline exceeds the previous admitted deadline by at least half the smaller
of their two local tick periods, converted through their respective presentation maps. Equal,
reversed or more closely spaced deadlines fault; an unexpected clock-key reset or a missing
required running span also faults. Stopped idle generation requires clock observations, not
transport render spans.
This permits continuous tempo ramps while refusing a discontinuous compensation or mapping change.
These checks, successful-send accounting and late/bunched-tick faults also cover idle ticks;
ordinary tempo edits use the next-tick rule above, never the note deadline clamp.

The output worker serializes admission, fault handling and dispatch. On detecting a fault,
advance that port's sync generation before any further dispatch, cancel **all unsent sync
events** of the old generation (including earlier pending ticks), and reject later-arriving
old-generation spans. This observation is the cancellation boundary; it cannot undo bytes
already handed to the MIDI driver. Keep their successful-send count and ordinal, never replay
them, and record the canceled ordinal range/count and the triggering span/map/A in diagnostics.
Send Stop as the next sync message when Transport is enabled; a sticky pending Stop survives
queue saturation and precedes any resync. Show **Sync fault: timing changed; resync required**.
There is no claim of continuous receiver position across the missing ticks. Local playback and
recording continue; this fault affects only that port's sync, not the take or note-release reserve.

Recovery requires a fresh transport start or explicit per-port **Resync** request after the
worker acknowledges the fault. Use a new generation and the current applied position, never
the canceled tick count: with Transport and Song Position enabled send Stop (unless already
successfully sent), SPP, Continue, then Clock, using the preparation lead and representable
sixteenth rules below. With Song Position disabled use Stop/Start and show Pattern restart.
Clock-only output emits no transport bytes: it stays faulted until an explicit Resync or fresh
start, resumes at a newly prepared crossing, and warns that the receiver's song position must
be reset externally. Do not automatically recover on the next good span. Already-sent ticks
remain historical facts; only the new ordered position sequence establishes receiver phase.
Idle output is canceled at the same fault boundary and stays silent until this explicit recovery;
a good clock fit alone cannot restart it. If Resync is requested while locally stopped, discharge
the sticky Stop first, acknowledge recovery in a new generation, and resume only tempo-only idle
ticks at a newly prepared future crossing of the shared grid, without resetting other ports.
Retain the locate for a later ordered start; do not
send FA/FB and start the receiver while transit is stopped. Clock-only recovery keeps its warning.

Wire ordering is explicit (F2 is a three-byte System Common message, not a real-time byte):

- Starting at song zero sends **Start, then first Clock**, with the first F8 representing q=0.
  Reserve a preparation lead of `max(one tick period, 5 ms)` before that tick. It is lead time,
  not an extra counted tick. Prepare playback far enough ahead on a local start; an external
  start that arrives too late is sent in order and reported late, not silently backdated.
  From idle, choose a future crossing on the existing grid with this preparation lead, send
  FA, then the next emitted F8 at that crossing as q=0. Reassign musical phase there without
  resetting the time grid or treating its idle ordinal as song position. Prepare local playback
  so its compensated Main q=0 reference is that crossing before per-port delay; running spans
  then take over the same grid. Preserve already-sent idle ticks and cancel only superseded
  queued entries, with one producer owning each boundary tick. No idle F8 may slip between FA
  and the designated first running F8. If the 5 ms minimum exceeds a tick period, suppress
  intervening grid slots during preparation and report that intentional preparation gap;
  the underlying grid stays continuous, with no phase reset or catch-up burst. Late external
  starts retain the existing late-report rule; any unsafe spacing takes the port-fault path.
- Resume without a locate sends **Continue, then Clock**, retaining the next unsent tick and
  fractional musical phase, unaffected by idle tick count. Align the first running crossing to
  the idle grid with the same preparation/handoff rule; do not advance retained song position.
  Stop sends **Stop** and cancels all future ticks for that transport generation, while eligible
  idle output takes over the next crossing without resetting the time grid.
  A duplicate local request that changes no state emits nothing.
- A representable stopped locate sends **SPP** if enabled; nonzero initial play sends **SPP,
  Continue, Clock**. An unaligned stopped locate retains a pending target until the
  next-sixteenth rule below can apply at playback; it does not transmit a floored SPP.
  A playing locate or cycle jump sends **Stop, SPP, Continue, Clock** at the new position, with
  no F8 between Stop and Continue. Stop is due at the jump boundary, never early enough to
  truncate the old lap. The first new-position F8 follows the ordered preparation sequence;
  report any resulting resync gap rather than advancing a hardware song before the local
  jump. Old-generation ticks at/after the jump are invalidated.
  Idle output is also suppressed for this ordered resync sequence, including its preparation
  gap; it cannot insert F8 between Stop and Continue (or Stop and Start in Pattern mode).
  This ordering supports song-position receivers that require transport to be stopped before accepting SPP.
  SPP while the receiver is running is forbidden by this sender's MIDI compatibility contract.
- SPP represents only `0..16383` sixteenths. For an unaligned locate, leave transit's local
  position unchanged but keep that output stopped until the next representable sixteenth,
  then send its SPP/Continue and first tick; show **Waiting for sixteenth**. Do not floor SPP
  and pretend fractional position was transmitted. An out-of-range position leaves that output
  stopped with **Position outside MIDI SPP range** until a representable start. At a normal
  Continue with no locate, retained sub-sixteenth state needs no SPP.

**Amended 2026-12-05: output before bar 1 (decided by delegation).** With Transport and Song Position enabled, a negative local position is outside MIDI SPP range. Keep the receiver stopped and show **Position outside MIDI SPP range**. If playback jumps from a nonnegative position into the zone, send Stop at the jump boundary, invalidate unsent old-generation running events, and do not send a negative, clamped, wrapped or offset SPP. Do not send Start or Continue while the local position is negative. Eligible tempo-only idle clock may continue while the receiver is stopped, except during the ordered recovery preparation window.

On forward re-entry into the representable range, recovery is automatic unless the port has a sticky sync fault, is disabled or is feedback-suspended. Begin the existing ordered preparation sequence no earlier than re-entry. Select the earliest future representable sixteenth that permits the full `max(one tick period, 5 ms)` preparation lead; send its SPP and Continue in order, followed by its first running Clock when Clock is enabled. Do not backdate a missed zero crossing, floor a fractional position, or start at a position other than the selected sixteenth. Show **Waiting for sixteenth** during this preparation and report the preparation gap. If another wrap, locate, Stop or generation change supersedes that crossing, cancel the pending recovery and evaluate the new position. If no qualifying crossing is reached before the next wrap, the receiver remains stopped for that lap.

A cycle straddling bar 1 therefore stops the Song Position receiver on every wrap into the zone and attempts this recovery on every forward re-entry. A cycle wholly before bar 1 keeps that receiver stopped throughout playback there. This positional hold is not a sticky timing fault and does not require a manual Resync; an actual sync fault still requires section 5’s explicit recovery.

Clock-only output may convey tempo in the zone without claiming song position. With Song Position disabled, the existing Pattern policy applies there too: an initial play restarts the pattern, and a playing locate or cycle wrap uses Stop/Start. Local playback and recording are unaffected.

- With Song Position disabled, Start restarts a device's pattern on an initial play or loop
  restart; a playing locate uses Stop/Start, no SPP. The UI labels this **Pattern restart;
  song position not followed**. Note playback routing remains independent.

The protocol basis is the MIDI Association's [message summary](https://midi.org/summary-of-midi-1-0-messages)
and [MIDI 1.0 Detailed Specification](https://midi.org/midi-1-0-core-specifications): 24 clocks per
quarter, six clocks per SPP unit, and Start followed by clocks. The chosen preparation lead and
sub-sixteenth waiting rule are transit policies. Equal-deadline sync events retain the ordering
above and precede new note-ons, while note releases retain their safety reserve. Sync traffic
must not consume that reserve. A late backlog never bursts an unbounded train of catch-up ticks:
if a tick is a whole tick period late, enter the port-fault procedure above and report missed
ticks. **Added 2026-12-10 for ADR 0066:** Exception (ADR 0066 section 6): a run in recovery after a tempo change, from the first crossing after a record that it cannot send by its grid deadline until the first crossing whose mandated deadline is its grid deadline, measures each crossing's lateness from its mandated send deadline, the later of its clamped deadline and its recovery deadline (the previous crossing's actual send time plus the minimum spacing, and not before the record was read); its overdue crossings go at that pace, in order, and a crossing sent a whole local period or more after its mandated deadline enters the port-fault procedure as before. Also fault rather than dispatch two F8s less than half the smaller local tick period
apart by actual-send stamps; minor lateness must not bunch otherwise ordered deadlines.

**Feedback:** never enable sync sending to the same physical device as the active sync input
(`same_midi_device`, including aliases); keep the requested switches but show them suspended.
The existing note echo guard and storm detector are insufficient because Clock is excluded.
Other output ports may follow transit; there must be one source in the hardware wiring, with
MIDI thru disabled on return paths. Generation checks prevent software replay, not arbitrary
multi-device cabling loops. The diagnostic loopback below explicitly bypasses the same-device
send guard while disconnecting the returned input from transport control and the follower.

For default transport buttons, suppress incoming FA/FB/FC/SPP, MMC and learned transport
actions from any input matched by `same_midi_device` to an output with effective Transport send
enabled, including while stopped. Keep the button preference but show **Transport buttons
suspended: sending transport to this device**. This covers delayed echoes without a guessed
send window; intentional control from that device requires disabling Transport send or selecting
it as the sync source (which suspends send). On guard changes capture the input sequence cutoff
and discard older button events, so queued echoes cannot escape after send is disabled.
Clock-only output does not suppress buttons. The amendment defines cross-protocol coalescing.

**Amended 2026-12-05: four separate facts.** Host admission, Player submission, audio application
and successful MIDI-driver send are separate facts. The lifecycle owns submitted Player requests
and owed Stops (the Player Port returns a sequence and the lifecycle tracks it only on success; a
Stop refused without a fault is owed, ADR 0062 section 4); the output worker owns wire admission,
dispatch and successful-send accounting. Do not emit transport from a command reply, phase change,
held/deferred request or unacknowledged Stop. Applied transport evidence uses the callback-event or host-owned stopped-position identities specified below to reject stale work. Only command-caused callback events carry an originating Player action identity.

**Slice-1 output evidence.** Callback publication covers applied starts, Stops, running Locates, cycle wraps, natural ends and render transport. Each event carries its runtime identity, monotonically ordered publication identity, transport epoch, applied position and play state, and the presentation mapping needed to schedule it under section 5. A command-caused event additionally carries its originating action identity. An autonomous wrap or natural end has no invented action sequence: its runtime, publication identity and epoch identify it.

Slice 1 also publishes sufficient applied position progression, active-map revision, speed and presentation mapping to schedule the next representable sixteenth and detect a superseding discontinuity. A start/stop boolean and action identity alone are insufficient. This does not generate F8; slice 2 adds the 24-ppqn enumeration and idle grid.

A stopped Locate, including a Park target applied at completion, may change only host-owned position under ADR 0062 C8 and section 9. Publish that completed synchronous position effect explicitly through the host position owner after S2g, with reset generation and an ordered position revision. It may produce stopped SPP only when no admitted start or stop continuation can supersede it and the receiver is confirmed stopped; otherwise retain the latest target for the next ordered start. A cursor-only Locate during StartPending must not masquerade as an applied running Locate. Command replies, phase labels and UI polling are not substitutes for either evidence path.

Applied-event publication is preallocated and bounded to 2048 records per runtime, with a separate sticky loss indication. Overflow never blocks the callback or silently drops a discontinuity: the output worker faults affected sync ports before further dispatch, cancels their unsent generation and uses the existing sticky wire-Stop recovery. Publication loss does not stop or discard the local take. Old-runtime and old-generation records are rejected. The worker must retain successful-send accounting independently of publication retirement.

With Clock disabled, omit F8 from every sequence but retain the transport ordering, position representability, preparation lead, output delay and discontinuity rules. Do not wait for an F8 that this port will never emit. Slice 1 schedules these transport boundaries from applied evidence; it does not require slice 2’s idle-clock handoff.

Supply effective Transport outputs to the Player button guard before enabling their first send. At `3c6ad243`, `Player::configure_midi_buttons` in `crates/playback/src/player/device/midi_map_api.rs` returns no acknowledgment and can do nothing when borrowing the MIDI owner fails; the interface currently passes an empty output list in `crates/ui-studio/src/midi_transport.rs`. Slice 1 must provide an acknowledged guard-and-cutoff update. A busy or failed update leaves output activation pending and sends nothing. Serialize activation, deactivation and their input cutoffs with output dispatch so the first send cannot precede suppression and queued echoes cannot escape when suppression ends. Keep output sync generations distinct from Player action identities. Feedback suspension emits no replacement Player command.

### 6. Preferences and bounded publication

Slice 0 added `UiState.midi_transport` (`crates/ui-studio/src/ui_state.rs`; the profile type
`TransportPrefs` and its defaults are in `crates/model/src/midi_transport.rs`), persisted in
**ui.json**, alongside the existing `midi_profile`. It is an object keyed by exact input device name, with entries
`{"transport_buttons": true, "mmc_device_id": 0, "mappings": []}`. Thus the switch key is
`midi_transport[device_name].transport_buttons`; absent entries/fields default to true, id 0,
and an empty list. The id accepts integers 0..126; broadcast 127 is always accepted. The MIDI
settings UI exposes **Transport buttons** and **MMC device ID**. These preferences are separate
from `midi_input.rs`'s track routes and from `UiState.midi_profile`'s machine mappings. Learned
transport mappings use this same machine store, never the session or rack macros. Preserve disabled and disconnected entries
across restart/session load. Same-name devices share this profile; no enumeration-index fallback.
Button-switch changes apply immediately, cancel queued button actions and held-edge state, and
never stop an existing take themselves; re-enabling admits only fresh events. Sync-mode changes
below still require stopped transport. The switch gates standard transport (also from a selected
sync source) and learned buttons, not notes, CC routing or tempo reception.

Store per-input mode and `input_delay_ms`, per-output Clock, Transport, Song Position and
`idle_clock` switches and `output_delay_ms`, in
machine preferences (`ui.json`), keyed by backend, stable port id when available, otherwise
name plus ordinal. Delay defaults to zero, finite range -500..500 ms. Positive input delay adds
to the tick's phase-anchor time (transit plays later); positive output delay sends later.
Neither changes raw note/capture stamps. All sync-setting changes apply while stopped. Missing ports keep
their preferences and show Missing; never bind a different device merely because its enumeration
index matches. Reconnection starts a new generation, acquires clock afresh and never starts
playback by itself. An output reconnect cancels old ticks and remains stopped until a fresh
transport start/resync, including idle output; it never drains the old backlog. An initial open
of an enabled port may start idle ticks without starting playback. Uncertain aliases stay unbound until
selected explicitly.

All new preference fields have defaults; there are no new required session fields, format bump
or `needs` marker. Absent output Clock/Transport preferences default to Off; absent `idle_clock`
defaults to true, inactive when Clock is off. Preserve an explicit false across Clock off/on.
Help says "Send tempo while stopped; does not start or locate the receiver." Song Position
does not change idle behavior. An older session needs no migration
and does not override existing machine sync preferences. Existing arm and monitor persistence
rules stand. Saving a session does not silently turn an arrival estimate
into a permanent tempo edit.

The OS MIDI input callback only stamps, parses and publishes bounded records. Add a separate
preallocated sync lane (2048 events for the chosen input) so clock floods cannot spend note-off
reserve. The ingress worker consumes each `(port generation, sequence)` once independently of
Monitor/Learn scans. It filters ticks and sends semantic requests to control; control prepares
recording/locates and submits the action lane. A Stop also sets a sticky cancellation generation
at ingress admission so a full queue cannot lose it. Overflow invalidates queued starts, marks
phase uncertain, requests a safe Stop/finalization and reports the loss; no stale Start may
overtake that Stop. A fresh start after acknowledgment is required. Musical clock timeout alone
uses freewheel, not this queue-corruption policy.

**Amended 2026-12-05: ingress and status.** Reuse slice 0's complete-envelope, per-open sequence
and button-cutoff infrastructure; F8 uses the separate bounded sync lane, not the landed button
lane. Validate source/port generation, feedback eligibility and cutoff before lifecycle admission.
Apply cancellation in admission step 1 (ADR 0062 section 7) before releasing held or deferred
work. A control-lane loss uses safe Stop/finalization; ordinary clock timeout or missing pulses
retain section 3's freewheel policy.

After ADR 0062 S2f, sync waits contribute lifecycle state text through S2f's state producer
(ADR 0062 section 12). Device/action notices and refusals use its message channel, retaining the
arrival-stamped per-device throttle. A refusal, duplicate or canceled deferred action must not
produce a misleading success outcome.

Publish a coherent Copy snapshot `(tempo, phase anchor, source generation, clock key/revision,
lock/quality, last arrival, valid-until)` from the worker for adoption once per audio block.
The tempo/anchor pair is atomic as a **whole publication**, not two independent relaxed
atomics: the worker publishes each snapshot whole into one slot with one writer. At a block
boundary the callback makes at most sixteen attempts to read it, each a fixed number of loads;
if a publication overlaps every one, it keeps its previous complete snapshot, counts the miss,
and checks expiry from device frames, as it does if the worker stalls. No unbounded retry,
lock, allocation, destructor, sort, estimator or OS send on the callback. (Corrected
2027-01-01: this paragraph prescribed a snapshot queue and no retry loop, which the
implementation never had. A CI job inspects the compiled read on each native platform and
fails if its loop is not bounded by that count.) Control retires owned storage. Any necessary new
unsafe stays within [ADR 0013](0013-unsafe-only-in-transit-rt.md)'s allowlist and review rules.

## Implementation

Slice 0 is landed. Slices 1 to 4 retain their order after ADR 0062 S2f and S2g. Slice 1 extends
the final lifecycle and includes minimal applied transport-event evidence for sending; slice 2
extends that evidence to clock spans. Gates exercise the pure matrix and `step_host` through
`device_free_app` (`crates/ui-studio/src/host/step.rs`, `host/testing.rs`), including
Park/Resume/Reset, held and deferred limits, owed Stops, stage-before-receipt delivery, stale
runtime/source generations, Rendering refusals, negative positions and converted-rate starts.
Existing numerical, take-placement, callback and hardware gates remain unchanged except for these
added cases (amended 2026-12-05; this replaces "slices 1 to 4 are unchanged"). Each slice is
independently gated. Split near-budget Rust modules by concern before implementation; this
document authorizes no file-size exception.

**Prerequisites of slice 1 (amended 2026-12-05).**

- Pure-move splits, each in its own commit, before sync behavior is added to the file:
  `crates/playback/src/player/device.rs` (1,451 lines at this amendment), `player/audio.rs`
  (1,437), `player/ingress.rs` (1,256; an `ingress/transport.rs` child already exists) and
  `player/midi_out.rs` (1,233), and `crates/ui-studio/src/audio_devices.rs` (1,362) if the
  settings work grows it. New fixtures do not go into `player/audio/tests.rs` (1,444) or
  `player/device/tests.rs` (1,348) unless those are split first. Recount after ADR 0062 S2g.
- A deterministic fixture pinning MIDI Continue received between a Park Locate and Stop
  completion: it stays queued and then starts at the Park target (#739). It lands before slice 1
  changes dispatch, or as an explicit prerequisite commit of slice 1. #739's other open lines (a
  fault-interrupted Locate; whether `options.low_latency` waits for `sync_allowed()`) do not
  block slice 1; sync tolerates the refusals either produces.

| Slice | Work | Gate before merge |
|---|---|---|
| 0. Transport buttons (landed) | Default-on MMC and real-time buttons, per-device switch, global MIDI Learn transport targets in machine preferences, device-named hint/status, bounded control delivery and feedback suppression, with the amendment's cursor-start rule. Later slices test their lifecycle interpretation of these buttons (ADR 0062's final matrix), not a reconstruction of slice 0's flags, and do not rerun slice 0 as a new feature. | Deterministic MMC bytes (all commands, ids, truncated SysEx), real-time state sequences, switch/default persistence, learned targets round trip in ui.json and refusal in session MappingSet, hint/status texts and throttling, coalescing and feedback guard; injected stamps only, no scheduling or wall-clock assertions. |
| 1. Transport follow and send | Typed sync ingress, single-source preferences, minimal source indicator, source-aware Start/Stop/Continue/SPP admission in ADR 0062's lifecycle (section 2's 2026-12-05 rules), recording tickets, output serialization and feedback guard. Applied callback events and position progression, host-owned stopped-position publication, and bounded publication-loss handling as specified in section 5, sufficient for truthful transport sending and prepared-sixteenth recovery; no clock generation. Effective Transport outputs supplied to the Player button guard. Identity-aware pending-Locate equivalence. Clock follow choice remains unavailable until slice 3. | Parser interleaving and generation tests; state matrix including armed/unarmed tracks and existing record-engaged phases, with no stopped external-start recording-engagement state in Transport-only mode; duplicate requests, SPP at bounds, full queues, unplug and local Stop; fake output asserts byte order and no audio-thread sends. Added 2026-12-05: source/mode/offset refused without `exclusive_ok` (busy but stopped, finalizing, faulted, rendering) and session replacement cancelling sync-owned work; selected-source Stop in every StopPending kind, held-start cancellation, same-drain completion, owed Stop and held Continue resolving its target after Park; SPP in every phase and target-aware Locate deduplication with stale runtime/source generations; ticket stage before receipt and failure after cancellation; negative cycle start, negative retained Continue, zone deletion and flooring, crossing zero, and Pattern mode; the Normal-speed invariant after S2g; active clock-follow HalfSpeed/Scrub refusal coverage belongs to slice 3; render admission, refused input during Rendering, render Stop/settlement and output order; guard activation ordered with output enable/disable; overflow, cutoff and status (no false success); one published readout; start and record at converted rates. |
| 2. Clock send | Applied transport spans to output worker, 24-ppqn deadlines, tempo-map changes, per-port Clock, Idle clock and delay; stopped D/H grid and device handover. | Scripted device/map verifies crossings within one device sample (one ns without a device), no accumulated rounding, running and stopped tempo changes, idle-to-Start continuity, device open/close handover, rate conversion, cycle/locate invalidation, delayed worker, PDC and offset sign; compensation/map fault, generation cancellation and ordered resync cases below; strict callback allocation gate; running and idle reference hardware diagnostics before claiming #183's jitter target. Added 2026-12-05: clock boundaries before and across bar 1 (Song, Pattern and Clock-only output), half-speed crossings and running-to-idle handoff at half speed, converter reach and small blocks, render clock spans, submitted-versus-applied-versus-sent cases, and scheduling from applied spans rather than the published readout. |
| 3. Clock follow | N=24 estimator, M=4 lock, bounded phase controller, runtime beat-map render integration and recording/recovery history. Enable Transport and Clock. | Synthetic jitter/ramp/drift and loss fixtures; exact state transitions and sample-error bounds; MIDI/audio take alignment and journal recovery across map changes, short notes and held notes at cycle seams; block-partition and no-allocation checks; source loss never discards a take. Added 2026-12-05: the two sync waits' matrix cells (section 2), settled in an amendment round before this slice; latch and count-in preservation at converted rates, including a count-in that does not convert to whole output frames; source waits, the device-clock wait and freewheel kept distinct from ingress corruption. |
| 4. UI and diagnostics | Complete source/lock/quality presentation, preference help, counts, loopback page and benchmark export. | UI state/default/persistence tests with injected stamps; diagnostics arithmetic with scripted samples; real USB loopback report and reference rig signoff, including reconnect and loaded runs. Added 2026-12-05: lifecycle refusals, preparation gaps, the pre-count zone limitation, the render send policy, and separate admission, application and send counts in diagnostics. |

**Additional slice-1 closure gates.** Exercise every selected-source message in every existing lifecycle phase, including faulted and Rendering precedence; Park-held Start and Continue target resolution; Resume duplicate suppression; Reset Stop re-send with successful submission, nonfaulting refusal, earliest owed deadline, fault and same-admission completion; and eligible versus ignored uncertain SPP. Test pending A, B, A locates, continuation retargeting, receipt retirement and stale identities. Cover cycles wholly nonnegative, straddling zero and ending at or before zero, negative Continue, zone deletion, and a lap too short to complete output recovery. Assert repeated negative-wrap Stop/recovery ordering, no negative or clamped SPP, maximum SPP boundaries, Clock-disabled transport sending, and Pattern behavior. Test host-owned stopped-locate publication, StartPending cursor-only Locate, autonomous wrap/end identities, publication overflow and sticky output fault, and failed guard activation before first send. Test unavailable Transport and Clock through UI, commands and restored preferences. Use the existing exact phase and refusal texts plus this amendment’s new texts. Normal-speed invariant coverage belongs to slice 1 after S2g; active clock-follow HalfSpeed/Scrub refusal coverage belongs to slice 3, when that mode can actually be entered. All stamps, readouts, device progress and dispatch outcomes are injected.

Implementation touch points are `midi-io` parsing, new focused playback sync modules beside
`player/ingress.rs` and `player/midi_out.rs`, `action_lane`, `timeline_map`, `record/start`,
`midi_capture`, plan preparation/render transport, the engine's transport/take builders,
the host admission boundary and lifecycle matrix (`crates/ui-studio/src/host/admission.rs`,
`host/lifecycle/`), the Player Port (`host/player_port.rs`), the host's position owner after
ADR 0062 S2g (retained position), and Audio/MIDI settings. Extend `TransportStatus` with runtime sync readout rather
than storing it in `Session`. Do not recompile a document on every tick. Keep #185's historical device
placement invariant and ADR 0038's block-split contract in the integration gate.

## Gate

### Deterministic evidence

Drive fake input, device callbacks, control drain and output dispatch explicitly. Supply every
arrival, readout, deadline and device-map observation; never sleep and assert that a worker woke
soon enough. A failing test is retained and investigated, not rerun to get green. The area gates
and [gates.md](../contributing/evidence/gates.md), [CONTRIBUTING.md](../../CONTRIBUTING.md), and
fresh-context [ADR 0009](0009-refutation-review-before-every-push.md) review apply to implementation.
This docs-only proposal runs no Cargo commands and claims no implemented or hardware gate pass.

- Slice 0: feed complete MMC envelopes for 01/02/03/04/05/06/07/09/44, configured and 7F ids,
  a different id, malformed lengths and a truncated SysEx (including missing F7/subframe),
  split callbacks and interleaved F8. Test Locate against session frame rates, drop labels and
  timecode offset. With no mappings/routes and Monitor closed, exercise the amendment's whole
  state table, pending starts/count-in, repeated Start/Stop, SPP then Continue, and ignored F8.
  With cycle on/off and pre-roll enabled/disabled, verify cursor-start Play and exact retained
  Continue after SPP and after Stop/Pause, even when the edit cursor differs from that position.
  Test default-on/persisted-off per device, reconnect and switch cutoffs; all six learned targets
  survive machine-store round trips/session changes, while session mapping attempts are refused
  without mutation. Check note/CC press-release-held edges, source conflicts, exact device-named
  Record hint/status texts, count-in/pre-roll/arming parity, and status limits at injected stamps
  0, 999999999 and 1000000000 ns; verify the Record Exit help text below.
  In Transport and Clock mode, test MMC 02 and 03 separately from both the selected and another
  input, and learned Play: drain control with no source start, then inject F8 without source
  Start/Continue; each request stays waiting without playing. Inject source Start/Continue
  (separate cases), then its following F8: exactly one start is admitted at section 2's boundary.
  In Internal and Transport-only modes, MMC 02/03 start at the local action boundary without F8.
  Coalesce paired MMC 02/03 and FA, and MMC 01 and FC, in both orders and all three modes;
  retain Stop-then-Start ordering. With a paired Transport output enabled, reject echoed actions
  while running/stopped and after a delayed drain; Clock-only output still permits buttons.
  Prove overflow cannot lose Stop or resurrect an old start, and no audio callback decodes,
  allocates or sends. These extend, rather than replace, the slice-1 recording/feedback gates.
- Use these separate exact fixtures at 48 kHz, with a perfect supplied H-to-D map, zero offset,
  and all arrivals/readouts injected. Let H0 = 1e9 ns; round each supplied stamp once to integer
  nanoseconds. Constant-tempo truth is `h_i = H0 + i*60e9/(120*24)`, for i=0..192. Set
  `H_i = h_i + (-250000 ns if i is even, +250000 ns otherwise)` and add exactly 2000000 ns
  to H_120. After four consistent beats (n=96), require `abs(B_hat-120) <= 0.2 BPM` except
  n=120..144 inclusive, where the bound is 0.5 BPM. Check **every tick**, including both
  boundaries: B_120 = 119.5219123506 and B_144 = 120.4819277108 BPM (within 0.00001 BPM
  for stamp rounding); B_145 returns to 120 within that tolerance. All 24 intervals are
  accepted at those two failing boundaries from round 1. Recovery is mandatory by tick 145,
  not a new acquisition grace period. Include an unperturbed counterpart with no exception.
- For the ramp fixture, source time t is seconds, with B(t)=120 for 0..8, then
  `120 + 0.2*(t-8)` for 8..68, then 132 through t=76. Its integrated truth is q(t)=2*t
  through 8; `16 + 2*u + u*u/600`, u=t-8, through 68; then `142 + 2.2*(t-68)`.
  Solve q(t_i)=i/24 for ideal source pulses. Run epsilon in {-0.0005, 0, +0.0005}, set
  `h_i = H0 + t_i*1e9/(1+epsilon)`, and add the same alternating +/-250000 ns jitter,
  with no 2 ms perturbation in these separate ramp runs. True BPM in host/device time is
  `B(t)*(1+epsilon)`. Require error <=0.2 BPM at every post-acquisition tick; there is no
  transient allowance for the ramp or source/device mismatch.
- For both fixtures check `abs(phase_error_samples) <= 96` at every post-acquisition block
  boundary, including ticks 120 and 144 and their following blocks. Independently compare
  q_play with the ideal source q at that device frame, **not** q_target reconstructed by the
  estimator; divide that quarter error by the true quarters/device-sample rate and require
  <=96 samples too. Feed snapshots causally (only arrived ticks) and test the block partitions
  below; neither oracle may hide an extra/missing pulse behind smooth BPM. Require zero
  drift-induced phase jumps and a correction term within 1%. These remain implementation
  acceptance bounds, not claimed gate passes. At constant exact tempo expect the exact
  24-tick estimate and no accumulated drift over one synthetic hour.
- Lock transitions use the four complete consistent beats, including exactly-at/just-past
  one-beat expiry; supply zero/backward stamps, duplicate/dropped F8, a burst sharing a stamp,
  an out-of-range BPM, a tempo step, old generations and invalid/stale clock maps. Verify
  Freewheel retains the last tempo, keeps an active take, and requires phase resync after loss.
- Run full transport sequences with cycle on/off, FA/FB/FC repeated, SPP 0 and 16383, malformed
  F2, realtime bytes inside notes/F2/SysEx, notes and clock on the same port, no note routes,
  Monitor closed and Learn active. Check recording ticket cancellation, pending Start then
  Stop, SPP p then advance then SPP p, same-position SPP after count uncertainty, locate while
  recording, controller-only takes and recovery; compare delayed versus
  immediate event drain. Negative controls must fail when arrival is replaced by drain time,
  when the saved map is used under external follow, or when raw ticks are integrated as BPM only.
- At session/device rates 44.1/48/96 kHz and block partitions 1, 17, 64, 128 and 512, use a map
  with a change at quarter 2.5 (mid-bar), plus meter changes, to verify `40*k` model-tick output
  crossings. Test locate between sixteenths, maximum SPP, nonzero cycle start, transport-only
  send, Clock-only send, disabled SPP, same-device suppression and loopback isolation. Inject
  A changes and +/-offsets; prove Start precedes first F8, no obsolete tick survives Stop,
  and a stalled sender cannot burst catch-up clocks or exhaust note-release reserve.
- Drive stopped idle output at 120 BPM from exact D=0 at 48 kHz: ticks fall at 1000, 2000,
  3000, ... samples, independent of callback partitions or control drain delays. Repeat in H
  with exact period `1e9/48` ns, rounding each crossing once, and at 44.1/96 kHz and fractional
  tempos for one synthetic hour; error is at most one sample or one ns, without accumulation.
  Adopt 60 BPM between ticks at 2000 and 3000: the next tick remains 3000 and latches the new
  rate; subsequent ticks are 5000, 7000, ... . Repeat with followed-tempo updates, a stopped
  playhead move into a new tempo, last-valid freewheel and pre-acquisition fallback.
- After N idle ticks, for N in {0, 1, 37, 192}, prepare Start on the unchanged 120 BPM grid.
  Inject FA at crossing N after that idle F8 (at the origin for N=0), then the first running
  F8 at crossing N+1, exactly 1000 samples later: assert FA-before-F8, the full preparation
  lead, q=0 for that F8 for every N, and q=1/24 at the following crossing. No idle count becomes
  a song offset. Assert compensated local q=0 alignment, one owner per boundary tick, +/-port
  delays and multiple ports joining one grid. Repeat Stop-to-idle, Continue with retained
  fractional position, Song/Pattern modes and Clock-only output. At 1000 BPM assert the 5 ms
  preparation gap suppresses intermediate slots without changing grid phase or bursting later.
- Hand over D-to-H and H-to-a-new-D with injected clock keys, origins, fit observations and
  readouts, including before/at/after a due tick and while a tempo update is pending. A normal
  handover keeps the same next ordinal/deadline within one destination unit, applies delay
  once and emits it once; cover a changed device rate. An invalid bridge or overdue/bunched
  tick faults and stays silent until acknowledged Resync. Closing the MIDI port, disabling
  Clock/Idle clock, reconnecting, feedback suppression and fault cancellation must invalidate
  queued idle entries; delayed old entries cannot escape. Stopped Resync sends no FA/FB and
  resumes idle only after the sticky FC. A playing locate/resync admits no idle F8 inside its
  Stop/SPP/Continue or Stop/Start sequence. Test default-true and persisted-false preferences.
- Script the compensation reversal at Fs=Fd=48000 and 120 BPM: tick k has uncompensated
  frame 48000 and A=4800, so it is queued for frame 52800; the next span has A=0 and
  tick k+1 at frame 49000. Present both spans before either deadline. Expect a port fault
  on the A change, both ticks canceled/accounted for (k+1 refused before admission), no F8
  at 49000 or 52800, and Stop when Transport is enabled. A fresh acknowledged Resync must
  send the ordered position sequence in a new generation; a delayed old span cannot escape.
  Repeat with k already successfully sent: keep exactly that one send, suppress k+1 and
  require the same fault/resync. Also inject an A increase, unchanged-A map reversal,
  equal/too-close future deadlines, and a map update that preserves the spacing bound;
  only the last continues without a fault. Exercise Transport off and Song Position off.
  Check canceled/refused ordinals, last successful ordinal, fault visibility, and the new
  phase reset; no reordered/bunched F8s or silent loss of clock count is an acceptable result.
- Count allocations/frees and MIDI sends over the actual callback path, including adoption,
  loss, overflow, wrap, recovery and idle handoff. Idle ticks and device handovers perform no
  tick generation or sends on the callback. Assert coherent tempo/anchor snapshots under a scripted
  publication race, never a timing-based race. With four or more rendered strips force serial
  unless explicitly testing workers, per the existing gate rule.

### Hardware diagnostics, not a unit test

On the diagnostics page select a keyboard controller's USB output and returned USB input. Configure
one clock source: transit sends, the hardware receives/returns, and the diagnostic input is
measurement-only (follower, transport follow and note echo detached). If the device does not
return USB sync directly, use its own MIDI Out-to-In cable with USB routing configured and
record that exact route; verify returned FA/F8/FC counts before measuring. Test hardware-as-source
separately, with transit's send to that device suspended. Never use a closed clock-control loop
as evidence of follower stability.

At 48 kHz and buffers 64 and 128, collect one hour at 120 BPM, then a programmed tempo change
and ramp, both with an unloaded and with the reference loaded session. Measure playing and
transport-stopped Idle clock separately under both loads; the page shows idle-tick jitter,
late/lost counts and drift alongside running-tick results using the same calculations and bound.
Log tick sequence, idle/running classification, anchor domain/generation, intended device
frame `d_k`, returned arrival converted to device frame `r_k`, actual-send stamp, map quality,
late/lost counts, source settings, firmware, backend, rate, buffer and load. Require a valid
audio map throughout; arrival-derived return timing is explicitly an end-to-end USB/driver
measurement, not isolated transmitter jitter or calibration.

```text
L = median(r_k - d_k)                 # one fixed latency for the run
j_k = (r_k - d_k) - L                 # residual in device samples
```

The #183 acceptance target is **max(abs(j_k)) <= 24 samples at 48 kHz** (0.5 ms;
`ceil(0.0005*Fd)` elsewhere), zero lost/extra ticks, and absolute difference of first/last
minute median residuals <=24 samples. Report p50/p95/p99/max and fitted drift in samples/hour
as well; do not subtract a fitted slope to hide drift. Report startup/locate events separately
from steady ticks, with their actual wire ordering. K46's known 1 ms USB/scan sawtooth may fail
this target: a failure is evidence to reopen the budget or improve the path, never permission
to claim success from the filter's smooth BPM. Retain the raw trace and record the run and
limitations under `docs/benchmarks/` with an index row. No hardware result is asserted here.

Without an audio device, run the stopped diagnostic in H: substitute intended deadline `h_k`
and returned monotonic arrival `a_k` for d_k/r_k, and compute one median latency and residual
`j_k = (a_k-h_k) - median(a_k-h_k)` in ns. The target is `max(abs(j_k)) <= 500000 ns`, zero
lost/extra ticks and first/last minute median difference <=500000 ns; report percentiles and
drift in ns/hour. This is a separate monotonic-domain measurement, not device-sample evidence.
Split results at anchor handovers and report their gap/rounding separately. The deterministic
deadline bound (one sample or one ns) is distinct from these measured USB/driver jitter targets.

## Consequences

- Every connected input can supply default transport buttons; one selected sync source can drive
  transport/tempo follow while notes on that port keep working. Ports
  can independently receive regenerated clock or transport. Output Clock and Transport remain off by
  default; enabling Clock also enables stopped tempo output unless Idle clock is explicitly off.
- Tick count determines musical position, but 24 ppqn and arrival jitter limit phase evidence.
  Filtering trades response time for stability; losing ticks cannot be repaired with confidence
  from tempo alone. Freewheel protects a take and visibly relinquishes phase lock.
- The tempo track is inactive while following. Unwarped audio keeps its duration; external tempo
  does not grant general audio time stretching or persist a performance tempo map. Saved MIDI
  beats and raw audio may diverge when later played under a different internal tempo.
- Runtime beat addressing and recording-history integration make slice 3 larger than a BPM
  estimator. They are required to prevent a convincing tempo display above an unsynchronized
  renderer or incorrectly placed take. UI polish cannot be used to defer those contracts.
- Same-device send/follow is suspended to prevent a clock feedback loop. Diagnostics is a
  separate measurement mode. Devices without SPP use the explicit pattern-restart limitation.
- Offset and PDC choices affect measured alignment; USB delivery accuracy remains hardware
  evidence. The proposed 24-sample bound is a signoff target, not a new default justified by tests.
- A compensation change interrupts outgoing sync and needs explicit resynchronization; notes
  retain their existing safety policy. A one-beat interval window permits the specified brief
  BPM excursion on a delayed arrival while phase remains continuously controlled.

## Alternatives considered

- **Transport only.** Useful slice 1, but does not satisfy external tempo or clock sending.
- **Set the saved tempo on every F8.** Rejected: arrival jitter becomes document edits, plan
  churn and unstable phase; one estimated BPM cannot describe historical recording placement.
- **Integrate filtered BPM forever or hard-seek on every tick.** Rejected: the first drifts away
  from count; the second causes discontinuities, repeated notes and unsafe take boundaries.
- **Use callback count, UI elapsed time or input FIFO backlog as time.** Rejected by the clock,
  recording and live-input alignment contracts. Nominally equal sample rates are not a shared clock.
- **Stop or restore session tempo when ticks disappear.** Rejected for this scope: a cable or
  clock dropout must not abruptly change a recording's tempo or finalize it without Stop.
- **Link now.** Out of scope: network peers, shared phase and source arbitration need
  their own decision, and Link does not supply these MIDI-only devices' wire transport/SPP.
- **MTC or MMC now.** MTC remains out of scope: it conveys absolute time rather than 24-ppqn
  tempo. MMC was excluded as a different transport protocol unnecessary for the original
  Clock/Start/Stop rig. The 2026-11-04 decision brings MMC transport buttons into slice 0 so a
  standard controller works in an unmapped session without enabling a checkbox; other
  machine-control commands remain outside this amendment.
- **A plug-in sync bridge.** Rejected: it cannot own global stopped transport, source selection,
  record tickets, device-clock history and per-port lifetime reliably; bypass/unload would change
  synchronization. The engine already owns the necessary boundaries.

## Judging round 1: responses

- C1 accepted: compensation changes and nonmonotonic/too-close map deadlines now fault per-port sync, cancel old-generation pending events without the note clamp, preserve already-sent counts, expose losses, and require ordered resync; the 52800-to-49000-frame regression specifies outcomes for pending and already-sent ticks.
- C2 accepted: retained the estimator and exact alternating-jitter/2 ms fixture, specified a 0.5 BPM transient envelope at ticks 120..144 and recovery at 145, kept the 0.2 BPM steady-state/ramp bound, and required independent source-phase and controller-error checks within 96 samples without a transient exception.
- M1 accepted: SPP deduplication is scoped to the current position/epoch or equivalent pending operation; returning to an earlier SPP target locates again, and count uncertainty always permits an explicit same-position phase reset.
- M2 accepted: tempo-map suppression, restoration and offline-render restrictions explicitly name Transport and Clock mode in this ADR and the clocks knowledge page; Transport-only mode retains the saved map.

## Amendment 2026-11-03: idle clock while stopped

Approved 2026-11-03. Replace the stopped-clock deferral in section 5 with per-output **Idle
clock**, on by default when Clock is on. The requested Live-style behavior is continuous tempo
for a hardware display or arpeggiator even when transit is stopped. Song and Pattern receivers
get the same idle F8 stream; it conveys neither song position nor a transport command.

Section 5 now specifies the active-tempo source, off-callback generation, exact fractional D
grid with an open stream and H grid without one, and phase-preserving device open/close handover.
Tempo changes latch at the next tick. Stop sends FC and releases external destinations while
idle ticks continue; Clock off or MIDI-port closure cancels them. The existing resync fault
cancels idle ticks too and requires explicit recovery before they resume.

Start resets receiver position on the next Clock. A prepared Start therefore precedes the next
emitted tick on the existing time grid, whose musical position becomes zero regardless of N
prior idle ticks. The preparation lead, ordered locate/resync sequences, already-sent accounting
and exclusion from the note-deadline clamp remain in force. A required preparation gap suppresses
grid slots without moving the grid. The gate now covers idle trains, next-tick tempo edits,
Start after N idle ticks and both device handovers in injected samples or scheduler ns, plus
stopped jitter diagnostics with the same 0.5 ms hardware target expressed in the active domain.
Section 6 and the clocks knowledge page carry the preference, lifetime and clock-domain rules.
Earlier judging responses remain intact; this amendment changes no follower or recording gate.

## Amendment 2026-11-04: transport buttons from MIDI devices

Maintainer decision (#320): a keyboard controller speaking MMC or real-time transport works in a session with no mappings, with no checkbox to enable. Every connected input starts with **Transport buttons** on; section 6 specifies the per-machine key and off switch. The per-device off switch, feedback guard and device-named status line make this default controllable and visible.

### Button dispatch and state table

Decode on the UI/control thread and invoke the existing commands in
`crates/engine/src/cmd/transport.rs`. Reuse section 2's slice-1 duplicate, pending-start,
SPP and take-finalization rules, with **cursor start** when no sync-follow mode is selected
(including slice 0, before the clock-follow choice exists). Selected-source FA/FB/FC/SPP instead
use section 2's selected-source admission (FA uses its Start target, amended 2026-12-05), never both paths. MMC and learned
buttons are local requests on every port. A pending Play, count-in or recording
start counts as running for duplicate Play/Continue and as stoppable for Stop/Pause.

In Internal and Transport-only modes, MMC Play and Deferred Play use the same admitted local
action boundary and do not wait for F8. In Transport and Clock mode, standalone MMC Play/Deferred
Play and learned Play are local requests and wait for the selected source under section 2,
whether received from that source's port or another port. An accompanying equivalent
selected-source FA follows section 2 exactly once, including its first-following-F8 rule.

| Input / target | Stopped, no pending start | Running or pending |
|---|---|---|
| FA Start; MMC 02 Play / 03 Deferred Play; learned Play | `transport.play` from the edit cursor, subject to the mode and selected-source rules above. | Ignore; never toggle or cancel a count-in. |
| FB Continue | `transport.play` with `from` equal to the retained transport position (including SPP), not the cursor. | Ignore. |
| FC Stop; MMC 01 Stop; learned Stop | Ignore; never invoke the host's second-Stop Return to Zero behavior. | `transport.stop`: cancel pending start/count-in, finalize the take, retain position for Continue. |
| MMC 04 Fast Forward / 05 Rewind | `transport.fast_forward` / `transport.rewind`, `seconds: 1`. | Same one-second locate; use section 2's take-safe locate sequence if recording. No held-repeat timer. |
| MMC 06 Record Strobe | `transport.record`, through the UI Record path. | Record if playing without recording; ignore if Record is already engaged/pending. |
| MMC 07 Record Exit | Ignore. | If recording or Record pending, `transport.record` to end/cancel it through the existing Record-button stop/finalization path; otherwise ignore. This scope stops playback too, not punch-out-and-keep-playing. *Superseded 2026-12-11 by ADR 0069 section 1.4: Exit follows the Record button, so a latched pass punches out and playback continues; Exit is ignored while the take finishes (RecordEnding).* |
| MMC 09 Pause; learned Pause | Ignore. | `transport.pause`, cancel/finalize and retain position; never toggle. |
| MMC 44 Locate; F2 SPP | `transport.locate` at the decoded position; remain stopped. | Locate without adding a Play; retain running state, finalize/resume passes by section 2 when recording. |
| Learned Record | `transport.record`. | `transport.record`, same toggle/end behavior as the UI Record button. |
| Learned Cycle | UI Cycle's `options.loop_playback` with `value: !session.edit.loop_playback` (creates a region if empty). | Same; preserve the current take's cycle until finalization. |
| Learned Return to Zero | `transport.rtz`. | Same locate through section 2's take-safe path. |
| F8 Clock | Ignore for buttons; never change tempo. | Same. Only slice 3's explicitly selected clock follower may consume it for tempo. |

Slice 0 adapted the host (landed; references updated 2026-12-05): `transport.play {from}` queues
one PlayExact (`crates/engine/src/cmd/transport.rs`), an exact-position start that the Player
Port submits with the cycle range retained, without substituting its start or subtracting
pre-roll (`crates/ui-studio/src/host/player_port.rs`); `play_from_cursor` keeps the cursor-start
substitution for the interface's Play. The retained position (`State::retained` in
`crates/ui-studio/src/midi_transport.rs`) is written as ADR 0062 section 9 states (Park
completion, PlayExact, Locate) and never by cursor restoration or stopped UI readback; Continue
reads it. After ADR 0062 S2g it has one host owner and Continue reads it there. Record still uses
the UI Record path below.
Within a dispatch update logical pending state immediately, so two queued Play/Record messages
cannot both see an old stopped state. SPP uses section 2's `240*(low + 128*high)` model ticks
and the active map, including its duplicate/reset rules. It never implicitly starts playback.

**MMC bytes:** accept `F0 7F id 06 command F7` for the simple commands above, only for id 7F
(all) or `midi_transport[device_name].mmc_device_id`. Ignore other ids and unsupported commands.
Locate's `44 06 01 hh mm ss ff` time fields are followed by the required subframe byte `sf`
and F7: `F0 7F id 06 44 06 01 hh mm ss ff sf F7`. The count 06 includes 01 and five time bytes;
do not accept the shorthand without `sf` as a complete message. Ignore valid subframes
(0..99) in this slice. Require complete lengths/EOX and seven-bit data, hours `(hh & 1F)`
0..23, minutes/seconds 0..59 and a valid frame label; reject truncated/overlong/aborted SysEx.
Strip interleaved real-time bytes before this validation and dispatch them independently.

`Session::frame_rate` and `timecode_start` already exist (`crates/model/src/session.rs`);
new sessions use `FrameRate::Fps30`. Interpret the label with the **session's frame rate**,
including its rational rate and drop-frame label rules, then compute
`at = max(0, Timecode::to_samples(frame_rate, sample_rate) - timecode_start)` using
`crates/time/src/timecode.rs`. The high rate bits of hh do not change the session rate;
mask them off for hours. Reject nonexistent drop-frame labels before conversion. If a future
session source supplies no rate, assume **30 fps non-drop**; a separate fallback-rate preference
is later work. Locate does not follow MTC or change tempo.

**Record and feedback text:** MMC Strobe and learned Record use the UI's arming, count-in,
pre-roll, measurement interlock and error handling; never arm a track implicitly. Section 2's
external-start count-in bypass applies only to the selected sync source. `record_hint`
in `crates/ui-studio/src/lib.rs` carries device text (slice 0 made it a `String`): failed
unarmed Record shows **Record from <device>: no armed track**, in both hint and status. Keep
the hint's current lifetime and clear-on-arm behavior, with injected stamps/readout in tests.
For an honored action set **Transport from <device>: <action>**, using the table's action name
(Play for Deferred Play, Locate for SPP), once per action, at most one status line per second
per device. Emit the first eligible line, suppress further lines until the event's arrival
stamp is at least 1,000,000,000 ns after the last emitted line; never delay or throttle actions.
The Record refusal replaces its success text and uses the same line limit; its hint still
appears. Ignored bytes and no-op duplicates produce no success text.
Controller-facing help says **MMC Record Exit ends recording and stops playback; it does not
punch out and continue playing.** This exposes the table's Record-button compatibility choice.
*Superseded 2026-12-11 by ADR 0069 section 1.4: the help says Exit punches out and playback
continues, as the Record button does.*

**Conflicts:** section 5's same-device send guard applies before dispatch. Coalesce an MMC
Play/Deferred Play plus FA (or MMC Stop plus FC) from the same device in one control dispatch
to one action/status, in either order. Normalize them to Play/Stop before state checks. Collapse
only equivalent adjacent actions in that device's ordered stream (F8 is immaterial); never
collapse across an intervening Stop, Start or locate. Other commands keep arrival order.
Selected sync-source semantics win over an accompanying equivalent MMC button. This must
not turn Stop-Start-Stop into one Stop or duplicate a recording ticket.

### Learn and delivery

Slice 0 extended `Control` in `crates/model/src/midi_map.rs` (`Control::Transport`) with global transport targets **Play, Stop,
Record, Cycle, Return to Zero, Pause**, with target text `transport:play`, `transport:stop`,
`transport:record`, `transport:cycle`, `transport:rtz`, `transport:pause`. These have no strip
or track dependency and work in an empty session. The learn/candidate/press flow in
`crates/ui-studio/src/midi_learn.rs` offers them; selecting one always offers machine scope. Store source
kind, channel, note/CC number and target under `ui.json`'s
`midi_transport[device_name].mappings`, keyed by the source's exact device name. Transport mappings belong to the machine because they configure the attached controller’s global buttons independently of the session being opened.

Today ordinary session targets live in `Session::midi_mappings: MappingSet`, machine strip
targets in `UiState.midi_profile`, and rack macro sources in `Macro::midi`, merged by
`MappingSet::with_racks`. None is repurposed for transport. Refuse a transport target in
session-scope `midi.learn` or `midi.map`, before mutation, with **Transport mappings are
per-machine; choose Controller scope**. Enforce this at session-store validation/load/save too:
an invalid imported transport row is ignored with that warning, never retained in the session's
MappingSet or silently migrated into machine preferences. Saving/loading a session never
changes transport mappings. No required session field or format bump.

Buttons fire once on a note-on with velocity > 0 or a CC transition from below 64 to >= 64.
Note-off/velocity-zero and CC < 64 only release the latch; repeated high values/held notes do
nothing. Track the latch per device generation, channel and source; reset on disconnect,
remap or disable, without firing. Takeover scaling and toggle/follow modes do not apply.
Consume mapped presses and their releases (no instrument note or recording); an active
machine transport mapping takes priority over an overlapping session/strip/rack mapping,
which remains stored but is shown overridden. Learning captures without firing. Standard
MMC/real-time messages remain independent of Learn and are never learn candidates.

`ring.rs::real_time` offers FA/FB/FC/F8 to the input ring. Slice 0 added (landed; references
updated 2026-12-05) bounded complete MMC envelopes independent of Monitor, tagged with port
generation, arrival stamp and ordering sequence shared with real-time input
(`TransportEnvelope`, `crates/midi-io/src/transport.rs`), framed in `midi-io/src/ring.rs`
without allocation; truncated prefixes can never execute. The diagnostic
`set_sysex_capture`/`pop_sysex` prefix for Monitor stays separate. The ingress worker forwards
the envelopes and real-time messages over a dedicated bounded control lane
(`crates/playback/src/player/ingress.rs` and `ingress/transport.rs`); MMC commands, ids, SMPTE
and button actions are decoded on UI/control beside the existing MIDI Learn drain
(`crates/ui-studio/src/midi_transport.rs`), which runs engine commands there. Open eligible ports independently of note routes, with Monitor/Learn closed.
Use section 6's sticky Stop, cancellation cutoffs and overflow finalization for this lane too,
from slice 0. Monitor must not consume transport's copy. No decoding, allocation, locking or
MIDI sends on the audio callback. Slice 0's gate is above; slices 1 to 4 follow the
Implementation section as amended on 2026-12-05.

## Judging round 5: responses

| Finding | Accepted or refuted with evidence | What changed |
|---|---|---|
| C1: Deferred Play contradicts clock-follow waiting | Accepted. Section 2 requires local Play to wait for the selected source; the table's unqualified "no F8 wait" contradicted it. | Qualified MMC 02/03 by mode in section 2 and the amendment; standalone MMC on either port and learned Play wait in Transport and Clock, while paired selected-source FA retains section 2's first-following-F8 rule. Gate covers standalone commands on both ports, F8 without a source start, source Start/Continue then F8, one admitted start, and paired messages in both orders. |
| M1: Command forwarding does not preserve the requested position | Accepted. `cmd/transport.rs` queues Locate then Play; `ui-studio/src/host/transport.rs::play_from_cursor` substitutes cycle start/pre-roll and `complete_stop` restores the cursor. | Named the host touch point, exact-position start path and independent retained-position state; added cycle/pre-roll and differing-cursor fixtures. Record keeps its existing UI path. |
| M2: Record Exit limitation needs controller-facing help | Accepted. The table deliberately routes 07 through the existing Record toggle, whose host handler stops playback and finalizes recording. | Required help to state that Record Exit stops playback rather than punching out and continuing; added its text to the deterministic gate. *Superseded 2026-12-11 by ADR 0069 section 1.4 (Exit punches out and playback continues; ignored in RecordEnding).* |

## Amendment 2026-12-05: the final transport lifecycle and the pre-count zone

Accepted by delegation 2026-12-05 after three judging rounds, before slice 1 starts. Slice 0 landed; slices 1 to 4
have not started. Two records accepted after this one change what slice 1 lands on:
[ADR 0062](0062-session-host.md) (the typed transport lifecycle, with
[its tables](0062/tables.md)) and [ADR 0052](0052-pre-count-zone.md) (the pre-count zone).
ADR 0062 section 14 leaves this record's states and sync rules to an amendment of this record;
this is that amendment. It assumes ADR 0062's last two slices, S2f (status arbitration) and S2g
(speed, positions and readouts), land as that record states them; every rule that depends on
them says "after ADR 0062 S2f" or "after ADR 0062 S2g" and does not describe unlanded code as
present. The clock domains, estimator, lock, freewheel, runtime map, wire ordering, idle clock
and every existing numerical, take-placement, callback and hardware gate stand unchanged. This
amendment claims no implemented behavior and no gate pass.

Each change is made in place and marked **Amended 2026-12-05**:

1. **Section 1, admission of sync settings.** Added after the settings restriction: source, mode
   and offset changes need `exclusive_ok`, not a false playing readout, and a refused change
   leaves the preference transaction unchanged; Transport and Clock is unavailable through the
   UI, command API and restored preferences until slice 3; the source, reset, Player
   runtime/action, transport epoch and output sync identities stay distinct; session
   replacement cancels sync-owned work before a receipt can release it.
2. **Section 2, one admission path.** Replaced "this section's slice-1 state machine" with
   admission through ADR 0062's single host admission boundary with source-aware events,
   duplicate filtering before command selection, and tracked Player submissions. The slice-1 selected-source matrix states Start, Continue, Stop and SPP in every lifecycle phase, with Rendering refusals, faulted-start refusals and Reset's cells taking precedence over duplicate filtering.
3. **Section 2, selected-source Stop while a Stop is pending.** Added: its cutoff and
   supersession apply during StopPending; in Park it drops the held start and keeps the
   destination, never returning to zero; in Resume it cancels the restart and enters Park with
   `end=AtCursor`; in Reset it remains Reset and re-sends Stop as ADR 0062 table A C5/STz
   does; a required Stop is executed exactly once for the admitted event.
4. **Section 2, pending-locate equivalence.** Targets, operation order and identities are kept explicitly, not inferred from retained position. An equivalent SPP is suppressed only when the matching operation remains the effective latest position intention and no later admitted operation can move the transport elsewhere before that intention is realized; pending Locate A, Locate B, SPP A therefore admits the final A. Slice 1 verifies ADR 0062 section 14's target requirement after S2g and completes any missing tracking. The SPP effects inherited from ADR 0062's Locate row are stated beside this rule; Reset's NoEffect and Rendering's refusal take precedence over count-uncertainty handling.
5. **Section 2, the sync waits.** Added after the Recording paragraph: "Waiting for external
   start" and the first-following-F8 wait are new lifecycle states, distinct from the device-clock
   WaitingForClock, whose matrix cells are defined before Transport and Clock is enabled; ticket
   and take-safe locate ownership.
6. **Section 2, Start and Continue before bar 1 (decided by delegation).** The Start row's
   "locate to the enabled, nonempty cycle start, otherwise zero" is replaced: the effective
   cycle is computed with `wanted_loop()` and retained unchanged; Start begins at its start when
   that start is at or after bar 1, otherwise at bar 1 (a straddling cycle's wraps return to its
   negative start; a cycle wholly before bar 1 is played through). Continue may resume a
   retained position before bar 1 and loop there; SPP stays an absolute address from bar 1. This
   resolves the conflict with ADR 0052 section 5 ("A followed Start or Song Position locates at
   or after bar 1, unchanged").
7. **Section 5, outputs before bar 1 (decided by delegation).** With Song Position enabled, the receiver stays stopped in the zone and automatically attempts ordered recovery on a prepared representable sixteenth after re-entry. Pattern mode may start a receiver in the zone without claiming its song position. This amendment resolves ADR 0052 section 5’s output deferral and its hardware-output reopen condition for these two cases only; signed session positions and bar 1’s origin remain unchanged.
8. **Section 4, the rate converter.** Added: the amended ADR 0017 and ADR 0052 converter contracts
   (reach, run-on at count-in completion, the nearest-output-frame latch) hold for sync; the count-in
   ends through the ticket stage.
9. **Section 2, speed.** Added after the half-speed rule: clock-follow mode is entered only through
   `exclusive_ok` at Normal speed; refusals change nothing; outgoing clock follows the applied
   speed; ADR 0062's Normal-speed invariant after S2g.
10. **Section 4, the real-time render (decided by delegation).** The sentence "ADR 0027 real-time
    bounce also requires internal mode in this scope, so an external Stop/SPP cannot invalidate
    its fixed-range capture" is replaced: render admission needs Internal mode and `exclusive_ok`;
    incoming transport is refused during Rendering; "local Stop always works" is scoped; an
    Internal real-time render may send enabled transport and clock from its applied spans.
11. **Section 5, four separate facts.** Added after the button guard: admission, submission,
    application and send are separate facts with separate owners; slice 1's applied-output
    evidence (events, progression, stopped-position publication, bounded loss handling) is
    specified; effective Transport outputs are supplied to the existing Player button guard
    through an acknowledged guard-and-cutoff update, serialized with output enable/disable.
12. **Section 5, which readout the sender uses.** Added after the applied-span paragraph: host
    policy reads S2g's published pair; the sender schedules from applied spans.
13. **Section 6, ingress and status.** Added after the sync lane: slice 0's envelope and cutoff
    infrastructure is reused, F8 has its own lane, cancellation applies in admission step 1; after
    S2f, sync waits use its state producer and notices its message channel.
14. **Implementation.** "Slices 1 to 4 are unchanged" is replaced: the order holds after S2f and
    S2g, slice 1 gains minimal applied transport-event evidence and the lifecycle gate cases, and
    slice 2 extends the evidence to clock spans. The table gains each slice's added cases, and the
    prerequisites are named: the pure-move splits of the near-budget playback modules and the
    #739 fixture for MIDI Continue between a Park Locate and Stop completion. An additional
    paragraph lists the slice-1 closure gates.
15. **Editorial.** The Context, section 6 and the 2026-11-04 amendment describe slice 0 as
    landed, with current locations, in place of their "must add" and "today" instructions
    (`TransportEnvelope` in `crates/midi-io/src/transport.rs`; `UiState.midi_transport` in
    `crates/ui-studio/src/ui_state.rs`; PlayExact and the retained position; `record_hint` as a
    `String`; `Control::Transport`). The K22 and K49 characterizations are corrected: K22 now
    records Measure's output spread and K49 was fixed and deleted (#724), so live-input alignment
    is named by its issue (#88) and K50, and K49 is dropped from the list of relevant limits.
16. **Rationale.** The Context, section 2 (recording), section 3 (freewheel), section 5 (cycle-jump
    ordering) and the 2026-11-04 amendment (default and scope of transport buttons) justify their
    policies by device classes and transit's own compatibility choices, not by another
    application's defaults.

### Decided by delegation, the maintainer may overturn

Decided 2026-12-05 on the maintainer's delegation, each with its alternative:

1. **Followed Start and negative cycles.** Use the nonnegative Start target and unchanged effective-cycle behavior specified in section 2. Continue may resume a retained negative position. Alternative: Start uses the effective cycle start even when negative; that alternative also requires changing ADR 0052 section 5’s followed-Start restriction. Either choice leaves the output representability policy independent.

2. **Song Position output in the zone.** Keep the receiver stopped without sending a fabricated SPP, then automatically attempt section 5’s prepared-sixteenth recovery after re-entry. Pattern mode remains independently available. Alternative: on entering the zone, transmit SPP 0 once while keeping the receiver stopped, explicitly displaying a clamped receiver position; retain the same recovery timing after re-entry. That alternative permits a clamped display and must replace the prohibition on clamped SPP. Neither choice changes the local Start target or cycle.

3. **Output during real-time render.** An Internal-mode real-time render may send configured transport and clock from its applied transport evidence; offline render sends none. Incoming transport remains refused under ADR 0062’s Rendering rules. Alternative: suppress all sync output for the duration of Rendering while retaining those same incoming-command refusals and settlement rules. Making incoming Stop cancel a render is a separate change to ADR 0062, not part of this output alternative.

## Amendment 2026-12-06: slice 1 rulings on silent points

Accepted by delegation 2026-12-06 after two judging rounds; the maintainer may overturn the four listed delegated decisions. Each entry names the question it answers, followed by the added rule.

1. **Fault in a NoEffect cell.** Question: does a faulted lifecycle refuse a selected-source Start or Continue in Reset and in the phases whose ordinary cell is NoEffect?

   After ingress validation and supersession, Rendering refuses with Tn first; otherwise a faulted lifecycle refuses every selected-source Start or Continue with the existing fault text, including messages whose ordinary phase cell is NoEffect and messages received in Reset; only then do the remaining phase cells apply.

2. **Reopen pending.** Question: does a selected-source exact start in Stopped obey the reopen-pending Tr refusal, and is a Park-held request checked again at release?

   A selected-source Start or Continue admitted as an exact start in Stopped obeys the same reopen-pending Tr refusal as C2; a Park-held request is rechecked at release, with Rendering and fault precedence unchanged.

3. **Retained position.** Question: does a followed Start or Continue write the retained position, and when?

   A followed Start or Continue writes retained to its resolved, floored target when admitted as an exact start under C2’s position-effect rules; holding the request does not write retained, and refused or NoEffect requests leave it unchanged.

4. **Stopped source Stop.** Question: what does a selected-source Stop do in Stopped, where no held or deferred work can exist?

   In Stopped, selected-source Stop applies the ingress cutoff and cancellation supersession before resolving to NoEffect; it submits no Player Stop and changes neither cursor nor retained position.

5. **Cutoff generation.** Question: which generation does `IngressCutoff` carry?

   IngressCutoff.generation identifies the input-port opening whose offered sequence it bounds; source-selection generation and session-reset generation are validated separately, and sequence values from different openings are never compared.

6. **Selected-source feedback eligibility.** Question: what can make the selected source itself ineligible under the feedback guard?

   Selecting a sync input suspends effective sync sending to every same-device output, so that output does not in turn suspend the selected input; ingress feedback eligibility is derived from the acknowledged guard configuration and its cutoffs, and any unresolved guard transition fails closed until that configuration is established.

7. **Applied transport epoch.** Question: which transport epoch does a pending Player position operation carry?

   A pending Player position operation carries an unresolved applied epoch until matching application evidence supplies the epoch produced by that operation; a submission-time epoch may be retained separately but must never be labeled or used as its applied epoch, and late evidence must not recreate a retired position intention.

8. **Stored inactive Transport and Clock.** Question: does a restored but unavailable Transport and Clock request count as the selected source in the single-source transaction?

   A restored but unavailable Transport and Clock request occupies the single requested-source slot while contributing no effective source, wait or feedback-send suspension; selecting another port’s available non-Off mode turns that stored request Off in the same transaction, whereas an attempted unavailable activation is refused without changing the transaction.

### Decided by delegation; the maintainer may overturn

- Item 1: the visible fault refusal, rather than silence, of a selected-source Start or Continue in Reset and in the phases whose ordinary cell is NoEffect.
- Item 3: the retained-position writes of a followed Start or Continue.
- Item 6, only its behavior during an unresolved guard transition: failing closed until the acknowledged guard configuration is established.
- Item 8: the preferences policy for a restored but unavailable Transport and Clock request.

## Amendment 2026-12-06: installment 1b rulings on the sync preferences and position records

Installment 1b of slice 1 adds sync-preference persistence, observational pending-position records beside the lifecycle ledger, and source-aware reducer events. Persistence and position bookkeeping are already production-reachable; selected-source admission, effective sync following and sending, and application-evidence integration remain inactive. The following entries clarify the existing contract and record delegated policy choices; the implementation limits and activation prerequisites below are explicit exceptions to claims of completed behavior.

1. **`exclusive_ok`.** Question: which sync preference changes need `exclusive_ok`?

   Every sync preference change, including input mode, input delay, output switches and output delay, requires `exclusive_ok`; refusal leaves the entire transaction unchanged.

2. **Refusal order.** Question: which refusal is reported when an unavailable Transport and Clock activation is attempted while the host is not `exclusive_ok`?

   An attempted Transport and Clock activation is refused with its unavailability text before testing `exclusive_ok`.

3. **Delays.** Question: what happens to a delay outside the finite range, or one that is not finite?

   Input and output delays are clamped to -500 through 500 milliseconds when used or changed; non-finite values are treated as zero, and a change stores the sanitized value.

4. **Ambiguous restored preferences.** Question: what do restored preferences with more than one non-Off input select?

   If restored preferences contain more than one non-Off input entry, no source is effective; an explicit non-Off selection establishes one requested source, including when duplicate entries name that same port.

   Repair of duplicate logical-port entries on an explicit non-Off selection is an activation prerequisite, not behavior implemented by installment 1b. Until that repair lands, such a selection can leave multiple non-Off entries and no requested source.

5. **Default entries.** Question: which port entries do the stored preferences keep?

   Transactions omit port entries whose known sync preferences are all at their defaults; nondefault preferences of disconnected ports remain stored.

6. **Port matching.** Question: when do two port identities name the same port?

   Within a backend, two ports match by nonempty stable ID, or, when both lack an ID, by name and ordinal; an identified port never matches an anonymous port.

7. **The settings file.** Question: how does the settings file carry the sync preferences when none is set, and what does a save do to values it no longer writes?

   An empty known sync configuration introduces no `midi_sync` key; saving a reset removes obsolete known values at every level while preserving unknown future fields and retained port-entry data, and removes the container only when nothing remains.

   Unknown fields retained by a reset must also survive reload and subsequent re-enabling of known sync preferences, including first configuration over an object containing only unknown fields.

   Installment 1b limitation: port entries with omitted identity fields deserialize using defaults, but preservation during edits matches raw entries using all four explicit fields: backend, name, ordinal and id. Editing an affected input or output list can therefore discard unknown fields on an otherwise retained entry whose raw identity omits a field; this preservation gap must be repaired before activation.

   Unreadable-value exception: an unchanged `midi_sync` value that this version cannot decode remains stored. If the merged value would not reload as the configuration being saved, the save replaces the entire `midi_sync` value with the current serialized configuration, or removes it when that configuration is omitted; unknown data inside the replaced value may be lost, while unrelated settings remain preserved.

8. **The pending-position accessor.** Question: what may a consumer conclude from the pending-position accessor?

   The pending-position accessor identifies a candidate only; SPP suppression must additionally exclude superseding operations and pending starts, including work no longer represented by that candidate.

9. **Application evidence.** Question: how is application evidence matched to a submitted position operation?

   Application evidence matches a submitted position operation by Player runtime and action identity, not by equality of requested and applied positions.

### Decided by delegation; the maintainer may overturn

- Item 1: every sync preference change, output switches included, requires `exclusive_ok`.
- Item 2: the unavailability refusal is reported before the `exclusive_ok` refusal.
- Item 3: clamping finite delays and treating non-finite delays as zero.
- Item 4: restored preferences with more than one non-Off input select no source.
- Item 5: transactions omit port entries whose known preferences are all at their defaults.
- Item 6, only the strict rule that an identified port never matches an anonymous one.
- Item 7, only the policy that an empty sync configuration writes no `midi_sync` key.
- Item 7, additionally: when a merged sync value would not reload as the configuration being saved, replacing the entire `midi_sync` value rather than refusing the save or preserving recoverable unknown siblings separately.

## Amendment 2026-12-07: installment 1d, a Stop owed under an unmeasured compensation

Accepted by delegation 2026-12-07 after judging; the maintainer may overturn the three listed delegated decisions. The entry names the question it answers, followed by the added rule.

1. **Unsettled basis.** Question: when is a Stop due that an applied record owes while the compensation A of that record's plan has not been measured?

   Each applied record states whether its compensation was measured under its plan; it was not from a plan's adoption until a block renders under that plan, and before a runtime's first rendered block. No Start, Continue, Song Position or recovery deadline is derived from such a record: that work is held. The record the work is held from is its anchor. A later Basis record preserves the held anchor: while it is unsettled the work stays held from the same anchor, and the first Basis record with a measured compensation schedules the held work from the anchor, with that record's plan and compensation. Keeping the anchor across that settled Basis record requires both the anchor and the Basis record to carry a presentation mapping (host time); when either has none, the sender instead replans from the Basis record itself as a recovery (no longer a fresh start); when the Basis record has no presentation mapping, that recovery schedules nothing until a later record brings one (section 5's rule). Every existing fault precedence still applies first. A later Rate or Loop record replaces the anchor: the held work becomes a recovery from that record (no longer a fresh start), held again while that record is unsettled. A later Start, Locate or Wrap record replaces it with its own start. A Stop or End record (not playing) cancels the held work.

   A Stop such a record owes is the one exception: the Stop becomes due when the sender observes the unsettled record. This may truncate the old lap; no early or late bound relative to the unknown compensated boundary is guaranteed. A Stop already queued at an earlier boundary (a locate's) when the unsettled record arrives stays scheduled at that boundary; it does not become due at once. For unsettled records only, this conservative exception replaces section 5's rule that the Stop is due at the jump boundary, never early enough to truncate the old lap.

2. **Duplicate port entries.** Question: what do sync-setting changes do to a hand-edited file that names one port in several entries, and which entry does the app act on?

   Only an explicit input mode choice (Off included) repairs an input port named by several entries: it keeps the first entry for that port and removes the later ones, whose delays and unknown fields are then gone from the next save; a non-Off choice also turns every other input Off. An input delay edit is not a selection: it writes the delay to every entry naming the port, removes none of them, and adds an Off entry only when none exists, so it never changes which input requests a source (two non-Off entries stay ambiguous). Item 5 of the installment 1b amendment (entries at their defaults are omitted) has one exception: an input entry at its defaults stays while another entry names the same port, so no edit, of that port or another, removes one duplicate and leaves the other paired with its unknown fields. Any change to an output port collapses its entries to the first. The effective outputs are built from the first stored entry of each output port; a later entry naming the same port is never served.

3. **Stopped Song Position and a session reset.** Question: which stopped Song Position may still reach the wire after the host admits a session reset?

   The host stores its new reset generation in the output worker's reset fence in admission step 1, before it applies the reset, and the fence only rises. The sender ignores a stopped publication older than the fence when it takes it, and reads the fence again immediately before sending each queued stopped Song Position, canceling (and counting) one older than the fence. The fence read is the logical cutoff, not proof of what reached the wire: a stopped Song Position whose fence read preceded the host's store may still go out after it (the in-flight exception), because nothing makes the reset wait for the output worker. Such a message starts no receiver, and the next ordered start carries its own position. A retired worker's queued stopped Song Position cannot reach an endpoint whose lease its successor holds.

### Decided by delegation; the maintainer may overturn

- Item 1: an unsettled record's owed Stop is due when the sender observes it, which may truncate the old lap.
- Item 2: a delay edit writes every duplicate entry of the port and repairs nothing; the exception that keeps a defaulted input entry while another entry names its port.
- Item 3: the in-flight exception, rather than making the reset wait for the output worker.

## Amendment 2026-12-07 (2): the sync settings surface, the EXT toggle and activation order

Accepted by delegation 2026-12-07 after four judging rounds; the maintainer may overturn the listed delegated decisions. The text was revised after judging rounds 1 to 3, whose findings and their resolution are listed at the end of this amendment. It settles what slice 1's activation shows and accepts, in which order the two directions activate, and what the transport bar shows, so that no builder invents a label, a refusal or a state. The maintainer decided the transport-bar indicator, the EXT toggle and its click and right-click, the lock glyph, and the release gate (2026-12-07); the settings layout, the activation order and the points the first judging round left to choose were decided by delegation and are listed at the end with the points this amendment could not settle.

### 1. What this amendment replaces

1. Section 2: "Audio/MIDI settings show **Off / Transport / Transport and Clock** per input port, default Off. A selected port is opened even without a note route. The transport bar shows **Internal**, **Transport: <port>**, or **External <bpm> · <port> · <state>**. The state is Waiting, Acquiring, Locked, Freewheel or Missing; position uncertainty is an additional explicit warning." is replaced by: input modes appear in Audio Devices > MIDI only once each mode works (item 2 below); a requested source's port is still opened without a note route; the transport bar shows the **EXT** toggle (item 6) when an input requests a sync source and nothing otherwise; the state words Waiting, Acquiring, Locked, Freewheel and Missing and the position warning move into EXT's hover info pane (items 6 and 7).
2. Section 3: "show **Freewheel: clock lost, last <bpm>**" is replaced by item 7's Freewheel look and pane text.
3. Section 4: "Locked displays **External <bpm>**" is replaced by item 7's read-only tempo field with the lock glyph.
4. Section 5's three output texts are replaced, their rules unchanged (also where the 2026-12-05 amendment uses them): **Position outside MIDI SPP range** by **Device held stopped: this position is before bar 1 or beyond MIDI Song Position's range.**; **Waiting for sixteenth** by **Waiting for the next sixteenth-note position**; **Pattern restart; song position not followed** by **Restarts the device's pattern; does not send song position.**
5. Implementation, slice 1 row: "minimal source indicator" is replaced by the EXT toggle of item 6, in installment 1f.
6. The slice-1 installment plan's single activation commit for both directions (settings rows, `midi.sync` commands, restored preferences and the selected-source input path in one commit) is replaced by item 2's order: output activation (1e), then input following (1f).
7. Section 1, the 2026-12-05 sentence "Before slice 3's matrix amendment and gates are complete, Transport and Clock is unavailable through the UI, command API and restored preferences" stands; "unavailable through the UI" now means hidden (item 2), not shown disabled.
8. **The effective source replaces selection as the routing predicate.** Wherever the retained text routes messages, waits, suspends or refuses by a selected input, it now reads the **effective source** of item 3 (the requested source in the derivation states `pending`, `missing` and `following`):
   - section 1's mode table: "Internal (all sync inputs Off)" reads "Internal (no effective source)"; "External transport only (Transport)" and "External clock (Transport and Clock)" read "the effective source's mode is Transport" and "the effective source's mode is Transport and Clock"; "Only one input is the active sync source" means the effective source;
   - section 2: "Once explicitly selected, a port's enabled FA/FB/FC/SPP goes exactly once through the selected-source admission below" reads "While a port is the effective source, its enabled FA/FB/FC/SPP goes exactly once through the selected-source admission below"; every "selected source", "selected port", "chosen input" and "clock-follow mode" in sections 2 to 6 and in the 2026-11-04, 2026-12-05 and 2026-12-06 amendments means the effective source, or the effective source whose mode is Transport and Clock;
   - the 2026-11-04 amendment: "**cursor start** when no sync-follow mode is selected" reads "when the port is not the effective source", and "Selected-source FA/FB/FC/SPP" means the effective source's;
   - section 4: the real-time render's "requires Internal sync mode" and the offline render's "refuse it while Transport and Clock mode is active" test the effective source (items 6 and 7), never the stored flag;
   - section 5: "the same physical device as the active sync input" means the effective source.

   The requested-source slot (the one input whose stored mode is not Off, 2026-12-06 ruling 8) is unchanged and routes nothing by itself. The "source, mode and sync-offset changes" that need `exclusive_ok` (sections 1 and 6) include every change of `following` (item 3).

Everything else stands, including the 2026-12-06 rulings, the installment 1b rulings and the first 2026-12-07 amendment.

### 2. Activation order and what each installment shows

| Installment | Activates | Visible to the user | Still hidden or refused |
|---|---|---|---|
| 1d (the forced-Off base) | Nothing: both effective accessors answer Off whatever is stored. | Nothing new. | Every sync control and command. |
| 1e, output activation (one activation commit) | `effective_output` answers each served output's stored Transport and Song Position (Clock and Idle clock forced off; rule 6 for serving). The acknowledged guard-and-cutoff update supplies effective Transport outputs to the Player button guard before the first send. | Audio Devices > MIDI: the **Send sync to MIDI devices** group with per-port **Transport**, **Song Position on locate** and **Delay**; output captions, the fault card with **Resync**; the input rows' existing **Transport buttons suspended: sending transport to this device** caption. Commands `midi.sync`, `midi.sync_output`, `midi.sync_resync`, and `midi.sync_input` with `mode: "off"` only. | Follow rows, the sync source line, EXT, Clock, Idle clock, input delay. `midi.sync_input` refuses every mode but Off and every `delay_ms`; `midi.sync_follow` is refused. `effective_source` stays None. |
| 1f, input following (one activation commit) | `effective_source` answers item 3's derivation. Effective-source FA/FB/FC/F2 take the admission path of section 2; Park held start; intention-based duplicate filtering replaces `midi_locate_pending`; feedback suspension of the source's outputs. | The **Follow** row (Off / Transport) per input port, the **Sync source:** line, the one-source warning card, the input captions, the EXT toggle and its hover pane, `midi.sync_input` with Transport, `midi.sync_follow`. | The Transport and Clock segment, input delay, Clock, Idle clock, the lock glyph and every lock state. |
| Slice 2 | Effective Clock and Idle clock. | **Clock** and **Idle clock** switches; the Clock-only fault line. | Transport and Clock, input delay. |
| Slice 3 | Transport and Clock (after its matrix amendment). | The **Transport and Clock** segment, the input **Delay** field, item 7's lock states and tempo field. | Nothing of slices 1 to 3. |
| Slice 4 | Diagnostics. | The loopback page and counts (section 5, Hardware diagnostics). | Nothing. |

Rules:

1. An activation commit lands only with its own surface: the accessor, the rows, the commands, the help entries and the `docs/control-protocol.md` rows of that installment are in the same commit, so no build has a control without behavior or behavior without a control. Preparatory commits stay neutral as the 1d rule states.
2. A control for behavior that is not built is hidden, not drawn disabled; its command refuses with the item 4 text; its restored value stays stored and contributes nothing. One exception: `midi.sync_input` with `mode: "off"` is accepted in every installment, because clearing a stored request is never unavailable.
3. 1e lands before 1f. Reasons: the output sender, its evidence and its guard API are built and gated (installments 1c and 1d), while the selected-source input path is not wired; output activation can be checked on hardware on its own; and the transport sender needs no input preference. The cost is one more intermediate state, which rule 2 keeps honest: in 1e no input mode, following value or EXT can act or be seen.
4. **v0.8.0 requires slices 1 to 4.** 1f lands before slices 2 to 4, and the release is not complete until all four have landed (the maintainer's release gate, 2026-12-07: transit must follow an external device's tempo, which is slice 3; slices 2 and 4 belong to the same release). Slice 3 needs 1f's admission path.
5. Clock output is not advertised by the transport sender: in 1e and 1f no row, caption, help text or document says that transit sends clock. A command reply reports stored Clock and Idle clock values beside their effective values, which are false; that is introspection, not advertising.
6. **Sending capacity, slots and open ports.** One output worker hosts at most 16 sync ports (`SYNC_PORTS`).
   - A **configured sending output** is an output port (its first stored entry) whose stored Transport is on (from slice 2: Transport or Clock), connected or not. The limit is on configured sending outputs, not on ports sending at a moment: at most 16 outputs are configured sending, and a transaction that would configure a 17th is refused (item 4). A restored file with more than 16 configured sending outputs keeps the first 16 in stored order within the limit, connected or not (so a 17th can stay excluded while fewer than 16 send); the others keep their stored switches, are **beyond the limit**, and their effective switches are off.
   - A port is **connected** (present) when the current backend enumerates it. It is **served** (given to the output worker's configuration) when it is configured sending, within the limit, connected, and (from 1f) not suspended by the effective source. A port that is not connected is never served.
   - A served port is **hosted** once it holds one of the sender's 16 slots. A port that stops being served keeps its slot while it owes a Stop (it drains: the sender keeps it in the guard request until that Stop was sent or its send failed) and frees the slot then; a port that owes nothing frees it at once. A served port that finds no free slot (a removed port's owed Stop still holds one) waits and is hosted when a slot frees: whenever one frees (a draining port's Stop sent or its send failed alike), the waiting ports still served are taken in stored order, with no other priority; meanwhile its row reads **Not sending: waiting for MIDI output.** (item 5). 1e changes the code for this: today `Sender::add_port` slots are never reused, and `sync_outputs` in `crates/playback/src/player/midi_out/sync_host.rs` silently skips a port whose `add_port` fails; 1e frees slots as above, keeps a port without a slot waiting instead of skipping it, and retries it whenever a slot frees.
   - A hosted port is **open** when the worker holds an open handle for it, and **lease-ready** when it also holds the lease of the endpoint that handle resolved to (`sync_claim`). A hosted port whose open failed (the backend enumerates it but `open_output` refused it, `crates/playback/src/player/midi_out/worker.rs`) stays in the worker's configuration, so the worker retries it as it retries any used port without a handle (on every port poll, which includes its reconnection and the next configuration change), and its row reads **Not sending: could not open this port.** It is outside the guard set until an open succeeds: 1e makes `Sender::guard_request` and the acknowledgment wait in `sync_claim` (today: apply the guard outcome only once every port with Transport on holds a lease) count only hosted ports that are open, and makes an acknowledgment activate only the ports of the guard set it acknowledged (today `Sender::guard_settled` activates every port with Transport on), so one present port that fails to open cannot hold back the acknowledgment of the healthy ones and is never activated without its guard. When its open succeeds the port joins the guard set: a new guard revision, pending until acknowledged like any other change. An open port whose lease another worker still holds (a retiring worker draining its Stop) is waited for, as today.
   - **Fault history lives outside the slots.** For every port it has hosted, the worker keeps a record, keyed by the port's identity and not by its slot, of the port's fault count, whether its latest fault is unresolved, and its last Resync result (item 4). A port's fault count only rises within a worker instance, so a fault identity is never repeated, whatever slots the port held. A port hosted again in a new slot resumes its record: with an unresolved fault it is hosted faulted (owing a Stop unless the last message it sent was a Stop, as any faulted port), so re-enabling a port shows its unresolved fault again (item 5); freeing a slot never clears a fault.

### 3. The chosen source and following

The single requested-source slot of section 1 (the one input whose stored mode is not Off, `requested_source`) is unchanged. A new machine preference says whether transit follows it.

1. **Storage.** `midi_sync.following` in `ui.json` beside `inputs` and `outputs`: absent when following is off; otherwise the input mode that following was switched on for, in the stored spelling of input modes (`"transport"`, from slice 3 also `"transport_and_clock"`). Any other value reads as off. **Stored following is on** when the value equals the requested source's stored mode; a value naming another mode reads as off. **Preservation:** the value is kept exactly as read, whatever it is (a mode this build offers or not, a spelling this build does not know, or any other JSON value); reading it never fails the `midi_sync` value (so installment 1b ruling 7's unreadable-value exception never replaces the container because of it), and every save writes it back unchanged unless a transaction of rules 3 or 4 changed following, which writes the new value or removes the key. A build that predates the key keeps it as an unknown field (installment 1b ruling 7). So a stored value survives a downgrade, any unrelated save in the older build, and the upgrade back. The installment 1b rules for known fields apply: saving off removes the key and keeps unknown siblings. No session field, no format change, no migration: an older `ui.json` loads with following off. (The mode is stored, not a boolean, so that rule 9's upgrade policy can tell a request made where its mode worked from one that was not.)

2. **The state derivation.** One function of the stored preferences and the runtime gives the source state and the routes; the rows, EXT, the hover pane, the command replies and the runtime all read it and nothing else. Its inputs: the requested-source slot (none, ambiguous: more than one stored input entry not Off, or one port), the requested mode's availability in this build (Transport from 1f; Transport and Clock from slice 3), stored following (rule 1), whether the port is connected (a port of another backend than the current one is not connected), and the guard configurations below. The seven source states are static: the first row that applies is the state, and a transition in progress does not change it (it shows in the routes):

   | Order | State | When | Effective source |
   |---|---|---|---|
   | 1 | `none` | No stored input entry is not Off. | None |
   | 2 | `ambiguous` | More than one stored input entry is not Off (other ports, or duplicate entries of one port). | None |
   | 3 | `unavailable` | One request, its mode not available in this build (every mode in 1e). | None |
   | 4 | `off` | Stored following is off. | None |
   | 5 | `missing` | The port is not connected. | The requested source |
   | 6 | `pending` | The guard configuration in force (below) does not yet follow this port: it does not have this port as its source with the current source generation, or it still holds an output of this port's device (one draining its owed Stop). | The requested source |
   | 7 | `following` | Otherwise. | The requested source |

   With no effective source every input is Off for the runtime: each port's transport messages take the transport-button path (section 2, "Off means no sync source, not disabled buttons"), and the requested source contributes no wait or feedback-send suspension (ruling 8). The effective source exists in `missing`, `pending` and `following`: it suspends sending to its same-device outputs (12-06 ruling 6) and makes the real-time render and (Transport and Clock) the offline export refuse. `pending` is only ever the state of a connected source becoming effective; a change that ends in `none`, `ambiguous`, `unavailable`, `off` or `missing` takes that state at once.

   **Guard configurations.** A guard configuration is the effective source (port and source generation, or none) and the **guard set**: the hosted output ports in the sender's guard request, those with Transport on that are open (rule 6 of item 2) and those draining an owed Stop. Within one configuration C, an input port's route is: `follow` when it is C's source and C's guard set holds no output of its device (`same_midi_device`); `blocked` when it is C's source and C's guard set holds such an output (it cannot be both followed and suspended; fail closed, 12-06 ruling 6); `suspended` when it is not C's source and C's guard set holds an output of its device; otherwise `buttons`.

   **Guard revisions.** Every change of the requested guard configuration is a new **guard revision**: a change of the effective source (each rule 6 step) and each new guard request of the current output worker, when control reads it, each take the next revision, even when the resulting configuration equals an earlier one. Revisions never repeat while the Player lives, across output worker replacements, so a later revision is never taken for an earlier one. The **requested** configuration is the configuration of the latest revision: the effective source the preferences and the runtime give now, with the guard set the current output worker last requested. The configuration **in force** is the configuration of the last revision whose acknowledgment (the acknowledged guard-and-cutoff update performed for it, 12-06 ruling 6) arrived while it was the latest revision; before any such acknowledgment it is the **empty configuration** (no effective source, an empty guard set: the button guard as a Player starts, suppressing nothing), so a new Player starts from it. An acknowledgment for a superseded revision settles nothing: the configuration in force, the states, the routes and the affected ports stay as they were. A transition is **unresolved** from a new revision until the acknowledgment of the latest revision arrives, whatever the configurations contain: a requested configuration whose contents equal the one in force (following switched on and off again, or an output switched on and off again, before the first acknowledgment) is still unresolved.

   Counters in the code: on the output side, the sender's guard request revision (`Sender::guard_revision` in `crates/playback/src/player/midi_out/sync.rs`, scoped by worker instance in `Native::settle_sync_guard`) already rises on every change of the guard set, and `Sender::guard_settled` already ignores an outcome for any revision but its current one. It is kept as the numbering of the guard set's requests, and in 1e, where the effective source never changes, the pair (worker instance, that revision) is the guard revision, compared in full. `Buttons::guard_revision` (`native/transport.rs`) counts acknowledged updates, not requests, and does not fit. 1f adds the control-side rising sequence that numbers both kinds of change, and each guard-and-cutoff update carries the revision it was performed for, so its outcome is matched to that revision only. What 1e changes for this: control discards an affected port's messages from a new revision until the latest revision's acknowledgment, and takes that acknowledgment's cutoff for the affected ports even when the latest request's outputs equal the ones the guard holds (today `Native::settle_sync_guard` acknowledges such a request without a new cutoff).

   **Affected ports.** While a transition is unresolved, an input port is **affected** when its route is not the same in the configuration in force and in the configurations of every revision after it (each superseded, unacknowledged revision and the latest), or when it is the source in two of those configurations with different source generations. A port that any unacknowledged revision moved therefore stays affected even when the latest revision moves it back. Control can keep the affected set by adding, at each new revision, the ports whose route or source generation differs from the previous revision's configuration, and clearing it at the acknowledgment of the latest revision.

   **Message routes.** The derivation gives each input port's route, first applicable:

   | Order | Route | When | Its messages |
   |---|---|---|---|
   | 1 | `disconnected` | The port is not connected. | None arrive. The value is not operational and predicts nothing: a return is a new opening (rule 8). |
   | 2 | `ignored` | That device's Transport buttons switch is off (section 2: the switch gates both paths). | Discarded. |
   | 3 | `blocked` | A transition is unresolved and the port is affected (above). | Discarded on both paths (fail closed) until the acknowledgment of the latest revision; the ingress cutoff that comes with that acknowledgment discards every message the port offered before it. |
   | 4 | `blocked`, `follow`, `suspended` or `buttons` | Otherwise: its route in the configuration in force. | As the route says. |

   The table is the only route derivation; the examples below are read from it and add nothing. Each assumes the device's Transport buttons switch on, the port connected, and no other output of the device in the guard sets.
   - An output switched on: before the worker requests a guard set holding it (it requests it once the port is open; nothing is sent to the output before), its device's inputs keep their route; from that request (a new revision that moves them) they are `blocked` until that revision's acknowledgment, then `suspended`.
   - An output switched off while it owes a Stop: it stays in the guard set of the requested configuration and of the configuration in force while it drains, so its device's inputs stay `suspended`; once the Stop was sent or its send failed, the worker requests the guard set without it (a new revision), and the inputs are `blocked` until that revision's acknowledgment, then `buttons`. A failed Stop takes the same route (the port faulted, its slot freed).
   - A source that stops being effective (following switched off, its request cleared or moved): the former source's port is `blocked` until the latest revision is acknowledged, then takes its route in it; also when following was switched on and off again, or off and on again, before the first acknowledgment.

   Which routes each state's source can have: `missing`, `disconnected`; `pending`, `ignored` or `blocked`; `following`, `ignored` or `follow` (an output of the effective source's device is never served, item 2 rule 6, so no revision while `following` moves the source's route).

3. **Explicit following changes.** Only `midi.sync_follow` and the EXT click change stored following on their own: on writes the requested source's mode, off removes the key. Each is one transaction with item 4's refusal order. A value equal to the stored one is still a transaction (refused while not `exclusive_ok`) and, when admitted, changes nothing and starts no generation.

4. **Following changes with an explicit input mode choice.** A transaction containing an explicit input mode choice (`midi.sync_input` with `mode`, Off included) compares the requested-source slot before and after:
   - after it, no request (`none`): following is removed;
   - after it, one request whose port or mode differs from before (including from `none` or `ambiguous`): following is set to that mode when the transaction's explicit choice names that port and that mode, and removed otherwise (choosing Off for one of two requesting inputs leaves the other requesting with following off);
   - after it, the same single request as before: following is unchanged (re-choosing the displayed mode keeps it on or off);
   - after it, still `ambiguous`: following is unchanged (and stays inert).
5. **What never changes following.** Output changes, input delay edits (installment 1b: a delay edit is not a selection), restore, reconnection, a session replacement and a change of build. An output or input delay edit with an ambiguous request therefore leaves an inert stored value as it is.
6. **Changing the effective source.** Every change of the effective source (its appearance, its disappearance, a change of its port or mode), whether by rule 3, by rule 4, by restore or by reconnection, is one step: a new source generation, a new guard revision with its acknowledged guard-and-cutoff update (12-06 ruling 6), and an ingress cutoff on both paths that discards every message offered before it. Until the acknowledgment of the latest revision, the affected ports are `blocked` (rule 2); a connected source becoming effective is `pending`; following begins when an acknowledged configuration permits `follow`, which starts no further step, and an acknowledged configuration that still contains a draining same-device output leaves the port `pending` and `blocked`, as the route table says, while an acknowledgment of a superseded revision ends nothing; a change ending in another state takes that state at once. No such step synthesizes a Start or replays a queued one; fresh eligible messages after the cutoff may start transit as usual.
7. **Restore.** Preferences are read as stored. Stored following on with one available, connected requested source enters `pending` at launch and `following` at the acknowledgment of the latest revision (rule 6); nothing starts playback by itself (a session always opens stopped, section 1). Stored following with `ambiguous`, `unavailable` or a value naming another mode stays stored and inert.
8. **Missing source.** A disconnected requested source keeps its preferences; with following on it is the effective source in `missing` (section 6's Missing). Reconnection is a new port opening (a new `IngressCutoff` generation, 12-06 ruling 5) and goes through rule 6 (`pending`, then `following`); it never starts playback.
9. **A change of build.** A stored request for a mode that a later build makes available does not become effective by itself: its stored following names another mode or is absent, because rules 3 and 4 write a mode only when that mode is available, so it reads as off (state `off`, EXT unlit, the input caption and pane of `off`), and following it starts only by the EXT click or `midi.sync_follow` after the upgrade. Re-choosing the displayed mode keeps following as it was (rule 4), so it does not start it; choosing another available mode of that port, or another port, is an explicit choice and follows rule 4. A request followed in a build where its mode works, then opened in a build where it does not, is `unavailable` and inert there, its stored request and following kept through any save there (rule 1), and resumes as restored intent (rule 7) when opened again where the mode works.
10. **Session replacement.** Machine preferences, stored following included, are kept. Sync-owned waiting, held and deferred work is canceled, and old source, runtime and reset identities are rejected before receipt release (section 1). The replacement runs no input-selection rule and changes no stored value, so it never turns following on. With the Player retained, the guard configuration in force and the revision sequence stay (no new guard revision; the state and routes are unchanged) and the old session's queued input is rejected by its reset generation (12-06 ruling 5). With a new Player, the configuration in force is the empty one (rule 2): it establishes the guard and a fresh cutoff through rule 6 (a connected effective source is `pending` until acknowledgment) before the source's messages are accepted.
11. **In 1e.** Every single non-Off request is `unavailable` (no input mode is available; `none` and `ambiguous` keep their precedence), so `effective_source` is None. Rule 4 still applies to `mode: "off"`, the only choice 1e accepts.

### 4. The `midi.sync` command family

Machine-preference commands in the manner of `options.monitor_armed`: registered in the engine's catalog, which refuses them alone ("unavailable: requires the app machine-preference adapter"), and run by the app (the control server's app-handled methods and `engine.execute`). Not undoable, never in the session or its journal; a successful change saves `ui.json`. The Audio Devices rows and EXT run these same commands, so the UI and scripts share every refusal and text.

`port` is an object `{backend, name, ordinal?, id?}`, read as `midi.output` reads its port (lengths checked; `ordinal` defaults to 0, `id` to empty). It matches a port of that backend by the installment 1b identity rule, among the connected ports and the stored entries, of any backend. Which stored entries a call reads and writes: a read and an output change use the first entry naming the port, and an output change collapses its later entries (first 2026-12-07 amendment, ruling 2); an input mode choice keeps the first entry and removes the later ones; an input delay edit writes every entry naming the port and removes none (the same ruling). Malformed parameters use the existing `bad parameters for ...` error.

| Command | Params | Effect and answer |
|---|---|---|
| `midi.sync` | `{}` | Read-only; never refused. Answers the state below. |
| `midi.sync_output` | `{port, transport?, song_position?, clock?, idle_clock?, delay_ms?}` | One transaction of the given fields; omitted fields keep their values; `delay_ms` is sanitized by installment 1b ruling 3 (clamped to -500..500, a non-finite value reads 0), never refused for its size. Answers the state. |
| `midi.sync_input` | `{port, mode?: "off"\|"transport"\|"transport_and_clock", delay_ms?}` | One transaction; section 1's single-source rule and item 3's rule 4. Answers the state. |
| `midi.sync_follow` | `{value?}` (bool; toggles when omitted) | Sets following (item 3, rule 3). Answers the state. |
| `midi.sync_resync` | `{port}` | Requests the per-port Resync of section 5 (below). Not a preference change. Answers the state and `resync: "requested"`. |

**Setters without a change.** A `midi.sync_output` or `midi.sync_input` call naming only `port` validates its parameters and port (refusals 1 and 2), then answers the state, changing nothing; it needs no `exclusive_ok`. A setter call whose fields equal the stored values is still a transaction (refused like any other while not `exclusive_ok`). `midi.sync_follow {}` is not an empty call: it toggles. `midi.sync_resync` is a request, never a no-op.

**Refusals of the setters and `midi.sync_follow`**, in this order; the first that applies is the command's error and nothing changes (`ui.json` is byte-identical):

1. Parameters malformed: the existing `bad parameters for ...` text.
2. Port not matched: `No MIDI input "<name>" is connected or saved.` or `No MIDI output "<name>" is connected or saved.`
3. Unavailable in this build, in field order:
   - `mode: "transport_and_clock"` before slice 3: **Transport and Clock is not available in this build.** (existing);
   - `mode: "transport"` in 1e, and `midi.sync_follow` in 1e: **Following a MIDI input is not available in this build.**;
   - `delay_ms` on `midi.sync_input` before slice 3: **Input delay is not available in this build.**;
   - `clock` or `idle_clock` on `midi.sync_output` before slice 2: **Clock output is not available in this build.** (also when the value is false: the field is not accepted).
   `mode: "off"` is never refused here.
4. `midi.sync_follow` only, from 1f: state `ambiguous`, **More than one input is set to follow sync. Choose one in Audio Devices > MIDI.**; state `none`, **No sync source is chosen. Choose one in Audio Devices > MIDI.**; state `unavailable`, **Transport and Clock is not available in this build.**
5. `midi.sync_output` only: the transaction would configure a 17th sending output (item 2, rule 6): **Sync can be set for at most 16 MIDI outputs. Turn one off first.**
6. Not `exclusive_ok`: the **not-exclusive reason** below.

**The not-exclusive reason**, used by refusal 6, by the disabled rows' hover (item 5) and by the EXT click (item 6), is the first that applies: while the lifecycle is Rendering (from the real-time render's admission until its settlement or retirement completes, ADR 0062 section 11), the existing **Rendering in real time: cancel the render first**; while the host is faulted, the host's existing fault refusal (`Refusal::Faulted`, whose text is the Player's `audio runtime is faulted; reopen it before submitting work`); otherwise **Stop the transport and finish pending work before changing sync settings.** (existing; installment 1b ruling 2 keeps refusal 3 before it).

**`midi.sync_resync`.** Allowed during ordinary playback and recording without `exclusive_ok` (section 5 keeps the fault port-local); it never changes the local transport, a recording ticket or a preference. Success means the request was admitted (left for the output worker), not that recovery happened or reached the wire. What the code reports today: the worker publishes each hosted port's `Status` (including `Fault`) with its `Counts`, whose `faults` count only rises, and its own `instance` (`SyncStatus` in `sync_host.rs`); a fault is detected inside the worker, which advances the port's generation and cancels its unsent messages before it publishes `Fault`, so a published `Fault` of the current worker is the acknowledged fault of section 5. The **fault identity** is (worker instance, port, that port's fault count in the worker's record, item 2 rule 6); all three are compared wherever identities are compared, so a new worker with the same numeric count, or another port in a reused slot, never matches. A port's fault is **unresolved** from the fault until a Resync recovers it or a fresh applied start clears it (section 5). Checks, in this order; the first that applies is the error and nothing is requested:

1. Parameters malformed; 2. port not matched (as above).
3. Rendering: **Rendering in real time: cancel the render first** (refused throughout Rendering and its settlement: a recovery could start or move the external device whose audio the render captures).
4. The port is not served, for its first applicable reason: Transport off, **Transport is off for <port>: there is nothing to resync.**; not connected, **<port> is not connected. Resync after it returns.**; suspended by the effective source (1f), **Sending to <port> is suspended: this device is the sync source.**; beyond the limit, **<port> is not sending: sync can be set for at most 16 MIDI outputs.**
5. MIDI output is known not to run (no Player, or the Player has no MIDI output worker): **Resync could not be requested: MIDI output is not running.**
6. No published status of the current worker lists the port as hosted (its first status not yet published, the only status a retired worker's, or the port waiting for a slot): **Resync is not ready yet: waiting for MIDI output status.**
7. The current worker reports that the port could not be opened: **<port> could not be opened: there is nothing to resync yet.**
8. The port's status is `GuardPending` (hosted, awaiting its guard acknowledgment): **Resync is not ready yet: transit is preparing this output.**
9. The current worker's record shows no unresolved fault for the port: **There is no sync fault on <port>.**
10. The Player does not admit the request, by its admission outcome: no MIDI output (it stopped since check 5), **Resync could not be requested: MIDI output is not running.**; not served (the sync configuration last handed to the worker does not list the port yet, `Out::sync_resync`), **Resync could not be requested: <port> is not sending yet. Try again.**; the MIDI owner busy, or the worker's mailbox full, **Resync could not be requested. Try again.**

Otherwise the request, carrying the fault identity read in checks 6 and 9, is admitted and left in the worker's mailbox.

**When the worker takes a request**, the sender handles it in one call, serialized with everything else it does: it first observes every publication loss reported so far (which may fault ports and raise their fault counts), then compares and recovers, so a loss observed before the comparison makes the request stale and a newer fault is never recovered by an older request. Its outcome is the first that applies:

1. **stale**: the request's worker instance is not this worker's, or the port's record has another fault count than the request's, or no unresolved fault. Nothing changes.
2. **inactive**: the port is not hosted with Transport on and active, because something changed after admission: it stopped being served, its open failed, or it is served again (reconnected or switched back on before the worker took the request) but still awaits its guard acknowledgment. Nothing changes; the fault stays unresolved, and Resync can be pressed again once the card shows.
3. **uncertain**: no trustworthy current evidence after a loss. The port stays faulted and owes only its Stop.
4. **recovered**: a new generation; the sticky Stop first; while transit plays, the ordered start at the earliest qualifying sixteenth; while stopped, nothing more (the device is not started while transit is stopped). The fault is resolved.

**Render admission fences Resync.** Before a real-time render's admission completes, it cancels every Resync request still in the worker's mailbox (admitted, not yet taken); the worker publishes each as **stale**. A request the worker took before that was handled before the render was admitted; whatever it scheduled is then governed by the transport's Stop (the render is admitted only while `exclusive_ok`: stopped, nothing owed) and by the render's own output rules (section 4), like any other sending. From admission until settlement, check 3 refuses new requests.

**Outcomes are history.** The worker publishes each outcome in the port's record as its **last Resync result**, with the fault identity it applied to; it stays until the port's next result, whatever happens to the fault. The fault card is decorated only by a last result whose identity equals the current unresolved fault's: uncertain adds its line (item 5); stale and inactive add nothing. A recovered result resolves the fault, so the card goes, and the result stays readable in `last_resync`.

What 1e adds to the code for this: `Player::resync_midi_sync` returns its admission outcome (admitted, no MIDI, busy, not served, mailbox full) instead of nothing, and the Player's sync status read tells a Player without MIDI output from a busy one (`crates/playback/src/player/device/midi_map_api.rs`); `Out::sync_resync` carries the fault identity, and render admission cancels the requests left in the mailbox (`sync_host.rs`); `Sender::resync` takes the identity, observes loss first, compares and recovers in that one call, and returns its outcome (`sync.rs`); the worker's per-port records (item 2, rule 6) are published in `SyncStatus` with each port's hosted and open state, fault count, whether its fault is unresolved, and its last Resync result.

**The state answered by every command:**

```text
{exclusive_ok, not_exclusive_reason: text|null,
 follow: {available, state, effective, source: port|null, mode, following, route, lock?, bpm?},
 inputs: [{port, connected, mode, delay_ms, requested, entries, route}],
 outputs: [{port, connected, transport, song_position, clock, idle_clock, delay_ms,
            effective: {transport, song_position, clock, idle_clock},
            sending, served, hosted, open: "open"|"failed"|null, suspended, status: text|null,
            fault: {worker, count}|null, resync_ready,
            last_resync: {worker, count, outcome: "recovered"|"uncertain"|"stale"|"inactive"}|null}]}
```

- `not_exclusive_reason`: the not-exclusive reason above, or null when `exclusive_ok`.
- `follow.available`: following a Transport request is available in this build (false in 1e). `follow.state`: item 3's derivation. `follow.effective`: the state is `missing`, `pending` or `following`. `follow.source`: the requested port, null in `none` and `ambiguous`. `follow.mode`: the requested mode (`off` in `none` and `ambiguous`). `follow.following`: stored following is on (item 3, rule 1), whatever the state. `follow.route`: the source port's message route (item 3, rule 2: `disconnected`, `ignored`, `blocked`, `follow`, `suspended` or `buttons`), null in `none` and `ambiguous`. Slice 3 adds `follow.lock` (`waiting`, `acquiring`, `locked`, `freewheel`) and `follow.bpm`.
- `inputs`: one entry per input port: the connected ports of the current backend and every stored input entry (any backend), one entry per port. `mode`: the first stored entry of that port whose mode is not Off, else `off`; `requested`: some entry of the port is not Off; `entries`: how many stored entries name it; `delay_ms`: its first entry's.
- `outputs`: one entry per output port: the connected ports of the current backend and the stored ports of any backend, from the first stored entry. `sending` (configured sending), `served` and `hosted`: item 2, rule 6; `open`: the current worker holds the hosted port open (`open`) or its open failed (`failed`), null when not hosted or without a current-worker status; `suspended`: same device as the effective source (1f); `effective` says what acts (false for a port that is not served). `status`: the output's item 5 caption, or null. `fault`: the fault identity's worker instance and count when the port is served and the current worker's record shows an unresolved fault, else null (a fault of a port that is not served is kept, not reported, and reported again once the port is served). `resync_ready`: Resync checks 3 to 9 all pass. `last_resync`: the port's last Resync result in the current worker's record with the identity it applied to (historical; also after the fault it applied to was resolved), else null.

### 5. Audio Devices > MIDI

Order (layout A of the design study): the existing heading **Transport from MIDI devices**; from 1f, the **Sync source:** line and, when it applies, the one-source warning card; one block per input device; the existing MMC Record Exit note; a separator; the heading **Send sync to MIDI devices** (from 1e); one block per output port; a separator; the existing Learn block, moved here from above the outputs.

**Inputs listed (1f).** The input blocks stay one per device name (the transport-button profile is per name), for every name among: the current backend's connected inputs, the names of the transport-button profiles (as today), and the names of the stored sync input entries of the current backend, connected or not. Inside a block each port of that name, connected or stored, gets its own Follow row. A stored sync input entry of another backend whose mode is not Off is listed too, after the current backend's blocks, as a block named `<name> · <backend> (disconnected)` with its Follow row only (no Transport buttons row), so a request saved under another backend can be seen and set Off; its row shows the stored mode, and its caption is the disconnected one.

**Ports and duplicates.** The output group lists the current backend's connected output ports and the stored output ports of the current backend that are not connected, by name then ordinal; a stored output of another backend is kept, not shown, and never served, and stays reachable through the commands. A port named by several stored entries is one row (installment 1b and first 2026-12-07 amendment duplicate rules): an output row shows its first entry; an input row shows its first entry not Off (else Off), so a later entry that makes the request ambiguous is visible. Clicking a Follow segment, including the one already selected, sends `midi.sync_input` with that mode, an explicit choice that repairs the port's duplicates. When two ports share a name, the row's name reads `<name> · port <ordinal + 1>`; that display name is used everywhere a port is named in this amendment's texts (`<port>`). A disconnected port reads `<name> (disconnected)`, as today. With no output ports the group shows **No MIDI outputs available**.

**Input block (1f).** Under the existing Transport buttons row: label **Follow**, then a segmented control with **Off** and **Transport** (slice 3 adds **Transport and Clock**, and after it the label **Delay** and the delay field). A stored mode that is not yet available selects no segment. Captions, one `label.caption` line under the Follow row, at most one; for the requested source's row they follow its state and route, for other rows only the first two apply:

| Case | Caption |
|---|---|
| Port disconnected, mode not Off (any state) | Not connected. Your settings are kept. Transport will not start by itself when it returns. |
| `ambiguous`, this row requesting | Set, not followed. |
| `unavailable` | Transport and Clock is not available in this build. Your choice is kept. |
| `off` | Chosen as the sync source. Following is off: switch on EXT in the transport bar. |
| `pending` | Starting to follow this device. |
| `following`, route `ignored` | Following, but Transport buttons is off: this device's Start, Stop, Continue and Song Position are ignored. |
| `following`, route `follow` | Following this device's Start, Stop, Continue and Song Position. |

The existing Transport buttons row keeps its own caption from 1e: **Transport buttons suspended: sending transport to this device**, while the port's route is `suspended` (the checkbox stays enabled and keeps its value).

**Sync source line (1f):** `<mode>` is the requested mode's name (**Transport**, or **Transport and Clock**). By state: `none` and `ambiguous`, `Sync source: none`; `unavailable`, `Sync source: <port> · <mode> (not available in this build)`; `off`, `Sync source: <port> · <mode> · following off`; `missing`, `pending` and `following`, `Sync source: <port> · <mode> · following`; a disconnected port reads `<port> (disconnected)` inside the line. **Warning card** (state `ambiguous`): **More than one input was set to follow sync, so none is followed. Choose one.**

**Output block.** Row: checkboxes **Transport** and **Song Position on locate** (from 1e; slice 2 puts **Clock** before Transport and **Idle clock** after Song Position on locate), then **Delay** and the field. Song Position on locate is disabled while Transport is off, showing its stored value, with the hover **Turn on Transport to send Song Position.**; Idle clock likewise with **Turn on Clock to send tempo while stopped.** Under the row, while the port is configured sending (its stored Transport on), at most one caption or the fault card: the first row of the table below that applies. The table's order is authoritative: an unresolved fault shows the card only when no earlier row applies (rows 1 to 7 come first), and its card replaces only the rows after it. While the port is not configured sending (Transport off; from slice 2, Transport and Clock off) nothing shows under the row: no caption, no fault card and no Resync (a fault is kept, item 2 rule 6, and shows again when the port is served again).

| Order | Case | Caption |
|---|---|---|
| 1 | Port disconnected | Not connected. Your settings are kept. When it returns it stays stopped until transit starts, or until you press Resync if a sync fault shows. |
| 2 | Suspended: same device as the effective source (1f) | Sending is suspended: this device is the sync source. |
| 3 | Beyond the limit (not served) | Not sending: sync can be set for at most 16 MIDI outputs. |
| 4 | MIDI output known not to run (no Player, or the Player has no MIDI output worker) | Not sending: MIDI output is not running. |
| 5 | No status of the current worker lists the port as hosted (none published yet, only a retired worker's, or the port waiting for a slot) | Not sending: waiting for MIDI output. |
| 6 | The current worker reports that its open failed | Not sending: could not open this port. |
| 7 | `GuardPending` | Not sending yet: transit is preparing this output. |
| 8 | An unresolved fault in the current worker's record | (the fault card) |
| 9 | `NoPresentation` | Waiting for audio timing: the device stays stopped until transit's audio timing is available. |
| 10 | `OutsideSppRange` | Device held stopped: this position is before bar 1 or beyond MIDI Song Position's range. |
| 11 | `WaitingForSixteenth` | Waiting for the next sixteenth-note position |
| 12 | Song Position on locate off (any other status) | Restarts the device's pattern; does not send song position. |

The window derives the caption each frame from what the current output worker publishes (`SyncStatus`: each hosted port's `Status`, open state and record) and the stored switches; a status of a retired worker counts as none (row 5). A port served again while its unresolved fault is kept shows row 7 until its guard is acknowledged, then the card again (row 8). Nothing appears in the transport bar for an output.

**Fault card** (the warning card of the design language), for a served port with an unresolved fault in the current worker's record (row 8): the triangle-alert and **MIDI sync fault: resync required**, with a **Resync** button (the Notice's 24 px action) at the card's right edge. Resync runs `midi.sync_resync`; it is enabled whatever the transport state except while the lifecycle is Rendering, when it is disabled with the hover **Rendering in real time: cancel the render first**. When the port's last Resync result applied to this fault (the same fault identity) and was uncertain, the card adds the line **Resync did not run: transit's position is not certain yet. Start the transport, or press Resync again.** Slice 2 adds, for a Clock-only port, a second line: **The device's song position must be reset on the device itself.** When a fault begins (a new fault identity), the status line shows once, through the message channel and its per-device throttle: `<port>: MIDI sync fault: resync required`; a kept fault shown again (the port served again, the same identity) does not show it again. The sender's label constant (`SYNC_FAULT` in `sync.rs`) takes the same text in 1e. A refused Resync shows its text in the status line as an error.

**Delay field** (output from 1e, input from slice 3): the track MIDI output offset field's form: a drag value from -500.0 to 500.0, speed 0.1 ms per point, one decimal, suffix ` ms`, Mono right-aligned in a chrome field 76 points wide; edited locally and committed as one transaction when the drag or the typing ends; a value equal to the stored one sends nothing.

**Availability.** While the host's `exclusive_ok` is false (playing, recording, finalizing, faulted, rendering, or anything tracked, owed, held or deferred), the Follow control, every output checkbox and every delay field are disabled and their hover is the not-exclusive reason (item 4). Transport buttons, MMC device ID, Learn and Resync keep their own rules. Sync rows apply at once (as Transport buttons do today); the audio rows keep Apply and Revert. If a row's command is refused anyway (the host changed in between, or the capacity), the refusal shows as an error line (circle-alert, `meter.hot` icon, text in `text`) at the top of the section's sync rows, in the command's words; it goes at the next accepted sync change or when the window closes.

**Help entries** (`docs/help/transport.toml`, shown on hover; a disabled control's hover shows its disabled reason instead):

| Id | Name | Text |
|---|---|---|
| `transport.sync_follow` (1f) | Follow | Chooses this device as the sync source: while EXT in the transport bar is on, transit follows its Start, Stop, Continue and Song Position (its Transport buttons switch must be on). One device at a time; choosing one turns the others Off. Change it while the transport is stopped. |
| `transport.sync_out_transport` (1e) | Transport | Sends Start, Stop and Continue to this device, so it plays and stops with transit. Off by default. Can be on for up to 16 outputs. |
| `transport.sync_out_song_position` (1e) | Song Position on locate | Sends the song position when transit locates, so the device starts where transit starts. MIDI song position counts in sixteenth notes: from a position between two of them, the device starts at the next one. Turn it off for a device that restarts its pattern instead. |
| `transport.sync_out_delay` (1e) | Delay | Sends this device's sync later (positive) or earlier (negative), -500 to 500 ms. Does not move notes. |
| `transport.sync_resync` (1e) | Resync | After a sync fault, sends this device transit's position again and resumes sending when transit can. While transit is stopped it does not start the device; the device starts with transit's next start. |
| `transport.sync_ext` (1f) | EXT | Follow the chosen sync source. Click to switch following on or off while the transport is stopped; right-click to open Audio Devices > MIDI. |
| `transport.sync_out_clock` (slice 2) | Clock | Sends MIDI clock, so the device plays at transit's tempo. |
| `transport.sync_out_idle_clock` (slice 2) | Idle clock | Send tempo while stopped; does not start or locate the receiver. (section 6's text) |
| `transport.sync_in_delay` (slice 3) | Delay | Moves the followed position later (positive) or earlier (negative), -500 to 500 ms. |

### 6. The EXT toggle (1f)

**Place and anatomy.** In the transport bar, after the tempo and meter fields, `theme::SPACE` before it. The option toggle of `widgets/toggle.rs` at the bar's button height (28, `transport::BUTTON_SIZE.y`), radius 4, label **EXT** in Sans 600 11. Off: `surface.raised`, `text.muted` label, 1 px `line`. Lit: the option-on look (fill `#1E2A38`, label and 1 px border `signal`). Warning: Lucide `triangle-alert` at 11 px in `text`, 4 px before the label (warnings carry no color). Missing: the border drawn as the kit's straight dashes (3 on 2) in the state's border color. The width is fixed at the warning form's width (12 px padding, glyph, gap, label), so the bar never shifts between looks. Hover shows the info pane; there is no click popover.

**Looks**, by item 3's state (lit means the effective source exists or is being established):

| State | Shown |
|---|---|
| `none` | Nothing (no button, no space). Also when transit only sends. |
| `ambiguous` | Unlit, triangle. |
| `unavailable` | Unlit. |
| `off`, connected | Unlit. |
| `off`, disconnected | Unlit, dashed. |
| `missing` | Lit, triangle, dashed. |
| `pending` | Lit. |
| `following`, route `ignored` | Lit, triangle. |
| `following`, route `follow` | Lit. (Slice 3: item 7.) |

The look does not depend on the transport phase.

**Primary click.** Checks in this order; a refusal leaves EXT and every preference unchanged and shows its text in the status line as an error; a success shows no status line (the button is the feedback):

1. `ambiguous`: refused, **More than one input is set to follow sync. Choose one in Audio Devices > MIDI.**
2. `unavailable`: refused, **Transport and Clock is not available in this build.**
3. Not `exclusive_ok`: refused with the not-exclusive reason (item 4).
4. Otherwise stored following flips (item 3, rule 3), connected or not.

**Right-click** opens Audio Devices on its MIDI section in every state, also while the transport runs. EXT has no keyboard shortcut and no MIDI Learn target.

**Hover info pane.** The Popup surface (`surface.raised`, 1 px `line.strong`, radius 5), 300 points wide, after the tooltip delay, 4 px below EXT, not interactive. A title line (Sans 600 12, `text`; a triangle-alert before it where marked), label/value rows (labels `text.faint`, values Sans 500 12 `text`), at most one what-to-do line (Sans 12 `text`), and always the last line **Set up in Audio Devices > MIDI** (`label.caption`). Rows in this order, each only where listed: Source, Mode, (slice 3) Tempo, (slice 3) Timing, Outputs, State. **Outputs** appears whenever a port is served with Transport; its value is the names of those ports joined by ", ". The State value is the state sentence, followed, in `off`, by the route sentence (none for route `disconnected`). The Mode value is the requested mode's name (`<mode>`: Transport, or from slice 3 Transport and Clock); in `unavailable` it is Transport and Clock, the only mode that can be unavailable from 1f.

| State | Title | Source | Mode | State | What to do |
|---|---|---|---|---|---|
| `ambiguous` | (triangle) No source | | | More than one input is set to follow sync, so none is followed. | Choose one. |
| `unavailable` | Not following | `<port>` | Transport and Clock | Transport and Clock is not available in this build. Your choice is kept. | Choose Transport or Off for this device. |
| `off` (connected or not) | Not following | `<port>`, or `<port> (disconnected)` | `<mode>` | Off: transit runs on its own clock and transport. Route `buttons`: This device's transport buttons still work: Start plays from the cursor. Route `ignored`: This device's Transport buttons switch is off, so its Start, Stop, Continue and Song Position are ignored. Route `suspended`: This device's transport buttons are suspended while transit sends transport to it. Route `blocked`: This device's messages are ignored until the change has taken effect. | |
| `missing` | (triangle) Source not connected | `<port> (disconnected)` | `<mode>` | Missing: the device is not connected. Your settings are kept. | Plug it back in, or choose another source. Playback will not start by itself when it returns. |
| `pending` | Starting to follow | `<port>` | `<mode>` | Starting: this device's messages are ignored until following has started. | |
| `following`, route `ignored` | (triangle) Following, but buttons are off | `<port>` | `<mode>` | On, but this device's Transport buttons switch is off, so its Start, Stop, Continue and Song Position are ignored. | Turn on Transport buttons for this device. |
| `following`, route `follow`, no output served | Following transport | `<port>` | `<mode>` | On: Start, Stop, Continue and Song Position follow this device. | |
| `following`, route `follow`, an output served | Following and sending | `<port>` | `<mode>` | On: Start, Stop, Continue and Song Position follow this device. | |

**Real-time render while following.** Section 4 requires Internal sync for a real-time render; while there is an effective source (`missing`, `pending` or `following`) that admission is refused with **Switch off EXT to render in real time: transit must run on its own transport.** In `none`, `ambiguous`, `unavailable` and `off` transit is Internal and the render is admitted (a restored inert value never blocks it).

### 7. Slice 3 additions (provisional; confirmed by slice 3's matrix amendment)

With an effective source whose mode is Transport and Clock (states `missing`, `pending` and `following`), Mode reads Transport and Clock and the Tempo and Timing rows appear. The tempo field is read-only for as long as that holds, whatever the transport phase; it shows the tempo the idle grid and the follower use (section 5): the followed tempo when Locked, the last valid tempo in Freewheel and Missing, the latest valid estimate in Acquiring, and, before any valid tempo, the saved tempo at the start position, labeled as a fallback in the Tempo row. Switching EXT off (state `off`) restores the editable session tempo.

Musical lock and timestamp quality stay distinct (section 3): the lock state gives the title and the State sentence; the **Timing** row gives timestamp quality, `MIDI arrival times (not calibrated)` with a valid device mapping and `MIDI arrival times; audio timing approximate` without one; Locked never claims calibrated wire timing.

| Lock state | EXT | Pane title | Tempo row | State | What to do |
|---|---|---|---|---|---|
| Waiting (no usable clock: none arrived, or the pulses received give no valid estimate) | Lit | Following external sync | `<bpm> BPM (saved tempo until clock is measured)` | Waiting: no usable clock has arrived yet. | |
| Acquiring | Lit | Following external sync | `<bpm> BPM (measuring)`, or with no valid estimate yet `<bpm> BPM (saved tempo until clock is measured)` or `<bpm> BPM (last measured)` | Acquiring: measuring the device's tempo. | |
| Locked | Lit | Following external sync | `<bpm> BPM (measured)` | Locked: tempo and position follow this device. | |
| Freewheel | Lit, triangle | (triangle) Clock lost | `<bpm> BPM (last measured, held)` | Freewheel: no clock is arriving, so transit keeps running on the last tempo. | Check that the device is sending clock. Position may drift until it returns. |

Warnings that overlap are all shown, none hides another: the title and the what-to-do line come from the first that applies of Missing, Freewheel, Position uncertain; the State value lists the sentence of each that applies, in that order:

- Missing (state `missing`): EXT lit, triangle, dashed; title (triangle) Source not connected; State **Missing: the device is not connected. Your settings are kept.**; what to do **Plug it back in, or choose another source. Playback will not start by itself when it returns.**; Tempo row `<bpm> BPM (last measured, held)`, or the saved-tempo fallback when no valid tempo was ever measured.
- Position uncertain (count uncertainty, any lock state, also while Missing): EXT lit, triangle; title (triangle) Position uncertain; State **Position uncertain: some clock pulses were lost or doubled.**; what to do **Send Song Position, or Stop then Start, from the device.**

The read-only tempo field keeps its 92 by 26 frame and its `{:.2} BPM` text in `text`, drops the hover fill and the drag, keeps a 1 px `line.inset` edge, and draws Lucide `lock` at 10 px in `ink.arrow` left of the value. Offline export while the effective source's mode is Transport and Clock is refused with **Switch off EXT to export: the export uses the saved tempo.** (a stored, inert Transport and Clock request never blocks it).

### 8. Tests and gates

All device-free (fakes, injected stamps and readouts, `step_host` through `device_free_app`), every user-visible text asserted exactly, each new test with one recorded negative control.

**1e.**
- Model: `effective_output` for every stored combination of the four switches (Clock and Idle clock never effective) and for ports beyond the limit; `effective_source` None for restored Transport, Transport and Clock, ambiguous and following preferences; such inputs add no feedback suspension and their messages stay on the button path.
- Commands: each refusal of item 4 in its order, including overlapping conditions (an unavailable field while not `exclusive_ok`; a capacity refusal while not `exclusive_ok`; `clock: false` refused), each with `ui.json` byte-identical afterwards; success answers and every reply field; setters naming only `port` (answer without `exclusive_ok`, unmatched port still refused) against `midi.sync_follow {}` (refused in 1e) and `midi.sync_resync`; `mode: "off"` accepted in 1e and clearing a stored request; delay sanitizing; port matching for a connected port, a stored disconnected port, an unknown port, an anonymous versus identified port, duplicate entries (first read; output change collapses; input delay writes every entry) and another backend's port; the not-exclusive reason in each host state and its precedence (Rendering before faulted before the stop sentence).
- Resync admission: each check of item 4 in its order (Rendering through settlement, with byte-identical preferences and no recovery message; Transport off; disconnected; beyond the limit; MIDI output known not running; no current-worker status, including a retired worker's and a port waiting for a slot; open failed; `GuardPending`; no unresolved fault; each Player admission outcome: no MIDI, not served, busy, mailbox full), each with its exact text, and `resync_ready` agreeing with the checks.
- Resync in the worker: each outcome in its order, including overlaps (a request of another worker instance with the same port and count: stale; an unserved port whose fault count also changed: stale, not inactive; a fault already recovered: stale); a port reconnected or switched back on before the worker takes the request (served again, awaiting its guard): inactive, the fault kept, and a later Resync after the acknowledgment recovers; a loss observed between the admission checks and the worker's comparison, and a loss reported in the same worker pass as the request: in each, the loss observed inside the Resync call advances that port's fault generation as section 5 requires (a new fault count), the request is stale, the stale request causes no additional generation change and sends no recovery message, and the newer fault is left unresolved; the uncertain outcome without trustworthy evidence and its card line; recovered while playing (ordered start) and while stopped (Stop only, no Start or Continue); `last_resync` showing recovered after the card is gone; render admission canceling an admitted, untaken request (published stale, nothing sent), and a request taken just before admission handled and not canceled, with nothing it scheduled outliving the transport's Stop.
- Status and capacity: every caption row of item 5 in its order from injected statuses, including MIDI output known not running against merely no status, a retired worker's status, open failed, `GuardPending`, `NoPresentation` and a disconnected port; nothing under the row of a faulted port whose Transport is off, and its card back with the same fault identity (no second status line) when Transport is switched on again; a 17th configured sending output refused, a restored file with 17 keeping the first 16 within the limit (also when some of them are disconnected and none sends) and the 17th's caption; a slot freed by a port switched off (with and without an owed Stop: with one, the slot is freed only after the Stop was sent or failed) and reused by another port; a replacement port enabled while a removed port's owed Stop holds the 16th slot, waiting with its caption and hosted when the Stop is discharged (never skipped); slot reuse with stale requests: a request for port A's fault admitted, A switched off (its slot freed) and the slot reused by port B, B faulted, then the request taken: `inactive` for A (A is not hosted) and B's fault untouched (identities name the port, never the slot); A switched on again and hosted in another slot keeping its record (its unresolved fault shown with the same identity, a new request with that count recovering it, and A's later faults never repeating a count).
- UI: the output rows, captions, fault card, Resync enablement and hover, help texts; disabled rows and their hover in each non-exclusive host state; the refused-race error line and its removal; one row per port with duplicates; disconnected ports; the Learn block below the outputs; no Follow row, sync source line, Clock, Idle clock or EXT drawn; the layout at 1.0, 1.5 and 2.0 pixels per point (no overlapping rects, rows centered on their fields, captions wrapped inside the pane, the section scrolls rather than clips).
- Unreachable behavior: a restored `ui.json` setting every unavailable value (input modes, following, input delays, Clock, Idle clock) sends no clock, follows nothing, draws no control for it, and every command setting it refuses (`mode: "off"` excepted).
- Input buttons with restored sync settings: each restored input request (Transport, Transport and Clock, ambiguous, with and without stored following) with Transport buttons on and off, and with a same-device output served with Transport: messages take the button path, are ignored, or are suppressed, exactly as item 3's route says.
- Routes from the guard in force (1e), each asserting the route table of item 3 rule 2 at every step: an output switched on: its device's input on its route until the worker's guard request holding it, `blocked` from that request until its acknowledgment, then `suspended`; an output switched off while it owes a Stop (draining): the input `suspended` while the output is in both guard sets, `blocked` from the worker's request as control reads it of the guard set without it (the Stop sent) until that request's acknowledgment, then `buttons`; the same sequence with a failed Stop (the port faulted, the slot freed).
- Guard revisions with delayed acknowledgment (1e), the fake ingress refusing each guard-and-cutoff update until released: an output of an input's device switched on and off again (no owed Stop) before the first acknowledgment, so the requested guard set's contents equal the one in force: the input `blocked` from the request holding the output until the end; the acknowledgment of the superseded revision, delivered late, changes no route and activates no port; the acknowledgment of the latest revision ends the transition and the input returns to `buttons`, with no message it offered before that acknowledgment's cutoff admitted.
- Worker replacement, deterministic: the guard worker replaced between a guard request and its acknowledgment (the fake ingress holding the acknowledgment): the acknowledgment of the replaced worker's request, delivered late, changes no route and activates no port, and the routes stay `blocked` until the acknowledgment of the request the new worker made.
- Integration (the plan's 1d output gates, now 1e's): restored enabled outputs before any user action, with the guard acknowledgment preceding the first send; guard activation acknowledged before the first send and deactivation with its cutoff, so no queued echo escapes; a disconnected configured sending output next to a connected one, and separately a present port that fails to open next to a healthy one: in both, the healthy one's guard is acknowledged and it sends, the failed one is outside the guard set, is never activated, and joins it (pending, then acknowledged) when a retried open succeeds; render Stop, settlement and output order through the wiring; prepared-sixteenth lead and output delay; stale runtime and generation rejection; session replacement; publication loss to the fault card and a Resync through the command; reconnect staying stopped; the status line once per fault identity.

**1f.**
- Derivation: the cross product of stored following (on, off, naming another mode), the request (none, one, ambiguous across ports, ambiguous by duplicate entries), mode availability, connection, the Transport buttons switch and the guard revisions (latest acknowledged; unresolved; unresolved with contents equal to the configuration in force; in force holding a draining same-device output), asserting that the state, the route, the rows, the sync source line, EXT's look, the hover pane, every command reply and the runtime's routing agree.
- Model: item 3's rules over every transition (none to one, one to another, Off of one of two ambiguous leaving the survivor off, Off of one of three, a re-choice of the same mode on and off, repair by re-choosing the displayed mode of a duplicated port, a choice while Transport and Clock is stored); output edits and input delay edits with an ambiguous request and stored following (unchanged); restore of following on and off; an old `ui.json` without the key; a value naming another mode, an unknown spelling and a non-string value (each kept byte-identical through an unrelated save); saving off removing the key with unknown siblings kept.
- Changes of build: a stored Transport and Clock request with following naming Transport, or absent, read where it is available (state `off`, nothing followed until EXT or `midi.sync_follow`); followed where available, read where unavailable (inert), read again where available (resumes through `pending`); downgrade, unrelated save, upgrade: following on for Transport and Clock in a build where it works, the file opened in a build where it does not (and in a build that predates the key) and an output setting saved there, then opened again where it works: the request and following are intact and resume through `pending`; re-choosing the displayed mode after an upgrade leaves following off (only EXT or `midi.sync_follow` starts it).
- Effective-source changes: restore, reconnect and an explicit change each start a new generation and cutoff before any message is accepted, and following begins when an acknowledged configuration permits `follow`, which starts no further step; following switched off, the request cleared and the request moved to a disconnected port each take `off`, `none` and `missing` at once (never `pending`), with the former source's port `blocked` until the latest revision is acknowledged and then on its route there; a missing source's route `disconnected`; no Start is synthesized or replayed; messages queued before the cutoff are discarded on both paths, also with a same-device output served; recording tickets are kept across a change.
- Guard revisions with delayed acknowledgment, deterministic (the fake ingress refusing each guard-and-cutoff update until released, then each acknowledgment delivered in a chosen order), Transport buttons on and no output served: (a) following off and acknowledged, then switched on and off again before the first acknowledgment: source A's port `blocked` throughout (the state `pending`, then `off`), although the requested configuration's contents equal the one in force; the acknowledgment of the superseded revision (A as source), delivered late, changes no state, route or cutoff and does not end the transition; the acknowledgment of the latest revision ends it, A on `buttons`, and no message A offered before that acknowledgment's cutoff is admitted on either path; (b) following on and acknowledged (A `following`), then switched off and on again before the first acknowledgment: A `blocked` and `off`, then `blocked` and `pending` (a new source generation), never `following` on either superseded acknowledgment, and `following` with route `follow` only at the latest one; no Start is synthesized or replayed in either.
- Three rapid changes, deterministic: three effective-source changes before any acknowledgment, each acknowledgment delivered in a chosen order: the affected set is the union of the adjacent differences, every port in it stays `blocked`, and only the acknowledgment of the latest revision clears it.
- Session replacement with following on and off, with held and deferred starts, in two forms: with the Player retained (work canceled, stale receipts and the old session's queued input rejected, no stored value changed, no new guard update, the state and routes unchanged) and with a new Player (the same, and the guard and a fresh cutoff established through item 3 rule 6 from the empty configuration in force, a connected effective source `pending` until acknowledgment).
- EXT: every row of the looks table, each click outcome and text in item 6's order in each host state (the not-exclusive reason by cause), success without a status line, right-click opening the MIDI section while stopped and while playing, every hover pane row text, the fixed width, and the bar layout unchanged at 1.0, 1.5 and 2.0 pixels per point.
- Settings: inputs listed from connected ports, profiles, stored sync entries and another backend's stored request (set Off from its row); Follow rows, the sync source line, warning card and input captions; the feedback suspension caption with the effective output off.
- Commands: `midi.sync_input` with Transport, `midi.sync_follow` and its refusals.
- Render: a real-time render admitted with inert stored following (`ambiguous`, `unavailable`, `off`) and refused in `missing`, `pending` and `following`.
- Integration (the plan's 1d input gates, now 1f's): effective-source messages in every phase through admission; Park-held Start and Continue resolution and their recheck at release; Resume duplicate suppression; Reset Stop re-send cases; effective-source Stop in every StopPending kind; pending A, B, A and continuation retargeting through admission; eligible versus ignored uncertain SPP; armed and unarmed tracks with no stopped external-start state; zone deletion, all cycle classes and crossing zero; unplug and local Stop; ticket stage before receipt; overflow and cutoff with no false success; application identity for a selected input with every output off; following off routing the same port through the button path.

**The inherited slice-1 gates by installment.** The slice-1 row's gate and the "Additional slice-1 closure gates" paragraph (Implementation) stay; each item belongs to one installment and is not closed until that installment's activation commit passes it:

| Installment | Inherited gates |
|---|---|
| 1e | Fake output byte order and no audio-thread sends; host-owned stopped-locate publication; StartPending cursor-only Locate; autonomous wrap and end identities; publication overflow and sticky output fault; failed guard activation before the first send; guard activation ordered with output enable and disable; render admission, render Stop, settlement and output order; repeated negative-wrap Stop and recovery ordering, no negative or clamped SPP, maximum SPP boundaries; a lap too short to complete output recovery; Clock-disabled transport sending and Pattern behavior; start at converted rates; the reset fence and its in-flight exception (first 2026-12-07 amendment, ruling 3); unavailable Transport and Clock through UI, commands and restored preferences. |
| 1f | Parser interleaving and generation tests; the selected-source matrix in every lifecycle phase, including faulted and Rendering precedence and refused input during Rendering; Park-held Start and Continue target resolution; Resume duplicate suppression; Reset Stop re-send (successful submission, nonfaulting refusal, earliest owed deadline, fault, same-admission completion); eligible versus ignored uncertain SPP; pending A, B, A locates, continuation retargeting, receipt retirement and stale identities; cycles wholly nonnegative, straddling zero and ending at or before zero, negative Continue and zone deletion; source and mode changes refused without `exclusive_ok`; session replacement cancelling sync-owned work; ticket stage before receipt and failure after cancellation; record at converted rates; one published readout; the Normal-speed invariant after S2g. |

Each installment also keeps the inherited callback allocation and send gates, runs the scoped builder gates and `cargo xtask help`, `file-size`, and `indexes` where docs changed. The settings rows go in a new focused module beside `midi_transport.rs`; no file grows past the size budget. Device-free layout tests prove geometry; the hardware checks below are separate evidence and do not imply that every device runs from Start and Continue without clock.

### 9. Hardware checks for the maintainer

**1e** (one device that follows MIDI transport on one transit output, Transport and Song Position on locate on):
1. Turn Transport on in Audio Devices > MIDI: nothing plays; the row applies without Apply.
2. Play from bar 1: the device starts with transit, on the downbeat. Stop: it stops at the same moment.
3. Stop at bar 5 and Play: the device resumes at bar 5.
4. Click bar 9 in the ruler while stopped, then Play: the device starts at bar 9.
5. Loop bars 1 to 3 for three laps: the device jumps back with transit every lap.
6. While stopped, set Mode to Pattern (until the Mode menu, installment M4 of the 2026-12-09 (2) amendment: turn Song Position on locate off); then Play from the middle of a bar: the device starts on the next bar line, and the row says "Waiting for the next bar line" until then; click another bar while playing and loop bars 1 to 3: the device's pattern runs on with no stop or restart.
7. Set Delay to +100 ms: the device starts audibly later; back to 0.
8. While playing, the sync rows are disabled and their hover gives the reason.
9. If the device's own transport buttons reach transit through its MIDI input: while sending Transport to it, they do nothing and its input row says "Transport buttons suspended: sending transport to this device".
10. Open another session while playing: the device stops and does not jump afterward. Unplug and replug while stopped: the row says "(disconnected)" and its caption; after replug nothing plays until you press Play.

**1f** (the device as the source; its Start, Stop and Continue buttons and Song Position; its Transport buttons switch on, and no output to it sending Transport unless a step says so):
1. Choose Follow: Transport for the device: EXT appears lit. Press Start on the device: transit plays from the cycle start or bar 1; Stop stops; Continue resumes.
2. Click EXT while stopped: it goes unlit; the device's Start now starts transit from the cursor as a transport button (Transport buttons on and not suspended); click again to follow.
3. Click EXT while playing: nothing changes and the status line says why.
4. Right-click EXT: Audio Devices opens on MIDI.
5. Unplug the device while following: EXT shows the dashed edge and the triangle; the hover says what to do; replug: nothing starts by itself; then Start on the device starts transit.
6. With an output to the same device on: its row says "Sending is suspended: this device is the sync source."
7. Turn the device's Transport buttons off while following: EXT shows the triangle, the hover says its messages are ignored, and Start on the device does nothing.

### 10. Design-language entries

Added by the builder of the installment that first draws each (Keeping this document current):

1. (1e) **Row caption**: one `label.caption` line under a settings row for a suspended, inactive, missing, waiting or not-yet-sending state; at most one per row.
2. (1e) **Warning card with an action**: the warning card holding the Notice's 24 px `button.hover` action at its right edge (Resync).
3. (1e) **Rows disabled while the transport runs**: the existing disabled-with-reason pattern (as "Use the current ports"), applied to a group of settings rows that apply at once.
4. (1f) **Transport-bar status toggle (EXT)**: the option toggle at the bar's 28 px height, fixed width, a triangle-alert inside for a warning, a dashed edge for a missing source.
5. (1f) **Hover info pane**: the Popup surface shown on hover, title, label/value rows, one what-to-do line and a settings pointer as text; no actions.
6. (slice 3) **Read-only tempo field**: item 7's frame, the lock glyph and no drag; the icon table gains `lock` (read-only tempo, 10, `ink.arrow`) and a second `triangle-alert` use (inside a toggle, 11, `text`).

Both icons are already in `crates/ui-studio/assets/icons/` (`lock.svg`, `triangle-alert.svg`); no new icon is needed.

### Decided by delegation; the maintainer may overturn

- Settings layout A: sync on each device's rows, the Learn block below the output group, sync rows applying at once and disabled with a hover reason while not `exclusive_ok`; unavailable controls hidden rather than drawn disabled.
- The activation order: output activation (1e) before input following (1f).
- The plain wordings of item 1, entry 4 (the three output texts).
- Following off keeps the device's transport-button path: EXT off means transit is the transport authority, not "ignore this device"; Transport buttons off is the one way to ignore its messages.
- Resync is refused throughout Rendering and its settlement; it is allowed during ordinary playback and recording without `exclusive_ok`.
- A stored request for a mode a later build makes available is not followed until EXT or `midi.sync_follow` after the upgrade; a restored following value, and a reconnected source, resume following through a new guard and cutoff.
- Guard settlement shown in the routes (`blocked`) rather than in the state; the limit counted on configured sending outputs; a port waiting for a slot and a port that failed to open left outside the guard set with their own captions; the fault card and Resync hidden while a port is not served, the fault kept outside the slot (judging round 2's rulings and recommendations, adopted).
- Transition completion by guard revision: a transition ends only at the acknowledgment of the latest revision, never by the configurations' contents becoming equal; failed-open ports retried by the existing poll only; waiting ports hosted in stored order (judging round 3's rulings, adopted).

### Choices this amendment made where the sources were silent (to judge)

Rulings of judging round 1 in brackets.

1. `following` is stored as the mode it was switched on for, persisted across launches, absent reads off; it changes only by an explicit act or with an explicit input mode choice (item 3, rules 3 to 5). [Change: resolved by item 3.]
2. Following off routes the source's transport messages through the button path, subject to the Transport buttons switch and same-device suspension. [Accept.]
3. EXT is shown with a triangle in `ambiguous` and unlit in `unavailable`. [Accept.]
4. Click refusal order: ambiguity, unavailability, `exclusive_ok`; a successful click shows no status line. [Accept.]
5. The command names, parameters, reply fields and new texts of item 4; `clock: false` refused before slice 2. [Change: resolved by item 4.]
6. Resync needs no `exclusive_ok`, is refused during Rendering, and its success means an admitted request. [Change: resolved by item 4.]
7. Output rows list the current backend only (other backends through the commands); two ports with one name read `<name> · port <n>`. [Accept.]
8. The captions, sync source line, pane texts, the Continue added to the following text, the "Following and sending" title rule, and the 76-point delay field. [Change: resolved by items 5 and 6.]
9. EXT sits after the meter field; its width is fixed. [Accept.]
10. The real-time render and offline export refusal texts, on the effective source. [Change: resolved by items 6 and 7.]
11. Item 7's slice 3 looks and texts (provisional until slice 3's amendment). [Change: resolved by item 7.]
12. New in revision 1: the capacity refusal and caption, the served-ports rule (connected ports only), the `pending` state and its texts, the message route, the inputs listed for repair, the Resync failure texts and outcomes, and the not-exclusive reason by cause. [Partly changed: resolved by revision 2, below.]
13. New in revision 2: guard configurations (requested and in force) and the `blocked` and `disconnected` routes; `pending` only for a source becoming effective; the limit on configured sending outputs, slot retention while a Stop is owed and deferred hosting; present, open and lease-ready ports, with a failed-open port outside the guard set and retried as any used port without a handle (every port poll); per-port fault records outside the slots; the Resync worker-side order, the render fence, `last_resync` as history; the preservation of any stored `following` value.
14. New in revision 3: guard revisions (a transition is unresolved until the latest revision's acknowledgment; a superseded acknowledgment settles nothing; the empty configuration in force before the first acknowledgment) and affected ports over every unacknowledged revision; the route table as the only route derivation, its examples read from it.

### Open points

1. Round 2's two open points are ruled and applied: a fault of a port that is not served is kept, its card and Resync hidden, and shown again with the same identity when the port is served again (item 2 rule 6, item 5); a known absent MIDI output reads **Not sending: MIDI output is not running.** and a merely absent status **Not sending: waiting for MIDI output.** (item 5, rows 4 and 5).
2. Round 3 accepted round 2's other two points, now decided: a present port whose open failed is retried only by the worker's existing retry of used ports without a handle (every port poll), which covers its reconnection and the next configuration change; an explicit Resync of that row is not a retry (it is refused, item 4 check 7), because a Resync recovers an acknowledged sync fault and nothing else. Waiting ports take free slots in stored order, re-evaluated whenever a slot frees, and a draining port whose Stop failed frees its slot as one whose Stop was sent does (item 2 rule 6); no other ordering.

No point is open.

### Judging round 1: responses

| Finding | Accepted or refuted with evidence | Where resolved |
|---|---|---|
| 1. Reconcile stored mode, stored following, effective following and Internal mode with the retained ADR | Accepted. | Item 1, entry 8 (the predicates replaced by the effective source); item 3, rule 2. |
| 2. Following transaction rules: ambiguity, delay edits, source-selection side effects, capability restoration | Accepted. | Item 3, rules 3 to 9: automatic changes only with an explicit input mode choice; delay and output edits never change following; stored mode makes the upgrade policy decidable. |
| 3. One shared state derivation; truthful presentation for buttons off, pending guards, missing ports, unavailable modes | Accepted. | Item 3, rule 2 (states, precedence, routes); item 5 input captions; item 6 looks and pane rows for `pending` and route `ignored`. |
| 4. Command no-op, duplicate entries, replies, refusals | Accepted. | Item 4: setters without a change, the entries each call reads and writes, the reply fields, the refusal order with capacity and the not-exclusive reason by cause. |
| 5. Resync admission, readiness, stale requests; Rendering | Accepted; recommendation adopted. | Item 4, `midi.sync_resync`: fault identity from what the worker publishes today, checks and texts, worker revalidation, outcomes, and what 1e adds to the code. |
| 6. Output status and capacity | Accepted. Code fact found while resolving it: the worker applies a guard acknowledgment only once every given Transport port holds a lease, so a disconnected port must not be served. | Item 2, rule 6; item 5's output caption table (rows 3, 4 and 6). |
| 7. Strings, render predicate, hardware instruction, the v0.8.0 gate | Accepted, including the optional plainer texts. | Item 1, entry 4; item 5 captions and help; item 6 render refusal; item 9, 1e.6 and the 1f qualifications; item 2, rule 4. |
| 8. Per-installment tests and inherited closure gates | Accepted. | Item 8: the 1e and 1f additions and the table assigning every inherited gate to an installment. |

### Judging round 2: responses

| Finding | Accepted or refuted with evidence | Where resolved |
|---|---|---|
| 1. Guard settlement against the seven states; routes from the acknowledged and draining guard; the missing port's route | Accepted. The states stay static; settlement shows in the routes. | Item 3, rule 2: guard configurations (requested, in force), the route table with `blocked` (renamed from `held`) and a non-operational `disconnected`, the routes each state's source can have, draining outputs; rule 6: `pending` only for a source becoming effective. |
| 2. Same-mode selection against the upgrade instruction; preservation through downgrade saves | Accepted. | Item 3, rule 9 (EXT or `midi.sync_follow` only; re-choosing keeps following); rule 1 (any stored value kept through every save, never failing the container; older builds keep it as unknown). |
| 3. Resync ordering, identity, admission, reconnect, render boundary, outcome visibility | Accepted. Code fact: `Sender::resync` starts with `check_loss`, so the comparison is placed inside that call after it. | Item 4: identity of three parts compared everywhere; checks 5 to 10 (known absence before waiting, `not served` mapped); the worker-side order (stale, inactive, uncertain, recovered); the render fence; `last_resync` as history. |
| 4. Failed-open and lease-unavailable ports | Accepted. Code facts: `sync_claim` waits for a lease on every port with Transport on, and `guard_settled` activates every such port. | Item 2, rule 6 (present, open, lease-ready; open-only guard set and wait; activation only of the acknowledged set; retry); item 5, row 6; item 4, check 7. |
| 5. Slot retirement, deferred admission, fault history, non-repeating identities | Accepted, with the limit named a limit on configured sending outputs. Code fact: `sync_outputs` skips a failed `add_port` silently. | Item 2, rule 6 (slots held while a Stop is owed, waiting ports hosted when a slot frees, records outside the slots); item 5, row 5 and the hidden card while not served. |
| 6. Contradictory gate cases; deterministic coverage | Accepted. | Item 8: acknowledgment ends `pending`; session replacement with a retained and a new Player; a disconnected configured sending output and a separate failed-open port; downgrade, save, upgrade; draining routes; slot reuse with stale requests; loss between validation and recovery. |
| 7. State, readiness, mode and status texts | Accepted. | Item 3, rule 11; item 4, check 6; item 5, the sync source line with `<mode>`, the fault text **MIDI sync fault: resync required**; item 6, the pane's Mode column. |

### Judging round 3: responses

| Finding | Accepted or refuted with evidence | Where resolved |
|---|---|---|
| 1. Draining removal: the route table says `blocked` between the removal request and its acknowledgment, the prose and a test said `suspended` throughout | Accepted; the table kept as the only route derivation. | Item 3, rule 2: the examples read from the table (`suspended` while the output is in both guard sets, `blocked` from the request without it until its acknowledgment, then `buttons`, also after a failed Stop); item 8, the 1e routes test. |
| 2. Off, on, off before the first acknowledgment returns the configurations to equal contents, so the former source was no longer held | Accepted. Code fact: the sender's guard request revision (`Sender::guard_revision`, scoped by worker instance) rises on every guard set change and `Sender::guard_settled` ignores any revision but the current one; `Buttons::guard_revision` counts acknowledgments, not requests. | Item 3, rule 2: guard revisions, the configuration in force defined by the latest revision's acknowledgment, superseded acknowledgments settling nothing, affected ports over every unacknowledged revision; rules 6, 7 and 10; item 8, delayed-acknowledgment tests in 1e (an output on and off) and 1f (following on, off and off, on). |
| 3. The publication-loss test asserted no generation change, against section 5 | Accepted. | Item 8, Resync in the worker: the loss observed inside the Resync call advances the port's fault generation; the stale request causes no additional generation change and sends no recovery message. |
| Notes: a connected effective source in rule 10 and its test; the caption table's precedence | Accepted. | Item 3, rule 10; item 8, session replacement; item 5, the sentence before the output caption table. |
| Open points: failed-open retry by poll; stored-order slots | Accepted by the round; recorded as decided. | Open points; item 2, rule 6; decided by delegation. |

## Amendment 2026-12-09: slice 2 clock-send policies

- **Status:** accepted by delegation, 2026-12-09, after two judging rounds of the text and four review rounds of the code; the choices listed at its end are the maintainer's to overturn. It records the policies slice 2 (the clock send) settled where the record is silent, the rulings that resolve its review, and the move of three slice-2 items to an installment 2b. Every entry names the question it answers, then the rule.

1. **Running spans.** Question: how does the callback publish the "applied transport spans" slice 2 schedules from, and when is one missing?

   Every applied record carries, with its host time, the fitted device clock map's host time per output frame (femtoseconds; zero without a presentation mapping) and the interval at which its publisher promises running spans (`span_frames`, a tenth of a second of output frames). While transit plays with a valid presentation mapping, the callback republishes the progression as a **span** record at the first block boundary at least that interval after its last record, unless another record is published at that boundary. A span goes to the sender lanes only; the lifecycle's evidence ledger sees its publication identity as skipped, never as a loss.

   A span whose progression is a run's own (the same transport epoch, rates, speed, loop, plan and compensation, at or after the run's anchor in the same lap) becomes that run's anchor: it times every crossing of the run not yet sent, before its own position as well as after it (the same linear progression through a newer fit). A correction therefore reaches the next tick whatever the lag between a span's arrival and the crossings it times (output latency plus compensation plus output delay). It ends no run and plans nothing.

   This replaces, for running clock, section 5's model of admitted ticks with immutable deadlines ("Each port retains ... the last admitted tick's immutable deadline and local period"; "Never retime already queued ticks when a later span changes its map"): the sender queues no timed tick. A crossing is admitted when it is sent; until then it belongs to its run and a span may retime it. A sent tick is never retimed or replayed, and the spacing bound ("each new deadline exceeds the previous admitted deadline by at least half the smaller of their two local tick periods") is checked against the last tick sent, except under item 3.

   A required running span is missing when a running tick's device frame lies more than four intervals past the newest record of any kind, plus the frames a negative output delay sends ahead; the port then faults (section 5's fault procedure: Stop for a Transport port, no catch-up). Four intervals cover device blocks up to three intervals long, since a span waits for a block boundary.

   **Added 2026-12-10 for ADR 0066.** Every crossing of a run that continues the run before it (a Tempo, Basis, speed or loop run, or an ADR 0066 bridge) is due at ADR 0066 section 6's clamped deadline, measured against the last tick sent: never earlier than half the smaller of the two local periods after it, and, while the run is ahead of its grid, never later than twice the larger; crossings a run sent ahead under a negative Delay stay sent and are counted toward the later record's run, so no tick is retimed and the count is kept. Item 4's next-tick rule still fixes the grid those deadlines are clamped to.

2. **Held tick.** Question: what does "minor lateness must not bunch otherwise ordered deadlines" do when a tick went late?

   A tick whose deadline keeps the spacing bound but would go less than half the smaller of the two local periods after the previous tick's actual send is held until then, instead of the port faulting. A tick a whole period late still faults (except under item 3; lateness counts from the deadline plus its run's constant lateness, item 3). A scheduled transport message whose deadline is at or after a held tick's deadline on the same port waits for that tick, so a held tick of a run never goes between the Stop that ends the run and the following Continue or Start. With the hold, a worker stall of just under one period no longer faults (half a period before).

3. **Late start with Clock on: the first Clock's gap and a bounded catch-up.** Question: what goes on the wire when a start sequence's first crossing has already passed, or is too close, when its Start or Continue goes out (a negative output delay larger than the output latency, or a late worker)? Section 5 says "Starting at song zero sends Start, then first Clock ... Reserve a preparation lead of `max(one tick period, 5 ms)` before that tick ... Prepare playback far enough ahead on a local start; an external start that arrives too late is sent in order and reported late, not silently backdated", "the underlying grid stays continuous, with no phase reset or catch-up burst", "With Clock disabled, omit F8 from every sequence but retain the transport ordering", and "A late backlog never bursts an unbounded train of catch-up ticks: if a tick is a whole tick period late, enter the port-fault procedure above and report missed ticks".

   - **Record lead.** In this amendment's items 3 and 10, its known limits and its delegated choices, "the output latency" stands for a record's lead at Delay 0: the output latency plus main's compensation (item 1's lag without the output delay), since every sender deadline includes that compensation. A negative Delay no larger than that lead is reached in full (except for the 5 ms gap below); the late amounts given are its excess plus 5 ms. The examples assume no compensation.
   - **Transport bytes.** They are those of the same start with Clock off: the start messages are sent in order and reported late. No tick of a run goes before that run's Start or Continue.
   - **The first Clock's gap.** The first Clock of every start sequence (an initial start, a restart at a locate or wrap, item 10, or a recovery) goes at least 5 ms, the preparation lead's minimum, after its Start or Continue's actual send. On schedule the full lead already separates them; when the message went late, the first Clock goes that much later and the catch-up below absorbs it. A receiver that needs no more than 5 ms after Start or Continue to prepare therefore counts the intended crossing as its first Clock (q=0, or the Song Position's crossing).
   - **Catch-up.** After a late start the run's ticks go in order from that first crossing, none skipped, each held at least half a period after the previous one by send time (a compressed tick), until a tick goes less than half a period late. While the run catches up, its ticks' deadline spacing to the tick before (for its first tick, an idle tick or the old lap's last tick at a restart) is not checked; the send-time hold keeps them apart. These ticks are flagged and counted late as any late send; the whole-period-late fault does not apply to them and still applies in steady state.
   - **The bound.** A run sends at most six compressed ticks (one sixteenth) to catch up. They absorb six times a period less half a period rounded up to a nanosecond (about three periods: 62.5 ms at 120 BPM). Lateness of the first tick beyond that stays with the run as a **constant lateness**: every later tick of the run is sent that long after its deadline, spaced normally. Continuations that take the run over (item 4, item 5) keep it, and a span re-anchors the run's deadlines (item 1) but never changes it. It is computed afresh at the first tick of each start sequence. A constant lateness that a worker stall caused carries through the Stop held behind its ticks into the next restart, and shrinks at each restart. These ticks are reported late, and the port counts the run and the amount (its latest constant lateness); it is not a fault. At a Stop the idle grid is seeded from the last running tick's instant including that lateness. Example: Delay -500 ms at 120 BPM with 10 ms of output latency: the first Clock goes 495 ms late, six compressed ticks absorb about 62.5 ms, and the device runs about 432.5 ms later than the Delay asks (about 67.5 ms ahead of Delay 0). A Song Position port is on time again from the next playing locate or wrap; a Pattern port restarts late at every playing locate and every loop pass (item 10) and takes the same constant lateness again each lap.
   - **Which runs.** The rule applies to any run whose first tick is late after its start message:
     - an initial start;
     - a Pattern restart at a playing locate or wrap (item 10): with a negative Delay beyond the output latency its boundary, and so its Start, is already past when its record arrives, so its first Clock is late, at every playing locate and every loop pass. Before this amendment's item 10, such a restart sent Start one lead before the earliest crossing it could still reach (a later q=0 for the pattern, and transport bytes different from Clock off).
     - a Pattern Resync or recovery while playing: its Start goes at once, and its first Clock is the first crossing at or after the origin of the latest record seen, which can be up to about one span interval (item 1) old. That first Clock can therefore be late by up to about that much, and takes this rule (at 120 BPM with 10 ms of output latency and Delay 0, up to about 95 ms: six compressed ticks and a constant lateness of up to about 32 ms). A follow-up changes the crossing chosen (Follow-ups).
     - a Song Position restart or recovery whose Continue went late at dispatch. A Song Position port's playing locate, wrap or recovery picks the earliest sixteenth whose lead fits after the Stop and the present (a counted preparation gap), before and after this amendment, so its first tick is reachable and the bound applies only when dispatch itself runs late.
     - Not to a Clock-only port, which sends no transport byte and starts at the first crossing that keeps the spacing bound (a counted gap).
   - **Overrides and bounds.**
     - Section 5's "no phase reset or catch-up burst" (line 538) and "never bursts an unbounded train of catch-up ticks" (lines 582 to 584) are bounded: a late start's catch-up is a burst of at most six compressed ticks.
     - The whole-period-late fault of section 5 (lines 582 to 584) does not apply to those ticks, nor to a run's constant lateness.
     - Section 5's "Prepare playback far enough ahead on a local start" (line 528) is not yet built. Installment 2b (item 9) prepares local playback ahead on a local start, so the first crossing of a local start with a negative Delay is reachable and the full Delay is honored. The same preparation covers loop wraps and playing locates (a wrap is as predictable as a local start), so the full negative Delay is honored at a Pattern restart too, which then keeps only item 10's 5 ms. Until then the bounded catch-up and the constant lateness are the interim behavior. After 2b this rule still applies to a late worker, to recoveries and to an external start that arrives too late.
     - **Added 2026-12-10 for ADR 0066:** a run in recovery after a tempo change takes section 5's exception to the whole-period-late fault (stated after section 5's late-backlog sentence): lateness from each crossing's mandated deadline.

4. **Tempo edits while the clock runs.** Question: what does "ordinary tempo edits use the next-tick rule above" mean for running clock, where transit keeps the sample position across a tempo edit and so moves the musical position under the playhead?

   A Basis, speed or loop record continues the clock under its own anchor by the next-tick rule: the first crossing of the clock so far at or after the record's position keeps its session position, and so its deadline, and the record's tempo map applies from it. The crossings after it are numbered on from the receiver's count: crossing `k` is the map's model tick `40 k + D`, `E` session samples later, with `D` the whole ticks and `E` the remainder (under one tick) that keep that next crossing in place; both are zero when the map did not move there. A tempo change in the new map therefore takes effect up to `E` samples (under one model tick) from its own sample position. A map revision faults only by the spacing rule of section 5 (each new deadline at least half the smaller local period after the previous admitted one, through the respective presentation maps); a tempo nudge, a large slowdown or a large speed-up never does. What the receiver sees: a continuous clock whose period changes at the next tick; no gap, no bunch, no Stop. A receiver that counts song position keeps counting from where it was, so after an edit before the playhead its position differs from transit's moved musical position by that move (the move is the time from the edited tempo event to the playhead times the tempo change: a 1 BPM nudge of a session's only tempo, 20 s into playback, moves it by a third of a quarter, 8 clocks; a 0.1 BPM nudge by 0.8 clock; 120 to 60 BPM by 20 quarters) until the next locate, loop wrap or start realigns it. An edit after the playhead changes nothing before it.

5. **A record with no presentation mapping while the clock runs.** Question: what happens when the presentation mapping lapses during playback (a Basis record without host time)? Section 5 says "Loss of a valid presentation map is labeled approximate and disqualifies a timing benchmark, as it does for note output", and "An unexpected reset, missing bridge, expired fit or spacing violation uses that fault rule".

   The clock continues through the last valid mapping of the run before it: the record's frame is mapped through that run's host time and time per frame (the same device clock fit, extrapolated), and the ticks it times are counted as approximate. The next record with a mapping takes over by item 4's rule (the spacing rule applies to the jump the extrapolation's error makes). While the mapping stays lost no span arrives, so item 1's reach ends the approximate stretch with a visible fault four intervals after the last record; a lapse shorter than that resumes on the next valid record with correct spacing. A record with no mapping and no earlier mapping to borrow faults the port. A run that cannot time a tick is never kept: it would hold every later run back while the port still reads Running.

6. **Records closer together than the record lead.** Question: what happens to crossings between two records that both arrive before the clock reaches the first?

   A port keeps up to eight runs in order (the current one and those of later records behind it); a record trims every run at its own frame instead of discarding the runs behind the current one, so each record keeps its crossings up to the next. **Added 2026-12-10 for ADR 0066 (replacing the counted gap and its cost):** A record that would make a ninth drops the newest run queued before it, but not its clocks: ADR 0066 section 6 counts the crossings that run would still have sent before the record's frame, under its own progression, and sends that many as an evenly spaced bridge before the record's own run, so the receiver's count does not fall behind. That takes about eight records inside one record lead, for example a continuous tempo drag that adopts plans faster than eight per output latency plus compensation plus output delay.

7. **Clock-only ports and the lease.** Question: may a Clock-only port, which is outside the button guard set, start sending before the worker holds its endpoint lease?

   No: an open Clock-only port waits for its lease before the guard acknowledgment is applied, as a guarded port does; a send without a lease would otherwise be a false fault during a device reopen. A Clock-only port whose lease another live worker keeps also keeps the guarded ports pending, as a guarded port does.

8. **The hold of a reconnected output.** Question: how does the worker tell a reconnection (held silent until a fresh start, section 6) from a port turned off while its device was gone and turned on after it returned (an initial open)?

   Control hands the worker, with the served outputs, the configured sending outputs whose device is not connected (effective Transport or Clock on). A port's reconnection hold lasts only while it is listed so; the rule that builds both lists lives below the interface crate, so another front end can drive the sender with the same data.

9. **Installment 2b.** Question: which slice-2 work of the record follows the clock send as its own installment?

   Three slice-2 items move from slice 2 to an installment **2b**, built immediately after slice 2 and gated by it: the device-frame (D) anchor of the idle grid while an audio stream is open and advancing (section 5, "With an open, advancing audio stream anchor the grid to consumed device frames D"); the audio-device open and close handovers ("Audio-device handover"); and idle-to-Start continuity ("From idle, choose a future crossing on the existing grid ... running spans then take over the same grid"). Idle-to-Start continuity includes preparing local playback far enough ahead on a local start ("Prepare playback far enough ahead on a local start"), which also honors a negative output delay in full (item 3). That local-start preparation includes preparing loop wraps and playing locates ahead (a wrap is as predictable as a local start), so the full negative Delay is honored at wraps too, and a Pattern restart there is no longer late beyond item 10's 5 ms. Slice 2's gate items "idle-to-Start continuity" and "device open/close handover" move to 2b's gate. Until 2b, the idle grid runs in host time (H) with no handover, and a start from idle takes its first running crossing from the applied record. The audible cost: at the switch from idle to running one interval is longer than a period, at most one preparation lead plus one period (between one and two periods at 500 BPM and below; for a Clock-only port up to a running period plus an idle period); it is never shorter than a period (except under item 3: after a late start the first running tick can follow an idle tick by half a period), so it never bunches or faults, and Start resets the receiver's song position anyway. Opening or closing the audio device while stopped leaves the idle clock on host time.

10. **A playing locate or loop wrap with Clock on.** Question: section 5 requires both "Stop is due at the jump boundary, never early enough to truncate the old lap" and a preparation lead before the first Clock, "with the first F8 representing q=0". Which gives when a jump lands on a clock crossing, for a receiver that takes the first Clock after Start as its q=0?

   The transport bytes at the jump are those of Clock off, as slice 1 schedules them:
   - **Song Position port:** FC at the jump boundary, then F2 with the earliest representable sixteenth whose full lead fits after the Stop, and FB, both a lead before that sixteenth's deadline.
   - **Pattern port:** FC and FA, both at the jump boundary (or both at once when the boundary is past).

   With Clock on, the same bytes go at the same deadlines; the only additions are F8:
   - every crossing of the old lap before the jump, all before the FC (a held one included, item 2), so no lap is cut short;
   - then the new run's crossings from its first: the chosen sixteenth's crossing (Song Position) or the first crossing at or after the new position (Pattern, the pattern's q=0), at its own deadline but at least 5 ms after the FB or FA's actual send (item 3).

   The new run's first F8 is also held at least half a period after the old lap's last F8 by send time (item 2). Its deadline's spacing to that F8 is not checked: the receiver was stopped and restarted between them, and a jump can land just after an old crossing.

   When a Pattern jump lands on a crossing and its boundary is still ahead when its record arrives, its first F8 goes 5 ms late, once per jump. At 250 BPM and below (a period of at least 10 ms) the next F8 is back on the grid. Above that a few ticks are held half a period apart and catch up (item 3).

   With a negative Delay beyond the output latency the boundary is already past when the record arrives, so the FC and FA go at once, and every playing locate and every loop pass restarts late: the new run's first F8 goes up to |Delay| minus the output latency plus 5 ms late (about that when the jump lands on a crossing), the run catches up within item 3's bound, and beyond the bound item 3's constant lateness returns on every lap. Example: Delay -20 ms with 5 ms of output latency at 120 BPM: every lap's first F8 goes 20 ms late, about where Delay 0 would put it, one compressed tick follows, and the next is on its deadline. Installment 2b prepares wraps and playing locates ahead (item 9), which leaves only the 5 ms. A Song Position port's restart picks a reachable sixteenth (item 3), so it is on time from the next locate or wrap.

   Either way the receiver's q=0 is the intended crossing on every lap.

   **Added 2026-12-10 for ADR 0066.** A Start, Locate, Wrap or Stop record ends every run at its frame, whether or not that run has sent a tick; only a run whose transport start is unsent is canceled whole. The ended run's crossings before the record's frame, and any ADR 0066 bridge clocks it carries, are sent before the record's own transport bytes, which wait behind them as behind a held tick.

### Known limits

- With a Delay below minus the output latency, the interval between the old lap's last Clock and the new lap's first is longer than a period at each playing locate or loop pass (about 83 ms at -500 ms and 120 BPM): a tempo-estimating device sees one long interval per lap. 2b's preparation of wraps and locates removes it.
- With a constant lateness in place, a missing span (item 1) is detected that much later.
- A start held while its compensation is unmeasured (installment 1d) is scheduled from the record it was held from, so its first Clock can be late by about the time it was held; beyond item 3's bound that becomes the constant lateness.
- The late amount (late runs and the latest constant lateness) is counted, not yet shown; slice 4 shows it.

### Follow-ups

- A recovery picks the first crossing at least 5 ms out: a small code change for installment 2b, so a Pattern Resync or recovery while playing no longer starts from a crossing up to a span interval old (item 3).

### Decided by delegation; the maintainer may overturn

- Item 1: the span interval (a tenth of a second), spans to the sender lanes only, a span timing the crossings before its own position, and the missing-span reach of four intervals.
- Item 2: holding a slightly late tick (and the transport message after it) instead of faulting.
- Item 3: the late-start catch-up rule (coordinator ruling): same transport bytes as with Clock off, ticks from q=0 held half a period apart, no whole-period-late fault until caught up.
- Item 3: the first Clock of a start sequence at least 5 ms after its Start or Continue's actual send (the alternative: the full lead, `max(one tick period, 5 ms)`, which costs a pattern-style receiver one more compressed tick per late start and makes every Pattern restart on a crossing a whole period late).
- Item 3: the catch-up bound (coordinator ruling): at most six compressed ticks, the remainder kept as a constant lateness for the run, reported late, not a fault, until 2b prepares local starts, loop wraps and playing locates (the alternatives: fault the port beyond the bound, or skip to a reachable crossing, which changes a pattern-style receiver's q=0).
- Item 3: a Pattern Resync or recovery while playing restarts from the first crossing at or after the latest record's origin and takes the catch-up rule, until the follow-up (Follow-ups) picks a crossing at least 5 ms out.
- Item 4: the next-tick rule for running clock, accepting the receiver's count offset after an edit before the playhead (the alternative: treat such an edit as a jump, Stop, Song Position and Continue for a Song Position port).
- Item 5: approximate continuation through the last valid mapping, bounded by the span reach (the alternative: fault at once).
- Item 6: eight runs per port and the counted gap beyond them.
- Item 7: the lease wait for Clock-only ports.
- Item 8: the list of configured sending outputs whose device is not connected deciding the reconnection hold (the record is silent on how a reconnection is told from an initial open).
- Item 9: the move of the D anchor, the handovers and idle-to-Start continuity (with local-start preparation, which includes preparing loop wraps and playing locates ahead) to installment 2b, with the stated cost.
- Item 10 (coordinator ruling): a Pattern restart's Start at the jump boundary with Clock on as with it off, its first Clock at its own crossing at least 5 ms after the Start. Options considered:
  - accept the offset: Start one lead before the earliest crossing whose lead fits after the Stop. On every lap of a loop whose wrap lands on a crossing, the pattern runs one clock behind transit (20.8 ms at 120 BPM), and the transport bytes depend on Clock.
  - restart at the next beat or bar crossing. It keeps the pattern's phase but silences the device for up to a beat or a bar after every wrap, dropping each lap's downbeat.
  - Start at the boundary with no lead (chosen, with the 5 ms hold on the first Clock). The bytes do not depend on Clock, the receiver's q=0 is the intended crossing, and no lap is cut short. Its cost is the first Clock up to 5 ms late once per jump; a receiver that needs more than 5 ms to prepare misses it and runs one clock behind, which is the first option's result for every receiver. Until 2b, with a negative Delay beyond the output latency, every playing locate and loop pass restarts up to |Delay| minus the output latency plus 5 ms late and catches up by item 3.

### Open points

None: the Pattern restart question is item 10.

## Amendment 2026-12-09 (2): sync output modes after Logic's documented MIDI clock modes

- **Status:** accepted 2026-12-09: the modes, the Pattern default, "nothing at a cycle wrap in Pattern" and the settings surface by the maintainer; the remaining choices by delegation after three judging rounds, listed at the end for the maintainer to overturn. The maintainer approved the surface of item 6 on 2026-12-09: the Mode menu with its four names and the Pattern default, the help text, and the caption **Waiting for the next bar line**.
- **Decision basis.** The maintainer decided on 2026-12-09: where Logic Pro documents how its MIDI clock output behaves, transit adopts that behavior for sync output. The standing rule is that workflow behavior follows what Ableton Live and Logic agree on. Both document a song style (Song Position and Continue for a start away from the top, Start at the top) and a pattern style (Start only, quantized: Live to the following bar, Logic to the pattern length), and both recommend the pattern style for drum machines and step sequencers. Live's manual says nothing about cycle (loop) wraps, so Logic's documented modes decide there. Where Logic's documentation leaves a case open, this amendment says so, chooses, and lists the choice as delegated. Pattern mode departs from Logic's documented pattern behavior where the principle above says so (item 4).
- **The default (maintainer direction, 2026-12-09, not delegated).** A new output's mode is **Pattern**. The maintainer expects most users' hardware, especially when playing live, to be pattern devices; some devices have a song or arranger mode, and following position there "could get interesting". The song modes stay a per-output choice for those devices. A live player who never opens the mode menu gets correct pattern behavior.
- **The principle the modes follow (maintainer, 2026-12-09).** In his words: "We have competing sequencers and we are only telling them all to either start or stop, we arent governing how much of their sequence to play". A pattern device is a peer sequencer on a shared clock: transit starts it, stops it and gives it tempo; transit does not reposition it or decide how much of its pattern plays. Only the song modes, chosen per output for a device with a song or arranger mode, tell a device where to be. This matters more once clips can be launched, where there is no single loop or position to follow.

### 1. Sources

What Logic documents (read 2026-12-09; quoted sparingly):

- Logic Pro for Mac, Project Settings > Synchronization > MIDI, the MIDI clock **Mode** pop-up menu ([Logic Pro 10.2.1 help, MIDI synchronization settings](https://help.apple.com/logicpro/mac/10.2.1/en.lproj/lgcp72142361.html); [Apple support article 102005, "Sync multiple MIDI devices to Logic Pro for Mac"](https://support.apple.com/en-us/102005)):
  - **Pattern - Quantized clock start based on pattern length**: "Sends a Start command to begin sequencer playback from the beginning of the pattern." The support article names a pattern length field ("with a pattern length of ... Bar(s)") under the menu.
  - **Song - SPP at Start only** (the support article spells it "Song - SPP at Play Start only"): "Sends a Song Position Pointer command only when you begin initial playback."
  - **Song - SPP at Play Start and Cycle Jump**: "Sends a Song Position Pointer command when you start playback and every time Cycle mode repeats."
  - **Song - SPP at Play Start and Stop/SPP/Continue at Cycle Jump**: "Sends a Start command if you begin playback at the start of your song. Otherwise, a Song Position Pointer and then a Continue command are sent to begin sequencer playback." The cycle-jump bytes are given by the name only.
  - A "Clock Start: at position" field ("the musical position at which the MIDI Clock output should start") and a "Delay transmission by" field (negative values transmit earlier).
- Logic Pro for iPad, Project Settings > Synchronization > MIDI Clock ([MIDI Clock Synchronization project settings](https://support.apple.com/guide/logicpro-ipad/lpip35aa9d6a/ipados)):
  - **Send Song Position Pointer**: clock "is sent with a Song Position Pointer and a Continue command to begin sequencer playback".
  - **Restart Clock at Pattern Start**: clock "is sent without a Song Position Pointer command, which is ideal for step sequencers" and drum machines in pattern mode; **Pattern Length (Bar)**, shown only in that mode. "When repositioning the playhead, MIDI clock restarts at the beginning of the next pattern."
  - "Every time you start playback, a Song Position Pointer (SPP) message is also sent. Because not all devices can process SPP, the MIDI system real-time Continue message is also sent. The exception is when you start at position 1 1 1 1. In this situation, the real-time Start message is sent."
- Live (for the agreement only): MIDI Clock Type Song sends Song Position and Continue "each time the play position changes"; Pattern "will only use Start messages, sent out at the start of the following bar" ([Live 12 manual, Routing and I/O](https://www.ableton.com/en/manual/routing-and-i-o/)).

**Not verifiable in Logic's documentation** (each is a case this amendment decides by delegation; see the list at its end): the exact bytes, order and timing of "Stop/SPP/Continue at Cycle Jump"; whether "SPP at Play Start and Cycle Jump" sends Song Position alone while the receiver runs, and where it falls relative to the clock; what Pattern mode sends at a cycle jump on the Mac (transit's Pattern rule there is the maintainer's direction, item 4); what any Mac mode sends at a playing locate that is not a cycle jump; whether Logic's Pattern restart at a reposition sends Stop first and whether clock runs while it waits for the next pattern; whether Stop is followed by anything; whether a stopped locate sends Song Position; whether "the start of your song" means bar 1, the project start or the Clock Start position; what Logic's pattern grid is anchored to; which crossing the first Clock after Song Position and Continue stands for; and any spacing between Song Position and Continue. Two pages disagree on one menu label ("SPP at Start only" against "SPP at Play Start only"); the meaning is the same.

What the research found for devices with a song or arranger mode: such devices typically honor Song Position only while stopped and ignore it while running (documented by one vendor for its song mode, reported by users for others). For them **Song: position at start** is the mode that helps: every start lands where transit starts. A cycle jump or playing locate is the case where no mode can help them, because a running device ignores the position and a Stop, Song Position, Continue sequence makes a device that ignores Song Position resume where it paused. Pattern-style devices that ignore Song Position are re-phased only by Start.

Hardware findings (the maintainer's test, 2026-12-09, a pattern-style hardware sequencer on one output with Transport and Clock on):

1. Song Position on locate on, start from stopped away from the top (Song Position then Continue): the receiver emitted a whole bar of its pattern's step events at once, held the last note for most of a bar, then ran its pattern exactly one sixteenth late.
2. Song Position on locate off, the same start (a plain Start): the receiver was in time.
3. Song Position on locate on, a cycle created while playing: the sounding note froze for about a quarter note at the wrap.

Reference observations (the maintainer, 2026-12-09, the same pattern-style hardware sequencer synced to Ableton Live, MIDI Clock Type Song, sync delay 0):

4. At an arrangement loop wrap Live kept the clock running, and the device's pattern ran straight through the loop point with no hiccup.
5. A start from a position that is not the top (in Song type: Song Position then Continue) produced on that device the same long held note it produced under transit.

Idle clock (the maintainer, 2026-12-09, by device class):

6. A sequencer set to choose its sync source automatically ran on its own clock until a Start arrived, and ignored idle clock.
7. Set to its external MIDI input, it took transit's tempo while transit was stopped, settling in about a second.
8. Under Live, with the automatic setting, its tempo display did not update while Live was stopped (whether Live was sending clock while stopped was not checked).

So idle clock (section 5) is confirmed useful on hardware for a device set to its external sync input; the user guide tells users to set the device to external sync rather than automatic.

Observed: those eight results. Conclusion from findings 1 and 5: the burst and the long held note are that receiver's own reaction to Song Position and Continue from any master, not a transit defect; that is the reason pattern-style devices default to Pattern. Finding 4 is the behavior Pattern mode adopts at a wrap (item 4). Inferred (hypothesis, not verified): finding 3 is the same receiver holding its note through the stopped gap of a Stop, Song Position, Continue sequence. Whether the one-sixteenth offset in finding 1 is transit's own defect is being hunted separately; this amendment sets the intended behavior that fix and later work must meet.

### 2. Terms

- **Top**: bar 1, session position zero (q = 0). Logic's "start of your song" and "position 1 1 1 1" map to it. Logic's Clock Start position field (and Logic for iPad's Bar Position field) is not adopted (delegated choice 9).
- **Crossing**: a 24-ppqn clock crossing `q_k = k/24` of section 5; sixteenth `n` is crossing `6n` (q = n/4).
- **Representable sixteenth**: a sixteenth `n` in `0..16383` (section 5).
- **Lead**: section 5's preparation lead, `max(one tick period, 5 ms)`.
- **Old run's last crossing**: at a wrap or a playing locate, the last crossing of the run being left that lies before the jump boundary (its F8 when Clock is on; its deadline alone when Clock is off).
- **First bar line playback reaches**: defined by item 4, rule 1a, on what playback reaches (wraps and locates included), with bar lines of the session's meter, before bar 1 included; the top is a bar line.

### 3. The output modes

Each output with Transport on has one **mode**. The four modes map one to one onto Logic's four Mac modes (Pattern with the departures of item 4):

| transit mode (stored value) | Logic for Mac | Logic for iPad |
|---|---|---|
| **Pattern** (`pattern`) | Pattern - Quantized clock start based on pattern length | Restart Clock at Pattern Start |
| **Song: position at start** (`song_at_start`) | Song - SPP at Start only | Send Song Position Pointer (start behavior) |
| **Song: position at start and at cycle jumps** (`song_at_cycle`) | Song - SPP at Play Start and Cycle Jump | none |
| **Song: Stop, position, Continue at cycle jumps** (`song_stop_at_cycle`) | Song - SPP at Play Start and Stop/SPP/Continue at Cycle Jump | none |

The messages, for a port with Transport on. FA is Start, FB Continue, FC Stop, F2 n Song Position naming sixteenth n, F8 Clock. "First F8" is the first running Clock of the new run, sent only when Clock is on; with Clock off every rule keeps its transport bytes and deadlines (section 5). A playing locate includes Park and Resume targets applied while playing. "Start from elsewhere" includes a start after a stopped locate and a Continue (resume) at the retained position.

| Case | Pattern | Song: position at start | Song: position at start and at cycle jumps | Song: Stop, position, Continue at cycle jumps |
|---|---|---|---|---|
| Start from the top | FA one lead before crossing 0; first F8 at crossing 0. [Logic: documented] | FA one lead before crossing 0; first F8 at crossing 0. [Logic: documented] | As song at start. | As song at start. |
| Start from elsewhere | FA one lead before the crossing of the first bar line playback reaches (item 4, rule 1a); first F8 there. The device waits stopped while transit plays. [Live: "at the start of the following bar", documented; Logic: quantized to the pattern; approved with the surface] | F2 n then FB, both one lead before crossing 6n (late and in order when the lead does not fit, item 5 rule 2); first F8 at 6n. [Logic: documented] | As song at start. | As song at start. |
| Stop | FC at the stop boundary, only to a device whose FA was sent (a pending FA is canceled instead); nothing after it. [delegated] | FC at the stop boundary, only to a device whose FA or FB was sent; nothing after it. [delegated] | As song at start. | As song at start. |
| Continue without a locate | As start from elsewhere: FA at the first bar line playback reaches. Pattern never sends FB. [delegated] | As start from elsewhere: F2 n, FB (a Song Position at every start away from the top). [Logic for iPad: documented] | As song at start. | As song at start. |
| Cycle wrap | Nothing; F8 runs on and the device's pattern runs straight through the wrap. [maintainer's direction; Live observed, finding 4] | Nothing; F8 runs on. The receiver's position runs past the cycle end. A wrap into the zone before bar 1 is the exception: 2026-12-05 sends FC there. [Logic: "only when you begin initial playback", documented] | F2 n alone (no FC, no FB), sent right after the old run's last crossing; first F8 at 6n. [Logic: documented by mode text; placement delegated] | FC right after the old run's last crossing; F2 n and FB right after FC; first F8 at 6n, at least 5 ms after FB (item 5, rule 6). [Logic: documented by mode name; placement delegated] |
| Playing locate | Nothing; F8 runs on from the new position. [delegated; departs from both Live's and Logic's documented pattern behavior] | Nothing; F8 runs on from the new position (the zone exception as at a wrap). [delegated] | As its cycle wrap, at the new position. [delegated] | As its cycle wrap, at the new position. [delegated] |

F8 across each case, with Clock on:

- **While transit plays, F8 runs on transit's crossings**, through every case above, with only these exceptions: none between FA and the first F8 of the run it starts (section 5); none between FC and FB in the Stop, position, Continue mode, and none between F2 and the first F8 in the position-at-cycle mode (the skipped crossings are a counted preparation gap, item 5). A Pattern receiver waiting for its FA gets transit's running F8 meanwhile; a stopped receiver counts no song position from them, and Start resets it on the next Clock (section 5's receiver contract).
- **While transit is stopped**, Idle clock alone decides (section 5): idle F8 after FC when it is on, none when it is off. The mode does not change idle behavior.
- **At a discontinuity with no transport byte** (Pattern and Song: position at start, at a wrap or a playing locate) the run continues; it is not a start sequence. The Wrap or Locate record becomes the run's anchor for the crossings after its position: the first new crossing is the first crossing at or after the new position, and spans of the new lap re-anchor the run as 2026-12-09 item 1 says. The run keeps its constant lateness (2026-12-09 item 3), and no compressed tick is sent. If, when the record is observed, a new crossing's deadline plus that lateness has passed, the run's constant lateness grows to the smallest amount that puts the first new crossing at least half a period after the previous F8 and not before the present; it is counted and reported as a constant lateness and is not a fault. The first new crossing goes at its deadline plus the run's constant lateness, and at least half a period after the previous F8 by send time (2026-12-09 item 2). Its deadline spacing to the previous F8 is not checked. That replaces, for this case only, section 5's fault on closer-spaced deadlines and 2026-12-09 item 2's condition that the deadline keep the spacing bound. What a receiver sees per lap, for a cycle `[a, b)` with the old run's last crossing `q_last < b` and the first new crossing `q_first >= a`: exactly N Clocks per lap, where N is the number of crossings in `[a, b)` (the same every lap), and one interval of `Δ = (b - q_last) + (q_first - a)` periods in place of one period, with `0 < Δ < 2`. When `Δ < 1/2`, it is one interval of half a period followed by one of `Δ + 1/2` periods. `Δ = 1` exactly when both `a` and `b` lie on crossings. The device keeps counting: a pattern device's pattern runs on (the principle); a song-at-start receiver's position is wrong after a jump, which is that mode's documented limit.
- 2026-12-09 items 3 and 10 keep their F8 rules for every start sequence above: every crossing of the old run before its FC is sent first, the first F8 goes at least 5 ms after its FA or FB's actual send, a late first F8 takes the bounded catch-up.

Before bar 1 and beyond Song Position's range the 2026-12-05 output rules take precedence for the three song modes: the receiver is held stopped (an FC goes at a wrap or a jump into the zone, also in Song: position at start), and on forward re-entry it is started by the song start sequence (F2 n, FB) at the earliest prepared sixteenth, whatever the song mode, because the receiver is stopped. Pattern keeps 2026-12-05 item 7: it may start a receiver before bar 1, at the first bar line playback reaches; playing into or out of the zone sends a running Pattern device nothing.

Clock-only ports send no transport byte, so the mode does not apply to them (section 5 and 2026-12-09 item 3).

Other cases, stated so that no builder infers them:

- **Tempo edits while playing**: 2026-12-09 item 4 stands in every mode. An edit before the playhead moves transit's musical position under the playhead while the receiver keeps counting, so the receiver's count is offset from transit's by that move (2026-12-09 item 4's example: a 1 BPM nudge 20 s into playback moves it by 8 clocks). In Pattern and Song: position at start nothing realigns the offset during play. A wrap or playing locate continues the run, and its first new crossing is back on transit's crossing grid (item 4's D and E do not carry across it), so only the part of the offset under one clock is dropped, as that lap's one interval. The whole clocks of the offset stay until the next Stop and Play: a Pattern device's pattern then runs that many clocks off transit's bar lines (8 clocks is a sixteenth and a third). Before this amendment a Pattern wrap's restart realigned it every lap. The two cycle-jump song modes realign at the next wrap or playing locate. An edit after the playhead changes nothing.
- **Real-time render**: an Internal real-time render (section 4) sends by the same per-mode rows. A render whose range starts away from a bar line starts a Pattern device only at the first bar line playback reaches, so the captured audio lacks that device until then (a known cost).
- **Following an external device**: followed Start, Continue, Song Position and Stop reach the outputs only as the transit events they cause (a start from the top or from elsewhere, a resume, a playing locate, a Stop) and take those rows. Nothing is forwarded.
- **Count-in**: the count-in is not transport playing (the applied count-in record precedes the applied start); the device starts with the record start under the rows above, so a Pattern device starts at the first bar line playback reaches after the count-in. Recording that starts mid-bar likewise gets the device from the next bar line.

### 4. Pattern mode: start, stop, tempo, nothing else

Logic documents a Start "from the beginning of the pattern", a quantized clock start "based on pattern length" (Mac), and on the iPad a restart "at the beginning of the next pattern" when the playhead is repositioned, with a pattern length in bars. It does not document a cycle jump in Pattern mode. Live documents Start only, "sent out at the start of the following bar".

transit, by the principle at the top of this amendment:

1. **Start from stopped.** From the top, FA one lead before crossing 0. From elsewhere, including a resume, FA one lead before the crossing of the first bar line playback reaches; the first F8 there. What the player gets when pressing Play mid-bar: transit plays at once, and the device waits stopped (receiving transit's running clock) until the next bar line, where its pattern starts at step 1. This follows Live's documented "start of the following bar" and keeps step 1 on a bar line. Approved by the maintainer with the surface of item 6; the alternative was FA at once (one lead before the first crossing at or after the position), which starts the device immediately with its step 1 off the bar line.

   1a. The pending Start goes at the first bar line that playback reaches after the start (or the recovery's present position), counting a cycle start or a locate target that is a bar line when a wrap or a playing locate lands there. Bar lines are those of the session's meter, before bar 1 included. A wrap or playing locate before the Start replans it from the new position by this rule, and sends nothing else. If a lap contains no bar line, the device stays stopped and receives running Clock (delegated; alternative: Start at the first crossing of the start position). A Stop, natural end, fault or session change before the Start cancels it; no FC is sent to a device that was not started. When the first bar line playback reaches is too close for the lead (the start position on it, or just before it), the Start is sent in order at once and reported late (2026-12-09 item 3, an initial start), so the device's step 1 stays on that bar line; a Start replanned by a wrap or a locate before the device started is an initial start for this rule. A recovery or Resync while playing takes the first bar line playback reaches whose full lead fits after the present.

   1b. **Waiting for the bar** is the port's state from an admitted Pattern start until its FA is sent. It is distinct from section 5's sixteenth wait (`WaitingForSixteenth`), whose caption it never shows. Its caption, approved by the maintainer with item 6: **Waiting for the next bar line** (a new row of the output caption table, after row 11).
2. **Stop.** FC at the stop boundary, to a started device only.
3. **Cycle wrap: nothing (the maintainer's direction, not delegated).** No transport byte; the clock continues and the device's pattern runs straight through the wrap, whether or not its length divides the cycle, as observed with Live (finding 4). transit never restarts a pattern device on its own.
4. **Playing locate: nothing (delegated).** No transport byte; the clock continues from the new position and the device's pattern runs on. This departs from both incumbents: Live documents Pattern as Start only, "at the start of the following bar", which covers a jump while playing, and Logic for iPad documents a restart "at the beginning of the next pattern" when the playhead is repositioned. The reason is the maintainer's principle: transit does not decide where a pattern device's pattern restarts. The alternative was the incumbents' behavior: Stop at the locate and Start at the next bar or pattern boundary, which silences the device until then.
5. Stop and Start therefore go to a pattern device for the user's own Stop and Play and for transit's own stopping events (a natural end, a session replacement, a port disabled, a render's Stop, a fault's Stop and its recovery's Start, sections 4 and 5), never for a wrap or a locate.

**Later, not decided** (ideas only, not designed here): a per-output pattern length setting (Logic's documented field); an explicit "restart device" command the player triggers, quantized to a bar, which would also fit clip launching.

### 5. The start rule and the song start sequence

1. **Start at the top, otherwise Song Position then Continue.** In every song mode a start from stopped at the top sends FA; any other start from stopped, including a resume at the retained position, sends F2 n then FB. This adopts Logic's documented "every time you start playback" rule and replaces section 5's resume without Song Position.
2. **Which sixteenth.** A start from stopped on a representable sixteenth uses that sixteenth; when its lead does not fit, F2 and FB are sent in order at once and the run is late (2026-12-09 item 3). A start from stopped between sixteenths, a resume at a retained position between sixteenths, and every recovery use the earliest representable sixteenth at or after the position whose full lead fits before its crossing's deadline (section 5's waiting rule); the receiver stays stopped until then. A restart at a wrap or a playing locate follows rule 6.
3. **What the bytes stand for.** F2 n names the musical position q = n/4 quarters from bar 1, the position at crossing 6n. The first F8 after FB stands for crossing 6n itself: it is the Clock on which a receiver that honors the position plays what lies at q = n/4 (the MIDI 1.0 rule, as transcribed: a receiver continues from the song position when the next Timing Clock arrives). A receiver that ignores Song Position and merely resumes (or restarts) on FB resumes on that same Clock, which falls on a sixteenth of transit's grid, so it is in time with the grid even though its pattern phase is its own. Six F8 later the receiver is at sixteenth n + 1.
4. **Spacing.** The MIDI specification expects Song Position only while the receiver is stopped. At a start from stopped it is; F2 and FB go in that order with the same deadline (FB no earlier than F2's actual send), one lead before crossing 6n, and the first F8 at 6n at least 5 ms after FB's actual send (2026-12-09 item 3). No time is reserved between F2 and FB: Continue only arms the receiver, which counts the clocks that arrive while it locates, so its locate time is the interval from FB to the first F8 (delegated; a future per-output locate delay would lengthen that interval, not add an F2-to-FB gap).
5. **Stopped locates send nothing.** Logic ties Song Position to a play start and to a cycle jump; a stopped locate sends no F2 in any mode, and the next start carries the position (delegated). This replaces section 5's stopped Song Position; the 2026-12-07 reset fence (item 3) then guards no message and stays as written for its remaining queued work, if any.
6. **Song position at cycle jumps.** At a wrap or playing locate, the position-at-cycle mode sends F2 n right after the old run's last crossing (or at once when that has passed when the jump is observed), with `n` the earliest representable sixteenth at or after the new position whose crossing's deadline is at least 5 ms after F2's actual send; F8 crossings before 6n are not sent (a counted gap, at most a sixteenth plus the 5 ms when the record is observed in time). A receiver that ignores Song Position while running counts those skipped clocks as missing: up to five clocks per wrap when the cycle start is off a sixteenth, and six when the 5 ms does not fit; the mode exists for receivers that honor the position. The Stop, position, Continue mode sends FC right after the old run's last crossing (or at once when that has passed when the jump is observed), then F2 n and FB right after FC, with `n` the earliest representable sixteenth at or after the new position whose crossing's deadline is at least 5 ms after FB's actual send; the first F8 goes at 6n (2026-12-09 item 3's 5 ms rule). On a wrap whose ends both lie on crossings and whose cycle start is a sixteenth, observed before the old run's last crossing, the new crossing 6n comes one period after that crossing; when a period exceeds 5 ms plus the send time of FC, F2 and FB (five bytes), `n` is the cycle start and the receiver loses no sixteenth and no clock, so a receiver that ignores Song Position and pauses on FC also stays in phase. At a shorter period (about 500 BPM and above), or when the cycle start or the locate target is off a sixteenth or off a crossing, or when the jump is observed late, `n` is the next sixteenth that qualifies and the crossings before it are a counted gap.

The FC placement right after the old run's last crossing (instead of at the jump boundary) truncates nothing a receiver plays, because a receiver advances only on Clock; it can end a sounding note up to one tick period early on a receiver that releases notes on Stop (delegated). F2 and FB right after FC replace section 5's preparation lead for this mode's restarts at a wrap or a playing locate: the receiver's preparation time is the interval from FB to the first F8, at least 5 ms, as 2026-12-09 item 10 already gives a Pattern restart.

### 6. The settings surface (approved by the maintainer, 2026-12-09)

The checkbox **Song Position on locate** is replaced by a **Mode** menu per output. Text mockup of an output block (slice 2 ordering; while Clock and Idle clock are hidden, they are simply absent):

```text
Send sync to MIDI devices

  Output A
  [x] Clock   [x] Transport   Mode [ Pattern                                v ]   [x] Idle clock   Delay [   0.0 ms ]
  Waiting for the next bar line                    (only while a Pattern start waits, item 4 rule 1b)

  Output B
  [ ] Clock   [x] Transport   Mode [ Song: position at start                v ]   [ ] Idle clock   Delay [   0.0 ms ]
```

The menu, opened:

```text
  Pattern
  Song: position at start
  Song: position at start and at cycle jumps
  Song: Stop, position, Continue at cycle jumps
```

- **Default for a new output: Pattern** (the maintainer's direction, above). A player who switches on Transport and never touches Mode gets pattern behavior: the device starts on the next bar line when transit plays, stops when it stops, follows its tempo, and its pattern runs through cycle jumps and locates.
- **Availability.** The menu follows 2026-12-07 (2) item 5's availability rule for output controls: while `exclusive_ok` is false it is disabled and its hover is the not-exclusive reason. While Transport is off it is disabled, showing its stored value, with the hover **Turn on Transport to choose how the device follows transit.** (replaces **Turn on Transport to send Song Position.**). When both apply, the not-exclusive reason is shown.
- **Help entry** `transport.sync_out_mode`, name **Mode**, text: **How the device follows transit. Pattern starts and stops the device and gives it tempo; its pattern plays on through cycle jumps and locates, and after Play mid-bar the device starts at the next bar line. It suits drum machines, grooveboxes, step sequencers and live playing. Pick a Song mode only for a device with a song or arranger mode that should start where transit starts.** (replaces `transport.sync_out_song_position`).
- **Menu item hovers**: Pattern, **Starts on the next bar line and stops with transit. No song position; the pattern plays on through cycle jumps and locates.**; Song: position at start, **Song position each time transit starts. Nothing at cycle jumps or locates while playing.**; Song: position at start and at cycle jumps, **Song position each time transit starts and at every cycle jump or locate, without stopping the device.**; Song: Stop, position, Continue at cycle jumps, **Song position each time transit starts; at every cycle jump or locate the device is stopped, moved and continued.**
- **Captions**: caption row 12 (**Restarts the device's pattern; does not send song position.**) is removed (in M1, item 9); the menu shows the mode. Rows 1 to 11 stand, and the new row **Waiting for the next bar line** follows row 11 (item 4, rule 1b). No caption is added for the song modes.
- **Other help entries** (M4): `transport.sync_out_transport` reads **Sends Start and Stop to this device (and, in a Song mode, Continue and song position), so it plays and stops with transit. Off by default. Can be on for up to 16 outputs.**; `transport.sync_resync` reads **After a sync fault, starts this device again with transit: in a Song mode at transit's position, in Pattern at the next bar line. While transit is stopped it does not start the device; the device starts with transit's next start.**
- **Commands**: `midi.sync_output {port, transport?, mode?: "pattern"|"song_at_start"|"song_at_cycle"|"song_stop_at_cycle", clock?, idle_clock?, delay_ms?}`; `song_position` is no longer a parameter and a call naming it is refused with the existing `bad parameters for ...` text. The reply's output entry carries `mode` in place of `song_position`, and `effective.mode` (null when Transport is not effective) in place of `effective.song_position`. `docs/control-protocol.md` changes in the same commit.

The recommended default is Pattern because the research says pattern-style devices ignore or mishandle Song Position, today's hardware tests show a pattern-style device mishandling Song Position and Continue from transit and from Live alike (findings 1 and 5) and in time with a plain Start, and the maintainer expects pattern devices to be the common case, live above all.

### 7. What this amendment replaces

1. **Delegated ruling 2 on #733** (after a locate or cycle wrap during play, Stop goes out at the boundary and the receiver rejoins at the earliest sixteenth that leaves room for preparation) is replaced by the per-mode rows of item 3: it survives only in the Stop, position, Continue mode, with its Stop moved to right after the old run's last crossing and F2 and FB right after the Stop (item 5, rule 6), and in the song modes' start sequence after a hold (zone re-entry, recovery).
2. **2026-12-09 item 10** (a playing locate or loop wrap with Clock on): its Song Position bullet is replaced by item 5, rule 6, for the Stop, position, Continue mode; its Pattern bullet (FC and FA at the jump boundary) no longer applies in Pattern mode: a Pattern port sends no transport byte at a wrap or a playing locate (item 4). Its F8 rules stand for every start sequence.
3. **2026-12-09, the other Pattern texts.** Item 3's example sentence beginning "a Pattern port restarts late", its "Which runs" second and third bullets, item 9's sentence on a Pattern restart, the first Known limits bullet, its Follow-ups entry on a Pattern Resync or recovery, and the item 10 entry and the Pattern Resync entry of its delegated list no longer apply to Pattern; a Pattern port sends no Start at a wrap or a playing locate, a Pattern wrap or locate is a continuation (item 3, "At a discontinuity with no transport byte"), and its recovery is item 4's (rule 1a: the first bar line playback reaches whose full lead fits after the present). 2026-12-09 item 3's fourth "Which runs" bullet, for a wrap or playing locate, reads as item 5, rule 6; for a recovery it stands. 2026-12-09 item 4's "until the next locate, loop wrap or start realigns it" reads, for Pattern and Song: position at start, "until the next start; a wrap or playing locate drops only the part under one clock".
4. **Overrides of the spacing rules.** For a Pattern or Song: position at start wrap or playing locate only, section 5's fault on "Equal, reversed or more closely spaced deadlines", 2026-12-09 item 1's spacing bound against the last tick sent, and 2026-12-09 item 2's condition that a held tick's deadline keep the spacing bound do not apply to the first new crossing (item 3); the send-time hold of half a period does. 2026-12-09 item 3's rule that the constant lateness "is computed afresh at the first tick of each start sequence" does not apply there either, because the run continues.
5. **Section 5**, each replaced as stated, everything else of section 5 kept:
   - "and **Song Position on locate**, default on when Transport is enabled (inactive otherwise)" reads "and a **Mode** (Pattern, Song: position at start, Song: position at start and at cycle jumps, Song: Stop, position, Continue at cycle jumps), default Pattern, effective only when Transport is on (2026-12-09 (2) amendment)".
   - "with Song Position either on (Song) or off (Pattern)" reads "in every mode".
   - Recovery: "with Transport and Song Position enabled send Stop (unless already successfully sent), SPP, Continue, then Clock ... With Song Position disabled use Stop/Start and show Pattern restart." reads: in a song mode send Stop (unless already sent), then the song start sequence of item 5; in Pattern send Stop (unless already sent), then Start at the first bar line playback reaches whose full lead fits after the present (item 4, rule 1a). No Pattern restart caption is shown.
   - "Resume without a locate sends **Continue, then Clock**" reads: Pattern sends Start at the first bar line playback reaches; the song modes send the song start sequence (item 5, rule 1). "At a normal Continue with no locate, retained sub-sixteenth state needs no SPP." is replaced by item 5, rule 2.
   - "A representable stopped locate sends **SPP** if enabled" is replaced by item 5, rule 5 (no stopped Song Position); "nonzero initial play sends **SPP, Continue, Clock**" stands for the song modes.
   - "A playing locate or cycle jump sends **Stop, SPP, Continue, Clock** at the new position ... Stop is due at the jump boundary, never early enough to truncate the old lap." is replaced by item 3's rows: the Stop, position, Continue mode sends that sequence with its Stop right after the old run's last crossing and F2 and FB right after the Stop (item 5, rule 6); the other modes as their rows say. The rest of that bullet (old-generation ticks invalidated, idle output suppressed during an ordered resync) stands, without its "(or Stop and Start in Pattern mode)", which is deleted: Pattern sends no transport byte at a playing locate.
   - "SPP while the receiver is running is forbidden by this sender's MIDI compatibility contract." reads: except in the mode Song: position at start and at cycle jumps, which sends Song Position while the receiver runs because Logic documents that mode; every other mode keeps the prohibition.
   - The 2026-12-05 sentence "With Song Position disabled, the existing Pattern policy applies there too: an initial play restarts the pattern, and a playing locate or cycle wrap uses Stop/Start." reads "In Pattern mode, item 4 of the 2026-12-09 (2) amendment applies there too: a start at the first bar line playback reaches, also before bar 1, and nothing at a wrap or a playing locate." Its "With Transport and Song Position enabled" reads "In a song mode".
   - The bullet "With Song Position disabled, Start restarts a device's pattern on an initial play or loop restart; a playing locate uses Stop/Start, no SPP. The UI labels this **Pattern restart; song position not followed**." is replaced by item 4.
6. **Section 2**: the cycle table column "Transport output with Song Position enabled" reads "Transport output in a song mode"; "even though transit never transmits SPP to a receiver that it has left running" reads "transit sends Song Position to a running receiver only in the mode Song: position at start and at cycle jumps".
7. **Gate**: "disabled SPP" reads "each output mode"; "Song/Pattern modes" reads "each output mode"; "A playing locate/resync admits no idle F8 inside its Stop/SPP/Continue or Stop/Start sequence" reads "A playing locate, wrap or recovery admits no idle F8 inside its ordered sequence (Stop, position, Continue in that mode; a recovery's Stop then Start in Pattern)"; "Exercise Transport off and Song Position off" reads "Exercise Transport off and each output mode".
8. **Consequences**: "Devices without SPP use the explicit pattern-restart limitation" reads "Devices without SPP use Pattern mode".
9. **Section 6**: "per-output Clock, Transport, Song Position and `idle_clock` switches" reads "per-output Clock, Transport and `idle_clock` switches and the output `mode`"; "Song Position does not change idle behavior." reads "The mode does not change idle behavior."
10. **Amendment 2026-12-05**, item 7's summary: "With Song Position enabled" reads "In a song mode".
11. **Amendment 2026-12-07 (2)**:
    - Item 1, entry 4: its third text (the Pattern restart caption) goes with caption row 12.
    - In item 2's 1e row, item 5's output block and its hover, and item 8, "Song Position on locate" reads "Mode".
    - Item 4's `song_position` parameter and reply fields are replaced as item 6 above says.
    - Caption row 12 is removed and the row **Waiting for the next bar line** added after row 11.
    - The help entry `transport.sync_out_song_position` is replaced by `transport.sync_out_mode`, and the entries `transport.sync_out_transport` and `transport.sync_resync` read as item 6 says.
    - Item 9, the 1e header "Transport and Song Position on locate on" reads "Transport on, Mode set to Song: Stop, position, Continue at cycle jumps". Checks 3 to 5 are done in that mode (Song: position at start does not jump back at a cycle). Check 1e.6 reads "While stopped, set Mode to Pattern; then Play from the middle of a bar: the device starts on the next bar line; click another bar while playing and loop bars 1 to 3: the device's pattern runs on with no stop or restart."

Everything else stands, including the 2026-12-05, 2026-12-06 and 2026-12-07 amendments and the 2026-12-09 clock-send items other than the texts named above.

### 8. Stored settings

The output entry gains `mode` (the four stored values of item 3). Reading it never fails the `midi_sync` value: absent, or any other JSON value, reads `pattern`, and an unrecognized value is kept exactly as read through every save unless a transaction sets the mode (as 2026-12-07 (2) item 3 rule 1 keeps `following`), so installment 1b ruling 7's unreadable-value exception never replaces the container because of it. The old `song_position` boolean is no longer read. Alpha takes no migration shim: an output that had Song Position on locate on (the old default) comes up in Pattern, and a user whose device has a song mode chooses a song mode once. Under installment 1b ruling 7 the old key is then an unknown field, kept inert through saves; nothing removes or interprets it. An older build reading a newer file ignores `mode` and reads `song_position` (absent: true), so a Pattern output sends song position there. An entry is at its defaults (ruling 5) when its `mode` is Pattern and its other known fields are at their defaults. The release notes carry both under "Before you upgrade" (a warning, since they need action).

### 9. Installments

Each is small, device-free and testable, with one recorded negative control per new test; receiver models are test fakes that consume the sender's byte stream. Each behavior test of M1 to M3 has a Clock-off variant (transport bytes and deadlines unchanged, no F8). The surface items (captions, help, menu) are those of item 6, approved by the maintainer.

- **M1, Pattern behavior with its texts (one commit).** Behind today's switch: Song Position on locate off selects Pattern. Start and resume at the first bar line playback reaches (item 4, rules 1a and 1b); nothing at a wrap or a playing locate, as a continuation (item 3); running F8 while the device waits; recovery and Resync at the next reachable bar line. In the same commit, so that no build describes behavior it no longer has: caption row 12 and `PATTERN_RESTART` leave `Sender::label` (`crates/playback/src/player/midi_out/sync.rs`); the row **Waiting for the next bar line** is added; the help entry `transport.sync_out_song_position` reads **Sends song position when transit starts away from the top and at cycle jumps or locates while playing. Turn it off for a pattern device: it starts on the next bar line, and its pattern plays on through cycle jumps and locates.**; hardware check 1e.6 takes item 7 entry 11's text; the user guide's sync section says the same. Tests:
  - `pattern_start_mid_bar_waits_for_the_next_bar_line`, `pattern_start_at_the_top_is_immediate`, `pattern_resume_sends_start_never_continue`, with a meter change between the start and the bar line;
  - `pattern_cycle_without_a_bar_line_never_starts_and_sends_clock`, `pattern_start_waiting_then_wrap_to_a_bar_line_starts_there`, `pattern_locate_while_waiting_replans`, `pattern_stop_while_waiting_sends_nothing`, `pattern_start_on_a_bar_line_late_catches_up_on_that_bar`, `pattern_resync_at_the_next_reachable_bar_line`, `pattern_waiting_for_the_bar_caption_is_not_the_sixteenth_wait`;
  - `pattern_wrap_sends_nothing_and_clock_is_continuous` (a four-bar cycle on crossings), `pattern_receiver_runs_straight_through_a_wrap_its_pattern_does_not_divide` (a three-bar pattern in the pattern-style receiver model, a four-bar cycle: no transport byte sent, the model's step count runs on across every wrap), `pattern_wrap_off_a_crossing_receiver_sees_n_clocks_and_one_interval_of_delta` (N and Δ asserted exactly, including a case with `Δ < 1/2`), `pattern_wrap_with_negative_delay_beyond_the_lead_keeps_one_constant_lateness_and_sends_no_compressed_tick`, `pattern_playing_locate_sends_nothing`, `pattern_note_sounding_across_a_wrap_is_not_cut` (the receiver model gets no FC), `pattern_tempo_edit_before_the_playhead_keeps_its_whole_clock_offset_across_a_wrap` (an edit moving the position by 8 and a half clocks: after the next wrap the clock is back on the grid, and the pattern-style receiver model's step count stays 8 clocks off transit's bar lines until Stop and Play);
  - a start before bar 1 at the first bar line playback reaches; a real-time render starting mid-bar in Pattern; a Clock-only port unaffected by the switch; the label and help texts asserted.
- **M2, the song start sequence and the Stop, position, Continue mode (behind today's switch on), with its texts.** Item 5, rules 1 to 6 for that mode: Song Position at every start away from the top, a start on a sixteenth kept when late, no stopped Song Position, FC right after the old run's last crossing with F2 and FB right after it. M1's help text already describes it. Tests: `song_resume_sends_position_and_continue`, `song_start_on_a_sixteenth_whose_lead_does_not_fit_keeps_that_sixteenth_and_catches_up`, `song_first_clock_stands_for_the_named_sixteenth` (the song-position receiver model, honoring Song Position only while stopped, plays what lies at q = n/4 on the first F8), `song_resuming_receiver_lands_on_the_grid` (a receiver model that ignores Song Position), `stop_position_continue_on_an_aligned_wrap_keeps_the_cycle_start_sixteenth` (at 120 BPM: FB right after FC, F2 naming the cycle start, the first F8 at the cycle start's crossing, no counted gap, the ignoring receiver in phase) with its variant at 500 BPM (a 5 ms period: the next sixteenth, the crossings before it counted), `stop_position_continue_on_an_unaligned_wrap_waits_for_the_next_sixteenth`, `song_note_sounding_across_a_wrap_ends_at_the_stop`, `stopped_locate_sends_no_song_position`, a recovery in that mode, the zone and 16383 boundaries.
- **M3, the other two song modes (sender only, reachable from tests until M4).** Tests: `song_at_start_sends_nothing_at_a_wrap_or_locate` (a continuation as in M1: F8 continuous, the song receiver model's position runs on), `song_at_start_wrap_into_the_zone_sends_stop_and_restarts_on_reentry`, `song_at_cycle_sends_position_alone_while_running` (F2 between two crossings, no FC or FB, the skipped crossings counted), `song_at_cycle_receiver_ignoring_position_loses_the_skipped_clocks` (a cycle start off a sixteenth), with a cycle start on and off a sixteenth; a recovery in each mode.
- **M4, activation: the Mode menu.** Stored `mode`, the commands and reply, `docs/control-protocol.md`, the menu, its availability and hovers, the help entries of item 6, the default Pattern, the old `song_position` ignored, the hardware checks of item 7 entry 11 and one per song mode, the user guide. One activation commit with its surface (2026-12-07 (2), item 2, rule 1). Tests: every stored value, an unknown string and a non-string value (each read as Pattern and kept byte-identical through an unrelated save), an old file with `song_position: true` reading Pattern with the key kept, the refused `song_position` parameter, the menu disabled while not `exclusive_ok` and while Transport is off (and its hover when both apply), the menu at 1.0, 1.5 and 2.0 pixels per point.

Until M4, today's switch maps its two values onto two of the final modes: off is Pattern (M1), on is Song: Stop, position, Continue at cycle jumps (M2); M1 changes the switch's texts with its behavior, so no build describes behavior it no longer has. The fix on the separate bug-hunt branch for the start-from-stopped path lands on its own and must meet item 5.

### Known limits

- A cycle whose ends are not both on the clock grid (a sample-snapped cycle, or a 1/64 snap, 1.5 clocks) gives one interval of Δ periods once per lap in Pattern and Song: position at start (item 3). A device that estimates tempo over a beat shows a wobble of up to about 4 percent (about 5 BPM at 120 BPM) once per lap, on its tempo display and on clock-synced effects; more than that, unless the cycle is a whole number of clock periods long its count departs from transit's by N − L clocks every lap, so a pattern device drifts against the loop (corrected by amendment 2026-12-10, point 7).
- A Pattern device started mid-bar is silent until the next bar line, after Play, a resume, a count-in or a real-time render start.
- A song-at-start receiver's position is wrong after any wrap or playing locate until the next start.
- In Pattern (and Song: position at start), a tempo edit before the playhead during play leaves the device out of step with transit's bar lines by the move, in whole clocks, until the next Stop and Play; nothing realigns it at a wrap or locate (item 3, "Tempo edits while playing"). A 1 BPM nudge 20 s into playback is 8 clocks; the same nudge two minutes in, two quarters. Before this amendment a Pattern wrap's restart realigned the device every lap. Whether transit should keep the playhead's musical position across a tempo edit made while playing, which would remove the offset at its source, is a separate transport question under investigation and is not decided here.

### Decided by delegation; the maintainer may overturn

1. The bar lines are the session meter's, before bar 1 included, rather than Logic's pattern-length grid (equal to it with a pattern length of one bar).
2. A lap with no bar line keeps a waiting Pattern device stopped, with running Clock; the alternative is Start at the first crossing of the start position.
3. A wrap or locate while a Pattern Start waits replans it from the new position; a replanned Start, and a Start whose bar line is too close for the lead, is sent in order and late, keeping step 1 on that bar line, rather than moving to the following bar line.
4. A Stop, end, fault or session change before a pending Pattern Start cancels it, and no FC goes to a device that was not started.
5. Pattern recovery and Resync while playing start the device at the first bar line playback reaches whose full lead fits after the present.
6. Pattern resume sends Start at the next bar line, never Continue.
7. Pattern at a playing locate sends nothing and the clock continues; the alternative was the incumbents' behavior (Live's Start at the following bar, Logic for iPad's restart at the next pattern), Stop and then Start at the boundary.
8. Stop sends FC and nothing after it, in every mode.
9. Logic's Clock Start position field (and Logic for iPad's Bar Position field) is not adopted; the top is bar 1.
10. Song: position at start sends nothing at a wrap or a playing locate (a continuation), except the 2026-12-05 FC at a wrap or jump into the zone and its re-entry start. The alternative is Live's Song type, documented to send Song Position and Continue "each time the play position changes".
11. Song: position at start and at cycle jumps sends F2 alone, while the receiver runs, right after the old run's last crossing, at least 5 ms before the first new F8, and treats a playing locate like a wrap; crossings before the named sixteenth are a counted gap, which costs a receiver that ignores Song Position up to five clocks per wrap off a sixteenth. The alternative for a playing locate is Live's Song Position and Continue.
12. Song: Stop, position, Continue at cycle jumps sends FC right after the old run's last crossing instead of at the jump boundary, F2 and FB right after FC, the first F8 at least 5 ms after FB, and treats a playing locate like a wrap. The alternative for a playing locate is Live's Song Position and Continue.
13. No stopped Song Position in any mode.
14. No reserved time between F2 and FB; the receiver's locate time is the interval from FB to the first F8.
15. Until M4, the old switch's off value maps to Pattern and its on value to Song: Stop, position, Continue at cycle jumps.
16. The old stored `song_position` is not read, and every output comes up in Pattern after the upgrade; an unrecognized stored `mode` is read as Pattern and kept through saves.

Decided by the maintainer (2026-12-09): Pattern as the default for a new output; Pattern sends nothing at a cycle wrap, and transit never restarts a pattern device on its own; the principle at the top of this amendment; the settings surface he approved: one Mode menu replacing the checkbox, its labels, hovers and help, its availability (the not-exclusive reason before the Transport-off hover), the removed caption row 12, the new caption **Waiting for the next bar line**, the refused `song_position` parameter; and, presented with that surface and approved with it, the Play-mid-bar wait: pattern start away from the top waits for the first bar line playback reaches (the device stays stopped while transit plays, receiving transit's running F8), the alternative being Start at once with step 1 off the bar line, and Live documenting "at the start of the following bar".

### Open questions only a capture from Logic would settle

1. The bytes and their timing at a cycle jump in each mode, relative to the last Clock of the lap and the first of the next: does Stop/SPP/Continue fall between two Clocks, does the clock pause, and does the bare SPP mode send anything else?
2. Any song mode at a playing locate that is not a cycle jump: what goes out?
3. Pattern mode starting away from a pattern boundary: does Start wait for the next boundary, and is clock sent before it?
4. (Informational; transit's Pattern rules are decided) what Logic's Pattern mode sends at a cycle jump and at a playing locate on the Mac.
5. A start from the top: is Song Position 0 sent before Start (one third-party capture reports it)?
6. Which crossing the first Clock after Song Position n and Continue stands for, and whether Logic's value for a position off a sixteenth is floored or rounded up; this would also check the one-sixteenth offset in today's hardware finding.
7. Whether Stop is followed by a Song Position, and whether a stopped locate sends one.
8. Whether a resume (Continue without a locate) sends Song Position on the Mac, as the iPad text says for every start.
9. Any spacing between Song Position and Continue.
10. What the top is for Logic's Start rule: bar 1, the project start or the Clock Start position.

## Amendment 2026-12-09 (3): installment 2b part 1, idle clock in device frames, handovers and the start from idle

- **Status:** accepted by delegation, 2026-12-09, after two review rounds of the code; the rulings listed at its end and the open question on an aligned start are the maintainer's to overturn or decide. Drafted by the installment's builders after its code review and the review of the loop-start fix it was rebased onto. It records the choices installment 2b part 1 made where the record is silent or does not fit the code, what a receiver sees in each case, and the coordinator's rulings on the review, listed at the end by delegation for the maintainer to overturn. Not built here: section 5's "Prepare playback far enough ahead on a local start" and its extension to loop wraps and playing locates (2026-12-09 amendment, items 3 and 9). transit's own start is not moved to prepare a device (item 4; the open question at the end). This amendment replaces item 9's interim text "Until 2b, the idle grid runs in host time (H) with no handover ... Opening or closing the audio device while stopped leaves the idle clock on host time" for what it builds; item 9's cost at the switch from idle to running stays (item 4). It changes nothing in the 2026-12-09 (2) sync output modes amendment: where that amendment places a start sequence or replaces a recovery rule, it stands (items 4 and 5).

1. **The stopped clock observation.** Question: what does "Stopped idle generation requires clock observations, not transport render spans" publish, and how does the sender use it?

   While the transport is stopped and the presentation mapping is valid, the callback publishes a span record with `playing` false: at its first such block boundary in the runtime, then whenever the span interval (a tenth of a second of output frames) has gone by since its last record. It carries the fitted device clock map's host time and time per frame at its output frame, like a running span, and goes to the sender lanes only. Publishing it is one Copy push into the preallocated ring: no allocation, lock or wait. The sender takes it, and the presentation mapping of every other record, as a device clock observation; a stopped span changes nothing else (no anchor, no transport reaction, no compensation check). A Resync while stopped before any transport record still takes the runtime as stopped: stopped spans do not count as transport evidence, a publication gap does.

2. **The device-frame grid.** Question: how is the idle grid "anchored to consumed device frames D", and when does it change domain?

   With an observation of the bound runtime the grid's crossings are exact fractional output frames of that runtime, `60 * Fd / (24 * B)` frames apart; a deadline is the first device frame at or after the crossing, mapped to host time through the newest observation (rounded up), plus the port's delay. Without one (no stream, its fit not valid yet) the grid is in host nanoseconds, as slice 2 built it. A runtime's first observation converts the grid's next crossing (the earliest crossing a port is still to send, else the first after now) into its frames, keeping that crossing's ordinal and host instant within one frame; the tempo's period is then counted in frames. A newer observation of the same runtime is taken as is: the grid stays in frames and only its mapping to host time is refitted. What a receiver sees: idle clock at the device's own tempo, whatever the device clock's rate against host time; at the first observation one interval within a frame of a period.

   **Observations that lapse (coordinator ruling C).** Question: what happens when the observations stop arriving while the stream is meant to advance (the OS pauses the stream, the callback stalls, or the presentation mapping goes stale)? Section 5 says "with no audio stream use monotonic H" and lists an expired fit under the fault rule ("An unexpected reset, missing bridge, expired fit or spacing violation uses that fault rule"). Rule: an idle tick whose device frame lies more than four span intervals past the newest observation's frame (plus the frames a negative delay sends ahead) does not fault the port. The grid's earliest unsent crossing is converted into host time through the last observation, keeping its host instant; the idle clock continues in host time from it; the next observation converts it back into device frames as a runtime's first observation does. This applies to every idle tick (transit stopped, or a fresh start's idle ticks before its boundary); running clock keeps the 2026-12-09 item 1 missing-span fault. What a receiver sees: no fault, no Stop, no fault caption; no doubled, bunched or skipped Clock; every interval within a frame and the fit's noise of a period (at most one longer interval is allowed; the tests see none); during the lapse the clock runs at the host clock's rate, which differs from the device's by its rate error (tens of parts per million). This departs from section 5 for idle clock only: an expired fit no longer takes the fault rule there, and the fallback is an exception beside the audio-device handovers, which section 5 calls "the only clock-key-change exception to the fault rule".

3. **Audio-device handovers.** Question: how do "At an orderly close convert the exact next D crossing through the last valid fit into H" and "At open keep H until the new D-to-H fit is valid" apply when an audio device reopen replaces the output worker, which closes its MIDI output ports with the old device?

   The worker's end converts the grid's next crossing into host time through the last observation and leaves, with each port's lease, that crossing (ordinal, exact host instant, tempo), the port's last tick sent and send stamp, and its reconnection hold. The next worker to claim the lease continues that grid in host time and converts it into its own runtime's frames at that runtime's first observation (item 2), at the new device's rate. A port whose sync faulted carries nothing; its successor starts afresh. A new runtime bound by the same worker converts the grid into host time the same way. What a receiver sees:
   - a reopen shorter than the time to the next crossing: that crossing once, from the new worker, at its host deadline (within one new device frame once the new clock is observed), the delay applied once: no longer, doubled or bunched interval;
   - a longer reopen: no pulse while no worker holds the port (the MIDI port is closed), then the old grid's first crossing at or after the reopen and its spacing bound: one longer interval, a whole number of periods, never a catch-up train, and the old phase from then on;
   - a change of device rate: the same, with periods counted in the new device's frames;
   - transit playing at the reopen: the old worker's exit Stop as before; idle clock then continues one period after the last running tick;
   - a port held after a reconnection stays held.

   This departs from section 5's "closing only the audio stream hands the still-open MIDI port to H": the MIDI output port does not stay open across a reopen in this design, so the pulses during the reopen are missed, never sent late.

4. **The start from idle (coordinator ruling A).** Question: is transit's start placed on the idle grid, and what goes on the wire when a start follows idle clock?

   No start is placed on the grid. A Play, a toggle, a Play selection, a record start (with or without count-in), a MIDI device's transport button and a command start transit exactly as they would with no idle clock: a Play applies in the callback that takes it. Section 5's "Prepare local playback so its compensated Main q=0 reference is that crossing before per-port delay" is not built, since preparing it delays every Play by up to the preparation lead plus one period (the open question at the end).

   What a receiver sees at the switch from idle to running is 2026-12-09 item 9's cost: idle ticks stop before the start's preparation boundary; the Start, or Song Position and Continue, goes one lead before the start's first crossing, or at once in order when that is past (2026-12-09 item 3); the first running Clock is that crossing, at least 5 ms after the Start's actual send. The switch interval, from the last idle Clock to the first running Clock, is at least half a period and at most max(lead, latency) plus one period, where latency means the output latency plus plug-in delay compensation plus the output's Delay (the time from the moment transit's callback observes the start to its first running crossing). When the latency reaches one lead, the Start goes on time and the interval is longer than a period, at most one lead plus one period (for a Clock-only port, whose idle ticks end one running period before its first running tick, at most a running period plus an idle period). When the latency is below one lead, which is most low-latency rigs at 500 BPM and below (the lead is one period there), the Start's deadline has already passed when transit observes the start, so every Play is a late start (item 3): the Start goes at once, and the interval falls anywhere from half a period to the latency plus one period, which is shorter than a period on part of the presses, not longer. Example: at 120 BPM (period 20.8 ms) with 10 ms output latency, no plug-in delay and Delay 0, the Start goes 10.8 ms late and the interval is anywhere from 10.4 to 30.8 ms; at 40 BPM (period 62.5 ms) and the same interface, the Start goes 52.5 ms late and the interval is anywhere from 31.3 to 72.5 ms. The interval is longer than a period on every press only when the latency is at least one period (20.8 ms at 120 BPM, 62.5 ms at 40 BPM). A Clock-only port never sends late, yet with latency below a period its interval is likewise anywhere from half a period to the latency plus one period. With a negative Delay larger than the output latency plus compensation minus 5 ms (the latency above under 5 ms), the first running Clock also waits for the 5 ms after the Start, and item 3's bounded catch-up follows: a few further intervals of about half a period (two at 240 BPM). Nothing goes closer than half a period, bunches or faults. This corrects item 9's statement that the interval "is never shorter than a period, except after a late start": a late start is the usual case on a low-latency rig, and a Clock-only port can be short without one.

   A start whose first running crossing happens to land on a grid crossing is treated like any other (coordinator ruling F): no start is recognized as being on the grid, so every start takes the same rule (rounding to the nanosecond can make the interval one period instead of two, the two ends of one continuous range). Such a start gives the longest case of the interval at 500 BPM and below: the lead is one period, so the idle crossing one period before the start's crossing falls on the Start's own deadline and does not go, and the interval is two periods (above 500 BPM it stays within the lead plus a period).

   This item decides only which idle crossings precede a start sequence and when its first message goes relative to its first running crossing. Where the 2026-12-09 (2) sync output modes amendment places a start sequence (a Pattern start away from the top at the first bar line playback reaches, the device receiving running Clock meanwhile), that placement stands; such a start sequence follows running Clock, not idle clock, and this item does not apply to it. How the clock itself switches from idle to running at transit's start in that case is not decided here; modes installment M1 builds it.

   The sync gate's item "idle-to-Start continuity", which 2026-12-09 item 9 moved from slice 2 to installment 2b, is not built: Play is instant and the switch gives the interval above. Whether to offer a start aligned to the idle grid at the cost of Play latency is the maintainer's open question recorded here, so for the v0.8.0 sync gate that item is closed as "decided not to delay Play", pending his answer.

5. **A recovery's first Clock (interim).** Question: which starts take the 2026-12-09 follow-up "a recovery picks the first crossing at least 5 ms out"?

   A Pattern restart that is a recovery (a Resync while playing, a replan from a speed or loop record, and a Basis replan or settlement of such a recovery) takes as its first Clock the first crossing whose deadline is at least 5 ms after the worker's readout; a skipped crossing is a counted preparation gap. A start keeps its kind when a Basis record replans it before it is sent, or when a held start settles: a Start, a playing locate's restart or a loop wrap's restart is never a recovery, so its first crossing is caught up if it is late, never skipped (2026-12-09 item 3). Until modes installment M1, a playing locate or loop wrap keeps 2026-12-09 item 10's restart, which the modes amendment replaces with a continuation in Pattern (its item 4, rules 3 and 4). This rule is interim (coordinator ruling D): the 2026-12-09 (2) sync output modes amendment replaces Pattern recovery and Resync while playing with a Start "at the first bar line playback reaches whose full lead fits after the present" (its item 4, rule 1a), and modes installment M1, built on top of this installment, replaces this rule with that one. A Song Position port's recovery is unchanged by either.

### Known limits

- Every start that follows idle clock gives the switch interval of item 4 (half a period to at most max(lead, latency) plus one period).
- The pulses during an audio device reopen are missed (item 3).
- While the observations lapse, the idle clock runs at the host clock's rate (item 2).

### Open question for the maintainer: a start aligned to the idle grid

Coordinator ruling A keeps Play instant and leaves this question open. An implementation of the aligned start was built and reviewed, and is not in the product. It would keep a Play from stop waiting, with the readout showing it playing, until the start position's first clock crossing (plus Main's compensation) falls on an idle grid crossing at least the preparation lead ahead, so that the device sees no longer interval at the switch (item 4). Its cost, with P one clock period, the lead one period at 500 BPM and below, and s the time from the start position to its first crossing plus Main's compensation: the delay against starting now is uniform over [lead - s, lead - s + P) when s is under the lead, and over [0, P) otherwise.

| Tempo | P | Play on a beat or bar line, no plug-in delay: range, mean | Large plug-in delay (compensation at least P): range, mean | Worst case |
|---|---|---|---|---|
| 60 BPM | 41.7 ms | 41.7 to 83.3 ms, 62.5 ms | 0 to 41.7 ms, 20.8 ms | just under 83.3 ms |
| 120 BPM | 20.8 ms | 20.8 to 41.7 ms, 31.3 ms | 0 to 20.8 ms, 10.4 ms | just under 41.7 ms |
| 240 BPM | 10.4 ms | 10.4 to 20.8 ms, 15.6 ms | 0 to 10.4 ms, 5.2 ms | just under 20.8 ms |

Slower tempos cost more (125 ms at 40 BPM, 167 ms at 30 BPM). Who would pay: every Play, toggle and Play selection from stop while any output has Clock and Idle clock on (Idle clock is on by default with Clock), in any mode, with Transport off too, and whether or not a device listens (a MIDI DIN port cannot tell). The whole transport would start later: transit's audio, the metronome, MIDI to instruments and the playhead, by a different amount on each press. With hardware the gain is a switch interval that is the same on every press, longer than a period and at most the preparation lead plus one period, where item 4 gives one anywhere from half a period to the latency plus one period; the Start would also not be counted late in the port's diagnostics, as most Plays on a low-latency rig are today; without hardware, with a Clock output left on, the delay buys nothing. The choices: (a) instant Play with the switch interval of item 4 (built; the reviewer's recommendation); (b) the aligned start for every local Play; (c) the aligned start only where the device starts with transit (a song mode, or Pattern on a bar line), never for a Clock-only port or a Pattern start mid-bar; (d) under any choice, the output latency already in hand counted toward the lead, which shortens the wait by about that much (inferred: it depends on the presentation mapping including the output latency, not traced).

### Decided by delegation (coordinator rulings on the review; the maintainer may overturn each)

- A. Play is instant: no start is placed on the idle grid; the device gets the switch interval of item 4. The aligned start stays the open question above, not built.
- B. With nothing parked, a published Start always names a transport that started, and a start publishes one Start: the review's orphaned Start and double Start are not reachable (tests: a refused Play or Record after a start publishes nothing; a Play publishes one Start under its epoch).
- C. Observations that lapse while stopped fall back to host time instead of faulting (item 2).
- D. The Pattern recovery rule of item 5 stays until modes installment M1 replaces it with the modes amendment's rule.
- E. The tests the review listed as missing that still apply: a Record, a count-in, a loop change and a speed change while a start is prepared, through the real callback and sender.
- F. A start that lands on an idle grid crossing is not recognized (item 4): with nothing placing starts on the grid, recognition would fire only by coincidence and make the switch depend on a coincidence; every start takes the same rule and gives the interval of item 4. The recognition was built and is not in the product.

### Decided by the builders where the record is silent (to judge; the maintainer may overturn)

- Item 1: stopped spans at the running span interval, a span record with `playing` false rather than a new record kind, every presentation mapping taken as an observation, stopped spans not counted as transport evidence for a Resync.
- Item 2: the latch (the earliest crossing a port still has to send), and the lapse reach of four span intervals.
- Item 3: the handover through the port lease, and missing the pulses of a reopen rather than keeping the MIDI port open across it.
- Item 5: which starts count as recoveries, and that a Basis replan or a settlement keeps a start's kind.

## Amendment 2026-12-10: modes installment M1, points the record leaves open

- **Status:** accepted 2026-12-10 by the coordinator under the maintainer's delegation, open to his reversal point by point (the Mode menu surface, Pattern as the default and the mid-bar start on the next bar line are the maintainer's own decisions of 2026-12-09, amendment 2026-12-09 (2)); judged settled 2026-12-10 with the recorded limits, after the first to fourth code reviews, the first and second judging rounds of this text and the first and second judging rounds of the text and its code together. The known limits below (a cycle that is not a whole number of clock periods; the window between a Pattern Start and its first Clock; the receiver must be stopped before Play; a negative Delay larger than the record lead at a playing locate; the idle tail across a replanned waiting start) await the maintainer's explicit acceptance. Drafted by the installment's builders. Each point is where the 2026-12-09 (2) amendment (item 4, rules 1a and 1b; item 3, "At a discontinuity with no transport byte") is silent; the build takes the narrower reading named first, and the alternative is listed. Nothing here changes a rule that amendment states, except where a point says so: point 6 narrows rule 1b's caption, point 7 refines item 3's comparisons to sample resolution and corrects one of its sentences, and point 10 refines the earlier body's fault Stop.

1. **The clock at a Pattern start away from the top.** Question: amendment 2026-12-09 (3), item 4, leaves to M1 how the clock switches from idle to running when a Pattern start waits for its bar line. That the waiting device gets transit's running clock is the 2026-12-09 (2) amendment's decision (item 4, rule 1, approved by the maintainer); only the switch is open. Built: the running clock begins as a Clock-only port's does (section 5 as built in slice 2): at the first crossing at or after the start position whose deadline is at or after the present (and after a Stop still queued) and that keeps the spacing bound after the last tick, idle ticks ending one running period before it; crossings already past when the start is observed are skipped and counted once as a preparation gap. The idle tail goes on while the Start and the run it begins are queued behind that running clock: they are future runs, not running clock (at 120 BPM, with the last idle Clock at 0 ms and the first running crossing at 100 ms, idle Clocks go at 20.8, 41.7 and 62.5 ms, then the crossing at 100 ms). The switch from idle to running is then one interval of at least half a period and at most one running period plus one idle period (37.5 ms in that example), as for a Clock-only start (section 5 as built in slice 2); the idle grid's phase is transit's own, so the interval is not bounded by one period. That bound holds for an uninterrupted handover. When a waiting start is replanned by a Loop, Basis or other record before its first running crossing, the idle clock may stop early, and the device, still stopped and waiting for its Start, can see one longer gap before the first running Clock: at 120 BPM and 48 kHz, with the last idle Clock at 0 ms, Play from sample 48 500 presented at 100 ms (first running crossing at 110.417 ms) and a Loop record observed at 5 ms presenting sample 48 740 at 105 ms, the idle Clocks at 20.833, 41.667, 62.5 and 83.333 ms are not sent and the gap is 110.417 ms. No step is mistimed, since the device is stopped. This is a known limit, to be removed in the song-start installment (M2). It runs on while the device waits and sends no crossing after the Start (a crossing at most one millisecond after the Start's deadline, the two rounded to device frames on their own, goes at that deadline, just before it; an earlier crossing goes at its own deadline). With Idle clock off the waiting device still gets this running clock: transit is playing, so it is not idle clock. Alternatives for the switch: running clock from the first crossing at or after the start position with no idle tail, or idle ticks continuing up to that crossing's spacing bound.
2. **A tempo or meter edit while the Start waits (a Basis record).** Question: a Basis record replans an unsent start from the record it was planned from (the loop-start fix), but under the new tempo map or meter the first bar line at or after the start position can be one playback already played while it was no bar line. Built: the replan takes the first bar line, under the replanning record's map and meter, at or after that record's position; a bar line before that position counts only when its session position equals the planned bar line's session position (within 1e-6 sample), that is, when the edit left the planned bar line where it was (an edit after it). The planned bar line is identified by its session position, never by its bar number, so a bar line the edit moved behind the playhead is never sent late. The replan keeps the start's kind, initial or recovery: an initial Start (a start from stopped, or one a wrap or playing locate replanned before it went) goes late on its bar line when the lead no longer fits; a recovery's Start (a Resync while playing) again needs a bar line whose full lead fits after the present, so it moves to the next such bar line, the passed one counted as a preparation gap. At 120 BPM, with the planned bar line at 2000 ms and a Basis record observed at 1990 ms before the Start was dispatched, an initial Start goes at once, late, at 1990 ms, and a recovery's Start goes on time at 3979.167 ms, one lead before the next bar line. The same rule applies while the start is held unsettled: a held Pattern start's planned bar line is the first bar line on or after its position under the map it was held with, and every Basis or Loop record during the hold moves the position bar lines are counted from to that record's position, never backward (a settlement that changes nothing keeps the held bar line, since it is still where it was). A Rate record (a speed change) while a Pattern start waits, planned or held, replans it the same way, as the same kind of start, but from the Rate record itself, since the progression changes speed there (a recovery from the Rate record could move an initial Start that can no longer prepare to the next bar line). This point covers Basis and Rate records only. Once ADR 0066 installment T2 lands, a tempo edit arrives as a Tempo record and ADR 0066 section 6 governs it instead: the replan keeps the planned bar line by its musical position (late on it when its lead no longer fits, never moved to the next bar line); a meter edit stays a Basis record and keeps this point. Alternatives: the first bar line of the new map at or after the start position (it can lie in the past, so the device would start late with every Clock since then compressed or late), or the first bar line after the planned one; for a Rate record, a recovery from its own position (the behavior before).
3. **A Loop record while a start is unsent** (the loop-start review's N1). Built: replanned from the record the start was planned from, with the Loop record's plan, compensation and loop, keeping the start's kind; when the playhead is already past the new loop's end (the two records see different laps), replanned from the Loop record itself, keeping the kind. Bar lines before the Loop record's position count as in point 2. This applies to song ports (Song Position on locate on) as well: their unsent start keeps its sixteenth instead of moving to a later one as a recovery. The sixteenth kept is the one the start chose: its own position's sixteenth when it starts on one, otherwise the first sixteenth whose lead fitted when it was planned. When that sixteenth's lead no longer fits, Song Position and Continue go at once and late, never on a later sixteenth (at 120 BPM and 48 kHz, a start from sample 1 000 presented at 0 ms chooses sixteenth 1, Song Position and Continue due at 83.3 ms and its first Clock at 104.2 ms; a Loop record observed at 90 ms, before they went, sends Song Position 1 and Continue at 90 ms, late, with that first Clock unchanged). A Basis record that replans a song port's initial start keeps its sixteenth the same way. Alternative: a recovery from the Loop record's own position (the behavior before), which moves an initial Start that can no longer prepare to the next bar line (or sixteenth). Points 2 and 3 replace amendment 2026-12-09 (3) item 5's "a replan from a speed or loop record" as a recovery (that item is interim): for a Pattern port both keep the start's kind (points 2 and 3); for a song port a Loop record keeps it (point 3) and a Rate record stays a recovery until M2 says otherwise.
4. **Stop, then Play again before that Stop went.** Built: the queued Stop goes, then a start from stopped (rule 1a, an initial start), never before that Stop: Start at the top, else the wait for the next bar line. With Clock on, the old run's ticks end at the Stop's boundary, and the clock between that Stop and the new Start is point 1's running clock from the new start position, its first crossing at or after the Stop. Alternative: a restart from the running device, which the modes no longer have.
5. **A recovery's running clock.** Built: after the sticky Stop when one is owed, transit's running clock from the first crossing at or after the recovery's present position (point 1's rule), then Start one lead before the first bar line whose full lead fits after the present (and after a queued Stop); a recovery that passes over a bar line for its lead is counted once per recovery as a preparation gap; the device misses no Clock, with the exception every Pattern Start has: the running clock sends no crossing more than one millisecond after the Start's deadline, and the Start's run begins at the bar line's crossing, so a crossing between those two is not sent. That happens only when the minimum lead of 5 ms exceeds one period plus a millisecond, a period under 4 ms (above 625 BPM at normal speed): at 1000 BPM the crossing 2.5 ms before the bar line is not sent. At 625 BPM and below no crossing is left out. Alternative: no clock until the Start.
6. **The caption.** Built: **Waiting for the next bar line** shows while a Pattern start, including a recovery's wait for its bar line, waits for a bar line after its start position (or for a lap that holds one), from the admitted start until its Start is sent, and also while such a start is held because its record's compensation is not measured yet. A start on a bar line (from the top, or a start position on a bar line by point 7 below) only waits out its lead and shows no caption. This narrows the 2026-12-09 (2) amendment's rule 1b, which ties the caption to the whole state from an admitted Pattern start until its Start is sent: the state is unchanged, only its caption is narrowed. Alternative: rule 1b read literally, the caption at the top too, for its lead (as first built: a flash of at most one lead that says "next bar line" when the device starts on the current one).
7. **On a bar line, to within half a sample.** Built: a bar line or clock crossing at most half a sample before a session position (exactly half a sample included) counts as on it, wherever the Pattern code compares the two: the first bar line at or after a start position, the bar lines counted from a replanning record (point 2), the first crossing of a run, a carried run (item 3, "At a discontinuity with no transport byte") or a waiting device's running clock, and which side of a cycle's end a crossing falls on (a crossing on the end is the next lap's first, not this lap's last). Positions transit produces are whole samples, rounded (at 130 BPM and 48 kHz bar 3's line is sample 177 230.77 and a cycle snapped to it starts at 177 231), while bar lines and crossings are exact; the sixteenth path already compares rounded samples. So a bar-snapped cycle gets exactly its own number of Clocks every lap (96 per bar in 4/4), and a start at a bar-snapped position starts on that bar. Item 3's Δ for a bar-snapped cycle is then one period within a sample. The rule is shared code: a Clock-only port and a song port's running clock judge a cycle's end the same way. This refines item 3's "the first crossing at or after the new position" and its `q_first >= a`, `q_last < b` to sample resolution. A Tempo record's run (ADR 0066 section 6, once T2 lands) keeps that record's rule: its first crossing is the first the run before it had not reached, never re-derived from the record's rounded position, so this point does not apply to it. A cycle that is not a whole number of clock periods long keeps item 3's rule, unchanged in this installment: a lap lasting L clock periods sends N clocks (the crossings inside the lap), so the receiver averages N/L times transit's tempo and its count departs from transit's by N − L clocks per lap. For a cycle that is a whole number of clock periods (every cycle snapped to a sixteenth, triplet or coarser grid) N equals L and the clock is even. At 120 BPM and 48 kHz the cycle from sample 0 to sample 1 500 lasts 31.25 ms, 1.5 periods, and sends 2 Clocks per lap: the receiver averages 160 BPM, its intervals alternate about 20.8 and 10.4 ms, and its count gains half a clock every lap against transit's loop. This is more than a tempo-display wobble: a pattern device synced to a loop that is not snapped to the grid drifts against that loop. Item 3's Δ is L − N + 1, so its sentence "`Δ = 1` exactly when both `a` and `b` lie on crossings" is corrected: `Δ = 1` exactly when the cycle is a whole number of periods long (both ends on crossings is one such case), and the 2026-12-09 (2) amendment's known limit on a cycle off the clock grid is corrected likewise (its wobble sentence leaves out the count's drift).
8. **Hardware check 1e.6 until M4.** Built: the check reads item 7 entry 11's text with the switch named for the builds before the Mode menu ("set Mode to Pattern (until the Mode menu ...: turn Song Position on locate off)") and the caption it shows while the device waits.
9. **Bounds.** Built: the search for the bar line a start goes at looks through at most 64 candidate bar lines, beginning with the first bar line on or after the position bar lines are counted from (point 2: the latest replanning record's position, else the start position; from mid-bar 10, bars 11 to 74), as the search for a bar line whose lead fits does; bar lines before that position are not searched, except the planned bar line, which is checked on its own before them; beyond that (only a position near the limits of the arithmetic) there is none, and the device waits as in a lap with no bar line.
10. **A fault before the Start.** Question: the earlier body's fault rule sends a sticky Stop "unless already successfully sent", while the 2026-12-09 (2) amendment's rule 1a sends no FC to a device that was not started. Built: a fault's Stop follows the same rule as the user's Stop: no Stop goes to a port that has had no Start or Continue since its last Stop (or since it was opened). A fault while a Pattern Start waits (planned, held, or a recovery's) cancels it and sends nothing; a fault after the Start went still sends its sticky Stop at once. This refines the earlier body's fault rule (section 5, "send Stop (unless already successfully sent)") for every port with Transport on, song ports included: a song port whose Song Position went but whose Continue had not is not sent a Stop either. A port hosted again with an unresolved fault (amendment 2026-12-07 (2), item 2, rule 6) keeps that rule's own reading (a Stop unless its last message was one). Alternative: the earlier body's rule, a Stop to every faulted port whose last message was not a Stop.

Known limits observed while building (not new):
- With a negative Delay beyond the record lead, the running clock of a playing locate's old position has already sent its crossings up to about that excess past the locate when the locate's record arrives; the device counts them, then the run's constant lateness grows (item 3). A wrap is known ahead (the lap's end), so no crossing past it is sent. For a Pattern device this is a lasting state until the next Stop and Play (before M1 a Pattern locate restarted the device); the user guide's Delay entry says a pattern device keeps that lateness through locates and loop passes.
- A cycle with no bar line inside: a Pattern device started inside it stays stopped for as long as transit loops there (delegated choice 2 of the 2026-12-09 (2) amendment), receiving running Clock, and its row says **Waiting for the next bar line**. The row is in Audio Devices, not where a live player looks; a compact transport-bar indication for a waiting device is an idea for the Mode menu installment, not designed here.

Known limits that need the maintainer's acceptance (judging round 1 of the code):
- A cycle that is not a whole number of clock periods long (point 7): a lap lasting L clock periods sends N clocks, so the receiver averages N/L times transit's tempo and its count departs from transit's by N − L clocks per lap. With a loop that is not snapped to the grid, a synced pattern device drifts against transit's loop by a fraction of a clock each lap, and one clock interval per lap is short.
- The window after a Pattern Start is sent and before its first Clock, one lead long (max(one period, 5 ms)): after the Start, a playing locate or wrap may replace the outstanding first Clock, so the device's step 1 lands off the bar line (at 120 BPM, a Start sent at 0 ms for a bar line at 20.8 ms and a locate observed at 1 ms, presented at 11 ms on beat 2: the first Clock after the Start is the locate target's, at 11 ms); a Basis or Rate record uses the running next-tick rule (the first Clock stays on the bar line's crossing); a Stop cancels the crossings at or after its boundary and sends Stop even if no Clock followed the Start. The test `characterization_a_record_between_a_pattern_start_and_its_first_clock` documents this, so a later change is deliberate.
- The receiver must already be stopped before Play; transit does not verify or enforce the device's initial state, and a bar-aligned first step is not guaranteed otherwise (a device already running that ignores Start while it runs keeps its own count).
- The idle tail across a replanned waiting start (point 1): when a waiting Pattern start is replanned by a Loop, Basis or other record before its first running crossing, the running clock that continues it counts as running, so the idle clock stops at the record and the device, still stopped and waiting for its Start, can see one gap longer than point 1's bound before the first running Clock (110.417 ms in point 1's example, against a bound of 41.667 ms). No step is mistimed. To be removed in the song-start installment (M2).

For later installments (not built in M1):
- The Mode menu (M4): the mode changes only while transit is stopped (the rows are disabled while it plays), so no wait is ever re-moded mid-flight; every point here is the Pattern value of the menu unchanged. M4's activation commit drops check 1e.6's parenthetical "(until the Mode menu ...)", so no build describes a switch it no longer has.
- The song-start installment (M2) removes the known limit on the idle tail across a replanned waiting start (point 1): a replan before the first running crossing keeps the idle tail up to one running period before that crossing.
- The song modes (M2, M3): points 1, 4 and 5 are Pattern-only. Which clock a song-mode port gets while its start waits for a prepared sixteenth (`WaitingForSixteenth`), and after a queued Stop before a new Song Position and Continue, is for M2 to state, and whether a song port's unsent start keeps its kind at a Rate record, as a Pattern start's does (point 2), or stays a recovery.
- For the maintainer, undecided: a phase-continuous clock across a wrap (an even clock that is not re-aligned to transit's grid each lap) as the alternative to item 3's rule for a cycle that is not a whole number of clock periods (point 7); it would keep the receiver's tempo even and let its phase move against transit's grid instead.
- Clock follow (slice 3): with transit following an external clock, the runtime tempo moves continuously while a Pattern Start waits; the planned bar line is kept by its musical position there (ADR 0066 rule 1.11 puts follow outside the document-tempo rule, so neither point 2 nor ADR 0066 section 6 covers it as written).
## Amendment 2026-12-10 (2): slice 3 clock follow

- **Status:** accepted 2026-12-10. The maintainer accepted the design on 2026-12-10 and decided who owns the transport (the master, under Transport and Clock), the join on a local Play while the master is known to be running, clock with no Start seen (a stopped master), Clock only, no automatic start or join, and that clips start on their bar while following. Judged settled 2026-12-10 after fifteen judging rounds of the text. Delegated rulings that await his explicit acceptance: the cold start at a provisional rate; the silent correction of lost and doubled clocks; the master position and Continue rules; Record, PlayExact and Play Selection joining at the master's position; the asymmetry between a refused Play join (back to XS) and a refused recording start or join (Stopped); the short-restart policy (a resumed clock re-anchors only after more than one and a half periods of silence); and the remaining choices listed at the end. The stated limits (Known limits) await his explicit acceptance too. Not built. It is slice 3's matrix amendment (section 2, "the two clock waits are slice 3's, and their matrix design is settled in an amendment round before that slice, not by its builder") and settles the points where sections 2 to 6 and the 2026-12-07 (2) amendment's provisional item 7 leave an implementer a design decision.
- **Fixed points (the maintainer's decisions, not argued here).** Hardware devices are peer sequencers on a shared clock: a master tells transit to start or stop and gives it tempo; it does not govern how much of transit's arrangement plays (2026-12-09 (2)). Where the incumbent DAWs agree on a behavior, transit follows it. A tempo change during play keeps the bar and the beat (ADR 0066). Play stays instant on the send side (2026-12-09 (3), ruling A). No automatic audible processing the user did not ask for. v0.8.0 is not complete until transit follows an external device's tempo (2026-12-07 (2), item 2 rule 4).
- **What stands.** Sections 1 to 6 and every earlier amendment, except the sentences item 13 replaces. In particular: the clock domains of section 1; the lock rule of four consistent beats (with item 2's definition of a consistent beat); the ±1% phase-correction bound; Freewheel while running at the last tempo until Stop; the read-only tempo field, the lock glyph and the EXT looks (2026-12-07 (2) items 6 and 7, confirmed by item 10 here); the refusals of real-time render and offline export while the effective source's mode is Transport and Clock; the feedback guard; the per-input delay's range and sign (section 6).

Terms used below: **the source** is the effective source whose mode is Transport and Clock or Clock only (2026-12-07 (2) item 3: states `missing`, `pending` and `following`); **following** means the source exists. Items 1 to 4 and 6 to 9 apply in both modes; item 5 is Transport and Clock only; item 5A is Clock only and says where it departs from items 1 to 4. **q** (also **u**) is the transport's unwrapped musical position in quarters (section 1), counted on through every cycle wrap; **p** is the rendered position, the material address that q wraps to in an engaged cycle, with its lap `L` (the loop iteration). Every rule below says which it uses: the follower's target, the count, the phase controller and the master's position are unwrapped; material placement, the published and retained positions, recording placement and the outputs' crossings use p and L; **saved(q)** the saved tempo map's session sample of q (`TempoMap::ticks_f_to_samples_f`, ADR 0066 rule 1.2) and **saved_inv(s)** its inverse. The **count** `c` of an F8 is the estimator's own numbering of the points of a counting run: the F8 received since the port's current opening (starting at 1), renumbered by count corrections (item 2.4, rule 2). It serves only the estimator (its window and fit) and diagnostics, as does the **received count** (F8 bytes actually received). **No position uses either.** Positions use the **fitted timeline**: `phi(t)`, the tick position (a real number) that the current fit assigns to host time t (item 2.3: d solving `a + b*d + k*d^2 = t`, `phi(t) = c_ref + d`, with `c_ref` the fit's reference count). The fit is built only from accepted points, and a count correction renumbers held-out points to agree with it, so `phi` is continuous in time through a lost or doubled tick and is never renumbered. The **tick** of an F8 is `round(phi(H))` for its stamp H. An **anchor** is a pair `(k1, q1)`: the musical position `q1` belongs to the whole tick `k1` of the fitted timeline; the anchored position at host time t is `q1 + (phi(t) - k1)/24`. Marks, anchors, the phase target, the retained position at a source Stop, Continue, Song Position, the running anchor and the join, a local Locate, Clock only's re-anchoring and recording placement all use the fitted timeline.

### 1. The receive path, timestamps and threads

1. **Stamp.** Every F8 takes the host arrival stamp the OS MIDI input callback already takes for the bytes it was delivered with (`host` in `ring.rs::push_bytes`, `InputEvent::host_arrival_ns` scale): one stamp per callback, so F8s delivered in one callback share a stamp (a **burst**). The backend's own timestamp (`backend_time_us`) is never used as H (section 1).
2. **The sync lane.** The input ring offers F8 to a separate preallocated single-producer lane of 2048 entries per port `(seq, clock ordinal, host stamp)` (section 6). The **clock ordinal** is a per-port counter of offered F8 only, incremented for every F8 the ring offers, including one it then fails to push; a gap in the ordinals the worker receives is exactly a lost F8. The shared `seq` (`sequence()`), which notes and every other message also consume, only orders F8 against the transport lane's FA, FB, FC and F2; a gap in `seq` alone is never clock loss. Which ports have the lane enabled: from installment 3a, every attached input port (for the MIDI Monitor's readout, item 12); from 3b, the source port also feeds the callback. A full lane sets a sticky loss flag: on the source port section 6's overflow policy (queued starts invalidated, position uncertain, safe Stop, reported); on any other port only that port's readout restarts; a decreasing stamp on such a port restarts its readout as well (it has no position to be uncertain about; added 2026-12-11 with installment 3a).
3. **The follower worker.** The ingress worker drains each port's sync lane and the source port's transport lane in `seq` order and owns, per port, the count and the received count (estimator bookkeeping and diagnostics), the windows and the estimator of item 2, in storage reserved when the port attaches (25 points for the control window, 2048 for the display window): no allocation, lock or OS call beyond the existing drain and park.
4. **Clock marks**. For each FA, FB and F2 of the source port the worker records a **mark** when the first F8 with a greater `seq` arrives, and resolves its **beat-one tick** `k1 = K(byte)`, the **first tick after the byte**:

   `K(byte) = max(tick(F8_before) + 1, min(floor(phi(H_byte)) + 1, tick(F8_after)))`, except for a Stop with no `F8_after`: `K(FC) = tick(F8_before) + 1`

   with `H_byte` the byte's stamp; `phi` the fitted timeline (the Terms), which says which ticks have passed, received or not; `tick(x) = round(phi(H_x))`; `F8_before` the last F8 received before the byte (by `seq`), its term omitted when there is none in the counting run; `F8_after` the first F8 received after it (for a Start, Continue or Song Position the mark waits for it; for a Stop, item 5.5, it counts only if it arrives within one period plus the band `R` after the Stop's stamp). The mark is `(transport seq, k1, timeline epoch, timeline revision, port opening generation)`, final when created: nothing ever amends it. Reasoning: MIDI makes the first Clock after Start (after Continue, after Song Position) beat one, and after a Stop the master's next clock is the one its song position points at. The fitted timeline names the first tick after the byte's time, `floor(phi) + 1`, whether that tick's clock was received, lost or doubled; received clocks only order the byte against its neighbors: the clock received before it cannot be the first after it (`max`), and the clock received after it is at the latest the first after it (`min`), which also corrects a byte delivered late in the same burst as that clock. For a Stop with no clock received after it (the master stops its clock with its Stop), nothing indicates a loss, so transit trusts what was received and does not consult the fitted timeline: the master's next clock is the one after the last clock received. Otherwise ordinary delivery delay would let the fitted timeline name a tick the master never sent (a judging round's case: clock 120 at 0 ms, Stop sent at 20.533 ms and delivered at 21.533 ms, tick 121's time has passed but tick 121 was never sent: `floor(phi) + 1` gives 122, the rule gives 121). The mark travels on a **mark lane** to the audio callback (a preallocated SPSC queue of 64), which keeps received marks in a table of 32 until each is **consumed** by the follow request naming its `seq` (items 5.2, 5.3, 5.8) or **released**: control sends a **mark horizon**, the lowest transport `seq` of the source port it has not yet admitted, refused or discarded, as an item on the Player's action lane, behind every request it has submitted (at most one horizon item per interface step, sent only when the value changed). The callback releases a mark or tombstone below a horizon only when it takes that horizon item from the lane; the lane is first in, first out, so every submitted request naming such a mark or tombstone has already been taken, and a request still in transit always finds its mark or its tombstone. A mark below the horizon that no taken request names is then released. A mark is never lost to coalescing or to later marks (a judging round's case: FA, four SPP, then F8 keeps FA's mark until the start consumes it). A mark is final; when the callback may use it is item 1.6's rule. A mark the callback discards (item 1.6) stays in the table as a **tombstone** (its `seq` only) until the mark horizon releases it, so a request that arrives for it later is refused rather than left waiting. If the mark lane or the table is full, the source port takes section 6's overflow policy (queued starts invalidated, position uncertain, safe Stop, reported). **Before a fit exists** (a **cold start**: the master sends Start with no clock before it, so the counting run has fewer than three accepted points), tick labels are the arrival order of the run (the first F8 is tick 1), so the first F8 after the byte is beat one, as MIDI defines it. Transit starts on that first clock (a delegated ruling, 2026-12-10, open to the maintainer's reversal): the follow start of item 5.2 resolves at the first F8, with `D0` its arrival frame plus the input delay, and plays on phase at a **provisional rate**: the last tempo followed from that device in this session, if there is one, otherwise the saved tempo map's tempo at the start position. Until a **valid fit** exists (item 2.3: at least three accepted points in the run and a tempo within 5 to 1000 BPM; an arrival rejected by the seed does not count, so with the second clock 4 ms late at 126 BPM no fit exists at the third clock), the timeline is the **provisional timeline** through the first clock: `phi(t) = k1 + (t - H_first)/T_prov`, unchanged by later arrivals. When a valid fit exists, `phi` becomes the fit's, the feed-forward rate becomes the fit's, and the remaining phase difference is removed by the controller (item 4.4 (f)), never by a jump. Meanwhile the state is Waiting, the tempo field shows the provisional tempo with the existing Waiting label in the hover pane's Tempo row (`(last measured)` when it is this device's last followed tempo, `(saved tempo until clock is measured)` otherwise), and nothing new is drawn. The opening omitted is then only the render lead, as in every other follow start. What a player hears when the provisional tempo is wrong: transit's first clocks run at the provisional rate, so when the fit becomes valid (normally at the third clock) it is off by about two periods' difference, `2*abs(T_true - T_prov)`, and the controller removes that by its decay law (item 4.4 (f)). Figures (the discrete controller of item 4.4, 48 kHz, 64-frame blocks, a 10 ms render lead; time measured from **adoption**, the presentation of the first block rendered after the snapshot that made the fit valid; script kept with the coordination note): session at 120 BPM, master at 126 BPM: the third clock arrives at 39.68 ms, adoption is at 50.7 ms, where transit is 2.41 ms behind; 0.81 ms remains 0.25 s after adoption, 0.27 ms after 0.5 s, 0.09 ms after 0.75 s. Session 120, master 90: adoption at 66.7 ms with transit 22.2 ms ahead; the correction runs at its 1% cap, then decays: 2.3 ms remains 2 s after adoption, 0.49 ms after 2.5 s, 0.10 ms after 3 s. The alternative, waiting for the fit, is under Alternatives considered.
   **A clock that resumes after a source Stop**. Many masters stop their clock with Stop and start it again with Continue or Start. After a source Stop, the first F8 that follows a source Start or Continue **re-anchors the phase** when it arrives more than one and a half periods (`1.5*T`) after the previous F8: the master's clock was silent beyond the delivery bound (half a period past its next tick, item 2's sufficient bound), so it had stopped. Re-anchoring is a cold start without the wait: a new counting run, with a new timeline **epoch** (item 1.6), begins at that clock; it is the beat one of the Start or Continue (for a Continue, its anchor is `(its tick, the master position)`, item 5.5); the old fit's rate is the provisional rate until the new run has a valid fit. Otherwise nothing is re-anchored and the fit continues; a delayed clock is one disturbed stamp, rejected by the seed and labeled by item 1.4's rule. Why not one period plus the band: a clock running through the Stop whose next arrival is delivered 4 ms late (a judging round's case: clocks at 0 and 20.833 ms, Continue at 30.533 ms, the next clock at 45.667 ms instead of 41.667 ms) leaves a gap of 24.83 ms, past `T + R` = 22.5 ms, and would re-anchor playback 4 ms late; against `1.5*T` = 31.25 ms it does not re-anchor, the clock is rejected as one late stamp, its tick is 122 (`round(phi(45.667))`), and the anchor (122, 5.0) sits exactly on the old grid. A clock that is merely rejected never re-anchors, for the same reason. A gap with **no** source Stop in it is a gap while running and never re-anchors: one lost clock leaves two periods with later arrivals on the old grid (the same-rate-offset rule, item 2.4); more than one beat is clock loss (item 1.8). Worked cases (120 BPM): a Stop, a pause of half a second and a Continue, the master restarting its clock 0.07 ms after the Continue: the gap is far beyond 31.25 ms, the clock re-anchors, anchor (121, 5.0) at that clock, and with a 10 ms render lead transit starts at q = 5.020, on the master's phase. With the clock running through the pause, the first clock after the Continue is on the old grid (or delayed less than half a period): nothing is re-anchored. Enumerated (script kept with the coordination note) for Continue after pauses from a quarter period to just under the expiry, at 60, 120, 250 and 300 BPM, Stop anywhere in the tick, the first clock 0.05, 1 or 5 ms after the Continue, and for a running clock the first clock after the Continue delivered 0, `R`, 4 ms or half a period minus 0.5 ms late: a master that keeps its clock running is never re-anchored and its phase is exact; a master that restarts its clock is re-anchored exactly whenever its clock was silent for more than `1.5*T`. The remaining case is a known limit: a master that halts and restarts its clock within `1.5*T` of its previous clock (a Stop and Continue less than about half a period apart: under 31 ms at 120 BPM, 125 ms at 30 BPM; quicker than a player presses two buttons) at a new phase.
5. **Snapshots.** After every F8 the worker publishes one Copy snapshot on section 6's SPSC queue to the audio callback: port opening and source generations, the fit of item 2 (its reference count `c_ref`, `a`, `b`, `k`, which define `phi`), the count and received count for diagnostics, the lock state, the count-uncertainty flag, the restart counter, and the running anchor of item 5.8. It also publishes the same Copy record, with the displayed tempo, to control's readout (a single-slot latest value, release and acquire) for the display, the idle grid and the MIDI Monitor.
6. **Timeline epochs and revisions**. Every published snapshot carries an **epoch** and a **revision**. The **epoch** increments at each new counting run, and only there: a cold start, a re-anchor after a source Stop (item 1.4), a port reopening. The **revision** increases with every snapshot the worker computes (every fit update, restart, re-anchor and cold start), and never repeats while the port stays open. A snapshot is **published** when it is successfully enqueued on section 6's SPSC queue; a snapshot held back while the queue is full is replaced by each newer one, so the snapshot that is eventually enqueued always carries a revision at least that of every snapshot computed before it. A mark carries the epoch and the revision of the snapshot it was resolved on, and the worker enqueues a mark only after a snapshot of that revision or a newer one has been published. The callback resolves a follow request against a mark only while the snapshot it holds has the **same epoch** and a **revision at least the mark's**; with an older revision the request stays pending until such a snapshot is adopted. The bound: the queue holds eight snapshots and the callback drains up to eight per block, keeping the newest, so a published snapshot is adopted at the next block's drain: **after publication** the wait is at most one block (1.3 ms at 64 frames, 10.7 ms at 512 frames, at 48 kHz), and playback then starts that much later, on phase (item 5.2). Publication itself: while a snapshot is held back because the queue was full, the worker retries it at every wake and parks with a timeout of one millisecond instead of waiting for the next F8, so a held snapshot is published as soon as the callback has drained room, whether or not another clock arrives. If the worker itself stalls before publishing, the mark stays withheld and the start waits, showing Waiting for clock, until clock resumes or a Stop cancels it; playback already running freewheels after expiry (item 3.2). That is the stated safe behavior, not a one-block guarantee. A mark whose epoch is **older** than the snapshot the callback holds is discarded, never translated to the new timeline (its first clock lies on a timeline that no longer exists). **Every follow request reaches a terminal outcome**: it is applied; or it is cancelled by a later command (a source or local Stop, a session replacement, a fault: ADR 0062's cancellation paths, through the Player's cancellation of held starts and pending locates); or the callback **refuses** it with the reason `position lost`, reported as the request's receipt, when its mark has been discarded (the request finds the mark's tombstone, or its pending mark is discarded when a newer epoch is adopted) or its port opening generation is stale. A request whose first following clock has simply not arrived yet is not refused: it waits, showing Waiting for clock, until a clock arrives (its mark is then created on whatever epoch that clock begins) or a command cancels it. The decision is the callback's, because only it sees both the mark and the snapshot it holds; the host learns it as an ordinary refusal receipt (R2 Play refused for a Play start or a Play join, R9 Locate refused for a Song Position Locate, ADR 0062 table A), never as a cancellation it issued. **A request that belongs to a Record group** (the recording start submitted when the master's Start or Continue releases XS{Record}, and a recording join, item 5.8) is a Record fact with a ticket, so it ends through the Record path, not R2: the Player sets the ticket's stage to `Failed(position lost)`, a terminal stage published before the action receipt (ADR 0062 section 4, stage before receipt). The host handles it as row O4 of ADR 0062 table A: the stage retires Record; in RecordPending (and in CountIn or WaitingForClock, which a follow start bypasses) the pass ends with `!` (`finish_recording`: nothing was captured, since no latch occurred, so the empty take is discarded and the recorder disarmed; the ticket's prepared resources, its capture buffers, MIDI journal and take file, are finalized once, as for any failed Record); the destination is by section 4's rule (StartPending while the current start group has an outstanding member, else Playing if playback is observed, else Stopped; for a recording start from XS{Record} or a recording join from Stopped there is no Play member, so Stopped); deferred commands are released once; and the status text is Tf for that reason, item 5.9 b's Note (**transit lost the device's position. Stop the device and start it again.**), once per ticket. The Record refusal receipt that follows the stage (R5) shows nothing new, because the stage already retired Record. Identity: O4 acts only on the current pass's ticket; an older ticket's `Failed` stage retires its own Record fact and changes nothing else (ADR 0062's observation rule), so a late failure cannot end a newer pass or revive a wait. A refused recording start or join leaves transit Stopped, not in XS: the player presses Record again, which waits in XS{Record} while the master is not known to be running. Until installment 3c every recording entry under follow is refused outright (installment 3b), so this path is first exercised in 3c. Its status text is item 5.9 b's Note (**transit lost the device's position. Stop the device and start it again.**), shown once per request identity. A refusal acts on the lifecycle only for the current request identity (ADR 0062: receipts retire their fact in every column, but phase changes require the current group or pass identity): a refused join enters XS only when it is still the current start group; a refusal arriving after a newer operation (a later Stop, start or locate) retires its fact and changes nothing else, so it can never revive a wait. So nothing a player asked for is silently lost: each request is applied, cancelled by a later command, or refused with a reason the player sees. The case that needs the refusal (a judging round's): at 300 BPM, a Song Position 64 is received at 1 ms and its mark resolved on the clock at 8.333 ms, epoch E; control is delayed and admits the Locate only at 250 ms; meanwhile the clock stopped, expired at 216.7 ms and returned at 225 ms, starting epoch E+1 with no source Stop (item 3.3). The callback discards E's mark when it adopts E+1; the Locate then finds the tombstone and is refused `position lost`, and the player sees the Note instead of a locate that would never happen. Nothing is amended or reordered. This makes both of a judging round's races impossible by construction: a Continue's mark of a re-anchored run placed on the old timeline (9.77 ms ahead), and, inside one epoch, a mark resolved after a fit restart placed on the fit before it. Worked case (a judging round's): after clock 120 at 0 ms at 60 BPM, arrivals at 13.889, 27.778 and 41.667 ms (180 BPM) make the fast step rule restart the fit on the third arrival; a Song Position received at 40 ms is resolved after that restart to tick 123, at revision r. If the callback still holds the snapshot from before the restart (same epoch, revision below r), the Locate waits; at the next block it adopts revision r and places tick 123 at 41.667 ms, as the new fit says, and the Locate is applied on phase at the first unrendered boundary (item 5.3). Placed on the old fit, tick 123 would have been at 125 ms, 83.3 ms late.
7. **The callback.** At most eight snapshots are drained per block; the newest of the current generations is kept (section 6). The callback converts stamps with the clock map's `host_to_frame` (section 1), owns the phase controller (item 4.4) and resolves pending follow starts (item 5.2). No estimator, sort, allocation, lock or send runs there.
8. **Expiry.** The callback treats the newest snapshot as current until the host time of its last F8 plus one beat (`24*b`) has passed, measured by mapping its block's presentation frame to H through the clock map; with no valid clock map it uses the snapshot's arrival readout plus elapsed output frames at the device rate. Expiry is item 3's clock loss. Before any valid fit in a counting run, the period in force for the expiry (on the worker and in the readout) is the provisional rate, else the slowest valid tempo's (5 BPM, a 12 s beat) (added 2026-12-11 with installment 3a).

### 2. Tempo recovery: a robust fit of the stamps against the count

This item replaces section 3's interval estimator (`m`, `MAD`, `J`, the accepted set `I`, `T_hat` as a mean of intervals, `A_n` as a median of projections). The reason, by a judging round's arithmetic, confirmed: an interval estimator throws away two intervals for every disturbed stamp and judges intervals against a band that a 1 ms grid breaks (300 BPM, 8.33 ms ticks, arrives as sixteen 8 ms and eight 9 ms intervals per window; the median is 8 ms and its MAD 0, so `J = 0.8 ms` rejects every 9 ms interval and 16 accepted intervals fall below the 18 an estimate needs). A fit of the stamps against the count judges each stamp once, uses all of them for rate and phase together, and averages quantization instead of rejecting it.

1. **Points and the window.** Each F8 of the current counting run is a point `(c, H_c)`: its count and its stamp, bursts included (equal stamps are allowed and are not uncertainty; a decreasing stamp is, item 2.5). The **control window** is the newest 25 points since the counting run's last restart (fewer after a restart). A counting run begins at the port's opening and restarts as item 2.4 says.
2. **The robust seed**. Points of an open run (item 2.4) are **held out** of the seed and the fit until a rule classifies the run or the run ends; the remaining window points are n, with reference count c (the newest) and `x_i = i - c`:
   - curvature: `k0` is the **slope trend**: with `b_line` the slope of the least-squares line through the accepted points of each refit, `k0 = (b_line(c) - b_line(c-6))/12` when both refits exist six consecutive counts apart within the counting run; otherwise the last such value is carried (zero at the start of a run). A line's slope over the window is the timeline's slope at the window's middle, which moves six counts in six counts, so its change is `2*k*6`. a median of second differences is not used, because delayed deliveries inflate second differences and bend the fit;
   - detrended stamps `h_i = H_i - k0*x_i^2`; slope `s0 = median over j of (h_j - h_(j-m))/m` with `m = floor(n/2)`; intercept `a0 = median of (h_i - s0*x_i)`;
   - the **acceptance band** `R = max(1.5 ms, 0.08*s0)`; a point is accepted when `abs(h_i - a0 - s0*x_i) <= R`.

   The medians make the seed immune to a minority of disturbed stamps; the band admits a 1 ms grid at every tempo; the slope trend follows a ramp's curvature without reacting to a few late deliveries.
3. **The fit.** On the accepted points, with 3 or more: the curvature k is `k0`, except that with 12 or more accepted points the free least-squares quadratic's curvature `kf` is used when it agrees with the trend (`kf*k0 > 0`, `abs(k0) >= 0.25*abs(kf)`, and `abs(k0)*144 >= 1 ms`, a curvature that moves the timeline at least 1 ms over half a window); then `a` and `b` are the least-squares line through `H - k*x^2`. With fewer than 3 accepted points the previous fit is kept and extrapolated (it supplies the anchor; the beat is not consistent). The outputs: the **anchor** `a` (the fitted host time of tick c), the **period** at c `b` (ns per tick), the curvature `k`, the tempo `B = 60e9/(24*b)`, and the RMS of the accepted residuals. An estimate outside 5 to 1000 BPM is invalid (not adopted, the beat not consistent, the last valid fit kept). The **phase target** at host time t is the count `c + d`, with d solving `a + b*d + k*d^2 = t - input_delay` (two Newton steps from `d = (t - a)/b`); its rate is `1/(b + 2*k*d)` ticks per ns. This count position is the fitted timeline `phi(t)` of the Terms; section 3's `q_target` reads `q1 + (phi(t) - k1)/24` for the current anchor `(k1, q1)`.
4. **Restarts: one rule per pattern, in a strict order**. Each new point's residual is taken against the previous fit's prediction, `r_c = H_c - (a + b + k)` of the fit referenced at the point before it; the point is **rejected** when `abs(r_c) > R` of that fit. A **run** is the consecutive rejected points of one sign, ending at the newest point; an accepted point, or a rejected point of the other sign, ends it (the latter starts a new run). Rejected points never enter the fit (item 2.2), so a run moves nothing until a rule below acts. At each new rejected point, with run length n, exactly one of the following applies, the first that matches:
   1. **Step**, the first of these that matches. With `s0` the seed slope of the fit before this point:
      - **fast**: `n >= 3`, the magnitudes of the run's newest three residuals grow by at least 1.5 ms from each to the next, the second growth is within half of the first, the newest magnitude exceeds 5.5 ms, and the slope of the line through those three stamps differs from `s0` by at least 1.2 ms (a large tempo change: no delivery delay of up to 4 ms on a 1 ms grid reaches 5.5 ms);
      - **slow**: `n >= 5`, the magnitudes of the run's newest five residuals grow by at least 0.5 ms from each to the next, those four growths differ from each other by at most 0.5 ms (a straight-line growth), and the slope of the line through those five stamps differs from `s0` by at least 0.4 ms (the arrivals themselves come at a new rate, not on-time arrivals measured against a fit that late deliveries bent).

      The window restarts at the first point of the matching three or five, and the slope-trend history is cleared (the carried curvature stays).
   2. **Same-rate offset**, when `n = 8`, rule 1 does not match, the run's own least-squares slope (its stamps against their counts) is within 1% of the fit's period b, and its residuals lie within `0.25*b` of each other. Then, with `m` the run's mean residual and `k = round(m/b)`:
      - when `k != 0` and `abs(m - k*b) <= 0.25*b`, a **count correction**: the run's points and every later count are renumbered by k (k ticks lost when positive, duplicated when negative), the window keeps its accepted points and takes the run at its new counts, and the fit, and so the fitted timeline, continue unchanged in time; marks, anchors, targets and positions are untouched, because none of them refers to the count;
      - otherwise a **latency shift**: the window restarts at the run's first point.
   3. **Drift**, when `n = 8` and neither rule 1 nor rule 2 matches: the window restarts at the run's first point (the slope-trend history is kept).

   The three are exclusive by construction (one ordered test per point, the first match acting, a match ending the run). Why a whole-period offset is corrected rather than reported: the master's clock is continuous, so eight on-rate arrivals all offset by about a whole number of periods cannot be a change of the master's position. Whether a pulse was lost, a pulse was doubled, or the input path's latency changed by a whole period, the master's true position is still the one the fit predicts in time; renumbering keeps transit on it, and the count agrees with the master again (in the first two cases exactly; in the third the count is k ticks off the master's own count, a known limit). A transient delay never qualifies: it would need eight consecutive deliveries late by the same whole number of periods on an unchanged rate.
5. **Count uncertainty** in Transport and Clock is set only by a decreasing stamp, a sync-lane loss (section 6's overflow policy), and the return of clock after Freewheel (item 3.3); a count correction (item 2.4, rule 2) never sets it. It is cleared only by an admitted source Start, Continue or SPP (section 3's phase resets). In Clock only it is cleared by the re-anchoring of item 5A.4. A port reopening starts a new counting run.
6. **A consistent beat** (every 24 points; section 3's four consecutive consistent beats lock): a full window with at least 20 of its 25 points accepted, the accepted residuals' RMS at most `max(0.6 ms, 0.03*b)`, no restart within the beat, the count certain, a valid estimate, and, from 3b while transit plays the source, a phase error of at most 2 ms (this is the lock criterion, which decides the Locked state; it is not an accuracy promise, which is item 11.3's table). This replaces section 3's `MAD/m`, the 22-interval and the 2% beat-to-beat conditions, which a smooth ramp of 2% per quarter fails by definition.
7. **The displayed tempo**, for the tempo field, the hover pane's Tempo row and the MIDI Monitor, nothing else. The **display window** holds the points the control fit accepted, of the current counting run, from the last 8 s of arrival time (at most 2048 points). Every 250 ms of arrival time the worker computes `B_line`, a least-squares line over the control window's accepted points, and `B_long`, a least-squares line over the display window (at least 25 points). Before a valid fit exists the shown value is the provisional tempo (item 1.4, with the Waiting label); from a valid fit until the display window holds 25 points the source is `B_line` (state Acquiring, `(measuring)`). In the **steady** state the source is `B_long`; a deviation `abs(B_line - B_long) >= 0.005*B_long` of the same sign in three consecutive updates enters **tracking**, which resets the display window to the newest 25 accepted points. In tracking the source is `B_line`, each update that still deviates resets the display window again, and three consecutive updates without deviation return to steady. A restart of item 2.4 also resets the display window. The shown value takes `round(source, 0.1 BPM)` whenever `abs(source - shown) >= 0.08 BPM`. Reasoning: tempo resolution from 1 ms stamps is about `B * 1 ms / D` over a window of duration D, so tenths need several seconds at high tempos (at 250.1 BPM the 1 ms slip recurs only every 250 ticks, one second); the 8 s window resolves them at every tempo up to 300 BPM, and the three-update persistence keeps a single slip inside the 25-point line (up to 0.7% at 300 BPM, for under 300 ms) from entering tracking.
8. **What it must reject, by source class.** DIN through an interface: serialization and polling, up to about ±0.5 ms per stamp. USB class-compliant: 1 ms delivery frames, bursts of two or more F8 sharing a stamp, and late deliveries of a few milliseconds. Each disturbed stamp costs one point, not two intervals.

**What the rules guarantee** (argued from the rules, independent of any fixture):

- For disturbances that neither expire the clock (item 1.8: no arrival for one beat) nor overflow reception (the sync lane): a single disturbed stamp (late, or delivered in a burst) never restarts the window, corrects the count or marks the position uncertain, because every rule needs a run of at least three rejected points (item 2.4).
- While a run is open its points are held out of the seed and the fit (item 2.2), so a disturbance moves the phase target only after a rule has classified it; until then the target is the previous fit's extrapolation.
- A run of at most four rejected points whose newest residual is at most 5.5 ms never restarts the window or corrects the count: the fast step needs a residual above 5.5 ms, the slow step five points, rules 2 and 3 eight. On a 1 ms grid, delivery delays of up to 4 ms give residuals of at most about 5 ms.
- For delivery delays that neither expire the clock nor overflow reception, delay alone never sets count uncertainty: only a decreasing stamp (impossible from in-order delivery on one port), a sync-lane loss and the return of clock after Freewheel set it. A stall longer than the expiry (at 120 BPM, for example, 600 ms against the 500 ms of one beat) is clock loss: while playing it is Freewheel, and the returning clock sets uncertainty (item 3.3).
- A count correction keeps the fitted timeline, and so the phase target, continuous by construction.

Nothing else below is a guarantee: every number is the **measured maximum over the named fixtures, grid phases and seeds** of a simulation that implements item 2 exactly (scripts kept with the coordination note: Python, 64-frame blocks at 48 kHz, a 10 ms render lead, the controller of item 4.4). Phase error is transit's presented position against the ideal source position. "1 ms grid": ideal stamps floored to a 1 ms grid; "phases": 20 grid phases (0, 0.05, ... 0.95 ms) unless stated. "USB": the grid plus a two-clock burst every 37 ticks and a 3 ms late delivery every 101 ticks (a burst and a late delivery share windows at ticks 101 and 111). "Adversarial": runs of 2 to 4 consecutive ticks each delayed by a uniform 0 to 4 ms, one run every 30 to 60 ticks, deliveries kept in order, 20 phases times 3 seeds, 90 s each.

| Measured: steady tempo, two minutes, 20 phases | Locked by tick | Beats failing after lock | Fewest accepted of 25 | Max phase error | Restarts, corrections, uncertainty | Shown value from 10 s to 2 min |
|---|---|---|---|---|---|---|
| 60 BPM, 1 ms grid | 97 | 0 | 25 | 0.87 ms | none | 60.0 throughout |
| 60 BPM, USB | 97 | 0 | 23 | 1.16 ms | none | 60.0 throughout |
| 120 BPM, 1 ms grid | 97 | 0 | 25 | 0.72 ms | none | 120.0 throughout |
| 120 BPM, USB | 97 | 0 | 23 | 0.75 ms | none | 120.0 throughout |
| 250 BPM, 1 ms grid | 97 | 0 | 25 | 0.95 ms | none | 250.0 throughout |
| 250 BPM, USB | 97 | 0 | 23 | 0.95 ms | none | 250.0 throughout |
| 300 BPM, 1 ms grid | 97 | 0 | 25 | 0.65 ms | none | 300.0 throughout |
| 300 BPM, USB | 97 | 0 | 23 | 0.79 ms | none | 300.0 throughout |

**Corrected 2026-12-11:** the lock column read 96. The rules give 97: item 2.6 requires a full window of 25 points and section 3 evaluates a beat every 24 new intervals, so the four consistent beats end at the 25th, 49th, 73rd and 97th Clock; the simulation evaluated its first beat on 24 points (at counts 24, 48, 72 and 96), without the full-window condition. The rules stand and the column follows them.

The shown value was also exact at 60.1, 120.1, 133.3, 250.1 and 300.1 BPM (three phases each, from 12 s to 60 s). No longer run was made; nothing is claimed for an hour.

| Measured: a judging round's delivery sequences at 300 BPM (ticks 1000 onward delayed, deliveries kept in order: a clock delivered late is stamped no earlier than the one before it; phases 0, 0.37, 0.5, 0.9 ms) | Restarts | Count corrections | Uncertainty | Max phase error |
|---|---|---|---|---|
| four ticks each delayed 7 ms | 0 | 0 | 0 | 0.67 ms |
| delays 8, 7, 8, 9 ms | 0 | 0 | 0 | 0.67 ms |
| delays 2, 3, 4 ms | 0 | 0 | 0 | 0.61 ms |
| delays 1, 2, 3, 4 ms; four ticks each delayed 4 ms | 0 | 0 | 0 | 0.78 ms |
| delays 2, 3, 4, 5, 6 ms (beyond the tested envelope; phases 0, 0.37, 0.8) | 0 | 0 | 0 | 0.58 ms |

| Measured: adversarial delivery, 60 phase-seed runs per tempo | Delayed runs | Max phase error | Step restarts | Latency-shift restarts | Count corrections | Uncertainty | Beats failing after lock |
|---|---|---|---|---|---|---|---|
| 60 BPM | about 2760 | 5.79 ms | 0 | 1 | 0 | 0 | 1 |
| 120 BPM | about 5640 | 2.16 ms | 0 | 5 | 0 | 0 | 5 |
| 250 BPM | about 11880 | 1.42 ms | 0 | 0 | 0 | 0 | 0 |
| 300 BPM | about 14280 | 1.22 ms | 0 | 0 | 0 | 0 | 0 |

**Corrected 2026-12-11 (measured on the built estimator: 5 latency-shift restarts at 120 BPM, where the simulation measured 6):** the build follows item 2.4 (the band is `R` of the fit in force) and item 2.2 (the seed's reference count is the newest remaining point), where the script banded with `max(1.5 ms, 0.08*b)` and referenced the seed at the newest arrival, held points included; with those two script choices the build gives the script's 6. The other columns are unchanged (the phase columns await 3b).

At 60 and 120 BPM a few long runs of rejected points (a delayed run followed by on-time points that the fit, pulled by delays inside the band, rejects) reached eight and took the latency-shift restart; the worst case was 5.79 ms at 60 BPM for under a second. No adversarial run set uncertainty or corrected the count.

| Measured: lost and duplicated ticks, 20 phases | Tempo | Corrected (of 20) | Corrected at | Max phase error | Uncertainty | Restarts |
|---|---|---|---|---|---|---|
| one tick lost | 120 and 300 BPM | 20 and 20 | the eighth arrival after the loss | 0.68 and 0.77 ms | 0 | 0 |
| two consecutive ticks lost | 120 and 300 BPM | 20 and 20 | the eighth arrival after the loss | 0.70 and 0.78 ms | 0 | 0 |
| one tick duplicated (same stamp) | 120 and 300 BPM | 20 and 20 | the ninth arrival after the duplicate | 0.71 and 0.75 ms | 0 | 0 |

The cost of requiring eight arrivals: a real lost tick is corrected about 0.17 s later at 120 BPM (0.07 s at 300); the player hears nothing meanwhile, because the run is held out of the fit and the fit keeps time (the phase error stayed under 0.8 ms throughout).

| Measured: sweeps 50 to 250 BPM and back (8 quarters held, the ramp, 16 held), 10 phases | Max phase error more than 2.4 s from a knee | Max within 2.4 s after a knee | Restarts | Uncertainty | Beats failing after lock |
|---|---|---|---|---|---|
| 2% per quarter (the specified sweep, 48.5 s), up | 1.30 ms | 2.09 ms | 0 | 0 | 0 |
| 2% per quarter, down | 1.30 ms | 1.60 ms | 0 | 0 | 0 |
| 5% per quarter (19.7 s), up | 1.10 ms | 4.22 ms | 0 | 0 | 11 |
| 5% per quarter, down | 1.62 ms | 3.53 ms | 0 | 0 | 6 |
| 10% per quarter (10.1 s), up | 1.21 ms | 17.9 ms | 8 | 0 | 19 |
| 10% per quarter, down | 2.65 ms | 7.98 ms | 1 | 0 | 42 |

**Corrected 2026-12-11 (measured on the built estimator: 8 restarts on the 10% per quarter upward sweep, where the simulation measured 7):** for the same two script choices as the adversarial table's correction; with them the build gives the script's 7. The sweep's source times use `ln` and `powf`, so this count is proven on Linux once before it is relied on.

| Measured: steps from 120 BPM, 20 phases times 4 step phases | Max phase error after the step | Back within 1.5 ms after (max) | Step restarts per case | Uncertainty, corrections |
|---|---|---|---|---|
| to 122.4 BPM (2%) | 2.12 ms | 0.65 s | 0 | none |
| to 126 BPM (5%) | 8.14 ms | 0.85 s | 1 to 2 | none |
| to 132 BPM (10%) | 8.89 ms | 0.85 s | 1 | none |
| to 156 BPM (30%) | 13.7 ms | 1.28 s | 1 | none |

**What these measurements say, and what they do not.** On these fixtures transit held within 1.2 ms at steady tempo, within 2.1 ms through the specified sweep, and under adversarial delivery mostly within about 2 ms, with one 5.8 ms excursion at 60 BPM. Faster sweeps reach about 4 ms (5% per quarter) and up to 18 ms (10% per quarter, near its top knee) for a short time; a sudden step reaches 8 to 14 ms for under 1.3 s. These are properties of this estimator on these fixtures, not limits of any possible follower: its rules wait for three to five rejected arrivals before believing a tempo change, which is the price of never mistaking a run of late deliveries for one. What a player hears: transit's MIDI parts and click stay with the device at steady tempo and through hand sweeps of the specified speed; after a sudden tempo jump, or near the end of a very fast sweep, they run several milliseconds off for up to about a second and settle. This is the received-clock direction; transit's sent clock is a different problem with its own bounds (ADR 0066).

### 3. Lock states, loss and recovery

1. **States** (section 3's, made exact). **Waiting**: no valid estimate in the current counting run (no clock, a clock whose estimates are invalid, or clock lost while transit is not playing). **Acquiring**: a valid estimate, not Locked. **Locked**: section 3's four consistent beats. **Freewheel**: clock lost while the Player plays (item 3.2). Missing (the port disconnected) and Position uncertain are overlapping warnings (2026-12-07 (2) item 7).
2. **Clock lost while playing.** Section 3's Freewheel stands: at expiry (item 1.8) while the Player plays, phase correction stops and the transport runs at the last fitted rate (item 2.3), held until Stop, without limit of time. Playing and recording continue. Clock lost while not playing (stopped, waiting for a source start, or a follow start not yet applied) is **Waiting** with the last valid tempo held (Tempo row `<bpm> BPM (last measured)`), not Freewheel: a master that sends clock only while it runs is normal, and no warning is shown for it.
3. **Clock returns.** A fresh counting run starts. While stopped, tempo is reacquired and can lock. While playing after Freewheel, in Transport and Clock, the count is uncertain (section 3: returning pulses cannot certify the missing count): the controller's rate follows the new fit as soon as it is valid, phase correction stays off, the state is Acquiring with Position uncertain, and lock and phase correction resume only after a source Start, Continue or SPP. In Clock only, item 5A.4 applies.
4. **Count uncertain while playing** (item 2.5: a decreasing stamp or a sync-lane loss): the same as item 3.3 from the moment it is set. A count correction (item 2.4) is not uncertainty and changes nothing a player hears.
5. **A master that sends clock while stopped** (common): tempo acquires and locks while transit is stopped; the tempo field, the idle grid and plug-ins' stopped tempo use it; a source Start then anchors position on the next F8 (item 5).
6. **A master that never sends Start.** Under Transport and Clock transit does not start from it: a local Play or Record waits for a source Start or Continue, and clock alone never starts or joins transit (item 5.9, the maintainer's decision). A master meant only as a tempo source is chosen as Clock only (item 5A).
7. **Unplug and replug.** Missing uses item 3.2's policy while playing; a reconnection is a new port opening and a new counting run, and the follower state starts from Waiting (2026-12-07 (2) item 3 rule 8); it never starts playback.

### 4. How the followed tempo drives the transport

1. **The saved tempo map is overridden, not replaced or scaled.** While following, the transport's tempo is the followed tempo alone: every saved tempo event, including tempo automation and every change of a multi-tempo session, is inactive (section 4), and the saved map is kept unchanged for when following ends. Meter events stay active (bars count in ticks). A document change that changes the tempo map is refused while the source exists, through ADR 0066's guard (check after the command, rollback, also in undo and redo), with **Tempo follows the external clock. Switch off EXT to change tempo.**, said once per gesture. Rule 1.10 of ADR 0066 is unaffected. No ADR 0066 re-anchor happens while following, because the map cannot change.
2. **Musical position is primary while following.** The callback advances q per block at the block's rate `v_seg` (item 4.4); q is continuous across rate changes (a rate change never moves the position, the property ADR 0066 holds for tempo edits). Internal and Transport-only modes keep ADR 0066's option A unchanged.
3. **What each kind of material reads while following: one placement rule** (it makes section 4's runtime map exact and keeps musical recording placement consistent with playback). While following, in either mode, **every clip and automation point is placed by its musical address, whatever its track's timebase**: the address of stored sample s is `t = saved_inv(s)`. Within a block covering q from `q0` to `q1`, an output frame `f` presents `q(f) = q0 + f*v_seg`, and material whose wrapped address p (with its lap) reaches t is placed at the first frame with `p(f) >= t`. MIDI notes and controllers, automation, the metronome, the cycle, markers used by playback and the play end are placed so. **Audio content plays at unit speed** (one session sample per `Fs/Fd` of output) from its clip's start, until its content ends, the next clip on its playlist starts (at that clip's address), or the next Start, Locate or Wrap; a frozen track's render is one such clip. **Entering a clip in its middle** (a Start, Locate, Wrap or join that lands inside it) reads it at the time it would have played since its start at the current followed tempo: `(p - t_start)*60/B` seconds of content, B the fit's tempo at that moment, clamped to the clip. No resampling, varispeed or time stretch is applied to any audio. There is no separate session-sample coordinate while following, so a punch-in, which is not a jump, changes no playback position.
   - **Why one rule.** Placing recordings by musical position while reading samples-timebase material at an elapsed-sample coordinate fails: with a saved tempo of 120 and a followed tempo of 60, a take begun at q=4 was stored at 2 s and, replayed from zero under the same clock, reached at q=2: two beats early (a judging round's example, confirmed). Under one musical rule the take starts at q=4 on replay under the same clock, and plays its content as it was recorded; played back without following, it sits at 2 s, the saved map's position of the bar where it was played.
   - **The timebase distinction does not apply while following**: it decides how material moves on a tempo edit (`engine::retime`), and the saved map cannot be edited while following (item 4.1). In Internal and Transport-only modes everything stays as ADR 0066 has it. **Decided by the maintainer, 2026-12-10** ("Recommendation is fine"): while transit follows an external clock, every clip starts on its bar, whatever its track's timebase. What it does and does not change, in plain words: it fixes where a clip **starts**; audio that is not warped still plays at the speed it was recorded at, so with a saved tempo of 120 and a followed tempo of 60 a MIDI note one beat into a take sounds one second after the take starts while following and half a second after it without following, while the drum hit in the audio stays one second in, as unwarped audio does under any tempo change.
   - **Plug-ins** get the musical position q (wrapped, with the lap), the effective tempo `60*Fd*v_seg` (section 4) and a sample position `round(saved(p))`. **Readouts and the published position** are `round(saved(p))`, so the playhead is drawn at its musical place and Bars|Beats reads the followed position.
4. **The phase controller** (section 3's, with four precisions). (a) The feed-forward rate is the fit's rate at the boundary's presentation time (item 2.3), so a ramp is followed by the fit's curvature, not by a lagging mean. (b) `v_seg = v + clamp(e/W, -0.01*v, +0.01*v)` with `W` **half a beat** (12 periods; the simulation's knee errors were dominated by detection, and half a beat halves the residual error away from knees against one beat), recomputed at the first block boundary after the callback adopts a new snapshot, with e evaluated at that boundary's presentation frame on unwrapped q, and held constant until the next adoption; so the musical rate changes at most once per received F8. (c) While the count is uncertain (Transport and Clock), in Freewheel and in Missing, `v_seg = v` (no correction term). (d) A cycle wrap changes p and L, never q or e; a local Locate rebases the target (item 5.10). (e) **Continuity is the controller's, not the fit's.** A restart of the fit (item 2.4: a step, a latency shift or a drift) can move the fitted timeline `phi`, and with it every anchored target, by up to the step's transient (a judging round's 120 to 156 BPM example: 0.0288 quarters, about 14 ms at 120 BPM); anchors are not moved, and what is heard never jumps: the error is removed by (f) (14 ms at 120 BPM, discrete controller, from adoption: 0.58 ms remains after 1.5 s, 0.07 ms after 2 s). (f) **What the correction does** (the decay law, in its continuous form; the controller acts once per received clock): with a phase error E, the rate offset is `E/W`, capped at 1% of the rate. An error of at most 1% of `W` (2.5 ms at 120 BPM, `0.01*30/B` seconds generally) decays as `E*exp(-t/W)`, with `W` half a beat (250 ms at 120 BPM). A larger error falls at the cap, 10 ms per second, until it reaches 1% of `W`, and then decays exponentially. Every statement in this amendment of how long a correction takes, and every test of it, uses this law with a residual tolerance at a stated time; none divides an error by 1%. Item 11.3's step rows measure exactly this heard error.
5. **Follow records.** Each change of `v_seg` is published as a new applied record kind, **Follow**, at its block boundary frame, with the frame, q, p, L and `v_seg`. Like a span (2026-12-09 item 1), a Follow record goes to the sender lanes and to the recording placement (item 6), and the lifecycle's evidence ledger counts its publication identity as skipped, never as a loss. Its meaning for every consumer: q is continuous at this frame and advances at `v_seg` from it. Spans keep their interval while following. Records are bounded by the received clock: 48 a second at 120 BPM, at most 400 at 1000 BPM, within the existing 2048-record ring.
6. **The tempo field while following** shows the displayed tempo (item 2.7) and is read-only, whatever the transport phase (2026-12-07 (2) item 7); its hover is the item 4.1 text. Switching EXT off (only while `exclusive_ok`) restores the saved map and the editable field.

### 5. Start, Continue, Song Position, Stop and loops

1. **Local Play and Record wait** (section 2: "Local Play/Record in clock-follow mode waits for the source"). A new lifecycle phase **XS**, "Waiting for external start", owns that wait; nothing is submitted to the Player in it. Its payload is the request kind, `Play` or `Record`; a `Record` payload has passed the reopen, armed-track and recording checks (Tr, Ta, Te) at entry and is checked again at release. Its cells, in ADR 0062 table A's notation:

   | Event | From S (source exists) | In XS |
   |---|---|---|
   | C1 Play, C2 PlayExact, C3 PlaySelection, C4 TogglePlay; MMC Play and Deferred Play; learned Play | the join of item 5.8 when the master is known to be running; otherwise XS{Play} (Tr), with item 5.9's Note | C4: S (the wait canceled); the others: no effect |
   | C5 Stop, C6 Pause; MMC Stop; learned Stop | (S's cells) | S; nothing submitted, cursor and retained unchanged; never Return to Zero |
   | C7 Record; MMC Record Strobe; learned Record | the join of item 5.8 with the record start (Tr, Ta, Te) when the master is known to be running; otherwise XS{Record} (Tr, Ta, Te), with item 5.9's Note | XS{Play} becomes XS{Record} (Ta, Te); XS{Record} becomes S |
   | C8 Locate, C13 ruler click; source SPP | (S's cells) | cursor and retained := at; XS kept |
   | C9 HalfSpeed, C10 Scrub | refused, **Half speed and scrub are not available while following an external clock.** | same |
   | C11 AllNotesOff | (S's cell) | release sent (tracked); XS kept |
   | C12 ResetSession, session replacement | (S's cell) | as S's cell; the wait canceled first |
   | Source Start, source Continue | follow start, item 5.2: SP | follow start with the payload: XS{Play} to SP, XS{Record} to RP with the record start (count-in and pre-roll bypassed, section 2) |
   | Source Stop | (12-06 ruling 4: no effect) | no effect; XS kept |
   | R13, V1 to V5 (fault, device trouble, replacement, MIDI transport lost) | (S's cells) | as S's cell, the wait canceled first (msg where S's cell has one) |
   | E1 render start | (refused: section 4, the effective source) | Tx |
   | L1 wanted loop changed | (S's cell) | as S's cell |
   | The source stops being effective, or its route becomes `blocked` or `ignored` | — | S, with **Stopped waiting: the sync source changed.** as a Note |

   XS is not `exclusive_ok` and is `transport_active()`; XS{Record} is `record_engaged` (the take is prepared, ADR 0062 C readers), XS{Play} is not. No receipt can belong to XS. Local Play or Record while the source's route is `ignored` (its Transport buttons switch off) is refused with **This device's Transport buttons switch is off, so it cannot start transit. Turn it on, or switch off EXT.**, instead of waiting for a Start that can never be admitted.
2. **The follow start** replaces "Clock-follow mode prepares on Start/Continue and begins at the device frame of the first following F8 plus the input delay ... slew toward the source" (section 2). An admitted source Start or Continue, with its resolved target `q_t` (section 2's Start and Continue rules, unchanged), is submitted at once as one Player request carrying the message's `seq`, the port opening and source generations, and the optional record start. The host phase is StartPending (or RecordPending) as for any submitted start; the second wait of section 2 ("its first following F8") lives in the Player, which holds the request until the mark for that `seq` is in its mark table (item 1.4) and the snapshot it holds has the mark's epoch and a revision at least the mark's (item 1.6); a mark of an older epoch is discarded (item 1.6). Then, with `k1` the mark's beat-one tick, the anchor `(k1, q_t)`, and `D0 = host_to_frame(t(k1) + input_delay)` where `t(k1)` is the host time the fitted timeline gives tick `k1`:
   - the target is `q_target(D) = q_t + (phi(t_D) - k1)/24`, with `t_D` the host time of frame D through the clock map minus the input delay, from the newest snapshot's fit (section 3, anchored at the mark's beat-one tick);
   - the mark comes from the callback's mark table (item 1.4); the request waits there until its mark arrives;
   - playback starts at the first block boundary `D_b >= D0` whose block is not yet rendered, **on phase**: at unwrapped `q_b = max(q_t, q_target(D_b))`, rendered at `p_b`, its wrap by the 2026-12-05 cycle classes counted from `q_t`, not at `q_t` late;
   - a MIDI note (any track, and its external outputs) whose note-on lies in `[q_t, q_b)` and whose note-off lies after `q_b` sounds from the first frame of that block and ends at its own note-off; a note wholly inside `[q_t, q_b)` is omitted; audio clips are entered by item 4.3's rule, so audio begins `D_b - D0` (a few tens of milliseconds: the render lead plus the interface step) into its stored content at the followed tempo; the late amount is counted (slice 4 shows it);
   - q from there follows item 4.4;
   - **outputs** (item 7) see the start as a start at `q_t`, the master's start position, not at `q_b`: its first crossings are already past and take the bounded late-start catch-up of 2026-12-09 item 3, and each output keeps its mode's rule exactly as without clock follow (item 7.2): when `q_t` is on a bar line (the master's Start at the top, or a Continue or Song Position on a bar line), a Pattern output's Start goes with transit's start and takes that catch-up instead of waiting for the bar line after `q_b`; when `q_t` is mid-bar, the Pattern output waits for the next bar line with its caption **Waiting for the next bar line**, as the maintainer's Pattern decisions require (a pattern device's first step lands on a bar line); a song output's Song Position names `q_t`'s sixteenth.

   Reasoning: transit can learn of the first F8 only after it arrives, and its rendered audio leads the device by its output latency plus the interface's step; starting at `q_t` and slewing at 1% (the old text) would leave transit's MIDI flamming behind the device for seconds and its audio behind the device until each clip ends, because audio plays at unit speed and never slews. Starting on phase costs the opening `D_b - D0` of the arrangement: audio begins that far into its content, a note wholly inside that opening is omitted, and a downbeat note still sounding is chased once. A Stop (local or source), a fault or a newer admitted start cancels the held request (the existing Player Stop cancellation, ADR 0062 C5). A request whose mark never arrives (a master that sends Start but no clock) waits; the status line says **Waiting for clock** (item 10.3) until a Stop.
3. **SPP.** Stopped, and in XS: section 2's cells (cursor and retained position, nothing submitted). While transit plays: section 2's tracked Locate, submitted with the SPP's `seq` like a follow start; the Player locates on phase at the first unrendered boundary at or after that mark's frame, to unwrapped `max(p/4, q_target(D_b))` with the anchor `(k1, p/4)` from the Song Position's mark (the target restarts from `p/4`, so the anchor is replaced there, never corrected toward the old one), wrapped by transit's cycle, with the same chase. In StartPending the pending start's target is not moved (section 2). SPP stays an absolute address from bar 1 and is not wrapped into an engaged cycle before locating (section 2; choice 10).
4. **Continue from a position.** As Start, with section 2's retained-position target (including a position before bar 1 and a preceding SPP); under Transport and Clock that target is the master position of item 5.5 (written by a source Stop or Song Position, never by a local Locate). The first F8 after FB stands for that position, consistent with how transit's own sender numbers a Continue (2026-12-09 (2) item 5 rule 3).
5. **Stop.** Section 2's cells: transit stops at the applied boundary and finalizes recording. **The retained position after a source Stop is the master's, not transit's**: when the count is certain, retained := `round(saved(p_next))`, where `p_next` is the master's next-clock position, `q1 + (K(FC) - k1)/24` with `K(FC)` the first tick after the Stop (item 1.4's rule, the same as for a Start: the master's next clock, the one its song position now points at) and `(k1, q1)` the current anchor (rebased by item 5.10), wrapped by transit's cycle. The retained position is written when `K(FC)` resolves: at the first F8 after the Stop, or one period plus the band after the Stop's stamp when none arrives (the transport has already stopped; only the retained value waits). A later Continue therefore resumes exactly where the master resumes, with no accumulated error from transit's later applied stop (a judging round's case: a Stop just before the master's q=1 clock retains q=1, not transit's q 1.06). When the count is uncertain, retained is transit's applied stop position. **Worked example** (120 BPM, 4/4, a period of 20.833 ms): the master starts at bar 1; FA's beat-one tick is the master's first clock, so the anchor is `(k1, q1) = (1, 0)`. Its 100th clock is lost; the fitted timeline keeps time. Later its 120th clock is lost too, and it sends Stop 0.3 ms after the time where clock 120 belonged, then keeps sending clock. `tick(F8_before)` is 119 (clock 120 never arrived), so the first term is 120; `floor(phi(H_FC)) + 1 = 121`, because the fitted timeline shows tick 120 has passed; `tick(F8_after) = 121`. `K(FC) = max(120, min(121, 121)) = 121`, and retained = `0 + (121 - 1)/24 = 5.0` quarters, bar 2 beat 2, where the master is. The last received clock plus one would give 120, `4.9583`, one tick (20.833 ms) early. On FB the master's next clock, its 121st, is FB's beat-one tick (`K(FB) = 121`) and stands for 5.0 quarters (item 5.4): transit and master resume together. Had the master stopped its clock with the Stop, no clock follows it, the rule trusts the last clock received (119) and names 120: retained 4.9583, one tick early. That cell (the master's final clock lost and the master also stopping its clock) is known limit 8. With no loss (clock 120 received) and no clock after, the rule names 121 however late the Stop is delivered (a judging round's 21.533 ms case included).

   **The pending retained value** (the master's position after a source Stop, from `K(FC)`, while it waits for a clock or for the wait to end). Under Transport and Clock the master owns the transport, so transit keeps the **master position** (the retained value a source Continue resumes from) apart from its own parked position and cursor:
   - (a) The pending value belongs to the Stop that created it; a later source Stop replaces it.
   - (b) A source Continue arriving while it is pending resolves it at once from what has been received so far (no clock arrived since the Stop, so `K(FC) = tick(F8_before) + 1`), writes it as the master position, and then proceeds from that position (item 5.4).
   - (c) A source Song Position arriving while it is pending cancels the pending write; the Song Position's position `p/4` becomes the master position.
   - (d) A source Start cancels it (Start names its own target).
   - (e) A local Locate while stopped moves transit's cursor and parked position only (section 2, C8); it does not cancel the pending value and never changes the master position. A later source Continue resumes where the master stopped (or at the master's Song Position, if it sent one), not at the local Locate: the master owns the transport. Transit's parked position and cursor show the local Locate until that Continue.
   - (f) The end of the wait (a clock received after the Stop, or one period plus the band without one) writes the master position, and also transit's parked position unless a local Locate has moved it since the Stop.

   The judging round's two cases (120 BPM, anchor (1, 0), clock 120 received, Stop just before tick 121, no clock after): a source Continue 10 ms after the Stop resolves the pending value at once to `120 + 1 = 121`, master position 5.0 quarters, and the first clock after FB (the master's 121st) stands for 5.0; a stopped source Song Position 64 at 10 ms cancels the pending write, the master position is 16.0 quarters, and a later Continue resumes there. A local Stop retains transit's applied stop position as today, and always cancels a held follow start.
6. **Loops while following an external master.** The master does not know transit's cycle, and by the maintainer's principle it does not govern how much of transit's arrangement plays: transit loops its own cycle on the shared clock, as a pattern device does. q and the count stay unwrapped; p wraps at the cycle end with section 4's musical-address rule and L advances; audio clips are entered at the cycle start by item 4.3; nothing is sent to or expected from the master at a wrap. The phase controller is unaffected by a wrap (item 4.4).
7. **Speed.** Half speed and Scrub are refused while following (section 2), with item 5.1's text, in every phase.
8. **Joining a running master (the maintainer's decision, 2026-12-10).** Local Play while the master is known to be running joins it on the beat from the running clock count; it does not wait for the master's next Start.
   - **Known to be running** means: on the source port's current opening, transit has seen a source Start or Continue that passed ingress validation (route `follow`, generations, cutoff), whether the lifecycle admitted it, held it or found it NoEffect (a Start received while transit already played counts; one refused in Rendering does not), and since that message's mark there has been no source Stop, no count uncertainty (item 2.5), no clock loss (item 1.8's expiry, stopped or playing) and no reopening of the port. A source SPP while known to be running moves the anchor to its own mark and position. A count correction (item 2.4, rule 2) **preserves** the running anchor: it does not touch the fitted timeline, so the position stays known. Only the three causes of count uncertainty (item 2.5), clock loss, a source Stop, an observation gap and a port reopening end it. Before any F8 follows the message, the master is not yet known to be running.
   - The worker keeps this **running anchor** (the message's `seq` and its mark's beat-one tick `k1`) and carries it in every snapshot; control keeps the target the message resolved to when it was received (Start: section 2's effective-cycle start or bar 1; Continue: the master position (item 5.5) at that moment; SPP: `p/4`). Any of the conditions above ending clears both.
   - **Observation gaps end it.** The running anchor is also cleared, and the master is not known to be running until a later Start or Continue is observed, whenever any transport message of the source port may have gone unobserved: its route leaves `follow` (the Transport buttons switch turned off, `blocked`, `suspended`, `ignored`), an ingress cutoff discards any of its messages, the transport lane reports a loss, following is switched off or the effective source changes, or the port reopens. So a Stop sent while the Transport buttons switch was off is never missed: switching it back on leaves the master unknown (a judging round's case).
   - **The join** is a follow start (item 5.2) with the running anchor's mark and target (the mark is kept for the anchor's lifetime: the mark table does not release a running anchor's mark), submitted for local C1 to C4 Play, MMC Play and Deferred Play and learned Play from Stopped. The Player starts on phase at the first unrendered block boundary, at unwrapped `q_target(D_b)`: where transit would be had it started with the master's Start; it renders at the wrap of that position by transit's own cycle counted from the anchor's target, with its lap (in a cycle `[0, 4)`, an unwrapped 4.1 renders at p = 0.1 on lap 1, and audio is entered there by item 4.3). A position named by C2 PlayExact or C3 PlaySelection is not used; the master decides the position. Item 5.2's chase applies to notes sounding at that position (note-on before the first frame of the start block, note-off after it). A local Record joins the same way with the record start, count-in and pre-roll bypassed (section 2's rule for external starts).
   - **The beat after a long time.** The join uses only the running anchor. When the master's Start was seen long ago, the count still gives the position exactly as long as every condition above held since; if clock was lost or the count became uncertain at any point in between, the master is no longer known to be running and transit does not join: it waits in XS with item 5.9 b's Note. Freewheel is never used to guess a join position.
   - A local playing Locate (item 5.10) does not change the running anchor: it describes the master, not transit.
   - If, when the Player resolves the join, the newest snapshot no longer carries that running anchor (it ended between admission and application), the Player refuses the request with reason `position lost`; for a Play join, the host's R2 cell for a refused join enters XS (R2 is the Play path only: a recording join ends through item 1.6's Record path) with the request's kind and item 5.9 b's Note, instead of Stopped.
9. **No Start seen: the master owns start and stop (the maintainer's decision, 2026-12-10).** Idle clock and running clock are the same byte, so clock with no Start seen cannot be told apart from a stopped master sending idle clock, a master whose transport messages are off, or a master already running before transit opened the port. Under Transport and Clock, clock with no Start seen is a stopped master: transit never starts itself and never joins mid-stream on clock alone, whether at opening the port, enabling following, a reconnection, or later. A local Play or Record waits in XS. The status line shows, once on entering XS, a Note for the case (the transport bar shows no text, item 10.2):
   - a. Clock arrives (Acquiring or Locked), and no source Start or Continue was seen on this opening, or a source Stop was seen since the last one: **The device is sending clock but transit has not seen it start. Start the device; if it is already playing, stop it and start it again.** This is the case of a master that was already running when transit started or when the port was enabled: no automatic join, no automatic start (the maintainer: a player's intuition is to restart the master; joining a beat transit never saw start would be crazy).
   - b. The master was known to be running, but its position was lost (count uncertain, clock lost, or a join refused as `position lost`): **transit lost the device's position. Stop the device and start it again.**
   - c. No usable clock (Waiting): no Note; the state text alone.

   In every case the master's next Start (or Stop, then Start) resolves it: XS admits that Start by item 5.1's cell and transit starts on phase (item 5.2).
10. **A local Locate while following and playing** (a ruler click, a marker, C8 or C13 in Playing; not a source SPP): transit moves where the player asked and stays on the master's ticks. At the Locate's applied frame `D_l` the follow anchor is **rebased** on the fitted timeline: `(k1, q1) := (phi(t_l), target)` (an anchor tick need not be whole here), with `t_l` the host time of `D_l` minus the input delay, so `q_target(D_l)` equals the target and no correction follows; nothing later touches it (a count correction does not, item 2.4). Keeping the old anchor instead would read a locate from q=8 to q=32 as 24 quarters of phase error, which the ±1% correction removes over about 2400 quarters, twenty minutes at 120 BPM (a judging round's arithmetic, confirmed). The beat relation between transit and the master after a local Locate is the player's choice; only the tick phase is kept. A local Locate while stopped changes only cursor and retained position (section 2).

### 5A. Clock only (the maintainer's decision 2026-12-10)

1. **The mode.** A new input mode **Clock only** (stored `"clock"`): the device is a tempo source and nothing more. transit owns its transport: local Play, Record, Stop, Locate, the cycle, count-in and pre-roll behave as in Internal mode, at the followed tempo. The device's FA, FB, FC and F2 and its MMC transport commands are discarded on the source port (neither the selected-source path nor the button path); learned transport mappings from that device stay local controls under its Transport buttons switch. There is no XS, no join and no Waiting for clock in this mode.
2. **What applies.** Items 1 to 4 and 6 to 9: the receive path, the estimator and lock, Freewheel, the overridden tempo map and item 4.1's refusal, the musical-primary render, Follow records, recording placement, regeneration for outputs, the Delay. The real-time render and offline export are refused as for Transport and Clock (2026-12-07 (2) items 6 and 7), because the tempo follows the device.
3. **An exact start on the next tick.** A local Play, and a record start or count-in start, starts **inside a block** at the frame of the next predicted F8: with `D_r` the first unrendered frame, the start frame is `D_k = host_to_frame(a + b*d + k*d^2 + input_delay)` for the smallest whole tick offset d whose frame is at or after `D_r` (item 2.3's fit); frames of that block before `D_k` render as stopped, and playback begins at `D_k` at the requested position; the anchor is `(tick of that F8, requested position)` on the fitted timeline. So transit's first clock tick coincides with the device's (within the fit's phase error), not up to a block late (a 512-frame block at 48 kHz would otherwise add up to 10.67 ms, a judging round's case). The start waits at most one tick period after `D_r` (20.8 ms at 120 BPM). Only tick phase follows: the device's beat position is unknown, because clock carries no downbeat, and transit's bars are wherever its own Play put them. With no valid tempo ever measured (Waiting), Play starts at once at the saved tempo at the start position (section 3's labeled fallback), unaligned, and aligns when clock arrives (item 5A.4).
4. **Tick phase only, and how uncertainty clears.** The phase target is the fitted timeline modulo one tick. When clock appears or returns while transit plays, after Freewheel, or after a sync-lane loss, the anchor is re-chosen as the tick nearest transit's current unwrapped position (so the correction is at most half a tick, applied by the ±1% controller, never a jump), and that re-anchoring **clears count uncertainty**: in this mode the count is only ever claimed modulo one tick, and the nearest tick re-establishes it. Lock then follows item 2.6 normally. Clock only shows no Position uncertain warning. Transport messages play no part (item 5A.1).

### 6. Recording while following

1. **Allowed.** A take with the source's Start or Continue from XS{Record} (section 2: Record engaged and a track armed), and a punch-in while following (C7 in Playing, unchanged). The count-in and pre-roll are bypassed for a source start (section 2). Freewheel, Missing and Position uncertain never end a take (section 3).
2. **Placement is musical.** Captured events and audio are stamped against device frames as today (section 4). The recording placement consumes the Start, Locate, Wrap, Stop and Follow records of the pass and maps a device frame d to unwrapped q by the record in force at d (`q = q_rec + (d - d_rec)*v_seg`), then to the wrapped address p and lap L. A take's stored positions are the saved map's positions of p, whatever the track's timebase: a MIDI event at `saved(p_event)` in its lap's take (rounded to model ticks with section 4's minimum-duration rules), an audio take's start at `round(saved(p_latch))`, each cycle lap's take starting at the saved position of the cycle start, its events at their wrapped addresses (never one lap beyond the cycle end). Audio keeps its device-aligned samples and duration; it is not stretched. Replayed while following the same clock, item 4.3 starts each take at its bar and plays its audio as recorded; replayed without following, it sits at the saved map's position of the bar where it was played. This replaces section 4's "Samples-timebase placement remains sample based" while following. A punch-in changes no playback position (item 4.3). A punch-out on the fly while following ends the pass at two ends that say the same musical thing in their own units (coordinator ruling, 2026-12-18): the MIDI ends, and keeps every event captured before it, at the saved position of the record-off's applied frame mapped as above, while the audio keeps the frames captured from the latch to the record-off at their real length, unstretched, its clip ending where that length puts it (with following off, ADR 0069 section 1.5's one end is unchanged). *Amended 2026-12-26, as built:*
   - **Distances.** A distance taken off an event is taken off in rendered time, before the frame is mapped to `q`, never off the mapped position. The delivery and the arrival (the delivery less the ingress lookahead, in device frames) are each projected to the frame rendered at the session's rate, and the heard delay is subtracted there. [ADR 0073](0073-takes-are-placed-by-a-per-take-placement-reference.md), Part 1.1, "While a clock is followed", has the rule, what is approximate at the ends of a take, and the limits.
   - **The record-off.** A captured offset at or past the saved position of the record-off is set to the last sample before it, before the track's shift is taken off: the event is kept, not placed where it was played.
   - **No laps.** The per-lap placement above (the lap L, each cycle lap's take, its events at their wrapped addresses in it) is not built, and following over a cycle promises none: the MIDI of every lap is placed in one take over the cycle, and distances are counted back in the lap of the delivery ([known issue](../known-issues/entries/follow-cycle-recording.md), [#733](https://github.com/transit-audio/transit/issues/733)).
3. **The journal** stores the pass's Follow records with its event batches, in section 4's additive, versioned journal extension, so recovery places events by the same records. A delayed drain gives the same placement as an immediate one (section 4). *Amended 2026-12-26, as built:* the journal holds no Follow records. The callback maps each event as it captures it, and the journal stores the mapped stamps, which recovery places by (ADR 0073, Part 1.1).
4. **ADR 0066 rule 1.10** (tempo-map changes refused while a take is engaged) is not involved: the followed tempo is not a document change (ADR 0066 rule 1.11), and its changes during a take are placed by the Follow records.

### 7. Sending while following

1. **Regenerate, never forward** (section 5). While following, the running clock's crossings are where the wrapped position p reaches `k/24` in each lap, under the Start, Locate, Wrap and Follow records (section 5's rounding: the first device frame at or after the exact crossing), not the arrival times of received F8. A Follow record begins a **continuous run** in ADR 0066's sense: the next crossing is the first the run had not reached at the record's frame, numbered on unchanged. At the eight-run limit the follow sender uses **ADR 0066 section 6, "The run limit"**, as accepted on main: the dropped run's remaining crossings are counted under its own progression and sent as an evenly spaced bridge before the incoming run, whatever kind of run was dropped, so no clock is lost; Follow runs are continuing runs under that contract. Installment 3b is bound to that section as accepted on main, including its bridge clocks and the ordering of transport bytes behind owed clocks (the sentences added to the 2026-12-09 amendment's items 1, 6 and 10 and to section 5 on 2026-12-10).
2. **Transport bytes** reach outputs only as the transit events the source causes, under each output's mode (2026-12-09 (2) item 3): a follow start or a join is a start from stopped at the master's position `q_t` (or the join's position), taken late with the bounded catch-up (item 5.2). A Pattern output's start that waits for a bar line while transit follows keeps its planned bar line by musical position, as the amendment 2026-12-10 (modes installment M1) states for clock follow.
3. **Idle clock** while stopped and following uses the fit's tempo B when Locked, the last valid tempo otherwise (section 5), latched at the next tick. It carries tempo, not the master's tick phase.
4. **Never back to the source.** The feedback guard stands: no output of the source's device sends sync (`same_midi_device`, 12-06 ruling 6). Nothing received is echoed, and no output is suspended merely because transit follows.

### 8. Latency: the input Delay

1. Section 6's `input_delay_ms` is the source port's **Delay** (-500 to 500 ms, default 0, sanitized by the installment 1b rule 3). It is added to the anchor's host time before the frame conversion, `D_n = host_to_frame(A_n + input_delay_ms*1e6)`, and to the mark's (item 5.2): **positive makes transit later**, the same direction as an output's Delay (positive sends later). It never moves captured stamps, note stamps or the session (section 6). Changing it needs `exclusive_ok` (installment 1b rule 1).
2. What it compensates: transit predicts the master's clock from arrival times, which lag the master by the MIDI input path, so transit sounds that much behind the device at its outputs; a negative Delay of that size brings them together. A positive Delay delays transit for a device whose audio reaches the listener later.

### 9. Real time

Item 1 places every step. The audio callback adds per block: the snapshot drain (bounded at eight), at most one `v_seg` computation, the mark lane's drain and the follow-start and locate resolution against the mark table of 32, one Follow record push, and the block mapping of item 4.3 (each tick lookup a linear scan of the saved map's events, ADR 0066's conversion functions, no allocation). The section 6 rule stands: no allocation, lock, wait, sort, estimator or OS send on the callback; any new `unsafe` under ADR 0013.

### 10. The user surface

1. **Audio Devices > MIDI.** The Follow row's segments become **Off**, **Transport**, **Transport and Clock** and **Clock only** (2026-12-07 (2) item 5). Clock only does not exist today: the rows offer Off and Transport, and the model's `SyncMode` (`crates/model/src/midi_sync.rs`) has Off, Transport and TransportAndClock; installment 3b adds `SyncMode::Clock`, its stored spelling `"clock"` (also for `following`), `midi.sync_input` with `mode: "clock"`, and the segment. The **Delay** label and field (that item's form) are shown on a row whose stored mode is Transport and Clock or Clock only, and on no other row. New input captions, for the requested source's row in `following`: mode Transport and Clock, route `follow`: **Following this device's tempo, Start, Stop, Continue and Song Position.**; mode Clock only: **Following this device's tempo only; its Start, Stop, Continue and Song Position are ignored.** The help entry `transport.sync_follow` reads: **Chooses this device as the sync source while EXT in the transport bar is on. Transport: transit follows its Start, Stop, Continue and Song Position. Transport and Clock: also its tempo; transit starts only when the device starts. Clock only: its tempo only; transit's own Play and Stop run the transport, in time with the device's clock ticks. One device at a time; choosing one turns the others Off. Change it while the transport is stopped.** `transport.sync_in_delay` reads: **Moves the followed position later (positive) or earlier (negative), -500 to 500 ms. A negative value makes up for the time the device's clock takes to reach transit.**
2. **The transport bar** shows only EXT and the read-only tempo field (the maintainer's glyph rule: no status text there). 2026-12-07 (2) item 7 is confirmed with these changes: the tempo field shows the displayed tempo with one decimal, `{:.1} BPM`, because it has a resolution of 0.1 BPM (item 2.7); the Waiting row also covers clock lost while not playing, with Tempo `<bpm> BPM (last measured)` when a tempo was measured; Position uncertain is entered only by item 2.5's causes, with no change to its texts (Transport and Clock only). The EXT looks table is unchanged: no new look; Clock only uses the same looks as Transport and Clock, without the Position uncertain triangle. The hover pane's Mode value can read **Clock only**, and, for Transport and Clock only, a **Device** row follows the Timing row: **Playing** (known to be running, item 5.8), **Not seen starting** (clock arriving, no Start seen, item 5.9 a), **Position lost** (item 5.9 b) or **Stopped** (otherwise). While XS waits, the pane's what-to-do line (after the Missing, Freewheel and Position uncertain lines, which come first) is **Start the device; if it is already playing, stop it and start it again.** in case a and **Stop the device and start it again.** in case b.
3. **Lifecycle state texts** (ADR 0062 S2f's state producer, the status line): XS shows **Waiting for external start**, with item 5.9's Note on entry; StartPending or RecordPending holding an unresolved follow start shows **Waiting for clock**; a join and a Clock only start show the ordinary StartPending and Playing texts. The Play button shows its StartPending look in XS; the Record button its RecordPending look in XS{Record}.
4. **New refusal and note texts** (exact): item 4.1's tempo text, item 5.1's half-speed text, its Transport-buttons text and its Note, item 5.9's two Notes, and the captions and pane values of item 10.1 and 10.2.

**What each state shows**:

| State | EXT (transport bar) | Hover pane | Status line |
|---|---|---|---|
| Transport and Clock, master known to be running, transit stopped | lit | Device: Playing | nothing until Play; Play joins: Play pending, Playing |
| Transport and Clock, clock arriving, no Start seen (including a master already running when the port opened) | lit | Device: Not seen starting | Play: Waiting for external start, Note 5.9 a |
| Transport and Clock, position lost | lit (triangle while Position uncertain applies) | Device: Position lost | Play: Waiting for external start, Note 5.9 b |
| Transport and Clock, no clock | lit | Waiting; Device: Stopped | Play: Waiting for external start |
| Transport and Clock, master's Start received, first clock not yet | lit | as its lock state | Waiting for clock |
| Clock only, clock arriving | lit | Mode: Clock only; its lock state | Play: Play pending, then Playing (within one tick) |
| Clock only, clock lost while playing | lit, triangle | Freewheel | Playing |

### 11. Tests

All device-free, injected stamps and readouts, every text asserted, one recorded negative control per new test (runbook).

1. **The receive trace harness** (the receive counterpart of the sender's loop trace harness): bytes with injected host stamps into the real input ring (`push_bytes_at`), the real ingress worker drained step by step, the real audio callback driven with a scripted device clock map and chosen block partitions, and the real sender behind it with the pulse-counting receiver models; per tick it records the fit (`a`, `b`, `k`, accepted count, RMS), the restarts, the displayed tempo, the state, the uncertainty flag, q, p, L and the presented frame of each crossing. Item 2's tables are its first acceptance targets: each row is a test on the same named fixtures, grid phases and seeds, against the **acceptance bounds** listed in item 11.3. They are acceptance bounds for the built estimator on those fixtures, chosen with a margin above the simulated maxima for differences of arithmetic and timing between the simulation and the build; they are not physical limits, and passing them proves those fixtures, not a general bound. Its oracle is the ideal source q at each device frame, never a quantity the estimator reconstructs (the Gate's rule).
2. **Cases that must exist**, at 48 kHz and block partitions 1, 17, 64, 128 and 512 unless stated:
   - item 2's steady table at 60, 120, 250, 250.1 and 300 BPM on a 1 ms grid and the USB fixture over the 20 grid phases of the table (lock by tick 97, corrected 2026-12-11 with item 2's steady table, no beat failing after lock, at least 23 of 25 accepted, the measured phase maxima, the shown tempo exact after 10 s);
   - a judging round's three delivery sequences at 300 BPM (four ticks each delayed 7 ms; delays of 8, 7, 8 and 9 ms; delays of 2, 3 and 4 ms): no uncertainty, no restart, no count correction; and the adversarial delivery table (runs of 2 to 4 ticks delayed up to 4 ms at 60, 120, 250 and 300 BPM);
   - a lost tick, two lost ticks and a duplicated tick at 120 and 300 BPM: each corrected by rule 2 eight ticks later, no uncertainty, within the table's phase maxima; and the out-of-envelope case (five ticks delayed 1, 2, 3, 4 and 5 ms) with its stated outcome;
   - the DIN fixture (alternating ±250 µs) and a single 2 ms late stamp at 120 BPM (rejected, no effect);
   - item 2's sweep table: `tempo_ramp_50_to_250` at 2% per quarter (50 BPM for 8 quarters, then `B(q) = 50*1.02^(q-8)` to 250 BPM, then 250 for 16 quarters; source time `t(q) = 1.2*q` seconds through 8 and `9.6 + 1.2*(1 - 1.02^-(q-8))/ln(1.02)` after it, solved numerically for the pulses), up and down, DIN and grid, within item 11.3's bounds; at 5% and 10% per quarter within item 11.3's bounds;
   - item 2's step table, including `a_tempo_step_never_marks_the_count_uncertain_or_corrects_the_count` (2%, 5%, 10% and 30%, 20 grid phases and 4 step phases);
   - `clock_dropout_while_playing_freewheels_and_keeps_the_take`, at exactly and just past one beat; `clock_returns_after_dropout_rate_follows_position_uncertain_until_spp`;
   - `a_burst_and_a_stall_never_restart_or_correct`, `a_decreasing_stamp_marks_uncertain`, `a_gap_in_the_clock_ordinal_takes_the_overflow_policy_and_a_seq_gap_from_a_note_does_not`, `too_few_accepted_points_keep_the_previous_fit`, `the_restart_rules_are_exclusive_and_ordered` (a run matching the step test at its fifth point never reaches rule 2; a same-rate run at its eighth point takes rule 2, a drifting one rule 3);
   - `marks_survive_until_consumed` (a judging round's FA, four SPP, then F8: the start resolves), `a_full_mark_table_takes_the_overflow_policy`;
   - `continue_after_a_source_stop_resumes_at_the_masters_position` (a Stop just before a clock, transit's stop 30 ms later; repeated Stop and Continue accumulate no error);
   - `known_running_ends_across_an_observation_gap` (Start seen, Transport buttons off, the master's Stop, buttons on, Play: XS, not a join), and one case per item 5.8 condition;
   - `a_join_inside_a_cycle_renders_the_wrapped_address` (cycle `[0, 4)`, unwrapped 4.1, rendered 0.1 on lap 1), `recording_on_a_later_lap_is_placed_inside_the_cycle`, `a_local_locate_while_following_rebases_without_a_correction` (q=8 to 32: no phase error after the locate);
   - `clock_only_starts_inside_the_block_on_the_next_tick` (512-frame blocks: the first presented tick within the fit's phase error of the device's), `clock_only_reanchoring_clears_uncertainty_and_relocks`;
   - `a_take_recorded_while_following_replays_on_its_bar_under_the_same_clock` (saved 120, followed 60, take at q=4, replayed from zero: it starts at q=4), and without following at the saved map's position;
   - `outputs_see_a_follow_start_at_the_masters_position` (a followed Start at the top: a Pattern output starts with the master, catching up, without waiting for the bar line after transit's on-phase entry), `a_followed_continue_mid_bar_keeps_the_pattern_rule` (a followed Continue at bar 2 beat 2: a Pattern output waits for bar 3 with **Waiting for the next bar line**; a song output names bar 2 beat 2's sixteenth);
   - `clock_while_stopped_locks_and_feeds_the_idle_grid_and_the_field`, `clock_lost_while_stopped_is_waiting_not_freewheel`;
   - `start_mid_stream_starts_on_phase_with_the_chase` (Start at a random phase of a running clock, render leads of 1, 5 and 30 ms: the first presented frame's q equals the ideal source q within one sample, a note-on at `q_t` with its off after `q_b` sounds once from the first frame, a note wholly inside `[q_t, q_b)` never sounds), and its negative control with the old late-start rule;
   - `song_position_then_continue_anchors_at_the_first_clock_after_continue`, also with SPP followed by Continue in one input callback and with Continue before bar 1;
   - `spp_while_playing_locates_on_phase`, `local_play_waits_in_xs_then_source_start_starts`, every XS cell of item 5.1, `start_without_clock_waits_for_clock_until_stop`;
   - `a_cycle_wraps_on_transits_grid_while_the_count_runs_on` (a four-bar cycle, a master that never sends SPP: wraps exact, phase lock unaffected, audio clips entered at the cycle start);
   - `every_clip_is_placed_by_its_bar_while_following` (samples- and ticks-timebase audio clips and automation by their musical addresses, audio content at unit speed, entering a clip mid-way at the followed tempo's elapsed time, the published position at its musical place);
   - `recording_while_following_places_by_follow_records` (a MIDI take and an audio take across a ramp and a wrap; delayed drain equals immediate drain; journal recovery gives the same placement);
   - `sending_while_following_regenerates_from_follow_records` (an output's crossings within one sample of p's crossings, every crossing identity sent once through ADR 0066's run limit, nothing to the source's device);
   - `local_play_joins_a_known_running_master_on_the_beat` (a Start seen while transit played, a local Stop, then Play: the first presented q equals the ideal source q within one sample, also with a cycle engaged), `a_join_after_a_long_run_uses_the_count`, `no_join_after_clock_loss_or_uncertainty_waits_with_the_note`, `a_join_whose_anchor_ends_before_application_waits`, `clock_with_no_start_seen_waits_never_starts` (also at port opening and after a reconnection with the master running), `the_next_start_resolves_the_wait`, `clock_only_play_starts_on_the_next_tick_at_the_cursor`, `clock_only_ignores_start_stop_continue_spp_and_mmc_transport`, `clock_only_reanchors_to_the_nearest_tick_when_clock_returns`, and every row of item 10's state table;
   - `a_count_correction_keeps_the_master_known_to_be_running` (a lost tick at 120 BPM corrected, then a local Stop and Play: transit joins, no `position lost`), `stop_and_continue_after_a_corrected_lost_tick_resume_with_the_master` (item 5.5's worked example: retained 5.0 quarters, never 4.9583), `a_start_placed_before_a_lost_first_clock_has_that_clock_as_beat_one` (120 BPM, clock 100 lost, FA between 100 and 101: beat one is tick 101, the first clock after Start, with no correction step and no slew), `a_song_position_between_clocks_104_and_105_after_a_lost_clock_anchors_at_105` (clock 100 lost, Song Position 64 between 104 and 105: position 16.0 quarters at tick 105, unchanged by the correction at 108), `a_local_locate_after_a_lost_clock_keeps_the_players_alignment` (locate to 32 quarters at clock 106: target 32 + 2/24 at clock 108 and after the correction), `the_first_tick_after_a_byte_matches_the_enumeration` (item 1.4's rule for Start, Continue, Song Position and Stop against the truth over the full enumeration of the known limit: every cell outside the listed ones right, every listed cell off by exactly one tick in the stated direction), a judging round's two cases (clock 100 lost and Start 0.3 ms after its time: beat one 101; clock 120 lost and Stop 0.3 ms after its time with clock continuing: retained 5.0 quarters), `a_cold_start_begins_on_the_first_clock_at_the_provisional_rate` (session 120, master 126: from adoption: at most 1.0 ms remaining 0.25 s after adoption and 0.15 ms after 0.75 s, no jump; session 120, master 90: at most 3.0 ms after 2 s, 0.7 ms after 2.5 s and 0.15 ms after 3 s), `a_rejected_early_clock_keeps_the_provisional_rate_until_a_valid_fit` (126 BPM, arrivals at 0, 23.841 and 39.683 ms: no fit at the third clock, Waiting, provisional tempo shown), `a_clock_resumed_after_stop_re_anchors_the_phase` (a half-second pause: start at q = 5.020 with a 10 ms lead), `a_delayed_clock_after_continue_never_re_anchors` (a judging round's 45.667 ms case: anchor (122, 5.0) exactly on the old grid), `rapid_stop_continue_presses_never_place_a_mark_on_an_older_epoch` (Stop and Continue repeated with the callback holding the old snapshot when each Continue's mark arrives: every start waits for its epoch's snapshot and starts on phase), `a_mark_resolved_after_a_fit_restart_waits_for_its_revision` (a judging round's 60 to 180 BPM case: the Song Position at 40 ms is placed at 41.667 ms, never at 125 ms), `rapid_stop_continue_with_a_fit_restart_between_never_uses_an_older_revision`, `a_mark_of_an_older_epoch_is_discarded_and_no_request_is_lost` (a source Stop canceling a pending Song Position Locate, then Continue and a re-anchor; a port reopening), `a_full_snapshot_queue_coalesces_to_the_newest_revision_before_the_mark`, `a_held_snapshot_is_published_without_another_clock`, `a_song_position_across_clock_loss_recovery_is_refused_position_lost` (a judging round's 300 BPM case: refused with the Note, no pending fact left), `every_follow_request_reaches_a_terminal_outcome` (applied, cancelled, or refused, over start, join and Song Position Locate with discard, tombstone and stale generation), `a_stale_refusal_never_revives_a_wait` (a refused join's receipt arriving after a newer Stop or start changes nothing but its own fact), `a_tombstone_outlives_a_request_in_transit` (control admits and submits a request for seq 42 and then sends horizon 43: the callback releases tombstone 42 only after taking request 42, which is refused `position lost`), and for 3c: `a_recording_start_across_clock_loss_recovery_fails_its_ticket_with_position_lost` (a judging round's case: 300 BPM, XS{Record}, Start at 1 ms resolved at 8.333 ms in epoch E, last clock at 16.667 ms, expiry at 216.667 ms, recovery into E+1 at 225 ms, control admitting the recording start at 250 ms: stage `Failed(position lost)`, O4 ends the pass with an empty take discarded and resources finalized, Stopped, the Note once, the later R5 silent), `a_recording_join_refused_ends_through_o4`, `an_older_tickets_failed_stage_does_not_end_a_newer_pass`, `a_halt_and_restart_within_one_and_a_half_periods_is_corrected_by_the_latency_shift_rule`, `a_clock_running_through_a_pause_is_not_re_anchored` (anchor (122, 5.0), phase continuous), `a_lost_clock_while_running_never_re_anchors`, `the_correction_follows_the_decay_law` (14 ms at 120 BPM, from adoption: at most 0.8 ms after 1.5 s and 0.15 ms after 2 s), `the_provisional_rate_is_the_last_followed_tempo_of_that_device`, `a_stop_with_no_clock_after_trusts_the_last_received_clock` (a judging round's case: clock 120 at 0 ms, Stop delivered at 21.533 ms: retained 5.0 quarters), `continue_while_the_retained_value_is_pending_resolves_it_at_once` (Continue 10 ms after the Stop: master position 5.0), `song_position_while_the_retained_value_is_pending_cancels_it` (Song Position 64 at 10 ms: master position 16.0), `start_while_pending_cancels_it`, `a_local_locate_while_stopped_does_not_change_where_a_master_continue_resumes`, `a_fit_restart_moves_the_target_and_the_heard_position_follows_at_the_rate_limit`, `a_mark_resolved_during_a_tempo_step_carries_only_the_step_transient` (a Start resolved during the first rejected arrivals of a 10% step: its position error stays within item 11.3's step bound), `a_stall_longer_than_the_expiry_freewheels_and_sets_uncertainty_on_return`;
   - `tempo_edit_refused_while_following`, the input Delay's sign (a +10 ms Delay presents every crossing 480 samples later), the snapshot race scripted (never timed), and the callback allocation and send gates over adoption, the follow start, loss and wrap.

3. **Acceptance bounds** (phase error against the ideal source position, on item 2's named fixtures, phases and seeds; every other column of item 2's tables, such as lock by tick 97 (corrected 2026-12-11 from 96, with item 2's steady table), at least 23 accepted, no restart, no count correction and no uncertainty where the table shows none, is required exactly):

   | Fixture | Acceptance bound | Simulated maximum |
   |---|---|---|
   | Steady, 60 to 300 BPM, 1 ms grid and USB | 1.5 ms | 1.16 ms |
   | The judge's delivery sequences and the out-of-envelope row at 300 BPM | 1.0 ms | 0.78 ms |
   | Adversarial delivery, 120, 250 and 300 BPM | 3.0 ms | 2.16 ms |
   | Adversarial delivery, 60 BPM | 7.0 ms | 5.79 ms |
   | A lost, two lost or a duplicated tick, 120 and 300 BPM | 1.0 ms, and corrected by the ninth arrival | 0.78 ms, the eighth or ninth |
   | The specified sweep (2% per quarter), up and down, more than 2.4 s from a knee | 1.5 ms | 1.30 ms |
   | The specified sweep, within 2.4 s after a knee | 3.0 ms | 2.09 ms |
   | Sweep at 5% per quarter, away from / near a knee | 2.0 / 5.0 ms | 1.62 / 4.22 ms |
   | Sweep at 10% per quarter, away from / near a knee | 3.5 / 20 ms | 2.65 / 17.9 ms |
   | Step 2% / 5% / 10% / 30% from 120 BPM | 3 / 10 / 10 / 15 ms, back within 1.5 ms by 1.0 / 1.0 / 1.0 / 1.5 s | 2.12 / 8.14 / 8.89 / 13.7 ms; 0.65 / 0.85 / 0.85 / 1.28 s |

### 12. Installments

Prerequisites: none for 3a. For 3b, ADR 0066's main installment (T2: the conversion functions, the Tempo record's run rules, the run limit) landed, so the callback's position code and the sender's run rules are not rewritten twice at once. Each installment lands with its surface (2026-12-07 (2) item 2 rule 1), its tests, and a hardware check by the maintainer with a pattern-style hardware sequencer as the clock master.

- **3a, the estimator, seen in the MIDI Monitor.** Its own receive path: the sync lane on every attached input port (item 1.2), the worker's per-port count, windows, fit, restarts, uncertainty, lock and displayed tempo (items 1 and 2), and the per-port readout to control. It needs no audio callback and no device mapping: everything is in host time, and its lock is item 2.6 without the phase condition (no rendered phase exists until 3b). Evidence: the harness's worker-level cases, with item 2's tables computed on stamps alone (the tempo, accepted counts, restarts, uncertainty and shown values; the phase columns are 3b's). Visible: the MIDI Monitor's clock-rate readout uses this estimator and display rule and shows the lock state, in place of its display-only `ClockRate`. Hardware check: run the sequencer at 120 BPM, then turn its tempo by hand: the Monitor's tempo reads the device's tempo to its tenth, locks within about two seconds, follows the turn, and does not flicker.
- **3b, Transport and Clock and Clock only, without recording.** XS, the follow start, the join and the no-Start-seen rule (items 5.8 and 5.9), Clock only (item 5A, with `SyncMode::Clock` and its segment), on-phase SPP, the block mapping, Follow records, the controller, Freewheel, the tempo guard, the sender under follow, the input Delay, and the surface of item 10; real-time render and export refusals already exist. Until 3c every recording entry path while the source exists (the Record button and command, MMC Record Strobe, a learned Record, XS{Record}, a joining Record, a punch-in, a count-in Record in Clock only) is refused with **Recording while following an external clock is not available in this build.** Hardware check: choose Transport and Clock, start the sequencer: transit starts on its downbeat and holds against it for several minutes; turn the tempo: transit follows without drifting; stop: transit stops; Continue after Song Position from the device; loop bars 1 to 2 in transit while the device runs a four-bar pattern: transit loops, the device plays on; pull the cable while playing: EXT shows the triangle and transit keeps playing; stop transit alone while the device plays, press Play: transit joins on the beat; start the device first, then enable following: Play waits and the status line says to restart the device; choose Clock only: Play starts transit at once in time with the device's ticks, and the device's Start and Stop do nothing to transit.
- **3c, recording while following.** XS{Record}, a joining Record, Clock only recording with count-in, the musical placement, the journal extension and recovery, punch-in. Hardware check: record the sequencer's audio and a MIDI part while following through a tempo turn, then play the take back with EXT on and off.
- Slice 4 then shows the late, freewheel and uncertainty counts. The hardware checks with a pattern-style sequencer cannot certify Song Position and Continue (such devices typically do not send them) or journal recovery; those rest on the device-free tests.

### Implementation notes (installment 3a, 2026-12-11)

The build follows this record's text in four places where the simulation script that produced item 2's tables did otherwise:

1. **The slow step's growths** (item 2.4, rule 1): the four growths "differ from each other by at most 0.5 ms" is compared pairwise (largest minus smallest); the script compared consecutive growths only.
2. **The rejection band of item 2.4** is the acceptance band `R` of the seed that produced the fit in force ("`R` of that fit"); the script used `max(1.5 ms, 0.08*b)` with the fit's period.
3. **The display window** (item 2.7) holds only the points the control fit accepted; the script held every point and rejected outliers inside its own long line.
4. **The seed's reference count** (item 2.2) is the newest of the remaining (not held out) window points; the script referenced it at the newest arrival, held points included. The detrending `k0*x^2` makes the seed slope `s0` depend on the reference, which moves the step tests' comparisons with `s0` and the band.

Measured on the built estimator's tests (2026-12-11): with the script's choices 2 and 4 substituted, the build reproduces every exact column of item 2's tables that 3a computes (including the adversarial 6 and the sweep 7); choice 1 changes no count on these fixtures, and choice 3 changes no restart. With the record's text, two cells differ and are corrected above (adversarial at 120 BPM, the 10% upward sweep).

For installment 3b (a reviewer's note): on a 1 ms grid the slope trend differentiates quantized line slopes, so the fit's period and curvature jitter at steady tempo (at 156 BPM after a 30% step the period read between 155.0 and 157.1 BPM). The period is 3b's feed-forward rate (item 2.3); 3b checks this against its phase bounds with the built estimator, not the script. The displayed tempo is not affected (item 2.7 uses lines, not the fit).

A bound on the ingress worker: a sync-lane backlog (up to 2048 Clocks per port, after a worker stall) is drained in one step before that step forwards notes, which delays note forwarding once by about 5 ms (about 2.3 µs per Clock measured by the review at the dev profile).

Item 11.3's acceptance bounds and the exact columns of item 2's tables were measured on the script. They are re-derived from the built estimator's tests when those first run: every bound or exact column the build does not meet is reported with its measured value beside the table's, never adjusted silently, and a change to a bound is an amendment of this record.

### 13. What this amendment replaces

1. Section 2: "If that frame is already behind rendered audio, apply at the earliest unrendered boundary, report late frames, and slew toward the source; never backdate captured data." is replaced by item 5.2 (on-phase start with the chase); captured data is still never backdated.
2. Section 3's estimator block (`N = 24` to `q_target(D)`), its acceptance text, its transient-envelope text, its uncertainty band ("A nonincreasing stamp ... makes position uncertain") and its consistent-beat conditions are replaced by item 2. The Gate's first three numerical bullets (the exact-B fixture with its 0.5 BPM envelope, the ramp fixture with epsilon, and the 96-sample phase bullet) are replaced by item 2's tables and item 11's cases; the phase requirement is item 11.3's acceptance bounds table, and no other phase bound of section 3 or the Gate survives.
3. Section 3's `W = 24*T_hat*Fd/1e9` reads half a beat, and "At each applied block boundary" reads "at the first block boundary after each snapshot adoption"; `v` is the fit's rate (item 4.4).
4. Section 3: "Clock loss: when `H_now - H_last > 24*T_hat` ... unlock and show Freewheel" applies while the Player plays; otherwise item 3.2's Waiting.
5. Section 4: "S remains the elapsed session-sample coordinate between locates/wraps ... For a locate outside retained history, extrapolate from the current pass's latest tempo segment to obtain S, then establish a new epoch at the requested q. Before any external segment exists, use the saved map for this initial coordinate only." and "keep samples-timebase and time-locked material in S" are replaced by item 4.3's one placement rule (every clip and automation point by its musical address while following; audio content at unit speed).
6. Section 4: "Samples-timebase placement remains sample based." reads, while following, item 6.2's musical placement.
7. 2026-12-07 (2) item 7 ("provisional") is confirmed with item 10.2's changes; its `{:.2} BPM` reads `{:.1} BPM` while the field is read-only.
8. Implementation, slice 3 row: its work is delivered in installments 3a to 3c (item 12); its gate gains item 11's cases.
9. Section 2's "Local Play/Record in clock-follow mode waits for the source" reads "waits for the source unless the master is known to be running, when it joins (item 5.8)". Section 1's mode table gains a row: Clock only: transport authority local (the device's transport messages ignored); tempo and tick phase from incoming clock, no beat position; audio and recording as external clock. Section 2's and 2026-12-07 (2)'s mode lists "Off / Transport / Transport and Clock" gain Clock only; 2026-12-07 (2) item 3 rule 1's stored spellings gain `"clock"` and its rule 2 makes Clock only available from 3b; its items 6 and 7 render and export refusals and its item 7 lock states apply to Clock only as to Transport and Clock (without Position uncertain).

### Choices, decided under the maintainer's guidance

The maintainer accepted the design as presented and asked that undetermined edge cases be settled by what a musician would expect and naturally do next, preferring a state fixed by an obvious user action over a surprising automatic one. Each choice below is decided under that guidance; the sentence after it is what a player experiences. 

1. **On-phase start with a chase** (item 5.2). transit comes in on the device's beat at once; its audio starts a few tens of milliseconds into the arrangement and a downbeat note still sounding is played, a very short note inside that opening is not.
2. **Musical placement of recordings while following** (item 6.2). A take sits on the bar where it was played, followed or not.
3. **One musical placement rule for every clip while following** (item 4.3; decided by the maintainer on 2026-12-10, listed under his decisions). Every clip starts on its bar while following, as it does in internal mode at the saved tempo.
4. **Clock lost while stopped is Waiting, not Freewheel** (item 3.2). A master that clocks only while running shows no warning at each Stop.
5. **Display resolution 0.1 BPM with one decimal, steady and tracking states** (items 2.7 and 10.2). The tempo field reads the device's tempo to its tenth without flicker and follows a sweep within about half a beat.
6. **Local Play refused while the source's Transport buttons switch is off** (item 5.1). Play says why it cannot start instead of waiting for a Start that can never come.
7. **SPP stays absolute** (item 5.3, slice 1's rule; one incumbent DAW documents wrapping a received Song Position into its loop, the other's documentation was not read). A master's Song Position takes transit where the master says, even outside transit's cycle.
8. **3b ships with recording refused on every entry path** (item 12). The first follow build plays along; recording arrives in the next.
9. **A local Record joins a known running master** (item 5.8). Pressing Record while the band plays records from that moment, on the beat.
10. **PlayExact and PlaySelection join at the master's position** (item 5.8). While the master runs, it owns the position; any Play joins it.
11. **Clock only ignores the device's MMC transport but keeps learned transport mappings** (item 5A.1). The device's own transport buttons do nothing to transit; buttons the player mapped on purpose still work.
12. **Clock only re-anchors to the nearest tick** when clock returns or a count error is found (item 5A.4). transit stays in time with the device's ticks with no jump; the start on the next tick is the maintainer's decision.
13. **Outputs see a follow start at the master's position** (item 5.2). Devices chained after transit start together with the master when the start is on a bar line, instead of a Pattern device waiting for the bar line after transit's on-phase entry; from mid-bar a Pattern device waits for the next bar line, as it does without clock follow.
14. **A local Locate while following rebases the anchor** (item 5.10). transit goes where the player clicked and stays on the master's ticks, with no slow drift back.
15. **A lost or doubled tick is corrected, not reported** (item 2.4, rule 2). The player never has to restart the master because a cable or driver dropped one clock pulse; transit stays on the beat.

### Known limits

- Audio plays at unit speed while the grid follows the master: inside a long clip, audio and grid drift apart by the tempo difference until the clip ends or the next jump (a saved two-second bar followed at 60 BPM lasts four seconds), and a jump can repeat or skip audio relative to continuous play.
- A sudden tempo change leaves transit a few milliseconds off for up to a second (item 2's step table); near a sweep's knees the error rises above the steady-tempo figures (item 11.3's bounds: 3 ms for the specified sweep, more for faster sweeps).
- A clock loop through a third device (transit sends to device B, B's thru returns it to the source A) cannot be prevented by regeneration or the same-device guard; the user guide says to disable thru on return paths (section 5).
- On-phase starts omit very short notes inside the opening few tens of milliseconds.
- A count correction needs eight arrivals (about 0.17 s at 120 BPM, 0.07 s at 300). Meanwhile the run is held out of the fit, which keeps time, so transit stays on the master and nothing is heard; marks, joins, Song Position and a source Stop inside those arrivals use the fitted timeline and are unaffected.
- A lasting change of the input path's latency by about a whole number of periods is corrected as lost or doubled ticks: the fitted timeline keeps time, so transit stays in time with the master's true clock; the estimator's count is that many ticks off the master's own count, which positions nothing.
- **Tick labels during a large tempo step.** A mark resolved, or a source Stop received, during the first rejected arrivals of a tempo step reads the fitted timeline before the step rule has fired: its position carries the step's transient error, which item 11.3's step rows bound for the phase. If that error exceeds half a period when the tick is rounded (at 120 BPM a step of more than about 28% faster or 20% slower; at 300 BPM more than about 16%), the anchor or retained position is one tick off until the next source Start, Continue or Song Position.
- **A master that halts and restarts its clock within `1.5*T`** (item 1.4): transit keeps the old grid, so at the first clock it is off by the new phase's distance from the old grid, at most half a period (10.4 ms at 120 BPM, 4.2 ms at 300, 20.8 ms at 60). The new arrivals are rejected at a constant offset; at the eighth, the same-rate-offset rule (item 2.4) finds an offset that is not a whole tick, a latency shift, and the fit starts over on the new phase; the controller then removes the error by the decay law (worst case at 120 BPM: 10.4 ms for about 0.17 s, then 1.05 ms remaining 1 s after the restart and 0.13 ms after 1.5 s).
- **The first tick after a byte: what the enumeration shows.** The rules of item 1.4 were checked exhaustively (script kept with the coordination note): 120 and 300 BPM; the byte's position in the tick at 107 points from 0.0005 to 0.9995; the clock before the byte received or lost; the clock after it on time, late by 0 to `R`, lost or doubled, and for a Stop also no clock after at all (a master that stops its clock); the byte's delivery delay 0, `R/4`, `R/2`, `R`, `2R`, half a period, a period and 1.25 periods, with **in-order delivery** (a delayed byte carries every clock sent after it but before its arrival into one burst, after it); and a fitted-timeline error of -0.5, 0 and +0.5 ms. The claim, exactly:
  - **with no lost clock, every cell is right** whenever the byte arrives less than half a period minus 0.5 ms after the master's next tick (10.0 ms at 120 BPM, 3.67 ms at 300), that is, for any delivery delay that does not carry the byte more than about half a tick past the next tick; beyond that sufficient bound (a stall) failure is possible, not certain: the burst's clock can be labeled one tick late, and then so is the answer. A Stop with no clock after it is right at every delay;
  - **with a lost clock beside the byte**, the bytes and stamps cannot tell the cases apart and the answer is one tick off: the clock just before the byte lost and the byte within the fitted timeline's error after that tick (up to 0.5 ms): one tick early; the clock just after the byte lost and the byte arriving after that tick's time minus the fitted timeline's error (sent within 0.5 ms before it, or delivered late past it): one tick late; and, for a Stop from a master that stops its clock, the clock just before the Stop lost: one tick early at any Stop position.

  For a clock-loss rate p per clock and a window w, about `p * w / T` of transport bytes are affected (for p = 1e-4 and w = 2 ms at 120 BPM, one byte in 100,000); for the Stop cell, about p of the Stops of a master that stops its clock. The result is a position one tick off (a Start's beat one, a Song Position's anchor, a Stop's retained position) until the next source Start, Continue or Song Position.
- Outside the tested delivery envelope, five qualifying rejected arrivals (item 2.4, rule 1, slow step: rejected, growing evenly by at least 0.5 ms each, at a rate at least 0.4 ms per tick from the old one) caused by delivery delay alone would be taken for a tempo step and restart the window. Delays of 1 to 5 ms at 300 BPM do not qualify (the first is accepted; item 2's out-of-envelope row).

### Questions for the maintainer

None remain open in this amendment.

### Decided by the maintainer (2026-12-10)

1. Local Play while the master is known to be running joins on the beat from the running clock count (item 5.8); "known to be running" means a Start or Continue seen with no Stop since, and the count still certain.
2. Under Transport and Clock, clock with no Start seen is a stopped master: transit never starts itself and never joins on clock alone (item 5.9), including a master already running when transit started or the port was enabled; the master's next Start, or Stop then Start, resolves it.
3. Clock only: the device is a tempo source only; transit owns its transport and starts at once at the followed tempo, aligned to the next clock tick; the device's Start, Stop, Continue and Song Position are ignored for transport (item 5A).
4. Guidance: an edge case that is logically undetermined is settled by what a musician would expect and naturally do next, preferring waiting over a surprising automatic action.
5. Clips while following ("Recommendation is fine"): while transit follows an external clock, every clip starts on its bar, whatever its track's timebase (item 4.3). It fixes where a clip starts; audio that is not warped keeps its recorded speed, as it does under any tempo change.

### Alternatives considered

- **Cold start: wait for the fit** (instead of the delegated ruling in item 1.4). Transit would not start until the master's third clock, then enter on phase, skipping up to two periods of the arrangement's opening (41.7 ms at 120 BPM) on top of the render lead: a drum hit on bar 1 beat 1 would lose its transient. Its gain: no provisional rate, so no pull over the first beat.

- **Clips while following: samples-timebase tracks keep running in time from each jump** (instead of decision 5). Recording while following would then have to be limited to ticks-timebase tracks: an audio take on a samples-timebase track would start in the wrong place on replay under the same clock whenever the followed tempo differs from the saved one (saved 120, followed 60: a take begun at quarter 4, stored at 2 s, would be reached at quarter 2).

### Open questions

None.
