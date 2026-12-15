# transit: instructions for agents

transit is a desktop DAW (Rust, egui) with its own engine. A crash loses someone's recording, so
that outranks feature work.

Before changing code, read:

1. [`docs/contributing/agents.md`](docs/contributing/agents.md): the workflow and every rule agents must know. It is the only place the rules are written out.
2. [`CONTRIBUTING.md`](CONTRIBUTING.md): the gate commands.
3. [ADR 0009](docs/adr/0009-refutation-review-before-every-push.md): refutation review.
4. [ADR 0013](docs/adr/0013-unsafe-only-in-transit-rt.md): where `unsafe` is allowed.

Three rules agents break most often (the full rules are in `agents.md`):

- **Gates print success before the commit.** Never chain a commit after a command that only prints;
  a commit with a failing lint is a bisect hazard
  ([rule](docs/contributing/agents.md#gates-print-success-before-the-commit)).
- **A test is evidence only if it failed first, by assertion, and its negative control bites.** A
  control that still passes proves nothing: say so and fix the control
  ([rule](docs/contributing/agents.md#a-test-is-evidence-only-if-it-failed-first)).
- **Run CI's exact commands, not a narrower local one.** `cargo clippy --locked --workspace
  --all-targets -- -D warnings`, not a per-crate form: a per-crate lint passed locally and failed on
  all three CI platforms ([rule](docs/contributing/agents.md#run-cis-exact-commands)).

Then [`docs/contributing/README.md`](docs/contributing/README.md) for the knowledge and evidence
folders, and [`docs/known-issues/README.md`](docs/known-issues/README.md) so you do not rediscover
known defects.
