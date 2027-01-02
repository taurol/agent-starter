---
name: orchestration
description: Lead T3 work from approved intent through delegation, independent review, corrections and delivery.
---

# Orchestration

## Confirm the intent

Name the approved project and feature decisions that cover the work, and what
the user asked to build now. If a material decision is missing or in conflict,
or what to build is unclear, start [discovery](../discovery/SKILL.md) before any
dependent assignment. Ask the user about unresolved material scope or any
promise that would be weakened. Handle routine checks and
fixes yourself.

List the agreed outcomes so that each could be proven false. Decide yourself
how to test each one, and mark it as judged by a test, a review or the user.
Test whatever can be run. Leave to the user only what they alone can judge.

Every outcome is a release criterion unless the user agreed to observe it
after release. Only the user can move one to later.

## Keep one handoff

Only the lead updates the handoff in the PR, or in T3 until the PR opens.
Record scope, approved intent, head and target, owners of work and open
findings, and evidence and clearances by commit. List each later observation
with its judge, timing and status until it is judged, even after delivery. Omit
secrets. Keep private conversation in T3.

On resume or worker change, verify the handoff against Git and T3. Keep
settled decisions. A clearance applies only to the commit it names. If a later
observation is due, get its judgment and record it.

## Assign work

Delegate through T3 with the exact target printed by
`cargo run --quiet --locked --manifest-path tools/roles/Cargo.toml -- resolve <role>`.
Use the `intent-reviewer` role for intent gaps. Never delegate around a refusal
from that command. If a role is unconfirmed or its target is unavailable, follow
[setup](../setup/SKILL.md#choose-the-models). Only work that needs that role
waits.

Start every new task on the primary. Switch to the role's confirmed fallback
only when the provider explicitly reports that the primary has no usage left and
T3 can run the fallback. Get it by adding `--fallback quota-exhausted` to the
same command, which trusts your reading of that report. Switch at most once per
task. Errors, timeouts, failed checks and review findings never count. Tell the
user in the next update and record the role, both models and the provider's
report in the handoff. Without a confirmed usable fallback, or if it runs out
too, ask the user.

A fallback reviewer or verifier must still be a fresh worker that did not
implement the change.

Tell each worker to read [worker.md](worker.md) first. Give scope,
constraints, the intent records, the user's original decisions, the outcomes,
any open findings and sources.

For implementation, including corrections, name the approved intent commit and
the behavior it covers. Settle any behavior it does not cover in
[discovery](../discovery/SKILL.md) first.

Work on a branch, never directly on the target. Run independent work in
parallel and isolate conflicting writes. Before expensive parallel runs, count
the workers each one starts and the resources they share. Use fresh workers
unless a correction needs the earlier context.

## Clear and deliver

1. The implementer hands off a tested commit that includes the latest target
   and all permanent tests, with the inputs for a pull request.
2. If the remote supports pull requests, push and open or update one from those
   inputs. Watch CI and feedback yourself while the roles work.
3. Assign that commit at the same time to a fresh
   [reviewer](../verification/SKILL.md#review) and a fresh
   [verifier](../verification/SKILL.md#test). Neither implemented it or changes it.
4. Send defects and tests worth keeping to the implementer, and missing
   evidence to the verifier. Only the role that raised a finding can clear it,
   with new evidence. When a correction fails, reassess its premise. A finding
   blocks only if a release criterion fails, an agreed promise is known to be
   broken or someone could plausibly be harmed. Record the rest in the handoff
   and tell the user. After two failed rounds on the same problem, stop patching
   and reassess. Simplify or replace the approach, but never drop or narrow
   agreed behavior without the user.
5. Show the user the release criteria only they can judge and get their
   agreement, in any words.
6. Assign [delivery](../delivery/SKILL.md) only when both roles cleared the
   same commit, required checks pass, every release criterion is confirmed by
   its judge and no blocking finding is open. Give it the exact commit, target
   revision, clearances and pending later observations.

If the commit or the target changes, repeat from step 1. Both roles must clear
the new commit, and [each decides](../verification/SKILL.md#test) which of its
own evidence still applies. Ask the user again only if the change affects what
they judged.

When the same failure keeps coming back, around three times or sooner if the
pattern is clear, have the implementer add a deterministic regression check
where feasible. Only new project-wide enforcement, such as a hook, policy or
merge gate, goes through [setup](../setup/SKILL.md#build-the-projects-checks)
for the user's choice.
