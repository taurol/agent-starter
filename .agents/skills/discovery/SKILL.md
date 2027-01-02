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
- **Conflict:** show the user the agreed decision, the request and what each
  choice changes. When one resolution is clear, go straight to
  [the proposal](#propose) so that one answer settles it. Update the intent
  before dependent work.
- **Covered and requested:** build it without asking again.

Discover features as they are needed, not the whole product upfront. Continue
unaffected work meanwhile.

## Explore

Separate the user's decisions from assumptions. Test consequential assumptions
with the least expensive credible evidence, and dig deeper only while the
answer could change the decision. Prototype or compare rival approaches only
when that helps settle it, isolated from the real work. Ask the user
explicitly about every open material decision, such as unclear scope or a
weakened promise. Ask independent questions together, each with your
recommendation.

Settle architecture separately from product intent. For each open structural
choice, name its assumptions, a scenario that breaks it and what would then be
observed.

If simultaneous requests, failed or repeated calls, passing time or a crash
could break an outcome, decide before implementation how to reproduce that,
with [simulation](../verification/simulation.md) where ordinary tests cannot.

## Propose

Only the lead writes, stages, proposes and saves intent. Only the user can
change what was agreed, including moving a release criterion to after release.

Once enough is settled, propose everything together without waiting to be
asked. Ask for one decision on the exact text, never for a preliminary yes
followed by another approval.

1. Write the change with [the template](assets/intent.md) for `INTENT.md` and
   `intent/<feature>.md`. What to build now belongs in the
   [handoff](../orchestration/SKILL.md#keep-one-handoff), not in the intent.
2. Check it against related promises in every intent record, and look for
   weaknesses such as contradictions, unstated assumptions and outcomes nobody
   can judge. Settle open material choices with the user first.
3. Stage only the intent change. Leave code and unrelated work unstaged.
4. Run `roles intent propose`, where `roles` is the
   [setup command](../setup/SKILL.md#choose-the-models). It prints the question
   for the exact staged change, including removals.
5. Send the user a message that explains the proposal and stands on its own.
   - What changes and why, naming any agreed promise it drops or narrows.
   - What will be built now, and what will not.
   - How each outcome will be shown, and which ones only the user can judge.
   - Which outcomes must hold before release, and which can only be judged from
     evidence after it. For each later one, say what to observe, who judges it
     and when.
6. In the same thread, ask the command's exact standard output as a structured T3
   question. Never shorten, summarize or replace any of it. Label one option
   exactly `Approve intent` and add another for requesting changes.

Only that recorded answer allows the change to be saved. Silence, a rejection
or an ordinary reply does not, even a reply that agrees. Use corrections and
ordinary replies to decide what to change. If a correction also adds or weakens
other behavior, settle that too, even when asked to keep working. After any
change to the text, stage it and propose again. Never carry an earlier approval
over to changed text.

## Save intent

After the approval, commit the staged intent normally and separately from
code. The hook runs `roles intent check` and blocks the commit unless T3
recorded approval of that exact change. If it blocks, resolve the cause or
propose again. Never skip the hook.

Then give a fresh [intent-gaps reviewer](../intent-gaps/SKILL.md) the commit
and the user's original words. Address every finding before relying on the
intent. Ask the user explicitly about each material gap, and propose any
resulting change to the text again.
