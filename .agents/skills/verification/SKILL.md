---
name: verification
description: Independently review or test a revision against the original promises.
---

# Verification

For each promise, ask what you would observe if it were false, then try to
observe it. Design the tests from the promises, not from the implementation.
Start with the most consequential plausible failures.

Use the smallest check that could disprove each outcome, at the surface where
it matters and on the exact commit. Decide the depth yourself, and go deeper
with risk, uncertainty or a failure. Before expensive parallel runs, count
nested workers and shared resources.

Use [deterministic simulation](simulation.md) where a failure depends on
timing, order or crashes that ordinary tests cannot control.

## Test

Test the exact integrated commit in the environment the promise is about,
such as a real browser, phone or database. Experiment destructively only in
isolated copies. Keep secrets out of inputs and output.

Confirm that each test reaches the behavior it covers. Where a wrong pass
would be costly, plant a fault and confirm that the test fails because of it.

Never change the commit you are judging. Send tests worth keeping to the
lead, so that the implementer commits them before final clearance. A broken
test may be replaced only with an equally strict one.

After a change, decide for yourself which of your earlier evidence still
applies. Reuse a result only with a reason the change cannot affect it, and
repeat the rest.

## Review

The reviewer reads the change against the approved intent and the user's
original decisions, looking for:

- Incorrect behavior, or work outside the agreed scope.
- Weak [architecture](#judge-architecture).
- Constraints the user did not set.
- Needless complexity.
- Tests that broken behavior could pass.

## Judge architecture

Work through a concrete scenario that would break the design and record what
you observe. Examine growth, isolation and cleanup where the design depends
on them.

## Report

Give each outcome's commit, steps, observation and result: pass, fail or
unknown. Mark reused evidence with its original commit and your reason. A
setup error is unknown. For each pass, name what would have shown the promise
to be false. Include failures that a retry passed. Mark each finding as
blocking or as one that can wait. Report an agreed later observation as
pending, unless it is already known to fail.

Never weaken an outcome or fix the implementation yourself.
