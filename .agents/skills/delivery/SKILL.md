---
name: delivery
description: Merge a cleared commit and confirm exactly what landed.
---

# Delivery

Start only when the lead assigns a cleared commit with its target revision.

1. Confirm that the reviewer and the verifier both cleared that exact commit,
   every release criterion is confirmed by its judge, no blocking finding is
   open, required checks pass on it and neither the commit nor the target has
   changed. Otherwise return to the lead without merging.
2. Squash through T3 with the cleared commit as `expectedHeadSha` and auto
   merge off. Without a pull request, [squash locally](#squash-locally) and
   push if there is a remote.
3. Confirm that the merged commit has the cleared files and the expected
   parent. If not, stop and report it. Never reset the target.
4. Report the commit or pull request, the outcomes, each pending later
   observation with its judge and timing, and anything unverified.

## Squash locally

Without intent changes, commit the squash normally. When it includes approved
intent, name the full SHA of the cleared commit so that the hook can recognize
the approved changes without asking the user twice.

```bash
git merge --squash <cleared SHA>
INTENT_SOURCE=<full cleared SHA> git commit
```

If the hook is not installed, run `INTENT_SOURCE=<full cleared SHA> .githooks/pre-commit`
on the staged squash before committing. Proceed only if it passes.

The cleared commit must descend from the current target, and the staged files
must match it exactly. The hook also needs this clone's local approval receipt
for each intent change in between. Linked worktrees share those receipts, but
a fresh clone has none.

If a receipt is missing or the hook refuses, stop and return to the lead. Never
bypass the hook or recreate a receipt.

For an intent conflict or a rename that carries edits across paths, the lead
must [obtain approval](../discovery/SKILL.md#propose) for the exact resolution.
Stage the resolved intent alone on a branch from the target. If keeping the
target's version unchanged, show what the feature branch would lose instead.
Keep code separate and repeat clearance on any new candidate.
