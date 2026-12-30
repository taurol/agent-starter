---
name: orchestration
description: Lead T3 work from a frozen plan through delegation, independent review, corrections and delivery.
---

# Orchestration

## Freeze the outcome

Before delegating implementation, use the [trusted tool](../delivery/SKILL.md#evidence)
to run `delivery plan <target> <file>` on a temporary JSON array outside
the checkout. Prefix each falsifiable outcome.

- `probe:` for every executable promise, including file contents and observable consequences of architecture.
- `architecture:` for structural judgments.
- `review:` for other inspected judgments.
- `user:` only for judgments reserved to the user.

Both roles must fill `counterexample` for each `probe:` or `architecture:` pass.

Keep the plan ID. Put its exact standalone `delivery build <id>` line in
every implementer's first assignment. Extend plans only for additions.
Reconcile changed decisions with the original promises before resuming.
Preserve unresolved findings across handoffs.

## Assign work

Resolve each role with `cargo run --quiet --locked --manifest-path tools/roles/Cargo.toml -- resolve <role>`.
Use its model and effort in T3. Distinguish selection from confirmed execution.

Direct each worker to read [worker.md](worker.md) first. Give scope,
constraints, original decisions, success criteria and sources.
Use fresh workers unless retained context helps a correction.

Parallelize independent work, isolate conflicting writes and redirect
affected workers when direction changes.

## Challenge the result

Review independently deliverable units and the integrated result.
A separate [verifier](../verification/SKILL.md) designs probes and faults
from the user's promises, before seeing the implementation where feasible.

For [final clearance](../delivery/SKILL.md#clearance), use fresh workers
who did not implement the change. Both block on missing outcomes,
executable promises not labeled `probe:` or a missing
[simulation](../verification/simulation.md) where one applies.
The verifier examines behavior, the reviewer
[architecture](../verification/SKILL.md#judge-architecture), correctness,
invented constraints, complexity and tests that broken behavior could pass.

## Correct and repeat

Keep retrying autonomously without stopping at each step. Record every
failure. Involve the user only for consequential decisions.

Return defects to implementers and evidence gaps to verification.
Only the raising role can clear a finding, with new evidence. The lead
cannot waive it.

After two failed corrections on one premise, test it directly. After
three failed rounds, reassess the approach.

After changes, both roles may focus on the delta but must explicitly
clear the full integrated tree again. Delegate delivery once all clears.
