# Deterministic simulation

Run the real business code. Control only what is needed to reproduce the
risk, such as time, randomness, scheduling, storage or network. The
implementer makes those parts replaceable. The verifier designs the
simulation in an isolated copy, with a maintained simulator if one fits, and
the implementer commits what should stay.

One seed decides inputs, order, delays, faults and crash points. Use the
scenarios that threaten the outcome:

- Several actors send overlapping, repeated or conflicting requests.
- Messages are delayed, lost, duplicated or reordered. Outside calls fail
  before or after they take effect.
- The process crashes between two effects and restarts only from what was
  durably stored.

Check against a simple independent model, never the implementation's own
checks. Check what must always hold after every step and recovery, and the
rest when it is due.

Run a fixed set of seeds, each twice. The result is unknown if the same seed
gives two different traces or no run reached the risky situation. Report a
failure with its seed and reduced steps, which the implementer adds as a
permanent test.

Confirm that the simulation catches a planted fault of the kind it looks for.

Test the real storage and services separately and report both results.
