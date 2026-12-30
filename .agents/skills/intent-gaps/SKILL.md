---
name: intent-gaps
description: Read-only review after each intent commit. The lead assigns a fresh reviewer the reported revision, the user's original instructions and relevant decisions.
---

## Identify intent gaps

After each intent commit, independently review the changes
against the user's instructions and current project and
feature intents.

Identify:

- Lost or weakened requirements.
- Unapproved assumptions and scope expansion.
- Contradictions between intents.
- Decisions invalidated by the change.
- Missing decisions that could materially affect the outcome.
- Changes that undermine the original motivation.

Investigate related intents, including implicit dependencies.

Report each finding with supporting evidence, its consequences,
and a recommendation.

Do not modify intent or resolve product decisions yourself.
Return findings to the lead agent.
