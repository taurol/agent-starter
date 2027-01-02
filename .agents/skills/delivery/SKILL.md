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
   merge off. Without a pull request, squash locally and push if there is a
   remote.
3. Confirm that the merged commit has the cleared files and the expected
   parent. If not, stop and report it. Never reset the target.
4. Report the commit or pull request, the outcomes, each pending later
   observation with its judge and timing, and anything unverified.
