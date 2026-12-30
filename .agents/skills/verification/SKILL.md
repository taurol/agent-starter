---
name: verification
description: Independently test a revision against original promises with probes and evidence.
---

# Verification

From the user's decisions and frozen outcomes, ask what you would observe
if each promise were false. Target the greatest risks and assumptions
behind existing tests.

Try boundaries, generated sequences, faults, replay or past failures.
Prefer one deterministic run. Bound fuzzing and repeat only for new
information. Experiment destructively only in isolated copies.

For promises that depend on timing, order, failures or crashes, use
[deterministic simulation](simulation.md).

For blind design, use a separate workspace holding only allowed inputs.
Disclose that same-user workers can still read other files. Claim only
enforced isolation.

## Execute

Test the exact integrated revision and pin supporting repositories to
checked revisions. A prototype or dirty sibling cannot establish a pass.

Give the lead a frozen executable and fixtures in a separate local commit.
Keep it and fault commits on refs. Run untrusted probes only in the
trusted sandbox, see `delivery probe --help`. Keep inputs and output free
of secrets. Check that each probe reaches its cited behavior.

For each `probe:` criterion, plant one minimal fault in its own commit,
each with a different tree. Its only parent must have the candidate's
exact tree. For `delivery challenge`, the same probe must pass the
candidate and exit 1 on the fault with a `probe: ` line from the real
assertion that the passing run never prints. Any other failure is
inconclusive.

Assert expected files explicitly, e.g. `test -e` before `grep`, so that
absence reports the failed promise and not a setup error.

Setup errors leave outcomes unknown. They must exit 2, not 1, which
means a caught fault. Reserve `probe: setup:` for them.

Replace a broken probe only with an equally strict one, see
`delivery replace --help`. On a fresh candidate, both roles
independently verify the failure's cause and justify equivalence.

## Judge architecture

Separately from behavior, work through a concrete failing scenario and
record observed evidence. Count operations on adversarial input to the
actual data structures. Check boundaries and what remains after discarded work.

## Report

Give each outcome's revision, steps, observation and pass, fail or
unknown. Preserve failures through retries and explain what changed.
Never weaken criteria or fix the implementation yourself.

For clearance, return the fetched brief's single JSON receipt with every
blocking finding. Each `probe:` or `architecture:` pass needs a concrete
`counterexample` distinct from `evidence`. Unsupported claims cannot pass.
