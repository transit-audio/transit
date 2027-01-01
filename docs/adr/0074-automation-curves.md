<!-- transit-index
title: Automation curves: a segment between two breakpoints can be a cubic Bezier with one handle at each end, stored on the points and limited in time to its segment, or a hold; a lane's value is defined on the curve's flattened form, straight pieces between whole samples computed with basic `f64` arithmetic alone, so the mixer, the plug-ins and the editor read one value; lanes without a handle or a hold are untouched; recorded passes and Simplify fit curves within a stated error bound; existing sessions are never converted
-->
# ADR 0074: Automation curves

- **Status:** proposed 2026-12-28 (issue #654, milestone v0.9.0). Not judged yet.
- **Date:** 2026-12-28
- **Amends when accepted:** [ADR 0058](0058-one-gain-path-for-the-mixer.md) decision 2 (the lane value), for a lane that holds a curve. A lane without one keeps decision 2 word for word.
- **Implementation:** not started. The slices are at the end.
- **Reopen when:** a curve in one lane costs more than the budget of decision 9; device parameters become sample accurate (ADR 0058, Out of scope), which may want the curve itself and not its straight pieces; clip gain envelopes need curves; or a capture in Smoothed mode is reported to sound different from the move that was played.

## Context

Issue #654 settles the direction and is not reopened here: cubic Bezier segments with two handles, each limited to its own segment; smooth, broken and corner points; easing presets; Smoothed and Precise capture; Simplify with a stated bound; existing sessions never converted; curves flattened off the audio thread. It asks this record for the segment model, the flattening and its determinism, the fitting and its bound, the session format, the handles, and how it all meets the per-sample gain path.

Read at `main` 7c8cf1d33; paths are under `crates/`.

- **A point is a time and a value** (`AutomationPoint {at, value}`, `model/src/automation.rs:176`), in the parameter's stored unit: dB for levels, −1 to 1 for pans, the device's own unit for its parameters.
- **There are two evaluators.** Mixer gain lanes use `gain_lane::gain_value_at`, per sample in `f64` (ADR 0058 decision 2). Device lanes use `device_value_at`: a built-in gets the value at the block's start, and a hosted plug-in that takes timed parameters also gets each breakpoint inside the block (`mix/src/automation.rs:63-92`).
- **The mixer reads the points as a slice** in many places (the fader and its stepping, pan knots, sends, the Touch return). ADR 0058 decision 17 steps a level only where it is affine between anchors.
- **The compiler already derives a session for the plan.** `with_frozen_audio` and `with_output_busses` (`mix/src/compile.rs:787-790`) return the same `Arc` when they have nothing to do.
- **Points may share a time.** On a mixer lane the group gives its first value at its own sample and its last value after it. A device lane gives the last value there, except at the lane's first time, and a plug-in that takes timed parameters is sent every point of the group at that offset.
- **Some edits already lose part of such a group, or move a value by a sample** (decision 5.6). With straight lines the damage is small and easy to miss. With curves it would not be.
- **The lane editor joins points with straight lines on screen** (`ui-studio/src/automation.rs`, `lane_area`), but the value is straight in the stored unit. Where the lane's scale is not linear in that unit (a level crossing marks of the fader taper, a logarithmic frequency), the drawn line is not the played value between points.

## Decision

### 1. The segment

1. A point gains an optional **incoming** and an optional **outgoing** handle. A handle is `{dx, dv}`: a distance in samples from its point, never negative, toward its segment, and an offset in the lane's stored unit.
2. The segment from `p` to the next point `q` is **straight** when `p` has no outgoing and `q` no incoming handle. Otherwise it is the cubic Bezier through `p`, `p`'s outgoing handle, `q`'s incoming handle and `q`. A missing handle sits on its point.
3. **A handle that does not fit is scaled down**, `dx` and `dv` by one factor, when the curve is evaluated: to its segment's length, and to the parameter's range. The stored handle does not change. So both control times lie inside the segment, time never runs backward along the curve, and the lane has exactly one value at every moment.
4. Because one factor scales both, the slope at a point does not change when a neighbor moves or a limit is reached (unless the point sits on the limit itself and the handle points past it, which leaves no handle), and the curve stays inside the parameter's range.
5. **Hold** is a flag on the point where the segment starts: the value stays until the sample before the next point. Where the segment also has handles, hold wins. It is a flag because handles cannot express it: with both control points at the starting value and the far end, the curve has already covered 12.5 % of the step at 87.5 % of the time.
6. **Between points that share a time** the segment leaves the group's last point and arrives at the next group's first point. Handles inside a group are kept and not used.
7. Mute and send mute lanes keep stepping. They ignore handles.
8. Handles are in samples and stored units, not in screen units, so the sound never depends on how a lane is drawn.

### 2. Point types

| Type | Handles | Editing |
|---|---|---|
| Corner | none | today's point |
| Smooth | both, on one line | moving one turns the other; lengths are independent |
| Broken | one or both, independent | moving one leaves the other |

Only `smooth` is stored, as a flag for the editor. It is cleared whenever a point does not have both handles, on edit and on load. The renderer reads the handles alone.

### 3. The lane's value is the value of the flattened curve

1. **One definition.** A curved segment is replaced by straight pieces between extra points (decision 4). The lane's value is what today's evaluators give on the result, and that is what the mixer applies and the editor shows. Plug-ins receive it as they receive a straight lane today: once per block, or also at each point inside the block. Which of several points at one time a plug-in ends on is today's behavior and is not changed here. The ideal Bezier is never evaluated by a reader.
2. **In the plan.** The compiler derives a session with every curved lane flattened (`Session::with_flat_lanes`), after `with_output_busses`. With no curve in the session it returns the same `Arc`. No reader in `transit-mix` changes, the audio thread gains no work of its own kind, and nothing allocates there.
3. **Outside the plan.** At a point's own time `AutomationLane::value_at` answers as today. Strictly inside a curved segment it flattens that segment alone. Flattening depends on nothing but the segment and adds points only strictly inside it, so both ways give the same value.
4. **Lanes without a handle or a hold are not touched.** They take no new code path in the mixer, so they render bit for bit as before.

### 4. Flattening

For a segment of `L` samples, in `f64`, with times relative to its start:

1. Let `H` be the greatest minus the least of the four control values. The **tolerance** is `H / 16384`: 0.0015 dB over a 24 dB fade.
2. For a piece with control points `(X_i, Y_i)`, the vertical distance to its chord is itself a cubic whose first and last coefficients are 0. So it is at most ¾ of the larger of its two middle ones, `|Y_i − chord(X_i)|`. This is a bound, not a sample of the curve.
3. A piece within the tolerance, or one sample long, is kept. Any other is split **at the whole sample in its middle**: a bisection of 48 steps finds the curve parameter there, and repeated interpolation gives the two halves. The depth is at most the number of bits in `L`.
4. The end of each kept piece, except the last, becomes a point. Every added point is on the curve at its own sample, strictly inside the segment, and no two share a time. Rounding the points of an ordinary subdivision to samples was tried and rejected: several fall on one sample, and the two evaluators read such groups differently.
5. **The promise:** at every sample the lane is within the tolerance of the curve's value at that sample, plus the rounding of the points to `f32`. The user's own points keep their exact values.
6. A **hold** becomes one point with the held value on the sample before the next point, or none when the points are one sample apart.
7. **Determinism.** Only additions, subtractions, multiplications, divisions and comparisons on `f64`, with one rounding to `f32` per point and no `mul_add`. ADR 0055 lists these as exact on every platform, so no part of the math seam is needed.

The tolerance is relative because the model does not know the unit of a hosted parameter.

### 5. Editing

1. **Inserting a point inside a curve splits the curve there** and keeps its shape, within the tolerance and the rounding of the new handles to whole samples. Near a point that rounding can be a large part of a very short handle, so slice 1 measures it: where a split would move the curve by more than the tolerance, the shorter side keeps its flattened points instead of handles. The new point takes the curve's value at its sample. A click, a range write, the edges a write pass protects (`AutomationLane::guard`) and a paste all use one insertion function. A plain insertion would leave the old handles on a shorter segment and bend what the user did not touch.
2. **Deleting a point** joins its neighbors with the handles they have.
3. **Moving a point** moves its handles with it.
4. **Copying and moving material** copies the whole point. Today `engine/src/edit.rs:442-450` and `cmd/edit.rs:397` rebuild a point from its time and value, which would drop handles. A paste that scales values scales `dv` with them.
5. **Commands that combine or convert lanes** (folding the trim or a VCA into Volume, volume to clip gain, copy to send) work on the flattened points of every lane they read, not only on the points the user placed. A dip between two points would otherwise vanish. Their result is straight pieces, which Simplify can fit again.
6. **Edits treat the points of one time as a unit, in their order.** Slice 1 corrects these first, with a test each, because curves would make them audible:
   - `shift_from` and the ripple edit remove duplicate times over the whole lane, also where nothing moved. They may only replace a point that something lands on.
   - Moving, pasting and duplicating material call `set_point` once per point, so the second point of a group replaces the first.
   - Folding the trim or a VCA into Volume reads one value per time, so a jump becomes a ramp.
   - `AutomationLane::write_range` reads the old value at the range's end and puts it one sample later. It must read it where it puts it.
7. **A tempo change** maps each handle's own time through the same function as the points (`engine/src/retime.rs`, `move_material`). A curve that spans the change keeps its ends and handles on their beats, but its inside does not follow every beat. A straight ramp has the same limit today.
8. **`automation.thin`** removes a point only between two straight segments.
9. New commands: `automation.set_handles`, `automation.set_shape` (the presets) and `automation.simplify`. Each is one undo step.

### 6. The editor

1. Handles show on selected points and on the neighbors they share a segment with.
2. Alt-drag on a segment bends it. Today that drag answers that lanes are linear. It sets both handles of the segment, so it is a shortcut and not a second kind of curve.
3. The presets, on the segment's menu: Linear, Ease In, Ease Out, Ease In-Out, Hold. Hold sets the flag and removes the segment's two handles. The others clear the flag and set the handles, which stay adjustable.
4. The lane draws the flattened points through its own scale, straight segments included, so the line on screen is the value played. This also corrects the drawing described under Context.
5. Every pointer action has a command, so it can be reached without a pointer.

### 7. Capture

1. **Precise** is today's pass, with thinning as set in the Automation menu.
2. **Smoothed** fits the finished pass (decision 8) in place of thinning, over the spans the pass wrote. It follows the rules thinning has today: inside the pass's undo step while the pass is the newest step, otherwise a step of its own. It runs after the last reported position is in (ADR 0058, amendment P.8).
3. Toggles, choices and whole-number parameters are never fitted.
4. The mode is a setting of the computer, not of the session. ADR 0058 decision 8 still holds: a recorded pass is not a sample-for-sample copy of the hand, and Smoothed differs from the points the pass wrote, before any thinning, by at most its bound.

### 8. Fitting, for capture and Simplify

1. **The bound** is the largest distance between the result and the lane it replaces, at any time. Both are straight pieces once flattened, so the distance is greatest at a point of one or the other, and checking all of those finds it, up to the rounding of the lane's evaluator between points. Checking only the replaced points is not enough: a curve can pass through three points and swing away between them. The first and last points keep their values.
2. **One span.** The handles sit at a third of the span from each end. Time is then linear along the curve, apart from rounding a handle to a sample, and the best two values are a two-by-two least-squares solution: no iteration and no starting guess. A span with fewer than two points inside it, or whose equations have no single solution, is not fitted.
3. **Many spans.** From the first point, take the longest span found within the bound by doubling and then halving the step. Try first with the slope the previous span ended on, which gives a smooth point. If that fails, try a free slope, which gives a broken one. If nothing fits, join the next point with a straight line, which is exact, and go on from there. So every step advances.
4. **A jump stays a jump.** Points that share a time end one span and start the next, and are kept.
5. **Simplify** takes the bound in the parameter's unit, previews the result over the original, and is one undo step. It reads a curved segment at its flattened points. If the result does not have fewer points than the user's own in that stretch, the stretch is left as it was. The same input always gives the same result.

### 9. Cost

Flattening takes about 0.1 ms for a typical segment (Evidence), and the compiler runs for every published change, so flattened segments are kept and reused. The key is everything the result depends on: both points with their handles and flags, the parameter's range, and whether the lane steps. The cache is off the audio thread and changes no value. The number of flattened points is counted against a plan limit before they are allocated, because a session file is untrusted input. More points also mean more anchors for level stepping and more pan knots. Slice 2 measures ADR 0058's G1 and G2 workloads with every lane curved, against those slices' own budgets. If a budget is missed, the slice stops and reports.

### 10. Session format

1. A point gains `in`, `out`, `hold` and `smooth`. Each has a default and is written only when set, so a session without a handle or a hold saves byte for byte as before.
2. A session with a handle or a hold lists `automation_curves` under `needs` (ADR 0023). A build that knows the marker but not this entry warns, plays the points joined by straight lines, and drops the handles if it saves.
3. On load, a handle with a value that is not finite or a negative `dx` is removed, with a load note. The point stays.

## Evidence

Measured with a prototype outside the repository, which holds decision 4 and decision 8 and nothing else of transit ([source](https://github.com/MintTee/transit/blob/248a95504e6bfca2b2346d77ab33c3cc5e674526/main.rs), Rust 1.99.1, optimized build, one laptop in use for other work: the times are indications, not a benchmark).

**The promise of 4.5.** 40,000 random segments between −144 and 12 dB, with handles from zero length to 1.3 times the segment, checked against the curve solved separately at the same sample, allowing half an `f32` step. Segments up to 2,000 samples were checked at every sample, longer ones at about 500. The error is in tolerances: 1 is the promise.

| Segment length | Segments | Worst error | Most points added |
|---|---|---|---|
| up to 40 samples | 20,000 | 0.994 | 40 |
| up to 2,000 | 4,000 | 0.998 | 234 |
| up to 3 million | 8,000 | 0.998 | 302 |
| up to 10¹² | 8,000 | 0.998 | 323 |

**The tolerance.** A symmetric ease in-out over one second at 48 kHz:

| Tolerance | Points added | Over a 24 dB fade | Time to flatten |
|---|---|---|---|
| `H / 4096` | 59 | 0.006 dB | 0.05 ms |
| `H / 16384` | 117 | 0.0015 dB | 0.10 ms |
| `H / 65536` | 233 | 0.0004 dB | 0.22 ms |

**Fitting**, on made-up rides with a point every 20 ms, against today's `thin` rule at the same bound. The error is the one of 8.1. The slowest took 29 ms.

| Ride | Points | Bound | After thinning | After fitting | Largest error |
|---|---|---|---|---|---|
| 8 s fade, S-shaped | 401 | 0.1 dB | 10 | 2 | 0.005 dB |
| the same with ±0.05 dB of jitter | 401 | 0.1 dB | 14 | 2 | 0.080 dB |
| 20 s vocal ride, two sine waves with the same jitter | 1,001 | 0.25 dB | 43 | 14 | 0.248 dB |

**Not measured:** the cost in the mixer, a real recorded ride, and platforms other than Linux on x86-64.

## Consequences

- A slow sweep becomes a few points with a shape to grab.
- One curved lane makes every plan copy the session's tracks, as one frozen track does today.
- A hosted plug-in that takes timed parameters receives a curve as many small steps. A built-in still gets one value per block, so a fast curve on its parameter is as coarse as a straight line is today.
- An `AutomationPoint` grows from 16 bytes to several times that.

## Alternatives rejected

- **Evaluating the Bezier on the audio thread.** Every sample needs the curve parameter for its time, and every consumer that relies on straight pieces would need a second path.
- **Handle times as a fraction of the segment.** A tempo change would need no work, but moving a neighbor would change the slope at the point, and smooth points would break.
- **One tension value per segment.** Simpler to drag, but it cannot give a chosen slope at both ends. #654 chose two handles.
- **Rounding a subdivision's points to samples.** About twenty times faster, but see 4.4.
- **Flattening with a fixed number of pieces.** Too few for a long steep curve and too many for a short one.
- **Storing the flattened points in the session.** The shape would be lost, and that is the problem being solved.

## Slices

1. **Model and format:** the corrections of decision 5.6, then handles, hold, `needs`, load repair, the corpus tests, one insertion function, and copies that keep handles. Nothing can create a curve yet.
2. **Flattening and the plan:** `with_flat_lanes`, the count limit, the bound test, a hash pinned on all three systems, straight lanes bit-identical, the measurements of decision 9.
3. **Editor:** drawing through the scale, handles, point types, bending, presets.
4. **Fitting and capture:** the two modes.
5. **Simplify** with its preview.

Each ends with its part of the user guide.

## Questions for the maintainer

1. **Tolerance.** `H / 16384` is recommended. It is coarse in one case: a sweep of a parameter stored in Hz over 20 kHz allows 1.2 Hz, which is about a semitone at 20 Hz. `H / 65536` makes that 0.3 Hz for twice the points.
2. **The default bound for Smoothed.** Today's thinning uses 0.1 in the stored unit for every parameter. That is fine for dB, large for a pan and tiny for a frequency. Recommended: 0.25 dB for levels, 0.02 for pans, and 0.5 % of the range for device parameters.
3. **Smoothed as the default** "for new work" in #654: is that every new recording, or only recordings in sessions made after this ships? Recommended: every new recording, since lanes already recorded are not touched.
