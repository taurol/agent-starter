# Deterministic simulation

For promises that could break when requests run at the same time, a call
fails or repeats, time passes or the process crashes. Skip it for
anything else.

## Make it possible

The code gets time, randomness, scheduling, storage and network only
through parts that a simulation can replace. Production and simulation
run the same business code. The implementer provides these parts, the
verifier writes the simulation. Check for a maintained simulator that
runs in the probe sandbox before writing one.

## Simulate

One seed decides everything: inputs, order, delays, faults and crash
points. The same seed on the same revision gives the same trace. Keep out
real clocks, uncontrolled threads and unordered iteration.

- Run several actors with overlapping, repeated and conflicting requests.
- Delay, lose, duplicate and reorder messages. Fail outside calls before
  and after they take effect.
- Crash between any two effects. Restart only from what was durably stored.

After every step and every recovery, check the promises against a simple
independent model, never the implementation's own checks. Once faults
stop, check that accepted work finishes within a step limit.

Count the overlaps, retries, crashes and recoveries that requests went
through. A run that never reached the risky situation proves nothing.

## Prove it

The probe runs a fixed set of seeds within the time limit, each twice.

- A promise fails or the code panics: exit 1 with one short `probe: ` line
  giving the seed and the shortest failing steps found.
- The two traces differ, or no run reached the risky situation: exit 2
  with `probe: setup:`, even if a promise also failed.

Print nothing else, since simulated error text can look like a broken setup.

For `delivery challenge`, plant a timing or crash fault that ordinary
example tests pass, such as checking before a separate write, confirming
before saving, or retrying without recognizing the repeat.

Keep every failure found as a permanent test of its reduced steps, since
a seed changes meaning with the code.

## State the limits

Passing seeds mean no failure was found, not that none exists. Simulated
storage and services can differ from real ones, so test the real adapters
separately and report both results.
