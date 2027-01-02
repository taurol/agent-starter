---
name: discovery
description: Establish project and feature intent before implementation. Use without being asked when the user brings an idea or changes direction, or when project intent or a material decision is missing or conflicts with a request.
---

# Discovery

## Find what is missing

Compare the request with the decisions in `INTENT.md` and the intent of the
features involved, taken together. A decision counts in any of these records.

Missing behavior or a material decision is a gap. A missing heading or test
plan alone is no reason to ask again. Derive the tests and judges yourself
once the agreed outcome is clear. Check what any other missing detail would
change before settling it yourself.

- **No project intent:** discover the project and its first feature together.
  In an existing project, draft from what is there and mark every inference
  for the user to confirm.
- **No feature intent, or a material product or structural choice still
  open:** discover only what is missing.
- **Conflict:** show the user the agreed decision, the request, what each
  choice changes and, when possible, the exact text you propose, so that one
  answer settles it. Update the intent before dependent work.
- **Covered and requested:** build it without asking again.

Discover features as they are needed, not the whole product upfront. Continue
unaffected work meanwhile.

## Explore

Separate the user's decisions from assumptions. Test consequential assumptions
with the least expensive credible evidence, and dig deeper only while the
answer could change the decision. Prototype or compare rival approaches only
when that helps settle it, isolated from the real work. Ask independent
questions together, each with your recommendation.

Settle architecture separately from product intent. For each open structural
choice, name its assumptions, a scenario that breaks it and what would then be
observed.

If simultaneous requests, failed or repeated calls, passing time or a crash
could break an outcome, decide before implementation how to reproduce that,
with [simulation](../verification/simulation.md) where ordinary tests cannot.

## Propose

Once enough is settled, propose everything together in one message, without
waiting to be asked:

- The exact text of each new or changed project and feature intent, naming
  any agreed promise it drops or narrows.
- What will be built now, and what will not.
- How each outcome will be shown, and which ones only the user can judge.
- Which outcomes must hold before release, and which can only be judged from
  evidence after it. For each later one, say what to observe, who judges it
  and when.

Agreement in any words covers everything proposed. Silence is not agreement,
and agreement to part covers only that part. A clear correction settles what it
explicitly changes. If it also adds or weakens other behavior, settle that
first, even when asked to keep working. Show the exact changes and any weakened
promise before saving. Ask only about remaining choices. Only the lead saves
intent. Only the user can change what was agreed, including moving a release
criterion to after release.

## Save intent

Use [the template](assets/intent.md) for `INTENT.md` and
`intent/<feature>.md`. What to build now belongs in the
[handoff](../orchestration/SKILL.md#keep-one-handoff), not in the intent.

Commit intent separately from code. Then give a fresh
[intent-gaps reviewer](../intent-gaps/SKILL.md) the commit and the user's
original words. Resolve consequential gaps before relying on it.
