# Evidence

transit's rule, from the stabilization playbook
(<https://gist.github.com/derekmwright/0d5a880dddba6214883788eab7c2f0c9>): **every escaped defect
produces a gate that would have caught it, and the gate's class joins the protocol.** A fix without
a new gate only fixes one instance. When no automated gate is possible yet, the
[escape record](escape-record.md) says so, gives the manual evidence and names the candidate gate; the
classes that rest on review are listed in
[refutation-review.md](refutation-review.md#classes-only-a-reviewer-catches).

| File | Topic |
|---|---|
| [`gates.md`](gates.md) | The gates by area, what each one proves, who enforces them, the known gaps, the ignored tests, the rules for tests and reruns, and the target-directory rule. The commands every change runs are in [CONTRIBUTING.md](../../../CONTRIBUTING.md#gate-commands). |
| [`refutation-review.md`](refutation-review.md) | A second reviewer tries to break the change; verdict shape; the merge bar. |
| [`judging-first.md`](judging-first.md) | Whether judging a design on paper first reduces review and fix-up rounds: three slices, the counts, the decision. |
| [`escape-record.md`](escape-record.md) | Recording an escaped defect and the gate it produced. |
| [`tests-as-evidence.md`](tests-as-evidence.md) | Writing a test that proves something. |
| [`hardware-and-ci.md`](hardware-and-ci.md) | What counts as hardware evidence; CI gates every pull request and push to `main`. |
| [`ci-path-filters.md`](ci-path-filters.md) | Which files CI may skip, and who reads the rest. |
| [`2026-11-07-cpal-native-wasapi-name-equality.md`](2026-11-07-cpal-native-wasapi-name-equality.md) | ADR 0046 slice 2: cpal and the native WASAPI enumerator list the same endpoints, defaults, buffer sizes and rates on the maintainer's machine. |
| [`e49-audit-2026-10-30.md`](e49-audit-2026-10-30.md) | The E49 audit (#226): every test that touches threads, render workers, host threads or backends, classified, and the fixes it produced. |

Reading order for a pull request: `gates.md`, then `tests-as-evidence.md`, then
`refutation-review.md`.
