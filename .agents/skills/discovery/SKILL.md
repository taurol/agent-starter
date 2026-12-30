---
name: discovery
description: Settle intent, architecture and acceptance criteria when the user brings an idea or changes direction.
---

# Discovery

Read current project and relevant feature intent. Separate the user's
decisions from assumptions. Challenge premises, contradictions and
overlooked dependencies. Check versions and test consequential
assumptions in small, isolated experiments. Group independent questions.

Settle architecture separately from product intent. For each structural
choice, name its assumptions, a breaking scenario and observable
consequences.

For each feature, ask whether a promise could break when requests run at
the same time, a call fails or repeats, time passes or the process
crashes. If so, settle its [simulation](../verification/simulation.md)
before implementation. If not, say why.

Agree on observable outcomes, exclusions, what would disprove each outcome
and who judges it. [Freeze them](../orchestration/SKILL.md#freeze-the-outcome)
before implementation. Only the user can change them.

## Preserve intent

Keep the user's purpose, durable constraints and lasting architecture in
approved intent. Remove superseded wording. Disclose lost or narrowed
promises before requesting approval.

Below, `intent` means `cargo run --quiet --locked --manifest-path tools/intent/Cargo.toml --`.
Run `intent propose <operations>`. Send its entire nonempty output
verbatim as the final message, with explanations in an earlier one.
After a plain Yes, save the same operations with
`intent --base <revision> -m <decision> <operations>`. If nothing is
printed, save directly. If wording or intent changed, propose again.

Keep intent commits intact until delivery. After each, give a fresh
[intent-gaps reviewer](../intent-gaps/SKILL.md) the original decisions
and committed revision. Resolve consequential gaps before relying on it.
