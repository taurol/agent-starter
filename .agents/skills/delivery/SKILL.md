---
name: delivery
description: Commit work, collect independent evidence, manage a pull request and confirm the exact merge.
---

# Delivery

## Evidence

Use one clone and its linked worktrees for intent, evidence and delivery.
On a new machine, complete the machine and model steps of the
[setup skill](../setup/SKILL.md) first.
Before the first edit, install from the approved base's full commit ID
in `base`. This enables local hooks. Preserve conflicting ones.
Confirm or release pending merges before upgrading.

```bash
set -o pipefail
git --no-replace-objects show "$base:.githooks/install-delivery" | bash -s -- "$base"
export PATH="$(git rev-parse --path-format=absolute --git-common-dir)/delivery/bin:$PATH"
```

On first use in a project, follow
[Block code comments](../setup/SKILL.md#block-code-comments).

Repeat the PATH export in each worker shell. If the base predates the
tool, independently verify the initial installation and exact tree under
existing rules, landing a compatible `.githooks/check.sh` first. Never let
a candidate authorize itself or bypass protections.

The lead [plans first](../orchestration/SKILL.md#freeze-the-outcome).
Use `delivery status <target>` to resume. If the user changes direction
or the lead is gone, see `delivery abandon --help`. Carry forward renamed
promises. Use `delivery cancel` only for scope the user withdraws,
showing the retired criteria and requesting its exact reply. Findings
stay open.

## Prepare

Commit coherent changes with their purpose. Preserve unrelated work.
Keep existing commit and push checks.

With a remote, open or update a pull request giving the problem, solution,
evidence and relevant visuals. Monitor required checks and feedback, by
events where available. Add no CI. Route corrections through the lead.

## Clearance

Fetch any origin before issuing, checking, confirming or recovering.
The lead integrates the latest target, then names every builder's child
thread in `delivery candidate --plan <id> <target> <head> <builder-thread>...`.

Register each new [frozen probe](../verification/SKILL.md#execute)
with `delivery probe --plan <id> <target> <commit>:<path>`. Before
assigning roles on every attempt, challenge each `probe:` criterion with
`delivery challenge --plan <id> <target> <criterion> <probe> <fault-commit>`.
Failures become holds. For work predating the plan, supply an independent
check and disclose the timing.

Send each printed assignment intact, with the original decisions and
relevant intent, to a fresh independent worker in this clone. Reviews include
unconfirmed target changes. Reissue after a head or base change.

## Merge and confirm

Once both roles clear all outcomes and applicable holds, the delivery
worker runs `delivery check --plan <id> <target> <head>` on the current
PR head. For user-only outcomes, the lead shows the result, requests the
exact printed reply and repeats the check while it is current. After
clearance, the user withdraws approval by naming the attempt. Always stop
on user request.

Then squash through T3 with that head as `expectedHeadSha` and auto merge
off. Without a remote, save intent on the target before planning and
squash the cleared code locally on the checked base.

Run `delivery confirm <target> <merge-commit>` to check the tree and
parent. Local checks cannot prevent an external merge or base race.
Use `delivery release <target>` only if no merge occurred.

On mismatch, report unconfirmed and stop delivery to that target.
The lead runs `delivery recover <target>` for fresh independent clearance
or a verified repair, including restoring trusted content. Never reset the
target or erase evidence to clear a hold.

Report the commit or PR, outcomes and limitations. In
`delivery evidence <target> <merge-commit>`, the top-level `gate` field
holds the trusted check result. It does not prove a hook ran.
