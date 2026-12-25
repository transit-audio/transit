# Refutation review

Decision: [ADR 0009](../../adr/0009-refutation-review-before-every-push.md).

Gates answer "does the change do what its brief says?" They cannot see what the brief did not say.
A second reviewer, with fresh context, tries to break the change before it merges.

## What the reviewer gets

- The diff and the base it applies to.
- The authority documents: plug-in format headers (CLAP, VST3, AU), the cpal source at the pinned
  version, OS API docs.
- The builder's facts: the list of tests with their controls, and the gate results. They are claims to
  check, and the reviewer reads them after the diff.
- Not the author's conclusion, rationale or hypotheses. Those bias the review. A builder's report that
  holds both is split, and the explanation is held back until the first findings are written.

## Attack list

The brief states the claim to falsify in one sentence, then covers at least:

- Every path that drops an instance or resource, and the thread it runs on.
- Timing claims ("after N buffers", "after the callback") against the timing the device gives.
- Poisoning: a lock or channel after a panic on the far side.
- Lock order, and callbacks that take a lock the caller holds.
- Reentrancy: a callback or drop that calls back into the engine.
- Tests that can pass while the claim is false (they never reach the path in question).
- Format compatibility, both ways. Old loads: the guarantee begins at beta. While transit is alpha, a
  session that no longer loads is a finding unless a record documents the break, and silent corruption or
  loss of session data always is ([session format](../knowledge/session-format.md#rules)). New loads on the previous build: a
  file written by a newer build still loads on the previous one, which ignores what it does not know
  ([ADR 0023](../../adr/0023-session-compatibility-markers.md)).

## Classes only a reviewer catches

No automated gate finds a new case of these, though some have tests for the known one. Each comes from an escape whose record names a review rule; the full rules
are in [gates.md](gates.md#rules), and the last two in its table [by area](gates.md#by-area).

- An assertion that one measured stretch was longer than another, without injected instants
  ([E70](../../escapes/E70-the-phase-marker-test-compared-wall-clock-stretches.md)).
- A bounded join or wait whose bound decides the fate of a thread that only needs to be scheduled
  ([E76](../../escapes/E76-a-shutdown-test-let-the-bound-decide-an-idle-worker.md)).
- An assertion on state from several threads that waits for only one of them
  ([E77](../../escapes/E77-a-diagnostics-test-assumed-the-output-poll-had-run.md)).
- A test whose pass depends on which way a race went, or on a real-clock instant arriving
  ([E81](../../escapes/issue-436.md)).
- A header or toolbar test that measures against the layout row, not the painted band
  ([E78](../../escapes/issue-412.md)).
- A test of the I/O table or its page that covers only a duplex device
  ([E80](../../escapes/issue-429-b.md)).
- A command that silences content as a side effect, whose notice or test covers only what was selected
  ([#713](../../escapes/issue-713.md)).

## Verdict shape

Per finding: severity, `file:line`, the input or event sequence (a repro), the expected result and
its authority, the observed result. Also list what was probed and found sound, so a clean report
shows its coverage. Valid findings get a fix and a test that fails without it; rejected findings
get a one-line reason so nobody raises them again unknowingly.

## Merge bar

Only a critical finding blocks a merge. This is the one definition of "critical", or "blocking", for a
finding on a change; every other page points here. A finding is critical when it is one of these:

- a reachable violation of an accepted product requirement;
- silent data loss or corruption;
- a regression in supported behavior;
- a violation of the real-time constraints;
- material disruption during ordinary operation or a realistic failure recovery.

For each critical finding the reviewer establishes which accepted requirement is violated, how the
condition is reached, what the musician experiences, and whether the code already on `main` does the same.

Examples: stuck notes or sound, a lost take, a timing error, allocation, a lock or blocking on the audio
thread, a crash or a hang in normal use. Two findings block because they violate a requirement on the change
itself: `unsafe` that is unsound ([ADR 0013](../../adr/0013-unsafe-only-in-transit-rt.md)), and a new or
changed test that cannot fail for the reason it claims, because the change is then without its
[evidence](tests-as-evidence.md).

These do not block: a known and disclosed limitation, a weak recovery under exceptional conditions, a
defensive improvement without a demonstrated effect on the product, a maintainability concern that does not
compromise correctness, and a failure sequence whose reachability is not established. Such a finding becomes
a known issue (`../../known-issues/README.md`) or a follow-up issue where it is worth keeping.

Changes to `crates/rt` always get a review that quotes each `unsafe` block in full.

## Two unsuccessful rounds

This rule applies to the review of an implementation. Two unsuccessful review rounds on a change require
a decision before a further round: rescope the change, split it or redesign it. This is not a review cap, and it never permits a landing with an
unresolved critical finding. Every material correction is still reviewed independently.

The judging of a design or a record has its own rule for when it ends, which this one does not change
([judging first](judging-first.md#the-decision)).
